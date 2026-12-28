// `traceFormat.ts`'s own test file (observability-plan.md Task 2, "Tests first"): a table per
// formatter, including both anti-rounding-lie boundaries, the gated-group table from §4.6
// (including the all-gated-out `null`), and the provenance sentence naming the right count for a
// partial session. No DOM (Global Constraint 13).
import { describe, expect, it } from "vitest";

import { formatCacheHitPercent, formatTokensPerSecond, traceClockSkewSentence, traceFigureProvenance, traceStatsLine } from "./traceFormat";
import type { TraceStats } from "../projection/trace";

/** A fully-zeroed `TraceStats`, so each test overrides only the fields it cares about rather
 * than repeating all seventeen every time. */
function stats(overrides: Partial<TraceStats> = {}): TraceStats {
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
    cacheReported: false,
    unreportedRequests: 0,
    sessionLevelTokenSamples: 0,
    clockSkew: 0,
    unattributedMetric: 0,
    ...overrides,
  };
}

describe("formatTokensPerSecond", () => {
  it.each([
    [0, "0.0"],
    [0.4, "0.4"],
    [9.94, "9.9"],
    [9.96, "10.0"],
    [10, "10"],
    [10.4, "10"],
    [10.6, "11"],
    [91, "91"],
    [999.6, "1000"],
  ])("%s -> %s", (input, expected) => {
    expect(formatTokensPerSecond(input)).toBe(expected);
  });

  it("never returns a negative or non-finite reading", () => {
    expect(formatTokensPerSecond(-5)).toBe("0");
    expect(formatTokensPerSecond(Number.NaN)).toBe("0");
    expect(formatTokensPerSecond(Number.POSITIVE_INFINITY)).toBe("0");
  });
});

describe("formatCacheHitPercent", () => {
  it("exact 100 only when cacheRead === denominator", () => {
    expect(formatCacheHitPercent(200, 200)).toBe("100");
    expect(formatCacheHitPercent(0, 0 + 1)).not.toBe("100"); // sanity: 0 of 1 is not 100
  });

  it("exact 0 only when cacheRead === 0", () => {
    expect(formatCacheHitPercent(0, 500)).toBe("0");
  });

  it("an ordinary integer percent in between", () => {
    expect(formatCacheHitPercent(50, 200)).toBe("25");
    expect(formatCacheHitPercent(1, 3)).toBe("33"); // 33.33... rounds to 33, not the 100/0 edge
  });

  it("anti-rounding-lie boundary: a ratio that ROUNDS to 100 but is not 100 escalates to one decimal (99.x)", () => {
    // 999 / 1000 = 99.9% -- the plain integer round would print "100", which is a lie.
    const result = formatCacheHitPercent(999, 1000);
    expect(result).not.toBe("100");
    expect(result).toBe("99.9");
  });

  it("anti-rounding-lie boundary: a ratio that ROUNDS to 0 but is not 0 escalates to one decimal (0.x)", () => {
    // 1 / 1000 = 0.1% -- the plain integer round would print "0", which is a lie.
    const result = formatCacheHitPercent(1, 1000);
    expect(result).not.toBe("0");
    expect(result).toBe("0.1");
  });

  it("null when denominator is not positive -- nothing to divide by", () => {
    expect(formatCacheHitPercent(0, 0)).toBeNull();
    expect(formatCacheHitPercent(5, -1)).toBeNull();
  });
});

