// permission-modes-plan.md Task 9's own "Tests first" list: the label total record, and the
// chip's markup (absent on `null`, present with `data-mode-chip`/`data-mode`/`data-mode-pending`
// otherwise) -- `web/src/ui/Composer.test.ts`'s own `renderStrip` pattern (`react-dom/server`'s
// `renderToStaticMarkup`, no DOM/jsdom needed, `vitest.config.ts`'s `environment: "node"`, Global
// Constraint 13), applied to a second component the same way.
//
// docs/plans/ui-mac-native-plan.md T6 turns the chip into a dropdown, which adds three kinds of
// coverage below: the pure menu model (`modeMenuRows`, `modePickFor`, the order and the icon
// choice -- all decisions, no DOM), the TRIGGER's markup (the hooks that survived: the data
// attributes, the `title`, `disabled`, the label the e2e suite reads), and the OPEN menu's markup,
// rendered through the exported presentational `ModeMenu` (a static render runs no effects, so
// the menu's focus move and its Escape/click-outside listeners are not exercised here -- they are
// the same shape as `ui/Menu.tsx`'s and `ui/ModelChip.tsx`'s, whose keyboard model
// (`nextMenuIndex`, `MENU_KEYDOWN_LISTENER_OPTIONS`) `menuModel.test.ts` pins).
import { createElement, createRef } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { MODE_MENU_ORDER, ModeChip, ModeMenu, modeChipLabel, modeIconKind, modeMenuRows, modePickFor } from "./ModeChip";
import type { ModeChipProps } from "./ModeChip";
import type { PermissionMode } from "../wire/generated/PermissionMode";

describe("modeChipLabel -- a total record over PermissionMode (Global Constraint 22), plus the pending suffix", () => {
  it("reads the bare mode word when nothing is pending", () => {
    expect(modeChipLabel("ask", null)).toBe("ask");
    expect(modeChipLabel("plan", null)).toBe("plan");
    expect(modeChipLabel("auto", null)).toBe("auto");
  });

  it("reads '<target> · next turn' while pending -- the worked example, ask -> plan mid-turn", () => {
    expect(modeChipLabel("ask", "plan")).toBe("plan · next turn");
  });

  it("the suffix follows the TARGET's own label, not the mode still nominally in force -- the mapping is total over both directions", () => {
    expect(modeChipLabel("plan", "ask")).toBe("ask · next turn");
  });

  it("every PermissionMode arm has a label -- a total record, so a third arm would be a compile error, not a silent gap", () => {
    const modes: PermissionMode[] = ["ask", "plan", "auto"];
    for (const mode of modes) {
      expect(modeChipLabel(mode, null).length).toBeGreaterThan(0);
    }
  });
});

function renderChip(props: Partial<ModeChipProps> & Pick<ModeChipProps, "mode" | "pendingTo" | "disabled" | "onToggle">): string {
  return renderToStaticMarkup(createElement(ModeChip, props));
}

