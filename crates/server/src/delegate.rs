//! `server::delegate::TurnDelegate` — the [`Delegate`] implementation (subagents-plan.md Task
//! 8, docs/design/subagents.md §8.4(c)-(e)). `core` defines the `Delegate` seam; this is the
//! ONE place `server` runs a child session's turn, on the SAME thread as the parent's, over the
//! SAME turn-scoped shares `StoreSink` already threads through `dispatch_submit_turn` — no
//! second `rusqlite::Connection`, no second OS thread, and no shared-mutable-state wrapper of
//! the kind a second thread would need (subagents.md §2.2, §3.2, Global Constraints 2/3).
//!
//! Built inside `dispatch_submit_turn`, beside `LiveControls`/`ChannelApprover`, and living only
//! for that stack frame — every `Rc` clone it holds dies with the block, which is what keeps
//! `unwrap_turn_share`'s `Rc::try_unwrap` (at the bottom of `dispatch_submit_turn`) total.
//!
//! **Task 9 landed (subagents.md §9):** the child's `Agent` is wired with
//! `crate::controls::DelegatedControls`, not `NoControls`, on a controls-bearing server — the
//! SAME shared `ControlInbox` the parent's own `LiveControls`/`ChannelApprover` poll, so
//! `initialize`/`stream/subscribe` keep being served at the child's own step boundaries, and a
//! mid-child `turn/interrupt`/`turn/steer` is re-latched onto the parent rather than acted on by
//! the child (`DelegatedControls`'s own doc, `crates/server/src/controls.rs`, has the full
//! table). A bare `Server` — no `ControlInbox` to share — still gets `NoControls`, unchanged.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::Sender;

use hephaestus_core::{
    Agent, Delegate, DelegateRefusal, DelegateRequest, DelegateResult, EventSink,
};
use hephaestus_events::{
    ChildOutcome, ContentBlock, ModelContext, NodeBody, ParentLink, PermissionMode, SessionId,
    TurnEndReason, TurnId, TurnTrigger,
};
use hephaestus_protocol::ServerMessage;

use crate::dispatch::{AgentIngredients, Connections, ServerCompactionHooks, StoreSink};
use crate::store::{SessionStore, StoreError};
use crate::subscriptions::Subscriptions;

/// permission-modes-plan.md Task 7 (spec §4.3 Ruling P5, §9's subagents row,
/// subagents.md §5.3): a child's policy stack, built once here so [`TurnDelegate::run`] and
/// [`ChannelTurnDelegate::run`] cannot drift apart the way two independent copies of the same
/// four-line wrap could. `NoAsk` is outermost, always (subagents.md §5.3 — nothing behind it may
/// reach an `Approver`); `ModePolicy` sits directly inside it, ahead of whatever `inner`
/// (`AgentIngredients::build`'s own bare policy — `AllowlistPolicy::v1()` in production, with NO
/// `PinningPolicy` layer: that wrap is applied only in `dispatch_submit_turn_inline`'s own
/// top-level-turn code, off dispatch-thread-only MCP state a child's `build()` call never sees,
/// so a child's pin store is simply absent today, unchanged by this task) would otherwise have
/// allowed — so a `Plan`-mode parent's child denies `write` exactly as `wrap_mode_policy`
/// (`dispatch.rs`) does for a top-level turn, one level further out because a child ALSO needs
/// `NoAsk`. `mode` is the PARENT turn's CAPTURED mode (`dispatch_submit_turn`'s own read, Task 6
/// item 3), never a live re-read of the session's folded mode — see
/// [`TurnDelegate::parent_mode`]'s own doc for why a live read would break turn-scoped
/// immutability through the one door §7.1 does not watch.
///
/// **webfetch-plan.md Task 11 (webfetch.md §6.5) changes one clause of that, and only one:** a
/// child's pin store is still absent for MCP (the child-MCP finding is filed, not fixed here), but
/// `LiveIngredients::build` now returns `AllowlistPolicy::v1()` carrying the READ-ONLY host
/// approvals whenever a pin store is open, so a child's `webfetch` of an approved host is `Allow`
/// and any other is an `Ask` that this `NoAsk` turns into a `Deny` carrying the summary verbatim
/// — approved hosts only, never a prompt. No `PinningPolicy` is needed for that and none is
/// added: `NoAsk` never reaches an approver, so no `AllowAlways` can happen in a child, and
/// `NoAsk::remember` is a no-op, so nothing a child does can pin a host. A `Plan`-mode parent's
/// child gets §6.5's Plan text through `ModePolicy` exactly as a top-level turn does.
///
/// The plan's own Task 7 text names only `TurnDelegate` — written before concurrent-turns-plan.md
/// Task 3 added `ChannelTurnDelegate` as a second, independent delegate for a threaded turn's
/// blocking child. Both types build a child's policy stack today, so both call this one function
/// rather than the plan's literal file list, which would leave the threaded path's child
/// uninherited — the naming gap is a byproduct of task ordering, not a scope decision to
/// reinterpret.
///
/// **`pub(crate)` as of concurrent-turns-plan.md Task 9 (bug fix), for a THIRD caller neither
/// delegate covers: a DETACHED background child.** A blocking child's `Agent` is built by one of
/// the two delegates above, which is why this wrap used to be private to this module. A detached
/// child's is not built here at all — `TurnDelegate::detach`/`ChannelTurnDelegate::detach` send
/// `StoreOp::StartChildTurn`, and dispatch starts that child's first turn through the ORDINARY
/// `Server::dispatch_submit_turn` path (that arm's own doc), whose policy stack was
/// `wrap_mode_policy`'s — `ModePolicy` only, **no `NoAsk`**. A detached child's approval-needing
/// call therefore reached `orchestrator::gate`'s `Ask` arm, which appends `ApprovalRequested` and
/// blocks on the turn thread's `ThreadedApprover` for the full 30-minute `APPROVAL_TIMEOUT`,
/// broadcasting an `ApprovalRequest` no operator ever asked to see — exactly the unattended
/// escalation subagents.md §5.3 rules out, and it made no distinction between a blocking and a
/// detached child. `crate::dispatch::wrap_session_policy` now routes a child session (one whose
/// `SessionSummary::parent` is `Some`) to THIS function on both the inline and the threaded
/// submit paths, so all three of a child's policy stacks are minted by one call site.
pub(crate) fn wrap_child_mode_policy(
    mode: PermissionMode,
    inner: Box<dyn hephaestus_core::Policy>,
) -> Box<dyn hephaestus_core::Policy> {
    let mode_wrapped: Box<dyn hephaestus_core::Policy> =
        Box::new(hephaestus_core::ModePolicy::new(mode, inner));
    Box::new(hephaestus_core::policy::NoAsk::new(mode_wrapped))
}

/// What is left out of a CHILD session's tool list — the one function every place a child's tools
/// are cut calls, so the `Preamble` a child is authored with and the tools its `Agent` can run
/// cannot disagree (subagents.md §6.1's removal by absence: a tool the child was never advertised
/// is not a tool it can call, so no second runtime check exists for it to trip).
///
/// **`ask_user` is always removed (the T3a brief).** A child cannot reach a human (subagents.md
/// §5.3: its policy is `NoAsk`, its approver `DenyingApprover`), and a question is a prompt like
/// an approval — offering the tool would invite the model to ask something nobody can answer. The
/// parent, which can, is the one that asks. **`task` is removed when `strip_task` is set** — the
/// child would itself sit at `max_depth` (subagents.md §6.1).
///
/// Called by [`TurnDelegate::begin`]'s `Preamble` and [`TurnDelegate::run`]'s `Agent` tools,
/// [`ChannelTurnDelegate::run`]'s, `Server::handle_begin_child`'s `Preamble` (the threaded
/// parent's blocking child and every detached child) and the detached child's own first turn
/// (`Server::spawn_turn_thread`, `dispatch_submit_turn_inline`).
pub(crate) fn child_tools(tools: &mut Vec<Box<dyn hephaestus_core::Tool>>, strip_task: bool) {
    tools.retain(|tool| {
        tool.name() != hephaestus_core::ASK_USER_TOOL_NAME
            && !(strip_task && tool.name() == hephaestus_core::config::TASK_TOOL_NAME)
    });
}

/// concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.2, Global Constraint 16): both
/// [`TurnDelegate::detach`] and [`ChannelTurnDelegate::detach`] call this one function rather
/// than each sending `StoreOp::StartChildTurn` independently, for the same reason
/// [`wrap_child_mode_policy`] above is shared — a background child's ONE start mechanism must
/// stay ONE mechanism, not two copies that could drift. Fire-and-forget
/// (`StoreOp::StartChildTurn`'s own doc): the only failure this can report is the send itself
/// failing — dispatch is gone — never a refusal FROM dispatch, since nothing here waits for one.
fn send_start_child_turn(
    ops: &Sender<crate::controls::Inbound>,
    child: SessionId,
    brief: Vec<ContentBlock>,
) -> Result<(), DelegateRefusal> {
    let (reply_tx, _replies) = std::sync::mpsc::channel();
    let sent = ops.send(crate::controls::Inbound::Store(
        crate::turnsink::StoreOp::StartChildTurn { child, brief },
        reply_tx,
    ));
    if sent.is_err() {
        return Err(DelegateRefusal::Storage {
            detail: "the append server's reply channel closed before answering \
                     StoreOp::StartChildTurn"
                .to_string(),
        });
    }
    Ok(())
}

/// The `Delegate` impl over one turn's shares (subagents.md §8.4(c)). See the module doc for
/// the Task 9 stub this type currently carries.
pub(crate) struct TurnDelegate<'a, 'b> {
    /// The SAME turn-scoped store share `StoreSink` (the parent's) holds — see plan Task 5.
    store: Rc<RefCell<SessionStore>>,
    /// The SAME turn-scoped subscriptions share.
    subs: Rc<RefCell<Subscriptions>>,
    /// The SAME turn-scoped connections share.
    connections: Rc<RefCell<Connections>>,
    /// The SAME turn-scoped emit share (plan Task 7) — a second consumer of the identical
    /// `Rc<RefCell<&mut dyn FnMut(ServerMessage)>>` `StoreSink`'s own clone already holds.
    /// Its own lifetime parameter, `'a` — kept SEPARATE from `ingredients`/`clock`'s `'b` below
    /// (rather than one shared parameter): `Rc<RefCell<&'a mut dyn FnMut(_)>>` is INVARIANT over
    /// `'a` (interior mutability fixes it exactly, unlike an ordinary `&'a mut` which could
    /// still shrink), while `ingredients`/`clock` are shared reborrows of `Server` fields with a
    /// wholly unrelated lifetime (the caller's `&mut self`, not the caller's `emit` parameter) —
    /// unifying the two under one parameter would force the compiler to prove the two unrelated
    /// lifetimes equal, which nothing in `dispatch_submit_turn`'s signature establishes.
    emit: Rc<RefCell<&'a mut dyn FnMut(ServerMessage)>>,
    /// An owned clone of `Server::local_writer` — the same value `StoreSink::new` takes, for the
    /// same reason (`StoreSink`'s own doc: unlike the four shares above, this one never changes
    /// for the life of one turn).
    local_writer: Option<Sender<ServerMessage>>,
    /// A shared reborrow of `Server::ingredients` — this type's one route to `catalog()`,
    /// `build()`, `mcp()` and `subagents()`, exactly as `dispatch_submit_turn` itself reaches
    /// them. `'b`, not `'a` — see `emit`'s own doc above.
    ingredients: &'b dyn AgentIngredients,
    /// A shared reborrow of `Server::clock` — the SAME clock the parent's own `Agent` reads
    /// `now()` through. `'b`, not `'a` — see `emit`'s own doc above.
    clock: &'b dyn hephaestus_core::Clock,
    /// The injected home directory (`Server::home_dir`), threaded into
    /// `crate::dispatch::build_system_prompt` for the child's `Preamble` exactly as
    /// `finish_create_session` threads it for a top-level session.
    home_dir: Option<PathBuf>,
    /// The session that owns this turn — `TurnDelegate`'s OWN authoritative parent id.
    /// `DelegateRequest::parent` is a `core`-side placeholder (`SessionId::new("")`,
    /// `crates/core/src/dispatch.rs`'s own doc on `run_delegated`'s `req` construction) that
    /// this type deliberately never reads; this field is the real one.
    parent: SessionId,
    /// `[subagents]`'s limits for this build, read once via `AgentIngredients::subagents()` at
    /// construction.
    cfg: hephaestus_core::ingredients::SubagentConfig,
    /// How many children THIS turn has already spawned (subagents.md §6.2's cumulative budget).
    spawned: u32,
    /// How many `background: true` children THIS turn has already had [`Delegate::begin`]
    /// accept (concurrent-turns-plan.md Task 9, concurrent-turns.md §6.5). Incremented in
    /// `begin`, never decremented — a `TurnDelegate` lives only for the one parent turn that
    /// built it (this module's own doc), which is strictly shorter than a detached child's own
    /// lifetime (concurrent-turns.md §6.4: the parent's turn can end while a child keeps
    /// running), so nothing on this side of the seam is ever notified when a background child
    /// SETTLES — only dispatch's own registry (`crate::dispatch::Server::turns`, reached solely
    /// through the `ops` channel, never borrowed directly here) knows that. Monotonic-per-turn
    /// is therefore not an approximation of "how many are live right now"; it is the honest
    /// question this field can actually answer: "how many has THIS turn's own model already
    /// started without waiting for one to come back", which is exactly what `max_concurrent_
    /// children` bounds (§6.5's own rationale: a burst within one turn, not a live census). A
    /// model that wants more must let its turn end and be woken by a settlement (§6.3), which
    /// hands the NEXT turn a fresh `TurnDelegate` and this counter reset to zero.
    running_background: u32,
    /// Every child `begin` has created so far this turn, paired with the depth it was authored
    /// at — `run`'s own lookup for whether to strip `task` from that child's `Agent` tools too
    /// (mirroring the removal `begin` already applied to its `Preamble`). A `Vec`, not a
    /// `BTreeMap`: `spawned` is capped at `max_children_per_turn` (five, by default —
    /// `hephaestus_core::config::SUBAGENT_MAX_CHILDREN_PER_TURN`), so a linear scan over at most
    /// a handful of entries costs nothing, and `SessionId` does not implement `Ord`.
    child_depths: Vec<(SessionId, u32)>,
    /// The parent's shared control inbox, when this server is controls-bearing — `None` on a
    /// bare `Server` (`Server::new`/`with_ingredients`), which never has one to share in the
    /// first place (`dispatch_submit_turn`'s own `self.controls.take().map` mirrors this
    /// exactly: `shared` is `None` there too). Cloned once, at construction, from the SAME
    /// `Rc<RefCell<ControlInbox>>` `LiveControls`/`ChannelApprover` hold for the parent's own
    /// turn; `run` clones it again into a [`crate::controls::DelegatedControls`] for the
    /// child's `Agent` (subagents-plan.md Task 9, subagents.md §9).
    controls: Option<Rc<RefCell<crate::controls::ControlInbox>>>,
    /// permission-modes-plan.md Task 7 (spec §7.1, §9's subagents row; review 1 finding M4): the
    /// PARENT turn's own CAPTURED mode — the exact value `dispatch_submit_turn` read once at its
    /// own top (Task 6 item 3) and handed down through `dispatch_submit_turn_inline` to this
    /// type's constructor, never a fresh read of the parent session's folded mode taken here or
    /// in `run`. A live re-read would let a mid-turn `session/setMode` reach a child spawned
    /// later in the SAME turn — turn-scoped immutability (Global Constraint 17) broken through
    /// the one door §7.1 does not watch, since a child's `Agent` is built fresh inside this
    /// turn's own tool call, after any such `setMode` could have appended. Consumed by
    /// [`wrap_child_mode_policy`] in `run`; a child never appends its own
    /// `PermissionModeChanged` and has no `session/setMode` path of its own (spec §13.1 Q5), so
    /// this field is the ONLY route the mode reaches a child at all.
    parent_mode: PermissionMode,
    /// concurrent-turns-plan.md Task 8: a clone of `Server::inbound_sender()`, captured by
    /// `dispatch_submit_turn_inline` BEFORE its own `std::mem::replace(&mut self.controls, ..)`
    /// dance (that function's own doc) — `ControlInbox::new` mints a FRESH `InboundChannel` each
    /// time it is called, so a sender read AFTER that swap would clone the throwaway placeholder
    /// inbox's own channel, not the `Server`'s real, persistent one `next_inbound()`/
    /// `dispatch_loop` actually drain. [`TurnDelegate::detach`] sends `StoreOp::StartChildTurn`
    /// on this — the SAME channel [`ChannelTurnDelegate`]'s own `ops` field already is for the
    /// threaded path, so both delegates reach dispatch through one mechanism (Global
    /// Constraint 16).
    ops: Sender<crate::controls::Inbound>,
}

