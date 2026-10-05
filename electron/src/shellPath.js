// @ts-check
// The login shell's PATH for the packaged app (mac-app.md §5.1's ruling of 2026-10-05). An app
// started from Finder or the Dock inherits launchd's `PATH`, `/usr/bin:/bin:/usr/sbin:/sbin`, and
// hands it on: to the daemon `hephaestus gui` starts, and through the daemon to everything the agent
// runs -- its bash tool, hooks, stdio MCP servers such as `npx -y mcp-searxng`. None of those can
// then find a Homebrew, npm or cargo binary. So `main.js`, when `app.isPackaged`, asks the user's own
// login shell for its `PATH` once, before the first `spawnGui`, and starts the daemon with that
// `PATH`. Only `PATH` crosses: nothing else the shell prints or exports is read.
//
// Split the way `gui.js` splits `parseGuiOutput`/`resolveBinary` (pure) from `spawnGui` (a real
// process). `loginShellPathCommand`, `parseShellPath` and `pickShell` are pure, and
// `resolveLoginShellPath` is pure apart from the runner it is HANDED (`run`), so `shellPath.test.js`
// drives every failure path with a fake runner and no real shell. The two impure exports,
// `runCommand` (the real runner) and `osUserShell`, are the only code here that touches the OS. No
// Electron import, for the reason `gui.js`'s header gives: `node --test` loads this file.
import { spawn } from "node:child_process";
import { userInfo } from "node:os";

// ---------------------------------------------------------------------------------------
// The command, and what to make of its output (pure)
// ---------------------------------------------------------------------------------------

/** Printed just before the `PATH`. An interactive login shell runs the user's rc files first, and
 * those print whatever they like (a greeting, a prompt framework's escape codes), so the answer is
 * the text between two strings no rc file prints on its own.
 *
 * PROVENANCE: the same device t3code uses for the same probe
 * (`../t3code/packages/shared/src/shell.ts:15-16`, `__T3CODE_PATH_START__`/`__T3CODE_PATH_END__`),
 * with this project's own prefix. The command prints the markers and the `PATH` as three separate
 * `printf` arguments, so the two never appear as one run of text anywhere in the command itself. */
export const PATH_BEGIN_MARKER = "__HEPH_PATH_BEGIN__";

/** Printed just after the `PATH`. See {@link PATH_BEGIN_MARKER}. */
export const PATH_END_MARKER = "__HEPH_PATH_END__";

/** The shell used when neither `$SHELL` nor the user database names one: macOS's own default since
 * Catalina, and the fallback t3code picks on darwin (`../t3code/packages/shared/src/shell.ts:166-167`). */
const FALLBACK_SHELL = "/bin/zsh";

/**
 * Pure. The shell to ask: `env.SHELL`, else `userShell` (what `os.userInfo().shell` says, passed in
 * so this stays pure), else `/bin/zsh`. A value that is missing, empty or only whitespace does not
 * count; one with whitespace around it is used trimmed.
 *
 * @param {NodeJS.ProcessEnv} env
 * @param {string | null | undefined} userShell
 * @returns {string}
 */
export function pickShell(env, userShell) {
  for (const candidate of [env["SHELL"], userShell]) {
    const shell = typeof candidate === "string" ? candidate.trim() : "";
    if (shell !== "") {
      return shell;
    }
  }
  return FALLBACK_SHELL;
}

/**
 * Pure. The command that prints a login shell's `PATH` between the two markers:
 * `<shell> -l -i -c 'printf "%s%s%s" "<BEGIN>" "$PATH" "<END>"'`. `-l` runs the profile files, where
 * Homebrew's `shellenv` lives; `-i` runs the interactive rc file, where nvm, pyenv and the like put
 * their directories on `PATH`. Neither flag alone sees both.
 *
 * @param {string} shell
 * @returns {{ command: string, args: string[] }}
 */
export function loginShellPathCommand(shell) {
  return {
    command: shell,
    args: ["-l", "-i", "-c", `printf "%s%s%s" "${PATH_BEGIN_MARKER}" "$PATH" "${PATH_END_MARKER}"`],
  };
}

