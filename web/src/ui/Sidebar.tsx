// The always-visible sidebar (web-client-plan.md Task 15; spec §6.2, gui.md §4.4), restyled as
// SESSION CARDS (docs/plans/ui-mac-native-plan.md T4 and D9). Top to bottom: a 44px drag strip
// holding the new-session pill and the sidebar toggle, the project button (which project this tab
// is on, `ui/ProjectButton.tsx`), a search field, the cards in three groups --
// LIVE (working, monitoring or waiting on approval), IDLE, and a collapsed "Settled · N" group of
// closed sessions -- and a footer of icon buttons. What a card says and where it sits is decided in
// `ui/sessionCard.ts` (pure, and tested without a DOM); this file draws it and owns the local state.
// The ledger row this replaced was ported from `crates/tui/src/screens/overlay.rs`'s row formatting
// and sort, member for member; its humane labels (`relative_time`, `cwd_basename`, the seq span) are
// exactly as true in a browser as in a terminal and now live in the card's tooltip.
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
// this task (spec §6.2's own ruling, narrowed rather than reversed). A card shows that status as
// its right-hand label ("Working 5m", "Needs approval", "Monitoring") and, in the live group, sorts
// by it; the same status is on the card's `<li>` as `data-session-status`, which is what the e2e
// suite and Electron's badge read.
import type { ReactElement, ReactNode } from "react";
import { scheduleSessionSearch, type SessionSearch } from "../runtime/store";
import { sanitize } from "../projection/sanitize";
import { useEffect, useState, useSyncExternalStore } from "react";

import type { ChildInfo, SessionStatus, Store } from "../runtime/store";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import {
  ICON_SIZE,
  ICON_STROKE,
  IconAgents,
  IconChevronDown,
  IconClose,
  IconCompose,
  IconConversation,
  IconTrash,
  IconFolder,
  IconFork,
  IconHidden,
  IconSearch,
  IconSettings,
  IconShortcuts,
  IconShown,
  IconSidebar,
  IconSpinner,
} from "./icons";
import { AgentActivity, type AgentActivityProps } from "./AgentActivity";
import { ProjectButton } from "./ProjectButton";
import type { ProjectMenuPoint } from "./ProjectButton";
import type { CardStatus } from "./sessionCard";
import {
  UNTITLED_SESSION_LABEL,
  activeChildCount,
  agentsLabel,
  cardStatusFor,
  cardTooltip,
  childCountFor,
  forkedFromLabel,
  groupSessions,
  monogram,
  quantizeNowMs,
  searchOpensSettled,
  sidebarRowFields,
} from "./sessionCard";

/** No subscription of our own -- `useNowMs` never PUSHES an update; it only reads the clock
 * whenever something ELSE re-renders this tree (a new `stream/event`, a status change, a
 * dispatch). A live-ticking "3m" that advances with no other cause to re-render is a nicety no
 * test asks for, and would need a `runtime/`-owned timer threaded through the store
 * (`scripts/check_boundaries.py`'s `FORBIDDEN_OUTSIDE_RUNTIME` confines `setInterval`/
 * `setTimeout` to `runtime/` unconditionally) -- docs/plans/ui-mac-native-plan.md D9 rules it out,
 * and during a turn every streamed event re-renders this tree anyway. */
function subscribeToNothing(): () => void {
  return () => {};
}

/** The project button's `onRequestMenu` when no handler was given. Never called: the menu only counts
 * as offered WITH a handler (`SidebarProps.projectMenuOffered`), and the popover mode never asks. It
 * exists so the button's one required callback always has an answer. */
function ignoreProjectMenuRequest(): void {}

/** `useSyncExternalStore`'s `getSnapshot`: the clock, rounded down to a 15-second bucket
 * (`sessionCard.ts`'s `NOW_BUCKET_MS` has the provenance). It MUST be quantised: React calls
 * `getSnapshot` more than once per render and requires the same answer each time, and a raw
 * `Date.now()` is a different number on every call -- which made React's dev build throw "Maximum
 * update depth exceeded" on a 60-row render (review A, 2026-10-01). A bucketed value is stable
 * between calls, and 15 seconds is fine for labels that advance by whole minutes. This is also
 * its own server snapshot: React refuses to render the hook to a string without one, and the
 * node-env tests do exactly that. */
function getNowSnapshot(): number {
  return quantizeNowMs(Date.now());
}

/** The clock for ages and "Working Nm" (D9), through `useSyncExternalStore`: the one sanctioned
 * place to read a live external value DURING render (`react-hooks/purity`'s own escape hatch: this
 * is what the hook exists for) -- unlike calling `Date.now()` in the component body directly, or in
 * a bare `useEffect` (which the `react-hooks/set-state-in-effect` rule flags as a synchronous
 * cascading re-render for no external subscription to justify it). Exported for the Settings
 * sheet's remembered approvals (`ui/RememberedApprovals.tsx`), whose rows say how long ago each was
 * remembered in the same spelling as a card's tooltip -- the second reader of the same clock. */
export function useNowMs(): number {
  return useSyncExternalStore(subscribeToNothing, getNowSnapshot, getNowSnapshot);
}

/** Exported, like `ui/ToolCard.tsx`'s own `ToolCard`, purely so `Sidebar.test.ts` can call this
 * hook-free function component directly and walk its returned element tree by hand -- no DOM,
 * no renderer (Global Constraint 13; `ToolCard.test.ts`'s own header doc states the identical
 * reasoning for the identical shape). */
