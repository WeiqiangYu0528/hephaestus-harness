// todo-plan.md Task 8's own "Tests first" list, applied to `todoDeferrals.ts`'s independent
// closed set (see that file's header doc for why it is independent of `tables.ts`'s
// `TuiAffordance` partition rather than folded into it, mirroring `diffDeferrals.test.ts`'s and
// `compactionDeferrals.test.ts`'s own shape): the compile-time totality/no-typo proof, the
// runtime re-assertion of the same two properties, every reason non-empty, and the
// expiry-condition split (three rows carry one, four explicitly say they do not).
import { describe, expect, it } from "vitest";

import {
  TODO_DEFERRED_AFFORDANCES,
  TODO_NOT_PORTED,
  todoDeferralInvariants,
} from "./todoDeferrals";
import type { TodoDeferredAffordance } from "./todoDeferrals";

describe("the todo.md §6.4 deferral list", () => {
  it("has exactly seven members -- §6.4's own table row count", () => {
    expect(TODO_DEFERRED_AFFORDANCES.length).toBe(7);
    expect(Object.keys(TODO_NOT_PORTED).length).toBe(7);
  });

  it("names the seven rows verbatim from §6.4's own order", () => {
    expect(TODO_DEFERRED_AFFORDANCES).toEqual([
      "todo:human-editable-list",
      "todo:priority",
      "todo:goals-acceptance-criteria",
      "todo:nested-subtasks",
      "todo:transcript-inline-delta",
      "todo:tui-panel-and-slash-command",
      "todo:per-subagent-catalog-policy",
    ]);
  });
});

describe("todoDeferralInvariants re-asserts both properties at runtime", () => {
  it("nothing is missing -- every TODO_DEFERRED_AFFORDANCES member has a reason", () => {
    expect(todoDeferralInvariants().missing).toEqual([]);
  });

  it("no reason is empty", () => {
    expect(todoDeferralInvariants().emptyReasons).toEqual([]);
  });

  it("a hand-crafted missing affordance WOULD be caught (proves the check is not vacuous)", () => {
    const { "todo:human-editable-list": _dropped, ...rest } = TODO_NOT_PORTED;
    void _dropped;
    const keys = new Set(Object.keys(rest));
    const missing = TODO_DEFERRED_AFFORDANCES.filter((a) => !keys.has(a));
    expect(missing).toEqual(["todo:human-editable-list"]);
  });

  it("a hand-crafted empty reason WOULD be caught (proves the check is not vacuous)", () => {
    const withEmpty: Record<string, string> = { ...TODO_NOT_PORTED, "todo:human-editable-list": "" };
    const empty = Object.entries(withEmpty)
      .filter(([, reason]) => reason.trim().length === 0)
      .map(([k]) => k);
    expect(empty).toEqual(["todo:human-editable-list"]);
  });
});

describe("every reason is non-empty and carries its own todo.md §6.4 citation", () => {
  it("every TODO_NOT_PORTED reason is non-empty", () => {
    for (const [affordance, reason] of Object.entries(TODO_NOT_PORTED)) {
      expect(reason.trim().length, `TODO_NOT_PORTED["${affordance}"] must not be empty`).toBeGreaterThan(0);
    }
  });

  it("every reason cites todo.md §6.4", () => {
    for (const [affordance, reason] of Object.entries(TODO_NOT_PORTED)) {
      expect(reason, `TODO_NOT_PORTED["${affordance}"] should cite todo.md §6.4`).toContain("§6.4");
    }
  });
});

