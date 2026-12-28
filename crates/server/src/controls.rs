//! The control inbox: dispatch-side ownership of the reader thread's channel, the deferred
//! queue for non-control frames, the mid-turn control seam (Tasks 7–8), and the
//! channel-backed approval wait ([`ChannelApprover`], Task 10)
//! (docs/design/server-crate.md §6.4.3–§6.4.5; docs/plans/server-split-plan.md Tasks 5, 7,
//! 8, 10).
//!
//! The reader thread (`transport::serve`) is protocol-ignorant: it runs `parse_line` and sends
//! [`Inbound`] frames down one channel — nothing else. Everything protocol-aware happens on
//! the dispatch thread, in one place, so ordering between control and non-control frames is
//! exactly pipe order (spec §6.4.4's chosen ruling over reader-side classification).
//!
//! While a turn runs, the turn's two natural blocking points pull from this inbox — the
//! boundary poll ([`LiveControls`], the server-side `core::TurnControls`) and the approval
//! wait ([`ChannelApprover`], spec §6.4.5a): control frames (`turn/steer`, `turn/interrupt`,
//! `approval/respond`) are acted on at those seams; every other frame is pushed
//! onto the deferred queue and served in arrival order after the turn returns. While idle,
//! dispatch's loop pops the deferred queue, else blocks on `recv` — and an idle control frame
//! flows through `Server::handle_emit` like any other request, answering the §6.4.4 validation
//! table's idle rows there (`NoActiveTurn`, `-32007`).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use hephaestus_core::{ApprovalDecision, ApprovalPrompt, Approver, ControlEvent, TurnControls};
#[cfg(test)]
use hephaestus_events::ToolCallId;
use hephaestus_events::{ContentBlock, DrainMode, EventBody, SessionId, SteerChannel, SteerItemId};
use hephaestus_protocol::{
    ApprovalId, ApprovalPrompt as WireApprovalPrompt, Capabilities, Capability, ClientMessage,
    ErrorData, EventDraft, JsonRpcVersion, Notification, PROTOCOL_VERSION, Request, RequestId,
    Response, RpcError, ServerMessage,
};

use crate::dispatch::{
    Connections, content_has_image, decide_set_mode, error_data, fan_out_appended,
    image_blocks_refusal, initialize_at_seam, notification, ok, store_error, subscribe_at_seam,
};
use crate::store::SessionStore;
use crate::subscriptions::{ConnectionId, Subscriptions};
use crate::turnsink::{ApprovalReply, StoreOp, StoreReply};

/// How long [`ChannelApprover`] blocks on the inbox for an `approval/respond` before failing
/// closed as `ApprovalDecision::TimedOut` (spec §6.4.5a step 3). Provenance: openclaw's
/// default exec-approval timeout — 30 minutes, failing closed on expiry
/// (reports/openclaw.md §3, exec-approvals). **Rejected: codex Guardian's 90 s fail-closed
/// window** (reports/codex.md §3) — that constant times out a *model* reviewer, not a human;
/// a person who steps away mid-session would come back to a silently denied tool call.
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The wire `ApprovalPrompt::policy` label — the same fixed seam label `core`'s orchestrator
/// stamps on the `ApprovalRequested` journal event (`POLICY_LABEL` in
/// `crates/core/src/orchestrator.rs`, private to the gate; spec §6.4.6's worked example shows
/// this exact string on the wire). `Policy` deliberately carries no `name()` accessor
/// (design.md 2.5 makes `decide`'s return value the seam, not an identity string), so this
/// names the SEAM, not the concrete `impl Policy` behind the trait object. The bash-`date`
/// end-to-end test pins that this string and the journal event's `policy` field agree.
pub(crate) const POLICY_LABEL: &str = "tool-policy";

/// One unit of work from a reader thread (spec §6.4.3), now carrying its origin
/// (docs/design/protocol-amendments-gui.md §1.3, plan Task 3).
pub enum Inbound {
    /// Non-durable UI observation, delivered only while the originating turn is live.
    Progress {
        /// Subscriber scope.
        session: SessionId,
        /// Prevent an old worker from reporting into the next turn.
        turn: hephaestus_events::TurnId,
        /// The observation, keyed to a durable request or result.
        progress: hephaestus_protocol::TurnProgress,
    },
    /// A connection arrived. Its reader thread sends this first, exactly once, before any
    /// frame — and hands over the `Sender` its own writer thread drains: connection
    /// lifecycle is an inbound frame, not a shared registry (Ruling A1). **Rejected
    /// alternative:** a registry the listener's accept loop writes to — a shared
    /// `Arc<Mutex<BTreeMap<ConnectionId, Sender<_>>>>` — which would put a lock between the
    /// accept thread and the dispatch thread for a map dispatch can own outright. This variant
    /// costs one enum arm and buys single-threaded ownership instead.
    Connected {
        /// The connection announcing itself.
        connection: ConnectionId,
        /// Its writer thread's `Sender`, handed to dispatch so `Connections` can push to it
        /// directly once a later task fans out (Task 4).
        writer: Sender<ServerMessage>,
    },
    /// A line that parsed into a well-formed client message.
    Frame {
        /// Which connection sent it.
        connection: ConnectionId,
        /// The parsed message.
        msg: ClientMessage,
    },
    /// A line that failed envelope-level parsing (the four errors of spec §6.3); answered as
    /// an error frame by dispatch.
    Malformed {
        /// Which connection sent it.
        connection: ConnectionId,
        /// The request id, when the line was JSON enough to recover one.
        id: Option<RequestId>,
        /// The envelope-level classification (spec §6.3).
        error: RpcError,
    },
    /// The reader saw EOF, or its writer died. Dispatch evicts the registry entry and every
    /// subscription the connection held.
    Disconnected {
        /// The connection that is gone.
        connection: ConnectionId,
    },
    /// A turn thread's `StoreOp` (concurrent-turns-plan.md Task 2, concurrent-turns.md §3.1) —
    /// rides the SAME channel reader threads use, for the identical reason `Frame`/`Malformed`
    /// do: `std::sync::mpsc` has no `select`, and server-crate.md §6.4.4 already rejected a
    /// side channel on exactly that ground. The second field is the turn's own reply channel,
    /// cloned onto every op it sends (one channel per turn thread, created once and reused).
    ///
    /// `#[allow(dead_code)]`: no turn-runner thread exists before Task 3, so nothing outside
    /// `crate::turnsink`'s own tests constructs this yet — `Server::handle_inbound` and
    /// `ControlInbox::classify_mid_turn` both already answer it, honestly, ahead of having a
    /// real caller.
    #[allow(dead_code)]
    Store(
        crate::turnsink::StoreOp,
        Sender<crate::turnsink::StoreReply>,
    ),
    /// A turn-runner thread ended (concurrent-turns-plan.md Task 3, concurrent-turns.md §2.2:
    /// "the thread ends by sending `Inbound::TurnFinished`"). Rides the SAME channel every
    /// other `Inbound` variant does, for the identical `std::sync::mpsc`-has-no-`select`
    /// reason `Store` does. `Server::handle_turn_finished` removes the registry entry and, for
    /// an ordinary `TurnOutcome::Ended`, runs the dispatch-side tail (`Head` capture,
    /// `WorkspaceSnapshotted`) that used to run inline, synchronously, at the end of
    /// `dispatch_submit_turn` itself.
    TurnFinished {
        /// The session whose turn ended.
        session: SessionId,
        /// The turn that ended.
        turn: hephaestus_events::TurnId,
        /// How it ended — see `crate::dispatch::TurnOutcome`'s own doc for each variant.
        outcome: crate::dispatch::TurnOutcome,
    },
    /// A threaded turn's `ask_user` call (the T3a brief; `crate::questions::ThreadedUser::ask`):
    /// put `questions` to the session's subscribers and answer on `reply`. Rides the SAME channel
    /// as `Store`, for the identical `std::sync::mpsc`-has-no-`select` reason, with the same
    /// per-call reply channel `StoreOp` carries. Dispatch records the question and returns — it
    /// never waits for the human; the turn thread that sent this does.
    Ask {
        /// The session whose turn is asking: its subscribers are who hear the question.
        session: SessionId,
        /// What is asked. Already validated by the `ask_user` tool, so dispatch may rely on it.
        questions: Vec<hephaestus_core::Question>,
        /// The turn thread's single-purpose reply channel: dispatch's first word is
        /// `AskReply::Asked(id)` (or, when nobody could hear the question, the outcome at once),
        /// its last is `AskReply::Outcome(..)`.
        reply: Sender<crate::questions::AskReply>,
    },
    /// A turn thread's wait for a human ran out (`crate::questions::ThreadedUser::ask`): drop
    /// the entry and tell every connection that was shown the question it is over.
    /// Fire-and-forget — the turn thread is already returning `TimedOut`.
    AskTimedOut {
        /// The question whose wait ran out, as dispatch named it in `AskReply::Asked`.
        question: hephaestus_protocol::QuestionId,
    },
}

/// A persistent `mpsc::channel::<Inbound>()`, plus the one `Sender` clone its owner retains so
/// the channel never closes on its own once every connection using it disconnects (Ruling A1;
/// docs/plans/protocol-amendments-gui-plan.md Task 4, spec Amendment 3). Replaces the old
/// per-call channel [`ControlInbox`] used to mint via `connect()`: Task 4 needs MANY
/// connections cloning ONE sender (`Server::inbound_sender`), not one connection at a time
/// replacing the whole channel. Lives inside the SAME turn-scoped `Rc<RefCell<_>>` share
/// `ControlInbox` itself does, so mid-turn polling (`poll_turn`) can keep draining it with no
/// second borrow of `Server`. Before server-collapse-plan.md Task 2, a bare `Server` (no
/// `ControlInbox`) held an identical, independent copy directly (`Server::bare_inbound`) — that
/// field is gone now that every `Server` owns a `ControlInbox`, and with it this channel.
pub(crate) struct InboundChannel {
    tx: Sender<Inbound>,
    rx: Receiver<Inbound>,
}

impl InboundChannel {
    pub(crate) fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        InboundChannel { tx, rx }
    }

    /// A clone of the persistent `Sender` — every connection using this channel, and the
    /// owner's own retained copy, are further clones of the same one.
    pub(crate) fn sender(&self) -> Sender<Inbound> {
        self.tx.clone()
    }

    /// Blocks for the next frame. `None` only if every `Sender` clone (including the owner's
    /// own retained one) has been dropped — unreachable in practice while the owning
    /// `ControlInbox`/`Server` is alive, since it always retains one, but not renamed away
    /// from `Option` on that basis: a caller mid-drop of its own owner is exactly the case
    /// this must not panic for.
    pub(crate) fn recv(&mut self) -> Option<Inbound> {
        self.rx.recv().ok()
    }

    /// Non-blocking poll, for [`ControlInbox::poll_turn`]'s mid-turn drain.
    fn try_recv(&mut self) -> Result<Inbound, TryRecvError> {
        self.rx.try_recv()
    }

    /// Bounded blocking poll, for [`ControlInbox::request_approval`]'s wait loop.
    fn recv_timeout(&mut self, timeout: Duration) -> Result<Inbound, RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }
}

/// The running turn's captured context (spec §6.4.4: "the per-turn context"): set by
/// `dispatch_submit_turn` when the turn's ingredients are built, cleared after the turn.
///
/// **Deliberately holds no `Rc` (plan Task 5) — see [`TurnShares`]'s own doc for why.**
/// `TurnContext` lives inside `ControlInbox.turn`, which is a PERMANENT field of `Server`
/// (`Server.controls: Option<ControlInbox>`); an `Rc` anywhere in that chain would make
/// `Server` unconditionally `!Send` — a STATIC property of the type, independent of whether
/// `turn` happens to be `None` at the moment `transport::dispatch_loop` is spawned onto its
/// own thread — breaking Global Constraint 8.
struct TurnContext {
    checks: Option<std::sync::Arc<crate::verification::Checks>>,
    /// The session the running turn belongs to — a control frame naming any other session is
    /// refused with `NoActiveTurn` (spec §6.4.5b's same-session rule).
    session: SessionId,
    /// The running session's configured `DrainMode`, captured for the §6.4.5b drain ruling:
    /// a steer whose `drain` differs is refused (`-32009 SteerRejected`), never reinterpreted.
    drain_mode: DrainMode,
    /// FIFO correlation for buffered steers (spec §6.4.5b): each accepted `turn/steer`'s
    /// `RequestId` + channel + originating connection (plan Task 6 — `Response::Steered` is
    /// per-connection), popped by [`LiveControls::steer_enqueued`] when `core` reports the
    /// minted `SteerItemId` — order is preserved by construction (single thread, single
    /// queue).
    pending_steers: VecDeque<(RequestId, SteerChannel, ConnectionId)>,
}

/// The three turn-scoped `Rc<RefCell<_>>` shares plan Task 5 installs, bundled so every
/// `ControlInbox` method that needs to reach the store, the subscription set, or the
/// connection registry mid-turn takes one `&TurnShares` parameter instead of three. Held by
/// [`LiveControls`] and [`ChannelApprover`] — NOT by [`ControlInbox`]/[`TurnContext`] — and
/// passed in explicitly by their `TurnControls`/`Approver` trait methods, because
/// `LiveControls`/`ChannelApprover` are constructed fresh inside `dispatch_submit_turn`'s own
/// stack frame and handed to a purely local `core::Agent` — never stored back into `Server` —
/// so an `Rc` field on THEM costs nothing (see `TurnContext`'s own doc for the field it would
/// otherwise have broken). `StoreSink` (dispatch.rs) holds its own, separate clones of the
/// SAME three underlying `Rc`s for the identical reason: also purely local, also never stored
/// back into `Server`.
#[derive(Clone)]
pub(crate) struct TurnShares {
    /// The mirror of what `StoreSink` (dispatch.rs) holds for the SAME turn — so
    /// `subscribe_at_seam`, reached mid-turn through [`ControlInbox::classify_mid_turn`], can
    /// read the historical replay range without a second, conflicting `&mut` alias of the
    /// store `StoreSink` already borrows dynamically for the turn's whole duration.
    /// `pub(crate)`: constructed by `dispatch_submit_turn` (dispatch.rs).
    pub(crate) store: Rc<RefCell<SessionStore>>,
    /// See `store`'s doc for why this is `Rc<RefCell<_>>` rather than a plain reference.
    pub(crate) subs: Rc<RefCell<Subscriptions>>,
    /// Read by `initialize_at_seam`/`subscribe_at_seam` and by [`ControlInbox::send_to`]'s
    /// per-connection routing and eviction (plan Task 6).
    pub(crate) connections: Rc<RefCell<Connections>>,
}

