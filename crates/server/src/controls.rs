//! The control inbox: dispatch-side ownership of the reader thread's channel, the deferred
//! queue for non-control frames, and (Tasks 7–8) the mid-turn control seam
//! (docs/design/server-crate.md §6.4.3–§6.4.5; docs/plans/server-split-plan.md Tasks 5, 7, 8).
//!
//! The reader thread (`transport::serve`) is protocol-ignorant: it runs `parse_line` and sends
//! [`Inbound`] frames down one channel — nothing else. Everything protocol-aware happens on
//! the dispatch thread, in one place, so ordering between control and non-control frames is
//! exactly pipe order (spec §6.4.4's chosen ruling over reader-side classification).
//!
//! While a turn runs, the turn's boundary poll ([`LiveControls`], the server-side
//! `core::TurnControls`) pulls from this inbox: control frames (`turn/steer`,
//! `turn/interrupt`, `approval/respond`) are acted on at the seam; every other frame is pushed
//! onto the deferred queue and served in arrival order after the turn returns. While idle,
//! dispatch's loop pops the deferred queue, else blocks on `recv` — and an idle control frame
//! flows through `Server::handle_emit` like any other request, answering the §6.4.4 validation
//! table's idle rows there (`NoActiveTurn`, `-32007`).

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use hephaestus_core::{ControlEvent, TurnControls};
use hephaestus_events::{DrainMode, SessionId, SteerChannel, SteerItemId};
use hephaestus_protocol::{
    ClientMessage, ErrorData, JsonRpcVersion, Request, RequestId, Response, RpcError, ServerMessage,
};

use crate::dispatch::{error_data, ok};

/// One unit of work from the reader thread (spec §6.4.3): a parsed frame, or one of the four
/// envelope-level parse failures (`-32700`/`-32600`/`-32601`/`-32602`, spec §6.3) with
/// whatever `id` could be recovered for correlation. The reader constructs nothing else.
pub enum Inbound {
    /// A line that parsed into a well-formed client message.
    Frame(ClientMessage),
    /// A line that failed envelope-level parsing; answered as an error frame by dispatch.
    Malformed {
        /// The request id, when the line was JSON enough to recover one.
        id: Option<RequestId>,
        /// The envelope-level classification (spec §6.3).
        error: RpcError,
    },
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
    /// The reader thread's channel. Replaced per connection by [`ControlInbox::connect`].
    rx: Receiver<Inbound>,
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
    /// Mints `ApprovalId`s, strictly increasing per connection. Reserved by
    /// server-split-plan.md Task 5 for Task 10's `ChannelApprover` (spec §6.4.5a's registry);
    /// nothing consumes it until that task lands.
    #[allow(dead_code)]
    next_approval: u64,
    /// The running turn's context, `Some` exactly while `dispatch_submit_turn` is inside
    /// `Agent::run_turn` on a controls-bearing server.
    turn: Option<TurnContext>,
}

impl ControlInbox {
    /// Starts disconnected: the internal channel's sender is dropped immediately, so
    /// `next_inbound` on a never-connected inbox returns `None` (an EOF-shaped no-op) rather
    /// than blocking forever. [`ControlInbox::connect`] installs a live connection.
    pub fn new() -> Self {
        let (_tx, rx) = mpsc::channel();
        ControlInbox {
            rx,
            deferred: VecDeque::new(),
            writer: None,
            writer_dead: false,
            next_approval: 0,
            turn: None,
        }
    }

    /// Installs a fresh inbound channel for one connection, returning the `Sender` the reader
    /// thread (or a test) feeds. Any frames still sitting unread in the previous connection's
    /// channel are drained onto the deferred queue first, so nothing already read off a prior
    /// pipe is silently dropped. The inbox deliberately retains NO sender of its own: the
    /// reader dropping its `Sender` at EOF must be observable as a disconnect
    /// (spec §6.4.3 — "on EOF it drops its `Sender` and exits"; no sentinel).
    pub fn connect(&mut self) -> Sender<Inbound> {
        while let Ok(leftover) = self.rx.try_recv() {
            self.deferred.push_back(leftover);
        }
        let (tx, rx) = mpsc::channel();
        self.rx = rx;
        tx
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
        self.rx.recv().ok()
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
    /// rest. Returns the `ControlEvent`s for `core`'s boundary poll, in pipe order.
    fn poll_turn(&mut self) -> Vec<ControlEvent> {
        let mut events = Vec::new();
        loop {
            match self.rx.try_recv() {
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
        let msg = match inbound {
            Inbound::Frame(msg) => msg,
            malformed @ Inbound::Malformed { .. } => {
                self.deferred.push_back(malformed);
                return;
            }
        };
        // v1 defines no client notifications: an id-less frame is refused uniformly by
        // `handle_emit`, so it defers like any non-control frame rather than being half-acted
        // on here without an id to answer.
        let Some(id) = msg.id else {
            self.deferred.push_back(Inbound::Frame(msg));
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
                // No approval can be pending at a step boundary (the wait-loop registry is
                // Task 10's `ChannelApprover`; until then — and between waits after it — the
                // registry is empty), so this is §6.4.4's unknown-`ApprovalId` row: `-32007`,
                // and nothing pending is burned.
                self.send(error_data(Some(id), ErrorData::Approval { approval }));
            }
            request => {
                // Every non-control frame waits its turn (spec §6.4.4): deferred, answered in
                // arrival order after the turn returns.
                self.deferred.push_back(Inbound::Frame(ClientMessage {
                    jsonrpc: JsonRpcVersion,
                    id: Some(id),
                    request,
                }));
            }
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
pub(crate) struct LiveControls<'a> {
    /// The shared inbox — mutably borrowed for the turn's duration, disjoint from the
    /// `StoreSink`'s borrows of the store/subscriptions/emit sink.
    pub(crate) inbox: &'a mut ControlInbox,
}

impl TurnControls for LiveControls<'_> {
    fn poll(&mut self) -> Vec<ControlEvent> {
        self.inbox.poll_turn()
    }

    fn steer_enqueued(&mut self, item: &SteerItemId) {
        let ctx = self
            .inbox
            .turn
            .as_mut()
            .expect("steer_enqueued is only called while a turn context is captured");
        let (id, channel) = ctx.pending_steers.pop_front().expect(
            "steer_enqueued is called once per delivered Steer, in poll order \
             (core::TurnControls' contract)",
        );
        let session = ctx.session.clone();
        self.inbox.send(ok(
            Some(id),
            Response::Steered {
                session,
                item: item.clone(),
                channel,
            },
        ));
    }
}
