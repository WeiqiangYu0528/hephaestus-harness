// The status bar (web-client-plan.md Task 15; spec §6.2, §6.4): the five-state vocabulary
// rendered for the ACTIVE session, plus the buttons that replace `/status` and `/help` (spec
// §6.4's own table: both "become UI").
//
// ui-product-pass.md U2 makes this bar the SHELL's control strip as well. `/sessions` still
// "becomes the sidebar" rather than a command -- but the sidebar is only ALWAYS-visible above
// 720px now (the plan's Layout section turns it into a sheet below that), so this bar carries
// the sheet's opener at exactly the widths where the column is not there, and nothing at the
// widths where it is. The bench toggle sits at the trailing edge on every width, because
// collapsing the right-hand column is a preference, not only a narrow-window necessity.
//
// Neither toggle owns any state: `ui/App.tsx` holds the shell's own layout preference and the
// breakpoint it is read against, exactly as it already holds `activePanel`. This component is
// props in, callbacks out.
//
// observability-plan.md Task 6 (observability.md §4.1): the two-item `Transcript`/`Trace` view
// tablist joins the same "props in, callbacks out" discipline -- `ui/App.tsx` holds `view`
// beside `activePanel` and stamps `data-view` from it; this file owns only the tablist's own
// markup and its keyboard model (`nextTraceView`, directly testable with no DOM, Global
// Constraint 13).
import type { KeyboardEvent, ReactElement } from "react";

import type { SessionStatus } from "../runtime/store";

/** PROVENANCE: NONE -- a closed vocabulary (observability.md §4.1's own two-item table), not a
 * measured value; there is nothing to measure. Owned here, not in `ui/App.tsx`, because this is
 * the one component whose entire job is letting a human choose between them; `App.tsx` imports
 * the type rather than inventing a second one. */
export const TRACE_VIEWS = ["transcript", "trace"] as const;
export type TraceView = (typeof TRACE_VIEWS)[number];

/** PROVENANCE: NONE -- documentation content, not a tuned value (the same footing
 * `SESSION_STATUS_LABEL` above already stands on). */
const VIEW_TAB_LABEL: { readonly [K in TraceView]: string } = {
  transcript: "Transcript",
  trace: "Trace",
};

/** WAI-ARIA APG's tablist "automatic activation" pattern, applied to this two-item strip:
 * ArrowLeft/ArrowRight move focus AND selection together in one keystroke -- no separate
 * Enter/Space, the same model deepseek's own tab strip uses (observability.md §4.1's own
 * citation). `null` for any other key, so the caller's own handler leaves it unhandled (a Tab
 * keypress, for instance, must fall through to the browser's ordinary focus order). Pure and
 * directly testable with no DOM at all (Global Constraint 13) -- this IS the tab strip's own
 * "keyboard model," Task 6's own "Tests first" item. */
export function nextTraceView(current: TraceView, key: string): TraceView | null {
  if (key !== "ArrowLeft" && key !== "ArrowRight") {
    return null;
  }
  const currentIndex = TRACE_VIEWS.indexOf(current);
  const delta = key === "ArrowRight" ? 1 : -1;
  const nextIndex = (currentIndex + delta + TRACE_VIEWS.length) % TRACE_VIEWS.length;
  return TRACE_VIEWS[nextIndex] ?? current;
}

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
  // concurrent-turns-plan.md Task 10 (concurrent-turns.md §9.1 item 2): t3code's sixth state,
  // restored -- "a still-open detached child, no turn of this session's own running."
  monitoring: "monitoring",
  ready: "ready",
};

/** Each status renders as a mono uppercase PILL -- tint fill, full-strength border, matching ink
 * -- in one of the three semantic registers. ui-product-pass.md U2 names the two accent rows by
 * their real token (`--heat`) rather than through the `--accent` alias, because they are exactly
 * what the plan's heat rule licenses: `working` IS something happening, and `approval` IS the one
 * thing the human must do. `ready` and `input` ride the good register ("needs input" is "ready
 * for you"); `failed` rides bad. A total record, so a sixth `SessionStatus` variant is a compile
 * error here, not a silently unstyled pill. Not exported: presentation classes, not vocabulary. */
const STATUS_PILL_CLASS: { readonly [K in SessionStatus]: string } = {
  approval: "border-heat bg-tint-heat text-heat",
  input: "border-good bg-tint-good text-good",
  working: "border-heat bg-tint-heat text-heat",
  failed: "border-bad bg-tint-bad text-bad",
  // Neutral, not heat: `reducer.ts`'s `SESSION_STATUS_COLOR` makes the identical call for the
  // identical reason (its own comment, quoted there) -- a quietly running background child is
  // not a fact that needs the human's attention the way `working`/`approval` are.
  monitoring: "border-rule bg-surface-card text-body",
  ready: "border-good bg-tint-good text-good",
};

