// @ts-check
// Layer-1 tests for `shellPath.js` (mac-app.md §5.1's ruling of 2026-10-05). The first group is pure:
// `resolveLoginShellPath` runs against a fake runner, so no shell is started and no Electron is
// loaded. The second group starts REAL `/bin/sh` children, because `runCommand` is the one part a
// fake cannot test: the timeout has to kill a shell that ignores SIGTERM, and stdin has to be
// `/dev/null`. The last test wires both halves together around a stand-in login shell, so the
// command string itself is run by a real shell.
import assert from "node:assert/strict";
import { chmodSync, existsSync, mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import {
  LOGIN_SHELL_PATH_TIMEOUT_MS,
  loginShellPathCommand,
  parseShellPath,
  PATH_BEGIN_MARKER,
  PATH_END_MARKER,
  pickShell,
  resolveLoginShellPath,
  runCommand,
} from "../src/shellPath.js";

/** @typedef {import("../src/shellPath.js").RunCommand} RunCommand */

const SAMPLE_PATH = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin";

/** What a shell prints for `loginShellPathCommand`, with `before` and `after` standing for whatever
 * its rc files printed around it.
 *
 * @param {string} path
 * @param {{ before?: string, after?: string }} [noise]
 * @returns {string}
 */
function shellOutput(path, noise = {}) {
  return `${noise.before ?? ""}${PATH_BEGIN_MARKER}${path}${PATH_END_MARKER}${noise.after ?? ""}`;
}

/** @param {number} ms @returns {Promise<void>} */
function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** @param {number} pid @returns {boolean} whether a process with this id still exists */
function isAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return /** @type {NodeJS.ErrnoException} */ (error).code === "EPERM";
  }
}

let counter = 0;

/** A fresh, empty temp directory, realpath'd (macOS symlinks `/tmp`). Same scheme as
 * `project.test.js`'s helper of the same name, duplicated rather than shared.
 *
 * @param {string} label
 * @returns {string}
 */
function makeTempDir(label) {
  const unique = `${process.pid}-${process.hrtime.bigint()}-${counter++}`;
  const path = join(tmpdir(), `hephaestus-electron-shellpath-test-${label}-${unique}`);
  mkdirSync(path, { recursive: true });
  return realpathSync(path);
}

// -------------------------------------------------------------------------------------------
// parseShellPath
// -------------------------------------------------------------------------------------------

test("parseShellPath returns the text between the markers", () => {
  assert.equal(parseShellPath(shellOutput(SAMPLE_PATH)), SAMPLE_PATH);
  // A PATH entry may hold spaces; only the ends of the text are trimmed.
  assert.equal(
    parseShellPath(shellOutput("/Applications/Some App/bin:/usr/bin")),
    "/Applications/Some App/bin:/usr/bin",
  );
});

test("parseShellPath drops whatever an rc file printed before and after the markers", () => {
  const noisy = shellOutput(SAMPLE_PATH, {
    before:
      "Last login: Mon Oct  5 09:12:01 on ttys000\n" +
      "\u001b[1;32mwelcome back\u001b[0m\n" +
      "PATH=/not/this/one\n",
    after: "\nlogout hook: saving history\nPATH=/nor/this\n",
  });
  assert.equal(parseShellPath(noisy), SAMPLE_PATH);
});

test("parseShellPath is null when a marker is missing", () => {
  assert.equal(parseShellPath(""), null);
  assert.equal(parseShellPath(`only noise, no markers: ${SAMPLE_PATH}`), null);
  assert.equal(parseShellPath(`${PATH_BEGIN_MARKER}${SAMPLE_PATH}`), null, "no end marker");
  assert.equal(parseShellPath(`${SAMPLE_PATH}${PATH_END_MARKER}`), null, "no begin marker");
  assert.equal(
    parseShellPath(`${PATH_END_MARKER}${SAMPLE_PATH}${PATH_BEGIN_MARKER}`),
    null,
    "the end marker comes before the begin marker",
  );
});

test("parseShellPath is null for an empty or whitespace-only PATH", () => {
  assert.equal(parseShellPath(shellOutput("")), null);
  assert.equal(parseShellPath(shellOutput("   \n\t ")), null);
  assert.equal(parseShellPath(shellOutput("", { before: "noise\n", after: "\nnoise" })), null);
});

// -------------------------------------------------------------------------------------------
// loginShellPathCommand
// -------------------------------------------------------------------------------------------

