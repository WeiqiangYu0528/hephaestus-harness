// `traceLanes.ts`'s own test file (observability-plan.md Task 3, "Tests first"): the lane map is
// total over `TraceSpan["kind"]`; width math for a three-span domain including the 2px floor's
// own FORMULA (the actual pixel flooring is CSS's `max()`, resolved at render time -- this file
// pins the string that formula produces, which is the most a layer-1, no-DOM test can prove
// about it, `traceLanes.ts`'s own header doc); the TTFT split's four gate failures each yield no
// split; every span state carries the right colour role (docs/plans/ui-mac-native-plan.md) and
// both split gradients follow it; turn-boundary label elision at its own boundary. No DOM
// (Global Constraint 13).
import { describe, expect, it } from "vitest";

import type { TraceSpan, TraceSpanKind } from "../projection/trace";
import type { Seq } from "../wire/generated/Seq";
import type { StepId } from "../wire/generated/StepId";
import type { TurnId } from "../wire/generated/TurnId";
import {
  approvalGradientCss,
  approvalSplitFraction,
  formatClockTime,
  formatOffset,
  ordinalBucketKey,
  ordinalBuckets,
  spanAppearance,
  spanExtent,
  spanGapCss,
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
  TRACE_TURN_LABEL_MIN_GAP_PERCENT,
  ttftGradientCss,
  ttftSplitFraction,
  turnBoundaryLayout,
} from "./traceLanes";

function seq(n: number): Seq {
  return n as Seq;
}

function turn(n: number): TurnId {
  return n as TurnId;
}

function step(t: number, s: number): StepId {
  return { turn: turn(t), step: s };
}

/** A span with every optional field defaulted to its own "not applicable" value, so each test
 * overrides only what it cares about (`traceFormat.test.ts`'s own `stats(overrides)` pattern). */
function span(overrides: Partial<TraceSpan> & { readonly kind: TraceSpanKind; readonly seq: Seq; readonly startAt: number }): TraceSpan {
  return {
    turn: null,
    step: null,
    call: null,
    endAt: null,
    live: false,
    failed: false,
    skipped: false,
    skipReason: null,
    firstDeltaAt: null,
    approvalRequestedAt: null,
    approvalDecidedAt: null,
    ...overrides,
  };
}

describe("layout constants -- pinned against §2.3/§4.3's own numbers", () => {
  it("matches deepseek's cited figures verbatim", () => {
    expect(TRACE_LANE_PITCH_PX).toBe(14);
    expect(TRACE_SPAN_HEIGHT_PX).toBe(8);
    expect(TRACE_SPAN_MIN_WIDTH_PX).toBe(2);
    expect(TRACE_LABEL_GUTTER_PX).toBe(44);
    expect(TRACE_STRIP_HEIGHT_PX).toBe(50);
  });
});

describe("TRACE_LANE -- total over every TraceSpanKind", () => {
  it("assigns input=0, model=1, tool=2, compaction=1 (sharing the Model lane)", () => {
    expect(TRACE_LANE.input).toBe(0);
    expect(TRACE_LANE.model).toBe(1);
    expect(TRACE_LANE.tool).toBe(2);
    expect(TRACE_LANE.compaction).toBe(1);
  });
});

describe("TRACE_LANE_LABEL -- the words in the label gutter", () => {
  it("is sentence case, one word per lane", () => {
    expect([0, 1, 2].map((lane) => TRACE_LANE_LABEL[lane as 0 | 1 | 2])).toEqual(["Input", "Model", "Tools"]);
  });

  it("names the same lane as the data-trace-lane hook value, so the two cannot drift apart", () => {
    for (const lane of [0, 1, 2] as const) {
      expect(TRACE_LANE_LABEL[lane].toLowerCase()).toBe(TRACE_LANE_NAME[lane]);
    }
  });
});

