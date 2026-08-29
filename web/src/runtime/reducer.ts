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
import {
  answerFront,
  decisionLabel,
  dismissDecided,
  initialApprovalQueue,
  requestApproval,
  resolveApproval,
} from "./approvals";
import type { ApprovalQueue } from "./approvals";
import { shouldSteer, steeringServed } from "./steering";
import type { Outcome, RequestBody } from "./slot";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import type { ApprovalId } from "../wire/generated/ApprovalId";
import type { ApprovalPrompt } from "../wire/generated/ApprovalPrompt";
import type { ContentBlock } from "../wire/generated/ContentBlock";
import type { Event } from "../wire/generated/Event";
import type { SessionId } from "../wire/generated/SessionId";
import type { TurnEndReason } from "../wire/generated/TurnEndReason";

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
  /** Task 13's own queue (`crates/tui/src/screens/session.rs:67`'s `Vec<PendingApproval>`,
   * front-first): index `0` is the takeover currently on screen; the rest are "+N queued". */
  readonly approvals: ApprovalQueue;
  /** `crates/tui/src/app.rs`'s `answered_approvals`: the decision sent for each approval this
   * client has already answered, kept until the matching `ApprovalRecorded` reply names it in a
   * chat notice (`record_approval_answer`'s own doc: the reply "carries only the id"). A plain
   * array (Global Constraint 9), scanned linearly -- it holds at most a couple of entries at
   * once, the same shape `client.rs`'s own control list keeps for the same reason. */
  readonly answeredApprovals: readonly (readonly [ApprovalId, ApprovalDecision])[];
  /** Task 14's own queue slot (`App::queued_submit`, `app.rs:738-784`): the ONE line waiting for
   * the ordinary slot to free, already echoed at queue time. `null` when nothing is queued --
   * spec §8.2's own ruling, "the queue is visible or it does not exist," applied to this field
   * too: a `null` here must always agree with there being no `pending` echo still waiting on a
   * queued (as opposed to in-flight) submit. */
  readonly queuedSubmit: string | null;
  /** `App::steers_in_flight` (`app.rs:982`): the text of every `turn/steer` sent whose CONTROL
   * reply has not yet landed, oldest first -- a control reply carries no correlation to which
   * text it was answering, so this is what lets a rejected steer fail the RIGHT pending echo
   * (`fail_pending_echo_matching`, matched by text, never "oldest") rather than the running
   * turn's own, older submit. */
  readonly steersInFlight: readonly string[];
  /** F9 fix (design, adversarial review 2026-08-29): whether a turn is ACTUALLY running on the
   * session right now, per the event stream's own `TurnStarted`/`TurnEnded` journal frames --
   * `true` between the two, regardless of which CLIENT started it. Before this field existed,
   * `data-turn` and every steer/interrupt decision were derived from `turn` alone (this
   * client's own slot occupancy), which diverges the instant another connected tab starts a
   * turn on the same session (fan-out): this tab would show idle, offer no Stop button, and let
   * `Esc` do nothing, even though a turn genuinely IS running. `turnIsRunning` below is the
   * single source of truth every caller should read instead of `turn` directly -- it ORs this
   * field with `turn === "running"` so THIS client's own optimistic local echo (set the instant
   * ITS OWN submit is dispatched, before any journal event could possibly have streamed back)
   * keeps working exactly as before. */
  readonly turnRunning: boolean;
  /** The epoch-ms `Event.at` of the `TurnStarted` journal event that set {@link turnRunning}
   * `true` -- `null` whenever it is `false`. A wire-sourced timestamp, never `Date.now()`
   * (Global Constraint 20: the reducer stays pure) -- `ui/Composer.tsx` is where "elapsed since
   * then" gets computed against a real clock, at RENDER time, which is a presentation concern,
   * not reducer state. */
  readonly turnRunningSince: number | null;
}

/** THE single source of truth for "is a turn running right now" (F9 fix): the union of this
 * client's OWN optimistic slot occupancy (`turn === "running"`, true the instant THIS client's
 * own `turn/submit` is dispatched, before any event could have streamed back) and the
 * event-stream-derived {@link AppState.turnRunning} (true for ANY running turn on the session,
 * including one started by another connected client). Every caller that used to read `turn`
 * directly for a "is a turn happening" decision (`shouldSteer`'s condition, `interrupt_turn`'s
 * gate, `data-turn`, the Stop button) now reads this instead -- `turn` alone stays reachable for
 * the one thing it is still authoritative for: whether THIS client's own ordinary slot is free
 * to send another `turn/submit` (the queue-vs-submit branch). */
