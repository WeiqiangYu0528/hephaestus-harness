//! The closed surface: the five event bodies that may put bytes in front of the model.
//!
//! Surface coordinates are *derived* from typed identity — `SurfaceEvent::op()` computes
//! them — so nothing can be misplaced. `Shadow` is the sole exception: for it, the
//! operation itself is the payload.

use serde::{Deserialize, Serialize};

use crate::content::{ContentBlock, ErrorClass, SystemPrompt, ToolSchemaSnapshot};
use crate::ids::{Seq, StepId, ToolCallId};
use crate::surface_key::{Lane, SurfaceKey, SurfaceOp, SurfaceRange};

mod sealed {
    /// Implemented only for the five surface payloads in this module. Prevents any
    /// downstream type from posing as a surface payload.
    ///
    /// Not yet bounded on anything within this task — later tasks constrain generic
    /// helpers on it. `allow(dead_code)` documents that this is deliberate, not an
    /// unused leftover.
    #[allow(dead_code)]
    pub trait SurfacePayload {}
}

/// THE CLOSED SET. Adding a variant extends what the model can see and requires updating
/// `NAMES`, `VARIANTS`, `kind()`, `op()`, the census test, and docs/design/events-crate.md
/// §3.1 in the same change. Deliberately NOT `#[non_exhaustive]`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SurfaceEvent {
    /// The frozen system prompt and tool schemas, appended once at session start.
    Preamble(Preamble),
    /// A message from the human, or one synthesized on their behalf.
    UserMessage(UserMessage),
    /// The model's own turn: its content and the tool calls it issued.
    AssistantMessage(AssistantMessage),
    /// The outcome of one tool call, paired to it by `ToolCallId`.
    ToolResult(ToolResult),
    /// A shadowing operation: a compaction replace or a single-node supersede.
    Shadow(Shadow),
}

impl SurfaceEvent {
    /// The number of members in the closed set.
    pub const VARIANTS: usize = 5;

    /// The wire discriminant of every member, in declaration order.
    pub const NAMES: [&'static str; Self::VARIANTS] = [
        "preamble",
        "user_message",
        "assistant_message",
        "tool_result",
        "shadow",
    ];

    /// The wire discriminant of this value. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str {
        match self {
            SurfaceEvent::Preamble(_) => "preamble",
            SurfaceEvent::UserMessage(_) => "user_message",
            SurfaceEvent::AssistantMessage(_) => "assistant_message",
            SurfaceEvent::ToolResult(_) => "tool_result",
            SurfaceEvent::Shadow(_) => "shadow",
        }
    }

    /// Derived surface placement. Only `Shadow` reads a stored op.
    pub fn op(&self) -> SurfaceOp {
        match self {
            SurfaceEvent::Preamble(_) => SurfaceOp::Append {
                at: SurfaceKey::Preamble,
            },
            SurfaceEvent::UserMessage(m) => SurfaceOp::Append {
                at: SurfaceKey::node(m.step, Lane::Prelude, m.slot),
            },
            SurfaceEvent::AssistantMessage(m) => SurfaceOp::Append {
                at: SurfaceKey::node(m.step, Lane::Assistant, 0),
            },
            SurfaceEvent::ToolResult(r) => SurfaceOp::Append {
                at: SurfaceKey::node(r.step, Lane::Results, r.slot),
            },
            SurfaceEvent::Shadow(s) => s.op.as_surface_op(),
        }
    }

    /// `None` for `Preamble`; for `Shadow`, the `from` step of a `Replace` or the
    /// target's step.
    pub fn step(&self) -> Option<StepId> {
        match self {
            SurfaceEvent::Preamble(_) => None,
            SurfaceEvent::UserMessage(m) => Some(m.step),
            SurfaceEvent::AssistantMessage(m) => Some(m.step),
            SurfaceEvent::ToolResult(r) => Some(r.step),
            SurfaceEvent::Shadow(s) => match &s.op {
                ShadowOp::Replace { range } => Some(range.first_step()),
                ShadowOp::Supersede { target } => target.step(),
            },
        }
    }
}

/// The frozen system prompt and the tool schemas advertised alongside it. Exists so a
/// session's cache prefix is recorded exactly once, verbatim.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Preamble {
    /// The system prompt, opaque to `events`.
    pub system_prompt: SystemPrompt,
    /// The tool schemas advertised to the provider alongside the system prompt.
    pub tools: Vec<ToolSchemaSnapshot>,
}

impl sealed::SurfacePayload for Preamble {}

