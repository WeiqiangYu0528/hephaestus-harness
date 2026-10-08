// The pure state machine and row facts are tested below with no renderer at all (the same
// discipline `SkillMenu.test.ts` follows). docs/plans/ui-mac-native-plan.md T6 restyles the chip
// and its popover, and the markup is pinned the way `ModeChip.test.ts` and `Composer.test.ts` pin
// theirs: `react-dom/server`'s `renderToStaticMarkup`, which needs no DOM (Global Constraint 13).
// A static render runs no effects and holds the initial (closed) state, so the closed chip is
// rendered through `ModelChip` itself and the OPEN popover through the exported presentational
// `ModelMenu`, fed each `ModelMenuState` the pure functions produce.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import {
  ModelChip,
  ModelMenu,
  cancelModelSwitch,
  closeModelMenu,
  confirmModelSwitch,
  initialModelMenuState,
  modelChipFacts,
  modelChipHandlers,
  modelRowBadge,
  openFocusIndex,
  pickModelRow,
  providerMonogram,
  toggleModelMenu,
} from "./ModelChip";
import type { ModelMenuState } from "./ModelChip";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";

function model(overrides: Partial<ModelProfileView> = {}): ModelProfileView {
  return {
    name: "local",
    model_tag: "qwen3.8:27b-mlx",
    dialect: "openai (ollama)",
    base_url: "http://127.0.0.1:11434",
    efforts: [],
    default_effort: null,
    ...overrides,
  };
}

describe("modelChipFacts -- Constraint 2's gate, and the roster row facts", () => {
  it("is hidden on an empty roster (the only way an unserved Models capability ever reaches this component -- see the doc on `visible`)", () => {
    expect(modelChipFacts([], "anything").visible).toBe(false);
  });

  it("is visible with a non-empty roster", () => {
    expect(modelChipFacts([model()], "local").visible).toBe(true);
  });

  it("carries the current name through verbatim -- no re-derivation", () => {
    expect(modelChipFacts([model()], "local").currentName).toBe("local");
  });

  it("marks a row current by name OR by model_tag -- the same either/or `runtime/reducer.ts`'s own switch_model check uses", () => {
    const roster = [model({ name: "default", model_tag: "gpt-4o" })];
    expect(modelChipFacts(roster, "default").rows[0]?.isCurrent).toBe(true);
    expect(modelChipFacts(roster, "gpt-4o").rows[0]?.isCurrent).toBe(true);
    expect(modelChipFacts(roster, "something-else").rows[0]?.isCurrent).toBe(false);
  });

  it("marks only roster[0] as default, regardless of which one is current", () => {
    const roster = [model({ name: "first" }), model({ name: "second" })];
    const facts = modelChipFacts(roster, "second");
    expect(facts.rows[0]).toMatchObject({ name: "first", isDefault: true, isCurrent: false });
    expect(facts.rows[1]).toMatchObject({ name: "second", isDefault: false, isCurrent: true });
  });
});

// Coordinator finding (live-Ollama drive, 2026-08-30): an Ollama-discovered model's row rendered
// a redundant second line -- "qwen3.8:27b-mlx · qwen3.8:27b-mlx · openai" -- because a discovered
// `ModelProfileView` has no `[models.<name>]` table name of its own, so its `name` IS its
// `model_tag` verbatim (`ModelProfileView.name`'s own doc: "the default profile's key is its own
// model tag"), and the row's first line already renders `name`. `detail` is the row's own second
// line, derived once here rather than re-derived (or, worse, left to duplicate itself) at render
// time: `tag · dialect` for a NAMED profile, where the tag actually disambiguates something the
// name does not already say -- just `dialect` alone when they are identical, since repeating the
// same string right under itself states nothing new.
describe("ModelRowFacts.detail -- the popover row's own second line, never the name repeated as its own tag", () => {
  it("renders `tag · dialect` for a named profile, where the tag differs from the name", () => {
    const roster = [model({ name: "local", model_tag: "qwen3.8:27b-mlx", dialect: "openai" })];
    expect(modelChipFacts(roster, "local").rows[0]?.detail).toBe("qwen3.8:27b-mlx · openai");
  });

  it("renders just the dialect when tag === name (an Ollama-discovered model) -- no redundant repeat", () => {
    const roster = [model({ name: "qwen3.8:27b-mlx", model_tag: "qwen3.8:27b-mlx", dialect: "openai" })];
    expect(modelChipFacts(roster, "qwen3.8:27b-mlx").rows[0]?.detail).toBe("openai");
  });
});

