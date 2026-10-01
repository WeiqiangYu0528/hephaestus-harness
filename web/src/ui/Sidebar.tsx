// The always-visible sidebar (web-client-plan.md Task 15; spec §6.2, gui.md §4.4): one row per
// session, the active one carrying the six-state status as `data-session-status` (the visible
// badge is `ui/StatusBar.tsx`'s header pill since the T2 restyle) -- ported from
// `crates/tui/src/screens/overlay.rs`'s row formatting and sort, member for member, since the
// humane labels (`relative_time`, `row_text`'s own layout) are exactly as true in a browser as
// in a terminal.
//
// THE ROSTER (concurrent-turns-plan.md Task 11, concurrent-turns.md §9.1 item 4): this file, not
// a second panel -- subagents.md §10.1 declined a roster for a reason this pipeline unlocks
// ("at most one running child, ever"), and building it here rather than beside it is what makes
// that unlock free. Every OTHER row now carries the REDUCED `"working" | "monitoring"` status
// `runtime/reducer.ts`'s `sessionStatusFor` can honestly derive for ANY session this client has
// data for (its own `turnBySession` map, kept across a switch by Task 10) -- Global Constraint 10
// still governs exactly which two states that is: `approval`/`input`/`failed` stay active-
// session-only (`sessionStatusFor`'s own header doc has the full argument: those three read data
// that is not session-keyed, so applying them to another row would be the invented badge this
// constraint refuses). A row for a session this client has NEVER subscribed to still renders no
// live status at all -- `sessionStatusFor` returns `null` for it, honestly, the same as before
// this task (spec §6.2's own ruling, narrowed rather than reversed).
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
 * `turns`/`cwdShort`/`shortId`/`closed`/`seqSpan`/`model`), and there is no further field a
 * mutation could sneak in without this type itself growing to declare it. `overlay.rs:762-780`'s `row_text`, ported as
 * structured data rather than a pre-formatted string, so `Sidebar.test.ts` can assert on each
 * fact independently instead of parsing a rendered line back apart. */
export interface SidebarRowFields {
  readonly relativeTime: string;
  readonly turns: number;
  readonly cwd: string;
  readonly shortId: string;
  readonly closed: boolean;
  /** ui-product-pass.md U2 (the Layout section's own sidebar line: "name, `seq 0-1,204`, turn
   * count, model chip"): the span of `Seq` numbers this session's log actually covers, rendered
   * as `a-b`, or `null` for a session whose log is still empty. Traces to `SessionSummary`'s
   * `next_seq` alone -- see {@link seqSpanFor} for why that one field is enough and what the
   * `null` means. This is the LEDGER half of the plan's two signature elements: the transcript's
   * seq rail shows one session's events one by one, and this shows every session's extent at a
   * glance, both off the same `Seq` the event log is actually keyed by. */
  readonly seqSpan: string | null;
  /** `SessionSummary.model` verbatim -- the model this session STARTED with (the wire field's own
   * words), which is also the only model it will ever run: a session's model is fixed, and
   * switching creates a new session (`ui/ModelChip.tsx`'s own confirm strip). Rendered as the
   * row's chip. */
  readonly model: string;
  /** subagents-plan.md Task 10 (subagents.md §10.1 item 4): the parent's own short id, for a
   * child row's "child of …" caption -- `null` for a session with no `parent` (every session
   * this client ever showed before this task). Traces to `summary.parent.session`, the same
   * `SessionSummary` field the sidebar's own default-list filter reads ({@link isChildSession}),
   * so a row's caption and whether it was filtered out by default agree by construction rather
   * than by two separately-typed lookups. */
  readonly parentShortId: string | null;
}

/** Thousands separators for a figure a human reads as a magnitude, done with an explicit regex
 * rather than `toLocaleString()`: the latter's output depends on the browser's locale (and on
 * whether an ICU build is present at all), which would make this row's text -- and any test over
 * it -- environment-dependent for no gain. The plan's own sketch writes `seq 0-1,204`. */
