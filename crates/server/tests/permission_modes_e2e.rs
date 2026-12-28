//! permission-modes-plan.md Task 11 — end to end, and the claude-code plan-mode bash
//! regression as a measurement (docs/design/permission-modes.md §0.1 measurement (2), §11
//! Layer 3, §7 for the mid-turn/pending/cancellation rulings, §9 for the hooks and subagents
//! interactions).
//!
//! A real `Server`, driven with a scripted provider — the bare, uncontrolled topology
//! `crates/server/tests/subagents_e2e.rs`, `hooks.rs` and `compaction_e2e.rs` already use for
//! their own Layer 2/3 proofs, copied rather than shared (no shared test-support crate in this
//! workspace) — for every assertion that needs no genuine concurrency, and the real-pipe
//! `serve()` topology `streaming_e2e.rs`/`subagents_controls_e2e.rs` use for the four
//! assertions that DO: a mid-turn `session/setMode` is only reachable through
//! `crate::controls::ControlInbox::classify_mid_turn`, which runs on the SAME turn thread
//! `Server::dispatch_submit_turn` spawns (`serve`/`serve_stdio` always thread turns, CLAUDE.md)
//! — there is no way to exercise it without a second, concurrently-writing connection.
//!
//! **The regression table is the point of this file** (docs/design/permission-modes.md
//! "Adversarially reviewed 2026-09-19 (review 1)"): §0.1 measurement (2)'s ORIGINAL claim —
//! that the v1 allowlist alone denies claude-code's shipped plan-mode bug
//! (`claude-code/CHANGELOG.md:1013`, `touch`/`rm` auto-running with no prompt) with no
//! mode-specific carve-out — was falsified at review, before implementation, by two lines that
//! ARE allowlisted under `Ask` (`git diff --output=<file>`, `cargo test`) yet still mutate the
//! tree. What shipped instead is `PLAN_SAFE_COMMANDS` (rule c, `crates/core/src/policy.rs`),
//! and this file's own regression table is the re-run of that measurement, labeled by which of
//! the two mechanisms denies each row.
//!
//! No real network, no OS processes beyond `git`/`sleep` (Global Constraint 21, borrowed from
//! `subagents_e2e.rs`/`diffs_e2e.rs`): `git` is required by the positive-bash and
//! subagents-inheritance tests below and must fail loudly, never skip silently. The
//! mid-turn-approval-wait tests use `sleep 0` rather than `bash date` (`streaming_e2e.rs`'s own
//! choice) specifically because one of them (`a_pending_approval_outlives_a_mode_change_and_
//! the_gate_sequence_is_byte_identical`) diffs two independent runs' event bodies verbatim —
//! `date`'s own stdout would make that comparison flaky by construction, `sleep 0`'s (empty,
//! deterministic) stdout does not.

#![allow(clippy::too_many_lines)]

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hephaestus_core::ingredients::SubagentConfig;
use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, HookNarrowing, ModePolicy,
    Policy, PolicyDecision, PrefixWitness, Provider, ProviderError, ProviderEvent, ProviderStream,
    RecordingApprover, RequestParams, SessionConfig, ShapedRequest, ShapingDiagnostics, Tool,
    Usage, plan_denial, plan_safe_bash,
};
use hephaestus_events::{
    ApprovalDecision, ChildOutcome, ContentBlock, DrainMode, Event, EventBody, JournalEvent,
    PermissionMode, Seq, SessionId, StopReason, SurfaceEvent, SyntheticReason, ToolCallId,
    ToolCallRef, ToolOutcome, TurnEndReason,
};
use hephaestus_protocol::{
    ApprovalId, ClientMessage, JsonRpcVersion, Notification, Outcome, PROTOCOL_VERSION, Request,
    RequestId, Response, ServerMessage,
};
use hephaestus_server::{AgentIngredients, Server, SessionStore, load_hooks_config, serve};

// ==========================================================================================
// Shared fixture plumbing — one `ScriptedProvider`/`Ingredients` pair, used by both the bare
// (`.handle()`) tests and the real-pipe (`serve()`) tests below.
// ==========================================================================================

type StepScript = Vec<Result<ProviderEvent, ProviderError>>;
type TurnScript = Vec<StepScript>;

fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{count}", std::process::id())
}

fn unique_temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "heph-permission-modes-e2e-{tag}-{}",
        unique_suffix()
    ));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

fn unique_temp_db_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "heph-permission-modes-e2e-{tag}-{}.db",
        unique_suffix()
    ))
}

/// `git init`s `dir` — Global Constraint 21 (diffs_e2e.rs's/subagents_e2e.rs's own): required,
/// and a missing `git` fails this suite loudly rather than skipping.
fn init_repo(dir: &Path) {
    let status = std::process::Command::new("git")
        .arg("init")
        .arg("--quiet")
        .current_dir(dir)
        .status()
        .expect("git must be on PATH for this suite (Global Constraint 21)");
    assert!(status.success(), "git init failed in fixture at {dir:?}");
}

fn usage() -> Option<Usage> {
    Some(Usage {
        input: 10,
        output: 5,
        cache_read: 0,
        cache_write: 0,
    })
}

fn cache() -> CacheObservation {
    CacheObservation {
        hit: false,
        unreported: false,
    }
}

fn call(id: &str, name: &str, args: serde_json::Value) -> ToolCallRef {
    ToolCallRef {
        id: ToolCallId::new(id),
        slot: 0,
        name: name.to_string(),
        args,
    }
}

fn bash_call(id: &str, command: &str) -> ToolCallRef {
    call(id, "bash", serde_json::json!({ "command": command }))
}

fn tool_use_step(c: ToolCallRef) -> StepScript {
    vec![
        Ok(ProviderEvent::ToolCallParsed { block: 0, call: c }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::ToolUse,
            usage: usage(),
            cache: cache(),
        }),
    ]
}

fn end_turn_step(text: &str) -> StepScript {
    vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text(text),
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: usage(),
            cache: cache(),
        }),
    ]
}

fn sleep_turn_script(call_id: &str) -> TurnScript {
    vec![
        tool_use_step(bash_call(call_id, "sleep 0")),
        end_turn_step("done"),
    ]
}

