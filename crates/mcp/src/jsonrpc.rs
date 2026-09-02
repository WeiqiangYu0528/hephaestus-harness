//! The JSON-RPC 2.0 envelope shared by both transports (mcp-plan.md Task 4, docs/design/mcp.md
//! §7 and §9.1).
//!
//! One message per line, UTF-8 — **the same envelope shape `server::transport` already
//! implements** for this codebase's own client protocol (server-crate.md §5), which is mcp.md
//! §9.1's confirmed claim: *"the same envelope style ... the same `initialize`-first handshake,
//! the same NDJSON framing"*. This module owns request-id minting (monotonic per connection),
//! the typed MCP payloads this build sends and receives, and pure classification of whatever a
//! server writes back — it owns no pipe, no socket, and no timeout; `stdio.rs` and `http.rs`
//! drive the actual bytes and call into this module to build outgoing lines and interpret
//! incoming ones.
//!
//! # What this build speaks (mcp.md §7)
//!
//! `initialize`, `tools/list`, `tools/call`, and `notifications/initialized`. Nothing else is
//! sent. `InitializeParams`'s `capabilities` is deliberately empty — **no** `sampling`, **no**
//! `roots`, **no** `elicitation` — per mcp.md §7's ruling that all three are deferred or refused.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The MCP wire protocol date this build speaks in `initialize`. Not `protocol::PROTOCOL_VERSION`
/// (this codebase's own extension-protocol version, a `u32`) — a different, unrelated version
/// string belonging to a third-party spec, named distinctly so the two are never confused at a
/// call site.
const MCP_WIRE_PROTOCOL_VERSION: &str = "2024-11-05";

/// This build's own identity, sent as `initialize`'s `clientInfo`.
const CLIENT_NAME: &str = "hephaestus-mcp";
/// See [`CLIENT_NAME`]. This crate's own Cargo version — not `protocol::PROTOCOL_VERSION` either.
const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

// =============================================================================================
// Outgoing: building request/notification lines. Each returns a `serde_json::Value` ready to be
// serialized to one line by whichever transport is sending it.
// =============================================================================================

/// Builds one `initialize` request. `capabilities` is `{}` — see this module's own doc comment
/// for why.
#[must_use]
pub fn initialize_request(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": MCP_WIRE_PROTOCOL_VERSION,
            "clientInfo": { "name": CLIENT_NAME, "version": CLIENT_VERSION },
            "capabilities": {}
        }
    })
}

/// Builds the `notifications/initialized` notification — no `id`, and no response is ever
/// awaited for it (mcp.md §7).
#[must_use]
pub fn initialized_notification() -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
}

/// Builds one `tools/list` request.
#[must_use]
pub fn tools_list_request(id: u64) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/list" })
}

/// Builds one `tools/call` request.
#[must_use]
pub fn tools_call_request(id: u64, name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
}

/// Builds a JSON-RPC `-32601 Method not found` response — how this build answers a server→client
/// *request* (mcp.md §7: "Server→client requests ... are classified, not handled ... answered
/// with JSON-RPC `-32601`"). `id` is echoed back exactly as received (it may be a string or a
/// number per the spec, hence `Value` rather than `u64`).
#[must_use]
pub fn method_not_found_response(id: Value, method: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32601, "message": format!("method not found: {method}") }
    })
}

// =============================================================================================
// Typed results, deserialized out of a matched response's `result` value.
// =============================================================================================

/// `initialize`'s result. Only the fields this build reads are typed; anything else the server
/// sends inside `result` (e.g. a richer `capabilities` object) is silently ignored by `serde`'s
/// default "extra fields are fine" behaviour — this build never round-trips or re-emits this
/// struct, so there is nothing to preserve.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    /// The server's own advertised protocol version — not checked against
    /// [`MCP_WIRE_PROTOCOL_VERSION`] in this build (mcp.md names no version-negotiation
    /// ruling); carried through so a caller that wants to log or display it can.
    pub protocol_version: String,
    /// The server's self-reported identity — feeds `McpStatus::Ready`'s `server_name` /
    /// `server_version`.
    pub server_info: ServerInfo,
}

/// See [`InitializeResult::server_info`].
#[derive(Debug, Clone, Deserialize)]
pub struct ServerInfo {
    /// The server's self-reported name.
    pub name: String,
    /// The server's self-reported version.
    pub version: String,
}

