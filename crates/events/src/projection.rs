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
use crate::surface_key::{SurfaceKey, SurfaceRange};

/// The model-visible context: everything that would be sent to the provider. The only two
/// ways to obtain one are [`project`] and [`project_for_summary`] — there is no public
/// constructor and no `Deserialize` impl, so no other crate can fabricate a context that
/// isn't a real projection of a log (Global Constraint 20, docs/design/compaction.md §4.5).
///
/// **Compile-fail proof, not merely an inline test:** an inline `#[cfg(test)]` test can only
/// prove what compiles, never what must not, so the two halves of this claim are pinned as
/// doc tests instead.
///
/// A direct struct literal fails — every field below is private:
///
/// ```compile_fail
/// use hephaestus_events::ModelContext;
///
/// let _ctx = ModelContext {
///     system_prompt: None,
///     tools: vec![],
///     nodes: vec![],
///     replace_generation: 0,
/// };
/// ```
///
/// And no `Deserialize` impl exists, so a bound requiring one fails to resolve:
///
/// ```compile_fail
/// use hephaestus_events::ModelContext;
///
/// fn requires_deserialize<T: serde::de::DeserializeOwned>() {}
/// requires_deserialize::<ModelContext>();
/// ```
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

/// The full node walk shared by [`project`] and [`project_for_summary`]: every surviving
/// node (post-shadow), the `Preamble`'s `system_prompt`/`tools`, and the log-wide shadow
/// count. Not itself a `ModelContext` — deciding which nodes survive into the result, and
/// which `system_prompt`/`tools` it carries, is each caller's own job.
///
/// This is the one and only shadow-resolution walk (`covered_by_higher` +
/// `shadow_replacement_body`) in this module. `project_for_summary` narrows this walk's
/// `nodes` to a range rather than re-deriving them — a second copy is how the two
/// projections would drift (compaction-plan.md Task 2).
struct LogWalk {
    system_prompt: Option<SystemPrompt>,
    tools: Vec<ToolSchemaSnapshot>,
    nodes: Vec<ContextNode>,
    replace_generation: u32,
}

fn walk_log(log: &EventLog) -> LogWalk {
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

    LogWalk {
        system_prompt,
        tools,
        nodes,
        replace_generation,
    }
}

/// Projects an `EventLog` into the model-visible context. Pure, total, deterministic:
/// never panics, and a malformed log still projects to something inspectable — structural
/// complaints are `validate()`'s job (Task 6).
pub fn project(log: &EventLog) -> ModelContext {
    let walk = walk_log(log);
    ModelContext {
        system_prompt: walk.system_prompt,
        tools: walk.tools,
        nodes: walk.nodes,
        replace_generation: walk.replace_generation,
    }
}

