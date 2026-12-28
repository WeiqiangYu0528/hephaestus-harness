//! The `ask_user` tool, end to end (the T3a brief, 2026-10-06): a scripted model calls it on a
//! real THREADED server — the topology every real daemon runs, `Server::enable_turn_threads` and a
//! real `spawn_connection`/`dispatch_loop` pair over real `std::io::pipe()`s, the shape
//! `concurrency_e2e.rs` and `multi_client_e2e.rs` use — and a client on the other end of the pipe
//! answers, dismisses, interrupts, times out, or is not there.
//!
//! What this file proves that no unit test can: the question crosses two real thread boundaries
//! (the turn thread parks on a reply channel; the dispatch thread holds the entry and never
//! blocks), the wire frames arrive in the order the protocol promises, and the model-visible
//! `ToolResult` says what the brief says it says. The handlers' own branches — a late subscriber,
//! the last listener leaving, an answer after the turn gave up — are pinned deterministically, with
//! no thread, in `dispatch.rs`'s `ask_user_tests`.
//!
//! Every wait in a test is on a frame the server is about to send; there is no sleep. A test that
//! hangs is killed by nextest's slow-timeout, and a gate a test holds is released by a drop guard
//! first, so a failed assertion cannot leave a turn thread parked forever.

#![allow(clippy::too_many_lines)]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hephaestus_core::ingredients::SubagentConfig;
use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Policy, PrefixWitness, Provider,
    ProviderError, ProviderEvent, ProviderStream, RequestParams, SessionConfig, ShapedRequest,
    ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ContentBlock, DrainMode, Event, EventBody, JournalEvent, Seq, SessionId, StopReason,
    SurfaceEvent, ToolCallId, ToolCallRef, ToolOutcome, TurnEndReason,
};
use hephaestus_protocol::{
    ClientMessage, ErrorData, JsonRpcVersion, Notification, Outcome, PROTOCOL_VERSION,
    QuestionAnswer, QuestionId, QuestionOption, QuestionPrompt, Request, RequestId, Response,
    RpcError, ServerMessage,
};
use hephaestus_server::{
    AgentIngredients, ConnectionId, CoreSystemClock, Inbound, Server, SessionStore, SystemClock,
    TurnGate, dispatch_loop, spawn_connection,
};

// ==========================================================================================
// The scripted model
// ==========================================================================================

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
        "heph-ask-user-e2e-{tag}-{}-{nanos}-{count}",
        std::process::id()
    ))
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

/// What the model asks, in every test: one question, two options, the first described.
fn question_args() -> serde_json::Value {
    serde_json::json!({
        "questions": [{
            "question": "Which database?",
            "header": "Database",
            "options": [
                { "label": "SQLite", "description": "one file" },
                { "label": "Postgres" }
            ]
        }]
    })
}

/// The same question as the wire carries it.
fn question_prompt() -> QuestionPrompt {
    QuestionPrompt {
        question: "Which database?".to_string(),
        header: Some("Database".to_string()),
        options: vec![
            QuestionOption {
                label: "SQLite".to_string(),
                description: Some("one file".to_string()),
            },
            QuestionOption {
                label: "Postgres".to_string(),
                description: None,
            },
        ],
        multiple: false,
    }
}

/// The turn every test but the last runs: step 0 calls `ask_user`, step 1 ends the turn — reached
/// only once the question has been settled and the tool has returned.
fn ask_turn() -> TurnScript {
    vec![
        tool_use_step(call("ask1", "ask_user", question_args())),
        end_turn_step("done"),
    ]
}

/// A per-turn scripted provider: each `stream()` pops the next step's script. `gate`, when set, is
/// waited on before EVERY step — released once, it passes straight through afterwards — which is
/// how a test holds a live turn open at a point it chooses.
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
    gate: Option<Arc<TurnGate>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-ask-user-e2e"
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
                provider: "scripted-ask-user-e2e".to_string(),
                model: "scripted-ask-user-e2e".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        if let Some(gate) = &self.gate {
            gate.wait();
        }
        let script = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .expect("ScriptedProvider exhausted: the turn took more steps than scripted");
        Ok(Box::new(script.into_iter()))
    }
}

/// One queue of `TurnScript`s, drained once per real `build()` call — once per `turn/submit`, and
/// twice more per delegated `task` call (`begin`'s model validation, then `run`), exactly as
/// `permission_modes_e2e.rs`'s `Ingredients` documents. The REAL catalog, so `ask_user` is in it,
/// and `task` when subagents are enabled; the served path's real `AllowlistPolicy::v1()`.
struct Ingredients {
    turns: Mutex<VecDeque<TurnScript>>,
    gate: Option<Arc<TurnGate>>,
    subagents: SubagentConfig,
}

impl Ingredients {
    fn new(turns: Vec<TurnScript>) -> Self {
        Ingredients {
            turns: Mutex::new(turns.into_iter().collect()),
            gate: None,
            subagents: SubagentConfig {
                enabled: false,
                max_depth: hephaestus_core::config::SUBAGENT_MAX_DEPTH,
                max_children_per_turn: hephaestus_core::config::SUBAGENT_MAX_CHILDREN_PER_TURN,
                max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
            },
        }
    }

    fn gated(mut self, gate: &Arc<TurnGate>) -> Self {
        self.gate = Some(Arc::clone(gate));
        self
    }

    fn with_subagents(mut self) -> Self {
        self.subagents.enabled = true;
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
                gate: self.gate.clone(),
            })],
            self.catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-ask-user-e2e".to_string(),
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

    /// The trait's default reuses `build`, whose `pop_front` would drain this fixture's queue on
    /// every `session/create` — the recorded footgun every scripted fixture in this crate
    /// overrides. This one never configures a window.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

