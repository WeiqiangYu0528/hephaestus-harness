//! End-to-end proof of subagents-plan.md Task 9 (docs/design/subagents.md §9):
//! `DelegatedControls` — the child's `core::TurnControls` on a controls-bearing `Server` — over
//! REAL `std::io::pipe()` pairs and a real reader/dispatch thread split, mirroring
//! `streaming_e2e.rs`'s own topology (`Server::with_controls`, `serve`) rather than
//! `subagents_e2e.rs`'s bare, uncontrolled `Server::with_ingredients` (that file predates Task 9
//! and cannot drive a control frame mid-turn at all — there is no reader thread to race).
//!
//! Every test below uses a [`TestGate`] (copied from `multi_client_e2e.rs`'s own) to PROVE a
//! control frame is sent no earlier than a specific point inside the child's run, rather than
//! leaning on step-count insurance and hoping a race resolves the right way — Global Constraint
//! 21's discipline: no sleeps, no flaky timing.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use hephaestus_core::ingredients::SubagentConfig;
use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Policy, PrefixWitness, Provider,
    ProviderError, ProviderEvent, ProviderStream, RequestParams, SessionConfig, ShapedRequest,
    ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ContentBlock, DrainMode, EventBody, JournalEvent, Seq, SessionId, SteerChannel, StopReason,
    SurfaceEvent, ToolCallId, ToolCallRef, TurnEndReason, UserOrigin, validate,
};
use hephaestus_protocol::{
    ClientMessage, JsonRpcVersion, Notification, Outcome, PROTOCOL_VERSION, Request, RequestId,
    Response, ServerMessage,
};
use hephaestus_server::{
    AgentIngredients, CoreSystemClock, Server, SessionStore, SystemClock, serve,
};

// ---------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------

type StepScript = Vec<Result<ProviderEvent, ProviderError>>;
type TurnScript = Vec<StepScript>;

fn unique_temp_path(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "heph-subagents-controls-e2e-{tag}-{}-{nanos}-{count}.db",
        std::process::id()
    ))
}

fn unique_temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "heph-subagents-controls-e2e-dir-{tag}-{}-{nanos}-{count}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

/// `git init`s `dir` (Global Constraint 21, `diffs_e2e.rs`/`subagents_e2e.rs`'s own): required,
/// a missing `git` fails this suite loudly rather than skipping.
fn init_repo(dir: &Path) {
    let status = std::process::Command::new("git")
        .arg("init")
        .arg("--quiet")
        .current_dir(dir)
        .status()
        .expect("git must be on PATH for this suite (Global Constraint 21)");
    assert!(status.success(), "git init failed in fixture at {dir:?}");
}

/// A one-shot, no-sleep synchronization gate (copied from `multi_client_e2e.rs`'s own
/// `TestGate`, this crate's own precedent for "prove a mid-turn action lands at a specific
/// point without sleeping"): one side calls `wait_open` to block until the other calls `open`.
struct TestGate {
    open: Mutex<bool>,
    cv: Condvar,
}

impl TestGate {
    fn new() -> Arc<Self> {
        Arc::new(TestGate {
            open: Mutex::new(false),
            cv: Condvar::new(),
        })
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.cv.notify_all();
    }

