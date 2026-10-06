// The Settings sheet's "Remembered approvals" section, as the store sees it (the T2b brief,
// 2026-10-06): what the daemon last said "Allow always" made it remember -- a command prefix for this
// project, a webfetch host, the web-search provider -- and the one sentence the sheet shows when a
// request about them could not be answered. The sibling of `runtime/mcpServers.ts`, and built the
// same way for the same reasons: every action's reply (`list` and `remove` alike) is the WHOLE
// current list again (`Response::RememberedApprovals`), so `rememberedApprovalsAfterReply` below is
// the only place a reply is folded, it replaces the list and never merges into it, and it reads
// nothing but the reply.
//
// THE `id` OF AN ENTRY IS OPAQUE. It is the store's own key for the entry, and it travels exactly one
// way: out of a reply's `items`, into the `remove` action that forgets it, byte for byte. Nothing in
// this file or in `runtime/reducer.ts` parses it, builds one, or shows it; the sheet draws the
// `label` and names its Remove button after it.
//
// Unlike a saved MCP server there is no secret anywhere in this slice: a label is a command prefix
// or a host name, and the daemon's own text for a failure names nothing a person typed. The sheet
// still draws every string through `sanitize` -- a bash prefix is derived from a command the MODEL
// wrote, and a host from a URL it chose.
import type { RememberedApproval } from "../wire/generated/RememberedApproval";
import type { RpcError } from "../wire/generated/RpcError";
import type { Outcome } from "./slot";
import { WEB_SEARCH_KEY_BUSY, WEB_SEARCH_KEY_NOT_CONNECTED } from "./webSearchKey";

/** Whether the daemon has answered yet. `idle`: never -- nothing is known, and the sheet shows no
 * list and no "nothing remembered" text (Global Constraint 10: no invented empty list before anyone
 * knows). `loaded`: `items` and `path` are the LAST ANSWER, whole, and stay so across a later
 * request that fails. */
export type RememberedLoadStatus = "idle" | "loaded";

/** `AppState.rememberedApprovals`. `items` is in the daemon's own order -- this project's bash
 * prefixes, then webfetch hosts, then the web-search provider -- and is empty while `status` is
 * `idle`. `path` is the file the approvals are stored in: an empty string both before the first
 * answer and when the daemon answered that it has no store at all (then `items` is empty too).
 * `error` is the last request's failure sentence, `null` after any request that was answered. */
export interface RememberedApprovalsState {
  readonly status: RememberedLoadStatus;
  readonly items: readonly RememberedApproval[];
  readonly path: string;
  readonly error: string | null;
}

/** Nothing asked yet, nothing to say.
 *
 * PROVENANCE: NONE -- the empty state, not a measured value; there is nothing to measure. */
export const INITIAL_REMEMBERED_APPROVALS: RememberedApprovalsState = { status: "idle", items: [], path: "", error: null };

/** Why a request was not sent: there is no connection to send it on. The key row's own sentence, by
 * construction -- the sections of one sheet say the same thing about the same fact.
 *
 * PROVENANCE: NONE -- display copy, shared with `runtime/webSearchKey.ts`; not a tuned value. */
export const REMEMBERED_APPROVALS_NOT_CONNECTED = WEB_SEARCH_KEY_NOT_CONNECTED;

/** Why a request was not sent: the one ordinary request slot is held by another request (Global
 * Constraint 7 -- refused, never queued). The key row's own sentence, for the same reason as
 * {@link REMEMBERED_APPROVALS_NOT_CONNECTED}.
 *
 * PROVENANCE: NONE -- display copy, shared with `runtime/webSearchKey.ts`; not a tuned value. */
export const REMEMBERED_APPROVALS_BUSY = WEB_SEARCH_KEY_BUSY;

/** The daemon answered, but not with a list of remembered approvals -- unreachable against a real
 * server (the reply to `approval/remembered` is always `remembered_approvals`), kept as a sentence
 * rather than a silent no-op so the slot is freed and the person is told.
 *
 * PROVENANCE: NONE -- display copy. */
const UNEXPECTED_REPLY = "The daemon answered with something other than a list of remembered approvals.";

/** The daemon refused with an error that carried no text.
 *
 * PROVENANCE: NONE -- display copy. */
const EMPTY_REFUSAL = "The daemon refused the request.";

/** The sentence for a refused or failed request: the daemon's own text (a `remove` of an id the store
 * does not have is the one the sheet will actually show), or a fixed sentence when it said nothing.
 * The sheet runs it through `sanitize` before drawing it, as the transcript does for every
 * server-authored error. */
export function rememberedApprovalsFailureText(error: RpcError): string {
  const text = error.message.trim();
  return text === "" ? EMPTY_REFUSAL : text;
}

/** Folds one reply to an `approval/remembered` request into the sheet's state. A failure keeps the
 * list that was known before (a refused `remove` does not empty it) and names the failure; an answer
 * replaces `items` and `path` whole and clears the error. */
export function rememberedApprovalsAfterReply(previous: RememberedApprovalsState, outcome: Outcome): RememberedApprovalsState {
  if (!outcome.ok) {
    return { ...previous, error: rememberedApprovalsFailureText(outcome.error) };
  }
  const response = outcome.value;
  if (response.type !== "remembered_approvals") {
    return { ...previous, error: UNEXPECTED_REPLY };
  }
  return { status: "loaded", items: response.items, path: response.path, error: null };
}
