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
// (`SUMMARIZE_DELAY`), which is what gives the transient `data-chat-kind="compacting"` state
// (compaction.md §9.1 item 3) a window wide enough to observe at all rather than a race
// `chat.spec.ts`'s own header doc already documents losing. "Wide enough to observe" is not
// "wide enough to SAMPLE", and run 2 of this suite (2026-09-21) proved the difference: 400 ms
// fits inside one of Playwright's own `expect` backoff gaps, so the flow below watches that
// state with a `MutationObserver` armed before the submit instead of polling for it. See the
// assertion's own comment.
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

import { selectView } from "./helpers";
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

      // THE TRANSIENT STATE IS WATCHED, NOT SAMPLED (2026-09-21, the Playwright triage of run
      // 2). The observer is armed BEFORE the submit, and records the `compacting` row the first
      // time it enters the live DOM together with the box it occupied at that instant -- so the
      // assertion below is about whether the row was ever on screen, not about whether a poll
      // happened to land while it was.
      //
      // Why the old `await expect(compacting.first()).toBeVisible()` could not stay: the row
      // exists for exactly the length of tier 2's own provider round trip -- `SUMMARIZE_DELAY`,
      // 400 ms in `scripted_daemon.rs` -- and Playwright's auto-retrying `expect` backs OFF as it
      // retries (~100 ms, then 250, 500, 1000...), so a 400 ms window sits comfortably inside a
      // single gap. It passed in run 1 and failed in run 2 against the SAME daemon behaviour,
      // which is the signature of a sampling race rather than a regression -- and the run-2
      // failure DOM proves the state really did occur: the pass's nine `Pruning` shadows are
      // folded into ONE `compacted` row there, and `projection/chat.ts` only folds while a
      // `compaction_started` bracket it received is open. Raising the timeout would not have
      // helped; only continuous observation can catch a state that ends on its own.
      await page.evaluate(() => {
        const w = window as unknown as { __compactingSeen?: { visible: boolean } };
        const look = (): void => {
          const el = document.querySelector('[data-chat-kind="compacting"]');
          if (el === null || w.__compactingSeen !== undefined) {
            return;
          }
          const box = el.getBoundingClientRect();
          w.__compactingSeen = { visible: box.width > 0 && box.height > 0 };
        };
        new MutationObserver(look).observe(document.body, { subtree: true, childList: true, attributes: true });
        look();
      });

      await submit(page, "read the files");

      // The honest in-progress state (compaction.md §9.1 item 3): a `CompactionStarted` with
      // no terminator yet -- and VISIBLE while it stood, the same claim the old assertion made.
      await expect
        .poll(() => page.evaluate(() => (window as unknown as { __compactingSeen?: { visible: boolean } }).__compactingSeen ?? null), {
          timeout: 15_000,
        })
        .toEqual({ visible: true });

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
      await selectView(page,"trace");
      await page.getByRole("button",{name:"Context",exact:true}).click();
      const inspector = page.getByRole("dialog",{name:"Model input"});
      await expect(inspector.getByText("Context changes")).toBeVisible();
      await expect(inspector.locator("summary").filter({hasText:"Compaction summary"}).first()).toBeVisible();
      await inspector.getByRole("combobox",{name:"Model request"}).selectOption({index:0});
      await expect(inspector.getByText("Input in model order")).toBeVisible();
      await expect(inspector.getByText("Context changes")).toHaveCount(0);
      await inspector.getByRole("button",{name:"Done"}).click();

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

test.describe("compaction: the heat gauge lights up once a window and usage both arrive (ctx-window-plan.md Task 5)", () => {
  test("empty session omits the gauge, then shows measured usage", async ({ page }) => {
    // Same daemon shape as the automatic-pass flow above (`--compaction-window 200`,
    // `COMPACTION_FIRES_PLAN`) -- this test does not need the pass to fire, only that a real
    // `context_window` rides `SessionSummary` (ctx-window-plan.md Tasks 1-3) and that the plan's
    // first step reports a `usage_input` (`plans/compaction-fires.json`'s own `20`), which is
    // what makes `MetricSample::Tokens` land and `AppState.latestTokens` stop being `null`.
    const daemon = await spawnDaemon({ plan: COMPACTION_FIRES_PLAN, compactionWindow: 200 });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      // An unknown gauge looks like a spinner. On the welcome screen a
      // known budget without any usage should leave it out altogether.
      await expect(page.locator("#permission-guide")).toBeVisible();
      const gauge = page.locator("[data-heat-gauge]");
      await expect(gauge).toHaveCount(0);

      await submit(page, "read the files");

      // The first `MetricSample::Tokens` (the plan's first step, `usage_input: 20`) is what
      // flips `bodyTokens` from `null` to real -- both gauge inputs are now real, so the state
      // leaves `unknown` for good. Which of the four fillable states it lands on is not the
      // point here (the automatic-pass test above already pins the compaction outcome); only
      // that it is one of them.
      await expect(gauge).toHaveAttribute("data-heat-state", /^(cold|warm|hot|quenched)$/, { timeout: 15_000 });
      const state = await gauge.getAttribute("data-heat-state");
      expect(["cold", "warm", "hot", "quenched"]).toContain(state);

      // And it stays lit: even once the automatic pass fires and finishes (same fixture, same
      // window, as the automatic-pass test proves), the gauge never falls back to `unknown` --
      // a compaction changes which of the four states shows, never whether one does.
      await expect(root).toHaveAttribute("data-turn", "idle", { timeout: 15_000 });
      await expect(gauge).not.toHaveAttribute("data-heat-state", "unknown");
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
