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
  return (
    <button
      type="button"
      onClick={onStop}
      aria-label="stop"
      className="h-10 shrink-0 rounded-sm border border-status-red/50 bg-status-red/15 px-4 text-sm font-medium text-status-red hover:bg-status-red/25"
    >
      Stop
    </button>
  );
}
