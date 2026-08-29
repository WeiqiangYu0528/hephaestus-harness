// Constraint 16(c)'s "Done" criterion, verbatim: "one fixture file proves a forgotten
// assertNever is caught by lint rather than by nothing." `nonExhaustiveSwitch.fixture.ts` is
// EXCLUDED from the ordinary `eslint .` pass (`eslint.config.js`'s `ignores`) precisely because
// it is meant to fail that rule -- if it were not excluded, its own deliberate violation would
// fail `npm --prefix web run check` for every future change, which is not what "proves a rule
// fires" is supposed to cost. Instead, this test lints that one file directly through the
// ESLint Node API with `ignore: false` (which overrides the config's `ignores` for this one
// call only) and asserts `switch-exhaustiveness-check` actually reports it -- so a change that
// silently drops the rule, or that changes its severity, or that renames the fixture out from
// under this test, is caught here rather than by nothing.
import { fileURLToPath } from "node:url";

import { ESLint } from "eslint";
import { describe, expect, it } from "vitest";

const fixturePath = fileURLToPath(new URL("./eslintFixtures/nonExhaustiveSwitch.fixture.ts", import.meta.url));

describe("eslint switch-exhaustiveness-check", () => {
  it("fires on a switch that forgets a case, even though the fixture is excluded from `eslint .`", async () => {
    const eslint = new ESLint({ ignore: false });
    const results = await eslint.lintFiles([fixturePath]);
    expect(results).toHaveLength(1);
    const messages = results[0]?.messages ?? [];
    const exhaustivenessErrors = messages.filter(
      (message) => message.ruleId === "@typescript-eslint/switch-exhaustiveness-check",
    );
    expect(exhaustivenessErrors.length).toBeGreaterThan(0);
    expect(exhaustivenessErrors[0]?.message).toMatch(/tails/);
  }, 30_000);
});
