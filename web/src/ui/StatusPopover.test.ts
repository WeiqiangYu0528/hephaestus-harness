// `statusFacts` is a pure passthrough, tested directly with no DOM at all (Global Constraint 13).
// The popover's markup -- the hooks the e2e suite reads and the macOS restyle's look (T7) -- is
// rendered with `react-dom/server`'s `renderToStaticMarkup`, a renderer that needs no DOM (the
// pattern `ui/Composer.test.ts` and `ui/App.test.ts` use); `createElement`, never JSX, because this
// file is `.ts`. The popover holds no hooks, so a static render is the whole component.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { StatusPopover, statusFacts } from "./StatusPopover";
import type { Connected } from "../runtime/store";

function connected(overrides: Partial<Connected> = {}): Connected {
  return {
    capabilities: { served: ["sessions", "event_stream", "turn_execution", "models"], not_yet_served: ["approvals", "steering", "compaction"] },
    protocolVersion: 9,
    schemaVersion: 3,
    serverVersion: "0.4.2",
    workspace: "/repo",
    buildId: "test-build-id",
    ...overrides,
  };
}

describe("statusFacts -- Task 15 test 4: set-equality against Connected, not spot-checks", () => {
  it("the served/not_yet_served sets are exactly Connected's own, nothing dropped or added", () => {
    const c = connected();
    const facts = statusFacts(c);
    expect(new Set(facts.served)).toEqual(new Set(c.capabilities.served));
    expect(new Set(facts.notYetServed)).toEqual(new Set(c.capabilities.not_yet_served));
    // Every served capability is DISJOINT from not_yet_served -- proving the passthrough
    // did not accidentally merge or duplicate the two lists.
    expect(facts.served.filter((s) => facts.notYetServed.includes(s))).toEqual([]);
  });

  it("all three version facts, and the workspace, pass through unchanged (not spot-checked, ALL of them)", () => {
    const c = connected({ protocolVersion: 42, schemaVersion: 7, serverVersion: "9.9.9-test", workspace: "/a/b" });
    const facts = statusFacts(c);
    expect(facts.protocolVersion).toBe(c.protocolVersion);
    expect(facts.schemaVersion).toBe(c.schemaVersion);
    expect(facts.serverVersion).toBe(c.serverVersion);
    expect(facts.workspace).toBe(c.workspace);
  });

  it("a null workspace passes through as null, never fabricated", () => {
    expect(statusFacts(connected({ workspace: null })).workspace).toBeNull();
  });

  it("an empty served/not_yet_served roster is rendered honestly as empty, not omitted", () => {
    const facts = statusFacts(connected({ capabilities: { served: [], not_yet_served: [] } }));
    expect(facts.served).toEqual([]);
    expect(facts.notYetServed).toEqual([]);
  });

  // skills.md §10.2 (skills-plan.md Task 16): "`Capability::Skills` gates the composer's skill
  // menu... greyed out with a reason when not served, per gui.md's capability-gating-both-
  // directions behaviour." No code in `StatusPopover.tsx` names "skills" at all -- the
  // set-equality test above already proves this passthrough carries ANY served capability
  // verbatim, including this one; this case just makes that concrete rather than leaving a
  // reader to infer it.
  it("carries the skills capability through, served or not, the same passthrough as every other", () => {
    const served = statusFacts(connected({ capabilities: { served: ["skills"], not_yet_served: [] } }));
    expect(served.served).toContain("skills");
    expect(served.notYetServed).not.toContain("skills");

    const notYetServed = statusFacts(connected({ capabilities: { served: [], not_yet_served: ["skills"] } }));
    expect(notYetServed.notYetServed).toContain("skills");
    expect(notYetServed.served).not.toContain("skills");
  });
});

function renderPopover(c: Connected | null = connected()): string {
  return renderToStaticMarkup(createElement(StatusPopover, { connected: c, onClose: () => undefined }));
}

