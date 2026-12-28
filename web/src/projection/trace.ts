// The trace projection (observability-plan.md Task 1; observability.md §3.2, §3.3, §3.4, §5):
// a SECOND, INDEPENDENT fold over the raw event stream, beside `chat.ts`, answering a different
// question over the same log -- timing, not prose. Modelled on `ChatLog`'s own shape and
// lifecycle (one mutator, `pushEvent`, in-place mutation of this class's own arrays, no
// knowledge of React, the store, or a session id), but `TraceLog` folds `Event` directly rather
// than consuming `ChatLog`'s output -- the two projections are independent readers of one
// stream, not a pipeline (observability.md §1.3's own correction).
//
// Pure, no React, no DOM, no IO, no timer (Global Constraint 14's `projection/` row;
// observability-plan.md Global Constraint 3). Imports only `wire/` types and its sibling
// `projection/tools.ts` and `projection/sanitize.ts` -- same-layer imports, `WEB_LAYERS`'s own
// rule (`scripts/check_boundaries.py`).
//
// ROW TEXT AND THE SEARCH INDEX ARE BUILT HERE, NOT IN `ui/` (observability.md §1.3's ruling,
// observability-plan.md Task 1's own text): `ui/` may import `projection/` for TYPES only
// (Constraint 14's table), so `argsSummary`/`truncateSummary`/`previewOf`/`sanitize` -- all VALUE
// imports -- run in this file, and `rows()`/`search()` hand `ui/traceRows.ts` (Task 4) already-
// sanitized, already-truncated strings to render, never raw wire text.
//
// THE SIX MECHANISMS (observability.md §3.2/§3.3, this plan's Task 1 header) this fold gets
// right, each with its own inline comment at the point it is decided:
//   1. Metric attribution by SAMPLE KIND, not position (`applyLatency`/`applyTokens`).
//   2. The model interval is `[RequestStarted.at, AssistantMessage.at]`, NOT
//      `Latency{Request}.ms` (`closeCurrentRequestOnAssistantMessage`) -- `Latency{Request}` is
//      kept as the STEP figure (`stats0.stepMs`), under a name that says so.
//   3. Two `Tokens` samples in one step bracket (reactive compaction): tok/s takes the LAST one
//      before `StepEnded` (`openStepTokens`'s overwrite semantics); both are cache-classified.
//   4. The cache three-state (`applyTokens`'s CachePrefix pairing).
//   5. `toolUnionMs` is a real interval union (`addToolInterval`), `toolSumMs` a plain sum, kept
//      side by side.
//   6. Every duration is clamped at zero and counted, never negative (`clampNonNegative`).
import type { ApprovalId } from "../wire/generated/ApprovalId";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import { setupLabel } from "./setup";
import { isThinkingCompatibility } from "./recovery";
import { processFailed, processText, toolTiming, type ToolTiming } from "./toolExecution";
import { assertNever } from "../wire/assertNever";
import { census } from "../wire/census";
import { JOURNAL_KINDS } from "../wire/generated/kinds";
import type { CacheBreakReason } from "../wire/generated/CacheBreakReason";
import type { Event } from "../wire/generated/Event";
import type { RequestMarker } from "./requestContext";
import type { JournalEvent } from "../wire/generated/JournalEvent";
import type { LatencyPhase } from "../wire/generated/LatencyPhase";
import type { MetricSample } from "../wire/generated/MetricSample";
import type { Seq } from "../wire/generated/Seq";
import type { ShadowCause } from "../wire/generated/ShadowCause";
import type { StepId } from "../wire/generated/StepId";
import type { SurfaceEvent } from "../wire/generated/SurfaceEvent";
import type { SyntheticReason } from "../wire/generated/SyntheticReason";
import type { Timestamp } from "../wire/generated/Timestamp";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import type { TurnEndReason } from "../wire/generated/TurnEndReason";
import type { TurnId } from "../wire/generated/TurnId";
import type { TurnTrigger } from "../wire/generated/TurnTrigger";
import type { UserOrigin } from "../wire/generated/UserOrigin";
import { type Sanitized, sanitize } from "./sanitize";
import { argsSummary, previewOf, textOf, truncateSummary } from "./tools";

// ---------------------------------------------------------------------------------------
// The exported surface (observability.md §5, verbatim names): TraceLog, TraceAxis, TraceStats,
// TraceTurn, TraceStep, TraceRow, TraceSpan, TraceTimeline.
// ---------------------------------------------------------------------------------------

export type TraceAxis = "time" | "sequence";

/** §5's own field list, verbatim, plus doc comments naming each figure's §3.2 row. All-numeric
 * except `cacheReported` -- Global Constraint 4 (no fabricated number): every count here is a
 * REAL accumulated fact, never derived by re-scanning the log at read time (the incremental-fold
 * discipline observability-plan.md's Global Constraints require). Deliberately does NOT carry
 * `input`/`output` token totals: §3.2's own derivation table calls those "already computed" --
 * `AppState.tokens`, `runtime/reducer.ts`'s existing fold -- and reusing it rather than building
 * a second accumulator is Global Constraint 10 ("reuse before adding"). */
export interface TraceStats {
  readonly turns: number;
  readonly steps: number;
  /** §3.2 "step time": `Σ Metric{Latency{Request}}.ms` -- the WHOLE step, tools/approvals/hooks
   * included (§0.1 exception 2). Never labelled "LLM". */
  readonly stepMs: number;
  /** §3.2 "LLM time": `Σ [RequestStarted.at, AssistantMessage.at]`, excluding failed requests. */
  readonly llmMs: number;
  /** Union of measured tool execution intervals. Approval is independent. */
  readonly toolUnionMs: number;
  /** The same intervals, plain-summed -- the hover reading, "summed across concurrent calls". */
  readonly toolSumMs: number;
  readonly approvalMs: number;
  /** `Σ Metric{Latency{TimeToFirstToken}}.ms`, over requests that streamed. */
  readonly ttftMs: number;
  readonly ttftSamples: number;
  /** `Σ (AssistantMessage.at − first StreamDelta{step}.at)` for qualifying requests only. */
  readonly decodeMs: number;
  /** `Σ output` for the SAME qualifying requests -- tok/s's numerator. */
  readonly decodeTokens: number;
  /** `Σ cache_read` over `Tokens` samples classified `hit` by their paired `CachePrefix`. */
  readonly cacheRead: number;
  /** `Σ (input + cache_read + cache_write)` over `Tokens` samples classified `hit` OR
   * attributed-miss (never `unreported`). */
  readonly cacheDenominator: number;
  /** `false` when no `Tokens` sample was ever classified `hit`/attributed-miss -- §3.4's "not
   * reported" state. Never inferred from `cacheDenominator === 0` alone at the call site;
   * carried as its own fact so a caller never has to reconstruct the honesty rule. */
  readonly cacheReported: boolean;
  /** Count of `Tokens` samples whose paired `CachePrefix` was `hit:false, break_reason:null`
   * (§3.4's `unreported` state) -- carried whether or not the session `cacheReported` overall. */
  readonly unreportedRequests: number;
  /** `Tokens` samples attributed to SESSION level (no step open) -- preventive/manual
   * compaction's summarizer usage (§3.3's ruling). Counted toward `cacheRead`/`cacheDenominator`
   * above and excluded from tok/s; this is what lets the token hover say "includes N summarizer
   * requests". */
  readonly sessionLevelTokenSamples: number;
  /** Every clamped-to-zero negative interval this fold has seen, of any kind (§4.8 state 5,
   * Global Constraint 12) -- a single shared counter, not one per figure, matching the honesty
   * rule's own framing ("a duration that comes out negative is clamped, counted and named"). */
  readonly clockSkew: number;
  /** A `Latency` sample this fold could not place in any bracket the ruling names (§3.3's
   * corrected ruling) -- genuinely unplaceable, not merely rare. No production path is known to
   * produce one; a non-zero count is itself the finding. */
  readonly unattributedMetric: number;
}

