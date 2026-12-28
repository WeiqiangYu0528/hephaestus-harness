//! `StoreOp` / `StoreReply` / `TurnSink` / `ChannelBlobs` — concurrent-turns-plan.md Task 2's
//! own vocabulary (concurrent-turns.md §3.1 "the single writer", §3.3 "blobs: a channel, not a
//! second connection"). `TurnSink` is what a turn-runner thread (Task 3 onward) will hold
//! instead of `StoreSink`'s `Rc<RefCell<_>>` shares: everything it owns is `Send`, because it
//! never touches a `SessionStore` directly — it sends a [`StoreOp`] down the SAME
//! `Sender<crate::controls::Inbound>` a reader thread already sends frames on
//! (`std::sync::mpsc` has no `select`, and server-crate.md §6.4.4 already rejected a side
//! channel on exactly that ground) and blocks on a fresh, single-use reply channel **built fresh
//! for every operation**, inside [`TurnSink::send`]/[`ChannelBlobs::get`] — NOT the "one
//! `Sender`/`Receiver` pair per turn thread, created once ... and reused for every operation"
//! shape concurrent-turns.md §3.2 row 6 describes. That shape was tried first and is provably
//! incompatible with §3.1's own ruling ("a reply that never comes is a `SinkError`, not a
//! hang", detected via `Receiver::recv()` returning `Err(RecvError)`): reusing one channel means
//! `self` must keep its own `Sender<StoreReply>` clone alive so it has something to clone from
//! on the NEXT call, and `std::sync::mpsc`'s "all senders dropped" signal cannot fire while that
//! clone is alive — `self` cannot drop a field of itself mid-call, and a struct that is `&self`-
//! borrowed for the duration of `send`/`get` cannot become droppable early. That is not an
//! implementation slip; it is true of ANY reused-`Sender` design over `std::sync::mpsc`, proven
//! by `a_reply_that_never_comes_is_a_sink_error_not_a_hang` below hanging forever (confirmed by
//! `cargo nextest`, 50 minutes at 0% CPU, the test's own reply-drop faithfully modelling
//! concurrent-turns.md §3.1's "dispatch-side panic" case) no matter how the test is shaped. A
//! fresh `mpsc::channel()` per operation costs one small heap allocation — negligible next to
//! the SQLite commit (§2.4: "hundreds of microseconds") or the provider round trip every
//! `StoreOp` already either waits behind or triggers — and it makes `Err(RecvError)` fire
//! exactly when, and only when, the dispatch thread drops that operation's own `Sender` without
//! answering: no invented timeout, no risk of misfiring against a dispatch thread that is merely
//! slow (§3.4: a `turn/compact` provider round trip can stall the append server for the length
//! of a whole model call, with no upper bound this file could safely race against). This is a
//! correction to §3.2 row 6, not an interpretation of it — flagged for the plan/spec owner to
//! reconcile; §3.1's safety ruling is honoured as written.
//!
//! **concurrent-turns-plan.md Task 3: `TurnSink` gets its first production caller.**
//! `Server::handle_store_op` (`crates/server/src/dispatch.rs`) is the dispatch-side half of the
//! rendezvous this file's `TurnSink`/`ChannelBlobs` are the turn-side half of; `dispatch_submit_
//! turn`'s own turn-runner thread (Task 3, gated behind `Server::enable_turn_threads` — see its
//! own doc for why this is an explicit, opt-in mode rather than a silent behaviour change to
//! every existing bare-`Server` test) is the first thing that ever constructs one.
//! **concurrent-turns-plan.md Task 4: `StoreOp::MintApproval` is wired for real** — see its own
//! doc — and gains two siblings, `ResolveApproval`/`SteerAcked`, the turn-side halves of
//! `crate::controls::ThreadedApprover`/`ThreadedControls`'s own round trips back to dispatch.
//! `#![allow(dead_code)]` stays below anyway: `StoreOp::SessionSummary` (added by Task 3) is
//! read by `crate::delegate::ChannelTurnDelegate` alone, so not every variant this module
//! declares has a reachable production caller from every build configuration.
#![allow(dead_code)]

use std::sync::mpsc::Sender;

use hephaestus_core::{EventSink, SinkError, StorageFailure};
use hephaestus_events::{
    BlobBytes, BlobHash, BlobSource, ContentBlock, EventBody, ModelContext, Seq, SessionId,
    SteerChannel, SteerItemId, SurfaceRange, SystemPrompt, Timestamp,
};
use hephaestus_protocol::{ApprovalId, RequestId};

