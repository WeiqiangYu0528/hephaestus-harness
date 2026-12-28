//! Where a session may be forked, and the small pure helpers `session/fork` and
//! `workspace/undoRestore` share (the fork/rewind brief, user rulings 2026-10-06).
//!
//! # The cut
//!
//! A fork ends at a turn boundary, never inside a turn. [`fork_point`] turns "before turn `T`" into
//! the `Seq` of the last event the new session keeps, by what the log itself says:
//!
//! - It keeps everything up to and including the previous turn's last event, and everything logged
//!   between the two turns: the previous turn's `WorkspaceSnapshotted` (the server appends it after
//!   `TurnEnded`), a `session/setMode` made while idle, a `SessionStart` hook, a client's own
//!   `log/append`.
//! - It drops whatever the SUBMISSION of `T` appended: `dispatch_submit_turn` writes, in this order
//!   and all before `Agent::run_turn` appends `TurnStarted`, (a) the `pending: false`
//!   `PermissionModeChanged` that applies a mode change requested while a turn ran, (b) one
//!   `SkillExpanded` per skill the prompt named, (c) the `UserPromptSubmit` hook's `HookInvoked`
//!   and `HookSettled`. The prelude and user messages come after `TurnStarted`. So the cut walks
//!   back from `TurnStarted { T }` over exactly those three kinds, and stops at the first event
//!   that is not one of them. (a) is told apart from an idle `session/setMode`, which is also
//!   `pending: false`, by what is outstanding before it: a submission resolves a request that was
//!   still `pending: true`, and an idle change resolves nothing (`permission_mode_outstanding`,
//!   the fold `dispatch_submit_turn` itself decides on).
//! - `before_turn: None` is the whole log, less a trailing `SessionEnded`: a fork is a new, live
//!   session, and carrying over the source's closing event would make it a lie.
//!
//! A cut is refused when a background child session is still unsettled at it (a `ChildSpawned` in
//! the kept part with no `ChildSettled`). The child belongs to the source and may still be running;
//! `session/resume` of a log that spawned a child it never saw settle runs crash recovery over that
//! child (`SessionStore::resume`), which would close the live turn of someone else's session.
//!
//! The pointer property this protects: every copied event keeps the `Seq` it had in the source, so
//! a `Shadow` or a `StreamDelta` source list in the fork still points at the event it meant.

use hephaestus_events::{
    Event, EventBody, JournalEvent, Seq, SessionId, Timestamp, TurnId, VcsStatus,
};

use crate::dispatch::permission_mode_outstanding;

/// Why a fork may not cut where it was asked to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum ForkPointError {
    /// The session never started this turn.
    UnknownTurn(TurnId),
    /// A background child spawned before the cut had not settled by then.
    UnsettledChild(SessionId),
}

/// The `Seq` of the last event a fork of `events` keeps, for `before_turn` (see this module's
/// doc comment for what that means and why). `events` is the source's log from `Seq(0)`.
pub(crate) fn fork_point(
    events: &[Event],
    before_turn: Option<TurnId>,
) -> Result<Seq, ForkPointError> {
    let end = match before_turn {
        None => whole_log_end(events),
        Some(turn) => submission_start(events, turn).ok_or(ForkPointError::UnknownTurn(turn))?,
    };
    // `end` is exclusive: the part kept is `events[..end]`.
    let kept = &events[..end];
    if let Some(child) = first_unsettled_child(kept) {
        return Err(ForkPointError::UnsettledChild(child));
    }
    Ok(kept.last().map_or(Seq::ZERO, |event| event.seq))
}

/// One past the last event of the whole log a fork keeps: everything except a trailing run of the
/// events that end a session, `SessionEnded` and `SessionHidden`. `SessionStarted` at index 0 is
/// never dropped.
fn whole_log_end(events: &[Event]) -> usize {
    let mut end = events.len();
    while end > 1
        && matches!(
            events[end - 1].body,
            EventBody::Journal(JournalEvent::SessionEnded { .. } | JournalEvent::SessionHidden)
        )
    {
        end -= 1;
    }
    end
}

