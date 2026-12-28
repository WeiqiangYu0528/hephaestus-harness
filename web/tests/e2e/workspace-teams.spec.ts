import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { daemonUrl, expect, spawnDaemon, test } from "../harness";

const plans = fileURLToPath(new URL("../plans/", import.meta.url));

test("Inspect uses real project tools and restores both assignments from history", async ({ page }) => {
  const daemon = await spawnDaemon({ plan: join(plans, "workspace-teams.json"), workspace: "git" });
  try {
    const file = join(daemon.cwd, "greeting.txt");
    writeFileSync(file, "hello\n");
    await page.goto(daemonUrl(daemon));
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    const message = page.getByRole("textbox", { name: "message", exact: true });
    await button("Team").click();
    await button("Inspect").click();
    await message.fill("Find the greeting");
    await message.press("Enter");
    await expect(page.locator('[data-chat-kind="assistant"]').last()).toContainText("The greeting is hello");
    expect(readFileSync(file, "utf8")).toBe("hello\n");
    await button("Agents").click();
    await button("Tasks and messages").click();
    const board = page.getByRole("region", { name: "Task board" });
    await expect(board).toContainText("Locate the greeting");
    await expect(board).toContainText("Analyst · Done");
    await expect(board).toContainText("Confirm its value");
    await expect(board).toContainText("Reviewer · Done");
    for (const tool of ["read", "grep", "glob"]) {
      await expect(page.locator(`[data-agent-action="${tool}"]`)).toContainText("Done");
    }
    await page.keyboard.press("Escape");
    await button("Team").click();
    await expect(button("Discuss")).toHaveAttribute("aria-pressed", "true");
  } finally {
    await daemon.stop();
  }
});

const edit = { tool: "edit", args: { path: "greeting.txt", old_string: "hello", new_string: "welcome" } };
const writer = [
  { report: "Change and independently verify the greeting", tasks: ["Edit greeting.txt", "Check the new greeting"] },
  { tool: "read", args: { path: "greeting.txt" } },
  edit,
  { report: "Edited the file" },
];

function script(steps: unknown[]) {
  const dir = mkdtempSync(join(tmpdir(), "team-edit-"));
  const plan = join(dir, "plan.json");
  writeFileSync(plan, JSON.stringify({ turns: [{
    steps: steps.map((response) => ({ blocks: [typeof response === "string" ? response : JSON.stringify(response)], stop_reason: "end_turn" })),
    when_exhausted: "panic",
  }] }));
  return { plan, cleanup: () => rmSync(dir, { recursive: true, force: true }) };
}

for (const code of [0, 1]) {
  test(`Edit runs the exact selected check after saving and records exit ${code} independently of model claims`, async ({ page }) => {
    // A format correction after a successful edit must not replay the write.
    const { plan, cleanup } = script([...writer.slice(0, 3), "I saved the change.", writer[3],
      { approved: true, report: "The new greeting looks good" }, { report: "Review finished" }]);
    const daemon = await spawnDaemon({ plan, workspace: "git" });
    try {
      const file = join(daemon.cwd, "greeting.txt");
      writeFileSync(file, "hello\n");
      await page.goto(daemonUrl(daemon));
      const button = (name: string) => page.getByRole("button", { name, exact: true });
      await button("Team").click();
      await button("Edit").click();
      await button("Add checks").click();
      const command = `python3 -B -c 'assert open("greeting.txt").read().strip() == "${code ? "hello" : "welcome"}"'`;
      await page.getByRole("textbox", { name: "Verification checks" }).fill(command);
      const message = page.getByRole("textbox", { name: "message", exact: true });
      await message.fill("Update the greeting");
      await message.press("Enter");
      const approval = page.getByRole("dialog", { name: "approval required" });
      await expect(approval).toContainText(command);
      await expect(approval.locator("[data-check-match]")).toBeVisible();
      expect(readFileSync(file, "utf8")).toBe("welcome\n");
      await approval.getByRole("button", { name: /allow once/ }).click();
      await expect(page.locator('[data-chat-kind="assistant"]').last()).toContainText(code ? "Verification failed" : "Reviewed");
      await expect(page.locator("[data-verification]").first()).toContainText(code ? "Blocked by failed checks" : "Selected checks passed");
      await button("Agents").click();
      await button("Tasks and messages").click();
      const inspector = page.locator("[data-agent-inspector]");
      await expect(inspector.getByRole("status")).toHaveText(code ? "Check failed" : "Reviewed");
      await expect(inspector.locator('[data-agent-step="2"] [data-agent-action="edit"]')).toContainText("Done");
      const review = inspector.locator('[data-agent-step="3"]');
      await expect(review.locator('[data-agent-action="bash"]')).toContainText(`Exit ${code}`);
      await expect(review.locator('[data-agent-action="read"]')).toContainText("greeting.txt");
      await expect(review.locator('[data-agent-action="edit"]')).toHaveCount(0);
    } finally {
      await daemon.stop();
      cleanup();
    }
  });
}

