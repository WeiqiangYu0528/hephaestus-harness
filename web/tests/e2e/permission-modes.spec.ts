// permission-modes-plan.md Task 12's own end-to-end proof (docs/design/permission-modes.md,
// Tasks 4/5/9 already landed): the mode chip end to end, against a REAL `scripted_daemon`
// subprocess with a REAL `SessionStore` -- no daemon-side change needed, and that absence is
// itself the finding this file's header records rather than assumes. `dispatch_set_mode`
// (`crates/server/src/dispatch.rs`) reads and appends through `self.store()` alone (Global
// Constraint 4 of the plan: no IO beyond the append every method already performs), and
// `Request::SetMode` maps to the pre-existing `Capability::Sessions`
// (`crates/protocol/src/request.rs`), served in BOTH `Capabilities::v1_without_loop` and
// `v1_with_controls` -- so `session/setMode` already answers against the default `daemon`
// fixture (`--plan plans/echo.json`, no turn needed) exactly the way `session-delete.spec.ts`'s
// own daemon does for `session/delete`.
//
// Two things this flow does NOT assert, and why:
//
// - **No popover.** The plan's own original text ("click -> popover -> pick `plan`") predates
//   Task 9's actual shape: `ui/ModeChip.tsx`'s own header doc explains that a two-arm enum needs
//   no roster to pick FROM, so the chip is a plain toggle button -- a click (or Enter/Space)
//   asks the reducer's `set_mode` case for the OTHER arm directly.
// - **No denial.** Task 6 -- the server-side `ModePolicy` composed into `dispatch_submit_turn`
//   -- has not landed on this tree. Asserting a `Plan`-mode write is denied right now would
//   either pass for the wrong reason (nothing yet narrows the decision) or fail until Task 6
//   lands. That case is `test.fixme`d below, body written against the real
//   `web/tests/plans/write-file.json` fixture (`diff.spec.ts`'s own plan, reused rather than
//   duplicated) so flipping `test.fixme` to `test` once Task 6/11 land is the only edit needed.
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const WRITE_FILE_PLAN = join(HERE, "..", "plans", "write-file.json");

async function submit(page: import("@playwright/test").Page, text: string): Promise<void> {
  const composer = page.getByRole("textbox", { name: "message" });
  await expect(composer).toBeVisible();
  await composer.fill(text);
  await composer.press("Enter");
}

