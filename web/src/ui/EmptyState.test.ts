// `EmptyState.tsx`'s markup (docs/plans/ui-mac-native-plan.md, T7): rendered with
// `react-dom/server`'s `renderToStaticMarkup`, a real renderer that needs no DOM (Global
// Constraint 13 bans jsdom; `ui/Composer.test.ts` and `ui/App.test.ts` use the same pattern),
// with `createElement` because this file is `.ts`. Which sentence a state shows is
// `runtime/entry.test.ts`'s business; this file pins the hooks and the look.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { EmptyState } from "./EmptyState";
import type { EmptyStateProps } from "./EmptyState";

const SENTENCE = "no provider is configured — start Ollama or set an API key";

function renderEmpty(over: Partial<EmptyStateProps> = {}): string {
  return renderToStaticMarkup(createElement(EmptyState, { notice: { sentence: SENTENCE }, ...over }));
}

describe("EmptyState", () => {
  it("keeps its hooks (data-testid=empty-state, the empty-state region name) and shows the notice verbatim", () => {
    const markup = renderEmpty();
    expect(markup).toContain('data-testid="empty-state"');
    expect(markup).toContain('aria-label="empty-state"');
    expect(markup).toContain(`>${SENTENCE}<`);
  });

  it("is centred 13px muted text -- a statement, not a card", () => {
    const markup = renderEmpty();
    expect(markup).toMatch(/<p class="[^"]*text-\[13px\][^"]*text-muted[^"]*">/);
    expect(markup).toContain("text-center");
    expect(markup).toContain("items-center");
    expect(markup).not.toContain("bg-surface-card");
    expect(markup).not.toContain("rounded-card");
    expect(markup).not.toContain("border-l-");
  });

  it("the default fills and centres the pane; `compact` is a banner above a live transcript", () => {
    const full = renderEmpty().match(/<section[^>]*>/)?.[0];
    expect(full).toContain("flex-1");
    expect(full).toContain("justify-center");
    const compact = renderEmpty({ compact: true }).match(/<section[^>]*>/)?.[0];
    expect(compact).toContain("shrink-0");
    expect(compact).not.toContain("flex-1");
  });

  it("renders no 'Check again' button unless a handler is passed", () => {
    expect(renderEmpty()).not.toContain("<button");
    expect(renderEmpty({ onCheckAgain: undefined })).not.toContain("Check again");
  });

  it("'Check again' is a secondary pill: round, a soft grey fill, no border, no uppercase", () => {
    const button = renderEmpty({ onCheckAgain: () => undefined }).match(/<button[^>]*>/)?.[0];
    expect(button).toBeDefined();
    for (const token of ["rounded-full", "bg-surface-field", "text-[12px]"]) {
      expect(button).toContain(token);
    }
    expect(button).not.toMatch(/\bborder\b/);
    expect(button).not.toMatch(/\buppercase\b/);
    expect(button).not.toContain("tracking-");
    expect(renderEmpty({ onCheckAgain: () => undefined })).toMatch(/<button[^>]*>Check again<\/button>/);
  });

  it("carries no retired class names (the old steel callout edge, the heat hover)", () => {
    const markup = renderEmpty({ onCheckAgain: () => undefined, compact: true });
    expect(markup).not.toMatch(/(?:text|bg|border|border-l|hover:border)-(?:heat|steel|bad)\b/);
    expect(markup).not.toContain("font-label");
  });
});
