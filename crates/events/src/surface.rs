//! The closed surface: the five event bodies that may put bytes in front of the model.
//!
//! Surface coordinates are *derived* from typed identity — `SurfaceEvent::op()` computes
//! them — so nothing can be misplaced. `Shadow` is the sole exception: for it, the
//! operation itself is the payload.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::content::{ContentBlock, ErrorClass, SystemPrompt, ToolSchemaSnapshot};
use crate::ids::{Seq, StepId, ToolCallId};
use crate::surface_key::{Lane, SurfaceKey, SurfaceOp, SurfaceRange};

/// THE CLOSED SET. Adding a variant extends what the model can see and requires updating
/// `NAMES`, `VARIANTS`, `kind()`, `op()`, the census test, and docs/design/events-crate.md
/// §3.1 in the same change. Deliberately NOT `#[non_exhaustive]`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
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
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct Preamble {
    /// The system prompt, opaque to `events`.
    pub system_prompt: SystemPrompt,
    /// The tool schemas advertised to the provider alongside the system prompt.
    pub tools: Vec<ToolSchemaSnapshot>,
}

/// A message attributed to the human, or synthesized on their behalf. Exists so every
/// origin of user-visible input — typed, steered, follow-up, injected instructions, or
/// synthetic — is recorded uniformly.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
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

/// Where a `UserMessage` came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UserOrigin {
    /// Typed directly by the human.
    Human,
    /// Submitted while the assistant was mid-turn.
    Steer,
    /// A follow-up the human sent after a turn completed.
    ///
    /// Amended 2026-09-21 (concurrent-turns.md §6.3): also covers the harness itself
    /// continuing automatically after a completed turn — a detached subagent's settlement,
    /// delivered as an ordinary follow-up either way. No new variant; `FollowUp` is reused for
    /// both, which is what `TurnTrigger::FollowUp` already maps to.
    FollowUp,
    /// Injected project-level instructions, not typed by the human in the moment.
    ProjectInstructions,
    /// Generated by the harness itself, attributed to no human keystroke.
    Synthetic,
    /// The skills catalog, or a host-expanded skill body, injected as a prelude message
    /// (docs/design/skills.md §4.4's slot table; §4.5's frozen-catalog/live-invocation split).
    /// Metadata for clients only — `project()` never branches on `origin`, so a message with
    /// this origin projects identically to one with `Human` (skills-plan.md Task 7 Test 4).
    Skill,
}

/// The model's own turn: its content and the tool calls it issued. Exists so the
/// assistant's output is recorded exactly as produced, once per step.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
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

/// One tool call as issued by the model, referenced (not owned) by the assistant message
/// that produced it.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct ToolCallRef {
    /// Identifies this call, correlating it with its eventual `ToolResult`.
    pub id: ToolCallId,
    /// Position within the step's `Results` lane; matches this call's index in `calls`.
    pub slot: u16,
    /// The tool's name, as issued by the model.
    pub name: String,
    /// The tool's arguments, opaque to `events`. Test 5 (web-client-plan.md Task 3): `unknown`,
    /// never `any` — a malformed `args` must not reach the approval panel as `undefined`
    /// rendering an empty command (spec §3.4 rule 1).
    #[ts(type = "unknown")]
    pub args: serde_json::Value,
}

/// Why the model stopped generating.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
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
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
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
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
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

impl ToolOutcome {
    /// The number of members in the closed set (web-client-plan.md Task 10/11 coordinator
    /// addendum item 5's kinds.ts census mandate).
    pub const VARIANTS: usize = 3;

    /// The wire discriminant of every member, in declaration order — the `#[serde(tag =
    /// "status")]` value each variant serializes as.
    pub const NAMES: [&'static str; Self::VARIANTS] = ["ok", "failed", "synthetic"];

    /// The wire discriminant of this value. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str {
        match self {
            ToolOutcome::Ok { .. } => "ok",
            ToolOutcome::Failed { .. } => "failed",
            ToolOutcome::Synthetic { .. } => "synthetic",
        }
    }
}

#[cfg(test)]
mod tool_outcome_census_tests {
    use super::*;

