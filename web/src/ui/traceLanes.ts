// The timeline strip's pure half (observability-plan.md Task 3; observability.md §4.3, §2.3).
// Every layout decision the strip needs -- which lane a span takes, its x/width fraction of the
// domain, how overlapping spans in one lane stack, the fill/border it takes, whether the TTFT
// and approval splits draw and at what fraction, which turn-boundary labels survive crowding,
// and the small offset/clock-time strings the hover surface prints -- is a total, pure function
// here, tested directly with no DOM (Global Constraint 13, `vitest.config.ts`'s
// `environment: "node"`). `TraceTimeline.tsx` is markup only: it calls these functions and
// writes their numbers into `style={{ ... }}`, exactly as `ui/App.tsx` computes
// `gridTemplateColumns` inline (Tailwind v4 scans source TEXT for utility classes and cannot
// emit one assembled at runtime, so nothing here may become part of a dynamic `className`).
//
// Layout constants are deepseek-harness's, adopted verbatim and cited
// (`packages/client/ui-trajectory/src/client/timeline.ts`, observability.md §2.3): lane pitch
// 14px, bar height 8px, min width 2px (a CSS floor -- `max(2px, calc(...))`, §2.3's own words:
// "Width is a plain fraction of the full domain with a CSS floor"), per-side gap
// `min(8% of own width, 1px)`, label gutter 44px, strip height 50px.
//
// Pure, no React, no DOM, no IO (Global Constraint 14's `ui/` row still forbids IO; this module
// additionally takes no hook). Imports only `projection/trace`'s TYPES (Constraint 14's table)
// and `wire/generated/Seq` for the map keys below.
import type { Seq } from "../wire/generated/Seq";
import type { TraceAxis, TraceSpan, TraceSpanKind, TraceTimeline as TraceTimelineData } from "../projection/trace";

// ---------------------------------------------------------------------------------------
// The layout constants (§2.3, cited above). Every one is exported so `traceLanes.test.ts` can
// pin the literal values against the spec's own numbers, and so `TraceTimeline.tsx` never
// hand-copies them a second time (Global Constraint 10).
// ---------------------------------------------------------------------------------------

/** PROVENANCE: deepseek-harness's `.span { top: calc(var(--trajectory-span-lane) * 14px) }`
 * (observability.md §2.3), adopted verbatim because it is "the difference between a strip that
 * reads at 700px and one that does not" (observability.md §4.3's own words). */
export const TRACE_LANE_PITCH_PX = 14;

/** PROVENANCE: deepseek-harness's `.span { height: 8px }` (observability.md §2.3), same citation
 * as {@link TRACE_LANE_PITCH_PX}. */
export const TRACE_SPAN_HEIGHT_PX = 8;

/** PROVENANCE: deepseek-harness's `.span { min-width: 2px }` (observability.md §2.3) -- enforced
 * in CSS (`max(2px, calc(...))`, §2.3's own "Width is a plain fraction of the full domain with a
 * CSS floor"), not in this module's percent math, because only the browser knows the strip's
 * actual rendered pixel width. `traceLanes.test.ts` pins the FORMULA this constant feeds
 * ({@link spanWidthCss}), not a rendered pixel count no layer-1 test can observe. */
export const TRACE_SPAN_MIN_WIDTH_PX = 2;

/** PROVENANCE: deepseek-harness's `.plot { grid-template-columns: 44px minmax(0, 1fr) }`
 * (observability.md §2.3), same citation. */
export const TRACE_LABEL_GUTTER_PX = 44;

/** PROVENANCE: deepseek-harness's `.plot { height: 50px }` (observability.md §2.3), same
 * citation. */
export const TRACE_STRIP_HEIGHT_PX = 50;

/** PROVENANCE: deepseek-harness's `'--trajectory-span-gap': min(${widthPercent * 0.08}%, 1px)`
 * (observability.md §2.3) -- the per-side gap is 8% of the SPAN's own rendered width, capped at
 * 1px. Since `widthPercent` is already a percentage of the shared domain container, 8% of the
 * span's own width equals `widthPercent * 0.08` percentage-POINTS of that same container -- no
 * nested `calc()` needed, just this fraction. */
export const TRACE_SPAN_GAP_FRACTION = 0.08;

