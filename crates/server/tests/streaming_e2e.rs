//! The §6.4 split, end to end over real pipes (docs/plans/server-split-plan.md Task 11): one
//! live client driving the full lifecycle — subscribe → `turn/submit` streaming mid-turn →
//! a steer during the approval wait → the `bash date` approval round trip (spec §6.4.6's
//! worked example) → an interrupted second turn → deferred drain → clean EOF — asserting the
//! complete §6.4.6 frame ordering and the §6.2 response-last invariant on the wire.
//!
//! This is the server-side half of the streaming inversion tui-crate.md §10 predicted ("the
//! transcript streams; today it arrives in bursts, afterwards it arrives live"): every turn
//! event below is proven to reach the client BEFORE the turn's own response, over the exact
//! pipe topology `cli`'s `run_repl`/`run_tui` build.
//!
//! Real `std::io::pipe()` pairs, no OS processes (Global Constraint 4's boundary): the
//! "client" is this test thread speaking NDJSON over the pipe, exactly like
//! `crates/cli/tests/end_to_end.rs`.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Policy, PrefixWitness, Provider,
    ProviderError, ProviderEvent, ProviderStream, RequestParams, SessionConfig, ShapedRequest,
    ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ApprovalDecision, ContentBlock, Delta, DrainMode, EventBody, JournalEvent, Seq, SessionId,
    SteerChannel, StepId, StopReason, SurfaceEvent, ToolCallId, ToolCallRef, ToolOutcome,
    TurnEndReason, validate,
};
use hephaestus_protocol::{
    ApprovalId, Capabilities, ClientMessage, JsonRpcVersion, Notification, Outcome,
    PROTOCOL_VERSION, Request, RequestId, Response, ServerMessage,
};
use hephaestus_server::{
    AgentIngredients, CoreSystemClock, Server, SessionStore, SystemClock, serve,
};

/// One step's scripted provider events — what the fake provider yields for a single model
/// request (the `Err` arm scripts a transport failure).
type StepScript = Vec<Result<ProviderEvent, ProviderError>>;

/// One turn's script: its steps, in order.
type TurnScript = Vec<StepScript>;

// ---------------------------------------------------------------------------------------
// Harness: a real server on real pipes at a temp-file db (the `cli::run_repl` topology)
// ---------------------------------------------------------------------------------------

/// A fresh, collision-free temp-file db path (no `tempfile` dependency — the same
/// pid/clock/counter scheme as `crates/cli/tests/end_to_end.rs`).
fn unique_temp_path(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "heph-e2e-{tag}-{}-{nanos}-{count}.db",
        std::process::id()
    ))
}

/// A per-turn scripted provider: each `stream()` call pops the next step's event script.
struct ScriptedProvider {
    steps: Mutex<VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-e2e"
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
                provider: "scripted-e2e".to_string(),
                model: "scripted-e2e".to_string(),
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

/// `AgentIngredients` handing each `turn/submit` the next per-turn script off a shared queue,
/// with the served path's REAL policy (`AllowlistPolicy::v1` — `date` is off the allowlist,
/// so the `bash date` step `Ask`s), real catalog, and the ingredients-built `DenyingApprover`
/// (which `dispatch_submit_turn` substitutes with `ChannelApprover` on this controls-bearing
/// server — spec §6.4.5a; Global Constraint 1's fail-safe default stands underneath).
struct QueueIngredients {
    turns: Arc<Mutex<VecDeque<TurnScript>>>,
}

impl AgentIngredients for QueueIngredients {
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
            .expect("QueueIngredients exhausted: more turns submitted than scripted");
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
                    model: "scripted-e2e".to_string(),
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

