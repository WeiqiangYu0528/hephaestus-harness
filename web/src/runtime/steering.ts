// Interrupt/steer gating and the `Esc` decision (web-client-plan.md Task 14; spec §6.3, §7.4,
// §8.2). Pure -- `runtime/reducer.ts` is the one caller for the state-changing decisions
// (`shouldSteer`, and `interrupt_turn`'s own served/unserved branch inline in the reducer);
// `ui/Composer.tsx` reaches these through `runtime/store.ts`'s re-export (Constraint 14) for the
// purely presentational decisions (`steeringServed`, `escapeIntent`, the placeholder text).
import type { Connected } from "./connection";

/** Global Constraint 2's outbound half, `Steering`-specific: no Stop button, no steer-on-submit,
 * and `Esc` may not construct a `turn/interrupt` when this is `false` -- a control is rendered
 * (or sent) only when its capability is actually served. */
export function steeringServed(connected: Connected | null): boolean {
  return connected !== null && connected.capabilities.served.includes("steering");
}

/** The composer's placeholder while a turn is running. Typing mid-turn STEERS that turn: the
 * reducer's `submit_turn` branch sends a `turn/steer` whenever `Steering` is served
 * ({@link shouldSteer}), and the composer's primary button reads "Steer"
 * (`ui/Composer.tsx`'s `composerPrimaryLabel`) -- so the placeholder says so. It used to state the
 * v1 rule instead ("one turn at a time (v1) -- running since 8:33:53 PM", spec §8.2's "the queue is
 * visible or it does not exist"), which stopped describing the product when steering landed.
 * Named once here so `ui/Composer.tsx` never re-composes the sentence at a second call site.
 *
 * Only the COMPOSER's placeholder: the reducer's own refusal notice for a SECOND queued line (a
 * server without `Steering`) keeps its own wording, "(one turn at a time, v1)", and is not built
 * from this. */
// PROVENANCE: NONE -- fixed copy, not a measured or tunable value: the 2026-10-01 polish pass's
// replacement (from the coordinator's screenshot review) for the stale rule sentence below.
export const STEER_WHILE_RUNNING_PLACEHOLDER = "Steer the agent while it works…";

/** The composer's running placeholder: {@link STEER_WHILE_RUNNING_PLACEHOLDER}, whatever else is
 * known about the turn. It used to append WHEN the turn started ("running since 3:04:12 PM" -- the
 * F9 fix of the 2026-08-29 adversarial review, so a bystander tab watching another client's turn
 * was told something about duration); that went with the stale sentence it was appended to, and
 * the sidebar's session card now carries the duration ("Working 5m"), where it is read at a glance.
 * A function rather than the bare constant because `runtime/store.ts` re-exports it by this name,
 * which is how `ui/Composer.tsx` reaches it (Constraint 14: `ui/` imports only `runtime/store`). */
export function turnRunningPlaceholder(): string {
  return STEER_WHILE_RUNNING_PLACEHOLDER;
}

/** The v1 rule sentence the composer's placeholder used to print whenever a turn was running --
 * spec §8.2's own ruling, verbatim: "the queue is visible or it does not exist." NO LONGER SHOWN
 * ANYWHERE: {@link turnRunningPlaceholder} replaced it, and no component reads it. It stays only
 * because `runtime/store.ts` re-exports it by name and that file was outside the polish pass that
 * retired its one use -- delete this constant and that re-export together. */
// PROVENANCE: NONE -- a fixed rule sentence, not a measured or tunable value.
export const ONE_TURN_AT_A_TIME_PLACEHOLDER = "one turn at a time (v1)";

/** `App::submit_line`'s own mid-turn guard (`app.rs:832-835`), ported as a standalone predicate:
 * a submit becomes a `turn/steer` only with ALL THREE of a running turn, the capability, and a
 * live session -- missing any one of them falls through to the queue/refuse branch instead. */
export function shouldSteer(connected: Connected | null, turnRunning: boolean, hasSession: boolean): boolean {
  return turnRunning && hasSession && steeringServed(connected);
}

/** `Esc`'s three-way decision (spec §6.3's table). Deliberately does NOT distinguish "Steering
 * served" from "Steering unserved" at this layer -- both send the SAME intent
 * (`interrupt_turn`) to the reducer, which owns the served/unserved branch itself (it is the
 * one thing `runtime/reducer.test.ts` needs to exercise by dispatching an `AppEvent` directly,
 * with no `Composer` involved at all); duplicating that branch here would just be two places
 * that could drift apart on which sentence renders for the unserved case.
 *
 * The WEB order (deliberately inverted from the TUI's `session.rs:143-152` composer-clear-first
 * precedence, per this task's own ruling, spec §6.3): a running turn ALWAYS takes `Esc` before
 * the composer's own draft does, because a browser's Stop button already makes "clear my draft"
 * reachable without overloading the same key, and a visible Stop button is not a TUI idiom this
 * client owes a users-typed-something exception to. */
export type EscapeIntent = "interrupt_turn" | "clear_composer" | "noop";

export function escapeIntent(turnRunning: boolean, composerHasText: boolean): EscapeIntent {
  if (turnRunning) {
    return "interrupt_turn";
  }
  if (composerHasText) {
    return "clear_composer";
  }
  return "noop";
}
