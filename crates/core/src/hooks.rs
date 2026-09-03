//! The `ToolHooks` seam (docs/design/hooks.md §4.2, hooks-plan.md Task 5): a `core`-defined
//! trait, a `NoToolHooks` no-op default, and one decision stage inside [`crate::orchestrator::gate`]
//! between `policy.decide` and the existing match — plus four observer-only calls at seams that
//! already append (`ApprovalRequested`/`ApprovalDecided` inside `gate`, `ChildSpawned`/
//! `ChildSettled` inside [`crate::dispatch::run_delegated`]).
//!
//! **Why not a `Policy` decorator** (hooks.md §4.1): `step.rs`'s speculative branch calls
//! `policy.decide` bare, mid-stream, before the `AssistantMessage` lands (CLAUDE.md's
//! Speculation-safety rule — only `read`/`grep`/`glob` may start early, and a voided batch must
//! never have already mutated the world). A `Policy` wrapper that folds hook verdicts into
//! `decide` would spawn a hook subprocess — a world-mutation — on a call `ToolBatchInvalidated`
//! may void. So hooks are a **separate** stage `gate` consults explicitly, never something
//! `policy.decide` alone can trigger. `Policy` and `Approver` are unchanged by this module
//! (hooks-plan.md Global Constraint 25).
//!
//! This module holds **no policy of its own** (hooks-plan.md Global Constraint 18, mirrored
//! from `crates/hooks`): [`ToolHooks::pre_tool_use`] only ever NARROWS a decision
//! ([`HookNarrowing`] has no `ToAllow` variant — Global Constraint 9/18), and the fold that
//! turns a narrowing into the gate's actual outcome lives in [`crate::orchestrator::gate`], not
//! here.

use std::path::Path;

use hephaestus_events::{
    ApprovalDecision, ChildOutcome, ContentBlock, SessionId, StepId, ToolCallId, ToolCallRef,
    ToolOutcome, TurnId,
};

use crate::sink::{Clock, EventSink, SinkError};

/// What a `PreToolUse` hook batch may do to a `PolicyDecision` (hooks.md §4.2). **Deliberately
/// no `ToAllow` variant**: a hook may make a call MORE restricted and may never license one
/// (hooks-plan.md Global Constraint 9, "Global Constraint 18 is not weakened") — the narrow-only
/// rule is a property of this TYPE, not of the function that consumes it, the same reason
/// `sandbox::Enforcement` is a return value rather than a convention.
#[derive(Clone, PartialEq, Debug)]
pub enum HookNarrowing {
    /// No hook had an opinion, or none was configured.
    Unchanged,
    /// Floor the decision at a prompt. claude-code's "a hook `ask` floors the decision,"
    /// expressed in the arm this codebase already has.
    ToAsk {
        /// Shown to the human alongside (or, on the `Ask`-absorbs-`Ask` path, instead of) the
        /// policy's own summary (hooks.md §4.2's recorded loss on that one path).
        summary: String,
    },
    /// Refuse the call. `reason` reaches the model in the paired `Synthetic` `ToolResult`.
    ToDeny {
        /// The message the model sees in its `ToolResult`.
        reason: String,
    },
}

/// The `PreToolUse`/`PostToolUse`/`Stop`/observer seam (hooks.md §4.2, the ruling verbatim).
/// `core` defines it; `server` (hooks-plan.md Task 10) implements it over a
/// `hephaestus_hooks::HookRunner`. Wired by [`crate::turn::Agent::set_tool_hooks`] — a separate
/// setter, `set_compaction_hooks`'/`set_controls`'/`set_delegate`'s exact shape — so every
/// existing `Agent::new` call site compiles unchanged.
///
/// **All eight methods are declared here, with no defaulted body** (hooks-plan.md Global
/// Constraint 17's reasoning applied to a trait rather than a match): an implementor that
/// forgets one must be a compile error, not a silent no-op indistinguishable from a configured
/// hook that never fires.
pub trait ToolHooks {
    /// The `PreToolUse` batch. Appends its own `HookInvoked`/`HookSettled` pairs.
    ///
    /// No `turn` parameter: `StepId` IS `{ turn: TurnId, step: u32 }`, and `gate` already
    /// receives `step: StepId`, so `step.turn` is the turn — a separate `turn` argument would
    /// be a second copy of a fact the first argument already carries (hooks.md §4.2).
    fn pre_tool_use(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        call: &ToolCallRef,
        cwd: &Path,
        step: StepId,
    ) -> Result<HookNarrowing, SinkError>;