/** PROVENANCE: deepseek-harness's `TIMELINE_TOOLTIP_DELAY_MS` (observability.md §4.3's own
 * citation: "after a 500ms delay (deepseek's `TIMELINE_TOOLTIP_DELAY_MS`)"). */
export const TRACE_TOOLTIP_DELAY_MS = 500;

/** PROVENANCE: NONE -- a chosen bound, not a measured one (`MAX_STEPS_PER_TURN`'s precedent,
 * `crates/core/src/config.rs:42-48`). observability.md is silent on how two spans that overlap
 * in time within the SAME lane (concurrent tool calls, `step.rs`'s own overlap-vs-causal-order
 * rule) should avoid visually colliding at one fixed 14px pitch -- deepseek's own corpus survey
 * does not name a sub-lane mechanism either. This is the recorded gap {@link stackDepths} fills:
 * a small, capped vertical stagger (`depth * 2px`, capped at depth 2) that keeps every span
 * inside its own lane's 14px band rather than growing the strip past its fixed 50px height. Not
 * a claim that this is deepseek's own answer -- it has none on record -- only that the strip
 * must not silently overpaint two concurrent tool bars into one. */
export const TRACE_STACK_DEPTH_OFFSET_PX = 2;

/** PROVENANCE: NONE -- a chosen bound (`MAX_STEPS_PER_TURN`'s precedent). Caps
 * {@link TRACE_STACK_DEPTH_OFFSET_PX}'s stagger so a pathological burst of concurrent tool calls
 * cannot push a span's bar outside its own lane's 14px pitch (`2px` height + `2 * 2px` cap stays
 * within `8px` of vertical travel, comfortably inside the 14px pitch above it). Deeper overlaps
 * still render -- one on top of another -- rather than being dropped; only the vertical offset
 * clamps. */
export const TRACE_STACK_DEPTH_MAX = 2;

/** PROVENANCE: NONE -- a chosen bound, sized to the label. Two turn-boundary labels closer
 * together than this fraction of the domain would overlap their own text; the later one is elided
 * (§4.3's "label elision" concern) rather than overlapping unreadably, and its boundary line still
 * draws. The label is `Turn 12` at 11px, measured about 41px wide (a one-digit `Turn 3` about
 * 34px), set 4px off its line; 8% of the strip's 560px minimum width is about 45px, so two-digit
 * labels stay apart even at the narrowest the strip draws. (The previous figure, 4%, was sized to
 * the 9px label this strip used to carry.) `traceLanes.test.ts` pins the exact behaviour at the
 * boundary itself. */
export const TRACE_TURN_LABEL_MIN_GAP_PERCENT = 8;

/** PROVENANCE: NONE -- a chosen size. The band above the three lanes where the turn-boundary
 * labels sit: one 11px label on a 14px line, plus a 2px gap to the first lane's hairline. The
 * band belongs to the strip's own horizontally scrolling container, so a label scrolls with the
 * boundary it names (a label hung above the container would be clipped by it: `overflow-x: auto`
 * computes `overflow-y: auto` too). */
export const TRACE_TURN_LABEL_BAND_PX = 16;

// ---------------------------------------------------------------------------------------
// Lane assignment -- a total record over `TraceSpanKind` (Constraint 6: client-invented union,
// no `kinds.ts` census, just `tsc` exhaustiveness on this object literal's keys).
// ---------------------------------------------------------------------------------------

export type TraceLaneIndex = 0 | 1 | 2;

export type TraceLaneName = "input" | "model" | "tools";

/** PROVENANCE: observability.md §4.3's own three-lane table (Input/Model/Tools) -- input=0,
 * model=1, tool=2, compaction=1 -- compaction draws "across the Model lane" (§4.3's own words:
 * "this is where the log stops being continuous in the model's view"), sharing lane 1 with
 * ordinary model spans rather than taking a fourth lane. */
export const TRACE_LANE: Record<TraceSpanKind, TraceLaneIndex> = {
  input: 0,
  model: 1,
  tool: 2,
  compaction: 1,
};

/** PROVENANCE: NONE -- lane index-to-name labels, not tuned values (`DATA_ATTRIBUTES`'s own
 * precedent, `web/src/constants.ts`); the ordering itself is {@link TRACE_LANE}'s. */
