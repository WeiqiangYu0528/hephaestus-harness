// diffs-plan.md Task 13's own Playwright flow: the diffs feature end to end, against a REAL
// `scripted_daemon` subprocess and a REAL `git` repository (Global Constraint 23: no code path
// here is scripted or mocked beyond the model itself).
//
// Flow (a), "the real-repository flow": a scripted turn issues a genuine `write` tool call ->
// the tool card resolves -> the turn ends -> the "1 file changed" row appears WITH NO REQUEST
// HAVING BEEN MADE -- asserted on the WIRE, via the same `--method-log` mechanism
// `coverage.spec.ts` already uses (`readMethodLog`), which is what makes this a statement about
// frames rather than about React: the row is drawn purely from `WorkspaceSnapshotted`, the
// notification `stream/event` already delivered at turn end (diffs.md §6.3's own ordering:
// `TurnEnded` -> `WorkspaceSnapshotted` -> `Response::TurnSubmitted`), and `turn/diff` has not
// gone out. Only after clicking "View diff" does `turn/diff` appear on the wire, and only then
// does real diff text (the written file's own content) appear on screen.
//
// Flow (b), "the non-git case": the identical scripted turn, run against a daemon whose cwd is
// an ordinary, non-git directory. `WorkspaceSnapshotted` reports `no_repository`, the panel
// renders `DiffPanel.tsx`'s `NoRepository` sentence ("diffs need a git repository — this
// workspace is not one"), and there is no expand toggle and no "View diff" control at all --
// §3.4's "No control" rule for every non-`Captured` status.
//
// Both flows spawn the daemon against a FRESH, per-call temp directory (`spawnDaemon`'s new
// `workspace` option, `harness.ts`), never `REPO_ROOT`: this actual monorepo checkout is itself
// a git repository, and flow (a)'s scripted `write` tool call must not drop a real file into it.
import { daemonUrl, expect, readMethodLog, spawnDaemon, test } from "../harness";
import { join } from "node:path";
import { openBench, selectView } from "./helpers";
import { fileURLToPath } from "node:url";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const WRITE_FILE_PLAN = join(HERE, "..", "plans", "write-file.json");

async function submit(page: import("@playwright/test").Page, text: string): Promise<void> {
  const composer = page.getByRole("textbox", { name: "message" });
  await expect(composer).toBeVisible();
  await composer.fill(text);
  await composer.press("Enter");
}

