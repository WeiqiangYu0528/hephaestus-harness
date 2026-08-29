// The pure reducer (Global Constraint 20): `update(state, AppEvent) -> [state, Effect[]]`, no
// IO, framework-agnostic -- the direct transliteration of `crates/tui/src/app.rs`'s
// `App::update(&mut self, AppEvent) -> Vec<Effect>` and `crates/tui/src/lib.rs`'s `run`/
// `perform_effects` seam. `runtime/store.ts` is the one place this meets a subscriber;
// `runtime/effects.ts` is the one place an `Effect` meets IO.
//
// Task 10/11 extend this file (Constraint 26: entry state and the chat projection live here,
// per the coordinator addendum's item 8) with three things `runtime/entry.ts` and
// `projection/chat.ts` do not own themselves: the `connected`/`turn` fields threading a real
// `Connected` and turn-running flag through the store, the `rpc_reply` dispatch that decides
// whether a reply belongs to the entry sequence or to an in-flight `turn/submit`, and the
// `submit_turn` intent T10's minimal composer issues.
import { assertNever } from "../wire/assertNever";
import type { Connected } from "./connection";
import { ChatLog } from "../projection/chat";
import type { ChatItem, EchoState } from "../projection/chat";
import { advance, initialEntryState, start } from "./entry";
import type { EntryNotice, EntryState } from "./entry";
import type { Outcome, RequestBody } from "./slot";
import type { ContentBlock } from "../wire/generated/ContentBlock";
import type { Event } from "../wire/generated/Event";

/** The three failure states plus the two "things are fine" states a connection can be in.
 * `reconnecting`/`offline` are produced by `runtime/supervisor.ts` (Task 9); spec §8.4's three
 * disconnect sentences must be distinct and renderable independent of what drives them. */
export type ConnectionStatus =
  | { readonly type: "connecting" }
  | { readonly type: "connected" }
  | { readonly type: "reconnecting"; readonly attempt: number; readonly retryInSeconds: number }
  | { readonly type: "offline" }
  | { readonly type: "cannot_connect"; readonly reason: string };

/** The attempt count `data-attempts` reports (spec §10.3 mechanism 3) -- zero outside
 * `reconnecting`, since "0 attempts" is the honest count everywhere else (Global Constraint 10:
 * no fabricated number). */
export function attemptsOf(status: ConnectionStatus): number {
  return status.type === "reconnecting" ? status.attempt : 0;
}

/** Whether a running turn currently occupies the single ordinary-request slot (Global
 * Constraint 7). `data-turn`'s source of truth. */
export type TurnState = "idle" | "running";

export interface AppState {
  readonly connection: ConnectionStatus;
  readonly appliedCount: number;
  /** The handshake's own payload -- capabilities and the workspace root -- set once, on the
   * first `connected` event (Task 9's supervisor plumbs this through; see this task's
   * completion report for the small necessary widening of `SupervisorDeps`). `null` until then,
   * and also `null` for the whole lifetime of a tab that never had a usable secret
   * (`main.tsx`'s own `secret === null` branch never constructs a `Supervisor` at all). */
  readonly connected: Connected | null;
  /** The entry sequence's own state machine (`runtime/entry.ts`), driven by `connected`/
   * `rpc_reply` events. */
  readonly entry: EntryState;
  /** Whether a `turn/submit` currently occupies the slot -- the single ordinary request
   * `entry.kind === "ready"` reachable client code sends this batch (Constraint 5's
   * slot-bound set stays nine; T14 adds steer/interrupt as CONTROL methods, which bypass this
   * flag entirely per Constraint 7). */
  readonly turn: TurnState;
  /** The chat projection (Task 11) -- mutated in place by `ChatLog`'s own three sanctioned
   * mutations; the object identity changes only via a fresh `ChatLog` (never reachable in this
   * batch: a session switch is Task 15's sidebar). Kept as a *class instance* rather than a
   * plain object so `push_event`'s reverse-scan mutations stay exactly as cheap and exactly as
   * easy to diff against `chat.rs` as the module doc promises -- `appliedCount`'s own increment
   * is what tells `useSyncExternalStore` a new snapshot exists despite `chat`'s reference being
   * unchanged (see `ui/useStore.ts`; a wrapper object `{ chat, appliedCount }` would already
   * change reference every dispatch, but `AppState` itself is rebuilt every dispatch already, so
   * this is not a special case). */
  readonly chat: ChatLog;
  /** The highest `Seq` this client has applied -- `data-seq-high`'s source of truth. `null`
   * before any event has arrived (rendered as `"0"`, matching the honest "nothing has happened
   * yet" default every other static placeholder in `ui/App.tsx` uses). */
  readonly seqHigh: number | null;
}

