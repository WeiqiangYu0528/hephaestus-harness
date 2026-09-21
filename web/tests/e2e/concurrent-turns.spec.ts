// concurrent-turns-plan.md Task 11's own Playwright proof: two sessions running at once, from
// one tab, against a REAL `scripted_daemon` subprocess (Global Constraint 23) -- the web-side
// half of Phase A's "N turns can run concurrently" hypothesis, mirroring `session-delete.spec.ts`
// and `subagent.spec.ts`'s own shape (small `submit` helper, `test.describe` per flow).
//
// RUN FOR THE FIRST TIME 2026-09-21 (it was written code-only on 2026-09-20, per that batch's
// own instructions). Both flows below failed on that first run, and BOTH failures were real
// findings rather than spec drift -- one in `web/` and one in Rust, each fixed or named in
// place: the sidebar's background `session/list` refresh was stealing the single ordinary slot
// the instant `turn/submit` answered (see `runtime/reducer.ts`'s two `NO session/list REFRESH
// FIRES HERE` comments), and `AppState.approvals` was not session-keyed, so session A's
// takeover hid session B's composer entirely (`runtime/reducer.ts`'s
// `approvalsForActiveSession`, which is exactly the gap CLAUDE.md's concurrent-turns "what is
// owed" list already named). The switch-BACK half is its own test (split out 2026-09-21 while
// it was blocked on a Rust gap; unblocked by concurrent-turns-plan.md Task 4c the same day).
//
// Two fixtures, both new (`web/tests/plans/`), because `QueueIngredients::build` pops ONE
// `TurnPlan` per `turn/submit` off a SHARED queue (`scripted_daemon.rs`'s own doc comment: "the
// next TurnPlan off a shared queue"), in dispatch-thread ARRIVAL order -- deterministic for this
// spec's own SEQUENTIAL UI actions (submit on session 1, THEN create+submit on session 2; no two
// submits ever race each other on the wire), even though the two turns then run genuinely
// concurrently server-side once both are in flight (Phase A, already landed on this branch as of
// Task 5). `concurrent-two-sessions.json`'s first entry is `keep_polling` (never exhausts on its
// own) so session 1's turn is still observably running while this spec drives session 2 --
// stopped only by this file's own teardown (`daemon.stop()`), never by a steer/interrupt neither
// flow needs.
//
// GAP AGAINST THE SCRIPTED DAEMON, named rather than guessed around (per this batch's own
// instructions): Phase C (Tasks 8/9 -- `Delegate::detach`, the `task` tool's `background: true`
// argument, `max_concurrent_children`) has NOT landed on this branch as of this task (`git log`:
// the newest concurrent-turns commit here is Task 7's ts-rs regeneration). `scripted_daemon.rs`'s
// `task` tool schema therefore does not accept `background` yet, and `web/tests/harness.ts`'s
// `spawnDaemon` has no fixture that could detach a child even if it did. The LAST `test.fixme`
// below writes the assertions Task 8/9 are supposed to make true, so they exist the day that
// wire capability lands, rather than being invented at that point from a cold start -- see its
// own comment for exactly what is missing and what would need to change.
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";
import { submit, submitAndAwaitAccepted } from "./helpers";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const TWO_SESSIONS_PLAN = join(HERE, "..", "plans", "concurrent-two-sessions.json");
const APPROVAL_ISOLATION_PLAN = join(HERE, "..", "plans", "concurrent-approval-isolation.json");

// `concurrent-two-sessions.json`'s own `keep_polling` needle is "STEER-NEEDLE-CONCURRENT-1" --
// distinctive on purpose (the same reason `steering.spec.ts`'s own needles are) so a stray
// context mention elsewhere in the suite could never accidentally end this turn early. This spec
// never sends it: the turn is left running until this file's own teardown (`daemon.stop()`).

// `submit` lives in `./helpers` since 2026-09-21 -- byte-identical to the private copy that
// used to sit here, alongside the `submitAndAwaitIdle` the same triage found every spec needed.

