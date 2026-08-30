import { configDefaults, defineConfig } from "vitest/config";

// @ts-expect-error -- plain .mjs module, shared with vite.config.ts and tests/global-setup.ts.
import { computeBuildId } from "./scripts/build-id.mjs";

// Layer 1 (spec §10.1) has no DOM by ruling: Vitest drives `runtime/` and `projection/` with
// canned frames, never a browser — which is also why `WEB_EXTERNAL` carries no jsdom and no
// `@testing-library/react` (Global Constraint 13). `environment: "node"` is already Vitest's
// default; set explicitly so the ruling is a line in this file rather than an unstated default
// someone could flip by adding jsdom for an unrelated reason later.

// `src/constants.test.ts` pins `import.meta.env.VITE_BUILD_ID` as a non-empty string. Vitest
// cannot run a real `vite build` (`scripts/verify-build-id.mjs` already owns proving the
// PRODUCTION artifact on disk), but it shares Vite's own env-exposure mechanism: `loadEnv`
// merges `process.env` before Vite's `define` step runs, the same under `vitest` as under
// `vite build` (Vitest is built on Vite's config pipeline). Setting `process.env.VITE_BUILD_ID`
// here, at config-evaluation time, before `defineConfig` runs — exactly what `vite.config.ts`
// does for the real build — is what makes the test honest: it fails the moment this wiring
// breaks, rather than only when someone inspects a shipped `dist/build-id` by hand.
process.env.VITE_BUILD_ID = computeBuildId();

export default defineConfig({
  test: {
    environment: "node",
    // `web/tests/` is Task 8's Playwright suite, not Vitest's: Vitest's own DEFAULT `include`
    // pattern (`**/*.{test,spec}.?(c|m)[jt]s?(x)`) would otherwise also match
    // `tests/e2e/*.spec.ts` and try to run Playwright's `test`/`expect` API through Vitest's
    // runner, which is not what either tool is for. Excluded wholesale (not just `e2e/**`) so a
    // future non-`.spec.ts` file added under `tests/` never needs a second exclusion entry.
    exclude: [...configDefaults.exclude, "tests/**"],
  },
});