/// How long a question waits for a human in every test that is not ABOUT the wait. The production
/// wait is 30 minutes, so a regression that leaves a turn parked would hang a test until nextest's
/// own slow-timeout kills it four minutes later; with this it fails with the wrong tool result in
/// half a minute instead. No test answers anywhere near it: every answer is sent the moment the
/// question is read.
const SAFETY_TIMEOUT: Duration = Duration::from_secs(30);

/// Releases a [`TurnGate`] on drop: a gate a test holds parks a turn thread FOREVER, so an
/// assertion that fails while it is held must still open it, or the harness's own join blocks
/// instead of the test failing (`concurrency_e2e.rs`'s `ReleaseOnDrop`, same reason).
struct ReleaseOnDrop(Arc<TurnGate>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

// ==========================================================================================
// The rig: a threaded server, and clients on pipes
// ==========================================================================================

/// What a test body is handed: the means to attach clients to the running server.
struct Rig<'s, 'e> {
    scope: &'s std::thread::Scope<'s, 'e>,
    inbound: std::sync::mpsc::Sender<Inbound>,
    pending: &'e AtomicUsize,
}

impl Rig<'_, '_> {
    /// Attaches one more connection, `spawn_connection`'s own way: real pipes, real reader and
    /// writer threads. The `SpawnedConnection` is dropped at once, so the connection's writer
    /// channel closes exactly when dispatch evicts it — which is what makes
    /// [`Client::read_to_eof`] a proof that a disconnect has been processed.
    fn connect(&self, id: ConnectionId) -> Client {
        let (server_read, client_write) = std::io::pipe().expect("pipe (client -> server)");
        let (client_read, server_write) = std::io::pipe().expect("pipe (server -> client)");
        spawn_connection(
            self.scope,
            id,
            self.inbound.clone(),
            self.pending,
            BufReader::new(server_read),
            server_write,
            None,
        );
        Client {
            writer: Some(client_write),
            reader: BufReader::new(client_read),
        }
    }
}

/// Runs `test` against a fresh threaded server, then waits for the dispatch loop to finish — it
/// does so once every connection is gone AND every turn has ended — and returns the database path
/// (so a test can read the durable log afterwards) and whatever the body returned.
///
/// The body is handed the first client, already attached (`ConnectionId::FIRST_REMOTE`), and the
/// [`Rig`] for any more. **The first connection is made BEFORE the dispatch thread is spawned**,
/// the order `concurrency_e2e.rs` and `multi_client_e2e.rs` use: `dispatch_loop` returns at once
/// when it starts with no connection registered and none announced (`transport::dispatch_loop`'s
/// own first degenerate edge), so a client connected after the thread starts races the loop's
/// first look — and loses, under load, with an EOF where its first response should be.
fn run<T, F>(ingredients: Ingredients, question_timeout: Option<Duration>, test: F) -> (PathBuf, T)
where
    F: for<'s, 'e> FnOnce(&Rig<'s, 'e>, Client) -> T,
{
    let db_path = unique_temp_path("db");
    let store = SessionStore::open(&db_path, Box::new(SystemClock)).expect("open store");
    let mut server =
        Server::with_ingredients(store, Box::new(ingredients), Box::new(CoreSystemClock));
    server.enable_turn_threads();
    if let Some(timeout) = question_timeout {
        server.set_question_timeout(timeout);
    }

    let pending = AtomicUsize::new(0);
    let out = std::thread::scope(|scope| {
        let inbound = server.inbound_sender();
        let pending_ref = &pending;
        let rig = Rig {
            scope,
            inbound,
            pending: pending_ref,
        };
        let first = rig.connect(ConnectionId::FIRST_REMOTE);
        let dispatch = scope.spawn(move || dispatch_loop(&mut server, pending_ref));
        let out = test(&rig, first);
        drop(rig);
        dispatch
            .join()
            .expect("dispatch_loop must not panic")
            .expect("dispatch_loop returns Ok once every connection and every turn is gone");
        out
    });
    (db_path, out)
}

struct Client {
    writer: Option<std::io::PipeWriter>,
    reader: BufReader<std::io::PipeReader>,
}

impl Client {
    fn send(&mut self, id: u64, request: Request) {
        let msg = ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(id)),
            request,
        };
        let line = format!("{}\n", serde_json::to_string(&msg).unwrap());
        let writer = self.writer.as_mut().expect("writer still open");
        writer.write_all(line.as_bytes()).expect("write line");
        writer.flush().expect("flush line");
    }

    /// Closes this client's write half: the server observes EOF (`Inbound::Disconnected`).
    fn hang_up(&mut self) {
        self.writer = None;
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

    /// Reads frames into `seen` until `stop` matches one (that frame included).
    fn read_until(&mut self, seen: &mut Vec<ServerMessage>, stop: impl Fn(&ServerMessage) -> bool) {
        loop {
            let frame = self.read_frame().expect("EOF before the expected frame");
            let done = stop(&frame);
            seen.push(frame);
            if done {
                return;
            }
        }
    }

    /// Every frame up to EOF — the server closing its write half for this connection, which for a
    /// `spawn_connection` client happens only after dispatch has evicted it.
    fn read_to_eof(&mut self) -> Vec<ServerMessage> {
        let mut seen = Vec::new();
        while let Some(frame) = self.read_frame() {
            seen.push(frame);
        }
        seen
    }

    /// Reads until the response to request `id`, pushing every frame, that one included, onto
    /// `seen`, and returns its outcome. Notifications read on the way are kept, in order.
    fn read_outcome(
        &mut self,
        seen: &mut Vec<ServerMessage>,
        id: u64,
    ) -> Result<Response, RpcError> {
        loop {
            let frame = self.read_frame().expect("EOF before the expected response");
            let matched = match &frame {
                ServerMessage::Response(r) if r.id == Some(RequestId::Number(id)) => {
                    Some(match &r.outcome {
                        Outcome::Result(response) => Ok(response.clone()),
                        Outcome::Error(error) => Err(error.clone()),
                    })
                }
                _ => None,
            };
            seen.push(frame);
            if let Some(outcome) = matched {
                return outcome;
            }
        }
    }

    /// `initialize`, `session/create`, `stream/subscribe` from `Seq(0)`, and the historical replay
    /// read off the stream, so every window a test reads afterwards starts clean.
    fn handshake(&mut self) -> SessionId {
        let mut seen = Vec::new();
        self.send(
            1,
            Request::Initialize {
                protocol_version: PROTOCOL_VERSION,
                client: "ask-user-e2e/0".to_string(),
            },
        );
        match self.read_outcome(&mut seen, 1) {
            Ok(Response::Initialized { .. }) => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
        self.send(
            2,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "scripted-ask-user-e2e".to_string(),
                parent: None,
                forked_from: None,
            },
        );
        let session = match self.read_outcome(&mut seen, 2) {
            Ok(Response::SessionCreated { summary }) => summary.id,
            other => panic!("expected SessionCreated, got {other:?}"),
        };
        self.send(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        match self.read_outcome(&mut seen, 3) {
            Ok(Response::Subscribed { .. }) => {}
            other => panic!("expected Subscribed, got {other:?}"),
        }
        self.read_until(&mut seen, |m| event_kind(m) == Some("preamble"));
        session
    }

    fn submit(&mut self, id: u64, session: &SessionId, text: &str) {
        self.send(
            id,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text(text)],
                effort: None,
                checks: None,
                skills: vec![],
            },
        );
    }

    fn respond(&mut self, id: u64, question: QuestionId, answers: Option<Vec<QuestionAnswer>>) {
        self.send(id, Request::QuestionResponse { question, answers });
    }
}