export interface SidebarRowProps {
  readonly child?: ChildInfo | undefined;
  readonly excerpt?: string | undefined;
  readonly currentProject?: boolean;
  readonly summary: SessionSummary;
  readonly active: boolean;
  /** The FULL six-state vocabulary for the active row (`Sidebar`'s own `activeStatus`), or the
   * REDUCED `"working" | "monitoring"` form for any other row this client has data for
   * (`rowStatusFor`) -- `null` for a row with neither (concurrent-turns-plan.md Task 11 widened
   * this from active-only; `Sidebar`'s own call site is what actually picks which of the two this
   * row gets). Rendered as `data-session-status` regardless of which row it is, and as the card's
   * right-hand label while it is `working`, `approval` or `monitoring`. */
  readonly status: SessionStatus | null;
  /** Whether this row's `approval` status is, in words, a QUESTION the model asked
   * (`runtime/reducer.ts`'s `awaitingQuestion`, true only for the active row): the label then reads
   * "Needs your answer". Words only -- `data-session-status` still reads `status`. Absent reads
   * `false`. */
  readonly awaitsQuestion?: boolean;
  readonly nowMs: number;
  /** When this session's current turn started (epoch ms), or `null` -- the card's "Working Nm".
   * `null` renders a bare "Working": see `sessionCard.ts`'s `workingLabel` for why the roster's
   * `updated_at` is not a stand-in. */
  readonly turnSince: number | null;
  /** The card's "N agents" -- zero renders no agents segment. `Sidebar` computes it
   * (`childCountFor`, and for the active row `activeChildCount`). */
  readonly childCount: number;
  /** The wire dialect of the roster profile this session's model names, or `null` when the roster
   * does not know it -- the card's neutral provider monogram, omitted for `null`. */
  readonly dialect: string | null;
  /** "Forked from <source title, or its short id>" for a session that began as a fork
   * (`sessionCard.ts`'s `forkedFromLabel`, the T1c brief), or `null`/absent for any other: the card
   * then draws a small branch icon with this as its tooltip, and says it on the tooltip's fourth line. */
  readonly forkedFrom?: string | null;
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

/** The `ref` of the "cancel" button while a delete is armed: focuses it the moment the confirm
 * strip mounts. Arming swaps "delete" for "confirm"/"cancel", so the button that held focus is
 * unmounted and focus falls to the page; this puts it on "cancel", the safe end of a two-step
 * delete, where Enter backs out and Tab reaches "confirm".
 *
 * It is a module-level FUNCTION, not an inline arrow and not `useRef` + `useEffect`, for two
 * reasons. (1) React calls a callback ref again whenever its identity changes, and `Sidebar`
 * re-renders on every streamed event (`useNowMs`), so an inline ref would pull focus back to
 * "cancel" from "confirm" in the middle of a Tab. This one never changes identity, so React calls it
 * exactly when the strip mounts (with the button) and when it goes (with `null`). (2) `SidebarRow`
 * is a hook-free function component that `Sidebar.test.ts` calls directly; a hook in it would throw
 * outside a render. No timer is involved: the ref fires in the commit, after the button exists. */
export function focusOnMount(element: HTMLElement | null): void {
  element?.focus();
}

const STRIP_BUTTON_CLASS =
  "flex size-8 shrink-0 items-center justify-center rounded-lg text-muted transition-colors hover:bg-surface-field hover:text-strong";

/** A card's hover-revealed actions (close, delete): `opacity-0` until the pointer is on the card
 * (`group-hover`) or the keyboard is on the control itself (`focus-visible`). Playwright treats an
 * opacity-0 element as visible and clickable, so the e2e suite reaches them by name regardless.
 * Each takes the surface it sits over as its own fill, and {@link STATUS_YIELDS_TO_ACTIONS} clears
 * the status label from under them, so they never read as controls laid over half a word. */
const CARD_ACTION_CLASS =
  "flex h-[22px] items-center justify-center rounded-[7px] bg-surface-selected text-[11px] text-muted opacity-0 transition-opacity duration-[var(--dur-fast)] ease-[var(--ease)] group-hover:opacity-100 hover:text-strong focus-visible:opacity-100";

/** The status label's half of the hover swap: the actions sit exactly where the label does, so while
 * they are showing -- the pointer is on the card, or the keyboard is on one of them
 * (`data-card-action`) -- the label steps aside rather than peeking out from behind them. Keyed on a
 * focused ACTION, not on focus within the card: the switch button keeps focus after a click, and a
 * status that vanished from the card you just chose would hide the one fact the card is for. */
const STATUS_YIELDS_TO_ACTIONS =
  " transition-opacity duration-[var(--dur-fast)] ease-[var(--ease)] group-hover:opacity-0 group-has-[[data-card-action]:focus-visible]:opacity-0";

/** The status column's markup, one look per {@link CardStatus} kind -- a plain function rather than
 * a component, so `SidebarRow`'s returned tree still contains these elements and the by-hand
 * walker in `Sidebar.test.ts` can see them. `--live` is something happening right now (the
 * spinner and "Working Nm", "Monitoring"), `--accent` is the thing the human must act on ("Needs
 * approval"); a plain age is structure, so it stays greyscale. A total switch over the kinds.
 *
 * "Needs approval" is set in BODY ink with the accent as a 6px dot in front of it, not in accent
 * ink: the active card is `--surface-selected`, and accent text on it is about 2.7:1 in the light
 * theme (review B2, ui-mac-native-plan.md D11 -- text on a tint or the selected fill is body ink).
 * `--live` text on the same fill stays, at 4.3:1 or better in both themes.
 *
 * `yieldsToActions` is whether the card's close/delete buttons are showing in its place on hover
 * ({@link STATUS_YIELDS_TO_ACTIONS}) -- false while the delete is armed, when they are not rendered. */
function statusNode(status: CardStatus, yieldsToActions: boolean): ReactNode {
  const swap = yieldsToActions ? STATUS_YIELDS_TO_ACTIONS : "";
  switch (status.kind) {
    case "working":
      return (
        <span className={"tnum ml-auto flex shrink-0 items-center gap-1 font-medium text-live" + swap}>
          <IconSpinner size={11} strokeWidth={ICON_STROKE} aria-hidden="true" className="animate-spin motion-reduce:animate-none" />
          {status.label}
        </span>
      );
    case "approval":
      return (
        <span className={"ml-auto flex shrink-0 items-center gap-1.5 font-medium text-body" + swap}>
          <span aria-hidden="true" className="h-[6px] w-[6px] shrink-0 rounded-full bg-accent" />
          {status.label}
        </span>
      );
    case "monitoring":
      return <span className={"ml-auto shrink-0 text-live" + swap}>{status.label}</span>;
    case "age":
      return <span className={"tnum ml-auto shrink-0 text-faint" + swap}>{status.label}</span>;
  }
}

export function SidebarRow({
  child, excerpt,
  currentProject = false,
  summary,
  active,
  status,
  awaitsQuestion = false,
  nowMs,
  turnSince,
  childCount,
  dialect,
  forkedFrom = null,
  onSwitch,
  onClose,
  confirmingDelete,
  onRequestDelete,
  onConfirmDelete,
  onCancelDelete,
}: SidebarRowProps): ReactElement {
  const fields = sidebarRowFields(summary, nowMs);
  const letter = monogram(dialect);
  const withDetails = !currentProject || confirmingDelete || fields.parentShortId !== null || childCount > 0 || forkedFrom !== null;
  // A closed session is settled whatever status this client last saw for it, so its label is its
  // age; `data-session-status` below still reports the status as given.
  const card = cardStatusFor(fields.closed ? null : status, nowMs, turnSince, summary.updated_at, awaitsQuestion);
  // Keep the accessible name distinct from the New session command.
  const label = (
    <span className={"block min-w-0 truncate text-[13px] leading-5 text-strong" + (active ? " font-medium" : "") + (currentProject && card.kind === "age" ? " group-hover:pr-5 group-has-[[data-card-action]:focus-visible]:pr-5" : "")}>
      {child?.description ? sanitize(child.description, "strict").text : fields.title !== null ? (
        fields.title
      ) : (
        <>
          <span aria-hidden="true">{UNTITLED_SESSION_LABEL}</span>
          <span className="sr-only">untitled session</span>
        </>
      )}
    </span>
  );
  return (
    // THE CARD (D9). The `<li>` carries every `data-*` hook the e2e suite and Electron read
    // (`data-session-row`/`-active`/`-status`/`-parent`) and nothing visual; the `<div>` inside is
    // the card itself. The active card is `--surface-selected`, a hovered one the same at 60%, and
    // nothing else is filled.
    //
    // concurrent-turns-plan.md Task 11: `data-session-status` is not gated on `active` -- `status`
    // itself already carries the right vocabulary for this row (`Sidebar`'s own call site below
    // passes the FULL status for the active row and the REDUCED `sessionStatusFor` result for every
    // other), so a row this client genuinely has no live data for is `null` here regardless of
    // which row it is, and one it does have data for shows it regardless of which row it is.
    //
    // subagents.md §10.1 item 4: a child row (only ever rendered when the footer's show-children
    // toggle is on -- `Sidebar`'s own filter) carries `data-session-parent`, and names its parent in
    // words on its third line.
    <li
      role="listitem"
      data-session-row={summary.id}
      data-current-project={currentProject || undefined}
      data-session-active={active ? "true" : "false"}
      data-session-status={status !== null ? status : undefined}
      data-session-parent={fields.parentShortId ?? undefined}
      data-session-model={fields.model}
    >
      <div
        className={
          "group relative rounded-control transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] " +
          (active ? "bg-surface-selected" : "hover:bg-surface-selected/60") +
          // gui.md §8 item 8's UI half: a hidden row (only ever present at all when the footer's
          // "show hidden" toggle is on -- `session/list`'s own default excludes them) is DIMMED,
          // never removed from the DOM entirely -- the reduced opacity is the "hidden" signal at a
          // glance, the chip on the first line is the same fact in words.
          (summary.hidden ? " opacity-60" : "")
        }
      >
        {/* THE SWITCH BUTTON -- the first `<button>` in the card, and the card's whole clickable
            body: the padding is ITS padding, not the wrapper's, so a click anywhere on the card
            lands on it (`sessions.spec.ts` and `coverage.spec.ts` click `button.first()` of a
            row). All the card's text is inside it, so a screen reader hears the title, the
            project and the status as one control. The tooltip carries what the old ledger line
            printed: seq range, turns, age, model and the full cwd.
            `aria-current` rather than `aria-pressed`: this is "the current item in a set", not a
            toggle. */}
        <button
          type="button"
          onClick={onSwitch}
          aria-current={active ? "true" : undefined}
          title={cardTooltip(fields, forkedFrom)}
          className="block w-full min-w-0 rounded-control px-3 py-2 text-left"
        >
          <span className="flex min-w-0 items-center gap-2 text-[11px] leading-5">
            {currentProject ? (
              <IconConversation size={15} aria-hidden="true" strokeWidth={ICON_STROKE} className={active ? "shrink-0 text-accent" : "shrink-0 text-muted"} />
            ) : (
              <IconFolder size={15} aria-hidden="true" strokeWidth={ICON_STROKE} className="shrink-0 text-muted" />
            )}
            {currentProject ? <span className="sr-only">{fields.cwd}</span> : <span className="min-w-0 truncate text-muted">{fields.cwd}</span>}
            {/* The e2e suite finds a closed card by the literal text "(closed)"
                (`li:has-text('(closed)')`); on screen the Settled group already says it. */}
            {fields.closed ? <span className="sr-only">(closed)</span> : null}
            {/* gui.md §8 item 8's UI half: the "hidden" chip the footer toggle's own doc promises --
                `session/delete`'s effect in words, VISIBLE (`session-delete.spec.ts` asserts it). */}
            {summary.hidden ? (
              <span data-session-hidden-tag="true" className="shrink-0 rounded-chip bg-surface-field px-1 text-[10px] leading-[14px] text-muted">
                hidden
              </span>
            ) : null}
            {currentProject ? label : null}
            {statusNode(card, !confirmingDelete)}
          </span>
          {!currentProject ? label : null}
          {excerpt && <span data-search-excerpt className="mt-1 line-clamp-3 break-words text-[11px] leading-4 text-muted">{sanitize(excerpt, "strict").text}</span>}
          {withDetails && <span className="mt-[3px] flex h-[16px] items-center gap-2 text-[11px] leading-[14px] text-faint">
            {confirmingDelete ? null : (
              <>
                {child && <span className="shrink-0 capitalize text-muted" data-agent-task-status={child.status}>{child.status}</span>}
                {fields.parentShortId !== null ? <span className="min-w-0 truncate">{`child of ${fields.parentShortId}`}</span> : null}
                {childCount > 0 ? (
                  <span data-session-agents={childCount} className="flex shrink-0 items-center gap-1">
                    <IconAgents size={12} strokeWidth={ICON_STROKE} aria-hidden="true" />
                    {agentsLabel(childCount)}
                  </span>
                ) : null}
                {/* A fork's branch icon (the T1c brief): "Forked from <source title, or its short
                    id>" on hover, `data-session-forked` naming the source session for a test. Decorative
                    for assistive tech -- the same words are the card's tooltip, so they reach a screen
                    reader as the button's description -- and out of the accessible NAME, so a source
                    whose title happened to read "new session" could not make that lookup ambiguous. */}
                {forkedFrom !== null && summary.forked_from !== null ? (
                  <span
                    aria-hidden="true"
                    title={forkedFrom}
                    data-session-forked={summary.forked_from.session}
                    className="flex shrink-0 items-center"
                  >
                    <IconFork size={12} strokeWidth={ICON_STROKE} />
                  </span>
                ) : null}
                {/* A neutral letter, not a brand logo (D9); decorative, so out of the accessible
                    name -- the dialect is in the `title` for a pointer. A 16px circle on the
                    stronger hairline, 10px semibold: at the 14px/9px/`--rule` it first shipped
                    with, it was nearly invisible. The composer's model chip draws the same glyph
                    (`ui/ModelChip.tsx`), so the two read as one. */}
                {letter !== null ? (
                  <span
                    aria-hidden="true"
                    title={dialect ?? undefined}
                    data-session-provider={dialect ?? undefined}
                    className="ml-auto flex h-[16px] w-[16px] shrink-0 items-center justify-center rounded-full border border-rule-strong text-[10px] leading-none font-semibold text-muted"
                  >
                    {letter}
                  </span>
                ) : null}
              </>
            )}
          </span>}
        </button>
        {/* The card's secondary actions. ABSOLUTELY positioned, not flex siblings: an invisible
            (`opacity-0`) control still occupies its track in the layout, and these would steal the
            width the status label needs. Out of flow they cost the card nothing until a pointer or
            the keyboard reveals them, and each takes a fill so it never sits transparently over the
            text underneath. They come AFTER the switch button in the DOM, so Tab reaches the card
            first and `button.first()` is always the switch.
            Close stays open-session-only (a closed row has nothing left to close). Delete (gui.md
            §8 item 8's UI half, landed 2026-09-19) is available for an OPEN OR a CLOSED row --
            gui.md §7.4's own ruling: hiding a closed session is the common case -- via a two-step
            INLINE confirm, never the browser's own `confirm()` (this row's own `confirmingDelete`
            doc has why): one click swaps "delete" for "confirm"/"cancel" in place, so hiding a
            session always takes two deliberate clicks, and focus lands on "cancel"
            ({@link focusOnMount}) instead of falling to the page when "delete" unmounts. There is
            no trash icon in `ui/icons.ts`, so delete stays the word the old row used. */}
        {confirmingDelete ? (
          <div className="absolute right-[12px] bottom-[6px] flex items-center gap-1">
            <button
              type="button"
              data-session-delete-confirm={summary.id}
              aria-label={`confirm delete session ${fields.shortId}`}
              onClick={onConfirmDelete}
              className="flex h-[18px] items-center rounded-[7px] bg-surface-field px-2 text-[11px] font-medium text-strong hover:bg-surface-page"
            >
              confirm
            </button>
            <button
              type="button"
              data-session-delete-cancel={summary.id}
              aria-label={`cancel delete session ${fields.shortId}`}
              ref={focusOnMount}
              onClick={onCancelDelete}
              className="flex h-[18px] items-center rounded-[7px] px-2 text-[11px] text-muted hover:text-strong"
            >
              cancel
            </button>
          </div>
        ) : (
          <div className="absolute top-2 right-2 flex items-center gap-[2px] rounded-lg group-hover:bg-surface-selected">
            {!fields.closed ? (
              <button
                type="button"
                data-card-action="close"
                aria-label={`close session ${fields.shortId}`}
                title="Close session"
                onClick={onClose}
                className={CARD_ACTION_CLASS + " w-[22px]"}
              >
                <IconClose size={12} strokeWidth={ICON_STROKE} aria-hidden="true" />
              </button>
            ) : null}
            <button
              type="button"
              data-card-action="delete"
              data-session-delete={summary.id}
              aria-label={`delete session ${fields.shortId}`}
              title="Delete session"
              onClick={onRequestDelete}
              className={CARD_ACTION_CLASS + " w-[22px] hover:text-danger"}
            >
              <IconTrash size={13} strokeWidth={ICON_STROKE} aria-hidden="true" />
            </button>
          </div>
        )}
      </div>
    </li>
  );
}

export interface SidebarProps {
  readonly agents?: AgentActivityProps;
  readonly search?: SessionSearch | null;
  readonly onSearch?: ((query: string) => void) | undefined;
  readonly sessions: readonly SessionSummary[];
  readonly activeId: SessionId | null;
  /** Precomputed by `ui/App.tsx` (`sessionStatus(state)`) -- `null` before any session is
   * active (the honest-empty entry states). Applies ONLY to `activeId`'s own row -- every other
   * row reads {@link rowStatusFor} instead (concurrent-turns-plan.md Task 11's roster, this
   * file's own header doc). */
  readonly activeStatus: SessionStatus | null;
  /** Whether the active row's `approval` status is, in words, a question (`runtime/reducer.ts`'s
   * `awaitingQuestion`, computed by `ui/App.tsx`): its card then reads "Needs your answer". Applies
   * ONLY to `activeId`'s own row, like {@link activeStatus}; absent reads `false`. */
  readonly activeAwaitsQuestion?: boolean;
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
  // The six props below arrived with the macOS-native restyle's T3 (docs/plans/ui-mac-native-plan.md),
  // threaded through `ui/App.tsx` AHEAD of this restyle so it never had to touch the shell. All are
  // OPTIONAL: an absent one drops the control that needs it (the toggle, the two footer buttons) or
  // reads as "not known" (the card's turn start, the monogram, the transcript's child ids).
  /** Hides/shows the sidebar -- what the top strip's own toggle calls, rendered only when this is
   * given. `ui/App.tsx` owns the layout preference (`panelPreference`): at a wide width it
   * collapses/restores the column, below the breakpoint it closes/opens the sheet. The header's
   * "show sessions" button calls the very same handler. */
  readonly onToggleSidebar?: () => void;
  /** Opens the Settings panel (`ui/App.tsx`'s `activePanel`) -- the footer's gear icon, rendered
   * only when this is given. */
  readonly onOpenSettings?: () => void;
  /** Opens the keyboard-shortcuts panel (`activePanel` `"help"`) -- the footer's keyboard icon,
   * rendered only when this is given. */
  readonly onOpenShortcuts?: () => void;
  /** When the given session's current turn started (epoch ms, from `AppState.turnBySession`'s
   * `since`), or `null` -- not running, or a session this client has never subscribed to. The
   * card's "Working Nm" reads it, at render time through {@link useNowMs} (D9: no runtime tick).
   * When it is `null` the card reads a bare "Working" and the roster's `updated_at` is NOT a
   * stand-in -- at the moment it is `null` for a working session (the acceptance gap, before
   * `turn_started` arrives) `updated_at` is the PREVIOUS turn's last event, and a duration built
   * from it would be invented (`sessionCard.ts`'s `workingLabel`). */
  readonly turnSinceFor?: (id: SessionId) => number | null;
  /** The wire dialect (`"openai"` / `"anthropic"`) of the roster profile the given model name
   * selects, or `null` when the roster does not know it -- the card's neutral provider monogram.
   * Matched by `ModelProfileView.name`, which is what `SessionSummary.model` reads back. */
  readonly dialectFor?: (model: string) => string | null;
  /** The distinct child-session ids of the `task` cards in the ACTIVE transcript. The active
   * card's "N agents" count is the larger of this length and the roster's own count of rows whose
   * `parent` is the active session, because the roster can lag a `task` call mid-turn. */
  readonly activeChildIds?: readonly SessionId[];
  readonly childInfo?: ReadonlyMap<SessionId, ChildInfo>;
  // The three props below are the project button's (`ui/ProjectButton.tsx`; web-client.md §6.2,
  // electron-shell.md §5.2 amended 2026-10-04). All OPTIONAL: with no `workspace` the button is
  // simply not drawn.
  /** The project folder this tab is on -- `AppState.connected.workspace`, the daemon's canonical cwd
   * from `initialize` -- or `null` before the handshake. The button names it; `null`, an empty
   * string and an absent prop all draw no button. */
  readonly workspace?: string | null | undefined;
  /** Whether the Mac app offered its native project menu for this launch (the launch fragment's
   * `&project-menu=1`, `runtime/secret.ts`'s `projectMenuOffered`). It only counts together with
   * {@link onRequestProjectMenu}: offered but with no handler to ask, a click would do nothing, so
   * the button falls back to the in-page popover a plain browser gets. */
  readonly projectMenuOffered?: boolean | undefined;
  /** Asks the Mac app for its native project menu, anchored at the button's bottom-left corner in
   * CSS pixels (`runtime/projectMenu.ts`'s `requestProjectMenu`). Called only when the menu is
   * offered; the page sends nothing else and gets nothing back. */
  readonly onRequestProjectMenu?: ((point: ProjectMenuPoint) => void) | undefined;
}

/** The footer's icon buttons: 28px, muted, filling on hover; a toggle that is ON takes the
 * selected fill and the strong ink, so the state reads without the pointer on it. */
function footerButtonClass(pressed: boolean): string {
  return (
    "flex h-[28px] w-[28px] shrink-0 items-center justify-center rounded-[7px] transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] " +
    (pressed ? "bg-surface-selected text-strong" : "text-muted hover:bg-surface-selected hover:text-strong")
  );
}

export function Sidebar({
  agents, search, onSearch,
  sessions,
  activeId,
  activeStatus,
  activeAwaitsQuestion = false,
  rowStatusFor,
  onSwitch,
  onNew,
  onClose,
  onDelete,
  hiddenShown,
  onToggleHidden,
  onRevealChildren,
  onToggleSidebar,
  onOpenSettings,
  onOpenShortcuts,
  turnSinceFor,
  dialectFor,
  activeChildIds, childInfo,
  workspace,
  projectMenuOffered,
  onRequestProjectMenu,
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
  // Titles and project names filter immediately. Saved prompt and path matches follow.
  const [query, setQuery] = useState("");
  // Whether the HUMAN (or a close) has opened the Settled group. The group is also forced open
  // while a search has settled matches (`settledForcedOpen` below), which is derived, not stored:
  // clearing the search puts it back to what this says.
  const [settledToggled, setSettledToggled] = useState(false);

  // The one place that knows which row is the active one: it has the FULL status vocabulary, every
  // other row only `working | monitoring` (`rowStatusFor`).
  const statusFor = (id: SessionId): SessionStatus | null => (id === activeId ? activeStatus : rowStatusFor(id));
  const term = query.trim();
  useEffect(() => {
    if (!onSearch) return;
    return scheduleSessionSearch(term, onSearch);
  }, [term, sessions, onSearch]);
  const result = term && search?.query === term ? search : null;
  const loading = !!onSearch && !!term && (!result || !!result.pending);
  const excerpts = new Map(result?.matches.map(([id, kind, text]) =>
    [id, `${kind === "path" ? "File" : "Prompt"} · ${text}`]));
  const matches = groupSessions(sessions, statusFor, query, showChildren, new Set(excerpts.keys()));
  const delegated = showChildren ? [...matches.live, ...matches.idle, ...matches.settled].filter((s) => s.parent !== null) : [];
  const parent = (s: SessionSummary) => s.parent === null;
  const groups = showChildren ? { live: matches.live.filter(parent), idle: matches.idle.filter(parent),
    settled: matches.settled.filter(parent) } : matches;
  const settledForcedOpen = searchOpensSettled(query, groups.settled.length);
  const settledOpen = settledToggled || settledForcedOpen;
  const searching = query.trim() !== "";
  const noMatches = searching && delegated.length === 0 && !loading && !result?.failed && groups.live.length + groups.idle.length + groups.settled.length === 0;

  /** One card. Not a component, so the closure over this render's `groups`/state stays plain. */
  const renderCard = (summary: SessionSummary): ReactElement => {
    const isActive = summary.id === activeId;
    const listCount = childCountFor(sessions, summary.id);
    return (
      <SidebarRow
        key={summary.id}
        excerpt={excerpts.get(summary.id)}
        child={childInfo?.get(summary.id)}
        currentProject={workspace === summary.cwd}
        summary={summary}
        active={isActive}
        status={statusFor(summary.id)}
        awaitsQuestion={isActive && activeAwaitsQuestion}
        nowMs={nowMs}
        turnSince={turnSinceFor?.(summary.id) ?? null}
        childCount={isActive ? activeChildCount(listCount, activeChildIds ?? []) : listCount}
        dialect={dialectFor?.(summary.model) ?? null}
        forkedFrom={forkedFromLabel(summary, sessions)}
        onSwitch={() => onSwitch(summary.id)}
        onClose={() => {
          // D9: closing from this sidebar opens the Settled group, so the card the human just
          // closed is where they can see it land (`session-delete.spec.ts` clicks it there).
          setSettledToggled(true);
          onClose(summary.id);
        }}
        confirmingDelete={summary.id === confirmDeleteId}
        onRequestDelete={() => setConfirmDeleteId(summary.id)}
        onCancelDelete={() => setConfirmDeleteId(null)}
        onConfirmDelete={() => {
          setConfirmDeleteId(null);
          onDelete(summary.id);
        }}
      />
    );
  };

  return (
    <nav aria-label="sessions" data-testid="sidebar" className="flex h-full w-full min-h-0 min-w-0 flex-col bg-surface-sidebar">
      {/* THE TOP STRIP: 44px, the window's drag area (the buttons inside stay clickable through
          `index.css`'s base `no-drag` rule). Under Electron's hidden-inset title bar the traffic
          lights sit at this strip's LEFT, so its left padding is the Window Controls Overlay
          variable, `env(titlebar-area-x)` -- `0px` in a browser, where `max(10px, …)` is the plain
          10px gutter. The strip only reads a CSS variable and never asks which host it is in; the
          one control in this sidebar that looks at how the page was launched is the project button
          just below it, and that reads only the launch flag, never the host (electron-shell.md
          §5.2, amended 2026-10-04). */}
      <div
        className="drag-region flex h-[44px] shrink-0 items-center justify-end gap-1 px-[10px]"
        style={{ paddingLeft: "max(10px, env(titlebar-area-x, 0px))" }}
      >
        {onToggleSidebar !== undefined ? (
          <button type="button" aria-label="hide sessions" title="Hide sessions" onClick={onToggleSidebar} className={STRIP_BUTTON_CLASS}>
            <IconSidebar size={18} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
        ) : null}
        <button type="button" aria-label="new session" title="New session" onClick={onNew} className={STRIP_BUTTON_CLASS}>
          <IconCompose size={18} strokeWidth={ICON_STROKE} aria-hidden="true" />
        </button>
      </div>
      {/* THE PROJECT BUTTON: which project this tab is on. It sits below the strip, so it is not
          part of the drag region, and outside every list, so it is not a card -- the one-`<li>`-
          per-card count the e2e suite reads is untouched. Nothing is drawn until there is a
          `workspace` to name. The native menu counts as offered only with a handler to ask for it
          (`SidebarProps.projectMenuOffered`); otherwise a click opens the in-page popover. */}
      <ProjectButton
        workspace={workspace ?? null}
        menuOffered={projectMenuOffered === true && onRequestProjectMenu !== undefined}
        onRequestMenu={onRequestProjectMenu ?? ignoreProjectMenuRequest}
      />
      {/* SEARCH. A `<label>` so a click on the magnifier focuses the field; the ring is on the
          wrapper (`focus-within`), the input's own outline is off so it does not draw a second
          one inside the rounded field. No autofocus -- the composer owns that. Escape clears a
          non-empty query and stops there; with nothing left to clear it is the shell's, and closes
          the sidebar sheet. `ui/App.tsx`'s Escape listener sits on `window` in the CAPTURE phase, so
          it runs BEFORE this handler; it yields while the field has text in it
          (`isFilledFieldInOverlay`), which is what lets the query clear first, and takes the next
          Escape once the field is empty.

          It stays usable while an approval is pending. `ui/ApprovalTakeover.tsx` answers on bare
          `a`, `A`, `d` and Escape from a document-level capture-phase listener, but it leaves a
          key typed into a text field to that field (`isEditableTarget`), so searching during an
          approval can no longer grant a permission by accident. This input used to be `disabled`
          for exactly that reason. */}
      <label className="mx-3 mb-6 flex h-8 shrink-0 items-center gap-2 rounded-[9px] bg-surface-field px-2.5 focus-within:ring-2 focus-within:ring-accent/40">
        <IconSearch size={15} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-faint" />
        <input
          type="search"
          aria-label="search sessions"
          placeholder="Search sessions and files"
          maxLength={128}
          value={query}
          autoComplete="off"
          spellCheck={false}
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Escape" && query !== "") {
              event.preventDefault();
              event.stopPropagation();
              setQuery("");
            }
          }}
          className="min-w-0 flex-1 bg-transparent text-[13px] text-body outline-none placeholder:text-faint"
        />
      </label>
      {searching && <p role="status" className="mx-4 mb-2 text-[11px] text-muted">
        {!onSearch || result?.failed ? "Prompt and file search unavailable" : loading ? "Searching prompts and files…" : "Titles, projects, prompts and changed paths"}
      </p>}
      {/* THE CARDS. One scrolling column holding up to three lists, never one `<ul>` with a divider
          and a button inside it: a list may only contain `<li>`, and the e2e suite counts
          `sidebar.locator("li")` -- exactly ONE per card, so the divider, the Settled row and the
          empty-search line below are not list items. The lists come in DOM order live -> idle ->
          settled, so `li.first()` is the first card on screen. Cards are flush; the hover and
          selected fills carry the separation. */}
      {showChildren && (
        <section aria-label="Agents" data-agents-panel className="mx-[10px] mb-3 flex max-h-[46%] min-h-0 shrink-0 flex-col border-b border-rule pb-2">
          <div className="flex items-center justify-between px-3 pb-1">
            <h2 className="text-[12px] font-medium text-muted">Agents</h2>
            <button type="button" aria-label="Hide agents" className="rounded-md p-1 text-muted hover:bg-surface-selected"
              onClick={() => setShowChildren(false)}><IconClose size={13} aria-hidden="true" /></button>
          </div>
          <div className="slim-scroll min-h-0 overflow-y-auto">
            {agents && !searching && <AgentActivity key={String(hiddenShown)} {...agents} delegated={delegated.length > 0} />}
            {delegated.length > 0 && (
              <>
                <h3 className="px-3 pt-2 pb-1 text-[11px] font-medium text-muted">Delegated tasks</h3>
                <ul role="list" aria-label="Delegated tasks">{delegated.map(renderCard)}</ul>
              </>
            )}
            {searching && !delegated.length && <p className="px-3 py-1 text-[12px] text-muted">Clear search to see teams.</p>}
          </div>
        </section>
      )}
      <h2 className="mx-[22px] mb-2 text-[12px] font-medium text-muted">Sessions</h2>
      <div className="slim-scroll flex min-h-0 flex-1 flex-col overflow-y-auto px-[10px]">
        {groups.live.length > 0 ? (
          <ul role="list" aria-label="live sessions" className="flex flex-col">
            {groups.live.map(renderCard)}
          </ul>
        ) : null}
        {groups.live.length > 0 && groups.idle.length > 0 ? <hr className="mx-[10px] my-[6px] border-t border-rule" /> : null}
        {groups.idle.length > 0 ? (
          <ul role="list" aria-label="open sessions" className="flex flex-col">
            {groups.idle.map(renderCard)}
          </ul>
        ) : null}
        {noMatches ? <p className="px-[12px] py-[8px] text-[11px] text-faint">No sessions match</p> : null}
        {/* SETTLED · N. Absent when there is nothing closed (or nothing closed matches the
            search). `mt-auto` seats it at the bottom of the column when the cards are few, like the
            reference, and lets it follow the cards when they fill the column -- except during a
            search, where the matches belong up under the field, not stranded at the far end of an
            empty column. Closed cards render BELOW the row while it is open, and not at all while
            it is collapsed. */}
        {groups.settled.length > 0 ? (
          <div className={searching ? undefined : "mt-auto"}>
            <div className="px-[10px] pt-[6px]">
              <button
                type="button"
                aria-expanded={settledOpen}
                // A search that has settled matches holds the group open, so a click would change
                // nothing the human could see -- it is ignored rather than banked as a hidden
                // preference that would surprise them when the search is cleared.
                onClick={() => {
                  if (!settledForcedOpen) {
                    setSettledToggled((open) => !open);
                  }
                }}
                className="flex w-full items-center gap-2 py-[2px] text-[11px] leading-[14px] text-muted hover:text-body"
              >
                <span className="shrink-0">{`Settled · ${groups.settled.length}`}</span>
                <span aria-hidden="true" className="h-px flex-1 bg-rule" />
                <IconChevronDown
                  size={12}
                  strokeWidth={ICON_STROKE}
                  aria-hidden="true"
                  className={"shrink-0 transition-transform duration-[var(--dur-fast)] ease-[var(--ease)]" + (settledOpen ? " rotate-180" : "")}
                />
              </button>
            </div>
            {settledOpen ? (
              <ul role="list" aria-label="settled sessions" className="mt-[6px] flex flex-col">
                {groups.settled.map(renderCard)}
              </ul>
            ) : null}
          </div>
        ) : null}
      </div>
      {/* Agents opens both kinds of agent work. The eye independently
          controls whether hidden conversations and their runs are included. */}
      <div className="mx-2 flex h-14 shrink-0 items-center gap-0.5">
        {onOpenSettings !== undefined ? (
          <button type="button" aria-label="settings" title="Settings" onClick={onOpenSettings} className="flex h-8 items-center gap-2 rounded-lg px-2 font-medium text-body hover:bg-surface-field">
            <IconSettings size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
            Settings
          </button>
        ) : null}
        {onOpenShortcuts !== undefined ? (
          <button type="button" aria-label="keyboard shortcuts" title="Keyboard shortcuts" onClick={onOpenShortcuts} className={footerButtonClass(false)}>
            <IconShortcuts size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
        ) : null}
        <div className="ml-auto flex items-center gap-0.5">
          <button
            type="button"
            aria-label="Agents"
            aria-pressed={showChildren}
            title={showChildren ? "Hide agents" : "Show teams and delegated tasks"}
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
            className={footerButtonClass(showChildren) + " !w-auto gap-1 px-1.5 text-[12px] font-medium"}
          >
            <IconAgents size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
            Agents
          </button>
          {/* The glyph shows the STATE: an open eye while hidden sessions are listed. This one
              re-issues a real `session/list` (unlike `showChildren`'s pure client-side filter) since a
              hidden row is simply absent from the wire under the default filter -- `hiddenShown`'s
              own doc. */}
          <button
            type="button"
            aria-label="show hidden"
            aria-pressed={hiddenShown}
            title={hiddenShown ? "Hide hidden sessions" : "Show hidden sessions"}
            data-sidebar-show-hidden={hiddenShown ? "true" : "false"}
            onClick={onToggleHidden}
            className={footerButtonClass(hiddenShown)}
          >
            {hiddenShown ? (
              <IconShown size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
            ) : (
              <IconHidden size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
            )}
          </button>
        </div>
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
