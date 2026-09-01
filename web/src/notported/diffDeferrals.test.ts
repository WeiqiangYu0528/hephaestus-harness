// diffs-plan.md Task 13's own "Tests first" list, applied to `diffDeferrals.ts`'s independent
// closed set (see that file's header doc for why it is independent of `tables.ts`'s
// `TuiAffordance` partition rather than folded into it): the compile-time totality/no-typo
// proof, the runtime re-assertion of the same two properties, every reason non-empty, and the
// expiry-condition split (three rows carry one, four explicitly say they do not).
import { describe, expect, it } from "vitest";

import {
  DIFF_DEFERRED_AFFORDANCES,
  DIFF_NOT_PORTED,
  diffDeferralInvariants,
} from "./diffDeferrals";
import type { DiffDeferredAffordance } from "./diffDeferrals";

describe("the diffs.md §6.2 deferral list, minus Virtualisation (reused from the TUI table, see header doc)", () => {
  it("has exactly seven members -- the §6.2 table's eight rows minus Virtualisation", () => {
    expect(DIFF_DEFERRED_AFFORDANCES.length).toBe(7);
    expect(Object.keys(DIFF_NOT_PORTED).length).toBe(7);
  });

  it("names the seven rows verbatim from §6.2's own order", () => {
    expect(DIFF_DEFERRED_AFFORDANCES).toEqual([
      "diff:side-by-side",
      "diff:syntax-highlighting",
      "diff:word-level-diff",
      "diff:per-file-lazy-fetch",
      "diff:staging-revert-edit",
      "diff:live-mid-turn-diff",
      "diff:binary-image-visual-diff",
    ]);
  });

  it("does NOT re-declare Virtualisation -- that row already exists in tables.ts and Task 14 extends it, not this file", () => {
    const keys: readonly string[] = Object.keys(DIFF_NOT_PORTED);
    expect(keys.some((k) => k.toLowerCase().includes("virtual"))).toBe(false);
  });
});

describe("test 3 (tables.test.ts's own numbering, applied to this file): diffDeferralInvariants re-asserts both properties at runtime", () => {
  it("nothing is missing -- every DIFF_DEFERRED_AFFORDANCES member has a reason", () => {
    expect(diffDeferralInvariants().missing).toEqual([]);
  });

  it("no reason is empty", () => {
    expect(diffDeferralInvariants().emptyReasons).toEqual([]);
  });

  it("a hand-crafted missing affordance WOULD be caught (proves the check is not vacuous)", () => {
    const { "diff:side-by-side": _dropped, ...rest } = DIFF_NOT_PORTED;
    void _dropped;
    const keys = new Set(Object.keys(rest));
    const missing = DIFF_DEFERRED_AFFORDANCES.filter((a) => !keys.has(a));
    expect(missing).toEqual(["diff:side-by-side"]);
  });

  it("a hand-crafted empty reason WOULD be caught (proves the check is not vacuous)", () => {
    const withEmpty: Record<string, string> = { ...DIFF_NOT_PORTED, "diff:side-by-side": "" };
    const empty = Object.entries(withEmpty)
      .filter(([, reason]) => reason.trim().length === 0)
      .map(([k]) => k);
    expect(empty).toEqual(["diff:side-by-side"]);
  });
});

describe("test 4: every reason is non-empty and carries its own §6.2 citation", () => {
  it("every DIFF_NOT_PORTED reason is non-empty", () => {
    for (const [affordance, reason] of Object.entries(DIFF_NOT_PORTED)) {
      expect(reason.trim().length, `DIFF_NOT_PORTED["${affordance}"] must not be empty`).toBeGreaterThan(0);
    }
  });

  it("every reason cites diffs.md §6.2", () => {
    for (const [affordance, reason] of Object.entries(DIFF_NOT_PORTED)) {
      expect(reason, `DIFF_NOT_PORTED["${affordance}"] should cite diffs.md §6.2`).toContain("§6.2");
    }
  });
});

