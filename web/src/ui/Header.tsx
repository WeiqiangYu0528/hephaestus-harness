// The window toolbar doubles as the drag area. With the session list open,
// leave the title in the sidebar and keep the model at the start of the
// toolbar. A collapsed sidebar gives the toolbar the session title instead.
//
// Props in, callbacks out, the same discipline the status bar had: `ui/App.tsx` holds the layout
// preference, the view and the open panel, and decides the copy (`menuModel.ts`'s
// `headerCopyFor`, pure and tested); this file owns markup, the ⋯ button, and whether the menu is
// open -- presentation state, like `ui/ModelChip.tsx`'s own menu, that never reaches the store.
//
// The window is chrome-less under Electron (`titleBarStyle: "hiddenInset"`), so when the sidebar
// is NOT a column the traffic lights would sit on top of this strip's left end: a spacer as wide
// as `env(titlebar-area-x)` -- the web-standard Window Controls Overlay variable, which is `0px`
// in a browser and therefore inert there -- keeps them clear, and the "show sessions" toggle that
// replaces the sidebar's own top-strip toggle sits after it. The page never asks which host it is
// in (electron-shell.md §5.2); it only reads a CSS variable.
import type { ReactElement } from "react";
import { useCallback, useRef, useState } from "react";

import type { SessionStatus } from "../runtime/store";
import { ICON_SIZE, ICON_STROKE, IconBench, IconMore, IconSidebar } from "./icons";
import { Menu } from "./Menu";
import type { MenuPanel, StatusChipTone, TraceView } from "./menuModel";
import { statusChipFor } from "./menuModel";
import type { ActionState } from "./rewindModel";

export interface HeaderProps {
  readonly welcome?: boolean;
  readonly timer?: ReactElement | null;
  readonly modelControls?: ReactElement | null;
  /** `menuModel.ts`'s `headerCopyFor`, already decided by `ui/App.tsx` -- the active session's
   * title, or "Hephaestus" with no session. */
  readonly title: string;
  /** `<cwd basename> · <connection>`, or the connection word alone with no session. */
  readonly subtitle: string;
  /** `sessionStatus(state)` for the session on screen, `null` with none. Decides what the status
   * chip says (`statusChipFor`: nothing for idle, nothing for none). The chip's live region is
   * mounted whatever this is, so a change TO a status is announced. */
  readonly status: SessionStatus | null;
  /** Whether the `approval` status is, in words, a QUESTION the model asked
   * (`runtime/reducer.ts`'s `awaitingQuestion`): the chip then reads "Needs your answer" instead of
   * "Needs approval". Words only -- `data-session-status` still carries `status`. Absent reads
   * `false`. */
  readonly awaitingQuestion?: boolean;
  /** Whether the sidebar is currently seated in the grid as a column. When it is NOT (hidden at
   * a wide width, or a sheet below the breakpoint) this strip grows the traffic-light spacer and
   * the "show sessions" toggle at its left end. */
  readonly sidebarIsColumn: boolean;
  readonly onShowSidebar: () => void;
  readonly benchOpen: boolean;
  readonly onToggleBench: () => void;
  readonly view: TraceView;
  readonly onSelectView: (view: TraceView) => void;
  readonly onOpenPanel: (panel: MenuPanel) => void;
  /** The ⋯ menu's "Fork session" row (the T1c brief): `ui/rewindModel.ts`'s `forkSessionAction` for the
   * session on screen, or absent/`null` with none -- no such row is drawn. */
  readonly fork?: ActionState | null | undefined;
  readonly onForkSession?: (() => void) | undefined;
}

