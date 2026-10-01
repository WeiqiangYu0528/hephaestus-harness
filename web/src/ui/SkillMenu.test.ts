// skills-plan.md Task 16 (skills.md §10.2): `SkillMenu.tsx`'s own pure data-shaping functions,
// tested with no DOM/renderer -- the same discipline `ModelChip.test.ts` already applies to
// `modelChipFacts`/`pickModelRow` (`vitest.config.ts`'s `environment: "node"`, Global
// Constraint 13).
//
// docs/plans/ui-mac-native-plan.md T6 restyles the popover, and its markup is pinned below with
// `react-dom/server`'s `renderToStaticMarkup` (no DOM needed), the pattern `ModeChip.test.ts` and
// `Composer.test.ts` use: the hooks the e2e suite reads (`data-skill-menu`, `data-skill-menu-row`,
// `data-skill-menu-name`), the popover look, and the sanitizing of every string a skill file
// supplied.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { SkillMenu, buildSkillMenuEntries, catalogChanged, fillTextFor, selectableIndices } from "./SkillMenu";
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

function renderMenu(entries: readonly SkillMenuEntry[], options: { readonly highlightIndex?: number; readonly callout?: boolean } = {}): string {
  return renderToStaticMarkup(
    createElement(SkillMenu, {
      entries,
      highlightIndex: options.highlightIndex ?? 0,
      showCatalogChangedCallout: options.callout ?? false,
      onHover: () => {},
      onPick: () => {},
    }),
  );
}

describe("SkillMenu -- the popover's markup (ui-mac-native-plan.md T6)", () => {
  const entries = buildSkillMenuEntries("", catalog({ skipped: [skipped()] }));
  const markup = renderMenu(entries, { highlightIndex: 1 });

  it("keeps data-skill-menu, role=listbox and the accessible name `commands and skills`", () => {
    expect(markup).toMatch(/^<div data-skill-menu="true" role="listbox" aria-label="commands and skills"/);
  });

  it("is the popover look: page surface, hairline border, 10px radius, popover shadow, opening upward over the composer", () => {
    const menu = markup.match(/^<div[^>]*>/)?.[0] ?? "";
    for (const token of ["bg-surface-page", "border", "border-rule", "rounded-[10px]", "shadow-popover", "absolute", "bottom-full", "z-20", "slim-scroll"]) {
      expect(menu).toContain(token);
    }
    expect(menu).not.toContain("bg-surface-card");
    expect(menu).not.toContain("rounded-card");
  });

  it("renders every row kind with its data hooks, in the order buildSkillMenuEntries produced", () => {
    const rows = [...markup.matchAll(/data-skill-menu-row="(\w+)" data-skill-menu-name="([^"]*)"/g)].map((m) => [m[1], m[2]]);
    expect(rows.length).toBe(entries.length);
    expect(rows.at(-2)).toEqual(["skill", "code-review"]);
    expect(rows.at(-1)).toEqual(["skipped", "broken-skill"]);
    expect(rows[0]?.[0]).toBe("builtin");
  });

  it("marks only the highlighted row aria-selected, and skipped rows aria-disabled", () => {
    expect(markup.match(/aria-selected="true"/g)).toHaveLength(1);
    expect(markup).toMatch(/role="option" aria-disabled="true" aria-selected="false" data-skill-menu-row="skipped"/);
  });

  it("13px rows: the name in strong ink over a 12px muted one-line description", () => {
    expect(markup).toMatch(/<span class="text-\[13px\] text-strong">code-review<\/span><span class="truncate text-\[12px\] text-muted"[^>]*>review a diff for correctness bugs<\/span>/);
  });

  it("the highlighted and hovered row use the selected fill; the rows are 6px-rounded", () => {
    const highlighted = markup.match(/<div[^>]*aria-selected="true"[^>]*>/)?.[0] ?? "";
    expect(highlighted).toContain("bg-surface-selected");
    expect(highlighted).not.toContain("hover:bg-surface-selected");
    expect(highlighted).toContain("rounded-[6px]");
    expect(markup).toContain("hover:bg-surface-selected");
  });

  it("a skipped row is dimmed, with its reason as a right-aligned chip", () => {
    const skippedRow = markup.match(/<div[^>]*data-skill-menu-row="skipped"[\s\S]*?<\/div>/)?.[0] ?? "";
    expect(skippedRow).toContain("opacity-50");
    expect(skippedRow).toContain("missing frontmatter name");
    expect(skippedRow).toContain("rounded-chip");
    expect(skippedRow).toContain("text-[11px]");
  });

  it("says `no match` for an empty list, and shows the catalog-changed callout only when asked", () => {
    expect(renderMenu([])).toContain(">no match<");
    expect(markup).not.toContain("data-skill-menu-catalog-changed");
    const withCallout = renderMenu(entries, { callout: true });
    expect(withCallout).toContain("data-skill-menu-catalog-changed");
    expect(withCallout).toContain("catalog changed since the session started");
  });

  it("has no old identity: no mono-label font, no card radius, no letter-spaced eyebrow", () => {
    const withCallout = renderMenu(entries, { callout: true });
    expect(withCallout).not.toContain("font-label");
    expect(withCallout).not.toContain("uppercase");
    expect(withCallout).not.toContain("tracking-");
  });
});

describe("SkillMenu -- model-written text is sanitized before it is drawn", () => {
  // A skill file is text somebody else (or a model) wrote; a bidi override in a description would
  // reorder the line a human reads before choosing what to run. `sanitize` turns it into a visible
  // marker.
  const RLO = "\u202e";
  const hostile = catalog({
    listed: [skillView({ name: "deploy", description: `ship it ${RLO}gnp.exe` })],
    skipped: [skipped({ name: "old", reason: `bad ${RLO}reason` })],
  });
  const markup = renderMenu(buildSkillMenuEntries("", hostile));

  it("draws the bidi override as a visible escape marker, never the raw character", () => {
    expect(markup).not.toContain(RLO);
    expect(markup).toContain("ship it ⟨U+202E⟩gnp.exe");
    expect(markup).toContain("bad ⟨U+202E⟩reason");
  });

  it("sanitizes the tooltip too -- a title attribute renders bidi controls as well", () => {
    expect(markup).toContain('title="ship it ⟨U+202E⟩gnp.exe"');
  });

  it("leaves ordinary descriptions byte-for-byte alone", () => {
    expect(renderMenu(buildSkillMenuEntries("", catalog()))).toContain(">review a diff for correctness bugs<");
  });

  it("sanitizes only what is DRAWN: the data hook and the fill text keep the raw name the human is about to invoke", () => {
    const weird = catalog({ listed: [skillView({ name: `we${RLO}ird` })] });
    const weirdMarkup = renderMenu(buildSkillMenuEntries("we", weird));
    expect(weirdMarkup).toContain("we⟨U+202E⟩ird</span>");
    expect(fillTextFor({ kind: "skill", name: `we${RLO}ird`, description: "d" }, BUILTIN_SLASH_VERBS)).toBe(`/we${RLO}ird `);
  });
});
