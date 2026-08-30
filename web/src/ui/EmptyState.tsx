// The three (really four, see `runtime/entry.ts`'s own doc) honest-empty screens Task 10's
// "no gate screen" ruling still needs somewhere to go: no workspace, no provider, an entry
// failure, and -- a distinct fourth sentence, checked separately by `App.tsx` -- no composer
// because `TurnExecution` is unserved. Nothing here fabricates a fact (Global Constraint 10):
// every sentence comes from `runtime/store`'s own selectors, never composed in this component.
import type { ReactElement } from "react";

import type { EntryNotice } from "../runtime/store";

export interface EmptyStateProps {
  readonly notice: EntryNotice;
}

export function EmptyState({ notice }: EmptyStateProps): ReactElement {
  return (
    <section aria-label="empty-state" data-testid="empty-state" className="flex flex-1 items-center justify-center px-8">
      <div className="max-w-md text-center">
        <span aria-hidden="true" className="mb-4 inline-block h-2.5 w-2.5 rounded-full bg-forge-500" />
        <p className="text-balance text-forge-300">{notice.sentence}</p>
      </div>
    </section>
  );
}
