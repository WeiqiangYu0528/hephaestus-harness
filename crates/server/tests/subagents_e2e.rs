//! End-to-end proof of subagents-plan.md Task 8 (docs/design/subagents.md §8.4(c)-(e)): a real
//! `Server`, driven through `handle()` with a scripted provider whose parent turn issues a real
//! `task` call, over a real `SessionStore` — the same shape every other e2e file in this crate
//! uses (`Server::with_ingredients`, the bare/uncontrolled construction, server-crate.md §6.4.6).
//!
//! **The nested-sinks proof (subagents.md §3.2) is this file's whole reason to exist**: a child
//! turn's `StoreSink` (`server::delegate::TurnDelegate::run`) is a SECOND borrow of the exact
//! same `Rc<RefCell<SessionStore>>` share the PARENT's own `StoreSink` (still alive, mid-turn)
//! holds. Nothing in `crates/core/` or `crates/server/src/delegate.rs`'s own unit tests can
//! exercise that overlap — it only exists once a real `dispatch_submit_turn` call is on the
//! stack, which is exactly what this file drives.
//!
//! Sections (1)-(2) above: no real network, no threads. Global Constraint 21 (borrowed from
//! `diffs_e2e.rs`): `git` is required by this suite's `turn/diff` assertion and must fail
//! loudly, never skip silently.
//!
//! **Section (3), added by concurrent-turns-plan.md Task 8, is different on purpose**:
//! `background: true` only exists to return before the child finishes, which the pure
//! `server.handle(...)` style above cannot observe — there is no thread for the child's own
//! turn to run on, and no `Inbound::TurnFinished` for `Server::handle_turn_finished`'s own
//! return path (concurrent-turns.md §6.3) to react to (`StoreOp::StartChildTurn`'s own doc,
//! `crates/server/src/turnsink.rs`). So section (3) opts into `Server::enable_turn_threads` and
//! drives a real `spawn_connection`/`dispatch_loop` pair over a real `std::io::pipe()` —
//! `concurrency_e2e.rs`'s own proven shape, reused here rather than reinvented, trimmed to the
//! single connection every test in this section needs.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hephaestus_core::ingredients::SubagentConfig;
use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Policy, PrefixWitness, Provider,
    ProviderError, ProviderEvent, ProviderStream, RequestParams, SessionConfig, ShapedRequest,
    ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ChildOutcome, ContentBlock, DrainMode, Event, EventBody, JournalEvent, Seq, SessionId,
    StopReason, SurfaceEvent, ToolCallId, ToolCallRef,
};
use hephaestus_protocol::{
    ClientMessage, HiddenFilter, JsonRpcVersion, Outcome, PROTOCOL_VERSION, Request, RequestId,
    Response, ServerMessage,
};
use hephaestus_server::{
    AgentIngredients, ConnectionId, Server, SessionStore, dispatch_loop, spawn_connection,
};

// ---------------------------------------------------------------------------------------
// Harness — mirrors `diffs_e2e.rs`'s own (each e2e file in this crate owns its copy; there is
// no shared test-support crate in this workspace).
// ---------------------------------------------------------------------------------------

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
        "heph-subagents-e2e-{tag}-{}-{nanos}-{count}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

/// `git init`s `dir` — Global Constraint 21 (diffs_e2e.rs's own): required, and a missing `git`
/// fails this suite loudly rather than skipping.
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

/// A per-turn scripted provider: each `stream()` call pops the next step's event script —
/// `diffs_e2e.rs`'s `ScriptedProvider`, copied rather than shared (no shared test-support crate
/// in this workspace).
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-subagents-e2e"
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
                provider: "scripted-subagents-e2e".to_string(),
                model: "scripted-subagents-e2e".to_string(),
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

/// `AgentIngredients::build` is called once per `turn/submit` (the parent's own) AND — per
/// `TurnDelegate`'s own doc — TWICE more per delegated child: once by `begin` (model
/// validation; the returned parts are discarded, never streamed) and once for real by `run`.
/// This queue is consumed in exactly that call order, so a test that spawns ONE child queues
/// THREE `TurnScript`s: the parent's own, one throwaway for `begin`'s validation call (never
/// streamed — its content is irrelevant), and the child's real one.
///
/// `catalog()` overrides the trait default to append `task` (subagents.md §7, mirroring
/// `LiveIngredients::catalog`'s own composition) — without it the parent's own `Preamble` would
/// never advertise `task` and the scripted call below would be un-callable. `subagents()`
/// overrides the trait default (`enabled: false`) with whatever this fixture configures.
struct SubagentQueueIngredients {
    turns: Mutex<VecDeque<TurnScript>>,
    subagents: SubagentConfig,
}