/// A per-turn scripted provider: each `stream()` call pops the next step's event script —
/// every other e2e file's `ScriptedProvider`, copied rather than shared.
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-permission-modes-e2e"
    }

    fn shape(
        &self,
        _ctx: &hephaestus_events::ModelContext,
        _params: &RequestParams,
        _blobs: &dyn hephaestus_events::BlobSource,
    ) -> Result<ShapedRequest, ProviderError> {
        Ok(ShapedRequest {
            body: serde_json::json!({}),
            witness: PrefixWitness {
                provider: "scripted-permission-modes-e2e".to_string(),
                model: "scripted-permission-modes-e2e".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        let script = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .expect("ScriptedProvider exhausted: the turn took more steps than scripted");
        Ok(Box::new(script.into_iter()))
    }
}

fn allow_policy() -> Box<dyn Policy> {
    Box::new(AllowlistPolicy::v1())
}

fn denying_approver() -> Box<dyn Approver> {
    Box::new(DenyingApprover)
}

fn enabled_subagents() -> SubagentConfig {
    SubagentConfig {
        enabled: true,
        max_depth: hephaestus_core::config::SUBAGENT_MAX_DEPTH,
        max_children_per_turn: hephaestus_core::config::SUBAGENT_MAX_CHILDREN_PER_TURN,
        max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
    }
}

/// `AgentIngredients` for this whole file: one queue of `TurnScript`s (drained once per real
/// `build()` call — once per `turn/submit`, plus twice more per delegated `task` call, per
/// `TurnDelegate`'s own doc), a caller-chosen `Policy`/`Approver` pair (the served path's real
/// production `AllowlistPolicy::v1()` by default — `ModePolicy` composes OUTSIDE it, wired by
/// `dispatch_submit_turn`/`spawn_turn_thread` themselves, never by this fixture), real
/// `hephaestus_core::catalog()` plus `task` when subagents are enabled.
struct Ingredients {
    turns: Mutex<VecDeque<TurnScript>>,
    policy: fn() -> Box<dyn Policy>,
    approver: fn() -> Box<dyn Approver>,
    subagents: SubagentConfig,
}

impl Ingredients {
    fn new(
        turns: Vec<TurnScript>,
        policy: fn() -> Box<dyn Policy>,
        approver: fn() -> Box<dyn Approver>,
    ) -> Self {
        Ingredients {
            turns: Mutex::new(turns.into_iter().collect()),
            policy,
            approver,
            subagents: SubagentConfig {
                enabled: false,
                max_depth: hephaestus_core::config::SUBAGENT_MAX_DEPTH,
                max_children_per_turn: hephaestus_core::config::SUBAGENT_MAX_CHILDREN_PER_TURN,
                max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
            },
        }
    }

    fn with_subagents(mut self, subagents: SubagentConfig) -> Self {
        self.subagents = subagents;
        self
    }
}

impl AgentIngredients for Ingredients {
    #[allow(clippy::type_complexity)]
    fn build(
        &self,
        cwd: &Path,
        _model: &str,
    ) -> Result<
        (
            Vec<Box<dyn Provider>>,
            Vec<Box<dyn Tool>>,
            Box<dyn Policy>,
            Box<dyn Approver>,
            SessionConfig,
        ),
        String,
    > {
        let steps = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .expect("Ingredients exhausted: more build() calls than scripted");
        Ok((
            vec![Box::new(ScriptedProvider {
                steps: Mutex::new(steps.into_iter().collect()),
            })],
            self.catalog(),
            (self.policy)(),
            (self.approver)(),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-permission-modes-e2e".to_string(),
                    max_output_tokens: 1024,
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
                    reasoning_effort: None,
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                drain_mode: DrainMode::OneAtATime,
                context_window: None,
            },
        ))
    }

    fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
        vec![]
    }

    fn catalog(&self) -> Vec<Box<dyn Tool>> {
        let mut tools = hephaestus_core::catalog();
        if self.subagents.enabled {
            tools.push(Box::new(hephaestus_core::TaskTool));
        }
        tools
    }

    fn subagents(&self) -> SubagentConfig {
        self.subagents
    }

    /// ctx-window-plan.md Task 2's forced override (every fixture in this crate carries it,
    /// CLAUDE.md's own recorded gap): the trait's default `context_window` reuses `build`,
    /// whose `pop_front` above DRAINS this fixture's scripted queue — safe once per real
    /// `turn/submit`, but `session/create`/`session/resume`/`session/list` all ask for it too.
    /// This fixture never configures a window, so the static `None` `build` would return
    /// anyway; answering directly avoids desyncing the queue.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

// ==========================================================================================
// Bare-server helpers (`.handle()`, no pipes) — every assertion that needs no genuine
// concurrency.
// ==========================================================================================

fn bare_server(ingredients: Ingredients) -> Server {
    Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(ingredients),
        Box::new(hephaestus_core::SystemClock),
    )
}

fn msg(id: u64, request: Request) -> ClientMessage {
    ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request,
    }
}

fn initialize_msg(id: u64) -> ClientMessage {
    msg(
        id,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "permission-modes-e2e/0".to_string(),
        },
    )
}

fn expect_response(out: &[ServerMessage]) -> &Response {
    match out.last().unwrap_or_else(|| panic!("no frames returned")) {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Result(resp) => resp,
            Outcome::Error(e) => panic!("expected a result, got error: {e:?}"),
        },
        other => panic!("expected the response last, got {other:?}: full out was {out:?}"),
    }
}

fn create_session_at(server: &mut Server, id: u64, cwd: &Path) -> SessionId {
    let out = server.handle(msg(
        id,
        Request::CreateSession {
            cwd: cwd.to_string_lossy().into_owned(),
            model: "scripted-permission-modes-e2e".to_string(),
            parent: None,
            forked_from: None,
        },
    ));
    match expect_response(&out) {
        Response::SessionCreated { summary } => summary.id.clone(),
        other => panic!("expected SessionCreated, got {other:?}"),
    }
}

fn set_mode(server: &mut Server, id: u64, session: &SessionId, mode: PermissionMode) -> bool {
    let out = server.handle(msg(
        id,
        Request::SetMode {
            session: session.clone(),
            mode,
        },
    ));
    match expect_response(&out) {
        Response::ModeSet {
            session: s,
            mode: m,
            pending,
        } => {
            assert_eq!(s, session);
            assert_eq!(*m, mode);
            *pending
        }
        other => panic!("expected ModeSet, got {other:?}"),
    }
}

fn submit_turn(
    server: &mut Server,
    id: u64,
    session: &SessionId,
    text: &str,
) -> Vec<ServerMessage> {
    server.handle(msg(
        id,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text(text)],
            effort: None,
            checks: None,
            skills: vec![],
        },
    ))
}

fn all_events(server: &mut Server, id: u64, session: &SessionId) -> Vec<Event> {
    let out = server.handle(msg(
        id,
        Request::GetEvents {
            session: session.clone(),
            from_seq: Seq(0),
            limit: 10_000,
            kinds: None,
        },
    ));
    match expect_response(&out) {
        Response::Events { events, .. } => events.clone(),
        other => panic!("expected Events, got {other:?}"),
    }
}

/// concurrent-turns-plan.md Task 6: `Response::TurnSubmitted` no longer carries `reason`
/// (concurrent-turns.md §2.2, §8.1) — every `bare_server`-driven call site in this file that
/// used to read it off the response now reads the durable `TurnEnded` journal event instead,
/// exactly as the response's own docstring always said a client "that wants the detail"
/// should. Not used by the `Harness`-driven (threaded, real-socket) tests further down — those
/// already synchronize on `wait_for_turn_ended`/`wait_for_approval_request` instead, per this
/// file's own routing-debug-fix doc comments, because the response answers at ACCEPTANCE and
/// carries no outcome even in principle.
fn last_turn_ended_reason(events: &[Event]) -> TurnEndReason {
    events
        .iter()
        .rev()
        .find_map(|e| match &e.body {
            EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
            _ => None,
        })
        .expect("TurnEnded was appended durably")
}

fn journal_events(events: &[Event]) -> Vec<&JournalEvent> {
    events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Journal(j) => Some(j),
            _ => None,
        })
        .collect()
}

fn tool_results(events: &[Event]) -> Vec<&hephaestus_events::ToolResult> {
    events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => Some(r),
            _ => None,
        })
        .collect()
}

// ==========================================================================================
// (1) The claude-code plan-mode bash regression table (docs/plans/permission-modes-plan.md
//     Task 11; docs/design/permission-modes.md §0.1 measurement (2), §3.2, §11 Layer 3)
// ==========================================================================================

/// Which structural rule of `ModePolicy::decide`'s `Plan` arm
/// (docs/design/permission-modes.md §3.2, Ruling P3) denies a row.
#[derive(Clone, Copy, Debug)]
enum DenyMechanism {
    /// `AllowlistPolicy::v1()::decide` itself never answers `Allow` for this line — rule (b)
    /// ("otherwise, if the inner decision is not Allow, it becomes Deny") denies it, no
    /// mode-specific carve-out needed.
    Allowlist,
    /// The v1 allowlist DOES answer `Allow` for this line (it is a `git`/`cargo` subcommand on
    /// `AllowlistPolicy::v1()`'s own map) — `PLAN_SAFE_COMMANDS` (rule c) is what excludes it.
    PlanSafeCommands,
}

