//! The turn loop (core spec §4): pi's two-level loop, assembled from every earlier task.
//!
//! ```text
//! turn/submit ──▶ TurnStarted { turn, trigger }
//!                   │
//!                   ├─▶ StepStarted { step: (turn, k) }
//!                   │     prelude: drain steer queue → UserMessage(s)
//!                   │     run_step (Task 6/6.5): request, overlap, gate, batch, evict
//!                   │     StepEnded
//!                   │
//!                   ├─▶ more steps while stop_reason == ToolUse
//!                   │
//!                   └─▶ follow-up queue non-empty? → reopen with another step
//!                       else TurnEnded { turn, reason }
//! ```
//!
//! The INNER loop runs while the last step's `stop_reason == ToolUse`. The OUTER loop, once the
//! agent would otherwise stop, drains `follow_up`; a non-empty drain reopens the SAME turn with
//! another step (test 3) rather than starting a new one. `MAX_STEPS_PER_TURN` caps the inner
//! loop's total step count, turn-wide.
//!
//! ## `TurnEndReason` mapping
//!
//! `EndTurn` / `StopSequence` → `Completed`; `MaxTokens` with no declared calls → `Completed`
//! (the model simply ran out of room); the step budget → `MaxSteps`; the recovery ladder's
//! `Abort` → `Aborted`; a terminal unrecovered error → `Error`. **`Interrupted` is never
//! constructed anywhere in this crate** — it belongs to crash recovery alone (server spec §4.2),
//! and this module emitting it would destroy the one signal that unambiguously means "the
//! process died" (test 5 greps this file's own source to hold the line).
//!
//! Two `StopReason` variants the plan's mapping text does not name — `Refusal` and (the
//! `StopReason`, not `TurnEndReason`) `Aborted` — still need a place in an exhaustive match (no
//! `_` arm, matching this crate's standing convention in `recovery::recovery_for`). `Refusal`
//! and `StopReason::Error` both become `TurnEndReason::Error` (a terminal condition the ladder
//! never decided, as opposed to one it did); `StopReason::Aborted` becomes
//! `TurnEndReason::Aborted`. See [`terminal_reason`].
//!
//! ## `MaxTokens` with declared calls — the truncated-batch path
//!
//! [`crate::step::StepOutcome::batch_invalidated`] is what tells this loop whether to call
//! [`crate::recovery::void_batch`] — see that field's own doc for why `stop_reason` and `calls`
//! alone are not a safe enough signal. A voided batch does not end the turn: the model gets to
//! retry with a fresh step, the same treatment `ToolUse` gets.
//!
//! ## Steering
//!
//! `steer` drains into every step opened by the INNER loop (i.e. every step after the first,
//! whenever the previous step's `stop_reason == ToolUse` or its batch was voided). `follow_up`
//! drains only into a step opened by the OUTER loop reopening the turn. A step's prelude is
//! drained from exactly one of the three sources — the turn's own initiating content (step 0),
//! `steer`, or `follow_up` — never more than one: [`crate::steering::drain_steer`] and
//! [`crate::steering::drain_follow_up`] both number their `UserMessage`s from slot 0, so
//! draining two sources into the same step would collide on slot 0 (`AppendError::DuplicateSlot`)
//! whenever both happened to be non-empty at once. Restricting each step to one source is what
//! keeps that collision unreachable rather than merely unlikely.

use std::time::Duration;

use hephaestus_events::{
    ContentBlock, ErrorClass, EventBody, JournalEvent, LatencyPhase, MetricSample, PermissionMode,
    Recovery, Seq, SteerChannel, SteerItemId, StepId, StopReason, SurfaceEvent, TurnEndReason,
    TurnId, TurnTrigger, UserMessage, UserOrigin,
};
use hephaestus_providers::PrefixWitness;
use hephaestus_providers::{Provider, TurnInterrupt};
use hephaestus_sandbox::PolicyError;
use hephaestus_tools::{
    LocalFsOperations, McpOperations, Tool, ToolContext, UserOperations, WebOperations,
};

use crate::approver::Approver;
use crate::compaction::{
    self, CompactionHooks, NoHooks, PassRequest, SummaryBreaker, TokenHistory,
};
use crate::config::{EXEC_TIMEOUT, MAX_STEPS_PER_TURN, SessionConfig};
use crate::controls::{ControlEvent, TurnControls};
use crate::delegate::Delegate;
use crate::hooks::{NoToolHooks, ToolHooks};
use crate::policy::Policy;
use crate::recovery::{backoff, recovery_for, void_batch};
use crate::sandboxed::{ExecObserver, ObservedExec, SandboxedExec, session_sandbox_policy};
use crate::sink::{Clock, EventSink, SinkError};
use crate::steering::SteeringQueues;
use crate::step::{StepError, StepOutcome, run_step_interruptible};

/// Why [`Agent::run_turn`] could not run to completion at all — as distinct from
/// [`TurnEndReason`], which is a LEGITIMATE, LOGGED way a turn ends (`TurnEnded` was appended
/// either way, and `run_turn` still returns `Ok`). This is reserved for the one case core spec
/// §3.1/§8.1 carves out of the recovery ladder entirely: a [`SinkError`]. `Storage` means core
/// cannot append anything further, including the very `TurnEnded` this function would otherwise
/// close the turn with; `Invariant` means core built an illegal event — a bug, not safe to keep
/// building on. Neither is retried and neither reaches [`crate::recovery::recovery_for`].
#[derive(Clone, PartialEq, Debug)]
pub struct TurnError {
    /// The sink failure that stopped the turn cold.
    pub sink: SinkError,
}

impl std::fmt::Display for TurnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "turn aborted without logging: {}", self.sink)
    }
}

impl std::error::Error for TurnError {}

impl From<SinkError> for TurnError {
    fn from(sink: SinkError) -> Self {
        TurnError { sink }
    }
}

/// What one attempt at a step produced: either it ran (successfully or via the recovery ladder
/// retrying in place), or the ladder decided to give up on the whole turn.
enum StepAttempt {
    /// `run_step` returned an outcome — possibly after some number of in-place retries.
    Ran(StepOutcome),
    /// The recovery ladder reached `Recovery::Abort` for a provider failure it could not work
    /// around. The caller ends the turn as `TurnEndReason::Aborted`.
    Aborted,
}

/// One prelude message [`Agent::run_turn`] appends ahead of the human's own content, at the
/// session's first step (skills.md §4.4's table: memory injections at slots `0..M`, the skill
/// catalog at `M`, expanded skill bodies at `M+1..M+K` — each row of that table is one
/// `PreludeInjection` in the `Vec` `run_turn` takes, in the order the table lists them). Not a
/// `UserMessage` itself — `run_turn` is what stamps in the `step` and the `slot` skills.md §4.4
/// assigns; this only carries what varies per row: who it is attributed to and what it says.
#[derive(Clone, PartialEq, Debug)]
pub struct PreludeInjection {
    /// Who this prelude message is attributed to (e.g. `UserOrigin::Skill` for an expanded
    /// skill body). Never `UserOrigin::Human` in practice — that origin is reserved for the
    /// human's own content, always the LAST prelude slot (Global Constraint 20) — but
    /// `run_turn` does not enforce that; it is a caller discipline, not a type-level one.
    pub origin: UserOrigin,
    /// The injected content, verbatim.
    pub content: Vec<ContentBlock>,
}

/// `TurnTrigger` → the `UserOrigin` the turn's initiating content is attributed to as its first
/// step's prelude `UserMessage`. `UserInput` and `FollowUp` map onto their like-named
/// `UserOrigin`; `Resume` is still a human-originated message (the session picking back up, not
/// a harness-synthesized one) so it maps to `Human`; `Replay` — driven from the log, not live —
/// maps to `Synthetic`, since no human keystroke produced this particular re-drive. Exhaustive,
/// no `_` arm, matching this crate's standing convention.
fn origin_for_trigger(trigger: TurnTrigger) -> UserOrigin {
    match trigger {
        TurnTrigger::UserInput => UserOrigin::Human,
        TurnTrigger::FollowUp => UserOrigin::FollowUp,
        TurnTrigger::Resume => UserOrigin::Human,
        TurnTrigger::Replay => UserOrigin::Synthetic,
    }
}

/// `StopReason` → `TurnEndReason` for every stop that ends the turn outright (core spec §4).
/// `ToolUse` and a truncated `MaxTokens` batch never reach this function — the caller continues
/// the inner loop for both before consulting it. Exhaustive, no `_` arm: a thirteenth
/// `StopReason` must fail to compile here, not silently fall through.
fn terminal_reason(stop: StopReason, calls_empty: bool) -> TurnEndReason {
    match stop {
        StopReason::EndTurn | StopReason::StopSequence => TurnEndReason::Completed,
        StopReason::MaxTokens => {
            if calls_empty {
                TurnEndReason::Completed
            } else {
                // The caller already handles `batch_invalidated` before reaching here, and
                // `ToolBatchInvalidated`'s contract (providers spec §3.3) is that it always
                // precedes exactly this shape of `Finished`. Nothing proves the combination
                // "MaxTokens, declared calls, but NOT invalidated" unreachable, so this is the
                // honest degrade rather than a silently wrong `Completed`.
                debug_assert!(
                    false,
                    "MaxTokens with declared calls but batch_invalidated == false: an anomalous \
                     provider shape core has no defined handling for"
                );
                TurnEndReason::Error
            }
        }
        StopReason::ToolUse => {
            unreachable!("the caller continues the inner loop on ToolUse before calling this")
        }
        StopReason::Refusal | StopReason::Error => TurnEndReason::Error,
        StopReason::Aborted => TurnEndReason::Aborted,
    }
}

/// pi's two-level agent loop (design.md 1.5), assembled from every prior task: `step` (the
/// request/overlap/gate/batch machinery), `recovery` (the ladder and the truncated-batch void),
/// `steering` (both channels), and `session`/`eviction`/`policy`/`sandboxed` underneath those.
///
/// Holds the per-session seams (`sink`, `clock`, the provider list, the tool catalog, the
/// policy, the approver, `cfg`) plus state carried across STEPS within one turn: the steering
/// queues, the cache-prefix witness, and the provider rotation index.
///
/// **Correction (2026-09-03, skills.md's own Skills experiment row in
/// [docs/experiments/README.md](../../../docs/experiments/README.md)):** this doc used to claim
/// that state is carried "across steps and turns" — false for every production caller. Both
/// `server::dispatch_submit_turn` and `server::delegate::TurnDelegate::run` construct a fresh
/// `Agent` (via [`Agent::new`]) for every `turn/submit`/child turn, so nothing on `self` — the
/// cache-prefix `witness` above all — is ever actually observed across two separate turns; it
/// is observed across the steps of ONE turn and then dropped with the `Agent` when that turn
/// ends. See the `witness` field's own doc, just below, for the measured consequence.
pub struct Agent<'a> {
    sink: &'a mut dyn EventSink,
    clock: &'a dyn Clock,
    providers: Vec<Box<dyn Provider>>,
    provider_index: usize,
    tools: Vec<Box<dyn Tool>>,
    fs: Box<dyn hephaestus_tools::FsOperations>,
    exec: SandboxedExec,
    exec_observer: Option<&'a dyn ExecObserver>,
    policy: Box<dyn Policy>,
    approver: Box<dyn Approver>,
    cfg: SessionConfig,
    queues: SteeringQueues,
    /// The cache-prefix witness a step's `Provider::shape` call produces and the next step's
    /// `attribute_cache_break` compares against — but only ever the NEXT STEP OF THE SAME TURN.
    /// **Measured gap (skills.md's Skills experiment, docs/experiments/README.md's Skills row,
    /// 2026-09-03):** `dispatch_submit_turn` and `TurnDelegate::run` each build a fresh `Agent`
    /// (`Agent::new` always starts this field at `None`) per `turn/submit`/child turn, so a
    /// SECOND turn in the same session never sees a first turn's witness — every second-turn
    /// cache-break observed in that measurement reports `break_reason: "first_request"`, never
    /// a hit, regardless of what the provider's own cache actually did. Not restructured here:
    /// this is a recorded, open question (docs/design/core-crate.md's open questions), not a
    /// bug fixed in passing — see that doc for why threading a witness across `Agent`
    /// boundaries needs its own decision (server would have to persist and re-inject it, which
    /// is a different shape of change than anything this field's existing callers expect).
    witness: Option<PrefixWitness>,
    /// The turn-boundary control seam (server spec §6.4.5c, server-split-plan.md Task 6):
    /// `None` (the default — equivalent to [`crate::controls::NoControls`]) unless the caller
    /// wired a live transport via [`Agent::set_controls`]. Polled once at the top of each step
    /// loop iteration, before `StepStarted`.
    controls: Option<&'a mut dyn TurnControls>,
    interrupt: Option<TurnInterrupt>,
    /// The two `MetricSample::Tokens { input, .. }` counts the preventive trigger needs
    /// (compaction.md §2.3, §2.4, compaction-plan.md Task 8): the session's first observed
    /// usage (the frozen preamble's cost) and its newest. Updated wherever a step's `Usage` is
    /// observed — see [`Agent::run_turn`]'s loop, mirroring the same `Some(usage)` condition
    /// `step.rs` uses to decide whether to append `MetricSample::Tokens` at all, so the two
    /// stay in lockstep without `core` ever reading its own log for this (core spec §3.1).
    /// Never updated from a compaction pass's own summarization request (compaction.md §4.4:
    /// "the session's own most recent measurement" means the ordinary step loop, not the
    /// narrowed summarizer request).
    tokens: TokenHistory,
    /// Tier 2's per-session circuit breaker (compaction.md §4.6). Lives on `Agent`, not passed
    /// in, because it is per-session state carried across every step and turn — the same
    /// standing `controls`/`witness` already have.
    summary_breaker: SummaryBreaker,
    /// The post-compaction hook seam (compaction.md §8.1, M3, compaction-plan.md Task 8):
    /// `None` (the default — equivalent to [`crate::compaction::NoHooks`]) unless the caller
    /// wired one via [`Agent::set_compaction_hooks`]. Called at most once per completed
    /// compaction pass, immediately after that pass's `CompactionCompleted`.
    compaction_hooks: Option<&'a mut dyn CompactionHooks>,
    /// The `Delegate` seam (subagents.md §8.2, §8.3, Task 4): `None` (the default — no session
    /// runs subagents unless wired) unless the caller wires one via [`Agent::set_delegate`].
    /// The exact same shape as `controls` and `compaction_hooks` above it: a separate setter
    /// rather than a constructor parameter, so `Agent::new`'s signature — and every existing
    /// call site — is untouched (server-crate.md §6.4.5c's `set_controls` precedent). Passed to
    /// [`crate::step::run_step`] once per step, reborrowed via `as_deref_mut()` the same way
    /// [`Agent::run_compaction_pass`] reborrows `compaction_hooks`.
    delegate: Option<&'a mut dyn Delegate>,
    /// The MCP seam (mcp.md §2.5, mcp-plan.md Task 10): `None` (the default) unless the caller
    /// wires a live pool via [`Agent::set_mcp`]. Every `ToolContext` this `Agent` builds passes
    /// `mcp.unwrap_or(&hephaestus_tools::NoMcpServers)`, so a session that never calls
    /// `set_mcp` behaves byte-identically to before this seam existed — the same shape as
    /// `controls`, `compaction_hooks`, and `delegate` above it.
    mcp: Option<&'a dyn McpOperations>,
    /// The web seam (webfetch.md §7.5, webfetch-plan.md Task 8): `None` (the default) unless the
    /// caller wires a live fetcher via [`Agent::set_web`]. Every `ToolContext` this `Agent`
    /// builds passes `web.unwrap_or(&hephaestus_tools::NoWeb)`, so a session that never calls
    /// `set_web` behaves byte-identically to before this seam existed — the same shape as `mcp`
    /// above it.
    web: Option<&'a dyn WebOperations>,
    /// The user seam (the T3a brief, 2026-10-06): `None` (the default) unless the caller wires one
    /// via [`Agent::set_user`]. Every `ToolContext` this `Agent` builds passes
    /// `user.unwrap_or(&hephaestus_tools::NoUser)`, so a session that never calls `set_user` —
    /// a child session above all, which cannot reach a human (subagents.md §5.3) — answers every
    /// question `NobodyToAsk`: the same shape as `web` above it.
    user: Option<&'a dyn UserOperations>,
    /// The `ToolHooks` seam (hooks.md §4.2, hooks-plan.md Task 5): `None` (the default —
    /// equivalent to [`crate::hooks::NoToolHooks`]) unless the caller wires one via
    /// [`Agent::set_tool_hooks`]. Passed to [`crate::step::run_step`] once per step and to
    /// [`crate::dispatch::run_delegated`] for an inline `task` call, mirroring
    /// `compaction_hooks`'s own `as_deref_mut()` reborrow shape.
    tool_hooks: Option<&'a mut dyn ToolHooks>,
}