describe("spanExtent -- the timed axis", () => {
  const domain = { start: 0, end: 1000 };

  it("computes a plain fraction of the domain for a closed span", () => {
    const s = span({ kind: "tool", seq: seq(1), startAt: 100, endAt: 300 });
    const extent = spanExtent(s, "time", domain, []);
    expect(extent.leftPercent).toBeCloseTo(10, 6);
    expect(extent.widthPercent).toBeCloseTo(20, 6);
  });

  it("extends a live span (endAt: null) to the domain's own end, not beyond it", () => {
    const s = span({ kind: "model", seq: seq(1), startAt: 800, endAt: null, live: true });
    const extent = spanExtent(s, "time", domain, []);
    expect(extent.leftPercent).toBeCloseTo(80, 6);
    expect(extent.widthPercent).toBeCloseTo(20, 6);
  });

  it("gives an instantaneous span (startAt === endAt) zero width -- the CSS floor's job, not this function's", () => {
    const s = span({ kind: "input", seq: seq(1), startAt: 500, endAt: 500 });
    const extent = spanExtent(s, "time", domain, []);
    expect(extent.widthPercent).toBe(0);
  });

  it("falls back to one full-width slot when the domain itself has zero width", () => {
    const s = span({ kind: "tool", seq: seq(1), startAt: 500, endAt: 500 });
    const extent = spanExtent(s, "time", { start: 500, end: 500 }, []);
    expect(extent).toEqual({ leftPercent: 0, widthPercent: 100 });
  });

  it("a three-span domain: two sequential spans and one that overlaps both in real time", () => {
    const a = span({ kind: "model", seq: seq(1), startAt: 0, endAt: 200 });
    const b = span({ kind: "tool", seq: seq(2), startAt: 100, endAt: 400 });
    const c = span({ kind: "tool", seq: seq(3), startAt: 500, endAt: 1000 });
    const d = { start: 0, end: 1000 };
    expect(spanExtent(a, "time", d, [])).toEqual({ leftPercent: 0, widthPercent: 20 });
    expect(spanExtent(b, "time", d, [])).toEqual({ leftPercent: 10, widthPercent: 30 });
    expect(spanExtent(c, "time", d, [])).toEqual({ leftPercent: 50, widthPercent: 50 });
  });
});

describe("spanExtent -- the ordinal axis (one equal-width slot per STEP, §4.2)", () => {
  it("slots two spans in the same step into the identical bucket", () => {
    const model = span({ kind: "model", seq: seq(1), startAt: 0, step: step(1, 1) });
    const tool = span({ kind: "tool", seq: seq(2), startAt: 50, step: step(1, 1) });
    const buckets = ordinalBuckets([model, tool]);
    expect(buckets).toEqual(["1:1"]);
    const domain = { start: 0, end: 100 };
    expect(spanExtent(model, "sequence", domain, buckets)).toEqual({ leftPercent: 0, widthPercent: 100 });
    expect(spanExtent(tool, "sequence", domain, buckets)).toEqual({ leftPercent: 0, widthPercent: 100 });
  });

  it("gives a second step its own equal-width slot, real durations discarded", () => {
    const s1 = span({ kind: "model", seq: seq(1), startAt: 0, step: step(1, 1) });
    // A step that took 900 of the 1000ms domain still gets the SAME width slot as the 100ms one.
    const s2 = span({ kind: "model", seq: seq(2), startAt: 100, endAt: 1000, step: step(1, 2) });
    const buckets = ordinalBuckets([s1, s2]);
    const domain = { start: 0, end: 1000 };
    expect(spanExtent(s1, "sequence", domain, buckets).widthPercent).toBeCloseTo(50, 6);
    expect(spanExtent(s2, "sequence", domain, buckets)).toEqual({ leftPercent: 50, widthPercent: 50 });
  });

  it("gives a step-less compaction span its own bucket, keyed by Seq", () => {
    const compaction = span({ kind: "compaction", seq: seq(9), startAt: 0, step: null });
    expect(ordinalBucketKey(compaction)).toBe("compaction:9");
  });
});

describe("spanGapCss / spanLeftCss / spanWidthCss -- the CSS-floor formula", () => {
  it("computes the gap as 8% of the span's own width, capped at 1px", () => {
    expect(spanGapCss(12)).toBe("min(0.9600%, 1px)");
    expect(spanGapCss(0)).toBe("min(0.0000%, 1px)");
  });

  it("builds a left/width calc() pair that embeds the 2px CSS floor verbatim", () => {
    const extent = { leftPercent: 40, widthPercent: 12 };
    expect(spanLeftCss(extent)).toBe("calc(40.0000% + min(0.9600%, 1px))");
    expect(spanWidthCss(extent)).toBe("max(2px, calc(12.0000% - min(0.9600%, 1px) - min(0.9600%, 1px)))");
  });

  it("still emits the max(2px, ...) floor for a zero-width (instantaneous) span", () => {
    const extent = { leftPercent: 50, widthPercent: 0 };
    expect(spanWidthCss(extent)).toBe("max(2px, calc(0.0000% - min(0.0000%, 1px) - min(0.0000%, 1px)))");
  });
});

