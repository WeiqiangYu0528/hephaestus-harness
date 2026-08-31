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
import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./tests/e2e",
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
