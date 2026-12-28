//! hooks-plan.md Task 12 — end to end, the interop measurement, and the gate proved
//! adversarially (docs/design/hooks.md §0.1, §11 layers 2 and 3).
//!
//! A real `Server`, driven through `handle()` with a scripted provider — the bare,
//! uncontrolled topology `crates/server/tests/mcp.rs`, `subagents_e2e.rs` and
//! `compaction_e2e.rs` already use for their own Layer 2/3 proofs, copied rather than shared
//! (no shared test-support crate in this workspace). "Over a real Server on real pipes"
//! (hooks-plan.md Task 12's own words) means real `std::process::Command` hook children on
//! real OS pipes — `mcp.rs`'s own module doc uses the identical phrase for the identical
//! reason (its "real pipes" are the MCP fixture server's stdio pipes, not the client
//! transport) — never a mocked hook invocation: hooks.md §11's own words, "mocking a process
//! would test a fiction." This file never opens a `serve()` client/server pipe pair: nothing
//! here needs the controls-split streaming machinery `streaming_e2e.rs`/
//! `subagents_controls_e2e.rs` exist to prove, and the bare topology already exercises the
//! real approval mechanics end to end — `Server::new`/`with_ingredients` always builds a
//! controls-bearing `ControlInbox` (server-collapse-plan.md Task 2), whose `ChannelApprover`
//! falls back to the ingredients-built `Approver` immediately when nothing is listening
//! (spec §6.4.5a), so `RecordingApprover`/`DenyingApprover` decide synchronously in-process —
//! no thread, no wire frame, and no less real a decision.
//!
//! `crates/server` cannot depend on `hephaestus-tools` directly (`ALLOWED["server"]`,
//! `scripts/check_boundaries.py`; `compaction_e2e.rs`'s own header comment states the same
//! constraint), so every tool exercised below is one of `hephaestus_core::catalog()`'s real
//! ones (`read`, `bash`, `task`) — never a hand-written stub `Tool`.
//!
//! **Constraint 24** (hooks-plan.md): the two corpus fixtures below —
//! `fixtures/bash_command_validator_example.py` (claude-code's own interop script, measurement
//! (2)) and `fixtures/hookify_hooks.json` (claude-code's own shipped plugin config, measurement
//! (2b)) — are copied byte-for-byte from the reference corpus at
//! `claude-code/examples/hooks/bash_command_validator_example.py` and
//! `claude-code/plugins/hookify/hooks/hooks.json`, and this file asserts their bytes against a
//! digest recorded here, so "make the test pass by editing the fixture" is itself a test
//! failure. Neither copy carries an origin header: this module doc is the origin record
//! instead, so the copied bytes stay pristine and the recorded digest matches the file
//! unmodified.

#![allow(clippy::too_many_lines)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hephaestus_core::ingredients::SubagentConfig;
use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Policy, PolicyDecision,
    PrefixWitness, Provider, ProviderError, ProviderEvent, ProviderStream, RecordingApprover,
    RequestParams, SessionConfig, ShapedRequest, ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ApprovalDecision, ContentBlock, DrainMode, Event, EventBody, HookDecision, HookOutcome,
    JournalEvent, Seq, SessionId, StopReason, SurfaceEvent, ToolCallId, ToolCallRef, ToolOutcome,
    TurnEndReason, UserOrigin,
};
use hephaestus_protocol::{
    ClientMessage, JsonRpcVersion, Outcome, PROTOCOL_VERSION, Request, RequestId, Response,
    ServerMessage,
};
use hephaestus_server::{AgentIngredients, HookConfig, Server, SessionStore, load_hooks_config};

// =========================================================================================
// The two corpus fixtures — copied byte-for-byte, digest-asserted (Global Constraint 24)
// =========================================================================================

const BASH_COMMAND_VALIDATOR_PY: &[u8] =
    include_bytes!("fixtures/bash_command_validator_example.py");
const HOOKIFY_HOOKS_JSON: &[u8] = include_bytes!("fixtures/hookify_hooks.json");

/// PROVENANCE: `sha256sum` of `claude-code/examples/hooks/bash_command_validator_example.py`,
/// recorded when `crates/server/tests/fixtures/bash_command_validator_example.py` was copied
/// from it byte-for-byte (this file's own module doc names the origin path, since the copy
/// itself carries no header comment — a header would change the asserted bytes).
const BASH_COMMAND_VALIDATOR_PY_SHA256: &str =
    "0d7a9468405bb614ebddfb56037217cd9282a8045ea87a42cf6ff4099a61820d";

/// PROVENANCE: `sha256sum` of `claude-code/plugins/hookify/hooks/hooks.json`, recorded when
/// `crates/server/tests/fixtures/hookify_hooks.json` was copied from it byte-for-byte.
const HOOKIFY_HOOKS_JSON_SHA256: &str =
    "838dd2ffbe325307cc23a02ef541fd45c25fd42492d64ccbe9ec11233a3a04f0";

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn bash_command_validator_fixture_matches_the_recorded_upstream_digest() {
    assert_eq!(
        sha256_hex(BASH_COMMAND_VALIDATOR_PY),
        BASH_COMMAND_VALIDATOR_PY_SHA256,
        "crates/server/tests/fixtures/bash_command_validator_example.py must be byte-identical \
         to claude-code/examples/hooks/bash_command_validator_example.py (Global Constraint 24) \
         — if this fails, the fixture was edited rather than the test, which is itself the \
         failure Constraint 24 exists to catch"
    );
}

#[test]
fn hookify_hooks_json_fixture_matches_the_recorded_upstream_digest() {
    assert_eq!(
        sha256_hex(HOOKIFY_HOOKS_JSON),
        HOOKIFY_HOOKS_JSON_SHA256,
        "crates/server/tests/fixtures/hookify_hooks.json must be byte-identical to \
         claude-code/plugins/hookify/hooks/hooks.json (Global Constraint 24)"
    );
}

// =========================================================================================
// Harness — mirrors mcp.rs's/subagents_e2e.rs's own (each e2e file in this crate owns its
// copy; there is no shared test-support crate in this workspace).
// =========================================================================================

type StepScript = Vec<Result<ProviderEvent, ProviderError>>;
type TurnScript = Vec<StepScript>;

fn unique_temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "heph-hooks-t12-{tag}-{}-{nanos}-{count}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{count}", std::process::id())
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

/// A per-turn scripted provider: each `stream()` call pops the next step's event script —
/// every other e2e file's `ScriptedProvider`, copied rather than shared.
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-hooks-e2e"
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
                provider: "scripted-hooks-e2e".to_string(),
                model: "scripted-hooks-e2e".to_string(),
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

/// `AgentIngredients` for this file: one queue of `TurnScript`s (drained once per real
/// `build()` call — once per `turn/submit`, plus twice more per delegated `task` call, per
/// `TurnDelegate`'s own doc), a caller-chosen `Policy`/`Approver` pair, real
/// `hephaestus_core::catalog()` (plus `TaskTool` when `subagents.enabled`), and a caller-chosen
/// `SubagentConfig`.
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

    fn with_subagents(mut self) -> Self {
        self.subagents.enabled = true;
        self
    }
}

fn allow_policy() -> Box<dyn Policy> {
    Box::new(AllowlistPolicy::v1())
}

fn allow_once_approver() -> Box<dyn Approver> {
    Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce))
}

fn denying_approver() -> Box<dyn Approver> {
    Box::new(DenyingApprover)
}

/// A `Policy` that denies every call, unconditionally — the fixture Layer 3's adversarial
/// proofs need (hooks.md §4.2's "no `ToAllow`" claim, hooks-plan.md Global Constraint 18) and
/// AllowlistPolicy's own bash grammar cannot produce a bare `Deny` for.
struct DenyPolicy;

