// `SettingsSheet`'s markup is rendered with `react-dom/server`'s `renderToStaticMarkup` -- a real
// renderer that needs no DOM (Global Constraint 13 bans jsdom; `ui/Composer.test.ts` and
// `ui/App.test.ts` already use this pattern) -- and `createElement`, never JSX (this file is
// `.ts`). The sheet's own markup holds no hooks; its "Web search" row owns one piece of state (the
// typed key, `ui/WebSearchKey.tsx`), which a static render shows at its initial, empty value --
// the row's own behaviour is pinned in `ui/WebSearchKey.test.ts`.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { SettingsSheet, THEME_CAPTION, THEME_LABEL, THEME_SEGMENTS } from "./SettingsSheet";
import type { SettingsSheetProps } from "./SettingsSheet";
import { applyTheme, datasetThemeFor, loadTheme, parseStoredTheme, saveTheme, THEME_CHOICES } from "./theme";
import type { ThemeChoice, ThemeStorage, ThemeTarget } from "./theme";

describe("THEME_CHOICES (the closed set)", () => {
  it("names exactly system/dark/light, no dup", () => {
    expect(THEME_CHOICES).toEqual(["system", "dark", "light"]);
    expect(new Set(THEME_CHOICES).size).toBe(THEME_CHOICES.length);
  });
});

describe("SettingsSheet's exported tables are total records over THEME_CHOICES", () => {
  it("THEME_LABEL has exactly one entry per choice, no dropped or extra key", () => {
    expect(Object.keys(THEME_LABEL).sort()).toEqual([...THEME_CHOICES].sort());
  });

  it("THEME_CAPTION has exactly one entry per choice, no dropped or extra key", () => {
    expect(Object.keys(THEME_CAPTION).sort()).toEqual([...THEME_CHOICES].sort());
  });

  it("every label and caption is non-empty prose, not a placeholder", () => {
    for (const choice of THEME_CHOICES) {
      expect(THEME_LABEL[choice].length).toBeGreaterThan(0);
      expect(THEME_CAPTION[choice].length).toBeGreaterThan(0);
    }
  });

  // CHANGED EXPECTATION. This pin read `system: "follows your OS"`, `dark: "graphite and
  // incandescent heat"`, `light: "the same instrument in daylight"` -- the vocabulary of the
  // "Ledger and the Forge" identity (docs/plans/ui-product-pass.md), which the macOS restyle
  // replaced (docs/plans/ui-mac-native-plan.md D1; review A rewrote the captions "in plain
  // words"). The new captions say what each choice looks like: light is the reference
  // screenshot, dark its macOS-derived twin.
  it("uses the macOS restyle's plain words for each caption", () => {
    expect(THEME_CAPTION.system).toBe("Follows macOS");
    expect(THEME_CAPTION.light).toBe("Light grey sidebar, white page");
    expect(THEME_CAPTION.dark).toBe("Dark grey, macOS-style");
  });

  it("no caption still carries the retired identity's words", () => {
    for (const choice of THEME_CHOICES) {
      expect(THEME_CAPTION[choice]).not.toMatch(/heat|instrument|graphite|daylight|iron|workbench|forge/i);
    }
  });
});

describe("THEME_SEGMENTS -- the control reads System / Light / Dark", () => {
  it("is System, Light, Dark, in that order", () => {
    expect(THEME_SEGMENTS.map((choice) => THEME_LABEL[choice])).toEqual(["System", "Light", "Dark"]);
  });

  it("is a permutation of THEME_CHOICES: no choice dropped, none repeated", () => {
    expect([...THEME_SEGMENTS].sort()).toEqual([...THEME_CHOICES].sort());
    expect(new Set(THEME_SEGMENTS).size).toBe(THEME_SEGMENTS.length);
  });
});

function renderSheet(theme: ThemeChoice = "system", webSearch: Partial<SettingsSheetProps["webSearch"]> = {}): string {
  return renderToStaticMarkup(
    createElement(SettingsSheet, {
      theme,
      onThemeChange: () => undefined,
      webSearch: { status: null, notice: null, busy: false, onSave: () => undefined, onRemove: () => undefined, ...webSearch },
      onClose: () => undefined,
    }),
  );
}

/** Every `<button …>` opening tag in `markup`, in document order. */
function buttonTags(markup: string): string[] {
  return markup.match(/<button\b[^>]*>/g) ?? [];
}

