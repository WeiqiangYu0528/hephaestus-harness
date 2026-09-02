//! The MCP seam (docs/design/mcp.md §2.5, docs/plans/mcp-plan.md Task 8): the trait `core`
//! dispatches `mcp_search`/`mcp_call` through (mcp-plan.md Task 9), and this crate's own
//! shipped default for every session that has not wired a live pool.
//!
//! `tools` gains no dependency and no external crate for this seam (Global Constraint 4 of
//! mcp-plan.md): `Roster`, `ServerEntry`, `ToolEntry` and `CallOutcome` are plain
//! structs/enums built from `serde_json::Value` and [`hephaestus_events::McpStatus`] — the
//! vocabulary `events` already declares (mcp.md §1.1) — never a second declaration of it. The
//! real implementation (a live process pool) lives in `crates/mcp`, and the `McpOperations`
//! impl over it lives in `server` (mcp.md §1.1, §5.1, Global Constraint 4): **this crate never
//! names either**, and `crate_source_never_names_the_mcp_crate` below proves that by reading
//! this crate's own `src/` directory rather than by review.

use std::time::Duration;

use hephaestus_events::McpStatus;

/// The MCP seam. Total: every failure is a REPORTED [`McpStatus`], never an `Err` — the
/// `sandbox::confine` doctrine (CLAUDE.md, Seams) applied to a remote process (mcp.md §2.5).
pub trait McpOperations: Send + Sync {
    /// Every configured server and, for each, either its live tool list or why not.
    /// Deterministic: implementations return servers in name order and, within a server, tools
    /// in name order (mcp.md §2.5) — this crate holds no map that could reorder either, and
    /// carries no ordering logic itself; that is the implementation's obligation, not a
    /// property these types enforce.
    fn roster(&self, filter: Option<&str>) -> Roster;

    /// Invoke one tool on one server. `&self`, like `ExecOperations::run` — any interior
    /// mutability an implementation needs lives in the implementation, never in a `Tool`.
    fn call(
        &self,
        server: &str,
        tool: &str,
        args: serde_json::Value,
        timeout: Duration,
    ) -> CallOutcome;
}

/// Every configured MCP server, as one `roster` call last observed them (mcp.md §2.5).
#[derive(Clone, PartialEq, Debug)]
pub struct Roster {
    /// One entry per configured server, in name order.
    pub servers: Vec<ServerEntry>,
}

/// One configured server's identity and current standing (mcp.md §5.2, §5.3).
#[derive(Clone, PartialEq, Debug)]
pub struct ServerEntry {
    /// The server's name, as configured (mcp.md §4).
    pub name: String,
    /// What this server honestly is right now.
    pub status: McpStatus,
    /// This server's tools, in name order. Populated only when `status` is
    /// [`McpStatus::Ready`] — every other status has no live tool list to report, so this is
    /// empty.
    pub tools: Vec<ToolEntry>,
}

/// One tool a server advertised.
#[derive(Clone, PartialEq, Debug)]
pub struct ToolEntry {
    /// The tool's name, as the server advertised it.
    pub name: String,
    /// The tool's description, as the server advertised it.
    pub description: String,
    /// The tool's `inputSchema`, re-serialized (key order only — mcp.md §2.6) and never
    /// rewritten: no `additionalProperties` injected, no description invented, no `required`
    /// repaired, no validation run.
    pub input_schema: serde_json::Value,
}

/// What one `call` produced (mcp.md §2.5's `mcp_call` row). Total: this is the closest shape
/// §2.5 implies for `call`'s return — `Ok` pairs the server's own content with its own
/// `isError` (a tool that ran and failed is not a transport failure), and `Failed` carries the
/// [`McpStatus`] naming why the call never reached a server well enough to have an opinion at
/// all (Global Constraint 16: a status is a value here, never an `Err`).
#[derive(Clone, PartialEq, Debug)]
pub enum CallOutcome {
    /// The server answered.
    Ok {
        /// The result's content, mapped to text.
        content: String,
        /// The server's own `isError` — `true` means the tool ran and failed, which is a
        /// different fact from the call itself failing (that is `Failed` below).
        is_error: bool,
    },
    /// The call never reached a server well enough to produce a result — a transport,
    /// configuration, or approval state, reported rather than raised.
    Failed(McpStatus),
}

