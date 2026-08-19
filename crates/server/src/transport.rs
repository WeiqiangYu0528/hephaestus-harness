//! NDJSON transport: bytes in, bytes out (docs/design/server-crate.md §6, Task 7).
//!
//! Everything interesting already happened in `dispatch::Server::handle` — this module reads
//! LF-delimited JSON-RPC lines, feeds them to `handle`, and writes the results back
//! LF-delimited. It contains no `SessionStore`, no `EventLog`, and no matching on `Request`'s
//! variants or on serde's `Display` text: it may only construct the four envelope-level errors
//! (`-32700`/`-32600`/`-32601`/`-32602`) that arise from a line failing to parse before it ever
//! becomes a `ClientMessage`, classifying structurally via `Request::is_known_method` (spec
//! §6.3).

use std::io::{BufRead, Write};

use hephaestus_protocol::{
    ClientMessage, JsonRpcResponse, JsonRpcVersion, Outcome, Request, RequestId, RpcError,
    ServerMessage,
};

use crate::dispatch::Server;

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
/// writes every resulting frame to `output`. Returns `Ok(())` when `input` reaches EOF — one
/// client per call (spec §6.1, Q1); there is no reconnect or multiplexing here.
///
/// A line that fails to parse becomes an error frame written to `output` (see [`read_message`])
/// instead of a fatal error: one bad line must not kill the session. Only an IO failure ends
/// the loop early.
///
/// **Precondition this single-threaded loop introduces, deviating from server-crate.md §6.1's
/// reader/writer-thread architecture:** server-crate.md §6.1 puts a reader thread and a writer
/// thread on either side of the dispatch thread specifically so a subscription push cannot
/// deadlock behind a half-read request. Collapsing all three into one `read -> handle -> write`
/// loop is sound only while both of the following hold:
///
/// 1. `handle` is non-blocking — it returns after doing in-memory work, never waiting on
///    another message to arrive. If a future `core` integration lands a blocking turn loop
///    inside `handle` (running a whole agent turn synchronously), `turn/interrupt` sent by the
///    client cannot be read — let alone dispatched — until that turn finishes, because this
///    loop is still blocked inside the very `handle` call the interrupt is meant to preempt.
/// 2. Every notification this process emits originates from a client request. A client that
///    pipelines many requests before reading any responses can deadlock: once this loop's
///    writes and the client's writes both fill their OS pipe buffers, this loop is blocked
///    writing a response the client isn't reading, and the client is blocked writing a request
///    this loop isn't reading — neither side can make progress.
///
/// The moment either precondition breaks, the fix is the reader/writer-thread split
/// server-crate.md §6.1 already specifies, not a workaround bolted onto this loop.
pub fn serve<R: BufRead, W: Write>(
    server: &mut Server,
    mut input: R,
    mut output: W,
) -> Result<(), ServeError> {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        // `read_until` rather than `read_line`: `read_line` requires the bytes to be valid
        // UTF-8 and returns `Err(InvalidData)` otherwise, which would propagate through this
        // function's `?` and kill the whole session over one mangled line — the exact "one bad
        // line must not kill the session" invariant this module documents. Reading raw bytes
        // and validating them ourselves (strictly, spec §6.3 — never `from_utf8_lossy`, which
        // would silently substitute replacement characters and let a mangled line masquerade
        // as valid text) keeps the stream recoverable: a non-UTF-8 line answers a normal
        // `-32700` right here and the next line still reads fine.
        let bytes_read = input.read_until(b'\n', &mut buf).map_err(ServeError::Io)?;
        if bytes_read == 0 {
            return Ok(());
        }
        let text = match std::str::from_utf8(&buf) {
            Ok(text) => text,
            Err(_) => {
                let frame = ServerMessage::Response(JsonRpcResponse {
                    jsonrpc: JsonRpcVersion,
                    id: None,
                    outcome: Outcome::Error(RpcError::parse_error("line is not valid UTF-8")),
                });
                write_message(&mut output, &frame).map_err(ServeError::Io)?;
                continue;
            }
        };
        let text = text.trim_end_matches(['\n', '\r']);
        if text.trim().is_empty() {
            // NDJSON convention: a blank line carries no frame and is not a protocol error —
            // skip it silently rather than answering a spurious `-32700`.
            continue;
        }

        let (id, parsed) = parse_line(text);
        match parsed {
            Ok(msg) => {
                for frame in server.handle(msg) {
                    write_message(&mut output, &frame).map_err(ServeError::Io)?;
                }
            }
            Err(err) => {
                let frame = ServerMessage::Response(JsonRpcResponse {
                    jsonrpc: JsonRpcVersion,
                    id,
                    outcome: Outcome::Error(err),
                });
                write_message(&mut output, &frame).map_err(ServeError::Io)?;
            }
        }
    }
}