/// Dispatch's end of the reader channel plus the deferred queue and per-turn control state
/// (spec §6.4.4). Owned by `Server` — every constructor builds one
/// ([`crate::dispatch::Server::new`]/[`crate::dispatch::Server::with_ingredients`], since
/// server-collapse-plan.md Task 2 folded the former `Server::with_controls` into both), which
/// is what advertises `v1_with_controls` unconditionally now (spec §6.4.6's
/// construction-decides rule, updated by that same Task 2: there is only one construction
/// outcome to decide between any more).
pub struct ControlInbox {
    /// The persistent inbound channel (plan Task 4, Amendment 3) — see [`InboundChannel`]'s
    /// own doc for why it no longer gets replaced per connection the way it did before Task 4.
    channel: InboundChannel,
    /// Non-control frames read mid-turn, answered in arrival order after the turn
    /// (spec §6.4.4). Popped first by the dispatch loop even while idle, so ordering survives
    /// a turn boundary.
    deferred: VecDeque<Inbound>,
    /// A clone of `ConnectionId::LOCAL`'s writer channel `Sender` (spec §6.4.4): mid-turn
    /// acks addressed to `LOCAL` leave through here, bypassing the `emit` closure the running
    /// turn's `StoreSink` already borrows. Every OTHER connection's mid-turn acks route
    /// through the turn-scoped `Connections` share instead (plan Task 6,
    /// [`ControlInbox::send_to`]) — `LOCAL` never occupies that registry (Fix 5,
    /// dispatch.rs), so it keeps this dedicated slot, exactly mirroring
    /// `Server::local_writer`/`fan_out_appended`'s own LOCAL-vs-`Connections` split.
    writer: Option<Sender<ServerMessage>>,
    /// This build's advertised capabilities (plan Task 5) — a `Clone`d copy of
    /// `Server::capabilities`, because `initialize_at_seam`'s mid-turn call site
    /// (`classify_mid_turn`) has no other way to reach it. Always `Capabilities::
    /// v1_with_controls()` in practice (the only capabilities a controls-bearing `Server` is
    /// ever constructed with), but carried explicitly rather than re-derived, so this cannot
    /// silently drift from `Server::capabilities` if a future construction ever varies it.
    capabilities: Capabilities,
    /// A mirror of `Server::workspace`, for the identical reason `capabilities` above mirrors
    /// `Server::capabilities`: `initialize_at_seam`'s mid-turn call site (`classify_mid_turn`)
    /// has no other way to reach it. `None` until
    /// [`crate::dispatch::Server::set_workspace`] sets one (plan Task 9, gui.md §7.6).
    workspace: Option<String>,
    /// A mirror of `Server::reported_protocol_version`, for the identical reason `workspace`
    /// above mirrors `Server::workspace`: `initialize_at_seam`'s mid-turn call site
    /// (`classify_mid_turn`) has no other way to reach it. `PROTOCOL_VERSION` until
    /// [`crate::dispatch::Server::set_reported_protocol_version`] overrides it (dev/test
    /// daemons only -- web-client-plan.md Task 2/W4a).
    reported_protocol_version: u32,
    /// A mirror of `Server::build_id`, for the identical reason `workspace` above mirrors
    /// `Server::workspace`: `initialize_at_seam`'s mid-turn call site (`classify_mid_turn`) has
    /// no other way to reach it. `None` until [`crate::dispatch::Server::set_build_id`] sets
    /// one (batch G3, maintainer ruling 2026-08-30).
    build_id: Option<String>,
    /// Mints `ApprovalId`s, strictly increasing for the PROCESS's lifetime — not per
    /// connection (spec §1.7, Ruling A7 — replacement text, adapted: the ruling's own draft
    /// cites a `ControlInbox::connect` that predates plan Task 4's `Connections` registry and
    /// no longer exists; the claim it was illustrating still does). Under multi-client attach
    /// (protocol-amendments-gui.md §1.7) the same id is quoted to every subscribed connection
    /// and any of them may answer it, so a per-connection counter would make two clients
    /// disagree about which approval `ApprovalId(3)` is. Nothing on the connection path —
    /// `Connections::connect` (dispatch.rs), a new connection's own `Inbound::Connected`
    /// handling here, none of it — ever resets this field; this comment now says so.
    /// `ApprovalId`'s own shape is unchanged, consumed by
    /// [`ControlInbox::request_approval`] (spec §6.4.5a step 1, server-split-plan.md Task 10).
    next_approval: u64,
    /// The pending-approval registry spec §7 promised, landed per §6.4.5a and amended by plan
    /// Task 6 (spec §1.5/§1.6, Rulings A4/A6): at most one entry deep because approvals are
    /// serialized by construction — `Some` exactly while
    /// [`ControlInbox::request_approval`] blocks in its wait loop. An `approval/respond`
    /// naming anything else — idle, at a boundary, or mid-wait — is `-32007` (unknown/stale),
    /// and a wrong id never burns the real pending request.
    pending_approval: Option<PendingApproval>,
    /// How long an approval wait blocks before failing closed ([`APPROVAL_TIMEOUT`]).
    /// Overridable ONLY as a test seam ([`crate::dispatch::Server::set_approval_timeout`]) —
    /// the plan's timeout tests must not sleep 30 minutes; production constructions never
    /// touch it.
    approval_timeout: Duration,
    /// Control events consumed during an approval wait (spec §6.4.5a step 4: a `turn/steer`
    /// is buffered for the next boundary poll; an acked `turn/interrupt` latches) — drained
    /// FIRST by [`ControlInbox::poll_turn`], before anything newly received, so pipe order
    /// survives the wait. Also where a per-connection send failure latches
    /// `ControlEvent::Disconnected` (plan Task 6, [`ControlInbox::evict`]) when it empties the
    /// connection set — the caller of [`ControlInbox::send_to`] is rarely the boundary poll
    /// itself, so it cannot push straight onto a `poll_turn`-local `events` the way
    /// `classify_mid_turn` does.
    latched: Vec<ControlEvent>,
    /// The running turn's context, `Some` exactly while `dispatch_submit_turn` is inside
    /// `Agent::run_turn` on a controls-bearing server.
    turn: Option<TurnContext>,
}

/// The pending-approval registry's one entry (spec §1.5/§1.6, Rulings A4/A6; plan Task 6).
/// Replaces the pre-Task-6 `Option<(ApprovalId, ToolCallId)>` — the `ToolCallId` was never
/// actually read by anything, and broadcast needs more than an id pair carries.
pub(crate) struct PendingApproval {
    /// This request's id — what `approval/respond` and `approval/resolved` both correlate
    /// against. `pub(crate)`: read (never written) by [`subscribe_at_seam`] (dispatch.rs) to
    /// replay the SAME id under Ruling A6.
    pub(crate) approval: ApprovalId,
    /// The session the running turn (and therefore this approval) belongs to — what
    /// [`subscribe_at_seam`]'s Ruling A6 check matches a newly subscribing connection's
    /// `session` argument against. `pub(crate)` for the same reason as `approval`.
    pub(crate) session: SessionId,
    /// The prompt every subscribed connection was sent, verbatim — replayed unchanged to a
    /// connection that subscribes mid-wait (Ruling A6): the SAME `ApprovalId` and the SAME
    /// prompt, never re-summarized. `pub(crate)` for the same reason as `approval`.
    pub(crate) prompt: WireApprovalPrompt,
    /// Every connection this request was SENT to — the set `approval/resolved` goes to on
    /// every exit path (spec §1.5's Ruling A4). Not recomputable from `Subscriptions` at exit
    /// time: a connection that unsubscribes while its dialog is open must still be dismissed
    /// (spec §1.5's rejected alternative 3). A `Vec`, in the order connections were sent to
    /// (ascending `ConnectionId`, since the broadcast walks `Subscriptions::subscribers` —
    /// Global Constraint 16 — with a possible Ruling-A6 late-joiner appended after), never a
    /// `HashSet`. `pub(crate)`: [`subscribe_at_seam`] (dispatch.rs) appends the Ruling-A6
    /// late joiner directly.
    pub(crate) sent_to: Vec<ConnectionId>,
}

/// A threaded turn's pending-approval routing entry (concurrent-turns-plan.md Task 4) — lives
/// on `Server.turns`'s own `LiveTurn`, at most one deep per turn (concurrent-turns.md §4.1's
/// "at-most-one-per-running-turn"), the threaded counterpart of [`PendingApproval`]. Carries
/// only what `StoreOp::ResolveApproval`'s handler needs to finish the exchange — the id (to
/// confirm the resolving turn is talking about the SAME approval, not a stale one) and the
/// broadcast's own recipients (`approval/resolved` goes to everyone `approval/request` did,
/// spec §1.5's Ruling A4, unchanged by the split).
pub(crate) struct PendingApprovalRouting {
    /// This request's id.
    pub(crate) approval: ApprovalId,
    /// Every connection the `approval/request` broadcast was actually sent to.
    pub(crate) sent_to: Vec<ConnectionId>,
    /// The wire prompt the broadcast carried, kept so a connection that subscribes AFTER the
    /// mint can be sent the identical request (Ruling A6, spec §1.6 — the SAME `ApprovalId`, the
    /// SAME prompt). [`PendingApproval`], the inline path's own twin, has always carried its
    /// `prompt` for exactly this reason; this field is concurrent-turns-plan.md Task 4c closing
    /// the same hole on the threaded path, which is the only path a real daemon takes and the
    /// one a mid-turn reconnect now reaches (`Server::dispatch_subscribe`).
    pub(crate) prompt: hephaestus_protocol::ApprovalPrompt,
}

impl ControlInbox {
    /// Starts with a fresh, persistent [`InboundChannel`] — `next_inbound` blocks until a
    /// connection sends something, exactly as a real one eventually will (plan Task 4). Before
    /// Task 4, this started disconnected on purpose (a never-connected inbox's `next_inbound`
    /// returned `None` rather than blocking forever); Task 4 replaces that with a channel
    /// `Server` itself always retains a `Sender` clone for, so `None` from `next_inbound` no
    /// longer means anything a caller need distinguish — see [`InboundChannel::recv`].
    pub fn new(capabilities: Capabilities) -> Self {
        ControlInbox {
            channel: InboundChannel::new(),
            deferred: VecDeque::new(),
            writer: None,
            capabilities,
            workspace: None,
            reported_protocol_version: PROTOCOL_VERSION,
            build_id: None,
            next_approval: 0,
            pending_approval: None,
            approval_timeout: APPROVAL_TIMEOUT,
            latched: Vec::new(),
            turn: None,
        }
    }

    /// Mirrors `Server::workspace` into this inbox — see the field's own doc for why.
    /// `pub(crate)`: only [`crate::dispatch::Server::set_workspace`] ever calls this.
    pub(crate) fn set_workspace(&mut self, workspace: String) {
        self.workspace = Some(workspace);
    }

    /// Mirrors `Server::build_id` into this inbox — see the field's own doc for why.
    /// `pub(crate)`: only [`crate::dispatch::Server::set_build_id`] ever calls this.
    pub(crate) fn set_build_id(&mut self, build_id: String) {
        self.build_id = Some(build_id);
    }

    /// Mirrors `Server::reported_protocol_version` into this inbox — see the field's own doc
    /// for why. `pub(crate)`: only
    /// [`crate::dispatch::Server::set_reported_protocol_version`] ever calls this.
    pub(crate) fn set_reported_protocol_version(&mut self, protocol_version: u32) {
        self.reported_protocol_version = protocol_version;
    }

    /// Overrides [`APPROVAL_TIMEOUT`] — a TEST seam only (server-split-plan.md Task 10: "inject
    /// a short test timeout through the inbox constructor, never a 30-minute test"). No
    /// production construction calls this; the constant, with its provenance, stands.
    pub(crate) fn set_approval_timeout(&mut self, timeout: Duration) {
        self.approval_timeout = timeout;
    }

    /// Reads back the effective approval-wait timeout — [`APPROVAL_TIMEOUT`] unless
    /// [`ControlInbox::set_approval_timeout`] overrode it. Routing debug fix
    /// (concurrent-turns-plan.md Task 4): `Server::spawn_turn_thread` reads this ONCE, on
    /// dispatch, before spawning the turn thread, and hands the value into
    /// [`ThreadedApprover::new`] — the SAME test seam [`ControlInbox::request_approval`]
    /// (the inline path's own wait) already honors via `self.approval_timeout` directly. Before
    /// this accessor existed, `ThreadedApprover::request` used the bare [`APPROVAL_TIMEOUT`]
    /// constant unconditionally, so `Server::set_approval_timeout` silently had NO effect on a
    /// threaded turn's own approval wait — a test that injected a short timeout to force a
    /// prompt synthetic deny (nobody ever answers) instead blocked for the full 30-minute
    /// production constant (measured: `mid_turn_steer_end_to_end_over_pipes`'s own
    /// `FeedState::wait_quiescent` panic was a downstream symptom of the turn thread never
    /// reaching its next step).
    pub(crate) fn approval_timeout(&self) -> Duration {
        self.approval_timeout
    }

    /// Mints the next `ApprovalId` from the ONE process-wide counter this inbox owns
    /// (`next_approval`'s own doc: "nothing on the connection path ever resets this field").
    /// concurrent-turns-plan.md Task 4's own reason this exists: `Server::handle_store_op`'s
    /// `StoreOp::MintApproval` arm mints for a THREADED turn from the identical counter
    /// [`ControlInbox::request_approval`] mints from for an inline one — `self.controls` is
    /// never taken/replaced for a threaded turn (only `dispatch_submit_turn_inline`'s own
    /// `std::mem::replace` dance ever moves it out of `Server`), so dispatch can call this
    /// directly, mid-`handle_store_op`, with no borrow conflict. Ids therefore stay strictly
    /// increasing process-wide regardless of which path minted them, which is the property
    /// N independent minters would silently break (concurrent-turns.md §4.1).
    pub(crate) fn mint_approval(&mut self) -> ApprovalId {
        let approval = ApprovalId(self.next_approval);
        self.next_approval += 1;
        approval
    }

    /// A clone of the persistent inbound `Sender` (plan Task 4, replacing the pre-Task-4
    /// `connect()`, which minted a brand-new channel per connection — right for "one
    /// connection at a time", wrong once many connections must clone one sender onto the SAME
    /// channel). Every connection gets its own clone; nothing is drained or discarded here
    /// because nothing is being replaced — see [`InboundChannel`]'s own doc.
    pub(crate) fn sender(&self) -> Sender<Inbound> {
        self.channel.sender()
    }

    /// Attaches `ConnectionId::LOCAL`'s writer channel `Sender` for mid-turn acks
    /// (spec §6.4.4). `serve` calls this with a clone of its writer-thread sender before
    /// dispatching; a test drives the same seam with its own collector channel. Re-attaching
    /// (a second `serve` call on the same `Server`) replaces the previous, possibly dead,
    /// sender.
    pub fn attach_writer(&mut self, writer: Sender<ServerMessage>) {
        self.writer = Some(writer);
    }

    /// Drops the attached writer sender. `serve` MUST call this (via
    /// `Server::detach_control_writer`) when a connection's dispatch loop ends: the writer
    /// thread's shutdown signal is its channel closing (spec §6.4.3 — no sentinel), and a
    /// sender clone left alive inside the inbox would hold that channel open forever,
    /// deadlocking `serve` on the writer join.
    pub(crate) fn detach_writer(&mut self) {
        self.writer = None;
    }

    /// The dispatch loop's one blocking point (spec §6.4.3): pops the deferred queue first —
    /// frames read mid-turn are answered before anything newly received, preserving pipe
    /// order — else blocks on `recv`. `None` means the reader dropped its sender (EOF) and
    /// nothing deferred remains: the connection is over.
    pub(crate) fn next_inbound(&mut self) -> Option<Inbound> {
        if let Some(deferred) = self.deferred.pop_front() {
            return Some(deferred);
        }
        self.channel.recv()
    }

    /// Captures the running turn's context (server-split-plan.md Task 7): called by
    /// `dispatch_submit_turn` on a controls-bearing server right before `Agent::run_turn`. The
    /// three turn-scoped shares (plan Task 5) travel separately, as [`TurnShares`], on
    /// `LiveControls`/`ChannelApprover` — never through here; see [`TurnContext`]'s own doc.
    ///
    /// **Not re-entrant, and the turn context stays the PARENT's for a child's entire run**
    /// (subagents-plan.md Task 9, subagents.md §9): `TurnDelegate::run` never calls this a
    /// second time for a child turn — [`DelegatedControls`] polls the SAME `ControlInbox`, with
    /// the SAME `TurnContext` this call captured for the parent, for as long as a child is
    /// running. That is only sound because subagents.md §5.3 guarantees no child approval is
    /// ever announced — a child's `Approver` is `DenyingApprover`, unreachable — so nothing
    /// during a child's turn ever calls [`ControlInbox::request_approval`], which is the one
    /// method that reads `self.turn` to decide WHICH session's subscribers to broadcast an
    /// `approval/request` to. **If §5.3 is ever lifted** (a child's calls start reaching a
    /// human), this stops being safe the instant a child approval fires: `begin_turn`/`end_turn`
    /// must become re-entrant (a stack of `TurnContext`s, pushed when a delegate's own turn
    /// starts and popped when it returns) so a mid-child approval prompt names the CHILD's
    /// session, not the parent's — subagents.md §5.3's own "trigger that lifts it" already names
    /// this as one of the two changes required.
    pub(crate) fn begin_turn(&mut self, session: SessionId, drain_mode: DrainMode) {
        self.turn = Some(TurnContext {
            checks: None,
            session,
            drain_mode,
            pending_steers: VecDeque::new(),
        });
    }

    pub(crate) fn set_turn_checks(
        &mut self,
        checks: Option<std::sync::Arc<crate::verification::Checks>>,
    ) {
        self.turn
            .as_mut()
            .expect("begin_turn installs the context")
            .checks = checks;
    }