impl<'a, 'b> TurnDelegate<'a, 'b> {
    /// Built inside `dispatch_submit_turn`, beside `LiveControls`/`ChannelApprover` — see the
    /// module doc.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        store: Rc<RefCell<SessionStore>>,
        subs: Rc<RefCell<Subscriptions>>,
        connections: Rc<RefCell<Connections>>,
        emit: Rc<RefCell<&'a mut dyn FnMut(ServerMessage)>>,
        local_writer: Option<Sender<ServerMessage>>,
        ingredients: &'b dyn AgentIngredients,
        clock: &'b dyn hephaestus_core::Clock,
        home_dir: Option<PathBuf>,
        parent: SessionId,
        controls: Option<Rc<RefCell<crate::controls::ControlInbox>>>,
        parent_mode: PermissionMode,
        ops: Sender<crate::controls::Inbound>,
    ) -> Self {
        let cfg = ingredients.subagents();
        TurnDelegate {
            store,
            subs,
            connections,
            emit,
            local_writer,
            ingredients,
            clock,
            home_dir,
            parent,
            cfg,
            spawned: 0,
            running_background: 0,
            child_depths: Vec::new(),
            controls,
            parent_mode,
            ops,
        }
    }

    /// Walks `session`'s `.parent` chain upward, counting links — subagents.md §6.1's
    /// mechanism, opencode's own (the plan's own citation): a session with no parent link has
    /// depth 0, its own child would sit at depth 1, and so on. Used both for the PARENT's
    /// current depth (`begin`, so the child-to-be's depth is `parent_depth + 1`) and, given a
    /// child directly, for that child's OWN depth (`run`, recomputed rather than trusted from a
    /// stale cache — though `run`'s own caller only ever asks about a child `begin` created a
    /// moment earlier in the same turn).
    fn ancestor_depth(&self, session: &SessionId) -> Result<u32, StoreError> {
        let mut depth = 0u32;
        let mut cursor = self.store.borrow().session_summary(session)?.parent;
        while let Some(link) = cursor {
            depth += 1;
            cursor = self.store.borrow().session_summary(&link.session)?.parent;
        }
        Ok(depth)
    }
}

impl Delegate for TurnDelegate<'_, '_> {
    /// subagents.md §8.4(c)'s six steps, in order — see this method's own inline comments for
    /// each.
    fn begin(&mut self, req: &DelegateRequest) -> Result<SessionId, DelegateRefusal> {
        let parent_summary = self
            .store
            .borrow()
            .session_summary(&self.parent)
            .map_err(|e| DelegateRefusal::Storage {
                detail: e.to_string(),
            })?;

        // 1. Depth (subagents.md §6.1): the PARENT's own depth, walked fresh, plus one.
        let parent_depth =
            self.ancestor_depth(&self.parent)
                .map_err(|e| DelegateRefusal::Storage {
                    detail: e.to_string(),
                })?;
        let child_depth = parent_depth + 1;
        if child_depth > self.cfg.max_depth {
            return Err(DelegateRefusal::DepthExceeded {
                depth: child_depth,
                max: self.cfg.max_depth,
            });
        }

        // 2. Budget (subagents.md §6.2): cumulative across this whole turn, never concurrent —
        // subagents.md §2.2 makes concurrent children structurally impossible in the first
        // place.
        if self.spawned >= self.cfg.max_children_per_turn {
            return Err(DelegateRefusal::BudgetExceeded {
                spawned: self.spawned,
                max: self.cfg.max_children_per_turn,
            });
        }

        // 2b. Concurrency (concurrent-turns-plan.md Task 9, concurrent-turns.md §6.5): only
        // meaningful for `background: true` — a blocking child never overlaps with anything
        // else this turn does (subagents.md §2.2), so the bound is vacuous for it. Checked
        // HERE, in `begin`, so a refused background call appends no `ChildSpawned` and never
        // reaches `detach` — `DelegateRefusal::ConcurrencyExceeded`'s own doc, `StoreOp::
        // StartChildTurn`'s own doc ("detach never has to re-derive a bound").
        if req.background && self.running_background >= self.cfg.max_concurrent_children {
            return Err(DelegateRefusal::ConcurrencyExceeded {
                running: self.running_background,
                max: self.cfg.max_concurrent_children,
            });
        }

        // 3. Resolve the model. `req.model: None` means "inherit the parent's" (subagents.md
        // §4.3). `AgentIngredients::build`'s ONLY fallible step is `core::resolve_profile`
        // (`core::ingredients::build_agent_parts`'s own body: `resolve_profile(cfg, model)?` is
        // its first line, and nothing after it can fail) — so an `Err` here IS
        // `resolve_profile`'s own already-actionable string, carried verbatim, exactly as
        // subagents.md §8.4(c) step 3 asks. `TurnDelegate` holds no `&AgentConfig` of its own to
        // call `resolve_profile` directly — only `&dyn AgentIngredients`, which exposes no such
        // accessor — so `build` is the seam this validates the model THROUGH. The parts this
        // call constructs are discarded; `run` (below) builds the child's real `Agent` parts
        // fresh, once the child session actually exists — construction is lazy and local
        // (`build_agent_parts`'s own doc: no network call happens here), so validating twice
        // costs an extra `Provider`/`Policy` allocation, not an extra syscall.
        let model = req
            .model
            .clone()
            .unwrap_or_else(|| parent_summary.model.clone());
        let cwd = PathBuf::from(&parent_summary.cwd);
        if let Err(detail) = self.ingredients.build(&cwd, &model) {
            return Err(DelegateRefusal::UnknownModel { detail });
        }

        // 4. Create the child session, linked to the PARENT `Seq` that will hold
        // `ChildSpawned`. `parent_summary.next_seq`, read above before any append this method
        // performs, IS that `Seq`: nothing else appends to the PARENT's log between here and
        // `core::dispatch::run_delegated`'s own `sink.append(ChildSpawned)`, which runs
        // immediately after this method returns (`crates/core/src/dispatch.rs`'s own doc on
        // `run_delegated`'s step 2).
        let at = parent_summary.next_seq;
        let (child, _child_seq) = self
            .store
            .borrow_mut()
            .create_session(
                &parent_summary.cwd,
                &model,
                Some(ParentLink {
                    session: self.parent.clone(),
                    at,
                }),
                None,
            )
            .map_err(|e| DelegateRefusal::Storage {
                detail: e.to_string(),
            })?;

        // 5. Author the child's `Preamble` — the SAME `catalog()` + `author_preamble` path
        // `finish_create_session` uses for a top-level session (Global Constraint 24), with
        // `task` removed when this child would itself sit AT `max_depth` — enforcement by
        // absence (subagents.md §6.1), not a second runtime check this child could trip if it
        // somehow still tried to call a tool it was never advertised.
        let mut tools = self.ingredients.catalog();
        child_tools(&mut tools, child_depth >= self.cfg.max_depth);
        let prompt = crate::dispatch::build_system_prompt(&cwd, self.home_dir.as_deref(), &tools);
        let preamble_result = {
            let mut sink = StoreSink::new(
                Rc::clone(&self.store),
                Rc::clone(&self.subs),
                Rc::clone(&self.connections),
                self.local_writer.clone(),
                Rc::clone(&self.emit),
                child.clone(),
            );
            hephaestus_core::author_preamble(&mut sink, self.clock, prompt, &tools)
        };
        if let Err(e) = preamble_result {
            return Err(DelegateRefusal::Storage {
                detail: e.to_string(),
            });
        }

        // 6.
        self.spawned += 1;
        if req.background {
            self.running_background += 1;
        }
        self.child_depths.push((child.clone(), child_depth));
        Ok(child)
    }

    /// concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.2): sends `StoreOp::
    /// StartChildTurn` on this turn's own `ops` — the SAME persistent channel
    /// `Server::inbound_sender()` hands out, captured by `dispatch_submit_turn_inline` before its
    /// own `std::mem::replace` dance (`ops`'s own field doc). `child` must already exist — this
    /// only starts its first turn, through `Server::dispatch_submit_turn`, the identical entry
    /// point an ordinary `turn/submit` reaches (Constraint 16: no second spawn path).
    fn detach(
        &mut self,
        child: &SessionId,
        brief: Vec<ContentBlock>,
    ) -> Result<(), DelegateRefusal> {
        send_start_child_turn(&self.ops, child.clone(), brief)
    }

