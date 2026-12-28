//! One model request end to end (core spec §5, §9): shape, stream, overlap tool starts, land
//! the `AssistantMessage`, flush buffered dispatches, run the batch, instrument the cache.
//!
//! ## The ordering rule this module exists to honor
//!
//! design.md 2.3 wants tool calls dispatched *as they finish parsing*; events causal rule 4
//! requires `ToolCallDispatched` to **follow** the `AssistantMessage` that declares the call.
//! Both hold because starting a tool's execution and logging that it was dispatched are
//! separate acts:
//!
//! | Moment | Action |
//! |---|---|
//! | `ToolCallParsed` | start the tool **if side-effect-free** ([`speculation_safe`]); buffer a pending `ToolCallDispatched` |
//! | `Finished` | append `AssistantMessage`, built from the `ToolCallParsed` calls and nothing else |
//! | immediately after | flush the buffered `ToolCallDispatched` events, slot order; start the deferred (mutating) tools |
//! | `ToolBatchInvalidated` | cancel every started tool (join and discard — all of them are side-effect-free); discard the buffer (no dispatch, no deferred start); `AssistantMessage` still lands per §8.3 step 2; Task 7 owns pairing the voided calls |
//!
//! ### Speculation safety (§5.1)
//!
//! Starting a tool before its `AssistantMessage` lands means starting it before the harness
//! knows the message is even valid. If the stream then ends at a length stop,
//! `ToolBatchInvalidated` voids the whole batch — and a speculatively-started `write`, `edit`,
//! or `bash` would already have had its side effect while the log says the call was never
//! dispatched: a real mutation the model never learned about, and a false statement in the
//! transcript. So only `read`, `grep`, `glob` — the side-effect-free three — may start early;
//! everything else waits for the `AssistantMessage` to land. Spec §13 Q2 records the case for
//! moving this classification into a `Tool::side_effect_free()` declaration instead of holding
//! it here.
//!
//! ## The `run_step` signature — amended twice, now comprehensive
//!
//! Task 6's plan gave `run_step`'s signature as `(sink, clock, provider, witness,
//! after_transport_retry, step, cfg)` — with no way to reach a tool's `execute`. That could
//! not honor the ordering rule above: starting `read` "as it parses" and starting `write`
//! "after the message lands" both require *actually invoking a tool*, which needs the tool
//! catalog and its `ToolContext` (fs/exec/cwd/timeout). Task 6 raised this rather than silently
//! reinterpreting the plan, appending `tools: &'a [Box<dyn Tool>]` and
//! `tool_ctx: &'a ToolContext<'a>` after the plan's six parameters.
//!
//! Task 6.5 closes the second hole the Task 6 review found — nothing called `Policy::decide`
//! in this path, so every call ran unapproved — by adding `policy: &dyn Policy` and
//! `approver: &mut dyn Approver`. The plan's Task 6.5 section amends the signature
//! comprehensively, placing both pairs together right after `provider`:
//! `(sink, clock, provider, tools, tool_ctx, policy, approver, witness, after_transport_retry,
//! step, cfg)` — the order `run_step` below actually has, superseding Task 6's append-at-the-
//! end placement.

use std::collections::BTreeSet;
use std::thread;

use hephaestus_events::{
    AssistantMessage, ContentBlock, ErrorClass, EventBody, JournalEvent, Lane, LatencyPhase,
    MetricSample, ModelContext, NodeBody, Recovery, Seq, StepId, StopReason, SurfaceEvent,
    SurfaceKey, Timestamp, ToolCallId, ToolCallRef, ToolOutcome,
};
use hephaestus_providers::{
    CacheObservation, PrefixWitness, Provider, ProviderError, ProviderEvent, Usage,
    attribute_cache_break, into_terminal_stream,
};
use hephaestus_tools::{Tool, ToolContext, ToolFailure, find};

use crate::approver::Approver;
use crate::config::{SessionConfig, TASK_TOOL_NAME};
use crate::delegate::Delegate;
use crate::dispatch::{self, Pending, UnknownTool};
use crate::eviction::record_result;
use crate::hooks::ToolHooks;
use crate::orchestrator::{self, GateOutcome};
use crate::policy::{Policy, PolicyDecision};
use crate::recovery;
use crate::sink::{Clock, EventSink, SinkError};

/// `read`, `grep`, `glob`: the side-effect-free three that may start on `ToolCallParsed`,
/// before their `AssistantMessage` lands (core spec §5.1). Every other tool name — including
/// one this catalog does not know — is treated as mutating and starts only after the message
/// is durably logged. Spec §13 Q2 records the case for a future `Tool::side_effect_free()`
/// declaration instead of this fixed set.
///
/// **`hooks` (hooks.md §4.4, hooks-plan.md Task 5, ruling by default awaiting ratification —
/// hooks.md §13.1 Q1): configuring any `PreToolUse` handler makes this answer `false` for
/// EVERY tool, never just the mutating ones.** A speculatively-started call skips `gate`
/// entirely (the `if !started_ids.contains(&call.id)` guard below), so a hook wired into `gate`
/// would never see a `read`/`grep`/`glob` that started early — a silent hole in a permission
/// mechanism. `hooks.gates_pre_tool_use()` is the one thing this function consults on `hooks`;
/// it never spawns a process itself.
pub fn speculation_safe(tool_name: &str, hooks: &dyn ToolHooks) -> bool {
    !hooks.gates_pre_tool_use() && matches!(tool_name, "read" | "grep" | "glob")
}

/// What one step produced, for the turn loop (Task 9) to act on.
#[derive(Clone, PartialEq, Debug)]
pub struct StepOutcome {
    /// Why the model stopped generating.
    pub stop_reason: StopReason,
    /// The calls the `AssistantMessage` declared, in slot order.
    pub calls: Vec<ToolCallRef>,
    /// `None` when the endpoint reported no usage — `run_step` emits no `Tokens` metric in
    /// that case (core spec §9), and this field mirrors that: it is never a zeroed `Usage`.
    pub usage: Option<Usage>,
    /// Whether `ProviderEvent::ToolBatchInvalidated` fired for this step (core spec §8.3).
    ///
    /// Added by Task 9 (turn loop), which found a real gap integrating this struct: `calls`
    /// still comes back non-empty on an invalidated batch (the `AssistantMessage` still
    /// declared them — see this module's own `tool_batch_invalidated_lands_message_and_skips_batch`
    /// test), and `stop_reason` alone (`MaxTokens` with non-empty `calls`) is not a SAFE signal
    /// for a caller to distinguish "the batch was voided, call `void_batch`" from "the batch ran
    /// normally and every call already has a real `ToolResult`" — treating the latter as the
    /// former would call `void_batch` on already-answered calls and hit
    /// `AppendError::DuplicateResult`. `run_step` already tracks this fact internally (the
    /// `invalidated` local in the loop below); this field is that fact, exposed. A caller must
    /// call [`crate::recovery::void_batch`] when this is `true` and must NOT when it is `false`
    /// — Global Constraint 6 (paired results) depends on getting this exactly right.
    pub batch_invalidated: bool,
    /// The accumulated `additionalContext` every `PostToolUse` handler returned for this
    /// step's batch, in call order (hooks.md §4.2.1, hooks-plan.md Task 6). **Appends nothing
    /// itself** — `post_tool_use` never writes to the surface; `turn.rs` injects this as one
    /// `UserMessage { origin: Synthetic }` at the NEXT step that actually opens, at
    /// `next_prelude_slot` computed live there, never here (there is no step N+1 to inject
    /// into yet at the point this struct is built). Empty when the batch was invalidated (no
    /// call in it ever reached `post_tool_use`) or when no hook returned any context.
    pub hook_context: Vec<ContentBlock>,
}

/// What a step can fail with. Task 7's recovery ladder consumes this.
#[derive(Clone, PartialEq, Debug)]
pub enum StepError {
    /// The event store failed. Per core spec §8.1, `core` cannot append anything further —
    /// this propagates untouched and never enters the recovery ladder.
    Sink(SinkError),
    /// The provider's terminal `Err` (from `stream`, or from a pre-stream `shape` failure),
    /// carrying the `ErrorClass` the ladder classifies on.
    Provider(ProviderError),
    /// The live turn was stopped before the assistant message was committed.
    Stopped,
}

impl std::fmt::Display for StepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StepError::Stopped => write!(f, "turn stopped"),
            StepError::Sink(err) => write!(f, "{err}"),
            StepError::Provider(err) => write!(f, "provider error: {}", err.message),
        }
    }
}

impl std::error::Error for StepError {}

/// Reconstructs the `ToolOutcome` a just-completed call's `ToolResult` carries, for
/// [`ToolHooks::post_tool_use`] (hooks.md §4.2.1, hooks-plan.md Task 6). Read from the
/// just-appended `ModelContext` rather than from `record_result`'s own return value
/// (`crates/core/src/eviction.rs::record_result` returns only a `Seq` — Task 6's file list is
/// `step.rs`/`turn.rs`/`hooks.rs`/`compaction.rs`, and does not include `eviction.rs` or
/// `dispatch.rs`).
///
/// **Exact for the common cases, approximate for one field.** `NodeBody::ToolResult` carries
/// the outcome's `content` verbatim for `Ok` (`crates/events/src/projection.rs`'s
/// `tool_result_body`: `Ok { content } => (content.clone(), false)`), and for `Failed` carries
/// its `message` verbatim too (wrapped as the node's one `Text` block) — both round-trip
/// exactly. What projection does NOT carry is `Failed`'s `ErrorClass`: `is_error` is a bare
/// `bool`, so a reconstructed `Failed` always reports `ErrorClass::ToolFailure` regardless of
/// the real cause (`Timeout`, `SandboxDenied`, …) — a recorded, narrow gap. **Never
/// `Synthetic`**: this function's one caller only reaches calls that were NOT denied by the
/// gate and were NOT part of an invalidated batch, and neither `orchestrator::gate`'s `deny()`
/// nor `recovery::void_batch` — the only two `Synthetic` producers in this crate — is on that
/// path; every call `record_result` itself ever logs is `Ok` or `Failed`, never `Synthetic`.
fn tool_outcome_for(ctx: &ModelContext, step: StepId, slot: u16) -> ToolOutcome {
    let key = SurfaceKey::node(step, Lane::Results, slot);
    match ctx
        .nodes()
        .iter()
        .find(|node| node.key() == key)
        .map(|node| node.body())
    {
        Some(NodeBody::ToolResult {
            content, is_error, ..
        }) => {
            if *is_error {
                let message = content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("");
                ToolOutcome::Failed {
                    class: ErrorClass::ToolFailure,
                    message,
                }
            } else {
                ToolOutcome::Ok {
                    content: content.clone(),
                }
            }
        }
        // Unreachable in practice (Global Constraint 6: every non-denied, non-invalidated call
        // gets exactly one `ToolResult` at its declared slot, appended above before this
        // function's one caller runs) — degraded rather than panicking, per this crate's own
        // honesty-states doctrine (hooks-plan.md Global Constraint 16).
        _ => ToolOutcome::Failed {
            class: ErrorClass::Internal,
            message: "no ToolResult node found for this call's declared slot".to_string(),
        },
    }
}

