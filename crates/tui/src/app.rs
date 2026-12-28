//! App state and the pure update loop (plan Task 4; spec tui-crate.md §7, §5 (v2)).
//!
//! `App::update` is a pure state transition — `(state, AppEvent) → Vec<Effect>`, no IO
//! (plan Global Constraint 10). [`Effect`] names a request to send or a terminal action to
//! take, and `lib.rs::run` is the only place effects meet IO: `run` performs
//! [`Effect::Send`] by calling `Client::send` through [`App::client_mut`], immediately after
//! each `update` call and before the next event is received, so the in-flight slot this
//! module consults is always accurate at `update` entry (spec §3.1, §7).
//!
//! v2 (spec §5 (v2)) made the app **chat-first**: there is one screen — the session screen —
//! and the entry flow lands in a session immediately ([`App::entry`]: `session/create` in
//! the process cwd, then `stream/subscribe`, or the `--continue` list→resume→subscribe
//! chain). Incoming events feed two models at once: the append-only [`Transcript`] (the
//! `/wire` raw view) and the [`ChatLog`] projection (the chat view). Frames route through
//! [`crate::client::Client::route`] — a pure classification over the single in-flight slot
//! (spec §3.1) — so this module never touches the wire.

use std::io::Write;

use hephaestus_events::{
    ApprovalDecision, ContentBlock, DrainMode, Event, EventBody, JournalEvent, MetricSample,
    PermissionMode, Seq, SessionId, SteerChannel, StepId, SurfaceEvent, Timestamp, TurnEndReason,
    TurnId, TurnTrigger, UserMessage, UserOrigin,
};
use hephaestus_protocol::{
    ApprovalId, Capabilities, Capability, ErrorData, EventDraft, HiddenFilter, ModelProfileView,
    Notification, Request, Response, RpcError, ServerMessage, SessionSummary, SkillInvocation,
};

use crate::app_event::AppEvent;
use crate::chat::{ChatItem, ChatLog};
use crate::client::{Client, Connected, Pending, Routed};
use crate::render::{TurnStatus, compaction_outcome_sentence};
use crate::screens;
use crate::screens::approval::{PendingApproval, decision_label};
use crate::screens::session::SessionState;
use crate::screens::skills::{SkillEntry, SkillsOverlayState, SkippedSkillEntry};
use crate::transcript::{Block, BlockBody, Transcript};

/// One tick, in milliseconds: 250 ms, the ratatui starter template's default tick rate,
/// chosen over something faster because the spinner is the only animation and 4 Hz is
/// legible (spec §3.3; plan Global Constraint 5).
///
/// Defined once, here, because the tick is app state's unit of elapsed time
/// ([`TurnState::Running`]'s `since_ticks`); `lib.rs::run` (plan Task 9) derives its
/// `recv_timeout` duration from this same constant so the loop and the arithmetic can never
/// disagree.
pub const TICK_MS: u64 = 250;

/// The model the chat-first entry creates sessions with: `"none"`, the REPL's own create
/// default (cli command.rs) — the honest placeholder for a build with no provider
/// configuration; the status bar renders it as `no provider` (spec §5 (v2)).
pub const NO_MODEL: &str = "none";

/// The `session/list` page size: 50, the REPL's session/list default (cli repl.rs
/// `Sessions` arm), reused by the `/sessions` overlay and the `--continue` entry list.
pub const LIST_LIMIT: u32 = 50;

/// Injected time source. The fallback `say` arm (spec §5.2) stamps its `EventDraft`s with
/// it, and the `/sessions` overlay derives its relative-time labels from it (spec §5 (v2) —
/// UI-only arithmetic). Workspace invariant: timestamps are injected, never
/// `SystemTime::now()` in logic — same seam as `cli::session::Clock` and the server's store
/// clock.
pub trait Clock {
    /// Milliseconds since the Unix epoch.
    fn now_ms(&self) -> u64;
}

/// The real clock, for `lib.rs::run` (plan Task 9). Tests inject a fixed clock instead.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        // A clock before 1970 yields 0 rather than a panic — same tolerance as the cli's
        // SystemClock: a nonsense timestamp is survivable, a crashed UI is not.
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

/// Turn state, scoped to the ACTIVE session (plan Task 4: `Idle | Running { turn, since }`;
/// re-anchored off `JournalEvent::TurnStarted`/`TurnEnded` by concurrent-turns-plan.md Task 12,
/// tui-crate.md §15). Every serve-driven daemon threads turns now
/// (`Server::enable_turn_threads`, concurrent-turns-plan.md Task 4): `Response::TurnSubmitted`
/// answers at ACCEPTANCE, before the turn has run at all — a client-agnostic timing change, not
/// a TUI-specific one — so it is no longer this field's closing signal (nor, for a
/// server-initiated continuation with no local submit, its opening one). Only this session's own
/// `TurnStarted`/`TurnEnded` are, read off the same `stream/event` subscription that already
/// feeds the chat and raw views (`App::project_event`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TurnState {
    /// No turn running for the active session: its last `TurnStarted` was closed by a
    /// matching `TurnEnded`, or none has opened yet this session.
    Idle,
    /// A turn is running for the active session — opened either by THIS client's own
    /// `turn/submit` (optimistically, at send time, before any server answer) or by a
    /// `JournalEvent::TurnStarted` observed with no local submit at all (a server-driven
    /// continuation — e.g. the injected follow-up a settled background child appends,
    /// concurrent-turns.md §6.2) — closed only by this session's own `TurnEnded`, never by a
    /// response.
    Running {
        /// The ordinal running. At submit time this is a DISPLAY GUESS (derived from the
        /// session summary's `last_turn`, the same derivation as `cli::session::
        /// next_turn_from` — the TUI keeps no `next_turn` counter, plan Global Constraint 3);
        /// `JournalEvent::TurnStarted { turn, .. }` corrects it to the server's authoritative
        /// ordinal the moment the turn actually opens, for a local submit exactly as for a
        /// server-driven continuation.
        turn: TurnId,
        /// Ticks observed since [`TurnState::Running`] was (re-)entered — plan Task 4's
        /// `since`, measured in ticks because `update` is pure and owns no clock
        /// (Constraint 10). One tick is [`TICK_MS`]; `TurnStarted` resets it to 0, so a long
        /// wait for acceptance never inflates the displayed elapsed time.
        since_ticks: u64,
    },
}

/// What `update` asks `run` to do — spec §7: "`Effect` names a request to send or a
/// terminal action to take, and `run` is the only place effects meet IO" (plan Global
/// Constraint 10). Repainting is not an effect: `run` redraws after every event.
#[derive(Clone, PartialEq, Debug)]
pub enum Effect {
    /// Send this request on the wire: `run` calls `Client::send` (via [`App::client_mut`])
    /// with it, immediately, before the next event is received. `update` emits at most one
    /// per call and only while the in-flight slot is empty (spec §3.1), so the send cannot
    /// be refused.
    Send(Request),
    /// Send this CONTROL request — `approval/respond`, `question/respond`, `turn/steer`,
    /// `turn/interrupt` — **bypassing the single in-flight slot**: `run` calls
    /// `Client::send_control` with it.
    ///
    /// The narrowing of spec §3.1, dated 2026-08-22, is ruled at
    /// [`crate::client::Client::send_control`] and rests on server-crate.md §6.4.3
    /// (the reader thread dissolves transport.rs's old precondition 2) and §6.4.4 (dispatch
    /// consumes control frames mid-turn, defers everything else). Emitting this while
    /// `turn/submit` occupies the slot is not a bug — it is the only way an approval, a
    /// steer, or an interrupt can reach a turn that is already running.
    SendControl(Request),
    /// Restore the terminal — raw mode off, alternate screen left — and exit the loop,
    /// dropping the write half so the server unwinds (spec §3.3 teardown; §5.3 `/quit`,
    /// spec §5 (v2)'s Ctrl+C).
    Quit,
    /// Write the finished `/export` file to disk — the one piece of local, non-wire IO `run`
    /// performs (spec §7; Constraint 10: `update` stays IO-free). `App::on_response`'s
    /// `Response::Events` arm only ever ACCUMULATES bytes in memory
    /// (`serde_json::to_writer` into a `Vec<u8>` is not IO); this effect is emitted once,
    /// when a short page ends the loop, and `perform_effects` is the only place the
    /// filesystem is actually touched (gateway-crate.md §9.1, §9.3).
    WriteExportFile {
        /// Destination path, as the user typed it to `/export`.
        path: String,
        /// The exact bytes to write: `serde_json::to_writer(&event)` then `b"\n"` per event,
        /// already assembled — byte-identical to what `events::write_jsonl` used to write
        /// server-side (crates/events/src/storage.rs:107-114).
        contents: Vec<u8>,
        /// Event count, for the `exported N events to PATH` notice.
        count: u64,
    },
}

/// The follow-up step of a multi-step session flow, held as an INTENT rather than a built
/// request because the next step may need data only the in-flight reply carries, and
/// because effects are performed by `run` between updates, so "send B only after A's reply
/// lands" must live in state (plan Task 6; Global Constraint 2: one request after the
/// other, never pipelined). Intents CHAIN: consuming one may install the next (the v2
/// unsubscribe → resume → subscribe walk — spec §5 (v2)).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PendingIntent {
    /// When the in-flight reply lands Ok, subscribe to the then-current session with
    /// `stream/subscribe { from_seq: 0 }` — the subscription is the transcript's only data
    /// source (spec §5.1), for the create, resume, and `--continue` paths alike.
    SubscribeCurrent,
    /// When the in-flight reply lands Ok, refresh the `/sessions` overlay with
    /// `session/list` (the close-session flow — spec §5 (v2)).
    RefreshSessions,
    /// The `--continue` entry chain (spec §5 (v2)): the in-flight `session/list` reply
    /// stashes the newest open cwd-matching session ([`App::on_response`]'s `Sessions`
    /// arm), and consuming this intent resumes it — or falls back to `session/create` —
    /// then chains [`PendingIntent::SubscribeCurrent`].
    ContinueFromList,
    /// The switch-session chain (spec §5 (v2)): after the in-flight `stream/unsubscribe`
    /// reply, resume this session, then chain [`PendingIntent::SubscribeCurrent`].
    ResumeTarget(SessionId),
    /// The new-session chain (spec §5 (v2)): after the in-flight `stream/unsubscribe`
    /// reply, create a fresh session in the process cwd with this model string, then chain
    /// [`PendingIntent::SubscribeCurrent`]. `/new` carries the roster default; a `/model`
    /// switch carries the picked choice's name (tui-crate.md §5.8 — a session's model is
    /// fixed at its start, so a model switch IS a new session).
    NewSession {
        /// The `model` string for the chained `session/create`.
        model: String,
    },
}

/// Accumulated state for the client-side `/export` loop (gateway-crate.md §9.1: `log/export`
/// left the wire, so the client pages `log/events` and writes the file itself). `App::export`
/// is `Some` from the first page's request until the export finishes (a short page) or errors
/// — the single in-flight slot (tui-crate.md §3.1) guarantees nothing else can be mid-flight
/// meanwhile, so `App::on_response`'s generic `Response::Events` handling (`/log`, `/seq`)
/// checks this first to tell an export's own page apart from an inspector query.
///
/// Two consequences of that, recorded rather than accidental (Fix 7, review 2026-08-23 —
/// open question gateway-crate.md §16 Q8): `buffer` holds the WHOLE export until the loop
/// ends, reintroducing on the client the same shape of transient-memory cost
/// gateway-crate.md §9.2 rejected for the server's "return the whole jsonl in one response"
/// alternative — a session's whole exported byte count, held at once, rather than one page
/// at a time. And the export cannot be cancelled: `issue_request`'s single-in-flight-slot
/// rule refuses every OTHER slash command for as many round trips as the session has pages
/// of events, with no Esc path out the way a running turn has one. Both are a defensible
/// consequence of Constraint 10 (`update` stays IO-free, so there is nowhere to stream the
/// write from mid-loop) rather than an oversight — but do NOT build cancellation to fix the
/// second one; it is recorded as an open question, not a task.
#[derive(Clone, PartialEq, Debug)]
struct ExportState {
    /// The session being exported — carried so the next page's request can be rebuilt.
    session: SessionId,
    /// Destination path, kept for the finishing write and notice.
    path: String,
    /// The `Seq` the next page starts from — advanced by the events actually returned in
    /// each page, NEVER by `Response::Events::next_seq` ("The `Seq` the next append will
    /// mint" — `crates/protocol/src/response.rs:69`, the authoritative statement for what
    /// the field means; Fix 8, review 2026-08-23, corrects the citation from server-crate.md
    /// §5.5, which only declares the field). Reusing it here would silently skip events
    /// whenever the log outgrows one page.
    from_seq: Seq,
    /// Every exported event, already serialized: `serde_json::to_writer` then `b"\n"` per
    /// event — the same bytes `events::write_jsonl` produces server-side
    /// (crates/events/src/storage.rs:107-114). Held in memory and written in one
    /// `Effect::WriteExportFile` when the loop ends (Constraint 10: `update` stays IO-free).
    buffer: Vec<u8>,
    /// Events folded into `buffer` so far, for the final `exported N events to PATH` notice.
    count: u64,
    /// Page size this loop requests each round: gateway-crate.md §12(e)'s worked example
    /// (500), threaded through as DATA rather than a `pub const` (gateway-crate.md §11's
    /// provenance test reads only core/config.rs and gateway/config.rs) so the "was this page
    /// short" check below and the next request agree by construction — one literal, set once
    /// in `App::issue_export`.
    page_limit: u32,
    /// Set once a page shorter than `page_limit` arrives: the loop is over and
    /// `App::take_export_effect` should emit the finishing write, not another page request.
    done: bool,
}

/// Token totals accumulated from `Metric { Tokens { .. } }` journal events, for the status
/// bar's `12.3k in / 4.1k out` segment (spec §5 (v2)). `input` folds `cache_read` and
/// `cache_write` in — cached tokens are still tokens the model consumed, just billed
/// differently, and one honest "in" number beats three small ones on a one-line bar.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TokenTotals {
    /// Input tokens: prompt + cache reads + cache writes.
    pub input: u64,
    /// Output tokens.
    pub output: u64,
}

/// The whole client-side state: the session screen's UI state, the current session, the
/// turn state, the queued submit, the [`Client`] (which owns the single in-flight slot),
/// the raw [`Transcript`] and the [`ChatLog`] projection (plan Task 4; spec §7, §5 (v2)).
///
/// Generic over `W` because the `Client` holds the transport's write half; tests use a
/// `Vec<u8>`. `App` itself never writes — only `run`, performing [`Effect::Send`], does.
pub struct App<W: Write> {
    /// The transport edge: id minting, the in-flight slot, frame classification.
    client: Client<W>,
    /// The handshake's yield (spec §3.2): capabilities feed the say branch (spec §5.2) and
    /// the affordance gate (spec §4, Constraint 4); the versions feed `/status`
    /// (spec §5 (v2) — the SERVER's numbers, because the far end of the pipe may be any
    /// build).
    connected: Connected,
    /// Time source (see [`Clock`]); injected, never read from the system inside `update`
    /// logic paths that tests drive.
    clock: Box<dyn Clock>,
    /// The canonicalized process working directory, injected by `run` (spec §5 (v2)):
    /// entry creates the session here, `/new` creates here, and `--continue` matches
    /// against it. Injected rather than read from `std::env` so tests stay hermetic.
    cwd: String,
    /// The model roster, default first — fetched over the wire via `models/list`, right
    /// after the handshake and before `App::new` is ever called (spec §4.1's Ruling D1;
    /// tui-crate.md §12 Q6, amended by Task 10): the TUI never opens `hephaestus.toml` and,
    /// since Task 10, never receives the roster as in-process data either — it asks the
    /// server like every other client. Empty when no provider is configured. Entry and
    /// `/new` create with the first entry's name; `/model` picks among all of them.
    models: Vec<ModelProfileView>,
    /// The one screen's UI state (spec §5 (v2): chat-first, no picker screen): editor,
    /// scroll, subscription bookkeeping, and the `/sessions` overlay.
    ui: SessionState,
    /// The current session's summary, as the server last reported it. `last_turn` is
    /// updated only from server-confirmed data (a `TurnSubmitted` or fallback-say `Appended`
    /// reply) — a mirror of the log, never a client-side counter (Constraint 3).
    session: Option<SessionSummary>,
    /// Turn state for the status bar (spec §5 (v2)).
    turn: TurnState,
    /// The queued-submit slot: at most ONE line waits while a request is in flight and is
    /// dispatched when the slot frees (spec §3.1's ruling; plan Global Constraint 2).
    queued_submit: Option<String>,
    /// `Some(ordinal)` while a fallback say `log/append` is in flight: on the `Appended`
    /// reply the summary's `last_turn` is set to this server-confirmed ordinal (the batch's
    /// last draft is `TurnEnded { turn }`); on an error reply it is discarded — the same
    /// rollback the REPL performs via `rewind_turn` (cli repl.rs `say` arm).
    fallback_say: Option<TurnId>,
    /// The terminal-error state (plan Task 4 test 4): set on [`AppEvent::ServerClosed`].
    /// Once closed, nothing sends and input is refused with a notice — the wire is gone.
    closed: bool,
    /// The session-flow follow-up (plan Task 6): fired when the in-flight reply lands Ok,
    /// dropped when it lands as an error (the chain's first step failed, so its second
    /// step has nothing to stand on).
    pending_intent: Option<PendingIntent>,
    /// The `--continue` pick, stashed by the `Sessions` reply while
    /// [`PendingIntent::ContinueFromList`] is pending: the newest open session whose cwd
    /// matches [`App::cwd`], or `None` when the fallback create should run (spec §5 (v2)).
    continue_choice: Option<SessionId>,
    /// `Some(name)` while a `/model` switch's create chain is in flight (tui-crate.md
    /// §5.8): the picked choice's name, consumed by the `SessionCreated` arm to push the
    /// model-switch notice into the NEW session's chat — `set_session` resets the chat, so
    /// the notice cannot be pushed before the session is installed. Dropped when the chain
    /// errors or the wire dies, exactly like [`App::pending_intent`].
    model_switch: Option<String>,
    /// The `/wire` toggle (spec §5 (v2)): while on, the transcript area shows the RAW view
    /// (the append-only [`Transcript`]: v1 event lines + frame traces) instead of the chat
    /// projection. Lives here — not in screen state — because the incoming funnel
    /// ([`App::update`]'s `Frame` arm) and the outgoing funnel (the effects `update`
    /// returns) are both this struct's.
    wire_trace: bool,
    /// The append-only raw log (spec §6) — every wire event and trace line, the `/wire`
    /// view's data.
    transcript: Transcript,
    /// The chat projection (spec §5 (v2)) — the default view's data.
    chat: ChatLog,
    /// Token totals from `Metric { Tokens }` events, `None` until the first sample
    /// (spec §5 (v2): the status bar shows the segment only once tokens have been seen).
    tokens: Option<TokenTotals>,
    /// The NEWEST `Metric { Tokens }` sample's body size (`input + cache_read + cache_write`),
    /// `None` until the first sample — the heat gauge's `body_tokens` (theme-crate.md's
    /// `HeatInput`, ported from `web/src/ui/heat.ts`'s `HeatInput.bodyTokens`). Deliberately
    /// NOT [`App::tokens`]: that field is the running session-spend FOLD (input tokens billed
    /// across every request), while the gauge reads the live context body's CURRENT size —
    /// the same distinction `web/src/ui/heat.ts`'s own doc draws between
    /// `AppState.latestTokens` (the gauge's fill) and `AppState.tokens` (the status bar's "N
    /// in / N out" readout).
    latest_body_tokens: Option<u64>,
    /// The trace stats fold (observability-plan.md Task 8; observability.md §6): the Rust
    /// twin of `web/src/projection/trace.ts`'s aggregate figures, fed one event at a time
    /// beside [`App::tokens`]'s own accumulation. `/status` renders it via
    /// `trace_stats::trace_stats_line`.
    trace_stats: crate::trace_stats::TraceStatsFold,
    /// Approvals answered but not yet acknowledged: the decision this client sent, kept so
    /// the `ApprovalRecorded` reply — which carries only the [`ApprovalId`] (server spec
    /// §6.4.7: "deliberately thin") — can name the decision in its chat notice. A `Vec`,
    /// drained by id; at most one entry deep in practice (approvals are serialized by the
    /// server, spec §6.4.5a) but not assumed to be.
    answered_approvals: Vec<(ApprovalId, ApprovalDecision)>,
    /// The text of every `turn/steer` still awaiting its answer, oldest first. Kept because
    /// a REFUSED steer (`-32009 SteerRejected`, `-32008 NoActiveTurn`) must fail exactly
    /// its own local echo, and `Response::Steered` carries no content to match on — while
    /// the steer's echo is never the oldest pending one, since the running turn's own
    /// submit is older. FIFO: the server answers control frames in arrival order
    /// (server-crate.md §6.4.5b — "correlated FIFO with the buffered `RequestId`s").
    steers_in_flight: Vec<String>,
    /// The in-progress `/export` page-and-write loop, if any (gateway-crate.md §9.1). `Some`
    /// only once the first page's request has actually gone out — see `App::issue_export`.
    export: Option<ExportState>,
    /// skills Task 12/16: populated from `skill/list`. That method does not exist on the
    /// wire yet (Task 11/12), so this is always empty today — `command::parse`'s `/name`
    /// sugar and the `/skills` overlay both have an honestly empty catalog to work from
    /// rather than nothing at all (skills.md §10.1).
    known_skills: Vec<String>,
    /// Whether the most recently seen `JournalEvent::PermissionModeChanged` is still
    /// outstanding (permission-modes.md §6.2/§7.1's `pending`: a mode change requested
    /// mid-turn is logged now and takes effect at the next turn). `self.session`'s own
    /// `mode` field is mutated to the event's `to` on every such event regardless of
    /// `pending` (permission-modes.md §12.1's chip fold: "seeded from `SessionSummary.mode`
    /// … then advanced by `PermissionModeChanged`" — the DECLARED value, not `core`'s own
    /// §5.3 model-context fold, which is a different, narrower question this client never
    /// has to answer). `false` — never `None` — because a fresh session (`App::set_session`)
    /// has nothing outstanding.
    mode_pending: bool,
}

