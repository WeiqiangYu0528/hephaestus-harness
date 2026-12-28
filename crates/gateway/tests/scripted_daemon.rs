//! Blackbox integration suite for `crates/gateway/examples/scripted_daemon.rs` (web-client-
//! plan.md Task 2). Spawns the compiled example as a real child process, over a real TCP
//! socket, and drives it with a hand-rolled `tungstenite` WebSocket client — the same style
//! `crates/gateway/tests/gateway_e2e.rs` already uses for the identical reason: this suite's
//! claim is about the wire, not about `hephaestus_gateway::client::connect`.
//!
//! No `thread::sleep` anywhere in this file (Global Constraint 15 / gateway-crate.md's own
//! testing discipline): every wait is a blocking socket read bounded by [`IO_DEADLINE`], so a
//! genuine hang fails this suite loudly instead of hanging `cargo test` quietly.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tungstenite::Message;
use tungstenite::protocol::{Role, WebSocket};

use hephaestus_events::{ApprovalDecision, ContentBlock, EventBody, JournalEvent, SurfaceEvent};
use hephaestus_protocol::{
    ClientMessage, JsonRpcVersion, Notification, Outcome, Request, RequestId, Response,
    ServerMessage,
};

// =========================================================================================
// Locating and building the example binary once per test process
// =========================================================================================

/// `cargo build --example scripted_daemon -p hephaestus-gateway` is this suite's own
/// precondition (Task 2's "Done" gate lists it separately from `cargo test --workspace`) — run
/// it here, once, so `cargo test -p hephaestus-gateway` alone is sufficient to exercise this
/// file without a human remembering a separate build step first.
fn ensure_example_is_built() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let status = Command::new(cargo)
            .args([
                "build",
                "--example",
                "scripted_daemon",
                "-p",
                "hephaestus-gateway",
            ])
            .status()
            .expect("cargo build --example scripted_daemon must run");
        assert!(
            status.success(),
            "cargo build --example scripted_daemon failed"
        );
    });
}

/// The just-built example's own path, derived from this test binary's own path — mirrors the
/// well-known `deps/<binary>` <-> `examples/<name>` sibling layout `cargo` produces under one
/// target directory, with no extra dependency (no `escargot`, no `assert_cmd`: `EXTERNAL`
/// admits neither).
fn example_binary_path() -> PathBuf {
    ensure_example_is_built();
    let mut path = std::env::current_exe().expect("current_exe");
    path.pop(); // this test binary's own file name
    if path.ends_with("deps") {
        path.pop();
    }
    path.push("examples");
    path.push("scripted_daemon");
    path
}

// =========================================================================================
// Temp-path helpers (the TUI/CLI/gateway e2e suites' own scheme — no `tempfile` dependency;
// see `crates/tui/tests/end_to_end.rs:40-76`, copied here rather than shared, since no shared
// test crate exists)
// =========================================================================================

fn unique_temp_path(label: &str, extension: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is before the Unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "hephaestus-scripted-daemon-{label}-{}-{now_ns}-{n}.{extension}",
        std::process::id()
    ))
}

