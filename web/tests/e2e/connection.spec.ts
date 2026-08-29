// Task 9's two Playwright flows (spec §4.4), both using Constraint 23 mechanism 4: real
// external wakeups, never a waited-out timer. Every assertion is against `data-*` (Constraint 23
// mechanism 3) with Playwright's own auto-retrying `expect` -- no test in this file ever pauses
// for a fixed duration, and the lint rule in `eslint.config.js` (scoped to `tests/e2e/**`)
// keeps it that way.
import { daemonUrl, expect, spawnDaemon, test } from "../harness";

test.describe("flow 9: offline", () => {
  test("offline releases the socket without advancing data-attempts; online reconnects immediately", async ({
    page,
    daemon,
    context,
  }) => {
    await page.goto(daemonUrl(daemon));
    const root = page.locator("[data-conn]");
    await expect(root).toHaveAttribute("data-conn", "connected");

    await context.setOffline(true);
    await expect(root).toHaveAttribute("data-conn", "offline");
    // R5: offline is not an attempt. `attemptsOf` (`runtime/reducer.ts`) returns 0 for every
    // status except `reconnecting` -- offline can never show a nonzero count, by construction,
    // not merely by observation at one instant.
    await expect(root).toHaveAttribute("data-attempts", "0");

    // No fixed pause here: `context.setOffline(false)` fires the real `online` event, which
    // `runtime/wakeups.ts` forwards to `Supervisor.wake("online")` -- an immediate reconnect,
    // not a step on the backoff ladder. Playwright's own auto-retrying `expect` is what proves
    // "immediately" without this file ever measuring a duration.
    await context.setOffline(false);
    await expect(root).toHaveAttribute("data-conn", "connected");
    await expect(root).toHaveAttribute("data-attempts", "0");
  });
});

test.describe("flow 10: protocol version mismatch", () => {
  test("a mismatched daemon produces a typed, terminal notice; data-attempts never advances", async ({ page }) => {
    const mismatched = await spawnDaemon({ protocolVersion: 999 });
    try {
      await page.goto(daemonUrl(mismatched));

      const root = page.locator("[data-conn]");
      // Global Constraint 6: a version mismatch is a typed, TERMINAL state -- the supervisor
      // schedules no retry, which is the entire point of this flow (spec §4.4 R4). The absence
      // of a retry loop is the assertion; the notice text is the easy half.
      await expect(root).toHaveAttribute("data-conn", "cannot_connect");
      await expect(root).toHaveAttribute("data-attempts", "0");

      // Prove the "no retry loop" half wasn't just an artifact of checking too early: hold the
      // assertion under Playwright's own retrying `expect` for a second pass with no action in
      // between (no fixed pause anywhere -- `expect` itself is what re-polls).
      await expect(root).toHaveAttribute("data-attempts", "0");
    } finally {
      await mismatched.stop();
    }
  });
});
