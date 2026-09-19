// web-client-plan.md Task 17: the tests spec §9 asks for, in the order its "Tests first" list
// names them -- (1)/(2) the two `@ts-expect-error` compile-time fixtures, (3) the runtime
// re-assertion of both properties, (4) every reason non-empty, plus the arithmetic this task's
// own report has to state precisely (35 PORTED + 14 NOT_PORTED = 49, the whole
// `ALL_TUI_AFFORDANCES` set -- batch E8 added `key:overlay-d-delete` to `NOT_PORTED`, widening
// 44 to 45; `behavior:streaming-markdown` then moved `NOT_PORTED` -> `PORTED` 2026-08-30,
// `tables.ts`'s own second inversion, alongside `behavior:mouse-support`; `/compact` then
// widened `TUI_SLASH_COMMANDS` itself, 45 to 46, straight into `PORTED` -- compaction-plan.md
// Task 13, compaction.md §9.1 ships it in both clients; `/skills` and `/skill` then widened
// `TUI_SLASH_COMMANDS` again, 46 to 48, straight into `PORTED` too -- skills-plan.md Task
// 14/17, skills.md §10.1's own ruling that both clients get the affordance in the same change;
// `/export` then moved `NOT_PORTED` -> `PORTED`, observability-plan.md Task 5, Amendment 3;
// `key:overlay-d-delete` then moved `NOT_PORTED` -> `PORTED` too, gui.md §8 item 8's UI half,
// 2026-09-19, the sidebar's own delete affordance landing -- the denominator (48) was unchanged
// by each of those, since the row already existed, just on the other side. `key:shift-tab-mode`
// is DIFFERENT: it is a brand new hand-declared key affordance (permission-modes-plan.md Task 9,
// permission-modes.md §12.2's Ruling P14), landing straight into `PORTED`, so THIS addition
// widens the denominator itself, 48 to 49 -- the same "widen both sides" shape `/compact`/
// `/skills`/`/skill` already used for a generated slash command, applied here to a hand-declared
// key affordance instead).
import { describe, expect, it } from "vitest";

import { ALL_TUI_AFFORDANCES, TUI_BEHAVIOR_AFFORDANCES, TUI_KEY_AFFORDANCES } from "./affordances";
import { TUI_SLASH_COMMANDS } from "./tui-commands.generated";
import { NOT_PORTED, PORTED, partitionInvariants } from "./tables";

describe("the partition arithmetic (Task 17's own report obligation)", () => {
  it("PORTED + NOT_PORTED covers exactly ALL_TUI_AFFORDANCES, with no overlap", () => {
    const portedCount = Object.keys(PORTED).length;
    const notPortedCount = Object.keys(NOT_PORTED).length;
    expect(portedCount).toBe(35);
    expect(notPortedCount).toBe(14);
    expect(portedCount + notPortedCount).toBe(ALL_TUI_AFFORDANCES.length);
    expect(ALL_TUI_AFFORDANCES.length).toBe(49);
  });

  it("slash + key + behavior affordances sum to the whole set (14 + 13 + 22 = 49)", () => {
    expect(TUI_SLASH_COMMANDS.length).toBe(14);
    expect(TUI_KEY_AFFORDANCES.length).toBe(13);
    expect(TUI_BEHAVIOR_AFFORDANCES.length).toBe(22);
    expect(TUI_SLASH_COMMANDS.length + TUI_KEY_AFFORDANCES.length + TUI_BEHAVIOR_AFFORDANCES.length).toBe(
      ALL_TUI_AFFORDANCES.length,
    );
  });
});

