// @ts-check
// The Playwright e2e harness (electron-shell-plan.md Task 5; electron-shell.md §9.2, §9.4).
// Duplicates -- NEVER imports (Global Constraint 5, spec §9.4) -- the teardown discipline
// `web/tests/harness.ts` and this same directory's own `../gui.test.js` (Task 2's real-binary
// tests) already use: a unique temp project directory, a unique `HEPH_STATE_DIR` (never the
// real `~/.hephaestus`), and a teardown that reads the daemon's `pid` out of the registry
// record `hephaestus gui` published, signals it, escalates to SIGKILL after a bounded deadline,
// and removes the temp tree with failures ignored. The daemon `hephaestus gui` may have started
// is NOT this process's child (`spawn_daemon`'s own `process_group(0)`, spec §2.2, Global
// Constraint 6) -- the pid recorded in its own registry entry is the only handle a teardown has,
// exactly as spec §9.2's own test 4 describes.
//
// 2026-10-04: every launch also gets its own `HEPH_ELECTRON_USER_DATA` -- a fresh temp directory the
// shell uses as Electron's `userData` (`makeTempUserDataDir`, `main.js`). Without it a launch shares
// `~/Library/Application Support/hephaestus-electron/` with the packaged app, and every run writes
// its temp project folders into the recent-projects list the person sees in File > Open Recent.
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));

/** `electron/` itself -- the app directory `_electron.launch` must be pointed at (see
 * `shell.spec.ts`'s own comment on why that is an ABSOLUTE path, not the design doc's
 * illustrative `"."`). */
export const ELECTRON_APP_DIR = resolve(HERE, "..", "..");

/** The repo root, for locating the real `hephaestus` binary's default location. */
export const REPO_ROOT = resolve(HERE, "..", "..", "..");

const DEFAULT_BINARY = join(REPO_ROOT, "target", "debug", "hephaestus");

let counter = 0;

/** Collision-free temp path -- process id, nanosecond wall clock, and a per-process counter,
 * mirroring `web/tests/harness.ts`'s and `../gui.test.js`'s own identical scheme.
 *
 * @param {string} label
 * @returns {string}
 */
function uniqueTempPath(label) {
  const n = counter++;
  const nowNs = process.hrtime.bigint();
  return join(tmpdir(), `hephaestus-electron-e2e-${label}-${process.pid}-${nowNs}-${n}`);
}

/** Creates a fresh temp directory and returns its REALPATH -- `hephaestus gui` keys a daemon by
 * `canonical_cwd()`, which resolves symlinks (macOS's own `/tmp` -> `/private/tmp` is exactly
 * this); comparing an un-canonicalized path against the registry's own `cwd` field would
 * silently mismatch on macOS, the same reason `../gui.test.js`'s `makeTempDir` returns a
 * realpath.
 *
 * Exported (mac-app-plan.md Task 8) so `packaged.spec.ts` can build its OWN temp project/state
 * pair without `createTempProject`'s `HEPHAESTUS_BIN` env override -- that spec deliberately
 * leaves `$HEPHAESTUS_BIN` unset (see its own header comment) to prove `resolveBinary`'s bundled
 * rung (mac-app.md §5.1) is what actually gets exercised, which `createTempProject` below cannot
 * do since setting `HEPHAESTUS_BIN` is its entire point for `shell.spec.ts`.
 *
 * @param {string} label
 * @returns {string}
 */
export function makeTempDir(label) {
  const path = uniqueTempPath(label);
  mkdirSync(path, { recursive: true });
  return realpathSync(path);
}

/** A fresh, empty directory for ONE launch's `HEPH_ELECTRON_USER_DATA` (2026-10-04): Electron's
 * `userData`, which is where the shell keeps `recent-projects.json`. Not realpath'd, and it need not
 * be -- nothing compares it against anything; the shell only has to be given an absolute path.
 * Callers put it in the launch env under that name and hand it to {@link teardownTempProject}. A
 * spec that WANTS recents to persist across launches makes one of these and passes it to each of
 * them; neither spec does today.
 *
 * @returns {string}
 */
export function makeTempUserDataDir() {
  return mkdtempSync(join(tmpdir(), "hephaestus-electron-e2e-userdata-"));
}

/** @param {string} path */
function removeTree(path) {
  try {
    rmSync(path, { recursive: true, force: true });
  } catch {
    // Best-effort -- a leftover temp directory is not a test failure (mirrors
    // `web/tests/harness.ts`'s own `removeDbAndSiblings`/`stop()`).
  }
}

/** @typedef {{ pid: number, endpoint: string, cwd: string, db: string }} RegistryRecord */

