//! The hook vocabulary — `HookPoint`, `HookOutcome`, `HookDecision`, `HookHandlerId`
//! (docs/design/hooks.md §7.1; hooks-plan.md Task 1).
//!
//! **These four types add nothing to the wire.** Nothing in `JournalEvent` names any of them
//! yet — that is hooks-plan.md Task 7's job, in the same commit as `SCHEMA_VERSION` **+1** and
//! `PROTOCOL_VERSION` **+1** (hooks-plan.md Global Constraints 14, 15). Until then: no
//! `#[derive(TS)]` anywhere in this module and no `#[ts(type = ...)]` brand on
//! `HookHandlerId`, and no change to `SCHEMA_VERSION`, `PROTOCOL_VERSION` or
//! `JournalEvent::VARIANTS` — asserted by a test at the bottom of this file rather than left as
//! a claim in this comment. Adding a type no `JournalEvent` names changes nothing on the wire
//! (docs/design/hooks.md §8's own "+4 types, +0 constants" row).
//!
//! They land here, ahead of their one consumer, because `crates/hooks` names all four from
//! `crates/hooks/src/config.rs` onward (`config.rs` builds a `HookHandlerId`, `verdict.rs`
//! returns a `HookDecision`, `runner.rs` returns a `HookOutcome`, hooks-plan.md Tasks 2 and 4),
//! and `ALLOWED["hooks"] = {"events"}` (`scripts/check_boundaries.py`) exists for exactly this:
//! a `crates/hooks` that defined its own copies would force `events` to convert between two
//! vocabularies for the same fact — the shape hooks.md §5.4 calls a lie about compatibility one
//! layer down, applied here to a different pair of crates. [`crate::mcp::McpStatus`] /
//! [`crate::mcp::McpStage`] are the identical precedent, declared in `events` ahead of the
//! `JournalEvent` variant that would make them reachable, for the identical reason.
//!
//! Each enum below is a closed set, matched exhaustively with no `_` arm (hooks-plan.md Global
//! Constraint 17) and censused the same way `SurfaceEvent`/`JournalEvent` are: a `VARIANTS`
//! count, a declaration-order `NAMES` array, and a `kind()` method, pinned against each other by
//! a test in this module rather than a literal copied into a spec.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Where in the loop a hook may fire (docs/design/hooks.md §3.1's table, eleven rows, in the
/// table's own declaration order). A closed set: adding a point must be a compile error
/// everywhere `HookPoint` is matched (hooks-plan.md Global Constraint 17).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HookPoint {
    /// Between `ToolCallDispatched` and the `ToolResult` — may narrow `Allow` to `Ask` or
    /// `Deny`, never to `Allow` (hooks.md §3.1, §4.2).
    PreToolUse,
    /// After the paired `ToolResult` — observes only; its `additionalContext` is injected at
    /// the next step boundary that actually opens, not where the hook runs (hooks.md §3.1,
    /// §4.2.1).
    PostToolUse,
    /// Before `TurnStarted { trigger: UserInput }` — may refuse the turn, or inject a prelude
    /// message beside the skills ones already pushed there (hooks.md §3.1).
    UserPromptSubmit,
    /// After `SessionStarted`, after the one `Preamble` is authored — awaited but its output is
    /// discarded except for the log, because it structurally cannot reach the `Preamble`
    /// (hooks.md §3.1, §3.2's cache-prefix refusal).
    SessionStart,
    /// At the point `run_turn` decides the turn is `Completed` — a block enqueues a follow-up
    /// through the existing `SteeringQueues::enqueue`; no new mechanism, no new event
    /// (hooks.md §3.1).
    Stop,
    /// After `CompactionCompleted`, through `CompactionHooks::after`'s third body
    /// (`ServerCompactionHooks::after`) — never a second implementor of that trait (hooks.md
    /// §3.1, compaction.md §8.5, binding).
    PostCompact,
    /// `ApprovalRequested` — claude-code's own name for "the harness wants a human's
    /// attention," carried here because it is the only such moment this harness has. Detached,
    /// never awaited (hooks.md §3.1, §6.2).
    Notification,
    /// `ApprovalDecided` — has no claude-code counterpart; named after the journal event it
    /// carries rather than after a foreign vocabulary. Detached (hooks.md §3.1, §6.2).
    ApprovalDecided,
    /// `SessionEnded` — detached (hooks.md §3.1, §6.2).
    SessionEnd,
    /// `ChildSpawned` — cannot block in v1 (a child already cannot ask a human,
    /// subagents.md §5.3's `NoAsk`). Detached (hooks.md §3.1).
    SubagentStart,
    /// `ChildSettled` — cannot block in v1, for the same reason as `SubagentStart`. Detached
    /// (hooks.md §3.1).
    SubagentStop,
}

