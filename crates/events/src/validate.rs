//! Whole-log structural validation: the checks too expensive for the append path.
//!
//! [`validate`] runs on import (docs/design.md 3.9), on crash recovery, and in tests — never
//! on the hot path. `EventLog::append`/`append_event` are what keeps a *live* log
//! invariant-clean as each event lands; this module deliberately does not repeat anything
//! they already reject. Every path into an `EventLog` funnels through one of those two
//! functions (`read_jsonl` included), so a second check here for, say, a second preamble or
//! an occupied surface key would be unreachable code. What's left is exactly what a single
//! append genuinely cannot see: facts that depend on events which may not have arrived yet
//! (a dispatched call's eventual result), and cross-references only resolvable after the
//! fact (whether a `source_deltas` entry actually names a matching `StreamDelta`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::event::Event;
use crate::ids::{Seq, SteerItemId, StepId, ToolCallId, TurnId};
use crate::journal::JournalEvent;
use crate::log::EventLog;
use crate::surface::{SurfaceEvent, ToolOutcome, ToolResult};

/// One structural defect a whole-log pass can find but a single `append` cannot. See the
/// module docs for what this deliberately does NOT check (anything
/// `EventLog::append`/`append_event` already rejects at insert time).
///
/// **Wire format, frozen at the current `SCHEMA_VERSION` / `PROTOCOL_VERSION` (docs/design.md
/// 4.5, no compatibility promises).** This rides the JSON-RPC `error.data` field verbatim
/// (docs/design/server-crate.md §5.6) alongside `AppendError`. Renaming a variant or field
/// here is a protocol change, not a refactor.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "violation", rename_all = "snake_case")]
pub enum LogViolation {
    /// No `SurfaceEvent::Preamble` anywhere in the log. `append` allows a journal-only log
    /// indefinitely — `AppendError::PreambleMissing` only fires for a *surface* event — so a
    /// session that logged bookkeeping and nothing else is only visible after the fact.
    MissingPreamble,
    /// An assistant tool call with no `ToolResult` (docs/design.md 2.4's paired-result
    /// rule). `append` cannot reject this at dispatch time: the result may still be coming.
    UnansweredCall {
        /// The step the call was declared in.
        step: StepId,
        /// The call with no result.
        call: ToolCallId,
    },
    /// A `ToolResult` whose call appears in no `AssistantMessage`. `append` only checks a
    /// result's call against journal dispatch/skip bookkeeping, never against any
    /// `AssistantMessage.calls`, so this can only be seen by scanning the whole log.
    OrphanResult {
        /// The call named by the orphaned result.
        call: ToolCallId,
    },
    /// A `ToolResult`'s coordinate disagrees with the assistant message that declared the
    /// call. Both halves of the coordinate are carried so the message can never read "slot
    /// 1 but slot 1" when it is the *step* that differs. (`append` already forces the
    /// result to match its **dispatch**; this catches a dispatch that disagreed with the
    /// assistant message.)
    SlotMismatch {
        /// The call whose result disagrees with its declaration.
        call: ToolCallId,
        /// The step the assistant message declared this call at.
        declared_step: StepId,
        /// The slot the assistant message declared this call at.
        declared_slot: u16,
        /// The step the result actually claims.
        actual_step: StepId,
        /// The slot the result actually claims.
        actual_slot: u16,
    },
    /// `ToolCallSkipped` with no `ToolOutcome::Synthetic` result (docs/design.md 2.4).
    SkippedWithoutSyntheticResult {
        /// The skipped call missing its synthetic result.
        call: ToolCallId,
    },
    /// An event carrying a `StepId` with no preceding `JournalEvent::StepStarted` for that
    /// step.
    UnopenedStep {
        /// The step that was used before it was opened.
        step: StepId,
    },
    /// A `TurnStarted(t)` with no `TurnEnded(t)`, for a turn that is not the last one in the
    /// log — an in-flight turn (the log simply ends mid-turn) is not a violation.
    UnclosedTurn {
        /// The turn that started but never ended.
        turn: TurnId,
    },
    /// `AssistantMessage.source_deltas` naming a `Seq` that is not a `StreamDelta` of that
    /// step.
    DanglingSourceDelta {
        /// The step the assistant message belongs to.
        step: StepId,
        /// The `Seq` that does not resolve to a matching `StreamDelta`.
        seq: Seq,
    },
    /// `SteeringDrained.into` pointing at something other than a `SurfaceEvent::UserMessage`.
    BadSteerLink {
        /// The steering item whose link is bad.
        item: SteerItemId,
        /// The `Seq` it pointed at.
        into: Seq,
    },
    // NO `SeqNotContiguous`. Contiguity is an `AppendError` (`SeqOutOfOrder`) and
    // `append`/`append_event` are the only ways an `EventLog` is built (`read_jsonl`
    // included), so the check is unreachable — do not re-add it.
}

