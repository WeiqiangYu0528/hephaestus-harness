//! The HTTP transport — one blocking `ureq` POST per JSON-RPC request, and the SSE refusal
//! (mcp-plan.md Task 6, docs/design/mcp.md §3.3).
//!
//! `Accept: application/json` only. `text/event-stream` is **deliberately not** in `Accept`: a
//! server that can answer either way answers the way this build can read (mcp.md §3.3), and one
//! that answers SSE regardless is reported as [`McpStatus::UnsupportedTransport`] — §3.4's
//! tripwire — rather than silently accepted or retried. This is the ONE reason `Accept` omits
//! it, stated here because the omission looks like an oversight to a future reader who has not
//! read §3.4.
//!
//! # The classification table (mcp.md §3.3), exhaustive
//!
//! | Response | [`McpStatus`] |
//! |---|---|
//! | non-2xx | [`McpStatus::ProtocolError`], carrying the status and a bounded body excerpt |
//! | `Content-Type: text/event-stream` | [`McpStatus::UnsupportedTransport`] |
//! | any other content type | [`McpStatus::ProtocolError`], naming the type received |
//! | connect/read failure | [`McpStatus::Unreachable`] |
//!
//! [`HttpConnection::post_raw`] is where all four rows live — every other method in this module
//! builds on top of "the table has already said this is a JSON-RPC response."
//!
//! Configured headers ride every request (mcp.md §4.4); their **values** never reach a `detail`
//! string on any path in this module (Global Constraint 19) — grep `crates/mcp/src` for
//! `event-stream` and it appears only in this doc comment and in [`HttpConnection::post_raw`]'s
//! own classification arm, nowhere else.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use crate::constants::{HTTP_CALL_TIMEOUT, MAX_BODY_EXCERPT_BYTES};
use crate::jsonrpc;
use hephaestus_events::McpStatus;

/// One live HTTP connection to a configured MCP server: an endpoint, its configured headers, and
/// the monotonic id counter a `handshake`/`call` round trip needs. Unlike [`crate::stdio`]'s
/// child process, there is no persistent socket here to hold open — `ureq::Agent` pools its own
/// connections internally — so this struct is mostly a place to keep `url`/`headers`/`next_id`
/// together across calls, matching [`crate::stdio::StdioConnection`]'s shape so a future `Pool`
/// (mcp-plan.md Task 7) can treat both transports uniformly.
pub struct HttpConnection {
    url: String,
    headers: BTreeMap<String, String>,
    agent: ureq::Agent,
    next_id: u64,
}

impl HttpConnection {
    /// Builds a connection to `url`, sending `headers` on every request. Does not itself
    /// connect — the first byte goes out on the first `handshake`/`call`.
    #[must_use]
    pub fn new(url: &str, headers: &BTreeMap<String, String>) -> Self {
        Self {
            url: url.to_string(),
            headers: headers.clone(),
            agent: Self::build_agent(HTTP_CALL_TIMEOUT),
            next_id: 1,
        }
    }

    /// Builds a fresh `ureq::Agent` bounded by `timeout` on both connect and (headers-only,
    /// `ureq` 3) response receipt — the two knobs [`HttpConnection::new`] itself sets, factored
    /// out so [`call_with_timeout`](Self::call_with_timeout) can build a one-off agent for a
    /// caller-supplied budget without disturbing the persistent one every other round trip uses.
    /// `ureq::Agent` bakes its timeouts in at construction (there is no per-request override in
    /// this crate's pinned `ureq` 3), and building one is cheap (no connection is opened until
    /// the first request) — the cost of a fresh agent per non-default-timeout call is a config
    /// struct, not a socket.
    fn build_agent(timeout: Duration) -> ureq::Agent {
        let config = ureq::Agent::config_builder()
            // Non-2xx must still reach this module's own classification arm with its body
            // intact, exactly as `crates/providers/src/transport.rs::UreqTransport::new`
            // requires for the identical reason: `ureq` 3 otherwise discards the error body.
            .http_status_as_error(false)
            .timeout_connect(Some(timeout))
            .timeout_recv_response(Some(timeout))
            .build();
        ureq::Agent::new_with_config(config)
    }