/** §3.2's "turn duration" row, one record per `TurnStarted`. `durationMs` is `Metric{Latency{
 * TurnTotal}}.ms`, attributed to the innermost OPEN turn per §3.3's ruling (the bracket runs
 * `TurnStarted` … the next `TurnStarted` or the end of the log, NOT `TurnEnded` -- `core` appends
 * `TurnTotal` after `TurnEnded` on every turn) -- `null` until that metric lands, never a
 * `TurnEnded.at − TurnStarted.at` substitute (§3.2's own row: both are available and the
 * projection is not asked to average or prefer one over the measured figure). */
export interface TraceTurn {
  readonly turn: TurnId;
  readonly trigger: TurnTrigger;
  readonly startSeq: Seq;
  readonly startAt: Timestamp;
  /** `null` while the turn is still open. */
  readonly endReason: TurnEndReason | null;
  /** `null` until `Metric{Latency{TurnTotal}}` lands for this turn. */
  readonly durationMs: number | null;
}

export interface TraceStep {
  readonly step: StepId;
  readonly startSeq: Seq;
  readonly startAt: Timestamp;
  readonly ended: boolean;
}

/** The step list's five row kinds (observability.md §4.4's table), a closed set dispatched by
 * `ui/traceRows.ts` (Task 4) through a total `Record<TraceRow["kind"], …>` -- Constraint 6: this
 * is a CLIENT-INVENTED union, so that record gets no `kinds.ts` census, only the `tsc`
 * exhaustiveness the record itself provides. Every free-text field is ALREADY `Sanitized` and
 * ALREADY bounded by `truncateSummary`'s budget (Constraint 10: the same 60-character budget
 * every other card uses, not a second one) -- `ui/` renders these strings, it never builds or
 * escapes them (§1.3's ruling, this file's own header). */
export type TraceRow =
  | { readonly kind: "recovery"; readonly seq: Seq; readonly turn: TurnId | null; readonly detail: Sanitized }
  | { readonly kind: "compatibility"; readonly seq: Seq; readonly turn: TurnId | null; readonly detail: Sanitized }
  | { readonly kind: "input"; readonly seq: Seq; readonly turn: TurnId; readonly step: StepId; readonly origin: UserOrigin; readonly text: Sanitized; readonly setup?: { readonly label: string; readonly body: Sanitized } }
  /** `text` is `null` only when the reply carried no thinking/text at all (a call-only message)
   * -- honestly absent, never an empty string standing in for "(tool call only)": that sentence
   * is `ui/traceRows.ts`'s presentation decision for a `null` cell (§4.4), not a fact this file
   * fabricates. */
  | { readonly kind: "assistant"; readonly seq: Seq; readonly turn: TurnId; readonly step: StepId; readonly text: Sanitized | null }
  | {
      readonly kind: "tool";
      readonly seq: Seq;
      readonly turn: TurnId;
      readonly step: StepId;
      readonly call: ToolCallId;
      /** `null` only for a `ToolCallSkipped` row -- the wire's own `ToolCallSkipped` event
       * carries no `name` field, unlike `ToolCallDispatched`. */
      readonly name: Sanitized | null;
      readonly argsSummary: Sanitized | null;
      /** `null` until the matching `ToolResult` resolves this row. */
      readonly resultPreview: Sanitized | null;
      /** Worker time, separate from waiting for the approval decision. */
      readonly approvalMs?: number | null;
      readonly waitingApproval?: boolean;
      readonly approvalId?: ApprovalId;
      readonly decision?: ApprovalDecision;
      readonly durationMs: number | null;
      readonly failed: boolean;
      readonly skipped: boolean;
      readonly skipReason: SyntheticReason | null;
    }
  /** The strata sentence itself (`causeText`) is `ui/Transcript.tsx`'s own presentation
   * function, unreachable from `projection/` (the layer graph runs the other way) -- this row
   * carries the raw `ShadowCause` `chat.ts`'s own `compacted` `ChatItem` already carries
   * unsanitized (a structured fact, not free text a human typed), and Task 4's `ui/traceRows.ts`
   * builds its own sentence from it, the same divergence `strategyOf`'s own two call sites
   * already accept. */
  | { readonly kind: "compacted"; readonly seq: Seq; readonly cause: ShadowCause }
  | { readonly kind: "turn_end"; readonly seq: Seq; readonly turn: TurnId; readonly reason: TurnEndReason; readonly durationMs: number | null };

/** The timeline's four span kinds (observability.md §4.3's three lanes plus the compaction span
 * drawn across the Model lane) -- client-invented, Constraint 6's "no census" branch, exactly
 * like `TraceRow["kind"]` above. */
export type TraceSpanKind = "input" | "model" | "tool" | "compaction";

/** One bar the strip draws. Every field a RAW FACT off the log -- which lane, which fill, which
 * border, and whether a split actually draws are `ui/traceLanes.ts`'s decisions (Task 3), not
 * this file's; this module hands over the timestamps and flags those decisions need and nothing
 * already rendered. */
export interface TraceSpan {
  /** Open model interval ended without a committed response or a provider error. */
  readonly stopped?: boolean;
  readonly kind: TraceSpanKind;
  readonly seq: Seq;
  /** `null` only for a span with no single owning turn (none exist yet in this fold; kept
   * nullable rather than a lie for a future span kind that genuinely has none). */
  readonly turn: TurnId | null;
  readonly step: StepId | null;
  readonly call: ToolCallId | null;
  readonly startAt: Timestamp;
  /** `null` while the span is still open (§4.8 state 4: an in-flight request or tool call). */
  readonly endAt: Timestamp | null;
  readonly live: boolean;
  readonly failed: boolean;
  readonly skipped: boolean;
  readonly skipReason: SyntheticReason | null;
  /** Model spans only: the first `StreamDelta{step}.at` inside this span's own interval -- the
   * TTFT split's real axis point (§3.2, §0.1 exception 2), never a ratio of two latency samples. */
  readonly firstDeltaAt: Timestamp | null;
  readonly executionMs?: number | null;
  /** Tool spans only: the wait/execute split's two endpoints. */
  readonly approvalRequestedAt: Timestamp | null;
  readonly approvalDecidedAt: Timestamp | null;
}

export interface TraceTimeline {
  readonly axis: TraceAxis;
  readonly domainStart: Timestamp;
  readonly domainEnd: Timestamp;
  readonly spans: readonly TraceSpan[];
  readonly turnBoundaries: readonly { readonly turn: TurnId; readonly at: Timestamp }[];
}

// ---------------------------------------------------------------------------------------
// Small pure helpers, shared by several fold arms below.
// ---------------------------------------------------------------------------------------

/** The first line of a tool result's preview (`previewOf`'s own array), bounded again by
 * `truncateSummary` -- a preview LINE is not itself capped at `SUMMARY_MAX_CHARS`, so the step
 * list's one-line budget still applies on top of it (Constraint 10: the same budget, not a new
 * one). `""` for a result with no preview lines at all (an empty `Ok` body). */
function firstPreviewLine(lines: readonly string[]): string {
  return truncateSummary(lines[0] ?? "");
}

/** One shared clamp for every duration this fold computes (Global Constraint 12, §4.8 state 5):
 * a raw `end − start` that comes out negative is clamped to zero and counted, never returned
 * negative and never silently dropped. Returns the clamped, non-negative duration; the caller
 * increments its own `clockSkew` counter when `raw < 0`, since only the caller knows which
 * shared counter this fold uses for that purpose (there is exactly one, `TraceStats.clockSkew` --
 * this helper does not reach into `this`, keeping it a free function other fold arms can share). */
function clampNonNegative(raw: number): number {
  return Math.max(0, raw);
}

