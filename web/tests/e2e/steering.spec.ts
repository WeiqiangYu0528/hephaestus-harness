// Task 14's Playwright flows (spec §6.3, §8.2), both driven by Constraint 23 mechanism 2: a
// `keep_polling` scripted provider improvises another `ToolUse` step (an always-allowlisted
// `bash echo`, never stealing an approval a plan test may have pending) until a needle appears
// in the model context or a control lands -- `MAX_STEPS_PER_TURN = 50` bounds it, so a frame
// that never lands fails loudly instead of hanging. No test in this file waits out a timer;
// every assertion targets `data-*`/roles with Playwright's own auto-retrying `expect`.
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";
import { submit, submitAndAwaitIdle } from "./helpers";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const KEEP_POLLING_PLAN = join(HERE, "..", "plans", "keep-polling.json");
/** Must match `plans/keep-polling.json`'s own `end_when_context_mentions` exactly -- the
 * scripted provider ends the turn the moment this text appears anywhere in the model context,
 * which only happens once a drained `turn/steer` (or an ordinary submit) puts it there. */
const STEER_NEEDLE = "STEER-NEEDLE-7f3a2b";

test.describe("flow 6: interrupt", () => {
  test("Stop ends the turn as Aborted; the composer is live again", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: KEEP_POLLING_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const composer = page.getByRole("textbox", { name: "message" });
      await composer.fill("keep working forever");
      await composer.press("Enter");
      await expect(root).toHaveAttribute("data-turn", "running");

      // Steering IS served (`--plan` mode is `Server::with_controls`) -- the Stop button
      // renders, and typing stays live while the turn runs (spec §8.2).
      const stop = page.getByRole("button", { name: /stop/i });
      await expect(stop).toBeVisible();
      await expect(composer).toBeEditable();

      await stop.click();

      // `ControlEvent::Interrupt` ends the turn as `TurnEndReason::Aborted`, NEVER
      // `Interrupted` (`crates/core/src/controls.rs`'s own doc: `Interrupted` is
      // crash-recovery-only) -- rendered with its own distinct wording, "Stopped"
      // (`runtime/reducer.ts`'s `turnNoteText`), never sharing text with `Interrupted`.
      await expect(root).toHaveAttribute("data-turn", "idle");
      const turnNote = page.locator('[data-chat-kind="turn_note"]').last();
      await expect(turnNote).toContainText("Stopped");
      await expect(turnNote).toHaveAttribute("data-turn-end-reason", "aborted");
      await expect(root).toHaveAttribute("data-session-status", "ready");
      await expect(page.locator('[data-chat-kind="turn_note"]')).toHaveCount(1);
      await expect(page.getByText(/interrupting…|next step boundary|Stopping…/)).toHaveCount(0);
      await expect(page.locator('[data-chat-kind="streaming"]')).toHaveCount(0);

      // The composer is live again -- unaffected, still the same element, still accepting text.
      await expect(composer).toBeVisible();
      await expect(composer).toBeEditable();
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("flow 7: steer mid-turn", () => {
  test("one confirmed user item, no duplicate, and the steered text reaches the model context", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: KEEP_POLLING_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const composer = page.getByRole("textbox", { name: "message" });
      await composer.fill("start the turn");
      await composer.press("Enter");
      await expect(root).toHaveAttribute("data-turn", "running");

      // Enter mid-turn with Steering served sends turn/steer on the CONTROL path (off the
      // slot) -- the composer stays live and accepts a second line while the first turn runs.
      await composer.fill(STEER_NEEDLE);
      await composer.press("Enter");

      // The pending echo appears immediately (spec §5.6 (v2)'s local echo) and reconciles to
      // "confirmed" once the server's own drained `UserMessage { origin: Steer }` lands --
      // never a SECOND row for the same text.
      const steerRow = page.locator('[data-chat-kind="user"]', { hasText: STEER_NEEDLE });
      await expect(steerRow).toHaveCount(1);
      await expect(steerRow).toHaveAttribute("data-echo", "confirmed");

      // The steered text reached the model context: the scripted provider's own
      // `end_when_context_mentions` needle matched it and ended the turn normally.
      await expect(root).toHaveAttribute("data-turn", "idle");

      // Still exactly one row for the steered text -- the turn's own completion must not have
      // duplicated it.
      await expect(steerRow).toHaveCount(1);
    } finally {
      await daemon.stop();
    }
  });
});

// F6 fix (MEDIUM, adversarial review 2026-08-29, batch W6): `ui/App.tsx`'s Stop-button gate
// (`canStopButton` -- `runtime/reducer.ts`, extracted from this task's own review finding) was
// pinned by NOTHING: every steering e2e flow above runs `--plan` (`Server::with_controls`,
// ALWAYS `v1_with_controls`), so the `steeringServed` half of the gate was never once false in
// any covering test -- a mutation deleting it, or hardcoding it `true`, survived every existing
// test (confirmed by hand against `canStopButton` in `reducer.test.ts`, then reverted). The
// ONLY real daemon mode that advertises `v1_without_loop` (Steering unserved) is `--echo`
// (`tests/harness.ts`'s own doc on `spawnDaemon`'s `echo` option).
//
// TIMING NOTE (this repo's own documented finding, `tests/e2e/chat.spec.ts`'s header doc,
// restated here): a trivial one-step turn against this local daemon completes in low
// single-digit milliseconds -- faster than a second Playwright/CDP round trip can reliably
// observe `data-turn="running"` as a stable, catchable state. The assertions below are written
// to need NONE of that timing: `canStopButton` is `turnIsRunning(state) && steeringServed(...)`,
// and `steeringServed` is `false` UNCONDITIONALLY for an echo-mode connection, independent of
// whether `turn` happens to be "running" or has already settled back to "idle" by the time an
// assertion runs -- so "no Stop button, ever" is a real, non-racy invariant to check at any
// point in the flow, not a race won by luck. The `turn/interrupt`/`turn/steer` wire-capture
// checks below are the same kind of proof, one level stronger: they hold across the WHOLE test,
// regardless of exactly when Escape lands relative to the turn's own lifecycle.
test.describe("flow: Steering unserved -- no Stop button, Esc never interrupts, queuing stays honest (F6)", () => {
  test("against an echo-mode daemon (v1_without_loop): no Stop button ever, and no control frame is ever sent", async ({
    page,
  }) => {
    const daemon = await spawnDaemon({ echo: true });
    try {
      // Every outgoing WebSocket frame, captured for the whole test -- the strongest possible
      // proof that neither `turn/interrupt` nor `turn/steer` EVER reaches the wire, regardless
      // of exactly when Escape or a second Enter lands relative to the turn's own lifecycle
      // (this file's own header doc: `chat.spec.ts`'s documented timing finding applies here
      // too, and this is how the earlier tests in THIS file already handle it).
      const sentFrames: string[] = [];
      page.on("websocket", (ws) => {
        ws.on("framesent", (frame) => {
          if (typeof frame.payload === "string") {
            sentFrames.push(frame.payload);
          }
        });
      });

      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const composer = page.getByRole("textbox", { name: "message" });
      // `submitAndAwaitIdle`, not a bare fill+Enter: this flow's own second submit below depends
      // on the FIRST turn having actually ended (see that submit's own comment), and only the
      // running->idle transition proves that now (`./helpers`'s own doc).
      await submitAndAwaitIdle(page, "hello");

      // NO Stop button at any point -- a non-racy invariant (see this describe block's own
      // header doc): `canStopButton` is `false` unconditionally here, whether `turn` is
      // "running" or has already settled to "idle" by the time this assertion runs.
      await expect(page.getByRole("button", { name: /stop/i })).toHaveCount(0);

      // Escape reaches the composer regardless of the turn's exact state at the moment it is
      // pressed, and produces no interrupt -- proven at the WIRE level, not by trying to catch
      // the turn mid-flight.
      await composer.press("Escape");

      await expect(page.locator('[data-chat-kind="assistant"]').first()).toContainText("done");

      // Still no Stop button, now that the turn has settled either way.
      await expect(page.getByRole("button", { name: /stop/i })).toHaveCount(0);

      // A second message, sent once the first turn has genuinely ENDED, completes as an ordinary
      // submit -- confirmed exactly once, never duplicated, and the composer never became
      // un-editable while a turn ran (spec §8.2: "typing is always allowed").
      //
      // "Genuinely ended" is now a claim this flow has to establish rather than assume, which is
      // why the bare `data-turn="idle"` wait above is no longer what this submit stands on.
      // `turn/submit` answers at ACCEPTANCE since concurrent-turns-plan.md Task 6
      // (docs/design/concurrent-turns.md §2.4), so `data-turn` reads "idle" both before the turn
      // starts and after it ends -- and the assistant row and the terminal `turn_ended` are the
      // two facts that actually separate those. The assistant "done" row above is the first;
      // waiting for the running->idle transition through the shared `submitAndAwaitIdle` on the
      // FIRST submit is the second, so by the time this one is typed there is provably no turn
      // in flight for it to be queued behind. Without it this submit landed mid-turn, was
      // queued rather than sent, and its echo sat `"pending"` forever -- the exact failure this
      // file hit on 2026-09-21.
      await expect(composer).toBeEditable();
      await submit(page, "second message");
      const secondRow = page.locator('[data-chat-kind="user"]', { hasText: "second message" });
      await expect(secondRow).toHaveCount(1);
      await expect(secondRow).toHaveAttribute("data-echo", "confirmed");
      await expect(root).toHaveAttribute("data-turn", "idle");

      // THE WIRE-LEVEL PROOF (Constraint 2's outbound half): across this ENTIRE flow --
      // Escape pressed, two turns submitted and completed -- neither control method this
      // capability split does not serve was EVER written to the wire.
      expect(sentFrames.some((f) => f.includes('"turn/interrupt"'))).toBe(false);
      expect(sentFrames.some((f) => f.includes('"turn/steer"'))).toBe(false);
    } finally {
      await daemon.stop();
    }
  });
});

// F7 fix (LOW-MEDIUM, adversarial review 2026-08-29, batch W6): M21 (a mutation that binds
// Cmd/Ctrl+Enter to submit, turning it into an accidental chord) survived every existing test --
// nothing previously pressed a MODIFIED Enter against a real composer. Task 13's own ruling
// (`ui/Composer.tsx`'s header doc, restated in `ui/ApprovalTakeover.tsx`'s too) is that
// `⌘/Ctrl+Enter` stays DELIBERATELY UNBOUND, specifically so the approval takeover (and this
// composer) cannot be answered or submitted by a chord -- `handleKeyDown`'s own comment: the
// default browser behaviour for a modified Enter that matches no branch is the SAME newline a
// plain Enter would insert if the handler did nothing, which is what this test proves actually
// happens, live, rather than merely reading the source and trusting the comment.
//
// The keyboard-OWNERSHIP-ORDER half of the review's own note ("the overlay-ordering half waits
// for T15") is NOT covered here either: `ui/ApprovalTakeover.test.ts`'s own comment records the
// same deferral for the takeover's side of that ordering, and neither an overlay nor a model
// picker exists in this client yet (Task 15's scope) for a composer-vs-overlay race to even be
// constructible today.
test.describe("flow: Cmd/Ctrl+Enter stays unbound in the composer (F7)", () => {
  test("Meta+Enter and Control+Enter do not submit; the draft and the turn are both untouched", async ({ page }) => {
    const daemon = await spawnDaemon({ echo: true });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const composer = page.getByRole("textbox", { name: "message" });
      await composer.fill("first line");
      await composer.press("Meta+Enter");

      // No submit happened: the turn never starts, the draft is UNTOUCHED (never cleared the
      // way a real submit clears it), and no chat item appeared -- this app's own contract for
      // a modified Enter it does not intercept. (Whether the BROWSER also inserts a literal
      // newline for a Cmd-held Enter is a platform/OS detail outside this app's control --
      // observed empirically to vary, which is exactly why this assertion targets what the
      // APP does, not what the OS's key-to-character mapping happens to do.)
      await expect(root).toHaveAttribute("data-turn", "idle");
      await expect(composer).toHaveValue(/^first line\n*$/);
      await expect(page.locator('[data-chat-kind="user"]')).toHaveCount(0);

      // Control+Enter -- the same claim, the other platform's modifier.
      await composer.press("Control+Enter");
      await expect(root).toHaveAttribute("data-turn", "idle");
      await expect(composer).toHaveValue(/^first line\n*$/);
      await expect(page.locator('[data-chat-kind="user"]')).toHaveCount(0);

      // A bare Enter, no modifiers, DOES submit -- proving the composer is genuinely wired up
      // (this test would pass VACUOUSLY if Enter submitted nothing at all).
      await composer.press("Enter");
      await expect(page.locator('[data-chat-kind="user"]')).toHaveCount(1);
      await expect(root).toHaveAttribute("data-turn", "idle");
    } finally {
      await daemon.stop();
    }
  });
});

