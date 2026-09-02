//! `mcp_search` (docs/design/mcp.md §2.2, §2.5, §2.6, §5.3; docs/plans/mcp-plan.md Task 9): the
//! only place a per-server MCP tool schema ever reaches the model — never the `Preamble`, never
//! the system prompt (mcp.md §2.2's ruling). One call renders up to [`MAX_SEARCH_RESULTS`]
//! ranked matches, each `server · tool · description` followed by the tool's re-serialized
//! `inputSchema` (§2.6: key-order normalization only, never a rewrite), then **always** a
//! footer naming every server the roster call returned, healthy or not (§5.3).
//!
//! **Not yet registered in [`crate::catalog`]** by this file: [`crate::catalog::catalog_with`]
//! is the one place that appends this tool, after the last built-in, when
//! `CatalogFeatures.mcp` is set — `catalog()` itself is untouched (mcp.md §2.5's revised note).

use serde::Deserialize;

use hephaestus_events::{McpStage, McpStatus};

use crate::mcp::{Roster, ServerEntry, ToolEntry};
use crate::schema;
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure, ToolOutput};

/// `mcp_search`: rank every configured server's tools against a free-text query and report a
/// footer of server health alongside them (mcp.md §2.5's table).
pub struct McpSearch;

// ---- Provenance (Global Constraint 10 of mcp-plan.md) ---------------------------------------
//
// `tools` may not depend on `mcp` (`ALLOWED["tools"]` has no `"mcp"` row — mcp.md §1.1); the
// two bounds below are declared here rather than imported, the same duplicated-pair pattern
// `core::config::MAX_MEMORY_BYTES`/`crates/tools/src/tools/memory.rs::MAX_MEMORY_BYTES` already
// lives with (mcp.md §2.6's own comment: "consumed by *reading this comment and choosing the
// same value*"). Both doc comments below are copied **verbatim** from
// `crates/mcp/src/constants.rs`; a task that changes one must change both by hand, because
// `tools` cannot import `mcp`'s copy and `mcp` cannot import `tools`' (neither crate names the
// other — Global Constraint 9). This module's own `every_const_has_a_provenance_comment` test
// (below) is the local half of that discipline, ported from `memory.rs`'s identical mechanism,
// itself ported from `todo.rs`.

/// Upper bound on how many ranked matches this tool renders in one `ToolResult` body (mcp.md
/// §2.6). Mirrors `crates/mcp/src/constants.rs::MAX_SEARCH_RESULTS`.
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. mcp.md §2.6:
/// "Replacement: a measured hit-rate over real catalogs (§13 Q6)." Twenty is enough to cover
/// every server this crate's own fixture set exercises many times over, with no evidence yet
/// that a real catalog needs more (mcp.md §13 Q3 names the same open question from the ranking
/// side: "theatre" against two servers with four tools, worth revisiting the day a catalog is
/// large enough to need it).
pub const MAX_SEARCH_RESULTS: usize = 20;

/// Byte bound on one tool's re-serialized `inputSchema` before this renderer replaces it with
/// an honest byte-count line instead of truncated JSON (mcp.md §2.6, diffs.md §5.6's "a
/// truncated schema is not a schema" reasoning applied to a different format). Mirrors
/// `crates/mcp/src/constants.rs::MAX_TOOL_SCHEMA_BYTES`.
///
/// PROVENANCE: Derived, not invented (mcp.md §2.6's own table): `tools::preview`'s eviction
/// budget already bounds what one `ToolResult` may hold, and 8 KiB sits above every schema in
/// this crate's own fixture set while staying well below the point where one server's single
/// tool schema would crowd out `MAX_SEARCH_RESULTS`'s other nineteen results in the same body.
pub const MAX_TOOL_SCHEMA_BYTES: usize = 8 * 1024;

/// The one line rendered when a `roster` call (filtered or not) returned zero servers — the
/// same fact `crates/mcp/src/config.rs` documents as "`servers.is_empty()` is
/// `McpStatus::NotConfigured`" (mcp.md §5.3's table). It is the **whole body**, not a footer
/// line among search results, because there is nothing else honest to say: no server means no
/// tool could have matched.
const NO_SERVERS_LINE: &str = "No MCP servers are configured. See .mcp.json.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    query: String,
    #[serde(default)]
    server: Option<String>,
}