impl AgentIngredients for SubagentQueueIngredients {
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
            .expect("SubagentQueueIngredients exhausted: more build() calls than scripted");
        Ok((
            vec![Box::new(ScriptedProvider {
                steps: Mutex::new(steps.into_iter().collect()),
            })],
            self.catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-subagents-e2e".to_string(),
                    max_output_tokens: 1024,
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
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
        tools.push(Box::new(hephaestus_core::TaskTool));
        tools
    }

    fn subagents(&self) -> SubagentConfig {
        self.subagents
    }

    /// ctx-window-plan.md Task 2 forced this override: the trait's default `context_window`
    /// reuses `build`, whose `pop_front` above DRAINS this fixture's scripted queue — this
    /// file's own doc on `build` already flags it as call-count-sensitive (once per parent
    /// turn, twice more per delegated child). Every `session/create`/`session/resume`/
    /// `session/list` now also asks for this session's window before the first real turn runs,
    /// which would silently consume a scripted entry early and desync that count. This fixture
    /// never configures a window, so the static `None` `build` would return anyway.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

fn server_with_turns(turns: Vec<TurnScript>, subagents: SubagentConfig) -> Server {
    Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(SubagentQueueIngredients {
            turns: Mutex::new(turns.into_iter().collect()),
            subagents,
        }),
        Box::new(hephaestus_core::FixedClock::new(1_700_000_000_000)),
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
            client: "subagents-e2e/0".to_string(),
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
            model: "scripted-subagents-e2e".to_string(),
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

fn default_subagents() -> SubagentConfig {
    SubagentConfig {
        enabled: true,
        max_depth: hephaestus_core::config::SUBAGENT_MAX_DEPTH,
        max_children_per_turn: hephaestus_core::config::SUBAGENT_MAX_CHILDREN_PER_TURN,
    }
}

// =========================================================================================
// (1) The full flow: a parent turn delegates, the child runs several steps to completion, and
//     everything subagents.md §7/§8/§12 promises is observable over the wire.
// =========================================================================================

#[test]
fn task_call_spawns_and_runs_a_child_session_to_completion() {
    let dir = unique_temp_dir("full-flow");
    init_repo(&dir);

    let task_call_id = "task-1";
    let parent_turn: TurnScript = vec![
        tool_use_step(call(
            task_call_id,
            "task",
            serde_json::json!({
                "description": "write a file and check status",
                "prompt": "please do the thing",
                "model": "child"
            }),
        )),
        end_turn_step("parent done"),
    ];
    // `begin`'s validation call — its script is never streamed (see
    // `SubagentQueueIngredients`'s own doc) — a single harmless step is enough.
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    let child_turn: TurnScript = vec![
        tool_use_step(call(
            "child-write-1",
            "write",
            serde_json::json!({ "path": "child.txt", "content": "hello from the child" }),
        )),
        tool_use_step(call(
            "child-bash-1",
            "bash",
            serde_json::json!({ "command": "npm install left-pad" }),
        )),
        tool_use_step(call(
            "child-bash-2",
            "bash",
            serde_json::json!({ "command": "git status" }),
        )),
        end_turn_step("child done"),
    ];

    let mut server = server_with_turns(
        vec![parent_turn, begin_validation_turn, child_turn],
        default_subagents(),
    );
    server.handle(initialize_msg(1));
    let parent = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &parent, "please delegate this");
    let parent_turn_id = match expect_response(&out) {
        Response::TurnSubmitted { turn, .. } => *turn,
        other => panic!("expected TurnSubmitted, got {other:?}"),
    };

    // ---- session/list: both sessions, one store, one file (Global Constraints 2/3 — proven
    // by construction: this whole test never opens a second `SessionStore`). ----
    let out = server.handle(msg(
        4,
        Request::ListSessions {
            limit: 10,
            cwd: None,
            hidden: HiddenFilter::Include,
        },
    ));
    let sessions = match expect_response(&out) {
        Response::Sessions { sessions } => sessions.clone(),
        other => panic!("expected Sessions, got {other:?}"),
    };
    assert_eq!(
        sessions.len(),
        2,
        "parent and child, in one store: {sessions:?}"
    );
    let child = sessions
        .iter()
        .find(|s| s.id != parent)
        .expect("a second, child session exists")
        .id
        .clone();

    // ---- the parent's own log: ChildSpawned/ChildSettled, and the task ToolResult ----
    let parent_events = all_events(&mut server, 5, &parent);
    let parent_journal = journal_events(&parent_events);
    let spawned = parent_journal
        .iter()
        .find_map(|j| match j {
            JournalEvent::ChildSpawned { child, call } => Some((child.clone(), call.clone())),
            _ => None,
        })
        .expect("parent log has exactly one ChildSpawned");
    assert_eq!(spawned.0, child);
    assert_eq!(spawned.1, ToolCallId::new(task_call_id));

    let settled = parent_journal
        .iter()
        .find_map(|j| match j {
            JournalEvent::ChildSettled { child, outcome } => Some((child.clone(), *outcome)),
            _ => None,
        })
        .expect("parent log has exactly one ChildSettled");
    assert_eq!(settled.0, child);
    assert_eq!(settled.1, ChildOutcome::Completed);

    let task_result = tool_results(&parent_events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new(task_call_id))
        .expect("the parent's task call has a ToolResult");
    assert!(
        !task_result.is_error(),
        "a Completed child must not fail the parent's call"
    );
    let body = match &task_result.outcome {
        hephaestus_events::ToolOutcome::Ok { content } => content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
        other => panic!("expected Ok, got {other:?}"),
    };
    assert!(
        body.contains("child done"),
        "the parent's ToolResult must carry the child's final text verbatim: {body:?}"
    );
    assert!(
        body.contains(hephaestus_core::INJECTION_FRAMING),
        "the parent's ToolResult must carry the injection framing: {body:?}"
    );

    // ---- the child's own log: several events, no ApprovalRequested (NoAsk never asks), and
    // the bash calls' own outcomes (denied vs. allowed). ----
    let child_events = all_events(&mut server, 6, &child);
    assert!(
        child_events.len() > 3,
        "a child that wrote a file and ran two bash calls appends more than a bare Preamble: {}",
        child_events.len()
    );
    let child_journal = journal_events(&child_events);
    assert!(
        !child_journal
            .iter()
            .any(|j| matches!(j, JournalEvent::ApprovalRequested { .. })),
        "NoAsk must convert every Ask into a Deny before orchestrator::gate ever asks: {:?}",
        child_journal
            .iter()
            .filter(|j| matches!(j, JournalEvent::ApprovalRequested { .. }))
            .collect::<Vec<_>>()
    );
    let child_results = tool_results(&child_events);
    let npm_result = child_results
        .iter()
        .find(|r| r.call == ToolCallId::new("child-bash-1"))
        .expect("the npm install call has a ToolResult");
    assert!(
        npm_result.is_error(),
        "npm install is not on the v1 allowlist: must be denied"
    );
    let git_result = child_results
        .iter()
        .find(|r| r.call == ToolCallId::new("child-bash-2"))
        .expect("the git status call has a ToolResult");
    assert!(
        !git_result.is_error(),
        "git status is on the v1 allowlist: must run"
    );

    // ---- turn/diff on the PARENT's turn includes the file the CHILD wrote (subagents.md
    // §12.3). ----
    let out = server.handle(msg(
        7,
        Request::TurnDiff {
            session: parent.clone(),
            turn: parent_turn_id,
            paths: vec![],
        },
    ));
    match expect_response(&out) {
        Response::TurnDiff { text, .. } => {
            assert!(
                text.contains("child.txt"),
                "the parent's turn/diff must include the child's write: {text:?}"
            );
        }
        other => panic!("expected Response::TurnDiff, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

// =========================================================================================
// (2) A child turn that ends `Error` fails the parent's `task` call.
// =========================================================================================

#[test]
fn a_child_turn_ending_error_fails_the_parents_tool_call() {
    let dir = unique_temp_dir("child-error");
    init_repo(&dir);

    let task_call_id = "task-err-1";
    let parent_turn: TurnScript = vec![
        tool_use_step(call(
            task_call_id,
            "task",
            serde_json::json!({ "description": "will fail", "prompt": "please fail" }),
        )),
        end_turn_step("parent saw the failure"),
    ];
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    // `StopReason::Refusal` maps straight to `TurnEndReason::Error` (`crates/core/src/turn.rs`'s
    // own `terminal_reason` — a terminal stop reason, no retry ladder involved).
    let child_turn: TurnScript = vec![vec![Ok(ProviderEvent::Finished {
        stop_reason: StopReason::Refusal,
        usage: usage(),
        cache: cache(),
    })]];

    let mut server = server_with_turns(
        vec![parent_turn, begin_validation_turn, child_turn],
        default_subagents(),
    );
    server.handle(initialize_msg(1));
    let parent = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &parent, "please delegate and fail");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let parent_events = all_events(&mut server, 4, &parent);
    let settled = journal_events(&parent_events)
        .into_iter()
        .find_map(|j| match j {
            JournalEvent::ChildSettled { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .expect("parent log has a ChildSettled");
    assert_eq!(settled, ChildOutcome::Failed);

    let task_result = tool_results(&parent_events)
        .into_iter()
        .find(|r| r.call == ToolCallId::new(task_call_id))
        .expect("the parent's task call has a ToolResult");
    assert!(
        task_result.is_error(),
        "a Failed child must fail the parent's own tool call (subagents.md §7.4)"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// =========================================================================================
// (3) concurrent-turns-plan.md Task 8: `background: true` — see the module doc for why this
//     section needs a real `spawn_connection`/`dispatch_loop` pair instead of bare `handle()`.
// =========================================================================================

/// One real connection over a real `std::io::pipe()` pair — `concurrency_e2e.rs`'s own `Client`,
/// trimmed to what this section's tests need (no shared test-support crate in this workspace,
/// this file's own module doc).
struct Client {
    writer: std::io::PipeWriter,
    reader: BufReader<std::io::PipeReader>,
}

impl Client {
    fn send(&mut self, id: u64, request: Request) {
        let line = format!("{}\n", serde_json::to_string(&msg(id, request)).unwrap());
        self.writer.write_all(line.as_bytes()).expect("write line");
        self.writer.flush().expect("flush line");
    }

    fn read_frame(&mut self) -> Option<ServerMessage> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).expect("read line");
        if n == 0 {
            return None;
        }
        Some(
            serde_json::from_str(line.trim()).unwrap_or_else(|e| panic!("bad frame {line:?}: {e}")),
        )
    }

    fn read_response(&mut self, id: u64) -> Response {
        match self.read_frame() {
            Some(ServerMessage::Response(r)) if r.id == Some(RequestId::Number(id)) => {
                match r.outcome {
                    Outcome::Result(response) => response,
                    Outcome::Error(e) => panic!("expected a result for id {id}, got error {e:?}"),
                }
            }
            other => panic!("expected a response for id {id}, got {other:?}"),
        }
    }

    fn initialize(&mut self, id: u64) {
        self.send(
            id,
            Request::Initialize {
                protocol_version: PROTOCOL_VERSION,
                client: "subagents-e2e-background/0".to_string(),
            },
        );
        match self.read_response(id) {
            Response::Initialized { .. } => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    fn create_session(&mut self, id: u64, cwd: &Path) -> SessionId {
        self.send(
            id,
            Request::CreateSession {
                cwd: cwd.to_string_lossy().into_owned(),
                model: "scripted-subagents-e2e".to_string(),
                parent: None,
                forked_from: None,
            },
        );
        match self.read_response(id) {
            Response::SessionCreated { summary } => summary.id,
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    fn submit_turn(&mut self, id: u64, session: &SessionId, text: &str) {
        self.send(
            id,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text(text)],
                skills: vec![],
            },
        );
    }

    fn get_events(&mut self, id: u64, session: &SessionId) -> Vec<Event> {
        self.send(
            id,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 10_000,
                kinds: None,
            },
        );
        match self.read_response(id) {
            Response::Events { events, .. } => events,
            other => panic!("expected Events, got {other:?}"),
        }
    }

    /// Polls `session`'s own log until `matches_event` finds an `Event` (of any body kind — a
    /// journal entry, a surface `ToolResult`, a `UserMessage`, ...), or panics after a bounded
    /// number of attempts. A real poll of the server's own authoritative state, not a blind
    /// sleep: the server always answers `log/events` truthfully and promptly.
    ///
    /// **Why this exists at all, not just `wait_for_journal_event` below (bug fix, this task):**
    /// `client.submit_turn` + `client.read_response` only proves dispatch ACCEPTED the turn — the
    /// turn itself (and, for a background `task` call, the parent's own `ChildSpawned`/
    /// `ChildDetached`/`ToolResult` sequence) runs on a SEPARATE turn thread
    /// (`Server::spawn_turn_thread`), asynchronously, through several of its own round trips over
    /// the SAME dispatch channel this client's requests also travel. A single `get_events` issued
    /// immediately after the acceptance ack races that thread and can observe the parent's log
    /// before any of it has landed — this bit both of section (3)'s tests the same way (a bare
    /// `get_events` used where every OTHER assertion in this section already polls).
    fn wait_for_event(
        &mut self,
        id_start: u64,
        session: &SessionId,
        mut matches_event: impl FnMut(&Event) -> bool,
    ) -> Vec<Event> {
        for attempt in 0..300u64 {
            let events = self.get_events(id_start + attempt, session);
            // clippy `redundant_closure`: `matches_event` is `impl FnMut`, not `Fn` — passing it
            // by value here would move it out of this loop's own binding on attempt 0 (`&mut F`
            // implements `FnMut` too, satisfying `Iterator::any`'s bound, but by REBORROWING
            // rather than moving), leaving every later attempt a use-after-move. `&mut
            // matches_event` is the fix that still compiles across all 300 attempts.
            if events.iter().any(&mut matches_event) {
                return events;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("expected event never appeared for {session:?} after 300 polls");
    }

    /// The `JournalEvent`-only special case of [`Client::wait_for_event`] —
    /// `concurrency_e2e.rs`'s own `wait_for_journal_event`, copied rather than shared.
    fn wait_for_journal_event(
        &mut self,
        id_start: u64,
        session: &SessionId,
        mut matches_event: impl FnMut(&JournalEvent) -> bool,
    ) -> Vec<Event> {
        self.wait_for_event(id_start, session, |e| match &e.body {
            EventBody::Journal(j) => matches_event(j),
            _ => false,
        })
    }
}

/// Builds a one-connection threaded harness — `concurrency_e2e.rs`'s own `with_harness_
/// ingredients`, over this file's `SubagentQueueIngredients`/`server_with_turns` instead of
/// `EchoIngredients`: `Server::enable_turn_threads` BEFORE `dispatch_loop` starts (never after —
/// see that seam's own doc on why spawning a turn thread against a `Server` nobody is polling
/// yet would deadlock), a real `spawn_connection`/`dispatch_loop` pair over a real pipe, run
/// inside `std::thread::scope` so the harness can join it at the end of every test.
fn with_subagents_harness<F: FnOnce(&mut Client, &Path)>(
    turns: Vec<TurnScript>,
    subagents: SubagentConfig,
    test: F,
) {
    let dir = unique_temp_dir("background");
    init_repo(&dir);
    let mut server = server_with_turns(turns, subagents);
    server.enable_turn_threads();

    let pending = AtomicUsize::new(0);
    let (server_read, client_write) = std::io::pipe().expect("pipe (client -> server)");
    let (client_read, server_write) = std::io::pipe().expect("pipe (server -> client)");

    std::thread::scope(|scope| {
        let inbound_tx = server.inbound_sender();
        spawn_connection(
            scope,
            ConnectionId::FIRST_REMOTE,
            inbound_tx,
            &pending,
            BufReader::new(server_read),
            server_write,
            None,
        );
        let pending_ref = &pending;
        let dispatch = scope.spawn(move || dispatch_loop(&mut server, pending_ref));

        let mut client = Client {
            writer: client_write,
            reader: BufReader::new(client_read),
        };
        test(&mut client, &dir);
        drop(client);

        dispatch
            .join()
            .expect("dispatch_loop must not panic")
            .expect("dispatch_loop must return Ok once the connection disconnects");
    });

    let _ = std::fs::remove_dir_all(&dir);
}

fn text_body(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|c| match c {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// **Named test, task's own list: "a scripted parent issues `task` with `background: true`,
/// gets its receipt in the same step, ends its turn, and is later re-woken by a new turn
/// carrying the child's framed text."** Also proves `ChildSpawned` -> `ChildDetached` ->
/// `ToolResult` is the parent's event order (concurrent-turns.md §6.2) and that the receipt
/// itself is `ToolOutcome::Ok`, never `Synthetic` — something real happened and it succeeded.
#[test]
fn background_task_call_gets_an_immediate_receipt_and_later_rewakes_the_parent_with_the_childs_result()
 {
    let task_call_id = "task-bg-1";
    let parent_turn: TurnScript = vec![
        tool_use_step(call(
            task_call_id,
            "task",
            serde_json::json!({
                "description": "background work",
                "prompt": "please do it in the background",
                "background": true,
            }),
        )),
        end_turn_step("parent done for now"),
    ];
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    let child_turn: TurnScript = vec![end_turn_step("the child's background answer")];
    // concurrent-turns.md §6.3 path (b): an idle parent's wake-up turn also calls
    // `ingredients.build(..)`, exactly as an ordinary `turn/submit` does — a 4th script, unused
    // (and harmless) if the parent's own turn is still live and path (a) delivers the follow-up
    // through the steer channel instead (`SubagentQueueIngredients` never requires its queue
    // drained to the last entry).
    let wake_up_turn: TurnScript = vec![end_turn_step("wake-up turn ack")];

    with_subagents_harness(
        vec![parent_turn, begin_validation_turn, child_turn, wake_up_turn],
        default_subagents(),
        |client, cwd| {
            client.initialize(1);
            let parent = client.create_session(2, cwd);
            client.submit_turn(3, &parent, "please background this");
            match client.read_response(3) {
                Response::TurnSubmitted { .. } => {}
                other => panic!("expected TurnSubmitted, got {other:?}"),
            }

            // The parent's own turn: ChildSpawned -> ChildDetached -> a successful ToolResult,
            // all inside the SAME step — no ChildSettled yet, since the receipt is the RECEIPT,
            // never the answer (concurrent-turns.md §6.2).
            //
            // Waited for, not read once: `read_response(3)` only proves dispatch ACCEPTED the
            // turn — the turn itself runs on a separate thread (`Server::spawn_turn_thread`),
            // asynchronously, through several of its own round trips over the same dispatch
            // channel this client's own requests travel. A bare `get_events` here raced that
            // thread (bug fix, this task — see `Client::wait_for_event`'s own doc). Polling for
            // the task call's own `ToolResult` (rather than `ChildSpawned` alone) is the tightest
            // correct gate: `ChildSpawned`/`ChildDetached`/the `ToolResult` are appended in that
            // order, synchronously, on the SAME turn thread, with nothing else able to interleave
            // between them (`core::dispatch::run_delegated`) — so by the time the `ToolResult`
            // is observable, both journal events already are too, and the assertions below
            // (including "no `ChildSettled` yet") see a consistent snapshot.
            let parent_events = client.wait_for_event(4, &parent, |e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => {
                    r.call == ToolCallId::new(task_call_id)
                }
                _ => false,
            });
            let parent_journal = journal_events(&parent_events);
            let pos_spawned = parent_journal
                .iter()
                .position(|j| matches!(j, JournalEvent::ChildSpawned { .. }))
                .expect("ChildSpawned");
            let pos_detached = parent_journal
                .iter()
                .position(|j| matches!(j, JournalEvent::ChildDetached { .. }))
                .expect("ChildDetached");
            assert!(pos_spawned < pos_detached, "ChildSpawned must precede ChildDetached");
            assert!(
                !parent_journal
                    .iter()
                    .any(|j| matches!(j, JournalEvent::ChildSettled { .. })),
                "the child cannot have settled yet in this same poll — it has not even started \
                 running (the receipt returned before any child work happened)"
            );

            let receipt = tool_results(&parent_events)
                .into_iter()
                .find(|r| r.call == ToolCallId::new(task_call_id))
                .expect("the parent's task call has a ToolResult");
            assert!(!receipt.is_error(), "concurrent-turns.md §6.2: the receipt is ToolOutcome::Ok");
            let receipt_body = match &receipt.outcome {
                hephaestus_events::ToolOutcome::Ok { content } => text_body(content),
                other => panic!("expected Ok, got {other:?}"),
            };
            assert!(
                receipt_body.contains("started in the background"),
                "got: {receipt_body:?}"
            );
            assert!(
                !receipt_body.contains("the child's background answer"),
                "the receipt must NOT carry the child's answer — that arrives later, as a \
                 follow-up: {receipt_body:?}"
            );

            // The child settles, eventually, on its own turn-runner thread — and the parent's
            // log gains a ChildSettled it never had before.
            let child = journal_events(&parent_events)
                .into_iter()
                .find_map(|j| match j {
                    JournalEvent::ChildSpawned { child, .. } => Some(child.clone()),
                    _ => None,
                })
                .expect("ChildSpawned names the child");
            let parent_events = client.wait_for_journal_event(100, &parent, |j| {
                matches!(j, JournalEvent::ChildSettled { child: c, .. } if *c == child)
            });
            let settled = journal_events(&parent_events)
                .into_iter()
                .find_map(|j| match j {
                    JournalEvent::ChildSettled { child: c, outcome } if *c == child => {
                        Some(*outcome)
                    }
                    _ => None,
                })
                .expect("ChildSettled");
            assert_eq!(settled, ChildOutcome::Completed);

            // The follow-up itself: a UserMessage carrying the child's framed answer. Delivered
            // either into the parent's still-live turn (path a, SteerChannel::FollowUp) or as a
            // fresh wake-up turn (path b) — both produce `UserOrigin::FollowUp` by this task's
            // own design (concurrent-turns.md §6.3's own instruction: "record which UserOrigin
            // the follow-up path actually forced" — answered here as FollowUp, not the ruling's
            // own `Synthetic`, and amended in the spec alongside this test), so the assertion
            // does not need to know which path actually fired.
            //
            // Waited for separately, NOT read out of `parent_events` above (bug fix, this task —
            // second debug pass): `Server::settle_detached_child` appends `ChildSettled` to the
            // parent's log FIRST, then delivers the follow-up as a SEPARATE, later step — either
            // steering the parent's still-live turn (drained by that turn's own thread only once
            // its current step yields) or spawning a brand-new wake-up turn
            // (`crates/server/src/dispatch.rs::settle_detached_child`/`dispatch_start_wake_up_
            // turn`). The snapshot that first proved `ChildSettled` above is not guaranteed to
            // also contain the FollowUp-origin `UserMessage` that step produces — reading it
            // from that same snapshot raced the delivery step exactly the way the file's own
            // first debug pass raced the child's spawn (this file's `Client::wait_for_event`
            // doc); fixed the same way, with a fresh poll rather than a stale read.
            let follow_up_events = client.wait_for_event(500, &parent, |e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m)) => {
                    m.origin == hephaestus_events::UserOrigin::FollowUp
                }
                _ => false,
            });
            let follow_up = follow_up_events
                .iter()
                .find_map(|e| match &e.body {
                    EventBody::Surface(SurfaceEvent::UserMessage(m))
                        if m.origin == hephaestus_events::UserOrigin::FollowUp =>
                    {
                        Some(m.clone())
                    }
                    _ => None,
                })
                .expect("a FollowUp-origin UserMessage carrying the child's settlement");
            let follow_up_text = text_body(&follow_up.content);
            assert!(
                follow_up_text.contains("the child's background answer"),
                "got: {follow_up_text:?}"
            );
            assert!(
                follow_up_text.contains(hephaestus_core::INJECTION_FRAMING),
                "the follow-up must carry the same injection framing a blocking child's own \
                 ToolResult body does (subagents.md §7.3, reused verbatim by \
                 hephaestus_core::dispatch::render_child_result): {follow_up_text:?}"
            );
        },
    );
}

/// **Named test, task's own list: "a detached child interrupted directly aborts alone, its
/// parent getting `ChildSettled { Aborted }` plus a follow-up saying so."**
#[test]
fn a_detached_child_interrupted_directly_aborts_alone_and_the_parent_gets_child_settled_aborted_plus_a_followup()
 {
    let task_call_id = "task-bg-abort-1";
    let parent_turn: TurnScript = vec![
        tool_use_step(call(
            task_call_id,
            "task",
            serde_json::json!({
                "description": "background work",
                "prompt": "do it",
                "background": true,
            }),
        )),
        end_turn_step("parent done for now"),
    ];
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    // Several real `bash` steps, not one immediate `EndTurn` — a real subprocess spawn per
    // step costs real wall-clock time (unlike `ScriptedProvider::stream`'s own in-memory pop),
    // which is what gives `turn/interrupt`, sent immediately once `ChildDetached` is observed
    // below, a realistic chance of landing before the child would otherwise finish on its own.
    // Timing-based, like this file's own `wait_for_journal_event` polling loops — not provably
    // deterministic, but the same class of assumption this crate's e2e suites already accept
    // where no synchronization gate exists yet for a background child specifically (unlike
    // `concurrency_e2e.rs`'s own `TurnGate`, built for a foreground turn). If this test is ever
    // observed flaking, the fix is a `TurnGate`-style seam for a SCRIPTED background child, not
    // a longer step list.
    let child_turn: TurnScript = (0..8)
        .map(|i| {
            tool_use_step(call(
                &format!("child-bash-{i}"),
                "bash",
                serde_json::json!({ "command": "echo waiting" }),
            ))
        })
        .chain(std::iter::once(end_turn_step("never reached")))
        .collect();
    let wake_up_turn: TurnScript = vec![end_turn_step("wake-up turn ack")];

    with_subagents_harness(
        vec![parent_turn, begin_validation_turn, child_turn, wake_up_turn],
        default_subagents(),
        |client, cwd| {
            client.initialize(1);
            let parent = client.create_session(2, cwd);
            client.submit_turn(3, &parent, "please background this");
            client.read_response(3);

            // Waited for, not read once — the same race `background_task_call_gets_an_
            // immediate_receipt_and_later_rewakes_the_parent_with_the_childs_result`'s own fix
            // explains (`Client::wait_for_event`'s doc): the parent's turn (and its own
            // `ChildSpawned` append) runs on a separate thread, asynchronously, so a bare
            // `get_events` issued right after `read_response(3)` can race ahead of it.
            // `id_start: 10`, not `4` — leaves headroom below the test's own next literal id
            // (`5`, `Interrupt`, right below) so a retried poll can never reuse it, even though
            // reuse would be functionally harmless here (this client never has more than one
            // request outstanding at a time).
            let parent_events =
                client.wait_for_journal_event(10, &parent, |j| {
                    matches!(j, JournalEvent::ChildSpawned { .. })
                });
            let child = journal_events(&parent_events)
                .into_iter()
                .find_map(|j| match j {
                    JournalEvent::ChildSpawned { child, .. } => Some(child.clone()),
                    _ => None,
                })
                .expect("ChildSpawned");

            // "A detached child is an ordinary session with an ordinary running turn and an
            // ordinary id" (concurrent-turns.md §6.4) — `turn/interrupt` addresses it directly,
            // with zero new code, the same way it addresses any other session.
            client.send(5, Request::Interrupt { session: child.clone() });
            match client.read_response(5) {
                Response::Interrupted { .. } => {}
                other => panic!("expected Interrupted, got {other:?}"),
            }

            let child_events = client.wait_for_journal_event(100, &child, |j| {
                matches!(
                    j,
                    JournalEvent::TurnEnded {
                        reason: hephaestus_events::TurnEndReason::Aborted,
                        ..
                    }
                )
            });
            assert!(
                !journal_events(&child_events)
                    .iter()
                    .any(|j| matches!(j, JournalEvent::ChildSettled { .. })),
                "only the child itself aborts — nothing here spawned a grandchild to settle"
            );

            let parent_events = client.wait_for_journal_event(200, &parent, |j| {
                matches!(j, JournalEvent::ChildSettled { child: c, .. } if *c == child)
            });
            let settled = journal_events(&parent_events)
                .into_iter()
                .find_map(|j| match j {
                    JournalEvent::ChildSettled { child: c, outcome } if *c == child => {
                        Some(*outcome)
                    }
                    _ => None,
                })
                .expect("ChildSettled");
            assert_eq!(
                settled,
                ChildOutcome::Aborted,
                "concurrent-turns.md §6.4: a directly-interrupted detached child settles Aborted"
            );

            // Waited for separately, not read out of the `parent_events` snapshot above — same
            // defect and same fix as the sibling test above (`Server::settle_detached_child`
            // appends `ChildSettled` first, then delivers the follow-up as a later, separate
            // step; that snapshot is not guaranteed to contain both).
            let follow_up_events = client.wait_for_event(600, &parent, |e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m)) => {
                    m.origin == hephaestus_events::UserOrigin::FollowUp
                }
                _ => false,
            });
            let follow_up = follow_up_events
                .iter()
                .find_map(|e| match &e.body {
                    EventBody::Surface(SurfaceEvent::UserMessage(m))
                        if m.origin == hephaestus_events::UserOrigin::FollowUp =>
                    {
                        Some(m.clone())
                    }
                    _ => None,
                })
                .expect("a FollowUp-origin UserMessage saying the child aborted");
            let follow_up_text = text_body(&follow_up.content);
            assert!(
                follow_up_text.contains("aborted"),
                "got: {follow_up_text:?}"
            );
        },
    );
}
