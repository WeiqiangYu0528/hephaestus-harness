// `ConnectionBanner.tsx` is a thin render of `runtime/store`'s `bannerFor` selector, whose own
// decision logic -- and its tests -- live in `runtime/reducer.test.ts`, right next to `bannerFor`.
// What THIS file pins is the part that is the component's own:
//   - the module exports the component this task's file list promises, so a rename or a dropped
//     export is caught here rather than only at Playwright time;
//   - `bannerToneFor`, the one decision the component makes beyond `bannerFor` (which register the
//     bar takes), as a pure function over every `ConnectionStatus`;
//   - the live region is ALWAYS in the page (review B2, 2026-10-01): empty and unstyled while
//     connected, with only its contents changing when a status needs saying -- a screen reader
//     announces a change to a region that is already mounted, not one that arrives with its text;
//   - the bar's markup -- the hooks the e2e suite reads (`data-testid`, `role="status"`, "Retry now")
//     and the macOS restyle's look (T7) -- rendered with `react-dom/server`'s `renderToStaticMarkup`,
//     a real renderer that needs no DOM (Global Constraint 13 bans jsdom; `ui/Composer.test.ts` and
//     `ui/App.test.ts` use the same pattern). `createElement`, never JSX, because this file is `.ts`.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { ConnectionBanner, bannerToneFor } from "./ConnectionBanner";
import type { ConnectionStatus } from "../runtime/store";

const RECONNECTING: ConnectionStatus = { type: "reconnecting", attempt: 2, retryInSeconds: 4 };
const OFFLINE: ConnectionStatus = { type: "offline" };
const CANNOT_CONNECT: ConnectionStatus = { type: "cannot_connect", reason: "connection refused" };
const CONNECTING: ConnectionStatus = { type: "connecting" };
const CONNECTED: ConnectionStatus = { type: "connected" };

function renderBanner(status: ConnectionStatus): string {
  return renderToStaticMarkup(createElement(ConnectionBanner, { status, onRetry: () => undefined }));
}

describe("ConnectionBanner", () => {
  it("is exported as a function component", () => {
    expect(typeof ConnectionBanner).toBe("function");
  });
});

describe("bannerToneFor -- which register the bar takes", () => {
  it("offline and cannot_connect are failures: nothing is connected and nothing is in flight to fix it", () => {
    expect(bannerToneFor(OFFLINE)).toBe("bad");
    expect(bannerToneFor(CANNOT_CONNECT)).toBe("bad");
  });

  it("reconnecting is quiet: the client is already working at it", () => {
    expect(bannerToneFor(RECONNECTING)).toBe("quiet");
  });

  it("connecting and connected are quiet too (they never reach a bar, but the switch is total)", () => {
    expect(bannerToneFor(CONNECTING)).toBe("quiet");
    expect(bannerToneFor(CONNECTED)).toBe("quiet");
  });
});

// Review B2 (2026-10-01): a screen reader announces a CHANGE to a `role=status` region that is already
// in the page, not one that arrives carrying its text -- the bar used to mount WITH its sentence, so
// going offline was a silent insertion. The region now renders in every state, empty and unstyled
// while connected, and a status change changes only its contents (`ui/Header.test.ts` pins the same
// rule for the status chip). A static render cannot watch React reuse a DOM node, so this pins what
// makes it reuse it: the same element, with the same attributes in the same order, in every state.
describe("ConnectionBanner -- the live region is always mounted, only its contents change", () => {
  const ALL: readonly ConnectionStatus[] = [CONNECTING, CONNECTED, RECONNECTING, OFFLINE, CANNOT_CONNECT];
  const REGION_OPENING = '<div role="status" aria-live="polite" data-testid="connection-banner"';

  it("with nothing to say (connecting, connected: `bannerFor` has no sentence for either) the region is STILL in the page -- empty, with no class at all", () => {
    for (const status of [CONNECTING, CONNECTED]) {
      expect(renderBanner(status), status.type).toBe(`${REGION_OPENING}></div>`);
    }
  });

  it("an empty region costs the column nothing: no height, fill, padding or text class, no child element", () => {
    for (const status of [CONNECTING, CONNECTED]) {
      const markup = renderBanner(status);
      expect(markup, status.type).toContain('role="status"');
      expect(markup, status.type).not.toContain("class=");
      expect(markup, status.type).not.toContain("<span");
      expect(markup, status.type).not.toContain("<svg");
      expect(markup, status.type).not.toContain("<button");
    }
  });

  it("every status renders exactly ONE role=status element, opening with the same attributes in the same order", () => {
    for (const status of ALL) {
      const markup = renderBanner(status);
      expect(markup.match(/role="status"/g)?.length, status.type).toBe(1);
      expect(markup.startsWith(REGION_OPENING), status.type).toBe(true);
      expect(markup.endsWith("</div>"), status.type).toBe(true);
    }
  });

  it("a status with a sentence puts the sentence, its icon and its button INSIDE that region, and the bar's look on the region itself", () => {
    for (const [status, sentence, hasIcon, hasRetry] of [
      [RECONNECTING, "reconnecting in 4s (attempt 2)", false, true],
      [OFFLINE, "offline — waiting for the network", true, false],
      [CANNOT_CONNECT, "cannot connect: connection refused", true, true],
    ] as const) {
      const markup = renderBanner(status);
      expect(markup, status.type).toMatch(/^<div role="status" aria-live="polite" data-testid="connection-banner" class="[^"]*\bh-7\b[^"]*">/);
      // everything between the region's opening tag and its closing `</div>` -- the region has no
      // nested `<div>`, so the last `</div>` is its own
      const inner = markup.slice(markup.indexOf(">") + 1, markup.lastIndexOf("</div>"));
      expect(inner, status.type).toContain(`>${sentence}</span>`);
      expect(inner.includes("<svg"), `${status.type}: icon`).toBe(hasIcon);
      expect(inner.includes("<button"), `${status.type}: retry`).toBe(hasRetry);
    }
  });
});

