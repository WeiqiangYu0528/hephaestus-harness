// The permission picker (permission-modes-plan.md Task 9, permission-modes.md §12.1's Ruling P13;
// the third arm is auto-mode-plan.md Task 9, auto-mode.md §8.6; the dropdown is
// docs/plans/ui-mac-native-plan.md D8/T6): a borderless chip in the composer's bottom row -- a
// lock, the mode's name and a chevron -- that opens a small menu of the three modes, each with a
// one-line description. It used to be a bare button that cycled `ask -> auto -> plan -> ask` on
// every click; naming the mode you want is what a picker is for, and `runtime/reducer.ts`'s
// `set_mode` case gained an optional `target` for exactly this (T1b). Choosing a mode calls
// `onSetMode(target)`; `onToggle` (the old cycle) is only the fallback for a host that does not
// thread `onSetMode`. The reducer still refuses (never queues) a request while the ordinary slot
// is busy, and this component never disables itself for any OTHER reason, mirroring
// `ui/Composer.tsx`'s own "always call through, let the reducer say no" stance for the attach
// button.
//
// The menu is the WAI-ARIA menu-button pattern, built the way `ui/Menu.tsx` (the header's ⋯ menu)
// builds it: three `menuitemradio` rows, focus moves onto the checked one when it opens, ArrowUp/
// ArrowDown wrap and Home/End jump (`menuModel.ts`'s `nextMenuIndex`, the shared model), Enter and
// Space activate through each row's own native `<button>` click, and Tab, a pick and a click
// outside all close it. Escape is a CAPTURE-phase document listener that stops propagation --
// `ui/ModelChip.tsx`'s own precedent (read its comment): `ui/Composer.tsx`'s Escape handler would
// otherwise read the same keypress as "interrupt the running turn", and a human dismissing a menu
// must never stop one.
//
// The honesty statement for `auto` ("Pushed work is safe; local history is not protected",
// auto-mode.md §8.4/§8.6) is repeated at every surface that describes Auto, and this menu is one:
// each row's tooltip carries the full sentence, the same text the chip's own tooltip carries when
// Auto is the active mode.
import type { KeyboardEvent as ReactKeyboardEvent, ReactElement, RefObject } from "react";
import { useCallback, useEffect, useId, useRef, useState } from "react";

import type { PermissionMode } from "../wire/generated/PermissionMode";
import { ICON_SIZE, ICON_STROKE, IconCheck, IconChevronDown, IconLock, IconUnlock } from "./icons";
import { MENU_KEYDOWN_LISTENER_OPTIONS, nextMenuIndex } from "./menuModel";

/** `PermissionMode` -> its bare word -- a total, mapped-type record over the three-arm wire enum
 * (Global Constraint 22 of permission-modes-plan.md), so a fourth arm is a TYPE ERROR here, not a
 * silently missing label. A SEPARATE record from `ui/Transcript.tsx`'s own
 * `PERMISSION_MODE_LABEL` (that file's own doc explains why: Constraint 22 asks for a fixed
 * closed set at EACH review surface, not one string shared across two different affordances) --
 * this one backs {@link modeChipLabel}'s own three-label set (`ask`/`plan`/`plan · next turn`,
 * `Transcript.tsx`'s own citation of this file) and the menu rows' names.
 *
 * Lower-case on purpose: these are the strings `data-mode`'s neighbours and the e2e suite read
 * (`permission-modes.spec.ts` asserts the chip's text is `ask`), so the DOM text stays exactly
 * this; the capital the macOS look wants is applied by CSS (`first-letter:uppercase`) where the
 * word is drawn. */
const MODE_LABEL: { readonly [K in PermissionMode]: string } = {
  ask: "ask",
  plan: "plan",
  auto: "auto",
};

/** The chip's own text (permission-modes.md §12.1: *"the chip reads `ask` or `plan`... and
 * `plan · next turn` while `pending`"*, spec §7.1) -- **a chip names the state it is in, not the
 * action it performs** (that section's own naming rule), so this is never "Enter plan mode" or
 * similar. `pendingTo === null` is the ordinary case (`MODE_LABEL[mode]` alone); a non-null
 * `pendingTo` names the OUTSTANDING request's own target (`AppState.modePendingTo`'s own doc:
 * `mode` itself stays unchanged while pending, per §5.3's fold rule), so the suffix always
 * follows the TARGET's own label, not the mode still nominally in force -- the worked example is
 * `ask` -> `plan` mid-turn, which reads "plan · next turn," but the mapping is total over both
 * directions, not hard-coded to that one case. */
