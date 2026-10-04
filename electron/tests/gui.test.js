// @ts-check
// Layer-1 tests for `gui.js` (electron-shell-plan.md Task 2). Tests 1-3 are pure: no Electron,
// no network, no real binary. Tests 4-6 spawn the REAL `hephaestus` binary -- built by hand
// before this file runs (`cargo build -p hephaestus-cli`; this file never invokes cargo
// itself), mirroring `web/tests/harness.ts`'s own teardown discipline (signal-then-kill by
// pid, escalate after a bounded deadline, remove the temp tree with failures ignored) rather
// than importing it -- `electron/`'s import rule forbids reaching into `web/` at all (Global
// Constraint 5), so the ~30 lines below are duplicated, not shared (spec §9.4).
import assert from "node:assert/strict";
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { GUI_URL_PATTERN, parseGuiOutput, resolveBinary, spawnGui } from "../src/gui.js";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..");
const REAL_BINARY = join(REPO_ROOT, "target", "debug", "hephaestus");

/** Mirrors `gui.js`'s own accept pattern (spec §2.2) -- duplicated rather than imported so this
 * test does not merely check "whatever `parseGuiOutput` happens to accept today". */
const ACCEPT_PATTERN = /^http:\/\/[^/\s]+\/#k=[0-9a-f]{64}$/;

/** A syntactically valid, but obviously fake, 64-hex secret used only to build test INPUT
 * lines -- never a real credential from a real daemon. */
const FAKE_SECRET = "a".repeat(64);

/** @typedef {{ kind: string, message: string, stderrTail: string }} FailureShape */

/** @param {unknown} err
 * @returns {FailureShape} */
function asFailure(err) {
  return /** @type {FailureShape} */ (err);
}

let counter = 0;

/** Collision-free temp path -- the process id, the wall clock (nanosecond-resolution), and a
 * per-process counter, mirroring `web/tests/harness.ts`'s own `uniqueTempPath` scheme
 * (duplicated, not imported -- see this file's header).
 *
 * @param {string} label
 * @returns {string}
 */
function uniqueTempPath(label) {
  const n = counter++;
  const nowNs = process.hrtime.bigint();
  return join(tmpdir(), `hephaestus-electron-gui-test-${label}-${process.pid}-${nowNs}-${n}`);
}

/** Creates a fresh temp directory and returns its REALPATH. `hephaestus gui` keys a daemon by
 * `canonical_cwd()` (`std::env::current_dir().canonicalize()`, `crates/cli/src/main.rs`), which
 * resolves symlinks -- macOS's own `/tmp` -> `/private/tmp` is exactly this. Comparing against
 * an un-canonicalized path here would silently mismatch the registry key on macOS.
 *
 * @param {string} label
 * @returns {string}
 */
function makeTempDir(label) {
  const path = uniqueTempPath(label);
  mkdirSync(path, { recursive: true });
  return realpathSync(path);
}

/** @param {string} path */
function removeTree(path) {
  try {
    rmSync(path, { recursive: true, force: true });
  } catch {
    // Best-effort -- a leftover temp directory is not a test failure (mirrors
    // `web/tests/harness.ts`'s `removeDbAndSiblings`).
  }
}

/** The daemon record `hephaestus gui` published for `cwd`, found by LISTING
 * `<stateDir>/daemons/`, never by computing its file name (state-dir.md §9). The file name is
 * the registry's folder key -- the path with `/` -> `-`, plus a 64-bit FNV-1a hash
 * (state-dir.md §2) -- and a JavaScript copy of that rule would be a copy that drifts. Listing
 * also works unchanged against a binary built before that key and one built after it.
 *
 * Sound because `stateDir` is this test's own fresh `HEPH_STATE_DIR` and every test starts one
 * project's daemon in it, so exactly one record may exist. Only `*.json` counts, and never a
 * `*.tmp.*` (the registry's own mid-publish file). Throws, naming what it found, when that is
 * not exactly one. The record's own `cwd` must then equal `cwd`, which every caller passes
 * already canonical (`makeTempDir` returns a `realpathSync`), so a record for some other folder
 * cannot be mistaken for ours.
 *
 * @param {string} stateDir
 * @param {string} cwd
 * @returns {{ pid: number, endpoint: string, cwd: string, db: string }}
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
  /** @type {{ pid: number, endpoint: string, cwd: string, db: string }} */
  const record = JSON.parse(readFileSync(path, "utf8"));
  if (record.cwd !== cwd) {
    throw new Error(
      `the daemon record ${path} names cwd ${JSON.stringify(record.cwd)}, not the expected ` +
        JSON.stringify(cwd),
    );
  }
  return record;
}