// ---------------------------------------------------------------------------------------
// The `JournalEvent` total record (Global Constraint 6(a)/(d), observability-plan.md Global
// Constraint 6): documents, and the `census` call PROVES, which bracket/role this fold gives
// every journal kind -- the direct analogue of `chat.ts`'s `JOURNAL_TABLE`. Real DISPATCH still
// runs through `applyJournal`'s own exhaustive `switch` below (so every fold arm keeps full
// access to `this` and to the narrowed per-variant fields without a giant object-literal-of-
// closures); this table is the census's home, exactly as `chat.ts`'s `JOURNAL_TABLE` is
// SEPARATE from its own switch-based `applyJournal`.
// ---------------------------------------------------------------------------------------

type JournalRole = "turn" | "step" | "request" | "tool" | "metric" | "compaction" | "ignored";

const JOURNAL_ROLE: { readonly [K in JournalEvent["type"]]: JournalRole } = {
  session_started: "ignored",
  session_ended: "ignored",
  session_hidden: "ignored",
  turn_started: "turn",
  turn_ended: "turn",
  step_started: "step",
  step_ended: "step",
  request_started: "request",
  // Never appended in production (observability.md §3.3): `AssistantMessage` is the honest
  // terminator this fold uses instead. Named here rather than silently absorbed by the shared
  // "ignored" bucket, so a reader auditing this table sees the same finding §3.3 records.
  request_finished: "ignored",
  request_failed: "request",
  stream_delta: "request",
  tool_call_dispatched: "tool",
  tool_call_skipped: "tool",
  tool_progress: "ignored",
  // Declared but never appended in production (§0.1 exception 1) -- `ToolResult.at −
  // ToolCallDispatched.at` is the substitute this fold actually uses.
  tool_call_finished: "tool",
  approval_requested: "tool",
  approval_decided: "tool",
  steering_enqueued: "ignored",
  steering_drained: "ignored",
  steering_dropped: "ignored",
  error_occurred: "ignored",
  retry_scheduled: "request",
  recovery_applied: "request",
  compaction_started: "compaction",
  compaction_completed: "compaction",
  compaction_rejected: "compaction",
  metric: "metric",
  child_spawned: "ignored",
  child_settled: "ignored",
  workspace_snapshotted: "ignored",
  todo_updated: "ignored",
  skill_indexed: "ignored",
  skill_expanded: "ignored",
  mcp_server_observed: "ignored",
  // hooks.md §7.3: `web/` renders `hook_settled` in the TRANSCRIPT (one row per settled hook,
  // chat.ts's own total record), not the trace pane -- this milestone gives hooks no span and no
  // step-list row here. `hook_invoked` is paired-and-said-again by its own `hook_settled`, the
  // same "hidden" reasoning chat.ts gives it. A future amendment may give a GATE hook (one that
  // can Deny/Ask a tool call) a span inside the tool call's own interval, once this fold has a
  // ruling for where that span's boundaries fall relative to `ToolCallDispatched`/`ToolResult`;
  // no such ruling exists yet, so both stay "ignored" here rather than guessed at.
  hook_invoked: "ignored",
  hook_settled: "ignored",
  // permission-modes-plan.md Task 5/8 (permission-modes.md §5.3, §5.4): `web/` renders
  // `permission_mode_changed` in the TRANSCRIPT (chat.ts's own total record), not the trace
  // pane -- this milestone gives a mode change no span and no step-list row here, the identical
  // "logged in one place, rendered in the other" split `hook_settled` immediately above already
  // establishes.
  permission_mode_changed: "ignored",
  // concurrent-turns-plan.md Task 7 (concurrent-turns.md §8.2, §9.1 item 3): `web/` renders
  // `child_detached` in the TRANSCRIPT only (chat.ts's own total record) -- no span, no
  // step-list row, the identical "logged in one place, rendered in the other" split
  // `child_spawned`/`child_settled` immediately above already establish for the same task tool
  // card's own row.
  child_detached: "ignored",
};
census(JOURNAL_ROLE, JOURNAL_KINDS, "trace.ts JOURNAL_ROLE");

// ---------------------------------------------------------------------------------------
// Internal, mutable bookkeeping shapes -- never exported; `TraceStats`/`TraceTurn`/etc. above
// are the read-only views `stats()`/`turns()`/etc. hand back.
// ---------------------------------------------------------------------------------------

interface MutableStats {
  turns: number;
  steps: number;
  stepMs: number;
  llmMs: number;
  toolUnionMs: number;
  toolSumMs: number;
  approvalMs: number;
  ttftMs: number;
  ttftSamples: number;
  decodeMs: number;
  decodeTokens: number;
  cacheRead: number;
  cacheDenominator: number;
  /** Internal only: the count of `Tokens` samples classified `hit` or attributed-miss --
   * `cacheReported` (the public, boolean fact) is `cacheReportedSamples > 0`, computed in
   * `stats()` rather than tracked redundantly as its own boolean field. */
  cacheReportedSamples: number;
  unreportedRequests: number;
  sessionLevelTokenSamples: number;
  clockSkew: number;
  unattributedMetric: number;
}

function zeroStats(): MutableStats {
  return {
    turns: 0,
    steps: 0,
    stepMs: 0,
    llmMs: 0,
    toolUnionMs: 0,
    toolSumMs: 0,
    approvalMs: 0,
    ttftMs: 0,
    ttftSamples: 0,
    decodeMs: 0,
    decodeTokens: 0,
    cacheRead: 0,
    cacheDenominator: 0,
    cacheReportedSamples: 0,
    unreportedRequests: 0,
    sessionLevelTokenSamples: 0,
    clockSkew: 0,
    unattributedMetric: 0,
  };
}

/** A `Metric{Tokens}` sample's four counts, held only long enough to pair with `StepEnded`
 * (§3.3's "two `Tokens` samples in one step bracket" ruling: the LAST one before `StepEnded`
 * wins tok/s, by simple overwrite). */
interface OpenStepTokens {
  readonly input: number;
  readonly output: number;
  readonly cache_read: number;
  readonly cache_write: number;
}

/** The same live request that drives the model span in Trace. No loading inference. */
export interface ModelActivity {
  readonly loaded?: boolean;
  readonly model: string;
  readonly startedAt: Timestamp;
  readonly firstDeltaAt: Timestamp | null;
  readonly phase: "waiting" | "thinking" | "text" | "tool_args";
}

/** The currently open model request, session-wide -- ONE slot, not one per step, because
 * `step.rs` issues at most one request at a time (§3.2's own LLM-time row: "step.rs issues one
 * request at a time"), which is exactly what makes SEQUENTIAL pairing within a step bracket
 * correct without tracking `StepId` at all (§3.2's own ruling: "never by `StepId` alone"). */
interface OpenRequest extends ModelActivity {
  readonly seq: Seq;
  readonly step: StepId;
  readonly spanIndex: number;
}

/** One dispatched-but-unresolved tool call, held until its `ToolResult` (or, in principle, the
 * end of the log) -- the array-not-Map convention `chat.ts`'s `dispatchedAt` already sets
 * (Global Constraint 9). */
interface OpenToolCall extends ToolTiming {
  readonly step: StepId;
  readonly slot: number;
  readonly call: ToolCallId;
  /** The tool's own name, RAW (not yet sanitized) -- `previewOf`'s dispatch-on-name logic
   * (`"read"` -> `"N lines"`) needs the real name, and the row already carries a sanitized copy
   * under `TraceRow`'s own `name` field; keeping this one raw avoids sanitizing twice or reading
   * the sanitized copy back out of `rowsArr` at resolve time. */
  readonly name: string;
  readonly spanIndex: number;
  readonly rowIndex: number;
}

// ---------------------------------------------------------------------------------------
// TraceLog
// ---------------------------------------------------------------------------------------

export interface TurnTiming {
  readonly started: number;
  readonly ended: number | null;
  readonly waitingSince: number | null;
  readonly waited: number;
}

export class TraceLog {
  private timing: TurnTiming | null = null;
  private waitingFor = new Set<string>();

