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
      // Case (b) of spec §7.5's "two clients, one approval": `orchestrator::gate` appends
      // `ApprovalDecided` after consulting the approver, naming every terminal decision --
      // including `Cancelled`/`TimedOut`, which this client never SENDS itself but must still
      // be able to render (`decisionLabel` covers all five for exactly this reason). This
      // journal kind stays "hidden" in `chat.ts`'s own projection table (a second, competing
      // rendering there would double the notice this reducer already pushes below) -- the
      // reducer inspects the same event `chat.pushEvent` just folded, rather than `chat.ts`
      // growing a second export for it.
      if ("journal" in body && body.journal.type === "approval_decided") {
        const outcome = dismissDecided(approvals, body.journal.call);
        approvals = outcome.queue;
        if (outcome.wasOpen) {
          state.chat.push({
            kind: "notice",
            text: `this approval was decided elsewhere: ${decisionLabel(body.journal.decision)}`,
          });
        }
      }
      return [{ ...state, approvals, seqHigh, appliedCount: state.appliedCount + 1 }, []];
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

      // Branch 2 (`:832-836`): MID-TURN STEERING.
      if (shouldSteer(state.connected, state.turn === "running", true)) {
        state.chat.pushPendingEcho(event.text);
        return [
          { ...applied, steersInFlight: [...state.steersInFlight, event.text] },
          controlEffect({
            method: "turn/steer",
            params: { session, channel: "steer", drain: "one_at_a_time", content: textContent(event.text) },
          }),
        ];
      }

      // Branch 3 (`:838-857`): the slot is occupied by `turn/submit` itself, and `Steering` is
      // either unserved or there is no session to steer -- the FIRST queues visibly and echoes
      // once; a SECOND is refused with a notice and echoes NOTHING (it will never be sent, so an
      // echo would be a lie).
      if (state.turn === "running") {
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
      if (state.turn !== "running") {
        // `ui/Composer.tsx`'s own `escapeIntent` only dispatches this while a turn is running;
        // kept as a defensive no-op rather than a throw for a direct layer-1 dispatch.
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
