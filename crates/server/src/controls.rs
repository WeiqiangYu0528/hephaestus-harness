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
use hephaestus_events::{DrainMode, SessionId, SteerChannel, SteerItemId, ToolCallId};
use hephaestus_protocol::{
    ApprovalId, ApprovalPrompt as WireApprovalPrompt, ClientMessage, ErrorData, JsonRpcVersion,
    Notification, Request, RequestId, Response, RpcError, ServerMessage,
};

use crate::dispatch::{
    BLOBS_SERVED, content_has_image, error_data, image_blocks_refusal, notification, ok,
};
use crate::subscriptions::ConnectionId;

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
const POLICY_LABEL: &str = "tool-policy";

/// One unit of work from a reader thread (spec §6.4.3), now carrying its origin
/// (docs/design/protocol-amendments-gui.md §1.3, plan Task 3).
pub enum Inbound {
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
}

/// A persistent `mpsc::channel::<Inbound>()`, plus the one `Sender` clone its owner retains so
/// the channel never closes on its own once every connection using it disconnects (Ruling A1;
/// docs/plans/protocol-amendments-gui-plan.md Task 4, spec Amendment 3). Replaces the old
/// per-call channel [`ControlInbox`] used to mint via `connect()`: Task 4 needs MANY
/// connections cloning ONE sender (`Server::inbound_sender`), not one connection at a time
/// replacing the whole channel. The `ControlInbox`-level copy (below) travels inside the SAME
/// turn-scoped `Rc<RefCell<_>>` share `ControlInbox` itself does, so mid-turn polling
/// (`poll_turn`) can keep draining it with no second borrow of `Server`; a bare `Server` (no
/// `ControlInbox`) holds an identical, independent copy directly (`Server::bare_inbound`).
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
struct TurnContext {
    /// The session the running turn belongs to — a control frame naming any other session is
    /// refused with `NoActiveTurn` (spec §6.4.5b's same-session rule).
    session: SessionId,
    /// The running session's configured `DrainMode`, captured for the §6.4.5b drain ruling:
    /// a steer whose `drain` differs is refused (`-32009 SteerRejected`), never reinterpreted.
    drain_mode: DrainMode,
    /// FIFO correlation for buffered steers (spec §6.4.5b): each accepted `turn/steer`'s
    /// `RequestId` + channel, popped by [`LiveControls::steer_enqueued`] when `core` reports
    /// the minted `SteerItemId` — order is preserved by construction (single thread, single
    /// queue).
    pending_steers: VecDeque<(RequestId, SteerChannel)>,
}

/// Dispatch's end of the reader channel plus the deferred queue and per-turn control state
/// (spec §6.4.4). Owned by `Server` — constructed only by [`crate::dispatch::Server::with_controls`],
/// which is what flips the advertised capabilities to `v1_with_controls` (spec §6.4.6's
/// construction-decides rule).
pub struct ControlInbox {
    /// The persistent inbound channel (plan Task 4, Amendment 3) — see [`InboundChannel`]'s
    /// own doc for why it no longer gets replaced per connection the way it did before Task 4.
    channel: InboundChannel,
    /// Non-control frames read mid-turn, answered in arrival order after the turn
    /// (spec §6.4.4). Popped first by the dispatch loop even while idle, so ordering survives
    /// a turn boundary.
    deferred: VecDeque<Inbound>,
    /// A clone of the writer channel's `Sender` (spec §6.4.4): mid-turn acks
    /// (`Response::Interrupted`, `Response::Steered`, control-frame refusals) leave through
    /// here, bypassing the `emit` closure the running turn's `StoreSink` already borrows.
    writer: Option<Sender<ServerMessage>>,
    /// Latched when a send on `writer` fails (writer thread dead — client hung up): the next
    /// boundary poll reports `Disconnected` so the turn aborts at that seam (§6.4.3's
    /// writer-death row).
    writer_dead: bool,
    /// Mints `ApprovalId`s, strictly increasing per connection — consumed by
    /// [`ControlInbox::request_approval`] (spec §6.4.5a step 1, server-split-plan.md Task 10).
    next_approval: u64,
    /// The pending-approval registry spec §7 promised, landed per §6.4.5a: at most one entry
    /// deep because approvals are serialized by construction — `Some` exactly while
    /// [`ControlInbox::request_approval`] blocks in its wait loop. An `approval/respond`
    /// naming anything else — idle, at a boundary, or mid-wait — is `-32007` (unknown/stale),
    /// and a wrong id never burns the real pending request.
    pending_approval: Option<(ApprovalId, ToolCallId)>,
    /// How long an approval wait blocks before failing closed ([`APPROVAL_TIMEOUT`]).
    /// Overridable ONLY as a test seam ([`crate::dispatch::Server::set_approval_timeout`]) —
    /// the plan's timeout tests must not sleep 30 minutes; production constructions never
    /// touch it.
    approval_timeout: Duration,
    /// Control events consumed during an approval wait (spec §6.4.5a step 4: a `turn/steer`
    /// is buffered for the next boundary poll; an acked `turn/interrupt` latches) — drained
    /// FIRST by [`ControlInbox::poll_turn`], before anything newly received, so pipe order
    /// survives the wait.
    latched: Vec<ControlEvent>,
    /// The running turn's context, `Some` exactly while `dispatch_submit_turn` is inside
    /// `Agent::run_turn` on a controls-bearing server.
    turn: Option<TurnContext>,
}