describe("modelRowBadge -- both conditions independent, per InContext.dc.html's own combined case", () => {
  it("renders nothing for neither", () => {
    expect(modelRowBadge({ isCurrent: false, isDefault: false })).toBe("");
  });
  it("renders current alone", () => {
    expect(modelRowBadge({ isCurrent: true, isDefault: false })).toBe("· current");
  });
  it("renders default alone", () => {
    expect(modelRowBadge({ isCurrent: false, isDefault: true })).toBe("· default");
  });
  it("renders both together when a roster[0] entry is also the active model", () => {
    expect(modelRowBadge({ isCurrent: true, isDefault: true })).toBe("· current · default");
  });
});

describe("the popover's local menu state machine (no DOM, no store -- Main.dc.html's own renderVals, ported)", () => {
  it("starts closed with nothing staged", () => {
    expect(initialModelMenuState()).toEqual({ open: false, pending: null });
  });

  it("toggle opens a closed menu", () => {
    expect(toggleModelMenu(initialModelMenuState())).toEqual({ open: true, pending: null });
  });

  it("toggle closes an open menu and drops any staged pick", () => {
    expect(toggleModelMenu({ open: true, pending: "local" })).toEqual({ open: false, pending: null });
  });

  it("picking the CURRENT row closes the menu with no staged pick", () => {
    const next = pickModelRow({ name: "local", isCurrent: true });
    expect(next).toEqual({ open: false, pending: null });
  });

  it("picking a DIFFERENT row stages it for confirmation, menu stays open", () => {
    const next = pickModelRow({ name: "sonnet", isCurrent: false });
    expect(next).toEqual({ open: true, pending: "sonnet" });
  });

  it("cancel drops the staged pick but keeps the menu open on the row list", () => {
    const staged = pickModelRow({ name: "sonnet", isCurrent: false });
    expect(cancelModelSwitch(staged)).toEqual({ open: true, pending: null });
  });

  it("confirm closes the menu entirely (the wire half is a separate, explicit dispatch -- see modelChipHandlers below)", () => {
    expect(confirmModelSwitch()).toEqual({ open: false, pending: null });
  });

  it("Esc / click-outside close the same way the chip's own toggle-to-close does", () => {
    expect(closeModelMenu()).toEqual({ open: false, pending: null });
  });
});

describe("modelChipHandlers -- wires the confirm button to the EXISTING /model AppEvent, no second path", () => {
  it("dispatches exactly switch_model { name }, the same event `reducer.test.ts`'s own \"/model switching\" tests prove runs the three-request unsubscribe -> create -> subscribe chain and pushes the new-session notice", () => {
    const dispatched: unknown[] = [];
    const store = { getSnapshot: () => { throw new Error("unused"); }, subscribe: () => () => {}, dispatch: (e: unknown) => dispatched.push(e) };
    const handlers = modelChipHandlers(store);
    handlers.onSwitchModel("sonnet");
    expect(dispatched).toEqual([{ type: "switch_model", name: "sonnet" }]);
  });

  it("picking-current never reaches this handler at all (asserted at the pure-state level above: pickModelRow's current branch never produces a `pending` for confirmModelSwitch/onSwitchModel to act on)", () => {
    // No store interaction to assert here, deliberately -- the guarantee is structural: the
    // confirm strip (and therefore `handleConfirm`/`onSwitchModel`) only ever renders/fires
    // when `menu.pending !== null`, and `pickModelRow`'s own test above proves the current row
    // never sets `pending`.
    expect(pickModelRow({ name: "local", isCurrent: true }).pending).toBeNull();
  });
});

describe("providerMonogram -- the letter in the chip's round provider glyph", () => {
  it("is the dialect's first letter, upper-cased", () => {
    expect(providerMonogram("anthropic", "claude")).toBe("A");
    expect(providerMonogram("openai", "gpt")).toBe("O");
    expect(providerMonogram("openai (ollama)", "qwen")).toBe("O");
  });

  it("falls back to the model's own name when the dialect is unknown or blank", () => {
    expect(providerMonogram(null, "qwen3.8")).toBe("Q");
    expect(providerMonogram(undefined, "local")).toBe("L");
    expect(providerMonogram("   ", "mistral")).toBe("M");
  });

  it("is `?` when there is nothing at all to take a letter from", () => {
    expect(providerMonogram("", "")).toBe("?");
    expect(providerMonogram(null, "  ")).toBe("?");
  });

  it("takes the first code POINT, so a name led by an astral character is not cut in half", () => {
    expect(providerMonogram(null, "🦙llama")).toBe("🦙");
  });

  it("the chip's facts carry the CURRENT model's monogram, matched the same name-or-tag way isCurrent is", () => {
    const roster = [model({ name: "first", dialect: "anthropic" }), model({ name: "second", model_tag: "qwen", dialect: "openai (ollama)" })];
    expect(modelChipFacts(roster, "second").currentMonogram).toBe("O");
    expect(modelChipFacts(roster, "qwen").currentMonogram).toBe("O"); // by model_tag
    expect(modelChipFacts(roster, "first").currentMonogram).toBe("A");
  });

  it("a session whose model is not in the roster takes its letter from the name it reports", () => {
    expect(modelChipFacts([model({ name: "first", dialect: "anthropic" })], "mystery").currentMonogram).toBe("M");
  });
});

