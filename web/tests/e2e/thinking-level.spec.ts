// T4b's end-to-end proof, the thinking-level picker (the T4b brief; user ruling 2026-10-06:
// "Picker in composer: a small control beside the model picker, showing the levels the model
// reports ... Per session, changeable between turns."): the chip against a REAL `scripted_daemon`.
// WRITTEN AND NOT RUN by the agent that wrote it (the standing rule: the coordinator runs the e2e
// suite alone, once, and the Rust half, T4a, was unfinished at the time).
//
// WHAT THE DAEMON GIVES IT: `QueueIngredients::roster()` (`crates/gateway/examples/scripted_daemon.rs`)
// now lists TWO models. `scripted-daemon`, the default every session starts on, reports the levels
// the maintainer's own local model reports -- `none`, `low`, `medium`, `xhigh`, default `medium`,
// so the picker reads "Default · Medium, Off, Low, Medium, Extra high" -- and `scripted-plain`
// reports none. Switching to the second is possible against this daemon although `build()` ignores
// its model argument, because `session/create { model }` stores the name it is given and the client
// reads `SessionSummary::model` back from that. (This is the second roster entry that
// `entry.spec.ts` and `sessions.spec.ts` record as missing in their headers; their wording about a
// one-entry roster is now stale.) The server refuses a `turn/submit` whose `effort` the session's
// model does not list, so the first test also proves the level it sends is one the daemon accepts.
//
// THE PLAN: `skill-invocation.json`, borrowed only for its shape -- one scripted turn of plain text,
// no tool call and no approval, and `when_exhausted: panic` after it, so each daemon here takes
// exactly ONE `turn/submit`. The default fixture's `echo.json` scripts no turn at all.
//
// "RELOAD" IS A FRESH LOAD OF THE DAEMON'S URL, not `page.reload()`: the page strips the secret from
// its address after reading it once (`runtime/secret.ts`), so reloading that address could never
// connect (`permission-modes.spec.ts` explains this at length). A fresh load keeps the origin, so it
// keeps `localStorage`, and the entry sequence resumes the only open session, so the per-session
// key finds the choice again.
//
// Hooks read (all from `ui/ThinkingChip.tsx` and `ui/ModelChip.tsx`): the chip is the button named
// "thinking level" with `data-thinking="<level or default>"` and the text "Thinking" / "Thinking:
// Low"; its menu is the `menu` named "thinking level"; each row is a `menuitemradio` named by its
// label. No sleeps (Global Constraint 23): every wait is an auto-retrying `expect`.
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";
import { submitAndAwaitIdle } from "./helpers";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const ONE_TURN_PLAN = join(HERE, "..", "plans", "skill-invocation.json");

/** `params` of the frame if it is a `turn/submit` request, else `null`. */
function turnSubmitParams(payload: string): Record<string, unknown> | null {
  try {
    const frame: unknown = JSON.parse(payload);
    if (typeof frame === "object" && frame !== null && "method" in frame && frame.method === "turn/submit" && "params" in frame) {
      const { params } = frame;
      return typeof params === "object" && params !== null ? (params as Record<string, unknown>) : null;
    }
  } catch {
    // Not JSON-RPC text: not a frame this spec is looking for.
  }
  return null;
}

test.describe("the thinking-level picker", () => {
  test("choose Low, send a message: the turn/submit frame carries it, and a fresh load keeps it", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: ONE_TURN_PLAN });
    try {
      // Every outgoing WebSocket frame, as text -- the wire evidence for what the message carried.
      const sentFrames: string[] = [];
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

      // The model lists levels, so the chip is there, on Default.
      const chip = page.getByRole("button", { name: "thinking level", exact: true });
      await expect(chip).toBeVisible();
      await expect(chip).toHaveAttribute("data-thinking", "default");
      await expect(chip).toHaveText("Thinking");

      // Its menu: Default (with what the model does by default), then the levels in the roster's order.
      await chip.click();
      const menu = page.getByRole("menu", { name: "thinking level", exact: true });
      await expect(menu).toBeVisible();
      const rows = menu.getByRole("menuitemradio");
      await expect(rows).toHaveText(["Default · Medium", "Off", "Low", "Medium", "Extra high"]);
      await expect(menu.getByRole("menuitemradio", { name: "Default", exact: true })).toHaveAttribute("aria-checked", "true");

      // Choose Low: the menu closes and the chip says so.
      await menu.getByRole("menuitemradio", { name: "Low", exact: true }).click();
      await expect(menu).toHaveCount(0);
      await expect(chip).toHaveAttribute("data-thinking", "low");
      await expect(chip).toHaveText("Thinking: Low");

      // Send a message and let its turn finish: the outgoing `turn/submit` carries the level.
      await submitAndAwaitIdle(page, "hello");
      await expect
        .poll(() => sentFrames.some((payload) => turnSubmitParams(payload) !== null))
        .toBe(true);
      const submits = sentFrames.flatMap((payload) => {
        const params = turnSubmitParams(payload);
        return params === null ? [] : [params];
      });
      expect(submits).toHaveLength(1);
      expect(submits[0]).toMatchObject({ effort: "low" });
      expect(sentFrames.some((payload) => payload.includes('"turn/submit"') && payload.includes('"effort":"low"'))).toBe(true);

      // A fresh load of the same URL (see this file's header): the choice came back from `localStorage`.
      await page.goto(daemonUrl(daemon));
      await expect(root).toHaveAttribute("data-conn", "connected");
      await expect(chip).toBeVisible();
      await expect(chip).toHaveText("Thinking: Low");
      await expect(chip).toHaveAttribute("data-thinking", "low");
    } finally {
      await daemon.stop();
    }
  });

  test("a model that lists no levels shows no chip, and a session started anew is back on Default", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: ONE_TURN_PLAN });
    try {
      await page.goto(daemonUrl(daemon));
      await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");

      const chip = page.getByRole("button", { name: "thinking level", exact: true });
      const modelChip = page.locator("[data-model-chip]");
      await expect(chip).toBeVisible();

      // Leave a choice on this session, so "back on Default" below proves something.
      await chip.click();
      await page.getByRole("menu", { name: "thinking level", exact: true }).getByRole("menuitemradio", { name: "Low", exact: true }).click();
      await expect(chip).toHaveAttribute("data-thinking", "low");

      // Switch to the model that lists none, through the model chip: pick its row, confirm "start new session".
      await modelChip.click();
      await page.locator('[data-model-row="scripted-plain"]').click();
      await page.getByRole("button", { name: "start new session", exact: true }).click();
      await expect(modelChip).toContainText("scripted-plain");
      await expect(chip).toHaveCount(0);

      // And back to the first: the chip returns, and the new session did not inherit the other's Low.
      await modelChip.click();
      await page.locator('[data-model-row="scripted-daemon"]').click();
      await page.getByRole("button", { name: "start new session", exact: true }).click();
      await expect(modelChip).toContainText("scripted-daemon");
      await expect(chip).toBeVisible();
      await expect(chip).toHaveAttribute("data-thinking", "default");
      await expect(chip).toHaveText("Thinking");
    } finally {
      await daemon.stop();
    }
  });
});
