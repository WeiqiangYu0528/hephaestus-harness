// The header's ⋯ popover (docs/plans/ui-mac-native-plan.md, T3): a small accessible menu anchored
// under the ⋯ button, right-aligned -- a `View` radio group (Transcript / Trace), a separator,
// then (with a session on screen) "Fork session", then Status, Keyboard shortcuts and Settings.
// WAI-ARIA APG's menu-button pattern: focus moves onto the first row when it opens;
// ArrowUp/ArrowDown wrap and Home/End jump (`menuModel.ts`'s `nextMenuIndex`, the model);
// Enter/Space activate through each row's own native `<button>` click; Escape, Tab, a pick, and a
// click outside all close it.
//
// Props in, callbacks out, like every other component in `ui/`: `ui/Header.tsx` owns the ⋯
// button and whether this is mounted at all, `ui/App.tsx` owns the view and the panels this
// asks to switch/open. Which rows exist, in what order, and what each one does is
// `menuModel.ts`'s -- this file only draws that and moves focus.
import type { KeyboardEvent as ReactKeyboardEvent, ReactElement, RefObject } from "react";
import { useEffect, useId, useRef } from "react";

import { ICON_SIZE, ICON_STROKE, IconCheck } from "./icons";
import type { MenuItem, MenuPanel, TraceView } from "./menuModel";
import { MENU_KEYDOWN_LISTENER_OPTIONS, menuItemsFor, nextMenuIndex } from "./menuModel";
import type { ActionState } from "./rewindModel";

export interface MenuProps {
  /** The view on screen -- which of the two radio rows is checked. */
  readonly view: TraceView;
  /** An element whose whole subtree counts as INSIDE for the click-outside rule: `ui/Header.tsx`
   * passes the wrapper around the ⋯ button AND this popover. Without it a click on ⋯ itself
   * would read as "outside" -- close on mousedown, then the button's own click would re-open it
   * (`ui/ModelChip.tsx` solves the same problem with its own `containerRef`). */
  readonly anchorRef: RefObject<HTMLElement | null>;
  readonly onSelectView: (view: TraceView) => void;
  readonly onOpenPanel: (panel: MenuPanel) => void;
  /** The "Fork session" row (the T1c brief): whether it can be chosen and, when it cannot, its
   * tooltip -- `ui/rewindModel.ts`'s `forkSessionAction`. Absent or `null`: no session on screen, so
   * no such row is drawn. */
  readonly fork?: ActionState | null | undefined;
  /** Forks the session on screen. Called only for an enabled row. */
  readonly onForkSession?: (() => void) | undefined;
  /** Every way out calls this exactly once. `restoreFocus` says whether the host should put focus
   * back on ⋯: true for Escape, Tab and a pick (the keyboard user must land somewhere sensible),
   * false for a click outside, where focus has already gone to whatever the pointer chose. Must
   * be referentially stable (the listeners below are re-attached when it changes). */
  readonly onClose: (restoreFocus: boolean) => void;
}

