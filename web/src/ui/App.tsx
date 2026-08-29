// The shell (Task 7's own scope fence): the connection banner, the `data-*` root
// (`constants.ts`'s `DATA_ATTRIBUTES`, declared once, spec §10.3 mechanism 3), and an empty
// transcript region -- nothing else yet. No supervisor, no session creation, no chat log: those
// are later tasks' own files (Constraint 26).
//
// `dataAttributesFor` is split out as a pure function so it can be asserted on directly, with
// no DOM, per the coordinator's Batch W3 addendum #7 (App.tsx's own render is Task 8's
// Playwright territory).
import type { ReactElement } from "react";

import { DATA_ATTRIBUTES } from "../constants";
import type { AppState, Store } from "../runtime/store";
import { attemptsOf } from "../runtime/store";
import { ConnectionBanner } from "./ConnectionBanner";
import { useStore } from "./useStore";

export function dataAttributesFor(state: AppState): Record<string, string> {
  return {
    [DATA_ATTRIBUTES.connection]: state.connection.type,
    [DATA_ATTRIBUTES.attempts]: String(attemptsOf(state.connection)),
    // Static placeholders: turn/echo/approval/seq-high have no real value until session
    // creation (Task 10), turn submission, approvals, and a chat projection exist respectively.
    // The NAMES are declared once, here, per this task's own text -- every later task extends
    // this object rather than inventing a new attribute elsewhere.
    [DATA_ATTRIBUTES.turn]: "idle",
    [DATA_ATTRIBUTES.echo]: "none",
    [DATA_ATTRIBUTES.approval]: "none",
    [DATA_ATTRIBUTES.seqHigh]: "0",
  };
}

export interface AppProps {
  readonly store: Store;
}

export function App({ store }: AppProps): ReactElement {
  const state = useStore(store);
  return (
    <div {...dataAttributesFor(state)}>
      <ConnectionBanner status={state.connection} onRetry={() => store.dispatch({ type: "retry_now" })} />
      <section aria-label="transcript" />
    </div>
  );
}
