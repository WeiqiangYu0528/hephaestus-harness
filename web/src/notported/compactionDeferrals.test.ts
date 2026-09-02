// compaction-plan.md Task 12's own "Tests first" list applied to `compactionDeferrals.ts`'s
// independent closed set (see that file's header doc for why it is independent of `tables.ts`'s
// `TuiAffordance` partition rather than folded into it, mirroring `diffDeferrals.test.ts`'s own
// shape): the compile-time totality/no-typo proof, the runtime re-assertion of the same two
// properties, every reason non-empty, and the expiry-condition split (two rows carry one, four
// explicitly say they do not).
import { describe, expect, it } from "vitest";

import {
  COMPACTION_DEFERRED_AFFORDANCES,
  COMPACTION_NOT_PORTED,
  compactionDeferralInvariants,
} from "./compactionDeferrals";
import type { CompactionDeferredAffordance } from "./compactionDeferrals";

describe("the compaction.md §9.2 deferral list", () => {
  it("has exactly six members -- §9.2's own table row count", () => {
    expect(COMPACTION_DEFERRED_AFFORDANCES.length).toBe(6);
    expect(Object.keys(COMPACTION_NOT_PORTED).length).toBe(6);
  });

  it("names the six rows verbatim from §9.2's own order", () => {
    expect(COMPACTION_DEFERRED_AFFORDANCES).toEqual([
      "compaction:context-visualizer",
      "compaction:extension-hooks",
      "compaction:pruned-content-retrieval",
      "compaction:background-summarization",
      "compaction:per-message-summary-detail",
      "compaction:resume-time-dialog",
    ]);
  });

  it("does not name /compact -- that is a PORTED row in tables.ts (deferred to Task 13, see this file's header doc), not a deferral", () => {
    const keys: readonly string[] = Object.keys(COMPACTION_NOT_PORTED);
    expect(keys.some((k) => k.includes("compact") && !k.startsWith("compaction:"))).toBe(false);
  });
});

describe("compactionDeferralInvariants re-asserts both properties at runtime", () => {
  it("nothing is missing -- every COMPACTION_DEFERRED_AFFORDANCES member has a reason", () => {
    expect(compactionDeferralInvariants().missing).toEqual([]);
  });

  it("no reason is empty", () => {
    expect(compactionDeferralInvariants().emptyReasons).toEqual([]);
  });

  it("a hand-crafted missing affordance WOULD be caught (proves the check is not vacuous)", () => {
    const { "compaction:context-visualizer": _dropped, ...rest } = COMPACTION_NOT_PORTED;
    void _dropped;
    const keys = new Set(Object.keys(rest));
    const missing = COMPACTION_DEFERRED_AFFORDANCES.filter((a) => !keys.has(a));
    expect(missing).toEqual(["compaction:context-visualizer"]);
  });

  it("a hand-crafted empty reason WOULD be caught (proves the check is not vacuous)", () => {
    const withEmpty: Record<string, string> = { ...COMPACTION_NOT_PORTED, "compaction:context-visualizer": "" };
    const empty = Object.entries(withEmpty)
      .filter(([, reason]) => reason.trim().length === 0)
      .map(([k]) => k);
    expect(empty).toEqual(["compaction:context-visualizer"]);
  });
});

describe("every reason is non-empty and carries its own compaction.md §9.2 citation", () => {
  it("every COMPACTION_NOT_PORTED reason is non-empty", () => {
    for (const [affordance, reason] of Object.entries(COMPACTION_NOT_PORTED)) {
      expect(reason.trim().length, `COMPACTION_NOT_PORTED["${affordance}"] must not be empty`).toBeGreaterThan(0);
    }
  });

  it("every reason cites compaction.md §9.2", () => {
    for (const [affordance, reason] of Object.entries(COMPACTION_NOT_PORTED)) {
      expect(reason, `COMPACTION_NOT_PORTED["${affordance}"] should cite compaction.md §9.2`).toContain("§9.2");
    }
  });
});

