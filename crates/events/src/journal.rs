//! Log-only events: everything the harness observes, decides, measures, and fails at.
//!
//! None of this is model-visible; `project()` (Task 5) ignores every `JournalEvent`. This
//! is where the error taxonomy (docs/design.md 4.3) and cache-break instrumentation
//! (docs/design.md 2.7 / 3.10) become durable data.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::content::ContentBlock;
use crate::error::{HarnessError, Recovery};
use crate::hooks::{HookDecision, HookHandlerId, HookOutcome, HookPoint};
use crate::ids::{ObjectId, Seq, SessionId, SteerItemId, StepId, ToolCallId, TurnId};
use crate::mcp::{McpFingerprint, McpStatus, McpToolDigest};
use crate::metrics::MetricSample;
use crate::mode::PermissionMode;
use crate::surface::{StopReason, SyntheticReason};
use crate::surface_key::SurfaceRange;
use crate::todo::TodoItem;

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
        /// When the worker entered the tool, after approval. Speculative reads can
        /// start before their dispatch is logged.
        started_at: crate::Timestamp,
        /// Actual shell status. Absent when the tool did not invoke the executor.
        process: Option<CheckProcess>,
        /// Time inside the tool, excluding approval and waiting for other slots.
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

    /// What the workspace looked like on either side of one turn (docs/design/diffs.md §4).
    /// Appended by `server` exactly once per turn, after `TurnEnded`. Never model-visible.
    WorkspaceSnapshotted {
        /// The turn this snapshot brackets.
        turn: TurnId,
        /// What happened. `Captured` carries the two object ids that determine the diff text;
        /// every other variant is an honest label, never an error (docs/design/diffs.md §3).
        status: VcsStatus,
        /// The per-file manifest, bounded by `vcs::config::MAX_MANIFEST_FILES`. Empty for
        /// every non-`Captured` status, and empty for a turn that changed nothing.
        files: Vec<FileChange>,
        /// `true` when the change set exceeded the manifest bound and `files` is a prefix.
        /// The count that was elided rides `omitted_files` rather than being inferable.
        truncated: bool,
        /// How many files the manifest could not carry. `0` unless `truncated`.
        omitted_files: u32,
        /// Evidence for the user's exact commands, measured against this turn's head.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        verification: Option<Box<Verification>>,
    },

    /// The todo list as the `todo` tool ACCEPTED it (docs/design/todo.md §4). Appended by
    /// `core` exactly once per accepted `todo` call, beside that call's `ToolResult`. Never
    /// model-visible: the model's copy is the `ToolResult` echo (spec §3.2) and, after a
    /// compaction, the re-injected `UserMessage` (spec §5). A REJECTED call appends no
    /// `TodoUpdated`, which is what makes "the newest one" mean "the newest accepted list"
    /// without re-running validation.
    TodoUpdated {
        /// The tool call that wrote this list. Ties the mirror to its own `ToolCallDispatched`
        /// and `ToolResult`; the envelope `Seq` supplies the ordering.
        call: ToolCallId,
        /// The accepted list, in submitted order. `Vec`, never a map — order is identity
        /// (spec §2.1) and CLAUDE.md's determinism rule forbids the alternative. An empty
        /// `Vec` is a real value: the model clearing its plan.
        todos: Vec<TodoItem>,
    },

    /// One scan across the ranked skill roots (docs/design/skills.md §3, §8.2, verbatim field
    /// list). Appended once — at `session/create` (skills-plan.md Task 10), never re-appended
    /// within a session (Ruling S9, §4.5's frozen-catalog split) even though this record
    /// captures a genuinely live scan. Never model-visible: the model's own copy of the catalog
    /// is the `UserMessage` it landed in (§4.3); this event is what makes "why isn't my skill
    /// listed" answerable from `log/events` alone, with no re-scan and no guessing (§8.2).
    SkillIndexed {
        /// The outcome of scanning each of the ranked roots, in rank order.
        roots: Vec<ScannedRootRecord>,
        /// Every skill that was found, validated, and listed. Sorted by name (skills.md §3.2).
        listed: Vec<SkillRecord>,
        /// Every candidate directory that did not become a listed skill, with why. Sorted by
        /// `(root_rank, name)` (skills.md §3.2).
        skipped: Vec<SkillSkipRecord>,
        /// SHA-256 of the rendered catalog text, hex-encoded.
        catalog_digest: String,
        /// `false` when the index was empty and no catalog `UserMessage` was appended at all
        /// (skills.md §4.3) — the digest above still describes what an empty catalog would
        /// have rendered to, for provenance, even though nothing was appended.
        catalog_appended: bool,
    },
    /// One skill invocation expanded into a prelude `UserMessage` (docs/design/skills.md §5.3,
    /// §8.2, verbatim field list). Per-invocation provenance, appended alongside the expanded
    /// `UserMessage` each `turn/submit.skills` entry produces (skills-plan.md Task 10) — the
    /// log stores the fully expanded body text on the surface (§8.1's ruling); this event
    /// records identity (path, root, SHA-256, byte length) for provenance only, never the body
    /// itself, so a `SKILL.md` edited or deleted after the fact cannot change what a replay
    /// shows the model.
    SkillExpanded {
        /// The invoked skill's name.
        name: String,
        /// Which of the ranked roots it was found under.
        root_rank: u8,
        /// The skill's own directory — `<root>/<name>/`.
        path: String,
        /// SHA-256 of the expanded body text, hex-encoded.
        sha256: String,
        /// The expanded body's size in bytes.
        body_bytes: u32,
        /// Whether the invocation carried `arguments`.
        arguments_present: bool,
        /// `false` when the invocation had `arguments` but no `$ARGUMENTS` occurrence, so
        /// skills.md §6.1's trailing-block fallback was used instead of substitution.
        substituted: bool,
        /// The step the expanded `UserMessage` was appended to.
        step: StepId,
        /// The prelude slot the expanded `UserMessage` took. skills.md §4.4 made the human's
        /// own slot index unstable, so an investigator reading a log needs this mapping written
        /// down rather than inferred.
        slot: u16,
    },

    /// What one MCP server was, and what it answered, the first time a session touched it —
    /// and again whenever its observed fingerprint stops matching the pinned one (docs/design/
    /// mcp.md §6.3). Appended by `server`. Never model-visible.
    McpServerObserved {
        /// The configured name, from `.mcp.json`'s `mcpServers` key.
        server: String,
        /// What happened. Every non-`Ready` variant is an honest label, never an error (§5.2).
        status: McpStatus,
        /// The definition fingerprint observed now.
        observed: McpFingerprint,
        /// The fingerprint currently pinned, when one is. `Some(f)` with `f != observed` is the
        /// re-ask evidence §2.7 relies on; `None` means this definition was never approved.
        pinned: Option<McpFingerprint>,
        /// Tool names and their schema digests, bounded by `MAX_MANIFEST_TOOLS`. Empty for
        /// every non-`Ready` status. The DIGEST, not the schema — the schema's text lives in
        /// the `mcp_search` `ToolResult` that carries it, and storing it twice is what §2.7
        /// refuses.
        tools: Vec<McpToolDigest>,
    },

    /// One hook handler was dispatched. Paired with exactly one `HookSettled` carrying the
    /// same `handler`. Appended by `server`'s `ToolHooks`/`CompactionHooks` implementor
    /// through the `EventSink` `core` hands it — so the bytes are `server`'s, and four of the
    /// eleven call sites are inside `core` (docs/design/hooks.md §4.2's observers). Never
    /// model-visible.
    HookInvoked {
        /// The open turn, when there is one. `None` for exactly `SessionStart` and
        /// `SessionEnd`, which fire outside any turn; `Some` for the other nine points —
        /// asserted by a total match over `HookPoint` with no `_` arm, so a later point must
        /// be bucketed deliberately (hooks.md §7.1).
        turn: Option<TurnId>,
        /// Where in the loop this handler fired.
        point: HookPoint,
        /// Which configured handler fired.
        handler: HookHandlerId,
        /// The configured matcher, verbatim, so a log reader can see WHY this handler fired.
        matcher: String,
    },

    /// What that handler answered. Appended by `server`. Never model-visible.
    HookSettled {
        /// Mirrors `HookInvoked.turn`: `None` for exactly `SessionStart` and `SessionEnd`.
        turn: Option<TurnId>,
        /// Where in the loop this handler fired.
        point: HookPoint,
        /// Which configured handler answered.
        handler: HookHandlerId,
        /// What the process did (hooks.md §6.3).
        outcome: HookOutcome,
        /// What the harness took from it. The fold (hooks.md §4.3) is a pure function of
        /// these.
        decision: HookDecision,
        /// `None` when the child never exited (missing binary, spawn failure, timeout,
        /// detached).
        exit_code: Option<i32>,
        /// stderr, trimmed and capped at `HOOK_STDERR_CAP`. Never model-visible on its own —
        /// the model sees it only inside the `Synthetic` `ToolResult` a `Deny` produces.
        stderr_summary: String,
        /// hooks.md §0.1 measurement (3), on the wire. `true` when the handler printed an
        /// `updatedInput` this build deliberately did not honor (hooks.md §7.2). Counting
        /// these is the measurement; a field is how it gets counted without anybody writing a
        /// script.
        updated_input_ignored: bool,
        /// Wall-clock time the handler took to answer, in milliseconds.
        ///
        /// `#[ts(type = "number")]` (bigint settlement, same reasoning as
        /// `ToolCallFinished::duration_ms`): a hook's own wall-clock duration is bounded by
        /// `HOOK_TIMEOUT_DEFAULT` (5s) or `HOOK_DETACHED_DEADLINE` for a detached observer,
        /// nowhere near `Number.MAX_SAFE_INTEGER` — settled as `number` at the source rather
        /// than left as an opaque `bigint` the codec would need to special-case. Every other
        /// `u64` wire field in this event carries this brand; this one was omitted when
        /// hooks-plan.md Task 7 landed and is corrected here (hooks-plan.md Task 13's own
        /// "Extra item").
        #[ts(type = "number")]
        duration_ms: u64,
    },

    /// A session's permission mode changed (docs/design/permission-modes.md §5).
    /// Log-only; `project()` ignores it, as it ignores every `JournalEvent`.
    PermissionModeChanged {
        /// The mode in force before this change. A second copy of a fact the log already
        /// carries via the fold (permission-modes.md §5.3) — the alternative is a stateful
        /// fold inside a per-row renderer, in two clients, to print `ask -> plan`; carried
        /// anyway as a deliberate duplication rather than left for review to find.
        from: PermissionMode,
        /// The mode requested.
        to: PermissionMode,
        /// A turn was open when this was requested, so `to` does NOT take effect here — the
        /// turn-start append that follows carries the same `to` with `pending: false` (§5.3).
        pending: bool,
    },

    /// Records that a spawned child was DETACHED — the parent stopped waiting for it and its
    /// result will arrive later as a follow-up (concurrent-turns.md §6.2). Appended to the
    /// PARENT's log, between `ChildSpawned` and the `task` call's `ToolResult`. Never
    /// model-visible.
    ///
    /// It earns its `SCHEMA_VERSION` bump on the recovery side, not the rendering side: with
    /// it, `server::recovery` can tell a crashed BLOCKING child (`ChildSpawned`, no
    /// `ChildDetached`, no `ChildSettled`) from a crashed BACKGROUND one (`ChildDetached`, no
    /// `ChildSettled`) — subagents.md §13 Q10, decidable for the first time
    /// (concurrent-turns-plan.md Task 6, docs/design/concurrent-turns.md §8.2).
    ChildDetached {
        /// The detached session.
        child: SessionId,
        /// The tool call that spawned it.
        call: ToolCallId,
    },
}

