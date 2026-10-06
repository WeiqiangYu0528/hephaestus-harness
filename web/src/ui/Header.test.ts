// `Header.tsx`'s status chip, statically rendered (`react-dom/server`, the pattern `ConnectionBanner
// .test.ts` and `ModeChip.test.ts` use: no DOM, Global Constraint 13). The strip's own layout and
// buttons are pinned in `App.test.ts`'s "Header -- the 44px strip" block; this file holds what
// review B2 (2026-10-01) changed about the chip, which used to be tested beside it:
//
//   1. the live region is ALWAYS in the page. A screen reader announces a change to a `role=status`
//      region that is already mounted, not one that arrives carrying its text, so the span renders
//      empty when there is nothing to say and only its content changes;
//   2. the ink on a tint is body ink and the role colour is a 6px dot (ui-mac-native-plan.md D11:
//      accent on `--tint-accent` and danger on `--tint-bad` are about 2.8:1 in the light theme,
//      and `tokens.test.ts` holds body ink on those tints to 4.5:1).
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { SessionStatus } from "../runtime/store";
import { Header } from "./Header";
import type { HeaderProps } from "./Header";
import { SESSION_STATUS_LABEL } from "./menuModel";

function renderHeader(overrides: Partial<HeaderProps> = {}): string {
  return renderToStaticMarkup(
    createElement(Header, {
      title: "Cloudflare in project",
      subtitle: "commander · Connected",
      status: null,
      sidebarIsColumn: true,
      onShowSidebar: () => {},
      benchOpen: false,
      onToggleBench: () => {},
      view: "transcript",
      onSelectView: () => {},
      onOpenPanel: () => {},
      ...overrides,
    }),
  );
}

/** The opening tag of the header's one live region. */
function liveRegionTag(markup: string): string {
  const tag = /<span role="status"[^>]*>/.exec(markup)?.[0];
  if (tag === undefined) {
    throw new Error(`no role="status" span in: ${markup}`);
  }
  return tag;
}

/** The class list of the live region's opening tag, as tokens. */
function chipClasses(markup: string): string[] {
  const classes = /class="([^"]*)"/.exec(liveRegionTag(markup))?.[1];
  return classes === undefined ? [] : classes.split(/\s+/);
}

/** Everything between the live region's opening tag and its closing `</span>` -- the dot is a
 * nested span, so the first `</span>` after the tag would cut it short: the markup runs to the
 * end of the title row's `</div>`, which closes right after the region. */
function chipInner(markup: string): string {
  const open = liveRegionTag(markup);
  const start = markup.indexOf(open) + open.length;
  const end = markup.indexOf("</span></div>", start);
  return markup.slice(start, end);
}

const ROLE_INK = /^text-(?:live|accent|danger|bad|good|link)$/;

describe("Header -- the status chip's live region is always mounted", () => {
  it("renders exactly one role=status element, whatever the status", () => {
    for (const status of [null, "ready", "working", "approval", "input", "failed", "monitoring"] satisfies (SessionStatus | null)[]) {
      expect(renderHeader({ status }).match(/role="status"/g)?.length, String(status)).toBe(1);
    }
  });

  it("with no session, or an idle one, it is an EMPTY, unstyled span: nothing to say, but already in the page", () => {
    for (const status of [null, "ready"] satisfies (SessionStatus | null)[]) {
      const markup = renderHeader({ status });
      expect(markup, String(status)).toContain('<span role="status"></span>');
      expect(markup, String(status)).not.toContain("data-session-status");
    }
  });

  it("an empty region costs the row nothing: no padding, no margin, no gap class on the row", () => {
    const markup = renderHeader({ status: "ready" });
    expect(liveRegionTag(markup)).toBe('<span role="status">');
    const row = markup.match(/<div class="flex min-w-0 flex-1 items-center[^"]*">/)?.[0] ?? "";
    expect(row).not.toMatch(/\bgap-/);
  });

  it("sits in the title row, after the title and subtitle", () => {
    const markup = renderHeader({ status: "working" });
    expect(markup.indexOf('role="status"')).toBeGreaterThan(markup.indexOf("</p>"));
    expect(markup.indexOf('role="status"')).toBeLessThan(markup.indexOf('aria-label="bench"'));
  });

  it("the chip's text goes INSIDE that same region -- a change of status is a change of its text, not a new element", () => {
    const working = renderHeader({ status: "working" });
    const approval = renderHeader({ status: "approval" });
    // both open the identical `<span role="status" ...` at the identical place in the strip
    expect(working.indexOf('<span role="status"')).toBe(approval.indexOf('<span role="status"'));
    expect(chipInner(working)).toContain("Working");
    expect(chipInner(approval)).toContain("Needs approval");
  });
});