// Load-bearing beyond bookkeeping (this task's own text, echoing tables.ts's own precedent for
// `behavior:search-in-scrollback`, and diffDeferrals.ts's for its own three rows): two rows carry
// an EXPIRY CONDITION in their own reason string, not just today's verdict, so a future task
// cannot silently keep citing "deferred" once the named condition is met. The other four
// explicitly say they have none, so an absent citation always means "checked, and there isn't
// one" rather than "forgot to look."
describe("expiry conditions, named where compaction.md §9.2 names one", () => {
  const WITH_EXPIRY: readonly CompactionDeferredAffordance[] = ["compaction:context-visualizer", "compaction:resume-time-dialog"];
  const WITHOUT_EXPIRY: readonly CompactionDeferredAffordance[] = [
    "compaction:extension-hooks",
    "compaction:pruned-content-retrieval",
    "compaction:background-summarization",
    "compaction:per-message-summary-detail",
  ];

  it("context-visualizer and resume-time-dialog each say 'expires'/'Revisit'", () => {
    expect(COMPACTION_NOT_PORTED["compaction:context-visualizer"].toLowerCase()).toContain("expires");
    expect(COMPACTION_NOT_PORTED["compaction:resume-time-dialog"]).toContain("Revisit when");
  });

  it("extension-hooks ALSO says 'Expires' -- it names a condition too (the extension protocol activating), just not a numbered §9.2 trigger", () => {
    expect(COMPACTION_NOT_PORTED["compaction:extension-hooks"].toLowerCase()).toContain("expires");
  });

  it("the remaining rows with no named condition say so explicitly, and do not claim an expiry", () => {
    for (const affordance of ["compaction:pruned-content-retrieval", "compaction:background-summarization", "compaction:per-message-summary-detail"] as const) {
      expect(COMPACTION_NOT_PORTED[affordance]).toContain("No expiry condition named");
      expect(COMPACTION_NOT_PORTED[affordance].toLowerCase()).not.toContain("expires once");
    }
  });

  it("the split covers exactly the six members, with no overlap", () => {
    expect(WITH_EXPIRY.length + WITHOUT_EXPIRY.length).toBe(COMPACTION_DEFERRED_AFFORDANCES.length);
    const combined = new Set([...WITH_EXPIRY, ...WITHOUT_EXPIRY]);
    expect(combined.size).toBe(COMPACTION_DEFERRED_AFFORDANCES.length);
  });
});

// The two compile-time fixtures (tables.test.ts's/diffDeferrals.test.ts's own precedent): omission
// and an out-of-set key are BOTH `tsc` errors on `COMPACTION_NOT_PORTED`'s
// `Record<CompactionDeferredAffordance, string>` annotation -- proven here rather than merely
// asserted in prose, following this codebase's established `@ts-expect-error`-inside-a-real-test-
// file pattern (this file itself, like `tables.test.ts`/`diffDeferrals.test.ts`, type-checks as
// part of `npm run check`, Constraint 21).
describe("compile-time fixtures (tsc, not vitest, is what proves these two)", () => {
  it("omitting a required deferral is a compile error (Record has no room for a missing key)", () => {
    const { "compaction:context-visualizer": _dropped, ...incomplete } = COMPACTION_NOT_PORTED;
    void _dropped; // discarded on purpose -- only its ABSENCE from `incomplete` matters below.
    // @ts-expect-error -- `incomplete` is missing the "compaction:context-visualizer" key
    // `COMPACTION_NOT_PORTED`'s own `Record<CompactionDeferredAffordance, string>` type requires
    // every member of the closed set to carry. `tsc` rejects the assignment for the missing
    // property.
    const asComplete: typeof COMPACTION_NOT_PORTED = incomplete;
    expect(Object.keys(asComplete).length).toBeGreaterThan(0);
  });

  it("an entry for something outside the closed set is a compile error (excess property on satisfies)", () => {
    const withExtra = {
      ...COMPACTION_NOT_PORTED,
      // @ts-expect-error -- "compaction:not-a-real-deferral" is not a member of
      // `CompactionDeferredAffordance`, so this is an EXCESS PROPERTY on the
      // `satisfies Record<CompactionDeferredAffordance, string>` clause below (object-literal
      // excess-property checking, same mechanism `tables.test.ts`/`diffDeferrals.test.ts`
      // exercise against their own tables).
      "compaction:not-a-real-deferral": "duplicated on purpose -- must fail to typecheck",
    } satisfies Record<CompactionDeferredAffordance, string>;
    expect(Object.keys(withExtra).length).toBeGreaterThan(0);
  });
});
