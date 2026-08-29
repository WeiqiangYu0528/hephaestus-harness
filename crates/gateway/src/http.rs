//! HTTP/1.1 request-head parsing and the fixed set of response writers this crate answers
//! with (spec `docs/design/gateway-crate.md` §4.1; module map spec §1.3; plan
//! `docs/plans/gateway-crate-plan.md` Task 3).
//!
//! [`parse_head`] is a pure function of the bytes already read off the socket: it does no
//! IO and knows nothing about a deadline. Of spec §4.1's four failure classifications, this
//! module owns three:
//!
//! - over cap → [`HeadError::TooLarge`], the caller answers `431` ([`write_431`])
//! - malformed → [`HeadError::Malformed`], the caller answers `400` ([`write_400`])
//! - missing terminator → [`HeadError::Incomplete`], **not a wire error** — the caller
//!   (Task 11's read loop) reads more bytes, up to the cap, and calls [`parse_head`] again
//!
//! The fourth classification — timeout — belongs entirely to that same read loop: a peer
//! that never sends `\r\n\r\n` and never reaches `MAX_HEAD_BYTES` either is a slowloris, and
//! the loop's answer is silence (close the socket, write nothing), bounded by
//! `HEAD_READ_TIMEOUT` (`crates/gateway/src/config.rs`). Nothing in this module reads a
//! socket or a clock — no networking import, no time import — so every function here is a
//! pure function of bytes and there is nothing to test that isn't one.
//!
//! Hand-rolled `str` splitting, no `httparse`: this follows `endpoint_label`'s no-url-crate
//! precedent (tui-crate.md §5.8; the function lives in `crates/tui/src/render.rs` since
//! protocol plan Task 10 moved it out of `cli`). This is deliberately not
//! the security-sensitive parser — that is the RFC 6455 frame codec in `ws.rs`, which is why
//! *that* module's dependency (`tungstenite`) exists at all (spec §1.2).

use std::io::{self, Write};

use crate::config::MAX_HEAD_BYTES;

// ---------------------------------------------------------------------------------------
// RequestHead
// ---------------------------------------------------------------------------------------

/// A parsed HTTP/1.1 request head: the request line plus every header, exactly as
/// [`parse_head`] read them — before the fence, the auth check, or routing have looked at
/// any of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestHead {
    /// The request method exactly as received (`"GET"`, `"HEAD"`, `"POST"`, …) — never
    /// normalized and never validated against a known set: an unrecognized verb still
    /// parses, so routing can answer its own `405`.
    pub method: String,
    /// The request-target exactly as received between the request line's two spaces,
    /// including any query string — untouched, so a caller that needs the original bytes
    /// (a rejection log, spec §5.5) never has to reconstruct them.
    pub target: String,
    /// [`target`](Self::target)'s path component with every `%XX` escape decoded and any
    /// `?query` dropped (spec §4.1 step 3). This is what routing and asset lookup match
    /// against.
    pub path: String,
    /// Headers in receipt order, names exactly as received. The order is significant only
    /// as "the order the client sent them in" — never render it as if it meant something
    /// else (determinism, Global Constraint 7: a `Vec`, never a map). Use
    /// [`RequestHead::header`] to look one up; comparing an entry's name with `==` is a
    /// bug, because header field names are case-insensitive (RFC 7230 §3.2).
    pub headers: Vec<(String, String)>,
}

impl RequestHead {
    /// The value of the first header matching `name`, compared case-insensitively (RFC
    /// 7230 §3.2). [`parse_head`] already refused a second `Host` using the same
    /// comparison (spec §4.1 step 2), so for `Host` specifically "the first match" and "the
    /// only match" coincide. For every other header — `Origin` included — this parser
    /// enforces no such uniqueness: a request carrying `Origin: a` then `Origin: b` parses
    /// cleanly into two entries, and this method silently returns `"a"`. A caller relying on
    /// uniqueness for anything but `Host` (the fence's `Origin` check, spec §5.4, is exactly
    /// this caller) is relying on a guarantee this parser does not give: it returns the
    /// first of however many the client sent, never a count.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Whether `head` carries a valid WebSocket opening handshake (RFC 6455 §4.1) — the one fact
/// `route()` (`route.rs`) needs as its `has_upgrade_headers` parameter to choose between
/// `Route::Upgrade` and `Route::UpgradeRequired` for `GET /rpc` (spec §4.2, worked example
/// §12(c)). It is a pure function of a parsed head, so it lives here beside [`RequestHead`]
/// rather than in `route.rs`, which parses no headers itself. Four headers, all required —
/// spec §12(c)'s worked example shows all four on one request:
///
/// - `Upgrade` containing the token `websocket` (case-insensitive)
/// - `Connection` containing the token `Upgrade` (case-insensitive) among a comma-separated
///   list — `Connection: keep-alive, Upgrade` satisfies this exactly as well as a bare
///   `Connection: Upgrade` does (RFC 7230 §6.7, §7: both are list-valued header fields)
/// - `Sec-WebSocket-Version` exactly `13` — the only version this crate speaks, the same
///   exactness the request line's own `HTTP/1.x` check applies to the HTTP version
/// - `Sec-WebSocket-Key` present (its value is validated by the handshake itself, Task 6 —
///   this function only needs to know a key was offered at all)
pub fn is_websocket_upgrade(head: &RequestHead) -> bool {
    header_has_token(head, "Upgrade", "websocket")
        && header_has_token(head, "Connection", "upgrade")
        && head.header("Sec-WebSocket-Version") == Some("13")
        && head.header("Sec-WebSocket-Key").is_some()
}

/// Whether `name`'s header value on `head`, split on commas and trimmed, contains `token` —
/// case-insensitive on both sides. RFC 7230 §7 defines most list-valued header fields
/// (`Connection` and `Upgrade` both included, §6.7) as a comma-separated list of tokens, so
/// "the value MUST include the X token" (RFC 6455 §4.1, of both headers this backs) means
/// exactly this, not a whole-value string match.
///
/// `pub(crate)`, not private: `fence.rs`'s `decide` reuses this exact treatment for
/// `Sec-Fetch-Site` (S1, review 2026-08-23) rather than a second copy of the same
/// split/trim/case-fold logic — `Sec-Fetch-Site` is defined by Fetch Metadata as one of a
/// small set of lowercase tokens and, like `Connection`/`Upgrade`, is list-valued per RFC
/// 7230 §7.
pub(crate) fn header_has_token(head: &RequestHead, name: &str, token: &str) -> bool {
    head.header(name).is_some_and(|value| {
        value
            .split(',')
            .any(|part| part.trim().eq_ignore_ascii_case(token))
    })
}

// ---------------------------------------------------------------------------------------
// HeadError
// ---------------------------------------------------------------------------------------

/// Why [`parse_head`] could not produce a [`RequestHead`] from the bytes it was given.
///
/// Three of spec §4.1's four failure classifications live here; the module doc explains the
/// fourth (timeout), which this type cannot represent because it is not a fact about bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadError {
    /// `bytes` does not yet contain `\r\n\r\n`, and is still under `MAX_HEAD_BYTES`. Not a
    /// wire error: the caller reads more and calls [`parse_head`] again.
    Incomplete,
    /// Either `bytes` has no terminator and is already at least `MAX_HEAD_BYTES` long (the
    /// caller is never going to read further, so this is the last word), or a terminator
    /// was found but the complete head it closes — request line through the terminator,
    /// inclusive — is itself longer than `MAX_HEAD_BYTES`. The caller answers `431`
    /// ([`write_431`]).
    TooLarge,
    /// The bytes up to the terminator do not form a valid HTTP/1.1 head. The caller answers
    /// `400`. The `&'static str` is a fixed, non-secret reason for logs and tests — never a
    /// user-controlled value, so carrying it costs nothing (unlike the fence's `Verdict`,
    /// which is deliberately detail-free because a fence failure may be attacker-directed;
    /// a malformed head is just a malformed head).
    Malformed(&'static str),
}

impl std::fmt::Display for HeadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HeadError::Incomplete => write!(f, "incomplete request head"),
            HeadError::TooLarge => write!(f, "request head exceeds {MAX_HEAD_BYTES} bytes"),
            HeadError::Malformed(reason) => write!(f, "malformed request head: {reason}"),
        }
    }
}

