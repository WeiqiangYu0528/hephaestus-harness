// T4b (the thinking-level picker): the chip's markup and its open menu's markup -- the hooks the
// e2e suite and the smoke test read (`aria-label="thinking level"`, `data-thinking`, the
// `menuitemradio` rows and their accessible names). `ModeChip.test.ts`'s pattern: `react-dom/server`'s
// `renderToStaticMarkup`, no DOM (`vitest.config.ts`'s `environment: "node"`). A static render runs no
// effects, so the menu's focus move and its Escape/click-outside listeners are not exercised here --
// they are the same shape as `ModeChip.tsx`'s, whose keyboard model `menuModel.test.ts` pins.
import { createElement, createRef } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { ThinkingView } from "../runtime/store";
import { ThinkingChip, ThinkingMenu } from "./ThinkingChip";
import { thinkingOptions } from "./thinkingModel";

/** What the user's own model reports (T4b brief): `none`, `low`, `medium`, `xhigh`, default `medium`. */
const QWEN: ThinkingView = { efforts: ["none", "low", "medium", "xhigh"], defaultEffort: "medium", chosen: null };

function renderChip(view: ThinkingView | null): string {
  return renderToStaticMarkup(createElement(ThinkingChip, { view, onSelect: () => {} }));
}

function renderMenu(view: ThinkingView): string {
  return renderToStaticMarkup(
    createElement(ThinkingMenu, { options: thinkingOptions(view), anchorRef: createRef<HTMLElement>(), onPick: () => {}, onClose: () => {} }),
  );
}

describe("ThinkingChip -- the composer strip's trigger", () => {
  it("renders nothing when the session's model lists no levels, or there is no session", () => {
    expect(renderChip(null)).toBe("");
    expect(renderChip({ efforts: [], defaultEffort: null, chosen: null })).toBe("");
  });

  it("reads Thinking on Default, with the hooks the e2e suite reads", () => {
    const markup = renderChip(QWEN);
    expect(markup).toContain('aria-label="thinking level"');
    expect(markup).toContain('data-thinking="default"');
    expect(markup).toContain('data-thinking-chip="true"');
    expect(markup).toContain('aria-haspopup="menu"');
    expect(markup).toContain('aria-expanded="false"');
    expect(markup).toContain(">Thinking<");
    expect(markup).toContain('title="How much the model reasons before it answers. Applies from your next message."');
  });

  it("reads Thinking: <Level> and carries the level once one is chosen", () => {
    const markup = renderChip({ ...QWEN, chosen: "xhigh" });
    expect(markup).toContain('data-thinking="xhigh"');
    expect(markup).toContain(">Thinking: Extra high<");
  });

  it("reads a stale choice as Default", () => {
    const markup = renderChip({ efforts: ["none", "low"], defaultEffort: null, chosen: "high" });
    expect(markup).toContain('data-thinking="default"');
    expect(markup).toContain(">Thinking<");
  });

  it("is never disabled -- a change made while a turn runs applies to the next message", () => {
    expect(renderChip(QWEN)).not.toContain("disabled");
  });
});

describe("ThinkingMenu -- the open dropdown", () => {
  const markup = renderMenu({ ...QWEN, chosen: "low" });

  it("is a menu named thinking level, holding one menuitemradio per row: Default, Off, Low, Medium, Extra high", () => {
    expect(markup).toContain('role="menu"');
    expect(markup).toContain('aria-label="thinking level"');
    expect(markup.match(/role="menuitemradio"/g)).toHaveLength(5);
    const ids = [...markup.matchAll(/data-thinking-option="([^"]*)"/g)].map((match) => match[1]);
    expect(ids).toEqual(["default", "none", "low", "medium", "xhigh"]);
  });

  it("checks the chosen row and only that one", () => {
    const checked = [...markup.matchAll(/aria-checked="true"[^>]*data-thinking-option="([^"]*)"|data-thinking-option="([^"]*)"[^>]*aria-checked="true"/g)];
    expect(checked.map((match) => match[1] ?? match[2])).toEqual(["low"]);
    expect(markup.match(/aria-checked="true"/g)).toHaveLength(1);
  });

  it("shows the Default row as Default · Medium, with the suffix kept out of the row's accessible name", () => {
    // The visible words read "Default · Medium" ...
    const text = markup.replace(/<[^>]*>/g, "");
    expect(text).toContain("Default · Medium");
    // ... but the name `aria-labelledby` points at is "Default" alone, so a lookup for the Medium row
    // by name is not ambiguous; the suffix is the row's description.
    const labelledBy = /data-thinking-option="default"[^>]*aria-labelledby="([^"]*)"|aria-labelledby="([^"]*)"[^>]*data-thinking-option="default"/.exec(markup);
    const labelId = labelledBy?.[1] ?? labelledBy?.[2];
    expect(labelId).toBeDefined();
    expect(markup).toMatch(new RegExp(`id="${labelId}"[^>]*>Default<`));
    expect(markup).toMatch(/aria-describedby="[^"]*"/);
  });

  it("gives every other row its plain label as its name, and no description", () => {
    const text = markup.replace(/<[^>]*>/g, "");
    for (const label of ["Off", "Low", "Medium", "Extra high"]) {
      expect(text).toContain(label);
    }
    expect(markup.match(/aria-describedby=/g)).toHaveLength(1);
  });

  it("has no suffix at all when the roster does not know the default", () => {
    const bare = renderMenu({ ...QWEN, defaultEffort: null });
    expect(bare.replace(/<[^>]*>/g, "")).not.toContain("·");
    expect(bare).not.toContain("aria-describedby=");
  });
});
