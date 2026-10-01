// The two composer helpers every spec in this directory had its own private copy of, hoisted
// into one module (2026-09-21, the Playwright triage after concurrent-turns-plan.md Tasks 4-8
// landed). `submit` was already byte-identical in eight files; `submitAndAwaitIdle` existed in
// exactly one (`trace.spec.ts`, added 2026-09-04 after this race cost that file a real failure)
// and is what the rest of them turned out to need too, once every serve-driven daemon started
// threading its turns.
//
// The second half of the file (2026-10-01, ui-mac-native-plan.md T9) is the macOS-native shell's
// navigation: the ⋯ menu, the Bench toggle and the permission dropdown. They replaced the retired
// tablist, the Status/Help/Settings links and the click-to-cycle mode chip, and a spec that needs
// one of them goes through `openMore`/`selectView`/`openPanel`/`openBench`/`chooseMode`, so the
// next shell change is a one-file edit. They locate by role + accessible name and by `data-*`
// hooks, never by class (`ui/Menu.tsx`, `ui/Header.tsx`, `ui/ModeChip.tsx` and `ui/menuModel.ts`
// own the contracts they read).
//
// This is a helper module, not a spec: Playwright's own runner collects `*.spec.ts`, so a file
// named `helpers.ts` beside them is imported, never executed as a test file of its own.
import type { Locator, Page } from "@playwright/test";

import { expect } from "../harness";

/** Fills the composer and presses Enter. Deliberately does NOT await the submission's own
 * outcome: `turn/submit`'s reply is not an observable this spec suite ever waits on directly
 * (see {@link submitAndAwaitIdle} for the reason), and every assertion that follows a `submit`
 * polls DOM/journal-derived state through Playwright's auto-retrying `expect` instead. */
export async function submit(page: import("@playwright/test").Page, text: string): Promise<void> {
  const composer = page.getByRole("textbox", { name: "message" });
  await expect(composer).toBeVisible();
  await composer.fill(text);
  await composer.press("Enter");
}

/** {@link submit} followed by a wait for the turn it starts to actually FINISH -- and never a
 * bare `expect(root).toHaveAttribute("data-turn", "idle")`, because `"idle"` is ALSO
 * `data-turn`'s value immediately BEFORE the submit, so that assertion's own auto-retrying first
 * check can pass on the stale value without the turn having run at all.
 *
 * The race was already real on 2026-09-04 (this helper's original home, `trace.spec.ts`), as a
 * race against React's own commit: `data-turn` derives from `turnIsRunning`
 * (`web/src/runtime/reducer.ts`), which goes true the instant `turn/submit` is DISPATCHED, but
 * the DOM only reflects it once React renders. **concurrent-turns-plan.md Tasks 4-8 widened that
 * window from "one React commit" to "one network round trip plus however long the daemon takes
 * to start the turn"**: `Response::TurnSubmitted` is emitted at ACCEPTANCE now, before the turn
 * runs (docs/design/concurrent-turns.md §2.4), so this client's own slot (`state.turn`) returns
 * to `"idle"` while the turn is still ahead of it, and the only honest "a turn is running"
 * signal left is the `turn_started` JOURNAL event -- which has not arrived yet. `data-turn` is
 * therefore genuinely `"idle"` for a measurable stretch AFTER a submit and BEFORE the turn
 * starts, and a spec that waits only for `"idle"` can sail straight through it.
 *
 * A false-early pass is never cosmetic. The next composer submit lands while the first turn is
 * genuinely still running, and takes one of two wrong paths: `turn/steer` if Steering is served
 * (`reducer.ts`'s `submit_turn`, Branch 2 -- silently folding the NEXT turn's text into THIS
 * turn as inert steering content, on a scripted daemon that pops one `TurnPlan` per
 * `turn/submit` and ignores steered text entirely), or a queued line if it is not. Either way
 * the later turn's own scripted tool calls and approvals never happen.
 *
 * Waiting for `"running"` FIRST closes it: unlike `"idle"`, `"running"` is never the value
 * already sitting in the DOM before this submit, so Playwright's auto-retry cannot pass on stale
 * content -- it has to observe the real transition. Condition-based waiting throughout; no
 * sleep, ever (Constraint 23). */
export async function submitAndAwaitIdle(page: import("@playwright/test").Page, text: string): Promise<void> {
  const root = page.locator("[data-conn]");
  await submit(page, text);
  await expect(root).toHaveAttribute("data-turn", "running", { timeout: 15_000 });
  await expect(root).toHaveAttribute("data-turn", "idle", { timeout: 15_000 });
}