    /// Clears the turn context after `run_turn` returns. A leftover pending steer here means
    /// `core` was delivered a `Steer` but the turn died (a `SinkError`) before the durable
    /// enqueue reported back — the request was accepted for enqueue but never became durable,
    /// so it is answered with a typed storage error rather than left dangling.
    ///
    /// **`pending_approval` is structurally `None` here, and stays that way (plan Task 6):**
    /// every exit path out of [`ControlInbox::request_approval`]'s wait loop clears the
    /// registry before returning, so a turn can only ever end AFTER the wait it was blocking
    /// in has already resolved. The `debug_assert!` exists so that if approvals ever become
    /// asynchronous, this fires loudly instead of a client's dialog silently hanging forever
    /// (spec §1.5).
    pub(crate) fn end_turn(&mut self, shares: &TurnShares) {
        debug_assert!(
            self.pending_approval.is_none(),
            "a turn must never end with an approval still pending (spec §1.5)"
        );
        // A latched event surviving the turn means the turn died (a `SinkError`) between the
        // wait that latched it and the boundary poll that would have consumed it. An acked
        // interrupt latch is moot once the turn is over; a latched steer's correlation entry
        // is still in `pending_steers` and is answered typed just below.
        self.latched.clear();
        if let Some(ctx) = self.turn.take() {
            for (id, _channel, connection) in ctx.pending_steers {
                self.send_to(
                    connection,
                    error_data(
                        Some(id),
                        ErrorData::Storage {
                            detail: "the turn ended before this steer was durably enqueued"
                                .to_string(),
                            io_kind: None,
                        },
                    ),
                    shares,
                );
            }
        }
    }

    /// Sends one frame to `connection`'s own writer (plan Task 6, replacing the pre-Task-6
    /// single-writer `send`): a reply correlating one `RequestId` goes to the connection that
    /// sent it, which `Inbound::Frame { connection, .. }` carries (plan Task 3).
    /// `ConnectionId::LOCAL` keeps its dedicated `writer` slot (see the field's own doc); every
    /// other connection routes through `shares.connections`. Never panics and never unwinds
    /// the turn, which must still close durably: a failed send (or an
    /// unregistered/already-evicted connection) evicts it — [`ControlInbox::evict`] — rather
    /// than latching a process-wide flag, so one dead connection cannot abort a turn other
    /// connections are still watching.
    pub(crate) fn send_to(
        &mut self,
        connection: ConnectionId,
        frame: ServerMessage,
        shares: &TurnShares,
    ) {
        let sent = if connection == ConnectionId::LOCAL {
            let writer = self.writer.as_ref().expect(
                "a control writer must be attached (`serve` does this; tests call \
                 `Server::attach_control_writer`) before control frames can be acked",
            );
            writer.send(frame).is_ok()
        } else {
            // Constraint 9's discipline: the clone is collected while `connections` is
            // borrowed, and that borrow ends here — the send below never runs with a
            // `Connections` borrow still live.
            let writer = shares.connections.borrow().writer_of(connection);
            writer.is_some_and(|w| w.send(frame).is_ok())
        };
        if !sent && self.evict(connection, shares) {
            self.latched.push(ControlEvent::Disconnected);
        }
    }

    /// Evicts `connection` from the turn-scoped `Connections`/`Subscriptions` shares — the
    /// mid-turn counterpart of `Server::handle_inbound`'s own eviction (dispatch.rs), and the
    /// same asymmetry: `LOCAL`'s subscriptions are permanent (Fix 5) and are never dropped,
    /// even though its `Connections` "is it live" bit still toggles. Returns whether the
    /// connection set is now idle (spec Ruling A8's predicate) — the caller's cue to record
    /// `ControlEvent::Disconnected`, either directly (a `poll_turn`-local `events`, in
    /// [`ControlInbox::classify_mid_turn`]) or latched for the next poll (everywhere else a
    /// send can fail, e.g. [`ControlInbox::send_to`]).
    fn evict(&mut self, connection: ConnectionId, shares: &TurnShares) -> bool {
        shares.connections.borrow_mut().disconnect(connection);
        if connection != ConnectionId::LOCAL {
            shares.subs.borrow_mut().drop_connection(connection);
        }
        shares.connections.borrow().is_idle()
    }

