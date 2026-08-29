//! Log-only events: everything the harness observes, decides, measures, and fails at.
//!
//! None of this is model-visible; `project()` (Task 5) ignores every `JournalEvent`. This
//! is where the error taxonomy (docs/design.md 4.3) and cache-break instrumentation
//! (docs/design.md 2.7 / 3.10) become durable data.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::content::ContentBlock;
use crate::error::{HarnessError, Recovery};
use crate::ids::{Seq, SessionId, SteerItemId, StepId, ToolCallId, TurnId};
use crate::metrics::MetricSample;
use crate::surface::{StopReason, SyntheticReason};
use crate::surface_key::SurfaceRange;

/// Log-only events. Never model-visible; `project()` ignores every one of them.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JournalEvent {
    /// Opens a session's log; without it there is no record of what model or working
    /// directory the session ran under.
    SessionStarted {
        /// The working directory the harness ran in.
        cwd: String,
        /// The model the session started with.
        model: String,
        /// Child-session link (docs/design.md 2.9). Vocabulary only — subagents are
        /// deferred.
        parent: Option<ParentLink>,
        /// Set when this session began as a fork of another, rather than a fresh spawn.
        forked_from: Option<ParentLink>,
    },
    /// Closes a session's log, recording why it ended.
    SessionEnded {
        /// Why the session ended.
        reason: SessionEndReason,
    },
    /// The operator removed this session from the default listing (`session/delete`). NOTHING
    /// is deleted: the row, every event, `session/resume`, and `log/export` are all unchanged,
    /// and `session/list` can be asked for hidden sessions explicitly. Deletion of the FILE
    /// remains what it always was — the user's, with `rm` (gui.md §7.4).
    SessionHidden,

    /// Marks where a turn begins, and what triggered it.
    TurnStarted {
        /// The turn beginning.
        turn: TurnId,
        /// What triggered this turn.
        trigger: TurnTrigger,
    },
    /// Marks where a turn ends, and why.
    TurnEnded {
        /// The turn ending.
        turn: TurnId,
        /// Why the turn ended.
        reason: TurnEndReason,
    },
    /// Marks where a step begins, so request and tool events can be attributed to it.
    StepStarted {
        /// The step beginning.
        step: StepId,
    },
    /// Marks where a step ends.
    StepEnded {
        /// The step ending.
        step: StepId,
    },

    /// Records a provider request being sent, including the cache-prefix digest it was
    /// built against.
    RequestStarted {
        /// The step this request belongs to.
        step: StepId,
        /// The model the request was sent to.
        model: String,
        /// Digest of the cache prefix the request was built on.
        prefix_digest: String,
        /// Digest of the request's non-prefix parameters.
        params_digest: String,
    },
    /// Records a provider request completing successfully.
    RequestFinished {
        /// The step this request belongs to.
        step: StepId,
        /// Why the model stopped generating.
        stop_reason: StopReason,
    },
    /// Records a provider request failing.
    RequestFailed {
        /// The step this request belongs to.
        step: StepId,
        /// The failure and how the harness responded.
        error: HarnessError,
    },
    /// One streamed fragment of a request's response, kept so a crash mid-stream can be
    /// replayed instead of losing partial output.
    StreamDelta {
        /// The step this delta belongs to.
        step: StepId,
        /// Which content block within the response this delta extends.
        block: u32,
        /// The fragment itself.
        delta: Delta,
    },

    /// Records a tool call being dispatched for execution.
    ToolCallDispatched {
        /// Identifies this call, correlating it with its eventual outcome.
        call: ToolCallId,
        /// The step this call belongs to.
        step: StepId,
        /// Position within the step's `Results` lane.
        slot: u16,
        /// The tool's name, as issued by the model.
        name: String,
        /// The tool's arguments, opaque to `events`. `unknown`, never `any` — same rule as
        /// `ToolCallRef.args` (spec §3.4 rule 1); this is the fourth opaque field in the
        /// closure, found by grepping for `serde_json::Value` rather than trusting the task
        /// text's own three-field list (`ToolCallRef.args`, `ApprovalPrompt.args`,
        /// `ToolSchemaSnapshot.input_schema`) to be exhaustive.
        #[ts(type = "unknown")]
        args: serde_json::Value,
    },
    /// Records a tool call that never ran.
    /// MUST be followed by a synthetic `ToolResult` for the same call (docs/design.md
    /// 2.4).
    ToolCallSkipped {
        /// Identifies the skipped call.
        call: ToolCallId,
        /// The step this call belongs to.
        step: StepId,
        /// Position within the step's `Results` lane.
        slot: u16,
        /// Why the call never ran.
        reason: SyntheticReason,
    },
    /// Live UI progress. Never model content.
    ToolProgress {
        /// The call this progress update belongs to.
        call: ToolCallId,
        /// The progress message.
        message: String,
    },
    /// Records a tool call completing, and how long it took.
    ToolCallFinished {
        /// The call that finished.
        call: ToolCallId,
        /// Wall-clock duration of the call, in milliseconds.
        ///
        /// `#[ts(type = "number")]` (bigint settlement, web-client-plan.md Task 10/11
        /// coordinator addendum): a tool call's wall-clock duration is bounded by
        /// `MAX_STEPS_PER_TURN` and human patience, nowhere near
        /// `Number.MAX_SAFE_INTEGER` (2^53 - 1 ms ≈ 285,616 years) — settled as `number`
        /// at the source rather than left as an opaque `bigint` the codec would need to
        /// special-case.
        #[ts(type = "number")]
        duration_ms: u64,
    },

    /// Records that a tool call needs human approval before it can run.
    ApprovalRequested {
        /// The call awaiting approval.
        call: ToolCallId,
        /// A human-readable summary of what the call would do.
        summary: String,
        /// The policy that required approval.
        policy: String,
    },
    /// Records the human's (or policy's) approval decision.
    ApprovalDecided {
        /// The call the decision applies to.
        call: ToolCallId,
        /// The decision made.
        decision: ApprovalDecision,
    },

    /// Records operator input arriving mid-turn, before it is drained onto the surface.
    SteeringEnqueued {
        /// Identifies this steering item.
        item: SteerItemId,
        /// Which channel the item arrived on.
        channel: SteerChannel,
        /// How the item should be drained.
        drain: DrainMode,
        /// Held durably so a crash between enqueue and drain cannot lose operator input.
        content: Vec<ContentBlock>,
    },
    /// Records a steering item being drained onto the surface as a `UserMessage`.
    SteeringDrained {
        /// The item drained.
        item: SteerItemId,
        /// `into` is the `Seq` of the `UserMessage` surface event this item became.
        into: Seq,
    },
    /// Records a steering item being discarded instead of drained.
    SteeringDropped {
        /// The item dropped.
        item: SteerItemId,
        /// Why it was dropped.
        reason: String,
    },

    /// Records any failure the harness observed, independent of what produced it.
    ErrorOccurred {
        /// The failure and how the harness responded.
        error: HarnessError,
    },
    /// Records a retry being scheduled after a failure.
    RetryScheduled {
        /// Which attempt this is, counting from 1.
        attempt: u32,
        /// How long the harness waited before retrying, in milliseconds.
        ///
        /// `#[ts(type = "number")]` (bigint settlement, same reasoning as
        /// `ToolCallFinished::duration_ms`): a backoff delay is bounded by the recovery
        /// ladder's own ceiling, far under `Number.MAX_SAFE_INTEGER`.
        #[ts(type = "number")]
        delay_ms: u64,
        /// The failure that triggered the retry.
        error: HarnessError,
    },
    /// Records a recovery action being applied, independent of the error that triggered
    /// it.
    RecoveryApplied {
        /// The recovery applied.
        recovery: Recovery,
        /// A human-readable description of what was done.
        detail: String,
    },

    /// Records a compaction beginning, and over which steps.
    CompactionStarted {
        /// The steps being compacted.
        range: SurfaceRange,
        /// The compaction strategy used.
        strategy: CompactionStrategy,
    },
    /// Records a compaction completing successfully.
    CompactionCompleted {
        /// The `Seq` of the `Shadow` surface event the compaction produced.
        shadow: Seq,
    },
    /// Audit-before-accept: a summary was produced and rejected; history stays intact.
    CompactionRejected {
        /// Why the summary was rejected.
        reason: String,
    },

    /// One numeric observation: tokens, cache behavior, or latency.
    Metric {
        /// The observation itself.
        sample: MetricSample,
    },

    /// Records a child session being spawned from a tool call (docs/design.md 2.9).
    ChildSpawned {
        /// The spawned session.
        child: SessionId,
        /// The tool call that spawned it.
        call: ToolCallId,
    },
    /// Records a child session's outcome once it settles.
    ChildSettled {
        /// The child session that settled.
        child: SessionId,
        /// How it settled.
        outcome: ChildOutcome,
    },
}

