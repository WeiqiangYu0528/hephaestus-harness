//! The projection: turns an `EventLog` into the model-visible context.
//!
//! `project()` is pure, total, deterministic, shadow-respecting, pairing-preserving, and
//! blind to journal events. It is the function every context experiment in `core` will
//! later be a variant of, and it is how the closed-surface invariant crosses the crate
//! boundary: `ModelContext` has no public constructor and no `Deserialize` impl, so
//! `core`, `providers`, and `server` cannot fabricate a context that is not a projection
//! of a real log.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::content::{ContentBlock, SystemPrompt, ToolSchemaSnapshot};
use crate::ids::{Seq, ToolCallId};
use crate::log::EventLog;
use crate::surface::{Shadow, ShadowOp, ShadowReplacement, SurfaceEvent, ToolCallRef, ToolOutcome};
use crate::surface_key::SurfaceKey;

/// The model-visible context: everything that would be sent to the provider. The only way
/// to obtain one is [`project`] — there is no public constructor and no `Deserialize` impl,
/// so no other crate can fabricate a context that isn't a real projection of a log.
#[derive(Clone, PartialEq, Debug)]
pub struct ModelContext {
    system_prompt: Option<SystemPrompt>,
    tools: Vec<ToolSchemaSnapshot>,
    nodes: Vec<ContextNode>,
    replace_generation: u32,
}

/// One node on the model-visible surface, as it survives projection.
#[derive(Clone, PartialEq, Debug)]
pub struct ContextNode {
    key: SurfaceKey,
    source: Seq,
    body: NodeBody,
    shadowed: bool,
}

/// The content of a [`ContextNode`], by role.
///
/// `Serialize + Deserialize` so `protocol`'s `ContextView` (the wire projection DTO,
/// docs/design/server-crate.md §5.7) can reuse this type verbatim instead of mirroring it.
/// This does not reopen the closed-surface invariant: that invariant is about `ModelContext`
/// having no public constructor and no `Deserialize`, not about the shape of one node's body.
///
/// WIRE FORMAT — internally tagged on `"role"`, snake_case, matching this crate's convention
/// of tagging each enum by its axis of variation (`"status"` on `ToolOutcome`, `"cause"` on
/// `ShadowCause`, `"metric"` on `MetricSample`). `NodeBody` is wire format via
/// `Response::Context`, so renaming a variant or a field is a `PROTOCOL_VERSION` change, not a
/// refactor — accepted at version 0 with no compatibility promises (docs/design.md 4.5).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum NodeBody {
    /// A message attributed to the human, or synthesized on their behalf.
    User {
        /// The message content.
        content: Vec<ContentBlock>,
    },
    /// The model's own turn: its content and the tool calls it issued.
    Assistant {
        /// The assistant's content for this step.
        content: Vec<ContentBlock>,
        /// The tool calls this step issued, in model order.
        calls: Vec<ToolCallRef>,
    },
    /// The outcome of one tool call, paired to it by `ToolCallId`.
    ToolResult {
        /// The call this result answers.
        call: ToolCallId,
        /// The result's visible content.
        content: Vec<ContentBlock>,
        /// `true` when the provider should render this as an error result.
        is_error: bool,
    },
}

impl ModelContext {
    /// The frozen system prompt, or `None` if no `Preamble` has been appended yet.
    pub fn system_prompt(&self) -> Option<&SystemPrompt> {
        self.system_prompt.as_ref()
    }

    /// The tool schemas advertised alongside the system prompt.
    pub fn tools(&self) -> &[ToolSchemaSnapshot] {
        &self.tools
    }

    /// Every surviving node, sorted ascending by `SurfaceKey`.
    pub fn nodes(&self) -> &[ContextNode] {
        &self.nodes
    }

    /// Number of `Shadow` events in the log — one per rewrite, **monotonic**, regardless
    /// of whether the resulting node survived a later, wider shadow. Lets a client
    /// distinguish tail growth from a rewrite and lets `core` attribute a cache break to
    /// `HistoryRewritten` (dsh's `replaceGeneration`).
    ///
    /// It is deliberately NOT a census of surviving shadow nodes: a second, wider
    /// compaction that swallows the first summary would leave such a count at 1, and a
    /// client caching on it would miss a rewrite that definitely happened — defeating the
    /// field's only purpose. A change detector that can fail to change is not a change
    /// detector.
    pub fn replace_generation(&self) -> u32 {
        self.replace_generation
    }

