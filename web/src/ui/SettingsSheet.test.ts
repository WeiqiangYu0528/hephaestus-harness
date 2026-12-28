// `SettingsSheet`'s markup is rendered with `react-dom/server`'s `renderToStaticMarkup` -- a real
// renderer that needs no DOM (Global Constraint 13 bans jsdom; `ui/Composer.test.ts` and
// `ui/App.test.ts` already use this pattern) -- and `createElement`, never JSX (this file is
// `.ts`). The sheet's own markup holds no hooks; its "Web search" row owns one piece of state (the
// typed key, `ui/WebSearchKey.tsx`), its "MCP servers" group another (the form's draft,
// `ui/McpServers.tsx`) and its "Remembered approvals" group a third (the armed Remove,
// `ui/RememberedApprovals.tsx`), which a static render shows at their initial, empty values -- each
// one's own behaviour is pinned in `ui/WebSearchKey.test.ts`, `ui/McpServers.test.ts` and
// `ui/RememberedApprovals.test.ts`.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { SettingsSheet, THEME_CAPTION, THEME_LABEL, THEME_SEGMENTS } from "./SettingsSheet";
import type { SettingsSheetProps } from "./SettingsSheet";
import { applyTheme, datasetThemeFor, loadTheme, parseStoredTheme, saveTheme, THEME_CHOICES } from "./theme";
import type { ThemeChoice, ThemeStorage, ThemeTarget } from "./theme";
import type { McpServerView } from "../wire/generated/McpServerView";
import type { RememberedApproval } from "../wire/generated/RememberedApproval";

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
    expect(THEME_CAPTION.light).toBe("Always use light mode");
    expect(THEME_CAPTION.dark).toBe("Always use dark mode");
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

function renderSheet(
  theme: ThemeChoice = "system",
  webSearch: Partial<SettingsSheetProps["webSearch"]> = {},
  mcpServers: Partial<SettingsSheetProps["mcpServers"]> = {},
  rememberedApprovals: Partial<SettingsSheetProps["rememberedApprovals"]> = {},
): string {
  return renderToStaticMarkup(
    createElement(SettingsSheet, {
      theme,
      onThemeChange: () => undefined,
      team: { mode: "hybrid", pending: false, error: null, onChange: () => undefined },
      webSearch: { status: null, notice: null, busy: false, onSave: () => undefined, onRemove: () => undefined, ...webSearch },
      mcpServers: { servers: null, path: null, notice: null, busy: false, onSave: () => undefined, onRemove: () => undefined, ...mcpServers },
      rememberedApprovals: { status: "idle", items: [], path: "", error: null, busy: false, onRemove: () => undefined, ...rememberedApprovals },
      onClose: () => undefined,
    }),
  );
}

/** One remembered approval as the daemon reports it. */
function remembered(overrides: Partial<RememberedApproval> = {}): RememberedApproval {
  return { id: "bash:opaque-1", kind: "bash", label: "git push", project: "/repo", pinned_at: 0, ...overrides };
}