    fn wait_open(&self) {
        let mut guard = self.open.lock().unwrap();
        while !*guard {
            guard = self.cv.wait(guard).unwrap();
        }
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

/// A per-turn scripted provider, no gate: `diffs_e2e.rs`/`subagents_e2e.rs`/`streaming_e2e.rs`'s
/// own `ScriptedProvider`, copied rather than shared (no shared test-support crate).
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-subagents-controls-e2e"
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
                provider: "scripted-subagents-controls-e2e".to_string(),
                model: "scripted-subagents-controls-e2e".to_string(),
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

/// A scripted provider whose `stream()` call at 0-based index `gate_step` blocks — signaling
/// `entered` the instant it is called, then waiting on `release` — before popping and returning
/// that call's script. Every other `stream()` call behaves exactly like [`ScriptedProvider`].
/// This is how every test below proves a control frame it sends lands no earlier than "the
/// child has fully finished the step before `gate_step`, and `gate_step`'s own boundary poll has
/// already run and found nothing" — without a sleep.
struct GatedScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
    gate_step: u32,
    entered: Arc<TestGate>,
    release: Arc<TestGate>,
    calls: Mutex<u32>,
}

impl Provider for GatedScriptedProvider {
    fn name(&self) -> &str {
        "gated-subagents-controls-e2e"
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
                provider: "gated-subagents-controls-e2e".to_string(),
                model: "gated-subagents-controls-e2e".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        let idx = {
            let mut calls = self.calls.lock().unwrap();
            let idx = *calls;
            *calls += 1;
            idx
        };
        if idx == self.gate_step {
            self.entered.open();
            self.release.wait_open();
        }
        let script = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .expect("GatedScriptedProvider exhausted: the turn took more steps than scripted");
        Ok(Box::new(script.into_iter()))
    }
}

/// `AgentIngredients::build` is called once per `turn/submit` (the parent's own) AND — per
/// `TurnDelegate`'s own doc — TWICE more per delegated child: once by `begin` (model
/// validation, discarded, never streamed) and once for real by `run`. This queue is consumed in
/// exactly that call order: one child costs three `TurnScript`s (parent, throwaway, child).
///
/// `gate`, when set, is `(build_call_index, stream_call_index, entered, release)`: the provider
/// built on THAT `build()` call gates its `stream_call_index`-th `stream()` call. Every test
/// below sets it to `(2, 1, ..)` — the child's real `run()` call (build index 2: 0 = parent,
/// 1 = `begin`'s throwaway) gates its SECOND `stream()` call, i.e. it blocks after step 0 has
/// fully landed and step 1's own boundary poll has already run and found nothing.
struct GatedSubagentIngredients {
    turns: Mutex<VecDeque<TurnScript>>,
    subagents: SubagentConfig,
    gate: Option<(u32, u32, Arc<TestGate>, Arc<TestGate>)>,
    build_calls: AtomicU32,
}

impl AgentIngredients for GatedSubagentIngredients {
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
        let call_idx = self.build_calls.fetch_add(1, Ordering::Relaxed);
        let steps = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .expect("GatedSubagentIngredients exhausted: more build() calls than scripted");
        let provider: Box<dyn Provider> = match &self.gate {
            Some((gate_call, gate_step, entered, release)) if *gate_call == call_idx => {
                Box::new(GatedScriptedProvider {
                    steps: Mutex::new(steps.into_iter().collect()),
                    gate_step: *gate_step,
                    entered: Arc::clone(entered),
                    release: Arc::clone(release),
                    calls: Mutex::new(0),
                })
            }
            _ => Box::new(ScriptedProvider {
                steps: Mutex::new(steps.into_iter().collect()),
            }),
        };
        Ok((
            vec![provider],
            self.catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-subagents-controls-e2e".to_string(),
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
        tools.push(Box::new(hephaestus_core::TaskTool));
        tools
    }

    fn subagents(&self) -> SubagentConfig {
        self.subagents
    }

    /// ctx-window-plan.md Task 2 forced this override: the trait's default `context_window`
    /// reuses `build`, whose `build_calls.fetch_add`/`pop_front` above make this fixture
    /// exquisitely call-count-sensitive — `gate`'s `(build_call_index, ..)` names an EXACT
    /// `build()` call to gate, and `session/create`/`session/resume`/`session/list` calling
    /// `context_window()` (which would call `build()` again by default) would shift every
    /// later index by one and desync the gate entirely. This fixture never configures a
    /// window, so the static `None` `build` would return anyway.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

fn default_subagents() -> SubagentConfig {
    SubagentConfig {
        enabled: true,
        max_depth: hephaestus_core::config::SUBAGENT_MAX_DEPTH,
        max_children_per_turn: hephaestus_core::config::SUBAGENT_MAX_CHILDREN_PER_TURN,
        max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
    }
}

struct Harness {
    reader: BufReader<std::io::PipeReader>,
    writer: Option<std::io::PipeWriter>,
    server_thread: std::thread::JoinHandle<Result<(), hephaestus_server::ServeError>>,
}

fn start_server(db_path: &Path, ingredients: GatedSubagentIngredients) -> Harness {
    let store = SessionStore::open(db_path, Box::new(SystemClock)).expect("open temp store");
    let (a_read, a_write) = std::io::pipe().expect("pipe A (client -> server)");
    let (b_read, b_write) = std::io::pipe().expect("pipe B (server -> client)");

    let server_thread = std::thread::spawn(move || {
        // The production construction (server-split-plan Task 9, spec §6.4.6), exactly like
        // `streaming_e2e.rs`'s own `start_server`: controls-bearing, so a child's `Agent` gets
        // `DelegatedControls` (subagents-plan.md Task 9) rather than `NoControls`.
        let mut server =
            Server::with_ingredients(store, Box::new(ingredients), Box::new(CoreSystemClock));
        serve(&mut server, BufReader::new(a_read), b_write)
    });

    Harness {
        reader: BufReader::new(b_read),
        writer: Some(a_write),
        server_thread,
    }
}

// ---------------------------------------------------------------------------------------
// Client-side helpers
// ---------------------------------------------------------------------------------------

fn send(harness: &mut Harness, id: u64, request: Request) {
    let msg = ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request,
    };
    let writer = harness.writer.as_mut().expect("writer still open");
    let line = format!("{}\n", serde_json::to_string(&msg).unwrap());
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

fn read_until(
    harness: &mut Harness,
    seen: &mut Vec<ServerMessage>,
    stop: impl Fn(&ServerMessage) -> bool,
) {
    loop {
        let frame = read_frame(harness).expect("EOF before the expected frame");
        let done = stop(&frame);
        seen.push(frame);
        if done {
            return;
        }
    }
}

/// The concise order-assertion vocabulary, mirroring `streaming_e2e.rs`'s own `label`.
fn label(m: &ServerMessage) -> String {
    match m {
        ServerMessage::Response(r) => {
            let id = match &r.id {
                Some(RequestId::Number(n)) => n.to_string(),
                other => format!("{other:?}"),
            };
            match &r.outcome {
                Outcome::Result(resp) => {
                    let name = match resp {
                        Response::Initialized { .. } => "initialized",
                        Response::SessionCreated { .. } => "session_created",
                        Response::Subscribed { .. } => "subscribed",
                        Response::TurnSubmitted { .. } => "turn_submitted",
                        Response::Steered { .. } => "steered",
                        Response::Interrupted { .. } => "interrupted",
                        Response::Sessions { .. } => "sessions",
                        other => panic!("unexpected response in this suite: {other:?}"),
                    };
                    format!("resp:{name}:{id}")
                }
                Outcome::Error(e) => format!("err:{}:{id}", e.code),
            }
        }
        ServerMessage::Notification(n) => match &n.notification {
            Notification::TurnProgress { .. } => "progress".to_string(),
            Notification::Event { event, .. } => format!("event:{}", event.kind()),
            Notification::ApprovalRequest { approval, .. } => {
                format!("notif:approval_request:{}", approval.0)
            }
            Notification::ApprovalResolved { approval, .. } => {
                format!("notif:approval_resolved:{}", approval.0)
            }
            Notification::QuestionRequest { question, .. } => {
                format!("notif:question_request:{}", question.0)
            }
            Notification::QuestionResolved { question, .. } => {
                format!("notif:question_resolved:{}", question.0)
            }
        },
    }
}

fn position(labels: &[String], needle: &str) -> usize {
    labels
        .iter()
        .position(|l| l == needle)
        .unwrap_or_else(|| panic!("no {needle:?} frame in {labels:?}"))
}

/// concurrent-turns-plan.md Task 6: `Response::TurnSubmitted` no longer carries `reason`
/// (concurrent-turns.md §2.2, §8.1) — the real outcome now comes off the `TurnEnded`
/// notification riding the same frame batch, exactly as the response's own docstring always
/// said a client "that wants the detail" should.
fn turn_ended_reason_in(frames: &[ServerMessage]) -> Option<TurnEndReason> {
    frames.iter().find_map(|f| match f {
        ServerMessage::Notification(n) => match &n.notification {
            Notification::Event { event, .. } => match &event.body {
                EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    })
}

/// The `child_spawned` journal event's own payload (subagents.md §7) is the only place a client
/// ever learns a child's `SessionId` — pulled out of whatever frames were captured so far.
fn find_child_spawned(frames: &[ServerMessage]) -> Option<SessionId> {
    frames.iter().find_map(|m| match m {
        ServerMessage::Notification(n) => match &n.notification {
            Notification::Event { event, .. } => match &event.body {
                EventBody::Journal(JournalEvent::ChildSpawned { child, .. }) => Some(child.clone()),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    })
}

/// Runs the shared setup round: initialize, create at `cwd`, subscribe to the new session.
fn handshake_create_subscribe(harness: &mut Harness, cwd: &Path) -> SessionId {
    send(
        harness,
        1,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "subagents-controls-e2e/0".to_string(),
        },
    );
    let _ = read_frame(harness).expect("initialized");

    send(
        harness,
        2,
        Request::CreateSession {
            cwd: cwd.to_string_lossy().into_owned(),
            model: "scripted-subagents-controls-e2e".to_string(),
            parent: None,
            forked_from: None,
        },
    );
    let created = read_frame(harness).expect("session_created");
    let session = match &created {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
            other => panic!("expected SessionCreated, got {other:?}"),
        },
        other => panic!("expected a response, got {other:?}"),
    };

    send(
        harness,
        3,
        Request::Subscribe {
            session: session.clone(),
            from_seq: Seq(0),
        },
    );
    let mut sub = Vec::new();
    read_until(harness, &mut sub, |m| {
        matches!(
            m,
            ServerMessage::Response(r)
                if matches!(&r.outcome, Outcome::Result(Response::Subscribed { .. }))
        )
    });
    let mut replay = Vec::new();
    read_until(harness, &mut replay, |m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::Event { event, .. }
                    if event.kind() == "preamble")
        )
    });

    session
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

/// The parent's single tool-call step: a real `task` call, off the real `TaskTool` schema
/// (subagents_e2e.rs's own `call()` args shape).
fn task_call_step(call_id: &str) -> StepScript {
    tool_use_step(call(
        call_id,
        "task",
        serde_json::json!({
            "description": "run some steps",
            "prompt": "please proceed",
            "model": "child",
        }),
    ))
}

fn git_status_step(call_id: &str) -> StepScript {
    tool_use_step(call(
        call_id,
        "bash",
        serde_json::json!({ "command": "git status" }),
    ))
}

// =========================================================================================
// (1) `turn/interrupt` during a child: one ack, `ChildSettled { Aborted }`, a `Failed` `task`
//     result, `TurnEnded { Aborted }` on the PARENT — in that order.
// =========================================================================================

#[test]
fn interrupt_during_a_child_ends_child_then_parent_in_pinned_order() {
    let db_path = unique_temp_path("interrupt");
    let dir = unique_temp_dir("interrupt");
    init_repo(&dir);

    let entered = TestGate::new();
    let release = TestGate::new();

    let parent_turn: TurnScript = vec![task_call_step("task-1")];
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    // Two steps: step 0 runs normally; step 1 is the gate (`(2, 1, ..)` below) — the interrupt
    // is sent only once step 0 has fully landed AND step 1's own boundary poll has already run
    // and found nothing, so it can only be caught at the boundary AFTER step 1.
    let child_turn: TurnScript = vec![git_status_step("child-1"), git_status_step("child-2")];

    let ingredients = GatedSubagentIngredients {
        turns: Mutex::new(
            vec![parent_turn, begin_validation_turn, child_turn]
                .into_iter()
                .collect(),
        ),
        subagents: default_subagents(),
        gate: Some((2, 1, Arc::clone(&entered), Arc::clone(&release))),
        build_calls: AtomicU32::new(0),
    };
    let mut harness = start_server(&db_path, ingredients);
    let session = handshake_create_subscribe(&mut harness, &dir);

    send(
        &mut harness,
        4,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("please delegate this")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );

    entered.wait_open();
    send(
        &mut harness,
        5,
        Request::Interrupt {
            session: session.clone(),
        },
    );
    release.open();

    // concurrent-turns-plan.md Task 4 (the selector flip): `turn/submit`'s own response (id 4)
    // now answers at ACCEPTANCE (concurrent-turns.md §4.3, shipped by Task 3, reachable here
    // for the first time now that this harness's `serve` call threads) — long before the child
    // has even been spawned, let alone settled. The stop condition moves to the parent's own
    // durable `TurnEnded` (the ordinary journal-event label this suite already has), the one
    // frame that still genuinely waits on the whole pinned sequence below.
    let mut out = Vec::new();
    read_until(&mut harness, &mut out, |m| {
        matches!(m, ServerMessage::Notification(n) if matches!(
            &n.notification,
            Notification::Event { event, .. } if event.kind() == "turn_ended"
        ))
    });
    let labels: Vec<String> = out.iter().map(label).collect();

    // The pinned frame sequence (subagents.md §9's table), now led by the acceptance-time
    // response: `TurnSubmitted` (immediate), one ack, `ChildSettled { Aborted }`, the `task`
    // call's own `Failed` result, `TurnEnded { Aborted }` on the PARENT.
    let submitted = position(&labels, "resp:turn_submitted:4");
    let acked = position(&labels, "resp:interrupted:5");
    let settled = position(&labels, "event:child_settled");
    let result = position(&labels, "event:tool_result");
    let ended = position(&labels, "event:turn_ended");
    assert!(
        submitted < acked,
        "§4.3: acceptance precedes the interrupt's own ack: {labels:?}"
    );
    assert!(
        acked < settled,
        "the ack happens at consumption, before the child even settles: {labels:?}"
    );
    assert!(
        settled < result,
        "ChildSettled precedes the task call's own ToolResult (core::dispatch::run_delegated's \
         own order): {labels:?}"
    );
    assert!(
        result < ended,
        "the parent's own TurnEnded follows the task result: {labels:?}"
    );
    assert_eq!(
        labels
            .iter()
            .filter(|l| l.starts_with("resp:interrupted:"))
            .count(),
        1,
        "exactly one ack for one turn/interrupt: {labels:?}"
    );

    // concurrent-turns-plan.md Task 6: the response itself carries no `reason` any more
    // (concurrent-turns.md §2.2, §8.1) — Phase A's own acceptance-time stand-in this comment
    // used to cite is gone; `real_reason` below, off the durable `TurnEnded` event this test
    // already found via `read_until`, is now the only reason check, real from the start.
    let real_reason = turn_ended_reason_in(&out);
    assert_eq!(
        real_reason,
        Some(TurnEndReason::Aborted),
        "the parent's own turn ends Aborted too (subagents.md §9's table)"
    );

    drop(harness.writer.take());
    let joined = harness
        .server_thread
        .join()
        .expect("server thread must not panic");
    assert!(joined.is_ok(), "clean EOF shutdown: {joined:?}");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(&db_path);
}

// =========================================================================================
// (2) `turn/steer` during a child never reaches the child (no `SteeringEnqueued` on its own
//     log) and reaches the parent's queue at its next boundary, correlated as usual.
// =========================================================================================

#[test]
fn steer_during_a_child_never_reaches_the_child_and_lands_on_the_parent() {
    let db_path = unique_temp_path("steer");
    let dir = unique_temp_dir("steer");
    init_repo(&dir);

    let entered = TestGate::new();
    let release = TestGate::new();

    let parent_turn: TurnScript = vec![task_call_step("task-1"), end_turn_step("parent done")];
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    // Three steps: step 0 normal; step 1 is the gate — the steer is sent there, so it is only
    // classified at step 2's OWN boundary poll (still the child's, via `DelegatedControls`),
    // proving the re-latch path runs rather than the steer simply never being polled for at
    // all; step 2 then completes the child normally.
    let child_turn: TurnScript = vec![
        git_status_step("child-1"),
        git_status_step("child-2"),
        end_turn_step("child done"),
    ];

    let ingredients = GatedSubagentIngredients {
        turns: Mutex::new(
            vec![parent_turn, begin_validation_turn, child_turn]
                .into_iter()
                .collect(),
        ),
        subagents: default_subagents(),
        gate: Some((2, 1, Arc::clone(&entered), Arc::clone(&release))),
        build_calls: AtomicU32::new(0),
    };
    let mut harness = start_server(&db_path, ingredients);
    let session = handshake_create_subscribe(&mut harness, &dir);

    send(
        &mut harness,
        4,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("please delegate this")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );

    entered.wait_open();
    send(
        &mut harness,
        5,
        Request::Steer {
            session: session.clone(),
            channel: SteerChannel::Steer,
            drain: DrainMode::OneAtATime,
            content: vec![ContentBlock::text("steer sent during the child")],
        },
    );
    release.open();

    // concurrent-turns-plan.md Task 4 (the selector flip): see the sibling interrupt test's own
    // comment — `turn/submit`'s response (id 4) now answers at ACCEPTANCE, so the stop
    // condition moves to the parent's own durable `TurnEnded`.
    let mut out = Vec::new();
    read_until(&mut harness, &mut out, |m| {
        matches!(m, ServerMessage::Notification(n) if matches!(
            &n.notification,
            Notification::Event { event, .. } if event.kind() == "turn_ended"
        ))
    });
    let labels: Vec<String> = out.iter().map(label).collect();

    let submitted = position(&labels, "resp:turn_submitted:4");
    let task_result = position(&labels, "event:tool_result");
    let enqueued = position(&labels, "event:steering_enqueued");
    let steered = position(&labels, "resp:steered:5");
    let ended = position(&labels, "event:turn_ended");
    // The steer echo specifically (there is an earlier, unrelated `user_message` for the
    // turn's own opening prompt) — matched on `origin`, not by label position.
    let steer_echo = out
        .iter()
        .position(|m| {
            matches!(
                m,
                ServerMessage::Notification(n)
                    if matches!(&n.notification, Notification::Event { event, .. }
                        if matches!(&event.body, EventBody::Surface(SurfaceEvent::UserMessage(um))
                            if um.origin == UserOrigin::Steer))
            )
        })
        .unwrap_or_else(|| panic!("no steer echo in {out:?}"));

    assert!(
        task_result < enqueued,
        "the child settles (and the task result lands) before the steer is ever classified — \
         it waits, unconsumed, until the PARENT's own next boundary: {labels:?}"
    );
    assert!(
        enqueued < steered,
        "durability precedes the ack (spec §6.4.5b): {labels:?}"
    );
    assert!(steered < steer_echo, "then it drains and streams");
    assert!(steer_echo < ended, "{labels:?}");
    assert!(
        submitted < task_result,
        "§4.3: acceptance precedes everything the turn itself produces: {labels:?}"
    );

    assert_eq!(
        turn_ended_reason_in(&out),
        Some(TurnEndReason::Completed),
        "the steer must not abort anything — it is ordinary mid-turn input"
    );

    let child = find_child_spawned(&out).expect("ChildSpawned carries the child's SessionId");

    drop(harness.writer.take());
    let joined = harness
        .server_thread
        .join()
        .expect("server thread must not panic");
    assert!(joined.is_ok(), "clean EOF shutdown: {joined:?}");

    // Durable proof: the CHILD's own log has no `SteeringEnqueued` — the steer never reached it.
    let mut store = SessionStore::open(&db_path, Box::new(SystemClock)).expect("reopen");
    let (_next, repaired) = store.resume(&child).expect("resume child");
    assert!(
        repaired.is_empty(),
        "the child closed cleanly: {repaired:?}"
    );
    let child_log = store.log(&child).expect("child log loaded");
    assert_eq!(validate(child_log), Ok(()));
    assert!(
        !child_log.events().iter().any(|e| matches!(
            &e.body,
            EventBody::Journal(JournalEvent::SteeringEnqueued { .. })
        )),
        "a steer sent while a child runs must never reach the child's own log"
    );

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(&db_path);
}

// =========================================================================================
// (3) `stream/subscribe` for the CHILD session, sent while it runs, is served at the child's
//     seam and the subscriber receives the child's remaining events live.
// =========================================================================================

#[test]
fn subscribing_to_the_child_while_it_runs_streams_its_remainder_live() {
    let db_path = unique_temp_path("subscribe");
    let dir = unique_temp_dir("subscribe");
    init_repo(&dir);

    let entered = TestGate::new();
    let release = TestGate::new();

    let parent_turn: TurnScript = vec![task_call_step("task-1"), end_turn_step("parent done")];
    let begin_validation_turn: TurnScript = vec![end_turn_step("unused")];
    // Three steps: step 0 normal (its result belongs in the historical replay); step 1 is the
    // gate — the subscribe is sent there, so the replay computed when it is finally classified
    // (at step 2's own boundary poll) already includes step 0's result; step 2 then runs to
    // completion LIVE, over the new subscription.
    let child_turn: TurnScript = vec![
        git_status_step("child-1"),
        git_status_step("child-2"),
        end_turn_step("child done"),
    ];

    let ingredients = GatedSubagentIngredients {
        turns: Mutex::new(
            vec![parent_turn, begin_validation_turn, child_turn]
                .into_iter()
                .collect(),
        ),
        subagents: default_subagents(),
        gate: Some((2, 1, Arc::clone(&entered), Arc::clone(&release))),
        build_calls: AtomicU32::new(0),
    };
    let mut harness = start_server(&db_path, ingredients);
    let session = handshake_create_subscribe(&mut harness, &dir);

    send(
        &mut harness,
        4,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("please delegate this")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );

    // `ChildSpawned` streams on the PARENT's log before `run()` even starts step 0 — safe to
    // read for up front, and it does not race the gate below.
    let mut pre = Vec::new();
    read_until(&mut harness, &mut pre, |m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::Event { event, .. }
                    if event.kind() == "child_spawned")
        )
    });
    let child = find_child_spawned(&pre).expect("ChildSpawned carries the child's SessionId");

