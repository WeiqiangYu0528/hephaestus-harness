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
        403 => "Forbidden",
        404 => "Not Found",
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
}

impl RequestHead {
    /// Parses a head. Total: a malformed request line leaves `method` holding the whole line.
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
        });
        let index = state.connections.len() - 1;
        drop(state);
        self.changed.notify_all();
        index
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
        // The accept loop is blocked in `accept`: one connection wakes it, and it sees the flag.
        let _ = TcpStream::connect(self.addr);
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
        let accepted = listener.accept();
        if shared.lock().stopping {
            return;
        }
        let Ok((stream, peer)) = accepted else {
            // An aborted handshake, or no descriptors left: do not spin on it.
            thread::sleep(Duration::from_millis(1));
            continue;
        };
        let index = shared.register(peer);
        let shared = Arc::clone(&shared);
        thread::spawn(move || serve_connection(stream, index, &shared));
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
    let mut first_flight = [0u8; 4096];
    if !matches!(stream.read(&mut first_flight), Ok(read) if read > 0) {
        return;
    }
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

/// Reads one request head. `carry` holds bytes read past the previous head. `None` when the peer
/// closed, went quiet for [`IDLE_READ`], sent more than [`MAX_HEAD_BYTES`] or the read failed.
fn read_head(stream: &mut TcpStream, carry: &mut Vec<u8>) -> Option<RequestHead> {
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = find_blank_line(carry) {
            let head: Vec<u8> = carry.drain(..end).collect();
            return Some(RequestHead::parse(&head));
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
}
