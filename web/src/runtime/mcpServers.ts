// The Settings sheet's "MCP servers" group, as the store sees it (the MCP-in-Settings spec, user
// ruling 2026-10-05): what the daemon last said about the configured servers, and the one sentence
// the sheet shows when a request about them could not be answered. The sibling of
// `runtime/webSearchKey.ts`, and built the same way for the same reasons.
//
// THE SECRET VALUES ARE NOT HERE, and that is the point of this file's size. A server's environment
// and header VALUES are typed into the sheet's own inputs, handed to the reducer inside one
// `mcp_servers` event (a `save` action), put into the one `mcp/servers` request that event
// produces, and gone: `AppState` holds the daemon's ANSWER (`McpServerView`s, which name env
// variables and headers and have no member a value could ride in) and a notice, never the text that
// was typed, so a value can neither be shown again nor outlive the request that carried it.
// `mcpServersAfterReply` below is the only place a reply is folded, and it reads nothing but the
// reply. The failure sentence is the daemon's own text and nothing this client could scrub: it no
// longer holds what was typed, so it has nothing to compare an error against -- the daemon never
// echoes a value, and `ui/McpServers.tsx` still draws the sentence through `sanitize`.
import type { McpServerView } from "../wire/generated/McpServerView";
import type { RpcError } from "../wire/generated/RpcError";
import type { Outcome } from "./slot";
import { WEB_SEARCH_KEY_BUSY, WEB_SEARCH_KEY_NOT_CONNECTED } from "./webSearchKey";

/** `AppState.mcpServers`. `servers` and `path` are `null` until the daemon has answered once
 * (Global Constraint 10: no invented "no servers" before anyone knows); after that they are the
 * LAST ANSWER, whole -- every action's reply is the full roster again, so a reply replaces the
 * list and never merges into it. `servers` is in the daemon's own order (name, then scope: user,
 * project, flag). `path` is the absolute user-scope file `save` and `remove` write. `notice` is the
 * last request's failure sentence, `null` after any request that was answered. */
export interface McpServersState {
  readonly path: string | null;
  readonly servers: readonly McpServerView[] | null;
  readonly notice: string | null;
}

/** Nothing asked yet, nothing to say.
 *
 * PROVENANCE: NONE -- the empty state, not a measured value; there is nothing to measure. */
export const INITIAL_MCP_SERVERS: McpServersState = { path: null, servers: null, notice: null };

/** Why a request was not sent: there is no connection to send it on. The key row's own sentence,
 * by construction -- the two rows of one sheet say the same thing about the same fact.
 *
 * PROVENANCE: NONE -- display copy, shared with `runtime/webSearchKey.ts`; not a tuned value. */
export const MCP_SERVERS_NOT_CONNECTED = WEB_SEARCH_KEY_NOT_CONNECTED;

/** Why a request was not sent: the one ordinary request slot is held by another request (Global
 * Constraint 7 -- refused, never queued). The key row's own sentence, for the same reason as
 * {@link MCP_SERVERS_NOT_CONNECTED}.
 *
 * PROVENANCE: NONE -- display copy, shared with `runtime/webSearchKey.ts`; not a tuned value. */
export const MCP_SERVERS_BUSY = WEB_SEARCH_KEY_BUSY;

/** The daemon answered, but not with a server list -- unreachable against a real server (the reply
 * to `mcp/servers` is always `mcp_servers`), kept as a sentence rather than a silent no-op so the
 * slot is freed and the person is told.
 *
 * PROVENANCE: NONE -- display copy. */
const UNEXPECTED_REPLY = "The daemon answered with something other than a server list.";

/** The daemon refused with an error that carried no text.
 *
 * PROVENANCE: NONE -- display copy. */
const EMPTY_REFUSAL = "The daemon refused the request.";

/** The sentence for a refused or failed request: the daemon's own text, or a fixed sentence when it
 * said nothing. The sheet runs it through `sanitize` before drawing it, as the transcript does for
 * every server-authored error. */
export function mcpServersFailureText(error: RpcError): string {
  const text = error.message.trim();
  return text === "" ? EMPTY_REFUSAL : text;
}

/** Folds one reply to an `mcp/servers` request into the sheet's state. A failure keeps the roster
 * that was known before (a refused `save` does not empty the list) and names the failure; an
 * answer replaces `path` and `servers` whole and clears the notice; and nothing here reads
 * anything but the reply -- there is no typed value to read. */
export function mcpServersAfterReply(previous: McpServersState, outcome: Outcome): McpServersState {
  if (!outcome.ok) {
    return { ...previous, notice: mcpServersFailureText(outcome.error) };
  }
  const response = outcome.value;
  if (response.type !== "mcp_servers") {
    return { ...previous, notice: UNEXPECTED_REPLY };
  }
  return { path: response.path, servers: response.servers, notice: null };
}
