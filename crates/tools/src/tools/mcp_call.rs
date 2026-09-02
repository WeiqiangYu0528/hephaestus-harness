//! `mcp_call` (docs/design/mcp.md §2.5, §5.2; docs/plans/mcp-plan.md Task 9): invoke one tool on
//! one configured MCP server. `is_error: true` becomes `ToolFailure::failed` carrying the
//! server's own message verbatim (tools-crate.md §8's "the tool ran and could not do the job");
//! a transport-level [`McpStatus`] becomes `ToolFailure::failed` carrying that status's own
//! detail. **No cap on the success body** (design.md 3.4) — `core::eviction` handles an
//! oversized result exactly as it handles an oversized `bash`, so this file sets none.
//!
//! **Not yet registered in [`crate::catalog`]** by this file: [`crate::catalog::catalog_with`]
//! is the one place that appends this tool, after `mcp_search`, when `CatalogFeatures.mcp` is
//! set — `catalog()` itself is untouched (mcp.md §2.5's revised note).

use std::time::Duration;

use serde::Deserialize;

use hephaestus_events::{McpStage, McpStatus};

use crate::mcp::CallOutcome;
use crate::schema;
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure, ToolOutput};

/// `mcp_call`: `server` + `tool` + `args`, dispatched through [`crate::mcp::McpOperations`]
/// (mcp.md §2.5's table).
pub struct McpCall;

// ---- Provenance (Global Constraint 10 of mcp-plan.md) ---------------------------------------
//
// `tools` may not depend on `mcp` (`ALLOWED["tools"]` has no `"mcp"` row — mcp.md §1.1), so this
// tool's own call-timeout budget is a duplicated pair with `crates/mcp/src/constants.rs::
// MCP_CALL_TIMEOUT`, the same `MAX_MEMORY_BYTES`/`MAX_MEMORY_ENTRIES` pattern
// `crates/tools/src/tools/memory.rs` already lives with — copied here because `McpOperations::
// call`'s `timeout` argument (mcp.md §2.5) has to come from *somewhere* on this side of the
// boundary, and `mcp`'s own budget is the one value worth mirroring rather than inventing a
// second one. A task that changes one must change both by hand.

/// How long this tool waits for one `tools/call` round trip before giving up on it as the
/// caller's own timeout budget (mcp.md §2.5, `ToolContext::exec_timeout`'s own precedent for a
/// per-call budget chosen outside the seam). Mirrors
/// `crates/mcp/src/constants.rs::MCP_CALL_TIMEOUT`.
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up, same standing
/// as `crates/mcp/src/constants.rs::MCP_CALL_TIMEOUT` and for the same reason (mcp.md §13 Q6),
/// including the same deliberately-generous margin against this dev environment's own build
/// contention. Numerically identical (20s) by construction — see this module's doc comment.
const MCP_CALL_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    server: String,
    tool: String,
    args: serde_json::Value,
}

