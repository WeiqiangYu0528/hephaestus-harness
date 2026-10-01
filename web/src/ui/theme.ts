// The theme override (docs/plans/ui-redesign-plan.md, "no toggle UI in this plan; the attribute
// is the seam a later `/theme` command uses" -- this is that seam, wired to a Settings sheet
// rather than a slash command since the maintainer asked for a page, not a command). The token
// layer (`index.css`) already reads `data-theme="dark"|"light"` on `<html>` as an override that
// wins over `prefers-color-scheme` in BOTH directions (T1); this module is the only place that
// sets or removes it, and the only place that persists the choice.
//
// Lives in `ui/`, not `runtime/`: `runtime/` "owns the socket, the slot, the supervisor, the
// store" (web-client.md §2.4) -- this touches neither the wire nor the store, only
// `document.documentElement` and `localStorage`, both of which `scripts/check_boundaries.py`'s
// `FORBIDDEN_OUTSIDE_RUNTIME` list leaves unrestricted (it names `new WebSocket`/`fetch(`/reconnect
// timers only). Putting it under `runtime/` would also make `ui/`'s own import rule bite for no
// reason: `ui/` may reach `runtime/` only through the store's read+dispatch API
// (`UI_RUNTIME_ALLOWED_MODULES = {"store"}`), and this module is neither.
//
// Split into a pure state machine (`parseStoredTheme`, `datasetThemeFor`) and thin wrappers
// (`applyTheme`, `loadTheme`, `saveTheme`) that are the ONLY things touching the DOM or storage --
// so `SettingsSheet.test.ts` can pin the whole state machine with a fake target/fake storage and
// no browser at all (this repo's layer-1 tests run under Vitest's `environment: "node"`, no
// jsdom -- `vitest.config.ts`'s own comment, Global Constraint 13).
export type ThemeChoice = "system" | "dark" | "light";

/** The closed set of theme choices, in the order `SettingsSheet.test.ts` pins (`system, dark,
 * light`) -- NOT the order the sheet shows them in: `SettingsSheet.tsx`'s `THEME_SEGMENTS` is the
 * display order (System / Light / Dark), a permutation of this array. `THEME_LABEL` and
 * `THEME_CAPTION` there are total records over it, and `SettingsSheet.test.ts` is the census that
 * pins both -- the same "one array, walked everywhere" discipline `web/src/wire/generated/kinds.ts`
 * uses for the protocol's own closed sets.
 *
 * PROVENANCE: NONE -- vocabulary, not a tuned value; there is nothing to measure. */
export const THEME_CHOICES: readonly ThemeChoice[] = ["system", "dark", "light"];

const STORAGE_KEY = "hephaestus.theme";

function isThemeChoice(value: string | null): value is ThemeChoice {
  return value === "system" || value === "dark" || value === "light";
}

/** Pure: what a raw stored string means. Anything unrecognized -- `null` (never set), a stray
 * value from a future client version, a hand-edited storage entry -- defaults to `"system"`,
 * never a guess or a throw. */
export function parseStoredTheme(raw: string | null): ThemeChoice {
  return isThemeChoice(raw) ? raw : "system";
}

/** Pure: the `data-theme` value a choice implies. `"system"` means "no override, follow the OS"
 * -- `index.css` defines no `[data-theme="system"]` block, so it maps to `undefined`, the
 * caller's cue to REMOVE the attribute rather than write the string `"system"` onto it. */
export function datasetThemeFor(choice: ThemeChoice): "dark" | "light" | undefined {
  return choice === "system" ? undefined : choice;
}

/** The minimal DOM surface `applyTheme` needs -- a real `HTMLElement`'s `.dataset` satisfies
 * this structurally, and a test can hand it a plain object instead. */
export interface ThemeTarget {
  dataset: { theme?: string };
}

function documentElementTarget(): ThemeTarget {
  return document.documentElement;
}

/** Sets or removes `data-theme` on `target` (the real `<html>` element by default). Guarded: a
 * detached node or a hostile embedding must never throw past this function, since `main.tsx`
 * calls it before React's first render (the no-flash boot) where nothing downstream could catch
 * it. */
export function applyTheme(choice: ThemeChoice, target: ThemeTarget = documentElementTarget()): void {
  try {
    const value = datasetThemeFor(choice);
    if (value === undefined) {
      delete target.dataset.theme;
    } else {
      target.dataset.theme = value;
    }
  } catch {
    // A detached element, or a hostile environment overriding `dataset`: best-effort only.
  }
}

/** The minimal storage surface `loadTheme`/`saveTheme` need -- `Window.localStorage` satisfies
 * this structurally, and a test can hand it a plain in-memory fake instead. */
export interface ThemeStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function realLocalStorage(): ThemeStorage {
  return window.localStorage;
}

/** Reads the persisted choice, defaulting to `"system"` on anything that goes wrong: no entry
 * yet, a private-browsing window whose `localStorage` throws on access, or a corrupted value. */
export function loadTheme(storage: ThemeStorage = realLocalStorage()): ThemeChoice {
  try {
    return parseStoredTheme(storage.getItem(STORAGE_KEY));
  } catch {
    return "system";
  }
}

/** Persists `choice`. Guarded the same way `loadTheme` is -- a private window's `localStorage`
 * can throw on `setItem` even when `getItem` above succeeded (quota, or write-blocked storage),
 * and a failed save must never surface as an error the user did nothing to cause. */
export function saveTheme(choice: ThemeChoice, storage: ThemeStorage = realLocalStorage()): void {
  try {
    storage.setItem(STORAGE_KEY, choice);
  } catch {
    // Private windows / blocked storage: persistence is best-effort, never fatal.
  }
}