export type AppEvent =
  | { readonly type: "connection_status"; readonly status: ConnectionStatus }
  /** Fired once per successful handshake (Task 9's `Supervisor.handleConnected`, via the small
   * `onConnected` seam this task adds) -- carries the `Connected` payload `runtime/entry.ts`'s
   * `start` needs and that `ConnectionStatus`'s own (deliberately smaller, spec §8.3) vocabulary
   * does not. Guarded to run the entry sequence only from `entry.kind === "idle"` -- a
   * reconnect's own re-entry handling is Task 16's, out of this batch's scope fence. */
  | { readonly type: "connected"; readonly connected: Connected }
  /** One ordinary-request reply landed on the slot -- either the entry sequence's next step or
   * `turn/submit`'s answer, decided by `state.turn` (only one of the two is ever outstanding at
   * once, Constraint 7). */
  | { readonly type: "rpc_reply"; readonly outcome: Outcome }
  /** One event arrived over the `stream/subscribe` subscription -- folded into `chat`
   * immediately (spec §5.1: the reducer applies every event immediately; only the React
   * notification is coalesced) and tracked for `data-seq-high`. */
  | { readonly type: "stream_event"; readonly event: Event }
  /** The minimal composer's Enter (Task 10 coordinator addendum item 7): local echo first,
   * `turn/submit` second -- REFUSED with a notice when a turn is already running (T14 replaces
   * this refusal with real queue/steer semantics; this batch's own scope fence stops here). */
  | { readonly type: "submit_turn"; readonly text: string }
  /** The Retry-now button's intent (spec §8.4's `cannot_connect` sentence). */
  | { readonly type: "retry_now" };

/** What `update` hands back as data, for `runtime/effects.ts`'s `performEffect` to carry out. */
export type Effect = { readonly type: "reconnect" } | { readonly type: "send_request"; readonly body: RequestBody };

/** What `ui/ConnectionBanner.tsx` renders, pre-computed here rather than in `ui/` (Constraint
 * 14's table). The three disconnect sentences are spec §8.4, verbatim. */
export interface BannerContent {
  readonly sentence: string | null;
  readonly showRetry: boolean;
}

const NOTHING: BannerContent = { sentence: null, showRetry: false };

export function bannerFor(status: ConnectionStatus): BannerContent {
  switch (status.type) {
    case "connecting":
    case "connected":
      return NOTHING;
    case "reconnecting":
      return {
        sentence: `reconnecting in ${status.retryInSeconds}s (attempt ${status.attempt})`,
        showRetry: true,
      };
    case "offline":
      return { sentence: "offline — waiting for the network", showRetry: false };
    case "cannot_connect":
      return { sentence: `cannot connect: ${status.reason}`, showRetry: true };
    default:
      return assertNever(status);
  }
}

/** Global Constraint 3/2: `TurnExecution` unserved means no composer at all, replaced by an
 * honest notice -- gated on the capability the handshake actually advertised, never on whether
 * a session happens to exist yet. `false` before any handshake at all. */
export function turnExecutionServed(connected: Connected | null): boolean {
  return connected !== null && connected.capabilities.served.includes("turn_execution");
}

/** The one honest sentence `ui/EmptyState.tsx` renders in place of a composer when
 * `TurnExecution` is unserved -- distinct from `runtime/entry.ts`'s three sentences (Constraint
 * 10: no two different missing facts share a sentence). `null` when a composer should render
 * instead. */