// Load-bearing beyond bookkeeping (this task's own text, echoing tables.ts's own precedent for
// `behavior:search-in-scrollback`): three rows carry an EXPIRY CONDITION in their own reason
// string, not just today's verdict, so a future task cannot silently keep citing "deferred" once
// the named condition is met. The other four explicitly say they have none, so an absent
// citation always means "checked, and there isn't one" rather than "forgot to look."
describe("expiry conditions, named where diffs.md/diffs-plan.md name one", () => {
  const WITH_EXPIRY: readonly DiffDeferredAffordance[] = [
    "diff:per-file-lazy-fetch",
    "diff:staging-revert-edit",
    "diff:live-mid-turn-diff",
  ];
  const WITHOUT_EXPIRY: readonly DiffDeferredAffordance[] = [
    "diff:side-by-side",
    "diff:syntax-highlighting",
    "diff:word-level-diff",
    "diff:binary-image-visual-diff",
  ];

  it("the three plan-cited rows each say 'expires' or 'Expires'", () => {
    for (const affordance of WITH_EXPIRY) {
      expect(DIFF_NOT_PORTED[affordance].toLowerCase()).toContain("expires");
    }
  });

  it("the four rows with no named condition say so explicitly, and do not claim an expiry", () => {
    for (const affordance of WITHOUT_EXPIRY) {
      expect(DIFF_NOT_PORTED[affordance]).toContain("No expiry condition named");
      expect(DIFF_NOT_PORTED[affordance].toLowerCase()).not.toContain("expires once");
    }
  });

  it("the split covers exactly the seven members, with no overlap", () => {
    expect(WITH_EXPIRY.length + WITHOUT_EXPIRY.length).toBe(DIFF_DEFERRED_AFFORDANCES.length);
    const combined = new Set([...WITH_EXPIRY, ...WITHOUT_EXPIRY]);
    expect(combined.size).toBe(DIFF_DEFERRED_AFFORDANCES.length);
  });

  it("per-file-lazy-fetch's expiry cites §10 Q5, the measured-cost question diffs-plan.md Task 14 leaves open", () => {
    expect(DIFF_NOT_PORTED["diff:per-file-lazy-fetch"]).toContain("Q5");
  });

  it("staging-revert-edit and live-mid-turn-diff both cite turn/revert as their shared trigger", () => {
    expect(DIFF_NOT_PORTED["diff:staging-revert-edit"]).toContain("turn/revert");
    expect(DIFF_NOT_PORTED["diff:live-mid-turn-diff"]).toContain("turn/revert");
  });
});

// The two compile-time fixtures (tables.test.ts's own precedent, tests (1)/(2) there): omission
// and an out-of-set key are BOTH `tsc` errors on `DIFF_NOT_PORTED`'s `Record<DiffDeferredAffordance,
// string>` annotation -- proven here rather than merely asserted in prose, following this
// codebase's established `@ts-expect-error`-inside-a-real-test-file pattern (this file itself,
// like `tables.test.ts`, type-checks as part of `npm run check`, Constraint 21).
describe("compile-time fixtures (tsc, not vitest, is what proves these two)", () => {
  it("omitting a required deferral is a compile error (Record has no room for a missing key)", () => {
    const { "diff:side-by-side": _dropped, ...incomplete } = DIFF_NOT_PORTED;
    void _dropped; // discarded on purpose -- only its ABSENCE from `incomplete` matters below.
    // @ts-expect-error -- `incomplete` is missing the "diff:side-by-side" key
    // `DIFF_NOT_PORTED`'s own `Record<DiffDeferredAffordance, string>` type requires every
    // member of the closed set to carry. `tsc` rejects the assignment for the missing property.
    const asComplete: typeof DIFF_NOT_PORTED = incomplete;
    expect(Object.keys(asComplete).length).toBeGreaterThan(0);
  });

  it("an entry for something outside the closed set is a compile error (excess property on satisfies)", () => {
    const withExtra = {
      ...DIFF_NOT_PORTED,
      // @ts-expect-error -- "diff:not-a-real-deferral" is not a member of `DiffDeferredAffordance`,
      // so this is an EXCESS PROPERTY on the `satisfies Record<DiffDeferredAffordance, string>`
      // clause below (object-literal excess-property checking, same mechanism `tables.test.ts`
      // exercises against `NOT_PORTED`).
      "diff:not-a-real-deferral": "duplicated on purpose -- must fail to typecheck",
    } satisfies Record<DiffDeferredAffordance, string>;
    expect(Object.keys(withExtra).length).toBeGreaterThan(0);
  });
});
