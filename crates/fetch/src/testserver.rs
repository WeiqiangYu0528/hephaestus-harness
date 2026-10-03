//! The loopback test servers (webfetch.md §7.6, §7.7): a scripted HTTP server that records every
//! connection and request head, and a fake `CONNECT` proxy. `#[cfg(test)]` only, declared so in
//! `lib.rs`: no build a user runs contains it.
//!
//! **The fake proxy ([`TestProxy`], webfetch-plan.md Task 6b).** It is the same server with one
//! thing in front: each connection first reads a `CONNECT`, records its head, and answers with a
//! scripted [`ConnectReply`]. After a `200` it reads the inner request and serves a scripted
//! [`Reply`] itself, exactly as [`TestServer`] does, and it never connects anywhere: the tests use
//! `http://` targets, so there is no TLS inside the tunnel, and the proxy plays the target too.
//! ([`ConnectReply::Raw`] is the one exception: a tunnel that speaks no HTTP, for a TLS handshake
//! that fails inside it.) Every request head it reads, the `CONNECT` first, is recorded on its
//! connection.
//!
//! **What Task 5 builds: [`TestServer`].** It binds `127.0.0.1:0` and serves a script: for each
//! request path a [`Reply`], which is a status, headers and a body written as pieces, each after
//! its own optional pause. A path the script does not name gets a recorded `404`. The server keeps
//! connections alive the way an HTTP/1.1 server does, so a client that pooled a connection across
//! hops would be *seen* reusing it (webfetch.md §5.5: "a fresh `Agent` per hop means no
//! connection is pooled across hops or calls").
//!
//! **What it records, and why each field exists.** Every accepted connection is a [`Connection`]:
//! the request heads read on it, how many response bytes the server wrote, and whether the write
//! was **cut short** (the peer closed, reset or stopped reading, so a write failed or stalled for
//! [`WRITE_STALL`]). The last two exist for webfetch-plan.md Task 6: its `image/png` and
//! `Content-Length: 6000000` tests send a body larger than the socket buffers and assert that the
//! client never read it, which shows here as an unfinished write.
//!
//! **A "no connection" assertion must be sound, and a bare count is not.** A client that connected
//! may not have been accepted yet when the test looks, so `assert!(connections.is_empty())` can
//! pass for the wrong reason. [`TestServer::connections`] therefore first connects a *fence* probe
//! of its own and waits until the accept loop has registered it. The loop accepts in the order the
//! kernel queued the connections, so every connection that completed its handshake before the
//! probe is registered by then; the probe itself is left out of every view.
//!
//! **A raw mode** ([`TestServer::start_raw`]) speaks no HTTP: it reads whatever the client sends
//! first and writes a script of byte pieces with pauses, for what an HTTP script cannot say, such
//! as a TLS handshake that trickles in (the deadline tests in `http.rs`).
//!
//! **What a raw server heard, and a recorded TLS server flight** (R1 fix, 2026-10-02). A raw
//! connection keeps the bytes the client sent first ([`Connection::first_flight`]): for an `https`
//! hop, its `ClientHello`, which [`client_hello_server_name`] reads the SNI out of. That is the
//! one check that the name rustls puts on the wire is the URL's host and not the address the hop
//! connected to, on a direct hop and inside a `CONNECT` tunnel ([`TestProxy::start_raw`]). And
//! the raw script can be [`tls12_server_flight`], a recorded TLS 1.2 server flight: rustls checks
//! the certificate chain and the name before anything that depends on the client's random, so a
//! replay is enough to prove that a hop refuses an untrusted certificate and a certificate for
//! another name, without a TLS server in the tests. Until the R1 review no test could say so: the
//! scripts answered the hello with plaintext or an alert, which fails the same way whether
//! certificates are checked or not.
//!
//! **Shutdown cannot hang** (R1 fix, 2026-10-02). The accept loop polls a stop flag on a
//! non-blocking listener, so dropping a server makes no connection that could fail; see
//! [`ACCEPT_POLL`].
//!
//! The private pieces below (`Shared`, `RequestHead::parse`, `read_head`, `send_bytes`) are shared
//! by both servers.

use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::url::{FetchUrl, parse};

/// How long a handler waits for the next request head on an idle connection before it gives up on
/// the peer. A client that is done (`ureq` drops its agent after one hop) closes the socket, which
/// ends the wait at once; this bounds only a client that went quiet, so that no handler thread
/// outlives its test by long. Test-only: a value above scheduling noise and below the nextest
/// slow-test period (`.config/nextest.toml`, 120 s) is all it needs.
const IDLE_READ: Duration = Duration::from_secs(5);

/// How long one `write` may block before the peer is declared not to be reading, and the write
/// recorded as cut short. The loopback buffers fill within milliseconds of a peer that reads
/// nothing, so any value above scheduling noise detects it; [`TestServer::write_stall`] lowers it
/// for a test that waits for the verdict. Test-only, bounded for the reason [`IDLE_READ`] is.
const WRITE_STALL: Duration = Duration::from_secs(5);

/// The most bytes of one request head the server reads before it closes the connection: `ureq`
/// sends a head of a few hundred bytes, and a server that buffered without bound would let a
/// broken client grow a test's memory.
const MAX_HEAD_BYTES: usize = 64 * 1024;

/// The most bytes of one request body the server reads after its head, for the same reason as
/// [`MAX_HEAD_BYTES`]: a test's request bodies are a few hundred bytes of JSON, and a broken
/// client that announced a huge `Content-Length` must not grow a test's memory. A body announced
/// as longer is read to this many bytes and no further.
const MAX_REQUEST_BODY_BYTES: usize = 1024 * 1024;

/// The most bytes one `write` call is handed, so that `bytes_written` advances in steps a failing
/// peer can interrupt, and an 8 MB body is not one `write_all` whose progress cannot be seen.
const WRITE_SLICE: usize = 64 * 1024;

/// How long [`TestServer::connections`] waits for its fence probe to be registered. The accept
/// loop is a thread that is either running or gone, so this is a bound on a broken test, not on a
/// slow machine.
const FENCE_WAIT: Duration = Duration::from_secs(10);

/// How long [`TestServer::connections_settled`] waits for every handler to finish. It covers the
/// slowest legitimate case: a handler blocked in a write until [`WRITE_STALL`] elapses.
const SETTLE_WAIT: Duration = Duration::from_secs(15);

/// How long a [`ConnectReply::Silent`] proxy sits on a `CONNECT` it never answers before it gives
/// up on the peer. Dropping the server ends the wait at once, so this bounds only a test that
/// leaked its proxy; it is above any deadline a test sets and below the nextest slow-test period.
const SILENT_WAIT: Duration = Duration::from_secs(60);

/// How long the accept loop sleeps when no connection is waiting. The listener is non-blocking and
/// the loop polls a stop flag, so that dropping a server needs no connection to wake it: the drop
/// used to knock on the listener once, unchecked, and join the loop, and a knock that failed left
/// the loop in `accept` for good and the drop waiting for it forever (R1 review finding 4,
/// reproduced with 20 concurrent copies of the suite). The drop ends the sleep at once, so this
/// bounds only how late a connection is accepted. Test-only: above scheduling noise and far below
/// the smallest budget a test measures (`BUDGET`, 800 ms, in `http.rs`).
const ACCEPT_POLL: Duration = Duration::from_millis(2);

/// The answer to a `CONNECT` that opens the tunnel, byte for byte. A test that counts what a proxy
/// wrote adds this to the length of the script that followed it.
pub(crate) const ESTABLISHED: &[u8] = b"HTTP/1.1 200 Connection established\r\n\r\n";

// ---- the script ---------------------------------------------------------------------------------

/// How a scripted body is framed on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Framing {
    /// `Content-Length` is the sum of the pieces (or [`Reply::declare_length`]); the connection
    /// stays open for the next request.
    Length,
    /// `Transfer-Encoding: chunked`, one chunk per non-empty piece; the connection stays open.
    Chunked,
    /// No length at all and `Connection: close`: the end of the body is the server closing. This
    /// is the "undeclared" body of webfetch-plan.md Task 6.
    CloseDelimited,
}

/// One piece of a body: bytes written after `pause_before`. An empty piece is a pure pause.
#[derive(Clone, Debug)]
struct Piece {
    bytes: Vec<u8>,
    pause_before: Duration,
}

/// One scripted response: a status, headers and a body written as pieces. Built with the methods
/// below, each of which returns the reply so a script reads as one expression.
#[derive(Clone, Debug)]
pub(crate) struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    framing: Framing,
    pieces: Vec<Piece>,
    declared_length: Option<u64>,
    head_delay: Duration,
    head_drip: Option<(usize, Duration)>,
}

impl Reply {
    /// An empty reply with this status, framed by `Content-Length`.
    pub(crate) fn new(status: u16) -> Reply {
        Reply {
            status,
            headers: Vec::new(),
            framing: Framing::Length,
            pieces: Vec::new(),
            declared_length: None,
            head_delay: Duration::ZERO,
            head_drip: None,
        }
    }