/** A user-scope server as the daemon reports it. */
function mcpServer(overrides: Partial<McpServerView> = {}): McpServerView {
  return {
    name: "searxng",
    scope: "user",
    overridden_by: null,
    command: "npx",
    args: ["-y", "mcp-searxng"],
    url: null,
    env_keys: ["SEARXNG_URL"],
    header_keys: [],
    problem: null,
    ...overrides,
  };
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

  it("wears the popover shell: raised surface, hairline border, 18px radius, the soft popover shadow", () => {
    const markup = renderSheet();
    for (const token of ["bg-surface-raised", "border-rule", "rounded-[18px]", "shadow-popover"]) {
      expect(markup).toContain(token);
    }
  });

  it("titles itself in 17px semibold and closes with a 24px round button", () => {
    const markup = renderSheet();
    expect(markup).toMatch(/<h2 class="[^"]*text-\[17px\][^"]*font-semibold[^"]*">Settings<\/h2>/);
    const close = buttonTags(markup).find((tag) => tag.includes('aria-label="close settings"'));
    expect(close).toBeDefined();
    expect(close).toContain("h-6");
    expect(close).toContain("w-6");
    expect(close).toContain("rounded-full");
  });

  it("renders three radios in the order System, Light, Dark, each keeping its theme-option test id", () => {
    const ids = [...renderSheet().matchAll(/data-testid="theme-option-(\w+)"/g)].map((m) => m[1]);
    expect(ids).toEqual(["system", "light", "dark"]);
    const labels = [...renderSheet().matchAll(/role="radio"[^>]*>.*?<span>([^<]+)<\/span><\/button>/g)].map((m) => m[1]);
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

describe("SettingsSheet markup -- the Web search group below Agent teams (the websearch spec)", () => {
  it("is a section titled 'Web search' after the Agent teams section and before the MCP servers section", () => {
    const markup = renderSheet();
    const sections = [...markup.matchAll(/<section[^>]*aria-label="([^"]*)"/g)].map((m) => m[1]);
    expect(sections).toEqual(["theme settings", "agent teams settings", "web search settings", "mcp servers settings", "remembered approvals settings"]);
    const titles = [...markup.matchAll(/<h3[^>]*>([^<]*)<\/h3>/g)].map((m) => m[1]);
    expect(titles).toEqual(["Theme", "Agent teams", "Web search", "MCP servers", "Remembered approvals"]);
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
    const group = markup.slice(markup.indexOf('aria-label="web search settings"'), markup.indexOf('aria-label="mcp servers settings"'));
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

describe("SettingsSheet markup -- the MCP servers group, a third group below Web search (the MCP-in-Settings spec)", () => {
  /** The MCP servers section, from its opening tag to the next section's (Remembered approvals, the
   * last one, follows it). */
  function mcpGroup(markup: string): string {
    return markup.slice(markup.indexOf('aria-label="mcp servers settings"'), markup.indexOf('aria-label="remembered approvals settings"'));
  }

  it("is the third section, titled 'MCP servers', after Web search and before Remembered approvals", () => {
    const markup = renderSheet();
    expect(markup.indexOf('aria-label="mcp servers settings"')).toBeGreaterThan(markup.indexOf('aria-label="web search settings"'));
    expect(markup.indexOf('aria-label="web search settings"')).toBeGreaterThan(markup.indexOf('aria-label="theme settings"'));
    expect(markup.indexOf('aria-label="remembered approvals settings"')).toBeGreaterThan(markup.indexOf('aria-label="mcp servers settings"'));
    expect(markup).toContain(">MCP servers</h3>");
    expect(mcpGroup(markup)).toContain('data-testid="mcp-servers"');
  });

  it("starts with no list and an Add server button: nothing is invented before the daemon answers", () => {
    const group = mcpGroup(renderSheet());
    expect(group).not.toContain("No MCP servers");
    expect(group).not.toContain('data-testid="mcp-server-row"');
    expect(group).toMatch(/<button[^>]*data-testid="mcp-add"[^>]*>/);
    expect(group).not.toContain('data-testid="mcp-form"');
  });

  it("lists the servers the daemon reported, with the path under the list", () => {
    const group = mcpGroup(
      renderSheet("system", {}, { servers: [mcpServer(), mcpServer({ name: "docs", scope: "project", command: null, args: [], url: "https://example.com/mcp", env_keys: [] })], path: "/Users/me/.hephaestus/mcp.json" }),
    );
    expect([...group.matchAll(/data-mcp-server="([^"]*)"/g)].map((m) => m[1])).toEqual(["searxng", "docs"]);
    expect(group).toContain("npx -y mcp-searxng");
    expect(group).toContain("Saved in /Users/me/.hephaestus/mcp.json. New sessions pick up changes.");
  });

  it("shows the daemon's failure sentence in the group, and not in the others", () => {
    const markup = renderSheet("system", {}, { notice: "Another request is still in flight. Try again in a moment." });
    expect(mcpGroup(markup)).toContain("Another request is still in flight. Try again in a moment.");
    expect(markup.slice(0, markup.indexOf('aria-label="mcp servers settings"'))).not.toContain("Another request is still in flight");
    expect(markup.slice(markup.indexOf('aria-label="remembered approvals settings"'))).not.toContain("Another request is still in flight");
  });

  it("leaves the other groups alone: still three theme radios, one checked, and the key row's own Save", () => {
    const markup = renderSheet("light", { status: { configured: true, source: "file" } }, { servers: [mcpServer()], path: "/p" });
    const radios = buttonTags(markup).filter((tag) => tag.includes('role="radio"'));
    expect(radios).toHaveLength(3);
    expect(radios.filter((tag) => tag.includes('aria-checked="true"'))).toHaveLength(1);
    expect(markup).toContain('aria-label="tavily api key"');
    expect(markup).toMatch(/<button[^>]*data-testid="web-search-save"[^>]*>Save<\/button>/);
  });

  it("keeps every existing hook: the dialog, its name, the close button, the key row's test ids", () => {
    const markup = renderSheet("system", { status: { configured: true, source: "file" } }, { servers: [mcpServer()] });
    for (const hook of ['data-testid="settings-sheet"', 'aria-label="settings"', 'aria-label="close settings"', 'data-testid="web-search-key"', 'data-testid="web-search-status"', 'data-testid="web-search-save"', 'data-testid="web-search-remove"']) {
      expect(markup, hook).toContain(hook);
    }
  });

  it("the sheet stays inside a narrow phone: its width is capped by the viewport as well as fixed at 376px", () => {
    const shell = renderSheet().match(/<div[^>]*data-testid="settings-sheet"[^>]*>/)?.[0];
    expect(shell).toBeDefined();
    expect(shell).toContain("w-[376px]");
    expect(shell).toContain("max-w-[calc(100vw-2rem)]");
    expect(shell).toContain("overflow-y-auto");
  });
});

describe("SettingsSheet markup -- the Remembered approvals group, a fourth group below MCP servers (the T2b brief)", () => {
  /** The Remembered approvals section, from its opening tag to the end of the sheet (it is the last one). */
  function rememberedGroup(markup: string): string {
    return markup.slice(markup.indexOf('aria-label="remembered approvals settings"'));
  }

  it("is the fourth and last section, directly below MCP servers, with its one line under the title", () => {
    const markup = renderSheet();
    const sections = [...markup.matchAll(/<section[^>]*aria-label="([^"]*)"/g)].map((m) => m[1]);
    expect(sections.at(-1)).toBe("remembered approvals settings");
    expect(sections.at(-2)).toBe("mcp servers settings");
    const group = rememberedGroup(markup);
    expect(group).toContain(">Remembered approvals</h3>");
    expect(group).toContain('data-testid="remembered-approvals"');
    expect(group).toContain("What you approved with Allow always. Remove an entry to be asked again.");
  });

  it("starts with no list and no empty text: nothing is invented before the daemon answers", () => {
    const group = rememberedGroup(renderSheet());
    expect(group).not.toContain("Nothing is remembered yet");
    expect(group).not.toContain('data-testid="remembered-row"');
    expect(group).not.toContain('data-testid="remembered-path"');
  });

  it("lists what the daemon reported, under its headings, with the path under the list", () => {
    const group = rememberedGroup(
      renderSheet("system", {}, {}, {
        status: "loaded",
        path: "/Users/me/.hephaestus/mcp/mcp-approvals.json",
        items: [remembered(), remembered({ id: "web:1", kind: "webfetch", label: "example.com", project: null })],
      }),
    );
    expect([...group.matchAll(/data-remembered-kind="(\w+)"[^>]*>(?:Commands|Websites)</g)].map((m) => m[1])).toEqual(["bash", "webfetch"]);
    expect([...group.matchAll(/data-testid="remembered-row" data-remembered-kind="(\w+)"/g)].map((m) => m[1])).toEqual(["bash", "webfetch"]);
    expect(group).toContain("Stored in /Users/me/.hephaestus/mcp/mcp-approvals.json.");
  });

  it("shows the failure sentence in the group, and not in the others", () => {
    const markup = renderSheet("system", {}, {}, { error: "nothing is remembered under that id" });
    expect(rememberedGroup(markup)).toContain("nothing is remembered under that id");
    expect(markup.slice(0, markup.indexOf('aria-label="remembered approvals settings"'))).not.toContain("nothing is remembered under that id");
  });

  it("leaves the other groups alone: still three theme radios, one checked, the key row's own Save, and the MCP group's Add server", () => {
    const markup = renderSheet("light", { status: { configured: true, source: "file" } }, { servers: [mcpServer()], path: "/p" }, { status: "loaded", items: [remembered()], path: "/q" });
    const radios = buttonTags(markup).filter((tag) => tag.includes('role="radio"'));
    expect(radios).toHaveLength(3);
    expect(radios.filter((tag) => tag.includes('aria-checked="true"'))).toHaveLength(1);
    expect(markup).toMatch(/<button[^>]*data-testid="web-search-save"[^>]*>Save<\/button>/);
    expect(markup).toMatch(/<button[^>]*data-testid="mcp-add"[^>]*>/);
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
