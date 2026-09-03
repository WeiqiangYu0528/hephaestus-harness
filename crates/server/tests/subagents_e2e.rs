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
//! No real network, no threads. Global Constraint 21 (borrowed from `diffs_e2e.rs`): `git` is
//! required by this suite's `turn/diff` assertion and must fail loudly, never skip silently.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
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
use hephaestus_server::{AgentIngredients, Server, SessionStore};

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