/**
 * Pure. The text between {@link PATH_BEGIN_MARKER} and the {@link PATH_END_MARKER} after it,
 * trimmed, or `null`: a marker is missing, or there is nothing but whitespace between them.
 * Whatever the shell printed before the first marker or after the second is dropped.
 *
 * PROVENANCE: t3code's `extractPathFromShellOutput` is the same function
 * (`../t3code/packages/shared/src/shell.ts:182`).
 *
 * @param {string} stdout
 * @returns {string | null}
 */
export function parseShellPath(stdout) {
  const begin = stdout.indexOf(PATH_BEGIN_MARKER);
  if (begin === -1) {
    return null;
  }
  const start = begin + PATH_BEGIN_MARKER.length;
  const end = stdout.indexOf(PATH_END_MARKER, start);
  if (end === -1) {
    return null;
  }
  const path = stdout.slice(start, end).trim();
  return path === "" ? null : path;
}

// ---------------------------------------------------------------------------------------
// resolveLoginShellPath -- the whole lookup, with the process runner injected
// ---------------------------------------------------------------------------------------

/**
 * Runs `command` with `args`, resolves with its stdout when it exits 0, and rejects on anything
 * else -- a non-zero exit, a signal, a spawn error, or still running after `timeoutMs`. `env` is the
 * child's whole environment. {@link runCommand} is the real one; tests hand in fakes.
 *
 * @typedef {(
 *   command: string,
 *   args: string[],
 *   options: { timeoutMs: number, env: NodeJS.ProcessEnv },
 * ) => Promise<string>} RunCommand
 */

/**
 * @typedef {{
 *   env: NodeJS.ProcessEnv,
 *   userShell: string | null | undefined,
 *   run: RunCommand,
 *   timeoutMs: number,
 *   onFailure?: (reason: string) => void,
 * }} ResolveLoginShellPathOptions
 */

/**
 * The user's login shell's `PATH`, or `null` when it cannot be had. Never rejects. `env` picks the
 * shell (`pickShell`) and is also the environment the shell runs in; `run` does the running and
 * owns the `timeoutMs` bound.
 *
 * Every failure -- the shell will not start, exits non-zero, runs out of time, prints no markers,
 * prints an empty `PATH` -- is the same `null`: the caller keeps the `PATH` it already has
 * (mac-app.md §5.1). `onFailure` is called once, with a one-line reason, when the answer is `null`,
 * so the caller can log why; this module logs nothing itself.
 *
 * @param {ResolveLoginShellPathOptions} options
 * @returns {Promise<string | null>}
 */
export async function resolveLoginShellPath(options) {
  const { env, userShell, run, timeoutMs, onFailure } = options;
  const shell = pickShell(env, userShell);
  const { command, args } = loginShellPathCommand(shell);

  let reason = "";
  try {
    const path = parseShellPath(await run(command, args, { timeoutMs, env }));
    if (path !== null) {
      return path;
    }
    reason = "it printed no PATH between the markers";
  } catch (error) {
    reason = error instanceof Error ? error.message : String(error);
  }

  try {
    onFailure?.(`${shell}: ${reason}`);
  } catch {
    // A logger that throws must not turn "keep the launch PATH" into a failed launch.
  }
  return null;
}

// ---------------------------------------------------------------------------------------
// The real runner, and the OS's idea of the user's shell (impure)
// ---------------------------------------------------------------------------------------

/** How long `main.js` gives the login shell to answer. The shell runs the user's rc files, which
 * can be slow (nvm, conda) or wedge (a prompt, the network); the window is waiting on this, so the
 * bound is short, and a miss is only a fallback to the launch `PATH`.
 *
 * PROVENANCE: mac-app.md §5.1's own figure (ruling of 2026-10-05), and the same 5 s both peers use for
 * this probe: opencode's `const TIMEOUT = 5_000`
 * (`../opencode/packages/desktop/src/main/shell-env.ts:5`) and t3code's `timeout: 5000`
 * (`../t3code/packages/shared/src/shell.ts:317`). Not a measurement of this machine: one interactive
 * login zsh here, with this maintainer's real rc files, answered in about 36 ms (six runs, 35-55 ms),
 * so 5 s is more than 100 times what a light setup needs. */
