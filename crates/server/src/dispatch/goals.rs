//! A goal owns a bounded sequence of regular turns. Only the dispatcher that
//! owns the live attempt may advance it. A saved row alone never starts work.
use super::*;
use hephaestus_events::{CheckUnavailable, CheckVerdict, StopReason, SyntheticReason};
use hephaestus_protocol::{GoalAction, GoalRequest, GoalStatus, GoalView};

// A permanently red check or a model that never signals completion must not
// loop indefinitely on a local provider. Bound even a custom client budget.
const MAX_ATTEMPTS: u8 = 20;

pub(super) fn instructions(goal: &GoalView) -> ContentBlock {
    let mut instructions = format!(
        "Goal instructions for this turn\nAttempt {} of {}.\n\
         Each attempt is one turn. The harness automatically starts the next attempt when work remains. \
         Use earlier progress and respect the original constraints and permissions. Never weaken checks. \
         Give short evidence and finish your public reply with exactly one standalone status line:\n\
         - Goal complete. Use only when the entire objective is met and any selected checks pass.\n\
         - Goal continuing. Use when a next step is possible, including a planned second phase or a failed check you can fix. \
         A requested first-turn plan is progress. End that plan with Goal continuing.\n\
         - Goal blocked. Use only if progress requires outside help. State exactly what you need from the user. \
         Waiting for another automatic attempt is never a blocker. These rules apply only to this goal turn.",
        goal.attempt, goal.max_attempts
    );
    if goal.attempt > 1 {
        instructions.push_str("\nOriginal objective\n");
        instructions.push_str(&goal.objective);
    }
    ContentBlock::text(instructions)
}

impl Server {
    fn current_goal(&self, session: &SessionId) -> Result<Option<GoalView>, StoreError> {
        if let Some(live) = self.turns.get(session).and_then(|live| live.goal.as_ref()) {
            return Ok(Some(live.clone()));
        }
        let mut saved = self.store().goal(session)?;
        if let Some(goal) = &mut saved
            && goal.status == GoalStatus::Running
        {
            // The daemon exited or Stop disarmed an attempt before its worker
            // settled. Neither a reconnect nor a new ordinary turn can restart it.
            goal.status = GoalStatus::Paused;
            goal.detail = "Interrupted. The last attempt counts toward the limit.".into();
        }
        Ok(saved)
    }

    pub(super) fn control_goal(
        &mut self,
        id: RequestId,
        session: SessionId,
        action: GoalAction,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let mut goal = match self.current_goal(&session) {
            Ok(value) => value,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };
        if let GoalAction::Pause { start } | GoalAction::Clear { start } = action {
            let Some(current) = goal.as_mut().filter(|g| g.start == start) else {
                return emit(error_frame(
                    Some(id),
                    RpcError::invalid_params("The goal has changed."),
                ));
            };
            if current.status == GoalStatus::Running {
                self.interrupt_session(&session);
                current.status = GoalStatus::Paused;
                current.detail = "Paused by you. The last attempt counts toward the limit.".into();
            }
            if matches!(action, GoalAction::Clear { .. }) {
                goal = None;
            }
            if let Err(e) = self.store_mut().set_goal(&session, goal.as_ref()) {
                return emit(store_error(Some(id), e, Some(&session)));
            }
        }
        emit(ok(Some(id), Response::Goal { session, goal }));
    }

