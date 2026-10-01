// `ConnectionBanner.tsx` is a thin render of `runtime/store`'s `bannerFor` selector, whose own
// decision logic -- and its tests -- live in `runtime/reducer.test.ts`, right next to `bannerFor`.
// What THIS file pins is the part that is the component's own:
//   - the module exports the component this task's file list promises, so a rename or a dropped
//     export is caught here rather than only at Playwright time;
//   - `bannerToneFor`, the one decision the component makes beyond `bannerFor` (which register the
//     bar takes), as a pure function over every `ConnectionStatus`;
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

describe("ConnectionBanner markup -- the hooks the e2e suite reads survive the restyle", () => {
  it("renders nothing while connecting or connected (`bannerFor` has no sentence for either)", () => {
    expect(renderBanner(CONNECTING)).toBe("");
    expect(renderBanner(CONNECTED)).toBe("");
  });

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

  it("offline and cannot_connect: bg-tint-bad text-danger", () => {
    for (const status of [OFFLINE, CANNOT_CONNECT]) {
      const bar = renderBanner(status).match(/<div[^>]*data-testid="connection-banner"[^>]*>/)?.[0];
      expect(bar).toContain("bg-tint-bad");
      expect(bar).toContain("text-danger");
      expect(bar).not.toContain("bg-surface-field");
    }
  });

  it("reconnecting: bg-surface-field text-muted", () => {
    const bar = renderBanner(RECONNECTING).match(/<div[^>]*data-testid="connection-banner"[^>]*>/)?.[0];
    expect(bar).toContain("bg-surface-field");
    expect(bar).toContain("text-muted");
    expect(bar).not.toContain("bg-tint-bad");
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
