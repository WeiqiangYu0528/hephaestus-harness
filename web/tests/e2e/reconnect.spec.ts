// Task 16's own flows: reconnect and rehydration, end to end (spec §4.5, §4.6). Every assertion
// targets `data-*`/roles with Playwright's own auto-retrying `expect` (Global Constraint 23
// mechanism 3) -- no test in this file waits out a timer, and offline/online (mechanism 5's
// network-level half; a REAL process death is mechanism 5's other half, exercised in the second
// `describe` below) are REAL wakeups, never a faked disconnect hook.
//
// A FINDING that reshapes this file's second flow, reported rather than silently worked around
// (the standing preamble's own instruction): the task's packet describes "kill the daemon
// mid-turn... restartDaemon()... click Retry" as ONE continuous recovery inside the SAME tab.
// That mechanism cannot actually work against THIS client's own architecture: `auth.rs:89`'s
// `Secret::mint` reads fresh random bytes on every process boot, so a restarted daemon always
// serves a NEW secret, and `main.tsx` reads its tab's secret from `location.hash` exactly once
// at load (Global Constraint 1) -- there is no code path by which an already-open tab could ever
// learn a NEW secret without a fresh navigation. `tests/harness.ts`'s `restartDaemon` carries the
// full account. This file therefore proves the reattachment machinery (resume -> subscribe from
// the cursor, no gap, no duplicate) against a REAL network-level drop that leaves the SAME
// daemon process (and therefore the SAME secret) running -- exactly what a flaky Wi-Fi link or a
// laptop sleep/wake produces -- and proves the restart case's own HONEST failure mode and its
// real recovery (a fresh navigation) in a separate, smaller test.
import { daemonUrl, expect, restartDaemon, spawnDaemon, test } from "../harness";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const KEEP_POLLING_PLAN = join(HERE, "..", "plans", "keep-polling.json");