    /// A reply with a `Content-Type` and a one-piece body.
    pub(crate) fn text(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Reply {
        Reply::new(status)
            .header("Content-Type", content_type)
            .piece(body)
    }

    /// A redirect: `status` and a `Location`, with no body.
    pub(crate) fn redirect(status: u16, location: &str) -> Reply {
        Reply::new(status).header("Location", location)
    }

    /// Adds a header, as written. A `Content-Length` added here replaces the computed one.
    pub(crate) fn header(mut self, name: &str, value: &str) -> Reply {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// Chooses how the body is framed ([`Framing::Length`] unless said otherwise).
    pub(crate) fn framing(mut self, framing: Framing) -> Reply {
        self.framing = framing;
        self
    }

    /// Appends a piece of the body, written right after the previous one.
    pub(crate) fn piece(mut self, bytes: impl Into<Vec<u8>>) -> Reply {
        self.pieces.push(Piece {
            bytes: bytes.into(),
            pause_before: Duration::ZERO,
        });
        self
    }

    /// Pauses before whatever is written next (the next piece, or the end of the body when no
    /// piece follows). A slow drip is `.piece(a).pause(d).piece(b).pause(d)…`.
    pub(crate) fn pause(mut self, pause: Duration) -> Reply {
        self.pieces.push(Piece {
            bytes: Vec::new(),
            pause_before: pause,
        });
        self
    }

    /// Declares `length` in `Content-Length` whatever the pieces add up to ([`Framing::Length`]
    /// only). A reply whose pieces fall short of it closes the connection when it ends.
    pub(crate) fn declare_length(mut self, length: u64) -> Reply {
        self.declared_length = Some(length);
        self
    }

    /// Waits before writing the response head at all: a server that accepted and never answered.
    pub(crate) fn delay_head(mut self, delay: Duration) -> Reply {
        self.head_delay = delay;
        self
    }

    /// Writes the response head `slice` bytes at a time, pausing before every slice after the
    /// first: a head that trickles in.
    pub(crate) fn drip_head(mut self, slice: usize, pause: Duration) -> Reply {
        self.head_drip = Some((slice.max(1), pause));
        self
    }

    /// The sum of the pieces, in bytes.
    fn body_len(&self) -> u64 {
        self.pieces
            .iter()
            .map(|piece| piece.bytes.len() as u64)
            .sum()
    }

    /// Whether the connection can serve another request after this reply: not after a body
    /// delimited by the close, and not after a declared length the pieces do not match, which
    /// would leave the client waiting for bytes that never come.
    fn leaves_connection_open(&self) -> bool {
        match self.framing {
            Framing::Length => self.declared_length.is_none_or(|n| n == self.body_len()),
            Framing::Chunked => true,
            Framing::CloseDelimited => false,
        }
    }

    /// The response head, status line to blank line. `close` is set when the request asked for
    /// `Connection: close`.
    fn head_bytes(&self, close: bool) -> Vec<u8> {
        let mut head = format!("HTTP/1.1 {} {}\r\n", self.status, reason(self.status));
        let mut scripted_length = false;
        for (name, value) in &self.headers {
            scripted_length |= name.eq_ignore_ascii_case("content-length");
            let _ = write!(head, "{name}: {value}\r\n");
        }
        match self.framing {
            Framing::Length if !scripted_length => {
                let length = self.declared_length.unwrap_or_else(|| self.body_len());
                let _ = write!(head, "Content-Length: {length}\r\n");
            }
            Framing::Length => {}
            Framing::Chunked => head.push_str("Transfer-Encoding: chunked\r\n"),
            Framing::CloseDelimited => {}
        }
        if close || self.framing == Framing::CloseDelimited {
            head.push_str("Connection: close\r\n");
        }
        head.push_str("\r\n");
        head.into_bytes()
    }
}

/// The reason phrase of the statuses the tests use. `ureq` does not read it; it is for a human
/// reading a failing test's dump.
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

// ---- what it records ----------------------------------------------------------------------------

/// One request head as the server received it.
#[derive(Clone, Debug)]
pub(crate) struct RequestHead {
    /// The head exactly as received, up to and including the blank line (lossily decoded).
    pub(crate) raw: String,
    /// The method of the request line (`GET`, `CONNECT`).
    pub(crate) method: String,
    /// The request target of the request line: `/a?b`, or `a.test:80` for a `CONNECT`.
    pub(crate) target: String,
    /// The headers, names as sent and values trimmed, in the order they arrived.
    pub(crate) headers: Vec<(String, String)>,
    /// The body the head announced with `Content-Length`, as received: a POST's JSON. Empty when
    /// the head announced none (every `GET`, a `CONNECT`), and shorter than announced when the
    /// peer closed or went quiet first.
    pub(crate) body: Vec<u8>,
}

impl RequestHead {
    /// Parses a head. Total: a malformed request line leaves `method` holding the whole line. The
    /// body is empty: [`read_head`] fills it in from the stream.
    fn parse(raw: &[u8]) -> RequestHead {
        let raw = String::from_utf8_lossy(raw).into_owned();
        let mut lines = raw.split("\r\n");
        let request_line = lines.next().unwrap_or_default();
        let mut parts = request_line.split(' ');
        let method = parts.next().unwrap_or_default().to_string();
        let target = parts.next().unwrap_or_default().to_string();
        let headers = lines
            .take_while(|line| !line.is_empty())
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.to_string(), value.trim().to_string()))
            .collect();
        RequestHead {
            raw,
            method,
            target,
            headers,
            body: Vec::new(),
        }
    }

    /// The value of the first header called `name`, compared without regard to case.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The header names, lowercased, in the order they were sent.
    pub(crate) fn header_names(&self) -> Vec<String> {
        self.headers
            .iter()
            .map(|(name, _)| name.to_ascii_lowercase())
            .collect()
    }
}

/// One accepted connection, as the server saw it.
#[derive(Clone, Debug)]
pub(crate) struct Connection {
    /// The client's address: the source port identifies the connection.
    pub(crate) peer: SocketAddr,
    /// The request heads read on this connection, in order. A kept-alive connection serves
    /// several; a fresh `Agent` per hop gives one each.
    pub(crate) requests: Vec<RequestHead>,
    /// The response bytes written on this connection, heads and bodies together, framing included.
    pub(crate) bytes_written: u64,
    /// A write failed or stalled for [`WRITE_STALL`], or a pause was interrupted: the server did
    /// not finish what the script said, because the peer closed, reset or stopped reading.
    pub(crate) cut_short: bool,
    /// The handler has finished, so this record will not change again.
    pub(crate) settled: bool,
    /// What a raw server ([`TestServer::start_raw`]), or the tunnel of a raw proxy
    /// ([`TestProxy::start_raw`]), read first from the client, before it wrote its script: for an
    /// `https` hop the TLS `ClientHello`, which [`client_hello_server_name`] reads. Empty for an
    /// HTTP script, and for a client that sent nothing.
    pub(crate) first_flight: Vec<u8>,
}

/// What every handler thread and the test share.
#[derive(Default)]
struct State {
    connections: Vec<Connection>,
    /// Every request head, in the order the handlers read them, across connections.
    requests: Vec<RequestHead>,
    /// The indices in `connections` of fence probes, left out of every view.
    fences: Vec<usize>,
    stopping: bool,
}

struct Shared {
    routes: Vec<(String, Reply)>,
    /// When set, the server speaks no HTTP: see [`TestServer::start_raw`].
    raw: Option<Vec<Piece>>,
    /// When set, the server is a proxy: every connection opens with a `CONNECT`, answered as the
    /// script says. See [`TestProxy`].
    proxy: Option<ProxyScript>,
    state: Mutex<State>,
    /// Notified on every change of `state`: a connection, a request, a write, a settle, a stop.
    changed: Condvar,
    write_stall_ms: AtomicU64,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A handler that panicked must not turn every later assertion into a poison panic.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_stall(&self) -> Duration {
        Duration::from_millis(self.write_stall_ms.load(Ordering::Relaxed))
    }

    /// The reply for a request target: the script's, matched on the path without its query, or a
    /// plain `404`.
    fn reply_for(&self, target: &str) -> Reply {
        let path = target.split('?').next().unwrap_or(target);
        self.routes
            .iter()
            .find(|(candidate, _)| candidate == path)
            .map(|(_, reply)| reply.clone())
            .unwrap_or_else(|| Reply::text(404, "text/plain", "not found"))
    }

    fn register(&self, peer: SocketAddr) -> usize {
        let mut state = self.lock();
        state.connections.push(Connection {
            peer,
            requests: Vec::new(),
            bytes_written: 0,
            cut_short: false,
            settled: false,
            first_flight: Vec::new(),
        });
        let index = state.connections.len() - 1;
        drop(state);
        self.changed.notify_all();
        index
    }

    /// Keeps what a raw connection read first, before its script is written, so that a record a
    /// client's reply has been read against is always already here.
    fn record_first_flight(&self, index: usize, bytes: &[u8]) {
        self.lock().connections[index].first_flight = bytes.to_vec();
        self.changed.notify_all();
    }

    fn record_request(&self, index: usize, head: RequestHead) {
        let mut state = self.lock();
        state.connections[index].requests.push(head.clone());
        state.requests.push(head);
        drop(state);
        self.changed.notify_all();
    }

    fn add_written(&self, index: usize, bytes: u64) {
        self.lock().connections[index].bytes_written += bytes;
        self.changed.notify_all();
    }

    fn mark_cut_short(&self, index: usize) {
        self.lock().connections[index].cut_short = true;
        self.changed.notify_all();
    }

    fn settle(&self, index: usize) {
        self.lock().connections[index].settled = true;
        self.changed.notify_all();
    }

    /// Sleeps `duration`, or until the server is dropped. `false` when it was dropped, so the
    /// handler should stop.
    fn pause(&self, duration: Duration) -> bool {
        let state = self.lock();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, duration, |state| !state.stopping)
            .unwrap_or_else(PoisonError::into_inner);
        !state.stopping
    }
}

// ---- the server ---------------------------------------------------------------------------------

/// A scripted loopback HTTP server. Dropping it stops the accept loop and ends every pause, so a
/// test that panicked leaves no thread sleeping through its script.
pub(crate) struct TestServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
}

impl TestServer {
    /// Starts a server on `127.0.0.1:0` that answers each path with its reply and every other
    /// path with a `404`.
    pub(crate) fn start(routes: Vec<(&str, Reply)>) -> TestServer {
        TestServer::start_with(move |_| {
            routes
                .into_iter()
                .map(|(path, reply)| (path.to_string(), reply))
                .collect()
        })
    }

    /// Like [`start`](Self::start), for a script that needs the server's own address, such as a
    /// `Location` naming its port: the listener is bound first and `routes` is given its address.
    pub(crate) fn start_with(
        routes: impl FnOnce(SocketAddr) -> Vec<(String, Reply)>,
    ) -> TestServer {
        TestServer::spawn(routes, None, None)
    }

    /// A server that speaks no HTTP. On every connection it reads whatever the client sends first
    /// (a TLS `ClientHello`, say), then writes `pieces`, each after its pause, and then waits for
    /// the peer to close. For what an HTTP script cannot say: a TLS handshake that trickles in.
    pub(crate) fn start_raw(pieces: Vec<(Duration, Vec<u8>)>) -> TestServer {
        let pieces = pieces
            .into_iter()
            .map(|(pause_before, bytes)| Piece {
                bytes,
                pause_before,
            })
            .collect();
        TestServer::spawn(|_| Vec::new(), Some(pieces), None)
    }

    fn spawn(
        routes: impl FnOnce(SocketAddr) -> Vec<(String, Reply)>,
        raw: Option<Vec<Piece>>,
        proxy: Option<ProxyScript>,
    ) -> TestServer {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind a loopback port");
        let addr = listener.local_addr().expect("the bound address");
        // Polled, never blocked in: see `ACCEPT_POLL`.
        listener
            .set_nonblocking(true)
            .expect("a non-blocking listener");
        let shared = Arc::new(Shared {
            routes: routes(addr),
            raw,
            proxy,
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            write_stall_ms: AtomicU64::new(WRITE_STALL.as_millis() as u64),
        });
        let accept = {
            let shared = Arc::clone(&shared);
            thread::Builder::new()
                .name("webfetch-testserver".to_string())
                .spawn(move || accept_loop(listener, shared))
                .expect("spawn the accept thread")
        };
        TestServer {
            addr,
            shared,
            accept: Some(accept),
        }
    }

    /// The address it listens on: the one `Allowance::TestServer` admits.
    pub(crate) fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// A parsed URL for `host` on this server's port, so a test names the host a request is
    /// *for* (`a.test`) while the connection goes where the resolver sends it.
    pub(crate) fn url(&self, host: &str, path: &str) -> FetchUrl {
        let text = format!("http://{host}:{}{path}", self.addr.port());
        parse(&text).unwrap_or_else(|reason| panic!("{text} is not a fetchable URL: {reason}"))
    }

    /// Sets how long a write may block before the peer counts as not reading (default
    /// [`WRITE_STALL`]). It applies to connections accepted afterwards.
    pub(crate) fn write_stall(self, stall: Duration) -> TestServer {
        let millis = (stall.as_millis() as u64).max(1);
        self.shared.write_stall_ms.store(millis, Ordering::Relaxed);
        self
    }

    /// Every connection accepted so far, in order, behind a fence (see the module doc): the
    /// answer to "did anything connect?" is sound.
    pub(crate) fn connections(&self) -> Vec<Connection> {
        self.fence();
        visible(&self.shared.lock())
    }

