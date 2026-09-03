// skills-plan.md Task 16 (skills.md §10.2): `SkillMenu.tsx`'s own pure data-shaping functions,
// tested with no DOM/renderer -- the same discipline `ModelChip.test.ts` already applies to
// `modelChipFacts`/`pickModelRow` (`vitest.config.ts`'s `environment: "node"`, Global
// Constraint 13).
import { describe, expect, it } from "vitest";

import { buildSkillMenuEntries, catalogChanged, fillTextFor, selectableIndices } from "./SkillMenu";
import type { SkillMenuEntry } from "./SkillMenu";
import { BUILTIN_SLASH_VERBS } from "../runtime/store";
import type { SkillsCatalog } from "../runtime/store";
import type { ScannedRootView } from "../wire/generated/ScannedRootView";
import type { SkillSkippedView } from "../wire/generated/SkillSkippedView";
import type { SkillView } from "../wire/generated/SkillView";

function skillView(overrides: Partial<SkillView> = {}): SkillView {
  return {
    name: "code-review",
    description: "review a diff for correctness bugs",
    root: 0,
    path: "/repo/.hephaestus/skills/code-review",
    unparsed_keys: [],
    disallowed_tools_present: false,
    ...overrides,
  };
}

function skipped(overrides: Partial<SkillSkippedView> = {}): SkillSkippedView {
  return { name: "broken-skill", root: 0, path: "/repo/.hephaestus/skills/broken-skill", reason: "missing frontmatter name", ...overrides };
}

function root(overrides: Partial<ScannedRootView> = {}): ScannedRootView {
  return { root: 0, path: "/repo/.hephaestus/skills", exists: true, truncated: false, ...overrides };
}

function catalog(overrides: Partial<SkillsCatalog> = {}): SkillsCatalog {
  return {
    listed: [skillView()],
    skipped: [],
    roots: [root()],
    catalogDigestAtSessionStart: "digest-a",
    catalogDigestNow: "digest-a",
    ...overrides,
  };
}

describe("buildSkillMenuEntries", () => {
  it("renders builtins alone when the menu has never been opened this session (null, not a fabricated empty catalog)", () => {
    const entries = buildSkillMenuEntries("", null);
    expect(entries.every((e) => e.kind === "builtin")).toBe(true);
    expect(entries.length).toBeGreaterThan(0);
    // `/skill` itself never appears as a bare pick -- it needs a required name no row can supply.
    expect(entries.some((e) => e.kind === "builtin" && e.command === "skill")).toBe(false);
  });

  it("lists builtins, then listed skills, then skipped candidates, in that order", () => {
    const entries = buildSkillMenuEntries("", catalog({ skipped: [skipped()] }));
    const kinds = entries.map((e) => e.kind);
    const firstSkill = kinds.indexOf("skill");
    const firstSkipped = kinds.indexOf("skipped");
    const lastBuiltin = kinds.lastIndexOf("builtin");
    expect(lastBuiltin).toBeLessThan(firstSkill);
    expect(firstSkill).toBeLessThan(firstSkipped);
  });

  it("filters every row kind by a case-insensitive prefix match on its own name/command", () => {
    const entries = buildSkillMenuEntries("code", catalog({ skipped: [skipped({ name: "code-old" })] }));
    for (const entry of entries) {
      const key = entry.kind === "builtin" ? entry.command : entry.name;
      expect(key.toLowerCase().startsWith("code")).toBe(true);
    }
    expect(entries.some((e) => e.kind === "skill" && e.name === "code-review")).toBe(true);
  });

  it("an empty query returns every row, unfiltered", () => {
    const withQuery = buildSkillMenuEntries("code-review", catalog());
    const withoutQuery = buildSkillMenuEntries("", catalog());
    expect(withoutQuery.length).toBeGreaterThanOrEqual(withQuery.length);
  });
});

describe("selectableIndices", () => {
  it("excludes skipped rows, includes builtin and skill rows", () => {
    const entries: readonly SkillMenuEntry[] = [
      { kind: "builtin", command: "new", description: "d" },
      { kind: "skipped", name: "broken", reason: "r" },
      { kind: "skill", name: "code-review", description: "d" },
    ];
    expect(selectableIndices(entries)).toEqual([0, 2]);
  });

  it("is empty when every row is skipped", () => {
    const entries: readonly SkillMenuEntry[] = [{ kind: "skipped", name: "a", reason: "r" }];
    expect(selectableIndices(entries)).toEqual([]);
  });
});

describe("fillTextFor", () => {
  it("a builtin fills its own /<command> with a trailing space", () => {
    expect(fillTextFor({ kind: "builtin", command: "new", description: "d" }, BUILTIN_SLASH_VERBS)).toBe("/new ");
  });

  it("a skill whose name does NOT collide with a builtin fills the short /<name> sugar", () => {
    expect(fillTextFor({ kind: "skill", name: "code-review", description: "d" }, BUILTIN_SLASH_VERBS)).toBe("/code-review ");
  });

  it("a skill whose name COLLIDES with a builtin verb fills the /skill <name> escape hatch instead", () => {
    expect(fillTextFor({ kind: "skill", name: "status", description: "d" }, BUILTIN_SLASH_VERBS)).toBe("/skill status ");
  });
});

describe("catalogChanged -- skills.md §4.5's honesty field", () => {
  it("false when the catalog has never been fetched", () => {
    expect(catalogChanged(null)).toBe(false);
  });

  it("false when the session has not had its first turn yet (start digest null)", () => {
    expect(catalogChanged(catalog({ catalogDigestAtSessionStart: null, catalogDigestNow: "digest-a" }))).toBe(false);
  });

  it("false when the two digests agree -- nothing changed since the session started", () => {
    expect(catalogChanged(catalog({ catalogDigestAtSessionStart: "d", catalogDigestNow: "d" }))).toBe(false);
  });

  it("true when a fresh scan's digest differs from the one frozen at session start", () => {
    expect(catalogChanged(catalog({ catalogDigestAtSessionStart: "old", catalogDigestNow: "new" }))).toBe(true);
  });
});