    /// subagents.md §8.4(c): builds the child's `Agent` — every setter the parent's own gets
    /// (see the module doc for the one stub, `DelegatedControls`) — and runs its one turn to
    /// completion, synchronously. TOTAL, per this trait's own contract: every failure below
    /// becomes a `ChildOutcome::Failed` carrying an explanatory `final_message`, never a panic
    /// and never a value this function does not return.
    fn run(&mut self, child: &SessionId, brief: Vec<ContentBlock>) -> DelegateResult {
        let summary = match self.store.borrow().session_summary(child) {
            Ok(summary) => summary,
            Err(e) => {
                return DelegateResult {
                    outcome: ChildOutcome::Failed,
                    final_message: format!("could not load the child session: {e}"),
                };
            }
        };
        let cwd = PathBuf::from(&summary.cwd);
        // The child's REAL `Agent` parts, built fresh through the identical `ingredients.build`
        // path the parent's own construction uses (subagents.md §8.4(c)'s "every setter the
        // parent gets" bullet, compaction.md §8.4 item 1): `cfg.context_window` populated, never
        // hand-rolled — see the module doc.
        let (providers, mut tools, policy, _approver, mut cfg) =
            match self.ingredients.build(&cwd, &summary.model) {
                Ok(parts) => parts,
                Err(detail) => {
                    return DelegateResult {
                        outcome: ChildOutcome::Failed,
                        final_message: format!("could not build the child's agent: {detail}"),
                    };
                }
            };
        cfg.eviction_dir = crate::dispatch::session_eviction_dir(&cfg.eviction_dir, child);

        // The SAME depth `begin` authored this child's `Preamble` at — recorded there, since
        // `run`'s own contract (never an `Err`) leaves no honest place to report a second,
        // fallible re-derivation failing. `unwrap_or(0)` only matters if `run` were ever called
        // for a `child` `begin` never created, which `core::dispatch::run_delegated`'s own
        // sequencing (`begin` then, on `Ok`, `run`) never does.
        let child_depth = self
            .child_depths
            .iter()
            .find(|(id, _)| id == child)
            .map(|(_, depth)| *depth)
            .unwrap_or(0);
        child_tools(&mut tools, child_depth >= self.cfg.max_depth);

        // subagents.md §5.2/§12.1: every call the child's policy would have asked an operator
        // about collapses to a `Deny` carrying the summary — nobody can be asked on behalf of a
        // child session. `NoAsk` wraps whatever `build` returned; `remember` is an explicit
        // no-op on `NoAsk` itself, so no pin a child earns can widen what the parent (or a
        // sibling) gets unattended next time (`hephaestus_core::policy::NoAsk`'s own doc).
        //
        // permission-modes-plan.md Task 7 (spec §4.3 Ruling P5, §9's subagents row): the PARENT
        // turn's captured mode (`self.parent_mode`) is folded in here too, via the shared
        // `wrap_child_mode_policy` helper above — `ModePolicy` sits between `NoAsk` and `build`'s
        // own policy, so a `Plan`-mode parent's child denies a `write` with no approval ever
        // asked, and a mid-turn `setMode` cannot reach a child spawned later in this same turn
        // (the field's own doc has the full argument).
        let policy: Box<dyn hephaestus_core::Policy> =
            wrap_child_mode_policy(self.parent_mode, policy);

        // subagents.md §12.1: the child's MCP access is the parent's — the SAME
        // `&dyn McpOperations` `dispatch_submit_turn` hands the parent's own `Agent`, read fresh
        // here through the identical `AgentIngredients::mcp()` call.
        let mcp_handle = self.ingredients.mcp();

        // webfetch-plan.md Task 11 (webfetch.md §6.5): the child's web access is the parent's
        // too — the SAME adapter `Server::turn_seam_inputs` hands the parent's own `Agent`, read
        // fresh through the identical `AgentIngredients::web()` call, and bound here, beside
        // `mcp_handle`, so that it outlives the child `Agent` that borrows it. Without it the
        // child's `ToolContext` would carry `NoWeb` and every `webfetch` it made would report
        // "not available in this build". What the child may FETCH is not decided here: its
        // policy is `build()`'s, which carries the host approvals whenever a pin store is open
        // (`LiveIngredients::build`), wrapped in `NoAsk` above — approved hosts only, never a
        // prompt, and nothing the child does can pin a host.
        let web_handle = self.ingredients.web();

        let mut sink = StoreSink::new(
            Rc::clone(&self.store),
            Rc::clone(&self.subs),
            Rc::clone(&self.connections),
            self.local_writer.clone(),
            Rc::clone(&self.emit),
            child.clone(),
        );
        // compaction.md §8.4 item 1: a child session compacts its own log, on the SAME
        // `CompactionHooks` implementor the parent's construction uses — no special case, no
        // exemption, todo's own re-injection included. The child's frozen skills catalog is
        // out of THIS task's scope (skills is a top-level-session-only concept for a child, so
        // `None` here — no different from a session skills.md itself never touches).
        let mut compaction_hooks =
            ServerCompactionHooks::new(Rc::clone(&self.store), child.clone(), None);
        // subagents-plan.md Task 9, subagents.md §9: on a controls-bearing server the child's
        // `Agent` gets `DelegatedControls` over the SAME shared `ControlInbox` the parent's own
        // `LiveControls`/`ChannelApprover` poll (`self.controls`, cloned once at construction —
        // see that field's own doc). A bare `Server` has no inbox to share (`self.controls:
        // None`), so its children get `NoControls`, `Agent`'s own documented default-equivalent
        // (`Agent::controls`'s doc: "`None` … equivalent to `crate::controls::NoControls`") —
        // wired explicitly either way, rather than left unset, so the branch is visible at the
        // call site, not merely implied by an absence.
        let mut controls: Box<dyn hephaestus_core::TurnControls> = match &self.controls {
            Some(inbox) => Box::new(crate::controls::DelegatedControls {
                inbox: Rc::clone(inbox),
                shares: crate::controls::TurnShares {
                    store: Rc::clone(&self.store),
                    subs: Rc::clone(&self.subs),
                    connections: Rc::clone(&self.connections),
                },
            }),
            None => Box::new(hephaestus_core::NoControls),
        };

        let mut agent = match Agent::new(
            &mut sink,
            self.clock,
            providers,
            tools,
            policy,
            Box::new(hephaestus_core::DenyingApprover),
            cfg,
        ) {
            Ok(agent) => agent,
            Err(policy_err) => {
                return DelegateResult {
                    outcome: ChildOutcome::Failed,
                    final_message: format!("could not construct the child's agent: {policy_err}"),
                };
            }
        };
        // auto-mode-plan.md Task 8 (Ruling A5): the SAME `self.parent_mode` this method's own
        // `wrap_child_mode_policy(self.parent_mode, policy)` call above used — the parent turn's
        // captured mode, never re-read here. A blocking child's own sandbox is built from the
        // CHILD's cwd (`agent.cfg.cwd`, set by the `ingredients.build` just above), so a nested
        // child in a different directory still gets a correctly-rooted Auto envelope; only the
        // MODE itself is the parent's. Errors take the same `ChildOutcome::Failed` path
        // `Agent::new`'s own `Err` arm above already takes.
        if let Err(policy_err) = agent.set_permission_sandbox(self.parent_mode) {
            return DelegateResult {
                outcome: ChildOutcome::Failed,
                final_message: format!(
                    "could not build the child's sandbox for its own turn: {policy_err}"
                ),
            };
        }
        agent.set_controls(&mut *controls);
        // The T3a brief (`ask_user`): a child cannot reach a human (subagents.md §5.3), so its
        // user seam is `NoUser` — wired explicitly, as `Agent`'s own default is, so the rule is
        // written where the child is built and survives a change of that default. The tool is
        // also absent from the child's tool list (`child_tools`), so this answers only a call the
        // model was never offered.
        agent.set_user(&hephaestus_core::NoUser);
        if let Some((ops, _)) = &mcp_handle {
            agent.set_mcp(&**ops);
        }
        if let Some(web) = &web_handle {
            agent.set_web(&**web);
        }
        agent.set_compaction_hooks(&mut compaction_hooks);
        let turn_result = agent.run_turn(TurnId(0), TurnTrigger::UserInput, Vec::new(), brief);

        let reason = match turn_result {
            Ok(reason) => reason,
            Err(turn_err) => {
                return DelegateResult {
                    outcome: ChildOutcome::Failed,
                    final_message: format!("the child's turn failed to run: {turn_err}"),
                };
            }
        };
        // subagents.md §7.4's table, exhaustive — no `_` arm (Global Constraint 9).
        let outcome = match reason {
            TurnEndReason::Completed => ChildOutcome::Completed,
            TurnEndReason::Error | TurnEndReason::MaxSteps => ChildOutcome::Failed,
            TurnEndReason::Aborted => ChildOutcome::Aborted,
            // Appended by crash recovery only (`TurnEndReason::Interrupted`'s own doc) —
            // `Agent::run_turn` itself never returns it, so this arm is unreachable in
            // practice. Included, mapped the same as `Error`/`MaxSteps`, purely so this match
            // stays exhaustive over an enum this module does not own.
            TurnEndReason::Interrupted => ChildOutcome::Failed,
        };
        let final_message = self
            .store
            .borrow()
            .context(child)
            .map(|context| final_assistant_text(&context))
            .unwrap_or_default();
        DelegateResult {
            outcome,
            final_message,
        }
    }
}

/// The child's final `AssistantMessage` text, verbatim (subagents.md §7.3) — the last
/// `NodeBody::Assistant` node on the child's own projected context, its `Text` blocks
/// concatenated in order. `Thinking`/`Image` blocks are skipped: `INJECTION_FRAMING` wraps this
/// text for the PARENT's `ToolResult` body (`core::dispatch::render_child_result`), which is
/// plain text, not a content-block list.
///
/// `pub(crate)`, not private, since concurrent-turns-plan.md Task 8: `crate::dispatch::
/// handle_turn_finished` reuses this SAME function to read a DETACHED child's own final answer
/// off ITS context (dispatch has a direct, unshared `&SessionStore` there — no `Rc<RefCell<_>>`
/// to borrow) — the identical extraction a BLOCKING child's `TurnDelegate::run`/
/// `ChannelTurnDelegate::run` already do, just called from dispatch's own settlement path
/// instead of from inside a running turn.
pub(crate) fn final_assistant_text(context: &ModelContext) -> String {
    context
        .nodes()
        .iter()
        .rev()
        .find_map(|node| match node.body() {
            NodeBody::Assistant { content, .. } => Some(
                content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(""),
            ),
            _ => None,
        })
        .unwrap_or_default()
}

/// The `Delegate` a THREADED turn's `Agent` gets (concurrent-turns-plan.md Task 3) — the
/// channel-backed counterpart of [`TurnDelegate`] above, for a blocking `task` child spawned
/// from a turn that itself now runs on its own thread (concurrent-turns.md §2.2). Holds no
/// `Rc`/`RefCell` at all (every field is `Send`), so it can be constructed on the turn thread
/// with nothing borrowed from dispatch — a blocking child still runs synchronously inside the
/// parent's own tool call, on the parent's own turn thread, exactly as it always has; only HOW
/// it reaches the store changed.
///
/// **A separate type from `TurnDelegate`, not a generalization of it — a deliberate choice, not
/// laziness, and the reason is risk rather than plan-text literalism.** The plan's own Task 3
/// text says `TurnDelegate` "is rebuilt over the channel"; this task instead builds a sibling
/// type because `TurnDelegate` is exercised by dozens of existing tests (this module's own
/// `mod tests`, plus `crates/server/tests/subagents_e2e.rs`) that construct it directly and
/// assert on its `Rc<RefCell<_>>`-sharing behaviour, and this task runs with NO cargo/clippy
/// available to verify a risky in-place refactor (the coordinator runs the gate afterward, from
/// a message file this task writes — see the commit message). A sibling type satisfies the
/// SAME operational requirement the plan names — a blocking child inside a threaded turn gets
/// the SAME depth/budget/model-resolution rules, the SAME `StoreOp::BeginChild` round trip
/// Task 2 built for exactly this caller (`StoreOp::BeginChild`'s own doc: "for a BLOCKING
/// child... where there is no store to borrow once Task 3 lands turn-runner threads"), and the
/// SAME `ChildOutcome` mapping `TurnDelegate::run` uses — without touching one line the inline
/// path (and every test that exercises it) depends on. Recorded here as a dated deviation from
/// the plan's own wording, per this plan's own Constraint 18 (predictions/plans that come out
/// wrong, or diverge on implementation, are recorded, not smoothed over) — see also the commit
/// message.
///
/// **Three gaps remain here, and they are now this type's OWN rather than shared with
/// `Server::spawn_turn_thread`.** Task 4 closed `agent.set_controls` (`RoutedDelegatedControls`,
/// below); concurrent-turns-plan.md **Task 4c** (2026-09-21) closed `agent.set_mcp`,
/// `agent.set_compaction_hooks` and `agent.set_tool_hooks` for the PARENT turn thread, which is
/// also where the old reason given here was corrected: `ServerToolHooks` never held an
/// `Rc<RefCell<SessionStore>>` share (it is all `Arc`s and owned data), and only
/// `ServerCompactionHooks` did — see `crate::dispatch::TurnSeamInputs`/`CompactionLogReader`.
/// A BLOCKING child running inside such a turn still gets none of the three: closing them here
/// means handing this type a `TurnSeamInputs` of its own (a child's `cwd`, a child's session id,
/// a child's frozen catalog — `None` by skills.md's own rule) and is Task 8's "wire all four or
/// collapse this type into `TurnDelegate`" instruction, untouched by Task 4c. Pinned by
/// `channel_turn_delegate_run_does_not_wire_controls_mcp_compaction_or_tool_hooks_task_4_8_gap`
/// below, a grep-shaped test in the same style `constraint_2_no_lock_over_session_store...`
/// (`dispatch.rs`) already uses, so this stays a tracked gap rather than a claim nobody checks;
/// Constraint 16 (background children use no mechanism a foreground turn does not) makes Task 8
/// the one that must either wire all four or collapse this type into `TurnDelegate` outright.
/// A child's own `Approver` stays `DenyingApprover`, wrapped in `NoAsk` — UNCHANGED from
/// `TurnDelegate::run`, since a child could never ask a human either way (subagents.md §5.3).
///
/// **The web seam is not one of the gaps** (webfetch-plan.md Task 11, webfetch.md §6.5):
/// `run` reads `AgentIngredients::web()` itself and wires the child's `Agent` with it, exactly as
/// `TurnDelegate::run` does, because it needs nothing a `TurnSeamInputs` would carry — the
/// adapter is one `Arc` per daemon, and the child's policy (`build()`'s, behind `NoAsk`) already
/// holds the host approvals. The grep-shaped test named above also pins that the call is there,
/// and a sibling, `turn_delegate_run_wires_the_web_seam_task_11`, pins it in
/// `TurnDelegate::run`, so a child can never silently lose the network the way the threaded
/// parent once lost its hooks.
///
/// **Carries no `home_dir` field, unlike its constructor's parameter list might suggest a
/// sibling of `TurnDelegate` would.** concurrent-turns-plan.md Task 3c (a clippy `-D warnings`
/// gate failure: `field home_dir is never read`) — `TurnDelegate::begin` threads `self.home_dir`
/// into `crate::dispatch::build_system_prompt` itself because it authors the child's `Preamble`
/// locally, over a borrowed `Rc<RefCell<SessionStore>>`. `ChannelTurnDelegate::begin` never
/// authors a `Preamble` locally at all: `StoreOp::BeginChild` does BOTH `create_session` AND
/// `author_preamble` on the DISPATCH side (`Server::handle_begin_child`, `dispatch.rs`), which
/// already threads `self.home_dir` (the `Server`'s own field — the SAME value a copy on this
/// type would have carried) into the identical `build_system_prompt` call. A second copy here
/// would have been dead by construction, not merely by omission — keeping it "for symmetry"
/// is exactly the "silent gap between defined and used" `turnsink.rs`'s own module doc warns
/// against, so it is not carried at all instead of grown an `#[allow(dead_code)]`.
pub(crate) struct ChannelTurnDelegate {
    /// A clone of `Server::inbound_sender()` — the SAME channel the parent's own `TurnSink`
    /// sends `StoreOp`s on, so a child's store traffic interleaves with the parent's at the
    /// SAME rendezvous, in submission order, on the SAME dispatch thread (concurrent-turns.md
    /// §3.1: "a session's `Seq` sequence is therefore totally ordered and gap-free by
    /// construction").
    ops: Sender<crate::controls::Inbound>,
    /// A shared clone of `Server::clock` — the SAME clock the parent's own `Agent` reads
    /// `now()` through.
    clock: Arc<dyn hephaestus_core::Clock>,
    /// A shared clone of `Server::ingredients` — this type's one route to `catalog()`,
    /// `build()` and `subagents()`, exactly as `TurnDelegate` reaches them through a plain
    /// reborrow.
    ingredients: Arc<dyn AgentIngredients>,
    /// The session that owns this turn — this type's own authoritative parent id, mirroring
    /// `TurnDelegate::parent`'s own doc (`DelegateRequest::parent` is a `core`-side placeholder
    /// this type deliberately never reads either).
    parent: SessionId,
    /// `[subagents]`'s limits for this build, read once via `AgentIngredients::subagents()` at
    /// construction — mirrors `TurnDelegate::cfg`.
    cfg: hephaestus_core::ingredients::SubagentConfig,
    /// How many children THIS turn has already spawned — mirrors `TurnDelegate::spawned`.
    spawned: u32,
    /// How many `background: true` children THIS turn has already had `begin` accept — mirrors
    /// `TurnDelegate::running_background`'s own doc verbatim (monotonic per turn, never
    /// decremented; the same reason applies identically to the threaded path).
    running_background: u32,
    /// Every child `begin` has created so far this turn, paired with its depth — mirrors
    /// `TurnDelegate::child_depths`.
    child_depths: Vec<(SessionId, u32)>,
    /// permission-modes-plan.md Task 7 — mirrors `TurnDelegate::parent_mode`'s own doc exactly:
    /// the PARENT turn's own CAPTURED mode (`spawn_turn_thread`'s own `mode` parameter, itself
    /// `dispatch_submit_turn`'s Task 6 capture, carried across the thread boundary unchanged),
    /// never a live re-read. Consumed by [`wrap_child_mode_policy`] in `run`.
    parent_mode: PermissionMode,
    /// The SAME turn-thread-local, `RefCell`-shared receiver the parent's own
    /// `crate::controls::ThreadedControls`/`ThreadedApprover` poll (concurrent-turns-plan.md
    /// Task 4) — a blocking child runs on the SAME turn thread, so there is no separate
    /// per-child channel to build; `run` wraps a clone of this `Rc` in a fresh
    /// `crate::controls::RoutedDelegatedControls` for the child's own `Agent`, mirroring
    /// `TurnDelegate::run`'s identical `DelegatedControls` wrap for the inline path (this
    /// type's own module doc has the "give both, take neither" table).
    inbox: Rc<RefCell<crate::controls::RoutedInbox>>,
}