impl<'a> Agent<'a> {
    /// Builds an `Agent` for one session. `providers` must be non-empty — `Recovery::Rotate`
    /// has nothing to rotate to otherwise, and that is a caller (session-construction)
    /// precondition, not a runtime condition `run_turn` can recover from, mirroring
    /// `SandboxedExec::new`'s own precondition on `/bin/bash` existing.
    ///
    /// Builds the one `SandboxedExec` this session's `bash` calls will ever run through
    /// (core spec §6.3) — the only place a session's process sandbox is constructed.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sink: &'a mut dyn EventSink,
        clock: &'a dyn Clock,
        providers: Vec<Box<dyn Provider>>,
        tools: Vec<Box<dyn Tool>>,
        policy: Box<dyn Policy>,
        approver: Box<dyn Approver>,
        cfg: SessionConfig,
    ) -> Result<Self, PolicyError> {
        let exec = SandboxedExec::new(&cfg.cwd)?;
        let drain_mode = cfg.drain_mode;
        Ok(Agent {
            sink,
            clock,
            providers,
            provider_index: 0,
            tools,
            fs: Box::new(LocalFsOperations),
            exec,
            exec_observer: None,
            policy,
            approver,
            cfg,
            queues: SteeringQueues::new(drain_mode),
            witness: None,
            controls: None,
            interrupt: None,
            tokens: TokenHistory::default(),
            summary_breaker: SummaryBreaker::new(),
            compaction_hooks: None,
            delegate: None,
            mcp: None,
            web: None,
            user: None,
            tool_hooks: None,
        })
    }

    /// Record evidence for commands the user selected. No effect on dispatch or permissions.
    pub fn set_exec_observer(&mut self, observer: &'a dyn ExecObserver) {
        self.exec_observer = Some(observer);
    }

    /// Narrow filesystem access for a turn without bypassing normal tool dispatch.
    pub fn set_filesystem(&mut self, fs: Box<dyn hephaestus_tools::FsOperations>) {
        self.fs = fs;
    }

    /// Wires one live turn's Stop signal into every possible provider, including
    /// recovery fallbacks. Steers and approvals still use their ordered control queue.
    pub fn set_interrupt(&mut self, interrupt: TurnInterrupt) {
        for provider in &mut self.providers {
            provider.set_interrupt(interrupt.clone());
        }
        self.interrupt = Some(interrupt);
    }

    /// Wires the turn-boundary control seam (server spec §6.4.5c, server-split-plan.md
    /// Task 6). A separate setter — not an eighth `Agent::new` parameter — so every existing
    /// constructor call site compiles unchanged and an `Agent` without a live transport
    /// behaves byte-identically to before this seam existed.
    pub fn set_controls(&mut self, controls: &'a mut dyn TurnControls) {
        self.controls = Some(controls);
    }

    /// Wires the post-compaction hook seam (compaction.md §8.1, compaction-plan.md Task 8). A
    /// separate setter — not a ninth `Agent::new` parameter, for the same reason
    /// [`Agent::set_controls`] is one — so every existing constructor call site compiles
    /// unchanged and an `Agent` that never calls this behaves byte-identically to one wired
    /// with [`crate::compaction::NoHooks`].
    pub fn set_compaction_hooks(&mut self, hooks: &'a mut dyn CompactionHooks) {
        self.compaction_hooks = Some(hooks);
    }

    /// Wires the `Delegate` seam (subagents.md §8.2, §8.3, Task 4). A separate setter — not an
    /// `Agent::new` parameter, for the exact reason [`Agent::set_controls`] is one
    /// (server-crate.md §6.4.5c) — so every existing constructor call site compiles unchanged
    /// and an `Agent` that never calls this behaves byte-identically to one with no `Delegate`
    /// wired: a `task` call still passes `orchestrator::gate` like any other call (Global
    /// Constraint 6), then records a `ToolFailure::failed` naming that this server does not run
    /// subagents (`crate::dispatch::run_delegated`'s own doc) — never routed to `start_call`
    /// and never an unresolved-tool result, because `task` WAS advertised.
    pub fn set_delegate(&mut self, delegate: &'a mut dyn Delegate) {
        self.delegate = Some(delegate);
    }

    /// Wires the MCP seam (mcp.md §2.5, mcp-plan.md Task 10). A setter and not a seventh
    /// `Agent::new` parameter — copying [`Agent::set_controls`]'s own recorded reason verbatim:
    /// "so every existing constructor call site compiles unchanged and an `Agent` without a
    /// live transport behaves byte-identically to before this seam existed."
    pub fn set_mcp(&mut self, mcp: &'a dyn McpOperations) {
        self.mcp = Some(mcp);
    }

    /// Wires the web seam (webfetch.md §7.5, webfetch-plan.md Task 8). A setter and not an
    /// `Agent::new` parameter — copying [`Agent::set_mcp`]'s own recorded reason verbatim: "so
    /// every existing constructor call site compiles unchanged and an `Agent` without a live
    /// transport behaves byte-identically to before this seam existed."
    pub fn set_web(&mut self, web: &'a dyn WebOperations) {
        self.web = Some(web);
    }

    /// Wires the user seam (the T3a brief, 2026-10-06). A setter and not an `Agent::new`
    /// parameter, for [`Agent::set_web`]'s recorded reason: every existing constructor call site
    /// compiles unchanged and an `Agent` that never calls this behaves byte-identically to one
    /// with [`hephaestus_tools::NoUser`] wired — an `ask_user` call answers that nobody is
    /// available to answer.
    pub fn set_user(&mut self, user: &'a dyn UserOperations) {
        self.user = Some(user);
    }

    /// Wires the `ToolHooks` seam (hooks.md §4.2, hooks-plan.md Task 5). A separate setter —
    /// not an `Agent::new` parameter, for the exact reason [`Agent::set_compaction_hooks`] is
    /// one — so every existing constructor call site compiles unchanged and an `Agent` that
    /// never calls this behaves byte-identically to one wired with
    /// [`crate::hooks::NoToolHooks`].
    pub fn set_tool_hooks(&mut self, hooks: &'a mut dyn ToolHooks) {
        self.tool_hooks = Some(hooks);
    }

    /// Rebuilds this turn's `SandboxedExec` for `mode` (auto-mode.md §8.2, auto-mode-plan.md
    /// Task 7). Called by the server right after `Agent::new`, with the SAME `mode` value it
    /// wrapped this session's `Policy` with (auto-mode-plan.md Ruling A5) — never a re-read of
    /// the fold in between, so a turn's sandbox and its policy answer for one, single, captured
    /// mode (Global Constraint 17).
    ///
    /// `Agent::new` already built a `SandboxedExec` for `PermissionMode::Ask` (today's shape);
    /// this replaces it outright rather than mutating it in place — `SandboxedExec` exposes no
    /// setter for its own policy, deliberately, since a live `Enforcement` label recorded under
    /// the OLD policy would otherwise survive the switch and misdescribe the next call.
    pub fn set_permission_sandbox(&mut self, mode: PermissionMode) -> Result<(), PolicyError> {
        let policy = session_sandbox_policy(&self.cfg.cwd, mode)?;
        self.exec = SandboxedExec::with_policy(policy);
        Ok(())
    }

    /// Runs one compaction pass in-line (compaction.md §4.7 site (a)): using the turn's own
    /// provider, on the calling thread — no new IO site, "the same call the very next line of
    /// the same loop is about to make." Shared by both automatic triggers: the preventive check
    /// at the top of [`Agent::run_turn`]'s step loop, and the reactive
    /// `Recovery::Compress` arm in [`Agent::run_step_with_recovery`]. `hooks` falls back to a
    /// throwaway [`NoHooks`] when the caller never wired one — mirroring
    /// [`crate::controls::NoControls`]'s own default-seam shape, just resolved here instead of
    /// stored, since `NoHooks` is stateless and a `&mut dyn CompactionHooks` cannot itself be
    /// `Option`-defaulted without a concrete fallback value to point at.
    fn run_compaction_pass(
        &mut self,
        unanswered: &[StepId],
        request: PassRequest,
    ) -> Result<compaction::CompactionOutcome, TurnError> {
        let provider_index = self.provider_index;
        let outcome = match self.compaction_hooks.as_deref_mut() {
            Some(hooks) => compaction::pass(
                self.sink,
                self.clock,
                self.providers[provider_index].as_ref(),
                &self.cfg,
                hooks,
                &mut self.summary_breaker,
                unanswered,
                request,
            )?,
            None => {
                let mut hooks = NoHooks;
                compaction::pass(
                    self.sink,
                    self.clock,
                    self.providers[provider_index].as_ref(),
                    &self.cfg,
                    &mut hooks,
                    &mut self.summary_breaker,
                    unanswered,
                    request,
                )?
            }
        };
        Ok(outcome)
    }

    /// Runs the `Stop` batch (hooks.md §3.1, §4.2, hooks-plan.md Task 6): `hooks` falls back to
    /// a throwaway [`NoToolHooks`] when the caller never wired one via
    /// [`Agent::set_tool_hooks`] — the same "resolve to a concrete default" shape
    /// [`Agent::run_compaction_pass`] uses for `compaction_hooks`, one field over.
    fn run_stop_hook(
        &mut self,
        turn: TurnId,
        stop_hook_active: bool,
    ) -> Result<Option<Vec<ContentBlock>>, TurnError> {
        let block = match self.tool_hooks.as_deref_mut() {
            Some(hooks) => hooks.stop(self.sink, self.clock, turn, stop_hook_active)?,
            None => {
                let mut hooks = NoToolHooks;
                hooks.stop(self.sink, self.clock, turn, stop_hook_active)?
            }
        };
        Ok(block)
    }

    /// Enqueues operator input onto one of the two steering channels (design.md 2.4, core spec
    /// §11). `server` (Task 10) calls this from `turn/steer`/a follow-up submission; core's own
    /// tests use it to simulate one arriving. Durable the instant this returns — see
    /// [`SteeringQueues::enqueue`].
    pub fn enqueue_steer(
        &mut self,
        channel: SteerChannel,
        content: Vec<ContentBlock>,
    ) -> Result<SteerItemId, TurnError> {
        Ok(self
            .queues
            .enqueue(self.sink, self.clock, channel, content)?)
    }

    fn append(&mut self, body: EventBody) -> Result<Seq, TurnError> {
        let now = self.clock.now();
        Ok(self.sink.append(now, body)?)
    }

    /// Runs one turn to completion, appending everything: the turn frame
    /// (`TurnStarted`/`TurnEnded` + `Latency { TurnTotal }`), every step in it, and — via
    /// `run_step` — every request, tool dispatch, gate decision, and eviction inside each step.
    ///
    /// `injections` and `content` together become the turn's first step's prelude
    /// `UserMessage`s (skills.md §4.4, Global Constraint 20): `injections` land, in order, at
    /// slots `0..injections.len()`, and `content` — the human's own, attributed per
    /// [`origin_for_trigger`] — always lands last, at slot `injections.len()`, whether or not
    /// `injections` is empty and whether or not `content` itself is empty (the REPL's bare
    /// `skill <name>` form: injections only, `content` is `vec![]`, and the slot is still
    /// appended — "the human's content is always the last prelude slot" is a statement about
    /// the slot's PRESENCE, not its non-emptiness). `injections` is consumed here, at step 0,
    /// and nowhere else in this function ever reads it again: a step other than 0 has no
    /// variable named `injections` in scope for it to reach, so "an injection on a step other
    /// than 0" is not an expression this signature can even form, let alone run. See the
    /// module docs for the inner/outer loop shape and the `TurnEndReason` mapping.
    pub fn run_turn(
        &mut self,
        turn: TurnId,
        trigger: TurnTrigger,
        injections: Vec<PreludeInjection>,
        content: Vec<ContentBlock>,
    ) -> Result<TurnEndReason, TurnError> {
        let turn_started_at = self.clock.now();
        self.append(EventBody::Journal(JournalEvent::TurnStarted {
            turn,
            trigger,
        }))?;

        let mut step_num: u32 = 0;
        let mut reopen_as_follow_up = false;
        let reason: TurnEndReason;
        // hooks.md §4.2.1, hooks-plan.md Task 6: the previous step's `PostToolUse`
        // `additionalContext`, carried across one loop iteration and injected at the TOP of
        // the next step that actually opens (below), after that step's own
        // injections/drain_steer/drain_follow_up — never at the step that ran the hook, since
        // step N+1 does not exist yet at that point. Dropped, not orphaned, if the turn ends
        // before another step opens (a recorded gap, hooks.md §4.2.1): `HookSettled` is already
        // in the log with `decision: Context`, so the log stays honest.
        let mut pending_hook_context: Vec<ContentBlock> = Vec::new();
        // hooks.md §3.1, §4.2, hooks-plan.md Task 6: consecutive `Stop` blocks honored before
        // the turn ends anyway rather than reopening forever.
        //
        // PROVENANCE: mirrors `hephaestus_hooks::constants::HOOK_STOP_BLOCK_CAP` (claude-code's
        // CHANGELOG naming its own `CLAUDE_CODE_STOP_HOOK_BLOCK_CAP` override, default 8) — not
        // imported, because `ALLOWED["core"]` does not name `hooks` (hooks-plan.md Global
        // Constraint 4: only `server` may depend on `crates/hooks`), so `core` carries its own
        // copy of the same default rather than a dependency edge that does not exist.
        const HOOK_STOP_BLOCK_CAP: u32 = 8;
        let mut consecutive_stop_blocks: u32 = 0;
        // Wrapped in `Option` so the ONE draw below (`.take()`, gated on `step_num == 0`) is
        // the only place in this function that can ever reach the `Vec` a caller passed in:
        // after that draw the slot is `None`, and `step_num` never returns to 0 within a
        // single `run_turn` call (test 5 — "an injection on a step other than 0 is not
        // expressible" — is this, not a runtime check).
        let mut injections = Some(injections);

        loop {
            // The boundary poll (server spec §6.4.5c, server-split-plan.md Task 6): the one
            // place control input enters the loop — at the top of each iteration, before
            // `StepStarted` and before the step budget, because the trait contract promises
            // an `Interrupt`/`Disconnected` returned here WILL end the turn at this boundary.
            // Steers go through the existing durable enqueue path (`SteeringEnqueued` is in
            // the log before `steer_enqueued` reports the minted id back); they drain into
            // the coming step's prelude through the drain sites below, untouched. A live
            // interrupt is an ORDERLY abort: `TurnEndReason::Aborted`, closed by the ordinary
            // `TurnEnded` append after the previous step's results all landed — never the
            // crash-recovery-only reason (Global Constraint 9; `interrupted_is_never_emitted`
            // holds the line).
            let control_events = match self.controls.as_mut() {
                Some(controls) => controls.poll(),
                None => Vec::new(),
            };
            let mut interrupted = false;
            for event in control_events {
                match event {
                    ControlEvent::Steer { channel, content } => {
                        let item = self
                            .queues
                            .enqueue(self.sink, self.clock, channel, content)?;
                        if let Some(controls) = self.controls.as_mut() {
                            controls.steer_enqueued(&item);
                        }
                    }
                    ControlEvent::Interrupt | ControlEvent::Disconnected => {
                        interrupted = true;
                    }
                }
            }
            if interrupted
                || self
                    .interrupt
                    .as_ref()
                    .is_some_and(TurnInterrupt::requested)
            {
                reason = TurnEndReason::Aborted;
                break;
            }

            // Trigger 1, preventive (compaction.md §2.2 rule 1, §2.6, compaction-plan.md
            // Task 8): immediately after the control poll and BEFORE the step budget and
            // `StepStarted`, for exactly the poll's own reason — this is the loop's one
            // step-boundary seam, and it is already the point at which the previous step's
            // tool results have all landed (a step with an unanswered call cannot be inside a
            // legal cut, compaction.md §3.3), so `unanswered` is honestly `&[]` here rather
            // than a query. Ordered AFTER the poll rather than before: an `Interrupt` ends the
            // turn at this boundary outright (the `continue`/`break` above), and a turn that is
            // about to end has nothing left for a compaction pass to buy back — checking
            // control input first avoids a wasted `sink.context()` re-projection on the one
            // iteration that is going to discard it anyway.
            let readiness = compaction::readiness(&self.cfg, &self.tokens);
            if compaction::should_compact(&readiness) {
                self.run_compaction_pass(&[], PassRequest::Measured(self.tokens))?;
            }

            if step_num >= MAX_STEPS_PER_TURN {
                reason = TurnEndReason::MaxSteps;
                break;
            }
            let step = StepId::new(turn.0, step_num);
            self.append(EventBody::Journal(JournalEvent::StepStarted { step }))?;

            if step_num == 0 {
                // The one draw (module doc above): `.take()` leaves `None` behind, so even if
                // this arm were somehow reached a second time in the same call, the `expect`
                // — not a silent no-op — would be what caught it. skills.md §4.4's table:
                // each injection lands at its own slot, in order, before the human's own
                // content, which always lands last (Global Constraint 20) — present at slot
                // `injections.len()` whether or not it, or `injections`, is empty.
                let drawn = injections.take().expect(
                    "step_num == 0 exactly once per run_turn call (step_num only increases), \
                     so this is the injections Option's only draw",
                );
                let mut slot: u16 = 0;
                for injection in drawn {
                    self.append(EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                        step,
                        slot,
                        origin: injection.origin,
                        content: injection.content,
                    })))?;
                    slot += 1;
                }
                self.append(EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                    step,
                    slot,
                    origin: origin_for_trigger(trigger),
                    content: content.clone(),
                })))?;
            } else if reopen_as_follow_up {
                self.queues.drain_follow_up(self.sink, self.clock, step)?;
            } else {
                self.queues.drain_steer(self.sink, self.clock, step)?;
            }
            reopen_as_follow_up = false;

            // hooks.md §4.2.1: injected HERE — after this step's own drain above, at
            // `next_prelude_slot` recomputed live off THIS step's own just-appended state.
            // `compaction::next_prelude_slot` is the same live slot-finder
            // `Agent::run_compaction_pass`'s own `hooks.after` call uses one branch earlier in
            // this same loop (Task 8's `pub(crate)` visibility change is what lets this module
            // call it a second time). A compaction pass and a `PostToolUse` context on the same
            // step boundary both land, in that order, because compaction's own injection
            // already happened above (before `StepStarted`) and this reads the live projection
            // strictly after it.
            if !pending_hook_context.is_empty() {
                let ctx = self.sink.context()?;
                let slot = compaction::next_prelude_slot(&ctx, step);
                self.append(EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                    step,
                    slot,
                    origin: UserOrigin::Synthetic,
                    content: std::mem::take(&mut pending_hook_context),
                })))?;
            }

            let attempt = self.run_step_with_recovery(step)?;
            step_num += 1;

            let mut outcome = match attempt {
                StepAttempt::Aborted => {
                    reason = TurnEndReason::Aborted;
                    break;
                }
                StepAttempt::Ran(outcome) => outcome,
            };
            // Carried into the NEXT iteration's injection above — never appended here, where
            // step N+1 does not exist yet (hooks.md §4.2.1's ruling, the reason this task
            // exists).
            pending_hook_context = std::mem::take(&mut outcome.hook_context);

            // `TokenHistory` bookkeeping (compaction.md §2.3, §2.4, compaction-plan.md Task 8):
            // the same `Some(usage)` condition `step.rs` uses to decide whether to append
            // `MetricSample::Tokens` at all — a `None` usage updates neither field, mirroring
            // that "a zeroed token count is indistinguishable from a free request" is handled
            // by absence, not a zero, on both sides of this seam. The FIRST observed usage in
            // the session is the frozen preamble's cost and is never overwritten again; every
            // observed usage becomes the newest `latest_input`.
            if let Some(usage) = &outcome.usage {
                if self.tokens.preamble_tokens.is_none() {
                    self.tokens.preamble_tokens = Some(usage.input);
                }
                self.tokens.latest_input = Some(usage.input);
            }

            self.append(EventBody::Journal(JournalEvent::StepEnded { step }))?;

            if outcome.stop_reason == StopReason::ToolUse {
                continue;
            }

            if outcome.batch_invalidated {
                void_batch(self.sink, self.clock, step, &outcome.calls)?;
                continue;
            }

            let stop_reason = terminal_reason(outcome.stop_reason, outcome.calls.is_empty());
            // hooks.md §3.1, §4.2, hooks-plan.md Task 6: the `Stop` batch, immediately before
            // `has_pending_follow_up()` below — a block enqueues a follow-up through the
            // EXISTING `SteeringQueues::enqueue`, so the check right after this picks it up the
            // same way it already picks up an operator's own follow-up. No new mechanism, no
            // new event.
            if stop_reason == TurnEndReason::Completed {
                let block = self.run_stop_hook(turn, consecutive_stop_blocks > 0)?;
                if let Some(content) = block {
                    if consecutive_stop_blocks < HOOK_STOP_BLOCK_CAP {
                        consecutive_stop_blocks += 1;
                        self.queues.enqueue(
                            self.sink,
                            self.clock,
                            SteerChannel::FollowUp,
                            content,
                        )?;
                    } else {
                        // hooks.md §3.1, §4.2: the cap is reached — the turn ends instead of
                        // reopening a ninth time. `Recovery::Abort`/`RecoveryApplied` is the
                        // EXISTING generic "the harness deviated from the naive behaviour, and
                        // here is why" event (`step.rs` already reuses it for a shaping
                        // diagnostic) — no new `JournalEvent` variant for this notice.
                        self.append(EventBody::Journal(JournalEvent::RecoveryApplied {
                            recovery: Recovery::Abort,
                            detail: format!(
                                "Stop hook block cap ({HOOK_STOP_BLOCK_CAP}) reached; ending \
                                 the turn instead of reopening it again"
                            ),
                        }))?;
                        consecutive_stop_blocks = 0;
                    }
                } else {
                    consecutive_stop_blocks = 0;
                }
            }
            if stop_reason == TurnEndReason::Completed && self.queues.has_pending_follow_up() {
                reopen_as_follow_up = true;
                continue;
            }
            reason = stop_reason;
            break;
        }

        self.append(EventBody::Journal(JournalEvent::TurnEnded { turn, reason }))?;
        let ended_at = self.clock.now();
        self.append(EventBody::Journal(JournalEvent::Metric {
            sample: MetricSample::Latency {
                phase: LatencyPhase::TurnTotal,
                ms: ended_at.0.saturating_sub(turn_started_at.0),
            },
        }))?;

        Ok(reason)
    }

    /// Runs `step`, climbing the recovery ladder (core spec §8.1) on every `StepError::Provider`
    /// until it either succeeds, or the ladder decides `Recovery::Abort`. `StepError::Sink`
    /// propagates immediately, untouched — spec §8.1: a `SinkError` never enters this ladder.
    ///
    /// `attempt` is 1-indexed and MONOTONIC across the whole step (spec §8.1, amended): a
    /// `Rotate` or `FallBack` advances it to the next rung, it never resets — a linear climb of
    /// `Retry` x[`crate::config::MAX_ATTEMPTS_PER_STEP`] -> `Rotate` -> `FallBack` -> `Abort`
    /// that always terminates. `after_transport_retry` is `core`'s own fact (§9) that the wire
    /// cannot supply, true only immediately after a `Retry` whose failure classified as
    /// `ErrorClass::Transport`.
    fn run_step_with_recovery(&mut self, step: StepId) -> Result<StepAttempt, TurnError> {
        debug_assert!(
            !self.providers.is_empty(),
            "Agent::new's precondition: at least one provider"
        );

        let mut attempt: u32 = 1;
        let mut after_transport_retry = false;

        loop {
            let exec = ObservedExec {
                sandbox: &self.exec,
                step,
                observer: self.exec_observer,
            };
            let tool_ctx = ToolContext {
                cwd: &self.cfg.cwd,
                fs: self.fs.as_ref(),
                exec: &exec,
                exec_timeout: EXEC_TIMEOUT,
                // mcp-plan.md Task 10: `self.mcp` is `None` until a caller wires a live pool
                // via `Agent::set_mcp` (`set_controls`'s own precedent) — defaults to the
                // shipped `NoMcpServers` so a session that never calls `set_mcp` is unchanged.
                mcp: self.mcp.unwrap_or(&hephaestus_tools::NoMcpServers),
                // webfetch-plan.md Task 8: `self.web` is `None` until a caller wires a live
                // fetcher via `Agent::set_web` — the same default-until-wired shape as `mcp`
                // above, so a session that never calls `set_web` is unchanged and `webfetch`
                // answers `WebRefusal::NotConfigured`.
                web: self.web.unwrap_or(&hephaestus_tools::NoWeb),
                // The T3a brief: `self.user` is `None` until a caller wires a live seam via
                // `Agent::set_user` — the same default-until-wired shape as `web` above, so a
                // session that never calls `set_user` answers every `ask_user` call `NobodyToAsk`.
                user: self.user.unwrap_or(&hephaestus_tools::NoUser),
            };
            let provider_index = self.provider_index;
            // hooks.md §4.2, hooks-plan.md Task 5: resolved to a concrete `&mut dyn ToolHooks`
            // here, the same "fall back to a throwaway no-op" shape
            // `Agent::run_compaction_pass` uses for `compaction_hooks` — `run_step` and `gate`
            // beneath it never see an `Option`.
            let mut fallback_hooks = NoToolHooks;
            let hooks: &mut dyn ToolHooks = self
                .tool_hooks
                .as_deref_mut()
                .unwrap_or(&mut fallback_hooks);
            let result = run_step_interruptible(
                self.sink,
                self.clock,
                self.providers[provider_index].as_ref(),
                &self.tools,
                &tool_ctx,
                self.policy.as_ref(),
                self.approver.as_mut(),
                hooks,
                &mut self.witness,
                after_transport_retry,
                step,
                &self.cfg,
                &mut self.delegate,
                self.interrupt.as_ref(),
            );

            let err = match result {
                Ok(outcome) => return Ok(StepAttempt::Ran(outcome)),
                Err(StepError::Sink(sink)) => return Err(TurnError { sink }),
                Err(StepError::Stopped) => {
                    self.append(EventBody::Journal(JournalEvent::StepEnded { step }))?;
                    return Ok(StepAttempt::Aborted);
                }
                Err(StepError::Provider(err)) => err,
            };

            let class = err.class;
            let retry_after_ms = err.retry_after_ms;
            let provider_name = err.provider.clone();
            let recovery = recovery_for(class, attempt);
            let harness_error = err.into_harness_error(recovery);

            self.append(EventBody::Journal(JournalEvent::RequestFailed {
                step,
                error: harness_error.clone(),
            }))?;

            match recovery {
                Recovery::Retry => {
                    let delay = backoff(attempt, retry_after_ms);
                    self.append(EventBody::Journal(JournalEvent::RetryScheduled {
                        attempt,
                        delay_ms: duration_ms(delay),
                        error: harness_error,
                    }))?;
                    if let Some(interrupt) = &self.interrupt {
                        // The Lantern early-Stop failure also applies to long Retry-After
                        // waits. Keep their total delay while checking Stop every 50 ms.
                        let mut remaining = delay;
                        while !remaining.is_zero() && !interrupt.requested() {
                            let slice = remaining.min(Duration::from_millis(50));
                            self.clock.sleep(slice);
                            remaining -= slice;
                        }
                    } else {
                        self.clock.sleep(delay);
                    }
                    after_transport_retry = class == ErrorClass::Transport;
                    attempt += 1;
                }
                Recovery::Rotate => {
                    self.append(EventBody::Journal(JournalEvent::RecoveryApplied {
                        recovery: Recovery::Rotate,
                        detail: format!(
                            "provider {provider_name} failed ({class:?}); rotating to the next \
                             configured provider"
                        ),
                    }))?;
                    self.provider_index = (self.provider_index + 1) % self.providers.len();
                    // §8.1 (amended): the attempt counter is MONOTONIC across the whole step —
                    // `Rotate` advances to the next rung, it does NOT reset. Resetting to 1
                    // here made `FallBack`/`Abort` unreachable: a persistent transient error
                    // would climb Retry x3 -> Rotate -> reset -> Retry x3 -> Rotate -> ...
                    // forever, and `ErrorClass::Auth` (whose ladder is `Rotate` once then
                    // `Abort`) would rotate through every configured provider in an infinite
                    // loop instead of aborting after one rotation.
                    attempt += 1;
                    after_transport_retry = false;
                }
                Recovery::FallBack => {
                    self.append(EventBody::Journal(JournalEvent::RecoveryApplied {
                        recovery: Recovery::FallBack,
                        detail: format!(
                            "provider {provider_name} failed ({class:?}); v1 has no lesser \
                             capability to fall back to (no compaction, spec §1), so this is one \
                             final attempt before the turn aborts"
                        ),
                    }))?;
                    attempt += 1;
                    after_transport_retry = false;
                }
                Recovery::Abort => return Ok(StepAttempt::Aborted),
                Recovery::Compress => {
                    // Trigger 2, reactive (compaction.md §2.5, §0.2's fourth ruling,
                    // compaction-plan.md Task 8): `recovery_for(ContextOverflow, 1)` now
                    // returns this, exactly once per step (`attempt == 1`; `attempt == 2`
                    // answers `Abort`, below, unchanged). `Recovery` still has five variants and
                    // this match still stays exhaustive against all of them without a `_` arm —
                    // only this arm's body changed.
                    //
                    // §4.7's dispatch-path argument, restated for this site because §4.7's own
                    // text was written for the PREVENTIVE site (the paragraph above `Retry`):
                    // this call is made from the SAME step loop, on the SAME thread and call
                    // stack, through the turn's own `Provider` — `run_step_with_recovery` is
                    // what the loop above calls, not a separate dispatch — and the step this
                    // arm is about to re-issue is the very request whose overflow opened this
                    // arm. §4.7 site (a)'s ruling (one blocking call, no thread, no channel)
                    // therefore covers this verbatim; `attempt == 1` is what keeps it from
                    // becoming a loop of such calls, since `recovery_for` never returns
                    // `Compress` again for the same step.
                    //
                    // "No budget arithmetic — the provider already said we were over": unlike
                    // the preventive trigger, this reactive one does not gate on
                    // `should_compact`/`readiness` at all and does not stop tier 1 early at a
                    // computed deficit (`PassRequest::Maximal`, compaction.md §4.4) — there is
                    // no budget to compare a reclaimed-byte count against, only a request that
                    // just failed. The pass's own outcome is not inspected: whether it freed
                    // anything or not, the step is re-issued regardless, and a rejected or
                    // unavailable compaction degrades into today's behaviour rather than a loop
                    // — the re-issued request either succeeds, or fails `ContextOverflow` again
                    // at `attempt == 2`, which this same match answers with `Abort` two lines up
                    // (compaction.md §4.6).
                    self.append(EventBody::Journal(JournalEvent::RecoveryApplied {
                        recovery: Recovery::Compress,
                        detail: format!(
                            "provider {provider_name} failed ({class:?}); compacting to the \
                             retained tail and re-issuing the request once"
                        ),
                    }))?;
                    self.run_compaction_pass(&[], PassRequest::Maximal(self.tokens))?;
                    attempt += 1;
                    after_transport_retry = false;
                }
            }
        }
    }
}