use crate::controls::Inbound;
use crate::store::StoreError;
use crate::subscriptions::ConnectionId;

/// A turn thread's request to the ONE thread that may name a `SessionStore` (concurrent-
/// turns.md §3.1). Rides [`Inbound`] — the SAME channel reader threads use, via
/// `Inbound::Store` — carrying, alongside itself, a fresh, single-use `Sender<StoreReply>`
/// built just for this one operation (this module's own doc explains why: a reused-per-turn
/// reply channel cannot make `Receiver::recv()` detect "the dispatch thread dropped this without
/// answering", so [`TurnSink::send`]/[`ChannelBlobs::get`] build one per call instead).
#[derive(Debug)]
pub enum StoreOp {
    /// One append. Mirrors `EventSink::append`.
    Append {
        /// The session appending.
        session: SessionId,
        /// The event's own timestamp — caller-supplied, never `SystemTime::now()`.
        at: Timestamp,
        /// The event body.
        body: EventBody,
    },
    /// One transaction, several drafts. Mirrors `EventSink::append_batch`.
    AppendBatch {
        /// The session appending.
        session: SessionId,
        /// Every draft in the transaction, in order.
        drafts: Vec<(Timestamp, EventBody)>,
    },
    /// Mirrors `EventSink::context`.
    Context {
        /// The session to project.
        session: SessionId,
    },
    /// Mirrors `EventSink::summary_context`.
    SummaryContext {
        /// The session to project.
        session: SessionId,
        /// The narrowed range compaction's tier 2 is summarizing.
        range: SurfaceRange,
        /// The summarization prompt.
        prompt: SystemPrompt,
    },
    /// Mirrors `BlobSource::get`, resolved against the SAME `SessionStore` (§3.3 — `BlobReader`
    /// is NOT used and NOT widened: it cannot open a `:memory:` database, which most of this
    /// repo's tests use, and the exception list stays one entry long).
    Blob {
        /// The content address to resolve.
        hash: BlobHash,
    },
    /// Replies `Minted(ApprovalId)` OR `NoListener` — the nobody-is-listening guard reads
    /// `Connections`, which stays on the dispatch thread (concurrent-turns.md §4.1).
    ///
    /// **Wired by concurrent-turns-plan.md Task 4** (concurrent-turns.md §4.1: "`ControlInbox`
    /// splits into a router and a per-turn endpoint"): `Server::handle_store_op`
    /// (`crates/server/src/dispatch.rs`) mints the `ApprovalId` from the ONE `next_approval`
    /// counter `self.controls` already owns (unchanged from the inline path — no second
    /// minter), broadcasts `Notification::ApprovalRequest` to the session's subscribers, and
    /// records the routing entry (`Server.turn_approvals: BTreeMap<ApprovalId, SessionId>` plus
    /// the owning `LiveTurn`'s own `pending_approval`) an `approval/respond` and
    /// [`StoreOp::ResolveApproval`] both resolve against. `crate::controls::ThreadedApprover` is
    /// the turn-side caller.
    MintApproval {
        /// The session the approval belongs to.
        session: SessionId,
        /// What a human (or a stand-in `Approver`) needs to decide.
        request: hephaestus_core::ApprovalPrompt,
    },
    /// The turn-side half of an approval wait's own exit (concurrent-turns-plan.md Task 4,
    /// concurrent-turns.md §4.1's "at most one entry deep... at-most-one-per-running-turn"):
    /// sent by `crate::controls::ThreadedApprover::request` exactly once, after its wait loop
    /// ends — by a matched decision routed in from `route`'s `Request::ApprovalResponse` arm, by
    /// [`APPROVAL_TIMEOUT`](crate::controls::APPROVAL_TIMEOUT), or by an interrupt latched
    /// during the wait — regardless of which. `Server::handle_store_op` answers by clearing
    /// `self.turn_approvals`/the owning `LiveTurn.pending_approval` (best-effort: a client
    /// respond may already have cleared the routing entry) and broadcasting
    /// `Notification::ApprovalResolved` to every connection the original request was sent to —
    /// the ONE point every exit path converges on, mirroring `ControlInbox::request_approval`'s
    /// own "every exit clears the registry" discipline for the inline path. Fire-and-forget: the
    /// caller never waits for [`StoreReply::Ack`].
    ResolveApproval {
        /// The session the approval belonged to.
        session: SessionId,
        /// The approval whose wait just ended.
        approval: ApprovalId,
    },
    /// The turn-side half of a delivered `turn/steer`'s ack (concurrent-turns-plan.md Task 4,
    /// spec §6.4.5b: "durability precedes the ack"): sent by
    /// `crate::controls::ThreadedControls::steer_enqueued`, once per delivered
    /// `ControlEvent::Steer`, in poll order — the FIFO correlation
    /// (`request id`/`channel`/originating connection) was captured by
    /// `crate::controls::RoutedInbox::poll` at the moment the routed `Steer` was turned into a
    /// `ControlEvent`, the same point `classify_mid_turn`'s own `Steer` arm captures it for the
    /// inline path. `Server::handle_store_op` sends `Response::Steered` to `connection` —
    /// only dispatch can reach a connection's writer (concurrent-turns.md §4.1). Fire-and-forget,
    /// like [`StoreOp::ResolveApproval`].
    SteerAcked {
        /// The session the steer belonged to.
        session: SessionId,
        /// Who sent the original `turn/steer` and must be sent the ack.
        connection: ConnectionId,
        /// The original request's own id.
        request: RequestId,
        /// Which steering channel the content arrived on.
        channel: SteerChannel,
        /// The durably minted id `core` reported back via `TurnControls::steer_enqueued`.
        item: SteerItemId,
    },
    /// `TurnDelegate::begin`'s two store calls — `create_session` + `author_preamble`
    /// (`crates/server/src/delegate.rs`) — for a BLOCKING child, which still runs inside the
    /// parent's tool call and therefore on the parent's TURN thread, where there is no store to
    /// borrow once Task 3 lands turn-runner threads. Not a Task 8 concern: blocking subagents
    /// already ship, and the tree must compile after Task 3. Unlike `MintApproval` above, this
    /// IS wired fully by `Server::handle_store_op` — `create_session`/`author_preamble` need
    /// nothing `ControlInbox` owns, the same reason `finish_create_session` doesn't either.
    /// `delegate.rs` itself is untouched by this task (concurrent-turns-plan.md Task 2's own
    /// amendment: `TurnDelegate` is not rebuilt until Task 3) — nothing constructs this variant
    /// yet outside this file's own tests.
    BeginChild {
        /// The parent session.
        parent: SessionId,
        /// What the child session and its `Preamble` need.
        req: ChildSpec,
    },
    /// concurrent-turns-plan.md Task 3's own addition — not in the plan's Task 2 sketch.
    /// `crate::delegate::ChannelTurnDelegate::begin`'s depth walk (subagents.md §6.1's
    /// `ancestor_depth`, which reads `session_summary` repeatedly up the `.parent` chain) and
    /// its own `parent_summary` read both need this, on the turn thread, once `TurnDelegate` is
    /// no longer sharing `Rc<RefCell<SessionStore>>` with dispatch. **Corrects a Task 2 doc
    /// claim**: `StoreOp::BeginChild`'s own doc says the caller's depth/budget/model-resolution
    /// steps "stay on the turn thread because none of them touches the store" — true of budget
    /// (an in-memory counter) and model resolution (`AgentIngredients::build`, no store), but
    /// NOT of depth, which walks `session_summary` — this variant is what makes that walk
    /// possible without a second `SessionStore` connection.
    SessionSummary {
        /// The session to summarize.
        session: SessionId,
    },
    /// concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.2, Global Constraint 16):
    /// `TurnDelegate::detach`/`ChannelTurnDelegate::detach`'s own one send — asks dispatch to
    /// start `child`'s first turn through the SAME `Server::dispatch_submit_turn` path an
    /// ordinary `turn/submit` takes (no second spawn path). `child` must already exist (a prior,
    /// successful `begin`/`StoreOp::BeginChild`) — this op only starts its turn.
    ///
    /// **Fire-and-forget, the same shape [`StoreOp::ResolveApproval`]/[`StoreOp::SteerAcked`]
    /// already are** (their own docs, this module's — a fresh, single-use reply channel is still
    /// built and sent per [`Inbound::Store`]'s own shape, but the sender drops its receiving end
    /// immediately rather than blocking on it): `detach` returns "immediately" (concurrent-
    /// turns.md §6.2's own words), so it waits only for THIS SEND to succeed, never for dispatch
    /// to finish starting the child's turn — `Delegate::detach`'s own `Result` can therefore only
    /// ever report "the append server's channel is gone", never "the child was refused" (Task 9's
    /// `max_concurrent_children` check lives in `begin`, precisely so `detach` never has to
    /// re-derive a bound and never has anything else to refuse here).
    StartChildTurn {
        /// The child session `detach` is starting a turn for.
        child: SessionId,
        /// The child's first `UserMessage` content (the parent's own `task` call's `prompt`).
        brief: Vec<ContentBlock>,
    },
    /// concurrent-turns-plan.md Task 4c (2026-09-21): todo.md §5's re-injection content for
    /// `session`, computed from the session's RAW journal events. The turn-side caller is
    /// [`crate::dispatch::CompactionLogReader::Routed`] — the threaded half of
    /// `ServerCompactionHooks::after`'s own log read, which on the inline path borrows the
    /// turn-scoped `Rc<RefCell<SessionStore>>` share directly and on a turn thread has no store
    /// to borrow at all. Only the ANSWER crosses the boundary (`Option<Vec<ContentBlock>>`,
    /// owned data) — never the log, never a `Ref` guard — for the identical reason
    /// [`StoreOp::Blob`] hands back owned bytes rather than a borrow.
    ///
    /// `hephaestus_events::todo_reinjection` itself runs on the DISPATCH thread, inside
    /// `Server::handle_store_op`, because it takes `&EventLog` and the log is dispatch-thread
    /// state. That is a pure fold over events already in memory — no IO of its own, so it adds
    /// no entry to CLAUDE.md's dispatch-thread IO list (the read it replaces, `SessionStore::
    /// log`, is the same one every other `StoreOp` in this enum already performs).
    TodoReinjection {
        /// The session whose live todo list is being restated.
        session: SessionId,
    },
    /// concurrent-turns-plan.md Task 4c (2026-09-21, mcp.md §6.3, §8): the servers a THREADED
    /// turn's own `mcp_search`/`mcp_call` calls actually touched, with what
    /// `crate::mcp_pins::PinStore::observe` said about each — sent once, after
    /// `Agent::run_turn` has already returned on the turn thread, so this op carries no live
    /// MCP round trip of its own (mcp-plan.md Global Constraint 9 is unweakened: every round
    /// trip still happens inside a `Tool::execute`, and `observe` reads the `ServerEntry` the
    /// turn's own gated `mcp_search` already captured).
    ///
    /// Dispatch answers by running [`crate::dispatch::Server::append_mcp_observations`] — the
    /// SAME function `dispatch_submit_turn_inline`'s own post-turn tail calls, so the
    /// "first time this session sees the server, and again whenever the fingerprint moved"
    /// dedupe (mcp.md §6.3) cannot drift between the two paths. Fire-and-forget, like
    /// [`StoreOp::ResolveApproval`]/[`StoreOp::SteerAcked`]: the turn thread is about to send
    /// `Inbound::TurnFinished` and has nothing to do with an answer.
    ObserveMcp {
        /// The session that touched them.
        session: SessionId,
        /// The turn's own fixed timestamp — the SAME `Timestamp` the inline path stamps its
        /// `McpServerObserved` drafts with (one clock read per turn, never a second one here).
        at: Timestamp,
        /// One entry per server this turn touched AND captured a roster entry for, in
        /// `ObservingMcp::touched`'s own sorted order.
        observed: Vec<(String, crate::mcp_pins::ObservedServer)>,
    },
    // A recorded gap, not silently dropped: on a `Server` with `self.turn_threads == false`
    // (every bare/inline test that never calls `Server::enable_turn_threads` — no real daemon,
    // since `transport::serve` calls it unconditionally), this op's own handler runs the
    // child's ENTIRE turn synchronously (`Server::dispatch_submit_turn`'s own inline branch)
    // but produces no `Inbound::TurnFinished` for it (only the threaded path's own turn
    // thread ever sends one) — so `Server::handle_turn_finished`'s own return-path logic
    // (concurrent-turns.md §6.3) never runs, and the parent is never told the child settled.
    // `background: true` is therefore only genuinely observable end to end with
    // `enable_turn_threads()` on; every Task 8 end-to-end test in `subagents_e2e.rs` opts in
    // for exactly this reason, unlike this file's older, purely-inline blocking-child tests.
    // Task 8 appends to this enum; nothing else does (Tasks 3 and 4 already have, above).
}