/** The shell's own micro-control register: mono, uppercase, `--text-body` ink on the page
 * surface, filling with the well on hover. `--text-muted` is deliberately NOT used at this size
 * -- U3's contrast finding is that light "workbench daylight" renders `--text-muted` on
 * `--surface-page` at about 4.0:1, under AA for 11-12px text, and the palette is binding, so the
 * fix is where the muted ink is spent rather than the token. Declared once here because six
 * controls on this bar share it. */
const BAR_CONTROL =
  "rounded-control px-2 py-1 font-label text-[11px] tracking-[0.05em] text-body uppercase transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-well hover:text-strong";

/** The tablist itself: `role="tablist"` wrapping two `role="tab"` buttons, `aria-selected`
 * naming the active one and a roving `tabIndex` (0 on the selected tab, -1 on the other) so Tab
 * moves focus INTO the strip once, and the arrow keys own movement within it -- the standard
 * APG roving-tabindex shape. Selection follows the arrow key immediately ({@link nextTraceView}
 * above); focus follows selection to the newly active tab's own button, read back off the
 * tablist's own subtree by its `data-view-tab` hook rather than a ref per tab (two fixed tabs,
 * not a dynamic list, so a plain query is simpler than wiring up a ref for each). */
function ViewTabs({ view, onSelectView }: { readonly view: TraceView; readonly onSelectView: (view: TraceView) => void }): ReactElement {
  function handleKeyDown(event: KeyboardEvent<HTMLDivElement>): void {
    const next = nextTraceView(view, event.key);
    if (next === null) {
      return;
    }
    event.preventDefault();
    onSelectView(next);
    event.currentTarget.querySelector<HTMLButtonElement>(`[data-view-tab="${next}"]`)?.focus();
  }

  return (
    <div role="tablist" aria-label="view" onKeyDown={handleKeyDown} className="flex shrink-0 items-center gap-1">
      {TRACE_VIEWS.map((candidate) => (
        <button
          key={candidate}
          type="button"
          role="tab"
          data-view-tab={candidate}
          aria-selected={view === candidate}
          tabIndex={view === candidate ? 0 : -1}
          onClick={() => onSelectView(candidate)}
          className={BAR_CONTROL + (view === candidate ? " bg-surface-well text-strong" : "")}
        >
          {VIEW_TAB_LABEL[candidate]}
        </button>
      ))}
    </div>
  );
}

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
  /** ui-product-pass.md U2 (Layout: "below 1100px the bench collapses into a toggle"): the
   * bench's own show/hide, owned by the SHELL because the shell owns the grid the toggle
   * re-flows (`ui/BenchPanel.tsx`'s own closing doc says exactly this). Rendered on every width,
   * not only the narrow one -- a person with a wide window is equally entitled to give the
   * transcript the whole page. */
  readonly benchOpen: boolean;
  readonly onToggleBench: () => void;
  /** ui-product-pass.md U2 (Layout: "below 720px the sidebar becomes a sheet"): the sheet's own
   * opener. `undefined` at widths where the sidebar is a permanent column and there is nothing
   * to open -- `ui/App.tsx` is the one place that knows which regime the window is in, exactly
   * as it is the one place that narrows `models`/`diffContext` for other components. */
  readonly onOpenSessions?: (() => void) | undefined;
  /** observability.md §4.1: the shell's own middle-column view (`ui/App.tsx` holds it beside
   * `activePanel`). */
  readonly view: TraceView;
  readonly onSelectView: (view: TraceView) => void;
}