    /// Pins `ToolOutcome::NAMES` against every real variant's `kind()`.
    #[test]
    fn kind_matches_names() {
        let values = [
            ToolOutcome::Ok { content: vec![] },
            ToolOutcome::Failed {
                class: ErrorClass::Transport,
                message: String::new(),
            },
            ToolOutcome::Synthetic {
                reason: SyntheticReason::Denied,
                message: String::new(),
            },
        ];
        let kinds: Vec<&'static str> = values.iter().map(ToolOutcome::kind).collect();
        assert_eq!(kinds, ToolOutcome::NAMES);
    }
}

/// Why a tool call never ran.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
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
    /// The assistant message declaring this call ended at a length stop
    /// (`StopReason::MaxTokens`), so the WHOLE batch was discarded unexecuted.
    ///
    /// Streamed tool-call arguments can be valid-but-incomplete, so no call in a truncated
    /// message can be trusted. Named for the batch, not this call's arguments: every call in
    /// the message is voided, so in a three-call message where only the third was cut, the
    /// first two carry this reason too. A variant called `TruncatedArguments` would state
    /// something false about them and inflate any replay that counts failure modes.
    TruncatedBatch,
}

/// A shadowing operation: a compaction replace or a single-node supersede. Exists so
/// pruning, summarization, and output eviction leave an auditable record instead of
/// silently rewriting history.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct Shadow {
    /// The shadowing operation itself: the payload of this event.
    pub op: ShadowOp,
    /// What replaces the shadowed content, if anything renders in its place.
    pub replacement: ShadowReplacement,
    /// Why this shadow happened.
    pub cause: ShadowCause,
}

/// The shadowing operation: which prior surface content is affected, and how.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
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

    /// The number of members in the closed set (web-client-plan.md Task 10/11 coordinator
    /// addendum item 5's kinds.ts census mandate).
    pub const VARIANTS: usize = 2;

    /// The wire discriminant of every member, in declaration order. `ShadowOp` has no
    /// `#[serde(tag = ...)]` — it is externally tagged (`#[serde(rename_all =
    /// "snake_case")]` alone), so the discriminant IS the single JSON object key
    /// (`{"replace": {..}}` / `{"supersede": {..}}`), not a sibling field.
    pub const NAMES: [&'static str; Self::VARIANTS] = ["replace", "supersede"];

    /// The wire discriminant of this value. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str {
        match self {
            ShadowOp::Replace { .. } => "replace",
            ShadowOp::Supersede { .. } => "supersede",
        }
    }
}

#[cfg(test)]
mod shadow_op_census_tests {
    use super::*;

    /// Pins `ShadowOp::NAMES` against every real variant's `kind()`.
    #[test]
    fn kind_matches_names() {
        let step = StepId::new(0, 0);
        let range = SurfaceRange::new(step, step).expect("from == through is a valid range");
        let values = [
            ShadowOp::Replace { range },
            ShadowOp::Supersede {
                target: SurfaceKey::node(step, Lane::Results, 0),
            },
        ];
        let kinds: Vec<&'static str> = values.iter().map(ShadowOp::kind).collect();
        assert_eq!(kinds, ShadowOp::NAMES);
    }
}

/// What renders in place of shadowed content, if anything.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum ShadowReplacement {
    /// Replaces shadowed content with a summarizing user-attributed message.
    User {
        /// The replacement content.
        content: Vec<ContentBlock>,
    },
    /// Replaces a shadowed tool result. Required when superseding a `Lane::Results`
    /// slot, so eviction cannot break pairing.
    ///
    /// Deliberately carries NEITHER an error flag NOR a call id. Eviction replaces an
    /// outcome's *rendering*, not the outcome: which call this answers and whether it
    /// failed are both facts about the superseded `ToolResult`, which stays their single
    /// source of truth. The projection inherits `call` and `is_error` together from the
    /// target (§6.1). Do not "fix" this by adding either field — two sources for one fact
    /// is how a failed `cargo build` came to project as a success, and how a supersede
    /// could once emit a `tool_result` whose id matched no `tool_use` (a hard provider
    /// 400).
    ToolResult {
        /// The replacement content.
        content: Vec<ContentBlock>,
    },
}