export function turnIsRunning(state: Pick<AppState, "turn" | "turnRunning">): boolean {
  return state.turn === "running" || state.turnRunning;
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
  /** The composer's Enter (Task 10 coordinator addendum item 7, REPLACED by Task 14's own
   * three-way branch, `App::submit_line` ported: mid-turn-and-`Steering`-served steers on the
   * CONTROL path; slot-occupied queues visibly (or refuses a second queued line); otherwise an
   * ordinary local-echo-then-`turn/submit`). */
  | { readonly type: "submit_turn"; readonly text: string }
  /** `Esc` while a turn is running (`ui/Composer.tsx`'s own `escapeIntent` dispatches this --
   * the served/unserved branch is decided HERE, not in `ui/`, so a layer-1 test can dispatch it
   * directly with no composer involved at all, mirroring `App::interrupt_turn`,
   * `app.rs:1001-1021`). */
  | { readonly type: "interrupt_turn" }
  /** An `approval/request` notification arrived (Global Constraint 2's inbound half): refused
   * with a banner and never queued when `Approvals` is unserved; queued at the tail otherwise. */
  | { readonly type: "approval_request"; readonly approval: ApprovalId; readonly session: SessionId; readonly request: ApprovalPrompt }
  /** An `approval/resolved` notification arrived (protocol-amendments-gui.md §5.3, the same
   * gate mirrored exactly): refused with a banner and changes NO dialog state when unserved;
   * dismisses the matching id otherwise (a silent no-op for an unknown one). */
  | { readonly type: "approval_resolved_notification"; readonly approval: ApprovalId; readonly session: SessionId }
  /** The takeover's own `a`/`A`/`d`/`Esc` (or an equivalent button click) answering the FRONT
   * prompt (`approval.rs:73-85`'s `answer`, ported). */
  | { readonly type: "approval_decide"; readonly decision: ApprovalDecision }
  /** One CONTROL reply landed (`approval/respond` | `turn/steer` | `turn/interrupt` -- Global
   * Constraint 7's three control methods, which bypass the ordinary slot entirely and therefore
   * never reach `rpc_reply`). */
  | { readonly type: "control_reply"; readonly method: string; readonly outcome: Outcome }
  /** The Retry-now button's intent (spec §8.4's `cannot_connect` sentence). */
  | { readonly type: "retry_now" };

/** What `update` hands back as data, for `runtime/effects.ts`'s `performEffect` to carry out.
 * `send_control` is Task 13/14's own addition -- the CONTROL path's analogue of `send_request`,
 * carrying the same `RequestBody` shape but routed through `Slot.sendControl` (never refused by
 * an occupied slot, Global Constraint 7) rather than `Slot.send`. */
export type Effect =
  | { readonly type: "reconnect" }
  | { readonly type: "send_request"; readonly body: RequestBody }
  | { readonly type: "send_control"; readonly body: RequestBody };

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

/** Global Constraint 2, `Approvals`-specific: gates BOTH directions -- no `approval/respond` is
 * constructible when this is `false` (outbound), and an `approval/request`/`approval/resolved`
 * is refused with a banner rather than acted on (inbound, `runtime/approvals.ts`'s own gate
 * functions). `false` before any handshake at all, the same convention every other `*Served`
 * predicate in this file uses. */
export function approvalsServed(connected: Connected | null): boolean {
  return connected !== null && connected.capabilities.served.includes("approvals");
}

/** F6 fix (MEDIUM, adversarial review 2026-08-29): `ui/App.tsx`'s Stop-button gate
 * (`state.turn === "running" && steeringServed(state.connected)`) used to be computed inline in
 * JSX, which no layer-1 test could reach at all -- every e2e steering flow runs `--plan` (where
 * `Steering` is ALWAYS served), so the `steeringServed` half of the condition was pinned by
 * nothing; a mutation deleting it (or hardcoding it `true`) survived every existing test.
 * Extracted here, named, and exported, exactly like every other `*Served`/gate predicate in this
 * file, so both halves of the AND are independently testable with no DOM at all. Uses
 * {@link turnIsRunning} (F9), not `state.turn` alone, so a bystander tab correctly offers Stop
 * for a turn another client started, provided Steering is still served. */
export function canStopButton(state: Pick<AppState, "turn" | "turnRunning" | "connected">): boolean {
  return turnIsRunning(state) && steeringServed(state.connected);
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

/** Task 14, test 7 (spec §8.3): the one-line human sentence `ui/Transcript.tsx`'s `turn_note`
 * item renders for a `TurnEndReason` -- centralized here (the same reason `bannerFor` lives in
 * this file rather than being composed in `ui/`) so `Aborted` and `Interrupted` can never drift
 * into sharing wording by accident: `Aborted` is the human's OWN `turn/interrupt` taking effect
 * ("you stopped it"), `Interrupted` is a harness-side stop with no human action behind it (a
 * process-level halt between steps) -- conflating the two would tell a human they did something
 * they did not. `"completed"` is unreachable through the normal render path (`chat.ts`'s
 * `applyJournal` only pushes a `turn_note` when `reason !== "completed"`) but the function stays
 * total regardless (Global Constraint 16's own reasoning, extended past the four named closed
 * sets: a switch with no `default` arm is a stronger guarantee than a `TurnEndReason` gaining a
 * sixth variant this file silently ignores). */
export function turnNoteText(reason: TurnEndReason): string {
  switch (reason) {
    case "completed":
      return "turn completed";
    case "aborted":
      return "you stopped it";
    case "interrupted":
      return "the harness stopped between steps";
    case "error":
      return "the turn ended after an error";
    case "max_steps":
      return "the turn reached its step limit";
    default:
      return assertNever(reason);
  }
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
    approvals: initialApprovalQueue(),
    answeredApprovals: [],
    turnRunning: false,
    turnRunningSince: null,
    queuedSubmit: null,
    steersInFlight: [],
  };
}

function requestEffects(bodies: readonly RequestBody[]): Effect[] {
  return bodies.map((body) => ({ type: "send_request", body }) as const);
}

function controlEffect(body: RequestBody): Effect[] {
  return [{ type: "send_control", body }];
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
        // A RECONNECT (a reconnect's own full re-entry handling is Task 16's, out of this
        // batch's scope fence; this batch runs the entry sequence exactly once per tab).
        //
        // F1 fix (HIGH, adversarial review 2026-08-29): Global Constraint 2's inbound half
        // binds a RECONNECT exactly as it binds an ordinary `approval/request` -- a new
        // handshake that no longer serves Approvals must not leave an armed takeover behind
        // it. Before this fix, `state.approvals` survived this branch UNCONDITIONALLY:
        // server advertises Approvals -> a request opens (queues) a takeover -> the socket
        // drops -> the reconnect handshake advertises v1_without_loop -> this case overwrote
        // `state.connected` alone, so `ApprovalTakeover` stayed mounted with its
        // document-level listener armed against a peer that no longer advertises the
        // capability its own keys write to the wire (the tui §10 hole, from the other side).
        // Every surviving queued approval is failed here, loudly, exactly like a fresh
        // unadvertised `approval/request` would be refused.
        if (!approvalsServed(event.connected) && state.approvals.length > 0) {
          for (const pending of state.approvals) {
            state.chat.push({
              kind: "warning",
              text: `the reconnected server no longer advertises the Approvals capability — approval ${String(pending.approval)} was never answered and is now closed`,
            });
          }
          return [{ ...applied, approvals: [] }, []];
        }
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
        const afterTurn = { ...applied, turn: "idle" as const };
        const queued = state.queuedSubmit;
        if (queued === null) {
          return [afterTurn, []];
        }
        // THE DRAIN (`app.rs:1295-1330`, Task 14): dispatched DIRECTLY here, never by
        // re-entering `submit_turn`'s own three-way branch above -- the queued line already
        // echoed at QUEUE time (spec §5.6 (v2)'s local echo), so routing it back through
        // `submit_turn` would echo it a SECOND time. `entry.kind !== "ready"` mirrors
        // `send_say`'s own no-session refusal (`app.rs:1033-1036`): the oldest pending echo --
        // the just-drained line, since the in-flight turn's own echo was already reconciled or
        // failed above -- is failed rather than left hanging forever.
        if (state.entry.kind !== "ready") {
          state.chat.push({ kind: "notice", text: "no session yet — still connecting" });
          state.chat.failOldestPendingEcho();
          return [{ ...afterTurn, queuedSubmit: null }, []];
        }
        return [
          { ...afterTurn, queuedSubmit: null, turn: "running" },
          requestEffects([
            { method: "turn/submit", params: { session: state.entry.summary.id, content: textContent(queued) } },
          ]),
        ];
      }
      const [entryState, requests] = advance(state.entry, state.connected, event.outcome);
      return [{ ...applied, entry: entryState }, requestEffects(requests)];
    }

    case "stream_event": {
      state.chat.pushEvent(event.event);
      const seq = event.event.seq;
      const seqHigh = state.seqHigh === null || seq > state.seqHigh ? seq : state.seqHigh;
      let approvals = state.approvals;
      const body = event.event.body;
      let turnRunning = state.turnRunning;
      let turnRunningSince = state.turnRunningSince;
      let turn = state.turn;
      let queuedSubmit = state.queuedSubmit;
      const drainEffects: Effect[] = [];

      // F9 fix (design, adversarial review 2026-08-29): `state.turn` conflated slot occupancy
      // with "a turn is running" -- diverging the instant ANOTHER client starts a turn on the
      // same session (fan-out). `TurnStarted`/`TurnEnded` are journal events on the SAME
      // subscription every connected client of a session receives, so they are the honest
      // source of truth for "is a turn running right now," independent of who started it.
      if ("journal" in body) {
        if (body.journal.type === "turn_started") {
          turnRunning = true;
          turnRunningSince = event.event.at;
        } else if (body.journal.type === "turn_ended") {
          turnRunning = false;
          turnRunningSince = null;
          // THE NEW DRAIN (F9): a submit that queued because ANOTHER client's turn was
          // running (branch 3 of `submit_turn`, below, now keys on `turnIsRunning`) never put
          // anything on the wire, so THIS client's own slot (`turn`) may still be "idle" --
          // unlike the `rpc_reply` drain above, which only fires when OUR OWN `turn/submit`
          // reply lands. Both drains are mutually exclusive in practice (a queued line implies
          // either our own slot is busy, drained by `rpc_reply`, or it is not, drained here --
          // never both at once), and neither re-enters `submit_turn`'s own branch, for the same
          // "do not echo twice" reason `app.rs:1295-1330`'s own comment states.
          if (queuedSubmit !== null && turn === "idle" && state.entry.kind === "ready") {
            const text = queuedSubmit;
            queuedSubmit = null;
            turn = "running";
            drainEffects.push(
              ...requestEffects([
                { method: "turn/submit", params: { session: state.entry.summary.id, content: textContent(text) } },
              ]),
            );
          }
        }
      }
      // Case (b) of spec §7.5's "two clients, one approval": `orchestrator::gate` appends
      // `ApprovalDecided` after consulting the approver, naming every terminal decision --
      // including `Cancelled`/`TimedOut`, which this client never SENDS itself but must still
      // be able to render (`decisionLabel` covers all five for exactly this reason). This
      // journal kind stays "hidden" in `chat.ts`'s own projection table (a second, competing
      // rendering there would double the notice this reducer already pushes below) -- the
      // reducer inspects the same event `chat.pushEvent` just folded, rather than `chat.ts`
      // growing a second export for it.
      if ("journal" in body && body.journal.type === "approval_decided") {
        // F5 fix (MEDIUM, adversarial review 2026-08-29): protocol-amendments-gui.md §5.3's
        // rule -- "the capability that gates an affordance gates EVERY inbound datum whose
        // only use is that affordance" -- binds `ApprovalDecided` exactly like it binds
        // `approval/resolved` (already gated just below, in the `approval_resolved_
        // notification` case). This call used to have NO guard at all: a server that never
        // advertised Approvals could dismiss a takeover this client is showing merely by
        // appending a journal event, exactly the hole Constraint 2's own request-side gate
        // exists to close from the other direction.
        if (!approvalsServed(state.connected)) {
          state.chat.push({
            kind: "warning",
            text: `server sent an ApprovalDecided journal event for ${String(body.journal.call)} without advertising the Approvals capability — refusing to dismiss`,
          });
        } else {
          const outcome = dismissDecided(approvals, body.journal.call);
          approvals = outcome.queue;
          if (outcome.wasOpen) {
            state.chat.push({
              kind: "notice",
              text: `this approval was decided elsewhere: ${decisionLabel(body.journal.decision)}`,
            });
          }
        }
      }
      return [
        { ...state, approvals, seqHigh, turn, turnRunning, turnRunningSince, queuedSubmit, appliedCount: state.appliedCount + 1 },
        drainEffects,
      ];
    }

    // `App::submit_line`'s three-way branch (`app.rs:822-868`), ported branch for branch, in
    // order (Task 14). The Rust source's FIRST branch -- `self.closed` -- is deliberately NOT
    // ported: this batch's `AppState` has no terminal "closed" boolean of its own (T16 owns
    // reconnect/disconnect handling, out of this batch's scope fence per the coordinator
    // addendum's item 9), and `state.connection.type !== "connected"` is NOT an honest
    // substitute -- an ALREADY-PASSING Task 10 test (`reducer.test.ts`'s "submit_turn while
    // ready pushes a pending echo immediately and sends turn/submit") submits successfully
    // while `connection.type` is still `"connecting"` (a `readyState()` fixture that never
    // overrides it), which a `connection.type`-based gate would have broken. Flagged here as a
    // real gap for T16 to close, not silently invented around.
    case "submit_turn": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind !== "ready") {
        return [applied, []]; // no session yet -- the composer should not be visible either.
      }
      const session = state.entry.summary.id;

      // Branch 2 (`:832-836`): MID-TURN STEERING. `turnIsRunning` (F9), not `state.turn` alone
      // -- a turn another client started makes steering the right move here too, provided
      // Steering is served, even though THIS client's own slot has nothing outstanding.
      if (shouldSteer(state.connected, turnIsRunning(state), true)) {
        state.chat.pushPendingEcho(event.text);
        return [
          { ...applied, steersInFlight: [...state.steersInFlight, event.text] },
          controlEffect({
            method: "turn/steer",
            params: { session, channel: "steer", drain: "one_at_a_time", content: textContent(event.text) },
          }),
        ];
      }

      // Branch 3 (`:838-857`): a turn is running -- either OUR OWN slot is occupied by
      // `turn/submit`, or another client's turn is (F9's `turnIsRunning`, not `state.turn`
      // alone: queuing here, rather than blindly sending into a turn we know is occupied
      // elsewhere, is what makes "the queue is visible or it does not exist" (spec §8.2) true
      // for the bystander case too) -- and `Steering` is either unserved or there is no session
      // to steer. The FIRST queues visibly and echoes once; a SECOND is refused with a notice
      // and echoes NOTHING (it will never be sent, so an echo would be a lie).
      if (turnIsRunning(state)) {
        if (state.queuedSubmit === null) {
          state.chat.pushPendingEcho(event.text);
          return [{ ...applied, queuedSubmit: event.text }, []];
        }
        state.chat.push({
          kind: "notice",
          text: "a line is already queued — wait for the in-flight request (one turn at a time, v1)",
        });
        return [applied, []];
      }

      // Branch 4 (`:864-867`): otherwise, an ordinary submit.
      state.chat.pushPendingEcho(event.text);
      return [
        { ...applied, turn: "running" },
        requestEffects([{ method: "turn/submit", params: { session, content: textContent(event.text) } }]),
      ];
    }

    // `App::interrupt_turn` (`app.rs:1001-1021`), ported: `Esc` mid-turn is a real
    // `turn/interrupt` on the CONTROL path when `Steering` is served, and an honest notice --
    // never a request -- when it is not (Global Constraint 2's outbound half).
    case "interrupt_turn": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (!turnIsRunning(state)) {
        // `ui/Composer.tsx`'s own `escapeIntent` only dispatches this while a turn is running;
        // kept as a defensive no-op rather than a throw for a direct layer-1 dispatch.
        // `turnIsRunning` (F9), not `state.turn` alone -- Esc should interrupt a turn another
        // client started too, provided Steering is served (checked next).
        return [applied, []];
      }
      if (!steeringServed(state.connected)) {
        state.chat.push({
          kind: "notice",
          text: "this server does not serve steering — a running turn cannot be interrupted (tui-crate.md §4)",
        });
        return [applied, []];
      }
      if (state.entry.kind !== "ready") {
        return [applied, []]; // unreachable in practice: a running turn implies a session.
      }
      state.chat.push({ kind: "notice", text: "interrupting…" });
      return [applied, controlEffect({ method: "turn/interrupt", params: { session: state.entry.summary.id } })];
    }

    // The inbound half of Global Constraint 2, request side (`app.rs:970-976`, ported
    // verbatim): refused with a banner and NEVER queued when `Approvals` is unserved.
    case "approval_request": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      const outcome = requestApproval(state.approvals, event.approval, event.session, event.request, approvalsServed(state.connected));
      if (outcome.banner !== null) {
        state.chat.push({ kind: "warning", text: outcome.banner });
        return [applied, []];
      }
      return [{ ...applied, approvals: outcome.queue }, []];
    }

    // The SAME gate, resolved side (protocol-amendments-gui.md §5.3): refused with a banner and
    // changes NO dialog state when unserved; dismisses the matching id otherwise.
    case "approval_resolved_notification": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      const outcome = resolveApproval(state.approvals, event.approval, approvalsServed(state.connected));
      if (outcome.banner !== null) {
        state.chat.push({ kind: "warning", text: outcome.banner });
        return [applied, []];
      }
      if (outcome.wasOpen) {
        state.chat.push({ kind: "notice", text: "this approval was decided elsewhere" });
      }
      return [{ ...applied, approvals: outcome.queue }, []];
    }

    // `approval.rs:73-85`'s `answer`, ported: the entry leaves the queue HERE, at the keypress
    // -- not on the later `ApprovalRecorded` reply -- so a slow reply can never leave a dead
    // takeover up.
    case "approval_decide": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      // F1 fix (HIGH, adversarial review 2026-08-29): Global Constraint 2's outbound half --
      // "no approval/respond is constructible when Approvals is unserved" -- had NO guard
      // here at all. This gate stands independently of whatever cleared (or failed to clear)
      // the queue on a capability downgrade above: a keypress reaching this reducer case is
      // the one place that actually puts an `ApprovalResponse` frame on the wire, so this is
      // the last line of defense even if the queue were somehow still populated.
      if (!approvalsServed(state.connected)) {
        state.chat.push({
          kind: "warning",
          text: "this connection no longer advertises the Approvals capability — refusing to answer (Global Constraint 2)",
        });
        return [applied, []];
      }
      const outcome = answerFront(state.approvals);
      if (outcome === null) {
        return [applied, []]; // nothing open to answer -- unreachable through the UI.
      }
      return [
        {
          ...applied,
          approvals: outcome.queue,
          answeredApprovals: [...state.answeredApprovals, [outcome.approval, event.decision]],
        },
        controlEffect({ method: "approval/respond", params: { approval: outcome.approval, decision: event.decision } }),
      ];
    }

    case "control_reply": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      switch (event.method) {
        case "approval/respond": {
          if (event.outcome.ok && event.outcome.value.type === "approval_recorded") {
            const approvalId = event.outcome.value.approval;
            const index = state.answeredApprovals.findIndex(([id]) => id === approvalId);
            const entry = state.answeredApprovals[index];
            if (entry !== undefined) {
              const [, decision] = entry;
              state.chat.push({ kind: "notice", text: `approval ${String(approvalId)} ${decisionLabel(decision)}` });
              return [
                { ...applied, answeredApprovals: state.answeredApprovals.filter((_, i) => i !== index) },
                [],
              ];
            }
            return [applied, []];
          }
          if (!event.outcome.ok) {
            state.chat.push({ kind: "error", error: event.outcome.error });
          }
          return [applied, []];
        }
        case "turn/interrupt": {
          if (event.outcome.ok) {
            state.chat.push({ kind: "notice", text: "interrupt will take effect at the next step boundary" });
          } else {
            state.chat.push({ kind: "error", error: event.outcome.error });
          }
          return [applied, []];
        }
        case "turn/steer": {
          const [text, ...rest] = state.steersInFlight;
          const drained = { ...applied, steersInFlight: rest };
          if (text === undefined) {
            return [drained, []]; // unreachable: a steer reply implies a prior send.
          }
          if (!event.outcome.ok) {
            // `-32009 SteerRejected` (`crates/tui/src/chat.rs:267-281`): fails the pending echo
            // MATCHING this text, never the oldest one -- a running turn's own submit is
            // always older, so "oldest" would fail the wrong line.
            const data = event.outcome.error.data;
            const message =
              data !== null && data.kind === "steer_rejected"
                ? `${event.outcome.error.message} (requested ${data.requested}, configured ${data.configured})`
                : event.outcome.error.message;
            state.chat.push({ kind: "error", error: { ...event.outcome.error, message } });
            state.chat.failPendingEchoMatching(text);
          }
          return [drained, []];
        }
        default:
          // `is_control_method`'s set is exactly these three (`client.rs:1150-1152`) -- a
          // fourth method here would be a routing defect elsewhere, not something to render.
          return [applied, []];
      }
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