// BLOCKED ON A RUST GAP, NAMED RATHER THAN WORKED AROUND (2026-09-21, the Playwright triage
// after concurrent-turns-plan.md Tasks 4-8 landed). The flow below is `test.fixme`d with its
// body intact and its assertions unweakened: reconnecting mid-turn cannot work against a real
// daemon today, and that is a server-side refusal, not a client bug.
//
// `Request::ResumeSession` refuses with `-32010 ErrorData::TurnInFlight` whenever the session
// named has a live turn (`crates/server/src/dispatch.rs:3109-3112`,
// `self.turn_in_flight_for(&session)`). A reconnecting tab re-runs the whole entry sequence
// (`web/src/runtime/entry.ts`: `initialize -> models/list -> session/list -> session/resume ->
// stream/subscribe`), so reattaching to the session it was already watching goes through
// exactly that refusal -- and `keep-polling.json`'s turn is still running by construction, which
// is the entire point of this flow. The 2026-09-21 run shows it verbatim in the transcript:
// `✕ session SessionId("1789942853482-000000") already has a turn running`, after which no
// `stream/subscribe` is ever sent, no replay arrives, and `data-seq-high` stays frozen at its
// pre-drop value -- which is the assertion that failed (`toBeGreaterThan(seqHighBefore)`).
//
// The claim this flow makes is spec §4.5's own, and it is the one worth keeping intact: a
// reconnect mid-turn reattaches with no gap and no duplicate. It is also precisely what
// docs/design/concurrent-turns.md's whole pipeline is supposed to make ordinary -- N turns
// running while clients come and go. A `session/resume` that refuses a RUNNING session makes a
// mid-turn reattach structurally impossible, and it blocks a second, unrelated flow for the
// same reason: switching BACK to a still-running session from the sidebar
// (`web/tests/e2e/concurrent-turns.spec.ts`'s own switch-back, also fixme'd, same citation).
// Deciding whether resume should refuse, or should attach to the live turn, is a Rust change
// this batch may not make. See
// `…/scratchpad/concurrent-turns/playwright-triage.md` for the write-up.
test.describe("flow 8: reconnect mid-turn -- no gap, no duplicate", () => {
  test.fixme("the banner, the composer text intact, the in-flight turn resolved honestly, nothing queued, and a clean reattach", async ({
    page,
    context,
  }) => {
    const daemon = await spawnDaemon({ plan: KEEP_POLLING_PLAN });
    try {
      const consoleErrors: string[] = [];
      page.on("console", (m) => {
        if (m.type() === "error") {
          consoleErrors.push(m.text());
        }
      });
      page.on("pageerror", (e) => consoleErrors.push(String(e)));

      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const composer = page.getByRole("textbox", { name: "message" });
      // `keep-polling.json`'s own needle never matches this text, so the scripted provider
      // polls forever (bounded only by `MAX_STEPS_PER_TURN`) -- `turn/submit`'s OWN reply is
      // therefore GUARANTEED still outstanding when the drop happens below, with no race
      // against how fast the local daemon answers (chat.spec.ts's own documented finding about
      // why that race is not provable live).
      await composer.fill("keep working forever");
      await composer.press("Enter");
      await expect(root).toHaveAttribute("data-turn", "running");

      const itemCountBefore = await page.locator('[role="listitem"]').count();
      const seqHighBefore = Number(await root.getAttribute("data-seq-high"));

      // A draft, typed but never sent (spec §4.5 item 3: "the composer's contents survive
      // untouched").
      await composer.fill("a draft in progress when the connection dropped");

      // THE DROP (mechanism 5's network-level half): a real `offline` event, the SAME daemon
      // process and the SAME secret still live underneath it.
      await context.setOffline(true);
      await expect(root).toHaveAttribute("data-conn", "offline");
      await expect(page.getByTestId("connection-banner")).toContainText("offline");
      // The composer's contents survive, byte for byte.
      await expect(composer).toHaveValue("a draft in progress when the connection dropped");
      // The in-flight turn/submit resolves to an honest, rendered notice -- never left
      // spinning, never silently retried. `data-turn` itself is deliberately NOT asserted
      // "idle" here: it reads `turnIsRunning(state)`, the OR of this client's own slot
      // (`state.turn`, which DOES return to idle -- pinned at layer 1,
      // `reducer.test.ts`'s "transport loss" suite) and the event-stream-derived
      // `state.turnRunning`, which `applyTransportLoss` deliberately leaves FROZEN at its last
      // known value (Constraint 10: this client does not know whether the keep-polling turn
      // really stopped server-side, so it does not fabricate a change to that belief either).
      await expect(page.locator('[data-chat-kind="warning"]').last()).toContainText("connection dropped");

      // A submit attempted WHILE disconnected is refused and NOTHING is queued for delivery.
      //
      // A FINDING surfaced wiring this exact assertion, noted rather than silently worked
      // around: `ui/Composer.tsx`'s own `submit()` calls `setText("")` UNCONDITIONALLY the
      // instant `onSubmit` is invoked, with no way to learn whether the reducer actually
      // accepted the line -- so pressing Enter on ANY text clears the composer, refused or not.
      // That component is outside this task's own file list (Task 16 edits
      // `runtime/reducer.ts`/`connection.ts`/`projection/chat.ts`/`ui/ConnectionBanner.tsx`
      // only), so this is reported here rather than patched: the REFUSAL itself is honest (the
      // notice below, and the wire evidence that nothing was sent), but the human's own
      // keystrokes for THIS specific line are not preserved the way a queued line's are. This
      // test therefore uses a THROWAWAY line for the refusal check, deliberately never
      // reusing the earlier "a draft in progress..." text, which was already proven untouched
      // by the DROP ITSELF above (the actual spec §4.5 item 3 claim).
      const sentFrames: string[] = [];
      page.on("websocket", (ws) => {
        ws.on("framesent", (frame) => {
          if (typeof frame.payload === "string") {
            sentFrames.push(frame.payload);
          }
        });
      });
      await composer.fill("this line must never reach the wire");
      await composer.press("Enter");
      await expect(page.locator('[data-chat-kind="notice"]').last()).toContainText("not connected");

      // RECONNECT (mechanism 4: a real wakeup, never a waited-out timer). `context.setOffline
      // (false)` fires the browser's own `online` event, which `runtime/wakeups.ts` forwards to
      // `Supervisor.wake("online")` -- an IMMEDIATE reconnect attempt, not a step on the ladder.
      await context.setOffline(false);
      await expect(root).toHaveAttribute("data-conn", "connected");

      // The refused line never left this tab, before OR after reconnecting.
      expect(sentFrames.some((f) => f.includes("this line must never reach the wire"))).toBe(false);

      // REATTACHMENT: `session/resume` -> `stream/subscribe { from_seq: highestSeqSeen + 1 }`.
      // The item count and `data-seq-high` prove no gap and no duplicate: the keep-polling turn
      // kept running server-side the whole time this tab was offline, so MORE items may have
      // streamed in, but never FEWER, and `data-seq-high` never regresses.
      await expect.poll(() => page.locator('[role="listitem"]').count()).toBeGreaterThanOrEqual(itemCountBefore);
      await expect
        .poll(async () => Number(await root.getAttribute("data-seq-high")))
        .toBeGreaterThanOrEqual(seqHighBefore);
      // The reattach's own replay actually delivered NEW events (proving the reconnect did
      // real work, not merely a status flip): the turn kept polling while offline, so the
      // watermark must have advanced.
      await expect
        .poll(async () => Number(await root.getAttribute("data-seq-high")), { timeout: 10_000 })
        .toBeGreaterThan(seqHighBefore);

      // The composer is live and usable again post-reattach (the earlier refusal cleared its
      // OWN throwaway text per the finding above, but the field itself is fully functional).
      await composer.fill("still works after reconnecting");
      await expect(composer).toHaveValue("still works after reconnecting");

      expect(consoleErrors).toEqual([]);
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("flow 8b (the restart case): a real process death mints a NEW secret -- the honest failure, and the real recovery", () => {
  test("a stale-secret Retry stays cannot_connect forever; a fresh navigation (the real `hephaestus gui` path) recovers cleanly", async ({
    page,
  }) => {
    const daemon = await spawnDaemon({ plan: KEEP_POLLING_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      // A REAL process death (mechanism 5) -- restarted on the SAME recorded port, but with a
      // freshly minted secret (`auth.rs:89`).
      await restartDaemon(daemon);

      // The live socket drops; the supervisor enters backoff. Force an immediate attempt
      // (mechanism 4) rather than waiting out the ladder.
      const retry = page.getByRole("button", { name: "Retry now" });
      await expect(retry).toBeVisible({ timeout: 15_000 });
      await retry.click();

      // The stale secret is refused by the NEW daemon's fence/auth check every time -- a
      // typed, TERMINAL `cannot_connect` (R4: no retry is ever scheduled for it). Clicking
      // Retry again changes nothing, because nothing about the stale secret changed.
      await expect(root).toHaveAttribute("data-conn", "cannot_connect");
      const attemptsAfterFirstRetry = await root.getAttribute("data-attempts");
      await retry.click();
      await expect(root).toHaveAttribute("data-conn", "cannot_connect");
      expect(await root.getAttribute("data-attempts")).toBe(attemptsAfterFirstRetry);

      // THE REAL RECOVERY: a fresh navigation to the URL the daemon's own NEW secret produces
      // (what re-running `hephaestus gui` actually prints) -- never a button inside a tab that
      // can no longer construct a valid URL for itself.
      //
      // A SECOND finding, uncovered wiring this exact assertion: `daemonUrl(daemon)` differs
      // from the URL already loaded ONLY in its fragment (`#k=...`) -- same origin, same path.
      // A same-document fragment navigation does not re-execute `main.tsx` at all (the
      // standard, spec'd browser behavior for a hash-only URL change: it updates
      // `location.hash` and fires `hashchange`, with no document reload), so `page.goto` alone
      // here would silently do NOTHING -- the page would keep running the SAME `Supervisor`
      // instance, still holding the STALE secret it read at first load (Global Constraint 1:
      // the secret is read from `location.hash` exactly ONCE). A real human's "open a new tab"
      // does not have this problem (a brand new tab has no prior document to fail to reload);
      // reproducing the same real navigation in ONE Playwright page needs an intervening
      // navigation to a DIFFERENT document first, which is what forces the next `goto` to be a
      // genuine full load.
      await page.goto("about:blank");
      await page.goto(daemonUrl(daemon));
      await expect(root).toHaveAttribute("data-conn", "connected");
      await expect(root).toHaveAttribute("data-attempts", "0");
    } finally {
      await daemon.stop();
    }
  });
});
