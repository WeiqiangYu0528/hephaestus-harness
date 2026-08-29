import { describe, expect, it } from "vitest";

import { ONE_TURN_AT_A_TIME_PLACEHOLDER, escapeIntent, shouldSteer, steeringServed } from "./steering";
import type { Connected } from "./connection";
import type { Capability } from "../wire/generated/Capability";

function connected(served: readonly Capability[]): Connected {
  return {
    capabilities: { served: [...served], not_yet_served: [] },
    protocolVersion: 9,
    schemaVersion: 1,
    serverVersion: "0.1.0",
    workspace: "/repo",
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
