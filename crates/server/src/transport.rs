//! NDJSON transport: bytes in, bytes out (docs/design/server-crate.md §6, Task 7; the §6.4.3
//! reader/writer threads per server-split-plan Tasks 3 and 5).
//!
//! Everything interesting already happened in `dispatch::Server::handle_emit` — this module
//! reads LF-delimited JSON-RPC lines on a dedicated reader thread, feeds them (via the
//! inbound channel) to `handle_emit` on the dispatch thread, and forwards every emitted
//! frame to a dedicated writer thread that writes them back LF-delimited. It contains no
//! `SessionStore`, no `EventLog`, and no matching on `Request`'s variants or on serde's
//! `Display` text: it may only construct the four envelope-level errors
//! (`-32700`/`-32600`/`-32601`/`-32602`) that arise from a line failing to parse before it ever
//! becomes a `ClientMessage`, classifying structurally via `Request::is_known_method` (spec
//! §6.3).

use std::io::{BufRead, Write};
use std::sync::mpsc;

use hephaestus_protocol::{ClientMessage, Request, RequestId, RpcError, ServerMessage};

use crate::controls::Inbound;
use crate::dispatch::Server;
use crate::subscriptions::ConnectionId;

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
/// queue, else block on `recv`. On an inbox-bearing `Server` ([`Server::with_controls`]) that
/// loop runs through the server's own `ControlInbox`, so a turn's boundary poll drains the
/// SAME channel mid-turn: control frames are consumed at the turn's seams and every other
/// frame is deferred, answered in arrival order after the turn (spec §6.4.4). On a bare
/// `Server` the loop drains a serve-local channel and every frame flows straight through
/// `handle_emit`, exactly as before.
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
/// Fix 3 (adversarial review 2026-08-25): `Server::detach_control_writer()`, wrapped so it
/// runs when its guard is dropped — by an explicit `drop(..)` on the ordinary path, or by
/// ordinary stack unwinding when a dispatch-thread panic passes through `serve`'s scope.
///
/// **The hazard this closes.** `serve`'s teardown (`server.detach_control_writer();
/// drop(frame_tx);`, right before `writer.join()`/`reader.join()`) used to run only on the
/// path that falls through the dispatch loop normally. `std::thread::scope` always joins its
/// spawned threads before letting a panic in its own closure continue propagating — so on a
/// dispatch-thread panic (Task 3 added three new panic sites on this path; Fix 4 has since
/// closed two of them, but the mechanism itself is pre-existing and general), the writer
/// thread's `frame_rx.recv()` blocks on the `ControlInbox`'s own cloned writer `Sender`, which
/// is reachable only through `*server` — a borrowed, not owned, value the panicking closure's
/// own local-variable unwind does not touch — surviving the unwind and never closing the
/// channel. `std::thread::scope` then blocks forever inside its own join, and `serve` (and
/// whatever called it — for the gateway daemon, once per admitted connection) hangs rather
/// than returning an error or letting the panic propagate. Measured with a 5-second watchdog
/// before this fix: `serve` never settled. See
/// `tests::a_panicking_dispatch_lets_serve_return_rather_than_hang`.
///
/// **Why a `Deref`/`DerefMut` wrapper instead of a closure-based guard.** `crates/gateway/src/lib.rs`'s
/// `OnDrop<F: FnOnce()>` is the idiom this repo already uses for exactly this shape of problem,
/// and its own doc is the reason it is not imported here: `server` has no dependency on
/// `gateway` (`scripts/check_boundaries.py`), and one must not be added just to reach a
/// same-shaped private type. Reimplementing that shape here literally (a closure capturing
/// `server: &mut Server` for later invocation) does not typecheck: `serve`'s dispatch loop
/// calls `server.next_inbound()`/`server.handle_inbound(..)` — further mutable uses — for its
/// entire duration, which would conflict with a guard closure holding its OWN exclusive borrow
/// of the same `&mut Server` open across that whole span. A `Deref`/`DerefMut` wrapper makes
/// the guard the ONE path to `Server` for the risky section instead of a second, competing one:
/// every existing `server.foo()` call site keeps compiling unchanged (auto-deref resolves
/// through the wrapper), and the wrapper's `Drop` impl is the only thing that ever needs
/// `&mut Server` again, at the moment it already legitimately has it.
struct DetachWriterOnDrop<'s> {
    server: &'s mut Server,
}

