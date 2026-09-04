// observability-plan.md Task 9's own end-to-end proof (observability.md §4): the trace tab,
// against a REAL `scripted_daemon` subprocess driving Task 7's own fixture,
// `web/tests/plans/trace-session.json` -- no code path here is scripted or mocked beyond the
// model itself (Global Constraint 24), no `page.waitForTimeout`/sleep anywhere (Global
// Constraint 23), the same discipline every other file under `tests/e2e/` holds itself to
// (`compaction.spec.ts`/`mcp.spec.ts` are this file's own two closest models: real daemon, real
// approvals where they occur, wire-level assertions read back rather than inferred from React
// state).
//
// THE FIXTURE, read once here rather than re-derived at every assertion below (`trace-session.json`
// itself, and the policy/search/scroll code it exercises):
//
//   Turn 1 -- step 1: two SPECULATION-SAFE tool calls in parallel (`read Cargo.toml` id `r1`,
//     `grep "fn main" crates/gateway/build.rs` id `g1`), both real paths that exist relative to
//     the daemon's own cwd (`REPO_ROOT`, `spawnDaemon`'s default) -- NO usage_* fields at all, so
//     this step reports no usage object whatsoever (§3.4 state 1, "unreported", confirmed by
//     `crates/gateway/examples/scripted_daemon.rs`'s own `StepSpec` doc: "all three are ignored
//     (usage stays `None`) when `usage_input` itself is absent"). Step 2 ends the turn with
//     `usage_input:120, usage_output:30, cache_read:0, cache_write:0` -- a REPORTED step whose
//     cache_read is exactly 0 (an attributed miss, not "unreported": §3.4's `hit:false,
//     break_reason:Some(_)` row).
//   Turn 2 -- step 1: one tool call, `read web/tests/plans/trace-session-missing.txt` (id `r2`),
//     a path that does NOT exist relative to `REPO_ROOT` (confirmed: no such file under
//     `web/tests/plans/`) -- `crates/tools/src/tools/read.rs`'s own `ErrorKind::NotFound` arm
//     fails the call, so this is the ONE tool span in the whole fixture carrying
//     `data-trace-error="true"`. This step also carries `deltas`, so it is the one request in
//     the fixture with a real `StreamDelta`/TTFT/decode interval, and it reports
//     `cache_read:150` -- the one real cache HIT. Step 2 is a single `bash` call, `date` (id
//     `b1`) -- `date` is dropped from `AllowlistPolicy::v1()`'s allowlist (round-2 adversarial
//     scrutiny, `crates/core/src/policy.rs`'s own comment: settable clock via `-s`/`--set`), so
//     it genuinely `Ask`s (`scripted_daemon.rs`'s own `QueueIngredients` doc: "the real
//     `AllowlistPolicy::v1()` (so `date` genuinely asks and `echo` genuinely does not)") -- the
//     ONE approval in this fixture, answered below the same way `compaction.spec.ts`/
//     `mcp.spec.ts` answer theirs: a real approval modal, a real "allow once" click. Step 3 ends
//     the turn with no tool calls.
//   Turn 3 -- one step, no tool calls, ends the turn and the session's own scripted plan.
//
//   Tokens samples (steps that reported usage at all): turn1/step2 (120,0,0/30), turn2/step1
//   (200,150,10/40), turn2/step2 (210,0,0/8, cache fields omitted -> the documented default
//   0/0), turn2/step3 (220,0,0/12), turn3/step1 (50,0,0/10). Sum(input+cache_read+cache_write)
//   = 120+360+210+220+50 = 960; sum(cache_read) = 150; sum(output) = 100. These are the exact
//   figures assertion 5/6 pin below -- purely a fact about the fixture's own numbers, not about
//   real wall-clock timing, which is why they are asserted as exact TEXT rather than only as an
//   inequality (unlike the duration figures, which the daemon's real elapsed time determines and
//   which this file only ever compares relationally, never against a literal number).
//
// FIX PASS (2026-09-04), all three of Task 9's own deliberately-unfabricated assertions now
// real, each with the citation that used to block it:
//
//   - Assertion 4 ("the approval step's tool span carries the wait split") had no step to test
//     against because `b1` was originally `echo trace-session`, and `echo` is unconditionally
//     allowlisted -- an `Allow` decision never appends `ApprovalRequested`
//     (`crates/core/src/orchestrator.rs:85`'s own comment: "No `ApprovalRequested` — nothing was
//     asked"), so no tool call in the ORIGINAL fixture ever produced the
//     `ApprovalRequested`/`ApprovalDecided` pair `approvalSplitFraction` (`ui/traceLanes.ts`)
//     needs to draw a wait split at all. `b1`'s command is now `date`, which genuinely asks (this
//     file's own header doc above) -- the fixture now has exactly one step that asks, exactly one
//     approval to answer, and exactly one tool span whose inline `style.background` carries
//     `approvalGradientCss`'s `repeating-linear-gradient` hatch.
//   - Assertion 9's "prose-only query finds nothing" half. observability.md §4.5 states plainly
//     "we do not [index full assistant prose]"; `projection/trace.ts`'s `assistant_message` case
//     used to fold the row's own (truncated) text into the SAME search entry as the "assistant"
//     keyword, so a query built from real prose would have FOUND the row instead of finding
//     nothing. That fold is removed (`trace.ts`'s own fix-pass comment at the `assistant_message`
//     case) and pinned at layer 1 by `trace.test.ts`'s own new prose-exclusion test. Below, the
//     query is `wrapping` -- a real word from turn 3's own prose ("Wrapping up the session.",
//     this file's THE FIXTURE section above) that appears in no tool name, no path, no argument
//     and no turn/step number anywhere in this plan, so it is a genuine prose-only probe, not a
//     nonsense string that would have found nothing either way.
//   - Assertion 11's scroll-position half. `ui/App.tsx`'s `middleBody` used to be
//     `view === "trace" ? <TracePane .../> : <Transcript .../>` -- two DIFFERENT component types
//     at the same JSX slot, which forces React to unmount the whole outgoing subtree on every
//     switch regardless of any `key` (`key` only disambiguates siblings of the SAME type).
//     `ui/Transcript.tsx`'s own hook-owning wrapper resets `atBottomRef` to `true` on every fresh
//     mount and its arrival effect fires on that same first render, so the freshly-mounted
//     transcript always snapped back to the live edge, regardless of where the reader had
//     scrolled. `middleBody` now mounts BOTH components always and toggles the DOM `hidden`
//     attribute on the inactive one (`ui/App.tsx`'s own `middleBody` doc), so the browser's own
//     scroll position on the never-unmounted `<section>` survives with no application mechanism
//     at all -- observability.md §4.1's claim ("the tab preserves scroll position... with no
//     mechanism at all") is now true of the DOM, not only of the store. Tested below by scrolling
//     the transcript away from the live edge before ever clicking Trace, then confirming
//     `scrollTop` is byte-identical after the round trip back. The COMPOSER draft half of
//     assertion 11 was always real (`composer` is a sibling of `middleBody`, not a branch of it)
//     and stays exactly as it was.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const TRACE_SESSION_PLAN = join(HERE, "..", "plans", "trace-session.json");

