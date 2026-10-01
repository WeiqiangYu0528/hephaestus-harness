// `BuildStampBanner.tsx`'s markup (docs/plans/ui-mac-native-plan.md, T7): rendered with
// `react-dom/server`'s `renderToStaticMarkup`, a real renderer that needs no DOM (Global
// Constraint 13 bans jsdom; `ui/Composer.test.ts` and `ui/App.test.ts` use the same pattern),
// with `createElement` because this file is `.ts`. The banner's DECISION -- differ vs. equal vs.
// null, and that it never tears anything down -- is pinned in `runtime/supervisor.test.ts`.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { BuildStampBanner } from "./BuildStampBanner";

function renderBanner(stale: boolean): string {
  return renderToStaticMarkup(createElement(BuildStampBanner, { stale }));
}

describe("BuildStampBanner", () => {
  it("renders nothing while the build is current", () => {
    expect(renderBanner(false)).toBe("");
  });

  it("keeps its hook (data-testid=build-stamp-banner), role=status and the reload sentence", () => {
    const markup = renderBanner(true);
    expect(markup).toContain('data-testid="build-stamp-banner"');
    expect(markup).toContain('role="status"');
    expect(markup).toContain('aria-live="polite"');
    expect(markup).toContain("a newer version of this app is available — reload to update");
  });

  it("is the same slim bar as the connection banner -- 28px, 12px text -- in `bg-tint-accent text-body`", () => {
    const bar = renderBanner(true).match(/<div[^>]*data-testid="build-stamp-banner"[^>]*>/)?.[0];
    expect(bar).toBeDefined();
    for (const token of ["h-7", "text-[12px]", "bg-tint-accent", "text-body"]) {
      expect(bar).toContain(token);
    }
  });

  it("carries no retired class names (the old left-edge steel callout)", () => {
    const markup = renderBanner(true);
    expect(markup).not.toMatch(/(?:text|bg|border|border-l)-(?:heat|steel|bad)\b/);
    expect(markup).not.toContain("border-l-");
    expect(markup).not.toContain("bg-surface-card");
  });
});