impl<W: Write> App<W> {
    /// Builds the app in its start state: empty session screen, no session, idle turn,
    /// empty transcript and chat. `connected` comes from `Client::handshake` (spec §3.2) and
    /// `models` from `Client::fetch_models` (spec §4.1's Ruling D1, Task 10) — both blocking
    /// pre-thread round trips `run` performs before constructing the `App`; `cwd` is the
    /// canonicalized process working directory `run` resolved (spec §5 (v2)). Tests build
    /// canned ones.
    pub fn new(
        client: Client<W>,
        connected: Connected,
        clock: Box<dyn Clock>,
        cwd: String,
        models: Vec<ModelProfileView>,
    ) -> Self {
        App {
            client,
            connected,
            clock,
            cwd,
            models,
            ui: SessionState::default(),
            session: None,
            turn: TurnState::Idle,
            queued_submit: None,
            fallback_say: None,
            closed: false,
            pending_intent: None,
            continue_choice: None,
            model_switch: None,
            wire_trace: false,
            transcript: Transcript::new(),
            chat: ChatLog::new(),
            tokens: None,
            latest_body_tokens: None,
            trace_stats: crate::trace_stats::TraceStatsFold::default(),
            answered_approvals: Vec::new(),
            steers_in_flight: Vec::new(),
            export: None,
            known_skills: Vec::new(),
            mode_pending: false,
        }
    }

    /// The chat-first entry flow (spec §5 (v2)), issued by `run` once, right after the
    /// handshake: `session/create { cwd, model }` — `model` is the roster default
    /// ([`App::default_model`], tui-crate.md §5.8) — then, via the pending intent,
    /// `stream/subscribe { from_seq: 0 }`. With `continue_session` the chain is
    /// `session/list` → resume the newest open cwd-matching session (or fall back to
    /// create) → subscribe, one request at a time (Global Constraint 2).
    pub fn entry(&mut self, continue_session: bool) -> Vec<Effect> {
        if continue_session {
            let effects = self.issue_request(Request::ListSessions {
                limit: LIST_LIMIT,
                cwd: None,
                hidden: HiddenFilter::Exclude,
            });
            if !effects.is_empty() {
                self.pending_intent = Some(PendingIntent::ContinueFromList);
            }
            effects
        } else {
            let effects = self.issue_request(Request::CreateSession {
                cwd: self.cwd.clone(),
                model: self.default_model(),
                parent: None,
                forked_from: None,
            });
            if !effects.is_empty() {
                self.pending_intent = Some(PendingIntent::SubscribeCurrent);
            }
            effects
        }
    }

    /// The transport edge, read-only (in-flight inspection).
    pub fn client(&self) -> &Client<W> {
        &self.client
    }

    /// The transport edge, mutable — for `run` (and layer-1 tests standing in for it) to
    /// perform [`Effect::Send`] via `Client::send`. `update` itself never calls `send`
    /// (Constraint 10: only `run` touches the transport).
    pub fn client_mut(&mut self) -> &mut Client<W> {
        &mut self.client
    }

    /// Capabilities from the handshake (spec §3.2).
    pub fn capabilities(&self) -> &Capabilities {
        &self.connected.capabilities
    }

    /// The protocol version the SERVER reported at `initialize` — `/status`'s `protocol P`
    /// (spec §5 (v2); pre-1.0, a mismatch is a rejection, and the number on screen is the
    /// first thing a bug report needs).
    pub fn protocol_version(&self) -> u32 {
        self.connected.protocol_version
    }

    /// The event schema version the SERVER reported at `initialize` — `/status`'s
    /// `schema S` (spec §5 (v2)).
    pub fn schema_version(&self) -> u32 {
        self.connected.schema_version
    }

    /// The server build's own version string, from the handshake (spec §3.2).
    pub fn server_version(&self) -> &str {
        &self.connected.server_version
    }

    /// The canonicalized process working directory the entry flow creates sessions in
    /// (spec §5 (v2)).
    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    /// The model roster, default first — empty when no provider is configured
    /// (tui-crate.md §5.8), fetched over the wire via `models/list` (spec §4.1's Ruling D1,
    /// Task 10).
    pub fn models(&self) -> &[ModelProfileView] {
        &self.models
    }

    /// The skill names `command::parse`'s `/name` sugar and the `/skills` overlay resolve
    /// against — always empty until Task 12/16 lands `skill/list` (see the field's own
    /// doc). Never a `HashSet`: display order matters the moment this is non-empty, exactly
    /// as `models` above stays a `Vec`.
    pub fn known_skills(&self) -> &[String] {
        &self.known_skills
    }

    /// The `model` string a fresh session is created with (tui-crate.md §5.8): the roster
    /// default (first entry)'s name, or the [`NO_MODEL`] placeholder when no provider is
    /// configured — the pre-roster behavior, preserved for the empty case.
    fn default_model(&self) -> String {
        self.models
            .first()
            .map(|m| m.name.clone())
            .unwrap_or_else(|| NO_MODEL.to_string())
    }

    /// The status bar's model segment (tui-crate.md §5.8), resolved against the roster:
    /// the roster NAME when the active session's model string matches a choice's name or
    /// tag; the default (first) choice's name for the `"none"` placeholder — that is what
    /// the server will actually run per turn; the raw string when it matches nothing; and
    /// the `"none"` placeholder (which `render::status_line` renders as `no provider`)
    /// ONLY when the roster is empty. `None` before a session exists.
    pub fn model_display(&self) -> Option<String> {
        let summary = self.session.as_ref()?;
        if self.models.is_empty() {
            return Some(NO_MODEL.to_string());
        }
        if summary.model == NO_MODEL {
            return self.models.first().map(|m| m.name.clone());
        }
        match roster_index(&self.models, &summary.model) {
            Some(index) => Some(self.models[index].name.clone()),
            None => Some(summary.model.clone()),
        }
    }

    /// The current wall-clock instant, from the injected clock — the `/sessions` overlay's
    /// relative-time labels are computed against this at draw time (spec §5 (v2), UI-only
    /// arithmetic).
    pub fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    /// The session screen's UI state.
    pub fn ui(&self) -> &SessionState {
        &self.ui
    }

    /// The session screen's UI state, mutable — the screen module owns its fields through
    /// this.
    pub fn ui_mut(&mut self) -> &mut SessionState {
        &mut self.ui
    }

    /// The current session's summary, as the server last reported it.
    pub fn session(&self) -> Option<&SessionSummary> {
        self.session.as_ref()
    }

    /// Turn state.
    pub fn turn(&self) -> TurnState {
        self.turn
    }

    /// Turn state converted to the status bar's vocabulary (`render::status_line` input):
    /// ticks become whole elapsed seconds via [`TICK_MS`], and the tick count doubles as the
    /// spinner frame counter (`status_line` indexes modulo the frame set's length).
    pub fn turn_status(&self) -> TurnStatus {
        match self.turn {
            TurnState::Idle => TurnStatus::Idle,
            TurnState::Running { turn, since_ticks } => TurnStatus::Running {
                turn,
                elapsed_secs: since_ticks * TICK_MS / 1000,
                spinner_frame: since_ticks as usize,
            },
        }
    }

    /// The queued-submit slot's content, if a line is waiting (spec §3.1).
    pub fn queued_submit(&self) -> Option<&str> {
        self.queued_submit.as_deref()
    }

    /// Whether the server closed the connection — the terminal-error state (plan Task 4
    /// test 4). The banner is in the transcript; nothing sends any more.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Queue `intent` to fire when the in-flight request's reply lands Ok (plan Task 6).
    /// Callers set it in the same breath as the send whose reply it rides on; an error
    /// reply drops it.
    pub fn set_pending_intent(&mut self, intent: PendingIntent) {
        self.pending_intent = Some(intent);
    }

    /// The queued session-flow follow-up, if any.
    pub fn pending_intent(&self) -> Option<&PendingIntent> {
        self.pending_intent.as_ref()
    }

    /// Whether the `/wire` raw view is on (spec §5 (v2)).
    pub fn wire_trace(&self) -> bool {
        self.wire_trace
    }

    /// Toggle the `/wire` raw view (spec §5 (v2)); returns the new state so the command can
    /// say which way it flipped.
    pub fn toggle_wire_trace(&mut self) -> bool {
        self.wire_trace = !self.wire_trace;
        self.wire_trace
    }

    /// The append-only raw transcript (spec §6) — the `/wire` view's data.
    pub fn transcript(&self) -> &Transcript {
        &self.transcript
    }

    /// The raw transcript, mutable — kept for the trace pushes and tests; append-only by
    /// the `Transcript` API itself.
    pub fn transcript_mut(&mut self) -> &mut Transcript {
        &mut self.transcript
    }

    /// The chat projection (spec §5 (v2)) — the default view's data.
    pub fn chat(&self) -> &ChatLog {
        &self.chat
    }

    /// Token totals from `Metric { Tokens }` events, `None` until the first sample
    /// (spec §5 (v2)).
    pub fn tokens(&self) -> Option<TokenTotals> {
        self.tokens
    }

    /// The heat gauge's whole reading (product-pass "Signature" item 2) — the status line's
    /// pure decision, computed fresh from state this app already holds:
    /// [`App::latest_body_tokens`], the current session's `context_window`
    /// (`SessionSummary.context_window`, already on the wire — ctx-window-plan.md), and
    /// whether the newest chat item is a `Compacted` row (`web/src/ui/App.tsx`'s own
    /// `justCompacted`: "computed... from the chat projection's own newest compacted row",
    /// ported here the same way rather than tracked as a separate flag).
    pub fn heat_reading(&self) -> crate::theme::HeatReading {
        let body_budget = self.session.as_ref().and_then(|s| s.context_window);
        let just_compacted = matches!(self.chat.items().last(), Some(ChatItem::Compacted { .. }));
        crate::theme::heat_reading(crate::theme::HeatInput {
            body_tokens: self.latest_body_tokens,
            body_budget,
            just_compacted,
        })
    }

    /// The trace stats fold's current figures (observability-plan.md Task 8), for `/status`'s
    /// stats line.
    pub fn trace_stats(&self) -> crate::trace_stats::TraceStats {
        self.trace_stats.stats()
    }

    /// Whether the session's most recently declared permission-mode change is still
    /// outstanding (permission-modes.md §6.2's `pending`) — `render::status_line`'s
    /// `· next turn` qualifier reads this alongside [`App::session`]'s own `mode` field.
    pub fn mode_pending(&self) -> bool {
        self.mode_pending
    }

    /// Push a notice into BOTH views (spec §5 (v2): the chat and `/wire` views are two
    /// renderings of one conversation; local notices belong to both).
    pub fn push_notice(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.transcript.push(Block::notice(text.clone()));
        self.chat.push(ChatItem::Notice(text));
    }

    /// Push an error banner into both views (transport failures, stray ids, the closed
    /// connection).
    pub fn push_banner(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.transcript.push(Block::banner(text.clone()));
        self.chat.push(ChatItem::Warning(text));
    }

    /// Push a server-typed RPC error into both views.
    fn push_error(&mut self, error: RpcError) {
        self.transcript.push(Block {
            seq: None,
            body: BlockBody::Error(error.clone()),
        });
        self.chat.push(ChatItem::Error(error));
    }

    /// Install `summary` as the current session: fresh transcript, chat, and token totals
    /// (a *different* session's scrollback, refilled by the `stream/subscribe
    /// { from_seq: 0 }` replay — spec §5.1), idle turn, empty queue, overlay closed. The
    /// EDITOR is deliberately preserved (spec §5 (v2)): the chat-first entry means a user
    /// may already be typing while `session/create` is in flight, and installing the reply
    /// must not eat the draft.
    pub fn set_session(&mut self, summary: SessionSummary) {
        // A question names the session whose turn it parks, and this screen answers only the one
        // it shows: a switch drops the queue's other sessions' entries rather than leave a
        // question over a transcript it is not about. The server sends it again to whoever
        // subscribes while it is open, so coming back to that session brings it back.
        self.ui
            .questions
            .retain(|pending| pending.session == summary.id);
        self.session = Some(summary);
        self.turn = TurnState::Idle;
        self.queued_submit = None;
        self.fallback_say = None;
        // Fix 3 (review, 2026-08-23): an in-progress (or zombie — see `App::abandon_export`)
        // `/export` names the OLD session by id (`ExportState::session`) and its
        // `Response::Events` handling keys on `self.export.is_some()` alone
        // (gateway-crate.md §9.1). Left uncleared across a switch, the stale export would
        // page `log/events` for a session this app no longer shows AND swallow the reply
        // that should have subscribed the NEW one.
        self.export = None;
        self.transcript = Transcript::new();
        self.chat = ChatLog::new();
        self.tokens = None;
        self.latest_body_tokens = None;
        self.ui.subscribed = false;
        self.ui.scroll_top = None;
        self.ui.overlay = None;
        self.ui.model_picker = None;
        // A fresh install has nothing outstanding — the new `summary.mode` is the whole
        // story until the first `PermissionModeChanged` on this session's stream.
        self.mode_pending = false;
    }

    /// Switch to `target` (the `/sessions` overlay's Enter — spec §5 (v2)): unsubscribe the
    /// current session if watching, then resume, then subscribe — one request at a time via
    /// the intent chain. Switching to the session already current is a quiet no-op.
    pub fn switch_session(&mut self, target: SessionId) -> Vec<Effect> {
        if self.session.as_ref().is_some_and(|s| s.id == target) {
            return Vec::new();
        }
        match (self.ui.subscribed, self.session.as_ref()) {
            (true, Some(current)) => {
                let session = current.id.clone();
                let effects = self.issue_request(Request::Unsubscribe { session });
                if !effects.is_empty() {
                    self.pending_intent = Some(PendingIntent::ResumeTarget(target));
                }
                effects
            }
            _ => {
                let effects = self.issue_request(Request::ResumeSession { session: target });
                if !effects.is_empty() {
                    self.pending_intent = Some(PendingIntent::SubscribeCurrent);
                }
                effects
            }
        }
    }

    /// Start a fresh session in the process cwd (`/new`, and the overlay's `n` —
    /// spec §5 (v2)) with the roster default model (tui-crate.md §5.8): unsubscribe the
    /// current session if watching, then create, then subscribe — the same intent chain as
    /// [`App::switch_session`]. No prompts: the old cwd/model create-prompt flow is
    /// retired (spec §5 (v2)).
    pub fn new_session(&mut self) -> Vec<Effect> {
        self.create_session_chain(self.default_model())
    }

    /// Switch to `choice` (`/model <name>`, and the picker's Enter — tui-crate.md §5.8).
    /// A session's model is FIXED at its start (the one-Preamble cache-prefix invariant),
    /// so a model switch is a NEW session in the process cwd, via the same
    /// unsubscribe-if-watching → `session/create { cwd, model }` → subscribe chain as
    /// `/new`. Picking the choice the current session already runs is a local notice, no
    /// wire traffic; while a request is in flight the chain's first request is refused
    /// with the standard notice (spec §3.1) and nothing is stashed.
    pub fn switch_model(&mut self, choice: &ModelProfileView) -> Vec<Effect> {
        if let Some(summary) = &self.session
            && (summary.model == choice.name || summary.model == choice.model_tag)
        {
            self.push_notice(format!("already on {}", choice.name));
            return Vec::new();
        }
        let effects = self.create_session_chain(choice.name.clone());
        if !effects.is_empty() {
            // Stashed only when the chain actually started: consumed by the
            // `SessionCreated` arm to push the switch notice into the NEW chat.
            self.model_switch = Some(choice.name.clone());
        }
        effects
    }

    /// The shared new-session chain (`/new`, the overlay's `n`, and `/model` switches —
    /// spec §5 (v2); tui-crate.md §5.8): unsubscribe the current session if watching, then
    /// `session/create { cwd, model }`, then subscribe — one request at a time via the
    /// intent chain.
    fn create_session_chain(&mut self, model: String) -> Vec<Effect> {
        match (self.ui.subscribed, self.session.as_ref()) {
            (true, Some(current)) => {
                let session = current.id.clone();
                let effects = self.issue_request(Request::Unsubscribe { session });
                if !effects.is_empty() {
                    self.pending_intent = Some(PendingIntent::NewSession { model });
                }
                effects
            }
            _ => {
                let effects = self.issue_request(Request::CreateSession {
                    cwd: self.cwd.clone(),
                    model,
                    parent: None,
                    forked_from: None,
                });
                if !effects.is_empty() {
                    self.pending_intent = Some(PendingIntent::SubscribeCurrent);
                }
                effects
            }
        }
    }

    /// Pure state transition — `(state, AppEvent) → Vec<Effect>`, no IO (spec §7; plan
    /// Global Constraint 10). Only `lib.rs::run` performs the returned effects.
    pub fn update(&mut self, event: AppEvent) -> Vec<Effect> {
        // `/wire` incoming half (spec §5 (v2)): while the raw view is on, every frame both
        // directions is recorded as a dim trace line. This arm is the one funnel every
        // incoming frame passes through; the outgoing half traces the effects this update
        // returns, below.
        if self.wire_trace
            && let AppEvent::Frame(message) = &event
        {
            let line = serde_json::to_string(message)
                .expect("a decoded ServerMessage always re-serializes");
            self.transcript.push(Block {
                seq: None,
                body: BlockBody::Trace {
                    outgoing: false,
                    line,
                },
            });
        }
        let effects = match event {
            AppEvent::Frame(message) => self.on_frame(message),
            AppEvent::BadFrame { line, error } => {
                // Never silently dropped (spec §3): the undecodable line is a banner.
                self.push_banner(format!("bad frame: {error} — line: {line}"));
                Vec::new()
            }
            AppEvent::ServerClosed => {
                // The terminal-error state (plan Task 4 test 4): the wire is gone, so
                // nothing can be in flight, running, queued, or intended any more. Idle,
                // not a spinner over a dead connection.
                self.closed = true;
                self.turn = TurnState::Idle;
                self.queued_submit = None;
                self.fallback_say = None;
                self.pending_intent = None;
                self.model_switch = None;
                // Fix 3 (review, 2026-08-23): a dead wire can never answer the export
                // loop's next page either — leaving `self.export` `Some` here would let it
                // survive as a zombie that `Response::Events` handling could mistake a
                // later, unrelated reply for (it never arrives once `closed`, but nothing
                // else in this app should have to reason about that to stay correct).
                self.export = None;
                // Every unconfirmed local echo — in-flight and queued alike — can never
                // confirm now: marked failed, never left implying delivery (spec §5.6 (v2)).
                self.chat.fail_all_pending_echoes();
                // A prompt whose answer can never be delivered must not keep owning the
                // keyboard: the server's own `Disconnected` path denies the call as
                // `Cancelled` (server spec §6.4.5a).
                self.ui.approvals.clear();
                self.ui.questions.clear();
                self.answered_approvals.clear();
                self.steers_in_flight.clear();
                self.push_banner("server closed the connection");
                Vec::new()
            }
            AppEvent::Key(key) => {
                // Key routing is the session screen's business — `app.rs` only routes.
                // The no-affordance gate of spec §4 (plan Global Constraint 4) holds
                // structurally: the screen module constructs no approval, steering, or
                // compaction request for any key — plan Task 4 test 6 pins it.
                screens::session::handle_key(self, key)
            }
            AppEvent::Resize(_, _) => {
                // `run` redraws after every event; a resize needs no effect of its own.
                Vec::new()
            }
            AppEvent::Tick => {
                // The idle heartbeat drives the spinner and the elapsed display (spec §3.3);
                // it does nothing while Idle (plan Task 4 test 5).
                if let TurnState::Running { since_ticks, .. } = &mut self.turn {
                    *since_ticks += 1;
                }
                Vec::new()
            }
        };
        // `/wire` outgoing half. The trace shows the request as `{"method":…,"params":…}` —
        // the id is minted by `Client::send` only when `run` performs the effect, after
        // this pure function returns (Constraint 10), so the envelope cannot be shown here;
        // incoming traces carry the full frame.
        if self.wire_trace {
            for effect in &effects {
                // Both send variants trace: a control frame crosses the wire exactly like
                // any other request, and `/wire` renders what crossed the wire.
                if let Effect::Send(request) | Effect::SendControl(request) = effect {
                    let line = serde_json::to_string(request)
                        .expect("a Request built from valid values always serializes");
                    self.transcript.push(Block {
                        seq: None,
                        body: BlockBody::Trace {
                            outgoing: true,
                            line,
                        },
                    });
                }
            }
        }
        effects
    }

