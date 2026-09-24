// permission-modes-plan.md Task 9's own "Tests first" list: the label total record, and the
// chip's markup (absent on `null`, present with `data-mode-chip`/`data-mode`/`data-mode-pending`
// otherwise) -- `web/src/ui/Composer.test.ts`'s own `renderStrip` pattern (`react-dom/server`'s
// `renderToStaticMarkup`, no DOM/jsdom needed, `vitest.config.ts`'s `environment: "node"`, Global
// Constraint 13), applied to a second component the same way.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { ModeChip, modeChipLabel } from "./ModeChip";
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

function renderChip(props: ModeChipProps): string {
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

  it("is a plain <button> -- click/keyboard (Enter/Space) both toggle for free, no extra key handler needed", () => {
    const markup = renderChip({ mode: "ask", pendingTo: null, disabled: false, onToggle: () => {} });
    expect(markup).toMatch(/^<button /);
  });
});
