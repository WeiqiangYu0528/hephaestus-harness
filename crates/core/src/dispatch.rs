//! The batch runner: overlapped tool execution inside one step's `std::thread::scope` (core
//! spec §2, Global Constraint 8). One thread per in-flight call, bounded by the batch — no
//! pool, no size constant.
//!
//! `step.rs` owns the ordering rule (when a call may start); this module owns the mechanics of
//! actually starting one (`start_call`) and turning its eventual result into a durable
//! `ToolResult` via Task 5's eviction sequence (`join_and_record`). Splitting it this way keeps
//! the scoped-thread bookkeeping — and the one `unsafe`-adjacent lifetime dance scoped threads
//! always need — out of `run_step`'s own control flow.

use std::thread;

use hephaestus_events::{
    ChildOutcome, ContentBlock, EventBody, JournalEvent, Seq, SessionId, StepId, ToolCallRef,
};
use hephaestus_tools::{FsOperations, ResultView, Tool, ToolContext, ToolFailure, ToolOutput};

use crate::config::SessionConfig;
use crate::delegate::{Delegate, DelegateRequest};
use crate::eviction::record_result;
use crate::hooks::ToolHooks;
use crate::sink::{Clock, EventSink, SinkError};
use crate::task_tool::{INJECTION_FRAMING, TaskTool};

/// One tool call executing on its own scoped thread. Carries the `Tool` it was started against
/// so `join_and_record` never has to re-resolve the name-to-tool lookup a second time (and so a
/// call whose name was resolved once can't silently resolve to something else at join time).
pub struct RunningCall<'scope, 'env> {
    call: ToolCallRef,
    tool: &'env dyn Tool,
    handle: thread::ScopedJoinHandle<'scope, Result<ToolOutput, ToolFailure>>,
}

impl RunningCall<'_, '_> {
    /// This call's declared `Results` slot. The batch runner joins and records in slot order
    /// (Global Constraint 14: no nondeterministic iteration reaching an event), never in
    /// whichever order threads happen to finish.
    pub fn slot(&self) -> u16 {
        self.call.slot
    }
}

/// One dispatched call awaiting its result (subagents.md §8.3, Task 4). `step.rs`'s
/// post-`AssistantMessage` loop used to push every gated call onto a bare `Vec<RunningCall>`;
/// a `task` call cannot be one of those — subagents.md §8.1's ruling is that a child turn needs
/// `&mut dyn EventSink` (`!Send`) and so can never cross into `scope.spawn` — so that `Vec` is
/// now a `Vec<Pending>`, and a `task` call is recorded as `Inline` instead of ever reaching
/// [`start_call`]. The existing `sort_by_key(slot)` and slot-order join loop keep their shape
/// verbatim, just dispatching each variant to its own execution path: `Spawned` through
/// [`join_and_record`], `Inline` through [`run_delegated`].
pub enum Pending<'scope, 'env> {
    /// An ordinary tool call, already running on its own scoped worker thread.
    Spawned(RunningCall<'scope, 'env>),
    /// A `task` call — still just its declared [`ToolCallRef`]. [`run_delegated`] is what
    /// actually runs it, inline on the caller's thread, once this entry's turn comes in the
    /// slot-ordered join loop.
    Inline(ToolCallRef),
}

impl Pending<'_, '_> {
    /// This entry's declared `Results` slot (Global Constraint 14: the pending set is joined in
    /// slot order, never encounter order). `Spawned` defers to [`RunningCall::slot`]; `Inline`
    /// reads its own `ToolCallRef` directly, since it never becomes a `RunningCall` at all.
    pub fn slot(&self) -> u16 {
        match self {
            Pending::Spawned(r) => r.slot(),
            Pending::Inline(call) => call.slot,
        }
    }
}

