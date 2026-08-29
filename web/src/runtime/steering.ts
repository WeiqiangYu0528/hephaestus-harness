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

/** Spec §8.2's own ruling, verbatim: "the queue is visible or it does not exist." The composer's
 * placeholder says the rule outright whenever a turn is running, regardless of whether
 * `Steering` happens to be served -- queuing is the v1 floor every server gets; steering is the
 * capability layered on top of it. Named once here so `ui/Composer.tsx` never re-composes the
 * sentence at a second call site. */
// PROVENANCE: NONE -- a fixed rule sentence, not a measured or tunable value.
export const ONE_TURN_AT_A_TIME_PLACEHOLDER = "one turn at a time (v1)";

/** F9 fix (design, adversarial review 2026-08-29): "it shows the queued line, the elapsed time,
 * and the rule" -- the composer's placeholder already states the rule
 * ({@link ONE_TURN_AT_A_TIME_PLACEHOLDER}); this adds WHEN the running turn started, so a
 * bystander tab watching another client's turn (or this client's own) is told something about
 * duration rather than just that one is running.
 *
 * Deliberately NOT a live-ticking "elapsed Ns" counter: computing one would need `Date.now()` at
 * render time, which `ui/Composer.tsx`'s own render is a React component render function and may
 * not do (`react-hooks/purity`'s own rule: "Cannot call impure function during render" -- the
 * same reasoning that keeps `setInterval`/`setTimeout` confined to `runtime/`, Constraint 14's
 * forbidden-identifier rule, `scripts/check_boundaries.py`'s `FORBIDDEN_OUTSIDE_RUNTIME`). A
 * clock-start TIMESTAMP, by contrast, is a pure function of the one fact this client actually
 * has -- `state.turnRunningSince`, itself sourced from the wire's own `Event.at`, never a local
 * clock read (Global Constraint 20: the reducer stays pure) -- and a human reading "running
 * since 3:04:12 PM" beside their own wall clock gets the same information a fabricated "Ns"
 * counter would have given, honestly, with no impure call anywhere in the render path.
 * `turnRunningSince === null` (nothing known yet) falls back to the bare rule sentence --
 * Constraint 10's "no fabricated number" rather than inventing a start time out of nothing. */
export function turnRunningPlaceholder(turnRunningSince: number | null): string {
  if (turnRunningSince === null) {
    return ONE_TURN_AT_A_TIME_PLACEHOLDER;
  }
  return `${ONE_TURN_AT_A_TIME_PLACEHOLDER} — running since ${new Date(turnRunningSince).toLocaleTimeString()}`;
}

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