impl ChannelTurnDelegate {
    /// Built inside `Server::spawn_turn_thread`'s own closure, on the turn thread, AFTER the
    /// thread starts running (concurrent-turns.md §2.3's second rule) — never before, and never
    /// handed across from dispatch. `inbox` is a clone of the SAME `Rc` the parent's own
    /// `ThreadedControls`/`ThreadedApprover` hold (concurrent-turns-plan.md Task 4).
    pub(crate) fn new(
        ops: Sender<crate::controls::Inbound>,
        clock: Arc<dyn hephaestus_core::Clock>,
        ingredients: Arc<dyn AgentIngredients>,
        parent: SessionId,
        parent_mode: PermissionMode,
        inbox: Rc<RefCell<crate::controls::RoutedInbox>>,
    ) -> Self {
        let cfg = ingredients.subagents();
        ChannelTurnDelegate {
            ops,
            clock,
            ingredients,
            parent,
            cfg,
            spawned: 0,
            running_background: 0,
            child_depths: Vec::new(),
            parent_mode,
            inbox,
        }
    }

    /// One `StoreOp::SessionSummary` round trip (`turnsink.rs`'s own doc on why this variant
    /// exists — `TurnDelegate::ancestor_depth`'s depth walk and `parent_summary` read both need
    /// repeated `session_summary` reads, which have no channel equivalent before this task).
    /// Returns an already-rendered message on either failure shape (a `StoreError` the dispatch
    /// side answered, or a dropped reply channel) — both of this type's two callers
    /// (`begin`/`run`) only ever fold the result into a `String` anyway (`DelegateRefusal::
    /// Storage.detail` or `DelegateResult.final_message`), so there is no reason to carry two
    /// distinct error types through this one seam.
    fn session_summary(
        &self,
        session: &SessionId,
    ) -> Result<hephaestus_protocol::SessionSummary, String> {
        let (reply_tx, replies) = std::sync::mpsc::channel();
        let sent = self.ops.send(crate::controls::Inbound::Store(
            crate::turnsink::StoreOp::SessionSummary {
                session: session.clone(),
            },
            reply_tx,
        ));
        if sent.is_err() {
            return Err(dispatch_gone_message("StoreOp::SessionSummary"));
        }
        match replies.recv() {
            Ok(crate::turnsink::StoreReply::SessionSummary(result)) => {
                result.map_err(|e| e.to_string())
            }
            Ok(
                crate::turnsink::StoreReply::Appended(_)
                | crate::turnsink::StoreReply::AppendedBatch(_)
                | crate::turnsink::StoreReply::Context(_)
                | crate::turnsink::StoreReply::SummaryContext(_)
                | crate::turnsink::StoreReply::Blob(_)
                | crate::turnsink::StoreReply::Approval(_)
                | crate::turnsink::StoreReply::ChildBegun(_)
                | crate::turnsink::StoreReply::TodoReinjection(_)
                | crate::turnsink::StoreReply::Ack,
            ) => unreachable!(
                "dispatch answers StoreOp::SessionSummary with StoreReply::SessionSummary"
            ),
            Err(_) => Err(dispatch_gone_message("StoreOp::SessionSummary")),
        }
    }

    /// The channel counterpart of `TurnDelegate::ancestor_depth` — identical algorithm, over
    /// [`ChannelTurnDelegate::session_summary`] instead of a `Rc<RefCell<SessionStore>>`
    /// borrow.
    fn ancestor_depth(&self, session: &SessionId) -> Result<u32, String> {
        let mut depth = 0u32;
        let mut cursor = self.session_summary(session)?.parent;
        while let Some(link) = cursor {
            depth += 1;
            cursor = self.session_summary(&link.session)?.parent;
        }
        Ok(depth)
    }
}

/// The message every one of [`ChannelTurnDelegate`]'s own channel round trips uses when the
/// dispatch thread is gone — a dropped `Sender::send` or a `Receiver::recv` error, the SAME
/// "the append server's reply channel closed before answering" shape `crate::turnsink::
/// dispatch_gone`'s own doc gives `SinkError`, restated as a `String` here since this type's
/// two callers want one, not a `SinkError`.
fn dispatch_gone_message(op: &str) -> String {
    format!("the append server's reply channel closed before answering {op}")
}

impl Delegate for ChannelTurnDelegate {
    /// The channel counterpart of `TurnDelegate::begin` — subagents.md §8.4(c)'s six steps,
    /// identical in order and in every refusal condition; only steps 1 and 4-5 change HOW they
    /// reach the store (a round trip, not a borrow).
    fn begin(&mut self, req: &DelegateRequest) -> Result<SessionId, DelegateRefusal> {
        let parent_summary = self
            .session_summary(&self.parent)
            .map_err(|detail| DelegateRefusal::Storage { detail })?;

        // 1. Depth (subagents.md §6.1): the PARENT's own depth, walked fresh, plus one.
        let parent_depth = self
            .ancestor_depth(&self.parent)
            .map_err(|detail| DelegateRefusal::Storage { detail })?;
        let child_depth = parent_depth + 1;
        if child_depth > self.cfg.max_depth {
            return Err(DelegateRefusal::DepthExceeded {
                depth: child_depth,
                max: self.cfg.max_depth,
            });
        }

        // 2. Budget (subagents.md §6.2): cumulative across this whole turn.
        if self.spawned >= self.cfg.max_children_per_turn {
            return Err(DelegateRefusal::BudgetExceeded {
                spawned: self.spawned,
                max: self.cfg.max_children_per_turn,
            });
        }

        // 2b. Concurrency — mirrors `TurnDelegate::begin`'s own step 2b verbatim (concurrent-
        // turns-plan.md Task 9, concurrent-turns.md §6.5).
        if req.background && self.running_background >= self.cfg.max_concurrent_children {
            return Err(DelegateRefusal::ConcurrencyExceeded {
                running: self.running_background,
                max: self.cfg.max_concurrent_children,
            });
        }

        // 3. Resolve the model — `TurnDelegate::begin`'s own doc on why validating THROUGH
        // `build()` is the shape this seam takes (the trait exposes no direct
        // `resolve_profile` accessor).
        let model = req
            .model
            .clone()
            .unwrap_or_else(|| parent_summary.model.clone());
        let cwd = PathBuf::from(&parent_summary.cwd);
        if let Err(detail) = self.ingredients.build(&cwd, &model) {
            return Err(DelegateRefusal::UnknownModel { detail });
        }

        // 4-5. `StoreOp::BeginChild` — create the child session, linked to the PARENT `Seq`
        // that will hold `ChildSpawned`, and author its `Preamble` — a SINGLE round trip
        // answering both of `TurnDelegate::begin`'s steps 4 and 5 at once (`StoreOp::
        // BeginChild`'s own doc: `Server::handle_begin_child` runs both against
        // `self.store_mut()` in one dispatch-side call).
        let strip_task_tool = child_depth >= self.cfg.max_depth;
        let (reply_tx, replies) = std::sync::mpsc::channel();
        let sent = self.ops.send(crate::controls::Inbound::Store(
            crate::turnsink::StoreOp::BeginChild {
                parent: self.parent.clone(),
                req: crate::turnsink::ChildSpec {
                    cwd: parent_summary.cwd.clone(),
                    model: model.clone(),
                    parent_at: parent_summary.next_seq,
                    strip_task_tool,
                },
            },
            reply_tx,
        ));
        if sent.is_err() {
            return Err(DelegateRefusal::Storage {
                detail: dispatch_gone_message("StoreOp::BeginChild"),
            });
        }
        let child = match replies.recv() {
            Ok(crate::turnsink::StoreReply::ChildBegun(result)) => {
                result.map_err(|e| DelegateRefusal::Storage {
                    detail: e.to_string(),
                })?
            }
            Ok(
                crate::turnsink::StoreReply::Appended(_)
                | crate::turnsink::StoreReply::AppendedBatch(_)
                | crate::turnsink::StoreReply::Context(_)
                | crate::turnsink::StoreReply::SummaryContext(_)
                | crate::turnsink::StoreReply::Blob(_)
                | crate::turnsink::StoreReply::Approval(_)
                | crate::turnsink::StoreReply::SessionSummary(_)
                | crate::turnsink::StoreReply::TodoReinjection(_)
                | crate::turnsink::StoreReply::Ack,
            ) => {
                unreachable!("dispatch answers StoreOp::BeginChild with StoreReply::ChildBegun")
            }
            Err(_) => {
                return Err(DelegateRefusal::Storage {
                    detail: dispatch_gone_message("StoreOp::BeginChild"),
                });
            }
        };

        // 6.
        self.spawned += 1;
        if req.background {
            self.running_background += 1;
        }
        self.child_depths.push((child.clone(), child_depth));
        Ok(child)
    }

    /// The channel counterpart of `TurnDelegate::detach` — identical shape, over `self.ops`
    /// (already the persistent `Sender<Inbound>` this type is built from, `ChannelTurnDelegate`'s
    /// own struct doc). Constraint 16, restated: this is the SAME `StoreOp::StartChildTurn` ->
    /// `Server::dispatch_submit_turn` path `TurnDelegate::detach` uses, not a second one — the
    /// two delegates differ only in HOW they already reach dispatch, which is the same difference
    /// `begin`/`run` already have between them.
    fn detach(
        &mut self,
        child: &SessionId,
        brief: Vec<ContentBlock>,
    ) -> Result<(), DelegateRefusal> {
        send_start_child_turn(&self.ops, child.clone(), brief)
    }

