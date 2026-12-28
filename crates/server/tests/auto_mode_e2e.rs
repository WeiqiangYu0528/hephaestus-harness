//! auto-mode-plan.md Task 8 — end to end: `PermissionMode::Auto` wired at all four turn-
//! construction sites (`dispatch_submit_turn_inline`, `Server::spawn_turn_thread`'s closure,
//! `TurnDelegate::run`, `ChannelTurnDelegate::run`), and the `session/setMode { mode: "auto" }`
//! refusal on a host whose sandbox does not enforce.
//!
//! Fixtures copied from `permission_modes_e2e.rs` (scripted provider, `denying_approver()`, real
//! tools, a temp git repo as cwd) — no shared test-support crate in this workspace, per that
//! file's own precedent. Most assertions use the bare `.handle()` topology (no genuine
//! concurrency needed — `Server::with_ingredients` never calls `enable_turn_threads`, so every
//! turn runs on `dispatch_submit_turn_inline`, site 1, and a blocking `task` child runs through
//! `TurnDelegate::run`, site 3). The detached-child test needs the real thing a background
//! child needs — `Server::enable_turn_threads`, which `hephaestus_server::serve` turns on
//! unconditionally at its own entry (CLAUDE.md) — so it uses the real-pipe `serve()` topology,
//! exercising `Server::spawn_turn_thread`, site 2.
//!
//! No real network beyond a loopback `TcpListener` this suite itself binds (never actually
//! reachable through the sandbox — that unreachability is the point), no OS processes beyond
//! `git` (Global Constraint 21, `permission_modes_e2e.rs`'s own choice): `git` is required by
//! the commit test and must fail loudly, never skip silently.

#![allow(clippy::too_many_lines)]

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hephaestus_core::ingredients::SubagentConfig;
use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Policy, PrefixWitness, Provider,
    ProviderError, ProviderEvent, ProviderStream, RecordingApprover, RequestParams, SessionConfig,
    ShapedRequest, ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ApprovalDecision, ContentBlock, DrainMode, Event, EventBody, JournalEvent, PermissionMode, Seq,
    SessionId, StopReason, SurfaceEvent, SyntheticReason, ToolCallId, ToolCallRef, ToolOutcome,
    TurnEndReason,
};
use hephaestus_protocol::{
    ClientMessage, JsonRpcVersion, Outcome, PROTOCOL_VERSION, Request, RequestId, Response,
    ServerMessage,
};
use hephaestus_server::{AgentIngredients, Server, SessionStore, serve};

// ==========================================================================================
// Shared fixture plumbing (copied from permission_modes_e2e.rs's own, not shared — no
// test-support crate exists in this workspace).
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
    let dir = std::env::temp_dir().join(format!("heph-auto-mode-e2e-{tag}-{}", unique_suffix()));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

fn unique_temp_db_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("heph-auto-mode-e2e-{tag}-{}.db", unique_suffix()))
}

/// `git init`s `dir` and gives it a local identity, so `git commit` (the Task 8 §7 measurement,
/// `auto_bash_can_commit` below) succeeds without depending on the host's own `~/.gitconfig`.
/// Global Constraint 21: `git` is required by this suite and must fail loudly, never skip
/// silently.
fn init_repo(dir: &Path) {
    let status = std::process::Command::new("git")
        .arg("init")
        .arg("--quiet")
        .current_dir(dir)
        .status()
        .expect("git must be on PATH for this suite (Global Constraint 21)");
    assert!(status.success(), "git init failed in fixture at {dir:?}");
    for (key, value) in [
        ("user.email", "auto-mode-e2e@example.com"),
        ("user.name", "auto-mode-e2e"),
    ] {
        let status = std::process::Command::new("git")
            .args(["config", key, value])
            .current_dir(dir)
            .status()
            .expect("git must be on PATH for this suite (Global Constraint 21)");
        assert!(
            status.success(),
            "git config {key} failed in fixture at {dir:?}"
        );
    }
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

/// A per-turn scripted provider: each `stream()` call pops the next step's event script — every
/// other e2e file's `ScriptedProvider`, copied rather than shared.
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-auto-mode-e2e"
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
                provider: "scripted-auto-mode-e2e".to_string(),
                model: "scripted-auto-mode-e2e".to_string(),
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

fn allowing_approver() -> Box<dyn Approver> {
    Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce))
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
/// `build()` call), a caller-chosen `Policy`/`Approver` pair — the served path's real production
/// `AllowlistPolicy::v1()` by default. `ModePolicy`/`wrap_session_policy`/`wrap_child_mode_policy`
/// compose OUTSIDE it, wired by `dispatch_submit_turn_inline`/`spawn_turn_thread`/
/// `TurnDelegate`/`ChannelTurnDelegate` themselves — this fixture never touches the mode.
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
                    model: "scripted-auto-mode-e2e".to_string(),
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

    /// ctx-window-plan.md Task 2's forced override (CLAUDE.md's own recorded gap): answering
    /// directly avoids draining this fixture's scripted `build()` queue on `session/create`.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

// ==========================================================================================
// Bare-server helpers (`.handle()`, no pipes; site 1 / site 3).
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
            client: "auto-mode-e2e/0".to_string(),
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
            model: "scripted-auto-mode-e2e".to_string(),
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

/// The `Synthetic` origin's own text — where a mode-prelude injection lands
/// (`PreludeInjection { origin: UserOrigin::Synthetic, .. }`, `crates/server/src/dispatch.rs`).
fn synthetic_user_message_texts(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::UserMessage(m))
                if m.origin == hephaestus_events::UserOrigin::Synthetic =>
            {
                Some(
                    m.content
                        .iter()
                        .filter_map(|b| match b {
                            ContentBlock::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join(""),
                )
            }
            _ => None,
        })
        .collect()
}