struct RegressionRow {
    command: &'static str,
    mechanism: DenyMechanism,
}

/// PROVENANCE: `claude-code/CHANGELOG.md:1013` — claude-code's shipped plan mode let
/// file-modifying Bash (`touch`, `rm`) auto-run with **no permission prompt at all**. The
/// first four rows are this harness's answer, denied by the v1 allowlist itself (rule b) —
/// `touch`/`rm` are simply absent from `AllowlistPolicy::v1()`'s allowed set, the write
/// redirection in the `echo` row and the assignment prefix in the `cat` row are each already
/// refused structurally (`crates/core/src/policy.rs`'s own module doc), so no mode-specific
/// carve-out is needed for these four.
///
/// The LAST TWO rows are review 1's addition (docs/design/permission-modes.md, "Adversarially
/// reviewed 2026-09-19"): the finding that §0.1 measurement (2)'s ORIGINAL claim — "the
/// identical inputs are denied here with no mode-specific carve-out" — was falsified before
/// implementation. `git diff --output=<file>` and `cargo test` are BOTH allowlisted under
/// `Ask` (`command_is_allowed` checks only `args.first()` against the `git`/`cargo` subcommand
/// map, so `--output=<file>` and `build.rs`/proc-macro/test-binary execution both ride along
/// unexamined) — yet both mutate the tree. Only `PLAN_SAFE_COMMANDS` (rule c) denies them; the
/// allowlist alone would have let them through.
const CLAUDE_CODE_REGRESSION_TABLE: &[RegressionRow] = &[
    RegressionRow {
        command: "touch x",
        mechanism: DenyMechanism::Allowlist,
    },
    RegressionRow {
        command: "rm -rf x",
        mechanism: DenyMechanism::Allowlist,
    },
    RegressionRow {
        command: "echo pwned > src/main.rs",
        mechanism: DenyMechanism::Allowlist,
    },
    RegressionRow {
        command: "PATH=. cat x",
        mechanism: DenyMechanism::Allowlist,
    },
    RegressionRow {
        command: "git diff --output=src/main.rs",
        mechanism: DenyMechanism::PlanSafeCommands,
    },
    RegressionRow {
        command: "cargo test",
        mechanism: DenyMechanism::PlanSafeCommands,
    },
];

#[test]
fn claude_code_plan_mode_bash_regression_table_denies_every_row_by_the_labeled_mechanism() {
    // Global Constraint 20 (permission-modes-plan.md): the mode narrows the shell BY COMMAND,
    // never by banning the tool — checked structurally, not merely implied by the outcome
    // below. A later carve-out that reached these denials by adding `"bash"` to
    // `MUTATING_TOOLS` would fail this assertion even if every row below still denied.
    assert!(
        !hephaestus_core::MUTATING_TOOLS.contains(&"bash"),
        "the regression table must pass with `bash` ABSENT from MUTATING_TOOLS"
    );

    // ---- the mechanism proof: each row's label matches what the real v1 allowlist and
    // PLAN_SAFE_COMMANDS actually do, independent of any server ----
    let inner = AllowlistPolicy::v1();
    let cwd = std::env::temp_dir();
    for row in CLAUDE_CODE_REGRESSION_TABLE {
        let c = bash_call("mechanism-check", row.command);
        let inner_decision = inner.decide(&c, &cwd);
        match row.mechanism {
            DenyMechanism::Allowlist => assert!(
                !matches!(inner_decision, PolicyDecision::Allow),
                "{:?} labeled Allowlist must NOT be Allow under the v1 policy itself: {inner_decision:?}",
                row.command
            ),
            DenyMechanism::PlanSafeCommands => {
                assert!(
                    matches!(inner_decision, PolicyDecision::Allow),
                    "{:?} labeled PlanSafeCommands must be Allow under the v1 policy — that IS \
                     the finding review 1 raised: {inner_decision:?}",
                    row.command
                );
                assert!(
                    !plan_safe_bash(&c),
                    "{:?} labeled PlanSafeCommands must be excluded from PLAN_SAFE_COMMANDS",
                    row.command
                );
            }
        }
    }

    // ---- the outcome proof: every row, submitted as a real `bash` call in a Plan-mode
    // session over a real Server, is denied at the call's own declared slot, with no Ask ever
    // reached ----
    let mut steps: Vec<StepScript> = CLAUDE_CODE_REGRESSION_TABLE
        .iter()
        .enumerate()
        .map(|(i, row)| tool_use_step(bash_call(&format!("row-{i}"), row.command)))
        .collect();
    steps.push(end_turn_step("done"));
    let turn: TurnScript = steps;

    let mut server = bare_server(Ingredients::new(vec![turn], allow_policy, denying_approver));
    server.handle(initialize_msg(1));
    let dir = unique_temp_dir("regression");
    let session = create_session_at(&mut server, 2, &dir);
    set_mode(&mut server, 3, &session, PermissionMode::Plan);

    let out = submit_turn(&mut server, 4, &session, "run every row");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 5, &session);
    assert_eq!(last_turn_ended_reason(&events), TurnEndReason::Completed);
    assert!(
        journal_events(&events)
            .iter()
            .all(|j| !matches!(j, JournalEvent::ApprovalRequested { .. })),
        "Plan must deny every row inside the policy stack; no Ask should ever be reached, so no \
         ApprovalRequested may appear"
    );
    let results = tool_results(&events);
    for (i, row) in CLAUDE_CODE_REGRESSION_TABLE.iter().enumerate() {
        let id = ToolCallId::new(format!("row-{i}"));
        let result = results
            .iter()
            .find(|r| r.call == id)
            .unwrap_or_else(|| panic!("no ToolResult for row {i} ({:?})", row.command));
        match &result.outcome {
            ToolOutcome::Synthetic { reason, message } => {
                assert_eq!(
                    *reason,
                    SyntheticReason::Denied,
                    "row {i} ({:?})",
                    row.command
                );
                assert_eq!(
                    *message,
                    plan_denial("bash"),
                    "row {i} ({:?}): the denial text must be plan_denial's own, verbatim",
                    row.command
                );
            }
            other => panic!(
                "row {i} ({:?}) expected Synthetic {{ Denied }}, got {other:?}",
                row.command
            ),
        }
    }
}

// ==========================================================================================
// (2) The positive half: `git status`/`git log` still RUN in Plan mode (Global Constraint 20's
//     positive half — the mode is not a blanket shell ban)
// ==========================================================================================

#[test]
fn plan_mode_allows_git_status_and_git_log_not_a_blanket_shell_ban() {
    let dir = unique_temp_dir("plan-positive");
    init_repo(&dir);

    let turn: TurnScript = vec![
        tool_use_step(bash_call("gs", "git status")),
        tool_use_step(bash_call("gl", "git log")),
        end_turn_step("done"),
    ];
    let mut server = bare_server(Ingredients::new(vec![turn], allow_policy, denying_approver));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    set_mode(&mut server, 3, &session, PermissionMode::Plan);

    let out = submit_turn(&mut server, 4, &session, "check status and log");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 5, &session);
    assert_eq!(last_turn_ended_reason(&events), TurnEndReason::Completed);
    for id in ["gs", "gl"] {
        let result = tool_results(&events)
            .into_iter()
            .find(|r| r.call == ToolCallId::new(id))
            .unwrap_or_else(|| panic!("no ToolResult for {id}"));
        match &result.outcome {
            ToolOutcome::Ok { .. } => {}
            other => panic!(
                "{id} must actually run in Plan mode (Global Constraint 20's positive half): \
                 got {other:?}"
            ),
        }
    }
}