describe("ModeChip -- the composer strip's own markup (permission-modes-plan.md Task 9)", () => {
  it("renders NOTHING at all when the session's mode is not loaded yet -- never a guessed 'ask' (Ruling P7, Global Constraint 10)", () => {
    const markup = renderChip({ mode: null, pendingTo: null, disabled: false, onToggle: () => {} });
    expect(markup).toBe("");
  });

  it("renders data-mode-chip, data-mode, and data-mode-pending=\"false\" for an ordinary (non-pending) mode", () => {
    const markup = renderChip({ mode: "ask", pendingTo: null, disabled: false, onToggle: () => {} });
    expect(markup).toContain("data-mode-chip=\"true\"");
    expect(markup).toContain('data-mode="ask"');
    expect(markup).toContain('data-mode-pending="false"');
    expect(markup).toContain(">ask<");
  });

  it("data-mode reflects the CURRENT effective mode, not the pending target, while data-mode-pending flips to \"true\" and the label carries the target with its suffix", () => {
    const markup = renderChip({ mode: "ask", pendingTo: "plan", disabled: false, onToggle: () => {} });
    expect(markup).toContain('data-mode="ask"');
    expect(markup).toContain('data-mode-pending="true"');
    expect(markup).toContain(">plan · next turn<");
  });

  it("renders plan's own chip the same way", () => {
    const markup = renderChip({ mode: "plan", pendingTo: null, disabled: false, onToggle: () => {} });
    expect(markup).toContain('data-mode="plan"');
    expect(markup).toContain(">plan<");
  });

  it("carries the disabled attribute when the ordinary slot is busy -- the ONE reason this chip disables itself", () => {
    const busy = renderChip({ mode: "ask", pendingTo: null, disabled: true, onToggle: () => {} });
    expect(busy).toContain("disabled=\"\"");
    const free = renderChip({ mode: "ask", pendingTo: null, disabled: false, onToggle: () => {} });
    expect(free).not.toContain('disabled=""');
  });

  it("the trigger is a plain <button type=\"button\"> -- Enter/Space open the menu for free -- inside a `relative` wrapper that anchors it", () => {
    const markup = renderChip({ mode: "ask", pendingTo: null, disabled: false, onToggle: () => {} });
    expect(markup).toMatch(/^<div class="relative shrink-0"><button type="button" /);
    expect(markup.match(/<button/g)).toHaveLength(1);
  });
});

describe("ModeChip -- the dropdown's trigger (ui-mac-native-plan.md D8/T6)", () => {
  const markup = renderChip({ mode: "ask", pendingTo: null, disabled: false, onToggle: () => {} });
  const trigger = markup.match(/<button[^>]*>/)?.[0] ?? "";

  it("keeps every hook on the TRIGGER itself: data-mode-chip, data-mode, data-mode-pending and the title", () => {
    expect(trigger).toContain('data-mode-chip="true"');
    expect(trigger).toContain('data-mode="ask"');
    expect(trigger).toContain('data-mode-pending="false"');
    expect(trigger).toContain('title="permission mode: ask');
  });

  it("announces itself as a menu button, collapsed, and renders no menu until opened", () => {
    expect(trigger).toContain('aria-haspopup="menu"');
    expect(trigger).toContain('aria-expanded="false"');
    expect(markup).not.toContain('role="menu"');
    expect(markup).not.toContain("menuitemradio");
  });

  it("is the borderless 28px chip: round, 12px, filling on hover (only while enabled), dimmed when disabled", () => {
    for (const token of ["h-[28px]", "rounded-full", "px-2", "text-[12px]", "enabled:hover:bg-surface-selected", "disabled:opacity-40"]) {
      expect(trigger).toContain(token);
    }
    expect(trigger).not.toMatch(/\bborder\b/);
  });

  it("its text is EXACTLY the mode word (permission-modes.spec.ts asserts toHaveText('ask')); the capital is CSS, not DOM", () => {
    // icons are SVG (no text) and the label is one span, so the button's whole text is the label
    expect(markup.replace(/<svg[\s\S]*?<\/svg>/g, "").replace(/<[^>]+>/g, "")).toBe("ask");
    expect(markup).toContain("first-letter:uppercase");
  });

  it("leads with an icon and ends with a chevron, both decorative (aria-hidden) so neither adds to the accessible name", () => {
    expect(markup.match(/<svg/g)).toHaveLength(2);
    expect(markup.match(/<svg[^>]*aria-hidden="true"/g)).toHaveLength(2);
    expect(markup).toContain('width="14"'); // the lock
    expect(markup).toContain('width="12"'); // the chevron
  });

  it("carries no old identity: no mono pill, no steel, no raised card fill", () => {
    expect(markup).not.toContain("font-label");
    expect(markup).not.toContain("text-steel");
    expect(markup).not.toContain("bg-surface-card");
  });
});

