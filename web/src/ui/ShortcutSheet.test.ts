import { describe, expect, it } from "vitest";

import { SHORTCUTS } from "./ShortcutSheet";

describe("SHORTCUTS", () => {
  it("names Enter, Shift+Enter, and Esc -- the composer's own bound keys (spec §6.3)", () => {
    const keys = SHORTCUTS.map((s) => s.keys);
    expect(keys).toContain("Enter");
    expect(keys).toContain("Shift+Enter");
    expect(keys).toContain("Esc");
  });

  it("every row has a non-empty description", () => {
    for (const s of SHORTCUTS) {
      expect(s.does.length).toBeGreaterThan(0);
    }
  });

  it("has no duplicate key rows", () => {
    const keys = SHORTCUTS.map((s) => s.keys);
    expect(new Set(keys).size).toBe(keys.length);
  });
});