const ROSTER: readonly ModelProfileView[] = [
  model({ name: "scripted-daemon", model_tag: "scripted-daemon", dialect: "anthropic" }),
  model({ name: "local", model_tag: "qwen3.8:27b-mlx", dialect: "openai (ollama)" }),
];

function renderChip(overrides: { readonly models?: readonly ModelProfileView[]; readonly currentModelName?: string } = {}): string {
  return renderToStaticMarkup(createElement(ModelChip, { models: ROSTER, currentModelName: "scripted-daemon", onSwitchModel: () => {}, ...overrides }));
}

describe("ModelChip -- the closed chip's markup", () => {
  it("renders nothing at all for an empty roster (Constraint 2), never a placeholder chip", () => {
    expect(renderChip({ models: [] })).toBe("");
  });

  it("keeps data-model-chip and the menu-button semantics, collapsed", () => {
    const markup = renderChip();
    expect(markup).toMatch(/<button type="button" data-model-chip="true" aria-haspopup="menu" aria-expanded="false"/);
    expect(markup).not.toContain("data-model-menu");
  });

  it("is a borderless 28px round chip at 12px, filling on hover", () => {
    const trigger = renderChip().match(/<button[^>]*>/)?.[0] ?? "";
    for (const token of ["h-[28px]", "rounded-full", "px-2", "text-[12px]", "hover:bg-surface-selected"]) {
      expect(trigger).toContain(token);
    }
    expect(trigger).not.toMatch(/\bborder\b/);
  });

  it("holds the provider monogram (a 16px ring on the stronger hairline, 10px semibold, decorative), the model name in bold strong ink, and a 12px chevron", () => {
    const markup = renderChip();
    expect(markup).toMatch(
      /<span aria-hidden="true" class="[^"]*h-\[16px\] w-\[16px\][^"]*rounded-full border border-rule-strong text-\[10px\][^"]*font-semibold[^"]*">A<\/span>/,
    );
    expect(markup).toMatch(/<span class="[^"]*font-semibold text-strong">scripted-daemon<\/span>/);
    expect(markup).toMatch(/<svg[^>]*width="12"[^>]*aria-hidden="true"/);
  });

  it("the monogram is the same 16px glyph the sidebar's session cards draw -- one size, one hairline, one type size -- so the two read as one", () => {
    const glyph = renderChip().match(/<span aria-hidden="true" class="[^"]*">A<\/span>/)?.[0] ?? "";
    for (const token of ["h-[16px]", "w-[16px]", "rounded-full", "border-rule-strong", "text-[10px]", "font-semibold"]) {
      expect(glyph).toContain(token);
    }
    // the old, nearly invisible 14px / 9px / `--rule` glyph is gone
    expect(glyph).not.toContain("14px");
    expect(glyph).not.toContain("9px");
    expect(glyph).not.toMatch(/border-rule(?!-)/);
  });

  it("the monogram follows the current model's dialect, and the name follows currentModelName", () => {
    const markup = renderChip({ currentModelName: "local" });
    expect(markup).toMatch(/text-\[10px\][^>]*>O<\/span>/);
    expect(markup).toContain(">local<");
  });

  it("says once, in its tooltip, that the model is fixed for the session -- the sentence the old permanent label carried", () => {
    expect(renderChip()).toContain('title="model — fixed for this session; switching starts a new session"');
  });

  it("no longer prints that sentence as permanent text beside the chip", () => {
    expect(renderChip()).not.toContain("model — fixed for this session</span>");
  });

  it("has no old identity: no accent dot, no steel, no mono pill, no raised card fill", () => {
    const markup = renderChip();
    expect(markup).not.toContain("font-label");
    expect(markup).not.toContain("steel");
    expect(markup).not.toContain("bg-surface-card");
    expect(markup).not.toContain("⌄");
  });
});