    // Sent while the dispatch thread is PROVABLY blocked inside step 1's own `stream()` call —
    // i.e. after step 1's own boundary poll already ran (and found nothing) — so this subscribe
    // sits raw in the channel, unconsumed, until the NEXT child boundary poll (step 2's). It
    // therefore cannot be served — and must not be waited for — until the gate is released:
    // releasing first is what lets step 1 finish and step 2's own poll actually run.
    entered.wait_open();
    send(
        &mut harness,
        5,
        Request::Subscribe {
            session: child.clone(),
            from_seq: Seq(0),
        },
    );
    release.open();

    // Read until the replay reaches step 1's own `ToolResult` (call `child-2`) — proof the
    // WHOLE historical replay landed, since by the time this subscribe is finally classified
    // (step 2's boundary poll, the first one after it was sent), both step 0 AND step 1 have
    // already completed and are folded into the replay, not delivered live.
    let mut sub = Vec::new();
    read_until(&mut harness, &mut sub, |m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::Event { session, event }
                    if session == &child
                        && matches!(&event.body, EventBody::Surface(SurfaceEvent::ToolResult(r))
                            if r.call == ToolCallId::new("child-2")))
        )
    });
    match sub.first() {
        Some(ServerMessage::Response(r)) => match &r.outcome {
            Outcome::Result(Response::Subscribed { session, from_seq }) => {
                assert_eq!(session, &child);
                assert_eq!(*from_seq, Seq(0));
            }
            other => panic!("expected Subscribed, got {other:?}"),
        },
        other => panic!("expected the ack first (§6.2), got {other:?}: {sub:?}"),
    }
    let replay_has_step0 = sub.iter().any(|m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::Event { session, event }
                    if session == &child
                        && matches!(&event.body, EventBody::Surface(SurfaceEvent::ToolResult(r))
                            if r.call == ToolCallId::new("child-1")))
        )
    });
    assert!(
        replay_has_step0,
        "the historical replay must include step 0, which already landed before the subscribe \
         was even served: {sub:?}"
    );

    // What remains (step 2: the child's closing `AssistantMessage` and its own `TurnEnded`)
    // must stream LIVE to the new subscriber, strictly before the parent's own turn finishes.
    //
    // concurrent-turns-plan.md Task 4 (the selector flip): `turn/submit`'s response (id 4) now
    // answers at ACCEPTANCE (concurrent-turns.md §4.3, shipped by Task 3, reachable here for
    // the first time now that this harness's `serve` call threads) — long before the child has
    // even been spawned, so it is no longer a signal of "the parent's own turn finished" and no
    // longer a safe stop condition. The stop condition moves to the PARENT's own durable
    // `TurnEnded` (this connection is subscribed to both the parent and, as of the subscribe
    // above, the child — `session == &session` distinguishes the two).
    let mut out = Vec::new();
    read_until(&mut harness, &mut out, |m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::Event { session: s, event }
                    if s == &session && event.kind() == "turn_ended")
        )
    });

    let child_step2_message = out.iter().position(|m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::Event { session, event }
                    if session == &child && event.kind() == "assistant_message")
        )
    });
    let child_ended = out.iter().position(|m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::Event { session, event }
                    if session == &child && event.kind() == "turn_ended")
        )
    });
    let parent_ended = out
        .iter()
        .position(|m| {
            matches!(
                m,
                ServerMessage::Notification(n)
                    if matches!(&n.notification, Notification::Event { session: s, event }
                        if s == &session && event.kind() == "turn_ended")
            )
        })
        .expect("the parent's own TurnEnded is in `out` by construction (the stop condition)");

    assert!(
        child_step2_message.is_some(),
        "step 2's own AssistantMessage (which ran AFTER the subscribe was served) must stream \
         live to the new subscriber: {out:?}"
    );
    assert!(
        child_ended.is_some(),
        "the child's own TurnEnded must stream live too: {out:?}"
    );
    assert!(
        child_step2_message.unwrap() < parent_ended,
        "observed live, strictly before the parent's own turn finishes: {out:?}"
    );
    assert!(
        child_ended.unwrap() < parent_ended,
        "observed live, strictly before the parent's own turn finishes: {out:?}"
    );

    drop(harness.writer.take());
    let joined = harness
        .server_thread
        .join()
        .expect("server thread must not panic");
    assert!(joined.is_ok(), "clean EOF shutdown: {joined:?}");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(&db_path);
}

// concurrent-turns-plan.md Task 4 (concurrent-turns.md §4.2.1's own repair): this file
// used to carry `disconnect_during_a_child_aborts_child_then_parent_durably` here,
// pinning the OLD rule that the last connection leaving aborts a running turn. That rule
// is deleted, on purpose, by this task — see `crates/server/src/transport.rs`'s own
// comment at the identical deletion (`disconnect_mid_turn_closes_the_turn_durably`) for
// the full argument; it applies unchanged to a parent with a live child, since a blocking
// child shares the parent's own registry entry (Global Constraint 16) and therefore the
// parent's own control channel, which `crate::controls::RoutedInbox::poll` never
// synthesizes `ControlEvent::Disconnected` onto any more.