/// What [`StoreOp::BeginChild`] needs to run `TurnDelegate::begin`'s steps 4-5
/// (`create_session` + `author_preamble`, subagents.md §8.4(c)) on the append server — computed
/// by the CALLER (a future `TurnDelegate`, Task 3+) from its own depth/budget/model-resolution
/// logic (steps 1-3), which stay on the turn thread because none of them touches the store.
#[derive(Debug)]
pub struct ChildSpec {
    /// The child's working directory — the parent's own `cwd` (subagents.md §4.2: inherited by
    /// construction, not by copying).
    pub(crate) cwd: String,
    /// The child's resolved model (already defaulted to the parent's own, if `req.model` was
    /// `None` — `TurnDelegate::begin` step 3's job, not this op's).
    pub(crate) model: String,
    /// The `Seq` the parent's own `ChildSpawned` will occupy — `TurnDelegate::begin`'s own
    /// `parent_summary.next_seq`, read by the caller before this op is sent.
    pub(crate) parent_at: Seq,
    /// Whether the child sits AT `max_depth` and must lose `task` from both its `Preamble` and
    /// its tool catalog (subagents.md §6.1) — computed by the caller, which already knows
    /// `max_depth` and the child's own depth.
    pub(crate) strip_task_tool: bool,
}

/// The dispatch thread's answer to one [`StoreOp`], sent back on the `Sender<StoreReply>` that
/// rode alongside it on `Inbound::Store`. One variant per `StoreOp` variant, in the same order —
/// `Server::handle_store_op` always answers a given `StoreOp` variant with its matching
/// `StoreReply` variant, which is why `TurnSink`/`ChannelBlobs` treat any OTHER pairing as
/// `unreachable!()` rather than a value to propagate.
#[derive(Debug)]
pub enum StoreReply {
    /// Answers `StoreOp::Append`.
    Appended(Result<Seq, StoreError>),
    /// Answers `StoreOp::AppendBatch`.
    AppendedBatch(Result<Vec<Seq>, StoreError>),
    /// Answers `StoreOp::Context`.
    Context(Result<ModelContext, StoreError>),
    /// Answers `StoreOp::SummaryContext`.
    SummaryContext(Result<ModelContext, StoreError>),
    /// Answers `StoreOp::Blob`.
    Blob(Option<BlobBytes>),
    /// Answers `StoreOp::MintApproval`.
    Approval(ApprovalReply),
    /// Answers `StoreOp::BeginChild`.
    ChildBegun(Result<SessionId, SinkError>),
    /// Answers `StoreOp::SessionSummary` (concurrent-turns-plan.md Task 3).
    SessionSummary(Result<hephaestus_protocol::SessionSummary, StoreError>),
    /// Answers `StoreOp::TodoReinjection` (concurrent-turns-plan.md Task 4c).
    TodoReinjection(Result<Option<Vec<ContentBlock>>, StoreError>),
    /// Answers `StoreOp::ResolveApproval`, `StoreOp::SteerAcked` (concurrent-turns-plan.md
    /// Task 4) and `StoreOp::ObserveMcp` (Task 4c) — no caller ever calls `.recv()` on the
    /// reply channel it rides (all three are fire-and-forget), so this variant's only role is
    /// making `Server::handle_store_op`'s match exhaustive; nothing ever reads it back.
    Ack,
}