    /// ctx-window-plan.md Task 2 forced this override: the trait's default `context_window`
    /// reuses `build`, whose `pop_front` above DRAINS this fixture's scripted queue — safe once
    /// per real `turn/submit`, but every `session/create`/`session/resume`/`session/list` now
    /// also asks for this session's window before the first real turn runs, which would
    /// silently consume a scripted entry early. This fixture never configures a window, so the
    /// static `None` `build` would return anyway.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

/// One turn's script: step 0 streams a delta, then a non-allowlisted `bash date` call
/// (spec §6.4.6's worked example); step 1, if reached, closes with `EndTurn`.
fn date_turn_script(call_id: &str) -> Vec<Vec<Result<ProviderEvent, ProviderError>>> {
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
    vec![
        vec![
            Ok(ProviderEvent::Delta {
                block: 0,
                delta: Delta::Text {
                    text: "running date".to_string(),
                },
            }),
            Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::text("running date"),
            }),
            Ok(ProviderEvent::ToolCallParsed {
                block: 1,
                call: ToolCallRef {
                    id: ToolCallId::new(call_id),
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
        ],
        vec![
            Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::text("done"),
            }),
            Ok(ProviderEvent::Finished {
                stop_reason: StopReason::EndTurn,
                usage,
                cache,
            }),
        ],
    ]
}

struct Harness {
    reader: BufReader<std::io::PipeReader>,
    writer: Option<std::io::PipeWriter>,
    server_thread: std::thread::JoinHandle<Result<(), hephaestus_server::ServeError>>,
}

fn start_server(db_path: &Path, turns: Vec<TurnScript>) -> Harness {
    let store = SessionStore::open(db_path, Box::new(SystemClock)).expect("open temp store");
    let (a_read, a_write) = std::io::pipe().expect("pipe A (client -> server)");
    let (b_read, b_write) = std::io::pipe().expect("pipe B (server -> client)");
    let queue = Arc::new(Mutex::new(turns.into_iter().collect::<VecDeque<_>>()));

    let server_thread = std::thread::spawn(move || {
        // The production construction (server-split-plan Task 9, spec §6.4.6): controls-bearing,
        // exactly what `cli::server_for` builds for `serve`/`repl`/`tui`.
        let mut server = Server::with_ingredients(
            store,
            Box::new(QueueIngredients { turns: queue }),
            Box::new(CoreSystemClock),
        );
        serve(&mut server, BufReader::new(a_read), b_write)
    });

    Harness {
        reader: BufReader::new(b_read),
        writer: Some(a_write),
        server_thread,
    }
}

// ---------------------------------------------------------------------------------------
// Client-side helpers: NDJSON in, labeled frames out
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
        return None; // EOF: the server closed its write end.
    }
    Some(serde_json::from_str(line.trim()).unwrap_or_else(|e| panic!("bad frame {line:?}: {e}")))
}

/// Reads frames into `seen` until `stop` matches one (that frame included). Panics on EOF —
/// the connection must outlive every read this suite performs before its deliberate close.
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

