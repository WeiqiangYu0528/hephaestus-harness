//! Crash recovery: turns `validate()`'s violation list into an append-only repair worklist
//! (docs/design/server-crate.md §4).
//!
//! Recovery never truncates or rewrites — every repair is an ordinary `EventLog::append`,
//! subject to the same sixteen checks a live write goes through (Global Constraint 2/5). The
//! only two violations this module knows how to heal are `UnansweredCall` (a call the process
//! died without ever answering, whether or not it was dispatched) and `UnclosedTurn` (a turn
//! the process died in the middle of). Everything else `validate()` can report —
//! `OrphanResult`, `SlotMismatch`, `DanglingSourceDelta`, and so on — is a genuine structural
//! defect that no append can paper over, and is left as residue for the caller to refuse the
//! session over.
//!
//! `UnansweredCall` covers two distinct crash windows:
//!   (a) the call WAS dispatched (`ToolCallDispatched`/`ToolCallSkipped` exists) — the process
//!       died between dispatch and result. One append: a synthetic `ToolResult` at the
//!       dispatch's own coordinate.
//!   (b) the call was only DECLARED, by an `AssistantMessage`, and never dispatched at all —
//!       the process died in the approval/dispatch gap. Two appends, in order: a
//!       `ToolCallSkipped` at the message's declared coordinate (opening the call), then the
//!       synthetic `ToolResult` answering it. Reported as `RepairAction::UndispatchedCall`
//!       rather than `SyntheticResult` because the operator-visible difference is real: "the
//!       tool ran and we lost the result" versus "the tool never started".
//!
//! concurrent-turns-plan.md Task 5 adds two more, deliberately separate repairs, neither folded
//! into [`repair`] above and neither going through `LogViolation` at all — `events::validate`
//! has no rule for either and cannot gain one here (Global Constraint 13: only Task 6 may touch
//! `crates/events`):
//!   - [`unpaired_children`] finds every `ChildSpawned` with no matching `ChildSettled` in the
//!     same log — `SessionStore::resume` applies it as its own pass, before calling `repair`,
//!     over the same trial log.
//!   - [`dangling_last_turn`] finds a log's own LAST turn still open — something `repair`'s
//!     `UnclosedTurn` pass deliberately never closes (`validate`'s own exclusion of the last
//!     turn, that function's own doc). `SessionStore::resume` calls this only for a child session
//!     it reaches THROUGH `unpaired_children` — see that function's own doc for why the
//!     exclusion does not apply there.

use hephaestus_events::{
    EventBody, EventLog, JournalEvent, LogViolation, SessionId, StepId, SurfaceEvent,
    SyntheticReason, Timestamp, ToolCallId, ToolOutcome, ToolResult, TurnEndReason, TurnId,
    validate,
};
use hephaestus_protocol::RepairAction;

/// Repairs a loaded log in place by APPENDING. Never truncates, never rewrites.
///
/// For each `LogViolation::UnansweredCall { step, call }`:
///   (a) if a `ToolCallDispatched`/`ToolCallSkipped` event exists for `call`, its EXACT
///       `(step, slot)` is recovered from that event — guessing trips
///       `AppendError::ResultCoordinateMismatch` — and a single
///       `ToolResult { call, step, slot, outcome: Synthetic { Aborted, .. } }` is appended.
///   (b) otherwise, if an `AssistantMessage` DECLARED `call` (it never reached dispatch — the
///       process died in the approval/dispatch gap), its declared `(step, slot)` is recovered
///       from that message, and TWO events are appended in order: a
///       `ToolCallSkipped { call, step, slot, reason: Aborted }` (opening the call at its
///       declared coordinate), then the same synthetic `ToolResult` as case (a).
///   (c) if neither lookup finds a coordinate, `call` cannot be repaired; it is left as
///       residue for the re-`validate` below to report.
///
/// For each `LogViolation::UnclosedTurn { turn }`: appends `TurnEnded { turn, reason:
/// Interrupted }`. That reason is emitted ONLY here; no loop path produces it, so its
/// presence in a log is unambiguous evidence of a process death.
///
/// Synthetic results are appended before any `TurnEnded`, so a turn closes over a log whose
/// calls are already answered.
///
/// Re-runs `validate` afterwards and returns `Err` with the residue rather than reporting a
/// half-repaired session.
///
/// # On `Err`, the log may already be mutated
/// `repair` appends as it goes, and an `Err` return does not undo any append that already
/// succeeded. The caller MUST discard this log and reload from disk — do not keep repairing
/// or serving it. This matters beyond tidiness: if a dispatch's coordinate diverges from the
/// `AssistantMessage`'s declaration (`validate` reports `SlotMismatch`), or if a call's
/// dispatch coordinate itself is ambiguous (two `ToolCallDispatched` events for one call,
/// disagreeing with each other), an append here can be permanent and wrong even though it
/// succeeded. [`SessionStore::resume`](crate::store::SessionStore::resume) is immune to this
/// because it repairs a clone and only swaps it into the live session on success.
///
/// # Append rejections become residue, never a panic
/// This function repairs a log it did not build, so it does not trust that every repair
/// append it constructs is guaranteed to be accepted. EVERY `AppendError` is caught, the
/// corresponding violation is left unrepaired, and repair continues with the remaining
/// violations; the final `validate` call reports whatever is still broken. Do NOT
/// `unwrap`/`expect` on an append in this function. The realistic case is duplicate
/// `ToolCallDispatched` events for one call (a legal sequence — see the module docs) where
/// the coordinate this function reads and the log's own open-call bookkeeping disagree.
///
/// Be precise about WHICH append can fail: `AppendIntoShadowedRange` is checked for **surface
/// events only** (events plan Task 4, check 7b), and `ToolCallSkipped` is a **journal** event,
/// so case (b)'s first append (the skip) can never hit it. The append that gets rejected is
/// the **`ToolResult`** — and by then the skip is already durable, so the residue `validate`
/// reports is `SkippedWithoutSyntheticResult`, not `UnansweredCall`. See
/// docs/design/server-crate.md §4.2a for the compaction sub-case this describes, which is
/// unreachable until `turn/compact` is served.
pub fn repair(log: &mut EventLog, now: Timestamp) -> Result<Vec<RepairAction>, Vec<LogViolation>> {
    let violations = match validate(log) {
        Ok(()) => return Ok(Vec::new()),
        Err(violations) => violations,
    };

    let mut actions = Vec::new();

    // Pass 1: unanswered calls get synthetic results.
    for violation in &violations {
        if let LogViolation::UnansweredCall { call, .. } = violation {
            if let Some((step, slot)) = dispatch_coordinate(log, call) {
                // Case (a): the call was dispatched (or skipped) at a known coordinate.
                if let Ok(seq) = log.append(now, synthetic_result_body(call.clone(), step, slot)) {
                    actions.push(RepairAction::SyntheticResult {
                        call: call.clone(),
                        seq,
                    });
                }
                // On `Err` the append is skipped entirely — nothing here to leave half
                // done — and the final `validate` below re-reports `call` as residue.
            } else if let Some((step, slot)) = declared_coordinate(log, call) {
                // Case (b): declared by an `AssistantMessage`, never dispatched. Open the
                // call at its declared coordinate first, then answer it — in that order,
                // so a partial failure leaves at most a dangling skip, never a result with
                // no dispatch/skip to answer.
                let Ok(skip_seq) = log.append(
                    now,
                    EventBody::Journal(JournalEvent::ToolCallSkipped {
                        call: call.clone(),
                        step,
                        slot,
                        reason: SyntheticReason::Aborted,
                    }),
                ) else {
                    // The skip itself was rejected; nothing was appended for `call`. Left
                    // as residue.
                    continue;
                };
                if let Ok(result_seq) =
                    log.append(now, synthetic_result_body(call.clone(), step, slot))
                {
                    actions.push(RepairAction::UndispatchedCall {
                        call: call.clone(),
                        skip_seq,
                        result_seq,
                    });
                }
                // If the result append fails here, the skip is already durable and `call`
                // still has no result — the final `validate` below reports that as
                // `SkippedWithoutSyntheticResult` residue instead of `UnansweredCall`.
            }
            // Case (c): neither lookup found a coordinate. There is nothing to append —
            // `call` is left as residue for the final `validate` below.
        }
    }

    // Pass 2: unclosed turns close as `Interrupted` — after every synthetic result above, so
    // a turn's `TurnEnded` never lands over a log whose calls are still unanswered.
    for violation in &violations {
        if let LogViolation::UnclosedTurn { turn } = violation
            && let Ok(seq) = log.append(
                now,
                EventBody::Journal(JournalEvent::TurnEnded {
                    turn: *turn,
                    reason: TurnEndReason::Interrupted,
                }),
            )
        {
            actions.push(RepairAction::TurnInterrupted { turn: *turn, seq });
        }
        // On `Err`, `turn` is left as residue for the final `validate` below.
    }

    match validate(log) {
        Ok(()) => Ok(actions),
        Err(residual) => Err(residual),
    }
}