impl HookPoint {
    /// The number of members in the closed set (hooks.md §3.1: eleven).
    pub const VARIANTS: usize = 11;

    /// The wire discriminant of every member, in declaration order — mirrors
    /// `SurfaceEvent::NAMES` / `JournalEvent::NAMES`.
    pub const NAMES: [&'static str; Self::VARIANTS] = [
        "pre_tool_use",
        "post_tool_use",
        "user_prompt_submit",
        "session_start",
        "stop",
        "post_compact",
        "notification",
        "approval_decided",
        "session_end",
        "subagent_start",
        "subagent_stop",
    ];

    /// The wire discriminant of this value. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str {
        match self {
            HookPoint::PreToolUse => "pre_tool_use",
            HookPoint::PostToolUse => "post_tool_use",
            HookPoint::UserPromptSubmit => "user_prompt_submit",
            HookPoint::SessionStart => "session_start",
            HookPoint::Stop => "stop",
            HookPoint::PostCompact => "post_compact",
            HookPoint::Notification => "notification",
            HookPoint::ApprovalDecided => "approval_decided",
            HookPoint::SessionEnd => "session_end",
            HookPoint::SubagentStart => "subagent_start",
            HookPoint::SubagentStop => "subagent_stop",
        }
    }
}

/// What a hook's child process actually did (docs/design/hooks.md §6.3, §7.1) — the return
/// channel for absence, misconfiguration, timeout and protocol failure. `sandbox::confine`'s
/// honesty doctrine, applied to a hook subprocess: no function in `crates/hooks` returns
/// `Result<_, HookIsBroken>` (hooks-plan.md Global Constraint 16); this is the value instead.
/// A closed set: adding an outcome must be a compile error everywhere `HookOutcome` is matched
/// (hooks-plan.md Global Constraint 17).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum HookOutcome {
    /// The child ran to completion and exited with this code (hooks.md §5.3's exit-code
    /// table: `0` no objection, `2` block, anything else a non-blocking failure / `Ask`).
    Exited {
        /// The process's own exit code.
        code: i32,
    },
    /// The configured `command` does not exist, or is not executable.
    MissingBinary,
    /// `std::process::Command::spawn` itself failed, for a reason other than a missing binary.
    SpawnFailed,
    /// The child ran past its deadline and was killed **and reaped** — never merely `kill()`ed
    /// without a `wait()` (hooks-plan.md Global Constraint 21).
    TimedOut,
    /// An observer's child, spawned and never awaited by design (hooks.md §6.2). Still reaped:
    /// `HookRunner` `try_wait`s every detached child at each subsequent dispatch and at session
    /// close, killing anything past `HOOK_DETACHED_DEADLINE`.
    Detached,
}

impl HookOutcome {
    /// The number of members in the closed set (hooks.md §7.1: five).
    pub const VARIANTS: usize = 5;

    /// The wire discriminant of every member, in declaration order.
    pub const NAMES: [&'static str; Self::VARIANTS] = [
        "exited",
        "missing_binary",
        "spawn_failed",
        "timed_out",
        "detached",
    ];

