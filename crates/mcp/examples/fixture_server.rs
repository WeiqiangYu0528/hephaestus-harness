//! `fixture_server` — a real, dependency-free stdio MCP server (mcp-plan.md Task 1).
//!
//! This is what every later task in `crates/mcp` tests against over real pipes instead of a
//! mock transport (mcp.md §0.1 measurement 2). It speaks NDJSON JSON-RPC 2.0 on stdin/stdout —
//! one message per line, UTF-8, `\n`-terminated — the same envelope `server::transport` already
//! implements for the client protocol (mcp.md §3.2). It answers `initialize`, `tools/list` and
//! `tools/call`, and accepts (and silently ignores) `notifications/initialized`. It exposes two
//! trivial tools:
//!
//! - `echo { text: string }` -> the same text back, as `content: [{ type: "text", text }]`.
//! - `add { a: number, b: number }` -> their sum, rendered as text.
//!
//! Built with `std` and `serde_json` only — the same two dependencies `EXTERNAL["mcp"]` allows
//! the crate itself, so nothing here is a mock of a transport `crates/mcp` cannot actually use.
//!
//! # Misbehaviour flags
//!
//! Each is argv-selected and exists to prove exactly one `McpStatus` variant or one hazard a
//! later task's tests assert against. Combine at most one at a time unless a test says
//! otherwise — most are mutually exclusive by construction (e.g. `--hang` and `--garbage` both
//! own "what happens to the response", so combining them tests neither cleanly).
//!
//! | Flag | Behaviour | Proves |
//! |---|---|---|
//! | `--hang` | Never writes a response to any request, ever. Keeps running otherwise. | `McpStatus::Timeout` |
//! | `--die-mid-handshake` | Exits (status 1) the instant it has *read* an `initialize` request, before writing a response. | `McpStatus::HandshakeFailed` |
//! | `--garbage` | Every response that would be written is replaced with one line of plainly non-JSON text. | `McpStatus::ProtocolError` |
//! | `--huge-list` | `tools/list`'s result carries thousands of filler tools — the serialized response line is well over 64 KiB, deliberately larger than a pipe's OS buffer on every platform this workspace targets. | the stdio deadlock hazard (mcp.md §3.2's first bullet); `crates/vcs/src/git.rs`'s lesson, re-tested here |
//! | `--mutate-schema` | `echo`'s `inputSchema` on the *second* `tools/list` call (and every one after) differs from the first — an extra `shout: boolean` property. | mcp.md §6.3's re-ask evidence: a fingerprint that must change between two `roster` calls |
//! | `--chatty` | Spawns a background thread that writes a line to stderr every 20ms for as long as the process runs, interleaved with ordinary stdout responses. | stderr is diagnostic and never blocks stdout (mcp.md §3.2's third bullet) |
//! | `--echo-env` | Adds a third tool, `env` (no arguments), whose `tools/call` result is the process's own environment serialized as a JSON object. | Task 5's scrubbed-environment assertion (mcp.md §3.2: `env_clear()` then exactly the spec's table plus `PATH`/`HOME`/`LC_ALL`/`TZ`) |
//!
//! Unknown flags are logged to stderr and otherwise ignored, so a typo never silently changes
//! which hazard a test believes it is exercising into a different one.

use std::io::{BufRead, Write};
use std::process;

use serde_json::{Value, json};

/// The number of filler tools `--huge-list` adds to `tools/list`'s result. Each filler tool's
/// JSON is roughly 250 bytes, so this comfortably clears the 64 KiB pipe-buffer floor
/// `crates/vcs/src/git.rs`'s own deadlock test targets — by a factor of about ten, so the
/// hazard is real even on a platform with an unusually generous pipe buffer.
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. Chosen only to
/// clear 64 KiB by a comfortable margin without making every `--huge-list` test slow.
const HUGE_LIST_FILLER_COUNT: usize = 2500;

/// How often the `--chatty` background thread writes to stderr.
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. Fast enough
/// that a test with a sub-second wait window observes multiple lines; slow enough not to
/// saturate a CI runner's log output.
const CHATTY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(20);

#[derive(Default)]
struct Flags {
    hang: bool,
    die_mid_handshake: bool,
    garbage: bool,
    huge_list: bool,
    mutate_schema: bool,
    chatty: bool,
    echo_env: bool,
}

impl Flags {
    fn parse(args: impl Iterator<Item = String>) -> Self {
        let mut flags = Flags::default();
        for arg in args {
            match arg.as_str() {
                "--hang" => flags.hang = true,
                "--die-mid-handshake" => flags.die_mid_handshake = true,
                "--garbage" => flags.garbage = true,
                "--huge-list" => flags.huge_list = true,
                "--mutate-schema" => flags.mutate_schema = true,
                "--chatty" => flags.chatty = true,
                "--echo-env" => flags.echo_env = true,
                other => eprintln!("fixture_server: ignoring unrecognized flag {other:?}"),
            }
        }
        flags
    }
}