/// concurrent-turns-plan.md Task 5 (concurrent-turns.md §8.2, subagents.md §13 Q10 "now
/// answerable"): every `JournalEvent::ChildSpawned` in `log` with no matching
/// `JournalEvent::ChildSettled` anywhere else in the SAME log — the process died between
/// `core::dispatch::run_delegated`'s own step 2 and step 4 appends (that function's own doc),
/// while a blocking child's turn was still running on this same turn thread (before Task 8, a
/// blocking child is the only kind there is, and it always runs nested on the PARENT's own turn
/// thread — `crate::delegate::ChannelTurnDelegate`'s own doc — so an unpaired spawn here always
/// means THIS session's own top-level turn was also unclosed at the same instant, which `repair`
/// above already knows how to close via `LogViolation::UnclosedTurn`).
///
/// **Not a `LogViolation`, deliberately — `events::validate` has no ChildSpawned/ChildSettled
/// pairing rule and cannot gain one here**: Global Constraint 13 (concurrent-turns-plan.md) —
/// only Task 6 may touch `crates/events`. Written against `ChildSpawned`/`ChildSettled` only, as
/// the plan's own Task 5 text says. `JournalEvent::ChildDetached` has now landed (Task 6,
/// docs/design/concurrent-turns.md §8.2) — subagents.md §13 Q10 is decidable at last, via
/// [`child_was_detached`] below — but this function's own return value is UNCHANGED by that:
/// spec §8.2 is explicit that a crashed blocking child (`ChildSpawned`, no `ChildDetached`, no
/// `ChildSettled`) and a crashed background child (`ChildDetached`, no `ChildSettled`) get the
/// IDENTICAL repair — a synthesized `ChildSettled { outcome: Aborted }` — so "unpaired" stays
/// exactly "spawned with no settlement," regardless of whether a detach happened in between.
/// Background children have been reachable since concurrent-turns-plan.md Task 8 wired
/// `Delegate::detach` — a hit here can now be either kind, and this function does not need to
/// know which, which is the actual payoff of the Task 6 bump [`child_was_detached`] answers.
///
/// Order is the log's own spawn order (a plain forward scan), which is already deterministic —
/// no `HashSet`/`HashMap` here reaches this return value's own order (Global Constraint 7); the
/// `BTreeSet` below is a membership lookup only, never iterated.
pub fn unpaired_children(log: &EventLog) -> Vec<SessionId> {
    let mut spawned: Vec<SessionId> = Vec::new();
    let mut settled: std::collections::BTreeSet<SessionId> = std::collections::BTreeSet::new();
    for event in log.events() {
        match &event.body {
            EventBody::Journal(JournalEvent::ChildSpawned { child, .. }) => {
                spawned.push(child.clone());
            }
            EventBody::Journal(JournalEvent::ChildSettled { child, .. }) => {
                settled.insert(child.clone());
            }
            _ => {}
        }
    }
    spawned
        .into_iter()
        .filter(|c| !settled.contains(c))
        .collect()
}

/// concurrent-turns-plan.md Task 6 (docs/design/concurrent-turns.md §8.2, subagents.md §13
/// Q10 "now answerable"): whether `child`'s own `ChildDetached` was appended to `log` — the
/// structural test that tells a crashed BLOCKING child (`ChildSpawned`, no `ChildDetached`)
/// from a crashed BACKGROUND one (`ChildSpawned`, `ChildDetached`, no `ChildSettled`), for a
/// caller that wants to know WHICH it repaired rather than only THAT it did — a diagnostic
/// fact, not a repair-behavior one: [`unpaired_children`]'s own doc explains why
/// `SessionStore::resume` treats both identically regardless of this answer. Reachable with a
/// `true` result in production since concurrent-turns-plan.md Task 8 wired `Delegate::detach` —
/// this module's own tests still exercise it only over directly-constructed logs, the cheaper
/// way to pin a pure function's behavior.
pub fn child_was_detached(log: &EventLog, child: &SessionId) -> bool {
    log.events().iter().any(|event| {
        matches!(
            &event.body,
            EventBody::Journal(JournalEvent::ChildDetached { child: c, .. }) if c == child
        )
    })
}

