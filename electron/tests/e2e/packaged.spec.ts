// Layer 2, the PACKAGED path (mac-app-plan.md Task 8; mac-app.md §8.2). `shell.spec.ts` (Task 5
// of electron-shell-plan.md) already proves the dev-run shape (`electron .` from a project
// directory) end to end; this spec exercises the same three properties -- the seam, first light,
// an unprivileged renderer -- against the BUILT `.app`'s own executable
// (`Hephaestus.app/Contents/MacOS/Hephaestus`), plus two things unique to packaging: that
// `resolveBinary`'s bundled rung (mac-app.md §5.1) is the one actually resolved at runtime, not
// merely correct on paper, and that the native menu (mac-app-plan.md Task 3/6/7) installs the
// same way it does in the dev-run form.
//
// Prerequisite, run by hand before this spec (mac-app.md §5.2's three-command sequence,
// mac-app-plan.md Task 8's own text): `cargo build --release -p hephaestus-cli`, then
// `npm --prefix web run build`, then `CSC_IDENTITY_AUTO_DISCOVERY=false npm --prefix electron
// run dist`. This spec does NOT run that build itself (unlike mac-app.md §8.2 item 1's original
// sketch of a spec-owned `electron-builder --dir` step) -- it fails loudly, with a message naming
// the missing path and the exact commands to run, mirroring `harness.js`'s own
// `resolveTestBinary` precedent ("fail loudly, never skip") rather than silently invoking a
// multi-minute packaging build as a side effect of `npm run e2e`. Kept as a SEPARATE npm script
// (`e2e:packaged`, `electron/package.json`) rather than folded into the default `e2e` glob for
// the same reason `electron-shell.md` §9.4 already gives for not chaining a build into
// `playwright.config.ts`'s own `globalSetup`: a multi-minute packaging step has no business
// running on every ordinary `npm run e2e` a developer invokes while iterating on the dev-run
// shell.
//
// CSC_IDENTITY_AUTO_DISCOVERY=false -- CARRIED FROM TASK 5, recorded here and in
// `docs/design/mac-app.md` §6.1: this build machine's login Keychain holds an "Apple Development"
// identity, which `electron-builder` auto-discovers and tries to sign with by default, failing on
// the (at the time) missing `build/entitlements.mac.plist`. Verified against
// https://www.electron.build/docs/features/code-signing/code-signing-mac/ (fetched while wiring
// this task): `CSC_IDENTITY_AUTO_DISCOVERY=false` with no `CSC_*` variable set is one of
// electron-builder's own two documented unsigned-build recipes (the other, `mac.identity: null`
// baked into `electron-builder.yml` itself, was rejected here because it would ALSO suppress the
// maintainer's own env-var-driven signing flow mac-app.md §6.2 already documents -- a config-level
// `identity: null` overrides `CSC_NAME` at signing time, where an env-var-only override does not).
// Setting it only on the INVOKING shell's environment (not baked into `electron/package.json`'s
// `dist` script) is what keeps §6.2's own `npm --prefix electron run dist` command, run with
// `CSC_NAME`/`APPLE_ID`/etc. set and `CSC_IDENTITY_AUTO_DISCOVERY` left unset, working unmodified
// for the maintainer's opt-in signed build.
//
// On `_electron.launch`'s `cwd` option with `executablePath` set: mac-app.md §8.2 item 3's own
// text asserts "the built app has no cwd argument the way `_electron.launch({ args: [...] })`
// supplies one" and proposes an `HEPH_PACKAGED_TEST_PROJECT_DIR` env-only escape hatch read by
// `main.js`. MEASURED BY HAND while wiring this file (a throwaway probe script, not assumed):
// `_electron.launch({ executablePath, cwd, env })` DOES honor `cwd` for a packaged executable --
// Playwright spawns the given `executablePath` with `options.cwd` exactly as it does for the
// Electron-resolved case `shell.spec.ts` uses, and `process.cwd()` read back inside the launched
// app matched the temp project directory exactly. This spec therefore uses the SAME `cwd`
// mechanism `shell.spec.ts` already uses (rung 1 of `main.js`'s `runLaunchSequence`, mac-app.md
// §5.4) rather than adding a new `main.js`-read env var -- which also keeps this task's file list
// to `electron/tests/**`/`electron/playwright.config.ts`/`electron/package.json` scripts only, as
// briefed, with zero changes under `electron/src/`. mac-app.md §8.2 item 3's text is therefore
// corrected here rather than followed literally; the design doc's own prose should be amended to
// match on a future documentation pass (not this task's file list).
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { join, resolve } from "node:path";

import { expect, test } from "@playwright/test";
import { _electron as electron } from "playwright";

import {
  isProcessAlive,
  listProjectDatabases,
  makeTempDir,
  makeTempUserDataDir,
  readProjectRegistryRecord,
  REPO_ROOT,
  teardownTempProject,
} from "./harness.js";

/** `docs/design/mac-app.md` §2.1's product name, §1.1's `mac-arm64` output directory (the host
 * architecture -- §5.3 rules v1 arm64-only, and this machine is Apple Silicon). */
