//! `Subscriptions`: which sessions each connection watches, and from where
//! (docs/design/protocol-amendments-gui.md §1.2, docs/plans/protocol-amendments-gui-plan.md
//! Task 2 — originally docs/design/server-crate.md §6.2, docs/plans/server-crate-plan.md
//! Task 6).
//!
//! Deliberately not `SessionStore`-aware: it only tracks intent. `dispatch.rs` is the layer
//! that turns `watched(session) == true` into pushed `stream/event` notifications on append.

use std::collections::BTreeMap;

use hephaestus_events::{Seq, SessionId};

/// Identifies one client connection for the process's lifetime.
///
/// NEVER on the wire, and deliberately not in `protocol`: no method addresses a connection,
/// no notification names one, and a client has no id for itself. Minting will be the
/// listener's, starting at Task 4: `transport::spawn_connection` mints one per accepted
/// connection and hands it to dispatch on the `Inbound::Connected` frame
/// (protocol-amendments-gui.md §1.3). **Not yet, though** — as of this task (Task 2),
/// `crates/server/src/transport.rs` does not construct a `ConnectionId` at all, and the only
/// value actually in use anywhere is the `LOCAL` constant below.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ConnectionId(pub u64);

impl ConnectionId {
    /// The single connection a bare `Server` serves — what `Server::handle` uses so every
    /// existing pure-`handle` test keeps its exact meaning (protocol-amendments-gui.md §1.3).
    pub const LOCAL: ConnectionId = ConnectionId(0);
    /// The first id Task 4's minter may hand to a real remote connection — reserved so a
    /// minter that starts counting at 0 can never hand out a value equal to `LOCAL`'s.
    /// Task 3 pre-seeds `Connections` with a `LOCAL` entry and Task 4 introduces the minter;
    /// without this reservation, a minter that began at `ConnectionId(0)` would alias
    /// `LOCAL`, and `drop_connection` on that aliased "remote" id would evict the bare
    /// server's own subscription instead of a real client's. `local_is_reserved_below_first_remote`
    /// pins the ordering this constant exists to guarantee; the minter itself is Task 4's to
    /// build, not this one's.
    pub const FIRST_REMOTE: ConnectionId = ConnectionId(1);
    /// The low end of the per-session range scan `Subscriptions::subscribers` runs.
    const MIN: ConnectionId = ConnectionId(u64::MIN);
}

/// A borrowed start-only bound for `Subscriptions::subscribers`'s range scan: `Included(&K)`,
/// unbounded above. Exists so that function needs only ONE owned `(SessionId, ConnectionId)`
/// — `BTreeMap::range` takes any `RangeBounds<K>` by value but only reads it to position its
/// cursor, so lending it a reference (rather than a second owned tuple) costs nothing and the
/// caller keeps its own copy to reuse afterward.
struct FromSession<'a>(&'a (SessionId, ConnectionId));

impl std::ops::RangeBounds<(SessionId, ConnectionId)> for FromSession<'_> {
    fn start_bound(&self) -> std::ops::Bound<&(SessionId, ConnectionId)> {
        std::ops::Bound::Included(self.0)
    }

    fn end_bound(&self) -> std::ops::Bound<&(SessionId, ConnectionId)> {
        std::ops::Bound::Unbounded
    }
}

/// Which sessions each connection watches, and from where.
pub struct Subscriptions {
    /// `(session, connection) -> the Seq replay began from`.
    ///
    /// ONE `BTreeMap` keyed by the pair — never a `HashMap` (CLAUDE.md determinism: this
    /// order reaches the wire, because it is the order a broadcast's frames are emitted in),
    /// and never a map of maps (§1.2's table). The hot read is "every connection watching
    /// this session", which is a range scan starting at `(session, MIN)` and running while
    /// the key's session component keeps matching, and yields connections in `ConnectionId`
    /// order, so a fan-out is reproducible frame for frame in a test.
    watching: BTreeMap<(SessionId, ConnectionId), Seq>,
}

