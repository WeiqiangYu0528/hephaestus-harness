// Design-verification spec (coordinator addendum, batch W-UI; restructured 2026-10-01 for the
// macOS-native restyle, ui-mac-native-plan.md T9): drives the real scripted-daemon harness through
// the states the visual-design pass is judged against, and saves one PNG per state AND per colour
// scheme to `web/test-results/design/<light|dark>-NN-<name>.png`, so they can be read back and
// critiqued as pixels, not guessed at. No `expect` assertions of consequence beyond "the page is
// in the state this file's name for it claims" -- these are screenshots, not proofs; the other
// specs are what prove behavior. Kept in `tests/e2e/` (not deleted) since it earns its keep as a
// fast way to re-capture every state after a future style pass.
//
// HOW EACH PNG IS TAKEN. Every test calls `page.emulateMedia({ colorScheme })` BEFORE `goto` (the
// app's theme is "system" on a fresh browser context, so it follows `prefers-color-scheme` from
// the first paint -- no Settings round trip, and no `data-theme` pin), at a fixed 1440x900
// viewport, with `animations: "disabled"` on the capture so a transition mid-flight or a spinner's
// angle can never make two runs differ. `NN` is the state's number in the T9 brief, which is why
// state 2 appears twice (collapsed, then expanded) under one number and why 12 is missing:
//
//   01 cold load                          08 the model menu open
//   02 a resolved tool call, as a         09 the permission menu open
//      collapsed work row, then expanded  10 the ⋯ menu open
//   03 a running turn with Stop           11 the offline banner
//   04 the approval card                  12 an agent message -- NOT CAPTURED, see below
//   05 the sidebar: several sessions,     13 a 950x760 window (the reference screenshot's own
//      one Settled, a search typed           size), light only
//   06 the Bench open                     14 the Status popover   } not in the T9 list; added
//   07 the Trace view                     15 the shortcut sheet   } because the old spec took
//                                         16 the Settings sheet   } 14 and 15, and T7 restyled all three
//
// 14-16 exist because the pre-restyle spec captured the Status popover and the shortcut sheet
// (as `07-`/`08-`) and the brief's new list does not name them: dropping them would leave T7's
// popover family with no capture at all. They also exercise `openPanel` (`./helpers`) end to end,
// close buttons (`close status`, `close shortcuts`) included.
//
// NOT CAPTURED: 12, the "Agent message" card. It renders when a BACKGROUND child session settles
// and its result reaches the parent as a `follow_up` user message (`ui/agentMessage.ts`). No plan
// under `web/tests/plans/` makes a `task` call with `background: true`: `subagent-delegate.json`
// is a BLOCKING child, whose result returns as the tool's own result, and
// `subagent-background-delegate.json` -- the file `concurrent-turns.spec.ts`'s `test.fixme` names
// -- does not exist. T9 adds no fixture and invents no daemon mode, so the state is skipped. It is
// one plan file and one test away, though: a scratch probe on 2026-10-01 ran a four-turn plan
// (the parent's own turn, whose first step is a `task` call with `background: true`, then
// `subagent-delegate.json`'s throwaway validation turn and the child's turn, then a wake-up turn
// for the parent -- the order `crates/server/tests/subagents_e2e.rs`'s background test queues)
// through `spawnDaemon({ plan, subagents: true })`, and `[data-agent-message]` rendered.
//
// NOT CAPTURED, with a note (addendum's own allowance: "or skip with a note"): the no-provider /
// no-workspace honest-empty screens (`ui/EmptyState.tsx` via `runtime/entry.ts`'s
// `entryNoticeFor`) depend on how the DAEMON itself was started (its own cwd, its own provider
// discovery), not on anything a `TurnPlan` JSON file can script -- `scripted_daemon`'s two modes
// both always construct a working provider and are always given a workspace by
// `tests/harness.ts`. `sessions.spec.ts`'s own header doc already recorded the identical finding
// for a different EmptyState-adjacent flow (a real "no provider" turn/submit rejection): "neither
// the binary's flags nor its TurnPlan JSON format has any step that makes ...
// NoProvidersConfigured." `EmptyState.tsx` itself renders unconditionally whenever any of the
// three entry notices or the no-composer notice is non-null, so the same CSS covers all four
// sentences identically -- there is only one component here to have looked at, and no honest way
// to force a real daemon into that state from this harness without a Rust change. Since the
// maintainer ruling (2026-08-30, `docs/design/web-client.md` §6.1) the three terminal entry
// states render a live composer BESIDE that notice, and a submit attempted there pushes the same
// sentence into the transcript (`runtime/reducer.ts`'s `submit_turn` case) -- but that flow stays
// proven at layer 1 only (`runtime/reducer.test.ts`'s "submit_turn in a terminal entry state").
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import type { Page } from "@playwright/test";

