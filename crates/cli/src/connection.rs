//! `Connection`: the client half of the NDJSON wire (docs/design/cli-crate.md §2, §2.1).
//!
//! Mints ids, writes one request line, then reads messages until the `Response` carrying that
//! id arrives — handing every `Notification` seen along the way to a callback first. One client,
//! one connection, synchronous requests: there is never more than one outstanding id, so
//! correlation needs no map and there is no reader thread (Global Constraint 7).
//!
//! Generic over `BufRead`/`Write` (Global Constraint 10) so the same code drives real
//! `std::io::pipe()` pairs in `main` and scripted `Cursor`/`Vec<u8>` fixtures in tests — this
//! module owns no process-level IO handle of its own; only `main` does.
//!
//! `repl.rs` is the real caller as of Task 6 — the blanket `#![allow(dead_code)]` that covered
//! Tasks 2-5 (no caller yet) is gone. One exception, corrected by Task 6 Fix 1: `trace()` has
//! no production caller (only this module's own tests call it) and carries a per-item
//! `#[allow(dead_code)]` documenting that rather than silently relying on `pub` visibility
//! making the lint moot either way.

use std::io::{BufRead, Write};

use hephaestus_protocol::{
    ClientMessage, JsonRpcResponse, JsonRpcVersion, Notification, Outcome, Request, RequestId,
    Response, RpcError, ServerMessage,
};

use crate::render;

/// Recovers the `id` field from a hand-written line, if present and shaped like one of
/// `RequestId`'s two forms (a JSON number or a JSON string) — used by `send_raw` to correlate a
/// line the user typed the same way `request` correlates one it minted itself. Returns `None`
/// for anything else: unparseable JSON, no `id` field, `id: null`, or an `id` of some other
/// JSON type — all of which the server itself cannot attribute either, so `send_raw` falls back
/// to reading exactly one frame.
fn recover_id(line: &str) -> Option<RequestId> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let id = value.get("id")?;
    if let Some(n) = id.as_u64() {
        Some(RequestId::Number(n))
    } else {
        id.as_str().map(|s| RequestId::Text(s.to_string()))
    }
}

/// Turns an id-less `Response`'s outcome into the `RpcError` an `Undirected` error carries —
/// shared by `correlate` and `wait_notifications`, the two places a frame with no id can turn
/// up. The protocol never actually sends an id-less success — every id-less response is an
/// envelope-level failure — but the match must stay exhaustive; synthesizes an honest `RpcError`
/// that identifies itself as client-made (the `client-synthesized:` prefix) rather than
/// pretending to be the server's own.
fn undirected_error(outcome: Outcome) -> RpcError {
    match outcome {
        Outcome::Error(e) => e,
        Outcome::Result(_) => RpcError::invalid_request(
            "client-synthesized: server sent an id-less response with no error payload",
        ),
    }
}

/// The client end of one NDJSON connection. Generic over the streams so the same code serves
/// real pipes (`main`) and scripted fixtures (tests) — Global Constraint 10.
pub struct Connection<R: BufRead, W: Write> {
    reader: R,
    writer: W,
    next_id: u64,
    trace: bool,
    desynchronized: bool,
}

/// What can go wrong driving a `Connection`: transport failures and protocol-framing failures,
/// never the server's own typed answer (`RpcError`, which travels inside `Ok(Err(_))` instead —
/// see `Connection::request`).
#[derive(Debug)]
pub enum ClientError {
    /// Reading from or writing to the underlying streams failed.
    Io(std::io::Error),
    /// The server closed the connection before answering.
    Disconnected,
    /// A line that is not a decodable `ServerMessage`.
    BadMessage {
        /// The offending line, verbatim (minus its trailing newline).
        line: String,
        /// Why it failed to decode.
        source: serde_json::Error,
    },
    /// A response arrived carrying an id we never sent. With one client and one outstanding
    /// request this is a server bug, and swallowing it would hide it.
    UnexpectedId {
        /// The id the response actually carried.
        got: RequestId,
    },
    /// Server answered without an id — it could not attribute a line to a request. The carried
    /// error is surfaced so the user sees the actual `-32700`/`-32600` text instead of a bare
    /// "something went wrong".
    Undirected {
        /// The server's own error for the line it could not attribute.
        error: RpcError,
    },
    /// Framing is no longer trustworthy; later calls refuse rather than read a stale frame.
    Desynchronized,
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Io(e) => write!(f, "connection IO error: {e}"),
            ClientError::Disconnected => {
                write!(f, "server closed the connection before answering")
            }
            ClientError::BadMessage { line, source } => {
                write!(f, "undecodable server message ({source}): {line:?}")
            }
            ClientError::UnexpectedId { got } => {
                write!(f, "response carried an id we never sent: {got:?}")
            }
            ClientError::Undirected { error } => {
                write!(
                    f,
                    "server could not attribute a line to any request: {} ({})",
                    error.message, error.code
                )
            }
            ClientError::Desynchronized => {
                write!(
                    f,
                    "connection framing is no longer trustworthy; start a fresh connection"
                )
            }
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ClientError::Io(e) => Some(e),
            ClientError::BadMessage { source, .. } => Some(source),
            ClientError::Disconnected
            | ClientError::UnexpectedId { .. }
            | ClientError::Undirected { .. }
            | ClientError::Desynchronized => None,
        }
    }
}