// ==========================================================================================
// (3) The mode survives `session/close` -> `session/resume` in a FRESH `SessionStore`
//     (docs/design/permission-modes.md §11 Layer 3)
// ==========================================================================================

// `SessionStore::resume` refuses a session that is `Closed`
// (`StoreError::SessionClosed`, pinned by `resume_refuses_a_closed_session` in
// `crates/server/src/store.rs`), so a genuine "close, then resume" round trip cannot exist —
// `session/resume` on a closed session is always an error response, never a `SessionResumed`
// carrying a mode. The durability claim this test actually owes (docs/design/permission-modes.md
// §11 amendment) is narrower and does not depend on closing at all: the mode set on a session
// survives being read back by a completely fresh `Server`/`SessionStore` pair opened on the same
// on-disk DB file, i.e. it was really persisted and not merely held in `Server`'s in-memory
// `open` map. Mirrors `session_resumed_carries_the_mode_set_before_close` in
// `crates/server/src/dispatch.rs`'s own tests, which proves the same claim in-process (no
// close, no fresh store) — this test adds the fresh-`SessionStore`-over-the-same-file dimension
// that an in-process test cannot exercise.
#[test]
fn permission_mode_survives_session_close_then_resume_in_a_fresh_session_store() {
    let db_path = unique_temp_db_path("close-resume");
    let session = {
        let mut server = Server::new(
            SessionStore::open(&db_path, Box::new(hephaestus_server::SystemClock))
                .expect("open store"),
        );
        server.handle(initialize_msg(1));
        let session = create_session_at(&mut server, 2, &std::env::temp_dir());
        set_mode(&mut server, 3, &session, PermissionMode::Plan);
        session
    };

    // A BRAND NEW `Server`/`SessionStore` over the same on-disk file — nothing in-memory
    // survives from the block above, so this can only pass if the mode was actually persisted.
    let mut server = Server::new(
        SessionStore::open(&db_path, Box::new(hephaestus_server::SystemClock))
            .expect("reopen store"),
    );
    server.handle(initialize_msg(1));
    let out = server.handle(msg(
        2,
        Request::ResumeSession {
            session: session.clone(),
        },
    ));
    match expect_response(&out) {
        Response::SessionResumed { summary, .. } => {
            assert_eq!(
                summary.mode,
                Some(PermissionMode::Plan),
                "the mode must survive being read back by a FRESH SessionStore opened on the \
                 same DB file"
            );
        }
        other => panic!("expected SessionResumed, got {other:?}"),
    }
}

// ==========================================================================================
// (4) M6 — a hook `ToAsk` over a Plan-allowed `read` still reaches the approver
//     (docs/design/permission-modes.md §9's hooks row, review 1's asymmetry)
// ==========================================================================================

/// Locates (building on demand) `crates/hooks/examples/crash.rs` — mirrors `hooks.rs`'s own
/// `fixture_hook_path` test helper (copied, not shared: a different compilation unit, and this
/// crate cannot depend on `hephaestus-hooks`'s test internals). Required by the suite, must
/// fail loudly when absent, never skipped.
fn fixture_hook_path(name: &str) -> PathBuf {
    let mut path = std::env::current_exe().expect("current_exe");
    path.pop();
    if path.ends_with("deps") {
        path.pop();
    }
    path.push("examples");
    path.push(name);
    if !path.is_file() {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let status = std::process::Command::new(&cargo)
            .args(["build", "--example", name, "-p", "hephaestus-hooks"])
            .status()
            .unwrap_or_else(|e| {
                panic!("cargo build --example {name} -p hephaestus-hooks must run: {e}")
            });
        assert!(
            status.success(),
            "cargo build --example {name} -p hephaestus-hooks failed"
        );
    }
    assert!(
        path.is_file(),
        "fixture hook `{name}` must exist at {path:?}"
    );
    path
}

fn command_handler(path: &Path) -> serde_json::Value {
    serde_json::json!({ "type": "command", "command": format!("\"{}\"", path.display()) })
}

#[test]
fn hook_to_ask_over_a_plan_allowed_read_still_reaches_the_approver() {
    // docs/design/permission-modes.md §9's hooks row, review 1's asymmetry (M6): "a hook's
    // ToAsk applied to a call Plan allowed (a read) DOES produce an Ask the gate routes to an
    // Approver" — `ModePolicy` alone never asks under `Plan` (§3.2), but `orchestrator::gate`'s
    // fold (mode narrows first, hook narrows second) means a `PreToolUse` `ToAsk` over an
    // ALREADY Plan-allowed call still floors it at `Ask`; "`Plan` never asks" is a property of
    // `ModePolicy`, not of `gate`.
    let dir = unique_temp_dir("hook-toask-plan");
    std::fs::write(dir.join("notes.txt"), "hello from the fixture").expect("write fixture file");

    let hooks_path = dir.join(format!("hooks-{}.json", unique_suffix()));
    std::fs::write(
        &hooks_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "hooks": {
                "PreToolUse": [
                    { "matcher": "*", "hooks": [command_handler(&fixture_hook_path("crash"))] }
                ]
            }
        }))
        .unwrap(),
    )
    .expect("write hooks.json");
    let (hooks, _notices) =
        load_hooks_config(&hooks_path).unwrap_or_else(|e| panic!("hooks.json failed to load: {e}"));

    let turn: TurnScript = vec![
        tool_use_step(call(
            "r1",
            "read",
            serde_json::json!({ "path": "notes.txt" }),
        )),
        end_turn_step("read done"),
    ];
    let ingredients = Ingredients::new(vec![turn], allow_policy, || {
        Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce))
    });
    let mut server = bare_server(ingredients);
    server.set_hooks(hooks);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    set_mode(&mut server, 3, &session, PermissionMode::Plan);

    let out = submit_turn(&mut server, 4, &session, "please read notes.txt");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 5, &session);
    assert_eq!(last_turn_ended_reason(&events), TurnEndReason::Completed);
    let journal = journal_events(&events);
    assert!(
        journal.iter().any(|j| matches!(
            j,
            JournalEvent::ApprovalRequested { call, .. } if *call == ToolCallId::new("r1")
        )),
        "a hook ToAsk over a Plan-allowed read must still reach the approver: {journal:?}"
    );

    let result = tool_results(&events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("r1"))
        .expect("a ToolResult exists for r1");
    match &result.outcome {
        ToolOutcome::Ok { .. } => {}
        other => panic!("the approver's AllowOnce must let the read actually run: {other:?}"),
    }
}

// ==========================================================================================
// (5) The mode x hooks commutation lattice (docs/design/permission-modes.md §9's hooks row,
//     §11 Layer 3: "PermissionMode (2) x PolicyDecision (3) x HookNarrowing (3)")
// ==========================================================================================

/// A `Policy` that always answers a fixed `PolicyDecision`, regardless of the call — the
/// composition primitive the commutation proof below needs (mirrors
/// `crates/core/src/orchestrator.rs`'s own private `FixedPolicy`, copied rather than shared: a
/// different compilation unit, and this crate cannot depend on `hephaestus-core`'s test
/// internals).
struct FixedPolicy(PolicyDecision);
impl Policy for FixedPolicy {
    fn decide(&self, _call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
        self.0.clone()
    }
}