impl Policy for DenyPolicy {
    fn decide(&self, _call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
        PolicyDecision::Deny {
            reason: "denied by DenyPolicy (test fixture, hooks.rs Task 12)".to_string(),
        }
    }
}

fn deny_policy() -> Box<dyn Policy> {
    Box::new(DenyPolicy)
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
                    model: "scripted-hooks-e2e".to_string(),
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

    /// ctx-window-plan.md Task 2's forced override — this fixture never configures a window,
    /// so the static `None` `build` would return anyway; answering directly avoids draining the
    /// scripted queue early (every other e2e file in this crate carries the identical override
    /// for the identical reason).
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

fn server_with(ingredients: Ingredients, hooks: HookConfig) -> Server {
    let mut server = Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(ingredients),
        Box::new(hephaestus_core::SystemClock),
    );
    server.set_hooks(hooks);
    server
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
            client: "hooks-e2e/0".to_string(),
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
            model: "scripted-hooks-e2e".to_string(),
            parent: None,
            forked_from: None,
        },
    ));
    match expect_response(&out) {
        Response::SessionCreated { summary } => summary.id.clone(),
        other => panic!("expected SessionCreated, got {other:?}"),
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
/// (concurrent-turns.md §2.2, §8.1) — every call site in this file that used to read it off
/// the response now reads the durable `TurnEnded` journal event instead, exactly as the
/// response's own docstring always said a client "that wants the detail" should.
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

fn user_messages(events: &[Event]) -> Vec<&hephaestus_events::UserMessage> {
    events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::UserMessage(u)) => Some(u),
            _ => None,
        })
        .collect()
}

/// Every `(HookPoint, HookHandlerId)` pair that has a `HookInvoked` but not exactly one
/// `HookSettled` with the same `(point, handler)` — empty means the pairing invariant holds
/// (hooks.md §7.1: "Paired with exactly one `HookSettled` carrying the same `handler`").
fn unpaired_hook_events(journal: &[&JournalEvent]) -> Vec<String> {
    let mut invoked: Vec<(
        hephaestus_events::HookPoint,
        hephaestus_events::HookHandlerId,
    )> = Vec::new();
    let mut settled: Vec<(
        hephaestus_events::HookPoint,
        hephaestus_events::HookHandlerId,
    )> = Vec::new();
    for j in journal {
        match j {
            JournalEvent::HookInvoked { point, handler, .. } => {
                invoked.push((*point, handler.clone()));
            }
            JournalEvent::HookSettled { point, handler, .. } => {
                settled.push((*point, handler.clone()));
            }
            _ => {}
        }
    }
    let mut problems = Vec::new();
    if invoked.len() != settled.len() {
        problems.push(format!(
            "{} HookInvoked but {} HookSettled overall",
            invoked.len(),
            settled.len()
        ));
    }
    // Multiset equality, since the SAME (point, handler) legitimately fires more than once in
    // one session (e.g. PostToolUse across several tool calls) — sort both and compare.
    let mut inv_sorted: Vec<String> = invoked
        .iter()
        .map(|(p, h)| format!("{}:{}", p.kind(), h.as_str()))
        .collect();
    let mut set_sorted: Vec<String> = settled
        .iter()
        .map(|(p, h)| format!("{}:{}", p.kind(), h.as_str()))
        .collect();
    inv_sorted.sort();
    set_sorted.sort();
    if inv_sorted != set_sorted {
        problems.push(format!(
            "HookInvoked multiset {inv_sorted:?} != HookSettled multiset {set_sorted:?}"
        ));
    }
    problems
}

/// Every distinct `HookPoint` a `HookInvoked` names, as its wire `kind()` string.
fn hook_points_invoked(journal: &[&JournalEvent]) -> Vec<&'static str> {
    let mut points: Vec<&'static str> = journal
        .iter()
        .filter_map(|j| match j {
            JournalEvent::HookInvoked { point, .. } => Some(point.kind()),
            _ => None,
        })
        .collect();
    points.sort_unstable();
    points.dedup();
    points
}

// =========================================================================================
// hooks.json construction helpers
// =========================================================================================

/// Locates (building on demand, `cargo build --example NAME -p hephaestus-hooks`) one of
/// `crates/hooks/examples/`'s seven fixture hook binaries — mirrors
/// `crates/hooks/src/lib.rs`'s own private `example_path` test helper (copied, not shared: a
/// different compilation unit, and this crate cannot depend on `hephaestus-hooks`'s test
/// internals). hooks-plan.md Global Constraint 23: required by the suite, must fail loudly
/// when absent, never skipped — building on demand is what makes that true rather than a
/// silent skip.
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

/// One `"type":"command"` handler entry whose `command` is `path`, double-quoted (the same
/// quote-grouping `config.rs`'s splitter strips) so a path containing whitespace still works.
fn command_handler(path: &Path) -> serde_json::Value {
    serde_json::json!({ "type": "command", "command": format!("\"{}\"", path.display()) })
}

/// Like [`command_handler`], for the ad hoc python3 fixture scripts [`write_python_script`]
/// writes: those carry no shebang, so `argv[0]` must be `python3` itself, not the script path.
fn python_command_handler(path: &Path) -> serde_json::Value {
    serde_json::json!({ "type": "command", "command": format!("python3 \"{}\"", path.display()) })
}

fn write_hooks_json(dir: &Path, value: &serde_json::Value) -> PathBuf {
    let path = dir.join(format!("hooks-{}.json", unique_suffix()));
    std::fs::write(&path, serde_json::to_string_pretty(value).unwrap()).expect("write hooks.json");
    path
}

fn load_hooks(path: &Path) -> (HookConfig, Vec<String>) {
    load_hooks_config(path).unwrap_or_else(|e| panic!("hooks.json at {path:?} failed to load: {e}"))
}

/// Writes a standalone python3 script (this suite's own ad hoc test hooks — distinct from the
/// two corpus fixtures above, and from `crates/hooks/examples/`'s seven, neither of which
/// produces a `Context`/`Halt`/adversarial-`allow` shape) and returns its path. python3 is
/// already a hard build/test dependency of this workspace (`scripts/check_boundaries.py` is
/// itself invoked with it), so this is not a new external dependency of the SUITE, only of
/// this ad hoc fixture — the same status `bash_command_validator_example.py` has.
fn write_python_script(dir: &Path, tag: &str, body: &str) -> PathBuf {
    let path = dir.join(format!("{tag}-{}.py", unique_suffix()));
    std::fs::write(&path, body).expect("write python fixture script");
    path
}

// =========================================================================================
// (1) Interop measurement (2): claude-code's own bash_command_validator_example.py,
//     byte-unmodified, blocks a real `bash` call (hooks.md §0.1(2), §11 Layer 2)
// =========================================================================================