    /// The wire discriminant of this value. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str {
        match self {
            HookOutcome::Exited { .. } => "exited",
            HookOutcome::MissingBinary => "missing_binary",
            HookOutcome::SpawnFailed => "spawn_failed",
            HookOutcome::TimedOut => "timed_out",
            HookOutcome::Detached => "detached",
        }
    }
}

/// What the harness took from a hook's answer (docs/design/hooks.md §4.3, §5.3, §7.1) — a pure
/// function of a `HookOutcome` and the parsed stdout, never a policy decision of its own
/// (hooks-plan.md Global Constraint 18: `crates/hooks` holds no policy, it produces a
/// `HookVerdict` and never decides whether a call runs). A closed set: adding a decision must
/// be a compile error everywhere `HookDecision` is matched (hooks-plan.md Global Constraint
/// 17), and in particular there is no variant here or on `HookNarrowing` that could widen a
/// call toward `Allow` (hooks-plan.md Global Constraint 9).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HookDecision {
    /// Exit 0, no structured stdout worth acting on — the handler had nothing to say.
    NoOpinion,
    /// `permissionDecision: "ask"`, or the gate's own fail-to-`Ask` rule for a missing binary,
    /// a timeout, a spawn failure or unparseable stdout (hooks.md §6.1). Never `Allow`.
    Ask,
    /// Exit 2, or `permissionDecision: "deny"`, or a sticky `continue: false`.
    Deny,
    /// `additionalContext` on a point that has an injection site (`PostToolUse`,
    /// `UserPromptSubmit`); ignored elsewhere with a named `HookSettled` record (hooks.md
    /// §5.3).
    Context,
    /// The `Stop`-only `decision: "block"` shape — enqueues a follow-up rather than blocking
    /// anything directly (hooks.md §5.3).
    Halt,
    /// Exit 0 with stdout that is not valid JSON, or valid JSON this build cannot interpret —
    /// one of the four honesty states (hooks.md §6.3), never silently treated as "no output."
    Unparseable,
}

impl HookDecision {
    /// The number of members in the closed set (hooks.md §7.1: six).
    pub const VARIANTS: usize = 6;

    /// The wire discriminant of every member, in declaration order.
    pub const NAMES: [&'static str; Self::VARIANTS] = [
        "no_opinion",
        "ask",
        "deny",
        "context",
        "halt",
        "unparseable",
    ];

    /// The wire discriminant of this value. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str {
        match self {
            HookDecision::NoOpinion => "no_opinion",
            HookDecision::Ask => "ask",
            HookDecision::Deny => "deny",
            HookDecision::Context => "context",
            HookDecision::Halt => "halt",
            HookDecision::Unparseable => "unparseable",
        }
    }
}

/// A stable identity for one configured hook handler — codex's shape, adopted deliberately:
/// `"{scope}:{event}:{group}:{handler}"` (`codex-rs/protocol/src/protocol.rs:1612-1619`), e.g.
/// `"user:PreToolUse:0:0"`. Assembled by `crates/hooks/src/config.rs` (hooks.md §5.1, §7.1);
/// `events` never constructs one from its four parts and never parses one back apart — it is
/// opaque here exactly as [`crate::mcp::McpFingerprint`] is: no validating `Deserialize`, no
/// value-internal invariant this crate defends (events-crate.md §2.2). Not yet branded on the
/// wire: the `#[ts(type = ...)]` attribute lands in hooks-plan.md Task 7, in the same commit as
/// the `JournalEvent` variants that make this type reachable — a task that adds `#[derive(TS)]`
/// here ahead of that has found a Task 1 defect, not a Task 7 head start.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "string & { readonly __brand: \"HookHandlerId\" }")]
pub struct HookHandlerId(String);

impl HookHandlerId {
    /// Builds a `HookHandlerId` from a caller-supplied value. Assembling the four
    /// colon-separated parts into that value is `crates/hooks/src/config.rs`'s job, not this
    /// crate's — see the type's own doc.
    pub fn new(id: impl Into<String>) -> Self {
        HookHandlerId(id.into())
    }

