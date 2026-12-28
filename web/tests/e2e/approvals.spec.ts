// Task 13's Playwright flows (spec §7.1-§7.5): the composer takeover, driven end to end against
// a real daemon. Every one of these is held still by Constraint 23 mechanism 1: `ChannelApprover`
// blocks the turn inside the gate, so between `approval/request` and the client's answer NOTHING
// can arrive -- there is no race to poll for, only a real state transition to wait on with
// Playwright's own auto-retrying `expect` (Constraint 23 mechanism 3), never a sleep.
//
// ONE EXCEPTION, NAMED (adversarial review B, 2026-10-01): the takeover's single keys are DISARMED
// until the keyboard has been silent for `KEY_ARM_DELAY_MS` (1000 ms; `constants.ts`),
// so every flow below that answers or tests a KEY has to let a real second go by -- time itself is
// what is being waited for, and there is no DOM state to poll (the product decides armed-ness only
// when a key arrives; `ui/` has no timers). `untilKeysArm` does it without a sleep, against the
// page's own clock: a condition on a specced threshold, not a blind wait, which the coordinator
// ruled acceptable under Constraint 23 (docs/plans/ui-mac-native-plan.md, Result). Flows that
// click (the buttons, or Electron's click-through) are never gated and never wait.
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type { Page } from "@playwright/test";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";
import { openMore, openPanel } from "./helpers";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const DATE_APPROVAL_PLAN = join(HERE, "..", "plans", "date-approval.json");
/** Two scripted turns: the first (session A) asks to run `date` and blocks on the approval, the
 * second (session B) is an ordinary quick turn -- `concurrent-turns.spec.ts`'s own fixture. */
const APPROVAL_ISOLATION_PLAN = join(HERE, "..", "plans", "concurrent-approval-isolation.json");

/** How long the page's clock must run, from the moment of the call, before a key can be armed:
 * `constants.ts`'s `KEY_ARM_DELAY_MS` (1000 ms) plus 200 ms of slack for the gap between
 * the caller's last keypress and this call being made.
 *
 * PROVENANCE: the 1000 is Firefox's `security.dialog_enable_delay` default, as the product's own
 * constant cites; the 200 is slack, not a measured value -- a longer wait is always safe, only a
 * shorter one could race the product. */
const KEYS_ARM_WAIT_MS = 1_200;

/** Waits until the takeover's single-key shortcuts are armed, as of the caller's LAST keypress: a
 * quiet second has passed since the card appeared and since any key this test sent.
 *
 * Not a sleep (Constraint 23 bans `waitForTimeout`): the condition is "the page's own clock has
 * advanced past a deadline", and it is the SAME clock the product reads -- `performance.now()` is
 * the time base of `event.timeStamp`, which is what `makeTakeoverKeyHandler` subtracts. So when
 * this returns, the product's own arithmetic says armed; it does not merely say "long enough on a
 * good day". Call it AFTER the last key and BEFORE the next one: every keydown restarts the quiet
 * second (a pure modifier key excepted), which is also why each key below needs its own call. */
async function untilKeysArm(page: Page): Promise<void> {
  const armedBy = await page.evaluate((waitMs) => performance.now() + waitMs, KEYS_ARM_WAIT_MS);
  await page.waitForFunction((deadline) => performance.now() >= deadline, armedBy);
}

/** The decisions this page has SENT, in order, from its captured outgoing frames -- each
 * `approval/respond` is one answer leaving for the daemon. */
function decisionsSent(frames: readonly string[]): string[] {
  const decisions: string[] = [];
  for (const frame of frames) {
    if (frame.includes('"approval/respond"')) {
      const message = JSON.parse(frame) as { readonly params?: { readonly decision?: unknown } };
      decisions.push(String(message.params?.decision));
    }
  }
  return decisions;
}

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

/** The 300-`x` tail `date-approval.json`'s scripted command carries in its trailing comment --
 * present in the arguments block only if nothing truncated it (S7). */
const LONG_TAIL = "x".repeat(300);

/** `date-approval.json`'s own scripted `bash` command opens with FOUR REAL TAB CHARACTERS
 * between `date` and its trailing `#` comment -- the exact shape `wrap()` used to collapse into
 * a single ASCII space (F4's own finding) before it was removed from the render path. Kept here
 * as a real substring (not stripped, not re-derived) so the assertion below (F4 fix) is an
 * EXACT, byte-for-byte containment check rather than the old whitespace-collapsed comparator:
 * it can only pass if every one of the four tabs actually reached the DOM untouched. */
