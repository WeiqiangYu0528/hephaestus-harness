// `ApprovalTakeover.tsx` is a `.tsx` render (JSX) with no DOM to render into at layer 1 (Global
// Constraint 13, no jsdom -- the same rationale `ui/App.test.ts` and `ui/ConnectionBanner.tsx`'s
// own header doc state). What CAN be proven with no DOM at all is the compile-time half of the
// Sanitized-brand ruling: `ApprovalPanelProps` (this file's own import) accepts `Sanitized`
// fields only, and a raw, un-cast `string` -- exactly the shape `pending.prompt.name` arrives in
// before anyone calls `sanitize()` on it -- is a COMPILE ERROR against it. `tsc --noEmit` (part
// of `npm run check`) is what actually enforces this; if `ApprovalPanelProps` is ever loosened
// back to plain `string` fields, the `@ts-expect-error` below becomes an UNUSED directive, which
// `tsc` reports as its own error, so this fixture fails loudly either way.
import { describe, expect, it } from "vitest";

import { TAKEOVER_KEYDOWN_LISTENER_OPTIONS } from "../constants";
import { sanitize } from "../runtime/store";
import type { ApprovalPanelProps } from "./ApprovalTakeover";

describe("the approval panel's props (Task 12 attack table item 8, against Task 13's real consumer)", () => {
  it("cannot be satisfied by a raw, un-sanitized string with no cast (compile-time only; see the line above this test)", () => {
    // Exactly the shape a raw wire field arrives in -- `pending.prompt.name` before `sanitize()`
    // ever touches it.
    const rawToolNameFromServer: string = "bash";

    const props: ApprovalPanelProps = {
      // @ts-expect-error -- `toolName` is branded `Sanitized`; a plain, un-cast `string` (the
      // exact shape a raw server field arrives in) is not assignable without sanitize().
      toolName: rawToolNameFromServer,
      // A REAL `Sanitized` value (via `sanitize`, the one producer) -- not a cast, and not the
      // empty-array trick the old `argumentLines: []` field used (which type-checked only
      // because an empty array has no element to check against `Sanitized`). F4's fix replaced
      // the wrapped-lines array with a single field, so this fixture needs one genuine
      // `Sanitized` string to prove the OTHER four fields are what actually fail to compile.
      argumentText: sanitize("", "strict").text,
      // @ts-expect-error -- same brand, same reasoning: `summary` accepts no raw string either.
      summary: "run `date`",
      // @ts-expect-error -- and neither does `policy`.
      policy: "tool-policy",
      // @ts-expect-error -- nor `callId`.
      callId: "toolu_9",
      queuedCount: 0,
      escapedNotice: null,
      nonAsciiWarning: false,
    };

    // Never reached: this test's whole value is the four lines above failing to compile
    // without their `@ts-expect-error` directives. The runtime assertion just keeps `props`
    // "used" for lint.
    expect(props.queuedCount).toBe(0);
  });
});

// F7 fix (adversarial review 2026-08-29, batch W6): M18 (`capture: true` -> `capture: false`
// at the takeover's own `document.addEventListener`/`removeEventListener` calls) survived
// every existing test, because nothing previously read the listener's OWN options object as
// data -- a DOM-driven test could observe it only by actually dispatching a capture-phase-vs-
// bubble-phase race, which Global Constraint 13 bans at this layer anyway (no jsdom). Pulling
// the options object out as a named export (`constants.ts`'s `TAKEOVER_KEYDOWN_LISTENER_OPTIONS`)
// turns "is this listener still registered in the capture phase" into a plain, no-DOM structural
// fact this test can assert directly -- the SAME object `ApprovalTakeover.tsx` passes to both
// calls, per that file's own comment.
//
// The keyboard-OWNERSHIP-ORDER half of Task 13's ruling (the modal outranks a future overlay or
// model picker, `session.rs:86-94`'s ordering) is NOT pinned here: neither exists yet in this
// client (Task 15's own scope), so there is nothing to race against today. Recorded rather than
// silently skipped, per the review's own note.
describe("the takeover's document-level keydown listener (F7: M18, capture:true survives)", () => {
  it("registers in the CAPTURE phase, checked before any other handler could see the key", () => {
    expect(TAKEOVER_KEYDOWN_LISTENER_OPTIONS.capture).toBe(true);
  });
});
