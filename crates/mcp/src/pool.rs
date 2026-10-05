//! `Pool` — lazy per-server connect, one attempt per call, `Drop` shutdown (mcp-plan.md Task 7,
//! docs/design/mcp.md §5.1, §5.4).
//!
//! `Pool::roster(filter)` and `Pool::call(server, tool, args, timeout)` are this crate's whole
//! outward-facing surface for a caller that wants to *use* a configured MCP roster rather than
//! read one server's definition (`config::load`) or drive one connection by hand (`stdio`/
//! `http`). Both are **total** (Global Constraint 16): every failure — misconfiguration,
//! unreachability, a timeout, a protocol error — is a value inside a [`hephaestus_events::
//! McpStatus`], never a `panic!` and never a bespoke error type. `crates/tools`' own
//! `McpOperations` seam (mcp-plan.md Task 8) will wrap `Arc<Pool>` behind `&self` methods with
//! this identical shape; `Pool`'s own methods already take `&self` so that wrapping costs
//! nothing.
//!
//! # Lazy connect (mcp.md §5.1)
//!
//! Nothing is spawned or contacted at construction. The first `roster`/`call` that touches a
//! given server spawns its child (stdio) or prepares its endpoint (http) and runs the MCP
//! handshake; every later touch of that same server, as long as the connection stays alive,
//! reuses it — a `tools/list` may be re-sent (see [`StdioConnection::list_tools`]/[`HttpConnection
//! ::list_tools`]'s own doc comments for why: a server that mutates a schema between two
//! observations must be re-observed, mcp.md §6.3), but `initialize` and the child spawn are not
//! repeated on a connection that is still alive.
//!
//! # One attempt, no retry ladder (mcp.md §5.4)
//!
//! > *dsh's ladder — 500 ms → 30 s, 10 attempts per outage — is the shape to copy the day a real
//! > server flaps, and is recorded here so it is a copy rather than an invention.*
//!
//! A connection that fails (however: a stale child died between calls, a `tools/list` call
//! itself errors) is dropped from the cache **once**, inside the call that discovered the
//! failure, and is not retried again within that same call. The *next* call that touches the
//! same server gets exactly one fresh attempt (a fresh spawn/connect) — never a loop, never a
//! backoff sleep, on this crate's standing "no async runtime, no background poller" invariant
//! (Global Constraint 1, mcp.md §3.4: a retry ladder here is a scheduled-wakeup mechanism this
//! architecture does not have).
//!
//! # `Connection` — one enum, no `_` arm
//!
//! [`Connection`] is the stdio or the http connection behind one enum. Every match over it in
//! this module is exhaustive (Global Constraint 17): a third transport would be a compile error
//! at both of this module's two match sites, not a silently-ignored default.
//!
//! # `Drop`
//!
//! `Pool` declares no `impl Drop` of its own — it does not need one. Dropping `Pool` drops its
//! `connections` map, which drops each `Connection`, which drops its inner `StdioConnection` or
//! `HttpConnection`. `StdioConnection::drop` (`stdio.rs`, Task 5) already closes stdin, waits
//! briefly, then kills and reaps — so "Pool shutdown" is a consequence of ordinary field-drop
//! order, not a mechanism this module adds. This crate's own test below proves that consequence
//! rather than assuming it: it captures the child's OS pid before dropping the `Pool`, then polls
//! for the pid to disappear from the process table after.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

use crate::config::{Config, ServerSpec, Transport};
use crate::http::HttpConnection;
use crate::jsonrpc::{CallToolResult, WireTool};
use crate::stdio::StdioConnection;
use hephaestus_events::McpStatus;

/// One tool this crate's `roster` observed on a `Ready` server: name, description (as the server
/// sent it — absent stays absent, mcp.md §2.6) and the input schema, stored and re-serialized,
/// never rewritten.
#[derive(Debug, Clone)]
pub struct ToolEntry {
    /// The tool's name, as the server advertised it.
    pub name: String,
    /// The tool's description, as the server advertised it. `None` when the server sent none —
    /// never invented (mcp.md §2.6).
    pub description: Option<String>,
    /// The tool's input schema, re-serialized (key order normalized; nothing else) and never
    /// rewritten.
    pub input_schema: Value,
}

