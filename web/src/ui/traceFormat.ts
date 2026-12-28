// The Trace view's display half (observability-plan.md Task 2; observability.md §4.6): turning
// `TraceStats` numbers into the sentences the footer prints. Lives in `ui/`, not `projection/`,
// for `ui/toolStats.ts`'s own stated reason: "turning a millisecond count into `2m21s` is a
// display concern, not a fact about the log." Pure -- no React, no DOM, no IO -- and tested
// directly, the same split `ui/heat.ts` and `ui/Composer.tsx`'s `decideEnterAction` already use.
//
// REUSE, NOT REINVENTION (Global Constraint 10, observability-plan.md's own citation): this file
// CALLS `formatDuration` (`ui/toolStats.ts`) and `formatTokenCount` (`ui/heat.ts`); it defines
// neither. It defines exactly three things those two do not already cover: the tok/s formatter,
// the anti-rounding-lie cache percent, and the grouped, independently-gated stats LINE that
// composes all of the above.
import type { TraceStats } from "../projection/trace";
import { formatTokenCount } from "./heat";
import { formatDuration } from "./toolStats";

// ---------------------------------------------------------------------------------------
// formatTokensPerSecond
// ---------------------------------------------------------------------------------------

/** `91` at or above ten tokens/second, `9.4` below it -- one decimal place only where the extra
 * digit is actually legible at a glance, never at three-digit speeds.
 *
 * PROVENANCE: deepseek-harness's own tok/s readout (observability.md §2.4/§3.2's tok/s row) --
 * the corpus's only harness with a per-step timing view at all, adopted verbatim for the same
 * reason its layout constants are (§4.3's own citation): it is the difference between a figure
 * that reads and one that does not. */
export function formatTokensPerSecond(tokensPerSecond: number): string {
  if (!Number.isFinite(tokensPerSecond) || tokensPerSecond < 0) {
    return "0";
  }
  if (tokensPerSecond < 10) {
    return tokensPerSecond.toFixed(1);
  }
  return String(Math.round(tokensPerSecond));
}

// ---------------------------------------------------------------------------------------
// formatCacheHitPercent -- the anti-rounding-lie percent (§4.6, deepseek's own mechanism,
// adopted whole and extended to both boundaries).
// ---------------------------------------------------------------------------------------

/** Round-half-up at `scale` units (100 for a whole percent, 1000 for one decimal place) using
 * only integer multiplication and `Math.floor` -- no float ever stands in a comparison against
 * the `100`/`0` boundary this function exists to protect, the same reason
 * `crates/core/src/compaction.rs`'s own threshold arithmetic is `u64`, cited by
 * observability.md §4.6 itself. Every value here (`cacheRead`, `denominator`, token counts) is a
 * non-negative integer already, so this stays exact for every input this codebase can produce
 * (well under `Number.MAX_SAFE_INTEGER`). */
function roundedPercent(numerator: number, denominator: number, scale: number): number {
  return Math.floor((2 * numerator * scale + denominator) / (2 * denominator));
}

/** `100` only when `cacheRead === denominator`; `0` only when `cacheRead === 0`; otherwise the
 * integer percent, escalating to one decimal place when — and only when — the integer would
 * print `100` or `0` for a ratio that is not exactly one or zero (`99.7`, `0.4`). `null` when
 * `denominator` is not positive (nothing to divide by) -- the caller gates this on §3.4's
 * `cacheReported` fact rather than relying on this return alone, but a defensive `null` here is
 * cheaper than a `NaN` reaching a render surface. */
export function formatCacheHitPercent(cacheRead: number, denominator: number): string | null {
  if (!(denominator > 0) || cacheRead < 0) {
    return null;
  }
  if (cacheRead === denominator) {
    return "100";
  }
  if (cacheRead === 0) {
    return "0";
  }
  const whole = roundedPercent(cacheRead, denominator, 100);
  if (whole !== 100 && whole !== 0) {
    return String(whole);
  }
  const tenths = roundedPercent(cacheRead, denominator, 1000);
  return (tenths / 10).toFixed(1);
}

