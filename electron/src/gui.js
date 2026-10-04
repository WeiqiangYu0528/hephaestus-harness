// @ts-check
// The daemon seam (electron-shell-plan.md Task 2; electron-shell.md §2.1, §2.2, §2.3, §2.5).
// This module drives the real `hephaestus` binary and reads exactly one line from its stdout —
// it does not speak the wire protocol, does not read the daemon registry, and does not
// reimplement discover-or-start (Global Constraint 6). No Electron here by design: the only
// imports below are `node:child_process` (to spawn `hephaestus gui`) and `node:path` /
// `node:os` — used ONLY by the cwd guard (`resolve` normalizes a relative or trailing-slash
// cwd before comparing it; `homedir` because the guard is about THIS machine's real home
// directory, spec §2.5, not anything a caller can override). That is what makes every export
// below testable with plain `node --test` — no browser, no daemon, no network.
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { homedir } from "node:os";
import { join as joinPath, resolve as resolvePath } from "node:path";

import { GUI_SPAWN_TIMEOUT_MS, STDERR_RING_BUFFER_CHARS } from "./constants.js";

// ---------------------------------------------------------------------------------------
// parseGuiOutput
// ---------------------------------------------------------------------------------------

/** The accept pattern spec §2.2 states precisely — and nothing looser (spec §2.2's own words):
 * a hypothetical `?token=` regression in `cli` must fail HERE, not silently downgrade
 * gateway-crate.md §5.6's "the secret rides the fragment, never a query string" ruling.
 *
 * Exported (2026-10-04) so `project.js`'s `withProjectMenuFlag` reuses THIS pattern instead of
 * keeping a second copy of it: the launch flag is appended only to a URL this exact pattern
 * accepts, so the two can never disagree about what a daemon URL looks like. */
export const GUI_URL_PATTERN = /^http:\/\/[^/\s]+\/#k=[0-9a-f]{64}$/;

/** Recognizes the secret riding a query string instead of the fragment — spec §2.2's own named
 * regression case. Deliberately looser than {@link GUI_URL_PATTERN}: this is a classifier for
 * a BAD line, not a validator for a good one, so it also catches a `k=` parameter that is not
 * the first one (`&k=`). */
const QUERY_STRING_CREDENTIAL_PATTERN = /[?&]k=/;

/** Longest prefix of an offending line this module will ever echo into a message.
 *
 * PROVENANCE: NONE. Sized by hand against `hephaestus 0.1.0-dev — event-sourced agent harness
 * (pre-1.0)` (`crates/cli/src/main.rs`'s own REPL banner) plus headroom for a realistic host;
 * not a measurement. */
const MAX_ECHOED_LINE_CHARS = 120;

/**
 * Strips everything from the first `#` or `?` onward, then truncates. Every message this
 * module builds that might echo part of `hephaestus gui`'s stdout line goes through this FIRST
 * — Global Constraint 3: a malformed line that carries a credential-shaped fragment (the
 * `?k=` regression, or a `#k=` fragment that is merely the wrong length) must never have that
 * fragment reach a human or a log. A well-formed diagnostic line (a banner, a wrong scheme) has
 * no `#`/`?` at all, so this is a no-op for the common case and a hard guarantee for the
 * dangerous one.
 *
 * @param {string} line
 * @returns {string}
 */