// ==========================================================================================
// Reading frames
// ==========================================================================================

fn event_of(frame: &ServerMessage) -> Option<&Event> {
    match frame {
        ServerMessage::Notification(n) => match &n.notification {
            Notification::Event { event, .. } => Some(event),
            _ => None,
        },
        ServerMessage::Response(_) => None,
    }
}

fn event_kind(frame: &ServerMessage) -> Option<&'static str> {
    event_of(frame).map(Event::kind)
}

fn is_turn_ended(frame: &ServerMessage) -> bool {
    event_of(frame)
        .is_some_and(|e| matches!(e.body, EventBody::Journal(JournalEvent::TurnEnded { .. })))
}

/// The `question/request` a frame carries, if it is one.
fn question_request(frame: &ServerMessage) -> Option<(QuestionId, SessionId, Vec<QuestionPrompt>)> {
    match frame {
        ServerMessage::Notification(n) => match &n.notification {
            Notification::QuestionRequest {
                question,
                session,
                questions,
            } => Some((*question, session.clone(), questions.clone())),
            _ => None,
        },
        ServerMessage::Response(_) => None,
    }
}

/// The question a frame dismisses, if it is a `question/resolved`.
fn question_resolved(frame: &ServerMessage) -> Option<QuestionId> {
    match frame {
        ServerMessage::Notification(n) => match &n.notification {
            Notification::QuestionResolved { question, .. } => Some(*question),
            _ => None,
        },
        ServerMessage::Response(_) => None,
    }
}

fn is_response_to(frame: &ServerMessage, id: u64) -> bool {
    matches!(frame, ServerMessage::Response(r) if r.id == Some(RequestId::Number(id)))
}

fn position(
    frames: &[ServerMessage],
    matches: impl Fn(&ServerMessage) -> bool,
    what: &str,
) -> usize {
    frames
        .iter()
        .position(matches)
        .unwrap_or_else(|| panic!("no {what} among {} frames", frames.len()))
}

/// The text of the first `ToolResult` an event stream carries, when it is a plain `Ok` text.
fn tool_result_text(events: &[&Event]) -> Option<String> {
    events.iter().find_map(|e| match &e.body {
        EventBody::Surface(SurfaceEvent::ToolResult(result)) => match &result.outcome {
            ToolOutcome::Ok { content } => content.iter().find_map(|block| match block {
                ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            }),
            _ => None,
        },
        _ => None,
    })
}

fn streamed_tool_result(frames: &[ServerMessage]) -> Option<String> {
    let events: Vec<&Event> = frames.iter().filter_map(event_of).collect();
    tool_result_text(&events)
}

fn streamed_turn_end(frames: &[ServerMessage]) -> Option<TurnEndReason> {
    frames
        .iter()
        .filter_map(event_of)
        .find_map(|e| match &e.body {
            EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
            _ => None,
        })
}

/// The `ToolResult` text and the `TurnEnded` reason of `session`'s durable log, read after a run
/// has finished — the one place a test can see what happened with nobody connected.
fn durable_outcome(db_path: &Path, session: &SessionId) -> (Option<String>, Option<TurnEndReason>) {
    let mut store = SessionStore::open(db_path, Box::new(SystemClock)).expect("reopen");
    let (_next, repaired) = store.resume(session).expect("resume");
    assert!(repaired.is_empty(), "the log closed cleanly: {repaired:?}");
    let log = store.log(session).expect("loaded");
    let events: Vec<&Event> = log.events().iter().collect();
    let reason = events.iter().find_map(|e| match &e.body {
        EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
        _ => None,
    });
    (tool_result_text(&events), reason)
}

/// The words a model is told, written out here as an oracle independent of the tool's own
/// constants.
const DECLINED_TEXT: &str = "The user dismissed the question without answering. Do not ask it \
    again. Continue with your best judgement and say what you assumed, or stop and explain what \
    you need.";
const NOBODY_TEXT: &str = "Nobody is available to answer: no client is attached to this session. \
    Continue with your best judgement and say what you assumed.";
const TIMED_OUT_TEXT: &str =
    "No answer arrived in time. Continue with your best judgement and say what you assumed.";
