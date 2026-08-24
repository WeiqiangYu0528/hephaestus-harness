//! Layer 2: a real `TcpListener` on `127.0.0.1:0`, a real `Server` over a temp-file database
//! with `EchoIngredients`, and a real WebSocket client built from `tungstenite` (spec
//! `docs/design/gateway-crate.md` §13.2; plan `docs/plans/gateway-crate-plan.md` Task 16).
//!
//! Everything in `crates/gateway/src/*.rs`'s own `#[cfg(test)] mod tests` is whitebox: it can
//! see `HandshakeContext`, the `busy` flag, `registry_removed`, and drives most of its own
//! scenarios (including several real-socket ones) from *inside* the crate. This file is the
//! blackbox counterpart spec §13's two-layer testing philosophy asks for: everything below goes
//! through `hephaestus_gateway`'s **public** surface only — the same surface `cli` and `tui`
//! (and, eventually, a browser) actually get. Where a scenario already exists inline (busy
//! refusal, idle shutdown, the registry lifecycle), re-proving it here is deliberate, not
//! redundant: the inline suite proves the mechanism; this suite proves the mechanism survives
//! being driven only through the crate's own public API, over a real socket, with no shortcut
//! back into crate-internal state.
//!
//! The temp-path and cleanup helpers are the ones `crates/tui/tests/end_to_end.rs:62-85`
//! already uses — copied, not shared, for the reason stated there (no shared test crate
//! exists). Constraint 15 governs every wait in this file: no `thread::sleep`, ever; every wait
//! is a blocking read/recv with an explicit deadline, so a hang fails loudly with a message
//! instead of hanging quietly.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tungstenite::Message;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::{Role, WebSocket};

use hephaestus_events::{
    EventBody, JournalEvent, SCHEMA_VERSION, Seq, SessionId, Timestamp, TurnId, TurnTrigger,
};
use hephaestus_gateway::auth::Secret;
use hephaestus_gateway::registry::{self, DaemonRecord, Discovery};
use hephaestus_gateway::{GatewayConfig, GatewayError, Listener};
use hephaestus_protocol::{
    Capabilities, ClientMessage, EventDraft, JsonRpcResponse, JsonRpcVersion, Notification,
    Outcome, PROTOCOL_VERSION, Request, RequestId, Response, ServerMessage,
};
use hephaestus_server::{
    CoreSystemClock, EchoIngredients, Server, SessionStore, SystemClock, serve,
};

// =========================================================================================
// Temp-path and cleanup helpers (copied from `crates/tui/tests/end_to_end.rs:62-85`, not
// shared — no shared test crate exists).
// =========================================================================================

/// A fresh, collision-free temp-file path — no `tempfile` dependency. Uniqueness comes from
/// the process id, the wall clock, and a per-process atomic counter (the tui/cli e2e scheme,
/// itself mirroring `hephaestus_server::store`'s own session-id minting).
fn unique_temp_path(label: &str, extension: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is before the Unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "hephaestus-gateway-e2e-{label}-{}-{now_ns}-{n}.{extension}",
        std::process::id()
    ))
}

/// Best-effort cleanup of a temp-file database and SQLite's WAL/SHM siblings. Failures are
/// ignored: a leftover temp file is not a test failure, and a prior failed assertion must not
/// be masked by a cleanup error.
fn remove_db(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

// =========================================================================================
// Daemon fixture: bind + run a real `Listener` over a real `Server`, in the background —
// reimplementing the shape `crates/gateway/src/lib.rs`'s own `spawn_daemon_with_listener` and
// `crates/cli/tests/end_to_end.rs`'s `DaemonGuard` use, through this crate's public API only.
// This suite never spawns a `hephaestus` subprocess (everything below drives `Listener`/
// `Server` as ordinary Rust values in-process), so there is no child process for a
// `DaemonGuard` to kill — `RunningDaemon`'s own `Drop` plays that role for the one thing this
// suite genuinely leaks otherwise: the state_dir/cwd temp directories a daemon publishes into
// and writes its database under.
// =========================================================================================

/// A `Listener` bound and running in the background over a real `Server`, plus enough to talk
/// to it. The secret is recovered from the published registry record — the same channel a real
/// client uses — never from a `Listener` getter, because there isn't one (Global Constraint 6).
///
/// `Drop` removes `state_dir` and `cwd` wholesale, which also removes the database file and its
/// WAL/SHM siblings living under `cwd` — cleanup that runs whether the test that built this
/// passed, failed an assertion, or panicked, because `Drop::drop` still runs during an unwind
/// under this workspace's default `panic = "unwind"` profile. The background thread running
/// `Listener::run` itself is not joined here (most tests never make it return); that mirrors
/// `crates/gateway/src/lib.rs`'s own `spawn_daemon_with_listener`, whose doc states plainly that
/// its fixture "gives a test no way to drop a `Listener` early" — `run(&mut self, ..)`
/// (Amendment A34) makes concurrent access to one `Listener` a compile error, which is exactly
/// what makes an early, out-of-band drop unreachable from a test that also needs `run` to be
/// actively serving. Since every daemon here binds an OS-assigned ephemeral port and this
/// suite never spawns a subprocess, an abandoned accept thread costs nothing beyond the memory
/// of a blocked thread until the whole test binary process exits.
struct RunningDaemon {
    addr: SocketAddr,
    secret: Secret,
    state_dir: PathBuf,
    cwd: PathBuf,
    db: PathBuf,
    /// `Listener::run`'s own return value, sent the instant it returns. A repeatable,
    /// non-consuming way to ask "has it returned yet" — `recv_timeout` may be called any number
    /// of times, which is what a test needing to check twice (not yet, then yes) requires.
    done: mpsc::Receiver<Result<(), GatewayError>>,
}

impl Drop for RunningDaemon {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.state_dir);
        let _ = std::fs::remove_dir_all(&self.cwd);
    }
}