/// Serves one client over the process's own stdin/stdout.
///
/// **Coupling this function documents, not `log/export`:** `log/export` (spec §10 Q7) writes to
/// a client-supplied filesystem path. That is only safe because THIS function is what puts a
/// `Server` on the wire in practice — a local pipe to a process the operator already started
/// (design.md 1.3, author-only), so "write wherever the client points" costs nothing a local
/// shell doesn't already grant the same user. If a future transport listens on anything other
/// than a unix socket with filesystem permissions (e.g. a network socket), `log/export` must
/// become a streamed response before that transport ships — the writable path stops being a
/// transport precondition and becomes a real vulnerability. This is a precondition of *this*
/// function, not a property of `log/export` itself.
pub fn serve_stdio(server: &mut Server) -> Result<(), ServeError> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve(server, stdin.lock(), stdout.lock())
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
    use std::cell::{Cell, RefCell};
    use std::io::Cursor;
    use std::path::Path;
    use std::rc::Rc;

    use hephaestus_events::{
        ContentBlock, Event, EventBody, Seq, SessionId, StepId, SurfaceEvent, Timestamp,
        UserMessage, UserOrigin,
    };
    use hephaestus_protocol::{
        JsonRpcNotification, Notification, PROTOCOL_VERSION, Request, Response,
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

    /// A `Write` that appends into a `Rc<RefCell<Vec<u8>>>` shared with the test, so the test
    /// can inspect what has actually landed in the sink mid-loop rather than only after `serve`
    /// returns. Also counts `flush()` calls via a shared `Cell`: `write()` alone already makes
    /// the bytes visible in `output` (it is a plain `Vec`, not a buffered OS pipe), so a test
    /// that only checks `output` would stay green even if `write_message`'s `flush()` call were
    /// deleted. The counter makes the flush itself, not just its incidental side effect,
    /// observable.
    struct SharedWriter(Rc<RefCell<Vec<u8>>>, Rc<Cell<usize>>);

    impl Write for SharedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.1.set(self.1.get() + 1);
            Ok(())
        }
    }

    /// A `BufRead` test double that serves one line per `fill_buf`/`consume` round trip (never
    /// batching multiple lines into one `fill_buf`, unlike `BufReader` over a real `Read`), so
    /// the test can assert what has already reached `output` in between two lines being
    /// consumed by `serve`'s loop.
    struct LineFeed {
        lines: Vec<Vec<u8>>,
        pos: usize,
        offset: usize,
        output: Rc<RefCell<Vec<u8>>>,
        flush_count: Rc<Cell<usize>>,
        checked_after_first: Rc<Cell<bool>>,
    }

    impl std::io::Read for LineFeed {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            unreachable!("read_line only calls fill_buf/consume on a manual BufRead impl")
        }
    }

    impl BufRead for LineFeed {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            if self.pos == 1 && !self.checked_after_first.get() {
                assert!(
                    !self.output.borrow().is_empty(),
                    "message 1 must already be flushed to the sink before line 2 is read"
                );
                assert!(
                    self.flush_count.get() >= 1,
                    "write_message's flush() must have run before line 2 is read"
                );
                self.checked_after_first.set(true);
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

    /// Test 6 (brief): a message is fully written (and flushed) before the next line is even
    /// read — not batched until `serve` as a whole returns.
    #[test]
    fn output_is_flushed_per_message() {
        let mut server = test_server();
        let shared_output = Rc::new(RefCell::new(Vec::new()));
        let flush_count = Rc::new(Cell::new(0));
        let checked = Rc::new(Cell::new(false));

        let reader = LineFeed {
            lines: vec![
                initialize_line(1).into_bytes(),
                create_session_line(2).into_bytes(),
            ],
            pos: 0,
            offset: 0,
            output: Rc::clone(&shared_output),
            flush_count: Rc::clone(&flush_count),
            checked_after_first: Rc::clone(&checked),
        };
        let writer = SharedWriter(Rc::clone(&shared_output), Rc::clone(&flush_count));

        serve(&mut server, reader, writer).unwrap();

        assert!(
            checked.get(),
            "the mid-loop assertion in LineFeed::fill_buf never ran"
        );
        assert_eq!(parse_output(&shared_output.borrow()).len(), 2);
        assert_eq!(
            flush_count.get(),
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
}