const DATE_COMMAND_TAB_PREFIX = "date\t\t\t\t# ";

async function submitAnything(page: import("@playwright/test").Page, text = "run the command"): Promise<void> {
  const composer = page.getByRole("textbox", { name: "message" });
  await expect(composer).toBeVisible();
  await composer.fill(text);
  await composer.press("Enter");
}

test.describe("flow 3: allow -- the whole bash command reassembles verbatim", () => {
  test("the full command (tail included) is on screen, and the tool genuinely runs once allowed", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submitAnything(page);

      // The takeover replaces the composer entirely -- not merely disables it.
      await expect(root).toHaveAttribute("data-approval", "open");
      const dialog = page.getByRole("dialog", { name: "approval required" });
      await expect(dialog).toBeVisible();
      await expect(page.getByRole("textbox", { name: "message" })).toHaveCount(0);

      // The WHAT, prominent: the tool name.
      await expect(page.locator('[data-approval-role="tool-name"]')).toContainText("bash");

      // The arguments, in full: the tail survives, unabridged and un-ellipsised (S7), AND the
      // leading whitespace survives EXACTLY (F4 fix, adversarial review 2026-08-29) -- the
      // render path no longer calls `wrap()` at all (`ARGUMENT_BLOCK_STYLE`'s CSS does the only
      // wrapping now, with zero rewriting), so both checks below are EXACT, byte-for-byte
      // containment against the real DOM text, never a whitespace-collapsed comparator.
      const args = page.locator('[data-approval-role="arguments"]');
      await expect
        .poll(async () => (await args.textContent()) ?? "")
        .toContain(DATE_COMMAND_TAB_PREFIX); // all FOUR tabs, untouched -- wrap() used to collapse them to one space.
      await expect
        .poll(async () => (await args.textContent()) ?? "")
        .toContain(LONG_TAIL);
      await expect(args).not.toContainText("…");

      // No button is focused by default (Task 13's own ruling).
      const allowOnce = page.getByRole("button", { name: /allow once/ });
      await expect(allowOnce).not.toBeFocused();

      await allowOnce.click();

      // The takeover closes; the composer returns.
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(page.getByRole("textbox", { name: "message" })).toBeVisible();

      // The tool genuinely ran: the card resolves ok.
      const card = page.locator('[data-tool-name="bash"]');
      await expect(card).toHaveAttribute("data-tool-state", "ok");
      await expect(root).toHaveAttribute("data-turn", "idle");
    } finally {
      await daemon.stop();
    }
  });
});

// F2 fix (HIGH, adversarial review 2026-08-29, batch W6): the key×modifier sweep
// (`runtime/approvals.test.ts`'s `decisionForKeyEvent` describe) proves the PURE decision
// function, but nothing previously proved `ApprovalTakeover`'s REAL `document.addEventListener`
// listener actually reads `ctrlKey`/`metaKey`/`altKey` off a genuine `KeyboardEvent` -- a
// mutation hardcoding those three modifiers to `false` inside the handler (this finding's own
// example: `ApprovalTakeover.tsx:119`) survived every layer-1 test AND every existing e2e flow,
// because none of them ever pressed a modified key against a REAL takeover. Ctrl+A/Cmd+A would
// have answered the approval as "allow once" the instant that mutation landed.
//
// Since review B (2026-10-01) the keys are also disarmed for a second after the card appears and
// after every other key, so each press below is made ARMED (`untilKeysArm`): a press made too early
// would be refused for being early, and the modifier check this flow exists to pin would never run
// -- the F2 mutation would pass this test again, vacuously.
test.describe("flow 3b: modifier keys never answer a real takeover (F2)", () => {
  test("Control+a and Meta+a are no-ops against the ARMED takeover; a bare a, after a pause, still answers it", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submitAnything(page);
      await expect(root).toHaveAttribute("data-approval", "open");
      const dialog = page.getByRole("dialog", { name: "approval required" });
      await expect(dialog).toBeVisible();

      // Ctrl+A ("select all" on most platforms) must not be read as "allow once" merely
      // because `event.key` reports the same letter a bare `a` keypress would.
      await untilKeysArm(page);
      await page.keyboard.press("Control+a");
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(dialog).toBeVisible();

      // Cmd+A (macOS "select all") -- the same claim, the other modifier.
      await untilKeysArm(page);
      await page.keyboard.press("Meta+a");
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(dialog).toBeVisible();

      // A bare `a`, no modifiers, after a pause DOES answer it -- proving the listener is genuinely
      // wired up (this test would pass VACUOUSLY if the takeover simply never read ANY key at all).
      await untilKeysArm(page);
      await page.keyboard.press("a");
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(dialog).toHaveCount(0);

      // The tool genuinely ran (allow_once): finish the flow honestly rather than leaving a
      // dangling turn.
      const card = page.locator('[data-tool-name="bash"]');
      await expect(card).toHaveAttribute("data-tool-state", "ok");
      await expect(root).toHaveAttribute("data-turn", "idle");
    } finally {
      await daemon.stop();
    }
  });
});

