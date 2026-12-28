// The Trace view's signature element (observability-plan.md Task 3; observability.md §4.3): the
// three-lane Input/Model/Tools strip. Markup only -- every layout decision (which lane, the x/
// width fraction, overlap stacking, fill/border, the two internal splits, turn-boundary label
// elision) is `traceLanes.ts`'s pure, directly-tested half; this file only calls those functions
// and writes their numbers into `style={{ ... }}`, exactly as `ui/App.tsx` computes
// `gridTemplateColumns` inline (Tailwind v4 scans source TEXT for utility classes and cannot
// emit one assembled at runtime -- `traceLanes.ts`'s own header makes the same point).
//
// DECORATIVE, and marked so (§4.9): `aria-hidden="true"` on the whole strip. A screen reader
// cannot use a proportional bar; `ui/TraceSteps.tsx`'s step list immediately below is the
// text-equivalent, first-class surface for the identical data (same rows, same durations, same
// order), so nothing here is reachable only through the picture. Click-to-select is therefore a
// mouse-only enhancement layered on a hidden subtree, not a second way to reach information the
// step list does not already offer -- plain `<div onClick>`, never a focusable control nested
// inside `aria-hidden` (a real anti-pattern this file does not reproduce).
import type { ReactElement } from "react";

import type { TraceAxis, TraceSpan, TraceSpanKind, TraceTimeline as TraceTimelineData } from "../projection/trace";
import type { Seq } from "../wire/generated/Seq";
import {
  approvalGradientCss,
  approvalSplitFraction,
  formatClockTime,
  ordinalBuckets,
  spanAppearance,
  spanExtent,
  spanLeftCss,
  spanWidthCss,
  stackDepths,
  stackOffsetPx,
  TRACE_LABEL_GUTTER_PX,
  TRACE_LANE,
  TRACE_LANE_LABEL,
  TRACE_LANE_NAME,
  TRACE_LANE_PITCH_PX,
  TRACE_SPAN_HEIGHT_PX,
  TRACE_SPAN_MIN_WIDTH_PX,
  TRACE_STRIP_HEIGHT_PX,
  TRACE_TURN_LABEL_BAND_PX,
  ttftGradientCss,
  ttftSplitFraction,
  turnBoundaryLayout,
} from "./traceLanes";
import { formatDuration } from "./toolStats";

/** The whole block's height: the band the turn labels sit in, then the lanes' own 50px. Both the
 * strip and its empty state take it, so the pane's layout does not jump when a first metric
 * lands. */
const BLOCK_HEIGHT_PX = TRACE_TURN_LABEL_BAND_PX + TRACE_STRIP_HEIGHT_PX;

/** The tooltip's own kind word, sentence case (§4.3's worked example: `"Assistant · 10:22:01.234
 * → …"` for a MODEL span -- the request/response cycle's own honest terminator, per
 * `projection/trace.ts`'s header, is the `AssistantMessage`, so the tooltip names the span by
 * what closes it). */
const SPAN_KIND_LABEL: Record<TraceSpanKind, string> = {
  input: "Input",
  model: "Assistant",
  tool: "Tool",
  compaction: "Compaction",
};

/** The hover surface's full sentence (§4.3's "Interaction" paragraph, worked example verbatim in
 * shape): kind, absolute clock range, total, and whichever split this span actually has. A
 * native `title` rather than a custom 500ms-delayed floating tooltip -- `TRACE_TOOLTIP_DELAY_MS`
 * is exported from `traceLanes.ts` for a future custom surface, but this task's own scope is
 * markup over already-tested pure functions, and a native title needs no hook, no positioning
 * math, and no `document`-level listener this component would otherwise be the only hook-bearing
 * file in `ui/`'s pure half to own. Recorded here as the one deliberate interaction
 * simplification against §4.3's own text, not a silent gap. */