impl Subscriptions {
    /// Starts with no subscriptions.
    pub fn new() -> Self {
        Subscriptions {
            watching: BTreeMap::new(),
        }
    }

    /// Starts (or replaces) `connection`'s subscription to `session`, recording the `Seq`
    /// replay began from. A duplicate `(session, connection)` pair is unrepresentable — this
    /// is `insert` on the composite key, so a resubscribe overwrites the prior row in place
    /// rather than adding a second one (`resubscribe_replaces_the_recorded_seq`).
    pub fn subscribe(&mut self, connection: ConnectionId, session: SessionId, from: Seq) {
        self.watching.insert((session, connection), from);
    }

    /// Stops one connection watching one session. Returns whether it was watching.
    pub fn unsubscribe(&mut self, connection: ConnectionId, session: &SessionId) -> bool {
        self.watching
            .remove(&(session.clone(), connection))
            .is_some()
    }

    /// Whether this connection watches this session.
    pub fn watches(&self, connection: ConnectionId, session: &SessionId) -> bool {
        self.watching.contains_key(&(session.clone(), connection))
    }

    /// The `Seq` `connection`'s subscription to `session` began replay from, or `None` if it
    /// is not currently subscribed. Exists so a resubscribe's recorded `Seq` is observable —
    /// without it, `resubscribe_replaces_the_recorded_seq` can only see row COUNT, which a
    /// `BTreeMap` keeps at one regardless of whether a resubscribe actually overwrote the
    /// prior value or (wrongly) left it in place.
    pub fn from_seq(&self, connection: ConnectionId, session: &SessionId) -> Option<Seq> {
        self.watching.get(&(session.clone(), connection)).copied()
    }

