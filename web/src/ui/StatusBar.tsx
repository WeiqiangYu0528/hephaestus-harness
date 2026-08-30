// The status bar (web-client-plan.md Task 15; spec §6.2, §6.4): the five-state vocabulary
// rendered for the ACTIVE session, plus the two buttons that replace `/status` and `/help`
// (spec §6.4's own table: both "become UI"). `/sessions` becomes the always-visible
// `ui/Sidebar.tsx` instead of a button here -- there is nothing left for this bar to open for
// that one.
import type { ReactElement } from "react";

import type { SessionStatus } from "../runtime/store";
import { SESSION_STATUS_COLOR } from "../runtime/store";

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

export interface StatusBarProps {
  /** `sessionStatus(state)` -- `null` before any session is active (the honest-empty entry
   * states, `ui/EmptyState.tsx`'s own territory), matching every other `null`-before-handshake
   * convention in this codebase. */
  readonly status: SessionStatus | null;
  readonly onOpenStatus: () => void;
  readonly onOpenHelp: () => void;
}

export function StatusBar({ status, onOpenStatus, onOpenHelp }: StatusBarProps): ReactElement {
  const color = status !== null ? SESSION_STATUS_COLOR[status] : null;
  return (
    <div
      role="status"
      aria-label="session status"
      data-testid="status-bar"
      data-session-status={status ?? "none"}
      className="flex items-center gap-3 border-b border-forge-600 bg-forge-900 px-4 py-2"
    >
      <div className="flex-1 text-sm">
        {status !== null ? (
          <span className="text-forge-200">
            {color !== null ? <span aria-hidden="true" data-status-dot={color} /> : null}
            {SESSION_STATUS_LABEL[status]}
          </span>
        ) : (
          <span className="text-forge-500">no active session</span>
        )}
      </div>
      <button
        type="button"
        onClick={onOpenStatus}
        className="rounded-sm px-2 py-1 text-xs tracking-wide text-forge-300 uppercase hover:bg-forge-700 hover:text-forge-100"
      >
        status
      </button>
      <button
        type="button"
        onClick={onOpenHelp}
        className="rounded-sm px-2 py-1 text-xs tracking-wide text-forge-300 uppercase hover:bg-forge-700 hover:text-forge-100"
      >
        help
      </button>
    </div>
  );
}
