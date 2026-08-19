//! design.md 2.4's two channels — `steer` and `follow_up` — with paired synthetic results
//! (core spec §11).
//!
//! `steer` drains at the next tool-batch boundary into the next step's prelude, as an ordinary
//! `UserMessage { origin: Steer }` (events §9.2's worked example). `follow_up` drains only when
//! the agent would otherwise stop, reopening the turn. Both channels share one `DrainMode`
//! (`All` or `OneAtATime`, spec §11), set once at construction.
//!
//! [`SteeringQueues::enqueue`] appends `SteeringEnqueued` durably — the FULL content lives in
//! that journal event, so a crash between enqueue and drain loses no operator input (test 1).
//! The queue additionally keeps the pending items' content in memory so drain does not need a
//! way to read the log back (`EventSink` exposes no such read); that in-memory copy is a cache
//! on top of the durable event, never the sole record of it.
//!
//! [`skip_unstarted`] is the rule that makes a mid-batch steer safe (openclaw's rule, events
//! §9.2): every call in the current batch that has not yet started gets
//! `ToolCallSkipped { SteeredAway }` plus a paired `ToolResult { Synthetic { SteeredAway } }` at
//! its declared slot, restoring Global Constraint 6 for the batch. Started calls run to
//! completion and are never touched here — appending a synthetic for one would be a
//! `DuplicateResult`. This mirrors [`crate::recovery::void_batch`]'s ordering discipline
//! exactly: skip precedes its paired result, call by call.

use std::collections::VecDeque;

use hephaestus_events::{
    ContentBlock, DrainMode, EventBody, JournalEvent, Seq, SteerChannel, SteerItemId, StepId,
    SurfaceEvent, SyntheticReason, ToolCallRef, ToolOutcome, ToolResult, UserMessage, UserOrigin,
};

use crate::sink::{Clock, EventSink, SinkError};

/// The exact synthetic message events §9.2 documents for a steered-away tool call.
pub const STEERED_AWAY_MESSAGE: &str = "Skipped due to a queued user message.";

/// One pending item: its durable id, plus the content the eventual `UserMessage` needs. The
/// content is a cache — the durable copy is the `SteeringEnqueued` event `enqueue` already
/// appended.
struct QueuedItem {
    id: SteerItemId,
    content: Vec<ContentBlock>,
}

/// Both steering channels (design.md 2.4). `server` enqueues from `turn/steer`; `core`'s turn
/// loop (Task 9) drains them at the two points spec §11 names.
pub struct SteeringQueues {
    drain: DrainMode,
    steer: VecDeque<QueuedItem>,
    follow_up: VecDeque<QueuedItem>,
    /// Mints `SteerItemId`s. `events` requires a caller-supplied id (it never generates one
    /// itself, per `ids.rs`'s own rule) — this is that caller, and a plain monotonic counter
    /// keeps minting deterministic (Global Constraint 14).
    next_ordinal: u64,
}

impl SteeringQueues {
    /// Starts both channels empty, draining per `drain` (spec §11: `All` or `OneAtATime`).
    pub fn new(drain: DrainMode) -> Self {
        Self {
            drain,
            steer: VecDeque::new(),
            follow_up: VecDeque::new(),
            next_ordinal: 0,
        }
    }