    fn mint_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// `initialize` + `notifications/initialized` + `tools/list`.
    pub fn handshake(
        &mut self,
    ) -> Result<(jsonrpc::InitializeResult, Vec<jsonrpc::WireTool>), McpStatus> {
        let id = self.mint_id();
        let agent = self.agent.clone();
        let result = self.post(&agent, &jsonrpc::initialize_request(id))?;
        let initialize: jsonrpc::InitializeResult =
            serde_json::from_value(result).map_err(|err| McpStatus::ProtocolError {
                detail: format!("initialize result did not match the expected shape: {err}"),
            })?;

        // Fire-and-forget, same as the stdio transport: no id, so nothing here awaits or
        // correlates a response to it. Its own POST failure is not fatal to the handshake.
        let _ = self.post_raw(&agent, &jsonrpc::initialized_notification());

        let list_id = self.mint_id();
        let list_result = self.post(&agent, &jsonrpc::tools_list_request(list_id))?;
        let tools_list: jsonrpc::ToolsListResult =
            serde_json::from_value(list_result).map_err(|err| McpStatus::ProtocolError {
                detail: format!("tools/list result did not match the expected shape: {err}"),
            })?;

        Ok((initialize, tools_list.tools))
    }

    /// `tools/list` alone, against an already-`handshake`d connection (mirrors
    /// `stdio::StdioConnection::list_tools`'s own doc comment: not a re-run of `initialize`).
    /// `pool.rs`'s `Pool::roster` (mcp-plan.md Task 7) calls this on every roster observation of
    /// an already-connected server, so a schema mutated after the first handshake is actually
    /// re-observed rather than served a cached first answer forever (mcp.md §6.3's re-ask
    /// evidence).
    pub fn list_tools(&mut self) -> Result<Vec<jsonrpc::WireTool>, McpStatus> {
        let id = self.mint_id();
        let agent = self.agent.clone();
        let result = self.post(&agent, &jsonrpc::tools_list_request(id))?;
        let tools_list: jsonrpc::ToolsListResult =
            serde_json::from_value(result).map_err(|err| McpStatus::ProtocolError {
                detail: format!("tools/list result did not match the expected shape: {err}"),
            })?;
        Ok(tools_list.tools)
    }

    /// One `tools/call` round trip, bounded by [`HTTP_CALL_TIMEOUT`].
    pub fn call(
        &mut self,
        name: &str,
        arguments: Value,
    ) -> Result<jsonrpc::CallToolResult, McpStatus> {
        self.call_with_timeout(name, arguments, HTTP_CALL_TIMEOUT)
    }

    /// [`call`](Self::call), with a caller-supplied budget instead of the crate default —
    /// `pool.rs`'s `Pool::call(server, tool, args, timeout)` (mcp-plan.md Task 7) is the one
    /// caller that ever passes something other than [`HTTP_CALL_TIMEOUT`]. Builds a one-off
    /// [`build_agent`](Self::build_agent) for `timeout` rather than reusing the persistent one —
    /// see that function's own doc comment for why that is cheap.
    pub fn call_with_timeout(
        &mut self,
        name: &str,
        arguments: Value,
        timeout: Duration,
    ) -> Result<jsonrpc::CallToolResult, McpStatus> {
        let id = self.mint_id();
        let request = jsonrpc::tools_call_request(id, name, arguments);
        let agent = Self::build_agent(timeout);
        let result = self.post(&agent, &request)?;
        serde_json::from_value(result).map_err(|err| McpStatus::ProtocolError {
            detail: format!("tools/call result did not match the expected shape: {err}"),
        })
    }