// ---------------------------------------------------------------------------------------
// traceStatsLine -- the grouped, independently-gated footer line (§4.6's own table).
// ---------------------------------------------------------------------------------------

/** The token totals the tokens group needs -- `AppState.tokens`'s own shape
 * (`runtime/reducer.ts`), the running fold `HeatInput`'s `tokenReadout` already reads. Passed in
 * rather than carried on `TraceStats`, because §3.2's own derivation table calls `input tok`/
 * `output tok` "already computed" and Global Constraint 10 forbids a second accumulator for the
 * same fact. `null` before the first sample -- the reducer's own honest absence, not a fabricated
 * `0`. */
export interface TraceTokenTotals {
  readonly input: number;
  readonly output: number;
}

/** §4.6's own line, joined ` | ` between the five independently-gated groups (` · ` within one).
 * `null` when every group gates out (deepseek's `if (groups.length === 0) return null`, Global
 * Constraint 10's own "`null` is the honest answer, `0` is a claim").
 *
 * The durations group prints up to THREE figures, not two: `steps {stepMs}` (§3.2's step-time
 * row -- the whole step, tools and approvals and hooks included) and `LLM {llmMs}` (the model
 * interval only) are two DIFFERENT measurements with two different names (§0.1 exception 2 is
 * the defect a merged or mislabelled pair would repeat), and `tools {toolUnionMs}` is the third.
 * Each of the three is gated on its own `> 0`, independently. */
export function traceStatsLine(stats: TraceStats, tokens: TraceTokenTotals | null): string | null {
  const groups: string[] = [];

  if (stats.steps > 0) {
    groups.push(`${stats.turns} turns · ${stats.steps} steps`);
  }

  const durations: string[] = [];
  if (stats.stepMs > 0) {
    durations.push(`steps ${formatDuration(stats.stepMs)}`);
  }
  if (stats.llmMs > 0) {
    durations.push(`LLM ${formatDuration(stats.llmMs)}`);
  }
  if (stats.approvalMs > 0) {
    durations.push(`approval ${formatDuration(stats.approvalMs)}`);
  }
  if (stats.toolUnionMs > 0) {
    durations.push(`tools ${formatDuration(stats.toolUnionMs)}`);
  }
  if (durations.length > 0) {
    groups.push(durations.join(" · "));
  }

  const speed: string[] = [];
  if (stats.ttftSamples > 0) {
    speed.push(`first token ${formatDuration(Math.round(stats.ttftMs / stats.ttftSamples))} avg`);
  }
  if (stats.decodeMs > 0) {
    speed.push(`${formatTokensPerSecond(stats.decodeTokens / (stats.decodeMs / 1000))} tok/s`);
  }
  if (speed.length > 0) {
    groups.push(speed.join(" · "));
  }

  if (stats.cacheReported) {
    const percent = formatCacheHitPercent(stats.cacheRead, stats.cacheDenominator);
    if (percent !== null) {
      groups.push(`cache ${percent}%`);
    }
  }

  if (tokens !== null && (tokens.input > 0 || tokens.output > 0)) {
    groups.push(`${formatTokenCount(tokens.input)} in · ${formatTokenCount(tokens.output)} out`);
  }

  return groups.length > 0 ? groups.join(" | ") : null;
}

// ---------------------------------------------------------------------------------------
// traceFigureProvenance -- the hover sentence (§4.6's last paragraph).
// ---------------------------------------------------------------------------------------