/// [`StoreOp::MintApproval`]'s own answer shape (concurrent-turns.md §3.2 row 6's own wording:
/// "Replies `Minted(ApprovalId)` OR `NoListener`").
#[derive(Debug)]
pub enum ApprovalReply {
    /// An `ApprovalId` was minted and the request broadcast.
    Minted(hephaestus_protocol::ApprovalId),
    /// Nobody could possibly hear it (concurrent-turns.md §4.1) — see [`StoreOp::MintApproval`]'s
    /// own doc for why this task's own dispatch-side handler always answers this way.
    NoListener,
}

/// concurrent-turns.md §3.1's ruling, stated once and reused by both [`TurnSink`] and
/// [`ChannelBlobs`]: the dispatch thread dropped this op's `Sender<StoreReply>` without
/// answering — a dispatch-side panic, or `dispatch_loop` having broken — which is a
/// `SinkError`, never an `unwrap()` and never a silent hang. The turn thread ends through the
/// ordinary `SinkError` path this maps into, exactly as any other storage failure does.
fn dispatch_gone() -> SinkError {
    SinkError::Storage {
        kind: StorageFailure::Unavailable,
        detail: "the append server's reply channel closed before answering this StoreOp"
            .to_string(),
    }
}

/// One `StoreOp` round trip, for any turn-thread caller — [`TurnSink::send`]'s own body,
/// lifted to a free function by concurrent-turns-plan.md Task 4c so a caller that is NOT an
/// `EventSink` can use the identical rendezvous rather than open-coding a second one.
/// [`crate::dispatch::CompactionLogReader::Routed`] is that caller: `ServerCompactionHooks::
/// after`'s log read is not an append and has no `EventSink` to go through, but it needs the
/// SAME "send on `Inbound`, block on a reply channel built fresh for this one call" discipline
/// and the SAME `Err(RecvError) -> SinkError` ruling (this module's own doc explains why the
/// channel must be per-call rather than per-turn).
pub(crate) fn round_trip(ops: &Sender<Inbound>, op: StoreOp) -> Result<StoreReply, SinkError> {
    let (reply_tx, replies) = std::sync::mpsc::channel();
    if ops.send(Inbound::Store(op, reply_tx)).is_err() {
        return Err(dispatch_gone());
    }
    replies.recv().map_err(|_| dispatch_gone())
}

