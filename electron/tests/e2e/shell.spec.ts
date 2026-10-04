// Layer 2 -- THE milestone (electron-shell-plan.md Task 5; electron-shell.md §9.2). One spec
// file, one test, four assertions in the order spec §9.2 states them, against the REAL
// `hephaestus` binary (never `crates/gateway/examples/scripted_daemon.rs` -- spec §9.2's own
// "the spawn seam is the only thing the shell owns", §9.4).
//
// **On `_electron.launch`'s `args`.** Design spec §9.2 and the plan both write the shape as
// `_electron.launch({ args: ["."], cwd: <temp project> })`. Taken completely literally, that
// breaks: Playwright resolves Electron's own executable via `require("electron/index.js")` and
// spawns it with `cwd: options.cwd`, and Electron itself resolves a RELATIVE app-path argument
// (`"."`) against that same spawned process's OS working directory
// (`playwright-core/lib/coreBundle.js`'s `Electron.launch`, read while wiring this file) --
// there is only ONE process-level cwd here, and `main.js` (Task 4) also reads it directly via
// `process.cwd()` to decide which project's daemon to spawn (spec §2.5, the load-bearing
// property this whole test proves). Those two uses of "cwd" cannot both be the temp project
// directory: if `cwd` is the temp project directory (required for §2.5), a LITERAL `"."` would
// have Electron look for `package.json` inside the temp project directory, find nothing, and
// silently fall back to Electron's own default app -- not this shell, no daemon spawned, every
// assertion below vacuous. The fix is mechanical, not a design change: pass the ABSOLUTE path to
// `electron/` itself as `args[0]` (exported as `ELECTRON_APP_DIR` by `./harness.js`), which
// Electron resolves the same way regardless of `cwd`, while `cwd` stays the temp project
// directory for `main.js`'s own `process.cwd()` read. This is exactly what `npm --prefix
// electron start`'s `electron .` does when a human runs it FROM `electron/` -- here the test
// runner's own cwd is `electron/` too (`npm --prefix electron run e2e`), but the spawned
// Electron process's cwd must be the temp project instead, so the app path has to be spelled
// out instead of inherited.
import { existsSync } from "node:fs";

import { expect, test } from "@playwright/test";
import { _electron as electron } from "playwright";

import {
  createTempProject,
  ELECTRON_APP_DIR,
  isProcessAlive,
  listProjectDatabases,
  readProjectRegistryRecord,
  teardownTempProject,
} from "./harness.js";

// `web/src/constants.ts`'s `DATA_ATTRIBUTES.connection` (`"data-conn"`) and the value the
// client's own connection supervisor actually writes to it. NOTE, recorded rather than silently
// worked around (the same discipline `web/tests/e2e/first-light.spec.ts` already applies to
// this exact mismatch): both electron-shell-plan.md's Task 5 text and electron-shell.md §9.2's
// own prose paraphrase this as `data-conn` reading `"live"`. The LIVE TREE's
// `ConnectionStatus["type"]` (built in an earlier web-client-plan.md batch, unchanged by this
// task's own file list) uses `"connected"` instead -- `runtime/supervisor.ts`'s internal
// six-phase vocabulary does use `"live"`, but `statusFor` projects it onto the smaller,
// pre-existing `ConnectionStatus` vocabulary the DOM attribute actually carries. This assertion
// matches what `data-conn` ACTUALLY reads, not the prose's paraphrase of it.
const EXPECTED_CONNECTED_VALUE = "connected";