function groupDigits(value: number): string {
  return String(value).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

/** The `seq a-b` span for one session, from `SessionSummary.next_seq` alone.
 *
 * `next_seq` is "the `Seq` the next append will mint" (the wire field's own doc), and a session's
 * log starts at `Seq::ZERO` (`crates/events/src/ids.rs`: "the first sequence number in a log"),
 * so the covered span is `0` through `next_seq - 1` -- arithmetic over one field, not a second
 * request and not a number this client invented.
 *
 * `null` when `next_seq` is `0`: the log is empty, and `seq 0-(-1)` would be a lie about a range
 * that does not exist (Global Constraint 10). The row says "no events yet" instead, which is the
 * plan's own empty-state copy rule applied to a ledger line. */
export function seqSpanFor(nextSeq: number): string | null {
  if (!Number.isFinite(nextSeq) || nextSeq <= 0) {
    return null;
  }
  return `0\u2013${groupDigits(nextSeq - 1)}`;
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
    seqSpan: seqSpanFor(summary.next_seq),
    model: summary.model,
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
 * them: no `session/list` request with a DIFFERENT FILTER (the wire already carries child rows;
 * nothing here needs a second filter), and no `HiddenFilter`/`SessionHidden` reuse (`hidden` on `SessionSummary` means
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

/** Exported, like `ui/ToolCard.tsx`'s own `ToolCard`, purely so `Sidebar.test.ts` can call this
 * hook-free function component directly and walk its returned element tree by hand -- no DOM,
 * no renderer (Global Constraint 13; `ToolCard.test.ts`'s own header doc states the identical
 * reasoning for the identical shape). */
export interface SidebarRowProps {
  readonly summary: SessionSummary;
  readonly active: boolean;
  /** The FULL six-state vocabulary for the active row (`Sidebar`'s own `activeStatus`), or the
   * REDUCED `"working" | "monitoring"` form for any other row this client has data for
   * (`rowStatusFor`) -- `null` for a row with neither (concurrent-turns-plan.md Task 11 widened
   * this from active-only; `Sidebar`'s own call site is what actually picks which of the two this
   * row gets). Rendered as `data-session-status` regardless of which row it is. */
  readonly status: SessionStatus | null;
  readonly nowMs: number;
  readonly onSwitch: () => void;
  readonly onClose: () => void;
  /** gui.md §8 item 8's UI half (landed 2026-09-19): whether THIS row is mid the two-step
   * inline delete confirm -- lifted to `Sidebar`'s own `useState` (one id, not per-row state)
   * rather than held here, so `SidebarRow` stays a hook-free function component,
   * direct-invocation testable the same way `ui/ToolCard.tsx` already is (`Sidebar.test.ts`'s
   * own header doc). Never the browser's own `confirm()` -- a plain modal dialog is a much
   * heavier interruption than hiding a session warrants, and it cannot carry `data-session-*`
   * attributes for a layer-1 test to find. */
  readonly confirmingDelete: boolean;
  readonly onRequestDelete: () => void;
  readonly onConfirmDelete: () => void;
  readonly onCancelDelete: () => void;
}

export function SidebarRow({
  summary,
  active,
  status,
  nowMs,
  onSwitch,
  onClose,
  confirmingDelete,
  onRequestDelete,
  onConfirmDelete,
  onCancelDelete,
}: SidebarRowProps): ReactElement {
  const fields = sidebarRowFields(summary, nowMs);
  const isChild = fields.parentShortId !== null;
  return (
    // ui-product-pass.md U2: a LEDGER row, not a card. The T2 restyle made each session a raised
    // card with a gap between it and the next; the plan's own sidebar sketch is a ledger -- flush
    // rows sharing one column face, divided by a soft `--rule`, so the eye reads DOWN a register
    // of sessions instead of across a stack of widgets. Nothing here is filled except the active
    // row.
    //
    // THE ACTIVE ROW, in one class set, no TSX theme conditional (the plan's Architecture rule:
    // structural per-theme variation rides tokens). `--tint-heat` fill plus a 2px `--heat` left
    // rule in BOTH themes; the row's own 1px border resolves through `light-dark()` to the
    // ordinary `--rule` in the light twin and to full-strength `--heat` in the dark identity --
    // which is exactly the plan's split ("heat border in dark / 2px heat left rule in light")
    // expressed as one colour function rather than two branches. Every INACTIVE row carries the
    // same 2px left border in `transparent`, so selecting one shifts nothing by a pixel.
    //
    // This is the plan's one licence for heat in this column (heat means happening/do): the
    // active row is the session whose events are arriving right now. Every other mark here --
    // the seq span above all -- is `--steel`: where/what.
    //
    // subagents.md §10.1 item 4: a child row (only ever rendered when the toggle is on --
    // `Sidebar`'s own filter) carries `data-session-parent` and a left indent, visually nested
    // under the list the way its own caption below names its parent in words too.
    <li
      role="listitem"
      data-session-row={summary.id}
      data-session-active={active ? "true" : "false"}
      // concurrent-turns-plan.md Task 11: no longer gated on `active` -- `status` itself already
      // carries the right vocabulary for this row (`Sidebar`'s own call site below passes the
      // FULL status for the active row and the REDUCED `sessionStatusFor` result for every
      // other), so a row this client genuinely has no live data for is `null` here regardless of
      // which row it is, and one it does have data for shows it regardless of which row it is.
      data-session-status={status !== null ? status : undefined}
      data-session-parent={fields.parentShortId ?? undefined}
      aria-current={active ? "true" : undefined}
      className={
        "group relative flex items-start border-b border-l-2 transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] last:border-b-0 " +
        (active
          ? "border-[color:light-dark(var(--rule),var(--heat))] border-l-heat bg-tint-heat "
          : "border-rule border-l-transparent hover:bg-surface-well ") +
        (isChild ? "pl-3 " : "") +
        // gui.md §8 item 8's UI half: a hidden row (only ever present at all when the footer's
        // "show hidden" toggle is on -- `session/list`'s own default excludes them) is DIMMED,
        // never removed from the DOM entirely -- the reduced opacity is the "hidden" signal at a
        // glance, the tag on line 1 is the same fact in words.
        (summary.hidden ? "opacity-60" : "")
      }
    >
      <button type="button" onClick={onSwitch} aria-pressed={active} className="min-w-0 flex-1 px-3.5 py-2.5 text-left">
        {/* Line 1: the session NAME (cwd basename -- the one field that legitimately can be long,
            so the one field that truncates) alone -- U-fixup item 4: it used to share this line
            with the model chip, capped at `max-w-[40%]` of the row's own ~204px content width at
            the plan's 232px column, which clipped a perfectly ordinary model name down to
            "scripted-d…". Full width fixes the name's own truncation range too, which is a
            second, unrelated improvement from the same change. */}
        <span
          className={
            "block min-w-0 truncate font-body text-[13px] " +
            (fields.closed || summary.hidden ? "text-muted" : active ? "font-semibold text-strong" : "text-body")
          }
        >
          {fields.cwd}
          {fields.closed ? <span className="font-label text-[11px] text-body"> (closed)</span> : null}
          {/* gui.md §8 item 8's UI half: the "hidden" tag the footer toggle's own doc promises --
              `session/delete`'s effect in words, next to the name it applies to, the same
              inline-annotation shape `(closed)` just above already established. */}
          {summary.hidden ? (
            <span data-session-hidden-tag="true" className="font-label text-[11px] text-body">
              {" "}
              (hidden)
            </span>
          ) : null}
        </span>
        {/* Line 2: the LEDGER line. `seq a-b` leads, in mono steel (the plan: seq numbers are
            steel), because the span is what makes this a ledger rather than a list of names --
            it says how much log this session actually IS. The turn count follows, and the model
            age closes the line at the right edge. Together with line 1 this is the plan's own
            row anatomy ("name, `seq 0-1,204`, turn count, model chip") spread over three lines
            (U-fixup item 4 moved the model chip below this one, its own doc has why) rather than
            one unreadable one.
            `tnum` so the figures line up column-wise down the rail.
            INK: `--text-body`, not `--text-muted`, at these sizes -- U3's contrast finding is
            that light "workbench daylight" renders `--text-muted` on `--surface-page` at about
            4.0:1, which is under AA for the 10-11px figures this line is made of. The palette is
            binding, so the fix is where the muted ink is spent, not the token: quiet comes from
            size and from the mono face here, not from washing the ink out. */}
        <span className="mt-1 flex items-baseline justify-between gap-2 font-label text-[11px]">
          {/* `justify-between` with two groups, NOT `flex-wrap` + `ml-auto`: an auto margin in a
              wrapping flex container resolves to the whole remaining free space, which makes the
              item's margin box wider than the space left and drops it onto a line of its own --
              a real defect seen on screen while driving this shell, not a hypothetical. */}
          <span className="flex min-w-0 items-baseline gap-x-1.5 truncate">
            {fields.seqSpan !== null ? (
              <span className="tnum text-steel">seq {fields.seqSpan}</span>
            ) : (
              <span className="text-body">no events yet</span>
            )}
            <span aria-hidden="true" className="text-body">
              ·
            </span>
            <span className="tnum whitespace-nowrap text-body">
              {fields.turns} {fields.turns === 1 ? "turn" : "turns"}
            </span>
          </span>
          <span className="shrink-0 whitespace-nowrap text-body">{fields.relativeTime}</span>
        </span>
        {/* Line 3: the model chip, on its own row (U-fixup item 4) -- a quiet mono pill in steel
            -- WHERE/WHAT, never heat, even on the active row -- now given the row's FULL content
            width instead of the `max-w-[40%]` share of line 1 it used to fight the session name
            for, which is what was clipping a normal model name down to "scripted-d…" at the
            plan's 232px column. `w-fit` keeps the chip sized to its own text rather than
            stretching a short name's border across the row; `truncate` stays as a defensive cap
            for a pathological model name, not the ordinary case anymore. */}
        <span
          data-session-model={fields.model}
          className="mt-1 block w-fit max-w-full truncate rounded-chip border border-rule px-1.5 py-px font-label text-[10px] text-steel"
        >
          {fields.model}
        </span>
        {fields.parentShortId !== null ? (
          <span className="mt-0.5 block truncate font-label text-[10px] text-steel">child of {fields.parentShortId}</span>
        ) : null}
      </button>
      {/* The row's secondary-action group, top-right. ABSOLUTELY positioned, not a flex sibling:
          an invisible (`opacity-0`) control still occupies its track in the layout, and at the
          plan's 232px column that stole enough width from the ledger line to truncate "1 turn"
          down to "1 t" -- seen on screen while driving this shell. Out of flow, it costs the row
          nothing until a pointer or the keyboard actually reveals it, and it takes the well as a
          background so it never sits transparently over the text underneath.
          `focus-visible:opacity-100` is what keeps a hover-revealed control reachable by Tab.
          Close stays open-session-only (a closed row has nothing left to close). Delete (gui.md
          §8 item 8's UI half, landed 2026-09-19) is available for an OPEN OR a CLOSED row --
          `Sidebar.tsx`'s own header doc, and gui.md §7.4's own ruling: hiding a closed session is
          the common case -- via a two-step INLINE confirm, never the browser's own `confirm()`
          (this row's own `confirmingDelete` doc has why): one click reveals "confirm"/"cancel"
          in place of "delete", so hiding a session always takes two deliberate clicks and never
          steals the browser's native confirm dialog's keyboard focus. */}
      <div className="absolute top-1.5 right-1.5 flex items-center gap-1">
        {!fields.closed && !confirmingDelete ? (
          <button
            type="button"
            aria-label={`close session ${fields.shortId}`}
            onClick={onClose}
            className="rounded-chip bg-surface-well px-1.5 py-1 font-label text-[11px] text-body opacity-0 transition-opacity duration-[var(--dur-fast)] ease-[var(--ease)] group-hover:opacity-100 hover:text-strong focus-visible:opacity-100"
          >
            close
          </button>
        ) : null}
        {confirmingDelete ? (
          <>
            <button
              type="button"
              data-session-delete-confirm={summary.id}
              aria-label={`confirm delete session ${fields.shortId}`}
              onClick={onConfirmDelete}
              className="rounded-chip bg-surface-well px-1.5 py-1 font-label text-[11px] text-strong hover:underline"
            >
              confirm
            </button>
            <button
              type="button"
              data-session-delete-cancel={summary.id}
              aria-label={`cancel delete session ${fields.shortId}`}
              onClick={onCancelDelete}
              className="rounded-chip bg-surface-well px-1.5 py-1 font-label text-[11px] text-body hover:text-strong"
            >
              cancel
            </button>
          </>
        ) : (
          <button
            type="button"
            data-session-delete={summary.id}
            aria-label={`delete session ${fields.shortId}`}
            onClick={onRequestDelete}
            className="rounded-chip bg-surface-well px-1.5 py-1 font-label text-[11px] text-body opacity-0 transition-opacity duration-[var(--dur-fast)] ease-[var(--ease)] group-hover:opacity-100 hover:text-strong focus-visible:opacity-100"
          >
            delete
          </button>
        )}
      </div>
    </li>
  );
}

export interface SidebarProps {
  readonly sessions: readonly SessionSummary[];
  readonly activeId: SessionId | null;
  /** Precomputed by `ui/App.tsx` (`sessionStatus(state)`) -- `null` before any session is
   * active (the honest-empty entry states). Applies ONLY to `activeId`'s own row -- every other
   * row reads {@link rowStatusFor} instead (concurrent-turns-plan.md Task 11's roster, this
   * file's own header doc). */
  readonly activeStatus: SessionStatus | null;
  /** THE ROSTER's own per-row status (Task 11): `runtime/reducer.ts`'s `sessionStatusFor`,
   * closed over `state` by `ui/App.tsx` -- the REDUCED `"working" | "monitoring" | null` any
   * session this client has data for can honestly show. Never called for `activeId`'s own row
   * (that row reads {@link activeStatus}, the full vocabulary, instead); calling it there too
   * would be harmless (the two functions agree wherever both apply) but pointless, so `Sidebar`
   * below only calls it for the OTHER rows. */
  readonly rowStatusFor: (id: SessionId) => "working" | "monitoring" | null;
  readonly onSwitch: (id: SessionId) => void;
  readonly onNew: () => void;
  readonly onClose: (id: SessionId) => void;
  /** gui.md §8 item 8's UI half (landed 2026-09-19): `session/delete`'s own affordance --
   * `runtime/reducer.ts`'s `delete_session` case, a soft hide (gui.md §7.4). */
  readonly onDelete: (id: SessionId) => void;
  /** Whether `AppState.sessionListFilter` is currently `"include"` -- unlike `showChildren`
   * below, this is NOT local component state: toggling it re-issues a real `session/list`
   * request (a hidden row is absent from the wire entirely under the default `"exclude"`), so
   * it has to live in the store, read here and flipped via {@link onToggleHidden}. */
  readonly hiddenShown: boolean;
  readonly onToggleHidden: () => void;
  /** Called when {@link showChildren} is turned ON, and only then (2026-09-21, the Playwright
   * triage of run 2) -- `runtime/reducer.ts`'s `reveal_child_sessions`, whose own doc carries the
   * full account. `showChildren` itself stays local component state and the filter below stays a
   * pure filter; what changed is that `sessions` can no longer be ASSUMED to already contain the
   * children, because a `task` call creates a child session mid-turn and no `session/list` this
   * client has made mentions it. So the human's own click asks for the roster it is about to
   * render, on their own ordinary slot. Hiding children dispatches nothing: that direction needs
   * no data this client lacks. */
  readonly onRevealChildren: () => void;
  // The six props below arrive with the macOS-native restyle's T3 (docs/plans/ui-mac-native-plan.md),
  // threaded through `ui/App.tsx` AHEAD of the Sidebar restyle (T4) so that task never has to touch
  // the shell. All are OPTIONAL and nothing here reads them yet: an absent one must leave today's
  // render unchanged, and the restyled card/strip/footer is what gives each of them a use.
  /** Hides/shows the sidebar -- what the sidebar's own top-strip toggle calls. `ui/App.tsx` owns
   * the layout preference (`panelPreference`): at a wide width it collapses/restores the column,
   * below the breakpoint it closes/opens the sheet. The header's "show sessions" button calls the
   * very same handler. */
  readonly onToggleSidebar?: () => void;
  /** Opens the Settings panel (`ui/App.tsx`'s `activePanel`) -- the footer's gear icon. */
  readonly onOpenSettings?: () => void;
  /** Opens the keyboard-shortcuts panel (`activePanel` `"help"`) -- the footer's keyboard icon. */
  readonly onOpenShortcuts?: () => void;
  /** When the given session's current turn started (epoch ms, from `AppState.turnBySession`'s
   * `since`), or `null` -- not running, or a session this client has never subscribed to. The
   * card's "Working Nm" reads it; the roster's `updated_at` is the fallback when it is `null`
   * (D9: no runtime tick, the value is read at render time through `useNowMs`). */
  readonly turnSinceFor?: (id: SessionId) => number | null;
  /** The wire dialect (`"openai"` / `"anthropic"`) of the roster profile the given model name
   * selects, or `null` when the roster does not know it -- the card's neutral provider monogram.
   * Matched by `ModelProfileView.name`, which is what `SessionSummary.model` reads back. */
  readonly dialectFor?: (model: string) => string | null;
  /** The distinct child-session ids of the `task` cards in the ACTIVE transcript. The active
   * card's "N agents" count is the larger of this length and the roster's own count of rows whose
   * `parent` is the active session, because the roster can lag a `task` call mid-turn. */
  readonly activeChildIds?: readonly SessionId[];
}

export function Sidebar({
  sessions,
  activeId,
  activeStatus,
  rowStatusFor,
  onSwitch,
  onNew,
  onClose,
  onDelete,
  hiddenShown,
  onToggleHidden,
  onRevealChildren,
}: SidebarProps): ReactElement {
  const nowMs = useNowMs();
  // subagents.md §10.1 item 4: local to this component -- not `AppState`, not a `runtime/`
  // intent. It is a per-viewer display preference over data the store already has, the same
  // category `useNowMs`'s own doc draws the line at ("no `runtime/`-owned timer... out of this
  // task's scope"): showing/hiding child rows changes no request, no subscription, and nothing
  // any other component reads.
  const [showChildren, setShowChildren] = useState(false);
  // gui.md §8 item 8's UI half: which row (if any) is mid the two-step inline delete confirm --
  // ONE id, not a per-row flag, since only one row can be confirming at a time (requesting
  // delete on a second row while a first is still confirming simply moves the confirm, the same
  // "only one modal state" shape a real confirm dialog would have). Local to this component for
  // the identical reason `showChildren` is: a display-only interaction over data the store
  // already has, cleared (never persisted) on a row switching away or disappearing.
  const [confirmDeleteId, setConfirmDeleteId] = useState<SessionId | null>(null);
  const rows = sortSessionsForDisplay(visibleSessions(sessions, showChildren));
  return (
    // ui-product-pass.md U2: the LEDGER column. It sits directly on the page surface with a
    // single 1px right rule -- no fill of its own, so the hairline carries the whole separation
    // -- and it is sized by the SHELL, not by itself: `ui/App.tsx` owns the three-column grid
    // (232px | transcript | 280px) and the two breakpoints, so this component is `h-full w-full`
    // and fits whatever cell it is given, whether that is the grid's own column or the
    // below-720px sheet the shell floats over the page.
    <nav aria-label="sessions" data-testid="sidebar" className="flex h-full w-full min-w-0 flex-col border-r border-rule bg-surface-page">
      {/* The wordmark, in the display face (`--font-display`: Bricolage Grotesque, self-hosted,
          the same face in both themes since U1 -- there is no per-theme display face any more)
          with the house's negative tracking. */}
      <div className="px-4 pt-5 pb-4">
        <span className="font-display text-xl font-semibold tracking-[-0.014em] text-strong">Hephaestus</span>
      </div>
      {/* Bordered control, `--radius-control`. The mockups draw its border at DIFFERENT weights
          per theme -- `--rule-strong` (dark) vs the plain `--rule` hairline (light) -- and no
          semantic token carries that split, so `light-dark()` resolves it against the
          `color-scheme` each theme block in `index.css` already sets (Chromium-only bundle per
          `playwright.config.ts`). Hover is the house rule: fill with the well, take the strong
          rule, `--dur-fast`, plain ease, nothing scales or lifts. NOT the heat primary -- there
          is exactly one heat-filled control on this page and it is Send (the plan's heat rule). */}
      <button
        type="button"
        onClick={onNew}
        className="mx-3 mb-4 rounded-control border border-[color:light-dark(var(--rule),var(--rule-strong))] px-3 py-2 text-center text-[13px] text-body transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:border-rule-strong hover:bg-surface-well"
      >
        + New session
      </button>
      {/* Mono eyebrow over the list: UPPERCASE is reserved for exactly this register.
          subagents.md §10.1 item 4's toggle sits on the SAME row, right-aligned -- a quiet text
          control in `--steel` (an idle affordance: where/what, never heat), not a second button
          competing with "+ New session" above for visual weight. */}
      <div className="flex items-center justify-between gap-2 border-b border-rule px-4 pb-2">
        <span className="font-label text-[10px] tracking-[0.14em] text-body uppercase">Sessions</span>
        <button
          type="button"
          aria-pressed={showChildren}
          data-sidebar-show-children={showChildren ? "true" : "false"}
          onClick={() => {
            // Turning ON asks for the roster first ({@link SidebarProps.onRevealChildren}); the
            // local flag flips either way, so the list the human asked for appears immediately
            // and the fresher rows land when the reply does.
            if (!showChildren) {
              onRevealChildren();
            }
            setShowChildren((v) => !v);
          }}
          className="rounded-chip font-label text-[10px] tracking-[0.05em] text-steel underline-offset-2 uppercase hover:underline"
        >
          {showChildren ? "hide children" : "show children"}
        </button>
      </div>
      {/* Flush ledger rows -- no gap, no padding between them: the divider IS the row border
          (`SidebarRow`), so the column reads as one register rather than a stack of cards. */}
      <ul role="list" className="slim-scroll flex flex-1 flex-col overflow-y-auto">
        {rows.map((summary) => (
          <SidebarRow
            key={summary.id}
            summary={summary}
            active={summary.id === activeId}
            status={summary.id === activeId ? activeStatus : rowStatusFor(summary.id)}
            nowMs={nowMs}
            onSwitch={() => onSwitch(summary.id)}
            onClose={() => onClose(summary.id)}
            confirmingDelete={summary.id === confirmDeleteId}
            onRequestDelete={() => setConfirmDeleteId(summary.id)}
            onCancelDelete={() => setConfirmDeleteId(null)}
            onConfirmDelete={() => {
              setConfirmDeleteId(null);
              onDelete(summary.id);
            }}
          />
        ))}
      </ul>
      {/* The footer's own "show hidden" toggle (gui.md §8 item 8's UI half): the mirror of the
          header's "show children" toggle above, same quiet steel text control, but re-issuing a
          real `session/list` (unlike `showChildren`'s pure client-side filter) since a hidden row
          is simply absent from the wire under the default filter -- `hiddenShown`'s own doc. */}
      <div className="border-t border-rule px-4 py-2">
        <button
          type="button"
          aria-pressed={hiddenShown}
          data-sidebar-show-hidden={hiddenShown ? "true" : "false"}
          onClick={onToggleHidden}
          className="rounded-chip font-label text-[10px] tracking-[0.05em] text-steel underline-offset-2 uppercase hover:underline"
        >
          {hiddenShown ? "hide hidden" : "show hidden"}
        </button>
      </div>
    </nav>
  );
}

/** `ui/App.tsx`'s one wiring helper: turns the store's dispatch API into the callbacks
 * {@link Sidebar} needs, so `App.tsx` itself stays a thin composition -- kept here rather than
 * inlined at the one call site purely so `Sidebar.test.ts` can assert the dispatched shapes
 * directly against a fake `Store`, with no component render at all. */
export function sidebarHandlers(
  store: Store,
): Pick<SidebarProps, "onSwitch" | "onNew" | "onClose" | "onDelete" | "onToggleHidden" | "onRevealChildren"> {
  return {
    onSwitch: (target) => store.dispatch({ type: "switch_session", target }),
    onNew: () => store.dispatch({ type: "new_session" }),
    onClose: (target) => store.dispatch({ type: "close_session", target }),
    onDelete: (target) => store.dispatch({ type: "delete_session", target }),
    onToggleHidden: () => store.dispatch({ type: "toggle_hidden_sessions" }),
    onRevealChildren: () => store.dispatch({ type: "reveal_child_sessions" }),
  };
}