/** {@link submit} followed by a wait for the submission to have been ACCEPTED by the daemon --
 * the precondition for any spec that drives a second ordinary request (a sidebar click, "+ New
 * session", `/model`, a close) while the turn it just started is still running.
 *
 * Added 2026-09-21, the Playwright triage of run 2, where `concurrent-turns.spec.ts`'s two
 * running flows both failed on it. `data-turn="running"` is NOT that precondition and cannot be:
 * it goes true the instant `turn/submit` is DISPATCHED (`runtime/reducer.ts` sets
 * `turn: "running"` optimistically, and `awaitingTurnStart` keeps it true afterwards), which is
 * exactly the window in which `isOrdinarySlotBusy` is also true -- so a spec that waits for
 * `"running"` and then clicks is waiting for the one signal that guarantees the click will be
 * REFUSED ("a request is already in flight — try again once it finishes"). That window is not
 * theoretical and not short: `Server::dispatch_submit_turn` runs `hephaestus_vcs::capture` on the
 * dispatch thread BEFORE it spawns the turn thread and answers, and `web/tests/harness.ts` points
 * a daemon's cwd at `REPO_ROOT` by default, so acceptance waits on a real `git` snapshot of this
 * whole repository.
 *
 * The honest observable is the echo's own reconciliation. `turn/submit`'s reply is emitted at
 * acceptance, immediately after the turn thread is spawned
 * (`dispatch_submit_turn_threaded` step 4), and `UserMessage` is appended BY that turn thread --
 * so it can only reach this client AFTER the reply did, on the one ordered socket both travel.
 * `data-echo="confirmed"` therefore proves the ordinary slot is free again, without this spec
 * ever reading client-internal state. `TurnStarted` is `Agent::run_turn`'s own first act, ahead
 * of `UserMessage`, so it proves the turn is genuinely RUNNING too -- not merely accepted.
 * Condition-based throughout; no sleep, ever (Constraint 23). */
export async function submitAndAwaitAccepted(page: import("@playwright/test").Page, text: string): Promise<void> {
  await submit(page, text);
  const echoRow = page.locator('[data-chat-kind="user"]', { hasText: text }).last();
  await expect(echoRow).toHaveAttribute("data-echo", "confirmed", { timeout: 15_000 });
}

/** The two views of the ⋯ menu's `View` radio group (`ui/menuModel.ts`'s `TraceView`; the page
 * root's `data-view` carries the same word). */
export type ViewName = "transcript" | "trace";

/** The three panels the ⋯ menu opens, named by their `data-menu-item` id ("Keyboard shortcuts"
 * is `shortcuts`). */
export type PanelName = "status" | "shortcuts" | "settings";

/** `[data-mode-option]`'s values: the three arms of the permission dropdown. */
export type ModeName = "ask" | "plan" | "auto";

/** Each panel's own `data-testid`, which is what "the panel is open" means. */
const PANEL_TEST_ID: { readonly [K in PanelName]: string } = {
  status: "status-popover",
  shortcuts: "shortcut-sheet",
  settings: "settings-sheet",
};

/** Opens the header's ⋯ menu and returns it, leaving it open if it already is. */
export async function openMore(page: Page): Promise<Locator> {
  // `exact`: a bare "more" is a case-insensitive substring match.
  const trigger = page.getByRole("button", { name: "more", exact: true });
  const menu = page.getByRole("menu", { name: "more", exact: true });
  if ((await trigger.getAttribute("aria-expanded")) !== "true") {
    await trigger.click();
  }
  await expect(menu).toBeVisible();
  return menu;
}

/** Switches the middle column through the ⋯ menu's View radios, then waits for the root's
 * `data-view` to read `view`. */
export async function selectView(page: Page, view: ViewName): Promise<void> {
  const menu = await openMore(page);
  await menu.locator(`[data-menu-item="view-${view}"]`).click();
  await expect(page.locator("[data-conn]")).toHaveAttribute("data-view", view);
}

/** Opens a shell panel from the ⋯ menu and returns it once visible; its own close button
 * (`close status`, `close shortcuts`, `close settings`) is the way out. */
export async function openPanel(page: Page, panel: PanelName): Promise<Locator> {
  const menu = await openMore(page);
  await menu.locator(`[data-menu-item="${panel}"]`).click();
  const sheet = page.getByTestId(PANEL_TEST_ID[panel]);
  await expect(sheet).toBeVisible();
  return sheet;
}

/** Opens the Bench through the header's "bench" toggle, a no-op if it is already open. */
export async function openBench(page: Page): Promise<void> {
  // The Bench is closed on every cold load and not mounted while closed, so `[data-todo-panel]`
  // and the rest of its contents exist only after this.
  const toggle = page.getByRole("button", { name: "bench", exact: true });
  if ((await toggle.getAttribute("data-bench-toggle")) !== "open") {
    await toggle.click();
  }
  await expect(toggle).toHaveAttribute("data-bench-toggle", "open");
}

/** Picks `mode` from the composer's permission dropdown and waits for the menu to close. */
export async function chooseMode(page: Page, mode: ModeName): Promise<void> {
  // The pick sends `session/setMode` with that target but this does not wait for the daemon's
  // answer: the caller asserts the chip's `data-mode`, which only changes once it has replied.
  await page.locator("[data-mode-chip]").click();
  const menu = page.getByRole("menu", { name: "permission mode", exact: true });
  await expect(menu).toBeVisible();
  await menu.locator(`[data-mode-option="${mode}"]`).click();
  await expect(menu).toHaveCount(0);
}