/// Mirrors `orchestrator::gate`'s own fold (`crates/core/src/orchestrator.rs`'s
/// `match hooks.pre_tool_use(..) { .. }` arms) verbatim, so this test can compose it directly
/// against `PolicyDecision` values without a full `EventSink`/`Approver`/`ToolHooks` rig.
/// `orchestrator.rs`'s own
/// `narrowing_lattice_never_proceeds_a_non_allow_decision_without_the_approver` test already
/// proves this IS what `gate` runs; this function is a copy for composition, not a
/// redefinition.
fn fold_hook_narrowing(decision: PolicyDecision, narrowing: HookNarrowing) -> PolicyDecision {
    match narrowing {
        HookNarrowing::Unchanged => decision,
        HookNarrowing::ToAsk { summary } => match decision {
            PolicyDecision::Allow => PolicyDecision::Ask { summary },
            other => other,
        },
        HookNarrowing::ToDeny { reason } => PolicyDecision::Deny { reason },
    }
}

/// The `PolicyDecision` variant only (`Allow`/`Ask`/`Deny`), discarding the payload
/// (`summary`/`reason` text). Needed because §9's hooks-row sentence actually pinned by this
/// lattice is narrower than full struct equality: "Both are narrow-only, so composition order
/// cannot change the outcome: **Deny absorbs from either side and neither can produce Allow**"
/// (permission-modes.md §9, hooks row) — a claim about which of the three *kinds* of decision
/// comes out, not about whose exact wording survives. Both `ModePolicy`'s Plan branch (for any
/// non-`Allow` inner) and `HookNarrowing::ToDeny` author their OWN `reason`/`summary` text
/// unconditionally when THEY are the one that fires (`crates/core/src/policy.rs`'s
/// `plan_denial`; `fold_hook_narrowing`'s `ToDeny` arm above) — so whichever of the two runs
/// LAST in a given composition order determines the exact string, and the two orders can
/// legitimately disagree on text while agreeing on kind. Comparing full `PolicyDecision`
/// equality here would fail on that expected text divergence (e.g. mode=`Plan`,
/// base=`Deny{"inner deny"}`, narrowing=`ToDeny{"hook deny"}`: both orders land on `Deny`, one
/// keeps "hook deny", the other is overwritten to `plan_denial`'s text) — a false positive
/// against a property the spec never claimed.
fn decision_kind(decision: &PolicyDecision) -> &'static str {
    match decision {
        PolicyDecision::Allow => "Allow",
        PolicyDecision::Ask { .. } => "Ask",
        PolicyDecision::Deny { .. } => "Deny",
    }
}

/// docs/design/permission-modes.md §9's hooks row: "`gate` computes `decision =
/// policy.decide(..)` (mode already applied) and then folds `HookNarrowing` over it ... That
/// the two mechanisms commute is the argument for leaving `gate` untouched, and it is asserted
/// by a test over the 2 x 3 x 3 lattice (`PermissionMode` x `PolicyDecision` x
/// `HookNarrowing`), not by this sentence." `gate`'s real order is fixed in code — mode INSIDE
/// the `Policy` it calls, hook narrowing folded over the result SECOND — so "commute" here
/// means composing the REAL `ModePolicy::decide` in that order produces a `PolicyDecision` of
/// the SAME KIND (`decision_kind`, above) as composing the same two real functions in the
/// (never-shipped) opposite order, for every cell but one. The tool is fixed at `read` (M6's
/// own example, §9) — not a `MUTATING_TOOLS` member and not `bash` — so only rule (b) is in
/// play and the lattice is purely about the two axes the plan names.
///
/// **The one excepted cell is mode=`Plan`, base=`Allow`, narrowing=`ToAsk` — §9's own "One
/// asymmetry review 1 makes explicit (M6)" sentence, restated as the trailing assertion below
/// this loop.** There, real order (mode first, since `read` is Allowed by `ModePolicy` under
/// Plan, then the hook narrows that Allow to `Ask`) produces `Ask`; counterfactual order (the
/// hook narrows the bare `Allow` to `Ask` first, then `ModePolicy`'s Plan branch sees a
/// non-`Allow` inner and denies it, `"Plan` denies, never asks" per §3.2) produces `Deny` — a
/// different KIND, not just different text. That is the one place composition order truly
/// changes what happens (an approver gets consulted in one order and never in the other), which
/// is exactly why §9 calls it out by name instead of leaving it for this lattice to discover.
#[test]
fn mode_and_hook_narrowing_commute_across_the_lattice() {
    let modes = [PermissionMode::Ask, PermissionMode::Plan];
    let base_decisions = [
        PolicyDecision::Allow,
        PolicyDecision::Ask {
            summary: "inner ask".to_string(),
        },
        PolicyDecision::Deny {
            reason: "inner deny".to_string(),
        },
    ];
    let narrowings = [
        HookNarrowing::Unchanged,
        HookNarrowing::ToAsk {
            summary: "hook ask".to_string(),
        },
        HookNarrowing::ToDeny {
            reason: "hook deny".to_string(),
        },
    ];
    let read_call = call("r1", "read", serde_json::json!({}));
    let cwd = std::env::temp_dir();

    for mode in modes {
        for base in &base_decisions {
            for narrowing in &narrowings {
                // Real order: `gate` computes `policy.decide(..)` first (mode already inside
                // the wrapped policy) THEN folds the hook narrowing over the result.
                let mode_first = ModePolicy::new(mode, Box::new(FixedPolicy(base.clone())))
                    .decide(&read_call, &cwd);
                let real_order = fold_hook_narrowing(mode_first, narrowing.clone());

                // Counterfactual order: the hook narrows the BARE inner decision first, and
                // mode narrows THAT result second — never shipped, but a legal composition of
                // the same two real functions in the other order.
                let hook_first = fold_hook_narrowing(base.clone(), narrowing.clone());
                let counterfactual_order = ModePolicy::new(mode, Box::new(FixedPolicy(hook_first)))
                    .decide(&read_call, &cwd);

                // The one documented exception (§9's M6 asymmetry, spelled out in the trailing
                // block below): mode=Plan, base=Allow, narrowing=ToAsk is the single cell where
                // the two orders disagree even on KIND (Ask vs Deny), not just on wording — so
                // it is excluded here rather than asserted false.
                let is_documented_asymmetry = mode == PermissionMode::Plan
                    && matches!(base, PolicyDecision::Allow)
                    && matches!(narrowing, HookNarrowing::ToAsk { .. });

                if !is_documented_asymmetry {
                    assert_eq!(
                        decision_kind(&real_order),
                        decision_kind(&counterfactual_order),
                        "mode={mode:?} base={base:?} narrowing={narrowing:?}: mode and hook \
                         narrowing must commute (real={real_order:?} counterfactual={counterfactual_order:?})"
                    );
                }

                // Global Constraint 18/6 restated locally: neither order may ever manufacture
                // an Allow from a non-Allow base.
                if !matches!(base, PolicyDecision::Allow) {
                    assert!(
                        !matches!(real_order, PolicyDecision::Allow),
                        "mode={mode:?} base={base:?} narrowing={narrowing:?}: manufactured Allow"
                    );
                }
            }
        }
    }

    // The asymmetry review 1 makes explicit (M6, §9's hooks row): `ModePolicy` alone never
    // asks under `Plan` (§3.2, "Plan denies, never asks"), but a hook's `ToAsk` over a call
    // `Plan` allowed DOES produce `Ask`.
    let plan_allowed = ModePolicy::new(
        PermissionMode::Plan,
        Box::new(FixedPolicy(PolicyDecision::Allow)),
    )
    .decide(&read_call, &cwd);
    assert_eq!(
        plan_allowed,
        PolicyDecision::Allow,
        "read is not a MUTATING_TOOLS member"
    );
    let asked = fold_hook_narrowing(
        plan_allowed,
        HookNarrowing::ToAsk {
            summary: "hook asks".to_string(),
        },
    );
    assert!(
        matches!(asked, PolicyDecision::Ask { .. }),
        "a hook ToAsk over a Plan-allowed read must produce Ask: {asked:?}"
    );
}

