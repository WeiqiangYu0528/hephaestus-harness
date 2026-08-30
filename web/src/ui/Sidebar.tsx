// The always-visible sidebar (web-client-plan.md Task 15; spec §6.2, gui.md §4.4): one row per
// session, the active one carrying the five-state status badge, every other row carrying only
// what `SessionSummary` states -- ported from `crates/tui/src/screens/overlay.rs`'s row
// formatting and sort, member for member, since the humane labels (`relative_time`,
// `row_text`'s own layout) are exactly as true in a browser as in a terminal.
//
// Global Constraint 10 (honesty over convenience), applied to this file specifically: a row for
// any session OTHER than the one on screen renders NO live status text at all -- this client
// subscribes to exactly one session, so `stream/event` never flows for the others, and a badge
// on an unsubscribed row would be either stale or invented (spec §6.2's own ruling, restated in
// this task's packet).
import type { ReactElement } from "react";
import { useSyncExternalStore } from "react";

import type { SessionStatus, Store } from "../runtime/store";
import { SESSION_STATUS_COLOR } from "../runtime/store";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";

/** `crates/tui/src/render.rs:1361`'s `SHORT_ID_CHARS`, ported: a session's id is never shown in
 * full, and never alongside a "model" column (`overlay.rs:179-197`'s own ruling, restated by
 * this task's packet).
 *
 * PROVENANCE: matches the TUI's own constant exactly (`crates/tui/src/render.rs:1361`) --
 * kept identical on purpose, so a session's short id reads the same in both clients. */
const SHORT_ID_CHARS = 8;

/** `overlay.rs:728-732`'s bucket boundaries, ported unchanged.
 *
 * PROVENANCE: matches `crates/tui/src/screens/overlay.rs:728-732` exactly -- plain calendar
 * arithmetic, not a measured or tunable threshold; kept identical so the humane labels
 * ("3m ago", "2h ago") read the same in both clients. */
const MINUTE_MS = 60 * 1000;
/** See {@link MINUTE_MS}. */
const HOUR_MS = 60 * MINUTE_MS;
/** See {@link MINUTE_MS}. */
const DAY_MS = 24 * HOUR_MS;

/** `overlay.rs:737-748`'s `relative_time`, ported: "just now" under a minute, then "Nm ago",
 * "Nh ago", "Nd ago". A `then` in the future (clock skew) reads "just now" via a saturating
 * subtraction rather than inventing negative time. */
export function relativeTime(nowMs: number, thenMs: number): string {
  const elapsed = Math.max(0, nowMs - thenMs);
  if (elapsed < MINUTE_MS) {
    return "just now";
  }
  if (elapsed < HOUR_MS) {
    return `${Math.floor(elapsed / MINUTE_MS)}m ago`;
  }
  if (elapsed < DAY_MS) {
    return `${Math.floor(elapsed / HOUR_MS)}h ago`;
  }
  return `${Math.floor(elapsed / DAY_MS)}d ago`;
}

/** `overlay.rs:750-757`'s `cwd_basename`, ported: the humane stand-in for a full path in a
 * narrow row; a cwd of `/` (no basename) shows as itself. */
export function cwdBasename(cwd: string): string {
  const trimmed = cwd.replace(/\/+$/, "");
  const lastSlash = trimmed.lastIndexOf("/");
  const basename = lastSlash === -1 ? trimmed : trimmed.slice(lastSlash + 1);
  return basename.length > 0 ? basename : cwd;
}

/** Every fact a row renders, and NOTHING else -- the set-equality this task's own test (1)
 * checks against: every value here traces back to a `SessionSummary` field (`relativeTime`/
 * `turns`/`cwdShort`/`shortId`/`closed`), and there is no sixth field a mutation could sneak in
 * without this type itself growing to declare it. `overlay.rs:762-780`'s `row_text`, ported as
 * structured data rather than a pre-formatted string, so `Sidebar.test.ts` can assert on each
 * fact independently instead of parsing a rendered line back apart. */
export interface SidebarRowFields {
  readonly relativeTime: string;
  readonly turns: number;
  readonly cwd: string;
  readonly shortId: string;
  readonly closed: boolean;
}

/** `last_turn` is the highest COMPLETED ordinal; `+1` turns it into a count -- the same
 * derivation `overlay.rs:765` cites (`cli::session::next_turn_from`). */
export function sidebarRowFields(summary: SessionSummary, nowMs: number): SidebarRowFields {
  return {
    relativeTime: relativeTime(nowMs, summary.updated_at),
    turns: summary.last_turn === null ? 0 : summary.last_turn + 1,
    cwd: cwdBasename(summary.cwd),
    shortId: summary.id.slice(0, SHORT_ID_CHARS),
    closed: summary.closed,
  };
}

/** `overlay.rs:636-642`'s `sort_sessions`, restated here for `Sidebar.test.ts`'s own use --
 * `runtime/reducer.ts`'s `sortedSessions` (not exported; `state.sessions` already arrives
 * sorted) is the actual production call site, so this is a second, independent implementation
 * on purpose: a mutation to one must not silently pass because the other happened to agree by
 * construction. Open sessions newest-first by `updated_at`; closed sessions after, also
 * newest-first; a STABLE sort so same-timestamp rows keep the server's own order. */
