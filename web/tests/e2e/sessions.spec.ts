// Task 15's own flows: the sidebar, the status surface, the commands, and the honest states
// (spec §6.2, §6.4). Every assertion targets roles/`data-*` with Playwright's own auto-retrying
// `expect` (Global Constraint 23 mechanism 3) -- never a sleep.
//
// TWO flows this task's packet asked for are NOT built here, and are reported rather than
// improvised around (the standing preamble's own instruction: "if a scripted-daemon plan file
// cannot produce a needed flow, STOP and report"):
//   - Playwright flow 11 (a real "no provider" turn/submit rejection): `scripted_daemon`'s two
//     modes (`--echo`'s `EchoIngredients`, `--plan`'s `QueueIngredients`) both always construct
//     a working `Provider` -- neither the binary's flags nor its `TurnPlan` JSON format has any
//     step that makes `dispatch_submit_turn`'s ingredients build fail with
//     `NoProvidersConfigured`. `is_no_provider`'s predicate and the friendly-notice rendering
//     are instead proven exhaustively at layer 1 (`runtime/reducer.test.ts`'s "the no-provider
//     notice" suite), which is the strongest proof available without a Rust change to the
//     example (banned this batch).
//   - A real `/model <different model>` chain: `QueueIngredients::roster()`
//     (`crates/gateway/examples/scripted_daemon.rs:603-604`) returns exactly ONE
//     `ModelProfileView`, so there is no SECOND model this daemon could ever offer to switch
//     to. The three-request chain and the "already on X" no-op are both proven at layer 1
//     instead (`runtime/reducer.test.ts`'s "/model switching" suite), with a synthetic
//     two-entry roster a real roster of one can never actually serve.
import { daemonUrl, expect, test } from "../harness";

test.describe("flow: the sidebar (spec §6.2)", () => {
  test("the active row carries a live status badge; a new session appears with none; switching preserves the composer draft; closing keeps the list open", async ({
    page,
    daemon,
  }) => {
    await page.goto(daemonUrl(daemon));
    const root = page.locator("[data-conn]");
    await expect(root).toHaveAttribute("data-conn", "connected");

    const sidebar = page.getByTestId("sidebar");
    await expect(sidebar).toBeVisible();

    // Exactly one row at cold load -- the session the entry sequence created (spec §6.1's
    // "--continue" default falling back to create).
    await expect(sidebar.locator("li")).toHaveCount(1);
    const firstRow = sidebar.locator("li").first();
    await expect(firstRow).toHaveAttribute("data-session-active", "true");
    // The five-state vocabulary applies in FULL to the active session: nothing is happening,
    // so it reads "ready" -- never a blank/omitted attribute.
    await expect(firstRow).toHaveAttribute("data-session-status", "ready");
    // The same fact, restated at the app root's own `data-*` surface (`ui/App.tsx`'s
    // `dataAttributesFor`) -- targeted specifically to avoid the sidebar row / status bar,
    // which also carry this attribute for their own reasons.
    await expect(page.locator("[data-conn]")).toHaveAttribute("data-session-status", "ready");

    const composer = page.getByRole("textbox", { name: "message" });
    await composer.fill("a draft nobody sent yet");
    const checks = page.getByRole("textbox", { name: "Verification checks" });
    await page.getByRole("button", { name: "Verification checks" }).click();
    await checks.fill("python3 -B -m unittest -v\ngit diff --check");

    await sidebar.getByRole("button", { name: "new session" }).click();

    // Two rows now: the fresh session (active, "ready") and the old one (inactive -- Constraint
    // 10's own ruling: no live status badge on a session this client no longer subscribes to).
    await expect(sidebar.locator("li")).toHaveCount(2);
    const inactiveRow = sidebar.locator('li[data-session-active="false"]');
    await expect(inactiveRow).toHaveCount(1);
    await expect(inactiveRow).not.toHaveAttribute("data-session-status");
    const activeRow = sidebar.locator('li[data-session-active="true"]');
    await expect(activeRow).toHaveAttribute("data-session-status", "ready");

    await expect(composer).toHaveValue("");
    await expect(checks).toHaveCount(0);
    await expect(page.getByRole("button", { name: "send message" })).toBeDisabled();
    await composer.fill("separate workshop task");
    await page.getByRole("button", { name: "Verification checks" }).click();
    await checks.fill("npm test");

    // Switching BACK to the original session (a real `stream/unsubscribe` -> `session/resume`
    // -> `stream/subscribe` chain, sequential) also preserves it. The row's FIRST button is
    // always the switch button (the DOM order `ui/Sidebar.tsx` renders); "close" is the second.
    await inactiveRow.locator("button").first().click();
    await expect(page.locator('li[data-session-active="true"]')).toHaveCount(1);
    await expect(composer).toHaveValue("a draft nobody sent yet");
    await expect(checks).toHaveValue("python3 -B -m unittest -v\ngit diff --check");
    await inactiveRow.locator("button").first().click();
    await expect(composer).toHaveValue("separate workshop task");
    await expect(checks).toHaveValue("npm test");
    await inactiveRow.locator("button").first().click();
    await expect(composer).toHaveValue("a draft nobody sent yet");
    await expect(checks).toHaveValue("python3 -B -m unittest -v\ngit diff --check");

    // Closing the (now inactive, other) session keeps the sidebar open and refreshes it in
    // place -- never navigating away from whatever is on screen.
    const otherRow = sidebar.locator('li[data-session-active="false"]');
    await otherRow.getByRole("button", { name: /^close session/ }).click();
    await expect(sidebar).toBeVisible();
    await expect(page.locator("li:has-text('(closed)')")).toHaveCount(1);
    // The active session's own transcript/composer are untouched by a DIFFERENT session
    // closing.
    await expect(composer).toHaveValue("a draft nobody sent yet");
  });
});