const CANCELLED_TEXT: &str = "The question was cancelled.";

// ==========================================================================================
// 1. An answer
// ==========================================================================================

/// The whole round trip, in the order the protocol promises: the turn parks on the question; a
/// connected client is sent `question/request` with the id, the session and every prompt;
/// `question/respond` makes the `ToolResult` carry the `Q1:`/`A1:` text; the turn completes; and
/// `question/resolved` arrives, ahead of the acknowledgement, which is ahead of the result.
#[test]
fn a_scripted_turn_asks_the_human_and_the_answer_comes_back_as_the_tool_result() {
    let (db_path, session) = run(
        Ingredients::new(vec![ask_turn()]),
        Some(SAFETY_TIMEOUT),
        |_rig, mut client| {
            let session = client.handshake();
            client.submit(4, &session, "pick a database");

            let mut seen = Vec::new();
            client.read_until(&mut seen, |m| question_request(m).is_some());
            let (question, asked_session, prompts) =
                seen.iter().find_map(question_request).expect("the request");
            assert_eq!(question, QuestionId(0));
            assert_eq!(asked_session, session);
            assert_eq!(prompts, vec![question_prompt()]);
            assert_eq!(
                streamed_tool_result(&seen),
                None,
                "the turn is parked on the question: the tool has not returned"
            );
            assert_eq!(streamed_turn_end(&seen), None);

            client.respond(
                5,
                question,
                Some(vec![QuestionAnswer {
                    selected: vec!["SQLite".to_string()],
                    text: None,
                }]),
            );
            let mut after = Vec::new();
            client.read_until(&mut after, is_turn_ended);

            assert_eq!(
                streamed_tool_result(&after).as_deref(),
                Some("Q1: Which database?\nA1: SQLite"),
                "the answer is the tool's result"
            );
            assert_eq!(streamed_turn_end(&after), Some(TurnEndReason::Completed));
            let resolved = position(
                &after,
                |m| question_resolved(m) == Some(question),
                "question/resolved",
            );
            let recorded = position(
                &after,
                |m| is_response_to(m, 5),
                "the response to question/respond",
            );
            let result = position(
                &after,
                |m| event_kind(m) == Some("tool_result"),
                "the tool_result event",
            );
            assert!(
                resolved < recorded && recorded < result,
                "resolved, then recorded, then the result: {resolved} {recorded} {result}"
            );
            match &after[recorded] {
                ServerMessage::Response(r) => assert_eq!(
                    r.outcome,
                    Outcome::Result(Response::QuestionRecorded { question })
                ),
                _ => unreachable!(),
            }

            // The first valid answer won: a second one names a question that no longer exists.
            client.respond(6, question, None);
            let mut tail = Vec::new();
            let error = client
                .read_outcome(&mut tail, 6)
                .expect_err("already resolved");
            assert_eq!(error.code, -32007);
            assert_eq!(error.data, Some(ErrorData::Question { question }));
            session
        },
    );

    let (text, reason) = durable_outcome(&db_path, &session);
    assert_eq!(text.as_deref(), Some("Q1: Which database?\nA1: SQLite"));
    assert_eq!(reason, Some(TurnEndReason::Completed));
    let _ = std::fs::remove_file(&db_path);
}

/// The two kinds of answer in one: typed text next to a picked option reaches the model as
/// `<labels> — <text>`, the em dash the brief fixes.
#[test]
fn an_answer_with_labels_and_typed_text_reaches_the_model_joined_by_an_em_dash() {
    let (db_path, session) = run(
        Ingredients::new(vec![ask_turn()]),
        Some(SAFETY_TIMEOUT),
        |_rig, mut client| {
            let session = client.handshake();
            client.submit(4, &session, "pick a database");
            let mut seen = Vec::new();
            client.read_until(&mut seen, |m| question_request(m).is_some());
            let (question, _, _) = seen.iter().find_map(question_request).unwrap();
            client.respond(
                5,
                question,
                Some(vec![QuestionAnswer {
                    selected: vec!["SQLite".to_string()],
                    text: Some("but keep it out of the repo".to_string()),
                }]),
            );
            let mut after = Vec::new();
            client.read_until(&mut after, is_turn_ended);
            assert_eq!(
                streamed_tool_result(&after).as_deref(),
                Some("Q1: Which database?\nA1: SQLite \u{2014} but keep it out of the repo")
            );
            session
        },
    );
    let _ = durable_outcome(&db_path, &session);
    let _ = std::fs::remove_file(&db_path);
}

// ==========================================================================================
// 2. A dismissal
// ==========================================================================================

/// `answers: null` is the human dismissing the question: the model is told, in the brief's words,
/// not to ask it again.
#[test]
fn a_dismissal_gives_the_model_the_declined_text() {
    let (db_path, session) = run(
        Ingredients::new(vec![ask_turn()]),
        Some(SAFETY_TIMEOUT),
        |_rig, mut client| {
            let session = client.handshake();
            client.submit(4, &session, "pick a database");
            let mut seen = Vec::new();
            client.read_until(&mut seen, |m| question_request(m).is_some());
            let (question, _, _) = seen.iter().find_map(question_request).unwrap();

            client.respond(5, question, None);
            let mut after = Vec::new();
            client.read_until(&mut after, is_turn_ended);

            assert_eq!(streamed_tool_result(&after).as_deref(), Some(DECLINED_TEXT));
            assert_eq!(streamed_turn_end(&after), Some(TurnEndReason::Completed));
            assert!(
                after.iter().any(|m| question_resolved(m) == Some(question)),
                "a dismissal is dismissed on every connection too"
            );
            session
        },
    );
    let (text, _) = durable_outcome(&db_path, &session);
    assert_eq!(text.as_deref(), Some(DECLINED_TEXT));
    let _ = std::fs::remove_file(&db_path);
}