impl std::error::Error for HeadError {}

// ---------------------------------------------------------------------------------------
// parse_head
// ---------------------------------------------------------------------------------------

/// Reads a request line and headers out of `bytes` (spec §4.1 steps 2–3). Pure: this
/// function does no IO and works only from whatever prefix of the socket the caller already
/// read.
///
/// Classification, in order:
/// 1. No `\r\n\r\n` anywhere in `bytes`: [`HeadError::TooLarge`] if `bytes.len() >=
///    MAX_HEAD_BYTES` (the caller is never going to read further, so this is the last
///    word), otherwise [`HeadError::Incomplete`].
/// 2. A `\r\n\r\n` found, but the head it closes (byte 0 through the terminator,
///    inclusive) is itself longer than `MAX_HEAD_BYTES`: [`HeadError::TooLarge`] — a
///    complete-but-oversized head is still oversized.
/// 3. Otherwise, the request line and headers between byte 0 and the terminator are
///    parsed; any violation of spec §4.1 step 2 or step 3 is [`HeadError::Malformed`].
pub fn parse_head(bytes: &[u8]) -> Result<RequestHead, HeadError> {
    parse_head_incremental(bytes, 0)
}

/// [`parse_head`], but for a caller re-parsing a buffer that grew since a previous call on a
/// shorter prefix of the same bytes: `prev_len` is that prefix's length, letting the
/// terminator search below skip re-scanning bytes an earlier call already ruled out. `0` —
/// what [`parse_head`] passes — is always correct; it is only ever wrong to pass a `prev_len`
/// greater than what an earlier call on a prefix of `bytes` actually scanned.
///
/// This exists because [`find_terminator`] rescanning from byte 0 on every call is what
/// makes a read loop that appends one read's worth of bytes and reparses the whole buffer
/// each time O(n²) — around 33 million byte comparisons per connection at `MAX_HEAD_BYTES`
/// with 1-byte reads (a Task 11 concern; nothing in this module reads a socket, so nothing
/// here is O(n²) on its own). `prev_len.saturating_sub(3)` is the earliest resumption point
/// that cannot miss a terminator: the window is 4 bytes wide, so up to 3 of its bytes could
/// already sit in the previously-scanned prefix.
pub fn parse_head_incremental(bytes: &[u8], prev_len: usize) -> Result<RequestHead, HeadError> {
    let scan_from = prev_len.saturating_sub(3);
    match find_terminator(bytes, scan_from) {
        Some(end) if end > MAX_HEAD_BYTES => Err(HeadError::TooLarge),
        Some(end) => parse_head_str(head_str(&bytes[..end - 4])?),
        None if bytes.len() >= MAX_HEAD_BYTES => Err(HeadError::TooLarge),
        None => Err(HeadError::Incomplete),
    }
}

/// The index one past the end of the first `\r\n\r\n` in `bytes` at or after `scan_from`, or
/// `None` if it does not appear. `scan_from` beyond `bytes.len()` is clamped, never a panic.
/// See [`parse_head_incremental`] for why a caller would pass anything but `0`.
fn find_terminator(bytes: &[u8], scan_from: usize) -> Option<usize> {
    let start = scan_from.min(bytes.len());
    bytes[start..]
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| start + pos + 4)
}

/// `bytes` decoded as UTF-8, or [`HeadError::Malformed`] — a hand-rolled parser only has to
/// handle `&str`, and a head that is not valid UTF-8 is not one this server will ever
/// legitimately receive (every header this crate cares about is ASCII).
fn head_str(bytes: &[u8]) -> Result<&str, HeadError> {
    std::str::from_utf8(bytes).map_err(|_| HeadError::Malformed("request head is not valid UTF-8"))
}

/// Parses the request line and headers already isolated by [`parse_head`] — `head` is
/// everything before the blank-line terminator, terminator excluded.
fn parse_head_str(head: &str) -> Result<RequestHead, HeadError> {
    // RFC 7230 §3.5 / the classic request-smuggling shape: a bare `\r` or bare `\n` is how
    // this parser's `split("\r\n")` below and a downstream line-based reader disagree about
    // where a line ends. Refused before either the request line or a single header line is
    // ever looked at, so a bare `\n` cannot fold a header into the version token, hide a
    // second header inside a value, or hide a smuggled second request.
    if !has_only_crlf_line_endings(head) {
        return Err(HeadError::Malformed("bare CR or LF in request head"));
    }

    let mut lines = head.split("\r\n");
    // `str::split` always yields at least one item, even for `""` (the empty request-line
    // case that `parse_request_line` below rejects on its own terms).
    let request_line = lines.next().unwrap_or_default();
    let (method, target) = parse_request_line(request_line)?;

    // RFC 7230 §5.1: "a client MUST NOT generate a request-target that includes a fragment
    // ... component." Refused rather than stripped: nothing valid is ever lost (no
    // conforming client sends one), and refusing is what stops a raw `#` from reaching
    // routing at all — `/rpc#frag` must never be classified as a static-asset path the way
    // it would be if `#` were silently dropped no differently than not being there. Checked
    // on the raw target, before percent-decoding, the same ordering `?` relies on just below
    // to keep `%3F`/`%23` as data rather than delimiters.
    if target.contains('#') {
        return Err(HeadError::Malformed("fragment in request-target"));
    }

    let mut headers = Vec::new();
    let mut seen_host = false;
    for line in lines {
        parse_header_line(line, &mut headers, &mut seen_host)?;
    }

    let raw_path = target.split_once('?').map_or(target, |(path, _query)| path);
    let path = percent_decode(raw_path)?;

    Ok(RequestHead {
        method: method.to_string(),
        target: target.to_string(),
        path,
        headers,
    })
}

/// `true` if every `\r` in `s` is immediately followed by `\n` and every `\n` is immediately
/// preceded by `\r` — i.e. `\r\n` is the only line terminator anywhere in `s`. A bare `\n` or
/// bare `\r` lets a request line's `split(' ')` and this module's own `split("\r\n")`
/// disagree with a downstream reader about how many lines are in the head at all, which is
/// the shape every probe in this function's caller closes off.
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

/// The request line's exactly-three space-separated tokens (spec §4.1 step 2: `METHOD SP
/// TARGET SP HTTP/1.x`). Returns `(method, target)`; the version token is checked and then
/// discarded — nothing downstream needs it beyond knowing it names the one version family
/// this crate speaks.
///
/// Splits on every space rather than `splitn(3, ' ')`, and requires there be no fourth
/// token: `splitn` folded any space-separated tokens past the second into the version
/// string, so `"HTTP/1.1 Host:evil"` — four tokens, not three — still `starts_with("HTTP/")`
/// and slipped a header-shaped tail through as if it were part of a two-space request line.
/// Requires the version token to be exactly `HTTP/1.` plus one digit: a prefix check alone
/// still accepts `"HTTP/1.1x"` (it does start with `"HTTP/1."`), so trailing garbage after
/// the digit is checked too, not just the prefix.
fn parse_request_line(line: &str) -> Result<(&str, &str), HeadError> {
    let mut parts = line.split(' ');
    let method = parts.next().filter(|s| !s.is_empty());
    let target = parts.next().filter(|s| !s.is_empty());
    let version = parts.next().filter(|s| !s.is_empty());
    let (method, target, version) = match (method, target, version, parts.next()) {
        (Some(m), Some(t), Some(v), None) => (m, t, v),
        _ => return Err(HeadError::Malformed("malformed request line")),
    };
    if !is_supported_http_version(version) {
        return Err(HeadError::Malformed(
            "request line does not carry a supported HTTP version",
        ));
    }
    Ok((method, target))
}

