//! The orchestrator gate (core spec §6, design.md 2.5): the single choke point every tool call
//! passes through before a child process runs.
//!
//! `step.rs` calls [`gate`] once per call, in the post-`AssistantMessage` batch, for every call
//! not already speculatively started (§5.1). The speculative check itself is a bare
//! `policy.decide` call inside `step.rs`, not this function — an `Ask`/`Deny` speculative
//! candidate must defer to the batch without ever touching the (potentially blocking)
//! `Approver` mid-stream, so only the pure half of the gate runs there.
//!
//! **Global Constraint 18:** no `tool.execute` is reachable without a preceding `policy.decide`
//! that returned `Allow` (directly, or via an `Ask` the `Approver` resolved to `AllowOnce`/
//! `AllowAlways`). This module is that check made total: every branch below returns either
//! [`GateOutcome::Proceed`] — the ONLY signal that licenses a caller to dispatch the call — or
//! appends a paired `Synthetic` `ToolResult` itself and returns [`GateOutcome::Denied`]. There
//! is no third path, and no branch in this function starts a tool.

use std::path::Path;

use hephaestus_events::{
    EventBody, JournalEvent, StepId, SurfaceEvent, SyntheticReason, ToolCallRef, ToolOutcome,
    ToolResult,
};

use crate::approver::{ApprovalDecision, ApprovalPrompt, Approver};
use crate::hooks::{HookNarrowing, ToolHooks};
use crate::policy::{Policy, PolicyDecision};
use crate::sink::{Clock, EventSink, SinkError};

/// The `JournalEvent::ApprovalRequested::policy` label this gate stamps on every `Ask`.
/// `Policy` carries no `name()` accessor — design.md 2.5 makes `decide`'s RETURN VALUE the
/// seam, not an identity string an implementation must supply — so this is a fixed, generic
/// label describing the SEAM, not a claim about which `impl Policy` is behind the trait object
/// for any particular call.
const POLICY_LABEL: &str = "tool-policy";

/// What the gate decided a call should do next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GateOutcome {
    /// `Allow`, or an `Ask` the `Approver` resolved to `AllowOnce`/`AllowAlways`. The caller may
    /// now dispatch `call` to `tool.execute` — this is the only variant that means that.
    Proceed,
    /// A paired `Synthetic` `ToolResult` was just appended for `call`, at its declared slot.
    /// The caller must not run it; there is nothing further to append for this call.
    Denied,
}