impl JournalEvent {
    /// The number of members in the closed set. Mirrors `SurfaceEvent::VARIANTS`
    /// (`crates/events/src/surface.rs`). 28 -> 29 (web-client-plan.md's own coordinator
    /// addendum, 2026-08-29): the protocol amendments added one variant since the plan text
    /// was written — `kinds_are_unique_and_snake_case` is the census that would have caught a
    /// silent drift here.
    ///
    /// 29 -> 30 (diffs-plan.md Task 6, docs/design/diffs.md §4.2, §7): `WorkspaceSnapshotted`.
    ///
    /// 30 -> 31 (todo-plan.md Task 1, docs/design/todo.md §4.2, §7): `TodoUpdated`.
    ///
    /// 31 -> 33 (skills-plan.md Task 7, docs/design/skills.md §8.2 — a delta, never a literal,
    /// per Global Constraint 18): `SkillIndexed` and `SkillExpanded`. Neither is a sixth
    /// surface variant; `project()` continues to ignore both (skills.md §9's hard-constraint
    /// check).
    ///
    /// 33 -> 34 (mcp-plan.md Task 13, docs/design/mcp.md §8 — a delta, never a literal, per
    /// Global Constraint 18): `McpServerObserved`. Not a sixth surface variant either
    /// (mcp.md §8.1); `project()` continues to ignore it.
    ///
    /// 34 -> 36 (hooks-plan.md Task 7, docs/design/hooks.md §7.1, §8 — a delta, never a
    /// literal, per hooks-plan.md Global Constraints 14/15): `HookInvoked` and `HookSettled`,
    /// two variants in one commit, one `SCHEMA_VERSION` bump. Neither is a sixth surface
    /// variant (hooks.md §8.1); `project()` continues to ignore both.
    ///
    /// 36 -> 37 (permission-modes-plan.md Task 4, docs/design/permission-modes.md §6.3, §6.4 —
    /// a delta, never a literal, per Global Constraint 12): `PermissionModeChanged`. Not a
    /// sixth surface variant (permission-modes.md §8.1); `project()` continues to ignore it.
    ///
    /// 37 -> 38 (concurrent-turns-plan.md Task 6, docs/design/concurrent-turns.md §8.1, §8.2 —
    /// a delta, never a literal, per Global Constraint 14 of that plan): `ChildDetached`. Not a
    /// sixth surface variant (concurrent-turns.md §8.4); `project()` continues to ignore it.
    pub const VARIANTS: usize = 38;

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
        "workspace_snapshotted",
        "todo_updated",
        "skill_indexed",
        "skill_expanded",
        "mcp_server_observed",
        "hook_invoked",
        "hook_settled",
        "permission_mode_changed",
        "child_detached",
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
            JournalEvent::WorkspaceSnapshotted { .. } => "workspace_snapshotted",
            JournalEvent::TodoUpdated { .. } => "todo_updated",
            JournalEvent::SkillIndexed { .. } => "skill_indexed",
            JournalEvent::SkillExpanded { .. } => "skill_expanded",
            JournalEvent::McpServerObserved { .. } => "mcp_server_observed",
            JournalEvent::HookInvoked { .. } => "hook_invoked",
            JournalEvent::HookSettled { .. } => "hook_settled",
            JournalEvent::PermissionModeChanged { .. } => "permission_mode_changed",
            JournalEvent::ChildDetached { .. } => "child_detached",
        }
    }

    /// The turn this event belongs to, when derivable from a `turn` or `step` field.
    pub fn turn(&self) -> Option<TurnId> {
        match self {
            JournalEvent::TurnStarted { turn, .. } => Some(*turn),
            JournalEvent::TurnEnded { turn, .. } => Some(*turn),
            JournalEvent::WorkspaceSnapshotted { turn, .. } => Some(*turn),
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

/// Historical evidence. A later edit can invalidate a pass, even outside the harness.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct Verification {
    /// Working directory of the shell, which can be a subdirectory of the repository.
    pub cwd: String,
    /// Git tree of this turn's head snapshot. Unlike commit ids, trees compare by content.
    pub head_tree: Option<ObjectId>,
    /// In the order chosen by the user, including commands that never ran.
    pub checks: Vec<CheckEvidence>,
}

/// The latest attempt to run one requested command in this turn.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct CheckEvidence {
    /// The exact command requested.
    pub command: String,
    /// The executing step, absent if there was no matching shell invocation.
    pub step: Option<StepId>,
    /// Process outcome before the tool renders or truncates any output.
    pub process: CheckProcess,
    /// Workspace contents just before execution.
    pub before: Option<ObjectId>,
    /// Workspace contents just after execution.
    pub after: Option<ObjectId>,
    /// Whether that result applies to the patch at turn end.
    pub verdict: CheckVerdict,
}

