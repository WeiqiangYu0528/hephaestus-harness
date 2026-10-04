// The sidebar's project button (docs/design/web-client.md §6.2; electron-shell.md §5.2, amended
// 2026-10-04): one full-width row between the top strip and the search field that says which
// project this tab is on -- a folder icon, the folder's name, a chevron, and the whole path as its
// tooltip. A daemon serves exactly one project folder, so this NAMES a project; it does not pick one.
//
// What a click does turns on one bit, `menuOffered`, which `ui/App.tsx` hands down from the launch
// fragment (`&project-menu=1`, read by `runtime/secret.ts`):
//   - offered (the Mac app): the click asks the app for its own native menu at the button's
//     bottom-left corner (`onRequestMenu`). Nothing is drawn here, nothing comes back, and no path
//     goes out -- the app builds the menu itself.
//   - not offered (a plain browser, `hephaestus gui`): the click toggles a small popover with the
//     full path and the one-line way to open another project -- run `hephaestus gui` in its folder.
//
// This file reads no URL and asks nothing of the host: it is props in, one callback out, like every
// other component in `ui/`. The popover borrows `ui/Menu.tsx`'s dismissal rules (read its comment):
// a window-level, capture-phase Escape that stops the key, a click outside, and Tab.
import type { ReactElement, RefObject } from "react";
import { useCallback, useEffect, useRef, useState } from "react";

import { ICON_STROKE, IconChevronDown, IconFolder } from "./icons";
import { MENU_KEYDOWN_LISTENER_OPTIONS } from "./menuModel";
import { projectName } from "./projectName";

/** A point in CSS pixels from the viewport's top-left corner -- what `getBoundingClientRect()`
 * reports. The request to the Mac app is built from one (`runtime/projectMenu.ts` rounds it). */
export interface ProjectMenuPoint {
  readonly x: number;
  readonly y: number;
}

export interface ProjectButtonProps {
  /** The project folder this tab is on -- `AppState.connected.workspace`, the daemon's canonical
   * cwd from `initialize` -- or `null` before the handshake. `null` or an empty string draws
   * nothing: a button that names no project would be an invented label. */
  readonly workspace: string | null;
  /** Whether the Mac app offered its native project menu for this launch. `true` makes a click
   * call {@link onRequestMenu}; `false` makes it toggle the in-page popover instead. */
  readonly menuOffered: boolean;
  /** Asks the host for its native menu, anchored at the point given -- the button's bottom-left
   * corner, in CSS pixels from the viewport's top-left. Called only when {@link menuOffered}. */
  readonly onRequestMenu: (point: ProjectMenuPoint) => void;
}

/** What one click on the button does. Pure -- the rectangle and both effects arrive as arguments --
 * so the two modes are pinned with no DOM. With the menu offered the click only ever calls
 * `onRequestMenu`, at the button's bottom-left corner (the raw rectangle, unrounded: rounding is
 * the request's own job); without it the click only ever toggles the popover. */
export function activateProjectButton(
  menuOffered: boolean,
  rect: { readonly left: number; readonly bottom: number },
  onRequestMenu: (point: ProjectMenuPoint) => void,
  togglePopover: () => void,
): void {
  if (menuOffered) {
    onRequestMenu({ x: rect.left, y: rect.bottom });
    return;
  }
  togglePopover();
}

/** The path's popover, under the button. It exists only while open, so its listeners live exactly
 * as long as it does (the lifetime `ui/Menu.tsx`'s have).
 *
 * ESCAPE is a WINDOW listener in the CAPTURE phase that stops the key, for the reason `ui/Menu.tsx`
 * gives at length: `window`'s capture phase runs before every `document` listener, so dismissing
 * this can never reach `ui/ApprovalTakeover.tsx`'s own capture-phase Escape ("deny") and silently
 * deny a tool call. `ui/App.tsx`'s Escape listener steps aside for this popover too (it looks for
 * `[data-project-popover]`, because a `role="dialog"` is not matched by its `[role="menu"]` half),
 * so in the narrow sidebar sheet the first Escape closes only this popover and the second closes
 * the sheet. The `event.defaultPrevented` guard is still needed, for handlers that can run first
 * (the ⋯ menu, the model picker): this yields to a key one of them has already taken, which keeps
 * "one layer per key" whichever listener happens to be registered first.
 *
 * A CLICK OUTSIDE closes it; a click anywhere inside `anchorRef` -- the button or the popover -- does
 * not, so the path can be selected by dragging across it and a second click on the button is its own
 * toggle rather than a close-then-reopen. TAB closes it too, leaving focus to move on: left open
 * it would sit over the search field the next Tab reaches. */
