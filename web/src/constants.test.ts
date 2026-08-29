// The plan's one missing Task 1 test (web-client-plan.md Task 1, "Tests first"): the build
// stamp must not silently go missing. `vite.config.ts`'s `closeBundle` hook writes it to
// `dist/build-id` under a real `vite build`, and `scripts/verify-build-id.mjs` proves it landed
// in the compiled bundle — but neither of those runs under Vitest, so this test cannot re-check
// the *build output*. What it CAN check, and what it exists to pin, is the wiring: Vitest and
// Vite share the same `import.meta.env.VITE_*` exposure mechanism (`loadEnv` merges
// `process.env` before Vite's `define` step runs), so `vitest.config.ts` computes the exact
// same short-git-rev-plus-timestamp stamp `vite.config.ts` does and assigns it to
// `process.env.VITE_BUILD_ID` before `defineConfig` runs. If that wiring ever regresses — the
// assignment is deleted, reordered after config evaluation, or the two configs' formats
// diverge — `import.meta.env.VITE_BUILD_ID` reads `undefined` here and this test fails, in this
// toolchain, instead of only being caught by a human staring at a production `dist/build-id`.
import { describe, expect, it } from "vitest";

describe("import.meta.env.VITE_BUILD_ID", () => {
  it("is a non-empty string", () => {
    const buildId = (import.meta.env as Record<string, string | undefined>).VITE_BUILD_ID;

    expect(typeof buildId).toBe("string");
    expect(buildId).not.toHaveLength(0);
  });
});