    pub(super) fn submit_goal(
        &mut self,
        id: RequestId,
        session: SessionId,
        request: GoalRequest,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let previous = match self.current_goal(&session) {
            Ok(value) => value,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };
        let invalid = |detail| error_frame(Some(id.clone()), RpcError::invalid_params(detail));
        let goal = match request {
            GoalRequest::Start {
                objective,
                checks,
                effort,
                max_attempts,
            } => {
                if objective.trim().is_empty() || objective.len() > 16384 {
                    return emit(invalid("Enter a goal of up to 16 KiB."));
                }
                if !(1..=MAX_ATTEMPTS).contains(&max_attempts) {
                    return emit(invalid("Choose an attempt limit from 1 to 20."));
                }
                if previous.as_ref().is_some_and(|g| {
                    g.status == GoalStatus::Running
                        || (matches!(g.status, GoalStatus::Paused | GoalStatus::Blocked)
                            && g.attempt < g.max_attempts)
                }) {
                    return emit(invalid("Resume or clear the current goal first."));
                }
                GoalView {
                    objective,
                    checks,
                    effort,
                    max_attempts,
                    attempt: 0,
                    start: TurnId(0),
                    turn: TurnId(0),
                    status: GoalStatus::Running,
                    detail: String::new(),
                }
            }
            GoalRequest::Resume { turn } => {
                let Some(mut goal) = previous.filter(|g| {
                    g.turn == turn
                        && matches!(g.status, GoalStatus::Paused | GoalStatus::Blocked)
                        && g.attempt < g.max_attempts
                }) else {
                    return emit(invalid("No paused goal with attempts left at this turn."));
                };
                goal.detail = "The user resumed this goal. Recheck the current workspace.".into();
                goal
            }
        };
        self.run_goal(Some(id), session, goal, emit);
    }

    /// The threaded daemon returns after acceptance. The inline engine used
    /// by embedders has already finished the attempt and can iterate in place.
    pub(super) fn run_goal(
        &mut self,
        mut request: Option<RequestId>,
        session: SessionId,
        mut goal: GoalView,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        loop {
            let automatic = request.is_none();
            let id = request
                .take()
                .unwrap_or_else(|| RequestId::Text("internal-goal".into()));
            let prior = goal.clone();
            goal.attempt += 1;
            goal.status = GoalStatus::Running;
            let prompt = if goal.attempt == 1 {
                goal.objective.clone()
            } else {
                format!(
                    "Goal attempt {} of {}. {} Continue toward the original objective.",
                    goal.attempt, goal.max_attempts, goal.detail
                )
            };
            let mut accepted = false;
            let checks = goal.checks.clone();
            self.dispatch_submit_turn(
                id,
                session.clone(),
                vec![ContentBlock::text(prompt)],
                vec![],
                goal.effort.clone(),
                None,
                Some(&mut goal),
                checks,
                &mut |frame| {
                    if let ServerMessage::Response(response) = &frame {
                        accepted = matches!(
                            response.outcome,
                            Outcome::Result(Response::TurnSubmitted { .. })
                        );
                        if automatic {
                            return;
                        }
                    }
                    emit(frame);
                },
            );
            if !accepted {
                if automatic {
                    let mut blocked = prior;
                    blocked.status = GoalStatus::Blocked;
                    blocked.detail =
                        "Could not start another turn. Check the session and permissions.".into();
                    self.save_goal_status(&session, &blocked);
                }
                return;
            }
            if let Some(live) = self.turns.get_mut(&session) {
                live.goal = Some(goal);
                return;
            }
            let Some(next) = self.settle_goal(&session, goal) else {
                return;
            };
            goal = next;
        }
    }

    fn save_goal_status(&mut self, session: &SessionId, goal: &GoalView) {
        if let Err(error) = self.store_mut().set_goal(session, Some(goal)) {
            // A stale Running record is interpreted as paused. Never continue
            // on a failed write and never discard the attempt's normal log.
            eprintln!("Could not save goal status for {session:?}: {error}");
        }
    }

    pub(super) fn settle_goal(
        &mut self,
        session: &SessionId,
        mut goal: GoalView,
    ) -> Option<GoalView> {
        let (status, detail) = if self.turns.contains_key(session)
            || !self.live_descendants_innermost_first(session).is_empty()
        {
            (
                GoalStatus::Blocked,
                "A background task is still active.".into(),
            )
        } else {
            match self.store().log(session) {
                Ok(log) => assess(&goal, log.events()),
                Err(_) => (
                    GoalStatus::Blocked,
                    "Could not load the attempt evidence.".into(),
                ),
            }
        };
        goal.detail = detail;
        if status == GoalStatus::Running && goal.attempt < goal.max_attempts {
            return Some(goal);
        }
        goal.status = if status == GoalStatus::Running {
            GoalStatus::Exhausted
        } else {
            status
        };
        self.save_goal_status(session, &goal);
        None
    }
}

