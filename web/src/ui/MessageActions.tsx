// The small action control on a human message (the T1c brief, 2026-10-06): a round ⋯ button beside
// the pill that opens a two-item menu -- "Fork from here" and "Rewind to here…". It is invisible
// until the pointer is on the message (`group-hover`, the `group` class is on the row
// `ui/Transcript.tsx` wraps it in) or the keyboard is on it (`focus-visible`, and
// `group-focus-within` once focus is anywhere in the row), and stays up while its menu is open.
// Playwright treats an opacity-0 element as visible and clickable, so the e2e suite reaches it by
// its name regardless -- the same convention as the sidebar card's close and delete.
//
// WHEN an item can be chosen is `ui/rewindModel.ts`'s table, handed in as `states`: a disabled item
// is `aria-disabled` rather than `disabled`, so it stays in the menu's keyboard walk and its tooltip
// (`title`) still says why -- a click on it does nothing and the menu stays open. What a chosen item
// DOES is the caller's: fork sends the request, rewind opens the confirmation dialog.
//
// THE MENU IS `position: fixed`. The transcript is a scroll container, and an absolutely placed popover
// inside it would be clipped at the container's top and bottom edges -- exactly where the first and the
// last message sit. The button's rectangle is measured when the menu opens (an event handler, not a
// render) and `menuPlacement` decides which side it opens on; being detached from the page, it closes
// on any scroll or resize instead of drifting off its button. Escape closes it from a capture-phase
// `window` listener that stops the key, exactly as `ui/Menu.tsx`'s does, so the same Escape neither
// closes a panel behind it nor reaches the composer. Click outside, Tab, and a pick close it too.
//
// Split in two like `ui/Menu.tsx`: {@link MessageMenu} is the popover, mounted only while open (so
// "on mount" is "on open", which is when it takes focus), and {@link MessageActions} owns the button
// and whether the menu is open.
import type { KeyboardEvent as ReactKeyboardEvent, ReactElement, RefObject } from "react";
import { useCallback, useEffect, useRef, useState } from "react";

import { ICON_STROKE, IconMore } from "./icons";
import { MENU_KEYDOWN_LISTENER_OPTIONS, nextMenuIndex } from "./menuModel";
import { MESSAGE_MENU_SIZE, menuPlacement, messageMenuItems } from "./rewindModel";
import type { MenuPlacement, MessageActionStates, MessageMenuItem } from "./rewindModel";

export interface MessageMenuProps {
  readonly items: readonly MessageMenuItem[];
  readonly placement: MenuPlacement;
  /** The wrapper around the ⋯ button AND this menu: whatever is inside it counts as inside for the
   * click-outside rule, so a click on the button itself is not "outside" (it would close on mousedown
   * and the button's own click would reopen it). */
  readonly anchorRef: RefObject<HTMLElement | null>;
  readonly onChoose: (id: MessageMenuItem["id"]) => void;
  /** Every way out calls this exactly once; `restoreFocus` is true for Escape and Tab, where the
   * keyboard user must land back on the button. Must be referentially stable: the listeners below are
   * re-attached when it changes. */
  readonly onClose: (restoreFocus: boolean) => void;
}

/** The popover itself. Focus moves onto the first item that can be chosen when it mounts, so the
 * arrow keys work with no further Tab (WAI-ARIA APG's menu button), and `nextMenuIndex` is the same
 * keyboard model the header's ⋯ menu walks. */
