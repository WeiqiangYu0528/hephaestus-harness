// The two composer helpers every spec in this directory had its own private copy of, hoisted
// into one module (2026-09-21, the Playwright triage after concurrent-turns-plan.md Tasks 4-8
// landed). `submit` was already byte-identical in eight files; `submitAndAwaitIdle` existed in
// exactly one (`trace.spec.ts`, added 2026-09-04 after this race cost that file a real failure)
// and is what the rest of them turned out to need too, once every serve-driven daemon started
// threading its turns.
//
// This is a helper module, not a spec: Playwright's own runner collects `*.spec.ts`, so a file
// named `helpers.ts` beside them is imported, never executed as a test file of its own.
import { expect } from "../harness";

/** Fills the composer and presses Enter. Deliberately does NOT await the submission's own
 * outcome: `turn/submit`'s reply is not an observable this spec suite ever waits on directly
 * (see {@link submitAndAwaitIdle} for the reason), and every assertion that follows a `submit`
 * polls DOM/journal-derived state through Playwright's auto-retrying `expect` instead. */
export async function submit(page: import("@playwright/test").Page, text: string): Promise<void> {
  const composer = page.getByRole("textbox", { name: "message" });
  await expect(composer).toBeVisible();
  await composer.fill(text);
  await composer.press("Enter");
}

/** {@link submit} followed by a wait for the turn it starts to actually FINISH -- and never a
 * bare `expect(root).toHaveAttribute("data-turn", "idle")`, because `"idle"` is ALSO
 * `data-turn`'s value immediately BEFORE the submit, so that assertion's own auto-retrying first
 * check can pass on the stale value without the turn having run at all.
 *
 * The race was already real on 2026-09-04 (this helper's original home, `trace.spec.ts`), as a
 * race against React's own commit: `data-turn` derives from `turnIsRunning`
 * (`web/src/runtime/reducer.ts`), which goes true the instant `turn/submit` is DISPATCHED, but
 * the DOM only reflects it once React renders. **concurrent-turns-plan.md Tasks 4-8 widened that
 * window from "one React commit" to "one network round trip plus however long the daemon takes
 * to start the turn"**: `Response::TurnSubmitted` is emitted at ACCEPTANCE now, before the turn
 * runs (docs/design/concurrent-turns.md §2.4), so this client's own slot (`state.turn`) returns
 * to `"idle"` while the turn is still ahead of it, and the only honest "a turn is running"
 * signal left is the `turn_started` JOURNAL event -- which has not arrived yet. `data-turn` is
 * therefore genuinely `"idle"` for a measurable stretch AFTER a submit and BEFORE the turn
 * starts, and a spec that waits only for `"idle"` can sail straight through it.
 *
 * A false-early pass is never cosmetic. The next composer submit lands while the first turn is
 * genuinely still running, and takes one of two wrong paths: `turn/steer` if Steering is served
 * (`reducer.ts`'s `submit_turn`, Branch 2 -- silently folding the NEXT turn's text into THIS
 * turn as inert steering content, on a scripted daemon that pops one `TurnPlan` per
 * `turn/submit` and ignores steered text entirely), or a queued line if it is not. Either way
 * the later turn's own scripted tool calls and approvals never happen.
 *
 * Waiting for `"running"` FIRST closes it: unlike `"idle"`, `"running"` is never the value
 * already sitting in the DOM before this submit, so Playwright's auto-retry cannot pass on stale
 * content -- it has to observe the real transition. Condition-based waiting throughout; no
 * sleep, ever (Constraint 23). */
export async function submitAndAwaitIdle(page: import("@playwright/test").Page, text: string): Promise<void> {
  const root = page.locator("[data-conn]");
  await submit(page, text);
  await expect(root).toHaveAttribute("data-turn", "running", { timeout: 15_000 });
  await expect(root).toHaveAttribute("data-turn", "idle", { timeout: 15_000 });
}
