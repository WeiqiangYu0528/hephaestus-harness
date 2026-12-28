// Task 10's flow 1 -- cold load (spec §6.1 as amended by gui.md §7.6 / Amendment 3): a
// conversation, the composer focused, NO gate screen, and `data-seq-high` reaching the
// `Preamble`'s seq. The client appended no `Preamble` of its own: counted by the exactly-one
// `[data-chat-kind="session_start"]` row the transcript renders for it (`ui/Transcript.tsx`).
// Every assertion targets `data-*`/roles with Playwright's own auto-retrying `expect` -- never a
// sleep (Global Constraint 23).
import { daemonUrl, expect, test } from "../harness";
import { chooseMode, openBench, openPanel } from "./helpers";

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

test("new sessions focus the message and explain the effective mode before the first send", async ({ page, daemon }) => {
  await page.goto(daemonUrl(daemon));
  const composer = page.getByRole("textbox", { name: "message" });
  const guide = page.locator("#permission-guide");
  const explain = page.getByRole("button", { name: "Explain this project" });
  const diagnose = page.getByRole("button", { name: "Find a failing test" });
  await expect(guide).toContainText("can edit project files");
  await expect(guide).toContainText("Some commands need your approval");
  await expect(composer).toBeFocused();
  await explain.click();
  await expect(composer).toBeFocused();
  await expect(composer).toHaveValue(/^Explain this project/);
  await expect(diagnose).toHaveCount(0);
  await composer.fill("");
  await diagnose.click();
  await expect(composer).toHaveValue(/^Find a failing test/);
  await expect(page.locator('[data-chat-kind="user"]')).toHaveCount(0);
  await composer.fill("");
  await chooseMode(page, "plan");
  await expect(guide).toContainText("File edits are blocked");
  await expect(page.getByRole("button", { name: "Plan a test investigation" })).toBeVisible();
  await chooseMode(page, "auto");
  await expect(guide).toContainText("local Git history");
  const changes = page.locator('[data-chat-kind="permission_mode_changed"]');
  await expect(changes).toHaveCount(2);
  await expect(changes.first()).toBeHidden();
  await expect(changes.last()).toBeVisible();
  await page.getByRole("button", { name: "new session", exact: true }).click();
  await expect(guide).toContainText("can edit project files");
  await expect(composer).toBeFocused();
  await composer.fill("Hello");
  await composer.press("Enter");
  await expect(page.locator('[data-chat-kind="user"]').first()).toBeVisible();
  await expect(guide).toHaveCount(0);
  await expect(explain).toHaveCount(0);
});

test("the first send keeps the model in place and restores the full permission history", async ({ page, daemon }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(daemonUrl(daemon));
  const model = page.getByTestId("header").locator("[data-model-chip]");
  const field = page.getByRole("textbox", { name: "message", exact: true });
  await expect(page.locator("#permission-guide")).toBeVisible();
  const initial = (await model.boundingBox())!;
  await chooseMode(page, "plan");
  await chooseMode(page, "ask");
  await field.fill("Hello");
  await field.press("Enter");
  await expect(page.locator('[data-chat-kind="user"]')).toBeVisible();
  await expect(page.locator('[data-chat-kind="permission_mode_changed"]:visible')).toHaveCount(2);
  expect((await model.boundingBox())!.x).toBeCloseTo(initial.x);
  await page.getByRole("button", { name: "hide sessions" }).click();
  await expect(page.getByTestId("header").getByRole("heading")).toBeInViewport();
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 720 });
    await model.click();
    await expect(page.locator("[data-model-menu]")).toBeInViewport({ ratio: 1 });
    await page.keyboard.press("Escape");
    await expect(page.locator("[data-model-menu]")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "bench", exact: true })).toBeInViewport({ ratio: 1 });
  }
});

test("the desktop sidebar meets the top, left and bottom window edges in both themes", async ({ page, daemon }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(daemonUrl(daemon));
  const sidebar = page.getByTestId("sidebar");
  for (const colorScheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme });
    await expect(sidebar).toHaveCSS("border-radius", "0px");
    expect(await sidebar.boundingBox()).toMatchObject({ x: 0, y: 0, height: 800 });
  }
});