describe("Header -- the status chip: body ink on the tint, the role colour in a dot", () => {
  // The `data-session-status` attribute is the raw state and stays lower-case: it is what the e2e
  // suite and Electron read, never the chip's text.
  it("working: `bg-tint-accent text-body`, a `bg-live` dot, labelled `Working`, mirroring data-session-status", () => {
    const markup = renderHeader({ status: "working" });
    expect(liveRegionTag(markup)).toContain('data-session-status="working"');
    expect(chipClasses(markup)).toEqual(expect.arrayContaining(["bg-tint-accent", "text-body"]));
    expect(chipInner(markup)).toMatch(/^<span aria-hidden="true" class="[^"]*\bbg-live\b[^"]*"><\/span>Working$/);
  });

  it("needs approval and needs input: `bg-tint-accent text-body`, a `bg-accent` dot", () => {
    for (const [status, label] of [
      ["approval", "Needs approval"],
      ["input", "Needs input"],
    ] as const) {
      const markup = renderHeader({ status });
      expect(liveRegionTag(markup)).toContain(`data-session-status="${status}"`);
      expect(chipClasses(markup), status).toEqual(expect.arrayContaining(["bg-tint-accent", "text-body"]));
      expect(chipInner(markup), status).toMatch(new RegExp(`^<span aria-hidden="true" class="[^"]*\\bbg-accent\\b[^"]*"></span>${label}$`));
    }
  });

  // The T2b brief's second leftover from the question card. `data-session-status` is the raw state
  // and the Mac app's badge and the e2e suite read it: it stays `approval` for a question, and only
  // the chip's words change.
  it("a pending question: the chip reads 'Needs your answer' in the same look, while data-session-status still reads approval", () => {
    const markup = renderHeader({ status: "approval", awaitingQuestion: true });
    expect(liveRegionTag(markup)).toContain('data-session-status="approval"');
    expect(chipClasses(markup)).toEqual(expect.arrayContaining(["bg-tint-accent", "text-body"]));
    expect(chipInner(markup)).toMatch(/^<span aria-hidden="true" class="[^"]*\bbg-accent\b[^"]*"><\/span>Needs your answer$/);
    expect(markup).not.toContain("Needs approval");
  });

  it("without the flag an approval still reads 'Needs approval', and the flag changes no other status", () => {
    expect(chipInner(renderHeader({ status: "approval" }))).toContain("Needs approval");
    expect(chipInner(renderHeader({ status: "approval", awaitingQuestion: false }))).toContain("Needs approval");
    for (const status of ["input", "working", "failed", "monitoring", "ready"] as const) {
      expect(renderHeader({ status, awaitingQuestion: true }), status).toBe(renderHeader({ status }));
    }
    expect(renderHeader({ status: null, awaitingQuestion: true })).toBe(renderHeader({ status: null }));
  });

  it("failed: `bg-tint-bad text-body`, a `bg-danger` dot", () => {
    const markup = renderHeader({ status: "failed" });
    expect(chipClasses(markup)).toEqual(expect.arrayContaining(["bg-tint-bad", "text-body"]));
    expect(chipInner(markup)).toMatch(/^<span aria-hidden="true" class="[^"]*\bbg-danger\b[^"]*"><\/span>Failed$/);
  });

  it("anything else (monitoring) is the quiet register: `bg-surface-field text-muted`, no dot, no role colour at all", () => {
    const markup = renderHeader({ status: "monitoring" });
    expect(chipClasses(markup)).toEqual(expect.arrayContaining(["bg-surface-field", "text-muted"]));
    expect(chipInner(markup)).toBe("Monitoring");
  });

  it("NO tone sets a role colour as TEXT: text on a tint is body ink (accent/danger on their tints are ~2.8:1)", () => {
    for (const status of ["working", "approval", "input", "failed", "monitoring"] satisfies SessionStatus[]) {
      const offending = chipClasses(renderHeader({ status })).filter((token) => ROLE_INK.test(token));
      expect(offending, status).toEqual([]);
    }
  });

  it("the role colour is a 6px round mark: aria-hidden (the label says the same), never part of the accessible name", () => {
    const dot = chipInner(renderHeader({ status: "approval" })).match(/<span[^>]*>/)?.[0] ?? "";
    for (const token of ["h-[6px]", "w-[6px]", "rounded-full", "shrink-0"]) {
      expect(dot, token).toContain(token);
    }
    expect(dot).toContain('aria-hidden="true"');
  });

  it("is a small pill with its own left margin: rounded-full, px-2 py-px, 11px medium, dot and label on one line", () => {
    const classes = chipClasses(renderHeader({ status: "working" }));
    for (const token of ["rounded-full", "px-2", "py-px", "text-[11px]", "font-medium", "ml-2", "inline-flex", "items-center", "gap-1.5", "shrink-0"]) {
      expect(classes, token).toContain(token);
    }
  });

  it("every label is the spec's own word for the status, reusing SESSION_STATUS_LABEL", () => {
    for (const status of ["working", "approval", "input", "failed", "monitoring"] satisfies SessionStatus[]) {
      expect(chipInner(renderHeader({ status })).endsWith(SESSION_STATUS_LABEL[status]), status).toBe(true);
    }
  });
});