    /// Every `Seq` that contributed a visible node — provenance for the invariant test.
    pub fn sources(&self) -> impl Iterator<Item = Seq> + '_ {
        self.nodes.iter().map(|node| node.source)
    }

    /// `true` if this context has no surviving nodes. The preamble alone does not count.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Everything the model would receive, and nothing else — [`ContextNode::source`]
    /// excluded. This is the equality the determinism theorem
    /// (`projection_is_permutation_invariant`) is stated over.
    pub fn model_view(&self) -> ModelView<'_> {
        ModelView {
            system_prompt: self.system_prompt.as_ref(),
            tools: &self.tools,
            nodes: self
                .nodes
                .iter()
                .map(|node| NodeView {
                    key: node.key,
                    body: &node.body,
                    shadowed: node.shadowed,
                })
                .collect(),
            replace_generation: self.replace_generation,
        }
    }
}

/// An opaque comparison token: the model's view of a [`ModelContext`], with the harness's
/// own bookkeeping (`ContextNode::source`) stripped out.
///
/// Private fields, no constructor, and no accessors — it can only be compared and printed.
/// That is deliberate: it exists so the determinism theorem is statable in the API, and it
/// must not become an alternative input to providers (`providers` takes `&ModelContext`, not
/// `&ModelView`) — Global Constraint 10 requires that the only way to obtain something
/// provider-shaped stays [`project`]. Borrowing from the `ModelContext` it was built from,
/// with no way back to an owned value, keeps that constraint intact.
///
/// `PartialEq` but deliberately not `Eq`: [`ToolCallRef::args`](crate::surface::ToolCallRef)
/// is a `serde_json::Value`, which has no `Eq` impl.
#[derive(Clone, PartialEq, Debug)]
pub struct ModelView<'a> {
    system_prompt: Option<&'a SystemPrompt>,
    tools: &'a [ToolSchemaSnapshot],
    nodes: Vec<NodeView<'a>>,
    replace_generation: u32,
}

/// One node as it appears in a [`ModelView`] — everything model-visible about a
/// [`ContextNode`] except its `source`. Stays private to this module.
#[derive(Clone, PartialEq, Debug)]
struct NodeView<'a> {
    key: SurfaceKey,
    body: &'a NodeBody,
    shadowed: bool,
}

impl ContextNode {
    /// This node's coordinate on the model-visible surface.
    pub fn key(&self) -> SurfaceKey {
        self.key
    }

    /// The `Seq` of the event that produced this node — the original event for a live
    /// node, or the `Shadow` event for a shadowed one.
    pub fn source(&self) -> Seq {
        self.source
    }

    /// This node's content, by role.
    pub fn body(&self) -> &NodeBody {
        &self.body
    }

    /// `true` when this node came from a `Shadow` rather than directly from the event
    /// that first occupied its coordinate.
    pub fn shadowed(&self) -> bool {
        self.shadowed
    }
}

/// Whether some shadow later than `seq` covers `key` — either a `Replace` whose range
/// contains it, or a `Supersede` that targets it exactly.
fn covered_by_higher(shadows: &[(Seq, &Shadow)], key: SurfaceKey, seq: Seq) -> bool {
    shadows.iter().any(|(shadow_seq, shadow)| {
        *shadow_seq > seq
            && match &shadow.op {
                ShadowOp::Replace { range } => range.contains(&key),
                ShadowOp::Supersede { target } => *target == key,
            }
    })
}

