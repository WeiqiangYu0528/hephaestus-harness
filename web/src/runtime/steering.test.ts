import { describe, expect, it } from "vitest";

import { ONE_TURN_AT_A_TIME_PLACEHOLDER, escapeIntent, shouldSteer, steeringServed, turnRunningPlaceholder } from "./steering";
import type { Connected } from "./connection";
import type { Capability } from "../wire/generated/Capability";

function connected(served: readonly Capability[]): Connected {
  return {
    capabilities: { served: [...served], not_yet_served: [] },
    protocolVersion: 9,
    schemaVersion: 1,
    serverVersion: "0.1.0",
    workspace: "/repo",
    buildId: "test-build-id",
  };
}

describe("steeringServed", () => {
  it("is false with no handshake at all", () => {
    expect(steeringServed(null)).toBe(false);
  });

  it("is true only when the capability is actually served", () => {
    expect(steeringServed(connected(["steering"]))).toBe(true);
    expect(steeringServed(connected(["turn_execution"]))).toBe(false);
  });
});

describe("shouldSteer (App::submit_line's mid-turn guard)", () => {
  it("requires all three: running, session, and Steering served", () => {
    const served = connected(["steering"]);
    const unserved = connected(["turn_execution"]);
    expect(shouldSteer(served, true, true)).toBe(true);
    expect(shouldSteer(unserved, true, true)).toBe(false);
    expect(shouldSteer(served, false, true)).toBe(false);
    expect(shouldSteer(served, true, false)).toBe(false);
  });
});

describe("escapeIntent (spec §6.3's table, web's inverted last-two order)", () => {
  it("a running turn always interrupts, regardless of the composer's own text", () => {
    expect(escapeIntent(true, false)).toBe("interrupt_turn");
    expect(escapeIntent(true, true)).toBe("interrupt_turn");
  });

  it("idle with a non-empty composer clears it", () => {
    expect(escapeIntent(false, true)).toBe("clear_composer");
  });

  it("idle with an empty composer is a quiet no-op", () => {
    expect(escapeIntent(false, false)).toBe("noop");
  });
});

describe("ONE_TURN_AT_A_TIME_PLACEHOLDER", () => {
  it("states the v1 rule outright", () => {
    expect(ONE_TURN_AT_A_TIME_PLACEHOLDER).toContain("one turn at a time");
  });
});

// F9 fix (design, adversarial review 2026-08-29): "it shows the queued line, the elapsed time,
// and the rule." A pure function of the ONE fact `state.turnRunningSince` carries -- never
// `Date.now()` (which `ui/Composer.tsx`'s render may not call at all, `react-hooks/purity`'s
// own rule) -- so both branches are deterministic and testable with no clock at all.
describe("turnRunningPlaceholder (F9: the rule plus when the turn started)", () => {
  it("falls back to the bare rule sentence when nothing is known yet", () => {
    expect(turnRunningPlaceholder(null)).toBe(ONE_TURN_AT_A_TIME_PLACEHOLDER);
  });

  it("names when the turn started, alongside the rule, when a start time is known", () => {
    const startedAt = new Date("2026-08-29T15:04:12Z").getTime();
    const placeholder = turnRunningPlaceholder(startedAt);
    expect(placeholder).toContain(ONE_TURN_AT_A_TIME_PLACEHOLDER);
    expect(placeholder).toContain(new Date(startedAt).toLocaleTimeString());
    expect(placeholder).not.toBe(ONE_TURN_AT_A_TIME_PLACEHOLDER); // strictly more informative.
  });
});