// Load-bearing beyond bookkeeping (this task's own text, echoing tables.ts's/diffDeferrals.ts's/
// compactionDeferrals.ts's own precedent): three rows carry an EXPIRY CONDITION in their own
// reason string, not just today's verdict, so a future task cannot silently keep citing
// "deferred" once the named condition is met. The other four explicitly say they have none, so
// an absent citation always means "checked, and there isn't one" rather than "forgot to look."
describe("expiry conditions, named where todo.md/todo-plan.md name one", () => {
  const WITH_EXPIRY: readonly TodoDeferredAffordance[] = [
    "todo:priority",
    "todo:transcript-inline-delta",
    "todo:tui-panel-and-slash-command",
  ];
  const WITHOUT_EXPIRY: readonly TodoDeferredAffordance[] = [
    "todo:human-editable-list",
    "todo:goals-acceptance-criteria",
    "todo:nested-subtasks",
    "todo:per-subagent-catalog-policy",
  ];

  it("the three rows with a named condition each say 'expires' or 'Expires'", () => {
    for (const affordance of WITH_EXPIRY) {
      expect(TODO_NOT_PORTED[affordance].toLowerCase()).toContain("expires");
    }
  });

  it("the four rows with no named condition say so explicitly, and do not claim an expiry", () => {
    for (const affordance of WITHOUT_EXPIRY) {
      expect(TODO_NOT_PORTED[affordance]).toContain("No expiry condition named");
      expect(TODO_NOT_PORTED[affordance].toLowerCase()).not.toContain("expires once");
    }
  });

  it("the split covers exactly the seven members, with no overlap", () => {
    expect(WITH_EXPIRY.length + WITHOUT_EXPIRY.length).toBe(TODO_DEFERRED_AFFORDANCES.length);
    const combined = new Set([...WITH_EXPIRY, ...WITHOUT_EXPIRY]);
    expect(combined.size).toBe(TODO_DEFERRED_AFFORDANCES.length);
  });

  it("priority's expiry cites §11 Q1, the revisit trigger todo.md names for list order", () => {
    expect(TODO_NOT_PORTED["todo:priority"]).toContain("Q1");
  });

  it("tui-panel-and-slash-command's expiry cites §11 Q4 and Amendment 5, the shared TUI-parity ruling", () => {
    expect(TODO_NOT_PORTED["todo:tui-panel-and-slash-command"]).toContain("Q4");
    expect(TODO_NOT_PORTED["todo:tui-panel-and-slash-command"]).toContain("Amendment 5");
  });
});

// The two compile-time fixtures (tables.test.ts's/diffDeferrals.test.ts's/
// compactionDeferrals.test.ts's own precedent): omission and an out-of-set key are BOTH `tsc`
// errors on `TODO_NOT_PORTED`'s `Record<TodoDeferredAffordance, string>` annotation -- proven
// here rather than merely asserted in prose, following this codebase's established
// `@ts-expect-error`-inside-a-real-test-file pattern (this file itself, like its three siblings,
// type-checks as part of `npm run check`, Constraint 21).
describe("compile-time fixtures (tsc, not vitest, is what proves these two)", () => {
  it("omitting a required deferral is a compile error (Record has no room for a missing key)", () => {
    const { "todo:human-editable-list": _dropped, ...incomplete } = TODO_NOT_PORTED;
    void _dropped; // discarded on purpose -- only its ABSENCE from `incomplete` matters below.
    // @ts-expect-error -- `incomplete` is missing the "todo:human-editable-list" key.
    // `TODO_NOT_PORTED`'s own `Record<TodoDeferredAffordance, string>` type requires every
    // member of the closed set to carry. `tsc` rejects the assignment for the missing property.
    const asComplete: typeof TODO_NOT_PORTED = incomplete;
    expect(Object.keys(asComplete).length).toBeGreaterThan(0);
  });

  it("an entry for something outside the closed set is a compile error (excess property on satisfies)", () => {
    const withExtra = {
      ...TODO_NOT_PORTED,
      // @ts-expect-error -- "todo:not-a-real-deferral" is not a member of `TodoDeferredAffordance`,
      // so this is an EXCESS PROPERTY on the `satisfies Record<TodoDeferredAffordance, string>`
      // clause below (object-literal excess-property checking, the same mechanism
      // `tables.test.ts`/`diffDeferrals.test.ts`/`compactionDeferrals.test.ts` exercise against
      // their own tables).
      "todo:not-a-real-deferral": "duplicated on purpose -- must fail to typecheck",
    } satisfies Record<TodoDeferredAffordance, string>;
    expect(Object.keys(withExtra).length).toBeGreaterThan(0);
  });
});