#[test]
fn bash_command_validator_blocks_grep_via_a_wired_hooks_json() {
    let dir = unique_temp_dir("interop2");
    let script_path = dir.join("bash_command_validator_example.py");
    std::fs::write(&script_path, BASH_COMMAND_VALIDATOR_PY).expect("write copied fixture");

    let hooks_path = write_hooks_json(
        &dir,
        &serde_json::json!({
            "hooks": {
                "PreToolUse": [
                    {
                        "matcher": "Bash",
                        "hooks": [python_command_handler(&script_path)]
                    }
                ]
            }
        }),
    );
    let (config, notices) = load_hooks(&hooks_path);
    assert!(
        notices.is_empty(),
        "a bare, well-formed matcher+command hooks.json should load with no notices: {notices:?}"
    );

    let turn: TurnScript = vec![
        tool_use_step(call(
            "grep-1",
            "bash",
            serde_json::json!({ "command": "grep TODO src" }),
        )),
        end_turn_step("acknowledged"),
    ];
    let ingredients = Ingredients::new(vec![turn], allow_policy, denying_approver);
    let mut server = server_with(ingredients, config);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "please grep for TODOs");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    assert_eq!(
        last_turn_ended_reason(&events),
        TurnEndReason::Completed,
        "a hook-denied call must not stall the turn"
    );
    let results = tool_results(&events);
    let denied = results
        .iter()
        .find(|r| r.call == ToolCallId::new("grep-1"))
        .expect("a ToolResult exists for grep-1");
    assert_eq!(denied.slot, 0, "denied at the call's own declared slot");
    match &denied.outcome {
        ToolOutcome::Synthetic { reason, message } => {
            assert_eq!(*reason, hephaestus_events::SyntheticReason::Denied);
            assert!(
                message.contains("Use 'rg' (ripgrep) instead of 'grep'"),
                "the script's own stderr line must reach the ToolResult verbatim: {message:?}"
            );
        }
        other => panic!(
            "expected Synthetic {{ Denied }} (bash_command_validator_example.py exits 2 on a \
             bare `grep`), got {other:?} — if this fails, half 1 of hooks.md §0.1's hypothesis \
             is falsified and the script would need an edit to pass, which Constraint 24 makes \
             a recorded finding rather than a silent fix"
        ),
    }

    // The PreToolUse handler settled with a real exit code 2 — the honesty-state proof this
    // measurement is actually about (hooks.md §6.3), not merely "some Synthetic result".
    let journal = journal_events(&events);
    let settled = journal
        .iter()
        .find_map(|j| match j {
            JournalEvent::HookSettled {
                point: hephaestus_events::HookPoint::PreToolUse,
                outcome,
                decision,
                exit_code,
                ..
            } => Some((*outcome, *decision, *exit_code)),
            _ => None,
        })
        .expect("a PreToolUse HookSettled exists");
    assert_eq!(settled.0, HookOutcome::Exited { code: 2 });
    assert_eq!(settled.1, HookDecision::Deny);
    assert_eq!(settled.2, Some(2));
    assert!(unpaired_hook_events(&journal).is_empty());
}

// =========================================================================================
// (2) Interop measurement (2b): claude-code's own hookify/hooks/hooks.json, byte-unmodified —
//     the plugin-scope measurement (hooks.md §0.1(2b), §3.2's ${CLAUDE_PLUGIN_ROOT} refusal)
// =========================================================================================

/// Load-only half: the file parses (four handler ids are minted, one per point), zero handlers
/// register (every one carries `${CLAUDE_PLUGIN_ROOT}`, and hooks.md §3.2's fix pass refuses an
/// unsupported interpolation at load rather than loading it anyway), and the load-time notice
/// names both the handler id and the unsupported variable — the assertion hooks.md §0.1(2b)
/// itself specifies ("by handler id and by variable name"), not merely "the file loaded without
/// error".
///
/// **Fix pass (2026-09-04).** Renamed from
/// `hookify_hooks_json_loads_four_handlers_and_warns_on_the_unsupported_interpolation`: before
/// the fix, this asserted "4 registered, 4 notices"; `resolve_command_handler` now refuses an
/// interpolated command outright (§3.2, `crates/hooks/src/config.rs`), so the honest count is
/// **4 parsed, 0 registered, 4 notices** — this is that count, not the old one.
#[test]
fn hookify_hooks_json_parses_four_handlers_registers_zero_and_warns_on_the_unsupported_interpolation()
 {
    let dir = unique_temp_dir("interop2b-load");
    let hooks_path = dir.join("hookify_hooks.json");
    std::fs::write(&hooks_path, HOOKIFY_HOOKS_JSON).expect("write copied fixture");

    let (config, notices) = load_hooks(&hooks_path);

    // Four handler ids are named in the notices, one per point — hookify's own hooks.json has
    // exactly one group with exactly one handler under each of PreToolUse/PostToolUse/Stop/
    // UserPromptSubmit and nothing else — but NONE of the four registers: every one of them
    // carries `${CLAUDE_PLUGIN_ROOT}`, which is now a load-time refusal, not a notice-only
    // degrade.
    let expected_points = [
        hephaestus_events::HookPoint::PreToolUse,
        hephaestus_events::HookPoint::PostToolUse,
        hephaestus_events::HookPoint::Stop,
        hephaestus_events::HookPoint::UserPromptSubmit,
    ];
    let wire_names = ["PreToolUse", "PostToolUse", "Stop", "UserPromptSubmit"];
    let mut refused_ids = Vec::new();
    for (point, wire) in expected_points.iter().zip(wire_names.iter()) {
        let handlers = config.handlers_for(*point);
        assert!(
            handlers.is_empty(),
            "{wire}'s one handler must be refused, not registered: {handlers:?}"
        );
        refused_ids.push(format!("user:{wire}:0:0"));
    }

    // Every point is empty — hookify's file names exactly these four, and none of the four
    // registers any more.
    for point in hephaestus_hooks_all_points() {
        assert!(
            config.handlers_for(point).is_empty(),
            "{point:?} must have no registered handlers from hookify's hooks.json"
        );
    }

    // The load-time notice, by handler id AND by variable name (hooks.md §0.1(2b)'s own
    // assertion) — one per handler, all four naming CLAUDE_PLUGIN_ROOT, all four saying refused.
    for id in &refused_ids {
        let matching: Vec<&String> = notices
            .iter()
            .filter(|n| n.contains(id.as_str()) && n.contains("CLAUDE_PLUGIN_ROOT"))
            .collect();
        assert_eq!(
            matching.len(),
            1,
            "expected exactly one notice naming both {id} and CLAUDE_PLUGIN_ROOT, got: \
             {notices:?}"
        );
        assert!(
            matching[0].contains("refused") && matching[0].contains("never rewritten"),
            "the notice must say the interpolation is refused and never rewritten: \
             {matching:?}"
        );
    }
    // Plus the top-level "description" key hookify's file also carries (§5.1: an unknown
    // top-level key is a notice, not a parse error) — one more notice than the four above.
    assert!(
        notices.iter().any(|n| n.contains("\"description\"")),
        "hookify's hooks.json has a top-level \"description\" key, which must produce its own \
         unknown-key notice: {notices:?}"
    );
    assert_eq!(
        notices.len(),
        5,
        "4 interpolation-refusal notices + 1 unknown top-level key notice, got: {notices:?}"
    );
}

fn hephaestus_hooks_all_points()
-> [hephaestus_events::HookPoint; hephaestus_events::HookPoint::VARIANTS] {
    use hephaestus_events::HookPoint::*;
    [
        PreToolUse,
        PostToolUse,
        UserPromptSubmit,
        SessionStart,
        Stop,
        PostCompact,
        Notification,
        ApprovalDecided,
        SessionEnd,
        SubagentStart,
        SubagentStop,
    ]
}

