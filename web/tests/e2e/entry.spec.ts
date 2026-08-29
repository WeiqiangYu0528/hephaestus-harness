// Task 10's flow 1 -- cold load (spec §6.1 as amended by gui.md §7.6 / Amendment 3): a
// conversation, the composer focused, NO gate screen, and `data-seq-high` reaching the
// `Preamble`'s seq. The client appended no `Preamble` of its own: counted by the exactly-one
// `[data-chat-kind="session_start"]` row the transcript renders for it (`ui/Transcript.tsx`).
// Every assertion targets `data-*`/roles with Playwright's own auto-retrying `expect` -- never a
// sleep (Global Constraint 23).
import { daemonUrl, expect, test } from "../harness";

test.describe("flow 1: cold load reaches a composer with zero keystrokes of ceremony", () => {
  test("no gate screen; the composer is focused; exactly one preamble is on screen", async ({ page, daemon }) => {
    const consoleErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") {
        consoleErrors.push(message.text());
      }
    });
    page.on("pageerror", (error) => consoleErrors.push(String(error)));

    await page.goto(daemonUrl(daemon));

    const root = page.locator("[data-conn]");
    await expect(root).toHaveAttribute("data-conn", "connected");

    // No gate screen: no cwd/model picker of any kind ever renders -- the empty-state screen
    // (`ui/EmptyState.tsx`) never appears against a healthy daemon with a workspace and a
    // roster, and the transcript/composer do.
    await expect(page.locator('[data-testid="empty-state"]')).toHaveCount(0);

    const composer = page.getByRole("textbox", { name: "message" });
    await expect(composer).toBeVisible();
    // "Zero keystrokes of ceremony": the composer is the landing focus target, no click needed.
    await expect(composer).toBeFocused();

    // Exactly one `session_start` row -- the client appended no `Preamble` of its own; the only
    // one on screen is the server's, from the subscribe replay.
    await expect(page.locator('[data-chat-kind="session_start"]')).toHaveCount(1);

    // `data-seq-high` reaches at least the Preamble's own seq (0) -- never stuck at the
    // pre-session default.
    await expect
      .poll(async () => Number(await root.getAttribute("data-seq-high")))
      .toBeGreaterThanOrEqual(0);

    expect(consoleErrors).toEqual([]);
  });
});