export const TRACE_LANE_NAME: Record<TraceLaneIndex, TraceLaneName> = {
  0: "input",
  1: "model",
  2: "tools",
};

/** PROVENANCE: NONE -- the words printed in the label gutter, sentence case (no uppercase
 * eyebrows, docs/plans/ui-mac-native-plan.md "Type"). Kept apart from {@link TRACE_LANE_NAME},
 * whose lowercase strings are `data-trace-lane` hook values the e2e suite reads. */
export const TRACE_LANE_LABEL: Record<TraceLaneIndex, string> = {
  0: "Input",
  1: "Model",
  2: "Tools",
};

// ---------------------------------------------------------------------------------------
// x/width from the domain -- the ordinal axis's own domain (one equal-width slot per STEP,
// §4.2's own words: "one equal-width slot per step, real time discarded" -- deliberately NOT
// deepseek's per-record ordinal, because a step here can hold several spans (one model span,
// several tool spans) and slotting each individually would make the ordinal axis exactly as
// crowded as the timed one).
// ---------------------------------------------------------------------------------------

/** The ordinal bucket a span belongs to: its own step (`turn:step`), or -- for the one span kind
 * with no step at all, compaction (§3.1: `CompactionStarted` carries a `range`, not a `StepId`)
 * -- a bucket of its own, keyed by `Seq` so two compactions never collide. */
export function ordinalBucketKey(span: TraceSpan): string {
  return span.step !== null ? `${span.step.turn}:${span.step.step}` : `compaction:${span.seq}`;
}

/** Every distinct ordinal bucket, in FIRST-APPEARANCE order over `spans` -- `TraceLog.spans()`
 * hands back spans in the order its own fold pushed them (chronological, by construction), so
 * first-appearance order is chronological order without this function re-sorting anything. */
export function ordinalBuckets(spans: readonly TraceSpan[]): readonly string[] {
  const seen = new Set<string>();
  const order: string[] = [];
  for (const span of spans) {
    const key = ordinalBucketKey(span);
    if (!seen.has(key)) {
      seen.add(key);
      order.push(key);
    }
  }
  return order;
}

export interface TraceDomain {
  readonly start: number;
  readonly end: number;
}

export interface SpanExtent {
  /** 0-100, the span's left edge as a percent of the domain. */
  readonly leftPercent: number;
  /** 0-100, the span's width as a percent of the domain -- BEFORE the per-side gap and the 2px
   * CSS floor, both of which `spanLeftCss`/`spanWidthCss` below fold in at render time. */
  readonly widthPercent: number;
}

function clampPercent(value: number): number {
  return Math.min(100, Math.max(0, value));
}

/** The span's raw (start, width) fraction of the domain, for either axis. `axis: "time"` is a
 * plain fraction of `[domain.start, domain.end]`; a still-open span (`endAt: null`) extends to
 * `domain.end` -- the rightmost edge of everything this fold has seen -- rather than to
 * `Date.now()`, which this module has no access to (no timer, Global Constraint 14) and does not
 * need: `AppState.appliedCount` already re-renders the strip on every new event, so a live span's
 * bar grows on its own as later events extend `domain.end`, with no ticking clock in this file
 * (§4.10: nothing animates except the live span's pulse). `axis: "sequence"` ignores the
 * domain entirely and slots the span into its own step's equal-width bucket (§4.2). */
export function spanExtent(span: TraceSpan, axis: TraceAxis, domain: TraceDomain, buckets: readonly string[]): SpanExtent {
  if (axis === "sequence") {
    const width = 100 / Math.max(1, buckets.length);
    const index = buckets.indexOf(ordinalBucketKey(span));
    const left = (index === -1 ? 0 : index) * width;
    return { leftPercent: clampPercent(left), widthPercent: width };
  }
  const domainWidth = domain.end - domain.start;
  if (!(domainWidth > 0)) {
    // A domain with no width at all (every span instantaneous, at the same instant) -- one full-
    // width slot rather than a division by zero (the same "no negative, no NaN" honesty
    // `clampNonNegative` applies in `projection/trace.ts`).
    return { leftPercent: 0, widthPercent: 100 };
  }
  const effectiveEnd = Math.max(span.endAt ?? domain.end, span.startAt);
  const left = ((span.startAt - domain.start) / domainWidth) * 100;
  const width = ((effectiveEnd - span.startAt) / domainWidth) * 100;
  return { leftPercent: clampPercent(left), widthPercent: Math.max(0, width) };
}

