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

/// Routing debug fix (2026-09-20): sends `request` as `id`, retrying it (unbounded content —
/// `request` is resent byte-for-byte) whenever the response comes back the documented, transient
/// `TurnInFlight` refusal (concurrent-turns.md §4.3 — deliberately not idempotent, the client
/// decides what to do; here, retry) rather than the real acceptance. Exists for `turn/submit`
/// racing a PRIOR turn's own registry cleanup: `Server::handle_turn_finished` (reacting to the
/// turn thread's own, separately-enqueued `Inbound::TurnFinished`) can still be draining when a
/// client, having just observed that prior turn's own durable `TurnEnded` on the wire, submits
/// the next one — the two are on different threads and nothing orders them. Every OTHER frame
/// read while waiting (a prior turn's own trailing tail events, e.g. a `Metric{Latency}`
/// sample) is forwarded into `seen` rather than dropped. Panics past a 10s deadline or on
/// anything that is neither the expected response nor an ordinary notification.
fn send_retrying_turn_in_flight(
    harness: &mut Harness,
    seen: &mut Vec<ServerMessage>,
    id: u64,
    request: Request,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    send(harness, id, request.clone());
    loop {
        let frame = read_frame(harness).expect("EOF before the expected response");
        match &frame {
            ServerMessage::Response(r) if r.id == Some(RequestId::Number(id)) => {
                if let Outcome::Error(e) = &r.outcome {
                    let detail = format!("{:?}", e.data);
                    assert!(
                        detail.contains("TurnInFlight"),
                        "expected TurnInFlight or acceptance, got: {e:?}"
                    );
                    assert!(
                        !deadline
                            .saturating_duration_since(std::time::Instant::now())
                            .is_zero(),
                        "the prior turn's own registry entry never cleared within 10s"
                    );
                    send(harness, id, request.clone());
                    continue;
                }
                seen.push(frame);
                return;
            }
            _ => seen.push(frame),
        }
    }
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
            Notification::TurnProgress { .. } => "progress".to_string(),
            Notification::Event { event, .. } => format!("event:{}", event.kind()),
            Notification::ApprovalRequest { approval, .. } => {
                format!("notif:approval_request:{}", approval.0)
            }
            // A real arm, not `_ =>` (Global Constraint 2). Twin of the site in
            // `dispatch.rs`'s `frame_labels`; neither is in the plan's Task 1 table.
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
///
/// **Routing debug fix (2026-09-20), recorded rather than smoothed over.** This test's own
/// §6.2 framing ("no response may precede the turn's own frames," "the response is LAST") is
/// the PRE-concurrent-turns rule, and concurrent-turns.md §4.3 replaced it: `turn/submit` now
/// answers at ACCEPTANCE, before the turn has even started, not at completion — the exact
/// reshaping `crates/server/src/transport.rs`'s own `mid_turn_interrupt_end_to_end_over_pipes`
/// and `mid_turn_steer_end_to_end_over_pipes` already absorbed for the unit-level pipe suite.
/// Three consequences, fixed the identical way those two were: (1) `resp:turn_submitted:N`
/// now lands FIRST in `pre`/`pre2`, carrying no `reason` at all any more
/// (concurrent-turns-plan.md Task 6's reshape, concurrent-turns.md §2.2, §8.1 — Phase A's own
/// acceptance-time stand-in, Constraint 20, is gone with the field) — the REAL reason is only
/// ever knowable from the durable `TurnEnded` event, which this test already checks separately
/// against the resumed log; (2) `post`'s own stopping condition
/// (`read_until` on response id 4) no longer fires — that id already answered inside `pre` —
/// so it now stops on the durable `event:turn_ended` instead, which is what `post`'s own
/// assertions actually need; (3) the SAME is true of `post2` (id 7 already answered inside
/// `pre2`), with one further correction: `submitted2 < listed` assumed a same-thread fact
/// (`submitted2`, dispatch) preceded a DIFFERENT thread's own fact (`listed`, likewise
/// dispatch, but racing the turn thread's own boundary poll) — the identical racy comparison
/// review fix M2 (`crates/server/src/transport.rs`) already dropped for the unit-level sibling,
/// for the identical reason ("the two are not comparable in general"); replaced with the one
/// same-thread ordering that IS provable (`acked < listed`, both dispatch-thread pipe-order
/// facts) plus `acked < ended2` (the ack IS the send that routes the very message the turn
/// thread's boundary poll then drains).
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
            effort: None,
            checks: None,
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
    // Routing debug fix: `turn/submit`'s own response now answers at ACCEPTANCE
    // (concurrent-turns.md §4.3) — FIRST, before any of the turn's own frames. Carries no
    // `reason` at all any more (concurrent-turns-plan.md Task 6's reshape, concurrent-turns.md
    // §2.2, §8.1) — Phase A's own stand-in (Constraint 20) is gone with the field. The §6.4.6
    // mid-turn prefix follows it, in order.
    match &pre.first().expect("pre is non-empty") {
        ServerMessage::Response(r) => {
            assert_eq!(r.id, Some(RequestId::Number(4)), "{pre_labels:?}");
            match &r.outcome {
                Outcome::Result(Response::TurnSubmitted { .. }) => {}
                other => panic!("expected TurnSubmitted, got {other:?}"),
            }
        }
        other => panic!("expected turn/submit's own acceptance response first: {other:?}"),
    }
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
        assert!(
            at > 0,
            "{needle} must follow the acceptance response: {pre_labels:?}"
        );
        if i > 0 {
            assert!(at > last, "{needle} out of order: {pre_labels:?}");
        }
        last = at;
    }
    assert!(
        !pre_labels[1..].iter().any(|l| l.starts_with("resp:")),
        "no OTHER response may precede the turn's own frames (§6.2) — only the acceptance \
         response itself, already checked above, is allowed ahead of them: {pre_labels:?}"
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
    // Routing debug fix: `turn/submit`'s own response (id 4) already answered inside `pre`
    // (acceptance, checked above) — this can no longer be the stopping condition. `post` now
    // reads through to the durable `event:turn_ended` instead, which is what every assertion
    // below actually needs anyway.
    let mut post = Vec::new();
    read_until(&mut harness, &mut post, |m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::Event { event, .. }
                    if event.kind() == "turn_ended")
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
    //
    // Routing debug fix: turn 1's own registry entry (`Server.turns`) is cleared by
    // `Server::handle_turn_finished`, reacting to the turn thread's OWN `Inbound::TurnFinished`
    // — a SEPARATE message, sent strictly AFTER the durable `TurnEnded` append this test's own
    // `post` section just read off the wire (and, measured, ALSO after at least one more of
    // that handler's own tail events — a `Metric{Latency}` sample — that can still be in
    // flight too). Nothing orders "the client observes `TurnEnded` on the wire" against
    // "dispatch has ALSO finished draining `TurnFinished` and cleared the registry": they race
    // on two different threads (the connection's own reader, racing to enqueue this section's
    // `turn/submit`, against the just-unblocked turn thread, racing to enqueue its own
    // `TurnFinished`) — genuinely, not just under load. `turn/submit` against a session that
    // still (transiently) shows a live turn is the documented, deliberate `TurnInFlight`
    // refusal (concurrent-turns.md §4.3: "deliberately not idempotent success... the client
    // decides"), not a defect — so a real client racing this window is expected to retry,
    // exactly like `send_retrying_turn_in_flight` does below, bounded the same way every other
    // wait in this suite is. Any of turn 1's own trailing tail events that arrive interleaved
    // with the retries are forwarded into `pre2` rather than dropped — they are real, ordinary
    // frames on this connection, just not ones any assertion below happens to need.
    let mut pre2 = Vec::new();
    send_retrying_turn_in_flight(
        &mut harness,
        &mut pre2,
        7,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("run date again")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    match pre2
        .last()
        .expect("the acceptance response was just pushed")
    {
        ServerMessage::Response(r) => {
            assert_eq!(r.id, Some(RequestId::Number(7)), "{pre2:?}");
            match &r.outcome {
                // concurrent-turns-plan.md Task 6: no `reason` here any more at all
                // (concurrent-turns.md §2.2, §8.1) — the real reason is checked against the
                // durable log at the end of this test, never re-derivable from this response.
                Outcome::Result(Response::TurnSubmitted { .. }) => {}
                other => panic!("expected TurnSubmitted, got {other:?}"),
            }
        }
        other => panic!("expected turn 2's own acceptance response, got {other:?}"),
    }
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
    // Routing debug fix: `turn/submit`'s own response (id 7) already answered inside `pre2` —
    // stopping on response id 9 (`sessions`) alone is no longer enough, because that ordinary,
    // same-thread pipe-order response can arrive BEFORE the turn thread's own boundary poll
    // has drained the routed interrupt and closed the turn durably (the identical "nothing
    // orders those two" finding review fix M2 made for the unit-level sibling test). Reading
    // through to `event:turn_ended` instead guarantees everything this test asserts on below
    // — id 9's own response included — has already streamed before the EOF check just after.
    let mut post2 = Vec::new();
    read_until(&mut harness, &mut post2, |m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::Event { event, .. }
                    if event.kind() == "turn_ended")
        )
    });
    // Routing debug 2 fix (2026-09-20): two more events are STILL owed on this connection once
    // `turn_ended` is on the wire, both already named by this file's own comment on
    // `send_retrying_turn_in_flight` above ("at least one more of that handler's own tail
    // events... that can still be in flight too") — turn 1's copies are absorbed for free by
    // that helper's "forward any other frame into `seen`" catch-all; turn 2's have no such
    // catch-all before the deliberate clean-EOF check just below, so — before this fix — that
    // check observed the first of them as an unexpected extra frame ("nothing may follow the
    // deferred drain"). Both are drained explicitly here instead, in the order the SAME
    // sender's sequential sends over ONE `Inbound` channel guarantee (mpsc preserves one
    // producer's own relative send order):
    // 1. `Latency{TurnTotal}` — `core::turn.rs`'s own `run_turn` appends this immediately after
    //    `TurnEnded` (turn.rs:698-702), over the turn thread's own `StoreOp::Append` send.
    // 2. `WorkspaceSnapshotted` — appended by dispatch ITSELF, reacting to the turn thread's
    //    `Inbound::TurnFinished` (`Server::handle_turn_finished`'s `TurnOutcome::Ended` arm,
    //    `dispatch.rs`), which that same turn thread sends strictly after both of its own prior
    //    appends above.
    read_until(&mut harness, &mut post2, |m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::Event { event, .. }
                    if event.kind() == "metric")
        )
    });
    read_until(&mut harness, &mut post2, |m| {
        matches!(
            m,
            ServerMessage::Notification(n)
                if matches!(&n.notification, Notification::Event { event, .. }
                    if event.kind() == "workspace_snapshotted")
        )
    });
    let post2_labels: Vec<String> = post2.iter().map(label).collect();
    let acked = position(&post2_labels, "resp:interrupted:8");
    let decided2 = position(&post2_labels, "event:approval_decided");
    let ended2 = position(&post2_labels, "event:turn_ended");
    let listed = position(&post2_labels, "resp:sessions:9");
    assert!(
        acked < decided2,
        "acked from inside the wait: {post2_labels:?}"
    );
    assert!(decided2 < ended2, "{post2_labels:?}");
    assert!(
        acked < listed,
        "pipe order: both are dispatch-thread, same-connection facts, unaffected by the turn \
         thread's own separate scheduling: {post2_labels:?}"
    );
    assert!(
        acked < ended2,
        "the ack IS the send that routes the very message the turn thread's boundary poll \
         then drains: {post2_labels:?}"
    );
    // `listed` (id 9's response) vs `ended2` (the durable close) is deliberately NOT
    // asserted either way — a same-thread pipe-order fact and a DIFFERENT thread's own
    // scheduling are not comparable in general (review fix M2's own finding, dropped for the
    // identical reason in `transport.rs`'s sibling test). The real end reason
    // (`TurnEndReason::Aborted`) is checked against the durable log below, never re-derived
    // from this response — turn 2's own `turn/submit` response, already checked in `pre2`,
    // carries only Phase A's acceptance-time stand-in.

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
/// (fail-safe deny — the tool never ran); `serve` returns `Ok`, and a fresh store resumes
/// with ZERO crash-window repairs.
///
/// **Routing debug fix (2026-09-20), recorded rather than smoothed over.** This test's own
/// name and its pre-fix doc ("the turn aborts at the boundary and closes durably") pinned the
/// PRE-concurrent-turns rule: a disconnect used to be the thing that ended a running turn.
/// concurrent-turns.md §4.2.1 repealed that rule on purpose (a background/detached child must
/// be able to keep running with no connection attached at all, and "which turn should a
/// disconnect abort" has no answer once N turns can run at once) — the fail-safe deny still
/// happens (nobody is left to hear the pending `Ask`, so it is cancelled shut, exactly as
/// before), but the TURN itself now runs to ordinary completion, `TurnEndReason::Completed`,
/// never `Aborted`. Two consequences this test's pre-fix body did not account for: (1) `turn/
/// submit`'s own response now answers at ACCEPTANCE (concurrent-turns.md §4.3), so it lands in
/// `pre`, not `tail` — the old `ended < submitted` ordering check compared two positions that
/// no longer coexist in the same slice; (2) `Server::handle_inbound`'s `Inbound::Disconnected`
/// arm tears down `local_writer` EAGERLY the instant the disconnect is processed
/// (`crates/server/src/dispatch.rs`, review fix H1) — every event the turn appends AFTER that
/// point, `TurnEnded` included, is a documented no-op for THIS connection
/// (`fan_out_events`'s own doc: "nothing further to evict here") — correct production behavior
/// for a genuinely gone client, but it means `tail` can no longer prove anything about how the
/// turn ends. Fixed the same way `crates/server/src/transport.rs`'s own H1/H2 regression tests
/// were: `tail` is asserted empty (the honest wire-level fact), and the turn's own outcome is
/// read off the durable log instead, where `TurnEndReason::Completed` is now asserted
/// explicitly — the claim this test exists to pin and the one thing its pre-fix body never
/// actually checked.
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
            effort: None,
            checks: None,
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

    // `turn/submit`'s own response already answered at ACCEPTANCE, inside `pre`, well before
    // this disconnect — and `local_writer` is torn down the instant the disconnect is
    // processed (this test's own doc, above), so nothing the turn appends AFTER that point —
    // durably or otherwise — ever reaches this connection's stream again. `tail` being empty
    // IS the honest wire-level fact, not a gap: the turn's own outcome is checked against the
    // durable log below instead.
    assert!(
        tail.is_empty(),
        "a disconnected connection's writer is torn down eagerly (H1) — nothing streams to \
         it after that point: {:?}",
        tail.iter().map(label).collect::<Vec<_>>()
    );

    // …and durably: no repairs, a synthetic (never-ran) result, valid log, and — the claim
    // this test exists to pin (concurrent-turns.md §4.2.1) — the TURN itself closes
    // `Completed`, never `Aborted`: the disconnect fails the pending approval closed, but it
    // does not touch the turn's own control loop at all (`RoutedControl::ApprovalDecision`
    // converges on the SAME match arm a real client decision would, `ThreadedApprover::
    // request`'s own doc — never the `Interrupt` arm that would re-latch for the boundary
    // poll).
    let mut store = SessionStore::open(&db_path, Box::new(SystemClock)).expect("reopen");
    let (_next, repaired) = store.resume(&session).expect("resume");
    assert!(repaired.is_empty(), "the log closed cleanly: {repaired:?}");
    let log = store.log(&session).expect("loaded");
    assert_eq!(validate(log), Ok(()));
    let turn_ended_reason = log
        .events()
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
            _ => None,
        })
        .expect("the turn closed durably");
    assert_eq!(
        turn_ended_reason,
        TurnEndReason::Completed,
        "a disconnect ends no turn (concurrent-turns.md §4.2.1) — only the pending approval \
         it left behind fails closed"
    );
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