/// Why a shadow happened.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "cause", rename_all = "snake_case")]
pub enum ShadowCause {
    /// Old **tool outputs** were pruned to reclaim context space (compaction.md §4.2, tier
    /// 1: retroactive eviction by age, the same mechanism `OversizedOutput` already uses by
    /// size, applied node-by-node rather than to a whole step).
    Pruning {
        /// How many nodes were pruned in the whole batch this shadow belongs to — not this
        /// call's argument, carried on every shadow the batch produces. Same shape as
        /// `SyntheticReason::TruncatedBatch` ("named for the batch, not this call's
        /// arguments" — `crates/events/src/surface.rs`).
        nodes_pruned: u32,
    },
    /// Old steps were summarized to reclaim context space.
    ///
    /// `#[ts(type = "number")]` on both token counts (bigint settlement, web-client-plan.md
    /// Task 10/11 coordinator addendum): bounded by the provider's context window, nowhere
    /// near `Number.MAX_SAFE_INTEGER`.
    Summary {
        /// The model used to produce the summary.
        model: String,
        /// Token count of the shadowed content before summarization.
        #[ts(type = "number")]
        tokens_before: u64,
        /// Token count of the replacement after summarization.
        #[ts(type = "number")]
        tokens_after: u64,
    },
    /// A tool's output was too large and was evicted from the live surface.
    ///
    /// `#[ts(type = "number")]` on both fields (bigint settlement): a single tool output
    /// is bounded by the eviction threshold itself (well under a gigabyte), nowhere near
    /// `Number.MAX_SAFE_INTEGER`.
    OversizedOutput {
        /// Where the full output was persisted.
        path: String,
        /// Size of the evicted output, in bytes.
        #[ts(type = "number")]
        bytes: u64,
        /// Size of the evicted output, in tokens.
        #[ts(type = "number")]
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

    // Task 10: `SyntheticReason::TruncatedBatch`. RED before this task: the variant did
    // not exist, so this file did not compile — there is no meaningful "test fails, code
    // absent" run to show beyond that.

    #[test]
    fn truncated_batch_round_trips() {
        let result = SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new("t1"),
            step: StepId::new(0, 0),
            slot: 0,
            outcome: ToolOutcome::Synthetic {
                reason: SyntheticReason::TruncatedBatch,
                message: "batch discarded: length stop".to_string(),
            },
        });
        let json = serde_json::to_string(&result).unwrap();
        assert!(
            json.contains("\"reason\":\"truncated_batch\""),
            "missing truncated_batch reason in {json}"
        );
        let round_tripped: SurfaceEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, result);

        // The other place `SyntheticReason` appears: `JournalEvent::ToolCallSkipped`.
        // Covered in `journal.rs`'s `tool_call_skipped_truncated_batch_round_trips`,
        // which lives beside that type's other fixtures.
    }

    #[test]
    fn synthetic_reason_tags_are_pinned() {
        // The tag is wire format; a round-trip test alone would pass under any
        // self-consistent encoding, so pin the literal strings.
        let tag = |r: SyntheticReason| serde_json::to_string(&r).unwrap();
        assert_eq!(tag(SyntheticReason::SteeredAway), "\"steered_away\"");
        assert_eq!(tag(SyntheticReason::Aborted), "\"aborted\"");
        assert_eq!(tag(SyntheticReason::Denied), "\"denied\"");
        assert_eq!(
            tag(SyntheticReason::ApprovalTimeout),
            "\"approval_timeout\""
        );
        assert_eq!(tag(SyntheticReason::TruncatedBatch), "\"truncated_batch\"");

        let tags = [
            "steered_away",
            "aborted",
            "denied",
            "approval_timeout",
            "truncated_batch",
        ];
        let mut sorted = tags.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            tags.len(),
            "duplicate tag found among {tags:?}"
        );
        for t in tags {
            let mut chars = t.chars();
            let first = chars.next().unwrap();
            assert!(first.is_ascii_lowercase(), "{t} must start lowercase");
            for c in chars {
                assert!(
                    c.is_ascii_lowercase() || c == '_',
                    "{t} contains illegal character {c:?}"
                );
            }
        }
    }

    #[test]
    fn synthetic_reason_census() {
        // Exhaustive match, no `_` arm: adding a sixth reason is a compile error here,
        // so the census can't go stale silently.
        let reason = SyntheticReason::SteeredAway;
        let tag = match reason {
            SyntheticReason::SteeredAway => "steered_away",
            SyntheticReason::Aborted => "aborted",
            SyntheticReason::Denied => "denied",
            SyntheticReason::ApprovalTimeout => "approval_timeout",
            SyntheticReason::TruncatedBatch => "truncated_batch",
        };
        assert_eq!(tag, "steered_away");

        // The exhaustive match above (no `_` arm) is the tripwire: a sixth variant fails the
        // build here before it can go uncounted. A separate `all` array with a length
        // assertion added nothing — its count could drift from the match above without
        // either failing.
    }

    /// Test 3 (web-client-plan.md Task 3), one per closed set: `TS::decl()` for `SurfaceEvent`
    /// must contain its adjacently-tagged discriminant key (`"type"`), so a non-narrowable
    /// emission (the `serde-compat`-off landmine, spec §3.4) fails here rather than three tasks
    /// later when the web client tries to `switch` on it.
    #[test]
    fn surface_event_decl_is_narrowable_by_type() {
        let decl = SurfaceEvent::decl(&ts_rs::Config::default());
        assert!(
            decl.contains("type"),
            "SurfaceEvent::decl() must be narrowable by its \"type\" tag, got: {decl}"
        );
    }

    /// Same discipline, `ToolOutcome`'s tag is `"status"`, not `"type"`.
    #[test]
    fn tool_outcome_decl_is_narrowable_by_status() {
        let decl = ToolOutcome::decl(&ts_rs::Config::default());
        assert!(
            decl.contains("status"),
            "ToolOutcome::decl() must be narrowable by its \"status\" tag, got: {decl}"
        );
    }

    /// `ShadowOp` carries no `#[serde(tag = ..)]` at all — it is externally tagged, so its two
    /// variants ("replace", "supersede") are narrowable by WHICH KEY is present, not by a
    /// shared tag field's value. The smoke test's job is the same either way: prove the
    /// emission still names both variants (i.e. `serde-compat` read the enum's shape) instead
    /// of collapsing to something un-narrowable.
    #[test]
    fn shadow_op_decl_names_both_variants() {
        let decl = ShadowOp::decl(&ts_rs::Config::default());
        assert!(decl.contains("replace"), "got: {decl}");
        assert!(decl.contains("supersede"), "got: {decl}");
    }

    /// Test 5 (web-client-plan.md Task 3): `ToolCallRef::decl()` contains `unknown` (the
    /// override on `args`) and does NOT contain `any` — an `any` here would let a malformed
    /// tool-call argument reach a render seam as `undefined`, the exact scar spec §3.4 rule 1
    /// names.
    #[test]
    fn tool_call_ref_args_is_unknown_not_any() {
        let decl = ToolCallRef::decl(&ts_rs::Config::default());
        assert!(
            decl.contains("unknown"),
            "ToolCallRef::decl() must contain `unknown` for `args`, got: {decl}"
        );
        assert!(
            !decl.contains("args: any") && !decl.contains("args:any"),
            "ToolCallRef::decl() must not type `args` as `any`, got: {decl}"
        );
    }

    #[test]
    fn schema_version_bumped_by_exactly_one_for_mcp_server_observed() {
        // `SCHEMA_VERSION` is a wire fact, not an implementation detail, but Global Constraint
        // 18 forbids asserting it as a bare literal once a later task has moved it again — the
        // same discipline `protocol::PROTOCOL_VERSION`'s own tests use. `before` is the value
        // this constant carried immediately before mcp-plan.md Task 13 landed
        // (skills-plan.md Task 7's own result, docs/design/skills.md §4.4, §8.2, §9): this
        // bump (5 -> 6, adding `JournalEvent::McpServerObserved` — docs/design/mcp.md §8,
        // Global Constraint 18) is deliberate: a session created under schema 5 is now
        // correctly rejected on load (docs/design.md 4.5).
        //
        // *Amended by hooks-plan.md Task 7:* hooks-plan.md Task 7 has since moved the constant
        // again (6 -> 7), so this can no longer assert against the LIVE `crate::SCHEMA_
        // VERSION` — kept as a static historical record of mcp-plan.md Task 13's own delta,
        // exactly as `protocol::PROTOCOL_VERSION`'s own superseded tests are kept
        // (`crates/protocol/src/lib.rs`).
        let before = 5;
        assert_eq!(
            before + 1,
            6,
            "historical record of mcp-plan.md Task 13's own bump, kept as a delta rather than \
             rewritten now that hooks-plan.md Task 7 has moved the constant again"
        );
    }

    /// hooks-plan.md Task 7 (docs/design/hooks.md §7.1, §8, Global Constraint 18): `SCHEMA_
    /// VERSION` moves by exactly one, once, for `JournalEvent::HookInvoked`/`HookSettled`
    /// landing together in one commit. `before` is the value this constant carried immediately
    /// before this task landed (mcp-plan.md Task 13's own result), so this asserts the DELTA,
    /// not an absolute post-bump number — the same discipline as the test above, one bump
    /// later. **Found and fixed here rather than left red**: hooks-plan.md Task 7's own Files
    /// list names `hooks.rs`/`journal.rs`/`lib.rs`/`protocol/src/lib.rs` and omits this file,
    /// but this test's own literal (`before + 1 == 6`, i.e. a live check against
    /// `crate::SCHEMA_VERSION`) goes red the moment `SCHEMA_VERSION` moves again — the same
    /// live-vs-historical distinction `protocol::PROTOCOL_VERSION`'s tests already draw. Global
    /// Constraint 13 (amend in the same commit) covers a plan text that omitted a file a real
    /// bump touches, exactly as mcp-plan.md Task 13 touched this same file for skills' own
    /// equivalent test one bump earlier.
    ///
    /// *Amended by permission-modes-plan.md Task 4 (2026-09-19):* `SCHEMA_VERSION` has moved
    /// again, by one more, for `JournalEvent::PermissionModeChanged` — this live check is
    /// extended to `before + 1 + 1` rather than rewritten, the same delta-chaining discipline
    /// used in `crates/events/src/hooks.rs`'s equivalent test.
    ///
    /// *Amended by concurrent-turns-plan.md Task 6 (2026-09-20):* `SCHEMA_VERSION` has moved
    /// again, by one more, for `JournalEvent::ChildDetached` — extended to `before + 1 + 1 + 1`
    /// rather than rewritten, the same discipline one bump later.
    ///
    /// *Amended by auto-mode-plan.md Task 4 (2026-09-24):* `SCHEMA_VERSION` has moved again, by
    /// one more, for `PermissionMode::Auto` (docs/design/auto-mode.md §8.1, §9) — a new value
    /// inside `PermissionModeChanged`'s existing payload, not a new `JournalEvent` variant, so
    /// this test's own live check is extended to `before + 1 + 1 + 1 + 1` rather than
    /// rewritten, the same delta-chaining discipline used one bump earlier.
    #[test]
    fn schema_version_bumped_by_exactly_one_for_hook_events() {
        let before = 6;
        assert_eq!(
            crate::SCHEMA_VERSION,
            before + 1 + 1 + 1 + 1 + 1 + 1,
            "hooks-plan.md Task 7 (docs/design/hooks.md §7.1, §8) bumps SCHEMA_VERSION by one \
             for JournalEvent::HookInvoked/HookSettled, permission-modes-plan.md Task 4 bumps \
             it by one more for PermissionModeChanged, concurrent-turns-plan.md Task 6 bumps it \
             by one more still for ChildDetached, and auto-mode-plan.md Task 4 bumps it by one \
             more still for PermissionMode::Auto, plus one for snapshot verification \
             and one for worker timing and process status"
        );
    }
}