function renderMenu(menu: ModelMenuState, currentModelName = "scripted-daemon"): string {
  return renderToStaticMarkup(
    createElement(ModelMenu, {
      facts: modelChipFacts(ROSTER, currentModelName),
      menu,
      onPickRow: () => {},
      onConfirm: () => {},
      onCancel: () => {},
    }),
  );
}

/** The whole `<div …>…</div>` whose opening tag starts at `start` -- depth-counted, since the rows
 * nest `<span>`s but never a second kind of block, and a static render closes every tag. */
function divAt(markup: string, start: number): string {
  let depth = 0;
  for (const tag of markup.slice(start).matchAll(/<div\b|<\/div>/g)) {
    depth += tag[0] === "</div>" ? -1 : 1;
    if (depth === 0) {
      return markup.slice(start, start + tag.index + tag[0].length);
    }
  }
  throw new Error("an unbalanced <div> in the static markup");
}

describe("openFocusIndex -- which row takes focus when the menu opens (APG: a radio menu opens on its checked item)", () => {
  it("is the current model's row", () => {
    expect(openFocusIndex(modelChipFacts(ROSTER, "scripted-daemon").rows)).toBe(0);
    expect(openFocusIndex(modelChipFacts(ROSTER, "local").rows)).toBe(1);
  });

  it("matches the current model by name OR tag, the same either/or `isCurrent` uses", () => {
    expect(openFocusIndex(modelChipFacts(ROSTER, "qwen3.8:27b-mlx").rows)).toBe(1);
  });

  it("is the first row when no row is current (a session whose model is not in the roster), and 0 for an empty list", () => {
    expect(openFocusIndex(modelChipFacts(ROSTER, "mystery").rows)).toBe(0);
    expect(openFocusIndex([])).toBe(0);
  });
});

