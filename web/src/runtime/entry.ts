// The chat-first entry sequence (Task 10, spec §6.1 as amended by gui.md §7.6 / Amendment 3):
// `initialize -> models/list -> session/list -> (session/resume | session/create) ->
// stream/subscribe`, each request sequential on the slot (Global Constraint 7), never
// pipelined, never inside a component. `initialize` already happened as the connection
// handshake (`runtime/connection.ts`); this module owns everything AFTER that, as a pure state
// machine `runtime/reducer.ts` steps forward one reply at a time -- no IO, no timers, nothing a
// test needs a socket for.
//
// Three honest-empty terminal states (Constraint 10; the plan's own rejected-options table): no
// workspace, no provider (an empty roster), and a fourth this module adds defensively -- `failed`
// -- for an RPC error at any step (the task text names only the first two as its own "honest
// empty" pair plus the `TurnExecution`-unserved case, which is NOT this module's concern: that
// one is a capability check against `Connected.capabilities`, made at render time by
// `runtime/reducer.ts`'s `noComposerNoticeFor`/`turnExecutionServed`, because it does not gate
// whether a SESSION gets created, only whether a composer renders once one has).
import type { Connected } from "./connection";
import type { Outcome, RequestBody } from "./slot";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { Seq } from "../wire/generated/Seq";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import { assertNever } from "../wire/assertNever";

/** `stream/subscribe { from_seq: 0 }` (spec's own entry sequence): replay begins at the very
 * start of the log, always -- this client never resumes a subscription from a remembered
 * cursor (that would be Task 16's reconnect story). `Seq` is a branded `number`
 * (`generated/Seq.ts`); this is the one place a literal `Seq` value is needed with no server
 * frame to decode it from, so it is asserted here once rather than at each of the two call
 * sites below. */
const FROM_GENESIS: Seq = 0 as Seq;

export type EntryState =
  | { readonly kind: "idle" }
  | { readonly kind: "awaiting_models" }
  | { readonly kind: "awaiting_sessions"; readonly models: readonly ModelProfileView[] }
  | { readonly kind: "awaiting_create"; readonly models: readonly ModelProfileView[] }
  | { readonly kind: "awaiting_resume"; readonly models: readonly ModelProfileView[] }
  | {
      readonly kind: "awaiting_subscribe";
      readonly models: readonly ModelProfileView[];
      readonly summary: SessionSummary;
      readonly repaired: number;
    }
  | { readonly kind: "ready"; readonly models: readonly ModelProfileView[]; readonly summary: SessionSummary }
  | { readonly kind: "no_workspace" }
  | { readonly kind: "no_provider" }
  | { readonly kind: "failed"; readonly detail: string };

export function initialEntryState(): EntryState {
  return { kind: "idle" };
}

/** The most recently updated NON-CLOSED session (the `--continue` default, tui-crate.md §5.1),
 * or `null` when the roster has none -- a closed session is never the target. Ties broken by
 * `updated_at` alone; the list itself has no other declared order to fall back on
 * (`session/list`'s own response makes no ordering guarantee), so this is the one place order
 * matters and it is computed explicitly rather than assumed from array position. */
export function pickResumeTarget(sessions: readonly SessionSummary[]): SessionSummary | null {
  let best: SessionSummary | null = null;
  for (const session of sessions) {
    if (session.closed) {
      continue;
    }
    if (best === null || session.updated_at > best.updated_at) {
      best = session;
    }
  }
  return best;
}

/** Step 1 (test 5's outbound half): `models/list`, but ONLY when a workspace is known (test 7)
 * and the `Models` capability is actually served (Constraint 2's outbound half) -- an unserved
 * capability gets no request at all, not a request this build knows will be refused. */
export function start(connected: Connected): [EntryState, readonly RequestBody[]] {
  if (connected.workspace === null) {
    return [{ kind: "no_workspace" }, []];
  }
  if (!connected.capabilities.served.includes("models")) {
    return [{ kind: "no_provider" }, []];
  }
  return [{ kind: "awaiting_models" }, [{ method: "models/list", params: {} }]];
}