export const LOGIN_SHELL_PATH_TIMEOUT_MS = 5_000;

/** Most characters of stdout {@link runCommand} will keep before it gives up on the child.
 *
 * PROVENANCE: NONE -- sized by hand, like `STDERR_RING_BUFFER_CHARS` (`constants.js`). The answer is
 * one `PATH` (741 characters, 24 entries, on this maintainer's Mac) and the rest is whatever the rc
 * files print. 64 KiB is far above any of that and far below anything that matters to the heap. */
const MAX_OUTPUT_CHARS = 64 * 1024;

/**
 * The real {@link RunCommand}: `spawn` with stdin on `/dev/null`, stdout piped, stderr dropped
 * (an interactive shell with no terminal grumbles there, e.g. "no job control in this shell"; the
 * same shape opencode uses, `../opencode/packages/desktop/src/main/shell-env.ts:38`).
 *
 * `spawn` rather than `execFile`, for two measured reasons (macOS, Node 25, 2026-10-05). `execFile`
 * drops a `stdio` option, so its child's stdin is a socket, not `/dev/null`. And it settles only once
 * its child has gone, while its `timeout` kills with SIGTERM, which an interactive shell ignores:
 * `<shell> -l -i -c 'sleep 4; true'` under a 1.5 s `timeout` ran on for 4 s (ksh 3.5 s) and reported
 * success, for zsh, bash, sh, dash and ksh alike. A shell wedged on an rc file would hold the launch
 * for as long as it stayed wedged. So here the promise settles when the timer fires, whatever the
 * shell does next, and the kill is SIGKILL, because a SIGTERM would leave the wedged shell running.
 *
 * It waits for the child's stdout to close, not just for the shell to exit, so a background job an
 * rc file leaves holding that pipe open runs this out to `timeoutMs` and counts as a failure.
 *
 * @type {RunCommand}
 */
export function runCommand(command, args, options) {
  const { timeoutMs, env } = options;
  return new Promise((resolvePromise, rejectPromise) => {
    let settled = false;
    let stdout = "";

    const child = spawn(command, args, { env, stdio: ["ignore", "pipe", "ignore"] });
    // First, and persistent (`on`, not `once`): an error after the promise has settled must still
    // find a listener, or Node would throw it as an uncaught exception in the main process.
    child.on("error", (error) => finish(() => rejectPromise(error)));

    const timer = setTimeout(() => {
      child.kill("SIGKILL");
      finish(() => rejectPromise(new Error(`timed out after ${timeoutMs} ms`)));
    }, timeoutMs);

    /** @param {() => void} action */
    function finish(action) {
      if (settled) {
        return;
      }
      settled = true;
      clearTimeout(timer);
      child.stdout?.destroy();
      action();
    }

    // `stdout` is typed as always there, but it is missing when the OS refuses the spawn outright
    // (EMFILE); the `error` event above then settles the promise, so it is only touched with `?.`.
    child.stdout?.setEncoding("utf8");
    child.stdout?.on("data", (/** @type {string} */ chunk) => {
      stdout += chunk;
      if (stdout.length > MAX_OUTPUT_CHARS) {
        child.kill("SIGKILL");
        finish(() => rejectPromise(new Error(`it printed more than ${MAX_OUTPUT_CHARS} characters`)));
      }
    });
    child.stdout?.on("error", (error) => finish(() => rejectPromise(error)));
    child.on("close", (code, signal) => {
      finish(() => {
        if (code === 0) {
          resolvePromise(stdout);
        } else if (code === null) {
          rejectPromise(new Error(`killed by signal ${signal}`));
        } else {
          rejectPromise(new Error(`exited with code ${code}`));
        }
      });
    });
  });
}

/**
 * The login shell the OS records for this user (`os.userInfo().shell`), or `null` when it cannot
 * say: `userInfo` throws for a user with no entry in the user database, and reports no shell on
 * some systems.
 *
 * @returns {string | null}
 */
export function osUserShell() {
  try {
    return userInfo().shell;
  } catch {
    return null;
  }
}