  turnTiming(): TurnTiming | null { return this.timing; }

  // Count overlapping approvals or questions once, even on a replayed session.
  private waitFor(id: string, at: Timestamp): void {
    if (!this.timing || this.timing.ended !== null) return;
    if (!this.waitingFor.size) this.timing = { ...this.timing, waitingSince: at };
    this.waitingFor.add(id);
  }

  private answered(id: string, at: Timestamp): void {
    if (!this.waitingFor.delete(id) || this.waitingFor.size || !this.timing) return;
    this.finishWaiting(at);
  }

  private finishWaiting(at: Timestamp): void {
    this.waitingFor.clear();
    const t = this.timing;
    if (t && t.waitingSince !== null) {
      this.timing = { ...t, waited: t.waited + Math.max(0, at - t.waitingSince), waitingSince: null };
    }
  }

  // Store just the markers. The potentially large input is fetched on demand.
  private readonly requests: RequestMarker[] = [];
  modelRequests(): readonly RequestMarker[] { return this.requests; }
  private highWaterSeq: Seq | null = null;

  private turnsArr: TraceTurn[] = [];
  private stepsArr: TraceStep[] = [];
  private rowsArr: TraceRow[] = [];
  private spansArr: TraceSpan[] = [];
  private searchIndex: Array<{ readonly seq: Seq; readonly text: string }> = [];

  private readonly statsAcc: MutableStats = zeroStats();

  /** §3.3's turn-attribution window: `TurnStarted` … the NEXT `TurnStarted` or the end of the
   * log -- deliberately NOT cleared by `turn_ended`, because `core` appends `Latency{TurnTotal}`
   * after `TurnEnded` on every single turn (`turn.rs:698-705`); a `TurnEnded`-closed bracket
   * would never hold one. */
  private retrying = false;
  private openTurnForMetrics: TurnId | null = null;

  /** §3.3's step-attribution window: `StepStarted` … `StepEnded`, used by every `Latency`
   * phase except `TurnTotal` and by both `Tokens`/`CachePrefix` (which fall back to session
   * level when this is `null`). */
  private openStep: StepId | null = null;
  private openStepTokens: OpenStepTokens | null = null;
  /** The qualifying decode interval for the currently open step, set when an `AssistantMessage`
   * closes a request that had a `firstDeltaAt` -- paired with `openStepTokens` at `StepEnded`
   * (§3.3's "last `Tokens` before `StepEnded`" ruling: this field is simply overwritten if a
   * step somehow closes a second qualifying request, matching "last wins"). */
  private openStepDecodeMs: number | null = null;

  private currentRequest: OpenRequest | null = null;

  private openToolCalls: OpenToolCall[] = [];
  /** The tool-union sweep's own state: a sorted, NON-overlapping range list, updated
   * incrementally by `addToolInterval` rather than recomputed from every interval this fold has
   * ever seen -- the "O(n) incremental, never recompute the whole log" rule applied to the one
   * figure in this table that is not a plain running sum. */
  private mergedToolRanges: Array<{ start: number; end: number }> = [];

  /** The most recently seen `CachePrefix` sample, held until the `Tokens` sample it pairs with
   * arrives -- there is no id linking the two on the wire, so this fold pairs them by simple
   * co-occurrence (a `CachePrefix` immediately followed, within the same bracket, by the
   * `Tokens` sample it classifies), the same "stash, then consume" shape `chat.ts`'s
   * `dispatchedAt`/`pendingTaskArgs` already use for an unlinked pair. */
  private pendingCachePrefix: { readonly hit: boolean; readonly break_reason: CacheBreakReason | null } | null = null;

  /** `AssistantMessage.calls`' own declared names, stashed per call id until consumed -- the
   * ONLY reason this exists is that `JournalEvent::ToolCallSkipped` carries no `name` field
   * (unlike `ToolCallDispatched`, which carries its own), so a skipped call's row needs this to
   * say anything at all. Consumed (spliced out) by whichever of `tool_call_dispatched` /
   * `tool_call_skipped` resolves the call first, mirroring `chat.ts`'s bounded-by-call-count
   * stash convention. */
  private pendingCallNames: Array<{ readonly call: ToolCallId; readonly name: string }> = [];

  private openCompactionSpanIndex: number | null = null;

  // -----------------------------------------------------------------------------------
  // Reads
  // -----------------------------------------------------------------------------------

  turns(): readonly TraceTurn[] {
    return this.turnsArr;
  }

  steps(): readonly TraceStep[] {
    return this.stepsArr;
  }

  /** Approval IDs are connection-local. Only attach one when the matching
   * dispatched call is still open. The decision itself is durable. */
  observeApproval(call: ToolCallId, approvalId: ApprovalId): void {
    const entry = this.openToolCalls.find((tool) => tool.call === call);
    if (!entry) return;
    const row = this.rowsArr[entry.rowIndex];
    if (row?.kind === "tool") this.rowsArr[entry.rowIndex] = { ...row, approvalId };
  }

  observeResidency(turn: TurnId, request: Seq, loaded: boolean): boolean {
    const current = this.currentRequest;
    if (!current || current.step.turn !== turn || current.seq !== request || current.phase !== "waiting") return false;
    this.currentRequest = { ...current, loaded };
    return true;
  }

  isRetrying(): boolean {
    return this.retrying;
  }

  modelActivity(): ModelActivity | null {
    return this.currentRequest;
  }

  rows(): readonly TraceRow[] {
    return this.rowsArr;
  }

  /** §5's own doc: "memoized per applied count". This fold is INCREMENTAL (every field of
   * `statsAcc` above is updated once, at the moment the fold sees the fact that determines it,
   * never by rescanning `rowsArr`/`spansArr`), so `stats()` itself is O(1) -- a plain copy of
   * seventeen already-accumulated numbers, not a recomputation. */
  stats(): TraceStats {
    const acc = this.statsAcc;
    return {
      turns: acc.turns,
      steps: acc.steps,
      stepMs: acc.stepMs,
      llmMs: acc.llmMs,
      toolUnionMs: acc.toolUnionMs,
      toolSumMs: acc.toolSumMs,
      approvalMs: acc.approvalMs,
      ttftMs: acc.ttftMs,
      ttftSamples: acc.ttftSamples,
      decodeMs: acc.decodeMs,
      decodeTokens: acc.decodeTokens,
      cacheRead: acc.cacheRead,
      cacheDenominator: acc.cacheDenominator,
      cacheReported: acc.cacheReportedSamples > 0,
      unreportedRequests: acc.unreportedRequests,
      sessionLevelTokenSamples: acc.sessionLevelTokenSamples,
      clockSkew: acc.clockSkew,
      unattributedMetric: acc.unattributedMetric,
    };
  }

  /** `null` -- never an empty `TraceTimeline` -- when no span has ever been recorded (§4.8 state
   * 1, Global Constraint 4). `mode` selects the axis label the caller (Task 3's
   * `TraceTimeline.tsx`) lays out against; this file hands back the same spans and the domain
   * either axis needs (`ui/traceLanes.ts` decides ordinal-vs-timed POSITION, this file only
   * decides WHICH spans exist and their real timestamps). */
  spans(mode: TraceAxis): TraceTimeline | null {
    if (this.spansArr.length === 0) {
      return null;
    }
    let domainStart = Number.POSITIVE_INFINITY;
    let domainEnd = Number.NEGATIVE_INFINITY;
    for (const span of this.spansArr) {
      domainStart = Math.min(domainStart, span.startAt);
      domainEnd = Math.max(domainEnd, span.endAt ?? span.startAt);
    }
    const turnBoundaries = this.turnsArr.map((t) => ({ turn: t.turn, at: t.startAt }));
    return { axis: mode, domainStart, domainEnd, spans: this.spansArr, turnBoundaries };
  }

