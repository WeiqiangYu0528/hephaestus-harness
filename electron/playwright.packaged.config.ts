// mac-app-plan.md Task 8: a SEPARATE config for `packaged.spec.ts`, not a shared `testMatch`
// toggle on `playwright.config.ts` -- `electron-shell.md` §9.4's own precedent for the two
// suites staying separate (this file's sibling comment on `playwright.config.ts`'s `testIgnore`
// has the full reasoning: `packaged.spec.ts` needs a build step and a much longer timeout that
// the ordinary dev-loop `npm run e2e` should not pay).
//
// A second config file, not a `projects` entry on the main one: MEASURED BY HAND while wiring
// this file — `playwright.config.ts` originally had NO `testIgnore` at all, and once one was
// added to exclude `packaged.spec.ts` from the default `playwright test` listing, an EXPLICIT
// `playwright test tests/e2e/packaged.spec.ts` invocation was found to ALSO be excluded --
// `testIgnore` applies even to a directly-named file argument, it is not merely a default-glob
// filter. A `projects` array with per-project `testMatch` was considered instead, but running
// `playwright test` bare would then execute ALL projects (packaged included) unless every
// invocation remembered `--project=shell`, silently reintroducing the multi-minute packaged run
// into the plain dev-loop command the moment someone forgets the flag. A second config file, run
// via its own named script (`e2e:packaged`, `electron/package.json`), makes that impossible by
// construction: `npm run e2e` cannot execute this file's contents no matter how it is invoked.
import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./tests/e2e",
  testMatch: ["**/packaged.spec.ts"],
  fullyParallel: false,
  // Exactly one test in this suite today (mirrors `playwright.config.ts`'s own single-test
  // suite) -- `fullyParallel` is moot at n=1, set to `false` rather than omitted so a second
  // packaged spec added later does not silently start running concurrent multi-minute Electron
  // launches against the same machine without that being a deliberate choice.
  forbidOnly: !!process.env.CI,
  retries: 0,
  reporter: "list",
  // PROVENANCE: the coordinator's own brief for this task -- "the packaged app's first launch
  // may stall ~10 min under Gatekeeper; budget for it" -- 10 minutes plus headroom for the
  // Electron launch, daemon spawn, and Playwright's own overhead around both (the same reasoning
  // `playwright.config.ts`'s own `timeout` comment gives for adding headroom on top of a spawn
  // budget, just a much larger one here because Gatekeeper's first-launch scan, not this app's
  // own spawn logic, is the dominant cost).
  timeout: 720_000,
  expect: {
    // Unchanged from `playwright.config.ts` -- once the app is past Gatekeeper and launched,
    // the daemon-spawn-and-load wait this bounds is identical to the dev-run form's.
    timeout: 15_000,
  },
});
