import { describe, expect, it } from "vitest";

import { THEME_CAPTION, THEME_LABEL } from "./SettingsSheet";
import { applyTheme, datasetThemeFor, loadTheme, parseStoredTheme, saveTheme, THEME_CHOICES } from "./theme";
import type { ThemeStorage, ThemeTarget } from "./theme";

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

  // The original pin here read `dark: "warm dark"` / `light: "editorial light"` -- the
  // maintainer's own words for the FIRST identity ("the warm document look," cream + serif +
  // terracotta). That identity was superseded 2026-09-03 by docs/plans/ui-product-pass.md ("The
  // Ledger and the Forge"), the plan of record: dark is now "iron at night," light its twin
  // "workbench daylight" (ui-product-pass.md's palette table). This pin follows the new plan's
  // own words rather than the old ones.
  it("uses the product pass's own words for each caption", () => {
    expect(THEME_CAPTION.system).toBe("follows your OS");
    expect(THEME_CAPTION.dark).toBe("graphite and incandescent heat");
    expect(THEME_CAPTION.light).toBe("the same instrument in daylight");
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