test("loginShellPathCommand is `<shell> -l -i -c 'printf \"%s%s%s\" \"<BEGIN>\" \"$PATH\" \"<END>\"'`", () => {
  const { command, args } = loginShellPathCommand("/bin/zsh");
  assert.equal(command, "/bin/zsh");
  assert.equal(args.length, 4);
  assert.equal(args[0], "-l", "a login shell, so the profile files run");
  assert.equal(args[1], "-i", "an interactive shell, so the rc file runs");
  assert.equal(args[2], "-c");
  // The text is spelled out here, not rebuilt from the module's own pieces, so the test pins the
  // spec's command and not just whatever the module happens to build.
  assert.equal(args[3], `printf "%s%s%s" "__HEPH_PATH_BEGIN__" "$PATH" "__HEPH_PATH_END__"`);

  assert.notEqual(PATH_BEGIN_MARKER, PATH_END_MARKER);
  assert.equal(PATH_BEGIN_MARKER, "__HEPH_PATH_BEGIN__");
  assert.equal(PATH_END_MARKER, "__HEPH_PATH_END__");
});

test("loginShellPathCommand takes the shell as given", () => {
  assert.equal(loginShellPathCommand("/opt/homebrew/bin/fish").command, "/opt/homebrew/bin/fish");
});

// -------------------------------------------------------------------------------------------
// pickShell
// -------------------------------------------------------------------------------------------

test("pickShell takes $SHELL, then the user database's shell, then /bin/zsh", () => {
  assert.equal(pickShell({ SHELL: "/bin/bash" }, "/bin/fish"), "/bin/bash", "$SHELL wins");
  assert.equal(pickShell({}, "/bin/fish"), "/bin/fish", "no $SHELL: the user database");
  assert.equal(pickShell({}, null), "/bin/zsh", "neither: /bin/zsh");
  assert.equal(pickShell({}, undefined), "/bin/zsh");
});

test("pickShell ignores blank values", () => {
  assert.equal(pickShell({ SHELL: "" }, "/bin/fish"), "/bin/fish");
  assert.equal(pickShell({ SHELL: "   " }, "/bin/fish"), "/bin/fish");
  assert.equal(pickShell({ SHELL: undefined }, "/bin/fish"), "/bin/fish");
  assert.equal(pickShell({ SHELL: "" }, ""), "/bin/zsh");
  assert.equal(pickShell({ SHELL: " \t" }, "  "), "/bin/zsh");
  assert.equal(pickShell({ SHELL: "" }, null), "/bin/zsh");
});

// -------------------------------------------------------------------------------------------
// resolveLoginShellPath -- a fake runner
// -------------------------------------------------------------------------------------------

test("resolveLoginShellPath runs the picked shell with the spec's command, the timeout and the given env", async () => {
  /** @type {{ command: string, args: string[], timeoutMs: number, env: NodeJS.ProcessEnv }[]} */
  const calls = [];
  /** @type {RunCommand} */
  const run = async (command, args, options) => {
    calls.push({ command, args, timeoutMs: options.timeoutMs, env: options.env });
    return shellOutput(SAMPLE_PATH, { before: "rc noise\n", after: "\nmore rc noise" });
  };
  const env = { SHELL: "/bin/bash", HOME: "/Users/someone", USER: "someone" };
  /** @type {string[]} */
  const failures = [];

  const path = await resolveLoginShellPath({
    env,
    userShell: "/bin/fish",
    run,
    timeoutMs: LOGIN_SHELL_PATH_TIMEOUT_MS,
    onFailure: (reason) => failures.push(reason),
  });

  assert.equal(path, SAMPLE_PATH);
  assert.deepEqual(failures, [], "a lookup that worked reports no failure");
  assert.equal(calls.length, 1, "the shell is run once");
  const [call] = calls;
  assert.ok(call !== undefined);
  assert.deepEqual({ command: call.command, args: call.args }, loginShellPathCommand("/bin/bash"));
  assert.equal(call.timeoutMs, 5_000, "the 5-second bound of the spec");
  assert.equal(call.env, env, "the shell runs in the environment it was given");
});

test("resolveLoginShellPath falls back through $SHELL, the user database and /bin/zsh", async () => {
  /** @param {NodeJS.ProcessEnv} env @param {string | null} userShell @returns {Promise<string>} */
  async function shellRun(env, userShell) {
    /** @type {string[]} */
    const commands = [];
    /** @type {RunCommand} */
    const run = async (command) => {
      commands.push(command);
      return shellOutput(SAMPLE_PATH);
    };
    await resolveLoginShellPath({ env, userShell, run, timeoutMs: 1000 });
    assert.equal(commands.length, 1);
    return /** @type {string} */ (commands[0]);
  }

  assert.equal(await shellRun({ SHELL: "/bin/bash" }, "/bin/fish"), "/bin/bash");
  assert.equal(await shellRun({}, "/bin/fish"), "/bin/fish");
  assert.equal(await shellRun({ SHELL: "" }, null), "/bin/zsh");
});