    /// The mid-turn half of spec §6.4.4's classification: drains everything the reader has
    /// sent so far (non-blocking), acting on control frames at this seam and deferring the
    /// rest. Returns the `ControlEvent`s for `core`'s boundary poll, in pipe order — events
    /// latched during an approval wait ([`ControlInbox::request_approval`]) first, because
    /// they arrived on the pipe before anything still sitting in the channel.
    fn poll_turn(&mut self, shares: &TurnShares) -> Vec<ControlEvent> {
        // `self.latched` is where a per-connection send failure (plan Task 6,
        // `ControlInbox::send_to`/`evict`) records `ControlEvent::Disconnected` when it empties
        // the connection set — there is no process-wide `writer_dead` flag to check here any
        // more; every eviction path records its own emptiness observation at the point it
        // happens, either straight into this poll's own `events` (`classify_mid_turn`, below)
        // or here, into `latched`, for whichever call could not reach a live `events` vec.
        let mut events: Vec<ControlEvent> = self.latched.drain(..).collect();
        loop {
            match self.channel.try_recv() {
                Ok(inbound) => self.classify_mid_turn(inbound, &mut events, shares),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // Reader EOF mid-turn (spec §6.4.3): every already-read frame was drained
                    // by the `Ok` arms above; the turn aborts at this boundary and the
                    // deferred frames are still answered after it (a half-closed client may
                    // still be reading).
                    events.push(ControlEvent::Disconnected);
                    break;
                }
            }
        }
        events
    }

    /// Classifies one mid-turn frame per spec §6.4.4's validation table. Control frames are
    /// acted on here — acks and refusals go straight down the writer channel — and everything
    /// else (including malformed lines and the id-less frames `handle_emit` refuses
    /// uniformly) is deferred in arrival order.
    fn classify_mid_turn(
        &mut self,
        inbound: Inbound,
        events: &mut Vec<ControlEvent>,
        shares: &TurnShares,
    ) {
        let (connection, msg) = match inbound {
            Inbound::Frame { connection, msg } => (connection, msg),
            deferred @ (Inbound::Malformed { .. } | Inbound::Progress { .. }) => {
                self.deferred.push_back(deferred);
                return;
            }
            // Fix 2 (adversarial review 2026-08-25), extended by plan Task 4: this used to be
            // `unreachable!()`, reasoning that nothing feeds a `Connected`/`Disconnected` frame
            // into a `ControlInbox`'s channel "as of plan Task 3". True of the in-repo reader
            // thread THEN — **false of the crate's own public surface** even then
            // (`Server::inbound_sender()` is `pub`, `Inbound` is re-exported, `ConnectionId`'s
            // field is `pub`), and false of the in-repo reader thread NOW: `transport::
            // spawn_connection` (Task 4) sends a real `Inbound::Disconnected` at EOF for every
            // connection, `LOCAL` included.
            //
            // Revised at plan Task 7 (spec §1.6, Ruling A6): this arm used to ONLY defer
            // `Connected` until the post-turn drain, reasoning that "nothing at this seam starts
            // a turn or answers on a connection's behalf just because it announced itself." That
            // reasoning held for plan Task 5 alone, but Task 7 breaks it — a brand-new
            // connection's very FIRST inbound event is always `Connected`, sent once by its
            // reader thread before any frame (this enum variant's own doc). Deferring it made
            // the late-joining connection Ruling A6 exists to serve structurally unreachable: it
            // cannot answer a `stream/subscribe` sent to a connection `Connections` has never
            // heard of, so its own `subscribe_at_seam` reply (routed through `send_to` ->
            // `writer_of`) would silently find no writer and vanish — the caller would then
            // block forever reading a response that was never sent.
            //
            // So this now does BOTH: registers immediately (`Connections::connect` is a pure
            // registry insert, `LOCAL` already guarded there) so the seam can serve this
            // connection right away, AND STILL defers the same frame — unlike `Disconnected`
            // immediately below, which truly has nothing left to redo. The reason is
            // `transport::dispatch_loop`'s own `pending: &AtomicUsize` admission counter (its
            // own doc, "paired with `spawn_connection`'s increment"): it is decremented only
            // when *that loop's own* top-level `next_inbound()` observes a `Connected` — which
            // is also, not coincidentally, `ControlInbox::next_inbound`, the same method that
            // drains this deferred queue first, before ever blocking on the channel again. A
            // `Connected` this arm fully consumed and never re-queued would never reach that
            // loop, `pending` would never see its matching decrement, and `dispatch_loop` would
            // spin forever after every connection had long since disconnected (reproduced:
            // `crates/server/tests/multi_client_e2e.rs`'s
            // `a_connection_subscribing_mid_wait_is_sent_the_pending_approval` hangs at its own
            // `dispatch.join()` without this). Re-registering on the eventual redelivery is a
            // harmless overwrite with identical data (`Connections::connect`'s own doc), so
            // deferring in addition to acting now costs nothing beyond that.
            //
            // Mirrors `Server::handle_inbound`'s own `Connected` arm for `LOCAL` specifically
            // (Fix 6b): `Connections::connect` special-cases `LOCAL` into a bare liveness flag,
            // never a retrievable writer (`Connections::connect`'s own doc), so `LOCAL`
            // re-announcing itself mid-turn still needs its writer re-attached to `self.writer`
            // directly — the one slot `send_to` actually reads for `LOCAL` — or a re-handshake
            // arriving mid-turn would silently strand every response meant for it, same bug the
            // baseline commit (`1cc93cb`) fixed for the ordinary pre-turn path.
            Inbound::Connected { connection, writer } => {
                if connection == ConnectionId::LOCAL {
                    self.attach_writer(writer.clone());
                }
                shares
                    .connections
                    .borrow_mut()
                    .connect(connection, writer.clone());
                self.deferred
                    .push_back(Inbound::Connected { connection, writer });
                return;
            }
            Inbound::Disconnected { connection: gone } => {
                if self.evict(gone, shares) {
                    events.push(ControlEvent::Disconnected);
                }
                return;
            }
            Inbound::Store(op, reply) => {
                // concurrent-turns-plan.md Task 2 scaffolding only: nothing sends a `StoreOp`
                // while a turn is running yet (no turn-runner thread exists before Task 3), so
                // deferring here — exactly like `Malformed` above — is behaviourally inert
                // today. Task 3/4's `ControlInbox` router/per-turn-endpoint split (concurrent-
                // turns.md §4.1) is what must answer a `StoreOp` arriving mid-wait immediately
                // instead of deferring it, since THIS type has no `&mut Server` to execute one
                // against — deferring a live turn's own store operation behind another turn's
                // whole approval wait would starve it, which is exactly the split's job to fix.
                self.deferred.push_back(Inbound::Store(op, reply));
                return;
            }
            // concurrent-turns-plan.md Task 3: unreachable in practice today, for the same
            // reason as `Store` immediately above but stronger — `self.turn` (this
            // `TurnContext`) is only ever `Some` while an INLINE turn is polling THIS
            // `ControlInbox` (`begin_turn`'s only caller), and `Server::turn_threads` is a
            // process-wide switch (`Server::enable_turn_threads`'s own doc): once it is `true`
            // every `turn/submit` takes the threaded path, so an inline turn's mid-turn poll
            // and a threaded turn's `TurnFinished` can never coexist on one `Server`. Deferred
            // anyway, exactly like `Store`, so a future `ControlInbox` split (Task 4's own
            // router/per-turn-endpoint work) that DOES let the two coexist inherits a queue
            // that already answers this honestly rather than a silent gap to rediscover.
            finished @ Inbound::TurnFinished { .. } => {
                self.deferred.push_back(finished);
                return;
            }
            // The T3a brief: unreachable in practice for the reason `TurnFinished` just above is
            // — only a `ThreadedUser`, built on a turn THREAD, sends these, and an inline turn's
            // mid-turn poll never coexists with one (`Server::turn_threads` is process-wide).
            // Deferred anyway, like `Store`, so a future split that lets the two coexist inherits
            // a queue that answers honestly. The inline path's own seam is `NoUser`
            // (`install_turn_seams`' caller), which never sends either.
            asked @ (Inbound::Ask { .. } | Inbound::AskTimedOut { .. }) => {
                self.deferred.push_back(asked);
                return;
            }
        };
        // v1 defines no client notifications: an id-less frame is refused uniformly by
        // `handle_emit`, so it defers like any non-control frame rather than being half-acted
        // on here without an id to answer.
        let Some(id) = msg.id else {
            self.deferred.push_back(Inbound::Frame { connection, msg });
            return;
        };

        match msg.request {
            Request::Interrupt { session } => {
                let ctx = self
                    .turn
                    .as_ref()
                    .expect("poll_turn only runs while a turn context is captured");
                if session == ctx.session {
                    // Ack at consumption (spec §6.4.5c): the `TurnControls` contract is that
                    // an `Interrupt` returned from `poll` WILL end the turn at this boundary,
                    // which is what licenses acking before the turn actually closes.
                    // Duplicate interrupts are each acked (latest-wins, idempotent while the
                    // turn is live — §6.4.4's table).
                    self.send_to(
                        connection,
                        ok(Some(id), Response::Interrupted { session }),
                        shares,
                    );
                    events.push(ControlEvent::Interrupt);
                } else {
                    // Naming any session other than the running turn's: that session has no
                    // active turn (§6.4.4's idle-interrupt row applies to it).
                    self.send_to(
                        connection,
                        error_data(Some(id), ErrorData::NoActiveTurn { session }),
                        shares,
                    );
                }
            }
            Request::Steer {
                session,
                channel,
                drain,
                content,
            } => {
                // Fix 1 (CRITICAL, adversarial review 2026-08-25): mid-turn `turn/steer` never
                // reaches `Server::handle_emit`/`route` — it is consumed entirely here — so
                // dispatch.rs's inbound `ContentBlock::Image` gate has to be re-applied at this
                // second entry point, or a steered image would bypass it on its way to `core`
                // and a durable `JournalEvent::SteeringEnqueued`. Checked first, before any
                // session/drain validation, mirroring `handle_emit`'s own ordering (the gate
                // runs before anything else that request could still be refused for).
                //
                // Task 15 deleted the `BLOBS_SERVED` stopgap now that `Capability::Blobs`
                // exists: this reads `self.capabilities` the same way every other capability
                // gate in this file does. `Blobs` is served in both splits (spec §5.2), so this
                // now always passes — that is the correct end state, not a dead branch left
                // behind: a future build that somehow does not serve `Blobs` would still be
                // caught here.
                if !self.capabilities.serves(Capability::Blobs) && content_has_image(&content) {
                    self.send_to(connection, image_blocks_refusal(Some(id)), shares);
                    return;
                }
                let ctx = self
                    .turn
                    .as_mut()
                    .expect("poll_turn only runs while a turn context is captured");
                if session != ctx.session {
                    self.send_to(
                        connection,
                        error_data(Some(id), ErrorData::NoActiveTurn { session }),
                        shares,
                    );
                } else if drain != ctx.drain_mode {
                    // Spec §6.4.5b: refusal, not reinterpretation — the request asked for a
                    // drain mode the running session's queues were not built with.
                    let configured = ctx.drain_mode;
                    self.send_to(
                        connection,
                        error_data(
                            Some(id),
                            ErrorData::SteerRejected {
                                session,
                                requested: drain,
                                configured,
                            },
                        ),
                        shares,
                    );
                } else {
                    // Delivered to `core` at this boundary; the ack (`Response::Steered`)
                    // waits for the durable enqueue to report the minted id back through
                    // `steer_enqueued` — durability precedes the ack (spec §6.4.5b). Plan
                    // Task 6: the originating connection rides along so the ack, once
                    // enqueued, is routed back to whoever actually sent it, not just `LOCAL`.
                    ctx.pending_steers.push_back((id, channel, connection));
                    events.push(ControlEvent::Steer { channel, content });
                }
            }
            Request::ApprovalResponse { approval, .. } => {
                // §6.4.4's unknown-`ApprovalId` row: `-32007`, and nothing pending is burned.
                // A respond reaching THIS arm always names an unknown/stale id — at a step
                // boundary the registry is empty (every `request_approval` exit clears it),
                // and during a wait the matching id is intercepted by `consume_during_wait`
                // before classification, so only mismatches fall through to here.
                self.send_to(
                    connection,
                    error_data(Some(id), ErrorData::Approval { approval }),
                    shares,
                );
            }
            // The T3a brief: `question/respond` is a control method exactly like
            // `approval/respond` — it names no session and must be answered while a turn runs,
            // not deferred behind it. On THIS (inline) path no question can ever be pending
            // (`NoUser`), so a respond reaching this arm names an unknown id: `ErrorData::Question`,
            // the `-32007` row, answered at once.
            Request::QuestionResponse { question, .. } => {
                self.send_to(
                    connection,
                    error_data(Some(id), ErrorData::Question { question }),
                    shares,
                );
            }
            // permission-modes-plan.md Task 6 item 4 (docs/design/permission-modes.md §7.1,
            // Ruling P10): the ONE control frame this seam answers immediately, `pending:
            // true`, rather than deferring to the idle `Server::dispatch_set_mode` path (that
            // method's own doc explains why IT never sees a turn open once this arm exists).
            // The decision itself — Ruling P9a's effective-target idempotence, the append, the
            // fan-out — is the SAME `decide_set_mode`/`fan_out_appended` the off-turn path
            // uses, off `shares.store`/`shares.subs`/`shares.connections` instead of `self`,
            // so the two paths cannot drift apart (`crate::dispatch::decide_set_mode`'s own
            // doc has the full account, including why the cancellation case in Ruling P9a
            // needs no special branch here).
            //
            // A request naming any OTHER session has no turn running at THIS seam (only
            // `ctx.session`'s turn is live here) — deferred exactly like every other
            // non-control frame (spec §6.4.4's last bullet), answered once idle through the
            // ordinary `dispatch_set_mode` path.
            Request::SetMode { session, mode } => {
                let ctx = self
                    .turn
                    .as_ref()
                    .expect("poll_turn only runs while a turn context is captured");
                if session != ctx.session {
                    self.deferred.push_back(Inbound::Frame {
                        connection,
                        msg: ClientMessage {
                            jsonrpc: JsonRpcVersion,
                            id: Some(id),
                            request: Request::SetMode { session, mode },
                        },
                    });
                    return;
                }
                let decision = {
                    let store = shares.store.borrow();
                    store
                        .log(&session)
                        .map(|log| decide_set_mode(log.events(), mode, true))
                };
                let decision = match decision {
                    Ok(decision) => decision,
                    Err(e) => {
                        self.send_to(connection, store_error(Some(id), e, Some(&session)), shares);
                        return;
                    }
                };
                let Some(body) = decision.append else {
                    // Ruling P9/P9a: idempotent — nothing appended, nothing fanned out.
                    self.send_to(
                        connection,
                        ok(
                            Some(id),
                            Response::ModeSet {
                                session,
                                mode,
                                pending: decision.pending,
                            },
                        ),
                        shares,
                    );
                    return;
                };
                let append_result = {
                    let mut store = shares.store.borrow_mut();
                    let at = store.now();
                    store.append(
                        &session,
                        &[EventDraft {
                            at,
                            body: EventBody::Journal(body),
                        }],
                    )
                };
                let seqs = match append_result {
                    Ok(seqs) => seqs,
                    Err(e) => {
                        self.send_to(connection, store_error(Some(id), e, Some(&session)), shares);
                        return;
                    }
                };
                {
                    // Constraint 9's discipline: the three borrows are taken, used, and
                    // dropped together, strictly before `send_to` below ever borrows
                    // `shares.connections` again.
                    let mut store = shares.store.borrow_mut();
                    let mut subs = shares.subs.borrow_mut();
                    let mut connections = shares.connections.borrow_mut();
                    fan_out_appended(
                        &mut store,
                        &mut subs,
                        &mut connections,
                        self.writer.as_ref(),
                        &session,
                        &seqs,
                        &mut |_| {},
                    );
                }
                self.send_to(
                    connection,
                    ok(
                        Some(id),
                        Response::ModeSet {
                            session,
                            mode,
                            pending: decision.pending,
                        },
                    ),
                    shares,
                );
            }
            // Plan Task 5 (spec §1.4, Objection O2): the turn's seams. `initialize` and
            // `stream/subscribe` are the ONLY other requests served here — everything else
            // still defers. Each collects its frames into a local `Vec` first (never a
            // closure capturing `self`, which would conflict with the `self.pending_approval`
            // borrow already live below) and sends them via `send_to` only after the
            // turn-scoped `RefCell` borrows drop, at the end of the inner block —
            // Constraint 9's discipline, extended to this seam.
            Request::Initialize {
                protocol_version, ..
            } => {
                let capabilities = self.capabilities.clone();
                let workspace = self.workspace.clone();
                let build_id = self.build_id.clone();
                let mut frames = Vec::new();
                {
                    let mut connections = shares.connections.borrow_mut();
                    initialize_at_seam(
                        &mut connections,
                        &capabilities,
                        workspace,
                        build_id,
                        connection,
                        id,
                        protocol_version,
                        self.reported_protocol_version,
                        &mut |frame| frames.push(frame),
                    );
                }
                for frame in frames {
                    self.send_to(connection, frame, shares);
                }
            }
            Request::Subscribe { session, from_seq } => {
                // Ruling A6 (plan Task 7, spec §1.6): a pending approval for THIS session is
                // replayed to the newly subscribing connection inside `subscribe_at_seam`
                // itself, so it cannot drift from the idle path's copy of the same logic.
                let mut frames = Vec::new();
                {
                    let mut store = shares.store.borrow_mut();
                    let mut subs = shares.subs.borrow_mut();
                    subscribe_at_seam(
                        &mut store,
                        &mut subs,
                        connection,
                        id,
                        session,
                        from_seq,
                        self.pending_approval.as_mut(),
                        &mut |frame| frames.push(frame),
                    );
                }
                for frame in frames {
                    self.send_to(connection, frame, shares);
                }
            }
            request => {
                // Every other non-control frame waits its turn (spec §6.4.4's last bullet:
                // `session/list`, `session/resume`, `session/create`, every `log/*`): deferred,
                // answered in arrival order after the turn returns (Open Question Q3).
                self.deferred.push_back(Inbound::Frame {
                    connection,
                    msg: ClientMessage {
                        jsonrpc: JsonRpcVersion,
                        id: Some(id),
                        request,
                    },
                });
            }
        }
    }

    /// Pops the FIFO steer-correlation entry and emits `Response::Steered` — called (through
    /// [`LiveControls::steer_enqueued`]) once per delivered `Steer`, in poll order, after
    /// `core`'s durable enqueue reported the minted id back (spec §6.4.5b: durability
    /// precedes the ack).
    fn steer_enqueued(&mut self, item: &SteerItemId, shares: &TurnShares) {
        let ctx = self
            .turn
            .as_mut()
            .expect("steer_enqueued is only called while a turn context is captured");
        let (id, channel, connection) = ctx.pending_steers.pop_front().expect(
            "steer_enqueued is called once per delivered Steer, in poll order \
             (core::TurnControls' contract)",
        );
        let session = ctx.session.clone();
        self.send_to(
            connection,
            ok(
                Some(id),
                Response::Steered {
                    session,
                    item: item.clone(),
                    channel,
                },
            ),
            shares,
        );
    }

    /// Pushes control events back onto the latch (subagents-plan.md Task 9, subagents.md §9):
    /// [`DelegatedControls`] calls this for everything it consumes from a child's boundary poll
    /// that belongs to the PARENT — an `Interrupt`/`Disconnected` (after ALSO returning it to
    /// the child) or a `Steer` (INSTEAD of returning it). [`ControlInbox::poll_turn`] drains
    /// `self.latched` first on every call, so whichever `TurnControls` polls next — the
    /// parent's own [`LiveControls`] once the child settles and control returns to the parent's
    /// step loop — sees the re-latched event before anything newly arrived on the channel,
    /// preserving pipe order.
    pub(crate) fn relatch(&mut self, events: impl IntoIterator<Item = ControlEvent>) {
        self.latched.extend(events);
    }

    /// Spec §6.4.5a in full — the blocking approval wait behind [`ChannelApprover`]. Mints
    /// the next `ApprovalId`, **broadcasts `Notification::ApprovalRequest` to every connection
    /// subscribed to the approval's session** (plan Task 6, spec §1.5's Ruling A4 — not just
    /// the turn's own originating connection), records the registry (including exactly who it
    /// was sent to), then blocks on the inbox with deadline [`APPROVAL_TIMEOUT`]. The gate's
    /// `ApprovalRequested` journal event was appended — and therefore flushed as
    /// `stream/event`, §6.4.2 — before `core` consulted the approver, so the wire order of the
    /// worked example in §6.4.6 holds by construction.
    ///
    /// Every exit clears the registry; every non-decision exit fails closed
    /// (Global Constraint 1): timeout → `TimedOut`, interrupt/disconnect → `Cancelled` —
    /// `core`'s gate maps both to a synthetic deny, so no path ever runs an unapproved call.
    /// `approval/resolved` is emitted to every recipient — including the winner, spec §1.5's
    /// rejected alternative 2's "one dismissal path, not two" — at the ONE point below where
    /// every exit converges, right before the registry actually clears; a
    /// `debug_assert!` in [`ControlInbox::end_turn`] would catch a future exit path that
    /// forgot this.
    fn request_approval(
        &mut self,
        prompt: ApprovalPrompt,
        shares: &TurnShares,
        fallback: &mut dyn Approver,
    ) -> ApprovalDecision {
        // The fallback guard (server-collapse-plan.md Task 1, `an_ask_with_no_connection_
        // to_ask_falls_back_to_the_built_approver_immediately`): evaluated at Ask time (not
        // at turn start, since a connection can attach mid-turn), the FIRST act of this
        // method. An `ApprovalId` is learnable only through the `approval/request`
        // notification just below, which reaches only a subscribed connection — with no
        // attached `LOCAL` writer (`self.writer.is_none()`) AND an idle `Connections`
        // (`shares.connections`'s only entry is the permanent, disconnected `LOCAL` row),
        // there is no present recipient and, because a late joiner can only arrive as a real
        // `Inbound::Connected` from a transport this bare/bare-shaped server has none of, no
        // future one either (Ruling A6, `classify_mid_turn`'s `Connected` arm). Waiting
        // `APPROVAL_TIMEOUT` for an answer to a question provably nobody heard is
        // fail-*stuck*, not fail-safe — so this mints no `ApprovalId`, broadcasts nothing,
        // and asks `fallback` (the approver `dispatch_submit_turn` built from ingredients,
        // before substituting `ChannelApprover` in) instead, returning its decision
        // immediately.
        //
        // The one genuine production behaviour change (recorded here per the plan; also owed
        // to server-crate.md §6.4.5a, not yet amended — code-only pass): a controls-bearing
        // daemon whose last connection left mid-turn now denies a subsequent `Ask` INSTANTLY
        // via the ingredients-built approver (`DenyingApprover` in production,
        // `SyntheticReason::Denied`) instead of stalling the full 30 minutes and denying via
        // `ApprovalDecision::TimedOut`/`SyntheticReason::ApprovalTimeout`. Strictly better;
        // still fail-closed; the turn was going to abort at the next boundary poll anyway
        // once that poll observes the same idle `Connections` (§6.4.3's disconnect row).
        if self.writer.is_none() && shares.connections.borrow().is_idle() {
            return fallback.request(prompt);
        }

        let session = self
            .turn
            .as_ref()
            .expect("the approver is only consulted while a turn context is captured")
            .session
            .clone();
        let approval = ApprovalId(self.next_approval);
        self.next_approval += 1;
        let wire_prompt = WireApprovalPrompt {
            matched_check: self
                .turn
                .as_ref()
                .and_then(|turn| turn.checks.as_ref())
                .and_then(|checks| checks.matched_command(&prompt)),
            check_mismatch: self
                .turn
                .as_ref()
                .and_then(|t| t.checks.as_ref())
                .and_then(|checks| checks.mismatch(&prompt)),
            call: prompt.call.id,
            // The WHAT, carried through unnarrowed (spec §6.4.5a, amended 2026-08-22).
            // This used to stop at `call`, dropping the `name`/`args` `core`'s
            // `ApprovalPrompt` already carried — so the client could only show a tool-call
            // id and the policy's reason, and a human was asked to authorise a command
            // nothing on screen named. Verbatim clone, no summarising: what is approved
            // and what runs must be the same text.
            name: prompt.call.name.clone(),
            args: prompt.call.args.clone(),
            summary: prompt.summary,
            policy: POLICY_LABEL.to_string(),
        };

        // Broadcast (Ruling A4). Constraint 9's discipline, extended to this seam: collect the
        // target senders while `subs`/`connections` are borrowed, drop both borrows, THEN
        // send — never while either is still live.
        let local_writer = self.writer.clone();
        let targets: Vec<(ConnectionId, Option<Sender<ServerMessage>>)> = {
            let subs = shares.subs.borrow();
            let connections = shares.connections.borrow();
            subs.subscribers(&session)
                .map(|connection| {
                    let sender = if connection == ConnectionId::LOCAL {
                        local_writer.clone()
                    } else {
                        connections.writer_of(connection)
                    };
                    (connection, sender)
                })
                .collect()
        };
        let mut sent_to = Vec::new();
        for (connection, sender) in targets {
            let frame = notification(Notification::ApprovalRequest {
                approval,
                session: session.clone(),
                request: wire_prompt.clone(),
            });
            let delivered = sender.is_some_and(|writer| writer.send(frame).is_ok());
            if delivered {
                sent_to.push(connection);
            } else if self.evict(connection, shares) {
                self.latched.push(ControlEvent::Disconnected);
            }
        }
        self.pending_approval = Some(PendingApproval {
            approval,
            session: session.clone(),
            prompt: wire_prompt,
            sent_to,
        });

        // A fixed deadline from the wait's start: mismatched responds, buffered steers, and
        // deferred frames do NOT extend it (spec §6.4.5a — "blocks on the inbox with deadline
        // `APPROVAL_TIMEOUT`").
        let deadline = Instant::now() + self.approval_timeout;
        let decision = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break ApprovalDecision::TimedOut;
            }
            match self.channel.recv_timeout(remaining) {
                Ok(inbound) => {
                    if let Some(decision) = self.consume_during_wait(inbound, approval, shares) {
                        break decision;
                    }
                }
                Err(RecvTimeoutError::Timeout) => break ApprovalDecision::TimedOut,
                // Reader EOF mid-wait: `Cancelled` here; the boundary poll's own `try_recv`
                // re-observes the closed channel and surfaces `Disconnected`, aborting the
                // turn at that seam (spec §6.4.3's disconnect row).
                Err(RecvTimeoutError::Disconnected) => break ApprovalDecision::Cancelled,
            }
        };

        // `approval/resolved` on every exit path (Ruling A4): `sent_to` here also carries any
        // Ruling-A6 late joiner `subscribe_at_seam` appended to it during the wait (plan
        // Task 7) — read AFTER the loop, so it is the final set, not the broadcast's original
        // one. Best-effort per recipient (`send_to`'s own eviction rule): an already-evicted
        // connection is simply absent from the next attempt.
        let recipients = self
            .pending_approval
            .as_ref()
            .expect("set immediately above; nothing else clears it before this point")
            .sent_to
            .clone();
        for connection in recipients {
            self.send_to(
                connection,
                notification(Notification::ApprovalResolved {
                    approval,
                    session: session.clone(),
                }),
                shares,
            );
        }
        self.pending_approval = None;
        decision
    }

    /// One frame received while blocked in the approval wait (spec §6.4.5a step 4). A
    /// matching `approval/respond` is intercepted here — `Response::ApprovalRecorded` acked
    /// to the connection that sent it, decision returned (the registry itself is cleared once,
    /// by `request_approval`, after `approval/resolved` goes out — never here, or the
    /// broadcast's `sent_to` would already be gone by the time that emission reads it);
    /// everything else flows through [`ControlInbox::classify_mid_turn`] unchanged (mismatched
    /// respond → `-32007`, keep waiting, regardless of which connection sent it — spec §1.7,
    /// consequence 1; steer → validated, acked-on-enqueue entry buffered, event latched for
    /// the next boundary poll; interrupt → acked, latched, and the wait ends `Cancelled`;
    /// `initialize`/`stream/subscribe` → served, Ruling A6 included; non-control frames
    /// defer). Returns `Some` when the wait is over.
    fn consume_during_wait(
        &mut self,
        inbound: Inbound,
        pending: ApprovalId,
        shares: &TurnShares,
    ) -> Option<ApprovalDecision> {
        if let Inbound::Frame { connection, msg } = &inbound
            && let Some(id) = &msg.id
            && let Request::ApprovalResponse { approval, decision } = &msg.request
            && *approval == pending
        {
            let (connection, id, decision) = (*connection, id.clone(), *decision);
            self.send_to(
                connection,
                ok(Some(id), Response::ApprovalRecorded { approval: pending }),
                shares,
            );
            return Some(decision);
        }
        let mut events = Vec::new();
        self.classify_mid_turn(inbound, &mut events, shares);
        let ends_wait = events
            .iter()
            .any(|e| matches!(e, ControlEvent::Interrupt | ControlEvent::Disconnected));
        self.latched.extend(events);
        if ends_wait {
            // The interrupt was acked and latched above; the gate denies this call as
            // `Aborted` and the latched event ends the turn at the next boundary
            // (spec §6.4.5a step 4).
            Some(ApprovalDecision::Cancelled)
        } else {
            None
        }
    }
}