impl ControlInbox {
    /// Starts with a fresh, persistent [`InboundChannel`] — `next_inbound` blocks until a
    /// connection sends something, exactly as a real one eventually will (plan Task 4). Before
    /// Task 4, this started disconnected on purpose (a never-connected inbox's `next_inbound`
    /// returned `None` rather than blocking forever); Task 4 replaces that with a channel
    /// `Server` itself always retains a `Sender` clone for, so `None` from `next_inbound` no
    /// longer means anything a caller need distinguish — see [`InboundChannel::recv`].
    pub fn new() -> Self {
        ControlInbox {
            channel: InboundChannel::new(),
            deferred: VecDeque::new(),
            writer: None,
            writer_dead: false,
            next_approval: 0,
            pending_approval: None,
            approval_timeout: APPROVAL_TIMEOUT,
            latched: Vec::new(),
            turn: None,
        }
    }

    /// Overrides [`APPROVAL_TIMEOUT`] — a TEST seam only (server-split-plan.md Task 10: "inject
    /// a short test timeout through the inbox constructor, never a 30-minute test"). No
    /// production construction calls this; the constant, with its provenance, stands.
    pub(crate) fn set_approval_timeout(&mut self, timeout: Duration) {
        self.approval_timeout = timeout;
    }

    /// A clone of the persistent inbound `Sender` (plan Task 4, replacing the pre-Task-4
    /// `connect()`, which minted a brand-new channel per connection — right for "one
    /// connection at a time", wrong once many connections must clone one sender onto the SAME
    /// channel). Every connection gets its own clone; nothing is drained or discarded here
    /// because nothing is being replaced — see [`InboundChannel`]'s own doc.
    pub(crate) fn sender(&self) -> Sender<Inbound> {
        self.channel.sender()
    }

    /// Attaches the writer channel's `Sender` for mid-turn acks (spec §6.4.4). `serve` calls
    /// this with a clone of its writer-thread sender before dispatching; a test drives the
    /// same seam with its own collector channel. Re-attaching (a second `serve` call on the
    /// same `Server`) replaces the previous, possibly dead, sender and clears the dead latch.
    pub fn attach_writer(&mut self, writer: Sender<ServerMessage>) {
        self.writer = Some(writer);
        self.writer_dead = false;
    }