// ==========================================================================================
// 3. Nobody attached
// ==========================================================================================

/// The client submits a turn and hangs up before the model has been called. The model then asks,
/// and the answer is immediate: no wait (a 30-minute timeout would fail the run here), no id
/// minted, and nothing sent to anyone — the brief's NobodyToAsk. The scripted provider is held at
/// a gate so the disconnect is processed first: `read_to_eof` returns only once dispatch has
/// evicted the connection, which is the synchronisation, not a sleep.
#[test]
fn nobody_attached_is_an_immediate_nobody_to_ask_result() {
    let gate = TurnGate::new();
    let started = Instant::now();
    let (db_path, (session, tail)) = run(
        Ingredients::new(vec![ask_turn()]).gated(&gate),
        Some(SAFETY_TIMEOUT),
        |_rig, mut client| {
            let _release = ReleaseOnDrop(Arc::clone(&gate));
            let session = client.handshake();
            client.submit(4, &session, "pick a database");
            let mut seen = Vec::new();
            let accepted = client.read_outcome(&mut seen, 4);
            assert!(
                matches!(accepted, Ok(Response::TurnSubmitted { .. })),
                "{accepted:?}"
            );

            client.hang_up();
            let tail = client.read_to_eof();
            // Only now — the connection is gone — may the model run.
            gate.release();
            (session, tail)
        },
    );

    assert!(
        !tail
            .iter()
            .any(|m| question_request(m).is_some() || question_resolved(m).is_some()),
        "nothing about a question was sent to a client that was not there to hear it"
    );
    let (text, reason) = durable_outcome(&db_path, &session);
    assert_eq!(text.as_deref(), Some(NOBODY_TEXT));
    assert_eq!(reason, Some(TurnEndReason::Completed));
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "no wait: {:?}",
        started.elapsed()
    );
    let _ = std::fs::remove_file(&db_path);
}

// ==========================================================================================
// 4. An interrupt
// ==========================================================================================

/// `turn/interrupt` while a question is open: `core` polls for an interrupt only at the step
/// boundary, so without the cancel the turn could not end before the question's own 30-minute
/// timeout. With it the turn ends `Aborted` promptly, the model's tool result says the question
/// was cancelled, and every dialog is dismissed.
#[test]
fn an_interrupt_while_a_question_is_open_ends_the_turn_aborted_promptly() {
    let started = Instant::now();
    let (db_path, session) = run(
        Ingredients::new(vec![ask_turn()]),
        Some(SAFETY_TIMEOUT),
        |_rig, mut client| {
            let session = client.handshake();
            client.submit(4, &session, "pick a database");
            let mut seen = Vec::new();
            client.read_until(&mut seen, |m| question_request(m).is_some());
            let (question, _, _) = seen.iter().find_map(question_request).unwrap();

            client.send(
                5,
                Request::Interrupt {
                    session: session.clone(),
                },
            );
            let mut after = Vec::new();
            client.read_until(&mut after, is_turn_ended);

            assert_eq!(streamed_turn_end(&after), Some(TurnEndReason::Aborted));
            assert_eq!(
                streamed_tool_result(&after).as_deref(),
                Some(CANCELLED_TEXT)
            );
            assert!(
                after.iter().any(|m| question_resolved(m) == Some(question)),
                "the question is dismissed"
            );
            assert!(
                after.iter().any(|m| matches!(
                    m,
                    ServerMessage::Response(r)
                        if r.id == Some(RequestId::Number(5))
                            && matches!(r.outcome, Outcome::Result(Response::Interrupted { .. }))
                )),
                "the interrupt itself is acknowledged"
            );
            session
        },
    );
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "promptly, not after the question's timeout: {:?}",
        started.elapsed()
    );
    let (text, reason) = durable_outcome(&db_path, &session);
    assert_eq!(text.as_deref(), Some(CANCELLED_TEXT));
    assert_eq!(reason, Some(TurnEndReason::Aborted));
    let _ = std::fs::remove_file(&db_path);
}

// ==========================================================================================
// 5 and 6. Refusals
// ==========================================================================================

/// An invalid answer is `-32602` and the question stays open: nothing is resolved, the turn is
/// still parked, and a valid answer then works.
#[test]
fn invalid_answers_are_refused_and_the_question_stays_pending_until_a_valid_one() {
    let (db_path, session) = run(
        Ingredients::new(vec![ask_turn()]),
        Some(SAFETY_TIMEOUT),
        |_rig, mut client| {
            let session = client.handshake();
            client.submit(4, &session, "pick a database");
            let mut seen = Vec::new();
            client.read_until(&mut seen, |m| question_request(m).is_some());
            let (question, _, _) = seen.iter().find_map(question_request).unwrap();

            let wrong_count: Option<Vec<QuestionAnswer>> = Some(vec![]);
            let neither = Some(vec![QuestionAnswer {
                selected: vec![],
                text: None,
            }]);
            let unknown_label = Some(vec![QuestionAnswer {
                selected: vec!["MySQL".to_string()],
                text: None,
            }]);
            let two_labels = Some(vec![QuestionAnswer {
                selected: vec!["SQLite".to_string(), "Postgres".to_string()],
                text: None,
            }]);
            for (n, invalid) in [wrong_count, neither, unknown_label, two_labels]
                .into_iter()
                .enumerate()
            {
                let id = 10 + n as u64;
                client.respond(id, question, invalid.clone());
                let mut window = Vec::new();
                let error = client
                    .read_outcome(&mut window, id)
                    .expect_err("an invalid answer is refused");
                assert_eq!(error.code, -32602, "{invalid:?}: {error:?}");
                assert!(
                    !window.iter().any(|m| question_resolved(m).is_some()),
                    "a refused answer resolves nothing: {invalid:?}"
                );
                seen.extend(window);
            }
            assert_eq!(
                streamed_tool_result(&seen),
                None,
                "the turn is still parked after four refusals"
            );

            client.respond(
                20,
                question,
                Some(vec![QuestionAnswer {
                    selected: vec!["Postgres".to_string()],
                    text: None,
                }]),
            );
            let mut after = Vec::new();
            client.read_until(&mut after, is_turn_ended);
            assert_eq!(
                streamed_tool_result(&after).as_deref(),
                Some("Q1: Which database?\nA1: Postgres"),
                "a valid answer then works"
            );
            session
        },
    );
    let _ = durable_outcome(&db_path, &session);
    let _ = std::fs::remove_file(&db_path);
}