async function submit(page: import("@playwright/test").Page, text: string): Promise<void> {
  const composer = page.getByRole("textbox", { name: "message" });
  await expect(composer).toBeVisible();
  await composer.fill(text);
  await composer.press("Enter");
}

/** `submit()` followed by a wait for the turn it starts to finish -- but NOT a bare
 * `expect(root).toHaveAttribute("data-turn", "idle")`, because "idle" is ALSO `data-turn`'s
 * value the instant before this call, so that assertion's own auto-retrying FIRST check can
 * pass on a DOM that has not yet painted this submit's own `turn: "running"` transition at
 * all -- a genuine race against React's own commit, wider under load, not a slow-daemon problem
 * (`runtime/reducer.ts`'s own `turnIsRunning` doc: `data-turn`'s source of truth is `state.turn
 * === "running" || state.turnRunning`, set the instant `turn/submit` is DISPATCHED, but the DOM
 * only reflects it once React actually renders). A false-early pass here is not cosmetic: the
 * NEXT composer submit reads `turnIsRunning` as still true (this turn's own `turn/submit` reply
 * has genuinely not landed yet) and routes as `turn/steer` instead of a fresh `turn/submit`
 * (`reducer.ts`'s `submit_turn`, Branch 2) -- silently folding what was meant to be the NEXT
 * turn's own text into THIS turn's transcript as inert steering content, on a scripted daemon
 * that pops one `TurnPlan` per `turn/submit` and ignores steered text entirely. That is exactly
 * how a later turn's own tool calls (and this fixture's one genuine approval) never get
 * scripted at all -- not merely late. Waiting for `"running"` FIRST closes the race: unlike
 * `"idle"`, `"running"` is never the value already sitting in the DOM before this submit, so
 * Playwright's own auto-retry cannot pass on stale content -- it has to observe the real
 * transition, the same condition-based-waiting discipline as every other wait in this file
 * (Constraint 23: no sleep, ever). */