    /// Plain-text input submitted from the composer (spec §5.2): builds `say` per the
    /// capability branch, or queues the line while a request is in flight (spec §3.1 —
    /// "an input submit is queued and dispatched when the slot frees").
    pub fn submit_line(&mut self, text: String) -> Vec<Effect> {
        if self.closed {
            self.push_notice("the server connection is closed — input not sent");
            return Vec::new();
        }
        // MID-TURN STEERING (server-crate.md §6.4.5b): while a turn runs, Enter is no longer
        // a local queue — it is a real `turn/steer` on the CONTROL path, delivered to
        // `core`'s steering queues at the next step-boundary poll. The line echoes
        // immediately, exactly like an idle submit; the server's drained
        // `UserMessage { origin: Steer }` reconciles that echo (`ChatLog::push_event`).
        if matches!(self.turn, TurnState::Running { .. })
            && self.connected.capabilities.serves(Capability::Steering)
            && self.session.is_some()
        {
            return self.send_steer(text);
        }
        if self.client.in_flight().is_some() {
            if self.queued_submit.is_none() {
                // Queued: spec §8 — "a second Enter queues it rather than sending". The
                // queued line ECHOES into the chat once, at queue time (spec §5.6 (v2)'s
                // local echo): it WILL be sent when the slot frees; if the wire dies first,
                // `ServerClosed` marks the echo failed rather than implying delivery.
                self.chat.push_pending_echo(text.clone());
                self.queued_submit = Some(text);
            } else {
                // Spec §3.1 rules ONE queued line and is silent on a third submit. Ruling
                // here: refuse with a notice rather than overwrite — silently losing
                // either line would be dishonest. A REFUSED submit echoes NOTHING: it will
                // never be sent, so an echo would be a lie.
                self.push_notice(
                    "a line is already queued — wait for the in-flight request \
                     (one request at a time, tui-crate.md §3.1)",
                );
            }
            return Vec::new();
        }
        // INSTANT LOCAL ECHO (spec §5.6 (v2): the chat projection is presentation state,
        // so showing the submit before its event arrives mutates a view, not the log).
        // Echoed BEFORE the send so the fallback arm's inline pre-core notice reads after
        // the user's own line, and only when a session exists — `send_say`'s no-session
        // refusal must echo nothing. The wire transcript is deliberately NOT echoed:
        // `/wire` renders what crossed the wire, and nothing has yet.
        if self.session.is_some() {
            self.chat.push_pending_echo(text.clone());
        }
        self.send_say(text)
    }

    /// A protocol request issued by a slash command or a screen action. While a request is
    /// in flight it is REFUSED with a notice — commands never queue, only input submits do
    /// (spec §3.1).
    pub fn issue_request(&mut self, request: Request) -> Vec<Effect> {
        if self.closed {
            self.push_notice(format!(
                "the server connection is closed — {} not sent",
                request.method()
            ));
            return Vec::new();
        }
        if let Some(pending) = self.client.in_flight() {
            let notice = format!(
                "{} refused: {} is still in flight (one request at a time, \
                 tui-crate.md §3.1)",
                request.method(),
                pending.method
            );
            self.push_notice(notice);
            return Vec::new();
        }
        vec![Effect::Send(request)]
    }

    /// Starts the client-side `/export` loop (gateway-crate.md §9.1, §9.3): pages
    /// `log/events` from `Seq(0)` and writes the file itself, now that `log/export` has left
    /// the wire. Refused exactly like any other protocol command while a request is in
    /// flight or the connection is closed — `issue_request`'s own rule (spec §3.1) — and
    /// nothing is stashed unless the first page's request actually goes out.
    pub fn issue_export(&mut self, session: SessionId, path: String) -> Vec<Effect> {
        // Page size for the client-side export loop: gateway-crate.md §12(e)'s worked
        // example pages `log/events` at 500. A local literal, not a `pub const` — see
        // `ExportState::page_limit`'s doc.
        let page_limit: u32 = 500;
        let effects = self.issue_request(Request::GetEvents {
            session: session.clone(),
            from_seq: Seq(0),
            limit: page_limit,
            kinds: None,
        });
        if !effects.is_empty() {
            self.export = Some(ExportState {
                session,
                path,
                from_seq: Seq(0),
                buffer: Vec::new(),
                count: 0,
                page_limit,
                done: false,
            });
        }
        effects
    }

    /// After `on_response` folds one `log/events` page into `self.export`, decide what
    /// happens next: another page, or the finishing write. `None` when no export is in
    /// progress — the overwhelmingly common case for every OTHER reply this app receives.
    fn take_export_effect(&mut self) -> Option<Effect> {
        let export = self.export.as_ref()?;
        if !export.done {
            return Some(Effect::Send(Request::GetEvents {
                session: export.session.clone(),
                from_seq: export.from_seq,
                limit: export.page_limit,
                kinds: None,
            }));
        }
        let export = self.export.take().expect("checked Some above");
        Some(Effect::WriteExportFile {
            path: export.path,
            contents: export.buffer,
            count: export.count,
        })
    }

    /// Clears a zombie export after its page's `Effect::Send` fails to reach the wire
    /// (Fix 3, review 2026-08-23; gateway-crate.md §9.1).
    ///
    /// `issue_export` and `take_export_effect` stash/advance `self.export` the moment
    /// `update` DECIDES to send a page — before the write is attempted, since sending is
    /// IO and `update` stays IO-free (Constraint 10). The write is committed only in
    /// `lib.rs::perform_effects` (`Client::send` fills the slot only on success,
    /// `client.rs`'s own `write_request`), so a failed write means the reply that would
    /// normally advance or finish the loop can never arrive. Left uncleared, `self.export`
    /// would survive as a zombie with the slot empty — and `on_response`'s
    /// `Response::Events` arm keys the export's own buffer off `self.export.is_some()`
    /// alone, trusting the single in-flight slot (tui-crate.md §3.1) to guarantee nothing
    /// else can be mid-flight while it is `Some`. A later, unrelated `/log` or `/seq`
    /// reply would be folded into a file the user never asked for instead of reaching the
    /// chat. `perform_effects` calls this on every `Effect::Send` failure — harmless (a
    /// no-op) on the overwhelming majority where no export is running.
    pub fn abandon_export(&mut self) {
        self.export = None;
    }

    /// Send `text` as a `turn/steer` on the CONTROL path (server-crate.md §6.4.5b).
    ///
    /// DRAIN MODE: `OneAtATime`, because that is what `core`'s `SessionConfig` configures
    /// both in-repo ingredients with, and the server REFUSES a mismatch rather than
    /// reinterpreting it (`-32009 SteerRejected`, naming `requested` and `configured` —
    /// §6.4.5b's "refusal, not reinterpretation"). Sending the configured mode is therefore
    /// the only value that can succeed today; if a build configures `All`, the refusal
    /// renders with BOTH modes named and the human learns the truth rather than a guess.
    ///
    /// Callers guarantee a running turn and a session.
    fn send_steer(&mut self, text: String) -> Vec<Effect> {
        let Some(summary) = &self.session else {
            return Vec::new();
        };
        let session = summary.id.clone();
        // Echo BEFORE the send, the same order as `submit_line`'s idle path.
        self.chat.push_pending_echo(text.clone());
        self.steers_in_flight.push(text.clone());
        vec![Effect::SendControl(Request::Steer {
            session,
            channel: SteerChannel::Steer,
            drain: DrainMode::OneAtATime,
            content: vec![ContentBlock::text(text)],
        })]
    }

    /// Esc while a turn runs (server-crate.md §6.4.5c): `turn/interrupt` on the CONTROL
    /// path. The turn aborts at the NEXT STEP BOUNDARY — a running tool finishes first —
    /// so the notice says "interrupting", not "interrupted"; the confirmation arrives as
    /// `Response::Interrupted`, and the turn's own `TurnEnded { reason: Aborted }` streams
    /// in behind it.
    ///
    /// Called only while [`TurnState::Running`]; an idle Esc is a no-op, because the server
    /// answers an idle interrupt with `-32008 NoActiveTurn` and asking a question whose
    /// answer is already known is not honesty, it is noise (server spec §6.4.4: "the TUI's
    /// Esc handler treats the typed error as its no-op").
    pub fn interrupt_turn(&mut self) -> Vec<Effect> {
        if self.closed {
            self.push_notice("the server connection is closed — turn/interrupt not sent");
            return Vec::new();
        }
        if !self.connected.capabilities.serves(Capability::Steering) {
            // The §4 gate, still honest against an older server: `turn/interrupt` IS the
            // `Steering` capability family (protocol `request.rs`'s `capability()`).
            self.push_notice(
                "this server does not serve steering — a running turn cannot be \
                 interrupted (tui-crate.md §4)",
            );
            return Vec::new();
        }
        let Some(summary) = &self.session else {
            return Vec::new();
        };
        let session = summary.id.clone();
        self.push_notice("interrupting…");
        vec![Effect::SendControl(Request::Interrupt { session })]
    }

    /// `Shift+Tab` (permission-modes.md §12.2 Ruling P14, order finalized by
    /// auto-mode-plan.md Task 10): cycle the active session's permission mode,
    /// `Ask -> Auto -> Plan -> Ask`, via `session/setMode` — the same order the web chip
    /// cycles in (auto-mode.md §8.6).
    ///
    /// The toggle reads [`App::session`]'s own `mode` field — the DECLARED value
    /// [`App::project_event`]'s fold keeps current, which already IS the latest `to` this
    /// client has seen, pending or not. That is deliberate, not an oversight: a second press
    /// while a mid-turn change is still `pending` toggles away from the just-requested
    /// target, which is exactly `session/setMode`'s own cancellation reading (Ruling P9a) —
    /// the server alone decides idempotence against its effective target; this client only
    /// ever sends what it currently shows.
    pub fn cycle_mode(&mut self) -> Vec<Effect> {
        let Some(summary) = &self.session else {
            self.push_notice("no session yet — still connecting");
            return Vec::new();
        };
        let session = summary.id.clone();
        let next = match summary.mode.unwrap_or_default() {
            PermissionMode::Ask => PermissionMode::Auto,
            PermissionMode::Auto => PermissionMode::Plan,
            PermissionMode::Plan => PermissionMode::Ask,
        };
        self.issue_request(Request::SetMode {
            session,
            mode: next,
        })
    }

    /// Remember the decision sent for `approval`, so the `ApprovalRecorded` reply — which
    /// carries only the id (server spec §6.4.7) — can name it. Called by the approval
    /// modal at the moment the key is pressed.
    pub fn record_approval_answer(&mut self, approval: ApprovalId, decision: ApprovalDecision) {
        self.answered_approvals.push((approval, decision));
    }

    /// Build the `say` for `text` on a free slot (spec §5.2's capability branch) and emit
    /// the send effect. Callers guarantee the in-flight slot is empty.
    fn send_say(&mut self, text: String) -> Vec<Effect> {
        let Some(summary) = &mut self.session else {
            self.push_notice("no session yet — still connecting");
            return Vec::new();
        };
        let session = summary.id.clone();
        // The ordinal, derived from the summary's `last_turn` at submit time — the same
        // derivation as `cli::session::next_turn_from`, and never a client-side counter
        // (plan Global Constraint 3). On the served path it is display-only; the server
        // mints the real one.
        let next = TurnId(summary.last_turn.map(|t| t.0 + 1).unwrap_or(0));
        if self
            .connected
            .capabilities
            .serves(Capability::TurnExecution)
        {
            self.turn = TurnState::Running {
                turn: next,
                since_ticks: 0,
            };
            vec![Effect::Send(Request::SubmitTurn {
                session,
                content: vec![ContentBlock::text(text)],
                effort: None,
                checks: None,
                skills: vec![],
            })]
        } else {
            // The fallback arm, kept from cli spec §3.2/§3.3 (spec §5.2): against an older
            // server without TurnExecution, fabricate the same five-event batch and say so
            // inline. No Running state: nothing is executing — the append returns when the
            // log has it.
            self.push_notice("(pre-core: fabricating turn structure — cli-crate.md §3.2)");
            let events = say_drafts(next, Timestamp(self.clock.now_ms()), &text);
            self.fallback_say = Some(next);
            vec![Effect::Send(Request::Append { session, events })]
        }
    }

    /// `/skill <name> [args]` (skills.md §10.1, §7.1/§7.2, plan Task 14): submits a turn
    /// carrying exactly one `SkillInvocation` and NO human content — the minimal legal
    /// `turn/submit` (protocol `request.rs` test 3). Deliberately its OWN method, not a
    /// `send_say` branch: there is no human text to locally echo (the composer line was a
    /// `/`-command, not a message — the server's confirming `UserMessage { origin: Skill }`
    /// is what renders, via `ChatLog::push_event`) and no pre-core fallback exists for
    /// skills (`Append`'s fabricated batch predates this feature entirely), so an unserved
    /// `TurnExecution` is an honest refusal here rather than a fabricated one.
    pub fn submit_skill(&mut self, name: String, arguments: Option<String>) -> Vec<Effect> {
        if self.closed {
            self.push_notice("the server connection is closed — turn/submit not sent");
            return Vec::new();
        }
        if self.client.in_flight().is_some() {
            self.push_notice(
                "turn/submit refused: a request is still in flight (one request at a time, \
                 tui-crate.md §3.1)",
            );
            return Vec::new();
        }
        let Some(summary) = &self.session else {
            self.push_notice("no session yet — still connecting");
            return Vec::new();
        };
        if !self
            .connected
            .capabilities
            .serves(Capability::TurnExecution)
        {
            self.push_notice(
                "this server does not serve turn execution — /skill cannot run \
                 (tui-crate.md §4)",
            );
            return Vec::new();
        }
        let session = summary.id.clone();
        let next = TurnId(summary.last_turn.map(|t| t.0 + 1).unwrap_or(0));
        self.turn = TurnState::Running {
            turn: next,
            since_ticks: 0,
        };
        vec![Effect::Send(Request::SubmitTurn {
            session,
            content: vec![],
            effort: None,
            checks: None,
            skills: vec![SkillInvocation { name, arguments }],
        })]
    }

    /// Route one decoded frame through the client's pure classifier (spec §3.1) and apply
    /// its consequence to app state.
    fn on_frame(&mut self, message: ServerMessage) -> Vec<Effect> {
        match self.client.route(message) {
            Routed::Notification(note) => {
                self.on_notification(note);
                Vec::new()
            }
            Routed::Reply { pending, outcome } => self.on_reply(pending, outcome),
            Routed::Stray { response } => {
                // Spec §3.1: a banner that names the stray id is the honest rendering of a
                // server bug or a crossed wire — never a panic, never dropped.
                self.push_banner(format!(
                    "stray response id {:?} matches no outstanding request",
                    response.id
                ));
                Vec::new()
            }
        }
    }

    /// One server notification. `update` handles a notification identically on either side
    /// of a response (spec §3.1) — this is called from exactly one place for both shapes.
    fn on_notification(&mut self, note: Notification) {
        match note {
            // `session` is deliberately unchecked: this client holds one connection and at
            // most one server-side subscription, and the only session it could have stopped
            // watching is one it closed — which can never append again (StoreError::
            // SessionClosed). Revisit if the server ever multiplexes subscriptions.
            Notification::Event { session: _, event } => {
                // The one funnel every wire event passes through: the raw log gets its
                // block (arrival order IS seq order by the server's no-gap/no-duplicate
                // subscription contract, server spec §6.2), the status bar its token
                // sample, and the chat its projection (spec §5 (v2)).
                self.project_event(&event);
                self.transcript.push(Block::event(event));
            }
            Notification::ApprovalRequest {
                approval,
                session,
                request,
            } => {
                // THE APPROVAL MODAL (tui-crate.md §10's retirement, 2026-08-22): the
                // server's gate is BLOCKED on our answer right now (server spec §6.4.5a),
                // so the prompt opens over the transcript and owns the keyboard. A second
                // request while one is open QUEUES — the server serializes approvals today
                // (§6.4.5a), but overwriting a prompt the server is still blocked on would
                // strand it, so this client does not rely on that.
                //
                // THE §4 GATE ON THE INBOUND PATH (found in review, 2026-08-22): a control
                // is rendered only when its capability is SERVED, and that rule binds the
                // arrival of a prompt exactly as it binds the sending of a steer or an
                // interrupt. A server that never advertised `Approvals` has no business
                // driving a modal over this transcript and harvesting a keystroke for it —
                // that would be a buggy, skewed, or hostile peer steering the UI. Refuse
                // loudly and never open the prompt; the server's own fail-safe (deny on
                // timeout, §6.4.5a) still resolves whatever it thinks it is waiting for.
                if !self.connected.capabilities.serves(Capability::Approvals) {
                    self.push_banner(format!(
                        "server sent approval/request for {} without advertising the                          Approvals capability — refusing to prompt (tui-crate.md §4)",
                        approval.0
                    ));
                    return;
                }
                self.ui.approvals.push(PendingApproval {
                    approval,
                    session,
                    prompt: request,
                });
            }
            // `session` is unchecked for the same reason `Event`'s is (this note, above).
            Notification::ApprovalResolved {
                approval,
                session: _,
            } => {
                // THE SAME GATE, MIRRORED EXACTLY (protocol-amendments-gui.md §5.3, Global
                // Constraint 6): a server that never advertised `Approvals` has no business
                // dismissing a prompt this client is showing, any more than it had business
                // opening one. Refuse loudly; change no dialog state.
                if !self.connected.capabilities.serves(Capability::Approvals) {
                    self.push_banner(format!(
                        "server sent approval/resolved for {} without advertising the Approvals capability — refusing to dismiss (tui-crate.md §4)",
                        approval.0
                    ));
                    return;
                }
                // The same removal-by-id `Response::ApprovalRecorded` already performs
                // below — one dismissal path, not two. `retain` makes an unknown id a
                // SILENT no-op for free: a `resolved` may legitimately name an approval this
                // connection was sent before it unsubscribed (spec §1.5's
                // rejected-alternative 3), so an unmatched id is not an error condition.
                self.ui.approvals.retain(|p| p.approval != approval);
            }
            // THE QUESTION MODAL (the ask_user spec, 2026-10-06; docs/design/ask-user.md §7's TUI
            // twin, `screens/question.rs`): the model's turn is parked on the human's answer, so
            // the set opens over the transcript and owns the keyboard — below an approval, above
            // the overlays.
            //
            // THE §4 GATE, ON THE INBOUND PATH AS ON THE OUTBOUND (the approval arms above were
            // once found missing it, in review, 2026-08-22): `question/respond` is the
            // `Approvals` capability's, so a server that never advertised it has no business
            // driving a modal over this transcript. Refuse loudly and never open it.
            Notification::QuestionRequest {
                question,
                session,
                questions,
            } => {
                if !self.connected.capabilities.serves(Capability::Approvals) {
                    self.push_banner(format!(
                        "server sent question/request for {} without advertising the Approvals capability — refusing to prompt (tui-crate.md §4)",
                        question.0
                    ));
                    return;
                }
                // A question names the session whose turn it parks; only the session this
                // screen shows is this screen's to ask about. (This connection holds one
                // subscription, so another session's question is a notification in flight across
                // a switch — the server sends it again to whoever subscribes while it is open.)
                if self
                    .session
                    .as_ref()
                    .is_none_or(|summary| summary.id != session)
                {
                    return;
                }
                // The tool guarantees one to four prompts; a set with none has nothing to ask,
                // and a modal over nothing would only take the keyboard.
                if questions.is_empty() {
                    self.push_banner(format!(
                        "server sent question/request for {} with no questions — ignoring it",
                        question.0
                    ));
                    return;
                }
                screens::question::open(&mut self.ui.questions, question, session, questions);
            }
            // `session` is unchecked for the same reason `ApprovalResolved`'s is: the id alone
            // names the entry, and a `resolved` may name one this screen never queued.
            // The TUI continues to use the durable snapshot.
            Notification::TurnProgress { .. } => {}
            Notification::QuestionResolved {
                question,
                session: _,
            } => {
                // THE SAME GATE, MIRRORED: an unadvertising server cannot dismiss a modal either.
                if !self.connected.capabilities.serves(Capability::Approvals) {
                    self.push_banner(format!(
                        "server sent question/resolved for {} without advertising the Approvals capability — refusing to dismiss (tui-crate.md §4)",
                        question.0
                    ));
                    return;
                }
                // Over for everyone — answered here or elsewhere, dismissed, timed out, or
                // cancelled by an interrupt. Removal by id: an unknown id is a silent no-op, and
                // the next queued question, if any, is on screen.
                self.ui
                    .questions
                    .retain(|pending| pending.question != question);
            }
        }
    }

