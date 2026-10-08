//! Task 7 (docs/plans/protocol-amendments-gui-plan.md, Part I completion): the six acceptance
//! criteria for multi-client attach, spec §1.9. Each test names the `../claude-code/
//! CHANGELOG.md` line it pins — a behaviour shipped by a product that built exactly this
//! feature, read as a requirement.
//!
//! Real `spawn_connection`/`dispatch_loop` over real `std::io::pipe()` pairs: multiple genuine
//! connections, one dispatch thread — the same shape `crates/server/src/transport.rs`'s own
//! multi-connection tests use, built here entirely over the crate's public API (Global
//! Constraint 4's boundary: no processes, real pipes). §1.4 and §1.6 land in the same commit
//! (spec §1.6): this file's own existence depends on `subscribe_at_seam` (plan Task 5).

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hephaestus_core::{
    AllowlistPolicy, CacheObservation, DenyingApprover, Policy, PrefixWitness, Provider,
    ProviderError, ProviderEvent, ProviderStream, RequestParams, SessionConfig, ShapedRequest,
    ShapingDiagnostics, Usage,
};
use hephaestus_events::{
    ApprovalDecision, ContentBlock, DrainMode, Seq, StopReason, ToolCallId, ToolCallRef,
};
use hephaestus_protocol::{
    ClientMessage, JsonRpcVersion, Notification, Outcome, PROTOCOL_VERSION, Request, RequestId,
    Response, ServerMessage,
};
use hephaestus_server::{
    AgentIngredients, ConnectionId, CoreSystemClock, Server, SessionStore, dispatch_loop,
    spawn_connection,
};

// ---------------------------------------------------------------------------------------
// Harness: N real connections against one Server, one dispatch thread.
// ---------------------------------------------------------------------------------------

fn unique_temp_path(tag: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "heph-mc-e2e-{tag}-{}-{nanos}-{count}.db",
        std::process::id()
    ))
}

/// A one-shot, no-sleep synchronization gate (Global Constraint 21's discipline): a scripted
/// provider calls `wait_open` to block until the test calls `open`, and vice versa, so a
/// second connection's action can be made to land PROVABLY while a turn is mid-wait rather
/// than racing it.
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

/// A scripted, gated, two-step provider: a non-allowlisted `bash date` `ToolCallParsed` at
/// step 0 (`Ask` — spec §6.4.6's own worked example: harmless AND observable if it actually
/// runs), then `EndTurn` at step 1. `enter_step0` opens the instant `stream` is called for
/// step 0 — BEFORE the tool call is even parsed — and `hold_step0` blocks step 0's own return
/// until the test releases it, so the test can prove a second connection's action lands
/// strictly inside the window between "the turn has started" and "the approval wait is
/// entered", with no sleep. One struct handling BOTH steps (rather than a per-step object)
/// sidesteps a real lifetime hazard: `Provider::stream`'s returned `ProviderStream<'a>`
/// borrows from `&'a self`, so a wrapper that hands out a FRESH, locally-popped
/// `Box<dyn Provider>` per call cannot return a stream borrowed from it — the popped box does
/// not live past the call that popped it.
struct GatedTwoStepProvider {
    enter_step0: Arc<TestGate>,
    hold_step0: Arc<TestGate>,
    call_id: &'static str,
    /// `true` until the first `stream` call, which is step 0 (the gated, tool-calling one);
    /// every call after is step 1 (`EndTurn`). `core` never calls `stream` concurrently with
    /// itself (one turn, one thread), so a plain `Mutex<bool>` needs no fancier synchronization.
    first_call: Mutex<bool>,
}

impl Provider for GatedTwoStepProvider {
    fn name(&self) -> &str {
        "gated-mc"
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
                provider: "gated-mc".to_string(),
                model: "gated-mc".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        let usage = Some(Usage {
            input: 10,
            output: 5,
            cache_read: 0,
            cache_write: 0,
        });
        let cache = CacheObservation {
            hit: false,
            unreported: false,
        };
        let mut first = self.first_call.lock().unwrap();
        if *first {
            *first = false;
            drop(first);
            self.enter_step0.open();
            self.hold_step0.wait_open();
            let script: Vec<Result<ProviderEvent, ProviderError>> = vec![
                Ok(ProviderEvent::ToolCallParsed {
                    block: 0,
                    call: ToolCallRef {
                        id: ToolCallId::new(self.call_id),
                        slot: 0,
                        name: "bash".to_string(),
                        args: serde_json::json!({ "command": "date" }),
                    },
                }),
                Ok(ProviderEvent::Finished {
                    stop_reason: StopReason::ToolUse,
                    usage,
                    cache,
                }),
            ];
            Ok(Box::new(script.into_iter()))
        } else {
            drop(first);
            let script: Vec<Result<ProviderEvent, ProviderError>> = vec![
                Ok(ProviderEvent::BlockFinished {
                    block: 0,
                    content: ContentBlock::text("done"),
                }),
                Ok(ProviderEvent::Finished {
                    stop_reason: StopReason::EndTurn,
                    usage,
                    cache,
                }),
            ];
            Ok(Box::new(script.into_iter()))
        }
    }
}

/// `AgentIngredients` for the gated `bash date` -> `EndTurn` two-step turn every approval-
/// flavored test in this file shares.
struct GatedIngredients {
    enter_step0: Arc<TestGate>,
    hold_step0: Arc<TestGate>,
    call_id: &'static str,
}

