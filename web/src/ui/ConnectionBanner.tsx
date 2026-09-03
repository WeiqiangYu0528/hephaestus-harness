// Renders `runtime/reducer.ts`'s `bannerFor` selector -- the three disconnect sentences (spec
// §8.4) and nothing else. All the exhaustiveness logic (and the `wire/assertNever` VALUE import
// it needs) lives on the `runtime/` side of the boundary; Constraint 14's table restricts `ui/`
// to importing `wire/` for TYPES only, so this component only ever calls the pure function
// through `runtime/store`'s re-export (`bannerFor`/`BannerContent`) rather than duplicating the
// switch here.
//
// No dedicated render-level test for this component (the coordinator's Batch W3 addendum #7):
// a DOM assertion needs jsdom, which this project bans (Global Constraint 13). `bannerFor`
// itself -- the actual decision logic -- is tested directly, with no DOM, in
// `runtime/reducer.test.ts`; pixel truth is Task 8's Playwright suite.
import type { ReactElement } from "react";

import type { ConnectionStatus } from "../runtime/store";
import { bannerFor } from "../runtime/store";

export interface ConnectionBannerProps {
  readonly status: ConnectionStatus;
  readonly onRetry: () => void;
}

export function ConnectionBanner({ status, onRetry }: ConnectionBannerProps): ReactElement | null {
  const content = bannerFor(status);
  if (content.sentence === null) {
    return null;
  }
  // `cannot_connect` is terminal (no retry loop left to wait out, spec §4.4 R4) -- it takes the
  // failure register (`--bad` edge + ink); `reconnecting`/`offline` are still-working states in
  // the accent register ("something needs attention but nothing is broken yet").
  // `status.type` is an existing prop field, not a new one.
  const severe = status.type === "cannot_connect";
  return (
    // `data-testid` (Task 16's own small necessary addition): `role="status"` alone is no
    // longer unique on the page once `ui/ToolCard.tsx`'s cards and `ui/StatusBar.tsx` both also
    // render `role="status"` for their own, unrelated reasons -- `reconnect.spec.ts` needs a
    // selector that names THIS banner specifically, without depending on its rendered sentence
    // text (Constraint 23 mechanism 3: target roles/data attributes, never scrape copy).
    // The callout grammar: a 3px left edge on `bg-surface-card`, the register reserved for
    // notices. A reconnect is something HAPPENING, which is exactly what the plan's heat rule
    // spends `--heat` on -- named directly here rather than through the `--accent` alias
    // (ui-product-pass.md U2). The terminal state swaps the whole register to `--bad` (edge +
    // ink, never a solid fill).
    <div
      role="status"
      aria-live="polite"
      data-testid="connection-banner"
      className={
        "flex items-center gap-3 border-b border-l-[3px] border-rule bg-surface-card px-4 py-2 text-sm " +
        (severe ? "border-l-bad text-bad" : "border-l-heat text-body")
      }
    >
      <span className="flex-1">{content.sentence}</span>
      {content.showRetry ? (
        <button
          type="button"
          onClick={onRetry}
          className="shrink-0 rounded-control border border-rule-strong px-2 py-1 font-label text-xs tracking-[0.05em] uppercase transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-well"
        >
          Retry now
        </button>
      ) : null}
    </div>
  );
}