/** The per-side gap, as a CSS length string mixing a domain-relative percent with an absolute
 * 1px cap (§2.3's own formula, {@link TRACE_SPAN_GAP_FRACTION}'s citation) -- resolved by the
 * BROWSER against the strip's actual rendered width, which is why this stays a string rather
 * than a number this module could finish computing itself. */
export function spanGapCss(widthPercent: number): string {
  const gapPercent = Math.max(0, widthPercent) * TRACE_SPAN_GAP_FRACTION;
  return `min(${gapPercent.toFixed(4)}%, 1px)`;
}

/** `left: calc(leftPercent% + gap)` -- the gap pushes the bar in from the shared boundary with
 * its left neighbour, same as `spanWidthCss` pulls the same amount off each side. */
export function spanLeftCss(extent: SpanExtent): string {
  return `calc(${extent.leftPercent.toFixed(4)}% + ${spanGapCss(extent.widthPercent)})`;
}

/** `width: max(2px, calc(widthPercent% - gap - gap))` -- deepseek's own CSS floor (§2.3),
 * verbatim: `{@link TRACE_SPAN_MIN_WIDTH_PX}` is the number this formula embeds, and the actual
 * flooring happens in the BROWSER's `max()`, not in this module's own arithmetic (this file's
 * header, and {@link TRACE_SPAN_MIN_WIDTH_PX}'s own doc, explain why: only the browser knows the
 * strip's real rendered pixel width). A layer-1 test asserts this formula's TEXT is correct for
 * a known `widthPercent`, which is the most a DOM-free test can prove about a floor CSS enforces
 * at layout time. */
export function spanWidthCss(extent: SpanExtent): string {
  const gap = spanGapCss(extent.widthPercent);
  return `max(${TRACE_SPAN_MIN_WIDTH_PX}px, calc(${extent.widthPercent.toFixed(4)}% - ${gap} - ${gap}))`;
}

// ---------------------------------------------------------------------------------------
// Overlap stacking -- concurrent tool calls (`step.rs`'s own overlap-vs-causal-order rule) can
// share one lane at the same time; this greedily assigns each a non-colliding depth, the same
// interval-coloring shape `addToolInterval`'s union sweep in `projection/trace.ts` already uses
// for the STATS half of the identical fact.
// ---------------------------------------------------------------------------------------

/** One depth per span, keyed by `Seq` -- 0 for a span with no live overlap in its own lane at
 * the moment it starts, 1/2/... for each span already occupying a shallower depth at that
 * instant. Spans in DIFFERENT lanes never share a depth computation (a tool span cannot collide
 * with a model span; they are 14px apart already). Processes spans in start-time order within
 * each lane -- ties (identical `startAt`) keep array order, which is `Seq` order because
 * `TraceLog` pushes spans in the order its fold sees them. */
export function stackDepths(spans: readonly TraceSpan[]): ReadonlyMap<Seq, number> {
  const byLane = new Map<TraceLaneIndex, TraceSpan[]>();
  for (const span of spans) {
    const lane = TRACE_LANE[span.kind];
    const list = byLane.get(lane);
    if (list !== undefined) {
      list.push(span);
    } else {
      byLane.set(lane, [span]);
    }
  }
  const depths = new Map<Seq, number>();
  for (const list of byLane.values()) {
    const sorted = [...list].sort((a, b) => a.startAt - b.startAt);
    // `laneOccupiedUntil[depth]` -- the end time of whichever span currently holds that depth.
    const laneOccupiedUntil: number[] = [];
    for (const span of sorted) {
      const end = span.endAt ?? span.startAt;
      let depth = 0;
      while (depth < laneOccupiedUntil.length && (laneOccupiedUntil[depth] ?? Number.NEGATIVE_INFINITY) > span.startAt) {
        depth++;
      }
      laneOccupiedUntil[depth] = end;
      depths.set(span.seq, depth);
    }
  }
  return depths;
}