/** Advances the sequence by one reply. `connected` is threaded through for `workspace`/`cwd` at
 * the `session/create` step -- the ONLY place this module ever originates a `cwd` string, and
 * it is always `connected.workspace` verbatim (test 6: never canonicalized, trimmed, or
 * guessed). A reply that does not match the step currently awaited (should not happen: one
 * ordinary request occupies the slot at a time) is ignored rather than thrown -- a defensive
 * no-op, not a silent state change. */
export function advance(state: EntryState, connected: Connected, outcome: Outcome): [EntryState, readonly RequestBody[]] {
  if (!outcome.ok) {
    return [{ kind: "failed", detail: outcome.error.message }, []];
  }
  const response = outcome.value;

  switch (state.kind) {
    case "awaiting_models": {
      if (response.type !== "models") {
        return [state, []];
      }
      if (response.models.length === 0) {
        return [{ kind: "no_provider" }, []];
      }
      return [
        { kind: "awaiting_sessions", models: response.models },
        [{ method: "session/list", params: { limit: 50, cwd: null, hidden: "exclude" } }],
      ];
    }

    case "awaiting_sessions": {
      if (response.type !== "sessions") {
        return [state, []];
      }
      const target = pickResumeTarget(response.sessions);
      if (target === null) {
        const model = state.models[0];
        if (model === undefined) {
          // Unreachable: `awaiting_sessions` is only ever entered with a non-empty roster
          // (the `awaiting_models` branch above short-circuits an empty one to `no_provider`).
          return [{ kind: "no_provider" }, []];
        }
        return [
          { kind: "awaiting_create", models: state.models },
          [
            {
              method: "session/create",
              params: { cwd: connected.workspace ?? "", model: model.name, parent: null, forked_from: null },
            },
          ],
        ];
      }
      return [
        { kind: "awaiting_resume", models: state.models },
        [{ method: "session/resume", params: { session: target.id } }],
      ];
    }

    case "awaiting_create": {
      if (response.type !== "session_created") {
        return [state, []];
      }
      return [
        { kind: "awaiting_subscribe", models: state.models, summary: response.summary, repaired: 0 },
        [{ method: "stream/subscribe", params: { session: response.summary.id, from_seq: FROM_GENESIS } }],
      ];
    }

    case "awaiting_resume": {
      if (response.type !== "session_resumed") {
        return [state, []];
      }
      return [
        {
          kind: "awaiting_subscribe",
          models: state.models,
          summary: response.summary,
          repaired: response.repaired.length,
        },
        [{ method: "stream/subscribe", params: { session: response.summary.id, from_seq: FROM_GENESIS } }],
      ];
    }

    case "awaiting_subscribe": {
      if (response.type !== "subscribed") {
        return [state, []];
      }
      return [{ kind: "ready", models: state.models, summary: state.summary }, []];
    }

    case "idle":
    case "ready":
    case "no_workspace":
    case "no_provider":
    case "failed":
      // A reply arriving with nothing left to advance (a stray, or a reconnect's own concern --
      // Task 16, out of this batch's scope) is ignored rather than thrown.
      return [state, []];

    default:
      return assertNever(state);
  }
}

/** The one honest sentence each terminal entry state renders (Constraint 10: three distinct
 * missing-fact sentences, never shared). `null` while the sequence is still working, or once
 * `ready` -- both cases where `ui/App.tsx` renders the transcript/composer area instead. */
export interface EntryNotice {
  readonly sentence: string;
}

export function entryNoticeFor(state: EntryState): EntryNotice | null {
  switch (state.kind) {
    case "idle":
    case "awaiting_models":
    case "awaiting_sessions":
    case "awaiting_create":
    case "awaiting_resume":
    case "awaiting_subscribe":
    case "ready":
      return null;
    case "no_workspace":
      return {
        sentence:
          "this daemon does not know its own project directory — start it from inside the project " +
          "you want to work in (`hephaestus serve --db …`)",
      };
    case "no_provider":
      return {
        sentence:
          "no model provider is configured — run Ollama locally, set ANTHROPIC_API_KEY or " +
          "OPENAI_API_KEY, or write a hephaestus.toml",
      };
    case "failed":
      return { sentence: `the daemon refused to start a session: ${state.detail}` };
    default:
      return assertNever(state);
  }
}