impl AgentIngredients for GatedIngredients {
    #[allow(clippy::type_complexity)]
    fn build(
        &self,
        cwd: &std::path::Path,
        _model: &str,
    ) -> Result<
        (
            Vec<Box<dyn Provider>>,
            Vec<Box<dyn hephaestus_core::Tool>>,
            Box<dyn Policy>,
            Box<dyn hephaestus_core::Approver>,
            SessionConfig,
        ),
        String,
    > {
        let provider = GatedTwoStepProvider {
            enter_step0: Arc::clone(&self.enter_step0),
            hold_step0: Arc::clone(&self.hold_step0),
            call_id: self.call_id,
            first_call: Mutex::new(true),
        };
        Ok((
            vec![Box::new(provider)],
            hephaestus_core::catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "gated-mc".to_string(),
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
}

/// A no-turn `AgentIngredients` — `turn/submit` is never exercised by the tests that use this,
/// only `log/append`/`stream/subscribe`.
struct NoTurnIngredients;

impl AgentIngredients for NoTurnIngredients {
    fn build(
        &self,
        _cwd: &std::path::Path,
        model: &str,
    ) -> Result<
        (
            Vec<Box<dyn Provider>>,
            Vec<Box<dyn hephaestus_core::Tool>>,
            Box<dyn Policy>,
            Box<dyn hephaestus_core::Approver>,
            SessionConfig,
        ),
        String,
    > {
        Err(format!(
            "no turn is expected in this test (model {model:?})"
        ))
    }

    fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
        vec![]
    }
}

fn gated_server(
    path: &std::path::Path,
    enter_step0: &Arc<TestGate>,
    hold_step0: &Arc<TestGate>,
    call_id: &'static str,
) -> Server {
    let mut server = Server::with_ingredients(
        SessionStore::open(path, Box::new(hephaestus_server::FixedClock::new(1_000))).unwrap(),
        Box::new(GatedIngredients {
            enter_step0: Arc::clone(enter_step0),
            hold_step0: Arc::clone(hold_step0),
            call_id,
        }),
        Box::new(CoreSystemClock),
    );
    server.set_approval_timeout(Duration::from_secs(30));
    server
}

fn no_turn_server(path: &std::path::Path) -> Server {
    Server::with_ingredients(
        SessionStore::open(path, Box::new(hephaestus_server::FixedClock::new(1_000))).unwrap(),
        Box::new(NoTurnIngredients),
        Box::new(CoreSystemClock),
    )
}

/// One simulated client: a real `std::io::pipe()` pair in each direction, wired to the server
/// via `spawn_connection`. `send`/`read_frame` speak NDJSON directly, matching every other
/// pipe-based suite in this crate.
struct Client {
    writer: Option<std::io::PipeWriter>,
    reader: BufReader<std::io::PipeReader>,
}

fn spawn_client<'s>(
    scope: &'s std::thread::Scope<'s, '_>,
    inbound_tx: &std::sync::mpsc::Sender<hephaestus_server::Inbound>,
    // Deliberately NOT `&'s AtomicUsize` — `Scope<'scope, 'env>` is invariant in `'scope`, so
    // tying this to the SAME `'s` as `scope` over-constrains it (see `spawn_connection`'s own
    // doc, transport.rs): `pending` is only ever touched synchronously, right here, so an
    // ordinary, independently-elided borrow is both sufficient and what keeps this callable
    // with `pending` declared in the enclosing (`'env`) frame, outside `thread::scope`.
    pending: &AtomicUsize,
    id: ConnectionId,
) -> Client {
    let (server_read, client_write) = std::io::pipe().expect("pipe (client -> server)");
    let (client_read, server_write) = std::io::pipe().expect("pipe (server -> client)");
    spawn_connection(
        scope,
        id,
        inbound_tx.clone(),
        pending,
        BufReader::new(server_read),
        server_write,
        None,
    );
    Client {
        writer: Some(client_write),
        reader: BufReader::new(client_read),
    }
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

    /// Closes this client's write half — the server observes EOF (`Inbound::Disconnected`).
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

    fn read_until(&mut self, stop: impl Fn(&ServerMessage) -> bool) -> Vec<ServerMessage> {
        let mut seen = Vec::new();
        loop {
            let frame = self.read_frame().expect("EOF before the expected frame");
            let done = stop(&frame);
            seen.push(frame);
            if done {
                return seen;
            }
        }
    }

    /// Finding 8 (review): the counterpart to `read_until` for a property whose failure mode
    /// is ABSENCE, not a specific later frame — `read_until` on a predicate that never matches
    /// blocks forever, because nothing else ever arrives to unblock it. Reads every frame up
    /// to EOF (the server closing its write half for this connection) and returns them all, so
    /// a caller checks membership in a bounded collection instead of waiting on a frame that
    /// may never come.
    fn read_to_eof(&mut self) -> Vec<ServerMessage> {
        let mut seen = Vec::new();
        while let Some(frame) = self.read_frame() {
            seen.push(frame);
        }
        seen
    }

    fn initialize_and_read(&mut self, id: u64) {
        self.send(
            id,
            Request::Initialize {
                protocol_version: PROTOCOL_VERSION,
                client: "multi-client-e2e/0".to_string(),
            },
        );
        match self.read_frame() {
            Some(ServerMessage::Response(r)) => match r.outcome {
                Outcome::Result(Response::Initialized { .. }) => {}
                other => panic!("expected Initialized, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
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
                        Response::ApprovalRecorded { .. } => "approval_recorded",
                        Response::Steered { .. } => "steered",
                        Response::Interrupted { .. } => "interrupted",
                        Response::Sessions { .. } => "sessions",
                        Response::Appended { .. } => "appended",
                        other => panic!("unexpected response in this suite: {other:?}"),
                    };
                    format!("resp:{name}:{id}")
                }
                Outcome::Error(e) => format!("err:{}:{id}", e.code),
            }
        }
        ServerMessage::Notification(n) => match &n.notification {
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

fn labels(frames: &[ServerMessage]) -> Vec<String> {
    frames.iter().map(label).collect()
}

fn position(labels: &[String], needle: &str) -> usize {
    labels
        .iter()
        .position(|l| l == needle)
        .unwrap_or_else(|| panic!("no {needle:?} frame in {labels:?}"))
}

fn event_seqs(frames: &[ServerMessage]) -> Vec<Seq> {
    frames
        .iter()
        .filter_map(|f| match f {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { event, .. } => Some(event.seq),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// (1) CHANGELOG.md:161 — a reconnecting client re-sent a growing backlog; a live session
// reported as stuck.
// ---------------------------------------------------------------------------------------

/// `from_seq` is the CLIENT's own parameter (never chosen by the server), and the historical
/// range is closed at `[from_seq, snapshot)` — a reconnect that subscribes from the last `Seq`
/// it actually rendered sees ZERO already-seen events, no matter how much the log has grown.
#[test]
fn a_reconnect_from_the_last_rendered_seq_replays_nothing_already_seen() {
    let path = unique_temp_path("reconnect");
    let mut server = no_turn_server(&path);
    let pending = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let inbound_tx = server.inbound_sender();
        let mut c1 = spawn_client(scope, &inbound_tx, &pending, ConnectionId::FIRST_REMOTE);
        // A plain reference, captured explicitly BEFORE the `move` closure: `move` would
        // otherwise move `pending` itself into the dispatch thread, leaving no `&pending` for
        // the LATER `spawn_client` calls below (this rig's connections attach across the
        // whole test, not all before `dispatch_loop` starts, unlike transport.rs's own
        // two-connections-then-dispatch rigs).
        let pending_ref = &pending;
        let dispatch = scope.spawn(move || dispatch_loop(&mut server, pending_ref));

        c1.initialize_and_read(1);
        c1.send(
            2,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        );
        let session = match c1.read_frame() {
            Some(ServerMessage::Response(r)) => match r.outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id,
                other => panic!("expected SessionCreated, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        };

        // The client renders up through some Seq, then "goes away" (in this test: simply
        // stops reading for a while, exactly as a flaky network client would) while more
        // events land.
        c1.send(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        // `subscribe_at_seam` (dispatch.rs) emits the `Subscribed` response FIRST and then
        // replays every historical event before it returns — and a brand new session already
        // carries two (`SessionStarted`, `Preamble`), so that replay tail lands on the wire
        // strictly AFTER the response. Stopping at the response alone would leave it unread in
        // the pipe, silently inflating the NEXT `read_until` instead. The fix is the same
        // barrier-round-trip idiom the reconnect half already uses below: because a single
        // connection's requests are handled strictly in order, `GetEvents`'s own response
        // cannot be written until Subscribe's whole batch (response + replay) already has
        // been, so reading until THIS response arrives is guaranteed to have swept up
        // everything Subscribe emitted, however many historical events there were.
        c1.send(
            10,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 100,
                kinds: None,
            },
        );
        let sub = c1.read_until(
            |m| matches!(m, ServerMessage::Response(r) if r.id == Some(RequestId::Number(10))),
        );
        assert!(
            matches!(&sub[0], ServerMessage::Response(_)),
            "Subscribed must be first"
        );
        let last_rendered = event_seqs(&sub).last().copied();

        c1.send(
            4,
            Request::Append {
                session: session.clone(),
                events: vec![hephaestus_protocol::EventDraft {
                    at: hephaestus_events::Timestamp(1),
                    body: hephaestus_events::EventBody::Journal(
                        hephaestus_events::JournalEvent::StepStarted {
                            step: hephaestus_events::StepId::new(0, 0),
                        },
                    ),
                }],
            },
        );
        let appended = c1.read_until(
            |m| matches!(m, ServerMessage::Response(r) if r.id == Some(RequestId::Number(4))),
        );
        let grown_seqs = event_seqs(&appended);
        assert_eq!(
            grown_seqs.len(),
            1,
            "one more event landed while c1 was away"
        );

        // c1 "reconnects": a brand new connection, subscribing from the LAST Seq it actually
        // rendered — never from 0, and never chosen by the server.
        c1.hang_up();
        let mut c2 = spawn_client(
            scope,
            &inbound_tx,
            &pending,
            ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1),
        );
        c2.initialize_and_read(1);
        let from_seq = Seq(last_rendered.map(|s| s.0 + 1).unwrap_or(0));
        c2.send(
            2,
            Request::Subscribe {
                session: session.clone(),
                from_seq,
            },
        );
        let replay = c2.read_until(|m| {
            matches!(m, ServerMessage::Response(r) if matches!(&r.outcome, Outcome::Result(Response::Subscribed { .. })))
        });
        // Nothing further arrives quickly on an idle session — give the dispatch thread a
        // moment to have delivered anything it was going to, then read whatever else queued.
        c2.send(
            3,
            Request::GetEvents {
                session: session.clone(),
                from_seq,
                limit: 100,
                kinds: None,
            },
        );
        let after = c2.read_until(
            |m| matches!(m, ServerMessage::Response(r) if r.id == Some(RequestId::Number(3))),
        );
        let mut all = replay;
        all.extend(after);
        let replayed_seqs = event_seqs(&all);
        assert!(
            replayed_seqs.iter().all(|s| *s >= from_seq),
            "nothing already seen may be replayed: {replayed_seqs:?} (from_seq={from_seq:?})"
        );

        c2.hang_up();
        dispatch
            .join()
            .expect("dispatch_loop must not panic")
            .expect("dispatch_loop must return Ok once every connection disconnects");
    });
    let _ = std::fs::remove_file(&path);
}

// ---------------------------------------------------------------------------------------
// (2) CHANGELOG.md:371 — a connection attaching after an approval appeared is not shown it.
// ---------------------------------------------------------------------------------------

/// Ruling A6 (spec §1.6): a connection that subscribes to a session with a pending approval is
/// sent that approval — the SAME `ApprovalId`, the SAME prompt — as part of its own subscribe,
/// not left waiting for a future event it will never see (the bug this criterion names).
#[test]
fn a_connection_subscribing_mid_wait_is_sent_the_pending_approval() {
    let path = unique_temp_path("mid-wait");
    let enter_step0 = TestGate::new();
    let hold_step0 = TestGate::new();
    let mut server = gated_server(&path, &enter_step0, &hold_step0, "call_a6");
    let pending = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let inbound_tx = server.inbound_sender();
        let mut c1 = spawn_client(scope, &inbound_tx, &pending, ConnectionId::FIRST_REMOTE);
        // A plain reference, captured explicitly BEFORE the `move` closure: `move` would
        // otherwise move `pending` itself into the dispatch thread, leaving no `&pending` for
        // the LATER `spawn_client` calls below (this rig's connections attach across the
        // whole test, not all before `dispatch_loop` starts, unlike transport.rs's own
        // two-connections-then-dispatch rigs).
        let pending_ref = &pending;
        let dispatch = scope.spawn(move || dispatch_loop(&mut server, pending_ref));

        c1.initialize_and_read(1);
        c1.send(
            2,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        );
        let session = match c1.read_frame() {
            Some(ServerMessage::Response(r)) => match r.outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id,
                other => panic!("expected SessionCreated, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        };

        // `request_approval` (controls.rs) broadcasts only to `subs.subscribers(&session)`
        // (Ruling A4) — there is no implicit self-subscribe for the connection that submitted
        // the turn. Without this, c1 is never in the broadcast set and the `read_until` below
        // that waits for its own `approval/request` blocks forever.
        c1.send(
            25,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        let c1_sub = c1.read_until(|m| {
            matches!(m, ServerMessage::Response(r) if matches!(&r.outcome, Outcome::Result(Response::Subscribed { .. })))
        });
        assert!(
            matches!(&c1_sub[0], ServerMessage::Response(_)),
            "Subscribed must be first"
        );

        hold_step0.open(); // let step 0 run straight through to the approval wait
        c1.send(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("run date")],
                effort: None,
                skills: vec![],
            },
        );
        enter_step0.wait_open(); // the turn has provably started

        // Connection 2 attaches strictly AFTER the model call started; wait for the real
        // `approval/request` to reach c1 (proof the wait is live) before subscribing.
        let mut c2 = spawn_client(
            scope,
            &inbound_tx,
            &pending,
            ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1),
        );
        c2.initialize_and_read(1);
        let pre = c1.read_until(|m| {
            matches!(
                m,
                ServerMessage::Notification(n) if matches!(n.notification, Notification::ApprovalRequest { .. })
            )
        });
        let approval_on_c1 = pre
            .iter()
            .find_map(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::ApprovalRequest {
                        approval, request, ..
                    } => Some((*approval, request.clone())),
                    _ => None,
                },
                _ => None,
            })
            .expect("c1 must see the approval request it triggered");

        c2.send(
            2,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        let c2_frames = c2.read_until(|m| {
            matches!(
                m,
                ServerMessage::Notification(n) if matches!(n.notification, Notification::ApprovalRequest { .. })
            )
        });
        let c2_labels = labels(&c2_frames);
        let subscribed_at = position(&c2_labels, "resp:subscribed:2");
        let approval_at = position(
            &c2_labels,
            &format!("notif:approval_request:{}", approval_on_c1.0.0),
        );
        assert!(
            subscribed_at < approval_at,
            "the prompt arrives after Subscribed, not before: {c2_labels:?}"
        );
        let approval_on_c2 = c2_frames
            .iter()
            .find_map(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::ApprovalRequest {
                        approval, request, ..
                    } => Some((*approval, request.clone())),
                    _ => None,
                },
                _ => None,
            })
            .unwrap();
        assert_eq!(
            approval_on_c2, approval_on_c1,
            "the SAME ApprovalId and the SAME prompt, replayed verbatim"
        );

        // Answer from c1; both connections must be dismissed (Ruling A4 + A6's late join).
        c1.send(
            4,
            Request::ApprovalResponse {
                approval: approval_on_c1.0,
                decision: ApprovalDecision::AllowOnce,
            },
        );
        let c1_tail = c1.read_until(
            |m| matches!(m, ServerMessage::Response(r) if r.id == Some(RequestId::Number(3))),
        );
        assert!(
            c1_tail.iter().any(|m| matches!(
                m,
                ServerMessage::Notification(n) if matches!(n.notification, Notification::ApprovalResolved { .. })
            )),
            "c1 must see resolved: {:?}",
            labels(&c1_tail)
        );
        let c2_tail = c2.read_until(|m| {
            matches!(
                m,
                ServerMessage::Notification(n) if matches!(n.notification, Notification::ApprovalResolved { .. })
            )
        });
        assert!(
            !c2_tail.is_empty(),
            "c2 (a late joiner via Ruling A6) must also see resolved"
        );

        c1.hang_up();
        c2.hang_up();
        dispatch
            .join()
            .expect("dispatch_loop must not panic")
            .expect("dispatch_loop must return Ok once every connection disconnects");
    });
    let _ = std::fs::remove_file(&path);
}