impl std::fmt::Display for LogViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LogViolation::MissingPreamble => write!(f, "log has no preamble"),
            LogViolation::UnansweredCall { step, call } => {
                write!(f, "{call:?} dispatched in {step:?} has no result")
            }
            LogViolation::OrphanResult { call } => {
                write!(
                    f,
                    "result for {call:?} names a call no assistant message issued"
                )
            }
            LogViolation::SlotMismatch {
                call,
                declared_step,
                declared_slot,
                actual_step,
                actual_slot,
            } => {
                write!(
                    f,
                    "{call:?} declared at {declared_step:?} slot {declared_slot} but resulted at {actual_step:?} slot {actual_slot}"
                )
            }
            LogViolation::SkippedWithoutSyntheticResult { call } => {
                write!(f, "{call:?} was skipped but has no synthetic result")
            }
            LogViolation::UnopenedStep { step } => {
                write!(f, "{step:?} was used before a StepStarted opened it")
            }
            LogViolation::UnclosedTurn { turn } => {
                write!(f, "{turn:?} started but never ended")
            }
            LogViolation::DanglingSourceDelta { step, seq } => {
                write!(
                    f,
                    "{step:?} names {seq:?} as a source delta, but it is not a matching StreamDelta"
                )
            }
            LogViolation::BadSteerLink { item, into } => {
                write!(
                    f,
                    "steering item {item:?} drained into {into:?}, which is not a UserMessage"
                )
            }
        }
    }
}

impl std::error::Error for LogViolation {}

