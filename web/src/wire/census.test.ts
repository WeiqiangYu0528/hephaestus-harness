import { describe, expect, it } from "vitest";

import { census } from "./census";
import { JOURNAL_KINDS, SURFACE_KINDS } from "./generated/kinds";

function fixtureTable(kinds: readonly string[]): Record<string, unknown> {
  return Object.fromEntries(kinds.map((kind) => [kind, kind]));
}

describe("census", () => {
  it("passes when a fixture table's keys exactly match SURFACE_KINDS", () => {
    expect(() => census(fixtureTable(SURFACE_KINDS), SURFACE_KINDS, "SURFACE_TABLE")).not.toThrow();
  });

  it("passes when a fixture table's keys exactly match JOURNAL_KINDS", () => {
    expect(() => census(fixtureTable(JOURNAL_KINDS), JOURNAL_KINDS, "JOURNAL_TABLE")).not.toThrow();
  });

  it("fails when a key is removed from the table", () => {
    const table = fixtureTable(SURFACE_KINDS);
    delete table[SURFACE_KINDS[0]];
    expect(() => census(table, SURFACE_KINDS, "SURFACE_TABLE")).toThrow(/missing/);
  });

  it("fails when an extra key is added to the table", () => {
    const table = fixtureTable(SURFACE_KINDS);
    table.bogus_extra_kind = true;
    expect(() => census(table, SURFACE_KINDS, "SURFACE_TABLE")).toThrow(/extra/);
  });
});