/// Starts `call` on a fresh scoped thread, blocking on `tool.execute`. `tool` and `ctx` must
/// outlive `scope` — true of every caller in this crate, since both are borrowed from the
/// step's own stack frame (core spec §2's diagram: scoped threads borrow `&dyn` straight off
/// the stack, no `Arc`, no `'static`).
pub fn start_call<'scope, 'env>(
    scope: &'scope thread::Scope<'scope, 'env>,
    tool: &'env dyn Tool,
    ctx: &'env ToolContext<'env>,
    call: ToolCallRef,
) -> RunningCall<'scope, 'env> {
    let args = call.args.clone();
    let handle = scope.spawn(move || tool.execute(ctx, args));
    RunningCall { call, tool, handle }
}

/// Joins one running call and records its result through Task 5's eviction sequence, which is
/// the only path that appends a `ToolResult` (paired, per Global Constraint 6).
///
/// A panic inside `tool.execute` is caught here and turned into an ordinary `ToolFailure` —
/// never propagated — so one tool's bug cannot take the rest of the batch, or the step, down
/// with it.
pub fn join_and_record(
    running: RunningCall<'_, '_>,
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    fs: &dyn FsOperations,
    cfg: &SessionConfig,
    step: StepId,
) -> Result<Seq, SinkError> {
    let RunningCall { call, tool, handle } = running;
    let result = handle
        .join()
        .unwrap_or_else(|_| Err(ToolFailure::failed("tool execution thread panicked")));
    record_result(sink, clock, fs, cfg, tool, &call, step, result)
}

/// Joins one running call and discards its result. Used only when
/// `ProviderEvent::ToolBatchInvalidated` voids the whole batch (core spec §5, §8.3): every
/// speculatively-started call is side-effect-free by construction (§5.1), so discarding its
/// output is clean — there is nothing to undo. The join itself is still required:
/// `std::thread::scope` will not return until every thread it spawned has been joined, and
/// dropping a `ScopedJoinHandle` without joining panics.
pub fn discard(running: RunningCall<'_, '_>) {
    let _ = running.handle.join();
}