describe("SettingsSheet markup -- the popover shell and the three-segment control (ui-mac-native-plan.md T7)", () => {
  it("keeps its hooks: the settings-sheet test id, the dialog name, the close button's name, the theme radiogroup", () => {
    const markup = renderSheet();
    expect(markup).toContain('data-testid="settings-sheet"');
    expect(markup).toContain('role="dialog"');
    expect(markup).toContain('aria-label="settings"');
    expect(markup).toContain('aria-label="close settings"');
    expect(markup).toContain('role="radiogroup"');
    expect(markup).toContain('aria-label="theme"');
  });

  it("wears the popover shell: page surface, hairline border, 12px radius, the soft popover shadow", () => {
    const markup = renderSheet();
    for (const token of ["bg-surface-page", "border-rule", "rounded-[12px]", "shadow-popover"]) {
      expect(markup).toContain(token);
    }
  });

  it("titles itself in 13px semibold and closes with a 24px round button", () => {
    const markup = renderSheet();
    expect(markup).toMatch(/<h2 class="[^"]*text-\[13px\][^"]*font-semibold[^"]*">Settings<\/h2>/);
    const close = buttonTags(markup).find((tag) => tag.includes('aria-label="close settings"'));
    expect(close).toBeDefined();
    expect(close).toContain("h-6");
    expect(close).toContain("w-6");
    expect(close).toContain("rounded-full");
  });

  it("renders three radios in the order System, Light, Dark, each keeping its theme-option test id", () => {
    const ids = [...renderSheet().matchAll(/data-testid="theme-option-(\w+)"/g)].map((m) => m[1]);
    expect(ids).toEqual(["system", "light", "dark"]);
    const labels = [...renderSheet().matchAll(/role="radio"[^>]*>([^<]+)<\/button>/g)].map((m) => m[1]);
    expect(labels).toEqual(["System", "Light", "Dark"]);
  });

  it("checks exactly the selected segment and lifts it (`bg-surface-page shadow-sm`) inside a `bg-surface-field` track", () => {
    for (const choice of THEME_CHOICES) {
      const markup = renderSheet(choice);
      const radios = buttonTags(markup).filter((tag) => tag.includes('role="radio"'));
      expect(radios).toHaveLength(3);
      const checked = radios.filter((tag) => tag.includes('aria-checked="true"'));
      expect(checked).toHaveLength(1);
      expect(checked[0]).toContain(`data-testid="theme-option-${choice}"`);
      expect(checked[0]).toContain("bg-surface-page");
      expect(checked[0]).toContain("shadow-sm");
      for (const unchecked of radios.filter((tag) => tag.includes('aria-checked="false"'))) {
        expect(unchecked).not.toContain("shadow-sm");
      }
    }
    const track = renderSheet().match(/<div[^>]*role="radiogroup"[^>]*>/)?.[0];
    expect(track).toBeDefined();
    expect(track).toContain("bg-surface-field");
  });

  it("shows the caption of the SELECTED choice, and only that one", () => {
    for (const choice of THEME_CHOICES) {
      const markup = renderSheet(choice);
      expect(markup).toContain(`>${THEME_CAPTION[choice]}<`);
      for (const other of THEME_CHOICES.filter((c) => c !== choice)) {
        expect(markup).not.toContain(THEME_CAPTION[other]);
      }
    }
  });

  it("has no uppercase, no letter-spacing and no mono face anywhere -- titles are sentence case", () => {
    const markup = renderSheet();
    expect(markup).not.toMatch(/\buppercase\b/);
    expect(markup).not.toContain("tracking-");
    expect(markup).not.toContain("font-label");
    expect(markup).not.toContain("font-mono");
  });
});

describe("SettingsSheet markup -- the Web search group, a second group below Theme (the websearch spec)", () => {
  it("is a second section, titled 'Web search', after the Theme section and before nothing else", () => {
    const markup = renderSheet();
    const sections = [...markup.matchAll(/<section[^>]*aria-label="([^"]*)"/g)].map((m) => m[1]);
    expect(sections).toEqual(["theme settings", "web search settings"]);
    const titles = [...markup.matchAll(/<h3[^>]*>([^<]*)<\/h3>/g)].map((m) => m[1]);
    expect(titles).toEqual(["Theme", "Web search"]);
  });

  it("keeps the Theme group exactly as it was: the radiogroup is still inside the first section", () => {
    const markup = renderSheet("dark");
    const theme = markup.slice(markup.indexOf('aria-label="theme settings"'), markup.indexOf('aria-label="web search settings"'));
    expect(theme).toContain('role="radiogroup"');
    expect(theme).toContain('data-testid="theme-option-dark"');
    expect(theme).not.toContain('type="password"');
  });

  it("holds the Tavily line, the status line, a password input and a Save button", () => {
    const markup = renderSheet("system", { status: { configured: false, source: null } });
    const group = markup.slice(markup.indexOf('aria-label="web search settings"'));
    expect(group).toContain(">Tavily</p>");
    expect(group).toContain("Not set. Get a free key at tavily.com.");
    expect(group).toContain('type="password"');
    expect(group).toContain('aria-label="tavily api key"');
    expect(group).toMatch(/<button[^>]*>Save<\/button>/);
  });

  it("offers Remove only when the daemon says the key is in the file", () => {
    expect(renderSheet("system", { status: { configured: true, source: "file" } })).toMatch(/<button[^>]*>Remove<\/button>/);
    expect(renderSheet("system", { status: { configured: true, source: "env" } })).not.toContain(">Remove<");
    expect(renderSheet("system", { status: null })).not.toContain(">Remove<");
  });

  it("shows the daemon's failure sentence in the group", () => {
    expect(renderSheet("system", { notice: "Another request is still in flight. Try again in a moment." })).toContain(
      "Another request is still in flight. Try again in a moment.",
    );
  });

  it("the theme controls are unaffected by the second group: still three radios, one checked", () => {
    const radios = buttonTags(renderSheet("light", { status: { configured: true, source: "file" } })).filter((tag) => tag.includes('role="radio"'));
    expect(radios).toHaveLength(3);
    expect(radios.filter((tag) => tag.includes('aria-checked="true"'))).toHaveLength(1);
  });
});