export function sortSessionsForDisplay(sessions: readonly SessionSummary[]): SessionSummary[] {
  return [...sessions].sort((a, b) => {
    if (a.closed !== b.closed) {
      return a.closed ? 1 : -1;
    }
    return b.updated_at - a.updated_at;
  });
}

/** No subscription of our own -- `useNowMs` never PUSHES an update; it only reads a fresh clock
 * value whenever something ELSE re-renders this tree (a new `stream/event`, a status change, a
 * dispatch). A live-ticking "3m ago" that advances with no other cause to re-render is a nicety
 * no Task 15 test asks for, and would need a `runtime/`-owned timer threaded through the store
 * (`scripts/check_boundaries.py`'s `FORBIDDEN_OUTSIDE_RUNTIME` confines `setInterval`/
 * `setTimeout` to `runtime/` unconditionally) -- out of this task's scope. */
function subscribeToNothing(): () => void {
  return () => {};
}

/** `useSyncExternalStore`'s `getSnapshot` is the one sanctioned place to read a live external
 * value DURING render (`react-hooks/purity`'s own escape hatch: this is what the hook exists
 * for) -- unlike calling `Date.now()` in the component body directly, or in a bare `useEffect`
 * (which the `react-hooks/set-state-in-effect` rule flags as a synchronous cascading re-render
 * for no external subscription to justify it). */
function useNowMs(): number {
  return useSyncExternalStore(subscribeToNothing, () => Date.now());
}

interface SidebarRowProps {
  readonly summary: SessionSummary;
  readonly active: boolean;
  readonly status: SessionStatus | null;
  readonly nowMs: number;
  readonly onSwitch: () => void;
  readonly onClose: () => void;
}

function SidebarRow({ summary, active, status, nowMs, onSwitch, onClose }: SidebarRowProps): ReactElement {
  const fields = sidebarRowFields(summary, nowMs);
  const color = status !== null ? SESSION_STATUS_COLOR[status] : null;
  return (
    <li
      role="listitem"
      data-session-row={summary.id}
      data-session-active={active ? "true" : "false"}
      data-session-status={active && status !== null ? status : undefined}
      aria-current={active ? "true" : undefined}
    >
      <button type="button" onClick={onSwitch} aria-pressed={active}>
        {color !== null ? <span aria-hidden="true" data-status-dot={color} /> : null}
        <span>{fields.relativeTime}</span>{" "}
        <span>
          {fields.turns} {fields.turns === 1 ? "turn" : "turns"}
        </span>{" "}
        <span>{fields.cwd}</span> <span>{fields.shortId}</span>
        {fields.closed ? <span> (closed)</span> : null}
      </button>
      {/* No delete (gui.md §8 item 8) -- close only, and only for an OPEN session; a closed
          row has nothing left to close. */}
      {!fields.closed ? (
        <button type="button" aria-label={`close session ${fields.shortId}`} onClick={onClose}>
          close
        </button>
      ) : null}
    </li>
  );
}

export interface SidebarProps {
  readonly sessions: readonly SessionSummary[];
  readonly activeId: SessionId | null;
  /** Precomputed by `ui/App.tsx` (`sessionStatus(state)`) -- `null` before any session is
   * active (the honest-empty entry states). Applies ONLY to `activeId`'s own row, never to any
   * other (Constraint 10, this file's header doc). */
  readonly activeStatus: SessionStatus | null;
  readonly onSwitch: (id: SessionId) => void;
  readonly onNew: () => void;
  readonly onClose: (id: SessionId) => void;
}

export function Sidebar({ sessions, activeId, activeStatus, onSwitch, onNew, onClose }: SidebarProps): ReactElement {
  const nowMs = useNowMs();
  return (
    <nav aria-label="sessions" data-testid="sidebar">
      <button type="button" onClick={onNew}>
        new session
      </button>
      <ul role="list">
        {sortSessionsForDisplay(sessions).map((summary) => (
          <SidebarRow
            key={summary.id}
            summary={summary}
            active={summary.id === activeId}
            status={summary.id === activeId ? activeStatus : null}
            nowMs={nowMs}
            onSwitch={() => onSwitch(summary.id)}
            onClose={() => onClose(summary.id)}
          />
        ))}
      </ul>
    </nav>
  );
}

/** `ui/App.tsx`'s one wiring helper: turns the store's dispatch API into the three callbacks
 * {@link Sidebar} needs, so `App.tsx` itself stays a thin composition -- kept here rather than
 * inlined at the one call site purely so `Sidebar.test.ts` can assert the dispatched shapes
 * directly against a fake `Store`, with no component render at all. */
export function sidebarHandlers(store: Store): Pick<SidebarProps, "onSwitch" | "onNew" | "onClose"> {
  return {
    onSwitch: (target) => store.dispatch({ type: "switch_session", target }),
    onNew: () => store.dispatch({ type: "new_session" }),
    onClose: (target) => store.dispatch({ type: "close_session", target }),
  };
}
