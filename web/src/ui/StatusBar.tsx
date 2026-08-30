// The status bar (web-client-plan.md Task 15; spec §6.2, §6.4): the five-state vocabulary
// rendered for the ACTIVE session, plus the two buttons that replace `/status` and `/help`
// (spec §6.4's own table: both "become UI"). `/sessions` becomes the always-visible
// `ui/Sidebar.tsx` instead of a button here -- there is nothing left for this bar to open for
// that one.
import type { ReactElement } from "react";

import type { SessionStatus } from "../runtime/store";

/** The human label for each status (spec §6.2's own vocabulary, verbatim -- this is not a
 * re-wording, it is the SAME five words the spec and this task's packet both use).
 *
 * PROVENANCE: NONE -- these are the vocabulary's own names, not tuned values; there is nothing
 * to measure. A total record (Global Constraint 16(a)'s style), so a sixth `SessionStatus`
 * variant is a compile error here, not a silently-blank label. */
export const SESSION_STATUS_LABEL: { readonly [K in SessionStatus]: string } = {
  approval: "needs approval",
  input: "needs input",
  working: "working",
  failed: "failed",
  ready: "ready",
};

/** T2 restyle (ui-redesign-plan.md, state-is-tint grammar): each status renders as a mono
 * uppercase PILL -- tint fill, full-strength border, matching ink -- in one of the three
 * semantic registers. `ready` and `input` ride the good register (the mockups' own ready badge;
 * "needs input" is "ready for you", the same folding T1's alias table recorded for the old
 * indigo dot); `working` and `approval` ride the accent (in motion / act now); `failed` rides
 * bad. A total record, so a sixth `SessionStatus` variant is a compile error here, not a
 * silently unstyled pill. Not exported: presentation classes, not vocabulary. */
const STATUS_PILL_CLASS: { readonly [K in SessionStatus]: string } = {
  approval: "border-accent bg-tint-accent text-accent",
  input: "border-good bg-tint-good text-good",
  working: "border-accent bg-tint-accent text-accent",
  failed: "border-bad bg-tint-bad text-bad",
  ready: "border-good bg-tint-good text-good",
};

export interface StatusBarProps {
  /** `sessionStatus(state)` -- `null` before any session is active (the honest-empty entry
   * states, `ui/EmptyState.tsx`'s own territory), matching every other `null`-before-handshake
   * convention in this codebase. */
  readonly status: SessionStatus | null;
  /** T5 (ui-redesign-plan.md T2 handoff): the mockups' header title -- the active session's
   * cwd basename, rendered in the display face LEFT of the status pill. `null` (or absent)
   * when no session is active; presentation-only, derived by `ui/App.tsx`. */
  readonly sessionName?: string | null;
  readonly onOpenStatus: () => void;
  readonly onOpenHelp: () => void;
  /** The Settings sheet's entry point (maintainer requirement, 2026-08-30: "a Settings page
   * where the user sets the theme") -- a third item in the same mono `status · help` register,
   * wired through `ui/App.tsx` exactly like the other two. */
  readonly onOpenSettings: () => void;
}

export function StatusBar({ status, sessionName = null, onOpenStatus, onOpenHelp, onOpenSettings }: StatusBarProps): ReactElement {
  return (
    // The header bar sits on the page surface under a single 1px rule (both mockups); the old
    // status DOT is gone -- the pill itself carries the state, in the tint/border/ink register
    // `STATUS_PILL_CLASS` maps. `data-session-status` is unchanged for Playwright.
    <div
      role="status"
      aria-label="session status"
      data-testid="status-bar"
      data-session-status={status ?? "none"}
      className="flex items-center gap-3 border-b border-rule px-4 py-2.5"
    >
      <div className="flex min-w-0 flex-1 items-center gap-3">
        {sessionName !== null ? (
          // The mockups' header title: session name in the display face (both themes).
          // `truncate` needs `min-w-0` on the flex parent above to actually engage.
          <span className="font-display font-semibold tracking-[-0.014em] text-strong text-[17px] truncate">{sessionName}</span>
        ) : null}
        {status !== null ? (
          <span
            className={
              "inline-flex items-center rounded-full border px-3 py-0.5 font-label text-[11px] tracking-[0.05em] uppercase " + STATUS_PILL_CLASS[status]
            }
          >
            {SESSION_STATUS_LABEL[status]}
          </span>
        ) : (
          <span className="text-sm text-muted">no active session</span>
        )}
      </div>
      {/* The `status · help` menu, mono micro-labels with the mockups' middle-dot separator. */}
      <button
        type="button"
        onClick={onOpenStatus}
        className="rounded-control px-2 py-1 font-label text-xs tracking-[0.05em] text-muted uppercase transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-well hover:text-body"
      >
        status
      </button>
      <span aria-hidden="true" className="font-label text-xs text-muted">
        ·
      </span>
      <button
        type="button"
        onClick={onOpenHelp}
        className="rounded-control px-2 py-1 font-label text-xs tracking-[0.05em] text-muted uppercase transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-well hover:text-body"
      >
        help
      </button>
      <span aria-hidden="true" className="font-label text-xs text-muted">
        ·
      </span>
      <button
        type="button"
        onClick={onOpenSettings}
        className="rounded-control px-2 py-1 font-label text-xs tracking-[0.05em] text-muted uppercase transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-well hover:text-body"
      >
        settings
      </button>
    </div>
  );
}