/// One configured server's entry in a [`Roster`]: its name, its current [`McpStatus`], and —
/// only when `status` is `Ready` — the tools it advertised. Every configured server appears
/// exactly once, matched or not, healthy or not (mcp.md §5.3: "Every configured server appears
/// in every `mcp_search` footer, matched or not, healthy or not").
#[derive(Debug, Clone)]
pub struct ServerEntry {
    /// The configured name, from `.mcp.json`'s `mcpServers` key.
    pub name: String,
    /// What this touch of the server produced. Total — never absent, never an `Err`.
    pub status: McpStatus,
    /// This server's tools, when `status` is `Ready`. Empty for every other status (mirrors
    /// `JournalEvent::McpServerObserved.tools`'s own rule, mcp-plan.md Task 13).
    pub tools: Vec<ToolEntry>,
}

/// The result of one [`Pool::roster`] call: every configured server, in the crate's standing
/// deterministic order (`BTreeMap` name order — Global Constraint 2), each carrying its own
/// [`ServerEntry`]. Not itself a `Result` — a `Roster` IS the total answer; a server-level
/// failure lives inside that server's own `status`, never as an absent entry.
#[derive(Debug, Clone)]
pub struct Roster {
    /// Every matched server's entry, in name order.
    pub servers: Vec<ServerEntry>,
}

/// The result of one [`Pool::call`]: either the server's own `tools/call` answer (which may
/// itself carry `is_error: true` — that is the *server's* verdict on the call, not this crate's)
/// or the [`McpStatus`] naming why no answer exists. A type alias, not a wrapper struct — this
/// crate's transports (`stdio.rs`, `http.rs`) already return exactly this shape
/// (`Result<CallToolResult, McpStatus>`) from their own `call`/`call_with_timeout`, and giving
/// that shape its own name here is Task 7's "define `CallResult` here in `mcp`" without adding a
/// redundant third declaration alongside it.
pub type CallResult = Result<CallToolResult, McpStatus>;

/// One live connection to a configured server, plus the identity `initialize` reported (needed
/// to rebuild a fresh [`McpStatus::Ready`] on every later `roster` touch without re-running
/// `initialize`, which this build never repeats on a live connection). The stdio or the http
/// connection behind one enum (mcp-plan.md Task 7's own words) — every match over this type in
/// this module has exactly these two arms, no `_`.
enum Connection {
    /// A live child process.
    Stdio {
        /// The connection itself.
        conn: StdioConnection,
        /// `initialize`'s `serverInfo.name`.
        server_name: String,
        /// `initialize`'s `serverInfo.version`.
        server_version: String,
    },
    /// A live HTTP endpoint.
    Http {
        /// The connection itself.
        conn: HttpConnection,
        /// `initialize`'s `serverInfo.name`.
        server_name: String,
        /// `initialize`'s `serverInfo.version`.
        server_version: String,
    },
}

/// Builds a fresh `McpStatus::Ready` for `connection`, given how many tools the most recent
/// `tools/list` returned. The one place this module constructs `Ready` — both call sites below
/// (a first connect, and a later re-list) route through it, so the two never drift apart.
fn ready_status(connection: &Connection, tool_count: usize) -> McpStatus {
    let (server_name, server_version) = match connection {
        Connection::Stdio {
            server_name,
            server_version,
            ..
        }
        | Connection::Http {
            server_name,
            server_version,
            ..
        } => (server_name.clone(), server_version.clone()),
    };
    McpStatus::Ready {
        tools: tool_count as u32,
        server_name,
        server_version,
    }
}