    /// Drops the attached writer sender. `serve` MUST call this (via
    /// `Server::detach_control_writer`) when a connection's dispatch loop ends: the writer
    /// thread's shutdown signal is its channel closing (spec §6.4.3 — no sentinel), and a
    /// sender clone left alive inside the inbox would hold that channel open forever,
    /// deadlocking `serve` on the writer join.
    pub(crate) fn detach_writer(&mut self) {
        self.writer = None;
        self.writer_dead = false;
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
    /// `dispatch_submit_turn` on a controls-bearing server right before `Agent::run_turn`.
    pub(crate) fn begin_turn(&mut self, session: SessionId, drain_mode: DrainMode) {
        self.turn = Some(TurnContext {
            session,
            drain_mode,
            pending_steers: VecDeque::new(),
        });
    }

    /// Clears the turn context after `run_turn` returns. A leftover pending steer here means
    /// `core` was delivered a `Steer` but the turn died (a `SinkError`) before the durable
    /// enqueue reported back — the request was accepted for enqueue but never became durable,
    /// so it is answered with a typed storage error rather than left dangling.
    pub(crate) fn end_turn(&mut self) {
        // A latched event surviving the turn means the turn died (a `SinkError`) between the
        // wait that latched it and the boundary poll that would have consumed it. An acked
        // interrupt latch is moot once the turn is over; a latched steer's correlation entry
        // is still in `pending_steers` and is answered typed just below.
        self.latched.clear();
        if let Some(ctx) = self.turn.take() {
            for (id, _channel) in ctx.pending_steers {
                self.send(error_data(
                    Some(id),
                    ErrorData::Storage {
                        detail: "the turn ended before this steer was durably enqueued".to_string(),
                        io_kind: None,
                    },
                ));
            }
        }
    }

    /// Sends one frame down the writer channel. A failed send (writer thread dead — the
    /// client hung up) latches `writer_dead` so the next poll reports `Disconnected`
    /// (spec §6.4.3's writer-death row); it never panics and never unwinds the turn, which
    /// must still close durably.
    fn send(&mut self, frame: ServerMessage) {
        let writer = self.writer.as_ref().expect(
            "a control writer must be attached (`serve` does this; tests call \
             `Server::attach_control_writer`) before control frames can be acked",
        );
        if writer.send(frame).is_err() {
            self.writer_dead = true;
        }
    }

    /// The mid-turn half of spec §6.4.4's classification: drains everything the reader has
    /// sent so far (non-blocking), acting on control frames at this seam and deferring the
    /// rest. Returns the `ControlEvent`s for `core`'s boundary poll, in pipe order — events
    /// latched during an approval wait ([`ControlInbox::request_approval`]) first, because
    /// they arrived on the pipe before anything still sitting in the channel.
    fn poll_turn(&mut self) -> Vec<ControlEvent> {
        let mut events: Vec<ControlEvent> = self.latched.drain(..).collect();
        loop {
            match self.channel.try_recv() {
                Ok(inbound) => self.classify_mid_turn(inbound, &mut events),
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
        if self.writer_dead {
            // Writer death is the same disconnect path as reader EOF (spec §6.4.3): abort at
            // this seam; the turn still closes durably.
            events.push(ControlEvent::Disconnected);
        }
        events
    }

    /// Classifies one mid-turn frame per spec §6.4.4's validation table. Control frames are
    /// acted on here — acks and refusals go straight down the writer channel — and everything
    /// else (including malformed lines and the id-less frames `handle_emit` refuses
    /// uniformly) is deferred in arrival order.
    fn classify_mid_turn(&mut self, inbound: Inbound, events: &mut Vec<ControlEvent>) {
        let (connection, msg) = match inbound {
            Inbound::Frame { connection, msg } => (connection, msg),
            malformed @ Inbound::Malformed { .. } => {
                self.deferred.push_back(malformed);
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
            // Still DEFERRED, not acted on here — `Connected`'s real effect (`Connections::
            // connect`) and `Disconnected`'s (`Connections::disconnect` +
            // `Subscriptions::drop_connection`) both need `self.connections`/`self.subs`, which
            // `ControlInbox` does not hold; Task 5 is still the task that plumbs a turn-scoped
            // shared view of them in (spec §1.4) and does the eviction itself HERE rather than
            // waiting for the post-turn deferred-queue drain. **What Task 4 DOES add:** a
            // `Disconnected` naming `ConnectionId::LOCAL` also pushes a `ControlEvent::
            // Disconnected` before deferring. `LOCAL` is the only connection a running turn can
            // belong to before Task 5's seam exists (a turn is always started by, and can only
            // ever be driven by, whichever connection called `dispatch_submit_turn` — today
            // always `LOCAL`, since `stream/subscribe` is the only other connection-aware seam
            // and it does not start turns), so this is spec Ruling A8's predicate — "the
            // connection set is now empty" — already true FOR THIS TURN'S OWN PURPOSES under
            // Task 4's single-turn-owner reality, without yet needing Task 5's general N-way
            // "is the WHOLE set empty" answer. Restoring this signal (lost when Task 4 made the
            // inbound channel persistent, so a reader's own `Sender` drop no longer closes it
            // the way `serve`'s single-connection channel used to) is what keeps
            // `disconnect_mid_turn_closes_the_turn_durably` passing unmodified. A DIFFERENT
            // connection disconnecting (`FIRST_REMOTE`, say) is correctly NOT this turn's
            // business yet — Ruling A8's other half, "a browser tab closing must not kill a
            // turn a terminal started" — and stays a pure defer, exactly as
            // `a_disconnected_frame_mid_turn_is_deferred_not_panicked` (below) pins.
            Inbound::Connected { .. } => {
                self.deferred.push_back(inbound);
                return;
            }
            Inbound::Disconnected { connection: gone } => {
                if gone == ConnectionId::LOCAL {
                    events.push(ControlEvent::Disconnected);
                }
                self.deferred.push_back(inbound);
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
                    self.send(ok(Some(id), Response::Interrupted { session }));
                    events.push(ControlEvent::Interrupt);
                } else {
                    // Naming any session other than the running turn's: that session has no
                    // active turn (§6.4.4's idle-interrupt row applies to it).
                    self.send(error_data(Some(id), ErrorData::NoActiveTurn { session }));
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
                // dispatch.rs's inbound `ContentBlock::Image` gate (see `BLOBS_SERVED`'s own
                // doc) has to be re-applied at this second entry point, or a steered image
                // would bypass it on its way to `core` and a durable
                // `JournalEvent::SteeringEnqueued`. Checked first, before any session/drain
                // validation, mirroring `handle_emit`'s own ordering (the gate runs before
                // anything else that request could still be refused for).
                if !BLOBS_SERVED && content_has_image(&content) {
                    self.send(image_blocks_refusal(Some(id)));
                    return;
                }
                let ctx = self
                    .turn
                    .as_mut()
                    .expect("poll_turn only runs while a turn context is captured");
                if session != ctx.session {
                    self.send(error_data(Some(id), ErrorData::NoActiveTurn { session }));
                } else if drain != ctx.drain_mode {
                    // Spec §6.4.5b: refusal, not reinterpretation — the request asked for a
                    // drain mode the running session's queues were not built with.
                    let configured = ctx.drain_mode;
                    self.send(error_data(
                        Some(id),
                        ErrorData::SteerRejected {
                            session,
                            requested: drain,
                            configured,
                        },
                    ));
                } else {
                    // Delivered to `core` at this boundary; the ack (`Response::Steered`)
                    // waits for the durable enqueue to report the minted id back through
                    // `steer_enqueued` — durability precedes the ack (spec §6.4.5b).
                    ctx.pending_steers.push_back((id, channel));
                    events.push(ControlEvent::Steer { channel, content });
                }
            }
            Request::ApprovalResponse { approval, .. } => {
                // §6.4.4's unknown-`ApprovalId` row: `-32007`, and nothing pending is burned.
                // A respond reaching THIS arm always names an unknown/stale id — at a step
                // boundary the registry is empty (every `request_approval` exit clears it),
                // and during a wait the matching id is intercepted by `consume_during_wait`
                // before classification, so only mismatches fall through to here.
                self.send(error_data(Some(id), ErrorData::Approval { approval }));
            }
            request => {
                // Every non-control frame waits its turn (spec §6.4.4): deferred, answered in
                // arrival order after the turn returns.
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
    fn steer_enqueued(&mut self, item: &SteerItemId) {
        let ctx = self
            .turn
            .as_mut()
            .expect("steer_enqueued is only called while a turn context is captured");
        let (id, channel) = ctx.pending_steers.pop_front().expect(
            "steer_enqueued is called once per delivered Steer, in poll order \
             (core::TurnControls' contract)",
        );
        let session = ctx.session.clone();
        self.send(ok(
            Some(id),
            Response::Steered {
                session,
                item: item.clone(),
                channel,
            },
        ));
    }

    /// Spec §6.4.5a in full — the blocking approval wait behind [`ChannelApprover`]. Mints
    /// the next `ApprovalId`, records the single-entry registry, pushes
    /// `Notification::ApprovalRequest` down the writer channel (the gate's
    /// `ApprovalRequested` journal event was appended — and therefore flushed as
    /// `stream/event`, §6.4.2 — before `core` consulted the approver, so the wire order of
    /// the worked example in §6.4.6 holds by construction), then blocks on the inbox with
    /// deadline [`APPROVAL_TIMEOUT`]. Every exit clears the registry; every non-decision exit
    /// fails closed (Global Constraint 1): timeout → `TimedOut`, interrupt/disconnect →
    /// `Cancelled` — `core`'s gate maps both to a synthetic deny, so no path ever runs an
    /// unapproved call.
    fn request_approval(&mut self, prompt: ApprovalPrompt) -> ApprovalDecision {
        let session = self
            .turn
            .as_ref()
            .expect("the approver is only consulted while a turn context is captured")
            .session
            .clone();
        let approval = ApprovalId(self.next_approval);
        self.next_approval += 1;
        self.pending_approval = Some((approval, prompt.call.id.clone()));
        self.send(notification(Notification::ApprovalRequest {
            approval,
            session,
            request: WireApprovalPrompt {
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
            },
        }));

        // A fixed deadline from the wait's start: mismatched responds, buffered steers, and
        // deferred frames do NOT extend it (spec §6.4.5a — "blocks on the inbox with deadline
        // `APPROVAL_TIMEOUT`").
        let deadline = Instant::now() + self.approval_timeout;
        let decision = loop {
            if self.writer_dead {
                // The client can no longer be shown the request (writer thread dead —
                // spec §6.4.3's writer-death row): same disconnect path as reader EOF. The
                // next boundary poll observes the latch and aborts the turn.
                break ApprovalDecision::Cancelled;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break ApprovalDecision::TimedOut;
            }
            match self.channel.recv_timeout(remaining) {
                Ok(inbound) => {
                    if let Some(decision) = self.consume_during_wait(inbound, approval) {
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
        self.pending_approval = None;
        decision
    }

    /// One frame received while blocked in the approval wait (spec §6.4.5a step 4). A
    /// matching `approval/respond` is intercepted here — registry cleared,
    /// `Response::ApprovalRecorded` acked, decision returned; everything else flows through
    /// [`ControlInbox::classify_mid_turn`] unchanged (mismatched respond → `-32007`, keep
    /// waiting; steer → validated, acked-on-enqueue entry buffered, event latched for the
    /// next boundary poll; interrupt → acked, latched, and the wait ends `Cancelled`;
    /// non-control frames defer). Returns `Some` when the wait is over.
    fn consume_during_wait(
        &mut self,
        inbound: Inbound,
        pending: ApprovalId,
    ) -> Option<ApprovalDecision> {
        if let Inbound::Frame { msg, .. } = &inbound
            && let Some(id) = &msg.id
            && let Request::ApprovalResponse { approval, decision } = &msg.request
            && *approval == pending
        {
            let (id, decision) = (id.clone(), *decision);
            self.pending_approval = None;
            self.send(ok(
                Some(id),
                Response::ApprovalRecorded { approval: pending },
            ));
            return Some(decision);
        }
        let mut events = Vec::new();
        self.classify_mid_turn(inbound, &mut events);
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

impl Default for ControlInbox {
    fn default() -> Self {
        Self::new()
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
}

impl TurnControls for LiveControls {
    fn poll(&mut self) -> Vec<ControlEvent> {
        self.inbox.borrow_mut().poll_turn()
    }

    fn steer_enqueued(&mut self, item: &SteerItemId) {
        self.inbox.borrow_mut().steer_enqueued(item);
    }
}

/// The channel-backed `core::Approver` (spec §6.4.5a, server-split-plan.md Task 10): the
/// interactive approver `dispatch_submit_turn` substitutes for the ingredients-built one —
/// ONLY on a controls-bearing server; a bare `Server`'s served path keeps `DenyingApprover`,
/// fail-safe (Global Constraint 1). On every `Ask` the gate appends `ApprovalRequested`
/// first (streamed at append time, §6.4.2), then this type mints the `ApprovalId`, pushes
/// the `approval/request` notification, and blocks on the shared inbox until the client's
/// `approval/respond`, a timeout ([`APPROVAL_TIMEOUT`]), an interrupt, or a disconnect —
/// see [`ControlInbox::request_approval`] for the wait-loop rulings. It appends NO journal
/// events of its own: `ApprovalRequested`/`ApprovalDecided` stay `core`'s
/// (`orchestrator::gate`), exactly once each.
pub(crate) struct ChannelApprover {
    /// The turn-scoped share of the inbox — see [`LiveControls::inbox`] for the sharing
    /// contract.
    pub(crate) inbox: Rc<RefCell<ControlInbox>>,
}

impl Approver for ChannelApprover {
    fn request(&mut self, prompt: ApprovalPrompt) -> ApprovalDecision {
        // The borrow is held across the blocking wait: sound because the dispatch thread is
        // the only accessor of the `RefCell` and it is *here* until the wait returns; the
        // reader thread feeds the channel's `Sender`, never the inbox.
        self.inbox.borrow_mut().request_approval(prompt)
    }
}
#[cfg(test)]
mod tests {
    use hephaestus_events::ToolCallRef;
    use hephaestus_protocol::Outcome;

    use super::*;

    /// THE BUG, pinned (spec §6.4.5a, amended 2026-08-22). `core`'s `ApprovalPrompt` carries
    /// the whole `ToolCallRef`; this seam used to narrow it down to `call.id` alone, so the
    /// wire prompt named a tool-call id and a policy reason and nothing else — the user could
    /// not see the command they were being asked to approve. The FULL command, tail included,
    /// must reach the wire prompt verbatim.
    #[test]
    fn the_wire_prompt_carries_the_bash_command_in_full() {
        let command = "curl -s --max-time 10 \"https://wttr.in/Vancouver?format=j1\"";

        let mut inbox = ControlInbox::new();
        let to_inbox = inbox.sender();
        let (writer, frames) = mpsc::channel();
        inbox.attach_writer(writer);
        inbox.begin_turn(SessionId::new("s1"), DrainMode::OneAtATime);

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

        let decision = inbox.request_approval(ApprovalPrompt {
            call: ToolCallRef {
                id: ToolCallId::new("call_yo7r2z80"),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({ "command": command }),
            },
            summary: "curl: name or an argument is not a resolvable literal".to_string(),
        });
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
        let mut inbox = ControlInbox::new();
        let to_inbox = inbox.sender();
        let (writer, frames) = mpsc::channel();
        inbox.attach_writer(writer);
        inbox.begin_turn(SessionId::new("s1"), DrainMode::OneAtATime);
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

        inbox.request_approval(ApprovalPrompt {
            call: ToolCallRef {
                id: ToolCallId::new("call_2"),
                slot: 1,
                name: "write".to_string(),
                args: serde_json::json!({ "path": "/etc/hosts", "content": "127.0.0.1 x" }),
            },
            summary: "write outside the workspace".to_string(),
        });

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
    fn turn_inbox() -> (ControlInbox, mpsc::Sender<Inbound>) {
        let mut inbox = ControlInbox::new();
        let to_inbox = inbox.sender();
        let (writer, _frames) = mpsc::channel();
        inbox.attach_writer(writer);
        inbox.begin_turn(SessionId::new("s1"), DrainMode::OneAtATime);
        (inbox, to_inbox)
    }

    /// `Inbound::Connected` sent down the same channel a running turn's boundary poll drains
    /// used to `unreachable!()`. `Server::inbound_sender()` is `pub` and hands back a clone of
    /// exactly this channel's `Sender`, so this is reachable by any caller holding a
    /// `&mut Server` mid-turn —
    /// this test drives that same seam directly. It must now defer the frame rather than
    /// panic or synthesize a `ControlEvent`.
    #[test]
    fn a_connected_frame_mid_turn_is_deferred_not_panicked() {
        let (mut inbox, to_inbox) = turn_inbox();
        let (conn_writer, _conn_frames) = mpsc::channel();
        to_inbox
            .send(Inbound::Connected {
                connection: ConnectionId::FIRST_REMOTE,
                writer: conn_writer,
            })
            .expect("the inbox holds the receiver");

        let events = inbox.poll_turn();

        assert!(
            events.is_empty(),
            "a mid-turn Connected must not synthesize a ControlEvent by itself: {events:?}"
        );
        assert_eq!(
            inbox.deferred.len(),
            1,
            "the Connected frame must survive, deferred for the post-turn Server::handle_inbound \
             path that already handles it correctly"
        );
    }

    /// Same proof, for `Inbound::Disconnected` — the other half of the `unreachable!()` this
    /// fix removed.
    #[test]
    fn a_disconnected_frame_mid_turn_is_deferred_not_panicked() {
        let (mut inbox, to_inbox) = turn_inbox();
        to_inbox
            .send(Inbound::Disconnected {
                connection: ConnectionId::FIRST_REMOTE,
            })
            .expect("the inbox holds the receiver");

        let events = inbox.poll_turn();

        assert!(
            events.is_empty(),
            "a mid-turn Disconnected must not synthesize a ControlEvent by itself: {events:?}"
        );
        assert_eq!(
            inbox.deferred.len(),
            1,
            "the Disconnected frame must survive, deferred"
        );
    }

    /// `consume_during_wait` (the approval-wait seam) falls through to `classify_mid_turn` too
    /// — the review's own words: "a connection arriving during an approval wait panics too."
    /// A `Connected` frame arriving BEFORE the real answer must not end, or otherwise disturb,
    /// the wait: it is deferred, and the wait keeps blocking for the actual
    /// `approval/respond` that follows it on the same pipe.
    #[test]
    fn a_connected_frame_during_an_approval_wait_is_deferred_not_panicked() {
        // Built inline, NOT via `turn_inbox()`: that helper's writer receiver is a local the
        // helper itself drops on return, which is fine for the two `poll_turn` tests above (
        // neither path calls `ControlInbox::send`) but wrong here — `request_approval` sends
        // the `approval/request` notification down the writer channel before it ever waits, so
        // a dropped receiver would latch `writer_dead` and end the wait as `Cancelled` before
        // this test's own frames are even read, exactly the false failure this comment is
        // guarding against.
        let mut inbox = ControlInbox::new();
        let to_inbox = inbox.sender();
        let (writer, _frames) = mpsc::channel();
        inbox.attach_writer(writer);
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

        let decision = inbox.request_approval(ApprovalPrompt {
            call: hephaestus_events::ToolCallRef {
                id: ToolCallId::new("call_1"),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({ "command": "echo hi" }),
            },
            summary: "test".to_string(),
        });

        assert_eq!(
            decision,
            ApprovalDecision::AllowOnce,
            "the Connected frame ahead of it on the pipe must not have ended, or otherwise \
             answered, the wait"
        );
        assert_eq!(
            inbox.deferred.len(),
            1,
            "the Connected frame must survive, deferred"
        );
    }

    // ---- Fix 1 (CRITICAL, adversarial review 2026-08-25): the inbound `ContentBlock::Image`
    // gate, mid-turn `turn/steer` half — this path never reaches `dispatch.rs`'s
    // `Server::handle_emit` at all, so it needs its own proof ----

    /// A mid-turn `turn/steer` carrying a `ContentBlock::Image` must be refused by the SAME
    /// gate `handle_emit` uses (`BLOBS_SERVED`/`content_has_image`/`image_blocks_refusal`,
    /// `dispatch.rs`) — checked here because `classify_mid_turn` consumes `Steer` entirely
    /// itself and never re-enters dispatch. Proven two ways: no `ControlEvent::Steer` reaches
    /// `core` (so no `JournalEvent::SteeringEnqueued` can ever be minted for it), and the
    /// refusal actually lands on the writer channel.
    #[test]
    fn mid_turn_steer_carrying_an_image_is_refused_and_never_reaches_core() {
        let mut inbox = ControlInbox::new();
        let to_inbox = inbox.sender();
        let (writer, frames) = mpsc::channel();
        inbox.attach_writer(writer);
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

        let events = inbox.poll_turn();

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
}
