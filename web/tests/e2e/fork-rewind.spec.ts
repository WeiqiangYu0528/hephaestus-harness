// The T1c brief's Playwright flows (2026-10-06): fork and rewind, end to end against a REAL
// `scripted_daemon` subprocess and, for the rewind, a REAL `git` repository -- `spawnDaemon`'s
// `workspace: "git"` mints a fresh temp directory and `git init`s it, so the snapshots are `captured`
// and a rewind has files to put back, and never this actual monorepo checkout (which is itself a
// repository and must not be rewound).
//
// WRITTEN WITHOUT BEING RUN by the task that wrote it (the Rust half, `session/fork` and
// `workspace/undoRestore`, was being finished beside it). First run 2026-10-06, by the coordinator:
// flows 1 to 4 passed; flow 5 held its turn open with a fixture that cannot hold one (see there).
//
// TWO SCRIPTED TURNS. The scripted model answers the first message with plain text and the second by
// `write`ing `hello.txt` into the project, so there is something for a rewind to the second message to
// take back. The plan is written to a temp file by this spec instead of living in `tests/plans/`:
// nothing else uses it, and the brief names no fixture file. Both turns are ordinary plan turns over the
// real tool catalog; no new daemon flag.
//
// WHAT EACH FLOW PROVES, as the brief lists it:
//   1. "Fork from here" on the second message selects a NEW session whose transcript holds only the
//      first turn, whose composer holds the second message's text, with the original still in the
//      sidebar -- and the fork's card, divider and sentence say where it came from.
//   2. The header's "Fork session" copies BOTH turns and seeds nothing.
//   3. "Rewind to here…" opens the dialog with the brief's body text; Cancel sends nothing; Rewind puts
//      `hello.txt` back as it was (gone), lands in the fork with the banner up, and Undo and Redo toggle
//      the file and the banner's words.
//   4. Without a git repository "Rewind to here…" is disabled with its tooltip and "Fork from here" is not.
//   5. Both are disabled while a turn runs, with "Wait for the turn to finish", and enabled again after.
//
// Held still the way every spec here is (Constraint 23): condition-based waits on `data-*` and roles
// through Playwright's own auto-retrying `expect`, never a sleep. A disabled menu item is
// `aria-disabled`, not `disabled` (it keeps its tooltip), and Playwright's actionability treats
// `aria-disabled="true"` as "not enabled", so a click ON one is `{ force: true }` -- the thing the flows
// that do it are about: that nothing happens.
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type { Page } from "@playwright/test";

import { daemonUrl, expect, readMethodLog, spawnDaemon, test } from "../harness";
import { openMore, submitAndAwaitAccepted, submitAndAwaitIdle } from "./helpers";

const HERE = fileURLToPath(new URL(".", import.meta.url));
/** Flow 5's turn: one `ask_user` question, then a closing line (the plan `ask-user.spec.ts` drives). */
const ASK_USER_PLAN = join(HERE, "..", "plans", "ask-user.json");

/** The dialog's body, the brief's text exactly (not imported from `src/`: this is an independent check
 * that the page says what the brief said). */
const REWIND_BODY =
  "Every file changed since this message goes back to how it was then: the agent's edits, command side effects and your own edits. " +
  "Files ignored by .gitignore are left alone. The current state is saved first, so you can undo. " +
  "You continue in a new session; this one stays in the sidebar.";
const NO_SNAPSHOT_TIP = "No snapshot for this turn. The project is not a git repository, or the turn did not finish.";
const WAIT_TIP = "Wait for the turn to finish";

const FIRST = "first question";
const SECOND = "second question";
/** Flow 5's one message: the model answers it with an `ask_user` question and waits. */
const ASKING = "pick a database for me";

/** Two scripted turns -- a plain answer, then one that writes `hello.txt` -- in a temp file the caller
 * removes. */
