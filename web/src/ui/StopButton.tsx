// The Stop button (Task 14, spec §6.3): the browser's own visible affordance for `turn/interrupt`
// -- the reason `Esc`'s web order can invert the TUI's composer-clear-first precedence (a human
// who wants to stop a turn has a button for it, not only a key). Pure presentation --
// `ui/Composer.tsx` decides WHETHER this renders at all (`canStop`, precomputed in `ui/App.tsx`
// from `steeringServed(connected)`), and this component makes no capability check of its own.
//
// No dedicated render-level test (the same rationale `ui/ConnectionBanner.tsx`'s own header doc
// states): a DOM assertion needs jsdom, which this project bans (Global Constraint 13). The gate
// this button renders behind is `runtime/steering.test.ts`'s `steeringServed`; the button
// actually appearing and actually sending `turn/interrupt` is Playwright's territory
// (`web/tests/e2e/steering.spec.ts`, flow 6).
import type { ReactElement } from "react";

export interface StopButtonProps {
  readonly onStop: () => void;
}

export function StopButton({ onStop }: StopButtonProps): ReactElement {
  // Never a red fill (both systems: colour is stroke/text for danger, never a block) -- a
  // bordered control whose danger reads as `--bad` text + border on hover.
  return (
    <button
      type="button"
      onClick={onStop}
      aria-label="stop"
      className="h-10 shrink-0 rounded-control border border-rule-strong px-4 font-label text-sm text-body transition-colors duration-(--dur-fast) ease-(--ease) hover:border-bad hover:text-bad"
    >
      Stop
    </button>
  );
}