/// Deliberately distinct from the tool's success or failure.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckProcess {
    /// No matching process was observed.
    NotRun,
    /// The executor could not obtain a process result.
    ExecutionError,
    /// The shell returned a numeric exit code.
    Exited {
        /// Shell exit code.
        code: i32,
    },
    /// The shell was terminated by a signal.
    Signalled {
        /// Signal number.
        signal: i32,
    },
    /// The process exceeded the shell deadline.
    TimedOut,
}

/// Applicability is separate from the immutable process result.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CheckVerdict {
    /// The command exited zero on this tree.
    Passed,
    /// The command failed on this tree.
    Failed,
    /// The workspace changed between the check and the end of the turn.
    Stale,
    /// No result can be attributed to one stable revision.
    Unavailable {
        /// The source of the uncertainty.
        reason: CheckUnavailable,
    },
}

/// Why a check cannot support a claim about this patch.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CheckUnavailable {
    /// A requested command was skipped, changed, or refused.
    NotRun,
    /// No reliable outcome was obtained.
    ExecutionError,
    /// At least one required Git observation is missing.
    MissingSnapshot,
    /// The before and after trees differ.
    ChangedDuringCheck,
    /// Another turn or tool could write to the same workspace.
    ConcurrentWork,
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
    /// Retroactive tool-output eviction by age (compaction.md §4.2, tier 1) — old tool
    /// outputs superseded in place, not whole steps dropped outright.
    Prune,
    /// Old steps were replaced with a generated summary (compaction.md §4.2, tier 2). A
    /// `Shadow::Replace` requires a `User` replacement — check 6a,
    /// `crates/events/src/log.rs`.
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

/// Which `git` invocation of docs/design/diffs.md §2.5 a [`VcsStatus`] is reporting about.
/// `Probe` is the repository check; `Baseline`/`Head` are the two per-turn captures;
/// `Manifest` and `Render` are the two on-demand derivations. The wire copy of
/// `hephaestus_vcs::status::Stage` (Constraint 4: `vcs` may not depend on `events`, so this
/// crate cannot reuse that type — `server` maps between the two, pinned by a census test in
/// Task 7). Exhaustive matches, no `_` arm (Global Constraint 18): adding a stage must be a
/// compile error everywhere one is matched.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// `git rev-parse --show-toplevel`.
    Probe,
    /// The turn's baseline capture, taken before the turn runs.
    Baseline,
    /// The turn's head capture, taken after the turn runs.
    Head,
    /// `git diff-tree --numstat --name-status -z`.
    Manifest,
    /// `git diff --no-color -M --find-renames`.
    Render,
}

/// The closed set of things a workspace snapshot can report (docs/design/diffs.md §3.2). The
/// wire copy of `hephaestus_vcs::status::VcsStatus` — a deliberate second declaration, not a
/// shared type: Constraint 4 forbids `vcs` depending on `events`, and Constraint 5 makes
/// `server` the mapper between the two, so no `From` impl exists here (`server::vcs_map`,
/// Task 7, pins the two-way census instead). Every entry point in `vcs` is total on this axis:
/// there is no `Result` for "is this a repository" — absence, unavailability, timeout and
/// failure are reported values, never errors (Global Constraint 17). Exhaustive matches, no
/// `_` arm (Global Constraint 18): a new variant must be a compile error everywhere this type
/// is matched. There is no `Full`-style variant that nothing constructs — unlike
/// `sandbox::Enforcement::Full`, `Captured` is genuinely reachable, so this vocabulary has no
/// aspirational member (diffs.md §3.2).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum VcsStatus {
    /// A snapshot was taken.
    Captured {
        /// The repository root (`git rev-parse --show-toplevel`'s output).
        root: String,
        /// The baseline commit object id.
        base: ObjectId,
        /// The head commit object id.
        head: ObjectId,
    },
    /// The workspace is not inside a git repository.
    NoRepository,
    /// `git` is not on `PATH`, or is older than the floor (diffs.md §10 Q11).
    GitUnavailable {
        /// A trimmed, bounded diagnostic (`vcs::config::MAX_STDERR_BYTES`).
        detail: String,
    },
    /// A `git` invocation exceeded the snapshot timeout.
    Timeout {
        /// Which invocation timed out.
        stage: Stage,
    },
    /// `git` ran and failed. Carries the stage and the trimmed stderr.
    Failed {
        /// Which invocation failed.
        stage: Stage,
        /// A trimmed, bounded diagnostic, carrying `git`'s stderr verbatim inside the bound —
        /// what makes this variant actionable rather than decorative (diffs.md §3.2).
        detail: String,
    },
}

/// What kind of change one [`FileChange`] records, from `git diff-tree --name-status`.
/// Exhaustive matches, no `_` arm (Global Constraint 18).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ChangeStatus {
    /// A new, previously untracked path.
    Added,
    /// An existing tracked path whose content or mode changed.
    Modified,
    /// A tracked path removed from the worktree.
    Deleted,
    /// `path` is where the file ended up; `previous_path` is where it was.
    Renamed,
    /// Like `Renamed`, but the source path still exists too.
    Copied,
    /// The path's type changed (e.g. a regular file became a symlink).
    TypeChanged,
}

/// One file's entry in a workspace snapshot's manifest (docs/design/diffs.md §4.2).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct FileChange {
    /// Repository-relative, forward slashes, exactly as `git` reported it.
    pub path: String,
    /// `Some` only for a rename or a copy; the path the change came from.
    pub previous_path: Option<String>,
    /// What kind of change this is.
    pub status: ChangeStatus,
    /// `None` for a binary file — `git --numstat` reports `-`, and reporting `0` would be a
    /// lie (docs/design/diffs.md §4.2's honesty-at-field-granularity rule).
    pub added: Option<u32>,
    /// `None` for a binary file, for the same reason as `added`.
    pub removed: Option<u32>,
}

/// One skill root's scan outcome, as recorded by `JournalEvent::SkillIndexed`
/// (docs/design/skills.md §3.2, §8.2, verbatim field list). Mirrors `core::skills::ScannedRoot`
/// — a deliberate second declaration, not a shared type: `events` has no internal dependencies
/// (CLAUDE.md's crate graph), so `core`'s type cannot be reused here. `server` is the mapper
/// between the two, the same pattern `WorkspaceSnapshotted`'s `FileChange`/`ChangeStatus`
/// already established for `vcs` (docs/design/diffs.md §4.2). A missing root is not an error —
/// `exists: false` is the honest value (Global Constraint 12, skills-plan.md).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct ScannedRootRecord {
    /// Which of the ranked roots this is, 0-indexed by precedence (rank 0 wins a name
    /// collision over rank 1, and so on).
    pub rank: u8,
    /// The root directory's path.
    pub path: String,
    /// Whether the directory exists at all. `false` is a value, never a skip.
    pub exists: bool,
    /// How many directory entries the scan actually looked at, bounded by
    /// `SKILL_DIR_SCAN_MAX_ENTRIES` (skills.md §2.6).
    pub entries_seen: u32,
    /// `true` when the scan cap stopped this root before it reached the end of the directory
    /// listing — an honesty flag, not a failure.
    pub truncated: bool,
}