/// A `question/respond` naming an id that is not pending — before any question has ever been
/// asked — is `ErrorData::Question`, sharing `approval/respond`'s `-32007`.
#[test]
fn an_unknown_question_id_is_refused() {
    let (db_path, ()) = run(
        Ingredients::new(vec![]),
        Some(SAFETY_TIMEOUT),
        |_rig, mut client| {
            let _session = client.handshake();
            for (id, answers) in [(10, None), (11, Some(vec![]))] {
                client.respond(id, QuestionId(41), answers);
                let mut window = Vec::new();
                let error = client
                    .read_outcome(&mut window, id)
                    .expect_err("nothing is pending");
                assert_eq!(error.code, -32007);
                assert_eq!(
                    error.data,
                    Some(ErrorData::Question {
                        question: QuestionId(41)
                    })
                );
            }
        },
    );
    let _ = std::fs::remove_file(&db_path);
}

// ==========================================================================================
// 7. A timeout
// ==========================================================================================

/// With the wait shortened by the test seam and nobody answering, the model is told no answer
/// arrived in time, the dialog is dismissed, the turn completes — and a late answer is refused as
/// naming a question that no longer exists.
#[test]
fn an_unanswered_question_times_out_with_the_timed_out_text() {
    let (db_path, session) = run(
        Ingredients::new(vec![ask_turn()]),
        Some(Duration::from_millis(300)),
        |_rig, mut client| {
            let session = client.handshake();
            client.submit(4, &session, "pick a database");
            let mut seen = Vec::new();
            client.read_until(&mut seen, is_turn_ended);

            let asked = position(&seen, |m| question_request(m).is_some(), "question/request");
            let resolved = position(
                &seen,
                |m| question_resolved(m).is_some(),
                "question/resolved",
            );
            assert!(
                asked < resolved,
                "asked, then dismissed: {asked} {resolved}"
            );
            assert_eq!(streamed_tool_result(&seen).as_deref(), Some(TIMED_OUT_TEXT));
            assert_eq!(streamed_turn_end(&seen), Some(TurnEndReason::Completed));

            client.respond(
                5,
                QuestionId(0),
                Some(vec![QuestionAnswer {
                    selected: vec!["SQLite".to_string()],
                    text: None,
                }]),
            );
            let mut tail = Vec::new();
            let error = client
                .read_outcome(&mut tail, 5)
                .expect_err("the question is gone");
            assert_eq!(
                error.data,
                Some(ErrorData::Question {
                    question: QuestionId(0)
                })
            );
            session
        },
    );
    let (text, reason) = durable_outcome(&db_path, &session);
    assert_eq!(text.as_deref(), Some(TIMED_OUT_TEXT));
    assert_eq!(reason, Some(TurnEndReason::Completed));
    let _ = std::fs::remove_file(&db_path);
}

// ==========================================================================================
// More than one connection
// ==========================================================================================

/// Two clients watch the session; either may answer. The question reaches both, the second
/// client's answer settles it, and BOTH are told it is over — and a client that subscribes while
/// the question is open is sent it too, and told when it is over.
#[test]
fn every_connection_that_was_told_is_told_it_is_over_and_a_late_subscriber_is_told_too() {
    let (db_path, session) = run(
        Ingredients::new(vec![ask_turn()]),
        Some(SAFETY_TIMEOUT),
        |rig, mut first| {
            let session = first.handshake();
            let mut second = rig.connect(ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1));
            {
                let mut seen = Vec::new();
                second.send(
                    1,
                    Request::Initialize {
                        protocol_version: PROTOCOL_VERSION,
                        client: "ask-user-e2e/1".to_string(),
                    },
                );
                assert!(second.read_outcome(&mut seen, 1).is_ok());
                second.send(
                    2,
                    Request::Subscribe {
                        session: session.clone(),
                        from_seq: Seq(0),
                    },
                );
                assert!(second.read_outcome(&mut seen, 2).is_ok());
                second.read_until(&mut seen, |m| event_kind(m) == Some("preamble"));
            }

            first.submit(4, &session, "pick a database");
            let mut first_seen = Vec::new();
            first.read_until(&mut first_seen, |m| question_request(m).is_some());
            let mut second_seen = Vec::new();
            second.read_until(&mut second_seen, |m| question_request(m).is_some());
            let (question, _, prompts) = second_seen.iter().find_map(question_request).unwrap();
            assert_eq!(prompts, vec![question_prompt()]);

            // A third client arrives and subscribes while the question is open: it is sent it.
            let mut third = rig.connect(ConnectionId(ConnectionId::FIRST_REMOTE.0 + 2));
            let mut third_seen = Vec::new();
            third.send(
                1,
                Request::Initialize {
                    protocol_version: PROTOCOL_VERSION,
                    client: "ask-user-e2e/2".to_string(),
                },
            );
            assert!(third.read_outcome(&mut third_seen, 1).is_ok());
            third.send(
                2,
                Request::Subscribe {
                    session: session.clone(),
                    from_seq: Seq(0),
                },
            );
            assert!(third.read_outcome(&mut third_seen, 2).is_ok());
            third.read_until(&mut third_seen, |m| question_request(m).is_some());
            let (late_id, late_session, late_prompts) =
                third_seen.iter().find_map(question_request).unwrap();
            assert_eq!((late_id, &late_session), (question, &session));
            assert_eq!(late_prompts, vec![question_prompt()]);

            // The second client answers.
            second.respond(
                9,
                question,
                Some(vec![QuestionAnswer {
                    selected: vec!["Postgres".to_string()],
                    text: None,
                }]),
            );
            let mut answered = Vec::new();
            assert!(second.read_outcome(&mut answered, 9).is_ok());

            // Everyone is told. The answering client's own `question/resolved` came ahead of the
            // acknowledgement it just read; the other two have it still to read.
            assert!(
                answered
                    .iter()
                    .any(|m| question_resolved(m) == Some(question)),
                "the client that answered is told too, ahead of its acknowledgement"
            );
            for (name, client) in [("first", &mut first), ("third", &mut third)] {
                let mut tail = Vec::new();
                client.read_until(&mut tail, |m| question_resolved(m) == Some(question));
                assert!(
                    tail.iter().any(|m| question_resolved(m) == Some(question)),
                    "{name} was told the question is over"
                );
            }
            let mut done = Vec::new();
            first.read_until(&mut done, is_turn_ended);
            assert_eq!(
                streamed_tool_result(&done).as_deref(),
                Some("Q1: Which database?\nA1: Postgres")
            );
            session
        },
    );
    let _ = durable_outcome(&db_path, &session);
    let _ = std::fs::remove_file(&db_path);
}

