// `ring.ts`'s own contract, tested with no DOM (Global Constraint 13, `vitest.config.ts`'s
// `environment: "node"`): which tone every `heat.ts` state gets, how the fraction clamps, the
// dash arithmetic, and the two sentences (tooltip and spoken description) that name the reading.
// The ring's MARKUP -- `data-heat-gauge`/`data-heat-state` on its root, the arcs -- is pinned in
// `Composer.test.ts`, beside the component that draws it.
import { describe, expect, it } from "vitest";

import type { HeatReading, HeatState } from "./heat";
import { heatReading } from "./heat";
import {
  RING_CENTER,
  RING_RADIUS,
  RING_SIZE,
  RING_STROKE,
  UNKNOWN_TRACK_DASHES,
  dashFor,
  dashedTrackFor,
  ringAriaLabel,
  ringFor,
  ringTitle,
} from "./ring";
import type { RingTone } from "./ring";

/** A fillable reading with an arbitrary `fill`, bypassing `heatReading` so the clamp tests can
 * feed values `heatReading` itself would never produce. */
function fillable(state: Exclude<HeatState, "unknown">, fill: number): HeatReading {
  return { state, fill, percent: Math.round(fill * 100) };
}

const UNKNOWN_NO_WINDOW: HeatReading = { state: "unknown", fill: null, percent: null, reason: "no_window" };
const UNKNOWN_NO_USAGE: HeatReading = { state: "unknown", fill: null, percent: null, reason: "no_usage" };

describe("ringFor -- every heat state maps to a tone", () => {
  // Every `HeatState`, as the typed key set of a record -- a sixth state added to `heat.ts` is a
  // compile error here too, not just in `ring.ts`.
  const EXPECTED_TONE: { readonly [K in HeatState]: RingTone } = {
    cold: "idle",
    quenched: "idle",
    warm: "warm",
    hot: "hot",
    unknown: "unknown",
  };

  it("maps all five states: cold and quenched idle, warm warm, hot hot, unknown unknown", () => {
    const samples: { readonly [K in HeatState]: HeatReading } = {
      cold: fillable("cold", 0.1),
      quenched: fillable("quenched", 0.3),
      warm: fillable("warm", 0.7),
      hot: fillable("hot", 0.9),
      unknown: UNKNOWN_NO_WINDOW,
    };
    for (const state of Object.keys(EXPECTED_TONE) as HeatState[]) {
      expect(ringFor(samples[state]).tone, state).toBe(EXPECTED_TONE[state]);
    }
  });

  it("agrees with heat.ts's REAL readings end to end, not only with hand-built ones", () => {
    const at = (bodyTokens: number | null, bodyBudget: number | null, justCompacted = false): RingTone =>
      ringFor(heatReading({ bodyTokens, bodyBudget, justCompacted })).tone;
    expect(at(10, 100)).toBe("idle"); // cold
    expect(at(59, 100)).toBe("idle"); // the last cold percent
    expect(at(60, 100)).toBe("warm"); // HEAT_WARM_PERCENT
    expect(at(84, 100)).toBe("warm");
    expect(at(85, 100)).toBe("hot"); // HEAT_HOT_PERCENT
    expect(at(100, 100)).toBe("hot");
    expect(at(95, 100, true)).toBe("idle"); // quenched outranks the thresholds, and is idle
    expect(at(10, null)).toBe("unknown"); // no window
    expect(at(null, 100)).toBe("unknown"); // a window, but no sample yet
  });

  it("carries the reading's own fill as the fraction for every fillable state", () => {
    expect(ringFor(fillable("cold", 0.25))).toEqual({ fraction: 0.25, tone: "idle" });
    expect(ringFor(fillable("warm", 0.7))).toEqual({ fraction: 0.7, tone: "warm" });
    expect(ringFor(fillable("hot", 1))).toEqual({ fraction: 1, tone: "hot" });
    expect(ringFor(fillable("quenched", 0))).toEqual({ fraction: 0, tone: "idle" });
  });
});

describe("ringFor -- the fraction clamps to [0, 1], and unknown reads null", () => {
  it("clamps a fill above 1 down to 1 and a negative fill up to 0", () => {
    expect(ringFor(fillable("hot", 1.7)).fraction).toBe(1);
    expect(ringFor(fillable("cold", -0.4)).fraction).toBe(0);
  });

  it("keeps the tone of the state it was given when it clamps -- a clamp is not a re-classification", () => {
    expect(ringFor(fillable("hot", 3)).tone).toBe("hot");
  });

  it("degrades a non-finite fill (a malformed sample) to null/unknown rather than an arc of undefined length", () => {
    expect(ringFor(fillable("warm", Number.NaN))).toEqual({ fraction: null, tone: "unknown" });
    expect(ringFor(fillable("hot", Number.POSITIVE_INFINITY))).toEqual({ fraction: null, tone: "unknown" });
  });

  it("unknown is null/unknown for BOTH of its causes -- never a 0 standing in for no budget", () => {
    expect(ringFor(UNKNOWN_NO_WINDOW)).toEqual({ fraction: null, tone: "unknown" });
    expect(ringFor(UNKNOWN_NO_USAGE)).toEqual({ fraction: null, tone: "unknown" });
  });
});

describe("the ring's geometry", () => {
  it("is a 16px SVG with a 2px stroke, and the circle's stroke band fits entirely inside it", () => {
    expect(RING_SIZE).toBe(16);
    expect(RING_STROKE).toBe(2);
    expect(RING_CENTER).toBe(8);
    expect(RING_RADIUS).toBe(7);
    // the outer edge of the stroke touches the viewBox edge and never crosses it
    expect(RING_RADIUS + RING_STROKE / 2).toBe(RING_SIZE / 2);
  });
});