export function StatusBar({
  status,
  sessionName = null,
  onOpenStatus,
  onOpenHelp,
  onOpenSettings,
  benchOpen,
  onToggleBench,
  onOpenSessions,
  view,
  onSelectView,
}: StatusBarProps): ReactElement {
  return (
    // The header bar sits on the page surface under a single 1px rule; the status DOT is gone --
    // the pill itself carries the state, in the tint/border/ink register `STATUS_PILL_CLASS`
    // maps. `data-session-status` is unchanged for Playwright.
    //
    // ui-product-pass.md U2: this bar is also the SHELL's control strip -- the sessions sheet's
    // opener (narrow widths only) leads it, and the bench toggle sits with `status · help ·
    // settings` at the trailing edge. Both are ordinary buttons, so both are reachable by Tab and
    // answer Enter/Space, which is what makes the responsive layout work from the keyboard and
    // not only from a pointer.
    <div
      role="status"
      aria-label="session status"
      data-testid="status-bar"
      data-session-status={status ?? "none"}
      // `flex-wrap`: below the plan's own 720px breakpoint this bar still carries seven items,
      // and at phone widths they no longer fit on one line -- measured at 380px while driving
      // this shell, where the bar's scroll width exceeded the viewport and the whole PAGE
      // scrolled sideways. Wrapping to a second line is the graceful answer; nothing here is
      // ever clipped or dropped.
      className="flex flex-wrap items-center gap-x-2 gap-y-1 border-b border-rule px-4 py-2.5"
    >
      {/* observability.md §4.1: "a two-item tab strip … sits at the leading edge of the existing
          StatusBar, before the session title" -- the FIRST thing in the bar, ahead of even the
          sessions-sheet opener, since "leading edge" names the whole bar's own front, not merely
          a position ahead of the title span. */}
      <ViewTabs view={view} onSelectView={onSelectView} />
      <span aria-hidden="true" className="hidden font-label text-[11px] text-body sm:inline">
        ·
      </span>
      {onOpenSessions !== undefined ? (
        <button type="button" data-shell-sessions-open onClick={onOpenSessions} aria-haspopup="dialog" className={BAR_CONTROL + " shrink-0"}>
          Sessions
        </button>
      ) : null}
      {/* `basis-48`: with the wrapping above, a flex BASIS is what decides where this group
          breaks. Without one it shrank past its own content at phone widths and the status pill
          -- `shrink-0` by design, since a truncated "needs approval" would be worse than useless
          -- overflowed its parent and drew ON TOP of the bench toggle (seen at 380px). A 12rem
          basis makes the title and pill claim the first line and push the control group onto the
          second instead. */}
      <div className="flex min-w-0 flex-1 basis-48 items-center gap-3">
        {sessionName !== null ? (
          // The header title: the session name in the display face (both themes). `truncate`
          // needs `min-w-0` on the flex parent above to actually engage.
          <span className="truncate font-display text-[17px] font-semibold tracking-[-0.014em] text-strong">{sessionName}</span>
        ) : null}
        {status !== null ? (
          <span
            className={
              "shrink-0 rounded-full border px-3 py-0.5 font-label text-[11px] tracking-[0.05em] uppercase " + STATUS_PILL_CLASS[status]
            }
          >
            {SESSION_STATUS_LABEL[status]}
          </span>
        ) : (
          // 14px, so `--text-muted` is above the size this bar's own contrast note fences off.
          <span className="text-sm text-muted">no active session</span>
        )}
      </div>
      {/* The bench toggle. `aria-pressed` is what tells a screen reader this is a two-state
          control rather than a link, and `data-bench-toggle` is the Playwright hook that names
          the state without scraping the label (Constraint 23 mechanism 3). The ⌄ glyph is the
          house chevron (`ui/ModelChip.tsx`'s own), rotated when the panel is open -- a state
          change, not a hover flourish. */}
      <button
        type="button"
        data-bench-toggle={benchOpen ? "open" : "closed"}
        aria-pressed={benchOpen}
        onClick={onToggleBench}
        className={BAR_CONTROL + " flex shrink-0 items-center gap-1"}
      >
        Bench
        <span aria-hidden="true" className={"transition-transform duration-[var(--dur-fast)] ease-[var(--ease)] " + (benchOpen ? "rotate-180" : "")}>
          ⌄
        </span>
      </button>
      {/* `hidden sm:inline`: once the bar wraps (phone widths), a middle-dot that lands first on
          the second line reads as a bullet in front of "status" rather than as a separator
          between two controls -- seen at 380px. Below 640px the spacing separates them on its
          own. */}
      <span aria-hidden="true" className="hidden font-label text-[11px] text-body sm:inline">
        ·
      </span>
      {/* The `status · help · settings` menu, mono micro-labels with the middle-dot separator. */}
      <button type="button" onClick={onOpenStatus} className={BAR_CONTROL + " shrink-0"}>
        status
      </button>
      <span aria-hidden="true" className="hidden font-label text-[11px] text-body sm:inline">
        ·
      </span>
      <button type="button" onClick={onOpenHelp} className={BAR_CONTROL + " shrink-0"}>
        help
      </button>
      <span aria-hidden="true" className="hidden font-label text-[11px] text-body sm:inline">
        ·
      </span>
      <button type="button" onClick={onOpenSettings} className={BAR_CONTROL + " shrink-0"}>
        settings
      </button>
    </div>
  );
}