/// Spawns (stdio) or prepares (http) a fresh connection to `spec` and runs its handshake —
/// `Pool`'s one path to `initialize`, called only when no live connection for a server already
/// exists.
fn connect(spec: &ServerSpec) -> Result<(Connection, Vec<WireTool>), McpStatus> {
    match &spec.transport {
        Transport::Stdio { command, args, env } => {
            let mut conn = StdioConnection::spawn(command, args, env)?;
            let (initialize, tools) = conn.handshake()?;
            Ok((
                Connection::Stdio {
                    conn,
                    server_name: initialize.server_info.name,
                    server_version: initialize.server_info.version,
                },
                tools,
            ))
        }
        Transport::Http { url, headers } => {
            let mut conn = HttpConnection::new(url, headers);
            let (initialize, tools) = conn.handshake()?;
            Ok((
                Connection::Http {
                    conn,
                    server_name: initialize.server_info.name,
                    server_version: initialize.server_info.version,
                },
                tools,
            ))
        }
    }
}

/// `tools/list` on an already-connected `connection` — never re-runs `initialize`.
fn list_tools_on(connection: &mut Connection) -> Result<Vec<WireTool>, McpStatus> {
    match connection {
        Connection::Stdio { conn, .. } => conn.list_tools(),
        Connection::Http { conn, .. } => conn.list_tools(),
    }
}

/// One `tools/call` on an already-connected `connection`, bounded by `timeout`.
fn call_on(connection: &mut Connection, tool: &str, args: Value, timeout: Duration) -> CallResult {
    match connection {
        Connection::Stdio { conn, .. } => conn.call_with_timeout(tool, args, timeout),
        Connection::Http { conn, .. } => conn.call_with_timeout(tool, args, timeout),
    }
}

/// Every transport-shaped failure this module treats as "the connection is no longer usable, so
/// drop it from the cache rather than let the next call reuse a dead handle" (mcp.md §5.4's "a
/// dead stdio child is respawned on the next call that would touch it"). Deliberately excludes
/// nothing structural — every `McpStatus` variant a live `call`/`list_tools` round trip can
/// itself produce names a connection this crate should not keep offering to a caller.
fn connection_is_dead(status: &McpStatus) -> bool {
    matches!(
        status,
        McpStatus::Unreachable { .. }
            | McpStatus::HandshakeFailed { .. }
            | McpStatus::ProtocolError { .. }
            | McpStatus::UnsupportedTransport { .. }
            | McpStatus::Timeout { .. }
    )
}

/// Lazy per-server connect over a resolved [`Config`] (mcp.md §5.1). Construction spawns and
/// contacts nothing — see this module's own doc comment.
pub struct Pool {
    /// Every server named at any `.mcp.json` scope, resolved once at construction (`config::load`
    /// already did the per-server `Result` split — a load-time failure never becomes a lost
    /// entry, mcp.md §4.2). Never mutated after construction: a changed config is a NEW `Pool`
    /// that `server` builds and swaps in, and this one stops its children when its last holder
    /// drops it (live reload, mcp.md §14).
    servers: BTreeMap<String, Result<ServerSpec, McpStatus>>,
    /// Live connections, lazily populated. A `Mutex` rather than `&mut self` methods: `Pool::
    /// roster`/`Pool::call` are `&self` (mirroring `crates/tools`' `McpOperations::roster`/`call`
    /// signature, mcp.md §2.5 — "any interior mutability the implementation needs lives in the
    /// implementation," `SandboxedExec`'s own precedent), so a future `Arc<Pool>` shared across
    /// concurrent tool dispatches (mcp-plan.md Task 8/11) needs no further wrapping.
    connections: Mutex<BTreeMap<String, Connection>>,
}

impl Pool {
    /// Builds a `Pool` over an already-resolved [`Config`] (`config::load`'s own return value).
    /// Spawns and contacts nothing (mcp.md §5.1).
    #[must_use]
    pub fn new(config: Config) -> Self {
        Pool {
            servers: config.servers,
            connections: Mutex::new(BTreeMap::new()),
        }
    }

