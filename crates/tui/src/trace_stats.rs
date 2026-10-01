//! The TUI's stats line (observability-plan.md Task 8; observability.md §6, §3.2, §3.3, §3.4).
//!
//! `TraceStatsFold` is the Rust twin of `web/src/projection/trace.ts`'s `TraceLog` — same
//! events in, the same [`TraceStats`] figures out — narrowed to the aggregate half only.
//! `trace.ts` also builds `TraceRow`/`TraceSpan`/a search index for the web trace tab's
//! timeline and step list; none of that exists here, because observability.md §6 ships no
//! `/trace` screen for the TUI, only one line on `/status` (§6's own ruling, three costs
//! named). So this file mirrors `trace.ts`'s FOLD, figure for figure — same attribution rules,
//! same union-not-sum tool time, same cache three-state, same backwards-clock clamp — and
//! [`trace_stats_line`] mirrors `web/src/ui/traceFormat.ts`'s `traceStatsLine`, sentence shape
//! for sentence shape, so the two can be diffed by eye the way `chat.rs`/`chat.ts` already are.
//!
//! `u64`, saturating, throughout (Global Constraint 4 / `crates/core/src/compaction.rs` §2.4's
//! own rule, cited here for the same reason: no float anywhere near a threshold or a counter).
//! A duration that would come out negative is clamped to zero and counted in `clock_skew`,
//! never returned negative and never silently dropped (§4.8 state 5).

use hephaestus_events::{
    CacheBreakReason, Event, EventBody, JournalEvent, LatencyPhase, MetricSample, SurfaceEvent,
    Timestamp, ToolCallId,
};

// ---------------------------------------------------------------------------------------
// TraceStats — the pure, accumulated figures (mirrors `trace.ts`'s `TraceStats` interface,
// minus `input`/`output` tokens: §3.2's own ruling, "already computed" — `App::tokens()` is
// that accumulator, reused as-is rather than duplicated here, Global Constraint 10).
// ---------------------------------------------------------------------------------------

/// One session's trace figures, folded incrementally as events arrive — never recomputed from
/// scratch (the same "O(1) read, O(1) per-event update" shape `trace.ts`'s own `stats()` doc
/// claims). All-`u64` except `cache_reported`, matching `TraceStats`'s own "all-numeric except
/// `cacheReported`" doc.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TraceStats {
    /// Count of `TurnStarted` events.
    pub turns: u64,
    /// Count of `StepStarted` events.
    pub steps: u64,
    /// §3.2 "step time": `Σ Metric{Latency{Request}}.ms` — the WHOLE step, tools, approvals
    /// and hooks included (§0.1 exception 2). Never labelled "LLM".
    pub step_ms: u64,
    /// §3.2 "LLM time": `Σ [RequestStarted.at, AssistantMessage.at]`, excluding failed
    /// requests.
    pub llm_ms: u64,
    /// §3.2's ruling: the union of `[ToolCallDispatched.at, ToolResult.at]` intervals.
    pub tool_union_ms: u64,
    /// The same intervals, plain-summed.
    pub tool_sum_ms: u64,
    /// `Σ Metric{Latency{TimeToFirstToken}}.ms`, over requests that streamed.
    pub ttft_ms: u64,
    /// Count of `Latency{TimeToFirstToken}` samples folded into `ttft_ms`.
    pub ttft_samples: u64,
    /// `Σ (AssistantMessage.at − first StreamDelta{step}.at)` for qualifying requests only.
    pub decode_ms: u64,
    /// `Σ output` for the SAME qualifying requests — tok/s's numerator.
    pub decode_tokens: u64,
    /// `Σ cache_read` over `Tokens` samples classified `hit` by their paired `CachePrefix`.
    pub cache_read: u64,
    /// `Σ (input + cache_read + cache_write)` over `Tokens` samples classified `hit` OR
    /// attributed-miss (never `unreported`).
    pub cache_denominator: u64,
    /// `false` when no `Tokens` sample was ever classified `hit`/attributed-miss — §3.4's
    /// "not reported" state.
    pub cache_reported: bool,
    /// Count of `Tokens` samples whose paired `CachePrefix` was `hit:false, break_reason:None`
    /// (§3.4's `unreported` state), or with no paired `CachePrefix` at all.
    pub unreported_requests: u64,
    /// `Tokens` samples attributed to SESSION level (no step open) — preventive/manual
    /// compaction's summarizer usage (§3.3's ruling).
    pub session_level_token_samples: u64,
    /// Every clamped-to-zero negative interval this fold has seen, of any kind (§4.8 state 5).
    pub clock_skew: u64,
    /// A `Latency` sample this fold could not place in any bracket the ruling names (§3.3's
    /// corrected ruling) — genuinely unplaceable, not merely rare.
    pub unattributed_metric: u64,
}

// ---------------------------------------------------------------------------------------
// Internal fold state — never exported; mirrors `trace.ts`'s own private bookkeeping fields.
// ---------------------------------------------------------------------------------------

/// The currently open model request, session-wide — ONE slot, not one per step, because
/// `step.rs` issues at most one request at a time (§3.2's own LLM-time row), which is exactly
/// what makes sequential pairing within a step bracket correct without tracking `StepId` at
/// all.
struct OpenRequest {
    started_at: Timestamp,
    first_delta_at: Option<Timestamp>,
}

/// One dispatched-but-unresolved tool call, held until its `ToolResult`.
struct OpenToolCall {
    call: ToolCallId,
    start_at: Timestamp,
}

/// The most recently seen `CachePrefix` sample, held until the `Tokens` sample it pairs with
/// arrives — there is no id linking the two on the wire, so this fold pairs them by simple
/// co-occurrence, the same "stash, then consume" shape `trace.ts`'s `pendingCachePrefix` uses.
struct PendingCachePrefix {
    hit: bool,
    break_reason: Option<CacheBreakReason>,
}

/// `end − start`, clamped to zero when the clock ran backwards. Returns `(duration,
/// was_negative)` — the caller increments its own `clock_skew` counter on `true`, since only
/// the caller knows which shared counter this fold uses for that purpose (there is exactly
/// one, matching `trace.ts`'s `clampNonNegative` + inline `clockSkew` increment).
fn clamp_interval(start: Timestamp, end: Timestamp) -> (u64, bool) {
    if end.0 >= start.0 {
        (end.0 - start.0, false)
    } else {
        (0, true)
    }
}