  /** `null` for an empty query (§5's own doc: "null === empty query") -- distinct from an empty
   * `ReadonlySet`, which means "searched, matched nothing" (`ui/TraceSteps.tsx`'s empty-result
   * state, Task 4). AND-of-substrings, case-folded, whitespace-split (observability.md §4.5,
   * deepseek's own matching rule, adopted verbatim). */
  search(query: string): ReadonlySet<Seq> | null {
    const folded = query.trim().toLowerCase();
    if (folded.length === 0) {
      return null;
    }
    const tokens = folded.split(/\s+/u).filter((t) => t.length > 0);
    const matches = new Set<Seq>();
    for (const entry of this.searchIndex) {
      if (tokens.every((token) => entry.text.includes(token))) {
        matches.add(entry.seq);
      }
    }
    return matches;
  }

  // -----------------------------------------------------------------------------------
  // The one mutator
  // -----------------------------------------------------------------------------------

  /** Project one wire event (chat.ts's `pushEvent`, mirrored verbatim: the watermark guard,
   * dropping a duplicate/replayed `Seq` before either projection arm sees it). */
  pushEvent(event: Event): void {
    if (this.highWaterSeq !== null && event.seq <= this.highWaterSeq) {
      return;
    }
    this.highWaterSeq = event.seq;
    if ("surface" in event.body) {
      this.applySurface(event.body.surface, event.at, event.seq);
    } else {
      this.applyJournal(event.body.journal, event.at, event.seq);
    }
  }

  private pushSearchText(seq: Seq, text: string): void {
    this.searchIndex.push({ seq, text: text.toLowerCase() });
  }

  /** Extends an EXISTING `seq`'s search text rather than adding a second entry for the same row
   * (`resolveToolCall`'s own need: a tool row's dispatch-time text -- name, args -- and its
   * later-arriving result preview must live in ONE joined string, or an AND-of-substrings query
   * split across the two fields would match neither entry despite matching the row). Falls back
   * to `pushSearchText` for a `seq` with no existing entry, which is defensive rather than
   * reachable: every row this file pushes also indexes itself in the same call. */
  private appendSearchText(seq: Seq, extra: string): void {
    const idx = this.searchIndex.findIndex((e) => e.seq === seq);
    if (idx === -1) {
      this.pushSearchText(seq, extra);
      return;
    }
    const entry = this.searchIndex[idx];
    if (entry !== undefined) {
      this.searchIndex[idx] = { seq, text: `${entry.text} ${extra.toLowerCase()}` };
    }
  }

  // -----------------------------------------------------------------------------------
  // SurfaceEvent (five variants, no wildcard -- CLAUDE.md's standing rule, Global Constraint 16
  // in web-client.md's numbering).
  // -----------------------------------------------------------------------------------

  private applySurface(surface: SurfaceEvent, at: Timestamp, seq: Seq): void {
    switch (surface.type) {
      case "preamble":
        // The Input lane's first marker per §4.3's table -- but the wire's `Preamble` carries
        // neither a `step` nor a `turn` (it is authored before the first turn, not at `Seq(0)`;
        // events-crate.md's own note), so it has no natural `TraceRow`/`TraceSpan` home in the
        // shapes this file defines (both require at least `step: StepId | null` with a turn
        // ORIGIN, and a turn-less span would need a third nullable field threaded through every
        // consumer for one instantaneous marker). Not built here; recorded as a deferred
        // decision for Task 3/4 rather than silently guessed at.
        return;
      case "user_message": {
        const raw = textOf(surface.content);
        const label = setupLabel(surface.origin, raw);
        const text = sanitize(truncateSummary(raw), "strict").text;
        const setup = label ? { label, body: sanitize(raw, "strict").text } : undefined;
        this.rowsArr.push({ kind: "input", seq, turn: surface.step.turn, step: surface.step, origin: surface.origin, text,
          ...(setup ? { setup } : {}) });
        this.pushSearchText(seq, `turn ${surface.step.turn + 1} step ${surface.step.step} input ${surface.origin} ${setup ? setup.label + " " + setup.body : text}`);
        this.spansArr.push(this.markerSpan("input", seq, surface.step.turn, surface.step, at));
        return;
      }
      case "assistant_message": {
        this.closeCurrentRequestOnAssistantMessage(at);
        const raw = textOf(surface.content);
        const text = raw.length > 0 ? sanitize(truncateSummary(raw), "strict").text : null;
        this.rowsArr.push({ kind: "assistant", seq, turn: surface.step.turn, step: surface.step, text });
        // Fix pass (observability.md §4.5): the index holds the row kind word and its
        // coordinates ONLY, never the message text -- §4.5's field list is exhaustive and
        // deliberately excludes assistant prose ("we do not [index full assistant prose]... an
        // index over every byte of every message is a retention decision this tab has no
        // business making on its own"). `text` stays on the ROW (rendered, not searched).
        this.pushSearchText(seq, `turn ${surface.step.turn + 1} step ${surface.step.step} assistant`);
        // Stash every declared call's own name (`ToolCallRef`) against the day a
        // `ToolCallSkipped` needs it -- that event carries no `name` of its own (this file's own
        // `pendingCallNames` doc). `ToolCallDispatched` carries its own `name`/`args`, so a
        // dispatched call never actually reads this stash back; it is still pushed for every
        // call (not only ones later skipped) because dispatch order is not known in advance.
        for (const call of surface.calls) {
          this.pendingCallNames.push({ call: call.id, name: call.name });
        }
        return;
      }
      case "tool_result":
        this.answered(`question/${surface.call}`, at);
        this.resolveToolCall(surface, at);
        return;
      case "shadow":
        this.rowsArr.push({ kind: "compacted", seq, cause: surface.cause });
        this.pushSearchText(seq, `compacted ${surface.cause.cause}`);
        return;
    }
    // No `default` arm (CLAUDE.md's standing rule): `surface` narrows to `never` here because
    // every case above returns; a sixth `SurfaceEvent` variant is a compile error at this call.
    assertNever(surface);
  }

  /** An instantaneous marker span (the Input lane's `UserMessage` bars, §4.3: "instantaneous, so
   * each draws at the 2px floor" -- the 2px floor itself is `ui/traceLanes.ts`'s width math,
   * Task 3; this file only has to make `startAt === endAt` true). */
  private markerSpan(kind: TraceSpanKind, seq: Seq, turn: TurnId, step: StepId, at: Timestamp): TraceSpan {
    return {
      kind,
      seq,
      turn,
      step,
      call: null,
      startAt: at,
      endAt: at,
      live: false,
      failed: false,
      skipped: false,
      skipReason: null,
      firstDeltaAt: null,
      approvalRequestedAt: null,
      approvalDecidedAt: null,
    };
  }

  // -----------------------------------------------------------------------------------
  // JournalEvent (thirty-six variants; every one named explicitly below, no wildcard -- the
  // dispatch mechanism `JOURNAL_ROLE`'s census above documents and proves is exhaustive).
  // -----------------------------------------------------------------------------------

  private recordRecovery(seq: Seq, text: string, turn: TurnId | null, compatibility = false): void {
    const detail = sanitize(text, "strict").text;
    const kind = compatibility ? "compatibility" : "recovery";
    this.rowsArr.push({ kind, seq, turn, detail });
    this.pushSearchText(seq, `${compatibility ? "provider compatibility" : "recovery"} ${detail}`);
  }