/// The concise order-assertion vocabulary, mirroring dispatch's own `frame_labels`.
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
            // A real arm, not `_ =>` (Global Constraint 2). Twin of the site in
            // `dispatch.rs`'s `frame_labels`; neither is in the plan's Task 1 table.
            Notification::ApprovalResolved { approval, .. } => {
                format!("notif:approval_resolved:{}", approval.0)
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

/// Runs the shared setup round: initialize (asserting the Task 9 advertisement), create at a
/// real cwd, subscribe. Returns the session id.
fn handshake_create_subscribe(harness: &mut Harness) -> SessionId {
    send(
        harness,
        1,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "e2e-suite/0".to_string(),
        },
    );
    let init = read_frame(harness).expect("initialized");
    match &init {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Result(Response::Initialized { capabilities, .. }) => {
                // Task 9/10 (spec §6.4.6): the production construction advertises the full
                // controls split — Steering AND Approvals served. Compaction is served too
                // as of compaction-plan.md Task 9 (compaction.md §6.3).
                assert_eq!(capabilities, &Capabilities::v1_with_controls());
            }
            other => panic!("expected Initialized, got {other:?}"),
        },
        other => panic!("expected a response, got {other:?}"),
    }

    send(
        harness,
        2,
        Request::CreateSession {
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            model: "scripted-e2e".to_string(),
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

    // Subscribe from 0: the response comes FIRST (spec §6.2's response-before-historical
    // exception), then the historical replay (the preamble) as stream events.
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

    // Drain the historical replay so the turn windows below start clean: everything on the
    // log so far (the preamble at seq 0, at least) arrives as stream events. `next_seq` from
    // the summary is not read back here; instead read exactly the replay the subscribe
    // promised by watching for the preamble.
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

// ---------------------------------------------------------------------------------------
// (1) The full lifecycle
// ---------------------------------------------------------------------------------------

/// Task 11's closing sweep, the happy path: the §6.4.6 worked `bash date` frame sequence,
/// verbatim, over real pipes — plus a steer buffered through the approval wait, a second
/// turn interrupted mid-wait (`ApprovalId` strictly increasing across turns), a deferred
/// non-control frame drained after the turn, and a clean EOF shutdown.
#[test]
fn full_lifecycle_streams_controls_and_closes_cleanly() {
    let db_path = unique_temp_path("lifecycle");
    let mut harness = start_server(
        &db_path,
        vec![date_turn_script("date1"), date_turn_script("date2")],
    );
    let session = handshake_create_subscribe(&mut harness);

    // ---- Turn 1: submit; events stream MID-turn up to the approval ask. ----
    send(
        &mut harness,
        4,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("run date")],
            skills: vec![],
        },
    );
    let mut pre = Vec::new();
    read_until(&mut harness, &mut pre, |m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::ApprovalRequest { .. })
        )
    });
    let pre_labels: Vec<String> = pre.iter().map(label).collect();
    // The §6.4.6 mid-turn prefix, in order — and NO response yet: dispatch is provably still
    // blocked inside the turn (in `ChannelApprover`'s wait) while all of this reached us.
    let prelude = [
        "event:turn_started",
        "event:step_started",
        "event:user_message", // the prelude echo — §6.4's "fix for failure 2"
        "event:stream_delta", // live deltas — "fix for failure 1"
        "event:assistant_message",
        "event:tool_call_dispatched",
        "event:approval_requested",
        "notif:approval_request:0",
    ];
    let mut last = 0;
    for (i, needle) in prelude.iter().enumerate() {
        let at = position(&pre_labels, needle);
        if i > 0 {
            assert!(at > last, "{needle} out of order: {pre_labels:?}");
        }
        last = at;
    }
    assert!(
        !pre_labels.iter().any(|l| l.starts_with("resp:")),
        "no response may precede the turn's own frames (§6.2): {pre_labels:?}"
    );

    // ---- Mid-wait: a steer (buffered until the next boundary) and the allow_once. ----
    send(
        &mut harness,
        5,
        Request::Steer {
            session: session.clone(),
            channel: SteerChannel::Steer,
            drain: DrainMode::OneAtATime,
            content: vec![ContentBlock::text("steer during the wait")],
        },
    );
    send(
        &mut harness,
        6,
        Request::ApprovalResponse {
            approval: ApprovalId(0),
            decision: ApprovalDecision::AllowOnce,
        },
    );
    let mut post = Vec::new();
    read_until(&mut harness, &mut post, |m| {
        matches!(
            m,
            ServerMessage::Response(r) if r.id == Some(RequestId::Number(4))
        )
    });
    let post_labels: Vec<String> = post.iter().map(label).collect();
    let recorded = position(&post_labels, "resp:approval_recorded:6");
    let decided = position(&post_labels, "event:approval_decided");
    let result = position(&post_labels, "event:tool_result");
    let enqueued = position(&post_labels, "event:steering_enqueued");
    let steered = position(&post_labels, "resp:steered:5");
    let steer_echo = position(&post_labels, "event:user_message");
    let ended = position(&post_labels, "event:turn_ended");
    let submitted = position(&post_labels, "resp:turn_submitted:4");
    assert!(
        recorded < decided,
        "ack before the decision event: {post_labels:?}"
    );
    assert!(
        decided < result,
        "decision before execution: {post_labels:?}"
    );
    assert!(
        result < enqueued,
        "the mid-wait steer waits for the boundary: {post_labels:?}"
    );
    assert!(
        enqueued < steered,
        "durability precedes the steer ack (§6.4.5b): {post_labels:?}"
    );
    assert!(
        steered < steer_echo,
        "then it drains and streams: {post_labels:?}"
    );
    assert!(steer_echo < ended, "{post_labels:?}");
    assert!(
        ended < submitted,
        "§6.2: the response is LAST: {post_labels:?}"
    );

    // The tool actually ran: a real, non-synthetic result with output.
    let ran = post.iter().any(|m| match m {
        ServerMessage::Notification(n) => match &n.notification {
            Notification::Event { event, .. } => matches!(
                &event.body,
                EventBody::Surface(SurfaceEvent::ToolResult(r))
                    if matches!(&r.outcome, ToolOutcome::Ok { content } if !content.is_empty())
            ),
            _ => false,
        },
        _ => false,
    });
    assert!(
        ran,
        "`date` must actually execute after allow_once: {post_labels:?}"
    );

    // ---- Turn 2: interrupted during its approval wait; ApprovalId strictly increases. ----
    send(
        &mut harness,
        7,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("run date again")],
            skills: vec![],
        },
    );
    let mut pre2 = Vec::new();
    read_until(&mut harness, &mut pre2, |m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::ApprovalRequest { .. })
        )
    });
    let approval2 = pre2
        .iter()
        .find_map(|m| match m {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::ApprovalRequest { approval, .. } => Some(*approval),
                _ => None,
            },
            _ => None,
        })
        .expect("turn 2 asked");
    assert_eq!(
        approval2,
        ApprovalId(1),
        "ApprovalIds are minted strictly increasing per connection (§6.4.5a)"
    );

    // Interrupt the wait, then a non-control frame that must drain AFTER the turn.
    send(
        &mut harness,
        8,
        Request::Interrupt {
            session: session.clone(),
        },
    );
    send(
        &mut harness,
        9,
        Request::ListSessions {
            limit: 10,
            cwd: None,
            hidden: hephaestus_protocol::HiddenFilter::Exclude,
        },
    );
    let mut post2 = Vec::new();
    read_until(&mut harness, &mut post2, |m| {
        matches!(
            m,
            ServerMessage::Response(r) if r.id == Some(RequestId::Number(9))
        )
    });
    let post2_labels: Vec<String> = post2.iter().map(label).collect();
    let acked = position(&post2_labels, "resp:interrupted:8");
    let decided2 = position(&post2_labels, "event:approval_decided");
    let ended2 = position(&post2_labels, "event:turn_ended");
    let submitted2 = position(&post2_labels, "resp:turn_submitted:7");
    let listed = position(&post2_labels, "resp:sessions:9");
    assert!(
        acked < decided2,
        "acked from inside the wait: {post2_labels:?}"
    );
    assert!(decided2 < ended2, "{post2_labels:?}");
    assert!(ended2 < submitted2, "§6.2: response last: {post2_labels:?}");
    assert!(
        submitted2 < listed,
        "the non-control frame drains after the turn (§6.4.4): {post2_labels:?}"
    );
    let reason2 = post2.iter().find_map(|m| match m {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Result(Response::TurnSubmitted { reason, .. }) => Some(*reason),
            _ => None,
        },
        _ => None,
    });
    assert_eq!(reason2, Some(TurnEndReason::Aborted));

    // ---- Clean EOF: closing the client's write half ends `serve` with Ok. ----
    drop(harness.writer.take());
    assert!(
        read_frame(&mut harness).is_none(),
        "nothing may follow the deferred drain"
    );
    let joined = harness
        .server_thread
        .join()
        .expect("server thread must not panic");
    assert!(
        joined.is_ok(),
        "serve must return Ok on clean EOF: {joined:?}"
    );

    // ---- Durable half: the log validates; the steer landed in step (0,1)'s prelude. ----
    let mut store = SessionStore::open(&db_path, Box::new(SystemClock)).expect("reopen");
    let (_next, repaired) = store.resume(&session).expect("resume");
    assert!(
        repaired.is_empty(),
        "a clean close needs no repairs: {repaired:?}"
    );
    let log = store.log(&session).expect("loaded");
    assert_eq!(validate(log), Ok(()));
    let reasons: Vec<TurnEndReason> = log
        .events()
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
            _ => None,
        })
        .collect();
    // Global Constraint 9: the live interrupt aborted — never `Interrupted`, which is
    // crash-recovery-only evidence.
    assert_eq!(
        reasons,
        vec![TurnEndReason::Completed, TurnEndReason::Aborted]
    );
    let steer_step = log
        .events()
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::UserMessage(um))
                if um.origin == hephaestus_events::UserOrigin::Steer =>
            {
                Some(um.step)
            }
            _ => None,
        })
        .expect("the steer drained durably");
    assert_eq!(steer_step, StepId::new(0, 1));

    let _ = std::fs::remove_file(&db_path);
}