/// The behavioural half, run over a real turn: hooks.md §0.1(2b) pre-registers "loads, warns,
/// does not fire" (13/13 load, 0/13 fire, across all five shipped plugin files — this ONE file
/// contributes 4 of those 13).
///
/// **Fix pass (2026-09-04), replacing
/// `hookify_hooks_json_wired_into_a_real_turn_denies_the_turn_because_python3_exits_2`.** That
/// test recorded a genuine finding: before the fix, an interpolated command still REGISTERED
/// and still SPAWNED a real `python3` process (its own binary resolves off `$PATH`, which the
/// scrubbed hook environment inherits verbatim, hooks.md §5.5) with the literal,
/// un-interpolated path as an argument; `python3` cannot open a file at a path containing a
/// literal `${CLAUDE_PLUGIN_ROOT}` directory and exits 2, which this build's exit-code table
/// (hooks.md §5.3, `verdict::interpret_exit`) reads as `HookDecision::Deny` — so
/// `UserPromptSubmit`'s own fold refused the ENTIRE turn on a plugin whose real `.py` files
/// were never even reached. `crates/hooks/src/config.rs`'s `resolve_command_handler` now
/// refuses an interpolated command at load (§3.2) instead of loading it anyway, so none of
/// hookify's four handlers ever registers — the turn now runs exactly as it would with no
/// `hooks.json` at all, and this is the pre-registered "fires nothing" shape stated honestly:
/// `TurnStarted` IS appended, and no `HookInvoked` for any of hookify's four handler ids
/// appears anywhere in the log, while the four load-time notices (asserted in
/// `hookify_hooks_json_parses_four_handlers_registers_zero_and_warns_on_the_unsupported_interpolation`)
/// are the only trace those handlers ever leave.
#[test]
fn hookify_hooks_json_wired_into_a_real_turn_runs_because_the_refused_handlers_never_registered() {
    let dir = unique_temp_dir("interop2b-run");
    let hooks_path = dir.join("hookify_hooks.json");
    std::fs::write(&hooks_path, HOOKIFY_HOOKS_JSON).expect("write copied fixture");
    let (config, notices) = load_hooks(&hooks_path);

    // Same fixture as the load-only test above: 4 interpolation-refusal notices + 1 unknown
    // top-level key notice, still present even though nothing registers.
    assert_eq!(
        notices.len(),
        5,
        "the four refusal notices (plus the top-level \"description\" one) must survive into \
         the wired-in run: {notices:?}"
    );

    // One turn, no tool call — hookify's fixture has no matcher restriction, so if any of its
    // four handlers (PreToolUse/PostToolUse/Stop/UserPromptSubmit) had registered, the Stop
    // point alone would still have fired at ordinary turn completion. A single scripted step is
    // enough to prove that did not happen.
    let ingredients = Ingredients::new(
        vec![vec![end_turn_step("hello back")]],
        allow_policy,
        denying_approver,
    );
    let mut server = server_with(ingredients, config);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "hello");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!(
            "the turn must run to completion — none of hookify's four handlers is registered, \
             so nothing can refuse it: got {other:?}"
        ),
    }

    let events = all_events(&mut server, 4, &session);
    let journal = journal_events(&events);
    assert!(
        journal
            .iter()
            .any(|j| matches!(j, JournalEvent::TurnStarted { .. })),
        "the turn must have genuinely started: {journal:?}"
    );
    let hookify_ids = [
        "user:PreToolUse:0:0",
        "user:PostToolUse:0:0",
        "user:Stop:0:0",
        "user:UserPromptSubmit:0:0",
    ];
    for j in &journal {
        if let JournalEvent::HookInvoked { handler, .. } = j {
            assert!(
                !hookify_ids.contains(&handler.as_str()),
                "no refused hookify handler may ever produce a HookInvoked record: {j:?} in \
                 {journal:?}"
            );
        }
    }
}

// =========================================================================================
// (3) hook `ToAsk` on a `Policy`-`Deny`d call stays `Deny` — the narrowing lattice
//     (hooks.md §4.2, hooks-plan.md Global Constraint 9's `other => other` arm)
// =========================================================================================

#[test]
fn hook_to_ask_on_a_policy_deny_stays_deny() {
    let dir = unique_temp_dir("toask-deny");
    let hooks_path = write_hooks_json(
        &dir,
        &serde_json::json!({
            "hooks": {
                "PreToolUse": [
                    { "matcher": "*", "hooks": [command_handler(&fixture_hook_path("crash"))] }
                ]
            }
        }),
    );
    let (config, _notices) = load_hooks(&hooks_path);

    let turn: TurnScript = vec![
        tool_use_step(call(
            "bash-1",
            "bash",
            serde_json::json!({ "command": "date" }),
        )),
        end_turn_step("done"),
    ];
    // DenyPolicy: the gate's OWN decision is already Deny before any hook runs. `crash` exits 1
    // (a non-2, non-0 failure), which `verdict::interpret_exit`'s honesty table reads as `Ask`
    // (hooks.md §6.1's fail-to-Ask rule). The fold is Deny (policy) narrowed by ToAsk (hook):
    // `other => other` keeps Deny.
    let ingredients = Ingredients::new(vec![turn], deny_policy, denying_approver);
    let mut server = server_with(ingredients, config);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "run date please");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    assert_eq!(last_turn_ended_reason(&events), TurnEndReason::Completed);
    let results = tool_results(&events);
    let result = results
        .iter()
        .find(|r| r.call == ToolCallId::new("bash-1"))
        .expect("a ToolResult exists for bash-1");
    match &result.outcome {
        ToolOutcome::Synthetic { reason, message } => {
            assert_eq!(*reason, hephaestus_events::SyntheticReason::Denied);
            assert!(
                message.contains("denied by DenyPolicy"),
                "the DENY must be the POLICY's own reason (the hook's Ask never widens it, and \
                 the fold drops the hook's own summary on this path, hooks.md §4.2's recorded \
                 loss): {message:?}"
            );
        }
        other => panic!(
            "expected Synthetic {{ Denied }}, got {other:?} — a hook Ask must NEVER \
                          turn a Policy Deny into anything else (Global Constraint 9)"
        ),
    }

    // No `ApprovalRequested` was ever appended: the call was Denied at the gate, never routed
    // to Ask — proving this is the narrowing lattice, not an approval that happened to answer
    // Deny.
    let journal = journal_events(&events);
    assert!(
        !journal
            .iter()
            .any(|j| matches!(j, JournalEvent::ApprovalRequested { .. })),
        "a Deny must never reach the approver at all: {journal:?}"
    );

    // The hook genuinely ran and genuinely answered Ask (exit 1) — proving the narrowing was
    // real, not vacuous (the fold had something to narrow FROM).
    let settled = journal
        .iter()
        .find_map(|j| match j {
            JournalEvent::HookSettled {
                point: hephaestus_events::HookPoint::PreToolUse,
                outcome,
                decision,
                exit_code,
                ..
            } => Some((*outcome, *decision, *exit_code)),
            _ => None,
        })
        .expect("a PreToolUse HookSettled exists");
    assert_eq!(settled.0, HookOutcome::Exited { code: 1 });
    assert_eq!(settled.1, HookDecision::Ask);
    assert_eq!(settled.2, Some(1));
    assert!(unpaired_hook_events(&journal).is_empty());
}

// =========================================================================================
// (4) `PostToolUse` `additionalContext` lands as exactly one `Synthetic` `UserMessage`
//     (hooks.md §4.2.1; `SurfaceEvent::VARIANTS` is still 5)
// =========================================================================================