describe("stackDepths -- overlap stacking within one lane", () => {
  it("gives two sequential (non-overlapping) tool spans the same depth (0)", () => {
    const a = span({ kind: "tool", seq: seq(1), startAt: 0, endAt: 100 });
    const b = span({ kind: "tool", seq: seq(2), startAt: 100, endAt: 200 });
    const depths = stackDepths([a, b]);
    expect(depths.get(seq(1))).toBe(0);
    expect(depths.get(seq(2))).toBe(0);
  });

  it("gives two CONCURRENT tool spans different depths", () => {
    const a = span({ kind: "tool", seq: seq(1), startAt: 0, endAt: 100 });
    const b = span({ kind: "tool", seq: seq(2), startAt: 50, endAt: 150 });
    const depths = stackDepths([a, b]);
    expect(depths.get(seq(1))).toBe(0);
    expect(depths.get(seq(2))).toBe(1);
  });

  it("reuses a depth once its previous occupant has ended", () => {
    const a = span({ kind: "tool", seq: seq(1), startAt: 0, endAt: 50 });
    const b = span({ kind: "tool", seq: seq(2), startAt: 10, endAt: 40 }); // overlaps a -> depth 1
    const c = span({ kind: "tool", seq: seq(3), startAt: 60, endAt: 90 }); // after both -> depth 0
    const depths = stackDepths([a, b, c]);
    expect(depths.get(seq(1))).toBe(0);
    expect(depths.get(seq(2))).toBe(1);
    expect(depths.get(seq(3))).toBe(0);
  });

  it("never lets a tool span collide with a model span's depth computation (separate lanes)", () => {
    const model = span({ kind: "model", seq: seq(1), startAt: 0, endAt: 100 });
    const tool = span({ kind: "tool", seq: seq(2), startAt: 0, endAt: 100 });
    const depths = stackDepths([model, tool]);
    expect(depths.get(seq(1))).toBe(0);
    expect(depths.get(seq(2))).toBe(0);
  });

  it("caps the pixel offset at TRACE_STACK_DEPTH_MAX regardless of how deep the overlap runs", () => {
    expect(stackOffsetPx(0)).toBe(0);
    expect(stackOffsetPx(1)).toBe(2);
    expect(stackOffsetPx(2)).toBe(4);
    expect(stackOffsetPx(5)).toBe(4);
  });
});

describe("spanAppearance -- the colour roles (docs/plans/ui-mac-native-plan.md)", () => {
  const FAILED = { fillClass: "bg-tint-bad", fillColor: "var(--tint-bad)", borderClass: "border-danger", pulse: false };
  const LIVE = { fillClass: "bg-live", fillColor: "var(--live)", borderClass: "border-live", pulse: true };

  it("draws a settled tool span in --tint-good with a --good edge", () => {
    const s = span({ kind: "tool", seq: seq(1), startAt: 0, live: false });
    expect(spanAppearance(s)).toEqual({ fillClass: "bg-tint-good", fillColor: "var(--tint-good)", borderClass: "border-good", pulse: false });
  });

  it("draws a settled model span in --tint-accent with an --accent edge", () => {
    const s = span({ kind: "model", seq: seq(1), startAt: 0, live: false });
    expect(spanAppearance(s)).toEqual({ fillClass: "bg-tint-accent", fillColor: "var(--tint-accent)", borderClass: "border-accent", pulse: false });
  });

  it("puts the Input lane on --surface-field with a --text-muted edge -- a marker is structure, and structure is greyscale", () => {
    const s = span({ kind: "input", seq: seq(1), startAt: 0 });
    expect(spanAppearance(s)).toEqual({ fillClass: "bg-surface-field", fillColor: "var(--surface-field)", borderClass: "border-muted", pulse: false });
  });

  it("draws a settled compaction span as structure -- --tint-steel, a --text-muted edge -- not as a model request", () => {
    const s = span({ kind: "compaction", seq: seq(1), startAt: 0, live: false });
    expect(spanAppearance(s)).toEqual({ fillClass: "bg-tint-steel", fillColor: "var(--tint-steel)", borderClass: "border-muted", pulse: false });
  });

  it("spends --live on a live span in every lane, and only a live span pulses", () => {
    for (const kind of ["model", "tool", "compaction"] as const) {
      expect(spanAppearance(span({ kind, seq: seq(1), startAt: 0, live: true }))).toEqual(LIVE);
      expect(spanAppearance(span({ kind, seq: seq(2), startAt: 0, live: false })).pulse).toBe(false);
    }
  });

  it("overrides a failed span to --tint-bad with a --danger edge in every lane", () => {
    for (const kind of ["input", "model", "tool", "compaction"] as const) {
      expect(spanAppearance(span({ kind, seq: seq(1), startAt: 0, failed: true }))).toEqual(FAILED);
    }
  });

  it("lets a failure outrank live -- a span that failed is settled, so it never pulses", () => {
    const s = span({ kind: "tool", seq: seq(1), startAt: 0, failed: true, live: true });
    expect(spanAppearance(s)).toEqual(FAILED);
  });

  it("overrides a skipped tool call the same way -- a fact about the session, not an absence", () => {
    const s = span({ kind: "tool", seq: seq(1), startAt: 0, skipped: true });
    expect(spanAppearance(s)).toEqual(FAILED);
  });

  /** Every appearance `spanAppearance` can return: each kind settled and live, plus failed. */
  function everyAppearance() {
    const out: ReturnType<typeof spanAppearance>[] = [];
    for (const kind of ["input", "model", "tool", "compaction"] as const) {
      out.push(spanAppearance(span({ kind, seq: seq(1), startAt: 0, live: false })));
      out.push(spanAppearance(span({ kind, seq: seq(1), startAt: 0, live: true })));
      out.push(spanAppearance(span({ kind, seq: seq(1), startAt: 0, failed: true })));
    }
    return out;
  }

  it("names ONE token in fillClass and fillColor -- the gradients are built on fillColor, the bar on fillClass", () => {
    for (const appearance of everyAppearance()) {
      expect(appearance.fillColor).toBe(`var(--${appearance.fillClass.replace(/^bg-/, "")})`);
    }
  });

  it("never names the retired heat/steel aliases (--tint-steel is a live token, not one of them)", () => {
    const retired = /heat|(?<!tint-)steel/;
    for (const appearance of everyAppearance()) {
      for (const value of [appearance.fillClass, appearance.fillColor, appearance.borderClass]) {
        expect(value).not.toMatch(retired);
      }
    }
  });
});

