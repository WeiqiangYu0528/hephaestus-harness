// The persistent, non-fatal "a newer version of this app is available" notice (spec §4.2,
// maintainer ruling 2026-08-30): `runtime/supervisor.ts`'s `checkBuildId` compares this tab's own
// compiled `VITE_BUILD_ID` against the daemon's reported `Connected.buildId` and, on a mismatch,
// dispatches `build_stamp_mismatch` -- `runtime/reducer.ts` latches `AppState.buildStampStale`
// sticky-true from that point on. Unlike `ui/ConnectionBanner.tsx`, this banner is entirely
// independent of `ConnectionStatus`: the socket stays live (this is explicitly non-fatal), so
// both banners can render at once, or neither, or just this one while the connection itself is
// fine.
//
// No dedicated render-level test for this component, the same reasoning `ConnectionBanner.tsx`'s
// own doc gives (Global Constraint 13 bans jsdom): the actual decision -- differ vs. equal vs.
// null, and that it never tears anything down -- is pinned with no DOM at all, in
// `runtime/supervisor.test.ts`.
import type { ReactElement } from "react";

export interface BuildStampBannerProps {
  readonly stale: boolean;
}

export function BuildStampBanner({ stale }: BuildStampBannerProps): ReactElement | null {
  if (!stale) {
    return null;
  }
  return (
    // Non-fatal by construction (this file's own header doc) -- the callout grammar (a 3px left
    // edge on the card surface, the register reserved for notices), in muted ink at 14px, quieter
    // than `ConnectionBanner` on purpose: nothing here is actually broken. ui-product-pass.md U2
    // moves that edge from heat to `--steel`: a build being stale is a fact about WHERE this tab
    // stands, not something happening, and the plan's rule reserves heat for the latter.
    <div
      role="status"
      aria-live="polite"
      data-testid="build-stamp-banner"
      className="flex items-center gap-3 border-b border-l-[3px] border-rule border-l-steel bg-surface-card px-4 py-2 text-sm text-muted"
    >
      <span>a newer version of this app is available — reload to update</span>
    </div>
  );
}