/** `true` iff `pid` still names a live process (`kill -0`'s own semantics) -- the same check
 * `web/tests/harness.ts`'s own `isProcessAlive` makes.
 *
 * @param {number} pid
 * @returns {boolean}
 */
function isProcessAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

/** How long `stopDaemonByPid` waits for a graceful `SIGTERM` exit before escalating to
 * `SIGKILL` -- the one sanctioned use of a timer in a test (Global Constraint 13: "a
 * process-lifecycle escalation deadline (signal-then-kill)"), the same exemption
 * `web/tests/harness.ts`'s own `stopDaemon` carries.
 *
 * PROVENANCE: matches `web/tests/harness.ts`'s own `GRACEFUL_SHUTDOWN_DEADLINE_MS` -- not a
 * measured value there either; long enough that an unloaded daemon (no live turn, no open
 * connection to drain) has ample time to unwind, short enough that a genuinely wedged process
 * does not stall the suite. */
const GRACEFUL_SHUTDOWN_DEADLINE_MS = 2000;

/** Poll interval while waiting out the deadline above.
 *
 * PROVENANCE: NONE. Short enough that the poll adds negligible latency to a normal (fast)
 * daemon exit; this is a bounded escalation poll, not a substitute for waiting on the
 * application's own state (Global Constraint 13) -- there is no Node `ChildProcess` for a pid
 * this process did not spawn, so polling `kill(pid, 0)` is the only handle available at all. */
const POLL_INTERVAL_MS = 20;

/** @param {number} ms */
function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