/// concurrent-turns-plan.md Task 5: `log`'s own LAST turn, if it is still open — `None`
/// otherwise (no turn ever started, or the last one already has its `TurnEnded`).
///
/// **Deliberately NOT `events::validate`'s `LogViolation::UnclosedTurn`, and cannot be built
/// from it.** `validate`'s own check (`crates/events/src/validate.rs`) EXCLUDES the log's last
/// turn on purpose: `Some(*turn) != last_turn` in that function's own loop, because an ORDINARY
/// caller cannot tell "this turn is still genuinely running in a live process" from "the process
/// that was running it crashed" by structure alone — and `events` cannot be changed here (Global
/// Constraint 13). [`SessionStore::resume`](crate::store::SessionStore::resume)'s own
/// unpaired-child pass is the one caller that DOES know the difference: a child session reached
/// only because ITS OWN `ChildSpawned` in the PARENT's log was left unpaired
/// ([`unpaired_children`], above) is, by construction, not live in this process — nothing else
/// could still be running its turn — so treating its own dangling last turn as a crash, here,
/// unconditionally, is sound in a way it would not be as a general rule.
pub fn dangling_last_turn(log: &EventLog) -> Option<TurnId> {
    let last_started = log.events().iter().rev().find_map(|e| match &e.body {
        EventBody::Journal(JournalEvent::TurnStarted { turn, .. }) => Some(*turn),
        _ => None,
    })?;
    let already_ended = log.events().iter().any(|e| {
        matches!(
            &e.body,
            EventBody::Journal(JournalEvent::TurnEnded { turn, .. }) if *turn == last_started
        )
    });
    if already_ended {
        None
    } else {
        Some(last_started)
    }
}

/// The synthetic `ToolResult` body shared by both repair cases.
fn synthetic_result_body(call: ToolCallId, step: StepId, slot: u16) -> EventBody {
    EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
        call,
        step,
        slot,
        outcome: ToolOutcome::Synthetic {
            reason: SyntheticReason::Aborted,
            message: "Interrupted by process exit.".to_string(),
        },
    }))
}

/// Locates the dispatch/skip event for `call` and returns its `(StepId, u16)` (case a).
fn dispatch_coordinate(log: &EventLog, call: &ToolCallId) -> Option<(StepId, u16)> {
    log.events()
        .iter()
        .find_map(|event| match event.body.as_journal() {
            Some(JournalEvent::ToolCallDispatched {
                call: c,
                step,
                slot,
                ..
            }) if c == call => Some((*step, *slot)),
            Some(JournalEvent::ToolCallSkipped {
                call: c,
                step,
                slot,
                ..
            }) if c == call => Some((*step, *slot)),
            _ => None,
        })
}