/// [`spawn_daemon_with`] with no config customization.
fn spawn_daemon() -> RunningDaemon {
    spawn_daemon_with(|_| {})
}

/// [`spawn_daemon_with_listener`] with no listener customization — every test that does not
/// need `set_idle_tick_for_test`/`set_idle_tick_probe_for_test` uses this.
fn spawn_daemon_with(customize_config: impl FnOnce(&mut GatewayConfig)) -> RunningDaemon {
    spawn_daemon_with_listener(customize_config, |_| {})
}

/// Binds a `Listener` (publishing its registry record), lets the caller customize both the
/// `GatewayConfig` and the bound `Listener` before it starts running, then hands `run` a real
/// `Server::with_controls` built from `EchoIngredients` — the exact construction
/// `crates/cli/src/main.rs`'s `run_serve_ws` uses via `server_for` for a real `hephaestus serve
/// --listen`, so the capability split and the reader/writer thread split under test here are
/// the ones a real daemon actually advertises and runs (not merely `Server::new`'s bare,
/// pure-`handle` shape) — on a background thread, and returns a handle to talk to it.
fn spawn_daemon_with_listener(
    customize_config: impl FnOnce(&mut GatewayConfig),
    customize_listener: impl FnOnce(&mut Listener),
) -> RunningDaemon {
    let state_dir = unique_temp_path("daemon-state", "dir");
    let cwd = unique_temp_path("daemon-cwd", "dir");
    let db = cwd.join("hephaestus.db");

    let mut config = GatewayConfig {
        bind: "127.0.0.1:0".parse().expect("valid loopback socket addr"),
        cwd: cwd.clone(),
        db: db.clone(),
        state_dir: state_dir.clone(),
        assets_dir: None,
        dev_origin: None,
        idle_shutdown: None,
    };
    customize_config(&mut config);

    let mut listener = Listener::bind(config).expect("bind must succeed for a fresh state_dir");
    customize_listener(&mut listener);
    let addr = listener.local_addr();
    let secret = read_published_secret(&state_dir, &cwd.to_string_lossy());

    std::fs::create_dir_all(&cwd).expect("create the session store's parent directory");
    let store = SessionStore::open(&db, Box::new(SystemClock))
        .expect("opening a fresh SessionStore must succeed");
    let mut server =
        Server::with_controls(store, Box::new(EchoIngredients), Box::new(CoreSystemClock));

    let (done_tx, done_rx) = mpsc::channel();
    thread::spawn(move || {
        let result = listener.run(&mut server);
        let _ = done_tx.send(result);
    });

    RunningDaemon {
        addr,
        secret,
        state_dir,
        cwd,
        db,
        done: done_rx,
    }
}

/// Reads a published record straight off disk and returns its secret, decoded — the exact,
/// only channel a real client learns it through (`Listener` exposes no secret getter, Global
/// Constraint 6).
fn read_published_secret(state_dir: &Path, cwd: &str) -> Secret {
    let path = state_dir
        .join("daemons")
        .join(format!("{}.json", registry::key_for_cwd(cwd)));
    let bytes = std::fs::read(&path).expect("published record must be readable");
    let record: DaemonRecord =
        serde_json::from_slice(&bytes).expect("published record must decode");
    Secret::from_registry_hex(&record.secret).expect("published secret must decode as hex")
}

// =========================================================================================
// Raw HTTP / WebSocket helpers over a real `TcpStream` — the "real WebSocket client built
// from `tungstenite`" the task describes, used directly (not through `client::connect`) for
// every test except test 8, whose whole point IS `client::connect`. Driving tests 1-7 through
// the same lower-level path `ws.rs`/`http.rs` themselves are tested against keeps this suite's
// claim about "the wire" from being entangled with a claim about `client.rs`.
// =========================================================================================

/// A generous, fixed I/O deadline for one socket read/write — comfortably longer than any real
/// loopback round trip, short enough that a genuine hang still fails this suite loudly rather
/// than hanging the whole `cargo test` run (Global Constraint 15).
const IO_DEADLINE: Duration = Duration::from_secs(5);

/// The byte offset immediately after `\r\n\r\n` in `buf`, if present.
fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

/// Connects to `addr`, writes `request`, and reads back the response head — up to and
/// including the blank line — within `deadline`. Returns the still-open stream, the head as
/// text, and whatever bytes the same read call also pulled in past the terminator (the start
/// of a WebSocket frame immediately following a `101`), which a caller that keeps reading must
/// not discard.
fn send_and_read_head(
    addr: SocketAddr,
    request: &str,
    deadline: Duration,
) -> (TcpStream, String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(deadline))
        .expect("set_read_timeout");
    stream.write_all(request.as_bytes()).expect("write request");

    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream
            .read(&mut chunk)
            .expect("read response head before the deadline");
        assert!(n > 0, "peer closed before a complete response head arrived");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_double_crlf(&buf) {
            let head = String::from_utf8(buf[..pos].to_vec()).expect("response head is UTF-8");
            let leftover = buf[pos..].to_vec();
            return (stream, head, leftover);
        }
    }
}

