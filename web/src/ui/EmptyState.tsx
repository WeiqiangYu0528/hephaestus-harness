// The three (really four, see `runtime/entry.ts`'s own doc) honest-empty screens Task 10's
// "no gate screen" ruling still needs somewhere to go: no workspace, no provider, an entry
// failure, and -- a distinct fourth sentence, checked separately by `App.tsx` -- no composer
// because `TurnExecution` is unserved. Nothing here fabricates a fact (Global Constraint 10):
// every sentence comes from `runtime/store`'s own selectors, never composed in this component.
import type { ReactElement } from "react";

import type { EntryNotice } from "../runtime/store";

export interface EmptyStateProps {
  readonly notice: EntryNotice;
  /** Maintainer ruling (2026-08-30): the three terminal entry states (`no_workspace`/
   * `no_provider`/`failed`) now render this notice ALONGSIDE a live transcript and composer
   * (`ui/App.tsx`'s own branch) rather than as the pane's only content -- `flex-1` centering
   * would fight those siblings for the same vertical space. `compact` drops that sizing for a
   * plain banner instead, without touching the wording or the OTHER call site
   * (`noComposerNotice`, still this component's sole caller when the pane truly has nothing
   * else to show, still centered exactly as before -- `compact` defaults to `false`). */
  readonly compact?: boolean;
  /** Fix 2b: renders a "Check again" button beside the sentence, dispatching
   * `{ type: "retry_entry" }` (`runtime/reducer.ts`). `undefined` -- the default, at every call
   * site except `ui/App.tsx`'s `no_provider` one -- renders no button at all: `no_workspace`/
   * `failed` have nothing a click could fix, and the OTHER call site (`noComposerNotice`) is
   * not about a provider at all. `ui/App.tsx` is the one place that decides which
   * `EntryNotice` this is, mirroring how it already narrows `models`/`currentModelName`
   * (Constraint 14: this component itself never inspects `EntryState`). */
  readonly onCheckAgain?: (() => void) | undefined;
}

export function EmptyState({ notice, compact = false, onCheckAgain }: EmptyStateProps): ReactElement {
  return (
    <section
      aria-label="empty-state"
      data-testid="empty-state"
      className={compact ? "shrink-0 border-b border-rule bg-surface-page px-8 py-4" : "flex flex-1 items-center justify-center px-8"}
    >
      {/* The callout grammar: a raised, ruled card whose left edge carries a full-strength
          role colour -- these sentences are exactly the notices that grammar exists for.
          ui-product-pass.md U2 makes that edge `--steel`, not heat: an honest-empty notice
          ("no provider is configured") states WHERE this client stands, and the plan's rule
          keeps heat for what is happening. The one control inside it -- "Check again", a real
          action -- is what takes the heat, on hover. Left-aligned: an edge-ruled callout reads
          from its rule. */}
      <div
        className={
          "rounded-card border border-rule border-l-[3px] border-l-steel bg-surface-card px-4 py-3 text-left " +
          (compact ? "mx-auto max-w-2xl" : "max-w-md")
        }
      >
        <p className="font-body text-sm text-body">{notice.sentence}</p>
        {onCheckAgain !== undefined ? (
          <button
            type="button"
            onClick={onCheckAgain}
            className="mt-3 rounded-control border border-rule-strong px-2 py-1 font-label text-xs tracking-wide text-body uppercase transition-colors duration-(--dur-fast) ease-(--ease) hover:border-heat hover:text-strong"
          >
            Check again
          </button>
        ) : null}
      </div>
    </section>
  );
}