impl Tool for McpSearch {
    fn name(&self) -> &'static str {
        "mcp_search"
    }

    fn description(&self) -> &'static str {
        "Search the tools exposed by configured MCP servers. Free-text query over tool name \
         and description; call it before mcp_call. Empty query lists everything. Always ends \
         with a status line for every configured server, so a dead or unapproved server is \
         visible even when it matched nothing."
    }

    fn input_schema(&self) -> serde_json::Value {
        schema::object(
            &[
                (
                    "query",
                    schema::string(
                        "Free text matched against tool name and description. Empty matches \
                         everything.",
                    ),
                ),
                (
                    "server",
                    schema::string(
                        "Restrict results to this one configured server. Omit to search every \
                         server.",
                    ),
                ),
            ],
            &["query"],
        )
    }

    fn prompt_snippet(&self) -> &'static str {
        "mcp_search: Search configured MCP servers' tools by free text over name and \
         description. Call this before mcp_call — a schema you have not read yet still fails \
         with the server's own error, but searching first is cheaper. The result always ends \
         with one status line per configured server, even ones the query did not match."
    }

    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolFailure> {
        let args: Args = serde_json::from_value(args)
            .map_err(|e| ToolFailure::invalid_args(format!("mcp_search: {e}")))?;

        let roster = ctx.mcp.roster(args.server.as_deref());

        if roster.servers.is_empty() {
            return Ok(ToolOutput::plain(NO_SERVERS_LINE));
        }

        let matches = ranked_matches(&roster, &args.query);
        let mut sections: Vec<String> = matches
            .into_iter()
            .map(|(server, tool)| render_match(server, tool))
            .collect();

        sections.push(render_footer(&roster));

        Ok(ToolOutput::plain(sections.join("\n\n")))
    }

    fn render_call(&self, args: &serde_json::Value) -> String {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("<invalid args>");
        match args.get("server").and_then(|v| v.as_str()) {
            Some(server) => format!("mcp_search {query:?} on {server}"),
            None => format!("mcp_search {query:?}"),
        }
    }

    fn render_result(&self, _args: &serde_json::Value, result: ResultView<'_>) -> String {
        match result {
            ResultView::Ok { body } | ResultView::Evicted { body, .. } => {
                if body == NO_SERVERS_LINE {
                    return NO_SERVERS_LINE.to_string();
                }
                let count = body
                    .lines()
                    .filter(|line| line.contains(" \u{b7} "))
                    .count();
                format!("{count} result{}", if count == 1 { "" } else { "s" })
            }
            ResultView::Failed { message, .. } => message.to_string(),
            ResultView::Synthetic { message, .. } => message.to_string(),
        }
    }
}

/// One `(server, tool)` match, in ranking order: best tier first, ties broken by server name
/// then tool name (Global Constraint 2 — deterministic, never a `HashMap`), then truncated to
/// [`MAX_SEARCH_RESULTS`].
///
/// **The ranking rule**, stated because nothing else pins it: an empty query matches every tool
/// at one uniform tier (mcp.md §2.5's "empty matches everything"). A non-empty query is
/// substring-matched, case-insensitively, against the tool's own `name` first and its
/// `description` second — an exact case-insensitive name match ranks above a name substring,
/// which ranks above a description substring; a tool matching neither is dropped. This is a
/// simple, total, deterministic rule, not a scored/tokenized search engine — mcp.md §13 Q3 flags
/// the open question of whether it needs to become one, and this is intentionally the cheapest
/// rule that satisfies "substring/token ranking over name+description" until a real catalog
/// shows it is not enough.
fn ranked_matches<'a>(roster: &'a Roster, query: &str) -> Vec<(&'a ServerEntry, &'a ToolEntry)> {
    let query_lower = query.to_lowercase();

    let mut matches: Vec<(u8, &ServerEntry, &ToolEntry)> = Vec::new();
    for server in &roster.servers {
        for tool in &server.tools {
            if let Some(tier) = match_tier(&query_lower, tool) {
                matches.push((tier, server, tool));
            }
        }
    }

    matches.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.name.cmp(&b.1.name))
            .then_with(|| a.2.name.cmp(&b.2.name))
    });
    matches.truncate(MAX_SEARCH_RESULTS);

    matches
        .into_iter()
        .map(|(_, server, tool)| (server, tool))
        .collect()
}

