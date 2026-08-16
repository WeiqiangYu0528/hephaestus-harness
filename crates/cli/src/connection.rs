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
//! `main` does not call into this module yet — that wiring is Task 6
//! (docs/plans/cli-crate-plan.md). Until then the public surface has no non-test caller, so
//! `dead_code` is silenced deliberately rather than by accident; the inline tests are this
//! task's proof that the surface works.
#![allow(dead_code)]

use std::io::{BufRead, Write};

use hephaestus_protocol::{
    ClientMessage, JsonRpcVersion, Notification, Outcome, Request, RequestId, Response, RpcError,
    ServerMessage,
};

/// The client end of one NDJSON connection. Generic over the streams so the same code serves
/// real pipes (`main`) and scripted fixtures (tests) — Global Constraint 10.
pub struct Connection<R: BufRead, W: Write> {
    reader: R,
    writer: W,
    next_id: u64,
    trace: bool,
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
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ClientError::Io(e) => Some(e),
            ClientError::BadMessage { source, .. } => Some(source),
            ClientError::Disconnected | ClientError::UnexpectedId { .. } => None,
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
        }
    }

    /// Echo every frame in both directions to the trace sink (`wire on`).
    pub fn set_trace(&mut self, on: bool) {
        self.trace = on;
    }

    /// Whether tracing is currently on.
    pub fn trace(&self) -> bool {
        self.trace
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

        loop {
            match self.read_one(trace_out)? {
                ServerMessage::Notification(note) => {
                    on_notification(&note.notification, trace_out);
                }
                ServerMessage::Response(resp) => match resp.id {
                    Some(got) if got == id => {
                        return Ok(match resp.outcome {
                            Outcome::Result(r) => Ok(r),
                            Outcome::Error(e) => Err(e),
                        });
                    }
                    Some(got) => return Err(ClientError::UnexpectedId { got }),
                    // A response with no id at all cannot be the answer to this request (every
                    // request this connection sends carries one), and `UnexpectedId::got` has
                    // nowhere to put "no id" without fabricating one. Not a notification and not
                    // our answer: it is dropped, and correlation keeps waiting.
                    None => continue,
                },
            }
        }
    }

    /// Writes a line exactly as given (the `raw` command). Reads one message and returns it
    /// undecoded-as-a-pair, since a hand-written line may carry any id or none.
    pub fn send_raw(
        &mut self,
        line: &str,
        trace_out: &mut dyn Write,
    ) -> Result<ServerMessage, ClientError> {
        self.write_line(line, trace_out)?;
        self.read_one(trace_out)
    }

    /// Reads up to `n` notifications, blocking. Returns early on EOF. Backs the `wait`
    /// command (spec §2.1) — the only way to observe a subscription while idle, given that
    /// there is deliberately no reader thread.
    pub fn wait_notifications(
        &mut self,
        n: usize,
        trace_out: &mut dyn Write,
        on_notification: &mut dyn FnMut(&Notification, &mut dyn Write),
    ) -> Result<usize, ClientError> {
        let mut count = 0;
        while count < n {
            match self.read_one(trace_out) {
                Ok(ServerMessage::Notification(note)) => {
                    on_notification(&note.notification, trace_out);
                    count += 1;
                }
                // `wait` is only ever called while idle (no outstanding `request`), so a
                // `Response` here answers nothing of ours. Ignored rather than raised: there is
                // no outstanding id to have been unexpected, so `UnexpectedId` would misreport
                // the cause.
                Ok(ServerMessage::Response(_)) => {}
                Err(ClientError::Disconnected) => return Ok(count),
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
            writeln!(trace_out, ">> {line}").map_err(ClientError::Io)?;
        }
        Ok(())
    }

    /// Reads one NDJSON line, skipping blank filler lines, echoes it to `trace_out` (as
    /// `<< line`) when tracing is on, and decodes it as a `ServerMessage`.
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
            let text = String::from_utf8_lossy(&buf)
                .trim_end_matches(['\n', '\r'])
                .to_string();
            if text.trim().is_empty() {
                // NDJSON filler, not a frame — keep reading.
                continue;
            }
            if self.trace {
                writeln!(trace_out, "<< {text}").map_err(ClientError::Io)?;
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
        }
    }

    fn sample_response() -> Response {
        Response::Initialized {
            protocol_version: 0,
            server_version: "0.1.0-dev".to_string(),
            schema_version: 0,
            capabilities: Capabilities::v1_without_loop(),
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

    /// A hand-written `approval/request` notification line. Both `Notification` variants carry
    /// an `hephaestus-events` `SessionId`/`ToolCallId`, which `cli` cannot name directly (it
    /// does not depend on `hephaestus-events` — Global Constraint 6); writing the wire text by
    /// hand, mirroring `crates/server/src/transport.rs`'s own test style, sidesteps that without
    /// needing the type.
    fn approval_notification_line(approval: u64) -> String {
        format!(
            "{{\"jsonrpc\":\"2.0\",\"method\":\"approval/request\",\"params\":{{\"approval\":{approval},\"session\":\"s1\",\"request\":{{\"call\":\"t1\",\"summary\":\"do a thing\",\"policy\":\"policy-x\"}}}}}}\n"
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
        let _ = conn.send_raw(odd, &mut trace);

        assert_eq!(sink.text(), format!("{odd}\n"));
    }

    #[test]
    fn send_raw_returns_the_undecoded_message() {
        let body = response_line(99, Outcome::Result(sample_response()));
        let reader = Cursor::new(body.into_bytes());
        let mut conn = Connection::new(reader, Vec::new());
        let mut trace = Vec::new();

        let msg = conn
            .send_raw("anything, unread by the server double", &mut trace)
            .unwrap();
        match msg {
            ServerMessage::Response(r) => assert_eq!(r.id, Some(RequestId::Number(99))),
            ServerMessage::Notification(_) => panic!("expected a response"),
        }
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
