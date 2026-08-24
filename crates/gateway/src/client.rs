//! `connect` and `probe` -- the half of this crate `cli` uses to attach to a running daemon
//! and to health-check one (module map spec §1.3; spec §8.3 step 2, §6.4; plan
//! `docs/plans/gateway-crate-plan.md` Task 13).
//!
//! [`connect`] opens a TCP connection to a `ws://host:port` endpoint (spec §6.2's own
//! rendering), performs the WebSocket opening handshake as this protocol's client --
//! `Role::Client`, never `Role::Server` (see [`crate::ws::adapters`]'s own doc and plan
//! Amendment A9: the wrong role emits unmasked frames RFC 6455 requires a client to mask, and
//! rejects the server's own correctly-unmasked replies -- broken in both directions) -- and
//! returns the same `(impl BufRead + Send + 'static, impl Write + Send)` pair
//! [`crate::ws::upgrade`] builds server-side, so `hephaestus_tui::run` can be handed the read
//! half unchanged (`crates/tui/src/lib.rs:217`, `run<R: BufRead + Send + 'static, W:
//! Write>`).
//!
//! # The buffered-bytes-after-the-`101` hazard
//!
//! Neither an HTTP `GET` nor a `101` response carries a body, but unlike the server's
//! [`crate::ws::upgrade`] (which never reads before it writes its own response, so it never
//! has anything buffered past the request head it was handed -- spec §4.1's "no re-read, no
//! peek") this module's [`connect`] is the one *reading* a response off the wire, and nothing
//! about TCP promises that response arrives alone. A single `read()` can legitimately return
//! the `101` head *and* the start of the server's first WebSocket frame in one call -- the
//! server has no reason to wait for anything before writing a frame once its own `101` is on
//! the wire. [`read_response_head`] therefore returns whatever came after the terminator in
//! the same buffer, and [`Prefixed`] threads it into the frame codec instead of letting
//! [`ws::adapters`]'s fresh `read()` calls silently skip it. See
//! `leftover_bytes_written_immediately_after_the_101_are_not_lost` (and the deterministic,
//! socket-free `split_head_preserves_bytes_already_read_past_the_terminator`) in this file's
//! own tests.
//!
//! # Two things this task's plan text got wrong, since resolved (J4, J5/S1, review 2026-08-24)
//!
//! **The error type.** The plan's prose typed `connect` as `-> Result<(...), GatewayError>`.
//! `GatewayError` (`crates/gateway/src/lib.rs`) used to be `{DaemonExists, Other(String)}` -- a
//! single string-carrying catch-all that could not satisfy this module's own requirement that a
//! `403` be *typed*-distinguishable from a connection refusal (Task 15's discover-or-start loop
//! treats them differently, and the plan itself forbids solving that by string-matching). This
//! file's own `ConnectError` was the right call at the time -- `lib.rs` was being implemented
//! concurrently -- but leaving two error types in one crate for one workflow, after that
//! blocker expired, was not: `GatewayError` now carries [`crate::GatewayError::Forbidden`],
//! [`crate::GatewayError::Refused`] and [`crate::GatewayError::InvalidHandshake`] itself, and
//! [`connect`] returns it directly. `cli`'s Task 14 mapping (`DaemonExists ->
//! EXIT_DAEMON_EXISTS`) is untouched by this: that variant, and every other pre-existing one,
//! keeps its exact shape.
//!
//! **`probe`'s claimed signature.** The plan's prose read `probe(&DaemonRecord) -> Discovery`,
//! but `registry.rs`'s real probe returns `bool`, not `Discovery` -- and cannot honestly return
//! a `Discovery` from a single record alone, since `Discovery::Foreign`/`Live`/`Stale` all need
//! directory context (`cwd`, `db`, `root`) `discover` has and a bare probe does not. Corrected
//! to `-> bool` in the plan and spec (see the doc amendments this pass also makes). It was also
//! private, unreachable from this sibling module at the time, which was the actual reason
//! [`probe`] below used to carry its own ~120-line reimplementation of the same `GET /healthz`
//! wire contract rather than calling it -- `registry::probe` is `pub(crate)` now, so this
//! module's [`probe`] is a one-line re-export of it instead.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use tungstenite::protocol::Role;

use crate::GatewayError;
use crate::auth::Secret;
use crate::config::{HEAD_READ_TIMEOUT, MAX_HEAD_BYTES};
use crate::registry::DaemonRecord;
use crate::ws::{self, WsReader, WsWriter};

// ---------------------------------------------------------------------------------------
// Prefixed
// ---------------------------------------------------------------------------------------

/// Wraps a stream plus bytes already read past a response head's terminator, so a single
/// `read()` that happened to return the `101` *and* the start of the server's first WebSocket
/// frame in one call does not lose that second half (see the module doc). `Read` drains
/// `prefix` first; once exhausted, every further read goes straight to `inner`. `Write` passes
/// straight through -- only the read side of a connection can ever have unread bytes buffered
/// ahead of it here, since [`connect_within`] writes the request itself and never reads a
/// response into a write-side `Prefixed`.
struct Prefixed<S> {
    prefix: Vec<u8>,
    prefix_pos: usize,
    inner: S,
}

impl<S: Read> Read for Prefixed<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.prefix_pos < self.prefix.len() {
            let remaining = &self.prefix[self.prefix_pos..];
            let n = remaining.len().min(buf.len());
            buf[..n].copy_from_slice(&remaining[..n]);
            self.prefix_pos += n;
            if self.prefix_pos == self.prefix.len() {
                // Not required for correctness (prefix_pos == prefix.len() alone already
                // routes every future call straight to `inner`), but frees the buffer instead
                // of holding it for the life of the connection.
                self.prefix = Vec::new();
                self.prefix_pos = 0;
            }
            return Ok(n);
        }
        self.inner.read(buf)
    }
}

impl<S: Write> Write for Prefixed<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

// ---------------------------------------------------------------------------------------
// connect
// ---------------------------------------------------------------------------------------