export function MessageMenu({ items, placement, anchorRef, onChoose, onClose }: MessageMenuProps): ReactElement {
  const rowRefs = useRef<(HTMLButtonElement | null)[]>([]);

  useEffect(() => {
    const first = Math.max(
      0,
      items.findIndex((item) => item.enabled),
    );
    rowRefs.current[first]?.focus();
    // Once, on open: the items may change while it is open (a turn starts), and focus must not jump.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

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
    // A fixed menu does not move with the transcript under it: any scroll (capture, because a scroll
    // event does not bubble) or resize would leave it hanging off nothing.
    function handleDetach(): void {
      onClose(false);
    }
    document.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("keydown", handleEscape, MENU_KEYDOWN_LISTENER_OPTIONS);
    window.addEventListener("resize", handleDetach);
    document.addEventListener("scroll", handleDetach, true);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("keydown", handleEscape, MENU_KEYDOWN_LISTENER_OPTIONS);
      window.removeEventListener("resize", handleDetach);
      document.removeEventListener("scroll", handleDetach, true);
    };
  }, [anchorRef, onClose]);

  function handleKeyDown(event: ReactKeyboardEvent<HTMLDivElement>): void {
    if (event.key === "Tab") {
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

  return (
    <div
      role="menu"
      aria-label="message actions"
      data-message-menu
      onKeyDown={handleKeyDown}
      style={{ position: "fixed", left: placement.left, top: placement.top ?? undefined, bottom: placement.bottom ?? undefined, width: MESSAGE_MENU_SIZE.width }}
      // `z-30`: above the transcript and its jump-to-latest button, level with the header's ⋯ menu.
      // `no-drag`: the page is a window-drag region in places, and Chromium computes drag regions
      // from geometry, not stacking.
      className="no-drag z-30 rounded-[10px] border border-rule bg-surface-page px-1 py-1 shadow-popover"
    >
      {items.map((item, index) => (
        <button
          key={item.id}
          type="button"
          role="menuitem"
          data-message-action={item.id}
          aria-disabled={item.enabled ? undefined : true}
          title={item.tooltip ?? undefined}
          // Focus is moved programmatically, never by Tab (Tab closes the menu), so every row is out
          // of the tab order.
          tabIndex={-1}
          ref={(element) => {
            rowRefs.current[index] = element;
          }}
          onClick={() => {
            if (item.enabled) {
              onChoose(item.id);
            }
          }}
          className={
            "flex h-8 w-full items-center rounded-[6px] px-2.5 text-left text-[13px] outline-none transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] " +
            (item.enabled ? "text-body hover:bg-surface-selected focus-visible:bg-surface-selected" : "cursor-default text-faint focus-visible:bg-surface-selected")
          }
        >
          <span className="min-w-0 flex-1 truncate">{item.label}</span>
        </button>
      ))}
    </div>
  );
}

export interface MessageActionsProps {
  /** `ui/rewindModel.ts`'s `messageActionsFor` for this message: which of the two items can be
   * chosen right now, and the tooltip for one that cannot. */
  readonly states: MessageActionStates;
  readonly onFork: () => void;
  readonly onRewind: () => void;
}

export function MessageActions({ states, onFork, onRewind }: MessageActionsProps): ReactElement {
  const [placement, setPlacement] = useState<MenuPlacement | null>(null);
  const anchorRef = useRef<HTMLDivElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const open = placement !== null;

  // Referentially stable on purpose: `MessageMenu` re-attaches its window listeners whenever this
  // changes.
  const close = useCallback((restoreFocus: boolean) => {
    setPlacement(null);
    if (restoreFocus) {
      buttonRef.current?.focus();
    }
  }, []);

  function toggle(): void {
    if (open) {
      close(false);
      return;
    }
    const rect = buttonRef.current?.getBoundingClientRect();
    if (rect === undefined) {
      return;
    }
    setPlacement(menuPlacement(rect, { width: window.innerWidth, height: window.innerHeight }, MESSAGE_MENU_SIZE));
  }

  function choose(id: MessageMenuItem["id"]): void {
    close(false);
    if (id === "fork") {
      onFork();
    } else {
      onRewind();
    }
  }

  return (
    <div ref={anchorRef} className="relative shrink-0">
      <button
        ref={buttonRef}
        type="button"
        data-message-actions
        aria-label="message actions"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={toggle}
        className={
          "flex h-[22px] w-[22px] items-center justify-center rounded-full transition-opacity duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-field hover:text-strong focus-visible:opacity-100 " +
          (open ? "bg-surface-field text-strong opacity-100" : "text-muted opacity-0 group-focus-within:opacity-100 group-hover:opacity-100")
        }
      >
        <IconMore size={14} strokeWidth={ICON_STROKE} aria-hidden="true" />
      </button>
      {placement === null ? null : (
        <MessageMenu items={messageMenuItems(states)} placement={placement} anchorRef={anchorRef} onChoose={choose} onClose={close} />
      )}
    </div>
  );
}
