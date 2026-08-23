//! The `101` upgrade response and the `WsReader` / `WsWriter` adapters that turn a WebSocket
//! into the `(impl BufRead + Send, impl Write + Send)` pair `server::transport::serve` already
//! takes, unchanged (spec `docs/design/gateway-crate.md` §3, §2.4, §4.1; module map spec §1.3;
//! plan `docs/plans/gateway-crate-plan.md` Task 7).
//!
//! # Framing (spec §3.1, and Objection O1)
//!
//! **Write one JSON-RPC message per text frame, with no trailing newline. Read leniently: a
//! frame carrying newline-joined messages is accepted, and a payload's trailing newline is not
//! a frame.** [`WsReader`] appends a synthetic `\n` after every text payload so the caller's
//! `BufReader::read_until(b'\n')` yields exactly one line per message; if the payload already
//! contains embedded newlines, `read_until` simply yields several lines, and a payload that
//! already ends in `\n` synthesizes one trailing blank line, which `serve`'s own reader already
//! skips by NDJSON convention (`crates/server/src/transport.rs:180-183`). This is free, not
//! merely tolerated: `serde_json` and `JSON.stringify` both escape a literal newline inside a
//! JSON string as the two-byte sequence `\n`, so a real message's payload never contains a raw
//! `0x0A` byte, and splitting a frame's payload on `\n` is therefore safe by construction. Being
//! *strict* instead — one frame, one message, full stop — would mean *adding* three special
//! cases this lenient reading gets for free.
//!
//! This ruling is cited from spec §3.1 and from **Objection O1** (spec §15) deliberately, and
//! both citations matter for the same reason. gui.md §3.3 justified running the same dispatcher
//! over a WebSocket by quoting hermes's own module docstring — *"Identical to stdio:
//! newline-delimited JSON-RPC in both directions… No framing differences."* That sentence does
//! not describe hermes's own code: hermes's WebSocket writer omits the newline its stdio writer
//! adds, its reader `json.loads`es the whole frame as one document, and two newline-joined
//! messages in one frame produce a `-32700` in hermes, not two replies (spec §15, O1). The
//! lenient read above is ruled from codex's explicit, documented one-frame-per-message contract
//! and from the mechanical JSON-escaping argument above — never from the hermes docstring,
//! because that docstring is a claim hermes's own code falsifies. Recording the citation here
//! means "hermes says there are no framing differences" can never be re-read later as license to
//! make this read strict; the citation is to the code that proves the docstring wrong, not to
//! the docstring itself.
//!
//! # The write mutex (spec §2.4) is not the mutex server-crate.md §2.3 refuses
//!
//! [`WsWriter`] and the control-frame replies [`WsReader`] must send (a `Pong`, the `Close`
//! echo) all go through one `Arc<Mutex<WsWrite<S>>>` — the cloned stream plus a tungstenite
//! frame writer — held for the duration of exactly one frame write and **never** across a
//! blocking read. server-crate.md §2.3 and this crate's own spec §2.2 refuse a mutex over
//! *domain* state (a `SessionStore`, a `Server`), because that would degrade "single writer"
//! from a property of the type to a discipline a caller could forget. This mutex guards a
//! **file descriptor**, not domain state: its only job is stopping two threads from
//! interleaving the bytes of two frames on one socket. There is no invariant here a caller
//! could get wrong by forgetting to take the lock in the right place — the lock's own scope
//! (one `send` call, see [`WsReader::reply`] and [`WsWriter::emit_frame`]) is the whole of what
//! it protects, and nothing downstream depends on holding it any longer or shorter.
//!
//! # No re-read of the socket — but pipelined bytes already in hand are threaded through, not
//! discarded (spec §4.1; Amendment A26, M3, security review 2026-08-23)
//!
//! Neither an HTTP `GET` nor a WebSocket upgrade request carries a body, so [`upgrade`] never
//! goes back to the stream itself looking for more of the *request* — re-reading or
//! `MSG_PEEK`-ing first would either lose bytes to a second parse or need its own retry loop for
//! a partial peek (spec §4.1's rejected-alternatives table). That ruling is about a request
//! body, which neither kind of request has, and it is not a license to discard bytes the caller
//! already holds for an unrelated reason: a client is free to pipeline its first WebSocket frame
//! into the *same* `write` as the upgrade request, and Task 11's handshake thread reads in up to
//! 4 KiB chunks (`lib.rs`'s own `read_head`), so a byte past the head's own terminator may
//! already be sitting in that thread's buffer — not on the wire — by the time it calls
//! [`upgrade`]. Before this fix, that buffer's tail was silently dropped: reproduced live, a
//! `write_all` carrying the upgrade request plus a masked `initialize` frame yielded a `101` and
//! then zero further bytes, ever — no error, no close, the connection idle forever. [`upgrade`]
//! now takes those bytes as an explicit `leftover` parameter and hands them to
//! `tungstenite::protocol::WebSocket::from_partially_read` when it builds the *read-side* codec,
//! in place of `from_raw_socket`. The write-side codec has nothing analogous to receive —
//! nothing is ever buffered ahead of an outbound socket — and stays on `from_raw_socket`.
//!
//! # `write_message`'s U+2028/U+2029 escape stays (spec §3.4)
//!
//! `server::transport::write_message` escapes U+2028/U+2029 so a JavaScript `readline` client
//! reading NDJSON over stdio cannot mistake either code point for a line terminator. Over a
//! WebSocket frame this escape has no bug to prevent — a frame is not newline-split by the
//! transport — but it stays unchanged for two reasons: `write_message` is the one producer for
//! both transports, and letting the escape differ would make the two transports' bytes diverge
//! for no gain; and the §3.1 lenient read above means a client *may* choose to newline-split a
//! frame's payload into several logical lines, at which point the original hazard returns. This
//! module never asks `write_message` to change, and proves nothing about the escape either way
//! — that proof already lives in `transport.rs`'s own `line_separators_are_escaped`.
//!
//! # Control frames (spec §3.3)
//!
//! | Inbound | This module's reply |
//! |---|---|
//! | `Text` | payload + `\n` to the reader |
//! | `Binary` | `Close(1003, "text frames only")`, then EOF |
//! | `Ping` | `Pong` with the same payload, through the write mutex |
//! | `Pong` | ignored |
//! | `Close` | echo the peer's own `Close` frame, then EOF (`serve` observes EOF and returns `Ok(())`, the same termination contract as a closed pipe, `transport.rs:103-107`) |
//! | over [`MAX_INBOUND_MESSAGE_BYTES`] | `Close(1009, "message too large")`, then EOF |
//! | invalid UTF-8 in a text frame | `Close(1007, "invalid utf-8")`, then EOF |
//! | a protocol violation tungstenite itself rejects (a non-zero `rsv1`/`rsv2`/`rsv3` bit, an unmasked client frame, and the like) | `Close(1002, "protocol error")`, then EOF — ruled here (spec §3.3) because RFC 6455 §7.4.1 reserves 1002 for exactly this; before this ruling every such violation instead tore the connection down with a bare `io::Error` and no close frame at all |
//!
//! **A security property this module relies on without enforcing it itself:** the `Close` row
//! above echoes the peer's own frame verbatim, but "verbatim" is tungstenite's doing, not this
//! module's. `WebSocketContext::do_close` sanitizes any close code the peer sent that RFC 6455
//! disallows into `1002 "Protocol violation"` before this module ever sees it
//! (`frame.code.is_allowed()`), so [`WsReader::terminate_with`] echoing `Message::Close(frame)`
//! back always echoes that sanitized frame, never an attacker-chosen code or reason string
//! verbatim. This module neither checks `is_allowed()` itself nor needs to.
//!
//! No keepalive pings in v1 (spec §3.3, Q4): on loopback a dead peer's socket delivers EOF
//! immediately, so there is nothing a ping would detect sooner. Continuation frames are
//! reassembled by tungstenite itself, up to the cap below; this module never sees a partial
//! message.
//!
//! [`MAX_INBOUND_MESSAGE_BYTES`] bounds both `WebSocketConfig::max_message_size` (the
//! reassembled message, spec §3.3's own reading) **and** `max_frame_size`. tungstenite enforces
//! the frame cap the moment it parses a frame's header, **before reserving for that frame's
//! payload** — not, more strongly, before any of that payload has touched memory at all: a
//! `read` syscall fills `in_buffer` up to one `read_buffer_size` (128 KiB by default) at a time,
//! so up to that much of an oversized frame's payload may already be resident from the very
//! read that delivered its header, before the size check ever runs. What the early check
//! actually prevents is the multi-megabyte-or-worse hazard: `in_buffer.reserve(len)`, sized off
//! the frame's own claimed, attacker-controlled length
//! (`tungstenite::protocol::frame::FrameCodec::read_frame`). Capping both `max_message_size` and
//! `max_frame_size` still closes a real gap the message-only cap would leave open: a single
//! fragment under the library's default 16 MiB frame cap but over this crate's 1 MiB message cap
//! would otherwise have its full length reserved before the message-level check ever ran. Both
//! caps produce the same `Error::Capacity(..)`, so [`WsReader`] answers either shape with the
//! one `Close(1009, …)` spec §3.3 names — proven by this module's own
//! `oversized_message_via_fragmentation_still_closes_with_1009` test, which exceeds the cap only
//! cumulatively, never in a single frame.
//!
//! # Why the reader's own `tungstenite::WebSocket` never writes to the real wire
//!
//! [`WsReader`] holds its own `tungstenite::WebSocket<ReadOnly<S>>` — a second, independent
//! frame codec over the *read* clone — because `WebSocket::read` requires `Stream: Write` (it
//! may need to flush a Pong or Close echo tungstenite still queues internally, even though this
//! module never lets that particular write reach the socket). [`ReadOnly`] gives that
//! requirement a stream whose `Write` half is a no-op sink: tungstenite's own internal
//! auto-reply bookkeeping becomes harmless busywork, and the *actual* Pong / Close echo this
//! module sends always goes through the mutex-guarded [`WsWrite`] instead, exactly once,
//! deliberately. Without this, tungstenite's internal auto-reply would eventually write a
//! second, unsynchronized copy of the same Pong or Close frame directly onto the cloned read
//! stream — which is the same underlying socket the write mutex exists to serialize — racing
//! the very mutex built to make that race impossible.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};