/// Opens a TCP connection to `endpoint` (`ws://host:port`, spec §6.2's own rendering) and
/// performs the WebSocket opening handshake as this protocol's client (spec §8.3 step 2,
/// §6.4). Sends both subprotocols in one `Sec-WebSocket-Protocol` value -- `hephaestus.v1,
/// hephaestus.auth.<64 hex>` (spec §5.3) -- with `Host` set to the endpoint's own authority,
/// `Sec-WebSocket-Version: 13`, and a fresh `Sec-WebSocket-Key` (16 random bytes, base64,
/// minted fresh per call by `tungstenite::handshake::client::generate_key` -- the same public
/// helper `tungstenite`'s own client handshake uses, rather than a hand-rolled base64 encoder:
/// `base64` itself is refused by name (Global Constraint 9), and this reuses code already
/// inside the crate's one approved WebSocket dependency instead of duplicating it).
///
/// Validates the response before ever building a socket pair: the status must be `101` (a
/// `403` is [`crate::GatewayError::Forbidden`]; anything else is
/// [`crate::GatewayError::InvalidHandshake`]), `Sec-WebSocket-Accept` must equal
/// `tungstenite::handshake::derive_accept_key` of the key this call sent, and the negotiated
/// `Sec-WebSocket-Protocol` must be *exactly* `hephaestus.v1` -- a server that echoes anything
/// else, including the auth token it was just sent, is refused rather than accepted. This
/// mirrors `http::write_101`'s own hard-coded echo on the server side: accepting a server that
/// leaks the secret back would normalize the leak.
///
/// `GatewayError::Forbidden` is deliberately its own variant, distinct from
/// `GatewayError::Refused` -- Task 15's discover-or-start loop (spec §6.5) must tell "no daemon
/// is listening here, safe to start one" (`Refused`) apart from "a daemon IS listening here and
/// rejected the secret" (`Forbidden`, e.g. a stale registry entry pointing at someone else's
/// process, or a bug); collapsing both into one string-carrying variant would make that
/// decision un-typeable, which is exactly what this crate's `GatewayError` used to be before
/// this module's own `ConnectError` was folded into it (J4, review 2026-08-24).
///
/// On success, returns [`crate::ws::adapters`] built with `Role::Client` -- passing
/// `Role::Server` here is not cosmetic, see the module doc -- wrapped so the read half is
/// `BufRead + Send + 'static`: `hephaestus_tui::run` moves it onto its own reader thread
/// (`crates/tui/src/lib.rs:217`).
pub fn connect(
    endpoint: &str,
    secret: &Secret,
) -> Result<
    (
        impl BufRead + Send + 'static + use<>,
        impl Write + Send + use<>,
    ),
    GatewayError,
> {
    connect_within(endpoint, secret, HEAD_READ_TIMEOUT)
}

/// [`connect_within`]'s concrete return type, named so clippy's `type_complexity` lint (and
/// human readers) see one name instead of a four-deep generic nest. [`connect`] itself returns
/// this same pair behind `impl BufRead + Send + 'static` / `impl Write + Send` so callers never
/// name [`Prefixed`], [`WsReader`], or [`WsWriter`] directly.
type ConnectPair = (
    BufReader<WsReader<Prefixed<TcpStream>>>,
    WsWriter<Prefixed<TcpStream>>,
);

/// [`connect`]'s body, parameterized over the handshake's own time budget so a test can inject
/// a small one instead of waiting out the real, multi-second [`HEAD_READ_TIMEOUT`] (Global
/// Constraint 15: "timing-dependent constants ... are injected, never waited out"). One
/// deadline covers the whole handshake -- TCP connect through the complete response head --
/// shrinking across steps the same way `registry.rs`'s own `probe` bounds itself, never a
/// fresh budget re-applied per step (which would let each step cost up to a full `budget`,
/// multiplying the worst case). Reuses [`HEAD_READ_TIMEOUT`] for the production budget: its
/// own doc names it "bound on reading one HTTP/1.1 request head" -- the server's side of this
/// exact, symmetric read-one-HTTP-head operation -- rather than inventing a new constant for
/// the client's side of it (Global Constraint 8 scopes new constants to `config.rs`, out of
/// this task's file).
fn connect_within(
    endpoint: &str,
    secret: &Secret,
    budget: Duration,
) -> Result<ConnectPair, GatewayError> {
    let addr = parse_endpoint(endpoint).ok_or_else(|| {
        GatewayError::InvalidHandshake(format!("not a `ws://host:port` endpoint: {endpoint:?}"))
    })?;
    let deadline = Instant::now() + budget;

    let connect_budget = deadline.saturating_duration_since(Instant::now());
    if connect_budget.is_zero() {
        return Err(GatewayError::Refused(io::Error::new(
            io::ErrorKind::TimedOut,
            "no time budget left before the connect attempt",
        )));
    }
    // Bounded, and never leaks a half-open socket on any later error path below: `stream` is
    // the only handle to this connection until the handshake fully validates, so an early
    // `return Err(..)` simply drops it, closing the fd -- `try_clone` (and the second handle
    // it creates) happens only after every check below has already succeeded.
    let mut stream =
        TcpStream::connect_timeout(&addr, connect_budget).map_err(GatewayError::Refused)?;
    stream
        .set_nodelay(true)
        .map_err(|e| GatewayError::Other(e.to_string()))?;

    let key = tungstenite::handshake::client::generate_key();
    let request = format!(
        "GET /rpc HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Protocol: hephaestus.v1, hephaestus.auth.{}\r\n\r\n",
        secret.to_registry_hex(),
    );

    let write_budget = deadline.saturating_duration_since(Instant::now());
    if write_budget.is_zero() {
        return Err(GatewayError::Refused(io::Error::new(
            io::ErrorKind::TimedOut,
            "no time budget left before writing the upgrade request",
        )));
    }
    stream
        .set_write_timeout(Some(write_budget))
        .map_err(|e| GatewayError::Other(e.to_string()))?;
    stream
        .write_all(request.as_bytes())
        .map_err(|e| GatewayError::Other(e.to_string()))?;

    let (head_bytes, leftover) = read_response_head(&mut stream, deadline)?;
    let head = parse_response_head(&head_bytes)?;

    if head.status == 403 {
        return Err(GatewayError::Forbidden);
    }
    if head.status != 101 {
        return Err(GatewayError::InvalidHandshake(format!(
            "expected 101 Switching Protocols, got {}",
            head.status
        )));
    }

    let expected_accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    if head.header("Sec-WebSocket-Accept") != Some(expected_accept.as_str()) {
        return Err(GatewayError::InvalidHandshake(
            "Sec-WebSocket-Accept did not match this connection's own Sec-WebSocket-Key"
                .to_string(),
        ));
    }
    if head.header("Sec-WebSocket-Protocol") != Some("hephaestus.v1") {
        return Err(GatewayError::InvalidHandshake(
            "negotiated subprotocol was not exactly \"hephaestus.v1\" -- a server that echoes \
             anything else back (including the auth token) is refused, not accepted"
                .to_string(),
        ));
    }

    // Mirrors `ws::upgrade` (plan Amendment A8): clear the handshake-scoped deadlines before
    // handing either handle to the long-lived frame codec. `set_read_timeout`/
    // `set_write_timeout` set `SO_RCVTIMEO`/`SO_SNDTIMEO` on the underlying socket, not on
    // this `TcpStream` value, so an uncleared deadline would survive `try_clone()` into both
    // halves and start failing an otherwise-healthy idle connection's reads once `budget` has
    // elapsed since the handshake. Must run before the clone -- see `ws::upgrade`'s own
    // comment on why the order matters.
    stream
        .set_read_timeout(None)
        .map_err(|e| GatewayError::Other(e.to_string()))?;
    stream
        .set_write_timeout(None)
        .map_err(|e| GatewayError::Other(e.to_string()))?;

    let read_inner = stream
        .try_clone()
        .map_err(|e| GatewayError::Other(e.to_string()))?;
    let write_inner = stream;

    let read_half = Prefixed {
        prefix: leftover,
        prefix_pos: 0,
        inner: read_inner,
    };
    let write_half = Prefixed {
        prefix: Vec::new(),
        prefix_pos: 0,
        inner: write_inner,
    };

    let (reader, writer) = ws::adapters(read_half, write_half, Role::Client);
    Ok((BufReader::new(reader), writer))
}