/** {@link stackDepths}' raw depth, capped at {@link TRACE_STACK_DEPTH_MAX} and turned into the
 * pixel offset {@link TraceTimelineTsx} adds to a span's own lane `top`. Deeper overlaps still
 * render (nothing is dropped); only the visual stagger clamps, so the strip's fixed 50px height
 * is never at the mercy of how many tool calls one batch happens to run concurrently. */
export function stackOffsetPx(depth: number): number {
  return Math.min(Math.max(0, depth), TRACE_STACK_DEPTH_MAX) * TRACE_STACK_DEPTH_OFFSET_PX;
}

// ---------------------------------------------------------------------------------------
// Fill / border -- the colour roles (docs/plans/ui-mac-native-plan.md, "Colour roles (binding)").
// A settled bar is "state is tint": a tinted fill plus the full-strength role colour as its edge,
// one role per lane --
//   Input lane   `--surface-field` fill, `--text-muted` edge. An input is an instantaneous
//                marker (it draws at the 2px floor, so the edge IS the mark), and structure is
//                greyscale.
//   Model lane   `--tint-accent` fill, `--accent` edge.
//   Tools lane   `--tint-good` fill, `--good` edge.
//   compaction   `--tint-steel` fill, `--text-muted` edge. It is drawn across the Model lane but
//                is not a model request: it is the point where the log stops being continuous in
//                the model's view (§4.3), which is structure, so it takes the greyscale tint
//                rather than the Model lane's.
// A failed OR skipped span overrides to `--tint-bad` with a `--danger` edge in every lane (§4.3:
// "a skipped call is a fact about the session, not an absence" -- it gets the same override a
// failure gets, not a silent neutral bar). A LIVE span (in flight) is the one spend of `--live`,
// "something happening right now": solid fill and edge, plus `.seq-tick-live` (`index.css`), the
// one pulsing mark on the page -- which is what makes it findable in a strip of dozens at a
// glance. Failure outranks live: a span that failed is settled.
// ---------------------------------------------------------------------------------------

export interface SpanAppearance {
  /** A `bg-*` Tailwind utility, semantic tokens only (`ui/README.md`'s "no raw hex" rule). */
  readonly fillClass: string;
  /** The same colour as `fillClass`, spelled as a CSS value (`var(--...)`). The two split
   * gradients below are built on it, so a bar that draws a split keeps its own lane or state
   * colour -- a failed bar stays red -- instead of the gradient repainting it. A utility class
   * cannot be assembled at runtime (Tailwind scans source text), which is why this is a second
   * field rather than derived; `traceLanes.test.ts` pins that the two always name one token. */
  readonly fillColor: string;
  /** A `border-*` Tailwind utility, same rule as `fillClass`. */
  readonly borderClass: string;
  /** `true` only for a live span (in flight, not failed, not skipped). Reuses `.seq-tick-live`
   * verbatim when true (`TraceTimeline.tsx`'s own className, not this file's concern -- this
   * flag only decides WHETHER to reach for it). */
  readonly pulse: boolean;
}

const FAILED_APPEARANCE: SpanAppearance = { fillClass: "bg-tint-bad", fillColor: "var(--tint-bad)", borderClass: "border-danger", pulse: false };
const LIVE_APPEARANCE: SpanAppearance = { fillClass: "bg-live", fillColor: "var(--live)", borderClass: "border-live", pulse: true };
const INPUT_APPEARANCE: SpanAppearance = { fillClass: "bg-surface-field", fillColor: "var(--surface-field)", borderClass: "border-muted", pulse: false };
const MODEL_APPEARANCE: SpanAppearance = { fillClass: "bg-tint-accent", fillColor: "var(--tint-accent)", borderClass: "border-accent", pulse: false };
const TOOL_APPEARANCE: SpanAppearance = { fillClass: "bg-tint-good", fillColor: "var(--tint-good)", borderClass: "border-good", pulse: false };
const COMPACTION_APPEARANCE: SpanAppearance = { fillClass: "bg-tint-steel", fillColor: "var(--tint-steel)", borderClass: "border-muted", pulse: false };

