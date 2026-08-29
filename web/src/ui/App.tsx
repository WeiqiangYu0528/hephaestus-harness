// The shell: the connection banner, the `data-*` root (`constants.ts`'s `DATA_ATTRIBUTES`, spec
// §10.3 mechanism 3), and -- as of Task 10/11 -- the chat-first entry sequence's own screen, the
// transcript, and a minimal composer. No gate screen, no cwd/model prompt (spec §6.1 as amended
// by gui.md §7.6): the app loads straight into a conversation, or into one of the honest-empty
// notices `runtime/entry.ts`/`runtime/reducer.ts` compute -- never a picker.
//
// `dataAttributesFor` stays a pure function of `AppState`, split out so it can be asserted on
// directly with no DOM (the coordinator's Batch W3 addendum #7); `App`'s own render is
// Playwright's territory (`web/tests/e2e/entry.spec.ts`, `chat.spec.ts`).
import type { FormEvent, ReactElement } from "react";
import { useState } from "react";

import { DATA_ATTRIBUTES } from "../constants";
import type { AppState, Store } from "../runtime/store";
import { attemptsOf, echoAttribute, entryNoticeFor, noComposerNoticeFor } from "../runtime/store";
import { ConnectionBanner } from "./ConnectionBanner";
import { EmptyState } from "./EmptyState";
import { Transcript } from "./Transcript";
import { useStore } from "./useStore";

export function dataAttributesFor(state: AppState): Record<string, string> {
  return {
    [DATA_ATTRIBUTES.connection]: state.connection.type,
    [DATA_ATTRIBUTES.attempts]: String(attemptsOf(state.connection)),
    [DATA_ATTRIBUTES.turn]: state.turn,
    [DATA_ATTRIBUTES.echo]: echoAttribute(state.chat),
    // Approvals are Task 13's own territory -- unreachable from this batch's code paths, so
    // "none" stays the honest value rather than a fabricated one (Constraint 10).
    [DATA_ATTRIBUTES.approval]: "none",
    [DATA_ATTRIBUTES.seqHigh]: String(state.seqHigh ?? 0),
  };
}

function Composer({ onSubmit }: { readonly onSubmit: (text: string) => void }): ReactElement {
  const [text, setText] = useState("");
  function handleSubmit(event: FormEvent<HTMLFormElement>): void {
    event.preventDefault();
    const trimmed = text.trim();
    if (trimmed.length === 0) {
      return;
    }
    onSubmit(trimmed);
    setText("");
  }
  return (
    <form onSubmit={handleSubmit} aria-label="composer">
      {/* The "zero keystrokes of ceremony" Done criterion (Task 10) means the composer IS the
          landing focus target. */}
      <textarea
        value={text}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            handleSubmit(event as unknown as FormEvent<HTMLFormElement>);
          }
        }}
        autoFocus
        aria-label="message"
      />
      <button type="submit">Send</button>
    </form>
  );
}

export interface AppProps {
  readonly store: Store;
}

export function App({ store }: AppProps): ReactElement {
  const state = useStore(store);
  const entryNotice = entryNoticeFor(state.entry);
  const noComposerNotice = noComposerNoticeFor(state.connected, state.entry);

  return (
    <div {...dataAttributesFor(state)}>
      <ConnectionBanner status={state.connection} onRetry={() => store.dispatch({ type: "retry_now" })} />
      {entryNotice !== null ? (
        <EmptyState notice={entryNotice} />
      ) : (
        <>
          <Transcript items={state.chat.items()} />
          {noComposerNotice !== null ? (
            <EmptyState notice={noComposerNotice} />
          ) : (
            <Composer onSubmit={(text) => store.dispatch({ type: "submit_turn", text })} />
          )}
        </>
      )}
    </div>
  );
}
