// THROWAWAY design-verification spec (coordinator addendum, batch W-UI): drives the real
// scripted-daemon harness through the states the visual-design pass needs to be judged against,
// and saves a PNG per state to `web/test-results/design/` so they can be read back and critiqued
// as pixels, not guessed at. No `expect` assertions of consequence -- these are screenshots, not
// proofs; the 24 pre-existing e2e specs are what proves behavior. Kept in `tests/e2e/` (not
// deleted) since it earns its keep as a fast way to re-capture every state after a future style
// pass, per the addendum's own "or keep it" option.
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const TOOL_CALL_PLAN = join(HERE, "..", "plans", "tool-call.json");
const DATE_APPROVAL_PLAN = join(HERE, "..", "plans", "date-approval.json");
const KEEP_POLLING_PLAN = join(HERE, "..", "plans", "keep-polling.json");

const OUT_DIR = join(HERE, "..", "..", "test-results", "design");

test.describe("design screenshots", () => {
  test("cold load, composer focused", async ({ page, daemon }) => {
    await page.goto(daemonUrl(daemon));
    const root = page.locator("[data-conn]");
    await expect(root).toHaveAttribute("data-conn", "connected");
    await expect(page.getByRole("textbox", { name: "message" })).toBeFocused();
    await page.screenshot({ path: join(OUT_DIR, "01-cold-load.png") });
  });

  test("streamed turn with a resolved tool card", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: TOOL_CALL_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
      const composer = page.getByRole("textbox", { name: "message" });
      await composer.fill("run the command");
      await composer.press("Enter");
      const card = page.locator('[data-tool-name="bash"]');
      await expect(card).toHaveAttribute("data-tool-state", "ok");
      await page.screenshot({ path: join(OUT_DIR, "02-tool-card.png") });
    } finally {
      await daemon.stop();
    }
  });

  test("a running turn -- the ember mark and the Stop button", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: KEEP_POLLING_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
      const composer = page.getByRole("textbox", { name: "message" });
      await composer.fill("keep working forever");
      await composer.press("Enter");
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-turn", "running");
      await expect(page.getByRole("button", { name: /stop/i })).toBeVisible();
      await page.screenshot({ path: join(OUT_DIR, "03-running-turn.png") });
      await page.getByRole("button", { name: /stop/i }).click();
    } finally {
      await daemon.stop();
    }
  });

  test("the approval takeover, including the sanitizer's escape markers", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
      const composer = page.getByRole("textbox", { name: "message" });
      await composer.fill("run the command");
      await composer.press("Enter");
      await expect(page.getByRole("dialog", { name: "approval required" })).toBeVisible();
      await expect(page.locator('[data-approval-role="arguments"]')).toContainText("⟨U+202E⟩");
      await page.screenshot({ path: join(OUT_DIR, "04-approval-takeover.png") });
    } finally {
      await daemon.stop();
    }
  });

  test("the offline connection banner", async ({ page, daemon, context }) => {
    await page.goto(daemonUrl(daemon));
    await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
    await context.setOffline(true);
    await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "offline");
    await page.screenshot({ path: join(OUT_DIR, "05-offline-banner.png") });
    await context.setOffline(false);
  });

  test("the sidebar with 3+ sessions", async ({ page, daemon }) => {
    await page.goto(daemonUrl(daemon));
    await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
    const sidebar = page.getByTestId("sidebar");
    await sidebar.getByRole("button", { name: "new session" }).click();
    await expect(sidebar.locator("li")).toHaveCount(2);
    await sidebar.getByRole("button", { name: "new session" }).click();
    await expect(sidebar.locator("li")).toHaveCount(3);
    await page.screenshot({ path: join(OUT_DIR, "06-sidebar-sessions.png") });
  });

  test("the status popover and the shortcut sheet", async ({ page, daemon }) => {
    await page.goto(daemonUrl(daemon));
    await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
    await page.getByRole("button", { name: "status" }).click();
    await expect(page.getByTestId("status-popover")).toBeVisible();
    await page.screenshot({ path: join(OUT_DIR, "07-status-popover.png") });
    await page.getByRole("button", { name: "close status" }).click();
    await page.getByRole("button", { name: "help" }).click();
    await expect(page.getByTestId("shortcut-sheet")).toBeVisible();
    await page.screenshot({ path: join(OUT_DIR, "08-shortcut-sheet.png") });
  });

  test("the model chip, closed and with its popover open", async ({ page, daemon }) => {
    await page.goto(daemonUrl(daemon));
    await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
    const chip = page.locator("[data-model-chip]");
    await expect(chip).toBeVisible();
    await page.screenshot({ path: join(OUT_DIR, "09-model-chip-closed.png") });
    await chip.click();
    await expect(page.locator("[data-model-menu]")).toBeVisible();
    await page.screenshot({ path: join(OUT_DIR, "10-model-chip-open.png") });
  });

  // NOT CAPTURED, with a note (addendum's own allowance: "or skip with a note"): the no-provider
  // / no-workspace honest-empty screens (`ui/EmptyState.tsx` via `runtime/entry.ts`'s
  // `entryNoticeFor`) depend on how the DAEMON itself was started (its own cwd, its own provider
  // discovery), not on anything a `TurnPlan` JSON file can script -- `scripted_daemon`'s two
  // modes both always construct a working provider and are always given a workspace by
  // `tests/harness.ts`. `sessions.spec.ts`'s own header doc already recorded the identical
  // finding for a different EmptyState-adjacent flow (a real "no provider" turn/submit
  // rejection): "neither the binary's flags nor its TurnPlan JSON format has any step that makes
  // ... NoProvidersConfigured." `EmptyState.tsx` itself IS fully styled (this batch's own diff);
  // it renders unconditionally whenever any of the three entry notices or the no-composer notice
  // is non-null, so the same CSS covers all four sentences identically -- there is only one
  // component here to have looked at, and no honest way to force a real daemon into that state
  // from this harness without a Rust change (banned this batch).
  //
  // Still true after the maintainer ruling (2026-08-30, `docs/design/web-client.md` §6.1): the
  // three terminal entry states now render a live composer BESIDE this same notice rather than
  // instead of one (`ui/App.tsx`'s `entryNotice !== null` branch), and a submit attempted there
  // pushes the identical sentence into the transcript as an honest chat item
  // (`runtime/reducer.ts`'s `submit_turn` case) -- but this harness still has no way to get a
  // real `scripted_daemon` into `no_workspace`/`no_provider`/`failed` in the first place, so that
  // whole flow stays proven at layer 1 only (`runtime/reducer.test.ts`'s own
  // "submit_turn in a terminal entry state" describe block), not here.
});