describe("ModelMenu -- the open popover's markup", () => {
  const markup = renderMenu({ open: true, pending: null });

  it("keeps data-model-menu on the popover, with a role=menu named `model` inside it", () => {
    expect(markup).toMatch(/^<div data-model-menu="true" class="/);
    expect(markup).toContain('<div role="menu" aria-label="model"');
    expect(markup.match(/role="menu"/g)).toHaveLength(1);
  });

  it("is the popover look: page surface, hairline border, 10px radius, popover shadow, opening upward", () => {
    const menu = markup.match(/^<div[^>]*>/)?.[0] ?? "";
    for (const token of ["bg-surface-page", "border", "border-rule", "rounded-[10px]", "shadow-popover", "absolute", "bottom-full"]) {
      expect(menu).toContain(token);
    }
  });

  it("says the model is fixed per session in its header", () => {
    expect(markup).toContain("model — fixed per session");
  });

  it("renders one row per roster entry carrying data-model-row and data-model-current -- the hooks entry.spec.ts reads", () => {
    const rows = markup.match(/<button[^>]*data-model-row="[^"]*"[^>]*>/g) ?? [];
    expect(rows).toHaveLength(2);
    expect(rows[0]).toContain('data-model-row="scripted-daemon"');
    expect(rows[0]).toContain('data-model-current="true"');
    expect(rows[1]).toContain('data-model-row="local"');
    expect(rows[1]).toContain('data-model-current="false"');
  });

  it("each row is a keyboard-reachable menuitemradio button, checked when it is the current model", () => {
    const rows = markup.match(/<button[^>]*data-model-row="[^"]*"[^>]*>/g) ?? [];
    for (const row of rows) {
      expect(row).toContain('type="button"');
      expect(row).toContain('role="menuitemradio"');
    }
    expect(rows[0]).toContain('aria-checked="true"');
    expect(rows[1]).toContain('aria-checked="false"');
  });

  // Review B2 (2026-10-01). The arrow keys and the focus move are effects and event handlers, which
  // a static render never runs; what this level CAN pin is the shape they work on -- every row a
  // menuitemradio, nothing else owned by the menu -- and `nextMenuIndex` (the model the handler
  // calls) is pinned in `menuModel.test.ts`.
  it("the role=menu element holds ONLY the menuitemradio rows: the heading and the confirm strip sit beside it, not in it", () => {
    const staged = renderMenu({ open: true, pending: "local" });
    const menu = divAt(staged, staged.lastIndexOf("<div", staged.indexOf('role="menu"')));
    const buttons = menu.match(/<button[^>]*>/g) ?? [];
    expect(buttons).toHaveLength(2);
    for (const button of buttons) {
      expect(button).toContain('role="menuitemradio"');
    }
    expect(menu).not.toContain("data-model-confirm");
    expect(menu).not.toMatch(/<p[\s>]/);
    expect(menu).not.toContain("model — fixed per session");
    // ...but all of it is still inside the popover (`[data-model-menu]`), after the rows
    expect(staged).toContain("data-model-confirm");
    expect(staged.indexOf("data-model-confirm")).toBeGreaterThan(staged.indexOf(menu) + menu.length - 1);
  });

  it("every plain button the menu owned is gone: the only buttons OUTSIDE the role=menu element are the confirm strip's two", () => {
    const outsideMenu = (html: string): string => html.replace(divAt(html, html.lastIndexOf("<div", html.indexOf('role="menu"'))), "");
    const staged = outsideMenu(renderMenu({ open: true, pending: "local" }));
    expect(staged.match(/<button/g)).toHaveLength(2);
    expect(staged).not.toContain("menuitemradio");
    // with nothing staged there is no strip, so nothing but the rows is a button at all
    expect(outsideMenu(renderMenu({ open: true, pending: null })).match(/<button/g)).toBeNull();
  });

  it("the rows stay in the tab order (no tabindex): Tab is how a keyboard user reaches the confirm strip's buttons", () => {
    for (const row of markup.match(/<button[^>]*data-model-row="[^"]*"[^>]*>/g) ?? []) {
      expect(row).not.toContain("tabindex");
    }
  });

  it("puts a check icon on the current row only", () => {
    expect(markup.match(/lucide-check/g)).toHaveLength(1);
    const [firstRow = "", secondRow = ""] = markup.split('data-model-row="local"');
    expect(firstRow).toContain("lucide-check");
    expect(secondRow).not.toContain("lucide-check");
  });

  it("still prints the visible `current` / `default` badge text and the detail line (the e2e suite reads both)", () => {
    expect(markup).toContain("· current · default");
    expect(markup).toContain(">anthropic<"); // tag === name, so the detail is the dialect alone
    expect(markup).toContain(">qwen3.8:27b-mlx · openai (ollama)<");
  });

  it("13px names in strong ink over 12px muted detail lines", () => {
    expect(markup).toMatch(/<span class="truncate text-\[13px\][^"]*text-strong">scripted-daemon<\/span>/);
    expect(markup).toMatch(/<span class="truncate text-\[12px\][^"]*text-muted">anthropic<\/span>/);
  });

  it("shows no confirm strip until a different row is staged", () => {
    expect(markup).not.toContain("data-model-confirm");
  });

  it("a staged pick shows the confirm strip, with both buttons, and highlights the staged row", () => {
    const staged = renderMenu({ open: true, pending: "local" });
    expect(staged).toContain("data-model-confirm");
    expect(staged).toContain(">start new session</button>");
    expect(staged).toContain(">keep scripted-daemon</button>");
    expect(staged).toContain("a session&#x27;s model is fixed");
    const stagedRow = staged.match(/<button[^>]*data-model-row="local"[^>]*>/)?.[0] ?? "";
    expect(stagedRow).toContain("bg-surface-selected");
    expect(staged.match(/<button[^>]*data-model-row="scripted-daemon"[^>]*>/)?.[0]).not.toMatch(/(?<!hover:|focus-visible:)bg-surface-selected/);
  });

  it("the confirm button is the filled accent primary and the cancel button a hairline secondary", () => {
    const staged = renderMenu({ open: true, pending: "local" });
    expect(staged).toMatch(/<button type="button" class="[^"]*bg-accent[^"]*text-on-accent[^"]*">start new session<\/button>/);
    expect(staged).toMatch(/<button type="button" class="[^"]*border border-rule-strong[^"]*">keep scripted-daemon<\/button>/);
  });

  it("is what every menu state the pure machine produces renders without throwing", () => {
    const states: ModelMenuState[] = [
      initialModelMenuState(),
      toggleModelMenu(initialModelMenuState()),
      pickModelRow({ name: "local", isCurrent: false }),
      cancelModelSwitch(pickModelRow({ name: "local", isCurrent: false })),
      confirmModelSwitch(),
      closeModelMenu(),
    ];
    for (const state of states) {
      expect(renderMenu(state)).toContain("data-model-menu");
    }
  });

  it("has no old identity in it", () => {
    const staged = renderMenu({ open: true, pending: "local" });
    expect(staged).not.toContain("font-label");
    expect(staged).not.toContain("font-display");
    expect(staged).not.toContain("steel");
    expect(staged).not.toContain("btn-primary");
  });
});