export function Menu({ view, anchorRef, onSelectView, onOpenPanel, fork = null, onForkSession, onClose }: MenuProps): ReactElement {
  const items = menuItemsFor(view, fork);
  const rowRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const groupLabelId = useId();

  // The menu is only ever mounted by being opened, so "on mount" IS "on open": the first row
  // takes focus, which is what lets the arrow keys work with no further Tab (APG).
  useEffect(() => {
    rowRefs.current[0]?.focus();
  }, []);

  // Click outside closes; Escape closes. Attached ONLY while mounted (the menu is unmounted when
  // closed), the same lifetime `ui/ModelChip.tsx`'s own listeners have.
  //
  // THE ESCAPE LISTENER IS CAPTURE-PHASE AND STOPS PROPAGATION, exactly as `ui/ModelChip.tsx`'s
  // is (read its comment). `ui/App.tsx`'s Escape listener closes whichever panel or sheet is
  // open; it is a `window` capture listener too, so `stopPropagation` here cannot hold it back
  // (same node, same phase) -- it yields instead, to any `role="menu"` on the page
  // (`escapeClosureFor`), so a single Escape closes this menu and not the panel behind it as
  // well. This one is registered on `window` rather than `document`, one step further out, for a
  // reason ModelChip never had: this menu can be open at the same time as
  // `ui/ApprovalTakeover.tsx` (the header is always on screen, ModelChip's composer is not), and
  // the takeover's own capture-phase `document` listener reads Escape as "deny". `window`'s
  // capture phase runs before every `document` listener, and stopping propagation there means
  // dismissing a menu can never silently deny a tool call; a second Escape, with the menu gone,
  // is what denies.
  useEffect(() => {
    function handlePointerDown(event: MouseEvent): void {
      const anchor = anchorRef.current;
      if (anchor !== null && !anchor.contains(event.target as Node)) {
        onClose(false);
      }
    }
    function handleEscape(event: KeyboardEvent): void {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onClose(true);
      }
    }
    document.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleEscape, MENU_KEYDOWN_LISTENER_OPTIONS);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleEscape, MENU_KEYDOWN_LISTENER_OPTIONS);
    };
  }, [anchorRef, onClose]);

  function handleMenuKeyDown(event: ReactKeyboardEvent<HTMLDivElement>): void {
    if (event.key === "Tab") {
      // Tab leaves the menu: close it and hand focus back to ⋯, so the NEXT Tab continues from
      // the trigger rather than from a row that is about to unmount.
      event.preventDefault();
      onClose(true);
      return;
    }
    const current = rowRefs.current.findIndex((row) => row !== null && row === document.activeElement);
    const next = nextMenuIndex(current, event.key, items.length);
    if (next === null) {
      return;
    }
    event.preventDefault();
    rowRefs.current[next]?.focus();
  }

  function activate(item: MenuItem): void {
    if (item.disabled) {
      // A disabled row stays in the menu and does nothing: its tooltip says why.
      return;
    }
    if (item.action.kind === "view") {
      onSelectView(item.action.view);
    } else if (item.action.kind === "fork") {
      onForkSession?.();
    } else {
      onOpenPanel(item.action.panel);
    }
    onClose(true);
  }

  /** One row, drawn from the model. The check is decorative (`aria-hidden`): the row's own
   * `aria-checked` is what a screen reader reads. It sits at the trailing edge so every label
   * starts at the same x whether or not its row is a radio. */
  function renderRow(item: MenuItem, index: number): ReactElement {
    return (
      <button
        key={item.id}
        type="button"
        role={item.role}
        aria-checked={item.checked ?? undefined}
        aria-disabled={item.disabled ? true : undefined}
        title={item.tooltip ?? undefined}
        data-menu-item={item.id}
        // Focus is moved programmatically (the open effect, `handleMenuKeyDown`), never by Tab --
        // Tab closes the menu -- so every row is out of the tab order.
        tabIndex={-1}
        ref={(element) => {
          rowRefs.current[index] = element;
        }}
        onClick={() => activate(item)}
        // `focus-visible`, not `focus`: the same highlight for a keyboard user, but a mouse click
        // on ⋯ (which moves focus onto the first row for the keyboard's sake) does not paint that
        // row as if it had been chosen. `outline-none`: the fill IS the focus indicator here, the
        // way a native menu's highlight is.
        className={
          "flex h-8 w-full items-center gap-2 rounded-[6px] px-2.5 text-left text-[13px] outline-none transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] focus-visible:bg-surface-selected " +
          (item.disabled ? "cursor-default text-faint" : "text-body hover:bg-surface-selected")
        }
      >
        <span className="min-w-0 flex-1 truncate">{item.label}</span>
        {item.checked === true ? <IconCheck size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-strong" /> : null}
      </button>
    );
  }

  // The model's rows are one flat list in keyboard order; the two blocks are drawn from it by
  // `section`, each row keeping its index in that list (`rowRefs`' slot, `nextMenuIndex`'s unit).
  const viewRows: ReactElement[] = [];
  const sessionRows: ReactElement[] = [];
  const panelRows: ReactElement[] = [];
  items.forEach((item, index) => {
    const rows = item.section === "view" ? viewRows : item.section === "session" ? sessionRows : panelRows;
    rows.push(renderRow(item, index));
  });

  return (
    <div
      role="menu"
      aria-label="more"
      data-more-menu
      onKeyDown={handleMenuKeyDown}
      // `no-drag`: the header strip is a window-drag region, and Chromium computes drag regions
      // from geometry, not stacking -- a popover hanging off that strip needs its own carve-out
      // or a click on its top edge would start a window drag. `z-30`: above the three overlay
      // panels (`z-20`, one of which sits right under this anchor) and level with the sheets'
      // scrim, which is later in the DOM and so rightly covers it.
      className="no-drag absolute top-full right-0 z-30 mt-1 min-w-[208px] rounded-[10px] border border-rule bg-surface-page px-1 py-1 shadow-popover"
    >
      <div role="group" aria-labelledby={groupLabelId}>
        <div id={groupLabelId} className="px-2.5 pt-1 pb-0.5 text-[11px] leading-[14px] text-muted">
          View
        </div>
        {viewRows}
      </div>
      {/* The session's own row sits between the two blocks, with a separator of its own -- drawn
          only when there is one, so a menu with no session on screen is the one it always was. */}
      {sessionRows.length === 0 ? null : (
        <>
          <div role="separator" className="mx-1.5 my-1 h-px bg-rule" />
          {sessionRows}
        </>
      )}
      <div role="separator" className="mx-1.5 my-1 h-px bg-rule" />
      {panelRows}
    </div>
  );
}
