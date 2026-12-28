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
// THE CONTROL CHANGED, THE CLAIMS DID NOT (2026-10-01, ui-mac-native-plan.md T6/T9). This file's
// first version recorded that there was NO popover: `ui/ModeChip.tsx` was a plain cycle button, a
// fixed cycle needing no roster to pick FROM, so a click (or Enter/Space) asked the reducer's
// `set_mode` case for the NEXT arm directly (`ask -> auto -> plan -> ask` since auto-mode-plan.md
// Task 9). The macOS-native restyle replaced it with a dropdown: `[data-mode-chip]` is now a menu
// trigger (`aria-haspopup="menu"`) that keeps `data-mode`, `data-mode-pending` and `title`, a
// click opens a `menu` named "permission mode" holding one `menuitemradio` per arm
// (`[data-mode-option="ask"|"plan"|"auto"]`, listed ask, plan, auto), and choosing a row sends
// `session/setMode` with THAT target. Nothing is cycled any more. Every flow below therefore
// changes mode through `chooseMode` (`./helpers`) and asserts what it always asserted -- the
// chip's `data-mode`, the `permission_mode_changed` journal row, the daemon-side `Plan` denial,
// Auto's honesty wording -- and the third flow additionally pins the dropdown itself: that
// opening it changes nothing, its row order and checked state, and where Auto's wording now
// lives (the chip's `title` is unchanged; each menu row repeats its mode's sentence as its own
// `title`, and Auto's row also carries the one-line description "sandboxed, no network").
//
// The denial case IS asserted, in the second flow below: Task 6 (the server-side `ModePolicy`
// composed into BOTH `dispatch_submit_turn` paths), Task 7 (child inheritance) and Task 11 (the
// server e2e suite, including the claude-code plan-mode bash regression table) have all now
// landed on this tree, so a `Plan`-mode `write` call is denied for the real reason -- `ModePolicy`
// narrowing the decision -- rather than failing for lack of one. That test was `test.fixme`d
// with its body already written against the real `web/tests/plans/write-file.json` fixture
// (`diff.spec.ts`'s own plan, reused rather than duplicated); it is enabled now (flipped to
// `test`), with its assertions corrected against the shipped `plan_denial` wording and the
// concurrent-turns-plan.md Tasks 4-8 acceptance-time `turn/submit` response (see that test's own
// synchronization note).
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";
import { chooseMode } from "./helpers";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const WRITE_FILE_PLAN = join(HERE, "..", "plans", "write-file.json");

async function submit(page: import("@playwright/test").Page, text: string): Promise<void> {
  const composer = page.getByRole("textbox", { name: "message" });
  await expect(composer).toBeVisible();
  await composer.fill(text);
  await composer.press("Enter");
}