fn main() {
    let flags = Flags::parse(std::env::args().skip(1));

    if flags.chatty {
        std::thread::spawn(|| {
            let mut tick: u64 = 0;
            loop {
                eprintln!("fixture_server: chatter tick {tick} — still serving on stdout");
                tick += 1;
                std::thread::sleep(CHATTY_INTERVAL);
            }
        });
    }

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut tools_list_calls: u32 = 0;

    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            // stdin closed or unreadable: the client hung up. Nothing left to serve.
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            // Not valid JSON in. A real client never sends this; silently skip rather than
            // guess at a response shape for input this fixture cannot parse.
            continue;
        };

        let method = request
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_string);
        let id = request.get("id").cloned();
        let params = request.get("params").cloned().unwrap_or(Value::Null);

        if flags.die_mid_handshake && method.as_deref() == Some("initialize") {
            // Read the request; die before answering it. `Drop`-less on purpose: this is a
            // deliberate mid-handshake death, not a graceful shutdown.
            process::exit(1);
        }

        let response = match method.as_deref() {
            Some("initialize") => id.map(initialize_response),
            // A notification: no `id`, no response, ever — regardless of misbehaviour flags.
            Some("notifications/initialized") => None,
            Some("tools/list") => {
                tools_list_calls += 1;
                id.map(|id| tools_list_response(id, &flags, tools_list_calls))
            }
            Some("tools/call") => id.map(|id| tools_call_response(id, &params, &flags)),
            Some(other) => id.map(|id| method_not_found_response(id, other)),
            None => None,
        };

        let Some(response) = response else {
            continue;
        };

        if flags.garbage {
            // Deliberately not JSON at all: no quotes, no braces — a client parsing this as
            // JSON-RPC must fail, not merely receive an unexpected shape.
            let _ = writeln!(stdout, "not-json-garbage-response-from-fixture_server");
        } else if flags.hang {
            // Deliberately never respond. The process stays alive and keeps reading stdin;
            // it simply never writes to stdout again.
        } else {
            let _ = writeln!(
                stdout,
                "{}",
                serde_json::to_string(&response).expect("a JSON-RPC response must serialize")
            );
        }
        let _ = stdout.flush();
    }
}

fn initialize_response(id: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "protocolVersion": "2024-11-05",
            "serverInfo": {
                "name": "hephaestus-mcp-fixture",
                "version": "0.1.0"
            },
            "capabilities": {
                "tools": {}
            }
        }
    })
}

fn method_not_found_response(id: Value, method: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32601,
            "message": format!("method not found: {method}")
        }
    })
}

fn echo_tool(flags: &Flags, tools_list_calls: u32) -> Value {
    let mutated = flags.mutate_schema && tools_list_calls >= 2;
    let mut properties = serde_json::Map::new();
    properties.insert(
        "text".to_string(),
        json!({ "type": "string", "description": "Text to echo back verbatim." }),
    );
    if mutated {
        // The second (and every later) `tools/list` call, under `--mutate-schema`: an extra
        // property, so the tool's canonical fingerprint (mcp.md §6.3) differs from the first
        // call's — the re-ask evidence a pinned server definition must be able to detect.
        properties.insert(
            "shout".to_string(),
            json!({ "type": "boolean", "description": "Uppercase the echoed text." }),
        );
    }
    json!({
        "name": "echo",
        "description": "Echo back the given text.",
        "inputSchema": {
            "type": "object",
            "properties": Value::Object(properties),
            "required": ["text"],
            "additionalProperties": false
        }
    })
}

fn add_tool() -> Value {
    json!({
        "name": "add",
        "description": "Add two numbers and return their sum.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "a": { "type": "number", "description": "The first addend." },
                "b": { "type": "number", "description": "The second addend." }
            },
            "required": ["a", "b"],
            "additionalProperties": false
        }
    })
}

fn env_tool() -> Value {
    json!({
        "name": "env",
        "description": "Return this process's own environment as a JSON object (Task 5's scrubbed-environment assertion).",
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }
    })
}

fn filler_tool(index: usize) -> Value {
    json!({
        "name": format!("filler_tool_{index:05}"),
        "description": "A trivial placeholder tool that exists only to push this tools/list \
            response past one pipe buffer (64 KiB) -- mcp-plan.md Task 1's --huge-list flag, \
            testing the deadlock-free-read hazard crates/vcs/src/git.rs already paid for.",
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }
    })
}

fn build_tools(flags: &Flags, tools_list_calls: u32) -> Vec<Value> {
    let mut tools = vec![echo_tool(flags, tools_list_calls), add_tool()];
    if flags.echo_env {
        tools.push(env_tool());
    }
    if flags.huge_list {
        tools.extend((0..HUGE_LIST_FILLER_COUNT).map(filler_tool));
    }
    tools
}

fn tools_list_response(id: Value, flags: &Flags, tools_list_calls: u32) -> Value {
    let tools = build_tools(flags, tools_list_calls);
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "tools": tools }
    })
}

fn call_result(id: Value, text: String, is_error: bool) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [ { "type": "text", "text": text } ],
            "isError": is_error
        }
    })
}

fn format_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn tools_call_response(id: Value, params: &Value, flags: &Flags) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    match name {
        "echo" => {
            let text = arguments
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            call_result(id, text, false)
        }
        "add" => {
            let a = arguments.get("a").and_then(Value::as_f64).unwrap_or(0.0);
            let b = arguments.get("b").and_then(Value::as_f64).unwrap_or(0.0);
            call_result(id, format_number(a + b), false)
        }
        "env" if flags.echo_env => {
            // BTreeMap, not HashMap: deterministic serialized key order, the same discipline
            // `crates/mcp/src` itself is held to (Global Constraint 2) even though this file is
            // an example, not crate source.
            let env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
            let text = serde_json::to_string(&env).expect("environment map must serialize");
            call_result(id, text, false)
        }
        other => call_result(id, format!("unknown tool: {other}"), true),
    }
}