// ---------------------------------------------------------------------------------------
// endpoint parsing
// ---------------------------------------------------------------------------------------

/// `endpoint` is always `ws://127.0.0.1:PORT` or `ws://[::1]:PORT` (spec §6.2) -- a local copy
/// of `registry.rs`'s own private `parse_endpoint` (out of this task's file scope to make
/// reachable; see the module doc). No `url` crate (Global Constraint 9): strips the fixed
/// `ws://` prefix and hands the remainder to `str::parse::<SocketAddr>`, std's own parser. The
/// returned `SocketAddr`'s own `Display` is reused verbatim as the request's `Host` value --
/// it already renders `127.0.0.1:PORT` and `[::1]:PORT`, exactly the two loopback forms the
/// server's own fence accepts (spec §5.4 point 2).
fn parse_endpoint(endpoint: &str) -> Option<SocketAddr> {
    endpoint.strip_prefix("ws://")?.parse().ok()
}

// ---------------------------------------------------------------------------------------
// response head parsing
// ---------------------------------------------------------------------------------------

/// The index one past the end of the first `\r\n\r\n` in `bytes`, or `None` -- mirrors
/// `http::parse_head`'s own private `find_terminator` exactly (same convention: the returned
/// index is one past the terminator, not the start of it).
fn find_terminator(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

/// Pure: `\r\n\r\n` may not have fully arrived yet (`None`), or it has, in which case this
/// returns `(head, leftover)` -- `head` is everything before the terminator (terminator
/// itself excluded, matching `http::parse_head`'s own convention), and `leftover` is whatever
/// came after it in the same buffer. That second half matters here in a way it does not for
/// `http::parse_head`'s own caller: see the module doc's "buffered-bytes-after-the-101"
/// section for why a client's single `read()` can legitimately return both at once.
fn split_head(buf: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = find_terminator(buf)?;
    Some((&buf[..end - 4], &buf[end..]))
}

/// Reads from `stream` until the response head's `\r\n\r\n` terminator has fully arrived,
/// `deadline` passes, or the accumulated bytes exceed [`MAX_HEAD_BYTES`] (reused from the
/// request-head cap for the same reason: a response head this size is either a bug or
/// hostile, and inventing a second, differently-named constant with the same value would be
/// Global-Constraint-8 theatre, not a real distinction). Returns `(head, leftover)` -- see
/// [`split_head`], which this delegates the actual parsing to; the loop here only owns the
/// I/O (deadlined reads, the size cap) and is not itself security-sensitive parsing.
///
/// Deliberately re-scans from byte 0 on every call rather than reusing `http.rs`'s
/// `parse_head_incremental`-style resume offset: that optimization exists because Task 11's
/// server-side loop defends against an attacker controlling many concurrent slow connections
/// down to 1-byte reads. This function instead does a handful of 512-byte reads of a peer
/// *this process chose to dial*, capped at 8 KiB either way -- at most a few thousand byte
/// comparisons, not a scaling concern.
fn read_response_head(
    stream: &mut TcpStream,
    deadline: Instant,
) -> Result<(Vec<u8>, Vec<u8>), GatewayError> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        if let Some((head, leftover)) = split_head(&buf) {
            if head.len() + 4 > MAX_HEAD_BYTES {
                return Err(GatewayError::InvalidHandshake(format!(
                    "response head exceeds {MAX_HEAD_BYTES} bytes"
                )));
            }
            return Ok((head.to_vec(), leftover.to_vec()));
        }
        if buf.len() >= MAX_HEAD_BYTES {
            return Err(GatewayError::InvalidHandshake(format!(
                "response head exceeds {MAX_HEAD_BYTES} bytes with no terminator"
            )));
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(GatewayError::InvalidHandshake(
                "timed out waiting for the response head".to_string(),
            ));
        }
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|e| GatewayError::Other(e.to_string()))?;
        match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(GatewayError::InvalidHandshake(
                    "connection closed before a complete response head arrived".to_string(),
                ));
            }
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(GatewayError::InvalidHandshake(
                    "timed out waiting for the response head".to_string(),
                ));
            }
            Err(e) => return Err(GatewayError::Other(e.to_string())),
        }
    }
}