test.describe("diffs: the real-repository flow (Task 13)", () => {
  test("the manifest row appears with no request made; View diff then puts turn/diff on the wire and shows real text", async ({
    page,
  }) => {
    const daemon = await spawnDaemon({ plan: WRITE_FILE_PLAN, workspace: "git", methodLog: true });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "please write the file");

      // The tool card resolves -- a REAL write, not a stand-in.
      const card = page.locator('[data-tool-name="write"]');
      await expect(card).toHaveAttribute("data-tool-state", "ok");

      // The turn ends.
      await expect(root).toHaveAttribute("data-turn", "idle");

      // THE ROW: drawn from the event alone. `data-chat-kind="workspace_snapshotted"` is
      // `Transcript.tsx`'s own row wrapper (and `DiffPanel.tsx`'s own root carries the same
      // attribute a second time -- harmless, both assert the same fact).
      const row = page.locator('[data-chat-kind="workspace_snapshotted"]').first();
      await expect(row).toBeVisible();
      await expect(row).toHaveAttribute("data-vcs-status", "captured");
      await expect(row).toContainText("1 file changed");

      // THE WIRE-SIDE ASSERTION: no `turn/diff` has been sent. This is a statement about
      // frames, not about React state -- proven the same way `coverage.spec.ts` proves its own
      // "never sent X" claims, by reading the daemon's `--method-log` back, not by inspecting
      // the store.
      expect(readMethodLog(daemon)).not.toContain("turn/diff");

      // Expanding the file list is STILL free -- diffs.md §6.1 item 2's own "no request" claim,
      // re-checked on the wire a second time after the click that could have gone wrong.
      const toggle = row.locator("[data-diff-toggle]");
      await expect(toggle).toBeVisible();
      await toggle.click();
      await expect(toggle).toHaveAttribute("data-diff-toggle", "expanded");
      await expect(row).toContainText("hello.txt");
      expect(readMethodLog(daemon)).not.toContain("turn/diff");

      // NOW click "View diff" -- the one control diffs.md §6.1 item 3 wires to a real request.
      const viewDiff = row.locator('[data-diff-action="view"]');
      await expect(viewDiff).toBeVisible();
      await viewDiff.click();

      // Real diff text, containing the actual change -- not a placeholder.
      const diffText = row.locator("pre");
      await expect(diffText).toBeVisible();
      await expect(diffText).toContainText("hello from the diffs e2e test");
      await expect(diffText).toContainText("hello.txt");
      const review = page.getByRole("dialog", { name: "Review changes" });
      await expect(review).toBeVisible();
      await expect(diffText).not.toContainText(/index [a-f0-9]+[.][.]/);
      await review.getByRole("button", { name: "Show Git IDs" }).click();
      await expect(diffText).toContainText(/index [a-f0-9]+[.][.]/);
      await page.keyboard.press("Escape");
      await expect(review).toHaveCount(0);
      await expect(viewDiff).toBeFocused();
      // Both entry points use a single cached diff. The top layer should
      // escape the narrow Bench, including when the Bench is itself a sheet.
      for (const width of [1280, 820]) {
        await page.setViewportSize({ width, height: 800 });
        await openBench(page);
        const bench = page.locator('[data-bench-panel="changes"]');
        await bench.getByRole("button", { name: "View diff" }).click();
        await expect(review).toBeVisible();
        expect((await review.boundingBox())?.width).toBeGreaterThan(width * 0.9);
        await expect(review.locator("pre")).toContainText("hello from the diffs e2e test");
        await expect(review.getByRole("button", { name: "Show Git IDs" })).toBeVisible();
        await page.keyboard.press("Escape");
        await expect(review).toHaveCount(0);
        await expect(bench).toBeVisible();
      }
      expect(readMethodLog(daemon).filter((m) => m === "turn/diff")).toHaveLength(1);

      // AND NOW `turn/diff` really did go out -- the mirror image of the earlier negative
      // assertions, proving this test would have caught it either way.
      await expect.poll(() => readMethodLog(daemon).includes("turn/diff")).toBe(true);
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("diffs: the non-git case (Task 13)", () => {
  test("a non-repository cwd renders the NoRepository sentence and no diff control", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: WRITE_FILE_PLAN, workspace: "plain" });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "please write the file");

      const card = page.locator('[data-tool-name="write"]');
      await expect(card).toHaveAttribute("data-tool-state", "ok");
      await expect(root).toHaveAttribute("data-turn", "idle");

      const row = page.locator('[data-chat-kind="workspace_snapshotted"]').first();
      await expect(row).toBeVisible();
      await expect(row).toHaveAttribute("data-vcs-status", "no_repository");
      await expect(row).toContainText("diffs need a git repository");

      // §3.4's "No control" rule: neither the expand toggle nor "View diff" exists at all.
      await expect(row.locator("[data-diff-toggle]")).toHaveCount(0);
      await expect(row.locator('[data-diff-action="view"]')).toHaveCount(0);
    } finally {
      await daemon.stop();
    }
  });
});

test("checks attach to the diff, go stale after edits and can be reused only by sending a new turn", async ({ page }) => {
  const daemon = await spawnDaemon({ plan: join(HERE, "..", "plans", "verification.json"), workspace: "git", methodLog: true });
  try {
    await page.goto(daemonUrl(daemon));
    const checks = page.getByRole("textbox", { name: "Verification checks" });
    await page.getByRole("button", { name: "Verification checks" }).click();
    await checks.fill("true");
    await submit(page, "Edit the example");
    const first = page.locator("[data-verification]").first();
    await expect(first).toContainText("Files changed after this check");
    await expect(first).toContainText("Exit 0");
    await expect(first).toHaveAttribute("data-verification", "incomplete");
    const detail = first.locator("details");
    await expect(detail).not.toHaveAttribute("open");
    await detail.locator("summary").click();
    await expect(detail).toContainText("tree ");
    await page.locator('[data-diff-action="view"]').first().click();
    const review = page.getByRole("dialog", { name: "Review changes" });
    await expect(review).toContainText("Files changed after this check");
    await expect(review.locator("pre")).toContainText("diff --git");
    await review.getByRole("button", { name: "Close diff" }).click();
    await first.getByRole("button", { name: "Reuse checks" }).click();
    await expect(checks).toHaveValue("true");
    const draft = page.getByRole("textbox", { name: "message", exact: true });
    await expect(draft).toHaveValue("");
    await expect(draft).toHaveAttribute("placeholder", /Run the selected checks/);
    await page.getByRole("button", { name: "Remove verification checks" }).click();
    await expect(draft).toHaveValue("");
    await expect(page.getByRole("button", { name: "send message" })).toBeDisabled();
    await first.getByRole("button", { name: "Reuse checks" }).click();
    await expect(checks).toHaveValue("true");
    expect(readMethodLog(daemon).filter((m) => m === "turn/submit")).toHaveLength(1);
    // The selected commands alone are sufficient. Even with no edit prompt the
    // user must still choose Send.
    await page.getByRole("textbox", { name: "message" }).fill("");
    await page.getByRole("button", { name: "send message" }).click();
    await expect(first).toHaveAttribute("data-verification", "historical");
    const current = page.locator('[data-verification="passed"]').first();
    await expect(current).toContainText("Selected checks passed");
    await expect(current).toContainText("1/1 passed");
    await expect(checks).toHaveCount(0);
  } finally {
    await daemon.stop();
  }
});