/// Runs one model request end to end. See the module docs for the ordering rule this
/// implements and for why `tools`/`tool_ctx` were added beyond the plan's literal signature.
#[allow(clippy::too_many_arguments)]
pub fn run_step<'a>(
    sink: &mut dyn EventSink,
    clock: &'a dyn Clock,
    provider: &dyn Provider,
    tools: &'a [Box<dyn Tool>],
    tool_ctx: &'a ToolContext<'a>,
    policy: &dyn Policy,
    approver: &mut dyn Approver,
    hooks: &mut dyn ToolHooks,
    witness: &mut Option<PrefixWitness>,
    after_transport_retry: bool,
    step: StepId,
    cfg: &SessionConfig,
    delegate: &mut Option<&mut dyn Delegate>,
) -> Result<StepOutcome, StepError> {
    run_step_interruptible(
        sink,
        clock,
        provider,
        tools,
        tool_ctx,
        policy,
        approver,
        hooks,
        witness,
        after_transport_retry,
        step,
        cfg,
        delegate,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_step_interruptible<'a>(
    sink: &mut dyn EventSink,
    clock: &'a dyn Clock,
    provider: &dyn Provider,
    tools: &'a [Box<dyn Tool>],
    tool_ctx: &'a ToolContext<'a>,
    policy: &dyn Policy,
    approver: &mut dyn Approver,
    // The `ToolHooks` seam (hooks.md §4.2, hooks-plan.md Task 5): forced onto this signature
    // because `gate` (called below) needs one and `gate` is called from here — never
    // `Option`-wrapped, the caller (`turn::Agent::run_step_with_recovery`) already resolved it
    // to a concrete `NoToolHooks` fallback, `witness`'s and `delegate`'s own precedent one
    // parameter over.
    hooks: &mut dyn ToolHooks,
    witness: &mut Option<PrefixWitness>,
    after_transport_retry: bool,
    step: StepId,
    cfg: &SessionConfig,
    // The `Delegate` seam (subagents.md §8.2, §8.3, Task 4): `*delegate == None` on every
    // session with no `Delegate` wired (`Agent::set_delegate` never called) — a `task` call in
    // that case never reaches `dispatch::start_call` and never becomes an unresolved-tool
    // result; it records a `ToolFailure::failed` naming that this server does not run
    // subagents (`dispatch::run_delegated`'s own doc). `&mut Option<..>`, not
    // `Option<&mut ..>`: a batch may carry more than one `task` call, and the post-message loop
    // below may call `dispatch::run_delegated` more than once — reborrowing a bare
    // `Option<&mut dyn Trait>` across multiple calls in a loop hits a real rustc borrowck
    // limitation, while a `&mut Option<..>` argument gets Rust's ordinary implicit
    // reborrow-at-the-call-site each time (`dispatch::run_delegated`'s own doc has the full
    // argument).
    delegate: &mut Option<&mut dyn Delegate>,
    interrupt: Option<&hephaestus_providers::TurnInterrupt>,
) -> Result<StepOutcome, StepError> {
    let stopped = || interrupt.is_some_and(hephaestus_providers::TurnInterrupt::requested);
    if stopped() {
        return Err(StepError::Stopped);
    }
    let ctx = sink.context().map_err(StepError::Sink)?;
    let shaped = provider
        .shape(&ctx, &cfg.params, sink.blobs())
        .map_err(StepError::Provider)?;

    let request_model = shaped.witness.model.clone();
    let prefix_digest = shaped.witness.prefix_digest();
    let params_digest = shaped.witness.params_digest();

    let started_at = clock.now();
    sink.append(
        started_at,
        EventBody::Journal(JournalEvent::RequestStarted {
            step,
            model: request_model,
            prefix_digest: prefix_digest.clone(),
            params_digest,
        }),
    )
    .map_err(StepError::Sink)?;

    // §8.5: shaping may have silently dropped content to produce a request the wire would
    // accept. `detail()` is `None` when clean, so a clean request logs nothing here.
    if let Some(detail) = shaped.diagnostics.detail() {
        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::RecoveryApplied {
                recovery: Recovery::FallBack,
                detail,
            }),
        )
        .map_err(StepError::Sink)?;
    }

    if stopped() {
        return Err(StepError::Stopped);
    }
    let stream = into_terminal_stream(provider.stream(&shaped));
    // `shaped.body` is never needed again; `shaped.diagnostics` already was (it's `Copy`).
    // Only the witness survives past this point, for cache-break attribution below.
    let current_witness = shaped.witness;

    thread::scope(|scope| {
        let mut message_content: Vec<ContentBlock> = Vec::new();
        let mut calls: Vec<ToolCallRef> = Vec::new();
        let mut source_deltas: Vec<Seq> = Vec::new();
        let mut pending: Vec<Pending<'_, 'a>> = Vec::new();
        let mut started_ids: BTreeSet<ToolCallId> = BTreeSet::new();
        let mut invalidated = false;
        let mut first_delta_at: Option<Timestamp> = None;
        let mut finished: Option<(StopReason, Option<Usage>, CacheObservation)> = None;

        for event in stream {
            // Includes an I/O error raised to wake a stalled read. Never retry it.
            // Dropping the stream closes it. The scope joins speculative reads.
            if stopped() {
                return Err(StepError::Stopped);
            }
            match event.map_err(StepError::Provider)? {
                // Live notifications only (providers spec §3.2) — nothing durable, nothing
                // this loop needs to act on.
                ProviderEvent::MessageStarted { .. } | ProviderEvent::BlockStarted { .. } => {}
                ProviderEvent::Delta { block, delta } => {
                    if first_delta_at.is_none() {
                        first_delta_at = Some(clock.now());
                    }
                    let seq = sink
                        .append(
                            clock.now(),
                            EventBody::Journal(JournalEvent::StreamDelta { step, block, delta }),
                        )
                        .map_err(StepError::Sink)?;
                    source_deltas.push(seq);
                }
                ProviderEvent::BlockFinished { content, .. } => {
                    message_content.push(content);
                }
                ProviderEvent::ToolCallParsed { call, .. } => {
                    // Speculate now, only for the side-effect-free three, only while the batch
                    // is still live, and only if the gate ALREADY allows it outright (core spec
                    // §5.1: speculate iff side-effect-free AND policy-allows). This is a bare
                    // `policy.decide` — never the full gate — because `Ask` would mean
                    // consulting a potentially-blocking `Approver` mid-stream, and a mid-stream
                    // `Deny` must not silently skip past. Either non-`Allow` decision instead
                    // defers this call to the post-`AssistantMessage` batch below, where the
                    // full gate runs; `decide` is pure, so re-deciding it there is redundant,
                    // never unsafe. Execution starting is entirely separate from the
                    // `ToolCallDispatched` log entry, which is buffered (as `calls`) and only
                    // flushed once the `AssistantMessage` has landed, below.
                    // `speculation_safe` admits only `read`/`grep`/`glob` (Task 4 leaves this
                    // function untouched, per subagents.md §8.3) — `task` is never among them,
                    // so a `task` call can never start before its `AssistantMessage` lands. See
                    // `speculation_never_starts_task_before_the_assistant_message_lands` below.
                    if !invalidated
                        && speculation_safe(&call.name, &*hooks)
                        && matches!(policy.decide(&call, tool_ctx.cwd), PolicyDecision::Allow)
                        && let Some(tool) = find(tools, &call.name)
                    {
                        started_ids.insert(call.id.clone());
                        pending.push(Pending::Spawned(dispatch::start_call(
                            scope,
                            tool,
                            tool_ctx,
                            clock,
                            call.clone(),
                        )));
                    }
                    calls.push(call);
                }
                ProviderEvent::ToolBatchInvalidated { .. } => {
                    invalidated = true;
                }
                ProviderEvent::Finished {
                    stop_reason,
                    usage,
                    cache,
                } => {
                    // §8.4 (amended): an empty/keepalive-only 200 — zero content blocks, zero
                    // tool calls, `StopReason::EndTurn` — is "the model said nothing, politely"
                    // on OpenAI's dialect (Anthropic already reports this as `Err(Transport)`,
                    // which never reaches this arm at all). Normalizing it HERE, inside the
                    // `Finished` handler and before it can become a `StepOutcome`, means both
                    // dialects are the SAME code path from this point on: the same
                    // `ErrorClass::Transport`, retried on the same §8.1 ladder against the same
                    // `MAX_ATTEMPTS_PER_STEP` budget as a real transport hiccup — no second
                    // retry-decision site in `turn.rs`, no dialect taught to lie.
                    // `is_empty_response` has no other caller.
                    if recovery::is_empty_response(&message_content, &calls, stop_reason) {
                        return Err(StepError::Provider(ProviderError {
                            class: hephaestus_events::ErrorClass::Transport,
                            provider: provider.name().to_string(),
                            message: "empty response (no content, no tool calls) — normalized \
                                      per core §8.4"
                                .to_string(),
                            status: Some(200),
                            retry_after_ms: None,
                        }));
                    }
                    finished = Some((stop_reason, usage, cache));
                    break;
                }
            }
        }

        if stopped() {
            return Err(StepError::Stopped);
        }
        let (stop_reason, usage, cache) = finished.ok_or_else(|| {
            StepError::Provider(ProviderError {
                class: hephaestus_events::ErrorClass::Internal,
                provider: provider.name().to_string(),
                message: "provider stream ended without a terminal Finished or Err".to_string(),
                status: None,
                retry_after_ms: None,
            })
        })?;

        // The append check (`SlotNotDense`) requires `calls[i].slot == i`; a scripted (or, in
        // principle, a buggy) provider may emit `ToolCallParsed` out of slot order, so the
        // dispatch flush below must not simply trust encounter order.
        calls.sort_by_key(|c| c.slot);

        if invalidated {
            // §5.1: every speculatively-started call was side-effect-free, so there is nothing
            // to undo — just join (the scope requires it) and drop the result. No
            // `ToolCallDispatched` was ever buffered as a durable append (only as this
            // function's local `calls`, which is never flushed below), and no deferred
            // (mutating) tool is ever started.
            // Every entry still in `pending` at this point is `Spawned` — `Inline` entries are
            // pushed only in the post-`AssistantMessage` loop below, which runs only when
            // `!invalidated` — so there is nothing here for a `task` call to have started that
            // would need undoing.
            for p in pending {
                if let Pending::Spawned(r) = p {
                    dispatch::discard(r);
                }
            }
            pending = Vec::new();
        }

        // Land the AssistantMessage, built from the `ToolCallParsed` calls and nothing else.
        // §8.3 step 2: this still happens even when the batch was invalidated — the message
        // itself was really produced, with `stop_reason` (`MaxTokens` for a length stop) and
        // its declared calls; only the calls' dispatch and execution are skipped. Task 7's
        // `void_batch` (not this task) is what pairs every declared call with a
        // `Synthetic { TruncatedBatch }` result once this returns.
        if stopped() {
            return Err(StepError::Stopped);
        }
        sink.append(
            clock.now(),
            EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step,
                content: message_content,
                calls: calls.clone(),
                stop_reason,
                source_deltas,
            })),
        )
        .map_err(StepError::Sink)?;

        // hooks-plan.md Task 6: the accumulated `PostToolUse` `additionalContext` for this
        // step's batch — stays empty when the batch was invalidated (no call in it ever ran, so
        // `post_tool_use` never fires for any of them below).
        let mut hook_context: Vec<ContentBlock> = Vec::new();

        if !invalidated {
            // Flush the buffered ToolCallDispatched events, in slot order — every Seq minted
            // here is necessarily greater than the AssistantMessage's, which just landed
            // (events causal rule 4) — and start every call that was not already
            // speculatively running: the deferred, mutating tools, starting now for the first
            // time.
            let mut unresolved: Vec<ToolCallRef> = Vec::new();
            // hooks-plan.md Task 6: every call the gate denied — `PostToolUse` never fires for
            // one of these below (a denied call never ran; there is nothing to observe).
            let mut denied: BTreeSet<ToolCallId> = BTreeSet::new();
            for call in &calls {
                sink.append(
                    clock.now(),
                    EventBody::Journal(JournalEvent::ToolCallDispatched {
                        call: call.id.clone(),
                        step,
                        slot: call.slot,
                        name: call.name.clone(),
                        args: call.args.clone(),
                    }),
                )
                .map_err(StepError::Sink)?;

                if !started_ids.contains(&call.id) {
                    // Every call not already speculatively running passes the FULL gate —
                    // policy, and (on `Ask`) the `Approver` — exactly once, before it may reach
                    // `tool.execute` (Global Constraint 18). A speculatively-started call skips
                    // this entirely: it was already gated (`Allow`, and only ever `Allow` —
                    // speculation never starts on `Ask`/`Deny`) above, so re-gating it here
                    // would be redundant at best and, for a call that could never have been an
                    // `Ask` in the first place, a bug if it silently were.
                    if stopped() {
                        orchestrator::abort_call(sink, clock, step, call)
                            .map_err(StepError::Sink)?;
                        denied.insert(call.id.clone());
                        continue;
                    }
                    match orchestrator::gate(
                        sink,
                        clock,
                        policy,
                        approver,
                        hooks,
                        tool_ctx.cwd,
                        call,
                        step,
                    )
                    .map_err(StepError::Sink)?
                    {
                        GateOutcome::Denied => {
                            // `orchestrator::gate` already appended the paired
                            // `Synthetic` `ToolResult` for this call; nothing more to do.
                            denied.insert(call.id.clone());
                        }
                        GateOutcome::Proceed if stopped() => {
                            orchestrator::abort_call(sink, clock, step, call)
                                .map_err(StepError::Sink)?;
                            denied.insert(call.id.clone());
                        }
                        GateOutcome::Proceed => {
                            // subagents.md §8.1's ruling: a `task` call is NEVER dispatched
                            // through `start_call` — a child turn needs `&mut dyn EventSink`
                            // (`!Send`), which cannot cross into a `scope.spawn` worker thread.
                            // `step.rs` recognises it by name, after the gate returns `Proceed`
                            // (Global Constraint 6 still applies — `task` passes the SAME gate
                            // every other tool does, above), and routes it to run INLINE, on
                            // this thread, instead of the ordinary `find`/`start_call` path.
                            // `config::TASK_TOOL_NAME` is the single source of the string, so
                            // this check and `TaskTool::name()` cannot drift apart.
                            if call.name == TASK_TOOL_NAME {
                                pending.push(Pending::Inline(call.clone()));
                            } else {
                                match find(tools, &call.name) {
                                    Some(tool) => {
                                        pending.push(Pending::Spawned(dispatch::start_call(
                                            scope,
                                            tool,
                                            tool_ctx,
                                            clock,
                                            call.clone(),
                                        )));
                                    }
                                    None => unresolved.push(call.clone()),
                                }
                            }
                        }
                    }
                }
            }

            // Run the batch: join/run every call and record its result through Task 5's
            // eviction sequence, in slot order (Global Constraint 14 — no nondeterministic
            // iteration reaching an event). Sorting `pending` by slot means an `Inline` call at
            // an earlier slot runs — and blocks this thread — before a `Spawned` call at a
            // later slot is joined; that blocks nothing that had not already started, since
            // every `Spawned` call's thread began running in the loop above (subagents.md
            // §8.3's "ordering, stated because it is subtle").
            pending.sort_by_key(Pending::slot);
            for p in pending {
                match p {
                    Pending::Spawned(r) => {
                        dispatch::join_and_record(r, sink, clock, tool_ctx.fs, cfg, step)
                            .map_err(StepError::Sink)?;
                    }
                    Pending::Inline(call) if stopped() => {
                        orchestrator::abort_call(sink, clock, step, &call)
                            .map_err(StepError::Sink)?;
                        denied.insert(call.id.clone());
                    }
                    Pending::Inline(call) => {
                        dispatch::run_delegated(
                            call,
                            sink,
                            clock,
                            delegate,
                            hooks,
                            tool_ctx.fs,
                            cfg,
                            step,
                        )
                        .map_err(StepError::Sink)?;
                    }
                }
            }
            // A call naming a tool absent from the catalog never had anything to run; Global
            // Constraint 6 still requires it to get exactly one paired result.
            for call in unresolved {
                let name = call.name.clone();
                record_result(
                    sink,
                    clock,
                    tool_ctx.fs,
                    cfg,
                    &UnknownTool,
                    &call,
                    step,
                    Err(ToolFailure::failed(format!("unknown tool: {name}"))),
                )
                .map_err(StepError::Sink)?;
            }

            // hooks.md §4.2, §4.2.1, hooks-plan.md Task 6: `PostToolUse`, once per call that
            // actually executed (declared, not denied by the gate), in slot order, after every
            // paired `ToolResult` in this batch has landed above. `calls` is already sorted by
            // slot (the `calls.sort_by_key(|c| c.slot)` above). It appends no `UserMessage` —
            // that happens one file over, at `turn.rs`'s own step boundary. No calls, no
            // re-projection: an empty batch has nothing for `PostToolUse` to observe.
            if !calls.is_empty() {
                let post_batch_ctx = sink.context().map_err(StepError::Sink)?;
                for call in calls.iter().filter(|call| !denied.contains(&call.id)) {
                    let outcome = tool_outcome_for(&post_batch_ctx, step, call.slot);
                    let mut context = hooks
                        .post_tool_use(sink, clock, call, &outcome, step)
                        .map_err(StepError::Sink)?;
                    hook_context.append(&mut context);
                }
            }
        }

        // Instrument the cache: this is the only point with both the observed
        // `CacheObservation` (from `Finished`) and the shaped witness in hand.
        let break_reason = attribute_cache_break(
            witness.as_ref(),
            &current_witness,
            cache,
            after_transport_retry,
        );
        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::Metric {
                sample: MetricSample::CachePrefix {
                    hit: cache.hit,
                    prefix_digest: prefix_digest.clone(),
                    break_reason,
                },
            }),
        )
        .map_err(StepError::Sink)?;

        // `usage: None` emits NOTHING — a zeroed token count is indistinguishable from a free
        // request in later analysis (core spec §9).
        if let Some(u) = usage {
            sink.append(
                clock.now(),
                EventBody::Journal(JournalEvent::Metric {
                    sample: MetricSample::Tokens {
                        model: current_witness.model.clone(),
                        input: u.input,
                        output: u.output,
                        cache_read: u.cache_read,
                        cache_write: u.cache_write,
                    },
                }),
            )
            .map_err(StepError::Sink)?;
        }

        if let Some(first) = first_delta_at {
            sink.append(
                clock.now(),
                EventBody::Journal(JournalEvent::Metric {
                    sample: MetricSample::Latency {
                        phase: LatencyPhase::TimeToFirstToken,
                        ms: first.0.saturating_sub(started_at.0),
                    },
                }),
            )
            .map_err(StepError::Sink)?;
        }

        let finished_at = clock.now();
        sink.append(
            finished_at,
            EventBody::Journal(JournalEvent::Metric {
                sample: MetricSample::Latency {
                    phase: LatencyPhase::Request,
                    ms: finished_at.0.saturating_sub(started_at.0),
                },
            }),
        )
        .map_err(StepError::Sink)?;

        *witness = Some(current_witness);

        Ok(StepOutcome {
            stop_reason,
            calls,
            usage,
            batch_invalidated: invalidated,
            hook_context,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use hephaestus_events::{
        AppendError, ChildOutcome, Delta, Lane, ModelContext, Preamble, SessionId, ShadowCause,
        ShadowOp, SurfaceKey, SurfaceRange, SyntheticReason, SystemPrompt, ToolOutcome,
    };
    use hephaestus_providers::{
        BatchInvalidation, BlockKind, ProviderStream, RequestParams, ShapedRequest,
        ShapingDiagnostics, fnv1a_64,
    };
    use hephaestus_tools::{ResultView, ToolOutput};

    use crate::approver::RecordingApprover;
    use crate::compaction::{CompactionOutcome, SummaryBreaker, summarize};
    use crate::config::EVICTION_THRESHOLD_BYTES;
    use crate::delegate::{DelegateRefusal, DelegateRequest, DelegateResult};
    use crate::hooks::NoToolHooks;
    use crate::policy::AllowlistPolicy;
    use crate::sink::{FixedClock, MemorySink};

    // ---- fixtures ----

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

    fn witness(messages: &[u64]) -> PrefixWitness {
        PrefixWitness {
            provider: "scripted".to_string(),
            model: "test-model".to_string(),
            system_digest: 1,
            tools_digest: 1,
            params_digest: 1,
            message_digests: messages.to_vec(),
        }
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

    fn sink_with_preamble_and_step(step: StepId) -> MemorySink {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        sink.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::StepStarted { step }),
        )
        .unwrap();
        sink
    }

    fn tool_call(id: &str, slot: u16, name: &str) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot,
            name: name.to_string(),
            args: serde_json::json!({}),
        }
    }

    /// A `task` call (subagents.md §7.2's three arguments), for Task 4's own tests.
    fn task_call(id: &str, slot: u16, description: &str, prompt: &str) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot,
            name: TASK_TOOL_NAME.to_string(),
            args: serde_json::json!({ "description": description, "prompt": prompt }),
        }
    }

    /// The `background: true` twin of [`task_call`] (concurrent-turns-plan.md Task 8,
    /// concurrent-turns.md §6.1).
    fn background_task_call(id: &str, slot: u16, description: &str, prompt: &str) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot,
            name: TASK_TOOL_NAME.to_string(),
            args: serde_json::json!({
                "description": description,
                "prompt": prompt,
                "background": true,
            }),
        }
    }

    /// A `Tool` whose `execute` panics — used only to prove a `task` call never reaches
    /// `dispatch::start_call` (Task 4's own test list): if `step.rs`'s routing ever regressed
    /// to looking `"task"` up in the ordinary catalog and dispatching it like any other tool,
    /// this would panic and fail the test loudly rather than silently passing.
    struct PanickingTool;

    impl Tool for PanickingTool {
        fn name(&self) -> &'static str {
            TASK_TOOL_NAME
        }
        fn description(&self) -> &'static str {
            "must never run"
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
            panic!(
                "PanickingTool::execute must never run: a `task` call is routed inline by name, \
                 never through dispatch::start_call (subagents.md §8.1)"
            );
        }
        fn render_call(&self, _args: &serde_json::Value) -> String {
            "stub call".to_string()
        }
        fn render_result(&self, _args: &serde_json::Value, _result: ResultView<'_>) -> String {
            "stub result".to_string()
        }
    }

    /// A scripted `Delegate` (subagents.md §8.2), one-shot on both methods: `begin_script` is
    /// taken (and must be `Some`) the first time `begin` is called, and likewise
    /// `run_outcome`/`run`. Calling either a second time, or calling `run` when `begin_script`
    /// was never set to `Ok`, panics — the same "fail loudly, not silently" discipline
    /// `RecordingTool` uses elsewhere in this module — so a test that expects `run` never to be
    /// reached (e.g. a refusal) gets a hard failure if `step.rs` ever called it anyway.
    #[derive(Default)]
    struct ScriptedDelegate {
        begin_script: Option<Result<SessionId, DelegateRefusal>>,
        run_outcome: Option<DelegateResult>,
        // concurrent-turns-plan.md Task 8: `detach`'s own one-shot script, mirroring
        // `run_outcome`'s shape (`Result<(), DelegateRefusal>` — `Delegate::detach`'s own
        // signature — rather than `run`'s TOTAL `DelegateResult`).
        detach_script: Option<Result<(), DelegateRefusal>>,
        begin_calls: Vec<(String, String, Option<String>, bool)>, // (call id, description, model, background)
        run_calls: Vec<(SessionId, Vec<ContentBlock>)>,
        detach_calls: Vec<(SessionId, Vec<ContentBlock>)>,
    }

    impl ScriptedDelegate {
        fn refusing(refusal: DelegateRefusal) -> Self {
            ScriptedDelegate {
                begin_script: Some(Err(refusal)),
                ..Default::default()
            }
        }

        fn succeeding(child: SessionId, outcome: ChildOutcome, final_message: &str) -> Self {
            ScriptedDelegate {
                begin_script: Some(Ok(child)),
                run_outcome: Some(DelegateResult {
                    outcome,
                    final_message: final_message.to_string(),
                }),
                ..Default::default()
            }
        }

        /// concurrent-turns-plan.md Task 8: `begin` succeeds and `detach` succeeds — the
        /// `background: true` happy path. `run` is never scripted here on purpose: a background
        /// call must never reach it (`run_delegated`'s own branch), and `ScriptedDelegate::run`'s
        /// `.expect(..)` on an empty `run_outcome` is what makes a regression that DID call it
        /// panic loudly rather than silently returning a default.
        fn detaching(child: SessionId) -> Self {
            ScriptedDelegate {
                begin_script: Some(Ok(child)),
                detach_script: Some(Ok(())),
                ..Default::default()
            }
        }

        /// concurrent-turns-plan.md Task 8: `begin` succeeds (a child session WAS created) but
        /// `detach` itself refuses — the "spawned but never started" case `run_delegated`'s own
        /// doc argues belongs in `ToolFailure`, not `InvalidRequest`.
        fn detach_refusing(child: SessionId, refusal: DelegateRefusal) -> Self {
            ScriptedDelegate {
                begin_script: Some(Ok(child)),
                detach_script: Some(Err(refusal)),
                ..Default::default()
            }
        }
    }

    impl crate::delegate::Delegate for ScriptedDelegate {
        fn begin(&mut self, req: &DelegateRequest) -> Result<SessionId, DelegateRefusal> {
            self.begin_calls.push((
                req.call.as_str().to_string(),
                req.description.clone(),
                req.model.clone(),
                req.background,
            ));
            self.begin_script
                .take()
                .expect("begin() called more times than this test scripted")
        }

        fn run(&mut self, child: &SessionId, brief: Vec<ContentBlock>) -> DelegateResult {
            self.run_calls.push((child.clone(), brief));
            self.run_outcome
                .take()
                .expect("run() called more times than this test scripted")
        }

        fn detach(
            &mut self,
            child: &SessionId,
            brief: Vec<ContentBlock>,
        ) -> Result<(), DelegateRefusal> {
            self.detach_calls.push((child.clone(), brief));
            self.detach_script
                .take()
                .expect("detach() called more times than this test scripted")
        }
    }

    /// An ordinary `Tool` that succeeds immediately — the "some other tool in the same batch"
    /// half of Task 4's mixed-batch tests. Named at construction rather than fixed to "bash" so
    /// the test does not have to satisfy `AllowlistPolicy`'s bash-specific tree-sitter parsing
    /// (`crate::policy`'s own `BASH_TOOL_NAME` special case) just to prove ordering — any name
    /// other than `"bash"`/`"task"` gets the SAME unconditional `Allow` `AllowlistPolicy::v1()`
    /// gives `"task"` itself (subagents-plan.md's own precondition table).
    struct ImmediateTool(&'static str);

    impl Tool for ImmediateTool {
        fn name(&self) -> &'static str {
            self.0
        }
        fn description(&self) -> &'static str {
            "stub"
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
            Ok(ToolOutput::plain(format!("{} ran", self.0)))
        }
        fn render_call(&self, _args: &serde_json::Value) -> String {
            "stub call".to_string()
        }
        fn render_result(&self, _args: &serde_json::Value, _result: ResultView<'_>) -> String {
            "stub result".to_string()
        }
    }

    /// A stub `Tool` recording every invocation's start time (via `clock_source`, shared with
    /// the test so its readings are comparable to the log's own `Timestamp`s), the WALL-CLOCK
    /// `Instant` it actually started at (for tests that need a real ordering proof rather than
    /// a logical one — see `InstantRecordingSink`), and, once started, optionally signalling a
    /// channel — the deterministic hook tests 4/5 use instead of a real-time race.
    struct RecordingTool {
        name: &'static str,
        clock_source: Arc<AtomicU64>,
        started_at_ms: Arc<Mutex<Vec<u64>>>,
        started_at_instant: Arc<Mutex<Vec<Instant>>>,
        signal: Option<mpsc::Sender<()>>,
    }

    impl Tool for RecordingTool {
        fn name(&self) -> &'static str {
            self.name
        }
        fn description(&self) -> &'static str {
            "recording stub"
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
            let now = self.clock_source.load(Ordering::SeqCst);
            self.started_at_ms.lock().unwrap().push(now);
            self.started_at_instant.lock().unwrap().push(Instant::now());
            if let Some(tx) = &self.signal {
                let _ = tx.send(());
            }
            Ok(ToolOutput::plain(format!("{} ran", self.name)))
        }
        fn render_call(&self, _args: &serde_json::Value) -> String {
            "stub call".to_string()
        }
        fn render_result(&self, _args: &serde_json::Value, _result: ResultView<'_>) -> String {
            "stub result".to_string()
        }
    }

    /// A thin `EventSink` decorator recording the WALL-CLOCK `Instant` the first
    /// `AssistantMessage` lands, alongside delegating every append/context call to `inner`
    /// unchanged. Used only by `write_does_not_start_before_the_message_lands` to compare a
    /// REAL timestamp against a tool's own real start time — proving the causal fact, not the
    /// tautological `!speculation_safe("write")` the pre-strengthening version of that test
    /// asserted.
    struct InstantRecordingSink<'a> {
        inner: &'a mut MemorySink,
        assistant_message_at: Arc<Mutex<Option<Instant>>>,
    }

    impl EventSink for InstantRecordingSink<'_> {
        fn append(&mut self, at: Timestamp, body: EventBody) -> Result<Seq, SinkError> {
            let is_assistant_message =
                matches!(&body, EventBody::Surface(SurfaceEvent::AssistantMessage(_)));
            let seq = self.inner.append(at, body)?;
            if is_assistant_message {
                let mut slot = self.assistant_message_at.lock().unwrap();
                if slot.is_none() {
                    *slot = Some(Instant::now());
                }
            }
            Ok(seq)
        }

        fn append_batch(
            &mut self,
            drafts: &[(Timestamp, EventBody)],
        ) -> Result<Vec<Seq>, SinkError> {
            self.inner.append_batch(drafts)
        }

        fn context(&self) -> Result<hephaestus_events::ModelContext, SinkError> {
            self.inner.context()
        }

        fn summary_context(
            &self,
            range: hephaestus_events::SurfaceRange,
            prompt: hephaestus_events::SystemPrompt,
        ) -> Result<hephaestus_events::ModelContext, SinkError> {
            self.inner.summary_context(range, prompt)
        }

        fn blobs(&self) -> &dyn hephaestus_events::BlobSource {
            self.inner.blobs()
        }
    }

    fn tool_context<'a>(
        dir: &'a Path,
        fs: &'a hephaestus_tools::LocalFsOperations,
        exec: &'a hephaestus_tools::LocalExecOperations,
    ) -> ToolContext<'a> {
        ToolContext {
            cwd: dir,
            fs,
            exec,
            exec_timeout: Duration::from_secs(5),
            mcp: &hephaestus_tools::NoMcpServers,
            web: &hephaestus_tools::NoWeb,
            user: &hephaestus_tools::NoUser,
        }
    }

    /// A scripted, canned event stream. `wait_before_finished`, if set, blocks (bounded) right
    /// before yielding `Finished` until the paired sender fires — the deterministic mechanism
    /// tests 4/5 use to pin ordering without a real-time race.
    struct ScriptedStream {
        events: std::vec::IntoIter<Result<ProviderEvent, ProviderError>>,
        wait_before_finished: Option<mpsc::Receiver<()>>,
    }

    impl Iterator for ScriptedStream {
        type Item = Result<ProviderEvent, ProviderError>;
        fn next(&mut self) -> Option<Self::Item> {
            let next = self.events.next();
            if let Some(Ok(ProviderEvent::Finished { .. })) = &next
                && let Some(rx) = self.wait_before_finished.take()
            {
                rx.recv_timeout(Duration::from_secs(5))
                    .expect("the speculative tool did not signal before Finished was reached");
            }
            next
        }
    }

    /// A `Provider` test double: `shape()` returns a canned `ShapedRequest` unconditionally
    /// (ignoring `ctx`/`params`, since no test here exercises real shaping); `stream()` replays
    /// a fixed, scripted sequence of events.
    struct ScriptedProvider {
        witness: PrefixWitness,
        diagnostics: ShapingDiagnostics,
        events: Vec<Result<ProviderEvent, ProviderError>>,
        wait_before_finished: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl ScriptedProvider {
        fn new(witness: PrefixWitness, events: Vec<Result<ProviderEvent, ProviderError>>) -> Self {
            ScriptedProvider {
                witness,
                diagnostics: ShapingDiagnostics::default(),
                events,
                wait_before_finished: Mutex::new(None),
            }
        }

        fn with_diagnostics(mut self, diagnostics: ShapingDiagnostics) -> Self {
            self.diagnostics = diagnostics;
            self
        }

        fn with_finished_gate(self, rx: mpsc::Receiver<()>) -> Self {
            *self.wait_before_finished.lock().unwrap() = Some(rx);
            self
        }
    }

    impl Provider for ScriptedProvider {
        fn name(&self) -> &str {
            "scripted"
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
                diagnostics: self.diagnostics,
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            Ok(Box::new(ScriptedStream {
                events: self.events.clone().into_iter(),
                wait_before_finished: self.wait_before_finished.lock().unwrap().take(),
            }))
        }
    }

    fn finished(stop_reason: StopReason, usage: Option<Usage>, hit: bool) -> ProviderEvent {
        ProviderEvent::Finished {
            stop_reason,
            usage,
            cache: CacheObservation {
                hit,
                unreported: false,
            },
        }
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

    fn delta_event(block: u32, text: &str) -> Result<ProviderEvent, ProviderError> {
        Ok(ProviderEvent::Delta {
            block,
            delta: Delta::Text {
                text: text.to_string(),
            },
        })
    }

    fn tool_call_parsed(block: u32, call: ToolCallRef) -> Result<ProviderEvent, ProviderError> {
        Ok(ProviderEvent::ToolCallParsed { block, call })
    }

    // ---- 1: assistant_message_is_built_from_tool_call_parsed_only ----

    #[test]
    fn assistant_message_is_built_from_tool_call_parsed_only() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-1");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools = hephaestus_tools::catalog();

        let call = tool_call("t1", 0, "read");
        let events = vec![
            Ok(ProviderEvent::BlockStarted {
                block: 0,
                kind: BlockKind::ToolUse {
                    call: ToolCallId::new("t1"),
                    name: "read".to_string(),
                },
            }),
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let outcome = run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        assert_eq!(outcome.calls, vec![call]);
        assert!(
            !outcome.batch_invalidated,
            "a normal ToolUse batch was never invalidated"
        );
    }

    // ---- 2: dispatch_events_follow_the_assistant_message ----
    // ---- 3: dispatch_events_are_in_slot_order ----

    /// Shared fixture for tests 2 and 3: a two-call step, parsed out of slot order (slot 1
    /// arrives before slot 0). Returns the `AssistantMessage`'s `Seq` and every
    /// `ToolCallDispatched`'s `(Seq, slot)`, in log order, for each test to assert its own
    /// property against.
    fn dispatch_flush_out_of_parse_order(label: &str) -> (Seq, Vec<(Seq, u16)>) {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join(format!("hephaestus-core-step-test-{label}"));
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools = hephaestus_tools::catalog();

        // Parsed out of slot order: slot 1 ("read") arrives before slot 0 ("read").
        let call0 = tool_call("t0", 0, "read");
        let call1 = tool_call("t1", 1, "read");
        let events = vec![
            tool_call_parsed(0, call1.clone()),
            tool_call_parsed(1, call0.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        let assistant_seq = sink
            .log()
            .events()
            .iter()
            .find(|e| {
                matches!(
                    &e.body,
                    EventBody::Surface(SurfaceEvent::AssistantMessage(_))
                )
            })
            .unwrap()
            .seq;

        let dispatched: Vec<(Seq, u16)> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::ToolCallDispatched { slot, .. }) => {
                    Some((e.seq, *slot))
                }
                _ => None,
            })
            .collect();

        (assistant_seq, dispatched)
    }

    #[test]
    fn dispatch_events_follow_the_assistant_message() {
        let (assistant_seq, dispatched) = dispatch_flush_out_of_parse_order("2");
        assert_eq!(dispatched.len(), 2);
        for (seq, _) in &dispatched {
            assert!(
                *seq > assistant_seq,
                "dispatch must follow the AssistantMessage"
            );
        }
    }

    #[test]
    fn dispatch_events_are_in_slot_order() {
        let (_assistant_seq, dispatched) = dispatch_flush_out_of_parse_order("3");
        assert_eq!(
            dispatched.iter().map(|(_, slot)| *slot).collect::<Vec<_>>(),
            vec![0, 1],
            "flush order must be slot order regardless of parse order"
        );
    }

    // ---- 4: read_starts_before_the_message_lands ----

    #[test]
    fn read_starts_before_the_message_lands() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-4");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);

        let (tx, rx) = mpsc::channel();
        let started: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let recording = RecordingTool {
            name: "read",
            clock_source: Arc::new(AtomicU64::new(0)),
            started_at_ms: started.clone(),
            started_at_instant: Arc::new(Mutex::new(Vec::new())),
            signal: Some(tx),
        };
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(recording)];

        let call = tool_call("t1", 0, "read");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        // The scripted stream blocks right before yielding `Finished` until the tool signals
        // it has started — a deterministic proof, not a real-time race.
        let provider = ScriptedProvider::new(witness(&[]), events).with_finished_gate(rx);

        let outcome = run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        assert_eq!(outcome.calls.len(), 1);
        assert_eq!(
            started.lock().unwrap().len(),
            1,
            "the speculative read must have actually started"
        );
    }

    // ---- 5: write_does_not_start_before_the_message_lands (STRENGTHENED, folded from Task 6) ----

    #[test]
    fn write_does_not_start_before_the_message_lands() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-5");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);

        let started_instants: Arc<Mutex<Vec<Instant>>> = Arc::new(Mutex::new(Vec::new()));
        let recording = RecordingTool {
            name: "write",
            clock_source: Arc::new(AtomicU64::new(1)),
            started_at_ms: Arc::new(Mutex::new(Vec::new())),
            started_at_instant: started_instants.clone(),
            signal: None,
        };
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(recording)];

        let call = tool_call("t1", 0, "write");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        // STRENGTHENED (folded from Task 6 per the Task 6.5 brief): assert the REAL
        // wall-clock ordering, not the tautological `!speculation_safe("write")` the earlier
        // version of this test checked. `InstantRecordingSink` records the real `Instant` the
        // `AssistantMessage` append returns; `RecordingTool` records the real `Instant` its own
        // `execute` actually started. If `write` had ever started before the message landed —
        // e.g. a future edit accidentally added it to `speculation_safe` — its recorded instant
        // would precede the message's, and this assertion would catch it; the pre-strengthening
        // version, which only checked `!speculation_safe("write")` against the constant
        // function itself, could never have caught that.
        let assistant_message_at: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
        let mut instrumented_sink = InstantRecordingSink {
            inner: &mut sink,
            assistant_message_at: assistant_message_at.clone(),
        };

        run_step(
            &mut instrumented_sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        let landed_at = assistant_message_at
            .lock()
            .unwrap()
            .expect("the AssistantMessage must have landed");
        let instants = started_instants.lock().unwrap();
        assert_eq!(instants.len(), 1, "write must have run exactly once");
        assert!(
            instants[0] >= landed_at,
            "write started at {:?}, before the AssistantMessage landed at {landed_at:?}",
            instants[0],
        );
        assert!(!speculation_safe("write", &NoToolHooks));
    }

    // ---- 6: deltas_are_all_appended ----

    #[test]
    fn deltas_are_all_appended() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-6");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools = hephaestus_tools::catalog();

        let mut events: Vec<Result<ProviderEvent, ProviderError>> = Vec::new();
        for i in 0..13u32 {
            events.push(delta_event(0, &format!("chunk{i}")));
        }
        events.push(content_finished_event());
        events.push(Ok(finished(StopReason::EndTurn, None, false)));
        let provider = ScriptedProvider::new(witness(&[]), events);

        run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        let delta_seqs: Vec<Seq> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::StreamDelta { .. }) => Some(e.seq),
                _ => None,
            })
            .collect();
        assert_eq!(delta_seqs.len(), 13);

        let source_deltas = sink
            .log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::AssistantMessage(m)) => {
                    Some(m.source_deltas.clone())
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(source_deltas, delta_seqs);
    }

    // ---- 7: first_request_reports_first_request ----

    #[test]
    fn first_request_reports_first_request() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-7");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools = hephaestus_tools::catalog();

        let events = vec![
            content_finished_event(),
            Ok(finished(StopReason::EndTurn, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        let break_reason = sink
            .log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::Metric {
                    sample: MetricSample::CachePrefix { break_reason, .. },
                }) => Some(*break_reason),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            break_reason,
            Some(hephaestus_events::CacheBreakReason::FirstRequest)
        );
    }

    // ---- 8: unchanged_prefix_reports_no_break ----

    #[test]
    fn unchanged_prefix_reports_no_break() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = Some(witness(&[]));

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-8");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools = hephaestus_tools::catalog();

        // Identical prefix, and the provider reports a hit.
        let events = vec![
            content_finished_event(),
            Ok(finished(StopReason::EndTurn, None, true)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        let break_reason = sink
            .log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::Metric {
                    sample: MetricSample::CachePrefix { break_reason, .. },
                }) => Some(*break_reason),
                _ => None,
            })
            .unwrap();
        assert_eq!(break_reason, None);
    }

    // ---- 9: after_transport_retry_is_attributed ----

    #[test]
    fn after_transport_retry_is_attributed() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = Some(witness(&[]));

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-9");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools = hephaestus_tools::catalog();

        // Identical prefix, no hit, but this attempt follows a transport retry.
        let events = vec![
            content_finished_event(),
            Ok(finished(StopReason::EndTurn, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            true,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        let break_reason = sink
            .log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::Metric {
                    sample: MetricSample::CachePrefix { break_reason, .. },
                }) => Some(*break_reason),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            break_reason,
            Some(hephaestus_events::CacheBreakReason::TransportRetry)
        );
    }

    // ---- 10: no_usage_emits_no_token_metric ----

    #[test]
    fn no_usage_emits_no_token_metric() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-10");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools = hephaestus_tools::catalog();

        let events = vec![
            content_finished_event(),
            Ok(finished(StopReason::EndTurn, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let outcome = run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();
        assert_eq!(outcome.usage, None);

        let token_metrics = sink
            .log()
            .events()
            .iter()
            .filter(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::Metric {
                        sample: MetricSample::Tokens { .. }
                    })
                )
            })
            .count();
        assert_eq!(token_metrics, 0, "usage: None must emit NOTHING, not zeros");
    }

    // ---- compaction-plan.md Task 7's Constraint-19 test: a compaction pass in between two
    // real requests must never touch the witness, so the SECOND real request's cache break is
    // attributed to the log's own rewritten history, not to a spurious prompt/tool change. ----

    /// A `Provider` whose `shape()` genuinely digests `ctx` (system prompt, tool count, every
    /// node's own `Debug` rendering) rather than returning a canned witness — unlike this
    /// module's own `ScriptedProvider`. Two instances of this, run before and after a real
    /// `crate::compaction::summarize` pass, are what makes
    /// `compaction_never_touches_the_witness_so_the_next_real_request_sees_history_rewritten`
    /// below a genuine integration test rather than one that merely feeds
    /// `attribute_cache_break` two hand-picked witnesses.
    struct DigestingProvider {
        finish: Vec<Result<ProviderEvent, ProviderError>>,
    }

    impl Provider for DigestingProvider {
        fn name(&self) -> &str {
            "digesting"
        }

        fn shape(
            &self,
            ctx: &ModelContext,
            _params: &RequestParams,
            _blobs: &dyn hephaestus_events::BlobSource,
        ) -> Result<ShapedRequest, ProviderError> {
            let system_bytes = ctx.system_prompt().map(|p| p.0.clone()).unwrap_or_default();
            let witness = PrefixWitness {
                provider: "digesting".to_string(),
                model: "test-model".to_string(),
                system_digest: fnv1a_64(system_bytes.as_bytes()),
                tools_digest: fnv1a_64(ctx.tools().len().to_string().as_bytes()),
                params_digest: 1,
                message_digests: ctx
                    .nodes()
                    .iter()
                    .map(|node| fnv1a_64(format!("{:?}", node.body()).as_bytes()))
                    .collect(),
            };
            Ok(ShapedRequest {
                body: serde_json::json!({}),
                witness,
                diagnostics: ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            Ok(Box::new(self.finish.clone().into_iter()))
        }
    }

    #[test]
    fn compaction_never_touches_the_witness_so_the_next_real_request_sees_history_rewritten() {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("real session prompt".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        for step in 0..4u32 {
            sink.append(
                Timestamp(u64::from(step) + 1),
                EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                    step: StepId::new(0, step),
                    content: vec![ContentBlock::text(format!(
                        "assistant content for step {step}"
                    ))],
                    calls: vec![],
                    stop_reason: StopReason::EndTurn,
                    source_deltas: vec![],
                })),
            )
            .unwrap();
        }

        let clock = FixedClock::new(0);
        let dir = std::env::temp_dir().join("hephaestus-core-step-test-compaction-witness");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools: Vec<Box<dyn Tool>> = Vec::new();
        let mut w: Option<PrefixWitness> = None;

        // "The last real request" — the FIRST time `w` is ever set.
        let real_provider_1 = DigestingProvider {
            finish: vec![
                content_finished_event(),
                Ok(finished(StopReason::EndTurn, None, false)),
            ],
        };
        run_step(
            &mut sink,
            &clock,
            &real_provider_1,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            StepId::new(0, 4),
            &cfg,
            &mut None,
        )
        .unwrap();
        let witness_before_compaction = w.clone().expect("run_step sets the witness");

        // A compaction pass runs in between. `summarize` has no witness parameter at all — it
        // structurally cannot touch `w` — and this asserts that in fact, not merely by reading
        // its signature.
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let mut breaker = SummaryBreaker::new();
        let summarizer = ScriptedProvider::new(
            witness(&[42]),
            vec![
                content_finished_event(),
                Ok(finished(StopReason::EndTurn, None, false)),
            ],
        );
        let outcome =
            summarize(&mut sink, &clock, &summarizer, &cfg, range, 4, &mut breaker).unwrap();
        assert!(
            matches!(outcome, CompactionOutcome::Compacted { .. }),
            "expected the summary to be accepted: {outcome:?}"
        );
        assert_eq!(
            w,
            Some(witness_before_compaction),
            "a compaction pass must never touch the witness (Global Constraint 19)"
        );

        // "The next real request" — same digesting logic, now over the post-compaction log.
        let real_provider_2 = DigestingProvider {
            finish: vec![
                content_finished_event(),
                Ok(finished(StopReason::EndTurn, None, false)),
            ],
        };
        run_step(
            &mut sink,
            &clock,
            &real_provider_2,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            StepId::new(0, 5),
            &cfg,
            &mut None,
        )
        .unwrap();

        let break_reason = sink
            .log()
            .events()
            .iter()
            .rev()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::Metric {
                    sample: MetricSample::CachePrefix { break_reason, .. },
                }) => Some(*break_reason),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            break_reason,
            Some(hephaestus_events::CacheBreakReason::HistoryRewritten),
            "the next real request must attribute HistoryRewritten, not SystemPromptChanged — \
             the bug this test exists to catch is `summarize` updating the witness with its own \
             (summarizer-prompt, empty-tools) request, which would fire SystemPromptChanged \
             instead, since that check runs before the message-digest check in \
             `attribute_cache_break`"
        );
    }

    // ---- 11: shaping_diagnostics_become_recovery_applied ----

    #[test]
    fn shaping_diagnostics_become_recovery_applied() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-11");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools = hephaestus_tools::catalog();

        let diagnostics = ShapingDiagnostics {
            thinking_dropped_unsigned: 1,
            ..ShapingDiagnostics::default()
        };

        let events = vec![
            content_finished_event(),
            Ok(finished(StopReason::EndTurn, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events).with_diagnostics(diagnostics);

        run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        let recoveries: Vec<&str> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::RecoveryApplied { detail, .. }) => {
                    Some(detail.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(recoveries.len(), 1);
        assert!(recoveries[0].contains("no signature"));
    }

    // ---- acceptance: AssistantMessage.calls[i].slot == i ----

    #[test]
    fn assistant_message_calls_are_slot_dense() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-dense");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools = hephaestus_tools::catalog();

        let call0 = tool_call("t0", 0, "read");
        let call1 = tool_call("t1", 1, "read");
        let events = vec![
            tool_call_parsed(0, call1.clone()),
            tool_call_parsed(1, call0.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        // `EventLog::append`'s own `SlotNotDense` check is the load-bearing proof here: if
        // `run_step` built `calls` in encounter order instead of slot order, the `.unwrap()`
        // above would already have panicked.
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    // ==== Task 6.5: the orchestrator gate and the Approver ====
    //
    // `orchestrator.rs`'s own test module covers `gate()` in isolation (every
    // `PolicyDecision` x `ApprovalDecision` combination, including `TimedOut`/`Cancelled`,
    // which the plan's seven tests below don't otherwise exercise end to end). These seven
    // prove the seam wired INTO `run_step`: the speculative gate at `ToolCallParsed` time and
    // the full gate in the post-`AssistantMessage` batch.

    /// A `Policy` test double returning a fixed decision for every call, regardless of name or
    /// args. `AllowlistPolicy` can only ever `Deny` nothing and `Ask` for `bash` — these tests
    /// need a policy that denies/asks about an arbitrary (non-bash) tool too.
    struct FixedPolicy(PolicyDecision);

    impl Policy for FixedPolicy {
        fn decide(&self, _call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
            self.0.clone()
        }
    }

    fn tool_result_outcome(sink: &MemorySink) -> ToolOutcome {
        sink.log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => Some(r.outcome.clone()),
                _ => None,
            })
            .expect("exactly one ToolResult must have been appended")
    }

    fn approval_requested_present(sink: &MemorySink) -> bool {
        sink.log().events().iter().any(|e| {
            matches!(
                &e.body,
                EventBody::Journal(JournalEvent::ApprovalRequested { .. })
            )
        })
    }

    // ---- 1: denied_bash_never_runs_and_pairs_synthetic ----

    #[test]
    fn denied_bash_never_runs_and_pairs_synthetic() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-deny-bash");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);

        let policy = FixedPolicy(PolicyDecision::Deny {
            reason: "bash is denied for this test".to_string(),
        });
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);

        let started: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let recording = RecordingTool {
            name: "bash",
            clock_source: Arc::new(AtomicU64::new(0)),
            started_at_ms: started.clone(),
            started_at_instant: Arc::new(Mutex::new(Vec::new())),
            signal: None,
        };
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(recording)];

        let call = tool_call("t1", 0, "bash");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        assert_eq!(started.lock().unwrap().len(), 0, "bash must never execute");
        assert!(
            approver.prompts.is_empty(),
            "a Deny never asks the approver"
        );
        assert!(
            !approval_requested_present(&sink),
            "a policy Deny never appends ApprovalRequested"
        );
        assert_eq!(
            tool_result_outcome(&sink),
            ToolOutcome::Synthetic {
                reason: SyntheticReason::Denied,
                message: "bash is denied for this test".to_string(),
            }
        );
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    // ---- 2: ask_approved_runs ----

    #[test]
    fn ask_approved_runs() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-ask-approved");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);

        let policy = FixedPolicy(PolicyDecision::Ask {
            summary: "needs a human look".to_string(),
        });
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);

        let started: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let recording = RecordingTool {
            name: "read",
            clock_source: Arc::new(AtomicU64::new(0)),
            started_at_ms: started.clone(),
            started_at_instant: Arc::new(Mutex::new(Vec::new())),
            signal: None,
        };
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(recording)];

        let call = tool_call("t1", 0, "read");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        assert_eq!(
            started.lock().unwrap().len(),
            1,
            "the approved read must run"
        );
        assert_eq!(approver.prompts.len(), 1);
        assert_eq!(approver.prompts[0].call, call);

        let order: Vec<&str> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::ApprovalRequested { .. }) => Some("requested"),
                EventBody::Journal(JournalEvent::ApprovalDecided { .. }) => Some("decided"),
                EventBody::Surface(SurfaceEvent::ToolResult(_)) => Some("result"),
                _ => None,
            })
            .collect();
        assert_eq!(
            order,
            vec!["requested", "decided", "result"],
            "ApprovalRequested then ApprovalDecided then the tool runs"
        );
        assert!(
            matches!(tool_result_outcome(&sink), ToolOutcome::Ok { .. }),
            "the tool ran, so its result is Ok, not Synthetic"
        );
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    // ---- 3: ask_denied_pairs_synthetic ----

    #[test]
    fn ask_denied_pairs_synthetic() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-ask-denied");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);

        let policy = FixedPolicy(PolicyDecision::Ask {
            summary: "needs a human look".to_string(),
        });
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::Deny);

        let started: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let recording = RecordingTool {
            name: "read",
            clock_source: Arc::new(AtomicU64::new(0)),
            started_at_ms: started.clone(),
            started_at_instant: Arc::new(Mutex::new(Vec::new())),
            signal: None,
        };
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(recording)];

        let call = tool_call("t1", 0, "read");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        assert_eq!(
            started.lock().unwrap().len(),
            0,
            "a denied read must never run"
        );
        assert!(
            approval_requested_present(&sink),
            "ApprovalRequested must be present — the human WAS asked"
        );
        assert_eq!(approver.prompts.len(), 1);
        assert!(matches!(
            tool_result_outcome(&sink),
            ToolOutcome::Synthetic {
                reason: SyntheticReason::Denied,
                ..
            }
        ));
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    // ---- 4: speculative_read_is_gated ----

    #[test]
    fn speculative_read_is_gated() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-spec-gated");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);

        // A Deny-EVERYTHING policy, including reads — which `AllowlistPolicy` could never
        // produce (it only ever inspects `bash`). Proves the speculation gate itself: `read`
        // is speculation-safe, but must NOT start on `ToolCallParsed` once the gate would deny
        // it (core spec §5.1).
        let policy = FixedPolicy(PolicyDecision::Deny {
            reason: "reads are denied for this test".to_string(),
        });
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);

        let started: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let recording = RecordingTool {
            name: "read",
            clock_source: Arc::new(AtomicU64::new(0)),
            started_at_ms: started.clone(),
            started_at_instant: Arc::new(Mutex::new(Vec::new())),
            signal: None,
        };
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(recording)];

        let call = tool_call("t1", 0, "read");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        assert_eq!(
            started.lock().unwrap().len(),
            0,
            "the speculation-safe read must NOT run once the gate denies it"
        );
        assert!(approver.prompts.is_empty(), "a Deny never asks");
        assert_eq!(
            tool_result_outcome(&sink),
            ToolOutcome::Synthetic {
                reason: SyntheticReason::Denied,
                message: "reads are denied for this test".to_string(),
            }
        );
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    // ---- 5: allow_all_policy_runs_the_batch ----

    #[test]
    fn allow_all_policy_runs_the_batch() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-allow-all");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);

        // The REAL v1 policy — regression against over-gating: core spec §6 says only `bash`
        // ever consults the allowlist, so read/write/edit/grep/glob must all still run.
        let policy = AllowlistPolicy::v1();
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);

        let names: [&str; 5] = ["read", "write", "edit", "grep", "glob"];
        let mut tools: Vec<Box<dyn Tool>> = Vec::new();
        let mut calls: Vec<ToolCallRef> = Vec::new();
        let mut starts: Vec<Arc<Mutex<Vec<u64>>>> = Vec::new();
        for (slot, raw_name) in names.iter().enumerate() {
            let name: &'static str = raw_name;
            let started = Arc::new(Mutex::new(Vec::new()));
            tools.push(Box::new(RecordingTool {
                name,
                clock_source: Arc::new(AtomicU64::new(0)),
                started_at_ms: started.clone(),
                started_at_instant: Arc::new(Mutex::new(Vec::new())),
                signal: None,
            }));
            calls.push(tool_call(&format!("t{slot}"), slot as u16, name));
            starts.push(started);
        }

        let mut events: Vec<Result<ProviderEvent, ProviderError>> = calls
            .iter()
            .enumerate()
            .map(|(i, call)| tool_call_parsed(i as u32, call.clone()))
            .collect();
        events.push(Ok(finished(StopReason::ToolUse, None, false)));
        let provider = ScriptedProvider::new(witness(&[]), events);

        let outcome = run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        assert_eq!(outcome.calls.len(), 5);
        for (name, started) in names.iter().zip(starts.iter()) {
            assert_eq!(
                started.lock().unwrap().len(),
                1,
                "{name} must run exactly once under the v1 policy"
            );
        }

        let any_denied = sink.log().events().iter().any(|e| {
            matches!(
                &e.body,
                EventBody::Surface(SurfaceEvent::ToolResult(r))
                    if matches!(
                        r.outcome,
                        ToolOutcome::Synthetic { reason: SyntheticReason::Denied, .. }
                    )
            )
        });
        assert!(
            !any_denied,
            "none of these five tools should ever be gated away"
        );
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    // ---- 6: tool_batch_invalidated_lands_message_and_skips_batch ----

    #[test]
    fn tool_batch_invalidated_lands_message_and_skips_batch() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-invalidated");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);

        /// Counts every `decide` call so the test can prove the deferred, gate-carrying batch
        /// path never runs at all once invalidated: only the speculative check at
        /// `ToolCallParsed` time (for the one speculation-safe `read`) may call `decide` here.
        struct CountingAllowPolicy(Arc<Mutex<u32>>);
        impl Policy for CountingAllowPolicy {
            fn decide(&self, _call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
                *self.0.lock().unwrap() += 1;
                PolicyDecision::Allow
            }
        }

        let decide_calls: Arc<Mutex<u32>> = Arc::new(Mutex::new(0));
        let policy = CountingAllowPolicy(decide_calls.clone());
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);

        let read_started: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
        let read_tool = RecordingTool {
            name: "read",
            clock_source: Arc::new(AtomicU64::new(0)),
            started_at_ms: read_started.clone(),
            started_at_instant: Arc::new(Mutex::new(Vec::new())),
            signal: None,
        };
        let write_tool = RecordingTool {
            name: "write",
            clock_source: Arc::new(AtomicU64::new(0)),
            started_at_ms: Arc::new(Mutex::new(Vec::new())),
            started_at_instant: Arc::new(Mutex::new(Vec::new())),
            signal: None,
        };
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(read_tool), Box::new(write_tool)];

        let call_read = tool_call("t0", 0, "read");
        let call_write = tool_call("t1", 1, "write");
        let events = vec![
            tool_call_parsed(0, call_read.clone()),
            tool_call_parsed(1, call_write.clone()),
            Ok(ProviderEvent::ToolBatchInvalidated {
                reason: BatchInvalidation::LengthStop,
            }),
            Ok(finished(StopReason::MaxTokens, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let outcome = run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        assert_eq!(outcome.stop_reason, StopReason::MaxTokens);
        assert_eq!(
            outcome.calls,
            vec![call_read.clone(), call_write.clone()],
            "the declared calls still come back — this is the seam void_batch (Task 7) reads"
        );
        assert!(
            outcome.batch_invalidated,
            "the turn loop (Task 9) reads this flag to know it must call void_batch here"
        );

        let message = sink
            .log()
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::AssistantMessage(m)) => Some(m.clone()),
                _ => None,
            })
            .expect("the AssistantMessage must still land (core spec §8.3 step 2)");
        assert_eq!(message.stop_reason, StopReason::MaxTokens);
        assert_eq!(message.calls, vec![call_read, call_write]);

        let dispatched = sink.log().events().iter().any(|e| {
            matches!(
                &e.body,
                EventBody::Journal(JournalEvent::ToolCallDispatched { .. })
            )
        });
        assert!(
            !dispatched,
            "the batch must not run at all once invalidated"
        );
        assert!(
            sink.log()
                .events()
                .iter()
                .all(|e| !matches!(&e.body, EventBody::Surface(SurfaceEvent::ToolResult(_)))),
            "no ToolResult — Task 7's void_batch is what pairs these, not this task"
        );
        assert!(
            !approval_requested_present(&sink),
            "the gate is never consulted for a voided batch"
        );
        assert_eq!(
            *decide_calls.lock().unwrap(),
            1,
            "decide runs once, for the speculative read check, before the invalidation is even \
             known — never again for the (never-run) deferred batch"
        );
        assert!(approver.prompts.is_empty());

        // `validate()` is NOT clean here, by design: the two declared calls have no
        // `ToolResult` yet — pairing a voided batch's calls with `Synthetic { TruncatedBatch }`
        // is Task 7's `void_batch`, not this task's (module doc, and the plan's Task 6.5
        // acceptance criteria). Asserting the log's exact, expected shape — precisely these two
        // `UnansweredCall`s and nothing else — is the honest version of "clean" for this path:
        // no unexpected violation (an orphan result, a slot mismatch, a stray dispatch) snuck
        // in alongside the one gap this task deliberately leaves for Task 7 to close.
        assert_eq!(
            hephaestus_events::validate(sink.log()),
            Err(vec![
                hephaestus_events::LogViolation::UnansweredCall {
                    step,
                    call: ToolCallId::new("t0"),
                },
                hephaestus_events::LogViolation::UnansweredCall {
                    step,
                    call: ToolCallId::new("t1"),
                },
            ])
        );
    }

    // ---- Task 4: the `Delegate` seam and the `task` inline-dispatch branch ----

    /// Shared rig for every Task 4 test below: a fresh `MemorySink` with a `Preamble` and
    /// `StepStarted` already appended, a `FixedClock`, an `AllowlistPolicy` (which allows every
    /// non-`bash` name unconditionally — subagents-plan.md's own precondition table), and a
    /// `RecordingApprover` that never actually gets consulted for `task` (or `ImmediateTool`)
    /// calls, since `AllowlistPolicy` never returns `Ask` for them.
    struct TaskRig {
        sink: MemorySink,
        clock: FixedClock,
        dir: std::path::PathBuf,
        cfg: SessionConfig,
        policy: AllowlistPolicy,
        approver: RecordingApprover,
    }

    fn task_rig(label: &str, step: StepId) -> TaskRig {
        let dir = std::env::temp_dir().join(format!("hephaestus-core-step-test-task-{label}"));
        std::fs::create_dir_all(&dir).unwrap();
        TaskRig {
            sink: sink_with_preamble_and_step(step),
            clock: FixedClock::new(0),
            cfg: session_config(&dir),
            dir,
            policy: AllowlistPolicy::v1(),
            approver: RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce),
        }
    }

    /// This kind's position in `sink`'s log, or `panic!`s naming what was actually found —
    /// `crates/core/src/eviction.rs`'s own `other => panic!(...)` idiom for a single expected
    /// event, generalized to "find the first match" so callers can compare positions.
    fn position_of(sink: &MemorySink, matcher: impl Fn(&EventBody) -> bool) -> usize {
        sink.log()
            .events()
            .iter()
            .position(|e| matcher(&e.body))
            .unwrap_or_else(|| panic!("expected a matching event in the log, found none"))
    }

    fn count_of(sink: &MemorySink, matcher: impl Fn(&EventBody) -> bool) -> usize {
        sink.log()
            .events()
            .iter()
            .filter(|e| matcher(&e.body))
            .count()
    }

    // ---- a `task` call is never dispatched through `dispatch::start_call` ----

    #[test]
    fn task_call_never_reaches_start_call() {
        let step = StepId::new(0, 0);
        let mut rig = task_rig("never-start-call", step);
        let ctx_fs = hephaestus_tools::LocalFsOperations;
        let ctx_exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&rig.dir, &ctx_fs, &ctx_exec);
        let mut w = None;

        // A catalog that DOES advertise a "task"-named tool whose `execute` panics — proving
        // the routing check (`call.name == TASK_TOOL_NAME`) happens before any
        // `find(tools, ..)` lookup, regardless of what the catalog itself contains.
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(PanickingTool)];

        let call = task_call("t1", 0, "audit the ladder", "do the thing");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut delegate = ScriptedDelegate::succeeding(
            SessionId::new("s-child"),
            ChildOutcome::Completed,
            "the child's answer",
        );
        let mut delegate_opt: Option<&mut dyn crate::delegate::Delegate> = Some(&mut delegate);

        let outcome = run_step(
            &mut rig.sink,
            &rig.clock,
            &provider,
            &tools,
            &ctx,
            &rig.policy,
            &mut rig.approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &rig.cfg,
            &mut delegate_opt,
        )
        .unwrap();

        // No panic above is the test: `PanickingTool::execute` was never reached.
        assert_eq!(outcome.calls, vec![call]);
    }

    // ---- the parent's log, in order, for a successful child ----

    #[test]
    fn successful_child_log_is_dispatched_then_spawned_then_settled_then_result_at_the_calls_slot()
    {
        let step = StepId::new(0, 0);
        let mut rig = task_rig("log-order", step);
        let ctx_fs = hephaestus_tools::LocalFsOperations;
        let ctx_exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&rig.dir, &ctx_fs, &ctx_exec);
        let mut w = None;
        let tools: Vec<Box<dyn Tool>> = vec![];

        let call = task_call("t1", 0, "audit", "do it");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut delegate = ScriptedDelegate::succeeding(
            SessionId::new("s-child"),
            ChildOutcome::Completed,
            "the child's answer",
        );
        let mut delegate_opt: Option<&mut dyn crate::delegate::Delegate> = Some(&mut delegate);

        run_step(
            &mut rig.sink,
            &rig.clock,
            &provider,
            &tools,
            &ctx,
            &rig.policy,
            &mut rig.approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &rig.cfg,
            &mut delegate_opt,
        )
        .unwrap();

        let pos_dispatched = position_of(&rig.sink, |b| {
            matches!(
                b,
                EventBody::Journal(JournalEvent::ToolCallDispatched { .. })
            )
        });
        let pos_spawned = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Journal(JournalEvent::ChildSpawned { .. }))
        });
        let pos_settled = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Journal(JournalEvent::ChildSettled { .. }))
        });
        let pos_result = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Surface(SurfaceEvent::ToolResult(_)))
        });

        assert!(
            pos_dispatched < pos_spawned,
            "ToolCallDispatched must precede ChildSpawned"
        );
        assert!(
            pos_spawned < pos_settled,
            "ChildSpawned must precede ChildSettled"
        );
        assert!(
            pos_settled < pos_result,
            "ChildSettled must precede ToolResult"
        );

        match &rig.sink.log().events()[pos_result].body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => {
                assert_eq!(
                    r.slot, call.slot,
                    "the ToolResult's slot must equal the call's"
                );
                match &r.outcome {
                    ToolOutcome::Ok { content } => {
                        assert!(
                            content
                                .iter()
                                .any(|c| matches!(c, ContentBlock::Text { text } if text.contains("the child's answer"))),
                            "the body must carry the child's final message verbatim"
                        );
                    }
                    other => panic!("expected Ok, got {other:?}"),
                }
            }
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }

    // ---- concurrent-turns-plan.md Task 8: `background: true` ----

    #[test]
    fn background_true_calls_detach_not_run_and_log_is_dispatched_then_spawned_then_detached_then_result()
     {
        let step = StepId::new(0, 0);
        let mut rig = task_rig("background-log-order", step);
        let ctx_fs = hephaestus_tools::LocalFsOperations;
        let ctx_exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&rig.dir, &ctx_fs, &ctx_exec);
        let mut w = None;
        let tools: Vec<Box<dyn Tool>> = vec![];

        let call = background_task_call("t1", 0, "audit in the background", "do it later");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        // `detaching`, not `succeeding`: `run_outcome`/`run_calls` stay empty, so a regression
        // that fell through to the blocking path would panic on `ScriptedDelegate::run`'s own
        // `.expect(..)` rather than silently passing.
        let mut delegate = ScriptedDelegate::detaching(SessionId::new("s-child"));
        let mut delegate_opt: Option<&mut dyn crate::delegate::Delegate> = Some(&mut delegate);

        run_step(
            &mut rig.sink,
            &rig.clock,
            &provider,
            &tools,
            &ctx,
            &rig.policy,
            &mut rig.approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &rig.cfg,
            &mut delegate_opt,
        )
        .unwrap();

        assert_eq!(
            delegate.begin_calls.len(),
            1,
            "begin() must still run exactly once for a background call"
        );
        assert!(
            delegate.begin_calls[0].3,
            "DelegateRequest::background must reach begin() as true"
        );
        assert_eq!(
            delegate.detach_calls.len(),
            1,
            "detach() must run exactly once for a background call"
        );
        assert_eq!(delegate.detach_calls[0].0, SessionId::new("s-child"));
        assert!(
            delegate.run_calls.is_empty(),
            "run() must NEVER be called for background: true — that is the whole point of \
             backgrounding"
        );

        let pos_dispatched = position_of(&rig.sink, |b| {
            matches!(
                b,
                EventBody::Journal(JournalEvent::ToolCallDispatched { .. })
            )
        });
        let pos_spawned = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Journal(JournalEvent::ChildSpawned { .. }))
        });
        let pos_detached = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Journal(JournalEvent::ChildDetached { .. }))
        });
        let pos_result = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Surface(SurfaceEvent::ToolResult(_)))
        });
        assert!(
            pos_dispatched < pos_spawned,
            "ToolCallDispatched must precede ChildSpawned"
        );
        assert!(
            pos_spawned < pos_detached,
            "ChildSpawned must precede ChildDetached"
        );
        assert!(
            pos_detached < pos_result,
            "ChildDetached must precede the parent's own ToolResult"
        );
        assert_eq!(
            count_of(&rig.sink, |b| matches!(
                b,
                EventBody::Journal(JournalEvent::ChildSettled { .. })
            )),
            0,
            "a detached child settles later, through server's own dispatch-thread return path \
             (concurrent-turns.md §6.3) — never from run_delegated itself"
        );

        match &rig.sink.log().events()[pos_result].body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => {
                assert_eq!(r.slot, call.slot);
                match &r.outcome {
                    ToolOutcome::Ok { content } => {
                        let text = content
                            .iter()
                            .find_map(|c| match c {
                                ContentBlock::Text { text } => Some(text.as_str()),
                                _ => None,
                            })
                            .expect("the receipt must be a text block");
                        assert!(
                            text.contains("s-child"),
                            "the receipt must name the child session, got {text:?}"
                        );
                        assert!(
                            text.contains("background"),
                            "the receipt must say it started in the background, got {text:?}"
                        );
                        assert!(
                            !text.contains("the child's answer"),
                            "a detach receipt is not the child's own answer — that arrives \
                             later, as a follow-up (concurrent-turns.md §6.2)"
                        );
                    }
                    other => panic!(
                        "expected Ok (concurrent-turns.md §6.2: Ok, not Synthetic), got {other:?}"
                    ),
                }
            }
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }

    #[test]
    fn detach_refusal_after_successful_begin_leaves_child_spawned_with_no_child_detached_and_fails_the_call()
     {
        let step = StepId::new(0, 0);
        let mut rig = task_rig("detach-refusal", step);
        let ctx_fs = hephaestus_tools::LocalFsOperations;
        let ctx_exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&rig.dir, &ctx_fs, &ctx_exec);
        let mut w = None;
        let tools: Vec<Box<dyn Tool>> = vec![];

        let call = background_task_call("t1", 0, "audit", "do it");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut delegate = ScriptedDelegate::detach_refusing(
            SessionId::new("s-child"),
            DelegateRefusal::Storage {
                detail: "the append server's reply channel closed before answering \
                         StoreOp::StartChildTurn"
                    .to_string(),
            },
        );
        let mut delegate_opt: Option<&mut dyn crate::delegate::Delegate> = Some(&mut delegate);

        run_step(
            &mut rig.sink,
            &rig.clock,
            &provider,
            &tools,
            &ctx,
            &rig.policy,
            &mut rig.approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &rig.cfg,
            &mut delegate_opt,
        )
        .unwrap();

        assert_eq!(
            count_of(&rig.sink, |b| matches!(
                b,
                EventBody::Journal(JournalEvent::ChildSpawned { .. })
            )),
            1,
            "ChildSpawned is appended before detach() is even called — a failed detach() must \
             not un-append it"
        );
        assert_eq!(
            count_of(&rig.sink, |b| matches!(
                b,
                EventBody::Journal(JournalEvent::ChildDetached { .. })
            )),
            0,
            "a refused detach() must append no ChildDetached — this is what leaves the SAME \
             shape a crashed blocking child leaves for crate::recovery::unpaired_children to \
             repair identically"
        );

        let pos_result = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Surface(SurfaceEvent::ToolResult(_)))
        });
        match &rig.sink.log().events()[pos_result].body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => match &r.outcome {
                ToolOutcome::Failed { class, .. } => {
                    assert_eq!(
                        *class,
                        hephaestus_events::ErrorClass::ToolFailure,
                        "something WAS spawned, so this is a failed call, not InvalidRequest"
                    );
                }
                other => panic!("expected Failed, got {other:?}"),
            },
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }

    // ---- a `DelegateRefusal` produces no `ChildSpawned` and exactly one `Failed` result ----

    #[test]
    fn delegate_refusal_produces_no_child_spawned_and_exactly_one_failed_tool_result() {
        let step = StepId::new(0, 0);
        let mut rig = task_rig("refusal", step);
        let ctx_fs = hephaestus_tools::LocalFsOperations;
        let ctx_exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&rig.dir, &ctx_fs, &ctx_exec);
        let mut w = None;
        let tools: Vec<Box<dyn Tool>> = vec![];

        let call = task_call("t1", 0, "audit", "do it");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut delegate =
            ScriptedDelegate::refusing(DelegateRefusal::BudgetExceeded { spawned: 5, max: 5 });
        let mut delegate_opt: Option<&mut dyn crate::delegate::Delegate> = Some(&mut delegate);

        run_step(
            &mut rig.sink,
            &rig.clock,
            &provider,
            &tools,
            &ctx,
            &rig.policy,
            &mut rig.approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &rig.cfg,
            &mut delegate_opt,
        )
        .unwrap();

        assert_eq!(
            count_of(&rig.sink, |b| matches!(
                b,
                EventBody::Journal(JournalEvent::ChildSpawned { .. })
            )),
            0,
            "a refusal must append no ChildSpawned (subagents.md §7.4) — nothing was spawned"
        );
        assert_eq!(
            count_of(&rig.sink, |b| matches!(
                b,
                EventBody::Surface(SurfaceEvent::ToolResult(_))
            )),
            1,
            "Global Constraint 7: the call still gets exactly one paired ToolResult"
        );

        let pos_result = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Surface(SurfaceEvent::ToolResult(_)))
        });
        match &rig.sink.log().events()[pos_result].body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => {
                assert_eq!(r.slot, call.slot);
                match &r.outcome {
                    ToolOutcome::Failed { class, message } => {
                        assert_eq!(*class, hephaestus_events::ErrorClass::InvalidRequest);
                        assert!(
                            message.contains('5'),
                            "must name the budget it hit: {message}"
                        );
                    }
                    other => panic!("expected Failed, got {other:?}"),
                }
            }
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }

    // ---- ChildOutcome::Failed / ::Aborted -> a Failed result, never Ok ----
    //
    // events-crate.md §9.4's argument, verbatim: "the model would read a failed build as a
    // success and confidently continue on top of it." A child that aborted halfway and
    // returned three paragraphs of plausible prose is exactly that failure wearing a longer
    // coat (subagents.md §7.4).

    #[test]
    fn child_outcome_failed_is_a_failure_wearing_a_longer_coat_not_a_success() {
        let step = StepId::new(0, 0);
        let mut rig = task_rig("outcome-failed", step);
        let ctx_fs = hephaestus_tools::LocalFsOperations;
        let ctx_exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&rig.dir, &ctx_fs, &ctx_exec);
        let mut w = None;
        let tools: Vec<Box<dyn Tool>> = vec![];

        let call = task_call("t1", 0, "audit", "do it");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut delegate = ScriptedDelegate::succeeding(
            SessionId::new("s-child"),
            ChildOutcome::Failed,
            "three paragraphs of plausible prose",
        );
        let mut delegate_opt: Option<&mut dyn crate::delegate::Delegate> = Some(&mut delegate);

        run_step(
            &mut rig.sink,
            &rig.clock,
            &provider,
            &tools,
            &ctx,
            &rig.policy,
            &mut rig.approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &rig.cfg,
            &mut delegate_opt,
        )
        .unwrap();

        let pos_result = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Surface(SurfaceEvent::ToolResult(_)))
        });
        match &rig.sink.log().events()[pos_result].body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => match &r.outcome {
                ToolOutcome::Failed { class, message } => {
                    assert_eq!(*class, hephaestus_events::ErrorClass::ToolFailure);
                    assert!(
                        message.contains("failed"),
                        "header must say — failed: {message}"
                    );
                    assert!(message.contains("three paragraphs of plausible prose"));
                }
                other => panic!("a Failed ChildOutcome must never read as Ok, got {other:?}"),
            },
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }

    #[test]
    fn child_outcome_aborted_is_a_failure_wearing_a_longer_coat_not_a_success() {
        let step = StepId::new(0, 0);
        let mut rig = task_rig("outcome-aborted", step);
        let ctx_fs = hephaestus_tools::LocalFsOperations;
        let ctx_exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&rig.dir, &ctx_fs, &ctx_exec);
        let mut w = None;
        let tools: Vec<Box<dyn Tool>> = vec![];

        let call = task_call("t1", 0, "audit", "do it");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut delegate = ScriptedDelegate::succeeding(
            SessionId::new("s-child"),
            ChildOutcome::Aborted,
            "cut off mid-sentence",
        );
        let mut delegate_opt: Option<&mut dyn crate::delegate::Delegate> = Some(&mut delegate);

        run_step(
            &mut rig.sink,
            &rig.clock,
            &provider,
            &tools,
            &ctx,
            &rig.policy,
            &mut rig.approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &rig.cfg,
            &mut delegate_opt,
        )
        .unwrap();

        let pos_result = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Surface(SurfaceEvent::ToolResult(_)))
        });
        match &rig.sink.log().events()[pos_result].body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => match &r.outcome {
                ToolOutcome::Failed { class, message } => {
                    assert_eq!(*class, hephaestus_events::ErrorClass::ToolFailure);
                    assert!(
                        message.contains("aborted"),
                        "header must say — aborted: {message}"
                    );
                }
                other => panic!("an Aborted ChildOutcome must never read as Ok, got {other:?}"),
            },
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }

    // ---- mixed batches: [task@0, other@1] and [other@0, task@1] ----

    #[test]
    fn batch_task_at_slot_0_then_other_at_slot_1_records_both_in_slot_order() {
        let step = StepId::new(0, 0);
        let mut rig = task_rig("mixed-task-first", step);
        let ctx_fs = hephaestus_tools::LocalFsOperations;
        let ctx_exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&rig.dir, &ctx_fs, &ctx_exec);
        let mut w = None;
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(ImmediateTool("sidecar"))];

        let task = task_call("t0", 0, "audit", "do it");
        let other = tool_call("t1", 1, "sidecar");
        let events = vec![
            tool_call_parsed(0, task.clone()),
            tool_call_parsed(1, other.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut delegate = ScriptedDelegate::succeeding(
            SessionId::new("s-child"),
            ChildOutcome::Completed,
            "child answer",
        );
        let mut delegate_opt: Option<&mut dyn crate::delegate::Delegate> = Some(&mut delegate);

        run_step(
            &mut rig.sink,
            &rig.clock,
            &provider,
            &tools,
            &ctx,
            &rig.policy,
            &mut rig.approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &rig.cfg,
            &mut delegate_opt,
        )
        .unwrap();

        // Two ToolResults, one per call.
        assert_eq!(
            count_of(&rig.sink, |b| matches!(
                b,
                EventBody::Surface(SurfaceEvent::ToolResult(_))
            )),
            2
        );

        // `pending` is processed in slot order (Global Constraint 14): the inline `task` call
        // (slot 0) runs — and its ChildSpawned/ChildSettled/ToolResult all land — strictly
        // BEFORE the `sidecar` call's (slot 1) thread is joined and recorded. The `sidecar`
        // thread was already STARTED earlier in the same per-call loop that pushed the `task`
        // entry (subagents.md §8.3's "ordering, stated because it is subtle") — this only
        // proves the JOIN (i.e. `sidecar`'s own ToolResult landing in the log) happens after,
        // which is exactly "the bash thread joined after the inline call ran."
        let pos_settled = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Journal(JournalEvent::ChildSettled { .. }))
        });
        let results: Vec<(u16, usize)> = rig
            .sink
            .log()
            .events()
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => Some((r.slot, i)),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(
            results[0].0, 0,
            "the task call's (slot 0) result is recorded first"
        );
        assert_eq!(
            results[1].0, 1,
            "the sidecar call's (slot 1) result is recorded second"
        );
        assert!(
            pos_settled < results[1].1,
            "ChildSettled (part of the inline task's own processing) must precede the \
             sidecar's ToolResult — the sidecar's thread is joined AFTER the inline call ran"
        );
    }

    #[test]
    fn batch_other_at_slot_0_then_task_at_slot_1_records_both_in_slot_order() {
        let step = StepId::new(0, 0);
        let mut rig = task_rig("mixed-other-first", step);
        let ctx_fs = hephaestus_tools::LocalFsOperations;
        let ctx_exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&rig.dir, &ctx_fs, &ctx_exec);
        let mut w = None;
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(ImmediateTool("sidecar"))];

        let other = tool_call("t0", 0, "sidecar");
        let task = task_call("t1", 1, "audit", "do it");
        let events = vec![
            tool_call_parsed(0, other.clone()),
            tool_call_parsed(1, task.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut delegate = ScriptedDelegate::succeeding(
            SessionId::new("s-child"),
            ChildOutcome::Completed,
            "child answer",
        );
        let mut delegate_opt: Option<&mut dyn crate::delegate::Delegate> = Some(&mut delegate);

        run_step(
            &mut rig.sink,
            &rig.clock,
            &provider,
            &tools,
            &ctx,
            &rig.policy,
            &mut rig.approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &rig.cfg,
            &mut delegate_opt,
        )
        .unwrap();

        let results: Vec<(u16, usize)> = rig
            .sink
            .log()
            .events()
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => Some((r.slot, i)),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(
            results[0].0, 0,
            "the sidecar call's (slot 0) result is recorded first"
        );
        assert_eq!(
            results[1].0, 1,
            "the task call's (slot 1) result is recorded second"
        );

        // The sidecar's thread was started while the batch was still being gated (before the
        // inline task entry was even reached), and its ToolResult — the JOIN — is recorded
        // BEFORE `run_delegated` starts for slot 1's task call: `pending` is processed strictly
        // in slot order, so the spawned call at slot 0 is joined first.
        let pos_spawned = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Journal(JournalEvent::ChildSpawned { .. }))
        });
        assert!(
            results[0].1 < pos_spawned,
            "the sidecar's (slot 0) ToolResult must be recorded before the task's (slot 1) \
             ChildSpawned — the earlier slot is processed, and its thread joined, first"
        );
    }

    // ---- an oversized child message is evicted exactly like an oversized bash output ----

    #[test]
    fn oversized_child_message_goes_through_the_same_eviction_sequence_as_bash() {
        let step = StepId::new(0, 0);
        let mut rig = task_rig("oversized", step);
        let ctx_fs = hephaestus_tools::LocalFsOperations;
        let ctx_exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&rig.dir, &ctx_fs, &ctx_exec);
        let mut w = None;
        let tools: Vec<Box<dyn Tool>> = vec![];

        let call = task_call("t1", 0, "audit", "do it");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let oversized_message = "x".repeat(EVICTION_THRESHOLD_BYTES + 500);
        let mut delegate = ScriptedDelegate::succeeding(
            SessionId::new("s-child"),
            ChildOutcome::Completed,
            &oversized_message,
        );
        let mut delegate_opt: Option<&mut dyn crate::delegate::Delegate> = Some(&mut delegate);

        run_step(
            &mut rig.sink,
            &rig.clock,
            &provider,
            &tools,
            &ctx,
            &rig.policy,
            &mut rig.approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &rig.cfg,
            &mut delegate_opt,
        )
        .unwrap();

        let key = SurfaceKey::node(step, Lane::Results, call.slot);
        let pos_shadow = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Surface(SurfaceEvent::Shadow(_)))
        });
        match &rig.sink.log().events()[pos_shadow].body {
            EventBody::Surface(SurfaceEvent::Shadow(shadow)) => {
                assert_eq!(shadow.op, ShadowOp::Supersede { target: key });
                assert!(matches!(shadow.cause, ShadowCause::OversizedOutput { .. }));
            }
            other => panic!("expected Shadow, got {other:?}"),
        }
    }

    // ---- speculation_safe("task") is false ----

    #[test]
    fn speculation_safe_is_false_for_task() {
        assert!(
            !speculation_safe(TASK_TOOL_NAME, &NoToolHooks),
            "a `task` call must never start before its AssistantMessage lands (subagents.md \
             §8.3) — speculation_safe is untouched by Task 4, and this pins that it already \
             excludes \"task\""
        );
    }

    // ---- speculation_safe("ask_user") is false ----

    #[test]
    fn speculation_safe_is_false_for_ask_user() {
        assert!(
            !speculation_safe(hephaestus_tools::ASK_USER_TOOL_NAME, &NoToolHooks),
            "an `ask_user` call must never start before its AssistantMessage lands: it puts a \
             question to the human and blocks on the answer, so a speculatively started call that \
             a `ToolBatchInvalidated` later voided would already have asked a question nobody \
             meant to ask — speculation_safe's closed list does not change, and this pins that it \
             already excludes \"ask_user\""
        );
        for safe in ["read", "grep", "glob"] {
            assert!(
                speculation_safe(safe, &NoToolHooks),
                "the closed list still holds {safe}"
            );
        }
    }

    // ---- speculation_safe("webfetch") is false ----

    #[test]
    fn speculation_safe_is_false_for_webfetch() {
        assert!(
            !speculation_safe(crate::policy::WEBFETCH_TOOL_NAME, &NoToolHooks),
            "a `webfetch` call must never start before its AssistantMessage lands (webfetch.md \
             §6.6, webfetch-plan.md Global Constraint 20): a speculatively started call skips \
             the gate, so the fetch would run with no approval at all, and a GET leaks its URL \
             the moment it is sent — speculation_safe's closed list does not change, and this \
             pins that it already excludes \"webfetch\""
        );
    }

    // ---- speculation_safe("websearch") is false ----

    #[test]
    fn speculation_safe_is_false_for_websearch() {
        assert!(
            !speculation_safe(crate::policy::WEBSEARCH_TOOL_NAME, &NoToolHooks),
            "a `websearch` call must never start before its AssistantMessage lands (the \
             websearch spec): a speculatively started call skips the gate, so the search would \
             run with no approval at all, and the query leaves the machine the moment it is \
             sent — speculation_safe's closed list does not change, and this pins that it \
             already excludes \"websearch\""
        );
    }

    // ---- hooks-plan.md Task 5, hooks.md §4.4: configuring any PreToolUse handler makes
    // speculation_safe answer false for EVERY tool, not just the mutating ones ----

    /// A `ToolHooks` double whose only interesting answer is `gates_pre_tool_use() == true` —
    /// standing in for "some `PreToolUse` handler is configured," without spawning a process.
    struct GatingHooks;

    impl ToolHooks for GatingHooks {
        fn pre_tool_use(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _cwd: &std::path::Path,
            _step: StepId,
        ) -> Result<crate::hooks::HookNarrowing, SinkError> {
            Ok(crate::hooks::HookNarrowing::Unchanged)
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
            _turn: hephaestus_events::TurnId,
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
            _decision: hephaestus_events::ApprovalDecision,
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
            _outcome: &ChildOutcome,
            _step: StepId,
        ) -> Result<(), SinkError> {
            Ok(())
        }

        fn gates_pre_tool_use(&self) -> bool {
            true
        }
    }

    #[test]
    fn speculation_safe_consults_gates_pre_tool_use() {
        assert!(
            speculation_safe("read", &NoToolHooks),
            "no PreToolUse handler configured: read stays speculation-safe"
        );
        assert!(
            !speculation_safe("read", &GatingHooks),
            "hooks.md §4.4: ANY configured PreToolUse handler makes speculation_safe false for \
             EVERY tool, including the side-effect-free three — a speculatively-started call \
             skips `gate` entirely, so a hook wired into `gate` would never see it"
        );
    }

    // ---- delegate: None -> a Failed result naming that this server does not run subagents ----

    #[test]
    fn delegate_none_records_a_failed_result_naming_subagents_never_unresolved() {
        let step = StepId::new(0, 0);
        let mut rig = task_rig("delegate-none", step);
        let ctx_fs = hephaestus_tools::LocalFsOperations;
        let ctx_exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&rig.dir, &ctx_fs, &ctx_exec);
        let mut w = None;
        let tools: Vec<Box<dyn Tool>> = vec![];

        let call = task_call("t1", 0, "audit", "do it");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        run_step(
            &mut rig.sink,
            &rig.clock,
            &provider,
            &tools,
            &ctx,
            &rig.policy,
            &mut rig.approver,
            &mut NoToolHooks,
            &mut w,
            false,
            step,
            &rig.cfg,
            &mut None,
        )
        .unwrap();

        assert_eq!(
            count_of(&rig.sink, |b| matches!(
                b,
                EventBody::Journal(JournalEvent::ChildSpawned { .. })
            )),
            0
        );

        let pos_result = position_of(&rig.sink, |b| {
            matches!(b, EventBody::Surface(SurfaceEvent::ToolResult(_)))
        });
        match &rig.sink.log().events()[pos_result].body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => {
                assert_eq!(
                    r.slot, call.slot,
                    "still a PAIRED result, never left unresolved"
                );
                match &r.outcome {
                    ToolOutcome::Failed { class, message } => {
                        assert_eq!(*class, hephaestus_events::ErrorClass::ToolFailure);
                        assert!(
                            message.to_lowercase().contains("subagent"),
                            "must name that this server does not run subagents: {message}"
                        );
                        assert!(
                            !message.to_lowercase().contains("unknown tool"),
                            "never an unresolved-tool result — the tool WAS advertised: {message}"
                        );
                    }
                    other => panic!("expected Failed, got {other:?}"),
                }
            }
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }

    // A dummy use so `AppendError` stays imported for future negative-path tests without
    // tripping an unused-import lint if none of the above happens to need it directly.
    #[allow(dead_code)]
    fn _unused(_: AppendError) {}

    // ---- hooks-plan.md Task 6: PostToolUse at the batch drain ----

    /// A `Tool` whose `execute` always fails, for a controlled `ToolOutcome::Failed` case
    /// alongside `ImmediateTool`'s controlled `Ok`.
    struct FailingTool;

    impl Tool for FailingTool {
        fn name(&self) -> &'static str {
            "failer"
        }
        fn description(&self) -> &'static str {
            "stub"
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
            Err(ToolFailure::failed("boom"))
        }
        fn render_call(&self, _args: &serde_json::Value) -> String {
            "stub call".to_string()
        }
        fn render_result(&self, _args: &serde_json::Value, _result: ResultView<'_>) -> String {
            "stub result".to_string()
        }
    }

    /// A `ToolHooks` double whose `post_tool_use` records every `(ToolCallId, ToolOutcome)` it
    /// was invoked with, in call order, and answers `context_per_call` every time. Every other
    /// method is `NoToolHooks`'s own no-op.
    struct RecordingPostToolUseHooks {
        calls: Mutex<Vec<(ToolCallId, ToolOutcome)>>,
        context_per_call: Vec<ContentBlock>,
    }

    impl RecordingPostToolUseHooks {
        fn new(context_per_call: Vec<ContentBlock>) -> Self {
            RecordingPostToolUseHooks {
                calls: Mutex::new(Vec::new()),
                context_per_call,
            }
        }
    }

    impl ToolHooks for RecordingPostToolUseHooks {
        fn pre_tool_use(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _call: &ToolCallRef,
            _cwd: &Path,
            _step: StepId,
        ) -> Result<crate::hooks::HookNarrowing, SinkError> {
            Ok(crate::hooks::HookNarrowing::Unchanged)
        }

        fn post_tool_use(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            call: &ToolCallRef,
            outcome: &ToolOutcome,
            _at: StepId,
        ) -> Result<Vec<ContentBlock>, SinkError> {
            self.calls
                .lock()
                .unwrap()
                .push((call.id.clone(), outcome.clone()));
            Ok(self.context_per_call.clone())
        }

        fn stop(
            &mut self,
            _sink: &mut dyn EventSink,
            _clock: &dyn Clock,
            _turn: hephaestus_events::TurnId,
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
            _decision: hephaestus_events::ApprovalDecision,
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
            _outcome: &ChildOutcome,
            _step: StepId,
        ) -> Result<(), SinkError> {
            Ok(())
        }

        fn gates_pre_tool_use(&self) -> bool {
            false
        }
    }

    /// `post_tool_use` fires once per EXECUTED call — slot 0 (`Ok`) and slot 1 (`Failed`) — in
    /// slot order, after both `ToolResult`s have landed; the reconstructed `ToolOutcome`
    /// matches exactly for `Ok` (content) and for `Failed`'s `message` (only its `ErrorClass` is
    /// approximated, `tool_outcome_for`'s own documented gap); `StepOutcome.hook_context` is
    /// the concatenation of every call's returned `additionalContext`, in that same order.
    #[test]
    fn post_tool_use_fires_once_per_executed_call_in_slot_order_with_the_real_outcome() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-post-tool-use-order");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = FixedPolicy(PolicyDecision::Allow);
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools: Vec<Box<dyn Tool>> =
            vec![Box::new(ImmediateTool("succeeder")), Box::new(FailingTool)];

        let call_ok = tool_call("t0", 0, "succeeder");
        let call_failed = tool_call("t1", 1, "failer");
        let events = vec![
            tool_call_parsed(0, call_ok.clone()),
            tool_call_parsed(1, call_failed.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut hooks = RecordingPostToolUseHooks::new(vec![ContentBlock::text("noted")]);

        let outcome = run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut hooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        let recorded = hooks.calls.into_inner().unwrap();
        assert_eq!(
            recorded,
            vec![
                (
                    ToolCallId::new("t0"),
                    ToolOutcome::Ok {
                        content: vec![ContentBlock::text("succeeder ran")],
                    },
                ),
                (
                    ToolCallId::new("t1"),
                    ToolOutcome::Failed {
                        class: hephaestus_events::ErrorClass::ToolFailure,
                        message: "boom".to_string(),
                    },
                ),
            ],
            "post_tool_use must fire once per call, in slot order, with the real ToolOutcome"
        );

        assert_eq!(
            outcome.hook_context,
            vec![ContentBlock::text("noted"), ContentBlock::text("noted")],
            "hook_context accumulates every call's additionalContext, in call order"
        );
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    /// A call the gate denied never reaches `post_tool_use` — it never ran, so there is
    /// nothing for the hook to observe.
    #[test]
    fn post_tool_use_never_fires_for_a_denied_call() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-post-tool-use-denied");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = FixedPolicy(PolicyDecision::Deny {
            reason: "no".to_string(),
        });
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(ImmediateTool("succeeder"))];

        let call = tool_call("t0", 0, "succeeder");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut hooks = RecordingPostToolUseHooks::new(vec![ContentBlock::text("noted")]);

        let outcome = run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut hooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        assert!(
            hooks.calls.into_inner().unwrap().is_empty(),
            "a denied call never ran; post_tool_use must not fire for it"
        );
        assert!(outcome.hook_context.is_empty());
    }

    /// A voided (`ToolBatchInvalidated`) batch never reaches `post_tool_use` for any of its
    /// calls — none of them produced a real, paired `ToolResult` inside this step
    /// (`recovery::void_batch` pairs them afterward, in `turn.rs`, with `Synthetic {
    /// TruncatedBatch }`, which `post_tool_use` never sees either).
    #[test]
    fn post_tool_use_never_fires_when_the_batch_is_invalidated() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-post-tool-use-invalidated");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = FixedPolicy(PolicyDecision::Allow);
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(ImmediateTool("succeeder"))];

        let call = tool_call("t0", 0, "succeeder");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(ProviderEvent::ToolBatchInvalidated {
                reason: BatchInvalidation::LengthStop,
            }),
            Ok(finished(StopReason::MaxTokens, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut hooks = RecordingPostToolUseHooks::new(vec![ContentBlock::text("noted")]);

        let outcome = run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut hooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        assert!(
            hooks.calls.into_inner().unwrap().is_empty(),
            "an invalidated batch never really ran; post_tool_use must not fire"
        );
        assert!(outcome.hook_context.is_empty());
        assert!(outcome.batch_invalidated);
    }

    /// A configured `ToolHooks` whose `post_tool_use` always answers empty context (the
    /// fail-open shape a real, broken hook subprocess degrades to at `server`'s layer,
    /// hooks-plan.md Global Constraint 16) changes nothing about the batch: every call still
    /// gets its real, paired `ToolResult`, exactly as with `NoToolHooks`.
    #[test]
    fn a_post_tool_use_hook_returning_no_context_changes_nothing_about_the_batch() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble_and_step(step);
        let clock = FixedClock::new(0);
        let mut w = None;

        let dir = std::env::temp_dir().join("hephaestus-core-step-test-post-tool-use-fail-open");
        std::fs::create_dir_all(&dir).unwrap();
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let ctx = tool_context(&dir, &fs, &exec);
        let cfg = session_config(&dir);
        let policy = FixedPolicy(PolicyDecision::Allow);
        let mut approver = RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);
        let tools: Vec<Box<dyn Tool>> = vec![Box::new(ImmediateTool("succeeder"))];

        let call = tool_call("t0", 0, "succeeder");
        let events = vec![
            tool_call_parsed(0, call.clone()),
            Ok(finished(StopReason::ToolUse, None, false)),
        ];
        let provider = ScriptedProvider::new(witness(&[]), events);

        let mut hooks = RecordingPostToolUseHooks::new(Vec::new());

        let outcome = run_step(
            &mut sink,
            &clock,
            &provider,
            &tools,
            &ctx,
            &policy,
            &mut approver,
            &mut hooks,
            &mut w,
            false,
            step,
            &cfg,
            &mut None,
        )
        .unwrap();

        assert_eq!(hooks.calls.into_inner().unwrap().len(), 1);
        assert!(outcome.hook_context.is_empty());
        assert_eq!(
            tool_result_outcome(&sink),
            ToolOutcome::Ok {
                content: vec![ContentBlock::text("succeeder ran")],
            }
        );
        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }
}