    /// The `PostToolUse` batch, after the paired `ToolResult` has landed. **Appends nothing to
    /// the surface**: it returns the handlers' `additionalContext`, and `turn.rs` injects it at
    /// the next step boundary (hooks.md §4.2.1's deferred-injection ruling). Its own
    /// `HookInvoked`/`HookSettled` pairs are appended here, where the hook actually ran.
    fn post_tool_use(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        call: &ToolCallRef,
        outcome: &ToolOutcome,
        at: StepId,
    ) -> Result<Vec<ContentBlock>, SinkError>;

    /// The `Stop` batch, at the point `run_turn` decides the turn is `Completed`
    /// (`crates/core/src/turn.rs:576`, immediately before `has_pending_follow_up()`). A block
    /// enqueues a follow-up through the EXISTING `SteeringQueues::enqueue`; see hooks.md §3.1
    /// Gap 2 for what that costs in attribution.
    fn stop(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        turn: TurnId,
        stop_hook_active: bool,
    ) -> Result<Option<Vec<ContentBlock>>, SinkError>;

    // ---- observers. No return channel for a decision, by construction (hooks.md §3.1). ----

    /// `Notification`. Called from `gate` immediately after the `ApprovalRequested` append
    /// (`orchestrator.rs:75`), detached and not awaited (hooks.md §6.2).
    fn on_approval_requested(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        call: &ToolCallRef,
        summary: &str,
        step: StepId,
    ) -> Result<(), SinkError>;

    /// `ApprovalDecided`. Called from `gate` immediately after the `ApprovalDecided` append
    /// (`orchestrator.rs:89`), detached.
    fn on_approval_decided(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        call: &ToolCallRef,
        decision: ApprovalDecision,
        step: StepId,
    ) -> Result<(), SinkError>;

    /// `SubagentStart`. Called from `core::dispatch::run_delegated` immediately after its
    /// `ChildSpawned` append (step 2 of that function's own doc), detached.
    fn on_subagent_start(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        child: &SessionId,
        call: &ToolCallId,
        step: StepId,
    ) -> Result<(), SinkError>;

    /// `SubagentStop`. Called from `core::dispatch::run_delegated` immediately after its
    /// `ChildSettled` append (step 4), detached.
    fn on_subagent_stop(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        child: &SessionId,
        outcome: &ChildOutcome,
        step: StepId,
    ) -> Result<(), SinkError>;

    /// Whether any `PreToolUse` handler is configured. `false` for `NoToolHooks`, and the one
    /// thing `step.rs`'s speculative branch consults (hooks.md §4.4): configuring **any**
    /// `PreToolUse` handler makes [`crate::step::speculation_safe`] answer `false`, for every
    /// tool, because a speculatively-started call skips `gate` entirely and a hook subprocess is
    /// a world-mutation a voided batch must never have already performed.
    fn gates_pre_tool_use(&self) -> bool;
}

/// The default seam: no hook, ever (hooks.md §4.2, mirroring [`crate::compaction::NoHooks`]).
/// An `Agent` whose caller never called [`crate::turn::Agent::set_tool_hooks`] behaves
/// identically to one wired with this. Every method is a no-op, and this is asserted (not
/// merely implemented) by `gate_is_byte_identical_with_no_tool_hooks_configured` and its
/// siblings in `orchestrator.rs`'s and `step.rs`'s own test modules.
pub struct NoToolHooks;