/// One skill that was found, validated, and listed, as recorded by `JournalEvent::SkillIndexed`
/// (docs/design/skills.md §2.5, §8.2, verbatim field list). Mirrors `core::skills::Skill`,
/// minus the body: a skill's body is read fresh, per invocation, at `turn/submit` time
/// (skills.md §4.5's frozen-catalog-but-live-invocation split) — `JournalEvent::SkillExpanded`
/// is where an actually-expanded body's identity is recorded.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct SkillRecord {
    /// The frontmatter `name`, already validated against the containing directory's name and
    /// the slug regex (skills.md Ruling S3).
    pub name: String,
    /// Which of the ranked roots this skill was found under.
    pub root_rank: u8,
    /// The skill's own directory — `<root>/<name>/`.
    pub path: String,
    /// SHA-256 of `SKILL.md`'s contents, hex-encoded.
    pub sha256: String,
    /// `SKILL.md`'s size in bytes.
    pub bytes: u32,
}

/// One candidate directory that did not become a listed skill, and why, as recorded by
/// `JournalEvent::SkillIndexed` (docs/design/skills.md §2.5, §8.2, verbatim field list). Mirrors
/// `core::skills::SkillSkipped`; `reason` is a rendered, human-readable label (the same
/// convention `SteeringDropped::reason`/`CompactionRejected::reason` already use in this file)
/// rather than a re-declared copy of `core::skills::SkipReason` — a closed reason vocabulary on
/// the wire is `skill/list`'s `SkillSkippedView` to define (skills.md §7.2), not this
/// log-only provenance record's.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct SkillSkipRecord {
    /// The best name available for display: the frontmatter `name` when the parser reached one,
    /// otherwise the candidate directory's own name (skills.md §7.2's "name-or-dirname").
    pub dirname: String,
    /// Which of the ranked roots this candidate was found under.
    pub root_rank: u8,
    /// The candidate directory's path.
    pub path: String,
    /// Why it was skipped, human-readable.
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::ErrorClass;
    use crate::error::ErrorSource;
    use crate::ids::{ObjectId, SessionId, SteerItemId, StepId, Timestamp, ToolCallId, TurnId};
    use crate::log::EventLog;
    use crate::metrics::{CacheBreakReason, LatencyPhase};
    use crate::projection::project;
    use crate::surface::SyntheticReason;
    use crate::todo::{TodoItem, TodoStatus};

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
                started_at: crate::Timestamp(1),
                process: Some(crate::CheckProcess::Exited { code: 7 }),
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
            JournalEvent::WorkspaceSnapshotted {
                turn: TurnId(1),
                status: VcsStatus::Captured {
                    root: "/repo".to_string(),
                    base: ObjectId::new("a".repeat(40)),
                    head: ObjectId::new("b".repeat(40)),
                },
                files: vec![FileChange {
                    path: "src/main.rs".to_string(),
                    previous_path: None,
                    status: ChangeStatus::Modified,
                    added: Some(3),
                    removed: Some(1),
                }],
                truncated: false,
                omitted_files: 0,
                verification: None,
            },
            JournalEvent::TodoUpdated {
                call: ToolCallId::new("t1"),
                todos: vec![TodoItem {
                    content: "run the tests".to_string(),
                    status: TodoStatus::Pending,
                }],
            },
            JournalEvent::SkillIndexed {
                roots: vec![
                    ScannedRootRecord {
                        rank: 0,
                        path: "/repo/.hephaestus/skills".to_string(),
                        exists: true,
                        entries_seen: 3,
                        truncated: false,
                    },
                    ScannedRootRecord {
                        rank: 1,
                        path: "/repo/.claude/skills".to_string(),
                        exists: false,
                        entries_seen: 0,
                        truncated: false,
                    },
                ],
                listed: vec![SkillRecord {
                    name: "code-review".to_string(),
                    root_rank: 0,
                    path: "/repo/.hephaestus/skills/code-review".to_string(),
                    sha256: "a".repeat(64),
                    bytes: 512,
                }],
                skipped: vec![SkillSkipRecord {
                    dirname: "broken-skill".to_string(),
                    root_rank: 0,
                    path: "/repo/.hephaestus/skills/broken-skill".to_string(),
                    reason: "no frontmatter fence at byte 0".to_string(),
                }],
                catalog_digest: "b".repeat(64),
                catalog_appended: true,
            },
            JournalEvent::SkillExpanded {
                name: "code-review".to_string(),
                root_rank: 0,
                path: "/repo/.hephaestus/skills/code-review".to_string(),
                sha256: "c".repeat(64),
                body_bytes: 1_200,
                arguments_present: true,
                substituted: true,
                step: StepId::new(1, 2),
                slot: 1,
            },
            JournalEvent::McpServerObserved {
                server: "fixture-server".to_string(),
                status: McpStatus::Ready {
                    tools: 2,
                    server_name: "fixture".to_string(),
                    server_version: "0.1.0".to_string(),
                },
                observed: McpFingerprint::new("observed-fingerprint"),
                pinned: Some(McpFingerprint::new("observed-fingerprint")),
                tools: vec![McpToolDigest {
                    name: "echo".to_string(),
                    fingerprint: McpFingerprint::new("tool-fingerprint"),
                }],
            },
            JournalEvent::HookInvoked {
                turn: Some(TurnId(1)),
                point: HookPoint::PreToolUse,
                handler: HookHandlerId::new("user:PreToolUse:0:0"),
                matcher: "Bash".to_string(),
            },
            JournalEvent::HookSettled {
                turn: Some(TurnId(1)),
                point: HookPoint::PreToolUse,
                handler: HookHandlerId::new("user:PreToolUse:0:0"),
                outcome: HookOutcome::Exited { code: 0 },
                decision: HookDecision::NoOpinion,
                exit_code: Some(0),
                stderr_summary: String::new(),
                updated_input_ignored: false,
                duration_ms: 12,
            },
            JournalEvent::PermissionModeChanged {
                from: PermissionMode::Ask,
                to: PermissionMode::Plan,
                pending: false,
            },
            JournalEvent::ChildDetached {
                child: SessionId::new("child-1"),
                call: ToolCallId::new("t1"),
            },
        ]
    }

    #[test]
    fn every_journal_variant_round_trips() {
        let events = all_variants();
        assert_eq!(events.len(), 38, "JournalEvent has 38 variants");
        let json = serde_json::to_string(&events).unwrap();
        let round_tripped: Vec<JournalEvent> = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, events);
    }

    /// todo-plan.md Task 1 (docs/design/todo.md §4.2): `TodoUpdated` round-trips carrying an
    /// empty list, a one-item list, and one item per `TodoStatus` variant.
    #[test]
    fn todo_updated_round_trips_every_shape() {
        let cases: Vec<Vec<TodoItem>> = vec![
            vec![],
            vec![TodoItem {
                content: "one thing".to_string(),
                status: TodoStatus::Pending,
            }],
            vec![
                TodoItem {
                    content: "a".to_string(),
                    status: TodoStatus::Pending,
                },
                TodoItem {
                    content: "b".to_string(),
                    status: TodoStatus::InProgress,
                },
                TodoItem {
                    content: "c".to_string(),
                    status: TodoStatus::Completed,
                },
                TodoItem {
                    content: "d".to_string(),
                    status: TodoStatus::Cancelled,
                },
            ],
        ];
        for todos in cases {
            let event = JournalEvent::TodoUpdated {
                call: ToolCallId::new("c1"),
                todos: todos.clone(),
            };
            let json = serde_json::to_string(&event).unwrap();
            let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(round_tripped, event, "todos {todos:?} did not round-trip");
        }
    }

    /// docs/design/todo.md §4.1's claim, as a test (Global Constraint 7,
    /// docs/plans/todo-plan.md): `project()` ignores every `JournalEvent`, `TodoUpdated`
    /// included. A `ModelContext` built over a log containing one is identical to one built
    /// without it.
    #[test]
    fn project_ignores_todo_updated() {
        let mut with_mirror = EventLog::new(SessionId::new("s1"));
        let mut without_mirror = EventLog::new(SessionId::new("s1"));

        for log in [&mut with_mirror, &mut without_mirror] {
            log.append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::TurnStarted {
                    turn: TurnId(1),
                    trigger: TurnTrigger::UserInput,
                }),
            )
            .unwrap();
        }

        with_mirror
            .append(
                Timestamp(42),
                crate::event::EventBody::Journal(JournalEvent::TodoUpdated {
                    call: ToolCallId::new("c1"),
                    todos: vec![TodoItem {
                        content: "a".to_string(),
                        status: TodoStatus::Pending,
                    }],
                }),
            )
            .unwrap();

        assert_eq!(project(&with_mirror), project(&without_mirror));
    }

    /// todo-plan.md Task 1: `EventLog::append` accepts `TodoUpdated` with no new `AppendError`
    /// arm — a journal event carries no log-relative invariant beyond opening a call
    /// (`EventLog::validate_journal`'s own doc), and this variant opens none.
    #[test]
    fn append_accepts_todo_updated() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let seq = log
            .append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::TodoUpdated {
                    call: ToolCallId::new("c1"),
                    todos: vec![],
                }),
            )
            .unwrap();
        assert_eq!(seq, Seq::ZERO);
    }

    /// skills-plan.md Task 7 Test 2: `SkillIndexed` round-trips, including its empty-collection
    /// shapes (an empty index is a real value — skills.md §4.3 — not something this event
    /// forbids from being logged).
    #[test]
    fn skill_indexed_round_trips_including_empty_index() {
        let cases = [
            JournalEvent::SkillIndexed {
                roots: vec![ScannedRootRecord {
                    rank: 0,
                    path: "/repo/.hephaestus/skills".to_string(),
                    exists: false,
                    entries_seen: 0,
                    truncated: false,
                }],
                listed: vec![],
                skipped: vec![],
                catalog_digest: "d".repeat(64),
                catalog_appended: false,
            },
            JournalEvent::SkillIndexed {
                roots: vec![ScannedRootRecord {
                    rank: 2,
                    path: "/home/user/.claude/skills".to_string(),
                    exists: true,
                    entries_seen: 40,
                    truncated: true,
                }],
                listed: vec![SkillRecord {
                    name: "commit-message".to_string(),
                    root_rank: 2,
                    path: "/home/user/.claude/skills/commit-message".to_string(),
                    sha256: "e".repeat(64),
                    bytes: 900,
                }],
                skipped: vec![SkillSkipRecord {
                    dirname: "shadowed-skill".to_string(),
                    root_rank: 2,
                    path: "/home/user/.claude/skills/shadowed-skill".to_string(),
                    reason: "shadowed by a higher-precedence root".to_string(),
                }],
                catalog_digest: "f".repeat(64),
                catalog_appended: true,
            },
        ];
        for event in cases {
            let json = serde_json::to_string(&event).unwrap();
            let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(round_tripped, event, "{event:?} did not round-trip");
        }
    }

    /// skills-plan.md Task 7 Test 2 (second half): `SkillExpanded` round-trips, including the
    /// `substituted: false` fallback shape (skills.md §6.1's trailing-block case).
    #[test]
    fn skill_expanded_round_trips_both_substitution_outcomes() {
        for substituted in [true, false] {
            let event = JournalEvent::SkillExpanded {
                name: "code-review".to_string(),
                root_rank: 0,
                path: "/repo/.hephaestus/skills/code-review".to_string(),
                sha256: "0".repeat(64),
                body_bytes: 640,
                arguments_present: substituted,
                substituted,
                step: StepId::new(0, 0),
                slot: 0,
            };
            let json = serde_json::to_string(&event).unwrap();
            let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(round_tripped, event, "{event:?} did not round-trip");
        }
    }

    /// mcp-plan.md Task 13 (docs/design/mcp.md §8): `McpServerObserved` round-trips for every
    /// `McpStatus` variant (nine of them, mcp.md §5.2), and for both `pinned` shapes the doc
    /// comment names as significant — `pinned: None` (never approved) and `pinned` carrying a
    /// fingerprint that differs from `observed` (the re-ask evidence §2.7 relies on).
    #[test]
    fn mcp_server_observed_round_trips_every_status_and_pinned_shape() {
        let statuses = vec![
            McpStatus::Ready {
                tools: 2,
                server_name: "fixture".to_string(),
                server_version: "0.1.0".to_string(),
            },
            McpStatus::NotConfigured,
            McpStatus::Disabled {
                reason: "MCP_TOKEN is unset".to_string(),
            },
            McpStatus::NotApproved {
                fingerprint: McpFingerprint::new("deadbeef"),
            },
            McpStatus::Unreachable {
                detail: "connection refused".to_string(),
            },
            McpStatus::HandshakeFailed {
                detail: "no response to initialize".to_string(),
            },
            McpStatus::UnsupportedTransport {
                detail: "text/event-stream".to_string(),
            },
            McpStatus::ProtocolError {
                detail: "not valid JSON-RPC".to_string(),
            },
            McpStatus::Timeout {
                stage: crate::mcp::McpStage::ListTools,
            },
        ];
        assert_eq!(
            statuses.len(),
            9,
            "mcp.md §5.2 declares exactly nine McpStatus variants"
        );

        for status in statuses {
            for pinned in [None, Some(McpFingerprint::new("a-different-fingerprint"))] {
                let event = JournalEvent::McpServerObserved {
                    server: "fixture-server".to_string(),
                    status: status.clone(),
                    observed: McpFingerprint::new("observed-fingerprint"),
                    pinned: pinned.clone(),
                    tools: vec![McpToolDigest {
                        name: "echo".to_string(),
                        fingerprint: McpFingerprint::new("tool-fingerprint"),
                    }],
                };
                let json = serde_json::to_string(&event).unwrap();
                let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
                assert_eq!(
                    round_tripped, event,
                    "McpServerObserved must serde-round-trip byte-for-byte, got json: {json}"
                );
            }
        }
    }

    /// mcp.md §2.7's fingerprint claim, as a test: `pinned` carrying a fingerprint that
    /// DIFFERS from `observed` is the re-ask evidence the spec relies on, and must round-trip
    /// exactly as written — no normalization collapses the two onto each other.
    #[test]
    fn mcp_server_observed_pinned_differs_from_observed_round_trips() {
        let event = JournalEvent::McpServerObserved {
            server: "fixture-server".to_string(),
            status: McpStatus::NotApproved {
                fingerprint: McpFingerprint::new("observed-fingerprint"),
            },
            observed: McpFingerprint::new("observed-fingerprint"),
            pinned: Some(McpFingerprint::new("stale-pinned-fingerprint")),
            tools: vec![],
        };
        let json = serde_json::to_string(&event).unwrap();
        let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, event);
        if let JournalEvent::McpServerObserved {
            observed, pinned, ..
        } = round_tripped
        {
            assert_ne!(
                Some(observed),
                pinned,
                "the whole point of the fixture: pinned must differ from observed"
            );
        } else {
            panic!("round-tripped into the wrong variant");
        }
    }

    /// mcp.md §8.1's claim, as a test (the same shape as `project_ignores_todo_updated` and
    /// `project_ignores_skill_indexed`): `project()` ignores `McpServerObserved`. A
    /// `ModelContext` built over a log containing one is identical to one built without it —
    /// `McpServerObserved` is not a sixth surface variant.
    #[test]
    fn project_ignores_mcp_server_observed() {
        let mut with_observation = EventLog::new(SessionId::new("s1"));
        let mut without_observation = EventLog::new(SessionId::new("s1"));

        for log in [&mut with_observation, &mut without_observation] {
            log.append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::TurnStarted {
                    turn: TurnId(1),
                    trigger: TurnTrigger::UserInput,
                }),
            )
            .unwrap();
        }

        with_observation
            .append(
                Timestamp(42),
                crate::event::EventBody::Journal(JournalEvent::McpServerObserved {
                    server: "fixture-server".to_string(),
                    status: McpStatus::Ready {
                        tools: 1,
                        server_name: "fixture".to_string(),
                        server_version: "0.1.0".to_string(),
                    },
                    observed: McpFingerprint::new("observed-fingerprint"),
                    pinned: None,
                    tools: vec![McpToolDigest {
                        name: "echo".to_string(),
                        fingerprint: McpFingerprint::new("tool-fingerprint"),
                    }],
                }),
            )
            .unwrap();

        assert_eq!(project(&with_observation), project(&without_observation));
    }

    /// mcp-plan.md Task 13: `EventLog::append` accepts `McpServerObserved` with no new
    /// `AppendError` arm — same shape as `append_accepts_todo_updated` — a journal event
    /// carries no log-relative invariant beyond opening a call
    /// (`EventLog::validate_journal`'s own doc), and this variant opens none.
    #[test]
    fn append_accepts_mcp_server_observed() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let seq = log
            .append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::McpServerObserved {
                    server: "fixture-server".to_string(),
                    status: McpStatus::NotConfigured,
                    observed: McpFingerprint::new("observed-fingerprint"),
                    pinned: None,
                    tools: vec![],
                }),
            )
            .unwrap();
        assert_eq!(seq, Seq::ZERO);
    }

    /// hooks.md §7.1's turn-enclosure ruling, as a total match with no `_` arm: `None` for
    /// exactly `SessionStart` and `SessionEnd`, which fire outside any turn; `Some` for the
    /// other nine points. A later `HookPoint` variant must be bucketed here deliberately — the
    /// match has no wildcard arm to fall through to (hooks-plan.md Global Constraint 17).
    fn hook_point_is_turn_enclosed(point: HookPoint) -> bool {
        match point {
            HookPoint::SessionStart | HookPoint::SessionEnd => false,
            HookPoint::PreToolUse
            | HookPoint::PostToolUse
            | HookPoint::UserPromptSubmit
            | HookPoint::Stop
            | HookPoint::PostCompact
            | HookPoint::Notification
            | HookPoint::ApprovalDecided
            | HookPoint::SubagentStart
            | HookPoint::SubagentStop => true,
        }
    }

    /// hooks.md §7.1, stated exactly rather than approximately: exactly two of the eleven
    /// `HookPoint`s are not turn-enclosed (`SessionStart`, `SessionEnd`); the other nine are.
    #[test]
    fn hook_point_turn_enclosure_matches_hooks_md_7_1() {
        let all_points = [
            HookPoint::PreToolUse,
            HookPoint::PostToolUse,
            HookPoint::UserPromptSubmit,
            HookPoint::SessionStart,
            HookPoint::Stop,
            HookPoint::PostCompact,
            HookPoint::Notification,
            HookPoint::ApprovalDecided,
            HookPoint::SessionEnd,
            HookPoint::SubagentStart,
            HookPoint::SubagentStop,
        ];
        assert_eq!(all_points.len(), HookPoint::VARIANTS);

        let not_enclosed: Vec<HookPoint> = all_points
            .into_iter()
            .filter(|p| !hook_point_is_turn_enclosed(*p))
            .collect();
        assert_eq!(
            not_enclosed,
            vec![HookPoint::SessionStart, HookPoint::SessionEnd],
            "hooks.md §7.1: only SessionStart and SessionEnd fire outside any turn"
        );
        assert_eq!(
            all_points.len() - not_enclosed.len(),
            9,
            "the other nine points are turn-enclosed"
        );
    }

    /// hooks-plan.md Task 7 (docs/design/hooks.md §7.1): `HookInvoked`/`HookSettled`
    /// round-trip for a `turn: None` point (`SessionStart`), a `turn: Some(_)` point
    /// (`PreToolUse`), an `exit_code: None` outcome (`HookOutcome::MissingBinary`), and every
    /// `HookOutcome`/`HookDecision` variant.
    #[test]
    fn hook_invoked_and_settled_round_trip_every_shape() {
        for event in [
            JournalEvent::HookInvoked {
                turn: None,
                point: HookPoint::SessionStart,
                handler: HookHandlerId::new("user:SessionStart:0:0"),
                matcher: String::new(),
            },
            JournalEvent::HookInvoked {
                turn: Some(TurnId(7)),
                point: HookPoint::PreToolUse,
                handler: HookHandlerId::new("user:PreToolUse:0:0"),
                matcher: "Bash".to_string(),
            },
        ] {
            let json = serde_json::to_string(&event).unwrap();
            let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(
                round_tripped, event,
                "HookInvoked did not round-trip: {json}"
            );
        }

        let outcomes = [
            HookOutcome::Exited { code: 0 },
            HookOutcome::Exited { code: 2 },
            HookOutcome::MissingBinary,
            HookOutcome::SpawnFailed,
            HookOutcome::TimedOut,
            HookOutcome::Detached,
        ];
        assert_eq!(
            outcomes.len(),
            HookOutcome::VARIANTS + 1,
            "two Exited cases plus the four unit outcomes"
        );

        let decisions = [
            HookDecision::NoOpinion,
            HookDecision::Ask,
            HookDecision::Deny,
            HookDecision::Context,
            HookDecision::Halt,
            HookDecision::Unparseable,
        ];
        assert_eq!(decisions.len(), HookDecision::VARIANTS);

        for outcome in outcomes {
            for decision in decisions {
                let event = JournalEvent::HookSettled {
                    turn: Some(TurnId(1)),
                    point: HookPoint::PreToolUse,
                    handler: HookHandlerId::new("user:PreToolUse:0:0"),
                    outcome,
                    decision,
                    exit_code: match outcome {
                        HookOutcome::Exited { code } => Some(code),
                        HookOutcome::MissingBinary
                        | HookOutcome::SpawnFailed
                        | HookOutcome::TimedOut
                        | HookOutcome::Detached => None,
                    },
                    stderr_summary: "warning: deprecated flag".to_string(),
                    updated_input_ignored: matches!(decision, HookDecision::Context),
                    duration_ms: 42,
                };
                let json = serde_json::to_string(&event).unwrap();
                let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
                assert_eq!(
                    round_tripped, event,
                    "HookSettled did not round-trip for {outcome:?}/{decision:?}: {json}"
                );
            }
        }

        // The `turn: None`, `exit_code: None` case explicitly (SessionEnd, a detached
        // observer that never exited).
        let event = JournalEvent::HookSettled {
            turn: None,
            point: HookPoint::SessionEnd,
            handler: HookHandlerId::new("user:SessionEnd:0:0"),
            outcome: HookOutcome::Detached,
            decision: HookDecision::NoOpinion,
            exit_code: None,
            stderr_summary: String::new(),
            updated_input_ignored: false,
            duration_ms: 0,
        };
        let json = serde_json::to_string(&event).unwrap();
        let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(
            round_tripped, event,
            "turn: None, exit_code: None case: {json}"
        );
    }

    /// hooks.md §8.1's claim, as a test (the same shape as `project_ignores_mcp_server_
    /// observed`): `project()` ignores `HookInvoked`. A `ModelContext` built over a log
    /// containing one is identical to one built without it — `HookInvoked` is not a sixth
    /// surface variant.
    #[test]
    fn project_ignores_hook_invoked() {
        let mut with_hook = EventLog::new(SessionId::new("s1"));
        let mut without_hook = EventLog::new(SessionId::new("s1"));

        for log in [&mut with_hook, &mut without_hook] {
            log.append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::TurnStarted {
                    turn: TurnId(1),
                    trigger: TurnTrigger::UserInput,
                }),
            )
            .unwrap();
        }

        with_hook
            .append(
                Timestamp(1),
                crate::event::EventBody::Journal(JournalEvent::HookInvoked {
                    turn: Some(TurnId(1)),
                    point: HookPoint::PreToolUse,
                    handler: HookHandlerId::new("user:PreToolUse:0:0"),
                    matcher: "Bash".to_string(),
                }),
            )
            .unwrap();

        assert_eq!(project(&with_hook), project(&without_hook));
    }

    /// hooks.md §8.1's claim, as a test: `project()` ignores `HookSettled` too.
    #[test]
    fn project_ignores_hook_settled() {
        let mut with_hook = EventLog::new(SessionId::new("s1"));
        let mut without_hook = EventLog::new(SessionId::new("s1"));

        for log in [&mut with_hook, &mut without_hook] {
            log.append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::TurnStarted {
                    turn: TurnId(1),
                    trigger: TurnTrigger::UserInput,
                }),
            )
            .unwrap();
        }

        with_hook
            .append(
                Timestamp(1),
                crate::event::EventBody::Journal(JournalEvent::HookSettled {
                    turn: Some(TurnId(1)),
                    point: HookPoint::PreToolUse,
                    handler: HookHandlerId::new("user:PreToolUse:0:0"),
                    outcome: HookOutcome::Exited { code: 2 },
                    decision: HookDecision::Deny,
                    exit_code: Some(2),
                    stderr_summary: "refused: writes to /etc".to_string(),
                    updated_input_ignored: false,
                    duration_ms: 5,
                }),
            )
            .unwrap();

        assert_eq!(project(&with_hook), project(&without_hook));
    }

    /// hooks-plan.md Task 7: `EventLog::append` accepts `HookInvoked`/`HookSettled` with no
    /// new `AppendError` arm — same shape as `append_accepts_mcp_server_observed` — a journal
    /// event carries no log-relative invariant beyond opening a call
    /// (`EventLog::validate_journal`'s own doc), and neither variant opens one.
    #[test]
    fn append_accepts_hook_invoked_and_hook_settled() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let seq1 = log
            .append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::HookInvoked {
                    turn: None,
                    point: HookPoint::SessionStart,
                    handler: HookHandlerId::new("user:SessionStart:0:0"),
                    matcher: String::new(),
                }),
            )
            .unwrap();
        assert_eq!(seq1, Seq::ZERO);

        let seq2 = log
            .append(
                Timestamp(1),
                crate::event::EventBody::Journal(JournalEvent::HookSettled {
                    turn: None,
                    point: HookPoint::SessionStart,
                    handler: HookHandlerId::new("user:SessionStart:0:0"),
                    outcome: HookOutcome::Exited { code: 0 },
                    decision: HookDecision::NoOpinion,
                    exit_code: Some(0),
                    stderr_summary: String::new(),
                    updated_input_ignored: false,
                    duration_ms: 3,
                }),
            )
            .unwrap();
        assert_eq!(seq2, Seq(1));
    }

    /// hooks-plan.md Task 7 (docs/design/hooks.md §8): `UserOrigin`'s and `SyntheticReason`'s
    /// arm counts are unchanged by this task — a DELTA of zero against Task 1's own recorded
    /// baseline (6 and 5 respectively), not a fresh literal. Hook-injected context reuses the
    /// EXISTING `UserOrigin::Synthetic` arm and a hook-denied call reuses the EXISTING
    /// `SyntheticReason::Denied` arm (hooks.md §8.1); neither enum gains a member. Matched
    /// exhaustively with no `_` arm, so a later variant must be counted here deliberately.
    #[test]
    fn user_origin_and_synthetic_reason_arm_counts_unchanged_by_hook_events() {
        fn user_origin_arm_count(origin: crate::surface::UserOrigin) -> usize {
            match origin {
                crate::surface::UserOrigin::Human
                | crate::surface::UserOrigin::Steer
                | crate::surface::UserOrigin::FollowUp
                | crate::surface::UserOrigin::ProjectInstructions
                | crate::surface::UserOrigin::Synthetic
                | crate::surface::UserOrigin::Skill => 6,
            }
        }
        fn synthetic_reason_arm_count(reason: SyntheticReason) -> usize {
            match reason {
                SyntheticReason::SteeredAway
                | SyntheticReason::Aborted
                | SyntheticReason::Denied
                | SyntheticReason::ApprovalTimeout
                | SyntheticReason::TruncatedBatch => 5,
            }
        }

        let baseline_user_origin_arms = 6;
        let baseline_synthetic_reason_arms = 5;
        assert_eq!(
            user_origin_arm_count(crate::surface::UserOrigin::Human),
            baseline_user_origin_arms,
            "hooks-plan.md Task 7's delta to UserOrigin's arm count must be zero (hooks.md §8)"
        );
        assert_eq!(
            synthetic_reason_arm_count(SyntheticReason::Denied),
            baseline_synthetic_reason_arms,
            "hooks-plan.md Task 7's delta to SyntheticReason's arm count must be zero \
             (hooks.md §8)"
        );
    }

    /// docs/design/skills.md §9's hard-constraint check, as a test (skills-plan.md Task 7 Test
    /// 3, first half): `project()` ignores `SkillIndexed`, exactly as it ignores every other
    /// `JournalEvent`. A `ModelContext` built over a log containing one is identical to one
    /// built without it.
    #[test]
    fn project_ignores_skill_indexed() {
        let mut with_index = EventLog::new(SessionId::new("s1"));
        let mut without_index = EventLog::new(SessionId::new("s1"));

        for log in [&mut with_index, &mut without_index] {
            log.append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::TurnStarted {
                    turn: TurnId(1),
                    trigger: TurnTrigger::UserInput,
                }),
            )
            .unwrap();
        }

        with_index
            .append(
                Timestamp(42),
                crate::event::EventBody::Journal(JournalEvent::SkillIndexed {
                    roots: vec![],
                    listed: vec![SkillRecord {
                        name: "code-review".to_string(),
                        root_rank: 0,
                        path: "/repo/.hephaestus/skills/code-review".to_string(),
                        sha256: "1".repeat(64),
                        bytes: 100,
                    }],
                    skipped: vec![],
                    catalog_digest: "2".repeat(64),
                    catalog_appended: true,
                }),
            )
            .unwrap();

        assert_eq!(project(&with_index), project(&without_index));
    }

    /// skills-plan.md Task 7 Test 3 (second half): `project()` ignores `SkillExpanded` too.
    #[test]
    fn project_ignores_skill_expanded() {
        let mut with_expansion = EventLog::new(SessionId::new("s1"));
        let mut without_expansion = EventLog::new(SessionId::new("s1"));

        for log in [&mut with_expansion, &mut without_expansion] {
            log.append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::TurnStarted {
                    turn: TurnId(1),
                    trigger: TurnTrigger::UserInput,
                }),
            )
            .unwrap();
        }

        with_expansion
            .append(
                Timestamp(42),
                crate::event::EventBody::Journal(JournalEvent::SkillExpanded {
                    name: "code-review".to_string(),
                    root_rank: 0,
                    path: "/repo/.hephaestus/skills/code-review".to_string(),
                    sha256: "3".repeat(64),
                    body_bytes: 640,
                    arguments_present: false,
                    substituted: false,
                    step: StepId::new(1, 0),
                    slot: 0,
                }),
            )
            .unwrap();

        assert_eq!(project(&with_expansion), project(&without_expansion));
    }

    /// skills-plan.md Task 7: `EventLog::append` accepts `SkillIndexed`/`SkillExpanded` with no
    /// new `AppendError` arm — a journal event carries no log-relative invariant beyond opening
    /// a call (`EventLog::validate_journal`'s own doc), and neither variant opens one.
    #[test]
    fn append_accepts_skill_indexed_and_skill_expanded() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let indexed_seq = log
            .append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::SkillIndexed {
                    roots: vec![],
                    listed: vec![],
                    skipped: vec![],
                    catalog_digest: "4".repeat(64),
                    catalog_appended: false,
                }),
            )
            .unwrap();
        assert_eq!(indexed_seq, Seq::ZERO);

        let expanded_seq = log
            .append(
                Timestamp(1),
                crate::event::EventBody::Journal(JournalEvent::SkillExpanded {
                    name: "code-review".to_string(),
                    root_rank: 0,
                    path: "/repo/.hephaestus/skills/code-review".to_string(),
                    sha256: "5".repeat(64),
                    body_bytes: 640,
                    arguments_present: false,
                    substituted: true,
                    step: StepId::new(0, 0),
                    slot: 0,
                }),
            )
            .unwrap();
        assert_eq!(expanded_seq, Seq(1));
    }

    /// diffs-plan.md Task 6: `WorkspaceSnapshotted` round-trips carrying every `VcsStatus`
    /// variant, including a `FileChange` whose `added`/`removed` are `None` (the honesty rule
    /// at field granularity, docs/design/diffs.md §4.2 — a binary file's counts must never
    /// silently become `0`).
    #[test]
    fn workspace_snapshotted_round_trips_every_vcs_status_variant() {
        let statuses = [
            VcsStatus::Captured {
                root: "/repo".to_string(),
                base: ObjectId::new("a".repeat(40)),
                head: ObjectId::new("b".repeat(40)),
            },
            VcsStatus::NoRepository,
            VcsStatus::GitUnavailable {
                detail: "no git on PATH".to_string(),
            },
            VcsStatus::Timeout {
                stage: Stage::Baseline,
            },
            VcsStatus::Failed {
                stage: Stage::Render,
                detail: "fatal: bad object".to_string(),
            },
        ];

        for status in statuses {
            let event = JournalEvent::WorkspaceSnapshotted {
                turn: TurnId(2),
                status: status.clone(),
                files: vec![FileChange {
                    path: "assets/logo.png".to_string(),
                    previous_path: None,
                    status: ChangeStatus::Added,
                    added: None,
                    removed: None,
                }],
                truncated: true,
                omitted_files: 7,
                verification: None,
            };
            let json = serde_json::to_string(&event).unwrap();
            let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(round_tripped, event, "status {status:?} did not round-trip");

            if let JournalEvent::WorkspaceSnapshotted { files, .. } = &round_tripped {
                assert_eq!(files[0].added, None, "a binary file's added must stay None");
                assert_eq!(
                    files[0].removed, None,
                    "a binary file's removed must stay None"
                );
            } else {
                panic!("round-tripped into the wrong variant");
            }
        }
    }

    /// docs/design/diffs.md §4.3's claim, as a test: `project()` ignores every `JournalEvent`,
    /// `WorkspaceSnapshotted` included. A `ModelContext` built over a log containing one is
    /// identical to one built without it.
    #[test]
    fn project_ignores_workspace_snapshotted() {
        let mut with_snapshot = EventLog::new(SessionId::new("s1"));
        let mut without_snapshot = EventLog::new(SessionId::new("s1"));

        for log in [&mut with_snapshot, &mut without_snapshot] {
            log.append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::TurnStarted {
                    turn: TurnId(1),
                    trigger: TurnTrigger::UserInput,
                }),
            )
            .unwrap();
        }

        with_snapshot
            .append(
                Timestamp(42),
                crate::event::EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
                    turn: TurnId(1),
                    status: VcsStatus::NoRepository,
                    files: vec![],
                    truncated: false,
                    omitted_files: 0,
                    verification: None,
                }),
            )
            .unwrap();

        assert_eq!(project(&with_snapshot), project(&without_snapshot));
    }

    /// diffs-plan.md Task 6: `EventLog::append` accepts `WorkspaceSnapshotted` with no new
    /// `AppendError` arm — a journal event carries no log-relative invariant beyond opening a
    /// call (`EventLog::validate_journal`'s own doc), and this variant opens none.
    #[test]
    fn append_accepts_workspace_snapshotted() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let seq = log
            .append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
                    turn: TurnId(0),
                    status: VcsStatus::NoRepository,
                    files: vec![],
                    truncated: false,
                    omitted_files: 0,
                    verification: None,
                }),
            )
            .unwrap();
        assert_eq!(seq, Seq::ZERO);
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

    /// permission-modes-plan.md Task 4 (docs/design/permission-modes.md §6.3): the wire shape
    /// is pinned field-by-field, not just proven self-consistent by the round-trip census —
    /// `from`/`to` carry `PermissionMode`'s own pinned snake_case spelling, and `pending`
    /// travels as a plain bool.
    #[test]
    fn permission_mode_changed_wire_shape_is_pinned() {
        let event = JournalEvent::PermissionModeChanged {
            from: PermissionMode::Ask,
            to: PermissionMode::Plan,
            pending: true,
        };
        assert_eq!(event.kind(), "permission_mode_changed");
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(
            json,
            r#"{"type":"permission_mode_changed","from":"ask","to":"plan","pending":true}"#
        );
        let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, event);
    }

    /// concurrent-turns-plan.md Task 6 (docs/design/concurrent-turns.md §8.2): the wire shape
    /// is pinned field-by-field, not just proven self-consistent by the round-trip census —
    /// `child` and `call` are the only two fields, exactly `ChildSpawned`'s own shape.
    #[test]
    fn child_detached_wire_shape_is_pinned() {
        let event = JournalEvent::ChildDetached {
            child: SessionId::new("child-1"),
            call: ToolCallId::new("t1"),
        };
        assert_eq!(event.kind(), "child_detached");
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(
            json,
            r#"{"type":"child_detached","child":"child-1","call":"t1"}"#
        );
        let round_tripped: JournalEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, event);
    }

    /// docs/design/concurrent-turns.md §8.4's hard-constraint check, as a test (the same shape
    /// as `project_ignores_mcp_server_observed`): `project()` ignores `ChildDetached`. A
    /// `ModelContext` built over a log containing one is identical to one built without it —
    /// `ChildDetached` is not a sixth surface variant.
    #[test]
    fn project_ignores_child_detached() {
        let mut with_detach = EventLog::new(SessionId::new("s1"));
        let mut without_detach = EventLog::new(SessionId::new("s1"));

        for log in [&mut with_detach, &mut without_detach] {
            log.append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::TurnStarted {
                    turn: TurnId(1),
                    trigger: TurnTrigger::UserInput,
                }),
            )
            .unwrap();
        }

        with_detach
            .append(
                Timestamp(42),
                crate::event::EventBody::Journal(JournalEvent::ChildDetached {
                    child: SessionId::new("child-1"),
                    call: ToolCallId::new("t1"),
                }),
            )
            .unwrap();

        assert_eq!(project(&with_detach), project(&without_detach));
    }

    /// concurrent-turns-plan.md Task 6: `EventLog::append` accepts `ChildDetached` with no new
    /// `AppendError` arm — same shape as `append_accepts_mcp_server_observed` — a journal
    /// event carries no log-relative invariant beyond opening a call
    /// (`EventLog::validate_journal`'s own doc), and this variant opens none.
    #[test]
    fn append_accepts_child_detached() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let seq = log
            .append(
                Timestamp(0),
                crate::event::EventBody::Journal(JournalEvent::ChildDetached {
                    child: SessionId::new("child-1"),
                    call: ToolCallId::new("t1"),
                }),
            )
            .unwrap();
        assert_eq!(seq, Seq::ZERO);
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
            kinds,
            JournalEvent::NAMES,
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
