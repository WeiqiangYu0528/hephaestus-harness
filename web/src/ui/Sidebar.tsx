// The always-visible sidebar (web-client-plan.md Task 15; spec §6.2, gui.md §4.4): one row per
// session, the active one carrying the five-state status as `data-session-status` (the visible
// badge is `ui/StatusBar.tsx`'s header pill since the T2 restyle), every other row carrying only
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
import { useState, useSyncExternalStore } from "react";

import type { SessionStatus, Store } from "../runtime/store";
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
  /** subagents-plan.md Task 10 (subagents.md §10.1 item 4): the parent's own short id, for a
   * child row's "child of …" caption -- `null` for a session with no `parent` (every session
   * this client ever showed before this task). Traces to `summary.parent.session`, the same
   * `SessionSummary` field the sidebar's own default-list filter reads ({@link isChildSession}),
   * so a row's caption and whether it was filtered out by default agree by construction rather
   * than by two separately-typed lookups. */
  readonly parentShortId: string | null;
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
    parentShortId: summary.parent === null ? null : summary.parent.session.slice(0, SHORT_ID_CHARS),
  };
}

/** subagents.md §10.1 item 4: "the sidebar filters `summary.parent !== null` out of the default
 * list" -- exactly that predicate, over data `SessionSummary` already carries
 * (`crates/protocol/src/response.rs:337`), so no `session/list` change, and named as its own
 * function so {@link visibleSessions}'s filter and a row's `parentShortId` caption both read off
 * the SAME fact rather than two hand-written checks that could drift apart. */
export function isChildSession(summary: SessionSummary): boolean {
  return summary.parent !== null;
}

/** The sidebar's own default-list filter (subagents.md §10.1 item 4): children hidden unless
 * `showChildren`. The two REJECTED alternatives, named so a future edit does not reintroduce
 * them: no `session/list` request with a different filter (this reads data already in
 * `sessions`), and no `HiddenFilter`/`SessionHidden` reuse (`hidden` on `SessionSummary` means
 * "the operator removed this via `session/delete`" -- a child session the operator never touched
 * would be a lie wearing that flag). A plain array filter, composed with
 * {@link sortSessionsForDisplay} at the call site rather than folded into it, so either can
 * change independently. */
