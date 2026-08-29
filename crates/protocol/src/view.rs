//! `ContextView`: the serializable projection DTO (docs/design/server-crate.md §5.7).
//!
//! `ModelContext` cannot itself be the wire type: it has no public constructor and no
//! `Deserialize` impl (mechanism 5 of the closed-surface invariant, docs/design/
//! events-crate.md), so no crate downstream of `events` can fabricate a context that isn't a
//! real projection of a log. `ContextView` is a one-way DTO: it can be built FROM a
//! `ModelContext`, and there is deliberately no way back.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use hephaestus_events::{ModelContext, NodeBody, Seq, SurfaceKey, ToolSchemaSnapshot};

/// The projection on the wire.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct ContextView {
    /// The frozen system prompt, or `None` if no preamble has been appended yet.
    pub system_prompt: Option<String>,
    /// The tool schemas advertised alongside the system prompt.
    pub tools: Vec<ToolSchemaSnapshot>,
    /// Every surviving node, sorted ascending by `SurfaceKey`.
    pub nodes: Vec<ContextNodeView>,
    /// Number of `Shadow` events in the log, monotonic (see `ModelContext::replace_generation`).
    pub replace_generation: u32,
}

/// One node on the model-visible surface, as it survives projection.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct ContextNodeView {
    /// This node's coordinate on the model-visible surface.
    pub key: SurfaceKey,
    /// Provenance; resolve with `log/eventsBySeq`.
    pub source: Seq,
    /// `true` when this node came from a `Shadow` rather than directly from the event that
    /// first occupied its coordinate.
    pub shadowed: bool,
    /// This node's content, by role.
    pub body: NodeBody,
}

impl ContextView {
    /// ONE-WAY. Do NOT add `into_model_context` or `TryFrom<ContextView> for ModelContext`:
    /// a `ModelContext` may only come from `events::project`, so a client cannot round-trip a
    /// hand-edited view into something a provider would accept.
    pub fn from_model_context(ctx: &ModelContext) -> Self {
        ContextView {
            system_prompt: ctx.system_prompt().map(|prompt| prompt.0.clone()),
            tools: ctx.tools().to_vec(),
            nodes: ctx
                .nodes()
                .iter()
                .map(|node| ContextNodeView {
                    key: node.key(),
                    source: node.source(),
                    shadowed: node.shadowed(),
                    body: node.body().clone(),
                })
                .collect(),
            replace_generation: ctx.replace_generation(),
        }
    }
}

#[cfg(test)]
mod tests {
    use hephaestus_events::{
        AssistantMessage, ContentBlock, EventBody, EventLog, JournalEvent, Preamble, SessionId,
        StepId, StopReason, SurfaceEvent, SystemPrompt, Timestamp, ToolCallId, ToolCallRef,
        ToolOutcome, ToolResult, UserMessage, UserOrigin, project,
    };

    use super::*;

    fn sample_log() -> EventLog {
        let mut log = EventLog::new(SessionId::new("s1"));
        log.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![
                    ToolSchemaSnapshot {
                        name: "read".to_string(),
                        description: "Reads a file".to_string(),
                        input_schema: serde_json::json!({
                            "type": "object",
                            "properties": {
                                "path": {"type": "string"}
                            },
                            "required": ["path"],
                        }),
                    },
                    ToolSchemaSnapshot {
                        name: "write".to_string(),
                        description: "Writes a file".to_string(),
                        input_schema: serde_json::json!({
                            "type": "object",
                            "properties": {
                                "path": {"type": "string"},
                                "content": {"type": "string"}
                            },
                            "required": ["path", "content"],
                        }),
                    },
                ],
            })),
        )
        .unwrap();
        log.append(
            Timestamp(1),
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("hi")],
            })),
        )
        .unwrap();
        log.append(
            Timestamp(2),
            EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step: StepId::new(0, 0),
                content: vec![ContentBlock::text("ok, reading the file")],
                calls: vec![ToolCallRef {
                    id: ToolCallId::new("t1"),
                    slot: 0,
                    name: "read".to_string(),
                    args: serde_json::json!({"path": "a.txt"}),
                }],
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![],
            })),
        )
        .unwrap();
        log.append(
            Timestamp(3),
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 0,
                name: "read".to_string(),
                args: serde_json::json!({"path": "a.txt"}),
            }),
        )
        .unwrap();
        log.append(
            Timestamp(4),
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 0,
                outcome: ToolOutcome::Ok {
                    content: vec![ContentBlock::text("file contents")],
                },
            })),
        )
        .unwrap();
        log
    }

    #[test]
    fn context_view_mirrors_the_projection() {
        let log = sample_log();
        let context = project(&log);
        let view = ContextView::from_model_context(&context);

        assert_eq!(context.nodes().len(), 3);
        assert_eq!(view.nodes.len(), context.nodes().len());
        assert_eq!(
            view.nodes.iter().map(|n| n.key).collect::<Vec<_>>(),
            context.nodes().iter().map(|n| n.key()).collect::<Vec<_>>()
        );
        assert_eq!(
            view.system_prompt,
            Some("you are a helpful agent".to_string())
        );
        assert_eq!(view.replace_generation, context.replace_generation());
        for (view_node, ctx_node) in view.nodes.iter().zip(context.nodes()) {
            assert_eq!(view_node.source, ctx_node.source());
        }
    }

    #[test]
    fn context_view_round_trips() {
        let log = sample_log();
        let context = project(&log);
        let view = ContextView::from_model_context(&context);

        let json = serde_json::to_string(&view).unwrap();
        let round_tripped: ContextView = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, view);
    }

    /// `tools` had only ever been exercised empty, which proves nothing about the nested
    /// `serde_json::Value` in `input_schema`. `sample_log`'s preamble carries two non-empty
    /// schemas; assert both survive conversion and a JSON round-trip.
    #[test]
    fn context_view_carries_tools() {
        let log = sample_log();
        let context = project(&log);
        let view = ContextView::from_model_context(&context);

        assert_eq!(context.tools().len(), 2);
        assert_eq!(view.tools.len(), 2);
        assert_eq!(view.tools.as_slice(), context.tools());
        for tool in &view.tools {
            assert!(!tool.name.is_empty());
            let schema = tool.input_schema.as_object().expect("object schema");
            assert!(!schema.is_empty(), "input_schema should not be empty");
        }

        let json = serde_json::to_string(&view).unwrap();
        let round_tripped: ContextView = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped.tools, view.tools);
    }

    /// Pins events Task 9's `#[serde(tag = "role", ...)]` shape from the consumer side: a
    /// converted `ContextView`'s JSON must carry the `"role"` tag, not the default
    /// externally-tagged PascalCase shape.
    #[test]
    fn node_bodies_use_the_role_tag() {
        let log = sample_log();
        let context = project(&log);
        let view = ContextView::from_model_context(&context);

        let json = serde_json::to_string(&view).unwrap();
        assert!(json.contains(r#""role":"assistant""#), "{json}");
        assert!(json.contains(r#""role":"tool_result""#), "{json}");
    }
}
