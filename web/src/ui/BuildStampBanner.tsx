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
    // Non-fatal by construction (this file's own header doc) -- styled quieter than
    // `ConnectionBanner`'s amber/red registers on purpose, a cool "quench" tone rather than an
    // urgency colour, since nothing here is actually broken.
    <div
      role="status"
      aria-live="polite"
      data-testid="build-stamp-banner"
      className="flex items-center gap-3 border-b border-quench/30 bg-quench/10 px-4 py-2 text-sm text-quench"
    >
      <span aria-hidden="true" className="h-1.5 w-1.5 shrink-0 rounded-full bg-quench" />
      <span>a newer version of this app is available — reload to update</span>
    </div>
  );
}
