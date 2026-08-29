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

async function submitAnything(page: import("@playwright/test").Page, text = "run the command"): Promise<void> {
  const composer = page.getByRole("textbox", { name: "message" });
  await expect(composer).toBeVisible();
  await composer.fill(text);
  await composer.press("Enter");
}

/** Strips whitespace (including the real newlines `wrap()`'s hard-split inserts every 100
 * columns, `ARGUMENT_WRAP_WIDTH`) before comparing -- the reassembly property this task's own
 * layer-1 suite proves against `wrap` directly (`approvals.test.ts`'s `nonWhitespace`), restated
 * here because a real wrapped `<pre>` breaks a naive contiguous-substring check across a line
 * a human would still read as one unbroken run of the same character. */
function nonWhitespace(text: string): string {
  return text.replace(/\s+/g, "");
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

      // The arguments, in full: the tail survives, unabridged and un-ellipsised (S7). Checked
      // whitespace-collapsed, since `wrap()` hard-splits a 300-character token onto several
      // real lines at `ARGUMENT_WRAP_WIDTH` -- a human still reads it as one unbroken run.
      const args = page.locator('[data-approval-role="arguments"]');
      await expect
        .poll(async () => nonWhitespace((await args.textContent()) ?? ""))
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