/// The one mutator: projects the raw `Event` stream into [`TraceStats`], one event at a time
/// (`App::project_event`'s own precedent — `Metric{Tokens}` accumulation beside it, `app.rs`).
/// No `Seq`/watermark guard: `App::project_event` already receives events in arrival order,
/// undeduplicated, the same trust `TokenTotals`'s accumulation already places in that funnel.
#[derive(Default)]
pub struct TraceStatsFold {
    stats: TraceStats,
    /// §3.3's turn-attribution window: `TurnStarted` … the end of the log — deliberately
    /// never cleared by `turn_ended`, because `core` appends `Latency{TurnTotal}` after
    /// `TurnEnded` on every single turn (`turn.rs:698-705`); a `TurnEnded`-closed bracket
    /// would never hold one. This fold carries no per-turn duration figure (`TraceStats` has
    /// none — §4.6's footer has no "total turn time" row), so only WHETHER a turn has ever
    /// started matters, not which one; a `bool` is the exact fact `applyLatency`'s
    /// `turn_total` arm needs.
    open_turn: bool,
    /// §3.3's step-attribution window: `StepStarted` … `StepEnded`.
    open_step: bool,
    /// The open step's most recent `Tokens` sample's own `output` count — the only field of
    /// it tok/s ever reads (§3.3's "last `Tokens` before `StepEnded`" ruling: simple
    /// overwrite, not accumulation).
    open_step_tokens_output: Option<u64>,
    /// The qualifying decode interval for the currently open step, set when an
    /// `AssistantMessage` closes a request that had a `first_delta_at` — paired with
    /// `open_step_tokens_output` at `StepEnded`.
    open_step_decode_ms: Option<u64>,
    current_request: Option<OpenRequest>,
    open_tool_calls: Vec<OpenToolCall>,
    /// The tool-union sweep's own state: a sorted, non-overlapping range list, updated
    /// incrementally by `add_tool_interval` rather than recomputed from every interval this
    /// fold has ever seen.
    merged_tool_ranges: Vec<(u64, u64)>,
    pending_cache_prefix: Option<PendingCachePrefix>,
}

impl TraceStatsFold {
    /// The accumulated figures so far — a plain copy, not a recomputation (mirrors `trace.ts`'s
    /// own `stats()` doc: "this fold is INCREMENTAL... so `stats()` itself is O(1)").
    pub fn stats(&self) -> TraceStats {
        self.stats
    }

    /// Project one event into the fold (`App::project_event`'s one call site).
    pub fn push_event(&mut self, event: &Event) {
        match &event.body {
            EventBody::Surface(surface) => self.apply_surface(surface, event.at),
            EventBody::Journal(journal) => self.apply_journal(journal, event.at),
        }
    }

    // -----------------------------------------------------------------------------------
    // SurfaceEvent (five variants, no wildcard — CLAUDE.md's standing rule).
    // -----------------------------------------------------------------------------------

    fn apply_surface(&mut self, surface: &SurfaceEvent, at: Timestamp) {
        match surface {
            SurfaceEvent::Preamble(_) => {}
            SurfaceEvent::UserMessage(_) => {}
            SurfaceEvent::AssistantMessage(_) => {
                self.close_current_request_on_assistant_message(at)
            }
            SurfaceEvent::ToolResult(result) => self.resolve_tool_call(&result.call, at),
            SurfaceEvent::Shadow(_) => {}
        }
    }

    /// `AssistantMessage`'s own close of the currently open model request (§3.2, §0.1
    /// exception 2): the model interval is `[RequestStarted.at, AssistantMessage.at]`, from
    /// the two event stamps directly — never from `Latency{Request}.ms − Latency{
    /// TimeToFirstToken}.ms`.
    fn close_current_request_on_assistant_message(&mut self, at: Timestamp) {
        let Some(req) = self.current_request.take() else {
            // No open request to close (a resumed session replayed mid-stream, or a
            // malformed log) — an honest no-op, mirroring `trace.ts`'s own defensive shape.
            return;
        };
        let (duration, skew) = clamp_interval(req.started_at, at);
        if skew {
            self.stats.clock_skew = self.stats.clock_skew.saturating_add(1);
        }
        self.stats.llm_ms = self.stats.llm_ms.saturating_add(duration);
        if let Some(first_delta_at) = req.first_delta_at {
            let (decode, skew) = clamp_interval(first_delta_at, at);
            if skew {
                self.stats.clock_skew = self.stats.clock_skew.saturating_add(1);
            }
            self.open_step_decode_ms = Some(decode);
        }
    }

    fn resolve_tool_call(&mut self, call: &ToolCallId, at: Timestamp) {
        let Some(idx) = self.open_tool_calls.iter().position(|e| &e.call == call) else {
            // A result for a call this fold never saw dispatched — the same "declared but
            // never rendered" honesty `trace.ts`'s own `resolveToolCall` establishes.
            return;
        };
        let entry = self.open_tool_calls.remove(idx);
        let (duration, skew) = clamp_interval(entry.start_at, at);
        if skew {
            self.stats.clock_skew = self.stats.clock_skew.saturating_add(1);
        }
        self.stats.tool_sum_ms = self.stats.tool_sum_ms.saturating_add(duration);
        self.add_tool_interval(entry.start_at.0, entry.start_at.0.saturating_add(duration));
    }

    /// The tool-union sweep (§3.2's ruling): merges `[start, end]` into `merged_tool_ranges`,
    /// a sorted list of non-overlapping ranges, and recomputes `tool_union_ms` from that
    /// (small) list — never from every interval this fold has ever seen.
    fn add_tool_interval(&mut self, start: u64, end: u64) {
        let mut new_start = start;
        let mut new_end = end;
        let mut result: Vec<(u64, u64)> = Vec::with_capacity(self.merged_tool_ranges.len() + 1);
        let mut merged_in = false;
        for &(range_start, range_end) in &self.merged_tool_ranges {
            if range_end < new_start {
                result.push((range_start, range_end));
                continue;
            }
            if range_start > new_end {
                if !merged_in {
                    result.push((new_start, new_end));
                    merged_in = true;
                }
                result.push((range_start, range_end));
                continue;
            }
            new_start = new_start.min(range_start);
            new_end = new_end.max(range_end);
        }
        if !merged_in {
            result.push((new_start, new_end));
        }
        self.merged_tool_ranges = result;
        let mut total = 0u64;
        for &(range_start, range_end) in &self.merged_tool_ranges {
            total = total.saturating_add(range_end.saturating_sub(range_start));
        }
        self.stats.tool_union_ms = total;
    }