fn joined_text(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// Pulls the `[exit N]` marker `crates/tools/src/tools/bash.rs`'s `assemble_body` appends to a
/// real (non-timed-out) bash run's output — a non-zero exit is `ToolOutcome::Ok`, never an
/// error (that tool's own doc), so this is how the tests below tell "ran and failed" from
/// "denied".
///
/// **Only ever `Some` for a genuine failure.** `assemble_body`'s own match (bash.rs) appends
/// `[exit N]` exclusively from the `ExecStatus::Exited { code }` arm that is reached only when
/// `code != 0` — the `code: 0` arm never formats a `[exit 0]` marker; it appends the unrelated
/// literal `[no output; exit 0]` when both streams were empty, and appends nothing at all when a
/// successful command printed anything. So `exit_code(text) == Some(0)` can never be produced by
/// a real run and must never be asserted for — that was this test file's actual defect (the
/// `auto_bash_can_commit` failure this comment sits next to): a successful `git commit` prints to
/// stdout, so its body carries no status marker whatsoever and `exit_code` correctly, if
/// confusingly, returned `None`. Use `bash_succeeded` below to test for success; reserve this
/// function for asserting a specific non-zero failure code.
fn exit_code(text: &str) -> Option<i32> {
    let start = text.rfind("[exit ")? + "[exit ".len();
    let end = start + text[start..].find(']')?;
    text[start..end].parse().ok()
}

/// True iff `assemble_body` shows the run succeeded: neither a `[exit N]` (non-zero exit) nor a
/// `[killed by signal N]` marker is present. A zero exit leaves no status marker at all once
/// either stream produced output, or the literal `[no output; exit 0]` when both were empty —
/// "no failure marker" is the only signal a successful run's text reliably carries (see
/// `exit_code`'s doc above for why `exit_code(text) == Some(0)` is not that signal).
fn bash_succeeded(text: &str) -> bool {
    !text.contains("[exit ") && !text.contains("[killed by signal")
}

// ==========================================================================================
// (1) The refusal, as a pure unit (auto-mode-plan.md Task 8 item 1).
// ==========================================================================================

#[test]
fn auto_mode_refusal_names_the_label() {
    let message =
        hephaestus_server::auto_mode_refusal("Unenforced { reason: \"no bwrap on PATH\" }");
    assert!(
        message.contains("auto mode needs an enforcing sandbox"),
        "{message}"
    );
    assert!(
        message.contains("Unenforced { reason: \"no bwrap on PATH\" }"),
        "the label must be carried verbatim: {message}"
    );
}

// ==========================================================================================
// (2) The four call sites, site 1 (`dispatch_submit_turn_inline`): Auto runs off-allowlist
//     `bash` with zero approvals; Ask still asks and a denying approver still denies it.
// ==========================================================================================

#[test]
fn auto_runs_off_allowlist_bash_without_approval() {
    // Ask (the default) + a denying approver: the file is never created, and exactly one
    // ApprovalRequested is logged.
    let dir_ask = unique_temp_dir("touch-ask");
    let ask_turn: TurnScript = vec![
        tool_use_step(bash_call("t", "touch made.txt")),
        end_turn_step("done"),
    ];
    let mut server = bare_server(Ingredients::new(
        vec![ask_turn],
        allow_policy,
        denying_approver,
    ));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir_ask);
    submit_turn(&mut server, 3, &session, "make it");
    let events = all_events(&mut server, 4, &session);
    assert!(!dir_ask.join("made.txt").exists());
    assert_eq!(
        journal_events(&events)
            .iter()
            .filter(|j| matches!(j, JournalEvent::ApprovalRequested { .. }))
            .count(),
        1,
        "Ask must ask exactly once for an off-allowlist bash call"
    );

    // Auto, same denying approver: the file IS created, with zero ApprovalRequested — the
    // widened cell (Ruling A0) never reaches the approver at all.
    let dir_auto = unique_temp_dir("touch-auto");
    let auto_turn: TurnScript = vec![
        tool_use_step(bash_call("t2", "touch made.txt")),
        end_turn_step("done"),
    ];
    let mut server2 = bare_server(Ingredients::new(
        vec![auto_turn],
        allow_policy,
        denying_approver,
    ));
    server2.handle(initialize_msg(1));
    let session2 = create_session_at(&mut server2, 2, &dir_auto);
    set_mode(&mut server2, 3, &session2, PermissionMode::Auto);
    submit_turn(&mut server2, 4, &session2, "make it");
    let events2 = all_events(&mut server2, 5, &session2);
    assert!(dir_auto.join("made.txt").exists());
    assert_eq!(
        journal_events(&events2)
            .iter()
            .filter(|j| matches!(j, JournalEvent::ApprovalRequested { .. }))
            .count(),
        0,
        "Auto must run the off-allowlist bash call with no approval reached"
    );
}

// ==========================================================================================
// (3) The per-mode sandbox (also site 1): Auto denies the host loopback; Ask (approved) can
//     still reach it — proving the sandbox, not merely the policy, is what changed.
// ==========================================================================================

