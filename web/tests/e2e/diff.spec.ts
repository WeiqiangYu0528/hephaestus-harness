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
