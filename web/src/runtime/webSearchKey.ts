// The Settings sheet's "Web search" key row, as the store sees it (docs/design/websearch.md, user
// rulings 2026-10-03): what the daemon last said about the search provider's API key, and the one
// sentence the sheet shows when a request about it could not be answered.
//
// THE KEY IS NOT HERE, and that is the point of this file's size. A key is typed into the sheet's
// own input, handed to the reducer inside one `websearch_key` event, put into the one
// `websearch/key` request that event produces, and gone: `AppState` holds the daemon's ANSWER
// (`configured`, `source` -- the response has no member a key could ride in) and a notice, never
// the text that was typed, so a key can neither be shown again nor outlive the request that
// carried it. `webSearchKeyAfterReply` below is the only place a reply is folded, and it reads
// nothing but the reply.
import type { RpcError } from "../wire/generated/RpcError";
import type { WebsearchKeySource } from "../wire/generated/WebsearchKeySource";
import type { Outcome } from "./slot";

/** What the daemon reported about the Tavily key: whether one is available, and where the one it
 * would use comes from (`Response::WebsearchKey`'s own `configured`/`source`, `source` `null`
 * exactly when `configured` is `false`). The provider is not carried: Tavily is the only one
 * today, and the sheet's group is named for it. */
export interface WebSearchKeyStatus {
  readonly configured: boolean;
  readonly source: WebsearchKeySource | null;
}

/** `AppState.webSearchKey`. `status` is `null` until the daemon has answered once (Global
 * Constraint 10: no invented "not set" before anyone knows); `notice` is the last request's
 * failure sentence, `null` after any request that was answered. */
export interface WebSearchKeyState {
  readonly status: WebSearchKeyStatus | null;
  readonly notice: string | null;
}

/** Nothing asked yet, nothing to say.
 *
 * PROVENANCE: NONE -- the empty state, not a measured value; there is nothing to measure. */
export const INITIAL_WEB_SEARCH_KEY: WebSearchKeyState = { status: null, notice: null };

/** Why a request was not sent: there is no connection to send it on.
 *
 * PROVENANCE: NONE -- display copy for the sheet, in the register of `ui/ConnectionBanner.tsx`'s
 * own sentences; not a tuned value. */
export const WEB_SEARCH_KEY_NOT_CONNECTED = "Not connected to the daemon, so nothing was sent.";

/** Why a request was not sent: the one ordinary request slot is held by another request (Global
 * Constraint 7 -- refused, never queued, like every other ordinary request).
 *
 * PROVENANCE: NONE -- display copy; the other refusals in `runtime/reducer.ts` say the same thing
 * in the chat transcript, and this one says it where the person is looking. */
export const WEB_SEARCH_KEY_BUSY = "Another request is still in flight. Try again in a moment.";

/** The daemon answered, but not with a key status -- unreachable against a real server (the reply
 * to `websearch/key` is always `websearch_key`), kept as a sentence rather than a silent no-op so
 * the slot is freed and the person is told.
 *
 * PROVENANCE: NONE -- display copy. */
const UNEXPECTED_REPLY = "The daemon answered with something other than a key status.";

/** The daemon refused with an error that carried no text.
 *
 * PROVENANCE: NONE -- display copy. */
const EMPTY_REFUSAL = "The daemon refused the request.";

/** What a search provider's key looks like in text: `tvly-` and the characters Tavily keys are
 * made of.
 *
 * PROVENANCE: docs/design/websearch.md's own credentials-file example, `"tavily_api_key":"tvly-…"`
 * -- Tavily's documented key prefix. This is defence in depth, not the guarantee: the daemon never
 * echoes a key and scrubs the provider's error text itself (the spec's key rules), and this client
 * never holds the key it typed after the request is sent, so it has nothing to compare an error
 * against. What it can do is refuse to display anything shaped like one. */
const KEY_LIKE = /tvly-[A-Za-z0-9_-]+/g;

/** `text` with every key-shaped token replaced by `[redacted]` (the spec's own marker). */
export function redactKeyLike(text: string): string {
  return text.replace(KEY_LIKE, "[redacted]");
}

/** The sentence for a refused or failed request: the daemon's own text, key-shaped tokens
 * redacted, or a fixed sentence when it said nothing. The sheet runs it through `sanitize` before
 * drawing it, as the transcript does for every server-authored error. */
export function webSearchKeyFailureText(error: RpcError): string {
  const text = redactKeyLike(error.message).trim();
  return text === "" ? EMPTY_REFUSAL : text;
}

/** Folds one reply to a `websearch/key` request into the sheet's state. A failure keeps whatever
 * status was known before (a refused `set` does not make the key "not set") and names the
 * failure; an answer replaces the status and clears the notice; and nothing here reads anything
 * but the reply -- there is no key to read. */
export function webSearchKeyAfterReply(previous: WebSearchKeyState, outcome: Outcome): WebSearchKeyState {
  if (!outcome.ok) {
    return { status: previous.status, notice: webSearchKeyFailureText(outcome.error) };
  }
  const response = outcome.value;
  if (response.type !== "websearch_key") {
    return { status: previous.status, notice: UNEXPECTED_REPLY };
  }
  return { status: { configured: response.configured, source: response.source }, notice: null };
}