const APP_PATH = resolve(REPO_ROOT, "electron", "dist", "mac-arm64", "Hephaestus.app");
const EXECUTABLE_PATH = join(APP_PATH, "Contents", "MacOS", "Hephaestus");
/** mac-app.md §5.2: `extraResources` places the bundled binary here -- the exact path
 * `resolveBinary`'s bundled rung (mac-app.md §5.1) checks via `packaging.resourcesPath`. */
const BUNDLED_BINARY_PATH = join(APP_PATH, "Contents", "Resources", "bin", "hephaestus");

/** `web/src/constants.ts`'s `DATA_ATTRIBUTES.connection` value, the same one `shell.spec.ts`
 * asserts (see that file's own comment on why this is `"connected"`, not the design prose's
 * `"live"` paraphrase). */
const EXPECTED_CONNECTED_VALUE = "connected";

/** `menu.js`'s `menuTemplate` top-level labels, in order (App / File / Edit / Session / Approve /
 * View / Help) -- proving the SAME menu shape installs against the packaged executable as against
 * the dev-run one, without re-testing `menuTemplate` itself (already covered by `menu.test.js`
 * under plain `node --test`). */
const EXPECTED_TOP_LEVEL_MENU_LABELS = ["Hephaestus", "File", "Edit", "Session", "Approve", "View", "Help"];