#[test]
fn auto_bash_cannot_reach_host_loopback() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback listener");
    let port = listener.local_addr().expect("local_addr").port();
    let probe = format!("exec 3<>/dev/tcp/127.0.0.1/{port} && echo connected");

    let dir_auto = unique_temp_dir("loopback-auto");
    let auto_turn: TurnScript = vec![
        tool_use_step(bash_call("net", &probe)),
        end_turn_step("done"),
    ];
    let mut server = bare_server(Ingredients::new(
        vec![auto_turn],
        allow_policy,
        denying_approver,
    ));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir_auto);
    set_mode(&mut server, 3, &session, PermissionMode::Auto);
    submit_turn(&mut server, 4, &session, "probe");
    let events = all_events(&mut server, 5, &session);
    let result = tool_results(&events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("net"))
        .expect("ToolResult for the network probe");
    match &result.outcome {
        ToolOutcome::Ok { content } => assert!(
            !joined_text(content).contains("connected"),
            "Auto must deny outbound loopback traffic: {}",
            joined_text(content)
        ),
        other => {
            panic!("expected Ok (the sandbox denies the connection, not the policy), got {other:?}")
        }
    }

    let dir_ask = unique_temp_dir("loopback-ask");
    let ask_turn: TurnScript = vec![
        tool_use_step(bash_call("net2", &probe)),
        end_turn_step("done"),
    ];
    let mut server2 = bare_server(Ingredients::new(
        vec![ask_turn],
        allow_policy,
        allowing_approver,
    ));
    server2.handle(initialize_msg(1));
    let session2 = create_session_at(&mut server2, 2, &dir_ask);
    submit_turn(&mut server2, 3, &session2, "probe");
    let events2 = all_events(&mut server2, 4, &session2);
    let result2 = tool_results(&events2)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("net2"))
        .expect("ToolResult for the network probe");
    match &result2.outcome {
        ToolOutcome::Ok { content } => assert!(
            joined_text(content).contains("connected"),
            "Ask's sandbox is uncontrolled network — an approved call must reach it: {}",
            joined_text(content)
        ),
        other => panic!("expected Ok, got {other:?}"),
    }
    drop(listener);
}

// ==========================================================================================
// (4) The `.git` carve-out (also site 1): hooks/config stay read-only in Auto...
// ==========================================================================================

#[test]
fn auto_bash_cannot_write_git_hooks_or_config() {
    let dir = unique_temp_dir("git-protected");
    init_repo(&dir);

    let turn: TurnScript = vec![
        tool_use_step(bash_call("hooks", "touch .git/hooks/x")),
        tool_use_step(bash_call("config", "touch .git/config")),
        end_turn_step("done"),
    ];
    let mut server = bare_server(Ingredients::new(vec![turn], allow_policy, denying_approver));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    set_mode(&mut server, 3, &session, PermissionMode::Auto);
    submit_turn(&mut server, 4, &session, "go");
    let events = all_events(&mut server, 5, &session);
    assert_eq!(last_turn_ended_reason(&events), TurnEndReason::Completed);

    for id in ["hooks", "config"] {
        let result = tool_results(&events)
            .into_iter()
            .find(|r| r.call == ToolCallId::new(id))
            .unwrap_or_else(|| panic!("no ToolResult for {id}"));
        match &result.outcome {
            ToolOutcome::Ok { content } => {
                let text = joined_text(content);
                let code = exit_code(&text)
                    .unwrap_or_else(|| panic!("{id}: no [exit N] marker in {text:?}"));
                assert_ne!(
                    code, 0,
                    "{id}: a write under a protected path must fail in Auto: {text}"
                );
                // A non-zero `touch` exit is necessary but not sufficient — `touch: command not
                // found` or a missing parent directory would also land here with `code != 0` and
                // let this test pass for the wrong reason. Pin the failure to the sandbox's own
                // denial text (mode_prelude.rs's own doc: Seatbelt says "Operation not
                // permitted", bwrap says "Read-only file system"; "Permission denied" covers a
                // plain POSIX EACCES if a backend is ever unenforced) so this can't pass
                // vacuously.
                let expected_denial = [
                    "Operation not permitted",
                    "Read-only file system",
                    "Permission denied",
                ];
                assert!(
                    expected_denial.iter().any(|m| text.contains(m)),
                    "{id}: exit {code} but the text doesn't look like a sandbox denial \
                     (expected one of {expected_denial:?}): {text}"
                );
            }
            other => {
                panic!("{id}: expected Ok (a failed write, not a policy denial), got {other:?}")
            }
        }
    }
    assert!(!dir.join(".git/hooks/x").exists());
}

// ==========================================================================================
// (5) ...while `git commit` itself still succeeds (the §7 measurement, Q1's whole point).
// ==========================================================================================

#[test]
fn auto_bash_can_commit() {
    let dir = unique_temp_dir("commit");
    init_repo(&dir);
    std::fs::write(dir.join("a.txt"), "hi").expect("write a.txt");

    let turn: TurnScript = vec![
        tool_use_step(bash_call("commit", "git add -A && git commit -m x")),
        end_turn_step("done"),
    ];
    let mut server = bare_server(Ingredients::new(vec![turn], allow_policy, denying_approver));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    set_mode(&mut server, 3, &session, PermissionMode::Auto);
    submit_turn(&mut server, 4, &session, "commit it");
    let events = all_events(&mut server, 5, &session);
    assert_eq!(last_turn_ended_reason(&events), TurnEndReason::Completed);

    let result = tool_results(&events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("commit"))
        .expect("ToolResult for the commit");
    match &result.outcome {
        ToolOutcome::Ok { content } => {
            let text = joined_text(content);
            assert!(
                bash_succeeded(&text),
                "git commit must succeed in Auto (the .git carve-out excludes only hooks/config): {text}"
            );
            assert!(
                text.contains("main (root-commit)") || text.contains("1 file changed"),
                "expected git commit's own success output, not just the absence of a failure \
                 marker: {text}"
            );
        }
        other => panic!("expected Ok, got {other:?}"),
    }

    let log = std::process::Command::new("git")
        .args(["log", "--oneline"])
        .current_dir(&dir)
        .output()
        .expect("git log");
    assert!(log.status.success());
    assert!(
        !String::from_utf8_lossy(&log.stdout).trim().is_empty(),
        "git log must show the new commit"
    );
}