test.describe("permission modes: the chip toggles a real session/setMode round trip and survives reload", () => {
  test("ask -> plan -> reload keeps plan -> plan -> ask, with a permission_mode_changed row each time", async ({
    page,
    daemon,
  }) => {
    await page.goto(daemonUrl(daemon));
    const root = page.locator("[data-conn]");
    await expect(root).toHaveAttribute("data-conn", "connected");

    // ---- cold load: a freshly created session's own `SessionSummary.mode` is
    // `Some(PermissionMode::Ask)` (`PermissionMode::default()`), so the chip renders immediately
    // -- never `null` (`ModeChip`'s own "mode not loaded yet" case, which would be no chip at
    // all, not a guessed label).
    const chip = page.locator("[data-mode-chip]");
    await expect(chip).toBeVisible();
    await expect(chip).toHaveAttribute("data-mode", "ask");
    await expect(chip).toHaveAttribute("data-mode-pending", "false");
    await expect(chip).toHaveText("ask");

    // No transcript row yet -- a session's mode starts implicit (`PermissionMode::default()`,
    // no `PermissionModeChanged` ever appended), never a synthetic "ask -> ask" row at creation.
    const modeRows = page.locator('[data-chat-kind="permission_mode_changed"]');
    await expect(modeRows).toHaveCount(0);

    // ---- click #1: no turn is running (`isOrdinarySlotBusy` is false), so this is a real,
    // immediate `session/setMode { mode: "plan" }` -- `Response::ModeSet { pending: false }` --
    // never the mid-turn `pending: true` case (that needs Task 6/11's turn-capture wiring, out
    // of this task's scope per the plan's own Global Constraint 17 note).
    await chip.click();
    await expect(chip).toHaveAttribute("data-mode", "plan");
    await expect(chip).toHaveAttribute("data-mode-pending", "false");
    await expect(chip).toHaveText("plan");

    // ---- the journal row: `ui/Transcript.tsx`'s own `permissionModeChangedText`, the exact
    // copy Task 5/8 shipped -- asserted by data attribute AND by the fixed, closed-vocabulary
    // sentence (never scraped/guessed prose, since `from`/`to`/`pending` are all client-authored
    // from a two-arm wire enum, Global Constraint 22).
    await expect(modeRows).toHaveCount(1);
    const firstRow = modeRows.nth(0);
    await expect(firstRow).toBeVisible();
    await expect(firstRow).toHaveAttribute("data-pending", "false");
    await expect(firstRow).toHaveText("permission mode · ask → plan");

    // ---- reload: a full document reload against the SAME URL (same secret -- no daemon
    // restart happened, so `location.hash` is still valid; contrast `reconnect.spec.ts`'s own
    // "about:blank then goto" dance, which exists only to force a fresh navigation past a
    // STALE secret after a restart mints a new one -- not this flow's situation). The entry
    // sequence re-runs from scratch (`initialize -> models/list -> session/list ->
    // session/resume -> stream/subscribe`), and `pickResumeTarget` (`runtime/entry.ts`) picks
    // the SAME session back (the only non-closed one, most-recently-updated by construction --
    // the `setMode` append above just moved its `updated_at`), so the mode comes back from
    // `SessionSummary.mode` on the `session/resume` reply, not from a re-fold of the stream.
    await page.reload();
    await expect(root).toHaveAttribute("data-conn", "connected");
    await expect(chip).toBeVisible();
    await expect(chip).toHaveAttribute("data-mode", "plan");
    await expect(chip).toHaveAttribute("data-mode-pending", "false");

    // The row survives the reload too -- it is a real, logged `JournalEvent`, replayed from
    // `Seq(0)` by the same `stream/subscribe` the entry sequence always issues.
    await expect(page.locator('[data-chat-kind="permission_mode_changed"]')).toHaveCount(1);

    // ---- click #2: toggle back. Same mechanism, opposite direction -- proves the toggle reads
    // the CURRENT mode rather than a hard-coded target.
    await chip.click();
    await expect(chip).toHaveAttribute("data-mode", "ask");
    await expect(chip).toHaveAttribute("data-mode-pending", "false");
    await expect(chip).toHaveText("ask");

    const rowsAfterToggleBack = page.locator('[data-chat-kind="permission_mode_changed"]');
    await expect(rowsAfterToggleBack).toHaveCount(2);
    const secondRow = rowsAfterToggleBack.nth(1);
    await expect(secondRow).toHaveAttribute("data-pending", "false");
    await expect(secondRow).toHaveText("permission mode · plan → ask");
  });
});

// Deferred, per this file's own header doc: `Plan` mode does not yet deny anything on this tree
// -- `ModePolicy` (permission-modes-plan.md Task 6) is not composed into `dispatch_submit_turn`.
// Flip `test.fixme` to `test` once Task 6/11 land; the body below is the real assertion, not a
// placeholder, so no further edit should be needed at that point. Spawns its OWN daemon (the
// shared `daemon` fixture runs `plans/echo.json`, `{"turns": []}`, which has no `write` call to
// score) against `write-file.json` (`diff.spec.ts`'s own fixture, reused rather than duplicated).
test.fixme(
  "a bash/write call is denied once the session is in Plan mode (enabled by Task 6/11)",
  async ({ page }) => {
    const daemon = await spawnDaemon({ plan: WRITE_FILE_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const chip = page.locator("[data-mode-chip]");
      await expect(chip).toHaveAttribute("data-mode", "ask");
      await chip.click();
      await expect(chip).toHaveAttribute("data-mode", "plan");

      // Once `ModePolicy` denies mutating tools in `Plan` mode, this should resolve
      // skipped/denied, mirroring `hooks.spec.ts`'s own denied-call assertions.
      await submit(page, "write the file");

      const card = page.locator('[data-tool-name="write"]');
      await expect(card).toBeVisible();
      await expect(card).toHaveAttribute("data-tool-state", "skipped");
      await expect(card).toContainText("denied");
      await expect(root).toHaveAttribute("data-turn", "idle");
    } finally {
      await daemon.stop();
    }
  },
);
