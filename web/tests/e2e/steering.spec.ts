// Task 14's Playwright flows (spec §6.3, §8.2), both driven by Constraint 23 mechanism 2: a
// `keep_polling` scripted provider improvises another `ToolUse` step (an always-allowlisted
// `bash echo`, never stealing an approval a plan test may have pending) until a needle appears
// in the model context or a control lands -- `MAX_STEPS_PER_TURN = 50` bounds it, so a frame
// that never lands fails loudly instead of hanging. No test in this file waits out a timer;
// every assertion targets `data-*`/roles with Playwright's own auto-retrying `expect`.
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const KEEP_POLLING_PLAN = join(HERE, "..", "plans", "keep-polling.json");
/** Must match `plans/keep-polling.json`'s own `end_when_context_mentions` exactly -- the
 * scripted provider ends the turn the moment this text appears anywhere in the model context,
 * which only happens once a drained `turn/steer` (or an ordinary submit) puts it there. */
const STEER_NEEDLE = "STEER-NEEDLE-7f3a2b";

test.describe("flow 6: interrupt", () => {
  test("Stop ends the turn as Aborted; the composer is live again", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: KEEP_POLLING_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const composer = page.getByRole("textbox", { name: "message" });
      await composer.fill("keep working forever");
      await composer.press("Enter");
      await expect(root).toHaveAttribute("data-turn", "running");

      // Steering IS served (`--plan` mode is `Server::with_controls`) -- the Stop button
      // renders, and typing stays live while the turn runs (spec §8.2).
      const stop = page.getByRole("button", { name: /stop/i });
      await expect(stop).toBeVisible();
      await expect(composer).toBeEditable();

      await stop.click();

      // `ControlEvent::Interrupt` ends the turn as `TurnEndReason::Aborted`, NEVER
      // `Interrupted` (`crates/core/src/controls.rs`'s own doc: `Interrupted` is
      // crash-recovery-only) -- rendered with its own distinct wording, "you stopped it"
      // (`runtime/reducer.ts`'s `turnNoteText`), never sharing text with `Interrupted`.
      await expect(root).toHaveAttribute("data-turn", "idle");
      const turnNote = page.locator('[data-chat-kind="turn_note"]').last();
      await expect(turnNote).toContainText("you stopped it");
      await expect(turnNote).toHaveAttribute("data-turn-end-reason", "aborted");

      // The composer is live again -- unaffected, still the same element, still accepting text.
      await expect(composer).toBeVisible();
      await expect(composer).toBeEditable();
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("flow 7: steer mid-turn", () => {
  test("one confirmed user item, no duplicate, and the steered text reaches the model context", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: KEEP_POLLING_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const composer = page.getByRole("textbox", { name: "message" });
      await composer.fill("start the turn");
      await composer.press("Enter");
      await expect(root).toHaveAttribute("data-turn", "running");

      // Enter mid-turn with Steering served sends turn/steer on the CONTROL path (off the
      // slot) -- the composer stays live and accepts a second line while the first turn runs.
      await composer.fill(STEER_NEEDLE);
      await composer.press("Enter");

      // The pending echo appears immediately (spec §5.6 (v2)'s local echo) and reconciles to
      // "confirmed" once the server's own drained `UserMessage { origin: Steer }` lands --
      // never a SECOND row for the same text.
      const steerRow = page.locator('[data-chat-kind="user"]', { hasText: STEER_NEEDLE });
      await expect(steerRow).toHaveCount(1);
      await expect(steerRow).toHaveAttribute("data-echo", "confirmed");

      // The steered text reached the model context: the scripted provider's own
      // `end_when_context_mentions` needle matched it and ended the turn normally.
      await expect(root).toHaveAttribute("data-turn", "idle");

      // Still exactly one row for the steered text -- the turn's own completion must not have
      // duplicated it.
      await expect(steerRow).toHaveCount(1);
    } finally {
      await daemon.stop();
    }
  });
});