    /// Like [`connections`](Self::connections), after waiting for every handler to finish, so
    /// that `bytes_written` and `cut_short` are final. A handler blocked on a peer that is
    /// neither reading nor closing finishes when [`WRITE_STALL`] elapses.
    pub(crate) fn connections_settled(&self) -> Vec<Connection> {
        self.fence();
        let deadline = Instant::now() + SETTLE_WAIT;
        let mut state = self.shared.lock();
        loop {
            let settled = visible(&state).iter().all(|connection| connection.settled);
            let left = deadline.saturating_duration_since(Instant::now());
            if settled || left.is_zero() {
                return visible(&state);
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Every request head received so far, in arrival order across connections, behind the same
    /// fence. A request whose response a client read is always here: the head is recorded before
    /// the reply is written.
    pub(crate) fn requests(&self) -> Vec<RequestHead> {
        self.fence();
        // A fence probe sends nothing, so no request in the log is its own.
        self.shared.lock().requests.clone()
    }

    /// Connects a probe and waits until the accept loop has registered it. The loop accepts in the
    /// kernel's queue order and registers each connection before accepting the next, so every
    /// connection that completed its handshake before the probe is registered when this returns.
    fn fence(&self) {
        let before = self.shared.lock().connections.len();
        let Ok(probe) = TcpStream::connect(self.addr) else {
            return;
        };
        let Ok(local) = probe.local_addr() else {
            return;
        };
        let deadline = Instant::now() + FENCE_WAIT;
        let mut state = self.shared.lock();
        loop {
            // Only records made after `before` can be this probe's: a source port may be reused.
            let ours = state.connections[before..]
                .iter()
                .position(|connection| connection.peer == local);
            if let Some(offset) = ours {
                state.fences.push(before + offset);
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        drop(state);
        drop(probe);
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shared.lock().stopping = true;
        self.shared.changed.notify_all();
        // The accept loop polls the flag (`ACCEPT_POLL`) and its sleep ends on the notification
        // above, so it returns without anything having to connect to it. A knock at `self.addr`,
        // unchecked, was the old way to wake a loop blocked in `accept`, and when it failed this
        // join never returned.
        if let Some(handle) = self.accept.take() {
            let _ = handle.join();
        }
    }
}

// ---- the fake CONNECT proxy ---------------------------------------------------------------------

/// How the fake proxy answers the `CONNECT` it is sent (webfetch.md §11, Layer 1b′).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConnectReply {
    /// `200`: the tunnel is open. The proxy reads the inner request and serves its script itself.
    Established,
    /// This status, with no body, and the connection closed: `403` is "the proxy refuses the
    /// tunnel", `407` "it wants credentials", `502` "it could not reach the target".
    Refused(u16),
    /// No answer at all: the `CONNECT` is read and recorded, and the proxy then waits for the peer
    /// to give up, as a proxy that hangs does.
    Silent,
    /// No answer either, but the connection is closed at once: a proxy that drops the client.
    Close,
    /// `200`, and then a tunnel that speaks no HTTP: the proxy waits for the client's first bytes
    /// (a TLS `ClientHello`, for an `https://` target), writes [`TestProxy::start_raw`]'s pieces,
    /// each after its pause, whatever the client said, and waits for the peer to close. For what an
    /// inner HTTP script cannot say: a target whose TLS handshake fails, or trickles in, inside the
    /// tunnel.
    Raw,
}

/// What a fake proxy does: how it answers the `CONNECT`, and, for [`ConnectReply::Raw`], what its
/// tunnel then says.
struct ProxyScript {
    connect: ConnectReply,
    tunnel: Vec<Piece>,
}

/// A loopback fake `CONNECT` proxy (webfetch.md §7.6, §11 Layer 1b′): it accepts, records each
/// connection and every request head (the `CONNECT` first), answers the `CONNECT` with a scripted
/// [`ConnectReply`], and after a `200` serves the inner requests from its own script. Dropping it
/// stops it, as for [`TestServer`].
///
/// It is never told where the tunnel goes and never connects there: the proxy is also the target.
/// The tests that need a "did the target hear anything?" witness start a [`TestServer`] of their
/// own and assert it accepted nothing.
pub(crate) struct TestProxy {
    server: TestServer,
}

impl TestProxy {
    /// Starts a proxy on `127.0.0.1:0` that answers every `CONNECT` with `connect` and, after a
    /// `200`, answers each path of the inner requests with its reply and every other path with a
    /// `404`.
    pub(crate) fn start(connect: ConnectReply, routes: Vec<(&str, Reply)>) -> TestProxy {
        TestProxy {
            server: TestServer::spawn(
                move |_| {
                    routes
                        .into_iter()
                        .map(|(path, reply)| (path.to_string(), reply))
                        .collect()
                },
                None,
                Some(ProxyScript {
                    connect,
                    tunnel: Vec::new(),
                }),
            ),
        }
    }

    /// A proxy that answers every `CONNECT` with a `200` and then speaks no HTTP
    /// ([`ConnectReply::Raw`]): it reads whatever the client sends first, writes `pieces`, each
    /// after its pause, and waits for the peer to close, as [`TestServer::start_raw`] does for a
    /// server. For a TLS handshake that fails or trickles in inside the tunnel.
    pub(crate) fn start_raw(pieces: Vec<(Duration, Vec<u8>)>) -> TestProxy {
        let tunnel = pieces
            .into_iter()
            .map(|(pause_before, bytes)| Piece {
                bytes,
                pause_before,
            })
            .collect();
        TestProxy {
            server: TestServer::spawn(
                |_| Vec::new(),
                None,
                Some(ProxyScript {
                    connect: ConnectReply::Raw,
                    tunnel,
                }),
            ),
        }
    }

    /// The address it listens on: what a proxy URL names.
    pub(crate) fn addr(&self) -> SocketAddr {
        self.server.addr()
    }

    /// Every connection accepted so far, behind the same fence as [`TestServer::connections`], so
    /// that "the proxy was never contacted" is a sound assertion.
    pub(crate) fn connections(&self) -> Vec<Connection> {
        self.server.connections()
    }

    /// Like [`connections`](Self::connections), after waiting for every handler to finish, so that
    /// `bytes_written` and `cut_short` are final (see [`TestServer::connections_settled`]).
    pub(crate) fn connections_settled(&self) -> Vec<Connection> {
        self.server.connections_settled()
    }

    /// Every request head received so far, the `CONNECT`s and the inner requests alike, in arrival
    /// order across connections.
    pub(crate) fn requests(&self) -> Vec<RequestHead> {
        self.server.requests()
    }

    /// The `CONNECT` heads only, in arrival order.
    pub(crate) fn connects(&self) -> Vec<RequestHead> {
        self.requests()
            .into_iter()
            .filter(|head| head.method == "CONNECT")
            .collect()
    }
}

/// The proxy's half of one connection: read the `CONNECT`, record it and answer it. `true` when
/// the tunnel is open and the inner requests should be served.
fn serve_connect(
    stream: &mut TcpStream,
    carry: &mut Vec<u8>,
    script: &ProxyScript,
    index: usize,
    shared: &Shared,
) -> bool {
    let Some(head) = read_head(stream, carry) else {
        return false;
    };
    shared.record_request(index, head);
    match script.connect {
        ConnectReply::Established => send_bytes(stream, ESTABLISHED, index, shared),
        ConnectReply::Refused(status) => {
            write_reply(stream, &Reply::new(status), true, index, shared);
            false
        }
        ConnectReply::Silent => {
            // Until the proxy is dropped, or `SILENT_WAIT` passes. The peer gives up and closes
            // long before; nobody reads that, and the handler ends with the test.
            shared.pause(SILENT_WAIT);
            false
        }
        // The caller shuts the connection down.
        ConnectReply::Close => false,
        ConnectReply::Raw => {
            if send_bytes(stream, ESTABLISHED, index, shared) {
                serve_raw(stream, &script.tunnel, index, shared);
            }
            false
        }
    }
}

/// The connections a test may look at: every one but the fence probes.
fn visible(state: &State) -> Vec<Connection> {
    state
        .connections
        .iter()
        .enumerate()
        .filter(|(index, _)| !state.fences.contains(index))
        .map(|(_, connection)| connection.clone())
        .collect()
}

// ---- the accept loop and one connection ---------------------------------------------------------

fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    loop {
        if shared.lock().stopping {
            return;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                // macOS and the BSDs give an accepted socket its listener's `O_NONBLOCK`, and
                // every handler reads and writes under a timeout, which needs a blocking socket.
                if stream.set_nonblocking(false).is_err() {
                    continue;
                }
                let index = shared.register(peer);
                let shared = Arc::clone(&shared);
                thread::spawn(move || serve_connection(stream, index, &shared));
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                // Nothing waiting. The sleep ends at once when the server is dropped.
                if !shared.pause(ACCEPT_POLL) {
                    return;
                }
            }
            Err(_) => {
                // An aborted handshake, or no descriptors left: do not spin on it.
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

/// Serves one connection until the peer is done: read a head, record it, write its reply, repeat.
fn serve_connection(mut stream: TcpStream, index: usize, shared: &Shared) {
    let _ = stream.set_read_timeout(Some(IDLE_READ));
    let _ = stream.set_write_timeout(Some(shared.write_stall()));
    if let Some(pieces) = &shared.raw {
        serve_raw(&mut stream, pieces, index, shared);
        let _ = stream.shutdown(Shutdown::Both);
        shared.settle(index);
        return;
    }
    let mut carry = Vec::new();
    // A proxy opens every connection with a `CONNECT`; the requests inside its tunnel are served
    // like any other.
    let open = match &shared.proxy {
        Some(script) => serve_connect(&mut stream, &mut carry, script, index, shared),
        None => true,
    };
    if open {
        serve_requests(&mut stream, &mut carry, index, shared);
    }
    let _ = stream.shutdown(Shutdown::Both);
    shared.settle(index);
}

/// Serves requests until the peer is done: read a head, record it, write its reply, repeat.
fn serve_requests(stream: &mut TcpStream, carry: &mut Vec<u8>, index: usize, shared: &Shared) {
    while let Some(head) = read_head(stream, carry) {
        shared.record_request(index, head.clone());
        let reply = shared.reply_for(&head.target);
        let client_closes = head
            .header("connection")
            .is_some_and(|value| value.eq_ignore_ascii_case("close"));
        let written = write_reply(stream, &reply, client_closes, index, shared);
        if !written || client_closes || !reply.leaves_connection_open() {
            break;
        }
    }
}

/// A connection to a raw server: wait for the client's first bytes, write the script, then wait
/// for the peer to close (or for [`IDLE_READ`]), so that the connection stays open the way a
/// server that has more to say would keep it.
fn serve_raw(stream: &mut TcpStream, pieces: &[Piece], index: usize, shared: &Shared) {
    // One read: a TLS `ClientHello` is a few hundred bytes (233 for `ureq`'s rustls, measured
    // 2026-10-02) and goes out in one write, which loopback delivers whole. It is kept before the
    // script is written, so a client that has read the script has a record to read against.
    let mut first_flight = [0u8; 4096];
    let heard = match stream.read(&mut first_flight) {
        Ok(read) if read > 0 => read,
        _ => return,
    };
    shared.record_first_flight(index, &first_flight[..heard]);
    for piece in pieces {
        if !piece.pause_before.is_zero() && !pause_or_cut(shared, index, piece.pause_before) {
            return;
        }
        if !send_bytes(stream, &piece.bytes, index, shared) {
            return;
        }
    }
    let _ = stream.read(&mut first_flight);
}

/// Reads one request head, and the body it announces with `Content-Length`. `carry` holds bytes
/// read past the previous request. `None` when the peer closed, went quiet for [`IDLE_READ`], sent
/// more than [`MAX_HEAD_BYTES`] or the read failed before a whole head arrived; a body cut short
/// is still `Some`, with the bytes that did arrive.
fn read_head(stream: &mut TcpStream, carry: &mut Vec<u8>) -> Option<RequestHead> {
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = find_blank_line(carry) {
            let head: Vec<u8> = carry.drain(..end).collect();
            let mut head = RequestHead::parse(&head);
            let announced = head
                .header("content-length")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0)
                .min(MAX_REQUEST_BODY_BYTES);
            head.body = read_body(stream, carry, announced);
            return Some(head);
        }
        if carry.len() > MAX_HEAD_BYTES {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(read) => carry.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// `announced` bytes of body: what `carry` already holds past the head, then the rest off the
/// stream. Fewer when the peer closed, went quiet for [`IDLE_READ`] or the read failed first.
fn read_body(stream: &mut TcpStream, carry: &mut Vec<u8>, announced: usize) -> Vec<u8> {
    let mut chunk = [0u8; 4096];
    while carry.len() < announced {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => carry.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let body_len = carry.len().min(announced);
    carry.drain(..body_len).collect()
}

/// The end of the first head in `bytes`: the index just past its blank line.
fn find_blank_line(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|start| start + 4)
}

/// Writes `reply`. `false` when it could not be finished (a write failed, or the server was
/// dropped during a pause), in which case the connection is done.
fn write_reply(
    stream: &mut TcpStream,
    reply: &Reply,
    client_closes: bool,
    index: usize,
    shared: &Shared,
) -> bool {
    if !reply.head_delay.is_zero() && !pause_or_cut(shared, index, reply.head_delay) {
        return false;
    }
    let head = reply.head_bytes(client_closes);
    match reply.head_drip {
        Some((slice, pause)) => {
            for (position, part) in head.chunks(slice).enumerate() {
                if position > 0 && !pause_or_cut(shared, index, pause) {
                    return false;
                }
                if !send_bytes(stream, part, index, shared) {
                    return false;
                }
            }
        }
        None => {
            if !send_bytes(stream, &head, index, shared) {
                return false;
            }
        }
    }
    for piece in &reply.pieces {
        if !piece.pause_before.is_zero() && !pause_or_cut(shared, index, piece.pause_before) {
            return false;
        }
        if piece.bytes.is_empty() {
            continue;
        }
        let sent = match reply.framing {
            Framing::Chunked => {
                send_bytes(
                    stream,
                    format!("{:x}\r\n", piece.bytes.len()).as_bytes(),
                    index,
                    shared,
                ) && send_bytes(stream, &piece.bytes, index, shared)
                    && send_bytes(stream, b"\r\n", index, shared)
            }
            Framing::Length | Framing::CloseDelimited => {
                send_bytes(stream, &piece.bytes, index, shared)
            }
        };
        if !sent {
            return false;
        }
    }
    match reply.framing {
        Framing::Chunked => send_bytes(stream, b"0\r\n\r\n", index, shared),
        Framing::Length | Framing::CloseDelimited => true,
    }
}

/// A pause that records the connection as cut short when the server is dropped during it.
fn pause_or_cut(shared: &Shared, index: usize, duration: Duration) -> bool {
    let completed = shared.pause(duration);
    if !completed {
        shared.mark_cut_short(index);
    }
    completed
}

/// Writes all of `bytes`, a slice at a time, counting what the socket accepted. `false`, with the
/// connection marked cut short, when a write fails or stalls for the write timeout: the peer
/// closed, reset or stopped reading.
fn send_bytes(stream: &mut TcpStream, mut bytes: &[u8], index: usize, shared: &Shared) -> bool {
    while !bytes.is_empty() {
        let slice = &bytes[..bytes.len().min(WRITE_SLICE)];
        match stream.write(slice) {
            Ok(0) => {
                shared.mark_cut_short(index);
                return false;
            }
            Ok(written) => {
                shared.add_written(index, written as u64);
                bytes = &bytes[written..];
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => {
                shared.mark_cut_short(index);
                return false;
            }
        }
    }
    true
}

// ---- reading a TLS `ClientHello` ---------------------------------------------------------------

/// A forward-only reader over a slice, whose every read says what it was reading when the bytes
/// ran out. Total: nothing here indexes past the end.
struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize, what: &str) -> Result<&'a [u8], String> {
        if self.bytes.len() < count {
            return Err(format!(
                "truncated: {what} needs {count} bytes and {} are left",
                self.bytes.len()
            ));
        }
        let (taken, rest) = self.bytes.split_at(count);
        self.bytes = rest;
        Ok(taken)
    }

    fn u8(&mut self, what: &str) -> Result<u8, String> {
        Ok(self.take(1, what)?[0])
    }

    fn u16(&mut self, what: &str) -> Result<usize, String> {
        let bytes = self.take(2, what)?;
        Ok(usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
    }

    fn u24(&mut self, what: &str) -> Result<usize, String> {
        let bytes = self.take(3, what)?;
        Ok((usize::from(bytes[0]) << 16) | (usize::from(bytes[1]) << 8) | usize::from(bytes[2]))
    }

    /// The next `count` bytes as a reader of their own.
    fn sub(&mut self, count: usize, what: &str) -> Result<Reader<'a>, String> {
        Ok(Reader {
            bytes: self.take(count, what)?,
        })
    }

    fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// The host name a TLS `ClientHello` asks for in its `server_name` extension (RFC 6066 §3), read
/// off the bytes a raw server kept ([`Connection::first_flight`]). `Ok(Some(name))` when it names
/// one, `Ok(None)` when it has no `server_name` (a client connecting to an IP literal sends none,
/// RFC 6066 §3), and `Err`, saying what was wrong, when the bytes are not one whole `ClientHello`
/// record: a test that reads a hello must not take a truncated one for "no SNI".
pub(crate) fn client_hello_server_name(flight: &[u8]) -> Result<Option<String>, String> {
    let mut bytes = Reader { bytes: flight };
    if bytes.u8("the record type")? != 0x16 {
        return Err("not a handshake record".to_string());
    }
    if bytes.take(2, "the record version")?[0] != 0x03 {
        return Err("not a TLS record version".to_string());
    }
    let record_len = bytes.u16("the record length")?;
    let mut record = bytes.sub(record_len, "the record")?;
    if record.u8("the handshake type")? != 0x01 {
        return Err("not a ClientHello".to_string());
    }
    let hello_len = record.u24("the handshake length")?;
    let mut hello = record.sub(hello_len, "the ClientHello")?;
    hello.take(2, "the client version")?;
    hello.take(32, "the random")?;
    let session_id = usize::from(hello.u8("the session id length")?);
    hello.take(session_id, "the session id")?;
    let suites = hello.u16("the cipher suites length")?;
    hello.take(suites, "the cipher suites")?;
    let compression = usize::from(hello.u8("the compression methods length")?);
    hello.take(compression, "the compression methods")?;
    if hello.is_empty() {
        return Ok(None);
    }
    let extensions_len = hello.u16("the extensions length")?;
    let mut extensions = hello.sub(extensions_len, "the extensions")?;
    while !extensions.is_empty() {
        let kind = extensions.u16("an extension type")?;
        let len = extensions.u16("an extension length")?;
        let mut extension = extensions.sub(len, "an extension")?;
        if kind != 0 {
            continue;
        }
        let list_len = extension.u16("the server name list length")?;
        let mut list = extension.sub(list_len, "the server name list")?;
        while !list.is_empty() {
            let name_type = list.u8("a name type")?;
            let name_len = list.u16("a name length")?;
            let name = list.take(name_len, "a name")?;
            if name_type == 0 {
                return String::from_utf8(name.to_vec())
                    .map(Some)
                    .map_err(|_| "the host name is not UTF-8".to_string());
            }
        }
        return Ok(None);
    }
    Ok(None)
}

// ---- a recorded TLS 1.2 server flight -----------------------------------------------------------

/// A TLS 1.2 server flight, recorded 2026-10-02 for the R1 fix of webfetch.md §3.3 and §11: what
/// `openssl s_server -tls1_2` answered to the `ClientHello` of this crate's TLS client, for a
/// certificate naming `a.test` and signed by the CA of [`TLS12_TEST_CA_PEM`]. Four records, in the
/// order the server sent them, 667 bytes: ServerHello (`TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384`),
/// Certificate (the one leaf), ServerKeyExchange (a signed X25519 key) and ServerHelloDone. Scripted
/// as a raw server's piece ([`TestServer::start_raw`], [`TestProxy::start_raw`]) it is what a live
/// server for `a.test` says first.
///
/// **What a replay proves, and why it is enough.** When rustls has the whole flight, at
/// ServerHelloDone, it checks the certificate chain, then the name, and only then the signature over
/// the key exchange, which is the first thing that depends on the client's random. So a client sent
/// this flight verbatim, with a fresh random of its own every time, refuses it for its certificate
/// or its name exactly as it would a live server's. Only a client that accepts the certificate gets
/// as far as the signature, which no replay can satisfy, and fails there. A test can therefore tell
/// "the certificate was checked" (the error names the issuer or the name) from "nothing was
/// checked" (the handshake goes on, or fails somewhere else).
///
/// **How it was made, so that it can be made again** (OpenSSL 3.6.3). Neither key is committed,
/// and neither is needed: a replay signs nothing. The validity is a hundred years from 2020 on
/// purpose, because a fixture that expires turns every test that uses it into an expiry test on the
/// day it does.
///
/// ```text
/// openssl ecparam -name prime256v1 -genkey -noout -out ca.key
/// openssl req -x509 -new -key ca.key -out ca.pem -sha256 -subj "/CN=hephaestus-fetch test CA" \
///     -not_before 20200101000000Z -not_after 21200101000000Z \
///     -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign
/// openssl ecparam -name prime256v1 -genkey -noout -out leaf.key
/// openssl req -new -key leaf.key -out leaf.csr -subj /CN=a.test
/// printf 'subjectAltName=DNS:a.test\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\n' > leaf.ext
/// openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -sha256 \
///     -not_before 20200101000000Z -not_after 21200101000000Z -extfile leaf.ext
/// openssl s_server -accept 127.0.0.1:PORT -cert leaf.pem -key leaf.key -tls1_2 -www -quiet
/// ```
///
/// and the bytes `s_server` wrote back to `ureq`'s default rustls client, whose `ClientHello` a
/// tap on loopback relayed to it, were saved.
pub(crate) fn tls12_server_flight() -> Vec<u8> {
    [
        TLS12_SERVER_HELLO,
        TLS12_CERTIFICATE,
        TLS12_SERVER_KEY_EXCHANGE,
        TLS12_SERVER_HELLO_DONE,
    ]
    .concat()
}

/// The CA that signed [`tls12_server_flight`]'s leaf, as PEM: what a test that wants the
/// certificate accepted trusts instead of the web roots. Valid 2020-01-01 to 2120-01-01.
pub(crate) const TLS12_TEST_CA_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIIBrjCCAVOgAwIBAgIUVYwbZyBL9+YQz/jHBoPjeUlSLKQwCgYIKoZIzj0EAwIw
IzEhMB8GA1UEAwwYaGVwaGFlc3R1cy1mZXRjaCB0ZXN0IENBMCAXDTIwMDEwMTAw
MDAwMFoYDzIxMjAwMTAxMDAwMDAwWjAjMSEwHwYDVQQDDBhoZXBoYWVzdHVzLWZl
dGNoIHRlc3QgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAT5PQJXN+oaG3vE
I5VfzNYu5DTzZIus3ubi7Ra9F7w3pWofLQ2NvxlMyKBO/MGGjhoGCxx4XgfwCU4h
TKU/qTe6o2MwYTAdBgNVHQ4EFgQUQYMJiKRVIgStn0n5WPj2n0StQ4YwHwYDVR0j
BBgwFoAUQYMJiKRVIgStn0n5WPj2n0StQ4YwDwYDVR0TAQH/BAUwAwEB/zAOBgNV
HQ8BAf8EBAMCAQYwCgYIKoZIzj0EAwIDSQAwRgIhAJo+A6TgZ2QdGkQgPzES60Tk
BPsffIDaf2H1Xb5iuA6bAiEA1Jeu7yBXz2P96QINpEzdlxKGKJVN/1LpBU0r1R4X
wkI=
-----END CERTIFICATE-----
";

/// ServerHello: record 1 of [`tls12_server_flight`], 68 bytes.
const TLS12_SERVER_HELLO: &[u8] = &[
    0x16, 0x03, 0x03, 0x00, 0x3f, 0x02, 0x00, 0x00, 0x3b, 0x03, 0x03, 0x86, 0xb5, 0x7a, 0xf0, 0x72,
    0x92, 0x00, 0x67, 0x40, 0xba, 0xa7, 0x3e, 0x2f, 0x04, 0xdc, 0x9f, 0x8c, 0x2f, 0x04, 0x00, 0xe0,
    0x49, 0xce, 0x38, 0x79, 0x31, 0x6b, 0xa4, 0xf2, 0xe2, 0x92, 0x03, 0x00, 0xc0, 0x2c, 0x00, 0x00,
    0x13, 0xff, 0x01, 0x00, 0x01, 0x00, 0x00, 0x0b, 0x00, 0x02, 0x01, 0x00, 0x00, 0x23, 0x00, 0x00,
    0x00, 0x17, 0x00, 0x00,
];

/// Certificate: record 2, 470 bytes. One certificate: `CN=a.test`, `subjectAltName`
/// `DNS:a.test`, ECDSA P-256, issued by [`TLS12_TEST_CA_PEM`].
const TLS12_CERTIFICATE: &[u8] = &[
    0x16, 0x03, 0x03, 0x01, 0xd1, 0x0b, 0x00, 0x01, 0xcd, 0x00, 0x01, 0xca, 0x00, 0x01, 0xc7, 0x30,
    0x82, 0x01, 0xc3, 0x30, 0x82, 0x01, 0x68, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x5d, 0x80,
    0x25, 0x32, 0x18, 0x1e, 0x41, 0xb3, 0xf0, 0x04, 0xe3, 0xab, 0xe0, 0x03, 0x4e, 0xe0, 0xca, 0x21,
    0x6f, 0x20, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x30, 0x23,
    0x31, 0x21, 0x30, 0x1f, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x18, 0x68, 0x65, 0x70, 0x68, 0x61,
    0x65, 0x73, 0x74, 0x75, 0x73, 0x2d, 0x66, 0x65, 0x74, 0x63, 0x68, 0x20, 0x74, 0x65, 0x73, 0x74,
    0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0d, 0x32, 0x30, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30,
    0x30, 0x30, 0x30, 0x5a, 0x18, 0x0f, 0x32, 0x31, 0x32, 0x30, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30,
    0x30, 0x30, 0x30, 0x30, 0x5a, 0x30, 0x11, 0x31, 0x0f, 0x30, 0x0d, 0x06, 0x03, 0x55, 0x04, 0x03,
    0x0c, 0x06, 0x61, 0x2e, 0x74, 0x65, 0x73, 0x74, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86,
    0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03,
    0x42, 0x00, 0x04, 0xe4, 0x13, 0x5d, 0x93, 0x90, 0xa1, 0x15, 0xd2, 0xf1, 0x76, 0xa0, 0xf9, 0x2f,
    0xcb, 0xd2, 0xbb, 0xbc, 0x00, 0xed, 0xeb, 0x5c, 0x5d, 0xe5, 0xd4, 0x36, 0xe1, 0xe1, 0xae, 0x63,
    0x87, 0xa2, 0x68, 0x91, 0x26, 0x3f, 0x6b, 0x40, 0xa8, 0x2a, 0x57, 0xc0, 0x7e, 0xfe, 0x3d, 0xee,
    0x73, 0x84, 0x09, 0x4a, 0x90, 0x67, 0x51, 0xf8, 0xc4, 0x1f, 0x4b, 0xbc, 0xa9, 0x45, 0x63, 0x66,
    0x8c, 0xed, 0xf8, 0xa3, 0x81, 0x89, 0x30, 0x81, 0x86, 0x30, 0x11, 0x06, 0x03, 0x55, 0x1d, 0x11,
    0x04, 0x0a, 0x30, 0x08, 0x82, 0x06, 0x61, 0x2e, 0x74, 0x65, 0x73, 0x74, 0x30, 0x0c, 0x06, 0x03,
    0x55, 0x1d, 0x13, 0x01, 0x01, 0xff, 0x04, 0x02, 0x30, 0x00, 0x30, 0x0e, 0x06, 0x03, 0x55, 0x1d,
    0x0f, 0x01, 0x01, 0xff, 0x04, 0x04, 0x03, 0x02, 0x07, 0x80, 0x30, 0x13, 0x06, 0x03, 0x55, 0x1d,
    0x25, 0x04, 0x0c, 0x30, 0x0a, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x30,
    0x1d, 0x06, 0x03, 0x55, 0x1d, 0x0e, 0x04, 0x16, 0x04, 0x14, 0x91, 0xde, 0x19, 0x5e, 0x46, 0xbd,
    0xba, 0x10, 0x48, 0xd4, 0xa2, 0x74, 0xe5, 0xde, 0x0a, 0xd3, 0xfa, 0xbf, 0x7c, 0x30, 0x30, 0x1f,
    0x06, 0x03, 0x55, 0x1d, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80, 0x14, 0x41, 0x83, 0x09, 0x88, 0xa4,
    0x55, 0x22, 0x04, 0xad, 0x9f, 0x49, 0xf9, 0x58, 0xf8, 0xf6, 0x9f, 0x44, 0xad, 0x43, 0x86, 0x30,
    0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x03, 0x49, 0x00, 0x30, 0x46,
    0x02, 0x21, 0x00, 0xa3, 0xd5, 0x00, 0x0a, 0x40, 0x83, 0xc8, 0xcf, 0x21, 0xaa, 0x8d, 0xa5, 0x57,
    0x98, 0xd4, 0x84, 0xb9, 0xb6, 0xaa, 0xd6, 0x10, 0x55, 0x81, 0x68, 0xbf, 0xdb, 0xd1, 0xec, 0x39,
    0x01, 0xc8, 0xaf, 0x02, 0x21, 0x00, 0xeb, 0xfc, 0xea, 0xed, 0x9f, 0xf9, 0x19, 0x29, 0xb3, 0xb3,
    0xb9, 0x75, 0x2c, 0xd5, 0x65, 0xd7, 0x8e, 0x85, 0x66, 0xc7, 0x91, 0x30, 0xfe, 0x7e, 0x5f, 0xf2,
    0xd9, 0x3b, 0xef, 0x40, 0x29, 0x89,
];

/// ServerKeyExchange: record 3, 120 bytes. An X25519 key and a signature over it that
/// only the client it was made for can verify, which is why a replay fails here and nowhere earlier.
const TLS12_SERVER_KEY_EXCHANGE: &[u8] = &[
    0x16, 0x03, 0x03, 0x00, 0x73, 0x0c, 0x00, 0x00, 0x6f, 0x03, 0x00, 0x1d, 0x20, 0x58, 0x2d, 0x1a,
    0x13, 0x44, 0xc8, 0xa0, 0x4b, 0x0b, 0xaf, 0x92, 0x57, 0x50, 0x44, 0x9b, 0xc3, 0x65, 0x1e, 0xd5,
    0x24, 0x67, 0x70, 0xb7, 0x6c, 0x9c, 0xbc, 0x25, 0x7f, 0x22, 0x6a, 0xd4, 0x7d, 0x05, 0x03, 0x00,
    0x47, 0x30, 0x45, 0x02, 0x20, 0x55, 0x22, 0xb0, 0x52, 0x8b, 0xfe, 0xe0, 0xcd, 0x20, 0xa8, 0xef,
    0x22, 0xc0, 0xd3, 0x28, 0xe6, 0x90, 0x67, 0x02, 0xb1, 0x3f, 0xec, 0xad, 0x80, 0x86, 0x82, 0x14,
    0x5f, 0x93, 0x63, 0x04, 0x26, 0x02, 0x21, 0x00, 0xaa, 0xad, 0x06, 0xbe, 0xbe, 0x76, 0x69, 0xbd,
    0x13, 0x0a, 0x78, 0x96, 0xbc, 0xda, 0x74, 0xd5, 0xf3, 0x65, 0xf4, 0x92, 0x01, 0x20, 0x27, 0xb9,
    0x11, 0x8f, 0xde, 0x38, 0x31, 0x3f, 0xe2, 0xcf,
];

/// ServerHelloDone: record 4, 9 bytes.
const TLS12_SERVER_HELLO_DONE: &[u8] = &[0x16, 0x03, 0x03, 0x00, 0x04, 0x0e, 0x00, 0x00, 0x00];

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain-socket client for testing the server itself, with no HTTP library between: sends
    /// `GET target` with `Connection: close` and reads to the end.
    fn raw_get(addr: SocketAddr, target: &str) -> Vec<u8> {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream
            .write_all(
                format!("GET {target} HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n").as_bytes(),
            )
            .expect("send the request");
        let mut response = Vec::new();
        stream
            .read_to_end(&mut response)
            .expect("read the response");
        response
    }

    /// The head text and the body of a response read whole.
    fn split_response(response: &[u8]) -> (String, Vec<u8>) {
        let end = find_blank_line(response).expect("a response head");
        (
            String::from_utf8_lossy(&response[..end]).into_owned(),
            response[end..].to_vec(),
        )
    }

    /// Reads from `stream` until its response head is complete, returning the head and whatever
    /// body bytes came with it.
    fn read_response_head(stream: &mut TcpStream) -> (String, Vec<u8>) {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(end) = find_blank_line(&buffer) {
                return (
                    String::from_utf8_lossy(&buffer[..end]).into_owned(),
                    buffer[end..].to_vec(),
                );
            }
            let read = stream.read(&mut chunk).expect("read the head");
            assert!(read > 0, "the server closed before a full head");
            buffer.extend_from_slice(&chunk[..read]);
        }
    }

    fn send_get(stream: &mut TcpStream, target: &str, extra: &str) {
        stream
            .write_all(format!("GET {target} HTTP/1.1\r\nHost: t\r\n{extra}\r\n").as_bytes())
            .expect("send the request");
    }

    #[test]
    fn serves_a_scripted_reply_and_records_the_request_head() {
        let server = TestServer::start(vec![(
            "/hello",
            Reply::text(200, "text/plain", "hi there").header("X-Scripted", "yes"),
        )]);

        let response = raw_get(server.addr(), "/hello?q=1");
        let (head, body) = split_response(&response);
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        assert!(head.contains("Content-Type: text/plain\r\n"), "{head}");
        assert!(head.contains("X-Scripted: yes\r\n"), "{head}");
        assert!(head.contains("Content-Length: 8\r\n"), "{head}");
        assert_eq!(body, b"hi there");

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].target, "/hello?q=1");
        assert_eq!(
            requests[0].header("HOST"),
            Some("t"),
            "case-insensitive lookup"
        );
        assert_eq!(requests[0].header("connection"), Some("close"));
        assert_eq!(requests[0].header("cookie"), None);
        assert_eq!(requests[0].header_names(), ["host", "connection"]);
        assert!(requests[0].raw.ends_with("\r\n\r\n"));
    }

    /// A request that announces a body with `Content-Length` has it read whole and recorded with
    /// its head, whether the bytes came with the head or after it, and the reply waits for all of
    /// them: a key-bearing POST's JSON is what a test of `Fetcher::post_json` asserts on. A head
    /// that announces none (every `GET`) records an empty body.
    #[test]
    fn a_posts_body_is_read_whole_and_recorded_with_its_head() {
        let server = TestServer::start(vec![(
            "/search",
            Reply::text(200, "application/json", "{}"),
        )]);
        let body = br#"{"query":"rust","max_results":5}"#;
        let head = format!(
            "POST /search HTTP/1.1\r\nHost: t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let (first, second) = body.split_at(10);
        let mut stream = TcpStream::connect(server.addr()).expect("connect");
        // The head with the first ten bytes of the body in one write, the rest a moment later: the
        // server must read the remainder off the socket, not only what arrived with the head.
        stream
            .write_all(&[head.as_bytes(), first].concat())
            .expect("send the head");
        thread::sleep(Duration::from_millis(100));
        stream.write_all(second).expect("send the rest");
        let mut response = Vec::new();
        stream
            .read_to_end(&mut response)
            .expect("read the response");
        assert!(
            String::from_utf8_lossy(&response).starts_with("HTTP/1.1 200 OK\r\n"),
            "{response:?}"
        );

        raw_get(server.addr(), "/search");

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].body, body);
        assert_eq!(requests[1].method, "GET");
        assert!(requests[1].body.is_empty(), "a GET announces no body");
    }

    #[test]
    fn an_unscripted_path_is_a_recorded_404() {
        let server = TestServer::start(vec![("/known", Reply::new(200))]);

        let (head, body) = split_response(&raw_get(server.addr(), "/unknown"));

        assert!(head.starts_with("HTTP/1.1 404 Not Found\r\n"), "{head}");
        assert_eq!(body, b"not found");
        assert_eq!(server.requests()[0].target, "/unknown");
    }

    #[test]
    fn records_every_connection_with_the_requests_read_on_it() {
        let server = TestServer::start(vec![("/a", Reply::new(204)), ("/b", Reply::new(204))]);

        // Connection one is kept alive for two requests; connection two makes one.
        let mut first = TcpStream::connect(server.addr()).expect("connect");
        send_get(&mut first, "/a", "");
        read_response_head(&mut first);
        send_get(&mut first, "/b", "");
        read_response_head(&mut first);
        let mut second = TcpStream::connect(server.addr()).expect("connect");
        send_get(&mut second, "/a", "");
        read_response_head(&mut second);

        let connections = server.connections();
        assert_eq!(connections.len(), 2);
        let targets = |connection: &Connection| -> Vec<String> {
            connection
                .requests
                .iter()
                .map(|head| head.target.clone())
                .collect()
        };
        assert_eq!(targets(&connections[0]), ["/a", "/b"]);
        assert_eq!(targets(&connections[1]), ["/a"]);
        assert_eq!(
            connections[0].peer,
            first.local_addr().expect("local address")
        );
        assert_eq!(
            connections[1].peer,
            second.local_addr().expect("local address")
        );
        let all: Vec<String> = server
            .requests()
            .iter()
            .map(|head| head.target.clone())
            .collect();
        assert_eq!(all, ["/a", "/b", "/a"], "arrival order across connections");
    }

    #[test]
    fn a_server_nothing_connected_to_reports_no_connection_and_no_request() {
        let server = TestServer::start(vec![]);

        // The fence probe connects, and is left out of every view.
        assert!(server.connections().is_empty());
        assert!(server.connections_settled().is_empty());
        assert!(server.requests().is_empty());
        // A second look still counts none: probes do not accumulate into the views.
        assert!(server.connections().is_empty());
    }

    #[test]
    fn a_connection_the_accept_thread_has_not_reached_yet_is_still_counted() {
        let server = TestServer::start(vec![]);

        // Connected, nothing sent. Without the fence this races the accept thread; with it the
        // answer is always one.
        let _client = TcpStream::connect(server.addr()).expect("connect");
        let connections = server.connections();

        assert_eq!(connections.len(), 1);
        assert!(connections[0].requests.is_empty());
    }

    #[test]
    fn records_an_unfinished_write_when_the_peer_closes_mid_body() {
        let body = vec![b'x'; 8_000_000];
        let server = TestServer::start(vec![(
            "/big",
            Reply::text(200, "application/octet-stream", body.clone()),
        )]);

        let mut client = TcpStream::connect(server.addr()).expect("connect");
        send_get(&mut client, "/big", "");
        let (head, so_far) = read_response_head(&mut client);
        assert!(head.contains("Content-Length: 8000000\r\n"), "{head}");
        // Read a little of the body, then close with the rest unread: the client "decided".
        let mut chunk = [0u8; 1000];
        let read = client.read(&mut chunk).expect("read some body");
        assert!(read > 0 || !so_far.is_empty(), "no body byte arrived");
        drop(client);

        let connections = server.connections_settled();
        assert_eq!(connections.len(), 1);
        let connection = &connections[0];
        assert!(connection.settled);
        assert!(
            connection.cut_short,
            "the 8 MB write must have been interrupted"
        );
        assert!(connection.bytes_written > 0);
        let total = head.len() as u64 + 8_000_000;
        assert!(
            connection.bytes_written < total,
            "wrote {} of {total} bytes",
            connection.bytes_written
        );
    }

    #[test]
    fn records_a_finished_write_when_the_peer_reads_it_all() {
        let server = TestServer::start(vec![(
            "/small",
            Reply::text(200, "text/plain", vec![b'y'; 5000]),
        )]);

        let response = raw_get(server.addr(), "/small");

        let connections = server.connections_settled();
        assert_eq!(connections.len(), 1);
        assert!(connections[0].settled);
        assert!(!connections[0].cut_short);
        assert_eq!(connections[0].bytes_written, response.len() as u64);
    }

    #[test]
    fn a_peer_that_stops_reading_is_cut_short_by_the_write_stall_timeout() {
        let server = TestServer::start(vec![(
            "/big",
            Reply::text(200, "application/octet-stream", vec![b'z'; 8_000_000]),
        )])
        .write_stall(Duration::from_millis(300));

        // The client asks, reads nothing and keeps the socket open: the server's write fills the
        // buffers and blocks, and only the write timeout can end it.
        let mut client = TcpStream::connect(server.addr()).expect("connect");
        send_get(&mut client, "/big", "");
        let started = Instant::now();
        let connections = server.connections_settled();

        assert_eq!(connections.len(), 1);
        assert!(connections[0].settled);
        assert!(connections[0].cut_short);
        assert!(connections[0].bytes_written < 8_000_000);
        assert!(started.elapsed() < Duration::from_secs(10));
        drop(client);
    }

    #[test]
    fn chunked_framing_writes_one_chunk_per_piece_and_a_terminator() {
        let server = TestServer::start(vec![(
            "/c",
            Reply::new(200)
                .framing(Framing::Chunked)
                .header("Content-Type", "text/plain")
                .piece("hello ")
                .piece("world"),
        )]);

        let (head, body) = split_response(&raw_get(server.addr(), "/c"));

        assert!(head.contains("Transfer-Encoding: chunked\r\n"), "{head}");
        assert!(!head.contains("Content-Length"), "{head}");
        assert_eq!(body, b"6\r\nhello \r\n5\r\nworld\r\n0\r\n\r\n");
    }

    #[test]
    fn close_delimited_framing_has_no_length_and_ends_with_the_connection() {
        let server = TestServer::start(vec![(
            "/d",
            Reply::new(200)
                .framing(Framing::CloseDelimited)
                .piece("abc")
                .piece("def"),
        )]);

        // No `Connection: close` in the request: the reply itself closes.
        let mut client = TcpStream::connect(server.addr()).expect("connect");
        send_get(&mut client, "/d", "");
        let mut everything = Vec::new();
        client
            .read_to_end(&mut everything)
            .expect("read to the close");
        let (head, body) = split_response(&everything);

        assert!(head.contains("Connection: close\r\n"), "{head}");
        assert!(!head.contains("Content-Length"), "{head}");
        assert_eq!(body, b"abcdef");
    }

    #[test]
    fn a_declared_length_is_sent_as_scripted_and_the_connection_closes_when_short() {
        let server = TestServer::start(vec![(
            "/short",
            Reply::new(200).declare_length(6_000_000).piece("only this"),
        )]);

        let mut client = TcpStream::connect(server.addr()).expect("connect");
        send_get(&mut client, "/short", "");
        let mut everything = Vec::new();
        client
            .read_to_end(&mut everything)
            .expect("read to the close");
        let (head, body) = split_response(&everything);

        assert!(head.contains("Content-Length: 6000000\r\n"), "{head}");
        assert_eq!(body, b"only this");
    }

    #[test]
    fn a_scripted_content_length_header_replaces_the_computed_one() {
        let server = TestServer::start(vec![(
            "/l",
            Reply::new(200).header("content-length", "3").piece("abc"),
        )]);

        let (head, body) = split_response(&raw_get(server.addr(), "/l"));

        assert_eq!(
            head.matches("ontent-").count(),
            1,
            "one length header: {head}"
        );
        assert_eq!(body, b"abc");
    }

    #[test]
    fn pauses_delay_the_pieces_they_precede() {
        let server = TestServer::start(vec![(
            "/slow",
            Reply::new(200)
                .framing(Framing::CloseDelimited)
                .piece("first")
                .pause(Duration::from_millis(250))
                .piece("second"),
        )]);

        let mut client = TcpStream::connect(server.addr()).expect("connect");
        // Measured from before the request is sent, so the bound is strict however the client
        // thread is scheduled: the server's pause cannot begin before the request arrives.
        let sent = Instant::now();
        send_get(&mut client, "/slow", "");
        let (_, early) = read_response_head(&mut client);
        let mut rest = early;
        client.read_to_end(&mut rest).expect("read to the close");

        assert_eq!(rest, b"firstsecond");
        // `first` was already on the wire; only `second` waited, for the pause.
        assert!(
            sent.elapsed() >= Duration::from_millis(250),
            "the pause was {:?}",
            sent.elapsed()
        );
    }

    #[test]
    fn a_delayed_head_and_a_dripped_head_arrive_late_and_in_slices() {
        let server = TestServer::start(vec![
            (
                "/late",
                Reply::new(204).delay_head(Duration::from_millis(250)),
            ),
            (
                "/drip",
                Reply::new(204).drip_head(10, Duration::from_millis(60)),
            ),
        ]);

        let started = Instant::now();
        let (late, _) = split_response(&raw_get(server.addr(), "/late"));
        assert!(started.elapsed() >= Duration::from_millis(200));
        assert!(late.starts_with("HTTP/1.1 204"), "{late}");

        let started = Instant::now();
        let (drip, _) = split_response(&raw_get(server.addr(), "/drip"));
        // `HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n` is over six
        // slices of ten bytes, so at least five pauses of 60 ms.
        assert!(started.elapsed() >= Duration::from_millis(250));
        assert!(drip.starts_with("HTTP/1.1 204 No Content\r\n"), "{drip}");
    }

    #[test]
    fn dropping_the_server_ends_a_pause_and_closes_the_connection() {
        let server = TestServer::start(vec![(
            "/forever",
            Reply::new(200)
                .framing(Framing::CloseDelimited)
                .piece("start")
                .pause(Duration::from_secs(60))
                .piece("never"),
        )]);
        let mut client = TcpStream::connect(server.addr()).expect("connect");
        send_get(&mut client, "/forever", "");
        read_response_head(&mut client);

        let started = Instant::now();
        drop(server);
        let mut rest = Vec::new();
        let _ = client.read_to_end(&mut rest);

        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the 60 s pause was not interrupted"
        );
        assert!(!rest.ends_with(b"never"));
    }