/** Signals `pid` with `SIGTERM`, then polls for its death, escalating to `SIGKILL` after
 * `GRACEFUL_SHUTDOWN_DEADLINE_MS`. The daemon `hephaestus gui` may have started is NOT this
 * process's child (`spawn_daemon`'s own `process_group(0)`, Global Constraint 6) -- the pid
 * from the registry record is the only handle this test has, exactly as spec §9.2's own
 * teardown describes.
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

// ---------------------------------------------------------------------------------------
// Test 1 -- parseGuiOutput (pure)
// ---------------------------------------------------------------------------------------

test("parseGuiOutput", async (t) => {
  await t.test("accepts a well-formed URL", () => {
    const line = `http://127.0.0.1:54321/#k=${FAKE_SECRET}`;
    const result = parseGuiOutput(line);
    if (!result.ok) {
      throw new Error(`expected ok, got failure: ${result.kind}: ${result.message}`);
    }
    assert.equal(result.url, line);
  });

  const rejectCases = [
    { label: "a 63-hex fragment", line: `http://127.0.0.1:54321/#k=${"a".repeat(63)}`, expectedKind: "bad-secret-shape" },
    { label: "a ?k= query-string variant", line: `http://127.0.0.1:54321/?k=${FAKE_SECRET}`, expectedKind: "query-string-credential" },
    { label: "https:// instead of http://", line: `https://127.0.0.1:54321/#k=${FAKE_SECRET}`, expectedKind: "wrong-scheme" },
    { label: "a banner line", line: "hephaestus 0.1.0-dev — event-sourced agent harness (pre-1.0)", expectedKind: "not-a-url" },
    { label: "an empty string", line: "", expectedKind: "empty" },
  ];

  for (const { label, line, expectedKind } of rejectCases) {
    await t.test(`rejects ${label}`, () => {
      const result = parseGuiOutput(line);
      if (result.ok) {
        throw new Error(`expected a failure for ${label}, got ok`);
      }
      assert.equal(result.kind, expectedKind);
    });
  }

  await t.test("every rejection above has a distinguishable reason", () => {
    const kinds = rejectCases.map(({ line }) => {
      const result = parseGuiOutput(line);
      if (result.ok) {
        throw new Error("expected a failure");
      }
      return result.kind;
    });
    assert.equal(new Set(kinds).size, kinds.length, `kinds were not all distinct: ${kinds.join(", ")}`);
  });
});

test("GUI_URL_PATTERN is exported (2026-10-04) and is exactly spec §2.2's accept pattern", () => {
  // `project.js`'s `withProjectMenuFlag` reuses this pattern instead of keeping a copy, so the
  // export must not drift from the independently written `ACCEPT_PATTERN` above. The flags matter
  // too: a `g` or `y` flag would make `.test()` stateful, and a shared, exported regex would then
  // answer differently on its second call.
  assert.equal(GUI_URL_PATTERN.source, ACCEPT_PATTERN.source);
  assert.equal(GUI_URL_PATTERN.flags, "");

  // It agrees with `parseGuiOutput` about what a daemon URL is, on the same corpus as above.
  const lines = [
    `http://127.0.0.1:54321/#k=${FAKE_SECRET}`,
    `http://127.0.0.1:54321/#k=${"a".repeat(63)}`,
    `http://127.0.0.1:54321/?k=${FAKE_SECRET}`,
    `https://127.0.0.1:54321/#k=${FAKE_SECRET}`,
    "",
  ];
  for (const line of lines) {
    assert.equal(GUI_URL_PATTERN.test(line), parseGuiOutput(line).ok, JSON.stringify(line));
  }
});

// ---------------------------------------------------------------------------------------
// Test 2 -- resolveBinary (pure)
// ---------------------------------------------------------------------------------------

test("resolveBinary", async (t) => {
  await t.test("$HEPHAESTUS_BIN wins over $PATH", () => {
    const result = resolveBinary({ HEPHAESTUS_BIN: "/opt/x/hephaestus", PATH: "/usr/bin:/bin" });
    if (!result.ok) {
      throw new Error(`expected ok, got: ${result.message}`);
    }
    assert.equal(result.source, "HEPHAESTUS_BIN");
    assert.equal(result.command, "/opt/x/hephaestus");
  });

  await t.test("a $PATH-only hit", () => {
    const result = resolveBinary({ PATH: "/usr/bin:/bin" });
    if (!result.ok) {
      throw new Error(`expected ok, got: ${result.message}`);
    }
    assert.equal(result.source, "PATH");
    assert.equal(result.command, "hephaestus");
  });

  await t.test("neither rung hit names both in the error", () => {
    const result = resolveBinary({});
    if (result.ok) {
      throw new Error("expected a failure");
    }
    assert.equal(result.kind, "not-found");
    assert.match(result.message, /HEPHAESTUS_BIN/);
    assert.match(result.message, /PATH/);
  });

  // -------------------------------------------------------------------------------------
  // mac-app-plan.md Task 5 -- resolveBinary's third rung (the bundled binary). Each case
  // constructs a fake `packaging` object and a REAL temp file (mac-app.md §5.1's own words:
  // "testable with plain `node --test` — the third rung's test constructs a fake `packaging`
  // object and a temp file, exactly as the existing tests construct a fake `env`"). No
  // Electron, no `electron-builder` invocation.
  // -------------------------------------------------------------------------------------

  await t.test("packaged: $HEPHAESTUS_BIN still wins even when the bundled binary exists", () => {
    const resourcesPath = makeTempDir("resolve-bin-hephaestus-bin-wins");
    const binDir = join(resourcesPath, "bin");
    mkdirSync(binDir, { recursive: true });
    writeFileSync(join(binDir, "hephaestus"), "#!/bin/sh\n");
    try {
      const result = resolveBinary(
        { HEPHAESTUS_BIN: "/opt/x/hephaestus", PATH: "/usr/bin:/bin" },
        { isPackaged: true, resourcesPath },
      );
      if (!result.ok) {
        throw new Error(`expected ok, got: ${result.message}`);
      }
      assert.equal(result.source, "HEPHAESTUS_BIN");
      assert.equal(result.command, "/opt/x/hephaestus");
    } finally {
      removeTree(resourcesPath);
    }
  });

  await t.test("packaged: the bundled binary wins over $PATH when $HEPHAESTUS_BIN is unset", () => {
    const resourcesPath = makeTempDir("resolve-bin-bundled-wins");
    const binDir = join(resourcesPath, "bin");
    mkdirSync(binDir, { recursive: true });
    const bundledPath = join(binDir, "hephaestus");
    writeFileSync(bundledPath, "#!/bin/sh\n");
    try {
      const result = resolveBinary({ PATH: "/usr/bin:/bin" }, { isPackaged: true, resourcesPath });
      if (!result.ok) {
        throw new Error(`expected ok, got: ${result.message}`);
      }
      assert.equal(result.source, "BUNDLED");
      assert.equal(result.command, bundledPath);
    } finally {
      removeTree(resourcesPath);
    }
  });

  await t.test("packaged: an absent bundled binary falls through to $PATH, not a hard failure", () => {
    const resourcesPath = makeTempDir("resolve-bin-absent-falls-through");
    // Deliberately no `bin/hephaestus` written under `resourcesPath` -- the whole point of this
    // case (mac-app-plan.md Task 5 test 3).
    try {
      const result = resolveBinary({ PATH: "/usr/bin:/bin" }, { isPackaged: true, resourcesPath });
      if (!result.ok) {
        throw new Error(`expected ok, got: ${result.message}`);
      }
      assert.equal(result.source, "PATH");
      assert.equal(result.command, "hephaestus");
    } finally {
      removeTree(resourcesPath);
    }
  });

  await t.test("packaged: neither rung hit names all three rungs in the error", () => {
    const resourcesPath = makeTempDir("resolve-bin-none-hit");
    try {
      const result = resolveBinary({}, { isPackaged: true, resourcesPath });
      if (result.ok) {
        throw new Error("expected a failure");
      }
      assert.equal(result.kind, "not-found");
      assert.match(result.message, /HEPHAESTUS_BIN/);
      assert.match(result.message, /PATH/);
      // The third rung -- the bundled path actually checked -- is named too, not just the
      // original two (mac-app-plan.md Task 5 test 3's own words).
      assert.ok(
        result.message.includes(join(resourcesPath, "bin", "hephaestus")),
        `message did not name the checked bundled path: ${result.message}`,
      );
    } finally {
      removeTree(resourcesPath);
    }
  });

  await t.test("packaging.isPackaged: false is byte-identical to the unpackaged two-rung result", () => {
    const env = { HEPHAESTUS_BIN: "/opt/x/hephaestus", PATH: "/usr/bin:/bin" };
    const withoutPackaging = resolveBinary(env);
    const explicitlyUnpackaged = resolveBinary(env, {
      isPackaged: false,
      resourcesPath: "/nonexistent",
    });
    assert.deepEqual(withoutPackaging, explicitlyUnpackaged);

    /** @type {NodeJS.ProcessEnv} */
    const envNotFound = {};
    const withoutPackagingNotFound = resolveBinary(envNotFound);
    const explicitlyUnpackagedNotFound = resolveBinary(envNotFound, {
      isPackaged: false,
      resourcesPath: "/nonexistent",
    });
    assert.deepEqual(withoutPackagingNotFound, explicitlyUnpackagedNotFound);
  });
});