/// Connects to `addr`, writes `request`, and reads until the peer closes the connection
/// (bounded by `deadline`) — every response this crate writes for a request that does not
/// upgrade closes the socket right after (one handshake thread serves exactly one request),
/// so reading to EOF is reading the whole response.
fn send_and_read_to_close(addr: SocketAddr, request: &str, deadline: Duration) -> Vec<u8> {
    let mut stream = TcpStream::connect(addr).expect("connect");
    stream
        .set_read_timeout(Some(deadline))
        .expect("set_read_timeout");
    stream.write_all(request.as_bytes()).expect("write request");

    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return buf,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) => panic!("read the full response before the deadline: {e}"),
        }
    }
}

/// A `GET /rpc` upgrade request with every fence/auth-relevant header a caller — good or bad —
/// might want to control: `host` and `secret_hex` are always sent, `origin`/`sec_fetch_site`
/// only when `Some`. Uses RFC 6455 §1.3's own worked-example key, matching spec §12(c)'s worked
/// example and `crates/gateway/src/lib.rs`'s own `rpc_upgrade_request` test helper.
fn upgrade_request(
    host: &str,
    origin: Option<&str>,
    sec_fetch_site: Option<&str>,
    secret_hex: &str,
) -> String {
    let mut request = format!(
        "GET /rpc HTTP/1.1\r\n\
         Host: {host}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Protocol: hephaestus.v1, hephaestus.auth.{secret_hex}\r\n"
    );
    if let Some(origin) = origin {
        request.push_str(&format!("Origin: {origin}\r\n"));
    }
    if let Some(sec_fetch_site) = sec_fetch_site {
        request.push_str(&format!("Sec-Fetch-Site: {sec_fetch_site}\r\n"));
    }
    request.push_str("\r\n");
    request
}

/// [`upgrade_request`] with a `Host`/`Origin` matching `addr`'s own port and no
/// `Sec-Fetch-Site` — the "everything is fine" shape every happy-path test in this file starts
/// from.
fn good_upgrade_request(addr: SocketAddr, secret_hex: &str) -> String {
    let port = addr.port();
    upgrade_request(
        &format!("127.0.0.1:{port}"),
        Some(&format!("http://127.0.0.1:{port}")),
        None,
        secret_hex,
    )
}

/// Performs the WebSocket opening handshake as this protocol's client (`Role::Client`) against
/// `addr`, asserting the response is a real `101` — panics with the response head otherwise, so
/// a fence/auth regression in a test that expects success fails loudly and specifically rather
/// than surfacing as a confusing downstream read error.
fn connect_ws(addr: SocketAddr, request: &str) -> WebSocket<TcpStream> {
    let (stream, head, leftover) = send_and_read_head(addr, request, IO_DEADLINE);
    assert!(
        head.starts_with("HTTP/1.1 101"),
        "expected a 101 upgrade, got: {head}"
    );
    stream
        .set_read_timeout(Some(IO_DEADLINE))
        .expect("set_read_timeout");
    WebSocket::from_partially_read(stream, leftover, Role::Client, None)
}

/// Sends one JSON-RPC request with `id` over `ws`.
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

