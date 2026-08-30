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

// The model chip (the coordinator's `design-model-selector/{Main,InContext}.dc.html` mockups):
// against `scripted_daemon`'s own one-entry roster (`crates/gateway/examples/scripted_daemon.rs`'s
// `roster()`, whose own doc records WHY -- "a two-model roster mode" is candidate future work,
// "without which a `/model` switch e2e is unbuildable", web-client-plan.md line ~1499), the
// STAGE-A-DIFFERENT-MODEL -> confirm -> new-session flow has no second roster entry to click, so
// it is proven at layer 1 only (`ui/ModelChip.test.ts`'s pure `pickModelRow`/`modelChipHandlers`
// tests, plus `runtime/reducer.test.ts`'s own pre-existing "/model switching" describe block for
// the three-request chain itself). What a ONE-entry roster CAN prove end to end -- the chip
// existing at all, the popover opening and showing the one real roster row, and picking the
// CURRENT model closing with no session change -- is what this flow covers.
test.describe("the model chip surfaces the roster (Constraint 2: gated on a non-empty roster)", () => {
  test("the chip shows the current model; the popover lists the one roster row as current+default; picking it closes with no new session", async ({
    page,
    daemon,
  }) => {
    await page.goto(daemonUrl(daemon));
    await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");

    const chip = page.locator("[data-model-chip]");
    await expect(chip).toBeVisible();
    await expect(chip).toContainText("scripted-daemon");

    // Exactly one `session_start` row before touching the chip at all -- the baseline this
    // test's own final assertion (still exactly one) is measured against.
    await expect(page.locator('[data-chat-kind="session_start"]')).toHaveCount(1);

    await chip.click();
    const menu = page.locator("[data-model-menu]");
    await expect(menu).toBeVisible();
    const row = page.locator('[data-model-row="scripted-daemon"]');
    await expect(row).toHaveAttribute("data-model-current", "true");
    await expect(row).toContainText("current");
    await expect(row).toContainText("default");
    await expect(row).toContainText("anthropic");

    // Picking the row already active: closes immediately, no confirm strip, no wire traffic --
    // proven here by the transcript staying at exactly one `session_start` row (a new session
    // would append a second one).
    await row.click();
    await expect(menu).toHaveCount(0);
    await expect(page.locator('[data-chat-kind="session_start"]')).toHaveCount(1);

    // Esc closes the (re-opened) popover too, and does not fall through to the composer's own
    // Esc semantics (the draft survives untouched).
    const composer = page.getByRole("textbox", { name: "message" });
    await composer.fill("draft survives");
    await chip.click();
    await expect(menu).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0);
    await expect(composer).toHaveValue("draft survives");
  });
});