function redactForLog(line) {
  const head = line.split(/[#?]/, 1)[0] ?? "";
  return head.length > MAX_ECHOED_LINE_CHARS ? `${head.slice(0, MAX_ECHOED_LINE_CHARS)}…` : head;
}

/**
 * Belt-and-suspenders scrub applied to text this module did NOT compose itself — `hephaestus
 * gui`'s own captured stderr (Task 2's own test 6 checks every string this module produces,
 * not only the ones built by hand above). `discover_or_start`/`run_gui`'s stderr diagnostics
 * never carry the secret by construction (spec §3.1 — the secret rides stdout's one line,
 * nothing else), so this should never fire; it costs one `replace` to guarantee that rather
 * than trust it.
 *
 * @param {string} text
 * @returns {string}
 */
function scrubAnyCredentialFragment(text) {
  // The replacement names neither marker literally (no `#k=`, no `?k=` in the output) — Global
  // Constraint 3's own test asserts that exact sequence appears nowhere in a string this module
  // produces, with no carve-out for "it's just naming the format".
  return text.replace(/[?#]k=[0-9a-f]+/gi, "<redacted-credential>");
}

/**
 * @typedef {{ ok: true, url: string }} ParsedGuiOutputOk
 * @typedef {{
 *   ok: false,
 *   kind: "empty" | "not-a-url" | "wrong-scheme" | "query-string-credential" |
 *         "missing-secret" | "bad-secret-shape",
 *   message: string,
 * }} ParsedGuiOutputFail
 * @typedef {ParsedGuiOutputOk | ParsedGuiOutputFail} ParsedGuiOutput
 */

/**
 * Pure. Classifies one line of `hephaestus gui`'s stdout against spec §2.2's accept pattern,
 * with a distinguishable, typed reason for every way a line can fail it — so a hypothetical
 * `?token=`/`?k=` regression in `cli` becomes a test failure here (spec §2.2), not a silent
 * downgrade of gateway-crate.md §5.6's "fragment, never a query string" ruling.
 *
 * @param {string} line
 * @returns {ParsedGuiOutput}
 */
export function parseGuiOutput(line) {
  const trimmed = line.replace(/\r?\n$/, "");

  if (trimmed.length === 0) {
    return {
      ok: false,
      kind: "empty",
      message: "hephaestus gui printed no output before its stdout pipe closed",
    };
  }

  if (GUI_URL_PATTERN.test(trimmed)) {
    return { ok: true, url: trimmed };
  }

  if (!trimmed.startsWith("http://")) {
    if (trimmed.startsWith("https://")) {
      return {
        ok: false,
        kind: "wrong-scheme",
        message:
          `hephaestus gui's first stdout line uses "https://" — expected "http://": ` +
          `"${redactForLog(trimmed)}"`,
      };
    }
    return {
      ok: false,
      kind: "not-a-url",
      message:
        `hephaestus gui's first stdout line was not a URL: "${redactForLog(trimmed)}" — ` +
        "expected an http:// URL carrying the daemon's credential in its fragment (spec §2.2)",
    };
  }

  // Never spell out the literal marker (`#` + `k` + `=`) in a message below, even to name it —
  // Global Constraint 3's own test asserts that exact three-character sequence appears NOWHERE
  // in a string this module produces, on the theory that a rule with no exceptions is the one
  // that cannot be gotten wrong by a future edit that adds "just one more" explanatory mention.
  const hasFragmentSecret = trimmed.includes("#k=");
  if (!hasFragmentSecret && QUERY_STRING_CREDENTIAL_PATTERN.test(trimmed)) {
    return {
      ok: false,
      kind: "query-string-credential",
      message:
        "hephaestus gui's first stdout line carries its secret in the query string instead " +
        "of the URL fragment — refusing to navigate (gateway-crate.md §5.6)",
    };
  }
  if (!hasFragmentSecret) {
    return {
      ok: false,
      kind: "missing-secret",
      message:
        `hephaestus gui's first stdout line has no credential fragment: ` +
        `"${redactForLog(trimmed)}"`,
    };
  }
  return {
    ok: false,
    kind: "bad-secret-shape",
    message:
      "hephaestus gui's first stdout line's credential fragment is not exactly 64 lowercase " +
      `hex characters (line begins "${redactForLog(trimmed)}")`,
  };
}

// ---------------------------------------------------------------------------------------
// resolveBinary
// ---------------------------------------------------------------------------------------

/** @typedef {{ ok: true, command: string, source: "HEPHAESTUS_BIN" | "BUNDLED" | "PATH" }} ResolvedBinaryOk */
/** @typedef {{ ok: false, kind: "not-found", message: string }} ResolvedBinaryFail */
/** @typedef {ResolvedBinaryOk | ResolvedBinaryFail} ResolvedBinary */

/** @typedef {{ isPackaged: boolean, resourcesPath: string }} Packaging */

/**
 * Builds `resolveBinary`'s `"not-found"` message. Unpackaged (or `packaging` omitted/
 * `isPackaged: false`), this is byte-identical to the original two-rung message
 * (mac-app-plan.md Task 5's own "byte-identical behavior" requirement) — the bundled-rung
 * clause is spliced in only when a bundled path was actually checked.
 *
 * @param {Packaging | undefined} packaging
 * @param {string | undefined} checkedBundledPath
 * @returns {string}
 */
function buildNotFoundMessage(packaging, checkedBundledPath) {
  if (!(packaging && packaging.isPackaged) || checkedBundledPath === undefined) {
    return (
      "could not find the hephaestus binary: $HEPHAESTUS_BIN is not set, and $PATH is not " +
      "set either so there is nowhere to look for `hephaestus` on it — build it " +
      "(`cargo build -p hephaestus-cli`) and set $HEPHAESTUS_BIN, or install it on $PATH " +
      "(spec §2.3)"
    );
  }
  return (
    "could not find the hephaestus binary: $HEPHAESTUS_BIN is not set, no bundled binary was " +
    `found at ${checkedBundledPath}, and $PATH is not set either so there is nowhere to look ` +
    "for `hephaestus` on it — build it (`cargo build -p hephaestus-cli`) and set " +
    "$HEPHAESTUS_BIN, or install it on $PATH (spec §2.3, mac-app.md §5.1)"
  );
}

/**
 * Pure function of its two arguments (mac-app.md §5.1's own words) — resolution order, first
 * hit wins: `$HEPHAESTUS_BIN` (spec §2.3, unchanged, still first — an explicit override must
 * still win) → the bundled binary at `<packaging.resourcesPath>/bin/hephaestus`, only when
 * `packaging.isPackaged` (mac-app.md §5.1's new third rung, tried between the existing two) →
 * `hephaestus` on `$PATH` (spec §2.3, unchanged, still last). Nothing else — no `target/debug`
 * guessing, no `which` heuristics (spec §2.3's own words).
 *
 * Rung 1 and rung 3 still never touch the filesystem — rung 3 returns the bare command name
 * `"hephaestus"` and lets the OS's own `execvp`-style `$PATH` search (which `child_process.spawn`
 * performs for a bare command with no path separator) resolve it at spawn time; re-implementing
 * that search here would be a second, driftable copy of what the OS already does, which is
 * exactly the ruling spec §2.3 refuses. Rung 2 is the one place this function reads the
 * filesystem at all — an `existsSync` check for "does a file exist at the known bundled path,"
 * not a `which` heuristic, because the path itself is not searched for, only confirmed.
 *
 * `gui.js` imports no Electron module (electron-shell-plan.md Task 2's own rule, preserved):
 * `packaging` is plain data the caller (`main.js`) computes from `app.isPackaged`/
 * `process.resourcesPath` and passes in, the same way `env` already is.
 *
 * @param {NodeJS.ProcessEnv} env
 * @param {Packaging} [packaging]
 * @returns {ResolvedBinary}
 */
export function resolveBinary(env, packaging) {
  const fromEnvVar = env.HEPHAESTUS_BIN;
  if (typeof fromEnvVar === "string" && fromEnvVar.length > 0) {
    return { ok: true, command: fromEnvVar, source: "HEPHAESTUS_BIN" };
  }

  /** @type {string | undefined} */
  let checkedBundledPath;
  if (packaging && packaging.isPackaged) {
    checkedBundledPath = joinPath(packaging.resourcesPath, "bin", "hephaestus");
    if (existsSync(checkedBundledPath)) {
      return { ok: true, command: checkedBundledPath, source: "BUNDLED" };
    }
  }

  const path = env.PATH;
  if (typeof path === "string" && path.length > 0) {
    return { ok: true, command: "hephaestus", source: "PATH" };
  }

  return {
    ok: false,
    kind: "not-found",
    message: buildNotFoundMessage(packaging, checkedBundledPath),
  };
}

// ---------------------------------------------------------------------------------------
// spawnGui
// ---------------------------------------------------------------------------------------

/**
 * The cwd guard (spec §2.5): refuses when `cwd` resolves to `/` or to this machine's real home
 * directory. Lives here, not in `main.js`, because it is a property of the invocation, not of
 * the window (Task 2's own text) — without it, a double-clicked `.app` (cwd `/`) would
 * silently start a daemon for `/` and attach an agent to the user's whole root filesystem; the
 * same is true, one level down, of the user's whole home directory. The reason is the agent's
 * scope: everything under its cwd counts as "inside the project", so `write` and `edit` there
 * are unasked (auto-mode.md §10.5). It is not the database: that now lives under
 * `$HEPH_STATE_DIR`, never at `<cwd>/hephaestus.db` (state-dir.md §9).
 *
 * @param {string} cwd
 * @returns {{ refused: false, resolved: string } | { refused: true, resolved: string }}
 */
function checkCwdGuard(cwd) {
  const resolved = resolvePath(cwd);
  if (resolved === "/" || resolved === resolvePath(homedir())) {
    return { refused: true, resolved };
  }
  return { refused: false, resolved };
}

/**
 * @param {string} resolved
 * @returns {string}
 */
function cwdGuardMessage(resolved) {
  const what = resolved === "/" ? "the root filesystem" : "the user's home directory";
  return (
    `refusing to start a daemon for ${what} (${JSON.stringify(resolved)}) — its agent would ` +
    `treat everything under it as the project and edit files there without asking ` +
    `(electron-shell.md §2.5)`
  );
}

/**
 * @typedef {{
 *   kind: "cwd-refused" | "binary-not-found" | "parse-failed" | "spawn-error" | "exited" |
 *         "timeout",
 *   message: string,
 *   stderrTail: string,
 * }} GuiSpawnFailure
 */

/**
 * @typedef {{
 *   cwd: string,
 *   db?: string,
 *   config?: string,
 *   env: NodeJS.ProcessEnv,
 *   packaging?: Packaging,
 * }} SpawnGuiOptions
 */

/**
 * Spawns `hephaestus gui --no-open [--db PATH] [--config PATH]` (spec §2.1, §2.2) and resolves
 * with the URL on the first stdout line, or rejects with a typed {@link GuiSpawnFailure}
 * carrying the captured stderr tail. Global Constraint 6: this does not reimplement
 * discover-or-start, does not read the registry, and does not adopt the daemon `hephaestus gui`
 * may have started — that daemon is a different process in its own process group
 * (`spawn_daemon`'s `process_group(0)`) and this function never waits on it or signals it.
 *
 * Emits no console output of any kind, on any path — Global Constraint 3: the simplest way to
 * guarantee nothing this module does ever logs the secret is for this module to never log
 * anything at all. Any user-facing logging (e.g. "started a daemon for <cwd>") is `main.js`'s
 * job (Task 4), which logs the origin only, never the fragment this function resolves with.
 *
 * @param {SpawnGuiOptions} options
 * @returns {Promise<string>}
 */
export function spawnGui(options) {
  const guard = checkCwdGuard(options.cwd);
  if (guard.refused) {
    return Promise.reject(
      /** @type {GuiSpawnFailure} */ ({
        kind: "cwd-refused",
        message: cwdGuardMessage(guard.resolved),
        stderrTail: "",
      }),
    );
  }

  const resolvedBinary = resolveBinary(options.env, options.packaging);
  if (!resolvedBinary.ok) {
    return Promise.reject(
      /** @type {GuiSpawnFailure} */ ({
        kind: "binary-not-found",
        message: resolvedBinary.message,
        stderrTail: "",
      }),
    );
  }
  const command = resolvedBinary.command;

  const args = ["gui", "--no-open"];
  if (options.db !== undefined) {
    args.push("--db", options.db);
  }
  if (options.config !== undefined) {
    args.push("--config", options.config);
  }

  return new Promise((resolvePromise, rejectPromise) => {
    let settled = false;
    let stdoutBuffer = "";
    let stderrTail = "";

    const child = spawn(command, args, {
      cwd: guard.resolved,
      env: options.env,
      stdio: ["ignore", "pipe", "pipe"],
    });

    const timer = setTimeout(() => {
      finish(() => {
        child.kill();
        rejectPromise(
          /** @type {GuiSpawnFailure} */ ({
            kind: "timeout",
            message:
              `hephaestus gui produced no output within ${GUI_SPAWN_TIMEOUT_MS}ms; killed it ` +
              "(spec §2.2)",
            stderrTail: scrubAnyCredentialFragment(stderrTail),
          }),
        );
      });
    }, GUI_SPAWN_TIMEOUT_MS);

    /** @param {() => void} action */
    function finish(action) {
      if (settled) {
        return;
      }
      settled = true;
      clearTimeout(timer);
      child.stdout.removeListener("data", onStdoutData);
      child.stderr.removeListener("data", onStderrData);
      action();
    }

    /** @param {Buffer} chunk */
    function onStderrData(chunk) {
      stderrTail += chunk.toString("utf8");
      if (stderrTail.length > STDERR_RING_BUFFER_CHARS) {
        stderrTail = stderrTail.slice(stderrTail.length - STDERR_RING_BUFFER_CHARS);
      }
    }

    /** @param {Buffer} chunk */
    function onStdoutData(chunk) {
      stdoutBuffer += chunk.toString("utf8");
      const newlineIndex = stdoutBuffer.indexOf("\n");
      if (newlineIndex === -1) {
        return;
      }
      const line = stdoutBuffer.slice(0, newlineIndex);
      // "The stdout pipe closes after one line. Do not keep reading." (spec §2.2) — stop
      // listening the moment a full line has arrived; `hephaestus gui` exits on its own right
      // after printing it (`run_gui` returns `ExitCode::SUCCESS`), and this function never
      // waits on or adopts that exit (Global Constraint 6).
      const parsed = parseGuiOutput(line);
      finish(() => {
        child.stdout.destroy();
        if (parsed.ok) {
          resolvePromise(parsed.url);
          return;
        }
        rejectPromise(
          /** @type {GuiSpawnFailure} */ ({
            kind: "parse-failed",
            message: parsed.message,
            stderrTail: scrubAnyCredentialFragment(stderrTail),
          }),
        );
      });
    }

    child.stdout.on("data", onStdoutData);
    child.stderr.on("data", onStderrData);

    child.once("error", (error) => {
      finish(() => {
        rejectPromise(
          /** @type {GuiSpawnFailure} */ ({
            kind: "spawn-error",
            message: `could not spawn ${command}: ${error.message}`,
            stderrTail: scrubAnyCredentialFragment(stderrTail),
          }),
        );
      });
    });

    child.once("close", (code, signal) => {
      finish(() => {
        rejectPromise(
          /** @type {GuiSpawnFailure} */ ({
            kind: "exited",
            message:
              "hephaestus gui exited before printing a URL " +
              `(code=${code === null ? "null" : code}, signal=${signal === null ? "null" : signal})`,
            stderrTail: scrubAnyCredentialFragment(stderrTail),
          }),
        );
      });
    });
  });
}