function tooltipFor(span: TraceSpan): string {
  const kindLabel = SPAN_KIND_LABEL[span.kind];
  const start = formatClockTime(span.startAt);
  const end = span.endAt !== null ? formatClockTime(span.endAt) : "in progress";
  const total = span.endAt !== null && span.approvalRequestedAt === null ? ` · ${formatDuration(span.endAt - span.startAt)}` : "";
  const ttft =
    span.kind === "model" && span.firstDeltaAt !== null && span.endAt !== null
      ? ` · TTFT ${formatDuration(span.firstDeltaAt - span.startAt)} · decode ${formatDuration(span.endAt - span.firstDeltaAt)}`
      : "";
  const wait = span.kind !== "tool" || span.approvalRequestedAt === null ? ""
    : span.approvalDecidedAt === null ? " · Waiting for approval"
    : ` · approval ${formatDuration(Math.max(0, span.approvalDecidedAt - span.approvalRequestedAt))}`
      + (span.executionMs != null ? ` · run ${formatDuration(span.executionMs)}` : span.live ? " · Running" : "");
  const skip = span.skipped && span.skipReason !== null ? ` · skipped (${span.skipReason})` : "";
  const failed = span.stopped ? " · stopped" : span.failed ? " · failed" : "";
  return `${kindLabel} · ${start} → ${end}${total}${ttft}${wait}${skip}${failed}`;
}

export interface TraceTimelineProps {
  /** `null` only in §4.8 state 1 (no metrics at all yet) -- rendered as the honest empty strip,
   * never an empty set of lanes with nothing said about why. */
  readonly timeline: TraceTimelineData | null;
  readonly axis: TraceAxis;
  /** `null`/`undefined` means "no active search" (§4.5) -- distinct from an empty, non-null
   * `ReadonlySet`, which means "searched, matched nothing" and dims every span. */
  readonly matchedSeqs?: ReadonlySet<Seq> | null;
  readonly selectedSeq?: Seq | null;
  /** Mouse-only (this file's own header doc); optional so a caller with no selection story yet
   * never has to thread a handler it will not call. */
  readonly onSelectSpan?: (seq: Seq) => void;
}

/** §4.8 state 1's own quiet register -- deepseek's `无计时数据` / "No timing data", "one register
 * quieter" (observability.md's own words). Renders at the strip's own full height so the pane's
 * layout does not jump the instant a first metric lands. */
function EmptyStrip(): ReactElement {
  return (
    <div
      aria-hidden="true"
      data-trace-lane="empty"
      className="flex w-full items-center justify-center text-[11px] text-muted"
      style={{ height: BLOCK_HEIGHT_PX }}
    >
      No timing yet — run a turn
    </div>
  );
}

