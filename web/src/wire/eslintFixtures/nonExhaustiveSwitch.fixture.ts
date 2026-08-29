// FIXTURE, not production code -- deliberately violates
// `@typescript-eslint/switch-exhaustiveness-check` (Constraint 16(c)) by forgetting the
// `"tails"` arm. Excluded from the ordinary `eslint .` pass via `eslint.config.js`'s `ignores`
// (the same mechanism that keeps `dist/**` out), so this file's own violation never fails
// `npm --prefix web run check`. `../eslintFixtures.test.ts` lints this exact file through the
// ESLint Node API with `ignore: false` and asserts the rule fires -- this task's "Done"
// criterion: "one fixture file proves a forgotten assertNever is caught by lint rather than by
// nothing."
//
// `tsc --noEmit` still sees this file (it is not excluded from `tsconfig.json`'s `include`) and
// must stay green on it -- the `default` arm returns a value on every path (`noImplicitReturns`,
// Constraint 21), so the only failure this file produces is the ESLint one it exists to prove.
export type Coin = "heads" | "tails";

export function describeCoin(coin: Coin): string {
  switch (coin) {
    case "heads":
      return "heads";
    default:
      return "not heads";
  }
}