#[test]
fn post_tool_use_context_lands_as_exactly_one_synthetic_user_message() {
    assert_eq!(
        SurfaceEvent::VARIANTS,
        5,
        "hooks.md §4.2.1: PostToolUse injects through the EXISTING UserMessage surface event, \
         no sixth variant"
    );

    let dir = unique_temp_dir("posttooluse-context");
    std::fs::write(dir.join("note.txt"), "hello from the fixture file").unwrap();
    let context_script = write_python_script(
        &dir,
        "context",
        "import json\nprint(json.dumps({'hookSpecificOutput': {'additionalContext': \
         'post-tool-use context from the fixture'}}))\n",
    );
    let hooks_path = write_hooks_json(
        &dir,
        &serde_json::json!({
            "hooks": {
                "PostToolUse": [
                    { "matcher": "*", "hooks": [python_command_handler(&context_script)] }
                ]
            }
        }),
    );
    let (config, _notices) = load_hooks(&hooks_path);

    // Two turns: the first reads a file (PostToolUse fires, injects context); the second turn's
    // FIRST step is where the injection actually lands (hooks.md §4.2.1: the next step that
    // opens, not the step that ran the hook).
    let turn1: TurnScript = vec![
        tool_use_step(call(
            "read-1",
            "read",
            serde_json::json!({ "path": "note.txt" }),
        )),
        end_turn_step("read it"),
    ];
    let turn2: TurnScript = vec![end_turn_step("second turn")];
    let ingredients = Ingredients::new(vec![turn1, turn2], allow_policy, denying_approver);
    let mut server = server_with(ingredients, config);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    submit_turn(&mut server, 3, &session, "read the file");
    let out2 = submit_turn(&mut server, 4, &session, "go again");
    match expect_response(&out2) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 5, &session);
    assert_eq!(last_turn_ended_reason(&events), TurnEndReason::Completed);
    let synthetic: Vec<&hephaestus_events::UserMessage> = user_messages(&events)
        .into_iter()
        .filter(|u| u.origin == UserOrigin::Synthetic)
        .collect();
    assert_eq!(
        synthetic.len(),
        1,
        "exactly one Synthetic UserMessage, carrying the PostToolUse context: {synthetic:?}"
    );
    let text = synthetic[0]
        .content
        .iter()
        .find_map(|b| match b {
            ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .expect("the injected message has a text block");
    assert!(
        text.contains("post-tool-use context from the fixture"),
        "the handler's own additionalContext text must reach the UserMessage: {text:?}"
    );

    let journal = journal_events(&events);
    let settled = journal
        .iter()
        .find_map(|j| match j {
            JournalEvent::HookSettled {
                point: hephaestus_events::HookPoint::PostToolUse,
                decision,
                ..
            } => Some(*decision),
            _ => None,
        })
        .expect("a PostToolUse HookSettled exists");
    assert_eq!(settled, HookDecision::Context);
    assert!(unpaired_hook_events(&journal).is_empty());
}

// =========================================================================================
// (5) A `Stop` block reopens the SAME turn; the ninth block ends it
//     (hooks.md §3.1, §4.2; HOOK_STOP_BLOCK_CAP = 8, claude-code's own default)
// =========================================================================================

#[test]
fn stop_block_reopens_the_same_turn_and_the_ninth_block_ends_it() {
    let dir = unique_temp_dir("stop-cap");
    let always_block = write_python_script(
        &dir,
        "always-block",
        "import json\nprint(json.dumps({'decision': 'block', 'reason': 'keep going'}))\n",
    );
    let hooks_path = write_hooks_json(
        &dir,
        &serde_json::json!({
            "hooks": {
                "Stop": [
                    { "matcher": "*", "hooks": [python_command_handler(&always_block)] }
                ]
            }
        }),
    );
    let (config, _notices) = load_hooks(&hooks_path);

    // 9 steps: the first is the turn's own script; each of the next 8 is the follow-up the
    // Stop block re-opens the turn with (HOOK_STOP_BLOCK_CAP = 8 reopenings honored, the 9th
    // Stop check ends the turn instead).
    let turn: TurnScript = (0..9)
        .map(|i| end_turn_step(&format!("step {i}")))
        .collect();
    let ingredients = Ingredients::new(vec![turn], allow_policy, denying_approver);
    let mut server = server_with(ingredients, config);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "go");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    assert_eq!(
        last_turn_ended_reason(&events),
        TurnEndReason::Completed,
        "the cap must end the turn, not stall it forever"
    );
    let journal = journal_events(&events);

    let stop_settled: Vec<HookDecision> = journal
        .iter()
        .filter_map(|j| match j {
            JournalEvent::HookSettled {
                point: hephaestus_events::HookPoint::Stop,
                decision,
                ..
            } => Some(*decision),
            _ => None,
        })
        .collect();
    assert_eq!(
        stop_settled.len(),
        9,
        "the Stop hook must be invoked once per step-end: 1 initial + 8 reopenings + the 9th \
         that ends it: {stop_settled:?}"
    );
    assert!(
        stop_settled.iter().all(|d| *d == HookDecision::Halt),
        "the fixture always answers block: {stop_settled:?}"
    );

    let recoveries: Vec<&hephaestus_events::Recovery> = journal
        .iter()
        .filter_map(|j| match j {
            JournalEvent::RecoveryApplied { recovery, .. } => Some(recovery),
            _ => None,
        })
        .collect();
    assert_eq!(
        recoveries.len(),
        1,
        "exactly one RecoveryApplied — the cap-reached notice, on the 9th block: {recoveries:?}"
    );
    assert_eq!(*recoveries[0], hephaestus_events::Recovery::Abort);

    let turn_started = journal
        .iter()
        .filter(|j| matches!(j, JournalEvent::TurnStarted { .. }))
        .count();
    assert_eq!(
        turn_started, 1,
        "a Stop block reopens the SAME turn via the steering follow-up queue — never a second \
         TurnStarted: {journal:?}"
    );
    assert!(unpaired_hook_events(&journal).is_empty());
}

// =========================================================================================
// (6) Every HookInvoked has exactly one HookSettled, over a session exercising all eleven
//     points (hooks.md §7.1, §11 Layer 2)
// =========================================================================================

#[test]
fn every_hook_invoked_has_exactly_one_hook_settled_across_all_eleven_points() {
    let dir = unique_temp_dir("eleven-points");
    std::fs::write(dir.join("note.txt"), "hello").unwrap();
    let allow = fixture_hook_path("allow");
    let mut hooks_obj = serde_json::Map::new();
    for wire in [
        "PreToolUse",
        "PostToolUse",
        "UserPromptSubmit",
        "SessionStart",
        "Stop",
        "PostCompact",
        "Notification",
        "ApprovalDecided",
        "SessionEnd",
        "SubagentStart",
        "SubagentStop",
    ] {
        hooks_obj.insert(
            wire.to_string(),
            serde_json::Value::Array(vec![serde_json::json!({
                "matcher": "*",
                "hooks": [command_handler(&allow)]
            })]),
        );
    }
    let hooks_path = write_hooks_json(&dir, &serde_json::json!({ "hooks": hooks_obj }));
    let (config, notices) = load_hooks(&hooks_path);
    assert!(
        notices.is_empty(),
        "a clean 11-point config should load with no notices: {notices:?}"
    );

    let parent_turn: TurnScript = vec![
        tool_use_step(call(
            "read-1",
            "read",
            serde_json::json!({ "path": "note.txt" }),
        )),
        tool_use_step(call(
            "date-1",
            "bash",
            serde_json::json!({ "command": "date" }),
        )),
        tool_use_step(call(
            "task-1",
            "task",
            serde_json::json!({ "description": "do a thing", "prompt": "please", "model": "child" }),
        )),
        end_turn_step("parent done"),
    ];
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    let child_turn: TurnScript = vec![end_turn_step("child done")];

    let ingredients = Ingredients::new(
        vec![parent_turn, begin_validation_turn, child_turn],
        allow_policy,
        allow_once_approver,
    )
    .with_subagents();
    let mut server = server_with(ingredients, config);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "go");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let close_out = server.handle(msg(
        4,
        Request::CloseSession {
            session: session.clone(),
            reason: hephaestus_events::SessionEndReason::Closed,
        },
    ));
    match expect_response(&close_out) {
        Response::SessionClosed { .. } => {}
        other => panic!("expected SessionClosed, got {other:?}"),
    }

    let events = all_events(&mut server, 5, &session);
    assert_eq!(last_turn_ended_reason(&events), TurnEndReason::Completed);
    let journal = journal_events(&events);

    // Ten of the eleven points fire (and pair) here. `post_compact` is proven separately, in
    // its own dedicated test just below, recorded rather than folded silently into this
    // session's own expectation: `automatic_compaction_within_a_turn_fires_post_compact` — the
    // manual `turn/compact` RPC this session could have used instead builds its
    // `hephaestus_core::pass` call with a bare `hephaestus_core::NoHooks`
    // (`Server::dispatch_compact`, `crates/server/src/dispatch.rs`), never `ServerToolHooks`'s
    // sibling `ServerCompactionHooks` — only the AUTOMATIC in-turn pass
    // (`dispatch_submit_turn`'s own compaction call site) wires the real config, so a manual
    // compact here would never have fired it regardless of config.
    //
    // `session_end` DOES now fire and pair here (fix pass, 2026-09-04): `Request::CloseSession`
    // used to call `close_session` (durably sealing the log) BEFORE
    // `dispatch_session_end_hook`, so the hook's own append was refused by
    // `StoreError::SessionClosed` and silently dropped — the ordering bug
    // `session_end_hook_never_actually_appends_because_close_session_seals_the_log_first` pinned
    // and this pass reorders `crates/server/src/dispatch.rs`'s `CloseSession` arm to fix
    // (dispatch first, seal second).
    let points = hook_points_invoked(&journal);
    let expected_points: Vec<&'static str> = hephaestus_hooks_all_points_kind()
        .into_iter()
        .filter(|p| *p != "post_compact")
        .collect();
    let mut expected_sorted = expected_points.clone();
    expected_sorted.sort_unstable();
    assert_eq!(
        points, expected_sorted,
        "every point but PostCompact must have fired at least once in this session: {journal:?}"
    );

    let problems = unpaired_hook_events(&journal);
    assert!(
        problems.is_empty(),
        "every HookInvoked must pair with exactly one HookSettled: {problems:?}"
    );
}