test.describe("concurrent turns: two sessions running at once, from one tab (concurrent-turns-plan.md Task 11)", () => {
  test("both sidebars light, both transcripts fill, and the second submit is not refused", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: TWO_SESSIONS_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const sidebar = page.getByTestId("sidebar");
      await expect(sidebar).toBeVisible();
      await expect(sidebar.locator("li")).toHaveCount(1);
      const session1Row = sidebar.locator("li").first();
      const session1Id = await session1Row.getAttribute("data-session-row");

      // --- session 1: the keep_polling turn -- still running by construction (this file's own
      // header doc), so `data-turn` stays "running" for as long as this spec needs it to. -------
      // `submitAndAwaitAccepted`, not a bare `submit` (2026-09-21, run 2's triage -- that
      // helper's own doc has the full account): this flow's NEXT act is a "+ New session" click,
      // an ordinary request, and `data-turn="running"` alone is true precisely while the ordinary
      // slot is still held by `turn/submit` itself, so clicking on that signal is clicking into a
      // guaranteed refusal. Waiting for the echo's own `UserMessage` to come back proves the
      // submit was accepted AND that `TurnStarted` (appended ahead of it) has already landed.
      await submitAndAwaitAccepted(page, "poll forever, please");
      await expect(root).toHaveAttribute("data-turn", "running");
      await expect(root).toHaveAttribute("data-session-status", "working");
      // The active row's own status agrees with the header pill (`ui/StatusBar.tsx`'s pill and
      // `ui/Sidebar.tsx`'s row both read `sessionStatus(state)` for the active session).
      await expect(session1Row).toHaveAttribute("data-session-status", "working");

      // --- switch to a SECOND session, created fresh -- unsubscribes from session 1 first
      // (`runtime/reducer.ts`'s `createSessionChain`), which is exactly the case Task 10's own
      // per-session `turnBySession` map exists to survive: session 1's own "running" fact must
      // not be lost the instant this tab stops watching it. -----------------------------------
      await sidebar.getByRole("button", { name: "new session" }).click();
      await expect(sidebar.locator("li")).toHaveCount(2);
      const session2Row = sidebar.locator('li[data-session-active="true"]');
      await expect(session2Row).toHaveCount(1);

      // Session 1's row -- now inactive -- still reads "working": THE REDUCED any-session status
      // (`sessionStatusFor`, concurrent-turns.md §9.1 item 2), frozen at its last known value
      // (not live-updating any more, since this tab no longer subscribes to it) rather than
      // silently blanked the way the old single `turnRunning` flag used to blank it on a switch.
      const session1RowAfterSwitch = sidebar.locator(`li[data-session-row="${session1Id}"]`);
      await expect(session1RowAfterSwitch).toHaveAttribute("data-session-active", "false");
      await expect(session1RowAfterSwitch).toHaveAttribute("data-session-status", "working");

      // --- session 2: an ordinary submit. THE SLOT'S TWO-CASE DISTINCTION (spec §9.1 item 1,
      // this file's own header doc): this is a DIFFERENT session with no turn running on it, so
      // the submit is sent immediately -- never queued -- even though session 1's own turn is
      // still genuinely running. Asserting a queue here would be testing the WRONG case (two
      // submits on the SAME session, which is a different flow this spec does not exercise). ---
      // Not asserted here on purpose: an immediate "working" read on session 2 right after this
      // submit -- its own scripted turn is a single quick step with no tool call, so the window
      // between "submitted" and "resolved" is too narrow to assert reliably. The transcript and
      // the terminal `data-turn` below are what this flow can honestly prove.
      await submit(page, "second session's own line");

      // Session 2's own transcript fills (its own quick, scripted turn resolves).
      await expect(page.locator('[data-chat-kind="assistant"]', { hasText: "Second session's own quick turn, done." })).toBeVisible();
      await expect(root).toHaveAttribute("data-turn", "idle");
      // Genuinely idle, not merely "no queue" -- the ordinary post-turn state, proving the second
      // submit really did complete rather than sitting refused somewhere off screen.
      await expect(session2Row).not.toHaveAttribute("data-session-status", "approval");

      // The switch BACK to session 1 -- whose own transcript has been filling server-side the
      // whole time -- is the next test in this file. It was split out on 2026-09-21 because it
      // was blocked on a Rust gap (`session/resume` refusing a running session); Task 4c closed
      // that the same day and it runs for real now. The split stays: two claims, two tests.
    } finally {
      await daemon.stop();
    }
  });

  // UNBLOCKED 2026-09-21 by concurrent-turns-plan.md Task 4c. Body intact, assertions
  // unweakened, `test.fixme` for exactly one day.
  //
  // `Request::ResumeSession` used to answer `-32010 ErrorData::TurnInFlight` for a session with
  // a live turn, and the sidebar's own switch chain is `stream/unsubscribe -> session/resume ->
  // stream/subscribe` (`runtime/reducer.ts`'s `switchSession`), so switching BACK to a session
  // that is still running -- the whole point of this flow, and of
  // `concurrent-two-sessions.json`'s `keep_polling` first entry -- hit that refusal and the
  // transcript never changed over. §9.1's roster exists so a human can watch N sessions work at
  // once, which requires being able to OPEN one that is working; the refusal contradicted it.
  //
  // Task 4c splits resume's READ from its recovery ladder (`SessionStore::attach`) and lets the
  // read through for a live turn, with a dated amendment at concurrent-turns.md §4.2.1. Same
  // change, same day, as `web/tests/e2e/reconnect.spec.ts`'s flow 8 -- that file's own comment
  // block has the full account.
  test("switching back to a still-running session shows its own transcript filling", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: TWO_SESSIONS_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const sidebar = page.getByTestId("sidebar");
      await expect(sidebar.locator("li")).toHaveCount(1);
      const session1Id = await sidebar.locator("li").first().getAttribute("data-session-row");

      // Same `submitAndAwaitAccepted` precondition as the flow above, for the same reason (that
      // helper's own doc): the very next act is an ordinary "+ New session" request.
      await submitAndAwaitAccepted(page, "poll forever, please");
      await expect(root).toHaveAttribute("data-turn", "running");

      await sidebar.getByRole("button", { name: "new session" }).click();
      await expect(sidebar.locator("li")).toHaveCount(2);
      await submit(page, "second session's own line");
      await expect(page.locator('[data-chat-kind="assistant"]', { hasText: "Second session's own quick turn, done." })).toBeVisible();

      // --- back to session 1: its OWN transcript is filling too, server-side, the whole time --
      // never paused merely because this tab was not looking at it. ---------------------------
      const session1RowAfterSwitch = sidebar.locator(`li[data-session-row="${session1Id}"]`);
      await session1RowAfterSwitch.locator("button").first().click(); // the row's own switch button.
      await expect(root).toHaveAttribute("data-turn", "running");
      // THE POLL TEXT, corrected 2026-09-21 (run 2's triage): `scripted_daemon.rs`'s `poll_step`
      // spends its `poll-<n>` string on the `ToolCallId` -- an identifier this client renders
      // nowhere -- and the assistant text it actually emits is the literal below. The old
      // `hasText: "poll-"` matched nothing this daemon has ever produced, so it could only ever
      // fail; it was written while this test was `test.fixme`d and never ran against the fixture.
      // Strengthened rather than merely repaired: the switch-back must show session 1's OWN
      // transcript, so session 2's only line must be GONE from the screen as well.
      const pollRows = page.locator('[data-chat-kind="assistant"]', { hasText: "still working" });
      await expect(pollRows.first()).toBeVisible();
      await expect(page.locator('[data-chat-kind="user"]', { hasText: "poll forever, please" })).toBeVisible();
      await expect(page.locator('[data-chat-kind="assistant"]', { hasText: "Second session's own quick turn, done." })).toHaveCount(0);
    } finally {
      await daemon.stop();
    }
  });

  // subagents.md §10.1 item 3 / this file's own header doc's Approvals note: `ApprovalTakeover`
  // is mounted whenever `state.approvals.length > 0` (`ui/App.tsx`'s `pending = state.approvals[0]`,
  // no session filter) -- `AppState.approvals` is NOT session-keyed today (checked against
  // `runtime/reducer.ts`/`runtime/approvals.ts`; `PendingApproval` itself carries a `session`
  // field that nothing currently reads to filter). This test asserts the HONEST requirement
  // (concurrent-turns.md §7.5's "two clients, one approval" doctrine extended to two SESSIONS):
  // switching away from session A must not carry its takeover onto session B's screen. Recorded
  // here rather than silently assumed green -- if this fails when the suite is finally run, that
  // is real information about a pre-existing (not Task 10/11-introduced) gap this batch's own
  // scope does not include fixing, not a flaky test to retry.
  test("an approval raised in session A does not hijack session B's screen after switching away", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: APPROVAL_ISOLATION_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const sidebar = page.getByTestId("sidebar");
      await expect(sidebar.locator("li")).toHaveCount(1);

      // --- session A: submit the risky `date` call -- ChannelApprover blocks the turn inside
      // the gate (the same "nothing can arrive between approval/request and the answer" property
      // `approvals.spec.ts`'s own header doc names), so this state is held, not raced. ----------
      await submit(page, "check the date");
      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(page.getByRole("dialog", { name: "approval required" })).toBeVisible();

      // --- switch to a fresh session B WITHOUT deciding the approval first. -------------------
      await sidebar.getByRole("button", { name: "new session" }).click();
      await expect(sidebar.locator("li")).toHaveCount(2);
      const sessionBRow = sidebar.locator('li[data-session-active="true"]');
      await expect(sessionBRow).toHaveCount(1);

      // Session B's own composer is visible and ready -- the takeover did not follow this tab to
      // the new session's screen.
      await expect(page.getByRole("textbox", { name: "message" })).toBeVisible();
      await expect(page.getByRole("dialog", { name: "approval required" })).toHaveCount(0);
      await expect(root).toHaveAttribute("data-approval", "none");

      // Session B runs its own ordinary turn, untouched by session A's still-open approval.
      await submit(page, "session B's own line");
      await expect(page.locator('[data-chat-kind="assistant"]', { hasText: "never touched by session A's approval" })).toBeVisible();
      await expect(sessionBRow).not.toHaveAttribute("data-approval", "open");
    } finally {
      await daemon.stop();
    }
  });

  // Phase C (Tasks 8/9) has not landed on this branch -- see this file's own header doc for the
  // full gap. Written so the wire-observable facts Task 8/9 are supposed to produce have a name
  // and a shape the day `background: true` reaches `scripted_daemon.rs`'s `task` schema and
  // `web/tests/harness.ts`'s `spawnDaemon` grows whatever fixture knob a background-capable
  // plan needs (neither exists yet, so this cannot even construct a `daemon` today). What would
  // need to change for this to run: (1) a `--plan` fixture whose parent turn calls `task` with
  // `background: true` and returns before the child settles; (2) the child's own script,
  // popped off the SAME shared queue the way `subagent-delegate.json`'s third entry already is;
  // (3) nothing in `web/` itself -- `ToolCard.tsx`'s `data-child-status="background"` and
  // `Sidebar.tsx`'s `monitoring` row are both already real, this task's own work.
  test.fixme(
    "a background child shows the card's background state, watch switches the transcript to it, and the result later appears in the parent",
    async ({ page }) => {
      // `subagent-background-delegate.json` does not exist -- there is no `background: true`
      // argument for it to script yet (this test's own doc has the full gap). The path is named
      // so the day it is written, this line needs no further change.
      const daemon = await spawnDaemon({
        plan: join(HERE, "..", "plans", "subagent-background-delegate.json"),
        subagents: true,
      });
      try {
        await page.goto(daemonUrl(daemon));
        await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
        await submit(page, "please delegate this in the background");

        // The receipt lands in the SAME step (concurrent-turns.md §6.2) -- the card's own row
        // moves straight to "background", never through a blocking "running" the parent's own
        // turn waits on.
        const taskCard = page.locator('[data-tool-name="task"]').first();
        await expect(taskCard).toBeVisible();
        const childRow = taskCard.locator("[data-tool-child]");
        const watchButton = childRow.getByRole("button", { name: /running in background/ });
        await expect(watchButton).toHaveAttribute("data-child-status", "background");

        // The parent's own turn ended WITHOUT waiting for the child -- the whole point of
        // backgrounding (concurrent-turns.md §6.1).
        await expect(page.locator("[data-conn]")).toHaveAttribute("data-turn", "idle");

        // The sidebar shows the parent as `monitoring` -- no turn of its own running, only a
        // still-open detached child (concurrent-turns.md §9.1 item 2).
        const parentRow = page.locator('li[data-session-active="true"]');
        await expect(parentRow).toHaveAttribute("data-session-status", "monitoring");

        // Watching switches the transcript to the child, exactly like the blocking case
        // (`subagent.spec.ts`'s own item 5) -- backgrounding changes WHEN the result returns,
        // never HOW it is reached.
        await watchButton.click();
        await expect(page.locator('[data-chat-kind="assistant"]')).toBeVisible();

        // The child settles; ChildSettled injects a follow-up into the PARENT's own log as an
        // ordinary user message (concurrent-turns.md §6.3) -- switching back shows it landed
        // there, not merely on the child's own transcript.
        await parentRow.click();
        await expect(taskCard).toHaveAttribute("data-tool-state", "ok");
        await expect(watchButton).toHaveAttribute("data-child-status", "completed");
      } finally {
        await daemon.stop();
      }
    },
  );
});