describe("modeIconKind -- a closed lock while the harness holds the line, an open one in auto", () => {
  it("ask and plan are locked, auto is unlocked", () => {
    expect(modeIconKind("ask")).toBe("lock");
    expect(modeIconKind("plan")).toBe("lock");
    expect(modeIconKind("auto")).toBe("unlock");
  });

  it("the chip draws a DIFFERENT glyph for auto than for ask", () => {
    const ask = renderChip({ mode: "ask", pendingTo: null, disabled: false, onToggle: () => {} });
    const auto = renderChip({ mode: "auto", pendingTo: null, disabled: false, onToggle: () => {} });
    const iconOf = (markup: string): string => markup.match(/<svg[\s\S]*?<\/svg>/)?.[0] ?? "";
    expect(iconOf(ask)).not.toBe("");
    expect(iconOf(ask)).not.toBe(iconOf(auto));
  });
});

describe("the chip's title tooltip (auto-mode-plan.md Task 9, auto-mode.md §8.6) -- a total record over the CURRENT mode, never pendingTo", () => {
  it("every PermissionMode arm has a non-empty title ending in the click-to-change affordance", () => {
    const modes: PermissionMode[] = ["ask", "plan", "auto"];
    for (const mode of modes) {
      const markup = renderChip({ mode, pendingTo: null, disabled: false, onToggle: () => {} });
      expect(markup).toContain("click to change");
    }
  });

  it("ask's title names the allowlist/approval behaviour", () => {
    const markup = renderChip({ mode: "ask", pendingTo: null, disabled: false, onToggle: () => {} });
    expect(markup).toContain("commands off the allowlist wait for your approval");
  });

  it("plan's title says read-only", () => {
    const markup = renderChip({ mode: "plan", pendingTo: null, disabled: false, onToggle: () => {} });
    expect(markup).toContain("permission mode: plan — read-only");
  });

  it("auto's title names the sandbox, no network, and the local-history honesty statement verbatim", () => {
    const markup = renderChip({ mode: "auto", pendingTo: null, disabled: false, onToggle: () => {} });
    expect(markup).toContain("no network");
    expect(markup).toContain("Pushed work is safe; local history is not protected");
  });

  it("the tooltip tracks the CURRENT mode, not a pending target -- a chip mid-change to auto still shows ask's own title", () => {
    const markup = renderChip({ mode: "ask", pendingTo: "auto", disabled: false, onToggle: () => {} });
    expect(markup).toContain("permission mode: ask");
    expect(markup).not.toContain("no network");
  });

  it("is byte-for-byte the string the chip has always carried (permission-modes.spec.ts reads the auto one by regex)", () => {
    const title = (mode: PermissionMode): string => renderChip({ mode, pendingTo: null, disabled: false, onToggle: () => {} }).match(/title="([^"]*)"/)?.[1] ?? "";
    expect(title("ask")).toBe("permission mode: ask — commands off the allowlist wait for your approval · click to change");
    expect(title("plan")).toBe("permission mode: plan — read-only · click to change");
    expect(title("auto")).toBe(
      "permission mode: auto — shell commands run without asking, sandboxed: writes only in this project and the temp dir, .git hooks/config read-only, no network. Pushed work is safe; local history is not protected · click to change",
    );
  });
});