export function TraceTimeline({ timeline, axis, matchedSeqs = null, selectedSeq = null, onSelectSpan }: TraceTimelineProps): ReactElement {
  if (timeline === null) {
    return <EmptyStrip />;
  }

  const domain = { start: timeline.domainStart, end: timeline.domainEnd };
  const buckets = ordinalBuckets(timeline.spans);
  const depths = stackDepths(timeline.spans);
  const boundaries = turnBoundaryLayout(timeline.turnBoundaries, domain);
  const searching = matchedSeqs !== null;

  return (
    // `overflow-x: auto` on the INNER lanes container only, per §4.1's own ruling: "the timeline
    // strip keeps its height and scrolls horizontally inside its own overflow-x: auto
    // container -- it never widens the page." The 44px label gutter stays outside that
    // container, so it never scrolls out of view with the bars. No height is set on the outer
    // row or on the scroller: the inner block carries it, so a scrollbar that does appear
    // (a window narrower than the 560px minimum) adds its own height instead of eating the lanes.
    <div aria-hidden="true" className="flex w-full">
      <div className="flex-none pr-2 text-right text-[11px] text-muted" style={{ width: TRACE_LABEL_GUTTER_PX, paddingTop: TRACE_TURN_LABEL_BAND_PX }}>
        {([0, 1, 2] as const).map((lane) => (
          // A line as tall as a bar centres each word on its lane's bar (a bar hangs from its
          // lane's top edge), and the row is the lane's full pitch, so the words keep the lanes'
          // own spacing.
          <div key={lane} style={{ height: TRACE_LANE_PITCH_PX, lineHeight: `${TRACE_SPAN_HEIGHT_PX}px` }}>
            {TRACE_LANE_LABEL[lane]}
          </div>
        ))}
      </div>
      <div className="slim-scroll min-w-0 flex-1 overflow-x-auto">
        <div className="relative" style={{ minWidth: "560px", height: BLOCK_HEIGHT_PX, paddingTop: TRACE_TURN_LABEL_BAND_PX }}>
          <div className="relative h-full">
            {([0, 1, 2] as const).map((lane) => (
              <div
                key={lane}
                data-trace-lane={TRACE_LANE_NAME[lane]}
                className="absolute inset-x-0 border-t border-rule"
                style={{ top: lane * TRACE_LANE_PITCH_PX, height: TRACE_LANE_PITCH_PX }}
              />
            ))}
            {/* The percent base for every boundary and span: the lanes less
                `TRACE_SPAN_MIN_WIDTH_PX` on the right. A span that starts at the domain's own end
                (a live tool call, the newest input) takes the 2px width floor and so would end 2px
                PAST a 100%-wide base -- enough to raise a horizontal scrollbar under the strip,
                whose height comes out of the lanes. Ending inside the container instead costs
                the scale 2px. */}
            <div className="absolute inset-y-0 left-0" style={{ right: TRACE_SPAN_MIN_WIDTH_PX }}>
              {boundaries.map((boundary) => (
                <div key={String(boundary.turn)} className="absolute inset-y-0 w-px bg-rule-strong" style={{ left: `${boundary.leftPercent}%` }}>
                  {boundary.showLabel ? (
                    // In the band above the lanes, to the right of its line. The line itself stays
                    // inside the lanes: the band is the label's alone.
                    <span className="tnum absolute left-1 text-[11px] leading-[14px] whitespace-nowrap text-muted" style={{ top: -TRACE_TURN_LABEL_BAND_PX }}>
                      Turn {boundary.turn + 1}
                    </span>
                  ) : null}
                </div>
              ))}
              {timeline.spans.map((span) => {
                const extent = spanExtent(span, axis, domain, buckets);
                const appearance = spanAppearance(span);
                const depth = depths.get(span.seq) ?? 0;
                const top = TRACE_LANE[span.kind] * TRACE_LANE_PITCH_PX + stackOffsetPx(depth);
                const ttft = span.kind === "model" ? ttftSplitFraction(span) : null;
                const approval = span.kind === "tool" ? approvalSplitFraction(span) : null;
                // Both splits are drawn over the bar's OWN fill (`appearance.fillColor`), so a bar
                // that draws one keeps its lane or state colour -- a failed bar stays red.
                const background =
                  ttft !== null
                    ? ttftGradientCss(ttft, appearance.fillColor)
                    : approval !== null
                      ? approvalGradientCss(approval, appearance.fillColor)
                      : undefined;
                const matched = !searching || matchedSeqs?.has(span.seq) === true;
                const isError = span.failed || span.skipped;
                return (
                  <div
                    key={span.seq}
                    data-trace-span={span.kind}
                    data-seq={span.seq}
                    data-live={span.live ? "true" : undefined}
                    data-trace-error={isError ? "true" : undefined}
                    data-search-match={searching ? String(matched) : undefined}
                    title={tooltipFor(span)}
                    onClick={onSelectSpan !== undefined ? () => onSelectSpan(span.seq) : undefined}
                    className={[
                      "absolute rounded-[2px] border",
                      appearance.fillClass,
                      appearance.borderClass,
                      appearance.pulse ? "seq-tick-live" : "",
                      onSelectSpan !== undefined ? "cursor-pointer" : "",
                      selectedSeq === span.seq ? "ring-2 ring-accent" : "",
                      !matched ? "opacity-[0.14]" : "",
                    ]
                      .filter((c) => c.length > 0)
                      .join(" ")}
                    style={{
                      top,
                      height: TRACE_SPAN_HEIGHT_PX,
                      left: spanLeftCss(extent),
                      width: spanWidthCss(extent),
                      // `background` overrides the gradient-less spans' own `bg-*` utility ONLY when
                      // a split actually draws (`undefined` leaves the Tailwind class in charge) --
                      // never both at once fighting over the same box.
                      ...(background !== undefined ? { background } : {}),
                    }}
                  />
                );
              })}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