describe("dashFor -- the stroke-dasharray arithmetic", () => {
  it("measures the whole circle as 2 * pi * r (rounded to two decimals)", () => {
    expect(dashFor(0, RING_RADIUS).circumference).toBe(43.98);
    expect(dashFor(1, 10).circumference).toBe(62.83);
  });

  it("draws nothing at 0, everything at 1, and half at 0.5", () => {
    expect(dashFor(0, RING_RADIUS)).toEqual({ circumference: 43.98, filled: 0, dasharray: "0 43.98" });
    expect(dashFor(1, RING_RADIUS)).toEqual({ circumference: 43.98, filled: 43.98, dasharray: "43.98 0" });
    expect(dashFor(0.5, RING_RADIUS)).toEqual({ circumference: 43.98, filled: 21.99, dasharray: "21.99 21.99" });
  });

  it("the arc is `fraction` of the circle, and arc + gap always add back up to the circle", () => {
    for (const fraction of [0.01, 0.1, 0.25, 0.333, 0.62, 0.85, 0.999]) {
      const { circumference, filled, dasharray } = dashFor(fraction, RING_RADIUS);
      expect(filled / circumference).toBeCloseTo(fraction, 2);
      const [dash, gap] = dasharray.split(" ").map(Number);
      expect(dash).toBe(filled);
      expect((dash ?? 0) + (gap ?? 0)).toBeCloseTo(circumference, 1);
      expect(gap).toBeGreaterThanOrEqual(0);
    }
  });

  it("clamps a fraction outside [0, 1], and counts a non-finite one as 0", () => {
    expect(dashFor(2, RING_RADIUS)).toEqual(dashFor(1, RING_RADIUS));
    expect(dashFor(-1, RING_RADIUS)).toEqual(dashFor(0, RING_RADIUS));
    expect(dashFor(Number.NaN, RING_RADIUS)).toEqual(dashFor(0, RING_RADIUS));
    expect(dashFor(Number.POSITIVE_INFINITY, RING_RADIUS)).toEqual(dashFor(0, RING_RADIUS));
  });

  it("collapses a non-positive or non-finite radius to a zero-length circle, never NaN", () => {
    for (const radius of [0, -3, Number.NaN, Number.POSITIVE_INFINITY]) {
      const dash = dashFor(0.5, radius);
      expect(dash.circumference, `radius ${radius}`).toBe(0);
      expect(dash.dasharray, `radius ${radius}`).toBe("0 0");
      expect(dash.dasharray).not.toContain("NaN");
    }
  });
});

describe("dashedTrackFor -- the unknown ring's honest, never-zero outline", () => {
  it("is eight equal dashes by default, with the gap as long as the dash", () => {
    expect(UNKNOWN_TRACK_DASHES).toBe(8);
    const track = dashedTrackFor(RING_RADIUS);
    const [dash, gap] = track.split(" ").map(Number);
    expect(dash).toBe(gap);
    // 8 dashes + 8 gaps close back up to the circumference (within the two-decimal rounding)
    expect(16 * (dash ?? 0)).toBeCloseTo(2 * Math.PI * RING_RADIUS, 0);
  });

  it("honours another count, floors a fractional one, and draws at least one dash", () => {
    const four = dashedTrackFor(RING_RADIUS, 4).split(" ").map(Number);
    const eight = dashedTrackFor(RING_RADIUS, 8).split(" ").map(Number);
    expect(four[0]).toBeGreaterThan(eight[0] ?? 0);
    expect(dashedTrackFor(RING_RADIUS, 4.9)).toBe(dashedTrackFor(RING_RADIUS, 4));
    expect(dashedTrackFor(RING_RADIUS, 0)).toBe(dashedTrackFor(RING_RADIUS, 1));
  });

  it("a degenerate radius yields a zero dash, never NaN", () => {
    expect(dashedTrackFor(0)).toBe("0 0");
    expect(dashedTrackFor(Number.NaN)).toBe("0 0");
  });
});

describe("ringTitle -- the tooltip", () => {
  it("says the percent of the context window when there is a reading", () => {
    expect(ringTitle(fillable("warm", 0.62), null)).toBe("62% of the context window");
    expect(ringTitle(fillable("hot", 1), null)).toBe("100% of the context window");
    expect(ringTitle(fillable("cold", 0), null)).toBe("0% of the context window");
  });

  it("says 'no window' with no budget and 'no usage yet' with a budget but no sample -- two facts, two sentences", () => {
    expect(ringTitle(UNKNOWN_NO_WINDOW, null)).toBe("no window");
    expect(ringTitle(UNKNOWN_NO_USAGE, null)).toBe("no usage yet");
  });

  it("appends the session's token total, labelled as a total so it is never mistaken for the live context size", () => {
    expect(ringTitle(fillable("warm", 0.62), "12k in · 3.4k out")).toBe("62% of the context window · session total 12k in · 3.4k out");
    expect(ringTitle(UNKNOWN_NO_WINDOW, "5 in · 2 out")).toBe("no window · session total 5 in · 2 out");
  });
});

describe("ringAriaLabel -- the spoken description, the bar gauge's three sentences unchanged", () => {
  it("names the percent in words", () => {
    expect(ringAriaLabel(fillable("warm", 0.62))).toBe("context heat: 62% of the context window");
  });

  it("never tells a screen reader there is no window for a session that has one and merely has no sample yet", () => {
    expect(ringAriaLabel(UNKNOWN_NO_WINDOW)).toBe("context heat: no context window is configured, so there is no budget to measure");
    expect(ringAriaLabel(UNKNOWN_NO_USAGE)).toBe("context heat: a context window is configured, but no usage has been reported yet");
    expect(ringAriaLabel(UNKNOWN_NO_USAGE)).not.toContain("no context window");
  });
});