describe("traceStatsLine -- the gated-group table (§4.6)", () => {
  it("null when every group gates out", () => {
    expect(traceStatsLine(stats(), null)).toBeNull();
  });

  it("the counts group alone", () => {
    expect(traceStatsLine(stats({ turns: 3, steps: 34 }), null)).toBe("3 turns · 34 steps");
  });

  it("the durations group prints THREE independently-gated figures, steps and LLM under separate names", () => {
    const line = traceStatsLine(stats({ steps: 1, stepMs: 428_000, llmMs: 314_000, toolUnionMs: 57_600 }), null);
    expect(line).toContain("steps 7m08s");
    expect(line).toContain("LLM 5m14s");
    expect(line).toContain("tools 57s");
  });

  it("a duration figure that is exactly 0 is omitted, not printed as a zero", () => {
    const line = traceStatsLine(stats({ steps: 1, stepMs: 1000, llmMs: 0, toolUnionMs: 0 }), null);
    expect(line).toContain("steps 1s");
    expect(line).not.toContain("LLM");
    expect(line).not.toContain("tools");
  });

  it("the speed group's two halves, independently gated", () => {
    const line = traceStatsLine(stats({ steps: 1, ttftMs: 2900, ttftSamples: 1, decodeMs: 10_000, decodeTokens: 910 }), null);
    expect(line).toContain("first token 2s avg");
    expect(line).toContain("91 tok/s");
  });

  it("the cache group prints only when cacheReported", () => {
    const reported = traceStatsLine(stats({ steps: 1, cacheReported: true, cacheRead: 97, cacheDenominator: 100 }), null);
    expect(reported).toContain("cache 97%");

    const notReported = traceStatsLine(stats({ steps: 1, cacheReported: false, cacheRead: 0, cacheDenominator: 0 }), null);
    expect(notReported).not.toContain("cache");
  });

  it("the tokens group reads from the SEPARATE token totals, not from TraceStats", () => {
    const line = traceStatsLine(stats({ steps: 1 }), { input: 1_900_000, output: 42_100 });
    expect(line).toContain("1.9M in · 42.1k out");
  });

  it("the tokens group is gated out when both input and output are 0, or totals are null", () => {
    expect(traceStatsLine(stats({ steps: 1 }), { input: 0, output: 0 })).not.toContain("in ·");
    expect(traceStatsLine(stats({ steps: 1 }), null)).not.toContain("in ·");
  });

  it("§4.6's own worked example, groups joined by ' | '", () => {
    const line = traceStatsLine(
      stats({
        turns: 3,
        steps: 34,
        stepMs: 428_000,
        llmMs: 314_000,
        toolUnionMs: 57_600,
        ttftMs: 2900,
        ttftSamples: 1,
        decodeMs: 10_000,
        decodeTokens: 910,
        cacheReported: true,
        cacheRead: 97,
        cacheDenominator: 100,
      }),
      { input: 1_900_000, output: 42_100 },
    );
    expect(line).toBe("3 turns · 34 steps | steps 7m08s · LLM 5m14s · tools 57s | first token 2s avg · 91 tok/s | cache 97% | 1.9M in · 42.1k out");
  });
});

describe("traceClockSkewSentence (§4.8 state 5, Tasks 3-4's own recorded gap)", () => {
  it("is null when clockSkew is zero -- nothing to report", () => {
    expect(traceClockSkewSentence(stats({ clockSkew: 0 }))).toBeNull();
  });

  it("names the count and the exact §4.8 wording, pluralized", () => {
    expect(traceClockSkewSentence(stats({ clockSkew: 2 }))).toBe("2 intervals excluded — clock went backwards");
  });

  it("does not pluralize at exactly one", () => {
    expect(traceClockSkewSentence(stats({ clockSkew: 1 }))).toBe("1 interval excluded — clock went backwards");
  });
});

describe("traceFigureProvenance", () => {
  it("names the sample count for a partial session (some requests excluded)", () => {
    const sentence = traceFigureProvenance("cache", stats({ cacheReported: true, unreportedRequests: 4, cacheRead: 5, cacheDenominator: 20 }));
    expect(sentence).toContain("4 requests excluded");
    expect(sentence).toContain("measured by the harness, from the event log");
  });

  it("says nothing false when a session has zero exclusions", () => {
    const sentence = traceFigureProvenance("cache", stats({ cacheReported: true, unreportedRequests: 0 }));
    expect(sentence).not.toContain("excluded");
    expect(sentence).toContain("measured by the harness, from the event log");
  });

  it("names the summarizer count for a session with session-level Tokens samples", () => {
    const sentence = traceFigureProvenance("tokens", stats({ sessionLevelTokenSamples: 2 }));
    expect(sentence).toContain("2 summarizer requests");
  });

  it("every figure's sentence ends with the exact provenance phrase", () => {
    const figures = ["turns", "steps", "stepMs", "llmMs", "toolUnionMs", "approvalMs", "ttft", "tokPerSec", "cache", "tokens"] as const;
    for (const figure of figures) {
      expect(traceFigureProvenance(figure, stats())).toContain("measured by the harness, from the event log");
    }
  });
});