    /// Ensures a connection exists for `name`/`spec`, reusing a live one (re-listing its tools,
    /// never re-running `initialize`) or connecting fresh — exactly once — when none exists or
    /// the existing one just proved dead. Returns the fresh [`McpStatus`] (which is `Ready` only
    /// on success) and, when `Ready`, the tools it advertised.
    fn touch(&self, name: &str, spec: &ServerSpec) -> (McpStatus, Vec<WireTool>) {
        let mut connections = self.connections.lock().expect("connections mutex poisoned");

        if let Some(connection) = connections.get_mut(name) {
            match list_tools_on(connection) {
                Ok(tools) => {
                    let status = ready_status(connection, tools.len());
                    return (status, tools);
                }
                Err(_dead) => {
                    // mcp.md §5.4: one attempt, no retry ladder. The existing connection just
                    // proved dead — drop it so the fresh attempt below is the ONE respawn this
                    // call makes, and report whatever the fresh attempt itself produces (which
                    // may differ from this error, e.g. the server is back up already).
                    connections.remove(name);
                }
            }
        }

        match connect(spec) {
            Ok((connection, tools)) => {
                let status = ready_status(&connection, tools.len());
                connections.insert(name.to_string(), connection);
                (status, tools)
            }
            Err(status) => (status, Vec::new()),
        }
    }

    /// Every configured server and, for each, either its live tool list or why not (mcp.md
    /// §2.5). `filter`, when `Some`, restricts the result to the one named server — absent
    /// entirely from `Roster.servers` when that name is not configured at all, since there is no
    /// `McpStatus` to honestly report for a server this `Pool` was never told about.
    #[must_use]
    pub fn roster(&self, filter: Option<&str>) -> Roster {
        let mut servers = Vec::new();
        for (name, spec_result) in &self.servers {
            if let Some(only) = filter
                && name != only
            {
                continue;
            }
            let (status, wire_tools) = match spec_result {
                Ok(spec) => self.touch(name, spec),
                Err(status) => (status.clone(), Vec::new()),
            };
            let tools = wire_tools
                .into_iter()
                .map(|tool| ToolEntry {
                    name: tool.name,
                    description: tool.description,
                    input_schema: tool.input_schema,
                })
                .collect();
            servers.push(ServerEntry {
                name: name.clone(),
                status,
                tools,
            });
        }
        Roster { servers }
    }

    /// Invokes `tool` on `server` with `args`, bounded by `timeout`. Total (Global Constraint
    /// 16): a misconfigured, unconfigured, or unreachable server is `Err(McpStatus)`, never a
    /// panic and never a bespoke error type.
    ///
    /// No `#[must_use]` here: `CallResult` (a `Result`) is already `#[must_use]` on its own type
    /// definition, so a second, message-less attribute on this function is `clippy::
    /// double_must_use` — caught by this crate's own `-D warnings` gate rather than left as a
    /// style nit.
    pub fn call(&self, server: &str, tool: &str, args: Value, timeout: Duration) -> CallResult {
        let spec = match self.servers.get(server) {
            Some(Ok(spec)) => spec,
            Some(Err(status)) => return Err(status.clone()),
            None => {
                return Err(McpStatus::Unreachable {
                    detail: format!("no MCP server named {server:?} is configured"),
                });
            }
        };

        {
            let connections = self.connections.lock().expect("connections mutex poisoned");
            if !connections.contains_key(server) {
                drop(connections);
                let (status, _tools) = self.touch(server, spec);
                if !matches!(status, McpStatus::Ready { .. }) {
                    return Err(status);
                }
            }
        }

        let mut connections = self.connections.lock().expect("connections mutex poisoned");
        let connection = connections
            .get_mut(server)
            .expect("just ensured a live connection is present");
        match call_on(connection, tool, args, timeout) {
            Ok(result) => Ok(result),
            Err(status) => {
                // mcp.md §5.4: this call gets no retry; drop the dead connection so the NEXT
                // call to this server gets its own fresh attempt rather than reusing a handle
                // this call just proved unusable.
                if connection_is_dead(&status) {
                    connections.remove(server);
                }
                Err(status)
            }
        }
    }