fn remove_db(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

fn write_plan(json: &serde_json::Value) -> PathBuf {
    let path = unique_temp_path("plan", "json");
    std::fs::write(&path, serde_json::to_vec(json).expect("plan serializes"))
        .expect("write plan file");
    path
}

// =========================================================================================
// Daemon fixture — spawns the REAL example binary as a child process, over a real ephemeral
// TCP port, and reads back Amendment 5's listening line. `--db`/`HEPH_STATE_DIR`/the process's
// own `current_dir` are each unique per daemon (constraint 24's discipline, generalized to a
// per-process `current_dir` too): `Listener::bind` publishes its registry record keyed by
// canonicalized cwd, so two daemons sharing a cwd — e.g. two tests both inheriting this test
// binary's own working directory — would race `DaemonExists` against each other.
// =========================================================================================

enum Mode<'a> {
    Echo,
    Plan(&'a serde_json::Value),
}

struct Daemon {
    child: Child,
    addr: SocketAddr,
    secret_hex: String,
    cwd_dir: PathBuf,
    state_dir: PathBuf,
    db: PathBuf,
    plan_path: Option<PathBuf>,
    /// The child's stderr, drained on a background thread into this buffer so the pipe can
    /// never fill up and block the daemon — kept for a human debugging a failure at a
    /// breakpoint or an added `eprintln!`, not read by any assertion in this file today.
    #[allow(dead_code)]
    stderr: std::sync::Arc<Mutex<String>>,
}

impl Daemon {
    fn spawn(mode: Mode) -> Daemon {
        Daemon::spawn_with_extra_args(mode, &[])
    }

    /// [`Daemon::spawn`], plus arbitrary extra argv appended after the mode flags — Test 5
    /// (`--protocol-version`) and Test 6 (`--method-log`) each need one more flag the base
    /// fixture has no field for, and neither is common enough to earn its own parameter.
    fn spawn_with_extra_args(mode: Mode, extra_args: &[&std::ffi::OsStr]) -> Daemon {
        let cwd_dir = unique_temp_path("cwd", "dir");
        let state_dir = unique_temp_path("state", "dir");
        std::fs::create_dir_all(&cwd_dir).expect("create the daemon's cwd directory");
        let db = cwd_dir.join("hephaestus.db");

        let plan_path = match mode {
            Mode::Echo => None,
            Mode::Plan(plan) => Some(write_plan(plan)),
        };

        let mut command = Command::new(example_binary_path());
        command
            .current_dir(&cwd_dir)
            .env("HEPH_STATE_DIR", &state_dir)
            .arg("--db")
            .arg(&db)
            .arg("--listen")
            .arg("ws://127.0.0.1:0")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match mode {
            Mode::Echo => {
                command.arg("--echo");
            }
            Mode::Plan(_) => {
                command
                    .arg("--plan")
                    .arg(plan_path.as_ref().expect("set above"));
            }
        }
        command.args(extra_args);

        let mut child = command.spawn().expect("spawn scripted_daemon");

        let stderr = std::sync::Arc::new(Mutex::new(String::new()));
        let mut stderr_pipe = child.stderr.take().expect("piped stderr");
        let stderr_buf = std::sync::Arc::clone(&stderr);
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr_pipe.read_to_string(&mut text);
            *stderr_buf.lock().expect("stderr mutex poisoned") = text;
        });

        let stdout = child.stdout.take().expect("piped stdout");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .expect("read the listening line before EOF");
        assert!(
            n > 0,
            "scripted_daemon exited before printing a listening line (stderr: {:?})",
            stderr.lock().expect("stderr mutex poisoned")
        );
        let value: serde_json::Value = serde_json::from_str(line.trim())
            .unwrap_or_else(|e| panic!("listening line {line:?} did not parse as JSON: {e}"));
        let listening = value["listening"]
            .as_str()
            .expect("listening line carries a string `listening` field")
            .to_string();
        let secret_hex = value["secret"]
            .as_str()
            .expect("listening line carries a string `secret` field")
            .to_string();
        let addr: SocketAddr = listening
            .parse()
            .unwrap_or_else(|e| panic!("listening address {listening:?} did not parse: {e}"));

        Daemon {
            child,
            addr,
            secret_hex,
            cwd_dir,
            state_dir,
            db,
            plan_path,
            stderr,
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        remove_db(&self.db);
        if let Some(plan) = &self.plan_path {
            let _ = std::fs::remove_file(plan);
        }
        let _ = std::fs::remove_dir_all(&self.cwd_dir);
        let _ = std::fs::remove_dir_all(&self.state_dir);
    }
}