    /// Appends `SteeringEnqueued` durably — the content is in the log before this returns, so a
    /// crash before the next drain cannot lose it (test 1) — then queues the item in memory for
    /// the matching channel.
    pub fn enqueue(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        channel: SteerChannel,
        content: Vec<ContentBlock>,
    ) -> Result<SteerItemId, SinkError> {
        let id = self.mint_id();
        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::SteeringEnqueued {
                item: id.clone(),
                channel,
                drain: self.drain,
                content: content.clone(),
            }),
        )?;

        let queue = match channel {
            SteerChannel::Steer => &mut self.steer,
            SteerChannel::FollowUp => &mut self.follow_up,
        };
        queue.push_back(QueuedItem {
            id: id.clone(),
            content,
        });

        Ok(id)
    }

    /// Drains the `steer` channel into `step`'s prelude, per `DrainMode`: `OneAtATime` moves the
    /// single oldest item, `All` moves every pending item, both in enqueue (FIFO) order, at
    /// slots `0, 1, …`. Each drained item becomes one `UserMessage { origin: Steer }` at
    /// `(step, Prelude, slot)`, immediately linked by one `SteeringDrained { into }` naming that
    /// message's `Seq` — the pairing events causal rule 9 requires.
    pub fn drain_steer(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        step: StepId,
    ) -> Result<Vec<Seq>, SinkError> {
        drain_queue(
            &mut self.steer,
            self.drain,
            sink,
            clock,
            step,
            UserOrigin::Steer,
        )
    }

    /// Drains the `follow_up` channel into `step`'s prelude — otherwise identical to
    /// [`Self::drain_steer`], including the drain-count rule and the `SteeringDrained` pairing.
    /// The turn loop (Task 9) calls this only at the point the agent would otherwise stop, and
    /// a non-empty result is what reopens the turn with `step` as its next step (spec §11, §4).
    pub fn drain_follow_up(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        step: StepId,
    ) -> Result<Vec<Seq>, SinkError> {
        drain_queue(
            &mut self.follow_up,
            self.drain,
            sink,
            clock,
            step,
            UserOrigin::FollowUp,
        )
    }

    /// Whether `steer` has anything left to drain.
    pub fn has_pending_steer(&self) -> bool {
        !self.steer.is_empty()
    }

    /// Whether `follow_up` has anything left to drain.
    pub fn has_pending_follow_up(&self) -> bool {
        !self.follow_up.is_empty()
    }

    fn mint_id(&mut self) -> SteerItemId {
        let id = SteerItemId::new(format!("steer-{}", self.next_ordinal));
        self.next_ordinal += 1;
        id
    }
}

/// Shared drain logic for both channels: how many items `drain` releases this call, in FIFO
/// order, each becoming a `UserMessage` at the next free slot in `step`'s prelude plus its
/// linking `SteeringDrained`.
fn drain_queue(
    queue: &mut VecDeque<QueuedItem>,
    drain: DrainMode,
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    step: StepId,
    origin: UserOrigin,
) -> Result<Vec<Seq>, SinkError> {
    let count = match drain {
        DrainMode::OneAtATime => queue.len().min(1),
        DrainMode::All => queue.len(),
    };

    let mut seqs = Vec::with_capacity(count * 2);
    for slot in 0..count {
        let item = queue
            .pop_front()
            .expect("count is bounded by queue.len() at the top of this loop");

        let slot = u16::try_from(slot).unwrap_or(u16::MAX);
        let msg_seq = sink.append(
            clock.now(),
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step,
                slot,
                origin,
                content: item.content,
            })),
        )?;
        seqs.push(msg_seq);

        let drained_seq = sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::SteeringDrained {
                item: item.id,
                into: msg_seq,
            }),
        )?;
        seqs.push(drained_seq);
    }

    Ok(seqs)
}

