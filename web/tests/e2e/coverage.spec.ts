// web-client-plan.md Task 18's layer 2 (spec §10.4, Amendment 3): "the `scripted_daemon`'s
// `--method-log` records every method it *receives*; one Playwright test drives a full session
// and asserts that set is a subset of `SLOT_BOUND ∪ CONTROL`. This is the same property proven
// ON THE WIRE rather than in the reducer -- the difference between 'no code path emits it' and
// 'it never went out.'" Layer 1 (`src/runtime/methods.test.ts`) proves the reducer's own effects
// never name anything beyond the partition; this file proves a REAL admitted connection's reader
// thread never actually parsed anything beyond it either, driving a real daemon subprocess
// exactly the way every other spec under `tests/e2e/` does (Global Constraint 23: no code path
// here is scripted or mocked).
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, readMethodLog, spawnDaemon, test } from "../harness";
import { NEVER, reachableOnTheWire } from "../../src/runtime/methods";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const DATE_APPROVAL_PLAN = join(HERE, "..", "plans", "date-approval.json");

test.describe("Task 18 layer 2: the wire-side coverage checklist", () => {
  test("a full session's --method-log is a subset of SLOT_BOUND ∪ CONTROL, and names no log/* or turn/compact method", async ({
    page,
  }) => {
    const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN, methodLog: true });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      // turn/submit -> approval/request (spec §7) -> approval/respond: the entry sequence
      // already put session/create + stream/subscribe (and, before either, session/list
      // finding an empty roster) on the wire just to reach this point.
      const composer = page.getByRole("textbox", { name: "message" });
      await expect(composer).toBeVisible();
      await composer.fill("run the command");
      await composer.press("Enter");

      await expect(root).toHaveAttribute("data-approval", "open");
      await page.getByRole("button", { name: /allow once/ }).click();
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(root).toHaveAttribute("data-turn", "idle");

      // The sidebar's switch/new/close chains (spec §6.2): a fresh session (session/create +
      // stream/subscribe, unsubscribing from the first), switching back to the original
      // (stream/unsubscribe -> session/resume -> stream/subscribe), then closing the other one
      // (session/close, then session/list's own refresh) -- session/resume and stream/
      // unsubscribe are otherwise UNREACHED by this file's turn/approval flow above, so this is
      // what makes the "subset, not just a lucky few members" assertion below non-vacuous.
      const sidebar = page.getByTestId("sidebar");
      await expect(sidebar).toBeVisible();
      await sidebar.getByRole("button", { name: "new session" }).click();
      await expect(sidebar.locator("li")).toHaveCount(2);

      const inactiveRow = sidebar.locator('li[data-session-active="false"]');
      await inactiveRow.locator("button").first().click(); // switch back to the original session
      await expect(page.locator('li[data-session-active="true"]')).toHaveCount(1);

      const otherRow = sidebar.locator('li[data-session-active="false"]');
      await otherRow.getByRole("button", { name: /^close session/ }).click();
      await expect(page.locator("li:has-text('(closed)')")).toHaveCount(1);

      // THE ASSERTION: every method the real daemon actually received is in
      // `SLOT_BOUND ∪ CONTROL` -- proven on the wire, not merely absent from the reducer's own
      // emitted effects (layer 1's job, `src/runtime/methods.test.ts`).
      const logged = readMethodLog(daemon);
      expect(logged.length).toBeGreaterThan(0); // the zero-guard: a vacuous subset proves nothing.
      const allowed = reachableOnTheWire();
      const offenders = logged.filter((method) => !allowed.has(method));
      expect(offenders).toEqual([]);

      // NOT a partition claim about `log/*` in general (observability-plan.md Task 9's own
      // correction: the first draft of this comment read as one, and that reading is wrong).
      // This flow never opens the Trace tab and never clicks `Session log ⤓`, so `logged` cannot
      // contain a `log/*` method no matter which bucket `log/events` sits in -- the loop below is
      // VACUOUS on this particular flow, not evidence that `log/*` is unreachable on the wire.
      // `log/events` itself moved `NEVER -> SLOT_BOUND` in `web/src/runtime/methods.ts`
      // (observability-plan.md Task 5, the `Session log ⤓` export), so `reachableOnTheWire()`
      // above already allows it; whether it actually crosses the wire is `trace.spec.ts`'s own
      // job now (its assertion 10, the Session log download). `turn/compact` is still a real,
      // non-vacuous claim on THIS flow -- Task 18's own "Tests first" list, item 5, named it, and
      // this flow's turn/approval/sidebar sequence never has a reason to send it.
      for (const method of logged) {
        expect(method.startsWith("log/")).toBe(false);
        expect(method).not.toBe("turn/compact");
      }
      for (const method of NEVER) {
        expect(logged).not.toContain(method);
      }

      // And a non-vacuous positive: this flow really did put more than one distinct SLOT_BOUND
      // method, and at least the one CONTROL method (`approval/respond`), on the wire.
      const distinctLogged = new Set(logged);
      expect(distinctLogged.has("approval/respond")).toBe(true);
      expect(distinctLogged.has("turn/submit")).toBe(true);
      expect(distinctLogged.has("session/create")).toBe(true);
      expect(distinctLogged.has("session/resume")).toBe(true);
      expect(distinctLogged.has("stream/unsubscribe")).toBe(true);
      expect(distinctLogged.has("session/close")).toBe(true);
    } finally {
      await daemon.stop();
    }
  });
});