    /// THE fan-out read: every connection watching `session`, ascending. Reached once per
    /// appended event on a streaming turn (via `watched`, below), so its allocation cost is
    /// not incidental.
    ///
    /// One `session.clone()` seeds the lower bound `(session, ConnectionId::MIN)`; a second
    /// clone for an inclusive upper bound `(session, ConnectionId::MAX)` would double the
    /// cost of every call for no reason a tuple key requires. `BTreeMap::range` only needs a
    /// bound's VALUE to position its cursor — it does not hold onto the `RangeBounds`
    /// argument for the life of the scan — so `FromSession` (below) lends it a *reference* to the
    /// one owned `lower` this function already built, and `lower` itself survives to be
    /// moved into `take_while`, which stops the scan at the first key whose session
    /// component no longer matches. Still bounded on both ends by the fixed `session`
    /// component of the key, so it can never spill into a neighboring session's rows
    /// (`subscribers_of_an_unwatched_session_is_empty`), and it still yields
    /// `ConnectionId(0)` and `ConnectionId::MAX` when they belong to `session`
    /// (`subscribers_of_the_target_session_includes_both_domain_extremes`).
    pub fn subscribers(&self, session: &SessionId) -> impl Iterator<Item = ConnectionId> + '_ {
        let lower = (session.clone(), ConnectionId::MIN);
        self.watching
            .range(FromSession(&lower))
            .take_while(move |(key, _)| key.0 == lower.0)
            .map(|(key, _)| key.1)
    }

    /// Whether ANY connection watches `session` — the cheap guard `StoreSink::flush_appended`
    /// takes before reading an event back out of the log (`dispatch.rs:1254`).
    pub fn watched(&self, session: &SessionId) -> bool {
        self.subscribers(session).next().is_some()
    }

    /// Drops every subscription a departing connection held. Returns how many.
    pub fn drop_connection(&mut self, connection: ConnectionId) -> usize {
        let before = self.watching.len();
        self.watching.retain(|(_, c), _| *c != connection);
        before - self.watching.len()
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
    fn local_is_reserved_below_first_remote() {
        // Pins the ordering `ConnectionId::FIRST_REMOTE`'s doc comment depends on: whatever
        // Task 4's minter does, starting it at `FIRST_REMOTE` (rather than at `LOCAL`, i.e.
        // 0) is only a real guarantee if `FIRST_REMOTE` is strictly above `LOCAL`.
        assert!(ConnectionId::LOCAL < ConnectionId::FIRST_REMOTE);
    }

    #[test]
    fn a_fresh_set_watches_nothing() {
        let subs = Subscriptions::new();
        assert!(!subs.watches(ConnectionId(1), &SessionId::new("s1")));
    }

    #[test]
    fn subscribe_then_watches() {
        let mut subs = Subscriptions::new();
        let session = SessionId::new("s1");
        let connection = ConnectionId(1);

        subs.subscribe(connection, session.clone(), Seq(0));

        assert!(subs.watches(connection, &session));
        assert!(!subs.watches(connection, &SessionId::new("other")));
    }

    #[test]
    fn unsubscribe_reports_prior_membership() {
        let mut subs = Subscriptions::new();
        let session = SessionId::new("s1");
        let connection = ConnectionId(1);

        // Never subscribed: reports `false`, changes nothing.
        assert!(!subs.unsubscribe(connection, &session));

        subs.subscribe(connection, session.clone(), Seq(0));
        assert!(subs.unsubscribe(connection, &session));
        assert!(!subs.watches(connection, &session));

        // Unsubscribing twice in a row reports `false` the second time.
        assert!(!subs.unsubscribe(connection, &session));
    }

    #[test]
    fn resubscribe_replaces_the_recorded_seq() {
        // A duplicate `(session, connection)` pair is unrepresentable: the composite key
        // means a second `subscribe` of the same pair overwrites the first row rather than
        // adding a second one. This is the structural property spec §1.2 keeps by choosing
        // `BTreeMap<(SessionId, ConnectionId), Seq>` over `Vec<(ConnectionId, SessionId,
        // Seq)>`, which would make the duplicate representable.
        let mut subs = Subscriptions::new();
        let session = SessionId::new("s1");
        let connection = ConnectionId(1);

        subs.subscribe(connection, session.clone(), Seq(0));
        subs.subscribe(connection, session.clone(), Seq(5));

        assert!(subs.watches(connection, &session));
        assert_eq!(
            subs.subscribers(&session).collect::<Vec<_>>(),
            vec![connection],
            "resubscribing the same (session, connection) pair must not add a second row"
        );
        // Row COUNT alone does not prove REPLACEMENT — an `entry().or_insert()` mutation
        // leaves exactly one row too, just with the stale `Seq`. This is the assertion that
        // pins the test's own name: the recorded `Seq` must actually have moved to 5.
        assert_eq!(
            subs.from_seq(connection, &session),
            Some(Seq(5)),
            "a resubscribe must replace the recorded Seq, not merely leave one row present"
        );
    }

    #[test]
    fn subscribers_yields_every_connection_in_ascending_id_order() {
        // This is Constraint 16's fan-out determinism, and it is why the map is keyed by the
        // pair: subscribed out of order (7, then 2, then 5-on-a-different-session), the read
        // must still come back sorted by `ConnectionId`, not by subscribe order.
        let mut subs = Subscriptions::new();
        let s1 = SessionId::new("s1");
        let s2 = SessionId::new("s2");

        subs.subscribe(ConnectionId(7), s1.clone(), Seq(0));
        subs.subscribe(ConnectionId(2), s1.clone(), Seq(0));
        subs.subscribe(ConnectionId(5), s2.clone(), Seq(0));

        assert_eq!(
            subs.subscribers(&s1).collect::<Vec<_>>(),
            vec![ConnectionId(2), ConnectionId(7)],
        );
    }

    #[test]
    fn watched_is_true_while_any_connection_watches_and_false_after_the_last_leaves() {
        let mut subs = Subscriptions::new();
        let session = SessionId::new("s1");
        let a = ConnectionId(1);
        let b = ConnectionId(2);

        assert!(!subs.watched(&session));

        subs.subscribe(a, session.clone(), Seq(0));
        assert!(subs.watched(&session));

        subs.subscribe(b, session.clone(), Seq(0));
        assert!(subs.watched(&session));

        assert!(subs.unsubscribe(a, &session));
        assert!(subs.watched(&session), "b is still watching");

        assert!(subs.unsubscribe(b, &session));
        assert!(!subs.watched(&session), "no connection is left watching");
    }

    #[test]
    fn drop_connection_removes_only_that_connections_rows_and_reports_the_count() {
        let mut subs = Subscriptions::new();
        let s1 = SessionId::new("s1");
        let s2 = SessionId::new("s2");
        let departing = ConnectionId(1);
        let staying = ConnectionId(2);

        subs.subscribe(departing, s1.clone(), Seq(0));
        subs.subscribe(departing, s2.clone(), Seq(0));
        subs.subscribe(staying, s1.clone(), Seq(0));

        assert_eq!(subs.drop_connection(departing), 2);

        assert!(!subs.watches(departing, &s1));
        assert!(!subs.watches(departing, &s2));
        assert!(subs.watches(staying, &s1));

        // Dropping a connection holding nothing removes nothing further.
        assert_eq!(subs.drop_connection(departing), 0);
    }

    #[test]
    fn subscribers_of_the_target_session_includes_both_domain_extremes() {
        // `subscribers_of_an_unwatched_session_is_empty` (below) puts the extremes in
        // NEIGHBOURING sessions and reads them back with `watches()` — a plain
        // `contains_key` on the exact composite key, which cannot observe an inclusive-range
        // endpoint bug because it never runs a range scan at all. This test puts
        // `ConnectionId(0)` and `ConnectionId::MAX` in the TARGET session instead and reads
        // them back through `subscribers()` itself: an exclusive upper bound (silently
        // dropping `ConnectionId::MAX` from every fan-out) or an exclusive lower bound
        // (dropping `ConnectionId(0)`) fails here, where the earlier test could not catch it.
        let mut subs = Subscriptions::new();
        let session = SessionId::new("s1");
        let lowest = ConnectionId(0);
        let middle = ConnectionId(42);
        let highest = ConnectionId(u64::MAX);

        // Subscribed out of order, so a correct result also re-confirms ascending sort.
        subs.subscribe(highest, session.clone(), Seq(0));
        subs.subscribe(lowest, session.clone(), Seq(0));
        subs.subscribe(middle, session.clone(), Seq(0));

        assert_eq!(
            subs.subscribers(&session).collect::<Vec<_>>(),
            vec![lowest, middle, highest],
        );
    }

    #[test]
    fn subscribers_of_an_unwatched_session_is_empty() {
        // The one way a composite key goes wrong: a range scan that spills into a
        // neighboring session's rows. Adversarial by construction — `before`'s subscriber
        // sits at the very top of `ConnectionId`'s domain and `after`'s at the very bottom,
        // so both rows are the literal neighbors, in key order, of where `target`'s own
        // (empty) range would fall.
        let mut subs = Subscriptions::new();
        let before = SessionId::new("s1");
        let target = SessionId::new("s2");
        let after = SessionId::new("s3");

        subs.subscribe(ConnectionId(u64::MAX), before.clone(), Seq(0));
        subs.subscribe(ConnectionId(u64::MIN), after.clone(), Seq(0));

        assert_eq!(subs.subscribers(&target).collect::<Vec<_>>(), Vec::new());
        assert!(!subs.watched(&target));

        // The neighbors themselves are untouched by reading `target`.
        assert!(subs.watches(ConnectionId(u64::MAX), &before));
        assert!(subs.watches(ConnectionId(u64::MIN), &after));
    }
}