impl ToolHooks for NoToolHooks {
    fn pre_tool_use(
        &mut self,
        _sink: &mut dyn EventSink,
        _clock: &dyn Clock,
        _call: &ToolCallRef,
        _cwd: &Path,
        _step: StepId,
    ) -> Result<HookNarrowing, SinkError> {
        Ok(HookNarrowing::Unchanged)
    }

    fn post_tool_use(
        &mut self,
        _sink: &mut dyn EventSink,
        _clock: &dyn Clock,
        _call: &ToolCallRef,
        _outcome: &ToolOutcome,
        _at: StepId,
    ) -> Result<Vec<ContentBlock>, SinkError> {
        Ok(Vec::new())
    }

    fn stop(
        &mut self,
        _sink: &mut dyn EventSink,
        _clock: &dyn Clock,
        _turn: TurnId,
        _stop_hook_active: bool,
    ) -> Result<Option<Vec<ContentBlock>>, SinkError> {
        Ok(None)
    }

    fn on_approval_requested(
        &mut self,
        _sink: &mut dyn EventSink,
        _clock: &dyn Clock,
        _call: &ToolCallRef,
        _summary: &str,
        _step: StepId,
    ) -> Result<(), SinkError> {
        Ok(())
    }

    fn on_approval_decided(
        &mut self,
        _sink: &mut dyn EventSink,
        _clock: &dyn Clock,
        _call: &ToolCallRef,
        _decision: ApprovalDecision,
        _step: StepId,
    ) -> Result<(), SinkError> {
        Ok(())
    }

    fn on_subagent_start(
        &mut self,
        _sink: &mut dyn EventSink,
        _clock: &dyn Clock,
        _child: &SessionId,
        _call: &ToolCallId,
        _step: StepId,
    ) -> Result<(), SinkError> {
        Ok(())
    }

    fn on_subagent_stop(
        &mut self,
        _sink: &mut dyn EventSink,
        _clock: &dyn Clock,
        _child: &SessionId,
        _outcome: &ChildOutcome,
        _step: StepId,
    ) -> Result<(), SinkError> {
        Ok(())
    }

    fn gates_pre_tool_use(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::sink::{FixedClock, MemorySink};

    fn call() -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new("t1"),
            slot: 0,
            name: "bash".to_string(),
            args: serde_json::json!({"command": "true"}),
        }
    }

    #[test]
    fn no_tool_hooks_is_a_no_op_on_every_method() {
        let mut hooks = NoToolHooks;
        let mut sink = MemorySink::new(SessionId::new("s1"));
        let clock = FixedClock::new(0);
        let step = StepId::new(0, 0);
        let call = call();

        assert_eq!(
            hooks
                .pre_tool_use(&mut sink, &clock, &call, Path::new("/tmp"), step)
                .unwrap(),
            HookNarrowing::Unchanged
        );
        assert_eq!(
            hooks
                .post_tool_use(
                    &mut sink,
                    &clock,
                    &call,
                    &ToolOutcome::Ok { content: vec![] },
                    step,
                )
                .unwrap(),
            Vec::<ContentBlock>::new()
        );
        assert_eq!(
            hooks.stop(&mut sink, &clock, TurnId(0), false).unwrap(),
            None
        );
        assert!(
            hooks
                .on_approval_requested(&mut sink, &clock, &call, "summary", step)
                .is_ok()
        );
        assert!(
            hooks
                .on_approval_decided(
                    &mut sink,
                    &clock,
                    &call,
                    ApprovalDecision::AllowOnce,
                    step,
                )
                .is_ok()
        );
        let child = SessionId::new("child");
        assert!(
            hooks
                .on_subagent_start(&mut sink, &clock, &child, &call.id, step)
                .is_ok()
        );
        assert!(
            hooks
                .on_subagent_stop(&mut sink, &clock, &child, &ChildOutcome::Completed, step)
                .is_ok()
        );
        assert!(!hooks.gates_pre_tool_use());
        assert_eq!(sink.log().len(), 0, "NoToolHooks appends nothing, ever");
    }
}