export function modeChipLabel(mode: PermissionMode, pendingTo: PermissionMode | null): string {
  return pendingTo === null ? MODE_LABEL[mode] : `${MODE_LABEL[pendingTo]} · next turn`;
}

/** What each mode DOES, in the full sentence the chip's tooltip and the menu rows' tooltips share
 * (auto-mode-plan.md Task 9, auto-mode.md §8.6): a total record over the three arms, so a fourth
 * is a TYPE ERROR here too. Every arm's own sentence, verbatim (spec §8.6, this plan's own Task 9
 * text): `auto`'s carries the one honesty statement auto-mode.md repeats at every surface that
 * describes Auto -- *"Pushed work is safe; local history is not protected"* (§8.4's prelude,
 * §10.4, this tooltip) -- because Auto sandboxes writes to the project and the temp dir, denies
 * the network, and makes `.git/hooks`/`.git/config` read-only, but does **not** protect `.git`
 * itself from a destructive command it still runs unasked (Q5, ratified 2026-09-24: local git
 * history is destructible in Auto, claude-code's own precedent). */
const MODE_DETAIL: { readonly [K in PermissionMode]: string } = {
  ask: "commands off the allowlist wait for your approval",
  auto: "shell commands run without asking, sandboxed: writes only in this project and the temp dir, .git hooks/config read-only, no network. Pushed work is safe; local history is not protected",
  plan: "read-only",
};

/** The chip's `title` tooltip: a total record over the CURRENT effective mode
 * ({@link ModeChipProps.mode}, never `pendingTo` -- the tooltip describes what is true right now,
 * exactly like `data-mode` below), so a fourth `PermissionMode` arm is a TYPE ERROR here as well.
 * `· click to change` closes every arm, the same affordance hint every arm already carried (the
 * click now opens the picker rather than cycling, which the hint still describes truthfully). The
 * strings it composes are byte-for-byte the ones this chip has always carried -- `ModeChip.test.ts`
 * and `permission-modes.spec.ts` both read them. */
const MODE_TITLE: { readonly [K in PermissionMode]: string } = {
  ask: `permission mode: ask — ${MODE_DETAIL.ask} · click to change`,
  auto: `permission mode: auto — ${MODE_DETAIL.auto} · click to change`,
  plan: `permission mode: plan — ${MODE_DETAIL.plan} · click to change`,
};

/** One menu row's one-line description (docs/plans/ui-mac-native-plan.md T6's own three
 * sentences). Deliberately short: the long form, with the sandbox specifics, is
 * {@link MODE_DETAIL}, carried as the row's tooltip. A total record. */
const MODE_BLURB: { readonly [K in PermissionMode]: string } = {
  ask: "asks before risky actions",
  plan: "read-only planning",
  auto: "sandboxed, no network",
};

/** Which glyph leads the chip: a closed lock while the harness is still holding the line (`ask`
 * waits for approval, `plan` cannot write at all), an open one in `auto`, where shell commands run
 * unasked. A total record, so a fourth arm must pick a side. */
const MODE_ICON: { readonly [K in PermissionMode]: "lock" | "unlock" } = {
  ask: "lock",
  plan: "lock",
  auto: "unlock",
};

/** The menu's row order, as a total record of positions (so a fourth `PermissionMode` arm is a
 * TYPE ERROR, not a silently missing row). The order is the plan's own listing -- Ask, Plan, Auto:
 * the safe default first, the widening arm last -- and is NOT the reducer's `ask -> auto -> plan`
 * cycle, which is a click-through order, not a reading order. */
const MODE_MENU_POSITION: { readonly [K in PermissionMode]: number } = {
  ask: 0,
  plan: 1,
  auto: 2,
};

/** The three modes in menu order -- keyboard order too (`nextMenuIndex` walks this list). Sorted
 * explicitly by position, never left to `Object.keys` order, so the sequence is a stated fact
 * rather than an accident of how the record above happens to be written.
 *
 * PROVENANCE: NONE -- a presentation order, not a measured value: the plan's own listing for the
 * menu (docs/plans/ui-mac-native-plan.md T6: Ask, Plan, Auto), derived from
 * {@link MODE_MENU_POSITION} above. */
export const MODE_MENU_ORDER: readonly PermissionMode[] = (Object.keys(MODE_MENU_POSITION) as PermissionMode[]).sort(
  (a, b) => MODE_MENU_POSITION[a] - MODE_MENU_POSITION[b],
);

/** Which glyph a mode's chip leads with -- the pure half of the icon choice, so a test can pin it
 * with no renderer. */
export function modeIconKind(mode: PermissionMode): "lock" | "unlock" {
  return MODE_ICON[mode];
}

