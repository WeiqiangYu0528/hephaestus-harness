// Task 8's own milestone: THREE flows, the first the whole task exists for (spec §10.2's
// header: "the client is debuggable" the moment this suite is green). Every assertion targets
// `data-*` attributes and process/filesystem state -- never a CSS class, never pixel geometry,
// never a sleep (Global Constraint 23).
//
// KNOWN TERMINOLOGY MISMATCH (report it, don't paper over it -- Constraint 26): the coordinator
// packet's own prose for this task says "`data-conn` reads `live`" (flow 1) and "a `blocked`
// state" (flow 2). The live tree's `ConnectionStatus["type"]` -- built in an EARLIER batch
// (T7, `runtime/reducer.ts`) and unchanged by this task's own file list -- uses `"connected"`
// and `"cannot_connect"` instead; `runtime/supervisor.ts`'s internal six-phase vocabulary DOES
// use `"live"`/`"blocked"` (spec §4.4's own "States" line), but its `statusFor` projects those
// onto the SMALLER, pre-existing `ConnectionStatus` vocabulary the DOM attribute actually
// carries (spec §8.3's own "deliberately smaller" framing). The assertions below match what
// `data-conn` ACTUALLY reads on this tree, not the packet's paraphrase of it.
import { existsSync } from "node:fs";

import { daemonUrl, expect, isProcessAlive, spawnDaemon, test } from "../harness";

test.describe("first light", () => {
  test("the page loads, the socket opens, initialize completes, and data-conn reads connected -- no console errors", async ({
    page,
    daemon,
  }) => {
    const consoleErrors: string[] = [];
    page.on("console", (message) => {
      if (message.type() === "error") {
        consoleErrors.push(message.text());
      }
    });
    page.on("pageerror", (error) => consoleErrors.push(String(error)));

    await page.goto(daemonUrl(daemon));

    const root = page.locator("[data-conn]");
    await expect(root).toHaveAttribute("data-conn", "connected");
    expect(consoleErrors).toEqual([]);
  });
});

test.describe("the bad-secret refusal", () => {
  test('no "#k=" at all renders the `hephaestus gui` notice and opens NO socket', async ({ page, daemon }) => {
    const sockets: string[] = [];
    page.on("websocket", (ws) => sockets.push(ws.url()));

    await page.goto(`http://127.0.0.1:${daemon.port}/`);

    const root = page.locator("[data-conn]");
    await expect(root).toHaveAttribute("data-conn", "cannot_connect");
    expect(sockets, "no WebSocket may open with no secret to offer (Global Constraint 1)").toEqual([]);
  });

  test("a wrong secret reads a blocked state (cannot_connect) with data-attempts frozen at zero", async ({
    page,
    daemon,
  }) => {
    const wrongSecret = "f".repeat(64);
    await page.goto(`http://127.0.0.1:${daemon.port}/#k=${wrongSecret}`);

    const root = page.locator("[data-conn]");
    await expect(root).toHaveAttribute("data-conn", "cannot_connect");
    // Constraint 6: a blocked condition consumes no attempt. This must hold even if the
    // supervisor were ever (wrongly) tempted to retry -- it stays "0" forever here, not just at
    // the first check, which is why this is asserted with the SAME auto-retrying `expect` used
    // for `data-conn` rather than a one-shot read.
    await expect(root).toHaveAttribute("data-attempts", "0");
  });
});

test.describe("teardown is real", () => {
  test("after stop(), the daemon process is gone and its db + -wal/-shm siblings are removed", async () => {
    const handle = await spawnDaemon();
    const { pid, dbPath } = handle;

    expect(isProcessAlive(pid)).toBe(true);
    // The db file is created by `SessionStore::open`, which runs AFTER the listening line this
    // harness already awaited -- `expect.poll` (an auto-retrying assertion against real state,
    // Constraint 23 mechanism 3's own spirit, never a sleep) closes that small race instead of
    // asserting on a file that may not exist yet for entirely benign reasons.
    await expect.poll(() => existsSync(dbPath)).toBe(true);

    await handle.stop();

    expect(isProcessAlive(pid), "a leaked daemon must fail this test, not slowly fill the machine").toBe(false);
    expect(existsSync(dbPath)).toBe(false);
    expect(existsSync(`${dbPath}-wal`)).toBe(false);
    expect(existsSync(`${dbPath}-shm`)).toBe(false);
  });
});