test("command exits, approval timing and verified checks survive a contradictory answer", async ({ page }) => {
  const daemon = await spawnDaemon({ plan: join(HERE, "..", "plans", "command-evidence.json"), workspace: "git" });
  try {
    await page.setViewportSize({ width: 1450, height: 930 });
    await page.goto(daemonUrl(daemon));
    await openBench(page);
    await submit(page, "Start from a clean turn");
    const changes = page.locator('[data-bench-panel="changes"]');
    await expect(changes).toContainText("no file changes this turn");
    await expect(changes).toBeHidden();
    const empty = page.locator("[data-bench] details > summary").first();
    await empty.click();
    await expect(changes).toBeVisible();
    await empty.click();
    const checks = page.getByRole("textbox", { name: "Verification checks" });
    await page.getByRole("button", { name: "Verification checks" }).click();
    const commands = "true\npython3 -B -c 'raise SystemExit(7)'";
    await checks.fill(commands);
    await submit(page, "Edit then verify");
    const tools = page.locator('[data-tool-name="bash"]');
    const wait = tools.nth(2);
    await expect(wait).toHaveAttribute("data-tool-state", "waiting");
    await expect(wait).toContainText("Waiting for approval");
    await expect(wait.locator(".motion-safe\\:animate-spin")).toHaveCount(0);
    await expect(page.locator("[data-work-group]").last()).not.toContainText("Running a command");
    const preview = changes.locator("[data-live-changes]");
    await expect(preview).toContainText("test.txt");
    await expect(preview).toContainText("+1");
    await expect(changes).toContainText("Live preview");
    // A second desktop connection joins during the approval. No new tool
    // event can supply the comparison until a person answers the prompt.
    const viewer = await page.context().newPage();
    await viewer.setViewportSize({ width: 1450, height: 930 });
    await viewer.goto(daemonUrl(daemon));
    await openBench(viewer);
    await expect(viewer.locator("[data-live-changes]")).toContainText("test.txt");
    await expect(viewer.locator("[data-live-changes]")).toContainText("+1");
    await viewer.close();
    await expect(changes).not.toContainText("no file changes");
    await page.getByRole("button", { name: /allow once/ }).click();
    await expect(wait).toHaveAttribute("data-tool-state", "failed");
    await expect(wait).toContainText("Exit 7");
    await expect(wait).toContainText(/run · .* approval/);
    await expect(tools.first()).toHaveAttribute("data-tool-state", "failed");
    await expect(tools.first()).toContainText("Exit 1");
    await expect(tools.nth(1)).toHaveAttribute("data-tool-state", "ok");
    await expect(tools.nth(1)).toContainText("Exit 0");
    await expect(page.locator('[data-tool-state="failed"] .text-good')).toHaveCount(0);
    await expect(preview).toHaveCount(0);
    await expect(changes).toContainText("1 file changed");
    const answer = page.locator('[data-chat-kind="assistant"]').last();
    await expect(page.getByRole("list", { name: "transcript" })).not.toContainText(/approval [0-9]+ allowed|Verification checks for this turn/);
    await expect(answer).toContainText(/Blocked by failed checks.*1\/2 passed.*Exit 7.*Exit 0.*Model response.*Both checks ran successfully/s);
    await answer.getByRole("button", { name: "Reuse checks" }).click();
    await expect(checks).toHaveValue(commands);
    await selectView(page, "trace");
    await expect(page.locator('[data-trace-figure="approvalMs"]')).toBeVisible();
    const setup = page.locator("[data-trace-setup]").filter({ hasText: "Verification instructions" });
    await setup.locator("summary").click();
    await expect(setup.locator("pre")).toContainText("raise SystemExit(7)");
    const call = page.locator("[data-trace-call]").last();
    await call.locator("summary").click();
    await expect(call.locator("code")).toHaveText("failed");
    await expect(call).toContainText(/Approval [0-9]+/);
    await expect(call).toContainText("allowed once");
    await expect(page.locator('[data-trace-row="tool"][data-tool-state="failed"]')).toHaveCount(2);
    await expect(page.locator('[data-trace-row="tool"]').last()).toContainText(/Exit 7.*approval .*run /s);
  } finally {
    await daemon.stop();
  }
});