    /// Sends `request` over `agent`, and — once [`post_raw`](Self::post_raw)'s classification
    /// table has already said "this is a JSON-RPC response" — correlates it to `request`'s own
    /// id via [`jsonrpc::classify`], exactly as the stdio transport does with each line it reads.
    fn post(&self, agent: &ureq::Agent, request: &Value) -> Result<Value, McpStatus> {
        let expected_id = request
            .get("id")
            .and_then(Value::as_u64)
            .expect("post is only called with an id-bearing request");
        let raw = self.post_raw(agent, request)?;
        match jsonrpc::classify(&raw) {
            jsonrpc::Inbound::Response { id, outcome } if id == expected_id => {
                outcome.map_err(|err| McpStatus::ProtocolError {
                    detail: format!(
                        "server returned JSON-RPC error {}: {}",
                        err.code, err.message
                    ),
                })
            }
            _ => Err(McpStatus::ProtocolError {
                detail: format!(
                    "response body did not correlate to request id {expected_id}: {}",
                    bounded(&raw)
                ),
            }),
        }
    }

    /// One blocking POST over `agent`, and mcp.md §3.3's classification table in full — the only
    /// place in this module (and, per this file's own doc comment, in this crate) that decides
    /// what an HTTP-level response means. Returns the response body as one line of text on
    /// success. Takes `agent` as a parameter rather than always reading `self.agent` so
    /// [`call_with_timeout`](Self::call_with_timeout) can route a one-off, differently-timed
    /// agent through the identical classification logic.
    fn post_raw(&self, agent: &ureq::Agent, request: &Value) -> Result<String, McpStatus> {
        let body = serde_json::to_vec(request).expect("a JSON-RPC message must serialize");

        let mut req = agent
            .post(&self.url)
            .header("Content-Type", "application/json")
            // Deliberately NOT "text/event-stream" — see this module's own top-level doc
            // comment for why the absence is a ruling, not an oversight.
            .header("Accept", "application/json");
        for (name, value) in &self.headers {
            // `value` is read exactly once, right here, to attach it as a header. Nothing below
            // this line touches it again — it never reaches a `detail` string on any path
            // (Constraint 19).
            req = req.header(name.as_str(), value.as_str());
        }

        let response = match req.send(&body) {
            Ok(resp) => resp,
            Err(err) => {
                return Err(McpStatus::Unreachable {
                    detail: bounded(&err.to_string()),
                });
            }
        };

        let status = response.status().as_u16();
        let (parts, mut ureq_body) = response.into_parts();
        let content_type = parts
            .headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();

        // Row 1: non-2xx -> ProtocolError, carrying the status and a bounded body excerpt.
        if !(200..300).contains(&status) {
            let text = ureq_body.read_to_string().unwrap_or_default();
            return Err(McpStatus::ProtocolError {
                detail: format!("HTTP {status}: {}", bounded(&text)),
            });
        }

        // Row 2: a 2xx that says it is SSE -> UnsupportedTransport (mcp.md §3.4's tripwire).
        // The trigger that would eventually buy a real SSE client: "the second distinct
        // configured server that reports this status" (§3.4) — this is where that status gets
        // constructed, the whole reason it is worth naming here.
        if content_type.starts_with("text/event-stream") {
            return Err(McpStatus::UnsupportedTransport {
                detail: format!("server answered with Content-Type: {content_type}"),
            });
        }

        // Row 3: a 2xx with any other content type that is not JSON -> ProtocolError, naming it.
        if !content_type_is_json(&content_type) {
            return Err(McpStatus::ProtocolError {
                detail: format!("unexpected Content-Type: {content_type}"),
            });
        }

        // Row 4 (the remaining half): a read failure once headers already arrived is still a
        // connect/read failure in mcp.md §3.3's sense -> Unreachable, not ProtocolError (there
        // is no body to classify as protocol-shaped-but-wrong; there is no body at all).
        ureq_body
            .read_to_string()
            .map_err(|err| McpStatus::Unreachable {
                detail: bounded(&err.to_string()),
            })
    }
}

fn content_type_is_json(content_type: &str) -> bool {
    let base = content_type.split(';').next().unwrap_or("").trim();
    base.eq_ignore_ascii_case("application/json")
}