describe("ttftSplitFraction -- the four gate failures each yield no split", () => {
  const base = { kind: "model" as const, seq: seq(1), startAt: 0, endAt: 1000 };

  it("draws at the real fraction of the MODEL interval when every stamp is present and ordered", () => {
    const s = span({ ...base, firstDeltaAt: 250 });
    expect(ttftSplitFraction(s)).toBeCloseTo(0.25, 6);
  });

  it("gate 1: no split for a live span (endAt: null)", () => {
    const s = span({ ...base, endAt: null, firstDeltaAt: 250, live: true });
    expect(ttftSplitFraction(s)).toBeNull();
  });

  it("gate 2: no split when no StreamDelta ever arrived (firstDeltaAt: null)", () => {
    const s = span({ ...base, firstDeltaAt: null });
    expect(ttftSplitFraction(s)).toBeNull();
  });

  it("gate 3: no split for a non-finite stamp", () => {
    const s = span({ ...base, firstDeltaAt: Number.NaN });
    expect(ttftSplitFraction(s)).toBeNull();
  });

  it("gate 4: no split when firstDeltaAt falls outside [startAt, endAt] (out of order)", () => {
    const before = span({ ...base, firstDeltaAt: -10 });
    const after = span({ ...base, firstDeltaAt: 1010 });
    expect(ttftSplitFraction(before)).toBeNull();
    expect(ttftSplitFraction(after)).toBeNull();
  });
});

describe("approvalSplitFraction -- gated on ApprovalRequested existing at all", () => {
  const base = { kind: "tool" as const, seq: seq(1), startAt: 0, endAt: 1000 };

  it("draws at ApprovalDecided's own fraction when both stamps exist", () => {
    const s = span({ ...base, approvalRequestedAt: 100, approvalDecidedAt: 400 });
    expect(approvalSplitFraction(s)).toBeCloseTo(0.4, 6);
  });

  it("does not draw when no ApprovalRequested exists for this call", () => {
    const s = span({ ...base, approvalRequestedAt: null, approvalDecidedAt: null });
    expect(approvalSplitFraction(s)).toBeNull();
  });
});