test("resolveLoginShellPath is null, once, with a reason, when the runner fails", async () => {
  const failingRuns = /** @type {[string, RunCommand][]} */ ([
    ["a spawn error", async () => Promise.reject(new Error("spawn /nonexistent/shell ENOENT"))],
    [
      "a non-zero exit",
      async () => Promise.reject(Object.assign(new Error("exited with code 1"), { code: 1 })),
    ],
    [
      "a timeout",
      async () =>
        Promise.reject(Object.assign(new Error("timed out after 5000 ms"), { killed: true, signal: "SIGKILL" })),
    ],
    ["a runner that throws instead of rejecting", () => { throw new Error("synchronous failure"); }],
    ["a runner that rejects with something that is not an Error", async () => Promise.reject("a plain string")],
  ]);

  for (const [label, run] of failingRuns) {
    /** @type {string[]} */
    const failures = [];
    const path = await resolveLoginShellPath({
      env: { SHELL: "/bin/zsh" },
      userShell: null,
      run,
      timeoutMs: 1000,
      onFailure: (reason) => failures.push(reason),
    });
    assert.equal(path, null, label);
    assert.equal(failures.length, 1, `${label}: exactly one failure report`);
    assert.ok(/** @type {string} */ (failures[0]).startsWith("/bin/zsh: "), `${label}: the reason names the shell`);
  }

  // The reasons carry the runner's own words.
  /** @type {string[]} */
  const reasons = [];
  await resolveLoginShellPath({
    env: { SHELL: "/bin/zsh" },
    userShell: null,
    run: async () => Promise.reject(new Error("timed out after 5000 ms")),
    timeoutMs: 1000,
    onFailure: (reason) => reasons.push(reason),
  });
  assert.deepEqual(reasons, ["/bin/zsh: timed out after 5000 ms"]);
});

test("resolveLoginShellPath is null when the output has no markers or an empty PATH", async () => {
  for (const [label, stdout] of /** @type {[string, string][]} */ ([
    ["no output at all", ""],
    ["rc noise and no markers", "Last login: Mon Oct  5\n"],
    ["only the begin marker", `${PATH_BEGIN_MARKER}${SAMPLE_PATH}`],
    ["an empty PATH", shellOutput("")],
    ["a whitespace PATH", shellOutput("  \n ")],
  ])) {
    /** @type {string[]} */
    const failures = [];
    const path = await resolveLoginShellPath({
      env: { SHELL: "/bin/zsh" },
      userShell: null,
      run: async () => stdout,
      timeoutMs: 1000,
      onFailure: (reason) => failures.push(reason),
    });
    assert.equal(path, null, label);
    assert.equal(failures.length, 1, `${label}: exactly one failure report`);
  }
});

test("resolveLoginShellPath never rejects, even when the failure logger throws", async () => {
  const path = await resolveLoginShellPath({
    env: { SHELL: "/bin/zsh" },
    userShell: null,
    run: async () => Promise.reject(new Error("boom")),
    timeoutMs: 1000,
    onFailure: () => {
      throw new Error("the logger is broken");
    },
  });
  assert.equal(path, null);
});

test("resolveLoginShellPath takes only the PATH: the rest of what the shell prints never leaves it", async () => {
  const path = await resolveLoginShellPath({
    env: { SHELL: "/bin/zsh" },
    userShell: null,
    run: async () =>
      shellOutput(SAMPLE_PATH, {
        before: "ANTHROPIC_API_KEY=sk-not-a-real-key\nHEPH_STATE_DIR=/elsewhere\nHOME=/Users/other\n",
        after: "\nOPENAI_API_KEY=sk-not-a-real-key-either\n",
      }),
    timeoutMs: 1000,
  });
  assert.equal(path, SAMPLE_PATH);
});

// -------------------------------------------------------------------------------------------
// runCommand -- real child processes (/bin/sh)
// -------------------------------------------------------------------------------------------

test("runCommand resolves with stdout when the command exits 0", async () => {
  const out = await runCommand("/bin/sh", ["-c", "printf hello"], { timeoutMs: 10_000, env: {} });
  assert.equal(out, "hello");
});

test("runCommand gives the child exactly the env it was given, not process.env", async () => {
  process.env["HEPH_SHELLPATH_TEST_LEAK"] = "leaked";
  try {
    const out = await runCommand(
      "/bin/sh",
      ["-c", 'printf "%s|%s" "${ONLY_THIS:-unset}" "${HEPH_SHELLPATH_TEST_LEAK:-absent}"'],
      { timeoutMs: 10_000, env: { ONLY_THIS: "yes" } },
    );
    assert.equal(out, "yes|absent");
  } finally {
    delete process.env["HEPH_SHELLPATH_TEST_LEAK"];
  }
});