/// The visible body a `Shadow`'s replacement projects to.
///
/// `call` AND `is_error` on a `ToolResult` replacement are both **inherited** from the
/// superseded target event, never taken from the replacement or hardcoded:
/// `sh.op == Supersede { target }` resolves to the `SurfaceEvent::ToolResult` occupying
/// `target`, via `surface_by_key`, and its `call` and `is_error()` are what this projects.
/// `ShadowReplacement::ToolResult` deliberately carries neither of its own — eviction
/// replaces an outcome's *rendering*, not the outcome, and which call it answers and
/// whether that call failed each have exactly one source of truth. Hardcoding `is_error`
/// to `false` would make an evicted **failed** `cargo build` — the most common oversized
/// output there is — project as a success; letting the replacement name its own `call`
/// would let a supersede emit a `tool_result` whose id matches no `tool_use` at all.
///
/// If the target cannot be resolved to a `ToolResult` (unreachable in practice: `append`
/// rejects any `Supersede` whose target is missing, and a `Replace` has no single target),
/// this falls back to an empty call id and `is_error: false`, and stays total rather than
/// panicking.
fn shadow_replacement_body(
    op: &ShadowOp,
    replacement: &ShadowReplacement,
    surface_by_key: &BTreeMap<SurfaceKey, &SurfaceEvent>,
) -> NodeBody {
    match replacement {
        ShadowReplacement::User { content } => NodeBody::User {
            content: content.clone(),
        },
        ShadowReplacement::ToolResult { content } => {
            let (call, is_error) = match op {
                ShadowOp::Supersede { target } => match surface_by_key.get(target) {
                    Some(SurfaceEvent::ToolResult(result)) => {
                        (result.call.clone(), result.is_error())
                    }
                    _ => (ToolCallId::new(""), false),
                },
                ShadowOp::Replace { .. } => (ToolCallId::new(""), false),
            };
            NodeBody::ToolResult {
                call,
                content: content.clone(),
                is_error,
            }
        }
    }
}

/// The visible body a live `ToolResult`'s outcome projects to, and whether it is an error.
fn tool_result_body(outcome: &ToolOutcome) -> (Vec<ContentBlock>, bool) {
    match outcome {
        ToolOutcome::Ok { content } => (content.clone(), false),
        ToolOutcome::Failed { message, .. } => (vec![ContentBlock::text(message.clone())], true),
        ToolOutcome::Synthetic { message, .. } => (vec![ContentBlock::text(message.clone())], true),
    }
}