/// The `Send` `EventSink` a turn-runner thread (Task 3 onward) holds instead of `StoreSink`'s
/// `Rc<RefCell<_>>` shares — see the module doc for the whole rendezvous. Owns a [`ChannelBlobs`]
/// (its own `blobs()` answer) built over a CLONE of the same `ops` sender, so
/// `EventSink::blobs(&self) -> &dyn BlobSource` can return a plain borrow of a sibling field
/// rather than something self-referential.
pub(crate) struct TurnSink {
    /// The SAME `Sender<Inbound>` a reader thread would clone — `Server::inbound_sender()`.
    ops: Sender<Inbound>,
    /// This sink's own `BlobSource`, over a clone of `ops` (§3.3) — kept as a separate field,
    /// rather than folded into `send`, because `BlobSource::get` takes `&self`, not `&mut self`,
    /// and a turn calls it from `providers::Provider::shape` potentially between two `EventSink`
    /// calls, never concurrently with one (one turn, one thread) — so `blobs()`'s
    /// `&self -> &dyn BlobSource` can return an ordinary field borrow instead of a
    /// self-referential one.
    blobs: ChannelBlobs,
    /// The session this sink writes for — carried on every `StoreOp`, since a `StoreOp` is a
    /// statement, not a turn (concurrent-turns-plan.md Task 2's own framing).
    session: SessionId,
}