// =========================================================================================
// Raw HTTP / WebSocket client helpers — mirrors `crates/gateway/tests/gateway_e2e.rs`'s own
// helpers of the same names (a real WebSocket client built from `tungstenite`, per Task 2's
// own text), copied rather than shared since no shared test crate exists.
// =========================================================================================

const IO_DEADLINE: Duration = Duration::from_secs(10);

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn send_and_read_head(addr: SocketAddr, request: &str, deadline: Duration) -> (TcpStream, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).expect("connect to the daemon's accepting port");
    stream
        .set_read_timeout(Some(deadline))
        .expect("set_read_timeout");
    stream
        .write_all(request.as_bytes())
        .expect("write the upgrade request");

    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream
            .read(&mut chunk)
            .expect("read the response head before the deadline");
        assert!(n > 0, "peer closed before a complete response head arrived");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_double_crlf(&buf) {
            let head = String::from_utf8(buf[..pos].to_vec()).expect("response head is UTF-8");
            assert!(
                head.starts_with("HTTP/1.1 101"),
                "expected a 101 upgrade, got: {head}"
            );
            return (stream, buf[pos..].to_vec());
        }
    }
}

fn good_upgrade_request(addr: SocketAddr, secret_hex: &str) -> String {
    let host = format!("127.0.0.1:{}", addr.port());
    format!(
        "GET /rpc HTTP/1.1\r\n\
         Host: {host}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Protocol: hephaestus.v1, hephaestus.auth.{secret_hex}\r\n\
         Origin: http://{host}\r\n\
         \r\n"
    )
}

fn connect_ws(daemon: &Daemon) -> WebSocket<TcpStream> {
    let request = good_upgrade_request(daemon.addr, &daemon.secret_hex);
    let (stream, leftover) = send_and_read_head(daemon.addr, &request, IO_DEADLINE);
    stream
        .set_read_timeout(Some(IO_DEADLINE))
        .expect("set_read_timeout");
    WebSocket::from_partially_read(stream, leftover, Role::Client, None)
}

fn send_request(ws: &mut WebSocket<TcpStream>, id: u64, request: Request) {
    let message = ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request,
    };
    let text = serde_json::to_string(&message).expect("ClientMessage always serializes");
    ws.send(Message::text(text))
        .expect("send the request frame");
}

/// Sends `text` verbatim as a WebSocket text frame — for lines `Request` has no variant to
/// build (an unknown method, Test 6's own "refused methods still carry a method string" case),
/// where `send_request`'s typed `ClientMessage` cannot express the frame at all.
fn send_raw(ws: &mut WebSocket<TcpStream>, text: &str) {
    ws.send(Message::text(text.to_string()))
        .expect("send the raw frame");
}