    /// Fold one wire event into the presentation models (spec §5 (v2)): accumulate
    /// `Metric { Tokens }` into the status bar's totals AND the heat gauge's latest sample,
    /// re-anchor [`TurnState`] off this session's own `TurnStarted`/`TurnEnded` (Task 12, below),
    /// then project into the chat.
    fn project_event(&mut self, event: &Event) {
        // THE TASK 12 FIX (tui-crate.md §15): `TurnState` follows this session's own
        // `TurnStarted`/`TurnEnded` journal events, never `Response::TurnSubmitted` (which now
        // answers at acceptance — see that arm's own comment). Guarded on `event.session`
        // matching the ACTIVE session, the same "one connection, one subscription" scope
        // `Notification::Event`'s own doc already argues `session` is safe to read loosely —
        // here it is read explicitly, because unlike that doc's case this app tracks running
        // state per event, not just per reply.
        let is_active_session = self
            .session
            .as_ref()
            .is_some_and(|summary| summary.id == event.session);
        if is_active_session
            && let EventBody::Journal(JournalEvent::TurnStarted { turn, .. }) = &event.body
        {
            // Opens the running state — for THIS client's own submit (correcting the display
            // guess to the authoritative ordinal and resetting the elapsed-tick clock) exactly
            // as for a server-driven continuation this client never submitted at all (a settled
            // background child's injected follow-up, concurrent-turns.md §6.2 — the scenario
            // `Response::TurnSubmitted` never fires for, so only this arm opens it there).
            self.turn = TurnState::Running {
                turn: *turn,
                since_ticks: 0,
            };
            if let Some(summary) = &mut self.session {
                // Mirrors `Response::TurnSubmitted`'s own mirror (that arm's comment) —
                // idempotent for a local submit, and the ONLY mirror site for a server-driven
                // continuation, which never gets a `TurnSubmitted` reply to mirror from.
                summary.last_turn = Some(*turn);
            }
        }
        if is_active_session
            && let EventBody::Journal(JournalEvent::TurnEnded { turn, .. }) = &event.body
        {
            if let TurnState::Running { turn: current, .. } = self.turn
                && current != *turn
            {
                // A session runs at most one turn at a time (`turn/submit` against a busy
                // session is refused `TurnInFlight`, concurrent-turns.md §4.3), so a genuine
                // mismatch here is a defect worth surfacing rather than silently trusting —
                // the same honesty `Response::TurnSubmitted`'s own skew check applies.
                self.push_banner(format!(
                    "turn ordinal skew at TurnEnded: displayed {} but the server ended {}",
                    current.0, turn.0
                ));
            }
            self.turn = TurnState::Idle;
        }
        if let EventBody::Journal(JournalEvent::Metric {
            sample:
                MetricSample::Tokens {
                    model: _,
                    input,
                    output,
                    cache_read,
                    cache_write,
                },
        }) = &event.body
        {
            let totals = self.tokens.get_or_insert_with(TokenTotals::default);
            // Cache reads/writes fold into "in" — see `TokenTotals`'s doc.
            totals.input += input + cache_read + cache_write;
            totals.output += output;
            // The gauge's own reading (`App::latest_body_tokens`'s doc): THIS sample's body
            // size, replacing the last one rather than accumulating — the live context body
            // is a size, not a spend.
            self.latest_body_tokens = Some(input + cache_read + cache_write);
        }
        // The mode chip's fold (permission-modes.md §12.1, ported from the web client's own
        // ruling): advance on EVERY `PermissionModeChanged`, pending or not — this is the
        // DECLARED value, so another client's change (or this client's own, echoed back on
        // the stream it is subscribed to) shows here exactly the way a third client would
        // see it. `core`'s own §5.3 fold (`to` only when `!pending`) answers a different
        // question — what the MODEL is told — and is not this client's to recompute.
        if let EventBody::Journal(JournalEvent::PermissionModeChanged { to, pending, .. }) =
            &event.body
        {
            if let Some(summary) = &mut self.session {
                summary.mode = Some(*to);
            }
            self.mode_pending = *pending;
        }
        // The trace stats fold (observability-plan.md Task 8): a second, independent reader
        // of the same event, beside the `Metric { Tokens }` accumulation above.
        self.trace_stats.push_event(event);
        self.chat.push_event(event);
    }

    /// The in-flight request's answer. The slot is free again afterwards, so the
    /// session-flow intent — and failing that, the queued submit — is dispatched here
    /// (spec §3.1; plan Task 6).
    fn on_reply(&mut self, pending: Pending, outcome: Result<Response, RpcError>) -> Vec<Effect> {
        // CONTROL replies leave the main slot alone (spec §3.1 narrowed, 2026-08-22 —
        // `Client::send_control`), so they must not run the slot-freed bookkeeping below:
        // the intent chain and the queued submit are the SLOT's business, and firing them
        // while `turn/submit` still occupies it would emit a send that `Client::send`
        // refuses. Handled and returned here instead.
        if is_control_method(pending.method) {
            match outcome {
                Ok(response) => self.on_response(response),
                Err(error) => {
                    if pending.method == "turn/steer" && !self.steers_in_flight.is_empty() {
                        // The steer was refused (`-32009 SteerRejected` or `-32008
                        // NoActiveTurn`): its local echo will never confirm, so it is
                        // marked failed rather than left implying delivery (spec §5.6 (v2)).
                        // Matched by TEXT — the oldest pending echo belongs to the running
                        // turn's submit, not to this steer.
                        let text = self.steers_in_flight.remove(0);
                        self.chat.fail_pending_echo_matching(&text);
                    }
                    if pending.method == "question/respond" {
                        self.on_question_refused(error);
                    } else {
                        self.push_error(error);
                    }
                }
            }
            return Vec::new();
        }
        let succeeded = outcome.is_ok();
        match outcome {
            Ok(response) => self.on_response(response),
            Err(error) => {
                if pending.method == "turn/submit" {
                    // `TurnInFlight` (concurrent-turns-plan.md Task 12) is the ONE turn/submit
                    // refusal that is not "the turn is not running": it fires precisely because
                    // a turn genuinely IS running for this session (this client's own optimistic
                    // guess raced a server-driven continuation, or another client's submit) —
                    // forcing `Idle` here would hide a real running turn from the composer, the
                    // ledger and `submit_line`'s Steering-vs-queue branch (tui-crate.md §15's R7
                    // instinct: a domain refusal renders, it does not tear down known state).
                    // `self.turn` is left exactly as it was (Running, on its pre-send display
                    // guess) — the next `TurnStarted`/`TurnEnded` for this session
                    // (`project_event`) is what actually corrects it, same as it would have for
                    // a successful accept.
                    let turn_genuinely_running =
                        matches!(&error.data, Some(ErrorData::TurnInFlight { .. }));
                    if !turn_genuinely_running {
                        // Every OTHER turn/submit refusal really does mean nothing is running —
                        // the server answered, the turn never opened.
                        self.turn = TurnState::Idle;
                    }
                    // Its local echo will never confirm — no burst came, so the oldest
                    // pending echo is this submit's; mark it failed rather than leaving a
                    // pending marker implying delivery (spec §5.6 (v2)). True whether or not a
                    // turn is running: THIS submit did not land either way.
                    self.chat.fail_oldest_pending_echo();
                }
                // A failed fallback say never happened server-side: discard the ordinal
                // without mirroring it (the REPL's `rewind_turn` rollback, cli repl.rs),
                // and fail its echo for the same reason as the turn/submit arm.
                if pending.method == "log/append" && self.fallback_say.take().is_some() {
                    self.chat.fail_oldest_pending_echo();
                }
                if pending.method == "log/events" && self.export.is_some() {
                    // The export loop's page failed mid-flight: nothing more to page, and
                    // the buffered bytes (if any) are discarded rather than written as a
                    // truncated, silently-partial file (gateway-crate.md §9.1). The RPC
                    // error itself still renders below, exactly like any other failed read.
                    self.export = None;
                }
                if pending.method == "turn/submit" && is_no_provider(&error) {
                    // THE HONEST NO-PROVIDER NOTICE (spec §5 (v2)): the friendly line in
                    // the chat view; the raw typed error stays in the /wire view. One
                    // wording note against the spec's draft: the server rejects BEFORE any
                    // append (`dispatch_submit_turn` fails the ingredients build first),
                    // so the message was NOT logged — saying so would be a lie, and this
                    // crate does not lie (spec §4's honesty rule).
                    self.transcript.push(Block {
                        seq: None,
                        body: BlockBody::Error(error),
                    });
                    self.chat.push(ChatItem::Notice(
                        "the turn could not run: no provider found — start Ollama, set \
                         ANTHROPIC_API_KEY / OPENAI_API_KEY, or write hephaestus.toml; \
                         the message was not logged; the session remains valid \
                         (tui-crate.md §5 (v2))"
                            .to_string(),
                    ));
                } else {
                    self.push_error(error);
                }
            }
        }
        // The export loop's own follow-up (gateway-crate.md §9.1) outranks the session-flow
        // intent below: it is this SAME reply's continuation, not a chained request that
        // waits for a later one, and `self.export` is `None` for every other reply (the
        // overwhelmingly common case), so this is a no-op then.
        //
        // An INTERMEDIATE page is `Effect::Send` — it owns the slot for the next round
        // trip, exactly like the intent chain's own `Send` below, so it must return ALONE
        // (at most one `Effect::Send` per returned `Vec`, spec §3.1). The TERMINAL page is
        // `Effect::WriteExportFile`, not a `Send`: the loop is over and the slot is
        // genuinely free, so a line queued mid-export (spec §3.1's "queued and dispatched
        // when the slot frees") must fall through to the SAME queued-submit drain every
        // other reply gets, instead of being stranded behind a page that will never reply
        // again. Fix 1 (review, 2026-08-23): the old unconditional `return` here skipped
        // that drain even on the terminal page.
        let export_effect = self.take_export_effect();
        if let Some(Effect::Send(request)) = export_effect {
            return vec![Effect::Send(request)];
        }
        // Reachable only when `export_effect` was `None` (the overwhelmingly common case)
        // or `Some(Effect::WriteExportFile { .. })` (the export just finished) — the `if
        // let` above never moves `export_effect` on this path, so it is still here to fold
        // into the `Vec` this function returns.
        let mut effects: Vec<Effect> = export_effect.into_iter().collect();
        // Session-flow follow-up next (plan Task 6): "resume, then — only after the
        // resume response — subscribe" (spec §8), same shape for every chained flow. The
        // intent fires only on a successful reply; an errored first step leaves its second
        // step unsent. A queued submit waits its own turn — the intent's reply frees the
        // slot again and re-enters this function. (An export in progress never leaves
        // `pending_intent` set — `issue_export` requires an empty slot, exactly like every
        // other command — so this `Send` and the export effect above are never both
        // present: the `Vec` still carries at most one `Effect::Send`.)
        if succeeded {
            if let Some(request) = self.take_intent_request() {
                effects.push(Effect::Send(request));
                return effects;
            }
        } else {
            self.pending_intent = None;
            self.continue_choice = None;
            self.model_switch = None;
        }
        // The slot is free: dispatch the queued line (spec §3.1 — "queued and dispatched
        // when the slot frees"), whether the reply was a result or an error. The line
        // already echoed at queue time (spec §5.6 (v2)) — `send_say` is called directly,
        // never through `submit_line`, so it does NOT echo twice; a dispatch that refuses
        // (the session vanished meanwhile) fails the queued echo instead.
        match self.queued_submit.take() {
            Some(text) if !self.closed => {
                let dispatched = self.send_say(text);
                if dispatched.is_empty() {
                    self.chat.fail_oldest_pending_echo();
                }
                effects.extend(dispatched);
            }
            _ => {}
        }
        effects
    }

    /// A `question/respond` the server answered with an error (the ask_user spec, 2026-10-06).
    ///
    /// `ErrorData::Question` says the set is gone — unknown, already resolved (another client
    /// answered first, the wait ran out, an interrupt cancelled it): the modal closes and the next
    /// queued question, if any, takes the screen, and the error is shown in the chat like any other
    /// refused control request. Every other error — the `-32602` for answers the server will not
    /// take, with a message starting `question/respond: ` — leaves the question PENDING on the
    /// server, so the modal stays and shows the server's own words, free to be answered again. If
    /// nothing was waiting on an answer any more (it was resolved meanwhile), the chat says it.
    fn on_question_refused(&mut self, error: RpcError) {
        if let Some(ErrorData::Question { question }) = &error.data {
            let question = *question;
            self.ui
                .questions
                .retain(|pending| pending.question != question);
            self.push_error(error);
        } else if !screens::question::refuse(&mut self.ui.questions, error.message.clone()) {
            self.push_error(error);
        }
    }

    /// Consume the pending intent into the concrete request it stands for, possibly
    /// installing the chain's NEXT intent (spec §5 (v2)'s unsubscribe → resume → subscribe
    /// and list → resume/create → subscribe walks). `SubscribeCurrent` needs a current
    /// session — installed by the very reply that triggered the intent; if that session is
    /// gone, the intent quietly dissolves.
    fn take_intent_request(&mut self) -> Option<Request> {
        match self.pending_intent.take()? {
            PendingIntent::SubscribeCurrent => {
                let summary = self.session.as_ref()?;
                Some(Request::Subscribe {
                    session: summary.id.clone(),
                    // From the beginning of the log: scrollback for a resumed session and
                    // live events for a running one are the same rendering path (spec §5.1).
                    from_seq: Seq(0),
                })
            }
            PendingIntent::RefreshSessions => Some(Request::ListSessions {
                limit: LIST_LIMIT,
                cwd: None,
                hidden: HiddenFilter::Exclude,
            }),
            PendingIntent::ContinueFromList => match self.continue_choice.take() {
                // The stash was computed by the `Sessions` arm; either way the chain ends
                // in a subscribed session (spec §5 (v2)).
                Some(id) => {
                    self.pending_intent = Some(PendingIntent::SubscribeCurrent);
                    Some(Request::ResumeSession { session: id })
                }
                None => {
                    self.pending_intent = Some(PendingIntent::SubscribeCurrent);
                    Some(Request::CreateSession {
                        cwd: self.cwd.clone(),
                        model: self.default_model(),
                        parent: None,
                        forked_from: None,
                    })
                }
            },
            PendingIntent::ResumeTarget(id) => {
                self.pending_intent = Some(PendingIntent::SubscribeCurrent);
                Some(Request::ResumeSession { session: id })
            }
            PendingIntent::NewSession { model } => {
                self.pending_intent = Some(PendingIntent::SubscribeCurrent);
                Some(Request::CreateSession {
                    cwd: self.cwd.clone(),
                    model,
                    parent: None,
                    forked_from: None,
                })
            }
        }
    }

