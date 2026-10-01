// Renders `runtime/reducer.ts`'s `bannerFor` selector -- the three disconnect sentences (spec
// §8.4) and nothing else. All the exhaustiveness logic (and the `wire/assertNever` VALUE import
// it needs) lives on the `runtime/` side of the boundary; Constraint 14's table restricts `ui/`
// to importing `wire/` for TYPES only, so this component only ever calls the pure function
// through `runtime/store`'s re-export (`bannerFor`/`BannerContent`) rather than duplicating the
// switch here.
//
// Look (docs/plans/ui-mac-native-plan.md, T7): a slim 28px bar of 12px text under the header, in
// one of two tones -- `bg-tint-bad text-danger` when nothing is connected (`offline`,
// `cannot_connect`) and `bg-surface-field text-muted` while the client is still working at it
// (`reconnecting`; `connecting` never shows a bar). "Retry now" is a text button, not a boxed one.
//
// Tests: the decision logic -- `bannerFor` -- is tested directly, with no DOM, in
// `runtime/reducer.test.ts`; the tone choice below is a pure function tested in
// `ConnectionBanner.test.ts`, which also renders the bar with `react-dom/server` (a renderer that
// needs no DOM, Global Constraint 13) to pin the hooks the e2e suite reads. Pixel truth is Task
// 8's Playwright suite.
import type { ReactElement } from "react";

import type { ConnectionStatus } from "../runtime/store";
import { bannerFor } from "../runtime/store";

export interface ConnectionBannerProps {
  readonly status: ConnectionStatus;
  readonly onRetry: () => void;
}

/** The bar's two registers. `bad` is the failure register: no connection and nothing in flight
 * to fix it. `quiet` is a fact about a connection the client is already working on. */
export type BannerTone = "bad" | "quiet";

/** Which register a connection status takes. `offline` ("waiting for the network") and
 * `cannot_connect` (terminal: no retry loop left to wait out, spec §4.4 R4) are failures;
 * `reconnecting` is the client retrying, so it stays quiet. `connecting` and `connected` never
 * reach a bar at all (`bannerFor` has no sentence for them) -- they are listed so the switch is
 * exhaustive, and a sixth status becomes a compile error here rather than an unstyled bar. */
export function bannerToneFor(status: ConnectionStatus): BannerTone {
  switch (status.type) {
    case "offline":
    case "cannot_connect":
      return "bad";
    case "reconnecting":
    case "connecting":
    case "connected":
      return "quiet";
  }
}

/** The tone's colours, semantic tokens only (no raw hex): the same pair `ui/Header.tsx`'s status
 * chip uses for its `bad` and `neutral` tones. */
const BANNER_TONE_CLASS: { readonly [K in BannerTone]: string } = {
  bad: "bg-tint-bad text-danger",
  quiet: "bg-surface-field text-muted",
};

export function ConnectionBanner({ status, onRetry }: ConnectionBannerProps): ReactElement | null {
  const content = bannerFor(status);
  if (content.sentence === null) {
    return null;
  }
  return (
    // `data-testid` (Task 16's own small necessary addition): `role="status"` alone is no
    // longer unique on the page once `ui/ToolCard.tsx`'s cards and `ui/Header.tsx`'s status chip
    // both also render `role="status"` for their own, unrelated reasons -- `reconnect.spec.ts`
    // needs a selector that names THIS banner specifically, without depending on its rendered
    // sentence text (Constraint 23 mechanism 3: target roles/data attributes, never scrape copy).
    // `px-[26px]` lines the sentence up with the header's title and the transcript column.
    <div
      role="status"
      aria-live="polite"
      data-testid="connection-banner"
      className={`flex h-7 shrink-0 items-center gap-3 px-[26px] text-[12px] ${BANNER_TONE_CLASS[bannerToneFor(status)]}`}
    >
      {/* One line, truncated: a 28px bar has no room for a second. `title` carries the whole
          sentence for the long `cannot connect: <reason>` case. */}
      <span className="min-w-0 flex-1 truncate" title={content.sentence}>
        {content.sentence}
      </span>
      {content.showRetry ? (
        <button type="button" onClick={onRetry} className="shrink-0 font-semibold underline-offset-2 hover:underline">
          Retry now
        </button>
      ) : null}
    </div>
  );
}
