# Protocol amendments for the GUI — Design Spec

Four amendments to the client protocol and the event vocabulary, pre-registered by
[docs/design/gui.md](gui.md) §7 as the exact price of a web client. This document specifies
them; gui.md decided them. Where gui.md ruled, this spec implements the ruling and does not
re-open it — the two places I think it is wrong are in [§8 Objections](#8-objections).

Binding parents, in precedence order: [CLAUDE.md](../../CLAUDE.md) (the closed surface, the
determinism rule, no async runtime, constants cite provenance), [docs/design.md](../design.md)
2.7 / 3.1 / 4.4 / 4.5, and [gui.md](gui.md) §5, §7, §8.

This document also carries the **replacement text** for the sections it amends in
`server-crate.md`, `events-crate.md`, and `tui-crate.md`. Those amendments land in the same
commits as the code, per CLAUDE.md.

Status: spec, pre-implementation.

| Amendment | gui.md | Reopens / closes |
|---|---|---|
| **A** — multi-client attach | §5 | reopens server-crate.md §10 Q1 (`one client per process`) |
| **B** — `ContentBlock::Image` | §7.2 | closes events-crate.md §10 Q4 (`Image content blocks`) |
| **C** — `session/delete` | §7.4 | closes tui-crate.md §12 Q5 |
| **D** — `models/list` | §7.1 | closes tui-crate.md §12 Q6 |

---

## 0. What this document decides, and what it does not

**Decides:** the wire shapes, the storage shapes, the capability split each new method lands in,
the version bumps, the exhaustive list of code that stops compiling, and the amendment text for
three existing specs.

**Does not decide:** the `gateway` crate (gui.md §8 stage 1 — listener, auth, registry, static
assets), `turn/diff` (gui.md §7.3 — "a subsystem, not a method"), the `ts-rs` codegen, or the web
client. Amendment A is written so a listener can exist; it does not specify one. Everything here
is testable with two in-process pipe pairs against one `Server`, and **should be**, so the
gateway lands against a protocol that already fans out rather than one that learns to.

**Sibling specs, written against the same gui.md.** [gateway-crate.md](gateway-crate.md) (stage
1) and [web-client.md](web-client.md) (stage 4). Four contact points, all reconciled here:

| Sibling ruling | Where it lands in this document |
|---|---|
| gateway-crate.md §2.3 ships **one connection at a time** and leaves the seam — *"the only thing missing for N connections is a connection id on `Inbound` and a connection axis on `Subscriptions`"* | §1.2 and §1.3 are exactly that; §7 records that landing A **deletes** gateway's `1013` refusal |
| gateway-crate.md §9 **removes `log/export`, `Response::Exported` and `Capability::Export`** from the wire (`PROTOCOL_VERSION` 2 → 3) | reshapes §2.5 (two export producers, one format) and makes §6's version accounting relative rather than absolute |
| web-client.md §11.3 / gateway-crate.md §2.3 item 6 name **`GET /blob/{hash}`** on the gateway origin | §2.4 Ruling B3a — both, and why |
| web-client.md §12.3 argues **`approval/resolved` may be narrower than ruled** | answered in §1.5's rejected-alternatives table; the ruling stands and the objection is credited |

Where those specs rule, this one follows. One thing web-client.md found that is *not* answered
anywhere is recorded as [Q10](#9-open-questions).

**Three facts about the existing code that shape every ruling below**, verified rather than
assumed:

1. `Server::handle` is a pure `(state, frame) -> Vec<frames>` function and `handle_emit` is its
   streaming form (`crates/server/src/dispatch.rs:406-470`). Every amendment here preserves
   both, byte for byte, for a single-connection server.
2. `SessionStore` is the single writer *by type* — not `Clone`, not `Sync`, `&mut self` on every
   mutation (server-crate.md §2.3). Nothing below introduces a second writer, a second
   connection to the database, or a lock that crosses a thread.
3. During a turn, `StoreSink` holds `&mut self.store` and `&self.subs` for the whole of
   `Agent::run_turn` (`dispatch.rs:798-815`). That single borrow is the reason §1.4 exists and
   is the most expensive fact in this document.

---

## 1. Amendment A — multi-client attach

### 1.1 The ruling that is being reopened, and the trigger it named

server-crate.md §10 Q1 reads, in full:

> **Q1 — One client per process, or many? → RULED: one.** … Revisit when the TUI and the REPL
> want to watch one live session at once — that, not headless runs, is the real trigger.

gui.md §3.5 (`discover-or-start, then attach`) and §5.1 make that trigger arrive: a browser tab
and a terminal TUI attach to one daemon over one database, because `SessionStore` is a single
non-`Sync` writer and two processes opening `hephaestus.db` twice is the one thing this design
has no way to express safely.

> **Ruling A0: Q1 is superseded. A `Server` serves N connections from one dispatch thread, one
> store, and one subscription set. No bus, no `Arc<Mutex<_>>`, no async runtime.** The
> concurrency Q1 declined to buy is still not bought: the dispatch thread remains the only
> thread that touches `Server`, and "N connections" means N reader threads, N writer threads,
> and N entries in two `BTreeMap`s — not N things running at once.

That last sentence is the whole design. Fan-out is a wider `for` loop, not a new execution model.

### 1.2 The connection dimension on `Subscriptions`

`crates/server/src/subscriptions.rs:12-16` is one `BTreeMap<SessionId, Seq>` with no connection
axis. It gains one.

```rust
/// Identifies one client connection for the process's lifetime.
///
/// NEVER on the wire, and deliberately not in `protocol`: no method addresses a connection,
/// no notification names one, and a client has no id for itself. Minting will be the
/// listener's, starting at Task 4: `transport::spawn_connection` mints one per accepted
/// connection and hands it to dispatch on the `Inbound::Connected` frame (§1.3, below).
/// **Not yet, though** — as of Task 2 (the task that lands this type), `transport.rs` does
/// not construct a `ConnectionId` at all, and the only value actually in use anywhere is the
/// `LOCAL` constant below.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ConnectionId(pub u64);

impl ConnectionId {
    /// The single connection a bare `Server` serves — what `Server::handle` uses so every
    /// existing pure-`handle` test keeps its exact meaning (§1.3).
    pub const LOCAL: ConnectionId = ConnectionId(0);
    const MIN: ConnectionId = ConnectionId(u64::MIN);
    const MAX: ConnectionId = ConnectionId(u64::MAX);
}

/// Which sessions each connection watches, and from where.
pub struct Subscriptions {
    /// `(session, connection) -> the Seq replay began from`.
    ///
    /// ONE `BTreeMap` keyed by the pair — never a `HashMap` (CLAUDE.md determinism: this
    /// order reaches the wire, because it is the order a broadcast's frames are emitted in),
    /// and never a map of maps (§1.2's table). The hot read is "every connection watching
    /// this session", which is a range scan over `(session, MIN)..=(session, MAX)` and yields
    /// connections in `ConnectionId` order, so a fan-out is reproducible frame for frame in a
    /// test.
    watching: BTreeMap<(SessionId, ConnectionId), Seq>,
}

impl Subscriptions {
    pub fn new() -> Self;
    /// Starts (or replaces) `connection`'s subscription to `session`.
    pub fn subscribe(&mut self, connection: ConnectionId, session: SessionId, from: Seq);
    /// Stops one connection watching one session. Returns whether it was watching.
    pub fn unsubscribe(&mut self, connection: ConnectionId, session: &SessionId) -> bool;
    /// Whether this connection watches this session.
    pub fn watches(&self, connection: ConnectionId, session: &SessionId) -> bool;
    /// THE fan-out read: every connection watching `session`, ascending.
    pub fn subscribers(&self, session: &SessionId) -> impl Iterator<Item = ConnectionId> + '_;
    /// Whether ANY connection watches `session` — the cheap guard `StoreSink::flush_appended`
    /// takes before reading an event back out of the log (`dispatch.rs:1261`).
    pub fn watched(&self, session: &SessionId) -> bool;
    /// Drops every subscription a departing connection held. Returns how many.
    pub fn drop_connection(&mut self, connection: ConnectionId) -> usize;
}
```

| Shape | Verdict |
|---|---|
| `BTreeMap<SessionId, BTreeMap<ConnectionId, Seq>>` | **Rejected.** Two lookups and an inner allocation per session for the hot read, and `drop_connection` still walks every session — so the nesting buys nothing it costs. |
| `BTreeMap<ConnectionId, BTreeMap<SessionId, Seq>>` | **Rejected.** Optimises the wrong direction: `drop_connection` becomes O(1) and fan-out becomes a lookup per connection. Fan-out runs once per appended event; a disconnect runs once per connection lifetime. |
| `Vec<(ConnectionId, SessionId, Seq)>` | **Rejected.** O(n) membership on the append path, and a duplicate `(session, connection)` pair becomes representable — today a re-subscribe is an overwrite (`subscriptions.rs:28-30`, `resubscribe_replaces_the_recorded_seq`), and that property is worth keeping structurally. |
| `HashMap` of anything | **Rejected by CLAUDE.md.** Iteration order reaches the wire here. |
| **`BTreeMap<(SessionId, ConnectionId), Seq>`** | **Chosen.** One map, one invariant, range-scan fan-out in a deterministic order. |

### 1.3 Where a connection's writer lives — the frame that registers it

A connection needs a `Sender<ServerMessage>` to be pushed to. Today the inbox holds exactly one
(`controls.rs:98`, `writer: Option<Sender<ServerMessage>>`), attached by `serve`. With N
connections there are N senders, and the obvious move — a registry the listener's accept loop
writes to — would put a `Mutex` between the accept thread and the dispatch thread, which is
precisely the shared state §6.1 exists to avoid.

> **Ruling A1: connection lifecycle is an inbound frame, not a shared registry.** A reader
> thread announces its connection on the same channel it feeds frames down. Dispatch owns the
> registry outright and mutates it single-threaded, so `SessionStore`'s
> single-writer-by-type property (§2.3) and §6.4.3's ownership story are untouched.

```rust
/// One unit of work from a reader thread (spec §6.4.3), now carrying its origin.
pub enum Inbound {
    /// A connection arrived. Its reader thread sends this first, exactly once, before any
    /// frame — and hands over the `Sender` its own writer thread drains.
    Connected { connection: ConnectionId, writer: Sender<ServerMessage> },
    /// A line that parsed into a well-formed client message.
    Frame { connection: ConnectionId, msg: ClientMessage },
    /// A line that failed envelope-level parsing (the four errors of spec §6.3).
    Malformed { connection: ConnectionId, id: Option<RequestId>, error: RpcError },
    /// The reader saw EOF, or its writer died. Dispatch evicts the registry entry and every
    /// subscription the connection held.
    Disconnected { connection: ConnectionId },
}

/// Dispatch's registry of live connections. `BTreeMap`, not `HashMap`: `Connections::ids()`
/// is iterated when a notification fans out to everyone.
pub struct Connections {
    live: BTreeMap<ConnectionId, ConnectionState>,
}

struct ConnectionState {
    /// `None` for `ConnectionId::LOCAL` on a bare `Server`, which has no writer thread: its
    /// frames leave through `handle`'s collector `emit` and nowhere else. Every fan-out
    /// therefore skips it, which is why a one-connection server's `Vec` is unchanged.
    writer: Option<Sender<ServerMessage>>,
    /// Per CONNECTION, not per `Server`: `Server::handshaken` (`dispatch.rs:265`) moves here.
    /// Two clients handshake independently, and a second `initialize` on ONE connection is
    /// still `BadFrame` while the other connection's is still the first (§1.4).
    handshaken: bool,
}
```

`Connections` starts holding exactly one entry — `ConnectionId::LOCAL`, no writer, not
handshaken — so a `Server` that never sees a `Connected` frame is the server that exists today,
and `Server::handle` needs no argument it did not have.

> **Ruling A2: `emit` stays the originating connection's sink; fan-out to *other* connections
> goes through `Connections`.** `handle_emit(from, msg, emit)` passes every frame the request
> produces — its notifications and then its response — to `emit`, exactly as today. Frames for
> connections *other than* `from` are sent on their own `Sender`s. A `Server` with one
> registered connection therefore behaves byte for byte as it does now, and
> `Server::handle(msg) -> Vec<ServerMessage>` keeps its full contract by running as
> `ConnectionId::LOCAL`.

That is what keeps the whole existing dispatch suite — `subscribe_replays_then_streams`,
`unsubscribe_stops_the_stream`, `every_seam_answers_not_yet_served`, and the rest of
`dispatch.rs`'s 44 inline tests — green without edits.

| Alternative | Verdict |
|---|---|
| Route **all** notifications through `Connections`, including the originator's | **Rejected.** `Server::handle`'s `Vec` would stop containing notifications, breaking the pure-function testing story server-crate.md §6.4.1 went out of its way to preserve. |
| Give `Server` an `emit` field instead of a parameter | **Rejected, again.** §6.4.1 already rejected it: the signature *is* the documentation that this function pushes frames mid-call. N connections do not change that argument; they strengthen it, because `emit` now also encodes *which* connection is being answered. |
| A shared `Arc<Mutex<BTreeMap<ConnectionId, Sender<_>>>>` written by the accept loop | **Rejected.** A lock between the accept thread and dispatch, for a map dispatch could own outright. The `Connected` frame costs one enum variant and buys single-threaded ownership. |

**Ordering, per connection.** §6.2's contract ("a subscriber never sees a response citing a
`Seq` it has not been shown") is a *per-subscriber* statement and stays true by construction:
every frame for one connection travels one `Sender` to one writer thread, emitted by one
dispatch thread in append-then-respond order. Across connections there is no ordering guarantee
and none is needed — each connection sees a prefix-consistent view of the same log.

### 1.4 What a turn's seams may serve — the expensive part

server-crate.md §6.4.4 rules three control frames (`approval/respond`, `turn/steer`,
`turn/interrupt`) consumed at a turn's seams; **everything else waits**, deferred and served in
arrival order after the turn. With one client that is correct and cheap. With N clients it is
not: gui.md §3.6 runs one turn at a time *server-wide*, so a five-minute turn started in a
terminal would leave a browser tab unable to complete even its `initialize` — and therefore
unable to be shown the pending approval that turn is blocked on. That is claude-code
`CHANGELOG.md:371` waiting to be reimplemented.

The obstacle is fact 3 of §0: for the turn's duration, `StoreSink` holds `&mut self.store` and
`&self.subs`, so no seam can reach either.

> **Ruling A3: during a turn, the store and the subscription set are reachable from the seams
> through the same turn-scoped `Rc<RefCell<_>>` share the control inbox already uses
> (`dispatch.rs:783-786`), and exactly two more frames are served there: `initialize` and
> `stream/subscribe`. Everything else still defers.**

- `StoreSink` holds `Rc<RefCell<SessionStore>>` and takes `borrow_mut()` **per append**,
  releasing it before it emits. `Subscriptions` likewise moves into an `Rc<RefCell<_>>` for the
  turn. Both `Rc`s are unwrapped back into plain ownership when `run_turn` returns, exactly as
  the inbox is today (`dispatch.rs:816-829`).
- The seam calls **narrow free functions**, never `Server::route`: `subscribe_at_seam(...)` and
  `initialize_at_seam(...)`, each also called by the ordinary `dispatch_*` path, so subscribe
  has one definition and cannot drift between the two call sites.
- `initialize` needs `self.capabilities` (`Clone`, and the inbox holds a copy) plus the
  connection's own `handshaken` flag (§1.3). It touches no store.
- Nothing else is promoted. A client that attaches mid-turn completes its handshake, subscribes,
  sees the running turn stream live from its subscription point, receives any pending approval —
  and waits for the turn to end before `session/list`, `session/resume`, `session/create`, or
  any `log/*` answers.

| Alternative | Verdict |
|---|---|
| Promote nothing; a mid-turn subscribe defers | **Rejected.** It is the whole of gui.md §5.4, and it re-ships `CHANGELOG.md:371` and `:502` by construction. |
| Promote *everything* (serve any frame from a connection with no running turn) | **Rejected.** Serving `session/create` at a seam means re-entering `Server::route` while `dispatch_submit_turn` is on the stack — re-entrancy through `&mut self`, which cannot be written, let alone reasoned about. Recorded as [Q3](#9-open-questions), because it is the honest fix for "one turn freezes every other client". |
| Give `StoreSink` a snapshot of the subscriber list instead of a borrow | **Rejected.** A connection subscribing mid-turn would then miss the rest of that turn — `CHANGELOG.md:502`/`:633` exactly. |
| Run the turn on its own thread | **Rejected, again** — §6.4.4 already rejected it: it needs `Arc<Mutex<SessionStore>>` (the regression §2.3 forbids) or a second connection (two writers). |

**The cost, stated plainly.** `RefCell` moves an aliasing error from compile time to a runtime
panic. One rule keeps it sound and must be a comment on `StoreSink`: *the store borrow never
spans an `emit`*. `StoreSink::append` takes `borrow_mut()` for the commit, drops it, then takes
`borrow()` inside `flush_appended` to read the event back — two sequential borrows, never
nested. There is no second thread, so there is no race; the only way to panic is to nest a
borrow by hand.

### 1.5 Approvals with N clients attached

> **Ruling A4: `approval/request` is sent to every connection subscribed to the approval's
> session. The first `approval/respond` naming the pending `ApprovalId` wins. Every connection
> that was sent the request — the winner included — is then sent one `approval/resolved`,
> on every exit path.**

Provenance: codex's `send_request_to_connections(connection_ids, payload, thread_id)`
(`codex/codex-rs/app-server/src/outgoing_message.rs:295-345`) fans one server-initiated request
across a thread's connections behind a single `oneshot`, and answers it with
`serverRequest/resolved { threadId, requestId }` — described in
`codex/codex-rs/app-server/README.md:1694` as confirming "the pending request has been resolved
**or cleared**, including lifecycle cleanup on turn start/complete/interrupt". Independently
converged on by openclaw (`approvalReplay` returned by `sessions.messages.subscribe`,
`openclaw/docs/refactor/operator-approvals.md:210`) and deepseek-harness (a broadcast
`approval/resolved` frame; `deepseek-harness/packages/host/apiproxy/src/api-proxy.ts:1467`,
`{ type: 'approval/resolved', sessionId, approvalId, outcome }`).

The wire shape:

```rust
// protocol::rpc::Notification gains a third variant.
/// A pending approval is over — answered, timed out, or cancelled. Sent to every connection
/// that was sent the `approval/request`, including whichever one answered it.
#[serde(rename = "approval/resolved")]
ApprovalResolved {
    /// The approval that is no longer pending.
    approval: ApprovalId,
    /// The session it belonged to.
    session: SessionId,
},
```

> **Ruling A5: `approval/resolved` is thin — `{ approval, session }` and nothing else.** It says
> *dismiss your dialog*, not *here is the answer*. The answer is already durable and already on
> the stream as `ApprovalDecided { call, decision }`, appended by `core`'s gate for all five
> decisions including `TimedOut` and `Cancelled` (server-crate.md §6.4.5a). This is
> server-crate.md §6.4.7's own precedent applied: `Response::Steered`/`Interrupted`/
> `ApprovalRecorded` are "deliberately thin — the durable evidence travels on the stream, not
> in a second copy."

| Alternative | Verdict |
|---|---|
| Carry the outcome: `{ approval, session, outcome: Answered{decision} \| TimedOut \| Cancelled }` | **Rejected.** Two sources for one fact, which is the hazard `ShadowReplacement`'s doc comment (`events/src/surface.rs`) is written against. A client that renders the decision from `resolved` and a client that renders it from `ApprovalDecided` can disagree, and only one of them is reading the log. |
| Skip the winner (`resolved` to everyone else) | **Rejected.** A rule with an exception needs the fan-out to know who answered, and it gives clients two dismissal paths — `ApprovalRecorded` for mine, `resolved` for yours. One path. `ApprovalRecorded` remains what it always was: the response correlating *one request id*, not a state notification. |
| No `resolved`; clients infer dismissal from the next `ApprovalDecided` stream event | **Rejected — and the objection is half right.** [web-client.md](web-client.md) §12.3 makes it independently: `orchestrator::gate` appends `ApprovalDecided` for all five decisions and §6.4.2 flushes it to every subscriber, so a client *can* correlate `prompt.call` with `ApprovalDecided { call }` and dismiss. Derivable, yes. Three reasons the bar is higher than derivable: (1) it makes a UI-critical transition depend on pattern-matching one journal variant out of 29, reimplemented in every client language — the "second implementation of closed-surface semantics with no exhaustiveness checking" gui.md §4.1 already pays for once, with no reason to pay it again for *control* state; (2) a connection that unsubscribes while its dialog is open gets neither event, and its dialog hangs — `resolved` goes to everyone who was *sent the request*, which is the set that has a dialog; (3) gui.md §5.3 rules the notification, and codex, openclaw and deepseek each shipped an explicit frame rather than the inference. web-client.md §12.3's own conclusion agrees on the outcome: the replay-on-attach half is "genuinely required" regardless. |

**Wire order, stated once because it is observable.** `approval/resolved` is emitted inside
`ControlInbox::request_approval` as the wait ends; `ApprovalDecided` is appended by `core`'s
gate *after* `Approver::request` returns. So the order on every subscribed connection is:

```
stream/event   ApprovalRequested {call, …}      ← the gate's journal event, appended first
approval/request {approval, session, request}   ← to every subscriber (A4)
   … the client answers, or the wait ends …
approval/resolved {approval, session}           ← to every subscriber, first
stream/event   ApprovalDecided {call, decision} ← core's gate, second
```

Emitting `resolved` *after* the decision is durable would require `core` to emit it, which is a
`core` change this amendment does not need. The gap is one dispatch-thread statement wide.

**"Cleared by a turn interrupt or turn completion."** codex needs that case because its
approvals are asynchronous and can outlive a turn. Here they cannot:

- **Interrupt** — reachable and ruled. `consume_during_wait` (`controls.rs:487-498`) ends the
  wait with `Cancelled` on an `Interrupt`/`Disconnected`; that exit emits `resolved` like every
  other.
- **Timeout** — reachable and ruled. `APPROVAL_TIMEOUT` (`controls.rs:42`) breaks the loop with
  `TimedOut`; that exit emits `resolved`.
- **Turn completion** — **structurally unreachable, and this spec requires it to stay that way.**
  `ChannelApprover::request` is synchronous inside `orchestrator::gate`, and every break path of
  `request_approval` clears the registry (`controls.rs:456`, `controls.rs:478`). Therefore
  `pending_approval` is `None` whenever no wait is in progress. `ControlInbox::end_turn`
  (`controls.rs:212-229`) gains a `debug_assert!(self.pending_approval.is_none())` and a test —
  `a_turn_never_ends_with_an_approval_still_pending` — so if approvals ever become asynchronous,
  the assertion fires rather than a client's dialog hanging forever.

### 1.6 Pending approval on attach

> **Ruling A6: a connection that subscribes to a session with a pending approval is sent that
> approval, with the same `ApprovalId` and the same prompt, immediately after the historical
> replay and before live delivery would otherwise begin.**

gui.md §5.4's observation is right and load-bearing: `controls.rs:88-125` holds **at most one**
pending approval, because approvals are serialized by construction (one turn at a time, one gate
at a time). Replay is therefore one frame, not a queue.

One field changes. `pending_approval: Option<(ApprovalId, ToolCallId)>` (`controls.rs:106-111`)
cannot be replayed — it does not retain the prompt:

```rust
/// The pending-approval registry (spec §6.4.5a), at most one entry deep. Now retains the
/// WHOLE prompt, because a connection that attaches mid-wait must be sent the same question,
/// verbatim, that every other connection was sent (§1.6). The `ToolCallId` the previous
/// shape carried is `prompt.call`, so nothing is lost.
pending_approval: Option<PendingApproval>,

struct PendingApproval {
    approval: ApprovalId,
    session: SessionId,
    prompt: WireApprovalPrompt,
}
```

The frame order a newly attached connection B sees, mid-approval:

```
S→B  {"id":N,"result":{"type":"subscribed","session":"01JD…","from_seq":0}}
S→B  stream/event  … historical [from_seq, snapshot) …
S→B  stream/event  ApprovalRequested {call:"toolu_9", …}   ← in the historical range
S→B  approval/request {approval:0, session:"01JD…", request:{…}}   ← replayed live state
```

B therefore sees the journal event and then the prompt, in the same order connection A saw them
in a turn ago (server-crate.md §6.4.6's worked example). The prompt is sent **after** the
historical range, not inside it, because it is live server state, not history — and it must come
after the `Subscribed` response, because a client's inbound capability gate (§5) is only
meaningful once its subscription exists.

Reachability depends entirely on §1.4: without `stream/subscribe` at the seam, B's subscribe
defers until the turn ends, by which time there is nothing pending. **§1.4 and §1.6 land in the
same commit or neither does.**

### 1.7 Approval ids — what must change, and what must not

`controls.rs:103-105` documents `next_approval` as "strictly increasing **per connection**".

> **Ruling A7: `ApprovalId` does not change shape, does not gain a connection axis, and does not
> need to. The comment changes.** The counter already lives on the one process-lifetime
> `ControlInbox` and is already never reset — `ControlInbox::connect` (`controls.rs:159-166`)
> replaces the channel and leaves `next_approval` alone. So it has always been
> *process*-scoped; the doc comment was imprecise, and under N connections that imprecision
> becomes a lie about the one identifier every client answers against.

Replacement text for the field's doc comment:

> ```rust
> /// Mints `ApprovalId`s, strictly increasing for the PROCESS's lifetime — not per connection.
> /// Under multi-client attach (protocol-amendments-gui.md §1.7) the same id is quoted to every
> /// subscribed connection and any of them may answer it, so a per-connection counter would
> /// make two clients disagree about which approval `ApprovalId(3)` is. `ControlInbox::connect`
> /// has never reset it; this comment now says so.
> ```

Two consequences worth pinning with tests:

1. `approval/respond` naming an id that is not the pending one is `-32007` **regardless of which
   connection sent it** (`controls.rs:346-353` is already id-keyed, not connection-keyed) — so a
   late answer from the loser of a race is a typed error, never a second decision.
2. The registry stays single-entry. Nothing in this amendment makes two approvals pending at
   once, because nothing in it makes two turns run at once (gui.md §3.6).

### 1.8 Disconnect — one connection leaving is not the process leaving

server-crate.md §6.4.3's shutdown table maps "reader EOF mid-turn" and "writer write error" to
`ControlEvent::Disconnected`, which aborts the turn at the next step boundary. Under stdio that
is right: EOF means the process is about to die.

> **Ruling A8: `ControlEvent::Disconnected` keeps its `core` contract and its variant; its
> *predicate* changes from "this connection's reader hit EOF" to "the connection set is now
> empty".** One connection leaving evicts its registry entry and its subscriptions
> (`Subscriptions::drop_connection`) and does nothing else. `serve_stdio` is unchanged in
> behaviour, because its connection set has exactly one member.

The same predicate governs the approval wait: `request_approval` breaks with `Cancelled` when
the connection set empties, not when one connection dies. A write failure on one `Sender`
(`controls.rs:240-242`'s `writer_dead` latch) becomes an eviction of that connection, not a
process-wide latch.

| Alternative | Verdict |
|---|---|
| Any connection's EOF aborts the running turn | **Rejected.** A browser tab closing would kill a turn a terminal started. gui.md §5.5 rules out single-owner semantics; this would smuggle them back in as a side effect. |
| No disconnect ever aborts a turn; a daemon finishes what it started | **Not chosen, and genuinely arguable** — see [Q2](#9-open-questions). It needs the daemon's own lifecycle (gui.md §8 stage 1) to say what happens to an approval nobody can answer, which is `gateway-crate.md`'s to rule. |

`Connections` eviction is also the answer to a dead reader that never sends `Disconnected`: the
first failed `Sender::send` to a connection evicts it. A connection whose writer is gone must not
keep accumulating frames — see §1.11.

### 1.9 Acceptance criteria — six behaviours this design must not exhibit

`../claude-code/CHANGELOG.md` is a catalogue of attach-and-replay bugs shipped by a product that
built exactly this feature. Each line below is a fix, i.e. a bug that existed. Read as
requirements:

1. **A reconnecting client must not be re-sent a growing backlog, and a live session must not be
   reported as stuck.** *(`CHANGELOG.md:161` — "Claude Code on the web sessions being
   misreported as stuck, re-sending a growing event backlog on every reconnect".)*
   Satisfied by: `from_seq` is **the client's** parameter (`Request::Subscribe { session,
   from_seq }`), the server never chooses it, and the historical range is closed at
   `[from_seq, snapshot)` (`dispatch.rs:972-980`). A reconnecting client resumes from the last
   `Seq` it rendered. **Test:** `a_reconnect_from_the_last_rendered_seq_replays_nothing_already_seen`.

2. **A connection that attaches after an approval appeared must be shown it.**
   *(`CHANGELOG.md:371` — "Remote Control sessions not showing a pending permission prompt or
   dialog to viewers that connected after it appeared".)* Satisfied by §1.4 + §1.6.
   **Test:** `a_connection_subscribing_mid_wait_is_sent_the_pending_approval`.

3. **A client joining mid-run must not see an empty view of work already in progress.**
   *(`CHANGELOG.md:502` — "the workflow agent grid staying empty for Remote Control clients that
   join a session mid-run".)* Satisfied by: everything a client renders is a projection of
   events already in the log (gui.md §4.1), and the historical replay covers the turn's
   already-appended events with no gap and no overlap at the snapshot.
   **Test:** `a_connection_subscribing_mid_turn_sees_the_turn_so_far_then_the_rest_live`.

4. **A client attaching to a session another client hosts must not have to wait for the next
   state transition to learn the current state.** *(`CHANGELOG.md:633` — "clients attaching to a
   terminal-hosted session not seeing background agents and workflow progress until a task
   started or stopped".)* Satisfied by: the server holds no renderable state outside the log —
   with exactly one exception, the pending approval, which is why §1.6 exists.
   **Test:** `nothing_a_client_renders_is_reachable_only_through_a_future_event` — a census
   asserting the only non-log server state pushed to clients is `approval/request`.

5. **State updates must not be lost when a connection recovers.** *(`CHANGELOG.md:673` —
   "Remote Control task status updates being lost when the connection recovered from a network
   interruption or credential refresh".)* Satisfied by: the log is the state, and a reconnect
   replays it. The one at-most-once delivery in the protocol is the approval prompt — §1.6 makes
   it replayable, so there are now zero.
   **Test:** `a_connection_that_drops_and_reattaches_mid_turn_loses_no_event_and_no_prompt`.

6. **New events must not interleave with the historical flush at connection time.**
   *(`CHANGELOG.md:3605` — "a race condition in the REPL bridge where new messages could arrive
   at the server interleaved with historical messages during the initial connection flush,
   causing message ordering issues".)* Satisfied by §6.2's snapshot rule, now restated per
   connection: recording the subscription and snapshotting `next_seq` happen in one synchronous
   step on the one dispatch thread, and the historical range is closed at that snapshot. The
   §1.4 seam path uses the same `subscribe_at_seam` function, so it inherits the property rather
   than reimplementing it. **Test:**
   `a_subscribe_at_a_turn_seam_replays_and_streams_with_no_gap_and_no_duplicate`.

### 1.10 What is not built

gui.md §5.5 rules these out. Recorded so the absence is a decision, not an oversight:

- **No session locking.** Nothing refuses a second attach; nothing marks a session `attached` or
  `locked`. pi enforces exclusive attach; we do not.
- **No single-owner handoff verb.** claude-code built `/remote-control` after shipping neither
  and then both. Broadcast-and-first-answer-wins degrades gracefully and is less code.
- **No presence, no facepile, no "who else is here".** `ConnectionId` is deliberately not on the
  wire (§1.2), which makes presence unimplementable without a protocol change — that is the
  point.

### 1.11 Backpressure — what a stalled browser tab costs today

gui.md §5.6 records this as an unsolved gap and forbids bounding the channel without re-deriving
server-crate.md §6.4.3's deadlock argument. This section does not solve it; it states the bill.

`transport.rs:114` is `mpsc::channel::<ServerMessage>()` — unbounded, one per connection,
deliberately: §6.4.3 rejected `sync_channel` because a full bounded channel blocks the dispatch
thread mid-turn, recreating the §6.1 deadlock one layer down. That reasoning is unchanged and
this amendment does not touch it.

**What a connection that stops reading costs, concretely:**

| Source | Cost per stalled connection |
|---|---|
| A live turn's `stream/event`s | The queue grows by one `ServerMessage` per appended event, each holding a **cloned `Event`** (`dispatch.rs:1269-1276`). `StreamDelta`s dominate: a chatty turn is tens of KB. Slow. |
| `stream/subscribe { from_seq: 0 }` on a large session | `dispatch_subscribe` reads the **entire** historical range and emits it in one synchronous loop (`dispatch.rs:972-996`). A 50 000-event session — the size `crates/server/tests/load_budget.rs` already budgets for — becomes 50 000 queued frames, tens of megabytes, whether or not the client ever reads one. **This is the sharp edge, and it exists today with one client.** |
| `blob/get` (Amendment B) | One queued frame of up to `MAX_BLOB_BYTES` base64-encoded — ~16 MiB. **Retired for the browser by §2.4's Ruling B3a**: `GET /blob/{hash}` on the gateway's origin takes image bytes off this channel entirely, and content addressing makes it truthfully `immutable`-cacheable. The cost stands for the TUI and the REPL, which have no origin and must use `blob/get`. |
| N stalled tabs | All of the above, times N. Unbounded is per connection. |

There is no liveness cost: dispatch never blocks on `send` to an unbounded channel, so a stalled
tab cannot stop a turn or starve another client. The cost is memory in this process, and it is
unbounded in the session's size, not in time.

> **Ruling A9: not solved in v1, per gui.md §5.6 — and two shapes a fix could take are recorded
> so the eventual measurement has candidates. Neither requires re-deriving §6.4.3, because
> neither blocks dispatch:** (a) evict a connection whose queue exceeds a byte budget — a
> disconnect is not a deadlock, and §1.8 already makes eviction cheap; (b) cap
> `stream/subscribe`'s historical range and make the client page with `log/events`, which turns
> the sharp edge into a bounded one. t3code deleted their broadcast bus over exactly this ("too
> much data over websockets is the #1 performance regression", gui.md §5.6).

The one thing this amendment **must** do: §1.8's eviction. A connection whose writer thread is
gone must be removed from `Connections` and `Subscriptions` on the first failed `send`, or a dead
tab accumulates the entire remaining session in memory.

### 1.12 Amendments to `server-crate.md`

**§10 Q1 — replaced in full.** New text:

> **Q1 — One client per process, or many? → RULED: one. → SUPERSEDED 2026-08-23: many.**
> The original ruling stands as written for the world it was written in, and it named its own
> revisit trigger — "when the TUI and the REPL want to watch one live session at once". gui.md
> §3.5 makes that trigger arrive by turning the TUI into a client of a discover-or-start daemon,
> because `SessionStore` is a single non-`Sync` writer and two processes cannot open one
> `hephaestus.db`. The amendment is
> [protocol-amendments-gui.md](protocol-amendments-gui.md) §1: a connection dimension on
> `Subscriptions` (`BTreeMap<(SessionId, ConnectionId), Seq>`), connection lifecycle as an
> inbound frame rather than a shared registry, approval broadcast with first-answer-wins and an
> `approval/resolved` notification, and pending-approval-on-attach. What Q1 declined to buy is
> *still* not bought: no bus, no `Arc<Mutex<_>>`, no async runtime, one dispatch thread. The
> headless-research-run answer is unchanged — a second process against a second database copy,
> which event sourcing makes safe.

**§6.1 — the diagram and the "one client per process" sentence.** Replace "v1 serves **one
client per process**" with:

> A `Server` serves **N connections from one dispatch thread** (amended 2026-08-23,
> protocol-amendments-gui.md §1). The dispatch thread owns the `SessionStore`, the
> `Subscriptions` set and the `Connections` registry, so after each append it pushes a
> `stream/event` to each subscribed connection's writer channel directly. No bus, no shared
> state, no `Arc<Mutex<_>>` — "N connections" means N reader threads, N writer threads and N
> map entries, not N things running at once. One turn still runs at a time, server-wide
> (gui.md §3.6).

**§6.2 — the subscription contract.** Append:

> *(Amended 2026-08-23: the contract is now stated **per connection**. The notifications a
> connection receives are exactly the events appended to the sessions **it** subscribed to while
> it was subscribed. Steps 1–3 are unchanged and run per connection inside one synchronous
> `subscribe_at_seam` call, which is also what a mid-turn subscribe uses — so the no-gap /
> no-duplicate property has one implementation, not two.)*

**§6.4.1 — the emit sink's signature.** *(Named here 2026-08-25, adversarial review; not in
this list as originally written.)* Task 3 gave `handle_emit` a second parameter, `from:
ConnectionId` (§1.3's connection axis, used for the per-connection handshake gate), so the
`Server::handle_emit(&mut self, msg: ClientMessage, emit: &mut dyn FnMut(ServerMessage))` this
section shows is stale, and its claim that "every existing dispatch test are untouched, byte
for byte" no longer holds exactly as stated: true of every test that calls `Server::handle`
(Global Constraint 11's actual guarantee — byte-identical output for a one-connection server —
covers exactly this case and still holds), false of the smaller number that call `handle_emit`
directly, each of which needed a `ConnectionId` argument added to its call site. Replace the
signature with `Server::handle_emit(&mut self, from: ConnectionId, msg: ClientMessage, emit:
&mut dyn FnMut(ServerMessage))` and append a paragraph recording both corrections. This gap has
the same shape as protocol-amendments-gui-plan.md's Amendment 9: a doc comment (here, a
design-doc section) landing before a later task changes the thing it describes, never revisited
once that task lands.

**§6.4.3 — the shutdown table.** The "Reader EOF mid-turn" and "Writer write error" rows gain:

> *(Amended 2026-08-23: the predicate is now "**the connection set became empty**", not "this
> connection's reader hit EOF". One connection leaving evicts its `Connections` entry and its
> subscriptions and does nothing else. `serve_stdio`'s behaviour is bit-for-bit unchanged, its
> connection set having exactly one member. protocol-amendments-gui.md §1.8.)*

The **channel-types paragraph is unchanged and must stay unchanged.** Its "one local client (Q1)
makes the memory bound acceptable" clause is now false; replace only that clause with a pointer:

> Unbounded is still correct here for the reason above — a bounded channel would block dispatch
> mid-turn. What changed is the *bound*: with N connections the memory cost is per connection and
> is unbounded in session size, not just in time. Measured, not solved: gui.md §5.6,
> protocol-amendments-gui.md §1.11. **Do not bound this channel without re-deriving the deadlock
> argument above.**

**§6.4.4 — the classification ruling.** Append a row to the chosen-ruling cell:

> *(Amended 2026-08-23: two more frames are consumed at the seams — `initialize` and
> `stream/subscribe` — because with N connections a five-minute turn would otherwise leave a
> newly attached client unable to complete its handshake, and therefore unable to be shown the
> approval that turn is blocked on. Both are served from a turn-scoped `Rc<RefCell<_>>` share of
> the store and the subscription set, through narrow functions the ordinary dispatch path also
> calls. Everything else still defers. protocol-amendments-gui.md §1.4.)*

**§6.4.5a — the approval wait.** Append steps 5–6:

> 5. The `approval/request` notification goes to **every connection subscribed to the session**,
>    not only the one that submitted the turn; the `ApprovalId` is process-scoped, so any of them
>    may answer and the first matching `approval/respond` wins.
> 6. Every exit of the wait — answered, `TimedOut`, `Cancelled` — emits one
>    `Notification::ApprovalResolved { approval, session }` to the same set. Turn completion
>    cannot leave a request pending (the registry is cleared on every break path); `end_turn`
>    asserts it. protocol-amendments-gui.md §1.5.

**§7 — the seams table.** No row changes. The sentence "The approval flow's shape is fixed now so
it cannot be redesigned under pressure later" gains:

> *(Amended 2026-08-23: the shape held again. Multi-client added one notification —
> `approval/resolved` — and changed no request, no response, and no existing notification.)*

---

## 2. Amendment B — `ContentBlock::Image`

### 2.1 The hard-constraint check: is this a sixth surface variant?

CLAUDE.md: *"Exactly **five** event bodies may put bytes in front of the model … Do not add a
sixth surface variant; if a change seems to need one, stop and report."*

> **Confirmed: it is not.** `ContentBlock` is not a `SurfaceEvent` variant. It is a payload type
> (`crates/events/src/content.rs:11-25`) embedded *inside* existing surface bodies.
> `SurfaceEvent::VARIANTS` stays `5`, `SurfaceEvent::NAMES` is unchanged, `kind()` and `op()`
> gain no arm, and the `surface_set_is_closed` census test does not move. The closed set is
> closed over *which events may reach the model*; this changes *what one of those events may
> say*.

That reading is only safe because the two invariants that make the closed set meaningful are
untouched: `SurfaceEvent::op()` still derives every coordinate from typed identity, and `Shadow`
is still the only way anything leaves the model's view. An image is content at a coordinate, not
a new coordinate.

**One correction to gui.md §7.2, which says `ContentBlock` "is embedded in three of the five
surface bodies". It is four** — see [§8 Objections](#8-objections):

| Surface body | Carries `Vec<ContentBlock>`? | Where |
|---|---|---|
| `Preamble` | no | — |
| `UserMessage` | **yes** | `.content` (`surface.rs:112`) |
| `AssistantMessage` | **yes** | `.content` (`surface.rs:138`) |
| `ToolResult` | **yes** | `.outcome` → `ToolOutcome::Ok { content }` (`surface.rs:212-214`) |
| `Shadow` | **yes** | `.replacement` → `ShadowReplacement::{User,ToolResult} { content }` (`surface.rs`, events-crate.md §3.1) |

And one journal body: `JournalEvent::SteeringEnqueued { content: Vec<ContentBlock> }`
(`journal.rs:160-170`), which holds operator input durably between enqueue and drain — so a
steered image survives a crash, for free.

### 2.2 The variant

```rust
/// A block of content within a message: rendered text, the model's private reasoning, or an
/// image the human supplied.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text { text: String },
    Thinking { text: String, signature: Option<String> },
    /// An image, by reference. The BYTES ARE NOT HERE and never will be: `events.body` is a
    /// `TEXT` column in a `STRICT` table (server-crate.md §2.1), so an inline base64
    /// screenshot would be megabytes of JSON riding every projection, every `log/events` page,
    /// and every `stream/event` frame. The bytes live in the `blobs` table of the SAME
    /// database (§2.3), which keeps "one file is the whole truth" (server-crate.md §6.1).
    Image {
        /// Content address of the bytes: the lowercase hex SHA-256 of exactly what was stored.
        /// `events` neither computes nor validates it — this crate has no hasher and no clock,
        /// for the same reason (events-crate.md §1): every constructor stays a pure function of
        /// its arguments, so replay is bit-exact.
        hash: BlobHash,
        /// The media type the provider is told, e.g. `"image/png"`. A `String`, not an enum:
        /// `events` must not know what a dialect accepts, exactly as it must not interpret
        /// `ToolSchemaSnapshot::input_schema`. The value is derived from the bytes at ingest
        /// (§2.4) and refused there if unrecognized, so nothing reaches the log unverified.
        mime: String,
        /// Pixel width, measured from the bytes at ingest.
        width: u32,
        /// Pixel height, measured from the bytes at ingest.
        height: u32,
    },
}

/// A content address: lowercase hex SHA-256. A newtype rather than a `String` because a bare
/// string at this position invites a path or a URL, and neither is a content address — the
/// property that makes a blob deduplicable and a session copyable is that the name IS the
/// bytes.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BlobHash(String);
```

Why each field is there, and why there are exactly these four:

| Field | Why it is in the closed surface rather than fetched |
|---|---|
| `hash` | The only way to reach the bytes. Content-addressed, so the same screenshot pasted into two sessions is one row, and copying the database copies every image a session refers to. |
| `mime` | It **reaches the model**: it becomes Anthropic's `source.media_type` and the `data:` URL's type on the OpenAI path (§2.6). A wrong value is a provider 400, which is why it is derived rather than asserted (§2.4). |
| `width` / `height` | They **do not** reach the model — neither dialect's image block carries dimensions. They are here so a client can lay out the transcript, and re-lay it out on resume, **without fetching a single byte**. That is the entire reason the bytes are not inline: a projection must stay cheap. A client that had to `blob/get` before it could reserve space would re-inline the cost by another route. |

`BlobHash` has no value-internal invariant beyond "looks like a hash", and events-crate.md §2.2
is explicit: *"Do not add a validating `Deserialize` to a type without a value-internal invariant
to defend."* The invariant that matters — *these bytes hash to this name* — is log-relative in
the loosest sense and store-relative in fact; it is enforced once, at ingest (§2.4), by the only
component that has both the bytes and a hasher.

| Alternative | Verdict |
|---|---|
| `mime` as a closed enum (`Png \| Jpeg \| Gif \| Webp`) | **Rejected.** It puts provider knowledge in `events`, and every new format an endpoint accepts becomes a `SCHEMA_VERSION` bump that invalidates every existing session. The check belongs at ingest, where the bytes are. |
| A fifth field, `size: u64` | **Rejected here** — gui.md §7.2 rules four fields, and size is derivable (`blob/get` returns it, the table stores it). Recorded as [Q6](#9-open-questions): a client deciding whether to fetch a 12 MiB image would like to know before it asks. |
| Bytes inline as base64 in the block | **Rejected by gui.md §7.2**, and independently by the storage shape: `events.body` is `TEXT` in a `STRICT` table and the body is re-serialized into every `stream/event`. |
| openclaw's fully external artifact store — `{artifactId, url, mime, dims}` plus an `artifacts.download` returning a short-lived scoped URL (`openclaw/docs/gateway/clients.md:160-184`) | **Rejected, and it is the right answer at scale.** It is what you build when artifacts outlive sessions, cross machines, and need per-artifact authorization. Here it "makes the truth a directory" (gui.md §7.2): a session would stop being one file, `log/export` would stop being meaningful, and copying a database would stop copying the whole truth — the property server-crate.md §6.1 leans on to make headless research runs safe. Revisit when there is a remote listener and a second machine. |

> **Ruling B1: `Image` is input-only in v1.** `Delta` (`journal.rs:330-343`) gains **no** `Image`
> variant, and `providers::normalize::*` never produces one. The model may see an image; it may
> not emit one. That is what bounds this amendment to the shaping path and keeps the
> normalizers, the stream vocabulary, and `AssistantMessage::source_deltas` untouched.

> **Ruling B2: no `Shadow` replacement may carry an `Image`.** An eviction preview is text with a
> path (`ShadowCause::OversizedOutput`), and a compaction summary is prose. Nothing structurally
> forbids it — `ShadowReplacement::{User,ToolResult}` take a `Vec<ContentBlock>` — so this is a
> convention, enforced by a `core` test (`no_shadow_replacement_carries_an_image`) rather than by
> the type. Making it structural would mean a second content enum, which is a worse trade than
> one test.

### 2.3 The `blobs` table

```sql
CREATE TABLE blobs (
  hash       TEXT    NOT NULL PRIMARY KEY,  -- lowercase hex sha-256 of `bytes`
  mime       TEXT    NOT NULL,              -- derived from the bytes at ingest, never asserted
  width      INTEGER NOT NULL,
  height     INTEGER NOT NULL,
  size       INTEGER NOT NULL,              -- length(bytes); a cache, like sessions.next_seq
  bytes      BLOB    NOT NULL,
  created_at INTEGER NOT NULL
) STRICT;
```

Notes that matter, in the style of §2.1's:

- **No `session` column and no foreign key.** A blob is content-addressed, so one screenshot
  pasted into three sessions is one row. That is the point; a `session` column would defeat
  deduplication and would also be a lie the moment a session is forked (design.md 4.4).
- **`STRICT` but *with* a rowid** — no `WITHOUT ROWID`. `events` is `WITHOUT ROWID` because every
  row is small and reached by its primary key; `blobs` rows are up to `MAX_BLOB_BYTES`, and
  `WITHOUT ROWID` would put megabyte payloads in the index B-tree. The two tables differ for a
  reason, and the reason is the payload size.
- **Blobs are append-only, like events.** There is no `blob/delete` and no garbage collection. A
  blob's referrers are `ContentBlock::Image` values buried inside `events.body` TEXT, which SQL
  cannot enumerate without parsing every body in the database; a reference count would be a
  second source of truth for a fact the log already holds. "Nothing rewrites history" (CLAUDE.md)
  extends to the bytes history refers to. Reclaiming space remains what it always was: the user's,
  with `rm` on the file (gui.md §7.4's own line, applied here).
- **`size` is denormalised** for the same reason `sessions.next_seq` is: it is read by
  `list`-shaped queries that must not load the payload. `length(bytes)` is the truth and the
  ingest path asserts they agree.

**Version relationship.** A new table is the SQL shape, so **`server::DB_SCHEMA_VERSION` bumps
1 → 2** (`crates/server/src/schema.rs:14`). A new `ContentBlock` variant is the event vocabulary,
so **`events::SCHEMA_VERSION` bumps 1 → 2** (`crates/events/src/lib.rs:42`). server-crate.md §2.2
already explains why these are separate constants — "adding an index bumps one, adding a journal
variant bumps the other" — and this amendment is the first change that bumps **both**, which is
exactly what the two-gate design predicted. Full accounting in [§6](#6-protocol_version--schema_version-accounting).

### 2.4 Getting bytes across a wire that is one line of JSON

The transport is NDJSON: one JSON-RPC message per line, UTF-8, `\n`-terminated (server-crate.md
§5). There is no binary frame and no second channel, and adding one would mean a second framing
to test, version and debug for a payload measured in single-digit megabytes.

> **Ruling B3: bytes cross as base64 inside a JSON string, one blob per frame, no chunking.**

```rust
// Request
/// Stores one image and returns the content address the client puts in a `ContentBlock::Image`.
#[serde(rename = "blob/put")]
PutBlob {
    /// The image, base64 (standard alphabet, padded). Decoded length must not exceed
    /// `MAX_BLOB_BYTES`.
    data: String,
},
/// Fetches one stored image by content address — how a resumed session renders.
#[serde(rename = "blob/get")]
GetBlob { hash: BlobHash },

// Response
/// Answers `blob/put`. Every field is DERIVED FROM THE BYTES, never taken from the client:
/// what the client then writes into `ContentBlock::Image` is what the server measured.
BlobStored { hash: BlobHash, mime: String, width: u32, height: u32, size: u64 },
/// Answers `blob/get`.
Blob { hash: BlobHash, mime: String, width: u32, height: u32, size: u64, data: String },
```

> **Ruling B4: `blob/put` takes only the bytes. The server derives `mime`, `width`, and `height`
> from them, and refuses a format it cannot read.** The client echoes the server's own four
> values into the `ContentBlock::Image` it sends with `turn/submit`, so **every field in the
> closed surface is a fact the server measured**, not a claim a client made.

That is worth the parsing. `mime` reaches the model, so a client-asserted `image/png` over JPEG
bytes is a provider 400 that looks like a harness bug. `width`/`height` do not reach the model
but do drive layout, and a value in an append-only log that nobody verified is a value the log
asserts falsely forever. Deriving all three costs a header reader for the four types both
dialects accept — PNG `IHDR`, JPEG `SOF0/1/2`, GIF logical screen descriptor, WebP `VP8X`/`VP8`/
`VP8L` — which is bounded, testable from fixtures, and needs no image crate. Precedent: openclaw
requires its clients to "validate the response as an image" before rendering
(`openclaw/docs/gateway/clients.md:177`); doing it once at ingest beats doing it in every client.

**Constants, with provenance:**

```rust
/// The largest image `blob/put` accepts, DECODED. PROVENANCE: openclaw's Control UI enforces a
/// 12 MiB source limit on artifact downloads before decoding
/// (openclaw/docs/gateway/clients.md:178). Rejected: no limit — the reader thread's
/// `read_until(b'\n', &mut buf)` (transport.rs:159) grows an unbounded `Vec`, so an unbounded
/// blob is an unbounded allocation reachable from one line of input.
pub const MAX_BLOB_BYTES: usize = 12 * 1024 * 1024;

/// The largest single NDJSON line the reader will accumulate before answering `-32700` and
/// resynchronising at the next newline. Derived from `MAX_BLOB_BYTES`: base64 inflates by 4/3
/// (16 MiB) plus the JSON-RPC envelope; 20 MiB is that with slack. A line longer than this is
/// refused WITHOUT buffering it, which is the point.
pub const MAX_FRAME_BYTES: usize = 20 * 1024 * 1024;
```

`MAX_FRAME_BYTES` is a change to `transport.rs`'s reader loop and is **required by this
amendment**, not optional: today the reader will happily buffer a line of any length, and
`blob/put` is the first method that makes long lines a normal occurrence rather than a
pathology. Over-limit is `-32700` with a `BadFrame` detail naming the limit, and the reader
resynchronises at the next `\n` — the same "one bad line must not kill the session" invariant
`transport.rs:152-158` already documents.

**Refusals**, all typed:

| Situation | Answer |
|---|---|
| Decoded length > `MAX_BLOB_BYTES` | `-32600 INVALID_REQUEST`, `ErrorData::BadFrame { detail }` naming the limit and the actual size |
| `data` is not valid base64 | `-32600 INVALID_REQUEST` |
| Header reader does not recognize the bytes | `-32600 INVALID_REQUEST` with `ErrorData::BadFrame { detail: "unsupported image format" }` — deliberately **not** `-32005 Storage`: nothing failed, the input was wrong |
| `blob/get` on an absent hash | `-32008 NOT_FOUND`, new `ErrorData::UnknownBlob { hash }` — the charter fits ("the thing asked for does not exist") and it is the same shape as `UnknownSeq`. Deliberately not `-32602`: the params decoded perfectly |
| Re-putting bytes already stored | `Ok`, same hash, no second row. Dedup is silent and is the whole point of a content address; a `deduplicated: bool` would be presentation, and no caller would branch on it |

Every `BadFrame` maps to `-32600 INVALID_REQUEST` via `ErrorData::code()`; a per-row `-32602` would need a second error shape for no client-visible gain — amended after review of Task 15, 2026-08-29.

**The read direction has a second, better answer for exactly one transport, and it is not a
replacement.** [web-client.md](web-client.md) §11.3 and gateway-crate.md's §2.3 item 6 both name
`GET /blob/{hash}` — an HTTP route on the gateway's own origin, behind the same Host/Origin
fence and the same per-boot secret — so a browser writes `<img src="/blob/9f2b…">` and the
platform fetches the bytes natively.

> **Ruling B3a: `blob/get` is the protocol's answer and stays. `GET /blob/{hash}` is a
> `gateway`-only accelerator for the one transport that has an origin, and it is right to have
> both.**

It is right for three reasons, and the third is the one that decides it:

1. **The JSON-RPC method is the only one that works everywhere.** The TUI is not an HTTP client
   and `hephaestus serve` on stdio has no origin at all. A protocol whose image-read path exists
   only over WebSocket is a protocol with a hole in it — and the REPL is the conformance tool
   (cli-crate.md §4.1), so a method it cannot call is a method nothing pins.
2. **Capability negotiation lives in the protocol.** `Capability::Blobs` is advertised at
   `initialize` and gates both directions (§5.3). An HTTP route is outside that vocabulary
   entirely; it can be *available* but it cannot be *negotiated*.
3. **Content addressing is what makes the route safe, and it is why the bytes were addressed
   this way.** `/blob/{hash}` is immutable by construction — the name is the bytes — so it
   serves `Cache-Control: public, max-age=31536000, immutable` truthfully, and the browser
   fetches each image exactly once per session for the life of the tab. That directly retires
   the worst line of §1.11's backpressure table: a 16 MiB base64 frame per render, queued on a
   channel nobody may be reading. Sending image bytes down the same unbounded `mpsc` the event
   stream uses is the one thing this document knows costs memory it cannot bound.

**The write direction stays protocol-only.** There is no `POST /blob`, because a paste happens
once per image while a render happens once per view: the frame cost is paid a single time,
`MAX_FRAME_BYTES` already bounds it, and a second ingest path would mean two places that decide
what an acceptable image is (§2.4's header check) — the second-definition hazard that keeps the
projection out of SQL (server-crate.md §3). The asymmetry is deliberate and it is the cheap
direction of it.

**Two new external dependencies on `server`** — deliberate rows in `scripts/check_boundaries.py`'s
`EXTERNAL` map, whose whole discipline is that nothing slips in:

| Crate | Why not hand-rolled |
|---|---|
| `sha2` | A wrong hash is a wrong content address, i.e. silently serving the wrong image. This workspace hand-rolls a word-wrapper and a U+2028 escape; it should not hand-roll a cryptographic primitive. Non-cryptographic hashing was considered and rejected: a collision here serves someone else's screenshot. |
| `base64` | ~60 lines, and getting padding or the URL-safe alphabet wrong is a silent corruption at exactly the boundary this amendment exists to cross. Cheap to depend on, cheap to audit. |

Neither reaches `events` or `protocol`: `BlobHash` is an opaque string in both, and the base64 is
a `String` field on the wire. `EXTERNAL["server"]` goes from `{serde, serde_json, rusqlite}` to
`{serde, serde_json, rusqlite, sha2, base64}`.

### 2.5 The JSONL export — how it stays meaningful

`write_jsonl` writes one `Event` per line and nothing else (`crates/events/src/storage.rs:107-114`).
An export that names blobs it does not carry is not a portable session; it is a manifest.

**A note on which export.** [gateway-crate.md](gateway-crate.md) §9 (gui.md §8 stage 1, written
concurrently with this document) **removes `log/export`, `Response::Exported` and
`Capability::Export` from the wire**, on the grounds that the streamed export already exists and
is called `log/events`; `SessionStore::export_jsonl` survives as an in-process library function.
That ruling is not mine to make or unmake, and it does not change B5 — it changes who has to
obey it. There are now **two** producers of a jsonl export and they must produce the same file:

| Producer | Where | How it gets the bytes |
|---|---|---|
| `SessionStore::export_jsonl` | in-process (`cli`, tests, the replay runner) | reads the `blobs` table directly |
| A client paging `log/events` from `Seq(0)` | over the wire — gateway-crate.md §9.1's replacement | collects `ContentBlock::Image` hashes as it pages, then `blob/get`s each one |

> **Ruling B5: a jsonl export gains a blob prologue. Every blob line precedes every event line,
> in the same file. The format is the contract both producers write and `read_jsonl` reads.**

```
{"blob":{"hash":"9f2b…","mime":"image/png","width":1024,"height":640,"size":184320,"data":"iVBORw0…"}}
{"blob":{ … }}
{"seq":0,"session":"01JD…","at":1756…,"body":{"surface":{"type":"preamble", … }}}
{"seq":1, … }
```

- **Why one file.** "One file is the whole truth" is the property that makes copying a session
  safe (server-crate.md §6.1). A sidecar directory would make an export a manifest plus a
  directory the user has to remember to carry.
- **Why a prologue rather than inline.** `Event` is `#[serde(deny_unknown_fields)]`
  (events-crate.md §8.1); an `Image` line carrying an extra `bytes` member would fail to
  re-import. A blob line is a *different top-level shape*, so `Event`'s encoding is untouched and
  every existing export, and every `jq` recipe over one, still reads.
- **Why blobs first.** A streaming reader materializes the bytes before it meets a reference to
  them, so import needs no second pass and no deferred resolution. It also means the wire-side
  producer must page the whole log *before* it writes anything — which is fine, because it has to
  page the whole log to know which hashes to fetch.
- **How the reader tells them apart.** By **the presence of a `"blob"` key, checked before
  decoding** — the exact technique server-crate.md §5.1 prescribes for `ServerMessage`
  ("branch on the presence of a `method` key before decoding"; serde's `untagged` reports a
  useless "data did not match any variant"). An `Event` has no `blob` field and
  `deny_unknown_fields` would reject one, so the two shapes cannot collide.
- **Who writes it.** For the in-process producer: `server`. `events` gains exactly one function —
  `EventLog::referenced_blobs(&self) -> BTreeSet<BlobHash>`, which walks the log's
  `ContentBlock::Image` blocks (a `BTreeSet` so the prologue's order is deterministic) — and
  `SessionStore::export_jsonl` writes the prologue from the `blobs` table, then calls the
  **unchanged** `write_jsonl`. `events` still never touches a disk. The wire-side producer runs
  the same walk over the events it paged.
- **`read_jsonl`** learns the blob line and returns the decoded blobs alongside the `EventLog`,
  for the importer to store. Its signature widens; it is not on any hot path.

An export whose prologue is missing a hash the log references is a **`JsonlError::MissingBlob
{ line, hash }`** on import, not a silent hole — the same fail-loud stance as `SeqOutOfOrder`.

> **Ruling B5a: a client-side export of a session with images is not a pure paging loop.** It
> must issue one `blob/get` per distinct hash, which means an export can now fail for a reason
> paging alone never could (`-32008 UnknownBlob`). A client that cannot fetch a blob must fail
> the export loudly rather than write a file whose prologue is short — a jsonl that silently
> drops an image is worse than no jsonl, because it looks complete. This is the first real cost
> of gateway-crate.md §9's "the streamed export already exists" argument, and it is worth
> recording where that argument is made as well as here.

### 2.6 Per-dialect wire encoding

`providers` translates `ModelContext` into a dialect (providers-crate.md §2.3's layer cake; the
pure `shape()` phase). Both shaping tables gain a row — which is exactly what providers-crate.md
§9 limitation 4 predicted: *"No images. … When that changes, both shaping tables gain a row and
nothing else moves."* Nearly right. One thing else moves, and it is the interesting part.

**The boundary problem.** `ContentBlock::Image` carries a hash, not bytes. The bytes are in
SQLite, which `providers` must never touch (`ALLOWED["providers"] == {"events"}`). And
`ModelContext` cannot carry them either: `project()` is a pure function of an `EventLog`
(events-crate.md §6.1), and `events` opens no database.

> **Ruling B6: `shape()` gains a blob resolver parameter. `trait BlobSource { fn get(&self, hash:
> &BlobHash) -> Option<BlobBytes>; }` is defined in `events` beside `ContentBlock` — it is part
> of what an `Image` block *means* — implemented by `server::SessionStore`, and reaches
> `providers` the way a `ModelContext` does: as data `core` hands over.** `core::EventSink` gains
> `fn blobs(&self) -> &dyn BlobSource`, which is a `core`-defined seam a layer above implements,
> i.e. the direction §"Seams" already prescribes.

Shaping stays pure *relative to its inputs*: the resolver is an argument, like the context and
the params, and a fixture `BlobSource` makes the shaping tests as offline as they are today.

| Alternative | Verdict |
|---|---|
| `ModelContext` carries the bytes | **Rejected.** `project()` would need a database, and `ModelContext`'s "only `project()` can make one" property is closed-surface mechanism 5. |
| `core::ingredients` pre-resolves images into a side table it hands to `shape` | **Rejected, narrowly.** Same information flow with an extra hop and a second place that knows which blocks are images. It is the fallback if `EventSink` turns out to be the wrong place for `blobs()`. |
| `shape()` emits a placeholder; the transport substitutes | **Rejected.** `transport.rs` is dialect-agnostic by design (providers-crate.md §2.3) and the prefix witness (§4.4) is computed over the shaped body — substitution after the fact would make the cache digest describe a request that was never sent. |

**Anthropic** (`crates/providers/src/shape.rs:229-258`, `anthropic_content_blocks`) — one arm:

| `events::ContentBlock` | Anthropic |
|---|---|
| `Image { hash, mime, width, height }` | `{"type":"image","source":{"type":"base64","media_type": mime,"data": <base64 of the resolved bytes>}}`. Dimensions are **not** sent — Anthropic derives them. A hash the resolver cannot find is **dropped and counted** (below). |

Anthropic accepts image blocks inside `tool_result.content` as well as in user messages, so the
`ToolResult` path needs no special case.

**OpenAI-compatible** (`shape.rs:440-455` `openai_join_text`, and the message builder at
`shape.rs:483-564`) — and here the shape genuinely changes:

| Concern | Ruling |
|---|---|
| `user` message content | Becomes an **array of parts** — `[{"type":"text","text":…},{"type":"image_url","image_url":{"url":"data:<mime>;base64,<data>"}}]` — **only when the message actually contains an image.** With no image it stays the plain `String` it is today, byte for byte. Most local servers this dialect exists to reach (llama.cpp, vLLM, Ollama, LM Studio) accept only the string form; emitting the array unconditionally would break every one of them for a feature they were not asked for. |
| The coalescing merge at `shape.rs:494-504` | Today it reads `last_value["content"].as_str()` and joins with `"\n"`. It must handle string∥array: if either side is an array, the merged content is an array (text parts joined as today, image parts appended in surface order). This line is where the change actually bites. |
| `assistant` message content | Unchanged. Ruling B1 makes an assistant `Image` unreachable; if one ever appears in an imported log it is dropped and counted. |
| `tool` message content | A `{"role":"tool"}` message's `content` is a plain string with **no image representation at all**. An `Image` inside a `ToolResult` is therefore **dropped and counted** on this dialect. |
| `Thinking` precedent | This is the same asymmetry §4.1/§4.2 already ship for `Thinking` blocks, and it is handled the same way: drop, count, surface. |

**`ShapingDiagnostics` gains two counters** beside `thinking_dropped_unsigned` /
`thinking_dropped_unsupported` (`shape.rs:28-35`), and `is_clean()` / `detail()` grow to match:

```rust
/// `Image` blocks dropped because the target position cannot represent one — an OpenAI-compatible
/// `tool` message, or an assistant message (Ruling B1). Non-zero means a session with images
/// crossed dialects or was imported.
pub image_dropped_unsupported: u32,
/// `Image` blocks dropped because the `BlobSource` had no bytes for the hash. Non-zero means the
/// blob table and the log disagree — a copied `.db` missing rows, or a hand-edited jsonl import.
/// This one should always be zero and is worth an alert, not just a count.
pub image_dropped_unresolved: u32,
```

A silent divergence between what the log says is model-visible and what the wire carried is
exactly what providers-crate.md §4.1 refuses to allow, and `image_dropped_unresolved` is the
sharper of the two: it means the database is internally inconsistent.

**Cache note.** An image inside settled history is re-sent on every request as base64. On the
Anthropic path the rolling breakpoint (§4.1 marker 3) covers it once the message is outside the
current step, so it is paid once per session rather than once per turn. On the OpenAI path
caching is automatic and unaddressable, so it is paid per request. Recorded, not solved.

### 2.7 What breaks — every exhaustive `match` on `ContentBlock`

`ContentBlock` has no `#[non_exhaustive]` and no wildcard arms in production code, which is what
makes this list finite and this table a compile-error checklist. Verified by grep across
`crates/`, 2026-08-23.

**Production (`cargo build` fails until each is given an `Image` arm):**

| file:line | Function | What the `Image` arm does |
|---|---|---|
| `crates/events/src/content.rs:11-25` | the enum itself | the variant |
| `crates/core/src/eviction.rs:162-171` | `joined_text` | contributes no text (like `Thinking`) — an image is not evictable output |
| `crates/tools/src/tool.rs:191-202` | `view` | contributes no body text (like `Thinking`) |
| `crates/providers/src/shape.rs:229-258` | `anthropic_content_blocks` | §2.6's Anthropic row |
| `crates/providers/src/shape.rs:440-455` | `openai_join_text` | drop + `image_dropped_unsupported`; the array-form path lives in the message builder, not here |
| `crates/cli/src/render.rs:82-91` | `content_text` | `"[image 1024×640 image/png]"` — the REPL is a conformance tool (cli-crate.md §4.1); it names the block, it does not render it |
| `crates/tui/src/render.rs:291-300` | `content_text` | same |
| `crates/tui/src/render.rs:304-313` | `format_content_blocks` | `format!("image {mime} {width}x{height} {hash}")` — `/wire` mode shows the wire fact |
| `crates/tui/src/chat.rs:528-537` | `text_of` | contributes no text |
| `crates/tui/src/chat.rs:540-549` | `thinking_of` | contributes no text |

Ten rows: the variant itself, plus **nine exhaustive matches across five crates** — `core`,
`tools`, `providers`, `cli`, `tui`. Seven of the nine are a one-line arm; the two in `shape.rs`
are the actual work.

**Test-only exhaustive match** (fails the same way, fix in the same commit):

| file:line | Note |
|---|---|
| `crates/events/src/projection.rs:490-495` | `block_contains`, inside `#[cfg(test)]` |

**Not affected** — matches with a wildcard or `other =>` arm, and construction sites:
`crates/core/src/eviction.rs:673-676`, `crates/core/src/turn.rs:1355-1360`,
`crates/tui/src/app.rs:1600-1610`, `crates/tui/src/screens/session.rs:1265-1274`, and every
`ContentBlock::{Text,Thinking} { … }` constructor in `crates/providers/src/normalize/*.rs` and
the test-support modules. Ruling B1 is what keeps the normalizers out of this list.

**Also changed, without a compile error to force it** — the dangerous half of the list:

- `crates/tui/src/chat.rs`'s `ChatItem::{User,Assistant}` carry `text: String`
  (`chat.rs:115-124`), so an image-only message would render as an empty bubble. The chat
  projection needs an image affordance or an explicit placeholder; silence is the failure mode.
- `crates/server/src/store.rs`'s export path (§2.5).
- `crates/events/src/storage.rs`'s `read_jsonl`/`write_jsonl` (§2.5).

### 2.8 A provider that cannot accept an image

`Dialect` is closed (`Openai | Anthropic`, `core/src/ingredients.rs:79-86`) and both dialects
*define* an image encoding — but an arbitrary OpenAI-compatible **endpoint** (llama.cpp serving a
text-only model) will reject it.

> **Ruling B7: send it, and let the endpoint's rejection travel the ladder that already exists.**
> A 400 classifies as `ErrorClass::InvalidRequest` (providers-crate.md §5.6), which
> `core::recovery` already maps. No new failure mode, no new code path.

The alternative — an `images: bool` on `ProviderProfile`, refused at shape time with a clear
message — is a **per-endpoint quirks row**, and providers-crate.md §10 Q3 deliberately defers the
quirks config until local models are actually being run. Adding a one-off flag now would be the
first row of a config that does not exist yet.

The honest cost, recorded as [Q7](#9-open-questions): a user pastes a screenshot into a session
pointed at a text-only local model and gets a hard turn failure whose message comes from
llama.cpp. That is bad, and the fix is the quirks config, not a special case.

### 2.9 Amendments to `events-crate.md`, `server-crate.md`, `providers-crate.md`

**`events-crate.md` §3.1**, the "Neutral content" code block — replace with §2.2's enum, verbatim
including the doc comments, and add beneath it:

> `ContentBlock::Image` is a change *within* the payload of existing surface bodies, not a sixth
> `SurfaceEvent`: `VARIANTS` stays 5, `NAMES` is unchanged, and `kind()`/`op()` gain no arm. The
> bytes live in `server`'s `blobs` table; `events` holds the address and nothing else, for the
> same reason it holds no clock — every constructor must stay a pure function of its arguments.
> The block is embedded in **four** of the five surface bodies (`UserMessage`,
> `AssistantMessage`, `ToolResult` via `ToolOutcome::Ok`, and `Shadow` via `ShadowReplacement`)
> and in `JournalEvent::SteeringEnqueued`. See
> [protocol-amendments-gui.md](protocol-amendments-gui.md) §2.

**`events-crate.md` §4** — *(named here 2026-08-25, adversarial review; not in this list as
originally written)* add `SessionHidden` to the `JournalEvent` enum block, in the
session-lifecycle group beside `SessionEnded`, Ruling C1's block (§3.1, above) verbatim. This
list's own §8.2 entry, below, adds a comment line reading `JournalEvent::SessionHidden (§4)` —
a citation to *this document's* §4 that only resolves once the enum block there actually
contains the variant. The gap was harmless in practice: Task 11's Files line named
`crates/events/src/journal.rs` directly, so the code landed the variant correctly regardless of
what this amendment list said. But the list itself was one entry short of what it needed to be
for `events-crate.md` §4 to stay true, and Constraint 25 makes that this document's defect to
record, not Task 11's to silently absorb.

**`events-crate.md` §8.2** — `SCHEMA_VERSION`'s comment gains its second line:

> ```rust
> pub const SCHEMA_VERSION: u32 = 2;   // 0 -> 1: SyntheticReason::TruncatedBatch (§3.1)
>                                      // 1 -> 2: ContentBlock::Image (§3.1)
> ```

**`events-crate.md` §10 Q4 — replaced in full:**

> **Q4 — Image content blocks. → RULED 2026-08-23: added.**
> The original text weighed "none of the six v1 tools returns an image" against "adding a variant
> later is a `SCHEMA_VERSION` bump that invalidates existing logs", and concluded that *if image
> support is likely inside the pre-1.0 window, adding the variant now is cheaper than adding it
> later.* It was likely, and this is later: gui.md §7.2 rules `ContentBlock::Image { hash, mime,
> width, height }` with the bytes in a content-addressed `blobs` table in the same database.
> Image paste appears in 10 of 12 studied products; it is the first thing a terminal client never
> had to solve. The bump landed as predicted and cost exactly what this question said it would.
> Spec: [protocol-amendments-gui.md](protocol-amendments-gui.md) §2.

**`server-crate.md` §2.1** — add the `blobs` DDL of §2.3 with its four notes.
**`server-crate.md` §2.2** — the two-gate table gains a row noting that
`ContentBlock::Image` is the first change to bump both constants at once, and that this is the
design working, not a conflation.
**`server-crate.md` §5.3** — two rows: `blob/put` (`Blobs`, no session, served) and `blob/get`
(`Blobs`, no session, served).
**`server-crate.md` §10 Q7** (`ExportJsonl` writes a server-side path) — **conditional on
landing order.** [gateway-crate.md](gateway-crate.md) §9 removes `log/export` from the wire and
deletes Q7's subject; if that has landed, Q7 is already resolved there and this amendment adds
nothing. If it has not, Q7 gains:

> *(Amended 2026-08-23: the export is no longer only events — it carries a blob prologue
> (protocol-amendments-gui.md §2.5), so the bytes a client-supplied path receives now include
> image payloads. This does not change Q7's ruling and does not change gui.md §6.2's
> requirement that `log/export` be fixed **before** a listener ships; it raises what is at stake
> if it is not.)*

Either way, `SessionStore::export_jsonl` and `write_jsonl`/`read_jsonl` gain the prologue —
they survive gateway-crate.md §9 as in-process functions — so §2.5's ruling lands unchanged in
both worlds.

**`providers-crate.md` §4.1 and §4.2** — one row each in the content-block mapping tables (§2.6),
plus the OpenAI array-form ruling and the coalescing note.
**`providers-crate.md` §4.4** — `ShapingDiagnostics` gains the two counters.
**`providers-crate.md` §9 limitation 4 — replaced:**

> 4. ~~**No images.**~~ **Images, input-only** (amended 2026-08-23). `events::ContentBlock` gained
>    `Image { hash, mime, width, height }`; both shaping tables gained a row, and one thing else
>    moved that the original prediction missed — `shape()` takes a `BlobSource` resolver, because
>    the block carries a content address and this crate may not open a database. The
>    OpenAI-compatible `user` message switches to the array content form **only** when an image
>    is present, so text-only requests to local servers are byte-identical to before. The model
>    may see an image and may not emit one: `Delta` gained no variant and the normalizers are
>    untouched. protocol-amendments-gui.md §2.6.

---

## 3. Amendment C — `session/delete`

tui-crate.md §12 Q5 found the gap and refused to close it from a UI spec: *"destructive removal
of an append-only log is a decision about the event-sourcing philosophy (the log is the truth —
does truth get deleted?), not about UI convenience."* gui.md §7.4 answers: it does not.

> **The gui.md ruling, restated:** `session/delete` appends an event marking the session hidden;
> the row and its events are never removed. `session/list` excludes hidden sessions by default
> and can be asked for them.

### 3.1 The event

> **Ruling C1: a 29th `JournalEvent` variant, `SessionHidden`. Not a surface event, not a
> `Shadow`, and not a column-only fact.**

```rust
// crates/events/src/journal.rs, in the session-lifecycle group beside SessionEnded.
/// The operator removed this session from the default listing (`session/delete`). NOTHING is
/// deleted: the row, every event, `session/resume`, and `log/export` are all unchanged, and
/// `session/list` can be asked for hidden sessions explicitly. Deletion of the FILE remains
/// what it always was — the user's, with `rm` (gui.md §7.4).
SessionHidden,
```

| Alternative | Verdict |
|---|---|
| A sixth `SurfaceEvent` | **Rejected, and forbidden** (CLAUDE.md). Hiding a session changes nothing the model sees; it is bookkeeping, which is the definition of a journal event. |
| A `Shadow` | **Rejected.** `Shadow` is how content leaves the *model's* view, within one session. A hidden session's context is unchanged — resume it and the model sees exactly what it saw. |
| `sessions.hidden_at` alone, no event | **Rejected**, and it is what gui.md forbids: the log would stop being the record of what happened to the session. The column exists too (§3.3), as a denormalised cache, exactly as `last_turn` does. |
| Reuse `SessionEnded { reason: <new variant> }` | **Rejected.** Closing and hiding are orthogonal (§3.4), and folding them would make "delete" silently end a running session. |
| `SessionVisibilityChanged { hidden: bool }` | **Rejected.** A state-mutation event wearing an event costume. The log records what happened, and "the user deleted this" is what happened. |
| Ship `SessionHidden` **and** `SessionUnhidden` now | **Not chosen.** One variant is enough for the method gui.md named, and un-hide is purely additive later — see [Q4](#9-open-questions) for the exact shape it would take. A mistaken delete is already recoverable: the session is fully readable, resumable, exportable, and listable with `hidden: Only`. |

### 3.2 Where it may be appended, and by whom

`SessionStore::append` refuses a closed session (`crates/server/src/store.rs:744-746`,
`StoreError::SessionClosed`). The common case for `session/delete` is precisely a *closed*
session — an old one cluttering the picker.

> **Ruling C2: `SessionEnded` terminates the turn-bearing log, not the row. `SessionHidden` is
> the one event that may follow it, appended by a narrow store mutator, never by
> `SessionStore::append`.**

`SessionStore::append`'s closed guard stays exactly as it is — relaxing it would let a client
append arbitrary surface events after `SessionEnded`, which is what the guard exists to prevent.
`SessionStore::hide_session(&mut self, session) -> Result<Seq, StoreError>` is a separate mutator
that appends exactly one `SessionHidden`, commits it with `sessions.hidden_at` in the same
transaction, and does nothing else. Nothing in `validate()` objects: no `LogViolation` concerns
itself with what follows `SessionEnded`.

> **Ruling C3: `session/delete` loads the session on demand and restores its prior residency.**

This is the first method whose §5.3 residency cell is neither "yes" nor "no" but **"no — it loads
on demand"**, and it is worth the special case:

- Requiring residency would force a client to `session/resume` first — and `session/resume` runs
  **crash recovery** (server-crate.md §5.3), so deleting a session would first repair it. Making
  a delete mutate the log in a second, unrelated way is exactly the surprise `NotLoaded` exists
  to prevent.
- `SessionStore::load` (`store.rs:845`) is non-mutating: it reads rows through `append_event`,
  checks the tripwires, and appends nothing. `resume` is the one that repairs.
- Residency is observable protocol state (`SessionErrorKind::NotLoaded`), so a delete that
  silently made unrelated reads on that session start working would be a surprise in the other
  direction. `hide_session` evicts the session again if it was not resident before.

The cost, recorded honestly: a **structurally corrupt** session cannot be hidden, because `load`
rejects it at the offending row. That is the one session a user would most want out of their
picker. Workaround is gui.md §7.4's own: `rm`. See [Q5](#9-open-questions).

### 3.3 The method, the filter, and the summary

```rust
// Request
/// Hides a session from `session/list`'s default listing. A SOFT delete: appends
/// `SessionHidden`; the row and every event survive, and `session/resume` still works
/// (gui.md §7.4).
#[serde(rename = "session/delete")]
DeleteSession { session: SessionId },

/// Lists known sessions.
#[serde(rename = "session/list")]
ListSessions {
    limit: u32,
    cwd: Option<String>,
    /// Whether hidden sessions (`session/delete`) are listed.
    hidden: HiddenFilter,
},

/// Which sessions `session/list` returns, with respect to `session/delete`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HiddenFilter {
    /// The default listing: hidden sessions are omitted.
    Exclude,
    /// Everything, hidden and visible.
    Include,
    /// ONLY hidden sessions — a "recently deleted" view.
    Only,
}

// Response
/// Answers `session/delete`. Thin, per server-crate.md §6.4.7's precedent: the durable
/// evidence is the `SessionHidden` event on the stream.
SessionDeleted { session: SessionId, seq: Seq },
```

And `SessionSummary` gains one field:

```rust
/// Whether `session/delete` hid this session. Present on every summary, not only under
/// `HiddenFilter::Include`, so a client rendering a mixed list does not have to infer it from
/// which query it ran.
pub hidden: bool,
```

> **Ruling C4: a three-valued filter, not a boolean.** With `hidden: bool` and `limit: 20`, an
> `include`-style listing can return twenty visible sessions and zero hidden ones — the filter
> and the limit interact, and a "recently deleted" view becomes impossible without paging the
> whole table client-side. `Only` costs one enum variant and removes the interaction. `cwd:
> Option<String>` stays `Option` because absence there genuinely means "no filter"; here absence
> would have no third meaning, so the enum is honest and the `Option` would not be.

`ListSessions` gaining a required field is a breaking wire change for any client that omits it.
Pre-1.0 with no N-1 window (server-crate.md §5.2), that is the intended cost of the
`PROTOCOL_VERSION` bump, and both in-repo clients compile against the same constant.

**SQL.** `sessions` gains `hidden_at INTEGER` (NULL = visible), set in the same `UPDATE` as
`next_seq`/`updated_at`, inside `hide_session`'s one transaction. It is a denormalised cache for
exactly the reason `last_turn` is (server-crate.md §2.1): `session/list` is **SQL-only and serves
non-resident sessions** — that is the whole point of `NotLoaded` — so it cannot read the log to
find out, and `json_extract` over `events.body` would put event-vocabulary knowledge into SQL,
the second-definition hazard that keeps the projection out of SQL (§3). Load asserts the column
and the log agree, the same tripwire style as `next_seq`.

`list_sessions`'s two statements (`store.rs:616-629`) gain a `hidden_at IS NULL` /
`hidden_at IS NOT NULL` predicate — in the `WHERE`, not filtered in Rust after the fact, so
`LIMIT` counts the rows the client asked for.

**Already hidden → `-32001`.** Direct precedent: `close_session` on a closed session is
`StoreError::SessionClosed` → `ErrorData::Session { state: Closed }`. So:

```rust
pub enum SessionErrorKind {
    Unknown, Exists, Closed, Poisoned, NotLoaded,
    /// `session/delete` on a session already hidden. Mirrors `Closed` exactly: the request
    /// asked for a state transition that cannot happen, and idempotent success would claim an
    /// effect that did not occur (server-crate.md §6.4.4's stance).
    Hidden,
}
```

### 3.4 How this interacts with `session/close`

They are orthogonal, and all four combinations are legal:

| | visible | hidden |
|---|---|---|
| **open** | the working case | legal and odd: a live session the operator removed from their list. It still streams to anyone subscribed |
| **closed** | the common case — a finished session in the picker | what "delete" usually means |

> **Ruling C5: `session/delete` does not close, and `session/close` does not hide.** `close`
> appends `SessionEnded` and ends the session's life; `delete` appends `SessionHidden` and
> changes one listing's default. A client that wants both sends both, in that order. Making
> delete imply close would append a durable `SessionEnded { reason }` the operator never chose a
> reason for — and `SessionEndReason` has three, none of which means "the user tidied their
> picker".

Two consequences, stated so no one has to derive them:

- **Hiding does not unsubscribe.** A hidden session keeps streaming `stream/event` to every
  connection watching it. Hiding is a property of one listing, not of the session's liveness.
- **Hiding does not affect the projection.** `project()` is journal-blind (events-crate.md §6.1),
  and `SessionHidden` is a journal event, so resuming a hidden session gives the model bit-identical
  context. That is the property that makes this a *soft* delete rather than a euphemism.

### 3.5 Amendment to `tui-crate.md` §12 Q5 — replaced in full

> **Q5 — The picker wants `session/delete`, and the protocol has no such method. → RULED
> 2026-08-23: soft delete.** This spec was right to refuse the question — the answer needed an
> event-sourcing decision, not a UI one — and right to record it rather than bolt a method on.
> gui.md §7.4 supplies the decision: **the log is the truth, and truth does not get deleted.**
> `session/delete` appends a `JournalEvent::SessionHidden`; the row, every event,
> `session/resume`, `log/context` and `log/export` are all unchanged; `session/list` takes a
> `HiddenFilter { Exclude | Include | Only }` and excludes hidden sessions by default.
> Deletion of the *file* remains the user's, with `rm`. Two prior measurements stand as recorded:
> the picker shipped with `c` close and no delete affordance (Task 10, 2026-08-21) and the
> layer-2 suite never wanted one — so this closes a gap the TUI *found*, for a client that
> actually feels it, which is what §11's measurement discipline was for. The TUI's picker gains
> the affordance when it wants it; nothing here obliges it to. Spec:
> [protocol-amendments-gui.md](protocol-amendments-gui.md) §3.

---

## 4. Amendment D — `models/list`

tui-crate.md §12 Q6: the roster travels as `RunOptions.models` — in-process data `cli` builds
from `AgentConfig` (`crates/cli/src/main.rs:413-430`, `model_roster`) and hands to `tui::run`
(`crates/tui/src/lib.rs:63-73`) — so a client on the far end of a socket cannot know which
`[models.<name>]` profiles the server's config holds. Its roster is honestly empty
(tui-crate.md §5.7), never fabricated. gui.md §7.1 pre-registers the fix.

### 4.1 Method, or a field on `initialize`?

> **Ruling D1: a method, `models/list`. Not a field on `initialize`'s capabilities payload.**

Two reasons, the second decisive:

1. **`Capabilities` is version-scoped; a roster is deployment-scoped.** The served /
   not_yet_served split answers "what does this *protocol version* define and this *build*
   serve" — it is a closed enum with a census, and which split is advertised is decided by *how
   the `Server` was constructed* (server-crate.md §6.4.6). A model roster is none of those
   things: it is read from a config file, or synthesized by discovery, and it changes with
   `--config`, not with the build.
2. **`initialize` happens before the client has a capability answer, so nothing riding on it can
   be capability-gated.** CLAUDE.md's rule, learned the hard way (tui-crate.md §10, 2026-08-22):
   *capability gating binds BOTH directions — a client must not act on an inbound push whose
   capability was never advertised.* A roster on the `initialized` response would be the one
   payload in the protocol that arrives ungated, and a client would have to trust it because it
   has nothing yet to check it against. That is precisely the hole the inbound-gating review
   found in `approval/request`, reintroduced at the handshake where it cannot be closed.

| Alternative | Verdict |
|---|---|
| `Response::Initialized { …, models: Vec<ModelProfileView> }` | **Rejected**, per the two reasons above. It does save one round trip on the entry path (`initialize` → `models/list` → `session/create`), which is real and is the only thing it has going for it. |
| A `stream/models` notification pushed on config change | **Rejected.** The config is loaded once, at startup, by `cli` (`load_config` → `server_for`); there is no reload path to push from, and inventing one to justify a notification is backwards. |
| No method; a client sends `session/create { model: "" }` and takes the default | **Rejected.** It works for the *default*, which is what the TUI's entry path already does — and it is exactly why the gap went unmeasured for so long. It cannot answer "what else could I have picked", which is the whole of `/model`. |

### 4.2 The shape

```rust
// Request — no parameters. The roster is a property of the server, not of anything the client
// holds. An empty struct rather than a unit variant so `params` is `{}` and not absent, matching
// every other adjacently-tagged method.
#[serde(rename = "models/list")]
ListModels {},

// Response
/// Answers `models/list`. **The FIRST entry is the default** — the `[provider]` profile a
/// session created with an empty model string resolves to (provider-wiring.md §3.8 rule 1).
/// There is deliberately no `default` field and no `is_default` flag: two sources for one fact
/// is how a superseded tool result came to disagree with what it replaced (`ShadowReplacement`'s
/// doc comment, events/src/surface.rs). Order is the answer; a client that re-sorts loses it,
/// and that is the client's decision to make knowingly.
Models { models: Vec<ModelProfileView> },

/// One selectable model profile, as the server's configuration holds it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct ModelProfileView {
    /// THE SELECTION KEY: exactly what `session/create { model }` accepts, and what
    /// `SessionSummary::model` will read back. The default profile's key is its own model tag;
    /// a named profile's key is its `[models.<name>]` table name (provider-wiring.md §3.8).
    pub name: String,
    /// The exact model tag the endpoint is sent — shown for disambiguation when two profiles
    /// point at the same family.
    pub model_tag: String,
    /// The wire dialect: `"openai"` or `"anthropic"`.
    pub dialect: String,
    /// Origin only, e.g. `"http://127.0.0.1:11434"`.
    pub base_url: String,
}
```

> **Ruling D2: `ModelProfileView` carries the parts, never a rendered label.** `tui::ModelChoice`
> today carries `endpoint: String`, a cosmetic `"openai · 127.0.0.1:11434"` built by `cli`
> (`main.rs:435-445`). A server must not decide a client's presentation string — a browser and a
> ratatui pane want different ones, and the day one of them wants the host alone it should not
> need a protocol change. Send `dialect` and `base_url`; let each client build its own label.

> **Ruling D3: `api_key` NEVER crosses this seam.** `ProviderProfile` (`core/src/ingredients.rs:
> 50-73`) carries the credential, and a `#[derive(Serialize)]` on it — or a `ModelProfileView`
> built by struct update — would hand every attached client the user's Anthropic key. Under
> gui.md §3.1's listener that is a key on a socket. `ModelProfileView` is therefore a **hand-built
> DTO with four named fields and no `From<ProviderProfile>` impl**, so adding a field to
> `ProviderProfile` can never widen this response by accident. Tripwire, named now so it is
> written: `models_list_never_carries_a_credential` — serialize a roster whose profiles all
> carry a distinctive fake key, assert the JSON does not contain it.

### 4.3 Where the server gets it

`Server` already holds `ingredients: Box<dyn AgentIngredients>` (`dispatch.rs:274`), which in
production is `LiveIngredients { config: AgentConfig }` (`dispatch.rs:225-227`). The trait gains
one method:

```rust
pub trait AgentIngredients: Send + Sync {
    fn build(&self, cwd: &Path, model: &str) -> Result<(…), String>;

    /// The model roster this build can serve, **default first** (provider-wiring.md §3.8's
    /// resolution order, rendered). Empty when no provider is configured — the honest empty
    /// state (tui-crate.md §5.7), never a fabricated list.
    fn roster(&self) -> Vec<ModelProfileView>;
}
```

- `NoProvidersConfigured::roster()` → `vec![]`. A build where every `turn/submit` fails loudly
  advertises an empty roster and a client renders the no-provider notice — the same honesty
  mechanism as `Enforcement::Unenforced`.
- `LiveIngredients::roster()` → the default `[provider]` profile first, then `config.models` in
  `BTreeMap` order (deterministic by construction —
  `core/src/ingredients.rs:35-41` chose `BTreeMap` for exactly this).
- `EchoIngredients::roster()` → one entry, so `crates/cli`'s integration tests can exercise the
  method without naming a `core` type.

**And `cli::model_roster` is deleted.** That function (`main.rs:405-430`) and
`RunOptions.models` / `tui::ModelChoice` (`tui/src/lib.rs:45-73`) exist only because the protocol
could not answer the question. With `models/list`, the TUI asks the server like every other
client, and one less thing travels as in-process plumbing. `endpoint_label`
(`main.rs:435-445`) moves into `tui` — it is presentation, and Ruling D2 says presentation is the
client's.

### 4.4 What the roster is *for*, given a session's model is fixed at creation

design.md 2.7 and CLAUDE.md: exactly one `Preamble` per session, authored at session start, and
the model is part of what that cache prefix was built against. tui-crate.md §5.8 Ruling 3 follows
from it — **`/model` starts a new session**, because the alternatives are rewriting history or
appending a second `Preamble`, and both are forbidden.

> **Ruling D4: the roster is a creation-time menu and a display dictionary. It is never a
> control.** `models/list` has no session parameter, no effect, and no counterpart that changes
> anything. It is `session/create`'s `model` parameter, documented and served.

Three concrete uses, all of them pre-creation or presentational:

1. **Making `session/create { model }` answerable.** `build_agent_parts` hard-errors on an
   unresolvable model (provider-wiring.md §3.8: *"anything else → a hard error naming the
   requested model and listing the configured choices"*), and that error surfaces as `-32005` at
   **`turn/submit`** — one method too late, after a session already exists and can never run a
   turn. The roster moves the failure to before creation, where the user is still choosing.
2. **`/model` and its equivalents.** The picker's contents, and the check that
   `/model <name>` names something real before a session is created for it (tui-crate.md §5.8
   Ruling 2: an unknown name is a *local* error listing the roster; nothing is sent).
3. **Rendering an existing session's model.** `SessionSummary::model` is a selection key, not a
   label; the roster maps it to a tag and an endpoint so a status bar can say something true
   (tui-crate.md §5.8 Ruling 4).

> **Ruling D5: a resumed session may name a model the roster no longer contains, and the client
> renders the raw string.** The config can change between sessions; the log cannot. A client that
> substituted "unknown" would be hiding what the session actually ran under, which is the one
> thing `SessionSummary::model` exists to report. `turn/submit` on such a session fails at
> `build_agent_parts` with a message naming the configured choices — which is the honest outcome,
> and the reason that error message was specified to list them.

### 4.5 Amendment to `tui-crate.md` §12 Q6 — replaced in full

> **Q6 — Remote (`serve`-driven) clients have no model roster. → RULED 2026-08-23:
> `models/list`.** The restraint was right: what a server advertises about its configuration is a
> protocol ruling, not a UI one. gui.md §7.1 makes it, and
> [protocol-amendments-gui.md](protocol-amendments-gui.md) §4 specifies it — a `models/list`
> method under a new `Models` capability, returning `Vec<ModelProfileView { name, model_tag,
> dialect, base_url }>` with the default first and **never** an `api_key`. It is a method rather
> than an `initialize` field for a reason this spec's own §10 supplied: capability gating binds
> both directions, and nothing riding on the handshake can be gated. **§5.8 Ruling 1 is amended
> with it:** the roster no longer reaches the TUI as `RunOptions.models` in-process data — the
> TUI asks the server, like every other client, and `cli::model_roster`, `RunOptions.models` and
> `ModelChoice` retire. `endpoint_label` moves here, because the rendered label is the client's.
> Everything §5.8 rules about the *surface* — overlay picker, `/model <name>` direct, new-session
> switch, roster name in the status bar, honest empty state — is unchanged.

---

## 5. Capability audit

`crates/protocol/src/rpc.rs:201-297` defines nine capabilities and two split values,
`v1_without_loop` and `v1_with_controls`. *(Amended 2026-09-04, server-collapse-plan.md Task
2: no longer "chosen by constructor" — every constructor (`Server::new`,
`Server::with_ingredients`, and the now-deleted `Server::with_controls` folded into both)
produces `v1_with_controls`, which is therefore every production build unconditionally,
`cli::server_for` (`main.rs:221-227`) included. `v1_without_loop` survives only as a value a
caller hand-builds afterward via the `Server::set_capabilities` test seam —
`scripted_daemon --echo` is the one production example.)* The gate is one uniform path, before
routing, off `Request::capability()` (`dispatch.rs:462-467`).

### 5.1 Where each new method lands

*(The `v1_without_loop` column below describes the value, not a real build any more —
amended 2026-09-04, same note as §5's opening paragraph.)*

| New method / push | Capability | `v1_without_loop` | `v1_with_controls` | New? |
|---|---|---|---|---|
| `approval/resolved` *(notification)* | `Approvals` | `not_yet_served` | **served** | no |
| `session/delete` | `Sessions` | **served** | **served** | no |
| `session/list { hidden }` | `Sessions` | **served** | **served** | no (shape change only) |
| `blob/put` | **`Blobs`** | **served** | **served** | **yes** |
| `blob/get` | **`Blobs`** | **served** | **served** | **yes** |
| `models/list` | **`Models`** | **served** | **served** | **yes** |

`Compaction` remains `not_yet_served` in both, blocked on server-crate.md §4.2a. Nothing here
changes that.

### 5.2 Why two new capabilities and not zero

**`Models`.** No existing family fits: it is not `Sessions` (it names none, and it is asked
*before* one exists), not `TurnExecution`, not `Projection`. The tempting alternative is
`Request::capability() -> None`, which the enum permits — but `None` is reserved for
`initialize`, the one method that runs *before* capability negotiation exists. Widening that hole
to a second method makes "every method is gated" false, and the gate's value is that it is
uniform.

**`Blobs`, covering both `blob/put` and `blob/get`.** Splitting them across `Append` (a write)
and `EventStream` (a read) would spread one client-facing affordance — *paste an image* — across
two capability checks, so a client could not grey out one button with one test. One capability
per affordance.

Both are `served` in both splits: neither depends on the control inbox, and a build with the
`blobs` table (i.e. any build, since `DB_SCHEMA_VERSION` fails closed) can serve them. A
capability that is always served is not decoration here — it is what lets a *future* build
honestly decline, and it is what a client greys out against.

### 5.3 Both directions — the rule learned the hard way

CLAUDE.md, via tui-crate.md §10 (2026-08-22): a client must not act on an inbound push whose
capability was never advertised. The review that found this caught a server which never
advertised `Approvals` being able to push an `approval/request` and drive a modal that harvested
the keystroke answering it (`crates/tui/src/app.rs:962-976`,
`an_unadvertised_approval_request_is_refused_and_never_prompts`).

Two inbound pushes are added or widened here, and both are bound:

| Inbound | Gated by | Client behaviour when unadvertised |
|---|---|---|
| `approval/resolved` | `Approvals` | Refuse with a banner and change no dialog state — mirroring the existing refusal exactly. A server that never advertised `Approvals` has no business dismissing a prompt this client is showing, any more than it had business opening one. Test: `an_unadvertised_approval_resolved_is_refused_and_dismisses_nothing`. |
| `stream/event` carrying a `ContentBlock::Image` | `EventStream` for the event; **`Blobs` for the block** | Render an inert placeholder and **never call `blob/get`**. The event itself is legitimate — it arrived under a served capability — but acting on the block means issuing a request the server did not advertise. Test: `an_image_block_without_the_blobs_capability_renders_a_placeholder_and_fetches_nothing`. |

The second is the interesting one: it is the first case where the gate binds a *field inside* an
advertised push rather than the push itself. Stated as a rule so it generalizes: **the capability
that gates an affordance gates every inbound datum whose only use is that affordance.**

### 5.4 Census

`Request::METHODS` (`crates/protocol/src/request.rs`) gains `"session/delete"`, `"blob/put"`,
`"blob/get"`, `"models/list"` — ~~seventeen entries become twenty-one~~ **and the census reads
20, not 21, as built**: this arithmetic did not account for gui.md §8 item 1, where
gateway-crate.md §9 *deleted* `log/export` from the wire. 17 − 1 + 4 = 20. `methods_census` keeps
them honest either way, which is why the miscount was a doc error and never a code one.
*(Corrected 2026-08-30; the web client's own partition over all 20 is web-client.md §10.4.)*

`Notification` has **no census constant today**, and gains one:

```rust
impl Notification {
    /// Every notification method this protocol version defines, in declaration order.
    /// Hand-maintained and pinned by `notification_methods_census` — the same discipline as
    /// `Request::METHODS` and `SurfaceEvent::NAMES`. It exists now because notifications are
    /// about to be decoded by a second client in a second language (gui.md §4.2's `ts-rs`
    /// drift test), and a list nothing checks is a list that drifts.
    pub const METHODS: &'static [&'static str] =
        &["stream/event", "approval/request", "approval/resolved"];
}
```

---

## 6. `PROTOCOL_VERSION` / `SCHEMA_VERSION` accounting

Three constants, all fail-closed, none with an N-1 window:

| Constant | Value today | Guards | Checked | Cost of a bump |
|---|---|---|---|---|
| `protocol::PROTOCOL_VERSION` (`protocol/src/lib.rs:37`) | **2** *(→ 3 when [gateway-crate.md](gateway-crate.md) §9 lands and removes `log/export`; → 10 as of batch G3, §9's Q14 — `Response::Initialized.build_id`)* | the wire vocabulary | per connection, at `initialize` | a mismatched client is refused. Both in-repo clients compile against the constant, so in-repo cost is zero |
| `events::SCHEMA_VERSION` (`events/src/lib.rs:42`) | **1** | the event vocabulary | **per session, on load** | every existing session becomes unreadable |
| `server::DB_SCHEMA_VERSION` (`server/src/schema.rs:14`) | **1** | the SQL shape | **per database, on open** | the entire database is refused — strictly worse than the above |

### 6.1 Which amendment bumps what

| Amendment | `PROTOCOL_VERSION` | `SCHEMA_VERSION` | `DB_SCHEMA_VERSION` |
|---|---|---|---|
| **A** multi-client | **yes** — `Notification::ApprovalResolved` | no — the event vocabulary is untouched | no |
| **B** image | **yes (×2, amended: actual landing order differed)** — `ContentBlock::Image` riding inside every `EventBody` on the wire landed in Task 11's shared commit with C's event-vocabulary half; `blob/put`, `blob/get`, `Capability::Blobs`, `Response::BlobStored`/`Blob`, `ErrorData::UnknownBlob` landed separately, later, in Task 15 — two `PROTOCOL_VERSION` bumps for one amendment letter, not the one this row implies | **yes** — a `ContentBlock` variant | **yes** — the `blobs` table |
| **C** delete | **yes (×3, amended: actual landing order differed)** — `JournalEvent::SessionHidden` landed in Task 11's shared commit with B's event-vocabulary half; `SessionSummary.hidden`/`HiddenFilter` landed separately in Task 12; `session/delete`, `Response::SessionDeleted`, `SessionErrorKind::Hidden`, `ListSessions.hidden` landed separately again in Task 18 — three `PROTOCOL_VERSION` bumps for one amendment letter | **yes** — `JournalEvent::SessionHidden` | **yes** — `sessions.hidden_at` |
| **D** models | **yes** — `models/list`, `Response::Models`, `ModelProfileView`, `Capability::Models` | no | no |

*(Amended 2026-08-29, Task 20 — the version-cost measurement this section predicted, checked
against the real constants: `PROTOCOL_VERSION` landed at **9**, not the 7 this table's
one-bump-per-letter shape implies (2, plus one bump per amendment × 4 = 6, landing at 8 — the
table itself undercounts by one even on its own terms, since it never states the starting value
of 2 explicitly; measured against the real history in `protocol/src/lib.rs`'s own bump log, the
actual count is 7 bumps from 2, landing at 9). `SCHEMA_VERSION` and `DB_SCHEMA_VERSION` each
landed at exactly **2**, matching this table's two-yes-rows-become-one-bump prediction (§6.2)
precisely — the batching ruling held. See docs/experiments/README.md's GUI row for the full
accounting.)*

Note that A bumps `PROTOCOL_VERSION` for a *single additive notification*. That is the
constant's own rule — "bumped on ANY change to the protocol vocabulary" — and this repo has
already recorded once (`protocol/src/lib.rs:25-29`) that skipping a bump for an additive change
was wrong. It is also substantively right here: a v2 client that ignores `approval/resolved`
leaves a dismissed dialog on screen forever.

### 6.2 Can they be batched?

> **Ruling: `PROTOCOL_VERSION` bumps by exactly one per commit that changes the vocabulary, and
> is never bumped ahead of a change.** A bump that covers a delta landing in a later commit is a
> lie for the interval between them — the handshake would claim a vocabulary the server does not
> yet speak. The in-repo cost of four bumps is literally zero (both clients recompile against the
> constant), so there is nothing to buy by batching.

**The accounting is relative, not absolute, and deliberately so.** This document does not name
the number each amendment lands on, because it is not the only thing in flight:
[gateway-crate.md](gateway-crate.md) §9.3 takes it 2 → 3 at gui.md §8 stage 1, before any of
these four. Each amendment here adds one to whatever it finds. The rule that each commit bumps
by one is what makes that composable without anyone having to reserve numbers in advance.

*Amended 2026-09-01, diffs-plan.md Amendment 4. Two later accountings compose onto this one under
the same rule and are not folded into the table above: gateway-crate.md §9.3's 2 → 3, which this
section already names, and [diffs.md](diffs.md) §7's `SCHEMA_VERSION` 2 → 3 plus
`PROTOCOL_VERSION` 10 → 12 (gui.md §8 item 9). The latter is the first change since this document
to bump `SCHEMA_VERSION`, the second consecutive **additive** bump — which is what keeps Q11's
ungated `log/events` / `stream/subscribe` gap harmless for one more change, and no longer than
that.*

*A third accounting composes onto this one under the same rule:
[compaction.md](compaction.md) §7's `PROTOCOL_VERSION` current+1 with **`SCHEMA_VERSION`
unchanged** — the first amendment since this document to change the wire without touching the
event vocabulary at all, which is what keeps Q11's ungated `log/events` / `stream/subscribe`
gap exactly where it was rather than one bump closer to biting.*

*(Applied 2026-09-02, compaction-plan.md Amendment 10. Measured rather than asserted: one bump,
in one commit, for a change with no separable halves — `Request::Compact`'s two fields becoming
`Option`, `Response::Compacted` plus its two supporting enums arriving, and
`Capability::Compaction` moving into `served` are meaningless apart, so §6.2's per-commit rule
fired exactly once. `events::SCHEMA_VERSION` and `server::DB_SCHEMA_VERSION` both moved by
zero.)*

> **Ruling: `SCHEMA_VERSION` and `DB_SCHEMA_VERSION` may be batched only by landing B and C in
> one commit, and that is worth considering.** They are the only two amendments that touch either
> constant, they touch disjoint parts of both (a `ContentBlock` variant and a new table vs. a
> `JournalEvent` variant and a new column), and gui.md §8 already places them adjacently at
> stages 6 and 7. The reason to consider it is not tidiness: **each `SCHEMA_VERSION` bump makes
> every existing session unreadable and each `DB_SCHEMA_VERSION` bump destroys the whole local
> database.** Landing them separately costs a developer their working sessions twice instead of
> once, for no benefit. Merging two adjacent §8 stages is within §8's own "roughly, and each
> stage is separately mergeable" — it merges, it does not reorder.

If they land separately, the sequence is `SCHEMA_VERSION` 1 → 2 → 3 and `DB_SCHEMA_VERSION`
1 → 2 → 3, with each constant's comment carrying its own line, as `SCHEMA_VERSION`'s already does.

**Corrected 2026-08-25 (adversarial review).** "Makes every existing session unreadable"
overstates what a `SCHEMA_VERSION` bump does to a pre-bump session. Measured against a real v1
database built at `c0b47ae` and opened with a HEAD binary (`SCHEMA_VERSION` 2):

| Path | Actual |
|---|---|
| `session/list` | works |
| `session/resume` (open session) | `-32002 … found 1, expected 2` |
| `session/resume` (**closed** session) | `-32001 session closed` — the closed check runs first, so the stated `-32002` is **not** what the common case (an old, closed session) actually sees |
| `log/context`, `log/eventsBySeq`, `turn/submit`, `session/close` | fail closed |
| **`log/events`** | **returns v1 bodies — no gate, no signal** |
| **`stream/subscribe`** | **succeeds and replays every v1 event as `stream/event`** |

No panic, no corruption, no half-migration — the safety property this ruling actually rests on
holds. But "unreadable" is the wrong word for `log/events` and `stream/subscribe`: a schema-2
client is handed schema-1 bodies over both, with no version signal at all, while
`Response::Initialized.schema_version` says 2. Harmless today, because Task 11's only delta is
additive (a new `ContentBlock` variant, a new `JournalEvent` variant) — a v1 body decodes fine
under v2 types. The first **non-additive** `SCHEMA_VERSION` bump turns this into a silent
misread on those two paths rather than a refusal. Whether to gate them is not ruled here — see
[Q11](#9-open-questions).

---

## 7. Order of landing

*(Amended 2026-08-29, Task 20, plan Amendment 5 — the list and stage numbers below were
pre-amendment; gui.md §8 was amended the same day this document was first written and now
carries its own renumbering table, with the ruling that citing plans and specs "correct their
own citations as they go" rather than gui.md renumbering everything downstream. This is that
correction.)*

gui.md §8 orders the work, current numbering: **1** gateway, **2** multi-client, **3**
`models/list` + workspace root, **4** `ts-rs` codegen, **5** web client, **6** TUI
discover-or-start, **7** `ContentBlock::Image`, **8** `session/delete`, **9** diffs, **10**
Electron. The four amendments here are stages **2, 3, 7 and 8**.

> **Ruling: all four are independent. None blocks another, and none needs another to be
> testable.** A, C and D touch disjoint code. B touches the closed surface, but nothing in A, C
> or D reads `ContentBlock`.

Three couplings that are real but soft:

1. **A reshapes `Inbound` and `transport::serve`'s connection plumbing** (§1.3), which every
   integration test harness in `crates/server/tests/` and `crates/tui/tests/` builds on. Landing
   A first means that scaffolding is rewritten once. Landing it last means B, C and D's tests are
   written against a shape that then changes. gui.md §8 already puts it at stage 2; this is a
   second reason.
2. **B and C should share a commit** — §6.2's version argument. This merges two adjacent §8
   stages; it reorders nothing.
3. **A does not need the gateway** (§8 stage 1) to land or to be tested. Two `serve` calls over
   two pipe pairs against one `Server`, in one `std::thread::scope`, exercise every ruling in
   §1 — fan-out, broadcast, first-answer-wins, `resolved`, pending-approval-on-attach, and
   eviction. **The gateway should land against a protocol that already fans out**, rather than
   being the thing that discovers it does not. That is a preference about §8's stages 1 and 2,
   not a dependency, and gui.md §8 says "roughly".

   The dependency that *does* run the other way is small and one-directional:
   [gateway-crate.md](gateway-crate.md) §2.3 ships a one-connection-at-a-time refusal (WebSocket
   close `1013`, naming stage 2 as the thing that removes the limit) and §2.3's own cost note
   says *"stage 1 cannot serve the browser and the TUI at once."* **Landing A deletes that
   refusal** — the `AtomicBool` busy flag and its `1013` path — which is a deletion in
   `gateway`, not a change to it. Nothing in A requires the gateway to exist first; the gateway
   requires A to exist before its own §2.3 stops being true.

*(Amended 2026-08-23 — protocol-amendments-gui-plan.md Amendment 7: the paragraph below
originally said codegen "should land after whichever of these four lands last," which
contradicts gui.md §8's own amended ordering — codegen is stage 4 there, and two of the four
amendments here (image at stage 7, `session/delete` at stage 8) land AFTER it. Replaced with
the ruling gui.md §8's own "Codegen ordering" note already lands: codegen happens once, early,
and is regenerated as this document's changes land, not deferred until they are all done.)*

*(Completed 2026-08-30, web-client-plan.md Amendment 6 — the mechanical half of that amendment
was already fixed by the 2026-08-29 correction above; this is the substantive half it also
asked for.)*

One thing interacts with this document: **gui.md §8's `ts-rs` codegen (item 4) lands after
Amendments A and D (items 2 and 3) and before B and C (items 7 and 8)**, which is what the
amended §8 order already produces. That is correct rather than merely tolerable: the drift test
turns a later protocol change into a mechanical regeneration with a reviewable diff, so
committing bindings before B and C is the mechanism working, not a skew accumulating. What must
not happen is a *protocol* change landing without the regeneration in the same commit — and
`cargo test --workspace` is what refuses that. *(Item numbers here resolve through gui.md §8's
renumbering table.)*

Stage 4's `ts-rs` codegen commits TypeScript for a protocol that this plan changes **twice
more** (stages 7 and 8), so the drift test must be written to make a regeneration a
one-command, reviewed change rather than a manual sync — that is the drift test's job and it is
the reason gui.md §4.2 committed the output. Stage 5's web client pins `PROTOCOL_VERSION` and
will be refused at `initialize` by any daemon built after stages 7 or 8 until its bindings are
regenerated; that refusal is the mechanism working.

*Observed, 2026-08-30: it worked in both directions and neither cost a redesign.*
`PROTOCOL_VERSION` reached **9** by the time the web client shipped, and the client never wrote
the number down — it pins it from the generated `kinds.ts`, so every bump was a regeneration
with a reviewable diff. B and C both landed **before** item 5 rather than after it, so the
"refused at `initialize` until regenerated" path was exercised by the codegen's own drift test
rather than by a browser; `ContentBlock::Image` arriving early meant the client shipped a
three-variant total record on day one instead of being broken by the third variant later
(web-client.md §11.3).

---

## 8. Objections

Two, both to gui.md, both continued past rather than argued about.

**O1 — gui.md §7.2 says `ContentBlock` "is embedded in three of the five closed-surface bodies".
It is four.** `UserMessage.content`, `AssistantMessage.content`, `ToolResult` via
`ToolOutcome::Ok { content }`, **and `Shadow` via `ShadowReplacement::{User,ToolResult}
{ content }`** — plus `JournalEvent::SteeringEnqueued { content }` off the surface. The
undercount matters because the fourth is `Shadow`, the one body whose payload is a *rewrite of
what the model sees*: nothing structurally prevents a compaction summary or an eviction preview
from carrying an image. Ruling B2 forbids it by convention and a test rather than by type, which
is a weaker guarantee than the rest of the closed surface enjoys, and it is weaker *because* the
count was three when the ruling was written. Recorded; the ruling stands.

**O2 — gui.md §5.4 undersells what pending-approval-on-attach costs.** "`controls.rs:88-125`
holds at most one pending approval, which makes this cheap" is true about the *registry* and
false about the *delivery*: with §6.4.4's rule that non-control frames defer, a connection that
attaches mid-approval cannot even complete `initialize`, let alone subscribe, so there is nothing
to deliver the prompt *to*. Making §5.4 reachable therefore requires §1.4 — promoting two frames
to the seams and sharing the store and the subscription set through an `Rc<RefCell<_>>` for the
turn's duration. That is the single most invasive change in this document, and it is invisible in
gui.md's framing. It does not change the decision (the alternative is re-shipping
`CHANGELOG.md:371`), but "cheap" it is not. Recorded; the ruling stands.

---

## 9. Open questions

Genuinely contestable, flagged rather than silently decided.

**Q1 — Does the emit sink still belong as a parameter once there are N connections?**
`handle_emit(from, msg, emit)` now carries the connection twice: once as `from`, once implicitly
as whichever `Sender` `emit` closes over. Nothing enforces that they agree, and a caller that
passed the wrong pair would send one connection's response to another. The type-level fix is an
`Emit<'_>` newtype pairing a `ConnectionId` with its sink, constructible only from a
`Connections` entry. I did not specify it because it would change `handle`'s three-line collector
(§6.4.1) into something with a constructor, and §6.4.1's rejected-alternatives table is explicit
that the signature is the documentation. Worth revisiting the first time the pair is mismatched
in review.

**Q2 — Should a turn survive every client leaving?** §1.8 rules that an empty connection set
aborts the turn at the next boundary, which preserves `serve_stdio`'s behaviour exactly and is the
minimal change. But a per-project daemon (gui.md §3.2) that abandons a turn because the browser
tab closed is arguably the wrong product: the whole reason the daemon owns the log is that the
log outlives the client. The counter-argument is a pending approval nobody can answer, which
would sit for `APPROVAL_TIMEOUT` — thirty minutes — before failing closed. Owned by
`gateway-crate.md`, because the answer depends on the daemon's own lifecycle (does it exit when
idle? after how long?), which this document does not specify.

**Q3 — "Everything else defers" versus a five-minute turn.** §1.4 promotes `initialize` and
`stream/subscribe` to the turn's seams; everything else still waits. So a client that attaches
mid-turn can watch, and can answer an approval, but cannot list sessions, resume a *different*
session, or create one until the turn ends. With gui.md §3.6's one-turn-at-a-time-server-wide
ruling, that is a multi-minute freeze of every other client's non-watching functionality. The
honest fix is serving any frame from a connection with no running turn, which needs re-entrancy
through `&mut Server` and therefore a restructuring of `Server::route`. gui.md §9 Q4 already asks
whether §3.6 survives contact; this is the same question arriving from the protocol side, and the
two should be answered together.

**Q4 — Un-hiding.** §3.1 ships `SessionHidden` and no inverse. The additive shape is a second
journal variant `SessionUnhidden`, a `session/restore` method under `Sessions`, and a projection
rule of "the highest-`Seq` of the two wins" — with the `sessions.hidden_at` cache set to `NULL`
by the same transaction. It is one `SCHEMA_VERSION` bump whenever it is wanted. Not shipped
because gui.md §7.4 named one method and a hidden session is already fully readable, resumable
and listable under `HiddenFilter::Only`. Revisit the first time someone deletes the wrong row.

**Q5 — A structurally corrupt session cannot be hidden.** §3.2's load-on-demand means
`session/delete` fails on a session whose log `EventLog::append_event` rejects — the one session a
user would most want out of their picker. Options: (a) accept it (current), with `rm` as the
escape hatch; (b) let `hide_session` set `sessions.hidden_at` *without* appending, when and only
when the load fails, and record the absent event as a known divergence — which trades a
consistency property for a papercut; (c) give `session/list` a per-row degrade so a corrupt
session is *listed as corrupt* rather than hidden, which is server-crate.md §10 Q8's already-
decided-but-unimplemented change and would probably make (a) tolerable. I lean (c) then (a).

**Q6 — `ContentBlock::Image` has no `size`.** gui.md §7.2 rules four fields and §2.2 obeys, but a
client deciding whether to fetch a 12 MiB image over a socket would like to know before it asks,
and `blob/get` is all-or-nothing. The options are a fifth field (a `SCHEMA_VERSION` bump and a
deviation from gui.md), or a `blob/stat` method returning the metadata without the bytes (a
`PROTOCOL_VERSION` bump and no surface change). `blob/stat` is the cheaper of the two and needs
no ruling reopened; I did not specify it because nothing has measured the fetch yet.

**Q7 — An image sent to an endpoint that cannot take one.** §2.8 sends it and lets the 400
travel the recovery ladder, because the alternative is the first row of a per-endpoint quirks
config that providers-crate.md §10 Q3 deliberately defers. The user-visible result is a hard turn
failure whose message comes from llama.cpp. When the quirks config lands, an `images: bool` per
profile turns this into a refusal at shape time with a message naming the profile — which is
what it should be.

**Q8 — Blobs are never reclaimed.** §2.3 rules the `blobs` table append-only because a
reference count would be a second source of truth for a fact only the event bodies hold, and
enumerating referrers means parsing every `body` in the database. That is correct and it is also
a monotonically growing file. The cheap eventual answer is an offline `hephaestus vacuum` that
walks every session's `referenced_blobs()` (§2.5 adds the function anyway) and deletes the
complement — offline, explicit, and never on the serving path. Not v1; recorded so the growth is
a known cost rather than a discovery.

**Q9 — `MAX_FRAME_BYTES` changes an existing invariant, and this document is where it lands.**
`transport.rs`'s reader accumulates a line of any length today (`read_until`, line 159). §2.4
caps it because `blob/put` makes long lines normal. But the cap applies to *every* method, so a
pathologically large `log/append` batch that works today would start being refused. That is
almost certainly right — an unbounded allocation reachable from one line of input is a defect
under a listener — but it is a behaviour change to a shipped path, made in an amendment about
images, and it should be reviewed as its own thing rather than absorbed.

**→ CLOSED (2026-08-29, Task 20 — reviewed as its own thing, exactly as asked).** `MAX_FRAME_BYTES
= 20 * 1024 * 1024` caps the reader's own line growth in `transport::read_line_capped`, refusing
without buffering (`-32700`, a `BadFrame` naming both numbers) and resynchronising at the next
`\n`. Layered BELOW, and distinct from, `dispatch_put_blob`'s pre-decode encoded-length check
(review-3 Finding 6): that check refuses an oversized `blob/put` payload after the line has
already been parsed; this cap refuses an oversized LINE before it is ever buffered, for every
method. The honest cost this question named is now paid, not hidden: a pathologically large
`log/append` batch over 20 MiB is refused today where it was not before.

**Q10 — `session/create` needs a `cwd`, and a browser has no filesystem.** Amendment D closes
half of `session/create`'s parameter gap — a remote client can now learn which `model` strings
the server accepts. The other half is untouched: `CreateSession { cwd, model, … }`
(`request.rs:33-42`) takes a working directory, and nothing in the protocol tells a client what
the daemon's project directory is. `session/list` answers it for every run except the first one,
which is the run that decides whether anyone keeps using the thing.
[web-client.md](web-client.md) §12.2 found this independently and recommends **a `workspace`
field on `Response::Initialized`** naming the daemon's cwd. It is the same shape as
tui-crate.md §12 Q6 — *a client that is not in-process cannot see in-process data* — and it is
one field.

It is **not added here**, and the reason is gui.md §0's own measurement discipline: §7 is a
pre-registered list, and *"any method, event body, or content variant added beyond it is a
recorded gap written up before it is implemented."* This is that write-up. Note that my own §4.1
argues against putting deployment facts on `initialize` (nothing riding on the handshake can be
capability-gated), so if this is added I would expect it to be a `workspace/describe` method
under a capability rather than a field — which makes it a slightly larger change than
web-client.md §12.2 estimates, and a decision for whoever amends gui.md §7.1 rather than for
either of us.

**→ CLOSED, same day (protocol-amendments-gui-plan.md Task 9).** gui.md §7.1 and §7.6 were
amended the same day this question was raised: `Initialized` gains `workspace: Option<String>`
(a field, not a `workspace/describe` method — the smaller of the two shapes this entry
considered), and `models/list` was moved earlier in gui.md §8's order of work so the web client
cannot ship unable to perform its first action. The measurement this write-up asked for worked
as intended.

**Q11 — `log/events` and `stream/subscribe` do not gate on `SCHEMA_VERSION`.** §6.2's batching
ruling is measured, not just argued, as of the 2026-08-25 correction above: six of eight tested
paths refuse a pre-bump session outright, but `log/events` returns its v1 bodies with no gate
and no signal, and `stream/subscribe` replays them as ordinary `stream/event`s. Today that is
harmless — every `SCHEMA_VERSION` bump so far is additive, so a v1 body still decodes under v2
types — but the first bump that renames a field or reshapes a variant turns these two paths into
a silent misread rather than a refusal, while `Response::Initialized.schema_version` keeps
claiming the newer number. Options: (a) leave it (current) — both paths are documented as SQL/
replay-only and residency-free by design (server-crate.md §5.3), and adding a per-row schema
check would cost every call its "no load" property; (b) gate both on `sessions.schema_version`
the way `load` does, accepting that `log/events` and `stream/subscribe` would then need the
session row read before serving, which is exactly the residency cost (a) avoids; (c) add the
schema version to the frames themselves (a `stream/event`/`log/events` row already names a
`Seq`; naming a schema alongside it costs a field, not a gate) and let the client decide. Not
ruled here — it is a behaviour change to two shipped paths, made in an amendment about images
and hiding, and (per Q9's own precedent) it should be reviewed as its own thing.

**Q12 — Provenance enforcement (Global Constraint 17; CLAUDE.md's "constants cite provenance"
rule) is a test copied per file, and `blob.rs` was never given a copy.** CLAUDE.md's own
reasoning is that `core`'s constants "live in one module so the rule is auditable by reading one
file" — `every_constant_has_a_provenance_comment` is that audit, and it exists in exactly two
places, `crates/core/src/config.rs:115` and `crates/gateway/src/config.rs:116`, each an
`include_str!` of its own file, checking only the `pub const`s *in that file*. Task 13 put
`MAX_BLOB_BYTES` in `crates/server/src/blob.rs` — a file that holds a constant but is not a
`config.rs` and was never given the test — so nothing reads it for a `PROVENANCE:` comment. The
gap is not hypothetical: `blob.rs:29`'s own provenance comment carried a mixed-case
"Provenance:", copied verbatim from this document's own §2.4 (both corrected by this review)
exactly as Task 13 instructed, and no test in either crate caught either copy first.
`crates/server/src/controls.rs`'s `APPROVAL_TIMEOUT` carries the identical mixed-case defect,
independently, for the same reason. Every future constant added to a file that has never had the
test copied into it is equally unguarded — `blob.rs` included, the next time it grows one.
Options: (a) leave it, and rely on a reviewer copying the test into a new file's own module the
day it grows a constant, the way each existing copy arrived; (b) one workspace-level test that
walks every crate's source for a `pub const` and asserts a nearby `PROVENANCE:` comment, trading
the "audit by reading one file" property CLAUDE.md states for closing the gap structurally. Not
resolved here — a census test is exactly what this fix was told not to invent, and which of the
two is right is a testing-infrastructure decision that outlives any one amendment.

**Q13 — `probe` measures a header honestly but never sanity-checks what it measured, and a
33-byte file can claim a four-billion-pixel image.** Ruling B4's guarantee is that every field in
the closed surface is a fact the server *measured*, not a claim the client made — true here of
`width`/`height`, but measured is not the same as sane, and `probe` refuses only a header it
cannot parse or one that parses to exactly zero in either dimension (`blob.rs`'s own `BlobError`
doc comment; Task 13's test 3 covers zero width alone). Nothing checks a nonzero claim for
plausibility. Measured against `probe` as it ships:

| Format | Header claims | Input length | `probe` time | Result |
|---|---|---|---|---|
| PNG | `u32::MAX` × `u32::MAX` | 33 bytes | 167ns | `Ok(BlobMeta { width: 4294967295, height: 4294967295 })` |
| WebP (`VP8X`) | `0xFFFFFF` × `0xFFFFFF` (width/height-minus-one, both all-ones) | 30 bytes | 125ns | `Ok(BlobMeta { width: 16777216, height: 16777216 })` |
| GIF | `65535` × `65535` | 14 bytes | 83ns | `Ok(BlobMeta { width: 65535, height: 65535 })` |

Each is a physical impossibility a real encoder could never produce — a PNG whose pixel count is
`4294967295²` is not 33 bytes under any codec — but none is refused. This is §2.4's own argument
against an unverified value, applied to a value the server measured instead of one the client
asserted: "a value in an append-only log that nobody verified is a value the log asserts falsely
forever." `width`/`height` never reach the model (§2.2's table — only `mime` does), but they are
the reason the fields exist at all: laying out the transcript, on resume, without fetching a
byte. A client that multiplies them to size a box reads a number from this table.

Three shapes for a bound, none chosen here: (a) a `width * height` ceiling — cheap and catches
all three rows, but needs a chosen maximum with its own provenance, comfortably above any real
pasted screenshot; (b) a bound relative to `bytes.len()` — a real image's encoded size has a
floor relative to its claimed pixel count (no codec makes a 4-billion-pixel PNG fit in 33 bytes),
so this catches exactly the physically-impossible case rather than picking an arbitrary ceiling,
at the cost of a per-format compression-ratio assumption that could false-positive on a
legitimately tiny image; (c) nothing — the blast radius of a false claim is confined to
client-side layout math (never the model), and a client already has to clamp whatever it
renders. Whichever it is, the decision belongs **before** Task 15 makes these values reachable
from a client at all — today `probe` is unit-tested in isolation and nothing downstream reads
its output.

**Q14 — the shipped build-stamp check compares values that were never comparable, and the fix
is a field §7 never pre-registered.** web-client.md §4.2 shipped a non-fatal "reload" banner
built on comparing a tab's *first-observed* `server_version` against a later reconnect's — the
only comparison available without a protocol change, since the section's own original intent
("the daemon's `build-id` differs from the one compiled into this bundle") named two values,
`server_version` (`CARGO_PKG_VERSION`'s semver) and `VITE_BUILD_ID` (a git rev plus a build
timestamp), that live in unrelated value spaces and would differ on *every* connection if
compared literally. The shipped heuristic's own failure mode, once looked for: a `hephaestus
serve` process rebuilt and restarted with no web-side change at all still moves
`server_version` (it tracks the Rust crate, not the bundle), so a reconnect after a Rust-only
deploy flips the banner on for no reason a human watching the tab could explain. Same shape as
Q10 above: gui.md §0's own measurement discipline requires this recorded before it is
implemented, because it is a protocol addition beyond §7's pre-registered list — the pre-
registered list held exactly through gui.md §8 items 4–5 (this client's own thin slice), and
this is the first addition discovered only after shipping and examining the result, not
foreseeable from the list itself.

**→ CLOSED, same day (batch G3).** `Response::Initialized` gains `build_id: Option<String>`
(`PROTOCOL_VERSION` 9 → 10, §6 below) — the daemon reports the build-id of the web bundle it
would actually serve (computed once at startup, embedded-asset-table-or-`--assets DIR` per
`hephaestus_gateway::assets::build_id`), and the client compares that literal value against its
own `import.meta.env.VITE_BUILD_ID` (`web/src/runtime/supervisor.ts`'s `checkBuildId`,
web-client.md §4.2). The peer evidence the ruling stands on is openclaw's own `hello.server.
buildId` — the lone reference harness in this project's research corpus reporting a live
handshake field for exactly this purpose, rather than a client inferring staleness from its own
connection history. The retired heuristic's state (`Supervisor.firstServerVersion`) and its two
tests are deleted, not left orphaned beside the new field.