fn read_one_message(ws: &mut WebSocket<TcpStream>) -> ServerMessage {
    loop {
        match ws.read().expect("read a server frame before the deadline") {
            Message::Text(text) => {
                return serde_json::from_str(text.as_str())
                    .unwrap_or_else(|e| panic!("server frame {text:?} did not decode: {e}"));
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("expected a text frame, got {other:?}"),
        }
    }
}

/// One frame read off `ws`, classified for the tests below that must read past interleaved
/// `stream/event` notifications and control-method replies while waiting for one specific id.
enum Frame {
    Response { id: RequestId, outcome: Outcome },
    Notification(Notification),
}

fn read_frame(ws: &mut WebSocket<TcpStream>) -> Frame {
    match read_one_message(ws) {
        ServerMessage::Response(r) => Frame::Response {
            id: r
                .id
                .expect("this suite never sends a request that could lose its id"),
            outcome: r.outcome,
        },
        ServerMessage::Notification(n) => Frame::Notification(n.notification),
    }
}

fn expect_result(outcome: Outcome) -> Response {
    match outcome {
        Outcome::Result(result) => result,
        Outcome::Error(e) => panic!("expected a result, got an error: {e:?}"),
    }
}

fn call(ws: &mut WebSocket<TcpStream>, id: u64, request: Request) -> Response {
    send_request(ws, id, request);
    loop {
        match read_frame(ws) {
            Frame::Response { id: got, outcome } if got == RequestId::Number(id) => {
                return expect_result(outcome);
            }
            Frame::Response { .. } | Frame::Notification(_) => continue,
        }
    }
}

// =========================================================================================
// Shared fixtures
// =========================================================================================

fn session_cwd() -> String {
    std::env::temp_dir().to_string_lossy().into_owned()
}

fn create_session_and_subscribe(ws: &mut WebSocket<TcpStream>) -> hephaestus_events::SessionId {
    let created = call(
        ws,
        1,
        Request::CreateSession {
            cwd: session_cwd(),
            model: "scripted-daemon".to_string(),
            parent: None,
            forked_from: None,
        },
    );
    let session = match created {
        Response::SessionCreated { summary } => summary.id,
        other => panic!("expected SessionCreated, got {other:?}"),
    };
    call(
        ws,
        2,
        Request::Subscribe {
            session: session.clone(),
            from_seq: hephaestus_events::Seq(0),
        },
    );
    session
}

/// A `TurnPlan` JSON literal: `bash date` (asks — `date` is not in `AllowlistPolicy::v1()`'s
/// bare-name set), then an `end_turn` step, fully scripted (`when_exhausted` defaults to
/// `panic`, so a plan that scripts too few steps fails loudly instead of hanging).
fn date_turn_plan() -> serde_json::Value {
    serde_json::json!({
        "turns": [
            {
                "steps": [
                    {
                        "tool_calls": [
                            {"id": "call-1", "name": "bash", "args": {"command": "date"}}
                        ],
                        "stop_reason": "tool_use"
                    },
                    {"blocks": ["done"], "stop_reason": "end_turn"}
                ]
            }
        ]
    })
}

/// A `TurnPlan` JSON literal that never scripts a real step: `keep_polling` improvises
/// allowlisted `bash echo` steps forever, which is what lets a `turn/interrupt` test drive the
/// turn to a close deterministically rather than racing a step count.
fn keep_polling_plan() -> serde_json::Value {
    serde_json::json!({
        "turns": [
            {"when_exhausted": {"keep_polling": {}}}
        ]
    })
}

fn empty_plan() -> serde_json::Value {
    serde_json::json!({"turns": []})
}

// =========================================================================================
// Test 1 — the listening line
// =========================================================================================

#[test]
fn the_listening_line_is_printed_once_before_accepting_and_names_the_accepting_port() {
    let daemon = Daemon::spawn(Mode::Plan(&empty_plan()));

    assert_eq!(
        daemon.secret_hex.len(),
        64,
        "secret must be 64 hex characters"
    );
    assert!(
        daemon
            .secret_hex
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "secret must be lowercase hex: {}",
        daemon.secret_hex
    );

    // The port named in the listening line is the port that accepts: a plain TCP connect (no
    // upgrade needed to prove the socket itself is live) must succeed.
    TcpStream::connect(daemon.addr).expect("the listening line's own port must accept");

    // ...and the full protocol handshake succeeds against that same port/secret.
    let mut ws = connect_ws(&daemon);
    let response = call(
        &mut ws,
        1,
        Request::Initialize {
            protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
            client: "scripted-daemon-test".to_string(),
        },
    );
    assert!(
        matches!(response, Response::Initialized { .. }),
        "expected Initialized, got {response:?}"
    );
}

// =========================================================================================
// Test 2 — construction decides the advertisement
// =========================================================================================

#[test]
fn echo_mode_advertises_v1_without_loop_and_plan_mode_advertises_v1_with_controls() {
    let echo = Daemon::spawn(Mode::Echo);
    let mut ws = connect_ws(&echo);
    let response = call(
        &mut ws,
        1,
        Request::Initialize {
            protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
            client: "scripted-daemon-test".to_string(),
        },
    );
    let capabilities = match response {
        Response::Initialized { capabilities, .. } => capabilities,
        other => panic!("expected Initialized, got {other:?}"),
    };
    assert!(
        !capabilities.serves(hephaestus_protocol::Capability::Approvals),
        "--echo must NOT serve Approvals: {capabilities:?}"
    );
    assert!(
        !capabilities.serves(hephaestus_protocol::Capability::Steering),
        "--echo must NOT serve Steering: {capabilities:?}"
    );

    let plan = Daemon::spawn(Mode::Plan(&empty_plan()));
    let mut ws = connect_ws(&plan);
    let response = call(
        &mut ws,
        1,
        Request::Initialize {
            protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
            client: "scripted-daemon-test".to_string(),
        },
    );
    let capabilities = match response {
        Response::Initialized { capabilities, .. } => capabilities,
        other => panic!("expected Initialized, got {other:?}"),
    };
    assert!(
        capabilities.serves(hephaestus_protocol::Capability::Approvals),
        "--plan must serve Approvals: {capabilities:?}"
    );
    assert!(
        capabilities.serves(hephaestus_protocol::Capability::Steering),
        "--plan must serve Steering: {capabilities:?}"
    );
}

// =========================================================================================
// Test 3 — a scripted `date` turn produces a real approval, answered, and the tool runs
// =========================================================================================

#[test]
fn a_scripted_date_turn_produces_a_real_approval_request_and_runs_after_allow_once() {
    let daemon = Daemon::spawn(Mode::Plan(&date_turn_plan()));
    let mut ws = connect_ws(&daemon);
    call(
        &mut ws,
        1,
        Request::Initialize {
            protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
            client: "scripted-daemon-test".to_string(),
        },
    );
    let session = create_session_and_subscribe(&mut ws);

    send_request(
        &mut ws,
        3,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("run date")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );

    // concurrent-turns-plan.md Task 4 (the selector flip): `turn/submit`'s own response (id 3)
    // now answers at ACCEPTANCE (concurrent-turns.md §4.3, shipped by Task 3, reachable here
    // for the first time now that a real scripted daemon's `serve` call threads) — it is the
    // FIRST relevant frame, well before the turn has even started running, let alone reached
    // an `Ask`. The old loop exited the instant it saw id 3, which is no longer a signal that
    // the turn (or its approval) is done; it is now split into three waits — the acceptance
    // response, the approval round trip, and the turn's own durable `TurnEnded`, read off the
    // subscribed event stream (`create_session_and_subscribe`'s own subscribe) rather than
    // inferred from a response that no longer carries it.
    let mut approval_id = None;
    let mut turn_submitted_seen = false;
    let mut turn_ended = false;
    let mut next_id = 4u64;
    while approval_id.is_none() || !turn_submitted_seen || !turn_ended {
        match read_frame(&mut ws) {
            Frame::Notification(Notification::ApprovalRequest { approval, .. }) => {
                approval_id = Some(approval);
                let id = next_id;
                next_id += 1;
                send_request(
                    &mut ws,
                    id,
                    Request::ApprovalResponse {
                        approval,
                        decision: ApprovalDecision::AllowOnce,
                    },
                );
            }
            Frame::Response {
                id: RequestId::Number(3),
                outcome,
            } => {
                match expect_result(outcome) {
                    // concurrent-turns-plan.md Task 6: no `reason` here any more at all
                    // (concurrent-turns.md §2.2, §8.1) — Phase A's own acceptance-time
                    // stand-in (Constraint 20) is gone with the field; the real outcome is
                    // only knowable from the stream's own `TurnEnded`, awaited below.
                    Response::TurnSubmitted { .. } => {}
                    other => panic!("expected TurnSubmitted, got {other:?}"),
                }
                turn_submitted_seen = true;
            }
            Frame::Notification(Notification::Event { event, .. })
                if event.kind() == "turn_ended" =>
            {
                turn_ended = true;
            }
            Frame::Response { .. } | Frame::Notification(_) => continue,
        }
    }
    assert!(
        approval_id.is_some(),
        "the date call must have provoked an approval/request"
    );

    // Read back the log and confirm what actually happened: a real `ApprovalDecided{AllowOnce}`
    // and a real `ToolOutcome::Ok` for the `bash date` call — not merely a response that CLAIMS
    // completion.
    let events = match call(
        &mut ws,
        next_id,
        Request::GetEvents {
            session,
            from_seq: hephaestus_events::Seq(0),
            limit: 1000,
            kinds: None,
        },
    ) {
        Response::Events { events, .. } => events,
        other => panic!("expected Events, got {other:?}"),
    };

    let decided_allow_once = events.iter().any(|event| {
        matches!(
            &event.body,
            EventBody::Journal(JournalEvent::ApprovalDecided { decision, .. })
                if *decision == ApprovalDecision::AllowOnce
        )
    });
    assert!(
        decided_allow_once,
        "expected an ApprovalDecided{{AllowOnce}} journal event in the log: {events:?}"
    );

    let tool_ran_ok = events.iter().any(|event| match &event.body {
        EventBody::Surface(SurfaceEvent::ToolResult(result)) => {
            format!("{:?}", result.outcome).contains("Ok")
        }
        _ => false,
    });
    assert!(
        tool_ran_ok,
        "expected a ToolResult event whose outcome is Ok in the log: {events:?}"
    );
}

// =========================================================================================
// Test 4 — `keep_polling` plus `turn/interrupt` ends the turn Aborted, never MaxSteps
// =========================================================================================

#[test]
fn keep_polling_plus_turn_interrupt_ends_the_turn_aborted_never_max_steps() {
    let daemon = Daemon::spawn(Mode::Plan(&keep_polling_plan()));
    let mut ws = connect_ws(&daemon);
    call(
        &mut ws,
        1,
        Request::Initialize {
            protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
            client: "scripted-daemon-test".to_string(),
        },
    );
    let session = create_session_and_subscribe(&mut ws);

    send_request(
        &mut ws,
        3,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("keep going")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    );
    send_request(&mut ws, 4, Request::Interrupt { session });

    // concurrent-turns-plan.md Task 4 (the selector flip): `turn/submit`'s own response (id 3)
    // now answers at ACCEPTANCE, before the turn has even started running — it always carries
    // Phase A's own `TurnEndReason::Completed` stand-in (Constraint 20), never the real
    // outcome, so the old loop's exit condition (id 3 arriving) and its own assertion (the
    // response names `Aborted`) are both stale. Restructured to wait for the id-3 acceptance,
    // the id-4 interrupt ack, AND the turn's own durable `TurnEnded` on the subscribed event
    // stream — the one place the real end reason is still knowable.
    let mut turn_submitted_seen = false;
    let mut interrupt_acked = false;
    let mut turn_ended_reason = None;
    while !turn_submitted_seen || !interrupt_acked || turn_ended_reason.is_none() {
        match read_frame(&mut ws) {
            Frame::Response {
                id: RequestId::Number(4),
                outcome,
            } => {
                expect_result(outcome);
                interrupt_acked = true;
            }
            Frame::Response {
                id: RequestId::Number(3),
                outcome,
            } => {
                match expect_result(outcome) {
                    Response::TurnSubmitted { .. } => {}
                    other => panic!("expected TurnSubmitted, got {other:?}"),
                }
                turn_submitted_seen = true;
            }
            Frame::Notification(Notification::Event { event, .. })
                if event.kind() == "turn_ended" =>
            {
                let EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) = &event.body else {
                    panic!(
                        "a \"turn_ended\"-kind event must carry JournalEvent::TurnEnded: {event:?}"
                    );
                };
                turn_ended_reason = Some(*reason);
            }
            Frame::Response { .. } | Frame::Notification(_) => continue,
        }
    }
    assert!(interrupt_acked, "turn/interrupt must be answered");
    let reason = turn_ended_reason.expect("loop only exits once this is Some");
    let rendered = format!("{reason:?}").to_lowercase();
    assert!(
        rendered.contains("abort"),
        "expected TurnEndReason::Aborted on the stream, got {reason:?}"
    );
    assert!(
        !rendered.contains("maxsteps") && !rendered.contains("max_steps"),
        "the interrupt must land before MAX_STEPS_PER_TURN, got {reason:?}"
    );
}

