// Renders `runtime/reducer.ts`'s `bannerFor` selector -- the three disconnect sentences (spec
// §8.4) and nothing else. All the exhaustiveness logic (and the `wire/assertNever` VALUE import
// it needs) lives on the `runtime/` side of the boundary; Constraint 14's table restricts `ui/`
// to importing `wire/` for TYPES only, so this component only ever calls the pure function
// through `runtime/store`'s re-export (`bannerFor`/`BannerContent`) rather than duplicating the
// switch here.
//
// Look (docs/plans/ui-mac-native-plan.md, T7): a slim 28px bar of 12px text under the header, in
// one of two tones -- `bg-tint-bad text-body` with a danger-coloured warning icon when nothing is
// connected (`offline`, `cannot_connect`) and `bg-surface-field text-muted` while the client is
// still working at it (`reconnecting`; `connecting` never shows a bar). "Retry now" is a text
// button, not a boxed one. The failure tone's TEXT is body ink and its role colour is the icon:
// danger on `--tint-bad` is only about 2.8:1 in the light theme (review B2, D11), which is no
// colour to set a sentence in. The retired left-edge callout stays retired -- an icon, not a border.
//
// THE LIVE REGION IS ALWAYS MOUNTED (review B2, 2026-10-01; `ui/Header.tsx`'s status chip follows the
// same rule). A screen reader announces a CHANGE to a `role="status"` region that is already in the
// page, not one that arrives carrying its text -- that is just new content, and goes unread. So the
// region renders while connected too, as an empty element with no class at all (no height, no fill,
// no padding: it costs the column nothing), and going offline changes only what is inside it.
//
// Tests: the decision logic -- `bannerFor` -- is tested directly, with no DOM, in
// `runtime/reducer.test.ts`; the tone choice below is a pure function tested in
// `ConnectionBanner.test.ts`, which also renders the bar with `react-dom/server` (a renderer that
// needs no DOM, Global Constraint 13) to pin the hooks the e2e suite reads. Pixel truth is Task
// 8's Playwright suite.
import type { ReactElement } from "react";

import type { ConnectionStatus } from "../runtime/store";
import { bannerFor } from "../runtime/store";
import { ICON_STROKE, IconWarning } from "./icons";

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

/** The tone's fill and ink, semantic tokens only (no raw hex): the same pair `ui/Header.tsx`'s
 * status chip uses for its `bad` and `neutral` tones -- body ink on the failure tint, the role
 * colour carried by the warning icon below rather than by the text. */
const BANNER_TONE_CLASS: { readonly [K in BannerTone]: string } = {
  bad: "bg-tint-bad text-body",
  quiet: "bg-surface-field text-muted",
};

export function ConnectionBanner({ status, onRetry }: ConnectionBannerProps): ReactElement {
  const content = bannerFor(status);
  const sentence = content.sentence;
  const tone = bannerToneFor(status);
  return (
    // `data-testid` (Task 16's own small necessary addition): `role="status"` alone is no
    // longer unique on the page once `ui/ToolCard.tsx`'s cards and `ui/Header.tsx`'s status chip
    // both also render `role="status"` for their own, unrelated reasons -- `reconnect.spec.ts`
    // needs a selector that names THIS banner specifically, without depending on its rendered
    // sentence text (Constraint 23 mechanism 3: target roles/data attributes, never scrape copy).
    // It sits on the always-mounted region itself, so it names the empty region too; the e2e
    // suite only asserts on it while a sentence shows.
    //
    // ONE element in every state, and `sentence === null` (connecting, connected) switches off its
    // look and its content, never the element: see this file's header. `px-[26px]` lines the
    // sentence up with the header's title and the transcript column.
    <div
      role="status"
      aria-live="polite"
      data-testid="connection-banner"
      className={sentence === null ? undefined : `flex h-7 shrink-0 items-center gap-3 px-[26px] text-[12px] ${BANNER_TONE_CLASS[tone]}`}
    >
      {sentence === null ? null : (
        <>
          {/* One line, truncated: a 28px bar has no room for a second. `title` carries the whole
              sentence for the long `cannot connect: <reason>` case. The icon belongs to the failure
              tone alone (a quiet bar carries no role) and is decorative -- the sentence says it. */}
          <span className="flex min-w-0 flex-1 items-center gap-1.5">
            {tone === "bad" ? <IconWarning size={14} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-danger" /> : null}
            <span className="min-w-0 truncate" title={sentence}>
              {sentence}
            </span>
          </span>
          {content.showRetry ? (
            <button type="button" onClick={onRetry} className="shrink-0 font-semibold underline-offset-2 hover:underline">
              Retry now
            </button>
          ) : null}
        </>
      )}
    </div>
  );
}
