// The mode chip (permission-modes-plan.md Task 9, permission-modes.md §12.1's Ruling P13):
// `ui/ModelChip.tsx` is the shape copied -- a compact mono pill in the composer strip -- but the
// INTERACTION is deliberately simpler than that chip's own upward popover-plus-roster: a
// `PermissionMode` has exactly two arms (`ask`/`plan`, refused-by-ruling a third,
// `wire/generated/PermissionMode.ts`'s own doc), so there is no roster to pick FROM -- a click
// (or Enter/Space, a plain `<button>`'s own native behaviour, "keyboard toggles" for free) simply
// asks for the OTHER one. `runtime/reducer.ts`'s `set_mode` case resolves which one that is
// (`TOGGLE_TARGET`) and refuses (never queues) the request while the ordinary slot is busy --
// this component never disables itself for any OTHER reason, mirroring `ui/Composer.tsx`'s own
// "always call through, let the reducer say no" stance for the attach button.
//
// ui-product-pass.md's two motion/colour rules, both load-bearing here (permission-modes.md
// §12.1 cites both by line number): "**heat means happening/do, steel means where/what**"
// (`:48-49`) -- a permission mode is a STANDING condition, not something happening, so this chip
// is rendered in `--steel`, never `--heat`; and "**Nothing else moves**" (`:135-137`) -- no
// animation beyond the same hover colour transition `ModelChip`'s own pill already uses.
import type { ReactElement } from "react";

import type { PermissionMode } from "../wire/generated/PermissionMode";

/** `PermissionMode` -> its bare word -- a total, mapped-type record over the two-arm wire enum
 * (Global Constraint 22 of permission-modes-plan.md), so a third arm is a TYPE ERROR here, not a
 * silently missing label. A SEPARATE record from `ui/Transcript.tsx`'s own
 * `PERMISSION_MODE_LABEL` (that file's own doc explains why: Constraint 22 asks for a fixed
 * closed set at EACH review surface, not one string shared across two different affordances) --
 * this one backs {@link modeChipLabel}'s own three-label set (`ask`/`plan`/`plan · next turn`,
 * `Transcript.tsx`'s own citation of this file). */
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
  /** Dispatches `set_mode` (`runtime/reducer.ts`) -- the reducer resolves the toggle target
   * itself, so this callback takes no argument. */
  readonly onToggle: () => void;
}

export function ModeChip({ mode, pendingTo, disabled, onToggle }: ModeChipProps): ReactElement | null {
  // Ruling P7 / Constraint 10: a session whose mode this client has not learned yet renders
  // NOTHING -- not a placeholder, not a guessed default. `ModelChip`'s own empty-roster gate
  // (Constraint 2) is the precedent for "no chip at all," restated here for a different absence.
  if (mode === null) {
    return null;
  }
  return (
    <button
      type="button"
      data-mode-chip
      data-mode={mode}
      data-mode-pending={pendingTo !== null ? "true" : "false"}
      disabled={disabled}
      onClick={onToggle}
      title="permission mode — click to toggle"
      // The mockups' mono pill, `ModelChip`'s own shape (999px radius, strong rule, raised card
      // surface) -- `text-steel`, never a heat token, per this file's own header doc. Disabled
      // dims the same way `Composer.tsx`'s own Send button does (`disabled:opacity-40`), the one
      // codebase-wide convention for "refused, not merely quiet."
      className="flex items-center gap-1.5 rounded-full border border-rule-strong bg-surface-card px-3 py-1 font-label text-[11px] text-steel transition-colors duration-(--dur-fast) ease-(--ease) hover:text-strong disabled:opacity-40"
    >
      {modeChipLabel(mode, pendingTo)}
    </button>
  );
}