    /// Borrows the underlying string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- HookPoint: census, exhaustive kind(), serde round trip ----

    fn all_hook_points() -> Vec<HookPoint> {
        vec![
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
        ]
    }

    #[test]
    fn hook_point_has_eleven_variants() {
        assert_eq!(HookPoint::VARIANTS, 11);
        assert_eq!(all_hook_points().len(), HookPoint::VARIANTS);
    }

    #[test]
    fn hook_point_names_match_kind_in_declaration_order() {
        assert_eq!(HookPoint::NAMES.len(), HookPoint::VARIANTS);
        let kinds: Vec<&str> = all_hook_points().iter().map(HookPoint::kind).collect();
        assert_eq!(kinds, HookPoint::NAMES);
    }

    #[test]
    fn hook_point_round_trips_through_serde() {
        for point in all_hook_points() {
            let json = serde_json::to_string(&point).expect("serialize");
            let back: HookPoint = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(point, back);
        }
    }

    // ---- HookOutcome: census, exhaustive kind(), serde round trip ----

    fn all_hook_outcomes() -> Vec<HookOutcome> {
        vec![
            HookOutcome::Exited { code: 2 },
            HookOutcome::MissingBinary,
            HookOutcome::SpawnFailed,
            HookOutcome::TimedOut,
            HookOutcome::Detached,
        ]
    }

    #[test]
    fn hook_outcome_has_five_variants() {
        assert_eq!(HookOutcome::VARIANTS, 5);
        assert_eq!(all_hook_outcomes().len(), HookOutcome::VARIANTS);
    }

    #[test]
    fn hook_outcome_names_match_kind_in_declaration_order() {
        assert_eq!(HookOutcome::NAMES.len(), HookOutcome::VARIANTS);
        let kinds: Vec<&str> = all_hook_outcomes().iter().map(HookOutcome::kind).collect();
        assert_eq!(kinds, HookOutcome::NAMES);
    }

    #[test]
    fn hook_outcome_round_trips_through_serde() {
        for outcome in all_hook_outcomes() {
            let json = serde_json::to_string(&outcome).expect("serialize");
            let back: HookOutcome = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(outcome, back);
        }
    }

    // ---- HookDecision: census, exhaustive kind(), serde round trip ----

    fn all_hook_decisions() -> Vec<HookDecision> {
        vec![
            HookDecision::NoOpinion,
            HookDecision::Ask,
            HookDecision::Deny,
            HookDecision::Context,
            HookDecision::Halt,
            HookDecision::Unparseable,
        ]
    }

    #[test]
    fn hook_decision_has_six_variants() {
        assert_eq!(HookDecision::VARIANTS, 6);
        assert_eq!(all_hook_decisions().len(), HookDecision::VARIANTS);
    }

    #[test]
    fn hook_decision_names_match_kind_in_declaration_order() {
        assert_eq!(HookDecision::NAMES.len(), HookDecision::VARIANTS);
        let kinds: Vec<&str> = all_hook_decisions()
            .iter()
            .map(HookDecision::kind)
            .collect();
        assert_eq!(kinds, HookDecision::NAMES);
    }

    #[test]
    fn hook_decision_round_trips_through_serde() {
        for decision in all_hook_decisions() {
            let json = serde_json::to_string(&decision).expect("serialize");
            let back: HookDecision = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(decision, back);
        }
    }

    // ---- HookHandlerId: opaque newtype, serde round trip as a bare string ----

    #[test]
    fn hook_handler_id_round_trips_through_serde_as_a_bare_string() {
        let id = HookHandlerId::new("user:PreToolUse:0:0");
        let json = serde_json::to_string(&id).expect("serialize");
        assert_eq!(
            json, "\"user:PreToolUse:0:0\"",
            "#[serde(transparent)] must emit a bare string, not an object"
        );
        let back: HookHandlerId = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(id, back);
        assert_eq!(back.as_str(), "user:PreToolUse:0:0");
    }