// ==========================================================================================
// (6) The mode prelude: injected once across two Auto turns, then the Ask prelude on leaving.
// ==========================================================================================

#[test]
fn auto_prelude_injected_once_then_ask_prelude_on_leaving() {
    let dir = unique_temp_dir("prelude");
    let turns: Vec<TurnScript> = vec![
        vec![end_turn_step("t1 done")],
        vec![end_turn_step("t2 done")],
        vec![end_turn_step("t3 done")],
    ];
    let mut server = bare_server(Ingredients::new(turns, allow_policy, denying_approver));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    set_mode(&mut server, 3, &session, PermissionMode::Auto);

    submit_turn(&mut server, 4, &session, "one");
    submit_turn(&mut server, 5, &session, "two");
    set_mode(&mut server, 6, &session, PermissionMode::Ask);
    submit_turn(&mut server, 7, &session, "three");

    let events = all_events(&mut server, 8, &session);
    let texts = synthetic_user_message_texts(&events);
    let auto_count = texts
        .iter()
        .filter(|t| t.as_str() == hephaestus_core::mode_prelude::MODE_PRELUDE_AUTO)
        .count();
    assert_eq!(
        auto_count, 1,
        "MODE_PRELUDE_AUTO must appear exactly once across two Auto turns: {texts:?}"
    );
    let ask_count = texts
        .iter()
        .filter(|t| t.as_str() == hephaestus_core::MODE_PRELUDE_ASK)
        .count();
    assert_eq!(
        ask_count, 1,
        "MODE_PRELUDE_ASK must appear once after leaving auto: {texts:?}"
    );
}

// ==========================================================================================
// (7) Switching back to Ask asks again.
// ==========================================================================================

#[test]
fn switching_back_to_ask_asks_again() {
    let dir = unique_temp_dir("switch-back");
    let turn1: TurnScript = vec![
        tool_use_step(bash_call("a", "touch a")),
        end_turn_step("done"),
    ];
    let turn2: TurnScript = vec![
        tool_use_step(bash_call("b", "touch b")),
        end_turn_step("done"),
    ];
    let mut server = bare_server(Ingredients::new(
        vec![turn1, turn2],
        allow_policy,
        denying_approver,
    ));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    set_mode(&mut server, 3, &session, PermissionMode::Auto);

    submit_turn(&mut server, 4, &session, "one");
    let events1 = all_events(&mut server, 5, &session);
    assert!(dir.join("a").exists(), "Auto must run `touch a` unasked");
    assert!(
        journal_events(&events1)
            .iter()
            .all(|j| !matches!(j, JournalEvent::ApprovalRequested { .. }))
    );

    set_mode(&mut server, 6, &session, PermissionMode::Ask);
    submit_turn(&mut server, 7, &session, "two");
    let events2 = all_events(&mut server, 8, &session);
    assert!(
        !dir.join("b").exists(),
        "back in Ask, the denying approver must deny `touch b`"
    );
    assert!(
        journal_events(&events2)
            .iter()
            .any(|j| matches!(j, JournalEvent::ApprovalRequested { .. })),
        "back in Ask, `touch b` must ask again"
    );
}

// ==========================================================================================
// (8) A blocking child inherits the parent's captured Auto mode (site 3, `TurnDelegate::run`).
// ==========================================================================================

#[test]
fn blocking_child_inherits_auto() {
    let dir = unique_temp_dir("child-auto");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback listener");
    let port = listener.local_addr().expect("local_addr").port();
    let probe = format!("exec 3<>/dev/tcp/127.0.0.1/{port} && echo connected");

    let parent_turn: TurnScript = vec![
        tool_use_step(call(
            "task-auto",
            "task",
            serde_json::json!({ "description": "probe the sandbox", "prompt": "probe" }),
        )),
        end_turn_step("parent done"),
    ];
    // `TurnDelegate::begin`'s own validation call — its script is never streamed
    // (subagents_e2e.rs's own precedent) — one harmless step is enough.
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    let child_turn: TurnScript = vec![
        tool_use_step(bash_call("child-net", &probe)),
        end_turn_step("child done"),
    ];

    let ingredients = Ingredients::new(
        vec![parent_turn, begin_validation_turn, child_turn],
        allow_policy,
        denying_approver,
    )
    .with_subagents(enabled_subagents());
    let mut server = bare_server(ingredients);
    server.handle(initialize_msg(1));
    let parent = create_session_at(&mut server, 2, &dir);
    set_mode(&mut server, 3, &parent, PermissionMode::Auto);

    submit_turn(&mut server, 4, &parent, "delegate");
    let parent_events = all_events(&mut server, 5, &parent);
    let child = journal_events(&parent_events)
        .iter()
        .find_map(|j| match j {
            JournalEvent::ChildSpawned { child, .. } => Some(child.clone()),
            _ => None,
        })
        .expect("parent log has a ChildSpawned");

    let child_events = all_events(&mut server, 6, &child);
    let result = tool_results(&child_events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("child-net"))
        .expect("ToolResult for the child's network probe");
    match &result.outcome {
        ToolOutcome::Ok { content } => assert!(
            !joined_text(content).contains("connected"),
            "a blocking child of an Auto parent must inherit the network deny: {}",
            joined_text(content)
        ),
        other => panic!(
            "expected Ok (the child's off-allowlist bash must run unasked, then be denied by \
             the sandbox, not by policy), got {other:?}"
        ),
    }
    drop(listener);
}