use tungstenite::error::ProtocolError;
use tungstenite::protocol::frame::CloseFrame;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::{Role, WebSocket, WebSocketConfig};
use tungstenite::{Error as WsError, Message, Utf8Bytes};

use crate::config::MAX_INBOUND_MESSAGE_BYTES;
use crate::http;

// ---------------------------------------------------------------------------------------
// The shared write path (spec §2.4)
// ---------------------------------------------------------------------------------------

/// The cloned stream plus a tungstenite frame writer (spec §2.4) — the one thing [`WsWriter`]
/// and [`WsReader`]'s control-frame replies both write through, behind one
/// `Arc<Mutex<WsWrite<S>>>`, so two threads can never interleave the bytes of two frames on one
/// socket.
struct WsWrite<S> {
    ws: WebSocket<S>,
}

impl<S: Read + Write> WsWrite<S> {
    /// Writes and flushes one frame. Routing every outbound frame through here, and only here,
    /// is what makes this the single place that ever touches the wire.
    fn send(&mut self, message: Message) -> tungstenite::Result<()> {
        self.ws.send(message)
    }
}

/// Maps a `tungstenite::Error` from a write attempt to the `std::io::Error` [`WsReader`] and
/// [`WsWriter`] hand back to their own callers. `Io` passes through unchanged, preserving
/// `server::transport`'s documented convention of mapping `BrokenPipe` to a clean exit at the
/// eventual caller (`transport.rs`'s `ServeError::Io` doc). The three "this connection is over"
/// variants — `ConnectionClosed`, `AlreadyClosed`, and `Protocol(SendAfterClosing)` (reachable
/// when a queued `ServerMessage` reaches [`WsWriter`] after [`WsReader`] has already echoed a
/// `Close`, spec §3.3's termination row) — are folded into `BrokenPipe` for the same reason:
/// "the peer, or we ourselves, already ended this connection" is exactly what `BrokenPipe`
/// already means elsewhere in this transport. Anything else is a genuinely unexpected
/// tungstenite error, mapped to `Other` rather than silently swallowed.
fn write_err_to_io(err: WsError) -> io::Error {
    match err {
        WsError::Io(e) => e,
        WsError::ConnectionClosed
        | WsError::AlreadyClosed
        | WsError::Protocol(ProtocolError::SendAfterClosing) => {
            io::Error::new(io::ErrorKind::BrokenPipe, err)
        }
        other => io::Error::other(other),
    }
}

/// A fixed `Close` message for one of [`WsReader`]'s three self-initiated refusals (spec
/// §3.3). `reason` is always one of this module's own `'static` literals, never
/// attacker-controlled text.
fn close_message(code: CloseCode, reason: &'static str) -> Message {
    Message::Close(Some(CloseFrame {
        code,
        reason: Utf8Bytes::from_static(reason),
    }))
}

/// The `WebSocketConfig` shared by both the read-side and write-side `WebSocket` instances a
/// `WsReader`/`WsWriter` pair wraps. Only `max_message_size` and `max_frame_size` are moved
/// away from the library defaults — see the module doc's "Control frames" section for why both,
/// not just the message cap. Outbound stays uncapped, deliberately:
/// `MAX_INBOUND_MESSAGE_BYTES`'s own doc in `config.rs` says so ("Outbound is deliberately
/// uncapped") because a `Response::Events` page or a large `ContextView` must never be refused.
/// That choice costs nothing to enforce, for a reason worth recording rather than assuming: in
/// tungstenite 0.28 the *write* path never calls `check_max_size` at all —
/// `WebSocketContext::write` has no such call; only `read_message_frame` does, on the read
/// side's reassembled message. `WebSocket::write`'s own rustdoc lists `Error::Capacity` as a
/// possible outcome "if your message size is bigger than the configured max message size" —
/// true of the read path, **stale** for the write path in 0.28: nothing on the write path
/// enforces either cap this module sets below, regardless of their value. `max_write_buffer_size`
/// — the write-side knob that genuinely exists, bounding buffered-but-unflushed bytes rather
/// than one message's size — is also left at its default `usize::MAX`, for the same
/// "deliberately uncapped" reason, unrelated to the stale rustdoc claim above.
fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_INBOUND_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_INBOUND_MESSAGE_BYTES))
}

// ---------------------------------------------------------------------------------------
// ReadOnly
// ---------------------------------------------------------------------------------------

/// Wraps a stream's `Read` half while turning every `Write` into a no-op that reports success.
/// See the module doc ("Why the reader's own `tungstenite::WebSocket` never writes to the real
/// wire") for why [`WsReader`] needs this: `tungstenite::WebSocket::read` requires
/// `Stream: Write` so it can flush a Pong or Close echo it queues internally, but every *real*
/// outbound byte in this module goes through the mutex-guarded [`WsWrite`] instead, exactly
/// once, deliberately. Discarding tungstenite's own internal auto-reply here — rather than
/// letting it reach the socket — is what stops that internal bookkeeping from racing the mutex
/// that exists to prevent exactly this kind of unsynchronized second write.
struct ReadOnly<R> {
    inner: R,
}