function ProjectPopover({
  workspace,
  anchorRef,
  onClose,
}: {
  readonly workspace: string;
  /** The wrapper around the button AND this popover: everything inside it counts as INSIDE. */
  readonly anchorRef: RefObject<HTMLElement | null>;
  /** Every way out calls this once. `restoreFocus` is true for Escape (a keyboard user must land
   * back on the button) and false for a click outside or Tab, where focus is already moving on.
   * Must be referentially stable: the listeners are re-attached when it changes. */
  readonly onClose: (restoreFocus: boolean) => void;
}): ReactElement {
  useEffect(() => {
    function handlePointerDown(event: MouseEvent): void {
      const anchor = anchorRef.current;
      if (anchor !== null && !anchor.contains(event.target as Node)) {
        onClose(false);
      }
    }
    function handleKeyDown(event: KeyboardEvent): void {
      if (event.key === "Escape") {
        if (event.defaultPrevented) {
          return;
        }
        event.preventDefault();
        event.stopPropagation();
        onClose(true);
      } else if (event.key === "Tab") {
        onClose(false);
      }
    }
    document.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown, MENU_KEYDOWN_LISTENER_OPTIONS);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown, MENU_KEYDOWN_LISTENER_OPTIONS);
    };
  }, [anchorRef, onClose]);

  return (
    // The same surface as the ⋯ menu's popover (`ui/Menu.tsx`), as wide as the button it hangs
    // from. `z-30`: above the overlay panels (`z-20`), level with the sheets' scrim, which is later in
    // the DOM and so rightly covers it. The path is plain text in a plain `<p>`, not inside the
    // button, so it can be selected and copied; `break-words` lets a long unbroken path wrap
    // instead of running out of the column.
    <div
      role="dialog"
      aria-label="project"
      data-project-popover
      className="absolute top-full right-0 left-0 z-30 mt-1 rounded-[10px] border border-rule bg-surface-page px-3 py-2.5 shadow-popover"
    >
      <p className="break-words text-[12px] leading-[16px] text-strong">{workspace}</p>
      <p className="mt-1.5 text-[11px] leading-[15px] text-muted">
        To work on another project, run <code className="rounded-[5px] bg-surface-field px-1 font-mono text-[11px] text-body">hephaestus gui</code> in its folder.
      </p>
    </div>
  );
}

/** The row itself, split from {@link ProjectButton} so that its state lives only while there is a
 * project to name: when `workspace` goes back to `null` (a reconnect) this unmounts, and an open
 * popover does not come back on its own when the project does. */
function ProjectRow({
  workspace,
  menuOffered,
  onRequestMenu,
}: {
  readonly workspace: string;
  readonly menuOffered: boolean;
  readonly onRequestMenu: (point: ProjectMenuPoint) => void;
}): ReactElement {
  const [popoverOpen, setPopoverOpen] = useState(false);
  // The wrapper around the button AND its popover: what the popover treats as "inside" for its
  // click-outside rule (the role `ui/Header.tsx`'s wrapper plays for the ⋯ menu).
  const anchorRef = useRef<HTMLDivElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  // With the native menu offered there is no popover, whatever `popoverOpen` last said.
  const popoverShown = popoverOpen && !menuOffered;

  // Referentially stable on purpose: the popover re-attaches its listeners whenever this changes.
  const closePopover = useCallback((restoreFocus: boolean) => {
    setPopoverOpen(false);
    if (restoreFocus) {
      buttonRef.current?.focus();
    }
  }, []);

  return (
    // The wrapper carries the row's whole box -- the search field's own gutter (`mx-[10px]`) and the
    // gap under it -- and is the popover's positioning context.
    <div ref={anchorRef} className="relative mx-[10px] mb-[6px] shrink-0">
      {/* The accessible name is load-bearing in the negative: it must not contain "session",
          "stop", "status", "close" or "new". The e2e suite matches names by case-insensitive
          substring (`new session`, `/stop/i`, `status`, `close status`, `close shortcuts`), so a
          name carrying any of those would make a second match. `switch project` carries none. The
          tooltip is the full path; the visible text is only its last segment.

          No focus class here: `index.css`'s base `:focus-visible` rule is the one accent ring every
          sidebar control wears (the strip's pills, the footer's icons), and it clears this row's
          own 10px gutter. While the popover is open the row keeps the selected fill, the way the
          header's ⋯ button does. */}
      <button
        ref={buttonRef}
        type="button"
        data-project-button
        aria-label="switch project"
        // The native menu is a menu; the in-page popover is a dialog. `aria-expanded` is only
        // honest for the popover, which the page can see open or closed -- the page cannot see a
        // native menu, so it says nothing about one.
        aria-haspopup={menuOffered ? "menu" : "dialog"}
        aria-expanded={menuOffered ? undefined : popoverShown}
        title={workspace}
        onClick={(event) =>
          activateProjectButton(menuOffered, event.currentTarget.getBoundingClientRect(), onRequestMenu, () => setPopoverOpen((open) => !open))
        }
        className={
          "flex h-[28px] w-full items-center gap-1.5 rounded-[7px] px-2 text-left text-[13px] text-strong transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] " +
          (popoverShown ? "bg-surface-selected" : "hover:bg-surface-selected")
        }
      >
        <IconFolder size={14} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-muted" />
        <span className="min-w-0 flex-1 truncate font-medium">{projectName(workspace)}</span>
        <IconChevronDown size={12} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-muted" />
      </button>
      {popoverShown ? <ProjectPopover workspace={workspace} anchorRef={anchorRef} onClose={closePopover} /> : null}
    </div>
  );
}

/** The project button, or nothing while the tab has no project to name (`workspace` `null` --
 * before the handshake -- or empty). */
export function ProjectButton({ workspace, menuOffered, onRequestMenu }: ProjectButtonProps): ReactElement | null {
  if (workspace === null || workspace === "") {
    return null;
  }
  return <ProjectRow workspace={workspace} menuOffered={menuOffered} onRequestMenu={onRequestMenu} />;
}
