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
use std::sync::mpsc::Sender;

use hephaestus_core::{Agent, Delegate, DelegateRefusal, DelegateRequest, DelegateResult};
use hephaestus_events::{
    ChildOutcome, ContentBlock, ModelContext, NodeBody, ParentLink, SessionId, TurnEndReason,
    TurnId, TurnTrigger,
};
use hephaestus_protocol::ServerMessage;

use crate::dispatch::{AgentIngredients, Connections, ServerCompactionHooks, StoreSink};
use crate::store::{SessionStore, StoreError};
use crate::subscriptions::Subscriptions;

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
            child_depths: Vec::new(),
            controls,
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
        if child_depth >= self.cfg.max_depth {
            tools.retain(|t| t.name() != hephaestus_core::config::TASK_TOOL_NAME);
        }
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
        self.child_depths.push((child.clone(), child_depth));
        Ok(child)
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
        let (providers, mut tools, policy, _approver, cfg) =
            match self.ingredients.build(&cwd, &summary.model) {
                Ok(parts) => parts,
                Err(detail) => {
                    return DelegateResult {
                        outcome: ChildOutcome::Failed,
                        final_message: format!("could not build the child's agent: {detail}"),
                    };
                }
            };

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
        if child_depth >= self.cfg.max_depth {
            tools.retain(|t| t.name() != hephaestus_core::config::TASK_TOOL_NAME);
        }

        // subagents.md §5.2/§12.1: every call the child's policy would have asked an operator
        // about collapses to a `Deny` carrying the summary — nobody can be asked on behalf of a
        // child session. `NoAsk` wraps whatever `build` returned; `remember` is an explicit
        // no-op on `NoAsk` itself, so no pin a child earns can widen what the parent (or a
        // sibling) gets unattended next time (`hephaestus_core::policy::NoAsk`'s own doc).
        let policy: Box<dyn hephaestus_core::Policy> =
            Box::new(hephaestus_core::policy::NoAsk::new(policy));

        // subagents.md §12.1: the child's MCP access is the parent's — the SAME
        // `&dyn McpOperations` `dispatch_submit_turn` hands the parent's own `Agent`, read fresh
        // here through the identical `AgentIngredients::mcp()` call.
        let mcp_handle = self.ingredients.mcp();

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
        agent.set_controls(&mut *controls);
        if let Some((ops, _)) = &mcp_handle {
            agent.set_mcp(&**ops);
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
fn final_assistant_text(context: &ModelContext) -> String {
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
        }
    }

    // ---- begin(): depth, budget, model resolution ----

    #[test]
    fn depth_exceeded_refuses_before_any_child_exists() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 0,
            max_children_per_turn: 5,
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

    // ---- run(): the total contract, and the outcome mapping ----

    #[test]
    fn run_completes_and_reads_back_the_final_assistant_text() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 5,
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

    // ---- `DelegateRequest::parent` is never read ----

    #[test]
    fn begin_ignores_the_cores_placeholder_parent_field() {
        let (store, ingredients, clock, parent) = rig(SubagentConfig {
            enabled: true,
            max_depth: 5,
            max_children_per_turn: 5,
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
}