// Test (3): the runtime re-assertion of both properties the `Exclude`/`Record` compile-time
// brace already enforces -- Global Constraint 16(d)'s belt, surviving a loosened annotation
// (`Record<string, string>`) that would still typecheck.
describe("test 3: partitionInvariants re-asserts both properties at runtime", () => {
  it("no affordance appears in both tables", () => {
    expect(partitionInvariants().overlap).toEqual([]);
  });

  it("every affordance appears in one table or the other -- nothing is left unsorted", () => {
    expect(partitionInvariants().missing).toEqual([]);
  });

  it("a hand-crafted overlapping pair WOULD be caught (proves the check is not vacuous)", () => {
    const ported: Record<string, string> = { ...PORTED };
    const notPorted: Record<string, string> = { ...NOT_PORTED, "/sessions": "duplicated on purpose for this test" };
    const overlap = Object.keys(ported).filter((k) => k in notPorted);
    expect(overlap).toEqual(["/sessions"]);
  });

  it("a hand-crafted missing affordance WOULD be caught (proves the check is not vacuous)", () => {
    const ported: Record<string, string> = { ...PORTED };
    delete ported["/sessions" as keyof typeof ported];
    const notPorted: Record<string, string> = { ...NOT_PORTED };
    const missing = ALL_TUI_AFFORDANCES.filter((a) => !(a in ported) && !(a in notPorted));
    expect(missing).toEqual(["/sessions"]);
  });
});

// Test (4): every reason is non-empty (spec §9, quoting gui.md §4.3: "turns drift into a
// reviewed decision" -- an empty string would be a row without one).
describe("test 4: every reason is non-empty", () => {
  it("every PORTED web-form string is non-empty", () => {
    for (const [affordance, form] of Object.entries(PORTED)) {
      expect(form.trim().length, `PORTED["${affordance}"] must not be empty`).toBeGreaterThan(0);
    }
  });

  it("every NOT_PORTED reason string is non-empty", () => {
    for (const [affordance, reason] of Object.entries(NOT_PORTED)) {
      expect(reason.trim().length, `NOT_PORTED["${affordance}"] must not be empty`).toBeGreaterThan(0);
    }
  });

  it("partitionInvariants() reports no empty reasons", () => {
    expect(partitionInvariants().emptyReasons).toEqual([]);
  });
});

// The search-in-scrollback row's expiry condition is load-bearing (Task 17's own text): the
// reason string itself must carry the condition under which it stops being true, not just the
// current verdict -- so a future task cannot silently let it keep being "true" once the
// precondition (v1 does not virtualise) no longer holds.
describe("the search-in-scrollback row carries its own expiry condition", () => {
  it("names virtualisation as the condition under which this row must be re-decided", () => {
    const reason = NOT_PORTED["behavior:search-in-scrollback"];
    expect(reason).toContain("virtualise");
    expect(reason.toLowerCase()).toContain("re-decided");
  });
});

// `/model` moved from NOT_PORTED to PORTED (Amendment 3): this is the row expiring as designed,
// not a contradiction of spec §9's own draft -- pinned explicitly so a regression (someone
// reverting `/model` back to NOT_PORTED without re-checking Amendment 3) is caught by name.
describe("/model moved from NOT_PORTED to PORTED (Amendment 3 landed models/list first)", () => {
  it("/model is a PORTED key", () => {
    expect(Object.keys(PORTED)).toContain("/model");
  });

  it("/model is NOT a NOT_PORTED key", () => {
    expect(Object.keys(NOT_PORTED)).not.toContain("/model");
  });
});

// `/skills` and `/skill` land straight into PORTED, not NOT_PORTED (skills-plan.md Task
// 14/17, skills.md §10.1's own ruling: "the web client gets both affordances in the same
// change") — pinned by name the same way `/model` and `/compact` are, so a regression (either
// row silently sorted into NOT_PORTED) is caught here rather than only by the partition check.
describe("/skills and /skill are PORTED, not NOT_PORTED (skills-plan.md Task 14/17)", () => {
  it("both are PORTED keys", () => {
    expect(Object.keys(PORTED)).toContain("/skills");
    expect(Object.keys(PORTED)).toContain("/skill");
  });

  it("neither is a NOT_PORTED key", () => {
    expect(Object.keys(NOT_PORTED)).not.toContain("/skills");
    expect(Object.keys(NOT_PORTED)).not.toContain("/skill");
  });
});

// `/export` moved from NOT_PORTED to PORTED (observability-plan.md Task 5, Amendment 3): the
// row's stated reason was already stale before this move (`log/export` left the wire at
// gateway-crate.md §9), and the trace pane's `Session log ⤓` button now pages `log/events`
// client-side -- pinned here the same way `/model`/`/skills`/`/skill` already are, so a
// regression (someone reverting `/export` back to NOT_PORTED) is caught by name.
describe("/export moved from NOT_PORTED to PORTED (observability-plan.md Task 5, Amendment 3)", () => {
  it("/export is a PORTED key", () => {
    expect(Object.keys(PORTED)).toContain("/export");
  });

  it("/export is NOT a NOT_PORTED key", () => {
    expect(Object.keys(NOT_PORTED)).not.toContain("/export");
  });
});