    /// The channel counterpart of `TurnDelegate::run` — identical shape (build the child's real
    /// `Agent` parts fresh, run its one turn, map the outcome), over a [`crate::turnsink::
    /// TurnSink`] bound to the CHILD's own session instead of a second `StoreSink` over shared
    /// `Rc`s. TOTAL, per the trait's own contract, exactly like `TurnDelegate::run`.
    fn run(&mut self, child: &SessionId, brief: Vec<ContentBlock>) -> DelegateResult {
        let summary = match self.session_summary(child) {
            Ok(summary) => summary,
            Err(detail) => {
                return DelegateResult {
                    outcome: ChildOutcome::Failed,
                    final_message: format!("could not load the child session: {detail}"),
                };
            }
        };
        let cwd = PathBuf::from(&summary.cwd);
        let (providers, mut tools, policy, _approver, mut cfg) =
            match self.ingredients.build(&cwd, &summary.model) {
                Ok(parts) => parts,
                Err(detail) => {
                    return DelegateResult {
                        outcome: ChildOutcome::Failed,
                        final_message: format!("could not build the child's agent: {detail}"),
                    };
                }
            };
        cfg.eviction_dir = crate::dispatch::session_eviction_dir(&cfg.eviction_dir, child);

        let child_depth = self
            .child_depths
            .iter()
            .find(|(id, _)| id == child)
            .map(|(_, depth)| *depth)
            .unwrap_or(0);
        child_tools(&mut tools, child_depth >= self.cfg.max_depth);

        // subagents.md §5.2/§12.1: unchanged from `TurnDelegate::run` — a child can never ask a
        // human, threaded or not. permission-modes-plan.md Task 7: the SAME shared
        // `wrap_child_mode_policy` helper `TurnDelegate::run` calls, over this type's own
        // `self.parent_mode` (the captured mode carried across the thread boundary — see that
        // field's own doc) — one function so the inline and threaded paths cannot drift apart.
        let policy: Box<dyn hephaestus_core::Policy> =
            wrap_child_mode_policy(self.parent_mode, policy);

        // webfetch-plan.md Task 11 (webfetch.md §6.5): the child's web seam, read here through
        // the identical `AgentIngredients::web()` call `TurnDelegate::run` makes and bound before
        // the child's `Agent` so it outlives the borrow. This is the one seam of the four that a
        // child DOES get on this path (MCP, compaction hooks and tool hooks are the named gaps
        // below): a child's policy is `build()`'s, which carries the host approvals, behind
        // `NoAsk` — approved hosts only, never a prompt.
        let web_handle = self.ingredients.web();

        let mut sink = crate::turnsink::TurnSink::new(self.ops.clone(), child.clone());
        let clock_ref: &dyn hephaestus_core::Clock = self.clock.as_ref();
        // concurrent-turns-plan.md Task 4: the child's own `RoutedDelegatedControls`, over a
        // clone of the SAME `Rc<RefCell<RoutedInbox>>` the parent's `ThreadedControls`/
        // `ThreadedApprover` poll — see this type's own `inbox` field doc, and
        // `RoutedDelegatedControls`'s own "give both, take neither" table.
        let mut controls = crate::controls::RoutedDelegatedControls::new(Rc::clone(&self.inbox));
        let mut agent = match Agent::new(
            &mut sink,
            clock_ref,
            providers,
            tools,
            policy,
            Box::new(hephaestus_core::DenyingApprover),
            cfg,
        ) {
            Ok(agent) => agent,
            Err(policy_err) => {
                return DelegateResult {
                    outcome: ChildOutcome::Failed,
                    final_message: format!("could not construct the child's agent: {policy_err}"),
                };
            }
        };
        // auto-mode-plan.md Task 8 (Ruling A5): mirrors `TurnDelegate::run`'s identical call,
        // over this type's own `self.parent_mode` (carried across the thread boundary — see that
        // field's own doc). Errors take the same `ChildOutcome::Failed` path `Agent::new`'s own
        // `Err` arm above already takes.
        if let Err(policy_err) = agent.set_permission_sandbox(self.parent_mode) {
            return DelegateResult {
                outcome: ChildOutcome::Failed,
                final_message: format!(
                    "could not build the child's sandbox for its own turn: {policy_err}"
                ),
            };
        }
        agent.set_controls(&mut controls);
        // The T3a brief (`ask_user`): `TurnDelegate::run`'s identical `NoUser`, for the same
        // reason — a child cannot reach a human (subagents.md §5.3).
        agent.set_user(&hephaestus_core::NoUser);
        // The web seam is wired (webfetch-plan.md Task 11): the child reaches the network
        // through the daemon's one adapter, exactly as `TurnDelegate::run`'s child does.
        if let Some(web) = &web_handle {
            agent.set_web(&**web);
        }
        // No `set_mcp`/`set_compaction_hooks`/`set_tool_hooks` — see this type's own doc for
        // why each is still a named gap, not an oversight (`set_controls` and the web seam are
        // wired now).
        let turn_result = agent.run_turn(TurnId(0), TurnTrigger::UserInput, Vec::new(), brief);

        let reason = match turn_result {
            Ok(reason) => reason,
            Err(turn_err) => {
                return DelegateResult {
                    outcome: ChildOutcome::Failed,
                    final_message: format!("the child's turn failed to run: {turn_err}"),
                };
            }
        };
        // subagents.md §7.4's table, exhaustive — no `_` arm (Global Constraint 9), identical
        // to `TurnDelegate::run`'s own mapping.
        let outcome = match reason {
            TurnEndReason::Completed => ChildOutcome::Completed,
            TurnEndReason::Error | TurnEndReason::MaxSteps => ChildOutcome::Failed,
            TurnEndReason::Aborted => ChildOutcome::Aborted,
            TurnEndReason::Interrupted => ChildOutcome::Failed,
        };
        // `agent`'s own exclusive borrow of `sink` ends at its last use just above (NLL), so
        // `sink.context()` — the `EventSink` trait method `TurnSink` implements over
        // `StoreOp::Context`, the SAME round trip `StoreSink`'s own `context()` uses inline —
        // can read the child's final context back without a second store share to borrow.
        let final_message = sink
            .context()
            .map(|context| final_assistant_text(&context))
            .unwrap_or_default();
        DelegateResult {
            outcome,
            final_message,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use hephaestus_core::ingredients::SubagentConfig;
    use hephaestus_core::{
        AllowlistPolicy, Approver, CacheObservation, DenyingApprover, INJECTION_FRAMING, Policy,
        PrefixWitness, Provider, ProviderError, ProviderEvent, ProviderStream, RequestParams,
        SessionConfig, ShapedRequest, ShapingDiagnostics, Tool, Usage,
    };
    use hephaestus_events::{ChildOutcome, ContentBlock, DrainMode, SessionId, StopReason};
    use hephaestus_protocol::ModelProfileView;

    use super::*;
    use crate::store::FixedClock;

    /// A `Provider` that always answers one plain-text "done" and stops — this module's own
    /// copy of `crate::dispatch::EchoProvider` (private to that module; `delegate.rs`'s tests
    /// need an identical, independent one rather than reaching across module privacy).
    struct DoneProvider;

    impl Provider for DoneProvider {
        fn name(&self) -> &str {
            "done"
        }

        fn shape(
            &self,
            _ctx: &hephaestus_events::ModelContext,
            _params: &RequestParams,
            _blobs: &dyn hephaestus_events::BlobSource,
        ) -> Result<ShapedRequest, ProviderError> {
            Ok(ShapedRequest {
                body: serde_json::json!({}),
                witness: PrefixWitness {
                    provider: "done".to_string(),
                    model: "done".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                diagnostics: ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            let script: Vec<Result<ProviderEvent, ProviderError>> = vec![
                Ok(ProviderEvent::BlockFinished {
                    block: 0,
                    content: ContentBlock::text("done"),
                }),
                Ok(ProviderEvent::Finished {
                    stop_reason: StopReason::EndTurn,
                    usage: Some(Usage {
                        input: 1,
                        output: 1,
                        cache_read: 0,
                        cache_write: 0,
                    }),
                    cache: CacheObservation {
                        hit: false,
                        unreported: false,
                    },
                }),
            ];
            Ok(Box::new(script.into_iter()))
        }
    }

    /// A minimal `AgentIngredients` double: a `catalog()` that includes `task` (unlike the
    /// trait's own default, and unlike `crate::dispatch::EchoIngredients`, neither of which
    /// would let this module's "task stripped at max depth" test observe anything), a
    /// configurable `SubagentConfig`, and a `build()` that fails only for the literal model
    /// name `"unknown"` — the seam `TurnDelegate::begin`'s `UnknownModel` refusal goes through.
    struct SubagentTestIngredients {
        subagents: SubagentConfig,
        /// How many times `build()` has been called so far — interior-mutable since
        /// `AgentIngredients::build` takes `&self`. Used only by
        /// `run_reports_failed_when_the_builds_second_call_fails` (below) to make `run`'s OWN
        /// `ingredients.build` call fail while `begin`'s earlier validation call succeeded —
        /// proving `run` re-resolves rather than trusting a cached result across the
        /// `begin`/`run` boundary.
        build_calls: std::sync::atomic::AtomicU32,
        /// `build()` fails from this call onward (1-indexed), independent of `model`. `None`:
        /// never fails this way (every other test in this module).
        fail_from_call: Option<u32>,
    }

    impl AgentIngredients for SubagentTestIngredients {
        fn build(
            &self,
            cwd: &Path,
            model: &str,
        ) -> Result<
            (
                Vec<Box<dyn Provider>>,
                Vec<Box<dyn Tool>>,
                Box<dyn Policy>,
                Box<dyn Approver>,
                SessionConfig,
            ),
            String,
        > {
            let call = self
                .build_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1;
            if model == "unknown" {
                return Err(format!("unknown model {model:?} — configured: none"));
            }
            if self.fail_from_call.is_some_and(|from| call >= from) {
                return Err(format!("scripted failure on build() call {call}"));
            }
            Ok((
                vec![Box::new(DoneProvider)],
                self.catalog(),
                Box::new(AllowlistPolicy::v1()),
                Box::new(DenyingApprover),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: model.to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                        reasoning_effort: None,
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: DrainMode::OneAtATime,
                    // A distinctive, non-`None` value: the child's `SessionConfig` equality
                    // test (below) checks this made it through `TurnDelegate::run`'s own
                    // `ingredients.build(...)` call rather than a hand-rolled default.
                    context_window: Some(4_096),
                },
            ))
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }

        fn catalog(&self) -> Vec<Box<dyn Tool>> {
            let mut tools = hephaestus_core::catalog();
            tools.push(Box::new(hephaestus_core::TaskTool));
            tools
        }

        fn subagents(&self) -> SubagentConfig {
            self.subagents
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "hephaestus-server-delegate-test-{tag}-{}-{n}",
            std::process::id()
        ))
    }

    /// Builds a `TurnDelegate` directly over a fresh, real, in-memory-file `SessionStore` and a
    /// top-level `parent` session already present in it — the unit-level rig every test in this
    /// module shares. `emit` is a no-op: none of these tests exercise streaming fan-out (that is
    /// `subagents_e2e.rs`'s job, over a real turn).
    fn rig(
        cfg: SubagentConfig,
    ) -> (
        Rc<RefCell<SessionStore>>,
        SubagentTestIngredients,
        hephaestus_core::FixedClock,
        SessionId,
    ) {
        let path = temp_dir("rig");
        let mut store =
            SessionStore::open(&path, Box::new(FixedClock::new(1_000))).expect("open store");
        let (parent, _seq) = store
            .create_session(&path.to_string_lossy(), "known", None, None)
            .expect("create parent session");
        (
            Rc::new(RefCell::new(store)),
            SubagentTestIngredients {
                subagents: cfg,
                build_calls: std::sync::atomic::AtomicU32::new(0),
                fail_from_call: None,
            },
            hephaestus_core::FixedClock::new(0),
            parent,
        )
    }

    #[allow(clippy::type_complexity)]
    fn delegate_for<'a>(
        store: &Rc<RefCell<SessionStore>>,
        ingredients: &'a SubagentTestIngredients,
        clock: &'a hephaestus_core::FixedClock,
        emit: &'a mut dyn FnMut(ServerMessage),
        parent: SessionId,
    ) -> TurnDelegate<'a, 'a> {
        TurnDelegate::new(
            Rc::clone(store),
            Rc::new(RefCell::new(Subscriptions::default())),
            Rc::new(RefCell::new(Connections::new())),
            Rc::new(RefCell::new(emit)),
            None,
            ingredients,
            clock,
            None,
            parent,
            None,
            PermissionMode::Ask,
            // concurrent-turns-plan.md Task 8: a throwaway channel — every EXISTING test in this
            // module exercises `begin`/`run` only, neither of which ever reads `self.ops`; the
            // `detach`-specific tests below build their own `TurnDelegate` directly, with a real
            // `Sender`/`Receiver` pair they can assert against.
            std::sync::mpsc::channel().0,
        )
    }

    fn request(model: Option<&str>) -> DelegateRequest {
        DelegateRequest {
            // The core-side placeholder this module deliberately never reads — see
            // `TurnDelegate::parent`'s own doc.
            parent: SessionId::new(""),
            call: hephaestus_events::ToolCallId::new("call-1"),
            description: "do the thing".to_string(),
            model: model.map(str::to_string),
            background: false,
        }
    }

    // ---- begin(): depth, budget, model resolution ----

    #[test]
    fn depth_exceeded_refuses_before_any_child_exists() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 0,
            max_children_per_turn: 5,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent);

        let result = delegate.begin(&request(None));
        match result {
            Err(DelegateRefusal::DepthExceeded { depth, max }) => {
                assert_eq!(depth, 1, "a top-level parent's child sits at depth 1");
                assert_eq!(max, 0);
            }
            other => panic!("expected DepthExceeded, got {other:?}"),
        }
        // No child session was created — `session/list`-style enumeration is out of this
        // module's reach in a unit test, but the store's own row count is not: only the
        // fixture's PARENT session exists.
        assert_eq!(
            store
                .borrow()
                .list_sessions(10, None, hephaestus_protocol::HiddenFilter::Include)
                .unwrap()
                .len(),
            1,
            "a refused begin() must create no child session"
        );
    }