/// Lower is better. `None` means "does not match" and is only possible for a non-empty query.
fn match_tier(query_lower: &str, tool: &ToolEntry) -> Option<u8> {
    if query_lower.is_empty() {
        return Some(3);
    }
    let name_lower = tool.name.to_lowercase();
    if name_lower == *query_lower {
        return Some(0);
    }
    if name_lower.contains(query_lower) {
        return Some(1);
    }
    if tool.description.to_lowercase().contains(query_lower) {
        return Some(2);
    }
    None
}

/// `server · tool · description`, then the re-serialized `inputSchema` — or, over
/// [`MAX_TOOL_SCHEMA_BYTES`], an honest byte-count line instead (mcp.md §2.6; diffs.md §5.6's
/// "never truncated JSON" reasoning). `to_string_pretty` over the stored `Value` is the whole
/// normalization: `serde_json::Map` is `BTreeMap`-backed, so this reorders keys and rewrites
/// nothing else.
fn render_match(server: &ServerEntry, tool: &ToolEntry) -> String {
    let header = format!(
        "{} \u{b7} {} \u{b7} {}",
        server.name, tool.name, tool.description
    );
    let schema_text =
        serde_json::to_string_pretty(&tool.input_schema).unwrap_or_else(|_| "{}".to_string());
    if schema_text.len() > MAX_TOOL_SCHEMA_BYTES {
        format!(
            "{header}\n[schema omitted: {} bytes, over the {MAX_TOOL_SCHEMA_BYTES}-byte limit]",
            schema_text.len()
        )
    } else {
        format!("{header}\n{schema_text}")
    }
}

