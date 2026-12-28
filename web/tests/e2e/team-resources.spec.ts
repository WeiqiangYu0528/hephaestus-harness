import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { daemonUrl, expect, spawnDaemon, test } from "../harness";

function script(turns: unknown[][]) {
  const dir = mkdtempSync(join(tmpdir(), "team-resources-"));
  const plan = join(dir, "plan.json");
  writeFileSync(plan, JSON.stringify({ turns: turns.map((steps) => ({
    steps: steps.map((response) => ({ blocks: [JSON.stringify(response)], stop_reason: "end_turn" })),
    when_exhausted: "panic",
  })) }));
  return { plan, cleanup: () => rmSync(dir, { recursive: true, force: true }) };
}

test("a saved limit stops the team, resume uses just the pending step, and follow-up keeps its original routing", async ({ page }) => {
  const { plan, cleanup } = script([
    [{ report: "Divide" }, { report: "First finding" },
      { report: "Counterpoint", send: [{ to: "analyst", text: "Check the units" }] },
      { report: "Revised finding" }],
    [{ report: "Resumed synthesis" }],
    [{ report: "New brief" }, { report: "Updated finding" }, { report: "Review" }, { report: "Follow-up complete" }],
  ]);
  const daemon = await spawnDaemon({ plan, workspace: "git" });
  try {
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    const calls = page.getByRole("combobox", { name: "Model calls per run" });
    const message = page.getByRole("textbox", { name: "message", exact: true });
    const row = page.locator("[data-team-run]").first();
    await page.goto(daemonUrl(daemon));
    await button("settings").click();
    await page.locator("[data-team-limits] summary").click();
    await calls.selectOption("4");
    await expect(calls).toHaveValue("4");
    await button("close settings").click();
    await button("Team").click();
    await expect(button("Discuss")).toBeEnabled();
    await message.fill("Check the units");
    await message.press("Enter");
    await button("Agents").click();
    await expect(row).toContainText("Limit reached");
    await expect(row).toHaveAttribute("data-team-status", "stopped");
    await row.getByText("View messages").click();
    const stats = page.locator("[data-team-usage]");
    await expect(stats).toContainText("4/4 calls");
    await expect(stats).toContainText("Team model call limit reached");
    await page.keyboard.press("Escape");
    await page.goto("about:blank");
    await page.goto(daemonUrl(daemon));
    await button("settings").click();
    await page.locator("[data-team-limits] summary").click();
    await expect(calls).toHaveValue("4");
    const swarm = page.getByRole("radio", { name: "Swarm", exact: true });
    await swarm.locator("..").click();
    await expect(swarm).toBeChecked();
    await button("close settings").click();
    await button("Agents").click();
    await row.getByText("Resume", { exact: true }).click();
    await expect(page.locator('[data-chat-kind="assistant"]').last()).toContainText("Resumed synthesis");
    await expect(row).toHaveAttribute("data-team-status", "completed");
    await row.getByText("View messages").click();
    await expect(stats).toContainText("Resumed from turn 1");
    await expect(stats).toContainText("1/4 calls");
    await expect(page.locator("[data-agent-message]")).toHaveCount(1);
    await expect(page.locator("[data-agent-inspector]")).toContainText("Revised finding");
    await page.keyboard.press("Escape");
    await row.getByText("Continue team").click();
    await expect(page.locator("[data-team-selected]")).toContainText("Hybrid · From turn 2");
    await expect(button("Discuss")).toHaveAttribute("aria-pressed", "true");
    await message.fill("Does that agree?");
    await message.press("Enter");
    await expect(page.locator('[data-chat-kind="assistant"]').last()).toContainText("Follow-up complete");
    await expect(row).toHaveAttribute("data-team-run", "hybrid");
    await button("Team").click();
    await expect(page.locator("[data-team-selected]")).toContainText("Swarm team");
  } finally {
    await daemon.stop();
    cleanup();
  }
});

test("a tight budget blocks an edit before saving and cannot resume a writer", async ({ page }) => {
  const { plan, cleanup } = script([[
    { report: "Plan" }, { tool: "read", args: { path: "test.txt" } },
    { tool: "edit", args: { path: "test.txt", old_string: "before", new_string: "after" } },
  ]]);
  const daemon = await spawnDaemon({ plan, workspace: "git" });
  try {
    const path = join(daemon.cwd, "test.txt");
    writeFileSync(path, "before");
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    await page.goto(daemonUrl(daemon));
    await button("settings").click();
    await page.locator("[data-team-limits] summary").click();
    const calls = page.getByRole("combobox", { name: "Model calls per run" });
    await calls.selectOption("4");
    await expect(calls).toHaveValue("4");
    await button("close settings").click();
    await button("Team").click();
    await button("Edit").click();
    const message = page.getByRole("textbox", { name: "message", exact: true });
    await message.fill("Edit test.txt");
    await message.press("Enter");
    await button("Agents").click();
    const row = page.locator("[data-team-run]").first();
    await expect(row).toContainText("Limit reached");
    await expect(row.getByText("Resume", { exact: true })).toHaveCount(0);
    expect(readFileSync(path, "utf8")).toBe("before");
    await row.getByText("Continue team").click();
    await expect(button("Discuss")).toHaveAttribute("aria-pressed", "true");
    await expect(button("Edit")).toHaveAttribute("aria-pressed", "false");
  } finally {
    await daemon.stop();
    cleanup();
  }
});