export function noComposerNoticeFor(connected: Connected | null, entry: EntryState): EntryNotice | null {
  if (entry.kind !== "ready") {
    return null; // entry's own three sentences already cover every other non-ready state.
  }
  if (turnExecutionServed(connected)) {
    return null;
  }
  return {
    sentence: "this server does not serve turn execution — there is nothing to send a message to",
  };
}

/** `data-echo`'s source of truth (spec §10.3 mechanism 3): the most recently sent message's
 * local-echo state, or the honest `"none"` before anything has been sent. */
export function echoAttribute(chat: ChatLog): "none" | EchoState {
  return chat.mostRecentEchoState() ?? "none";
}

export function initialState(): AppState {
  return {
    connection: { type: "connecting" },
    appliedCount: 0,
    connected: null,
    entry: initialEntryState(),
    turn: "idle",
    chat: new ChatLog(),
    seqHigh: null,
  };
}

function requestEffects(bodies: readonly RequestBody[]): Effect[] {
  return bodies.map((body) => ({ type: "send_request", body }) as const);
}

/** One text content block, the shape every `turn/submit` and local echo in this batch's minimal
 * composer sends -- image attachments are v1's composer's own known gap (chat.rs's own doc:
 * "v1's composer cannot attach one"), not a regression this task introduces. */
function textContent(text: string): ContentBlock[] {
  return [{ type: "text", text }];
}

export function update(state: AppState, event: AppEvent): [AppState, Effect[]] {
  switch (event.type) {
    case "connection_status":
      return [{ ...state, connection: event.status, appliedCount: state.appliedCount + 1 }, []];

    case "connected": {
      const applied = { ...state, connected: event.connected, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind !== "idle") {
        // A reconnect's own re-entry handling is Task 16's (out of this batch's scope fence);
        // this batch runs the entry sequence exactly once per tab.
        return [applied, []];
      }
      const [entryState, requests] = start(event.connected);
      return [{ ...applied, entry: entryState }, requestEffects(requests)];
    }

    case "rpc_reply": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.connected === null) {
        // Unreachable in practice (a reply implies a prior send, which implies a connection),
        // kept as an honest no-op rather than a throw.
        return [applied, []];
      }
      if (state.turn === "running") {
        // The only ordinary request in flight while `turn === "running"` is `turn/submit`
        // itself (Constraint 7) -- its own confirming `UserMessage` arrives separately, over
        // the subscription, and reconciles the pending echo there; a failed reply fails it
        // instead (chat.rs's `fail_oldest_pending_echo`).
        if (!event.outcome.ok) {
          state.chat.failOldestPendingEcho();
        }
        return [{ ...applied, turn: "idle" }, []];
      }
      const [entryState, requests] = advance(state.entry, state.connected, event.outcome);
      return [{ ...applied, entry: entryState }, requestEffects(requests)];
    }

    case "stream_event": {
      state.chat.pushEvent(event.event);
      const seq = event.event.seq;
      const seqHigh = state.seqHigh === null || seq > state.seqHigh ? seq : state.seqHigh;
      return [{ ...state, seqHigh, appliedCount: state.appliedCount + 1 }, []];
    }

    case "submit_turn": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind !== "ready") {
        return [applied, []]; // no session yet -- the composer should not be visible either.
      }
      if (state.turn === "running") {
        // Constraint 7's second consequence: an ordinary request attempted while the slot is
        // occupied does not go on the wire. REFUSED with a notice, never queued (T14 replaces
        // this with real queue/steer semantics -- this batch's minimal composer stops here).
        state.chat.push({ kind: "notice", text: "a turn is already running — this message was not sent" });
        return [applied, []];
      }
      state.chat.pushPendingEcho(event.text);
      return [
        { ...applied, turn: "running" },
        requestEffects([
          {
            method: "turn/submit",
            params: { session: state.entry.summary.id, content: textContent(event.text) },
          },
        ]),
      ];
    }

    case "retry_now": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.connection.type !== "cannot_connect") {
        // Honesty over convenience (Constraint 10): retrying a connection that is not actually
        // blocked would be a click with no meaning.
        return [applied, []];
      }
      return [{ ...applied, connection: { type: "connecting" } }, [{ type: "reconnect" }]];
    }

    default:
      return assertNever(event);
  }
}

export type { ChatItem, EntryState, EntryNotice };