    #[test]
    fn a_request_for_connection_close_is_answered_and_then_closed() {
        let server = TestServer::start(vec![("/x", Reply::new(204))]);

        let (head, _) = split_response(&raw_get(server.addr(), "/x"));

        assert!(head.contains("Connection: close\r\n"), "{head}");
        let connections = server.connections_settled();
        assert!(connections[0].settled);
        assert!(!connections[0].cut_short);
    }

    #[test]
    fn a_raw_server_waits_for_the_first_bytes_then_writes_its_script_in_pieces() {
        let server = TestServer::start_raw(vec![
            (Duration::ZERO, b"first".to_vec()),
            (Duration::from_millis(250), b"second".to_vec()),
        ]);

        let mut client = TcpStream::connect(server.addr()).expect("connect");
        // Nothing is written until the client has spoken: the server is waiting for a ClientHello.
        client
            .set_read_timeout(Some(Duration::from_millis(150)))
            .expect("set a read timeout");
        let mut early = [0u8; 16];
        assert!(
            client.read(&mut early).is_err(),
            "the server wrote before the client spoke"
        );

        client
            .set_read_timeout(None)
            .expect("clear the read timeout");
        let spoke = Instant::now();
        client.write_all(b"hello").expect("send the first flight");
        let mut got = [0u8; 5];
        client.read_exact(&mut got).expect("the first piece");
        assert_eq!(&got, b"first");
        let mut late = [0u8; 6];
        client.read_exact(&mut late).expect("the second piece");
        assert_eq!(&late, b"second");
        assert!(
            spoke.elapsed() >= Duration::from_millis(200),
            "the second piece came after its pause: {:?}",
            spoke.elapsed()
        );

        // A raw connection records no HTTP request, and the bytes written are counted.
        drop(client);
        let connections = server.connections_settled();
        assert_eq!(connections.len(), 1);
        assert!(connections[0].requests.is_empty());
        assert_eq!(connections[0].bytes_written, 11);
        assert!(!connections[0].cut_short);
    }

