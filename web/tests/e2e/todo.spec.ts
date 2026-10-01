// todo-plan.md Task 8's own Playwright flow: the todo tool end to end, against a REAL
// `scripted_daemon` subprocess (Global Constraint 23: no code path here is scripted or mocked
// beyond the model itself). Mirrors `diff.spec.ts`'s and `compaction.spec.ts`'s own shape (both
// files' header docs name themselves as this task's precedent).
//
// THREE SEPARATE `turn/submit`s, not three tool calls inside one turn -- deliberately, and
// `crates/gateway/examples/scripted_daemon.rs`'s own header doc records why: each call needs a
// real `turn/submit` round trip to give Playwright a boundary to assert the panel's state (and
// the method log) against, rather than racing three step-boundary events a fast, local,
// in-process daemon could otherwise emit back to back with nothing to poll between them.
//
// THE WIRE-SIDE ASSERTION -- the one this flow exists to prove -- is that reading the todo list
// costs NO request at all: todo.md §6.1 adds no protocol method (there is nothing to fetch, the
// mirror event rides `stream/event`, which every session subscribes to already), so after each
// of the three turns, the daemon's `--method-log` (read back via the SAME `readMethodLog`
// mechanism `diff.spec.ts`/`compaction.spec.ts`/`coverage.spec.ts` already use, which is what
// makes this a statement about frames, not about React state) must contain nothing beyond the
// ordinary entry sequence plus `turn/submit` -- no `todo/list`, no `log/events`, nothing. This
// assertion was deliberately INVERTED once during this task's own development
// (`expect(offenders).not.toEqual([])` in place of `expect(offenders).toEqual([])`), confirmed to
// FAIL against this exact fixture (offenders really is `[]`, so demanding it be non-empty
// fails), then restored -- the failure output is pasted in this task's own completion report,
// not committed here.
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, readMethodLog, spawnDaemon, test } from "../harness";
import { openBench, submitAndAwaitIdle } from "./helpers";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const TODO_TURNS_PLAN = join(HERE, "..", "plans", "todo-turns.json");

// THE PANEL LIVES IN THE BENCH NOW (2026-10-01, ui-mac-native-plan.md T3/T7/T9). `TodoPanel` used
// to sit in an always-visible right-hand column; it is the Bench's "Plan" section, and the Bench
// is CLOSED on every cold load and not mounted at all while closed, so `[data-todo-panel]` does not
// exist until the header's "bench" button opens it. This flow opens it once, after the first
// turn, through `openBench` (`./helpers`) and leaves it open for the other two. That adds a
// second claim to the wire-side assertion below at no cost: opening the Bench is a pure client
// action, so `assertNoUnexpectedMethod` running after `openBench` also proves it put nothing on
// the wire. The auto-hide assertion at the end is only meaningful with the Bench still open --
// otherwise "no panel" would be true for the wrong reason -- so that is asserted first.

/** Every method the ordinary entry sequence plus a `turn/submit` round trip may legitimately put
 * on the wire (`runtime/entry.ts`'s own sequence, `web/src/runtime/methods.ts`'s own doc for
 * `SLOT_BOUND`'s entry-sequence members): `initialize` (the handshake), `models/list` +
 * `session/list` + `session/create` + `stream/subscribe` (cold-load entry), and `turn/submit`
 * itself, repeated once per submitted turn. Nothing else -- todo.md §6.1's whole claim is that
 * there is nothing else FOR this feature to add. */
const ALLOWED_METHODS = new Set(["initialize", "models/list", "session/list", "session/create", "stream/subscribe", "turn/submit"]);

/** The one wire-side check this file exists to run, called after every turn: every method the
 * daemon has received SO FAR is in {@link ALLOWED_METHODS} -- i.e. nothing resembling a fetch of
 * the todo list (there is no such method to fetch) ever went out. */
function assertNoUnexpectedMethod(daemon: Parameters<typeof readMethodLog>[0]): void {
  const logged = readMethodLog(daemon);
  const offenders = logged.filter((method) => !ALLOWED_METHODS.has(method));
  expect(offenders).toEqual([]);
}

