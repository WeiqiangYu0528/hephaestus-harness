//! The turn-boundary control seam (docs/design/server-crate.md §6.4.5c;
//! docs/plans/server-split-plan.md Task 6): how mid-turn `turn/steer` / `turn/interrupt`
//! input reaches the loop without `core` knowing anything about transports.
//!
//! This module is exactly the minimal change spec §6.4.5c names — `ControlEvent`,
//! [`TurnControls`], [`NoControls`] — plus `Agent::set_controls` and one poll at the top of
//! `run_turn`'s step loop (both in `turn.rs`). Nothing else in `core` changes: steers flow
//! into the [`crate::steering::SteeringQueues`] the loop already drains, and an interrupt
//! ends the turn through the ordinary `TurnEnded` append. **A live interrupt ends a turn as
//! `TurnEndReason::Aborted`, never `Interrupted`** — that variant is crash-recovery-only
//! (events `journal.rs`; server spec §4.2): its presence in a log is unambiguous evidence of
//! process death, and this seam emitting it live would destroy that signal (server-split-plan
//! Global Constraint 9).

use hephaestus_events::{ContentBlock, SteerChannel, SteerItemId};

/// One control input delivered at a turn's step boundary (spec §6.4.5c).
#[derive(Clone, PartialEq, Debug)]
pub enum ControlEvent {
    /// Operator input to enqueue onto a steering channel. The loop enqueues it through
    /// [`crate::steering::SteeringQueues::enqueue`] (durable `SteeringEnqueued` first), then
    /// reports the minted id back via [`TurnControls::steer_enqueued`].
    Steer {
        /// Which steering channel the content arrives on.
        channel: SteerChannel,
        /// The steering content, exactly as the client sent it.
        content: Vec<ContentBlock>,
    },
    /// A live interrupt: the turn ends at this boundary with `TurnEndReason::Aborted`.
    Interrupt,
    /// The client is gone (reader EOF or writer death, server spec §6.4.3): treated exactly
    /// like [`ControlEvent::Interrupt`] — the turn closes durably at this boundary rather
    /// than running on for nobody.
    Disconnected,
}

/// The seam a transport implements to feed control input into a running turn
/// (spec §6.4.5c). `core` consults it at exactly one place: the top of `run_turn`'s step
/// loop, before `StepStarted`.
///
/// **The honored-at-this-boundary contract:** `poll` is non-blocking and returns pending
/// events in FIFO (pipe) order; an `Interrupt` or `Disconnected` it returns **will** end the
/// turn at this boundary, after the previous step's tool results have all landed — which is
/// what licenses the implementation to acknowledge an interrupt at consumption time, before
/// the turn's `TurnEnded` is appended. `steer_enqueued` is called back once per delivered
/// `Steer`, in poll order, immediately after that steer's durable `SteeringEnqueued` append
/// committed — the implementation correlates it FIFO with the steers it delivered.
pub trait TurnControls {
    /// Drains every control event that has arrived since the last poll, in arrival order.
    /// Non-blocking: an empty `Vec` means "nothing pending", never "wait".
    fn poll(&mut self) -> Vec<ControlEvent>;

    /// Reports the durably minted id for the oldest delivered [`ControlEvent::Steer`] not yet
    /// reported — called once per delivered steer, in poll order.
    fn steer_enqueued(&mut self, item: &SteerItemId);
}

/// The default seam: no control input, ever (spec §6.4.5c). An `Agent` whose caller never
/// called `set_controls` behaves identically to one wired with this.
pub struct NoControls;

impl TurnControls for NoControls {
    fn poll(&mut self) -> Vec<ControlEvent> {
        Vec::new()
    }

    fn steer_enqueued(&mut self, _item: &SteerItemId) {
        // Unreachable in practice: `poll` never delivers a `Steer`, so the loop never has an
        // enqueue to report. A no-op keeps the type total rather than panicking on a
        // contract the empty poll makes vacuous.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_controls_polls_empty() {
        let mut controls = NoControls;
        assert_eq!(controls.poll(), Vec::new());
        assert_eq!(controls.poll(), Vec::new(), "empty forever, not just once");
    }

    #[test]
    fn no_controls_ignores_steer_enqueued() {
        // Vacuously reachable only if a caller misuses the seam; must be a no-op, not a panic.
        let mut controls = NoControls;
        controls.steer_enqueued(&SteerItemId::new("steer-0"));
    }
}