// ---------------------------------------------------------------------------------------
// Test 3 -- the cwd guard (pure; exercised through spawnGui, its only caller)
// ---------------------------------------------------------------------------------------

test("the cwd guard", async (t) => {
  await t.test('"/" refuses', async () => {
    await assert.rejects(spawnGui({ cwd: "/", env: {} }), (err) => {
      assert.equal(asFailure(err).kind, "cwd-refused");
      return true;
    });
  });

  await t.test("$HOME refuses", async () => {
    await assert.rejects(spawnGui({ cwd: homedir(), env: {} }), (err) => {
      assert.equal(asFailure(err).kind, "cwd-refused");
      return true;
    });
  });

  await t.test("a temp directory passes the guard", async () => {
    const dir = makeTempDir("guard-pass");
    try {
      // Rejects for a DIFFERENT reason (no binary configured) -- proving the guard itself let
      // this cwd through rather than refusing it.
      await assert.rejects(spawnGui({ cwd: dir, env: {} }), (err) => {
        assert.equal(asFailure(err).kind, "binary-not-found");
        return true;
      });
    } finally {
      removeTree(dir);
    }
  });

  // state-dir.md §9. The old message said the daemon "would open /hephaestus.db"; that stopped
  // being true when the default database moved under $HEPH_STATE_DIR. The guard's real reason is
  // the agent's scope, and the message now says that. Pins spec §9's text exactly for "/" (no
  // environment in it), and the shared reason -- with no database path -- for $HOME.
  await t.test("the refusal names the agent's scope, not a database path (state-dir.md §9)", async () => {
    const reason =
      " — its agent would treat everything under it as the project and edit files there " +
      "without asking (electron-shell.md §2.5)";

    await assert.rejects(spawnGui({ cwd: "/", env: {} }), (err) => {
      assert.equal(
        asFailure(err).message,
        `refusing to start a daemon for the root filesystem ("/")${reason}`,
      );
      return true;
    });

    await assert.rejects(spawnGui({ cwd: homedir(), env: {} }), (err) => {
      const { message } = asFailure(err);
      assert.ok(message.endsWith(reason), `message does not end with the agent-scope reason: ${message}`);
      assert.ok(!message.includes("hephaestus.db"), `message still names a database path: ${message}`);
      return true;
    });
  });
});