    #[test]
    fn budget_exceeded_refuses_the_child_past_the_cap() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 2,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent);

        assert!(delegate.begin(&request(None)).is_ok());
        assert!(delegate.begin(&request(None)).is_ok());
        match delegate.begin(&request(None)) {
            Err(DelegateRefusal::BudgetExceeded { spawned, max }) => {
                assert_eq!(spawned, 2);
                assert_eq!(max, 2);
            }
            other => panic!("expected BudgetExceeded, got {other:?}"),
        }
    }

    #[test]
    fn unknown_model_refuses_with_the_builds_own_string() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 5,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent);

        match delegate.begin(&request(Some("unknown"))) {
            Err(DelegateRefusal::UnknownModel { detail }) => {
                assert_eq!(detail, "unknown model \"unknown\" — configured: none");
            }
            other => panic!("expected UnknownModel, got {other:?}"),
        }
    }

    #[test]
    fn no_model_inherits_the_parents_model() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 5,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent.clone());

        let child = delegate.begin(&request(None)).expect("begin succeeds");
        let child_summary = store.borrow().session_summary(&child).unwrap();
        let parent_summary = store.borrow().session_summary(&parent).unwrap();
        assert_eq!(child_summary.model, parent_summary.model);
    }

    // ---- begin(): the child's `SessionStarted.parent` link ----

    #[test]
    fn child_session_started_carries_the_parents_link_at_the_child_spawned_seq() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 5,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let expected_at = store.borrow().session_summary(&parent).unwrap().next_seq;
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent.clone());

        let child = delegate.begin(&request(None)).expect("begin succeeds");
        let child_summary = store.borrow().session_summary(&child).unwrap();
        let link = child_summary
            .parent
            .expect("a delegated child carries a ParentLink");
        assert_eq!(link.session, parent);
        assert_eq!(
            link.at, expected_at,
            "`at` must be the parent Seq ChildSpawned will occupy — the parent's own \
             next_seq, read before any append `begin` performs"
        );
    }

    // ---- begin(): task removed by absence at max depth (subagents.md §6.1) ----

    #[test]
    fn child_at_max_depth_gets_a_task_less_preamble() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 1,
            max_children_per_turn: 5,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent);

        let child = delegate.begin(&request(None)).expect("begin succeeds");
        let context = store.borrow().context(&child).unwrap();
        let names: Vec<&str> = context.tools().iter().map(|t| t.name.as_str()).collect();
        assert!(
            !names.contains(&"task"),
            "a child AT max_depth must not be advertised `task`: {names:?}"
        );
        let prompt = context
            .system_prompt()
            .expect("Preamble was authored")
            .0
            .clone();
        assert!(
            !prompt.contains(INJECTION_FRAMING),
            "with no `task` tool, the prompt must carry no `task` snippet either"
        );
    }

    #[test]
    fn child_below_max_depth_still_gets_task() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 2,
            max_children_per_turn: 5,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent);

        let child = delegate.begin(&request(None)).expect("begin succeeds");
        let context = store.borrow().context(&child).unwrap();
        let names: Vec<&str> = context.tools().iter().map(|t| t.name.as_str()).collect();
        assert!(
            names.contains(&"task"),
            "child is below max_depth: {names:?}"
        );
    }

    // ---- ask_user is never offered to a child (the T3a brief, subagents.md §5.3) ----

    /// A child cannot reach a human, so its `Preamble` never offers `ask_user` — at any depth,
    /// including one below `max_depth` where it DOES still get `task`. The rest of the catalog is
    /// untouched, and the prompt carries no `ask_user` snippet either.
    #[test]
    fn a_childs_preamble_never_offers_ask_user_at_any_depth() {
        for max_depth in [1, 2] {
            let (store, ingredients, clock, parent) = rig(SubagentConfig {
                enabled: true,
                max_depth,
                max_children_per_turn: 5,
                max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
            });
            assert!(
                ingredients
                    .catalog()
                    .iter()
                    .any(|t| t.name() == hephaestus_core::ASK_USER_TOOL_NAME),
                "the fixture's catalog offers ask_user, so its absence below is the strip's doing"
            );
            let mut noop = |_msg: ServerMessage| {};
            let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent);

            let child = delegate.begin(&request(None)).expect("begin succeeds");
            let context = store.borrow().context(&child).unwrap();
            let names: Vec<&str> = context.tools().iter().map(|t| t.name.as_str()).collect();
            assert!(
                !names.contains(&"ask_user"),
                "max_depth {max_depth}: a child must not be advertised ask_user: {names:?}"
            );
            for kept in ["read", "write", "bash", "todo", "webfetch"] {
                assert!(
                    names.contains(&kept),
                    "max_depth {max_depth}: the strip removes nothing but ask_user (and task at \
                     max depth): {kept} missing from {names:?}"
                );
            }
            let prompt = context
                .system_prompt()
                .expect("Preamble was authored")
                .0
                .clone();
            assert!(
                !prompt.contains("ask_user:"),
                "with no ask_user tool, the prompt must carry no ask_user snippet either"
            );
        }
    }

    /// The same session-level question from the other side: a TOP-LEVEL session created through
    /// `session/create` is advertised `ask_user` — the strip is the child path's alone.
    #[test]
    fn a_top_level_sessions_preamble_offers_ask_user() {
        let (_store, ingredients, _clock, _parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 2,
            max_children_per_turn: 5,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let mut server = crate::dispatch::Server::with_ingredients(
            SessionStore::open(
                std::path::Path::new(":memory:"),
                Box::new(FixedClock::new(1_000)),
            )
            .unwrap(),
            Box::new(ingredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        let msg =
            |id: u64, request: hephaestus_protocol::Request| hephaestus_protocol::ClientMessage {
                jsonrpc: hephaestus_protocol::JsonRpcVersion,
                id: Some(hephaestus_protocol::RequestId::Number(id)),
                request,
            };
        server.handle(msg(
            1,
            hephaestus_protocol::Request::Initialize {
                protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
                client: "delegate-tests/0".to_string(),
            },
        ));
        let out = server.handle(msg(
            2,
            hephaestus_protocol::Request::CreateSession {
                cwd: "/repo".to_string(),
                model: "known".to_string(),
                parent: None,
                forked_from: None,
            },
        ));
        let session = match out.last() {
            Some(ServerMessage::Response(r)) => match &r.outcome {
                hephaestus_protocol::Outcome::Result(
                    hephaestus_protocol::Response::SessionCreated { summary },
                ) => summary.id.clone(),
                other => panic!("expected SessionCreated, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        };
        let out = server.handle(msg(
            3,
            hephaestus_protocol::Request::GetContext {
                session: session.clone(),
            },
        ));
        let names: Vec<String> = match out.last() {
            Some(ServerMessage::Response(r)) => match &r.outcome {
                hephaestus_protocol::Outcome::Result(hephaestus_protocol::Response::Context {
                    context,
                }) => context.tools.iter().map(|t| t.name.clone()).collect(),
                other => panic!("expected Context, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        };
        assert!(
            names.iter().any(|name| name == "ask_user"),
            "a top-level session is offered ask_user: {names:?}"
        );
        assert!(names.iter().any(|name| name == "task"));
    }

    /// `child_tools` itself, over the real catalog plus `task`: `ask_user` always goes, `task`
    /// goes only on request, and everything else keeps its place.
    #[test]
    fn child_tools_removes_ask_user_always_and_task_only_on_request() {
        let full = || {
            let mut tools = hephaestus_core::catalog();
            tools.push(Box::new(hephaestus_core::TaskTool) as Box<dyn Tool>);
            tools
        };
        let names = |tools: &[Box<dyn Tool>]| -> Vec<&'static str> {
            tools.iter().map(|t| t.name()).collect()
        };
        let all = names(&full());

        let mut kept_task = full();
        child_tools(&mut kept_task, false);
        let expected: Vec<&str> = all.iter().copied().filter(|n| *n != "ask_user").collect();
        assert_eq!(names(&kept_task), expected);

        let mut stripped = full();
        child_tools(&mut stripped, true);
        let expected: Vec<&str> = all
            .iter()
            .copied()
            .filter(|n| *n != "ask_user" && *n != "task")
            .collect();
        assert_eq!(names(&stripped), expected);
    }

    /// Both child `run`s wire `NoUser` explicitly (the child's own `Agent` would default to it,
    /// but the rule is written where the child is built) and neither wires a live seam. A
    /// grep-shaped pin, in this module's own idiom.
    #[test]
    fn both_child_runs_wire_no_user_and_strip_the_tool() {
        let src = include_str!("delegate.rs");
        let production = src.split("\nmod tests").next().unwrap_or(src);
        for (name, marker) in [
            ("TurnDelegate", "impl Delegate for TurnDelegate"),
            (
                "ChannelTurnDelegate",
                "impl Delegate for ChannelTurnDelegate",
            ),
        ] {
            let impl_body = production
                .split(marker)
                .nth(1)
                .unwrap_or_else(|| panic!("{name}'s Delegate impl must exist"));
            let impl_body = impl_body.split("\nimpl ").next().unwrap_or(impl_body);
            let run_body = impl_body
                .split("fn run(")
                .nth(1)
                .unwrap_or_else(|| panic!("{name}::run must exist"));
            assert!(
                run_body.contains("agent.set_user(&hephaestus_core::NoUser);"),
                "{name}::run must wire NoUser on the child's Agent (subagents.md §5.3)"
            );
            assert!(
                run_body.contains("child_tools(&mut tools,"),
                "{name}::run must cut the child's tool list through `child_tools`"
            );
        }
    }

    // ---- run(): the total contract, and the outcome mapping ----

    #[test]
    fn run_completes_and_reads_back_the_final_assistant_text() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 5,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent);

        let child = delegate.begin(&request(None)).expect("begin succeeds");
        let result = delegate.run(&child, vec![ContentBlock::text("go")]);
        assert_eq!(result.outcome, ChildOutcome::Completed);
        assert_eq!(result.final_message, "done");

        // The child's own log grew past the bare `Preamble` — proof `run` actually drove a
        // turn through a SECOND `StoreSink` over the same shares, not merely `begin`'s single
        // append.
        let events = store
            .borrow()
            .get_events(&child, hephaestus_events::Seq(0), 100, None)
            .unwrap();
        assert!(
            events.len() > 1,
            "a completed turn appends more than the Preamble alone: {}",
            events.len()
        );
    }

    #[test]
    fn run_reports_failed_when_the_builds_second_call_fails() {
        let path = temp_dir("run-build-fails");
        let mut store =
            SessionStore::open(&path, Box::new(FixedClock::new(1_000))).expect("open store");
        let (parent, _seq) = store
            .create_session(&path.to_string_lossy(), "known", None, None)
            .expect("create parent session");
        let store = Rc::new(RefCell::new(store));
        // `fail_from_call: Some(2)`: `begin`'s own validation call (the 1st) succeeds and
        // creates the child; `run`'s later, real call (the 2nd) fails — the scenario `run`'s
        // TOTAL contract (never a panic, never an `Err` this function returns) must cover.
        let ingredients = SubagentTestIngredients {
            subagents: SubagentConfig {
                enabled: true,
                max_depth: 5,
                max_children_per_turn: 5,
                max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
            },
            build_calls: std::sync::atomic::AtomicU32::new(0),
            fail_from_call: Some(2),
        };
        let clock = hephaestus_core::FixedClock::new(0);
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent);

        let child = delegate.begin(&request(None)).expect("begin succeeds");
        let result = delegate.run(&child, vec![ContentBlock::text("go")]);
        assert_eq!(result.outcome, ChildOutcome::Failed);
        assert!(
            result.final_message.contains("could not build"),
            "got: {}",
            result.final_message
        );
    }

    // ---- concurrent-turns-plan.md Task 8: TurnDelegate::detach ----

    #[test]
    fn detach_sends_a_start_child_turn_store_op_naming_the_child_and_the_brief() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 5,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let mut noop = |_msg: ServerMessage| {};
        let (ops, ops_rx) = std::sync::mpsc::channel();
        let mut delegate = TurnDelegate::new(
            Rc::clone(&store),
            Rc::new(RefCell::new(Subscriptions::default())),
            Rc::new(RefCell::new(Connections::new())),
            Rc::new(RefCell::new(&mut noop as &mut dyn FnMut(ServerMessage))),
            None,
            &ingredients,
            &clock,
            None,
            parent,
            None,
            PermissionMode::Ask,
            ops,
        );

        let child = delegate.begin(&request(None)).expect("begin succeeds");
        let brief = vec![ContentBlock::text("go do it in the background")];
        let result = delegate.detach(&child, brief.clone());
        assert!(
            result.is_ok(),
            "detach must succeed when dispatch is reachable: {result:?}"
        );

        match ops_rx.try_recv() {
            Ok(crate::controls::Inbound::Store(
                crate::turnsink::StoreOp::StartChildTurn {
                    child: sent_child,
                    brief: sent_brief,
                },
                _reply,
            )) => {
                assert_eq!(
                    sent_child, child,
                    "StartChildTurn must name the same child begin() created"
                );
                assert_eq!(
                    sent_brief, brief,
                    "StartChildTurn must carry the brief verbatim"
                );
            }
            _other => {
                panic!("expected Inbound::Store(StoreOp::StartChildTurn, ..), got something else")
            }
        }
    }

    #[test]
    fn detach_refuses_with_storage_when_dispatch_is_gone() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 5,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let mut noop = |_msg: ServerMessage| {};
        let (ops, ops_rx) = std::sync::mpsc::channel();
        drop(ops_rx); // Nobody will ever drain this channel — the "dispatch is gone" case.
        let mut delegate = TurnDelegate::new(
            Rc::clone(&store),
            Rc::new(RefCell::new(Subscriptions::default())),
            Rc::new(RefCell::new(Connections::new())),
            Rc::new(RefCell::new(&mut noop as &mut dyn FnMut(ServerMessage))),
            None,
            &ingredients,
            &clock,
            None,
            parent,
            None,
            PermissionMode::Ask,
            ops,
        );

        let child = delegate.begin(&request(None)).expect("begin succeeds");
        match delegate.detach(&child, vec![ContentBlock::text("go")]) {
            Err(DelegateRefusal::Storage { detail }) => {
                assert!(detail.contains("StartChildTurn"), "got: {detail}");
            }
            other => panic!("expected Err(DelegateRefusal::Storage {{ .. }}), got {other:?}"),
        }
    }

    // ---- concurrent-turns-plan.md Task 9: `max_concurrent_children` ----

    /// A background-flavored `request()` — every existing test in this module uses
    /// `request(None)`'s own `background: false`, which never consults `max_concurrent_children`
    /// at all (subagents.md §2.2: a blocking child never overlaps with anything else this turn
    /// does).
    fn background_request(model: Option<&str>) -> DelegateRequest {
        let mut req = request(model);
        req.background = true;
        req
    }

    #[test]
    fn concurrency_exceeded_refuses_the_background_child_past_the_bound_and_appends_no_child_spawned()
     {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 5,
            max_concurrent_children: 2,
        });
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent);

        assert!(delegate.begin(&background_request(None)).is_ok());
        assert!(delegate.begin(&background_request(None)).is_ok());
        match delegate.begin(&background_request(None)) {
            Err(DelegateRefusal::ConcurrencyExceeded { running, max }) => {
                assert_eq!(running, 2);
                assert_eq!(max, 2);
            }
            other => panic!("expected ConcurrencyExceeded, got {other:?}"),
        }
        // Exactly the parent plus the TWO accepted children — the refused third call created no
        // session (concurrent-turns.md §6.5: "a `background: true` call refused for concurrency
        // appends no `ChildSpawned`, exactly as a depth refusal does").
        assert_eq!(
            store
                .borrow()
                .list_sessions(10, None, hephaestus_protocol::HiddenFilter::Include)
                .unwrap()
                .len(),
            3,
            "a concurrency-refused begin() must create no child session"
        );
    }

    /// subagents.md §2.2: at most one BLOCKING child ever runs, so `max_concurrent_children`
    /// bounding them would be meaningless — proven directly by setting the bound to ZERO and
    /// showing ordinary (`background: false`) children are unaffected.
    #[test]
    fn concurrency_bound_never_applies_to_blocking_children() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 5,
            max_concurrent_children: 0,
        });
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent);

        assert!(
            delegate.begin(&request(None)).is_ok(),
            "background: false must never consult max_concurrent_children, even at 0"
        );
        assert!(delegate.begin(&request(None)).is_ok());
    }

    /// **Named adversarial scenario: budget accounting extends to detached children.**
    /// `max_children_per_turn` is a CUMULATIVE bound over every child a turn spawns
    /// (subagents.md §6.2) — background and blocking alike, unlike the concurrency bound just
    /// above. Also proves the refused call never reaches `detach`: exactly one `StoreOp::
    /// StartChildTurn` appears on `ops`, from the FIRST (accepted) child, never a second one.
    #[test]
    fn budget_exceeded_also_refuses_a_background_child_and_never_reaches_detach() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 1,
            max_concurrent_children: 5,
        });
        let mut noop = |_msg: ServerMessage| {};
        let (ops, ops_rx) = std::sync::mpsc::channel();
        let mut delegate = TurnDelegate::new(
            Rc::clone(&store),
            Rc::new(RefCell::new(Subscriptions::default())),
            Rc::new(RefCell::new(Connections::new())),
            Rc::new(RefCell::new(&mut noop as &mut dyn FnMut(ServerMessage))),
            None,
            &ingredients,
            &clock,
            None,
            parent,
            None,
            PermissionMode::Ask,
            ops,
        );

        let child = delegate
            .begin(&background_request(None))
            .expect("the first background child is within budget");
        assert!(
            delegate
                .detach(&child, vec![ContentBlock::text("go")])
                .is_ok()
        );

        match delegate.begin(&background_request(None)) {
            Err(DelegateRefusal::BudgetExceeded { spawned, max }) => {
                assert_eq!(spawned, 1);
                assert_eq!(max, 1);
            }
            other => panic!("expected BudgetExceeded, got {other:?}"),
        }

        match ops_rx.try_recv() {
            Ok(crate::controls::Inbound::Store(
                crate::turnsink::StoreOp::StartChildTurn {
                    child: sent_child, ..
                },
                _reply,
            )) => {
                assert_eq!(
                    sent_child, child,
                    "the ONE message on `ops` is the first child's own detach"
                );
            }
            _other => panic!("expected exactly one StartChildTurn"),
        }
        assert!(
            ops_rx.try_recv().is_err(),
            "the budget-refused SECOND call must never reach detach — no second message on ops"
        );
    }

    /// **Named adversarial scenario: a detached child spawning a detached grandchild past the
    /// depth cap is refused with the named error, no orphan turn.** Simulated directly against
    /// `TurnDelegate::begin` (rather than through a real two-hop `task` call, which `max_depth:
    /// 1`'s own catalog-removal would make un-callable in practice — subagents.md §6.1's
    /// "enforcement by absence"): `child_as_parent` stands in for a detached child ALREADY at
    /// depth 1, and this `TurnDelegate` is built over IT as the parent, so its own would-be
    /// child sits at depth 2 — past `max_depth: 1`.
    #[test]
    fn depth_exceeded_refuses_a_detached_childs_own_detached_grandchild_and_no_orphan_turn() {
        let path = temp_dir("grandchild-depth");
        let mut store =
            SessionStore::open(&path, Box::new(FixedClock::new(1_000))).expect("open store");
        let (grandparent, _seq) = store
            .create_session(&path.to_string_lossy(), "known", None, None)
            .expect("create grandparent session");
        let (child_as_parent, _seq) = store
            .create_session(
                &path.to_string_lossy(),
                "known",
                Some(ParentLink {
                    session: grandparent.clone(),
                    at: hephaestus_events::Seq(0),
                }),
                None,
            )
            .expect("create the already-depth-1 session standing in for a detached child");
        let store = Rc::new(RefCell::new(store));
        let ingredients = SubagentTestIngredients {
            subagents: SubagentConfig {
                enabled: true,
                max_depth: 1,
                max_children_per_turn: 5,
                max_concurrent_children: 5,
            },
            build_calls: std::sync::atomic::AtomicU32::new(0),
            fail_from_call: None,
        };
        let clock = hephaestus_core::FixedClock::new(0);
        let mut noop = |_msg: ServerMessage| {};
        let (ops, ops_rx) = std::sync::mpsc::channel();
        let mut delegate = TurnDelegate::new(
            Rc::clone(&store),
            Rc::new(RefCell::new(Subscriptions::default())),
            Rc::new(RefCell::new(Connections::new())),
            Rc::new(RefCell::new(&mut noop as &mut dyn FnMut(ServerMessage))),
            None,
            &ingredients,
            &clock,
            None,
            child_as_parent,
            None,
            PermissionMode::Ask,
            ops,
        );

        match delegate.begin(&background_request(None)) {
            Err(DelegateRefusal::DepthExceeded { depth, max }) => {
                assert_eq!(
                    depth, 2,
                    "a depth-1 detached child's own child sits at depth 2"
                );
                assert_eq!(max, 1);
            }
            other => panic!("expected DepthExceeded, got {other:?}"),
        }
        assert_eq!(
            store
                .borrow()
                .list_sessions(10, None, hephaestus_protocol::HiddenFilter::Include)
                .unwrap()
                .len(),
            2,
            "no grandchild session was created: only the grandparent and the depth-1 stand-in \
             exist"
        );
        assert!(
            ops_rx.try_recv().is_err(),
            "detach must never be reached when begin() itself refused depth — no orphan turn \
             was ever started"
        );
    }

    // ---- `DelegateRequest::parent` is never read ----

    #[test]
    fn begin_ignores_the_cores_placeholder_parent_field() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 5,
            max_concurrent_children: hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
        });
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for(&store, &ingredients, &clock, &mut noop, parent.clone());

        // `request(None)` already sets `parent: SessionId::new("")` — the literal placeholder
        // `core::dispatch::run_delegated` constructs. This test's own point is that `begin`
        // still resolves against `TurnDelegate`'s OWN `parent` field, not this one.
        let child = delegate.begin(&request(None)).expect("begin succeeds");
        let link = store
            .borrow()
            .session_summary(&child)
            .unwrap()
            .parent
            .unwrap();
        assert_eq!(
            link.session, parent,
            "must be TurnDelegate's own parent, not the placeholder"
        );
    }

    /// concurrent-turns-plan.md Task 3c (review section 3, MED): `ChannelTurnDelegate::run`
    /// wired none of `set_controls`/`set_mcp`/`set_compaction_hooks`/`set_tool_hooks` on the
    /// child's `Agent` — a real, tracked gap (`ChannelTurnDelegate`'s own struct doc), not an
    /// oversight this test let slide silently. **Task 4 closed the `set_controls` quarter of
    /// that gap** (`RoutedDelegatedControls`, `run`'s own body) — updated here rather than
    /// deleted, per this test's own instruction: the remaining three (MCP, compaction, tool
    /// hooks) are still Task 8's own scope (Constraint 16's "collapse or wire" instruction).
    /// Grep-shaped, the same idiom `dispatch.rs`'s
    /// `constraint_2_no_lock_over_session_store_and_one_writer_connection` already uses: scans
    /// the PRODUCTION half of this file's own source (everything before `mod tests`, so this
    /// test's own string literals below never self-match) for the `impl Delegate for
    /// ChannelTurnDelegate` block, and fails the moment any of the THREE remaining setters is
    /// actually CALLED there — the signal that Task 8 (compaction/tool hooks/MCP) has closed
    /// the rest of this gap, at which point this test (and the doc comments it pins) should be
    /// updated again, not deleted.
    ///
    /// **Corrected by the coordinator's Task 3c gate (2026-09-19 23:29 run): this test's own
    /// bare-name version was wrong and failed on an unmodified tree.** `run`'s own body names
    /// all four setters by name inside its "No `set_controls`/`set_mcp`/`set_compaction_hooks`/
    /// `set_tool_hooks` — see this type's own doc" comment (this file, just above `run`'s
    /// `agent.run_turn` call) — that comment sits INSIDE the `impl Delegate for
    /// ChannelTurnDelegate` block the scan reads, so a bare `impl_body.contains("set_controls")`
    /// matches the comment that explains the gap, not a call that closes it, and the test failed
    /// against code that has not wired anything. Scanning for the CALL SYNTAX instead —
    /// `agent.set_controls(` etc., `agent` being `run`'s own local `Agent` binding — matches
    /// only a real call (as `TurnDelegate::run`'s own `agent.set_controls(&mut *controls);`
    /// proves the pattern finds a positive when one exists) and is silent on a comment that
    /// merely names the method.
    #[test]
    fn channel_turn_delegate_run_does_not_wire_controls_mcp_compaction_or_tool_hooks_task_4_8_gap()
    {
        let src = include_str!("delegate.rs");
        let production = src.split("\nmod tests").next().unwrap_or(src);
        let impl_body = production
            .split("impl Delegate for ChannelTurnDelegate")
            .nth(1)
            .expect("ChannelTurnDelegate's Delegate impl must exist in production code");
        // `agent.set_controls(` is deliberately NOT in this list any more (Task 4 closed that
        // quarter of the gap) — asserted as present, just below, rather than silently dropped.
        assert!(
            impl_body.contains("agent.set_controls("),
            "concurrent-turns-plan.md Task 4 wires agent.set_controls in ChannelTurnDelegate::\
             run (RoutedDelegatedControls) — if this fails, that call was removed and this \
             test's own history should be consulted before assuming it is safe to leave out"
        );
        // webfetch-plan.md Task 11: the web seam IS wired in a blocking child on the threaded
        // path, asserted present INSIDE `run` (the text after its `fn run(`), not merely
        // somewhere in the impl — a child whose `ToolContext` carries `NoWeb` reports every
        // `webfetch` as "not available in this build", which is the failure this guards.
        let run_body = impl_body
            .split("fn run(")
            .nth(1)
            .expect("ChannelTurnDelegate::run must exist in production code");
        assert!(
            run_body.contains("agent.set_web("),
            "webfetch-plan.md Task 11 wires agent.set_web in ChannelTurnDelegate::run — if this \
             fails, a threaded parent's blocking child has lost the network"
        );
        for missing_call in [
            "agent.set_mcp(",
            "agent.set_compaction_hooks(",
            "agent.set_tool_hooks(",
        ] {
            assert!(
                !impl_body.contains(missing_call),
                "{missing_call} is now called by ChannelTurnDelegate::run — update this test \
                 (and Task 8's own Done line, concurrent-turns-plan.md Constraint 16) rather \
                 than deleting it"
            );
        }
    }

    /// webfetch-plan.md Task 11, the sibling of the test above for the OTHER delegate: a blocking
    /// child spawned by an inline turn gets the web seam too. Grep-shaped, the same idiom, and
    /// scoped with the care the plan asks for: `impl Delegate for ChannelTurnDelegate` comes LATER
    /// in this file than `impl Delegate for TurnDelegate`, so an unbounded slice from the first
    /// impl would also contain the channel delegate's own `agent.set_web(` and the test would pass
    /// on that call alone, whatever `TurnDelegate::run` did. The scan therefore ends where the
    /// channel delegate's impl begins — and the last assertion pins that the slice really does not
    /// reach it, so this cannot silently regress into the unbounded form.
    #[test]
    fn turn_delegate_run_wires_the_web_seam_task_11() {
        let src = include_str!("delegate.rs");
        let production = src.split("\nmod tests").next().unwrap_or(src);
        let after_turn_impl = production
            .split("impl Delegate for TurnDelegate")
            .nth(1)
            .expect("TurnDelegate's Delegate impl must exist in production code");
        let turn_impl = after_turn_impl
            .split("impl Delegate for ChannelTurnDelegate")
            .next()
            .unwrap_or(after_turn_impl);
        assert!(
            !turn_impl.contains("impl Delegate for ChannelTurnDelegate"),
            "the scan must end where ChannelTurnDelegate's impl begins"
        );
        let run_body = turn_impl
            .split("fn run(")
            .nth(1)
            .expect("TurnDelegate::run must exist in production code");
        assert!(
            run_body.contains("agent.set_web("),
            "webfetch-plan.md Task 11 wires agent.set_web in TurnDelegate::run — if this fails, \
             an inline parent's blocking child has lost the network"
        );
    }

    // ---- permission-modes-plan.md Task 7: mode inheritance ----

    /// Direct proof, over [`wrap_child_mode_policy`] itself rather than through a full turn,
    /// that a `Plan`-mode child never lets an `Ask` escape the stack — Ruling P5's contract for
    /// `NoAsk` ("nothing behind it may reach an `Approver`") holds even for a tool `ModePolicy`
    /// does not deny outright (`read` — outside `MUTATING_TOOLS`).
    ///
    /// This is **not** proof that `NoAsk` sits outside `ModePolicy` specifically — permission-
    /// modes.md §4.3 states the opposite for this pair: *"`ModePolicy` never produces `Ask`, so
    /// `NoAsk`'s `Ask -> Deny` fold is never reached through the mode"*, and calls the ordering
    /// "a no-op in one direction" for exactly this reason. Ruling P3(b) is why: in `Plan`,
    /// `ModePolicy` turns ANY non-`Allow` inner decision — `Ask` and `Deny` alike — into its own
    /// `Deny{plan_denial}`, before `NoAsk` ever gets a distinct `Ask` to translate. Reversing the
    /// two decorators would not change this call's outcome (`NoAsk` leaves `Allow`/`Deny`
    /// untouched either way, so `ModePolicy`'s Plan-mode collapse of `Ask`/`Deny` into one
    /// outcome makes the pair commute) — the original version of this test asserted the reverse
    /// claim and was wrong; `ModePolicy` outside `PinningPolicy` (policy.rs's
    /// `mode_policy_outside_a_pin_source_retightens_a_pinned_allow_to_deny`) is where order is
    /// actually load-bearing. What this test *does* prove: the denial text a child observer
    /// sees names the mode (`ModePolicy`'s own `plan_denial`), not `NoAsk`'s generic
    /// "nobody can be asked" text — because `ModePolicy` resolves the call first.
    #[test]
    fn plan_mode_resolves_a_would_be_ask_to_mode_policys_own_denial() {
        struct AlwaysAskPolicy;
        impl Policy for AlwaysAskPolicy {
            fn decide(
                &self,
                _call: &hephaestus_events::ToolCallRef,
                _cwd: &Path,
            ) -> hephaestus_core::PolicyDecision {
                hephaestus_core::PolicyDecision::Ask {
                    summary: "needs a human".to_string(),
                }
            }
        }
        let call = hephaestus_events::ToolCallRef {
            id: hephaestus_events::ToolCallId::new("read1"),
            slot: 0,
            name: "read".to_string(),
            args: serde_json::json!({}),
        };
        let wrapped = wrap_child_mode_policy(PermissionMode::Plan, Box::new(AlwaysAskPolicy));
        match wrapped.decide(&call, &std::env::temp_dir()) {
            hephaestus_core::PolicyDecision::Deny { reason } => {
                assert_eq!(
                    reason,
                    hephaestus_core::plan_denial("read"),
                    "must be ModePolicy's own plan_denial text (Ruling P3(b) resolves the Ask \
                     before NoAsk ever sees it), not NoAsk's generic fold: {reason}"
                );
            }
            other => {
                panic!("expected Deny (the stack must never let this Ask escape), got {other:?}")
            }
        }
    }

    /// permission-modes-plan.md Task 7's "an Ask-mode parent's child behaves exactly as it does
    /// today" requirement, proven directly: `ModePolicy` is the identity function in `Ask`
    /// (`ModePolicy::decide`'s own `Ask => inner` arm), so `wrap_child_mode_policy(Ask, inner)`
    /// must decide IDENTICALLY, call for call, to the pre-Task-7 stack — bare
    /// `NoAsk::new(inner)`. Checked over one call of each shape `AllowlistPolicy::v1()` treats
    /// differently: `Allow` (`write`, unconditional) and `Ask` (`bash` with a program outside
    /// v1's allowlist).
    #[test]
    fn ask_mode_child_policy_decides_identically_to_the_pre_task_7_stack() {
        let cwd = std::env::temp_dir();
        let calls = [
            hephaestus_events::ToolCallRef {
                id: hephaestus_events::ToolCallId::new("c1"),
                slot: 0,
                name: "write".to_string(),
                args: serde_json::json!({"path": "x", "content": "y"}),
            },
            hephaestus_events::ToolCallRef {
                id: hephaestus_events::ToolCallId::new("c2"),
                slot: 1,
                name: "bash".to_string(),
                args: serde_json::json!({"command": "curl example.com"}),
            },
        ];
        for call in &calls {
            let before = hephaestus_core::policy::NoAsk::new(Box::new(AllowlistPolicy::v1()))
                .decide(call, &cwd);
            let after =
                wrap_child_mode_policy(PermissionMode::Ask, Box::new(AllowlistPolicy::v1()))
                    .decide(call, &cwd);
            assert_eq!(
                before, after,
                "call {:?}: Ask-mode wrapping must decide identically to the bare NoAsk stack",
                call.name
            );
        }
    }

    /// A `Provider` that scripts exactly one `write` tool call, then finishes with plain text —
    /// this module's own copy of `dispatch.rs`'s `SequencedProvider`/`PlanDeniesWriteIngredients`
    /// pattern (private to that module; this module needs an independent copy, same reasoning as
    /// `DoneProvider`'s own doc above), fixed to the two-step script the Plan-mode inheritance
    /// test below needs.
    struct WriteThenDoneProvider {
        witness: PrefixWitness,
        scripts:
            std::sync::Mutex<std::collections::VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>,
    }

    impl WriteThenDoneProvider {
        fn new() -> Self {
            let usage = Some(Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            });
            let cache = CacheObservation {
                hit: false,
                unreported: false,
            };
            let call = hephaestus_events::ToolCallRef {
                id: write_call_id(),
                slot: 0,
                name: "write".to_string(),
                args: serde_json::json!({ "path": "notes.txt", "content": "hello" }),
            };
            let scripts = vec![
                vec![
                    Ok(ProviderEvent::ToolCallParsed { block: 0, call }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::ToolUse,
                        usage,
                        cache,
                    }),
                ],
                vec![
                    Ok(ProviderEvent::BlockFinished {
                        block: 0,
                        content: ContentBlock::text("done"),
                    }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::EndTurn,
                        usage,
                        cache,
                    }),
                ],
            ];
            WriteThenDoneProvider {
                witness: PrefixWitness {
                    provider: "write-then-done".to_string(),
                    model: "write-then-done".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                scripts: std::sync::Mutex::new(scripts.into_iter().collect()),
            }
        }
    }

    impl Provider for WriteThenDoneProvider {
        fn name(&self) -> &str {
            "write-then-done"
        }

        fn shape(
            &self,
            _ctx: &hephaestus_events::ModelContext,
            _params: &RequestParams,
            _blobs: &dyn hephaestus_events::BlobSource,
        ) -> Result<ShapedRequest, ProviderError> {
            Ok(ShapedRequest {
                body: serde_json::json!({}),
                witness: self.witness.clone(),
                diagnostics: ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            let script = self.scripts.lock().unwrap().pop_front().expect(
                "WriteThenDoneProvider exhausted: the turn needed more steps than scripted",
            );
            Ok(Box::new(script.into_iter()))
        }
    }

    /// The `ToolCallId` [`WriteThenDoneProvider`]'s scripted call declares — shared with the
    /// test's own assertions so they cannot drift apart (mirrors `dispatch.rs`'s
    /// `plan_denies_write_call_id`).
    fn write_call_id() -> hephaestus_events::ToolCallId {
        hephaestus_events::ToolCallId::new("write1")
    }

    /// `AgentIngredients` for the Plan-mode child-inheritance test below: a `catalog()`
    /// including `task` (mirrors `SubagentTestIngredients`) and a `build()` that always returns
    /// [`WriteThenDoneProvider`] over the REAL `AllowlistPolicy::v1()` — the served path's real
    /// production policy, which `decide`s `Allow` for `write` unconditionally, so this test
    /// proves the eventual denial comes from `ModePolicy`, never from the inner policy already
    /// saying no.
    struct PlanInheritanceIngredients {
        subagents: SubagentConfig,
    }

    impl AgentIngredients for PlanInheritanceIngredients {
        fn build(
            &self,
            cwd: &Path,
            model: &str,
        ) -> Result<
            (
                Vec<Box<dyn Provider>>,
                Vec<Box<dyn Tool>>,
                Box<dyn Policy>,
                Box<dyn Approver>,
                SessionConfig,
            ),
            String,
        > {
            Ok((
                vec![Box::new(WriteThenDoneProvider::new())],
                self.catalog(),
                Box::new(AllowlistPolicy::v1()),
                Box::new(DenyingApprover),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: model.to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                        reasoning_effort: None,
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }

        fn catalog(&self) -> Vec<Box<dyn Tool>> {
            let mut tools = hephaestus_core::catalog();
            tools.push(Box::new(hephaestus_core::TaskTool));
            tools
        }

        fn subagents(&self) -> SubagentConfig {
            self.subagents
        }
    }

    /// The `rig()` analogue for the Plan-mode inheritance test: identical shape, over
    /// [`PlanInheritanceIngredients`] instead of `SubagentTestIngredients`.
    fn plan_rig() -> (
        Rc<RefCell<SessionStore>>,
        PlanInheritanceIngredients,
        hephaestus_core::FixedClock,
        SessionId,
    ) {
        let path = temp_dir("plan-rig");
        let mut store =
            SessionStore::open(&path, Box::new(FixedClock::new(1_000))).expect("open store");
        let (parent, _seq) = store
            .create_session(&path.to_string_lossy(), "known", None, None)
            .expect("create parent session");
        (
            Rc::new(RefCell::new(store)),
            PlanInheritanceIngredients {
                subagents: SubagentConfig {
                    enabled: true,
                    max_depth: 5,
                    max_children_per_turn: 5,
                    max_concurrent_children:
                        hephaestus_core::config::SUBAGENT_MAX_CONCURRENT_CHILDREN,
                },
            },
            hephaestus_core::FixedClock::new(0),
            parent,
        )
    }

    /// The `delegate_for()` analogue that lets a test choose the parent's captured mode —
    /// `delegate_for` itself stays hardcoded to `PermissionMode::Ask` (every existing test in
    /// this module uses it, and their behaviour staying byte-identical after Task 7 IS this
    /// module's own proof that an Ask-mode parent's child is unaffected).
    fn delegate_for_mode<'a>(
        store: &Rc<RefCell<SessionStore>>,
        ingredients: &'a dyn AgentIngredients,
        clock: &'a hephaestus_core::FixedClock,
        emit: &'a mut dyn FnMut(ServerMessage),
        parent: SessionId,
        mode: PermissionMode,
    ) -> TurnDelegate<'a, 'a> {
        TurnDelegate::new(
            Rc::clone(store),
            Rc::new(RefCell::new(Subscriptions::default())),
            Rc::new(RefCell::new(Connections::new())),
            Rc::new(RefCell::new(emit)),
            None,
            ingredients,
            clock,
            None,
            parent,
            None,
            mode,
            // concurrent-turns-plan.md Task 8: see `delegate_for`'s own comment on the identical
            // throwaway channel — these mode tests exercise `run` only.
            std::sync::mpsc::channel().0,
        )
    }

    /// permission-modes-plan.md Task 7 (spec §4.3 Ruling P5, §9's subagents row, subagents.md
    /// §5.3): a `Plan`-mode parent's child denies `write` — the SAME `plan_denial` text a
    /// top-level turn gets (`dispatch.rs`'s own
    /// `plan_mode_denies_write_in_the_served_path_with_no_approval_asked`, mirrored here one
    /// level down) — with no `ApprovalRequested` anywhere in the child's log, and the child's
    /// log carries zero `PermissionModeChanged` events (spec §13.1 Q5): a child never appends
    /// one of its own, and inherits the mode purely as a constructor argument.
    #[test]
    fn plan_mode_parent_denies_child_write_with_no_approval_asked_and_no_mode_event() {
        let (store, ingredients, clock, parent) = plan_rig();
        let mut noop = |_msg: ServerMessage| {};
        let mut delegate = delegate_for_mode(
            &store,
            &ingredients,
            &clock,
            &mut noop,
            parent,
            PermissionMode::Plan,
        );

        let child = delegate.begin(&request(None)).expect("begin succeeds");
        let result = delegate.run(&child, vec![ContentBlock::text("write something")]);
        assert_eq!(result.outcome, ChildOutcome::Completed);

        let events = store
            .borrow()
            .get_events(&child, hephaestus_events::Seq(0), 100, None)
            .unwrap();

        assert!(
            !events.iter().any(|e| matches!(
                &e.body,
                hephaestus_events::EventBody::Journal(
                    hephaestus_events::JournalEvent::ApprovalRequested { .. }
                )
            )),
            "Plan must deny `write` inside the policy stack before any Ask is reached"
        );
        assert!(
            !events.iter().any(|e| matches!(
                &e.body,
                hephaestus_events::EventBody::Journal(
                    hephaestus_events::JournalEvent::PermissionModeChanged { .. }
                )
            )),
            "a child must never append its own PermissionModeChanged (spec §13.1 Q5)"
        );

        let tool_result = events
            .iter()
            .find_map(|e| match &e.body {
                hephaestus_events::EventBody::Surface(
                    hephaestus_events::SurfaceEvent::ToolResult(r),
                ) if r.call == write_call_id() => Some(r.clone()),
                _ => None,
            })
            .expect("write's ToolResult must have landed");
        match &tool_result.outcome {
            hephaestus_events::ToolOutcome::Synthetic { reason, message } => {
                assert_eq!(*reason, hephaestus_events::SyntheticReason::Denied);
                assert_eq!(
                    *message,
                    hephaestus_core::plan_denial("write"),
                    "the denial text must be plan_denial's own, verbatim, unchanged one level \
                     down"
                );
            }
            other => panic!("expected Synthetic{{Denied}}, got {other:?}"),
        }
    }
}