/// Reads exactly one server-pushed frame off `ws`, decoded — the framing thesis this whole
/// suite pins: one WebSocket text frame is one JSON-RPC message, with no trailing newline and
/// nothing batched. Skips `Ping`/`Pong` control frames, matching every other reader in this
/// crate's own test suites.
fn read_one_message(ws: &mut WebSocket<TcpStream>) -> ServerMessage {
    loop {
        match ws.read().expect("read a server frame before the deadline") {
            Message::Text(text) => {
                return serde_json::from_str(text.as_str()).expect("server message decodes");
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("expected a text frame, got {other:?}"),
        }
    }
}

/// [`send_request`] then [`read_one_message`], asserting the reply is a `Response` correlated
/// to `id` (not a `Notification` that happened to arrive first) — every call site in this file
/// controls its own traffic tightly enough that no unrelated notification can interleave.
fn call(ws: &mut WebSocket<TcpStream>, id: u64, request: Request) -> JsonRpcResponse {
    send_request(ws, id, request);
    match read_one_message(ws) {
        ServerMessage::Response(response) => {
            assert_eq!(
                response.id,
                Some(RequestId::Number(id)),
                "reply id must match the request"
            );
            response
        }
        ServerMessage::Notification(n) => {
            panic!("expected a response to id {id}, got a notification first: {n:?}")
        }
    }
}

/// Unwraps a successful [`Outcome::Result`], panicking with the error otherwise.
fn expect_result(response: JsonRpcResponse) -> Response {
    match response.outcome {
        Outcome::Result(result) => result,
        Outcome::Error(e) => panic!("expected a result, got an error: {e:?}"),
    }
}

/// Reads one frame off `ws` and asserts it is a `Notification`, returning it unwrapped.
fn expect_notification(ws: &mut WebSocket<TcpStream>) -> Notification {
    match read_one_message(ws) {
        ServerMessage::Notification(n) => n.notification,
        ServerMessage::Response(r) => panic!("expected a notification, got a response: {r:?}"),
    }
}

/// A session-scoped `cwd` every `session/create` call in this file uses: a real, existing
/// directory (`hephaestus_core::read_project_instructions` reads it, and
/// `SessionConfig::eviction_dir` is derived from it), mirroring
/// `crates/server/src/dispatch.rs`'s own `expect_session_created_with_real_cwd` test helper.
fn session_cwd() -> String {
    std::env::temp_dir().to_string_lossy().into_owned()
}

/// One minimal, structurally legal event to hand `log/append`: a fresh turn starting, legal
/// immediately after the `Preamble` `session/create` already authored (the same shape
/// `crates/cli/tests/end_to_end.rs`'s `seed_undispatched_call` appends right after its own
/// hand-written `Preamble`).
fn turn_started_draft(at: u64) -> EventDraft {
    EventDraft {
        at: Timestamp(at),
        body: EventBody::Journal(JournalEvent::TurnStarted {
            turn: TurnId(0),
            trigger: TurnTrigger::UserInput,
        }),
    }
}

// =========================================================================================
// Test 1: the wire is unchanged.
// =========================================================================================

/// spec `docs/design/gateway-crate.md` §13.2 test 1 — the crate's whole thesis. `initialize` →
/// `session/create` → `log/append` → `stream/subscribe` over a real socket: the `stream/event`
/// replay arrives in order, one event per frame, and the `initialize` reply's `capabilities`
/// are byte-identical to what the identical `Server` construction advertises over
/// `std::io::pipe()`. Same dispatcher, same frames, different socket.
#[test]
fn wire_is_unchanged_same_dispatcher_same_frames_different_socket() {
    let daemon = spawn_daemon();
    let mut ws = connect_ws(
        daemon.addr,
        &good_upgrade_request(daemon.addr, &daemon.secret.to_registry_hex()),
    );

    let socket_capabilities = match expect_result(call(
        &mut ws,
        1,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "gateway-e2e-wire-is-unchanged".to_string(),
        },
    )) {
        Response::Initialized { capabilities, .. } => capabilities,
        other => panic!("expected Initialized, got {other:?}"),
    };

    let (session, next_seq_before_append) = match expect_result(call(
        &mut ws,
        2,
        Request::CreateSession {
            cwd: session_cwd(),
            model: "echo".to_string(),
            parent: None,
            forked_from: None,
        },
    )) {
        Response::SessionCreated { summary } => (summary.id, summary.next_seq),
        other => panic!("expected SessionCreated, got {other:?}"),
    };
    // `session/create` already authored at least one event (`SessionStarted`, plus a
    // `Preamble` — `crates/server/src/store.rs`'s own `create_session` doc, and
    // `crates/server/src/dispatch.rs`'s `finish_create_session`) before this test appends
    // anything of its own; the assertions below never hardcode how many.
    assert!(
        next_seq_before_append.0 >= 1,
        "session/create must have authored at least one event of its own"
    );

    let (appended_seqs, next_seq_after_append) = match expect_result(call(
        &mut ws,
        3,
        Request::Append {
            session: session.clone(),
            events: vec![turn_started_draft(next_seq_before_append.0)],
        },
    )) {
        Response::Appended { seqs, next_seq, .. } => (seqs, next_seq),
        other => panic!("expected Appended, got {other:?}"),
    };
    assert_eq!(
        appended_seqs,
        vec![next_seq_before_append],
        "log/append must mint exactly the next Seq in line"
    );
    assert_eq!(next_seq_after_append, Seq(next_seq_before_append.0 + 1));

    match expect_result(call(
        &mut ws,
        4,
        Request::Subscribe {
            session: session.clone(),
            from_seq: Seq(0),
        },
    )) {
        Response::Subscribed { from_seq, .. } => assert_eq!(from_seq, Seq(0)),
        other => panic!("expected Subscribed, got {other:?}"),
    }

    // The replay: `next_seq_after_append` events, one per frame, strictly in Seq order —
    // "the `stream/event` frames arrive in order, one per frame".
    let mut seen = Vec::new();
    for _ in 0..next_seq_after_append.0 {
        match expect_notification(&mut ws) {
            Notification::Event {
                session: notified,
                event,
            } => {
                assert_eq!(
                    notified, session,
                    "every replayed event must name this session"
                );
                seen.push(event.seq);
            }
            other => panic!("expected stream/event, got {other:?}"),
        }
    }
    let expected: Vec<Seq> = (0..next_seq_after_append.0).map(Seq).collect();
    assert_eq!(
        seen, expected,
        "stream/event frames must arrive in ascending Seq order, one per frame"
    );

    // Same dispatcher, same frames, different socket: the identical construction wired to
    // `std::io::pipe()` must advertise byte-identical capabilities.
    let pipe_capabilities = pipe_server_capabilities();
    assert_eq!(
        socket_capabilities, pipe_capabilities,
        "capabilities must be structurally identical over a socket and over a pipe"
    );
    assert_eq!(
        serde_json::to_string(&socket_capabilities).expect("Capabilities always serializes"),
        serde_json::to_string(&pipe_capabilities).expect("Capabilities always serializes"),
        "capabilities must be byte-identical over a socket and over a pipe"
    );
}

