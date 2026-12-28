// The T2b brief's Playwright flows (2026-10-06): "Allow always" on a bash approval makes the daemon
// remember a command prefix for this project, and the Settings sheet's "Remembered approvals"
// section lists it and lets the person forget it. Driven end to end against a real daemon whose
// scripted model (`plans/concurrent-approval-isolation.json`'s FIRST turn: one `bash` call to `date`,
// which is off the allowlist and so asks) calls the real `bash` tool -- no new daemon flag and no new
// plan: the scenario is an ordinary plan, and the second scripted turn is never submitted.
//
// THE PIN STORE. A scripted daemon has one only with `--mcp` (`spawnDaemon({ mcp: true })`): that is
// what opens the `PinStore` over `$HEPH_STATE_DIR/mcp/mcp-approvals.json` -- the same file the MCP
// pins and the web hosts live in -- and `QueueIngredients::pins` (`crates/gateway/examples/
// scripted_daemon.rs`) hands that same store to `approval/remembered`, which reads
// `AgentIngredients::pins()` and nothing else. `--mcp` also writes a `.mcp.json` into the daemon's own
// working directory, so `workspace: "plain"` gives it a disposable one (never this checkout). Without
// `--mcp` there is no store: the daemon answers an empty list and an empty path, which is the second
// flow's whole subject.
//
// Held still the way `approvals.spec.ts` is (Constraint 23 mechanism 1): the bash call BLOCKS the turn
// on the person's decision, so between `approval/request` and the click nothing can arrive, and every
// assertion is Playwright's own auto-retrying `expect` against a real state transition, never a sleep.
// The decision is a CLICK on the card's button, which is never gated by the keys' arming delay.
//
// Written and, per the brief, NOT run by the agent that wrote it: the coordinator runs the e2e suite
// once, alone.
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type { Page } from "@playwright/test";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";
import { openPanel, submit } from "./helpers";

const HERE = fileURLToPath(new URL(".", import.meta.url));
/** Two scripted turns; only the first is used here: `bash date`, then "Done -- ran the date command."
 * (`approvals.spec.ts`'s own `APPROVAL_ISOLATION_PLAN`, whose second turn belongs to another flow). */
const DATE_PLAN = join(HERE, "..", "plans", "concurrent-approval-isolation.json");

/** The brief's empty-state sentence, word for word. */
const EMPTY_TEXT = "Nothing is remembered yet. Choose Allow always on an approval and it appears here.";

/** Captures every outgoing WebSocket frame of `page` into the returned array. Registered before the
 * page loads, because the socket opens during `goto`. */
function captureSentFrames(page: Page): string[] {
  const sent: string[] = [];
  page.on("websocket", (ws) => {
    ws.on("framesent", (frame) => {
      if (typeof frame.payload === "string") {
        sent.push(frame.payload);
      }
    });
  });
  return sent;
}

/** How many `approval/remembered` requests with `action` this page has SENT. */
function remembered(frames: readonly string[], action: "list" | "remove"): number {
  let count = 0;
  for (const frame of frames) {
    if (frame.includes('"approval/remembered"')) {
      const message = JSON.parse(frame) as { readonly params?: { readonly action?: unknown } };
      if (message.params?.action === action) {
        count += 1;
      }
    }
  }
  return count;
}