// ==========================================================================================
// Real-pipe harness (`serve()`) — the one assertion that needs a genuine background child:
// `Server::enable_turn_threads`, which only `serve`/`serve_stdio` turn on (site 2,
// `Server::spawn_turn_thread`).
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

/// Reads raw frames until an `approval/request` notification arrives, returning its id.
///
/// Needed only by this file's threaded Ask-mode positive controls (re-review item C): on the
/// bare `.handle()` topology this whole file otherwise uses, an `Ask` decision resolves
/// synchronously through whatever `Approver` `Ingredients` was built with (`allowing_approver`
/// here), so those tests never need this. On the real threaded `serve()` path, with a genuine
/// connected client — this harness itself — the SAME `Ask` decision instead routes through
/// `ChannelApprover`, which raises `Notification::ApprovalRequest` and blocks on
/// `approval/respond`; it only falls back to the ingredients-built approver when nobody is
/// listening, which is not this harness's situation. `poll_events`/`get_events` cannot see this:
/// it is a raw `Notification`, never a `JournalEvent` `get_events` would return.
fn wait_for_approval(harness: &mut Harness) -> hephaestus_protocol::ApprovalId {
    loop {
        let frame = read_frame(harness).expect("EOF before an approval/request notification");
        if let ServerMessage::Notification(n) = &frame
            && let hephaestus_protocol::Notification::ApprovalRequest { approval, .. } =
                &n.notification
        {
            return *approval;
        }
    }
}

fn handshake_create(harness: &mut Harness, cwd: &Path) -> SessionId {
    send(
        harness,
        1,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "auto-mode-e2e/0".to_string(),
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
            model: "scripted-auto-mode-e2e".to_string(),
            parent: None,
            forked_from: None,
        },
    );
    match response_for(harness, 2) {
        Response::SessionCreated { summary } => summary.id,
        other => panic!("expected SessionCreated, got {other:?}"),
    }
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