export function visibleSessions(sessions: readonly SessionSummary[], showChildren: boolean): SessionSummary[] {
  return showChildren ? [...sessions] : sessions.filter((s) => !isChildSession(s));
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
  const isChild = fields.parentShortId !== null;
  return (
    // T2 restyle (ui-redesign-plan.md): each session is a raised card -- `bg-surface-card` over
    // a 1px `--rule` border (elevation IS the rule, never a shadow), the ACTIVE one tinted per
    // the state-is-tint grammar (`--tint-accent` fill + full-strength accent border). In the
    // light twin `--surface-card` is transparent, so the same classes render Classical's
    // bordered, unfilled cards with no per-theme branch here. The old status DOT is gone on
    // purpose: the mockups carry session status in the header pill (`ui/StatusBar.tsx`), and the
    // machine-readable `data-session-status` below is unchanged for Playwright.
    //
    // subagents.md §10.1 item 4: a child row (only ever rendered when the toggle is on --
    // `Sidebar`'s own filter) carries `data-session-parent` and a slight `ml-3` indent, visually
    // nested under the list the way its own caption below names its parent in words too --
    // "indent... or carry a caption," both, since neither costs anything the other did not
    // already pay for.
    <li
      role="listitem"
      data-session-row={summary.id}
      data-session-active={active ? "true" : "false"}
      data-session-status={active && status !== null ? status : undefined}
      data-session-parent={fields.parentShortId ?? undefined}
      aria-current={active ? "true" : undefined}
      className={
        "group flex items-start rounded-card border transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] " +
        (isChild ? "ml-3 " : "") +
        (active ? "border-accent bg-tint-accent" : "border-rule bg-surface-card hover:border-rule-strong hover:bg-surface-well")
      }
    >
      {/* Two visual lines from one flat row of facts (no data change -- `sidebarRowFields`'s
          five fields are unchanged and unreordered), per the mockups' card anatomy: the session
          NAME (cwd basename, the one field that legitimately can be long, so the one field that
          truncates) over one mono metadata line `age · turns · id`, plus (child rows only) a
          third "child of …" caption line. */}
      <button type="button" onClick={onSwitch} aria-pressed={active} className="min-w-0 flex-1 px-3 py-2 text-left">
        <span className={"block truncate font-body text-[13px] " + (fields.closed ? "text-muted" : active ? "font-semibold text-strong" : "text-body")}>
          {fields.cwd}
          {fields.closed ? <span className="text-muted"> (closed)</span> : null}
        </span>
        <span className="mt-1 block truncate font-label text-[11px] text-muted">
          {fields.relativeTime} · {fields.turns} {fields.turns === 1 ? "turn" : "turns"} · {fields.shortId}
        </span>
        {fields.parentShortId !== null ? (
          <span className="mt-0.5 block truncate font-label text-[10px] text-muted italic">child of {fields.parentShortId}</span>
        ) : null}
      </button>
      {/* No delete (gui.md §8 item 8) -- close only, and only for an OPEN session; a closed
          row has nothing left to close. */}
      {!fields.closed ? (
        <button
          type="button"
          aria-label={`close session ${fields.shortId}`}
          onClick={onClose}
          className="mt-1.5 mr-1.5 shrink-0 rounded-chip px-1.5 py-1 font-label text-[11px] text-muted opacity-0 transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] group-hover:opacity-100 hover:bg-surface-well hover:text-body focus-visible:opacity-100"
        >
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
  // subagents.md §10.1 item 4: local to this component -- not `AppState`, not a `runtime/`
  // intent. It is a per-viewer display preference over data the store already has, the same
  // category `useNowMs`'s own doc draws the line at ("no `runtime/`-owned timer... out of this
  // task's scope"): showing/hiding child rows changes no request, no subscription, and nothing
  // any other component reads.
  const [showChildren, setShowChildren] = useState(false);
  const rows = sortSessionsForDisplay(visibleSessions(sessions, showChildren));
  return (
    // The rail sits directly on the page surface with a single 1px right rule (both mockups):
    // no fill of its own, so the hairline carries the whole separation.
    <nav aria-label="sessions" data-testid="sidebar" className="flex w-64 shrink-0 flex-col border-r border-rule">
      {/* The wordmark: the brand title in the display serif (`--font-display`: Source Serif 4
          dark / Cormorant Garamond light), strong ink, the mockups' own negative tracking. */}
      <div className="px-4 pt-5 pb-4">
        <span className="font-display text-xl font-semibold tracking-[-0.014em] text-strong">Hephaestus</span>
      </div>
      {/* Bordered control, `--radius-control`. The mockups draw its border at DIFFERENT weights
          per theme -- `--rule-strong` (dark) vs the plain `--rule` hairline (light) -- and no
          semantic token carries that split, so `light-dark()` resolves it against the
          `color-scheme` each theme block in `index.css` already sets (Chromium-only bundle per
          `playwright.config.ts`). Hover is the house rule: fill with the well, take the strong
          rule, `--dur-fast`, plain ease, nothing scales or lifts. */}
      <button
        type="button"
        onClick={onNew}
        className="mx-3 mb-4 rounded-control border border-[color:light-dark(var(--rule),var(--rule-strong))] px-3 py-2 text-center text-[13px] text-body transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:border-rule-strong hover:bg-surface-well"
      >
        + New session
      </button>
      {/* Mono eyebrow over the list (ClaudeDark.dc.html's `SESSIONS` micro-label): UPPERCASE is
          reserved for exactly this register. subagents.md §10.1 item 4's toggle sits on the
          SAME row, right-aligned -- a quiet text control, not a second button competing with
          "+ New session" above for visual weight. */}
      <div className="flex items-center justify-between px-4 pb-2">
        <span className="font-label text-xs tracking-[0.09em] text-muted uppercase">Sessions</span>
        <button
          type="button"
          aria-pressed={showChildren}
          data-sidebar-show-children={showChildren ? "true" : "false"}
          onClick={() => setShowChildren((v) => !v)}
          className="font-label text-[10px] tracking-[0.05em] text-muted uppercase hover:text-body"
        >
          {showChildren ? "hide child sessions" : "show child sessions"}
        </button>
      </div>
      <ul role="list" className="slim-scroll flex flex-1 flex-col gap-2 overflow-y-auto px-3 pb-3">
        {rows.map((summary) => (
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