describe("the menu's model -- three rows, in the plan's order, one checked", () => {
  it("lists Ask, Plan, Auto in that order (a reading order, not the reducer's ask -> auto -> plan cycle)", () => {
    expect(MODE_MENU_ORDER).toEqual(["ask", "plan", "auto"]);
    expect(modeMenuRows("ask").map((row) => row.mode)).toEqual(["ask", "plan", "auto"]);
  });

  it("covers every PermissionMode exactly once -- a total record underneath, so a fourth arm is a compile error", () => {
    const modes: PermissionMode[] = ["ask", "plan", "auto"];
    expect([...MODE_MENU_ORDER].sort()).toEqual([...modes].sort());
    expect(new Set(MODE_MENU_ORDER).size).toBe(MODE_MENU_ORDER.length);
  });

  it("labels each row with modeChipLabel's own word -- the existing visible names, unchanged", () => {
    for (const row of modeMenuRows("ask")) {
      expect(row.label).toBe(modeChipLabel(row.mode, null));
    }
  });

  it("gives each row the plan's one-line description", () => {
    const description = (mode: PermissionMode): string | undefined => modeMenuRows("ask").find((row) => row.mode === mode)?.description;
    expect(description("ask")).toBe("asks before risky actions");
    expect(description("plan")).toBe("read-only planning");
    expect(description("auto")).toBe("sandboxed, no network");
  });

  it("checks exactly the selected mode, for each of the three", () => {
    for (const selected of ["ask", "plan", "auto"] as const) {
      const checked = modeMenuRows(selected).filter((row) => row.checked);
      expect(checked.map((row) => row.mode)).toEqual([selected]);
    }
  });

  it("every row's tooltip carries the full sentence -- auto's with the sandbox facts and the local-history honesty statement", () => {
    const title = (mode: PermissionMode): string => modeMenuRows("ask").find((row) => row.mode === mode)?.title ?? "";
    expect(title("ask")).toBe("permission mode: ask — commands off the allowlist wait for your approval");
    expect(title("plan")).toBe("permission mode: plan — read-only");
    expect(title("auto")).toContain("no network");
    expect(title("auto")).toContain("Pushed work is safe; local history is not protected");
    // a tooltip on a MENU ITEM does not tell you to click -- you already did
    for (const mode of ["ask", "plan", "auto"] as const) {
      expect(title(mode)).not.toContain("click to change");
    }
  });
});

describe("modePickFor -- what choosing a row asks the host to do", () => {
  it("names the mode through onSetMode when the host threads it", () => {
    expect(modePickFor("ask", null, "plan", true)).toEqual({ kind: "set", target: "plan" });
    expect(modePickFor("plan", null, "auto", true)).toEqual({ kind: "set", target: "auto" });
    expect(modePickFor("auto", null, "ask", true)).toEqual({ kind: "set", target: "ask" });
  });

  it("choosing the mode already in effect is a no-op -- no round trip for something the reducer would refuse", () => {
    for (const mode of ["ask", "plan", "auto"] as const) {
      expect(modePickFor(mode, null, mode, true)).toEqual({ kind: "none" });
      expect(modePickFor(mode, null, mode, false)).toEqual({ kind: "none" });
    }
  });

  it("while a change is pending, the mode that counts as 'current' is the pending TARGET -- the reducer's own `modePendingTo ?? mode`", () => {
    // ask -> plan is outstanding: choosing plan again is a no-op, choosing ask (the mode still in force) is a real request
    expect(modePickFor("ask", "plan", "plan", true)).toEqual({ kind: "none" });
    expect(modePickFor("ask", "plan", "ask", true)).toEqual({ kind: "set", target: "ask" });
    expect(modePickFor("ask", "plan", "auto", true)).toEqual({ kind: "set", target: "auto" });
  });

  it("falls back to the OLD cycle (onToggleMode) only when the host has no onSetMode", () => {
    expect(modePickFor("ask", null, "plan", false)).toEqual({ kind: "toggle" });
    expect(modePickFor("plan", null, "auto", false)).toEqual({ kind: "toggle" });
  });
});

function renderMenu(selected: PermissionMode): string {
  return renderToStaticMarkup(createElement(ModeMenu, { selected, anchorRef: createRef<HTMLElement>(), onPick: () => {}, onClose: () => {} }));
}