/// The server-side `core::TurnControls` (server-split-plan.md Task 7): a per-turn view over
/// the shared [`ControlInbox`]. Constructed by `dispatch_submit_turn` after
/// [`ControlInbox::begin_turn`] captured the turn context, handed to `Agent::set_controls`,
/// and dropped when the turn returns.
///
/// The inbox is shared for the turn's duration as `Rc<RefCell<_>>` (Task 10): the boundary
/// poll (this type) and the approval wait ([`ChannelApprover`], which `Agent` owns as a
/// `Box<dyn Approver>` and therefore cannot borrow) consume the SAME channel at the turn's
/// two blocking seams, never concurrently — `Server` is single-threaded by type (§2.3), the
/// `Rc` never crosses a thread, and `dispatch_submit_turn` unwraps it back into plain
/// ownership the moment the turn returns.
pub(crate) struct LiveControls {
    /// The turn-scoped share of the inbox, disjoint by `RefCell` dynamic borrows from
    /// [`ChannelApprover`]'s (the two seams never overlap: the gate's approval wait sits
    /// strictly inside a step, the boundary poll strictly between steps).
    pub(crate) inbox: Rc<RefCell<ControlInbox>>,
    /// The turn-scoped store/subs/connections shares (plan Task 5) — see [`TurnShares`]'s own
    /// doc for why these live here rather than on `ControlInbox`/`TurnContext`.
    pub(crate) shares: TurnShares,
}

impl TurnControls for LiveControls {
    fn poll(&mut self) -> Vec<ControlEvent> {
        self.inbox.borrow_mut().poll_turn(&self.shares)
    }

    fn steer_enqueued(&mut self, item: &SteerItemId) {
        self.inbox.borrow_mut().steer_enqueued(item, &self.shares);
    }
}

/// The CHILD's `core::TurnControls` (subagents-plan.md Task 9, subagents.md §9): polls the SAME
/// shared [`ControlInbox`] the parent's [`LiveControls`] does — through the identical
/// `poll_turn`/`classify_mid_turn` seam, so `initialize` and `stream/subscribe` keep being
/// served at the child's own step boundaries exactly as they are at the parent's (`ControlInbox`
/// already has the mechanism: `latched`, drained at the top of every poll — re-latching is a
/// `push`) — but consumes NOTHING that belongs to the parent; every event it takes out, it puts
/// back:
///
/// - [`ControlEvent::Interrupt`]/[`ControlEvent::Disconnected`]: returned to the child
///   (`core::turn`'s loop ends the child's turn `Aborted` at this boundary) **and** pushed back
///   onto [`ControlInbox::latched`] via [`ControlInbox::relatch`], so the PARENT's own next
///   boundary poll — `LiveControls`, once the child has settled and control has returned to the
///   parent's step loop — sees the identical event and ends the parent too. One `turn/interrupt`
///   in, one ack, two orderly aborts out, innermost first (subagents.md §9's table).
/// - [`ControlEvent::Steer`]: **never** returned to the child — content typed into the PARENT's
///   composer must never appear in a transcript the human watching the child cannot see.
///   Re-latched immediately instead, so it reaches the parent's `SteeringQueues` at the
///   parent's OWN next boundary through the ordinary path. `classify_mid_turn`'s `Request::
///   Steer` arm already validated it against the running turn's context — which is the
///   parent's, for the child's entire run ([`ControlInbox::begin_turn`]'s own doc) — the moment
///   it was classified, regardless of which `TurnControls` was polling; re-latching only
///   changes who ACTS on the already-queued `ControlEvent`, never who it was validated against
///   or the FIFO correlation entry `classify_mid_turn` already pushed for it.
pub(crate) struct DelegatedControls {
    /// The SAME turn-scoped share [`LiveControls::inbox`] holds — see that field's own doc for
    /// the sharing contract.
    pub(crate) inbox: Rc<RefCell<ControlInbox>>,
    /// The SAME turn-scoped store/subs/connections shares — see [`TurnShares`]'s own doc.
    pub(crate) shares: TurnShares,
}

impl TurnControls for DelegatedControls {
    fn poll(&mut self) -> Vec<ControlEvent> {
        let events = self.inbox.borrow_mut().poll_turn(&self.shares);
        let mut to_child = Vec::with_capacity(events.len());
        let mut to_parent = Vec::new();
        for event in events {
            match event {
                ControlEvent::Interrupt | ControlEvent::Disconnected => {
                    to_parent.push(event.clone());
                    to_child.push(event);
                }
                steer @ ControlEvent::Steer { .. } => to_parent.push(steer),
            }
        }
        if !to_parent.is_empty() {
            self.inbox.borrow_mut().relatch(to_parent);
        }
        to_child
    }

    fn steer_enqueued(&mut self, _item: &SteerItemId) {
        // Never reached: `poll` never returns a `Steer` to the child (this type's own doc) —
        // steers are re-latched, not delivered — so `core::turn`'s loop, the only caller of
        // this callback (once per `ControlEvent::Steer` it was actually handed), never has one
        // to report through a `DelegatedControls`. A no-op, mirroring `NoControls::
        // steer_enqueued`'s own reasoning for the identical vacuous case.
    }
}

/// The channel-backed `core::Approver` (spec §6.4.5a, server-split-plan.md Task 10): the
/// interactive approver `dispatch_submit_turn` substitutes for the ingredients-built one on
/// every controls-bearing server. On every `Ask` the gate appends `ApprovalRequested`
/// first (streamed at append time, §6.4.2), then this type mints the `ApprovalId`, pushes
/// the `approval/request` notification, and blocks on the shared inbox until the client's
/// `approval/respond`, a timeout ([`APPROVAL_TIMEOUT`]), an interrupt, or a disconnect —
/// see [`ControlInbox::request_approval`] for the wait-loop rulings. It appends NO journal
/// events of its own: `ApprovalRequested`/`ApprovalDecided` stay `core`'s
/// (`orchestrator::gate`), exactly once each.
///
/// **Carries the ingredients-built approver as its own fallback (server-collapse-plan.md
/// Task 1)** — no longer discarded by `dispatch_submit_turn` the way it was before every
/// `Server` owned a control inbox. `ControlInbox::request_approval` calls into it directly,
/// bypassing the wait entirely, when nothing could possibly hear the broadcast (its own doc
/// has the argument). Fail-safe either way: on a production build the ingredients-built
/// approver is `DenyingApprover` (Global Constraint 1) unless a real one was configured.
pub(crate) struct ChannelApprover {
    /// The turn-scoped share of the inbox — see [`LiveControls::inbox`] for the sharing
    /// contract.
    pub(crate) inbox: Rc<RefCell<ControlInbox>>,
    /// The turn-scoped store/subs/connections shares (plan Task 5) — see [`TurnShares`]'s own
    /// doc for why these live here rather than on `ControlInbox`/`TurnContext`.
    pub(crate) shares: TurnShares,
    /// The approver `dispatch_submit_turn` built from ingredients before substituting this
    /// type in (server-collapse-plan.md Task 1) — consulted instead of waiting when
    /// [`ControlInbox::request_approval`]'s fallback guard fires. Production: `DenyingApprover`
    /// unless a real approver was configured (fail-safe, Global Constraint 1).
    pub(crate) fallback: Box<dyn Approver>,
}

impl Approver for ChannelApprover {
    fn request(&mut self, prompt: ApprovalPrompt) -> ApprovalDecision {
        // The borrow is held across the blocking wait: sound because the dispatch thread is
        // the only accessor of the `RefCell` and it is *here* until the wait returns; the
        // reader thread feeds the channel's `Sender`, never the inbox.
        self.inbox
            .borrow_mut()
            .request_approval(prompt, &self.shares, self.fallback.as_mut())
    }
}

// =========================================================================================
// concurrent-turns-plan.md Task 4: the THREADED half of the split (concurrent-turns.md §4.1,
// "`ControlInbox` splits into a router and a per-turn endpoint"). Dispatch keeps the router
// (`Server.turns: BTreeMap<SessionId, LiveTurn>` — each entry now also carrying the turn's own
// `Sender<RoutedControl>` and, at most, one `PendingApprovalRouting` — plus
// `Server.turn_approvals: BTreeMap<ApprovalId, SessionId>` and the SAME `next_approval` minter
// `self.controls` (this module's `ControlInbox`, never taken for a threaded turn — only an
// INLINE turn's `dispatch_submit_turn_inline` ever moves it out via `std::mem::replace`) already
// owns for the inline path — see `ControlInbox::mint_approval`, below. Each turn thread owns a
// [`RoutedInbox`] — its own `Receiver<RoutedControl>`, its own latch, its own pending-steer FIFO
// — through [`ThreadedControls`] (the boundary poll) and [`ThreadedApprover`] (the approval
// wait), exactly mirroring [`LiveControls`]/[`ChannelApprover`]'s relationship to the shared
// inline `ControlInbox`, except that NOTHING here is `Rc<RefCell<_>>`-shared with dispatch —
// every send crosses the SAME `Inbound`/`StoreOp` channel round trip [`crate::turnsink::TurnSink`]
// already uses, because that channel is the only thing connecting the two threads.
// =========================================================================================

/// One control input routed from dispatch to a single running turn thread (concurrent-turns-
/// plan.md Task 4) — the threaded counterpart of the raw [`Inbound::Frame`]s
/// [`ControlInbox::classify_mid_turn`] intercepts for the inline path. Built by `dispatch::route`
/// once it has already validated everything dispatch alone can answer (the session names a live
/// threaded turn, the image gate, the drain-mode match) — a turn thread that receives one of
/// these never has to re-validate it.
#[derive(Debug)]
pub(crate) enum RoutedControl {
    /// A validated `turn/steer`, carrying the ORIGINATING request's own correlation
    /// (`request`/`connection`) so [`RoutedInbox::poll`] can queue it for
    /// [`ThreadedControls::steer_enqueued`]'s own ack — the identical FIFO
    /// [`TurnContext::pending_steers`] carries for the inline path, just relocated onto the
    /// turn-thread-local [`RoutedInbox`] instead of the shared `ControlInbox`.
    Steer {
        /// Which steering channel the content arrived on.
        channel: SteerChannel,
        /// The steering content, exactly as the client sent it (already past the image gate).
        content: Vec<ContentBlock>,
        /// The original `turn/steer` request's own id — what the eventual `Response::Steered`
        /// correlates against.
        request: RequestId,
        /// Who sent it — who the eventual ack routes back to.
        connection: ConnectionId,
    },
    /// A `turn/interrupt` for this session — already acked by dispatch at consumption
    /// (`route`'s own arm, mirroring `classify_mid_turn`'s identical "ack at consumption"
    /// rationale: the `TurnControls` contract guarantees an `Interrupt` `poll` returns WILL end
    /// the turn at this boundary).
    Interrupt,
    /// A matched `approval/respond`, routed in by `route`'s `Request::ApprovalResponse` arm
    /// once it found `approval` in `Server.turn_approvals` naming THIS session. Carries the
    /// `ApprovalId` so [`ThreadedApprover::request`]'s wait loop can tell a genuine match from a
    /// stale one (there is at most one approval pending per turn, but a decision for an OLDER,
    /// already-resolved approval could theoretically still be in flight on this same channel).
    ApprovalDecision {
        /// The approval this decision answers.
        approval: ApprovalId,
        /// What the client (or, transitively, whatever answered on its behalf) decided.
        decision: ApprovalDecision,
    },
}

/// The turn-thread-local receiver plus the small amount of state
/// [`ThreadedControls`]/[`ThreadedApprover`] share (concurrent-turns-plan.md Task 4) — confined
/// to the turn thread itself, via `Rc<RefCell<_>>`, exactly the way the inline [`ControlInbox`]
/// is confined to the dispatch thread for a turn's duration: the boundary poll and the approval
/// wait never run concurrently on one turn thread (`LiveControls`/`ChannelApprover`'s own doc
/// makes the identical claim for the inline pair), so sharing this via `RefCell` rather than
/// `Mutex` is sound, and cheaper.
pub(crate) struct RoutedInbox {
    /// This turn's own end of the per-turn channel `Server.turns`'s `LiveTurn` entry holds the
    /// `Sender` half of.
    rx: Receiver<RoutedControl>,
    /// Control events an approval wait consumed that belong to the NEXT boundary poll instead —
    /// a `Steer` (never delivered to the wait itself) or an `Interrupt` (acked by dispatch
    /// already; still owed to `core`'s own step loop so the turn actually ends at the next
    /// boundary) — drained FIRST by [`RoutedInbox::poll`], mirroring `ControlInbox.latched`'s
    /// identical role for the inline pair.
    latched: Vec<ControlEvent>,
    /// FIFO correlation for delivered steers, popped by
    /// [`ThreadedControls::steer_enqueued`]/[`ThreadedApprover::request`]'s own wait loop —
    /// the threaded counterpart of `TurnContext::pending_steers`.
    pending_steers: VecDeque<(RequestId, SteerChannel, ConnectionId)>,
}

impl RoutedInbox {
    pub(crate) fn new(rx: Receiver<RoutedControl>) -> Self {
        RoutedInbox {
            rx,
            latched: Vec::new(),
            pending_steers: VecDeque::new(),
        }
    }

    /// Non-blocking drain — [`TurnControls::poll`]'s own contract (`crates/core/src/
    /// controls.rs`): an empty `Vec` means "nothing pending", never "wait". Mirrors
    /// `ControlInbox::poll_turn` minus everything that method needs `TurnShares` for (this
    /// type never touches `Connections`/`Subscriptions`/`SessionStore` at all — every send
    /// dispatch alone can answer already happened before this turn ever saw the frame).
    fn poll(&mut self) -> Vec<ControlEvent> {
        let mut events: Vec<ControlEvent> = self.latched.drain(..).collect();
        loop {
            match self.rx.try_recv() {
                Ok(RoutedControl::Steer {
                    channel,
                    content,
                    request,
                    connection,
                }) => {
                    self.pending_steers
                        .push_back((request, channel, connection));
                    events.push(ControlEvent::Steer { channel, content });
                }
                Ok(RoutedControl::Interrupt) => events.push(ControlEvent::Interrupt),
                // An `ApprovalDecision` reaching the boundary poll means the wait it was meant
                // for already gave up — by timeout or by a latched interrupt — before this
                // decision arrived on the pipe: `Server.turn_approvals` no longer names it (the
                // matching `StoreOp::ResolveApproval` already cleared it), so `route` could not
                // have routed a SECOND one for the SAME id. Dropped, not queued: nothing on this
                // seam is ever waiting for a decision outside an active wait.
                Ok(RoutedControl::ApprovalDecision { .. }) => {}
                Err(TryRecvError::Empty) => break,
                // Dispatch's `Sender<RoutedControl>` clone (held by `LiveTurn`) closing means
                // dispatch itself is gone — no `ControlEvent::Disconnected` is synthesized here:
                // concurrent-turns.md §4.2.1's own repair means a disconnect (even dispatch's own
                // channel going away) no longer ends a turn by itself; the turn simply stops
                // hearing control input and runs to whatever `core` end it reaches on its own.
                Err(TryRecvError::Disconnected) => break,
            }
        }
        events
    }

