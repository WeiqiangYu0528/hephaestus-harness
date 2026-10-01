// The persistent, non-fatal "a newer version of this app is available" notice (spec §4.2,
// maintainer ruling 2026-08-30): `runtime/supervisor.ts`'s `checkBuildId` compares this tab's own
// compiled `VITE_BUILD_ID` against the daemon's reported `Connected.buildId` and, on a mismatch,
// dispatches `build_stamp_mismatch` -- `runtime/reducer.ts` latches `AppState.buildStampStale`
// sticky-true from that point on. Unlike `ui/ConnectionBanner.tsx`, this banner is entirely
// independent of `ConnectionStatus`: the socket stays live (this is explicitly non-fatal), so
// both banners can render at once, or neither, or just this one while the connection itself is
// fine.
//
// Look (docs/plans/ui-mac-native-plan.md, T7): the same slim 28px bar of 12px text as
// `ui/ConnectionBanner.tsx`, in `bg-tint-accent text-body` -- an informational tint, not a
// failure: nothing here is actually broken, so it is quieter than the connection banner's
// failure register on purpose.
//
// Tests: the actual decision -- differ vs. equal vs. null, and that it never tears anything down
// -- is pinned with no DOM at all, in `runtime/supervisor.test.ts`; the markup this component
// draws (its hook and its slim-bar look) is pinned in `BuildStampBanner.test.ts` with
// `react-dom/server`, a renderer that needs no DOM (Global Constraint 13 bans jsdom).
import type { ReactElement } from "react";

export interface BuildStampBannerProps {
  readonly stale: boolean;
}

export function BuildStampBanner({ stale }: BuildStampBannerProps): ReactElement | null {
  if (!stale) {
    return null;
  }
  return (
    // Non-fatal by construction (this file's own header doc). `px-[26px]` lines the sentence up
    // with the header's title and the transcript column, as the connection banner's does.
    <div
      role="status"
      aria-live="polite"
      data-testid="build-stamp-banner"
      className="flex h-7 shrink-0 items-center gap-3 bg-tint-accent px-[26px] text-[12px] text-body"
    >
      <span className="min-w-0 truncate">a newer version of this app is available — reload to update</span>
    </div>
  );
}