impl TurnSink {
    /// Builds a fresh sink for one turn's whole life — `ops` is a clone of
    /// `Server::inbound_sender()`, taken once by the caller that spawns the turn thread. Holds
    /// no reply channel of its own: [`TurnSink::send`] builds a fresh, single-use one per
    /// `StoreOp` (this module's own doc explains why a per-turn one cannot detect a dropped
    /// reply).
    pub(crate) fn new(ops: Sender<Inbound>, session: SessionId) -> Self {
        let blobs = ChannelBlobs::new(ops.clone());
        TurnSink {
            ops,
            blobs,
            session,
        }
    }

    /// One `StoreOp` round trip: send on the SAME `Inbound` channel reader threads use, block on
    /// a reply channel built fresh for this one call. `&self`, not `&mut self` —
    /// `std::sync::mpsc::Sender::send` and `Receiver::recv` both take `&self` — so
    /// `EventSink::context`/`summary_context` (which the trait declares as `&self`) can call
    /// this exactly like `append`/`append_batch` do. Building `(reply_tx, replies)` here, per
    /// call, rather than once per turn, is the fix for
    /// `a_reply_that_never_comes_is_a_sink_error_not_a_hang` below: it is what lets
    /// `replies.recv()` observe "the dispatch thread dropped `reply_tx` without answering" as
    /// `Err(RecvError)` — `reply_tx` is THIS call's only `Sender`, so dropping it anywhere always
    /// brings the count to zero, with no leftover clone of `self`'s own to keep it alive.
    fn send(&self, op: StoreOp) -> Result<StoreReply, SinkError> {
        round_trip(&self.ops, op)
    }
}

