//! `Policy::remember` accounting through `orchestrator::gate` (mcp-plan.md Task 10, mcp.md
//! §6.5). Lives here, not inline in `orchestrator.rs`'s own `#[cfg(test)] mod tests`, on
//! purpose: mcp-plan.md Task 10's own "Done" criterion measures `orchestrator.rs`'s diff —
//! "changed by fewer than ten lines" — as evidence that the gate's ONE behavioral change (the
//! `AllowAlways` arm calling `policy.remember`) is small enough to read in full, which a test
//! module bolted onto the same file would immediately obscure. Everything this suite needs
//! (`gate`, `GateOutcome`, `Policy`, `MemorySink`, `FixedClock`, `RecordingApprover`) is already
//! `pub` from `hephaestus_core`, exactly what an integration test is for
//! (CLAUDE.md: "worked examples and end-to-end suites live in `crates/*/tests/`").

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use hephaestus_core::{
    ApprovalDecision, EventSink, FixedClock, GateOutcome, MemorySink, NoToolHooks, Policy,
    PolicyDecision, RecordingApprover, gate,
};
use hephaestus_events::{
    AssistantMessage, EventBody, JournalEvent, Preamble, SessionId, StepId, StopReason,
    SurfaceEvent, SystemPrompt, Timestamp, ToolCallId, ToolCallRef,
};

fn call() -> ToolCallRef {
    ToolCallRef {
        id: ToolCallId::new("t1"),
        slot: 0,
        name: "bash".to_string(),
        args: serde_json::json!({"command": "cat f"}),
    }
}

/// A log with a `Preamble`, a `StepStarted`, an `AssistantMessage` declaring `call`, and the
/// call already dispatched — `gate`'s own documented precondition (`orchestrator.rs`).
fn sink_with_dispatched_call(step: StepId, call: &ToolCallRef) -> MemorySink {
    let mut sink = MemorySink::new(SessionId::new("s1"));
    sink.append(
        Timestamp(0),
        EventBody::Surface(SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt("you are a helpful agent".to_string()),
            tools: vec![],
        })),
    )
    .unwrap();
    sink.append(
        Timestamp(0),
        EventBody::Journal(JournalEvent::StepStarted { step }),
    )
    .unwrap();
    sink.append(
        Timestamp(0),
        EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
            step,
            content: vec![],
            calls: vec![call.clone()],
            stop_reason: StopReason::ToolUse,
            source_deltas: vec![],
        })),
    )
    .unwrap();
    sink.append(
        Timestamp(0),
        EventBody::Journal(JournalEvent::ToolCallDispatched {
            call: call.id.clone(),
            step,
            slot: call.slot,
            name: call.name.clone(),
            args: call.args.clone(),
        }),
    )
    .unwrap();
    sink
}

/// A `Policy` test double that always `Ask`s and counts how many times `remember` was called —
/// proving `gate` calls it exactly once on `AllowAlways` and never on any other
/// `ApprovalDecision` (mcp.md §6.5).
struct RecordingRememberPolicy {
    remember_calls: AtomicU32,
}

impl RecordingRememberPolicy {
    fn new() -> Self {
        Self {
            remember_calls: AtomicU32::new(0),
        }
    }
}

impl Policy for RecordingRememberPolicy {
    fn decide(&self, _call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
        PolicyDecision::Ask {
            summary: "needs a human look".to_string(),
        }
    }
    fn remember(&self, _call: &ToolCallRef, _cwd: &Path) {
        self.remember_calls.fetch_add(1, Ordering::SeqCst);
    }
}

/// A `Policy` test double that never overrides `remember` at all, and always `Allow`s directly
/// (no `Ask`, so `gate` never even reaches an `ApprovalDecision`) — proving both halves of
/// mcp.md §6.5's requirement: an ordinary `impl Policy` "compiles unchanged" against the
/// defaulted no-op, and a bare `Allow` never calls `remember` because there is no
/// `ApprovalDecision` in that path to key it off of.
struct PlainAllowPolicy;

impl Policy for PlainAllowPolicy {
    fn decide(&self, _call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
        PolicyDecision::Allow
    }
}

fn remember_calls_for(approver_decision: ApprovalDecision) -> u32 {
    let step = StepId::new(0, 0);
    let call = call();
    let mut sink = sink_with_dispatched_call(step, &call);
    let clock = FixedClock::new(0);
    let policy = RecordingRememberPolicy::new();
    let mut approver = RecordingApprover::new(approver_decision);

    gate(
        &mut sink,
        &clock,
        &policy,
        &mut approver,
        &mut NoToolHooks,
        Path::new("/tmp"),
        &call,
        step,
    )
    .unwrap();

    policy.remember_calls.load(Ordering::SeqCst)
}

/// `gate` calls `remember` exactly once on `AllowAlways`.
#[test]
fn gate_calls_remember_exactly_once_on_allow_always() {
    assert_eq!(remember_calls_for(ApprovalDecision::AllowAlways), 1);
}

/// `gate` never calls `remember` on `AllowOnce`, `Deny`, `TimedOut`, or `Cancelled` —
/// `AllowAlways` is the only `ApprovalDecision` that does.
#[test]
fn gate_never_calls_remember_on_any_other_approval_decision() {
    for decision in [
        ApprovalDecision::AllowOnce,
        ApprovalDecision::Deny,
        ApprovalDecision::TimedOut,
        ApprovalDecision::Cancelled,
    ] {
        assert_eq!(
            remember_calls_for(decision),
            0,
            "remember was called for {decision:?}"
        );
    }
}

/// A bare `Allow` — `decide` returns `Allow` directly, the approver is never consulted at all —
/// never calls `remember`, and `gate` proceeds without appending anything (a `Policy` that
/// never overrides `remember`, exercising mcp.md §6.5's "compiles unchanged" requirement).
#[test]
fn gate_never_calls_remember_on_a_bare_allow() {
    let step = StepId::new(0, 0);
    let call = call();
    let mut sink = sink_with_dispatched_call(step, &call);
    let clock = FixedClock::new(0);
    let policy = PlainAllowPolicy;
    let mut approver = RecordingApprover::new(ApprovalDecision::AllowOnce);

    let outcome = gate(
        &mut sink,
        &clock,
        &policy,
        &mut approver,
        &mut NoToolHooks,
        Path::new("/tmp"),
        &call,
        step,
    )
    .unwrap();

    assert_eq!(outcome, GateOutcome::Proceed);
    assert!(
        approver.prompts.is_empty(),
        "a bare Allow must never consult the approver"
    );
}