/// The `initialize` reply's `capabilities` from a `Server::with_controls` + `EchoIngredients`
/// construction driven over `std::io::pipe()` — the exact construction `spawn_daemon_with`
/// wires to a real socket, wired here to a pipe instead, matching
/// `crates/tui/tests/end_to_end.rs` and `crates/cli/tests/end_to_end.rs`'s own pipe harnesses.
/// `std::io::pipe()`'s reader has no native read-timeout the way a `TcpStream` does, so the
/// blocking read moves to its own thread and this function's own `recv_timeout` is what
/// actually supplies Global Constraint 15's loud deadline.
fn pipe_server_capabilities() -> Capabilities {
    let db = unique_temp_path("pipe-comparison", "db");
    let store =
        SessionStore::open(&db, Box::new(SystemClock)).expect("open a fresh temp-file store");
    let (a_read, a_write) = std::io::pipe().expect("pipe A (client -> server)");
    let (b_read, b_write) = std::io::pipe().expect("pipe B (server -> client)");

    let server_thread = thread::spawn(move || {
        let mut server =
            Server::with_controls(store, Box::new(EchoIngredients), Box::new(CoreSystemClock));
        serve(&mut server, BufReader::new(a_read), b_write)
    });

    let (line_tx, line_rx) = mpsc::channel::<io::Result<String>>();
    let reader_thread = thread::spawn(move || {
        let mut reader = BufReader::new(b_read);
        let mut line = String::new();
        let result = reader.read_line(&mut line).map(|_| line);
        let _ = line_tx.send(result);
    });

    let mut writer = a_write;
    let request = ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(1)),
        request: Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "gateway-e2e-pipe-comparison".to_string(),
        },
    };
    let text = serde_json::to_string(&request).expect("ClientMessage always serializes");
    writer
        .write_all(text.as_bytes())
        .expect("write the initialize request");
    writer.write_all(b"\n").expect("write the newline");
    writer.flush().expect("flush the initialize request");

    let line = line_rx
        .recv_timeout(IO_DEADLINE)
        .expect("the pipe-side initialize reply before the deadline")
        .expect("read the pipe-side initialize reply");
    let message: ServerMessage = serde_json::from_str(&line).expect("pipe reply decodes");

    drop(writer); // EOF: `serve`'s reader thread observes EOF and the dispatch loop ends.
    let _ = reader_thread.join();
    let _ = server_thread.join();
    remove_db(&db);

    match message {
        ServerMessage::Response(JsonRpcResponse {
            outcome: Outcome::Result(Response::Initialized { capabilities, .. }),
            ..
        }) => capabilities,
        other => panic!("expected a successful Initialized reply over the pipe, got {other:?}"),
    }
}

// =========================================================================================
// Test 2: the fence over a real socket.
// =========================================================================================

/// The exact bytes every fence/auth rejection answers (`crates/gateway/src/http.rs`'s
/// `write_403`): `403`, `Connection: close`, `Content-Type: text/plain`, and a body that is
/// exactly `forbidden` — asserted byte-for-byte below so the same constant proves all five
/// failing sub-cases answer identically, which is itself the "leaks nothing about which check
/// failed" claim.
const FORBIDDEN_RESPONSE: &[u8] = b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Type: text/plain\r\nContent-Length: 9\r\n\r\nforbidden";

/// spec `docs/design/gateway-crate.md` §13.2 test 2: the Host/`Sec-Fetch-Site`/Origin/secret
/// fence, exercised over a real socket. A good request upgrades; `Host: evil.com`, a
/// cross-origin `Origin`, `Sec-Fetch-Site: cross-site`, and a wrong secret each answer the
/// identical `403` body — nothing distinguishes which check failed.
#[test]
fn fence_over_a_real_socket() {
    let daemon = spawn_daemon();
    let secret_hex = daemon.secret.to_registry_hex();
    let good_host = format!("127.0.0.1:{}", daemon.addr.port());
    let good_origin = format!("http://127.0.0.1:{}", daemon.addr.port());

    // 101 with a good Host/Origin/secret.
    let _admitted = connect_ws(
        daemon.addr,
        &upgrade_request(&good_host, Some(&good_origin), None, &secret_hex),
    );

    // 403 with Host: evil.com — even with everything else correct.
    let response = send_and_read_to_close(
        daemon.addr,
        &upgrade_request("evil.com", Some(&good_origin), None, &secret_hex),
        IO_DEADLINE,
    );
    assert_eq!(
        response, FORBIDDEN_RESPONSE,
        "Host: evil.com must be refused"
    );

    // 403 with a cross-origin Origin.
    let response = send_and_read_to_close(
        daemon.addr,
        &upgrade_request(&good_host, Some("http://evil.example"), None, &secret_hex),
        IO_DEADLINE,
    );
    assert_eq!(
        response, FORBIDDEN_RESPONSE,
        "a cross-origin Origin must be refused"
    );

    // 403 with Sec-Fetch-Site: cross-site.
    let response = send_and_read_to_close(
        daemon.addr,
        &upgrade_request(
            &good_host,
            Some(&good_origin),
            Some("cross-site"),
            &secret_hex,
        ),
        IO_DEADLINE,
    );
    assert_eq!(
        response, FORBIDDEN_RESPONSE,
        "Sec-Fetch-Site: cross-site must be refused"
    );

    // 403 with a wrong secret (right length, right alphabet, wrong value).
    let wrong_secret = "f".repeat(64);
    let response = send_and_read_to_close(
        daemon.addr,
        &upgrade_request(&good_host, Some(&good_origin), None, &wrong_secret),
        IO_DEADLINE,
    );
    assert_eq!(
        response, FORBIDDEN_RESPONSE,
        "a wrong secret must be refused"
    );
}

// =========================================================================================
// Test 3: static assets over a real socket.
// =========================================================================================

/// A raw HTTP/1.1 `GET`/`HEAD` request for `path`, sent and read to close.
fn http_get(addr: SocketAddr, method: &str, path: &str) -> Vec<u8> {
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        addr.port()
    );
    send_and_read_to_close(addr, &request, IO_DEADLINE)
}

/// The response's status line only (e.g. `"HTTP/1.1 200 OK"`).
fn status_line(response: &[u8]) -> &str {
    let text = std::str::from_utf8(response).expect("response head is UTF-8");
    text.lines().next().unwrap_or("")
}

/// The bytes after the header terminator.
fn response_body(response: &[u8]) -> &[u8] {
    let pos = find_double_crlf(response).expect("response has a header terminator");
    &response[pos..]
}