describe("gradients -- ready CSS strings, tokens only (no raw hex)", () => {
  // `ttftGradientCss` takes the bar's own fill (`SpanAppearance.fillColor`) since the lanes
  // stopped sharing one colour: the string below is the same one this test has always pinned --
  // TTFT half = the fill mixed 54% toward the page, decode half = the plain fill -- now spelled
  // for the `--tint-steel` fill (a compaction span's) it used to be hard-wired to.
  it("builds the TTFT hard-stop gradient", () => {
    expect(ttftGradientCss(0.25, "var(--tint-steel)")).toBe(
      "linear-gradient(to right, color-mix(in srgb, var(--tint-steel) 46%, var(--surface-page)) 0%, color-mix(in srgb, var(--tint-steel) 46%, var(--surface-page)) 25.00%, var(--tint-steel) 25.00%, var(--tint-steel) 100%)",
    );
  });

  it("builds the TTFT gradient over whatever fill it is given -- a Model bar's is --tint-accent", () => {
    expect(ttftGradientCss(0.25, "var(--tint-accent)")).toBe(
      "linear-gradient(to right, color-mix(in srgb, var(--tint-accent) 46%, var(--surface-page)) 0%, color-mix(in srgb, var(--tint-accent) 46%, var(--surface-page)) 25.00%, var(--tint-accent) 25.00%, var(--tint-accent) 100%)",
    );
  });

  it("builds the approval gradient: the hatch confined to the wait half, over the plain fill", () => {
    const css = approvalGradientCss(0.4, "var(--tint-good)");
    expect(css).toBe(
      "repeating-linear-gradient(100deg, color-mix(in srgb, var(--text-muted) 55%, transparent) 0 1px, transparent 1px 5px) 0 0 / 40.00% 100% no-repeat, var(--tint-good)",
    );
    // `web/tests/e2e/trace.spec.ts` finds the wait split by this marker, and nothing else
    // in the client produces it.
    expect(css).toContain("repeating-linear-gradient");
  });

  it("spells no raw hex colour and none of the retired aliases", () => {
    for (const css of [ttftGradientCss(0.5, "var(--tint-accent)"), approvalGradientCss(0.5, "var(--tint-bad)")]) {
      expect(css).not.toMatch(/#[0-9a-f]{3,8}\b/i);
      expect(css).not.toMatch(/heat|(?<!tint-)steel/);
    }
  });
});

describe("turnBoundaryLayout -- label elision for crowded boundaries", () => {
  const domain = { start: 0, end: 1000 };

  it("shows every label when boundaries are well separated", () => {
    const boundaries = [
      { turn: turn(1), at: 0 },
      { turn: turn(2), at: 500 },
    ];
    const layout = turnBoundaryLayout(boundaries, domain);
    expect(layout.map((b) => b.showLabel)).toEqual([true, true]);
  });

  it("elides a label crowded within the minimum gap of the last SHOWN one", () => {
    const boundaries = [
      { turn: turn(1), at: 0 },
      { turn: turn(2), at: 10 }, // 1% apart, well under the minimum gap
      { turn: turn(3), at: 500 },
    ];
    const layout = turnBoundaryLayout(boundaries, domain);
    expect(layout.map((b) => b.showLabel)).toEqual([true, false, true]);
  });

  it("elides exactly below the minimum gap and shows the label at it", () => {
    // `domain` is 1000 wide, so one percent of it is 10.
    const gapAt = TRACE_TURN_LABEL_MIN_GAP_PERCENT * 10;
    const crowded = turnBoundaryLayout(
      [
        { turn: turn(1), at: 0 },
        { turn: turn(2), at: gapAt - 1 },
      ],
      domain,
    );
    const clear = turnBoundaryLayout(
      [
        { turn: turn(1), at: 0 },
        { turn: turn(2), at: gapAt },
      ],
      domain,
    );
    expect(crowded.map((b) => b.showLabel)).toEqual([true, false]);
    expect(clear.map((b) => b.showLabel)).toEqual([true, true]);
  });

  it("always draws the boundary's own position, elided label or not", () => {
    const boundaries = [
      { turn: turn(1), at: 0 },
      { turn: turn(2), at: 10 },
    ];
    const layout = turnBoundaryLayout(boundaries, domain);
    expect(layout[1]?.leftPercent).toBeCloseTo(1, 6);
  });
});

describe("formatOffset -- mm:ss.mmm", () => {
  it.each([
    [0, "0:00.000"],
    [999, "0:00.999"],
    [1000, "0:01.000"],
    [61_234, "1:01.234"],
    [3_661_000, "61:01.000"],
  ])("formats %ims as %s", (ms, expected) => {
    expect(formatOffset(ms)).toBe(expected);
  });

  it("clamps a negative offset to zero rather than printing a sign", () => {
    expect(formatOffset(-500)).toBe("0:00.000");
  });
});

describe("formatClockTime -- HH:MM:SS.mmm", () => {
  it("zero-pads every field", () => {
    const d = new Date(2026, 0, 1, 1, 2, 3, 4);
    expect(formatClockTime(d.getTime())).toBe("01:02:03.004");
  });
});
