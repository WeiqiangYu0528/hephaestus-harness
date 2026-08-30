import { describe, expect, it } from "vitest";

import { statusFacts } from "./StatusPopover";
import type { Connected } from "../runtime/store";

function connected(overrides: Partial<Connected> = {}): Connected {
  return {
    capabilities: { served: ["sessions", "event_stream", "turn_execution", "models"], not_yet_served: ["approvals", "steering", "compaction"] },
    protocolVersion: 9,
    schemaVersion: 3,
    serverVersion: "0.4.2",
    workspace: "/repo",
    buildId: "test-build-id",
    ...overrides,
  };
}

describe("statusFacts -- Task 15 test 4: set-equality against Connected, not spot-checks", () => {
  it("the served/not_yet_served sets are exactly Connected's own, nothing dropped or added", () => {
    const c = connected();
    const facts = statusFacts(c);
    expect(new Set(facts.served)).toEqual(new Set(c.capabilities.served));
    expect(new Set(facts.notYetServed)).toEqual(new Set(c.capabilities.not_yet_served));
    // Every served capability is DISJOINT from not_yet_served -- proving the passthrough
    // did not accidentally merge or duplicate the two lists.
    expect(facts.served.filter((s) => facts.notYetServed.includes(s))).toEqual([]);
  });

  it("all three version facts, and the workspace, pass through unchanged (not spot-checked, ALL of them)", () => {
    const c = connected({ protocolVersion: 42, schemaVersion: 7, serverVersion: "9.9.9-test", workspace: "/a/b" });
    const facts = statusFacts(c);
    expect(facts.protocolVersion).toBe(c.protocolVersion);
    expect(facts.schemaVersion).toBe(c.schemaVersion);
    expect(facts.serverVersion).toBe(c.serverVersion);
    expect(facts.workspace).toBe(c.workspace);
  });

  it("a null workspace passes through as null, never fabricated", () => {
    expect(statusFacts(connected({ workspace: null })).workspace).toBeNull();
  });

  it("an empty served/not_yet_served roster is rendered honestly as empty, not omitted", () => {
    const facts = statusFacts(connected({ capabilities: { served: [], not_yet_served: [] } }));
    expect(facts.served).toEqual([]);
    expect(facts.notYetServed).toEqual([]);
  });
});