/// spec `docs/design/gateway-crate.md` §13.2 test 3: static assets over a real socket, against
/// a fixture table (`--assets DIR`, spec §7.5) so this suite never requires a built bundle.
/// Per Amendment A36 this test states its own precondition rather than inheriting one from the
/// filesystem: it points `GatewayConfig::assets_dir` at a directory this test builds itself,
/// so its answers are the SAME regardless of whether the compiled-in embedded `ASSETS` table
/// (`crates/gateway/src/assets.rs`) is empty or a real, built bundle — verified by hand with
/// `HEPH_WEB_DIST` pointed at a populated directory (see this task's own report for the
/// both-ways proof).
#[test]
fn static_assets_over_a_real_socket() {
    let fixture_dir = unique_temp_path("assets-fixture", "dir");
    std::fs::create_dir_all(&fixture_dir).expect("create the fixture assets directory");
    let index_bytes = b"<html>gateway e2e fixture</html>";
    std::fs::write(fixture_dir.join("index.html"), index_bytes)
        .expect("write the fixture index.html");

    let daemon = spawn_daemon_with(|config| config.assets_dir = Some(fixture_dir.clone()));

    // 200 for index.html.
    let response = http_get(daemon.addr, "GET", "/index.html");
    assert_eq!(status_line(&response), "HTTP/1.1 200 OK");
    assert_eq!(response_body(&response), index_bytes.as_slice());

    // 403 for /../etc/passwd.
    let response = http_get(daemon.addr, "GET", "/../etc/passwd");
    assert_eq!(status_line(&response), "HTTP/1.1 403 Forbidden");

    // 404 for /assets/missing.js.
    let response = http_get(daemon.addr, "GET", "/assets/missing.js");
    assert_eq!(status_line(&response), "HTTP/1.1 404 Not Found");

    // 200 index.html for /sessions/abc (the SPA fallback).
    let response = http_get(daemon.addr, "GET", "/sessions/abc");
    assert_eq!(status_line(&response), "HTTP/1.1 200 OK");
    assert_eq!(response_body(&response), index_bytes.as_slice());

    // 405 for POST /.
    let response = http_get(daemon.addr, "POST", "/");
    assert_eq!(status_line(&response), "HTTP/1.1 405 Method Not Allowed");

    let _ = std::fs::remove_dir_all(&fixture_dir);
}

// =========================================================================================
// Test 4: busy refusal.
// =========================================================================================

/// spec `docs/design/gateway-crate.md` §13.2 test 4 (Global Constraint 4): a second admission
/// attempt is fenced, secret-checked, upgraded to `101`, THEN refused with `Close(1013, …)`
/// naming gui.md §8's multi-client stage — and the first client is entirely undisturbed,
/// completing a `log/append` after the refusal. gui.md §8 item 2 will later **delete** this
/// behaviour (and this test with it); that is intended and sequenced, not a defect here.
#[test]
fn busy_refusal_leaves_the_first_client_undisturbed() {
    let daemon = spawn_daemon();
    let secret_hex = daemon.secret.to_registry_hex();

    let mut client_a = connect_ws(daemon.addr, &good_upgrade_request(daemon.addr, &secret_hex));
    expect_result(call(
        &mut client_a,
        1,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "gateway-e2e-busy-client-a".to_string(),
        },
    ));
    let (session, next_seq) = match expect_result(call(
        &mut client_a,
        2,
        Request::CreateSession {
            cwd: session_cwd(),
            model: "echo".to_string(),
            parent: None,
            forked_from: None,
        },
    )) {
        Response::SessionCreated { summary } => (summary.id, summary.next_seq),
        other => panic!("expected SessionCreated, got {other:?}"),
    };

    // Client B: admitted (101) — the `1013` refusal is a post-upgrade close, not a pre-upgrade
    // rejection (spec §2.3: a browser's `WebSocket` surfaces a failed handshake as a bare
    // `error` event with no code, so refusing before the `101` would be indistinguishable from
    // the daemon being down) — then closed naming the multi-client stage.
    let mut client_b = connect_ws(daemon.addr, &good_upgrade_request(daemon.addr, &secret_hex));
    match client_b
        .read()
        .expect("read the busy refusal before the deadline")
    {
        Message::Close(Some(frame)) => {
            assert_eq!(
                frame.code,
                CloseCode::Again,
                "busy refusal must close with code 1013"
            );
            assert!(
                frame.reason.as_str().contains("gui.md §8"),
                "close reason must name gui.md §8's multi-client stage, got: {}",
                frame.reason
            );
        }
        other => panic!("expected Close(1013, ..) for the second client, got {other:?}"),
    }

    // Client A is undisturbed: it completes a `log/append` after client B was refused.
    match expect_result(call(
        &mut client_a,
        3,
        Request::Append {
            session: session.clone(),
            events: vec![turn_started_draft(next_seq.0)],
        },
    )) {
        Response::Appended { seqs, .. } => assert_eq!(seqs, vec![next_seq]),
        other => panic!("expected Appended, got {other:?}"),
    }
}

// =========================================================================================
// Test 5: registry lifecycle end to end.
// =========================================================================================