test.describe("remembered approvals: Allow always on a bash approval, then Settings", () => {
  test("the approved command is listed in Settings, and Remove -- two clicks -- makes the daemon forget it", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: DATE_PLAN, mcp: true, workspace: "plain" });
    try {
      const sent = captureSentFrames(page);
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "run the command");

      // The card says what Allow always will remember (brief section 3): the server's summary ends with
      // one sentence naming the prefix, and the card shows it whole.
      await expect(root).toHaveAttribute("data-approval", "open");
      const dialog = page.getByRole("dialog", { name: "approval required" });
      await expect(dialog).toBeVisible();
      await expect(dialog.locator('[data-approval-role="policy"]')).toContainText("approves every later `date` command in this project");

      // Choose Allow always. The tool runs (a remembered approval is still an approval), the card
      // resolves ok and the turn ends -- Settings asks the daemon on the ordinary slot, which is held
      // while a turn runs.
      await page.getByRole("button", { name: /allow always/ }).click();
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(page.locator('[data-tool-name="bash"]')).toHaveAttribute("data-tool-state", "ok");
      await expect(root).toHaveAttribute("data-turn", "idle");

      // Settings: the section is the fourth, directly below MCP servers, and it lists the command.
      const sheet = await openPanel(page, "settings");
      const labels = await sheet.locator("section[aria-label]").evaluateAll((sections) => sections.map((section) => section.getAttribute("aria-label")));
      expect(labels).toEqual(["theme settings", "agent teams settings", "web search settings", "mcp servers settings", "remembered approvals settings"]);

      const section = sheet.getByTestId("remembered-approvals");
      await expect(section).toBeVisible();
      const rows = section.getByTestId("remembered-row");
      await expect(rows).toHaveCount(1);
      const row = rows.first();
      await expect(row).toHaveAttribute("data-remembered-kind", "bash");
      await expect(section.getByTestId("remembered-heading")).toHaveText("Commands");
      // A command is remembered as a prefix, which covers any arguments: the label says so.
      await expect(row.getByTestId("remembered-label")).toHaveText("date …");
      await expect(row.getByTestId("remembered-detail")).toHaveText(/^In this project · remembered (just now|\d+m ago)$/);
      await expect(section.getByTestId("remembered-path")).toContainText("mcp-approvals.json");
      await expect(section.getByTestId("remembered-empty")).toHaveCount(0);
      expect(remembered(sent, "list")).toBeGreaterThanOrEqual(1);

      const remove = section.getByRole("button", { name: "remove date", exact: true });
      const confirm = section.getByRole("button", { name: "confirm remove date", exact: true });
      const cancel = section.getByRole("button", { name: "cancel remove date", exact: true });

      // The first click only ASKS: Remove becomes Confirm and Cancel, the row stays, nothing is sent.
      await remove.click();
      await expect(confirm).toBeVisible();
      await expect(cancel).toBeVisible();
      await expect(remove).toHaveCount(0);
      await expect(rows).toHaveCount(1);
      expect(remembered(sent, "remove")).toBe(0);

      // Cancel backs out: the row is as it was, and still nothing has been sent.
      await cancel.click();
      await expect(remove).toBeVisible();
      await expect(confirm).toHaveCount(0);
      await expect(rows).toHaveCount(1);
      expect(remembered(sent, "remove")).toBe(0);

      // The second click is the removal: the daemon answers with the whole list again, which is empty.
      await remove.click();
      await confirm.click();
      await expect(rows).toHaveCount(0);
      await expect(section.getByTestId("remembered-empty")).toHaveText(EMPTY_TEXT);
      await expect(section.getByTestId("remembered-heading")).toHaveCount(0);
      await expect(section.getByTestId("remembered-notice")).toHaveCount(0);
      expect(remembered(sent, "remove")).toBe(1);
    } finally {
      await daemon.stop();
    }
  });

  test("a daemon with no pin store still shows the section, and says nothing is remembered", async ({ page }) => {
    // The default plan, and no `--mcp`: no store, so `approval/remembered` answers an empty path and an
    // empty list (the daemon-without-a-store case of the brief's wire section). All this flow can
    // cover is the section's presence and its empty state; the listing and the removal are the first
    // flow's.
    const daemon = await spawnDaemon();
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");
      // The entry sequence holds the ordinary slot until the composer is there; Settings asks on it.
      await expect(page.getByRole("textbox", { name: "message" })).toBeVisible();

      const sheet = await openPanel(page, "settings");
      await expect(sheet.getByRole("heading", { name: "Remembered approvals", exact: true })).toBeVisible();
      const section = sheet.getByTestId("remembered-approvals");
      await expect(section).toBeVisible();
      await expect(section).toContainText("What you approved with Allow always. Remove an entry to be asked again.");
      await expect(section.getByTestId("remembered-empty")).toHaveText(EMPTY_TEXT);
      await expect(section.getByTestId("remembered-row")).toHaveCount(0);
      // No store, so no file to name.
      await expect(section.getByTestId("remembered-path")).toHaveCount(0);
      await expect(section.getByTestId("remembered-notice")).toHaveCount(0);
    } finally {
      await daemon.stop();
    }
  });
});
