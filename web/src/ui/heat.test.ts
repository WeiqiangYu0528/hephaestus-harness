// The heat gauge's decision, pinned with no DOM at all (Global Constraint 13 -- `vitest.config.ts`
// runs `environment: "node"`; there is no renderer at layer 1). The MARKUP is Playwright's
// territory (`data-heat-gauge`/`data-heat-state` in `ui/Composer.tsx`); everything that decides
// WHICH state, WHAT fill and WHAT the readout says is `ui/heat.ts`, and this file exercises it
// directly -- the same split `Composer.test.ts` already applies to `decideEnterAction`.
import { describe, expect, it } from "vitest";

import { formatTokenCount, HEAT_HOT_PERCENT, HEAT_WARM_PERCENT, heatLabel, heatReading, tokenReadout } from "./heat";

/** One budget, chosen so a percent and a token count are the same number -- every threshold case
 * below then reads as "N tokens of 100" with no arithmetic in the assertion itself. */
const BUDGET = 100;

function at(bodyTokens: number, justCompacted = false) {
  return heatReading({ bodyTokens, bodyBudget: BUDGET, justCompacted });
}

describe("heatReading -- the cold/warm/hot thresholds", () => {
  it("reads cold below the compaction TARGET percent (config.rs's COMPACTION_TARGET_PERCENT)", () => {
    expect(at(0).state).toBe("cold");
    expect(at(1).state).toBe("cold");
    expect(at(HEAT_WARM_PERCENT - 1).state).toBe("cold");
  });

  it("turns warm AT the target percent, not one token after it", () => {
    expect(at(HEAT_WARM_PERCENT).state).toBe("warm");
    expect(at(HEAT_HOT_PERCENT - 1).state).toBe("warm");
  });

  it("turns hot AT the preventive TRIGGER percent -- the threshold the harness itself fires on", () => {
    expect(at(HEAT_HOT_PERCENT).state).toBe("hot");
    expect(at(99).state).toBe("hot");
    expect(at(100).state).toBe("hot");
  });

  it("names the harness's own two constants as its boundaries, not two numbers picked for a bar", () => {
    // `crates/core/src/config.rs`: COMPACTION_TARGET_PERCENT = 60, COMPACTION_TRIGGER_PERCENT = 85.
    expect(HEAT_WARM_PERCENT).toBe(60);
    expect(HEAT_HOT_PERCENT).toBe(85);
  });

  it("clamps a body over its budget to a full bar rather than overflowing the track", () => {
    const over = at(250);
    expect(over.fill).toBe(1);
    expect(over.percent).toBe(100);
    expect(over.state).toBe("hot");
  });

  it("reports fill and percent as the same fraction, so the bar and the readout cannot disagree", () => {
    const reading = at(71);
    expect(reading.fill).toBeCloseTo(0.71, 10);
    expect(reading.percent).toBe(71);
  });
});

describe("heatReading -- quenched, after a compaction sample", () => {
  it("reads quenched whenever a compaction is the newest thing that happened, at any level", () => {
    expect(at(10, true).state).toBe("quenched");
    expect(at(70, true).state).toBe("quenched");
    expect(at(95, true).state).toBe("quenched");
  });

  it("still carries the post-compaction fill, so the drop is a real reading and not an empty bar", () => {
    const quenched = at(40, true);
    expect(quenched.fill).toBeCloseTo(0.4, 10);
    expect(quenched.percent).toBe(40);
  });
});