/// The narrowed projection a compaction summarization request is shaped from
/// (docs/design/compaction.md §4.5). The SECOND and only other way to obtain a
/// `ModelContext` — and, like [`project`], it constructs one exclusively from events already
/// in this log. Global Constraint 20: this is a projection function, not a builder.
///
/// Returns `system_prompt: Some(prompt)` — the caller's, replacing the session's;
/// `tools: vec![]` — pi's hardening achieved structurally, with no schema for the model to
/// call; `nodes` — exactly the surviving nodes from [`project`]'s own walk whose key falls
/// inside `range`, post-shadow: an already-superseded node projects as its replacement, and
/// an already-replaced sub-range projects as its summary node, which is what gives
/// iterative/nested summaries for free with no chaining state to carry. `replace_generation`
/// is the same log-wide count `project` computes — it is a fact about the log, not about the
/// slice, so it is not recomputed from the filtered nodes.
pub fn project_for_summary(
    log: &EventLog,
    range: SurfaceRange,
    prompt: SystemPrompt,
) -> ModelContext {
    let walk = walk_log(log);
    let nodes = walk
        .nodes
        .into_iter()
        .filter(|node| range.contains(&node.key))
        .collect();
    ModelContext {
        system_prompt: Some(prompt),
        tools: vec![],
        nodes,
        replace_generation: walk.replace_generation,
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
        AssistantMessage, Preamble, ShadowCause, StopReason, SyntheticReason,
        ToolOutcome as SToolOutcome, ToolResult as SToolResult, UserMessage, UserOrigin,
    };
    use crate::surface_key::Lane;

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

    /// skills-plan.md Task 7 Test 4 (docs/design/skills.md §4.4, §9): `UserOrigin` is metadata
    /// for clients, not something `project()` branches on — a `UserMessage` with
    /// `origin: Skill` projects identically to one with `origin: Human`.
    #[test]
    fn skill_origin_projects_identically_to_human() {
        let human_log = {
            let mut log = log_with_preamble();
            log.append(
                Timestamp(1),
                EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                    step: StepId::new(0, 0),
                    slot: 0,
                    origin: UserOrigin::Human,
                    content: vec![ContentBlock::text("use the code-review skill")],
                })),
            )
            .unwrap();
            log
        };
        let skill_log = {
            let mut log = log_with_preamble();
            log.append(
                Timestamp(1),
                EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                    step: StepId::new(0, 0),
                    slot: 0,
                    origin: UserOrigin::Skill,
                    content: vec![ContentBlock::text("use the code-review skill")],
                })),
            )
            .unwrap();
            log
        };

        assert_eq!(project(&human_log), project(&skill_log));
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
            started_at: crate::Timestamp(1),
            process: Some(crate::CheckProcess::Exited { code: 7 }),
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

    // -- project_for_summary (compaction-plan.md Task 2, docs/design/compaction.md §4.5) --

    fn preamble_with_n_tools(n: usize) -> EventBody {
        let tools = (0..n)
            .map(|i| ToolSchemaSnapshot {
                name: format!("tool_{i}"),
                description: "a tool".to_string(),
                input_schema: serde_json::json!({}),
            })
            .collect();
        EventBody::Surface(SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt("you are a helpful agent".to_string()),
            tools,
        }))
    }

    /// Appends a plain `UserMessage` + `AssistantMessage` pair at `(0, step)`, with no tool
    /// calls, advancing `*ts` by 2.
    fn append_step_pair(log: &mut EventLog, ts: &mut u64, step: u32) {
        log.append(
            Timestamp(*ts),
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, step),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("hi")],
            })),
        )
        .unwrap();
        *ts += 1;
        log.append(
            Timestamp(*ts),
            EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step: StepId::new(0, step),
                content: vec![ContentBlock::text("ok")],
                calls: vec![],
                stop_reason: StopReason::EndTurn,
                source_deltas: vec![],
            })),
        )
        .unwrap();
        *ts += 1;
    }

    #[test]
    fn summary_context_returns_only_in_range_nodes() {
        let mut log = log_with_preamble();
        let mut ts = 1u64;
        for step in 0..5u32 {
            append_step_pair(&mut log, &mut ts, step);
        }

        let range = SurfaceRange::new(StepId::new(0, 1), StepId::new(0, 2)).unwrap();
        let context = project_for_summary(&log, range, SystemPrompt("summarizer".to_string()));

        // Steps 1 and 2, each a user + assistant node: exactly four surviving nodes, none
        // outside the range.
        assert_eq!(context.nodes().len(), 4);
        for node in context.nodes() {
            assert!(
                range.contains(&node.key()),
                "node {:?} fell outside {:?}",
                node.key(),
                range
            );
        }
        let steps: std::collections::BTreeSet<StepId> = context
            .nodes()
            .iter()
            .filter_map(|n| n.key().step())
            .collect();
        assert_eq!(
            steps,
            std::collections::BTreeSet::from([StepId::new(0, 1), StepId::new(0, 2)])
        );
    }

    #[test]
    fn summary_context_tools_are_always_empty() {
        let mut log = EventLog::new(SessionId::new("s1"));
        log.append(Timestamp(0), preamble_with_n_tools(6)).unwrap();
        let mut ts = 1u64;
        append_step_pair(&mut log, &mut ts, 0);

        // The ordinary projection genuinely advertises six tools...
        let ordinary = project(&log);
        assert_eq!(ordinary.tools().len(), 6);

        // ...but the summarization projection never does, structurally (§4.5's hardening).
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
        let summary = project_for_summary(&log, range, SystemPrompt("summarizer".to_string()));
        assert!(summary.tools().is_empty());
    }

    #[test]
    fn summary_context_replaces_the_system_prompt() {
        let mut log = log_with_preamble(); // "you are a helpful agent"
        let mut ts = 1u64;
        append_step_pair(&mut log, &mut ts, 0);

        let summarizer_prompt = SystemPrompt("SUMMARIZER: goal / constraints / progress".into());
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
        let context = project_for_summary(&log, range, summarizer_prompt.clone());

        assert_eq!(context.system_prompt(), Some(&summarizer_prompt));
        assert_ne!(
            context.system_prompt(),
            Some(&SystemPrompt("you are a helpful agent".to_string())),
            "the session's own prompt must not leak into the summarization request"
        );
    }

    #[test]
    fn summary_context_includes_an_earlier_replace_as_its_summary_node() {
        let mut log = log_with_preamble();
        let mut ts = 1u64;
        for step in 0..4u32 {
            append_step_pair(&mut log, &mut ts, step);
        }

        let first_pass_range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 1)).unwrap();
        const SUMMARY_TEXT: &str = "<summary of steps 0-1>";
        log.append(
            Timestamp(ts),
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Replace {
                    range: first_pass_range,
                },
                replacement: ShadowReplacement::User {
                    content: vec![ContentBlock::text(SUMMARY_TEXT)],
                },
                cause: ShadowCause::Summary {
                    model: "test-model".to_string(),
                    tokens_before: 100,
                    tokens_after: 10,
                },
            })),
        )
        .unwrap();

        // A wider, second-pass summarization range that contains the first Replace's range.
        let second_pass_range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let context = project_for_summary(
            &log,
            second_pass_range,
            SystemPrompt("summarizer".to_string()),
        );

        let summary_nodes: Vec<_> = context.nodes().iter().filter(|n| n.shadowed()).collect();
        assert_eq!(
            summary_nodes.len(),
            1,
            "expected exactly one shadowed (summary) node, got {summary_nodes:?}"
        );
        match summary_nodes[0].body() {
            NodeBody::User { content } => {
                assert_eq!(content, &vec![ContentBlock::text(SUMMARY_TEXT)]);
            }
            other => panic!("expected the earlier summary's User body, got {other:?}"),
        }
        // The original steps 0 and 1 must not ALSO appear un-shadowed -- they are covered by
        // the earlier Replace, which is the whole point of sharing project's own walk.
        assert!(!context.nodes().iter().any(|n| {
            !n.shadowed() && matches!(n.key().step(), Some(s) if s <= StepId::new(0, 1))
        }));
    }

    #[test]
    fn summary_context_projects_a_superseded_tool_result_as_its_replacement() {
        let mut log = log_with_preamble();
        let step = StepId::new(0, 0);
        log.append(
            Timestamp(1),
            EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step,
                content: vec![ContentBlock::text("running a big build")],
                calls: vec![ToolCallRef {
                    id: ToolCallId::new("t1"),
                    slot: 0,
                    name: "bash".to_string(),
                    args: serde_json::json!({}),
                }],
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![],
            })),
        )
        .unwrap();
        log.append(
            Timestamp(2),
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: ToolCallId::new("t1"),
                step,
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({}),
            }),
        )
        .unwrap();
        log.append(
            Timestamp(3),
            EventBody::Surface(SurfaceEvent::ToolResult(SToolResult {
                call: ToolCallId::new("t1"),
                step,
                slot: 0,
                outcome: SToolOutcome::Ok {
                    content: vec![ContentBlock::text("thousands of lines of build output")],
                },
            })),
        )
        .unwrap();
        let target = SurfaceKey::node(step, Lane::Results, 0);
        const PREVIEW_TEXT: &str = "<preview: build output truncated>";
        log.append(
            Timestamp(4),
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Supersede { target },
                replacement: ShadowReplacement::ToolResult {
                    content: vec![ContentBlock::text(PREVIEW_TEXT)],
                },
                cause: ShadowCause::OversizedOutput {
                    path: "/tmp/evicted-t1".to_string(),
                    bytes: 900_000,
                    tokens: 50_000,
                },
            })),
        )
        .unwrap();

        let range = SurfaceRange::new(step, step).unwrap();
        let context = project_for_summary(&log, range, SystemPrompt("summarizer".to_string()));

        let tool_node = context
            .nodes()
            .iter()
            .find(|n| n.key() == target)
            .expect("the superseded slot must still project, as its replacement");
        assert!(tool_node.shadowed());
        match tool_node.body() {
            NodeBody::ToolResult {
                call,
                content,
                is_error,
            } => {
                assert_eq!(call, &ToolCallId::new("t1"));
                assert_eq!(content, &vec![ContentBlock::text(PREVIEW_TEXT)]);
                assert!(!is_error, "the original t1 result was not an error");
            }
            other => panic!("expected a ToolResult replacement, got {other:?}"),
        }
        // The original (un-evicted) body must not also appear.
        assert!(!context.nodes().iter().any(|n| match n.body() {
            NodeBody::ToolResult { content, .. } => {
                content == &vec![ContentBlock::text("thousands of lines of build output")]
            }
            _ => false,
        }));
    }

    #[test]
    fn summary_context_over_a_range_with_no_nodes_is_empty() {
        let mut log = log_with_preamble();
        let mut ts = 1u64;
        for step in 0..3u32 {
            append_step_pair(&mut log, &mut ts, step);
        }

        // Steps 10..=11 exist nowhere in this log.
        let range = SurfaceRange::new(StepId::new(0, 10), StepId::new(0, 11)).unwrap();
        let context = project_for_summary(&log, range, SystemPrompt("summarizer".to_string()));

        assert!(context.is_empty());
        assert!(context.nodes().is_empty());
        // The narrowing is deliberate, not accidental emptiness of the log itself.
        assert!(!project(&log).is_empty());
    }

    #[test]
    fn summary_context_replace_generation_is_the_log_wide_count() {
        let mut log = log_with_preamble();
        let mut ts = 1u64;
        for step in 0..4u32 {
            append_step_pair(&mut log, &mut ts, step);
        }
        let replace_range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 1)).unwrap();
        log.append(
            Timestamp(ts),
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Replace {
                    range: replace_range,
                },
                replacement: ShadowReplacement::User {
                    content: vec![ContentBlock::text("<summary>")],
                },
                cause: ShadowCause::Summary {
                    model: "test-model".to_string(),
                    tokens_before: 100,
                    tokens_after: 10,
                },
            })),
        )
        .unwrap();

        let ordinary = project(&log);
        // A narrow range that doesn't even contain the Replace: `replace_generation` is
        // still the log-wide count, because it is a fact about the log, not the slice.
        let narrow_range = SurfaceRange::new(StepId::new(0, 2), StepId::new(0, 3)).unwrap();
        let summary = project_for_summary(&log, narrow_range, SystemPrompt("s".to_string()));

        assert_eq!(summary.replace_generation(), ordinary.replace_generation());
        assert_eq!(summary.replace_generation(), 1);
    }
}