/// Whole-log structural check. Run on import (docs/design.md 3.9), on crash recovery, and in
/// tests — never on the hot path. Returns EVERY violation, not just the first. Never panics,
/// and is never called from `append` or `project`.
pub fn validate(log: &EventLog) -> Result<(), Vec<LogViolation>> {
    let events = log.events();
    let mut violations = Vec::new();

    if !events
        .iter()
        .any(|e| matches!(e.body.as_surface(), Some(SurfaceEvent::Preamble(_))))
    {
        violations.push(LogViolation::MissingPreamble);
    }

    // Every call an `AssistantMessage` declared, and every `ToolResult` the log holds,
    // keyed by call.
    let mut declared: BTreeMap<ToolCallId, (StepId, u16)> = BTreeMap::new();
    let mut results: BTreeMap<ToolCallId, &ToolResult> = BTreeMap::new();
    for event in events {
        match event.body.as_surface() {
            Some(SurfaceEvent::AssistantMessage(message)) => {
                for call in &message.calls {
                    declared.insert(call.id.clone(), (message.step, call.slot));
                }
            }
            Some(SurfaceEvent::ToolResult(result)) => {
                results.insert(result.call.clone(), result);
            }
            Some(SurfaceEvent::Preamble(_))
            | Some(SurfaceEvent::UserMessage(_))
            | Some(SurfaceEvent::Shadow(_))
            | None => {}
        }
    }

    for (call, (step, slot)) in &declared {
        match results.get(call) {
            None => violations.push(LogViolation::UnansweredCall {
                step: *step,
                call: call.clone(),
            }),
            Some(result) if result.step != *step || result.slot != *slot => {
                violations.push(LogViolation::SlotMismatch {
                    call: call.clone(),
                    declared_step: *step,
                    declared_slot: *slot,
                    actual_step: result.step,
                    actual_slot: result.slot,
                });
            }
            Some(_) => {}
        }
    }
    for call in results.keys() {
        if !declared.contains_key(call) {
            violations.push(LogViolation::OrphanResult { call: call.clone() });
        }
    }

    for event in events {
        if let Some(JournalEvent::ToolCallSkipped { call, .. }) = event.body.as_journal() {
            let has_synthetic_result = matches!(
                results.get(call),
                Some(ToolResult {
                    outcome: ToolOutcome::Synthetic { .. },
                    ..
                })
            );
            if !has_synthetic_result {
                violations.push(LogViolation::SkippedWithoutSyntheticResult { call: call.clone() });
            }
        }
    }

    let mut opened: BTreeSet<StepId> = BTreeSet::new();
    for event in events {
        if let Some(JournalEvent::StepStarted { step }) = event.body.as_journal() {
            opened.insert(*step);
            continue;
        }
        if let Some(step) = event.step()
            && !opened.contains(&step)
        {
            violations.push(LogViolation::UnopenedStep { step });
        }
    }

    let mut turns_started: BTreeSet<TurnId> = BTreeSet::new();
    let mut turns_ended: BTreeSet<TurnId> = BTreeSet::new();
    for event in events {
        match event.body.as_journal() {
            Some(JournalEvent::TurnStarted { turn, .. }) => {
                turns_started.insert(*turn);
            }
            Some(JournalEvent::TurnEnded { turn, .. }) => {
                turns_ended.insert(*turn);
            }
            _ => {}
        }
    }
    let last_turn = turns_started.iter().next_back().copied();
    for turn in &turns_started {
        if !turns_ended.contains(turn) && Some(*turn) != last_turn {
            violations.push(LogViolation::UnclosedTurn { turn: *turn });
        }
    }

    let by_seq: BTreeMap<Seq, &Event> = events.iter().map(|e| (e.seq, e)).collect();

    for event in events {
        if let Some(SurfaceEvent::AssistantMessage(message)) = event.body.as_surface() {
            for seq in &message.source_deltas {
                let resolves = matches!(
                    by_seq.get(seq).and_then(|e| e.body.as_journal()),
                    Some(JournalEvent::StreamDelta { step, .. }) if *step == message.step
                );
                if !resolves {
                    violations.push(LogViolation::DanglingSourceDelta {
                        step: message.step,
                        seq: *seq,
                    });
                }
            }
        }
    }

    for event in events {
        if let Some(JournalEvent::SteeringDrained { item, into }) = event.body.as_journal() {
            let resolves = matches!(
                by_seq.get(into).and_then(|e| e.body.as_surface()),
                Some(SurfaceEvent::UserMessage(_))
            );
            if !resolves {
                violations.push(LogViolation::BadSteerLink {
                    item: item.clone(),
                    into: *into,
                });
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::Timestamp;
    use crate::content::{ContentBlock, SystemPrompt};
    use crate::event::EventBody;
    use crate::ids::SessionId;
    use crate::journal::TurnTrigger;
    use crate::surface::{
        AssistantMessage, Preamble, StopReason, SyntheticReason, ToolCallRef, UserMessage,
        UserOrigin,
    };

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

    fn user_message_body(turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
            step: StepId::new(turn, step),
            slot,
            origin: UserOrigin::Human,
            content: vec![ContentBlock::text("hi")],
        }))
    }

    fn assistant_message_body(
        turn: u32,
        step: u32,
        calls: Vec<ToolCallRef>,
        source_deltas: Vec<Seq>,
    ) -> EventBody {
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
            source_deltas,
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

    fn tool_result_body(call: &str, turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new(call),
            step: StepId::new(turn, step),
            slot,
            outcome: ToolOutcome::Ok { content: vec![] },
        }))
    }

    fn synthetic_tool_result_body(call: &str, turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new(call),
            step: StepId::new(turn, step),
            slot,
            outcome: ToolOutcome::Synthetic {
                reason: SyntheticReason::SteeredAway,
                message: "skipped".to_string(),
            },
        }))
    }

    fn tool_call_dispatched_body(call: &str, turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Journal(JournalEvent::ToolCallDispatched {
            call: ToolCallId::new(call),
            step: StepId::new(turn, step),
            slot,
            name: "read".to_string(),
            args: serde_json::json!({}),
        })
    }

    fn tool_call_skipped_body(call: &str, turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Journal(JournalEvent::ToolCallSkipped {
            call: ToolCallId::new(call),
            step: StepId::new(turn, step),
            slot,
            reason: SyntheticReason::SteeredAway,
        })
    }

    // Test 1: the §9.1 worked example (two overlapped tool calls; `bash` finishes before
    // `read` even though it was dispatched second) must validate cleanly. `StepStarted`
    // precedes every event at (0,0) here, following design.md §9.1's normative table: a step
    // is opened before any event tagged with it, so a "well-formed" fixture has to actually
    // satisfy every rule, not just echo the doc table.
    #[test]
    fn a_well_formed_turn_validates() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), step_started_body(0, 0)).unwrap();
        log.append(Timestamp(2), user_message_body(0, 0, 0))
            .unwrap();
        log.append(
            Timestamp(3),
            assistant_message_body(
                0,
                0,
                vec![tool_call_ref("read", 0), tool_call_ref("bash", 1)],
                vec![],
            ),
        )
        .unwrap();
        log.append(Timestamp(4), tool_call_dispatched_body("read", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(5), tool_call_dispatched_body("bash", 0, 0, 1))
            .unwrap();
        // `bash` is dispatched second but its result lands first.
        log.append(Timestamp(6), tool_result_body("bash", 0, 0, 1))
            .unwrap();
        log.append(Timestamp(7), tool_result_body("read", 0, 0, 0))
            .unwrap();

        assert_eq!(validate(&log), Ok(()));
    }

    #[test]
    fn missing_preamble_is_reported() {
        let mut log = EventLog::new(SessionId::new("s1"));
        log.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::SessionStarted {
                cwd: "/repo".to_string(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            }),
        )
        .unwrap();

        assert_eq!(validate(&log), Err(vec![LogViolation::MissingPreamble]));
    }

    #[test]
    fn unanswered_call_is_reported() {
        // Built purely via `append` (the ordinary live path) — the append path allows a
        // dispatched call with no result yet, since the result may still be coming.
        let mut log = log_with_preamble();
        log.append(Timestamp(1), step_started_body(0, 0)).unwrap();
        log.append(
            Timestamp(2),
            assistant_message_body(0, 0, vec![tool_call_ref("t1", 0)], vec![]),
        )
        .unwrap();
        log.append(Timestamp(3), tool_call_dispatched_body("t1", 0, 0, 0))
            .unwrap();

        assert_eq!(
            validate(&log),
            Err(vec![LogViolation::UnansweredCall {
                step: StepId::new(0, 0),
                call: ToolCallId::new("t1"),
            }])
        );
    }

    #[test]
    fn orphan_result_is_reported() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), step_started_body(0, 0)).unwrap();
        log.append(Timestamp(2), tool_call_dispatched_body("orphan", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(3), tool_result_body("orphan", 0, 0, 0))
            .unwrap();

        assert_eq!(
            validate(&log),
            Err(vec![LogViolation::OrphanResult {
                call: ToolCallId::new("orphan"),
            }])
        );
    }

    #[test]
    fn slot_mismatch_is_reported() {
        // `EventLog::append` now rejects a `ToolResult` whose coordinate disagrees with
        // ITS OWN dispatch (`AppendError::ResultCoordinateMismatch`, log.rs) — so a
        // mismatch between a result and its dispatch can no longer reach `validate()` at
        // all. What append cannot see is a dispatch that itself disagreed with the
        // assistant message: here `t1` is declared at slot 1 by the assistant message, but
        // its `ToolCallDispatched` names slot 2 instead. The eventual result matches ITS
        // dispatch (slot 2), so `append` accepts every step below; only a whole-log pass
        // can catch that the dispatch drifted from what the assistant actually declared.
        let mut log = log_with_preamble();
        log.append(Timestamp(1), step_started_body(0, 0)).unwrap();
        log.append(
            Timestamp(2),
            assistant_message_body(
                0,
                0,
                vec![tool_call_ref("a", 0), tool_call_ref("t1", 1)],
                vec![],
            ),
        )
        .unwrap();
        log.append(Timestamp(3), tool_call_dispatched_body("a", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(4), tool_call_dispatched_body("t1", 0, 0, 2))
            .unwrap();
        log.append(Timestamp(5), tool_result_body("a", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(6), tool_result_body("t1", 0, 0, 2))
            .unwrap();

        assert_eq!(
            validate(&log),
            Err(vec![LogViolation::SlotMismatch {
                call: ToolCallId::new("t1"),
                declared_step: StepId::new(0, 0),
                declared_slot: 1,
                actual_step: StepId::new(0, 0),
                actual_slot: 2,
            }])
        );
    }

    #[test]
    fn skipped_without_synthetic_is_reported() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), step_started_body(0, 0)).unwrap();
        log.append(
            Timestamp(2),
            assistant_message_body(0, 0, vec![tool_call_ref("t1", 0)], vec![]),
        )
        .unwrap();
        log.append(Timestamp(3), tool_call_skipped_body("t1", 0, 0, 0))
            .unwrap();
        // Answered, but with `Ok` rather than `Synthetic`.
        log.append(Timestamp(4), tool_result_body("t1", 0, 0, 0))
            .unwrap();

        assert_eq!(
            validate(&log),
            Err(vec![LogViolation::SkippedWithoutSyntheticResult {
                call: ToolCallId::new("t1"),
            }])
        );

        // Positive control: the same shape, answered with `Synthetic`, validates.
        let mut ok_log = log_with_preamble();
        ok_log
            .append(Timestamp(1), step_started_body(0, 0))
            .unwrap();
        ok_log
            .append(
                Timestamp(2),
                assistant_message_body(0, 0, vec![tool_call_ref("t1", 0)], vec![]),
            )
            .unwrap();
        ok_log
            .append(Timestamp(3), tool_call_skipped_body("t1", 0, 0, 0))
            .unwrap();
        ok_log
            .append(Timestamp(4), synthetic_tool_result_body("t1", 0, 0, 0))
            .unwrap();
        assert_eq!(validate(&ok_log), Ok(()));
    }

    #[test]
    fn unopened_step_is_reported() {
        // `append` does not require a preceding `StepStarted` — only `validate` does.
        let mut log = log_with_preamble();
        log.append(Timestamp(1), user_message_body(0, 0, 0))
            .unwrap();

        assert_eq!(
            validate(&log),
            Err(vec![LogViolation::UnopenedStep {
                step: StepId::new(0, 0),
            }])
        );
    }

    #[test]
    fn unclosed_turn_is_reported() {
        let mut log = log_with_preamble();
        log.append(
            Timestamp(1),
            EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(0),
                trigger: TurnTrigger::UserInput,
            }),
        )
        .unwrap();
        // A second, later turn starts — turn 0 is no longer "the last one in the log", so
        // its missing `TurnEnded` is now a genuine violation rather than in-flight.
        log.append(
            Timestamp(2),
            EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(1),
                trigger: TurnTrigger::FollowUp,
            }),
        )
        .unwrap();

        assert_eq!(
            validate(&log),
            Err(vec![LogViolation::UnclosedTurn { turn: TurnId(0) }])
        );
    }

    #[test]
    fn dangling_source_delta_is_reported() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), step_started_body(0, 0)).unwrap();
        log.append(
            Timestamp(2),
            assistant_message_body(0, 0, vec![], vec![Seq(99)]),
        )
        .unwrap();

        assert_eq!(
            validate(&log),
            Err(vec![LogViolation::DanglingSourceDelta {
                step: StepId::new(0, 0),
                seq: Seq(99),
            }])
        );
    }

    #[test]
    fn bad_steer_link_is_reported() {
        let mut log = EventLog::new(SessionId::new("s1"));
        // Seq(0) resolves to `SessionStarted`, not a `UserMessage`.
        log.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::SessionStarted {
                cwd: "/repo".to_string(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            }),
        )
        .unwrap();
        log.append(Timestamp(1), preamble_body()).unwrap();
        log.append(
            Timestamp(2),
            EventBody::Journal(JournalEvent::SteeringDrained {
                item: SteerItemId::new("i1"),
                into: Seq(0),
            }),
        )
        .unwrap();

        assert_eq!(
            validate(&log),
            Err(vec![LogViolation::BadSteerLink {
                item: SteerItemId::new("i1"),
                into: Seq(0),
            }])
        );
    }

    #[test]
    fn in_flight_turn_is_not_a_violation() {
        let mut log = log_with_preamble();
        log.append(
            Timestamp(1),
            EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(0),
                trigger: TurnTrigger::UserInput,
            }),
        )
        .unwrap();
        log.append(Timestamp(2), step_started_body(0, 0)).unwrap();
        log.append(Timestamp(3), user_message_body(0, 0, 0))
            .unwrap();
        log.append(Timestamp(4), assistant_message_body(0, 0, vec![], vec![]))
            .unwrap();
        // The log just ends here, mid-turn — no `TurnEnded { turn: TurnId(0) }`.

        assert_eq!(validate(&log), Ok(()));

        // Sanity check the turn really is unclosed, so this test isn't accidentally passing
        // for an unrelated reason.
        assert!(
            !log.events()
                .iter()
                .any(|e| matches!(e.body.as_journal(), Some(JournalEvent::TurnEnded { .. })))
        );
    }

    #[test]
    fn all_violations_are_reported_together() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), step_started_body(0, 0)).unwrap();
        // Defect 1: a dangling source delta.
        log.append(
            Timestamp(2),
            assistant_message_body(0, 0, vec![tool_call_ref("t1", 0)], vec![Seq(99)]),
        )
        .unwrap();
        // Defect 2: `t1` is dispatched but never resulted.
        log.append(Timestamp(3), tool_call_dispatched_body("t1", 0, 0, 0))
            .unwrap();
        // Defect 3: a steering link pointing at the preamble instead of a `UserMessage`.
        log.append(
            Timestamp(4),
            EventBody::Journal(JournalEvent::SteeringDrained {
                item: SteerItemId::new("i1"),
                into: Seq(0),
            }),
        )
        .unwrap();

        let violations = validate(&log).unwrap_err();
        assert_eq!(violations.len(), 3);
        assert!(violations.contains(&LogViolation::DanglingSourceDelta {
            step: StepId::new(0, 0),
            seq: Seq(99),
        }));
        assert!(violations.contains(&LogViolation::UnansweredCall {
            step: StepId::new(0, 0),
            call: ToolCallId::new("t1"),
        }));
        assert!(violations.contains(&LogViolation::BadSteerLink {
            item: SteerItemId::new("i1"),
            into: Seq(0),
        }));
    }

    #[test]
    fn every_violation_has_a_display_line() {
        // Not a substitute for the per-variant tests above — just pins that every arm of the
        // `Display` match is reachable and produces non-empty text, since none of those tests
        // exercise `Display` itself.
        let samples = [
            LogViolation::MissingPreamble,
            LogViolation::UnansweredCall {
                step: StepId::new(0, 0),
                call: ToolCallId::new("t1"),
            },
            LogViolation::OrphanResult {
                call: ToolCallId::new("t1"),
            },
            LogViolation::SlotMismatch {
                call: ToolCallId::new("t1"),
                declared_step: StepId::new(0, 0),
                declared_slot: 0,
                actual_step: StepId::new(0, 0),
                actual_slot: 1,
            },
            LogViolation::SkippedWithoutSyntheticResult {
                call: ToolCallId::new("t1"),
            },
            LogViolation::UnopenedStep {
                step: StepId::new(0, 0),
            },
            LogViolation::UnclosedTurn { turn: TurnId(0) },
            LogViolation::DanglingSourceDelta {
                step: StepId::new(0, 0),
                seq: Seq(0),
            },
            LogViolation::BadSteerLink {
                item: SteerItemId::new("i1"),
                into: Seq(0),
            },
        ];
        for violation in samples {
            assert!(!violation.to_string().is_empty());
        }
    }

    /// One value of every `LogViolation` variant. `pub(crate)` so `log.rs`'s
    /// `variant_tags_are_unique_and_snake_case` test can reuse it without duplicating the
    /// sample list.
    pub(crate) fn all_log_violations() -> Vec<LogViolation> {
        vec![
            LogViolation::MissingPreamble,
            LogViolation::UnansweredCall {
                step: StepId::new(0, 0),
                call: ToolCallId::new("t1"),
            },
            LogViolation::OrphanResult {
                call: ToolCallId::new("t1"),
            },
            LogViolation::SlotMismatch {
                call: ToolCallId::new("t1"),
                declared_step: StepId::new(0, 0),
                declared_slot: 0,
                actual_step: StepId::new(0, 0),
                actual_slot: 1,
            },
            LogViolation::SkippedWithoutSyntheticResult {
                call: ToolCallId::new("t1"),
            },
            LogViolation::UnopenedStep {
                step: StepId::new(0, 0),
            },
            LogViolation::UnclosedTurn { turn: TurnId(0) },
            LogViolation::DanglingSourceDelta {
                step: StepId::new(0, 0),
                seq: Seq(0),
            },
            LogViolation::BadSteerLink {
                item: SteerItemId::new("i1"),
                into: Seq(0),
            },
        ]
    }

    #[test]
    fn log_violations_round_trip() {
        let violations = all_log_violations();
        assert_eq!(violations.len(), 9, "one sample per LogViolation variant");
        let json = serde_json::to_string(&violations).unwrap();
        let decoded: Vec<LogViolation> = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, violations);
    }
}
