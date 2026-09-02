//! The `McpOperations` adapter over a live `hephaestus_mcp::pool::Pool` (mcp-plan.md Task 11,
//! docs/design/mcp.md §1.1, §2.5, §5.1).
//!
//! This is the crate's `sandboxed.rs`: `crates/core::sandboxed::SandboxedExec` is the only
//! place `hephaestus_sandbox`'s types become `hephaestus_tools`' types, and this module is the
//! identical shape one boundary over — the only place `hephaestus_mcp`'s types become
//! `hephaestus_tools`' types. [`map_server_entry`]/[`map_tool_entry`]/[`map_call_result`] are
//! written as full struct/enum destructures with **no `_` arm**: a field or a variant added to
//! either crate's shape is a compile error here, not a silently-dropped value.
//!
//! `hephaestus_events::McpStatus` itself needs no mapping at all — both `mcp::pool::ServerEntry`
//! and `hephaestus_tools::ServerEntry` carry the identical `events::McpStatus` type (mcp.md
//! §1.1's anti-duplication argument, `EXTERNAL`/`ALLOWED` comments in
//! `scripts/check_boundaries.py`), so it passes through by identity; this module's own
//! `mcp_status_census_is_exhaustive_and_passes_through_unchanged` test still pins that fact
//! against all nine variants, by name, with no `_` arm, so a tenth variant fails to compile
//! here before it could pass through unnoticed.

use std::sync::Arc;
use std::time::Duration;

use hephaestus_core::{CallOutcome, McpOperations, Roster, ServerEntry, ToolEntry};
use hephaestus_mcp::pool::Pool;

/// Wraps `Arc<mcp::Pool>` behind `hephaestus_tools::McpOperations` — the seam `core::Agent`
/// dispatches `mcp_search`/`mcp_call` through (`Agent::set_mcp`). `&self`-only, mirroring
/// `Pool::roster`/`Pool::call`'s own signature: any interior mutability lives in `Pool` itself,
/// never added here.
pub struct McpAdapter {
    pool: Arc<Pool>,
}

impl McpAdapter {
    /// Wraps `pool`. Spawns and contacts nothing on its own — construction is exactly as lazy
    /// as `Pool::new`'s own (mcp.md §5.1).
    #[must_use]
    pub fn new(pool: Arc<Pool>) -> Self {
        McpAdapter { pool }
    }
}

impl McpOperations for McpAdapter {
    fn roster(&self, filter: Option<&str>) -> Roster {
        map_roster(self.pool.roster(filter))
    }

    fn call(
        &self,
        server: &str,
        tool: &str,
        args: serde_json::Value,
        timeout: Duration,
    ) -> CallOutcome {
        map_call_result(self.pool.call(server, tool, args, timeout))
    }
}

/// `mcp::pool::Roster` -> `tools::Roster`, field for field.
fn map_roster(roster: hephaestus_mcp::pool::Roster) -> Roster {
    let hephaestus_mcp::pool::Roster { servers } = roster;
    Roster {
        servers: servers.into_iter().map(map_server_entry).collect(),
    }
}

/// `mcp::pool::ServerEntry` -> `tools::ServerEntry`. Full struct destructure, no `..` — a field
/// added to either side fails to compile here rather than silently vanishing. `status` passes
/// through by identity (this module's own doc comment); `tools` recurses into
/// [`map_tool_entry`].
fn map_server_entry(entry: hephaestus_mcp::pool::ServerEntry) -> ServerEntry {
    let hephaestus_mcp::pool::ServerEntry {
        name,
        status,
        tools,
    } = entry;
    ServerEntry {
        name,
        status,
        tools: tools.into_iter().map(map_tool_entry).collect(),
    }
}