// ---------------------------------------------------------------------------------------
// traceClockSkewSentence -- §4.8 state 5's own sentence (Tasks 3-4's recorded gap: TraceStats
// accumulates `TraceStats.clockSkew` in `projection/trace.ts`, but nothing in `ui/` ever turned
// the count into words, so `TraceStats.tsx` rendered nothing for it). A sibling to
// `traceFigureProvenance` rather than a tenth member of its switch -- `TraceFigure`'s own
// closed set is asserted literally by this file's own test
// (`traceFormat.test.ts`'s "every figure's sentence ends with the exact provenance phrase"), and
// this sentence is not one of `traceStatsLine`'s five independently-gated GROUPS: it is a fact
// about the FOLD itself (a clamped, non-monotonic interval), not a measured duration/count/rate,
// so it earns its own function rather than a bent-to-fit tenth figure.
//
// PROVENANCE: observability.md §4.8 state 5, verbatim -- "the strip's footer reads `2 intervals
// excluded — clock went backwards`". `Timestamp` is wall-clock (events-crate.md §5.1) and
// authority for nothing; `formatDuration`'s own doc already refuses to hide a negative duration
// ("if that is ever observed, the honest bug is upstream in the timestamps") -- this is that
// same policy one level up, for the COUNT rather than any one duration.
// ---------------------------------------------------------------------------------------

/** `null` when `TraceStats.clockSkew` is `0` -- nothing to report (Global Constraint 10's own
 * "null is the honest answer, 0 is a claim," restated for this figure); otherwise §4.8 state 5's
 * sentence, correctly pluralized at exactly one interval. */
export function traceClockSkewSentence(stats: TraceStats): string | null {
  if (stats.clockSkew === 0) {
    return null;
  }
  return `${stats.clockSkew} interval${stats.clockSkew === 1 ? "" : "s"} excluded — clock went backwards`;
}

/** Every figure `traceStatsLine` can print, naming which hover sentence
 * {@link traceFigureProvenance} builds -- a closed, client-invented set (Constraint 6's "no
 * census" branch: nothing on the wire enumerates footer figures). */
export type TraceFigure = "turns" | "steps" | "stepMs" | "llmMs" | "toolUnionMs" | "approvalMs" | "ttft" | "tokPerSec" | "cache" | "tokens";

/** One honest sentence per figure -- the sample count, the exclusions THIS FILE CAN ACTUALLY
 * NAME from `TraceStats`'s own fields (never a fabricated exclusion count `TraceStats` does not
 * carry), and observability.md §4.6's own closing phrase, verbatim, so every figure's provenance
 * reads the same way: "measured by the harness, from the event log". */
export function traceFigureProvenance(figure: TraceFigure, stats: TraceStats): string {
  switch (figure) {
    case "turns":
      return `${stats.turns} turn${stats.turns === 1 ? "" : "s"} — measured by the harness, from the event log`;
    case "steps":
      return `${stats.steps} step${stats.steps === 1 ? "" : "s"}, every one that started counted, including any that failed or were cut short — measured by the harness, from the event log`;
    case "stepMs":
      return `the whole step across ${stats.steps} step${stats.steps === 1 ? "" : "s"} — tools, approvals and hooks included — measured by the harness, from the event log`;
    case "llmMs":
      return `the model interval only, summed across every request that completed — measured by the harness, from the event log`;
    case "approvalMs":
      return "time waiting for approval decisions, excluded from tool time — measured by the harness, from the event log";
    case "toolUnionMs":
      return `the union of tool execution intervals, excluding approvals (${formatDuration(stats.toolSumMs)} summed across concurrent calls, ${formatDuration(stats.toolUnionMs)} of actual elapsed time) — measured by the harness, from the event log`;
    case "ttft":
      return `${stats.ttftSamples} request${stats.ttftSamples === 1 ? "" : "s"} that streamed a first token — measured by the harness, from the event log`;
    case "tokPerSec":
      return `output tokens over decode time only, from ${stats.decodeTokens} decoded token${stats.decodeTokens === 1 ? "" : "s"} — measured by the harness, from the event log`;
    case "cache":
      return stats.unreportedRequests > 0
        ? `${stats.unreportedRequests} request${stats.unreportedRequests === 1 ? "" : "s"} excluded — the provider reported no usage — measured by the harness, from the event log`
        : `measured by the harness, from the event log`;
    case "tokens":
      return stats.sessionLevelTokenSamples > 0
        ? `includes ${stats.sessionLevelTokenSamples} summarizer request${stats.sessionLevelTokenSamples === 1 ? "" : "s"} — measured by the harness, from the event log`
        : `measured by the harness, from the event log`;
  }
}