    #[test]
    fn start_with_hands_the_script_the_servers_own_address() {
        let server = TestServer::start_with(|addr| {
            vec![(
                "/go".to_string(),
                Reply::redirect(302, &format!("http://b.test:{}/there", addr.port())),
            )]
        });

        let (head, _) = split_response(&raw_get(server.addr(), "/go"));

        assert!(
            head.contains(&format!(
                "Location: http://b.test:{}/there\r\n",
                server.addr().port()
            )),
            "{head}"
        );
        assert!(head.starts_with("HTTP/1.1 302 Found\r\n"), "{head}");
    }

    #[test]
    fn url_names_the_host_a_request_is_for_on_the_servers_port() {
        let server = TestServer::start(vec![]);

        let url = server.url("a.test", "/p?q=1");

        assert_eq!(
            url.as_string(),
            format!("http://a.test:{}/p?q=1", server.addr().port())
        );
        assert_eq!(url.port(), server.addr().port());
    }

    // ---- the fake CONNECT proxy ---------------------------------------------------------------

    /// `CONNECT target` as a client sends it, with the `Host` header `ureq` adds.
    fn send_connect(stream: &mut TcpStream, target: &str) {
        stream
            .write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
            .expect("send the CONNECT");
    }

    #[test]
    fn a_fake_proxy_answers_connect_with_200_then_serves_the_inner_request_itself() {
        let proxy = TestProxy::start(
            ConnectReply::Established,
            vec![("/p", Reply::text(200, "text/plain", "inner"))],
        );

        let mut client = TcpStream::connect(proxy.addr()).expect("connect");
        send_connect(&mut client, "a.test:80");
        let (tunnel, early) = read_response_head(&mut client);
        assert!(tunnel.starts_with("HTTP/1.1 200 "), "{tunnel}");
        assert!(early.is_empty(), "nothing follows the 200 until asked");
        send_get(&mut client, "/p", "Connection: close\r\n");
        let mut everything = Vec::new();
        client
            .read_to_end(&mut everything)
            .expect("read to the close");
        let (head, body) = split_response(&everything);

        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        assert!(head.contains("Content-Type: text/plain\r\n"), "{head}");
        assert_eq!(body, b"inner");
    }