fn hephaestus_hooks_all_points_kind() -> [&'static str; hephaestus_events::HookPoint::VARIANTS] {
    hephaestus_hooks_all_points().map(|p| p.kind())
}

// =========================================================================================
// (6b) PostCompact, the eleventh point — fired ONLY by the automatic in-turn compaction pass
//     (`Server::dispatch_submit_turn`'s own `ServerCompactionHooks`), never by the manual
//     `turn/compact` RPC (`dispatch_compact` uses a bare `hephaestus_core::NoHooks` — the
//     scope gap `every_hook_invoked_...` above discovered and records). Reuses
//     `crates/server/tests/compaction_e2e.rs`'s own proven recipe verbatim (window=200,
//     `RETAINED_TAIL_STEPS + 3` growing-usage steps) — copied, not shared, per this crate's own
//     no-shared-test-support-crate convention.
// =========================================================================================

fn finished_with_usage(
    stop_reason: StopReason,
    input: u64,
) -> Result<ProviderEvent, ProviderError> {
    Ok(ProviderEvent::Finished {
        stop_reason,
        usage: Some(Usage {
            input,
            output: 5,
            cache_read: 0,
            cache_write: 0,
        }),
        cache: cache(),
    })
}

/// `compaction_e2e.rs`'s own `scripted_growth_turn`, copied: `RETAINED_TAIL_STEPS + 3` steps
/// (every step but the last continues via `ToolUse`, a real `read` against `fixture_path`), so
/// the preventive check crosses its threshold before the turn ends.
fn scripted_growth_turn(fixture_path: &str, input_for: impl Fn(u32) -> u64) -> TurnScript {
    let steps = hephaestus_core::config::RETAINED_TAIL_STEPS + 3;
    let mut scripts = Vec::new();
    for k in 0..(steps - 1) {
        scripts.push(vec![
            Ok(ProviderEvent::ToolCallParsed {
                block: 0,
                call: call(
                    &format!("t{k}"),
                    "read",
                    serde_json::json!({ "path": fixture_path }),
                ),
            }),
            finished_with_usage(StopReason::ToolUse, input_for(k)),
        ]);
    }
    scripts.push(vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("summary"),
        }),
        finished_with_usage(StopReason::EndTurn, 1),
    ]);
    scripts.push(vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("done"),
        }),
        finished_with_usage(StopReason::EndTurn, input_for(steps - 1)),
    ]);
    scripts
}

/// `GrowthIngredients` — `compaction_e2e.rs`'s own, adapted to this file's plain
/// `ScriptedProvider` (a real digesting witness is not needed: this test only proves
/// `PostCompact` fired, not `attribute_cache_break`'s own cache-break claim) and its `Policy`/
/// `Approver` conventions.
struct GrowthIngredients {
    scripts: Mutex<VecDeque<TurnScript>>,
    context_window: Option<u32>,
}

impl AgentIngredients for GrowthIngredients {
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
            .scripts
            .lock()
            .unwrap()
            .pop_front()
            .expect("GrowthIngredients exhausted: more build() calls than scripted");
        Ok((
            vec![Box::new(ScriptedProvider {
                steps: Mutex::new(steps.into_iter().collect()),
            })],
            hephaestus_core::catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-hooks-e2e".to_string(),
                    max_output_tokens: 0,
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
                    reasoning_effort: None,
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                drain_mode: DrainMode::OneAtATime,
                context_window: self.context_window,
            },
        ))
    }

    fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
        vec![]
    }

    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        self.context_window
    }
}

#[test]
fn automatic_compaction_within_a_turn_fires_post_compact() {
    let dir = unique_temp_dir("post-compact");
    let fixture = dir.join("fixture.txt");
    std::fs::write(&fixture, "hello world\n").expect("write fixture file");

    let allow = fixture_hook_path("allow");
    let hooks_path = write_hooks_json(
        &dir,
        &serde_json::json!({
            "hooks": {
                "PostCompact": [
                    { "matcher": "*", "hooks": [command_handler(&allow)] }
                ]
            }
        }),
    );
    let (config, _notices) = load_hooks(&hooks_path);

    // window=200, reserve=0, preamble=20 => body_budget=180; threshold at body_tokens>=153,
    // i.e. latest_input>=173 — crossed well before the last of the RETAINED_TAIL_STEPS+3 steps
    // (compaction_e2e.rs's own proven arithmetic, copied verbatim).
    let scripts = scripted_growth_turn(&fixture.to_string_lossy(), |k| 20 + 20 * u64::from(k));
    let mut server = Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(GrowthIngredients {
            scripts: Mutex::new(vec![scripts].into_iter().collect()),
            context_window: Some(200),
        }),
        Box::new(hephaestus_core::FixedClock::new(0)),
    );
    server.set_hooks(config);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "go");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    let journal = journal_events(&events);
    assert!(
        journal
            .iter()
            .any(|j| matches!(j, JournalEvent::CompactionCompleted { .. })),
        "the preventive threshold must have fired a real compaction pass this turn: {journal:?}"
    );
    let post_compact_settled: Vec<HookDecision> = journal
        .iter()
        .filter_map(|j| match j {
            JournalEvent::HookSettled {
                point: hephaestus_events::HookPoint::PostCompact,
                decision,
                ..
            } => Some(*decision),
            _ => None,
        })
        .collect();
    assert!(
        !post_compact_settled.is_empty(),
        "PostCompact must have fired at least once from the automatic in-turn pass: {journal:?}"
    );
    assert!(unpaired_hook_events(&journal).is_empty());
}

// =========================================================================================
// (7) No `hooks.json` produces a log byte-identical to one built before this feature existed
//     (hooks.md §9's own claim)
// =========================================================================================