impl std::ops::Deref for DetachWriterOnDrop<'_> {
    type Target = Server;
    fn deref(&self) -> &Server {
        self.server
    }
}

impl std::ops::DerefMut for DetachWriterOnDrop<'_> {
    fn deref_mut(&mut self) -> &mut Server {
        self.server
    }
}

impl Drop for DetachWriterOnDrop<'_> {
    fn drop(&mut self) {
        self.server.detach_control_writer();
    }
}

/// **Termination contract (spec §6.4.3):** the connection ends when the client closes its
/// write end (EOF). A client that neither reads nor closes can leave `serve` blocked in the
/// read — exactly as true of the old single loop blocked in `read_until`, so not a
/// regression, but now a stated contract rather than an accident. Both in-repo clients close
/// their pipe ends on exit, and stdio serving ends at process death.
pub fn serve<R: BufRead + Send, W: Write + Send>(
    server: &mut Server,
    input: R,
    output: W,
) -> Result<(), ServeError> {
    std::thread::scope(|scope| {
        let (frame_tx, frame_rx) = mpsc::channel::<ServerMessage>();

        // The writer thread: owns `W`, drains the channel, one `write_message` (flush
        // included) per frame. Exits on channel close or the first write error, returning
        // the error so `serve` can surface it after the read loop stops.
        let writer = scope.spawn(move || -> Result<(), std::io::Error> {
            let mut output = output;
            while let Ok(frame) = frame_rx.recv() {
                write_message(&mut output, &frame)?;
            }
            Ok(())
        });

        // Which channel the dispatch loop drains (spec §6.4.3/§6.4.4): an inbox-bearing
        // `Server` supplies its own — the same channel its turns poll at their boundaries,
        // which is the whole point — and gets the writer sender attached for mid-turn acks.
        // A bare `Server` gets a serve-local channel; nothing ever defers on it, so its loop
        // is a plain `recv`.
        let (inbound_tx, local_rx) = match server.connect_controls() {
            Some(tx) => {
                server.attach_control_writer(frame_tx.clone());
                (tx, None)
            }
            None => {
                let (tx, rx) = mpsc::channel::<Inbound>();
                (tx, Some(rx))
            }
        };

        // Fix 3: from here on, every `server.foo(..)` call below goes through the guard, not
        // the raw `&mut Server` — see `DetachWriterOnDrop`'s own doc for why this has to be a
        // `Deref`/`DerefMut` wrapper rather than a closure. Wrapped only now, not from the top
        // of this function, because `connect_controls`/`attach_control_writer` just above are
        // the two calls that establish the very thing this guard exists to tear down; nothing
        // before this point can panic in a way this guard would need to catch.
        let mut server = DetachWriterOnDrop { server };

        // The reader thread (spec §6.4.3): owns `R`, runs `parse_line` and NOTHING else — it
        // constructs only the four envelope-level errors and never any other frame. On EOF
        // (or a read error) it drops its `Sender` and exits; the dropped `Sender` is the
        // EOF signal dispatch's `recv` observes once the already-read frames drain.
        let reader = scope.spawn(move || -> Result<(), std::io::Error> {
            let mut input = input;
            let mut buf: Vec<u8> = Vec::new();
            let result = loop {
                buf.clear();
                // `read_until` rather than `read_line`: `read_line` requires the bytes to be
                // valid UTF-8 and returns `Err(InvalidData)` otherwise, which would kill the
                // whole session over one mangled line — the exact "one bad line must not
                // kill the session" invariant this module documents. Reading raw bytes and
                // validating them ourselves (strictly, spec §6.3 — never `from_utf8_lossy`)
                // keeps the stream recoverable: a non-UTF-8 line becomes a normal `-32700`
                // and the next line still reads fine.
                let bytes_read = match input.read_until(b'\n', &mut buf) {
                    Ok(n) => n,
                    Err(e) => break Err(e),
                };
                if bytes_read == 0 {
                    break Ok(());
                }
                let text = match std::str::from_utf8(&buf) {
                    Ok(text) => text,
                    Err(_) => {
                        let inbound = Inbound::Malformed {
                            connection: ConnectionId::LOCAL,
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

                let (id, parsed) = parse_line(text);
                let inbound = match parsed {
                    Ok(msg) => Inbound::Frame {
                        connection: ConnectionId::LOCAL,
                        msg,
                    },
                    Err(error) => Inbound::Malformed {
                        connection: ConnectionId::LOCAL,
                        id,
                        error,
                    },
                };
                if inbound_tx.send(inbound).is_err() {
                    // Dispatch stopped listening (writer death path) — nothing left to feed.
                    break Ok(());
                }
            };
            // Deterministic shutdown order, deliberately explicit: the `Sender` drops BEFORE
            // `R` is released, so by the time anything can observe `R`'s release (e.g. a
            // test double's `Drop`), every frame this thread read is already in the channel
            // and the channel is closed. Tests key their "the whole pipe is in the inbox"
            // waits off exactly this ordering.
            drop(inbound_tx);
            drop(input);
            result
        });

        // The dispatch loop, on the caller's own thread — `Server` never crosses a thread
        // boundary (spec §6.4.3). Pop deferred, else `recv`; `None` means reader EOF with
        // nothing deferred: the connection is over. A failed emit `send` means the writer
        // died (its own error is reported after the join below); dispatch still runs the
        // current frame to completion so a turn closes durably (§6.4.3's disconnect row),
        // then stops cleanly.
        let dispatch_result: Result<(), ServeError> = loop {
            let inbound = match &local_rx {
                Some(rx) => rx.recv().ok(),
                None => server.next_inbound(),
            };
            let Some(inbound) = inbound else {
                break Ok(());
            };
            // `emit` forwards to the writer channel THE MOMENT dispatch produces a frame
            // (spec §6.4.1/§6.4.2) — mid-`handle_emit`, mid-turn. `Server::handle_inbound`
            // (plan Task 3) is what interprets `inbound`'s variant; on this single-connection
            // loop it only ever sees `Frame`/`Malformed`, both tagged `ConnectionId::LOCAL`
            // above, so this is behaviourally the same two-arm handling as before — now total
            // over all four `Inbound` variants instead of exhaustive-by-luck over two.
            let mut writer_gone = false;
            server.handle_inbound(inbound, &mut |frame| {
                if frame_tx.send(frame).is_err() {
                    writer_gone = true;
                }
            });
            if writer_gone {
                break Ok(());
            }
        };

        // Dropping the sender is the writer's shutdown signal (spec §6.4.3): it drains every
        // queued frame, then its `recv` errors and it exits. The reader exits on its own EOF
        // or read error; if dispatch stopped early (writer death), the reader's next `send`
        // fails and it exits too — though a client that neither reads nor closes can still
        // hold the reader (and therefore this join) in a blocked read, exactly the stated
        // termination contract above.
        // The inbox's writer-sender clone must go too — the writer thread only exits once
        // EVERY sender is gone, and the clone attached for mid-turn acks lives inside the
        // server, which outlives this call. Explicit `drop(server)` (Fix 3), not a bare
        // `server.detach_control_writer()` call: `server` is the `DetachWriterOnDrop` guard
        // now, and dropping it here — on the ordinary path, BEFORE `writer.join()` below,
        // which blocks on exactly this having happened — calls that same method from its
        // `Drop` impl. Nothing after this line uses `server` again, so consuming it here costs
        // nothing on the path that was already correct; what it buys is the SAME call firing
        // during a panic's unwind, at the point the panic actually passes through this frame,
        // which is what a bare method call can never do.
        drop(server);
        drop(frame_tx);
        let writer_result = writer.join().expect("the writer thread must not panic");
        let reader_result = reader.join().expect("the reader thread must not panic");

        // A dispatch-side error takes precedence, then a read error (the same precedence the
        // old single loop gave it), then the writer's — `BrokenPipe` keeps `ServeError::Io`'s
        // documented map-to-clean-exit guidance at the caller.
        dispatch_result?;
        reader_result.map_err(ServeError::Io)?;
        writer_result.map_err(ServeError::Io)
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
    parse_line(line).1
}

/// The shared implementation behind [`read_message`]: also recovers the `id`, which
/// `read_message`'s signature (fixed by the protocol design) has no room to return but [`serve`]
/// needs to attach to the error frame it writes.
fn parse_line(line: &str) -> (Option<RequestId>, Result<ClientMessage, RpcError>) {
    let value: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return (None, Err(RpcError::parse_error(e.to_string()))),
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
                Err(RpcError::invalid_request(
                    "envelope carries no `method` string: either a malformed shape or a JSON \
                     array (this protocol version accepts no batches, spec §5.1)",
                )),
            );
        }
    };

    // The Task 1 ruling: probe `jsonrpc` structurally, BEFORE the known-method check below. A
    // missing or non-`"2.0"` version is `-32600` — the version field is the outermost
    // contract, and a line that fails it is not speaking this protocol at all, so it must not
    // be classified by the quality of its `params` (which is what letting it fall through to
    // the known-method check, then the full decode, used to do).
    let jsonrpc_is_2_0 = matches!(value.get("jsonrpc").and_then(|v| v.as_str()), Some("2.0"));
    if !jsonrpc_is_2_0 {
        return (
            id,
            Err(RpcError::invalid_request("envelope is not JSON-RPC 2.0")),
        );
    }

    if !Request::is_known_method(method) {
        return (id, Err(RpcError::method_not_found(method)));
    }

    match serde_json::from_value::<ClientMessage>(value) {
        Ok(msg) => (id, Ok(msg)),
        Err(e) => (id, Err(RpcError::invalid_params(e.to_string()))),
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
        JsonRpcNotification, JsonRpcResponse, JsonRpcVersion, Notification, Outcome,
        PROTOCOL_VERSION, Request, Response,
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

    /// Task 9 (spec §6.4.6, construction decides): a controls-bearing server served over the
    /// REAL `serve` loop — the production shape `cli::server_for` builds for every
    /// subcommand — advertises `v1_with_controls` at the handshake: `Steering` and
    /// `Approvals` served, `Compaction` still not. The bare half of the pairing is every
    /// other test in this module (`test_server` → `v1_without_loop`, unchanged).
    #[test]
    fn serve_with_controls_advertises_steering_and_approvals() {
        let mut server = Server::with_controls(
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
                assert!(!capabilities.serves(hephaestus_protocol::Capability::Compaction));
            }
            other => panic!("expected Initialized, got {other:?}"),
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
        // the same `Server` — `handle` is stateful across calls, `serve` just drives it.
        // `session/create` already appended the session's one real `Preamble` (Task 10), so
        // this append is a `StepStarted` instead — any other legal event proves the same
        // round-trip property without colliding on `AppendError::PreambleAlreadyPresent`.
        let append_line = line(
            3,
            Request::Append {
                session,
                events: vec![hephaestus_protocol::EventDraft {
                    at: Timestamp(1),
                    body: EventBody::Journal(hephaestus_events::JournalEvent::StepStarted {
                        step: StepId::new(0, 0),
                    }),
                }],
            },
        );
        let mut output2 = Vec::new();
        serve(
            &mut server,
            Cursor::new(append_line.into_bytes()),
            &mut output2,
        )
        .unwrap();
        let more = parse_output(&output2);
        assert_eq!(more.len(), 1);
        match &response_of(&more[0]).outcome {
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
        // where a naive "just split on \n" writer would break the framing.
        let mut input2 = String::new();
        input2.push_str(&line(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));
        input2.push_str(&line(
            4,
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
        // 1 `Subscribed` response + 1 historical replay of `session_started` (seq 0, nothing
        // else exists yet) + 1 pushed `stream/event` (the preamble carrying the embedded `\n`)
        // + 1 `Appended` response.
        assert_eq!(non_empty_lines.len(), messages.len());
        assert_eq!(messages.len(), 4, "unexpected message count: {messages:?}");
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

    /// A scripted delta provider for [`turn_events_stream_mid_turn_before_the_response`]:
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
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: hephaestus_events::DrainMode::OneAtATime,
                },
            ))
        }
    }

    /// THE streaming inversion, server-side (server-split-plan Task 4's test-first demand;
    /// Task 3's mid-`handle_emit` delivery proof rides on the provider's wait): with a
    /// subscribed session, `turn/submit`'s events — the step-0 prelude `UserMessage`
    /// included — are WRITTEN to `W` before the `TurnSubmitted` response, and the scripted
    /// deltas land between `TurnStarted` and `TurnEnded`, not after the turn (spec §6.4.2,
    /// §6.4.3). The provider blocks until the prelude is visible in the sink, so under the
    /// old post-turn drain this test would fail by loud timeout, never by luck. Ordering of
    /// `handle`'s collected `Vec` for the same input is pinned separately
    /// (`dispatch::tests::handle_and_handle_emit_produce_identical_frames` and
    /// `dispatch::tests::turn_events_reach_subscribers` — Global Constraint 4).
    #[test]
    fn turn_events_stream_mid_turn_before_the_response() {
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

        // Round 2: subscribe, then submit. The provider's wait inside the turn is what makes
        // this fail loudly (not flakily) if streaming regresses to the post-turn burst.
        let mut input = line(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        input.push_str(&line(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("stream please")],
            },
        ));
        serve(
            &mut server,
            Cursor::new(input.into_bytes()),
            SharedWriter(Arc::clone(&sink)),
        )
        .unwrap();

        assert!(
            saw_prelude.load(Ordering::SeqCst),
            "the provider must have observed the prelude UserMessage on the wire MID-TURN"
        );

        let frames = &parse_output(&sink.contents())[setup_count..];
        // Frame order: Subscribed response, historical replay, then the turn's live events,
        // then TurnSubmitted LAST (§6.2 held by construction — one ordered channel).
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
        assert_eq!(
            turn_submitted_at,
            frames.len() - 1,
            "TurnSubmitted must be the LAST frame: {frames:?}"
        );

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
        // Every turn event precedes the response; the deltas sit strictly between
        // TurnStarted and TurnEnded — mid-turn, not an after-the-fact burst.
        for &at in turn_started
            .iter()
            .chain(&user_messages)
            .chain(&deltas)
            .chain(&turn_ended)
        {
            assert!(at < turn_submitted_at, "{frames:?}");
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
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: DrainMode::OneAtATime,
                },
            ))
        }
    }

    fn gated_controls_server(path: &Path, gate: Arc<dyn Fn() + Send + Sync>) -> Server {
        let mut server = Server::with_controls(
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
    /// included — is provably in the inbox), and the wire shows, in order: the
    /// `Response::Interrupted` ack, the durable `TurnEnded { Aborted }` stream event, the
    /// `TurnSubmitted { reason: Aborted }` response, and only then the answer to the
    /// deferred non-control frame that followed the interrupt on the pipe. The declared
    /// `bash` call has its (denied, synthetic) `ToolResult` — batch integrity survives the
    /// interrupt.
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
                        },
                    )
                    .into_bytes(),
                )
                .unwrap();
            // All 4 lines parsed and in the inbox; release step 0 so the next boundary
            // poll consumes them.
            state.wait_quiescent(4);
            resume.open();
            sink.wait_for_substring("\"type\":\"turn_submitted\"");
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
        match &response_of(&frames[submitted_at]).outcome {
            Outcome::Result(Response::TurnSubmitted { reason, .. }) => {
                assert_eq!(*reason, TurnEndReason::Aborted);
            }
            other => panic!("expected TurnSubmitted{{Aborted}}, got {other:?}"),
        }
        let deferred_at = response_position(frames, 6);
        match &response_of(&frames[deferred_at]).outcome {
            Outcome::Result(Response::Sessions { .. }) => {}
            other => panic!("expected the deferred Sessions answer, got {other:?}"),
        }

        assert!(
            interrupted_at < turn_ended_at,
            "the ack precedes the durable close: {frames:?}"
        );
        assert!(
            turn_ended_at < submitted_at,
            "§6.2: the response follows its events: {frames:?}"
        );
        assert!(
            submitted_at < deferred_at,
            "the deferred frame is answered after the turn: {frames:?}"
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

    /// Task 7, the §6.4.3 disconnect row end to end: the client vanishes (EOF) mid-turn —
    /// nothing but subscribe + submit ever arrives — and the turn aborts at the next
    /// boundary, appending `TurnEnded { Aborted }` durably; `serve` returns `Ok`, and a
    /// fresh server over the SAME store resumes the session with ZERO crash-window repairs:
    /// the log closed cleanly (the ruling that rejected "finish and discard" and "kill the
    /// turn" paid off).
    #[test]
    fn disconnect_mid_turn_closes_the_turn_durably() {
        let path = crate::store::temp_db_path();
        let eof = TestGate::new();
        let eof_for_provider = Arc::clone(&eof);
        let gate: Arc<dyn Fn() + Send + Sync> = Arc::new(move || eof_for_provider.wait_open());
        let mut server = gated_controls_server(&path, gate);
        let sink = SharedSink::new();
        let (session, setup_count) = setup_session_over_pipes(&mut server, &sink);

        let mut input = line(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        );
        input.push_str(&line(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("run curl")],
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
        let turn_ended_at = event_position(frames, "TurnEnded{Aborted}", |e| {
            matches!(
                &e.body,
                EventBody::Journal(JournalEvent::TurnEnded {
                    reason: TurnEndReason::Aborted,
                    ..
                })
            )
        });
        let submitted_at = response_position(frames, 4);
        assert!(turn_ended_at < submitted_at);

        // The log closed cleanly: a resume on a FRESH server over the same store finds no
        // crash-window violations to repair.
        drop(server);
        let mut reopened = Server::new(
            crate::store::SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap(),
        );
        let mut input = initialize_line(1);
        input.push_str(&line(2, Request::ResumeSession { session }));
        let mut output = Vec::new();
        serve(&mut reopened, Cursor::new(input.into_bytes()), &mut output).unwrap();
        let messages = parse_output(&output);
        match &response_of(&messages[1]).outcome {
            Outcome::Result(Response::SessionResumed { repaired, .. }) => {
                assert!(
                    repaired.is_empty(),
                    "a live-interrupted turn closed cleanly, so resume must repair NOTHING \
                     (TurnEndReason::Interrupted stays crash-recovery-only): {repaired:?}"
                );
            }
            other => panic!("expected SessionResumed, got {other:?}"),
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
    /// holds step 0 open until the steer line is provably in the inbox, and the feed stays
    /// OPEN so nothing disconnects — is enqueued at the next boundary (`SteeringEnqueued` on
    /// the stream BEFORE the `Steered` ack), drains into the SAME turn's next step as a
    /// live-streamed `UserMessage { origin: Steer }`, and the turn completes normally with
    /// the response last.
    #[test]
    fn mid_turn_steer_end_to_end_over_pipes() {
        let path = crate::store::temp_db_path();
        let state = Arc::new(FeedState {
            state: Mutex::new((0, false)),
            cv: Condvar::new(),
        });
        let state_for_provider = Arc::clone(&state);
        // Quiescent at 3 lines = subscribe + submit + steer all parsed and in the inbox.
        let gate: Arc<dyn Fn() + Send + Sync> =
            Arc::new(move || state_for_provider.wait_quiescent(3));
        let mut server = gated_controls_server(&path, gate);
        let sink = SharedSink::new();
        let (session, setup_count) = setup_session_over_pipes(&mut server, &sink);

        let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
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
            sink.wait_for_substring("\"type\":\"turn_submitted\"");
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
        match &response_of(&frames[submitted_at]).outcome {
            Outcome::Result(Response::TurnSubmitted { reason, .. }) => {
                assert_eq!(*reason, TurnEndReason::Completed);
            }
            other => panic!("expected TurnSubmitted{{Completed}}, got {other:?}"),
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
        assert!(turn_ended_at < submitted_at, "§6.2: response last");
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

        let mut submit_output = Vec::new();
        serve(
            &mut server,
            Cursor::new(hostile_line.into_bytes()),
            &mut submit_output,
        )
        .unwrap();
        let submit_messages = parse_output(&submit_output);
        assert_eq!(submit_messages.len(), 1, "{submit_messages:?}");
        match &response_of(&submit_messages[0]).outcome {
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
        // `serve` topology. `session/create` itself appends two events (a journal
        // `SessionStarted` at Seq(0), then the real `Preamble` at Seq(1) — Task 10) — this
        // asserts against THAT baseline structurally (no image, no turn) rather than an exact
        // count, the same robust pattern `dispatch::tests::
        // turn_submit_carrying_an_image_is_refused_and_appends_nothing` uses.
        let events_line = line(
            4,
            Request::GetEvents {
                session,
                from_seq: Seq(0),
                limit: 100,
                kinds: None,
            },
        );
        let mut events_output = Vec::new();
        serve(
            &mut server,
            Cursor::new(events_line.into_bytes()),
            &mut events_output,
        )
        .unwrap();
        match &response_of(&parse_output(&events_output)[0]).outcome {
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

        let submit_line = line(
            3,
            Request::SubmitTurn {
                session,
                content: vec![ContentBlock::text("hello")],
            },
        );
        let mut submit_output = Vec::new();
        serve(
            &mut server,
            Cursor::new(submit_line.into_bytes()),
            &mut submit_output,
        )
        .unwrap();
        let messages = parse_output(&submit_output);
        let last = messages.last().expect("at least the final response");
        match &response_of(last).outcome {
            Outcome::Result(Response::TurnSubmitted { reason, .. }) => {
                assert_eq!(
                    *reason,
                    hephaestus_events::TurnEndReason::Completed,
                    "a real, text-only turn must still run end to end"
                );
            }
            other => panic!("expected TurnSubmitted{{Completed}}, got {other:?}"),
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
    }

    /// Fix 3. See `DetachWriterOnDrop`'s own doc for the mechanism; this is the end-to-end
    /// proof. A WATCHDOG, not a plain assertion on `serve`'s return value — the failure mode
    /// under test is "never returns at all", and an assertion never runs if the call it is
    /// asserting on never comes back. Measured before this fix, with this exact rig: `serve`
    /// never settled inside a 5-second watchdog.
    #[test]
    fn a_panicking_dispatch_lets_serve_return_rather_than_hang() {
        let mut server = Server::with_controls(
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

        let submit_line = line(
            3,
            Request::SubmitTurn {
                session,
                content: vec![ContentBlock::text("hi")],
            },
        );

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
                     teardown-on-unwind regressed: DetachWriterOnDrop is not running (or was \
                     removed), the ControlInbox's cloned writer Sender is outliving the panic, \
                     and the writer thread's recv() is parked forever"
                )
            });
        assert!(
            panicked,
            "PanickingIngredients::build must actually panic, or this test is not exercising \
             Fix 3 at all"
        );
    }
}