/// The status code and headers of an HTTP/1.1 response head [`connect`] just read off the
/// wire -- this module's own, deliberately small mirror of [`crate::http::RequestHead`], for
/// the opposite direction of the same handshake. Hand-rolled for the same reason `http.rs`
/// parses requests by hand rather than pulling in `httparse` (Global Constraint 9): this is a
/// six-header response from one specific peer this process just chose to dial, not
/// attacker-shaped input from the open Internet -- though see [`has_only_crlf_line_endings`]
/// for the one defense kept anyway, since spec item 3 of this task treats a hostile peer as
/// part of the threat model.
struct ResponseHead {
    status: u16,
    headers: Vec<(String, String)>,
}

impl ResponseHead {
    /// The value of the first header matching `name`, case-insensitively (RFC 7230 §3.2) --
    /// mirrors [`crate::http::RequestHead::header`].
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Parses `head` -- the response bytes [`split_head`] already isolated, terminator excluded --
/// into a status code and headers. Lenient on the status line's reason phrase (absent, or
/// present with trailing content is fine; only the version prefix and a parseable numeric
/// status code are required) but rejects a bare CR or bare LF anywhere first (mirrors
/// `http.rs`'s own request-side defense): a malformed or hostile peer must not be able to make
/// this function's own `split("\r\n")` and any downstream reasoning about "how many headers
/// are there" disagree.
fn parse_response_head(head: &[u8]) -> Result<ResponseHead, GatewayError> {
    let text = std::str::from_utf8(head).map_err(|_| {
        GatewayError::InvalidHandshake("response head is not valid UTF-8".to_string())
    })?;
    if !has_only_crlf_line_endings(text) {
        return Err(GatewayError::InvalidHandshake(
            "bare CR or LF in response head".to_string(),
        ));
    }

    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let mut parts = status_line.splitn(3, ' ');
    let version = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| GatewayError::InvalidHandshake("empty status line".to_string()))?;
    if !version.starts_with("HTTP/1.") {
        return Err(GatewayError::InvalidHandshake(format!(
            "unsupported HTTP version in response: {version:?}"
        )));
    }
    let status_token = parts.next().ok_or_else(|| {
        GatewayError::InvalidHandshake("status line has no status code".to_string())
    })?;
    let status: u16 = status_token.parse().map_err(|_| {
        GatewayError::InvalidHandshake(format!("malformed status code: {status_token:?}"))
    })?;

    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or_else(|| {
            GatewayError::InvalidHandshake(format!("response header line missing colon: {line:?}"))
        })?;
        headers.push((name.trim().to_string(), value.trim().to_string()));
    }
    Ok(ResponseHead { status, headers })
}

/// `true` iff `\r\n` is the only line terminator anywhere in `s` -- a local copy of `http.rs`'s
/// own private `has_only_crlf_line_endings` (out of this task's file scope to make reachable),
/// same reasoning: a bare `\r` or `\n` would let this function's own `split("\r\n")` disagree
/// with a downstream reader about how many lines are in the head.
fn has_only_crlf_line_endings(s: &str) -> bool {
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\n' if i == 0 || bytes[i - 1] != b'\r' => return false,
            b'\r' if bytes.get(i + 1) != Some(&b'\n') => return false,
            _ => {}
        }
    }
    true
}

// ---------------------------------------------------------------------------------------
// probe
// ---------------------------------------------------------------------------------------