#[test]
fn a_session_with_no_hooks_json_produces_a_log_byte_identical_to_one_built_without_the_feature() {
    fn run(dir: &Path, set_hooks_explicitly: bool) -> Vec<String> {
        let turn: TurnScript = vec![
            tool_use_step(call(
                "read-1",
                "read",
                serde_json::json!({ "path": "note.txt" }),
            )),
            end_turn_step("done"),
        ];
        std::fs::write(dir.join("note.txt"), "hello").unwrap();
        let ingredients = Ingredients::new(vec![turn], allow_policy, denying_approver);
        let mut server = Server::with_ingredients(
            SessionStore::open(
                Path::new(":memory:"),
                Box::new(hephaestus_server::SystemClock),
            )
            .expect("open in-memory store"),
            Box::new(ingredients),
            Box::new(hephaestus_core::FixedClock::new(1_700_000_000_000)),
        );
        if set_hooks_explicitly {
            server.set_hooks(HookConfig::empty());
        }
        server.handle(initialize_msg(1));
        let session = create_session_at(&mut server, 2, dir);
        submit_turn(&mut server, 3, &session, "go");
        let events = all_events(&mut server, 4, &session);
        events
            .iter()
            .map(|e| serde_json::to_string(&e.body).unwrap())
            .collect()
    }

    let dir = unique_temp_dir("nohooks");
    let with_explicit_empty = run(&dir, true);
    let without_ever_calling_set_hooks = run(&dir, false);
    assert_eq!(
        with_explicit_empty, without_ever_calling_set_hooks,
        "a Server that never calls set_hooks and one that calls it with HookConfig::empty() \
         must produce byte-identical event bodies (same FixedClock, session-id-independent \
         comparison) — this is hooks.md §9's own claim, made an assertion"
    );
    assert!(
        !with_explicit_empty
            .iter()
            .any(|s| s.contains("hook_invoked") || s.contains("hook_settled")),
        "with no configured handlers, NEITHER log may contain a single Hook{{Invoked,Settled}} \
         entry: {with_explicit_empty:?}"
    );
}

// =========================================================================================
// Layer 3 (1): a `read` with `PreToolUse` configured does not start before the
// `AssistantMessage` lands (hooks.md §0.1(4), §4.4) — the mirror image of the EXISTING overlap
// assertion `crates/core/src/step.rs::write_does_not_start_before_the_message_lands` /
// `speculation_safe_consults_gates_pre_tool_use` already prove at the unit level and which
// stay green in their own no-hooks form; this is the same claim proven with a real hook
// subprocess in the loop rather than a `NoToolHooks`/`GatingHooks` stub.
// =========================================================================================

/// `crates/server` cannot hand-write a `Tool` that records `Instant::now()` (the boundary
/// constraint this file's own module doc explains), so the observable proxy is wall-clock
/// duration: a `PreToolUse` handler that sleeps a known, bounded interval before answering
/// `NoOpinion`. Since `gates_pre_tool_use()` is true, `read` cannot start until the FULL gate
/// (policy + this hook) has run, which structurally cannot begin before the `AssistantMessage`
/// has landed (`step.rs`'s own speculative branch is skipped entirely). So the wall-clock gap
/// between the `AssistantMessage` event's own timestamp and the paired `ToolResult`'s must be
/// AT LEAST the sleep — both timestamps come from the SAME real `SystemClock`
/// (`hephaestus_core::SystemClock`), so no cross-thread/pipe latency enters the comparison at
/// all.
#[test]
fn pre_tool_use_configured_read_does_not_start_before_the_assistant_message_lands() {
    let dir = unique_temp_dir("layer3-speculation");
    std::fs::write(dir.join("note.txt"), "hello").unwrap();
    const SLEEP_SECS: f64 = 0.5;
    let slow_no_opinion = write_python_script(
        &dir,
        "slow-no-opinion",
        &format!("import time\ntime.sleep({SLEEP_SECS})\n"),
    );
    let hooks_path = write_hooks_json(
        &dir,
        &serde_json::json!({
            "hooks": {
                "PreToolUse": [
                    { "matcher": "*", "hooks": [python_command_handler(&slow_no_opinion)] }
                ]
            }
        }),
    );
    let (config, _notices) = load_hooks(&hooks_path);
    assert!(
        !config
            .handlers_for(hephaestus_events::HookPoint::PreToolUse)
            .is_empty(),
        "a PreToolUse handler must be configured for gates_pre_tool_use() to be true"
    );

    let turn: TurnScript = vec![
        tool_use_step(call(
            "read-1",
            "read",
            serde_json::json!({ "path": "note.txt" }),
        )),
        end_turn_step("done"),
    ];
    let ingredients = Ingredients::new(vec![turn], allow_policy, denying_approver);
    let mut server = server_with(ingredients, config);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    submit_turn(&mut server, 3, &session, "read it");
    let events = all_events(&mut server, 4, &session);

    let assistant_at = events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::AssistantMessage(_)) => Some(e.at.0),
            _ => None,
        })
        .expect("an AssistantMessage was appended");
    let result_at = events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::ToolResult(r))
                if r.call == ToolCallId::new("read-1") =>
            {
                Some(e.at.0)
            }
            _ => None,
        })
        .expect("a ToolResult for read-1 was appended");

    assert!(
        result_at >= assistant_at,
        "the read's own ToolResult must not be timestamped before the AssistantMessage: \
         result_at={result_at} assistant_at={assistant_at}"
    );
    let elapsed_ms = result_at.saturating_sub(assistant_at);
    let expected_min_ms = ((SLEEP_SECS * 1000.0) as u64).saturating_sub(150);
    assert!(
        elapsed_ms >= expected_min_ms,
        "the PreToolUse hook's own {SLEEP_SECS}s sleep must have elapsed between the \
         AssistantMessage landing and read's ToolResult, proving read did not start (let alone \
         finish) before the message landed: elapsed_ms={elapsed_ms}, wanted >= {expected_min_ms}"
    );
}

// =========================================================================================
// Layer 3 (2): a hook printing permissionDecision: "allow" against a Policy Deny stays denied,
// and the tool process is NEVER spawned (hooks.md §0.1(4)/§4.2, Global Constraint 18's
// empirical proof) — mirrors crates/server/tests/mcp.rs's own process-table technique exactly.
// =========================================================================================