// F9 fix (design, adversarial review 2026-08-29, batch W6): the actual multi-CLIENT scenario --
// two browser contexts subscribed to the SAME session, one starts a turn, the other is a
// bystander. `runtime/reducer.test.ts`'s own suite already pins the underlying mechanism with
// canned journal frames (no wire, no timing at all -- the REQUIRED fallback per this finding's
// own note, "otherwise pin at layer 1... and record the e2e as future work"). This is the ONE
// live attempt at the real thing, driven entirely by Constraint 23's own mechanisms (no sleep):
// `keep-polling.json`'s scripted provider runs until steered or interrupted, so there is no
// race to catch a fast-completing turn here the way `chat.spec.ts`'s/this file's OWN earlier
// tests had to work around for a single-step echo turn.
test.describe("flow: a second browser context observes another client's turn (F9)", () => {
  test("a bystander tab shows the turn running, offers Stop, and its Stop ends the OTHER tab's turn too", async ({
    page,
    browser,
  }) => {
    const daemon = await spawnDaemon({ plan: KEEP_POLLING_PLAN });
    const context2 = await browser.newContext();
    try {
      const page2 = await context2.newPage();
      await page.goto(daemonUrl(daemon));
      await page2.goto(daemonUrl(daemon));

      const root1 = page.locator("[data-conn]");
      const root2 = page2.locator("[data-conn]");
      await expect(root1).toHaveAttribute("data-conn", "connected");
      await expect(root2).toHaveAttribute("data-conn", "connected");

      // Tab 1 starts a turn that runs until steered or interrupted.
      const composer1 = page.getByRole("textbox", { name: "message" });
      await composer1.fill("keep working forever");
      await composer1.press("Enter");
      await expect(root1).toHaveAttribute("data-turn", "running");

      // TAB 2 -- a bystander that sent nothing itself -- correctly shows the turn running too,
      // via the event stream's own TurnStarted (F9's whole point), and offers a Stop button
      // for a turn IT never started (Steering is served in `--plan` mode).
      await expect(root2).toHaveAttribute("data-turn", "running");
      const stop2 = page2.getByRole("button", { name: /stop/i });
      await expect(stop2).toBeVisible();

      // Tab 2's Stop interrupts the turn -- ending it for BOTH tabs, since it is the same
      // session's one running turn regardless of which connection asked to stop it.
      await stop2.click();

      await expect(root2).toHaveAttribute("data-turn", "idle");
      await expect(root1).toHaveAttribute("data-turn", "idle");
      const turnNote1 = page.locator('[data-chat-kind="turn_note"]').last();
      await expect(turnNote1).toContainText("Stopped");
    } finally {
      await context2.close();
      await daemon.stop();
    }
  });
});