    /// Pops the FIFO steer-correlation entry — called once per delivered
    /// `ControlEvent::Steer`, in poll order (`core::TurnControls`'s own contract), by
    /// [`ThreadedControls::steer_enqueued`].
    fn pop_pending_steer(&mut self) -> (RequestId, SteerChannel, ConnectionId) {
        self.pending_steers.pop_front().expect(
            "steer_enqueued is called once per delivered Steer, in poll order \
             (core::TurnControls' contract)",
        )
    }
}

/// The server-side `core::TurnControls` for a THREADED turn (concurrent-turns-plan.md Task 4) —
/// [`LiveControls`]'s counterpart, over a [`RoutedInbox`] instead of the shared `ControlInbox`.
/// Constructed by `Server::spawn_turn_thread`, handed to `Agent::set_controls`, and dropped when
/// the turn thread's closure returns.
pub(crate) struct ThreadedControls {
    inbox: Rc<RefCell<RoutedInbox>>,
    /// A clone of `Server::inbound_sender()` — the SAME channel [`crate::turnsink::TurnSink`]
    /// sends `StoreOp`s on, per this module's own doc on why control input and store ops share
    /// one channel (`std::sync::mpsc` has no `select`).
    ops: Sender<Inbound>,
    session: SessionId,
}

impl ThreadedControls {
    pub(crate) fn new(
        inbox: Rc<RefCell<RoutedInbox>>,
        ops: Sender<Inbound>,
        session: SessionId,
    ) -> Self {
        ThreadedControls {
            inbox,
            ops,
            session,
        }
    }
}

impl TurnControls for ThreadedControls {
    fn poll(&mut self) -> Vec<ControlEvent> {
        self.inbox.borrow_mut().poll()
    }

    fn steer_enqueued(&mut self, item: &SteerItemId) {
        let (request, channel, connection) = self.inbox.borrow_mut().pop_pending_steer();
        // Fire-and-forget (`StoreOp::SteerAcked`'s own doc): only dispatch can reach a
        // connection's writer, so this hands the actual send off and moves on — `core`'s own
        // `steer_enqueued` callback has nothing to return.
        let (reply_tx, _replies) = mpsc::channel();
        let _ = self.ops.send(Inbound::Store(
            StoreOp::SteerAcked {
                session: self.session.clone(),
                connection,
                request,
                channel,
                item: item.clone(),
            },
            reply_tx,
        ));
    }
}

/// The channel-backed `core::Approver` for a THREADED turn (concurrent-turns-plan.md Task 4) —
/// [`ChannelApprover`]'s counterpart. Mints through [`StoreOp::MintApproval`] (dispatch does the
/// actual mint/broadcast/registry-insert — only dispatch can reach `Connections`/
/// `Subscriptions`), then blocks THIS turn thread on its own [`RoutedInbox`] for a matching
/// [`RoutedControl::ApprovalDecision`], exactly as [`ChannelApprover`] blocks the dispatch thread
/// on the shared inbox for the inline path. Every exit reports back via
/// [`StoreOp::ResolveApproval`] so dispatch can emit `approval/resolved` and clear its own
/// registry — the ONE point every exit path converges on, mirroring
/// `ControlInbox::request_approval`'s identical discipline.
pub(crate) struct ThreadedApprover {
    inbox: Rc<RefCell<RoutedInbox>>,
    ops: Sender<Inbound>,
    session: SessionId,
    /// The ingredients-built approver (`Agent::new`'s own `approver` parameter, before this type
    /// wrapped it) — consulted directly, exactly like [`ChannelApprover::fallback`], whenever
    /// nothing could mint (`ApprovalReply::NoListener`) or the round trip to dispatch itself
    /// fails (dispatch is gone — `TurnSink::send`'s own `dispatch_gone` reasoning, fail-closed).
    fallback: Box<dyn Approver>,
    /// The effective approval-wait timeout — [`ControlInbox::approval_timeout`], read on
    /// dispatch and handed in at construction (`Server::spawn_turn_thread`). Routing debug fix:
    /// this used to be the bare [`APPROVAL_TIMEOUT`] constant, unconditionally, so
    /// `Server::set_approval_timeout` (a test seam `ControlInbox::request_approval`, the inline
    /// path's own wait, already honors) had NO effect here — a threaded turn's `Ask` blocked
    /// out the full 30-minute production constant regardless of what a test injected.
    timeout: Duration,
}

impl ThreadedApprover {
    pub(crate) fn new(
        inbox: Rc<RefCell<RoutedInbox>>,
        ops: Sender<Inbound>,
        session: SessionId,
        fallback: Box<dyn Approver>,
        timeout: Duration,
    ) -> Self {
        ThreadedApprover {
            inbox,
            ops,
            session,
            fallback,
            timeout,
        }
    }
}

impl Approver for ThreadedApprover {
    fn request(&mut self, prompt: ApprovalPrompt) -> ApprovalDecision {
        let (reply_tx, replies) = mpsc::channel();
        if self
            .ops
            .send(Inbound::Store(
                StoreOp::MintApproval {
                    session: self.session.clone(),
                    request: prompt.clone(),
                },
                reply_tx,
            ))
            .is_err()
        {
            // Dispatch is gone. Fail closed via the ingredients-built approver, the identical
            // answer a `NoListener` mint gets just below.
            return self.fallback.request(prompt);
        }
        let approval = match replies.recv() {
            Ok(StoreReply::Approval(ApprovalReply::Minted(id))) => id,
            Ok(StoreReply::Approval(ApprovalReply::NoListener)) => {
                return self.fallback.request(prompt);
            }
            // Dispatch answered with some OTHER `StoreOp`'s reply shape, which `Server::
            // handle_store_op` never does for `MintApproval` — or dropped the reply without
            // answering at all (a dispatch-side panic, the same condition `TurnSink::send`'s
            // own `dispatch_gone()` names). Either way, fail closed via the fallback rather than
            // propagate a mismatch this seam has no `Result` to carry.
            Ok(
                StoreReply::Appended(_)
                | StoreReply::AppendedBatch(_)
                | StoreReply::Context(_)
                | StoreReply::SummaryContext(_)
                | StoreReply::Blob(_)
                | StoreReply::ChildBegun(_)
                | StoreReply::SessionSummary(_)
                | StoreReply::TodoReinjection(_)
                | StoreReply::Ack,
            )
            | Err(_) => return self.fallback.request(prompt),
        };

        let deadline = Instant::now() + self.timeout;
        let decision = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break ApprovalDecision::TimedOut;
            }
            let next = self.inbox.borrow_mut().rx.recv_timeout(remaining);
            match next {
                Ok(RoutedControl::ApprovalDecision {
                    approval: a,
                    decision,
                }) if a == approval => break decision,
                // A decision for an approval this wait never minted (already resolved, from an
                // earlier wait on this same turn) — stale, keep waiting for the real one.
                Ok(RoutedControl::ApprovalDecision { .. }) => {}
                Ok(RoutedControl::Interrupt) => {
                    // Latched for the NEXT boundary poll — `core`'s own step loop still needs
                    // to see this and end the turn there (spec §6.4.5a step 4: the gate denies
                    // THIS call as `Aborted`; the latched event ends the turn next).
                    self.inbox
                        .borrow_mut()
                        .latched
                        .push(ControlEvent::Interrupt);
                    break ApprovalDecision::Cancelled;
                }
                Ok(RoutedControl::Steer {
                    channel,
                    content,
                    request,
                    connection,
                }) => {
                    // Never delivered to the wait itself (spec §6.4.5a step 4: buffered for the
                    // next boundary poll) — queued exactly like `RoutedInbox::poll`'s own Steer
                    // arm would, then the wait keeps blocking for the real answer.
                    let mut inbox = self.inbox.borrow_mut();
                    inbox
                        .pending_steers
                        .push_back((request, channel, connection));
                    inbox.latched.push(ControlEvent::Steer { channel, content });
                }
                Err(RecvTimeoutError::Timeout) => break ApprovalDecision::TimedOut,
                // Dispatch's `Sender<RoutedControl>` clone closing mid-wait: dispatch is gone.
                // `Cancelled`, mirroring `ControlInbox::request_approval`'s identical "reader
                // EOF mid-wait" answer.
                Err(RecvTimeoutError::Disconnected) => break ApprovalDecision::Cancelled,
            }
        };

        // Fire-and-forget (`StoreOp::ResolveApproval`'s own doc): dispatch does the actual
        // `approval/resolved` broadcast and registry clear; this turn thread does not wait for
        // it before returning `decision` to `core`'s gate.
        let (reply_tx, _replies) = mpsc::channel();
        let _ = self.ops.send(Inbound::Store(
            StoreOp::ResolveApproval {
                session: self.session.clone(),
                approval,
            },
            reply_tx,
        ));
        decision
    }
}

/// The CHILD's `core::TurnControls` for a THREADED blocking child (concurrent-turns-plan.md
/// Task 4) — [`DelegatedControls`]'s counterpart, over a [`RoutedInbox`] instead of the shared
/// inline `ControlInbox`. Polls the SAME shared `RoutedInbox` the parent's own
/// [`ThreadedControls`] does — a blocking child runs on the SAME turn thread, inside the
/// parent's own tool call (concurrent-turns.md §6, Global Constraint 16: "same turn-runner
/// thread, same registry entry"), so the parent's `LiveTurn.controls` `Sender` is the only
/// per-turn channel that exists; there is no separate child registry entry for `route` to have
/// routed anything to in the first place.
///
/// **"Give both, take neither" — the exact contract [`DelegatedControls`]'s own doc states,
/// reproduced here because the mechanism is identical, just over a different `Rc`:** an
/// `Interrupt` is returned to the child (so the child's OWN step loop ends it `Aborted` at this
/// boundary) AND re-latched (`RoutedInbox.latched`) for the parent's next poll, once control
/// returns to it — one `turn/interrupt` in, one ack (at DISPATCH, `route`'s own arm), two
/// orderly aborts out, innermost first (subagents.md §9's table). A `Steer` is NEVER returned
/// to the child (content typed into the parent's composer must never appear in a transcript the
/// human watching the child cannot see) — re-latched instead, so it reaches the parent's own
/// `SteeringQueues` at the parent's next boundary. The FIFO steer-correlation entry
/// (`RoutedInbox.pending_steers`) was already pushed by the SAME underlying
/// `RoutedInbox::poll()` call this wraps, regardless of which `TurnControls` invoked it, so the
/// parent's own later `ThreadedControls::steer_enqueued` pops the correct entry with no extra
/// plumbing — the identical property `DelegatedControls`/the shared `ControlInbox` already
/// have for the inline path.
pub(crate) struct RoutedDelegatedControls {
    inbox: Rc<RefCell<RoutedInbox>>,
}

impl RoutedDelegatedControls {
    pub(crate) fn new(inbox: Rc<RefCell<RoutedInbox>>) -> Self {
        RoutedDelegatedControls { inbox }
    }
}

impl TurnControls for RoutedDelegatedControls {
    fn poll(&mut self) -> Vec<ControlEvent> {
        let events = self.inbox.borrow_mut().poll();
        let mut to_child = Vec::with_capacity(events.len());
        let mut to_parent = Vec::new();
        for event in events {
            match event {
                ControlEvent::Interrupt | ControlEvent::Disconnected => {
                    to_parent.push(event.clone());
                    to_child.push(event);
                }
                steer @ ControlEvent::Steer { .. } => to_parent.push(steer),
            }
        }
        if !to_parent.is_empty() {
            self.inbox.borrow_mut().latched.extend(to_parent);
        }
        to_child
    }

    fn steer_enqueued(&mut self, _item: &SteerItemId) {
        // Never reached: `poll` never returns a `Steer` to the child (this type's own doc) —
        // steers are re-latched, not delivered — so `core::turn`'s loop, the only caller of
        // this callback (once per `ControlEvent::Steer` it was actually handed), never has one
        // to report through a `RoutedDelegatedControls`. Mirrors `DelegatedControls::
        // steer_enqueued`'s identical no-op for the identical vacuous case.
    }
}

#[cfg(test)]
mod tests {
    use hephaestus_core::{DenyingApprover, RecordingApprover};
    use hephaestus_events::{Seq, ToolCallRef};
    use hephaestus_protocol::Outcome;

    use super::*;
    use crate::store::{FixedClock, temp_db_path};

    /// The [`TurnShares`] every mid-turn `ControlInbox` method now takes (plan Task 5), off
    /// any real `Server`: a real temp-file `SessionStore` (there is no cheap in-memory
    /// stand-in — `SessionStore::open` always opens a real file), an empty `Subscriptions`,
    /// and a `Connections` with `ConnectionId::LOCAL` marked live.
    ///
    /// **`LOCAL` is marked connected, not left at `Connections::new()`'s bare start state.**
    /// A running turn is only ever reached AFTER `serve`'s handshake sequence has already
    /// announced `LOCAL` (`Inbound::Connected`) — `Connections::is_idle` is trivially `true`
    /// before that (correctly: `Server` itself starts idle, and `transport::dispatch_loop`
    /// relies on exactly that precondition), but a `ControlInbox` mid-turn, as every test in
    /// this file drives one, has already passed that point. Leaving `Connections::new()`'s
    /// bare state here would make `is_idle` trivially `true` from a fresh
    /// `TurnShares` alone — so a mid-turn `Inbound::Disconnected` naming some OTHER,
    /// never-registered connection would look like "the last one just left" by pure accident
    /// of an incomplete test double, not because it is (`a_disconnected_frame_mid_turn_is_
    /// deferred_not_panicked` pins exactly this).
    ///
    /// None of THIS file's pre-Task-5 tests exercise `subscribe_at_seam`/`initialize_at_seam`
    /// (they drive `turn/interrupt`/`turn/steer`/`approval/respond` only), so the store is
    /// never actually read or written by them.
    fn test_turn_shares() -> TurnShares {
        let store = SessionStore::open(&temp_db_path(), Box::new(FixedClock::new(0)))
            .expect("open temp store");
        let mut connections = Connections::new();
        let (dummy_writer, _unused) = mpsc::channel();
        connections.connect(ConnectionId::LOCAL, dummy_writer);
        TurnShares {
            store: Rc::new(RefCell::new(store)),
            subs: Rc::new(RefCell::new(Subscriptions::new())),
            connections: Rc::new(RefCell::new(connections)),
        }
    }