test("a reviewer cannot turn workspace access into a second write", async ({ page }) => {
  const { plan, cleanup } = script([...writer, { tool: "edit", args: { ...edit.args, old_string: "welcome", new_string: "overwritten" } }]);
  const daemon = await spawnDaemon({ plan, workspace: "git" });
  try {
    const file = join(daemon.cwd, "greeting.txt");
    writeFileSync(file, "hello\n");
    await page.goto(daemonUrl(daemon));
    await page.getByRole("button", { name: "Team", exact: true }).click();
    await page.getByRole("button", { name: "Edit", exact: true }).click();
    const message = page.getByRole("textbox", { name: "message", exact: true });
    await message.fill("Update the greeting");
    await message.press("Enter");
    await page.getByRole("button", { name: "Agents", exact: true }).click();
    await expect(page.locator("[data-team-run]").first()).toHaveAttribute("data-team-status", "failed");
    expect(readFileSync(file, "utf8")).toBe("welcome\n");
    await expect(page.locator('[data-tool-name="edit"]')).toHaveCount(1);
    await expect(page.locator('[data-tool-name="bash"]')).toHaveCount(0);
  } finally {
    await daemon.stop();
    cleanup();
  }
});

test("Swarm reviews without a lead and marks skipped checks explicitly", async ({ page }) => {
  const { plan, cleanup } = script([...writer.slice(1), { approved: true, report: "Read the saved file" }]);
  const daemon = await spawnDaemon({ plan, workspace: "git" });
  try {
    const file = join(daemon.cwd, "greeting.txt");
    writeFileSync(file, "hello\n");
    await page.goto(daemonUrl(daemon));
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    await button("settings").click();
    const choice = page.getByRole("radio", { name: "Swarm", exact: true });
    await choice.locator("..").click();
    await expect(choice).toBeChecked();
    await button("close settings").click();
    await button("Team").click();
    await button("Edit").click();
    const message = page.getByRole("textbox", { name: "message", exact: true });
    await message.fill("Update the greeting");
    await message.press("Enter");
    await expect(page.locator('[data-chat-kind="assistant"]').last()).toContainText("Reviewed without tests");
    await button("Agents").click();
    await button("Tasks and messages").click();
    const inspector = page.locator("[data-agent-inspector]");
    await expect(inspector.locator("[data-agent-step]")).toHaveCount(2);
    await expect(inspector).not.toContainText("Lead");
    await expect(inspector.locator('[data-agent-action="bash"]')).toHaveCount(0);
    await expect(inspector.locator('[data-agent-action="read"]')).toHaveCount(2);
    expect(readFileSync(file, "utf8")).toBe("welcome\n");
  } finally {
    await daemon.stop();
    cleanup();
  }
});

test("Centralized respects a denied check even when the reviewer approves", async ({ page }) => {
  const { plan, cleanup } = script([...writer, { approved: true, report: "Read back the change" }, { report: "Greeting changed" }]);
  const daemon = await spawnDaemon({ plan, workspace: "git" });
  try {
    writeFileSync(join(daemon.cwd, "greeting.txt"), "hello\n");
    await page.goto(daemonUrl(daemon));
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    await button("settings").click();
    const choice = page.getByRole("radio", { name: "Centralized", exact: true });
    await choice.locator("..").click();
    await expect(choice).toBeChecked();
    await button("close settings").click();
    await button("Team").click();
    await button("Edit").click();
    await button("Add checks").click();
    await page.getByRole("textbox", { name: "Verification checks" }).fill("python3 -B -m unittest -v");
    const message = page.getByRole("textbox", { name: "message", exact: true });
    await message.fill("Update the greeting");
    await message.press("Enter");
    const approval = page.getByRole("dialog", { name: "approval required" });
    await approval.getByRole("button", { name: /deny/ }).click();
    await expect(page.locator("[data-verification]").first()).toContainText("Verification incomplete");
    await button("Agents").click();
    await button("Tasks and messages").click();
    const inspector = page.locator("[data-agent-inspector]");
    await expect(inspector.getByRole("status")).toHaveText("Review incomplete");
    await expect(inspector.locator('[data-agent-action="bash"]')).toContainText("Not run");
    await expect(inspector.locator("[data-agent-message]")).toHaveCount(0);
  } finally {
    await daemon.stop();
    cleanup();
  }
});