impl JournalEvent {
    /// The number of members in the closed set. Mirrors `SurfaceEvent::VARIANTS`
    /// (`crates/events/src/surface.rs`). 28 -> 29 (web-client-plan.md's own coordinator
    /// addendum, 2026-08-29): the protocol amendments added one variant since the plan text
    /// was written — `kinds_are_unique_and_snake_case` is the census that would have caught a
    /// silent drift here.
    pub const VARIANTS: usize = 29;

    /// The wire discriminant of every member, in declaration order — mirrors
    /// `SurfaceEvent::NAMES`. `JournalEvent` had `kind()` and a census
    /// (`kinds_are_unique_and_snake_case`) but no name list until web-client-plan.md Task 3:
    /// `ts-rs`'s exhaustiveness table (Global Constraint 16d) needs the same fixed-length,
    /// declaration-order array `SurfaceEvent` already exposes.
    pub const NAMES: [&'static str; Self::VARIANTS] = [
        "session_started",
        "session_ended",
        "session_hidden",
        "turn_started",
        "turn_ended",
        "step_started",
        "step_ended",
        "request_started",
        "request_finished",
        "request_failed",
        "stream_delta",
        "tool_call_dispatched",
        "tool_call_skipped",
        "tool_progress",
        "tool_call_finished",
        "approval_requested",
        "approval_decided",
        "steering_enqueued",
        "steering_drained",
        "steering_dropped",
        "error_occurred",
        "retry_scheduled",
        "recovery_applied",
        "compaction_started",
        "compaction_completed",
        "compaction_rejected",
        "metric",
        "child_spawned",
        "child_settled",
    ];