  private applyJournal(journal: JournalEvent, at: Timestamp, seq: Seq): void {
    switch (journal.type) {
      case "turn_started":
        this.waitingFor.clear();
        this.timing = { started: at, ended: null, waitingSince: null, waited: 0 };
        this.retrying = false;
        this.openTurnForMetrics = journal.turn;
        this.turnsArr.push({ turn: journal.turn, trigger: journal.trigger, startSeq: seq, startAt: at, endReason: null, durationMs: null });
        this.statsAcc.turns += 1;
        return;
      case "turn_ended": {
        this.finishWaiting(at);
        if (this.timing) this.timing = { ...this.timing, ended: at };
        this.retrying = false;
        if (this.currentRequest?.step.turn === journal.turn) this.interruptRequest(at, journal.reason === "aborted");
        const idx = this.findTurnIndex(journal.turn);
        if (idx !== undefined) {
          const turn = this.turnsArr[idx];
          if (turn !== undefined) {
            this.turnsArr[idx] = { ...turn, endReason: journal.reason };
          }
        }
        this.rowsArr.push({ kind: "turn_end", seq, turn: journal.turn, reason: journal.reason, durationMs: null });
        this.pushSearchText(seq, `turn ${journal.turn + 1} turn_end ${journal.reason}`);
        return;
      }
      case "step_started":
        this.openStep = journal.step;
        this.openStepTokens = null;
        this.openStepDecodeMs = null;
        this.stepsArr.push({ step: journal.step, startSeq: seq, startAt: at, ended: false });
        this.statsAcc.steps += 1;
        return;
      case "step_ended": {
        this.retrying = false;
        if (this.matchesRequest(journal.step)) this.interruptRequest(at, true);
        // §3.3's "two Tokens samples in one step bracket" ruling: pair whatever qualifying
        // decode interval this step produced with the LAST Tokens sample it saw, if both exist.
        if (this.openStepDecodeMs !== null && this.openStepTokens !== null) {
          this.statsAcc.decodeMs += this.openStepDecodeMs;
          this.statsAcc.decodeTokens += this.openStepTokens.output;
        }
        // §3.4 state 1, the case `applyTokens`'s own co-occurrence pairing cannot see: a step
        // whose `Finished` carried `usage: None` gets a `CachePrefix` sample (step.rs:578, always
        // appended) but NO `Tokens` sample at all (step.rs:586-600, `usage: None` "emits
        // NOTHING") -- so `pendingCachePrefix` is stashed and never consumed by `applyTokens`.
        // Left alone it just sits there until the NEXT step's own `CachePrefix` sample silently
        // overwrites it, so the request that genuinely reported no usage object is never counted
        // -- the exact opposite of §3.4's "unreported" ruling. `step_ended` is always the next
        // event after a step's own `[cache metric]` (turn.rs:1324's own frame order), so a
        // `pendingCachePrefix` still standing here belongs to THIS step and could never have been
        // paired: flush it into `unreportedRequests` now, the same bucket `applyTokens` uses for
        // a Tokens sample with no pending CachePrefix -- both are "the wire said nothing usable".
        if (this.pendingCachePrefix !== null) {
          this.statsAcc.unreportedRequests += 1;
          this.pendingCachePrefix = null;
        }
        const idx = this.findStepIndex(journal.step);
        if (idx !== undefined) {
          const step = this.stepsArr[idx];
          if (step !== undefined) {
            this.stepsArr[idx] = { ...step, ended: true };
          }
        }
        this.openStep = null;
        this.openStepTokens = null;
        this.openStepDecodeMs = null;
        return;
      }
      case "request_started": {
        this.requests.push({ ...journal, seq });
        this.retrying = false;
        const spanIndex = this.spansArr.length;
        this.spansArr.push({
          kind: "model",
          seq,
          turn: journal.step.turn,
          step: journal.step,
          call: null,
          startAt: at,
          endAt: null,
          live: true,
          failed: false,
          skipped: false,
          skipReason: null,
          firstDeltaAt: null,
          approvalRequestedAt: null,
          approvalDecidedAt: null,
        });
        this.currentRequest = { seq, step: journal.step, model: journal.model, phase: "waiting", startedAt: at, firstDeltaAt: null, spanIndex };
        return;
      }
      case "stream_delta": {
        const req = this.currentRequest;
        if (req === null || !this.matchesRequest(journal.step)) return;
        // Any first fragment counts, including reasoning and partial tool arguments.
        if (req.firstDeltaAt === null) {
          const span = this.spansArr[req.spanIndex];
          if (span !== undefined) this.spansArr[req.spanIndex] = { ...span, firstDeltaAt: at };
        }
        if (req.phase !== journal.delta.type) {
          this.currentRequest = { ...req, phase: journal.delta.type, firstDeltaAt: req.firstDeltaAt ?? at };
        }
        return;
      }
      case "request_failed":
        this.recordRecovery(seq, `Request failed (${journal.error.class}, ${journal.error.recovery}) · ${journal.error.message}`, journal.step.turn);
        if (this.matchesRequest(journal.step)) this.interruptRequest(at);
        return;
      case "tool_call_dispatched": {
        if (journal.name === "ask_user") this.waitFor(`question/${journal.call}`, at);
        const nameIdx = this.pendingCallNames.findIndex((e) => e.call === journal.call);
        if (nameIdx !== -1) {
          this.pendingCallNames.splice(nameIdx, 1);
        }
        const name = sanitize(truncateSummary(journal.name), "strict").text;
        const argsText = sanitize(argsSummary(journal.name, journal.args), "strict").text;
        const rowIndex = this.rowsArr.length;
        this.rowsArr.push({
          kind: "tool",
          seq,
          turn: journal.step.turn,
          step: journal.step,
          call: journal.call,
          name,
          argsSummary: argsText,
          resultPreview: null,
          durationMs: null,
          failed: false,
          skipped: false,
          skipReason: null,
        });
        this.pushSearchText(seq, `turn ${journal.step.turn + 1} step ${journal.step.step} tool ${journal.call} ${name} ${JSON.stringify(journal.args) ?? ""}`);
        const spanIndex = this.spansArr.length;
        this.spansArr.push({
          kind: "tool",
          seq,
          turn: journal.step.turn,
          step: journal.step,
          call: journal.call,
          startAt: at,
          endAt: null,
          live: true,
          failed: false,
          skipped: false,
          skipReason: null,
          firstDeltaAt: null,
          approvalRequestedAt: null,
          approvalDecidedAt: null,
        });
        this.openToolCalls.push({ call: journal.call, step: journal.step, slot: journal.slot, name: journal.name, startAt: at, approvalRequestedAt: null, approvalDecidedAt: null, spanIndex, rowIndex });
        return;
      }
      case "tool_call_skipped": {
        const nameIdx = this.pendingCallNames.findIndex((e) => e.call === journal.call);
        const stashed = nameIdx !== -1 ? this.pendingCallNames.splice(nameIdx, 1)[0] : undefined;
        const name = stashed !== undefined ? sanitize(truncateSummary(stashed.name), "strict").text : null;
        this.rowsArr.push({
          kind: "tool",
          seq,
          turn: journal.step.turn,
          step: journal.step,
          call: journal.call,
          name,
          argsSummary: null,
          resultPreview: null,
          durationMs: 0,
          failed: false,
          skipped: true,
          skipReason: journal.reason,
        });
        this.pushSearchText(seq, `turn ${journal.step.turn + 1} step ${journal.step.step} tool ${journal.call} ${journal.reason} ${name ?? ""}`);
        this.spansArr.push({
          kind: "tool",
          seq,
          turn: journal.step.turn,
          step: journal.step,
          call: journal.call,
          startAt: at,
          endAt: at,
          live: false,
          failed: false,
          skipped: true,
          skipReason: journal.reason,
          firstDeltaAt: null,
          approvalRequestedAt: null,
          approvalDecidedAt: null,
        });
        return;
      }
      case "tool_call_finished": {
        const entry = this.openToolCalls.find((e) => e.call === journal.call);
        if (entry !== undefined) entry.finished = journal;
        return;
      }
      case "approval_requested": {
        this.waitFor(`approval/${journal.call}`, at);
        const entry = this.openToolCalls.find((e) => e.call === journal.call);
        if (entry !== undefined) {
          entry.approvalRequestedAt = at;
          const row = this.rowsArr[entry.rowIndex];
          if (row?.kind === "tool") this.rowsArr[entry.rowIndex] = { ...row, waitingApproval: true };
          const span = this.spansArr[entry.spanIndex];
          if (span !== undefined) {
            this.spansArr[entry.spanIndex] = { ...span, approvalRequestedAt: at };
          }
        }
        return;
      }
      case "approval_decided": {
        this.answered(`approval/${journal.call}`, at);
        const entry = this.openToolCalls.find((e) => e.call === journal.call);
        if (entry !== undefined) {
          entry.approvalDecidedAt = at;
          const row = this.rowsArr[entry.rowIndex];
          if (row?.kind === "tool") this.rowsArr[entry.rowIndex] = { ...row, waitingApproval: false, decision: journal.decision };
          const span = this.spansArr[entry.spanIndex];
          if (span !== undefined) {
            this.spansArr[entry.spanIndex] = { ...span, approvalDecidedAt: at };
          }
        }
        return;
      }
      case "compaction_started": {
        const spanIndex = this.spansArr.length;
        this.spansArr.push({
          kind: "compaction",
          seq,
          turn: journal.range.from.turn,
          step: null,
          call: null,
          startAt: at,
          endAt: null,
          live: true,
          failed: false,
          skipped: false,
          skipReason: null,
          firstDeltaAt: null,
          approvalRequestedAt: null,
          approvalDecidedAt: null,
        });
        this.openCompactionSpanIndex = spanIndex;
        return;
      }
      case "compaction_completed":
        this.closeCompactionSpan(at, false);
        return;
      case "compaction_rejected":
        this.closeCompactionSpan(at, true);
        return;
      case "retry_scheduled":
        this.retrying = true;
        this.recordRecovery(seq, `Retry ${journal.attempt} in ${journal.delay_ms} ms · ${journal.error.message}`, this.openStep?.turn ?? this.openTurnForMetrics);
        return;
      case "recovery_applied":
        this.recordRecovery(seq, journal.detail, this.currentRequest?.step.turn ?? this.openStep?.turn ?? this.openTurnForMetrics, isThinkingCompatibility(journal));
        return;
      case "metric":
        this.applyMetric(journal.sample);
        return;
      // Every kind below has no bracket, span, row, or figure of its own in this fold
      // (`JOURNAL_ROLE`'s census above is the exhaustive proof of this list). `hook_invoked`/
      // `hook_settled` join this list for hooks.md §7.3's reason: a settled hook renders one row
      // in the TRANSCRIPT (chat.ts), not here, and this milestone gives hooks no span inside the
      // trace pane -- a `hook_settled.duration_ms` is therefore NOT folded into `stepMs`/
      // `toolSumMs`/`toolUnionMs` or any other figure below. A future amendment may give a gate
      // hook a span inside the tool call's own interval; no such ruling exists yet.
      case "session_started":
      case "session_ended":
      case "session_hidden":
      case "request_finished":
      case "tool_progress":
      case "steering_enqueued":
      case "steering_drained":
      case "steering_dropped":
      case "error_occurred":
      case "child_spawned":
      case "child_settled":
      case "workspace_snapshotted":
      case "todo_updated":
      case "skill_indexed":
      case "skill_expanded":
      case "mcp_server_observed":
      case "hook_invoked":
      case "hook_settled":
      case "permission_mode_changed":
      case "child_detached":
        return;
    }
    // No `default` arm: every case above returns, so `journal` narrows to `never` here; a
    // thirty-ninth `JournalEvent` variant is a compile error at this call.
    assertNever(journal);
  }