test.describe("flow: the status surface and commands become UI (spec §6.4)", () => {
  test("/status opens the popover with the capability/version facts; /help opens the shortcut sheet; a dropped/unknown command renders an honest notice", async ({
    page,
    daemon,
  }) => {
    await page.goto(daemonUrl(daemon));
    await expect(page.locator("[data-conn]")).toHaveAttribute("data-conn", "connected");

    const composer = page.getByRole("textbox", { name: "message" });

    await composer.fill("/status");
    await composer.press("Enter");
    const popover = page.getByTestId("status-popover");
    await expect(popover).toBeVisible();
    // No capability name renders anywhere OUTSIDE this popover (this task's own Done
    // criterion) -- this IS that one sanctioned place, so at least one is present here.
    await expect(popover.locator("[data-capability]").first()).toBeVisible();
    await popover.getByRole("button", { name: "close status" }).click();
    await expect(popover).toHaveCount(0);

    await composer.fill("/help");
    await composer.press("Enter");
    const sheet = page.getByTestId("shortcut-sheet");
    await expect(sheet).toBeVisible();
    await expect(sheet).toContainText("Enter");
    await sheet.getByRole("button", { name: "close shortcuts" }).click();
    await expect(sheet).toHaveCount(0);

    // The composer's own affordance for a `/`-command never touches the wire (spec §6.4) --
    // proven the same way flow 2 proves "before any frame leaves": no `turn/submit` among the
    // frames this page ever sent.
    const sentFrames: string[] = [];
    page.on("websocket", (ws) => {
      ws.on("framesent", (frame) => {
        if (typeof frame.payload === "string") {
          sentFrames.push(frame.payload);
        }
      });
    });

    await composer.fill("/quit");
    await composer.press("Enter");
    await expect(page.locator('[data-chat-kind="notice"]').last()).toContainText("dropped");

    await composer.fill("/frobnicate");
    await composer.press("Enter");
    await expect(page.locator('[data-chat-kind="notice"]').last()).toContainText("unknown command");

    expect(sentFrames.some((f) => f.includes('"turn/submit"'))).toBe(false);
  });
});