/// One line per server the roster call returned, in the order it returned them (already name
/// order — mcp.md §2.5's `McpOperations::roster` contract), per mcp.md §5.3's table. Exhaustive
/// over [`McpStatus`], no `_` arm (Global Constraint 17): a new variant is a compile error here.
fn render_footer(roster: &Roster) -> String {
    roster
        .servers
        .iter()
        .map(|server| render_status_line(&server.name, &server.status))
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_status_line(name: &str, status: &McpStatus) -> String {
    match status {
        McpStatus::Ready {
            tools,
            server_name,
            server_version,
        } => format!("{name}: ready ({tools} tools) \u{2014} {server_name} {server_version}"),
        // Structurally unreachable inside a `Roster`: an empty roster (the only honest source
        // of `NotConfigured`, per `crates/mcp/src/config.rs`) never reaches this function at
        // all — `execute` returns `NO_SERVERS_LINE` before `render_footer` is called. Matched
        // anyway because `McpStatus` is closed and Global Constraint 17 forbids a `_` arm; the
        // fallback is the same honest line the whole-body case would have used.
        McpStatus::NotConfigured => NO_SERVERS_LINE.to_string(),
        McpStatus::Disabled { reason } => format!("{name}: disabled \u{2014} {reason}"),
        McpStatus::NotApproved { .. } => format!(
            "{name}: not approved \u{2014} call it to review and approve this server's \
             definition"
        ),
        McpStatus::Unreachable { detail } => format!("{name}: unreachable \u{2014} {detail}"),
        McpStatus::HandshakeFailed { detail } => {
            format!("{name}: handshake failed \u{2014} {detail}")
        }
        McpStatus::UnsupportedTransport { detail } => {
            format!("{name}: unsupported transport \u{2014} {detail}")
        }
        McpStatus::ProtocolError { detail } => format!("{name}: protocol error \u{2014} {detail}"),
        McpStatus::Timeout { stage } => format!("{name}: timed out at {}", stage_label(*stage)),
    }
}

/// Exhaustive over [`McpStage`], no `_` arm (Global Constraint 17). Snake-case, matching
/// `McpStage`'s own `#[serde(rename_all = "snake_case")]` wire form, so the rendered word and
/// the logged word never drift apart.
fn stage_label(stage: McpStage) -> &'static str {
    match stage {
        McpStage::Spawn => "spawn",
        McpStage::Initialize => "initialize",
        McpStage::ListTools => "list_tools",
        McpStage::Call => "call",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::CallOutcome;
    use crate::testutil::{RecordingFs, RecordingMcp, ctx_with_mcp};

    fn tool(name: &str, description: &str) -> ToolEntry {
        ToolEntry {
            name: name.to_string(),
            description: description.to_string(),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn ready(name: &str, tools: Vec<ToolEntry>) -> ServerEntry {
        let count = tools.len() as u32;
        ServerEntry {
            name: name.to_string(),
            status: McpStatus::Ready {
                tools: count,
                server_name: format!("{name}-server"),
                server_version: "1.0.0".to_string(),
            },
            tools,
        }
    }

    // ---- provenance self-test (memory.rs's mechanism, ported) ----

    #[test]
    fn every_const_has_a_provenance_comment() {
        let source = include_str!("mcp_search.rs");
        let lines: Vec<&str> = source.lines().collect();

        let mut constants_checked = 0;
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("pub const") {
                continue;
            }
            constants_checked += 1;

            let mut doc_lines: Vec<&str> = Vec::new();
            let mut cursor = index;
            while cursor > 0 {
                let prev = lines[cursor - 1].trim_start();
                if prev.starts_with("///") {
                    doc_lines.push(prev);
                    cursor -= 1;
                } else {
                    break;
                }
            }

            assert!(
                !doc_lines.is_empty(),
                "constant `{trimmed}` (line {}) has no doc comment at all",
                index + 1
            );
            assert!(
                doc_lines.iter().any(|doc| doc.contains("PROVENANCE:")),
                "constant `{trimmed}` (line {}) has no PROVENANCE: comment",
                index + 1
            );
        }

        assert_eq!(
            constants_checked, 2,
            "expected exactly 2 constants (MAX_SEARCH_RESULTS, MAX_TOOL_SCHEMA_BYTES), found \
             {constants_checked}"
        );
    }

    // ---- NoMcpServers / empty roster ----

    #[test]
    fn no_mcp_servers_produces_the_single_no_servers_line() {
        let recording = RecordingMcp::new(
            Roster { servers: vec![] },
            CallOutcome::Failed(McpStatus::NotConfigured),
        );
        let fs = RecordingFs::new();
        let context = ctx_with_mcp(&fs, &recording);
        let out = McpSearch
            .execute(&context, serde_json::json!({"query": ""}))
            .unwrap();
        assert_eq!(out.body, NO_SERVERS_LINE);
    }

    #[test]
    fn a_filter_matching_no_configured_server_also_yields_the_no_servers_line() {
        let recording = RecordingMcp::new(
            Roster { servers: vec![] },
            CallOutcome::Failed(McpStatus::NotConfigured),
        );
        let fs = RecordingFs::new();
        let context = ctx_with_mcp(&fs, &recording);
        let out = McpSearch
            .execute(
                &context,
                serde_json::json!({"query": "", "server": "does-not-exist"}),
            )
            .unwrap();
        assert_eq!(out.body, NO_SERVERS_LINE);
        assert_eq!(
            recording.roster_calls(),
            vec![Some("does-not-exist".to_string())]
        );
    }

    // ---- footer: one line per server, including ones that matched nothing ----

    #[test]
    fn footer_has_one_line_per_configured_server_matched_or_not() {
        let roster = Roster {
            servers: vec![
                ready("alpha", vec![tool("frobnicate", "does the thing")]),
                ServerEntry {
                    name: "beta".to_string(),
                    status: McpStatus::Unreachable {
                        detail: "connection refused".to_string(),
                    },
                    tools: vec![],
                },
            ],
        };
        let recording = RecordingMcp::new(roster, CallOutcome::Failed(McpStatus::NotConfigured));
        let fs = RecordingFs::new();
        let context = ctx_with_mcp(&fs, &recording);
        let out = McpSearch
            .execute(
                &context,
                serde_json::json!({"query": "nothing-matches-this"}),
            )
            .unwrap();

        assert!(
            out.body
                .contains("alpha: ready (1 tools) \u{2014} alpha-server 1.0.0"),
            "{}",
            out.body
        );
        assert!(
            out.body
                .contains("beta: unreachable \u{2014} connection refused"),
            "{}",
            out.body
        );
    }

    #[test]
    fn every_mcp_status_variant_renders_a_footer_line() {
        let statuses = vec![
            McpStatus::Disabled {
                reason: "disabled by config".to_string(),
            },
            McpStatus::NotApproved {
                fingerprint: hephaestus_events::McpFingerprint::new("abc123"),
            },
            McpStatus::HandshakeFailed {
                detail: "no response".to_string(),
            },
            McpStatus::UnsupportedTransport {
                detail: "text/event-stream".to_string(),
            },
            McpStatus::ProtocolError {
                detail: "bad json".to_string(),
            },
            McpStatus::Timeout {
                stage: McpStage::Call,
            },
        ];

        for status in statuses {
            let line = render_status_line("srv", &status);
            assert!(line.starts_with("srv:"), "{line}");
        }
    }

    // ---- ranking ----

    #[test]
    fn empty_query_matches_every_tool_across_every_server() {
        let roster = Roster {
            servers: vec![
                ready("alpha", vec![tool("a1", "first")]),
                ready("beta", vec![tool("b1", "second")]),
            ],
        };
        let matches = ranked_matches(&roster, "");
        assert_eq!(matches.len(), 2);
    }

    #[test]
    fn exact_name_match_ranks_above_a_substring_match() {
        let roster = Roster {
            servers: vec![ready(
                "alpha",
                vec![
                    tool("search_deep", "an unrelated tool called search deep"),
                    tool("search", "the exact one"),
                ],
            )],
        };
        let matches = ranked_matches(&roster, "search");
        assert_eq!(matches[0].1.name, "search");
        assert_eq!(matches[1].1.name, "search_deep");
    }

    #[test]
    fn a_description_only_match_ranks_below_a_name_match() {
        let roster = Roster {
            servers: vec![ready(
                "alpha",
                vec![
                    tool("other", "mentions widget somewhere in here"),
                    tool("widget", "the tool named for it"),
                ],
            )],
        };
        let matches = ranked_matches(&roster, "widget");
        assert_eq!(matches[0].1.name, "widget");
        assert_eq!(matches[1].1.name, "other");
    }

    #[test]
    fn a_non_matching_query_drops_the_tool_entirely() {
        let roster = Roster {
            servers: vec![ready("alpha", vec![tool("a1", "first")])],
        };
        let matches = ranked_matches(&roster, "zzz-does-not-appear-anywhere");
        assert!(matches.is_empty());
    }

    #[test]
    fn results_beyond_max_search_results_are_truncated() {
        let tools: Vec<ToolEntry> = (0..(MAX_SEARCH_RESULTS + 5))
            .map(|i| tool(&format!("t{i}"), "matches everything"))
            .collect();
        let roster = Roster {
            servers: vec![ready("alpha", tools)],
        };
        let matches = ranked_matches(&roster, "");
        assert_eq!(matches.len(), MAX_SEARCH_RESULTS);
    }

    // ---- schema over budget ----

    #[test]
    fn an_over_budget_schema_renders_a_byte_count_line_with_no_unbalanced_brace() {
        let huge = serde_json::json!({
            "type": "object",
            "properties": {
                "blob": {"type": "string", "description": "x".repeat(MAX_TOOL_SCHEMA_BYTES + 100)}
            }
        });
        let server = ready("alpha", vec![]);
        let entry = ToolEntry {
            name: "big".to_string(),
            description: "has a huge schema".to_string(),
            input_schema: huge,
        };
        let rendered = render_match(&server, &entry);
        assert!(rendered.contains("[schema omitted:"), "{rendered}");
        assert!(rendered.contains("bytes, over the"), "{rendered}");
        assert_eq!(
            rendered.matches('{').count(),
            rendered.matches('}').count(),
            "no unbalanced brace: {rendered}"
        );
    }

    #[test]
    fn an_under_budget_schema_is_rendered_in_full() {
        let server = ready("alpha", vec![]);
        let entry = tool("small", "has a small schema");
        let rendered = render_match(&server, &entry);
        assert!(rendered.contains("\"type\": \"object\""), "{rendered}");
        assert!(!rendered.contains("[schema omitted:"), "{rendered}");
    }

    // ---- render_* never panic on malformed args ----

    #[test]
    fn render_call_does_not_panic_on_malformed_args() {
        assert!(!McpSearch.render_call(&serde_json::json!({})).is_empty());
        assert!(!McpSearch.render_call(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn render_result_does_not_panic_on_any_view() {
        assert!(
            !McpSearch
                .render_result(&serde_json::json!({}), ResultView::Ok { body: "" })
                .is_empty()
        );
        assert!(
            !McpSearch
                .render_result(
                    &serde_json::json!({}),
                    ResultView::Failed {
                        class: hephaestus_events::ErrorClass::ToolFailure,
                        message: "boom",
                    }
                )
                .is_empty()
        );
    }
}