impl<R: Read> Read for ReadOnly<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl<R> Write for ReadOnly<R> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------
// WsReader
// ---------------------------------------------------------------------------------------

/// The read half of an admitted connection, as `server::transport::serve` wants it (spec §3.2):
/// `impl std::io::Read`, wrapped by the caller in a `std::io::BufReader` exactly as `cli` does
/// today for stdio (`crates/cli/src/main.rs:308-311`). Yields each text frame's payload
/// followed by a synthetic `\n`; every other frame type is answered per the module doc's
/// control-frame table before this ever returns bytes for it — a `Ping`, a `Pong`, and every
/// self-initiated close below never appear in the byte stream `read` hands back, only `Text`
/// payloads do.
pub struct WsReader<S> {
    /// This connection's own frame codec, over the *read* clone with its write half
    /// neutralized (see [`ReadOnly`]) — never the same object [`WsWrite`] writes through.
    ws: WebSocket<ReadOnly<S>>,
    /// The shared write path (spec §2.4): every reply this type sends (a `Pong`, a `Close`
    /// echo, a self-initiated refusal) goes through here, never through `self.ws`.
    write: Arc<Mutex<WsWrite<S>>>,
    /// The current text payload plus its synthetic `\n`, not yet fully handed to a caller —
    /// `std::io::Read::read` may be called with a buffer smaller than one message.
    carry: Vec<u8>,
    /// How much of `carry` has already been copied out.
    carry_pos: usize,
    /// Set once this connection is over (a self-initiated close, the peer's own `Close`, or an
    /// EOF-shaped disconnect) — every `read` after that returns `Ok(0)` without touching
    /// `self.ws` again, since its internal state may already refuse a further call.
    terminated: bool,
}

impl<S: Read + Write> WsReader<S> {
    /// Sends `message` through the shared write mutex (spec §2.4): locked for exactly this one
    /// `send` call, never across a blocking read. Used for every reply this type ever makes —
    /// a `Pong`, a `Close` echo, or one of the three self-initiated refusals. A poisoned mutex
    /// (either side can poison it — `WsWriter::emit_frame` locks this very same mutex) maps to
    /// `BrokenPipe` here rather than panicking this thread: `serve`'s writer-thread join
    /// (`transport.rs:258`) does `.expect(...)`, so a panic on this thread would otherwise
    /// propagate through `thread::scope` onto the dispatch thread over one bad connection.
    fn reply(&self, message: Message) -> io::Result<()> {
        let mut write = self
            .write
            .lock()
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ws write mutex poisoned"))?;
        write.send(message).map_err(write_err_to_io)
    }

    /// Marks this connection over and sends `message` as the reason (a self-initiated `Close`
    /// or the peer's own echoed back, spec §3.3). `terminated` is set *before* attempting the
    /// send: once this module has decided the connection is over, a failure to deliver the
    /// reason does not change that decision — the next call sees a clean `Ok(0)` regardless of
    /// whether this one itself returns an error for the failed send.
    fn terminate_with(&mut self, message: Message) -> io::Result<()> {
        self.terminated = true;
        self.reply(message)
    }

    /// Replaces `self.carry` with `text` plus a synthetic `\n` (spec §3.1) and resets the read
    /// cursor to its start.
    fn fill_carry(&mut self, text: &str) {
        self.carry.clear();
        self.carry.extend_from_slice(text.as_bytes());
        self.carry.push(b'\n');
        self.carry_pos = 0;
    }

    /// Copies whatever of `self.carry` remains into `buf`, advancing the read cursor and
    /// clearing `carry` once fully drained (keeping its allocation for reuse — `Vec::clear`
    /// does not deallocate).
    fn drain_carry(&mut self, buf: &mut [u8]) -> usize {
        let remaining = &self.carry[self.carry_pos..];
        let n = remaining.len().min(buf.len());
        buf[..n].copy_from_slice(&remaining[..n]);
        self.carry_pos += n;
        if self.carry_pos == self.carry.len() {
            self.carry.clear();
            self.carry_pos = 0;
        }
        n
    }
}

impl<S: Read + Write> Read for WsReader<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.carry_pos < self.carry.len() {
                return Ok(self.drain_carry(buf));
            }
            if self.terminated {
                return Ok(0);
            }

            match self.ws.read() {
                Ok(Message::Text(text)) => {
                    self.fill_carry(text.as_str());
                }
                Ok(Message::Ping(payload)) => {
                    self.reply(Message::Pong(payload))?;
                }
                Ok(Message::Pong(_)) => {
                    // Ignored: this module sends no pings of its own (spec §3.3, no keepalive
                    // in v1), so an unsolicited Pong has no reply waiting on it either way.
                }
                Ok(Message::Binary(_)) => {
                    self.terminate_with(close_message(CloseCode::Unsupported, "text frames only"))?;
                    return Ok(0);
                }
                Ok(Message::Close(frame)) => {
                    self.terminate_with(Message::Close(frame))?;
                    return Ok(0);
                }
                Ok(Message::Frame(_)) => {
                    unreachable!("tungstenite::WebSocket::read never yields Message::Frame")
                }
                Err(WsError::Capacity(_)) => {
                    self.terminate_with(close_message(CloseCode::Size, "message too large"))?;
                    return Ok(0);
                }
                Err(WsError::Utf8(_)) => {
                    self.terminate_with(close_message(CloseCode::Invalid, "invalid utf-8"))?;
                    return Ok(0);
                }
                Err(WsError::ConnectionClosed)
                | Err(WsError::AlreadyClosed)
                | Err(WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake)) => {
                    // The peer is gone — with a completed close handshake (`ConnectionClosed`)
                    // or without one (`ResetWithoutClosingHandshake`, tungstenite's name for
                    // "the TCP stream reached EOF while we were still Active"). Either way this
                    // is the ordinary shutdown path, not a defect: the same termination
                    // contract as a closed pipe (`transport.rs:103-107`).
                    self.terminated = true;
                    return Ok(0);
                }
                Err(WsError::Protocol(_)) => {
                    // Every OTHER protocol violation (a non-zero rsv bit, an unmasked client
                    // frame, an oversized control frame, ...) used to fall through to the
                    // catch-all `Other` arm below: a bare `io::Error` and no close frame, just a
                    // TCP teardown the peer sees as `Err(Io(WouldBlock))` or similar — neither
                    // ruled nor recorded (spec §3.3). RFC 6455 §7.4.1 reserves 1002 for exactly
                    // this, consistent with the 1003/1007/1009 this module already emits: a
                    // client that receives a close code can log something useful, one that gets
                    // a bare severed connection cannot.
                    self.terminate_with(close_message(CloseCode::Protocol, "protocol error"))?;
                    return Ok(0);
                }
                Err(WsError::Io(e)) => return Err(e),
                Err(other) => return Err(io::Error::other(other)),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// WsWriter
// ---------------------------------------------------------------------------------------

/// The write half of an admitted connection, as `server::transport::serve` wants it (spec
/// §3.2): `impl std::io::Write`. Buffers bytes until a `\n`, then emits everything before it as
/// one text frame — exact rather than heuristic, because `server::transport::write_message` is
/// the only producer of what this type ever receives: the JSON, then `b"\n"`, then a `flush()`
/// call (`transport.rs:291-305`).
pub struct WsWriter<S> {
    /// The shared write path (spec §2.4) — the same `Arc` a paired [`WsReader`] holds, so a
    /// `Pong` or `Close` echo it sends can never interleave with a frame emitted from here.
    write: Arc<Mutex<WsWrite<S>>>,
    /// Bytes received since the last `\n`, not yet emitted as a frame.
    buf: Vec<u8>,
}