/// Task 9's liveness probe (spec §6.4), re-exposed here for `cli` to call directly against a
/// single already-known [`DaemonRecord`] -- `GET /healthz` with `record`'s own secret as
/// `Authorization: Bearer`, plain HTTP, no upgrade, bounded end-to-end by [`PROBE_TIMEOUT`].
/// Every failure mode -- an unparsable endpoint, a malformed stored secret, connection
/// refused, a timeout, a non-200, a body that does not decode, a `product`/`cwd` mismatch --
/// collapses to `false` (spec §6.4: "anything else ... is `Stale`"): the caller cannot
/// distinguish "wrong process" from "no process" and does not need to.
///
/// A one-line re-export of [`registry::probe`], not a second implementation of it (J5/S1,
/// review 2026-08-24). Before this pass, `registry::probe` was private and unreachable from
/// this sibling module, so this function carried its own independent ~120-line copy of the
/// same `GET /healthz` wire contract -- the request, the response parsing, and
/// `registry.rs`'s own `Content-Length`-aware early stop ("S6") all duplicated by hand -- and
/// the crate's `"hephaestus"` product literal a third time, bare, pinned by nothing. A
/// reviewer proved the drift: renaming the literal at `registry.rs`'s own const (and its test
/// fixtures, and `lib.rs`'s reader) left every other test green while this function kept
/// comparing the old value and would have returned `false` against every real daemon.
/// `registry::probe` is `pub(crate)` now specifically so this can call it instead.
pub fn probe(record: &DaemonRecord) -> bool {
    crate::registry::probe(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    use tungstenite::Message;
    use tungstenite::protocol::WebSocket;

    // `PROBE_TIMEOUT` is production-used only via `registry::probe` (`client::probe`'s own
    // callee) now that this file no longer carries its own probe implementation (J5/S1) --
    // tests still need it directly, to bound their own hand-rolled fake servers.
    use crate::config::PROBE_TIMEOUT;

    // -----------------------------------------------------------------------------------
    // Test fixtures
    // -----------------------------------------------------------------------------------

    /// A deterministic `Secret` for tests that need to know its own hex rendering in advance.
    /// `Secret::mint_from` (the seam `auth.rs`'s own tests use for this) is private to that
    /// module and unreachable from here; [`Secret::from_registry_hex`] is this module's only
    /// reachable way to build one with a known value.
    fn known_secret() -> Secret {
        Secret::from_registry_hex(&"a1".repeat(32)).expect("64 lowercase hex chars must decode")
    }

    /// Reads one HTTP request head off `stream`, one byte at a time, stopping at `\r\n\r\n` --
    /// the same hand-driven idiom `ws.rs`'s own tests use for a hand-rolled listener
    /// (`upgrade_writes_the_101_then_positions_the_socket_for_framing`), reused here for a
    /// fake *server* reading a request instead of a fake client reading a response.
    fn read_request_head(stream: &mut TcpStream) -> String {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream
                .read_exact(&mut byte)
                .expect("reading the request head must not hang or fail");
            head.push(byte[0]);
        }
        String::from_utf8(head).expect("request head must be valid UTF-8")
    }

    /// Case-insensitive header lookup over a raw, hand-read request/response head string --
    /// this test module's own tiny mirror of `RequestHead::header`/`ResponseHead::header` for
    /// text a test read off the wire itself rather than through this module's own parser.
    fn raw_header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
        head.lines()
            .find_map(|line| {
                line.split_once(':')
                    .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            })
            .map(|(_, v)| v.trim())
    }

    /// An ephemeral port nothing is listening on: bind, read back the address, drop the
    /// listener immediately -- the closed-port technique `registry.rs`'s own tests use instead
    /// of a sleep (Global Constraint 15).
    fn closed_port_endpoint() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let addr = listener
            .local_addr()
            .expect("bound listener has an address");
        drop(listener);
        format!("ws://{addr}")
    }

    /// Real WebSocket frame bytes for `text`, built via a throwaway `Role::Server` codec over
    /// an in-memory `Cursor` (no socket) and read back out -- the same
    /// `WebSocket::from_raw_socket(Cursor::new(..), Role::Server, ..)` construction `lib.rs`'s
    /// own `from_raw_socket_takes_the_signature_section_4_1_assumes` test already pins.
    fn server_frame_bytes(text: &str) -> Vec<u8> {
        let mut framer =
            WebSocket::from_raw_socket(io::Cursor::new(Vec::new()), Role::Server, None);
        framer
            .send(Message::text(text))
            .expect("in-memory send must not fail");
        framer.get_ref().get_ref().clone()
    }

    // -----------------------------------------------------------------------------------
    // split_head -- pure, deterministic, no socket (proves the leftover-bytes hazard's
    // parsing half directly; see the module doc)
    // -----------------------------------------------------------------------------------

    #[test]
    fn split_head_is_none_until_the_terminator_fully_arrives() {
        let full = b"HTTP/1.1 101 Switching Protocols\r\n\r\n";
        for len in 0..full.len() {
            assert!(
                split_head(&full[..len]).is_none(),
                "prefix of length {len} must not look complete"
            );
        }
        assert!(split_head(full).is_some());
    }

    #[test]
    fn split_head_preserves_bytes_already_read_past_the_terminator() {
        let mut buf = b"HTTP/1.1 101 Switching Protocols\r\n\r\n".to_vec();
        buf.extend_from_slice(b"\x81\x05hello");
        let (head, leftover) = split_head(&buf).expect("terminator present");
        assert_eq!(head, b"HTTP/1.1 101 Switching Protocols");
        assert_eq!(leftover, b"\x81\x05hello");
    }

    // -----------------------------------------------------------------------------------
    // parse_response_head / ResponseHead
    // -----------------------------------------------------------------------------------

    #[test]
    fn parse_response_head_reads_status_and_headers() {
        let head = parse_response_head(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: abc\r\n\
              Sec-WebSocket-Protocol: hephaestus.v1",
        )
        .unwrap();
        assert_eq!(head.status, 101);
        assert_eq!(head.header("upgrade"), Some("websocket"));
        assert_eq!(head.header("Sec-WebSocket-Accept"), Some("abc"));
        assert_eq!(head.header("SEC-WEBSOCKET-PROTOCOL"), Some("hephaestus.v1"));
    }

    #[test]
    fn parse_response_head_status_line_with_no_reason_phrase_is_lenient() {
        let head = parse_response_head(b"HTTP/1.1 101").unwrap();
        assert_eq!(head.status, 101);
    }

    #[test]
    fn parse_response_head_rejects_bare_lf() {
        let result = parse_response_head(b"HTTP/1.1 101 OK\nUpgrade: websocket");
        assert!(matches!(result, Err(GatewayError::InvalidHandshake(_))));
    }

    #[test]
    fn parse_response_head_rejects_missing_status_code() {
        let result = parse_response_head(b"HTTP/1.1");
        assert!(matches!(result, Err(GatewayError::InvalidHandshake(_))));
    }

    #[test]
    fn parse_response_head_rejects_non_numeric_status_code() {
        let result = parse_response_head(b"HTTP/1.1 abc Nope");
        assert!(matches!(result, Err(GatewayError::InvalidHandshake(_))));
    }

    #[test]
    fn parse_response_head_rejects_header_line_without_colon() {
        let result = parse_response_head(b"HTTP/1.1 101 OK\r\nNotAHeader");
        assert!(matches!(result, Err(GatewayError::InvalidHandshake(_))));
    }

    // -----------------------------------------------------------------------------------
    // parse_endpoint
    // -----------------------------------------------------------------------------------

    #[test]
    fn parse_endpoint_accepts_ipv4_and_ipv6() {
        assert_eq!(
            parse_endpoint("ws://127.0.0.1:53411"),
            Some("127.0.0.1:53411".parse().unwrap())
        );
        assert_eq!(
            parse_endpoint("ws://[::1]:53411"),
            Some("[::1]:53411".parse().unwrap())
        );
    }

    #[test]
    fn parse_endpoint_rejects_garbage() {
        assert_eq!(parse_endpoint("not-a-url-at-all"), None);
        assert_eq!(parse_endpoint("http://127.0.0.1:1"), None);
        assert_eq!(parse_endpoint("ws://not-an-ip:1"), None);
    }

    // -----------------------------------------------------------------------------------
    // connect -- the request it sends
    // -----------------------------------------------------------------------------------

    #[test]
    fn connect_sends_both_subprotocols_including_the_secret() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback bind must succeed");
        let addr = listener.local_addr().unwrap();
        let secret = known_secret();
        let secret_hex = secret.to_registry_hex();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("loopback accept must succeed");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let request = read_request_head(&mut stream);

            assert!(request.starts_with("GET /rpc HTTP/1.1\r\n"));
            assert_eq!(raw_header(&request, "Sec-WebSocket-Version"), Some("13"));
            assert!(raw_header(&request, "Sec-WebSocket-Key").is_some());
            assert_eq!(
                raw_header(&request, "Host"),
                Some(addr.to_string().as_str())
            );
            assert_eq!(
                raw_header(&request, "Sec-WebSocket-Protocol"),
                Some(format!("hephaestus.v1, hephaestus.auth.{secret_hex}").as_str())
            );

            let key = raw_header(&request, "Sec-WebSocket-Key")
                .unwrap()
                .to_string();
            let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
            let mut response = Vec::new();
            crate::http::write_101(&mut response, &accept).unwrap();
            stream.write_all(&response).unwrap();
        });

        let result = connect(&format!("ws://{addr}"), &secret);
        assert!(
            result.is_ok(),
            "connect failed: {:?}",
            result.as_ref().err()
        );
        server.join().expect("server thread must not panic");
    }

    #[test]
    fn connect_mints_a_fresh_sec_websocket_key_each_call() {
        // The RFC 6455-shaped property `connect` depends on: 16 random bytes, base64, never
        // the same value twice. Tested directly against the generator `connect` calls, rather
        // than through a socket, since this is a property of `tungstenite`'s own public
        // `generate_key`, already covered end to end by the request-shape test above.
        let a = tungstenite::handshake::client::generate_key();
        let b = tungstenite::handshake::client::generate_key();
        assert_ne!(a, b);
        assert_eq!(
            a.len(),
            24,
            "base64 of 16 bytes is always 24 characters: {a:?}"
        );
    }

    // -----------------------------------------------------------------------------------
    // connect -- rejecting a dishonest or malformed 101 (and non-101 statuses)
    // -----------------------------------------------------------------------------------

    /// Runs `connect` against a hand-driven server that reads the request and then writes
    /// whatever `respond` returns (given the request's own `Sec-WebSocket-Key`, in case a test
    /// needs a genuinely-correct accept key alongside one other deliberate defect).
    fn connect_against(
        respond: impl FnOnce(&str) -> Vec<u8> + Send + 'static,
    ) -> Result<(), GatewayError> {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback bind must succeed");
        let addr = listener.local_addr().unwrap();
        let secret = known_secret();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("loopback accept must succeed");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let request = read_request_head(&mut stream);
            let key = raw_header(&request, "Sec-WebSocket-Key")
                .unwrap()
                .to_string();
            let response = respond(&key);
            let _ = stream.write_all(&response);
        });

        let result = connect(&format!("ws://{addr}"), &secret).map(|_| ());
        server.join().expect("server thread must not panic");
        result
    }

    #[test]
    fn forbidden_response_yields_forbidden_error_and_no_socket() {
        let result = connect_against(|_key| {
            let mut response = Vec::new();
            crate::http::write_403(&mut response).unwrap();
            response
        });
        assert!(matches!(result, Err(GatewayError::Forbidden)), "{result:?}");
    }

    #[test]
    fn wrong_accept_key_is_rejected() {
        let result = connect_against(|_key| {
            let mut response = Vec::new();
            // A syntactically-plausible but wrong accept key: not derived from the request's
            // own Sec-WebSocket-Key.
            crate::http::write_101(&mut response, "aaaaaaaaaaaaaaaaaaaaaaaaaaaa=").unwrap();
            response
        });
        assert!(
            matches!(result, Err(GatewayError::InvalidHandshake(_))),
            "{result:?}"
        );
    }

    #[test]
    fn missing_sec_websocket_protocol_header_is_rejected() {
        let result = connect_against(|key| {
            let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
            format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\r\n"
            )
            .into_bytes()
        });
        assert!(
            matches!(result, Err(GatewayError::InvalidHandshake(_))),
            "{result:?}"
        );
    }

    #[test]
    fn server_echoing_the_secret_back_is_rejected() {
        // The critical negative case: a server that echoes BOTH offered subprotocols back,
        // including the auth token carrying the secret, must never be accepted.
        let secret_hex = known_secret().to_registry_hex();
        let result = connect_against(move |key| {
            let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
            format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\
                 Sec-WebSocket-Protocol: hephaestus.v1, hephaestus.auth.{secret_hex}\r\n\r\n"
            )
            .into_bytes()
        });
        assert!(
            matches!(result, Err(GatewayError::InvalidHandshake(_))),
            "{result:?}"
        );
    }

    #[test]
    fn server_echoing_only_the_auth_token_is_rejected() {
        let secret_hex = known_secret().to_registry_hex();
        let result = connect_against(move |key| {
            let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
            format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\
                 Sec-WebSocket-Protocol: hephaestus.auth.{secret_hex}\r\n\r\n"
            )
            .into_bytes()
        });
        assert!(
            matches!(result, Err(GatewayError::InvalidHandshake(_))),
            "{result:?}"
        );
    }

    #[test]
    fn status_200_instead_of_101_is_rejected() {
        let result = connect_against(|_key| {
            let mut response = Vec::new();
            crate::http::write_200(&mut response, "text/plain", "no-cache", b"hi").unwrap();
            response
        });
        assert!(
            matches!(result, Err(GatewayError::InvalidHandshake(_))),
            "{result:?}"
        );
    }

    #[test]
    fn status_426_upgrade_required_is_rejected() {
        let result = connect_against(|_key| {
            let mut response = Vec::new();
            crate::http::write_426(&mut response).unwrap();
            response
        });
        assert!(
            matches!(result, Err(GatewayError::InvalidHandshake(_))),
            "{result:?}"
        );
    }

    #[test]
    fn redirect_status_is_rejected() {
        let result = connect_against(|_key| {
            b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/elsewhere\r\n\r\n".to_vec()
        });
        assert!(
            matches!(result, Err(GatewayError::InvalidHandshake(_))),
            "{result:?}"
        );
    }

    // -----------------------------------------------------------------------------------
    // connect -- connection refusal vs. a hostile/slow peer
    // -----------------------------------------------------------------------------------

    #[test]
    fn connection_refusal_yields_refused_error() {
        let secret = known_secret();
        let result = connect(&closed_port_endpoint(), &secret);
        assert!(
            matches!(result, Err(GatewayError::Refused(_))),
            "unexpected: {:?}",
            result.as_ref().err()
        );
    }

    #[test]
    fn unresponsive_but_accepting_server_times_out_rather_than_hanging() {
        // Proves "is the connect bounded in time, and by what" directly: a peer that accepts
        // the TCP connection and then never answers must not hang `connect` forever. Uses
        // `connect_within` with an injected, tiny budget (Global Constraint 15) instead of
        // waiting out the real multi-second `HEAD_READ_TIMEOUT`.
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback bind must succeed");
        let addr = listener.local_addr().unwrap();

        // The server accepts and then holds the connection open -- never reading (so there is
        // no risk of consuming only part of the request and then dropping the stream with
        // unread bytes still buffered, which the OS answers with an RST instead of a clean
        // close), never writing, never closing -- until the main thread below has already
        // captured the client's own result. This is not a sleep (Global Constraint 15): the
        // holder thread blocks on a channel `recv_timeout`, released only after the assertions
        // that need `connect_within` to have resolved on its own deadline have already run.
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            if let Ok((_stream, _)) = listener.accept() {
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
            }
        });

        let secret = known_secret();
        let started = Instant::now();
        let result = connect_within(&format!("ws://{addr}"), &secret, Duration::from_millis(50));
        let elapsed = started.elapsed();
        let _ = release_tx.send(());

        assert!(
            matches!(result, Err(GatewayError::InvalidHandshake(_))),
            "unexpected: {:?}",
            result.as_ref().err()
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "connect must respect the injected budget rather than hang: took {elapsed:?}"
        );
        server.join().expect("server thread must not panic");
    }

    // -----------------------------------------------------------------------------------
    // connect -- the buffered-bytes-after-the-101 hazard, end to end, and the Send + 'static
    // Done criterion (Task 13): a real cross-thread move is itself a compile-time assertion --
    // `thread::spawn` would fail to compile if the read half were not `Send + 'static`.
    // -----------------------------------------------------------------------------------

    #[test]
    fn leftover_bytes_written_immediately_after_the_101_are_not_lost() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback bind must succeed");
        let addr = listener.local_addr().unwrap();
        let secret = known_secret();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("loopback accept must succeed");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let request = read_request_head(&mut stream);
            let key = raw_header(&request, "Sec-WebSocket-Key")
                .unwrap()
                .to_string();
            let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());

            let mut response = Vec::new();
            crate::http::write_101(&mut response, &accept).unwrap();
            // The server's first frame, written in the SAME `write_all` call as the 101 --
            // deliberately coalesced into bytes a single client `read()` is very likely to
            // receive together, exactly the hazard the module doc names.
            response.extend_from_slice(&server_frame_bytes("coalesced"));
            stream.write_all(&response).unwrap();
        });

        let (mut reader, _writer) =
            connect(&format!("ws://{addr}"), &secret).expect("connect must succeed");

        // Moved onto its own thread, exactly as `hephaestus_tui::run` does -- proving
        // `Send + 'static` at compile time (this would not compile otherwise) as well as
        // proving the leftover bytes survive the move.
        let (tx, rx) = mpsc::channel();
        let reader_thread = thread::spawn(move || {
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let _ = tx.send(line);
        });

        let line = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reader thread never produced a line");
        assert_eq!(line, "coalesced\n");

        reader_thread.join().expect("reader thread panicked");
        server.join().expect("server thread must not panic");
    }

    /// Task 13's Done criterion, restated as a minimal compile-time check: if `connect`'s read
    /// half ever stopped being `Send + 'static` -- e.g. `Prefixed` or `WsReader` gained a
    /// borrowed field -- this fails to COMPILE, not merely to pass. Complements the richer,
    /// behavioral proof above.
    #[test]
    fn returned_read_half_satisfies_the_bound_tui_run_requires() {
        fn assert_bound<T: BufRead + Send + 'static>() {}
        assert_bound::<BufReader<WsReader<Prefixed<TcpStream>>>>();
    }

    // -----------------------------------------------------------------------------------
    // probe
    // -----------------------------------------------------------------------------------

    fn sample_record(cwd: &str, endpoint: &str, secret: &Secret) -> DaemonRecord {
        DaemonRecord {
            cwd: cwd.to_string(),
            db: format!("{cwd}/heph.db"),
            endpoint: endpoint.to_string(),
            secret: secret.to_registry_hex(),
            pid: std::process::id(),
            started_at: 0,
            protocol_version: 1,
            schema_version: 1,
            server_version: "test".to_string(),
        }
    }

    fn spawn_fake_healthz_server(body: String) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (format!("ws://{addr}"), handle)
    }

    #[test]
    fn probe_against_a_correct_daemon_returns_true() {
        let secret = known_secret();
        let cwd = "/proj/live";
        let body = serde_json::json!({"product": "hephaestus", "cwd": cwd}).to_string();
        let (endpoint, handle) = spawn_fake_healthz_server(body);
        let record = sample_record(cwd, &endpoint, &secret);

        assert!(probe(&record));
        handle.join().expect("fake server thread must not panic");
    }

    #[test]
    fn probe_with_wrong_cwd_returns_false() {
        let secret = known_secret();
        let body = serde_json::json!({"product": "hephaestus", "cwd": "/other"}).to_string();
        let (endpoint, handle) = spawn_fake_healthz_server(body);
        let record = sample_record("/proj/live", &endpoint, &secret);

        assert!(!probe(&record));
        handle.join().expect("fake server thread must not panic");
    }

    #[test]
    fn probe_with_wrong_product_returns_false() {
        let secret = known_secret();
        let cwd = "/proj/live";
        let body = serde_json::json!({"product": "not-hephaestus", "cwd": cwd}).to_string();
        let (endpoint, handle) = spawn_fake_healthz_server(body);
        let record = sample_record(cwd, &endpoint, &secret);

        assert!(!probe(&record));
        handle.join().expect("fake server thread must not panic");
    }

    #[test]
    fn probe_with_garbage_endpoint_returns_false_without_a_network_call() {
        let record = sample_record("/proj/x", "not-a-url-at-all", &known_secret());
        assert!(!probe(&record));
    }

    #[test]
    fn probe_against_a_closed_port_returns_false() {
        let record = sample_record("/proj/x", &closed_port_endpoint(), &known_secret());
        assert!(!probe(&record));
    }

    #[test]
    fn probe_returns_promptly_when_the_peer_holds_the_socket_open_after_a_complete_response() {
        // Mirrors `registry.rs`'s own "S6" regression test -- exercised here through
        // `client::probe`'s re-export (J5/S1) rather than a second implementation, so this
        // pins the delegation, not a duplicate of the fix itself.
        let secret = known_secret();
        let cwd = "/proj/holds-open";
        let body = serde_json::json!({"product": "hephaestus", "cwd": cwd}).to_string();

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                // Deliberately no `Connection: close` and no shutdown/drop -- held open behind
                // a bounded second read instead of an unbounded one.
                let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT * 5));
                let mut sink = [0u8; 64];
                let _ = stream.read(&mut sink);
            }
        });

        let record = sample_record(cwd, &format!("ws://{addr}"), &secret);
        let started = Instant::now();
        let live = probe(&record);
        let elapsed = started.elapsed();

        assert!(live);
        assert!(
            elapsed < PROBE_TIMEOUT / 2,
            "probe must return as soon as a complete Content-Length body has arrived: {elapsed:?}"
        );
        handle.join().expect("fake server thread must not panic");
    }

    // -----------------------------------------------------------------------------------
    // round trip against Task 11's own Listener
    // -----------------------------------------------------------------------------------

    /// A fresh, collision-free temp path for this test's own `state_dir`/`cwd` -- no `tempfile`
    /// dependency, the same scheme `lib.rs`'s own test module uses (copied, not shared: that
    /// helper is private to `lib.rs`'s test module and unreachable from here).
    /// A unique temp path that removes itself on drop. Previously this returned a bare
    /// `PathBuf` and nothing ever cleaned up, so every run of this suite left two directories
    /// behind in `$TMPDIR` for good (measured 2026-08-25: +2 per run, and `lib.rs`'s own
    /// helper had the identical bug at the same time -- +52 per run there). `registry.rs`'s
    /// `TempRoot` is the shape being copied; it was correct all along.
    struct TempPath(std::path::PathBuf);

    impl std::ops::Deref for TempPath {
        type Target = std::path::Path;
        fn deref(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl AsRef<std::path::Path> for TempPath {
        fn as_ref(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempPath {
        fn drop(&mut self) {
            // Best-effort: a test that already failed must not fail again, differently, in
            // its own cleanup.
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn unique_temp_path(label: &str) -> TempPath {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        TempPath(std::env::temp_dir().join(format!(
            "hephaestus-gateway-client-round-trip-{label}-{}-{n}",
            std::process::id()
        )))
    }

    /// S2 (review 2026-08-24): `connect` -> a real `Listener` -> `initialize` -> a real
    /// `initialized` reply, driving this module's own public `connect` entry point rather than
    /// raw `tungstenite` the way `lib.rs`'s `admitted_connection_round_trips_initialize_through_serve`
    /// does. `Listener` did not exist in `lib.rs` when this file was first written (see the
    /// module doc's history); it does now, and nothing before this test exercised both halves
    /// of the `connect`/`Listener` seam through their real public entry points at once --
    /// `lib.rs`'s own test proves `Listener` accepts a correctly-formed connection, and this
    /// file's other tests prove `connect` builds one, but neither proved the two actually fit
    /// together.
    #[test]
    fn round_trip_against_a_real_listener() {
        let state_dir = unique_temp_path("state");
        let cwd = unique_temp_path("cwd");
        let db = cwd.join("hephaestus.db");
        std::fs::create_dir_all(&cwd).expect("create the session store's parent directory");

        let config = crate::GatewayConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            cwd: cwd.to_path_buf(),
            db: db.clone(),
            state_dir: state_dir.to_path_buf(),
            assets_dir: None,
            dev_origin: None,
            idle_shutdown: None,
        };
        // `mut`: `Listener::run` takes `&mut self` as of Fix 2 (adversarial review 2026-08-24)
        // -- ripples here as the one-line change its own doc anticipates, alongside the
        // identical ripple into `cli::run_serve_ws`.
        let mut listener =
            crate::Listener::bind(config).expect("bind must succeed for a fresh state_dir");
        let addr = listener.local_addr();

        // The published record is the SAME channel a real client uses to learn the secret --
        // `Listener` exposes no getter for it (Global Constraint 6; `Listener::bind`'s own doc).
        let record_path = state_dir.join("daemons").join(format!(
            "{}.json",
            crate::registry::key_for_cwd(&cwd.to_string_lossy())
        ));
        let record_bytes = std::fs::read(&record_path).expect("published record must be readable");
        let record: DaemonRecord =
            serde_json::from_slice(&record_bytes).expect("published record must decode");
        let secret =
            Secret::from_registry_hex(&record.secret).expect("published secret must decode as hex");

        let store =
            hephaestus_server::SessionStore::open(&db, Box::new(hephaestus_server::SystemClock))
                .expect("opening a fresh SessionStore must succeed");
        let mut server = hephaestus_server::Server::new(store);
        thread::spawn(move || {
            let _ = listener.run(&mut server);
        });

        let (mut reader, mut writer) =
            connect(&format!("ws://{addr}"), &secret).expect("connect must succeed");

        let request = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocol_version":{},"client":"client-round-trip-test"}}}}"#,
            hephaestus_protocol::PROTOCOL_VERSION,
        );
        writer
            .write_all(request.as_bytes())
            .expect("write the initialize request");
        writer.write_all(b"\n").expect("write the newline");
        writer.flush().expect("flush the initialize request");

        let mut line = String::new();
        reader
            .read_line(&mut line)
            .expect("read the initialize reply");
        assert!(
            line.contains("\"id\":1") && line.contains("\"result\""),
            "expected a successful initialize reply, got: {line}"
        );
    }
}