async function submitAndAwaitIdle(page: import("@playwright/test").Page, text: string): Promise<void> {
  const root = page.locator("[data-conn]");
  await submit(page, text);
  await expect(root).toHaveAttribute("data-turn", "running", { timeout: 15_000 });
  await expect(root).toHaveAttribute("data-turn", "idle", { timeout: 15_000 });
}

/** Parses `ui/toolStats.ts`'s own `formatDuration` output back into milliseconds -- the four
 * shapes that function can produce (`toolStats.ts:35-53`): `"123ms"`, `"12s"`, `"1m05s"`,
 * `"1h05m"`. Used only for RELATIONAL comparisons below (`steps > LLM`, `sum >= union`) -- never
 * to pin an exact duration, which real wall-clock time makes non-deterministic by design (this
 * file's own header doc draws the same line between the purely-structural figures it asserts as
 * exact text and the timing figures it only ever compares). */
function parseFormattedDuration(text: string): number {
  const ms = /^(\d+)ms$/.exec(text);
  if (ms?.[1] !== undefined) {
    return Number(ms[1]);
  }
  const hm = /^(\d+)h(\d+)m$/.exec(text);
  if (hm?.[1] !== undefined && hm[2] !== undefined) {
    return (Number(hm[1]) * 3600 + Number(hm[2]) * 60) * 1000;
  }
  const ms2 = /^(\d+)m(\d+)s$/.exec(text);
  if (ms2?.[1] !== undefined && ms2[2] !== undefined) {
    return (Number(ms2[1]) * 60 + Number(ms2[2])) * 1000;
  }
  const s = /^(\d+)s$/.exec(text);
  if (s?.[1] !== undefined) {
    return Number(s[1]) * 1000;
  }
  throw new Error(`could not parse a formatDuration string: ${text}`);
}