impl EventSink for TurnSink {
    fn append(&mut self, at: Timestamp, body: EventBody) -> Result<Seq, SinkError> {
        match self.send(StoreOp::Append {
            session: self.session.clone(),
            at,
            body,
        })? {
            StoreReply::Appended(result) => {
                result.map_err(crate::dispatch::store_error_to_sink_error)
            }
            StoreReply::AppendedBatch(_)
            | StoreReply::Context(_)
            | StoreReply::SummaryContext(_)
            | StoreReply::Blob(_)
            | StoreReply::Approval(_)
            | StoreReply::ChildBegun(_)
            | StoreReply::SessionSummary(_)
            | StoreReply::TodoReinjection(_)
            | StoreReply::Ack => {
                unreachable!("dispatch answers StoreOp::Append with StoreReply::Appended")
            }
        }
    }

    fn append_batch(&mut self, drafts: &[(Timestamp, EventBody)]) -> Result<Vec<Seq>, SinkError> {
        match self.send(StoreOp::AppendBatch {
            session: self.session.clone(),
            drafts: drafts.to_vec(),
        })? {
            StoreReply::AppendedBatch(result) => {
                result.map_err(crate::dispatch::store_error_to_sink_error)
            }
            StoreReply::Appended(_)
            | StoreReply::Context(_)
            | StoreReply::SummaryContext(_)
            | StoreReply::Blob(_)
            | StoreReply::Approval(_)
            | StoreReply::ChildBegun(_)
            | StoreReply::SessionSummary(_)
            | StoreReply::TodoReinjection(_)
            | StoreReply::Ack => {
                unreachable!("dispatch answers StoreOp::AppendBatch with StoreReply::AppendedBatch")
            }
        }
    }

    fn context(&self) -> Result<ModelContext, SinkError> {
        match self.send(StoreOp::Context {
            session: self.session.clone(),
        })? {
            StoreReply::Context(result) => {
                result.map_err(crate::dispatch::store_error_to_sink_error)
            }
            StoreReply::Appended(_)
            | StoreReply::AppendedBatch(_)
            | StoreReply::SummaryContext(_)
            | StoreReply::Blob(_)
            | StoreReply::Approval(_)
            | StoreReply::ChildBegun(_)
            | StoreReply::SessionSummary(_)
            | StoreReply::TodoReinjection(_)
            | StoreReply::Ack => {
                unreachable!("dispatch answers StoreOp::Context with StoreReply::Context")
            }
        }
    }

    fn summary_context(
        &self,
        range: SurfaceRange,
        prompt: SystemPrompt,
    ) -> Result<ModelContext, SinkError> {
        match self.send(StoreOp::SummaryContext {
            session: self.session.clone(),
            range,
            prompt,
        })? {
            StoreReply::SummaryContext(result) => {
                result.map_err(crate::dispatch::store_error_to_sink_error)
            }
            StoreReply::Appended(_)
            | StoreReply::AppendedBatch(_)
            | StoreReply::Context(_)
            | StoreReply::Blob(_)
            | StoreReply::Approval(_)
            | StoreReply::ChildBegun(_)
            | StoreReply::SessionSummary(_)
            | StoreReply::TodoReinjection(_)
            | StoreReply::Ack => unreachable!(
                "dispatch answers StoreOp::SummaryContext with StoreReply::SummaryContext"
            ),
        }
    }

    fn blobs(&self) -> &dyn BlobSource {
        &self.blobs
    }
}

/// A `BlobSource` that resolves one hash per round trip on the SAME `Inbound` channel `TurnSink`
/// uses (concurrent-turns.md §3.3). `get(&self, hash) -> Option<BlobBytes>` returns owned bytes
/// and keeps no borrow alive, which is exactly what makes the round trip possible: there is no
/// `Ref`/`RefMut` guard to keep pinned across the channel wait the way a `Rc<RefCell<_>>` share
/// would need. **`BlobReader` is NOT used and NOT widened here** — it cannot open a `:memory:`
/// database, which most of this repo's tests use, and the exception list stays one entry long
/// (§3.3) — recorded on this type's own doc so nobody re-derives the cheap-looking option a
/// second time.
pub(crate) struct ChannelBlobs {
    ops: Sender<Inbound>,
}

impl ChannelBlobs {
    /// `pub(crate)`, not private — `crate::dispatch`'s own test module builds one directly to
    /// prove this type's round trip against a real `Server` (`TurnSink::new` already builds one
    /// internally for the ordinary, `TurnSink`-owned case). Holds no reply channel of its own,
    /// for the same reason `TurnSink` doesn't (this module's own doc, and `TurnSink::send`'s):
    /// `get` builds a fresh, single-use one per call.
    pub(crate) fn new(ops: Sender<Inbound>) -> Self {
        ChannelBlobs { ops }
    }
}

