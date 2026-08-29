// Task 13's Playwright flows (spec §7.1-§7.5): the composer takeover, driven end to end against
// a real daemon. Every one of these is held still by Constraint 23 mechanism 1: `ChannelApprover`
// blocks the turn inside the gate, so between `approval/request` and the client's answer NOTHING
// can arrive -- there is no race to poll for, only a real state transition to wait on with
// Playwright's own auto-retrying `expect` (Constraint 23 mechanism 3), never a sleep.
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const DATE_APPROVAL_PLAN = join(HERE, "..", "plans", "date-approval.json");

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
test.describe("flow 3b: modifier keys never answer a real takeover (F2)", () => {
  test("Control+a and Meta+a are no-ops against the mounted takeover; a bare a still answers it", async ({ page }) => {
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
      await page.keyboard.press("Control+a");
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(dialog).toBeVisible();

      // Cmd+A (macOS "select all") -- the same claim, the other modifier.
      await page.keyboard.press("Meta+a");
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(dialog).toBeVisible();

      // A bare `a`, no modifiers, DOES answer it -- proving the listener is genuinely wired up
      // (this test would pass VACUOUSLY if the takeover simply never read ANY key at all).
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