/** One menu row's every fact, and nothing else (the same discipline `ui/ModelChip.tsx`'s
 * `ModelRowFacts` applies): the render side draws these and decides nothing. */
export interface ModeMenuRow {
  readonly mode: PermissionMode;
  /** The row's name, `modeChipLabel`'s own word for the mode. */
  readonly label: string;
  /** The one-line description under the name. */
  readonly description: string;
  /** The row's tooltip: the full sentence, honesty statement included for `auto`. */
  readonly title: string;
  /** Whether this is the mode the picker currently stands on -- see {@link modeMenuRows}. */
  readonly checked: boolean;
}

/** The menu's three rows in order, with `selected` marked checked. `selected` is the mode the
 * chip's own label names: the pending target while a change is outstanding, the mode in force
 * otherwise (`pendingTo ?? mode` -- the same expression `runtime/reducer.ts`'s `set_mode` uses to
 * decide that naming it again is a silent no-op), so the check always sits on the row the label
 * already says. */
export function modeMenuRows(selected: PermissionMode): readonly ModeMenuRow[] {
  return MODE_MENU_ORDER.map((mode) => ({
    mode,
    label: MODE_LABEL[mode],
    description: MODE_BLURB[mode],
    title: `permission mode: ${mode} — ${MODE_DETAIL[mode]}`,
    checked: mode === selected,
  }));
}

/** What choosing a row asks the host to do. Data, not a callback, so a test can pin the decision
 * with no renderer -- {@link ModeChip}'s `handlePick` is the one place that turns it into a call. */
export type ModePick =
  | { readonly kind: "set"; readonly target: PermissionMode }
  | { readonly kind: "toggle" }
  | { readonly kind: "none" };

/** The pick decision. Choosing the mode the chip already stands on (`pendingTo ?? mode`) is
 * `none` -- the reducer would silently refuse it anyway, and not dispatching keeps a no-op from
 * costing a round trip. Otherwise `set` when the host threads `onSetMode`; the OLD `toggle` only
 * when it does not (`canSet` false), where the cycle is the one affordance left -- a lossy
 * fallback, since the cycle's next mode is not necessarily the one chosen, kept so a host that
 * predates the picker still changes mode rather than silently doing nothing. */
export function modePickFor(
  mode: PermissionMode,
  pendingTo: PermissionMode | null,
  target: PermissionMode,
  canSet: boolean,
): ModePick {
  if (target === (pendingTo ?? mode)) {
    return { kind: "none" };
  }
  return canSet ? { kind: "set", target } : { kind: "toggle" };
}

export interface ModeChipProps {
  /** `AppState.mode` verbatim (Constraint 10: no invented/re-derived value) -- `null` means "this
   * session's mode is not loaded yet" (Ruling P7), rendered as NO CHIP AT ALL, never a guessed
   * `"ask"` (this task's own "Tests first" item 3: "rendering nothing, not rendering `ask`"). */
  readonly mode: PermissionMode | null;
  /** `AppState.modePendingTo` verbatim -- non-`null` while a requested change has not taken
   * effect yet (permission-modes.md §7.1). */
  readonly pendingTo: PermissionMode | null;
  /** `isOrdinarySlotBusy(state)` (`runtime/reducer.ts`, exported for exactly this) -- the ONE
   * reason this chip disables itself; `ui/App.tsx` computes it once and threads it down the same
   * way it already threads `models`/`skillsCatalog` (Constraint 14). */
  readonly disabled: boolean;
  /** Dispatches `set_mode` with no target (`runtime/reducer.ts`) -- the reducer resolves the next
   * mode in its fixed cycle itself, so this callback takes no argument. Only the FALLBACK now:
   * used when `onSetMode` is absent (see {@link modePickFor}). */
  readonly onToggle: () => void;
  /** Dispatches `set_mode` with `target` (ui-mac-native-plan.md T1b/T3): the picker form. OPTIONAL
   * because it was added to the shell's props ahead of this component; `ui/App.tsx` threads it
   * through `ui/Composer.tsx`, which passes it on as-is -- hence the explicit `| undefined`
   * (`exactOptionalPropertyTypes` would otherwise refuse an absent value forwarded by name). */
  readonly onSetMode?: ((target: PermissionMode) => void) | undefined;
}

/** The glyph in front of the label. 14px, a step under the 16px the app's other icons use, to sit
 * beside 12px type; decorative, so `aria-hidden` -- the label next to it is the name. */