    // -----------------------------------------------------------------------------------
    // JournalEvent (thirty-eight variants, no wildcard — matching `trace.ts`'s own exhaustive
    // switch so a new variant is a compile error here too, even though `JournalEvent` is not
    // the closed surface CLAUDE.md's rule names). 37 -> 38 (concurrent-turns-plan.md Task 6):
    // `ChildDetached`.
    // -----------------------------------------------------------------------------------

    fn apply_journal(&mut self, journal: &JournalEvent, at: Timestamp) {
        match journal {
            JournalEvent::TurnStarted { .. } => {
                self.open_turn = true;
                self.stats.turns = self.stats.turns.saturating_add(1);
            }
            // Deliberately no-op: `open_turn` stays `true` (§3.3's ruling — see the field's
            // own doc).
            JournalEvent::TurnEnded { .. } => {}
            JournalEvent::StepStarted { .. } => {
                self.open_step = true;
                self.open_step_tokens_output = None;
                self.open_step_decode_ms = None;
                self.stats.steps = self.stats.steps.saturating_add(1);
            }
            JournalEvent::StepEnded { .. } => {
                // §3.3's "two Tokens samples in one step bracket" ruling: pair whatever
                // qualifying decode interval this step produced with the LAST Tokens sample
                // it saw, if both exist.
                if let (Some(decode), Some(output)) =
                    (self.open_step_decode_ms, self.open_step_tokens_output)
                {
                    self.stats.decode_ms = self.stats.decode_ms.saturating_add(decode);
                    self.stats.decode_tokens = self.stats.decode_tokens.saturating_add(output);
                }
                self.open_step = false;
                self.open_step_tokens_output = None;
                self.open_step_decode_ms = None;
            }
            JournalEvent::RequestStarted { .. } => {
                self.current_request = Some(OpenRequest {
                    started_at: at,
                    first_delta_at: None,
                });
            }
            // Never appended in production (§3.3): `AssistantMessage` is the honest
            // terminator this fold uses instead.
            JournalEvent::RequestFinished { .. } => {}
            JournalEvent::RequestFailed { .. } => {
                if let Some(req) = self.current_request.take() {
                    let (_duration, skew) = clamp_interval(req.started_at, at);
                    if skew {
                        self.stats.clock_skew = self.stats.clock_skew.saturating_add(1);
                    }
                    // Excluded from `llm_ms` (§3.2's own row: "excluded from this Σ").
                }
            }
            JournalEvent::StreamDelta { .. } => {
                // The first `StreamDelta` of ANY block kind counts (§3.2's own ruling).
                if let Some(req) = &mut self.current_request
                    && req.first_delta_at.is_none()
                {
                    req.first_delta_at = Some(at);
                }
            }
            JournalEvent::ToolCallDispatched { call, .. } => {
                self.open_tool_calls.push(OpenToolCall {
                    call: call.clone(),
                    start_at: at,
                });
            }
            // A skipped call never dispatched, so it never opened a tool interval — no
            // `tool_sum_ms`/`tool_union_ms` effect, mirroring `trace.ts`'s own
            // `tool_call_skipped` arm (its zero-length span/row carry no stats contribution
            // either).
            JournalEvent::ToolCallSkipped { .. } => {}
            JournalEvent::ToolProgress { .. } => {}
            // Declared in the vocabulary but never constructed by any production path
            // (§0.1 exception 1) — `ToolResult.at − ToolCallDispatched.at` is the substitute
            // this fold actually uses, in `resolve_tool_call` above.
            JournalEvent::ToolCallFinished { .. } => {}
            // `TraceStats` carries no wait-split figure (that is a per-span, timeline-only
            // fact — §3.2's "tool bar wait split" row — and this fold builds no timeline), so
            // an approval's two timestamps have nothing to update here.
            JournalEvent::ApprovalRequested { .. } => {}
            JournalEvent::ApprovalDecided { .. } => {}
            JournalEvent::SteeringEnqueued { .. } => {}
            JournalEvent::SteeringDrained { .. } => {}
            JournalEvent::SteeringDropped { .. } => {}
            JournalEvent::ErrorOccurred { .. } => {}
            JournalEvent::RetryScheduled { .. } => {}
            JournalEvent::RecoveryApplied { .. } => {}
            // The compaction span is a timeline-only fact; this fold has no timeline.
            JournalEvent::CompactionStarted { .. } => {}
            JournalEvent::CompactionCompleted { .. } => {}
            JournalEvent::CompactionRejected { .. } => {}
            JournalEvent::Metric { sample } => self.apply_metric(sample),
            JournalEvent::ChildSpawned { .. } => {}
            JournalEvent::ChildSettled { .. } => {}
            JournalEvent::WorkspaceSnapshotted { .. } => {}
            JournalEvent::TodoUpdated { .. } => {}
            JournalEvent::SkillIndexed { .. } => {}
            JournalEvent::SkillExpanded { .. } => {}
            JournalEvent::McpServerObserved { .. } => {}
            JournalEvent::SessionStarted { .. } => {}
            JournalEvent::SessionEnded { .. } => {}
            JournalEvent::SessionHidden => {}
            // hooks.md §7.3: the TUI renders one hook as one TRANSCRIPT row (`chat.rs`'s own
            // fold), not a `/status` figure — this milestone gives hooks no contribution to
            // any `TraceStats` field, mirroring `web/src/projection/trace.ts`'s identical
            // `hook_invoked`/`hook_settled` no-op arms (commit d7eb7cd). In particular
            // `HookSettled.duration_ms` is NOT folded into `step_ms`/`tool_sum_ms`/
            // `tool_union_ms` or any other figure above — no fabricated number. A future
            // amendment may give a gate hook (one that can Deny/Ask a tool call) a span inside
            // the tool call's own interval, once this fold has a ruling for where that span's
            // boundaries fall relative to `ToolCallDispatched`/`ToolResult`; no such ruling
            // exists yet, so both stay no-ops here rather than guessed at.
            JournalEvent::HookInvoked { .. } => {}
            JournalEvent::HookSettled { .. } => {}
            // permission-modes-plan.md Task 4 (docs/design/permission-modes.md §6.3): a mode
            // change contributes to no `TraceStats` field — it is a log-only bookkeeping event
            // with no timing/latency/tool-count content of its own, the same standing
            // `SessionStarted`/`SessionEnded`/`SessionHidden` above already have. A future pass
            // may want a trace-row affordance for it; no such ruling exists yet, so this stays
            // a no-op rather than a guess.
            JournalEvent::PermissionModeChanged { .. } => {}
            // concurrent-turns-plan.md Task 6 (docs/design/concurrent-turns.md §8.2): a
            // background child's detach moment contributes to no `TraceStats` field — like
            // `ChildSpawned`/`ChildSettled` just above, it carries no timing/latency/tool-count
            // content of its own; a future roster/timeline pass may want a span for it, but no
            // such ruling exists yet, so this stays a no-op rather than a guess.
            JournalEvent::ChildDetached { .. } => {}
        }
    }

