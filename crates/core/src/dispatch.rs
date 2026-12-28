//! The batch runner: overlapped tool execution inside one step's `std::thread::scope` (core
//! spec §2, Global Constraint 8). One thread per in-flight call, bounded by the batch — no
//! pool, no size constant.
//!
//! `step.rs` owns the ordering rule (when a call may start); this module owns the mechanics of
//! actually starting one (`start_call`) and turning its eventual result into a durable
//! `ToolResult` via Task 5's eviction sequence (`join_and_record`). Splitting it this way keeps
//! the scoped-thread bookkeeping — and the one `unsafe`-adjacent lifetime dance scoped threads
//! always need — out of `run_step`'s own control flow.

use std::sync::OnceLock;
use std::thread;

use hephaestus_events::{
    CheckProcess, ChildOutcome, ContentBlock, EventBody, JournalEvent, Seq, SessionId, StepId,
    SurfaceEvent, ToolCallRef, ToolOutcome, ToolResult,
};
use hephaestus_tools::ops::{ExecOperations, ExecOutcome, ExecRequest};
use hephaestus_tools::{FsOperations, ResultView, Tool, ToolContext, ToolFailure, ToolOutput};

use crate::config::SessionConfig;
use crate::delegate::{Delegate, DelegateRequest};
use crate::eviction::{record_execution, record_result};
use crate::hooks::ToolHooks;
use crate::sink::{Clock, EventSink, SinkError};
use crate::task_tool::{INJECTION_FRAMING, TaskTool};

/// One tool call executing on its own scoped thread. Carries the `Tool` it was started against
/// so `join_and_record` never has to re-resolve the name-to-tool lookup a second time (and so a
/// call whose name was resolved once can't silently resolve to something else at join time).
pub struct RunningCall<'scope, 'env> {
    call: ToolCallRef,
    tool: &'env dyn Tool,
    handle: thread::ScopedJoinHandle<'scope, CompletedCall>,
}

struct CompletedCall {
    result: Result<ToolOutput, ToolFailure>,
    finished: JournalEvent,
}

/// Per worker, so concurrent commands and repeated command strings never share
/// an outcome. Forward the exact request through the existing observer and sandbox.
struct CallExec<'a> {
    inner: &'a dyn ExecOperations,
    process: OnceLock<CheckProcess>,
}

