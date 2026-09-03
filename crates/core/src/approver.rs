//! The Approver seam (design.md 2.5, core spec §3.2): the human-in-the-loop half of the
//! orchestrator gate. `core` defines this trait, consults it from `orchestrator::gate`, and
//! owns the `ApprovalRequested`/`ApprovalDecided` events and the decision -> outcome mapping
//! (core spec §6). `server` (Task 10) supplies the real implementation, pushing
//! `approval/request` over the wire and blocking on the client's `approval/respond`.
//!
//! ## Reusing `hephaestus_events::ApprovalDecision`
//!
//! The plan sketches `ApprovalDecision` as `{AllowOnce, AllowAlways, Deny, TimedOut,
//! Cancelled}` for `Approver::request` to return. `hephaestus_events` already ships exactly
//! that enum — `Copy`, with those five variants — because it is also `JournalEvent::
//! ApprovalDecided`'s own payload type. Defining a second, core-local enum with the same shape
//! would only add a conversion step between `Approver::request`'s return value and the event
//! `orchestrator::gate` appends immediately afterward, with no seam it protects: `core`
//! already depends on `events`, and `events` cannot depend back on `core` (Global Constraint
//! 1), so there is no layering reason to duplicate it. This module re-exports it rather than
//! shadowing it.

use hephaestus_events::ToolCallRef;

/// Re-exported so callers can reach it as `hephaestus_core::approver::ApprovalDecision`
/// without a separate `hephaestus_events` import; see the module doc for why this is the same
/// type `JournalEvent::ApprovalDecided` carries, not a parallel one.
pub use hephaestus_events::ApprovalDecision;

/// What a human (or a stand-in `Approver`) needs to decide one call. Carries the call itself —
/// `ToolCallRef` already has the tool's name and arguments — plus the policy's own summary of
/// what needs approval and why (core spec §6.1's `PolicyDecision::Ask { summary }`).
#[derive(Clone, PartialEq, Debug)]
pub struct ApprovalPrompt {
    /// The call awaiting a decision.
    pub call: ToolCallRef,
    /// The policy's human-readable summary of why this call needs approval.
    pub summary: String,
}

/// The approval seam (core spec §3.2, design.md 2.5). `core` defines it and consults it from
/// `orchestrator::gate`; `server` (Task 10) is the real implementation.
pub trait Approver {
    /// Ask for a decision on `prompt`. Blocking: `core` has no async runtime (Global
    /// Constraint 7), so a real implementation blocks its calling thread until the human
    /// responds, times out, or the request is cancelled.
    fn request(&mut self, prompt: ApprovalPrompt) -> ApprovalDecision;
}

/// The fail-safe default approver (core spec §3.2/§6, amendment 98514da): every `Ask` denies
/// without blocking. Fail-safe — an un-approvable command is denied, never prompted, never
/// run. This is the ingredients-built default on every served path
/// (`EchoIngredients`/`build_agent_parts`). Every `Server` now owns a control inbox
/// (`hephaestus-server`'s server-collapse-plan.md Task 2), and dispatch always substitutes the
/// interactive, transport-backed `ChannelApprover` (`hephaestus-server`'s `controls` module) at
/// turn time (server spec §6.4.5a, landed 2026-08-22), which blocks on the client's
/// `approval/respond` — but ONLY when a connection could possibly answer it: this type is what
/// `ChannelApprover` falls back to instead, immediately and without blocking, the moment
/// nothing could hear the broadcast (`hephaestus-server`'s Task 1, `ChannelApprover`'s own
/// doc), so it remains the type underneath every path with no live client channel, exactly as
/// before — no path without one can ever run an unapproved call.
pub struct DenyingApprover;

impl Approver for DenyingApprover {
    /// Always `Deny`, unconditionally and synchronously — no blocking, no transport, no state.
    fn request(&mut self, _prompt: ApprovalPrompt) -> ApprovalDecision {
        ApprovalDecision::Deny
    }
}

/// Test double: returns a canned decision for every call and records every prompt it was
/// asked, in order. Lives in `src/`, not `tests/`, mirroring `sink::MemorySink`'s precedent —
/// this task's own tests need it, and so will every later task that exercises the gate.
pub struct RecordingApprover {
    decision: ApprovalDecision,
    /// Every prompt passed to `request`, in call order.
    pub prompts: Vec<ApprovalPrompt>,
}

impl RecordingApprover {
    /// Every call to `request` returns `decision`, unconditionally.
    pub fn new(decision: ApprovalDecision) -> Self {
        RecordingApprover {
            decision,
            prompts: Vec::new(),
        }
    }
}

impl Approver for RecordingApprover {
    fn request(&mut self, prompt: ApprovalPrompt) -> ApprovalDecision {
        self.prompts.push(prompt);
        self.decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::ToolCallId;

    fn call() -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new("t1"),
            slot: 0,
            name: "bash".to_string(),
            args: serde_json::json!({}),
        }
    }

    #[test]
    fn denying_approver_denies_every_request_without_blocking() {
        let mut approver = DenyingApprover;
        for _ in 0..3 {
            let decision = approver.request(ApprovalPrompt {
                call: call(),
                summary: "anything".to_string(),
            });
            assert_eq!(decision, ApprovalDecision::Deny);
        }
    }

    #[test]
    fn recording_approver_returns_the_canned_decision_and_records_the_prompt() {
        let mut approver = RecordingApprover::new(ApprovalDecision::AllowOnce);
        let prompt = ApprovalPrompt {
            call: call(),
            summary: "needs review".to_string(),
        };
        let decision = approver.request(prompt.clone());
        assert_eq!(decision, ApprovalDecision::AllowOnce);
        assert_eq!(approver.prompts, vec![prompt]);
    }

    #[test]
    fn recording_approver_returns_the_same_decision_every_time() {
        let mut approver = RecordingApprover::new(ApprovalDecision::Deny);
        for _ in 0..3 {
            let decision = approver.request(ApprovalPrompt {
                call: call(),
                summary: "x".to_string(),
            });
            assert_eq!(decision, ApprovalDecision::Deny);
        }
        assert_eq!(approver.prompts.len(), 3);
    }
}