    /// Stable string for the SQLite `kind` column. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str {
        match self {
            JournalEvent::SessionStarted { .. } => "session_started",
            JournalEvent::SessionEnded { .. } => "session_ended",
            JournalEvent::SessionHidden => "session_hidden",
            JournalEvent::TurnStarted { .. } => "turn_started",
            JournalEvent::TurnEnded { .. } => "turn_ended",
            JournalEvent::StepStarted { .. } => "step_started",
            JournalEvent::StepEnded { .. } => "step_ended",
            JournalEvent::RequestStarted { .. } => "request_started",
            JournalEvent::RequestFinished { .. } => "request_finished",
            JournalEvent::RequestFailed { .. } => "request_failed",
            JournalEvent::StreamDelta { .. } => "stream_delta",
            JournalEvent::ToolCallDispatched { .. } => "tool_call_dispatched",
            JournalEvent::ToolCallSkipped { .. } => "tool_call_skipped",
            JournalEvent::ToolProgress { .. } => "tool_progress",
            JournalEvent::ToolCallFinished { .. } => "tool_call_finished",
            JournalEvent::ApprovalRequested { .. } => "approval_requested",
            JournalEvent::ApprovalDecided { .. } => "approval_decided",
            JournalEvent::SteeringEnqueued { .. } => "steering_enqueued",
            JournalEvent::SteeringDrained { .. } => "steering_drained",
            JournalEvent::SteeringDropped { .. } => "steering_dropped",
            JournalEvent::ErrorOccurred { .. } => "error_occurred",
            JournalEvent::RetryScheduled { .. } => "retry_scheduled",
            JournalEvent::RecoveryApplied { .. } => "recovery_applied",
            JournalEvent::CompactionStarted { .. } => "compaction_started",
            JournalEvent::CompactionCompleted { .. } => "compaction_completed",
            JournalEvent::CompactionRejected { .. } => "compaction_rejected",
            JournalEvent::Metric { .. } => "metric",
            JournalEvent::ChildSpawned { .. } => "child_spawned",
            JournalEvent::ChildSettled { .. } => "child_settled",
        }
    }

    /// The turn this event belongs to, when derivable from a `turn` or `step` field.
    pub fn turn(&self) -> Option<TurnId> {
        match self {
            JournalEvent::TurnStarted { turn, .. } => Some(*turn),
            JournalEvent::TurnEnded { turn, .. } => Some(*turn),
            JournalEvent::StepStarted { step }
            | JournalEvent::StepEnded { step }
            | JournalEvent::RequestStarted { step, .. }
            | JournalEvent::RequestFinished { step, .. }
            | JournalEvent::RequestFailed { step, .. }
            | JournalEvent::StreamDelta { step, .. }
            | JournalEvent::ToolCallDispatched { step, .. }
            | JournalEvent::ToolCallSkipped { step, .. } => Some(step.turn),
            _ => None,
        }
    }

    /// The step this event belongs to, when it carries one.
    pub fn step(&self) -> Option<StepId> {
        match self {
            JournalEvent::StepStarted { step }
            | JournalEvent::StepEnded { step }
            | JournalEvent::RequestStarted { step, .. }
            | JournalEvent::RequestFinished { step, .. }
            | JournalEvent::RequestFailed { step, .. }
            | JournalEvent::StreamDelta { step, .. }
            | JournalEvent::ToolCallDispatched { step, .. }
            | JournalEvent::ToolCallSkipped { step, .. } => Some(*step),
            _ => None,
        }
    }
}