test("appearance follows the system and a keyboard choice survives a reload", async ({ page, daemon }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await page.goto(daemonUrl(daemon));
  const shell = page.locator("[data-conn]");
  await expect(shell).toHaveCSS("background-color", "rgb(8, 9, 11)");
  await openPanel(page, "settings");
  const light = page.getByTestId("theme-option-light");
  const dark = page.getByTestId("theme-option-dark");
  const system = page.getByTestId("theme-option-system");
  await expect(system).toHaveAttribute("aria-checked", "true");
  await system.press("ArrowRight");
  await expect(light).toBeFocused();
  await expect(light).toHaveAttribute("aria-checked", "true");
  await expect(shell).toHaveCSS("background-color", "rgb(255, 255, 255)");
  await page.reload();
  await expect(shell).toHaveCSS("background-color", "rgb(255, 255, 255)");
  await openPanel(page, "settings");
  await expect(light).toHaveAttribute("aria-checked", "true");
  await page.emulateMedia({ colorScheme: "light" });
  await dark.click();
  await expect(shell).toHaveCSS("background-color", "rgb(8, 9, 11)");
  await dark.press("ArrowRight");
  await expect(system).toBeFocused();
  await expect(shell).toHaveCSS("background-color", "rgb(255, 255, 255)");
  await page.emulateMedia({ colorScheme: "dark" });
  await expect(shell).toHaveCSS("background-color", "rgb(8, 9, 11)");
});

test("the first draft stays centred and its menus fit even with both panels open", async ({ page, daemon }) => {
  await page.goto(daemonUrl(daemon));
  const input = page.getByRole("textbox", { name: "message", exact: true });
  const form = page.getByRole("form", { name: "composer" });
  const starter = page.getByRole("button", { name: "Explain this project" });
  const field = page.getByRole("list", { name: "transcript", exact: true });
  await expect(starter).toBeVisible();
  for (const [width, height] of [[1280, 800], [820, 650], [390, 650], [1100, 700]] as const) {
    await page.setViewportSize({ width, height });
    if (width === 1100) await openBench(page);
    await expect(input).toBeInViewport({ ratio: 1 });
    await expect(starter).toBeInViewport({ ratio: 1 });
    const column = (await field.boundingBox())!;
    const start = (await form.boundingBox())!;
    expect(start.y + start.height / 2).toBeLessThan(height * 0.72);
    const toolbar = page.getByTestId("header");
    await expect(toolbar.locator("[data-model-chip]")).toBeVisible();
    await expect(toolbar.locator("[data-thinking-chip]")).toBeVisible();
    await expect(form.locator("[data-model-chip], [data-thinking-chip]")).toHaveCount(0);
    for (const trigger of ["model", "thinking", "mode"]) {
      const button = page.locator(`[data-${trigger}-chip]`);
      await button.click();
      const menu = page.locator(`[data-${trigger}-menu]`);
      await expect(menu).toBeInViewport({ ratio: 0.99 });
      const popup = (await menu.boundingBox())!;
      const anchor = (await button.boundingBox())!;
      if (trigger === "mode") expect(popup.y + popup.height).toBeLessThanOrEqual(anchor.y);
      else expect(popup.y).toBeGreaterThanOrEqual(anchor.y + anchor.height);
      expect(popup.x).toBeGreaterThanOrEqual(column.x);
      expect(popup.x + popup.width).toBeLessThanOrEqual(column.x + column.width + 1);
      await page.keyboard.press("Escape");
      await expect(menu).toHaveCount(0);
    }
    await starter.click();
    await expect(input).toBeFocused();
    await expect(input).toHaveValue(/^Explain this project/);
    await input.fill("");
    await expect(starter).toBeVisible();
    await expect(page.getByRole("button", { name: "send message", exact: true })).toBeInViewport({ ratio: 1 });
  }
});