    #[test]
    fn a_fake_proxy_records_the_connect_and_the_inner_request_on_one_connection() {
        let proxy = TestProxy::start(ConnectReply::Established, vec![("/p", Reply::new(204))]);

        let mut client = TcpStream::connect(proxy.addr()).expect("connect");
        send_connect(&mut client, "a.test:80");
        read_response_head(&mut client);
        send_get(&mut client, "/p", "");
        read_response_head(&mut client);

        let connections = proxy.connections();
        assert_eq!(connections.len(), 1, "one connection carries both");
        let heads = &connections[0].requests;
        assert_eq!(heads.len(), 2);
        assert_eq!(heads[0].method, "CONNECT");
        assert_eq!(heads[0].target, "a.test:80");
        assert_eq!(heads[0].header("host"), Some("a.test:80"));
        assert_eq!(heads[1].method, "GET");
        assert_eq!(heads[1].target, "/p", "origin form inside the tunnel");
        assert_eq!(proxy.requests().len(), 2);
        let connects = proxy.connects();
        assert_eq!(connects.len(), 1, "the CONNECTs alone");
        assert_eq!(connects[0].target, "a.test:80");
    }

    /// The tunnel is a connection like any other: it stays open for the next request.
    #[test]
    fn a_fake_proxy_keeps_its_tunnel_open_for_a_second_inner_request_and_404s_an_unscripted_path() {
        let proxy = TestProxy::start(ConnectReply::Established, vec![("/known", Reply::new(204))]);

        let mut client = TcpStream::connect(proxy.addr()).expect("connect");
        send_connect(&mut client, "a.test:80");
        read_response_head(&mut client);
        send_get(&mut client, "/known", "");
        let (first, _) = read_response_head(&mut client);
        send_get(&mut client, "/unknown", "");
        let (second, _) = read_response_head(&mut client);

        assert!(first.starts_with("HTTP/1.1 204 "), "{first}");
        assert!(second.starts_with("HTTP/1.1 404 Not Found\r\n"), "{second}");
        assert_eq!(proxy.connections().len(), 1);
        assert_eq!(proxy.requests().len(), 3);
    }