/** The daemon record `hephaestus gui` published for `cwd`, found by LISTING
 * `<stateDir>/daemons/`, never by computing its file name (state-dir.md §9). The file name is
 * the registry's folder key -- the path with `/` -> `-`, plus a 64-bit FNV-1a hash
 * (state-dir.md §2) -- and a JavaScript copy of that rule would be a copy that drifts. Listing
 * also works unchanged against a binary built before that key and one built after it. Same
 * lookup, same rationale as `../gui.test.js`'s own copy.
 *
 * Sound because `stateDir` is this test's own fresh `HEPH_STATE_DIR` and every test starts one
 * project's daemon in it, so exactly one record may exist. Only `*.json` counts, and never a
 * `*.tmp.*` (the registry's own mid-publish file). Throws, naming what it found, when that is
 * not exactly one. The record's own `cwd` must then equal `cwd`, which every caller passes
 * already canonical ({@link makeTempDir} returns a `realpathSync`), so a record for some other
 * folder cannot be mistaken for ours.
 *
 * @param {string} stateDir
 * @param {string} cwd
 * @returns {RegistryRecord}
 */
function readRegistryRecord(stateDir, cwd) {
  const daemonsDir = join(stateDir, "daemons");
  const found = readdirSync(daemonsDir)
    .filter((name) => name.endsWith(".json") && !name.includes(".tmp."))
    .sort();
  const [only, ...extra] = found;
  if (only === undefined || extra.length > 0) {
    throw new Error(
      `expected exactly one daemon record (*.json, not *.tmp.*) in ${daemonsDir}, found ` +
        `${found.length}: ${found.length === 0 ? "(none)" : found.join(", ")}`,
    );
  }
  const path = join(daemonsDir, only);
  /** @type {RegistryRecord} */
  const record = JSON.parse(readFileSync(path, "utf8"));
  if (record.cwd !== cwd) {
    throw new Error(
      `the daemon record ${path} names cwd ${JSON.stringify(record.cwd)}, not the expected ` +
        JSON.stringify(cwd),
    );
  }
  return record;
}

/** `true` iff `pid` still names a live process (`kill -0`'s own semantics).
 *
 * @param {number} pid
 * @returns {boolean}
 */
export function isProcessAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

/** PROVENANCE: matches `web/tests/harness.ts`'s own `GRACEFUL_SHUTDOWN_DEADLINE_MS` and
 * `../gui.test.js`'s own identical constant -- the one sanctioned timer use (Global Constraint
 * 13: "a process-lifecycle escalation deadline (signal-then-kill)"), not a substitute for
 * waiting on application state. */
const GRACEFUL_SHUTDOWN_DEADLINE_MS = 2000;

/** Poll interval while waiting out the deadline above. PROVENANCE: NONE -- short enough to add
 * negligible latency to a normal (fast) daemon exit; there is no Node `ChildProcess` for a pid
 * this process did not spawn, so polling `kill(pid, 0)` is the only handle available at all
 * (same reasoning as `../gui.test.js`'s own `POLL_INTERVAL_MS`). */
const POLL_INTERVAL_MS = 20;

/** @param {number} ms */
function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

/** Signals `pid` with `SIGTERM`, then polls for its death, escalating to `SIGKILL` after
 * `GRACEFUL_SHUTDOWN_DEADLINE_MS` -- spec §9.2 test 4's own words ("signals it, escalates after
 * a bounded deadline").
 *
 * @param {number} pid
 */
async function stopDaemonByPid(pid) {
  if (!isProcessAlive(pid)) {
    return;
  }
  try {
    process.kill(pid, "SIGTERM");
  } catch {
    return;
  }
  const deadline = Date.now() + GRACEFUL_SHUTDOWN_DEADLINE_MS;
  while (Date.now() < deadline) {
    if (!isProcessAlive(pid)) {
      return;
    }
    await sleep(POLL_INTERVAL_MS);
  }
  if (isProcessAlive(pid)) {
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Already gone -- benign race with the deadline above.
    }
  }
}

/** Resolves the binary this harness spawns the shell against: `$HEPHAESTUS_BIN` if the gate set
 * one (the coordinator's own gate command sets it inline), else `target/debug/hephaestus` --
 * failing LOUDLY, never skipping, mirroring `../gui.test.js`'s own test 4.
 *
 * @returns {string}
 */
export function resolveTestBinary() {
  const fromEnv = process.env.HEPHAESTUS_BIN;
  const candidate = fromEnv !== undefined && fromEnv.length > 0 ? fromEnv : DEFAULT_BINARY;
  if (!existsSync(candidate)) {
    throw new Error(
      `the real hephaestus binary is missing at ${candidate} -- build it first with ` +
        "`cargo build -p hephaestus-cli` (and, if `web/dist` is stale, `npm --prefix web run " +
        "build` first -- the gateway embeds it at compile time) and/or set $HEPHAESTUS_BIN " +
        "(electron-shell-plan.md Task 5, spec §9.2)",
    );
  }
  return candidate;
}