/// Projects an `EventLog` into the model-visible context. Pure, total, deterministic:
/// never panics, and a malformed log still projects to something inspectable — structural
/// complaints are `validate()`'s job (Task 6).
pub fn project(log: &EventLog) -> ModelContext {
    let surface: Vec<(Seq, &SurfaceEvent)> = log.surface_events().collect();

    // Every `Shadow`, exhaustively extracted — no wildcard arm on `SurfaceEvent`.
    let shadows: Vec<(Seq, &Shadow)> = surface
        .iter()
        .filter_map(|(seq, event)| match event {
            SurfaceEvent::Preamble(_) => None,
            SurfaceEvent::UserMessage(_) => None,
            SurfaceEvent::AssistantMessage(_) => None,
            SurfaceEvent::ToolResult(_) => None,
            SurfaceEvent::Shadow(shadow) => Some((*seq, shadow)),
        })
        .collect();

    // Every non-`Shadow` surface event, keyed by the coordinate it occupies. `append`
    // guarantees at most one `Append`-op event per key (`KeyOccupied`), so this is a
    // straight lookup — used to resolve a `Supersede`'s target back to the original event
    // it evicted, so `shadow_replacement_body` can inherit its error status.
    let surface_by_key: BTreeMap<SurfaceKey, &SurfaceEvent> = surface
        .iter()
        .filter(|(_, event)| !matches!(event, SurfaceEvent::Shadow(_)))
        .map(|(_, event)| (event.op().key(), *event))
        .collect();

    let mut system_prompt = None;
    let mut tools = Vec::new();
    let mut nodes: Vec<ContextNode> = Vec::new();

    for (seq, event) in &surface {
        let seq = *seq;
        match event {
            SurfaceEvent::Preamble(preamble) => {
                system_prompt = Some(preamble.system_prompt.clone());
                tools = preamble.tools.clone();
            }
            SurfaceEvent::UserMessage(message) => {
                let key = event.op().key();
                if !covered_by_higher(&shadows, key, seq) {
                    nodes.push(ContextNode {
                        key,
                        source: seq,
                        shadowed: false,
                        body: NodeBody::User {
                            content: message.content.clone(),
                        },
                    });
                }
            }
            SurfaceEvent::AssistantMessage(message) => {
                let key = event.op().key();
                if !covered_by_higher(&shadows, key, seq) {
                    nodes.push(ContextNode {
                        key,
                        source: seq,
                        shadowed: false,
                        body: NodeBody::Assistant {
                            content: message.content.clone(),
                            calls: message.calls.clone(),
                        },
                    });
                }
            }
            SurfaceEvent::ToolResult(result) => {
                let key = event.op().key();
                if !covered_by_higher(&shadows, key, seq) {
                    let (content, is_error) = tool_result_body(&result.outcome);
                    nodes.push(ContextNode {
                        key,
                        source: seq,
                        shadowed: false,
                        body: NodeBody::ToolResult {
                            call: result.call.clone(),
                            content,
                            is_error,
                        },
                    });
                }
            }
            SurfaceEvent::Shadow(shadow) => {
                let key = shadow.op.as_surface_op().key();
                if !covered_by_higher(&shadows, key, seq) {
                    nodes.push(ContextNode {
                        key,
                        source: seq,
                        shadowed: true,
                        body: shadow_replacement_body(
                            &shadow.op,
                            &shadow.replacement,
                            &surface_by_key,
                        ),
                    });
                }
            }
        }
    }

    nodes.sort_by_key(|node| node.key);
    // The number of `Shadow` EVENTS in the log — one per rewrite, monotonic — not the
    // count of surviving shadow-produced nodes (§6/I2). A wider, later compaction that
    // swallows an earlier summary still counts both: the earlier rewrite happened, and a
    // client attributing a cache break to `HistoryRewritten` must not miss it just because
    // its node no longer survives.
    let replace_generation = shadows.len() as u32;

    ModelContext {
        system_prompt,
        tools,
        nodes,
        replace_generation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{BlobHash, ErrorClass};
    use crate::event::EventBody;
    use crate::ids::{SessionId, StepId, Timestamp, ToolCallId};
    use crate::journal::{ApprovalDecision, DrainMode, JournalEvent, SteerChannel};
    use crate::metrics::{LatencyPhase, MetricSample};
    use crate::surface::{
        AssistantMessage, Preamble, StopReason, SyntheticReason, ToolOutcome as SToolOutcome,
        ToolResult as SToolResult, UserMessage, UserOrigin,
    };

    fn preamble_body() -> EventBody {
        EventBody::Surface(SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt("you are a helpful agent".to_string()),
            tools: vec![],
        }))
    }

    fn log_with_preamble() -> EventLog {
        let mut log = EventLog::new(SessionId::new("s1"));
        log.append(Timestamp(0), preamble_body()).unwrap();
        log
    }

    #[test]
    fn empty_log_projects_to_empty_context() {
        let log = EventLog::new(SessionId::new("s1"));
        let context = project(&log);
        assert!(context.nodes().is_empty());
        assert!(context.is_empty());
        assert_eq!(context.system_prompt(), None);
        assert_eq!(context.replace_generation(), 0);
    }

    #[test]
    fn journal_only_log_is_invisible() {
        let mut log = log_with_preamble();
        let mut ts = 1u64;
        let mut append = |body: EventBody| {
            log.append(Timestamp(ts), body).unwrap();
            ts += 1;
        };

        append(EventBody::Journal(JournalEvent::StepStarted {
            step: StepId::new(0, 0),
        }));
        append(EventBody::Journal(JournalEvent::RequestStarted {
            step: StepId::new(0, 0),
            model: "claude".to_string(),
            prefix_digest: "a1".to_string(),
            params_digest: "p1".to_string(),
        }));
        for _ in 0..3 {
            append(EventBody::Journal(JournalEvent::StreamDelta {
                step: StepId::new(0, 0),
                block: 0,
                delta: crate::journal::Delta::Text {
                    text: "chunk".to_string(),
                },
            }));
        }
        append(EventBody::Journal(JournalEvent::ToolCallDispatched {
            call: ToolCallId::new("t1"),
            step: StepId::new(0, 0),
            slot: 0,
            name: "read".to_string(),
            args: serde_json::json!({}),
        }));
        append(EventBody::Journal(JournalEvent::ToolProgress {
            call: ToolCallId::new("t1"),
            message: "50% done".to_string(),
        }));
        append(EventBody::Journal(JournalEvent::ApprovalRequested {
            call: ToolCallId::new("t1"),
            summary: "reads a file".to_string(),
            policy: "fs-read".to_string(),
        }));
        append(EventBody::Journal(JournalEvent::ApprovalDecided {
            call: ToolCallId::new("t1"),
            decision: ApprovalDecision::AllowOnce,
        }));
        append(EventBody::Journal(JournalEvent::ToolCallFinished {
            call: ToolCallId::new("t1"),
            duration_ms: 12,
        }));
        append(EventBody::Journal(JournalEvent::Metric {
            sample: MetricSample::Latency {
                phase: LatencyPhase::Request,
                ms: 500,
            },
        }));
        const STEERING_TEXT: &str = "abort the mission and reboot the server";
        append(EventBody::Journal(JournalEvent::SteeringEnqueued {
            item: crate::ids::SteerItemId::new("i1"),
            channel: SteerChannel::Steer,
            drain: DrainMode::All,
            content: vec![ContentBlock::text(STEERING_TEXT)],
        }));
        append(EventBody::Journal(JournalEvent::StepEnded {
            step: StepId::new(0, 0),
        }));
        append(EventBody::Journal(JournalEvent::TurnEnded {
            turn: crate::ids::TurnId(0),
            reason: crate::journal::TurnEndReason::Completed,
        }));
        append(EventBody::Journal(JournalEvent::SessionEnded {
            reason: crate::journal::SessionEndReason::Closed,
        }));

        assert_eq!(log.len(), 16); // preamble + 15 journal events

        let context = project(&log);
        assert!(context.nodes().is_empty());

        fn block_contains(block: &ContentBlock, needle: &str) -> bool {
            match block {
                ContentBlock::Text { text } => text.contains(needle),
                ContentBlock::Thinking { text, .. } => text.contains(needle),
                // An image carries no text to search — it cannot contain the needle.
                ContentBlock::Image { .. } => false,
            }
        }
        // Pin the Image arm directly. `context.nodes()` is empty in this test (asserted
        // above), so the loop below never actually evaluates `block_contains` against any
        // block at all, image or otherwise — an arm that always returned `true` here would
        // pass this test by never running, not by being checked and found correct. Called
        // directly so a future `false -> true` on the Image arm fails this assertion instead.
        assert!(
            !block_contains(
                &ContentBlock::Image {
                    hash: BlobHash::new("deadbeef"),
                    mime: "image/png".to_string(),
                    width: 10,
                    height: 10,
                },
                STEERING_TEXT,
            ),
            "an Image block must never appear to contain a text needle"
        );
        for node in context.nodes() {
            let blocks: &[ContentBlock] = match node.body() {
                NodeBody::User { content } => content,
                NodeBody::Assistant { content, .. } => content,
                NodeBody::ToolResult { content, .. } => content,
            };
            assert!(!blocks.iter().any(|b| block_contains(b, STEERING_TEXT)));
        }
    }

    #[test]
    fn preamble_is_not_a_node() {
        let log = log_with_preamble();
        let context = project(&log);
        assert!(context.nodes().is_empty());
        assert_eq!(
            context.system_prompt(),
            Some(&SystemPrompt("you are a helpful agent".to_string()))
        );
        assert!(context.tools().is_empty());
    }

    #[test]
    fn every_source_resolves_in_the_log() {
        let mut log = log_with_preamble();
        let mut ts = 1u64;

        for step in 0..10u32 {
            log.append(
                Timestamp(ts),
                EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                    step: StepId::new(0, step),
                    slot: 0,
                    origin: UserOrigin::Human,
                    content: vec![ContentBlock::text("hi")],
                })),
            )
            .unwrap();
            ts += 1;
            log.append(
                Timestamp(ts),
                EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                    step: StepId::new(0, step),
                    content: vec![ContentBlock::text("ok")],
                    calls: vec![],
                    stop_reason: StopReason::EndTurn,
                    source_deltas: vec![],
                })),
            )
            .unwrap();
            ts += 1;
        }
        assert_eq!(log.len(), 21); // preamble + 10 * (user + assistant)

        let context = project(&log);
        let known_seqs: std::collections::BTreeSet<Seq> =
            log.events().iter().map(|e| e.seq).collect();
        for source in context.sources() {
            assert!(known_seqs.contains(&source));
        }
    }

    #[test]
    fn failed_and_synthetic_results_are_errors() {
        let mut log = log_with_preamble();
        log.append(
            Timestamp(1),
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({}),
            }),
        )
        .unwrap();
        log.append(
            Timestamp(2),
            EventBody::Journal(JournalEvent::ToolCallSkipped {
                call: ToolCallId::new("t2"),
                step: StepId::new(0, 0),
                slot: 1,
                reason: SyntheticReason::SteeredAway,
            }),
        )
        .unwrap();
        log.append(
            Timestamp(3),
            EventBody::Surface(SurfaceEvent::ToolResult(SToolResult {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 0,
                outcome: SToolOutcome::Failed {
                    class: ErrorClass::ToolFailure,
                    message: "boom".to_string(),
                },
            })),
        )
        .unwrap();
        log.append(
            Timestamp(4),
            EventBody::Surface(SurfaceEvent::ToolResult(SToolResult {
                call: ToolCallId::new("t2"),
                step: StepId::new(0, 0),
                slot: 1,
                outcome: SToolOutcome::Synthetic {
                    reason: SyntheticReason::SteeredAway,
                    message: "Skipped due to a queued user message.".to_string(),
                },
            })),
        )
        .unwrap();

        let context = project(&log);
        assert_eq!(context.nodes().len(), 2);
        for node in context.nodes() {
            match node.body() {
                NodeBody::ToolResult {
                    content, is_error, ..
                } => {
                    assert!(*is_error);
                    assert!(!content.is_empty());
                }
                _ => panic!("expected a ToolResult node"),
            }
        }
    }

    /// events plan Task 9. Asserts the LITERAL wire shape, not a round-trip: a round-trip
    /// test is satisfied by any self-consistent encoding (which is exactly how the bare
    /// `#[derive(Serialize, Deserialize)]` — externally tagged, PascalCase — slipped through
    /// green). This test is the one that actually pins `#[serde(tag = "role", rename_all =
    /// "snake_case")]`.
    #[test]
    fn node_body_wire_shape_is_pinned() {
        let user = NodeBody::User {
            content: vec![ContentBlock::text("hi")],
        };
        let assistant = NodeBody::Assistant {
            content: vec![ContentBlock::text("ok")],
            calls: vec![],
        };
        let tool_result = NodeBody::ToolResult {
            call: ToolCallId::new("t1"),
            content: vec![ContentBlock::text("done")],
            is_error: false,
        };

        let user_json = serde_json::to_string(&user).unwrap();
        let assistant_json = serde_json::to_string(&assistant).unwrap();
        let tool_result_json = serde_json::to_string(&tool_result).unwrap();

        assert!(user_json.contains(r#""role":"user""#), "{user_json}");
        assert!(
            assistant_json.contains(r#""role":"assistant""#),
            "{assistant_json}"
        );
        assert!(
            tool_result_json.contains(r#""role":"tool_result""#),
            "{tool_result_json}"
        );

        for json in [&user_json, &assistant_json, &tool_result_json] {
            assert!(!json.contains(r#""User""#), "found PascalCase key: {json}");
            assert!(
                !json.contains(r#""Assistant""#),
                "found PascalCase key: {json}"
            );
            assert!(
                !json.contains(r#""ToolResult""#),
                "found PascalCase key: {json}"
            );
        }
    }

    #[test]
    fn node_body_round_trips() {
        let bodies = vec![
            NodeBody::User {
                content: vec![ContentBlock::text("hi")],
            },
            NodeBody::Assistant {
                content: vec![ContentBlock::text("ok, reading two files")],
                calls: vec![
                    ToolCallRef {
                        id: ToolCallId::new("t1"),
                        slot: 0,
                        name: "read".to_string(),
                        args: serde_json::json!({"path": "a.txt"}),
                    },
                    ToolCallRef {
                        id: ToolCallId::new("t2"),
                        slot: 1,
                        name: "read".to_string(),
                        args: serde_json::json!({"path": "b.txt"}),
                    },
                ],
            },
            NodeBody::ToolResult {
                call: ToolCallId::new("t1"),
                content: vec![ContentBlock::text("boom")],
                is_error: true,
            },
        ];

        let json = serde_json::to_string(&bodies).unwrap();
        let round_tripped: Vec<NodeBody> = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, bodies);
    }

    #[test]
    fn tool_result_fields_are_flat() {
        let body = NodeBody::ToolResult {
            call: ToolCallId::new("t1"),
            content: vec![ContentBlock::text("done")],
            is_error: true,
        };
        let value = serde_json::to_value(&body).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, vec!["call", "content", "is_error", "role"]);
    }

    #[test]
    fn content_block_tag_does_not_collide() {
        let body = NodeBody::User {
            content: vec![ContentBlock::text("hi")],
        };
        let value = serde_json::to_value(&body).unwrap();
        assert_eq!(value.get("role").and_then(|v| v.as_str()), Some("user"));
        let content = value.get("content").and_then(|v| v.as_array()).unwrap();
        assert_eq!(
            content[0].get("type").and_then(|v| v.as_str()),
            Some("text")
        );
    }
}