describe("ConnectionBanner markup -- the hooks the e2e suite reads survive the restyle", () => {
  it("keeps data-testid=connection-banner and role=status, and the sentence `tests/e2e/reconnect.spec.ts` matches on ('offline')", () => {
    const markup = renderBanner(OFFLINE);
    expect(markup).toContain('data-testid="connection-banner"');
    expect(markup).toContain('role="status"');
    expect(markup).toContain('aria-live="polite"');
    expect(markup).toContain("offline — waiting for the network");
  });

  it("keeps the 'Retry now' button for reconnecting and cannot_connect, and not for offline (`bannerFor`'s showRetry)", () => {
    expect(renderBanner(RECONNECTING)).toMatch(/<button[^>]*>Retry now<\/button>/);
    expect(renderBanner(CANNOT_CONNECT)).toMatch(/<button[^>]*>Retry now<\/button>/);
    expect(renderBanner(OFFLINE)).not.toContain("<button");
  });

  it("the sentences are `bannerFor`'s own, verbatim", () => {
    expect(renderBanner(RECONNECTING)).toContain("reconnecting in 4s (attempt 2)");
    expect(renderBanner(CANNOT_CONNECT)).toContain("cannot connect: connection refused");
  });
});

describe("ConnectionBanner markup -- a slim 28px bar of 12px text (ui-mac-native-plan.md T7)", () => {
  it("every shown bar is 28px (h-7) tall with 12px text", () => {
    for (const status of [RECONNECTING, OFFLINE, CANNOT_CONNECT]) {
      const bar = renderBanner(status).match(/<div[^>]*data-testid="connection-banner"[^>]*>/)?.[0];
      expect(bar).toBeDefined();
      expect(bar).toContain("h-7");
      expect(bar).toContain("text-[12px]");
    }
  });

  it("offline and cannot_connect: bg-tint-bad with BODY ink -- danger text on that tint is ~2.8:1 (review B2, D11)", () => {
    for (const status of [OFFLINE, CANNOT_CONNECT]) {
      const bar = renderBanner(status).match(/<div[^>]*data-testid="connection-banner"[^>]*>/)?.[0];
      expect(bar).toContain("bg-tint-bad");
      expect(bar).toContain("text-body");
      expect(bar).not.toContain("text-danger");
      expect(bar).not.toContain("bg-surface-field");
    }
  });

  it("the failure tone carries its role colour as a decorative warning icon in front of the sentence, not as ink", () => {
    for (const status of [OFFLINE, CANNOT_CONNECT]) {
      const markup = renderBanner(status);
      const icon = markup.match(/<svg[^>]*>/)?.[0] ?? "";
      expect(icon, "an icon renders").not.toBe("");
      expect(icon).toContain('aria-hidden="true"');
      expect(icon).toContain("text-danger");
      expect(icon).toContain('width="14"');
      expect(icon).toContain("lucide-triangle-alert");
      // in front of the sentence, which stays the one truncating span with the full `title`
      expect(markup.indexOf("<svg")).toBeLessThan(markup.indexOf('<span class="min-w-0 truncate"'));
      expect(markup).toMatch(/<span class="min-w-0 truncate" title="[^"]+">/);
    }
  });

  it("reconnecting: bg-surface-field text-muted, and no icon -- a quiet bar carries no role", () => {
    const markup = renderBanner(RECONNECTING);
    const bar = markup.match(/<div[^>]*data-testid="connection-banner"[^>]*>/)?.[0];
    expect(bar).toContain("bg-surface-field");
    expect(bar).toContain("text-muted");
    expect(bar).not.toContain("bg-tint-bad");
    expect(markup).not.toContain("<svg");
  });

  it("'Retry now' is a text button: no border, no fill, no uppercase", () => {
    const button = renderBanner(RECONNECTING).match(/<button[^>]*>/)?.[0];
    expect(button).toBeDefined();
    expect(button).not.toMatch(/\bborder\b/);
    expect(button).not.toMatch(/\bbg-/);
    expect(button).not.toMatch(/\buppercase\b/);
    expect(button).not.toContain("tracking-");
  });

  it("carries no retired class names (the old left-edge heat/steel callout)", () => {
    for (const status of [RECONNECTING, OFFLINE, CANNOT_CONNECT]) {
      const markup = renderBanner(status);
      expect(markup).not.toMatch(/(?:text|bg|border|border-l)-(?:heat|steel|bad)\b/);
      expect(markup).not.toContain("border-l-");
      expect(markup).not.toContain("font-label");
    }
  });
});