impl<R: BufRead, W: Write> Connection<R, W> {
    /// Builds a connection over `reader`/`writer`. Ids start at 1; tracing starts off.
    pub fn new(reader: R, writer: W) -> Self {
        Connection {
            reader,
            writer,
            next_id: 1,
            trace: false,
            desynchronized: false,
        }
    }

    /// Echo every frame in both directions to the trace sink (`wire on`).
    pub fn set_trace(&mut self, on: bool) {
        self.trace = on;
    }

    /// Whether tracing is currently on.
    ///
    /// Task 6 Fix 1: no production caller reaches this getter yet — `repl.rs` flips tracing
    /// with `set_trace` (the `wire on`/`wire off` command) but never reads it back; only this
    /// module's own tests do (`trace_echoes_both_directions`, `tracing_off_produces_no_trace_output`).
    /// A production caller arrives with the TUI, which will want to reflect tracing state in a
    /// status line rather than just setting it blind. Kept (not deleted) and annotated rather
    /// than reshaping the tests around some other accessor: it is a genuine, minimal public API
    /// a `Connection` should offer, and `#[allow(dead_code)]` says so honestly instead of
    /// silently relying on `pub` in a library crate never tripping the lint regardless of
    /// whether anything outside `#[cfg(test)]` calls it — the same false-negative this task's
    /// Fix 1 closes for `render::SENT`/`render::RECV`.
    #[allow(dead_code, reason = "no production caller yet — arrives with the TUI")]
    pub fn trace(&self) -> bool {
        self.trace
    }

    /// `true` once any path has consumed a frame that is not its answer and cannot be
    /// accounted for — `Undirected`, `UnexpectedId`, or `BadMessage`, encountered while
    /// correlating a `request`/`send_raw` answer or while waiting for notifications (see
    /// `correlate`, `wait_notifications`). The flag keys on the CONDITION, not on which method
    /// was reading: any such frame means the connection's framing is unknowable. Modelled on
    /// the server's own poisoning (server spec §2.3): when state is unknowable, refuse loudly
    /// and require a fresh connection rather than guessing.
    pub fn desynchronized(&self) -> bool {
        self.desynchronized
    }

    /// Sends `request` under a fresh id, then reads until the `Response` with that id.
    /// EVERY `Notification` read along the way is passed to `on_notification` before the
    /// response is returned — a subscriber must never see a response citing a `Seq` it has
    /// not been shown (server spec §6.2).
    ///
    /// The outer `Result` is a transport failure; the inner one is the server's own answer.
    pub fn request(
        &mut self,
        request: Request,
        trace_out: &mut dyn Write,
        on_notification: &mut dyn FnMut(&Notification, &mut dyn Write),
    ) -> Result<Result<Response, RpcError>, ClientError> {
        if self.desynchronized {
            return Err(ClientError::Desynchronized);
        }

        let id = RequestId::Number(self.next_id);
        self.next_id += 1;

        let msg = ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: Some(id.clone()),
            request,
        };
        let line = serde_json::to_string(&msg)
            .expect("ClientMessage built from valid Request values always serializes");
        self.write_line(&line, trace_out)?;