/// `mcp::pool::ToolEntry` -> `tools::ToolEntry`. `tools::ToolEntry::description` is a plain
/// `String` (never `Option`, mcp-plan.md Task 8's own choice) — an absent server-side
/// description becomes an empty string, never an invented one (mcp.md §2.6): this is the one
/// place that presence tag is deliberately dropped, and it is dropped in the direction that
/// loses no information a caller could act on (`mcp_search`'s own renderer already treats an
/// absent and an empty description identically, tools-crate.md's rendering rule).
fn map_tool_entry(entry: hephaestus_mcp::pool::ToolEntry) -> ToolEntry {
    let hephaestus_mcp::pool::ToolEntry {
        name,
        description,
        input_schema,
    } = entry;
    ToolEntry {
        name,
        description: description.unwrap_or_default(),
        input_schema,
    }
}

/// `mcp::pool::CallResult` (`Result<jsonrpc::CallToolResult, McpStatus>`) -> `tools::CallOutcome`.
/// Two arms, no `_`: a third `Result` variant does not exist for this to miss, but the compiler
/// still checks both named ones explicitly rather than folding through a wildcard.
fn map_call_result(result: hephaestus_mcp::pool::CallResult) -> CallOutcome {
    match result {
        Ok(hephaestus_mcp::jsonrpc::CallToolResult { content, is_error }) => CallOutcome::Ok {
            // mcp.md §7: `structuredContent` is deferred, so the whole of what a caller gets is
            // the content re-rendered as its own JSON text — the same choice
            // `jsonrpc::CallToolResult`'s own doc comment already states for this field.
            content: content.to_string(),
            is_error,
        },
        Err(status) => CallOutcome::Failed(status),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{McpFingerprint, McpStage, McpStatus};

    fn tool(name: &str) -> hephaestus_mcp::pool::ToolEntry {
        hephaestus_mcp::pool::ToolEntry {
            name: name.to_string(),
            description: Some("does a thing".to_string()),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    // ---- map_server_entry/map_tool_entry: field for field ----

    #[test]
    fn server_entry_maps_field_for_field() {
        let entry = hephaestus_mcp::pool::ServerEntry {
            name: "docs".to_string(),
            status: McpStatus::Ready {
                tools: 1,
                server_name: "docs-server".to_string(),
                server_version: "1.0".to_string(),
            },
            tools: vec![tool("search")],
        };
        let mapped = map_server_entry(entry);
        assert_eq!(mapped.name, "docs");
        assert_eq!(
            mapped.status,
            McpStatus::Ready {
                tools: 1,
                server_name: "docs-server".to_string(),
                server_version: "1.0".to_string(),
            }
        );
        assert_eq!(mapped.tools.len(), 1);
        assert_eq!(mapped.tools[0].name, "search");
        assert_eq!(mapped.tools[0].description, "does a thing");
    }

    #[test]
    fn tool_entry_with_no_description_maps_to_an_empty_string_not_an_invented_one() {
        let entry = hephaestus_mcp::pool::ToolEntry {
            name: "search".to_string(),
            description: None,
            input_schema: serde_json::json!({}),
        };
        assert_eq!(map_tool_entry(entry).description, "");
    }

    // ---- every McpStatus variant passes through map_server_entry unchanged, exhaustively,
    // no `_` arm: a tenth variant fails to compile here before it could pass through
    // unnoticed ----

    #[test]
    fn mcp_status_census_is_exhaustive_and_passes_through_unchanged() {
        let samples: Vec<McpStatus> = vec![
            McpStatus::Ready {
                tools: 2,
                server_name: "s".to_string(),
                server_version: "1".to_string(),
            },
            McpStatus::NotConfigured,
            McpStatus::Disabled {
                reason: "r".to_string(),
            },
            McpStatus::NotApproved {
                fingerprint: McpFingerprint::new("fp"),
            },
            McpStatus::Unreachable {
                detail: "d".to_string(),
            },
            McpStatus::HandshakeFailed {
                detail: "d".to_string(),
            },
            McpStatus::UnsupportedTransport {
                detail: "d".to_string(),
            },
            McpStatus::ProtocolError {
                detail: "d".to_string(),
            },
            McpStatus::Timeout {
                stage: McpStage::Spawn,
            },
        ];
        assert_eq!(
            samples.len(),
            9,
            "mcp.md §5.2 names nine McpStatus variants"
        );
        for status in samples {
            // Exhaustive, no `_` arm: adding a tenth `McpStatus` variant fails this match at
            // compile time rather than silently falling through.
            match &status {
                McpStatus::Ready { .. }
                | McpStatus::NotConfigured
                | McpStatus::Disabled { .. }
                | McpStatus::NotApproved { .. }
                | McpStatus::Unreachable { .. }
                | McpStatus::HandshakeFailed { .. }
                | McpStatus::UnsupportedTransport { .. }
                | McpStatus::ProtocolError { .. }
                | McpStatus::Timeout { .. } => {}
            }
            let entry = hephaestus_mcp::pool::ServerEntry {
                name: "s".to_string(),
                status: status.clone(),
                tools: vec![],
            };
            assert_eq!(map_server_entry(entry).status, status);
        }
    }

    // ---- map_call_result: Ok and Err ----

    #[test]
    fn call_result_ok_renders_content_as_json_text() {
        let result: hephaestus_mcp::pool::CallResult =
            Ok(hephaestus_mcp::jsonrpc::CallToolResult {
                content: serde_json::json!([{"type": "text", "text": "5"}]),
                is_error: false,
            });
        match map_call_result(result) {
            CallOutcome::Ok { content, is_error } => {
                assert!(!is_error);
                assert_eq!(content, r#"[{"text":"5","type":"text"}]"#);
            }
            other => panic!("expected Ok, got {other:?}"),
        }
    }

    #[test]
    fn call_result_ok_carries_the_servers_own_is_error() {
        let result: hephaestus_mcp::pool::CallResult =
            Ok(hephaestus_mcp::jsonrpc::CallToolResult {
                content: serde_json::json!("boom"),
                is_error: true,
            });
        match map_call_result(result) {
            CallOutcome::Ok { is_error, .. } => assert!(is_error),
            other => panic!("expected Ok, got {other:?}"),
        }
    }

    #[test]
    fn call_result_err_maps_to_failed() {
        let result: hephaestus_mcp::pool::CallResult = Err(McpStatus::Unreachable {
            detail: "no such server".to_string(),
        });
        match map_call_result(result) {
            CallOutcome::Failed(McpStatus::Unreachable { detail }) => {
                assert_eq!(detail, "no such server");
            }
            other => panic!("expected Failed(Unreachable), got {other:?}"),
        }
    }

    // ---- McpAdapter itself: roster/call delegate to the wrapped Pool, through the mapping ----

    #[test]
    fn adapter_roster_reports_configured_but_unreachable_server() {
        let mut config = hephaestus_mcp::config::Config {
            servers: std::collections::BTreeMap::new(),
        };
        config.servers.insert(
            "dead".to_string(),
            Err(McpStatus::Disabled {
                reason: "no command or url".to_string(),
            }),
        );
        let pool = Arc::new(Pool::new(config));
        let adapter = McpAdapter::new(pool);
        let roster = adapter.roster(None);
        assert_eq!(roster.servers.len(), 1);
        assert_eq!(roster.servers[0].name, "dead");
        assert_eq!(
            roster.servers[0].status,
            McpStatus::Disabled {
                reason: "no command or url".to_string(),
            }
        );
    }

    #[test]
    fn adapter_call_on_unconfigured_server_is_total() {
        let config = hephaestus_mcp::config::Config {
            servers: std::collections::BTreeMap::new(),
        };
        let pool = Arc::new(Pool::new(config));
        let adapter = McpAdapter::new(pool);
        let outcome = adapter.call(
            "nope",
            "tool",
            serde_json::json!({}),
            Duration::from_secs(1),
        );
        assert!(matches!(
            outcome,
            CallOutcome::Failed(McpStatus::Unreachable { .. })
        ));
    }
}