function writeTwoTurnPlan(): { readonly path: string; readonly remove: () => void } {
  const dir = mkdtempSync(join(tmpdir(), "hephaestus-fork-rewind-e2e-"));
  const path = join(dir, "plan.json");
  const plan = {
    turns: [
      { steps: [{ blocks: ["First answer."], stop_reason: "end_turn" }], when_exhausted: "panic" },
      {
        steps: [
          {
            blocks: ["Writing the file", " now."],
            tool_calls: [{ id: "c1", name: "write", args: { path: "hello.txt", content: "written in the second turn\n" } }],
            stop_reason: "tool_use",
          },
          { blocks: ["Done -- wrote hello.txt."], stop_reason: "end_turn" },
        ],
        when_exhausted: "panic",
      },
    ],
  };
  writeFileSync(path, JSON.stringify(plan));
  return { path, remove: () => rmSync(dir, { recursive: true, force: true }) };
}

/** Runs both turns and waits until the transcript holds both messages and both snapshot rows: the
 * snapshot is appended AFTER `TurnEnded`, so `data-turn="idle"` alone can read true a moment before the
 * row that enables "Rewind to here…" has arrived. */
async function runTwoTurns(page: Page): Promise<void> {
  await submitAndAwaitIdle(page, FIRST);
  await submitAndAwaitIdle(page, SECOND);
  await expect(page.locator('[data-chat-kind="user"]')).toHaveCount(2);
  await expect(page.locator('[data-chat-kind="workspace_snapshotted"]')).toHaveCount(2);
}

/** Opens the ⋯ control on the human message containing `text` and returns its menu. */
async function openMessageMenu(page: Page, text: string) {
  const row = page.locator('[data-chat-kind="user"]', { hasText: text });
  await row.getByRole("button", { name: "message actions" }).click();
  const menu = page.getByRole("menu", { name: "message actions" });
  await expect(menu).toBeVisible();
  return menu;
}

/** The sidebar's card that is the active one, and the id of the session the page started on. */
async function startingSession(page: Page) {
  const sidebar = page.getByTestId("sidebar");
  await expect(sidebar.locator("li")).toHaveCount(1);
  const originalId = (await sidebar.locator("li").getAttribute("data-session-row")) ?? "";
  expect(originalId).not.toBe("");
  return { sidebar, originalId };
}

test.describe("flow 1: Fork from here on the second message", () => {
  test("selects a new session holding only the first turn, with the second message in the composer and the original still in the sidebar", async ({
    page,
  }) => {
    const plan = writeTwoTurnPlan();
    const daemon = await spawnDaemon({ plan: plan.path, workspace: "git" });
    try {
      await page.goto(daemonUrl(daemon));
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
      const { sidebar, originalId } = await startingSession(page);
      await runTwoTurns(page);

      const menu = await openMessageMenu(page, SECOND);
      // Both items are there, in the brief's words, and both can be chosen: the turn is idle and the
      // second message's snapshot was captured.
      const fork = menu.getByRole("menuitem", { name: "Fork from here" });
      const rewind = menu.getByRole("menuitem", { name: "Rewind to here…" });
      await expect(fork).not.toHaveAttribute("aria-disabled", "true");
      await expect(rewind).not.toHaveAttribute("aria-disabled", "true");
      await fork.click();

      // A new session is on screen: two cards, and the active one is not the original.
      await expect(sidebar.locator("li")).toHaveCount(2);
      const active = sidebar.locator('li[data-session-active="true"]');
      await expect(active).toHaveCount(1);
      await expect(active).not.toHaveAttribute("data-session-row", originalId);

      // Its transcript holds only the first turn -- the cut is BEFORE the second message -- and the
      // composer holds that message's text, ready to edit and send again.
      const humanRows = page.locator('[data-chat-kind="user"]');
      await expect(humanRows).toHaveCount(1);
      await expect(humanRows.first()).toContainText(FIRST);
      await expect(page.getByRole("list", { name: "transcript" })).toContainText("First answer.");
      await expect(page.getByRole("list", { name: "transcript" })).not.toContainText(SECOND);
      await expect(page.getByRole("textbox", { name: "message" })).toHaveValue(SECOND);

      // The original is still in the sidebar, complete: both of its turns are one click away.
      const original = sidebar.locator(`li[data-session-row="${originalId}"]`);
      await expect(original).toHaveCount(1);

      // The fork says where it came from: a branch icon on its card (the source is titled by its first
      // prompt) and the divider after the last copied event.
      await expect(active.locator("[data-session-forked]")).toHaveAttribute("data-session-forked", originalId);
      await expect(active.locator("[data-session-forked]")).toHaveAttribute("title", `Forked from ${FIRST}`);
      await expect(page.locator("[data-fork-divider]")).toHaveCount(1);
      await expect(page.locator("[data-fork-divider]")).toContainText(`Forked from ${FIRST} · everything above was copied`);

      // A plain fork restores nothing, so there is no banner and no file was touched.
      await expect(page.getByTestId("restore-banner")).toHaveCount(0);
      expect(existsSync(join(daemon.cwd, "hello.txt"))).toBe(true);

      // Back on the original: both turns are there.
      await original.getByRole("button").first().click();
      await expect(original).toHaveAttribute("data-session-active", "true");
      await expect(humanRows).toHaveCount(2);
      await expect(page.locator("[data-fork-divider]")).toHaveCount(0);
    } finally {
      await daemon.stop();
      plan.remove();
    }
  });
});