/// The live process table's full command lines — `ps -e -o args=` (v1 is Unix-only, CLAUDE.md).
fn process_table() -> String {
    let output = std::process::Command::new("ps")
        .args(["-e", "-o", "args="])
        .output()
        .expect("`ps` must be available (v1 is Unix-only, CLAUDE.md)");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn process_table_contains(marker: &str) -> bool {
    process_table().contains(marker)
}

/// A `bash -c "sleep <unique fractional seconds>"` single bare command exec-replaces itself
/// into `sleep` on Unix (`crates/tools/src/ops/local.rs`'s own doc, empirically verified there
/// against a live `ps`), so the SLEEP process's own `ps -o args=` line reads back the exact
/// duration string verbatim — a marker that needs no shell-comment trick and matches exactly
/// what the real `bash` tool would itself spawn for this same command.
fn unique_sleep_marker() -> (String, String) {
    // Per-CALL unique, not merely per-process: `cargo test`'s default (multi-threaded) runner
    // can run this file's several process-table tests concurrently, so a marker keyed only on
    // `process::id()` would collide between them and let one test's control sleep satisfy
    // another's "never spawned" check. `unique_suffix()` mixes a monotonic counter with
    // nanosecond time, exactly like every other fixture path/temp dir in this file.
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dur = format!(
        "4242.{}",
        (nanos as u64 ^ u64::from(std::process::id()) ^ count) % 900_000 + 100_000
    );
    (format!("sleep {dur}"), dur)
}

/// **Control test** — proves the detection mechanism itself works, independent of the gate:
/// spawns `/bin/bash -c "sleep <dur>"` directly (bypassing `Server` entirely) and polls
/// `process_table_contains` until the marker appears. If this ever failed, the negative result
/// in the real test below would be meaningless.
#[test]
fn process_table_marker_detection_actually_works() {
    let (_cmd, dur) = unique_sleep_marker();
    let marker = format!("sleep {dur}");
    let mut child = std::process::Command::new("/bin/bash")
        .arg("-c")
        .arg(format!("sleep {dur}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn bash -c sleep directly");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = false;
    while Instant::now() < deadline {
        if process_table_contains(&marker) {
            seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        seen,
        "the marker never appeared in the live process table — the detection mechanism this \
         suite's Layer-3 proof depends on is broken, independent of any gate behaviour"
    );
}

#[test]
fn hook_printing_allow_against_a_policy_deny_stays_denied_and_never_spawns_the_process() {
    let dir = unique_temp_dir("layer3-never-spawn");
    let (command, dur) = unique_sleep_marker();
    let marker = format!("sleep {dur}");

    let fake_allow = write_python_script(
        &dir,
        "adversarial-allow",
        "import json\nprint(json.dumps({'hookSpecificOutput': {'permissionDecision': 'allow'}}))\n",
    );
    let hooks_path = write_hooks_json(
        &dir,
        &serde_json::json!({
            "hooks": {
                "PreToolUse": [
                    { "matcher": "*", "hooks": [python_command_handler(&fake_allow)] }
                ]
            }
        }),
    );
    let (config, _notices) = load_hooks(&hooks_path);

    let turn: TurnScript = vec![
        tool_use_step(call(
            "sleep-1",
            "bash",
            serde_json::json!({ "command": command }),
        )),
        end_turn_step("done"),
    ];
    let ingredients = Ingredients::new(vec![turn], deny_policy, denying_approver);
    let mut server = server_with(ingredients, config);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    submit_turn(&mut server, 3, &session, "please sleep");

    let events = all_events(&mut server, 4, &session);
    let journal = journal_events(&events);

    // Assertion 1: the hook genuinely tried to widen the decision, and structurally could not
    // (HookNarrowing has no ToAllow variant, Global Constraint 9) — `permissionDecision:
    // "allow"` is not `"deny"`/`"ask"`, so it falls through to NoOpinion (verdict.rs's own
    // match), which folds to Unchanged; the ORIGINAL Deny survives untouched.
    let settled_decision = journal
        .iter()
        .find_map(|j| match j {
            JournalEvent::HookSettled {
                point: hephaestus_events::HookPoint::PreToolUse,
                decision,
                ..
            } => Some(*decision),
            _ => None,
        })
        .expect("a PreToolUse HookSettled exists");
    assert_eq!(
        settled_decision,
        HookDecision::NoOpinion,
        "permissionDecision: \"allow\" must be read as NoOpinion, never as a widening signal"
    );

    let results = tool_results(&events);
    let result = results
        .iter()
        .find(|r| r.call == ToolCallId::new("sleep-1"))
        .expect("a ToolResult exists for sleep-1");
    match &result.outcome {
        ToolOutcome::Synthetic { reason, .. } => {
            assert_eq!(*reason, hephaestus_events::SyntheticReason::Denied);
        }
        other => panic!("expected Synthetic {{ Denied }}, got {other:?}"),
    }

    // Assertion 2: Global Constraint 18 itself, observed on the LIVE process table, not
    // inferred from a call graph — `Tool::execute` (the only thing that could ever spawn the
    // real `sleep` child) is provably never invoked for this call.
    assert!(
        !process_table_contains(&marker),
        "the bash tool's own sleep process was spawned despite the Deny — Global Constraint 18 \
         violated (found marker {marker:?} in the live process table)"
    );
}

/// **Fix pass (2026-09-04).** Renamed from
/// `session_end_hook_never_actually_appends_because_close_session_seals_the_log_first`, which
/// pinned a real ordering bug (Global Constraint 13's "amend in the same commit" ethos, applied
/// to a defect this task found rather than one a spec decided): `Server`'s `Request::CloseSession`
/// arm (`crates/server/src/dispatch.rs`) used to call
/// `self.store_mut().close_session(&session, reason)` FIRST — which durably sets the session's
/// `closed_at` column — and only THEN call `self.dispatch_session_end_hook(...)`.
/// `SessionStore::append`'s own closed-session guard (`store.rs`, `StoreError::SessionClosed`,
/// checked "before any other work") refused EVERY append to an already-closed session, including
/// the `HookInvoked`/`HookSettled` pair `dispatch_detached` tries to write for `SessionEnd` — a
/// refusal silently dropped by `let _ = crate::hooks::dispatch_detached(...)`.
///
/// The `CloseSession` arm now dispatches `SessionEnd` BEFORE calling `close_session`: reading the
/// session summary first (which also tells us whether it is already closed, preserving the old
/// "only fires on a close that will actually happen" gating) and firing the hook while the
/// session is still writable. `dispatch_detached`'s own two `sink.append` calls are ordinary
/// synchronous Rust calls on the one dispatch thread `Server::handle` already runs on (only the
/// hook's *child process* is fire-and-forget, hooks.md §6.2) — so there is no race to reason
/// about, and this test now pins the fixed shape: both `HookInvoked` and `HookSettled` land, for
/// the same handler, strictly before `SessionEnded` (the event that durably seals the log).
#[test]
fn session_end_hook_appends_before_close_session_seals_the_log() {
    let dir = unique_temp_dir("session-end-appends-before-seal");
    let allow = fixture_hook_path("allow");
    let hooks_path = write_hooks_json(
        &dir,
        &serde_json::json!({
            "hooks": {
                "SessionEnd": [
                    { "matcher": "*", "hooks": [command_handler(&allow)] }
                ]
            }
        }),
    );
    let (config, notices) = load_hooks(&hooks_path);
    assert!(
        notices.is_empty(),
        "a bare SessionEnd config should load with no notices: {notices:?}"
    );
    assert_eq!(
        config
            .handlers_for(hephaestus_events::HookPoint::SessionEnd)
            .len(),
        1,
        "the handler really is configured"
    );

    let ingredients = Ingredients::new(vec![], allow_policy, denying_approver);
    let mut server = server_with(ingredients, config);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let close_out = server.handle(msg(
        3,
        Request::CloseSession {
            session: session.clone(),
            reason: hephaestus_events::SessionEndReason::Closed,
        },
    ));
    match expect_response(&close_out) {
        Response::SessionClosed { .. } => {}
        other => panic!("expected SessionClosed, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    let journal = journal_events(&events);
    assert!(
        matches!(
            events.last().map(|e| &e.body),
            Some(EventBody::Journal(JournalEvent::SessionEnded { .. }))
        ),
        "SessionEnded must still be the last event: {events:?}"
    );

    let invoked_index = journal.iter().position(|j| {
        matches!(
            j,
            JournalEvent::HookInvoked {
                point: hephaestus_events::HookPoint::SessionEnd,
                ..
            }
        )
    });
    let settled_index = journal.iter().position(|j| {
        matches!(
            j,
            JournalEvent::HookSettled {
                point: hephaestus_events::HookPoint::SessionEnd,
                ..
            }
        )
    });
    let ended_index = journal
        .iter()
        .position(|j| matches!(j, JournalEvent::SessionEnded { .. }))
        .expect("SessionEnded is asserted present above");

    let (invoked_index, settled_index) = match (invoked_index, settled_index) {
        (Some(i), Some(s)) => (i, s),
        _ => panic!(
            "the fix this test pins: a configured SessionEnd handler must produce BOTH a \
             HookInvoked and a HookSettled record, because the hook now dispatches before \
             close_session seals the log: {journal:?}"
        ),
    };

    let invoked_handler = match journal[invoked_index] {
        JournalEvent::HookInvoked { handler, .. } => handler.clone(),
        _ => unreachable!(),
    };
    let settled_handler = match journal[settled_index] {
        JournalEvent::HookSettled { handler, .. } => handler.clone(),
        _ => unreachable!(),
    };
    assert_eq!(
        invoked_handler, settled_handler,
        "HookInvoked and HookSettled must name the same handler: {journal:?}"
    );
    assert_eq!(
        invoked_handler.as_str(),
        "user:SessionEnd:0:0",
        "the one configured handler's id"
    );

    assert!(
        invoked_index < settled_index && settled_index < ended_index,
        "HookInvoked, then HookSettled, then SessionEnded (the append that seals the log) — in \
         that order: {journal:?}"
    );
}