/** What the chip looks like per tone -- presentation, kept beside the markup it styles;
 * `menuModel.ts`'s `statusChipFor` owns which status gets which tone. Semantic token utilities
 * only (no raw hex): `--live` is "happening", `--accent` is the thing the human must act on,
 * `--danger` is failure, and a quiet background fact stays greyscale. A total record, so a fifth
 * tone is a compile error, not an unstyled chip.
 *
 * `chip` is the pill's fill and ink. The ink on a tint is BODY ink, never the role colour: accent
 * on `--tint-accent` and danger on `--tint-bad` are about 2.8:1 in the light theme (review B2,
 * ui-mac-native-plan.md D11). The role colour moves to `dot`, a 6px round mark in front of the
 * label (`null` for the quiet tone, which carries no role). */
const CHIP_TONE_LOOK: { readonly [K in StatusChipTone]: { readonly chip: string; readonly dot: string | null } } = {
  live: { chip: "bg-tint-accent text-body", dot: "bg-live" },
  accent: { chip: "bg-tint-accent text-body", dot: "bg-accent" },
  bad: { chip: "bg-tint-bad text-body", dot: "bg-danger" },
  neutral: { chip: "bg-surface-field text-muted", dot: null },
};

/** The two round header buttons' shared look: 28px, a hairline ring, muted ink, filling on hover.
 * `pressed` is the open state of a toggle -- a fill one step stronger than hover's, so a bench
 * that is open reads differently from one the pointer is merely resting on. */
function toolbarButtonClass(pressed: boolean): string {
  return (
    "flex size-8 shrink-0 items-center justify-center rounded-lg transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] " +
    (pressed ? "bg-surface-selected text-accent" : "text-muted hover:bg-surface-field hover:text-strong")
  );
}