// =========================================================================================
// Test 5 — `--protocol-version N` overrides only what `initialize` reports (web-client-plan.md
// Task 2/W4a: wired through `hephaestus_server::Server::set_reported_protocol_version`)
// =========================================================================================

#[test]
fn protocol_version_override_changes_only_what_initialize_reports() {
    let plain = Daemon::spawn(Mode::Echo);
    let mut plain_ws = connect_ws(&plain);
    let plain_response = call(
        &mut plain_ws,
        1,
        Request::Initialize {
            protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
            client: "scripted-daemon-test".to_string(),
        },
    );

    let overridden = Daemon::spawn_with_extra_args(
        Mode::Echo,
        &[
            std::ffi::OsStr::new("--protocol-version"),
            std::ffi::OsStr::new("999"),
        ],
    );
    let mut overridden_ws = connect_ws(&overridden);
    // The client still claims the REAL protocol version: the override changes only what a
    // conforming handshake gets told back, never the gate a stale client is refused by.
    let overridden_response = call(
        &mut overridden_ws,
        1,
        Request::Initialize {
            protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
            client: "scripted-daemon-test".to_string(),
        },
    );

    match (plain_response, overridden_response) {
        (
            Response::Initialized {
                protocol_version: plain_pv,
                server_version: plain_sv,
                schema_version: plain_sch,
                capabilities: plain_caps,
                workspace: plain_workspace,
                build_id: plain_build_id,
                suggested_check: _,
            },
            Response::Initialized {
                protocol_version: over_pv,
                server_version: over_sv,
                schema_version: over_sch,
                capabilities: over_caps,
                workspace: over_workspace,
                build_id: over_build_id,
                suggested_check: _,
            },
        ) => {
            assert_eq!(plain_pv, hephaestus_protocol::PROTOCOL_VERSION);
            assert_eq!(
                over_pv, 999,
                "--protocol-version 999 must make initialize report 999"
            );
            assert_eq!(plain_sv, over_sv, "server_version must be unaffected");
            assert_eq!(plain_sch, over_sch, "schema_version must be unaffected");
            assert_eq!(plain_caps, over_caps, "capabilities must be unaffected");
            assert!(
                plain_workspace.is_some() && over_workspace.is_some(),
                "both daemons must still echo a workspace (each daemon's own cwd, so the \
                 VALUES legitimately differ — only presence is compared here)"
            );
            // batch G3 (maintainer ruling 2026-08-30): `--protocol-version` overrides ONLY the
            // reported protocol version -- `build_id` is unaffected, same as `server_version`
            // above. Both daemons are the same compiled binary against the same (empty, no
            // `web/dist` in this checkout) embedded asset table, so unlike `workspace` the
            // VALUES must agree too, not just presence.
            assert_eq!(plain_build_id, over_build_id, "build_id must be unaffected");
        }
        other => panic!("expected (Initialized, Initialized), got {other:?}"),
    }

    // "changes nothing else": ordinary post-handshake traffic on the overridden daemon still
    // works exactly as it does on an unmodified one.
    create_session_and_subscribe(&mut overridden_ws);
}