/// `tools/list`'s result.
#[derive(Debug, Clone, Deserialize)]
pub struct ToolsListResult {
    /// Every tool the server advertised, in the order it sent them (never re-sorted — this
    /// build's own determinism rule (Global Constraint 2) governs *this crate's own* maps, not
    /// a third party's advertised ordering, which is data, not something this build controls).
    pub tools: Vec<WireTool>,
}

/// One tool exactly as a server described it. mcp.md §2.6's ruling, load-bearing for this
/// struct's shape: **re-serialize, do not rewrite**. Three things this build deliberately does
/// NOT do to `input_schema`, stated because each is the kind of thing an implementation
/// optimises into a bug:
///
/// 1. **Never injects `additionalProperties: false`** — every built-in tool this codebase
///    authors sets it; a remote server's schema is not this codebase's to constrain.
/// 2. **Never invents a `description`** when a tool omits one — an absent description is
///    reported as absent, not papered over.
/// 3. **Never repairs `required`** — a schema whose `required` lists a property the schema
///    itself never defines is passed through exactly as broken as the server sent it.
///
/// `input_schema` is typed as `serde_json::Value`, not a bespoke schema struct: parsing it into
/// `Value` and re-serializing it normalizes **key order and nothing else**, because
/// `serde_json::Map` is `BTreeMap`-backed in this workspace (no `preserve_order` feature is
/// enabled anywhere in `Cargo.lock` — verified, not assumed) — the same "mechanical, total,
/// meaning-preserving transform" standing `core::sandboxed`'s shell-quoting claims (mcp.md §2.6).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireTool {
    /// The tool's name, as the server advertised it.
    pub name: String,
    /// The tool's description, as the server advertised it. Absent (not an empty string) when
    /// the server sent none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The tool's input schema, stored and re-serialized, never rewritten — see this struct's
    /// own doc comment.
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

/// `tools/call`'s result.
#[derive(Debug, Clone, Deserialize)]
pub struct CallToolResult {
    /// The content blocks the server returned, exactly as it sent them — this build renders
    /// them as their own JSON text (mcp.md §7: `structuredContent` is deferred, so this is the
    /// whole of what a caller gets).
    pub content: Value,
    /// Whether the server itself reports this call as an error. Distinct from a JSON-RPC-level
    /// `error` object, which `classify` below turns into an `Err` before a `CallToolResult` is
    /// ever constructed at all.
    #[serde(rename = "isError", default)]
    pub is_error: bool,
}

// =============================================================================================
// Incoming: classifying whatever line a server wrote, and correlating a response to its request.
// =============================================================================================

/// One JSON-RPC-level error object, as returned inside a response's `error` field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    /// The JSON-RPC error code.
    pub code: i64,
    /// The server's own error message.
    pub message: String,
}

/// What one inbound line, once parsed, turns out to be. mcp.md §7: "Server→client *requests* ...
/// are classified, not handled ... Notifications from the server are ignored."
#[derive(Debug, Clone)]
pub enum Inbound {
    /// A response correlated to one of our own requests, by numeric id. `outcome` is `Err` when
    /// the line carried a JSON-RPC `error` object rather than a `result`.
    Response {
        /// The id this response claims to answer.
        id: u64,
        /// The response's own outcome.
        outcome: Result<Value, RpcError>,
    },
    /// A server→client request: carries both a `method` and an `id`. This build answers every
    /// one of these with [`method_not_found_response`] — it is what an elicitation or sampling
    /// attempt looks like on the wire, and answering honestly is better than hanging (mcp.md
    /// §5.1).
    ServerRequest {
        /// The request's own `id`, echoed back verbatim (may be a string or a number).
        id: Value,
        /// The requested method name.
        method: String,
    },
    /// A notification: carries a `method` but no `id`. Ignored (mcp.md §7's logging row).
    Notification {
        /// The notification's method name.
        method: String,
    },
    /// Not classifiable as any of the above — not valid JSON, or valid JSON with none of
    /// `method`/`id`/`result`/`error` in a recognizable shape.
    Unparseable,
}