describe("ModeMenu -- the open dropdown's markup", () => {
  const markup = renderMenu("plan");

  it("is a role=menu with three menuitemradio, in order, each carrying its own data hook", () => {
    expect(markup).toMatch(/^<div role="menu" aria-label="permission mode" data-mode-menu="true"/);
    expect(markup.match(/role="menuitemradio"/g)).toHaveLength(3);
    expect(markup.match(/data-mode-option="(\w+)"/g)).toEqual(['data-mode-option="ask"', 'data-mode-option="plan"', 'data-mode-option="auto"']);
  });

  it("marks exactly the selected row aria-checked=true and the other two false", () => {
    const checked = (markup.match(/<button[^>]*>/g) ?? []).map((tag) => [tag.match(/data-mode-option="(\w+)"/)?.[1], /aria-checked="true"/.test(tag)] as const);
    expect(checked).toEqual([
      ["ask", false],
      ["plan", true],
      ["auto", false],
    ]);
    expect(markup.match(/aria-checked="true"/g)).toHaveLength(1);
    expect(markup.match(/aria-checked="false"/g)).toHaveLength(2);
  });

  it("each row is a real <button>, out of the tab order (focus is moved programmatically), with the menu's own row look", () => {
    const rows = markup.match(/<button[^>]*role="menuitemradio"[^>]*>/g) ?? [];
    expect(rows).toHaveLength(3);
    for (const row of rows) {
      expect(row).toContain('type="button"');
      expect(row).toContain('tabindex="-1"');
      expect(row).toContain("hover:bg-surface-selected");
      expect(row).toContain("focus-visible:bg-surface-selected");
    }
  });

  it("shows each mode's name and its one-line 12px muted description", () => {
    for (const [word, sentence] of [
      ["ask", "asks before risky actions"],
      ["plan", "read-only planning"],
      ["auto", "sandboxed, no network"],
    ] as const) {
      expect(markup).toMatch(new RegExp(`<span id="[^"]+" class="text-\\[13px\\][^"]*text-strong[^"]*first-letter:uppercase">${word}</span>`));
      expect(markup).toMatch(new RegExp(`<span id="[^"]+" class="text-\\[12px\\][^"]*text-muted[^"]*">${sentence}</span>`));
    }
  });

  it("wires the accessible NAME to the mode word and the DESCRIPTION to the sentence, by id", () => {
    for (const row of markup.match(/<button[^>]*role="menuitemradio"[^>]*>/g) ?? []) {
      const labelledBy = row.match(/aria-labelledby="([^"]+)"/)?.[1];
      const describedBy = row.match(/aria-describedby="([^"]+)"/)?.[1];
      expect(labelledBy).toBeDefined();
      expect(describedBy).toBeDefined();
      expect(labelledBy).not.toBe(describedBy);
      expect(markup).toContain(`id="${labelledBy}"`);
      expect(markup).toContain(`id="${describedBy}"`);
    }
  });

  it("puts a check icon on the selected row only", () => {
    // 3 rows, each possibly with one trailing SVG: only the selected one has it
    expect(markup.match(/<svg/g)).toHaveLength(1);
    expect(markup).toContain("lucide-check");
  });

  it("is the popover look: page surface, hairline border, 10px radius, popover shadow, opening upward", () => {
    const menu = markup.match(/^<div[^>]*>/)?.[0] ?? "";
    for (const token of ["bg-surface-page", "border", "border-rule", "rounded-[10px]", "shadow-popover", "absolute", "bottom-full"]) {
      expect(menu).toContain(token);
    }
  });

  it("carries the auto honesty statement as the Auto row's tooltip -- every surface that describes Auto repeats it", () => {
    const autoRow = markup.match(/<button[^>]*data-mode-option="auto"[^>]*>/)?.[0] ?? "";
    expect(autoRow).toContain("Pushed work is safe; local history is not protected");
    expect(autoRow).toContain("no network");
  });

  it("has no old identity in it", () => {
    expect(markup).not.toContain("font-label");
    expect(markup).not.toContain("steel");
    expect(markup).not.toContain("heat");
  });
});
