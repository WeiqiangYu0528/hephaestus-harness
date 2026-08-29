// The Playwright fixture (web-client-plan.md Task 8, spec §10.2, §10.3). Ports
// `crates/tui/tests/end_to_end.rs:62-85`'s own harness scheme to TypeScript: a unique temp
// database per test file (process id + wall-clock nanoseconds + a per-process counter, no
// `tempfile`-shaped convenience helper), a real `scripted_daemon` subprocess, and a
// signal-then-kill teardown that removes the database and its `-wal`/`-shm` siblings with
// failures ignored so a cleanup error can never mask a prior assertion.
//
// NEVER reads the user's real registry (`~/.hephaestus`): every spawned daemon gets its OWN
// `HEPH_STATE_DIR`, unique per test file, so a test run cannot see -- or collide with -- a real
// project's daemon record.
import { spawn } from "node:child_process";
import type { ChildProcessByStdio } from "node:child_process";
import type { Readable } from "node:stream";
import { mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { test as base } from "@playwright/test";

const HERE = dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = resolve(HERE, "..", "..");
export const SCRIPTED_DAEMON_BINARY = join(REPO_ROOT, "target", "debug", "examples", "scripted_daemon");
export const DEFAULT_PLAN = join(HERE, "plans", "echo.json");

/** How long `stopDaemon` waits for a graceful exit after `SIGTERM` before escalating to
 * `SIGKILL` (spec §10.2's own words: "signalled, then killed after a bounded deadline").
 * PROVENANCE: NONE -- not a measured value; `crates/tui/tests/end_to_end.rs` bounds its own
 * shutdown wait at a similar order of magnitude for the same reason (a test process that never
 * dies must fail loudly, not hang the suite). Long enough that an ordinary, unloaded
 * `scripted_daemon` (no live turn, no open connection to drain) has ample time to unwind its
 * accept thread; short enough that a genuinely wedged process does not stall the whole run. */
const GRACEFUL_SHUTDOWN_DEADLINE_MS = 2000;

let counter = 0;

/** A fresh, collision-free path -- no `tempfile` dependency, mirroring
 * `crates/tui/tests/end_to_end.rs:65-76`'s own scheme exactly: the process id, the wall clock
 * (nanosecond-resolution via `process.hrtime.bigint()`, not merely `Date.now()`'s millisecond
 * resolution), and a per-process counter, so two calls in the same millisecond of the same
 * process still never collide. */
function uniqueTempPath(label: string, extension: string): string {
  const n = counter++;
  const nowNs = process.hrtime.bigint();
  return join(tmpdir(), `hephaestus-web-e2e-${label}-${process.pid}-${nowNs}-${n}.${extension}`);
}

/** Best-effort cleanup of the db file and SQLite's WAL/SHM siblings, mirroring
 * `crates/tui/tests/end_to_end.rs:81-85`'s own `remove_db` and its own stated rationale:
 * failures are ignored because a leftover temp file is not a test failure, and a prior failed
 * assertion must never be masked by a cleanup error. */
function removeDbAndSiblings(dbPath: string): void {
  for (const path of [dbPath, `${dbPath}-wal`, `${dbPath}-shm`]) {
    try {
      rmSync(path, { force: true });
    } catch {
      // Ignored -- see this function's own doc.
    }
  }
}

/** Reads `scripted_daemon`'s one machine-readable stdout line
 * (`{"listening":"127.0.0.1:PORT","secret":"<64 hex>"}`) -- event-driven, no timer: this
 * resolves the moment the line arrives, or rejects the moment the process exits first (a loud
 * failure instead of a silent hang), never by waiting out a clock. Playwright's own test
 * timeout is the backstop if the process hangs before either happens. */
function waitForListeningLine(child: ChildProcessByStdio<null, Readable, Readable>): Promise<{ port: number; secret: string }> {
  return new Promise((resolvePromise, rejectPromise) => {
    let buffer = "";
    let settled = false;

    const onData = (chunk: Buffer): void => {
      buffer += chunk.toString("utf8");
      const newlineIndex = buffer.indexOf("\n");
      if (newlineIndex === -1) {
        return;
      }
      const line = buffer.slice(0, newlineIndex);
      settled = true;
      child.stdout.off("data", onData);
      try {
        const parsed = JSON.parse(line) as { listening: string; secret: string };
        const portText = parsed.listening.split(":").at(-1);
        const port = Number(portText);
        if (!Number.isInteger(port) || port <= 0) {
          throw new Error(`could not parse a port out of "${parsed.listening}"`);
        }
        resolvePromise({ port, secret: parsed.secret });
      } catch (error) {
        rejectPromise(
          new Error(`scripted_daemon's first stdout line was not the expected listening JSON: ${line} (${String(error)})`),
        );
      }
    };

    child.stdout.on("data", onData);
    child.once("error", (error) => {
      if (!settled) {
        rejectPromise(error);
      }
    });
    child.once("exit", (code, signal) => {
      if (!settled) {
        rejectPromise(new Error(`scripted_daemon exited before printing its listening line (code=${code}, signal=${signal})`));
      }
    });
  });
}

/** Signals, then kills, `child` -- spec §10.2's own words. Races a real `exit` event against a
 * hard deadline (`GRACEFUL_SHUTDOWN_DEADLINE_MS`): this is a process-lifecycle escalation, not
 * a test waiting out an application state with a sleep (Constraint 23's actual target), which
 * is why this file is deliberately EXCLUDED from `eslint.config.js`'s `tests/e2e/**`-scoped
 * `setTimeout` ban -- see that config's own comment. Resolves once the process is confirmed
 * gone; a leaked daemon here is exactly what `first-light.spec.ts`'s teardown-proof flow exists
 * to catch, so this function must never resolve while the process might still be alive. */
function stopDaemon(child: ChildProcessByStdio<null, Readable, Readable>): Promise<void> {
  return new Promise((resolvePromise) => {
    if (child.exitCode !== null || child.signalCode !== null) {
      resolvePromise();
      return;
    }
    let done = false;
    const finish = (): void => {
      if (done) {
        return;
      }
      done = true;
      clearTimeout(escalate);
      resolvePromise();
    };
    child.once("exit", finish);
    const escalate = setTimeout(() => {
      if (!done) {
        child.kill("SIGKILL");
      }
    }, GRACEFUL_SHUTDOWN_DEADLINE_MS);
    child.kill("SIGTERM");
  });
}

/** `true` iff `pid` still names a live process (`kill -0`'s own semantics) -- used only by
 * `teardownIsReal.spec.ts`-shaped assertions that the daemon is actually gone, never by
 * `stopDaemon` itself (which trusts the `exit` event, not polling). */
export function isProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

export interface DaemonHandle {
  readonly pid: number;
  readonly port: number;
  readonly secret: string;
  readonly dbPath: string;
  readonly stateDir: string;
  /** Kills the daemon on the SAME recorded port -- Task 16's transport-loss flow (out of this
   * batch's own scope; exposed here because Task 8's own text asks for it). If the OS refuses
   * to re-bind the identical port while the old socket lingers in `TIME_WAIT`, that is a
   * FINDING for `gateway` (missing `SO_REUSEADDR`) to report -- never a reason to add a sleep
   * here to wait out `TIME_WAIT`. */
  restart(): Promise<void>;
  stop(): Promise<void>;
}

/** Spawns a fresh `scripted_daemon` against a brand-new temp database and `HEPH_STATE_DIR`,
 * parses its listening line, and returns a handle. `plan` defaults to `plans/echo.json`
 * (`{"turns": []}` -- Task 8's own milestone needs no session, let alone a turn).
 *
 * `echo`: Task 13's own small necessary widening of this file (`web-client-plan.md`'s own file
 * list does not name `tests/harness.ts` for Task 12/13/14, but flow 5 -- "an approval/request
 * against a server that never advertised Approvals" -- has no other way to reach a REAL
 * `v1_without_loop` daemon: `scripted_daemon`'s `--plan FILE` mode is `Server::with_controls`
 * unconditionally, so it always advertises `v1_with_controls`, and only `--echo`
 * (`Server::with_ingredients`, `crates/server/src/dispatch.rs`'s `EchoIngredients`) advertises
 * the pre-split set this flow needs). Mutually exclusive with `plan`, mirroring
 * `scripted_daemon`'s own `--echo`/`--plan` exclusivity. */
export async function spawnDaemon(options?: {
  readonly plan?: string;
  readonly protocolVersion?: number;
  readonly echo?: boolean;
}): Promise<DaemonHandle> {
  const plan = options?.plan ?? DEFAULT_PLAN;
  const echo = options?.echo ?? false;
  const dbPath = uniqueTempPath("db", "db");
  const stateDir = uniqueTempPath("state", "dir");
  mkdirSync(stateDir, { recursive: true });

  const modeArgs = echo ? ["--echo"] : ["--plan", plan];
  const args = ["--db", dbPath, "--listen", "ws://127.0.0.1:0", ...modeArgs];
  if (options?.protocolVersion !== undefined) {
    args.push("--protocol-version", String(options.protocolVersion));
  }

  let child = spawn(SCRIPTED_DAEMON_BINARY, args, {
    cwd: REPO_ROOT,
    env: { ...process.env, HEPH_STATE_DIR: stateDir },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let { port, secret } = await waitForListeningLine(child);
  const capturedPort = port;

  const handle: DaemonHandle = {
    get pid() {
      return child.pid ?? -1;
    },
    get port() {
      return port;
    },
    get secret() {
      return secret;
    },
    dbPath,
    stateDir,
    async restart() {
      await stopDaemon(child);
      child = spawn(
        SCRIPTED_DAEMON_BINARY,
        ["--db", dbPath, "--listen", `ws://127.0.0.1:${capturedPort}`, ...modeArgs],
        {
          cwd: REPO_ROOT,
          env: { ...process.env, HEPH_STATE_DIR: stateDir },
          stdio: ["ignore", "pipe", "pipe"],
        },
      );
      const relisten = await waitForListeningLine(child);
      port = relisten.port;
      secret = relisten.secret;
    },
    async stop() {
      await stopDaemon(child);
      removeDbAndSiblings(dbPath);
      try {
        rmSync(stateDir, { recursive: true, force: true });
      } catch {
        // Ignored -- see `removeDbAndSiblings`'s own doc for the same rationale.
      }
    },
  };
  return handle;
}

export function daemonUrl(handle: Pick<DaemonHandle, "port" | "secret">): string {
  return `http://127.0.0.1:${handle.port}/#k=${handle.secret}`;
}

export interface HephaestusFixtures {
  daemon: DaemonHandle;
}

/** The one fixture Task 8's own text asks for: mints the daemon, and on teardown stops it and
 * proves it is gone. `first-light.spec.ts`'s own "teardown is real" flow asserts on
 * `isProcessAlive`/the removed db file directly, using this same `daemon` fixture, rather than
 * this file asserting on itself. */
export const test = base.extend<HephaestusFixtures>({
  // eslint-disable-next-line no-empty-pattern -- Playwright's own fixture signature shape.
  daemon: async ({}, use) => {
    const handle = await spawnDaemon();
    await use(handle);
    await handle.stop();
  },
});

export { expect } from "@playwright/test";
