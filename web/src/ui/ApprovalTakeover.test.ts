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
      argumentLines: [],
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