/// The shipped default: honest, total, and reached by every existing `ToolContext`
/// construction site that does not wire a real pool (mcp.md §2.5). `roster` reports zero
/// servers — the only truthful answer when no live pool was ever wired into this session — and
/// `call` reports [`McpStatus::NotConfigured`], the same status a real pool with zero
/// configured servers would report for a call naming a server that does not exist.
pub struct NoMcpServers;

impl McpOperations for NoMcpServers {
    fn roster(&self, _filter: Option<&str>) -> Roster {
        Roster {
            servers: Vec::new(),
        }
    }

    fn call(
        &self,
        _server: &str,
        _tool: &str,
        _args: serde_json::Value,
        _timeout: Duration,
    ) -> CallOutcome {
        CallOutcome::Failed(McpStatus::NotConfigured)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- NoMcpServers is total, on both methods, and allocates no process ----

    #[test]
    fn no_mcp_servers_roster_is_empty_for_no_filter_and_for_any_filter() {
        assert_eq!(
            NoMcpServers.roster(None),
            Roster {
                servers: Vec::new()
            }
        );
        assert_eq!(
            NoMcpServers.roster(Some("anything")),
            Roster {
                servers: Vec::new()
            }
        );
    }

    #[test]
    fn no_mcp_servers_call_reports_not_configured() {
        let outcome = NoMcpServers.call(
            "any-server",
            "any-tool",
            serde_json::json!({"a": 1}),
            Duration::from_secs(1),
        );
        assert_eq!(outcome, CallOutcome::Failed(McpStatus::NotConfigured));
    }

    /// "Total" (Global Constraint 16 of mcp-plan.md): no input drives either method to panic
    /// or to an `Err` — there is no `Err` channel to reach. Empty names, malformed-looking
    /// JSON, and a zero timeout are all just more input to a function with no failure mode of
    /// its own; a process-backed implementation is the only thing that can fail here, and
    /// `NoMcpServers` spawns none — there is no `Command::new`, no socket, and no I/O anywhere
    /// in this type, which is what "allocates no process" means for a type this simple: it is
    /// true by inspection of the two bodies above, and this test exercises the pathological
    /// inputs that would matter if that ever changed.
    #[test]
    fn no_mcp_servers_never_panics_on_pathological_input() {
        let outcome = NoMcpServers.call("", "", serde_json::Value::Null, Duration::ZERO);
        assert_eq!(outcome, CallOutcome::Failed(McpStatus::NotConfigured));

        let roster = NoMcpServers.roster(Some(""));
        assert_eq!(
            roster,
            Roster {
                servers: Vec::new()
            }
        );
    }

    // ---- this crate never names the mcp crate (Global Constraint 9) ----

    #[test]
    fn crate_source_never_names_the_mcp_crate() {
        // A grep-shaped test, mirroring `crates/vcs/src/status.rs`'s
        // `crate_source_contains_no_hashmap`: walk every `.rs` file under this crate's own
        // `src/` and assert none of them names the `mcp` crate as a Rust path (the needle
        // built below). `tools` calls through `McpOperations` only — the real pool lives in
        // `crates/mcp` and the impl over it lives in `server` (mcp.md §1.1, Global
        // Constraint 4/9) — so this crate has no legitimate reason to name that crate, ever.
        //
        // The needle is built by concatenation, deliberately, so this assertion's own source
        // text is not itself a match for the substring it searches for — spelling the crate
        // name in a comment, even split across two string literals as data, would still make
        // this test find itself the moment those literals were written adjacently.
        let needle = ["hephaestus", "_mcp"].concat();

        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders: Vec<String> = Vec::new();
        let mut stack = vec![src_dir];
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir).expect("crate src/ must be readable");
            for entry in entries {
                let entry = entry.expect("directory entry must be readable");
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                let contents =
                    std::fs::read_to_string(&path).expect("source file must be valid UTF-8");
                if contents.contains(&needle) {
                    offenders.push(path.display().to_string());
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "found {needle} in: {offenders:?} — crates/tools/src must never name the mcp \
             crate (Global Constraint 9 of mcp-plan.md, docs/design/mcp.md §1.1)"
        );
    }
}