// ---------------------------------------------------------------------------------------
// (3) CHANGELOG.md:502 — a client joining mid-run sees an empty view of work in progress.
// Landed at Task 5 (dispatch::tests); re-run here at the e2e level, over real pipes.
// ---------------------------------------------------------------------------------------

/// Acceptance criterion 3: connection 2 subscribes WHILE connection 1's turn genuinely runs
/// (provably, via the gate) and sees the already-appended events with no gap and no overlap
/// at the snapshot, then the rest live.
#[test]
fn a_connection_subscribing_mid_turn_sees_the_turn_so_far_then_the_rest_live() {
    let path = unique_temp_path("mid-turn-e2e");
    let enter_step0 = TestGate::new();
    let hold_step0 = TestGate::new();
    let mut server = gated_server(&path, &enter_step0, &hold_step0, "call_c3");
    let pending = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let inbound_tx = server.inbound_sender();
        let mut c1 = spawn_client(scope, &inbound_tx, &pending, ConnectionId::FIRST_REMOTE);
        // A plain reference, captured explicitly BEFORE the `move` closure: `move` would
        // otherwise move `pending` itself into the dispatch thread, leaving no `&pending` for
        // the LATER `spawn_client` calls below (this rig's connections attach across the
        // whole test, not all before `dispatch_loop` starts, unlike transport.rs's own
        // two-connections-then-dispatch rigs).
        let pending_ref = &pending;
        let dispatch = scope.spawn(move || dispatch_loop(&mut server, pending_ref));

        c1.initialize_and_read(1);
        c1.send(
            2,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        );
        let session = match c1.read_frame() {
            Some(ServerMessage::Response(r)) => match r.outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id,
                other => panic!("expected SessionCreated, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        };

        // `request_approval` (controls.rs) broadcasts only to `subs.subscribers(&session)`
        // (Ruling A4) — there is no implicit self-subscribe for the connection that submitted
        // the turn. Without this, c1 is never in the broadcast set and the `read_until` below
        // that waits for its own `approval/request` blocks forever.
        c1.send(
            25,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        c1.read_until(|m| {
            matches!(m, ServerMessage::Response(r) if matches!(&r.outcome, Outcome::Result(Response::Subscribed { .. })))
        });

        hold_step0.open();
        c1.send(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("run date")],
                effort: None,
                skills: vec![],
            },
        );
        enter_step0.wait_open();

        let mut c2 = spawn_client(
            scope,
            &inbound_tx,
            &pending,
            ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1),
        );
        c2.initialize_and_read(1);
        // Wait for c1's own approval prompt first — proof the turn has reached the wait.
        c1.read_until(|m| {
            matches!(m, ServerMessage::Notification(n) if matches!(n.notification, Notification::ApprovalRequest { .. }))
        });
        c2.send(
            2,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        let approval = c2.read_until(|m| {
            matches!(m, ServerMessage::Notification(n) if matches!(n.notification, Notification::ApprovalRequest { .. }))
        });
        let approval_id = approval
            .iter()
            .find_map(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::ApprovalRequest { approval, .. } => Some(*approval),
                    _ => None,
                },
                _ => None,
            })
            .expect("c2 must see the pending approval mid-subscribe");

        c1.send(
            4,
            Request::ApprovalResponse {
                approval: approval_id,
                decision: ApprovalDecision::AllowOnce,
            },
        );
        let mut c2_all = approval;
        c2_all.extend(c2.read_until(|m| {
            matches!(m, ServerMessage::Notification(n) if matches!(&n.notification, Notification::Event{event,..} if event.kind() == "turn_ended"))
        }));

        let seqs = event_seqs(&c2_all);
        let expected: Vec<Seq> = (0..seqs.len() as u64).map(Seq).collect();
        assert_eq!(
            seqs,
            expected,
            "c2's Seq sequence must be contiguous from 0, historical then live: {:?}",
            labels(&c2_all)
        );
        assert!(
            seqs.len() > 4,
            "expected both a real replay and real live events"
        );

        c1.read_until(
            |m| matches!(m, ServerMessage::Response(r) if r.id == Some(RequestId::Number(3))),
        );
        c1.hang_up();
        c2.hang_up();
        dispatch
            .join()
            .expect("dispatch_loop must not panic")
            .expect("dispatch_loop must return Ok once every connection disconnects");
    });
    let _ = std::fs::remove_file(&path);
}