test.describe("trace: cold load, before any turn is submitted (assertion 1)", () => {
  test("the tab strip is present with two tabs, data-view starts \"transcript\"", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: TRACE_SESSION_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");
      await expect(root).toHaveAttribute("data-view", "transcript");

      const tablist = page.getByRole("tablist", { name: "view" });
      await expect(tablist).toBeVisible();
      const tabs = tablist.getByRole("tab");
      await expect(tabs).toHaveCount(2);
      await expect(page.getByRole("tab", { name: "Transcript" })).toHaveAttribute("aria-selected", "true");
      await expect(page.getByRole("tab", { name: "Trace" })).toHaveAttribute("aria-selected", "false");
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("trace: the full session, driving Task 7's trace-session.json (assertions 2-11)", () => {
  test("three turns in, the trace tab renders the strip, the step list, the honest footer figures, search, export and the switch back", async ({
    page,
  }) => {
    const daemon = await spawnDaemon({ plan: TRACE_SESSION_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      // ---- Assertion 2 (part 1): submit the plan's three turns from the Transcript view, each
      // to completion before the next -- QueueIngredients pops one TurnPlan per turn/submit
      // regardless of the composer's own text, so the exact words sent do not matter.
      // `submitAndAwaitIdle` (its own doc above), not a bare submit-then-idle-wait: this is
      // turn 1 of a FRESH session, whose `data-turn` starts "idle" -- exactly the value this
      // wait is looking FOR, so a bare wait can pass on that untouched default before the turn
      // it is meant to confirm has even painted its own "running" transition (that function's
      // own doc has the full mechanism, and it is the real cause of this test's own load-only
      // flake: a false-early pass here makes the NEXT submit steer into THIS turn instead of
      // starting turn 2, which is why turn 2's own approval below could go missing entirely
      // rather than merely arrive late).
      await submitAndAwaitIdle(page, "read the files");

      // Turn 2's own step 2 (`b1`, the `date` call) genuinely asks -- this file's own header doc
      // on THE FIXTURE above -- so this submit does not reach `data-turn="idle"` on its own; a
      // real approval modal appears first, answered exactly the way `compaction.spec.ts`/
      // `mcp.spec.ts` answer theirs. Unlike either of those two flows, THIS turn's own step 1
      // (`r2`, the read of a path that does not exist -- THE FIXTURE above) is a real tool
      // failure that has to run, resolve and hand back a `ToolResult` before step 2 is even
      // dispatched, so reaching `data-approval="open"` here costs a full extra step round trip
      // neither `compaction.spec.ts`'s nor `mcp.spec.ts`'s own first-step approvals pay for.
      // Under a loaded 4-worker run that extra round trip can outrun Playwright's default 5s
      // `expect` timeout on its own, which is exactly what `compaction.spec.ts`'s own multi-step
      // waits (`{ timeout: 15_000 }`, its own convention for "more than one real daemon round
      // trip must land first") already price in -- matched here on both this wait and the
      // `data-turn idle` wait immediately after answering it, never with a sleep (Constraint 23).
      // This wait is safe as a bare "open" check (unlike the "idle" waits above/below): "open"
      // is never `data-approval`'s pre-submission value, so there is no stale default for
      // Playwright's own auto-retry to fall for.
      await submit(page, "check the file and run a command");
      await expect(root).toHaveAttribute("data-approval", "open", { timeout: 15_000 });
      const dialog = page.getByRole("dialog", { name: "approval required" });
      await expect(dialog).toBeVisible();
      await expect(dialog.locator('[data-approval-role="tool-name"]')).toContainText("bash");
      await page.getByRole("button", { name: /allow once/ }).click();
      await expect(root).toHaveAttribute("data-approval", "none");
      await expect(root).toHaveAttribute("data-turn", "idle", { timeout: 15_000 });

      // `submitAndAwaitIdle` again, for the same reason as turn 1's own call above: `data-turn`
      // is genuinely "idle" (turn 2 just finished) the instant before this submit too, so a bare
      // wait for "idle" here carries the identical false-early-pass risk.
      await submitAndAwaitIdle(page, "wrap up");

      // Assertion 11 (composer half, set up here so the draft survives everything below): a
      // draft typed but never sent.
      const composer = page.getByRole("textbox", { name: "message" });
      const DRAFT = "a draft that must survive switching tabs";
      await composer.fill(DRAFT);
      await expect(composer).toHaveValue(DRAFT);

      // Assertion 11 (scroll half, set up here so the single Transcript -> Trace -> Transcript
      // round trip this test already makes is the one real switch this checks against): a small
      // viewport guarantees six assistant turns' worth of content genuinely overflows it (a
      // full-size 1280x720 window is not reliably shorter than this fixture's transcript), then
      // the reader scrolls away from the live edge BEFORE ever clicking Trace.
      await page.setViewportSize({ width: 900, height: 480 });
      const transcriptSection = page.getByRole("list", { name: "transcript" });
      await expect(transcriptSection).toBeVisible();
      const overflowPx = await transcriptSection.evaluate((el) => el.scrollHeight - el.clientHeight);
      expect(overflowPx).toBeGreaterThan(0); // something to actually scroll away from
      const scrollTopAtLiveEdge = await transcriptSection.evaluate((el) => el.scrollTop);
      expect(scrollTopAtLiveEdge).toBeGreaterThan(0); // follow-live already parked it at the bottom
      await transcriptSection.evaluate((el) => {
        el.scrollTop = 0;
      });
      await expect.poll(() => transcriptSection.evaluate((el) => el.scrollTop)).toBe(0);

      // ---- Assertion 2 (part 2): click Trace, data-view flips.
      await page.getByRole("tab", { name: "Trace" }).click();
      await expect(root).toHaveAttribute("data-view", "trace");
      const tracePane = page.locator("[data-trace-pane]");
      await expect(tracePane).toBeVisible();

      // ---- Assertion 3: the strip renders three lanes; the Tools lane holds two overlapping
      // spans for the parallel step (r1/g1); the failed read's span (r2) carries
      // data-trace-error="true", and it is the ONLY one that does.
      await expect(page.locator('[data-trace-lane="input"]')).toHaveCount(1);
      await expect(page.locator('[data-trace-lane="model"]')).toHaveCount(1);
      await expect(page.locator('[data-trace-lane="tools"]')).toHaveCount(1);

      const toolSpans = page.locator('[data-trace-span="tool"]');
      await expect(toolSpans).toHaveCount(4); // r1, g1, r2, b1

      const overlapExists = await page.evaluate(() => {
        const rects = Array.from(document.querySelectorAll('[data-trace-span="tool"]')).map((el) => el.getBoundingClientRect());
        for (let i = 0; i < rects.length; i++) {
          for (let j = i + 1; j < rects.length; j++) {
            const a = rects[i];
            const b = rects[j];
            if (a === undefined || b === undefined) {
              continue;
            }
            if (a.left < b.right && b.left < a.right) {
              return true;
            }
          }
        }
        return false;
      });
      expect(overlapExists).toBe(true); // r1 and g1, dispatched via the same std::thread::scope batch

      await expect(page.locator('[data-trace-span="tool"][data-trace-error="true"]')).toHaveCount(1); // r2 only

      // ---- Assertion 4: `b1`'s tool span (the `date` call, the one step in this fixture that
      // genuinely asked -- this file's own header doc) carries the wait split, drawn as an
      // inline `style.background` (`ui/TraceTimeline.tsx`'s own `approvalGradientCss` call, never
      // a `data-*` attribute of its own) whose `repeating-linear-gradient` hatch is exactly the
      // marker `approvalGradientCss` mixes in and NOTHING else in this codebase produces. Every
      // other tool span in this fixture (`r1`/`g1`/`r2`) never asked, so this is the only one.
      const toolSpanBackgrounds = await toolSpans.evaluateAll((els) => els.map((el) => (el as HTMLElement).style.background));
      const waitSplitSpans = toolSpanBackgrounds.filter((background) => background.includes("repeating-linear-gradient"));
      expect(waitSplitSpans).toHaveLength(1);

      // ---- Assertion 5: the footer figures' text. `turns`/`steps` are structural counts (exact
      // regardless of real timing); `stepMs`/`llmMs`/`toolUnionMs` are real elapsed time, so
      // they are compared relationally, never against a literal number.
      await expect(page.locator('[data-trace-figure="turns"]')).toHaveText("3 turns");
      await expect(page.locator('[data-trace-figure="steps"]')).toHaveText("6 steps");

      const stepsFigure = page.locator('[data-trace-figure="stepMs"]');
      await expect(stepsFigure).toBeVisible();
      const stepsText = (await stepsFigure.textContent()) ?? "";
      const stepsMs = parseFormattedDuration(stepsText.replace(/^steps\s+/, ""));

      // `llmMs` is gated `stats.llmMs > 0` (`ui/TraceStats.tsx`'s own `buildRegisters`, honoring
      // observability.md §4.6: "0 is a claim, not an honest reading" -- a zero-duration group does
      // not render at all rather than printing "LLM 0ms"). Against a REAL scripted-daemon
      // subprocess (this file's own header doc: no code path here is mocked beyond the model
      // itself), turn1/step2's own model interval `[RequestStarted.at, AssistantMessage.at]` --
      // THE FIXTURE section above -- can genuinely compute to exactly 0ms on a fast machine: the
      // daemon answers before the clock (millisecond resolution) ticks over. That is not a
      // regression to hide by asserting it never happens; it is the fixture being faster than the
      // clock can see. The strict "steps > LLM" regression §0.1 exception 2 exists to catch is
      // already pinned at layer 1 (`trace.test.ts`), where the interval is hand-built and
      // deterministic -- the same same-shaped substitution this plan already makes for the tool
      // union just below. So here: assert the figure honestly, in whichever state it lands.
      const llmFigure = page.locator('[data-trace-figure="llmMs"]');
      const llmFigureCount = await llmFigure.count();
      if (llmFigureCount > 0) {
        await expect(llmFigure).toBeVisible();
        const llmText = (await llmFigure.textContent()) ?? "";
        const llmMs = parseFormattedDuration(llmText.replace(/^LLM\s+/, ""));
        expect(stepsMs).toBeGreaterThanOrEqual(llmMs);
      } else {
        // The honest reading of a 0ms model interval: no `llmMs` figure at all, not a "LLM 0ms"
        // that would misstate a measurement the clock could not actually resolve.
        await expect(page.locator('[data-trace-figure="llmMs"]')).toHaveCount(0);
      }

      // Tool union: printed as `tools {union}`, deliberately NOT strict against the sum (this
      // plan's own §0.1 substitution -- the strict inequality is pinned at layer 1,
      // `trace.test.ts`'s union-strictly-less-than-sum test; the two speculation-safe calls here
      // settle in sub-millisecond real time against a scripted daemon, so union == sum == a
      // small number is the honest outcome, not a flake). The sum is available only in the
      // hover -- read it back from `title` rather than the visible text.
      //
      // `toolUnionMs` is gated `stats.toolUnionMs > 0` the same way `llmMs` is (`buildRegisters`
      // above), and is exposed to the identical sub-millisecond hazard: r1/g1's own overlapping
      // interval (THE FIXTURE section above) can also settle at exactly 0ms against a fast
      // scripted daemon, in which case the figure honestly does not render rather than printing
      // "tools 0ms" -- so this reads the figure's presence first, the same branch shape as the
      // `llmMs` figure just above.
      const toolFigure = page.locator('[data-trace-figure="toolUnionMs"]');
      const toolFigureCount = await toolFigure.count();
      if (toolFigureCount > 0) {
        await expect(toolFigure).toBeVisible();
        const toolText = (await toolFigure.textContent()) ?? "";
        const unionMs = parseFormattedDuration(toolText.replace(/^tools\s+/, ""));
        const toolTitle = (await toolFigure.getAttribute("title")) ?? "";
        const sumMatch = /\(([^ ]+) summed across concurrent calls, ([^ ]+) of actual elapsed time\)/.exec(toolTitle);
        expect(sumMatch).not.toBeNull();
        const sumMs = parseFormattedDuration(sumMatch?.[1] ?? "");
        const unionFromTitleMs = parseFormattedDuration(sumMatch?.[2] ?? "");
        expect(unionFromTitleMs).toBe(unionMs);
        expect(sumMs).toBeGreaterThanOrEqual(unionMs); // union <= sum, deliberately not strict here
      } else {
        // Same honest-zero reading as `llmMs`: no `toolUnionMs` figure at all, not a "tools 0ms"
        // the clock could not actually resolve.
        await expect(page.locator('[data-trace-figure="toolUnionMs"]')).toHaveCount(0);
      }

      // ---- Assertion 6: the no-usage step (turn1/step1) makes unreportedRequests exactly 1, and
      // the cache figure still prints a real percent from the five steps that DID report --
      // 150 / 960, which is 16 rounded (`roundedPercent`'s own integer arithmetic, not a float).
      const cacheFigure = page.locator('[data-trace-figure="cache"]');
      await expect(cacheFigure).toHaveText("cache 16%");
      await expect(cacheFigure).toHaveAttribute(
        "title",
        "1 request excluded — the provider reported no usage — measured by the harness, from the event log",
      );

      // Purely structural, so exact text is safe here too (§3.2's "already computed" token fold).
      await expect(page.locator('[data-trace-figure="tokens"]')).toHaveText("960 in · 100 out");

      // ---- Assertion 7: Duration off -> equal span widths, step list unchanged.
      const rowSeqsBefore = await page.locator("[data-trace-row]").evaluateAll((els) => els.map((el) => el.getAttribute("data-seq")));
      const durationChip = page.getByRole("button", { name: "Duration", exact: true });
      await expect(durationChip).toHaveAttribute("aria-pressed", "true");
      await durationChip.click();
      await expect(durationChip).toHaveAttribute("aria-pressed", "false");

      const widths = await page.locator("[data-trace-span]").evaluateAll((els) => els.map((el) => el.getBoundingClientRect().width));
      expect(widths.length).toBeGreaterThan(0);
      const first = widths[0] ?? 0;
      for (const w of widths) {
        expect(Math.abs(w - first)).toBeLessThan(0.5); // same widthPercent -> same rendered px, up to sub-pixel rounding
      }
      const rowSeqsAfterDuration = await page.locator("[data-trace-row]").evaluateAll((els) => els.map((el) => el.getAttribute("data-seq")));
      expect(rowSeqsAfterDuration).toEqual(rowSeqsBefore);

      // ---- Assertion 8: Turns and Calls collapse/expand the list, and never change the strip.
      const spanSeqsBefore = await page.locator("[data-trace-span]").evaluateAll((els) => els.map((el) => el.getAttribute("data-seq")));

      const turnsChip = page.getByRole("button", { name: "Turns", exact: true });
      await expect(turnsChip).toHaveAttribute("aria-pressed", "false");
      await turnsChip.click();
      await expect(turnsChip).toHaveAttribute("aria-pressed", "true");
      // Every turn in this fixture holds more than one row, so all three collapse into a summary.
      await expect(page.locator('[data-trace-row="turn_summary"]')).toHaveCount(3);
      await expect(page.locator('[data-trace-row="input"], [data-trace-row="assistant"], [data-trace-row="tool"], [data-trace-row="turn_end"]')).toHaveCount(0);
      const spanSeqsAfterTurns = await page.locator("[data-trace-span]").evaluateAll((els) => els.map((el) => el.getAttribute("data-seq")));
      expect(spanSeqsAfterTurns).toEqual(spanSeqsBefore);
      await turnsChip.click(); // back to expanded
      await expect(turnsChip).toHaveAttribute("aria-pressed", "false");
      await expect(page.locator('[data-trace-row="turn_summary"]')).toHaveCount(0);

      const callsChip = page.getByRole("button", { name: "Calls", exact: true });
      await expect(callsChip).toHaveAttribute("aria-pressed", "false");
      await callsChip.click();
      await expect(callsChip).toHaveAttribute("aria-pressed", "true");
      await expect(page.locator('[data-trace-row="tool"]')).toHaveCount(0); // r1, g1, r2, b1 all hidden
      await expect(page.locator('[data-trace-row="assistant"]')).toHaveCount(6); // untouched by this chip
      const spanSeqsAfterCalls = await page.locator("[data-trace-span]").evaluateAll((els) => els.map((el) => el.getAttribute("data-seq")));
      expect(spanSeqsAfterCalls).toEqual(spanSeqsBefore);
      await callsChip.click(); // back to expanded
      await expect(callsChip).toHaveAttribute("aria-pressed", "false");

      // ---- Assertion 9: search filters rows and dims non-matching spans; a prose-only query --
      // real prose, per §4.5's exclusion, not a nonsense string that would find nothing either
      // way -- finds nothing and the empty state says what search covers.
      const searchBox = page.getByPlaceholder("search steps");
      await searchBox.fill("grep");
      const stepsList = page.getByRole("list", { name: "trace steps" });
      await expect(stepsList.getByRole("listitem")).toHaveCount(1); // only g1's own tool row matches
      await expect(page.locator('[data-trace-row="tool"]', { hasText: "grep" })).toBeVisible();
      // The strip dims everything that did not match: exactly one span (g1's) reads "true".
      await expect(page.locator('[data-search-match="true"]')).toHaveCount(1);
      const dimmedCount = await page.locator('[data-search-match="false"]').count();
      const totalSpanCount = await page.locator("[data-trace-span]").count();
      expect(dimmedCount).toBe(totalSpanCount - 1);

      // `wrapping` is a real word from turn 3's own prose ("Wrapping up the session.", THE
      // FIXTURE section above) -- it names no tool, no path, no argument and no turn/step number
      // anywhere in this plan, so this is a genuine prose-only probe: before the fix pass,
      // `projection/trace.ts` folded assistant text into the index and this query would have
      // FOUND turn 3's row instead of finding nothing.
      await searchBox.fill("wrapping");
      await expect(stepsList).toContainText(
        "no step matches · search covers step metadata, tool names, arguments and results — not message text",
      );
      await searchBox.fill(""); // clear, restoring the full list for what follows
      await expect(stepsList.getByRole("listitem").first()).toBeVisible();

      // ---- Assertion 10: Session log downloads a .jsonl whose first line decodes as an Event
      // with seq 0.
      const downloadPromise = page.waitForEvent("download");
      await page.getByRole("button", { name: "Session log ⤓" }).click();
      const download = await downloadPromise;
      expect(download.suggestedFilename()).toMatch(/\.jsonl$/);
      const savedPath = await download.path();
      expect(savedPath).not.toBeNull();
      const contents = readFileSync(savedPath as string, "utf8");
      const firstLine = contents.split("\n")[0] ?? "";
      const firstEvent = JSON.parse(firstLine) as { seq: number };
      expect(firstEvent.seq).toBe(0);

      // ---- Assertion 11: switching back to Transcript preserves the composer draft AND the
      // scroll position the reader left before ever clicking Trace (this file's own header doc
      // has the mechanism -- both `Transcript` and `TracePane` stayed mounted the whole time,
      // toggling `hidden`, never remounted).
      await page.getByRole("tab", { name: "Transcript" }).click();
      await expect(root).toHaveAttribute("data-view", "transcript");
      await expect(composer).toHaveValue(DRAFT);
      // A remount would reset `atBottomRef` to `true` and the arrival effect would snap straight
      // back to the live edge (`ui/Transcript.tsx`'s own "Fresh true/false on EVERY MOUNT" doc) --
      // staying at the exact position the reader scrolled to, rather than jumping back to
      // `scrollTopAtLiveEdge`, is the proof nothing remounted.
      await expect.poll(() => transcriptSection.evaluate((el) => el.scrollTop)).toBe(0);
    } finally {
      await daemon.stop();
    }
  });
});