/// The gate (core spec §6). `policy.decide(call, cwd)` runs first; `Ask` consults `approver`
/// and appends the two approval events around the consultation; every non-`Proceed` path
/// appends exactly one `Synthetic` `ToolResult` at `call`'s declared slot before returning, so
/// Global Constraint 6 (paired results) holds for a denied call exactly as it does for one that
/// ran. Requires that `call` already has an open dispatch (`ToolCallDispatched` or
/// `ToolCallSkipped` at this same step/slot) — `step.rs` appends that before calling `gate`,
/// which is what makes the `ToolResult` this function may append here a legal one
/// (`events::EventLog::append` rejects a `ToolResult` for a call it never saw dispatched).
// Global Constraint 18 (hooks-plan.md): `GateOutcome::Proceed` stays the only signal that
// licenses dispatch, and `HookNarrowing` has no `ToAllow` variant — the narrow-only rule
// composed into this function is a property of `HookNarrowing`'s own type, not of the match
// below. Never weakened.
#[allow(clippy::too_many_arguments)]
pub fn gate(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    policy: &dyn Policy,
    approver: &mut dyn Approver,
    hooks: &mut dyn ToolHooks,
    cwd: &Path,
    call: &ToolCallRef,
    step: StepId,
) -> Result<GateOutcome, SinkError> {
    // hooks.md §4.2: one new stage between `policy.decide` and the existing match. The
    // scrutinee below is the only line of the existing match this task changes — every arm
    // that follows is byte-for-byte the same as before this stage existed.
    let decision = policy.decide(call, cwd);
    let decision = match hooks.pre_tool_use(sink, clock, call, cwd, step)? {
        HookNarrowing::Unchanged => decision,
        HookNarrowing::ToAsk { summary } => match decision {
            PolicyDecision::Allow => PolicyDecision::Ask { summary },
            other => other, // Ask stays Ask; Deny absorbs (hooks.md §4.2).
        },
        HookNarrowing::ToDeny { reason } => PolicyDecision::Deny { reason },
    };
    match decision {
        PolicyDecision::Allow => Ok(GateOutcome::Proceed),

        // No `ApprovalRequested` — nothing was asked (core spec §6).
        PolicyDecision::Deny { reason } => {
            deny(sink, clock, step, call, SyntheticReason::Denied, reason)?;
            Ok(GateOutcome::Denied)
        }

        PolicyDecision::Ask { summary } => {
            sink.append(
                clock.now(),
                EventBody::Journal(JournalEvent::ApprovalRequested {
                    call: call.id.clone(),
                    summary: summary.clone(),
                    policy: POLICY_LABEL.to_string(),
                }),
            )?;
            // `Notification` (hooks.md §3.1, §4.2): detached, no return channel for a
            // decision — the observer's own failure changes nothing about the gate.
            hooks.on_approval_requested(sink, clock, call, &summary, step)?;

            let decision = approver.request(ApprovalPrompt {
                call: call.clone(),
                summary: summary.clone(),
            });

            sink.append(
                clock.now(),
                EventBody::Journal(JournalEvent::ApprovalDecided {
                    call: call.id.clone(),
                    decision,
                }),
            )?;
            // `ApprovalDecided` (hooks.md §3.1, §4.2): detached, same reasoning.
            hooks.on_approval_decided(sink, clock, call, decision, step)?;

            match decision {
                ApprovalDecision::AllowOnce => Ok(GateOutcome::Proceed),
                // mcp.md §6.5: `remember` runs strictly after this `Proceed`, so it cannot
                // manufacture a decision — only what the NEXT call's `policy.decide` says.
                ApprovalDecision::AllowAlways => {
                    policy.remember(call, cwd);
                    Ok(GateOutcome::Proceed)
                }
                ApprovalDecision::Deny => {
                    deny(
                        sink,
                        clock,
                        step,
                        call,
                        SyntheticReason::Denied,
                        format!("denied by approver: {summary}"),
                    )?;
                    Ok(GateOutcome::Denied)
                }
                ApprovalDecision::TimedOut => {
                    deny(
                        sink,
                        clock,
                        step,
                        call,
                        SyntheticReason::ApprovalTimeout,
                        "approval was not decided before the window closed".to_string(),
                    )?;
                    Ok(GateOutcome::Denied)
                }
                ApprovalDecision::Cancelled => {
                    deny(
                        sink,
                        clock,
                        step,
                        call,
                        SyntheticReason::Aborted,
                        "the approval request was cancelled".to_string(),
                    )?;
                    Ok(GateOutcome::Denied)
                }
            }
        }
    }
}

/// Pair a declared call which Stop prevented from starting.
pub(crate) fn abort_call(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    step: StepId,
    call: &ToolCallRef,
) -> Result<(), SinkError> {
    deny(
        sink,
        clock,
        step,
        call,
        SyntheticReason::Aborted,
        "turn stopped before the tool ran".to_owned(),
    )
}