/// `Duration::as_millis` returns `u128`; `JournalEvent::RetryScheduled::delay_ms` is `u64`.
/// Every computed delay comes from [`backoff`], capped well under `u64::MAX` milliseconds, so
/// this never truncates in practice — `unwrap_or(u64::MAX)` is a saturating fallback, not a
/// path this crate expects to take.
fn duration_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::VecDeque;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};

    use hephaestus_events::{
        ApprovalDecision, McpStatus, ModelContext, Preamble, SessionId, SystemPrompt, Timestamp,
        ToolCallId, ToolCallRef, ToolOutcome, validate,
    };
    use hephaestus_providers::{
        CacheObservation, ProviderError, ProviderEvent, ProviderStream, RequestParams,
        ShapedRequest, ShapingDiagnostics, Usage,
    };
    use hephaestus_tools::{
        Answer, AskOutcome, CallOutcome, Question, ResultView, Roster, ServerEntry, ToolFailure,
        ToolOutput, WebOutcome, WebRefusal,
    };

    use crate::approver::RecordingApprover;
    use crate::hooks::HookNarrowing;
    use crate::policy::{AllowlistPolicy, PolicyDecision};
    use crate::sink::{FixedClock, MemorySink};

    // ---- fixtures shared by every test below ----

    fn params() -> RequestParams {
        RequestParams {
            model: "test-model".to_string(),
            max_output_tokens: 1024,
            temperature: None,
            top_p: None,
            stop_sequences: vec![],
            reasoning_effort: None,
        }
    }

    fn witness() -> PrefixWitness {
        PrefixWitness {
            provider: "sequenced".to_string(),
            model: "test-model".to_string(),
            system_digest: 1,
            tools_digest: 1,
            params_digest: 1,
            message_digests: vec![],
        }
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hephaestus-core-turn-test-{label}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn session_config(dir: &Path) -> SessionConfig {
        SessionConfig {
            cwd: dir.to_path_buf(),
            params: params(),
            eviction_dir: dir.join("evicted"),
            drain_mode: hephaestus_events::DrainMode::OneAtATime,
            context_window: None,
        }
    }

    fn sink_with_preamble() -> MemorySink {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        sink
    }

    /// Every turn-level test asserts this — acceptance criterion: "test 6's `validate()`
    /// assertion runs in every turn-level test" (test 6, `turn_validates_clean`, is this
    /// assertion made into its own dedicated test below; this helper is what every OTHER test
    /// also calls).
    fn assert_turn_validates_clean(sink: &MemorySink) {
        assert_eq!(
            validate(sink.log()),
            Ok(()),
            "the turn loop's output must always be a legal log"
        );
    }

    fn finished(
        stop_reason: StopReason,
        calls_empty_hint: bool,
    ) -> Result<ProviderEvent, ProviderError> {
        let _ = calls_empty_hint; // documents intent at call sites; not itself load-bearing
        Ok(ProviderEvent::Finished {
            stop_reason,
            usage: Some(Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            }),
            cache: CacheObservation {
                hit: false,
                unreported: false,
            },
        })
    }

    /// A `BlockFinished` carrying one plain text block. Every script below that ends a step
    /// with a legitimate `StopReason::EndTurn` (as opposed to exercising the anomaly itself)
    /// pairs this ahead of `finished(StopReason::EndTurn, ..)`, so §8.4's empty-response
    /// normalization — a `Finished` with zero content blocks and zero calls — does not mistake
    /// an ordinary "the model said something and stopped" completion for the anomaly.
    fn content_finished_event() -> Result<ProviderEvent, ProviderError> {
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("done"),
        })
    }

    fn tool_call(id: &str, slot: u16, name: &str) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot,
            name: name.to_string(),
            args: serde_json::json!({}),
        }
    }

    fn tool_call_parsed(block: u32, call: ToolCallRef) -> Result<ProviderEvent, ProviderError> {
        Ok(ProviderEvent::ToolCallParsed { block, call })
    }

    /// A no-op `Tool`, standing in for `read`/`bash` wherever a test needs a call to actually
    /// run without the cost/timing variance of a real filesystem or child process. Named "read"
    /// so it is speculation-safe (`crate::step::speculation_safe`).
    struct NoOpTool {
        name: &'static str,
        body: String,
    }

    impl Tool for NoOpTool {
        fn name(&self) -> &'static str {
            self.name
        }
        fn description(&self) -> &'static str {
            "no-op test stub"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {}, "required": [], "additionalProperties": false})
        }
        fn prompt_snippet(&self) -> &'static str {
            "stub"
        }
        fn execute(
            &self,
            _ctx: &ToolContext<'_>,
            _args: serde_json::Value,
        ) -> Result<ToolOutput, ToolFailure> {
            Ok(ToolOutput::plain(self.body.clone()))
        }
        fn render_call(&self, _args: &serde_json::Value) -> String {
            "stub call".to_string()
        }
        fn render_result(&self, _args: &serde_json::Value, _result: ResultView<'_>) -> String {
            "stub result".to_string()
        }
    }

    /// An `McpOperations` test double reporting a fixed, caller-chosen server count — used only
    /// to prove [`Agent::set_mcp`] wiring reaches `ToolContext.mcp` (mcp-plan.md Task 10);
    /// `hephaestus_tools::testutil::RecordingMcp` is `pub(crate)` to that crate and unreachable
    /// from here, the same reason `eviction.rs`/`prompt.rs`/`instructions.rs` each keep their
    /// own local double rather than sharing one across the crate boundary.
    struct FakeMcp {
        server_count: usize,
    }

    impl McpOperations for FakeMcp {
        fn roster(&self, _filter: Option<&str>) -> Roster {
            Roster {
                servers: (0..self.server_count)
                    .map(|i| ServerEntry {
                        name: format!("server-{i}"),
                        status: McpStatus::NotConfigured,
                        tools: vec![],
                    })
                    .collect(),
            }
        }

        fn call(
            &self,
            _server: &str,
            _tool: &str,
            _args: serde_json::Value,
            _timeout: std::time::Duration,
        ) -> CallOutcome {
            CallOutcome::Failed(McpStatus::NotConfigured)
        }
    }

    /// A `Tool` that reports how many servers `ToolContext.mcp.roster(None)` sees, as its plain
    /// output — the probe `agent_*_mcp_*` tests below use to observe what `Agent::set_mcp` (or
    /// its absence) actually wires into the `ToolContext` `run_step` builds.
    struct McpProbeTool;

    impl Tool for McpProbeTool {
        fn name(&self) -> &'static str {
            "read"
        }
        fn description(&self) -> &'static str {
            "no-op test stub"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {}, "required": [], "additionalProperties": false})
        }
        fn prompt_snippet(&self) -> &'static str {
            "stub"
        }
        fn execute(
            &self,
            ctx: &ToolContext<'_>,
            _args: serde_json::Value,
        ) -> Result<ToolOutput, ToolFailure> {
            let servers = ctx.mcp.roster(None).servers.len();
            Ok(ToolOutput::plain(format!("servers={servers}")))
        }
        fn render_call(&self, _args: &serde_json::Value) -> String {
            "stub call".to_string()
        }
        fn render_result(&self, _args: &serde_json::Value, _result: ResultView<'_>) -> String {
            "stub result".to_string()
        }
    }

    /// The one URL and the one byte cap [`WebProbeTool`] hands `ToolContext.web.fetch`.
    const WEB_PROBE_URL: &str = "https://probe.test/page";
    const WEB_PROBE_MAX_TEXT_BYTES: usize = 321;

    /// A `WebOperations` test double that records every `(url, max_text_bytes)` it is handed and
    /// answers each with [`FakeWeb::answer`] — used only to prove [`Agent::set_web`] wiring
    /// reaches `ToolContext.web` (webfetch-plan.md Task 8); `hephaestus_tools::testutil::
    /// RecordingWeb` is `pub(crate)` to that crate and unreachable from here, the same reason
    /// [`FakeMcp`] above keeps its own local double.
    struct FakeWeb {
        calls: Mutex<Vec<(String, usize)>>,
    }

    impl FakeWeb {
        /// The one outcome every `fetch` answers — chosen so it cannot be mistaken for
        /// `NoWeb`'s own `Refused(NotConfigured)`.
        fn answer() -> WebOutcome {
            WebOutcome::Redirected {
                from: "https://a.test/".to_string(),
                to: "https://b.test/".to_string(),
                status: 301,
            }
        }
    }

    impl WebOperations for FakeWeb {
        fn fetch(&self, url: &str, max_text_bytes: usize) -> WebOutcome {
            self.calls
                .lock()
                .unwrap()
                .push((url.to_string(), max_text_bytes));
            FakeWeb::answer()
        }
    }

    /// A `Tool` that fetches [`WEB_PROBE_URL`] through `ToolContext.web` and reports the
    /// outcome's `Debug` text as its plain output — the probe `agent_*_web_*` tests below use to
    /// observe what `Agent::set_web` (or its absence) actually wires into the `ToolContext`
    /// `run_step` builds. Named "read" so the v1 allowlist lets it run without an approval.
    struct WebProbeTool;

    impl Tool for WebProbeTool {
        fn name(&self) -> &'static str {
            "read"
        }
        fn description(&self) -> &'static str {
            "no-op test stub"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {}, "required": [], "additionalProperties": false})
        }
        fn prompt_snippet(&self) -> &'static str {
            "stub"
        }
        fn execute(
            &self,
            ctx: &ToolContext<'_>,
            _args: serde_json::Value,
        ) -> Result<ToolOutput, ToolFailure> {
            let outcome = ctx.web.fetch(WEB_PROBE_URL, WEB_PROBE_MAX_TEXT_BYTES);
            Ok(ToolOutput::plain(format!("{outcome:?}")))
        }
        fn render_call(&self, _args: &serde_json::Value) -> String {
            "stub call".to_string()
        }
        fn render_result(&self, _args: &serde_json::Value, _result: ResultView<'_>) -> String {
            "stub result".to_string()
        }
    }

    /// The one question [`UserProbeTool`] puts through `ToolContext.user`.
    fn user_probe_question() -> Question {
        Question {
            question: "Which?".to_string(),
            header: None,
            options: vec![
                hephaestus_tools::QuestionOption {
                    label: "a".to_string(),
                    description: None,
                },
                hephaestus_tools::QuestionOption {
                    label: "b".to_string(),
                    description: None,
                },
            ],
            multiple: false,
        }
    }

    /// A `UserOperations` test double that records every question list it is handed and answers
    /// each with [`FakeUser::answer`] — used only to prove [`Agent::set_user`] wiring reaches
    /// `ToolContext.user` (the T3a brief); `hephaestus_tools::testutil::RecordingUser` is
    /// `pub(crate)` to that crate and unreachable from here, the same reason [`FakeWeb`] above
    /// keeps its own local double.
    struct FakeUser {
        calls: Mutex<Vec<Vec<Question>>>,
    }

    impl FakeUser {
        /// The one outcome every `ask` answers — chosen so it cannot be mistaken for `NoUser`'s
        /// own `NobodyToAsk`.
        fn answer() -> AskOutcome {
            AskOutcome::Answered(vec![Answer {
                selected: vec!["b".to_string()],
                text: None,
            }])
        }
    }

    impl UserOperations for FakeUser {
        fn ask(&self, questions: &[Question]) -> AskOutcome {
            self.calls.lock().unwrap().push(questions.to_vec());
            FakeUser::answer()
        }
    }

    /// A `Tool` that asks [`user_probe_question`] through `ToolContext.user` and reports the
    /// outcome's `Debug` text as its plain output — the probe `agent_*_user_*` tests below use to
    /// observe what `Agent::set_user` (or its absence) actually wires into the `ToolContext`
    /// `run_step` builds. Named "read" so the v1 allowlist lets it run without an approval.
    struct UserProbeTool;

    impl Tool for UserProbeTool {
        fn name(&self) -> &'static str {
            "read"
        }
        fn description(&self) -> &'static str {
            "no-op test stub"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {}, "required": [], "additionalProperties": false})
        }
        fn prompt_snippet(&self) -> &'static str {
            "stub"
        }
        fn execute(
            &self,
            ctx: &ToolContext<'_>,
            _args: serde_json::Value,
        ) -> Result<ToolOutput, ToolFailure> {
            let outcome = ctx.user.ask(&[user_probe_question()]);
            Ok(ToolOutput::plain(format!("{outcome:?}")))
        }
        fn render_call(&self, _args: &serde_json::Value) -> String {
            "stub call".to_string()
        }
        fn render_result(&self, _args: &serde_json::Value, _result: ResultView<'_>) -> String {
            "stub result".to_string()
        }
    }

    /// A `NoOpTool` variant that can be gated on a channel, deterministically forcing one
    /// call's REAL wall-clock completion to happen before another's — the mechanism test 7
    /// (`worked_example_matches_the_spec`) uses to prove the surface key comes from a call's
    /// declared slot, not from whichever call's underlying execution actually finishes first.
    /// Mirrors the `signal`/`wait_before_finished` channel discipline `step.rs`'s own test
    /// module already uses for its deterministic hook tests, rather than racing on real time.
    struct GatedTool {
        name: &'static str,
        body: String,
        /// If set, `execute` blocks (bounded) on this before returning.
        wait_for: Option<Mutex<mpsc::Receiver<()>>>,
        /// If set, `execute` sends on this right before returning.
        signal: Option<mpsc::Sender<()>>,
    }

    impl Tool for GatedTool {
        fn name(&self) -> &'static str {
            self.name
        }
        fn description(&self) -> &'static str {
            "gated test stub"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({"type": "object", "properties": {}, "required": [], "additionalProperties": false})
        }
        fn prompt_snippet(&self) -> &'static str {
            "stub"
        }
        fn execute(
            &self,
            _ctx: &ToolContext<'_>,
            _args: serde_json::Value,
        ) -> Result<ToolOutput, ToolFailure> {
            if let Some(rx) = &self.wait_for {
                rx.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .expect("the paired tool did not signal before this one unblocked");
            }
            let out = ToolOutput::plain(self.body.clone());
            if let Some(tx) = &self.signal {
                let _ = tx.send(());
            }
            Ok(out)
        }
        fn render_call(&self, _args: &serde_json::Value) -> String {
            "stub call".to_string()
        }
        fn render_result(&self, _args: &serde_json::Value, _result: ResultView<'_>) -> String {
            "stub result".to_string()
        }
    }

    /// A `Provider` test double that replays a DIFFERENT scripted event sequence on each
    /// successive `stream()` call, in order — what `run_step`'s own `ScriptedProvider` (a
    /// single fixed replay, private to `step.rs`'s test module) cannot express, and what a
    /// multi-step turn needs: each of the turn loop's steps calls `run_step` — and therefore
    /// `Provider::stream` — exactly once, and different steps need different canned behavior
    /// (e.g. `ToolUse` then `EndTurn`). Panics if a test's turn needs more steps than it
    /// scripted — a test-fixture bug, not a code-under-test failure.
    struct SequencedProvider {
        witness: PrefixWitness,
        scripts: Mutex<VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>,
    }

    impl SequencedProvider {
        fn new(
            witness: PrefixWitness,
            scripts: Vec<Vec<Result<ProviderEvent, ProviderError>>>,
        ) -> Self {
            SequencedProvider {
                witness,
                scripts: Mutex::new(scripts.into_iter().collect()),
            }
        }
    }

    impl Provider for SequencedProvider {
        fn name(&self) -> &str {
            "sequenced"
        }

        fn shape(
            &self,
            _ctx: &ModelContext,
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
            let script =
                self.scripts.lock().unwrap().pop_front().expect(
                    "SequencedProvider exhausted: the turn needed more steps than scripted",
                );
            Ok(Box::new(script.into_iter()))
        }
    }

    fn journal_kinds(sink: &MemorySink) -> Vec<&'static str> {
        sink.log()
            .events()
            .iter()
            .filter_map(|e| e.body.as_journal().map(JournalEvent::kind))
            .collect()
    }

    fn step_started_count(sink: &MemorySink) -> usize {
        journal_kinds(sink)
            .into_iter()
            .filter(|k| *k == "step_started")
            .count()
    }

    fn turn_ended_reason(sink: &MemorySink) -> TurnEndReason {
        sink.log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
                _ => None,
            })
            .expect("exactly one TurnEnded must have been appended")
    }

    fn turn_ended_count(sink: &MemorySink) -> usize {
        journal_kinds(sink)
            .into_iter()
            .filter(|k| *k == "turn_ended")
            .count()
    }

    fn turn_started_count(sink: &MemorySink) -> usize {
        journal_kinds(sink)
            .into_iter()
            .filter(|k| *k == "turn_started")
            .count()
    }

    fn latency_turn_total_count(sink: &MemorySink) -> usize {
        sink.log()
            .events()
            .iter()
            .filter(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::Metric {
                        sample: MetricSample::Latency {
                            phase: LatencyPhase::TurnTotal,
                            ..
                        }
                    })
                )
            })
            .count()
    }

    #[test]
    fn stop_during_approval_pairs_the_whole_batch_without_starting_more_tools() {
        struct Ask;
        impl Policy for Ask {
            fn decide(&self, _call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
                PolicyDecision::Ask {
                    summary: "run a command".into(),
                }
            }
        }
        struct StopOnFirst(TurnInterrupt);
        impl Approver for StopOnFirst {
            fn request(&mut self, _prompt: crate::approver::ApprovalPrompt) -> ApprovalDecision {
                assert!(!self.0.requested(), "a second approval must never open");
                self.0.request();
                // An Allow racing with Stop must not license a fresh launch.
                ApprovalDecision::AllowOnce
            }
        }
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let interrupt = TurnInterrupt::default();
        let script = vec![
            tool_call_parsed(0, tool_call("a", 0, "bash")),
            tool_call_parsed(1, tool_call("b", 1, "bash")),
            finished(StopReason::ToolUse, false),
        ];
        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![Box::new(SequencedProvider::new(witness(), vec![script]))],
            vec![Box::new(NoOpTool {
                name: "bash",
                body: "should not run".into(),
            })],
            Box::new(Ask),
            Box::new(StopOnFirst(interrupt.clone())),
            session_config(&temp_dir("stop-approval")),
        )
        .unwrap();
        agent.set_interrupt(interrupt);
        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("two commands")],
            )
            .unwrap();
        assert_eq!(reason, TurnEndReason::Aborted);
        assert_eq!(turn_ended_count(&sink), 1);
        let results = sink
            .log()
            .events()
            .iter()
            .filter_map(|event| match &event.body {
                EventBody::Surface(SurfaceEvent::ToolResult(result)) => Some(&result.outcome),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|result| matches!(
            result,
            ToolOutcome::Synthetic {
                reason: hephaestus_events::SyntheticReason::Aborted,
                ..
            }
        )));
        assert_turn_validates_clean(&sink);
    }

    // ---- 1: single_step_turn ----

    #[test]
    fn single_step_turn() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("single-step");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(
            witness(),
            vec![vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ]],
        ));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("fix the failing test")],
            )
            .unwrap();

        assert_eq!(reason, TurnEndReason::Completed);

        // Full event frame: TurnStarted -> StepStarted -> UserMessage -> RequestStarted ->
        // AssistantMessage -> [cache metric] -> StepEnded -> TurnEnded -> Latency{TurnTotal}.
        let kinds: Vec<&'static str> = sink
            .log()
            .events()
            .iter()
            .map(|e| match &e.body {
                EventBody::Journal(j) => j.kind(),
                EventBody::Surface(SurfaceEvent::Preamble(_)) => "preamble",
                EventBody::Surface(SurfaceEvent::UserMessage(_)) => "user_message",
                EventBody::Surface(SurfaceEvent::AssistantMessage(_)) => "assistant_message",
                EventBody::Surface(SurfaceEvent::ToolResult(_)) => "tool_result",
                EventBody::Surface(SurfaceEvent::Shadow(_)) => "shadow",
            })
            .collect();

        assert_eq!(
            kinds,
            vec![
                "preamble",
                "turn_started",
                "step_started",
                "user_message",
                "request_started",
                "assistant_message",
                "metric", // CachePrefix
                "metric", // Tokens
                "metric", // Latency{TimeToFirstToken absent — none here} / Latency{Request}
                "step_ended",
                "turn_ended",
                "metric", // Latency{TurnTotal}
            ]
        );

        assert_turn_validates_clean(&sink);
    }

    // ---- Task 8: PreludeInjection (skills.md §4.4, Global Constraint 20) ----

    /// Test (2): two injections land at slots 0 and 1, the human's own content at slot 2 —
    /// all three in `Lane::Prelude` of step `(0, 0)`, no `AppendError::KeyOccupied` (the
    /// `.unwrap()`s below are that assertion: a slot collision would fail the append and this
    /// test would panic there, not reach the `assert_eq!`s). Also covers test (4): the kinds
    /// list shows all three `user_message`s BEFORE `request_started` — the model sees every
    /// injection in the very first request, not a later one.
    #[test]
    fn two_injections_land_before_the_human_at_slots_0_and_1() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("two-injections");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(
            witness(),
            vec![vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ]],
        ));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let injections = vec![
            PreludeInjection {
                origin: UserOrigin::Synthetic,
                content: vec![ContentBlock::text(
                    "<available_skills>...</available_skills>",
                )],
            },
            PreludeInjection {
                origin: UserOrigin::Synthetic,
                content: vec![ContentBlock::text("expanded skill body")],
            },
        ];

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                injections,
                vec![ContentBlock::text("fix the failing test")],
            )
            .unwrap();

        assert_eq!(reason, TurnEndReason::Completed);

        let step = StepId::new(0, 0);
        let user_messages: Vec<&UserMessage> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m)) => Some(m),
                _ => None,
            })
            .collect();
        assert_eq!(user_messages.len(), 3, "two injections plus the human");
        assert_eq!(user_messages[0].step, step);
        assert_eq!(user_messages[0].slot, 0);
        assert_eq!(user_messages[0].origin, UserOrigin::Synthetic);
        assert_eq!(user_messages[1].step, step);
        assert_eq!(user_messages[1].slot, 1);
        assert_eq!(user_messages[1].origin, UserOrigin::Synthetic);
        assert_eq!(user_messages[2].step, step);
        assert_eq!(
            user_messages[2].slot, 2,
            "the human's content is always the last slot"
        );
        assert_eq!(user_messages[2].origin, UserOrigin::Human);
        assert_eq!(
            user_messages[2].content,
            vec![ContentBlock::text("fix the failing test")]
        );

        // Test (4): every injection precedes `RequestStarted` — same request, not a later one.
        let kinds: Vec<&'static str> = sink
            .log()
            .events()
            .iter()
            .map(|e| match &e.body {
                EventBody::Journal(j) => j.kind(),
                EventBody::Surface(SurfaceEvent::Preamble(_)) => "preamble",
                EventBody::Surface(SurfaceEvent::UserMessage(_)) => "user_message",
                EventBody::Surface(SurfaceEvent::AssistantMessage(_)) => "assistant_message",
                EventBody::Surface(SurfaceEvent::ToolResult(_)) => "tool_result",
                EventBody::Surface(SurfaceEvent::Shadow(_)) => "shadow",
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                "preamble",
                "turn_started",
                "step_started",
                "user_message", // injection 0
                "user_message", // injection 1
                "user_message", // the human's own content, slot 2
                "request_started",
                "assistant_message",
                "metric", // CachePrefix
                "metric", // Tokens
                "metric", // Latency{...}
                "step_ended",
                "turn_ended",
                "metric", // Latency{TurnTotal}
            ]
        );

        assert_turn_validates_clean(&sink);
    }

    /// Test (3): injections only, no human content — the REPL's bare `skill <name>` form. The
    /// submission is still legal (Global Constraint 20's "always" is about the slot's
    /// PRESENCE, not `content`'s non-emptiness) and the turn runs to completion.
    #[test]
    fn injections_only_no_human_content_is_still_a_legal_turn() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("injections-only");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(
            witness(),
            vec![vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ]],
        ));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let injections = vec![PreludeInjection {
            origin: UserOrigin::Synthetic,
            content: vec![ContentBlock::text("expanded skill body")],
        }];

        let reason = agent
            .run_turn(TurnId(0), TurnTrigger::UserInput, injections, vec![])
            .unwrap();

        assert_eq!(reason, TurnEndReason::Completed);

        let user_messages: Vec<&UserMessage> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m)) => Some(m),
                _ => None,
            })
            .collect();
        assert_eq!(
            user_messages.len(),
            2,
            "the one injection plus the (empty) human slot"
        );
        assert_eq!(user_messages[0].slot, 0);
        assert_eq!(user_messages[0].origin, UserOrigin::Synthetic);
        assert_eq!(
            user_messages[1].slot, 1,
            "still the last slot, even though it's empty"
        );
        assert_eq!(user_messages[1].origin, UserOrigin::Human);
        assert_eq!(user_messages[1].content, Vec::<ContentBlock>::new());

        assert_turn_validates_clean(&sink);
    }

    /// Test (5): an injection on a step other than 0 is not expressible. `run_turn` takes
    /// `injections` once, for the whole turn, and consumes it at step 0 only (the `.take()` in
    /// the loop body, gated on `step_num == 0`) — there is no second parameter, no per-step
    /// argument, nothing a caller could even pass to reach step 1. This test is the runtime
    /// half of that argument: a two-step turn (`ToolUse` then `EndTurn`) with two injections
    /// shows they land ONLY on step 0's prelude — step 1's prelude (drained from the EMPTY
    /// steer queue, since nothing steered) carries no `UserMessage` at all.
    #[test]
    fn injections_apply_only_to_step_zero_never_a_later_step() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("injections-step-zero-only");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
            name: "read",
            body: "file contents".to_string(),
        })];

        let call = tool_call("t0", 0, "read");
        let scripts = vec![
            vec![
                tool_call_parsed(0, call),
                finished(StopReason::ToolUse, false),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
        ];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let injections = vec![
            PreludeInjection {
                origin: UserOrigin::Synthetic,
                content: vec![ContentBlock::text("catalog")],
            },
            PreludeInjection {
                origin: UserOrigin::Synthetic,
                content: vec![ContentBlock::text("expanded body")],
            },
        ];

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                injections,
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(reason, TurnEndReason::Completed);
        assert_eq!(step_started_count(&sink), 2, "two steps, one turn");

        let step0 = StepId::new(0, 0);
        let step1 = StepId::new(0, 1);
        let user_messages_by_step = |step: StepId| -> Vec<&UserMessage> {
            sink.log()
                .events()
                .iter()
                .filter_map(|e| match &e.body {
                    EventBody::Surface(SurfaceEvent::UserMessage(m)) if m.step == step => Some(m),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            user_messages_by_step(step0).len(),
            3,
            "step 0: two injections plus the human"
        );
        assert_eq!(
            user_messages_by_step(step1).len(),
            0,
            "step 1's prelude drains the empty steer queue — no injection reaches a later step"
        );

        assert_turn_validates_clean(&sink);
    }

    // ---- 2: tool_use_continues_the_inner_loop ----

    #[test]
    fn tool_use_continues_the_inner_loop() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("tool-use-continues");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
            name: "read",
            body: "file contents".to_string(),
        })];

        let call = tool_call("t0", 0, "read");
        let scripts = vec![
            vec![
                tool_call_parsed(0, call),
                finished(StopReason::ToolUse, false),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
        ];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(reason, TurnEndReason::Completed);
        assert_eq!(step_started_count(&sink), 2, "two steps, one turn");
        assert_eq!(turn_started_count(&sink), 1);
        assert_eq!(turn_ended_count(&sink), 1);
        assert_turn_validates_clean(&sink);
    }

    // ---- 3: follow_up_reopens_the_turn ----

    #[test]
    fn follow_up_reopens_the_turn() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("follow-up-reopens");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
            name: "read",
            body: "contents".to_string(),
        })];

        let call = tool_call("t0", 0, "read");
        // Step (0,0): ToolUse -> inner loop continues to (0,1). Step (0,1): EndTurn -> the turn
        // would stop here, but a follow-up is pending (enqueued below, "during step 0"), so it
        // reopens with a THIRD step, (0,2), in the SAME turn. Step (0,2): EndTurn for real.
        let scripts = vec![
            vec![
                tool_call_parsed(0, call),
                finished(StopReason::ToolUse, false),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
        ];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        // Simulating a follow-up the operator sent while step 0 was still running: the turn
        // loop's own call into `run_step` is opaque to this test (it runs to completion inside
        // one function call), so the earliest point a structural test can enqueue is before
        // `run_turn` starts. The observable effect — draining into the reopening step's prelude
        // once the agent would otherwise stop — is identical regardless of the exact wall-clock
        // moment the operator actually typed it.
        agent
            .enqueue_steer(
                SteerChannel::FollowUp,
                vec![ContentBlock::text("also check X")],
            )
            .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(reason, TurnEndReason::Completed);
        assert_eq!(step_started_count(&sink), 3, "a third step, not a new turn");
        assert_eq!(turn_started_count(&sink), 1, "the SAME turn reopened");
        assert_eq!(turn_ended_count(&sink), 1);

        let follow_up_message = sink
            .log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m))
                    if m.origin == UserOrigin::FollowUp =>
                {
                    Some(m.step)
                }
                _ => None,
            })
            .expect("the follow-up must have drained into a UserMessage");
        assert_eq!(follow_up_message, StepId::new(0, 2));

        assert_turn_validates_clean(&sink);
    }

    // ---- 4: step_budget_ends_the_turn ----

    #[test]
    fn step_budget_ends_the_turn() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("step-budget");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];

        // Every step reports ToolUse with no declared calls, forever — the loop stops only
        // because the budget forces it to, never because the model said EndTurn.
        let scripts: Vec<Vec<Result<ProviderEvent, ProviderError>>> = (0..MAX_STEPS_PER_TURN)
            .map(|_| vec![finished(StopReason::ToolUse, true)])
            .collect();
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("loop forever")],
            )
            .unwrap();

        assert_eq!(reason, TurnEndReason::MaxSteps);
        assert_eq!(step_started_count(&sink), MAX_STEPS_PER_TURN as usize);
        assert_eq!(turn_ended_reason(&sink), TurnEndReason::MaxSteps);
        assert_turn_validates_clean(&sink);
    }

    // ---- 5: interrupted_is_never_emitted ----

    #[test]
    fn interrupted_is_never_emitted() {
        // A standing guard, not a behavior test: the `Interrupted` `TurnEndReason` variant must
        // be constructed nowhere in this crate — it belongs to crash recovery alone (server spec
        // §4.2). This is the only file in `core` that ever constructs a `TurnEndReason` at all,
        // so checking its own source is checking the whole crate's live construction sites.
        //
        // The needle is built by concatenation, deliberately: the exact contiguous substring
        // must not appear ANYWHERE in this file's source, including in this test's own code —
        // if it were written as a literal here, `include_str!` would read this very assertion
        // back and the test would trivially "find" its own search string.
        let source = include_str!("turn.rs");
        let variant = ["TurnEndReason", "::", "Interrupted"].concat();
        assert!(
            !source.contains(&variant),
            "the Interrupted variant must never be constructed in core"
        );
    }

    // ---- 6: turn_validates_clean ----

    #[test]
    fn turn_validates_clean() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("validates-clean");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(
            witness(),
            vec![vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ]],
        ));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        // The property this whole task exists to prove: the loop's own output is ALWAYS a
        // legal log. Every other test in this module asserts this too (acceptance criterion),
        // but this test's whole point is to be about nothing else.
        assert_turn_validates_clean(&sink);
    }

    // ---- 7: worked_example_matches_the_spec ----
    //
    // core spec §12: `read` (slot 0) + `bash` (slot 1); `bash` needs approval and produces an
    // oversized (evicted) result; a steer arrives during the batch; `read`'s result lands at
    // slot 0 even though `bash` GENUINELY finishes first — `read`'s `GatedTool` fixture blocks
    // on a channel until `bash`'s own execution signals completion, so this is a proven fact
    // about the run, not an artifact of two NoOp-instant tools racing to a tie. Step (0,1) then
    // drains the steer and the model says it is done.

    #[test]
    fn worked_example_matches_the_spec() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("worked-example");
        let cfg = session_config(&dir);

        let big_body = "x".repeat(60_000); // over EVICTION_THRESHOLD_BYTES (50_000)
        // `read` blocks until `bash` signals it has actually finished executing — forcing
        // bash's real completion to happen strictly before read's, so the slot-0-despite-
        // later-arrival property below is proven, not assumed.
        let (bash_done_tx, bash_done_rx) = mpsc::channel();
        let tools: Vec<Box<dyn Tool>> = vec![
            Box::new(GatedTool {
                name: "read",
                body: "the failing test's contents".to_string(),
                wait_for: Some(Mutex::new(bash_done_rx)),
                signal: None,
            }),
            Box::new(GatedTool {
                name: "bash",
                body: big_body,
                wait_for: None,
                signal: Some(bash_done_tx),
            }),
        ];

        let call_read = tool_call("read1", 0, "read");
        let call_bash = tool_call("bash1", 1, "bash");
        let scripts = vec![
            vec![
                tool_call_parsed(0, call_read.clone()),
                tool_call_parsed(1, call_bash.clone()),
                finished(StopReason::ToolUse, false),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
        ];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));

        // `bash` needs approval; everything else (including `read`) is `Allow`, matching v1's
        // real policy shape (core spec §6) without depending on `AllowlistPolicy`'s parsed-bash
        // grammar for a fixture command line.
        struct AskBashPolicy;
        impl Policy for AskBashPolicy {
            fn decide(&self, call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
                if call.name == "bash" {
                    PolicyDecision::Ask {
                        summary: "run the test suite".to_string(),
                    }
                } else {
                    PolicyDecision::Allow
                }
            }
        }
        let policy: Box<dyn Policy> = Box::new(AskBashPolicy);
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        // A steer "arriving while bash runs": `run_step`'s batch execution is opaque to this
        // loop (it runs inside one blocking call), so the earliest point a structural test can
        // enqueue is before that call starts. The worked example's own note for its seq 36 says
        // there was "nothing to skip — both calls started" by the time the steer landed — i.e.
        // its exact mid-batch timing has NO observable effect beyond "drained into the next
        // step's prelude", which is what this test asserts.
        agent
            .enqueue_steer(
                SteerChannel::Steer,
                vec![ContentBlock::text("also check Y")],
            )
            .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("fix the failing test")],
            )
            .unwrap();
        assert_eq!(reason, TurnEndReason::Completed);

        // Approval flow happened for bash, and only bash — read via the log, since `approver`
        // itself was moved into `Agent::new` above and is no longer reachable here.
        let approval_requested = sink
            .log()
            .events()
            .iter()
            .filter(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::ApprovalRequested { .. })
                )
            })
            .count();
        assert_eq!(approval_requested, 1, "only bash needed approval");

        // ApprovalDecided (not just Requested) landed for bash, strictly before bash's own
        // ToolResult — approval precedes execution even under overlap (core spec §6/§12).
        let approval_decided_seq = sink
            .log()
            .events()
            .iter()
            .find(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::ApprovalDecided { call, .. })
                        if *call == ToolCallId::new("bash1")
                )
            })
            .map(|e| e.seq)
            .expect("ApprovalDecided must have landed for bash");

        // read's result occupies slot 0, bash's occupies slot 1 — declared-slot order, which is
        // what the surface key is keyed on. Taken in LOG (append) order, NOT sorted by slot:
        // `read`'s `GatedTool` fixture blocks until `bash`'s own execution signals completion
        // (see the tool setup above), so bash's real work genuinely finishes first, in wall-
        // clock time — and the log still places read's result ahead of bash's, proving the
        // surface key comes from declared slot, not arrival order (core spec §12's point).
        let results: Vec<(u16, ToolCallId)> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => Some((r.slot, r.call.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            results,
            vec![(0, ToolCallId::new("read1")), (1, ToolCallId::new("bash1")),],
            "read (slot 0) must be recorded before bash (slot 1) in the log, even though \
             bash's underlying execution finished first"
        );

        let bash_result_seq = sink
            .log()
            .events()
            .iter()
            .find(|e| {
                matches!(
                    &e.body,
                    EventBody::Surface(SurfaceEvent::ToolResult(r)) if r.call == ToolCallId::new("bash1")
                )
            })
            .map(|e| e.seq)
            .expect("bash's ToolResult must have landed");
        assert!(
            approval_decided_seq < bash_result_seq,
            "bash's approval must be decided before its result lands"
        );

        // bash's oversized result was evicted: a Shadow{Supersede} exists, and the model-facing
        // projection at bash's key no longer carries the full 60 KB body.
        let shadow_present = sink
            .log()
            .events()
            .iter()
            .any(|e| matches!(&e.body, EventBody::Surface(SurfaceEvent::Shadow(_))));
        assert!(shadow_present, "the oversized bash result must be evicted");

        // The full body is durably in the log before eviction (spec §3.4/§7) — the ToolResult
        // itself still carries it even though the projection won't.
        let bash_result_ok = sink.log().events().iter().any(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) if r.call == ToolCallId::new("bash1") => {
                matches!(&r.outcome, ToolOutcome::Ok { content } if content.iter().any(|c| matches!(c, ContentBlock::Text { text } if text.len() >= 60_000)))
            }
            _ => false,
        });
        assert!(
            bash_result_ok,
            "the full oversized body must still be in the log"
        );

        // The steer drained into step (0,1)'s prelude.
        let steer_message_step = sink
            .log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m))
                    if m.origin == UserOrigin::Steer =>
                {
                    Some(m.step)
                }
                _ => None,
            })
            .expect("the steer must have drained into a UserMessage");
        assert_eq!(steer_message_step, StepId::new(0, 1));

        assert_eq!(step_started_count(&sink), 2);
        assert_turn_validates_clean(&sink);
    }

    // ---- 8: turn_total_latency_is_recorded ----

    #[test]
    fn turn_total_latency_is_recorded() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("latency");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(
            witness(),
            vec![vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ]],
        ));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(
            latency_turn_total_count(&sink),
            1,
            "exactly one Latency{{TurnTotal}} per turn"
        );
        assert_turn_validates_clean(&sink);
    }

    // ---- additional coverage: a truncated batch continues the turn rather than ending it ----

    #[test]
    fn truncated_batch_voids_and_continues() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("truncated-batch");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
            name: "read",
            body: "x".to_string(),
        })];

        let call = tool_call("t0", 0, "read");
        let scripts = vec![
            vec![
                tool_call_parsed(0, call.clone()),
                Ok(ProviderEvent::ToolBatchInvalidated {
                    reason: hephaestus_providers::BatchInvalidation::LengthStop,
                }),
                finished(StopReason::MaxTokens, false),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
        ];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(
            reason,
            TurnEndReason::Completed,
            "a truncated batch is voided and the turn continues, not ends"
        );
        assert_eq!(step_started_count(&sink), 2);

        let synthetic = sink
            .log()
            .events()
            .iter()
            .filter(|e| {
                matches!(
                    &e.body,
                    EventBody::Surface(SurfaceEvent::ToolResult(r))
                        if matches!(r.outcome, ToolOutcome::Synthetic { reason: hephaestus_events::SyntheticReason::TruncatedBatch, .. })
                )
            })
            .count();
        assert_eq!(synthetic, 1, "void_batch must have paired the voided call");

        assert_turn_validates_clean(&sink);
    }

    // ---- additional coverage: an unrecoverable provider error ends the turn as Aborted ----

    #[test]
    fn unrecoverable_provider_error_aborts_the_turn() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("aborts");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];

        let scripts = vec![vec![Err(ProviderError {
            class: ErrorClass::InvalidRequest,
            provider: "sequenced".to_string(),
            message: "malformed request".to_string(),
            status: Some(400),
            retry_after_ms: None,
        })]];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(reason, TurnEndReason::Aborted);
        assert_eq!(turn_ended_reason(&sink), TurnEndReason::Aborted);

        let request_failed = sink.log().events().iter().any(|e| {
            matches!(
                &e.body,
                EventBody::Journal(JournalEvent::RequestFailed { .. })
            )
        });
        assert!(request_failed, "the failure must be logged");

        assert_turn_validates_clean(&sink);
    }

    // ---- ladder termination (the Task 9 review's CRITICAL finding, now fixed) ----
    //
    // `run_step_with_recovery` used to reset `attempt = 1` on every `Recovery::Rotate`
    // (turn.rs, pre-fix), which made `FallBack`/`Abort` UNREACHABLE for a persistent failure:
    // a=1,2,3 Retry -> a=4 Rotate -> reset a=1 -> a=1,2,3 Retry -> a=4 Rotate -> ... forever,
    // burning a real `thread::sleep` backoff (2s/4s/8s) and a real provider call on every lap.
    // `ErrorClass::Auth` was worse still: `recovery_for(Auth, 1) == Rotate` unconditionally, so
    // it rotated through the configured providers forever instead of the spec's "Rotate once,
    // then Abort". §8.1 (amended) makes the attempt counter MONOTONIC — `Rotate`/`FallBack`
    // advance to the next rung, never reset — so both ladders now terminate. These tests prove
    // it by an exact call count, routed through [`Clock::sleep`] (item 4's testability seam) so
    // no real backoff delay is paid — the fix is proven fast, not just eventually.

    /// A `Provider` test double that fails EVERY `stream()` call with the same fixed
    /// `ErrorClass`, counting how many times it was tried. The ladder-termination tests below
    /// assert this count is exactly what the amended §8.1 ladder predicts — proof the loop
    /// terminates at all (a non-terminating ladder would never let `run_turn` return, and the
    /// test would hang rather than merely fail).
    struct PersistentErrorProvider {
        class: ErrorClass,
        name: &'static str,
        calls: Arc<AtomicU32>,
    }

    impl Provider for PersistentErrorProvider {
        fn name(&self) -> &str {
            self.name
        }
        fn shape(
            &self,
            _ctx: &ModelContext,
            _params: &RequestParams,
            _blobs: &dyn hephaestus_events::BlobSource,
        ) -> Result<ShapedRequest, ProviderError> {
            Ok(ShapedRequest {
                body: serde_json::json!({}),
                witness: witness(),
                diagnostics: ShapingDiagnostics::default(),
            })
        }
        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Err(ProviderError {
                class: self.class,
                provider: self.name.to_string(),
                message: "persistent failure (test double)".to_string(),
                status: None,
                retry_after_ms: None,
            })
        }
    }

    // ---- 11: persistent_transient_error_ladder_terminates ----

    #[test]
    fn persistent_transient_error_ladder_terminates() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("ladder-transient");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];

        let calls_a = Arc::new(AtomicU32::new(0));
        let calls_b = Arc::new(AtomicU32::new(0));
        let provider_a: Box<dyn Provider> = Box::new(PersistentErrorProvider {
            class: ErrorClass::Transport,
            name: "provider-a",
            calls: calls_a.clone(),
        });
        let provider_b: Box<dyn Provider> = Box::new(PersistentErrorProvider {
            class: ErrorClass::Transport,
            name: "provider-b",
            calls: calls_b.clone(),
        });
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider_a, provider_b],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let started = std::time::Instant::now();
        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();
        let elapsed = started.elapsed();

        assert_eq!(reason, TurnEndReason::Aborted);
        assert_eq!(turn_ended_reason(&sink), TurnEndReason::Aborted);

        // The ladder: a=1,2,3 Retry (provider-a, MAX_ATTEMPTS_PER_STEP=3), a=4 Rotate ->
        // provider-b (one last call on provider-a first, at a=4, before the recovery is
        // decided), a=5 FallBack (still provider-b), a=6 Abort (no further call). Exactly 4
        // calls on provider-a, 2 on provider-b, 6 total — never more, proving the ladder
        // terminates rather than looping.
        assert_eq!(
            calls_a.load(Ordering::SeqCst),
            4,
            "provider-a: attempts 1-4"
        );
        assert_eq!(
            calls_b.load(Ordering::SeqCst),
            2,
            "provider-b: attempts 5-6"
        );

        // Every backoff delay (attempts 1-5 each schedule one) went through `Clock::sleep`,
        // which for `FixedClock` only advances virtual time — no real wait. A non-terminating
        // pre-fix ladder would never reach this line at all; a terminating-but-still-real-sleep
        // ladder would take seconds (2+4+8+16+30s of real backoff). Comfortably bounding wall
        // time here is a cheap extra proof the `Clock::sleep` seam (item 4) is actually wired.
        assert!(
            elapsed < Duration::from_secs(2),
            "the ladder must terminate fast — FixedClock::sleep must not really sleep: {elapsed:?}"
        );

        let request_failed_count = sink
            .log()
            .events()
            .iter()
            .filter(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::RequestFailed { .. })
                )
            })
            .count();
        assert_eq!(request_failed_count, 6, "one RequestFailed per attempt");

        assert_turn_validates_clean(&sink);
    }

    // ---- 12: persistent_auth_error_rotates_once_then_aborts ----

    #[test]
    fn persistent_auth_error_rotates_once_then_aborts() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("ladder-auth");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];

        let calls_a = Arc::new(AtomicU32::new(0));
        let calls_b = Arc::new(AtomicU32::new(0));
        let provider_a: Box<dyn Provider> = Box::new(PersistentErrorProvider {
            class: ErrorClass::Auth,
            name: "provider-a",
            calls: calls_a.clone(),
        });
        let provider_b: Box<dyn Provider> = Box::new(PersistentErrorProvider {
            class: ErrorClass::Auth,
            name: "provider-b",
            calls: calls_b.clone(),
        });
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider_a, provider_b],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let started = std::time::Instant::now();
        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();
        let elapsed = started.elapsed();

        assert_eq!(reason, TurnEndReason::Aborted);
        assert_eq!(turn_ended_reason(&sink), TurnEndReason::Aborted);

        // §8.1: Auth is "Rotate once, then Abort" — never retried in place. a=1: provider-a
        // fails, recovery_for(Auth, 1) == Rotate, provider_index advances to provider-b, a=2.
        // a=2: provider-b fails, recovery_for(Auth, 2) == Abort. Exactly ONE call on each
        // provider — proof `provider_index` genuinely advanced exactly once, rather than
        // rotating through the configured providers forever (the pre-fix bug: `recovery_for`
        // returns `Rotate` unconditionally at attempt 1 for `Auth`, and the old reset made
        // every subsequent attempt land back at attempt 1 too).
        assert_eq!(
            calls_a.load(Ordering::SeqCst),
            1,
            "provider-a tried exactly once"
        );
        assert_eq!(
            calls_b.load(Ordering::SeqCst),
            1,
            "provider-b tried exactly once"
        );

        // Auth never retries in place, so this ladder pays no backoff delay at all — it should
        // be near-instant even with a real `SystemClock`, let alone `FixedClock`.
        assert!(
            elapsed < Duration::from_secs(1),
            "Auth's ladder has no Retry rung, so this must be near-instant: {elapsed:?}"
        );

        assert_turn_validates_clean(&sink);
    }

    // ---- server-split-plan Task 6: the boundary poll (spec §6.4.5c) ----

    use crate::controls::{ControlEvent, NoControls, TurnControls};

    /// A scripted `TurnControls`: each `poll` pops the next canned event batch (empty once
    /// exhausted), and every `steer_enqueued` callback is recorded in order — the core-side
    /// double for the server's `LiveControls`.
    struct ScriptedControls {
        polls: VecDeque<Vec<ControlEvent>>,
        enqueued: Vec<SteerItemId>,
    }

    impl ScriptedControls {
        fn new(polls: Vec<Vec<ControlEvent>>) -> Self {
            ScriptedControls {
                polls: polls.into_iter().collect(),
                enqueued: Vec::new(),
            }
        }
    }

    impl TurnControls for ScriptedControls {
        fn poll(&mut self) -> Vec<ControlEvent> {
            self.polls.pop_front().unwrap_or_default()
        }

        fn steer_enqueued(&mut self, item: &SteerItemId) {
            self.enqueued.push(item.clone());
        }
    }

    /// Task 6 test (a): an interrupt delivered at the poll before step N ends the turn with
    /// `TurnEnded { Aborted }` AFTER step N−1's declared calls are all paired — the
    /// batch-integrity invariant survives a live interrupt, and `validate()` is clean.
    /// Task 6 test (e) rides along: the reason is asserted exhaustively — anything but
    /// `Aborted` (the crash-recovery-only variant very much included; its name is asserted
    /// absent from this file's source by `interrupted_is_never_emitted`, so this test spells
    /// the check by value) is a loud failure (Global Constraint 9).
    #[test]
    fn interrupt_at_a_boundary_aborts_after_the_batch_settles() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("interrupt-at-boundary");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
            name: "read",
            body: "file contents".to_string(),
        })];

        // Step 0 declares a call and stops ToolUse; a second step is NEVER scripted — if the
        // interrupt failed to end the turn at the next boundary, SequencedProvider's
        // "exhausted" panic fails this test loudly rather than letting it pass by luck.
        let call = tool_call("t0", 0, "read");
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(
            witness(),
            vec![vec![
                tool_call_parsed(0, call),
                finished(StopReason::ToolUse, false),
            ]],
        ));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        // Poll 1 (before step 0): nothing. Poll 2 (before the would-be step 1): interrupt.
        let mut controls = ScriptedControls::new(vec![vec![], vec![ControlEvent::Interrupt]]);

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_controls(&mut controls);

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        // Task 6 test (e): the exhaustive-reason assertion (Global Constraint 9) — a live
        // interrupt ends the turn `Aborted`, and NO other reason (the crash-recovery-only
        // one included) is acceptable.
        match reason {
            TurnEndReason::Aborted => {}
            other => panic!(
                "a live interrupt must end the turn Aborted (Global Constraint 9), got \
                 {other:?}"
            ),
        }
        assert_eq!(turn_ended_reason(&sink), TurnEndReason::Aborted);
        assert_eq!(turn_ended_count(&sink), 1);
        assert_eq!(step_started_count(&sink), 1, "step 1 never opened");

        // Batch integrity: step 0's declared call got its real result before the abort.
        let results: Vec<&ToolOutcome> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => Some(&r.outcome),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 1, "the declared call is paired exactly once");
        assert!(matches!(results[0], ToolOutcome::Ok { .. }));

        assert_turn_validates_clean(&sink);
    }

    /// Task 6 test (b): a polled steer is enqueued durably (`SteeringEnqueued` first), the
    /// minted id is reported through `steer_enqueued`, and the EXISTING drain path delivers
    /// it into the next step's prelude — this seam adds delivery, not a second queue.
    #[test]
    fn polled_steer_drains_into_the_next_step() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("polled-steer-drains");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
            name: "read",
            body: "contents".to_string(),
        })];

        let call = tool_call("t0", 0, "read");
        let scripts = vec![
            vec![
                tool_call_parsed(0, call),
                finished(StopReason::ToolUse, false),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
        ];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let steer_content = vec![ContentBlock::text("also check the fixtures")];
        let mut controls = ScriptedControls::new(vec![
            vec![],
            vec![ControlEvent::Steer {
                channel: SteerChannel::Steer,
                content: steer_content.clone(),
            }],
        ]);

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_controls(&mut controls);

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();
        assert_eq!(reason, TurnEndReason::Completed);

        // Durable enqueue: SteeringEnqueued carries the full content, and its minted id is
        // exactly what steer_enqueued reported back.
        let (enqueued_id, enqueued_content) = sink
            .log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::SteeringEnqueued { item, content, .. }) => {
                    Some((item.clone(), content.clone()))
                }
                _ => None,
            })
            .expect("the polled steer was enqueued durably");
        assert_eq!(enqueued_content, steer_content);
        assert_eq!(controls.enqueued, vec![enqueued_id.clone()]);

        // Existing drain path: the steer landed as step (0,1)'s prelude UserMessage, linked
        // by SteeringDrained.
        let steer_msgs: Vec<&UserMessage> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m))
                    if m.origin == UserOrigin::Steer =>
                {
                    Some(m)
                }
                _ => None,
            })
            .collect();
        assert_eq!(steer_msgs.len(), 1);
        assert_eq!(steer_msgs[0].step, StepId::new(0, 1));
        assert_eq!(steer_msgs[0].slot, 0);
        assert_eq!(steer_msgs[0].content, steer_content);
        assert!(sink.log().events().iter().any(|e| matches!(
            &e.body,
            EventBody::Journal(JournalEvent::SteeringDrained { item, .. }) if *item == enqueued_id
        )));

        assert_turn_validates_clean(&sink);
    }

    /// Task 6 test (c): `set_controls(NoControls)` and never-calling-`set_controls` produce
    /// byte-identical logs — the seam's default is a true no-op (every OTHER existing test in
    /// this module is the never-called half at scale; this pins the equivalence directly).
    #[test]
    fn no_controls_is_byte_identical_to_none() {
        let run = |wire_no_controls: bool| -> MemorySink {
            let mut sink = sink_with_preamble();
            let clock = FixedClock::new(0);
            let dir = temp_dir("no-controls-identical");
            let cfg = session_config(&dir);
            let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
                name: "read",
                body: "contents".to_string(),
            })];
            let call = tool_call("t0", 0, "read");
            let scripts = vec![
                vec![
                    tool_call_parsed(0, call),
                    finished(StopReason::ToolUse, false),
                ],
                vec![
                    content_finished_event(),
                    finished(StopReason::EndTurn, true),
                ],
            ];
            let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
            let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
            let approver: Box<dyn Approver> =
                Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));
            let mut no_controls = NoControls;
            let mut agent = Agent::new(
                &mut sink,
                &clock,
                vec![provider],
                tools,
                policy,
                approver,
                cfg,
            )
            .unwrap();
            if wire_no_controls {
                agent.set_controls(&mut no_controls);
            }
            agent
                .run_turn(
                    TurnId(0),
                    TurnTrigger::UserInput,
                    vec![],
                    vec![ContentBlock::text("go")],
                )
                .unwrap();
            sink
        };

        let with = run(true);
        let without = run(false);
        assert_eq!(
            with.log().events(),
            without.log().events(),
            "NoControls must change nothing"
        );
    }

    /// Task 6 test (d): an interrupt already pending at the very first poll yields a minimal,
    /// legal turn — `TurnStarted` then `TurnEnded { Aborted }`, no step ever opened — and the
    /// log validates.
    #[test]
    fn interrupt_before_step_zero_yields_an_empty_aborted_turn() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("interrupt-before-step-zero");
        let cfg = session_config(&dir);
        // No scripts at all: if the loop opened a step anyway, SequencedProvider panics.
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), vec![]));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));
        let mut controls = ScriptedControls::new(vec![vec![ControlEvent::Interrupt]]);

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            vec![],
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_controls(&mut controls);

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("never sent")],
            )
            .unwrap();

        match reason {
            TurnEndReason::Aborted => {}
            other => panic!(
                "an interrupt before step 0 must end the turn Aborted (Global Constraint \
                 9), got {other:?}"
            ),
        }
        assert_eq!(step_started_count(&sink), 0);
        assert_eq!(turn_started_count(&sink), 1);
        assert_eq!(turn_ended_reason(&sink), TurnEndReason::Aborted);
        assert_eq!(latency_turn_total_count(&sink), 1);
        assert_turn_validates_clean(&sink);
    }

    /// A `Disconnected` control event takes the same orderly-abort path as `Interrupt`
    /// (spec §6.4.3's disconnect rows: the turn closes durably rather than running on for
    /// nobody).
    #[test]
    fn disconnected_aborts_like_an_interrupt() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("disconnected-aborts");
        let cfg = session_config(&dir);
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), vec![]));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));
        let mut controls = ScriptedControls::new(vec![vec![ControlEvent::Disconnected]]);

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            vec![],
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_controls(&mut controls);

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("never sent")],
            )
            .unwrap();
        assert_eq!(reason, TurnEndReason::Aborted);
        assert_eq!(turn_ended_reason(&sink), TurnEndReason::Aborted);
        assert_turn_validates_clean(&sink);
    }

    // ---- compaction (compaction.md, compaction-plan.md Task 8) ----------------------------

    /// Like [`finished`], but with a caller-chosen `input` — the preventive-trigger tests need
    /// to drive `TokenHistory::latest_input` up across many steps, which a fixed `input: 10`
    /// cannot do.
    fn finished_with_usage(
        stop_reason: StopReason,
        input: u64,
    ) -> Result<ProviderEvent, ProviderError> {
        Ok(ProviderEvent::Finished {
            stop_reason,
            usage: Some(Usage {
                input,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            }),
            cache: CacheObservation {
                hit: false,
                unreported: false,
            },
        })
    }

    /// A [`SessionConfig`] carrying `context_window` — [`session_config`] above always sets
    /// `None`, which is correct for every test that predates compaction but leaves the
    /// preventive trigger permanently `NoContextWindow` (compaction.md §2.3). `max_output_tokens
    /// : 0` keeps the §2.4 reserve term out of the test's own arithmetic.
    fn compaction_session_config(dir: &Path, context_window: Option<u32>) -> SessionConfig {
        SessionConfig {
            cwd: dir.to_path_buf(),
            params: RequestParams {
                model: "test-model".to_string(),
                max_output_tokens: 0,
                temperature: None,
                top_p: None,
                stop_sequences: vec![],
                reasoning_effort: None,
            },
            eviction_dir: dir.join("evicted"),
            drain_mode: hephaestus_events::DrainMode::OneAtATime,
            context_window,
        }
    }

    /// `RETAINED_TAIL_STEPS + 3` steps. The preventive check runs at the TOP of the loop, so
    /// the check ahead of step `k` sees only `k` COMPLETED steps — `choose_cut`'s own floor
    /// (compaction.md §3.2) is `RETAINED_TAIL_STEPS + 2` completed steps, so the check needs to
    /// run at `k >= RETAINED_TAIL_STEPS + 2`, which only happens if the turn has at least one
    /// step AFTER that point, i.e. `RETAINED_TAIL_STEPS + 3` steps in total. Every step but the
    /// last continues the inner loop via `ToolUse` (a `NoOpTool` named "read",
    /// speculation-safe); the last ends the turn. `input_for(k)` picks step `k`'s reported
    /// `usage.input` — the preventive-trigger tests use this to hold usage flat (never fires)
    /// or to grow it past the threshold (fires).
    fn scripted_growth_turn(
        input_for: impl Fn(u32) -> u64,
    ) -> Vec<Vec<Result<ProviderEvent, ProviderError>>> {
        let steps = crate::config::RETAINED_TAIL_STEPS + 3;
        let mut scripts = Vec::new();
        for k in 0..(steps - 1) {
            let call = tool_call(&format!("t{k}"), 0, "read");
            scripts.push(vec![
                tool_call_parsed(0, call),
                finished_with_usage(StopReason::ToolUse, input_for(k)),
            ]);
        }
        // A buffer script for tier 2's own possible provider call (compaction.md §4.2-§4.4):
        // once the LAST ordinary step's preventive check crosses the threshold, `pass` may
        // call `summarize`, which uses the SAME `Provider` — i.e. the SAME `SequencedProvider`
        // queue — as every ordinary step. `should_compact` staying `true` (a compaction pass
        // never updates `TokenHistory`) means this can only happen once more before the turn's
        // very last step, so exactly one buffer script covers it; the "does not fire" script
        // never reaches should_compact at all, so this script is simply never popped for it.
        scripts.push(vec![
            content_finished_event(),
            finished(StopReason::EndTurn, true),
        ]);
        scripts.push(vec![
            content_finished_event(),
            finished_with_usage(StopReason::EndTurn, input_for(steps - 1)),
        ]);
        scripts
    }

    // ---- preventive_check_fires_once_the_threshold_is_reached /
    //      preventive_check_does_not_fire_below_the_threshold ----
    //
    // Both scripts run the SAME number of steps (`RETAINED_TAIL_STEPS + 2`, so `choose_cut`
    // could always succeed) with the SAME `NoOpTool` — the only difference is whether
    // `usage.input` ever crosses `COMPACTION_TRIGGER_PERCENT` of the body budget. That is what
    // makes an absent `compaction_started` in the second test meaningful: a version of the
    // site that fired unconditionally (or that never checked `should_compact` at all) would
    // produce one here too, since the cut itself is always available.

    #[test]
    fn preventive_check_fires_once_the_threshold_is_reached() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("preventive-fires");
        let cfg = compaction_session_config(&dir, Some(200));
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
            name: "read",
            body: "content".to_string(),
        })];
        // window=200, reserve=0, preamble=20 (step 0) => body_budget=180; threshold fires at
        // body_tokens>=153, i.e. latest_input>=173 (compaction.md §2.4). Growing by 20/step
        // crosses that comfortably before the last step.
        let scripts = scripted_growth_turn(|k| 20 + 20 * u64::from(k));
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(reason, TurnEndReason::Completed);
        assert!(
            journal_kinds(&sink).contains(&"compaction_started"),
            "the preventive check must fire once body_tokens crosses \
             COMPACTION_TRIGGER_PERCENT of the body budget"
        );
        assert_turn_validates_clean(&sink);
    }

    #[test]
    fn preventive_check_does_not_fire_below_the_threshold() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("preventive-below");
        let cfg = compaction_session_config(&dir, Some(200));
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
            name: "read",
            body: "content".to_string(),
        })];
        // Same window/reserve/preamble as the firing test, but usage never grows past the
        // preamble's own cost — body_tokens stays at 0 the entire turn.
        let scripts = scripted_growth_turn(|_| 20);
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(reason, TurnEndReason::Completed);
        assert!(
            !journal_kinds(&sink).contains(&"compaction_started"),
            "flat, low usage must never cross the threshold — the site must not fire even \
             though a legal cut is available the whole time"
        );
        assert_turn_validates_clean(&sink);
    }

    // ---- reactive_compress_fires_once_then_aborts_at_attempt_2 ----

    /// §2.5's reactive trigger, driven through a real turn: every `stream()` call fails
    /// `ContextOverflow` (`PersistentErrorProvider`, reused from the ladder-termination tests
    /// above). `recovery_for(ContextOverflow, 1) == Compress` re-issues the step once;
    /// `recovery_for(ContextOverflow, 2) == Abort` ends the turn. `context_window: None` is
    /// deliberate — the reactive trigger takes no budget arithmetic (`PassRequest::Maximal`),
    /// so it must behave identically whether or not a window is configured.
    #[test]
    fn reactive_compress_fires_once_then_aborts_at_attempt_2() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("reactive-compress");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];

        let calls = Arc::new(AtomicU32::new(0));
        let provider: Box<dyn Provider> = Box::new(PersistentErrorProvider {
            class: ErrorClass::ContextOverflow,
            name: "provider-a",
            calls: calls.clone(),
        });
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(reason, TurnEndReason::Aborted);
        assert_eq!(turn_ended_reason(&sink), TurnEndReason::Aborted);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "attempt 1 (fails, Compress, re-issued) and attempt 2 (fails, Abort) — never a third"
        );

        let compress_count = sink
            .log()
            .events()
            .iter()
            .filter(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::RecoveryApplied {
                        recovery: Recovery::Compress,
                        ..
                    })
                )
            })
            .count();
        assert_eq!(
            compress_count, 1,
            "Compress must fire exactly once per step"
        );

        assert_turn_validates_clean(&sink);
    }

    // ---- Agent::set_mcp (mcp-plan.md Task 10, mcp.md §2.5) ----

    /// The `(tools, provider, policy, approver, cfg)` a single-probe-call turn needs — pure
    /// values, borrowing neither `sink` nor `clock`, so every `agent_*_mcp_*` and
    /// `agent_*_web_*` test can build an `Agent` inline (over their OWN `sink`/`clock`) and still
    /// share this setup.
    type ProbeIngredients = (
        Vec<Box<dyn Tool>>,
        Box<dyn Provider>,
        Box<dyn Policy>,
        Box<dyn Approver>,
        SessionConfig,
    );

    /// The turn's script and the rest of its ingredients, over `probe` — a tool named "read" —
    /// as the only tool: one `read` call in the first step, a plain finish in the second.
    fn probe_ingredients(dir: &Path, probe: Box<dyn Tool>) -> ProbeIngredients {
        let tools: Vec<Box<dyn Tool>> = vec![probe];
        let call = tool_call("t0", 0, "read");
        let scripts = vec![
            vec![
                tool_call_parsed(0, call),
                finished(StopReason::ToolUse, false),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
        ];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));
        (tools, provider, policy, approver, session_config(dir))
    }

    /// [`probe_ingredients`] over [`McpProbeTool`].
    fn mcp_probe_ingredients(dir: &Path) -> ProbeIngredients {
        probe_ingredients(dir, Box::new(McpProbeTool))
    }

    /// [`probe_ingredients`] over [`WebProbeTool`].
    fn web_probe_ingredients(dir: &Path) -> ProbeIngredients {
        probe_ingredients(dir, Box::new(WebProbeTool))
    }

    /// [`probe_ingredients`] over [`UserProbeTool`].
    fn user_probe_ingredients(dir: &Path) -> ProbeIngredients {
        probe_ingredients(dir, Box::new(UserProbeTool))
    }

    /// The probe tool's plain output, read back out of a sink a completed turn just ran
    /// against — `agent` must already be done being used by the time this is called (NLL:
    /// its internal `&mut sink` borrow must have ended), exactly like every other turn-level
    /// test's `sink.log()` read after `agent.run_turn(..)`.
    fn read_probe_output(sink: &MemorySink) -> String {
        let results: Vec<&ToolOutcome> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => Some(&r.outcome),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 1);
        match results[0] {
            ToolOutcome::Ok { content } => content
                .iter()
                .find_map(|c| match c {
                    ContentBlock::Text { text } => Some(text.clone()),
                    _ => None,
                })
                .expect("probe tool output has a text block"),
            other => panic!("expected ToolOutcome::Ok, got {other:?}"),
        }
    }

    /// An `Agent` that never calls `set_mcp` reaches `ToolContext.mcp` as `NoMcpServers` — the
    /// same empty roster the pre-Task-10 hardcoded `&NoMcpServers` field always produced.
    /// "Behaves identically" (mcp-plan.md Task 10's own phrase): this is the byte-identical
    /// default, not merely "some default."
    #[test]
    fn agent_with_no_set_mcp_defaults_to_no_mcp_servers() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("mcp-probe-default");
        let (tools, provider, policy, approver, cfg) = mcp_probe_ingredients(&dir);

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(read_probe_output(&sink), "servers=0");
    }

    /// `Agent::set_mcp` wires the pool into every `ToolContext` `run_step` builds for the rest
    /// of the turn — the probe tool sees the wired pool's roster, not `NoMcpServers`'s.
    #[test]
    fn agent_set_mcp_wires_the_pool_into_tool_context() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("mcp-probe-wired");
        let (tools, provider, policy, approver, cfg) = mcp_probe_ingredients(&dir);
        let mcp = FakeMcp { server_count: 2 };

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_mcp(&mcp);
        agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(read_probe_output(&sink), "servers=2");
    }

    // ---- Agent::set_web (webfetch-plan.md Task 8, webfetch.md §7.5) ----

    /// An `Agent` that never calls `set_web` reaches `ToolContext.web` as `NoWeb` — its one
    /// answer, `Refused(NotConfigured)`, is what a session built before this seam existed gets
    /// from any `webfetch` call (webfetch.md §3.3's last row). "Behaves byte-identically"
    /// (`set_web`'s own recorded reason): this is the shipped default, not merely "some default".
    #[test]
    fn agent_with_no_set_web_defaults_to_no_web() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("web-probe-default");
        let (tools, provider, policy, approver, cfg) = web_probe_ingredients(&dir);

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(
            read_probe_output(&sink),
            format!("{:?}", WebOutcome::Refused(WebRefusal::NotConfigured))
        );
        assert_turn_validates_clean(&sink);
    }

    /// `Agent::set_web` wires the fetcher into every `ToolContext` `run_step` builds for the
    /// rest of the turn — the probe tool reaches the wired double (it records the call, and its
    /// answer comes back), not `NoWeb`.
    #[test]
    fn agent_set_web_wires_the_fetcher_into_tool_context() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("web-probe-wired");
        let (tools, provider, policy, approver, cfg) = web_probe_ingredients(&dir);
        let web = FakeWeb {
            calls: Mutex::new(Vec::new()),
        };

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_web(&web);
        agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(read_probe_output(&sink), format!("{:?}", FakeWeb::answer()));
        assert_eq!(
            *web.calls.lock().unwrap(),
            vec![(WEB_PROBE_URL.to_string(), WEB_PROBE_MAX_TEXT_BYTES)],
            "the double must see the probe's one call, url and cap verbatim"
        );
        assert_turn_validates_clean(&sink);
    }

    // ---- Agent::set_user (the T3a brief) ----

    /// An `Agent` that never calls `set_user` reaches `ToolContext.user` as `NoUser` — its one
    /// answer, `NobodyToAsk`. This is what a child session gets (it never wires one), so it is
    /// also the proof that a child's `ask_user` cannot reach a human even if the tool were there.
    #[test]
    fn agent_with_no_set_user_defaults_to_no_user() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("user-probe-default");
        let (tools, provider, policy, approver, cfg) = user_probe_ingredients(&dir);

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(
            read_probe_output(&sink),
            format!("{:?}", AskOutcome::NobodyToAsk)
        );
        assert_turn_validates_clean(&sink);
    }

    /// `Agent::set_user` wires the seam into every `ToolContext` `run_step` builds for the rest of
    /// the turn — the probe tool reaches the wired double (it records the question, and its
    /// answer comes back), not `NoUser`.
    #[test]
    fn agent_set_user_wires_the_seam_into_tool_context() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("user-probe-wired");
        let (tools, provider, policy, approver, cfg) = user_probe_ingredients(&dir);
        let user = FakeUser {
            calls: Mutex::new(Vec::new()),
        };

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_user(&user);
        agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        assert_eq!(
            read_probe_output(&sink),
            format!("{:?}", FakeUser::answer())
        );
        assert_eq!(
            *user.calls.lock().unwrap(),
            vec![vec![user_probe_question()]],
            "the double must see the probe's one question list, verbatim"
        );
        assert_turn_validates_clean(&sink);
    }

    // ---- hooks-plan.md Task 6: PostToolUse injection at the next step boundary, and Stop ----

    /// A `ToolHooks` double whose `post_tool_use` always answers a fixed `additionalContext`
    /// and whose `stop` always answers `None` (never blocks). Everything else is `NoToolHooks`'s
    /// own no-op — standing in for a real `PostToolUse` handler without a process.
    struct ContextReturningHooks {
        context: Vec<ContentBlock>,
    }

    impl ToolHooks for ContextReturningHooks {
        fn pre_tool_use(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _cwd: &Path,
            _step: StepId,
        ) -> Result<HookNarrowing, SinkError> {
            Ok(HookNarrowing::Unchanged)
        }

        fn post_tool_use(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _outcome: &ToolOutcome,
            _at: StepId,
        ) -> Result<Vec<ContentBlock>, SinkError> {
            Ok(self.context.clone())
        }

        fn stop(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _turn: TurnId,
            _stop_hook_active: bool,
        ) -> Result<Option<Vec<ContentBlock>>, SinkError> {
            Ok(None)
        }

        fn on_approval_requested(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _summary: &str,
            _step: StepId,
        ) -> Result<(), SinkError> {
            Ok(())
        }

        fn on_approval_decided(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _decision: ApprovalDecision,
            _step: StepId,
        ) -> Result<(), SinkError> {
            Ok(())
        }

        fn on_subagent_start(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _child: &SessionId,
            _call: &ToolCallId,
            _step: StepId,
        ) -> Result<(), SinkError> {
            Ok(())
        }

        fn on_subagent_stop(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _child: &SessionId,
            _outcome: &hephaestus_events::ChildOutcome,
            _step: StepId,
        ) -> Result<(), SinkError> {
            Ok(())
        }

        fn gates_pre_tool_use(&self) -> bool {
            false
        }
    }

    /// A `ToolHooks` double whose `stop` answers a scripted sequence of `Some(block)`/`None`,
    /// one entry consumed per call, and records `stop_hook_active` as seen on each call — used
    /// to drive the `Stop`-block reopen loop and the consecutive-block cap without a process.
    /// `post_tool_use` is `NoToolHooks`'s own no-op (empty), since these tests are about `Stop`
    /// alone.
    struct ScriptedStopHooks {
        script: Mutex<VecDeque<bool>>,
        block_content: Vec<ContentBlock>,
        stop_hook_active_seen: Mutex<Vec<bool>>,
    }

    impl ScriptedStopHooks {
        fn new(script: Vec<bool>, block_content: Vec<ContentBlock>) -> Self {
            ScriptedStopHooks {
                script: Mutex::new(script.into_iter().collect()),
                block_content,
                stop_hook_active_seen: Mutex::new(Vec::new()),
            }
        }
    }

    impl ToolHooks for ScriptedStopHooks {
        fn pre_tool_use(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _cwd: &Path,
            _step: StepId,
        ) -> Result<HookNarrowing, SinkError> {
            Ok(HookNarrowing::Unchanged)
        }

        fn post_tool_use(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _outcome: &ToolOutcome,
            _at: StepId,
        ) -> Result<Vec<ContentBlock>, SinkError> {
            Ok(Vec::new())
        }

        fn stop(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _turn: TurnId,
            stop_hook_active: bool,
        ) -> Result<Option<Vec<ContentBlock>>, SinkError> {
            self.stop_hook_active_seen
                .lock()
                .unwrap()
                .push(stop_hook_active);
            let block = self.script.lock().unwrap().pop_front().expect(
                "ScriptedStopHooks exhausted: the turn called stop() more times than scripted",
            );
            Ok(if block {
                Some(self.block_content.clone())
            } else {
                None
            })
        }

        fn on_approval_requested(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _summary: &str,
            _step: StepId,
        ) -> Result<(), SinkError> {
            Ok(())
        }

        fn on_approval_decided(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _decision: ApprovalDecision,
            _step: StepId,
        ) -> Result<(), SinkError> {
            Ok(())
        }

        fn on_subagent_start(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _child: &SessionId,
            _call: &ToolCallId,
            _step: StepId,
        ) -> Result<(), SinkError> {
            Ok(())
        }

        fn on_subagent_stop(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _child: &SessionId,
            _outcome: &hephaestus_events::ChildOutcome,
            _step: StepId,
        ) -> Result<(), SinkError> {
            Ok(())
        }

        fn gates_pre_tool_use(&self) -> bool {
            false
        }
    }

    /// `SurfaceEvent::VARIANTS` is still 5 (hooks-plan.md Global Constraint 8, re-asserted at
    /// the point of this task's own closure test, as its own text requires).
    #[test]
    fn surface_event_variants_still_five() {
        assert_eq!(SurfaceEvent::VARIANTS, 5);
    }

    /// The `PostToolUse` context from step 0 (a real tool call) lands on step 1 — the next step
    /// that actually opens — AFTER step 1's own drain (a pre-queued steer occupies slot 0), at
    /// `next_prelude_slot` computed live: asserted on the `SurfaceKey` directly, never on "slot
    /// 0" (hooks.md §4.2.1, hooks-plan.md Task 6).
    #[test]
    fn post_tool_use_context_lands_on_the_next_step_after_its_own_drain_at_the_next_free_slot() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("post-tool-use-injection");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
            name: "read",
            body: "contents".to_string(),
        })];

        let call = tool_call("t0", 0, "read");
        let scripts = vec![
            vec![
                tool_call_parsed(0, call),
                finished(StopReason::ToolUse, false),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
        ];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        // A pre-queued steer occupies step (0,1)'s prelude slot 0 — this is what makes the
        // assertion below "the SurfaceKey, not slot 0" meaningful (Task 6's own test list).
        let steer_content = vec![ContentBlock::text("also check the fixtures")];
        let mut controls = ScriptedControls::new(vec![
            vec![],
            vec![ControlEvent::Steer {
                channel: SteerChannel::Steer,
                content: steer_content.clone(),
            }],
        ]);

        let hook_context = vec![ContentBlock::text("the read touched a secret file")];
        let mut hooks = ContextReturningHooks {
            context: hook_context.clone(),
        };

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_controls(&mut controls);
        agent.set_tool_hooks(&mut hooks);

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();
        assert_eq!(reason, TurnEndReason::Completed);

        let synthetic_msgs: Vec<&UserMessage> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m))
                    if m.origin == UserOrigin::Synthetic =>
                {
                    Some(m)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            synthetic_msgs.len(),
            1,
            "exactly one PostToolUse-injected UserMessage"
        );
        assert_eq!(synthetic_msgs[0].step, StepId::new(0, 1));
        assert_eq!(
            synthetic_msgs[0].slot, 1,
            "slot 0 is the pre-queued steer's; the injection lands at the NEXT free slot, \
             computed live — not hardcoded to 0"
        );
        assert_eq!(synthetic_msgs[0].content, hook_context);

        assert_turn_validates_clean(&sink);
    }

    /// A `PostToolUse` context (from step 0's tool call, which ALSO ends the turn — a scripted
    /// edge case a real provider would not produce, but nothing in `run_step` forbids) and an
    /// operator's own pending follow-up land on the SAME step boundary without colliding: the
    /// follow-up drains first (the existing `drain_follow_up` path), the hook context second, at
    /// the next free slot (hooks-plan.md Task 6's own test list).
    #[test]
    fn post_tool_use_context_and_a_pending_follow_up_on_the_same_step_do_not_collide() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("post-tool-use-and-follow-up");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
            name: "read",
            body: "contents".to_string(),
        })];

        let call = tool_call("t0", 0, "read");
        // Step 0 both runs a tool call AND ends the turn (`EndTurn`, not `ToolUse`) — so its
        // `PostToolUse` context is produced, but the OUTER loop (not the inner one) is what
        // opens step 1, driven by the pre-queued follow-up below.
        let scripts = vec![
            vec![
                tool_call_parsed(0, call),
                finished(StopReason::EndTurn, true),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
        ];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let hook_context = vec![ContentBlock::text("the read touched a secret file")];
        let mut hooks = ContextReturningHooks {
            context: hook_context.clone(),
        };

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_tool_hooks(&mut hooks);

        let follow_up_content = vec![ContentBlock::text("one more thing")];
        agent
            .enqueue_steer(SteerChannel::FollowUp, follow_up_content.clone())
            .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();
        assert_eq!(reason, TurnEndReason::Completed);
        assert_eq!(turn_started_count(&sink), 1, "the SAME turn reopens");

        let step1_msgs: Vec<&UserMessage> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m)) if m.step == StepId::new(0, 1) => {
                    Some(m)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            step1_msgs.len(),
            2,
            "the follow-up and the hook context both land on step 1, no collision"
        );
        assert_eq!(step1_msgs[0].slot, 0);
        assert_eq!(step1_msgs[0].origin, UserOrigin::FollowUp);
        assert_eq!(step1_msgs[0].content, follow_up_content);
        assert_eq!(step1_msgs[1].slot, 1);
        assert_eq!(step1_msgs[1].origin, UserOrigin::Synthetic);
        assert_eq!(step1_msgs[1].content, hook_context);

        assert_turn_validates_clean(&sink);
    }

    /// A `PostToolUse` hook whose turn ends before another step opens (step 0's tool call ends
    /// the turn outright, `EndTurn` with no pending follow-up) never gets its context injected —
    /// the recorded gap hooks.md §4.2.1 names. `step_started_count == 1` is the proof that no
    /// second step ever opened for it to land on.
    #[test]
    fn post_tool_use_context_on_the_turns_last_step_is_never_injected() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("post-tool-use-dropped");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(NoOpTool {
            name: "read",
            body: "contents".to_string(),
        })];

        let call = tool_call("t0", 0, "read");
        let scripts = vec![vec![
            tool_call_parsed(0, call),
            finished(StopReason::EndTurn, true),
        ]];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut hooks = ContextReturningHooks {
            context: vec![ContentBlock::text("never seen")],
        };

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_tool_hooks(&mut hooks);

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();
        assert_eq!(reason, TurnEndReason::Completed);
        assert_eq!(step_started_count(&sink), 1, "no second step ever opened");
        assert!(
            sink.log().events().iter().all(|e| !matches!(
                &e.body,
                EventBody::Surface(SurfaceEvent::UserMessage(m)) if m.origin == UserOrigin::Synthetic
            )),
            "the dropped context must never surface as a UserMessage anywhere"
        );

        assert_turn_validates_clean(&sink);
    }

    /// A `Stop` block reopens the SAME `TurnId` — proven on the event stream (`turn_started_count
    /// == 1`), never on a return value — and the drained message carries `UserOrigin::FollowUp`,
    /// hooks.md §3.1 Gap 2's attribution gap, pinned rather than left to be discovered.
    /// `stop_hook_active` is `false` on the first call and `true` on the second.
    #[test]
    fn a_stop_block_reopens_the_same_turn_and_the_drained_message_carries_follow_up_origin() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("stop-block-reopens");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];
        let scripts = vec![
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
        ];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let block_content = vec![ContentBlock::text("keep going, you're not done")];
        let mut hooks = ScriptedStopHooks::new(vec![true, false], block_content.clone());

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_tool_hooks(&mut hooks);

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();
        assert_eq!(reason, TurnEndReason::Completed);
        assert_eq!(step_started_count(&sink), 2, "the block reopened once");
        assert_eq!(
            turn_started_count(&sink),
            1,
            "the SAME TurnId, not a new turn"
        );
        assert_eq!(turn_ended_count(&sink), 1);

        let step1_user_msgs: Vec<&UserMessage> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m)) if m.step == StepId::new(0, 1) => {
                    Some(m)
                }
                _ => None,
            })
            .collect();
        assert_eq!(step1_user_msgs.len(), 1);
        assert_eq!(
            step1_user_msgs[0].origin,
            UserOrigin::FollowUp,
            "Gap 2: harness-generated Stop-block text is attributed as a human follow-up"
        );
        assert_eq!(step1_user_msgs[0].content, block_content);

        assert_eq!(
            hooks.stop_hook_active_seen.into_inner().unwrap(),
            vec![false, true],
            "stop_hook_active is false on the first Stop check and true on the second"
        );

        assert_turn_validates_clean(&sink);
    }

    /// A single non-block resets the consecutive-block counter, and the cap still applies
    /// afterward: 2 blocks, a non-block (which the turn survives ONLY because a follow-up was
    /// already pending from elsewhere), then 9 more blocks — the first 8 of that second run are
    /// honored (the reset means they start counting from 0 again) and the 9th is refused with a
    /// notice, ending the turn (hooks-plan.md Task 6's own test list).
    #[test]
    fn a_non_block_resets_the_counter_and_the_cap_still_applies_after_the_reset() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("stop-block-reset-then-cap");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];

        // 12 steps: block, block, non-block, then 9 more blocks (the last of which is refused
        // by the cap rather than honored).
        let scripts: Vec<Vec<Result<ProviderEvent, ProviderError>>> = (0..12)
            .map(|_| {
                vec![
                    content_finished_event(),
                    finished(StopReason::EndTurn, true),
                ]
            })
            .collect();
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let block_content = vec![ContentBlock::text("keep going")];
        let script = {
            let mut s = vec![true, true, false];
            s.extend(std::iter::repeat_n(true, 9));
            s
        };
        let mut hooks = ScriptedStopHooks::new(script, block_content);

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_tool_hooks(&mut hooks);

        // The non-block (3rd call) would otherwise end the turn outright; pre-queuing a
        // follow-up keeps the SAME turn open into the second run of blocks, which is what lets
        // this test tell "the counter reset" apart from "the turn just ended."
        agent
            .enqueue_steer(SteerChannel::FollowUp, vec![ContentBlock::text("continue")])
            .unwrap();

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();
        assert_eq!(reason, TurnEndReason::Completed);
        assert_eq!(
            step_started_count(&sink),
            12,
            "2 blocks + 1 reset (kept alive by the pre-queued follow-up) + 8 honored blocks \
             (the reset counter, under the 8 cap) + 1 step whose own Stop call is refused = 12"
        );
        assert_eq!(turn_started_count(&sink), 1, "the SAME turn throughout");

        let notices = journal_kinds(&sink)
            .into_iter()
            .filter(|k| *k == "recovery_applied")
            .count();
        assert_eq!(
            notices, 1,
            "exactly one notice, for the 9th consecutive block refused by the cap"
        );
    }

    /// Nine consecutive blocks, no reset: the first eight are honored (eight reopenings), the
    /// ninth is refused with a notice and the turn ends instead of reopening a ninth time
    /// (hooks.md §3.1, §4.2, hooks-plan.md Task 6 — `HOOK_STOP_BLOCK_CAP` is 8).
    #[test]
    fn nine_consecutive_stop_blocks_end_the_turn_after_the_eighth_with_a_notice() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("stop-block-nine-consecutive");
        let cfg = session_config(&dir);
        let tools: Vec<Box<dyn Tool>> = vec![];

        let scripts: Vec<Vec<Result<ProviderEvent, ProviderError>>> = (0..9)
            .map(|_| {
                vec![
                    content_finished_event(),
                    finished(StopReason::EndTurn, true),
                ]
            })
            .collect();
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));
        let policy: Box<dyn Policy> = Box::new(AllowlistPolicy::v1());
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let block_content = vec![ContentBlock::text("keep going")];
        let mut hooks = ScriptedStopHooks::new(vec![true; 9], block_content);

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();
        agent.set_tool_hooks(&mut hooks);

        let reason = agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();
        assert_eq!(reason, TurnEndReason::Completed);
        assert_eq!(
            step_started_count(&sink),
            9,
            "8 honored reopenings + the initial step = 9 steps; the 9th Stop call is refused"
        );
        assert_eq!(turn_started_count(&sink), 1);
        assert_eq!(
            journal_kinds(&sink)
                .into_iter()
                .filter(|k| *k == "recovery_applied")
                .count(),
            1
        );

        assert_turn_validates_clean(&sink);
    }

    // ---- auto-mode-plan.md Task 7: set_permission_sandbox switches the exec ----

    /// `Agent::set_permission_sandbox` replaces the turn's `SandboxedExec` outright — proven by
    /// running a REAL `bash` call (the fake `NoOpTool`/`GatedTool` stand-ins other tests use
    /// never reach `ctx.exec`, so only `hephaestus_tools::catalog()`'s real `Bash` observes this)
    /// before and after the switch, and reading `last_enforcement()` off the private `exec`
    /// field — legal from here, `tests` being a descendant of the module that defines `Agent`.
    /// `Ask` (what `Agent::new` starts every session with, Ruling A3) leaves the network
    /// `Uncontrolled`; after `set_permission_sandbox(Auto)`, the very next `bash` call reports
    /// `Network::Denied` — the same `mode` value a caller would also have wrapped this session's
    /// `Policy` with (Ruling A5), never re-read from anywhere else.
    #[test]
    fn set_permission_sandbox_switches_the_exec() {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        use hephaestus_sandbox::Network;

        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = temp_dir("set-permission-sandbox");
        let cfg = session_config(&dir);

        /// Every call is `Allow` — this test is about the sandbox `bash` runs under, not about
        /// approval, so no `Approver` decision is ever exercised.
        struct AllowAll;
        impl Policy for AllowAll {
            fn decide(&self, _call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
                PolicyDecision::Allow
            }
        }

        fn bash_call(id: &str) -> ToolCallRef {
            ToolCallRef {
                id: ToolCallId::new(id),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({"command": "true"}),
            }
        }

        // Two turns' worth of steps: `SequencedProvider` pops one script per step regardless of
        // which turn it belongs to, so a flat four-entry queue serves `run_turn` called twice on
        // the same `Agent` (turn.rs test-fixture convention above; no test elsewhere in this
        // module calls `run_turn` a second time on one `Agent`, so this is spelled out fully
        // rather than assumed obvious).
        let scripts = vec![
            vec![
                tool_call_parsed(0, bash_call("bash1")),
                finished(StopReason::ToolUse, false),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
            vec![
                tool_call_parsed(0, bash_call("bash2")),
                finished(StopReason::ToolUse, false),
            ],
            vec![
                content_finished_event(),
                finished(StopReason::EndTurn, true),
            ],
        ];
        let provider: Box<dyn Provider> = Box::new(SequencedProvider::new(witness(), scripts));

        let tools: Vec<Box<dyn Tool>> = hephaestus_tools::catalog();
        let policy: Box<dyn Policy> = Box::new(AllowAll);
        let approver: Box<dyn Approver> =
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce));

        let mut agent = Agent::new(
            &mut sink,
            &clock,
            vec![provider],
            tools,
            policy,
            approver,
            cfg,
        )
        .unwrap();

        assert!(
            agent.exec.last_enforcement().is_none(),
            "nothing has run through the exec yet"
        );

        agent
            .run_turn(
                TurnId(0),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go")],
            )
            .unwrap();

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            assert_eq!(
                agent.exec.last_enforcement().unwrap().network(),
                Some(Network::Uncontrolled),
                "Ask is today's policy: the network stays uncontrolled"
            );
        }

        agent.set_permission_sandbox(PermissionMode::Auto).unwrap();

        // The switch discards whatever the OLD policy's `exec` had recorded: a stale label from
        // before the switch must never survive it.
        assert!(agent.exec.last_enforcement().is_none());

        agent
            .run_turn(
                TurnId(1),
                TurnTrigger::UserInput,
                vec![],
                vec![ContentBlock::text("go again")],
            )
            .unwrap();

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            assert_eq!(
                agent.exec.last_enforcement().unwrap().network(),
                Some(Network::Denied),
                "Auto denies the network, on the very next bash call after the switch"
            );
        }

        assert_turn_validates_clean(&sink);
    }
}