// `submit` used to live here. Every one of this file's three submits now goes through the SHARED
// `submitAndAwaitIdle` instead (`./helpers`, 2026-09-21): `turn/submit` answers at ACCEPTANCE
// since concurrent-turns-plan.md Task 6 (docs/design/concurrent-turns.md §2.4), so `data-turn`
// is genuinely "idle" for a stretch AFTER a submit and BEFORE the turn starts -- and a bare wait
// for "idle" sailed straight through it. That is exactly how this file failed: turn 2's own
// submit landed while turn 1 was still running, so the second `todo` call was never scripted at
// all and `[data-tool-name="todo"]` never had a second element to find.

test.describe("todo: the tool card, the panel, and the no-request wire proof (Task 8)", () => {
  test("three sequential todo calls populate, update, then auto-hide the Bench's plan panel, with no request ever made", async ({
    page,
  }) => {
    const daemon = await spawnDaemon({ plan: TODO_TURNS_PLAN, methodLog: true });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      // --- Call 1: three pending items -----------------------------------------------------
      await submitAndAwaitIdle(page, "please make a plan");

      // The tool card resolves -- a REAL `todo` call, not a stand-in.
      const firstCard = page.locator('[data-tool-name="todo"]').first();
      await expect(firstCard).toHaveAttribute("data-tool-state", "ok");
      await expect(root).toHaveAttribute("data-turn", "idle");

      // THE PANEL: drawn from the mirror event alone (`TodoPanel.tsx`, `data-todo-panel`) -- in
      // the Bench, which starts closed (this file's own note above), so open it first.
      await openBench(page);
      const panel = page.locator("[data-todo-panel]");
      await expect(panel).toBeVisible();
      const rows = panel.locator("[data-todo-status]");
      await expect(rows).toHaveCount(3);
      await expect(rows.nth(0)).toHaveAttribute("data-todo-status", "pending");
      await expect(rows.nth(1)).toHaveAttribute("data-todo-status", "pending");
      await expect(rows.nth(2)).toHaveAttribute("data-todo-status", "pending");
      await expect(panel).toContainText("0 of 3 done");

      // THE WIRE-SIDE ASSERTION: no request beyond the ordinary entry sequence + turn/submit --
      // which now includes the Bench having just been opened.
      assertNoUnexpectedMethod(daemon);

      // --- Call 2: the first item marked completed ------------------------------------------
      await submitAndAwaitIdle(page, "mark the first item done");

      const secondCard = page.locator('[data-tool-name="todo"]').nth(1);
      await expect(secondCard).toHaveAttribute("data-tool-state", "ok");
      await expect(root).toHaveAttribute("data-turn", "idle");

      await expect(rows).toHaveCount(3);
      await expect(rows.nth(0)).toHaveAttribute("data-todo-status", "completed");
      await expect(rows.nth(1)).toHaveAttribute("data-todo-status", "pending");
      await expect(rows.nth(2)).toHaveAttribute("data-todo-status", "pending");
      await expect(panel).toContainText("1 of 3 done");

      // Still no request -- the mirror-image check re-run after the second call.
      assertNoUnexpectedMethod(daemon);

      // --- Call 3: an empty list auto-hides the panel ----------------------------------------
      await submitAndAwaitIdle(page, "clear the plan");

      const thirdCard = page.locator('[data-tool-name="todo"]').nth(2);
      await expect(thirdCard).toHaveAttribute("data-tool-state", "ok");
      await expect(root).toHaveAttribute("data-turn", "idle");

      // The Bench is STILL open: the panel auto-hid inside it, it was not hidden with it.
      await expect(page.locator("[data-bench-toggle]")).toHaveAttribute("data-bench-toggle", "open");
      await expect(panel).toHaveCount(0);

      // A third time -- the panel disappearing was a pure client-side reaction to the SAME
      // stream, not a request of its own.
      assertNoUnexpectedMethod(daemon);

      // Non-vacuous positive: this flow really did put turn/submit on the wire three times, and
      // nothing named "todo" anywhere in the method log (there is no such method to name).
      const logged = readMethodLog(daemon);
      expect(logged.filter((m) => m === "turn/submit")).toHaveLength(3);
      expect(logged.some((m) => m.toLowerCase().includes("todo"))).toBe(false);
    } finally {
      await daemon.stop();
    }
  });
});