describe("StatusPopover markup -- the hooks `tests/e2e/sessions.spec.ts` reads survive the restyle", () => {
  it("renders nothing before any handshake (Constraint 10: no placeholder numbers)", () => {
    expect(renderPopover(null)).toBe("");
  });

  it("keeps the status-popover test id, the dialog name, and the close button's accessible name", () => {
    const markup = renderPopover();
    expect(markup).toContain('data-testid="status-popover"');
    expect(markup).toContain('role="dialog"');
    expect(markup).toContain('aria-label="status"');
    expect(markup).toMatch(/<button[^>]*aria-label="close status"/);
  });

  it("keeps data-capability / data-capability-served on every chip, served and not", () => {
    const markup = renderPopover();
    for (const name of ["sessions", "event_stream", "turn_execution", "models"]) {
      expect(markup).toMatch(new RegExp(`<li[^>]*data-capability="${name}"[^>]*data-capability-served="true"`));
    }
    for (const name of ["approvals", "steering", "compaction"]) {
      expect(markup).toMatch(new RegExp(`<li[^>]*data-capability="${name}"[^>]*data-capability-served="false"`));
    }
  });

  it("keeps the two capability lists' accessible names", () => {
    const markup = renderPopover();
    expect(markup).toContain('aria-label="capabilities served"');
    expect(markup).toContain('aria-label="capabilities not yet served"');
  });
});

describe("StatusPopover markup -- the popover shell and the sentence-case body (ui-mac-native-plan.md T7)", () => {
  it("wears the popover shell: page surface, hairline border, 12px radius, the soft popover shadow", () => {
    const markup = renderPopover();
    for (const token of ["bg-surface-page", "border-rule", "rounded-[12px]", "shadow-popover"]) {
      expect(markup).toContain(token);
    }
  });

  it("titles itself in 13px semibold and closes with a 24px round button", () => {
    const markup = renderPopover();
    expect(markup).toMatch(/<h2 class="[^"]*text-\[13px\][^"]*font-semibold[^"]*">Status<\/h2>/);
    const close = markup.match(/<button[^>]*aria-label="close status"[^>]*>/)?.[0];
    expect(close).toBeDefined();
    expect(close).toContain("h-6");
    expect(close).toContain("w-6");
    expect(close).toContain("rounded-full");
  });

  it("key/value rows use muted keys in sentence case -- not uppercase mono", () => {
    const markup = renderPopover();
    for (const key of ["Protocol", "Schema", "Server", "Workspace"]) {
      expect(markup).toMatch(new RegExp(`<dt class="text-muted">${key}</dt>`));
    }
    expect(markup).not.toMatch(/\buppercase\b/);
    expect(markup).not.toContain("tracking-");
  });

  it("renders every fact: all three versions and the workspace, verbatim", () => {
    const markup = renderPopover(connected({ protocolVersion: 42, schemaVersion: 7, serverVersion: "9.9.9-test", workspace: "/a/b" }));
    expect(markup).toContain(">42<");
    expect(markup).toContain(">7<");
    expect(markup).toContain(">9.9.9-test<");
    expect(markup).toContain(">/a/b<");
  });

  it("a null workspace reads '(none)', never a fabricated path", () => {
    expect(renderPopover(connected({ workspace: null }))).toContain(">(none)<");
  });

  it("capability chips are `rounded-chip bg-surface-field px-1.5 py-0.5 text-[11px] text-muted`", () => {
    const chips = renderPopover().match(/<li[^>]*data-capability=[^>]*>/g) ?? [];
    expect(chips).toHaveLength(7);
    for (const chip of chips) {
      for (const token of ["rounded-chip", "bg-surface-field", "px-1.5", "py-0.5", "text-[11px]", "text-muted"]) {
        expect(chip).toContain(token);
      }
    }
  });

  it("has no retired class names, and the path is the only mono face", () => {
    const markup = renderPopover();
    expect(markup).not.toMatch(/(?:text|bg|border)-(?:heat|steel|bad)\b/);
    expect(markup).not.toContain("font-label");
    expect(markup).not.toContain("font-display");
    expect(markup.match(/font-mono/g)).toHaveLength(1);
  });
});