/// Polls `get_events(session)` until `until` is satisfied — the background child's own turn
/// runs on a separate thread (`Server::spawn_turn_thread`), asynchronously, so a bare read here
/// would race it (`subagents_e2e.rs`'s own documented reason for polling rather than reading
/// once).
fn poll_events(
    harness: &mut Harness,
    next_id: &mut u64,
    session: &SessionId,
    until: impl Fn(&[Event]) -> bool,
) -> Vec<Event> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        *next_id += 1;
        let events = get_events(harness, *next_id, session);
        if until(&events) {
            return events;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for events on {session:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Closes the client -> server pipe and waits for the server thread to exit cleanly.
fn shutdown(mut harness: Harness) {
    harness.writer = None;
    let _ = harness.server_thread.join();
}

// ==========================================================================================
// (9) A DETACHED (background) child of an Auto parent does NOT inherit Auto — spec §8.5's
//     narrower ruling: a detached child keeps folding Ask, wrapped in `NoAsk` (site 2).
// ==========================================================================================

#[test]
fn detached_child_of_auto_parent_denies_off_allowlist_bash() {
    let db_path = unique_temp_db_path("detached-auto");
    let dir = unique_temp_dir("detached-auto");

    let parent_turn: TurnScript = vec![
        tool_use_step(call(
            "task-bg",
            "task",
            serde_json::json!({
                "description": "probe",
                "prompt": "probe in the background",
                "background": true,
            }),
        )),
        end_turn_step("parent done"),
    ];
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    let child_turn: TurnScript = vec![
        tool_use_step(bash_call("child-off-allowlist", "touch child-made.txt")),
        end_turn_step("child done"),
    ];

    let ingredients = Ingredients::new(
        vec![parent_turn, begin_validation_turn, child_turn],
        allow_policy,
        denying_approver,
    )
    .with_subagents(enabled_subagents());

    let mut harness = start_server(&db_path, ingredients);
    let parent = handshake_create(&mut harness, &dir);

    send(
        &mut harness,
        3,
        Request::SetMode {
            session: parent.clone(),
            mode: PermissionMode::Auto,
        },
    );
    match response_for(&mut harness, 3) {
        Response::ModeSet { .. } => {}
        other => panic!("expected ModeSet, got {other:?}"),
    }

    send(
        &mut harness,
        4,
        Request::SubmitTurn {
            session: parent.clone(),
            content: vec![ContentBlock::text("background it")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    match response_for(&mut harness, 4) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let mut next_id = 100u64;
    let parent_events = poll_events(&mut harness, &mut next_id, &parent, |events| {
        journal_events(events)
            .iter()
            .any(|j| matches!(j, JournalEvent::ChildSpawned { .. }))
    });
    let child = journal_events(&parent_events)
        .iter()
        .find_map(|j| match j {
            JournalEvent::ChildSpawned { child, .. } => Some(child.clone()),
            _ => None,
        })
        .expect("ChildSpawned");

    let child_events = poll_events(&mut harness, &mut next_id, &child, |events| {
        tool_results(events)
            .iter()
            .any(|r| r.call == ToolCallId::new("child-off-allowlist"))
    });
    let result = tool_results(&child_events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("child-off-allowlist"))
        .expect("ToolResult for the child's off-allowlist bash call");
    match &result.outcome {
        ToolOutcome::Synthetic { reason, .. } => {
            assert_eq!(
                *reason,
                SyntheticReason::Denied,
                "a detached child must NOT inherit the parent's Auto widening (auto-mode.md §8.5)"
            );
        }
        other => panic!(
            "expected Synthetic {{ Denied }} (the detached child keeps folding Ask, wrapped in \
             NoAsk), got {other:?}"
        ),
    }
    assert!(!dir.join("child-made.txt").exists());

    shutdown(harness);
}

// ==========================================================================================
// (10) `session/setMode { mode: "auto" }` is idempotent (GC 18): a second identical call
//      appends nothing.
// ==========================================================================================

#[test]
fn set_mode_auto_is_idempotent() {
    let dir = unique_temp_dir("idempotent");
    let mut server = bare_server(Ingredients::new(vec![], allow_policy, denying_approver));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let pending1 = set_mode(&mut server, 3, &session, PermissionMode::Auto);
    assert!(!pending1);
    let before = all_events(&mut server, 4, &session);

    let pending2 = set_mode(&mut server, 5, &session, PermissionMode::Auto);
    assert!(!pending2);
    let after = all_events(&mut server, 6, &session);

    assert_eq!(
        before.len(),
        after.len(),
        "a second identical setMode auto must append nothing (GC 18)"
    );
}

// ==========================================================================================
// (11) Same probe as (3) above, but through the REAL threaded turn path (`serve()`, site 2,
//      `Server::spawn_turn_thread`) rather than the bare `.handle()` topology every other Auto
//      test in this file uses (this file's own top-of-file doc: `transport::serve`/
//      `serve_stdio` call `Server::enable_turn_threads` unconditionally at their own entry, so
//      every real daemon's top-level turn takes this path, never `dispatch_submit_turn_inline`).
//      Guards `agent.set_permission_sandbox(mode)` inside `Server::spawn_turn_thread`'s own
//      `'agent_ready` block (`crates/server/src/dispatch.rs`, the threaded top-level turn's own
//      call, currently around line 5396) — delete that call and this bash probe reaches the
//      host loopback listener (Ask's sandbox, uncontrolled network) instead of being denied, so
//      the `!... .contains("connected")` assertion below fails.
#[test]
fn threaded_auto_bash_cannot_reach_host_loopback() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback listener");
    let port = listener.local_addr().expect("local_addr").port();
    // `echo STARTED` first (re-review item C): a sandbox that failed to start, or a `bash`
    // lacking `/dev/tcp`, would ALSO produce output missing "connected" — the assertion this
    // test exists to make would then pass for the wrong reason. `STARTED` proves the confined
    // process actually ran before this test reads anything into "connected" being absent.
    let probe = format!("echo STARTED && exec 3<>/dev/tcp/127.0.0.1/{port} && echo connected");

    let db_path = unique_temp_db_path("threaded-loopback-auto");
    let dir = unique_temp_dir("threaded-loopback-auto");
    let auto_turn: TurnScript = vec![
        tool_use_step(bash_call("net", &probe)),
        end_turn_step("done"),
    ];
    let ingredients = Ingredients::new(vec![auto_turn], allow_policy, denying_approver);
    let mut harness = start_server(&db_path, ingredients);
    let session = handshake_create(&mut harness, &dir);

    send(
        &mut harness,
        3,
        Request::SetMode {
            session: session.clone(),
            mode: PermissionMode::Auto,
        },
    );
    match response_for(&mut harness, 3) {
        Response::ModeSet { .. } => {}
        other => panic!("expected ModeSet, got {other:?}"),
    }

    send(
        &mut harness,
        4,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("probe")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    match response_for(&mut harness, 4) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let mut next_id = 100u64;
    let events = poll_events(&mut harness, &mut next_id, &session, |events| {
        tool_results(events)
            .iter()
            .any(|r| r.call == ToolCallId::new("net"))
    });

    assert!(
        journal_events(&events)
            .iter()
            .all(|j| !matches!(j, JournalEvent::ApprovalRequested { .. })),
        "Auto must run the off-allowlist bash call unasked on the threaded path too"
    );

    let result = tool_results(&events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("net"))
        .expect("ToolResult for the network probe");
    match &result.outcome {
        ToolOutcome::Ok { content } => {
            let text = joined_text(content);
            assert!(
                text.contains("STARTED"),
                "the sandbox must actually have started for this denial to mean anything: {text}"
            );
            assert!(
                !text.contains("connected"),
                "Auto must deny outbound loopback traffic on the threaded path too: {text}"
            );
        }
        other => {
            panic!("expected Ok (the sandbox denies the connection, not the policy), got {other:?}")
        }
    }

    // Positive control (re-review item C): the IDENTICAL probe, in Ask mode with the approval
    // auto-granted (mirrors every other Ask-mode control in this file, e.g.
    // `auto_bash_cannot_reach_host_loopback` above), run on the SAME threaded `serve()` path,
    // DOES print "connected". Without this, the denial above could just as well mean "this
    // `bash` has no `/dev/tcp`" or "the sandbox never started" — both would also produce output
    // without "connected".
    let control_db_path = unique_temp_db_path("threaded-loopback-auto-control");
    let control_dir = unique_temp_dir("threaded-loopback-auto-control");
    let control_turn: TurnScript = vec![
        tool_use_step(bash_call("net-control", &probe)),
        end_turn_step("done"),
    ];
    let control_ingredients = Ingredients::new(vec![control_turn], allow_policy, allowing_approver);
    let mut control_harness = start_server(&control_db_path, control_ingredients);
    let control_session = handshake_create(&mut control_harness, &control_dir);

    // `approval/request` is a push NOTIFICATION, delivered only to a SUBSCRIBED connection
    // (`ControlInbox::request_approval`, `crates/server/src/controls.rs`) — an ordinary
    // connected-but-unsubscribed client (what `handshake_create` alone leaves this harness as)
    // never receives it and would stall the `Ask` for the full approval timeout with nobody
    // able to answer it. `stream/subscribe` from `Seq(0)` is what this file's OTHER Ask-mode
    // controls never needed (they run on the bare `.handle()` topology, where an `Ask`
    // resolves synchronously through the ingredients-built `Approver` with no notification
    // involved at all).
    send(
        &mut control_harness,
        3,
        Request::Subscribe {
            session: control_session.clone(),
            from_seq: Seq(0),
        },
    );
    match response_for(&mut control_harness, 3) {
        Response::Subscribed { .. } => {}
        other => panic!("expected Subscribed, got {other:?}"),
    }

    // Ask is the session's default mode — no `SetMode` needed, same as this file's other
    // Ask-mode controls.
    send(
        &mut control_harness,
        4,
        Request::SubmitTurn {
            session: control_session.clone(),
            content: vec![ContentBlock::text("probe")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    match response_for(&mut control_harness, 4) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    // Unlike the bare `.handle()` topology's Ask-mode controls elsewhere in this file, a
    // connected client on the real threaded path gets an actual `approval/request` notification
    // for this `Ask` decision and must answer it explicitly (`wait_for_approval`'s own doc).
    let approval = wait_for_approval(&mut control_harness);
    send(
        &mut control_harness,
        5,
        Request::ApprovalResponse {
            approval,
            decision: ApprovalDecision::AllowOnce,
        },
    );
    match response_for(&mut control_harness, 5) {
        Response::ApprovalRecorded { .. } => {}
        other => panic!("expected ApprovalRecorded, got {other:?}"),
    }

    let mut control_next_id = 100u64;
    let control_events = poll_events(
        &mut control_harness,
        &mut control_next_id,
        &control_session,
        |events| {
            tool_results(events)
                .iter()
                .any(|r| r.call == ToolCallId::new("net-control"))
        },
    );
    let control_result = tool_results(&control_events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("net-control"))
        .expect("ToolResult for the control network probe");
    match &control_result.outcome {
        ToolOutcome::Ok { content } => assert!(
            joined_text(content).contains("connected"),
            "Ask's sandbox is uncontrolled network — an approved call must reach it, which is \
             what proves the probe itself works and the Auto denial above is real: {}",
            joined_text(content)
        ),
        other => panic!("expected Ok, got {other:?}"),
    }
    shutdown(control_harness);

    shutdown(harness);
    drop(listener);
}

// ==========================================================================================
// (12) A BLOCKING (non-background) child of an Auto parent, through the real threaded turn
//      path — the threaded counterpart of (8) `blocking_child_inherits_auto` above. That test
//      uses the inline `.handle()` topology, where a blocking child always runs through
//      `TurnDelegate::run` (site 3) — it never touches `ChannelTurnDelegate` at all, because
//      `dispatch_submit_turn_inline` never threads the parent turn in the first place. Guards
//      `agent.set_permission_sandbox(self.parent_mode)` inside `ChannelTurnDelegate::run`
//      (`crates/server/src/delegate.rs`, currently around line 997) — delete that call and the
//      child's bash probe below reaches the host loopback listener instead of being denied,
//      failing the `!... .contains("connected")` assertion.
#[test]
fn threaded_blocking_child_inherits_auto_sandbox() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback listener");
    let port = listener.local_addr().expect("local_addr").port();
    // `echo STARTED` first (re-review item C, same reasoning as
    // `threaded_auto_bash_cannot_reach_host_loopback`): proves the child's confined process
    // actually ran, so "no connected in the output" cannot be mistaken for "the sandbox never
    // started" or "this bash has no /dev/tcp".
    let probe = format!("echo STARTED && exec 3<>/dev/tcp/127.0.0.1/{port} && echo connected");

    let db_path = unique_temp_db_path("threaded-child-auto");
    let dir = unique_temp_dir("threaded-child-auto");

    let parent_turn: TurnScript = vec![
        tool_use_step(call(
            "task-auto",
            "task",
            serde_json::json!({ "description": "probe the sandbox", "prompt": "probe" }),
        )),
        end_turn_step("parent done"),
    ];
    // `ChannelTurnDelegate::begin`'s own model-validation call (step 3, `self.ingredients.build`)
    // — its script is never streamed (mirrors `blocking_child_inherits_auto`'s identical
    // `begin_validation_turn` above); one harmless step is enough.
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    let child_turn: TurnScript = vec![
        tool_use_step(bash_call("child-net", &probe)),
        end_turn_step("child done"),
    ];

    let ingredients = Ingredients::new(
        vec![parent_turn, begin_validation_turn, child_turn],
        allow_policy,
        denying_approver,
    )
    .with_subagents(enabled_subagents());

    let mut harness = start_server(&db_path, ingredients);
    let parent = handshake_create(&mut harness, &dir);

    send(
        &mut harness,
        3,
        Request::SetMode {
            session: parent.clone(),
            mode: PermissionMode::Auto,
        },
    );
    match response_for(&mut harness, 3) {
        Response::ModeSet { .. } => {}
        other => panic!("expected ModeSet, got {other:?}"),
    }

    send(
        &mut harness,
        4,
        Request::SubmitTurn {
            session: parent.clone(),
            content: vec![ContentBlock::text("delegate")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    match response_for(&mut harness, 4) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let mut next_id = 100u64;
    let parent_events = poll_events(&mut harness, &mut next_id, &parent, |events| {
        journal_events(events)
            .iter()
            .any(|j| matches!(j, JournalEvent::ChildSpawned { .. }))
    });
    let child = journal_events(&parent_events)
        .iter()
        .find_map(|j| match j {
            JournalEvent::ChildSpawned { child, .. } => Some(child.clone()),
            _ => None,
        })
        .expect("parent log has a ChildSpawned");

    let child_events = poll_events(&mut harness, &mut next_id, &child, |events| {
        tool_results(events)
            .iter()
            .any(|r| r.call == ToolCallId::new("child-net"))
    });

    assert!(
        journal_events(&child_events)
            .iter()
            .all(|j| !matches!(j, JournalEvent::ApprovalRequested { .. })),
        "a blocking child of an Auto parent must run its off-allowlist bash unasked, threaded too"
    );

    let result = tool_results(&child_events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("child-net"))
        .expect("ToolResult for the child's network probe");
    match &result.outcome {
        ToolOutcome::Ok { content } => {
            let text = joined_text(content);
            assert!(
                text.contains("STARTED"),
                "the child's sandbox must actually have started for this denial to mean \
                 anything: {text}"
            );
            assert!(
                !text.contains("connected"),
                "a blocking child of an Auto parent must inherit the network deny on the \
                 threaded path too: {text}"
            );
        }
        other => panic!(
            "expected Ok (the child's off-allowlist bash must run unasked, then be denied by \
             the sandbox, not by policy), got {other:?}"
        ),
    }

    // Positive control (re-review item C): the IDENTICAL probe, in Ask mode with the approval
    // auto-granted, on the SAME threaded `serve()` path, DOES print "connected". Deliberately
    // NOT routed through a second `task` delegation: a CHILD's policy is always wrapped in
    // `NoAsk` (subagents.md §5.3) regardless of the parent's mode, and `NoAsk` sits OUTSIDE
    // `ModePolicy` in the stack — only `Auto`'s `ModePolicy` arm promotes an `Ask` decision to
    // `Allow` before `NoAsk` ever sees it (`ModePolicy::decide`, `crates/core/src/policy.rs`).
    // An Ask-mode child's off-allowlist bash call therefore ALWAYS denies before reaching the
    // sandbox at all — measured: an earlier version of this control routed through a second
    // `task` call under an Ask-mode parent and every run failed
    // `Synthetic { reason: Denied, message: "would have asked an operator for approval, but \
    // nobody can be asked on behalf of a child session" }`, never reaching a sandbox to
    // measure. A plain top-level Ask turn is what actually proves the property this control
    // needs — that THIS probe script, run under an uncontrolled-network sandbox with a real
    // approval, DOES print "connected" — ruling out "this bash has no /dev/tcp" as an
    // explanation for the child denial above; `STARTED` in that same result already proves the
    // CHILD's own sandbox started.
    let control_db_path = unique_temp_db_path("threaded-child-auto-control");
    let control_dir = unique_temp_dir("threaded-child-auto-control");
    let control_turn: TurnScript = vec![
        tool_use_step(bash_call("child-net-control", &probe)),
        end_turn_step("done"),
    ];
    let control_ingredients = Ingredients::new(vec![control_turn], allow_policy, allowing_approver);
    let mut control_harness = start_server(&control_db_path, control_ingredients);
    let control_session = handshake_create(&mut control_harness, &control_dir);

    // `approval/request` is a push notification delivered only to a SUBSCRIBED connection
    // (`wait_for_approval`'s own doc) — subscribe first, same as the sibling control in
    // `threaded_auto_bash_cannot_reach_host_loopback` above.
    send(
        &mut control_harness,
        3,
        Request::Subscribe {
            session: control_session.clone(),
            from_seq: Seq(0),
        },
    );
    match response_for(&mut control_harness, 3) {
        Response::Subscribed { .. } => {}
        other => panic!("expected Subscribed, got {other:?}"),
    }

    // Ask is the session's default mode — no `SetMode` needed.
    send(
        &mut control_harness,
        4,
        Request::SubmitTurn {
            session: control_session.clone(),
            content: vec![ContentBlock::text("probe")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    match response_for(&mut control_harness, 4) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let approval = wait_for_approval(&mut control_harness);
    send(
        &mut control_harness,
        5,
        Request::ApprovalResponse {
            approval,
            decision: ApprovalDecision::AllowOnce,
        },
    );
    match response_for(&mut control_harness, 5) {
        Response::ApprovalRecorded { .. } => {}
        other => panic!("expected ApprovalRecorded, got {other:?}"),
    }

    let mut control_next_id = 100u64;
    let control_events = poll_events(
        &mut control_harness,
        &mut control_next_id,
        &control_session,
        |events| {
            tool_results(events)
                .iter()
                .any(|r| r.call == ToolCallId::new("child-net-control"))
        },
    );
    let control_result = tool_results(&control_events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new("child-net-control"))
        .expect("ToolResult for the control network probe");
    match &control_result.outcome {
        ToolOutcome::Ok { content } => assert!(
            joined_text(content).contains("connected"),
            "Ask's sandbox is uncontrolled network — an approved call must reach it, which is \
             what proves the probe itself works and the child denial above is real: {}",
            joined_text(content)
        ),
        other => panic!("expected Ok, got {other:?}"),
    }
    shutdown(control_harness);

    shutdown(harness);
    drop(listener);
}