/// `true` for `"HTTP/1."` followed by exactly one ASCII digit and nothing else (RFC 7230
/// §2.6: `HTTP-version = "HTTP" "/" DIGIT "." DIGIT`, major version pinned to `1` — the
/// `HTTP/1.x` family this crate speaks). Rejects `"HTTP/"` and `"HTTP/9.9"` (wrong or absent
/// major version) and `"HTTP/1.1x"` (right prefix, but trailing garbage a `starts_with`
/// check cannot see).
fn is_supported_http_version(version: &str) -> bool {
    version
        .strip_prefix("HTTP/1.")
        .is_some_and(|minor| minor.len() == 1 && minor.as_bytes()[0].is_ascii_digit())
}

/// One header line. Pushes `(name, value)` onto `headers` and folds a case-insensitive
/// `Host` match into `seen_host`, refusing a second one (spec §4.1 step 2). `seen_host` is
/// threaded through rather than recomputed from `headers` so parsing stays a single pass.
fn parse_header_line(
    line: &str,
    headers: &mut Vec<(String, String)>,
    seen_host: &mut bool,
) -> Result<(), HeadError> {
    // Obsolete line folding (RFC 7230 §3.2.4): a continuation line starts with SP or HTAB.
    // Rejected outright rather than joined, same as every current HTTP server — folding is
    // a request-smuggling vector, not a compatibility nicety.
    if line.starts_with(' ') || line.starts_with('\t') {
        return Err(HeadError::Malformed("obsolete line folding"));
    }
    let colon = line
        .find(':')
        .ok_or(HeadError::Malformed("header missing colon"))?;
    let name = &line[..colon];
    // `field-name = token` (RFC 7230 §3.2), so the whole name is checked against the token
    // grammar rather than only the byte next to the colon: a space, a control byte, or any
    // other non-ASCII byte anywhere in the name — not only immediately before the colon — is
    // the same smuggling shape §3.2.4's MUST-reject names, and checking the whole token
    // subsumes that one byte-adjacent special case rather than sitting beside it.
    if !is_http_token(name) {
        return Err(HeadError::Malformed(
            "header field-name is not a valid token",
        ));
    }
    let value = line[colon + 1..].trim_matches(|c: char| c == ' ' || c == '\t');

    if name.eq_ignore_ascii_case("host") {
        if *seen_host {
            return Err(HeadError::Malformed("duplicate Host header"));
        }
        *seen_host = true;
    }
    headers.push((name.to_string(), value.to_string()));
    Ok(())
}

/// `true` if `s` is a non-empty RFC 7230 §3.2.6 `token` (`token = 1*tchar`) — the grammar a
/// header `field-name` must satisfy. Only the name is checked against this; `Host:
/// 127.0.0.1:53411`'s colon inside the *value* is untouched, since only `line[..colon]` (the
/// first colon's left side) is ever passed in here.
fn is_http_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_tchar)
}

/// One RFC 7230 §3.2.6 `tchar`: `"!" / "#" / "$" / "%" / "&" / "'" / "*" / "+" / "-" / "."
/// / "^" / "_" / "`" / "|" / "~" / DIGIT / ALPHA`.
fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Percent-decodes `s` (spec §4.1 step 3). `%XY` with `X`/`Y` hex digits (either case)
/// decodes to the byte `0xXY`; anything else after a `%` — too few bytes left, or bytes
/// that are not hex digits — is [`HeadError::Malformed`], and so is a decoded byte sequence
/// that is not valid UTF-8. Nothing here silently passes a malformed escape through
/// unchanged (deepseek's own last-resort guard returns exactly `400` here and keeps the
/// process alive, `packages/host/webserver/src/index.ts:170-180`).
///
/// Two things this function deliberately does *not* do:
/// - `+` is left as a literal `+` byte, never decoded to a space. That substitution is an
///   `application/x-www-form-urlencoded` query-string convention, not a rule of the path
///   component RFC 3986 defines and this function decodes. Task 8's asset lookup depends on
///   `path` never silently turning a `+` in a filename into a space.
/// - `%00` decodes to a NUL byte like any other `%XX` escape — NUL is valid UTF-8 (U+0000),
///   so it passes `String::from_utf8` and reaches `path` unchanged. Harmless today (nothing
///   here execs a shell with this value), but a future log line writing `path` verbatim
///   should not assume it is free of embedded NULs.
fn percent_decode(s: &str) -> Result<String, HeadError> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let hi = bytes.get(i + 1).copied().and_then(hex_value);
        let lo = bytes.get(i + 2).copied().and_then(hex_value);
        match (hi, lo) {
            (Some(hi), Some(lo)) => {
                out.push((hi << 4) | lo);
                i += 3;
            }
            _ if i + 2 >= bytes.len() => {
                return Err(HeadError::Malformed(
                    "truncated percent-escape in request target",
                ));
            }
            _ => {
                return Err(HeadError::Malformed(
                    "invalid percent-escape in request target",
                ));
            }
        }
    }
    String::from_utf8(out)
        .map_err(|_| HeadError::Malformed("request target percent-decodes to invalid UTF-8"))
}

/// One hex digit, either case, or `None`.
fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------
// Response writers
// ---------------------------------------------------------------------------------------
//
// Every writer takes `&mut dyn Write` (never a concrete `TcpStream`) so each is testable
// against a `Vec<u8>` with no socket involved. Header order and the exact body text below
// are this module's own choice where the design doc does not pin one; where it does (403's
// body and `Connection: close`, spec §5.5 / Global Constraint 5; 405's `Allow`; 426's
// `Connection: Upgrade` + `Upgrade: websocket`), the writer matches it byte for byte and a
// test pins it.
//
// Every writer that takes a caller-supplied string calls `reject_crlf` on it first, before
// writing anything: a value containing a bare `\r` or `\n` could splice a second header line
// (or, in a body, something shaped like a second response) into the bytes below it. Nothing
// calls one of these writers with attacker-shaped input today — every caller passes a
// build-time constant — but they are `pub fn`s in the crate that parses attacker-shaped
// bytes, and Tasks 8 and 11 (unwritten, and written by other agents) are exactly the kind of
// future caller that could stop passing a literal without anyone here noticing.

/// Refuses `value` if it contains a bare `\r` or `\n`. `debug_assert`s first, so a caller
/// that passes anything but a literal trips it immediately in a dev/test build (mirroring
/// `crates/core/src/recovery.rs`'s `recovery_for` — loud in debug, graceful in release); the
/// `Err` after it is release's actual defense, once one of the writers below has a caller
/// that is not a build-time constant.
fn reject_crlf(value: &str) -> io::Result<()> {
    if value.contains(['\r', '\n']) {
        debug_assert!(
            false,
            "response writer parameter must not contain CR or LF: {value:?}"
        );
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "response writer parameter contains CR or LF",
        ));
    }
    Ok(())
}