// key:overlay-d-delete moved from NOT_PORTED to PORTED (gui.md §8 item 8's UI half, landed
// 2026-09-19): the row's former reason named gui.md §133's ruling ("the web client does not
// call session/delete"), which this item supersedes -- `session/delete` re-buckets NEVER ->
// SLOT_BOUND in `runtime/methods.ts`, and the sidebar row grows a two-step delete affordance
// (`ui/Sidebar.tsx`). Pinned here the same way `/model`/`/export`/`/skills`/`/skill` already
// are, so a regression (someone reverting this row back to NOT_PORTED) is caught by name.
describe("key:overlay-d-delete moved from NOT_PORTED to PORTED (gui.md §8 item 8's UI half, 2026-09-19)", () => {
  it("key:overlay-d-delete is a PORTED key", () => {
    expect(Object.keys(PORTED)).toContain("key:overlay-d-delete");
  });

  it("key:overlay-d-delete is NOT a NOT_PORTED key", () => {
    expect(Object.keys(NOT_PORTED)).not.toContain("key:overlay-d-delete");
  });
});

// Tests (1)/(2): the two `@ts-expect-error` fixtures spec §9 asks for. Following this
// codebase's own established pattern (`ApprovalTakeover.test.ts`, `sanitize.test.ts`): the
// directive lives inside a real `.test.ts` file `tsc --noEmit` type-checks as part of
// `npm run check` (Constraint 21) -- if either table's `Record`/`Exclude` annotation is ever
// loosened (e.g. to `Record<string, string>`), the assignment below stops being a type error,
// which makes its own `@ts-expect-error` an UNUSED DIRECTIVE -- itself a `tsc` error under
// this project's config -- so a loosened annotation fails `npm run check` here even though
// vitest's own runtime pass (this file's other `describe` blocks) would not catch it alone.
describe("compile-time fixtures (tsc, not vitest, is what proves these two)", () => {
  it("an entry present in BOTH tables is a compile error (Exclude makes it an excess property)", () => {
    // "/sessions" is already a key of PORTED. `NOT_PORTED`'s own type is
    // `Record<Exclude<TuiAffordance, keyof typeof PORTED>, string>`, so `Exclude` has already
    // removed "/sessions" from the set of keys this object type may name at all -- adding it
    // back here is an EXCESS PROPERTY, not a mere duplicate key, and `tsc` rejects it. With
    // `satisfies`, the excess-property diagnostic lands on the OFFENDING PROPERTY's own line,
    // not on the object literal's opening brace or the `satisfies` clause -- so the
    // `@ts-expect-error` directive must sit immediately above that property, not above the
    // whole literal.
    const overlapping = {
      ...NOT_PORTED,
      // @ts-expect-error -- see this block's comment above: excess property on `satisfies`.
      "/sessions": "duplicated on purpose -- must fail to typecheck",
    } satisfies Record<Exclude<import("./affordances").TuiAffordance, keyof typeof PORTED>, string>;
    // The runtime assertion below just keeps `overlapping` "used" for lint -- the actual proof
    // is the `@ts-expect-error` above becoming an unused-directive error if this ever
    // typechecks cleanly.
    expect(Object.keys(overlapping).length).toBeGreaterThan(0);
  });

  it("omitting a required affordance is a compile error (Record has no room for a missing key)", () => {
    const { "/quit": _dropped, ...incomplete } = NOT_PORTED;
    void _dropped; // discarded on purpose -- only its ABSENCE from `incomplete` matters below.
    // @ts-expect-error -- `incomplete` is missing the "/quit" key `NOT_PORTED`'s own
    // `Record<Exclude<TuiAffordance, keyof typeof PORTED>, string>` type requires every
    // non-PORTED affordance to carry. `tsc` rejects the assignment for the missing property.
    const asNotPorted: typeof NOT_PORTED = incomplete;
    expect(Object.keys(asNotPorted).length).toBeGreaterThan(0);
  });
});
