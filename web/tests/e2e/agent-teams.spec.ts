import { fileURLToPath } from "node:url";
import { daemonUrl, expect, readMethodLog, spawnDaemon, test } from "../harness";

const PLAN = fileURLToPath(new URL("../plans/agent-teams.json", import.meta.url));

test("the saved mode routes a single team message and ordinary chat still works", async ({ page }) => {
  const daemon = await spawnDaemon({ plan: PLAN, methodLog: true, subagents: true });
  try {
    await page.goto(daemonUrl(daemon));
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    const message = page.getByRole("textbox", { name: "message", exact: true });
    const team = button("Team");
    const answers = page.locator('[data-chat-kind="assistant"]');
    await expect(team).toBeEnabled();
    expect(readMethodLog(daemon)).not.toContain("team/mode");
    await team.click();
    await expect(page.locator("[data-team-selected]")).toContainText("Hybrid team");
    await team.click();
    for (const [mode, expected] of [
      ["Hybrid", "Combined after review"],
      ["Swarm", "Second peer"],
      ["Centralized", "Combined independent results"],
    ] as const) {
      await expect(team).toBeEnabled();
      await button("settings").click();
      const choice = page.getByRole("radio", { name: mode, exact: true });
      if (mode !== "Hybrid") await choice.locator("..").click();
      await expect(choice).toBeChecked();
      await button("close settings").click();
      await message.fill(`A goal for ${mode}`);
      await team.click();
      await expect(team).toHaveAttribute("aria-pressed", "true");
      await expect(page.locator("[data-team-selected]")).toContainText(`${mode} team`);
      await expect(button("Verification checks")).toHaveCount(0);
      await expect(button("attach image")).toBeDisabled();
      await message.press("Enter");
      await expect(answers.last()).toContainText(expected);
      await expect(answers.last()).toContainText(`${mode} team`);
      if (mode === "Swarm") await expect(answers.last()).toContainText("First peer");
      await expect(page.getByText("Private peer challenge", { exact: false })).toHaveCount(0);
      await expect(team).toHaveAttribute("aria-pressed", "false");
    }
    const agents = button("Agents");
    expect(readMethodLog(daemon)).not.toContain("team/activity");
    await agents.click();
    const panel = page.getByRole("region", { name: "Agents" });
    await expect(panel.locator("[data-team-run]")).toHaveCount(3);
    const central = panel.locator('[data-team-run="centralized"]');
    await expect(central).toHaveAttribute("data-team-status", "completed");
    await expect(central.locator("[data-agent-member]")).toHaveCount(3);
    await central.getByText("View messages").click();
    const inspector = page.locator("[data-agent-inspector]");
    await expect(inspector).toContainText("Independent assignments");
    await expect(inspector).toContainText("Analyst → Lead");
    await expect(inspector.locator("[data-agent-message]")).toHaveCount(0);
    await page.keyboard.press("Escape");
    const swarm = panel.locator('[data-team-run="swarm"]');
    await swarm.getByRole("button").first().click();
    await expect(swarm.locator("[data-agent-member]")).toHaveCount(2);
    await expect(swarm).not.toContainText("Lead");
    const hybrid = panel.locator('[data-team-run="hybrid"]');
    await hybrid.getByRole("button").first().click();
    await hybrid.locator('[data-agent-member="analyst"]').click();
    await expect(inspector.locator("[data-agent-message]")).toContainText("Reviewer → Analyst");
    await expect(inspector).toContainText("Private peer challenge");
    await expect(inspector).toContainText("Updated analysis");
    await expect(inspector).not.toContainText("Combined after review");
    await inspector.getByRole("button", { name: "All" }).click();
    await expect(inspector).toContainText("Combined after review");
    await button("Close agent details").click();
    await expect(page.getByRole("list", { name: "transcript" })).not.toContainText("Private peer challenge");
    await agents.click();
    await expect(panel).toHaveCount(0);
    await message.fill("Just me");
    await message.press("Enter");
    await expect(answers.last()).toHaveText("Ordinary reply");
    expect(readMethodLog(daemon).filter((method) => method.endsWith("/submit")))
      .toEqual(["team/submit", "team/submit", "team/submit", "turn/submit"]);
    // Keep the same panel open while the parent creates a real task session.
    await agents.click();
    await expect(panel.locator("[data-team-run]")).toHaveCount(3);
    await message.fill("Delegate the estimate review");
    await message.press("Enter");
    await expect(answers.last()).toContainText("Received the audit");
    const task = panel.locator("[data-session-parent]");
    await expect(task).toContainText("Review the estimate");
    await expect(task.locator("[data-agent-task-status]")).toHaveAttribute("data-agent-task-status", "completed");
    await expect(panel.locator("[data-team-run]")).toHaveCount(3);
    await task.getByRole("button").first().click();
    await expect(answers.last()).toContainText("The estimate is consistent.");
  } finally {
    await daemon.stop();
  }
});