impl Tool for McpCall {
    fn name(&self) -> &'static str {
        "mcp_call"
    }

    fn description(&self) -> &'static str {
        "Call one tool on one configured MCP server. Look the tool up with mcp_search first to \
         read its schema; calling one you have not searched for still works, but a malformed \
         args object comes back as the server's own error rather than a schema you could have \
         checked first."
    }

    fn input_schema(&self) -> serde_json::Value {
        // `schema::object` never attaches a top-level `description` to its own output — every
        // other call site uses it as a *whole* schema, never as one property's value — so this
        // one property (a nested object) gets its description spliced in by hand rather than
        // through a combinator this crate's other five tools have never needed.
        let mut args_property = schema::object(&[], &[]);
        args_property["description"] = serde_json::json!(
            "The tool call's arguments, matching the shape of the tool's own inputSchema (read \
             it with mcp_search first)."
        );

        schema::object(
            &[
                (
                    "server",
                    schema::string(
                        "The configured MCP server's name, exactly as mcp_search reported it.",
                    ),
                ),
                (
                    "tool",
                    schema::string(
                        "The tool's name on that server, exactly as mcp_search reported it.",
                    ),
                ),
                ("args", args_property),
            ],
            &["server", "tool", "args"],
        )
    }

    fn prompt_snippet(&self) -> &'static str {
        "mcp_call: Call one tool on one configured MCP server, by server name and tool name — \
         look them up with mcp_search first. args is whatever object that tool's inputSchema \
         describes. A tool that runs and fails reports the server's own error message; a server \
         that cannot be reached reports why."
    }

    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolFailure> {
        let args: Args = serde_json::from_value(args)
            .map_err(|e| ToolFailure::invalid_args(format!("mcp_call: {e}")))?;

        if !args.args.is_object() {
            return Err(ToolFailure::invalid_args(
                "mcp_call: args must be a JSON object",
            ));
        }

        let outcome = ctx
            .mcp
            .call(&args.server, &args.tool, args.args, MCP_CALL_TIMEOUT);

        match outcome {
            CallOutcome::Ok {
                content,
                is_error: false,
            } => Ok(ToolOutput::plain(content)),
            // "The tool ran and could not do the job" (tools-crate.md §8) — the server's own
            // message, verbatim, never rewrapped or prefixed.
            CallOutcome::Ok {
                content,
                is_error: true,
            } => Err(ToolFailure::failed(content)),
            CallOutcome::Failed(status) => Err(ToolFailure::failed(status_detail(&status))),
        }
    }

    fn render_call(&self, args: &serde_json::Value) -> String {
        let server = args
            .get("server")
            .and_then(|v| v.as_str())
            .unwrap_or("<invalid args>");
        let tool = args
            .get("tool")
            .and_then(|v| v.as_str())
            .unwrap_or("<invalid args>");
        format!("mcp_call {server}::{tool}")
    }

    fn render_result(&self, _args: &serde_json::Value, result: ResultView<'_>) -> String {
        match result {
            ResultView::Ok { body } => format!("{} chars", body.chars().count()),
            ResultView::Failed { message, .. } => message.to_string(),
            ResultView::Synthetic { message, .. } => message.to_string(),
            ResultView::Evicted { body, .. } => format!("{} chars", body.chars().count()),
        }
    }
}

/// One honest message per [`McpStatus`] variant (mcp.md §5.2's closed set), for the
/// `ToolFailure::failed` a transport-level status becomes (mcp-plan.md Task 9: "a transport
/// `McpStatus` becomes `ToolFailure::failed` carrying the status's own `detail`"). Exhaustive,
/// no `_` arm (Global Constraint 17): a new variant is a compile error here, not a silent
/// catch-all. `NotConfigured` has no `detail` field to carry, so it gets the same prose
/// `mcp_search`'s whole-body line uses; every other variant either has a `detail` (passed
/// through verbatim) or a small, named field (`reason`, `fingerprint`, `stage`) rendered
/// honestly in its place.
fn status_detail(status: &McpStatus) -> String {
    match status {
        McpStatus::Ready { .. } => {
            // Structurally unreachable: `call` only produces `Failed` for a status that
            // prevented the call from reaching a server (mcp.md §2.5's `CallOutcome`) — a
            // `Ready` server is exactly the case that instead produces `CallOutcome::Ok`.
            // Matched anyway because `McpStatus` is closed (Global Constraint 17); the fallback
            // names the contradiction rather than fabricating a plausible-looking detail.
            "server reported ready, but the call still failed to reach it".to_string()
        }
        McpStatus::NotConfigured => "no MCP servers are configured".to_string(),
        McpStatus::Disabled { reason } => format!("disabled \u{2014} {reason}"),
        McpStatus::NotApproved { .. } => {
            "not approved \u{2014} call mcp_search to review and approve this server's \
             definition"
                .to_string()
        }
        McpStatus::Unreachable { detail } => detail.clone(),
        McpStatus::HandshakeFailed { detail } => detail.clone(),
        McpStatus::UnsupportedTransport { detail } => detail.clone(),
        McpStatus::ProtocolError { detail } => detail.clone(),
        McpStatus::Timeout { stage } => format!("timed out at {}", stage_label(*stage)),
    }
}