/// A message attributed to the human, or synthesized on their behalf. Exists so every
/// origin of user-visible input — typed, steered, follow-up, injected instructions, or
/// synthetic — is recorded uniformly.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct UserMessage {
    /// The step this message belongs to.
    pub step: StepId,
    /// Position within the step's `Prelude` lane.
    pub slot: u16,
    /// Where this message came from.
    pub origin: UserOrigin,
    /// The message content.
    pub content: Vec<ContentBlock>,
}

impl sealed::SurfacePayload for UserMessage {}

/// Where a `UserMessage` came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserOrigin {
    /// Typed directly by the human.
    Human,
    /// Submitted while the assistant was mid-turn.
    Steer,
    /// A follow-up the human sent after a turn completed.
    FollowUp,
    /// Injected project-level instructions, not typed by the human in the moment.
    ProjectInstructions,
    /// Generated by the harness itself, attributed to no human keystroke.
    Synthetic,
}

/// The model's own turn: its content and the tool calls it issued. Exists so the
/// assistant's output is recorded exactly as produced, once per step.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct AssistantMessage {
    /// The step this message belongs to.
    pub step: StepId,
    /// The assistant's content for this step.
    pub content: Vec<ContentBlock>,
    /// Model order; defines this step's `Results` slots. Invariant: `calls[i].slot == i
    /// as u16`.
    pub calls: Vec<ToolCallRef>,
    /// Why the model stopped generating.
    pub stop_reason: StopReason,
    /// Exactly which `StreamDelta` events assembled this message. May be empty.
    pub source_deltas: Vec<Seq>,
}

impl sealed::SurfacePayload for AssistantMessage {}

/// One tool call as issued by the model, referenced (not owned) by the assistant message
/// that produced it.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ToolCallRef {
    /// Identifies this call, correlating it with its eventual `ToolResult`.
    pub id: ToolCallId,
    /// Position within the step's `Results` lane; matches this call's index in `calls`.
    pub slot: u16,
    /// The tool's name, as issued by the model.
    pub name: String,
    /// The tool's arguments, opaque to `events`.
    pub args: serde_json::Value,
}

/// Why the model stopped generating.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The model finished its turn normally.
    EndTurn,
    /// The model stopped to invoke one or more tools.
    ToolUse,
    /// The model hit its output token limit.
    MaxTokens,
    /// The model hit a caller-supplied stop sequence.
    StopSequence,
    /// The provider refused to continue generating.
    Refusal,
    /// Generation was aborted before the model finished.
    Aborted,
    /// Generation ended due to an error.
    Error,
}

/// The outcome of one tool call, paired to it by `ToolCallId`. Exists so every issued
/// call — including ones that never ran — has a matching result on the surface.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ToolResult {
    /// The call this result answers.
    pub call: ToolCallId,
    /// The step this result belongs to.
    pub step: StepId,
    /// Position within the step's `Results` lane; matches the paired call's slot.
    pub slot: u16,
    /// What happened when the call was (or wasn't) run.
    pub outcome: ToolOutcome,
}

impl sealed::SurfacePayload for ToolResult {}

impl ToolResult {
    /// `true` for `Failed` and `Synthetic` — what the provider renders as an error
    /// result.
    pub fn is_error(&self) -> bool {
        matches!(
            self.outcome,
            ToolOutcome::Failed { .. } | ToolOutcome::Synthetic { .. }
        )
    }
}

/// What happened when a tool call was (or wasn't) run.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolOutcome {
    /// The tool ran and returned content.
    Ok {
        /// The tool's output.
        content: Vec<ContentBlock>,
    },
    /// The tool ran and failed.
    Failed {
        /// How the failure is classified.
        class: ErrorClass,
        /// A human-readable description of the failure.
        message: String,
    },
    /// The tool never ran. Exists so a skipped call still has a paired result
    /// (docs/design.md 2.4).
    Synthetic {
        /// Why the tool never ran.
        reason: SyntheticReason,
        /// A human-readable description.
        message: String,
    },
}

/// Why a tool call never ran.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyntheticReason {
    /// The user steered the conversation away before the call could run.
    SteeredAway,
    /// The session was aborted before the call could run.
    Aborted,
    /// A human or policy denied the call.
    Denied,
    /// Approval for the call was not granted in time.
    ApprovalTimeout,
}

/// A shadowing operation: a compaction replace or a single-node supersede. Exists so
/// pruning, summarization, and output eviction leave an auditable record instead of
/// silently rewriting history.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Shadow {
    /// The shadowing operation itself: the payload of this event.
    pub op: ShadowOp,
    /// What replaces the shadowed content, if anything renders in its place.
    pub replacement: ShadowReplacement,
    /// Why this shadow happened.
    pub cause: ShadowCause,
}

