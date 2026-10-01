// The sheet's data (`SHORTCUTS`, the sorted parity tables) is pinned directly, with no DOM at all
// (Global Constraint 13). Its markup -- the hooks the e2e suite reads and the macOS restyle's look
// (T7) -- is rendered with `react-dom/server`'s `renderToStaticMarkup`, a renderer that needs no
// DOM (the pattern `ui/Composer.test.ts` and `ui/App.test.ts` use); `createElement`, never JSX,
// because this file is `.ts`. The sheet holds no hooks, so a static render is the whole component.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { APPROVAL_KEYS_NOTE, SHORTCUTS, ShortcutSheet, sortedTableEntries } from "./ShortcutSheet";
import { KEY_ARM_DELAY_MS } from "../constants";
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

  // The approval takeover's vocabulary (`runtime/approvals.ts`'s `decisionForKeyEvent`): allow-always is
  // the SHIFT key, never the letter's case (Caps Lock made a bare `a` arrive as `A`), so the sheet
  // must not teach a bare capital `A`.
  it("the approval keys: `a` allow once, `Shift+A` allow always, `d / Esc` deny -- and no bare `A` row", () => {
    const does = (keys: string): string => SHORTCUTS.find((s) => s.keys === keys)?.does ?? "";
    expect(does("a")).toMatch(/^allow once\b/);
    expect(does("Shift+A")).toMatch(/^allow always\b/);
    expect(does("d / Esc")).toMatch(/^deny\b/);
    for (const keys of ["a", "Shift+A", "d / Esc"]) {
      expect(does(keys), keys).toContain("approval takeover only");
    }
    expect(SHORTCUTS.map((s) => s.keys)).not.toContain("A");
  });
});

describe("ShortcutSheet -- the one line that says when the approval keys work", () => {
  it("says the keys work once you have stopped typing for a second, and that the buttons always work", () => {
    expect(APPROVAL_KEYS_NOTE).toContain("approval keys work once you have stopped typing for a second");
    expect(APPROVAL_KEYS_NOTE).toContain("buttons always work");
  });

  it("'a second' is the takeover's own quiet period: change `KEY_ARM_DELAY_MS` and this sentence has to change with it", () => {
    expect(KEY_ARM_DELAY_MS).toBe(1000);
    expect(APPROVAL_KEYS_NOTE).toContain("a second");
  });

  it("is rendered once, under the key table and above the parity tables", () => {
    const markup = renderSheet();
    expect(markup.split(APPROVAL_KEYS_NOTE)).toHaveLength(2);
    expect(markup.indexOf(APPROVAL_KEYS_NOTE)).toBeGreaterThan(markup.indexOf("</dl>"));
    expect(markup.indexOf(APPROVAL_KEYS_NOTE)).toBeLessThan(markup.indexOf('aria-label="ported from the TUI"'));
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

function renderSheet(): string {
  return renderToStaticMarkup(createElement(ShortcutSheet, { onClose: () => undefined }));
}

describe("ShortcutSheet markup -- the hooks `tests/e2e/sessions.spec.ts` reads survive the restyle", () => {
  it("keeps the shortcut-sheet test id, the dialog name, the close button's name and both parity tables' test ids", () => {
    const markup = renderSheet();
    expect(markup).toContain('data-testid="shortcut-sheet"');
    expect(markup).toContain('role="dialog"');
    expect(markup).toContain('aria-label="keyboard shortcuts"');
    expect(markup).toMatch(/<button[^>]*aria-label="close shortcuts"/);
    expect(markup).toContain('data-testid="ported-table"');
    expect(markup).toContain('data-testid="not-ported-table"');
  });

  it("still lists every shortcut's keys and description (the e2e spec reads 'Enter')", () => {
    const markup = renderSheet();
    for (const s of SHORTCUTS) {
      expect(markup).toContain(s.keys);
    }
  });

  it("renders every row of both parity tables", () => {
    const markup = renderSheet();
    for (const key of Object.keys(PORTED)) {
      expect(markup).toContain(`>${key}<`);
    }
    for (const key of Object.keys(NOT_PORTED)) {
      expect(markup).toContain(`>${key}<`);
    }
  });
});

describe("ShortcutSheet markup -- the popover shell, kbd chips and sentence-case headings (ui-mac-native-plan.md T7)", () => {
  it("wears the popover shell: page surface, hairline border, 12px radius, the soft popover shadow", () => {
    const markup = renderSheet();
    for (const token of ["bg-surface-page", "border-rule", "rounded-[12px]", "shadow-popover"]) {
      expect(markup).toContain(token);
    }
  });

  it("titles itself in 13px semibold and closes with a 24px round button", () => {
    const markup = renderSheet();
    expect(markup).toMatch(/<h2 class="[^"]*text-\[13px\][^"]*font-semibold[^"]*">Keyboard shortcuts<\/h2>/);
    const close = markup.match(/<button[^>]*aria-label="close shortcuts"[^>]*>/)?.[0];
    expect(close).toBeDefined();
    expect(close).toContain("h-6");
    expect(close).toContain("w-6");
    expect(close).toContain("rounded-full");
  });

  it("each key is a kbd chip: `rounded-[5px] border border-rule bg-surface-field px-1.5 font-mono text-[11px]`", () => {
    const kbds = renderSheet().match(/<kbd[^>]*>/g) ?? [];
    expect(kbds).toHaveLength(SHORTCUTS.length);
    for (const kbd of kbds) {
      for (const token of ["rounded-[5px]", "border", "border-rule", "bg-surface-field", "px-1.5", "font-mono", "text-[11px]"]) {
        expect(kbd).toContain(token);
      }
    }
  });

  it("section headings are small muted sentence case -- no uppercase eyebrows, no letter-spacing", () => {
    const markup = renderSheet();
    expect(markup).toMatch(/<h3 class="[^"]*text-\[11px\][^"]*font-semibold[^"]*text-muted[^"]*">Ported from the TUI<\/h3>/);
    expect(markup).toMatch(/<h3 class="[^"]*text-muted[^"]*">Not ported<\/h3>/);
    expect(markup).not.toMatch(/\buppercase\b/);
    expect(markup).not.toContain("tracking-");
  });

  it("the parity tables' affordance names are identifiers, so mono; the colour roles keep the parity values greyscale", () => {
    const markup = renderSheet();
    expect(markup).toMatch(/<dt class="font-mono[^"]*">/);
    expect(markup).not.toContain("text-good");
  });

  it("carries no retired class names and no label-face font", () => {
    const markup = renderSheet();
    expect(markup).not.toMatch(/(?:text|bg|border)-(?:heat|steel|bad)\b/);
    expect(markup).not.toContain("font-label");
    expect(markup).not.toContain("font-display");
  });
});