/// Runs one `task` call inline, on the caller's thread — subagents.md §8.3's five steps, in
/// order:
///
/// 1. `delegate.begin(&req)` — a refusal records a paired `ToolFailure` (Global Constraint 7:
///    every declared call still gets exactly one `ToolResult`) and returns. **No `ChildSpawned`
///    is appended** — mirroring `orchestrator::gate`'s own rule that a `Deny` appends no
///    `ApprovalRequested`: nothing was asked there, nothing was spawned here.
/// 2. `sink.append(JournalEvent::ChildSpawned { child, call })` — into the PARENT's log,
///    immediately followed by `hooks.on_subagent_start(...)` (`SubagentStart`, hooks.md §3.1,
///    §4.2, hooks-plan.md Task 5) — detached, no return channel for a decision.
/// 3. `delegate.run(&child, brief)`.
/// 4. `sink.append(JournalEvent::ChildSettled { child, outcome })` — parent's log, immediately
///    followed by `hooks.on_subagent_stop(...)` (`SubagentStop`), the same shape.
/// 5. `record_result(...)`, through the ordinary eviction sequence (Task 5) — exactly the path
///    every other tool's result takes.
///
/// Steps 2-4 bracketing step 3 is `orchestrator::gate`'s `ApprovalRequested` ->
/// `Approver::request` -> `ApprovalDecided` sequence, one file over
/// (`crates/core/src/orchestrator.rs`'s `gate`), structurally mirrored: **the parent's log is
/// `core`'s to write, through the parent's own `sink` — `Delegate` never touches it.**
///
/// `delegate: None` — no `Delegate` wired at all (`Agent::set_delegate` never called) —
/// records a `ToolFailure::failed` naming that this server does not run subagents, the same
/// sentence [`crate::delegate::NoDelegate::begin`] renders. **Never** an unresolved-tool
/// result: `task` WAS advertised in the catalog, so the model is owed a straight, actionable
/// answer, not "unknown tool: task" (subagents.md §8.2).
///
/// `delegate` is `&mut Option<&mut dyn Delegate>` rather than `Option<&mut dyn Delegate>` —
/// `step.rs`'s post-`AssistantMessage` loop may call this once per `Pending::Inline` entry in a
/// batch mixing several `task` calls, and reborrowing a bare `Option<&mut dyn Trait>` argument
/// (`.as_deref_mut()`) across more than one call in a loop hits a real rustc borrowck
/// limitation (`E0499`/`E0597`: the reborrow is required to last as long as the ORIGINAL
/// reference's own elided lifetime, not just the one call) — passing `&mut Option<..>` instead
/// lets Rust's ordinary implicit reborrow-at-the-call-site handle it, the same coercion
/// `orchestrator::gate`'s own `approver: &mut dyn Approver` parameter relies on across its own
/// per-call loop, one file over.
#[allow(clippy::too_many_arguments)]
pub fn run_delegated(
    call: ToolCallRef,
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    delegate: &mut Option<&mut dyn Delegate>,
    // The `ToolHooks` seam (hooks.md §3.1, §4.2, hooks-plan.md Task 5): `on_subagent_start`/
    // `on_subagent_stop` fire from HERE, immediately after this function's own `ChildSpawned`/
    // `ChildSettled` appends — `server` never observes either event (this doc's own point 2/4),
    // so `dispatch.rs` is the only place these two observer calls can be made.
    hooks: &mut dyn ToolHooks,
    fs: &dyn FsOperations,
    cfg: &SessionConfig,
    step: StepId,
) -> Result<Seq, SinkError> {
    let Some(delegate) = delegate.as_deref_mut() else {
        return record_result(
            sink,
            clock,
            fs,
            cfg,
            &TaskTool,
            &call,
            step,
            Err(ToolFailure::failed("this server does not run subagents")),
        );
    };

    let (description, prompt, model) = task_args(&call.args);

    // subagents.md §8.2: `core` has no seam that returns its own `SessionId` — `EventSink`
    // (this crate's only way to write or read context, `crate::sink::EventSink`) exposes none,
    // and `ModelContext` carries none either, so nothing upstream of this call can supply the
    // parent's real identity without widening a seam this task does not touch (`Agent::new`'s
    // signature stays untouched, Task 4's own rule). `DelegateRequest::call` is what an
    // implementor actually needs to correlate this request back to the call that made it
    // (`crate::delegate`'s own doc on that field); `parent` is documented API-surface
    // completeness for a `Delegate` with no other route to it.
    // `server::delegate::TurnDelegate` (subagents.md §8.4(c), a later task) is built holding
    // its OWN `parent: SessionId` field, set directly from the session that owns this turn —
    // that field, not this placeholder, is its authoritative source; no Task 4 test depends on
    // this value.
    let req = DelegateRequest {
        parent: SessionId::new(""),
        call: call.id.clone(),
        description,
        model,
    };

    let child = match delegate.begin(&req) {
        Err(refusal) => {
            // subagents.md §7.4's table: refused before the child existed -> `InvalidRequest`,
            // naming the limit and its value (`DelegateRefusal::render`'s own contract).
            return record_result(
                sink,
                clock,
                fs,
                cfg,
                &TaskTool,
                &call,
                step,
                Err(ToolFailure::invalid_args(refusal.render())),
            );
        }
        Ok(child) => child,
    };

    sink.append(
        clock.now(),
        EventBody::Journal(JournalEvent::ChildSpawned {
            child: child.clone(),
            call: call.id.clone(),
        }),
    )?;
    // `SubagentStart` (hooks.md §3.1, §4.2): detached, no return channel for a decision — v1
    // cannot block a child's spawn (subagents.md §5.3's `NoAsk`, hooks.md §3.1's "No for v1").
    hooks.on_subagent_start(sink, clock, &child, &call.id, step)?;

    let brief = vec![ContentBlock::text(prompt)];
    let result = delegate.run(&child, brief);

    sink.append(
        clock.now(),
        EventBody::Journal(JournalEvent::ChildSettled {
            child: child.clone(),
            outcome: result.outcome,
        }),
    )?;
    // `SubagentStop`, the same shape.
    hooks.on_subagent_stop(sink, clock, &child, &result.outcome, step)?;

    // subagents.md §7.4: `Completed` is the tool call's own success; `Failed` and `Aborted`
    // both fail the PARENT's tool call — never an `Ok` result carrying bad news
    // (events-crate.md §9.4: "the model would read a failed build as a success and confidently
    // continue on top of it").
    let body = render_child_result(&child, result.outcome, &result.final_message);
    let outcome = match result.outcome {
        ChildOutcome::Completed => Ok(ToolOutput::plain(body)),
        ChildOutcome::Failed | ChildOutcome::Aborted => Err(ToolFailure::failed(body)),
    };

    record_result(sink, clock, fs, cfg, &TaskTool, &call, step, outcome)
}

