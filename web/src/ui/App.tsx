// The shell: the connection banner, the `data-*` root (`constants.ts`'s `DATA_ATTRIBUTES`, spec
// §10.3 mechanism 3), and the chat-first entry sequence's own screen, the transcript, and the
// composer -- REPLACED by the approval takeover while a request is pending (Task 13's own
// ruling, spec §7.1). No gate screen, no cwd/model prompt (spec §6.1 as amended by gui.md §7.6):
// the app loads straight into a conversation, or into one of the honest-empty notices
// `runtime/entry.ts`/`runtime/reducer.ts` compute -- never a picker.
//
// `dataAttributesFor` stays a pure function of `AppState`, split out so it can be asserted on
// directly with no DOM (the coordinator's Batch W3 addendum #7); `App`'s own render is
// Playwright's territory (`web/tests/e2e/entry.spec.ts`, `chat.spec.ts`, `approvals.spec.ts`,
// `steering.spec.ts`).
import type { ReactElement } from "react";

import { DATA_ATTRIBUTES } from "../constants";
import type { AppState, Store } from "../runtime/store";
import { attemptsOf, canStopButton, echoAttribute, entryNoticeFor, noComposerNoticeFor, turnIsRunning } from "../runtime/store";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import { ApprovalTakeover } from "./ApprovalTakeover";
import { Composer } from "./Composer";
import { ConnectionBanner } from "./ConnectionBanner";
import { EmptyState } from "./EmptyState";
import { Transcript } from "./Transcript";
import { useStore } from "./useStore";

export function dataAttributesFor(state: AppState): Record<string, string> {
  return {
    [DATA_ATTRIBUTES.connection]: state.connection.type,
    [DATA_ATTRIBUTES.attempts]: String(attemptsOf(state.connection)),
    // F9 fix (design, adversarial review 2026-08-29): `turnIsRunning`, not the raw slot flag
    // `state.turn` -- a turn another connected client started must render "running" here too
    // (it is derived from the event stream's own `TurnStarted`/`TurnEnded`, not from whether
    // THIS tab happens to have its own `turn/submit` outstanding).
    [DATA_ATTRIBUTES.turn]: turnIsRunning(state) ? "running" : "idle",
    [DATA_ATTRIBUTES.echo]: echoAttribute(state.chat),
    // Task 13's own small necessary widening of this file (neither task's file list names
    // `ui/App.tsx`, but Constraint 23 mechanism 3 lists `data-approval` as one of the hooks
    // Playwright's auto-retrying assertions target, and this is the one place `dataAttributesFor`
    // lives -- the same shape as Task 9's `SupervisorDeps` widening). `"open"` once a request is
    // queued (front or merely behind another), the honest `"none"` otherwise.
    [DATA_ATTRIBUTES.approval]: state.approvals.length > 0 ? "open" : "none",
    [DATA_ATTRIBUTES.seqHigh]: String(state.seqHigh ?? 0),
  };
}

export interface AppProps {
  readonly store: Store;
}

export function App({ store }: AppProps): ReactElement {
  const state = useStore(store);
  const entryNotice = entryNoticeFor(state.entry);
  const noComposerNotice = noComposerNoticeFor(state.connected, state.entry);
  const pending = state.approvals[0];

  function decide(decision: ApprovalDecision): void {
    store.dispatch({ type: "approval_decide", decision });
  }

  return (
    <div {...dataAttributesFor(state)}>
      <ConnectionBanner status={state.connection} onRetry={() => store.dispatch({ type: "retry_now" })} />
      {entryNotice !== null ? (
        <EmptyState notice={entryNotice} />
      ) : (
        <>
          <Transcript items={state.chat.items()} />
          {pending !== undefined ? (
            // Task 13's ruling: the composer is not disabled beside a takeover, it is GONE --
            // this branch is the whole enforcement of that; `Composer` is never mounted
            // alongside `ApprovalTakeover`.
            <ApprovalTakeover pending={pending} queuedCount={state.approvals.length - 1} onDecide={decide} />
          ) : noComposerNotice !== null ? (
            <EmptyState notice={noComposerNotice} />
          ) : (
            <Composer
              running={turnIsRunning(state)}
              canStop={canStopButton(state)}
              turnRunningSince={state.turnRunningSince}
              onSubmit={(text) => store.dispatch({ type: "submit_turn", text })}
              onInterrupt={() => store.dispatch({ type: "interrupt_turn" })}
            />
          )}
        </>
      )}
    </div>
  );
}