import type { DaemonHandle } from "../harness";
import { daemonUrl, expect, spawnDaemon, test } from "../harness";
import { openBench, openMore, openPanel, selectView, submit, submitAndAwaitAccepted, submitAndAwaitIdle } from "./helpers";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const PLANS = join(HERE, "..", "plans");
const TOOL_CALL_PLAN = join(PLANS, "tool-call.json");
const DATE_APPROVAL_PLAN = join(PLANS, "date-approval.json");
const KEEP_POLLING_PLAN = join(PLANS, "keep-polling.json");
const TODO_TURNS_PLAN = join(PLANS, "todo-turns.json");
const TRACE_SESSION_PLAN = join(PLANS, "trace-session.json");

const OUT_DIR = join(HERE, "..", "..", "test-results", "design");

/** The two colour schemes every state but 13 is captured in. */
const SCHEMES = ["light", "dark"] as const;
type Scheme = (typeof SCHEMES)[number];

/** The capture size for every state but 13. PROVENANCE: `docs/plans/ui-mac-native-plan.md`'s
 * Verification §4 ("Run screenshots.spec at 1440×900 in light and dark") -- wide enough that both
 * the sidebar and the Bench seat as columns (`ui/App.tsx`'s `SIDEBAR_MIN_WIDTH_PX` 900 and
 * `BENCH_MIN_WIDTH_PX` 1100), which is how the restyle is meant to be judged. */
const DESKTOP = { width: 1440, height: 900 } as const;

/** State 13's window: the reference screenshot's own size (a 950x760 macOS window). Below the
 * Bench breakpoint, above the sidebar's. */
const REFERENCE_WINDOW = { width: 950, height: 760 } as const;

/** Sizes the viewport and pins the colour scheme BEFORE `goto` -- so the first paint is already
 * in `scheme` -- then loads the app and waits for the connection. */
async function load(
  page: Page,
  daemon: Pick<DaemonHandle, "port" | "secret">,
  scheme: Scheme,
  size: { readonly width: number; readonly height: number } = DESKTOP,
): Promise<void> {
  await page.setViewportSize(size);
  await page.emulateMedia({ colorScheme: scheme });
  await page.goto(daemonUrl(daemon));
  await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");
}

/** Writes `<scheme>-<name>.png` into {@link OUT_DIR}; `name` starts with the state's two-digit
 * number. `animations: "disabled"` finishes finite transitions and parks infinite ones (spinners,
 * the "Thinking…" pulse) at their first frame, so a capture never depends on timing. */
async function shot(page: Page, scheme: Scheme, name: string): Promise<void> {
  await page.screenshot({ path: join(OUT_DIR, `${scheme}-${name}.png`), animations: "disabled" });
}

/** Waits until `n` turns' closing notes ("no file changes this turn", the `workspace_snapshotted`
 * row) are on screen. The note is the turn's `Head` snapshot, appended AFTER `TurnEnded`, so
 * `data-turn="idle"` can come first -- and a capture (or the next submit) that races it puts the
 * note in a different place from one run to the next, even above the following turn's bubble. */
async function awaitTurnNotes(page: Page, n: number): Promise<void> {
  // 15 s, `compaction.spec.ts`'s own convention for "a real daemon round trip, and here a `git`
  // snapshot of this whole repository, must land first" under a loaded multi-worker run.
  await expect(page.locator('[data-chat-kind="workspace_snapshotted"]')).toHaveCount(n, { timeout: 15_000 });
}