export function spanAppearance(span: TraceSpan): SpanAppearance {
  if (span.failed || span.skipped) {
    return FAILED_APPEARANCE;
  }
  if (span.live) {
    return LIVE_APPEARANCE;
  }
  switch (span.kind) {
    case "input":
      return INPUT_APPEARANCE;
    case "model":
      return MODEL_APPEARANCE;
    case "tool":
      return TOOL_APPEARANCE;
    case "compaction":
      return COMPACTION_APPEARANCE;
  }
  // No `default` arm: every `TraceSpanKind` is covered above, so a fifth kind is a compile error
  // here (`ui/` may not import `wire/assertNever`, a VALUE -- Constraint 14's table -- so
  // exhaustive `return`s are this module's own proof, the same shape `Transcript.tsx`'s
  // `causeText` uses).
}

// ---------------------------------------------------------------------------------------
// The two internal splits (§4.3) -- both hard-stop gradients, both gated so an unmeasurable
// split simply does not draw.
// ---------------------------------------------------------------------------------------

function finite(...values: readonly (number | null)[]): boolean {
  return values.every((v) => v !== null && Number.isFinite(v));
}

/** The model bar's TTFT | decode split, as a fraction (0-1) of the span's OWN interval -- never
 * `TTFT.ms ÷ Request.ms` (§0.1 exception 2, §4.3's own citation), because `Request.ms` is the
 * STEP figure and its denominator is not this bar's own width. `null` when the split does not
 * draw: no `firstDeltaAt`, no `endAt` (still live), or a non-finite/out-of-order stamp. */
export function ttftSplitFraction(span: TraceSpan): number | null {
  if (span.endAt === null || span.firstDeltaAt === null) {
    return null;
  }
  if (!finite(span.firstDeltaAt, span.endAt, span.startAt)) {
    return null;
  }
  if (span.firstDeltaAt < span.startAt || span.endAt < span.firstDeltaAt) {
    return null;
  }
  const total = span.endAt - span.startAt;
  if (!(total > 0)) {
    return null;
  }
  return clampPercent(((span.firstDeltaAt - span.startAt) / total) * 100) / 100;
}

/** The tool bar's wait | execute split, at `ApprovalDecided.at` -- gated on an
 * `ApprovalRequested` actually existing for this call (§4.3: "Drawn only when an
 * `ApprovalRequested` for that call exists"), which `approvalRequestedAt !== null` proves. */
export function approvalSplitFraction(span: TraceSpan): number | null {
  if (span.endAt === null || span.approvalRequestedAt === null || span.approvalDecidedAt === null) {
    return null;
  }
  if (!finite(span.approvalRequestedAt, span.approvalDecidedAt, span.endAt, span.startAt)) {
    return null;
  }
  if (span.approvalDecidedAt < span.startAt || span.endAt < span.approvalDecidedAt) {
    return null;
  }
  const total = span.endAt - span.startAt;
  if (!(total > 0)) {
    return null;
  }
  return clampPercent(((span.approvalDecidedAt - span.startAt) / total) * 100) / 100;
}

/** The TTFT split's two gradient stop colours, both over the bar's own fill (`fill`, a CSS value:
 * {@link SpanAppearance.fillColor}) and never a raw hex (`ui/README.md`'s binding rule) -- the
 * TTFT half mixed further toward the page background (§4.3: "mixed 54% toward the page
 * background", deepseek's own figure, cited where it is used), the decode half plain `fill`.
 * Returned as a ready `background` CSS value (a hard-stop `linear-gradient`, §4.3's own
 * "hard-stop gradient" mechanism) so `TraceTimeline.tsx` only ever writes one `style.background`
 * per bar. */
export function ttftGradientCss(fraction: number, fill: string): string {
  const stopPercent = (fraction * 100).toFixed(2);
  const ttftColor = `color-mix(in srgb, ${fill} 46%, var(--surface-page))`;
  return `linear-gradient(to right, ${ttftColor} 0%, ${ttftColor} ${stopPercent}%, ${fill} ${stopPercent}%, ${fill} 100%)`;
}

/** The approval split's wait-half hatch: a repeating diagonal hairline pattern in the same visual
 * family as `.strata-band` (`index.css`), drawn in `--text-muted` over `fill` (a CSS value:
 * {@link SpanAppearance.fillColor}) -- `--rule-strong`, `.strata-band`'s own hatch colour, is
 * nearly the tint's own lightness on a light page and would not show. Built inline rather than as
 * a stylesheet rule because this module's own file list does not include `index.css`. One
 * `background` value of two layers: the hatch, sized to `[0, stopPercent]` of the bar and not
 * repeated, over plain `fill` for the whole bar -- so only the wait half is hatched and the
 * execute half stays plain. */