  private matchesRequest(step: StepId): boolean {
    return this.currentRequest?.step.turn === step.turn && this.currentRequest.step.step === step.step;
  }

  /** Failed/cancelled attempts end the wait without contributing to successful model time. */
  private interruptRequest(at: Timestamp, stopped = false): void {
    const req = this.currentRequest;
    if (req === null) return;
    if (at < req.startedAt) this.statsAcc.clockSkew += 1;
    const span = this.spansArr[req.spanIndex];
    if (span !== undefined) {
      this.spansArr[req.spanIndex] = { ...span, endAt: Math.max(at, req.startedAt), live: false, failed: !stopped, stopped };
    }
    this.currentRequest = null;
  }

  /** `AssistantMessage`'s own close of the currently open model request (§3.2, §0.1 exception
   * 2): the model interval is `[RequestStarted.at, AssistantMessage.at]`, computed from the two
   * event stamps directly -- never from `Latency{Request}.ms − Latency{TimeToFirstToken}.ms`,
   * which is the defect this whole document exists to have caught. */
  private closeCurrentRequestOnAssistantMessage(at: Timestamp): void {
    const req = this.currentRequest;
    if (req === null) {
      // No open request to close (a resumed session replayed mid-stream, or a malformed log) --
      // an honest no-op, the same defensive shape `chat.ts`'s `resolveTool` undeclared-call
      // branch takes for the mirror-image case.
      return;
    }
    const rawDuration = at - req.startedAt;
    const duration = clampNonNegative(rawDuration);
    if (rawDuration < 0) {
      this.statsAcc.clockSkew += 1;
    }
    this.statsAcc.llmMs += duration;
    const span = this.spansArr[req.spanIndex];
    if (span !== undefined) {
      this.spansArr[req.spanIndex] = { ...span, endAt: req.startedAt + duration, live: false, failed: false };
    }
    if (req.firstDeltaAt !== null) {
      const rawDecode = at - req.firstDeltaAt;
      const decode = clampNonNegative(rawDecode);
      if (rawDecode < 0) {
        this.statsAcc.clockSkew += 1;
      }
      // §3.3's "last Tokens before StepEnded" ruling means this cannot be finalized until
      // `step_ended` -- stashed here, consumed there. Overwritten (not summed) if a step somehow
      // closes a second qualifying request: "last wins" is the ruling for the PAIRED Tokens
      // sample, and a step with two successful, streamed closes is not a shape any production
      // path produces (only a failed-then-retried step ever has more than one `RequestStarted`,
      // and a failed request never sets this field).
      this.openStepDecodeMs = decode;
    }
    this.currentRequest = null;
  }

  private resolveToolCall(result: Extract<SurfaceEvent, { type: "tool_result" }>, at: Timestamp): void {
    const idx = this.openToolCalls.findIndex((e) => e.call === result.call &&
      e.step.turn === result.step.turn && e.step.step === result.step.step && e.slot === result.slot);
    if (idx === -1) {
      // A result for a call this fold never saw dispatched -- the same "declared but never
      // rendered" honesty `chat.ts`'s own `resolveTool` establishes for the identical shape.
      return;
    }
    const [entry] = this.openToolCalls.splice(idx, 1);
    if (entry === undefined) {
      return;
    }
    if (at < entry.startAt || (entry.approvalRequestedAt !== null &&
        (entry.approvalDecidedAt ?? at) < entry.approvalRequestedAt)) {
      this.statsAcc.clockSkew += 1;
    }
    const skipped = result.outcome.status === "synthetic";
    const { run, approvalMs, waitStart, waitEnd } = toolTiming(entry, at, skipped);
    if (run !== null) {
      this.statsAcc.toolSumMs += run.ms;
      this.addToolInterval(run.start, run.start + run.ms);
    }
    // Approval prompts are serialized by the session's gate.
    this.statsAcc.approvalMs += approvalMs ?? 0;
    const process = entry.finished?.process ?? null;
    const failed = result.outcome.status === "failed" || processFailed(process);
    let preview: Sanitized;
    switch (result.outcome.status) {
      case "ok":
        preview = sanitize([process && processText(process), firstPreviewLine(previewOf(entry.name, result.outcome.content))]
          .filter(Boolean).join(" · "), "strict").text;
        break;
      case "failed":
        preview = sanitize(truncateSummary(result.outcome.message), "strict").text;
        break;
      case "synthetic":
        preview = sanitize(truncateSummary(result.outcome.message), "strict").text;
        break;
      default:
        preview = assertNever(result.outcome);
    }

    const span = this.spansArr[entry.spanIndex];
    if (span !== undefined) {
      this.spansArr[entry.spanIndex] = {
        ...span,
        startAt: waitStart ?? run?.start ?? entry.startAt,
        endAt: Math.max(waitEnd ?? 0, run === null ? entry.startAt : run.start + run.ms),
        executionMs: run?.ms ?? null,
        live: false,
        failed,
        skipped,
        skipReason: result.outcome.status === "synthetic" ? result.outcome.reason : null,
        approvalRequestedAt: waitStart,
        approvalDecidedAt: waitEnd,
      };
    }
    const row = this.rowsArr[entry.rowIndex];
    if (row !== undefined && row.kind === "tool") {
      this.rowsArr[entry.rowIndex] = {
        ...row, resultPreview: preview, durationMs: run?.ms ?? null, approvalMs,
        waitingApproval: false, failed, skipped,
        skipReason: result.outcome.status === "synthetic" ? result.outcome.reason : null,
      };
      // Extends the ROW's own search text (the call's dispatch, name + args) rather than
      // indexing a second entry -- a search match highlights the one "tool" row the step list
      // ever renders for this call, not the later `ToolResult` event, which has no row of its
      // own.
      this.appendSearchText(row.seq, preview);
    }
  }