// Review B, finding 1 (HIGH): a person typing a steer when the approval arrives has the composer
// unmounted under their fingers, focus falls to <body>, and their next keystroke answered the
// approval -- an `A` was "allow always". The unit tests (`ApprovalTakeover.test.ts`) drive the
// handler with fake events; this is the same claim against a REAL `KeyboardEvent` stream, which
// also proves `event.timeStamp` and `performance.now()` really are one clock in the browser.
test.describe("flow 3c: a key typed just before keeps the single keys disarmed (review B)", () => {
  test("`x` then `a` straight after it is refused and the card says why; after a quiet second a bare `a` answers", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN });
    try {
      const sent = captureSentFrames(page);
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submitAnything(page);
      await expect(root).toHaveAttribute("data-approval", "open");
      const dialog = page.getByRole("dialog", { name: "approval required" });
      await expect(dialog).toBeVisible();
      // A freshly mounted card shows the key hints and no explanation: nothing has been refused yet.
      await expect(dialog.locator('[data-approval-role="keys-hint"]')).toHaveCount(0);

      // ARMED first, so the `x` below is the only thing that can disarm the `a` after it.
      await untilKeysArm(page);
      await page.keyboard.press("x");
      await page.keyboard.press("a");

      // Refused: the approval leaves the queue synchronously when it is answered (`answerFront`), so
      // by the time `press` has returned a wrongly accepted `a` would already be gone.
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(dialog).toBeVisible();
      // ...and the card says why, quietly, under the buttons.
      await expect(dialog.locator('[data-approval-role="keys-hint"]')).toHaveText("Keys arm when you stop typing");
      expect(decisionsSent(sent)).toEqual([]);

      await untilKeysArm(page);
      await page.keyboard.press("a");
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(page.locator('[data-tool-name="bash"]')).toHaveAttribute("data-tool-state", "ok");
      expect(decisionsSent(sent)).toEqual(["allow_once"]);
    } finally {
      await daemon.stop();
    }
  });
});

// Review B, finding 5: the safety wiring pinned end to end -- the text-field carve-out
// (`isEditableTarget`, the 2026-10-01 polish pass) against a REAL focused field, with the keys
// ARMED so that the carve-out alone is what stands between the `A` and "allow always". The
// sidebar's search box stays usable during an approval for exactly this reason.
test.describe("flow 3d: typing into a text field never answers a real takeover (review B)", () => {
  test("a capital A typed into the sessions search leaves the approval pending; the button then answers it", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN });
    try {
      const sent = captureSentFrames(page);
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submitAnything(page);
      await expect(root).toHaveAttribute("data-approval", "open");
      const dialog = page.getByRole("dialog", { name: "approval required" });
      await expect(dialog).toBeVisible();

      // Armed first. A click is not a keydown, so focusing the field does not restart the quiet second.
      await untilKeysArm(page);
      const search = page.getByRole("searchbox", { name: "search sessions" });
      await search.click();
      await page.keyboard.press("Shift+A");
      await expect(search).toHaveValue("A");

      // Still pending: the card is still on screen, the root still says open, and no decision left the page.
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(dialog).toBeVisible();
      expect(decisionsSent(sent)).toEqual([]);

      // The button answers it, and the flow proceeds.
      await page.getByRole("button", { name: /allow once/ }).click();
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(page.locator('[data-tool-name="bash"]')).toHaveAttribute("data-tool-state", "ok");
      await expect(root).toHaveAttribute("data-turn", "idle");
      expect(decisionsSent(sent)).toEqual(["allow_once"]);
    } finally {
      await daemon.stop();
    }
  });
});