test.describe("flow 2: the header's Fork session", () => {
  test("copies both turns into a new session and puts nothing in the composer", async ({ page }) => {
    const plan = writeTwoTurnPlan();
    const daemon = await spawnDaemon({ plan: plan.path, workspace: "git" });
    try {
      await page.goto(daemonUrl(daemon));
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
      const { sidebar, originalId } = await startingSession(page);
      await runTwoTurns(page);

      const menu = await openMore(page);
      const fork = menu.locator('[data-menu-item="fork"]');
      await expect(fork).toHaveText("Fork session");
      await expect(fork).not.toHaveAttribute("aria-disabled", "true");
      await fork.click();

      await expect(sidebar.locator("li")).toHaveCount(2);
      const active = sidebar.locator('li[data-session-active="true"]');
      await expect(active).not.toHaveAttribute("data-session-row", originalId);
      await expect(sidebar.locator(`li[data-session-row="${originalId}"]`)).toHaveCount(1);

      // Both turns came across, and nothing was seeded: this fork is not "before" any message.
      const humanRows = page.locator('[data-chat-kind="user"]');
      await expect(humanRows).toHaveCount(2);
      await expect(humanRows.nth(0)).toContainText(FIRST);
      await expect(humanRows.nth(1)).toContainText(SECOND);
      await expect(page.getByRole("textbox", { name: "message" })).toHaveValue("");
      await expect(page.locator("[data-fork-divider]")).toHaveCount(1);
      await expect(active.locator("[data-session-forked]")).toHaveAttribute("data-session-forked", originalId);
      await expect(page.getByTestId("restore-banner")).toHaveCount(0);
    } finally {
      await daemon.stop();
      plan.remove();
    }
  });
});

