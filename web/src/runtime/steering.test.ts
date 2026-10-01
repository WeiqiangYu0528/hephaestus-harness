import { describe, expect, it } from "vitest";

import {
  ONE_TURN_AT_A_TIME_PLACEHOLDER,
  STEER_WHILE_RUNNING_PLACEHOLDER,
  escapeIntent,
  shouldSteer,
  steeringServed,
  turnRunningPlaceholder,
} from "./steering";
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

// The polish pass (2026-10-01) retired the composer's stale running placeholder, "one turn at a
// time (v1) -- running since 8:33:53 PM": typing while a turn runs STEERS it (`shouldSteer`), and the
// composer's primary button already reads "Steer". The constant below is no longer shown anywhere;
// it is still exported only because `runtime/store.ts` re-exports it by name.
describe("ONE_TURN_AT_A_TIME_PLACEHOLDER (retired from the composer, still exported for the store's re-export)", () => {
  it("still states the v1 rule outright", () => {
    expect(ONE_TURN_AT_A_TIME_PLACEHOLDER).toContain("one turn at a time");
  });
});

describe("STEER_WHILE_RUNNING_PLACEHOLDER -- what the composer says while a turn runs", () => {
  it("is the sentence the polish pass asked for, with a real ellipsis", () => {
    expect(STEER_WHILE_RUNNING_PLACEHOLDER).toBe("Steer the agent while it works…");
  });

  it("says nothing of the retired v1 rule or of a start time", () => {
    expect(STEER_WHILE_RUNNING_PLACEHOLDER).not.toContain("one turn at a time");
    expect(STEER_WHILE_RUNNING_PLACEHOLDER).not.toContain("(v1)");
    expect(STEER_WHILE_RUNNING_PLACEHOLDER).not.toContain("running since");
  });

  it("agrees with the composer's own button: typing mid-turn steers, so the placeholder says Steer", () => {
    expect(STEER_WHILE_RUNNING_PLACEHOLDER.startsWith("Steer")).toBe(true);
    expect(shouldSteer(connected(["steering"]), true, true)).toBe(true);
  });
});

// Until the polish pass this was "the rule plus when the turn started" (F9 fix, design,
// adversarial review 2026-08-29). It is now one fixed sentence: the clock-start suffix went with
// the stale rule it was appended to, and the sidebar's card carries the duration ("Working 5m").
describe("turnRunningPlaceholder", () => {
  it("is STEER_WHILE_RUNNING_PLACEHOLDER", () => {
    expect(turnRunningPlaceholder()).toBe(STEER_WHILE_RUNNING_PLACEHOLDER);
  });

  it("takes no start time and never reads the v1 rule or a 'running since' clock time", () => {
    expect(turnRunningPlaceholder.length).toBe(0);
    const placeholder = turnRunningPlaceholder();
    expect(placeholder).not.toContain(ONE_TURN_AT_A_TIME_PLACEHOLDER);
    expect(placeholder).not.toContain("running since");
  });
});