/// FX-b item 4. `question/respond` names only a number and the numbers are sequential, so a client
/// that was never shown the question — attached, initialised, but not subscribed to the session —
/// could answer or dismiss it, and its text then entered that session's model context. Only a
/// connection the question was SENT to is heard: anyone else gets exactly the error an unknown id
/// gets (so the id space leaks nothing), and the question stays pending. A connection that
/// subscribes afterwards is re-sent the question, joins the ones it was shown to, and can then
/// answer it.
#[test]
fn a_connection_that_was_never_shown_the_question_can_neither_answer_nor_dismiss_it() {
    let (db_path, session) = run(
        Ingredients::new(vec![ask_turn()]),
        Some(SAFETY_TIMEOUT),
        |rig, mut first| {
            let session = first.handshake();
            // The outsider: attached and initialised, NOT subscribed to `session`.
            let mut outsider = rig.connect(ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1));
            let mut outsider_seen = Vec::new();
            outsider.send(
                1,
                Request::Initialize {
                    protocol_version: PROTOCOL_VERSION,
                    client: "ask-user-e2e/outsider".to_string(),
                },
            );
            assert!(outsider.read_outcome(&mut outsider_seen, 1).is_ok());

            first.submit(4, &session, "pick a database");
            let mut first_seen = Vec::new();
            first.read_until(&mut first_seen, |m| question_request(m).is_some());
            let (question, _, _) = first_seen.iter().find_map(question_request).unwrap();

            // It was never sent the question: an answer and a dismissal are each refused as an
            // unknown id is (`-32007`, `ErrorData::Question` naming the id it was given)...
            let wrong = Some(vec![QuestionAnswer {
                selected: vec!["SQLite".to_string()],
                text: None,
            }]);
            for (id, answers) in [(10, wrong.clone()), (11, None)] {
                outsider.respond(id, question, answers);
                let mut window = Vec::new();
                let error = outsider
                    .read_outcome(&mut window, id)
                    .expect_err("a connection that was never shown the question is refused");
                assert_eq!(error.code, -32007);
                assert_eq!(error.data, Some(ErrorData::Question { question }));
            }
            // ...which is the very error a guessed id that names nothing gets from it.
            let guess = QuestionId(question.0 + 1000);
            outsider.respond(12, guess, None);
            let mut window = Vec::new();
            let error = outsider
                .read_outcome(&mut window, 12)
                .expect_err("nothing is pending under that id");
            assert_eq!(error.code, -32007);
            assert_eq!(error.data, Some(ErrorData::Question { question: guess }));

            // The question is still pending: the outsider subscribes, is re-sent the SAME
            // question, and its answer is the one the model gets.
            outsider.send(
                20,
                Request::Subscribe {
                    session: session.clone(),
                    from_seq: Seq(0),
                },
            );
            assert!(outsider.read_outcome(&mut outsider_seen, 20).is_ok());
            outsider.read_until(&mut outsider_seen, |m| question_request(m).is_some());
            let (replayed, replayed_session, _) =
                outsider_seen.iter().find_map(question_request).unwrap();
            assert_eq!((replayed, &replayed_session), (question, &session));
            outsider.respond(
                21,
                question,
                Some(vec![QuestionAnswer {
                    selected: vec!["Postgres".to_string()],
                    text: None,
                }]),
            );
            let mut answered = Vec::new();
            assert!(matches!(
                outsider.read_outcome(&mut answered, 21),
                Ok(Response::QuestionRecorded { question: recorded }) if recorded == question
            ));

            let mut done = Vec::new();
            first.read_until(&mut done, is_turn_ended);
            assert!(
                done.iter().any(|m| question_resolved(m) == Some(question)),
                "the first client, which was shown the question, is told it is over"
            );
            assert_eq!(
                streamed_tool_result(&done).as_deref(),
                Some("Q1: Which database?\nA1: Postgres"),
                "the refused answer never reached the model: the one that did is the later, valid one"
            );
            session
        },
    );
    let _ = durable_outcome(&db_path, &session);
    let _ = std::fs::remove_file(&db_path);
}

// ==========================================================================================
// 8. A child session
// ==========================================================================================

