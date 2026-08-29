import { describe, expect, it, vi } from "vitest";

import { performEffect } from "./effects";

describe("performEffect", () => {
  it("calls context.reconnect() for a `reconnect` effect", () => {
    const reconnect = vi.fn();
    performEffect({ type: "reconnect" }, { reconnect });
    expect(reconnect).toHaveBeenCalledTimes(1);
  });
});