/// When a steer arrives mid-batch, every UNSTARTED call is skipped and gets a paired synthetic
/// result at its declared slot (spec §11, events §9.2's worked example, openclaw's rule).
/// `unstarted` must already be in slot order (as `AssistantMessage.calls` and `StepOutcome.calls`
/// both guarantee); this does not re-sort, so the returned `Seq`s land call by call: this call's
/// skip, then this call's result, then the next call's skip, and so on — the same discipline
/// [`crate::recovery::void_batch`] uses for its own truncated-batch pairing.
///
/// Started calls are never passed here: the caller (the turn loop, Task 9) tracks which calls in
/// the batch have already begun and excludes them, since appending a synthetic for a started call
/// would collide with its eventual real result (`AppendError::DuplicateResult`).
///
/// No v1 live caller BY DESIGN. v1's `run_step` runs a batch in one blocking call, so no steer
/// arrives mid-batch from the turn loop's vantage — between-step draining
/// ([`SteeringQueues::drain_steer`]) is the wired path. Provisioned, with its paired-result
/// contract (events §9.2) tested, for the concurrent-steering redesign; `pub(crate)` because
/// that redesign is also inside `core`.
///
/// Appended via [`EventSink::append_batch`] in ONE call, not one `append` per event, for the
/// same reason [`crate::recovery::void_batch`] does: a mid-loop `SinkError::Invariant` on a
/// per-item append would leave a DURABLE partial pairing that fails `validate()` (a Global
/// Constraint 6 violation persisted by a `core` bug). `append_batch` is all-or-nothing on
/// `Invariant` and applies drafts to its trial clone in slice order, so building this call's
/// skip immediately before this call's result and handing the whole `Vec` over in one call
/// preserves the same skip-before-result ordering the old per-item loop produced.
// No v1 caller reaches this outside its own `#[cfg(test)]` module (by design, per the doc
// above), so a plain (non-test) build sees it as unused — `dead_code` would otherwise fire on
// deliberately-provisioned, already-tested code rather than a real defect.
#[allow(dead_code)]
pub(crate) fn skip_unstarted(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    step: StepId,
    unstarted: &[ToolCallRef],
) -> Result<Vec<Seq>, SinkError> {
    let mut drafts = Vec::with_capacity(unstarted.len() * 2);
    for call in unstarted {
        drafts.push((
            clock.now(),
            EventBody::Journal(JournalEvent::ToolCallSkipped {
                call: call.id.clone(),
                step,
                slot: call.slot,
                reason: SyntheticReason::SteeredAway,
            }),
        ));
        drafts.push((
            clock.now(),
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: call.id.clone(),
                step,
                slot: call.slot,
                outcome: ToolOutcome::Synthetic {
                    reason: SyntheticReason::SteeredAway,
                    message: STEERED_AWAY_MESSAGE.to_string(),
                },
            })),
        ));
    }
    sink.append_batch(&drafts)
}

#[cfg(test)]
mod tests {
    use super::*;

    use hephaestus_events::{
        AppendError, AssistantMessage, Lane, Preamble, SessionId, StopReason, SurfaceKey,
        SystemPrompt, Timestamp, ToolCallId, validate,
    };

    use crate::sink::{FixedClock, MemorySink};

    // ---- fixtures ----

    fn sink_with_preamble() -> MemorySink {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        sink
    }