impl BlobSource for ChannelBlobs {
    fn get(&self, hash: &BlobHash) -> Option<BlobBytes> {
        let (reply_tx, replies) = std::sync::mpsc::channel();
        let sent = self.ops.send(Inbound::Store(
            StoreOp::Blob { hash: hash.clone() },
            reply_tx,
        ));
        if sent.is_err() {
            // `BlobSource::get` has no `Result` to carry `dispatch_gone()`'s `SinkError` in —
            // the honest answer here is the same "nothing resolved" an unresolvable hash
            // already produces (protocol-amendments-gui.md §2.6: the caller counts it as
            // `image_dropped_unresolved`, never silently substituted). A dispatch-side drop
            // without answering lands here too, and correctly so — see `TurnSink::send`'s doc
            // for why this reply channel is built fresh per call rather than reused.
            return None;
        }
        match replies.recv() {
            Ok(StoreReply::Blob(bytes)) => bytes,
            Ok(
                StoreReply::Appended(_)
                | StoreReply::AppendedBatch(_)
                | StoreReply::Context(_)
                | StoreReply::SummaryContext(_)
                | StoreReply::Approval(_)
                | StoreReply::ChildBegun(_)
                | StoreReply::SessionSummary(_)
                | StoreReply::TodoReinjection(_)
                | StoreReply::Ack,
            ) => unreachable!("dispatch answers StoreOp::Blob with StoreReply::Blob"),
            Err(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>() {}

    /// **Tests first** (concurrent-turns-plan.md Task 2): `TurnSink` and `ChannelBlobs` are
    /// `Send` — a compile-level assertion, the same shape Task 1's `Arc<dyn AgentIngredients>`/
    /// `Arc<dyn CoreClock>` check uses. This is the whole point of the type: nothing `!Send`
    /// (no `Rc`, no `RefCell`) is ever a field.
    #[test]
    fn turn_sink_and_channel_blobs_are_send() {
        assert_send::<TurnSink>();
        assert_send::<ChannelBlobs>();
    }

    /// concurrent-turns.md §3.1's ruling, exercised directly rather than only argued: a turn
    /// thread's `send` succeeds (the channel accepts the message right up until every receiver
    /// is dropped) but the dispatch side never answers — dropping the reply `Sender` instead —
    /// and `TurnSink::append` must return a `SinkError`, not block forever and not panic.
    #[test]
    fn a_reply_that_never_comes_is_a_sink_error_not_a_hang() {
        let (ops_tx, ops_rx) = std::sync::mpsc::channel::<Inbound>();
        let mut sink = TurnSink::new(ops_tx, SessionId::new("s1"));

        let dispatch = std::thread::spawn(move || {
            // Receive exactly one `Inbound::Store` and drop its reply `Sender` without ever
            // calling `.send()` on it — simulating a dispatch-side panic or a broken
            // `dispatch_loop`, the two causes `dispatch_gone()`'s own doc names.
            match ops_rx.recv().expect("the turn thread sends exactly one op") {
                Inbound::Store(_op, reply) => drop(reply),
                Inbound::Connected { .. }
                | Inbound::Frame { .. }
                | Inbound::Malformed { .. }
                | Inbound::Disconnected { .. } => {
                    panic!("expected Inbound::Store — the only thing this sink ever sends")
                }
                Inbound::Progress { .. } | Inbound::TurnFinished { .. } => {
                    panic!("expected Inbound::Store — the only thing this sink ever sends")
                }
                Inbound::Ask { .. } | Inbound::AskTimedOut { .. } => {
                    panic!("expected Inbound::Store — the only thing this sink ever sends")
                }
            }
        });

        let result = sink.append(
            Timestamp(1),
            EventBody::Journal(hephaestus_events::JournalEvent::StepStarted {
                step: hephaestus_events::StepId::new(1, 0),
            }),
        );
        dispatch
            .join()
            .expect("the dispatch stand-in thread should not panic");

        match result {
            Err(SinkError::Storage {
                kind: StorageFailure::Unavailable,
                ..
            }) => {}
            other => panic!("expected SinkError::Storage(Unavailable), got {other:?}"),
        }
    }
}