// =========================================================================================
// Test 6 — `--method-log PATH` records every received method exactly once, in arrival order
// (web-client-plan.md Task 2/W4a: wired through `hephaestus_gateway::Listener::set_method_log`)
// =========================================================================================

#[test]
fn method_log_records_every_received_method_exactly_once_in_arrival_order() {
    let log_path = unique_temp_path("method-log", "txt");
    let daemon = Daemon::spawn_with_extra_args(
        Mode::Echo,
        &[std::ffi::OsStr::new("--method-log"), log_path.as_os_str()],
    );
    let mut ws = connect_ws(&daemon);

    // Frame 1: a known, served method.
    call(
        &mut ws,
        1,
        Request::Initialize {
            protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
            client: "scripted-daemon-test".to_string(),
        },
    );

    // Frame 2: an UNKNOWN method — `Request` has no variant for it, so this is sent as a raw
    // frame, exactly the "refused methods still carry a method string" case the requirement
    // names. Refused with a `method_not_found` error, but the method string still reaches the
    // log: `parse_line` recovers `method` before it ever checks `Request::is_known_method`.
    send_raw(
        &mut ws,
        r#"{"jsonrpc":"2.0","id":2,"method":"totally/unknown","params":{}}"#,
    );
    loop {
        match read_frame(&mut ws) {
            Frame::Response {
                id: RequestId::Number(2),
                ..
            } => break,
            Frame::Response { .. } | Frame::Notification(_) => continue,
        }
    }

    // Frame 3: a second known, served method.
    call(
        &mut ws,
        3,
        Request::CreateSession {
            cwd: session_cwd(),
            model: "scripted-daemon".to_string(),
            parent: None,
            forked_from: None,
        },
    );

    // Every read above blocked on this connection's own response, which dispatch can only send
    // AFTER the reader thread's `parse_line` call already ran (and, with it, the method-log
    // write) for that same frame — so the file is guaranteed fully written by this point, with
    // no daemon shutdown or extra synchronization needed.
    let contents = std::fs::read_to_string(&log_path).expect("read the method-log file");
    let lines: Vec<&str> = contents.lines().collect();
    assert_eq!(
        lines,
        vec!["initialize", "totally/unknown", "session/create"],
        "expected every received method exactly once, in arrival order"
    );

    drop(ws);
    drop(daemon);
    let _ = std::fs::remove_file(&log_path);
}