test.describe("permission modes: the dropdown drives a real session/setMode round trip and survives a fresh page load", () => {
  test("ask -> plan -> a fresh load keeps plan -> plan -> ask, with a permission_mode_changed row each time", async ({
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

    // ---- pick #1: no turn is running (`isOrdinarySlotBusy` is false), so choosing Plan from the
    // dropdown is a real, immediate `session/setMode { mode: "plan" }` -- `Response::ModeSet {
    // pending: false }` -- never the mid-turn `pending: true` case (that needs Task 6/11's
    // turn-capture wiring, out of this task's scope per the plan's own Global Constraint 17 note).
    await chooseMode(page, "plan");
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

    // ---- a FRESH LOAD of the URL `hephaestus gui` actually prints, not `page.reload()`.
    //
    // This used to be `await page.reload()`, and that could never have worked: `readSecret()`
    // (`web/src/runtime/secret.ts`) reads `#k=<64 hex>` out of `location.hash` exactly once and
    // then STRIPS it with `history.replaceState` -- Global Constraint 1, spec §2.3, so the
    // secret never reaches the URL bar, a bookmark, browser history or a screen share. By the
    // time this line runs the tab's own URL therefore carries no fragment at all, and reloading
    // it lands on the honest "cannot connect: no session secret in the URL -- run `hephaestus
    // gui`" screen (`main.tsx`), which is exactly what the 2026-09-21 run observed.
    //
    // The CLAIM is unchanged and is not weakened by the mechanism: a session's permission mode
    // survives the client being torn down and rebuilt from nothing. `daemonUrl(daemon)` is the
    // same URL, same daemon, same still-valid per-boot secret -- a full document load, the entry
    // sequence re-running from scratch (`initialize -> models/list -> session/list ->
    // session/resume -> stream/subscribe`), with `pickResumeTarget` (`runtime/entry.ts`) picking
    // the SAME session back (the only non-closed one, most-recently-updated by construction --
    // the `setMode` append above just moved its `updated_at`), so the mode comes back from
    // `SessionSummary.mode` on the `session/resume` reply rather than from a re-fold of the
    // stream. `reconnect.spec.ts`'s own flow 8b reaches for the identical navigation for the
    // identical structural reason (a tab cannot re-learn a secret it has already dropped).
    await page.goto(daemonUrl(daemon));
    await expect(root).toHaveAttribute("data-conn", "connected");
    await expect(chip).toBeVisible();
    await expect(chip).toHaveAttribute("data-mode", "plan");
    await expect(chip).toHaveAttribute("data-mode-pending", "false");

    // The row survives the fresh load too -- it is a real, logged `JournalEvent`, replayed from
    // `Seq(0)` by the same `stream/subscribe` the entry sequence always issues.
    await expect(page.locator('[data-chat-kind="permission_mode_changed"]')).toHaveCount(1);

    // ---- pick #2: back to Ask. Same mechanism, opposite direction -- and the row it logs below
    // reads `plan -> ask`, so its `from` is the mode the fresh load just restored, not a
    // client-side default.
    await chooseMode(page, "ask");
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

// Enabled (permission-modes-plan.md Task 6/7/11 all landed on this tree): `ModePolicy` is
// composed into BOTH `dispatch_submit_turn` paths (`crates/core/src/policy.rs`), so a `write`
// call submitted in `Plan` mode is denied structurally, before any tool executes -- never an
// `Ask` reaching an `Approver` (`ModePolicy::decide`'s `Plan` arm returns `PolicyDecision::Deny
// { reason: plan_denial(&call.name) }` directly for anything in `MUTATING_TOOLS`, `write`
// included; `plan_denial`'s own text, asserted below verbatim rather than by substring only,
// names the mode and says the HUMAN leaves plan mode, not the model). The scripted daemon
// (`crates/gateway/examples/scripted_daemon.rs`) runs the real policy stack -- no daemon-side
// stub -- so this is a REAL end-to-end proof, not a UI-only assertion. Spawns its OWN daemon
// (the shared `daemon` fixture runs `plans/echo.json`, `{"turns": []}`, which has no `write`
// call to score) against `write-file.json` (`diff.spec.ts`'s own fixture, reused rather than
// duplicated).
//
// Synchronization note (concurrent-turns-plan.md Tasks 4-8): every serve-driven daemon now
// threads its turns and answers `Response::TurnSubmitted` at ACCEPTANCE, before the turn has
// run -- `submit()` below never awaits that response itself (it only fills the composer and
// presses Enter), and every assertion after it polls DOM/journal-derived state
// (`data-tool-state`, `data-turn`, the transcript row list) via Playwright's auto-retrying
// `expect`, exactly the discipline `concurrent-turns.spec.ts`'s own `submit` helper and
// `session-delete.spec.ts`'s "off session/delete's own reply, no manual refresh needed" comment
// both follow -- never a raw wait on the `turn/submit` response object.
test("a write call is denied once the session is in Plan mode, with no approval prompt and the mode-change row ahead of it", async ({
  page,
}) => {
  const daemon = await spawnDaemon({ plan: WRITE_FILE_PLAN });
  try {
    await page.goto(daemonUrl(daemon));
    const root = page.locator("[data-conn]");
    await expect(root).toHaveAttribute("data-conn", "connected");

    const chip = page.locator("[data-mode-chip]");
    await expect(chip).toHaveAttribute("data-mode", "ask");
    await chooseMode(page, "plan");
    await expect(chip).toHaveAttribute("data-mode", "plan");
    await expect(chip).toHaveAttribute("data-mode-pending", "false");

    // The journal row lands from the real `session/setMode` round trip, same as the first test
    // in this file -- present before the turn is ever submitted.
    const modeRow = page.locator('[data-chat-kind="permission_mode_changed"]');
    await expect(modeRow).toHaveCount(1);
    await expect(modeRow).toHaveText("permission mode · ask → plan");

    await submit(page, "write the file");

    // `ModePolicy` denies the call structurally -- the card resolves straight to `skipped`,
    // carrying `SyntheticReason::Denied` (`projection/chat.ts`'s `"denied"`) and `plan_denial`'s
    // own message verbatim (`crates/core/src/policy.rs`), never an `ok`/`failed` outcome.
    const card = page.locator('[data-tool-name="write"]');
    await expect(card).toBeVisible();
    await expect(card).toHaveAttribute("data-tool-state", "skipped");
    await expect(card.locator('[data-action-outcome="denied"]')).toHaveText("Blocked");
    await card.getByText("Reason", { exact: true }).click();
    await expect(card).toContainText(
      '"write" is refused: this session is in plan mode, which may not change the world. The human leaves plan mode, not the model.',
    );

    // No approval prompt: `ModePolicy`'s `Plan` arm returns `Deny` directly (never `Ask`), so no
    // `ChannelApprover` wait, no `ApprovalTakeover` mount, and `data-approval` never leaves
    // `"none"` -- the same root attribute `concurrent-turns.spec.ts`'s own approval-isolation
    // flow asserts.
    await expect(root).toHaveAttribute("data-approval", "none");
    await expect(page.getByRole("dialog", { name: "approval required" })).toHaveCount(0);

    // Ordering: the `permission_mode_changed` row precedes the tool card in the transcript --
    // asserted on DOM order the same way `skills.spec.ts`'s own slot-ordering check reads it
    // (`[data-chat-kind]`'s match order, not a shared-parent child index), since both elements
    // carry `data-chat-kind` directly (`ui/Transcript.tsx`'s `permission_mode_changed` case on
    // its own row div, `ui/ToolCard.tsx`'s `data-chat-kind="tool"` on the card itself even
    // though `Transcript.tsx` wraps it in an unmarked `role="listitem"` div).
    const rows = page.locator("[data-chat-kind]");
    const rowMeta = await rows.evaluateAll((nodes) =>
      nodes.map((n) => ({ kind: n.getAttribute("data-chat-kind"), name: n.getAttribute("data-tool-name") })),
    );
    const modeChangedIndex = rowMeta.findIndex((m) => m.kind === "permission_mode_changed");
    const toolIndex = rowMeta.findIndex((m) => m.kind === "tool" && m.name === "write");
    expect(modeChangedIndex).toBeGreaterThanOrEqual(0);
    expect(toolIndex).toBeGreaterThan(modeChangedIndex);

    // The scripted turn still runs to completion around the denial (`write-file.json`'s own
    // second step is unconditional) -- genuinely idle, not merely "no queue".
    await expect(root).toHaveAttribute("data-turn", "idle");
  } finally {
    await daemon.stop();
  }
});

// auto-mode-plan.md Task 9's own "written here, run by the coordinator once per pipeline" line:
// the three arms end to end, plus Auto's exact honesty text. Reuses the shared `daemon` fixture
// (`plans/echo.json`) exactly like this file's first flow -- `session/setMode` needs no turn.
//
// RETITLED 2026-10-01 (ui-mac-native-plan.md T9): this was "the chip cycles ask -> auto -> plan
// -> ask on three clicks". The chip no longer cycles -- a click opens the dropdown, and a pick
// names its own target -- but the loop it walks is unchanged, now as three explicit picks, and
// every `data-mode` value, the return to where it started and Auto's wording are still asserted.
// What moved is WHERE Auto's wording is read: the chip's `title` (`MODE_TITLE`, auto-mode.md
// §8.6) carries it exactly as before, and the dropdown's Auto row now carries it too -- as its
// own `title` (the same sentence, minus the chip's "click to change" hint) and as the visible
// one-line description "sandboxed, no network" (`MODE_BLURB`).
test("the permission dropdown sets ask -> auto -> plan -> ask, and Auto's own tooltip and menu row name no network and the local-history gap", async ({
  page,
  daemon,
}) => {
  await page.goto(daemonUrl(daemon));
  const root = page.locator("[data-conn]");
  await expect(root).toHaveAttribute("data-conn", "connected");

  const chip = page.locator("[data-mode-chip]");
  await expect(chip).toHaveAttribute("data-mode", "ask");

  // ---- the dropdown itself. A click OPENS it and sets nothing (the click used to cycle) ...
  await chip.click();
  const menu = page.getByRole("menu", { name: "permission mode", exact: true });
  await expect(menu).toBeVisible();
  await expect(chip).toHaveAttribute("aria-expanded", "true");
  await expect(chip).toHaveAttribute("data-mode", "ask");

  // ... offers the three arms in READING order -- the safe default first, the widening arm last
  // (`ModeChip.tsx`'s `MODE_MENU_ORDER`), which is deliberately not the old click cycle's order
  // ...
  await expect(menu.getByRole("menuitemradio")).toHaveCount(3);
  const optionOrder = await menu.locator("[data-mode-option]").evaluateAll((rows) => rows.map((row) => row.getAttribute("data-mode-option")));
  expect(optionOrder).toEqual(["ask", "plan", "auto"]);

  // ... and checks exactly the mode in force.
  await expect(menu.locator('[data-mode-option="ask"]')).toHaveAttribute("aria-checked", "true");
  await expect(menu.locator('[data-mode-option="plan"]')).toHaveAttribute("aria-checked", "false");
  await expect(menu.locator('[data-mode-option="auto"]')).toHaveAttribute("aria-checked", "false");

  // Auto's own row states what Auto is, on the row, before anyone picks it: the sandbox summary,
  // the one honesty statement this spec repeats at every surface that describes Auto, and the
  // short description printed under its name.
  const autoRow = menu.locator('[data-mode-option="auto"]');
  await expect(autoRow).toHaveAttribute("title", /no network/);
  await expect(autoRow).toHaveAttribute("title", /Pushed work is safe; local history is not protected/);
  await expect(autoRow).toContainText("sandboxed, no network");

  // Escape dismisses the menu without choosing anything.
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(chip).toHaveAttribute("data-mode", "ask");

  // ---- pick #1: ask -> auto.
  await chooseMode(page, "auto");
  await expect(chip).toHaveAttribute("data-mode", "auto");
  await expect(chip).toHaveText("auto");

  // The Auto tooltip on the chip itself (`ModeChip.tsx`'s `MODE_TITLE`, auto-mode.md §8.6): the
  // sandbox summary and the one honesty statement this spec repeats at every surface that
  // describes Auto.
  await expect(chip).toHaveAttribute("title", /no network/);
  await expect(chip).toHaveAttribute("title", /Pushed work is safe; local history is not protected/);

  // pick #2: auto -> plan.
  await chooseMode(page, "plan");
  await expect(chip).toHaveAttribute("data-mode", "plan");
  await expect(chip).toHaveText("plan");

  // pick #3: plan -> ask, closing the loop.
  await chooseMode(page, "ask");
  await expect(chip).toHaveAttribute("data-mode", "ask");
  await expect(chip).toHaveText("ask");
});