describe("heatReading -- the honest unknown (the plan: the gauge never guesses a budget)", () => {
  it("reads unknown with no configured window, whatever the body holds", () => {
    expect(heatReading({ bodyTokens: 120_000, bodyBudget: null, justCompacted: false })).toEqual({
      state: "unknown",
      fill: null,
      percent: null,
      reason: "no_window",
    });
  });

  it("reads unknown before the first token sample, rather than a fabricated 0 %", () => {
    expect(heatReading({ bodyTokens: null, bodyBudget: 200_000, justCompacted: false }).state).toBe("unknown");
  });

  it("names its reason: no_window when the budget itself is unknown, no_usage when only the sample is missing (defect fix)", () => {
    expect(heatReading({ bodyTokens: 120_000, bodyBudget: null, justCompacted: false })).toMatchObject({ reason: "no_window" });
    expect(heatReading({ bodyTokens: null, bodyBudget: 200_000, justCompacted: false })).toMatchObject({ reason: "no_usage" });
  });

  it("no_window wins over no_usage when BOTH facts are missing -- the more fundamental gap", () => {
    expect(heatReading({ bodyTokens: null, bodyBudget: null, justCompacted: false })).toMatchObject({ reason: "no_window" });
  });

  it("unknown OUTRANKS quenched: a drop needs a fill to drop from", () => {
    expect(heatReading({ bodyTokens: 1_000, bodyBudget: null, justCompacted: true }).state).toBe("unknown");
  });

  it("refuses a zero, negative or non-finite budget instead of dividing by it", () => {
    for (const bodyBudget of [0, -1, Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(heatReading({ bodyTokens: 10, bodyBudget, justCompacted: false }).state).toBe("unknown");
    }
  });

  it("refuses a negative or non-finite body count for the same reason", () => {
    for (const bodyTokens of [-1, Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(heatReading({ bodyTokens, bodyBudget: BUDGET, justCompacted: false }).state).toBe("unknown");
    }
  });
});

describe("heatReading -- the real App.tsx composition, now that bodyBudget is a real wire value (ctx-window-plan.md Task 4)", () => {
  // A 1000-token budget, not the abstracted BUDGET=100 above -- this is `App.tsx`'s own shape
  // once `SessionSummary.context_window` is real: `bodyBudget` is the session's configured
  // window, `bodyTokens` is `latestTokens.input + cache_read + cache_write` (App.tsx's own sum).
  const bodyBudget = 1000;

  it("55% of a real 1000-token budget reads cold", () => {
    expect(heatReading({ bodyTokens: 550, bodyBudget, justCompacted: false }).state).toBe("cold");
  });

  it("70% of a real 1000-token budget reads warm", () => {
    expect(heatReading({ bodyTokens: 700, bodyBudget, justCompacted: false }).state).toBe("warm");
  });

  it("90% of a real 1000-token budget reads hot", () => {
    expect(heatReading({ bodyTokens: 900, bodyBudget, justCompacted: false }).state).toBe("hot");
  });

  it("a known budget alone does not light the gauge -- usage is needed too, honestly unknown until the first sample", () => {
    expect(heatReading({ bodyTokens: null, bodyBudget, justCompacted: false }).state).toBe("unknown");
  });
});

describe("heatLabel", () => {
  it("says the plan's own words -- 'no window' -- when the budget itself is unknown", () => {
    expect(heatLabel(heatReading({ bodyTokens: 1, bodyBudget: null, justCompacted: false }))).toBe("no window");
  });

  it("says 'no usage yet' -- not 'no window' -- when a real budget IS known but no sample has arrived (defect fix)", () => {
    expect(heatLabel(heatReading({ bodyTokens: null, bodyBudget: 200_000, justCompacted: false }))).toBe("no usage yet");
  });

  it("says the percent when there is one", () => {
    expect(heatLabel(at(71))).toBe("71%");
    expect(heatLabel(at(0))).toBe("0%");
  });
});

describe("formatTokenCount", () => {
  it("keeps whole tokens under a thousand", () => {
    expect(formatTokenCount(0)).toBe("0");
    expect(formatTokenCount(4)).toBe("4");
    expect(formatTokenCount(999)).toBe("999");
  });

  it("drops a trailing .0 so 1000 reads 1k, not 1.0k", () => {
    expect(formatTokenCount(1_000)).toBe("1k");
    expect(formatTokenCount(200_000)).toBe("200k");
  });

  it("keeps one decimal place where it says something", () => {
    expect(formatTokenCount(12_400)).toBe("12.4k");
    expect(formatTokenCount(1_460_000)).toBe("1.5M");
  });

  it("never renders a nonsense count as a number", () => {
    expect(formatTokenCount(Number.NaN)).toBe("—");
    expect(formatTokenCount(-1)).toBe("—");
  });
});

describe("tokenReadout", () => {
  it("is null before the first sample -- the reducer's own honest null, carried through", () => {
    expect(tokenReadout(null)).toBeNull();
  });

  it("names both halves of the fold in the compact form", () => {
    expect(tokenReadout({ input: 12_400, output: 3_100 })).toBe("12.4k in · 3.1k out");
  });
});