/**
 * @typedef {{
 *   projectDir: string,
 *   stateDir: string,
 *   userDataDir: string,
 *   binary: string,
 *   env: Record<string, string>,
 * }} TempProject
 */

/** `process.env`, narrowed to `Record<string, string>` by dropping every `undefined` value --
 * `_electron.launch`'s own `env` option (unlike `child_process.spawn`'s, which tolerates
 * `undefined`) is typed `{ [key: string]: string }`, so this is a type-correctness step, not a
 * behavior change: an unset variable is absent from `process.env`'s own enumerable keys either
 * way.
 *
 * @returns {Record<string, string>}
 */
function definedEnv() {
  /** @type {Record<string, string>} */
  const out = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (value !== undefined) {
      out[key] = value;
    }
  }
  return out;
}

/** A fresh temp project directory, a fresh, unique `HEPH_STATE_DIR` -- never the real
 * `~/.hephaestus` (spec §9.2's own "its own `HEPH_STATE_DIR`") -- and a fresh
 * `HEPH_ELECTRON_USER_DATA` -- never the real `~/Library/Application Support/hephaestus-electron/`,
 * so the launch's recent-projects list is its own too. `env` is what the shell process should be
 * launched with: `$HEPHAESTUS_BIN` pointed at the built binary, `$HEPH_STATE_DIR` pointed at this
 * project's own state directory and `$HEPH_ELECTRON_USER_DATA` at its own user-data directory,
 * layered over the test runner's own environment (so a variable of that name already exported in the
 * runner's shell is overridden, not inherited).
 *
 * @returns {TempProject}
 */
export function createTempProject() {
  const binary = resolveTestBinary();
  const projectDir = makeTempDir("project");
  const stateDir = makeTempDir("state");
  const userDataDir = makeTempUserDataDir();
  const env = {
    ...definedEnv(),
    HEPHAESTUS_BIN: binary,
    HEPH_STATE_DIR: stateDir,
    HEPH_ELECTRON_USER_DATA: userDataDir,
  };
  return { projectDir, stateDir, userDataDir, binary, env };
}

/** Reads the daemon's own registry record for `project.projectDir` -- throws if the shell never
 * published one, which is a real defect a caller should not swallow.
 *
 * Typed over `Pick<TempProject, "projectDir" | "stateDir">`, not the full `TempProject`, on
 * purpose (mac-app-plan.md Task 8): this function reads only those two fields, and
 * `packaged.spec.ts` builds its own project/state pair via {@link makeTempDir} directly (no
 * `binary`/`env`, since it deliberately never calls `createTempProject`) -- narrowing the
 * parameter type here is what lets that object type-check without a synthetic cast.
 *
 * @param {Pick<TempProject, "projectDir" | "stateDir">} project
 * @returns {RegistryRecord}
 */
export function readProjectRegistryRecord(project) {
  return readRegistryRecord(project.stateDir, project.projectDir);
}

/** Every `<stateDir>/projects/<key>/hephaestus.db` that exists: where the default database lives
 * since state-dir.md §1 (the project folder holds only files a human wrote). Lists `projects/`
 * rather than computing `<key>`, for the reason {@link readRegistryRecord} gives. Returns `[]`
 * when `projects/` does not exist, which is what a binary built before state-dir leaves behind.
 * Sorted, so a failure message that prints the array is stable.
 *
 * @param {string} stateDir
 * @returns {string[]}
 */
export function listProjectDatabases(stateDir) {
  const projectsDir = join(stateDir, "projects");
  if (!existsSync(projectsDir)) {
    return [];
  }
  return readdirSync(projectsDir)
    .sort()
    .map((key) => join(projectsDir, key, "hephaestus.db"))
    .filter((path) => existsSync(path));
}

/** Teardown (spec §9.2 test 4): reads the daemon's pid out of the registry record it published
 * (best-effort -- a project whose spawn never got that far has nothing to tear down), signals
 * it, escalates after a bounded deadline, and removes the temp project directory, the temp
 * state directory (which holds the registry entry and, since state-dir.md §1, the database) and the
 * temp user-data directory (which holds the shell's recent-projects list) with failures ignored.
 *
 * Narrowed the same way {@link readProjectRegistryRecord} is, and for the same reason.
 *
 * @param {Pick<TempProject, "projectDir" | "stateDir" | "userDataDir">} project
 * @returns {Promise<void>}
 */
export async function teardownTempProject(project) {
  try {
    const record = readRegistryRecord(project.stateDir, project.projectDir);
    await stopDaemonByPid(record.pid);
  } catch {
    // No record was ever published (spawn failed before publish) -- nothing to signal.
  }
  removeTree(project.projectDir);
  removeTree(project.stateDir);
  removeTree(project.userDataDir);
}