impl sealed::SurfacePayload for Shadow {}

/// The shadowing operation: which prior surface content is affected, and how.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShadowOp {
    /// Replaces a whole-step range of prior nodes (compaction).
    Replace {
        /// The steps being replaced.
        range: SurfaceRange,
    },
    /// Marks a single prior node as superseded.
    Supersede {
        /// The node being superseded.
        target: SurfaceKey,
    },
}

impl ShadowOp {
    /// Widening conversion to the general op.
    pub fn as_surface_op(&self) -> SurfaceOp {
        match self {
            ShadowOp::Replace { range } => SurfaceOp::Replace { range: *range },
            ShadowOp::Supersede { target } => SurfaceOp::Supersede { target: *target },
        }
    }
}

/// What renders in place of shadowed content, if anything.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum ShadowReplacement {
    /// Replaces shadowed content with a summarizing user-attributed message.
    User {
        /// The replacement content.
        content: Vec<ContentBlock>,
    },
    /// Replaces a shadowed tool result. Required when superseding a `Lane::Results`
    /// slot, so eviction cannot break pairing.
    ToolResult {
        /// The call the replaced result belongs to.
        call: ToolCallId,
        /// The replacement content.
        content: Vec<ContentBlock>,
    },
}

/// Why a shadow happened.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "cause", rename_all = "snake_case")]
pub enum ShadowCause {
    /// Old steps were pruned to reclaim context space.
    Pruning {
        /// How many nodes were pruned.
        nodes_pruned: u32,
    },
    /// Old steps were summarized to reclaim context space.
    Summary {
        /// The model used to produce the summary.
        model: String,
        /// Token count of the shadowed content before summarization.
        tokens_before: u64,
        /// Token count of the replacement after summarization.
        tokens_after: u64,
    },
    /// A tool's output was too large and was evicted from the live surface.
    OversizedOutput {
        /// Where the full output was persisted.
        path: String,
        /// Size of the evicted output, in bytes.
        bytes: u64,
        /// Size of the evicted output, in tokens.
        tokens: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_preamble() -> SurfaceEvent {
        SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt("you are a helpful agent".to_string()),
            tools: vec![],
        })
    }

    fn sample_user_message() -> SurfaceEvent {
        SurfaceEvent::UserMessage(UserMessage {
            step: StepId::new(0, 0),
            slot: 0,
            origin: UserOrigin::Human,
            content: vec![ContentBlock::text("hi")],
        })
    }

    fn sample_assistant_message() -> SurfaceEvent {
        SurfaceEvent::AssistantMessage(AssistantMessage {
            step: StepId::new(0, 0),
            content: vec![ContentBlock::text("ok")],
            calls: vec![],
            stop_reason: StopReason::EndTurn,
            source_deltas: vec![],
        })
    }

    fn sample_tool_result() -> SurfaceEvent {
        SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new("t1"),
            step: StepId::new(0, 0),
            slot: 0,
            outcome: ToolOutcome::Ok { content: vec![] },
        })
    }

    fn sample_shadow() -> SurfaceEvent {
        SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Supersede {
                target: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
            },
            replacement: ShadowReplacement::ToolResult {
                call: ToolCallId::new("t1"),
                content: vec![ContentBlock::text("evicted")],
            },
            cause: ShadowCause::OversizedOutput {
                path: "/tmp/out".to_string(),
                bytes: 1024,
                tokens: 256,
            },
        })
    }

    // Changing this test means changing what the model can see. Update
    // docs/design/events-crate.md §3.1 in the same commit.
    #[test]
    fn surface_set_is_closed() {
        assert_eq!(SurfaceEvent::VARIANTS, 5);
        assert_eq!(
            SurfaceEvent::NAMES,
            [
                "preamble",
                "user_message",
                "assistant_message",
                "tool_result",
                "shadow"
            ]
        );

        // Exhaustive match, no `_` arm: adding a sixth variant is a compile error here,
        // so the census can't go stale silently.
        let event = sample_preamble();
        match &event {
            SurfaceEvent::Preamble(_) => "preamble",
            SurfaceEvent::UserMessage(_) => "user_message",
            SurfaceEvent::AssistantMessage(_) => "assistant_message",
            SurfaceEvent::ToolResult(_) => "tool_result",
            SurfaceEvent::Shadow(_) => "shadow",
        };
    }

    #[test]
    fn kind_matches_names() {
        let values = [
            sample_preamble(),
            sample_user_message(),
            sample_assistant_message(),
            sample_tool_result(),
            sample_shadow(),
        ];
        let kinds: Vec<&'static str> = values.iter().map(SurfaceEvent::kind).collect();
        assert_eq!(kinds, SurfaceEvent::NAMES);
    }

    #[test]
    fn preamble_lands_on_the_preamble_key() {
        assert_eq!(
            sample_preamble().op(),
            SurfaceOp::Append {
                at: SurfaceKey::Preamble
            }
        );
    }

    #[test]
    fn tool_result_lands_in_its_slot() {
        let event = SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new("t1"),
            step: StepId::new(0, 0),
            slot: 1,
            outcome: ToolOutcome::Ok { content: vec![] },
        });
        assert_eq!(
            event.op().key(),
            SurfaceKey::Node {
                step: StepId::new(0, 0),
                lane: Lane::Results,
                slot: 1,
            }
        );
    }

    #[test]
    fn assistant_always_takes_slot_zero() {
        let a = SurfaceEvent::AssistantMessage(AssistantMessage {
            step: StepId::new(0, 0),
            content: vec![ContentBlock::text("a")],
            calls: vec![],
            stop_reason: StopReason::EndTurn,
            source_deltas: vec![],
        });
        let b = SurfaceEvent::AssistantMessage(AssistantMessage {
            step: StepId::new(0, 0),
            content: vec![ContentBlock::text("b")],
            calls: vec![ToolCallRef {
                id: ToolCallId::new("t1"),
                slot: 0,
                name: "read".to_string(),
                args: serde_json::json!({}),
            }],
            stop_reason: StopReason::ToolUse,
            source_deltas: vec![],
        });
        let expected = SurfaceKey::Node {
            step: StepId::new(0, 0),
            lane: Lane::Assistant,
            slot: 0,
        };
        assert_eq!(a.op().key(), expected);
        assert_eq!(b.op().key(), expected);
    }

    #[test]
    fn user_message_lands_in_the_prelude() {
        let event = SurfaceEvent::UserMessage(UserMessage {
            step: StepId::new(0, 0),
            slot: 2,
            origin: UserOrigin::Human,
            content: vec![ContentBlock::text("hi")],
        });
        assert_eq!(
            event.op().key(),
            SurfaceKey::Node {
                step: StepId::new(0, 0),
                lane: Lane::Prelude,
                slot: 2,
            }
        );
    }

    #[test]
    fn shadow_op_is_the_payload() {
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let replace = SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Replace { range },
            replacement: ShadowReplacement::User {
                content: vec![ContentBlock::text("summary")],
            },
            cause: ShadowCause::Pruning { nodes_pruned: 4 },
        });
        assert_eq!(replace.op(), SurfaceOp::Replace { range });
        assert_eq!(
            replace.op().key(),
            SurfaceKey::Node {
                step: StepId::new(0, 0),
                lane: Lane::Prelude,
                slot: 0,
            }
        );

        let target = SurfaceKey::node(StepId::new(0, 0), Lane::Results, 3);
        let supersede = SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Supersede { target },
            replacement: ShadowReplacement::ToolResult {
                call: ToolCallId::new("t1"),
                content: vec![ContentBlock::text("evicted")],
            },
            cause: ShadowCause::OversizedOutput {
                path: "/tmp/out".to_string(),
                bytes: 1,
                tokens: 1,
            },
        });
        assert_eq!(supersede.op().key(), target);
    }

    #[test]
    fn every_variant_round_trips() {
        let preamble = SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt("sys".to_string()),
            tools: vec![
                ToolSchemaSnapshot {
                    name: "read_file".to_string(),
                    description: "reads a file".to_string(),
                    input_schema: serde_json::json!({
                        "type": "object",
                        "properties": {"path": {"type": "string"}}
                    }),
                },
                ToolSchemaSnapshot {
                    name: "write_file".to_string(),
                    description: "writes a file".to_string(),
                    input_schema: serde_json::json!({
                        "type": "object",
                        "properties": {"path": {"type": "string"}}
                    }),
                },
            ],
        });

        let user_message = SurfaceEvent::UserMessage(UserMessage {
            step: StepId::new(0, 0),
            slot: 0,
            origin: UserOrigin::Steer,
            content: vec![ContentBlock::text("hold on")],
        });

        let assistant = SurfaceEvent::AssistantMessage(AssistantMessage {
            step: StepId::new(0, 0),
            content: vec![ContentBlock::text("working on it")],
            calls: vec![
                ToolCallRef {
                    id: ToolCallId::new("t1"),
                    slot: 0,
                    name: "read_file".to_string(),
                    args: serde_json::json!({"path": "a.txt"}),
                },
                ToolCallRef {
                    id: ToolCallId::new("t2"),
                    slot: 1,
                    name: "write_file".to_string(),
                    args: serde_json::json!({"path": "b.txt"}),
                },
            ],
            stop_reason: StopReason::ToolUse,
            source_deltas: vec![Seq(7), Seq(8)],
        });

        let tool_results = [
            SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 0,
                outcome: ToolOutcome::Ok {
                    content: vec![ContentBlock::text("done")],
                },
            }),
            SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new("t2"),
                step: StepId::new(0, 0),
                slot: 1,
                outcome: ToolOutcome::Failed {
                    class: ErrorClass::ToolFailure,
                    message: "boom".to_string(),
                },
            }),
            SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new("t3"),
                step: StepId::new(0, 0),
                slot: 2,
                outcome: ToolOutcome::Synthetic {
                    reason: SyntheticReason::Denied,
                    message: "not approved".to_string(),
                },
            }),
        ];

        let shadows = [
            SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Replace {
                    range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 2)).unwrap(),
                },
                replacement: ShadowReplacement::User {
                    content: vec![ContentBlock::text("summary")],
                },
                cause: ShadowCause::Pruning { nodes_pruned: 3 },
            }),
            SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Replace {
                    range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 2)).unwrap(),
                },
                replacement: ShadowReplacement::User {
                    content: vec![ContentBlock::text("summary")],
                },
                cause: ShadowCause::Summary {
                    model: "claude".to_string(),
                    tokens_before: 1000,
                    tokens_after: 100,
                },
            }),
            SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Supersede {
                    target: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
                },
                replacement: ShadowReplacement::ToolResult {
                    call: ToolCallId::new("t1"),
                    content: vec![ContentBlock::text("evicted")],
                },
                cause: ShadowCause::OversizedOutput {
                    path: "/tmp/out".to_string(),
                    bytes: 4096,
                    tokens: 512,
                },
            }),
        ];

        let all: Vec<(SurfaceEvent, &str)> = std::iter::once((preamble, "preamble"))
            .chain(std::iter::once((user_message, "user_message")))
            .chain(std::iter::once((assistant, "assistant_message")))
            .chain(tool_results.into_iter().map(|e| (e, "tool_result")))
            .chain(shadows.into_iter().map(|e| (e, "shadow")))
            .collect();

        for (event, expected_type) in all {
            let json = serde_json::to_string(&event).unwrap();
            assert!(
                json.contains(&format!("\"type\":\"{expected_type}\"")),
                "missing type discriminant {expected_type} in {json}"
            );
            if expected_type == "user_message" {
                assert!(
                    json.contains("\"origin\":\"steer\""),
                    "missing snake_case origin discriminant in {json}"
                );
            }
            let round_tripped: SurfaceEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(round_tripped, event);
        }
    }

    #[test]
    fn tool_outcome_error_flag() {
        let ok = ToolResult {
            call: ToolCallId::new("t1"),
            step: StepId::new(0, 0),
            slot: 0,
            outcome: ToolOutcome::Ok { content: vec![] },
        };
        assert!(!ok.is_error());

        let failed = ToolResult {
            call: ToolCallId::new("t1"),
            step: StepId::new(0, 0),
            slot: 0,
            outcome: ToolOutcome::Failed {
                class: ErrorClass::Internal,
                message: "x".to_string(),
            },
        };
        assert!(failed.is_error());

        let synthetic = ToolResult {
            call: ToolCallId::new("t1"),
            step: StepId::new(0, 0),
            slot: 0,
            outcome: ToolOutcome::Synthetic {
                reason: SyntheticReason::Aborted,
                message: "x".to_string(),
            },
        };
        assert!(synthetic.is_error());
    }

    #[test]
    fn assistant_message_json_shape() {
        let message = AssistantMessage {
            step: StepId::new(0, 0),
            content: vec![ContentBlock::text("hi")],
            calls: vec![ToolCallRef {
                id: ToolCallId::new("t1"),
                slot: 0,
                name: "read".to_string(),
                args: serde_json::json!({}),
            }],
            stop_reason: StopReason::ToolUse,
            source_deltas: vec![Seq(1)],
        };
        let json = serde_json::to_string(&message).unwrap();
        assert_eq!(
            json,
            r#"{"step":{"turn":0,"step":0},"content":[{"type":"text","text":"hi"}],"calls":[{"id":"t1","slot":0,"name":"read","args":{}}],"stop_reason":"tool_use","source_deltas":[1]}"#
        );
    }
}
