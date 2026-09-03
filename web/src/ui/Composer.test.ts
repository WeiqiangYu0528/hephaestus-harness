// Fixing a 2026-09-03 regression (skills.md §10.2): `Composer.tsx`'s own `handleKeyDown` used
// to claim Enter unconditionally whenever the `/` menu was open with a selectable row, so a
// fully typed `/compact`/`/status`/`/help` plus Enter filled the composer with a PICK instead of
// ever submitting -- exactly the shape `compaction.spec.ts`/`sessions.spec.ts`/`coverage.spec.ts`
// broke on. `decideEnterAction` is the pure keyboard-policy function the fix extracts, tested
// with no DOM/renderer -- the same discipline `SkillMenu.test.ts` already applies to
// `buildSkillMenuEntries`/`fillTextFor` (`vitest.config.ts`'s `environment: "node"`, Global
// Constraint 13).
import { describe, expect, it } from "vitest";

import { composerPrimaryLabel, decideEnterAction } from "./Composer";

describe("composerPrimaryLabel -- the primary button's word, defect fix (coordinator's in-product review)", () => {
  it("reads 'Send' while idle", () => {
    expect(composerPrimaryLabel("idle")).toBe("Send");
  });

  it("reads 'Steer' while a turn is running -- the button still dispatches submit_turn either way, only the word changes", () => {
    expect(composerPrimaryLabel("running")).toBe("Steer");
  });
});

describe("decideEnterAction -- the `/` menu's Enter policy", () => {
  it("submits a fully typed line when the menu is closed, regardless of navigation", () => {
    expect(decideEnterAction({ menuOpen: false, userNavigated: false, draft: "/compact" })).toBe("submit");
    expect(decideEnterAction({ menuOpen: false, userNavigated: true, draft: "/compact" })).toBe("submit");
  });

  it("submits a fully typed line when the menu is open but the human never navigated it -- the regression's own shape", () => {
    expect(decideEnterAction({ menuOpen: true, userNavigated: false, draft: "/compact" })).toBe("submit");
    expect(decideEnterAction({ menuOpen: true, userNavigated: false, draft: "/status" })).toBe("submit");
    expect(decideEnterAction({ menuOpen: true, userNavigated: false, draft: "/help" })).toBe("submit");
  });

  it("picks the highlighted row only when the menu is open AND the human explicitly navigated it", () => {
    expect(decideEnterAction({ menuOpen: true, userNavigated: true, draft: "/co" })).toBe("pick");
  });

  it("never picks while the menu is closed, even if a stale `userNavigated` survived from a prior open menu", () => {
    expect(decideEnterAction({ menuOpen: false, userNavigated: true, draft: "" })).toBe("submit");
  });

  it("is indifferent to the draft's own text -- the decision is keyboard history, not content", () => {
    expect(decideEnterAction({ menuOpen: true, userNavigated: true, draft: "" })).toBe("pick");
    expect(decideEnterAction({ menuOpen: true, userNavigated: true, draft: "/skill nope" })).toBe("pick");
  });
});