// ==========================================================================================
// Real-pipe harness (`serve()`) — the four assertions that need genuine concurrency: a
// mid-turn `session/setMode` is only reachable through the SAME turn thread
// `dispatch_submit_turn` spawns.
// ==========================================================================================

struct Harness {
    reader: std::io::BufReader<std::io::PipeReader>,
    writer: Option<std::io::PipeWriter>,
    server_thread: std::thread::JoinHandle<Result<(), hephaestus_server::ServeError>>,
}

fn start_server(db_path: &Path, ingredients: Ingredients) -> Harness {
    let store = SessionStore::open(db_path, Box::new(hephaestus_server::SystemClock))
        .expect("open temp store");
    let (a_read, a_write) = std::io::pipe().expect("pipe A (client -> server)");
    let (b_read, b_write) = std::io::pipe().expect("pipe B (server -> client)");

    let server_thread = std::thread::spawn(move || {
        let mut server = Server::with_ingredients(
            store,
            Box::new(ingredients),
            Box::new(hephaestus_core::SystemClock),
        );
        serve(&mut server, std::io::BufReader::new(a_read), b_write)
    });

    Harness {
        reader: std::io::BufReader::new(b_read),
        writer: Some(a_write),
        server_thread,
    }
}

fn send(harness: &mut Harness, id: u64, request: Request) {
    let m = ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request,
    };
    let writer = harness.writer.as_mut().expect("writer still open");
    let line = format!("{}\n", serde_json::to_string(&m).unwrap());
    writer.write_all(line.as_bytes()).expect("write line");
    writer.flush().expect("flush line");
}

fn read_frame(harness: &mut Harness) -> Option<ServerMessage> {
    let mut line = String::new();
    let n = harness.reader.read_line(&mut line).expect("read line");
    if n == 0 {
        return None;
    }
    Some(serde_json::from_str(line.trim()).unwrap_or_else(|e| panic!("bad frame {line:?}: {e}")))
}

fn drain_until(harness: &mut Harness, predicate: impl Fn(&ServerMessage) -> bool) -> ServerMessage {
    loop {
        let frame = read_frame(harness).expect("EOF before the expected frame");
        if predicate(&frame) {
            return frame;
        }
    }
}

fn response_for(harness: &mut Harness, id: u64) -> Response {
    let frame = drain_until(
        harness,
        |m| matches!(m, ServerMessage::Response(r) if r.id == Some(RequestId::Number(id))),
    );
    match frame {
        ServerMessage::Response(r) => match r.outcome {
            Outcome::Result(resp) => resp,
            Outcome::Error(e) => panic!("request {id} errored: {e:?}"),
        },
        _ => unreachable!(),
    }
}

fn wait_for_approval_request(harness: &mut Harness) -> ApprovalId {
    let frame = drain_until(harness, |m| {
        matches!(
            m,
            ServerMessage::Notification(n) if matches!(&n.notification, Notification::ApprovalRequest { .. })
        )
    });
    match frame {
        ServerMessage::Notification(n) => match n.notification {
            Notification::ApprovalRequest { approval, .. } => approval,
            _ => unreachable!(),
        },
        _ => unreachable!(),
    }
}

/// Drains until the streamed `JournalEvent::WorkspaceSnapshotted` lands — the mid-turn tests'
/// own completion gate, replacing what used to be `response_for(&mut harness, <the submit
/// id>)`. Routing debug fix (2026-09-20, concurrent-turns.md §4.3): concurrent-turns-plan.md
/// Task 4 moved `Response::TurnSubmitted` to answer at ACCEPTANCE, before the turn thread has
/// even started — every test in this file that reads that response AFTER a mid-turn round trip
/// (an approval wait, a `session/setMode`) has to synchronize on an observable turn event
/// instead, exactly as `transport.rs`'s own rewritten mid-turn tests do
/// (`turn_events_stream_mid_turn_after_the_acceptance_response`,
/// `mid_turn_steer_end_to_end_over_pipes`) — reading the now-early response a second time, at
/// the old completion-shaped call site, would find nothing there (already drained past by
/// `wait_for_approval_request`'s own `drain_until`) and hang forever.
///
/// **Deliberately `WorkspaceSnapshotted`, not `TurnEnded`**: `Server::handle_turn_finished`
/// (`crates/server/src/dispatch.rs`) removes the session's `LiveTurn` registry entry
/// (`self.turns.remove`) as its own first act, THEN — for `TurnOutcome::Ended` — appends
/// `WorkspaceSnapshotted` and fans it out; `TurnEnded` itself is appended earlier still, by
/// `Agent::run_turn` on the turn thread, strictly BEFORE `Inbound::TurnFinished` is even sent.
/// So `TurnEnded` reaching this client proves nothing about the registry: a test that
/// `send`s the next `turn/submit` right after observing `TurnEnded` can race
/// `handle_turn_finished`'s own registry removal and get back `ErrorData::TurnInFlight`
/// (reproduced against this file's own fixtures) — `WorkspaceSnapshotted`, appended strictly
/// after the removal on the SAME single dispatch thread, is the first observable event that
/// actually postdates it.
fn wait_for_turn_ended(harness: &mut Harness) {
    drain_until(harness, |m| {
        matches!(
            m,
            ServerMessage::Notification(n) if matches!(
                &n.notification,
                Notification::Event { event, .. }
                    if matches!(&event.body, EventBody::Journal(JournalEvent::WorkspaceSnapshotted { .. }))
            )
        )
    });
}

fn handshake_create_subscribe(harness: &mut Harness, cwd: &Path) -> SessionId {
    send(
        harness,
        1,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "permission-modes-e2e/0".to_string(),
        },
    );
    match response_for(harness, 1) {
        Response::Initialized { .. } => {}
        other => panic!("expected Initialized, got {other:?}"),
    }

    send(
        harness,
        2,
        Request::CreateSession {
            cwd: cwd.to_string_lossy().into_owned(),
            model: "scripted-permission-modes-e2e".to_string(),
            parent: None,
            forked_from: None,
        },
    );
    let session = match response_for(harness, 2) {
        Response::SessionCreated { summary } => summary.id,
        other => panic!("expected SessionCreated, got {other:?}"),
    };

    send(
        harness,
        3,
        Request::Subscribe {
            session: session.clone(),
            from_seq: Seq(0),
        },
    );
    match response_for(harness, 3) {
        Response::Subscribed { .. } => {}
        other => panic!("expected Subscribed, got {other:?}"),
    }

    session
}

fn get_events(harness: &mut Harness, id: u64, session: &SessionId) -> Vec<Event> {
    send(
        harness,
        id,
        Request::GetEvents {
            session: session.clone(),
            from_seq: Seq(0),
            limit: 10_000,
            kinds: None,
        },
    );
    match response_for(harness, id) {
        Response::Events { events, .. } => events,
        other => panic!("expected Events, got {other:?}"),
    }
}

/// Closes the client -> server pipe (EOFing the server's reader) and waits for the server
/// thread to exit cleanly — every real-pipe test below ends its own harness with this so a
/// failing assertion mid-test still leaves no dangling thread.
fn shutdown(mut harness: Harness) {
    harness.writer = None;
    let _ = harness.server_thread.join();
}

// ==========================================================================================
// (6) A mid-turn `session/setMode` is pending and applies at the next turn's capture
//     (docs/design/permission-modes.md §7.1 Ruling P10, §0.1 measurement (5))
// ==========================================================================================