/// Appends the one `Synthetic` `ToolResult` every non-`Proceed` gate path produces, at `call`'s
/// declared slot.
fn deny(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    step: StepId,
    call: &ToolCallRef,
    reason: SyntheticReason,
    message: String,
) -> Result<(), SinkError> {
    sink.append(
        clock.now(),
        EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
            call: call.id.clone(),
            step,
            slot: call.slot,
            outcome: ToolOutcome::Synthetic { reason, message },
        })),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use hephaestus_events::{
        EventBody as EB, Preamble, SessionId, SurfaceEvent as SE, SystemPrompt, Timestamp,
        ToolCallId,
    };

    use crate::hooks::NoToolHooks;
    use crate::sink::{FixedClock, MemorySink};

    /// A `Policy` test double returning a fixed decision for every call, regardless of name or
    /// args — `AllowlistPolicy` can only ever produce `Deny` for nothing and `Ask` only for
    /// `bash`, so exercising the gate's `Deny`/`Ask` branches for an arbitrary tool needs a
    /// policy that says so unconditionally.
    struct FixedPolicy(PolicyDecision);

    impl Policy for FixedPolicy {
        fn decide(&self, _call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
            self.0.clone()
        }
    }

    fn call() -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new("t1"),
            slot: 0,
            name: "bash".to_string(),
            args: serde_json::json!({"command": "cat f"}),
        }
    }

    /// A log with a `Preamble`, a `StepStarted`, an `AssistantMessage` declaring this call, and
    /// the call already dispatched — the full precondition `gate`'s own doc requires:
    /// `events::validate` wants every `ToolResult` to name a call some `AssistantMessage`
    /// actually declared (`OrphanResult` otherwise), and `EventLog::append` itself wants the
    /// call already open (`ToolCallDispatched`/`ToolCallSkipped`) before a `ToolResult` can
    /// answer it.
    fn sink_with_dispatched_call(step: StepId, call: &ToolCallRef) -> MemorySink {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EB::Surface(SE::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        sink.append(
            Timestamp(0),
            EB::Journal(hephaestus_events::JournalEvent::StepStarted { step }),
        )
        .unwrap();
        sink.append(
            Timestamp(0),
            EB::Surface(SE::AssistantMessage(hephaestus_events::AssistantMessage {
                step,
                content: vec![],
                calls: vec![call.clone()],
                stop_reason: hephaestus_events::StopReason::ToolUse,
                source_deltas: vec![],
            })),
        )
        .unwrap();
        sink.append(
            Timestamp(0),
            EB::Journal(JournalEvent::ToolCallDispatched {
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

    fn tool_results(sink: &MemorySink) -> Vec<ToolResult> {
        sink.log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EB::Surface(SE::ToolResult(r)) => Some(r.clone()),
                _ => None,
            })
            .collect()
    }

    fn approval_requested_count(sink: &MemorySink) -> usize {
        sink.log()
            .events()
            .iter()
            .filter(|e| matches!(&e.body, EB::Journal(JournalEvent::ApprovalRequested { .. })))
            .count()
    }

    fn approval_decisions(sink: &MemorySink) -> Vec<ApprovalDecision> {
        sink.log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EB::Journal(JournalEvent::ApprovalDecided { decision, .. }) => Some(*decision),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn allow_proceeds_without_appending_anything() {
        let step = StepId::new(0, 0);
        let call = call();
        let mut sink = sink_with_dispatched_call(step, &call);
        let before = sink.log().len();
        let clock = FixedClock::new(0);
        let policy = FixedPolicy(PolicyDecision::Allow);
        let mut approver = crate::approver::RecordingApprover::new(ApprovalDecision::AllowOnce);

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
        assert_eq!(sink.log().len(), before, "Allow must append nothing");
        assert!(approver.prompts.is_empty());
    }

    #[test]
    fn deny_appends_synthetic_denied_with_no_approval_requested() {
        let step = StepId::new(0, 0);
        let call = call();
        let mut sink = sink_with_dispatched_call(step, &call);
        let clock = FixedClock::new(0);
        let policy = FixedPolicy(PolicyDecision::Deny {
            reason: "not on the allowlist".to_string(),
        });
        let mut approver = crate::approver::RecordingApprover::new(ApprovalDecision::AllowOnce);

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

        assert_eq!(outcome, GateOutcome::Denied);
        assert_eq!(approval_requested_count(&sink), 0, "nothing was asked");
        assert!(
            approver.prompts.is_empty(),
            "the approver must not be consulted"
        );

        let results = tool_results(&sink);
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].outcome,
            ToolOutcome::Synthetic {
                reason: SyntheticReason::Denied,
                message: "not on the allowlist".to_string(),
            }
        );
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    #[test]
    fn ask_allow_once_proceeds_after_recording_the_approval() {
        let step = StepId::new(0, 0);
        let call = call();
        let mut sink = sink_with_dispatched_call(step, &call);
        let clock = FixedClock::new(0);
        let policy = FixedPolicy(PolicyDecision::Ask {
            summary: "needs a human look".to_string(),
        });
        let mut approver = crate::approver::RecordingApprover::new(ApprovalDecision::AllowOnce);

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
        assert_eq!(approval_requested_count(&sink), 1);
        assert_eq!(approval_decisions(&sink), vec![ApprovalDecision::AllowOnce]);
        assert!(tool_results(&sink).is_empty(), "Proceed appends no result");
        assert_eq!(approver.prompts.len(), 1);
        assert_eq!(approver.prompts[0].call, call);
        // No `validate()` check here: `Proceed` leaves the call correctly unanswered at the
        // gate-alone level — running it and appending the eventual `ToolResult` is the
        // CALLER's job (`step.rs`'s batch loop), not `gate`'s. The `Denied` tests above all
        // check `validate()` because `gate` itself appends the pairing `ToolResult` on every
        // one of those paths.
    }

    #[test]
    fn ask_allow_always_also_proceeds_without_a_rule_store() {
        let step = StepId::new(0, 0);
        let call = call();
        let mut sink = sink_with_dispatched_call(step, &call);
        let clock = FixedClock::new(0);
        let policy = FixedPolicy(PolicyDecision::Ask {
            summary: "needs a human look".to_string(),
        });
        let mut approver = crate::approver::RecordingApprover::new(ApprovalDecision::AllowAlways);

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
        assert_eq!(
            approval_decisions(&sink),
            vec![ApprovalDecision::AllowAlways]
        );
    }

    #[test]
    fn ask_deny_pairs_synthetic_denied() {
        let step = StepId::new(0, 0);
        let call = call();
        let mut sink = sink_with_dispatched_call(step, &call);
        let clock = FixedClock::new(0);
        let policy = FixedPolicy(PolicyDecision::Ask {
            summary: "needs a human look".to_string(),
        });
        let mut approver = crate::approver::RecordingApprover::new(ApprovalDecision::Deny);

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

        assert_eq!(outcome, GateOutcome::Denied);
        assert_eq!(approval_requested_count(&sink), 1, "the human WAS asked");
        let results = tool_results(&sink);
        assert_eq!(results.len(), 1);
        assert!(matches!(
            results[0].outcome,
            ToolOutcome::Synthetic {
                reason: SyntheticReason::Denied,
                ..
            }
        ));
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    #[test]
    fn ask_timed_out_pairs_synthetic_approval_timeout() {
        let step = StepId::new(0, 0);
        let call = call();
        let mut sink = sink_with_dispatched_call(step, &call);
        let clock = FixedClock::new(0);
        let policy = FixedPolicy(PolicyDecision::Ask {
            summary: "needs a human look".to_string(),
        });
        let mut approver = crate::approver::RecordingApprover::new(ApprovalDecision::TimedOut);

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

        assert_eq!(outcome, GateOutcome::Denied);
        let results = tool_results(&sink);
        assert_eq!(results.len(), 1);
        assert!(matches!(
            results[0].outcome,
            ToolOutcome::Synthetic {
                reason: SyntheticReason::ApprovalTimeout,
                ..
            }
        ));
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    #[test]
    fn ask_cancelled_pairs_synthetic_aborted() {
        let step = StepId::new(0, 0);
        let call = call();
        let mut sink = sink_with_dispatched_call(step, &call);
        let clock = FixedClock::new(0);
        let policy = FixedPolicy(PolicyDecision::Ask {
            summary: "needs a human look".to_string(),
        });
        let mut approver = crate::approver::RecordingApprover::new(ApprovalDecision::Cancelled);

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

        assert_eq!(outcome, GateOutcome::Denied);
        let results = tool_results(&sink);
        assert_eq!(results.len(), 1);
        assert!(matches!(
            results[0].outcome,
            ToolOutcome::Synthetic {
                reason: SyntheticReason::Aborted,
                ..
            }
        ));
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    // ---- hooks-plan.md Task 5: the narrowing lattice, the fold, and the four observers ----

    /// A `ToolHooks` test double whose `pre_tool_use` always answers a fixed [`HookNarrowing`]
    /// and whose every other method is a no-op — `NoToolHooks`'s shape, with one method
    /// overridable per test.
    struct FixedHooks(HookNarrowing);

    impl ToolHooks for FixedHooks {
        fn pre_tool_use(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _cwd: &Path,
            _step: StepId,
        ) -> Result<HookNarrowing, SinkError> {
            Ok(self.0.clone())
        }

        fn post_tool_use(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _outcome: &ToolOutcome,
            _at: StepId,
        ) -> Result<Vec<hephaestus_events::ContentBlock>, SinkError> {
            Ok(Vec::new())
        }

        fn stop(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _turn: hephaestus_events::TurnId,
            _stop_hook_active: bool,
        ) -> Result<Option<Vec<hephaestus_events::ContentBlock>>, SinkError> {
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
            _outcome: &hephaestus_events::ChildOutcome,
            _step: StepId,
        ) -> Result<(), SinkError> {
            Ok(())
        }

        fn gates_pre_tool_use(&self) -> bool {
            true
        }
    }

    /// One cell of the `{Allow, Ask, Deny} x {Unchanged, ToAsk, ToDeny}` lattice (hooks.md
    /// §4.2's fold, hooks-plan.md Task 5's nine-case table). `approver_always_allows_once` is
    /// `RecordingApprover::new(AllowOnce)` throughout, so "the approver was consulted" is
    /// observable directly from `approval_requested_count` regardless of what it answers.
    fn run_lattice_cell(
        policy_decision: PolicyDecision,
        narrowing: HookNarrowing,
    ) -> (GateOutcome, usize) {
        let step = StepId::new(0, 0);
        let call = call();
        let mut sink = sink_with_dispatched_call(step, &call);
        let clock = FixedClock::new(0);
        let policy = FixedPolicy(policy_decision);
        let mut approver = crate::approver::RecordingApprover::new(ApprovalDecision::AllowOnce);
        let mut hooks = FixedHooks(narrowing);

        let outcome = gate(
            &mut sink,
            &clock,
            &policy,
            &mut approver,
            &mut hooks,
            Path::new("/tmp"),
            &call,
            step,
        )
        .unwrap();

        (outcome, approval_requested_count(&sink))
    }

    /// Global Constraint 18 (hooks-plan.md, "Global Constraint 18 is not weakened"): no cell of
    /// this lattice ever produces `Proceed` from a policy decision that was not itself `Allow`
    /// without first passing through the `Approver` (i.e. `Ask`) — `HookNarrowing` has no
    /// `ToAllow` variant, so `ToDeny` can never proceed and `ToAsk` on a `Deny` still denies.
    #[test]
    fn narrowing_lattice_never_proceeds_a_non_allow_decision_without_the_approver() {
        let allow = || PolicyDecision::Allow;
        let deny = || PolicyDecision::Deny {
            reason: "policy said no".to_string(),
        };
        let ask = || PolicyDecision::Ask {
            summary: "policy asks".to_string(),
        };
        let unchanged = || HookNarrowing::Unchanged;
        let to_ask = || HookNarrowing::ToAsk {
            summary: "hook asks".to_string(),
        };
        let to_deny = || HookNarrowing::ToDeny {
            reason: "hook says no".to_string(),
        };

        // (policy decision, hook narrowing, expect Proceed, expect approver consulted)
        let cases: Vec<(PolicyDecision, HookNarrowing, bool, bool)> = vec![
            (allow(), unchanged(), true, false),
            (allow(), to_ask(), true, true),
            (allow(), to_deny(), false, false),
            (deny(), unchanged(), false, false),
            (deny(), to_ask(), false, false), // Deny absorbs: ToAsk never widens a Deny
            (deny(), to_deny(), false, false),
            (ask(), unchanged(), true, true),
            (ask(), to_ask(), true, true), // Ask stays Ask
            (ask(), to_deny(), false, false),
        ];

        for (policy_decision, narrowing, expect_proceed, expect_asked) in cases {
            let (outcome, asked) = run_lattice_cell(policy_decision.clone(), narrowing.clone());
            assert_eq!(
                outcome == GateOutcome::Proceed,
                expect_proceed,
                "policy={policy_decision:?} narrowing={narrowing:?}"
            );
            assert_eq!(
                asked > 0,
                expect_asked,
                "policy={policy_decision:?} narrowing={narrowing:?}"
            );
            // The type-level half of Global Constraint 18: a `Proceed` reached with no
            // `ApprovalRequested` can only have come from a bare `Allow` — never from a hook.
            if outcome == GateOutcome::Proceed && asked == 0 {
                assert!(
                    matches!(policy_decision, PolicyDecision::Allow)
                        && narrowing == HookNarrowing::Unchanged,
                    "an unasked Proceed must be an unnarrowed bare Allow"
                );
            }
        }
    }

    /// `ToDeny` on an `Allow` produces exactly one `Synthetic` `ToolResult` with
    /// `SyntheticReason::Denied`, through the existing `deny()` helper — no new helper, no new
    /// `SyntheticReason` variant.
    #[test]
    fn to_deny_pairs_synthetic_denied_through_the_existing_deny_helper() {
        let step = StepId::new(0, 0);
        let call = call();
        let mut sink = sink_with_dispatched_call(step, &call);
        let clock = FixedClock::new(0);
        let policy = FixedPolicy(PolicyDecision::Allow);
        let mut approver = crate::approver::RecordingApprover::new(ApprovalDecision::AllowOnce);
        let mut hooks = FixedHooks(HookNarrowing::ToDeny {
            reason: "hook blocked it".to_string(),
        });

        let outcome = gate(
            &mut sink,
            &clock,
            &policy,
            &mut approver,
            &mut hooks,
            Path::new("/tmp"),
            &call,
            step,
        )
        .unwrap();

        assert_eq!(outcome, GateOutcome::Denied);
        let results = tool_results(&sink);
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].outcome,
            ToolOutcome::Synthetic {
                reason: SyntheticReason::Denied,
                message: "hook blocked it".to_string(),
            }
        );
        assert!(approver.prompts.is_empty(), "a ToDeny never asks a human");
    }

    /// `NoToolHooks` makes `gate` byte-identical to its behaviour before this task: on a real
    /// `Ask`/`AllowOnce` round trip, the appended event sequence is exactly
    /// `[ApprovalRequested, ApprovalDecided]` — no `HookInvoked`/`HookSettled`, no extra
    /// appends of any kind.
    #[test]
    fn no_tool_hooks_appends_nothing_beyond_the_pre_hooks_gate_sequence() {
        let step = StepId::new(0, 0);
        let call = call();
        let mut sink = sink_with_dispatched_call(step, &call);
        let before = sink.log().len();
        let clock = FixedClock::new(0);
        let policy = FixedPolicy(PolicyDecision::Ask {
            summary: "needs a human look".to_string(),
        });
        let mut approver = crate::approver::RecordingApprover::new(ApprovalDecision::AllowOnce);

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

        let appended: Vec<&'static str> = sink
            .log()
            .events()
            .iter()
            .skip(before)
            .map(|e| match &e.body {
                EB::Journal(JournalEvent::ApprovalRequested { .. }) => "ApprovalRequested",
                EB::Journal(JournalEvent::ApprovalDecided { .. }) => "ApprovalDecided",
                _ => "unexpected",
            })
            .collect();
        assert_eq!(appended, vec!["ApprovalRequested", "ApprovalDecided"]);
    }

    /// An observer double records `on_approval_requested` and `on_approval_decided` firing
    /// exactly once each, in that order, around a real `Ask` — and, because a double that
    /// appends nothing itself, leaves `gate`'s own event sequence identical to `NoToolHooks`'s.
    #[test]
    fn observers_fire_exactly_once_each_in_order_around_a_real_ask_and_cannot_change_the_outcome() {
        use std::cell::RefCell;

        struct RecordingObserverHooks {
            calls: RefCell<Vec<&'static str>>,
        }

        impl ToolHooks for RecordingObserverHooks {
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
            ) -> Result<Vec<hephaestus_events::ContentBlock>, SinkError> {
                Ok(Vec::new())
            }

            fn stop(
                &mut self,
                _sink: &mut dyn EventSink,
                _clock: &dyn Clock,
                _turn: hephaestus_events::TurnId,
                _stop_hook_active: bool,
            ) -> Result<Option<Vec<hephaestus_events::ContentBlock>>, SinkError> {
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
                self.calls.borrow_mut().push("requested");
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
                self.calls.borrow_mut().push("decided");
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
                _outcome: &hephaestus_events::ChildOutcome,
                _step: StepId,
            ) -> Result<(), SinkError> {
                Ok(())
            }

            fn gates_pre_tool_use(&self) -> bool {
                false
            }
        }

        let step = StepId::new(0, 0);
        let call = call();
        let mut sink = sink_with_dispatched_call(step, &call);
        let before = sink.log().len();
        let clock = FixedClock::new(0);
        let policy = FixedPolicy(PolicyDecision::Ask {
            summary: "needs a human look".to_string(),
        });
        let mut approver = crate::approver::RecordingApprover::new(ApprovalDecision::AllowOnce);
        let mut hooks = RecordingObserverHooks {
            calls: RefCell::new(Vec::new()),
        };

        let outcome = gate(
            &mut sink,
            &clock,
            &policy,
            &mut approver,
            &mut hooks,
            Path::new("/tmp"),
            &call,
            step,
        )
        .unwrap();

        assert_eq!(outcome, GateOutcome::Proceed);
        assert_eq!(hooks.calls.into_inner(), vec!["requested", "decided"]);

        let appended: Vec<&'static str> = sink
            .log()
            .events()
            .iter()
            .skip(before)
            .map(|e| match &e.body {
                EB::Journal(JournalEvent::ApprovalRequested { .. }) => "ApprovalRequested",
                EB::Journal(JournalEvent::ApprovalDecided { .. }) => "ApprovalDecided",
                _ => "unexpected",
            })
            .collect();
        assert_eq!(
            appended,
            vec!["ApprovalRequested", "ApprovalDecided"],
            "an observer double that appends nothing itself leaves gate's own sequence \
             identical to NoToolHooks's"
        );
    }
}