// ---------------------------------------------------------------------------------------
// Test 4 -- against the real binary
// ---------------------------------------------------------------------------------------

test("against the real binary", async (t) => {
  if (!existsSync(REAL_BINARY)) {
    throw new Error(
      `the real hephaestus binary is missing at ${REAL_BINARY} -- build it first with ` +
        "`cargo build -p hephaestus-cli` (electron-shell-plan.md Task 2's own test 4: fail " +
        "loudly here, never skip)",
    );
  }

  await t.test("spawnGui yields a URL whose port matches the registry record", async () => {
    const projectDir = makeTempDir("project");
    const stateDir = makeTempDir("state");
    /** @type {{ pid: number, endpoint: string, cwd: string, db: string } | null} */
    let record = null;
    try {
      const env = { ...process.env, HEPHAESTUS_BIN: REAL_BINARY, HEPH_STATE_DIR: stateDir };
      const url = await spawnGui({ cwd: projectDir, env });
      assert.match(url, ACCEPT_PATTERN);

      record = readRegistryRecord(stateDir, projectDir);

      const urlPortMatch = url.match(/^http:\/\/[^:]+:(\d+)\//);
      const endpointPortMatch = record.endpoint.match(/:(\d+)$/);
      if (!urlPortMatch || !endpointPortMatch) {
        throw new Error(`could not extract a port from url=${url} or endpoint=${record.endpoint}`);
      }
      assert.equal(urlPortMatch[1] ?? "", endpointPortMatch[1] ?? "");
      assert.notEqual(urlPortMatch[1] ?? "", "");
    } finally {
      if (record) {
        await stopDaemonByPid(record.pid);
      }
      removeTree(projectDir);
      removeTree(stateDir);
    }
  });

  // ---------------------------------------------------------------------------------------
  // Test 5 -- the Foreign path
  // ---------------------------------------------------------------------------------------

  await t.test("the Foreign path carries discover_or_start's own sentence verbatim", async () => {
    const projectDir = makeTempDir("foreign-project");
    const stateDir = makeTempDir("foreign-state");
    /** @type {{ pid: number, endpoint: string, cwd: string, db: string } | null} */
    let record = null;
    try {
      const env = { ...process.env, HEPHAESTUS_BIN: REAL_BINARY, HEPH_STATE_DIR: stateDir };
      await spawnGui({ cwd: projectDir, db: "a.db", env });
      record = readRegistryRecord(stateDir, projectDir);

      await assert.rejects(spawnGui({ cwd: projectDir, db: "b.db", env }), (err) => {
        const failure = asFailure(err);
        // `discover_or_start`'s own sentence (`crates/cli/src/main.rs`), quoted verbatim on
        // both sides of the runtime-specific cwd/db values in the middle, which this test does
        // not otherwise assert on.
        assert.match(
          failure.stderrTail,
          /a daemon is already registered for this project directory, but for a different project:/,
        );
        assert.match(failure.stderrTail, /— refusing to overwrite it; nothing was changed/);
        return true;
      });
    } finally {
      if (record) {
        await stopDaemonByPid(record.pid);
      }
      removeTree(projectDir);
      removeTree(stateDir);
    }
  });
});

// ---------------------------------------------------------------------------------------
// Test 6 -- no credential in a log or an error (Global Constraint 3)
// ---------------------------------------------------------------------------------------

test("no credential ever appears in a log or an error string", async (t) => {
  await t.test("parseGuiOutput never echoes a credential-shaped fragment", () => {
    const adversarialLines = [
      `http://127.0.0.1:1/?k=${FAKE_SECRET}`,
      `http://127.0.0.1:1/#k=${FAKE_SECRET.toUpperCase()}`,
      `http://127.0.0.1:1/#k=${FAKE_SECRET}x`,
    ];
    for (const line of adversarialLines) {
      const result = parseGuiOutput(line);
      if (result.ok) {
        throw new Error(`expected a failure for adversarial line, got ok: ${line}`);
      }
      assert.ok(!result.message.includes("#k="), `message leaked a fragment: ${result.message}`);
      assert.ok(!result.message.includes(FAKE_SECRET), `message leaked the secret: ${result.message}`);
      assert.ok(
        !result.message.includes(FAKE_SECRET.toUpperCase()),
        `message leaked the secret: ${result.message}`,
      );
    }
  });

  await t.test("spawnGui's own failures never carry #k=", async () => {
    const dir = makeTempDir("no-leak");
    try {
      await assert.rejects(spawnGui({ cwd: "/", env: {} }), (err) => {
        const failure = asFailure(err);
        assert.ok(!failure.message.includes("#k="));
        assert.ok(!failure.stderrTail.includes("#k="));
        return true;
      });
      await assert.rejects(spawnGui({ cwd: dir, env: {} }), (err) => {
        const failure = asFailure(err);
        assert.ok(!failure.message.includes("#k="));
        assert.ok(!failure.stderrTail.includes("#k="));
        return true;
      });
    } finally {
      removeTree(dir);
    }
  });

  await t.test("gui.js emits no console output at all", async () => {
    /** @type {string[]} */
    const captured = [];
    /** @param {unknown[]} args */
    const capture = (...args) => {
      captured.push(args.map(String).join(" "));
    };
    const originalLog = console.log;
    const originalInfo = console.info;
    const originalWarn = console.warn;
    const originalError = console.error;
    const originalDebug = console.debug;
    console.log = capture;
    console.info = capture;
    console.warn = capture;
    console.error = capture;
    console.debug = capture;
    try {
      parseGuiOutput("not a url");
      resolveBinary({});
      await assert.rejects(spawnGui({ cwd: "/", env: {} }));
    } finally {
      console.log = originalLog;
      console.info = originalInfo;
      console.warn = originalWarn;
      console.error = originalError;
      console.debug = originalDebug;
    }
    assert.equal(captured.length, 0, `gui.js logged unexpectedly: ${captured.join(" | ")}`);
  });
});