function ModeIcon({ mode }: { readonly mode: PermissionMode }): ReactElement {
  const Icon = modeIconKind(mode) === "unlock" ? IconUnlock : IconLock;
  return <Icon size={14} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-body" />;
}

export interface ModeMenuProps {
  /** The mode whose row is checked -- see {@link modeMenuRows}. */
  readonly selected: PermissionMode;
  /** An element whose whole subtree counts as INSIDE for the click-outside rule: the wrapper
   * around the chip's trigger AND this menu. Without it a click on the trigger itself would read
   * as "outside" -- close on mousedown, then the trigger's own click would re-open it. */
  readonly anchorRef: RefObject<HTMLElement | null>;
  readonly onPick: (target: PermissionMode) => void;
  /** Every way out calls this exactly once. `restoreFocus`: true for Escape, Tab and a pick (the
   * keyboard user must land on the trigger again), false for a click outside, where focus has
   * already gone to whatever the pointer chose. Must be referentially stable -- the listeners
   * below are re-attached when it changes. */
  readonly onClose: (restoreFocus: boolean) => void;
}

/** The menu itself. Mounted only while open, so "on mount" IS "on open" -- the same lifetime
 * `ui/Menu.tsx` and `ui/ModelChip.tsx`'s own listeners have -- and exported so `ModeChip.test.ts`
 * can render its markup statically (a static render runs no effects, so the focus move and the
 * listeners below are not exercised there, only the structure). */
export function ModeMenu({ selected, anchorRef, onPick, onClose }: ModeMenuProps): ReactElement {
  const rows = modeMenuRows(selected);
  const itemRefs = useRef<(HTMLButtonElement | null)[]>([]);
  // The checked row at the moment the menu opened. A ref, not a dependency: focus moves ONCE, on
  // open, and a later change of `selected` (a pending request landing) must not pull focus back.
  const openedOn = useRef(selected);
  const baseId = useId();

  useEffect(() => {
    // APG: a radio menu opens with focus on the checked item, which is what lets the arrow keys
    // work with no further Tab.
    itemRefs.current[Math.max(0, MODE_MENU_ORDER.indexOf(openedOn.current))]?.focus();
  }, []);

  // Click outside closes; Escape closes. THE ESCAPE LISTENER IS CAPTURE-PHASE AND STOPS
  // PROPAGATION, `ui/ModelChip.tsx`'s own ruling (read its comment): `ui/Composer.tsx`'s bubble-
  // phase Escape handler would otherwise also read this keypress as "interrupt the running turn".
  // A document-level listener, not the menu's own `onKeyDown`, because focus may be anywhere (a
  // pointer open leaves it on the trigger until the effect above runs, and a click on the menu's
  // padding moves it to the body).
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
      // Tab leaves the menu: close it and hand focus back to the trigger, so the NEXT Tab
      // continues from the trigger rather than from a row that is about to unmount.
      event.preventDefault();
      onClose(true);
      return;
    }
    const current = itemRefs.current.findIndex((item) => item !== null && item === document.activeElement);
    const next = nextMenuIndex(current, event.key, rows.length);
    if (next === null) {
      return;
    }
    event.preventDefault();
    itemRefs.current[next]?.focus();
  }

  return (
    <div
      role="menu"
      aria-label="permission mode"
      data-mode-menu
      onKeyDown={handleMenuKeyDown}
      // Opens UPWARD, like every other popover anchored in the composer's bottom row
      // (`ui/ModelChip.tsx`, `ui/SkillMenu.tsx`): the row hugs the bottom of the window.
      className="absolute bottom-full left-0 z-20 mb-2 w-[272px] max-w-[calc(100vw-2rem)] rounded-[10px] border border-rule bg-surface-page p-1 shadow-popover"
    >
      {rows.map((row, index) => {
        // The name and the description are wired through `aria-labelledby`/`aria-describedby`, so a
        // row's accessible NAME is exactly its mode word and the sentence under it is its
        // description -- not one run-on string a role+name lookup has to substring-match.
        const labelId = `${baseId}-${row.mode}-label`;
        const descriptionId = `${baseId}-${row.mode}-description`;
        return (
          <button
            key={row.mode}
            type="button"
            role="menuitemradio"
            aria-checked={row.checked}
            aria-labelledby={labelId}
            aria-describedby={descriptionId}
            data-mode-option={row.mode}
            title={row.title}
            // Focus is moved programmatically (the open effect, `handleMenuKeyDown`), never by Tab
            // -- Tab closes the menu -- so every row is out of the tab order.
            tabIndex={-1}
            ref={(element) => {
              itemRefs.current[index] = element;
            }}
            onClick={() => onPick(row.mode)}
            // `focus-visible`, not `focus`: the same highlight for a keyboard user, but a pointer
            // open (which moves focus onto the checked row for the keyboard's sake) does not paint
            // that row as if it had been chosen. `outline-none`: the fill IS the focus indicator
            // here, the way a native menu's highlight is.
            className="flex w-full items-center gap-2 rounded-[6px] px-2.5 py-1.5 text-left outline-none transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-selected focus-visible:bg-surface-selected"
          >
            <span className="flex min-w-0 flex-1 flex-col">
              <span id={labelId} className="text-[13px] leading-[18px] text-strong first-letter:uppercase">
                {row.label}
              </span>
              <span id={descriptionId} className="text-[12px] leading-[16px] text-muted first-letter:uppercase">
                {row.description}
              </span>
            </span>
            {row.checked ? <IconCheck size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-strong" /> : null}
          </button>
        );
      })}
    </div>
  );
}