    /// `Metric` attribution BY SAMPLE KIND (§3.3's corrected ruling).
    fn apply_metric(&mut self, sample: &MetricSample) {
        match sample {
            MetricSample::Latency { phase, ms } => self.apply_latency(*phase, *ms),
            MetricSample::CachePrefix {
                hit, break_reason, ..
            } => {
                self.pending_cache_prefix = Some(PendingCachePrefix {
                    hit: *hit,
                    break_reason: *break_reason,
                });
            }
            MetricSample::Tokens {
                input,
                output,
                cache_read,
                cache_write,
                ..
            } => self.apply_tokens(*input, *output, *cache_read, *cache_write),
        }
    }

    fn apply_latency(&mut self, phase: LatencyPhase, ms: u64) {
        match phase {
            LatencyPhase::TurnTotal => {
                // Attributed to the innermost OPEN TURN, not a step (§3.3's ruling). This
                // fold carries no per-turn duration field to write into (§4.6's footer has
                // no such figure), so an attributed sample simply changes nothing further —
                // the attribution check itself is the fact worth keeping.
                if !self.open_turn {
                    self.stats.unattributed_metric =
                        self.stats.unattributed_metric.saturating_add(1);
                }
            }
            LatencyPhase::TimeToFirstToken => {
                if !self.open_step {
                    self.stats.unattributed_metric =
                        self.stats.unattributed_metric.saturating_add(1);
                } else {
                    self.stats.ttft_ms = self.stats.ttft_ms.saturating_add(ms);
                    self.stats.ttft_samples = self.stats.ttft_samples.saturating_add(1);
                }
            }
            LatencyPhase::Request => {
                // The STEP figure (§0.1 exception 2), never the model one.
                if !self.open_step {
                    self.stats.unattributed_metric =
                        self.stats.unattributed_metric.saturating_add(1);
                } else {
                    self.stats.step_ms = self.stats.step_ms.saturating_add(ms);
                }
            }
            LatencyPhase::ToolExecution => {
                // Declared in the vocabulary but never constructed by any production path
                // (§3.3's own finding) — counted unattributed rather than silently absorbed.
                self.stats.unattributed_metric = self.stats.unattributed_metric.saturating_add(1);
            }
        }
    }

