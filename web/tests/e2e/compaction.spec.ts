// compaction-plan.md Task 14's own Playwright flow: compaction end to end, against a REAL
// `scripted_daemon` subprocess (Global Constraint 23: no code path here is scripted or mocked
// beyond the model itself). Mirrors `diff.spec.ts`'s own shape (that file's header doc names
// itself as this task's precedent): two `test.describe` blocks, one per flow, each spawning its
// own daemon rather than sharing one across the file.
//
// Flow (a), "the automatic pass": a single `turn/submit` whose scripted plan
// (`plans/compaction-fires.json`) grows a REPORTED `usage.input` across twelve internal steps,
// against a daemon started with `--compaction-window 200` (`scripted_daemon`'s own new flag,
// compaction-plan.md Task 14) -- comfortably crossing `COMPACTION_TRIGGER_PERCENT` of that small
// window's own body budget by the time `choose_cut`'s own floor (`RETAINED_TAIL_STEPS + 2`
// completed steps, compaction.md §3.2) is first satisfiable, exactly the shape
// `crates/core/src/turn.rs`'s own `preventive_check_fires_once_the_threshold_is_reached` test
// already proves fires. The plan's own tool calls are all `read` against paths that do not
// exist, deliberately: PREVIEW_BUDGET's clamp (4000 bytes) never bites a `ToolResult` this
// small, so tier 1 (`Prune`) reclaims ~0 bytes and MUST escalate to tier 2 (`Summarize`) to meet
// the deficit (compaction.md §4.2-§4.4) -- this fixture's own tier is `summarize`, stated here
// rather than left to be discovered, per the task's own "state which your fixture produces and
// why". `scripted_daemon`'s tier 2 discriminator (that file's own header doc) answers the
// summarization request from a fixed, non-consuming script that sleeps briefly first
// (`SUMMARIZE_DELAY`), which is what makes the transient `data-chat-kind="compacting"` state
// (compaction.md §9.1 item 3) reliably observable here rather than a race `chat.spec.ts`'s own
// header doc already documents losing.
//
// THE WIRE-SIDE ASSERTION -- the one this flow exists to prove -- is that no `turn/compact`
// frame ever crosses the wire for a pass the SERVER decided and ran on its own: read back via
// the SAME `--method-log`/`readMethodLog` mechanism `diff.spec.ts`/`coverage.spec.ts` already
// use, which is what makes this a statement about frames, not about React state. Deliberately
// inverted once during this task's own development (`.toContain` in place of
// `.not.toContain`), confirmed to FAIL against this exact fixture, then restored -- the failure
// output is pasted in this task's own completion report, not committed here.
//
// Flow (b), "the manual path on a no-window daemon": NOT the shared `daemon` fixture -- that
// one spawns against `plans/echo.json` (`{"turns": []}`), and `dispatch_compact`
// (`crates/server/src/dispatch.rs`) calls `ingredients.build()` UNCONDITIONALLY, before it ever
// checks readiness (it needs the built `SessionConfig` to know whether `context_window` is
// configured at all -- `core::pass`'s readiness check runs on the far side of that call, not
// before it). Against `QueueIngredients` (this binary's own `--plan` ingredients), `build()`
// pops one entry off its `turns` queue and PANICS if the queue is empty ("QueueIngredients
// exhausted"), so `/compact` against a session backed by an empty plan crashes the daemon
// instead of answering -- a real finding, caught by this flow, and worked around here (not in
// `dispatch.rs`, which this task does not own) with its own tiny plan,
// `plans/compaction-no-window.json`, carrying ONE never-submitted turn so `build()` has
// something to pop. No `--compaction-window` at all, so `SessionConfig::context_window` stays
// `None` -- `scripted_daemon`'s own default, unchanged by this task. `/compact` from the
// composer, with no turn ever submitted -- `PassRequest::Measured`'s readiness check answers
// `NoContextWindow` before `choose_cut` is ever reached (`crates/server/src/dispatch.rs`'s own
// `range_none_is_unavailable_no_context_window_when_the_model_has_none` test proves the
// server-side half of this exact shape), so the reply is synchronous and no `CompactionStarted`
// is ever journaled. The rendered sentence is `runtime/reducer.ts`'s own
// `compactionOutcomeSentence`/`compactionUnavailableSentence`, asserted here verbatim rather
// than paraphrased. "No control" is diffs.md §3.4's rule at a second site, read literally for a
// capability with no dedicated control at all (unlike diffs' toggle/button): no
// `data-chat-kind="compacted"` row and no lingering `data-chat-kind="compacting"` row ever
// appear, because nothing was ever compacted and no pass was ever started.
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, readMethodLog, spawnDaemon, test } from "../harness";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const COMPACTION_FIRES_PLAN = join(HERE, "..", "plans", "compaction-fires.json");
const COMPACTION_NO_WINDOW_PLAN = join(HERE, "..", "plans", "compaction-no-window.json");