/// A child session is never offered the tool. A parent that delegates through `task` is, and a
/// child it spawns has a `Preamble` without `ask_user` — while keeping the rest of the catalog.
/// And a child whose scripted model calls it anyway (it was never told it exists) gets an
/// unknown-tool failure: no question reaches the client, and the child's turn is not parked.
#[test]
fn a_child_sessions_tools_lack_ask_user_and_a_top_level_sessions_have_it() {
    let parent_script: TurnScript = vec![
        tool_use_step(call(
            "task1",
            "task",
            serde_json::json!({
                "description": "ask a question",
                "prompt": "ask the human something"
            }),
        )),
        end_turn_step("parent done"),
    ];
    let child_script: TurnScript = vec![
        tool_use_step(call("childask", "ask_user", question_args())),
        end_turn_step("child done"),
    ];
    // Three `build()` calls: the parent's turn, `begin`'s model validation (its parts are
    // discarded), and the child's `run`.
    let ingredients = Ingredients::new(vec![parent_script, vec![], child_script]).with_subagents();

    let (db_path, (parent_tools, child_tools, child_result, saw_question, child_reason)) =
        run(ingredients, Some(SAFETY_TIMEOUT), |_rig, mut client| {
            let parent = client.handshake();
            client.submit(4, &parent, "delegate");
            let mut seen = Vec::new();
            client.read_until(&mut seen, is_turn_ended);
            let saw_question = seen.iter().any(|m| question_request(m).is_some());

            let fetch_events = |client: &mut Client, id: u64, session: &SessionId| {
                client.send(
                    id,
                    Request::GetEvents {
                        session: session.clone(),
                        from_seq: Seq(0),
                        limit: 1000,
                        kinds: None,
                    },
                );
                let mut window = Vec::new();
                match client.read_outcome(&mut window, id) {
                    Ok(Response::Events { events, .. }) => events,
                    other => panic!("expected Events, got {other:?}"),
                }
            };
            let parent_events = fetch_events(&mut client, 10, &parent);
            let child = parent_events
                .iter()
                .find_map(|e| match &e.body {
                    EventBody::Journal(JournalEvent::ChildSpawned { child, .. }) => {
                        Some(child.clone())
                    }
                    _ => None,
                })
                .expect("the parent spawned a child");
            let child_events = fetch_events(&mut client, 11, &child);

            let names = |events: &[Event]| -> Vec<String> {
                events
                    .iter()
                    .find_map(|e| match &e.body {
                        EventBody::Surface(SurfaceEvent::Preamble(p)) => {
                            Some(p.tools.iter().map(|t| t.name.clone()).collect())
                        }
                        _ => None,
                    })
                    .expect("a Preamble was authored")
            };
            let child_result = child_events.iter().find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => Some(r.outcome.clone()),
                _ => None,
            });
            let child_reason = child_events.iter().find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
                _ => None,
            });
            (
                names(&parent_events),
                names(&child_events),
                child_result,
                saw_question,
                child_reason,
            )
        });
    let _ = std::fs::remove_file(&db_path);

    assert!(
        parent_tools.iter().any(|t| t == "ask_user"),
        "a top-level session is offered ask_user: {parent_tools:?}"
    );
    assert!(parent_tools.iter().any(|t| t == "task"));
    assert!(
        !child_tools.iter().any(|t| t == "ask_user"),
        "a child session is never offered ask_user: {child_tools:?}"
    );
    for kept in ["read", "write", "edit", "bash", "todo"] {
        assert!(
            child_tools.iter().any(|t| t == kept),
            "the child keeps {kept}: {child_tools:?}"
        );
    }
    assert!(
        !saw_question,
        "a child's attempt to ask reached no client — it cannot reach a human"
    );
    match child_result {
        Some(ToolOutcome::Failed { message, .. }) => assert!(
            message.contains("ask_user"),
            "an unknown-tool failure naming the tool: {message}"
        ),
        other => panic!("the child's ask_user call must fail as an unknown tool, got {other:?}"),
    }
    assert_eq!(child_reason, Some(TurnEndReason::Completed));
}

// ==========================================================================================
// The inline path
// ==========================================================================================

/// A bare `Server` driven through `handle` — the test-only inline path, where the dispatch
/// thread runs the turn itself — answers `ask_user` with `NobodyToAsk` at once. A seam that sent
/// an `Inbound::Ask` and then waited for dispatch to answer it would block the one thread that
/// could: this is the test that fails by hanging if the inline path is ever wired a
/// `ThreadedUser`.
#[test]
fn the_inline_path_answers_nobody_to_ask_instead_of_deadlocking() {
    let db_path = unique_temp_path("inline");
    let store = SessionStore::open(&db_path, Box::new(SystemClock)).expect("open store");
    let mut server = Server::with_ingredients(
        store,
        Box::new(Ingredients::new(vec![ask_turn()])),
        Box::new(CoreSystemClock),
    );
    let msg = |id: u64, request: Request| ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request,
    };
    server.handle(msg(
        1,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "ask-user-e2e/inline".to_string(),
        },
    ));
    let created = server.handle(msg(
        2,
        Request::CreateSession {
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            model: "scripted-ask-user-e2e".to_string(),
            parent: None,
            forked_from: None,
        },
    ));
    let session = match created.last() {
        Some(ServerMessage::Response(r)) => match &r.outcome {
            Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
            other => panic!("expected SessionCreated, got {other:?}"),
        },
        other => panic!("expected a response, got {other:?}"),
    };
    server.handle(msg(
        3,
        Request::Subscribe {
            session: session.clone(),
            from_seq: Seq(0),
        },
    ));

    let frames = server.handle(msg(
        4,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("pick a database")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    ));

    assert_eq!(streamed_tool_result(&frames).as_deref(), Some(NOBODY_TEXT));
    assert_eq!(streamed_turn_end(&frames), Some(TurnEndReason::Completed));
    assert!(
        !frames.iter().any(|m| question_request(m).is_some()),
        "no question was put to anyone on the inline path"
    );
    let _ = std::fs::remove_file(&db_path);
}
