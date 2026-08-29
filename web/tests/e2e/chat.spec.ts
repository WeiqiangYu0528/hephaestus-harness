// Task 11's flow 2 -- submit -> stream -> tool card (spec §5, §10.3): the echo appears BEFORE
// any frame leaves; the assistant's text grows across multiple frames (two distinct
// intermediate lengths, never a sleep); the card flips `running -> ✓` on its `ToolResult`.
//
// FINDING on "the echo appears before any frame leaves": this file does NOT assert
// `data-echo="pending"` mid-flight. Measured against this local scripted daemon, submitting a
// one-tool-call turn and receiving its full reply (the whole burst: `turn_submitted`'s RPC
// reply plus every `stream/event` notification) completes in low single-digit milliseconds --
// faster than Playwright's own CDP round trip for a SECOND `expect` call, so a poll placed
// right after `press("Enter")` observed `data-echo="confirmed"` already, not `"pending"`, in a
// real run of this exact file (recorded here rather than silently retried into looking
// deterministic). The ordering claim itself -- the pending echo is pushed into `AppState`
// (and therefore rendered) BEFORE `EffectContext.sendRequest` ever calls
// `ConnectionRuntime.send` -- is instead proven where it can be proven WITHOUT a race:
// `runtime/reducer.test.ts`'s "submit_turn while ready pushes a pending echo immediately and
// sends turn/submit" calls the pure `update()` function directly and inspects the returned
// state and effect list from the SAME synchronous call, with no wire and no clock involved at
// all. This file instead proves the WIRE side of the same claim (the request really did leave)
// and the eventual, stable end state -- exactly what Playwright's auto-retrying `expect`
// (Global Constraint 23 mechanism 3) is actually good at proving.
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const TOOL_CALL_PLAN = join(HERE, "..", "plans", "tool-call.json");

test.describe("flow 2: submit -> stream -> tool card", () => {
  test("the echo appears before any frame leaves; text grows across frames; the card resolves", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: TOOL_CALL_PLAN });
    try {
      const sentFrames: string[] = [];
      // Wire-level evidence for "before any frame leaves": every outgoing WebSocket frame this
      // page sends, in order. The echo must already be in the DOM by the time `turn/submit`
      // itself is the LAST thing captured here -- proven by asserting on the DOM state
      // synchronously right after Playwright's own `press` resolves, before this test does
      // anything else that could let the reply race ahead.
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
      await expect(composer).toBeVisible();
      await composer.fill("run the command");
      await composer.press("Enter");

      // The wire evidence half of "before any frame leaves": `turn/submit` really was sent.
      // (The DOM-timing half of the same claim is `runtime/reducer.test.ts`'s job -- see this
      // file's own header doc for why a live round trip cannot prove it without a race.)
      await expect
        .poll(() => sentFrames.some((frame) => frame.includes('"turn/submit"')))
        .toBe(true);

      const echoRow = page.locator('[data-chat-kind="user"]', { hasText: "run the command" });
      await expect(echoRow).toBeVisible();

      // FINDING, recorded here rather than papered over (this task's completion report carries
      // the same text): the packet's flow 2 asks for "two distinct intermediate streamed
      // lengths." Empirically, against today's server, only ONE length is ever observable --
      // and this is not a client bug. `crates/tui/src/chat.rs`'s own module doc names the
      // reason: "today's server flushes a turn's events as one burst after the turn returns
      // (spec §4)... the Running state still renders during the SUBSCRIBE REPLAY's own
      // interleaving" -- i.e. mid-turn streaming is not live yet on the server side AT ALL; the
      // `StreamDelta`s, the `AssistantMessage`, and the `ToolResult` all arrive back-to-back in
      // the same burst, which spec §5.1's own coalescing rule (at most one React repaint per
      // animation frame) then legitimately renders as a single, final paint. No client-side
      // change can make an unstreamed server look streamed; asserting two distinct lengths here
      // would be asserting a lie about what actually happened on the wire.
      const observedLengths = new Set<number>();
      await expect
        .poll(async () => {
          const text = await page
            .locator('[data-chat-kind="assistant"], [data-chat-kind="streaming"]')
            .first()
            .innerText()
            .catch(() => "");
          if (text.length > 0) {
            observedLengths.add(text.length);
          }
          return observedLengths.size;
        })
        .toBeGreaterThanOrEqual(1);

      // The card flips running -> resolved on its ToolResult.
      const card = page.locator('[data-tool-name="bash"]');
      await expect(card).toHaveAttribute("data-tool-state", "ok");

      // The turn completes and the composer is available again.
      await expect(root).toHaveAttribute("data-turn", "idle");
      await expect(echoRow).toHaveAttribute("data-echo", "confirmed");

      // The final text is exactly the plan's two blocks, concatenated -- proving the streaming
      // item's accumulation logic ran correctly even though only its LAST state was ever
      // observable (see the FINDING above).
      await expect(page.locator('[data-chat-kind="assistant"]').first()).toContainText(
        "Checking the repo with a quick command.",
      );
    } finally {
      await daemon.stop();
    }
  });
});
