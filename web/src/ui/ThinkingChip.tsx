// The thinking-level picker (the T4b brief; user ruling 2026-10-06): a borderless chip in the
// composer's bottom row, directly after the model picker, reading "Thinking" or "Thinking: Low",
// that opens a small menu of the levels the session's model reports -- Default first, then each
// level in the roster's own order. It is the model picker's neighbour for a reason: the levels
// belong to the model, so it is drawn only when the active session's model lists some
// (`thinkingViewFor` is `null` otherwise, and this renders nothing at all).
//
// NEVER DISABLED. Unlike `ui/ModeChip.tsx`, a choice here asks the server for nothing: the level is
// carried by the NEXT `turn/submit` (`runtime/reducer.ts`'s `turnSubmitRequest`), so changing it
// while a turn runs is safe and applies from the next message -- which the tooltip says.
//
// The menu is the WAI-ARIA menu-button pattern, built the way `ui/ModeChip.tsx` builds it (read its
// header for the reasoning, none of it repeated here): `menuitemradio` rows, focus on the checked one
// when it opens, ArrowUp/ArrowDown wrap and Home/End jump (`menuModel.ts`'s `nextMenuIndex`), Tab, a
// pick and a click outside close it, and Escape is a CAPTURE-phase document listener that stops
// propagation, so `ui/Composer.tsx`'s Escape handler never reads the same keypress as "interrupt the
// running turn".
//
// Every decision -- the rows, the words, what a stale choice reads as -- is `ui/thinkingModel.ts`'s;
// this file draws them. Hooks the e2e suite and the smoke test read: the chip is
// `aria-label="thinking level"` with `data-thinking-chip` and `data-thinking="<level or default>"`;
// the menu is `role="menu"` named "thinking level" with `data-thinking-menu`; each row is a
// `menuitemradio` named by its label with `data-thinking-option="<level or default>"`.
import type { KeyboardEvent as ReactKeyboardEvent, ReactElement, RefObject } from "react";
import { useCallback, useEffect, useId, useRef, useState } from "react";

import type { ThinkingView } from "../runtime/store";
import { ICON_SIZE, ICON_STROKE, IconCheck, IconChevronDown } from "./icons";
import { MENU_KEYDOWN_LISTENER_OPTIONS, nextMenuIndex } from "./menuModel";
import type { ThinkingOption } from "./thinkingModel";
import { effectiveLevel, THINKING_CHIP_TITLE, thinkingChipLabel, thinkingDataValue, thinkingOptions } from "./thinkingModel";

export interface ThinkingMenuProps {
  /** The rows, from `thinkingOptions`. */
  readonly options: readonly ThinkingOption[];
  /** An element whose whole subtree counts as INSIDE for the click-outside rule: the wrapper around
   * the chip's trigger AND this menu (`ui/ModeChip.tsx`'s `ModeMenuProps.anchorRef`, same reason). */
  readonly anchorRef: RefObject<HTMLElement | null>;
  /** A row was chosen; `null` is the Default row. */
  readonly onPick: (level: string | null) => void;
  /** Every way out calls this exactly once. `restoreFocus`: true for Escape, Tab and a pick, false
   * for a click outside. Must be referentially stable -- the listeners below are re-attached when it
   * changes. */
  readonly onClose: (restoreFocus: boolean) => void;
}

/** The menu itself. Mounted only while open, so "on mount" IS "on open", and exported so
 * `ThinkingChip.test.ts` can render its markup statically (a static render runs no effects). */
export function ThinkingMenu({ options, anchorRef, onPick, onClose }: ThinkingMenuProps): ReactElement {
  const itemRefs = useRef<(HTMLButtonElement | null)[]>([]);
  // The checked row at the moment the menu opened. A ref, not a dependency: focus moves ONCE, on open.
  const openedOn = useRef(options.findIndex((option) => option.checked));
  const baseId = useId();

  useEffect(() => {
    // APG: a radio menu opens with focus on the checked item, which is what lets the arrow keys work.
    itemRefs.current[Math.max(0, openedOn.current)]?.focus();
  }, []);

  // Click outside closes; Escape closes, in the capture phase and stopping propagation
  // (`ui/ModelChip.tsx`'s own ruling: the composer's bubble-phase Escape would otherwise also read it
  // as "interrupt the running turn").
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
    document.addEventListener("keydown", handleEscape, MENU_KEYDOWN_LISTENER_OPTIONS);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleEscape, MENU_KEYDOWN_LISTENER_OPTIONS);
    };
  }, [anchorRef, onClose]);

  function handleMenuKeyDown(event: ReactKeyboardEvent<HTMLDivElement>): void {
    if (event.key === "Tab") {
      // Tab leaves the menu: close it and hand focus back to the trigger, so the NEXT Tab continues
      // from the trigger rather than from a row that is about to unmount.
      event.preventDefault();
      onClose(true);
      return;
    }
    const current = itemRefs.current.findIndex((item) => item !== null && item === document.activeElement);
    const next = nextMenuIndex(current, event.key, options.length);
    if (next === null) {
      return;
    }
    event.preventDefault();
    itemRefs.current[next]?.focus();
  }

  return (
    <div
      role="menu"
      aria-label="thinking level"
      data-thinking-menu
      onKeyDown={handleMenuKeyDown}
      // Opens UPWARD, like every other popover anchored in the composer's bottom row: the row hugs the
      // bottom of the window. Narrower than the permission menu's 272px -- a row here is one word.
      className="absolute bottom-full left-0 z-20 mb-2 w-[208px] max-w-[calc(100vw-2rem)] rounded-[10px] border border-rule bg-surface-page p-1 shadow-popover"
    >
      {options.map((option, index) => {
        // The label and the hint are wired through `aria-labelledby`/`aria-describedby`, so a row's
        // accessible NAME is exactly its label ("Medium" finds one row, not also "Default · Medium")
        // and the Default row's "· Medium" is its description.
        const labelId = `${baseId}-${index}-label`;
        const hintId = `${baseId}-${index}-hint`;
        return (
          <button
            key={option.id}
            type="button"
            role="menuitemradio"
            aria-checked={option.checked}
            aria-labelledby={labelId}
            aria-describedby={option.hint !== null ? hintId : undefined}
            data-thinking-option={option.id}
            // Focus is moved programmatically (the open effect, `handleMenuKeyDown`), never by Tab --
            // Tab closes the menu -- so every row is out of the tab order.
            tabIndex={-1}
            ref={(element) => {
              itemRefs.current[index] = element;
            }}
            onClick={() => onPick(option.level)}
            // `focus-visible`, not `focus`: a pointer open (which moves focus onto the checked row for
            // the keyboard's sake) must not paint that row as if it had been chosen.
            className="flex w-full items-center gap-2 rounded-[6px] px-2.5 py-1.5 text-left outline-none transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-selected focus-visible:bg-surface-selected"
          >
            {/* One inline run -- "Default" then the muted " · Medium" -- so the row reads, and copies,
                as "Default · Medium". */}
            <span className="min-w-0 flex-1 truncate">
              <span id={labelId} className="text-[13px] leading-[18px] text-strong">
                {option.label}
              </span>
              {option.hint !== null ? (
                <span id={hintId} className="text-[12px] leading-[18px] text-muted">
                  {` · ${option.hint}`}
                </span>
              ) : null}
            </span>
            {option.checked ? <IconCheck size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-strong" /> : null}
          </button>
        );
      })}
    </div>
  );
}