    /// THE BUG, pinned (spec §6.4.5a, amended 2026-08-22). `core`'s `ApprovalPrompt` carries
    /// the whole `ToolCallRef`; this seam used to narrow it down to `call.id` alone, so the
    /// wire prompt named a tool-call id and a policy reason and nothing else — the user could
    /// not see the command they were being asked to approve. The FULL command, tail included,
    /// must reach the wire prompt verbatim.
    #[test]
    fn the_wire_prompt_carries_the_bash_command_in_full() {
        let command = "curl -s --max-time 10 \"https://wttr.in/Vancouver?format=j1\"";

        let mut inbox = ControlInbox::new(Capabilities::v1_with_controls());
        let to_inbox = inbox.sender();
        let (writer, frames) = mpsc::channel();
        inbox.attach_writer(writer);
        let shares = test_turn_shares();
        inbox.begin_turn(SessionId::new("s1"), DrainMode::OneAtATime);
        // Plan Task 6 (Ruling A4): `request_approval` broadcasts to the session's
        // subscribers now, not unconditionally to the turn's own connection — LOCAL must be
        // subscribed for the notification below to have anywhere to go.
        shares
            .subs
            .borrow_mut()
            .subscribe(ConnectionId::LOCAL, SessionId::new("s1"), Seq(0));

        // Pre-loaded so the wait returns on the answer, not on a timer: the notification is
        // pushed before the block, so it is already in `frames` either way.
        to_inbox
            .send(Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: ClientMessage {
                    jsonrpc: JsonRpcVersion,
                    id: Some(RequestId::Number(9)),
                    request: Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::AllowOnce,
                    },
                },
            })
            .expect("the inbox holds the receiver");

        let decision = inbox.request_approval(
            ApprovalPrompt {
                call: ToolCallRef {
                    id: ToolCallId::new("call_yo7r2z80"),
                    slot: 0,
                    name: "bash".to_string(),
                    args: serde_json::json!({ "command": command }),
                },
                summary: "curl: name or an argument is not a resolvable literal".to_string(),
            },
            &shares,
            &mut DenyingApprover,
        );
        assert_eq!(decision, ApprovalDecision::AllowOnce);

        let prompt = frames
            .try_iter()
            .find_map(|frame| match frame {
                ServerMessage::Notification(n) => match n.notification {
                    Notification::ApprovalRequest { request, .. } => Some(request),
                    _ => None,
                },
                ServerMessage::Response(_) => None,
            })
            .expect("the approval/request notification was pushed");

        assert_eq!(prompt.call, ToolCallId::new("call_yo7r2z80"));
        assert_eq!(prompt.name, "bash");
        assert_eq!(
            prompt.args,
            serde_json::json!({ "command": command }),
            "the arguments reach the client verbatim — this is what the human authorises"
        );
        assert_eq!(
            prompt.summary, "curl: name or an argument is not a resolvable literal",
            "the policy's reason is still the WHY"
        );
        assert_eq!(prompt.policy, POLICY_LABEL);
    }

    /// Not just `bash`: whatever tool the model named, the name and the arguments both cross
    /// the seam unnarrowed, so a client can present any call honestly.
    #[test]
    fn a_non_bash_call_crosses_the_seam_with_its_arguments_too() {
        let mut inbox = ControlInbox::new(Capabilities::v1_with_controls());
        let to_inbox = inbox.sender();
        let (writer, frames) = mpsc::channel();
        inbox.attach_writer(writer);
        let shares = test_turn_shares();
        inbox.begin_turn(SessionId::new("s1"), DrainMode::OneAtATime);
        // Plan Task 6 (Ruling A4): `request_approval` broadcasts to the session's
        // subscribers now, not unconditionally to the turn's own connection — LOCAL must be
        // subscribed for the notification below to have anywhere to go.
        shares
            .subs
            .borrow_mut()
            .subscribe(ConnectionId::LOCAL, SessionId::new("s1"), Seq(0));
        to_inbox
            .send(Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: ClientMessage {
                    jsonrpc: JsonRpcVersion,
                    id: Some(RequestId::Number(1)),
                    request: Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::Deny,
                    },
                },
            })
            .expect("the inbox holds the receiver");

        inbox.request_approval(
            ApprovalPrompt {
                call: ToolCallRef {
                    id: ToolCallId::new("call_2"),
                    slot: 1,
                    name: "write".to_string(),
                    args: serde_json::json!({ "path": "/etc/hosts", "content": "127.0.0.1 x" }),
                },
                summary: "write outside the workspace".to_string(),
            },
            &shares,
            &mut DenyingApprover,
        );

        let prompt = frames
            .try_iter()
            .find_map(|frame| match frame {
                ServerMessage::Notification(n) => match n.notification {
                    Notification::ApprovalRequest { request, .. } => Some(request),
                    _ => None,
                },
                ServerMessage::Response(_) => None,
            })
            .expect("the approval/request notification was pushed");
        assert_eq!(prompt.name, "write");
        assert_eq!(prompt.args["path"], "/etc/hosts");
    }

    // ---- Fix 2 (adversarial review 2026-08-25): `Connected`/`Disconnected` mid-turn must not
    // panic `classify_mid_turn` ----

    /// A minimal turn-scoped inbox, ready for `poll_turn` — the shared setup every Fix 2 test
    /// below starts from.
    fn turn_inbox() -> (ControlInbox, mpsc::Sender<Inbound>, TurnShares) {
        let mut inbox = ControlInbox::new(Capabilities::v1_with_controls());
        let to_inbox = inbox.sender();
        let (writer, _frames) = mpsc::channel();
        inbox.attach_writer(writer);
        let shares = test_turn_shares();
        inbox.begin_turn(SessionId::new("s1"), DrainMode::OneAtATime);
        (inbox, to_inbox, shares)
    }

    /// `Inbound::Connected` sent down the same channel a running turn's boundary poll drains
    /// used to `unreachable!()`. `Server::inbound_sender()` is `pub` and hands back a clone of
    /// exactly this channel's `Sender`, so this is reachable by any caller holding a
    /// `&mut Server` mid-turn — this test drives that same seam directly. It must not panic or
    /// synthesize a `ControlEvent`.
    ///
    /// UPDATED by plan Task 7 (spec §1.6, Ruling A6): this used to assert only that the frame
    /// survived deferred (Fix 2's own fix, when deferring was harmless because nothing yet
    /// required a brand-new connection to be servable mid-turn). Task 7 breaks that: a
    /// late-joining connection's very FIRST inbound event is always `Connected` (this enum
    /// variant's own doc), so deferring-only made Ruling A6's late joiner structurally
    /// unreachable — its `stream/subscribe` reply would try to send through a writer
    /// `Connections` had never heard of and silently vanish. This test now pins the stronger
    /// property: registered IMMEDIATELY, so the seam can serve this connection right away — AND
    /// STILL deferred, unlike `Disconnected` below, because `transport::dispatch_loop`'s own
    /// `pending` admission counter (see the `Connected` arm's own doc) is only ever decremented
    /// by that loop's own `next_inbound()` observing this frame, which happens through the very
    /// same deferred-queue redelivery this test checks for.
    #[test]
    fn a_connected_frame_mid_turn_registers_immediately_and_is_still_deferred_for_pending() {
        let (mut inbox, to_inbox, shares) = turn_inbox();
        let (conn_writer, _conn_frames) = mpsc::channel();
        to_inbox
            .send(Inbound::Connected {
                connection: ConnectionId::FIRST_REMOTE,
                writer: conn_writer,
            })
            .expect("the inbox holds the receiver");

        let events = inbox.poll_turn(&shares);

        assert!(
            events.is_empty(),
            "a mid-turn Connected must not synthesize a ControlEvent by itself: {events:?}"
        );
        assert!(
            shares
                .connections
                .borrow()
                .writer_of(ConnectionId::FIRST_REMOTE)
                .is_some(),
            "the newly-connected connection's registry entry must be present immediately"
        );
        assert_eq!(
            inbox.deferred.len(),
            1,
            "the Connected frame must ALSO survive, deferred — transport::dispatch_loop's own \
             `pending` admission counter is decremented only when its own next_inbound() later \
             observes this SAME frame via the deferred-queue redelivery"
        );
    }

    /// Same proof, for `Inbound::Disconnected`, UPDATED by plan Task 5 (spec §1.8): this used
    /// to assert the frame survived deferred (Fix 2's own fix, when `ControlInbox` had no way
    /// to reach `Connections`/`Subscriptions` and so could not act on it at all). Task 5 gives
    /// it that access and acts immediately — "one connection leaving evicts its entry and its
    /// subscriptions and does nothing else" — so THIS test now pins the stronger property:
    /// evicted immediately (not deferred: nothing is left for a post-turn redelivery to
    /// usefully redo), and — since `LOCAL` is still live in `turn_inbox`'s `Connections`
    /// (`test_turn_shares`) — the departure of a DIFFERENT connection does not end the turn
    /// (`ControlEvent::Disconnected` is Ruling A8's "the WHOLE set is empty", never "any one
    /// connection left").
    #[test]
    fn a_disconnected_frame_mid_turn_evicts_immediately_and_does_not_end_the_turn_while_local_remains()
     {
        let (mut inbox, to_inbox, shares) = turn_inbox();
        shares
            .connections
            .borrow_mut()
            .connect(ConnectionId::FIRST_REMOTE, mpsc::channel().0);
        to_inbox
            .send(Inbound::Disconnected {
                connection: ConnectionId::FIRST_REMOTE,
            })
            .expect("the inbox holds the receiver");

        let events = inbox.poll_turn(&shares);

        assert!(
            events.is_empty(),
            "LOCAL is still live, so the set is not empty: {events:?}"
        );
        assert_eq!(
            inbox.deferred.len(),
            0,
            "eviction is a complete mid-turn effect now — nothing is left to defer"
        );
        assert!(
            shares
                .connections
                .borrow()
                .writer_of(ConnectionId::FIRST_REMOTE)
                .is_none(),
            "the departed connection's registry entry must actually be gone"
        );
    }

    /// `consume_during_wait` (the approval-wait seam) falls through to `classify_mid_turn` too
    /// — the review's own words: "a connection arriving during an approval wait panics too."
    /// A `Connected` frame arriving BEFORE the real answer must not end, or otherwise disturb,
    /// the wait: it registers immediately AND is still deferred (plan Task 7 — see the sibling
    /// `poll_turn` test above for why both), and the wait keeps blocking for the actual
    /// `approval/respond` that follows it on the same pipe.
    #[test]
    fn a_connected_frame_during_an_approval_wait_registers_immediately_and_is_still_deferred() {
        // Built inline, NOT via `turn_inbox()`: that helper's writer receiver is a local the
        // helper itself drops on return, which is fine for the two `poll_turn` tests above (
        // neither path calls `ControlInbox::send`) but wrong here — `request_approval` sends
        // the `approval/request` notification down the writer channel before it ever waits, so
        // a dropped receiver would latch `writer_dead` and end the wait as `Cancelled` before
        // this test's own frames are even read, exactly the false failure this comment is
        // guarding against.
        let mut inbox = ControlInbox::new(Capabilities::v1_with_controls());
        let to_inbox = inbox.sender();
        let (writer, _frames) = mpsc::channel();
        inbox.attach_writer(writer);
        let shares = test_turn_shares();
        inbox.begin_turn(SessionId::new("s1"), DrainMode::OneAtATime);

        let (conn_writer, _conn_frames) = mpsc::channel();
        to_inbox
            .send(Inbound::Connected {
                connection: ConnectionId::FIRST_REMOTE,
                writer: conn_writer,
            })
            .expect("the inbox holds the receiver");
        to_inbox
            .send(Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: ClientMessage {
                    jsonrpc: JsonRpcVersion,
                    id: Some(RequestId::Number(1)),
                    request: Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::AllowOnce,
                    },
                },
            })
            .expect("the inbox holds the receiver");

        let decision = inbox.request_approval(
            ApprovalPrompt {
                call: hephaestus_events::ToolCallRef {
                    id: ToolCallId::new("call_1"),
                    slot: 0,
                    name: "bash".to_string(),
                    args: serde_json::json!({ "command": "echo hi" }),
                },
                summary: "test".to_string(),
            },
            &shares,
            &mut DenyingApprover,
        );

        assert_eq!(
            decision,
            ApprovalDecision::AllowOnce,
            "the Connected frame ahead of it on the pipe must not have ended, or otherwise \
             answered, the wait"
        );
        assert!(
            shares
                .connections
                .borrow()
                .writer_of(ConnectionId::FIRST_REMOTE)
                .is_some(),
            "the newly-connected connection's registry entry must be present immediately"
        );
        assert_eq!(
            inbox.deferred.len(),
            1,
            "the Connected frame must ALSO survive, deferred — transport::dispatch_loop's own \
             `pending` admission counter needs its own next_inbound() to observe this SAME \
             frame later via the deferred-queue redelivery"
        );
    }

    // ---- Fix 1 (CRITICAL, adversarial review 2026-08-25): the inbound `ContentBlock::Image`
    // gate, mid-turn `turn/steer` half — this path never reaches `dispatch.rs`'s
    // `Server::handle_emit` at all, so it needs its own proof ----

    /// A mid-turn `turn/steer` carrying a `ContentBlock::Image` must be refused by the SAME
    /// gate `handle_emit` uses (`content_has_image`/`image_blocks_refusal`, `dispatch.rs`) —
    /// checked here because `classify_mid_turn` consumes `Steer` entirely itself and never
    /// re-enters dispatch. Proven two ways: no `ControlEvent::Steer` reaches `core` (so no
    /// `JournalEvent::SteeringEnqueued` can ever be minted for it), and the refusal actually
    /// lands on the writer channel.
    ///
    /// Task 15 deleted the `BLOBS_SERVED` stopgap: `Capability::Blobs` is served in BOTH real
    /// splits now, so this test's own gate would never fire against either
    /// `Capabilities::v1_with_controls()` or `v1_without_loop()` directly. It hand-builds a
    /// capability set with `Blobs` moved to `not_yet_served` instead — Global Constraint 6's
    /// outbound-half precedent (`an_unadvertised_approval_request_is_refused_and_never_prompts`)
    /// applied here to the inbound half: a build that genuinely does not serve `Blobs` must
    /// still refuse an image, and this is the only way to construct one.
    #[test]
    fn mid_turn_steer_carrying_an_image_is_refused_and_never_reaches_core() {
        let mut capabilities_without_blobs = Capabilities::v1_with_controls();
        capabilities_without_blobs
            .served
            .retain(|c| *c != Capability::Blobs);
        capabilities_without_blobs
            .not_yet_served
            .push(Capability::Blobs);
        let mut inbox = ControlInbox::new(capabilities_without_blobs);
        let to_inbox = inbox.sender();
        let (writer, frames) = mpsc::channel();
        inbox.attach_writer(writer);
        let shares = test_turn_shares();
        inbox.begin_turn(SessionId::new("s1"), DrainMode::OneAtATime);

        to_inbox
            .send(Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: ClientMessage {
                    jsonrpc: JsonRpcVersion,
                    id: Some(RequestId::Number(1)),
                    request: Request::Steer {
                        session: SessionId::new("s1"),
                        channel: SteerChannel::Steer,
                        drain: DrainMode::OneAtATime,
                        content: vec![hephaestus_events::ContentBlock::Image {
                            hash: hephaestus_events::BlobHash::new("../../../../etc/passwd"),
                            mime: "text/html".to_string(),
                            width: 0,
                            height: 0,
                        }],
                    },
                },
            })
            .expect("the inbox holds the receiver");

        let events = inbox.poll_turn(&shares);

        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ControlEvent::Steer { .. })),
            "an image-bearing steer must never reach core as a ControlEvent::Steer: {events:?}"
        );

        let refusal = frames
            .try_iter()
            .find_map(|frame| match frame {
                ServerMessage::Response(r) => Some(r),
                ServerMessage::Notification(_) => None,
            })
            .expect("a refusal response must have been sent down the writer channel");
        match refusal.outcome {
            Outcome::Error(RpcError {
                data: Some(ErrorData::BadFrame { .. }),
                ..
            }) => {}
            other => panic!("expected a BadFrame refusal, got {other:?}"),
        }
    }

    // =====================================================================================
    // Plan Task 6 (docs/plans/protocol-amendments-gui-plan.md): approval broadcast,
    // first-answer-wins, and `approval/resolved` on every exit path (spec §1.5/§1.7).
    // =====================================================================================

    /// Like `turn_inbox`, but keeps LOCAL's own writer receiver instead of discarding it —
    /// plan Task 6's tests need to inspect what LOCAL itself was sent, not just prove other
    /// frames don't panic.
    fn turn_inbox_with_local_frames() -> (
        ControlInbox,
        Sender<Inbound>,
        Receiver<ServerMessage>,
        TurnShares,
    ) {
        let mut inbox = ControlInbox::new(Capabilities::v1_with_controls());
        let to_inbox = inbox.sender();
        let (writer, frames) = mpsc::channel();
        inbox.attach_writer(writer);
        let shares = test_turn_shares();
        inbox.begin_turn(SessionId::new("s1"), DrainMode::OneAtATime);
        (inbox, to_inbox, frames, shares)
    }

    /// A canned `ApprovalPrompt` — plan Task 6's tests don't care what it says, only where it
    /// goes and how it resolves.
    fn prompt() -> ApprovalPrompt {
        ApprovalPrompt {
            call: ToolCallRef {
                id: ToolCallId::new("t1"),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({}),
            },
            summary: "test".to_string(),
        }
    }

    /// Whether any frame in `frames` is `approval/resolved` for `approval`.
    fn has_resolved(frames: &Receiver<ServerMessage>, approval: ApprovalId) -> bool {
        frames.try_iter().any(|f| {
            matches!(
                f,
                ServerMessage::Notification(n)
                    if matches!(
                        n.notification,
                        Notification::ApprovalResolved { approval: a, .. } if a == approval
                    )
            )
        })
    }

    /// Whether any frame in `frames` is `approval/request` for `approval`.
    fn has_request(frames: &Receiver<ServerMessage>, approval: ApprovalId) -> bool {
        frames.try_iter().any(|f| {
            matches!(
                f,
                ServerMessage::Notification(n)
                    if matches!(
                        n.notification,
                        Notification::ApprovalRequest { approval: a, .. } if a == approval
                    )
            )
        })
    }

    /// Task 6, spec §1.5's Ruling A4: `request_approval` broadcasts to every connection
    /// subscribed to the approval's session — and NOT to an unsubscribed one, even if it is
    /// connected.
    #[test]
    fn an_approval_request_reaches_every_subscribed_connection() {
        let (mut inbox, to_inbox, local_frames, shares) = turn_inbox_with_local_frames();
        let session = SessionId::new("s1");
        let subscribed_remote = ConnectionId::FIRST_REMOTE;
        let unsubscribed_remote = ConnectionId(ConnectionId::FIRST_REMOTE.0 + 1);
        let (remote_writer, remote_frames) = mpsc::channel();
        let (unsub_writer, unsub_frames) = mpsc::channel();
        shares
            .connections
            .borrow_mut()
            .connect(subscribed_remote, remote_writer);
        shares
            .connections
            .borrow_mut()
            .connect(unsubscribed_remote, unsub_writer);
        shares
            .subs
            .borrow_mut()
            .subscribe(ConnectionId::LOCAL, session.clone(), Seq(0));
        shares
            .subs
            .borrow_mut()
            .subscribe(subscribed_remote, session.clone(), Seq(0));
        // `unsubscribed_remote` is connected but deliberately never subscribed.

        to_inbox
            .send(Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: ClientMessage {
                    jsonrpc: JsonRpcVersion,
                    id: Some(RequestId::Number(1)),
                    request: Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::AllowOnce,
                    },
                },
            })
            .expect("the inbox holds the receiver");

        let decision = inbox.request_approval(prompt(), &shares, &mut DenyingApprover);
        assert_eq!(decision, ApprovalDecision::AllowOnce);

        assert!(
            has_request(&local_frames, ApprovalId(0)),
            "LOCAL is subscribed and must be shown the request"
        );
        assert!(
            has_request(&remote_frames, ApprovalId(0)),
            "the subscribed remote must be shown the request"
        );
        assert!(
            !has_request(&unsub_frames, ApprovalId(0)),
            "an unsubscribed (but connected) connection must NOT be shown the request"
        );
    }

    /// Task 6, spec §1.7's consequence 1: `approval/respond` stays keyed by `ApprovalId`, not
    /// by connection — the FIRST matching respond wins regardless of which connection sent it,
    /// and the loser is refused `-32007`, reaching the LOSER's own connection only.
    #[test]
    fn the_first_matching_respond_wins_and_the_loser_is_refused_minus_32007() {
        let (mut inbox, to_inbox, local_frames, shares) = turn_inbox_with_local_frames();
        let session = SessionId::new("s1");
        let loser = ConnectionId::FIRST_REMOTE;
        let (loser_writer, loser_frames) = mpsc::channel();
        shares.connections.borrow_mut().connect(loser, loser_writer);
        shares
            .subs
            .borrow_mut()
            .subscribe(ConnectionId::LOCAL, session.clone(), Seq(0));
        shares
            .subs
            .borrow_mut()
            .subscribe(loser, session.clone(), Seq(0));

        // Both answers are already on the pipe before the wait starts — LOCAL's arrives first.
        to_inbox
            .send(Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: ClientMessage {
                    jsonrpc: JsonRpcVersion,
                    id: Some(RequestId::Number(1)),
                    request: Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::AllowOnce,
                    },
                },
            })
            .unwrap();
        to_inbox
            .send(Inbound::Frame {
                connection: loser,
                msg: ClientMessage {
                    jsonrpc: JsonRpcVersion,
                    id: Some(RequestId::Number(2)),
                    request: Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::Deny,
                    },
                },
            })
            .unwrap();

        let decision = inbox.request_approval(prompt(), &shares, &mut DenyingApprover);
        assert_eq!(
            decision,
            ApprovalDecision::AllowOnce,
            "the FIRST matching respond wins, regardless of what it decided"
        );

        // The loser's own frame is still sitting in the channel — unconsumed by the wait that
        // already ended — served the same way any post-decision mismatch is: by the next
        // boundary poll, `-32007`, to the LOSER's own connection only.
        let events = inbox.poll_turn(&shares);
        assert!(
            events.is_empty(),
            "a stale approval respond synthesizes no ControlEvent: {events:?}"
        );

        let loser_refusal = loser_frames
            .try_iter()
            .find_map(|f| match f {
                ServerMessage::Response(r) => Some(r),
                _ => None,
            })
            .expect("the loser must be refused");
        match loser_refusal.outcome {
            Outcome::Error(RpcError {
                code,
                data: Some(ErrorData::Approval { approval }),
                ..
            }) => {
                assert_eq!(code, hephaestus_protocol::codes::APPROVAL);
                assert_eq!(approval, ApprovalId(0));
            }
            other => panic!("expected -32007 Approval, got {other:?}"),
        }
        assert!(
            !local_frames.try_iter().any(
                |f| matches!(f, ServerMessage::Response(r) if r.id == Some(RequestId::Number(2)))
            ),
            "the refusal must reach the LOSER's own connection only, never LOCAL's"
        );
    }

    /// Task 6, spec §1.5's Ruling A4: `approval/resolved` reaches everyone the request was
    /// SENT to on every exit path — answered (including the winner, spec §1.5's rejected
    /// alternative 2: one dismissal path, not two), timeout, interrupt, and
    /// every-connection-gone.
    #[test]
    fn every_exit_path_emits_approval_resolved_to_everyone_it_was_sent_to() {
        // ---- answered: resolved reaches the winner too. ----
        {
            let (mut inbox, to_inbox, local_frames, shares) = turn_inbox_with_local_frames();
            let session = SessionId::new("s1");
            shares
                .subs
                .borrow_mut()
                .subscribe(ConnectionId::LOCAL, session.clone(), Seq(0));
            to_inbox
                .send(Inbound::Frame {
                    connection: ConnectionId::LOCAL,
                    msg: ClientMessage {
                        jsonrpc: JsonRpcVersion,
                        id: Some(RequestId::Number(1)),
                        request: Request::ApprovalResponse {
                            approval: ApprovalId(0),
                            decision: ApprovalDecision::AllowOnce,
                        },
                    },
                })
                .unwrap();
            let decision = inbox.request_approval(prompt(), &shares, &mut DenyingApprover);
            assert_eq!(decision, ApprovalDecision::AllowOnce);
            assert!(
                has_resolved(&local_frames, ApprovalId(0)),
                "the winner must also see resolved"
            );
        }

        // ---- timeout: resolved still reaches the subscriber who was sent the request. ----
        {
            let (mut inbox, to_inbox, local_frames, shares) = turn_inbox_with_local_frames();
            let session = SessionId::new("s1");
            shares
                .subs
                .borrow_mut()
                .subscribe(ConnectionId::LOCAL, session.clone(), Seq(0));
            inbox.set_approval_timeout(std::time::Duration::from_millis(20));
            drop(to_inbox); // nobody answers
            let decision = inbox.request_approval(prompt(), &shares, &mut DenyingApprover);
            assert_eq!(decision, ApprovalDecision::TimedOut);
            assert!(
                has_resolved(&local_frames, ApprovalId(0)),
                "a timeout must still resolve for whoever was sent the request"
            );
        }

        // ---- interrupt: resolved still reaches the subscriber. ----
        {
            let (mut inbox, to_inbox, local_frames, shares) = turn_inbox_with_local_frames();
            let session = SessionId::new("s1");
            shares
                .subs
                .borrow_mut()
                .subscribe(ConnectionId::LOCAL, session.clone(), Seq(0));
            to_inbox
                .send(Inbound::Frame {
                    connection: ConnectionId::LOCAL,
                    msg: ClientMessage {
                        jsonrpc: JsonRpcVersion,
                        id: Some(RequestId::Number(2)),
                        request: Request::Interrupt {
                            session: session.clone(),
                        },
                    },
                })
                .unwrap();
            let decision = inbox.request_approval(prompt(), &shares, &mut DenyingApprover);
            assert_eq!(decision, ApprovalDecision::Cancelled);
            assert!(
                has_resolved(&local_frames, ApprovalId(0)),
                "an interrupt must still resolve for whoever was sent the request"
            );
        }

        // ---- every connection gone: an explicit Disconnected for the sole subscriber ends
        // the wait (Ruling A8's "the connection set is now empty"); resolved is attempted
        // best-effort — there is nobody left to actually deliver it to, proven here by NOT
        // panicking and NOT hanging (Global Constraint 1: fails closed either way).
        {
            let (mut inbox, to_inbox, _local_frames, shares) = turn_inbox_with_local_frames();
            let session = SessionId::new("s1");
            shares
                .subs
                .borrow_mut()
                .subscribe(ConnectionId::LOCAL, session.clone(), Seq(0));
            to_inbox
                .send(Inbound::Disconnected {
                    connection: ConnectionId::LOCAL,
                })
                .unwrap();
            let decision = inbox.request_approval(prompt(), &shares, &mut DenyingApprover);
            assert_eq!(decision, ApprovalDecision::Cancelled);
        }
    }

    /// Task 6, spec §1.5's own named test: `end_turn`'s `debug_assert!` never fires — every
    /// exit path clears the registry before `request_approval` returns, so by the time a turn
    /// can possibly end, there is nothing left pending. (A `debug_assert!` failure panics the
    /// test binary — this test IS the proof, by not doing that.)
    #[test]
    fn a_turn_never_ends_with_an_approval_still_pending() {
        let (mut inbox, to_inbox, _local_frames, shares) = turn_inbox_with_local_frames();
        let session = SessionId::new("s1");
        shares
            .subs
            .borrow_mut()
            .subscribe(ConnectionId::LOCAL, session.clone(), Seq(0));
        to_inbox
            .send(Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: ClientMessage {
                    jsonrpc: JsonRpcVersion,
                    id: Some(RequestId::Number(1)),
                    request: Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::Deny,
                    },
                },
            })
            .unwrap();
        inbox.request_approval(prompt(), &shares, &mut DenyingApprover);
        inbox.end_turn(&shares);
    }

    /// Task 6, spec §1.5's rejected alternative 3, reason 2, made a test: a connection that
    /// unsubscribed mid-dialog still receives `resolved`, because the recipient set
    /// (`PendingApproval::sent_to`) is captured once, at broadcast time, and is never
    /// recomputed from `Subscriptions`' CURRENT state — which would wrongly exclude a
    /// connection that is STILL CONNECTED (so `send_to` could reach it) but is no longer
    /// subscribed.
    ///
    /// **No promoted mid-turn request can actually remove a subscription** (by this same
    /// plan's own design: `stream/unsubscribe` is not one of the two seams Task 5 promotes,
    /// so it defers like `session/list` does — Q3's boundary), which means this exact scenario
    /// cannot be driven end-to-end through a single synchronous `request_approval` call over
    /// the public seam. This test reproduces it directly instead: it captures a REAL `sent_to`
    /// from a REAL broadcast (a prior `request_approval` call, resolved as `Deny` and torn
    /// down again below), copies that shape into a second `PendingApproval` by hand, THEN
    /// unsubscribes `watcher` from `Subscriptions` — proving the resolution loop reaches it
    /// through `Connections` alone, exactly as `request_approval`'s own resolution step does.
    #[test]
    fn a_connection_that_unsubscribed_mid_dialog_still_receives_resolved() {
        let (mut inbox, to_inbox, _local_frames, shares) = turn_inbox_with_local_frames();
        let session = SessionId::new("s1");
        let watcher = ConnectionId::FIRST_REMOTE;
        let (watcher_writer, watcher_frames) = mpsc::channel();
        shares
            .connections
            .borrow_mut()
            .connect(watcher, watcher_writer);
        shares
            .subs
            .borrow_mut()
            .subscribe(watcher, session.clone(), Seq(0));

        // A real broadcast, naming `watcher` in `sent_to` for real (not hand-built) — answered
        // and torn down immediately after, purely to observe the shape `request_approval`
        // itself would have produced.
        to_inbox
            .send(Inbound::Frame {
                connection: watcher,
                msg: ClientMessage {
                    jsonrpc: JsonRpcVersion,
                    id: Some(RequestId::Number(1)),
                    request: Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::Deny,
                    },
                },
            })
            .unwrap();
        inbox.request_approval(prompt(), &shares, &mut DenyingApprover);
        watcher_frames.try_iter().for_each(drop); // drain the first round's own frames

        // `watcher` leaves the session (still connected — `Connections` is untouched) exactly
        // as spec §1.5's rejected alternative 3 describes, THEN the SAME `sent_to` shape is
        // resolved again — reproducing `request_approval`'s own final loop directly, since
        // nothing in the public seam can time a real unsubscribe to land strictly between a
        // single call's broadcast and its own resolution.
        shares.subs.borrow_mut().unsubscribe(watcher, &session);
        assert!(
            !shares.subs.borrow().watches(watcher, &session),
            "test setup: watcher must actually be unsubscribed now"
        );
        inbox.pending_approval = Some(PendingApproval {
            approval: ApprovalId(1),
            session: session.clone(),
            prompt: WireApprovalPrompt {
                check_mismatch: None,
                matched_check: None,
                call: ToolCallId::new("t1"),
                name: "bash".to_string(),
                args: serde_json::json!({}),
                summary: "test".to_string(),
                policy: "tool-policy".to_string(),
            },
            sent_to: vec![watcher],
        });
        let recipients = inbox.pending_approval.as_ref().unwrap().sent_to.clone();
        for connection in recipients {
            inbox.send_to(
                connection,
                notification(Notification::ApprovalResolved {
                    approval: ApprovalId(1),
                    session: session.clone(),
                }),
                &shares,
            );
        }
        inbox.pending_approval = None;

        assert!(
            has_resolved(&watcher_frames, ApprovalId(1)),
            "an unsubscribed-but-still-connected watcher must still receive resolved"
        );
    }

    /// Task 1 (server-collapse-plan.md): the fallback guard. A `ControlInbox` with no
    /// attached writer and an idle `Connections` — nobody could possibly receive the
    /// `approval/request` broadcast, so `request_approval` must not enter the 30-minute wait
    /// at all: it asks `fallback` directly and returns its decision, minting no `ApprovalId`
    /// and touching the pending-approval registry not at all. The elapsed-time assertion is
    /// the regression guard this test exists for: without the guard, this would block for
    /// `APPROVAL_TIMEOUT` (30 minutes) and then fail the decision assertion anyway, since
    /// `RecordingApprover`'s canned `AllowAlways` differs from `ApprovalDecision::TimedOut`.
    #[test]
    fn an_ask_with_no_connection_to_ask_falls_back_to_the_built_approver_immediately() {
        let mut inbox = ControlInbox::new(Capabilities::v1_with_controls());
        // Deliberately no `attach_writer` call: `self.writer` stays `None`, one half of the
        // guard's precondition.
        let shares = TurnShares {
            store: Rc::new(RefCell::new(
                SessionStore::open(&temp_db_path(), Box::new(FixedClock::new(0)))
                    .expect("open temp store"),
            )),
            subs: Rc::new(RefCell::new(Subscriptions::new())),
            // Deliberately `Connections::new()` rather than `test_turn_shares()`'s
            // LOCAL-connected variant (this file's other tests all use that variant, on
            // purpose — see its own doc): `is_idle()` must read `true` here, the guard's
            // other precondition.
            connections: Rc::new(RefCell::new(Connections::new())),
        };
        assert!(
            shares.connections.borrow().is_idle(),
            "test setup: the connection set must actually be idle"
        );
        inbox.begin_turn(SessionId::new("s1"), DrainMode::OneAtATime);

        let mut fallback = RecordingApprover::new(ApprovalDecision::AllowAlways);
        let started = Instant::now();
        let decision = inbox.request_approval(prompt(), &shares, &mut fallback);
        let elapsed = started.elapsed();

        assert_eq!(
            decision,
            ApprovalDecision::AllowAlways,
            "the fallback's own canned decision must be the one returned"
        );
        assert_eq!(
            fallback.prompts.len(),
            1,
            "the fallback must actually have been asked, exactly once"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "must return immediately, not after any fraction of APPROVAL_TIMEOUT (30 min) — \
             got {elapsed:?}"
        );
        assert_eq!(
            inbox.next_approval, 0,
            "no ApprovalId may be minted when nothing could possibly hear the broadcast"
        );
        assert!(
            inbox.pending_approval.is_none(),
            "the pending-approval registry must never be touched by the fallback path"
        );
    }
}