test("long command output reveals the final result without hiding real warnings", async ({ page }) => {
  const daemon = await spawnDaemon({ plan: join(HERE, "..", "plans", "output-details.json"), workspace: "git", methodLog: true });
  try {
    await page.goto(daemonUrl(daemon));
    await submit(page, "Run both commands");
    const allow = page.getByRole("button", { name: /allow once/ });
    await expect(allow).toBeVisible();
    await expect(page.locator("[data-model-activity]")).toHaveCount(0);
    await allow.click();
    const cards = page.locator('[data-tool-name="bash"]');
    const first = cards.first();
    await expect(first).toContainText("Exit 1");
    await expect(cards.nth(1)).toHaveAttribute("data-tool-state", "waiting");
    await allow.click();
    await expect(cards.nth(1)).toContainText("Exit 0");

    const toggle = first.getByRole("button", { name: "Show all 42 lines" });
    const output = first.locator("[data-tool-output]");
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(output).not.toContainText("FINAL TEST SUMMARY");
    await expect(first.locator("[data-sanitize-flag]")).toHaveCount(0);
    await toggle.click();
    await expect(output).toContainText("FINAL TEST SUMMARY");
    await expect(first.locator("[data-sanitize-flag]")).toHaveCount(0);
    expect(await output.evaluate((el) => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThan(2);
    await first.getByRole("button", { name: "Show less" }).click();
    await expect(output).not.toContainText("FINAL TEST SUMMARY");

    // The bidi control was only on line four. Its warning precedes expansion.
    await page.getByRole("button", { name: "Ran a command", exact: true }).click();
    const second = cards.nth(1);
    await expect(second.locator('[data-sanitize-flag="escaped"]')).toBeVisible();
    await second.getByRole("button", { name: /Show all \d+ lines/ }).click();
    await expect(second.locator("[data-tool-output]")).toContainText("⟨U+202E⟩file");
    await expect(second.locator("[data-tool-output]")).not.toContainText("\u202e");
    expect(readMethodLog(daemon).filter((method) => method === "turn/submit")).toHaveLength(1);
  } finally {
    await daemon.stop();
  }
});

test("a shell write appears in a closed Bench while the command is still running", async ({ page }) => {
  const daemon = await spawnDaemon({ plan: join(HERE, "..", "plans", "live-changes.json"), workspace: "git" });
  try {
    await page.setViewportSize({ width: 1450, height: 930 });
    await page.goto(daemonUrl(daemon));
    await submit(page, "Make a file and wait");
    const approve = page.getByRole("button", { name: /allow once/ });
    await expect(approve).toBeVisible();
    const review = page.locator("[data-review-live-changes]");
    await expect(review).toHaveCount(0);
    await approve.click();
    await expect(review).toContainText("during.txt");
    await review.click();
    const dialog = page.locator("[data-live-review]");
    await expect(dialog.locator("[data-live-edit]").first()).toBeInViewport();
    await page.keyboard.press("Escape");
    await openBench(page);
    const preview = page.locator("[data-live-changes]");
    await expect(preview).toContainText("during.txt");
    await expect(preview).toContainText("+2");
    await expect(page.locator('[data-tool-name="bash"]')).toHaveAttribute("data-tool-state", "running");
    await expect(page.locator('[data-bench-panel="changes"]')).toContainText("1 file changed", { timeout: 12000 });
    await expect(preview).toHaveCount(0);
  } finally {
    await daemon.stop();
  }
});

test("reviewing an earlier patch cannot answer a pending approval", async ({ page }) => {
  const daemon = await spawnDaemon({ plan: join(HERE, "..", "plans", "review-during-approval.json"), workspace: "git" });
  try {
    await page.goto(daemonUrl(daemon));
    await submit(page, "Write a file");
    const open = page.getByRole("button", { name: "View diff" });
    const modal = page.getByRole("dialog", { name: "Review changes" });
    await open.click();
    await modal.getByRole("button", { name: "Close diff" }).click();
    await submit(page, "Check it");
    const approval = page.getByRole("dialog", { name: "approval required" });
    await expect(approval).toBeVisible();
    await open.click();
    await expect(modal).toBeVisible();
    await expect(page.locator('[data-approval-role="call-id"]')).toHaveCount(0);
    await page.keyboard.press("a");
    await page.keyboard.press("Escape");
    await expect(modal).toHaveCount(0);
    await expect(approval).toBeVisible();
    await approval.getByRole("button", { name: /allow once/ }).click();
    await expect(page.locator('[data-tool-name="bash"]')).toContainText("Exit 0");
  } finally {
    await daemon.stop();
  }
});