    /// §3.4's three-state cache derivation, paired with §3.3's session-level `Tokens`
    /// fallback. There is no id on the wire linking a `CachePrefix` sample to the `Tokens`
    /// sample it classifies, so this fold pairs them by co-occurrence: the most recently seen
    /// `CachePrefix`, stashed in `pending_cache_prefix`, is consumed by the next `Tokens`
    /// sample. A `Tokens` sample with no pending `CachePrefix` at all is folded into
    /// `unreported_requests` the same as an explicit `hit:false, break_reason:None` — both
    /// are "the wire said nothing usable", §3.4's own framing of `unreported`.
    fn apply_tokens(&mut self, input: u64, output: u64, cache_read: u64, cache_write: u64) {
        if !self.open_step {
            self.stats.session_level_token_samples =
                self.stats.session_level_token_samples.saturating_add(1);
        } else {
            self.open_step_tokens_output = Some(output);
        }

        let pending = self.pending_cache_prefix.take();
        let denominator = input.saturating_add(cache_read).saturating_add(cache_write);

        match pending {
            None => {
                self.stats.unreported_requests = self.stats.unreported_requests.saturating_add(1);
            }
            Some(p) if !p.hit && p.break_reason.is_none() => {
                self.stats.unreported_requests = self.stats.unreported_requests.saturating_add(1);
            }
            Some(p) => {
                if p.hit {
                    self.stats.cache_read = self.stats.cache_read.saturating_add(cache_read);
                }
                self.stats.cache_denominator =
                    self.stats.cache_denominator.saturating_add(denominator);
                self.stats.cache_reported = true;
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Display half — mirrors `web/src/ui/traceFormat.ts` (`formatDuration`/`formatTokensPerSecond`/
// `formatCacheHitPercent`/`traceStatsLine`), pure, no IO, matching the sentence shape and the
// independent per-group gating figure for figure (observability.md §4.6).
// ---------------------------------------------------------------------------------------

/// Mirrors `ui/toolStats.ts`'s `formatDuration`: `428ms` under a second, `7s` under a minute,
/// `7m08s` under an hour, `1h02m` beyond. Every input here is already non-negative (clamped at
/// the point of accumulation), so — unlike the TS twin — there is no sign case to render.
fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let total_seconds = ms / 1000;
    if total_seconds < 60 {
        return format!("{total_seconds}s");
    }
    let total_minutes = total_seconds / 60;
    let seconds = total_seconds % 60;
    if total_minutes < 60 {
        return format!("{total_minutes}m{seconds:02}s");
    }
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    format!("{hours}h{minutes:02}m")
}

/// Mirrors `ui/traceFormat.ts`'s `formatTokensPerSecond`: one decimal place below ten
/// tokens/second (the extra digit is legible at a glance), a rounded integer at or above it.
fn format_tokens_per_second(tokens_per_second: f64) -> String {
    if !tokens_per_second.is_finite() || tokens_per_second < 0.0 {
        return "0".to_string();
    }
    if tokens_per_second < 10.0 {
        return format!("{tokens_per_second:.1}");
    }
    format!("{}", tokens_per_second.round() as u64)
}

/// Round-half-up at `scale` units, integer-only (`ui/traceFormat.ts`'s own `roundedPercent`,
/// the same "no float anywhere near a threshold" rule `crates/core/src/compaction.rs`'s
/// threshold arithmetic follows). `u128` intermediate so `numerator * scale` cannot overflow
/// for any token count this codebase produces.
fn rounded_percent(numerator: u64, denominator: u64, scale: u64) -> u64 {
    let numerator = numerator as u128;
    let denominator = denominator as u128;
    let scale = scale as u128;
    ((2 * numerator * scale + denominator) / (2 * denominator)) as u64
}

/// Mirrors `ui/traceFormat.ts`'s `formatCacheHitPercent`: `100` only when `cache_read ==
/// denominator`, `0` only when `cache_read == 0`, otherwise the integer percent — escalating
/// to one decimal place when, and only when, the integer would print `100` or `0` for a ratio
/// that is not exactly one or zero (`99.9`, `0.1`). `None` when `denominator` is `0` — nothing
/// to divide by; the caller gates this on `cache_reported` (§3.4), matching the TS twin's own
/// division of labor.
fn format_cache_hit_percent(cache_read: u64, denominator: u64) -> Option<String> {
    if denominator == 0 {
        return None;
    }
    if cache_read == denominator {
        return Some("100".to_string());
    }
    if cache_read == 0 {
        return Some("0".to_string());
    }
    let whole = rounded_percent(cache_read, denominator, 100);
    if whole != 100 && whole != 0 {
        return Some(whole.to_string());
    }
    let tenths = rounded_percent(cache_read, denominator, 1000);
    Some(format!("{}.{}", tenths / 10, tenths % 10))
}

/// Mirrors `ui/heat.ts`'s `formatTokenCount`: plain below 1,000, `k` below 1,000,000, `M`
/// beyond — one decimal place, trimmed when it is exactly `.0` (`1.9M`, not `1.9M` vs `2M`
/// disagreeing with the web twin at the boundary).
fn format_token_count(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    let (value, suffix) = if tokens < 1_000_000 {
        (tokens as f64 / 1_000.0, "k")
    } else {
        (tokens as f64 / 1_000_000.0, "M")
    };
    let formatted = format!("{value:.1}");
    let formatted = formatted.strip_suffix(".0").unwrap_or(&formatted);
    format!("{formatted}{suffix}")
}

/// §4.6's own line, mirrored from `traceStatsLine` (`web/src/ui/traceFormat.ts`) group for
/// group: joined ` | ` between independently-gated groups, ` · ` within one. `None` when every
/// group gates out (Global Constraint 10 / Global Constraint 4's own "`None` is the honest
/// answer, a fabricated number is a claim") — the caller renders that as the honest empty
/// state (observability.md §4.8 state 1's own wording), not this function's job.
///
/// `tokens` is `App::tokens()`'s own `(input, output)` pair, passed in rather than carried on
/// [`TraceStats`] — §3.2's own ruling: "already computed", Global Constraint 10 forbids a
/// second accumulator for the same fact.
pub fn trace_stats_line(stats: &TraceStats, tokens: Option<(u64, u64)>) -> Option<String> {
    let mut groups: Vec<String> = Vec::new();

    if stats.steps > 0 {
        groups.push(format!("{} turns · {} steps", stats.turns, stats.steps));
    }

    let mut durations: Vec<String> = Vec::new();
    if stats.step_ms > 0 {
        durations.push(format!("steps {}", format_duration(stats.step_ms)));
    }
    if stats.llm_ms > 0 {
        durations.push(format!("LLM {}", format_duration(stats.llm_ms)));
    }
    if stats.tool_union_ms > 0 {
        durations.push(format!("tools {}", format_duration(stats.tool_union_ms)));
    }
    if !durations.is_empty() {
        groups.push(durations.join(" · "));
    }

    let mut speed: Vec<String> = Vec::new();
    if let Some(half_up) = stats
        .ttft_ms
        .saturating_add(stats.ttft_samples / 2)
        .checked_div(stats.ttft_samples)
    {
        // Round-half-up integer average (mirrors `Math.round(ttftMs / ttftSamples)`).
        speed.push(format!("first token {} avg", format_duration(half_up)));
    }
    if stats.decode_ms > 0 {
        let tokens_per_second = stats.decode_tokens as f64 / (stats.decode_ms as f64 / 1000.0);
        speed.push(format!(
            "{} tok/s",
            format_tokens_per_second(tokens_per_second)
        ));
    }
    if !speed.is_empty() {
        groups.push(speed.join(" · "));
    }

    if stats.cache_reported
        && let Some(percent) = format_cache_hit_percent(stats.cache_read, stats.cache_denominator)
    {
        groups.push(format!("cache {percent}%"));
    }

    if let Some((input, output)) = tokens
        && (input > 0 || output > 0)
    {
        groups.push(format!(
            "{} in · {} out",
            format_token_count(input),
            format_token_count(output)
        ));
    }

    if groups.is_empty() {
        None
    } else {
        Some(groups.join(" | "))
    }
}

/// observability.md §4.8 state 1's own wording, one register quieter than the ordinary line —
/// the honest empty state when [`trace_stats_line`] returns `None`. `crates/tui/src/
/// screens/session.rs`'s `/status` rendering is the one call site.
pub const NO_TIMING_YET: &str = "no timing yet — run a turn";

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{
        AssistantMessage, ContentBlock, Delta, ErrorClass, HookDecision, HookHandlerId,
        HookOutcome, HookPoint, SessionId, StepId, StopReason, SyntheticReason, ToolOutcome,
        ToolResult, TurnId, TurnTrigger, UserMessage, UserOrigin,
    };

    // -------------------------------------------------------------------------------------
    // Fixture builders — minimal, valid event literals, mirroring `trace.test.ts`'s own style
    // (and, one crate over, `app.rs`'s own test fixtures).
    // -------------------------------------------------------------------------------------

    fn step(turn: u32, s: u32) -> StepId {
        StepId {
            turn: TurnId(turn),
            step: s,
        }
    }

    fn evt(body: EventBody, at_ms: u64) -> Event {
        Event {
            seq: hephaestus_events::Seq(0),
            session: SessionId::new("s1"),
            at: Timestamp(at_ms),
            body,
        }
    }

    fn turn_started(turn: u32, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(turn),
                trigger: TurnTrigger::UserInput,
            }),
            at_ms,
        )
    }