/// Exhaustive over [`McpStage`], no `_` arm (Global Constraint 17). Matches
/// `crate::tools::mcp_search::stage_label`'s own choice: snake_case, mirroring `McpStage`'s
/// `#[serde(rename_all = "snake_case")]` wire form.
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
    use crate::mcp::Roster;
    use crate::testutil::{RecordingFs, RecordingMcp, ctx_with_mcp};

    fn recording(outcome: CallOutcome) -> RecordingMcp {
        RecordingMcp::new(Roster { servers: vec![] }, outcome)
    }

    #[test]
    fn is_error_true_maps_to_a_failed_tool_failure_carrying_the_message_verbatim() {
        let fs = RecordingFs::new();
        let recording = recording(CallOutcome::Ok {
            content: "the server's own error text".to_string(),
            is_error: true,
        });
        let context = ctx_with_mcp(&fs, &recording);

        let err = McpCall
            .execute(
                &context,
                serde_json::json!({"server": "s", "tool": "t", "args": {}}),
            )
            .unwrap_err();

        assert_eq!(err.message(), "the server's own error text");
        assert_eq!(err.class(), hephaestus_events::ErrorClass::ToolFailure);
    }

    #[test]
    fn a_healthy_result_maps_to_ok_with_the_content_verbatim() {
        let fs = RecordingFs::new();
        let recording = recording(CallOutcome::Ok {
            content: "healthy result".to_string(),
            is_error: false,
        });
        let context = ctx_with_mcp(&fs, &recording);

        let out = McpCall
            .execute(
                &context,
                serde_json::json!({"server": "s", "tool": "t", "args": {"a": 1}}),
            )
            .unwrap();

        assert_eq!(out.body, "healthy result");
    }

    #[test]
    fn a_transport_failure_carries_the_status_detail() {
        let fs = RecordingFs::new();
        let recording = recording(CallOutcome::Failed(McpStatus::Unreachable {
            detail: "connection refused".to_string(),
        }));
        let context = ctx_with_mcp(&fs, &recording);

        let err = McpCall
            .execute(
                &context,
                serde_json::json!({"server": "s", "tool": "t", "args": {}}),
            )
            .unwrap_err();

        assert_eq!(err.message(), "connection refused");
    }

    #[test]
    fn every_mcp_status_variant_produces_a_non_empty_detail() {
        let statuses = vec![
            McpStatus::Ready {
                tools: 1,
                server_name: "s".to_string(),
                server_version: "1".to_string(),
            },
            McpStatus::NotConfigured,
            McpStatus::Disabled {
                reason: "off".to_string(),
            },
            McpStatus::NotApproved {
                fingerprint: hephaestus_events::McpFingerprint::new("abc"),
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
        for status in statuses {
            assert!(!status_detail(&status).is_empty());
        }
    }

    #[test]
    fn the_seam_receives_the_declared_timeout_and_the_exact_server_tool_and_args() {
        let fs = RecordingFs::new();
        let recording = recording(CallOutcome::Ok {
            content: "ok".to_string(),
            is_error: false,
        });
        let context = ctx_with_mcp(&fs, &recording);

        McpCall
            .execute(
                &context,
                serde_json::json!({"server": "srv", "tool": "tl", "args": {"x": 1}}),
            )
            .unwrap();

        assert_eq!(
            recording.call_calls(),
            vec![(
                "srv".to_string(),
                "tl".to_string(),
                serde_json::json!({"x": 1}),
                MCP_CALL_TIMEOUT,
            )]
        );
    }

    #[test]
    fn a_non_object_args_is_rejected_before_reaching_the_seam() {
        let fs = RecordingFs::new();
        let recording = recording(CallOutcome::Ok {
            content: "unused".to_string(),
            is_error: false,
        });
        let context = ctx_with_mcp(&fs, &recording);

        let err = McpCall
            .execute(
                &context,
                serde_json::json!({"server": "s", "tool": "t", "args": "not an object"}),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(recording.call_calls().is_empty());
    }

    // ---- render_* never panic on malformed args ----

    #[test]
    fn render_call_does_not_panic_on_malformed_args() {
        assert!(!McpCall.render_call(&serde_json::json!({})).is_empty());
        assert!(!McpCall.render_call(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn render_call_formats_server_and_tool() {
        assert_eq!(
            McpCall.render_call(&serde_json::json!({"server": "srv", "tool": "tl"})),
            "mcp_call srv::tl"
        );
    }

    #[test]
    fn render_result_does_not_panic_on_any_view() {
        assert!(
            !McpCall
                .render_result(&serde_json::json!({}), ResultView::Ok { body: "" })
                .is_empty()
        );
        assert!(
            !McpCall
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
