//! Crash recovery: turns `validate()`'s violation list into an append-only repair worklist
//! (docs/design/server-crate.md §4).
//!
//! Recovery never truncates or rewrites — every repair is an ordinary `EventLog::append`,
//! subject to the same sixteen checks a live write goes through (Global Constraint 2/5). The
//! only two violations this module knows how to heal are `UnansweredCall` (a dispatched call
//! whose result never landed before the process died) and `UnclosedTurn` (a turn the process
//! died in the middle of). Everything else `validate()` can report — `OrphanResult`,
//! `SlotMismatch`, `DanglingSourceDelta`, and so on — is a genuine structural defect that no
//! append can paper over, and is left as residue for the caller to refuse the session over.

use hephaestus_events::{
    EventBody, EventLog, JournalEvent, LogViolation, StepId, SurfaceEvent, SyntheticReason,
    Timestamp, ToolCallId, ToolOutcome, ToolResult, TurnEndReason, validate,
};
use hephaestus_protocol::RepairAction;

/// Repairs a loaded log in place by APPENDING. Never truncates, never rewrites.
///
/// For each `LogViolation::UnansweredCall { step, call }`: finds that call's
/// `ToolCallDispatched`/`ToolCallSkipped` event to recover its EXACT `(step, slot)` —
/// guessing trips `AppendError::ResultCoordinateMismatch` — and appends
/// `ToolResult { call, step, slot, outcome: Synthetic { Aborted, .. } }`.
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
pub fn repair(log: &mut EventLog, now: Timestamp) -> Result<Vec<RepairAction>, Vec<LogViolation>> {
    let violations = match validate(log) {
        Ok(()) => return Ok(Vec::new()),
        Err(violations) => violations,
    };

    let mut actions = Vec::new();

    // Pass 1: unanswered calls get synthetic results.
    for violation in &violations {
        if let LogViolation::UnansweredCall { call, .. } = violation {
            let Some((step, slot)) = dispatch_coordinate(log, call) else {
                // No `ToolCallDispatched`/`ToolCallSkipped` event exists for this call at
                // all, so there is no coordinate to recover — repair cannot guess one
                // without risking `ResultCoordinateMismatch` (or worse, `UnknownCall`, since
                // an undispatched call has no `open_calls` entry to answer). Leave it; the
                // re-`validate` below reports it as residue.
                continue;
            };
            let seq = log
                .append(
                    now,
                    EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                        call: call.clone(),
                        step,
                        slot,
                        outcome: ToolOutcome::Synthetic {
                            reason: SyntheticReason::Aborted,
                            message: "Interrupted by process exit.".to_string(),
                        },
                    })),
                )
                .expect(
                    "dispatch_coordinate recovered this call's own dispatch coordinate, so the \
                     synthetic result cannot trip ResultCoordinateMismatch — and every other \
                     append check (UnknownCall, DuplicateResult, key occupancy) is satisfied by \
                     construction for a call `validate` just reported as unanswered",
                );
            actions.push(RepairAction::SyntheticResult {
                call: call.clone(),
                seq,
            });
        }
    }

    // Pass 2: unclosed turns close as `Interrupted` — after every synthetic result above, so
    // a turn's `TurnEnded` never lands over a log whose calls are still unanswered.
    for violation in &violations {
        if let LogViolation::UnclosedTurn { turn } = violation {
            let seq = log
                .append(
                    now,
                    EventBody::Journal(JournalEvent::TurnEnded {
                        turn: *turn,
                        reason: TurnEndReason::Interrupted,
                    }),
                )
                .expect(
                    "journal events carry no append-time invariant besides opening a call \
                     (`check_append`'s `Journal` arm is infallible for every other variant), so \
                     `TurnEnded` can never be rejected",
                );
            actions.push(RepairAction::TurnInterrupted { turn: *turn, seq });
        }
    }

    match validate(log) {
        Ok(()) => Ok(actions),
        Err(residual) => Err(residual),
    }
}

/// Locates the dispatch event for `call` and returns its `(StepId, u16)`.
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

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{
        AppendError, AssistantMessage, ContentBlock, Lane, Preamble, Seq, SessionId, StopReason,
        SurfaceKey, SystemPrompt, ToolCallRef, TurnId, TurnTrigger, UserMessage, UserOrigin,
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

    // Test 1 (brief): a well-formed session (spec §8.1 shape) needs no repair and gets
    // nothing appended.
    #[test]
    fn clean_log_needs_no_repair() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), step_started_body(0, 0)).unwrap();
        log.append(Timestamp(2), user_message_body(0, 0, 0))
            .unwrap();
        log.append(Timestamp(3), assistant_message_body(0, 0, vec![]))
            .unwrap();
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

        for action in &actions {
            match action {
                RepairAction::SyntheticResult { seq, .. } => {
                    assert!(loaded.get(*seq).is_some());
                }
                RepairAction::TurnInterrupted { seq, .. } => {
                    assert!(loaded.get(*seq).is_some());
                }
            }
        }
    }
}
