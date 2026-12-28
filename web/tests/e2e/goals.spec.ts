import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { daemonUrl, expect, readMethodLog, spawnDaemon, test } from "../harness";

const plans = fileURLToPath(new URL("../plans/", import.meta.url));
const reply = (text: string) => ({
  steps: [{ blocks: [text], stop_reason: "end_turn" }], when_exhausted: "panic",
});

async function scripted(turns: unknown[]) {
  const dir = mkdtempSync(join(tmpdir(), "heph-goals-"));
  const plan = join(dir, "goals.json");
  writeFileSync(plan, JSON.stringify({ turns }));
  try {
    const daemon = await spawnDaemon({ plan, workspace: "git", methodLog: true });
    return { ...daemon, stop: async () => {
      try { await daemon.stop(); } finally { rmSync(dir, { recursive: true, force: true }); }
    } };
  } catch (error) {
    rmSync(dir, { recursive: true, force: true });
    throw error;
  }
}

test("goal retries a stale check despite a completion claim, then stops and persists", async ({ page }, info) => {
  const turns = JSON.parse(readFileSync(join(plans, "verification.json"), "utf8")).turns;
  for (const turn of turns) turn.steps.at(-1).blocks = ["Updated.\nGoal complete."];
  const daemon = await scripted(turns);
  try {
    await page.goto(daemonUrl(daemon));
    const input = page.getByRole("textbox", { name: "message", exact: true });
    await input.fill("/goa");
    await page.locator('[data-skill-menu-name="goal"]').click();
    await expect(input).toHaveValue("/goal ");
    await input.fill("/goal Update the example and verify it");
    await page.getByRole("combobox", { name: "Goal attempt limit" }).selectOption("3");
    await page.getByRole("button", { name: "Add checks", exact: true }).click();
    await page.getByRole("textbox", { name: "Verification checks" }).fill("true");
    await input.press("Enter");
    const bar = page.locator("[data-goal-status]");
    await expect(bar).toHaveAttribute("data-goal-status", "complete");
    await expect(bar).toContainText("2/3");
    await expect(page.getByRole("list", { name: "transcript" })).not.toContainText("Goal instructions for this turn");
    await expect(page.getByRole("list", { name: "transcript" })).toContainText("Check 1 ran before the final edit.");
    await page.screenshot({ path: info.outputPath("goal-complete.png") });
    await expect(page.locator("[data-verification]").first()).toContainText("Files changed after this check");
    await expect(page.locator('[data-verification="passed"]')).toHaveCount(1);
    expect(readMethodLog(daemon).filter(m => m === "goal/submit")).toHaveLength(1);
    await page.goto("about:blank");
    await page.goto(daemonUrl(daemon));
    await expect(bar).toContainText("2/3");
    await page.getByRole("button", { name: "Clear goal" }).click();
    await expect(bar).toHaveCount(0);
    await expect(page.locator('[data-verification="passed"]')).toHaveCount(1);
  } finally {
    await daemon.stop();
  }
});

test("a paused goal spends only its remaining attempts, even after reloading", async ({ page }) => {
  const polling = JSON.parse(readFileSync(join(plans, "keep-polling.json"), "utf8")).turns[0];
  const daemon = await scripted([polling, reply("Still working.")]);
  try {
    await page.goto(daemonUrl(daemon));
    const input = page.getByRole("textbox", { name: "message", exact: true });
    await input.fill("/goal Repair the parser");
    await page.getByRole("combobox", { name: "Goal attempt limit" }).selectOption("2");
    await input.press("Enter");
    await page.getByRole("button", { name: "Pause goal" }).click();
    const bar = page.locator("[data-goal-status]");
    await expect(bar).toHaveAttribute("data-goal-status", "paused");
    await expect(bar).toContainText("1/2");
    await page.goto("about:blank");
    await page.goto(daemonUrl(daemon));
    await expect(page.getByRole("button", { name: "Resume goal" })).toBeEnabled();
    await input.fill("/goal resume");
    await input.press("Enter");
    await expect(bar).toHaveAttribute("data-goal-status", "exhausted");
    await expect(bar).toContainText("2/2");
    await expect(page.getByRole("button", { name: "Resume goal" })).toHaveCount(0);
    await input.fill("/goal clear");
    await input.press("Enter");
    await expect(bar).toHaveCount(0);
  } finally {
    await daemon.stop();
  }
});

test("a denied action blocks the goal without another autonomous turn", async ({ page }) => {
  const daemon = await spawnDaemon({ plan: join(plans, "mismatch.json"), workspace: "git" });
  try {
    await page.goto(daemonUrl(daemon));
    const input = page.getByRole("textbox", { name: "message", exact: true });
    await expect(page.getByRole("button", { name: "Team", exact: true })).toBeVisible();
    await input.fill("/goal Run the test suite");
    await input.press("Enter");
    await page.getByRole("button", { name: /deny/ }).click();
    const bar = page.locator("[data-goal-status]");
    await expect(bar).toHaveAttribute("data-goal-status", "blocked");
    await expect(bar).toContainText("1/5");
    await expect(bar).toContainText("denied");
  } finally {
    await daemon.stop();
  }
});
