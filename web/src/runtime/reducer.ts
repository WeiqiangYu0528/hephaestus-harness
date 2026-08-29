// The pure reducer (Global Constraint 20): `update(state, AppEvent) -> [state, Effect[]]`, no
// IO, framework-agnostic -- the direct transliteration of `crates/tui/src/app.rs`'s
// `App::update(&mut self, AppEvent) -> Vec<Effect>` and `crates/tui/src/lib.rs`'s `run`/
// `perform_effects` seam (tui-crate.md §7: "that split, not any test harness, is what makes
// layer 1 of §9 possible"). `runtime/store.ts` is the one place this meets a subscriber;
// `runtime/effects.ts` is the one place an `Effect` meets IO.
//
// Scope note for whoever picks up Task 9 or 10: this batch (Tasks 5-7) has no supervisor, no
// backoff ladder, and no session/turn/chat projection yet -- `AppState` is deliberately the
// SMALLEST shape that lets this task's own tests (the coalescing rule, the three banner
// sentences) hold without inventing a type a later task's own file list should introduce
// (Global Constraint 26). `appliedCount` stands in for "the chat projection now holds one more
// thing" until a real projection exists.
import { assertNever } from "../wire/assertNever";

/** The three failure states plus the two "things are fine" states a connection can be in.
 * `reconnecting`/`offline` are reachable ONLY by a test dispatching them directly today -- the
 * real wiring that PRODUCES them (a backoff timer, the browser's `online`/`offline` events) is
 * Task 9's supervisor, deliberately absent here (spec §8.4's three sentences must already be
 * distinct and renderable before anything drives them for real). */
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

export interface AppState {
  readonly connection: ConnectionStatus;
  readonly appliedCount: number;
}

export type AppEvent =
  | { readonly type: "connection_status"; readonly status: ConnectionStatus }
  /** A placeholder for the real per-token `StreamDelta` this reducer will fold over once a
   * chat projection exists (Constraint 26) -- today it exists ONLY to let this task's own
   * coalescing tests (spec §5.1: "the reducer applies every event immediately; the React
   * notification is coalesced") prove the rule against something, without inventing the real
   * projection ahead of its own task. */
  | { readonly type: "stream_delta" }
  /** The Retry-now button's intent (spec §8.4's `cannot_connect` sentence). */
  | { readonly type: "retry_now" };

/** What `update` hands back as data, for `runtime/effects.ts`'s `performEffect` to carry out.
 * One case today: Task 9's backoff ladder introduces the rest (`schedule_reconnect`,
 * `close_socket`, ...) when it lands -- inventing them now would be exactly the "type a later
 * task's own file list should introduce" Constraint 26 warns against. */
export type Effect = { readonly type: "reconnect" };

/** What `ui/ConnectionBanner.tsx` renders, pre-computed here rather than in `ui/` (Constraint
 * 14's table: `ui/` may import `wire/` for TYPES only, and this selector's exhaustiveness check
 * needs `assertNever`, a VALUE `wire/assertNever` exports -- so the switch, and the import,
 * belong on this side of the `runtime/` boundary; `ui/` only ever calls the pure function
 * through `runtime/store`'s re-export). The three disconnect sentences are spec §8.4, verbatim:
 * "reconnecting in Ns" with a Retry-now button, "offline -- waiting for the network" with NO
 * countdown (no timer is running -- showing one would be exactly the lie t3code names,
 * `../t3code/docs/internals/connection-runtime.md:88-91`), "cannot connect: <typed reason>"
 * with the remedy and a Retry button. `connecting`/`connected` render nothing (Constraint 10:
 * no banner for "everything is fine"). */
export interface BannerContent {
  /** `null` when nothing should render. */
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

export function initialState(): AppState {
  return { connection: { type: "connecting" }, appliedCount: 0 };
}

export function update(state: AppState, event: AppEvent): [AppState, Effect[]] {
  switch (event.type) {
    case "connection_status":
      return [{ connection: event.status, appliedCount: state.appliedCount + 1 }, []];
    case "stream_delta":
      return [{ ...state, appliedCount: state.appliedCount + 1 }, []];
    case "retry_now": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.connection.type !== "cannot_connect") {
        // Honesty over convenience (Constraint 10): retrying a connection that is not actually
        // blocked would be a click with no meaning. No effect, no state change beyond the count.
        return [applied, []];
      }
      return [{ connection: { type: "connecting" }, appliedCount: applied.appliedCount }, [{ type: "reconnect" }]];
    }
    default:
      return assertNever(event);
  }
}