// ---------------------------------------------------------------------------------------
// (2) Disconnect mid-turn, promoted to the e2e level (Task 11)
// ---------------------------------------------------------------------------------------

/// The §6.4.3 disconnect row over the real topology: the client vanishes (write half
/// dropped) while the turn is blocked in the approval wait. The wait returns `Cancelled`
/// (fail-safe deny — the tool never ran), the turn aborts at the boundary and closes
/// durably, `serve` returns `Ok`, and a fresh store resumes with ZERO crash-window repairs.
#[test]
fn disconnect_during_approval_wait_closes_the_turn_durably() {
    let db_path = unique_temp_path("disconnect");
    let mut harness = start_server(&db_path, vec![date_turn_script("date1")]);
    let session = handshake_create_subscribe(&mut harness);

    send(
        &mut harness,
        4,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("run date")],
            skills: vec![],
        },
    );
    let mut pre = Vec::new();
    read_until(&mut harness, &mut pre, |m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::ApprovalRequest { .. })
        )
    });

    // The client hangs up mid-wait. Keep our read half open (a half-closed client may still
    // be reading — spec §6.4.3's EOF-drain ruling) and read to EOF.
    drop(harness.writer.take());
    let mut tail = Vec::new();
    while let Some(frame) = read_frame(&mut harness) {
        tail.push(frame);
    }
    let joined = harness
        .server_thread
        .join()
        .expect("server thread must not panic");
    assert!(joined.is_ok(), "serve returns Ok on reader EOF: {joined:?}");

    // The turn still closed on the wire before the shutdown drained…
    let tail_labels: Vec<String> = tail.iter().map(label).collect();
    let ended = position(&tail_labels, "event:turn_ended");
    let submitted = position(&tail_labels, "resp:turn_submitted:4");
    assert!(
        ended < submitted,
        "§6.2 holds even while disconnecting: {tail_labels:?}"
    );

    // …and durably: no repairs, `Aborted` close, a synthetic (never-ran) result, valid log.
    let mut store = SessionStore::open(&db_path, Box::new(SystemClock)).expect("reopen");
    let (_next, repaired) = store.resume(&session).expect("resume");
    assert!(repaired.is_empty(), "the log closed cleanly: {repaired:?}");
    let log = store.log(&session).expect("loaded");
    assert_eq!(validate(log), Ok(()));
    let decision = log
        .events()
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Journal(JournalEvent::ApprovalDecided { decision, .. }) => Some(*decision),
            _ => None,
        })
        .expect("the gate recorded the cancelled decision");
    assert_eq!(decision, ApprovalDecision::Cancelled);
    let outcome = log
        .events()
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => Some(r.outcome.clone()),
            _ => None,
        })
        .expect("the declared call got its paired result");
    assert!(
        matches!(
            outcome,
            ToolOutcome::Synthetic {
                reason: hephaestus_events::SyntheticReason::Aborted,
                ..
            }
        ),
        "a disconnected approval fails safe: {outcome:?}"
    );

    let _ = std::fs::remove_file(&db_path);
}