impl<S: Read + Write> WsWriter<S> {
    /// Sends everything buffered so far as one text frame and empties the buffer. Mirrors
    /// `WsReader::reply`'s poison handling (see its doc): a poisoned mutex maps to `BrokenPipe`
    /// rather than panicking this thread.
    fn emit_frame(&mut self) -> io::Result<()> {
        let payload = std::mem::take(&mut self.buf);
        let text = String::from_utf8(payload)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let mut write = self
            .write
            .lock()
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "ws write mutex poisoned"))?;
        write.send(Message::text(text)).map_err(write_err_to_io)
    }
}

impl<S: Read + Write> Write for WsWriter<S> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut start = 0;
        while let Some(rel) = data[start..].iter().position(|&b| b == b'\n') {
            let idx = start + rel;
            self.buf.extend_from_slice(&data[start..idx]);
            self.emit_frame()?;
            start = idx + 1;
        }
        self.buf.extend_from_slice(&data[start..]);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            // A DEFECT, not a tolerance (plan Task 7): `write_message` always writes the JSON
            // then `b"\n"` before ever calling `flush`, so a non-empty, newline-free buffer
            // here means some other caller flushed mid-frame — a tripwire, not a partial-frame
            // best effort.
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WsWriter::flush called with a non-empty, newline-free buffer",
            ));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------
// upgrade
// ---------------------------------------------------------------------------------------

/// Builds the `(WsReader<S>, WsWriter<S>)` pair from two independent handles to the same
/// connection — spec §2.4's "the read half is an owned handle from `TcpStream::try_clone()`",
/// generalized over `S` so this module's own tests (spec §13.1: "over an in-memory duplex, no
/// socket") exercise exactly this code, not a parallel copy of it. [`upgrade`] is the
/// `TcpStream`-concrete production entry point built on top of this, always with `Role::Server`.
///
/// `role` is a real parameter, not always `Role::Server`, so plan Task 13's `client.rs::connect`
/// can build a `Role::Client` pair from this same code instead of duplicating this module's
/// framing (plan Amendment A9). Passing the wrong role here is not cosmetic: RFC 6455 requires
/// a client to mask every frame it sends and a server to reject an unmasked one, so a
/// `Role::Server` pair used as a client would emit unmasked frames a real server rejects, and
/// would itself reject the server's correctly-unmasked replies in return —
/// `a_role_client_pair_emits_masked_frames_a_role_server_reader_accepts` below pins the
/// direction this module ships today. `pub(crate)` rather than private: Task 13's `client.rs`
/// is a sibling module, not a descendant of `ws`, and needs to call this.
pub(crate) fn adapters<S: Read + Write + Send + 'static>(
    read_half: S,
    write_half: S,
    role: Role,
) -> (WsReader<S>, WsWriter<S>) {
    // No caller of `adapters` today has bytes buffered ahead of the socket (only [`upgrade`]
    // does, and it calls [`adapters_with_leftover`] directly) — an empty `leftover` here is
    // behaviorally identical to the old, unconditional `from_raw_socket` this function used to
    // call: `WebSocketContext::from_partially_read` with an empty `part` builds the exact same
    // `FrameCodec` state `WebSocketContext::new` does (empty `in_buffer`, same capacity floor,
    // same every other field), so `client.rs`'s `Role::Client` call site (Amendment A9) and this
    // module's own in-memory-duplex tests keep their observable behavior unchanged (M3, security
    // review 2026-08-23).
    adapters_with_leftover(read_half, write_half, role, Vec::new())
}

/// [`adapters`]'s shared implementation, plus the one thing a caller with pipelined bytes
/// already in hand needs: `leftover` seeds the *read*-side codec's input buffer via
/// `WebSocket::from_partially_read`, exactly as if those bytes had simply arrived first over the
/// wire (M3, security review 2026-08-23; see the module doc's opening section). The write side
/// has no analogous concept — nothing is ever buffered ahead of an outbound socket — and always
/// uses `from_raw_socket`. Not `pub(crate)`: [`upgrade`] is this crate's only caller with real
/// bytes to hand over; [`adapters`] itself covers every other caller, [`client::connect`]
/// included, by calling this with an empty `Vec`.
fn adapters_with_leftover<S: Read + Write + Send + 'static>(
    read_half: S,
    write_half: S,
    role: Role,
    leftover: Vec<u8>,
) -> (WsReader<S>, WsWriter<S>) {
    let write_ws = WebSocket::from_raw_socket(write_half, role, Some(websocket_config()));
    let read_ws = WebSocket::from_partially_read(
        ReadOnly { inner: read_half },
        leftover,
        role,
        Some(websocket_config()),
    );
    let write = Arc::new(Mutex::new(WsWrite { ws: write_ws }));
    let reader = WsReader {
        ws: read_ws,
        write: Arc::clone(&write),
        carry: Vec::new(),
        carry_pos: 0,
        terminated: false,
    };
    let writer = WsWriter {
        write,
        buf: Vec::new(),
    };
    (reader, writer)
}

/// Takes a TCP connection over as a WebSocket (spec §4.1, §4.2's `/rpc` row): writes the `101`
/// response with the accept key derived from `sec_websocket_key`, then constructs the
/// `(WsReader, WsWriter)` pair `server::transport::serve` takes — with no re-read of the socket
/// (see the module doc for why that is safe here) but with `leftover` — whatever the caller's
/// own head-reading loop already pulled in past the request head's terminator — threaded into
/// the read-side codec rather than dropped (Amendment A26, M3, security review 2026-08-23). Pass
/// `Vec::new()` when the caller knows there is nothing pipelined (e.g. a test that reads the
/// head one byte at a time and stops exactly at the terminator); Task 11's `handshake` always has
/// a real answer, because its own `read_head` returns it alongside the parsed head.
///
/// **Precondition**, mirroring [`http::write_101`]'s own: the caller MUST already have admitted
/// this request over `auth::Carrier::Subprotocol` — the only carrier that proves the client
/// actually offered the `hephaestus.v1` subprotocol `write_101` echoes back unconditionally. An
/// admission over `auth::Carrier::Bearer` (the `/healthz` probe's carrier, which never reads
/// `Sec-WebSocket-Protocol` at all) must never reach this function; see `auth::Carrier::Bearer`'s
/// own doc for what a conforming client does if it ever did.
pub fn upgrade(
    stream: TcpStream,
    sec_websocket_key: &str,
    leftover: Vec<u8>,
) -> io::Result<(WsReader<TcpStream>, WsWriter<TcpStream>)> {
    let accept_key = tungstenite::handshake::derive_accept_key(sec_websocket_key.as_bytes());
    // Undoes spec §4.1 step 1: Task 11's handshake thread bounds the head read with
    // `HEAD_READ_TIMEOUT` via `set_read_timeout`, which sets `SO_RCVTIMEO` on the socket
    // itself, not on this `TcpStream` value — so it survives `try_clone()` below into BOTH
    // halves undisturbed unless cleared here first (plan Amendment A8). Left alone, every
    // admitted connection would silently start failing its reads with `WouldBlock` the moment
    // it had been idle for `HEAD_READ_TIMEOUT`, indistinguishable from a transport error to
    // `serve`'s caller. Must run before the clone: clearing it on only one of the two handles
    // would leave the other still carrying the deadline.
    stream.set_read_timeout(None)?;
    let read_half = stream.try_clone()?;
    let mut write_half = stream;
    http::write_101(&mut write_half, &accept_key)?;
    Ok(adapters_with_leftover(
        read_half,
        write_half,
        Role::Server,
        leftover,
    ))
}