test.describe("flow 3: Rewind to here… in a git repository", () => {
  test("the dialog says what it will do; Cancel sends nothing; Rewind takes the file back, lands in the fork with a banner, and Undo and Redo toggle it", async ({
    page,
  }) => {
    // Two real turns, three real `git` restores and a dozen UI steps: the longest flow in this file.
    test.slow();
    const plan = writeTwoTurnPlan();
    const daemon = await spawnDaemon({ plan: plan.path, workspace: "git", methodLog: true });
    try {
      await page.goto(daemonUrl(daemon));
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
      const { sidebar, originalId } = await startingSession(page);
      await runTwoTurns(page);
      const written = join(daemon.cwd, "hello.txt");
      expect(existsSync(written)).toBe(true);

      // Open the dialog from the second message.
      const menu = await openMessageMenu(page, SECOND);
      await menu.getByRole("menuitem", { name: "Rewind to here…" }).click();
      const dialog = page.getByRole("dialog", { name: "Rewind to this message?" });
      await expect(dialog).toBeVisible();
      await expect(dialog.getByTestId("rewind-body")).toHaveText(REWIND_BODY);
      const rewindButton = dialog.getByRole("button", { name: "Rewind", exact: true });
      const cancelButton = dialog.getByRole("button", { name: "Cancel", exact: true });
      await expect(rewindButton).toBeEnabled();
      await expect(cancelButton).toBeEnabled();
      // Focus starts on the safe choice.
      await expect(cancelButton).toBeFocused();

      // Cancel: the dialog goes, nothing was sent, nothing was touched.
      await cancelButton.click();
      await expect(dialog).toHaveCount(0);
      expect(readMethodLog(daemon)).not.toContain("session/fork");
      expect(existsSync(written)).toBe(true);
      await expect(sidebar.locator("li")).toHaveCount(1);

      // Escape cancels too.
      const again = await openMessageMenu(page, SECOND);
      await again.getByRole("menuitem", { name: "Rewind to here…" }).click();
      await expect(dialog).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);
      expect(readMethodLog(daemon)).not.toContain("session/fork");

      // The real thing.
      const last = await openMessageMenu(page, SECOND);
      await last.getByRole("menuitem", { name: "Rewind to here…" }).click();
      await expect(dialog).toBeVisible();
      await rewindButton.click();
      await expect(dialog).toHaveCount(0);

      // `session/fork` with `restore_files` went out, the file the second turn wrote is gone, and the
      // client is in a new session cut before the second message.
      await expect.poll(() => readMethodLog(daemon).includes("session/fork")).toBe(true);
      await expect.poll(() => existsSync(written)).toBe(false);
      await expect(sidebar.locator("li")).toHaveCount(2);
      const active = sidebar.locator('li[data-session-active="true"]');
      await expect(active).not.toHaveAttribute("data-session-row", originalId);
      await expect(sidebar.locator(`li[data-session-row="${originalId}"]`)).toHaveCount(1);
      await expect(page.locator('[data-chat-kind="user"]')).toHaveCount(1);
      await expect(page.getByRole("textbox", { name: "message" })).toHaveValue(SECOND);

      // The banner above the composer: one file restored, with the list behind a disclosure.
      const banner = page.getByTestId("restore-banner");
      await expect(banner).toBeVisible();
      await expect(banner.getByTestId("restore-sentence")).toHaveText("1 file restored to how it was before this message.");
      await expect(banner.getByTestId("restore-files")).toHaveCount(0);
      await banner.locator("[data-restore-toggle]").click();
      await expect(banner.getByTestId("restore-files")).toContainText("hello.txt");

      // Undo puts the file back and the banner says so; it keeps toggling.
      await banner.getByRole("button", { name: "Undo", exact: true }).click();
      await expect(banner.getByTestId("restore-sentence")).toHaveText("Undone: 1 file put back.");
      await expect.poll(() => existsSync(written)).toBe(true);
      await expect(banner.getByRole("button", { name: "Redo", exact: true })).toBeVisible();

      await banner.getByRole("button", { name: "Redo", exact: true }).click();
      await expect(banner.getByTestId("restore-sentence")).toHaveText("1 file restored to how it was before this message.");
      await expect.poll(() => existsSync(written)).toBe(false);
      await expect(banner.getByRole("button", { name: "Undo", exact: true })).toBeVisible();

      // The banner survives a trip to the original session and back: it belongs to the fork.
      const forkId = (await active.getAttribute("data-session-row")) ?? "";
      await sidebar.locator(`li[data-session-row="${originalId}"]`).getByRole("button").first().click();
      await expect(page.getByTestId("restore-banner")).toHaveCount(0);
      await sidebar.locator(`li[data-session-row="${forkId}"]`).getByRole("button").first().click();
      await expect(page.getByTestId("restore-banner")).toBeVisible();

      // Dismissing only hides it.
      await page.getByRole("button", { name: "dismiss restore notice" }).click();
      await expect(page.getByTestId("restore-banner")).toHaveCount(0);
      expect(existsSync(written)).toBe(false);
    } finally {
      await daemon.stop();
      plan.remove();
    }
  });
});