// =========================================================================================
// Test 7 — teardown: the temp database is the harness's to remove, and the daemon holds no
// lock after exit
// =========================================================================================

#[test]
fn teardown_removes_the_temp_database_and_the_daemon_holds_no_lock_after_exit() {
    let mut daemon = Daemon::spawn(Mode::Echo);
    {
        let mut ws = connect_ws(&daemon);
        call(
            &mut ws,
            1,
            Request::Initialize {
                protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
                client: "scripted-daemon-test".to_string(),
            },
        );
        create_session_and_subscribe(&mut ws);
    }
    let db = daemon.db.clone();
    assert!(db.exists(), "the daemon must have created its own db file");

    // Kill the process directly — BEFORE the harness's own directory teardown runs — and prove
    // no lock survives it: the exact same path, still inside its still-existing parent
    // directory, must be freely rewritable immediately after exit, with no `SQLITE_BUSY`-shaped
    // failure. Proving this after `drop(daemon)` below would prove nothing: that also removes
    // `db`'s own parent directory, and a subsequent write would fail with `NotFound` regardless
    // of whether a lock was ever held.
    daemon.child.kill().expect("kill the daemon process");
    daemon
        .child
        .wait()
        .expect("wait for the daemon process to exit");
    std::fs::write(&db, b"")
        .expect("the path must be free to reopen immediately after the daemon exits");

    drop(daemon); // best-effort kill (already dead) + removes db + cwd + state_dir.

    assert!(
        !db.exists(),
        "the harness's own teardown must remove the temp database"
    );
    assert!(
        !db.with_extension("db-wal").exists(),
        "the harness's own teardown must remove the WAL sibling"
    );
    assert!(
        !db.with_extension("db-shm").exists(),
        "the harness's own teardown must remove the SHM sibling"
    );
}