/// Links a session to another it was spawned from or forked from (docs/design.md 2.9).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct ParentLink {
    /// The other session.
    pub session: SessionId,
    /// The `Seq` in the other session's log this link corresponds to.
    pub at: Seq,
}

/// One streamed fragment of a response.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Delta {
    /// A fragment of assistant text.
    Text {
        /// The fragment.
        text: String,
    },
    /// A fragment of the model's private reasoning.
    Thinking {
        /// The fragment.
        text: String,
    },
    /// A fragment of a tool call's JSON arguments, streamed incrementally.
    ToolArgs {
        /// The call this fragment belongs to.
        call: ToolCallId,
        /// The raw JSON fragment, possibly a partial token that is not valid JSON on
        /// its own.
        json_fragment: String,
    },
}

impl Delta {
    /// The number of members in the closed set (web-client-plan.md Task 10/11 coordinator
    /// addendum item 5's kinds.ts census mandate).
    pub const VARIANTS: usize = 3;

    /// The wire discriminant of every member, in declaration order — the `#[serde(tag =
    /// "type")]` value each variant serializes as.
    pub const NAMES: [&'static str; Self::VARIANTS] = ["text", "thinking", "tool_args"];

    /// The wire discriminant of this value. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str {
        match self {
            Delta::Text { .. } => "text",
            Delta::Thinking { .. } => "thinking",
            Delta::ToolArgs { .. } => "tool_args",
        }
    }
}

#[cfg(test)]
mod delta_census_tests {
    use super::*;

    /// Pins `Delta::NAMES` against every real variant's `kind()`.
    #[test]
    fn kind_matches_names() {
        let values = [
            Delta::Text {
                text: String::new(),
            },
            Delta::Thinking {
                text: String::new(),
            },
            Delta::ToolArgs {
                call: ToolCallId::new("c"),
                json_fragment: String::new(),
            },
        ];
        let kinds: Vec<&'static str> = values.iter().map(Delta::kind).collect();
        assert_eq!(kinds, Delta::NAMES);
    }
}

/// What triggered a turn to start.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TurnTrigger {
    /// The human typed a new message.
    UserInput,
    /// The harness continued automatically after a completed turn.
    FollowUp,
    /// The session resumed after being reopened.
    Resume,
    /// The turn is being replayed from the log, not driven live.
    Replay,
}

/// Why a turn ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TurnEndReason {
    /// The turn ran to normal completion.
    Completed,
    /// The turn was aborted.
    Aborted,
    /// The turn ended due to an unrecovered error.
    Error,
    /// The turn hit its step budget.
    MaxSteps,
    /// Appended by crash recovery only. No loop path emits it, so its presence in a log
    /// unambiguously means the process died mid-turn.
    Interrupted,
}