fn assess(goal: &GoalView, events: &[Event]) -> (GoalStatus, String) {
    use GoalStatus::*;
    let turn = goal.turn;
    let Some(begin) = events.iter().rposition(|e| {
        matches!(e.body,
        EventBody::Journal(JournalEvent::TurnStarted { turn: t, .. }) if t == turn)
    }) else {
        return (Blocked, "No attempt was recorded.".into());
    };
    let mut answer = None;
    let mut reason = None;
    let mut snapshot = None;
    for event in &events[begin..] {
        match &event.body {
            EventBody::Journal(JournalEvent::TurnEnded {
                turn: t,
                reason: end,
                ..
            }) if *t == turn => reason = Some(*end),
            EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
                turn: t,
                verification,
                ..
            }) if *t == turn => snapshot = Some(verification.as_deref()),
            EventBody::Surface(SurfaceEvent::AssistantMessage(m)) if m.step.turn == turn => {
                answer = Some(m)
            }
            EventBody::Journal(JournalEvent::ApprovalDecided {
                decision:
                    ApprovalDecision::Deny | ApprovalDecision::Cancelled | ApprovalDecision::TimedOut,
                ..
            })
            | EventBody::Surface(SurfaceEvent::ToolResult(hephaestus_events::ToolResult {
                outcome:
                    ToolOutcome::Synthetic {
                        reason: SyntheticReason::Denied | SyntheticReason::ApprovalTimeout,
                        ..
                    },
                ..
            })) => return (Blocked, "A tool was denied or an approval expired.".into()),
            _ => {}
        }
    }
    if matches!(
        reason,
        Some(TurnEndReason::Aborted | TurnEndReason::Interrupted)
    ) {
        return (Paused, "The attempt was interrupted.".into());
    }
    let (Some(TurnEndReason::Completed), Some(verification), Some(message)) =
        (reason, snapshot, answer)
    else {
        return (
            Blocked,
            "The turn did not finish normally. Check its transcript.".into(),
        );
    };
    if !message.calls.is_empty() || message.stop_reason != StopReason::EndTurn {
        return (Blocked, "The agent could not finish its reply.".into());
    }
    // Only the final public text of this attempt can signal a decision. Never
    // search tool output, reasoning, prior answers or quoted text for a marker.
    let last = message
        .content
        .iter()
        .rev()
        .find_map(|block| match block {
            ContentBlock::Text { text } => text.trim().lines().next_back(),
            _ => None,
        })
        .unwrap_or_default()
        .trim()
        .trim_end_matches('.');
    if last.eq_ignore_ascii_case("Goal blocked") {
        return (
            Blocked,
            "The agent needs your input. See the last reply.".into(),
        );
    }
    if !goal.checks.is_empty() {
        let Some(report) =
            verification.filter(|report| report.checks.iter().map(|c| &c.command).eq(&goal.checks))
        else {
            return (Blocked, "Missing evidence for the selected checks.".into());
        };
        let mut missed = vec![];
        for (index, check) in report.checks.iter().enumerate() {
            let problem = match check.verdict {
                CheckVerdict::Passed => continue,
                CheckVerdict::Failed => "failed",
                CheckVerdict::Stale => "ran before the final edit",
                CheckVerdict::Unavailable {
                    reason: CheckUnavailable::NotRun,
                } => "did not run",
                CheckVerdict::Unavailable { .. } => {
                    return (
                        Blocked,
                        format!(
                            "Check {} could not be verified. Inspect the check results.",
                            index + 1
                        ),
                    );
                }
            };
            missed.push(format!("Check {} {problem}.", index + 1));
        }
        if !missed.is_empty() {
            return (Running, missed.join(" "));
        }
    }
    if !last.eq_ignore_ascii_case("Goal complete") {
        return (
            Running,
            "The agent has not reported the entire objective complete.".into(),
        );
    }
    (
        Complete,
        if goal.checks.is_empty() {
            "No checks selected. Review the agent’s result.".into()
        } else if goal.checks.len() == 1 {
            "The selected check passed on the final files.".into()
        } else {
            format!(
                "All {} selected checks passed on the final files.",
                goal.checks.len()
            )
        },
    )
}