impl ExecOperations for CallExec<'_> {
    fn run(&self, request: ExecRequest<'_>) -> std::io::Result<ExecOutcome> {
        let result = self.inner.run(request);
        let process = result
            .as_ref()
            .map(|out| out.status.into())
            .unwrap_or(CheckProcess::ExecutionError);
        let _ = self.process.set(process);
        result
    }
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
    clock: &'scope dyn Clock,
    call: ToolCallRef,
) -> RunningCall<'scope, 'env> {
    let args = call.args.clone();
    let id = call.id.clone();
    let handle = scope.spawn(move || {
        let exec = CallExec {
            inner: ctx.exec,
            process: OnceLock::new(),
        };
        let context = ToolContext {
            exec: &exec,
            ..*ctx
        };
        let started_at = clock.now();
        let result = tool.execute(&context, args);
        let duration_ms = clock.now().0.saturating_sub(started_at.0);
        CompletedCall {
            result,
            finished: JournalEvent::ToolCallFinished {
                call: id,
                started_at,
                duration_ms,
                process: exec.process.into_inner(),
            },
        }
    });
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
    let (result, finished) = match handle.join() {
        Ok(completed) => (completed.result, Some(completed.finished)),
        Err(_) => (
            Err(ToolFailure::failed("tool execution thread panicked")),
            None,
        ),
    };
    record_execution(sink, clock, fs, cfg, tool, &call, step, result, finished)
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

    let (description, prompt, model, background) = task_args(&call.args);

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
        background,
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

    // concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.2): the one new branch, between
    // steps 2 and 3 of the five-step sequence this function's own doc numbers. `ChildSpawned` is
    // ALREADY appended above regardless of `background` — a `detach` that itself fails to start
    // (the append server's channel is gone) therefore leaves the SAME shape a crashed blocking
    // child leaves (`ChildSpawned`, no `ChildDetached`, no `ChildSettled`), which
    // `crate::recovery`'s existing unpaired-child repair already covers without needing to know
    // which kind it was (`server::recovery::unpaired_children`'s own doc).
    if background {
        if let Err(refusal) = delegate.detach(&child, brief) {
            // Something WAS spawned (unlike a `begin` refusal), so this is a failed call, never
            // `InvalidRequest` — subagents.md §7.4's table has no row for this exact case
            // (detach failing after a successful begin) because it did not exist before this
            // task; `ToolFailure` is the correct bucket by the same argument §7.4 makes for a
            // child that failed or aborted after it started.
            return record_result(
                sink,
                clock,
                fs,
                cfg,
                &TaskTool,
                &call,
                step,
                Err(ToolFailure::failed(refusal.render())),
            );
        }

        // concurrent-turns.md §6.2's own receipt, verbatim: `ToolOutcome::Ok`, not `Synthetic`
        // — something real happened and it succeeded (a session was created and a turn was
        // started). Names the session id and tells the model it cannot wait — there is no
        // `wait_for_child` tool (§11 Q4).
        //
        // `ChildDetached` and the `ToolResult` are appended in ONE `append_batch`, not two
        // separate `sink.append` calls (bug fix, concurrent-turns-plan.md Task 8): `detach`
        // above already sent `StoreOp::StartChildTurn` fire-and-forget, so the child's OWN turn
        // thread is racing this one from that moment on — it is a real, independently
        // dispatch-scheduled thread, not something this function's own sequencing controls. A
        // two-`sink.append` version leaves a window between the `ChildDetached` round trip
        // returning and the `ToolResult` round trip even being SENT (building this receipt
        // string, `record_result`'s own setup) during which the child — for a short scripted
        // turn — can run to completion and have dispatch append `ChildSettled` to THIS SAME
        // parent log (concurrent-turns.md §6.3) ahead of the parent's own `ToolResult`,
        // contradicting concurrent-turns-plan.md's own stated parent event order
        // ("`ChildSpawned` -> `ChildDetached` -> `ToolResult` -> (later) `ChildSettled`") and
        // panicking `subagents_e2e.rs`'s "the child cannot have settled yet in this same poll"
        // assertion. Batching closes the window to nothing observable: both events are minted
        // in the SAME `StoreOp::AppendBatch` round trip, so nothing dispatch processes for any
        // OTHER session's thread can land between them, and the receipt is durable the instant
        // `ChildDetached` is. This bypasses `record_result`'s general eviction sequence
        // deliberately — safe here because `render_detach_receipt`'s output is a short,
        // fixed-format string that can never cross `EVICTION_THRESHOLD_BYTES`, and the `task`
        // tool defines no `journal_mirror` — so `record_result`'s only observable effect for
        // this exact call shape is the single `ToolResult` append this replicates directly.
        let body = render_detach_receipt(&child);
        let seqs = sink.append_batch(&[
            (
                clock.now(),
                EventBody::Journal(JournalEvent::ChildDetached {
                    child: child.clone(),
                    call: call.id.clone(),
                }),
            ),
            (
                clock.now(),
                EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                    call: call.id.clone(),
                    step,
                    slot: call.slot,
                    outcome: ToolOutcome::Ok {
                        content: vec![ContentBlock::text(body)],
                    },
                })),
            ),
        ])?;
        return Ok(*seqs
            .get(1)
            .expect("append_batch with two drafts mints two seqs or returns Err"));
    }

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

/// Pulls `description`/`prompt`/`model`/`background` off a `task` call's args, degrading to an
/// empty string or `false` (never panicking) on anything malformed — the same discipline
/// `TaskTool::render_call` uses for the identical fields, one file over
/// (`crates/core/src/task_tool.rs`). The provider only ever sends args the schema already
/// validated in practice; this is a defensive fallback, not the expected path.
fn task_args(args: &serde_json::Value) -> (String, String, Option<String>, bool) {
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
    // concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.1): `default: false` in the
    // schema — a missing or malformed `background` degrades to blocking, never to backgrounding
    // a call that never asked for it.
    let background = args
        .get("background")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    (description, prompt, model, background)
}

/// concurrent-turns.md §6.2's detach receipt, verbatim: names the child session, tells the
/// model it cannot wait for it, and says where the answer will actually show up. The one line
/// every harness that thought about backgrounding converged on for the blocking case
/// (`render_child_result`, below) has its background twin here.
fn render_detach_receipt(child: &SessionId) -> String {
    format!(
        "[child session {} — started in the background. Its result will arrive as a follow-up \
         message in this session when it settles; you do not need to wait for it, and you \
         cannot read it before then.]",
        child.as_str()
    )
}

/// subagents.md §7.3's body, verbatim: a header line naming the child session and its outcome
/// plus the injection framing, a blank separator line, then the child's final assistant text.
/// `word` is exhaustive over `ChildOutcome` (Global Constraint 9 — no `_` arm), matching §7.4's
/// table: `Completed` -> "completed", `Failed` -> "failed", `Aborted` -> "aborted".
///
/// `pub`, not private, since concurrent-turns-plan.md Task 8: `server::dispatch::
/// handle_turn_finished` reuses this SAME function — imported as `hephaestus_core::dispatch::
/// render_child_result` — to frame a DETACHED child's settlement (concurrent-turns.md §6.3) the
/// IDENTICAL way a blocking child's own `ToolResult` body is framed here, rather than a second
/// hand-typed copy of subagents.md §7.3's wording drifting from this one on `server`'s side of
/// the crate boundary.
pub fn render_child_result(child: &SessionId, outcome: ChildOutcome, message: &str) -> String {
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
