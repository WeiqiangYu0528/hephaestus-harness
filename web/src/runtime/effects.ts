// The one place an `Effect` (`runtime/reducer.ts`) meets IO (Global Constraint 20). Kept
// separate from the reducer so the reducer stays provably pure -- `performEffect` is never
// called BY the reducer, only by whatever drives it (`main.tsx`, via the store's effect
// callback).
import { assertNever } from "../wire/assertNever";
import type { Effect } from "./reducer";

export interface EffectContext {
  /** Tears down any existing connection and opens a new one from scratch. A manual, user-
   * triggered retry needs no backoff ladder (Task 9's supervisor is what schedules an
   * AUTOMATIC retry with a delay); this is just "try again right now", which is safe to run as
   * many times as a human clicks the button. */
  reconnect(): void;
}

export function performEffect(effect: Effect, context: EffectContext): void {
  switch (effect.type) {
    case "reconnect":
      context.reconnect();
      return;
    default:
      assertNever(effect.type);
  }
}