    /// Test-only: the OS pid of `server`'s live stdio child, if a connection currently exists —
    /// used to prove spawn laziness and `Drop`'s shutdown without adding a production API no
    /// caller needs (mcp-plan.md Task 7's own test list: "assert by pid/process table").
    #[cfg(test)]
    fn debug_stdio_pid(&self, server: &str) -> Option<u32> {
        let connections = self.connections.lock().expect("connections mutex poisoned");
        match connections.get(server)? {
            Connection::Stdio { conn, .. } => Some(conn.pid()),
            Connection::Http { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Instant;

    // ---- locate-or-build the fixture example, mirroring stdio.rs's own test helper (copied,
    // not shared: no shared test crate exists in this workspace) ----

    fn build_example() {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let status = crate::stdio::new_command(&cargo)
            .args([
                "build",
                "--example",
                "fixture_server",
                "-p",
                "hephaestus-mcp",
            ])
            .status()
            .expect("cargo build --example fixture_server must run");
        assert!(
            status.success(),
            "cargo build --example fixture_server failed"
        );
    }

    fn fixture_path() -> PathBuf {
        let mut path = std::env::current_exe().expect("current_exe");
        path.pop();
        if path.ends_with("deps") {
            path.pop();
        }
        path.push("examples");
        path.push("fixture_server");
        if !path.is_file() {
            build_example();
        }
        assert!(path.is_file(), "fixture_server must exist at {path:?}");
        path
    }

    fn fixture_spec(args: &[&str]) -> ServerSpec {
        ServerSpec {
            transport: Transport::Stdio {
                command: fixture_path()
                    .to_str()
                    .expect("path must be UTF-8")
                    .to_string(),
                args: args.iter().map(|s| s.to_string()).collect(),
                env: BTreeMap::new(),
            },
        }
    }

    fn nonexistent_spec() -> ServerSpec {
        ServerSpec {
            transport: Transport::Stdio {
                command: "hephaestus-mcp-pool-test-definitely-nonexistent-binary".to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
            },
        }
    }

    fn pool_with(servers: Vec<(&str, ServerSpec)>) -> Pool {
        let mut config = Config {
            servers: BTreeMap::new(),
        };
        for (name, spec) in servers {
            config.servers.insert(name.to_string(), Ok(spec));
        }
        Pool::new(config)
    }

    /// `kill -0 <pid>` — sends no signal, only checks whether a process-table entry for `pid`
    /// still exists (this workspace targets Unix only, CLAUDE.md). Routed through `stdio::
    /// new_command`, this crate's one process-constructor call site (mcp-plan.md Task 5's own
    /// grep-shaped acceptance check), rather than naming `Command::new` a second time here.
    fn process_exists(pid: u32) -> bool {
        crate::stdio::new_command("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    // ---- the pool spawns nothing until the first roster/call ----

    #[test]
    fn pool_spawns_nothing_until_first_roster() {
        let pool = pool_with(vec![("fixture", fixture_spec(&[]))]);
        assert!(
            pool.debug_stdio_pid("fixture").is_none(),
            "must not have spawned before any roster/call"
        );

        let roster = pool.roster(None);
        assert_eq!(roster.servers.len(), 1);
        assert!(matches!(roster.servers[0].status, McpStatus::Ready { .. }));

        assert!(
            pool.debug_stdio_pid("fixture").is_some(),
            "must have spawned on the first roster"
        );
    }

    #[test]
    fn pool_spawns_nothing_until_first_call() {
        let pool = pool_with(vec![("fixture", fixture_spec(&[]))]);
        assert!(pool.debug_stdio_pid("fixture").is_none());

        let result = pool.call(
            "fixture",
            "echo",
            serde_json::json!({ "text": "hi" }),
            Duration::from_secs(5),
        );
        assert!(result.is_ok(), "{result:?}");
        assert!(pool.debug_stdio_pid("fixture").is_some());
    }

    // ---- a second roster does not respawn ----

    #[test]
    fn second_roster_does_not_respawn() {
        let pool = pool_with(vec![("fixture", fixture_spec(&[]))]);
        let _ = pool.roster(None);
        let pid1 = pool
            .debug_stdio_pid("fixture")
            .expect("spawned on first roster");

        let roster2 = pool.roster(None);
        assert!(matches!(roster2.servers[0].status, McpStatus::Ready { .. }));
        let pid2 = pool
            .debug_stdio_pid("fixture")
            .expect("still connected after second roster");

        assert_eq!(
            pid1, pid2,
            "a second roster must reuse the same child process"
        );
    }

    // ---- Drop leaves no child (asserted by pid) ----

    #[test]
    fn drop_leaves_no_child_process() {
        let pool = pool_with(vec![("fixture", fixture_spec(&[]))]);
        let _ = pool.roster(None);
        let pid = pool.debug_stdio_pid("fixture").expect("must have spawned");
        assert!(
            process_exists(pid),
            "sanity: the child must exist right after spawn"
        );

        drop(pool);

        let deadline = Instant::now() + Duration::from_secs(5);
        while process_exists(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !process_exists(pid),
            "Pool::drop must leave no child process (pid {pid})"
        );
    }

    // ---- a dead server's entry is present in the roster with its status while healthy ones
    // still answer ----

    #[test]
    fn dead_server_entry_present_while_healthy_still_answers() {
        let pool = pool_with(vec![
            ("healthy", fixture_spec(&[])),
            ("dead", nonexistent_spec()),
        ]);

        let roster = pool.roster(None);
        assert_eq!(roster.servers.len(), 2);

        let healthy = roster
            .servers
            .iter()
            .find(|entry| entry.name == "healthy")
            .expect("healthy entry present");
        assert!(
            matches!(healthy.status, McpStatus::Ready { .. }),
            "{:?}",
            healthy.status
        );
        assert!(healthy.tools.iter().any(|tool| tool.name == "echo"));

        let dead = roster
            .servers
            .iter()
            .find(|entry| entry.name == "dead")
            .expect("dead entry present");
        assert!(
            matches!(dead.status, McpStatus::Unreachable { .. }),
            "{:?}",
            dead.status
        );
        assert!(dead.tools.is_empty());
    }

    // ---- roster(Some(name)) restricts to one server ----

    #[test]
    fn roster_filter_restricts_to_one_server() {
        let pool = pool_with(vec![("a", fixture_spec(&[])), ("b", nonexistent_spec())]);
        let roster = pool.roster(Some("a"));
        assert_eq!(roster.servers.len(), 1);
        assert_eq!(roster.servers[0].name, "a");
    }

    // ---- roster(Some(unconfigured name)) yields an empty roster, not a panic ----

    #[test]
    fn roster_filter_on_an_unconfigured_name_is_empty() {
        let pool = pool_with(vec![("a", fixture_spec(&[]))]);
        let roster = pool.roster(Some("does-not-exist"));
        assert!(roster.servers.is_empty());
    }

    // ---- call() against an unconfigured server name is total, not a panic ----

    #[test]
    fn call_on_an_unconfigured_server_name_is_total() {
        let pool = pool_with(vec![]);
        let result = pool.call(
            "nope",
            "tool",
            serde_json::json!({}),
            Duration::from_secs(1),
        );
        assert!(
            matches!(result, Err(McpStatus::Unreachable { .. })),
            "{result:?}"
        );
    }

    // ---- call() against a dead server never spawns nothing it should not, and reports honestly
    // (mcp.md §5.4: one attempt) ----

    #[test]
    fn call_on_a_dead_server_reports_unreachable() {
        let pool = pool_with(vec![("dead", nonexistent_spec())]);
        let result = pool.call(
            "dead",
            "tool",
            serde_json::json!({}),
            Duration::from_secs(1),
        );
        assert!(
            matches!(result, Err(McpStatus::Unreachable { .. })),
            "{result:?}"
        );
    }

    // ---- a real call reaches the fixture and returns its own result ----

    #[test]
    fn call_reaches_the_fixture_and_returns_its_result() {
        let pool = pool_with(vec![("fixture", fixture_spec(&[]))]);
        let result = pool.call(
            "fixture",
            "add",
            serde_json::json!({ "a": 2, "b": 3 }),
            Duration::from_secs(5),
        );
        let outcome = result.expect("call must succeed");
        assert!(!outcome.is_error);
        assert_eq!(outcome.content[0]["text"], "5");
    }
}