    #[test]
    fn a_fake_proxy_answers_a_refusing_status_with_no_body_and_closes() {
        let proxy = TestProxy::start(ConnectReply::Refused(403), vec![("/p", Reply::new(204))]);

        let mut client = TcpStream::connect(proxy.addr()).expect("connect");
        send_connect(&mut client, "a.test:80");
        let mut everything = Vec::new();
        client
            .read_to_end(&mut everything)
            .expect("read to the close");
        let (head, body) = split_response(&everything);

        assert!(head.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{head}");
        assert!(head.contains("Content-Length: 0\r\n"), "{head}");
        assert!(body.is_empty());
        assert_eq!(proxy.connects().len(), 1, "the refused CONNECT is recorded");
        assert_eq!(proxy.requests().len(), 1, "and nothing was served after it");
    }

    #[test]
    fn a_silent_fake_proxy_records_the_connect_and_never_answers_it() {
        let proxy = TestProxy::start(ConnectReply::Silent, vec![]);

        let mut client = TcpStream::connect(proxy.addr()).expect("connect");
        client
            .set_read_timeout(Some(Duration::from_millis(300)))
            .expect("set a read timeout");
        send_connect(&mut client, "a.test:80");
        let mut answer = [0u8; 64];
        let read = client.read(&mut answer);

        assert!(
            read.is_err(),
            "the proxy answered, or closed: {read:?} {:?}",
            &answer[..read.as_ref().copied().unwrap_or(0)]
        );
        // The handler records the head before it goes quiet, but on its own thread: wait for it.
        let deadline = Instant::now() + Duration::from_secs(10);
        while proxy.connects().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(proxy.connects().len(), 1);
        drop(client);
    }

    #[test]
    fn a_closing_fake_proxy_records_the_connect_and_closes_without_a_word() {
        let proxy = TestProxy::start(ConnectReply::Close, vec![]);

        let mut client = TcpStream::connect(proxy.addr()).expect("connect");
        send_connect(&mut client, "a.test:80");
        let mut everything = Vec::new();
        client
            .read_to_end(&mut everything)
            .expect("read to the close");

        assert!(
            everything.is_empty(),
            "{:?}",
            String::from_utf8_lossy(&everything)
        );
        assert_eq!(proxy.connects().len(), 1);
        let connections = proxy.connections_settled();
        assert_eq!(connections.len(), 1);
        assert_eq!(connections[0].bytes_written, 0);
    }

    /// The tunnel of a raw proxy speaks no HTTP: after the `200` it waits for the client's first
    /// bytes, answers with its script, and the one HTTP request it ever saw is the `CONNECT`.
    #[test]
    fn a_raw_tunnel_waits_for_the_first_bytes_after_the_200_and_answers_with_its_script() {
        const FIRST: &[u8] = b"scripted ";
        const SECOND: &[u8] = b"tunnel bytes";
        let proxy = TestProxy::start_raw(vec![
            (Duration::ZERO, FIRST.to_vec()),
            (Duration::from_millis(250), SECOND.to_vec()),
        ]);

        let mut client = TcpStream::connect(proxy.addr()).expect("connect");
        send_connect(&mut client, "a.test:443");
        let (tunnel, early) = read_response_head(&mut client);
        assert!(tunnel.starts_with("HTTP/1.1 200 "), "{tunnel}");
        assert!(early.is_empty());
        // Nothing more is written until the client has spoken: the proxy is waiting for a hello.
        client
            .set_read_timeout(Some(Duration::from_millis(150)))
            .expect("set a read timeout");
        let mut quiet = [0u8; 16];
        assert!(
            client.read(&mut quiet).is_err(),
            "the tunnel spoke before the client did"
        );
        client
            .set_read_timeout(None)
            .expect("clear the read timeout");
        let spoke = Instant::now();
        client
            .write_all(b"\x16\x03\x01 not really a hello")
            .expect("send the first flight");
        let mut answer = vec![0u8; FIRST.len() + SECOND.len()];
        client.read_exact(&mut answer).expect("the scripted bytes");
        assert_eq!(answer, b"scripted tunnel bytes");
        assert!(
            spoke.elapsed() >= Duration::from_millis(200),
            "the second piece came after its pause: {:?}",
            spoke.elapsed()
        );
        drop(client);

        let connections = proxy.connections_settled();
        assert_eq!(connections.len(), 1);
        assert_eq!(
            connections[0].requests.len(),
            1,
            "only the CONNECT is an HTTP request"
        );
        assert_eq!(connections[0].requests[0].target, "a.test:443");
        assert_eq!(
            connections[0].bytes_written,
            (ESTABLISHED.len() + FIRST.len() + SECOND.len()) as u64,
            "the 200, then the script"
        );
        assert!(!connections[0].cut_short);
    }

    #[test]
    fn a_fake_proxy_nothing_connected_to_reports_no_connection_and_no_connect() {
        let proxy = TestProxy::start(ConnectReply::Established, vec![]);

        assert!(proxy.connections().is_empty());
        assert!(proxy.connects().is_empty());
        assert!(proxy.requests().is_empty());
    }

    // ---- what a raw server heard (R1 fix, 2026-10-02) ----------------------------------------

    #[test]
    fn a_raw_server_keeps_the_first_flight_the_client_sent() {
        let server = TestServer::start_raw(vec![(Duration::ZERO, b"reply".to_vec())]);

        let mut client = TcpStream::connect(server.addr()).expect("connect");
        client.write_all(b"the first flight").expect("send it");
        let mut reply = [0u8; 5];
        client.read_exact(&mut reply).expect("the script");
        drop(client);

        let connections = server.connections_settled();
        assert_eq!(connections.len(), 1);
        assert_eq!(connections[0].first_flight, b"the first flight");
        assert!(
            connections[0].requests.is_empty(),
            "a raw server reads no HTTP"
        );
    }

    /// Inside a raw tunnel the first flight is what the client says after the `200`, not the
    /// `CONNECT` the tunnel was opened with, which is a request head of its own.
    #[test]
    fn a_raw_tunnel_keeps_the_first_flight_sent_after_the_200_and_not_the_connect() {
        let proxy = TestProxy::start_raw(vec![(Duration::ZERO, b"ok".to_vec())]);

        let mut client = TcpStream::connect(proxy.addr()).expect("connect");
        send_connect(&mut client, "a.test:443");
        read_response_head(&mut client);
        client
            .write_all(b"\x16\x03\x01 inside the tunnel")
            .expect("send the first flight");
        let mut reply = [0u8; 2];
        client.read_exact(&mut reply).expect("the script");
        drop(client);

        let connections = proxy.connections_settled();
        assert_eq!(connections.len(), 1);
        assert_eq!(
            connections[0].first_flight,
            b"\x16\x03\x01 inside the tunnel"
        );
        assert_eq!(connections[0].requests[0].target, "a.test:443");
    }

    #[test]
    fn an_http_script_server_keeps_no_first_flight() {
        let server = TestServer::start(vec![("/x", Reply::new(204))]);

        raw_get(server.addr(), "/x");

        let connections = server.connections_settled();
        assert_eq!(connections.len(), 1);
        assert!(connections[0].first_flight.is_empty());
    }

    // ---- reading a ClientHello ---------------------------------------------------------------

    /// A `ClientHello` record laid out as RFC 8446 §4.1.2 has it, with these extensions (type, body)
    /// in this order, or none of the extension block at all for `None`.
    fn client_hello(extensions: Option<&[(u16, Vec<u8>)]>) -> Vec<u8> {
        let mut hello = vec![0x03, 0x03];
        hello.extend([0x11; 32]);
        hello.push(32);
        hello.extend([0x22; 32]);
        hello.extend([0x00, 0x04, 0x13, 0x01, 0x13, 0x02]);
        hello.extend([0x01, 0x00]);
        if let Some(extensions) = extensions {
            let mut block = Vec::new();
            for (kind, body) in extensions {
                block.extend(kind.to_be_bytes());
                block.extend(
                    u16::try_from(body.len())
                        .expect("a short body")
                        .to_be_bytes(),
                );
                block.extend(body);
            }
            hello.extend(
                u16::try_from(block.len())
                    .expect("a short block")
                    .to_be_bytes(),
            );
            hello.extend(block);
        }
        let mut handshake = vec![0x01];
        handshake.extend(
            &u32::try_from(hello.len())
                .expect("a short hello")
                .to_be_bytes()[1..],
        );
        handshake.extend(hello);
        let mut record = vec![0x16, 0x03, 0x01];
        record.extend(
            u16::try_from(handshake.len())
                .expect("a short record")
                .to_be_bytes(),
        );
        record.extend(handshake);
        record
    }

    /// The `server_name` extension (RFC 6066 §3) naming one host.
    fn server_name(host: &str) -> (u16, Vec<u8>) {
        let mut entry = vec![0x00];
        entry.extend(
            u16::try_from(host.len())
                .expect("a short name")
                .to_be_bytes(),
        );
        entry.extend(host.as_bytes());
        let mut body = u16::try_from(entry.len())
            .expect("a short entry")
            .to_be_bytes()
            .to_vec();
        body.extend(entry);
        (0, body)
    }

    #[test]
    fn a_client_hello_names_its_host_wherever_the_extension_sits() {
        let groups = (10, vec![0x00, 0x02, 0x00, 0x1d]);
        let alpn = (16, vec![0x00, 0x03, 0x02, b'h', b'2']);
        for extensions in [
            vec![server_name("www.example.test")],
            vec![groups.clone(), server_name("www.example.test")],
            vec![
                groups.clone(),
                server_name("www.example.test"),
                alpn.clone(),
            ],
        ] {
            assert_eq!(
                client_hello_server_name(&client_hello(Some(&extensions))),
                Ok(Some("www.example.test".to_string())),
                "{extensions:?}"
            );
        }
    }

    /// No SNI is an answer, not an error: a client connecting to an IP literal sends none.
    #[test]
    fn a_client_hello_without_a_server_name_has_none_and_that_is_not_an_error() {
        let groups = (10, vec![0x00, 0x02, 0x00, 0x1d]);
        assert_eq!(client_hello_server_name(&client_hello(None)), Ok(None));
        assert_eq!(client_hello_server_name(&client_hello(Some(&[]))), Ok(None));
        assert_eq!(
            client_hello_server_name(&client_hello(Some(&[groups]))),
            Ok(None)
        );
    }

    #[test]
    fn bytes_that_are_not_one_whole_client_hello_are_an_error_and_never_no_sni() {
        let whole = client_hello(Some(&[server_name("www.example.test")]));
        for end in 0..whole.len() {
            assert!(
                client_hello_server_name(&whole[..end]).is_err(),
                "{end} of {} bytes read as a hello",
                whole.len()
            );
        }
        for (what, bytes) in [
            ("empty", Vec::new()),
            ("plain HTTP", b"GET / HTTP/1.1\r\n\r\n".to_vec()),
            ("an alert", vec![0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28]),
            ("a ServerHello", TLS12_SERVER_HELLO.to_vec()),
        ] {
            assert!(client_hello_server_name(&bytes).is_err(), "{what}");
        }
        // A length that lies inside a record that is whole: the name list claims more than the
        // extension holds.
        let mut lying = whole.clone();
        let list_length_at = lying.len() - (3 + "www.example.test".len()) - 2;
        lying[list_length_at] = 0xff;
        assert!(client_hello_server_name(&lying).is_err(), "a lying length");
        // A name that is not UTF-8.
        let mut not_utf8 = client_hello(Some(&[server_name("abcd")]));
        let last = not_utf8.len() - 1;
        not_utf8[last] = 0xff;
        assert!(client_hello_server_name(&not_utf8).is_err(), "not UTF-8");
    }

    // ---- the recorded TLS flight -------------------------------------------------------------

    #[test]
    fn the_recorded_flight_is_a_server_hello_a_certificate_a_key_exchange_and_a_hello_done() {
        let flight = tls12_server_flight();
        let mut handshake_types = Vec::new();
        let mut rest = &flight[..];
        while !rest.is_empty() {
            assert_eq!(&rest[..3], [0x16, 0x03, 0x03], "a TLS 1.2 handshake record");
            let length = usize::from(u16::from_be_bytes([rest[3], rest[4]]));
            handshake_types.push(rest[5]);
            rest = &rest[5 + length..];
        }
        // ServerHello, Certificate, ServerKeyExchange, ServerHelloDone (RFC 5246 §7.4), and the
        // records add up to every byte: nothing is cut off or left over.
        assert_eq!(handshake_types, [2, 11, 12, 14]);
        assert_eq!(flight.len(), 667);
    }

    #[test]
    fn the_test_ca_is_one_pem_certificate() {
        assert!(TLS12_TEST_CA_PEM.starts_with("-----BEGIN CERTIFICATE-----\n"));
        assert!(TLS12_TEST_CA_PEM.ends_with("-----END CERTIFICATE-----\n"));
        assert_eq!(TLS12_TEST_CA_PEM.matches("BEGIN CERTIFICATE").count(), 1);
    }

    // ---- shutdown (R1 review finding 4) ------------------------------------------------------

    /// `drop` used to knock on the listener once, unchecked, to wake an accept loop blocked in
    /// `accept`, and then joined it: a knock that failed (no ephemeral port, no descriptor) left
    /// the join waiting forever, which 20 concurrent copies of the suite reproduced. The server's
    /// own address is what that drop knocked on, so this points it at a port nothing listens on, and
    /// the knock could only fail. The drop must return anyway. It runs on a thread so that a drop
    /// that hangs fails the test, not the suite.
    #[test]
    fn dropping_a_server_returns_even_when_no_connection_to_it_can_be_made() {
        let mut server = TestServer::start(vec![]);
        server.addr = {
            let closed = TcpListener::bind(("127.0.0.1", 0)).expect("bind a loopback port");
            closed.local_addr().expect("an address")
        };
        let (finished, dropped) = std::sync::mpsc::channel();
        thread::spawn(move || {
            drop(server);
            let _ = finished.send(());
        });

        assert!(
            dropped.recv_timeout(Duration::from_secs(10)).is_ok(),
            "dropping the server never returned"
        );
    }
}