export function ModeChip({ mode, pendingTo, disabled, onToggle, onSetMode }: ModeChipProps): ReactElement | null {
  const [open, setOpen] = useState(false);
  // The wrapper around the trigger AND its menu: what `ModeMenu` treats as "inside" for its
  // click-outside rule (see `ModeMenuProps.anchorRef`).
  const anchorRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);

  // Referentially stable on purpose: `ModeMenu` re-attaches its document listeners whenever this
  // changes. Returning focus to the trigger is what makes "Escape / pick / Tab" land somewhere
  // sensible; a click outside leaves focus wherever the pointer put it.
  const closeMenu = useCallback((restoreFocus: boolean) => {
    setOpen(false);
    if (restoreFocus) {
      triggerRef.current?.focus();
    }
  }, []);

  // A menu left open while the chip becomes disabled (a turn starting somewhere else) closes
  // instead of offering rows the reducer would only refuse. Adjusted DURING RENDER -- React's own
  // "you might not need an effect" pattern, `ui/Composer.tsx`'s render-time reset block explains
  // why -- and guarded, so it re-renders at most once.
  if (open && disabled) {
    setOpen(false);
  }

  // Ruling P7 / Constraint 10: a session whose mode this client has not learned yet renders
  // NOTHING -- not a placeholder, not a guessed default. `ModelChip`'s own empty-roster gate
  // (Constraint 2) is the precedent for "no chip at all," restated here for a different absence.
  // (After every hook above: the rules of hooks, not a style choice.)
  if (mode === null) {
    return null;
  }
  // Non-null from here on, as a `const` so the narrowing survives into the handlers below.
  const current: PermissionMode = mode;

  function handlePick(target: PermissionMode): void {
    const pick = modePickFor(current, pendingTo, target, onSetMode !== undefined);
    if (pick.kind === "set") {
      onSetMode?.(pick.target);
    } else if (pick.kind === "toggle") {
      onToggle();
    }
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
    <div ref={anchorRef} className="relative shrink-0">
      <button
        ref={triggerRef}
        type="button"
        data-mode-chip
        data-mode={mode}
        data-mode-pending={pendingTo !== null ? "true" : "false"}
        disabled={disabled}
        onClick={() => setOpen((wasOpen) => !wasOpen)}
        onKeyDown={handleTriggerKeyDown}
        title={MODE_TITLE[mode]}
        aria-haspopup="menu"
        aria-expanded={open}
        // The chip look it shares with `ui/ModelChip.tsx`'s trigger: borderless, 28px, fully round,
        // 12px, filling on hover. Disabled dims the way every refused control in this codebase
        // does (`disabled:opacity-40`) and drops the hover fill, so a busy chip does not invite a
        // click it will not take.
        className={
          "flex h-[28px] items-center gap-1 rounded-full px-2 text-[12px] text-body transition-colors duration-(--dur-fast) ease-(--ease) enabled:hover:bg-surface-selected disabled:opacity-40 " +
          (open ? "bg-surface-selected" : "")
        }
      >
        <ModeIcon mode={mode} />
        <span className="font-medium first-letter:uppercase">{modeChipLabel(mode, pendingTo)}</span>
        <IconChevronDown
          size={12}
          strokeWidth={ICON_STROKE}
          aria-hidden="true"
          // Flips to point back down at an open, upward menu: a state change, not a hover scale.
          className={"shrink-0 text-muted transition-transform duration-(--dur-fast) ease-(--ease) " + (open ? "rotate-180" : "")}
        />
      </button>
      {open ? <ModeMenu selected={pendingTo ?? mode} anchorRef={anchorRef} onPick={handlePick} onClose={closeMenu} /> : null}
    </div>
  );
}