test.describe("the packaged .app, end to end", () => {
  test.beforeAll(() => {
    if (!existsSync(EXECUTABLE_PATH)) {
      throw new Error(
        `the packaged app is missing at ${EXECUTABLE_PATH} -- build it first: ` +
          "`cargo build --release -p hephaestus-cli`, then `npm --prefix web run build`, then " +
          "`CSC_IDENTITY_AUTO_DISCOVERY=false npm --prefix electron run dist` (mac-app.md §5.2, " +
          "this file's own header comment on why CSC_IDENTITY_AUTO_DISCOVERY is set on the " +
          "invoking shell rather than baked into the `dist` script)",
      );
    }
    if (!existsSync(BUNDLED_BINARY_PATH)) {
      throw new Error(
        `the packaged app exists but has no bundled binary at ${BUNDLED_BINARY_PATH} -- the ` +
          "`extraResources` copy (mac-app.md §5.2) did not run; rebuild with `npm --prefix " +
          "electron run dist`",
      );
    }
  });

  test("the seam, first light, an unprivileged renderer, the bundled binary, and the native menu", async () => {
    const projectDir = makeTempDir("packaged-project");
    const stateDir = makeTempDir("packaged-state");
    // This launch's own Electron `userData` (2026-10-04): the recent-projects list lands here, not in
    // the real `~/Library/Application Support/hephaestus-electron/` the installed app uses. Only a
    // build whose `main.js` reads `HEPH_ELECTRON_USER_DATA` honors it, so rebuild the `.app`
    // (`npm --prefix electron run dist`) after pulling that change, or this spec still writes there.
    const userDataDir = makeTempUserDataDir();
    // `TempProject`-shaped enough for `teardownTempProject` (it reads only `.projectDir`/
    // `.stateDir`/`.userDataDir`) without going through `createTempProject`, which would set
    // `$HEPHAESTUS_BIN` -- this test's whole point is proving the BUNDLED rung wins with no such
    // override present.
    const project = { projectDir, stateDir, userDataDir };

    // `env` is `process.env` MINUS `$HEPHAESTUS_BIN` -- deliberately deleted, not just "not set
    // here": this task's own gate command runs `npm --prefix electron run e2e` with
    // `$HEPHAESTUS_BIN` exported for `shell.spec.ts`'s sake, and that same exported variable would
    // otherwise leak into this packaged app's environment too and win rung 1 of `resolveBinary`
    // (mac-app.md §5.1), silently making this "prove the bundled rung" test prove nothing of the
    // kind.
    const env: Record<string, string> = {};
    for (const [key, value] of Object.entries(process.env)) {
      if (value !== undefined && key !== "HEPHAESTUS_BIN") {
        env[key] = value;
      }
    }
    env.HEPH_STATE_DIR = stateDir;
    env.HEPH_ELECTRON_USER_DATA = userDataDir;

    try {
      const consoleErrors: string[] = [];
      let daemonPid: number | null = null;
      let electronApp: import("playwright").ElectronApplication | undefined;

      try {
        electronApp = await electron.launch({
          executablePath: EXECUTABLE_PATH,
          cwd: projectDir,
          env,
          // Playwright's own `launch()` default timeout (30s) bounds only the process-spawn-to-
          // first-CDP-connection window; `playwright.packaged.config.ts`'s 720s test timeout is
          // the OUTER bound, but a first-launch Gatekeeper stall (the coordinator's own brief:
          // "may stall ~10 min") happens INSIDE this call, before the test body's own timeout
          // clock would otherwise be the only thing standing between a slow launch and a
          // spurious failure -- overridden to match.
          timeout: 660_000,
        });
        const page = await electronApp.firstWindow();
        page.on("console", (message) => {
          if (message.type() === "error") {
            consoleErrors.push(message.text());
          }
        });
        page.on("pageerror", (error) => consoleErrors.push(String(error)));

        // ---------------------------------------------------------------------------------
        // Assertion 1 -- the seam (shell.spec.ts assertion 1, same reasoning, packaged path).
        // ---------------------------------------------------------------------------------
        await expect
          .poll(
            () => {
              try {
                return new URL(page.url()).origin;
              } catch {
                return null;
              }
            },
            { timeout: 45_000 },
          )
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
        // Assertion 2 -- first light (shell.spec.ts assertion 2, same reasoning).
        // ---------------------------------------------------------------------------------
        const connLocator = page.locator(`[data-conn]`);
        await expect(connLocator).toHaveAttribute("data-conn", EXPECTED_CONNECTED_VALUE);
        expect(consoleErrors, `console errors: ${consoleErrors.join(" | ")}`).toEqual([]);

        // ---------------------------------------------------------------------------------
        // Assertion 3 -- the renderer is not privileged (shell.spec.ts assertion 3, same
        // reasoning and same pattern/shape check).
        // ---------------------------------------------------------------------------------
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
        const suspiciousPattern =
          /^(require|module|process|global|buffer|__dirname|__filename|electron\w*|ipcrenderer|contextbridge|remote)$/i;
        const suspicious = privileged.ownKeys.filter((key) => suspiciousPattern.test(key));
        expect(suspicious, `suspicious window keys: ${suspicious.join(", ")}`).toEqual([]);

        // ---------------------------------------------------------------------------------
        // Assertion 4 -- the BUNDLED binary was the one actually resolved and spawned, not
        // merely present on disk (mac-app.md §5.1's third rung, mac-app-plan.md Task 5). No
        // stderr line or new global exists to report `resolveBinary`'s `source` (`gui.js`'s
        // `spawnGui` emits NO console output on any path by design -- Global Constraint 3's
        // "the simplest way to guarantee nothing logs the secret is to never log anything at
        // all"), so this reads the OS's own record of what was actually exec'd: `ps`'s full
        // command line for the daemon's own pid (captured from the registry record above),
        // which `child_process.spawn(command, args, ...)` sets to `command` verbatim when
        // `command` is an absolute path -- exactly what the bundled rung returns
        // (`resolveBinary`'s `checkedBundledPath`, mac-app.md §5.1), as opposed to the bare
        // string `"hephaestus"` the PATH rung would spawn.
        // ---------------------------------------------------------------------------------
        const daemonPidForPs = daemonPid as number;
        const psOutput = execFileSync("ps", ["-p", String(daemonPidForPs), "-o", "command="], {
          encoding: "utf8",
        }).trim();
        expect(
          psOutput.startsWith(BUNDLED_BINARY_PATH),
          `expected the daemon (pid ${daemonPidForPs}) to have been spawned from the bundled ` +
            `binary at ${BUNDLED_BINARY_PATH}, but its command line was: "${psOutput}"`,
        ).toBe(true);

        // ---------------------------------------------------------------------------------
        // Assertion 5 -- the native menu installed (mac-app-plan.md Task 3/6/7), against the
        // packaged app's own main process, not re-testing `menuTemplate`'s content (already
        // covered by `menu.test.js`).
        // ---------------------------------------------------------------------------------
        const menuLabels = await electronApp.evaluate(({ Menu }) => {
          const applied = Menu.getApplicationMenu();
          return applied === null ? null : applied.items.map((item) => item.label);
        });
        expect(menuLabels).toEqual(EXPECTED_TOP_LEVEL_MENU_LABELS);
      } finally {
        if (electronApp !== undefined) {
          await electronApp.close();
        }
      }

      // -----------------------------------------------------------------------------------
      // Assertion 6 -- teardown is real (shell.spec.ts assertion 4, same reasoning).
      // -----------------------------------------------------------------------------------
      expect(daemonPid, "no registry record was ever read for this project").not.toBeNull();
      const pid = daemonPid as number;
      expect(isProcessAlive(pid), "the daemon must still be running after the shell alone quits").toBe(true);

      // The default database lives in the state directory, not the project folder (state-dir.md
      // §1) -- `shell.spec.ts`'s identical pair of assertions, same reasoning, packaged path.
      expect(
        listProjectDatabases(stateDir),
        `hephaestus gui should have opened exactly one ${stateDir}/projects/<key>/hephaestus.db ` +
          "as the default database (state-dir.md §1)",
      ).toHaveLength(1);
      expect(
        existsSync(`${projectDir}/hephaestus.db`),
        "hephaestus gui must not leave a hephaestus.db in the project folder (state-dir.md §1)",
      ).toBe(false);

      await teardownTempProject(project);

      expect(isProcessAlive(pid), "a leaked daemon must fail this test, not slowly fill the machine").toBe(false);
      expect(existsSync(stateDir), "the temp HEPH_STATE_DIR must be removed").toBe(false);
      expect(existsSync(projectDir), "the temp project directory must be removed").toBe(false);
    } finally {
      // Safety net, not the assertion itself -- see `shell.spec.ts`'s identical comment.
      await teardownTempProject(project);
    }
  });
});