// ---------------------------------------------------------------------------------------
// (4) CHANGELOG.md:633 — a client must wait for the next state transition to learn the
// current state.
// ---------------------------------------------------------------------------------------

/// A census, not a scenario: the only server-pushed state that is NOT itself derived from an
/// appended event (i.e. not a `stream/event`) is `approval/request` and, since the ask_user spec
/// (2026-10-06), `question/request` — each with its `*/resolved` dismissal of that SAME one piece
/// of state, never a second one. Both prompts are replayed to a connection that subscribes while
/// they are pending (Ruling A6; `question/request`'s own replay is pinned by
/// `ask_user_e2e.rs`), so neither is reachable only through a future event. If a later change
/// adds a further kind of push, this test fails structurally (the match below stops compiling)
/// AND at the wire-method level (the `METHODS` cross-check) — that is the point.
#[test]
fn nothing_a_client_renders_is_reachable_only_through_a_future_event() {
    fn classify(method: &'static str) -> &'static str {
        // Exhaustive by construction: every `Notification::method()` string, matched here by
        // hand so a NEW variant (which would add a new string to `Notification::METHODS`)
        // shows up as an "unclassified" panic below rather than silently passing.
        match method {
            "stream/event" => "derived-from-an-appended-event",
            "approval/request" => "NOT derived from an appended event (a live prompt)",
            "approval/resolved" => {
                "NOT derived from an appended event (a dismissal of the SAME prompt)"
            }
            "question/request" => "NOT derived from an appended event (a live prompt)",
            "question/resolved" => {
                "NOT derived from an appended event (a dismissal of the SAME prompt)"
            }
            other => panic!(
                "unclassified Notification method {other:?} — a new push kind was added \
                 without deciding whether a client can learn it any way OTHER than waiting \
                 for a future event; this test must be updated deliberately, not silently"
            ),
        }
    }

    let not_event_derived: Vec<&'static str> = Notification::METHODS
        .iter()
        .copied()
        .filter(|m| classify(m) != "derived-from-an-appended-event")
        .collect();

    assert_eq!(
        not_event_derived,
        vec![
            "approval/request",
            "approval/resolved",
            "question/request",
            "question/resolved"
        ],
        "the set of server-pushed, non-event-derived state must be exactly these four: two \
         prompts and the two dismissals of them"
    );
}

// ---------------------------------------------------------------------------------------
// (5) CHANGELOG.md:673 — state updates lost when a connection recovers.
// ---------------------------------------------------------------------------------------

/// Zero at-most-once deliveries remain in the protocol: the log is the state (a reconnect
/// replays it in full, criterion 1) and the one at-most-once delivery — the approval prompt —
/// is replayable too (Ruling A6). A connection that subscribes, drops mid-turn, and reattaches
/// loses no event AND no prompt: everything it missed is recoverable from a fresh subscribe.
#[test]
fn a_connection_that_drops_and_reattaches_mid_turn_loses_no_event_and_no_prompt() {
    let path = unique_temp_path("drop-reattach");
    let enter_step0 = TestGate::new();
    let hold_step0 = TestGate::new();
    let mut server = gated_server(&path, &enter_step0, &hold_step0, "call_c5");
    let pending = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let inbound_tx = server.inbound_sender();
        let mut c1 = spawn_client(scope, &inbound_tx, &pending, ConnectionId::FIRST_REMOTE);
        // A plain reference, captured explicitly BEFORE the `move` closure: `move` would
        // otherwise move `pending` itself into the dispatch thread, leaving no `&pending` for
        // the LATER `spawn_client` calls below (this rig's connections attach across the
        // whole test, not all before `dispatch_loop` starts, unlike transport.rs's own
        // two-connections-then-dispatch rigs).
        let pending_ref = &pending;
        let dispatch = scope.spawn(move || dispatch_loop(&mut server, pending_ref));

        c1.initialize_and_read(1);
        c1.send(
            2,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        );
        let session = match c1.read_frame() {
            Some(ServerMessage::Response(r)) => match r.outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id,
                other => panic!("expected SessionCreated, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        };

        let dropper_id = ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1);
        let mut dropper = spawn_client(scope, &inbound_tx, &pending, dropper_id);
        dropper.initialize_and_read(1);
        dropper.send(
            2,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        dropper.read_until(|m| {
            matches!(m, ServerMessage::Response(r) if matches!(&r.outcome, Outcome::Result(Response::Subscribed { .. })))
        });

        hold_step0.open();
        c1.send(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("run date")],
                effort: None,
                skills: vec![],
            },
        );
        enter_step0.wait_open();

        // `dropper` sees the approval prompt, THEN vanishes mid-wait — before ever answering.
        let seen_before_drop = dropper.read_until(|m| {
            matches!(m, ServerMessage::Notification(n) if matches!(n.notification, Notification::ApprovalRequest { .. }))
        });
        let approval_id = seen_before_drop
            .iter()
            .find_map(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::ApprovalRequest { approval, .. } => Some(*approval),
                    _ => None,
                },
                _ => None,
            })
            .expect("dropper must see the prompt before it vanishes");
        // Deliberately NOT `event_seqs(&seen_before_drop).last()`: the durable
        // `event:approval_requested` notification (the journalled ask) always precedes the
        // ephemeral `notif:approval_request` this read stops at, so it IS already inside
        // `seen_before_drop` — "the last Seq actually rendered" would then be the ask's own
        // seq, and reconnecting from one past it would exclude the very event the assertions
        // below check the reconnect recovers. Skip back past it explicitly: the last Seq
        // rendered BEFORE the ask itself, so the reattach's replay starts strictly before it
        // and must show it again — proving the durable log, not just the live broadcast,
        // carries it.
        let last_seq_before_drop = seen_before_drop.iter().rev().find_map(|m| match m {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { event, .. } if event.kind() != "approval_requested" => {
                    Some(event.seq)
                }
                _ => None,
            },
            _ => None,
        });
        dropper.hang_up();

        // LOCAL (c1) answers — dropper is gone, but the turn is not: c1 is still live.
        c1.send(
            4,
            Request::ApprovalResponse {
                approval: approval_id,
                decision: ApprovalDecision::AllowOnce,
            },
        );
        c1.read_until(
            |m| matches!(m, ServerMessage::Response(r) if r.id == Some(RequestId::Number(3))),
        );

        // `dropper` "reattaches": a brand-new connection, subscribing from the last Seq it
        // actually rendered. It must recover BOTH the events it missed AND get the SAME
        // approval prompt again — even though the approval has ALREADY been decided and the
        // tool has ALREADY run, this is about whether the log-replay path itself lost
        // anything, which the historical replay (not a live re-ask) proves either way.
        let reattached_id = ConnectionId(ConnectionId::FIRST_REMOTE.0 + 2);
        let mut reattached = spawn_client(scope, &inbound_tx, &pending, reattached_id);
        reattached.initialize_and_read(1);
        let from_seq = Seq(last_seq_before_drop.map(|s| s.0 + 1).unwrap_or(0));
        reattached.send(
            2,
            Request::Subscribe {
                session: session.clone(),
                from_seq,
            },
        );
        let replay = reattached.read_until(|m| {
            matches!(&m, ServerMessage::Notification(n) if matches!(&n.notification, Notification::Event{event,..} if event.kind() == "turn_ended"))
        });
        let replayed_seqs = event_seqs(&replay);
        assert!(
            !replayed_seqs.is_empty(),
            "the reattached connection must recover the events it missed: {:?}",
            labels(&replay)
        );
        assert!(
            replayed_seqs.iter().all(|s| *s >= from_seq),
            "no already-seen Seq may repeat: {replayed_seqs:?}"
        );
        // The replay must contain, in order, ApprovalRequested (historical) followed by
        // ApprovalDecided (also historical, since the decision already landed durably by now)
        // — nothing about the durable log lost the prompt's own trace.
        let replay_labels = labels(&replay);
        let requested_at = replay_labels
            .iter()
            .position(|l| l == "event:approval_requested");
        let decided_at = replay_labels
            .iter()
            .position(|l| l == "event:approval_decided");
        assert!(
            requested_at.is_some() && decided_at.is_some() && requested_at < decided_at,
            "the durable log must retain both the ask and the decision, in order: {replay_labels:?}"
        );

        c1.hang_up();
        reattached.hang_up();
        dispatch
            .join()
            .expect("dispatch_loop must not panic")
            .expect("dispatch_loop must return Ok once every connection disconnects");
    });
    let _ = std::fs::remove_file(&path);
}