for (const scheme of SCHEMES) {
  test.describe(`design screenshots · ${scheme}`, () => {
    test("01 cold load, composer focused", async ({ page, daemon }) => {
      await load(page, daemon, scheme);
      await expect(page.getByRole("textbox", { name: "message" })).toBeFocused();
      await shot(page, scheme, "01-cold-load");
    });

    test("02 a resolved tool call, as a collapsed work row and then expanded", async ({ page }) => {
      const daemon = await spawnDaemon({ plan: TOOL_CALL_PLAN });
      try {
        await load(page, daemon, scheme);
        await submitAndAwaitIdle(page, "run the command");
        await awaitTurnNotes(page, 1);
        const group = page.locator("[data-work-group]");
        const card = page.locator('[data-tool-name="bash"]');
        await expect(card).toHaveAttribute("data-tool-state", "ok");
        // A group whose calls all succeeded stays collapsed to its one line (`workGroups.ts`'s
        // `autoOpen`); its card is mounted but hidden until the header is opened.
        await expect(group).toHaveAttribute("data-work-open", "false");
        await shot(page, scheme, "02-work-row-collapsed");

        await group.getByRole("button", { name: "Ran a command", exact: true }).click();
        await expect(group).toHaveAttribute("data-work-open", "true");
        await expect(card).toBeVisible();
        await shot(page, scheme, "02-work-row-expanded");
      } finally {
        await daemon.stop();
      }
    });

    test("03 a running turn with the Stop button", async ({ page }) => {
      const daemon = await spawnDaemon({ plan: KEEP_POLLING_PLAN });
      try {
        await load(page, daemon, scheme);
        // Accepted, not merely typed: the human bubble is the daemon's echo, not the pending one.
        await submitAndAwaitAccepted(page, "keep working forever");
        await expect(page.locator("[data-conn]")).toHaveAttribute("data-turn", "running");
        await expect(page.getByRole("button", { name: /stop/i })).toBeVisible();
        await shot(page, scheme, "03-running-turn");
        await page.getByRole("button", { name: /stop/i }).click();
      } finally {
        await daemon.stop();
      }
    });

    test("04 the approval card, including the sanitizer's escape markers", async ({ page }) => {
      const daemon = await spawnDaemon({ plan: DATE_APPROVAL_PLAN });
      try {
        await load(page, daemon, scheme);
        await submit(page, "run the command");
        await expect(page.getByRole("dialog", { name: "approval required" })).toBeVisible();
        await expect(page.locator('[data-approval-role="arguments"]')).toContainText("⟨U+202E⟩");
        await shot(page, scheme, "04-approval-card");
      } finally {
        await daemon.stop();
      }
    });

    test("05 the sidebar: three sessions, one closed (Settled), a search typed", async ({ page }) => {
      test.slow(); // three sequential turns, each followed by a wait for its closing git snapshot
      // `todo-turns.json` is three quick turns, one per `turn/submit`, so each session gets a real
      // first prompt and therefore a real card title. The first session is the one that is closed.
      const daemon = await spawnDaemon({ plan: TODO_TURNS_PLAN });
      try {
        await load(page, daemon, scheme);
        const sidebar = page.getByTestId("sidebar");
        await submitAndAwaitIdle(page, "fix image loading remotely");
        await awaitTurnNotes(page, 1);
        await sidebar.getByRole("button", { name: "new session" }).click();
        await expect(sidebar.locator("li")).toHaveCount(2);
        await submitAndAwaitIdle(page, "fix the release build");
        await awaitTurnNotes(page, 1);
        await sidebar.getByRole("button", { name: "new session" }).click();
        await expect(sidebar.locator("li")).toHaveCount(3);
        await submitAndAwaitIdle(page, "fix flaky retry test");
        await awaitTurnNotes(page, 1);

        // Close the first session: from the sidebar a close lands in, and opens, the Settled group.
        const first = sidebar.locator("li", { hasText: "fix image loading remotely" });
        await first.getByRole("button", { name: /^close session/ }).click();
        await expect(sidebar.locator("li:has-text('(closed)')")).toHaveCount(1);

        // All three titles contain "fix", so the search keeps every card on screen -- including
        // the closed one, which a search with a settled match holds open.
        await sidebar.getByRole("searchbox", { name: "search sessions" }).fill("fix");
        await expect(sidebar.locator("li")).toHaveCount(3);
        await expect(sidebar.getByRole("button", { name: "Settled · 1" })).toHaveAttribute("aria-expanded", "true");
        await shot(page, scheme, "05-sidebar-sessions");
      } finally {
        await daemon.stop();
      }
    });

    test("06 the Bench open", async ({ page }) => {
      test.slow(); // two sequential turns, each followed by a wait for its closing git snapshot
      // Two todo turns, so the Bench's Plan section shows a list with one item done.
      const daemon = await spawnDaemon({ plan: TODO_TURNS_PLAN });
      try {
        await load(page, daemon, scheme);
        await submitAndAwaitIdle(page, "please make a plan");
        await awaitTurnNotes(page, 1);
        await submitAndAwaitIdle(page, "mark the first item done");
        await awaitTurnNotes(page, 2);
        await openBench(page);
        await expect(page.locator("[data-todo-panel]")).toContainText("1 of 3 done");
        await shot(page, scheme, "06-bench-open");
      } finally {
        await daemon.stop();
      }
    });

    test("07 the Trace view", async ({ page }) => {
      test.slow(); // three sequential turns, one of them through a real approval
      // `trace-session.json` is the richest fixture there is: three turns, a parallel pair of
      // speculation-safe calls, one failed read and one real approval (`trace.spec.ts`'s header
      // has the whole account), so every colour the Trace view uses is on screen.
      const daemon = await spawnDaemon({ plan: TRACE_SESSION_PLAN });
      try {
        await load(page, daemon, scheme);
        const root = page.locator("[data-conn]");
        await submitAndAwaitIdle(page, "read the files");
        await submit(page, "check the file and run a command");
        await expect(root).toHaveAttribute("data-approval", "open", { timeout: 15_000 });
        await page.getByRole("button", { name: /allow once/ }).click();
        await expect(root).toHaveAttribute("data-approval", "none");
        await expect(root).toHaveAttribute("data-turn", "idle", { timeout: 15_000 });
        await submitAndAwaitIdle(page, "wrap up");
        await awaitTurnNotes(page, 3);

        await selectView(page, "trace");
        await expect(page.locator("[data-trace-pane]")).toBeVisible();
        await expect(page.locator('[data-trace-span="tool"]')).toHaveCount(4);
        await shot(page, scheme, "07-trace-view");
      } finally {
        await daemon.stop();
      }
    });

    test("08 the model menu open", async ({ page, daemon }) => {
      await load(page, daemon, scheme);
      await page.locator("[data-model-chip]").click();
      await expect(page.locator("[data-model-menu]")).toBeVisible();
      await shot(page, scheme, "08-model-menu");
    });

    test("09 the permission menu open", async ({ page, daemon }) => {
      await load(page, daemon, scheme);
      await page.locator("[data-mode-chip]").click();
      await expect(page.getByRole("menu", { name: "permission mode", exact: true })).toBeVisible();
      await shot(page, scheme, "09-permission-menu");
    });

    test("10 the ⋯ menu open", async ({ page, daemon }) => {
      await load(page, daemon, scheme);
      await openMore(page);
      await shot(page, scheme, "10-more-menu");
    });

    test("11 the offline connection banner", async ({ page, daemon, context }) => {
      await load(page, daemon, scheme);
      await context.setOffline(true);
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "offline");
      await expect(page.getByTestId("connection-banner")).toBeVisible();
      await shot(page, scheme, "11-offline-banner");
      await context.setOffline(false);
    });

    test("14-16 the Status popover, the shortcut sheet and the Settings sheet", async ({ page, daemon }) => {
      await load(page, daemon, scheme);
      await openPanel(page, "status");
      await shot(page, scheme, "14-status-popover");
      await page.getByRole("button", { name: "close status" }).click();
      await expect(page.getByTestId("status-popover")).toHaveCount(0);

      await openPanel(page, "shortcuts");
      await shot(page, scheme, "15-shortcut-sheet");
      await page.getByRole("button", { name: "close shortcuts" }).click();
      await expect(page.getByTestId("shortcut-sheet")).toHaveCount(0);

      await openPanel(page, "settings");
      await shot(page, scheme, "16-settings-sheet");
    });
  });
}

// 13 is light only, and a window the size of the reference screenshot rather than a laptop's.
test.describe("design screenshots · light · the reference window", () => {
  test("13 a 950x760 window: a user bubble, an assistant reply and a work row", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: TOOL_CALL_PLAN });
    try {
      await load(page, daemon, "light", REFERENCE_WINDOW);
      await submitAndAwaitIdle(page, "run the command");
      await awaitTurnNotes(page, 1);
      await expect(page.locator('[data-chat-kind="user"]', { hasText: "run the command" })).toBeVisible();
      await expect(page.locator("[data-work-group]")).toHaveCount(1);
      await expect(page.locator('[data-chat-kind="assistant"]', { hasText: "it printed hi" })).toBeVisible();
      await shot(page, "light", "13-window-950x760");
    } finally {
      await daemon.stop();
    }
  });
});