/// The index of the first event the submission of `turn` appended, or `None` when the log has no
/// `TurnStarted` for `turn`. Walks back from `TurnStarted` over the three kinds of event a
/// submission appends ahead of it, and no further.
fn submission_start(events: &[Event], turn: TurnId) -> Option<usize> {
    let started = events.iter().position(|event| {
        matches!(
            &event.body,
            EventBody::Journal(JournalEvent::TurnStarted { turn: started, .. }) if *started == turn
        )
    })?;
    let mut start = started;
    // `start > 1`: index 0 is `SessionStarted`, which no submission appends.
    while start > 1 {
        let appended_by_the_submission = match &events[start - 1].body {
            EventBody::Journal(
                JournalEvent::HookInvoked {
                    turn: Some(hooked), ..
                }
                | JournalEvent::HookSettled {
                    turn: Some(hooked), ..
                },
            ) => *hooked == turn,
            EventBody::Journal(JournalEvent::SkillExpanded { step, .. }) => step.turn == turn,
            EventBody::Journal(JournalEvent::PermissionModeChanged { pending: false, .. }) => {
                permission_mode_outstanding(&events[..start - 1]).is_some()
            }
            _ => false,
        };
        if !appended_by_the_submission {
            break;
        }
        start -= 1;
    }
    Some(start)
}

/// The first child (in spawn order) that `events` spawned and never saw settle.
fn first_unsettled_child(events: &[Event]) -> Option<SessionId> {
    let mut open: Vec<&SessionId> = Vec::new();
    for event in events {
        match &event.body {
            EventBody::Journal(JournalEvent::ChildSpawned { child, .. }) => open.push(child),
            EventBody::Journal(JournalEvent::ChildSettled { child, .. }) => {
                open.retain(|spawned| *spawned != child);
            }
            _ => {}
        }
    }
    open.first().map(|child| (*child).clone())
}

/// The workspace status of `turn`'s `WorkspaceSnapshotted`, newest first — the lookup `turn/diff`
/// makes, so a rewind and a diff always agree on which snapshot a turn has. `None` when the log
/// holds none for `turn`.
pub(crate) fn turn_snapshot(events: &[Event], turn: TurnId) -> Option<VcsStatus> {
    events.iter().rev().find_map(|event| match &event.body {
        EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
            turn: snapshotted,
            status,
            ..
        }) if *snapshotted == turn => Some(status.clone()),
        _ => None,
    })
}