/// Writes the `101` for `sec_websocket_key`, then immediately sends `Close(code, reason)` and
/// lets the connection drop — the crate's one way to refuse a request that must still complete
/// the WebSocket handshake first (spec §2.3's `1013` busy refusal is the only caller today): a
/// browser's `WebSocket` surfaces a failed *handshake* as a bare `error` event with no code and
/// no body, so admitting the connection far enough to send a real close frame is what lets the
/// reason reach `onclose`.
///
/// Builds its own short-lived `tungstenite::WebSocket` directly over `stream`, using
/// [`websocket_config`] and [`close_message`] — the same primitives [`upgrade`] itself is built
/// on, used here for exactly one frame instead of the connection's whole life (J2, security
/// review 2026-08-23: this construction previously lived in `lib.rs` as the crate's fourth
/// `from_raw_socket` site, duplicating this module's config and close-frame shape instead of
/// reusing them).
///
/// **Precondition**, identical to [`upgrade`]'s own: the caller MUST already have admitted this
/// request over `auth::Carrier::Subprotocol`, which is what makes echoing `hephaestus.v1` back
/// via [`http::write_101`] correct here.
pub(crate) fn refuse_with_close(
    mut stream: TcpStream,
    sec_websocket_key: &str,
    code: CloseCode,
    reason: &'static str,
) {
    let accept_key = tungstenite::handshake::derive_accept_key(sec_websocket_key.as_bytes());
    if http::write_101(&mut stream, &accept_key).is_err() {
        return;
    }
    let mut raw = WebSocket::from_raw_socket(stream, Role::Server, Some(websocket_config()));
    let _ = raw.send(close_message(code, reason));
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use tungstenite::protocol::frame::Frame;
    use tungstenite::protocol::frame::coding::{Data as OpData, OpCode};

    use hephaestus_protocol::{
        JsonRpcResponse, JsonRpcVersion, Outcome, RequestId, RpcError, ServerMessage,
    };

    use super::*;

    // -----------------------------------------------------------------------------------
    // In-memory duplex (spec §13.1: "over an in-memory duplex, no socket")
    // -----------------------------------------------------------------------------------

    /// One shared byte pipe: a `Mutex<VecDeque<u8>>` a writer appends to and a reader drains.
    /// `read` returns `Ok(0)` immediately once empty rather than blocking — every test below
    /// either writes everything a read needs before calling it, or is specifically testing what
    /// an EOF-shaped disconnect looks like (an empty read is exactly that shape on a real
    /// blocking socket too: `Ok(0)` there unambiguously means "no more bytes, ever").
    #[derive(Default)]
    struct Pipe {
        buf: Mutex<VecDeque<u8>>,
    }

    /// One end of an in-memory duplex: reads what the peer end wrote, writes what the peer end
    /// reads. `Clone` gives two independent handles to the same pair of pipes — the in-memory
    /// analogue of `TcpStream::try_clone()`, which is what [`adapters`] needs for its two
    /// parameters.
    #[derive(Clone, Default)]
    struct Duplex {
        read: Arc<Pipe>,
        write: Arc<Pipe>,
    }

    fn duplex_pair() -> (Duplex, Duplex) {
        let a_to_b = Arc::new(Pipe::default());
        let b_to_a = Arc::new(Pipe::default());
        (
            Duplex {
                read: Arc::clone(&b_to_a),
                write: Arc::clone(&a_to_b),
            },
            Duplex {
                read: a_to_b,
                write: b_to_a,
            },
        )
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut q = self.read.buf.lock().expect("test pipe mutex poisoned");
            let n = q.len().min(buf.len());
            for slot in buf[..n].iter_mut() {
                *slot = q.pop_front().expect("just checked len");
            }
            Ok(n)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.write
                .buf
                .lock()
                .expect("test pipe mutex poisoned")
                .extend(data.iter().copied());
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A fake peer: a real `tungstenite::WebSocket<Duplex>` in the `Client` role, so every
    /// frame it sends is masked exactly as RFC 6455 requires and this crate's `Role::Server`
    /// adapters expect.
    fn fake_client(end: Duplex) -> WebSocket<Duplex> {
        WebSocket::from_raw_socket(end, Role::Client, None)
    }

    /// The mirror image of [`fake_client`]: a real `tungstenite::WebSocket<Duplex>` in the
    /// `Server` role, standing in for the real peer a `Role::Client` [`adapters`] pair (plan
    /// Task 13's `client.rs::connect`, Amendment A9) talks to — a conforming server rejects an
    /// unmasked frame, so this is what actually proves the client side masks.
    fn fake_server(end: Duplex) -> WebSocket<Duplex> {
        WebSocket::from_raw_socket(end, Role::Server, None)
    }

    /// The fixture every test below starts from: a `WsReader`/`WsWriter` pair over one end of
    /// an in-memory duplex, and a real client `WebSocket` over the other end.
    fn server_pair() -> (WsReader<Duplex>, WsWriter<Duplex>, WebSocket<Duplex>) {
        let (server_end, client_end) = duplex_pair();
        let (reader, writer) = adapters(server_end.clone(), server_end, Role::Server);
        (reader, writer, fake_client(client_end))
    }

    /// Reads up to `max_lines` NDJSON lines from `reader` via `BufRead::read_until(b'\n')` —
    /// exactly the call `server::transport::serve`'s own reader thread makes
    /// (`transport.rs:159`) — stopping early at the first `Ok(0)` (EOF). Trims the trailing
    /// `\n` `read_until` leaves on each line.
    fn read_lines(reader: &mut WsReader<Duplex>, max_lines: usize) -> Vec<String> {
        let mut buffered = BufReader::new(reader);
        let mut lines = Vec::new();
        while lines.len() < max_lines {
            let mut raw = Vec::new();
            let n = buffered
                .read_until(b'\n', &mut raw)
                .expect("read_until must not error in these tests");
            if n == 0 {
                break;
            }
            let text = String::from_utf8(raw).expect("line must be valid UTF-8");
            lines.push(text.trim_end_matches('\n').to_string());
        }
        lines
    }

    // -----------------------------------------------------------------------------------
    // Send (Done criterion: both halves must be usable across the reader/writer threads
    // `server::transport::serve` spawns)
    // -----------------------------------------------------------------------------------

    fn assert_send<T: Send>() {}

    #[test]
    fn ws_reader_and_writer_are_send() {
        assert_send::<WsReader<TcpStream>>();
        assert_send::<WsWriter<TcpStream>>();
    }

    // -----------------------------------------------------------------------------------
    // `adapters`' `role` parameter (plan Amendment A9): Task 13's `client.rs::connect` builds a
    // `Role::Client` pair from the same `adapters` this module's own `upgrade` uses with
    // `Role::Server` — proving that actually works, not just that it compiles.
    // -----------------------------------------------------------------------------------

    #[test]
    fn a_role_client_pair_emits_masked_frames_a_role_server_reader_accepts() {
        let (client_end, server_end) = duplex_pair();
        let (_client_reader, mut client_writer) =
            adapters(client_end.clone(), client_end, Role::Client);

        // Stands in for the real peer plan Task 13's `connect` talks to -- a conforming
        // `Role::Server` reader, exactly like this module's own `upgrade`-built one, which
        // RFC 6455 requires to reject an unmasked frame outright.
        let mut server_ws = fake_server(server_end);

        client_writer.write_all(b"hello\n").unwrap();

        match server_ws
            .read()
            .expect("a Role::Server reader must accept a masked Role::Client frame")
        {
            Message::Text(text) => assert_eq!(text.as_str(), "hello"),
            other => panic!("expected the text frame, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------------------------
    // The framing thesis
    // -----------------------------------------------------------------------------------

    #[test]
    fn write_message_produces_exactly_one_text_frame_with_no_trailing_newline_and_round_trips() {
        let (_reader, mut writer, mut client_ws) = server_pair();

        let msg = ServerMessage::Response(JsonRpcResponse {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(1)),
            outcome: Outcome::Error(RpcError::parse_error("boom")),
        });
        hephaestus_server::write_message(&mut writer, &msg).expect("write_message must succeed");

        match client_ws
            .read()
            .expect("client must receive exactly one frame")
        {
            Message::Text(text) => {
                assert!(
                    !text.as_str().ends_with('\n'),
                    "payload must carry no trailing newline: {text:?}"
                );
                assert!(
                    !text.as_str().contains('\n'),
                    "exactly one message per frame, no embedded newline: {text:?}"
                );
                let round_tripped: ServerMessage =
                    serde_json::from_str(text.as_str()).expect("payload must be valid JSON");
                assert_eq!(
                    round_tripped, msg,
                    "must round-trip to the same ServerMessage"
                );
            }
            other => panic!("expected exactly one text frame, got {other:?}"),
        }

        // Exactly one frame: nothing else was ever sent, so the duplex reads as drained.
        let second = client_ws.read();
        assert!(
            matches!(
                second,
                Err(WsError::Protocol(
                    ProtocolError::ResetWithoutClosingHandshake
                ))
            ),
            "expected only one frame total, got a second read result: {second:?}"
        );
    }

    // -----------------------------------------------------------------------------------
    // §3.1's lenient read
    // -----------------------------------------------------------------------------------

    #[test]
    fn one_message_per_frame() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        client_ws
            .send(Message::text("{\"hello\":\"world\"}"))
            .unwrap();

        let lines = read_lines(&mut reader, 1);
        assert_eq!(lines, vec!["{\"hello\":\"world\"}".to_string()]);
    }

    #[test]
    fn two_newline_joined_messages_in_one_frame_yield_two_lines() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        client_ws.send(Message::text("line one\nline two")).unwrap();

        let lines = read_lines(&mut reader, 2);
        assert_eq!(lines, vec!["line one".to_string(), "line two".to_string()]);
    }

    #[test]
    fn payload_with_a_trailing_newline_produces_no_visible_message_once_blank_lines_are_skipped() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        client_ws.send(Message::text("line one\n")).unwrap();
        client_ws.send(Message::text("line two")).unwrap();

        let lines = read_lines(&mut reader, 3);
        // WsReader's own contract (spec §3.1): a payload already ending in `\n` gets another
        // `\n` appended, so `read_until` yields the message's own line, then one synthetic
        // blank line -- exactly what the module doc says a trailing-newline payload "would
        // otherwise synthesize". Proven here rather than assumed away.
        assert_eq!(
            lines,
            vec![
                "line one".to_string(),
                "".to_string(),
                "line two".to_string()
            ],
            "WsReader must still synthesize its own trailing \\n even when the payload already \
             ends in one"
        );

        // What makes that free rather than a bug: `serve`'s own reader treats a blank line as
        // NDJSON filler and skips it silently (`transport.rs:180-183`, Constraint 3: untouched
        // byte for byte). Reproducing that one-line filter here is not re-testing `serve` --
        // it is checking that WsReader's contract actually lines up with the filter `serve`
        // already applies, which is the property the plan names ("yields no blank line").
        let visible: Vec<&String> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(visible, vec!["line one", "line two"]);
    }

    #[test]
    fn message_split_across_continuation_frames_arrives_whole() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        let first = Frame::message(b"hello ".to_vec(), OpCode::Data(OpData::Text), false);
        let second = Frame::message(b"world".to_vec(), OpCode::Data(OpData::Continue), true);
        client_ws.send(Message::Frame(first)).unwrap();
        client_ws.send(Message::Frame(second)).unwrap();

        let lines = read_lines(&mut reader, 1);
        assert_eq!(lines, vec!["hello world".to_string()]);
    }

    #[test]
    fn zero_length_text_frame_yields_a_blank_line_then_the_next_message() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        client_ws.send(Message::text("")).unwrap();
        client_ws.send(Message::text("real")).unwrap();

        // The empty frame synthesizes a bare "\n" -- one blank `read_until` line -- before the
        // real message's own line. `serve`'s own reader treats a blank line as NDJSON filler
        // and skips it silently (`transport.rs:180-183`); this module's contract stops at
        // "produces a blank line", which is what is pinned here.
        let lines = read_lines(&mut reader, 2);
        assert_eq!(lines, vec!["".to_string(), "real".to_string()]);
    }

    #[test]
    fn text_frame_payload_of_a_single_newline_yields_two_blank_lines() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        client_ws.send(Message::text("\n")).unwrap();
        client_ws.send(Message::text("real")).unwrap();

        let lines = read_lines(&mut reader, 3);
        assert_eq!(
            lines,
            vec!["".to_string(), "".to_string(), "real".to_string()]
        );
    }

    // -----------------------------------------------------------------------------------
    // Control frames (spec §3.3)
    // -----------------------------------------------------------------------------------

    #[test]
    fn binary_frame_closes_with_1003_then_eofs() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        client_ws
            .send(Message::Binary(vec![1, 2, 3].into()))
            .unwrap();

        let lines = read_lines(&mut reader, 10);
        assert!(
            lines.is_empty(),
            "a binary frame must produce no lines: {lines:?}"
        );
        assert!(reader.terminated);
        // Idempotent: a second read after termination must not touch `self.ws` again.
        let mut buf = [0u8; 4];
        assert_eq!(reader.read(&mut buf).unwrap(), 0);

        match client_ws.read().unwrap() {
            Message::Close(Some(frame)) => {
                assert_eq!(frame.code, CloseCode::Unsupported);
                assert_eq!(frame.reason.as_str(), "text frames only");
            }
            other => panic!("expected Close(1003), got {other:?}"),
        }
    }

    #[test]
    fn ping_gets_a_pong_with_the_same_payload() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        client_ws
            .send(Message::Ping(b"hi".to_vec().into()))
            .unwrap();
        client_ws.send(Message::text("after-ping")).unwrap();

        let lines = read_lines(&mut reader, 1);
        assert_eq!(lines, vec!["after-ping".to_string()]);

        match client_ws.read().unwrap() {
            Message::Pong(payload) => assert_eq!(&payload[..], b"hi"),
            other => panic!("expected a Pong, got {other:?}"),
        }
    }

    #[test]
    fn pong_is_ignored() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        client_ws
            .send(Message::Pong(b"unsolicited".to_vec().into()))
            .unwrap();
        client_ws.send(Message::text("after-pong")).unwrap();

        let lines = read_lines(&mut reader, 1);
        assert_eq!(lines, vec!["after-pong".to_string()]);

        // Nothing was ever written back for the Pong: the client's next read finds the duplex
        // drained, the same shape a real client sees once nothing more arrives.
        let result = client_ws.read();
        assert!(
            matches!(
                result,
                Err(WsError::Protocol(
                    ProtocolError::ResetWithoutClosingHandshake
                ))
            ),
            "a Pong must never provoke a reply, got {result:?}"
        );
    }

    #[test]
    fn close_from_peer_is_echoed_then_reader_eofs() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        let sent = CloseFrame {
            code: CloseCode::Normal,
            reason: Utf8Bytes::from_static("bye"),
        };
        client_ws.send(Message::Close(Some(sent.clone()))).unwrap();

        let lines = read_lines(&mut reader, 10);
        assert!(lines.is_empty());
        assert!(reader.terminated);

        match client_ws.read().unwrap() {
            Message::Close(Some(echoed)) => {
                assert_eq!(echoed.code, sent.code);
                assert_eq!(echoed.reason, sent.reason);
            }
            other => panic!("expected the peer's own Close echoed back, got {other:?}"),
        }
    }

    #[test]
    fn oversized_single_frame_closes_with_1009() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        let payload = "a".repeat(MAX_INBOUND_MESSAGE_BYTES + 1);
        client_ws.send(Message::text(payload)).unwrap();

        let lines = read_lines(&mut reader, 10);
        assert!(lines.is_empty());

        match client_ws.read().unwrap() {
            Message::Close(Some(frame)) => {
                assert_eq!(frame.code, CloseCode::Size);
                assert_eq!(frame.reason.as_str(), "message too large");
            }
            other => panic!("expected Close(1009), got {other:?}"),
        }
    }

    /// The cap is enforced on the *reassembled* message, not per frame (see the module doc's
    /// "Control frames" section): each fragment here is well under
    /// `MAX_INBOUND_MESSAGE_BYTES` on its own, and only their sum exceeds it.
    #[test]
    fn oversized_message_via_fragmentation_still_closes_with_1009() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        let half = MAX_INBOUND_MESSAGE_BYTES / 2 + 100;
        assert!(2 * half > MAX_INBOUND_MESSAGE_BYTES);
        assert!(
            half < MAX_INBOUND_MESSAGE_BYTES,
            "each fragment alone must stay under the cap"
        );

        let first = Frame::message(vec![b'a'; half], OpCode::Data(OpData::Text), false);
        let second = Frame::message(vec![b'b'; half], OpCode::Data(OpData::Continue), true);
        client_ws.send(Message::Frame(first)).unwrap();
        client_ws.send(Message::Frame(second)).unwrap();

        let lines = read_lines(&mut reader, 10);
        assert!(lines.is_empty());

        match client_ws.read().unwrap() {
            Message::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::Size),
            other => panic!("expected Close(1009), got {other:?}"),
        }
    }

    #[test]
    fn invalid_utf8_in_a_text_frame_closes_with_1007() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        let invalid = vec![0xff, 0xfe, 0x00];
        let frame = Frame::message(invalid, OpCode::Data(OpData::Text), true);
        client_ws.send(Message::Frame(frame)).unwrap();

        let lines = read_lines(&mut reader, 10);
        assert!(lines.is_empty());

        match client_ws.read().unwrap() {
            Message::Close(Some(frame)) => {
                assert_eq!(frame.code, CloseCode::Invalid);
                assert_eq!(frame.reason.as_str(), "invalid utf-8");
            }
            other => panic!("expected Close(1007), got {other:?}"),
        }
    }

    /// S5 (review 2026-08-23): before this ruling, a protocol violation tungstenite itself
    /// rejects (distinct from the message-shaped 1003/1007/1009 cases above) tore the
    /// connection down with a bare `io::Error` and no close frame -- verified live for both a
    /// non-zero `rsv1` bit and an unmasked client frame. This test drives the `rsv1` case: RFC
    /// 6455 reserves the bit for negotiated extensions this crate never negotiates, so a peer
    /// that sets it is violating the protocol, not sending a large or malformed message.
    #[test]
    fn non_zero_rsv1_bit_closes_with_1002_protocol_error() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        let mut frame = Frame::message(b"hello".to_vec(), OpCode::Data(OpData::Text), true);
        frame.header_mut().rsv1 = true;
        client_ws.send(Message::Frame(frame)).unwrap();

        let lines = read_lines(&mut reader, 10);
        assert!(
            lines.is_empty(),
            "a protocol violation must produce no lines: {lines:?}"
        );
        assert!(reader.terminated);

        match client_ws.read().unwrap() {
            Message::Close(Some(frame)) => {
                assert_eq!(frame.code, CloseCode::Protocol);
                assert_eq!(frame.reason.as_str(), "protocol error");
            }
            other => panic!("expected Close(1002), got {other:?}"),
        }
    }

    #[test]
    fn peer_vanishing_without_a_close_frame_reads_as_a_clean_eof() {
        let (mut reader, _writer, _client_ws) = server_pair();
        // Nothing is ever written by the peer: the duplex is drained from the very first read,
        // exactly the shape a real socket takes when the peer's process exits without a
        // WebSocket close handshake.
        let mut buf = [0u8; 16];
        assert_eq!(reader.read(&mut buf).unwrap(), 0);
        assert!(reader.terminated);
        // Idempotent.
        assert_eq!(reader.read(&mut buf).unwrap(), 0);
    }

    // -----------------------------------------------------------------------------------
    // flush() tripwire
    // -----------------------------------------------------------------------------------

    #[test]
    fn flush_with_a_newline_free_buffer_is_invalid_data() {
        let (_reader, mut writer, _client_ws) = server_pair();
        writer.write_all(b"no newline yet").unwrap();
        let err = writer.flush().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn flush_with_an_empty_buffer_succeeds() {
        let (_reader, mut writer, _client_ws) = server_pair();
        writer.flush().unwrap();
    }

    // -----------------------------------------------------------------------------------
    // The write mutex under contention (spec §2.4): no deadlock, no lost reply, and a write
    // after the reader has echoed a Close fails cleanly rather than corrupting anything.
    // -----------------------------------------------------------------------------------

    #[test]
    fn reader_completes_and_delivers_its_reply_even_when_the_write_mutex_is_held_elsewhere() {
        let (mut reader, _writer, mut client_ws) = server_pair();
        client_ws
            .send(Message::Ping(b"hi".to_vec().into()))
            .unwrap();
        client_ws.send(Message::text("after-ping")).unwrap();

        let write_lock = Arc::clone(&reader.write);
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let holder = thread::spawn(move || {
            let _guard = write_lock.lock().expect("mutex poisoned");
            locked_tx.send(()).expect("test thread gone");
            release_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("release signal never arrived -- test bug, not the code under test");
        });
        locked_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("holder thread never acquired the write mutex");

        let (result_tx, result_rx) = mpsc::channel();
        let reader_thread = thread::spawn(move || {
            let mut buf = [0u8; 256];
            let outcome = reader.read(&mut buf).map(|n| buf[..n].to_vec());
            let _ = result_tx.send(outcome);
        });

        // Prove the reader is actually CONTENDING for the mutex, not merely eventually
        // correct: the holder thread above is still blocked on `release_rx` at this point (we
        // have not sent to it yet), so the reader's `reply()` call for the queued Ping cannot
        // possibly have finished. A `recv_timeout` that returned `Ok` here would mean this test
        // no longer exercises contention at all. This is not a sleep (Global Constraint 15
        // permits `recv_timeout`) and cannot flake: nothing races it, because the holder release
        // below has not happened yet, so `Err(Timeout)` is guaranteed, not merely likely.
        let still_contending = result_rx.recv_timeout(Duration::from_millis(200));
        assert!(
            matches!(still_contending, Err(mpsc::RecvTimeoutError::Timeout)),
            "reader completed before the write mutex was released -- this test no longer \
             exercises contention: {still_contending:?}"
        );

        release_tx.send(()).expect("holder thread gone");
        holder.join().expect("holder thread panicked");

        // A loud, bounded deadline: if the reader were deadlocked against the mutex above
        // rather than merely waiting its turn, this would time out instead of hanging the
        // whole suite silently.
        let outcome = result_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reader thread appears deadlocked on the write mutex");
        reader_thread.join().expect("reader thread panicked");

        let bytes = outcome.expect("reader must not error");
        assert_eq!(&bytes[..], b"after-ping\n");

        match client_ws.read().unwrap() {
            Message::Pong(payload) => assert_eq!(&payload[..], b"hi"),
            other => panic!("expected the Pong reply, delayed but not lost, got {other:?}"),
        }
    }

    #[test]
    fn a_write_after_the_reader_has_echoed_a_close_fails_cleanly_not_silently() {
        let (mut reader, mut writer, mut client_ws) = server_pair();
        writer.write_all(b"first\n").unwrap();
        // Drain the first frame so the assertions below are about the SECOND write, not a
        // leftover from this setup. Checks the exact payload, not just the variant: mutating
        // `WsWriter::write` to keep the delimiting `\n` in the payload (`&data[start..=idx]`
        // instead of `&data[start..idx]`) passes every other test in the workspace and is
        // caught only here -- this is the framing thesis's second witness, not a redundant one.
        match client_ws.read().unwrap() {
            Message::Text(text) => assert_eq!(text.as_str(), "first"),
            other => panic!("expected the text frame with payload \"first\", got {other:?}"),
        }

        client_ws.send(Message::Close(None)).unwrap();
        let mut buf = [0u8; 64];
        assert_eq!(
            reader.read(&mut buf).unwrap(),
            0,
            "Close must EOF the reader"
        );

        // The reader's echo just moved the shared WsWrite out of the Active state. A write
        // queued after that point must fail loudly (a mapped io::Error), never panic, never
        // hang, and never silently succeed as if nothing were wrong.
        let result = writer.write_all(b"second\n");
        assert!(
            result.is_err(),
            "a write after the close echo must fail, not silently succeed"
        );
    }

    // -----------------------------------------------------------------------------------
    // upgrade(): the 101, then the socket positioned exactly at the first frame
    // -----------------------------------------------------------------------------------

    #[test]
    fn upgrade_writes_the_101_then_positions_the_socket_for_framing() {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("loopback bind must succeed");
        let addr = listener.local_addr().unwrap();
        const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

        let client_thread = thread::spawn(move || {
            let mut client =
                std::net::TcpStream::connect(addr).expect("loopback connect must succeed");
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            write!(
                client,
                "GET /rpc HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {KEY}\r\n\r\n"
            )
            .unwrap();
            client.flush().unwrap();

            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                client
                    .read_exact(&mut byte)
                    .expect("reading the 101 head must not hang or fail");
                head.push(byte[0]);
            }
            let head = String::from_utf8(head).unwrap();
            assert!(
                head.starts_with("HTTP/1.1 101 Switching Protocols\r\n"),
                "unexpected head: {head}"
            );
            assert!(
                head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"),
                "unexpected accept key in: {head}"
            );

            // The socket must be positioned exactly at the first WebSocket frame now: a real
            // client WebSocket over this SAME stream, with no extra read or resync, proves it.
            let mut client_ws = WebSocket::from_raw_socket(client, Role::Client, None);
            client_ws.send(Message::text("hello")).unwrap();
        });

        let (mut stream, _peer) = listener.accept().expect("loopback accept must succeed");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        // `upgrade` never reads the request head itself (module doc: "no re-read, no peek") --
        // that is Task 11's handshake-thread job (`http::parse_head`'s caller), simulated here
        // by the same byte-at-a-time scan the client thread above uses to find its own
        // response terminator.
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream
                .read_exact(&mut byte)
                .expect("reading the request head must not hang or fail");
            head.push(byte[0]);
        }
        // Nothing pipelined in this test's own request write, and the byte-at-a-time read
        // above stops exactly at the terminator, so `leftover` is genuinely empty here.
        let (mut reader, _writer) = upgrade(stream, KEY, Vec::new()).expect("upgrade must succeed");
        let mut buf = [0u8; 64];
        let n = reader.read(&mut buf).expect("read must succeed");
        assert_eq!(&buf[..n], b"hello\n");

        client_thread.join().expect("client thread panicked");
    }

    // -----------------------------------------------------------------------------------
    // M1 (review 2026-08-23, plan Amendment A8): `upgrade` must clear any read deadline the
    // caller left on the socket, or every admitted connection inherits Task 11's
    // `HEAD_READ_TIMEOUT` and starts failing its reads with `WouldBlock` the moment it has been
    // idle that long.
    // -----------------------------------------------------------------------------------

    #[test]
    fn upgrade_clears_the_head_read_timeout_on_both_halves() {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("loopback bind must succeed");
        let addr = listener.local_addr().unwrap();
        const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

        let client_thread = thread::spawn(move || {
            let mut client =
                std::net::TcpStream::connect(addr).expect("loopback connect must succeed");
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            write!(
                client,
                "GET /rpc HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {KEY}\r\n\r\n"
            )
            .unwrap();
            client.flush().unwrap();
            // This test only checks what `upgrade` leaves on the SERVER side's own two
            // handles, so nothing here inspects the response -- but the client must actually
            // READ it (not just fire the request and exit) so its socket stays open until the
            // server's own `http::write_101` call has landed. Closing early races that write:
            // caught live, `upgrade(...).expect("upgrade must succeed")` panicked with
            // `Os { code: 32, kind: BrokenPipe }` under full-suite parallel load often enough to
            // be a real flake, not a hypothetical one -- the client thread finishing (and
            // dropping its socket) before the server got scheduled to write was enough to sever
            // the connection out from under it.
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                client
                    .read_exact(&mut byte)
                    .expect("reading the 101 head must not hang or fail");
                head.push(byte[0]);
            }
        });

        let (stream, _peer) = listener.accept().expect("loopback accept must succeed");

        // Reproduces Task 11's exact sequence (plan:754, spec §4.1 step 1): bound the head read
        // with `HEAD_READ_TIMEOUT` BEFORE reading it. This sets `SO_RCVTIMEO` on the socket
        // itself, which is the whole bug -- it survives `try_clone()` into both of `upgrade`'s
        // halves unless `upgrade` clears it first.
        stream
            .set_read_timeout(Some(crate::config::HEAD_READ_TIMEOUT))
            .expect("set_read_timeout must succeed");

        let (reader, writer) = upgrade(stream, KEY, Vec::new()).expect("upgrade must succeed");

        // Deadline-free by construction, not merely by a generous timeout: `read_timeout()` is
        // a plain getter over `SO_RCVTIMEO`, so neither assertion below can hang or flake
        // regardless of machine load.
        let read_half_timeout = reader
            .ws
            .get_ref()
            .inner
            .read_timeout()
            .expect("read_timeout() must succeed");
        assert_eq!(
            read_half_timeout, None,
            "upgrade must clear the read half's deadline -- HEAD_READ_TIMEOUT (spec §4.1 step \
             1) must not outlive the head read it was scoped to (plan Amendment A8)"
        );

        let write_half_timeout = writer
            .write
            .lock()
            .expect("write mutex must not be poisoned in this test")
            .ws
            .get_ref()
            .read_timeout()
            .expect("read_timeout() must succeed");
        assert_eq!(
            write_half_timeout, None,
            "upgrade must clear the write half's deadline too -- both halves came from the \
             same try_clone()'d socket (plan Amendment A8)"
        );

        client_thread.join().expect("client thread panicked");
    }
}
