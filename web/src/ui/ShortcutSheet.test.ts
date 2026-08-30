import { describe, expect, it } from "vitest";

import { SHORTCUTS, sortedTableEntries } from "./ShortcutSheet";
import { NOT_PORTED, PORTED } from "../notported/tables";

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

// web-client-plan.md Task 17 (spec §9): the sheet renders both parity tables, discoverable to
// a human -- pinned here as a layer-1 (no DOM) test the way `SHORTCUTS` itself is pinned above,
// by asserting on the DATA the component maps over rather than on rendered JSX.
describe("ShortcutSheet renders both parity tables (Task 17, spec §9's --keys precedent)", () => {
  it("sortedTableEntries is sorted by affordance key, deterministically (Global Constraint 9)", () => {
    const entries = sortedTableEntries(PORTED);
    const keys = entries.map(([k]) => k);
    const sorted = [...keys].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    expect(keys).toEqual(sorted);
  });

  it("every PORTED row survives sortedTableEntries with its value intact", () => {
    const entries = sortedTableEntries(PORTED);
    expect(entries.length).toBe(Object.keys(PORTED).length);
    for (const [key, value] of entries) {
      expect(PORTED[key as keyof typeof PORTED]).toBe(value);
    }
  });

  it("every NOT_PORTED row survives sortedTableEntries with its reason intact", () => {
    const entries = sortedTableEntries(NOT_PORTED);
    expect(entries.length).toBe(Object.keys(NOT_PORTED).length);
    for (const [key, value] of entries) {
      expect(NOT_PORTED[key as keyof typeof NOT_PORTED]).toBe(value);
    }
  });
});