test.describe("flow 4: no git repository", () => {
  test("Rewind to here… is disabled with its tooltip and a click opens nothing; Fork from here is not disabled", async ({ page }) => {
    const plan = writeTwoTurnPlan();
    const daemon = await spawnDaemon({ plan: plan.path, workspace: "plain", methodLog: true });
    try {
      await page.goto(daemonUrl(daemon));
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
      await runTwoTurns(page);
      await expect(page.locator('[data-chat-kind="workspace_snapshotted"]').first()).toHaveAttribute("data-vcs-status", "no_repository");

      const menu = await openMessageMenu(page, SECOND);
      const rewind = menu.getByRole("menuitem", { name: "Rewind to here…" });
      await expect(rewind).toHaveAttribute("aria-disabled", "true");
      await expect(rewind).toHaveAttribute("title", NO_SNAPSHOT_TIP);
      await expect(menu.getByRole("menuitem", { name: "Fork from here" })).not.toHaveAttribute("aria-disabled", "true");

      // A click on a disabled item does nothing: the menu stays, no dialog opens, nothing is sent.
      await rewind.click({ force: true });
      await expect(menu).toBeVisible();
      await expect(page.getByRole("dialog", { name: "Rewind to this message?" })).toHaveCount(0);
      expect(readMethodLog(daemon)).not.toContain("session/fork");
    } finally {
      await daemon.stop();
      plan.remove();
    }
  });
});

test.describe("flow 5: while a turn runs", () => {
  test("every fork and rewind control is disabled with `Wait for the turn to finish`, and they are enabled again when it ends", async ({ page }) => {
    // THE TURN IS HELD STILL on the model's `ask_user` question (`ask-user.spec.ts`'s fixture): it runs
    // for exactly as long as the question is open and nothing arrives meanwhile, so the transcript does
    // not move under the menus. `keep-polling.json` cannot hold a turn: it spins fifty `bash echo` steps in
    // about two seconds and ends in a step-limit failure, and the rows it adds scroll the transcript,
    // which closes an open message menu (`ui/MessageActions.tsx` closes it on any scroll). Driven that
    // way, this flow lost its menu in 15 of 24 runs under load (2026-10-06).
    const daemon = await spawnDaemon({ plan: ASK_USER_PLAN, workspace: "plain" });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submitAndAwaitAccepted(page, ASKING);
      const card = page.getByTestId("question-card");
      await expect(card).toBeVisible();
      await expect(root).toHaveAttribute("data-turn", "running");

      // The header's Fork session.
      const more = await openMore(page);
      const headerFork = more.locator('[data-menu-item="fork"]');
      await expect(headerFork).toHaveAttribute("aria-disabled", "true");
      await expect(headerFork).toHaveAttribute("title", WAIT_TIP);
      await page.keyboard.press("Escape");
      await expect(more).toHaveCount(0);

      // The message's two items.
      const menu = await openMessageMenu(page, ASKING);
      for (const name of ["Fork from here", "Rewind to here…"]) {
        const item = menu.getByRole("menuitem", { name });
        await expect(item).toHaveAttribute("aria-disabled", "true");
        await expect(item).toHaveAttribute("title", WAIT_TIP);
      }
      await page.keyboard.press("Escape");
      await expect(menu).toHaveCount(0);

      // End the turn by dismissing the question; the controls come back (rewind stays disabled: this
      // directory is not a repository, so there is no snapshot to rewind to).
      await card.getByRole("button", { name: "Skip", exact: true }).click();
      await expect(card).toHaveCount(0);
      await expect(root).toHaveAttribute("data-turn", "idle");
      await expect(page.locator('[data-chat-kind="workspace_snapshotted"]')).toHaveCount(1);

      const idleMore = await openMore(page);
      await expect(idleMore.locator('[data-menu-item="fork"]')).not.toHaveAttribute("aria-disabled", "true");
      await page.keyboard.press("Escape");

      const idleMenu = await openMessageMenu(page, ASKING);
      await expect(idleMenu.getByRole("menuitem", { name: "Fork from here" })).not.toHaveAttribute("aria-disabled", "true");
      const idleRewind = idleMenu.getByRole("menuitem", { name: "Rewind to here…" });
      await expect(idleRewind).toHaveAttribute("aria-disabled", "true");
      await expect(idleRewind).toHaveAttribute("title", NO_SNAPSHOT_TIP);
    } finally {
      await daemon.stop();
    }
  });
});