    // ---- this task changes no constant and adds no `JournalEvent` variant (hooks-plan.md
    // Global Constraints 14, 15) ----

    /// Baseline captured off the actual tree at the start of hooks-plan.md Task 1 (matching
    /// Task 1's own completion note, per Global Constraints 14/15): `events::SCHEMA_VERSION`
    /// was 6 and `JournalEvent::VARIANTS` was 34, and Task 1's own delta against both was
    /// zero — no `JournalEvent` variant and no version bump landed there.
    ///
    /// *Amended by hooks-plan.md Task 7 (docs/design/hooks.md §7.1, §8):* this is that task,
    /// landing both bumps together as promised — `JournalEvent::HookInvoked` and
    /// `JournalEvent::HookSettled` in one commit, one `SCHEMA_VERSION` bump. Asserted here as
    /// the DELTA over Task 1's baseline (`SCHEMA_VERSION` +1, `JournalEvent::VARIANTS` +2 for
    /// the two variants landing in the same commit), not as a bare literal — the same
    /// discipline `protocol::PROTOCOL_VERSION`'s own tests use (Global Constraint 18).
    ///
    /// *Amended by permission-modes-plan.md Task 4 (2026-09-19):* +1 SCHEMA, +1 variant for
    /// `JournalEvent::PermissionModeChanged`, landing on top of Task 7's delta above — history
    /// stays readable as a chain of deltas rather than a rewritten baseline.
    ///
    /// *Amended by concurrent-turns-plan.md Task 6 (2026-09-20):* +1 SCHEMA, +1 variant more
    /// for `JournalEvent::ChildDetached`, landing on top of permission-modes-plan.md Task 4's
    /// delta above (that plan landed first the same day — concurrent-turns-plan.md's own
    /// "Sequencing against permission-modes" note) — the same delta-chaining discipline, one
    /// bump later.
    ///
    /// *Amended by auto-mode-plan.md Task 4 (2026-09-24):* +1 SCHEMA more for
    /// `PermissionMode::Auto` (docs/design/auto-mode.md §8.1, §9) — a new value inside
    /// `PermissionModeChanged`'s existing payload, not a new `JournalEvent` variant, so
    /// `JournalEvent::VARIANTS`'s own delta stays unextended here and only the SCHEMA line
    /// grows, the same distinction `SCHEMA_VERSION`'s own doc comment draws for this bump.
    #[test]
    fn schema_version_and_journal_variants_bumped_by_task_7_for_hook_events() {
        let baseline_schema_version = 6;
        let baseline_journal_event_variants = 34;
        assert_eq!(
            crate::SCHEMA_VERSION,
            baseline_schema_version + 1 + 1 + 1 + 1 + 1 + 1,
            "hooks-plan.md Task 7 bumps SCHEMA_VERSION by one for HookInvoked/HookSettled, \
             permission-modes-plan.md Task 4 bumps it by one more for \
             PermissionModeChanged, concurrent-turns-plan.md Task 6 bumps it by one \
             more still for ChildDetached, and auto-mode-plan.md Task 4 bumps it by one more \
             still for PermissionMode::Auto, plus one for snapshot verification \
             and one for worker timing and process status"
        );
        assert_eq!(
            crate::journal::JournalEvent::VARIANTS,
            baseline_journal_event_variants + 2 + 1 + 1,
            "hooks-plan.md Task 7 adds two JournalEvent variants (HookInvoked, HookSettled), \
             permission-modes-plan.md Task 4 adds one more (PermissionModeChanged), \
             concurrent-turns-plan.md Task 6 adds one more still (ChildDetached), and \
             auto-mode-plan.md Task 4 adds zero — PermissionMode::Auto is a new value inside \
             an existing variant's payload, not a new JournalEvent variant"
        );
    }
}
