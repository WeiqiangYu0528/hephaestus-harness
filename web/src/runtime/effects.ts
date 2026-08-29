// The one place an `Effect` (`runtime/reducer.ts`) meets IO (Global Constraint 20). Kept
// separate from the reducer so the reducer stays provably pure -- `performEffect` is never
// called BY the reducer, only by whatever drives it (`main.tsx`, via the store's effect
// callback).
import { assertNever } from "../wire/assertNever";
import type { Effect } from "./reducer";
import type { RequestBody } from "./slot";

export interface EffectContext {
  /** Tears down any existing connection and opens a new one from scratch. A manual, user-
   * triggered retry needs no backoff ladder (Task 9's supervisor is what schedules an
   * AUTOMATIC retry with a delay); this is just "try again right now", which is safe to run as
   * many times as a human clicks the button. */
  reconnect(): void;
  /** Writes one ordinary request to the wire (Task 10/11): `main.tsx` wires this to
   * `ConnectionRuntime.send`. The reply is never returned from here -- it arrives later,
   * asynchronously, as an `rpc_reply` `AppEvent` dispatched from the connection's own
   * `onRouted` callback, exactly the way `Client::send` and `Client::route` are two separate
   * calls in `crates/tui/src/client.rs` rather than one blocking round trip. */
  sendRequest(body: RequestBody): void;
}

export function performEffect(effect: Effect, context: EffectContext): void {
  switch (effect.type) {
    case "reconnect":
      context.reconnect();
      return;
    case "send_request":
      context.sendRequest(effect.body);
      return;
    default:
      assertNever(effect);
  }
}