// Review B, finding 2 (MEDIUM): `App`'s Escape listener sat in the bubble phase, behind the
// takeover's capture-phase one, so an Escape meant for an open panel DENIED the approval and left
// the panel open. The listener is `window`-capture now and stops the event only when it closed
// something -- and yields to an open popover menu, which owns its own Escape. So Escape peels ONE
// layer per press, top first: the ⋯ menu, then the panel behind it, then (nothing else being
// open) the approval itself. The keys are ARMED first -- otherwise the takeover would refuse an
// Escape it saw for being early, and the very bug under test (the takeover seeing it first) would
// hide behind the delay.
test.describe("flow 3e: Escape peels one layer at a time and never denies an approval an overlay was in front of (review B)", () => {
  test("menu, then panel, then the approval: each Escape closes exactly one of them", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN });
    try {
      const sent = captureSentFrames(page);
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submitAnything(page);
      await expect(root).toHaveAttribute("data-approval", "open");
      const dialog = page.getByRole("dialog", { name: "approval required" });
      await expect(dialog).toBeVisible();

      // Three layers over the pending approval: the Status panel, and the ⋯ menu opened on top of it.
      const status = await openPanel(page, "status");
      const menu = await openMore(page);
      await untilKeysArm(page);

      // Escape 1 closes the MENU only: the panel behind it stays, and so does the approval.
      await page.keyboard.press("Escape");
      await expect(menu).toHaveCount(0);
      await expect(status).toBeVisible();
      await expect(root).toHaveAttribute("data-approval", "open");

      // Escape 2 closes the PANEL: it used to deny the approval and leave the panel up.
      await page.keyboard.press("Escape");
      await expect(status).toHaveCount(0);
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(dialog).toBeVisible();
      expect(decisionsSent(sent)).toEqual([]);

      // Escape 3: nothing overlays the card now, so the same key is the takeover's, and denies, as it always has.
      await page.keyboard.press("Escape");
      await expect(root).toHaveAttribute("data-approval", "none");
      const card = page.locator('[data-tool-name="bash"]');
      await expect(card).toHaveAttribute("data-tool-state", "skipped");
      await expect(card).toContainText("denied");
      expect(decisionsSent(sent)).toEqual(["deny"]);
    } finally {
      await daemon.stop();
    }
  });
});

// The same finding, the narrow-window half: below 900px the sessions list is a SHEET whose scrim
// covers the approval card. Escape used to deny the card the human could not even see. It closes
// the sheet now -- after the sheet's own search field has cleared itself, which is the cascade
// `ui/Sidebar.tsx` documents and the shell's capture-phase listener has to leave alone (a filled
// text field inside the overlay owns its Escape). Armed before BOTH Escapes: the first reaches the
// takeover (the shell yields to the field), and a second pressed inside its quiet second would be
// refused for being early, hiding a takeover that wrongly saw it.
test.describe("flow 3e2: in a narrow window Escape clears the sheet's search, then closes the sheet -- never denying the card behind the scrim (review B)", () => {
  test("search text first, the sessions sheet second, the approval not at all", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN });
    try {
      const sent = captureSentFrames(page);
      await page.setViewportSize({ width: 800, height: 720 });
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submitAnything(page);
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(page.getByRole("dialog", { name: "approval required" })).toBeVisible();

      await page.getByRole("button", { name: "show sessions" }).click();
      const sheet = page.getByRole("dialog", { name: "Sessions" });
      await expect(sheet).toBeVisible();
      const search = sheet.getByRole("searchbox", { name: "search sessions" });
      await search.click();
      await search.pressSequentially("x");
      await expect(search).toHaveValue("x");

      // Escape 1: the field has text, so it is the field's -- the query clears, the sheet stays.
      await untilKeysArm(page);
      await page.keyboard.press("Escape");
      await expect(search).toHaveValue("");
      await expect(sheet).toBeVisible();
      await expect(root).toHaveAttribute("data-approval", "open");

      // Escape 2: nothing left to clear, so it is the shell's -- the sheet closes, the approval stays.
      await untilKeysArm(page);
      await page.keyboard.press("Escape");
      await expect(sheet).toHaveCount(0);
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(page.getByRole("dialog", { name: "approval required" })).toBeVisible();
      expect(decisionsSent(sent)).toEqual([]);
    } finally {
      await daemon.stop();
    }
  });
});