        // Any anomaly consumed here (an id-less response, a response for someone else's id, an
        // undecodable line) desynchronizes the connection: the frame cannot be accounted for,
        // so the correlation state is no longer known.
        let resp = self.correlate(&id, trace_out, on_notification)?;
        Ok(match resp.outcome {
            Outcome::Result(r) => Ok(r),
            Outcome::Error(e) => Err(e),
        })
    }

    /// Writes `line` exactly as given (the `raw` command), then correlates on the `id`
    /// recovered from it — exactly as `request` does, using the id the user's own line carries
    /// rather than one this connection minted:
    ///   * an `id` is recoverable → read until the `Response` bearing it, passing every
    ///     `Notification` seen along the way to `on_notification` (so `raw` on a subscribed
    ///     session shows its events too);
    ///   * no `id` is recoverable → read EXACTLY ONE frame. The server emits exactly one
    ///     undirected error for a line it cannot attribute, so this is not a guess.
    ///
    /// The no-id branch is synchronized by construction (one line in, one frame out) and never
    /// sets the desync flag. In the id-present branch (and in `request`), the flag keys on the
    /// CONDITION, not the caller: any time the loop consumes a frame that is not our answer and
    /// cannot be accounted for (`Undirected`, `UnexpectedId`, `BadMessage` mid-read), the
    /// connection's framing is unknowable and the flag is set — when state is unknowable,
    /// refuse loudly. `raw` is still the tool for deliberately provoking a malformed exchange,
    /// but a malformed exchange now leaves the same evidence behind regardless of which method
    /// triggered it.
    pub fn send_raw(
        &mut self,
        line: &str,
        trace_out: &mut dyn Write,
        on_notification: &mut dyn FnMut(&Notification, &mut dyn Write),
    ) -> Result<ServerMessage, ClientError> {
        if self.desynchronized {
            return Err(ClientError::Desynchronized);
        }

        let recovered_id = recover_id(line);
        self.write_line(line, trace_out)?;
        match recovered_id {
            Some(id) => {
                let resp = self.correlate(&id, trace_out, on_notification)?;
                Ok(ServerMessage::Response(resp))
            }
            None => self.read_one(trace_out),
        }
    }

    /// Reads frames until the `Response` bearing `id` arrives, passing every `Notification`
    /// seen along the way to `on_notification`. Shared by `request` and `send_raw`'s
    /// id-present branch — both now treat every anomaly (an id-less response, a response
    /// bearing an id that is not `id`, an undecodable line) identically: the CONDITION sets
    /// `desynchronized`, not which method called in.
    ///
    /// A response bearing no id at all cannot be this call's answer (every id this method is
    /// given to look for was either minted by `request` or recovered from a line the caller
    /// wrote), so it is `Undirected` rather than silently dropped — dropping it and continuing
    /// to read is exactly the design error this signature replaces: against an idle server that
    /// blocks in `read_line` forever. Likewise a response bearing a *different* id is not our
    /// answer either: the consumed frame cannot be accounted for, so `UnexpectedId` also
    /// desynchronizes.
    fn correlate(
        &mut self,
        id: &RequestId,
        trace_out: &mut dyn Write,
        on_notification: &mut dyn FnMut(&Notification, &mut dyn Write),
    ) -> Result<JsonRpcResponse, ClientError> {
        loop {
            match self.read_one(trace_out) {
                Ok(ServerMessage::Notification(note)) => {
                    on_notification(&note.notification, trace_out);
                }
                Ok(ServerMessage::Response(resp)) => match resp.id.clone() {
                    Some(got) if got == *id => return Ok(resp),
                    Some(got) => {
                        self.desynchronized = true;
                        return Err(ClientError::UnexpectedId { got });
                    }
                    None => {
                        self.desynchronized = true;
                        let error = undirected_error(resp.outcome);
                        return Err(ClientError::Undirected { error });
                    }
                },
                Err(ClientError::BadMessage { line, source }) => {
                    self.desynchronized = true;
                    return Err(ClientError::BadMessage { line, source });
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Reads up to `n` notifications, blocking. Returns early on EOF. Backs the `wait`
    /// command (spec §2.1) — the only way to observe a subscription while idle, given that
    /// there is deliberately no reader thread.
    ///
    /// Checks `desynchronized` at entry, same as `request`/`send_raw`: a poisoned connection
    /// refuses immediately (writing nothing — this call never writes anyway) rather than
    /// reading a stale frame. `wait` is only ever called while idle (no outstanding `request`),
    /// so a `Response` seen here cannot be OUR answer either way — but that makes it an
    /// unaccounted-for frame, exactly the CONDITION that keys the desync flag (see
    /// `Connection::desynchronized`), not a reason to ignore it: it sets the flag and returns
    /// `UnexpectedId` (id-bearing) or `Undirected` (id-less, carrying the server's own
    /// `RpcError`), rather than silently dropping it the way an earlier draft did. An
    /// undecodable line (`BadMessage`) is the same CONDITION under a different shape and sets
    /// the same flag — Task 6 whole-branch review Fix 1: the catch-all `Err(e) => return
    /// Err(e)` below used to let `BadMessage` through without setting it, the one gap in an
    /// otherwise-uniform rule and a contradiction of this method's own doc.
    pub fn wait_notifications(
        &mut self,
        n: usize,
        trace_out: &mut dyn Write,
        on_notification: &mut dyn FnMut(&Notification, &mut dyn Write),
    ) -> Result<usize, ClientError> {
        if self.desynchronized {
            return Err(ClientError::Desynchronized);
        }

        let mut count = 0;
        while count < n {
            match self.read_one(trace_out) {
                Ok(ServerMessage::Notification(note)) => {
                    on_notification(&note.notification, trace_out);
                    count += 1;
                }
                Ok(ServerMessage::Response(resp)) => {
                    self.desynchronized = true;
                    return Err(match resp.id.clone() {
                        Some(got) => ClientError::UnexpectedId { got },
                        None => ClientError::Undirected {
                            error: undirected_error(resp.outcome),
                        },
                    });
                }
                Err(ClientError::Disconnected) => return Ok(count),
                Err(ClientError::BadMessage { line, source }) => {
                    self.desynchronized = true;
                    return Err(ClientError::BadMessage { line, source });
                }
                Err(e) => return Err(e),
            }
        }
        Ok(count)
    }

    /// Writes `line` verbatim plus a trailing `\n`, flushes, and echoes it to `trace_out` (as
    /// `>> line`) when tracing is on.
    fn write_line(&mut self, line: &str, trace_out: &mut dyn Write) -> Result<(), ClientError> {
        self.writer
            .write_all(line.as_bytes())
            .map_err(ClientError::Io)?;
        self.writer.write_all(b"\n").map_err(ClientError::Io)?;
        self.writer.flush().map_err(ClientError::Io)?;
        if self.trace {
            // Task 6 Fix 1: was the bare literal `">> {line}"` — a second, un-cross-checked
            // definition of the exact prefix `render::SENT` already names. `render::SENT` had
            // no caller anywhere in the crate (its `pub` visibility means `dead_code` can never
            // fire on it regardless), so the duplication was silent. Routed through the one
            // real constant instead.
            writeln!(trace_out, "{}{line}", render::SENT).map_err(ClientError::Io)?;
        }
        Ok(())
    }

    /// Reads one NDJSON line, skipping blank filler lines, echoes it to `trace_out` (as
    /// `<< line`) when tracing is on, and decodes it as a `ServerMessage`.
    ///
    /// Decodes strictly (never `from_utf8_lossy`, matching the transport's own documented rule
    /// — server spec §6.3): lossy decoding would silently substitute replacement characters and
    /// let a mangled line masquerade as valid text. A non-UTF-8 line is reported the same shape
    /// as any other undecodable line, `BadMessage`, using `serde_json::Error::io` to build a
    /// `serde_json::Error` without a real decode attempt (`cli` depends on `serde_json` but not
    /// `serde` itself — Global Constraint 6 — so the `serde::de::Error::custom` constructor
    /// other crates use isn't available here). `line` renders the raw bytes with
    /// `[u8]::escape_ascii` (readable, still strict — no lossy `String` conversion happens) with
    /// the trailing newline trimmed first, matching every other `BadMessage`'s `line`.
    fn read_one(&mut self, trace_out: &mut dyn Write) -> Result<ServerMessage, ClientError> {
        loop {
            let mut buf: Vec<u8> = Vec::new();
            let n = self
                .reader
                .read_until(b'\n', &mut buf)
                .map_err(ClientError::Io)?;
            if n == 0 {
                return Err(ClientError::Disconnected);
            }
            let text = match String::from_utf8(buf) {
                Ok(text) => text,
                Err(e) => {
                    let mut bytes = e.into_bytes();
                    while matches!(bytes.last(), Some(b'\n' | b'\r')) {
                        bytes.pop();
                    }
                    let io_err = std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "line is not valid UTF-8",
                    );
                    return Err(ClientError::BadMessage {
                        line: bytes.escape_ascii().to_string(),
                        source: serde_json::Error::io(io_err),
                    });
                }
            };
            let text = text.trim_end_matches(['\n', '\r']).to_string();
            if text.trim().is_empty() {
                // NDJSON filler, not a frame — keep reading.
                continue;
            }
            if self.trace {
                // Task 6 Fix 1: same duplication as `write_line`'s `>>`, mirrored here for
                // `render::RECV` — see that comment.
                writeln!(trace_out, "{}{text}", render::RECV).map_err(ClientError::Io)?;
            }
            return match serde_json::from_str::<ServerMessage>(&text) {
                Ok(msg) => Ok(msg),
                Err(source) => Err(ClientError::BadMessage { line: text, source }),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::Cursor;
    use std::rc::Rc;

    use hephaestus_protocol::{
        ApprovalId, Capabilities, Capability, ErrorData, JsonRpcResponse, RpcError,
    };

    use super::*;

    /// A `Write` sink shared by clone (`Rc<RefCell<Vec<u8>>>`), so a test can hand the sink to
    /// a `Connection` (which takes ownership of `W`) and still inspect what landed in it —
    /// same technique `crates/server/src/transport.rs`'s tests use for the same reason.
    #[derive(Clone, Default)]
    struct SharedBuf(Rc<RefCell<Vec<u8>>>);

    impl SharedBuf {
        fn contents(&self) -> Vec<u8> {
            self.0.borrow().clone()
        }

        fn text(&self) -> String {
            String::from_utf8(self.contents()).expect("test fixtures write only UTF-8")
        }
    }

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A request variant carrying no session-scoped, `hephaestus-events`-typed fields — `cli`
    /// depends on `protocol` alone (Global Constraint 6), so tests build fixture values only
    /// from types `protocol` itself defines.
    fn sample_request() -> Request {
        Request::ListSessions {
            limit: 10,
            cwd: None,
            hidden: hephaestus_protocol::HiddenFilter::Exclude,
        }
    }

    fn sample_response() -> Response {
        Response::Initialized {
            protocol_version: 0,
            server_version: "0.1.0-dev".to_string(),
            schema_version: 0,
            capabilities: Capabilities::v1_without_loop(),
            workspace: None,
            suggested_check: None,
            build_id: None,
        }
    }

    fn response_line(id: u64, outcome: Outcome) -> String {
        let msg = ServerMessage::Response(JsonRpcResponse {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(id)),
            outcome,
        });
        format!("{}\n", serde_json::to_string(&msg).unwrap())
    }

    /// A real id-less answer: exactly the shape the server sends when it cannot attribute a
    /// line to any request (a non-UTF-8 line, an unrecoverable parse error, a client
    /// notification dispatch refuses). This is the fixture `undirected_response_is_returned_not_skipped`
    /// drives — the pre-fix code `continue`d on it and blocked in `read_line` forever against a
    /// real pipe (verified separately; a `Cursor` fixture can't reproduce a true hang since it
    /// always reaches EOF).
    fn undirected_error_line(error: RpcError) -> String {
        let msg = ServerMessage::Response(JsonRpcResponse {
            jsonrpc: JsonRpcVersion,
            id: None,
            outcome: Outcome::Error(error),
        });
        format!("{}\n", serde_json::to_string(&msg).unwrap())
    }

    /// A hand-written `approval/request` notification line. Both `Notification` variants carry
    /// an `hephaestus-events` `SessionId`/`ToolCallId`, which `cli` cannot name directly (it
    /// does not depend on `hephaestus-events` — Global Constraint 6); writing the wire text by
    /// hand, mirroring `crates/server/src/transport.rs`'s own test style, sidesteps that without
    /// needing the type. Carries `name`/`args` since server-crate.md §6.4.5a's 2026-08-22
    /// amendment: without them the prompt no longer decodes at all.
    fn approval_notification_line(approval: u64) -> String {
        format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"approval/request\",\"params\":{{\"approval\":{approval},\"session\":\"s1\",\"request\":{{\"call\":\"t1\",\"name\":\"bash\",\"args\":{{\"command\":\"echo hi\"}},\"summary\":\"do a thing\",\"policy\":\"policy-x\"}}}}}}\n"
        )
    }

    #[test]
    fn request_writes_one_ndjson_line() {
        let reader = Cursor::new(Vec::new()); // EOF immediately; only the write is under test.
        let sink = SharedBuf::default();
        let mut conn = Connection::new(reader, sink.clone());
        let mut trace = Vec::new();

        let _ = conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });

        let text = sink.text();
        assert_eq!(
            text.matches('\n').count(),
            1,
            "expected exactly one line: {text:?}"
        );
        assert!(text.ends_with('\n'));
        let decoded: ClientMessage = serde_json::from_str(text.trim_end_matches('\n')).unwrap();
        assert_eq!(decoded.id, Some(RequestId::Number(1)));
        assert_eq!(decoded.request.method(), "session/list");
    }

    #[test]
    fn ids_increment() {
        let reader = Cursor::new(Vec::new());
        let sink = SharedBuf::default();
        let mut conn = Connection::new(reader, sink.clone());
        let mut trace = Vec::new();

        for _ in 0..3 {
            let _ = conn.request(sample_request(), &mut trace, &mut |_, _| {});
        }

        let text = sink.text();
        let ids: Vec<RequestId> = text
            .lines()
            .map(|line| {
                serde_json::from_str::<ClientMessage>(line)
                    .unwrap()
                    .id
                    .unwrap()
            })
            .collect();
        assert_eq!(
            ids,
            vec![
                RequestId::Number(1),
                RequestId::Number(2),
                RequestId::Number(3),
            ]
        );
    }

    #[test]
    fn response_is_correlated() {
        let body = response_line(1, Outcome::Result(sample_response()));
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let result = conn
            .request(sample_request(), &mut trace, &mut |_, _| {
                panic!("no notifications scripted")
            })
            .unwrap();

        assert_eq!(result, Ok(sample_response()));
    }

    #[test]
    fn notifications_precede_the_response() {
        let mut script = String::new();
        script.push_str(&approval_notification_line(1));
        script.push_str(&approval_notification_line(2));
        script.push_str(&response_line(1, Outcome::Result(sample_response())));
        let reader = Cursor::new(script.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let mut seen: Vec<u64> = Vec::new();
        let result = conn
            .request(sample_request(), &mut trace, &mut |note, _| match note {
                Notification::ApprovalRequest { approval, .. } => seen.push(approval.0),
                Notification::Event { .. } => panic!("unexpected event notification"),
                Notification::ApprovalResolved { .. } => {
                    panic!("unexpected resolved notification")
                }
                Notification::QuestionRequest { .. }
                | Notification::QuestionResolved { .. }
                | Notification::TurnProgress { .. } => {
                    panic!("unexpected question notification")
                }
            })
            .unwrap();

        // Both notifications ran, in order, BEFORE `request` returned the response.
        assert_eq!(seen, vec![1, 2]);
        assert_eq!(result, Ok(sample_response()));
    }

    #[test]
    fn error_response_is_returned_not_raised() {
        let error = RpcError::from_data(
            ErrorData::NotYetServed {
                capability: Capability::TurnExecution,
            },
            "this build has no agent loop yet",
        );
        assert_eq!(error.code, -32000);
        let body = response_line(1, Outcome::Error(error.clone()));
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let result = conn
            .request(sample_request(), &mut trace, &mut |_, _| {
                panic!("no notifications scripted")
            })
            .unwrap();

        assert_eq!(result, Err(error));
    }

    #[test]
    fn eof_before_response_is_disconnected() {
        let reader = Cursor::new(Vec::new());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let result = conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });

        assert!(matches!(result, Err(ClientError::Disconnected)));
    }

    #[test]
    fn undecodable_line_is_bad_message() {
        let reader = Cursor::new(b"{garbage}\n".to_vec());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let result = conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });

        match result {
            Err(ClientError::BadMessage { line, .. }) => assert_eq!(line, "{garbage}"),
            other => panic!("expected BadMessage, got {other:?}"),
        }
    }

    #[test]
    fn mismatched_id_is_unexpected() {
        // Condition-keyed amendment (6ec4e46): an `UnexpectedId` is a consumed frame that isn't
        // our answer and can't be accounted for, so — unlike before this round's fix — it now
        // also sets the desync flag, regardless of which method was reading.
        let error = RpcError::invalid_request("x");
        let body = response_line(7, Outcome::Error(error));
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let result = conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });

        match result {
            Err(ClientError::UnexpectedId { got }) => assert_eq!(got, RequestId::Number(7)),
            other => panic!("expected UnexpectedId, got {other:?}"),
        }
        assert!(conn.desynchronized());
    }

    #[test]
    fn trace_echoes_both_directions() {
        let body = response_line(1, Outcome::Result(sample_response()));
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        conn.set_trace(true);
        assert!(conn.trace());
        let mut trace = Vec::new();

        conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        })
        .unwrap()
        .unwrap();

        let trace_text = String::from_utf8(trace).unwrap();
        assert!(
            trace_text
                .lines()
                .any(|l| l.starts_with(">> ") && l.contains("\"method\":\"session/list\"")),
            "missing >> line in {trace_text:?}"
        );
        assert!(
            trace_text
                .lines()
                .any(|l| l.starts_with("<< ") && l.contains("\"initialized\"")),
            "missing << line in {trace_text:?}"
        );
    }

    #[test]
    fn tracing_off_produces_no_trace_output() {
        let body = response_line(1, Outcome::Result(sample_response()));
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        assert!(!conn.trace());
        let mut trace = Vec::new();

        conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        })
        .unwrap()
        .unwrap();

        assert!(trace.is_empty());
    }

    #[test]
    fn wait_notifications_returns_on_eof() {
        let mut script = String::new();
        script.push_str(&approval_notification_line(1));
        script.push_str(&approval_notification_line(2));
        let reader = Cursor::new(script.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let mut count = 0;
        let result = conn.wait_notifications(5, &mut trace, &mut |_, _| count += 1);

        assert_eq!(result.unwrap(), 2);
        assert_eq!(count, 2);
    }

    #[test]
    fn send_raw_writes_verbatim() {
        let reader = Cursor::new(Vec::new());
        let sink = SharedBuf::default();
        let mut conn = Connection::new(reader, sink.clone());
        let mut trace = Vec::new();

        let odd = "  {\"foo\" :   1,\"bar\":2}  ";
        let _ = conn.send_raw(odd, &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });

        assert_eq!(sink.text(), format!("{odd}\n"));
    }

    #[test]
    fn send_raw_returns_the_undecoded_message() {
        // No recoverable `id` in the raw line ("anything, ...` is not even JSON), so this
        // exercises send_raw's no-id branch: read exactly one frame.
        let body = response_line(99, Outcome::Result(sample_response()));
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let msg = conn
            .send_raw(
                "anything, unread by the server double",
                &mut trace,
                &mut |_, _| panic!("no notifications scripted"),
            )
            .unwrap();
        match msg {
            ServerMessage::Response(r) => assert_eq!(r.id, Some(RequestId::Number(99))),
            ServerMessage::Notification(_) => panic!("expected a response"),
        }
    }

    #[test]
    fn undirected_response_is_returned_not_skipped() {
        // The bug this guards: pre-fix, the `None` arm was `continue`, which against a real
        // (blocking) pipe reader hangs in `read_until` forever — verified separately, outside
        // this suite, by reverting to the pre-fix code and driving this exact fixture over a
        // real `std::io::pipe()` with a timeout: the call never returned within 800ms. A
        // `Cursor` can't reproduce the hang itself (it always reaches EOF), but it still proves
        // the fixed behavior: the call must RETURN `Undirected` rather than loop past this frame
        // hunting for one that will never come.
        let error = RpcError::parse_error("line is not valid UTF-8");
        let body = undirected_error_line(error.clone());
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let result = conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });

        match result {
            Err(ClientError::Undirected { error: got }) => assert_eq!(got, error),
            other => panic!("expected Undirected, got {other:?}"),
        }
        assert!(conn.desynchronized());
    }

    #[test]
    fn send_raw_correlates_a_multi_frame_answer() {
        // The desync regression this guards: an earlier `send_raw` did a single read, so a raw
        // line answered by [notification, notification, response] left the response buffered —
        // the next `request` picked it up and reported `UnexpectedId`, a permanent cascade.
        let mut script = String::new();
        script.push_str(&approval_notification_line(1));
        script.push_str(&approval_notification_line(2));
        script.push_str(&response_line(99, Outcome::Result(sample_response())));
        script.push_str(&response_line(1, Outcome::Result(sample_response())));
        let reader = Cursor::new(script.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let mut seen: Vec<u64> = Vec::new();
        let msg = conn
            .send_raw(
                r#"{"jsonrpc":"2.0","id":99,"method":"raw/probe"}"#,
                &mut trace,
                &mut |note, _| match note {
                    Notification::ApprovalRequest { approval, .. } => seen.push(approval.0),
                    Notification::Event { .. } => panic!("unexpected event notification"),
                    Notification::ApprovalResolved { .. } => {
                        panic!("unexpected resolved notification")
                    }
                    Notification::QuestionRequest { .. }
                    | Notification::QuestionResolved { .. }
                    | Notification::TurnProgress { .. } => {
                        panic!("unexpected question notification")
                    }
                },
            )
            .unwrap();

        assert_eq!(
            seen,
            vec![1, 2],
            "both notifications must reach the callback"
        );
        match msg {
            ServerMessage::Response(r) => assert_eq!(r.id, Some(RequestId::Number(99))),
            ServerMessage::Notification(_) => panic!("expected a response"),
        }
        assert!(!conn.desynchronized());

        // Nothing left buffered: a following normal request still correlates correctly.
        let result = conn
            .request(sample_request(), &mut trace, &mut |_, _| {
                panic!("no notifications scripted")
            })
            .unwrap();
        assert_eq!(result, Ok(sample_response()));
    }

    #[test]
    fn send_raw_without_an_id_reads_one_frame() {
        let error = RpcError::invalid_request("bad line");
        let body = undirected_error_line(error.clone());
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let msg = conn
            .send_raw("not even json", &mut trace, &mut |_, _| {
                panic!("no notifications scripted")
            })
            .unwrap();

        match msg {
            ServerMessage::Response(r) => {
                assert_eq!(r.id, None);
                assert_eq!(r.outcome, Outcome::Error(error));
            }
            ServerMessage::Notification(_) => panic!("expected a response"),
        }
        assert!(!conn.desynchronized());
    }

    #[test]
    fn send_raw_id_present_anomaly_desynchronizes() {
        // Condition-keyed amendment (6ec4e46) reverses the previous expectation: `send_raw`'s
        // id-present branch shares `correlate` with `request`, so an anomaly encountered there
        // (here: the answer to a raw line carrying `"id":99` turns out to be an id-less
        // response) now also sets the desync flag — it no longer matters that `raw` is the tool
        // for deliberately provoking a malformed exchange, only that the frame consumed cannot
        // be accounted for.
        let error = RpcError::invalid_request("undirected mid-raw-correlation");
        let body = undirected_error_line(error.clone());
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let result = conn.send_raw(
            r#"{"jsonrpc":"2.0","id":99,"method":"raw/probe"}"#,
            &mut trace,
            &mut |_, _| panic!("no notifications scripted"),
        );

        match result {
            Err(ClientError::Undirected { error: got }) => assert_eq!(got, error),
            other => panic!("expected Undirected, got {other:?}"),
        }
        assert!(conn.desynchronized());
    }

    #[test]
    fn desynchronized_connection_refuses() {
        let error = RpcError::parse_error("line is not valid UTF-8");
        let body = undirected_error_line(error);
        let reader = Cursor::new(body.into_bytes());
        let sink = SharedBuf::default();
        let mut conn = Connection::new(reader, sink.clone());
        let mut trace = Vec::new();

        let _ = conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });
        assert!(conn.desynchronized());
        let bytes_before = sink.contents().len();

        let result = conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });
        assert!(matches!(result, Err(ClientError::Desynchronized)));

        let result2 = conn.send_raw("anything", &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });
        assert!(matches!(result2, Err(ClientError::Desynchronized)));

        let result3 = conn.wait_notifications(1, &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });
        assert!(matches!(result3, Err(ClientError::Desynchronized)));

        assert_eq!(
            sink.contents().len(),
            bytes_before,
            "a desynchronized connection must write nothing"
        );
    }

    #[test]
    fn wait_refuses_when_desynchronized() {
        // Fix 1(a): `wait_notifications` sat outside the entry guard `request`/`send_raw` both
        // have — it now checks `desynchronized` first and refuses immediately, writing nothing.
        let error = RpcError::parse_error("line is not valid UTF-8");
        let body = undirected_error_line(error);
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let _ = conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });
        assert!(conn.desynchronized());

        let result = conn.wait_notifications(1, &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });

        assert!(matches!(result, Err(ClientError::Desynchronized)));
    }

    #[test]
    fn response_during_wait_desynchronizes() {
        // Fix 1(b): a `Response` encountered during `wait_notifications` is an unaccounted-for
        // frame — the old code silently ignored it (`Ok(ServerMessage::Response(_)) => {}`),
        // which violates the batch's own acceptance criterion. It must now set the flag and
        // return a typed error, same as any other unaccounted-for frame.
        let body = response_line(1, Outcome::Result(sample_response()));
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let result = conn.wait_notifications(1, &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });

        match result {
            Err(ClientError::UnexpectedId { got }) => assert_eq!(got, RequestId::Number(1)),
            other => panic!("expected UnexpectedId, got {other:?}"),
        }
        assert!(conn.desynchronized());
    }

    #[test]
    fn bad_message_during_wait_desynchronizes() {
        // Task 6 whole-branch review, Fix 1: `wait_notifications`'s catch-all `Err(e) =>
        // return Err(e)` let a `BadMessage` read while waiting pass through WITHOUT setting
        // `desynchronized` — contradicting `desynchronized()`'s own doc (which lists
        // `BadMessage` as one of the three conditions that sets it) and breaking symmetry with
        // `Response`-during-wait (`response_during_wait_desynchronizes`, just above), which
        // does set it. An undecodable line consumed while waiting is exactly as unaccounted-for
        // as a stray `Response`: the flag must key on the CONDITION, not on which branch of the
        // match read it.
        let reader = Cursor::new(b"{garbage}\n".to_vec());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let result = conn.wait_notifications(1, &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });

        match result {
            Err(ClientError::BadMessage { line, .. }) => assert_eq!(line, "{garbage}"),
            other => panic!("expected BadMessage, got {other:?}"),
        }
        assert!(conn.desynchronized());
    }

    #[test]
    fn bad_message_desynchronizes() {
        let reader = Cursor::new(b"{garbage}\n".to_vec());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let result = conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });

        match result {
            Err(ClientError::BadMessage { line, .. }) => assert_eq!(line, "{garbage}"),
            other => panic!("expected BadMessage, got {other:?}"),
        }
        assert!(conn.desynchronized());
    }

    #[test]
    fn non_utf8_line_is_bad_message_not_lossy() {
        // Strict decoding (Task 2 amendment): `from_utf8_lossy` must appear nowhere, so a
        // non-UTF-8 line is reported as `BadMessage` rather than silently mangled into
        // replacement characters and then failed on for an unrelated reason.
        let mut body = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"kind\":\"".to_vec();
        body.push(0xFF); // invalid UTF-8 byte
        body.extend_from_slice(b"\"}}\n");
        let reader = Cursor::new(body);
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let result = conn.request(sample_request(), &mut trace, &mut |_, _| {
            panic!("no notifications scripted")
        });

        match result {
            Err(ClientError::BadMessage { .. }) => {}
            other => panic!("expected BadMessage for a non-UTF-8 line, got {other:?}"),
        }
        assert!(conn.desynchronized());
    }

    // Guards the doc-comment claim `ApprovalId` "did not fabricate" — kept the helper honest by
    // constructing one from the real type rather than a bare integer everywhere.
    #[test]
    fn approval_notification_fixture_round_trips_the_approval_id() {
        let line = approval_notification_line(42);
        let msg: ServerMessage = serde_json::from_str(line.trim_end()).unwrap();
        match msg {
            ServerMessage::Notification(n) => match n.notification {
                Notification::ApprovalRequest { approval, .. } => {
                    assert_eq!(approval, ApprovalId(42))
                }
                _ => panic!("expected ApprovalRequest"),
            },
            _ => panic!("expected a notification"),
        }
    }
}
