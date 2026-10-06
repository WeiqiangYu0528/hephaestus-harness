// `MessageActions.tsx` (the T1c brief, 2026-10-06), statically rendered with `react-dom/server`'s
// `renderToStaticMarkup` -- the same render-to-string pattern `Menu`'s tests use (Global Constraint 13,
// no DOM). Effects do not run under that renderer, so focus, the window listeners and the open/close
// state are out of reach here by construction; what this file CAN pin is the structure a screen reader
// and a Playwright locator read: the button's name and hooks, when it is visible, the menu's roles,
// items, disabled semantics and fixed position. Which items are enabled is `rewindModel.test.ts`'s.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { MessageActions, MessageMenu } from "./MessageActions";
import type { MessageMenuProps } from "./MessageActions";
import { messageActionsFor, messageMenuItems } from "./rewindModel";

const IDLE = messageActionsFor({ turnRunning: false, snapshotCaptured: true });

function buttonMarkup(): string {
  return renderToStaticMarkup(createElement(MessageActions, { states: IDLE, onFork: () => {}, onRewind: () => {} }));
}

function menuMarkup(overrides: Partial<MessageMenuProps> = {}): string {
  return renderToStaticMarkup(
    createElement(MessageMenu, {
      items: messageMenuItems(IDLE),
      placement: { left: 120, top: 300, bottom: null },
      anchorRef: { current: null },
      onChoose: () => {},
      onClose: () => {},
      ...overrides,
    }),
  );
}

/** The opening tag of the row carrying `data-message-action="<id>"`. */
function itemTag(markup: string, id: string): string {
  const match = new RegExp(`<button[^>]*data-message-action="${id}"[^>]*>`).exec(markup);
  if (match === null) {
    throw new Error(`no item with data-message-action="${id}" in: ${markup}`);
  }
  return match[0];
}

describe("MessageActions -- the control beside a human message", () => {
  it("is one button named `message actions`, a menu button that starts closed", () => {
    const markup = buttonMarkup();
    expect(markup.match(/<button/g)).toHaveLength(1);
    expect(markup).toContain('aria-label="message actions"');
    expect(markup).toContain('aria-haspopup="menu"');
    expect(markup).toContain('aria-expanded="false"');
    expect(markup).toContain("data-message-actions");
    expect(markup).toContain('type="button"');
  });

  it("draws no menu until it is opened", () => {
    expect(buttonMarkup()).not.toContain('role="menu"');
  });

  it("is invisible until the pointer is on the message or the keyboard is on the control, and never hidden from the keyboard", () => {
    const markup = buttonMarkup();
    for (const token of ["opacity-0", "group-hover:opacity-100", "group-focus-within:opacity-100", "focus-visible:opacity-100"]) {
      expect(markup).toContain(token);
    }
    // visually hidden by opacity alone: still a focusable, tabbable button
    expect(markup).not.toMatch(/\shidden[\s=>]/);
    expect(markup).not.toContain("tabindex");
  });

  it("is a small round 22px button with the ⋯ glyph, decorative for assistive tech", () => {
    const markup = buttonMarkup();
    expect(markup).toContain("h-[22px]");
    expect(markup).toContain("w-[22px]");
    expect(markup).toContain("rounded-full");
    expect(markup).toContain("lucide-ellipsis");
    expect(markup).toContain('aria-hidden="true"');
  });
});

describe("MessageMenu -- the two-item menu", () => {
  it("is a role=menu named `message actions`", () => {
    const markup = menuMarkup();
    expect(markup).toContain('role="menu"');
    expect(markup).toContain('aria-label="message actions"');
    expect(markup).toContain("data-message-menu");
  });

  it("has exactly two items, `Fork from here` then `Rewind to here…`, each a menuitem button out of the tab order", () => {
    const markup = menuMarkup();
    expect(markup.match(/role="menuitem"/g)).toHaveLength(2);
    expect(markup.indexOf(">Fork from here<")).toBeGreaterThan(-1);
    expect(markup.indexOf(">Rewind to here…<")).toBeGreaterThan(markup.indexOf(">Fork from here<"));
    for (const id of ["fork", "rewind"]) {
      const tag = itemTag(markup, id);
      expect(tag).toContain('role="menuitem"');
      expect(tag).toContain('type="button"');
      expect(tag).toContain('tabindex="-1"');
    }
  });

  it("enabled items carry no aria-disabled and no tooltip", () => {
    const markup = menuMarkup();
    for (const id of ["fork", "rewind"]) {
      expect(itemTag(markup, id)).not.toContain("aria-disabled");
      expect(itemTag(markup, id)).not.toContain("title=");
    }
  });

  it("a running turn disables both: aria-disabled, the brief's tooltip, faint ink, no hover fill", () => {
    const markup = menuMarkup({ items: messageMenuItems(messageActionsFor({ turnRunning: true, snapshotCaptured: true })) });
    for (const id of ["fork", "rewind"]) {
      const tag = itemTag(markup, id);
      expect(tag).toContain('aria-disabled="true"');
      expect(tag).toContain('title="Wait for the turn to finish"');
      expect(tag).toContain("text-faint");
      expect(tag).not.toContain("hover:bg-surface-selected");
      // aria-disabled, not the disabled attribute: it stays in the keyboard walk and keeps its tooltip
      expect(tag).not.toMatch(/\sdisabled(=|\s|>)/);
    }
  });

  it("no captured snapshot disables rewind alone, with the no-snapshot tooltip", () => {
    const markup = menuMarkup({ items: messageMenuItems(messageActionsFor({ turnRunning: false, snapshotCaptured: false })) });
    expect(itemTag(markup, "fork")).not.toContain("aria-disabled");
    const rewind = itemTag(markup, "rewind");
    expect(rewind).toContain('aria-disabled="true"');
    expect(rewind).toContain('title="No snapshot for this turn. The project is not a git repository, or the turn did not finish."');
  });

  it("is fixed-positioned off the measured button: left and top when it opens below, left and bottom when it flips above", () => {
    const below = menuMarkup({ placement: { left: 120, top: 300, bottom: null } });
    expect(below).toContain("position:fixed");
    expect(below).toContain("left:120px");
    expect(below).toContain("top:300px");
    expect(below).not.toContain("bottom:");
    const above = menuMarkup({ placement: { left: 120, top: null, bottom: 44 } });
    expect(above).toContain("bottom:44px");
    expect(above).not.toContain("top:");
  });

  it("carries the popover family's look: page surface, hairline, 10px radius, popover shadow, window-drag carve-out", () => {
    const markup = menuMarkup();
    for (const token of ["bg-surface-page", "border-rule", "rounded-[10px]", "shadow-popover", "no-drag", "z-30"]) {
      expect(markup).toContain(token);
    }
  });
});