describe("parseStoredTheme (pure)", () => {
  it("recognizes all three choices verbatim", () => {
    expect(parseStoredTheme("system")).toBe("system");
    expect(parseStoredTheme("dark")).toBe("dark");
    expect(parseStoredTheme("light")).toBe("light");
  });

  it("defaults to system for null, empty, or an unrecognized value", () => {
    expect(parseStoredTheme(null)).toBe("system");
    expect(parseStoredTheme("")).toBe("system");
    expect(parseStoredTheme("solarized")).toBe("system");
    expect(parseStoredTheme("Dark")).toBe("system"); // case-sensitive: not a silent coercion
  });
});

describe("datasetThemeFor (pure)", () => {
  it("maps system to undefined -- the caller's cue to REMOVE the attribute", () => {
    expect(datasetThemeFor("system")).toBeUndefined();
  });

  it("maps dark/light to themselves -- the literal data-theme value", () => {
    expect(datasetThemeFor("dark")).toBe("dark");
    expect(datasetThemeFor("light")).toBe("light");
  });
});

/** A minimal fake -- no jsdom in this layer (Global Constraint 13, `vitest.config.ts`'s own
 * `environment: "node"`) -- that satisfies `ThemeTarget` structurally, so `applyTheme`'s
 * attribute behavior is pinned with no real DOM at all. */
function fakeTarget(initial?: string): ThemeTarget {
  return { dataset: initial === undefined ? {} : { theme: initial } };
}

describe("applyTheme (thin wrapper over a fake target)", () => {
  it("sets data-theme=dark", () => {
    const target = fakeTarget();
    applyTheme("dark", target);
    expect(target.dataset.theme).toBe("dark");
  });

  it("sets data-theme=light", () => {
    const target = fakeTarget();
    applyTheme("light", target);
    expect(target.dataset.theme).toBe("light");
  });

  it("removes data-theme entirely for system, even when one was set", () => {
    const target = fakeTarget("dark");
    applyTheme("system", target);
    expect(target.dataset.theme).toBeUndefined();
    expect("theme" in target.dataset).toBe(false);
  });

  it("system on a target with no prior attribute is a no-op, not a thrown error", () => {
    const target = fakeTarget();
    expect(() => applyTheme("system", target)).not.toThrow();
    expect(target.dataset.theme).toBeUndefined();
  });

  it("never throws even when the target is hostile (a getter/setter that throws)", () => {
    const hostile: ThemeTarget = {
      get dataset(): { theme?: string } {
        throw new Error("detached node");
      },
    };
    expect(() => applyTheme("dark", hostile)).not.toThrow();
  });
});

/** A minimal in-memory fake satisfying `ThemeStorage`, standing in for `localStorage` so
 * `loadTheme`/`saveTheme`'s round trip is pinned with no browser at all. */
function fakeStorage(seed?: Record<string, string>): ThemeStorage {
  const map = new Map<string, string>(Object.entries(seed ?? {}));
  return {
    getItem: (key) => map.get(key) ?? null,
    setItem: (key, value) => {
      map.set(key, value);
    },
  };
}

describe("loadTheme / saveTheme (thin wrappers over a fake storage)", () => {
  it("loadTheme defaults to system when nothing was ever saved", () => {
    expect(loadTheme(fakeStorage())).toBe("system");
  });

  it("round-trips all three choices through save then load, using ONE key", () => {
    for (const choice of THEME_CHOICES) {
      const storage = fakeStorage();
      saveTheme(choice, storage);
      expect(loadTheme(storage)).toBe(choice);
    }
  });

  it("saveTheme overwrites the same key on repeated calls -- one key, not one per choice", () => {
    const storage = fakeStorage();
    saveTheme("dark", storage);
    saveTheme("light", storage);
    expect(loadTheme(storage)).toBe("light");
  });

  it("loadTheme never throws against a storage that throws on getItem (a private window)", () => {
    const hostile: ThemeStorage = {
      getItem: () => {
        throw new Error("SecurityError: localStorage is disabled");
      },
      setItem: () => {
        throw new Error("SecurityError: localStorage is disabled");
      },
    };
    expect(() => loadTheme(hostile)).not.toThrow();
    expect(loadTheme(hostile)).toBe("system");
  });

  it("saveTheme never throws against a storage that throws on setItem (a private window)", () => {
    const hostile: ThemeStorage = {
      getItem: () => null,
      setItem: () => {
        throw new Error("QuotaExceededError");
      },
    };
    expect(() => saveTheme("dark", hostile)).not.toThrow();
  });

  it("loadTheme defaults to system for a corrupted stored value", () => {
    expect(loadTheme(fakeStorage({ "hephaestus.theme": "not-a-real-theme" }))).toBe("system");
  });
});
