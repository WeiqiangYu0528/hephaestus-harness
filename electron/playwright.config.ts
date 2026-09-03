// Task 5's own config (electron-shell-plan.md; electron-shell.md §9.2). `testDir` is scoped to
// `tests/e2e` specifically so this and `electron/tests/*.test.js` (Task 1-4's `node --test`
// suite, run by `npm run test`'s own `tests/**/*.test.js` glob) never overlap in either
// direction: Playwright's default `testMatch` only picks up `*.spec.ts`/`*.spec.js` files, so
// `tests/e2e/harness.js` (a plain helper module, not a spec) is never treated as a test, and
// `node --test`'s glob only matches `*.test.js`, so it never descends into `tests/e2e/` at all --
// proven by hand in the task's own report rather than assumed.
//
// No `globalSetup` here (unlike `web/playwright.config.ts`'s own `globalSetup`, which runs `npm
// run build` and `cargo build --example scripted_daemon`): the real `hephaestus` binary this
// suite drives is built by the coordinator's own gate command ahead of time (`cargo build -p
// hephaestus-cli`, the one cargo command the implementer may run -- Constraint 1) and handed in
// via `$HEPHAESTUS_BIN`, set inline on the `npm run e2e` invocation itself. Wiring a `cargo
// build` into this config would make Playwright itself the thing invoking a workspace-adjacent
// cargo command on every run, which is not this task's to decide.
//
// `testIgnore` (mac-app-plan.md Task 8): `packaged.spec.ts` needs its own multi-minute-capable
// launch (packaging is a build step, and the FIRST launch of a freshly-built, unsigned `.app` can
// stall under Gatekeeper for several minutes even when built-and-run-locally) and depends on
// `npm --prefix electron run dist` having already been run BY HAND -- neither property is true of
// the ordinary `npm run e2e` a developer runs while iterating on the dev-run shell
// (`electron-shell.md` §9.4's own precedent for the two suites staying separate rather than
// merged). Excluded from THIS config entirely; run via `npm --prefix electron run e2e:packaged`
// (`electron/package.json`), which points at a SEPARATE config file,
// `playwright.packaged.config.ts` -- not merely a directly-named file argument against this one.
// MEASURED BY HAND while wiring this file, and recorded because it corrects an earlier draft of
// this same comment: `testIgnore` excludes a match EVEN WHEN that file is named explicitly on the
// command line (`playwright test tests/e2e/packaged.spec.ts --list` against this config still
// resolves to zero tests) -- it is not only a default-glob filter, which is why a second config
// file exists instead of a `testIgnore` bypass. See `playwright.packaged.config.ts`'s own header
// for why a second config file was chosen over a `projects` array on this one.
import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./tests/e2e",
  testIgnore: ["**/packaged.spec.ts"],
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: 0,
  reporter: "list",
  // PROVENANCE: `gui.js`'s own `GUI_SPAWN_TIMEOUT_MS` (35s, itself provenanced against
  // `DAEMON_START_TIMEOUT` x `DISCOVERY_ATTEMPTS`) bounds the daemon spawn alone; this test also
  // launches a real Electron process and a real Chromium renderer around it, so the per-test
  // timeout adds headroom on top rather than reusing that constant unchanged.
  timeout: 60_000,
  expect: {
    // PROVENANCE: NONE -- `web/playwright.config.ts` leaves this at Playwright's own 5s
    // default; that default is tuned for a browser tab against an already-running daemon
    // (`web/tests/harness.ts`'s `daemon` fixture starts the process before the test body even
    // begins). Here the daemon spawn itself is part of what an `expect.poll` is waiting out
    // (`hephaestus gui`'s own discover-or-start loop, then Electron's `loadURL`), so this widens
    // the auto-retrying assertion window rather than the flat test timeout above.
    timeout: 15_000,
  },
});
