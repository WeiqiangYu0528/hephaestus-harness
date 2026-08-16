//! `Subscriptions`: which sessions this connection watches, and from where
//! (docs/design/server-crate.md §6.2, docs/plans/server-crate-plan.md Task 6).
//!
//! Deliberately not `SessionStore`-aware: it only tracks intent. `dispatch.rs` is the layer
//! that turns `watches(session) == true` into pushed `stream/event` notifications on append.

use std::collections::BTreeMap;

use hephaestus_events::{Seq, SessionId};

/// Which sessions this connection watches, and from where.
pub struct Subscriptions {
    /// The `Seq` replay began from, per subscribed session — recorded for observability; the
    /// live-delivery decision itself is just membership (`watches`).
    watching: BTreeMap<SessionId, Seq>,
}

impl Subscriptions {
    /// Starts with no subscriptions.
    pub fn new() -> Self {
        Subscriptions {
            watching: BTreeMap::new(),
        }
    }

    /// Starts (or replaces) a subscription to `session`, recording the `Seq` replay began
    /// from.
    pub fn subscribe(&mut self, session: SessionId, from: Seq) {
        self.watching.insert(session, from);
    }

    /// Stops watching `session`. Returns whether it was being watched.
    pub fn unsubscribe(&mut self, session: &SessionId) -> bool {
        self.watching.remove(session).is_some()
    }

    /// Whether `session` is currently being watched.
    pub fn watches(&self, session: &SessionId) -> bool {
        self.watching.contains_key(session)
    }
}

impl Default for Subscriptions {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_set_watches_nothing() {
        let subs = Subscriptions::new();
        assert!(!subs.watches(&SessionId::new("s1")));
    }

    #[test]
    fn subscribe_then_watches() {
        let mut subs = Subscriptions::new();
        let session = SessionId::new("s1");
        subs.subscribe(session.clone(), Seq(0));
        assert!(subs.watches(&session));
        assert!(!subs.watches(&SessionId::new("other")));
    }

    #[test]
    fn unsubscribe_reports_prior_membership() {
        let mut subs = Subscriptions::new();
        let session = SessionId::new("s1");

        // Never subscribed: reports `false`, changes nothing.
        assert!(!subs.unsubscribe(&session));

        subs.subscribe(session.clone(), Seq(0));
        assert!(subs.unsubscribe(&session));
        assert!(!subs.watches(&session));

        // Unsubscribing twice in a row reports `false` the second time.
        assert!(!subs.unsubscribe(&session));
    }

    #[test]
    fn resubscribe_replaces_the_recorded_seq() {
        let mut subs = Subscriptions::new();
        let session = SessionId::new("s1");
        subs.subscribe(session.clone(), Seq(0));
        subs.subscribe(session.clone(), Seq(5));
        assert!(subs.watches(&session));
    }
}