async function submit(page: import("@playwright/test").Page, text: string): Promise<void> {
  const composer = page.getByRole("textbox", { name: "message" });
  await expect(composer).toBeVisible();
  await composer.fill(text);
  await composer.press("Enter");
}

test.describe("compaction: the automatic pass (Task 14)", () => {
  test("crossing the threshold shows compacting, then a compacted(summarize) row with its token delta, with no turn/compact on the wire", async ({
    page,
  }) => {
    const daemon = await spawnDaemon({ plan: COMPACTION_FIRES_PLAN, compactionWindow: 200, methodLog: true });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "read the files");

      // The honest in-progress state (compaction.md §9.1 item 3): a `CompactionStarted` with
      // no terminator yet. `SUMMARIZE_DELAY` in `scripted_daemon.rs` is what keeps this
      // observable rather than a race.
      const compacting = page.locator('[data-chat-kind="compacting"]');
      await expect(compacting.first()).toBeVisible();

      // The turn finishes.
      await expect(root).toHaveAttribute("data-turn", "idle", { timeout: 15_000 });

      // THE ROW: `strategy=summarize` is this fixture's own outcome (see this file's header
      // doc for why tier 1 alone cannot satisfy the deficit here), carrying the
      // `tokens_before -> tokens_after` delta `causeText` renders for `Summary` only. Defect
      // fix, 2026-09-02: ONE row per PASS, not one per `Shadow` -- exactly one
      // `compacted(strategy=summarize)` row exists, and its text is the human wording
      // (`causeText`), not the old "(summarize)" parenthetical or the raw "->" arrow.
      const summarized = page.locator('[data-chat-kind="compacted"][data-strategy="summarize"]');
      await expect(summarized).toHaveCount(1);
      await expect(summarized.first()).toBeVisible();
      await expect(summarized.first()).toContainText("summarized by");
      await expect(summarized.first()).toContainText("→");
      await expect(summarized.first()).toContainText("tokens");

      // THE WIRE-SIDE ASSERTION: no `turn/compact` was ever sent -- this pass was the
      // server's own decision, not a request the client made. Proven the same way
      // `diff.spec.ts` proves its own "never sent X" claims: reading the daemon's
      // `--method-log` back, not inspecting the store.
      expect(readMethodLog(daemon)).not.toContain("turn/compact");
      // The composer's own `turn/submit` DID go out -- the mirror-image check proving the
      // method log actually recorded this session's traffic rather than sitting empty.
      expect(readMethodLog(daemon)).toContain("turn/submit");
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("compaction: the manual path on a no-window daemon (Task 14)", () => {
  test("/compact renders the NoContextWindow sentence and no control", async ({ page }) => {
    // NOT the shared `daemon` fixture -- see this file's header doc for why `echo.json`'s
    // empty `turns` queue crashes `dispatch_compact`'s own `ingredients.build()` call.
    const daemon = await spawnDaemon({ plan: COMPACTION_NO_WINDOW_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "/compact");

      // `runtime/reducer.ts`'s own `compactionOutcomeSentence`/`compactionUnavailableSentence`,
      // asserted verbatim -- "a reason, not a dead button" (compaction.md §2.3, §9.1 item 2).
      const notice = page.locator('[data-chat-kind="notice"]', {
        hasText: "compaction unavailable: this model has no configured context window, so compaction cannot measure a budget",
      });
      await expect(notice.first()).toBeVisible();

      // No control: nothing was ever compacted (no `compacted` row) and no pass was ever
      // started (no lingering `compacting` row) -- `NoContextWindow` is answered before
      // `CompactionStarted` is ever journaled (`crates/server/src/dispatch.rs`'s own
      // `range_none_is_unavailable_no_context_window_when_the_model_has_none` test proves the
      // server-side half).
      await expect(page.locator('[data-chat-kind="compacted"]')).toHaveCount(0);
      await expect(page.locator('[data-chat-kind="compacting"]')).toHaveCount(0);
    } finally {
      await daemon.stop();
    }
  });
});