/// Bounds a diagnostic string to [`MAX_BODY_EXCERPT_BYTES`], cutting only at a UTF-8 character
/// boundary — the same "bound a diagnostic without splitting a multi-byte sequence" reasoning
/// `vcs::status::bounded_detail` and `stdio::bounded` both already carry.
fn bounded(s: &str) -> String {
    if s.len() <= MAX_BODY_EXCERPT_BYTES {
        return s.to_string();
    }
    let mut end = MAX_BODY_EXCERPT_BYTES;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    // ---- a minimal loopback HTTP fixture, std::net::TcpListener only (no new dependency) --
    // the same shape crates/providers/src/transport.rs's own tests already use for the
    // identical need, copied here rather than shared (no shared test-fixture crate exists, and
    // `EXTERNAL["mcp"]` admits none to build one with).

    /// Reads and discards an HTTP/1.1 request off `stream`: the header block, then exactly
    /// `Content-Length` more bytes if the request carried a body. The fixture never inspects the
    /// request itself — every test's assertions are about the client's read of the *response*,
    /// with one exception ([`bearer_secret_never_leaks_across_every_failure_path`]) that reads
    /// the request back specifically to confirm the header was sent at all.
    fn drain_request(stream: &mut TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 512];
        loop {
            let n = stream.read(&mut chunk).expect("read request");
            assert!(n > 0, "connection closed before request completed");
            buf.extend_from_slice(&chunk[..n]);
            let Some(header_end) = find(&buf, b"\r\n\r\n") else {
                continue;
            };
            let header_text = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let content_length: usize = header_text
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let already_read = buf.len() - (header_end + 4);
            let remaining = content_length.saturating_sub(already_read);
            if remaining > 0 {
                let mut discard = vec![0_u8; remaining];
                stream.read_exact(&mut discard).expect("read request body");
            }
            return header_text;
        }
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    /// Spawns a one-shot loopback server that writes `response` verbatim to the first connection
    /// it accepts, after draining the request. Returns the connection's own `url` and the join
    /// handle (for tests that want to inspect the drained request text).
    fn one_shot_server(response: &'static [u8]) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let request_text = drain_request(&mut stream);
            stream.write_all(response).unwrap();
            stream.flush().unwrap();
            request_text
        });
        (format!("http://{addr}/"), handle)
    }

    fn json_response(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{}",
            body.len(),
            body
        )
    }

    // ---- a 200 JSON response decodes ----

    #[test]
    fn loopback_200_json_decodes() {
        let body = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","serverInfo":{"name":"fixture","version":"0.0.1"}}}"#;
        let response = json_response(body);
        let (url, handle) = one_shot_server(Box::leak(response.into_bytes().into_boxed_slice()));

        let conn = HttpConnection::new(&url, &BTreeMap::new());
        let result = conn.post(&conn.agent.clone(), &jsonrpc::initialize_request(1));
        assert!(result.is_ok(), "{result:?}");

        handle.join().expect("server thread");
    }

    // ---- a 401 yields ProtocolError carrying the status ----

    #[test]
    fn loopback_401_yields_protocol_error_with_status() {
        let response = b"HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: 16\r\n\r\n{\"error\":\"nope\"}".to_vec();
        let (url, handle) = one_shot_server(Box::leak(response.into_boxed_slice()));

        let conn = HttpConnection::new(&url, &BTreeMap::new());
        let result = conn.post(&conn.agent.clone(), &jsonrpc::initialize_request(1));
        match result {
            Err(McpStatus::ProtocolError { detail }) => {
                assert!(detail.contains("401"), "{detail}");
            }
            other => panic!("expected ProtocolError, got {other:?}"),
        }

        handle.join().expect("server thread");
    }

    // ---- a 200 text/event-stream yields UnsupportedTransport ----

    #[test]
    fn loopback_200_event_stream_yields_unsupported_transport() {
        let response =
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: 0\r\n\r\n"
                .to_vec();
        let (url, handle) = one_shot_server(Box::leak(response.into_boxed_slice()));

        let conn = HttpConnection::new(&url, &BTreeMap::new());
        let result = conn.post(&conn.agent.clone(), &jsonrpc::initialize_request(1));
        match result {
            Err(McpStatus::UnsupportedTransport { detail }) => {
                assert!(detail.contains("event-stream"), "{detail}");
            }
            other => panic!("expected UnsupportedTransport, got {other:?}"),
        }

        handle.join().expect("server thread");
    }

    // ---- a 200 text/html yields ProtocolError naming the type ----

    #[test]
    fn loopback_200_html_yields_protocol_error_naming_the_type() {
        let response = b"HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: 13\r\n\r\n<html></html>".to_vec();
        let (url, handle) = one_shot_server(Box::leak(response.into_boxed_slice()));

        let conn = HttpConnection::new(&url, &BTreeMap::new());
        let result = conn.post(&conn.agent.clone(), &jsonrpc::initialize_request(1));
        match result {
            Err(McpStatus::ProtocolError { detail }) => {
                assert!(detail.contains("text/html"), "{detail}");
            }
            other => panic!("expected ProtocolError, got {other:?}"),
        }

        handle.join().expect("server thread");
    }

    // ---- a refused connection yields Unreachable ----

    #[test]
    fn refused_connection_yields_unreachable() {
        // Bind to get a free port, then drop the listener immediately so nothing is listening
        // there -- a reliable "connection refused" on loopback.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        drop(listener);

        let conn = HttpConnection::new(&format!("http://{addr}/"), &BTreeMap::new());
        let result = conn.post(&conn.agent.clone(), &jsonrpc::initialize_request(1));
        match result {
            Err(McpStatus::Unreachable { .. }) => {}
            other => panic!("expected Unreachable, got {other:?}"),
        }
    }

    // ---- a configured Authorization: Bearer secret is sent, and never leaks into a detail on
    // ANY failure path ----

    #[test]
    fn bearer_secret_is_sent_and_never_leaks() {
        const SECRET: &str = "correct-horse-battery-staple";

        // One server per failure shape below, each asserting the same two things: the header
        // really was sent (proving this is not a vacuous "never checked" pass), and the secret
        // string never appears anywhere in the returned `McpStatus`'s Debug rendering.
        type Assertion = fn(Result<Value, McpStatus>);
        let cases: Vec<(&'static [u8], Assertion)> = vec![
            (
                b"HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: 2\r\n\r\n{}",
                (|r: Result<Value, McpStatus>| {
                    assert!(matches!(r, Err(McpStatus::ProtocolError { .. })));
                }) as fn(Result<Value, McpStatus>),
            ),
            (
                b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: 0\r\n\r\n",
                (|r: Result<Value, McpStatus>| {
                    assert!(matches!(r, Err(McpStatus::UnsupportedTransport { .. })));
                }) as fn(Result<Value, McpStatus>),
            ),
            (
                b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 4\r\n\r\nnope",
                (|r: Result<Value, McpStatus>| {
                    assert!(matches!(r, Err(McpStatus::ProtocolError { .. })));
                }) as fn(Result<Value, McpStatus>),
            ),
        ];

        for (response, assert_shape) in cases {
            let (url, handle) = one_shot_server(response);
            let mut headers = BTreeMap::new();
            headers.insert("Authorization".to_string(), format!("Bearer {SECRET}"));
            let conn = HttpConnection::new(&url, &headers);

            let result = conn.post(&conn.agent.clone(), &jsonrpc::initialize_request(1));
            let debug_rendering = format!("{result:?}");
            assert!(
                !debug_rendering.contains(SECRET),
                "secret leaked into McpStatus: {debug_rendering}"
            );
            assert_shape(result);

            let request_text = handle.join().expect("server thread");
            assert!(
                request_text
                    .to_lowercase()
                    .contains(&format!("bearer {SECRET}").to_lowercase()),
                "the header must actually have been sent: {request_text}"
            );
        }

        // And the connect-failure path too, where there is no request to inspect at all.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let mut headers = BTreeMap::new();
        headers.insert("Authorization".to_string(), format!("Bearer {SECRET}"));
        let conn = HttpConnection::new(&format!("http://{addr}/"), &headers);
        let result = conn.post(&conn.agent.clone(), &jsonrpc::initialize_request(1));
        assert!(matches!(result, Err(McpStatus::Unreachable { .. })));
        assert!(!format!("{result:?}").contains(SECRET));
    }
}