test.describe("the electron shell, end to end", () => {
  test("the seam, first light, an unprivileged renderer, and a real teardown", async () => {
    const project = createTempProject();
    // Everything from here down is wrapped in this outer `finally` -- found by hand while
    // wiring this file: `electron.launch()` itself can throw (it did, the first time this test
    // ran here, against an Electron binary that had not finished installing), and BEFORE this
    // fix that left `project`'s temp project/state directories on disk forever, because nothing
    // between `createTempProject()` and the inner `try` below ever ran a teardown. The outer
    // `finally`'s own call is deliberately IDEMPOTENT with the explicit one assertion 4 makes on
    // the happy path (`teardownTempProject` is safe to call twice -- a missing registry record
    // or an already-removed tree is not an error, see its own doc) -- this is the safety net,
    // not a replacement for asserting the real thing.
    try {
      const consoleErrors: string[] = [];
      let daemonPid: number | null = null;
      let electronApp: import("playwright").ElectronApplication | undefined;

      try {
        // `project.env` (harness.js) carries this launch's own `HEPH_STATE_DIR` AND its own
        // `HEPH_ELECTRON_USER_DATA`: the shell's recent-projects list is written to a fresh temp
        // directory, never into the real `~/Library/Application Support/hephaestus-electron/`.
        electronApp = await electron.launch({
          args: [ELECTRON_APP_DIR],
          cwd: project.projectDir,
          env: project.env,
        });
        const page = await electronApp.firstWindow();
        page.on("console", (message) => {
          if (message.type() === "error") {
            consoleErrors.push(message.text());
          }
        });
        page.on("pageerror", (error) => consoleErrors.push(String(error)));

        // ---------------------------------------------------------------------------------
        // Assertion 1 -- the seam: the window's URL origin equals the registry's own endpoint
        // port, proving the shell went THROUGH `hephaestus gui` and the registry rather than
        // around them (Global Constraint 6, spec §9.2 test 1).
        // ---------------------------------------------------------------------------------
        // Polled on the ORIGIN alone, never the full URL: `web/src/runtime/secret.ts` reads
        // the `#k=...` fragment once and strips it via `history.replaceState` before the first
        // render (spec §3.1), which can happen before this poll ever runs. The origin --
        // scheme, host, port -- is untouched by that strip, so this races nothing.
        await expect
          .poll(() => {
            try {
              return new URL(page.url()).origin;
            } catch {
              return null;
            }
          })
          .toMatch(/^http:\/\/127\.0\.0\.1:\d+$/);

        const origin = new URL(page.url()).origin;
        const originPort = origin.match(/:(\d+)$/)?.[1];
        expect(originPort, `could not extract a port from origin ${origin}`).toBeTruthy();

        const record = readProjectRegistryRecord(project);
        daemonPid = record.pid;
        const endpointPort = record.endpoint.match(/:(\d+)$/)?.[1];
        expect(endpointPort, `could not extract a port from endpoint ${record.endpoint}`).toBeTruthy();

        expect(originPort).toBe(endpointPort);

        // ---------------------------------------------------------------------------------
        // Assertion 2 -- first light, through the shell (spec §0 measurement 2, §3.3, §9.2
        // test 2). If this fails, F1 fired (a header Chromium sent tripped the fence) -- STOP
        // and report it as a finding for `gateway`; do not adjust a header in the shell.
        // ---------------------------------------------------------------------------------
        const connLocator = page.locator(`[data-conn]`);
        await expect(connLocator).toHaveAttribute("data-conn", EXPECTED_CONNECTED_VALUE);
        expect(consoleErrors, `console errors: ${consoleErrors.join(" | ")}`).toEqual([]);

        // ---------------------------------------------------------------------------------
        // Assertion 3 -- the renderer is not privileged (spec §5.1, §5.2, §9.2 test 3).
        // Asserted from the side that matters: no preload was ever registered (`window.js`
        // sets no `preload` key at all), so there is no bridge to name -- the three globals
        // spec §9.2 names explicitly, PLUS a shape check over every one of `window`'s own
        // property names rather than a fixed denylist of one.
        // ---------------------------------------------------------------------------------
        // `globalThis`, not `window`: `electron/tsconfig.json` deliberately carries no
        // `"dom"` lib (this crate's own comment: main-process code has no DOM globals to
        // disambiguate from `"node"`'s), and `globalThis` -- part of the ES2023 lib, not DOM
        // -- IS `window` in a browser's main realm, so this needs no cast and no lib change
        // to type-check.
        const privileged = await page.evaluate(() => {
          const g = globalThis as unknown as Record<string, unknown>;
          return {
            requireType: typeof g["require"],
            processType: typeof g["process"],
            moduleType: typeof g["module"],
            ownKeys: Object.getOwnPropertyNames(globalThis),
          };
        });
        expect(privileged.requireType).toBe("undefined");
        expect(privileged.processType).toBe("undefined");
        expect(privileged.moduleType).toBe("undefined");

        // "Enumerate window's own non-standard keys and assert the set is empty of anything
        // the shell could have added" (spec §9.2 test 3) -- the shape check, not one name. A
        // NAMED global a preload/contextBridge would plausibly use, case-insensitively:
        // Node's own globals (`require`/`process`/`module`/`global`/`Buffer`/`__dirname`/
        // `__filename`) and anything naming Electron's own bridging vocabulary (`electron*`,
        // `ipcRenderer`, `contextBridge`, `remote`). A diff against a second, vanilla
        // Chromium `window` (rather than a pattern) was considered and rejected: Playwright's
        // own bundled Chromium and Electron 42's embedded Chromium are two independently-
        // versioned builds with no promise of an identical experimental-API surface, so a raw
        // key-set diff would fail on ordinary Chromium version drift as readily as on a real
        // preload leak -- a false positive this assertion must not have. The pattern below is
        // what `window.js`'s own "no preload key at all" (spec §5.2) makes exhaustive: the
        // ONLY way a shell-added global could reach this renderer at all is a preload calling
        // `contextBridge.exposeInMainWorld`, and every precedent for that in the corpus
        // (electron-shell.md §5.2's own table: opencode, hermes, grok-bot) names its bridge
        // after exactly one of these words.
        const suspiciousPattern =
          /^(require|module|process|global|buffer|__dirname|__filename|electron\w*|ipcrenderer|contextbridge|remote)$/i;
        const suspicious = privileged.ownKeys.filter((key) => suspiciousPattern.test(key));
        expect(suspicious, `suspicious window keys: ${suspicious.join(", ")}`).toEqual([]);
      } finally {
        // Closing the Electron app quits the SHELL process only (spec §4.2: "the shell never
        // stops the daemon") -- the daemon `hephaestus gui` started is not this process's
        // child (spec §2.2), so it is still running after this `close()` and `daemonPid`
        // (captured above, before this runs) is what assertion 4 signals below. `electronApp`
        // may be `undefined` here if `electron.launch` itself never returned.
        if (electronApp !== undefined) {
          await electronApp.close();
        }
      }

      // -----------------------------------------------------------------------------------
      // Assertion 4 -- teardown is real (spec §9.2 test 4). The daemon outlives the shell
      // that started it (proven by asserting it is still alive right here, immediately after
      // `electronApp.close()`, before this harness does anything to it) -- and this harness's
      // own explicit teardown, not app exit, is what must end it. A leaked daemon fails this
      // test rather than slowly filling the machine, mirroring
      // `web/tests/e2e/first-light.spec.ts`'s own teardown-proof flow.
      // -----------------------------------------------------------------------------------
      expect(daemonPid, "no registry record was ever read for this project").not.toBeNull();
      const pid = daemonPid as number;
      expect(isProcessAlive(pid), "the daemon must still be running after the shell alone quits").toBe(true);

      // The default database lives in the state directory, not the project folder (state-dir.md
      // §1): exactly one `<stateDir>/projects/<key>/hephaestus.db`, and none beside the
      // project's own files. Both hold only against a binary built with the state-dir change; an
      // older one fails here by design.
      expect(
        listProjectDatabases(project.stateDir),
        `hephaestus gui should have opened exactly one ${project.stateDir}/projects/<key>/hephaestus.db ` +
          "as the default database (state-dir.md §1)",
      ).toHaveLength(1);
      expect(
        existsSync(`${project.projectDir}/hephaestus.db`),
        "hephaestus gui must not leave a hephaestus.db in the project folder (state-dir.md §1)",
      ).toBe(false);

      await teardownTempProject(project);

      expect(isProcessAlive(pid), "a leaked daemon must fail this test, not slowly fill the machine").toBe(false);
      expect(existsSync(project.stateDir), "the temp HEPH_STATE_DIR must be removed").toBe(false);
      expect(existsSync(project.projectDir), "the temp project directory must be removed").toBe(false);
    } finally {
      // Safety net, not the assertion itself -- see the comment on the outer `try` above.
      await teardownTempProject(project);
    }
  });
});