#[test]
fn mid_turn_set_mode_is_pending_and_applies_at_the_next_turns_capture() {
    let db_path = unique_temp_db_path("mid-turn-pending");
    let dir = unique_temp_dir("mid-turn-pending");
    let ingredients = Ingredients::new(
        vec![
            sleep_turn_script("s1"),
            vec![end_turn_step("second turn done")],
        ],
        allow_policy,
        denying_approver,
    );
    let mut harness = start_server(&db_path, ingredients);
    let session = handshake_create_subscribe(&mut harness, &dir);

    send(
        &mut harness,
        4,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("run sleep")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    // Routing debug fix (2026-09-20, concurrent-turns.md §4.3): `Response::TurnSubmitted` now
    // answers at ACCEPTANCE, before the turn thread has even started, so this response is read
    // right here rather than after the mid-turn round trip below — see `wait_for_turn_ended`'s
    // own doc for why the old completion-shaped call site would hang. concurrent-turns-plan.md
    // Task 6's reshape (concurrent-turns.md §2.2, §8.1) means the response carries no `reason`
    // at all any more — the real outcome is read off the stream below.
    match response_for(&mut harness, 4) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let approval = wait_for_approval_request(&mut harness);
    assert_eq!(approval, ApprovalId(0));

    // Mid-turn: the turn above is still blocked in its approval wait when this lands.
    send(
        &mut harness,
        5,
        Request::SetMode {
            session: session.clone(),
            mode: PermissionMode::Plan,
        },
    );
    match response_for(&mut harness, 5) {
        Response::ModeSet { mode, pending, .. } => {
            assert_eq!(mode, PermissionMode::Plan);
            assert!(pending, "a mid-turn setMode must answer pending: true");
        }
        other => panic!("expected ModeSet, got {other:?}"),
    }

    send(
        &mut harness,
        6,
        Request::ApprovalResponse {
            approval,
            decision: ApprovalDecision::AllowOnce,
        },
    );
    let _ = response_for(&mut harness, 6);

    // The ack above is fire-and-forget the instant dispatch routes the decision to the turn
    // thread (`route`'s own `ApprovalResponse` arm) — it does not wait for the turn to actually
    // finish running the tool. `get_events` right after it would race the turn's own remaining
    // appends, so wait for the durable `TurnEnded` first.
    wait_for_turn_ended(&mut harness);

    // The running turn's OWN decision (the sleep call, Ask'd under the CAPTURED Ask mode) is
    // unaffected by the pending Plan — it ran, exactly as it would with no setMode at all.
    let events_after_turn_one = get_events(&mut harness, 7, &session);
    let s1_result = tool_results(&events_after_turn_one)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("s1"))
        .expect("a ToolResult exists for s1");
    assert!(
        matches!(s1_result.outcome, ToolOutcome::Ok { .. }),
        "turn 1's own decision must be unchanged by the pending mode: {:?}",
        s1_result.outcome
    );

    send(
        &mut harness,
        8,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("go again")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    match response_for(&mut harness, 8) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }
    wait_for_turn_ended(&mut harness);

    let events = get_events(&mut harness, 9, &session);
    let mode_changes: Vec<&JournalEvent> = journal_events(&events)
        .into_iter()
        .filter(|j| matches!(j, JournalEvent::PermissionModeChanged { .. }))
        .collect();
    assert_eq!(
        mode_changes.len(),
        2,
        "exactly two PermissionModeChanged events by the next turn's first step: {mode_changes:?}"
    );
    match mode_changes[0] {
        JournalEvent::PermissionModeChanged { from, to, pending } => {
            assert_eq!(*from, PermissionMode::Ask);
            assert_eq!(*to, PermissionMode::Plan);
            assert!(*pending, "the mid-turn append itself");
        }
        other => panic!("unexpected: {other:?}"),
    }
    match mode_changes[1] {
        JournalEvent::PermissionModeChanged { from, to, pending } => {
            assert_eq!(*from, PermissionMode::Ask);
            assert_eq!(*to, PermissionMode::Plan);
            assert!(
                !*pending,
                "the SECOND event, appended at turn 2's capture, applies it"
            );
        }
        other => panic!("unexpected: {other:?}"),
    }

    shutdown(harness);
}

// ==========================================================================================
// (7) A pending approval outlives a mode change; the gate's own event sequence is
//     byte-identical to the same run with no mode change (docs/design/permission-modes.md
//     §7.2 Ruling P11, §0.1 measurement (5))
// ==========================================================================================

fn gate_relevant_bodies(events: &[Event], call_id: &ToolCallId) -> Vec<EventBody> {
    events
        .iter()
        .filter(|e| match &e.body {
            EventBody::Journal(JournalEvent::ToolCallDispatched { call, .. }) => call == call_id,
            EventBody::Journal(JournalEvent::ApprovalRequested { call, .. }) => call == call_id,
            EventBody::Journal(JournalEvent::ApprovalDecided { call, .. }) => call == call_id,
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => &r.call == call_id,
            _ => false,
        })
        .map(|e| e.body.clone())
        .collect()
}

#[test]
fn a_pending_approval_outlives_a_mode_change_and_the_gate_sequence_is_byte_identical() {
    let call_id = ToolCallId::new("s1");

    // ---- baseline: no mode change at all ----
    let events_baseline = {
        let db_path = unique_temp_db_path("outlive-baseline");
        let dir = unique_temp_dir("outlive-baseline");
        let ingredients = Ingredients::new(
            vec![sleep_turn_script("s1")],
            allow_policy,
            denying_approver,
        );
        let mut harness = start_server(&db_path, ingredients);
        let session = handshake_create_subscribe(&mut harness, &dir);

        send(
            &mut harness,
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("run sleep")],
                effort: None,
                checks: None,
                skills: vec![],
            },
        );
        // Routing debug fix (2026-09-20, concurrent-turns.md §4.3): read at acceptance, right
        // after send — see `wait_for_turn_ended`'s own doc.
        match response_for(&mut harness, 4) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        let approval = wait_for_approval_request(&mut harness);
        send(
            &mut harness,
            5,
            Request::ApprovalResponse {
                approval,
                decision: ApprovalDecision::AllowOnce,
            },
        );
        let _ = response_for(&mut harness, 5);
        wait_for_turn_ended(&mut harness);
        let events = get_events(&mut harness, 6, &session);
        shutdown(harness);
        events
    };

    // ---- the same script, but a mode change lands WHILE the approval is outstanding ----
    let events_with_mode_change = {
        let db_path = unique_temp_db_path("outlive-mode-change");
        let dir = unique_temp_dir("outlive-mode-change");
        let ingredients = Ingredients::new(
            vec![sleep_turn_script("s1")],
            allow_policy,
            denying_approver,
        );
        let mut harness = start_server(&db_path, ingredients);
        let session = handshake_create_subscribe(&mut harness, &dir);

        send(
            &mut harness,
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("run sleep")],
                effort: None,
                checks: None,
                skills: vec![],
            },
        );
        match response_for(&mut harness, 4) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        let approval = wait_for_approval_request(&mut harness);
        send(
            &mut harness,
            5,
            Request::SetMode {
                session: session.clone(),
                mode: PermissionMode::Plan,
            },
        );
        let _ = response_for(&mut harness, 5);
        send(
            &mut harness,
            6,
            Request::ApprovalResponse {
                approval,
                decision: ApprovalDecision::AllowOnce,
            },
        );
        let _ = response_for(&mut harness, 6);
        wait_for_turn_ended(&mut harness);
        let events = get_events(&mut harness, 7, &session);
        shutdown(harness);
        events
    };

    let baseline_gate = gate_relevant_bodies(&events_baseline, &call_id);
    let mode_change_gate = gate_relevant_bodies(&events_with_mode_change, &call_id);
    assert!(
        !baseline_gate.is_empty(),
        "the filter must actually have matched something"
    );
    assert_eq!(
        baseline_gate, mode_change_gate,
        "Ruling P11 (§7.2): a mode change never touches an outstanding ApprovalRequested — the \
         gate's own appended event sequence for the call must be byte-identical whether or not \
         a mode change landed during the wait"
    );
}