export function Header({
  welcome = false,
  timer,
  modelControls,
  title,
  subtitle,
  status,
  awaitingQuestion = false,
  sidebarIsColumn,
  onShowSidebar,
  benchOpen,
  onToggleBench,
  view,
  onSelectView,
  onOpenPanel,
  fork,
  onForkSession,
}: HeaderProps): ReactElement {
  // Preserve the model's position across the first send. Keep the same
  // heading and live region in the accessibility tree in both layouts.
  const modelFirst = welcome || (sidebarIsColumn && !!modelControls && view === "transcript");
  const [menuOpen, setMenuOpen] = useState(false);
  // The wrapper around ⋯ AND its popover: what `ui/Menu.tsx` treats as "inside" for its
  // click-outside rule (see `MenuProps.anchorRef`).
  const anchorRef = useRef<HTMLDivElement>(null);
  const moreRef = useRef<HTMLButtonElement>(null);
  const chip = statusChipFor(status, awaitingQuestion);
  // What the chip looks like and says, or `null` while there is nothing to say (no session, or an
  // idle one): the live region below is mounted either way.
  const look = chip === null ? null : { ...CHIP_TONE_LOOK[chip.tone], label: chip.label };

  // Referentially stable on purpose: `ui/Menu.tsx` re-attaches its document listeners whenever
  // this changes. Returning focus to ⋯ is what makes "Escape / pick / Tab" land somewhere
  // sensible; a click outside leaves focus wherever the pointer put it.
  const closeMenu = useCallback((restoreFocus: boolean) => {
    setMenuOpen(false);
    if (restoreFocus) {
      moreRef.current?.focus();
    }
  }, []);

  return (
    // `drag-region`: the strip the user grabs to move the window; the buttons inside stay
    // clickable through the `no-drag` base rule in `index.css`. No bottom border -- the white
    // page runs straight into the transcript.
    <header data-testid="header" data-model-first={modelFirst || undefined} className="drag-region relative flex h-[56px] shrink-0 items-center gap-3 bg-surface-page px-[26px]">
      {sidebarIsColumn ? null : (
        // One flex item, so the row's `gap` does not add a gap between the spacer and the toggle
        // (in a browser the spacer is 0px wide and a bare sibling would still cost 12px).
        <div className="flex shrink-0 items-center">
          <span aria-hidden="true" className="shrink-0" style={{ width: "env(titlebar-area-x, 0px)" }} />
          <button
            type="button"
            data-shell-sessions-open
            aria-label="show sessions"
            title="Show sessions"
            onClick={onShowSidebar}
            className={toolbarButtonClass(false)}
          >
            <IconSidebar size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
        </div>
      )}
      {/* `min-w-0` down the chain is what lets `truncate` engage on a long title instead of the
          strip growing past the window. The chip rides the title's own row, never the buttons'. No
          `gap` here: the chip carries its own left margin, so the always-mounted live region
          below costs the row nothing while it is empty. */}
      <div className={modelFirst ? "order-1 flex shrink-0 items-center" : "flex min-w-0 flex-1 items-center"}>
        <div className={modelFirst ? "sr-only" : "min-w-0"}>
          <h1 title={title} className="truncate text-[15px] leading-[20px] font-semibold tracking-[-0.015em] text-strong">{title}</h1>
          <p className="truncate text-[12px] leading-[16px] text-muted">{subtitle}</p>
        </div>
        {/* THE LIVE REGION IS ALWAYS MOUNTED; only its text changes. `role="status"`: the retired
            status bar was the page's polite announcer for "Working" / "Needs approval", and the
            chip inherits that job -- but a screen reader announces a CHANGE to a live region that
            is already in the page, not a region that arrives carrying its text (that is just new
            content, and goes unread). So the span renders even when there is nothing to say, as an
            empty, unstyled, zero-width element, and the chip's fill, dot and label appear inside
            it. `data-session-status` is the plan's hook for the chip (the page ROOT's own
            `data-session-status`, from `dataAttributesFor`, is the one Electron's badge and the
            e2e suite read -- this one only mirrors it), so it is present only while the chip is. */}
        <span
          role="status"
          data-session-status={look === null ? undefined : (status ?? undefined)}
          className={look === null ? undefined : "ml-2 inline-flex shrink-0 items-center gap-1.5 rounded-full px-2 py-px text-[11px] font-medium " + look.chip}
        >
          {look === null ? null : (
            <>
              {/* The role colour, as a mark and not as ink. Decorative: the label says the same. */}
              {look.dot === null ? null : <span aria-hidden="true" className={"h-[6px] w-[6px] shrink-0 rounded-full " + look.dot} />}
              {look.label}
            </>
          )}
        </span>
        {timer}
      </div>
      {modelControls && (
        <div data-model-controls className="no-drag flex min-w-0 items-center gap-1">
          {modelControls}
        </div>
      )}
      <div className="order-2 ml-auto flex shrink-0 items-center gap-1">
        {/* THE BENCH TOGGLE. `data-bench-toggle` must be on exactly ONE element on the page:
            Electron's ⌘B menu item clicks `[data-bench-toggle]` (`electron/src/menu.js`), and
            `querySelector` takes the first. `aria-pressed` says this is a two-state control. */}
        <button
          type="button"
          data-bench-toggle={benchOpen ? "open" : "closed"}
          aria-label="bench"
            title={benchOpen ? "Hide Bench" : "Show Bench"}
          aria-pressed={benchOpen}
          onClick={onToggleBench}
          className={toolbarButtonClass(benchOpen)}
        >
          <IconBench size={18} strokeWidth={ICON_STROKE} aria-hidden="true" />
        </button>
        <div ref={anchorRef} className="relative shrink-0">
          <button
            ref={moreRef}
            type="button"
            aria-label="more"
              title="More options"
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            onClick={() => setMenuOpen((open) => !open)}
            className={toolbarButtonClass(menuOpen)}
          >
            <IconMore size={19} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
          {menuOpen ? (
            <Menu
              view={view}
              anchorRef={anchorRef}
              onSelectView={onSelectView}
              onOpenPanel={onOpenPanel}
              fork={fork}
              onForkSession={onForkSession}
              onClose={closeMenu}
            />
          ) : null}
        </div>
      </div>
    </header>
  );
}