  /** The tool-union sweep (§3.2's ruling): merges `[start, start+duration]` into
   * `mergedToolRanges`, a sorted list of non-overlapping ranges, and recomputes `toolUnionMs`
   * from that (small) list -- never from every interval this fold has ever seen, which is what
   * keeps this an incremental update rather than a per-event full recompute. */
  /** Shared by `compaction_completed`/`compaction_rejected` -- both just close the open
   * compaction span, differing only in whether it lands `--bad` (§4.3's own ruling: "errors
   * override to --bad in both lanes"). Clamped like every other close in this file. */
  private closeCompactionSpan(at: Timestamp, failed: boolean): void {
    if (this.openCompactionSpanIndex === null) {
      return;
    }
    const span = this.spansArr[this.openCompactionSpanIndex];
    if (span !== undefined) {
      const rawDuration = at - span.startAt;
      if (rawDuration < 0) {
        this.statsAcc.clockSkew += 1;
      }
      const endAt = span.startAt + clampNonNegative(rawDuration);
      this.spansArr[this.openCompactionSpanIndex] = { ...span, endAt, live: false, failed };
    }
    this.openCompactionSpanIndex = null;
  }

  private addToolInterval(start: Timestamp, end: Timestamp): void {
    let newStart = start;
    let newEnd = end;
    const result: Array<{ start: number; end: number }> = [];
    let mergedIn = false;
    for (const range of this.mergedToolRanges) {
      if (range.end < newStart) {
        result.push(range);
        continue;
      }
      if (range.start > newEnd) {
        if (!mergedIn) {
          result.push({ start: newStart, end: newEnd });
          mergedIn = true;
        }
        result.push(range);
        continue;
      }
      newStart = Math.min(newStart, range.start);
      newEnd = Math.max(newEnd, range.end);
    }
    if (!mergedIn) {
      result.push({ start: newStart, end: newEnd });
    }
    this.mergedToolRanges = result;
    let total = 0;
    for (const range of this.mergedToolRanges) {
      total += range.end - range.start;
    }
    this.statsAcc.toolUnionMs = total;
  }

  /** `Metric` attribution BY SAMPLE KIND (§3.3's corrected ruling) -- see `applyLatency` and
   * `applyTokens`/`CachePrefix` handling below for each kind's own bracket. */
  private applyMetric(sample: MetricSample): void {
    switch (sample.metric) {
      case "latency":
        this.applyLatency(sample.phase, sample.ms);
        return;
      case "cache_prefix":
        this.pendingCachePrefix = { hit: sample.hit, break_reason: sample.break_reason };
        return;
      case "tokens":
        this.applyTokens(sample.input, sample.output, sample.cache_read, sample.cache_write);
        return;
    }
    assertNever(sample);
  }

  private applyLatency(phase: LatencyPhase, ms: number): void {
    switch (phase) {
      case "turn_total": {
        // Attributed to the innermost OPEN TURN, not a step -- §3.3's ruling, and the reason
        // `openTurnForMetrics` is never cleared by `turn_ended`.
        if (this.openTurnForMetrics === null) {
          this.statsAcc.unattributedMetric += 1;
          return;
        }
        const idx = this.findTurnIndex(this.openTurnForMetrics);
        if (idx !== undefined) {
          const turn = this.turnsArr[idx];
          if (turn !== undefined) {
            this.turnsArr[idx] = { ...turn, durationMs: ms };
          }
        }
        return;
      }
      case "time_to_first_token": {
        if (this.openStep === null) {
          this.statsAcc.unattributedMetric += 1;
          return;
        }
        this.statsAcc.ttftMs += ms;
        this.statsAcc.ttftSamples += 1;
        return;
      }
      case "request": {
        // The STEP figure (§0.1 exception 2), never the model one -- `stats().stepMs`, never
        // folded into `llmMs`.
        if (this.openStep === null) {
          this.statsAcc.unattributedMetric += 1;
          return;
        }
        this.statsAcc.stepMs += ms;
        return;
      }
      case "tool_execution":
        // Declared in the vocabulary but never constructed by any production path (§3.3's own
        // finding) -- no attribution ruling exists for a sample that cannot arise. Counted
        // unattributed rather than silently absorbed, so a future regression that DOES start
        // constructing one is visible here rather than invisibly mis-attributed.
        this.statsAcc.unattributedMetric += 1;
        return;
    }
    assertNever(phase);
  }

  /** §3.4's three-state cache derivation, paired with §3.3's session-level `Tokens` fallback.
   * There is no id on the wire linking a `CachePrefix` sample to the `Tokens` sample it
   * classifies, so this fold pairs them by co-occurrence: the most recently seen `CachePrefix`,
   * stashed in `pendingCachePrefix`, is consumed by the next `Tokens` sample. A `Tokens` sample
   * with no pending `CachePrefix` at all is folded into `unreportedRequests` the same as an
   * explicit `hit:false, break_reason:null` -- both are "the wire said nothing usable", §3.4's
   * own framing of `unreported`. The other half of that same coin -- a `CachePrefix` with no
   * `Tokens` sample ever following it, `usage: None`'s own shape -- cannot be caught here at all
   * (there is nothing to consume it), so `step_ended`'s own handler above flushes it instead. */
  private applyTokens(input: number, output: number, cacheRead: number, cacheWrite: number): void {
    if (this.openStep === null) {
      this.statsAcc.sessionLevelTokenSamples += 1;
    } else {
      this.openStepTokens = { input, output, cache_read: cacheRead, cache_write: cacheWrite };
    }

    const pending = this.pendingCachePrefix;
    this.pendingCachePrefix = null;
    const denominator = input + cacheRead + cacheWrite;

    if (pending === null || (!pending.hit && pending.break_reason === null)) {
      this.statsAcc.unreportedRequests += 1;
      return;
    }
    if (pending.hit) {
      this.statsAcc.cacheRead += cacheRead;
    }
    this.statsAcc.cacheDenominator += denominator;
    this.statsAcc.cacheReportedSamples += 1;
  }

  private findTurnIndex(turn: TurnId): number | undefined {
    for (let i = this.turnsArr.length - 1; i >= 0; i--) {
      if (this.turnsArr[i]?.turn === turn) {
        return i;
      }
    }
    return undefined;
  }

  private findStepIndex(step: StepId): number | undefined {
    for (let i = this.stepsArr.length - 1; i >= 0; i--) {
      const s = this.stepsArr[i];
      if (s !== undefined && s.step.turn === step.turn && s.step.step === step.step) {
        return i;
      }
    }
    return undefined;
  }
}
