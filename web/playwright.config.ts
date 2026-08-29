// Task 8's own config (spec §10.2). One project -- chromium only (`npx playwright install
// chromium`, the one browser this suite installs; Global Constraint 13's `WEB_EXTERNAL` map
// records `@playwright/test` as the deliberate dependency edit this task is). No `webServer`
// entry: each test spawns its OWN `scripted_daemon` (via `tests/harness.ts`'s `daemon` fixture)
// against a fresh temp database, rather than sharing one server across the whole run -- the
// harness IS the server lifecycle, `globalSetup` only builds the artifact once.
import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
  testDir: "./tests/e2e",
  globalSetup: "./tests/global-setup.ts",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: 0,
  reporter: "list",
  projects: [
    {
      name: "chromium",
      use: { ...devices["Desktop Chrome"] },
    },
  ],
});