    /// One successful response. Variants a later flow consumes are matched by name and left
    /// alone — a new `Response` variant is a compile error here, not a silent gap.
    fn on_response(&mut self, response: Response) {
        match response {
            Response::TurnSubmitted { session, turn } => {
                // Destructured, both fields (spec §5.2, reshaped by concurrent-turns-plan.md
                // Task 6 — concurrent-turns.md §2.2, §8.1): `turn` names the ordinal the server
                // just OPENED, `session` guards the summary mirror below. `reason` is GONE —
                // the response now answers at turn-thread ACCEPTANCE, before the turn has even
                // run, so there is no outcome to report here even in principle; a client that
                // wants the detail reads it back off the stream/log instead
                // (`Response::TurnSubmitted`'s own docstring).
                //
                // **Task 12 fix (tui-crate.md §15, app.rs:1476's own former line): this arm no
                // longer touches `self.turn` at all.** Under the old completion-time contract
                // this response WAS the turn's end and flipping to `Idle` here was correct;
                // under acceptance-time answers it fires the instant the turn OPENS, and
                // flipping to `Idle` here — for a turn that has not even started running —
                // left the composer, `/sessions` ledger and mid-turn Enter routing (`App::
                // submit_line`'s Steering-vs-queue branch) all believing the session was free
                // while the server was still genuinely inside it. Only `TurnEnded` for this
                // session (`App::project_event`, below) closes the running state now.
                if let TurnState::Running { turn: expected, .. } = self.turn
                    && expected != turn
                {
                    // The display ordinal was derived from a stale summary; the server's is
                    // authoritative (Constraint 3). Say so rather than hide it — `TurnStarted`
                    // (which streams moments after this same response, `project_event` below)
                    // corrects `self.turn`'s ordinal itself, so this is a notice, not a repair.
                    self.push_banner(format!(
                        "turn ordinal skew: displayed {} but the server ran {}",
                        expected.0, turn.0
                    ));
                }
                if let Some(summary) = &mut self.session
                    && summary.id == session
                {
                    // Mirror the server-confirmed ordinal so the next derivation is fresh —
                    // still no next_turn counter (Constraint 3). `last_turn`'s own doc: "highest
                    // turn OPENED" — acceptance is exactly that moment, so this does not wait
                    // for `TurnStarted` (which mirrors it too, for the server-driven-
                    // continuation case this response never fires for).
                    summary.last_turn = Some(turn);
                }
                // The "ended by anything other than completion" notice this arm used to build
                // from `reason` when not subscribed is deliberately NOT reconstructed here
                // (hooks.md §7.3-style: no rendering where the spec gives nothing to render
                // from) — when subscribed, the burst's own `TurnEnded` journal event already
                // projects it (spec §5 (v2)); when not subscribed, this response no longer
                // carries the detail, and fabricating one would be exactly the "reads it back
                // off the stream/log" clause reduced to a lie.
            }
            Response::SessionCreated { summary } => {
                self.set_session(summary);
                if let Some(name) = self.model_switch.take() {
                    // The `/model` switch notice, pushed into the NEW session's chat —
                    // after `set_session` reset it (tui-crate.md §5.8). The old
                    // transcript's copy would be lost with the switch anyway.
                    self.push_notice(format!(
                        "model {name} — new session (a session's model is fixed at its \
                         start; tui-crate.md §5.8)"
                    ));
                }
            }
            Response::SessionResumed { summary, repaired } => {
                self.set_session(summary);
                if !repaired.is_empty() {
                    // A crash-recovered session announces its repair (spec §5.1).
                    self.transcript.push(Block {
                        seq: None,
                        body: BlockBody::Repairs(repaired.clone()),
                    });
                    self.chat.push(ChatItem::Repairs(repaired));
                }
            }
            Response::SessionClosed { session } => {
                if self.session.as_ref().is_some_and(|s| s.id == session) {
                    // The current session was closed out from under the chat (the overlay's
                    // close on the selected-and-current row). There is no picker to fall
                    // back to (spec §5 (v2)): stay on the screen, say so, and leave /new
                    // and /sessions as the ways forward.
                    self.session = None;
                    self.turn = TurnState::Idle;
                    self.queued_submit = None;
                    self.ui.subscribed = false;
                    // A queued line just dropped with its session; a closed session can
                    // never append, so no echo here can confirm (spec §5.6 (v2)).
                    self.chat.fail_all_pending_echoes();
                    self.push_notice(
                        "session closed — /new starts another, /sessions lists the rest",
                    );
                }
            }
            Response::Appended { seqs, .. } => {
                if let Some(turn) = self.fallback_say.take() {
                    // The server accepted the five-draft say batch, whose last draft was
                    // `TurnEnded { turn }`: the summary mirrors the confirmed state
                    // (Constraint 3 — a derivation from server-accepted data, not a
                    // counter). The notice mirrors the REPL's `appended N events` line.
                    if let Some(summary) = &mut self.session {
                        summary.last_turn = Some(turn);
                    }
                    let range = match (seqs.first(), seqs.last()) {
                        (Some(first), Some(last)) => format!(" — seq {}..{}", first.0, last.0),
                        _ => String::new(),
                    };
                    self.push_notice(format!("appended {} events{range}", seqs.len()));
                }
            }
            Response::Context { context } => {
                // `/context` renders the projection as a block in both views (spec §5.3).
                self.transcript.push(Block {
                    seq: None,
                    body: BlockBody::Context(context.clone()),
                });
                self.chat.push(ChatItem::Context(context));
            }
            Response::Events { events, .. } => {
                match &mut self.export {
                    // `/export`'s own page (gateway-crate.md §9.1): fold into the buffer,
                    // never into the transcript/chat — an export must not flood the chat
                    // with every raw event of the whole session. Safe to key on
                    // `self.export.is_some()` alone (no need to also check `pending.method`
                    // here — `on_response` does not even have it): the single in-flight slot
                    // (tui-crate.md §3.1) guarantees nothing else can be mid-flight while an
                    // export is, so the ONLY `Response::Events` that can land while
                    // `self.export` is `Some` is that export's own page.
                    Some(export) => {
                        let page_len = events.len() as u32;
                        for event in &events {
                            // `serde_json::to_writer` into an in-memory `Vec<u8>` is not IO
                            // (Constraint 10) — the same per-event bytes `events::write_jsonl`
                            // writes server-side (crates/events/src/storage.rs:107-114).
                            let _ = serde_json::to_writer(&mut export.buffer, event);
                            export.buffer.push(b'\n');
                            export.count += 1;
                        }
                        if let Some(last) = events.last() {
                            export.from_seq = Seq(last.seq.0 + 1);
                        }
                        if page_len < export.page_limit {
                            export.done = true;
                        }
                    }
                    // `/log` and `/seq` results are inspector output: raw event lines in
                    // both views (spec §5 (v2) — `ChatItem::RawEvent` keeps the provenance
                    // walk usable without toggling `/wire`).
                    None => {
                        for event in events {
                            self.chat.push(ChatItem::RawEvent(event.clone()));
                            self.transcript.push(Block::event(event));
                        }
                    }
                }
            }
            Response::Sessions { sessions } => {
                if matches!(self.pending_intent, Some(PendingIntent::ContinueFromList)) {
                    // The `--continue` entry pick (spec §5 (v2)): the newest open session
                    // whose cwd matches the process cwd; `None` falls back to create when
                    // the intent fires.
                    self.continue_choice = sessions
                        .iter()
                        .filter(|s| !s.closed && s.cwd == self.cwd)
                        .max_by_key(|s| s.updated_at.0)
                        .map(|s| s.id.clone());
                } else {
                    // The `/sessions` overlay's rows (spec §5 (v2)); the overlay module
                    // owns the sort and the selection.
                    screens::overlay::on_sessions(self, sessions);
                }
            }
            Response::Subscribed { .. } => {
                // Subscription bookkeeping: Esc-while-running and the switch flows consult
                // it (spec §5 (v2)).
                self.ui.subscribed = true;
            }
            Response::Unsubscribed { .. } => {
                self.ui.subscribed = false;
            }
            // `Initialized` cannot arrive here at all — the handshake runs before the loop
            // exists (spec §3.2) and nothing re-sends `initialize` — so there is nothing to
            // do that a stray-id banner would not already have done.
            Response::Initialized { .. } => {}
            // `Models` cannot arrive here either, for the identical reason (spec §4.1's
            // Ruling D1, Task 10): `Client::fetch_models` sends the ONLY `models/list` this
            // client ever issues, in the same pre-thread, pre-App-loop window as `initialize`
            // — `App::models` is already populated by `App::new`'s constructor argument by
            // the time this match is ever reachable.
            Response::Models { .. }
            | Response::ModelWarmth { .. }
            | Response::Goal { .. }
            | Response::TeamActivity { .. }
            | Response::TeamMode { .. }
            | Response::SessionMatches { .. }
            | Response::TestComparison { .. } => {}
            // The §6.4 control-frame answers (server-crate.md §6.4.7), all three thin by
            // ruling — the durable evidence travels on the event stream, not in a second
            // copy here. Each arrives through the CONTROL path of §3.1-narrowed, typically
            // while `turn/submit` still occupies the slot.
            Response::Steered {
                session: _,
                item: _,
                channel: _,
            } => {
                if !self.steers_in_flight.is_empty() {
                    // Accepted: the echo now waits for the drained `UserMessage` to
                    // reconcile it, so this client stops tracking the text.
                    self.steers_in_flight.remove(0);
                }
                // Nothing to say: the steer's local echo is already on screen and the
                // server's drained `UserMessage { origin: Steer }` reconciles it
                // (`ChatLog::confirm_or_push_user`). Announcing the `SteerItemId` here
                // would be bookkeeping noise in a chat view — it stays reachable whole
                // through `/wire`.
            }
            Response::Interrupted { session: _ } => {
                // The turn does not end here: it aborts at the NEXT STEP BOUNDARY (server
                // spec §6.4.5c), and its `TurnEnded { reason: Aborted }` streams in and
                // renders through `ChatItem::TurnNote`. Saying "interrupted" now would
                // claim an effect that has not happened yet.
                self.push_notice(
                    "interrupt accepted — the turn stops at the next step boundary \
                     (a running tool finishes first; server-crate.md §6.4.5c)",
                );
            }
            // The ask_user spec (2026-10-06): the answer — or the dismissal — was heard. The modal
            // stays up until now (a refusal has to find it still there), so this is what closes
            // it; the `question/resolved` that follows (or came first) removes by id the same
            // way, and whichever lands second finds nothing to do. No notice: what the human
            // said is the tool's result in the chat.
            Response::QuestionRecorded { question } => {
                self.ui
                    .questions
                    .retain(|pending| pending.question != question);
            }
            Response::ApprovalRecorded { approval } => {
                // Name the decision we sent (the reply carries only the id). Closing here
                // is defensive — the modal already closed when the key was pressed — and
                // covers a recorded approval that is somehow still on screen.
                self.ui.approvals.retain(|p| p.approval != approval);
                let decision = self
                    .answered_approvals
                    .iter()
                    .position(|(id, _)| *id == approval)
                    .map(|index| self.answered_approvals.remove(index).1);
                match decision {
                    Some(decision) => self.push_notice(format!(
                        "approval {}: {}",
                        approval.0,
                        decision_label(decision)
                    )),
                    // An id we never answered: honest, not a panic.
                    None => self.push_notice(format!(
                        "approval {} recorded — this client sent no decision for it",
                        approval.0
                    )),
                }
            }
            // Task 15 lands `blob/put`/`blob/get` on the wire, but no TUI affordance issues
            // either request yet (spec §3.5: the picker/composer gain paste-an-image support
            // "when it wants it; nothing here obliges it to" — the same stance already taken
            // for `session/delete`). Matched by name, like `Models` above, so a real caller
            // arriving later is a compile error here, not a silent gap — not a `_` arm.
            Response::BlobStored { .. } => {}
            Response::Blob { .. } => {}
            // Batch E8 (gui.md §8 item 8's UI half) lands the overlay's `d` = hide affordance
            // (`overlay::handle_key`, tui-crate.md §12 Q5 — ruled+landed gui.md §7.4). This
            // reply still needs no reconciliation here, active session or not: unlike
            // `Response::SessionClosed` above, `session/delete` is a pure listing property —
            // it appends `SessionHidden` and nothing else (protocol's own doc on
            // `Request::DeleteSession`: "does not touch state's current session or
            // subscription — hiding does not unsubscribe and does not close"). The refreshed
            // `session/list` the overlay's `RefreshSessions` intent re-issues (excluding
            // hidden sessions by default) is the only user-visible consequence. Matched by
            // name, not `_`, so a future field addition here is a compile error, not a
            // silent gap.
            Response::SessionDeleted { .. } => {}
            // diffs-plan.md Task 8 lands `turn/diff` on the wire; no TUI diff view issues the
            // request (diffs.md §7 predicts zero `crates/tui/` lines from the panel itself —
            // "No TUI diff view" is a plan ruling, not an oversight). Matched by name, like
            // `Models`/`BlobStored`/`Blob` above, so a real caller arriving later is a compile
            // error here, not a silent gap — not a `_` arm.
            Response::TurnDiff { .. } => {}
            // `/compact`'s own reply (compaction.md §9.1 item 2, compaction-plan.md Task 13):
            // Constraint 22's predicted forced arm — `Response::Compacted` is the ONE new
            // variant compaction-plan.md Task 9 added, so this match could not stay exhaustive
            // without it. Every `CompactionOutcome` variant renders its own sentence via
            // `render::compaction_outcome_sentence`, mirrored VERBATIM from
            // `web/src/runtime/reducer.ts`'s `compactionOutcomeSentence` so the two clients say
            // the same thing (Task 13's own requirement). `session` is not consulted: unlike
            // `Response::SessionClosed`, this client sends `turn/compact` for the CURRENT
            // session only (`screens::session::dispatch_command`'s `Command::Compact` arm), and
            // Global Constraint 7 guarantees no other session's reply can land mid-flight.
            // `Compacted`'s own `Shadow`(s) already land their own `compacted` chat row via
            // `ChatLog::push_event`'s `Shadow` arm (`chat.rs`) — this notice is the command's
            // OWN confirmation, not a duplicate (the identical shape
            // `reducer.ts`'s `awaiting_compact` case documents on its own copy of this call).
            Response::Compacted {
                session: _,
                outcome,
            } => {
                self.push_notice(compaction_outcome_sentence(&outcome));
            }
            // `skill/list`'s answer (skills-plan.md Task 11/12, docs/design/skills.md §7.2):
            // no code path sends `Request::ListSkills` yet — the `/skills` overlay opens on
            // whatever `App::known_skills` already holds, with no wire request, per
            // `screens/skills.rs`'s own doc (Task 16/a later composer task wires the fetch) —
            // so this is the identical shape `Response::TurnDiff` landed in at diffs-plan.md
            // Task 8: a forced compile-time arm with no caller yet (CLAUDE.md's own note on
            // that precedent). Feeds `known_skills` unconditionally (the shared name catalog
            // `command::parse`'s `/name` sugar and the overlay both resolve against) and, when
            // the overlay is already open, replaces its data with the real listed/skipped
            // entries rather than the names-only placeholder `Command::Skills` built it with.
            Response::Skills {
                listed,
                skipped,
                roots: _,
                catalog_digest_at_session_start: _,
                catalog_digest_now: _,
            } => {
                self.known_skills = listed.iter().map(|skill| skill.name.clone()).collect();
                if self.ui.skills_overlay.is_some() {
                    let entries = listed
                        .into_iter()
                        .map(|skill| SkillEntry {
                            name: skill.name,
                            description: skill.description,
                        })
                        .collect();
                    let skipped_entries = skipped
                        .into_iter()
                        .map(|skip| SkippedSkillEntry {
                            name: skip.name,
                            reason: skip.reason,
                        })
                        .collect();
                    self.ui.skills_overlay =
                        Some(SkillsOverlayState::new(entries, skipped_entries));
                }
            }
            // `session/setMode`'s answer (permission-modes-plan.md Task 10,
            // docs/design/permission-modes.md §6.2): `App::cycle_mode` is the one caller.
            // Folds the reply into the same two fields `PermissionModeChanged` folds into
            // (`App::project_event`) — needed on its own for the ONE case that event never
            // arrives for: setting a session to the mode it is ALREADY in is a success with
            // `pending: false` and **no event appended** (§6.2, idempotent-on-reconnect).
            // Every other reply this covers, the matching streamed event covers again,
            // harmlessly (same values) — this client's own subscription echoes its own
            // appends back, exactly like `set_session`'s `mode` seed does at session start.
            Response::ModeSet {
                session: _,
                mode,
                pending,
            } => {
                if let Some(summary) = &mut self.session {
                    summary.mode = Some(mode);
                }
                self.mode_pending = pending;
            }
            // `websearch/key`'s answer (docs/design/websearch.md): no TUI code path sends the
            // request — a key is set from the web Settings card or
            // `hephaestus configure web-search` — so this is the `Response::TurnDiff` shape again:
            // a forced compile-time arm with no caller. It reads nothing from the answer, which
            // carries no key and names only whether and from where one is configured.
            Response::WebsearchKey { .. } => {}
            // `mcp/servers`'s answer (the MCP-in-Settings spec): no TUI code path sends the
            // request — servers are edited from the web Settings sheet or the file itself — so
            // this is the `Response::WebsearchKey` shape again: a forced compile-time arm with
            // no caller. It reads nothing from the answer, which names a server's variables and
            // headers and never a value.
            Response::McpServers { .. } => {}
            // `approval/remembered`'s answer (the T2a brief): no TUI code path sends the request —
            // what "Allow always" remembered is listed and removed from the web Settings sheet —
            // so this is the `Response::McpServers` shape again: a forced compile-time arm with no
            // caller.
            Response::RememberedApprovals { .. } => {}
            // `session/fork`'s and `workspace/undoRestore`'s answers (the fork/rewind brief): no
            // TUI code path sends either request — forking and rewinding are offered from the web
            // client — so these are the `Response::RememberedApprovals` shape again: forced
            // compile-time arms with no caller.
            Response::SessionForked { .. } | Response::WorkspaceRestored { .. } => {}
        }
    }
}

/// Whether `method` is one of server-crate.md §6.4.4's three CONTROL frames — the methods
/// dispatch consumes MID-TURN at the turn's seams — or `question/respond`, the fourth (the
/// ask_user spec, 2026-10-06: "a control method, exactly like `approval/respond`"), and
/// therefore the ones this client sends off the single in-flight slot
/// ([`crate::client::Client::send_control`]).
///
/// One list, consulted by the reply router; `Request::method()`'s strings are the same
/// constants the server matches on.
pub fn is_control_method(method: &str) -> bool {
    matches!(
        method,
        "approval/respond" | "question/respond" | "turn/steer" | "turn/interrupt"
    )
}

/// The roster position whose `name` — or, when no name matches, whose `model_tag` —
/// exactly equals `model` (tui-crate.md §5.8). Names win over tags so a config that names
/// one profile after another's tag still resolves by name. One matcher for every asker:
/// `/model <name>`'s lookup, the picker's active-row mark, and `/status`'s active marker.
pub fn roster_index(models: &[ModelProfileView], model: &str) -> Option<usize> {
    models
        .iter()
        .position(|m| m.name == model)
        .or_else(|| models.iter().position(|m| m.model_tag == model))
}

/// Whether `error` is the no-provider rejection (spec §5 (v2)): `ErrorData::Storage` whose
/// detail names the missing provider — the shape `dispatch_submit_turn` returns when its
/// ingredients build fails under `NoProvidersConfigured`.
fn is_no_provider(error: &RpcError) -> bool {
    matches!(
        &error.data,
        Some(ErrorData::Storage { detail, .. }) if detail.contains("no provider")
    )
}