export interface ThinkingChipProps {
  /** `thinkingViewFor(state)` verbatim (`runtime/reducer.ts`): the active session's levels, default and
   * stored choice, or `null` when there is no session or its model lists no levels -- rendered as NO
   * CHIP AT ALL, never a placeholder (`ui/ModelChip.tsx`'s empty-roster gate and `ui/ModeChip.tsx`'s
   * not-loaded gate, for a third absence). */
  readonly view: ThinkingView | null;
  /** A level was chosen (`null` is Default). `ui/App.tsx` dispatches `set_effort` and saves it. Called
   * for every pick, the level already shown included: an explicit Default must overwrite a stale
   * stored level the roster might list again later. */
  readonly onSelect: (level: string | null) => void;
}

export function ThinkingChip({ view, onSelect }: ThinkingChipProps): ReactElement | null {
  const [open, setOpen] = useState(false);
  // The wrapper around the trigger AND its menu: what `ThinkingMenu` treats as "inside" for its
  // click-outside rule.
  const anchorRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);

  // Referentially stable on purpose: `ThinkingMenu` re-attaches its document listeners whenever this
  // changes. Returning focus to the trigger is what makes "Escape / pick / Tab" land somewhere
  // sensible; a click outside leaves focus wherever the pointer put it.
  const closeMenu = useCallback((restoreFocus: boolean) => {
    setOpen(false);
    if (restoreFocus) {
      triggerRef.current?.focus();
    }
  }, []);

  // No levels (a session switch to a model that lists none): no chip, and no menu left open to
  // reappear if levels come back. Adjusted DURING RENDER, guarded so it re-renders at most once --
  // `ui/ModeChip.tsx`'s own pattern for a menu that must close with its chip. After every hook above.
  if (view === null || view.efforts.length === 0) {
    if (open) {
      setOpen(false);
    }
    return null;
  }
  const selected = effectiveLevel(view);

  function handlePick(level: string | null): void {
    onSelect(level);
    closeMenu(true);
  }

  function handleTriggerKeyDown(event: ReactKeyboardEvent<HTMLButtonElement>): void {
    // APG's menu button: the arrow keys open the menu too (Enter/Space already do, a plain
    // `<button>`'s own native click).
    if (!open && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      event.preventDefault();
      setOpen(true);
    }
  }

  return (
    <div ref={anchorRef} className="relative min-w-0">
      <button
        ref={triggerRef}
        type="button"
        data-thinking-chip
        data-thinking={thinkingDataValue(selected)}
        aria-label="thinking level"
        aria-haspopup="menu"
        aria-expanded={open}
        title={THINKING_CHIP_TITLE}
        onClick={() => setOpen((wasOpen) => !wasOpen)}
        onKeyDown={handleTriggerKeyDown}
        // The chip look it shares with `ui/ModeChip.tsx` and `ui/ModelChip.tsx`: borderless, 28px, fully
        // round, 12px, filling on hover and while open. `max-w-full` + the label's `truncate` let a
        // narrow window squeeze it rather than push the row out of the card.
        className={
          "flex h-[28px] max-w-full items-center gap-1 rounded-full px-2 text-[12px] text-body transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-selected " +
          (open ? "bg-surface-selected" : "")
        }
      >
        <span className="min-w-0 truncate font-medium">{thinkingChipLabel(selected)}</span>
        <IconChevronDown
          size={12}
          strokeWidth={ICON_STROKE}
          aria-hidden="true"
          // Flips to point back down at an open, upward menu: a state change, not a hover scale.
          className={"shrink-0 text-muted transition-transform duration-(--dur-fast) ease-(--ease) " + (open ? "rotate-180" : "")}
        />
      </button>
      {open ? <ThinkingMenu options={thinkingOptions(view)} anchorRef={anchorRef} onPick={handlePick} onClose={closeMenu} /> : null}
    </div>
  );
}