// ---------------------------------------------------------------------------------------
// Reconnect mid-turn: a NEW connection's `initialize` followed by `session/resume` on the
// SAME connection, both arriving while a turn is still running elsewhere.
// ---------------------------------------------------------------------------------------

/// Repro for the wire trace `web/tests/e2e/reconnect.spec.ts:28` captured: a reconnecting
/// client's brand-new connection sends `initialize` (answered `initialized`), then
/// `session/resume` on the SAME connection — and got back `not_initialized`, as if the
/// handshake it had JUST completed had never happened.
///
/// Root cause: `Connections::connect`'s unconditional overwrite (dispatch.rs). While a turn is
/// running, `ControlInbox::classify_mid_turn`'s `Inbound::Connected` arm does two things for a
/// newly-announcing connection — registers it in the turn-scoped `Connections` share
/// immediately (so `initialize`/`stream/subscribe` can be served AT the seam, Ruling A6) AND
/// re-queues the identical `Connected` frame onto `self.deferred`, so `transport::
/// dispatch_loop`'s own admission counter still observes it once the turn ends (that queue's
/// own doc names the reason: "harmless overwrite with identical data"). But `initialize`
/// answered at the seam runs BETWEEN those two moments and sets `handshaken` on that same
/// registry entry — and the redelivered `Connected`, once the turn ends and the deferred queue
/// drains, calls `Connections::connect` a SECOND time, which inserts a brand new
/// `ConnectionState { handshaken: false, .. }` over it, silently un-completing the handshake.
/// `session/resume`, deferred right behind that same `Connected` frame (mid-turn, every request
/// but `initialize`/`stream/subscribe` defers — spec §6.4.4's last bullet), is then answered
/// against the just-reset entry: `NotInitialized`, not `SessionResumed`.
///
/// This test controls the two orderings the report calls out directly rather than racing real
/// OS threads for them: `b` (the reconnecting connection) is fully connected AND handshaken —
/// proven by reading its `Initialized` response — strictly before `a` (the old connection) is
/// hung up, which is what proves "`a`'s disconnect is processed after `b`'s `initialize`" by
/// construction (program order on one dispatch thread), and is also what keeps the turn alive
/// across the hang-up (`Connections::is_idle` — Ruling A8 — only fires once the WHOLE
/// connection set is empty, and `b` is still live).
#[test]
fn a_reconnecting_connections_session_resume_is_not_told_it_never_initialized() {
    let path = unique_temp_path("reconnect-resume");
    let enter_step0 = TestGate::new();
    let hold_step0 = TestGate::new();
    let mut server = gated_server(&path, &enter_step0, &hold_step0, "call_reconnect");
    let pending = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let inbound_tx = server.inbound_sender();
        let mut a = spawn_client(scope, &inbound_tx, &pending, ConnectionId::FIRST_REMOTE);
        let pending_ref = &pending;
        let dispatch = scope.spawn(move || dispatch_loop(&mut server, pending_ref));

        a.initialize_and_read(1);
        a.send(
            2,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        );
        let session = match a.read_frame() {
            Some(ServerMessage::Response(r)) => match r.outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id,
                other => panic!("expected SessionCreated, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        };
        // `a` subscribes to its own session so it sees the approval prompt directly and can
        // read the `ApprovalId` off it, below — the same technique
        // `a_connection_that_drops_and_reattaches_mid_turn_loses_no_event_and_no_prompt` uses,
        // just on the submitting connection this time (this test needs no third, spectating
        // connection: `a` plays both roles).
        a.send(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        a.read_until(|m| {
            matches!(m, ServerMessage::Response(r) if matches!(&r.outcome, Outcome::Result(Response::Subscribed { .. })))
        });

        hold_step0.open();
        a.send(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("run date")],
                effort: None,
                skills: vec![],
            },
        );
        enter_step0.wait_open();

        // Blocks until the turn is PROVABLY inside the approval wait (`request_approval`'s own
        // blocking `recv_timeout` loop) — the same proof-by-observable the sibling test uses
        // rather than a sleep.
        let seen = a.read_until(|m| {
            matches!(m, ServerMessage::Notification(n) if matches!(n.notification, Notification::ApprovalRequest { .. }))
        });
        let approval_id = seen
            .iter()
            .find_map(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::ApprovalRequest { approval, .. } => Some(*approval),
                    _ => None,
                },
                _ => None,
            })
            .expect("a must see the prompt");

        // "b" is the reconnecting client: a brand-new connection, mid-turn. Its `Connected`
        // frame is registered immediately AND deferred (classify_mid_turn); `initialize` is
        // served right at the seam (Ruling A6) — `initialize_and_read` blocking on the reply
        // is what proves the dispatch thread has fully processed `b`'s `Connected` + handshake
        // before this test proceeds one line further.
        let b_id = ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1);
        let mut b = spawn_client(scope, &inbound_tx, &pending, b_id);
        b.initialize_and_read(1);

        // `session/resume` on the SAME connection, immediately after — exactly the wire order
        // the report captured. Mid-turn, this is not one of the seam's two served requests, so
        // it defers (queued right behind `b`'s own re-deferred `Connected` frame) rather than
        // answering yet.
        b.send(
            2,
            Request::ResumeSession {
                session: session.clone(),
            },
        );

        // `a` (the OLD connection) hangs up NOW — strictly after `b` is registered AND
        // handshaken, so `Connections::is_idle` never sees an empty set (`b` keeps it alive)
        // and the turn is not aborted. This is "a's disconnect processed after b's initialize"
        // by construction: `Inbound::Disconnected { a }` cannot even be pushed until this line
        // runs, and every event queued before it (all of `b`'s) was already fully drained by
        // the blocking reads above.
        a.hang_up();

        // `b` resolves the approval itself (any live connection may — `consume_during_wait`
        // matches on the `ApprovalId` alone, spec §1.7) so the turn can finish and the
        // deferred queue can drain without depending on `a`, which is gone.
        b.send(
            3,
            Request::ApprovalResponse {
                approval: approval_id,
                decision: ApprovalDecision::AllowOnce,
            },
        );
        match b.read_frame() {
            Some(ServerMessage::Response(r)) => match r.outcome {
                Outcome::Result(Response::ApprovalRecorded { .. }) => {}
                other => panic!("expected ApprovalRecorded, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        }

        // The turn runs to completion (tool executes, `EndTurn`), the ControlInbox's deferred
        // queue drains — `b`'s redelivered `Connected` first, then `b`'s own `session/resume`
        // — and THIS is the read that must NOT come back `not_initialized`.
        match b.read_frame() {
            Some(ServerMessage::Response(r)) => match r.outcome {
                Outcome::Result(Response::SessionResumed { .. }) => {}
                Outcome::Error(e) => panic!(
                    "session/resume on the reconnecting connection must not be told it never \
                     initialized (it just did, on this same connection): {e:?}"
                ),
                other => panic!("expected SessionResumed, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        }

        b.hang_up();
        dispatch
            .join()
            .expect("dispatch_loop must not panic")
            .expect("dispatch_loop must return Ok once every connection disconnects");
    });
    let _ = std::fs::remove_file(&path);
}

// ---------------------------------------------------------------------------------------
// (6) CHANGELOG.md:3605 — new events interleaving with the historical flush at connection
// time. Landed at Task 5 (dispatch::tests); re-run here at the e2e level, over real pipes.
// ---------------------------------------------------------------------------------------

/// Acceptance criterion 6: the seq sequence a mid-turn subscriber receives is contiguous from
/// `from_seq`, with no gap and no duplicate — recording the subscription and snapshotting
/// `next_seq` happen in one synchronous step on the one dispatch thread, over a real
/// multi-connection wire topology this time (not just the in-process rig Task 5 used).
#[test]
fn a_subscribe_at_a_turn_seam_replays_and_streams_with_no_gap_and_no_duplicate() {
    let path = unique_temp_path("no-gap-e2e");
    let enter_step0 = TestGate::new();
    let hold_step0 = TestGate::new();
    let mut server = gated_server(&path, &enter_step0, &hold_step0, "call_c6");
    let pending = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let inbound_tx = server.inbound_sender();
        let mut c1 = spawn_client(scope, &inbound_tx, &pending, ConnectionId::FIRST_REMOTE);
        // A plain reference, captured explicitly BEFORE the `move` closure: `move` would
        // otherwise move `pending` itself into the dispatch thread, leaving no `&pending` for
        // the LATER `spawn_client` calls below (this rig's connections attach across the
        // whole test, not all before `dispatch_loop` starts, unlike transport.rs's own
        // two-connections-then-dispatch rigs).
        let pending_ref = &pending;
        let dispatch = scope.spawn(move || dispatch_loop(&mut server, pending_ref));

        c1.initialize_and_read(1);
        c1.send(
            2,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        );
        let session = match c1.read_frame() {
            Some(ServerMessage::Response(r)) => match r.outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id,
                other => panic!("expected SessionCreated, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        };
        // c1 subscribes from the start too — proving the SAME append-time fan-out that serves
        // the mid-turn joiner also keeps serving the ORIGINAL subscriber with no duplication.
        c1.send(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        c1.read_until(|m| {
            matches!(m, ServerMessage::Response(r) if matches!(&r.outcome, Outcome::Result(Response::Subscribed { .. })))
        });

        hold_step0.open();
        c1.send(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("run date")],
                effort: None,
                skills: vec![],
            },
        );
        enter_step0.wait_open();

        let mut c2 = spawn_client(
            scope,
            &inbound_tx,
            &pending,
            ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1),
        );
        c2.initialize_and_read(1);
        c1.read_until(|m| {
            matches!(m, ServerMessage::Notification(n) if matches!(n.notification, Notification::ApprovalRequest { .. }))
        });
        // Subscribes from Seq(2) — mid-log, not from 0 — the closed `[from_seq, snapshot)`
        // range must never include anything below it even here.
        c2.send(
            2,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(2),
            },
        );
        let approval = c2.read_until(|m| {
            matches!(m, ServerMessage::Notification(n) if matches!(n.notification, Notification::ApprovalRequest { .. }))
        });
        let approval_id = approval
            .iter()
            .find_map(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::ApprovalRequest { approval, .. } => Some(*approval),
                    _ => None,
                },
                _ => None,
            })
            .unwrap();

        c1.send(
            5,
            Request::ApprovalResponse {
                approval: approval_id,
                decision: ApprovalDecision::AllowOnce,
            },
        );
        let mut c2_all = approval;
        c2_all.extend(c2.read_until(|m| {
            matches!(m, ServerMessage::Notification(n) if matches!(&n.notification, Notification::Event{event,..} if event.kind() == "turn_ended"))
        }));

        let seqs = event_seqs(&c2_all);
        assert!(
            seqs.iter().all(|s| s.0 >= 2),
            "nothing below from_seq=2: {seqs:?}"
        );
        let mut sorted = seqs.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), seqs.len(), "no duplicate Seq: {seqs:?}");
        let mut prev: Option<u64> = None;
        for seq in &seqs {
            if let Some(p) = prev {
                assert_eq!(seq.0, p + 1, "no gap: {seqs:?}");
            }
            prev = Some(seq.0);
        }
        assert_eq!(seqs.first(), Some(&Seq(2)));

        c1.read_until(
            |m| matches!(m, ServerMessage::Response(r) if r.id == Some(RequestId::Number(4))),
        );
        c1.hang_up();
        c2.hang_up();
        dispatch
            .join()
            .expect("dispatch_loop must not panic")
            .expect("dispatch_loop must return Ok once every connection disconnects");
    });
    let _ = std::fs::remove_file(&path);
}