// Review B, finding 3 (MEDIUM): Electron's Approve menu sent a/Shift+A/d as keys, which did nothing
// while a text field had focus. It clicks `[data-approval-decision]` now, through `fireClickHook` --
// `document.querySelector(selector).click()`, reproduced verbatim below. The web half of that
// contract: exactly one hook per decision, and a click answers at once, INSIDE the first second
// when a key would have been refused, because a click is deliberate.
test.describe("flow 3f: the decision buttons carry the hook Electron's Approve menu clicks (review B)", () => {
  test("a click-through on [data-approval-decision] answers immediately, with no arming delay", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submitAnything(page);
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(page.getByRole("dialog", { name: "approval required" })).toBeVisible();

      const hooks = await page
        .locator("[data-approval-decision]")
        .evaluateAll((elements) => elements.map((element) => element.getAttribute("data-approval-decision")));
      expect(hooks).toEqual(["allow_once", "allow_always", "deny"]);

      // `electron/src/menu.js`'s `fireClickHook`, with the selector `APPROVAL_DECISION_SELECTORS.deny` holds.
      const clicked = await page.evaluate(() => {
        const element = document.querySelector('[data-approval-decision="deny"]');
        if (element instanceof HTMLElement) {
          element.click();
          return true;
        }
        return false;
      });
      expect(clicked).toBe(true);

      await expect(root).toHaveAttribute("data-approval", "none");
      const card = page.locator('[data-tool-name="bash"]');
      await expect(card).toHaveAttribute("data-tool-state", "skipped");
      await expect(card).toContainText("denied");
      await expect(root).toHaveAttribute("data-turn", "idle");
    } finally {
      await daemon.stop();
    }
  });
});

