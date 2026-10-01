// The main pane's header strip (docs/plans/ui-mac-native-plan.md, T3): 44px, doubling as the
// window's drag area. A bold session title over a grey subtitle on the left; on the right the
// bench toggle and the round ⋯ button that opens `ui/Menu.tsx`. It replaces the retired
// `ui/StatusBar.tsx`: there are no tabs and no Bench/Status/Help/Settings links any more --
// Transcript/Trace, Status, Keyboard shortcuts and Settings live in the ⋯ menu.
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

export interface HeaderProps {
  /** `menuModel.ts`'s `headerCopyFor`, already decided by `ui/App.tsx` -- the active session's
   * title, or "Hephaestus" with no session. */
  readonly title: string;
  /** `<cwd basename> · <connection>`, or the connection word alone with no session. */
  readonly subtitle: string;
  /** `sessionStatus(state)` for the session on screen, `null` with none. Decides whether the
   * status chip renders at all (`statusChipFor`: not for idle, not for none). */
  readonly status: SessionStatus | null;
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
}

/** The chip's class string per tone -- presentation, kept beside the markup it styles;
 * `menuModel.ts`'s `statusChipFor` owns which status gets which tone. Semantic token utilities
 * only (no raw hex): `--live` is "happening", `--accent` is the thing the human must act on,
 * `--danger` is failure, and a quiet background fact stays greyscale. A total record, so a fifth
 * tone is a compile error, not an unstyled chip. */
const CHIP_TONE_CLASS: { readonly [K in StatusChipTone]: string } = {
  live: "bg-tint-accent text-live",
  accent: "bg-tint-accent text-accent",
  bad: "bg-tint-bad text-danger",
  neutral: "bg-surface-field text-muted",
};

/** The two round header buttons' shared look: 28px, a hairline ring, muted ink, filling on hover.
 * `pressed` is the open state of a toggle -- a fill one step stronger than hover's, so a bench
 * that is open reads differently from one the pointer is merely resting on. */
function roundButtonClass(pressed: boolean): string {
  return (
    "flex h-[28px] w-[28px] shrink-0 items-center justify-center rounded-full border border-rule transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] " +
    (pressed ? "bg-surface-selected text-strong" : "text-muted hover:bg-surface-field")
  );
}

export function Header({
  title,
  subtitle,
  status,
  sidebarIsColumn,
  onShowSidebar,
  benchOpen,
  onToggleBench,
  view,
  onSelectView,
  onOpenPanel,
}: HeaderProps): ReactElement {
  const [menuOpen, setMenuOpen] = useState(false);
  // The wrapper around ⋯ AND its popover: what `ui/Menu.tsx` treats as "inside" for its
  // click-outside rule (see `MenuProps.anchorRef`).
  const anchorRef = useRef<HTMLDivElement>(null);
  const moreRef = useRef<HTMLButtonElement>(null);
  const chip = statusChipFor(status);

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
    <header data-testid="header" className="drag-region flex h-[44px] shrink-0 items-center gap-3 bg-surface-page px-[26px]">
      {sidebarIsColumn ? null : (
        // One flex item, so the row's `gap` does not add a gap between the spacer and the toggle
        // (in a browser the spacer is 0px wide and a bare sibling would still cost 12px).
        <div className="flex shrink-0 items-center">
          <span aria-hidden="true" className="shrink-0" style={{ width: "env(titlebar-area-x, 0px)" }} />
          <button
            type="button"
            data-shell-sessions-open
            aria-label="show sessions"
            onClick={onShowSidebar}
            className={roundButtonClass(false)}
          >
            <IconSidebar size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
        </div>
      )}
      {/* `min-w-0` down the chain is what lets `truncate` engage on a long title instead of the
          strip growing past the window. The chip rides the title's own row, never the buttons'. */}
      <div className="flex min-w-0 flex-1 items-center gap-2">
        <div className="min-w-0">
          <h1 className="truncate text-[13px] leading-[17px] font-semibold text-strong">{title}</h1>
          <p className="truncate text-[11px] leading-[14px] text-muted">{subtitle}</p>
        </div>
        {chip !== null ? (
          // `role="status"`: the retired status bar was the page's polite announcer for "working"
          // / "needs approval"; the chip inherits that job. `data-session-status` is the plan's
          // hook for it (the page ROOT's own `data-session-status`, from `dataAttributesFor`, is
          // the one Electron's badge and the e2e suite read -- this one only mirrors it).
          <span
            role="status"
            data-session-status={status}
            className={"shrink-0 rounded-full px-2 py-px text-[11px] font-medium " + CHIP_TONE_CLASS[chip.tone]}
          >
            {chip.label}
          </span>
        ) : null}
      </div>
      <div className="flex shrink-0 items-center gap-2">
        {/* THE BENCH TOGGLE. `data-bench-toggle` must be on exactly ONE element on the page:
            Electron's ⌘B menu item clicks `[data-bench-toggle]` (`electron/src/menu.js`), and
            `querySelector` takes the first. `aria-pressed` says this is a two-state control. */}
        <button
          type="button"
          data-bench-toggle={benchOpen ? "open" : "closed"}
          aria-label="bench"
          aria-pressed={benchOpen}
          onClick={onToggleBench}
          className={roundButtonClass(benchOpen)}
        >
          <IconBench size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
        </button>
        <div ref={anchorRef} className="relative shrink-0">
          <button
            ref={moreRef}
            type="button"
            aria-label="more"
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            onClick={() => setMenuOpen((open) => !open)}
            className={roundButtonClass(menuOpen)}
          >
            <IconMore size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
          {menuOpen ? (
            <Menu view={view} anchorRef={anchorRef} onSelectView={onSelectView} onOpenPanel={onOpenPanel} onClose={closeMenu} />
          ) : null}
        </div>
      </div>
    </header>
  );
}