    fn turn_ended(turn: u32, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::TurnEnded {
                turn: TurnId(turn),
                reason: hephaestus_events::TurnEndReason::Completed,
            }),
            at_ms,
        )
    }

    fn step_started(s: StepId, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::StepStarted { step: s }),
            at_ms,
        )
    }

    fn step_ended(s: StepId, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::StepEnded { step: s }),
            at_ms,
        )
    }

    fn request_started(s: StepId, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::RequestStarted {
                step: s,
                model: "m".to_string(),
                prefix_digest: "d".to_string(),
                params_digest: "d".to_string(),
            }),
            at_ms,
        )
    }

    fn request_failed(s: StepId, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::RequestFailed {
                step: s,
                error: hephaestus_events::HarnessError {
                    class: ErrorClass::Timeout,
                    recovery: hephaestus_events::Recovery::Retry,
                    message: "x".to_string(),
                    retry_after_ms: None,
                    source: hephaestus_events::ErrorSource::Harness,
                },
            }),
            at_ms,
        )
    }

    fn stream_delta(s: StepId, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::StreamDelta {
                step: s,
                block: 0,
                delta: Delta::Text {
                    text: "x".to_string(),
                },
            }),
            at_ms,
        )
    }

    fn assistant_message(s: StepId, at_ms: u64) -> Event {
        evt(
            EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step: s,
                content: vec![ContentBlock::Text {
                    text: "hi".to_string(),
                }],
                calls: Vec::new(),
                stop_reason: StopReason::EndTurn,
                source_deltas: Vec::new(),
            })),
            at_ms,
        )
    }

    fn tool_call_dispatched(call: &str, s: StepId, name: &str, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: ToolCallId::new(call),
                step: s,
                slot: 0,
                name: name.to_string(),
                args: serde_json::json!({}),
            }),
            at_ms,
        )
    }

    fn tool_call_skipped(call: &str, s: StepId, reason: SyntheticReason, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::ToolCallSkipped {
                call: ToolCallId::new(call),
                step: s,
                slot: 0,
                reason,
            }),
            at_ms,
        )
    }

    fn tool_result_ok(call: &str, s: StepId, at_ms: u64) -> Event {
        evt(
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new(call),
                step: s,
                slot: 0,
                outcome: ToolOutcome::Ok {
                    content: vec![ContentBlock::Text {
                        text: "ok".to_string(),
                    }],
                },
            })),
            at_ms,
        )
    }

    fn user_message(s: StepId, at_ms: u64) -> Event {
        evt(
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: s,
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::Text {
                    text: "hey".to_string(),
                }],
            })),
            at_ms,
        )
    }

    fn metric_latency(phase: LatencyPhase, ms: u64, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::Metric {
                sample: MetricSample::Latency { phase, ms },
            }),
            at_ms,
        )
    }

    fn metric_tokens(
        input: u64,
        output: u64,
        cache_read: u64,
        cache_write: u64,
        at_ms: u64,
    ) -> Event {
        evt(
            EventBody::Journal(JournalEvent::Metric {
                sample: MetricSample::Tokens {
                    model: "m".to_string(),
                    input,
                    output,
                    cache_read,
                    cache_write,
                },
            }),
            at_ms,
        )
    }

    fn metric_cache_prefix(hit: bool, break_reason: Option<CacheBreakReason>, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::Metric {
                sample: MetricSample::CachePrefix {
                    hit,
                    prefix_digest: "d".to_string(),
                    break_reason,
                },
            }),
            at_ms,
        )
    }

    fn feed(fold: &mut TraceStatsFold, events: &[Event]) {
        for e in events {
            fold.push_event(e);
        }
    }

    fn hook_invoked(turn: u32, point: HookPoint, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::HookInvoked {
                turn: Some(TurnId(turn)),
                point,
                handler: HookHandlerId::new("user:PreToolUse:0:0"),
                matcher: "bash".to_string(),
            }),
            at_ms,
        )
    }

    fn hook_settled(turn: u32, point: HookPoint, duration_ms: u64, at_ms: u64) -> Event {
        evt(
            EventBody::Journal(JournalEvent::HookSettled {
                turn: Some(TurnId(turn)),
                point,
                handler: HookHandlerId::new("user:PreToolUse:0:0"),
                outcome: HookOutcome::Exited { code: 0 },
                decision: HookDecision::NoOpinion,
                exit_code: Some(0),
                stderr_summary: String::new(),
                updated_input_ignored: false,
                duration_ms,
            }),
            at_ms,
        )
    }

    // -------------------------------------------------------------------------------------
    // §3.2's figures, one canned two-turn burst — the same shape as `trace.test.ts`'s "§3.2's
    // fifteen figures" fixture, narrowed to the figures `TraceStats` actually carries.
    // -------------------------------------------------------------------------------------

    fn build_fixture() -> TraceStatsFold {
        let s1 = step(1, 1);
        let s2 = step(2, 1);
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                turn_started(1, 0),
                step_started(s1, 10),
                request_started(s1, 20),
                stream_delta(s1, 30),
                assistant_message(s1, 130),
                metric_cache_prefix(true, None, 131),
                metric_tokens(1000, 50, 200, 0, 132),
                metric_latency(LatencyPhase::TimeToFirstToken, 10, 133),
                metric_latency(LatencyPhase::Request, 140, 134),
                step_ended(s1, 135),
                turn_ended(1, 140),
                metric_latency(LatencyPhase::TurnTotal, 145, 141),
                turn_started(2, 200),
                step_started(s2, 205),
                tool_call_dispatched("c1", s2, "bash", 210),
                tool_call_dispatched("c2", s2, "read", 215),
                tool_result_ok("c1", s2, 260),
                tool_result_ok("c2", s2, 270),
                step_ended(s2, 280),
                turn_ended(2, 285),
                metric_latency(LatencyPhase::TurnTotal, 90, 286),
            ],
        );
        fold
    }

    #[test]
    fn turns() {
        assert_eq!(build_fixture().stats().turns, 2);
    }

    #[test]
    fn steps() {
        assert_eq!(build_fixture().stats().steps, 2);
    }

    #[test]
    fn llm_time() {
        // 130 - 20 = 110.
        assert_eq!(build_fixture().stats().llm_ms, 110);
    }

    #[test]
    fn step_time_never_labelled_llm_and_differs_from_llm_time_on_a_fixture_with_a_tool_call() {
        let stats = build_fixture().stats();
        assert_eq!(stats.step_ms, 140);
        assert_ne!(
            stats.step_ms, stats.llm_ms,
            "the fixture's own tool call makes these differ"
        );
    }

    #[test]
    fn tool_time_the_union_reading() {
        // c1 [210,260], c2 [215,270] overlap -> union = 270 - 210 = 60.
        assert_eq!(build_fixture().stats().tool_union_ms, 60);
    }

    #[test]
    fn ttft_avg() {
        let stats = build_fixture().stats();
        assert_eq!(stats.ttft_ms / stats.ttft_samples, 10);
    }

    #[test]
    fn tok_per_second() {
        let stats = build_fixture().stats();
        // decodeTokens / (decodeMs / 1000) = 50 / (100 / 1000) = 500.
        assert_eq!(
            stats.decode_tokens as f64 / (stats.decode_ms as f64 / 1000.0),
            500.0
        );
    }

    #[test]
    fn cache_hit_percent() {
        let stats = build_fixture().stats();
        assert_eq!(stats.cache_read, 200);
        assert_eq!(stats.cache_denominator, 1200);
    }

    // -------------------------------------------------------------------------------------
    // LLM time excludes a failed request.
    // -------------------------------------------------------------------------------------

    #[test]
    fn llm_time_excludes_a_failed_request() {
        let s = step(1, 1);
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                step_started(s, 0),
                request_started(s, 0),
                request_failed(s, 10),
            ],
        );
        assert_eq!(fold.stats().llm_ms, 0);
    }

    // -------------------------------------------------------------------------------------
    // Tool time: union vs sum.
    // -------------------------------------------------------------------------------------

    #[test]
    fn tool_union_strictly_less_than_sum_for_overlapping_calls() {
        let s = step(1, 1);
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                tool_call_dispatched("c1", s, "bash", 0),
                tool_call_dispatched("c2", s, "bash", 50),
                tool_result_ok("c1", s, 100),
                tool_result_ok("c2", s, 150),
            ],
        );
        let stats = fold.stats();
        assert_eq!(stats.tool_union_ms, 150); // [0,100] union [50,150] = [0,150]
        assert_eq!(stats.tool_sum_ms, 200); // 100 + 100
        assert!(stats.tool_union_ms < stats.tool_sum_ms);
    }

    #[test]
    fn tool_union_equals_sum_for_sequential_calls() {
        let s = step(1, 1);
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                tool_call_dispatched("c3", s, "bash", 0),
                tool_result_ok("c3", s, 50),
                tool_call_dispatched("c4", s, "bash", 60),
                tool_result_ok("c4", s, 100),
            ],
        );
        let stats = fold.stats();
        assert_eq!(stats.tool_union_ms, 90); // 50 + 40
        assert_eq!(stats.tool_sum_ms, 90);
        assert_eq!(stats.tool_union_ms, stats.tool_sum_ms);
    }

    #[test]
    fn a_skipped_call_contributes_no_tool_time() {
        let s = step(1, 1);
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[tool_call_skipped("c1", s, SyntheticReason::Denied, 0)],
        );
        let stats = fold.stats();
        assert_eq!(stats.tool_sum_ms, 0);
        assert_eq!(stats.tool_union_ms, 0);
    }

    // -------------------------------------------------------------------------------------
    // The cache three-state (§3.4).
    // -------------------------------------------------------------------------------------

    #[test]
    fn cache_a_hit_bearing_session() {
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                metric_cache_prefix(true, None, 0),
                metric_tokens(100, 10, 50, 0, 1),
            ],
        );
        let stats = fold.stats();
        assert!(stats.cache_reported);
        assert_eq!(stats.cache_read, 50);
        assert_eq!(stats.cache_denominator, 150);
        assert_eq!(stats.unreported_requests, 0);
    }

    #[test]
    fn cache_an_all_attributed_miss_session() {
        // `hit: false` with a real `break_reason` -- a real, attributed miss (§3.4's table),
        // distinct from `unreported` (`hit: false, break_reason: None`, tested separately
        // below).
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                metric_cache_prefix(false, Some(CacheBreakReason::FirstRequest), 0),
                metric_tokens(100, 10, 0, 0, 1),
            ],
        );
        let stats = fold.stats();
        assert!(stats.cache_reported);
        assert_eq!(stats.cache_read, 0);
        assert_eq!(stats.cache_denominator, 100);
    }

    #[test]
    fn cache_an_all_unreported_session_reads_not_reported() {
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                metric_cache_prefix(false, None, 0),
                metric_tokens(100, 10, 0, 0, 1),
            ],
        );
        let stats = fold.stats();
        assert!(!stats.cache_reported);
        assert_eq!(stats.unreported_requests, 1);
        assert_eq!(stats.cache_denominator, 0);
    }

    #[test]
    fn cache_no_tokens_samples_at_all_reads_not_reported() {
        let fold = TraceStatsFold::default();
        assert!(!fold.stats().cache_reported);
    }

    #[test]
    fn cache_a_mixed_session_yields_a_percent_plus_a_nonzero_unreported_count() {
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                metric_cache_prefix(true, None, 0),
                metric_tokens(100, 10, 50, 0, 1), // hit
                metric_cache_prefix(false, None, 2),
                metric_tokens(100, 10, 0, 0, 3), // unreported
            ],
        );
        let stats = fold.stats();
        assert!(stats.cache_reported);
        assert_eq!(stats.cache_read, 50);
        assert_eq!(stats.cache_denominator, 150);
        assert_eq!(stats.unreported_requests, 1);
    }

    // -------------------------------------------------------------------------------------
    // Attribution by kind (§3.3's ruling): tokens by attribution rule — TurnTotal -> the open
    // turn, a session-level Tokens sample (no step open) -> session, never positional.
    // -------------------------------------------------------------------------------------

    #[test]
    fn turn_total_after_turn_ended_is_attributed_and_unattributed_metric_stays_zero() {
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                turn_started(1, 0),
                turn_ended(1, 10),
                metric_latency(LatencyPhase::TurnTotal, 42, 11),
            ],
        );
        assert_eq!(fold.stats().unattributed_metric, 0);
    }

    #[test]
    fn a_tokens_sample_before_any_step_started_lands_at_session_level() {
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                turn_started(1, 0),
                metric_cache_prefix(false, None, 1),
                metric_tokens(100, 10, 0, 0, 2),
            ],
        );
        let stats = fold.stats();
        assert_eq!(stats.session_level_token_samples, 1);
        assert_eq!(stats.decode_ms, 0); // excluded from tok/s
    }

    #[test]
    fn a_tokens_sample_with_no_turn_open_at_all_does_the_same() {
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                metric_cache_prefix(false, None, 0),
                metric_tokens(100, 10, 0, 0, 1),
            ],
        );
        assert_eq!(fold.stats().session_level_token_samples, 1);
    }

    #[test]
    fn two_tokens_samples_in_one_step_bracket_tok_per_second_uses_the_last_one() {
        let s = step(1, 1);
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                step_started(s, 0),
                request_started(s, 0),
                request_failed(s, 5), // ContextOverflow -> Recovery::Compress
                metric_cache_prefix(false, None, 6),
                metric_tokens(500, 30, 0, 0, 7), // the summarizer's own usage
                request_started(s, 8),
                stream_delta(s, 9),
                assistant_message(s, 100),
                metric_cache_prefix(true, None, 101),
                metric_tokens(10, 20, 5, 0, 102), // the retried request's own usage
                step_ended(s, 103),
            ],
        );
        let stats = fold.stats();
        // tok/s pairs with the LAST Tokens sample (output 20), not the summarizer's (output 30).
        assert_eq!(stats.decode_tokens, 20);
        assert_eq!(stats.decode_ms, 91); // AssistantMessage.at(100) - firstDelta.at(9)
        assert_eq!(stats.unreported_requests, 1);
        assert_eq!(stats.cache_read, 5);
    }

    #[test]
    fn negative_a_request_latency_with_no_open_step_increments_unattributed_and_changes_no_figure()
    {
        let mut fold = TraceStatsFold::default();
        feed(&mut fold, &[metric_latency(LatencyPhase::Request, 999, 0)]);
        let stats = fold.stats();
        assert_eq!(stats.unattributed_metric, 1);
        assert_eq!(stats.step_ms, 0);
    }

    // -------------------------------------------------------------------------------------
    // A non-monotonic clock (§4.8 state 5): clamped to zero width, counted, named.
    // -------------------------------------------------------------------------------------

    #[test]
    fn backwards_clock_clamps_a_model_interval_to_zero_and_counts_clock_skew() {
        let s = step(1, 1);
        let mut fold = TraceStatsFold::default();
        // AssistantMessage.at < RequestStarted.at.
        feed(
            &mut fold,
            &[
                step_started(s, 100),
                request_started(s, 100),
                assistant_message(s, 50),
            ],
        );
        let stats = fold.stats();
        assert_eq!(stats.llm_ms, 0);
        assert!(stats.clock_skew >= 1);
    }

    #[test]
    fn backwards_clock_clamps_a_tool_interval_to_zero_and_counts_clock_skew() {
        let s = step(1, 1);
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                tool_call_dispatched("c1", s, "bash", 100),
                tool_result_ok("c1", s, 50),
            ],
        );
        let stats = fold.stats();
        assert_eq!(stats.tool_sum_ms, 0);
        assert!(stats.clock_skew >= 1);
    }

    // -------------------------------------------------------------------------------------
    // An in-flight request (§4.8 state 4): contributes to no footer figure until it closes.
    // -------------------------------------------------------------------------------------

    #[test]
    fn an_in_flight_request_contributes_to_no_figure_until_it_closes() {
        let s = step(1, 1);
        let mut fold = TraceStatsFold::default();
        feed(
            &mut fold,
            &[
                step_started(s, 0),
                request_started(s, 0),
                stream_delta(s, 5),
            ],
        );
        let stats = fold.stats();
        assert_eq!(stats.llm_ms, 0);
        assert_eq!(stats.ttft_samples, 0);
    }

    // -------------------------------------------------------------------------------------
    // The three "not reported" states of `trace_stats_line` (§4.6/§4.8), independently gated
    // exactly the way `traceStatsLine`'s own gated-group table is.
    // -------------------------------------------------------------------------------------

    #[test]
    fn not_reported_1_no_metrics_at_all_yields_no_line() {
        assert_eq!(trace_stats_line(&TraceStats::default(), None), None);
    }

    #[test]
    fn not_reported_2_cache_omitted_when_not_reported() {
        let stats = TraceStats {
            steps: 1,
            step_ms: 1000,
            cache_reported: false,
            cache_read: 0,
            cache_denominator: 0,
            ..TraceStats::default()
        };
        let line = trace_stats_line(&stats, None).expect("steps alone still renders a line");
        assert!(!line.contains("cache"), "{line}");
    }

    #[test]
    fn not_reported_3_speed_group_omitted_when_no_streaming_samples() {
        let stats = TraceStats {
            steps: 1,
            step_ms: 1000,
            ..TraceStats::default()
        };
        let line = trace_stats_line(&stats, None).expect("steps alone still renders a line");
        assert!(!line.contains("tok/s"), "{line}");
        assert!(!line.contains("first token"), "{line}");
    }

    // -------------------------------------------------------------------------------------
    // §4.6's own worked example, the same numbers `traceFormat.test.ts` uses, ported.
    // -------------------------------------------------------------------------------------

    #[test]
    fn worked_example_line_matches_the_web_twins_own_numbers() {
        let stats = TraceStats {
            turns: 3,
            steps: 34,
            step_ms: 428_000,
            llm_ms: 314_000,
            tool_union_ms: 57_600,
            ttft_ms: 2900,
            ttft_samples: 1,
            decode_ms: 10_000,
            decode_tokens: 910,
            cache_reported: true,
            cache_read: 97,
            cache_denominator: 100,
            ..TraceStats::default()
        };
        let line = trace_stats_line(&stats, Some((1_900_000, 42_100))).unwrap();
        assert_eq!(
            line,
            "3 turns · 34 steps | steps 7m08s · LLM 5m14s · tools 57s | first token 2s avg · 91 tok/s | cache 97% | 1.9M in · 42.1k out"
        );
    }

    #[test]
    fn user_message_marker_is_a_no_op_for_stats() {
        let s = step(1, 1);
        let mut fold = TraceStatsFold::default();
        feed(&mut fold, &[user_message(s, 0)]);
        assert_eq!(fold.stats(), TraceStats::default());
    }

    // -------------------------------------------------------------------------------------
    // hooks.md §7.3: `HookInvoked`/`HookSettled` contribute nothing to any `TraceStats`
    // figure — mirroring `web/src/projection/trace.ts`'s identical no-op arms (commit
    // d7eb7cd). A `PreToolUse`/`PostToolUse` pair wrapped around an ordinary tool call,
    // `HookSettled.duration_ms` included, must leave every figure — `tool_sum_ms` and
    // `tool_union_ms` above all, since those are the two a careless fold could double-count
    // a hook's own wall-clock time into — identical to the hook-free sequence.
    // -------------------------------------------------------------------------------------

    #[test]
    fn hook_invoked_and_settled_around_a_tool_call_do_not_change_trace_stats() {
        let s = step(1, 1);

        let without_hooks = [
            turn_started(1, 0),
            step_started(s, 10),
            tool_call_dispatched("c1", s, "bash", 20),
            tool_result_ok("c1", s, 60),
            step_ended(s, 70),
            turn_ended(1, 80),
        ];
        let mut fold_without_hooks = TraceStatsFold::default();
        feed(&mut fold_without_hooks, &without_hooks);

        let with_hooks = [
            turn_started(1, 0),
            step_started(s, 10),
            hook_invoked(1, HookPoint::PreToolUse, 15),
            hook_settled(1, HookPoint::PreToolUse, 3, 18),
            tool_call_dispatched("c1", s, "bash", 20),
            tool_result_ok("c1", s, 60),
            hook_invoked(1, HookPoint::PostToolUse, 61),
            hook_settled(1, HookPoint::PostToolUse, 5, 63),
            step_ended(s, 70),
            turn_ended(1, 80),
        ];
        let mut fold_with_hooks = TraceStatsFold::default();
        feed(&mut fold_with_hooks, &with_hooks);

        assert_eq!(fold_with_hooks.stats(), fold_without_hooks.stats());
    }
}