/// The minimal legal five-draft `say` batch, all stamped with one `at` (cli spec §3.2; the
/// exact shape of `cli::session::say_drafts`, reproduced because `tui` cannot depend on
/// `cli` — spec §2.1). Order matters: dropping `StepStarted` is `UnopenedStep`, dropping
/// `TurnEnded` fails the *next* say with `UnclosedTurn`.
fn say_drafts(turn: TurnId, at: Timestamp, text: &str) -> Vec<EventDraft> {
    let step = StepId::new(turn.0, 0);
    vec![
        EventDraft {
            at,
            body: EventBody::Journal(JournalEvent::TurnStarted {
                turn,
                trigger: TurnTrigger::UserInput,
            }),
        },
        EventDraft {
            at,
            body: EventBody::Journal(JournalEvent::StepStarted { step }),
        },
        EventDraft {
            at,
            body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step,
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text(text)],
            })),
        },
        EventDraft {
            at,
            body: EventBody::Journal(JournalEvent::StepEnded { step }),
        },
        EventDraft {
            at,
            body: EventBody::Journal(JournalEvent::TurnEnded {
                turn,
                reason: TurnEndReason::Completed,
            }),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use hephaestus_events::{CompactionStrategy, Seq, SessionId, SurfaceEvent, SurfaceRange};
    use hephaestus_protocol::{CompactionOutcome, CompactionUnavailable};
    use serde_json::json;

    /// A clock pinned to a fixed instant — timestamps are injected (workspace invariant).
    struct FixedClock(u64);
    impl Clock for FixedClock {
        fn now_ms(&self) -> u64 {
            self.0
        }
    }

    /// A fresh app over an in-memory writer, capabilities as today's server advertises them
    /// (`v1_without_loop`: TurnExecution/Models/Blobs/Diffs/Compaction served — Compaction
    /// joined at compaction-plan.md Task 9 — Steering/Approvals not yet).
    fn app() -> App<Vec<u8>> {
        app_with(Capabilities::v1_without_loop())
    }

    /// A canned handshake yield around `capabilities` — the versions today's in-process
    /// server would report (protocol 0, schema 1).
    fn connected(capabilities: Capabilities) -> Connected {
        Connected {
            capabilities,
            protocol_version: 0,
            schema_version: 1,
            server_version: "test".to_string(),
            workspace: None,
        }
    }

    fn app_with(capabilities: Capabilities) -> App<Vec<u8>> {
        App::new(
            Client::new(Vec::new()),
            connected(capabilities),
            Box::new(FixedClock(1_700_000_000_000)),
            "/w".to_string(),
            Vec::new(),
        )
    }

    /// A three-choice roster fixture (tui-crate.md §5.8), config order, default first.
    fn roster() -> Vec<ModelProfileView> {
        vec![
            ModelProfileView {
                name: "sonnet".to_string(),
                model_tag: "claude-sonnet-4-5".to_string(),
                dialect: "anthropic".to_string(),
                base_url: "https://api.anthropic.com".to_string(),
                efforts: Vec::new(),
                default_effort: None,
            },
            ModelProfileView {
                name: "haiku".to_string(),
                model_tag: "claude-haiku-4-5".to_string(),
                dialect: "anthropic".to_string(),
                base_url: "https://api.anthropic.com".to_string(),
                efforts: Vec::new(),
                default_effort: None,
            },
            ModelProfileView {
                name: "local".to_string(),
                model_tag: "qwen3:8b".to_string(),
                dialect: "openai".to_string(),
                base_url: "http://127.0.0.1:11434".to_string(),
                efforts: Vec::new(),
                default_effort: None,
            },
        ]
    }

    /// [`app`] with the [`roster`] installed.
    fn app_with_roster() -> App<Vec<u8>> {
        App::new(
            Client::new(Vec::new()),
            connected(Capabilities::v1_without_loop()),
            Box::new(FixedClock(1_700_000_000_000)),
            "/w".to_string(),
            roster(),
        )
    }

    /// A session summary fixture (arbitrary values except `last_turn`).
    fn summary(last_turn: Option<u32>) -> SessionSummary {
        summary_in("s1", "/w", last_turn)
    }

    fn summary_in(id: &str, cwd: &str, last_turn: Option<u32>) -> SessionSummary {
        SessionSummary {
            id: SessionId::new(id),
            cwd: cwd.to_string(),
            model: NO_MODEL.to_string(),
            created_at: Timestamp(0),
            updated_at: Timestamp(0),
            next_seq: Seq(0),
            closed: false,
            parent: None,
            forked_from: None,
            last_turn: last_turn.map(TurnId),
            last_step: None,
            hidden: false,
            context_window: None,
            title: None,
            mode: None,
        }
    }

    /// Decodes a canned JSON value exactly as the reader thread would deliver it.
    fn frame(value: serde_json::Value) -> AppEvent {
        AppEvent::Frame(serde_json::from_value::<ServerMessage>(value).expect("canned frame"))
    }

    /// A canned `stream/event` notification carrying a `user_message` surface event at `seq`.
    fn event_notification(seq: u64) -> AppEvent {
        frame(json!({
            "jsonrpc": "2.0",
            "method": "stream/event",
            "params": {
                "session": "s1",
                "event": {
                    "seq": seq,
                    "session": "s1",
                    "at": 0,
                    "body": {"surface": {"type": "user_message",
                        "step": {"turn": 0, "step": 0}, "slot": 0, "origin": "human",
                        "content": [{"type": "text", "text": "hi"}]}}
                }
            }
        }))
    }

    /// A canned `turn_submitted` reply for request id `id`. No `reason` field
    /// (concurrent-turns-plan.md Task 6's reshape, concurrent-turns.md §2.2, §8.1) — the wire
    /// shape carries only `session`/`turn` now.
    fn turn_submitted(id: u64, turn: u32) -> AppEvent {
        frame(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"type": "turn_submitted", "session": "s1", "turn": turn}
        }))
    }

    fn summary_json(id: &str, cwd: &str, updated_at: u64, closed: bool) -> serde_json::Value {
        json!({
            "id": id, "cwd": cwd, "model": "none",
            "created_at": 0, "updated_at": updated_at, "next_seq": 0, "closed": closed,
            "parent": null, "forked_from": null,
            "last_turn": null, "last_step": null, "hidden": false
        })
    }

    /// Stands in for `run` (spec §7): performs each `Effect::Send` via `Client::send`, the
    /// way `lib.rs::run` does immediately after every `update`.
    fn perform(app: &mut App<Vec<u8>>, effects: &[Effect]) {
        for effect in effects {
            match effect {
                Effect::Send(request) => {
                    app.client_mut()
                        .send(request.clone())
                        .expect("update only emits Send while the slot is empty");
                }
                // The control path (spec §3.1 narrowed, 2026-08-22): off the slot, so it
                // goes out even while `turn/submit` is outstanding — exactly as
                // `lib.rs::perform_effects` does it.
                Effect::SendControl(request) => {
                    app.client_mut()
                        .send_control(request.clone())
                        .expect("send_control is never refused; only IO can fail");
                }
                Effect::Quit => {}
                // Mirrors `lib.rs::perform_effects` exactly — the finishing write for the
                // `/export` loop (gateway-crate.md §9.1).
                Effect::WriteExportFile {
                    path,
                    contents,
                    count,
                } => match std::fs::write(path, contents) {
                    Ok(()) => app.push_notice(format!("exported {count} events to {path}")),
                    Err(error) => app.push_banner(format!("export to {path} failed: {error}")),
                },
            }
        }
    }

    /// The submitted text inside a single `Send(turn/submit)` effect, or a panic.
    fn submitted_text(effects: &[Effect]) -> String {
        match effects {
            [
                Effect::Send(Request::SubmitTurn {
                    session, content, ..
                }),
            ] => {
                assert_eq!(session, &SessionId::new("s1"));
                match content.as_slice() {
                    [ContentBlock::Text { text }] => text.clone(),
                    other => panic!("expected one text block, got {other:?}"),
                }
            }
            other => panic!("expected exactly one Send(turn/submit) effect, got {other:?}"),
        }
    }

    /// The last chat item's notice text, or a panic.
    fn last_notice(app: &App<Vec<u8>>) -> String {
        match app.chat().last() {
            Some(ChatItem::Notice(text)) => text.clone(),
            other => panic!("expected a Notice item at the tail, got {other:?}"),
        }
    }

    // THE ENTRY FLOW (spec §5 (v2)): the first effect after the handshake is
    // session/create in the process cwd, and the create reply chains
    // stream/subscribe { from_seq: 0 }. With an EMPTY roster the model is the "none"
    // placeholder — the honest string for a build with no provider (tui-crate.md §5.8
    // keeps the pre-roster behavior for that case).
    #[test]
    fn entry_creates_in_cwd_then_subscribes() {
        let mut app = app();
        let effects = app.entry(false);
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CreateSession { cwd, model, parent: None, forked_from: None })]
                    if cwd == "/w" && model == NO_MODEL
            ),
            "{effects:?}"
        );
        perform(&mut app, &effects);

        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "session_created",
                       "summary": summary_json("s1", "/w", 0, false)}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::Subscribe { session, from_seq: Seq(0) })]
                    if session == &SessionId::new("s1")
            ),
            "the create reply chains the subscribe: {effects:?}"
        );
        assert!(app.session().is_some(), "the session is installed");
    }

    // tui-crate.md §5.8: with a roster, entry creates with the DEFAULT (first) choice's
    // NAME — the "none" placeholder is only for the no-provider build (the test above).
    #[test]
    fn entry_creates_with_the_default_roster_model() {
        let mut app = app_with_roster();
        let effects = app.entry(false);
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CreateSession { cwd, model, parent: None, forked_from: None })]
                    if cwd == "/w" && model == "sonnet"
            ),
            "{effects:?}"
        );
    }

    // tui-crate.md §5.8: the --continue fallback create also uses the roster default.
    #[test]
    fn continue_fallback_create_uses_the_default_roster_model() {
        let mut app = app_with_roster();
        let effects = app.entry(true);
        perform(&mut app, &effects);
        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "sessions", "sessions": []}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CreateSession { cwd, model, .. })]
                    if cwd == "/w" && model == "sonnet"
            ),
            "no match: fall back to create with the default model: {effects:?}"
        );
    }

    // --continue: session/list first, then resume the newest OPEN session whose cwd
    // matches, then subscribe (spec §5 (v2)).
    #[test]
    fn continue_lists_then_resumes_the_newest_matching_session_then_subscribes() {
        let mut app = app();
        let effects = app.entry(true);
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::ListSessions {
                    limit: LIST_LIMIT,
                    cwd: None,
                    hidden: HiddenFilter::Exclude
                })]
            ),
            "{effects:?}"
        );
        perform(&mut app, &effects);

        // Newest matching open session is s2 (s3 is newer but closed; s4 newer but a
        // different cwd; s1 older).
        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "sessions", "sessions": [
                summary_json("s1", "/w", 100, false),
                summary_json("s2", "/w", 200, false),
                summary_json("s3", "/w", 300, true),
                summary_json("s4", "/elsewhere", 400, false),
            ]}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::ResumeSession { session })]
                    if session == &SessionId::new("s2")
            ),
            "the newest open cwd-matching session is resumed: {effects:?}"
        );
        perform(&mut app, &effects);

        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "session_resumed",
                       "summary": summary_json("s2", "/w", 200, false), "repaired": []}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::Subscribe { session, from_seq: Seq(0) })]
                    if session == &SessionId::new("s2")
            ),
            "the resume reply chains the subscribe: {effects:?}"
        );
    }

    // --continue with no matching session falls back to create (spec §5 (v2)).
    #[test]
    fn continue_with_no_match_falls_back_to_create() {
        let mut app = app();
        let effects = app.entry(true);
        perform(&mut app, &effects);
        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "sessions", "sessions": [
                summary_json("s3", "/w", 300, true),          // matching but closed
                summary_json("s4", "/elsewhere", 400, false), // open but elsewhere
            ]}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CreateSession { cwd, model, .. })]
                    if cwd == "/w" && model == NO_MODEL
            ),
            "no match: fall back to create: {effects:?}"
        );
    }

    // Plan Task 4 test (1), reshaped by concurrent-turns-plan.md Task 6 (concurrent-turns.md
    // §2.2, §8.1) and again by Task 12 (tui-crate.md §15): the submit effect moves state to
    // Running, and the destructured `TurnSubmitted { session, turn }` reply — answering at
    // ACCEPTANCE now, before the turn has run at all — leaves `Running` intact rather than
    // closing it; only this session's own `TurnEnded` journal event (read off `project_event`,
    // never this response) returns it to Idle. No notice is fabricated from a field the wire
    // no longer carries: a client that wants the detail reads it back off the stream/log
    // instead (the response's own docstring), which this not-subscribed fixture has none of.
    #[test]
    fn turn_submitted_leaves_running_intact_and_turn_ended_returns_idle_with_no_fabricated_notice()
    {
        let mut app = app();
        app.set_session(summary(Some(3)));

        let effects = app.submit_line("fix the failing test".to_string());
        assert_eq!(submitted_text(&effects), "fix the failing test");
        // Display ordinal derived from the summary's last_turn at submit time — no
        // next_turn counter (Constraint 3).
        assert_eq!(
            app.turn(),
            TurnState::Running {
                turn: TurnId(4),
                since_ticks: 0
            }
        );
        perform(&mut app, &effects);

        let chat_len_before = app.chat().len();
        let effects = app.update(turn_submitted(1, 4));
        assert!(effects.is_empty(), "nothing queued, nothing to send");
        // Task 12: acceptance-time `TurnSubmitted` does NOT end the turn — the server is still
        // genuinely running it, and flipping to Idle here would free the composer, the
        // `/sessions` ledger and mid-turn Enter routing while the slot is still busy.
        assert_eq!(
            app.turn(),
            TurnState::Running {
                turn: TurnId(4),
                since_ticks: 0
            },
            "TurnSubmitted answers at acceptance now — it must not end the turn"
        );
        assert_eq!(
            app.chat().len(),
            chat_len_before,
            "no notice is fabricated from a reason the response no longer carries"
        );
        // The summary mirrors the server-confirmed ordinal for the next derivation.
        assert_eq!(app.session().unwrap().last_turn, Some(TurnId(4)));

        // Only this session's own `TurnEnded` — streamed in behind the response — closes the
        // running state.
        app.update(frame(json!({
            "jsonrpc": "2.0", "method": "stream/event",
            "params": {"session": "s1", "event": {
                "seq": 10, "session": "s1", "at": 0,
                "body": {"journal": {"type": "turn_ended", "turn": 4, "reason": "completed"}}}}
        })));
        assert_eq!(
            app.turn(),
            TurnState::Idle,
            "TurnEnded is what closes the turn now"
        );
    }

    // Plan Task 4 test (2): a `stream/event` notification appends exactly one raw block AND
    // exactly one chat item (for a user message), in seq order.
    #[test]
    fn stream_event_notification_feeds_both_views_in_order() {
        let mut app = app();
        app.set_session(summary(None));
        assert!(app.transcript().is_empty());
        assert!(app.chat().is_empty());

        assert!(app.update(event_notification(5)).is_empty());
        assert_eq!(app.transcript().len(), 1, "one raw block per event");
        assert_eq!(app.chat().len(), 1, "one chat item per user message");
        assert!(app.update(event_notification(6)).is_empty());
        assert_eq!(app.transcript().len(), 2);

        let seqs: Vec<Option<Seq>> = app.transcript().blocks().iter().map(|b| b.seq).collect();
        assert_eq!(seqs, vec![Some(Seq(5)), Some(Seq(6))], "seq order");
        assert!(matches!(
            &app.chat().items()[0],
            ChatItem::User { text, .. } if text == "hi"
        ));
    }

    // Plan Task 4 test (3): a submit while a request is in flight produces no send effect,
    // and the queued line is sent when the slot frees; a slash command in the same state
    // yields the refusal notice (spec §3.1).
    #[test]
    fn submit_while_in_flight_queues_and_dispatches_when_the_slot_frees() {
        let mut app = app();
        app.set_session(summary(None));

        let effects = app.submit_line("one".to_string());
        assert_eq!(submitted_text(&effects), "one");
        perform(&mut app, &effects);
        assert!(app.client().in_flight().is_some());

        // A second submit while turn 0 runs: queued, NOT sent (spec §3.1).
        let effects = app.submit_line("two".to_string());
        assert!(effects.is_empty(), "no send effect while in flight");
        assert_eq!(app.queued_submit(), Some("two"));

        // A slash command in the same state: refused with a notice, nothing sent, nothing
        // queued (spec §3.1: commands refuse, they do not queue).
        let effects = app.issue_request(Request::GetContext {
            session: SessionId::new("s1"),
        });
        assert!(effects.is_empty(), "no send effect for the refused command");
        let notice = last_notice(&app);
        assert!(
            notice.contains("turn/submit"),
            "the refusal names what is in flight: {notice}"
        );
        assert_eq!(app.queued_submit(), Some("two"), "the queue is untouched");

        // The reply frees the slot: the queued line goes out, as the next turn.
        let effects = app.update(turn_submitted(1, 0));
        assert_eq!(submitted_text(&effects), "two");
        assert_eq!(app.queued_submit(), None, "the slot is drained");
        assert_eq!(
            app.turn(),
            TurnState::Running {
                turn: TurnId(1),
                since_ticks: 0
            }
        );
    }

    /// A canned human `user_message` event notification at `seq` saying `text`.
    fn user_event(seq: u64, text: &str) -> AppEvent {
        frame(json!({
            "jsonrpc": "2.0",
            "method": "stream/event",
            "params": {"session": "s1", "event": {
                "seq": seq, "session": "s1", "at": 0,
                "body": {"surface": {"type": "user_message",
                    "step": {"turn": 0, "step": 0}, "slot": 0, "origin": "human",
                    "content": [{"type": "text", "text": text}]}}
            }}
        }))
    }

    /// The `User` items in the chat, as `(text, echo)` pairs.
    fn user_items(app: &App<Vec<u8>>) -> Vec<(String, crate::chat::EchoState)> {
        app.chat()
            .items()
            .iter()
            .filter_map(|i| match i {
                ChatItem::User { text, echo, .. } => Some((text.clone(), *echo)),
                _ => None,
            })
            .collect()
    }

    // LOCAL ECHO (spec §5.6 (v2)): the submitted line appears in the chat IMMEDIATELY —
    // before any frame comes back — and the turn burst's own UserMessage reconciles it
    // instead of duplicating it.
    #[test]
    fn submit_echoes_immediately_and_the_burst_does_not_duplicate() {
        use crate::chat::EchoState;
        let mut app = app();
        app.set_session(summary(None));

        let effects = app.submit_line("run the tests".to_string());
        assert_eq!(submitted_text(&effects), "run the tests");
        // BEFORE performing the send or receiving anything: the echo is already there.
        assert_eq!(
            user_items(&app),
            vec![("run the tests".to_string(), EchoState::Pending)],
            "the echo renders before any frame"
        );
        perform(&mut app, &effects);

        // The burst delivers the server-logged UserMessage: reconciled in place.
        assert!(app.update(user_event(2, "run the tests")).is_empty());
        assert_eq!(
            user_items(&app),
            vec![("run the tests".to_string(), EchoState::Confirmed)],
            "one item, event-backed — never a duplicate"
        );
        assert!(app.update(turn_submitted(1, 0)).is_empty());
        assert_eq!(user_items(&app).len(), 1);
    }

    // The fallback-append path (no TurnExecution) echoes identically; the subscribe
    // stream's confirmation replay reconciles it the same way (spec §5.6 (v2)).
    #[test]
    fn fallback_append_submit_echoes_and_reconciles() {
        use crate::chat::EchoState;
        let mut app = app_with(Capabilities {
            served: vec![Capability::Sessions, Capability::Append],
            not_yet_served: vec![Capability::TurnExecution],
        });
        app.set_session(summary(None));
        let effects = app.submit_line("hello".to_string());
        assert!(matches!(
            effects.as_slice(),
            [Effect::Send(Request::Append { .. })]
        ));
        assert_eq!(
            user_items(&app),
            vec![("hello".to_string(), EchoState::Pending)],
            "the echo appears on the append path too"
        );
        perform(&mut app, &effects);
        // The subscribed stream replays the appended UserMessage: reconciled, not doubled.
        assert!(app.update(user_event(2, "hello")).is_empty());
        assert_eq!(
            user_items(&app),
            vec![("hello".to_string(), EchoState::Confirmed)]
        );
    }

    // A queued submit echoes ONCE, at queue time; the slot-free dispatch does not echo
    // again, and a REFUSED third submit echoes nothing (spec §5.6 (v2)).
    #[test]
    fn queued_submit_echoes_once_and_refused_submit_echoes_nothing() {
        use crate::chat::EchoState;
        let mut app = app();
        app.set_session(summary(None));

        let effects = app.submit_line("one".to_string());
        perform(&mut app, &effects);
        let effects = app.submit_line("two".to_string());
        assert!(effects.is_empty(), "queued, not sent");
        assert_eq!(
            user_items(&app),
            vec![
                ("one".to_string(), EchoState::Pending),
                ("two".to_string(), EchoState::Pending),
            ],
            "the queued line echoed once, at queue time"
        );

        // The refused third submit: notice only, NO echo.
        let effects = app.submit_line("three".to_string());
        assert!(effects.is_empty());
        assert_eq!(user_items(&app).len(), 2, "a refused submit echoes nothing");

        // Turn 0's burst confirms "one"; the reply frees the slot and dispatches "two"
        // WITHOUT a second echo.
        assert!(app.update(user_event(2, "one")).is_empty());
        let effects = app.update(turn_submitted(1, 0));
        assert_eq!(submitted_text(&effects), "two");
        assert_eq!(
            user_items(&app),
            vec![
                ("one".to_string(), EchoState::Confirmed),
                ("two".to_string(), EchoState::Pending),
            ]
        );
        perform(&mut app, &effects);
        assert!(app.update(user_event(8, "two")).is_empty());
        assert_eq!(
            user_items(&app),
            vec![
                ("one".to_string(), EchoState::Confirmed),
                ("two".to_string(), EchoState::Confirmed),
            ]
        );
    }

    // A session switch clears the pending-echo state with the chat itself, so the new
    // session's replay-from-0 is never eaten by a stale echo — and a resume replay of the
    // SAME text renders history exactly once per event (spec §5.6 (v2)).
    #[test]
    fn session_switch_clears_pending_echoes_and_replay_renders_history_once() {
        use crate::chat::EchoState;
        let mut app = app();
        app.set_session(summary(None));
        let effects = app.submit_line("same words".to_string());
        perform(&mut app, &effects);
        assert!(app.chat().has_pending_echoes());

        // Switch installs a fresh chat: the echo state goes with the old projection.
        app.set_session(summary_in("s1", "/w", Some(3)));
        assert!(!app.chat().has_pending_echoes());
        assert!(app.chat().is_empty());

        // The replay-from-0 carries the same text twice (history!): BOTH render, in
        // order, exactly once each — nothing is eaten by the dead echo.
        assert!(app.update(user_event(2, "same words")).is_empty());
        assert!(app.update(user_event(9, "same words")).is_empty());
        assert_eq!(
            user_items(&app),
            vec![
                ("same words".to_string(), EchoState::Confirmed),
                ("same words".to_string(), EchoState::Confirmed),
            ]
        );
    }

    // ServerClosed marks every unconfirmed echo Failed — the queued line was dropped and
    // the in-flight one can never confirm; neither may imply delivery (spec §5.6 (v2)).
    #[test]
    fn server_closed_marks_unconfirmed_echoes_failed() {
        use crate::chat::EchoState;
        let mut app = app();
        app.set_session(summary(None));
        let effects = app.submit_line("in flight".to_string());
        perform(&mut app, &effects);
        assert!(app.submit_line("queued".to_string()).is_empty());

        assert!(app.update(AppEvent::ServerClosed).is_empty());
        assert_eq!(
            user_items(&app),
            vec![
                ("in flight".to_string(), EchoState::Failed),
                ("queued".to_string(), EchoState::Failed),
            ]
        );
    }

    // An error reply to the submit fails ITS echo — the oldest pending one — while a
    // queued line's echo stays pending for its own dispatch (spec §5.6 (v2), §5.7 (v2):
    // the no-provider rejection's message was never logged, and the echo says so).
    #[test]
    fn submit_error_reply_fails_the_in_flight_echo_only() {
        use crate::chat::EchoState;
        let mut app = app();
        app.set_session(summary(None));
        let effects = app.submit_line("doomed".to_string());
        perform(&mut app, &effects);
        assert!(app.submit_line("next".to_string()).is_empty());

        // The server rejects the submit (the no-provider shape, spec §5.7 (v2)).
        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 1,
            "error": {"code": -32005, "message": "no provider is configured",
                       "data": {"kind": "storage",
                                 "detail": "no provider is configured", "io_kind": null}}
        })));
        // The queued line dispatches on the freed slot, as its own turn.
        assert_eq!(submitted_text(&effects), "next");
        assert_eq!(
            user_items(&app),
            vec![
                ("doomed".to_string(), EchoState::Failed),
                ("next".to_string(), EchoState::Pending),
            ]
        );
    }

    // concurrent-turns-plan.md Task 12 (tui-crate.md §15): `ErrorData::TurnInFlight` is the
    // one `turn/submit` refusal that means a turn IS running (this client's own optimistic
    // guess raced a server-driven continuation or another client's submit) — it renders as an
    // ordinary notice, exactly like `submit_error_reply_fails_the_in_flight_echo_only`'s
    // no-provider case, but must NOT tear down the running state the way every other
    // turn/submit refusal correctly does (R7's instinct, web-client.md §4.4, TUI side).
    #[test]
    fn turn_in_flight_reply_renders_a_notice_and_leaves_the_running_state_intact() {
        use crate::chat::EchoState;
        let mut app = app();
        app.set_session(summary(None));
        let effects = app.submit_line("hello".to_string());
        perform(&mut app, &effects);
        assert!(
            matches!(app.turn(), TurnState::Running { .. }),
            "the optimistic submit opened the running state"
        );

        // The server refuses: a turn is ALREADY running for this session (another client, or
        // a server-driven continuation this client has not yet seen `TurnStarted` for).
        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 1,
            "error": {"code": -32010, "message": "a turn is already running for session s1",
                       "data": {"kind": "turn_in_flight", "session": "s1"}}
        })));
        assert!(effects.is_empty(), "nothing queued, nothing to dispatch");

        // THE FIX: unlike every other turn/submit refusal (the no-provider test above), the
        // running state survives — a turn genuinely IS running, so showing `Idle` would hide
        // it from the composer, the ledger and `submit_line`'s Steering-vs-queue branch.
        assert!(
            matches!(app.turn(), TurnState::Running { .. }),
            "TurnInFlight does not report the session as idle: {:?}",
            app.turn()
        );
        // THE NOTICE: it renders — R7's "a healthy transport is never torn down for a domain
        // failure" instinct, ported — through the ordinary typed-error path, same as any other
        // `RpcError` (`App::push_error`).
        assert!(
            matches!(app.chat().last(), Some(ChatItem::Error(_))),
            "the refusal renders as a notice, not silence: {:?}",
            app.chat().last()
        );
        // This submit's own echo never confirmed — it did not land, whether or not SOME turn
        // is running.
        assert_eq!(
            user_items(&app),
            vec![("hello".to_string(), EchoState::Failed)]
        );
    }

    // Plan Task 4 test (4): `ServerClosed` moves to the terminal-error state, no panic.
    #[test]
    fn server_closed_moves_to_the_terminal_error_state_without_panic() {
        let mut app = app();
        app.set_session(summary(None));
        let effects = app.submit_line("hello".to_string());
        perform(&mut app, &effects);

        let effects = app.update(AppEvent::ServerClosed);
        assert!(effects.is_empty());
        assert!(app.is_closed(), "the terminal-error state is entered");
        assert!(
            matches!(app.chat().last(), Some(ChatItem::Warning(_))),
            "the closure is announced: {:?}",
            app.chat().last()
        );
        assert_eq!(app.turn(), TurnState::Idle, "no spinner over a dead wire");

        // Everything after is inert but harmless: no panic, no send effects.
        assert!(app.update(AppEvent::Tick).is_empty());
        assert!(app.submit_line("anyone there?".to_string()).is_empty());
        assert!(
            app.issue_request(Request::GetContext {
                session: SessionId::new("s1"),
            })
            .is_empty()
        );
    }

    // Plan Task 4 test (5): `Tick` while `Running` advances the spinner frame and does
    // nothing while `Idle`.
    #[test]
    fn tick_advances_the_spinner_while_running_and_does_nothing_while_idle() {
        let mut app = app();
        app.set_session(summary(None));

        // Idle: ticks change nothing.
        assert!(app.update(AppEvent::Tick).is_empty());
        assert_eq!(app.turn_status(), TurnStatus::Idle);

        let effects = app.submit_line("go".to_string());
        perform(&mut app, &effects);
        for _ in 0..3 {
            assert!(app.update(AppEvent::Tick).is_empty());
        }
        assert_eq!(
            app.turn_status(),
            TurnStatus::Running {
                turn: TurnId(0),
                // 3 ticks × 250 ms — not a whole second yet (TICK_MS provenance above).
                elapsed_secs: 0,
                spinner_frame: 3
            }
        );
        assert!(app.update(AppEvent::Tick).is_empty());
        assert_eq!(
            app.turn_status(),
            TurnStatus::Running {
                turn: TurnId(0),
                elapsed_secs: 1,
                spinner_frame: 4
            }
        );
    }

    // Plan Task 4 test (6): capabilities with `Approvals` unserved produce no approval
    // effect for any key (plan Global Constraint 4; spec §4 — no affordance may exist while
    // the capability is `not_yet_served`).
    #[test]
    fn approvals_unserved_produces_no_approval_effect_for_any_key() {
        let mut app = app(); // v1_without_loop: Approvals is not_yet_served
        assert!(!app.capabilities().serves(Capability::Approvals));
        app.set_session(summary(None));

        let mut codes = vec![
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Tab,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::F(1),
        ];
        // Every printable ASCII character, with and without modifiers.
        codes.extend((b' '..=b'~').map(|b| KeyCode::Char(b as char)));
        for code in codes {
            for modifiers in [
                KeyModifiers::NONE,
                KeyModifiers::CONTROL,
                KeyModifiers::ALT,
                KeyModifiers::SHIFT,
            ] {
                let effects = app.update(AppEvent::Key(KeyEvent::new(code, modifiers)));
                assert!(
                    !effects.iter().any(|e| matches!(
                        e,
                        Effect::Send(Request::ApprovalResponse { .. })
                            | Effect::SendControl(Request::ApprovalResponse { .. })
                    )),
                    "no approval effect may exist for {code:?}+{modifiers:?} while \
                     Approvals is unserved"
                );
                // The affordance keys (a/A/d) are ORDINARY EDITOR KEYS with no prompt open
                // — the modal is opened by the server, never by a keystroke. Same for the
                // control path generally: nothing here may reach the wire off-slot.
                assert!(
                    !effects.iter().any(|e| matches!(e, Effect::SendControl(_))),
                    "no control frame may exist for {code:?}+{modifiers:?} with no prompt \
                     open and no turn running"
                );
            }
        }
    }

    // The interrupt's ACTUAL end, verified rather than assumed: `TurnEnded { Aborted }`
    // streams in behind the ack (server-crate.md §6.4.5c — `Interrupted` is reserved for
    // crash recovery and must never be used for a live interrupt) and the chat renders it
    // through the EXISTING `TurnNote` path, with no new machinery and no double notice.
    #[test]
    fn an_interrupted_turn_ends_as_aborted_through_the_existing_turn_note_path() {
        let mut app = app_with(Capabilities::v1_with_controls());
        app.set_session(summary(None));
        app.ui_mut().subscribed = true;
        let effects = app.submit_line("run the tests".to_string());
        perform(&mut app, &effects);
        let effects = app.interrupt_turn();
        perform(&mut app, &effects);
        app.update(frame(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "interrupted", "session": "s1"}
        })));

        // The turn's own close, on the stream.
        app.update(frame(json!({
            "jsonrpc": "2.0", "method": "stream/event",
            "params": {"session": "s1", "event": {
                "seq": 9, "session": "s1", "at": 0,
                "body": {"journal": {"type": "turn_ended", "turn": 0, "reason": "aborted"}}}}
        })));
        assert!(
            app.chat().items().iter().any(|i| matches!(
                i,
                ChatItem::TurnNote { turn, reason }
                    if *turn == TurnId(0) && *reason == TurnEndReason::Aborted
            )),
            "{:?}",
            app.chat().items()
        );

        // And `turn/submit`'s own answer, reporting the aborted reason, adds NO second
        // notice while subscribed — the stream already said it.
        let notes = app
            .chat()
            .items()
            .iter()
            .filter(|i| matches!(i, ChatItem::TurnNote { .. }))
            .count();
        app.update(turn_submitted(1, 0));
        assert_eq!(app.turn(), TurnState::Idle);
        assert_eq!(
            app.chat()
                .items()
                .iter()
                .filter(|i| matches!(i, ChatItem::TurnNote { .. }))
                .count(),
            notes,
            "the response must not double the stream's own turn note"
        );
    }

    // ------------------------------------------------------------------------------
    // MID-TURN STEERING (server-crate.md §6.4.5b; tui-crate.md §10's retirement)
    // ------------------------------------------------------------------------------

    /// An app against a steering/approving server (`v1_with_controls`) with a session
    /// installed and a `turn/submit` already on the wire.
    fn app_mid_turn() -> App<Vec<u8>> {
        let mut app = app_with(Capabilities::v1_with_controls());
        app.set_session(summary(None));
        let effects = app.submit_line("run the tests".to_string());
        perform(&mut app, &effects);
        assert!(matches!(app.turn(), TurnState::Running { .. }));
        app
    }

    /// A `stream/event` notification carrying a drained `UserMessage { origin: Steer }` —
    /// what `core` appends when the boundary poll delivers a steer (server spec §6.4.5b).
    fn steer_event(seq: u64, text: &str) -> AppEvent {
        frame(json!({
            "jsonrpc": "2.0",
            "method": "stream/event",
            "params": {"session": "s1", "event": {
                "seq": seq, "session": "s1", "at": 0,
                "body": {"surface": {"type": "user_message",
                    "step": {"turn": 0, "step": 1}, "slot": 0, "origin": "steer",
                    "content": [{"type": "text", "text": text}]}}
            }}
        }))
    }

    // Enter WHILE a turn runs is a real `turn/steer` on the control path — not the local
    // queue it used to be — with `OneAtATime` (what `core`'s `SessionConfig` configures;
    // the server refuses a mismatch rather than reinterpreting, §6.4.5b) and an immediate
    // local echo.
    #[test]
    fn enter_while_running_steers_with_one_at_a_time_and_echoes_locally() {
        use crate::chat::EchoState;
        let mut app = app_mid_turn();
        let before = user_items(&app).len();

        let effects = app.submit_line("actually, only the tui crate".to_string());
        assert_eq!(
            effects,
            vec![Effect::SendControl(Request::Steer {
                session: SessionId::new("s1"),
                channel: SteerChannel::Steer,
                drain: DrainMode::OneAtATime,
                content: vec![ContentBlock::text("actually, only the tui crate")],
            })]
        );
        assert!(
            app.queued_submit().is_none(),
            "the local queue is NOT used for a mid-turn line any more"
        );
        assert_eq!(
            user_items(&app),
            vec![
                ("run the tests".to_string(), EchoState::Pending),
                (
                    "actually, only the tui crate".to_string(),
                    EchoState::Pending
                ),
            ],
            "the steer echoes immediately, like any submit"
        );
        assert_eq!(user_items(&app).len(), before + 1);

        perform(&mut app, &effects);
        assert_eq!(
            app.client().in_flight().map(|p| p.method),
            Some("turn/submit"),
            "the steer went off-slot"
        );
        let wire = String::from_utf8(app.client().writer().clone()).expect("utf-8 wire");
        assert!(
            wire.contains(r#""method":"turn/steer""#) && wire.contains("one_at_a_time"),
            "{wire}"
        );

        // The `Steered` ack is deliberately silent, and the DRAINED `UserMessage
        // { origin: Steer }` reconciles the echo rather than pushing an origin note.
        app.update(frame(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "steered", "session": "s1", "item": "st1",
                       "channel": "steer"}
        })));
        assert_eq!(app.client().control_in_flight(), 0);
        app.update(steer_event(9, "actually, only the tui crate"));
        assert_eq!(
            user_items(&app),
            vec![
                ("run the tests".to_string(), EchoState::Pending),
                (
                    "actually, only the tui crate".to_string(),
                    EchoState::Confirmed
                ),
            ],
            "origin Steer reconciles the echo, exactly like origin Human"
        );
        assert!(
            !app.chat()
                .items()
                .iter()
                .any(|i| matches!(i, ChatItem::OriginNote { .. })),
            "a steer is the human's own line, not a dim note about a mechanism"
        );
    }

    // Against an OLD server (Steering `not_yet_served`) the local queue is unchanged: the
    // affordance appears by handshake, and nothing pretends otherwise.
    #[test]
    fn enter_while_running_still_queues_against_a_server_that_does_not_steer() {
        let mut app = app();
        app.set_session(summary(None));
        let effects = app.submit_line("run the tests".to_string());
        perform(&mut app, &effects);
        let effects = app.submit_line("and then lint".to_string());
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(app.queued_submit(), Some("and then lint"));
    }

    // `-32009 SteerRejected` renders BOTH modes — the whole reason §6.4.5b refuses instead
    // of reinterpreting — and the steer's echo is marked failed, never left implying
    // delivery.
    #[test]
    fn steer_rejected_renders_both_drain_modes_and_fails_the_echo() {
        use crate::chat::EchoState;
        let mut app = app_mid_turn();
        let effects = app.submit_line("steer me".to_string());
        perform(&mut app, &effects);

        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 2,
            "error": {"code": -32009, "message": "steer drain mode mismatch",
                      "data": {"kind": "steer_rejected", "session": "s1",
                               "requested": "one_at_a_time", "configured": "all"}}
        })));
        assert!(
            effects.is_empty(),
            "a control reply never dispatches the slot's follow-ups: {effects:?}"
        );
        assert_eq!(
            app.client().in_flight().map(|p| p.method),
            Some("turn/submit"),
            "and the slot is untouched by its error"
        );
        assert!(
            user_items(&app)
                .iter()
                .any(|(t, e)| t == "steer me" && *e == EchoState::Failed),
            "{:?}",
            user_items(&app)
        );

        let rendered = match app.chat().last() {
            Some(ChatItem::Error(error)) => crate::render::render_error(error, Some("s1"))
                .iter()
                .map(|l| {
                    l.spans
                        .iter()
                        .map(|s| s.content.clone())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n"),
            other => panic!("expected an Error item, got {other:?}"),
        };
        assert!(rendered.contains("steer_rejected"), "{rendered}");
        assert!(rendered.contains("one_at_a_time"), "{rendered}");
        assert!(rendered.contains("all"), "{rendered}");
    }

    // `-32008 NoActiveTurn` renders honestly as itself — the turn ended between the
    // keystroke and the frame.
    #[test]
    fn no_active_turn_renders_honestly() {
        let mut app = app_mid_turn();
        let effects = app.interrupt_turn();
        perform(&mut app, &effects);
        app.update(frame(json!({
            "jsonrpc": "2.0", "id": 2,
            "error": {"code": -32008, "message": "no turn is running in session s1",
                      "data": {"kind": "no_active_turn", "session": "s1"}}
        })));
        let rendered = match app.chat().last() {
            Some(ChatItem::Error(error)) => crate::render::render_error(error, Some("s1"))
                .iter()
                .map(|l| {
                    l.spans
                        .iter()
                        .map(|s| s.content.clone())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n"),
            other => panic!("expected an Error item, got {other:?}"),
        };
        assert!(rendered.contains("no_active_turn"), "{rendered}");
        assert!(rendered.contains("no turn is running"), "{rendered}");
    }

    // Extra coverage for the fallback arm (cli spec §3.2/§3.3 preserved by spec §5.2): the
    // five-draft batch, the inline pre-core notice, and the server-confirmed ordinal mirror.
    #[test]
    fn fallback_say_fabricates_the_five_draft_batch_and_mirrors_the_confirmed_ordinal() {
        let mut app = app_with(Capabilities {
            served: vec![Capability::Sessions, Capability::Append],
            not_yet_served: vec![Capability::TurnExecution],
        });
        app.set_session(summary(None));

        let effects = app.submit_line("hello".to_string());
        let events = match effects.as_slice() {
            [Effect::Send(Request::Append { session, events })] => {
                assert_eq!(session, &SessionId::new("s1"));
                events.clone()
            }
            other => panic!("expected one Send(log/append), got {other:?}"),
        };
        // The minimal legal append, exactly five drafts in order (cli session.rs
        // `say_drafts`): TurnStarted, StepStarted, UserMessage, StepEnded, TurnEnded.
        assert_eq!(events.len(), 5);
        assert!(matches!(
            events[0].body,
            EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(0),
                trigger: TurnTrigger::UserInput
            })
        ));
        assert!(matches!(
            &events[2].body,
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                slot: 0,
                origin: UserOrigin::Human,
                ..
            }))
        ));
        assert!(matches!(
            events[4].body,
            EventBody::Journal(JournalEvent::TurnEnded {
                turn: TurnId(0),
                reason: TurnEndReason::Completed
            })
        ));
        assert!(
            events.iter().all(|d| d.at == Timestamp(1_700_000_000_000)),
            "all five drafts stamped with the injected clock's one instant"
        );
        // The pre-core notice is inline (cli spec §3.2's wording preserved).
        assert!(last_notice(&app).contains("pre-core"));
        // No turn-running state in the fallback world: nothing is executing.
        assert_eq!(app.turn(), TurnState::Idle);
        perform(&mut app, &effects);

        // The Appended reply confirms the batch: the summary mirrors the ordinal the
        // server just accepted (its last draft was TurnEnded { turn: 0 }).
        let effects = app.update(frame(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"type": "appended", "session": "s1", "seqs": [1, 2, 3, 4, 5],
                       "next_seq": 6}
        })));
        assert!(effects.is_empty());
        assert_eq!(app.session().unwrap().last_turn, Some(TurnId(0)));
        assert!(last_notice(&app).contains("appended 5 events"));
    }

    // THE HONEST NO-PROVIDER NOTICE (spec §5 (v2)): a turn/submit rejected with
    // ErrorData::Storage naming the missing provider renders the friendly chat notice —
    // and the raw typed error stays in the /wire transcript.
    #[test]
    fn no_provider_turn_rejection_renders_the_friendly_notice() {
        let mut app = app();
        app.set_session(summary(None));
        let effects = app.submit_line("hello".to_string());
        perform(&mut app, &effects);

        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 1,
            "error": {"code": -32005,
                      "message": "storage failure",
                      "data": {"kind": "storage",
                               "detail": "no provider is configured for model \"none\" — …",
                               "io_kind": null}}
        })));
        assert!(effects.is_empty());
        assert_eq!(
            app.turn(),
            TurnState::Idle,
            "the failed turn is not running"
        );
        let notice = last_notice(&app);
        assert!(notice.contains("no provider found"), "{notice}");
        // The notice names all three zero-config ways in (provider-wiring spec §3.9).
        assert!(notice.contains("Ollama"), "{notice}");
        assert!(
            notice.contains("ANTHROPIC_API_KEY / OPENAI_API_KEY"),
            "{notice}"
        );
        assert!(notice.contains("hephaestus.toml"), "{notice}");
        assert!(notice.contains("session remains valid"), "{notice}");
        // The raw error is preserved in the /wire view, not hidden.
        assert!(
            app.transcript()
                .blocks()
                .iter()
                .any(|b| matches!(&b.body, BlockBody::Error(e) if e.code == -32005)),
            "the typed error stays in the raw transcript"
        );
        // A storage error on any OTHER method still renders as a plain error.
        let effects = app.issue_request(Request::GetContext {
            session: SessionId::new("s1"),
        });
        perform(&mut app, &effects);
        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 2,
            "error": {"code": -32005, "message": "disk full",
                      "data": {"kind": "storage", "detail": "disk full", "io_kind": null}}
        })));
        assert!(effects.is_empty());
        assert!(matches!(app.chat().last(), Some(ChatItem::Error(_))));
    }

    // Metric { Tokens } events accumulate into the status-bar totals and stay OUT of the
    // chat view (spec §5 (v2)).
    #[test]
    fn token_metrics_accumulate_and_do_not_render_in_chat() {
        let mut app = app();
        app.set_session(summary(None));
        assert_eq!(app.tokens(), None, "no segment before the first sample");

        for (input, output, cache_read) in [(1000u64, 200u64, 0u64), (2000, 300, 500)] {
            let effects = app.update(frame(json!({
                "jsonrpc": "2.0",
                "method": "stream/event",
                "params": {"session": "s1", "event": {
                    "seq": 1, "session": "s1", "at": 0,
                    "body": {"journal": {"type": "metric", "sample": {
                        "metric": "tokens", "model": "none",
                        "input": input, "output": output,
                        "cache_read": cache_read, "cache_write": 0}}}
                }}
            })));
            assert!(effects.is_empty());
        }
        assert_eq!(
            app.tokens(),
            Some(TokenTotals {
                input: 3500,
                output: 500
            })
        );
        assert!(
            app.chat().is_empty(),
            "metrics never render as chat items: {:?}",
            app.chat().items()
        );
        assert_eq!(app.transcript().len(), 2, "the raw view keeps them whole");
    }

    // observability-plan.md Task 8: `App::project_event` feeds the trace stats fold beside
    // the `Metric { Tokens }` accumulation above — a scripted event sequence in yields a
    // non-default `TraceStats` out.
    #[test]
    fn project_event_feeds_the_trace_stats_fold() {
        let mut app = app();
        app.set_session(summary(None));
        assert_eq!(
            app.trace_stats(),
            crate::trace_stats::TraceStats::default(),
            "no events yet"
        );

        for event in [
            json!({"seq": 1, "session": "s1", "at": 0,
                "body": {"journal": {"type": "step_started", "step": {"turn": 0, "step": 0}}}}),
            json!({"seq": 2, "session": "s1", "at": 0,
                "body": {"journal": {"type": "request_started", "step": {"turn": 0, "step": 0},
                    "model": "m", "prefix_digest": "d", "params_digest": "d"}}}),
            json!({"seq": 3, "session": "s1", "at": 10,
                "body": {"journal": {"type": "stream_delta", "step": {"turn": 0, "step": 0},
                    "block": 0, "delta": {"type": "text", "text": "x"}}}}),
            json!({"seq": 4, "session": "s1", "at": 100,
                "body": {"surface": {"type": "assistant_message", "step": {"turn": 0, "step": 0},
                    "content": [], "calls": [], "stop_reason": "end_turn", "source_deltas": []}}}),
            json!({"seq": 5, "session": "s1", "at": 100,
                "body": {"journal": {"type": "step_ended", "step": {"turn": 0, "step": 0}}}}),
        ] {
            let effects = app.update(frame(json!({
                "jsonrpc": "2.0",
                "method": "stream/event",
                "params": {"session": "s1", "event": event}
            })));
            assert!(effects.is_empty());
        }

        let stats = app.trace_stats();
        assert_eq!(stats.steps, 1);
        assert_eq!(
            stats.llm_ms, 100,
            "[RequestStarted.at, AssistantMessage.at] = [0, 100]"
        );
        assert_ne!(stats, crate::trace_stats::TraceStats::default());
    }

    // The switch chain (spec §5 (v2)): unsubscribe → resume → subscribe, one request at a
    // time, driven by the intent chain.
    #[test]
    fn switch_session_chains_unsubscribe_resume_subscribe() {
        let mut app = app();
        app.set_session(summary(None));
        app.ui_mut().subscribed = true;

        let effects = app.switch_session(SessionId::new("s2"));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::Unsubscribe { session })]
                    if session == &SessionId::new("s1")
            ),
            "{effects:?}"
        );
        perform(&mut app, &effects);

        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "unsubscribed", "session": "s1"}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::ResumeSession { session })]
                    if session == &SessionId::new("s2")
            ),
            "{effects:?}"
        );
        perform(&mut app, &effects);

        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "session_resumed",
                       "summary": summary_json("s2", "/w", 0, false), "repaired": []}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::Subscribe { session, from_seq: Seq(0) })]
                    if session == &SessionId::new("s2")
            ),
            "{effects:?}"
        );
        assert_eq!(app.session().unwrap().id, SessionId::new("s2"));
    }

    // Switching to the current session is a quiet no-op; switching while not subscribed
    // skips the unsubscribe.
    #[test]
    fn switch_session_edge_cases() {
        let mut app = app();
        app.set_session(summary(None));
        assert!(app.switch_session(SessionId::new("s1")).is_empty());

        let effects = app.switch_session(SessionId::new("s2"));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::ResumeSession { session })]
                    if session == &SessionId::new("s2")
            ),
            "not subscribed: resume directly: {effects:?}"
        );
    }

    // THE MODEL-SWITCH CHAIN (tui-crate.md §5.8): a session's model is fixed at its
    // start, so /model haiku is a NEW session — unsubscribe → session/create { cwd,
    // model: "haiku" } → subscribe, one request at a time — and the switch notice lands
    // in the NEW session's chat, after set_session installed (and reset) it.
    #[test]
    fn switch_model_chains_unsubscribe_create_subscribe_and_notices_in_the_new_chat() {
        let mut app = app_with_roster();
        app.set_session(summary(None)); // model "none"
        app.ui_mut().subscribed = true;

        let choice = app.models()[1].clone(); // haiku
        let effects = app.switch_model(&choice);
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::Unsubscribe { session })]
                    if session == &SessionId::new("s1")
            ),
            "watching: unsubscribe first: {effects:?}"
        );
        perform(&mut app, &effects);

        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "unsubscribed", "session": "s1"}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CreateSession { cwd, model, parent: None, forked_from: None })]
                    if cwd == "/w" && model == "haiku"
            ),
            "the chain creates with the PICKED model, not the default: {effects:?}"
        );
        perform(&mut app, &effects);

        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "session_created", "summary": {
                "id": "s2", "cwd": "/w", "model": "haiku",
                "created_at": 0, "updated_at": 0, "next_seq": 0, "closed": false,
                "parent": null, "forked_from": null,
                "last_turn": null, "last_step": null, "hidden": false}}
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::Subscribe { session, from_seq: Seq(0) })]
                    if session == &SessionId::new("s2")
            ),
            "the create reply chains the subscribe: {effects:?}"
        );
        assert_eq!(app.session().unwrap().id, SessionId::new("s2"));
        // The notice is in the NEW chat (the old one is gone with the old session).
        let notice = last_notice(&app);
        assert!(notice.contains("model haiku"), "{notice}");
        assert!(notice.contains("new session"), "{notice}");
        assert!(
            notice.contains("§5.8"),
            "the notice cites the spec: {notice}"
        );
    }

    // tui-crate.md §5.8: picking the choice the session already runs — by NAME or by
    // TAG — is a local notice, nothing on the wire; not watching skips the unsubscribe.
    #[test]
    fn switch_model_edge_cases() {
        // Already on, matched by name.
        let mut app = app_with_roster();
        let mut current = summary(None);
        current.model = "sonnet".to_string();
        app.set_session(current);
        let choice = app.models()[0].clone();
        assert!(app.switch_model(&choice).is_empty());
        assert!(last_notice(&app).contains("already on sonnet"));

        // Already on, matched by the model TAG (a resumed pre-roster session may hold it).
        let mut app = app_with_roster();
        let mut current = summary(None);
        current.model = "claude-sonnet-4-5".to_string();
        app.set_session(current);
        let choice = app.models()[0].clone();
        assert!(app.switch_model(&choice).is_empty());
        assert!(last_notice(&app).contains("already on sonnet"));

        // Not watching: create directly, with the picked model.
        let mut app = app_with_roster();
        app.set_session(summary(None));
        let choice = app.models()[2].clone(); // local
        let effects = app.switch_model(&choice);
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CreateSession { model, .. })] if model == "local"
            ),
            "{effects:?}"
        );
    }

    // A /model switch while a request is in flight is refused with the standard notice
    // (spec §3.1) — and nothing is stashed: the freed slot chains NO create.
    #[test]
    fn switch_model_while_in_flight_is_refused_and_stashes_nothing() {
        let mut app = app_with_roster();
        app.set_session(summary(None));
        let effects = app.submit_line("go".to_string());
        perform(&mut app, &effects); // turn/submit occupies the slot

        let choice = app.models()[1].clone();
        assert!(
            app.switch_model(&choice).is_empty(),
            "refused, nothing sent"
        );
        let notice = last_notice(&app);
        assert!(notice.contains("turn/submit"), "{notice}");
        assert!(notice.contains("§3.1"), "{notice}");

        // The reply frees the slot: NO model-switch request follows.
        let effects = app.update(turn_submitted(1, 0));
        assert!(effects.is_empty(), "no stashed chain fires: {effects:?}");
    }

    // The status bar's model resolution (tui-crate.md §5.8): roster name for a name or
    // tag match, the default's name for the "none" placeholder, the raw string for an
    // unmatched one, and the "none" placeholder (→ `no provider`) only when the roster
    // is empty.
    #[test]
    fn model_display_resolves_against_the_roster() {
        let mut app = app_with_roster();
        assert_eq!(app.model_display(), None, "no session yet");

        app.set_session(summary(None)); // model "none", roster present
        assert_eq!(
            app.model_display().as_deref(),
            Some("sonnet"),
            "the \"none\" placeholder displays the DEFAULT choice — what the server \
             will actually run"
        );

        let mut tagged = summary(None);
        tagged.model = "claude-haiku-4-5".to_string();
        app.set_session(tagged);
        assert_eq!(
            app.model_display().as_deref(),
            Some("haiku"),
            "a tag match displays the roster NAME"
        );

        let mut unmatched = summary(None);
        unmatched.model = "mystery".to_string();
        app.set_session(unmatched);
        assert_eq!(
            app.model_display().as_deref(),
            Some("mystery"),
            "an unmatched string displays raw"
        );

        let mut bare = app_with(Capabilities::v1_without_loop());
        bare.set_session(summary(None));
        assert_eq!(
            bare.model_display().as_deref(),
            Some(NO_MODEL),
            "an empty roster resolves to the placeholder — the ONLY `no provider` case"
        );
    }

    /// T10 Ruling D5 (spec §4.4): a resumed session may name a model the roster no longer
    /// contains, and the client renders the RAW string — the config can change between
    /// sessions, the log cannot, and substituting "unknown" would hide what the session
    /// actually ran under. Proven through the real `Response::SessionResumed` reply (not
    /// `App::set_session` directly), so the resumed-specific code path is what is pinned.
    #[test]
    fn a_resumed_session_naming_an_absent_model_renders_the_raw_string() {
        let mut app = app_with_roster();
        // No current session and not subscribed: `switch_session` issues `ResumeSession`
        // directly and chains `PendingIntent::SubscribeCurrent` (the same path
        // `switch_session_chains_unsubscribe_resume_subscribe` exercises from a session).
        let effects = app.switch_session(SessionId::new("s9"));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::ResumeSession { session })]
                    if session == &SessionId::new("s9")
            ),
            "{effects:?}"
        );
        perform(&mut app, &effects);

        let effects = app.update(frame(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {
                "type": "session_resumed",
                "summary": {
                    "id": "s9", "cwd": "/w", "model": "retired-model",
                    "created_at": 0, "updated_at": 0, "next_seq": 3, "closed": false,
                    "parent": null, "forked_from": null, "last_turn": null, "last_step": null,
                    "hidden": false
                },
                "repaired": []
            }
        })));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::Subscribe { .. })]
            ),
            "the resume reply chains the subscribe, same as any other resumed session: \
             {effects:?}"
        );
        assert_eq!(
            app.model_display().as_deref(),
            Some("retired-model"),
            "the raw string, not \"unknown\" or the roster default"
        );
    }

    // roster_index (tui-crate.md §5.8): names win over tags, tags match second, misses
    // are None.
    #[test]
    fn roster_index_matches_name_first_then_tag() {
        let models = roster();
        assert_eq!(roster_index(&models, "haiku"), Some(1));
        assert_eq!(roster_index(&models, "qwen3:8b"), Some(2));
        assert_eq!(roster_index(&models, "gpt-oss"), None);
        // A profile NAMED after another profile's tag resolves by name.
        let mut shadowed = roster();
        shadowed[2].name = "claude-haiku-4-5".to_string();
        assert_eq!(roster_index(&shadowed, "claude-haiku-4-5"), Some(2));
    }

    // The set_session reset preserves the composer draft (spec §5 (v2)): chat-first entry
    // means the user may be typing while session/create is in flight.
    #[test]
    fn set_session_preserves_the_composer_draft() {
        let mut app = app();
        for c in "draft".chars() {
            app.update(AppEvent::Key(KeyEvent::new(
                KeyCode::Char(c),
                KeyModifiers::NONE,
            )));
        }
        app.set_session(summary(None));
        assert_eq!(app.ui().editor.text(), "draft");
    }

    /// gateway-crate.md §9.1, §9.3: the `/export` loop's second page must ask `from_seq`
    /// derived from the events the FIRST page actually returned (the last one's `seq` + 1),
    /// never from `Response::Events::next_seq` — server-crate.md §5.5 defines that field as
    /// the session's log-tail Seq, not a pagination cursor, and reusing it here would
    /// silently skip every event beyond the first page whenever a session outgrows one. A
    /// full first page (500 — `issue_export`'s own page size) carries a deliberately WRONG
    /// `next_seq` standing in for "the log has far more events than this one page"; a loop
    /// that used it would ask for seq 99_999 next and silently drop 499 events. Also proves
    /// the finishing `Effect::WriteExportFile` carries the concatenation of both pages,
    /// correctly ordered, once the second (short) page ends the loop.
    #[test]
    fn export_pages_by_returned_events_not_by_next_seq() {
        fn filler_event(seq: u64) -> Event {
            Event {
                seq: Seq(seq),
                session: SessionId::new("s1"),
                at: Timestamp(0),
                body: EventBody::Journal(JournalEvent::TurnStarted {
                    turn: TurnId(0),
                    trigger: TurnTrigger::UserInput,
                }),
            }
        }

        let mut app = app();
        app.set_session(summary(None));

        let effects = app.issue_export(SessionId::new("s1"), "/does/not/matter.jsonl".to_string());
        assert_eq!(
            effects,
            vec![Effect::Send(Request::GetEvents {
                session: SessionId::new("s1"),
                from_seq: Seq(0),
                limit: 500,
                kinds: None,
            })]
        );
        let Effect::Send(request) = effects.into_iter().next().unwrap() else {
            unreachable!("just asserted this is a Send")
        };
        app.client_mut()
            .send(request)
            .expect("the slot is empty at the start of the test");

        let page_one: Vec<Event> = (0..500).map(filler_event).collect();
        let effects = app.update(frame(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "type": "events",
                "events": serde_json::to_value(&page_one).unwrap(),
                "next_seq": 99_999
            }
        })));
        assert_eq!(
            effects,
            vec![Effect::Send(Request::GetEvents {
                session: SessionId::new("s1"),
                from_seq: Seq(500),
                limit: 500,
                kinds: None,
            })],
            "page two must ask from_seq: 500 — derived from page one's last returned event \
             — never the bogus next_seq: 99999 it was handed"
        );
        let Effect::Send(request) = effects.into_iter().next().unwrap() else {
            unreachable!("just asserted this is a Send")
        };
        app.client_mut()
            .send(request)
            .expect("the slot freed when the first page's reply landed");

        let page_two: Vec<Event> = (500..503).map(filler_event).collect();
        let effects = app.update(frame(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": {
                "type": "events",
                "events": serde_json::to_value(&page_two).unwrap(),
                "next_seq": 99_999
            }
        })));
        assert_eq!(effects.len(), 1, "{effects:?}");
        match &effects[0] {
            Effect::WriteExportFile {
                path,
                contents,
                count,
            } => {
                assert_eq!(path, "/does/not/matter.jsonl");
                assert_eq!(*count, 503);
                let lines: Vec<&[u8]> = contents
                    .split(|&b| b == b'\n')
                    .filter(|l| !l.is_empty())
                    .collect();
                assert_eq!(lines.len(), 503, "both pages' events were written");
                for (i, line) in lines.iter().enumerate() {
                    let event: Event =
                        serde_json::from_slice(line).expect("line decodes as an Event");
                    assert_eq!(event.seq.0, i as u64, "seq must ascend from 0 with no gaps");
                }
            }
            other => panic!("expected WriteExportFile, got {other:?}"),
        }
    }

    // Fix 1 (review, 2026-08-23): `on_reply` used to return the export's own effect and
    // nothing else, even on the TERMINAL page — stranding a line queued while `/export`
    // ran, because the `queued_submit` drain below it never ran. The terminal
    // `Effect::WriteExportFile` owns no slot, so it must fall through to the same drain
    // every other reply gets; only an INTERMEDIATE page's `Effect::Send` still needs to
    // return alone (spec §3.1: at most one `Effect::Send` per returned `Vec`).
    #[test]
    fn a_line_queued_mid_export_is_sent_once_the_export_completes() {
        let mut app = app();
        app.set_session(summary(None));

        let effects = app.issue_export(SessionId::new("s1"), "/does/not/matter.jsonl".to_string());
        let Effect::Send(request) = effects.into_iter().next().expect("issue_export sends") else {
            unreachable!("issue_export always returns a Send while the slot is empty");
        };
        app.client_mut()
            .send(request)
            .expect("the slot is empty at the start of the test");

        // A line typed while the export's page is in flight queues instead of sending
        // (spec §3.1) and echoes once, at queue time (spec §5.6 (v2)).
        assert!(
            app.submit_line("queued during export".to_string())
                .is_empty(),
            "queued, not refused: the export's page occupies the slot"
        );
        assert_eq!(app.queued_submit(), Some("queued during export"));

        // The export's own (short, empty) page ends the loop.
        let effects = app.update(frame(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"type": "events", "events": [], "next_seq": 0}
        })));

        // Both the finishing write AND the queued line's dispatch land in the SAME `Vec` —
        // the write owns no slot, so there is nothing for the queued `turn/submit` to wait
        // on.
        assert_eq!(effects.len(), 2, "{effects:?}");
        assert!(
            matches!(&effects[0], Effect::WriteExportFile { count: 0, .. }),
            "the export's finishing write comes first: {effects:?}"
        );
        assert_eq!(
            submitted_text(&effects[1..]),
            "queued during export",
            "the queued line was dispatched once the export's own loop released the slot"
        );
        assert!(
            app.queued_submit().is_none(),
            "the slot is drained, not left stranded behind a page that will never reply \
             again"
        );
    }

    // The other half of Fix 1's constraint: an INTERMEDIATE page's `Effect::Send` still
    // owns the slot for the next round trip, so it must return ALONE — a queued line stays
    // queued rather than being drained early into a second `Effect::Send` the single
    // in-flight slot (tui-crate.md §3.1) forbids.
    #[test]
    fn a_line_queued_mid_export_stays_queued_across_an_intermediate_page() {
        fn filler_event(seq: u64) -> Event {
            Event {
                seq: Seq(seq),
                session: SessionId::new("s1"),
                at: Timestamp(0),
                body: EventBody::Journal(JournalEvent::TurnStarted {
                    turn: TurnId(0),
                    trigger: TurnTrigger::UserInput,
                }),
            }
        }

        let mut app = app();
        app.set_session(summary(None));

        let effects = app.issue_export(SessionId::new("s1"), "/does/not/matter.jsonl".to_string());
        let Effect::Send(request) = effects.into_iter().next().expect("issue_export sends") else {
            unreachable!("issue_export always returns a Send while the slot is empty");
        };
        app.client_mut()
            .send(request)
            .expect("the slot is empty at the start of the test");

        assert!(
            app.submit_line("queued during export".to_string())
                .is_empty()
        );
        assert_eq!(app.queued_submit(), Some("queued during export"));

        // A FULL page (500 — `issue_export`'s own page size) does not end the loop.
        let page_one: Vec<Event> = (0..500).map(filler_event).collect();
        let effects = app.update(frame(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "type": "events",
                "events": serde_json::to_value(&page_one).unwrap(),
                "next_seq": 500
            }
        })));

        assert_eq!(
            effects,
            vec![Effect::Send(Request::GetEvents {
                session: SessionId::new("s1"),
                from_seq: Seq(500),
                limit: 500,
                kinds: None,
            })],
            "the intermediate page's Send must return alone: {effects:?}"
        );
        assert_eq!(
            app.queued_submit(),
            Some("queued during export"),
            "still queued — the slot is occupied by the export's next page, not free"
        );
    }

    /// A `Write` that always fails — unlike the `Vec<u8>` writer every other test in this
    /// module uses, which can never error, this stands in for a real socket whose write
    /// syscall fails (a broken pipe, a peer that stopped reading). Fix 3 (review,
    /// 2026-08-23).
    struct FailingWriter;
    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "simulated send failure",
            ))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    // Fix 3, send-failure path (review, 2026-08-23): `issue_export` stashes `self.export`
    // as soon as `update` DECIDES to send a page — before `perform_effects` actually
    // attempts the write. A failed write must not leave that stash behind as a zombie: the
    // reply that would advance or finish the loop can now never arrive, and
    // `Response::Events` handling trusts `self.export.is_some()` alone to mean "the single
    // in-flight slot holds this export's own page" (tui-crate.md §3.1).
    #[test]
    fn a_failed_send_while_exporting_clears_the_zombie_state() {
        let mut app = App::new(
            Client::new(FailingWriter),
            connected(Capabilities::v1_without_loop()),
            Box::new(FixedClock(1_700_000_000_000)),
            "/w".to_string(),
            Vec::new(),
        );
        app.set_session(summary(None));

        let effects = app.issue_export(SessionId::new("s1"), "/does/not/matter.jsonl".to_string());
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::GetEvents { .. })]
            ),
            "{effects:?}"
        );
        assert!(
            app.export.is_some(),
            "stashed speculatively the moment `update` decided to send — unchanged by \
             this fix, see `App::abandon_export`'s doc"
        );

        // `perform_effects` is where the write is actually attempted; here it fails.
        let control = crate::perform_effects(&mut app, effects);
        assert_eq!(control, crate::LoopControl::Continue);
        assert!(
            app.client_mut().in_flight().is_none(),
            "a failed write must not fill the slot (client.rs's own invariant)"
        );
        assert!(
            app.export.is_none(),
            "the zombie must not survive a failed send — a later, unrelated \
             Response::Events would otherwise be mistaken for this export's own page"
        );
    }

    // Fix 3, mid-export session switch (review, 2026-08-23): `set_session` used to clear
    // `queued_submit`/`fallback_say`/... but not `export`. A zombie export (however one
    // arises — the test above proves one path) must not survive a switch and hijack the
    // NEW session's replies.
    #[test]
    fn set_session_clears_a_zombie_export_so_the_new_sessions_replies_are_not_hijacked() {
        let mut app = app();
        app.set_session(summary(None)); // session "s1"

        // Simulate the zombie directly: the export started against "s1" and, for whatever
        // reason (a failed send, proven above), is still `Some` with the slot empty.
        let _ = app.issue_export(SessionId::new("s1"), "/does/not/matter.jsonl".to_string());
        assert!(app.export.is_some());

        app.set_session(summary_in("s2", "/w", None));
        assert!(
            app.export.is_none(),
            "a session switch must not leave the OLD session's export hijacking the NEW \
             session's replies"
        );

        // Proof, not just an internal-state assertion: a reply shaped like `/log`'s now
        // reaches the chat as inspector output (`Response::Events`'s `None` arm) instead of
        // being folded into a `self.export` that no longer belongs to "s2".
        let event = Event {
            seq: Seq(0),
            session: SessionId::new("s2"),
            at: Timestamp(0),
            body: EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(0),
                trigger: TurnTrigger::UserInput,
            }),
        };
        let effects = app.issue_request(Request::GetEvents {
            session: SessionId::new("s2"),
            from_seq: Seq(0),
            limit: 50,
            kinds: None,
        });
        assert!(matches!(
            effects.as_slice(),
            [Effect::Send(Request::GetEvents { .. })]
        ));
        perform(&mut app, &effects);
        app.update(frame(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "type": "events",
                "events": serde_json::to_value(std::slice::from_ref(&event)).unwrap(),
                "next_seq": 1
            }
        })));
        assert!(
            app.chat()
                .items()
                .iter()
                .any(|i| matches!(i, ChatItem::RawEvent(e) if e.seq.0 == event.seq.0)),
            "the reply reached the chat as inspector output, proving self.export was None \
             (not hijacked into a nonexistent export's buffer): {:?}",
            app.chat().items()
        );
        assert!(app.export.is_none());
    }

    // compaction-plan.md Task 13: `Response::Compacted` renders `outcome`'s sentence as a
    // chat notice — the wiring proof; `render::compaction_outcome_sentence_matches_the_web_
    // client_verbatim` (`render.rs`) is the exhaustive per-variant wording proof.
    #[test]
    fn response_compacted_pushes_the_outcome_sentence_as_a_notice() {
        let mut app = app();
        app.on_response(Response::Compacted {
            session: SessionId::new("s1"),
            outcome: CompactionOutcome::NothingToDo,
        });
        assert!(
            matches!(app.chat().last(), Some(ChatItem::Notice(t)) if t == "nothing to compact"),
            "{:?}",
            app.chat().last()
        );
    }

    #[test]
    fn response_compacted_names_the_strategy_and_shadow_count_when_a_pass_ran() {
        let mut app = app();
        app.on_response(Response::Compacted {
            session: SessionId::new("s1"),
            outcome: CompactionOutcome::Compacted {
                strategy: CompactionStrategy::Prune,
                range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 2)).unwrap(),
                shadows: vec![Seq(3), Seq(4)],
                tokens_before: None,
                tokens_after: None,
            },
        });
        assert!(
            matches!(
                app.chat().last(),
                Some(ChatItem::Notice(t)) if t == "compacted (prune): 2 shadows appended"
            ),
            "{:?}",
            app.chat().last()
        );
    }

    #[test]
    fn response_compacted_names_the_reason_when_unavailable() {
        let mut app = app();
        app.on_response(Response::Compacted {
            session: SessionId::new("s1"),
            outcome: CompactionOutcome::Unavailable {
                reason: CompactionUnavailable::NoContextWindow,
            },
        });
        assert!(
            matches!(
                app.chat().last(),
                Some(ChatItem::Notice(t))
                    if t == "compaction unavailable: this model has no configured context \
                             window, so compaction cannot measure a budget"
            ),
            "{:?}",
            app.chat().last()
        );
    }
}