/// The name a restore's safety snapshot is kept under, inside its session's namespace
/// (`refs/hephaestus/restores/<session>/<label>`): the injected clock's milliseconds, in decimal
/// — digits only, so it is a valid ref-name segment as it stands. Unique because `vcs::restore`
/// creates a label and never moves one (a repeat is refused), and because no two restores of one
/// session can start in the same millisecond: each runs several `git` children on the one dispatch
/// thread. A clock that stood still would get that refusal, never an overwrite.
pub(crate) fn restore_label(now: Timestamp) -> String {
    now.0.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{
        ChildOutcome, EventLog, HookDecision, HookHandlerId, HookOutcome, HookPoint, ObjectId,
        PermissionMode, SessionEndReason, StepId, TurnEndReason, TurnTrigger,
    };

    /// A log of journal events only (they carry no log-relative invariant), `Seq(i)` for the
    /// i-th, so a test names a position by its index.
    fn log_of(bodies: Vec<JournalEvent>) -> Vec<Event> {
        let mut log = EventLog::new(SessionId::new("source"));
        for (at, body) in bodies.into_iter().enumerate() {
            log.append(Timestamp(at as u64), EventBody::Journal(body))
                .expect("a journal event always appends");
        }
        log.events().to_vec()
    }

    fn started() -> JournalEvent {
        JournalEvent::SessionStarted {
            cwd: "/work".to_string(),
            model: "m".to_string(),
            parent: None,
            forked_from: None,
        }
    }

    fn turn_started(turn: u32) -> JournalEvent {
        JournalEvent::TurnStarted {
            turn: TurnId(turn),
            trigger: TurnTrigger::UserInput,
        }
    }

    fn turn_ended(turn: u32) -> JournalEvent {
        JournalEvent::TurnEnded {
            turn: TurnId(turn),
            reason: TurnEndReason::Completed,
        }
    }

    fn snapshot(turn: u32) -> JournalEvent {
        JournalEvent::WorkspaceSnapshotted {
            turn: TurnId(turn),
            status: VcsStatus::Captured {
                root: "/work".to_string(),
                base: ObjectId::new("a".repeat(40)),
                head: ObjectId::new("b".repeat(40)),
            },
            files: vec![],
            truncated: false,
            omitted_files: 0,
            verification: None,
        }
    }

    fn mode(to: PermissionMode, pending: bool) -> JournalEvent {
        JournalEvent::PermissionModeChanged {
            from: PermissionMode::Ask,
            to,
            pending,
        }
    }

    fn hook_invoked(turn: Option<u32>, point: HookPoint) -> JournalEvent {
        JournalEvent::HookInvoked {
            turn: turn.map(TurnId),
            point,
            handler: HookHandlerId::new("user:h:0:0"),
            matcher: String::new(),
        }
    }

    fn hook_settled(turn: Option<u32>, point: HookPoint) -> JournalEvent {
        JournalEvent::HookSettled {
            turn: turn.map(TurnId),
            point,
            handler: HookHandlerId::new("user:h:0:0"),
            outcome: HookOutcome::Exited { code: 0 },
            decision: HookDecision::NoOpinion,
            exit_code: Some(0),
            stderr_summary: String::new(),
            updated_input_ignored: false,
            duration_ms: 1,
        }
    }

    fn skill_expanded(turn: u32) -> JournalEvent {
        JournalEvent::SkillExpanded {
            name: "review".to_string(),
            root_rank: 0,
            path: "/work/.hephaestus/skills/review".to_string(),
            sha256: "c".repeat(64),
            body_bytes: 10,
            arguments_present: false,
            substituted: false,
            step: StepId::new(turn, 0),
            slot: 0,
        }
    }

    fn spawned(child: &str) -> JournalEvent {
        JournalEvent::ChildSpawned {
            child: SessionId::new(child),
            call: hephaestus_events::ToolCallId::new("call"),
        }
    }

    fn settled(child: &str) -> JournalEvent {
        JournalEvent::ChildSettled {
            child: SessionId::new(child),
            outcome: ChildOutcome::Completed,
        }
    }

    /// The `Seq` index of the cut, as the plain number a test compares.
    fn cut(events: &[Event], before_turn: Option<u32>) -> Result<u64, ForkPointError> {
        fork_point(events, before_turn.map(TurnId)).map(|seq| seq.0)
    }

    #[test]
    fn no_turn_means_the_whole_log() {
        let events = log_of(vec![
            started(),
            turn_started(0),
            turn_ended(0),
            snapshot(0),
            mode(PermissionMode::Plan, false),
        ]);
        assert_eq!(cut(&events, None), Ok(4));
        // Nothing but `SessionStarted`: the cut is the session's own first event.
        assert_eq!(cut(&log_of(vec![started()]), None), Ok(0));
    }

    #[test]
    fn the_whole_log_leaves_off_the_events_that_end_a_session() {
        let ended = JournalEvent::SessionEnded {
            reason: SessionEndReason::Closed,
        };
        let events = log_of(vec![
            started(),
            turn_started(0),
            turn_ended(0),
            snapshot(0),
            ended.clone(),
        ]);
        assert_eq!(cut(&events, None), Ok(3));
        // A hidden, closed session ends in both; both go.
        let events = log_of(vec![
            started(),
            turn_started(0),
            turn_ended(0),
            ended,
            JournalEvent::SessionHidden,
        ]);
        assert_eq!(cut(&events, None), Ok(2));
        // `SessionStarted` itself is never trimmed.
        assert_eq!(
            cut(&log_of(vec![started(), JournalEvent::SessionHidden]), None),
            Ok(0)
        );
    }

    #[test]
    fn a_cut_before_a_turn_keeps_the_previous_turns_tail_and_what_was_logged_between() {
        // 0 started, 1 TurnStarted(0), 2 TurnEnded(0), 3 snapshot(0), 4 an idle mode change,
        // 5 TurnStarted(1), 6 TurnEnded(1), 7 snapshot(1)
        let events = log_of(vec![
            started(),
            turn_started(0),
            turn_ended(0),
            snapshot(0),
            mode(PermissionMode::Plan, false),
            turn_started(1),
            turn_ended(1),
            snapshot(1),
        ]);
        // Before turn 1: through the idle mode change (4) — the snapshot and the change were
        // both logged between the two turns — and nothing of turn 1.
        assert_eq!(cut(&events, Some(1)), Ok(4));
        // Before turn 0: only `SessionStarted`.
        assert_eq!(cut(&events, Some(0)), Ok(0));
    }

    #[test]
    fn what_the_submission_appended_is_not_kept() {
        // 0 started, 1 TurnStarted(0), 2 a mode change asked for mid-turn (pending),
        // 3 TurnEnded(0), 4 snapshot(0), 5 the submission applying it (resolution),
        // 6 SkillExpanded(1), 7 hook invoked, 8 hook settled, 9 TurnStarted(1)
        let events = log_of(vec![
            started(),
            turn_started(0),
            mode(PermissionMode::Plan, true),
            turn_ended(0),
            snapshot(0),
            mode(PermissionMode::Plan, false),
            skill_expanded(1),
            hook_invoked(Some(1), HookPoint::UserPromptSubmit),
            hook_settled(Some(1), HookPoint::UserPromptSubmit),
            turn_started(1),
        ]);
        assert_eq!(
            cut(&events, Some(1)),
            Ok(4),
            "everything from 5 to 8 is the submission's"
        );
    }

    #[test]
    fn an_idle_mode_change_is_not_a_submissions_resolution() {
        // The change was made while idle (`pending: false`, nothing outstanding before it): the
        // user's own act between the turns, so it is kept.
        let events = log_of(vec![
            started(),
            turn_started(0),
            turn_ended(0),
            snapshot(0),
            mode(PermissionMode::Plan, false),
            hook_invoked(Some(1), HookPoint::UserPromptSubmit),
            hook_settled(Some(1), HookPoint::UserPromptSubmit),
            turn_started(1),
        ]);
        assert_eq!(cut(&events, Some(1)), Ok(4));
    }

    #[test]
    fn hook_events_of_other_turns_and_points_stay() {
        // A `SessionStart` hook (no turn) logged between the turns on a resume stays, and so do
        // the hook events of another turn; only turn 1's own go.
        let events = log_of(vec![
            started(),
            turn_started(0),
            hook_invoked(Some(0), HookPoint::Stop),
            hook_settled(Some(0), HookPoint::Stop),
            turn_ended(0),
            snapshot(0),
            hook_invoked(None, HookPoint::SessionStart),
            hook_settled(None, HookPoint::SessionStart),
            hook_invoked(Some(1), HookPoint::UserPromptSubmit),
            hook_settled(Some(1), HookPoint::UserPromptSubmit),
            turn_started(1),
        ]);
        assert_eq!(
            cut(&events, Some(1)),
            Ok(7),
            "through the SessionStart hook's settle"
        );
    }

    #[test]
    fn a_skill_of_another_turn_right_before_the_start_stays() {
        // `SkillExpanded` carries its turn: one for turn 0 sitting just before `TurnStarted(1)`
        // cannot be turn 1's own submission.
        let events = log_of(vec![
            started(),
            turn_started(0),
            turn_ended(0),
            snapshot(0),
            skill_expanded(0),
            turn_started(1),
        ]);
        assert_eq!(cut(&events, Some(1)), Ok(4));
    }

    #[test]
    fn a_turn_the_session_never_had_is_refused() {
        let events = log_of(vec![started(), turn_started(0), turn_ended(0), snapshot(0)]);
        assert_eq!(
            cut(&events, Some(1)),
            Err(ForkPointError::UnknownTurn(TurnId(1)))
        );
        assert_eq!(
            cut(&events, Some(9)),
            Err(ForkPointError::UnknownTurn(TurnId(9)))
        );
    }

    #[test]
    fn a_cut_inside_a_background_childs_life_is_refused() {
        // 0 started, 1 TurnStarted(0), 2 spawned, 3 TurnEnded(0), 4 snapshot(0),
        // 5 TurnStarted(1), 6 settled, 7 TurnEnded(1)
        let events = log_of(vec![
            started(),
            turn_started(0),
            spawned("child"),
            turn_ended(0),
            snapshot(0),
            turn_started(1),
            settled("child"),
            turn_ended(1),
        ]);
        // Before turn 1 the child has not settled yet.
        assert_eq!(
            cut(&events, Some(1)),
            Err(ForkPointError::UnsettledChild(SessionId::new("child")))
        );
        // The whole log has the settle in it, and a cut before the spawn has no child at all.
        assert_eq!(cut(&events, None), Ok(7));
        assert_eq!(cut(&events, Some(0)), Ok(0));
        // A child still unsettled at the end of the log refuses the whole log too.
        let events = log_of(vec![
            started(),
            turn_started(0),
            spawned("child"),
            turn_ended(0),
        ]);
        assert_eq!(
            cut(&events, None),
            Err(ForkPointError::UnsettledChild(SessionId::new("child")))
        );
    }

    #[test]
    fn the_snapshot_of_a_turn_is_found_newest_first() {
        let events = log_of(vec![started(), turn_started(0), turn_ended(0), snapshot(0)]);
        assert!(matches!(
            turn_snapshot(&events, TurnId(0)),
            Some(VcsStatus::Captured { .. })
        ));
        assert_eq!(turn_snapshot(&events, TurnId(1)), None);

        // A second snapshot of the same turn wins, as it does for `turn/diff`.
        let events = log_of(vec![
            started(),
            snapshot(0),
            JournalEvent::WorkspaceSnapshotted {
                turn: TurnId(0),
                status: VcsStatus::NoRepository,
                files: vec![],
                truncated: false,
                omitted_files: 0,
                verification: None,
            },
        ]);
        assert_eq!(
            turn_snapshot(&events, TurnId(0)),
            Some(VcsStatus::NoRepository)
        );
    }

    #[test]
    fn a_restore_label_is_the_clocks_milliseconds() {
        assert_eq!(restore_label(Timestamp(1_700_000_000_123)), "1700000000123");
        assert_ne!(restore_label(Timestamp(1)), restore_label(Timestamp(2)));
    }
}
