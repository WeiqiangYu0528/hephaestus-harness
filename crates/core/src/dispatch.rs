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

use hephaestus_events::{Seq, StepId, ToolCallRef};
use hephaestus_tools::{FsOperations, ResultView, Tool, ToolContext, ToolFailure, ToolOutput};

use crate::config::SessionConfig;
use crate::eviction::record_result;
use crate::sink::{Clock, EventSink, SinkError};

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