// ---------------------------------------------------------------------------------------
// Task 18 (protocol-amendments-gui-plan.md, spec §3.4, Ruling C5): `session/delete` does not
// unsubscribe. A hidden session keeps streaming to anyone watching it — hiding is a property
// of one listing, not of the session's liveness.
// ---------------------------------------------------------------------------------------

/// `c1` subscribes to a session; `c2` hides it (`session/delete`). `c1` must still receive the
/// `SessionHidden` event as an ordinary `stream/event` notification — the same fan-out any
/// other append gets — proving that hiding does not touch the subscription at all.
#[test]
fn a_hidden_session_keeps_streaming_to_a_subscribed_connection() {
    let path = unique_temp_path("hidden-keeps-streaming");
    let mut server = no_turn_server(&path);
    let pending = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let inbound_tx = server.inbound_sender();
        let mut c1 = spawn_client(scope, &inbound_tx, &pending, ConnectionId::FIRST_REMOTE);
        let mut c2 = spawn_client(
            scope,
            &inbound_tx,
            &pending,
            ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1),
        );
        let pending_ref = &pending;
        let dispatch = scope.spawn(move || dispatch_loop(&mut server, pending_ref));

        c1.initialize_and_read(1);
        c2.initialize_and_read(1);

        c1.send(
            2,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        );
        let session = match c1.read_frame() {
            Some(ServerMessage::Response(r)) => match r.outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id,
                other => panic!("expected SessionCreated, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        };

        // c1 subscribes and drains the response plus the replay of the two events
        // `session/create` already minted (`SessionStarted`, `Preamble`) — the same
        // response-then-replay barrier `a_reconnect_from_the_last_rendered_seq_replays_
        // nothing_already_seen` documents.
        c1.send(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        c1.send(
            10,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 100,
                kinds: None,
            },
        );
        let sub = c1.read_until(
            |m| matches!(m, ServerMessage::Response(r) if r.id == Some(RequestId::Number(10))),
        );
        assert!(
            matches!(&sub[0], ServerMessage::Response(_)),
            "Subscribed must be first"
        );

        // c2 hides the session c1 is watching.
        c2.send(
            4,
            Request::DeleteSession {
                session: session.clone(),
            },
        );
        let deleted = c2.read_until(
            |m| matches!(m, ServerMessage::Response(r) if r.id == Some(RequestId::Number(4))),
        );
        match &deleted.last().expect("at least one frame").clone() {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::SessionDeleted { .. }) => {}
                other => panic!("expected SessionDeleted, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        }

        // c1 — still subscribed, never told to stop — must have received the SessionHidden
        // event as an ordinary `stream/event`, the same fan-out path any other append uses.
        //
        // Finding 8 (review): a `read_until` predicate match here would HANG rather than fail
        // if this property ever regressed — nothing else would ever arrive on c1's pipe to
        // unblock it. Bound it structurally using the harness's own deterministic ordering
        // instead: `dispatch_loop` processes one `Inbound` at a time (`transport.rs`'s
        // `dispatch_loop`), so `server.handle_inbound` for c2's `DeleteSession` frame — the
        // response AND every notification it produced, c1's `SessionHidden` push included —
        // ran and wrote to every destination pipe BEFORE the next inbound message is even
        // looked at. Reading c2's own `SessionDeleted` response above (`deleted`) already
        // proves that whole step completed, so whatever c1 was going to receive from this
        // delete is already sitting in its pipe, written, when we get here. Closing c1's own
        // write half now drives its connection to disconnect and the server to close its
        // write half in turn — turning "nothing else arrives" into an EOF `read_to_eof` can
        // observe, rather than a `read_until` blocking forever on a frame that never comes.
        c1.hang_up();
        let after_delete = c1.read_to_eof();
        assert!(
            after_delete.iter().any(|m| matches!(m, ServerMessage::Notification(n) if matches!(&n.notification, Notification::Event { event, .. } if event.kind() == "session_hidden"))),
            "the subscribed connection must have received SessionHidden before EOF: {after_delete:?}"
        );

        c2.hang_up();
        dispatch
            .join()
            .expect("dispatch_loop must not panic")
            .expect("dispatch_loop must return Ok once every connection disconnects");
    });
    let _ = std::fs::remove_file(&path);
}