/// spec `docs/design/gateway-crate.md` §13.2 test 5: `Listener::bind` → publish → probe
/// returns `Live` → the `Listener`'s life ends → the entry is gone. Then a hand-written record
/// naming a closed port reads as `Stale`, and `remove_if_unchanged` deletes it. This is why the
/// Playwright suite of gui.md §8 item 5 can depend on the daemon: its lifecycle is provable
/// before a browser does.
///
/// A literal `drop(listener)` performed while `run` is still what makes `probe` observe `Live`
/// is not expressible from this crate's public surface: `run(&mut self, ..)` (Amendment A34)
/// makes concurrent access to one `Listener` a compile error, so a test can never simultaneously
/// hold a `Listener` on its own thread AND have `run` actively answering `/healthz` on another —
/// the crate's own inline suite hits the identical wall (`idle_shutdown_off_never_returns_on_its_own`'s
/// own doc: "this fixture gives a test no way to drop a Listener early"). An injected, short
/// idle-shutdown window instead lets this SAME `Listener` end its own life deterministically and
/// without a sleep; `Listener::shutdown_idle`'s own doc states that `Drop::drop` and `run`'s
/// idle-shutdown return delegate to the identical, run-at-most-once cleanup. From the public
/// surface this suite is scoped to, "the Listener's life ended" and "the entry is gone" is
/// exactly what `Drop for Listener` promises, and exactly what this proves.
#[test]
fn registry_lifecycle_end_to_end() {
    let tick = Duration::from_millis(50);
    let ticks_needed: u32 = 6;
    let daemon = spawn_daemon_with_listener(
        |config| config.idle_shutdown = Some(tick * ticks_needed),
        |listener| listener.set_idle_tick_for_test(tick),
    );
    let cwd = daemon.cwd.to_string_lossy().into_owned();
    let db = daemon.db.to_string_lossy().into_owned();

    match registry::discover(&daemon.state_dir, &cwd, &db) {
        Ok(Discovery::Live(record)) => assert_eq!(record.cwd, cwd),
        other => panic!("expected Live immediately after bind+run, got {other:?}"),
    }

    let result = daemon
        .done
        .recv_timeout(Duration::from_secs(10))
        .expect("run must return via the injected idle-shutdown window");
    assert!(
        result.is_ok(),
        "expected a clean idle shutdown, got {result:?}"
    );

    match registry::discover(&daemon.state_dir, &cwd, &db) {
        Ok(Discovery::Absent) => {}
        other => panic!("expected Absent once the Listener's life ended, got {other:?}"),
    }

    // A hand-written record naming a closed port reads as Stale, and `remove_if_unchanged`
    // deletes it.
    let probe_listener = TcpListener::bind("127.0.0.1:0").expect("reserve a free port");
    let closed_port = probe_listener.local_addr().expect("local_addr").port();
    drop(probe_listener); // Nothing is listening here any more.

    let state_dir = unique_temp_path("registry-stale-state", "dir");
    let stale_cwd = "/gateway-e2e/stale-project".to_string();
    let stale_db = "/gateway-e2e/stale-project/hephaestus.db".to_string();
    let record = DaemonRecord {
        cwd: stale_cwd.clone(),
        db: stale_db.clone(),
        endpoint: format!("ws://127.0.0.1:{closed_port}"),
        secret: Secret::mint().expect("mint a secret").to_registry_hex(),
        pid: std::process::id(),
        started_at: 0,
        protocol_version: PROTOCOL_VERSION,
        schema_version: SCHEMA_VERSION,
        server_version: "gateway-e2e-test".to_string(),
    };
    let raw =
        registry::publish(&state_dir, &record).expect("publish the hand-written stale record");

    match registry::discover(&state_dir, &stale_cwd, &stale_db) {
        Ok(Discovery::Stale {
            record: found,
            raw: found_raw,
        }) => {
            assert_eq!(found.cwd, stale_cwd);
            assert_eq!(found_raw, raw);
        }
        other => panic!("expected Stale for a record naming a closed port, got {other:?}"),
    }

    registry::remove_if_unchanged(&state_dir, &stale_cwd, &raw)
        .expect("remove_if_unchanged must delete an unchanged Stale record");
    match registry::discover(&state_dir, &stale_cwd, &stale_db) {
        Ok(Discovery::Absent) => {}
        other => panic!("expected Absent after remove_if_unchanged, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&state_dir);
}

// =========================================================================================
// Test 6: idle shutdown through the public surface.
// =========================================================================================

/// spec `docs/design/gateway-crate.md` §13.2 test 6: idle shutdown, driven only through the
/// public surface (`GatewayConfig::idle_shutdown`, `Listener::set_idle_tick_for_test`). With
/// `--idle-shutdown 0` and an injected tick, `run` returns and removes the registry entry with
/// no connection ever admitted; separately, an admitted connection — proven here with a real
/// `turn/submit` round trip — blocks the same clock until it is released.
#[test]
fn idle_shutdown_through_the_public_surface() {
    // No connection ever admitted.
    let tick = Duration::from_millis(20);
    let daemon = spawn_daemon_with_listener(
        |config| config.idle_shutdown = Some(Duration::ZERO),
        |listener| listener.set_idle_tick_for_test(tick),
    );
    let result = daemon
        .done
        .recv_timeout(Duration::from_secs(2))
        .expect("a zero idle-shutdown window must return well within 2s");
    assert!(
        result.is_ok(),
        "expected a clean idle shutdown, got {result:?}"
    );
    match registry::discover(
        &daemon.state_dir,
        &daemon.cwd.to_string_lossy(),
        &daemon.db.to_string_lossy(),
    ) {
        Ok(Discovery::Absent) => {}
        other => panic!("expected Absent after a no-admission idle shutdown, got {other:?}"),
    }

    // Separately: it does not return while a connection is admitted, through a real
    // `turn/submit` round trip.
    let tick = Duration::from_millis(30);
    let ticks_needed: u32 = 3;
    let daemon = spawn_daemon_with_listener(
        |config| config.idle_shutdown = Some(tick * ticks_needed),
        |listener| listener.set_idle_tick_for_test(tick),
    );
    let secret_hex = daemon.secret.to_registry_hex();
    let mut ws = connect_ws(daemon.addr, &good_upgrade_request(daemon.addr, &secret_hex));

    expect_result(call(
        &mut ws,
        1,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "gateway-e2e-idle-turn-in-flight".to_string(),
        },
    ));
    // A nonexistent session is enough: dispatch looks it up and fails fast, before ever
    // reaching a real agent — the CONNECTION is what blocks the idle clock here, not the
    // turn's own outcome (mirrors `crates/gateway/src/lib.rs`'s own Task 12 test 3,
    // `run_does_not_return_while_a_turn_submit_holds_the_connection_open`).
    call(
        &mut ws,
        2,
        Request::SubmitTurn {
            session: SessionId::new("gateway-e2e-nonexistent-session"),
            content: vec![],
        },
    );

    let outcome = daemon.done.recv_timeout(Duration::from_millis(200));
    assert!(
        outcome.is_err(),
        "run must not return while a connection is admitted, got {outcome:?}"
    );

    drop(ws); // Released by the test: closing the connection lets the idle clock resume.
    let result = daemon
        .done
        .recv_timeout(Duration::from_secs(5))
        .expect("run must return once the connection is released and the window elapses");
    assert!(
        result.is_ok(),
        "expected a clean idle shutdown, got {result:?}"
    );
}

// =========================================================================================
// Test 7: log/export is gone.
// =========================================================================================

/// spec `docs/design/gateway-crate.md` §13.2 test 7 (pinned in `protocol`/`server` too, at
/// `crates/server/src/transport.rs`'s `deleted_log_export_answers_method_not_found_not_not_yet_served`):
/// a raw `{"method":"log/export",…}` line answers `-32601 MethodNotFound` over the socket —
/// pinned here as well because the transport's classification is what a client actually
/// observes, over the actual wire this crate serves.
#[test]
fn log_export_is_gone() {
    let daemon = spawn_daemon();
    let secret_hex = daemon.secret.to_registry_hex();
    let mut ws = connect_ws(daemon.addr, &good_upgrade_request(daemon.addr, &secret_hex));

    expect_result(call(
        &mut ws,
        1,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "gateway-e2e-log-export-gone".to_string(),
        },
    ));

    ws.send(Message::text(
        r#"{"jsonrpc":"2.0","id":3,"method":"log/export","params":{"session":"s1","path":"/tmp/out.jsonl"}}"#,
    ))
    .expect("send the log/export line");

    match read_one_message(&mut ws) {
        ServerMessage::Response(response) => {
            assert_eq!(response.id, Some(RequestId::Number(3)));
            match response.outcome {
                Outcome::Error(e) => {
                    assert_eq!(e.code, hephaestus_protocol::codes::METHOD_NOT_FOUND)
                }
                Outcome::Result(r) => panic!("expected MethodNotFound, got a result: {r:?}"),
            }
        }
        other => panic!("expected a response, got {other:?}"),
    }
}