test("runCommand starts the child with stdin on /dev/null", async () => {
  const out = await runCommand(
    "/bin/sh",
    ["-c", 'if [ -c /dev/stdin ]; then printf chardev; else printf other; fi; read line; printf " read=$?"'],
    { timeoutMs: 10_000, env: {} },
  );
  assert.equal(out, "chardev read=1", "a character device that reads as end-of-file at once");
});

test("runCommand rejects, naming the exit code, when the command exits non-zero", async () => {
  await assert.rejects(runCommand("/bin/sh", ["-c", "exit 3"], { timeoutMs: 10_000, env: {} }), /exited with code 3/);
});

test("runCommand rejects when the shell does not exist", async () => {
  await assert.rejects(
    runCommand("/nonexistent/hephaestus-test-shell", ["-l", "-i", "-c", "true"], { timeoutMs: 10_000, env: {} }),
    /ENOENT/,
  );
});

test("runCommand kills a shell that ignores SIGTERM when the timeout passes", async () => {
  // `-i` shells ignore SIGTERM, and `sleep 5; true` is not a command the shell can `exec` into, so
  // the shell itself stays alive for the whole 5 seconds unless it is killed with SIGKILL.
  const dir = makeTempDir("timeout-kill");
  try {
    const pidFile = join(dir, "shell.pid");
    const started = Date.now();
    await assert.rejects(
      runCommand("/bin/sh", ["-i", "-c", `echo $$ > '${pidFile}'; sleep 5; true`], { timeoutMs: 500, env: {} }),
      /timed out after 500 ms/,
    );
    const elapsed = Date.now() - started;
    assert.ok(elapsed < 3_000, `rejected after ${elapsed} ms; the 500 ms timeout did not settle the promise`);

    assert.ok(existsSync(pidFile), "the shell never got as far as writing its process id");
    const pid = Number(readFileSync(pidFile, "utf8").trim());
    assert.ok(Number.isInteger(pid) && pid > 1, `not a process id: ${pid}`);
    // Killed, not merely abandoned: it is gone well before its `sleep 5` could have ended.
    const deadline = Date.now() + 2_000;
    while (isAlive(pid) && Date.now() < deadline) {
      await sleep(20);
    }
    assert.equal(isAlive(pid), false, `the shell (pid ${pid}) was still running after the timeout`);
  } finally {
    rmSync(dir, { recursive: true, force: true, maxRetries: 3 });
  }
});

test("runCommand rejects when the child prints more than the output cap", async () => {
  await assert.rejects(
    runCommand("/bin/sh", ["-c", "yes | head -c 300000"], { timeoutMs: 10_000, env: {} }),
    /more than 65536 characters/,
  );
});

// -------------------------------------------------------------------------------------------
// resolveLoginShellPath + runCommand -- a stand-in login shell
// -------------------------------------------------------------------------------------------

test("a stand-in login shell: the real command, run by a real shell, yields the PATH its environment holds", async () => {
  const dir = makeTempDir("stand-in-shell");
  try {
    // A script in the place of the user's shell. It insists on being called the way the spec says
    // (`-l -i -c <command>`), prints rc-file noise either side, and runs the command it was given.
    const shellScript = join(dir, "fake-login-shell");
    writeFileSync(
      shellScript,
      [
        "#!/bin/sh",
        'if [ "$#" -ne 4 ] || [ "$1" != "-l" ] || [ "$2" != "-i" ] || [ "$3" != "-c" ]; then',
        '  echo "unexpected arguments: $*" >&2',
        "  exit 64",
        "fi",
        'echo "Last login: some time ago"',
        'eval "$4"',
        'echo "goodbye"',
        "",
      ].join("\n"),
    );
    chmodSync(shellScript, 0o755);

    const path = await resolveLoginShellPath({
      // What a Finder launch looks like to the lookup: a shell, and nothing the shell would add.
      env: { SHELL: shellScript, PATH: "/usr/bin:/bin", HOME: dir },
      userShell: null,
      run: runCommand,
      timeoutMs: 10_000,
    });
    assert.equal(path, "/usr/bin:/bin");

    // The same stand-in with a command that fails: the lookup is null and says why.
    /** @type {string[]} */
    const failures = [];
    const failed = await resolveLoginShellPath({
      env: { SHELL: join(dir, "missing-shell"), PATH: "/usr/bin:/bin" },
      userShell: null,
      run: runCommand,
      timeoutMs: 10_000,
      onFailure: (reason) => failures.push(reason),
    });
    assert.equal(failed, null);
    assert.equal(failures.length, 1);
    assert.match(/** @type {string} */ (failures[0]), /missing-shell: .*ENOENT/);
  } finally {
    rmSync(dir, { recursive: true, force: true, maxRetries: 3 });
  }
});