/// The coordinate an `AssistantMessage` DECLARES for `call` (case b). Authoritative: the
/// assistant message is where `calls[i].slot == i` is an append-time invariant
/// (`AppendError::SlotNotDense`), and it is the same source `validate()` reads to compute
/// `UnansweredCall` in the first place, so this is derivation, not guesswork.
fn declared_coordinate(log: &EventLog, call: &ToolCallId) -> Option<(StepId, u16)> {
    log.events().iter().find_map(|event| match &event.body {
        EventBody::Surface(SurfaceEvent::AssistantMessage(message)) => message
            .calls
            .iter()
            .find(|c| &c.id == call)
            .map(|c| (message.step, c.slot)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{
        AppendError, AssistantMessage, ChildOutcome, ContentBlock, Lane, Preamble, Seq, SessionId,
        StopReason, SurfaceKey, SystemPrompt, ToolCallRef, TurnId, TurnTrigger, UserMessage,
        UserOrigin,
    };
    use hephaestus_protocol::EventDraft;

    use crate::store::{FixedClock, SessionStore, StoreError};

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

    fn step_started_body(turn: u32, step: u32) -> EventBody {
        EventBody::Journal(JournalEvent::StepStarted {
            step: StepId::new(turn, step),
        })
    }

    fn turn_started_body(turn: u32, trigger: TurnTrigger) -> EventBody {
        EventBody::Journal(JournalEvent::TurnStarted {
            turn: TurnId(turn),
            trigger,
        })
    }

    fn user_message_body(turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
            step: StepId::new(turn, step),
            slot,
            origin: UserOrigin::Human,
            content: vec![ContentBlock::text("hi")],
        }))
    }

    fn tool_call_ref(id: &str, slot: u16) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot,
            name: "read".to_string(),
            args: serde_json::json!({}),
        }
    }

    fn assistant_message_body(turn: u32, step: u32, calls: Vec<ToolCallRef>) -> EventBody {
        let stop_reason = if calls.is_empty() {
            StopReason::EndTurn
        } else {
            StopReason::ToolUse
        };
        EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
            step: StepId::new(turn, step),
            content: vec![ContentBlock::text("ok")],
            calls,
            stop_reason,
            source_deltas: vec![],
        }))
    }

    fn dispatch_body(call: &str, turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Journal(JournalEvent::ToolCallDispatched {
            call: ToolCallId::new(call),
            step: StepId::new(turn, step),
            slot,
            name: "read".to_string(),
            args: serde_json::json!({}),
        })
    }

    fn tool_result_ok_body(call: &str, turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new(call),
            step: StepId::new(turn, step),
            slot,
            outcome: ToolOutcome::Ok { content: vec![] },
        }))
    }

    fn session_started_body() -> EventBody {
        EventBody::Journal(JournalEvent::SessionStarted {
            cwd: "/repo".to_string(),
            model: "claude".to_string(),
            parent: None,
            forked_from: None,
        })
    }

    fn step_ended_body(turn: u32, step: u32) -> EventBody {
        EventBody::Journal(JournalEvent::StepEnded {
            step: StepId::new(turn, step),
        })
    }

    fn turn_ended_body(turn: u32, reason: TurnEndReason) -> EventBody {
        EventBody::Journal(JournalEvent::TurnEnded {
            turn: TurnId(turn),
            reason,
        })
    }

    /// The prefix every fixture below shares: `session_started`, `preamble`, `turn_started`,
    /// `step_started`, `user_message`, then an `AssistantMessage` declaring one call per
    /// entry in `call_ids`, at slots `0..call_ids.len()`. Returns the log positioned exactly
    /// where the process would sit if it died in the assistant→dispatch gap — the shape
    /// `undispatched_call_is_skipped_then_answered` and
    /// `undispatched_repair_uses_the_declared_slot` use directly, and that `clean_session`
    /// and `multiple_unanswered_calls_in_one_step` extend further.
    fn session_declaring_calls(call_ids: &[&str]) -> EventLog {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut at = 0u64;
        let mut push = |log: &mut EventLog, body: EventBody| {
            log.append(Timestamp(at), body).unwrap();
            at += 1;
        };
        push(&mut log, session_started_body());
        push(&mut log, preamble_body());
        push(&mut log, turn_started_body(0, TurnTrigger::UserInput));
        push(&mut log, step_started_body(0, 0));
        push(&mut log, user_message_body(0, 0, 0));
        let calls = call_ids
            .iter()
            .enumerate()
            .map(|(i, id)| tool_call_ref(id, i as u16))
            .collect();
        push(&mut log, assistant_message_body(0, 0, calls));
        log
    }

    /// A well-formed session shaped exactly like spec §8.1 (docs/design/server-crate.md):
    /// session_started, preamble, turn_started, step_started, user_message,
    /// assistant_message (one call), dispatch, result, step_ended, turn_ended. `validate` is
    /// `Ok(())` on it. Every defect test below differs from this baseline by exactly one
    /// thing.
    fn clean_session() -> EventLog {
        let mut log = session_declaring_calls(&["t1"]);
        let mut at = log.next_seq().0;
        let mut push = |log: &mut EventLog, body: EventBody| {
            log.append(Timestamp(at), body).unwrap();
            at += 1;
        };
        push(&mut log, dispatch_body("t1", 0, 0, 0));
        push(&mut log, tool_result_ok_body("t1", 0, 0, 0));
        push(&mut log, step_ended_body(0, 0));
        push(&mut log, turn_ended_body(0, TurnEndReason::Completed));
        log
    }

    // Test 1 (brief): a well-formed session (spec §8.1 shape) needs no repair and gets
    // nothing appended.
    #[test]
    fn clean_log_needs_no_repair() {
        let mut log = clean_session();
        assert_eq!(validate(&log), Ok(()));

        let before = log.events().to_vec();
        let actions = repair(&mut log, Timestamp(100)).unwrap();

        assert!(actions.is_empty(), "clean log must need no repair");
        assert_eq!(
            log.events(),
            before.as_slice(),
            "repair must append nothing"
        );
    }

    // The ruling's test: an `AssistantMessage` declares one call and the process dies right
    // there — the assistant→dispatch crash window. Differs from `clean_session` by exactly
    // one defect: everything after the assistant message declaring `t1` (no dispatch, no
    // result, no step_ended, no turn_ended) is simply missing.
    #[test]
    fn undispatched_call_is_skipped_then_answered() {
        let mut log = session_declaring_calls(&["t1"]);

        assert_eq!(
            validate(&log),
            Err(vec![LogViolation::UnansweredCall {
                step: StepId::new(0, 0),
                call: ToolCallId::new("t1"),
            }])
        );

        let actions = repair(&mut log, Timestamp(100)).unwrap();

        assert_eq!(actions.len(), 1);
        let RepairAction::UndispatchedCall {
            call,
            skip_seq,
            result_seq,
        } = &actions[0]
        else {
            panic!("expected UndispatchedCall, got {:?}", actions[0]);
        };
        assert_eq!(*call, ToolCallId::new("t1"));
        assert!(
            skip_seq < result_seq,
            "the skip must land before the result: {skip_seq:?} vs {result_seq:?}"
        );

        let skip_event = log.get(*skip_seq).expect("the appended skip");
        assert_eq!(
            skip_event.body,
            EventBody::Journal(JournalEvent::ToolCallSkipped {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 0,
                reason: SyntheticReason::Aborted,
            })
        );

        let result_event = log.get(*result_seq).expect("the appended synthetic result");
        match &result_event.body {
            EventBody::Surface(SurfaceEvent::ToolResult(result)) => {
                assert_eq!(result.call, ToolCallId::new("t1"));
                assert_eq!(result.step, StepId::new(0, 0));
                assert_eq!(result.slot, 0);
                assert!(matches!(
                    result.outcome,
                    ToolOutcome::Synthetic {
                        reason: SyntheticReason::Aborted,
                        ..
                    }
                ));
            }
            other => panic!("expected a ToolResult, got {other:?}"),
        }

        // Clears both violation classes: `UnansweredCall` (the result now exists) and
        // `SkippedWithoutSyntheticResult` (the skip's result is synthetic).
        assert_eq!(validate(&log), Ok(()));
    }

    // Three calls declared, crash before any dispatch: each synthetic result must carry the
    // slot its own `calls[i]` declared (0, 1, 2), not a positional guess over just the
    // undispatched calls.
    #[test]
    fn undispatched_repair_uses_the_declared_slot() {
        let mut log = session_declaring_calls(&["a", "b", "c"]);

        let actions = repair(&mut log, Timestamp(100)).unwrap();
        assert_eq!(actions.len(), 3);

        let mut by_call: std::collections::BTreeMap<ToolCallId, (Seq, Seq)> =
            std::collections::BTreeMap::new();
        for action in &actions {
            let RepairAction::UndispatchedCall {
                call,
                skip_seq,
                result_seq,
            } = action
            else {
                panic!("expected UndispatchedCall, got {action:?}");
            };
            by_call.insert(call.clone(), (*skip_seq, *result_seq));
        }

        for (id, expected_slot) in [("a", 0u16), ("b", 1), ("c", 2)] {
            let (skip_seq, result_seq) = by_call[&ToolCallId::new(id)];
            let skip = log.get(skip_seq).unwrap();
            match &skip.body {
                EventBody::Journal(JournalEvent::ToolCallSkipped { slot, .. }) => {
                    assert_eq!(
                        *slot, expected_slot,
                        "{id} skip must carry its declared slot"
                    );
                }
                other => panic!("expected ToolCallSkipped, got {other:?}"),
            }
            let result = log.get(result_seq).unwrap();
            match &result.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => {
                    assert_eq!(
                        r.slot, expected_slot,
                        "{id} result must carry its declared slot, not a guess"
                    );
                }
                other => panic!("expected a ToolResult, got {other:?}"),
            }
        }

        assert_eq!(validate(&log), Ok(()));
    }

    // The mixed case a single-defect test cannot reach: one call answered, one dispatched but
    // unanswered (case a), one never dispatched at all (case b) — all three declared by the
    // same assistant message.
    #[test]
    fn multiple_unanswered_calls_in_one_step() {
        let mut log = session_declaring_calls(&["a", "b", "c"]);
        log.append(Timestamp(10), dispatch_body("a", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(11), dispatch_body("b", 0, 0, 1))
            .unwrap();
        log.append(Timestamp(12), tool_result_ok_body("a", 0, 0, 0))
            .unwrap();
        // `b` is dispatched and never answered (case a). `c` is declared and never dispatched
        // at all (case b).

        let mut violations = validate(&log).unwrap_err();
        violations.sort_by_key(|v| format!("{v:?}"));
        let mut expected = vec![
            LogViolation::UnansweredCall {
                step: StepId::new(0, 0),
                call: ToolCallId::new("b"),
            },
            LogViolation::UnansweredCall {
                step: StepId::new(0, 0),
                call: ToolCallId::new("c"),
            },
        ];
        expected.sort_by_key(|v| format!("{v:?}"));
        assert_eq!(violations, expected);

        let actions = repair(&mut log, Timestamp(100)).unwrap();
        assert_eq!(actions.len(), 2);

        let mut saw_synthetic_for_b = false;
        let mut saw_undispatched_for_c = false;
        for action in &actions {
            match action {
                RepairAction::SyntheticResult { call, seq } => {
                    assert_eq!(*call, ToolCallId::new("b"));
                    let event = log.get(*seq).unwrap();
                    match &event.body {
                        EventBody::Surface(SurfaceEvent::ToolResult(r)) => {
                            assert_eq!(r.slot, 1, "b must keep its dispatch slot");
                        }
                        other => panic!("expected a ToolResult, got {other:?}"),
                    }
                    saw_synthetic_for_b = true;
                }
                RepairAction::UndispatchedCall {
                    call, result_seq, ..
                } => {
                    assert_eq!(*call, ToolCallId::new("c"));
                    let event = log.get(*result_seq).unwrap();
                    match &event.body {
                        EventBody::Surface(SurfaceEvent::ToolResult(r)) => {
                            assert_eq!(r.slot, 2, "c must carry its declared slot");
                        }
                        other => panic!("expected a ToolResult, got {other:?}"),
                    }
                    saw_undispatched_for_c = true;
                }
                other => panic!("unexpected action for this fixture: {other:?}"),
            }
        }
        assert!(saw_synthetic_for_b && saw_undispatched_for_c);

        assert_eq!(validate(&log), Ok(()));
    }

    // `repair` must not panic when one of its own appends is rejected. A duplicate
    // `ToolCallDispatched` for the same call is a legal append-time sequence (see the module
    // docs) that leaves the log's open-call bookkeeping pointing at a *different* coordinate
    // than the one `dispatch_coordinate` finds (it returns the FIRST dispatch event, while
    // `open_calls` — the append-time source of truth — holds the SECOND, having overwritten
    // the first). The synthetic result `repair` builds from `dispatch_coordinate` therefore
    // trips `AppendError::ResultCoordinateMismatch`, and the old `.expect`-based code panicked
    // here.
    #[test]
    fn append_rejection_becomes_residue_not_a_panic() {
        let mut log = session_declaring_calls(&["t1"]);
        log.append(Timestamp(10), dispatch_body("t1", 0, 0, 0))
            .unwrap();
        // A second dispatch for the same call, at a different slot — legal at the append
        // level, and it moves `open_calls["t1"]` to (step 0/0, slot 5).
        log.append(Timestamp(11), dispatch_body("t1", 0, 0, 5))
            .unwrap();

        let expected = vec![LogViolation::UnansweredCall {
            step: StepId::new(0, 0),
            call: ToolCallId::new("t1"),
        }];
        assert_eq!(validate(&log), Err(expected.clone()));

        let before = log.events().to_vec();

        // The point of the test: this must return `Err`, not panic.
        let err = repair(&mut log, Timestamp(100)).unwrap_err();

        assert_eq!(
            err, expected,
            "the unfixed UnansweredCall must survive as residue"
        );
        assert_eq!(
            log.events(),
            before.as_slice(),
            "the rejected append must leave the log exactly as it was"
        );
    }

    // Test 2 (brief): a call dispatched at (0,0) slot 1 and never answered gets a synthetic
    // result at that exact coordinate, and the log validates clean afterward. A second,
    // ordinary call at slot 0 is present too so the assistant message's `calls` stays dense.
    #[test]
    fn unanswered_call_gets_a_synthetic_result() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), step_started_body(0, 0)).unwrap();
        log.append(
            Timestamp(2),
            assistant_message_body(
                0,
                0,
                vec![tool_call_ref("other", 0), tool_call_ref("t1", 1)],
            ),
        )
        .unwrap();
        log.append(Timestamp(3), dispatch_body("other", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(4), tool_result_ok_body("other", 0, 0, 0))
            .unwrap();
        // `t1` is dispatched at slot 1 and the process dies before it ever answers.
        log.append(Timestamp(5), dispatch_body("t1", 0, 0, 1))
            .unwrap();

        assert_eq!(
            validate(&log),
            Err(vec![LogViolation::UnansweredCall {
                step: StepId::new(0, 0),
                call: ToolCallId::new("t1"),
            }])
        );

        let actions = repair(&mut log, Timestamp(100)).unwrap();

        assert_eq!(actions.len(), 1);
        let RepairAction::SyntheticResult { call, seq } = &actions[0] else {
            panic!("expected SyntheticResult, got {:?}", actions[0]);
        };
        assert_eq!(*call, ToolCallId::new("t1"));

        let appended = log.get(*seq).expect("the appended synthetic result");
        match &appended.body {
            EventBody::Surface(SurfaceEvent::ToolResult(result)) => {
                assert_eq!(result.call, ToolCallId::new("t1"));
                assert_eq!(result.step, StepId::new(0, 0));
                assert_eq!(
                    result.slot, 1,
                    "must carry the dispatch's slot, not a guess"
                );
                assert!(matches!(
                    result.outcome,
                    ToolOutcome::Synthetic {
                        reason: SyntheticReason::Aborted,
                        ..
                    }
                ));
            }
            other => panic!("expected a ToolResult, got {other:?}"),
        }

        assert_eq!(validate(&log), Ok(()));
    }

    // Test 3 (brief): the load-bearing test. Three calls are declared; the target is
    // dispatched at slot 2 — not slot 0, which is what a naive "guess" (e.g. always slot 0,
    // or the call's position among only the *unanswered* calls) would produce. Proves the
    // synthetic result must come from reading the dispatch event, not assuming a coordinate.
    #[test]
    fn repair_uses_the_dispatch_slot_not_a_guess() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), step_started_body(0, 0)).unwrap();
        log.append(
            Timestamp(2),
            assistant_message_body(
                0,
                0,
                vec![
                    tool_call_ref("a", 0),
                    tool_call_ref("b", 1),
                    tool_call_ref("t1", 2),
                ],
            ),
        )
        .unwrap();
        log.append(Timestamp(3), dispatch_body("a", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(4), dispatch_body("b", 0, 0, 1))
            .unwrap();
        log.append(Timestamp(5), dispatch_body("t1", 0, 0, 2))
            .unwrap();
        log.append(Timestamp(6), tool_result_ok_body("a", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(7), tool_result_ok_body("b", 0, 0, 1))
            .unwrap();
        // `t1` never answers.

        // The state proof: appending a result at slot 0 instead of the dispatch's actual
        // slot 2 is rejected outright. This is what makes the dispatch lookup load-bearing
        // rather than incidental — a guess would not even be *legal* to append, let alone
        // correct.
        let err = log
            .append(Timestamp(8), tool_result_ok_body("t1", 0, 0, 0))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::ResultCoordinateMismatch {
                call: ToolCallId::new("t1"),
                expected: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 2),
                found: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
            }
        );

        let actions = repair(&mut log, Timestamp(100)).unwrap();
        assert_eq!(actions.len(), 1);
        let RepairAction::SyntheticResult { call, seq } = &actions[0] else {
            panic!("expected SyntheticResult, got {:?}", actions[0]);
        };
        assert_eq!(*call, ToolCallId::new("t1"));

        let appended = log.get(*seq).unwrap();
        match &appended.body {
            EventBody::Surface(SurfaceEvent::ToolResult(result)) => {
                assert_eq!(
                    result.slot, 2,
                    "must carry the dispatch's slot 2, not a guess"
                );
            }
            other => panic!("expected a ToolResult, got {other:?}"),
        }

        assert_eq!(validate(&log), Ok(()));
    }

    // Test 4 (brief): `TurnEnded { reason: Interrupted }` is appended for an unclosed turn.
    // (`TurnEndReason::Interrupted` being constructed nowhere else in the crate is a grep
    // check over the source, done in review — not expressible as a runtime assertion here.)
    #[test]
    fn unclosed_turn_is_interrupted() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), turn_started_body(0, TurnTrigger::UserInput))
            .unwrap();
        log.append(Timestamp(2), step_started_body(0, 0)).unwrap();
        log.append(Timestamp(3), user_message_body(0, 0, 0))
            .unwrap();
        log.append(Timestamp(4), assistant_message_body(0, 0, vec![]))
            .unwrap();
        // A second, later turn starts — turn 0 is no longer "the last one in the log", so its
        // missing `TurnEnded` is a genuine violation (mirrors validate.rs's own fixture).
        log.append(Timestamp(5), turn_started_body(1, TurnTrigger::FollowUp))
            .unwrap();

        assert_eq!(
            validate(&log),
            Err(vec![LogViolation::UnclosedTurn { turn: TurnId(0) }])
        );

        let actions = repair(&mut log, Timestamp(100)).unwrap();

        assert_eq!(actions.len(), 1);
        let RepairAction::TurnInterrupted { turn, seq } = &actions[0] else {
            panic!("expected TurnInterrupted, got {:?}", actions[0]);
        };
        assert_eq!(*turn, TurnId(0));

        let appended = log.get(*seq).unwrap();
        assert_eq!(
            appended.body,
            EventBody::Journal(JournalEvent::TurnEnded {
                turn: TurnId(0),
                reason: TurnEndReason::Interrupted,
            })
        );

        assert_eq!(validate(&log), Ok(()));
    }

    // concurrent-turns-plan.md Task 5 (concurrent-turns.md §8.2): `unpaired_children` finds a
    // `ChildSpawned` with no matching `ChildSettled` in the same log — the shape a crashed
    // blocking child leaves behind (`core::dispatch::run_delegated`'s own step 2/4 appends).
    #[test]
    fn unpaired_children_finds_a_spawn_with_no_matching_settle() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), turn_started_body(0, TurnTrigger::UserInput))
            .unwrap();
        log.append(
            Timestamp(2),
            EventBody::Journal(JournalEvent::ChildSpawned {
                child: SessionId::new("child-1"),
                call: ToolCallId::new("task-1"),
            }),
        )
        .unwrap();
        // The process died here — no `ChildSettled`, no `TurnEnded`.

        assert_eq!(
            unpaired_children(&log),
            vec![SessionId::new("child-1")],
            "an unpaired ChildSpawned must be found"
        );
    }

    // The paired twin of the test just above: a `ChildSettled` for the SAME child, anywhere
    // later in the log, must exclude it — the ordinary, non-crashed case.
    #[test]
    fn unpaired_children_excludes_a_settled_child() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), turn_started_body(0, TurnTrigger::UserInput))
            .unwrap();
        log.append(
            Timestamp(2),
            EventBody::Journal(JournalEvent::ChildSpawned {
                child: SessionId::new("child-1"),
                call: ToolCallId::new("task-1"),
            }),
        )
        .unwrap();
        log.append(
            Timestamp(3),
            EventBody::Journal(JournalEvent::ChildSettled {
                child: SessionId::new("child-1"),
                outcome: ChildOutcome::Completed,
            }),
        )
        .unwrap();

        assert_eq!(
            unpaired_children(&log),
            Vec::<SessionId>::new(),
            "a settled child must not be reported as unpaired"
        );
    }

    // Two children spawned in one turn, only one settled — the order returned is spawn order,
    // matching `unpaired_children`'s own doc ("a plain forward scan").
    #[test]
    fn unpaired_children_reports_only_the_unsettled_one_in_spawn_order() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), turn_started_body(0, TurnTrigger::UserInput))
            .unwrap();
        log.append(
            Timestamp(2),
            EventBody::Journal(JournalEvent::ChildSpawned {
                child: SessionId::new("child-a"),
                call: ToolCallId::new("task-a"),
            }),
        )
        .unwrap();
        log.append(
            Timestamp(3),
            EventBody::Journal(JournalEvent::ChildSettled {
                child: SessionId::new("child-a"),
                outcome: ChildOutcome::Completed,
            }),
        )
        .unwrap();
        log.append(
            Timestamp(4),
            EventBody::Journal(JournalEvent::ChildSpawned {
                child: SessionId::new("child-b"),
                call: ToolCallId::new("task-b"),
            }),
        )
        .unwrap();
        // `child-b` never settles — the process died on the second child.

        assert_eq!(
            unpaired_children(&log),
            vec![SessionId::new("child-b")],
            "only the unsettled child must be reported"
        );
    }

    // concurrent-turns-plan.md Task 6 (docs/design/concurrent-turns.md §8.2, subagents.md §13
    // Q10 "now answerable"): a crashed BLOCKING child — `ChildSpawned`, no `ChildDetached`, no
    // `ChildSettled` — is still unpaired (unchanged) AND `child_was_detached` says `false`.
    #[test]
    fn child_was_detached_is_false_for_a_crashed_blocking_child() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), turn_started_body(0, TurnTrigger::UserInput))
            .unwrap();
        log.append(
            Timestamp(2),
            EventBody::Journal(JournalEvent::ChildSpawned {
                child: SessionId::new("child-1"),
                call: ToolCallId::new("task-1"),
            }),
        )
        .unwrap();
        // The process died here — no `ChildDetached`, no `ChildSettled`: a blocking child.

        assert_eq!(
            unpaired_children(&log),
            vec![SessionId::new("child-1")],
            "still unpaired — child_was_detached is a diagnostic fact, not a repair-behavior one"
        );
        assert!(!child_was_detached(&log, &SessionId::new("child-1")));
    }

    // The paired twin: a crashed BACKGROUND child — `ChildSpawned`, `ChildDetached`, no
    // `ChildSettled` — is ALSO still unpaired (spec §8.2's own ruling: identical repair either
    // way) but `child_was_detached` now says `true`, the decidability subagents.md §13 Q10 asks
    // for.
    #[test]
    fn child_was_detached_is_true_for_a_crashed_background_child() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), turn_started_body(0, TurnTrigger::UserInput))
            .unwrap();
        log.append(
            Timestamp(2),
            EventBody::Journal(JournalEvent::ChildSpawned {
                child: SessionId::new("child-1"),
                call: ToolCallId::new("task-1"),
            }),
        )
        .unwrap();
        log.append(
            Timestamp(3),
            EventBody::Journal(JournalEvent::ChildDetached {
                child: SessionId::new("child-1"),
                call: ToolCallId::new("task-1"),
            }),
        )
        .unwrap();
        // The process died here — detached, but never settled: a background child.

        assert_eq!(
            unpaired_children(&log),
            vec![SessionId::new("child-1")],
            "still unpaired — the same repair as the blocking case, per spec §8.2"
        );
        assert!(child_was_detached(&log, &SessionId::new("child-1")));
    }

    // A settled child (detached or not) is excluded from `unpaired_children` — `ChildDetached`
    // changes nothing about pairing, only about which KIND of unpaired child this was.
    #[test]
    fn child_was_detached_does_not_affect_pairing_once_settled() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), turn_started_body(0, TurnTrigger::UserInput))
            .unwrap();
        log.append(
            Timestamp(2),
            EventBody::Journal(JournalEvent::ChildSpawned {
                child: SessionId::new("child-1"),
                call: ToolCallId::new("task-1"),
            }),
        )
        .unwrap();
        log.append(
            Timestamp(3),
            EventBody::Journal(JournalEvent::ChildDetached {
                child: SessionId::new("child-1"),
                call: ToolCallId::new("task-1"),
            }),
        )
        .unwrap();
        log.append(
            Timestamp(4),
            EventBody::Journal(JournalEvent::ChildSettled {
                child: SessionId::new("child-1"),
                outcome: ChildOutcome::Completed,
            }),
        )
        .unwrap();

        assert_eq!(
            unpaired_children(&log),
            Vec::<SessionId>::new(),
            "a settled child is paired regardless of whether it was ever detached"
        );
        assert!(child_was_detached(&log, &SessionId::new("child-1")));
    }

    // Test 5 (brief): with both an unanswered call and an unclosed turn present, the
    // synthetic result's `Seq` must be lower than the `TurnEnded`'s — repairs close a turn
    // only over a log whose calls are already answered.
    #[test]
    fn results_are_appended_before_turn_end() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), turn_started_body(0, TurnTrigger::UserInput))
            .unwrap();
        log.append(Timestamp(2), step_started_body(0, 0)).unwrap();
        log.append(
            Timestamp(3),
            assistant_message_body(0, 0, vec![tool_call_ref("t1", 0)]),
        )
        .unwrap();
        log.append(Timestamp(4), dispatch_body("t1", 0, 0, 0))
            .unwrap();
        // `t1` never answers, and turn 0 never closes: the process died here.
        log.append(Timestamp(5), turn_started_body(1, TurnTrigger::FollowUp))
            .unwrap();

        let violations = validate(&log).unwrap_err();
        assert_eq!(violations.len(), 2);

        let actions = repair(&mut log, Timestamp(100)).unwrap();
        assert_eq!(actions.len(), 2);

        let result_seq = match &actions[0] {
            RepairAction::SyntheticResult { seq, .. } => *seq,
            other => panic!("expected SyntheticResult first, got {other:?}"),
        };
        let turn_end_seq = match &actions[1] {
            RepairAction::TurnInterrupted { seq, .. } => *seq,
            other => panic!("expected TurnInterrupted second, got {other:?}"),
        };
        assert!(
            result_seq < turn_end_seq,
            "synthetic result {result_seq:?} must precede TurnEnded {turn_end_seq:?}"
        );

        assert_eq!(validate(&log), Ok(()));
    }

    // Test 6 (brief): running `repair` a second time is a true no-op.
    #[test]
    fn repair_is_idempotent() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), turn_started_body(0, TurnTrigger::UserInput))
            .unwrap();
        log.append(Timestamp(2), step_started_body(0, 0)).unwrap();
        log.append(
            Timestamp(3),
            assistant_message_body(0, 0, vec![tool_call_ref("t1", 0)]),
        )
        .unwrap();
        log.append(Timestamp(4), dispatch_body("t1", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(5), turn_started_body(1, TurnTrigger::FollowUp))
            .unwrap();

        let first = repair(&mut log, Timestamp(100)).unwrap();
        assert_eq!(first.len(), 2);

        let after_first = log.events().to_vec();
        let second = repair(&mut log, Timestamp(200)).unwrap();

        assert!(second.is_empty(), "a second repair must append nothing");
        assert_eq!(log.events(), after_first.as_slice());
    }

    // Test 7 (brief): a violation `repair` cannot fix (`OrphanResult`) is reported as residue,
    // both directly from `repair` and, through `SessionStore::resume`, as
    // `StoreError::Recovery`.
    #[test]
    fn unrepairable_log_reports_residue() {
        // `OrphanResult`: a dispatched-and-answered call that no `AssistantMessage` ever
        // declared — buildable purely through the ordinary `append` path (mirrors
        // validate.rs's own `orphan_result_is_reported` fixture), i.e. a genuine on-append
        // state, not a hand-mutated one.
        let mut log = log_with_preamble();
        log.append(Timestamp(1), step_started_body(0, 0)).unwrap();
        log.append(Timestamp(2), dispatch_body("orphan", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(3), tool_result_ok_body("orphan", 0, 0, 0))
            .unwrap();

        let expected = vec![LogViolation::OrphanResult {
            call: ToolCallId::new("orphan"),
        }];
        assert_eq!(validate(&log), Err(expected.clone()));

        let err = repair(&mut log, Timestamp(100)).unwrap_err();
        assert_eq!(err, expected, "repair cannot heal an OrphanResult");

        // Same defect, reached through `SessionStore::resume` against a genuinely crashed
        // on-disk log (built via ordinary `SessionStore::append` calls, never hand-mutated
        // SQL).
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            store
                .append(
                    &session,
                    &[
                        EventDraft {
                            at: Timestamp(1),
                            body: preamble_body(),
                        },
                        EventDraft {
                            at: Timestamp(2),
                            body: step_started_body(0, 0),
                        },
                        EventDraft {
                            at: Timestamp(3),
                            body: dispatch_body("orphan", 0, 0, 0),
                        },
                        EventDraft {
                            at: Timestamp(4),
                            body: tool_result_ok_body("orphan", 0, 0, 0),
                        },
                    ],
                )
                .unwrap();
            session
        };

        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        let err = store.resume(&session).unwrap_err();
        match err {
            StoreError::Recovery(violations) => assert_eq!(violations, expected),
            other => panic!("expected Recovery, got {other:?}"),
        }
    }

    /// `tempfile`-free tempdir, matching `store.rs`'s own test helper — this crate's
    /// dependency list is fixed (Global Constraint 9).
    fn temp_db_path() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hephaestus-server-recovery-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("session.db")
    }

    // Test 8 (brief): `resume` persists its repairs, not just applies them in memory — a
    // fresh `SessionStore` over the same file loads a log that already contains them and
    // validates clean. The on-disk crash state is built purely through ordinary
    // `SessionStore::append` calls (a dispatched-but-unanswered call, and a turn that never
    // closed), simulating the process dying, not a hand-edited row.
    #[test]
    fn resume_persists_repairs() {
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            store
                .append(
                    &session,
                    &[
                        EventDraft {
                            at: Timestamp(1),
                            body: preamble_body(),
                        },
                        EventDraft {
                            at: Timestamp(2),
                            body: turn_started_body(0, TurnTrigger::UserInput),
                        },
                        EventDraft {
                            at: Timestamp(3),
                            body: step_started_body(0, 0),
                        },
                        EventDraft {
                            at: Timestamp(4),
                            body: assistant_message_body(0, 0, vec![tool_call_ref("t1", 0)]),
                        },
                        EventDraft {
                            at: Timestamp(5),
                            body: dispatch_body("t1", 0, 0, 0),
                        },
                        // A second turn already started — which is what makes turn 0's
                        // missing `TurnEnded` a genuine violation rather than an
                        // indistinguishable-from-legitimate in-flight last turn (matching
                        // `validate()`'s own `in_flight_turn_is_not_a_violation` rule). The
                        // process dies here: `t1` never answers, turn 0 never closes.
                        EventDraft {
                            at: Timestamp(6),
                            body: turn_started_body(1, TurnTrigger::FollowUp),
                        },
                    ],
                )
                .unwrap();
            session
        };

        let (next_seq, actions) = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
            let result = store.resume(&session).unwrap();
            assert_eq!(
                result.1.len(),
                2,
                "one synthetic result, one turn_interrupted"
            );
            result
        };
        assert_eq!(
            next_seq,
            Seq(9),
            "session_started + 6 appended drafts + 2 repairs"
        );

        // A third, entirely fresh `SessionStore` — no history of the resume above — must see
        // the repairs already durable on disk, and the reloaded log must validate clean.
        let mut fresh_store = SessionStore::open(&path, Box::new(FixedClock::new(3_000))).unwrap();
        let loaded = fresh_store.load(&session).unwrap();
        assert_eq!(validate(loaded), Ok(()));
        assert_eq!(loaded.next_seq(), next_seq);

        // Assert durable CONTENT, not just that something landed at each `Seq`: the
        // reloaded `ToolResult` must carry `Synthetic { Aborted, .. }` at the coordinate
        // `t1` was actually dispatched at.
        let mut saw_synthetic_result = false;
        let mut saw_turn_interrupted = false;
        for action in &actions {
            match action {
                RepairAction::SyntheticResult { call, seq } => {
                    assert_eq!(*call, ToolCallId::new("t1"));
                    let event = loaded.get(*seq).expect("the appended synthetic result");
                    match &event.body {
                        EventBody::Surface(SurfaceEvent::ToolResult(result)) => {
                            assert_eq!(result.call, ToolCallId::new("t1"));
                            assert_eq!(result.step, StepId::new(0, 0));
                            assert_eq!(result.slot, 0, "must carry the dispatch's own slot");
                            assert!(matches!(
                                result.outcome,
                                ToolOutcome::Synthetic {
                                    reason: SyntheticReason::Aborted,
                                    ..
                                }
                            ));
                        }
                        other => panic!("expected a ToolResult, got {other:?}"),
                    }
                    saw_synthetic_result = true;
                }
                RepairAction::UndispatchedCall { .. } => {
                    panic!("this fixture's call was dispatched — case (a), not case (b)");
                }
                RepairAction::TurnInterrupted { turn, seq } => {
                    assert_eq!(*turn, TurnId(0));
                    let event = loaded.get(*seq).expect("the appended TurnEnded");
                    assert_eq!(
                        event.body,
                        EventBody::Journal(JournalEvent::TurnEnded {
                            turn: TurnId(0),
                            reason: TurnEndReason::Interrupted,
                        })
                    );
                    saw_turn_interrupted = true;
                }
            }
        }
        assert!(
            saw_synthetic_result && saw_turn_interrupted,
            "expected both repair kinds to be present and durable"
        );
    }
}