/// Why a session ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SessionEndReason {
    /// The session was closed normally.
    Closed,
    /// The session was aborted.
    Aborted,
    /// The session ended due to an unrecovered error.
    Error,
}

/// A decision on a pending tool-call approval.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Approved for this call only.
    AllowOnce,
    /// Approved for this call and all future matching calls.
    AllowAlways,
    /// Denied.
    Deny,
    /// The approval request was cancelled before a decision was made.
    Cancelled,
    /// No decision arrived before the approval window closed.
    TimedOut,
}

/// Which channel a steering item arrived on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SteerChannel {
    /// Submitted while the assistant was mid-turn.
    Steer,
    /// Submitted after a turn completed.
    FollowUp,
}

/// How a batch of steering items should be drained onto the surface.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DrainMode {
    /// Drain every pending item at once.
    All,
    /// Drain a single item at a time.
    OneAtATime,
}

/// Which compaction strategy was used.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStrategy {
    /// Old steps were dropped outright.
    Prune,
    /// Old steps were replaced with a generated summary.
    Summarize,
}

/// How a child session settled.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ChildOutcome {
    /// The child completed successfully.
    Completed,
    /// The child failed.
    Failed,
    /// The child was aborted.
    Aborted,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::ErrorClass;
    use crate::error::ErrorSource;
    use crate::ids::{SessionId, SteerItemId, StepId, ToolCallId, TurnId};
    use crate::metrics::{CacheBreakReason, LatencyPhase};
    use crate::surface::SyntheticReason;

    fn sample_harness_error() -> HarnessError {
        HarnessError {
            class: ErrorClass::RateLimit,
            recovery: Recovery::Retry,
            message: "rate limited".to_string(),
            retry_after_ms: Some(30_000),
            source: ErrorSource::Provider {
                name: "anthropic".to_string(),
                status: Some(429),
            },
        }
    }

    /// One value of every `JournalEvent` variant, in declaration order. The guard against
    /// a variant that cannot be encoded.
    fn all_variants() -> Vec<JournalEvent> {
        vec![
            JournalEvent::SessionStarted {
                cwd: "/repo".to_string(),
                model: "claude".to_string(),
                parent: Some(ParentLink {
                    session: SessionId::new("parent-session"),
                    at: Seq(3),
                }),
                forked_from: None,
            },
            JournalEvent::SessionEnded {
                reason: SessionEndReason::Closed,
            },
            JournalEvent::SessionHidden,
            JournalEvent::TurnStarted {
                turn: TurnId(1),
                trigger: TurnTrigger::UserInput,
            },
            JournalEvent::TurnEnded {
                turn: TurnId(1),
                reason: TurnEndReason::Completed,
            },
            JournalEvent::StepStarted {
                step: StepId::new(1, 2),
            },
            JournalEvent::StepEnded {
                step: StepId::new(1, 2),
            },
            JournalEvent::RequestStarted {
                step: StepId::new(1, 2),
                model: "claude".to_string(),
                prefix_digest: "abc".to_string(),
                params_digest: "def".to_string(),
            },
            JournalEvent::RequestFinished {
                step: StepId::new(1, 2),
                stop_reason: StopReason::EndTurn,
            },
            JournalEvent::RequestFailed {
                step: StepId::new(1, 2),
                error: sample_harness_error(),
            },
            JournalEvent::StreamDelta {
                step: StepId::new(0, 0),
                block: 0,
                delta: Delta::ToolArgs {
                    call: ToolCallId::new("t1"),
                    json_fragment: "{\"pa".to_string(),
                },
            },
            JournalEvent::ToolCallDispatched {
                call: ToolCallId::new("t1"),
                step: StepId::new(1, 2),
                slot: 0,
                name: "read_file".to_string(),
                args: serde_json::json!({"path": "a.txt"}),
            },
            JournalEvent::ToolCallSkipped {
                call: ToolCallId::new("t2"),
                step: StepId::new(1, 2),
                slot: 1,
                reason: SyntheticReason::SteeredAway,
            },
            JournalEvent::ToolProgress {
                call: ToolCallId::new("t1"),
                message: "50% done".to_string(),
            },
            JournalEvent::ToolCallFinished {
                call: ToolCallId::new("t1"),
                duration_ms: 120,
            },
            JournalEvent::ApprovalRequested {
                call: ToolCallId::new("t1"),
                summary: "write to disk".to_string(),
                policy: "fs-write".to_string(),
            },
            JournalEvent::ApprovalDecided {
                call: ToolCallId::new("t1"),
                decision: ApprovalDecision::AllowOnce,
            },
            JournalEvent::SteeringEnqueued {
                item: SteerItemId::new("i1"),
                channel: SteerChannel::Steer,
                drain: DrainMode::All,
                content: vec![ContentBlock::text("hold on")],
            },
            JournalEvent::SteeringDrained {
                item: SteerItemId::new("i1"),
                into: Seq(9),
            },
            JournalEvent::SteeringDropped {
                item: SteerItemId::new("i1"),
                reason: "superseded by a later item".to_string(),
            },
            JournalEvent::ErrorOccurred {
                error: sample_harness_error(),
            },
            JournalEvent::RetryScheduled {
                attempt: 1,
                delay_ms: 1_000,
                error: sample_harness_error(),
            },
            JournalEvent::RecoveryApplied {
                recovery: Recovery::Rotate,
                detail: "switched provider".to_string(),
            },
            JournalEvent::CompactionStarted {
                range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap(),
                strategy: CompactionStrategy::Summarize,
            },
            JournalEvent::CompactionCompleted { shadow: Seq(42) },
            JournalEvent::CompactionRejected {
                reason: "summary too long".to_string(),
            },
            JournalEvent::Metric {
                sample: MetricSample::Latency {
                    phase: LatencyPhase::Request,
                    ms: 500,
                },
            },
            JournalEvent::ChildSpawned {
                child: SessionId::new("child-1"),
                call: ToolCallId::new("t1"),
            },
            JournalEvent::ChildSettled {
                child: SessionId::new("child-1"),
                outcome: ChildOutcome::Completed,
            },
        ]
    }

    #[test]
    fn every_journal_variant_round_trips() {
        let events = all_variants();
        assert_eq!(events.len(), 29, "JournalEvent has 29 variants");
        let json = serde_json::to_string(&events).unwrap();
        let round_tripped: Vec<JournalEvent> = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, events);
    }

    /// Ruling C1: `SessionHidden` is a journal event, appended once by `session/delete`
    /// (`server::SessionStore::hide_session`, Task 12) — never model-visible, so it carries no
    /// fields. Pinned by name, not just by inclusion in `all_variants()`, because `"session_
    /// hidden"` is the SQLite `kind` column value a store migration or a hand-written query
    /// could reasonably depend on.
    #[test]
    fn journal_kind_census() {
        assert_eq!(JournalEvent::SessionHidden.kind(), "session_hidden");
        let json = serde_json::to_string(&JournalEvent::SessionHidden).unwrap();
        assert_eq!(json, r#"{"type":"session_hidden"}"#);
        let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, JournalEvent::SessionHidden);
    }

    // Task 10: `SyntheticReason::TruncatedBatch` also appears here — the other place
    // `SyntheticReason` is embedded, besides `events::ToolOutcome::Synthetic` (see
    // `surface::tests::truncated_batch_round_trips`).
    #[test]
    fn tool_call_skipped_truncated_batch_round_trips() {
        let event = JournalEvent::ToolCallSkipped {
            call: ToolCallId::new("t3"),
            step: StepId::new(1, 2),
            slot: 2,
            reason: SyntheticReason::TruncatedBatch,
        };
        let json = serde_json::to_string(&event).unwrap();
        assert!(
            json.contains("\"reason\":\"truncated_batch\""),
            "missing truncated_batch reason in {json}"
        );
        let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, event);
    }

    #[test]
    fn kinds_are_unique_and_snake_case() {
        let events = all_variants();
        let kinds: Vec<&'static str> = events.iter().map(JournalEvent::kind).collect();

        // `JournalEvent::VARIANTS`/`NAMES` (web-client-plan.md Task 3), mirroring
        // `SurfaceEvent::VARIANTS`/`NAMES` (`crates/events/src/surface.rs`): `NAMES` must have
        // exactly `VARIANTS` entries and equal `all_variants().map(kind)` in declaration order —
        // the direct analogue of `kind_matches_names` (`surface.rs`), extended onto this
        // existing census rather than duplicated into a parallel test.
        assert_eq!(
            JournalEvent::NAMES.len(),
            JournalEvent::VARIANTS,
            "NAMES must have exactly VARIANTS entries"
        );
        assert_eq!(
            kinds, JournalEvent::NAMES,
            "NAMES must equal all_variants().map(kind) in declaration order"
        );

        let mut sorted = kinds.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), kinds.len(), "duplicate kind() string found");

        for kind in &kinds {
            assert!(!kind.is_empty(), "kind() must not be empty");
            let mut chars = kind.chars();
            let first = chars.next().unwrap();
            assert!(
                first.is_ascii_lowercase(),
                "{kind} must start with a lowercase ascii letter"
            );
            for c in chars {
                assert!(
                    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_',
                    "{kind} contains illegal character {c:?}"
                );
            }
        }
    }

    #[test]
    fn step_and_turn_accessors() {
        let step_started = JournalEvent::StepStarted {
            step: StepId::new(1, 2),
        };
        assert_eq!(step_started.step(), Some(StepId::new(1, 2)));
        assert_eq!(step_started.turn(), Some(TurnId(1)));

        let metric = JournalEvent::Metric {
            sample: MetricSample::Latency {
                phase: LatencyPhase::Request,
                ms: 1,
            },
        };
        assert_eq!(metric.step(), None);
        assert_eq!(metric.turn(), None);
    }

    #[test]
    fn stream_delta_json_shape() {
        let event = JournalEvent::StreamDelta {
            step: StepId::new(0, 0),
            block: 0,
            delta: Delta::ToolArgs {
                call: ToolCallId::new("t1"),
                json_fragment: "{\"pa".to_string(),
            },
        };
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(
            json,
            r#"{"type":"stream_delta","step":{"turn":0,"step":0},"block":0,"delta":{"type":"tool_args","call":"t1","json_fragment":"{\"pa"}}"#
        );
    }

    #[test]
    fn harness_error_round_trip() {
        let error = sample_harness_error();
        let json = serde_json::to_string(&error).unwrap();
        assert!(
            json.contains("\"source\":\"provider\""),
            "missing source discriminant in {json}"
        );
        let round_tripped: HarnessError = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, error);
    }

    #[test]
    fn interrupted_is_reachable_only_as_data() {
        // Documents the crash-recovery contract; the behavior that appends it lives in
        // `server`, not here.
        let json = serde_json::to_string(&TurnEndReason::Interrupted).unwrap();
        assert_eq!(json, "\"interrupted\"");
    }

    /// Test 3 (web-client-plan.md Task 3): `TS::decl()` for `JournalEvent`, the largest closed
    /// set in the closure (29 variants), must still be narrowable by its `"type"` tag.
    #[test]
    fn journal_event_decl_is_narrowable_by_type() {
        let decl = JournalEvent::decl(&ts_rs::Config::default());
        assert!(
            decl.contains("type"),
            "JournalEvent::decl() must be narrowable by its \"type\" tag, got: {decl}"
        );
    }

    /// Same discipline for `Delta` (`JournalEvent::StreamDelta`'s payload).
    #[test]
    fn delta_decl_is_narrowable_by_type() {
        let decl = Delta::decl(&ts_rs::Config::default());
        assert!(
            decl.contains("type"),
            "Delta::decl() must be narrowable by its \"type\" tag, got: {decl}"
        );
    }

    #[test]
    fn metric_variants_round_trip() {
        let samples = [
            MetricSample::Tokens {
                model: "claude".to_string(),
                input: 100,
                output: 50,
                cache_read: 10,
                cache_write: 5,
            },
            MetricSample::CachePrefix {
                hit: false,
                prefix_digest: "abc123".to_string(),
                break_reason: Some(CacheBreakReason::HistoryRewritten),
            },
            MetricSample::Latency {
                phase: LatencyPhase::TimeToFirstToken,
                ms: 250,
            },
        ];
        for sample in samples {
            let json = serde_json::to_string(&sample).unwrap();
            let round_tripped: MetricSample = serde_json::from_str(&json).unwrap();
            assert_eq!(round_tripped, sample);
        }
    }
}
