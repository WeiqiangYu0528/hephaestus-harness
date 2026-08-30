import { describe, expect, it } from "vitest";

import { SESSION_STATUS_LABEL } from "./StatusBar";

describe("SESSION_STATUS_LABEL (spec §6.2's own vocabulary)", () => {
  it("names exactly the five states, no sixth, no dropped one", () => {
    expect(Object.keys(SESSION_STATUS_LABEL).sort()).toEqual(["approval", "failed", "input", "ready", "working"].sort());
  });

  it("uses the spec's own words verbatim", () => {
    expect(SESSION_STATUS_LABEL.approval).toBe("needs approval");
    expect(SESSION_STATUS_LABEL.input).toBe("needs input");
    expect(SESSION_STATUS_LABEL.working).toBe("working");
    expect(SESSION_STATUS_LABEL.failed).toBe("failed");
    expect(SESSION_STATUS_LABEL.ready).toBe("ready");
  });
});