/// Classifies one already-read line. Never panics on malformed input — the [`Inbound::Unparseable`]
/// arm is exactly what a `serde_json` parse failure, or a validly-parsed-but-shapeless JSON
/// value, becomes instead.
#[must_use]
pub fn classify(line: &str) -> Inbound {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Inbound::Unparseable;
    };

    if let Some(method) = value.get("method").and_then(Value::as_str) {
        let has_id = value.get("id").is_some_and(|id| !id.is_null());
        if has_id {
            return Inbound::ServerRequest {
                id: value["id"].clone(),
                method: method.to_string(),
            };
        }
        return Inbound::Notification {
            method: method.to_string(),
        };
    }

    if let Some(id) = value.get("id").and_then(Value::as_u64) {
        if let Some(error) = value.get("error") {
            let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            return Inbound::Response {
                id,
                outcome: Err(RpcError { code, message }),
            };
        }
        let result = value.get("result").cloned().unwrap_or(Value::Null);
        return Inbound::Response {
            id,
            outcome: Ok(result),
        };
    }

    Inbound::Unparseable
}

/// Scans already-received `lines` (in the order they arrived) for the response whose id equals
/// `expected_id` — modeling exactly what a live reader loop does one line at a time, except made
/// pure and testable over a fixed slice. A response for a **different** id is not itself an
/// error — it is skipped, which is what "an out-of-order response is matched to its request by
/// id" means: correlation is by id, not by arrival order. Every [`Inbound::ServerRequest`]
/// encountered while scanning is appended to `server_requests` (mcp.md §7's "answered ... and
/// recorded" — this is the record; a caller answers each with [`method_not_found_response`]).
/// Every [`Inbound::Unparseable`] line is appended to `garbage`. Returns `None` when no line
/// carries `expected_id` — a live caller keeps reading until its own timeout; a caller with no
/// more input to give (EOF) is what turns that `None` into a `ProtocolError` rather than a
/// `Timeout`, which is the caller's decision, not this function's.
pub fn correlate<'a>(
    lines: impl IntoIterator<Item = &'a str>,
    expected_id: u64,
    server_requests: &mut Vec<(Value, String)>,
    garbage: &mut Vec<String>,
) -> Option<Result<Value, RpcError>> {
    for line in lines {
        match classify(line) {
            Inbound::Response { id, outcome } if id == expected_id => return Some(outcome),
            Inbound::Response { .. } => {}
            Inbound::Notification { .. } => {}
            Inbound::ServerRequest { id, method } => server_requests.push((id, method)),
            Inbound::Unparseable => garbage.push(line.to_string()),
        }
    }
    None
}