export function approvalGradientCss(fraction: number, fill: string): string {
  const stopPercent = (fraction * 100).toFixed(2);
  const hatch = "repeating-linear-gradient(100deg, color-mix(in srgb, var(--text-muted) 55%, transparent) 0 1px, transparent 1px 5px)";
  return `${hatch} 0 0 / ${stopPercent}% 100% no-repeat, ${fill}`;
}

// ---------------------------------------------------------------------------------------
// Turn boundaries -- label elision. Two boundaries closer together than
// `TRACE_TURN_LABEL_MIN_GAP_PERCENT` of the domain would overlap their own turn-number text; the
// later one's label is elided (the boundary LINE still draws -- only the number is dropped).
// ---------------------------------------------------------------------------------------

export interface TurnBoundaryLayout {
  readonly turn: TraceTimelineData["turnBoundaries"][number]["turn"];
  readonly leftPercent: number;
  /** `false` when this boundary's own turn-number label was elided for crowding -- the vertical
   * line itself always draws regardless. */
  readonly showLabel: boolean;
}

/** `boundaries` in the order `TraceLog.spans()` already returns them (turn order, §5's own
 * `turns().map(...)`) -- this function does not re-sort; a caller handing over an unsorted list
 * gets elision decided against the WRONG neighbour, which is a caller defect, not this
 * function's to silently repair. */
export function turnBoundaryLayout(boundaries: TraceTimelineData["turnBoundaries"], domain: TraceDomain): readonly TurnBoundaryLayout[] {
  const domainWidth = domain.end - domain.start;
  let lastShownPercent: number | null = null;
  return boundaries.map((boundary) => {
    const leftPercent = domainWidth > 0 ? clampPercent(((boundary.at - domain.start) / domainWidth) * 100) : 0;
    const crowded = lastShownPercent !== null && leftPercent - lastShownPercent < TRACE_TURN_LABEL_MIN_GAP_PERCENT;
    if (!crowded) {
      lastShownPercent = leftPercent;
    }
    return { turn: boundary.turn, leftPercent, showLabel: !crowded };
  });
}

// ---------------------------------------------------------------------------------------
// The hover surface's own two small strings: an mm:ss.mmm OFFSET from the domain start (the
// rail-vocabulary table's own citation: "the span's own mm:ss.mmm offset ... on hover") and an
// absolute HH:MM:SS.mmm clock reading (the tooltip's own worked
// example, §4.3's "Interaction" paragraph: "10:22:01.234"). Both pure formatting, no
// timezone conversion beyond the host's own local time -- the same thing a person reading a
// wall clock on their own machine would expect, and the harness's own `Timestamp` is already
// host wall-clock epoch ms (events-crate.md §5.1, observability.md §3.1).
// ---------------------------------------------------------------------------------------

function pad(n: number, width: number): string {
  return String(Math.trunc(n)).padStart(width, "0");
}

/** `mm:ss.mmm` elapsed since `domainStart` -- unpadded minutes past 99 (a session that runs for
 * over 99 minutes is not this format's problem to solve by growing a field width nobody reads
 * that far right anyway). Negative input (a span somehow before the domain's own start, which
 * `spans()`'s own `Math.min` over every span makes impossible in practice) clamps to zero rather
 * than printing a sign this format has no room for. */
export function formatOffset(ms: number): string {
  const clamped = Math.max(0, ms);
  const totalMs = Math.round(clamped);
  const minutes = Math.floor(totalMs / 60_000);
  const seconds = Math.floor((totalMs % 60_000) / 1000);
  const millis = totalMs % 1000;
  return `${minutes}:${pad(seconds, 2)}.${pad(millis, 3)}`;
}

/** `HH:MM:SS.mmm`, the host's own local wall clock -- the tooltip's absolute-range half. */
export function formatClockTime(ms: number): string {
  const d = new Date(ms);
  return `${pad(d.getHours(), 2)}:${pad(d.getMinutes(), 2)}:${pad(d.getSeconds(), 2)}.${pad(d.getMilliseconds(), 3)}`;
}