// Review B, finding 1(b): the composer's draft was its own `useState`, and `App` UNMOUNTS the
// composer for as long as an approval is pending -- so a steer typed before the approval arrived was
// gone when the composer came back. It is `App`'s now (`ui/Composer.tsx`'s `DraftStore`). Typing
// "before the approval arrives" cannot be raced deterministically in one session, so this takes the
// held state `concurrent-turns.spec.ts` already relies on: session A's approval stays pending while
// the human is in session B, and visiting A mounts the takeover over B's composer slot and
// unmounts the composer -- exactly the unmount that used to destroy the text.
test.describe("flow 3g: a draft survives the takeover replacing the composer (review B)", () => {
  test("text typed into session B's composer is still there after a visit to session A's pending approval", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: APPROVAL_ISOLATION_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const sidebar = page.getByTestId("sidebar");
      await expect(sidebar.locator("li")).toHaveCount(1);
      const sessionAId = await sidebar.locator("li").first().getAttribute("data-session-row");

      // Session A: the risky `date` call blocks the turn inside the gate, so the takeover is held.
      await submitAnything(page, "check the date");
      await expect(root).toHaveAttribute("data-approval", "open");

      // Session B: a fresh session with its own composer, and a draft typed into it (not sent).
      await sidebar.getByRole("button", { name: "new session" }).click();
      await expect(sidebar.locator("li")).toHaveCount(2);
      await expect(root).toHaveAttribute("data-approval", "none");
      const composer = page.getByRole("textbox", { name: "message" });
      await expect(composer).toBeVisible();
      const draft = "Actually, do not run that";
      await composer.fill(draft);
      await page.getByRole("button", { name: "Verification checks" }).click();
      const checks = page.getByRole("textbox", { name: "Verification checks" });
      await checks.fill("git diff --check");
      await expect(composer).toHaveValue(draft);

      // Back to session A: its pending approval takes the composer's place -- the composer is GONE.
      await sidebar.locator(`li[data-session-row="${sessionAId}"] button`).first().click();
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(page.getByRole("dialog", { name: "approval required" })).toBeVisible();
      await expect(page.getByRole("textbox", { name: "message" })).toHaveCount(0);

      // Back to session B: the composer returns carrying what was typed before the takeover.
      await sidebar.locator('li[data-session-active="false"] button').first().click();
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(page.getByRole("textbox", { name: "message" })).toHaveValue(draft);
      await expect(checks).toHaveValue("git diff --check");
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("flow 4: deny -- the card resolves ⊘ with the synthetic reason, not silence", () => {
  test("denying closes the takeover and resolves the card as skipped/denied", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");

      await submitAnything(page);
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-approval", "open");

      await page.getByRole("button", { name: /deny/ }).click();

      await expect(root).toHaveAttribute("data-approval", "none");
      const card = page.locator('[data-tool-name="bash"]');
      await expect(card).toHaveAttribute("data-tool-state", "skipped");
      await expect(card).toContainText("denied");
      await expect(root).toHaveAttribute("data-turn", "idle");
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("flow 5: an approval/request against a server that never advertised Approvals", () => {
  // FINDING (recorded here, and in this task's completion report): `scripted_daemon --plan
  // FILE` is `Server::with_controls` UNCONDITIONALLY (`crates/gateway/examples/
  // scripted_daemon.rs`'s own module doc), so it always advertises `v1_with_controls` --
  // there is no way to make a `--plan` daemon skip advertising `Approvals` while still being
  // able to issue a tool call. The only real daemon that advertises `v1_without_loop` is
  // `--echo` mode (`EchoIngredients`, `Server::with_ingredients`) -- which, by the SAME design
  // doc's own reasoning, "never issues a tool call," so it can never legitimately SEND an
  // `approval/request` either. There is no `--plan`-shaped knob and no raw-notification
  // injection hook in `scripted_daemon` today that could make a real process emit
  // `approval/request` while advertising `v1_without_loop` -- manufacturing one would mean
  // adding exactly the kind of test-only backdoor Constraint 26 asks to be raised, not
  // invented. `runtime/reducer.test.ts`'s `an unadvertised approval/request is refused with a
  // banner and never queued` is the REAL, literal proof of this gate (it constructs the
  // capability split directly and asserts the refusal, byte for byte matching
  // `app.rs:970-976`'s own ported test). This flow instead proves the WEAKER, but still real,
  // end-to-end half: against a genuine `v1_without_loop` daemon, ordinary use never produces a
  // takeover, `data-approval` never leaves "none", and no keystroke is ever harvested by one.
  test("an ordinary echo-mode session never shows a takeover; data-approval stays none throughout", async ({ page }) => {
    const daemon = await spawnDaemon({ echo: true });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");
      await expect(root).toHaveAttribute("data-approval", "none");

      await submitAnything(page, "hello");

      // The echo turn completes normally -- no tool call, so no approval could ever arise.
      await expect(root).toHaveAttribute("data-turn", "idle");
      await expect(page.locator('[data-chat-kind="assistant"]').first()).toContainText("done");

      // No takeover ever appeared, and the composer -- the surface a harvested keystroke would
      // have to reach through -- was never replaced.
      await expect(page.getByRole("dialog", { name: "approval required" })).toHaveCount(0);
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(page.getByRole("textbox", { name: "message" })).toBeVisible();
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("flow 12: the sanitizer on the wire", () => {
  test("a scripted tool call carrying U+202E, tabs, and a zero-width joiner renders escapes and the warning line", async ({
    page,
  }) => {
    const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");

      await submitAnything(page);
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-approval", "open");

      // Scoped to the takeover itself: the transcript's OWN tool card (Task 12) renders the
      // SAME escapes for its own summary line while the call is still `running` behind the
      // takeover, which is correct on both surfaces but would make an unscoped locator
      // ambiguous (Playwright's strict mode).
      const dialog = page.getByRole("dialog", { name: "approval required" });
      const args = dialog.locator('[data-approval-role="arguments"]');
      // S1: the RLO/PDF bidi override is escaped as a visible marker, never rendered raw (which
      // would let it visually reverse "rm -rf /" over the rest of the line).
      await expect(args).toContainText("⟨U+202E⟩");
      await expect(args).toContainText("⟨U+202C⟩");
      // S3: the zero-width joiner inside "cu<ZWJ>rl" is escaped too (`strict` has no ZWJ
      // exception -- that exception is `prose`-only, for chat emoji).
      await expect(args).toContainText("⟨U+200D⟩");
      // The escaped-flags warning line renders once for the whole panel, not once per marker.
      await expect(dialog.locator('[data-sanitize-flag="escaped"]')).toBeVisible();

      // Deny, to finish the turn cleanly without depending on `date`'s own exit status against
      // an argument comment this exotic.
      await page.getByRole("button", { name: /deny/ }).click();
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(root).toHaveAttribute("data-turn", "idle");
    } finally {
      await daemon.stop();
    }
  });
});