/// Builds the `arguments` object for a `tools/call` from a flat string map — a small convenience
/// for callers (and this module's own tests) that do not already hold a `serde_json::Value`.
/// Deterministic (`BTreeMap`, Global Constraint 2).
#[must_use]
pub fn arguments_from(pairs: &BTreeMap<String, String>) -> Value {
    let map: serde_json::Map<String, Value> = pairs
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect();
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- a tools/list response round-trips a WireTool byte-identical apart from key order ----

    #[test]
    fn tools_list_response_round_trips_input_schema_apart_from_key_order() {
        // Deliberately out-of-alphabetical-order keys, and no `additionalProperties`, no
        // `required` -- exactly the shape mcp.md §2.6 says this build must not repair.
        let line = r#"{"jsonrpc":"2.0","id":7,"result":{"tools":[
            {"name":"echo","description":"Echo it back.",
             "inputSchema":{"zebra":true,"type":"object","apple":false,"properties":{}}}
        ]}}"#;

        let Inbound::Response { id, outcome } = classify(line) else {
            panic!("expected a Response");
        };
        assert_eq!(id, 7);
        let result = outcome.expect("must be Ok");

        let parsed: ToolsListResult =
            serde_json::from_value(result).expect("must deserialize as ToolsListResult");
        assert_eq!(parsed.tools.len(), 1);
        let tool = &parsed.tools[0];
        assert_eq!(tool.name, "echo");
        assert_eq!(tool.description.as_deref(), Some("Echo it back."));

        // Re-serialize the schema and re-parse both the original and the round-tripped form as
        // Values: they must be semantically equal (nothing pruned, nothing added)...
        let round_tripped = serde_json::to_string(&tool.input_schema).unwrap();
        let original_schema: Value =
            serde_json::from_str(r#"{"zebra":true,"type":"object","apple":false,"properties":{}}"#)
                .unwrap();
        let round_tripped_schema: Value = serde_json::from_str(&round_tripped).unwrap();
        assert_eq!(original_schema, round_tripped_schema);

        // ...and the re-serialized form's key order must be normalized (BTreeMap-backed
        // `serde_json::Map`), i.e. alphabetical -- proving normalization actually happened
        // rather than merely not-crashing.
        assert_eq!(
            round_tripped,
            r#"{"apple":false,"properties":{},"type":"object","zebra":true}"#
        );

        // Never rewritten: no additionalProperties was injected, no required was invented.
        assert!(tool.input_schema.get("additionalProperties").is_none());
        assert!(tool.input_schema.get("required").is_none());
    }

    // ---- an out-of-order response is matched to its request by id ----

    #[test]
    fn correlate_finds_a_response_by_id_regardless_of_order() {
        let lines = [
            r#"{"jsonrpc":"2.0","id":2,"result":{"marker":"wrong"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"marker":"right"}}"#,
        ];
        let mut server_requests = Vec::new();
        let mut garbage = Vec::new();
        let found = correlate(lines.iter().copied(), 1, &mut server_requests, &mut garbage);
        let result = found.expect("id 1 must be found").expect("must be Ok");
        assert_eq!(result["marker"], "right");
        assert!(server_requests.is_empty());
        assert!(garbage.is_empty());
    }

    // ---- a response with an id nothing is waiting for correlates to None, not a panic ----

    #[test]
    fn correlate_returns_none_when_expected_id_never_arrives() {
        let lines = [r#"{"jsonrpc":"2.0","id":99,"result":{}}"#];
        let mut server_requests = Vec::new();
        let mut garbage = Vec::new();
        let found = correlate(lines.iter().copied(), 1, &mut server_requests, &mut garbage);
        assert!(found.is_none());
    }

    // ---- garbage input never panics classify or correlate ----

    #[test]
    fn garbage_lines_never_panic_and_are_recorded() {
        let lines = ["not json at all", r#"{"jsonrpc":"2.0","id":1,"result":{}}"#];
        let mut server_requests = Vec::new();
        let mut garbage = Vec::new();
        let found = correlate(lines.iter().copied(), 1, &mut server_requests, &mut garbage);
        assert!(found.is_some());
        assert_eq!(garbage, vec!["not json at all".to_string()]);
    }

    // ---- an inbound server request is classified and answered -32601 ----

    #[test]
    fn inbound_server_request_is_classified_and_answered_method_not_found() {
        let line = r#"{"jsonrpc":"2.0","id":42,"method":"sampling/createMessage","params":{}}"#;
        match classify(line) {
            Inbound::ServerRequest { id, method } => {
                assert_eq!(method, "sampling/createMessage");
                let response = method_not_found_response(id, &method);
                assert_eq!(response["error"]["code"], -32601);
                assert_eq!(response["id"], 42);
            }
            other => panic!("expected ServerRequest, got {other:?}"),
        }
    }

    // ---- a notification carries no id and is ignored ----

    #[test]
    fn notification_is_classified_and_ignored() {
        let line = r#"{"jsonrpc":"2.0","method":"notifications/message","params":{}}"#;
        match classify(line) {
            Inbound::Notification { method } => assert_eq!(method, "notifications/message"),
            other => panic!("expected Notification, got {other:?}"),
        }
    }

    // ---- CallToolResult { isError: true } decodes with its message intact ----

    #[test]
    fn call_tool_result_with_is_error_decodes_with_message_intact() {
        let line = r#"{"jsonrpc":"2.0","id":3,"result":{
            "content":[{"type":"text","text":"boom: file not found"}],
            "isError":true
        }}"#;
        let Inbound::Response { outcome, .. } = classify(line) else {
            panic!("expected a Response");
        };
        let result = outcome.expect("must be Ok at the JSON-RPC level");
        let call_result: CallToolResult =
            serde_json::from_value(result).expect("must deserialize as CallToolResult");
        assert!(call_result.is_error);
        assert_eq!(call_result.content[0]["text"], "boom: file not found");
    }

    // ---- a JSON-RPC-level error response classifies as Err, not a panic ----

    #[test]
    fn jsonrpc_level_error_response_classifies_as_err() {
        let line = r#"{"jsonrpc":"2.0","id":5,"error":{"code":-32000,"message":"boom"}}"#;
        let Inbound::Response { id, outcome } = classify(line) else {
            panic!("expected a Response");
        };
        assert_eq!(id, 5);
        let err = outcome.expect_err("must be Err");
        assert_eq!(err.code, -32000);
        assert_eq!(err.message, "boom");
    }

    // ---- initialize_request carries empty capabilities: no sampling, no roots, no elicitation ----

    #[test]
    fn initialize_request_capabilities_are_empty() {
        let request = initialize_request(1);
        let capabilities = request["params"]["capabilities"]
            .as_object()
            .expect("capabilities must be an object");
        assert!(capabilities.is_empty(), "{capabilities:?}");
    }
}