/// `101 Switching Protocols` — the WebSocket upgrade response (spec §4.1, §12(c)).
/// `accept_key` is `tungstenite::handshake::derive_accept_key`'s output over the client's
/// `Sec-WebSocket-Key`. The echoed subprotocol is the fixed literal `hephaestus.v1`, never a
/// parameter: the whole point of the two-subprotocol handshake (spec §5.3) is that the
/// secret the client sent is never in this response, and hard-coding the echo makes that a
/// property of the code rather than a discipline every caller has to remember.
///
/// **Precondition:** the caller MUST already have verified the client's
/// `Sec-WebSocket-Protocol` request header actually offered `hephaestus.v1` — true of a
/// request `auth::check` admitted via `Carrier::Subprotocol` (Task 6 enforces this, spec
/// §5.3), and **only** of that carrier (S5, review 2026-08-23): `Carrier::Bearer` — the
/// `/healthz` probe's carrier — never reads `Sec-WebSocket-Protocol` at all, so an admission
/// over `Bearer` proves nothing about what the client offered and must never reach this
/// function. Hard-coding the echo is correct *because* of the `Subprotocol` check, not on its
/// own: if it were ever skipped, relaxed, or fed a `Bearer`-admitted request, this would echo
/// a subprotocol the client never offered, and RFC 6455 §4.1 requires every conforming client
/// to fail the connection when that happens — silently, from this crate's side, since the
/// failure is entirely the browser's.
pub fn write_101(w: &mut dyn Write, accept_key: &str) -> io::Result<()> {
    reject_crlf(accept_key)?;
    write!(w, "HTTP/1.1 101 Switching Protocols\r\n")?;
    write!(w, "Upgrade: websocket\r\n")?;
    write!(w, "Connection: Upgrade\r\n")?;
    write!(w, "Sec-WebSocket-Accept: {accept_key}\r\n")?;
    write!(w, "Sec-WebSocket-Protocol: hephaestus.v1\r\n")?;
    write!(w, "\r\n")
}

/// `200 OK` with `content_type`, `cache_control`, and `body` — the answer for a `GET` (spec
/// §4.2; the health body, §6.4; a static-asset hit, §7.2). `cache_control` is a parameter,
/// not a fixed string, because spec §7.4 pins two different values by which path answered —
/// `public, max-age=31536000, immutable` under `/assets/`, `no-cache` everywhere else
/// including `index.html` — and this module has no idea which one that was; the caller does.
pub fn write_200(
    w: &mut dyn Write,
    content_type: &str,
    cache_control: &str,
    body: &[u8],
) -> io::Result<()> {
    reject_crlf(content_type)?;
    reject_crlf(cache_control)?;
    write!(w, "HTTP/1.1 200 OK\r\n")?;
    write!(w, "Content-Type: {content_type}\r\n")?;
    write!(w, "Cache-Control: {cache_control}\r\n")?;
    write!(w, "Content-Length: {}\r\n", body.len())?;
    write!(w, "\r\n")?;
    w.write_all(body)
}

/// `200 OK` for a `HEAD` request: the same headers [`write_200`] would send for a body of
/// `content_length` bytes, but no body follows (RFC 7231 §4.3.2 — a `HEAD` response reports
/// the entity's headers without the entity). `/healthz` and a static-asset hit both answer
/// `HEAD` this way (spec §4.2 route table, §7.2); `cache_control` carries the same spec §7.4
/// split [`write_200`] does.
pub fn write_200_head(
    w: &mut dyn Write,
    content_type: &str,
    cache_control: &str,
    content_length: usize,
) -> io::Result<()> {
    reject_crlf(content_type)?;
    reject_crlf(cache_control)?;
    write!(w, "HTTP/1.1 200 OK\r\n")?;
    write!(w, "Content-Type: {content_type}\r\n")?;
    write!(w, "Cache-Control: {cache_control}\r\n")?;
    write!(w, "Content-Length: {content_length}\r\n")?;
    write!(w, "\r\n")
}

/// `400 Bad Request` — [`parse_head`] returned [`HeadError::Malformed`] (spec §4.1 step 2,
/// §5.5). The module doc originally ruled this status out as having "no fixed shape worth
/// pinning byte-for-byte" and left it the one status this crate answers with no dedicated
/// writer; that left `400` — the status an attacker reaches most easily — as the only one
/// Task 11 would have had to hand-roll itself with no test pinning its bytes, unlike `431`,
/// which is strictly rarer and already had one. Carries `Connection: close`; see
/// [`write_431`]'s doc for why.
pub fn write_400(w: &mut dyn Write) -> io::Result<()> {
    let body = b"bad request";
    write!(w, "HTTP/1.1 400 Bad Request\r\n")?;
    write!(w, "Connection: close\r\n")?;
    write!(w, "Content-Type: text/plain\r\n")?;
    write!(w, "Content-Length: {}\r\n", body.len())?;
    write!(w, "\r\n")?;
    w.write_all(body)
}

/// `403 Forbidden` — every fence and auth rejection (spec §5.5, Global Constraint 5). The
/// body is exactly `forbidden`, the connection closes, and nothing here names which check
/// failed: a rejection is logged by the caller with the failed check (spec §5.5), never
/// echoed to the peer that triggered it.
pub fn write_403(w: &mut dyn Write) -> io::Result<()> {
    let body = b"forbidden";
    write!(w, "HTTP/1.1 403 Forbidden\r\n")?;
    write!(w, "Connection: close\r\n")?;
    write!(w, "Content-Type: text/plain\r\n")?;
    write!(w, "Content-Length: {}\r\n", body.len())?;
    write!(w, "\r\n")?;
    w.write_all(body)
}

/// `404 Not Found` — an asset miss with a listed extension (spec §7.2); never used for
/// `/rpc` or `/healthz`, which are exact routes with their own statuses.
pub fn write_404(w: &mut dyn Write) -> io::Result<()> {
    let body = b"not found";
    write!(w, "HTTP/1.1 404 Not Found\r\n")?;
    write!(w, "Content-Type: text/plain\r\n")?;
    write!(w, "Content-Length: {}\r\n", body.len())?;
    write!(w, "\r\n")?;
    w.write_all(body)
}

/// `405 Method Not Allowed` with `allow` written verbatim as the `Allow` header's value
/// (e.g. `"GET"` or `"GET, HEAD"`) — spec §4.2's route table names a different `Allow` per
/// route, so this writer never hard-codes one.
pub fn write_405(w: &mut dyn Write, allow: &str) -> io::Result<()> {
    reject_crlf(allow)?;
    let body = b"method not allowed";
    write!(w, "HTTP/1.1 405 Method Not Allowed\r\n")?;
    write!(w, "Allow: {allow}\r\n")?;
    write!(w, "Content-Type: text/plain\r\n")?;
    write!(w, "Content-Length: {}\r\n", body.len())?;
    write!(w, "\r\n")?;
    w.write_all(body)
}

/// `426 Upgrade Required` — `GET /rpc` without upgrade headers (spec §4.2). `Connection:
/// Upgrade` and `Upgrade: websocket` are fixed, matching deepseek's answer on the same path
/// (`packages/client/connection/src/index.ts:150-155`).
pub fn write_426(w: &mut dyn Write) -> io::Result<()> {
    let body = b"upgrade required";
    write!(w, "HTTP/1.1 426 Upgrade Required\r\n")?;
    write!(w, "Connection: Upgrade\r\n")?;
    write!(w, "Upgrade: websocket\r\n")?;
    write!(w, "Content-Type: text/plain\r\n")?;
    write!(w, "Content-Length: {}\r\n", body.len())?;
    write!(w, "\r\n")?;
    w.write_all(body)
}

/// `431 Request Header Fields Too Large` — [`parse_head`] returned [`HeadError::TooLarge`]
/// (spec §4.1 step 1). Carries `Connection: close`, like [`write_400`] and unlike every
/// `2xx` writer above: both `400` and `431` are written when the head could not be fully
/// consumed, so the socket may still hold unread bytes this crate has no framing left to
/// make sense of — the same reasoning [`write_403`]'s `Connection: close` already applies to
/// a fence rejection (spec §5.5, Global Constraint 5), extended to the two statuses that are
/// written when the request line and headers were never fully read to begin with.
pub fn write_431(w: &mut dyn Write) -> io::Result<()> {
    let body = b"request header fields too large";
    write!(w, "HTTP/1.1 431 Request Header Fields Too Large\r\n")?;
    write!(w, "Connection: close\r\n")?;
    write!(w, "Content-Type: text/plain\r\n")?;
    write!(w, "Content-Length: {}\r\n", body.len())?;
    write!(w, "\r\n")?;
    w.write_all(body)
}