/// Pulls `description`/`prompt`/`model` off a `task` call's args, degrading to an empty string
/// (never panicking) on anything malformed — the same discipline `TaskTool::render_call` uses
/// for the identical fields, one file over (`crates/core/src/task_tool.rs`). The provider only
/// ever sends args the schema already validated in practice; this is a defensive fallback, not
/// the expected path.
fn task_args(args: &serde_json::Value) -> (String, String, Option<String>) {
    let description = args
        .get("description")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let prompt = args
        .get("prompt")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let model = args
        .get("model")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    (description, prompt, model)
}

/// subagents.md §7.3's body, verbatim: a header line naming the child session and its outcome
/// plus the injection framing, a blank separator line, then the child's final assistant text.
/// `word` is exhaustive over `ChildOutcome` (Global Constraint 9 — no `_` arm), matching §7.4's
/// table: `Completed` -> "completed", `Failed` -> "failed", `Aborted` -> "aborted".
fn render_child_result(child: &SessionId, outcome: ChildOutcome, message: &str) -> String {
    let word = match outcome {
        ChildOutcome::Completed => "completed",
        ChildOutcome::Failed => "failed",
        ChildOutcome::Aborted => "aborted",
    };
    format!(
        "[child session {} — {word}. {INJECTION_FRAMING}]\n\n{message}",
        child.as_str()
    )
}

/// Fallback used only when a call names a tool absent from the catalog handed to `run_step`.
/// This should never happen in practice — the model was only ever advertised the catalog's own
/// schemas — but Global Constraint 6 (paired results) must hold even here: a call the harness
/// cannot resolve to a tool still gets exactly one `ToolResult`, `Failed` rather than silently
/// dropped. `execute` is unreachable because this type is never handed to `start_call`; the
/// unresolved case is recorded directly, with an already-built `Err`, in `step.rs`.
pub(crate) struct UnknownTool;

impl Tool for UnknownTool {
    fn name(&self) -> &'static str {
        "unknown"
    }
    fn description(&self) -> &'static str {
        "placeholder for a call naming a tool absent from the catalog"
    }
    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({"type": "object", "properties": {}, "required": [], "additionalProperties": false})
    }
    fn prompt_snippet(&self) -> &'static str {
        ""
    }
    fn execute(
        &self,
        _ctx: &ToolContext<'_>,
        _args: serde_json::Value,
    ) -> Result<ToolOutput, ToolFailure> {
        unreachable!(
            "UnknownTool is never started — the unresolved case is recorded directly with a \
             pre-built Err, never by calling execute()"
        )
    }
    fn render_call(&self, _args: &serde_json::Value) -> String {
        "unknown tool call".to_string()
    }
    fn render_result(&self, _args: &serde_json::Value, _result: ResultView<'_>) -> String {
        "unknown tool result".to_string()
    }
}