// =========================================================================================
// Test 8: client half round trip.
// =========================================================================================

/// spec `docs/design/gateway-crate.md` §13.2 test 8: `gateway::client::connect(endpoint,
/// secret)` returns a pair; driving an `initialize` over it and asserting the reply is the
/// exact code path Task 18 hands to `hephaestus_tui::run`, exercised here without a terminal.
#[test]
fn client_half_round_trip() {
    let daemon = spawn_daemon();
    let (mut reader, mut writer) =
        hephaestus_gateway::client::connect(&format!("ws://{}", daemon.addr), &daemon.secret)
            .expect("connect must succeed");

    let request = ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(1)),
        request: Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "gateway-e2e-client-half-round-trip".to_string(),
        },
    };
    let text = serde_json::to_string(&request).expect("ClientMessage always serializes");
    writer
        .write_all(text.as_bytes())
        .expect("write the initialize request");
    writer.write_all(b"\n").expect("write the newline");
    writer.flush().expect("flush the initialize request");

    // `client::connect`'s returned reader carries no read deadline of its own — it clears the
    // handshake-scoped deadline before returning, mirroring `ws::upgrade`'s identical clear on
    // the server side (Amendment A8), and its `impl BufRead` return type erases the concrete
    // `TcpStream` a caller could otherwise call `set_read_timeout` on. Constraint 15's loud
    // deadline is applied the same way test 1's pipe-comparison helper applies it to
    // `std::io::pipe()`: the blocking read moves to its own thread, and THIS thread's
    // `recv_timeout` is what actually fails loudly on a hang.
    let (line_tx, line_rx) = mpsc::channel::<io::Result<String>>();
    thread::spawn(move || {
        let mut line = String::new();
        let result = reader.read_line(&mut line).map(|_| line);
        let _ = line_tx.send(result);
    });
    let line = line_rx
        .recv_timeout(IO_DEADLINE)
        .expect("the initialize reply before the deadline")
        .expect("read the initialize reply");

    let message: ServerMessage = serde_json::from_str(&line).expect("initialize reply decodes");
    match message {
        ServerMessage::Response(JsonRpcResponse {
            id,
            outcome:
                Outcome::Result(Response::Initialized {
                    protocol_version, ..
                }),
            ..
        }) => {
            assert_eq!(id, Some(RequestId::Number(1)));
            assert_eq!(protocol_version, PROTOCOL_VERSION);
        }
        other => panic!("expected a successful Initialized reply, got {other:?}"),
    }
}