    fn call_ref(id: &str, slot: u16, name: &str) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot,
            name: name.to_string(),
            args: serde_json::json!({}),
        }
    }

    /// A log with a `Preamble`, an open `step`, and an `AssistantMessage` declaring `calls` —
    /// mirrors `recovery.rs`'s `sink_with_declared_calls`, the same precondition
    /// `skip_unstarted`'s `ToolResult` append needs to avoid `OrphanResult`.
    fn sink_with_declared_calls(step: StepId, calls: &[ToolCallRef]) -> MemorySink {
        let mut sink = sink_with_preamble();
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
                calls: calls.to_vec(),
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![],
            })),
        )
        .unwrap();
        sink
    }

    fn user_messages_at(sink: &MemorySink, step: StepId) -> Vec<UserMessage> {
        sink.log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m)) if m.step == step => {
                    Some(m.clone())
                }
                _ => None,
            })
            .collect()
    }

    // ---- 1: enqueue_is_durable ----

    #[test]
    fn enqueue_is_durable() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let mut queues = SteeringQueues::new(DrainMode::OneAtATime);

        let content = vec![ContentBlock::text("check the fixtures first")];
        let id = queues
            .enqueue(&mut sink, &clock, SteerChannel::Steer, content.clone())
            .unwrap();

        let logged = sink
            .log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::SteeringEnqueued {
                    item,
                    channel,
                    drain,
                    content: logged_content,
                }) if *item == id => Some((*channel, *drain, logged_content.clone())),
                _ => None,
            })
            .expect("SteeringEnqueued was not appended");

        assert_eq!(logged.0, SteerChannel::Steer);
        assert_eq!(logged.1, DrainMode::OneAtATime);
        assert_eq!(
            logged.2, content,
            "the FULL content must be in the event, not just held in memory"
        );
    }

    // ---- 2: steer_drains_into_the_next_prelude ----

    #[test]
    fn steer_drains_into_the_next_prelude() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let mut queues = SteeringQueues::new(DrainMode::OneAtATime);
        queues
            .enqueue(
                &mut sink,
                &clock,
                SteerChannel::Steer,
                vec![ContentBlock::text("check the fixtures first")],
            )
            .unwrap();

        let next_step = StepId::new(0, 1);
        queues.drain_steer(&mut sink, &clock, next_step).unwrap();

        let messages = user_messages_at(&sink, next_step);
        assert_eq!(messages.len(), 1);
        let msg = &messages[0];
        assert_eq!(msg.origin, UserOrigin::Steer);
        assert_eq!(msg.slot, 0);
        assert_eq!(
            SurfaceEvent::UserMessage(msg.clone()).op().key(),
            SurfaceKey::node(next_step, Lane::Prelude, 0),
            "must land at (turn, k+1)/Prelude/0"
        );
    }

    // ---- 2b: steer_drain_is_validate_clean ----

    #[test]
    fn steer_drain_is_validate_clean() {
        // The skip paths (`skip_unstarted`'s own tests) already assert `validate()` after
        // appending; the drain paths did not. Hardening against a future regression, especially
        // now that both drain and skip go through `append_batch`/`append` on the same sink.
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let mut queues = SteeringQueues::new(DrainMode::All);
        queues
            .enqueue(
                &mut sink,
                &clock,
                SteerChannel::Steer,
                vec![ContentBlock::text("check the fixtures first")],
            )
            .unwrap();
        queues
            .enqueue(
                &mut sink,
                &clock,
                SteerChannel::Steer,
                vec![ContentBlock::text("and the second one too")],
            )
            .unwrap();

        let next_step = StepId::new(0, 1);
        sink.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::StepStarted { step: next_step }),
        )
        .unwrap();
        let seqs = queues.drain_steer(&mut sink, &clock, next_step).unwrap();
        assert_eq!(
            seqs.len(),
            4,
            "two drained items x (UserMessage + SteeringDrained)"
        );

        assert_eq!(validate(sink.log()), Ok(()));
    }

    // ---- 3: drained_items_are_linked ----

    #[test]
    fn drained_items_are_linked() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let mut queues = SteeringQueues::new(DrainMode::OneAtATime);
        let item_id = queues
            .enqueue(
                &mut sink,
                &clock,
                SteerChannel::Steer,
                vec![ContentBlock::text("x")],
            )
            .unwrap();

        let next_step = StepId::new(0, 1);
        let seqs = queues.drain_steer(&mut sink, &clock, next_step).unwrap();
        assert_eq!(
            seqs.len(),
            2,
            "one UserMessage seq + one SteeringDrained seq"
        );
        let msg_seq = seqs[0];

        let into = sink
            .log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::SteeringDrained { item, into })
                    if *item == item_id =>
                {
                    Some(*into)
                }
                _ => None,
            })
            .expect("SteeringDrained was not appended");
        assert_eq!(into, msg_seq);
    }

    // ---- 4: one_at_a_time_drains_one ----

    #[test]
    fn one_at_a_time_drains_one() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let mut queues = SteeringQueues::new(DrainMode::OneAtATime);
        queues
            .enqueue(
                &mut sink,
                &clock,
                SteerChannel::Steer,
                vec![ContentBlock::text("first")],
            )
            .unwrap();
        queues
            .enqueue(
                &mut sink,
                &clock,
                SteerChannel::Steer,
                vec![ContentBlock::text("second")],
            )
            .unwrap();

        let step1 = StepId::new(0, 1);
        queues.drain_steer(&mut sink, &clock, step1).unwrap();

        assert!(
            queues.has_pending_steer(),
            "the second item must survive for the next boundary"
        );
        let at_step1 = user_messages_at(&sink, step1);
        assert_eq!(at_step1.len(), 1);
        assert_eq!(at_step1[0].content, vec![ContentBlock::text("first")]);

        let step2 = StepId::new(0, 2);
        queues.drain_steer(&mut sink, &clock, step2).unwrap();
        assert!(!queues.has_pending_steer());
        let at_step2 = user_messages_at(&sink, step2);
        assert_eq!(at_step2.len(), 1);
        assert_eq!(at_step2[0].content, vec![ContentBlock::text("second")]);
    }

    // ---- 5: all_drains_everything ----

    #[test]
    fn all_drains_everything() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let mut queues = SteeringQueues::new(DrainMode::All);
        queues
            .enqueue(
                &mut sink,
                &clock,
                SteerChannel::Steer,
                vec![ContentBlock::text("first")],
            )
            .unwrap();
        queues
            .enqueue(
                &mut sink,
                &clock,
                SteerChannel::Steer,
                vec![ContentBlock::text("second")],
            )
            .unwrap();

        let step1 = StepId::new(0, 1);
        queues.drain_steer(&mut sink, &clock, step1).unwrap();
        assert!(!queues.has_pending_steer());

        let mut messages = user_messages_at(&sink, step1);
        messages.sort_by_key(|m| m.slot);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].slot, 0);
        assert_eq!(messages[0].content, vec![ContentBlock::text("first")]);
        assert_eq!(messages[1].slot, 1);
        assert_eq!(messages[1].content, vec![ContentBlock::text("second")]);
    }

    // ---- 6: follow_up_does_not_drain_at_a_batch_boundary ----

    #[test]
    fn follow_up_does_not_drain_at_a_batch_boundary() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let mut queues = SteeringQueues::new(DrainMode::OneAtATime);
        queues
            .enqueue(
                &mut sink,
                &clock,
                SteerChannel::FollowUp,
                vec![ContentBlock::text("keep going")],
            )
            .unwrap();

        let step1 = StepId::new(0, 1);
        let seqs = queues.drain_steer(&mut sink, &clock, step1).unwrap();
        assert!(
            seqs.is_empty(),
            "a tool-batch boundary must not touch the follow-up queue"
        );
        assert!(queues.has_pending_follow_up());
        assert!(user_messages_at(&sink, step1).is_empty());

        let drained = queues.drain_follow_up(&mut sink, &clock, step1).unwrap();
        assert!(!drained.is_empty());
        assert!(!queues.has_pending_follow_up());
        let messages = user_messages_at(&sink, step1);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].origin, UserOrigin::FollowUp);
    }

    // ---- 7, 8, 9: skip_unstarted ----

    #[test]
    fn unstarted_calls_are_skipped_and_paired() {
        let step = StepId::new(0, 0);
        let started = call_ref("t0", 0, "read");
        let unstarted = vec![call_ref("t1", 1, "bash"), call_ref("t2", 2, "write")];
        let all_calls: Vec<ToolCallRef> = std::iter::once(started.clone())
            .chain(unstarted.clone())
            .collect();
        let mut sink = sink_with_declared_calls(step, &all_calls);
        let clock = FixedClock::new(0);

        // call 0 started and finished for real before the steer arrived.
        sink.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: started.id.clone(),
                step,
                slot: started.slot,
                name: started.name.clone(),
                args: started.args.clone(),
            }),
        )
        .unwrap();
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: started.id.clone(),
                step,
                slot: started.slot,
                outcome: ToolOutcome::Ok {
                    content: vec![ContentBlock::text("read output")],
                },
            })),
        )
        .unwrap();

        let seqs = skip_unstarted(&mut sink, &clock, step, &unstarted).unwrap();
        assert_eq!(seqs.len(), 4, "2 unstarted calls x (skip + result)");

        let skipped: Vec<(ToolCallId, u16)> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::ToolCallSkipped {
                    call, slot, reason, ..
                }) => {
                    assert_eq!(*reason, SyntheticReason::SteeredAway);
                    Some((call.clone(), *slot))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            skipped,
            vec![(ToolCallId::new("t1"), 1), (ToolCallId::new("t2"), 2)]
        );

        assert_eq!(validate(sink.log()), Ok(()));
    }

    #[test]
    fn skipped_message_is_the_documented_one() {
        let step = StepId::new(0, 0);
        let unstarted = vec![call_ref("t0", 0, "bash")];
        let mut sink = sink_with_declared_calls(step, &unstarted);
        let clock = FixedClock::new(0);

        skip_unstarted(&mut sink, &clock, step, &unstarted).unwrap();

        let messages: Vec<String> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => match &r.outcome {
                    ToolOutcome::Synthetic { reason, message }
                        if *reason == SyntheticReason::SteeredAway =>
                    {
                        Some(message.clone())
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            messages,
            vec!["Skipped due to a queued user message.".to_string()]
        );
        assert_eq!(messages[0], STEERED_AWAY_MESSAGE);
    }

    #[test]
    fn started_calls_are_not_skipped() {
        let step = StepId::new(0, 0);
        let started = call_ref("t0", 0, "read");
        let unstarted = vec![call_ref("t1", 1, "bash")];
        let all_calls: Vec<ToolCallRef> = std::iter::once(started.clone())
            .chain(unstarted.clone())
            .collect();
        let mut sink = sink_with_declared_calls(step, &all_calls);
        let clock = FixedClock::new(0);

        sink.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: started.id.clone(),
                step,
                slot: started.slot,
                name: started.name.clone(),
                args: started.args.clone(),
            }),
        )
        .unwrap();
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: started.id.clone(),
                step,
                slot: started.slot,
                outcome: ToolOutcome::Ok {
                    content: vec![ContentBlock::text("read output")],
                },
            })),
        )
        .unwrap();

        skip_unstarted(&mut sink, &clock, step, &unstarted).unwrap();

        // No ToolCallSkipped for the started call, and exactly one ToolResult for it — the
        // real one. A second (synthetic) result for `t0` would be a DuplicateResult anyway;
        // this asserts the absence directly rather than relying on that append failing.
        let skipped_ids: Vec<ToolCallId> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::ToolCallSkipped { call, .. }) => {
                    Some(call.clone())
                }
                _ => None,
            })
            .collect();
        assert!(!skipped_ids.contains(&started.id));

        let results_for_started: Vec<&ToolResult> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) if r.call == started.id => Some(r),
                _ => None,
            })
            .collect();
        assert_eq!(results_for_started.len(), 1);
        assert!(matches!(
            results_for_started[0].outcome,
            ToolOutcome::Ok { .. }
        ));

        assert_eq!(validate(sink.log()), Ok(()));
    }

    // ---- 10: skip_unstarted_failure_is_atomic ----

    #[test]
    fn skip_unstarted_failure_is_atomic() {
        // `t1` is already answered for real before `skip_unstarted` runs — a hostile
        // precondition (this never happens on the real steer path, where `unstarted` excludes
        // started calls) engineered only to make the SECOND call's draft fail, so drafts before
        // it in the batch (`t0`'s skip AND result) have already succeeded against the trial
        // clone by the time the failure lands. If `skip_unstarted` still appended per-item,
        // `t0`'s skip+result would already be durable at that point; via `append_batch` they
        // must not be.
        let step = StepId::new(0, 0);
        let unstarted = vec![call_ref("t0", 0, "read"), call_ref("t1", 1, "bash")];
        let mut sink = sink_with_declared_calls(step, &unstarted);
        let clock = FixedClock::new(0);

        sink.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: ToolCallId::new("t1"),
                step,
                slot: 1,
                name: "bash".to_string(),
                args: serde_json::json!({}),
            }),
        )
        .unwrap();
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new("t1"),
                step,
                slot: 1,
                outcome: ToolOutcome::Ok {
                    content: vec![ContentBlock::text("already answered")],
                },
            })),
        )
        .unwrap();

        let before_len = sink.log().len();
        let before_next_seq = sink.log().next_seq();

        let err = skip_unstarted(&mut sink, &clock, step, &unstarted).unwrap_err();
        assert!(
            matches!(
                err,
                SinkError::Invariant(AppendError::DuplicateResult { .. })
            ),
            "expected t1's already-real result to collide: {err:?}"
        );

        // Nothing from the batch leaked, including `t0`'s skip+result, which — inside
        // `append_batch`'s trial clone — succeeded before `t1`'s draft failed.
        assert_eq!(sink.log().len(), before_len);
        assert_eq!(sink.log().next_seq(), before_next_seq);
        let skipped_t0 = sink.log().events().iter().any(|e| {
            matches!(
                &e.body,
                EventBody::Journal(JournalEvent::ToolCallSkipped { call, .. })
                    if *call == ToolCallId::new("t0")
            )
        });
        assert!(
            !skipped_t0,
            "t0's ToolCallSkipped must not be durable when a LATER draft in the same batch fails"
        );
    }
}
