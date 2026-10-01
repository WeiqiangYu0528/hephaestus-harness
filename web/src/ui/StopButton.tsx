// The Stop button (Task 14, spec §6.3; restyled by docs/plans/ui-mac-native-plan.md T6): the
// browser's own visible affordance for `turn/interrupt` -- the reason `Esc`'s web order can invert
// the TUI's composer-clear-first precedence (a human who wants to stop a turn has a button for
// it, not only a key). Pure presentation -- `ui/Composer.tsx` decides WHETHER this renders at all
// (`canStop`, precomputed in `ui/App.tsx` from `steeringServed(connected)`), and this component
// makes no capability check of its own.
//
// The macOS-native look: a round 28px red button with a small white square, the one place the
// `--stop` token is used ("`--stop` is the Stop control and nothing else", the plan's colour
// roles). The square is drawn with a span rather than an icon so it stays the exact 9px the
// reference shows at any icon-set swap.
//
// Its markup is pinned with no DOM in `Composer.test.ts` (`renderToStaticMarkup`, the pattern that
// file's header describes) -- the button actually appearing and actually sending `turn/interrupt`
// is Playwright's territory (`web/tests/e2e/steering.spec.ts`, flow 6), which finds it by its
// accessible name, `/stop/i`, so `aria-label="stop"` is the contract here.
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
      title="Stop the running turn (Esc)"
      // `bg-stop` with `text-on-accent` ink (the square's own fill below): white on `--stop` clears
      // D11's 3.0:1 floor in both themes (`tokens.test.ts`). Hover dims a step rather than moving
      // the button.
      className="flex h-[28px] w-[28px] shrink-0 items-center justify-center rounded-full bg-stop transition-opacity duration-(--dur-fast) ease-(--ease) hover:opacity-90"
    >
      <span aria-hidden="true" className="block h-[9px] w-[9px] rounded-[2px] bg-on-accent" />
      {/* The accessible name is `aria-label` above; this text is the visually-hidden word the
          brief asks for, so a text-based lookup and a screen reader both still find "Stop". */}
      <span className="sr-only">Stop</span>
    </button>
  );
}