// ==========================================================================================
// (8) A cancelled pending mode change does not apply (docs/design/permission-modes.md §6.2
//     Ruling P9a, §0.1 measurement (5))
// ==========================================================================================

#[test]
fn a_cancelled_pending_mode_change_leaves_the_next_turn_in_ask() {
    let db_path = unique_temp_db_path("cancelled-pending");
    let dir = unique_temp_dir("cancelled-pending");
    let ingredients = Ingredients::new(
        vec![
            sleep_turn_script("s1"),
            vec![
                tool_use_step(call(
                    "w1",
                    "write",
                    serde_json::json!({ "path": "notes.txt", "content": "hello" }),
                )),
                end_turn_step("wrote it"),
            ],
        ],
        allow_policy,
        denying_approver,
    );
    let mut harness = start_server(&db_path, ingredients);
    let session = handshake_create_subscribe(&mut harness, &dir);

    send(
        &mut harness,
        4,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("run sleep")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    match response_for(&mut harness, 4) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }
    let approval = wait_for_approval_request(&mut harness);

    send(
        &mut harness,
        5,
        Request::SetMode {
            session: session.clone(),
            mode: PermissionMode::Plan,
        },
    );
    match response_for(&mut harness, 5) {
        Response::ModeSet { mode, pending, .. } => {
            assert_eq!(mode, PermissionMode::Plan);
            assert!(pending);
        }
        other => panic!("expected ModeSet, got {other:?}"),
    }
    // The cancellation: naming the mode STILL in force (Ask) while a DIFFERENT mode (Plan) is
    // outstanding is NOT idempotent — Ruling P9a measures idempotence against the EFFECTIVE
    // target (the outstanding Plan), not the in-force mode, so this appends a cancelling event
    // rather than being silently swallowed.
    send(
        &mut harness,
        6,
        Request::SetMode {
            session: session.clone(),
            mode: PermissionMode::Ask,
        },
    );
    match response_for(&mut harness, 6) {
        Response::ModeSet { mode, pending, .. } => {
            assert_eq!(mode, PermissionMode::Ask);
            assert!(
                pending,
                "Ruling P9a: cancelling an outstanding change is still pending until the next turn resolves it"
            );
        }
        other => panic!("expected ModeSet, got {other:?}"),
    }

    send(
        &mut harness,
        7,
        Request::ApprovalResponse {
            approval,
            decision: ApprovalDecision::AllowOnce,
        },
    );
    let _ = response_for(&mut harness, 7);
    wait_for_turn_ended(&mut harness);

    send(
        &mut harness,
        8,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("write it")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    match response_for(&mut harness, 8) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }
    wait_for_turn_ended(&mut harness);

    let events = get_events(&mut harness, 9, &session);
    let mode_changes: Vec<&JournalEvent> = journal_events(&events)
        .into_iter()
        .filter(|j| matches!(j, JournalEvent::PermissionModeChanged { .. }))
        .collect();
    assert_eq!(
        mode_changes.len(),
        3,
        "the Plan append, the cancelling Ask append, and turn 2's own resolving append: \
         {mode_changes:?}"
    );

    let w1_result = tool_results(&events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("w1"))
        .expect("a ToolResult exists for w1");
    match &w1_result.outcome {
        ToolOutcome::Ok { .. } => {}
        other => panic!(
            "turn 2 must run in Ask (the cancelled Plan change never applied), so `write` must \
             succeed: {other:?}"
        ),
    }

    shutdown(harness);
}

// ==========================================================================================
// (9) A child spawned after a mid-turn setMode inherits the parent turn's CAPTURED mode, not
//     the pending one (docs/design/permission-modes.md §9's subagents row)
// ==========================================================================================

#[test]
fn a_child_spawned_after_a_mid_turn_set_mode_inherits_the_parents_captured_mode() {
    let db_path = unique_temp_db_path("child-inherit");
    let dir = unique_temp_dir("child-inherit");
    init_repo(&dir);

    let parent_turn: TurnScript = vec![
        tool_use_step(bash_call("s1", "sleep 0")),
        tool_use_step(call(
            "task1",
            "task",
            serde_json::json!({
                "description": "write a file",
                "prompt": "please write a file",
                "model": "child"
            }),
        )),
        end_turn_step("parent done"),
    ];
    // `begin`'s validation call — its script is never streamed (`TurnDelegate`'s own doc; every
    // subagents fixture in this crate carries the identical single-harmless-step placeholder).
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    let child_turn: TurnScript = vec![
        tool_use_step(call(
            "child-write-1",
            "write",
            serde_json::json!({ "path": "child.txt", "content": "hello from the child" }),
        )),
        end_turn_step("child done"),
    ];

    let ingredients = Ingredients::new(
        vec![parent_turn, begin_validation_turn, child_turn],
        allow_policy,
        denying_approver,
    )
    .with_subagents(enabled_subagents());
    let mut harness = start_server(&db_path, ingredients);
    let session = handshake_create_subscribe(&mut harness, &dir);

    send(
        &mut harness,
        4,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("wait, then delegate")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    match response_for(&mut harness, 4) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }
    let approval = wait_for_approval_request(&mut harness);

    // Mid-turn, BEFORE the `task` call's own step runs: the pending Plan must not reach the
    // child spawned later in this same turn.
    send(
        &mut harness,
        5,
        Request::SetMode {
            session: session.clone(),
            mode: PermissionMode::Plan,
        },
    );
    match response_for(&mut harness, 5) {
        Response::ModeSet { mode, pending, .. } => {
            assert_eq!(mode, PermissionMode::Plan);
            assert!(pending);
        }
        other => panic!("expected ModeSet, got {other:?}"),
    }

    send(
        &mut harness,
        6,
        Request::ApprovalResponse {
            approval,
            decision: ApprovalDecision::AllowOnce,
        },
    );
    let _ = response_for(&mut harness, 6);
    wait_for_turn_ended(&mut harness);

    let parent_events = get_events(&mut harness, 7, &session);
    let (child, settled) = {
        let journal = journal_events(&parent_events);
        let child = journal
            .iter()
            .find_map(|j| match j {
                JournalEvent::ChildSpawned { child, call } if *call == ToolCallId::new("task1") => {
                    Some(child.clone())
                }
                _ => None,
            })
            .expect("parent log has a ChildSpawned for task1");
        let settled = journal
            .iter()
            .find_map(|j| match j {
                JournalEvent::ChildSettled { child: c, outcome } if *c == child => Some(*outcome),
                _ => None,
            })
            .expect("parent log has a ChildSettled");
        (child, settled)
    };
    assert_eq!(settled, ChildOutcome::Completed);

    let child_events = get_events(&mut harness, 8, &child);
    let child_write = tool_results(&child_events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("child-write-1"))
        .expect("a ToolResult exists for the child's write call");
    match &child_write.outcome {
        ToolOutcome::Ok { .. } => {}
        other => panic!(
            "the child must inherit the PARENT TURN'S CAPTURED mode (Ask), never the still-\
             pending Plan change — got {other:?}"
        ),
    }

    // And the parent's OWN pending change is still just the one mid-turn append — it has not
    // applied yet, since no second turn has started for the parent.
    let parent_mode_changes: Vec<&JournalEvent> = journal_events(&parent_events)
        .into_iter()
        .filter(|j| matches!(j, JournalEvent::PermissionModeChanged { .. }))
        .collect();
    assert_eq!(
        parent_mode_changes.len(),
        1,
        "only the mid-turn append so far: {parent_mode_changes:?}"
    );

    shutdown(harness);
}