/// `503 Service Unavailable` with `body` — the empty-asset-table answer (spec §7.1, §7.2),
/// whose message names the build command. `body` is a parameter rather than a fixed string
/// because this module has no business knowing what the asset table would say.
pub fn write_503(w: &mut dyn Write, body: &str) -> io::Result<()> {
    reject_crlf(body)?;
    write!(w, "HTTP/1.1 503 Service Unavailable\r\n")?;
    write!(w, "Content-Type: text/plain\r\n")?;
    write!(w, "Content-Length: {}\r\n", body.len())?;
    write!(w, "\r\n")?;
    w.write_all(body.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    // -----------------------------------------------------------------------------------
    // parse_head — request-line variants
    // -----------------------------------------------------------------------------------

    #[test]
    fn request_line_get_root_http11_parses() {
        let head = parse_head(b"GET / HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(head.method, "GET");
        assert_eq!(head.target, "/");
        assert_eq!(head.path, "/");
        assert!(head.headers.is_empty());
    }

    #[test]
    fn request_line_head_parses() {
        let head = parse_head(b"HEAD / HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(head.method, "HEAD");
    }

    #[test]
    fn request_line_post_parses() {
        let head = parse_head(b"POST /rpc HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(head.method, "POST");
        assert_eq!(head.target, "/rpc");
    }

    #[test]
    fn request_line_missing_version_is_malformed() {
        let result = parse_head(b"GET /rpc\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn request_line_two_token_line_is_malformed() {
        // A different concrete two-token line than the "missing version" case above, per
        // the plan's separate enumeration of the two (Task 3): the failure mode is the
        // same (fewer than three space-separated tokens), covered with distinct input.
        let result = parse_head(b"FOO BAR\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn request_line_bad_version_prefix_is_malformed() {
        let result = parse_head(b"GET / FTP/1.1\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn empty_request_line_is_malformed() {
        let result = parse_head(b"\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn request_line_with_extra_space_separated_token_is_malformed() {
        // Adversarial probe: `splitn(3, ' ')` used to fold this fourth token into the
        // version string, so `"HTTP/1.1 Host:evil"` still `starts_with("HTTP/")` and the
        // line parsed as if it were `GET / HTTP/1.1` with a header-shaped tail silently
        // dropped — no error, and the tail never reached header parsing either.
        let result = parse_head(b"GET / HTTP/1.1 Host:evil\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn request_line_version_http_slash_only_is_malformed() {
        let result = parse_head(b"GET / HTTP/\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn request_line_version_wrong_major_is_malformed() {
        // Distinct from `request_line_bad_version_prefix_is_malformed` above (a different
        // scheme entirely, "FTP"): this one has the right scheme text and wrong version.
        let result = parse_head(b"GET / HTTP/9.9\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn request_line_version_trailing_garbage_is_malformed() {
        // A `starts_with("HTTP/1.")` prefix check alone would still accept this.
        let result = parse_head(b"GET / HTTP/1.1x\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn request_line_version_http_1_0_is_supported() {
        // The crate speaks the `HTTP/1.x` family, not only the literal `HTTP/1.1` every
        // other test here happens to use.
        let head = parse_head(b"GET / HTTP/1.0\r\n\r\n").unwrap();
        assert_eq!(head.method, "GET");
    }

    // -----------------------------------------------------------------------------------
    // parse_head — bare CR or bare LF anywhere in the head is malformed
    // -----------------------------------------------------------------------------------
    //
    // RFC 7230 §3.5's classic request-smuggling shape: a line terminator this parser and a
    // downstream reader disagree about. All four probes below used to parse successfully.

    #[test]
    fn bare_lf_swallows_host_header_into_version_token_is_now_malformed() {
        // Was: parses with `headers == []` — the bare `\n` never ends the request line for
        // `split("\r\n")`, so `Host: 127.0.0.1:1` becomes part of the discarded version
        // token instead of a header.
        let result = parse_head(b"GET / HTTP/1.1\nHost: 127.0.0.1:1\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn bare_lf_between_duplicate_host_headers_is_now_malformed() {
        // Was: parses as one header valued `"a\nHost: b"` — duplicate-`Host` detection
        // never fires because `split("\r\n")` never splits the two `Host` lines apart.
        let result = parse_head(b"GET / HTTP/1.1\r\nHost: a\nHost: b\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn bare_cr_inside_a_header_line_is_malformed() {
        let result = parse_head(b"GET / HTTP/1.1\r\nX-Foo: a\rX-Bar: b\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn bare_cr_at_the_end_of_the_head_is_malformed() {
        // A lone `\r` immediately before the real `\r\n\r\n` terminator — the terminator
        // search still finds `\r\n\r\n`, but the byte just before it is an unpaired `\r`.
        let result = parse_head(b"GET / HTTP/1.1\r\nX-Foo: bar\r\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    // -----------------------------------------------------------------------------------
    // parse_head — incomplete / too large
    // -----------------------------------------------------------------------------------

    #[test]
    fn missing_terminator_is_incomplete() {
        let result = parse_head(b"GET / HTTP/1.1\r\nHost: x");
        assert_eq!(result, Err(HeadError::Incomplete));
    }

    #[test]
    fn empty_buffer_is_incomplete() {
        assert_eq!(parse_head(b""), Err(HeadError::Incomplete));
    }

    /// Builds a well-formed, terminated head of exactly `total_len` bytes by padding one
    /// header's value, so the cap-boundary tests below never hand-count a magic number —
    /// the padding length is derived from `total_len` and the fixed skeleton's own
    /// measured length.
    fn build_padded_head(total_len: usize) -> Vec<u8> {
        let prefix = b"GET / HTTP/1.1\r\nX-Pad: ";
        let suffix = b"\r\n\r\n";
        let pad_len = total_len
            .checked_sub(prefix.len() + suffix.len())
            .expect("total_len must be large enough to hold the fixed skeleton");
        let mut head = Vec::with_capacity(total_len);
        head.extend_from_slice(prefix);
        head.extend(std::iter::repeat_n(b'a', pad_len));
        head.extend_from_slice(suffix);
        head
    }

    #[test]
    fn head_exactly_at_cap_with_terminator_parses() {
        let head = build_padded_head(MAX_HEAD_BYTES);
        assert_eq!(head.len(), MAX_HEAD_BYTES);
        assert!(parse_head(&head).is_ok());
    }

    #[test]
    fn head_one_byte_over_cap_is_too_large() {
        let head = build_padded_head(MAX_HEAD_BYTES + 1);
        assert_eq!(head.len(), MAX_HEAD_BYTES + 1);
        assert_eq!(parse_head(&head), Err(HeadError::TooLarge));
    }

    #[test]
    fn no_terminator_under_cap_is_incomplete() {
        let head = vec![b'a'; MAX_HEAD_BYTES - 1];
        assert_eq!(parse_head(&head), Err(HeadError::Incomplete));
    }

    #[test]
    fn no_terminator_at_cap_is_too_large() {
        let head = vec![b'a'; MAX_HEAD_BYTES];
        assert_eq!(parse_head(&head), Err(HeadError::TooLarge));
    }

    #[test]
    fn incomplete_only_when_under_cap_for_every_length_up_to_cap_plus_one() {
        // Property (spec §4.1 step 1): `parse_head` must answer `Incomplete` for a head
        // that has not arrived in full, so a Task 11 read loop knows to read more — but it
        // must NEVER answer `Incomplete` once `bytes.len() >= MAX_HEAD_BYTES`, or that same
        // loop could read forever past the cap. Checked with no terminator present (the
        // shape that actually reaches the `find_terminator(..) == None` arm) across every
        // length from empty up to one past the cap, so an off-by-one in the guard is caught
        // rather than only implied by the two boundary tests above.
        for len in 0..=(MAX_HEAD_BYTES + 1) {
            let bytes = vec![b'a'; len];
            let result = parse_head(&bytes);
            if len < MAX_HEAD_BYTES {
                assert_eq!(result, Err(HeadError::Incomplete), "len {len} under cap");
            } else {
                assert_ne!(
                    result,
                    Err(HeadError::Incomplete),
                    "len {len} at or over cap"
                );
            }
        }
    }

    // -----------------------------------------------------------------------------------
    // parse_head_incremental — the resume-offset variant `find_terminator` needs to stay
    // O(n) across a Task 11 read loop's repeated calls on a growing buffer
    // -----------------------------------------------------------------------------------

    #[test]
    fn parse_head_incremental_matches_parse_head_for_a_fresh_buffer() {
        let head = b"GET / HTTP/1.1\r\nHost: 127.0.0.1:1\r\n\r\n";
        assert_eq!(parse_head(head), parse_head_incremental(head, 0));
    }

    #[test]
    fn parse_head_incremental_finds_a_terminator_straddling_the_resume_point() {
        // Simulates a Task 11 read loop appending one byte at a time and re-parsing after
        // each read, `prev_len` always the previous call's buffer length — the shape that
        // makes a naive rescan-from-0 O(n²), and the shape whose terminator-spanning resume
        // point (`prev_len.saturating_sub(3)`, not `prev_len`) is easy to get off by one:
        // without backing up 3 bytes, a scan starting exactly at `prev_len` can start
        // mid-terminator and never find a `\r\n\r\n` that straddles the boundary.
        let full = b"GET / HTTP/1.1\r\nHost: a\r\n\r\n";
        let mut prev_len = 0;
        for grown_len in 1..=full.len() {
            let result = parse_head_incremental(&full[..grown_len], prev_len);
            if grown_len == full.len() {
                assert!(
                    result.is_ok(),
                    "the complete head must parse once all bytes arrive"
                );
            } else {
                assert_eq!(
                    result,
                    Err(HeadError::Incomplete),
                    "byte {grown_len} of {} must still be Incomplete",
                    full.len()
                );
            }
            prev_len = grown_len;
        }
    }

    #[test]
    fn find_terminator_scan_from_beyond_len_is_clamped_not_panicking() {
        assert_eq!(find_terminator(b"abc", 100), None);
    }

    // -----------------------------------------------------------------------------------
    // parse_head — headers: duplicate Host, obsolete folding, missing colon
    // -----------------------------------------------------------------------------------

    #[test]
    fn duplicate_host_is_malformed() {
        let result = parse_head(b"GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn obsolete_line_folding_with_space_is_malformed() {
        let result = parse_head(b"GET / HTTP/1.1\r\nX-Foo: bar\r\n baz\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn obsolete_line_folding_with_tab_is_malformed() {
        let result = parse_head(b"GET / HTTP/1.1\r\nX-Foo: bar\r\n\tbaz\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn header_with_no_colon_is_malformed() {
        let result = parse_head(b"GET / HTTP/1.1\r\nX-Foo\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn whitespace_before_header_colon_is_malformed() {
        // RFC 7230 §3.2.4: a server MUST reject this — a second, quieter smuggling vector
        // beside obsolete line folding.
        let result = parse_head(b"GET / HTTP/1.1\r\nX-Foo : bar\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn header_value_whitespace_is_trimmed() {
        let head = parse_head(b"GET / HTTP/1.1\r\nX-Foo:    bar  \r\n\r\n").unwrap();
        assert_eq!(head.header("X-Foo"), Some("bar"));
    }

    #[test]
    fn header_name_with_internal_space_is_malformed() {
        // A space *inside* the name, not just adjacent to the colon — the same smuggling
        // shape `whitespace_before_header_colon_is_malformed` above covers, just moved.
        let result = parse_head(b"GET / HTTP/1.1\r\nX A: v\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn header_name_with_control_byte_is_malformed() {
        let result = parse_head(b"GET / HTTP/1.1\r\nX-\x01A: v\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn header_name_with_non_ascii_is_malformed() {
        // "X-\u{e9}: v" — 'é' encoded as its two raw UTF-8 bytes (0xC3 0xA9), not an escape,
        // since a `tchar` is ASCII-only and this byte sequence must actually reach the
        // parser as UTF-8 to prove the *name* check (not `head_str`'s earlier UTF-8 check)
        // is what rejects it.
        let result = parse_head(b"GET / HTTP/1.1\r\nX-\xc3\xa9: v\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn host_header_colon_inside_value_still_parses() {
        // FIX D must not regress this: only `name` is checked against the token grammar,
        // never `value`, so `Host`'s own colon-bearing value is untouched.
        let head = parse_head(b"GET / HTTP/1.1\r\nHost: 127.0.0.1:53411\r\n\r\n").unwrap();
        assert_eq!(head.header("Host"), Some("127.0.0.1:53411"));
    }

    // -----------------------------------------------------------------------------------
    // parse_head — case-insensitive lookup and duplicate detection, together
    // -----------------------------------------------------------------------------------

    #[test]
    fn header_lookup_is_case_insensitive_and_still_detects_duplicates() {
        // Property 1: lookup is case-insensitive regardless of how the client cased it or
        // how the caller cased the query.
        let head = parse_head(b"GET / HTTP/1.1\r\nHost: 127.0.0.1:53411\r\n\r\n").unwrap();
        assert_eq!(head.header("host"), Some("127.0.0.1:53411"));
        assert_eq!(head.header("HOST"), Some("127.0.0.1:53411"));
        assert_eq!(head.header("Host"), Some("127.0.0.1:53411"));
        assert_eq!(head.header("missing"), None);

        // Property 2: that same case-insensitive comparison is what duplicate detection
        // uses, so varying the second header's case does not defeat it — a naive
        // exact-string check would let "Host" and "HOST" both through as "different"
        // headers.
        let dup = parse_head(b"GET / HTTP/1.1\r\nHost: a\r\nHOST: b\r\n\r\n");
        assert!(matches!(dup, Err(HeadError::Malformed(_))));
        let dup_lower = parse_head(b"GET / HTTP/1.1\r\nHost: a\r\nhost: b\r\n\r\n");
        assert!(matches!(dup_lower, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn headers_preserve_receipt_order_as_a_vec() {
        let head = parse_head(
            b"GET /rpc?x=1 HTTP/1.1\r\nHost: 127.0.0.1:53411\r\nSec-WebSocket-Protocol: hephaestus.v1\r\n\r\n",
        )
        .unwrap();
        assert_eq!(head.method, "GET");
        assert_eq!(head.target, "/rpc?x=1");
        assert_eq!(head.path, "/rpc");
        assert_eq!(
            head.headers,
            vec![
                ("Host".to_string(), "127.0.0.1:53411".to_string()),
                (
                    "Sec-WebSocket-Protocol".to_string(),
                    "hephaestus.v1".to_string()
                ),
            ]
        );
    }

    // -----------------------------------------------------------------------------------
    // parse_head — percent-decoding
    // -----------------------------------------------------------------------------------

    #[test]
    fn percent_encoded_dot_dot_slash_decodes() {
        let head = parse_head(b"GET /%2e%2e%2f HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(head.path, "/../");
        // The raw target is untouched — only `path` is decoded.
        assert_eq!(head.target, "/%2e%2e%2f");
    }

    #[test]
    fn percent_encoded_literal_percent_decodes() {
        let head = parse_head(b"GET /100%25 HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(head.path, "/100%");
    }

    #[test]
    fn percent_escape_invalid_hex_is_malformed() {
        let result = parse_head(b"GET /%zz HTTP/1.1\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn percent_escape_trailing_percent_is_malformed() {
        let result = parse_head(b"GET /abc% HTTP/1.1\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn percent_escape_truncated_single_hex_digit_is_malformed() {
        let result = parse_head(b"GET /abc%a HTTP/1.1\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn percent_escape_decoding_to_invalid_utf8_is_malformed() {
        // %ff alone is never valid UTF-8.
        let result = parse_head(b"GET /%ff HTTP/1.1\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn query_string_is_not_part_of_decoded_path() {
        let head = parse_head(b"GET /rpc?x=1%2e2 HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(head.target, "/rpc?x=1%2e2");
        assert_eq!(head.path, "/rpc");
    }

    // -----------------------------------------------------------------------------------
    // parse_head — fragment in the request-target (RFC 7230 §5.1)
    // -----------------------------------------------------------------------------------

    #[test]
    fn percent_encoded_hash_is_preserved_as_data() {
        // `%23` is data (a literal `#` byte inside the path), not a fragment delimiter —
        // checked on the raw target before percent-decoding, same as `%3F` surviving as
        // data rather than being treated as a `?` delimiter.
        let head = parse_head(b"GET /100%23 HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(head.path, "/100#");
    }

    #[test]
    fn fragment_in_target_is_malformed() {
        // Adversarial probe: was `path == "/rpc#frag"`, which does not exact-match `/rpc`
        // in the route table and falls through to the SPA fallback — `GET /rpc#frag`
        // answered `200 index.html` instead of ever reaching the WebSocket-upgrade
        // classification.
        let result = parse_head(b"GET /rpc#frag HTTP/1.1\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    #[test]
    fn fragment_after_query_in_target_is_malformed() {
        let result = parse_head(b"GET /rpc?x=1#frag HTTP/1.1\r\n\r\n");
        assert!(matches!(result, Err(HeadError::Malformed(_))));
    }

    // -----------------------------------------------------------------------------------
    // HeadError
    // -----------------------------------------------------------------------------------

    #[test]
    fn head_error_display_is_human_readable() {
        assert_eq!(
            HeadError::Malformed("duplicate Host header").to_string(),
            "malformed request head: duplicate Host header"
        );
        assert_eq!(
            HeadError::TooLarge.to_string(),
            format!("request head exceeds {MAX_HEAD_BYTES} bytes")
        );
        assert_eq!(HeadError::Incomplete.to_string(), "incomplete request head");
    }

    // -----------------------------------------------------------------------------------
    // is_websocket_upgrade
    // -----------------------------------------------------------------------------------

    /// Spec §12(c)'s worked example upgrade headers, unchanged.
    fn upgrade_head() -> RequestHead {
        parse_head(
            b"GET /rpc HTTP/1.1\r\nHost: 127.0.0.1:53411\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        )
        .unwrap()
    }

    #[test]
    fn is_websocket_upgrade_true_when_all_four_headers_present() {
        assert!(is_websocket_upgrade(&upgrade_head()));
    }

    #[test]
    fn is_websocket_upgrade_false_when_upgrade_header_missing() {
        let head = parse_head(
            b"GET /rpc HTTP/1.1\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: k\r\n\r\n",
        )
        .unwrap();
        assert!(!is_websocket_upgrade(&head));
    }

    #[test]
    fn is_websocket_upgrade_false_when_connection_header_missing() {
        let head = parse_head(
            b"GET /rpc HTTP/1.1\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: k\r\n\r\n",
        )
        .unwrap();
        assert!(!is_websocket_upgrade(&head));
    }

    #[test]
    fn is_websocket_upgrade_false_when_version_header_missing() {
        let head = parse_head(
            b"GET /rpc HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: k\r\n\r\n",
        )
        .unwrap();
        assert!(!is_websocket_upgrade(&head));
    }

    #[test]
    fn is_websocket_upgrade_false_when_key_header_missing() {
        let head = parse_head(
            b"GET /rpc HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\r\n",
        )
        .unwrap();
        assert!(!is_websocket_upgrade(&head));
    }

    #[test]
    fn is_websocket_upgrade_false_when_version_is_wrong() {
        // This crate speaks exactly one WebSocket version, same as the HTTP version check.
        let head = parse_head(
            b"GET /rpc HTTP/1.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 8\r\nSec-WebSocket-Key: k\r\n\r\n",
        )
        .unwrap();
        assert!(!is_websocket_upgrade(&head));
    }

    #[test]
    fn is_websocket_upgrade_true_with_comma_separated_connection_list() {
        let head = parse_head(
            b"GET /rpc HTTP/1.1\r\nUpgrade: websocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: k\r\n\r\n",
        )
        .unwrap();
        assert!(is_websocket_upgrade(&head));
    }

    #[test]
    fn is_websocket_upgrade_true_with_case_insensitive_tokens() {
        let head = parse_head(
            b"GET /rpc HTTP/1.1\r\nUpgrade: WebSocket\r\nConnection: upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: k\r\n\r\n",
        )
        .unwrap();
        assert!(is_websocket_upgrade(&head));
    }

    // -----------------------------------------------------------------------------------
    // Response writers — exact bytes
    // -----------------------------------------------------------------------------------

    #[test]
    fn write_101_emits_exact_bytes() {
        let mut buf = Vec::new();
        // The RFC 6455 worked example, also gateway-crate.md §12(c)'s and this crate's own
        // `derive_accept_key_matches_rfc_6455_worked_example` (lib.rs) pinned pair.
        write_101(&mut buf, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=").unwrap();
        let expected = "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
             Sec-WebSocket-Protocol: hephaestus.v1\r\n\
             \r\n";
        assert_eq!(buf, expected.as_bytes());
        // The secret must never appear in the upgrade response under any circumstance.
        assert!(!String::from_utf8_lossy(&buf).contains("auth"));
    }

    #[test]
    fn write_200_emits_exact_bytes() {
        let mut buf = Vec::new();
        write_200(&mut buf, "application/json", "no-cache", b"{\"ok\":true}").unwrap();
        let expected = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-cache\r\nContent-Length: {}\r\n\r\n{{\"ok\":true}}",
            b"{\"ok\":true}".len()
        );
        assert_eq!(buf, expected.as_bytes());
    }

    #[test]
    fn write_200_emits_exact_bytes_for_immutable_assets() {
        // Spec §7.4's other `Cache-Control` value — content-hashed output under `/assets/`.
        let mut buf = Vec::new();
        let body = b"console.log(1);";
        write_200(
            &mut buf,
            "text/javascript",
            "public, max-age=31536000, immutable",
            body,
        )
        .unwrap();
        let expected = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nCache-Control: public, max-age=31536000, immutable\r\nContent-Length: {}\r\n\r\nconsole.log(1);",
            body.len()
        );
        assert_eq!(buf, expected.as_bytes());
    }

    #[test]
    fn write_200_head_emits_headers_only_no_body() {
        let mut buf = Vec::new();
        write_200_head(
            &mut buf,
            "text/javascript",
            "public, max-age=31536000, immutable",
            12345,
        )
        .unwrap();
        let expected = "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nCache-Control: public, max-age=31536000, immutable\r\nContent-Length: 12345\r\n\r\n";
        assert_eq!(buf, expected.as_bytes());
    }

    #[test]
    fn write_200_head_emits_no_cache_for_non_asset() {
        // Spec §7.4's other `Cache-Control` value, exercised on the `HEAD` writer too.
        let mut buf = Vec::new();
        write_200_head(&mut buf, "application/json", "no-cache", 2).unwrap();
        let expected = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-cache\r\nContent-Length: 2\r\n\r\n";
        assert_eq!(buf, expected.as_bytes());
    }

    #[test]
    fn write_400_emits_exact_bytes_and_connection_close() {
        let mut buf = Vec::new();
        write_400(&mut buf).unwrap();
        let body = "bad request";
        let expected = format!(
            "HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(buf, expected.as_bytes());
    }

    #[test]
    fn write_403_emits_exact_bytes_forbidden_body_and_connection_close() {
        let mut buf = Vec::new();
        write_403(&mut buf).unwrap();
        let body = "forbidden";
        let expected = format!(
            "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(buf, expected.as_bytes());
        // Isolate the two Constraint-5 properties explicitly, so a future refactor that
        // reorders headers still trips this test if either property is lost.
        let text = String::from_utf8(buf).unwrap();
        assert!(text.contains("Connection: close\r\n"));
        assert!(text.ends_with("forbidden"));
    }

    #[test]
    fn write_404_emits_exact_bytes() {
        let mut buf = Vec::new();
        write_404(&mut buf).unwrap();
        let body = "not found";
        let expected = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(buf, expected.as_bytes());
    }

    #[test]
    fn write_405_carries_the_given_allow_get_only() {
        let mut buf = Vec::new();
        write_405(&mut buf, "GET").unwrap();
        let body = "method not allowed";
        let expected = format!(
            "HTTP/1.1 405 Method Not Allowed\r\nAllow: GET\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(buf, expected.as_bytes());
    }

    #[test]
    fn write_405_carries_the_given_allow_get_and_head() {
        // Proves the `Allow` value flows through rather than being hard-coded to the
        // previous test's "GET".
        let mut buf = Vec::new();
        write_405(&mut buf, "GET, HEAD").unwrap();
        let body = "method not allowed";
        let expected = format!(
            "HTTP/1.1 405 Method Not Allowed\r\nAllow: GET, HEAD\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(buf, expected.as_bytes());
    }

    #[test]
    fn write_426_emits_exact_bytes() {
        let mut buf = Vec::new();
        write_426(&mut buf).unwrap();
        let body = "upgrade required";
        let expected = format!(
            "HTTP/1.1 426 Upgrade Required\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(buf, expected.as_bytes());
    }

    #[test]
    fn write_431_emits_exact_bytes() {
        let mut buf = Vec::new();
        write_431(&mut buf).unwrap();
        let body = "request header fields too large";
        let expected = format!(
            "HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(buf, expected.as_bytes());
    }

    #[test]
    fn write_503_emits_exact_bytes_with_given_body() {
        let mut buf = Vec::new();
        write_503(&mut buf, "the build command").unwrap();
        let body = "the build command";
        let expected = format!(
            "HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(buf, expected.as_bytes());
    }

    // -----------------------------------------------------------------------------------
    // Response writers — CRLF injection in a caller-supplied parameter is refused
    // -----------------------------------------------------------------------------------
    //
    // `reject_crlf` `debug_assert`s before returning an `Err`, so under `cargo test`'s debug
    // build these trip the assert (a panic), not a graceful return; release still needs the
    // graceful path once one of these writers has a caller that is not a literal. Mirrors
    // `crates/core/src/recovery.rs`'s
    // `tool_class_errors_are_loud_in_debug_graceful_in_release` so both profiles are checked
    // by the same test regardless of which one runs it.

    #[test]
    fn write_101_rejects_crlf_injection_in_accept_key() {
        let result = std::panic::catch_unwind(|| {
            let mut buf = Vec::new();
            let outcome = write_101(&mut buf, "abc\r\nX-Injected: yes");
            (outcome, buf)
        });
        if cfg!(debug_assertions) {
            assert!(
                result.is_err(),
                "CRLF in accept_key must trip the debug_assert"
            );
        } else {
            let (outcome, buf) = result.unwrap();
            assert_eq!(outcome.unwrap_err().kind(), io::ErrorKind::InvalidInput);
            assert!(
                buf.is_empty(),
                "a rejected writer must not write partial output"
            );
        }
    }

    #[test]
    fn write_200_rejects_crlf_injection_in_content_type() {
        let result = std::panic::catch_unwind(|| {
            let mut buf = Vec::new();
            let outcome = write_200(&mut buf, "text/plain\r\nX-Injected: yes", "no-cache", b"x");
            (outcome, buf)
        });
        if cfg!(debug_assertions) {
            assert!(
                result.is_err(),
                "CRLF in content_type must trip the debug_assert"
            );
        } else {
            let (outcome, buf) = result.unwrap();
            assert_eq!(outcome.unwrap_err().kind(), io::ErrorKind::InvalidInput);
            assert!(buf.is_empty());
        }
    }

    #[test]
    fn write_200_rejects_crlf_injection_in_cache_control() {
        let result = std::panic::catch_unwind(|| {
            let mut buf = Vec::new();
            let outcome = write_200(&mut buf, "text/plain", "no-cache\r\nX-Injected: yes", b"x");
            (outcome, buf)
        });
        if cfg!(debug_assertions) {
            assert!(
                result.is_err(),
                "CRLF in cache_control must trip the debug_assert"
            );
        } else {
            let (outcome, buf) = result.unwrap();
            assert_eq!(outcome.unwrap_err().kind(), io::ErrorKind::InvalidInput);
            assert!(buf.is_empty());
        }
    }

    #[test]
    fn write_200_head_rejects_crlf_injection_in_content_type() {
        let result = std::panic::catch_unwind(|| {
            let mut buf = Vec::new();
            let outcome = write_200_head(&mut buf, "text/plain\r\nX-Injected: yes", "no-cache", 3);
            (outcome, buf)
        });
        if cfg!(debug_assertions) {
            assert!(
                result.is_err(),
                "CRLF in content_type must trip the debug_assert"
            );
        } else {
            let (outcome, buf) = result.unwrap();
            assert_eq!(outcome.unwrap_err().kind(), io::ErrorKind::InvalidInput);
            assert!(buf.is_empty());
        }
    }

    #[test]
    fn write_405_rejects_crlf_injection_in_allow() {
        // The adversarial probe from review: `write_405(w, "GET\r\nX-Injected: yes")` used
        // to emit a real injected header.
        let result = std::panic::catch_unwind(|| {
            let mut buf = Vec::new();
            let outcome = write_405(&mut buf, "GET\r\nX-Injected: yes");
            (outcome, buf)
        });
        if cfg!(debug_assertions) {
            assert!(result.is_err(), "CRLF in allow must trip the debug_assert");
        } else {
            let (outcome, buf) = result.unwrap();
            assert_eq!(outcome.unwrap_err().kind(), io::ErrorKind::InvalidInput);
            assert!(buf.is_empty());
        }
    }

    #[test]
    fn write_405_rejects_bare_lf_only_in_allow() {
        // A bare `\n` with no `\r` is just as much a smuggled header as a full `\r\n`.
        let result = std::panic::catch_unwind(|| {
            let mut buf = Vec::new();
            let outcome = write_405(&mut buf, "GET\nX-Injected: yes");
            (outcome, buf)
        });
        if cfg!(debug_assertions) {
            assert!(
                result.is_err(),
                "bare LF in allow must trip the debug_assert"
            );
        } else {
            let (outcome, buf) = result.unwrap();
            assert_eq!(outcome.unwrap_err().kind(), io::ErrorKind::InvalidInput);
            assert!(buf.is_empty());
        }
    }

    #[test]
    fn write_503_rejects_crlf_injection_in_body() {
        let result = std::panic::catch_unwind(|| {
            let mut buf = Vec::new();
            let outcome = write_503(&mut buf, "run the build\r\nX-Injected: yes");
            (outcome, buf)
        });
        if cfg!(debug_assertions) {
            assert!(result.is_err(), "CRLF in body must trip the debug_assert");
        } else {
            let (outcome, buf) = result.unwrap();
            assert_eq!(outcome.unwrap_err().kind(), io::ErrorKind::InvalidInput);
            assert!(buf.is_empty());
        }
    }
}
