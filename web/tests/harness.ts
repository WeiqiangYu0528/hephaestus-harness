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
import { mkdirSync, readFileSync, rmSync } from "node:fs";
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

/** How long `restart()` waits between a failed rebind attempt and the next one (Task 16's own
 * finding, `restart`'s own doc comment). PROVENANCE: NONE -- not a measured OS TIME_WAIT
 * duration (which is typically tens of SECONDS, far longer than this suite could afford to
 * wait per restart); short enough that five attempts finish well inside a single test's own
 * timeout, and long enough that consecutive attempts are not a busy-loop. */
const RESTART_RETRY_BACKOFF_MS = 200;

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
  /** The daemon PROCESS's own working directory -- `std::env::current_dir()` on the Rust side,
   * which becomes `SessionConfig.cwd` and therefore `hephaestus_vcs`'s snapshot root (diffs.md
   * §2.3), and the root `LiveSkillSource::index`/`read_body` resolve `project_root(cwd)` against
   * (skills.md §3.1, skills-plan.md Task 17). `REPO_ROOT` unless `spawnDaemon` was given a
   * `workspace` or `cwd` option (diffs-plan.md Task 13, skills-plan.md Task 17), in which case
   * it is a fresh, per-call temp directory -- never this actual monorepo checkout, which is
   * itself a git repository and must never receive a scripted turn's real filesystem writes. */
  readonly cwd: string;
  /** `--method-log PATH`'s destination (web-client-plan.md Task 18, layer 2), or `null` when
   * `spawnDaemon` was not asked for one -- `crates/gateway/examples/scripted_daemon.rs`'s own
   * `method_log_observer` records every method a real admitted connection's reader thread
   * parses, in arrival order, one per line. Read it back with {@link readMethodLog}. */
  readonly methodLogPath: string | null;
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
  /** Task 18's own small necessary widening of this file (the plan's file list names
   * `tests/harness.ts` for this task directly: "surface the `--method-log` path"): when `true`,
   * a fresh temp path is minted and passed as `--method-log PATH`, and the handle's own
   * {@link DaemonHandle.methodLogPath} carries it so `coverage.spec.ts` can read it back with
   * {@link readMethodLog}. `false`/omitted matches every other spec's daemon exactly (no flag,
   * `methodLogPath: null`) -- this is opt-in, not a default every spec now pays a file-IO cost
   * for. */
  readonly methodLog?: boolean;
  /** diffs-plan.md Task 13's own small necessary widening of this file (not named in that
   * task's file list, same shape as `echo`'s and `methodLog`'s own additions above, each a
   * prior task's "own small necessary widening" for a flow this fixture had no other way to
   * reach): overrides the daemon PROCESS's own cwd away from `REPO_ROOT`.
   *
   * `REPO_ROOT` -- this actual monorepo checkout -- IS a git repository, so `diff.spec.ts`'s
   * real-repository flow (a scripted `write` tool call, which must land somewhere disposable)
   * cannot run there without dropping real files into this checkout. Both variants below mint a
   * fresh, per-call temp directory instead (never shared, never `REPO_ROOT`):
   *
   * - `"git"`: also passes `--git-init` (Task 13's own `scripted_daemon` mode), so the fresh
   *   directory is a real repository by the time the daemon's first turn runs.
   * - `"plain"`: mints the same kind of fresh directory but leaves it as an ordinary,
   *   non-git directory -- `diff.spec.ts`'s own `NoRepository` flow, proving the honesty state
   *   renders correctly, not merely that `REPO_ROOT` (this checkout) happens to be a repo. */
  readonly workspace?: "git" | "plain";
  /** compaction-plan.md Task 14's own small necessary widening of this file (same shape as
   * `workspace`'s own addition above): passed straight through as
   * `scripted_daemon`'s `--compaction-window N` (`--plan`-only; that file's own header doc has
   * the full rationale). Omitted -- the default, matching every other spec's daemon -- leaves
   * `SessionConfig::context_window` at `None`, `compaction.spec.ts`'s own flow (b) (the
   * no-window daemon `/compact` renders `NoContextWindow` against). */
  readonly compactionWindow?: number;
  /** skills-plan.md Task 17's own small necessary widening of this file (same shape as
   * `workspace`'s own addition above, a prior task's own file for a flow this fixture had no
   * other way to reach): an explicit daemon-process working directory the CALLER creates and
   * owns. `web/tests/e2e/skills.spec.ts` seeds `<cwd>/.hephaestus/skills/<name>/SKILL.md`
   * before calling `spawnDaemon` at all -- `LiveSkillSource::index`/`read_body`
   * (`crates/server/src/dispatch.rs`) scan whatever is REALLY on disk, fresh, at
   * `session/create`/`turn/submit` time (skills.md §4.5), so the fixture only has to exist
   * before the daemon's first REQUEST, not before its `spawn` -- but a directory `spawnDaemon`
   * itself minted AFTER the caller already built a fixture tree around a path it chose would be
   * a different, unrelated directory. Takes precedence over `workspace` when both are given
   * (a caller should pass at most one); unlike `workspace`'s own `workspaceDir`, this function
   * never `mkdirSync`s or `rmSync`s it -- the caller's fixture, the caller's cleanup. */
  readonly cwd?: string;
  /** subagents-plan.md Task 11's own small necessary widening of this file (same shape as
   * `workspace`'s/`compactionWindow`'s own additions above): passed straight through as
   * `scripted_daemon`'s `--subagents` (`--plan`-only; that file's own header doc has the full
   * rationale). Omitted -- the default, matching every other spec's daemon -- leaves
   * `SubagentConfig::enabled` `false` and `task` out of the catalog entirely
   * (`web/tests/e2e/subagent.spec.ts`'s own negative flow, the Constraint 17 proof); `true`
   * is that same file's positive flow. */
  readonly subagents?: boolean;
  /** mcp-plan.md Task 16's own small necessary widening of this file (same shape as
   * `subagents`'s own addition above): passed straight through as `scripted_daemon`'s `--mcp`
   * (`--plan`-only; that file's own header doc has the full rationale). Omitted -- the default,
   * matching every other spec's daemon -- leaves the catalog with no `mcp_search`/`mcp_call` at
   * all and writes no `.mcp.json`; `true` writes a real `.mcp.json` at the daemon's own `cwd`
   * (one healthy "fixture" server, one deliberately unreachable "dead" one) and wires a real
   * `McpAdapter`/`PinStore` pool over it -- `web/tests/e2e/mcp.spec.ts`'s own flows. */
  readonly mcp?: boolean;
  /** hooks-plan.md Task 13's own small necessary widening of this file (same shape as
   * `mcp`'s own addition above, "the plan's file list does not name `tests/harness.ts`" one
   * more time): passed straight through as `scripted_daemon`'s `--hooks` (`--plan`-only; that
   * file's own header doc has the full rationale). Omitted -- the default, matching every
   * other spec's daemon -- leaves `Server::set_hooks` never called at all, byte-identical to a
   * pre-hooks daemon (hooks.md §9); `true` writes a real `hooks.json` at the daemon's own
   * `HEPH_STATE_DIR` (a `Bash`-matched handler that always denies, a `Read`-matched handler
   * that always times out into a real approval) -- `web/tests/e2e/hooks.spec.ts`'s own two
   * flows. */
  readonly hooks?: boolean;
}): Promise<DaemonHandle> {
  const plan = options?.plan ?? DEFAULT_PLAN;
  const echo = options?.echo ?? false;
  const dbPath = uniqueTempPath("db", "db");
  const stateDir = uniqueTempPath("state", "dir");
  mkdirSync(stateDir, { recursive: true });
  const methodLogPath = options?.methodLog === true ? uniqueTempPath("method-log", "log") : null;
  const workspace = options?.workspace;
  const workspaceDir = workspace !== undefined ? uniqueTempPath(`workspace-${workspace}`, "dir") : null;
  if (workspaceDir !== null) {
    mkdirSync(workspaceDir, { recursive: true });
  }
  const daemonCwd = options?.cwd ?? workspaceDir ?? REPO_ROOT;

  const modeArgs = echo ? ["--echo"] : ["--plan", plan];
  if (workspace === "git") {
    modeArgs.push("--git-init");
  }
  if (options?.compactionWindow !== undefined) {
    modeArgs.push("--compaction-window", String(options.compactionWindow));
  }
  if (options?.subagents === true) {
    modeArgs.push("--subagents");
  }
  if (options?.mcp === true) {
    modeArgs.push("--mcp");
  }
  if (options?.hooks === true) {
    modeArgs.push("--hooks");
  }
  const args = ["--db", dbPath, "--listen", "ws://127.0.0.1:0", ...modeArgs];
  if (options?.protocolVersion !== undefined) {
    args.push("--protocol-version", String(options.protocolVersion));
  }
  if (methodLogPath !== null) {
    args.push("--method-log", methodLogPath);
  }

  let child = spawn(SCRIPTED_DAEMON_BINARY, args, {
    cwd: daemonCwd,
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
    cwd: daemonCwd,
    methodLogPath,
    async restart() {
      await stopDaemon(child);
      // Task 16's own finding, reproduced live while wiring `reconnect.spec.ts`'s restart
      // flow -- NOT a TCP `TIME_WAIT`/`SO_REUSEADDR` race (this doc's own text used to guess
      // that; a manual repro proved otherwise): `Listener::bind` publishes its registry record
      // with `hard_link` (`crates/gateway/src/registry.rs`'s `publish`, spec §6.3's own
      // mutual-exclusion mechanism), which fails `EEXIST` -- and `bind` surfaces that as
      // `GatewayError::DaemonExists` ("a daemon for this project is already running",
      // `crates/gateway/src/lib.rs:271`) -- whenever a record from a PRIOR boot is still
      // sitting in `daemons/`. A plain `SIGTERM` kill does not run Rust's `Drop` (this process
      // never unwinds; it is simply terminated), so the FIRST boot's record survives it. This
      // is real for a production restart too (`hephaestus serve --listen` killed and relaunched
      // in the same project directory hits the identical `DaemonExists` refusal) -- the fix
      // belongs in `gateway` (a stale-record liveness check ahead of `publish`, which `cli`'s
      // own `gui` discover-or-start loop has via `registry::discover`+`probe`, but which bare
      // `Listener::bind` -- what `scripted_daemon` and a raw `serve --listen` both call --
      // does not), which is a Rust change this batch may not make. This harness works around
      // it the way `stop()` already tears down `stateDir` wholesale: deleting ONLY the
      // `daemons/` subdirectory this daemon's own registry record lives under, the instant
      // `stopDaemon` has confirmed the old process is actually gone -- never a Rust change,
      // never a sleep, and scoped to state THIS handle's own process tree owns exclusively
      // (`stateDir` is unique per `spawnDaemon` call, never shared across tests).
      try {
        rmSync(join(stateDir, "daemons"), { recursive: true, force: true });
      } catch {
        // Best-effort, matching `removeDbAndSiblings`'s own rationale.
      }
      // A bounded, backed-off retry of the spawn ALSO stays, defensively, for any remaining
      // OS-level scheduling jitter (a genuinely transient port-rebind race is not impossible
      // even after the `DaemonExists` cause above is removed) -- this harness's own resilience
      // in setting up its fixture, never a disguised wait for the APPLICATION's own state to
      // change (Constraint 23's actual target, and why this file is the one exempted from the
      // `setTimeout` ban that binds `tests/e2e/**`).
      const maxAttempts = 5;
      let lastError: unknown = null;
      for (let attempt = 1; attempt <= maxAttempts; attempt++) {
        child = spawn(
          SCRIPTED_DAEMON_BINARY,
          [
            "--db",
            dbPath,
            "--listen",
            `ws://127.0.0.1:${capturedPort}`,
            ...modeArgs,
            ...(methodLogPath !== null ? ["--method-log", methodLogPath] : []),
          ],
          {
            cwd: daemonCwd,
            env: { ...process.env, HEPH_STATE_DIR: stateDir },
            stdio: ["ignore", "pipe", "pipe"],
          },
        );
        try {
          const relisten = await waitForListeningLine(child);
          port = relisten.port;
          secret = relisten.secret;
          return;
        } catch (error) {
          lastError = error;
          if (attempt < maxAttempts) {
            await new Promise((resolve) => setTimeout(resolve, RESTART_RETRY_BACKOFF_MS));
          }
        }
      }
      throw lastError instanceof Error
        ? lastError
        : new Error(`restart() exhausted ${maxAttempts} attempts rebinding port ${capturedPort}`);
    },
    async stop() {
      await stopDaemon(child);
      removeDbAndSiblings(dbPath);
      try {
        rmSync(stateDir, { recursive: true, force: true });
      } catch {
        // Ignored -- see `removeDbAndSiblings`'s own doc for the same rationale.
      }
      if (methodLogPath !== null) {
        try {
          rmSync(methodLogPath, { force: true });
        } catch {
          // Ignored -- see `removeDbAndSiblings`'s own doc for the same rationale.
        }
      }
      if (workspaceDir !== null) {
        try {
          rmSync(workspaceDir, { recursive: true, force: true });
        } catch {
          // Ignored -- see `removeDbAndSiblings`'s own doc for the same rationale.
        }
      }
    },
  };
  return handle;
}

export function daemonUrl(handle: Pick<DaemonHandle, "port" | "secret">): string {
  return `http://127.0.0.1:${handle.port}/#k=${handle.secret}`;
}

/** Task 18's layer 2: reads `handle.methodLogPath` back -- one method per line, in the arrival
 * order `crates/gateway/examples/scripted_daemon.rs`'s own `method_log_observer` wrote them
 * (flushed after every write, so a synchronous read immediately after driving the exchange sees
 * everything sent so far). The trailing blank line every `writeln!`-produced file ends with is
 * dropped, not counted as an empty method. Throws if `spawnDaemon` was never asked for a log --
 * reading one that does not exist is a test bug this harness should surface immediately, not
 * paper over with an empty array that would make `coverage.spec.ts`'s own subset assertion
 * vacuously true. */
export function readMethodLog(handle: Pick<DaemonHandle, "methodLogPath">): readonly string[] {
  if (handle.methodLogPath === null) {
    throw new Error("readMethodLog: spawnDaemon was not called with { methodLog: true }");
  }
  const raw = readFileSync(handle.methodLogPath, "utf8");
  return raw.split("\n").filter((line) => line.length > 0);
}

/** Task 16's own named entry point for `handle.restart()` (the coordinator addendum: "T8's
 * harness exports restart()") -- a thin, explicit re-export rather than a new mechanism, kept
 * as its own function so a reconnect spec reads `restartDaemon(daemon)` the way the plan's own
 * text names it, and so THIS doc comment has one obvious home for a real finding this task
 * uncovered while wiring `web/tests/e2e/reconnect.spec.ts`'s own "kill mid-turn, restart,
 * reconnect" flow:
 *
 * **A restart mints a BRAND NEW per-boot secret** (`crates/gateway/src/auth.rs:89`'s
 * `Secret::mint`, which always reads fresh bytes from `/dev/urandom` -- nothing about a restart
 * on the same port, same db, or same cwd changes that). `main.tsx` reads its own secret from
 * `location.hash` exactly ONCE, at page load (Global Constraint 1: the client never re-reads a
 * host/port/secret from anywhere else, ever), so a tab that was already open when the daemon
 * restarts has NO way to learn the new secret -- clicking the in-page "Retry now" button after
 * a restart reconnects with the STALE secret and is refused every time
 * (`runtime/supervisor.ts`'s `enterBlocked`, R4: no retry ever scheduled for an auth refusal).
 * This is not a client-side bug to route around: it is the SAME thing that is true of a real
 * `hephaestus serve` restart against a real human's already-open tab, and the real recovery
 * path is a fresh navigation to the URL a re-run of `hephaestus gui` prints (a NEW secret in the
 * hash) -- never a same-tab reconnect. `reconnect.spec.ts`'s own restart flow exercises BOTH
 * halves: the honest, permanent "cannot_connect" a stale-secret Retry produces, and the fresh
 * `page.goto(daemonUrl(daemon))` that actually recovers. Flagged here, rather than silently
 * worked around, because the task's own packet named a literal "click Retry" mechanism for this
 * flow that this finding makes impossible as stated (the standing preamble's own instruction:
 * "if a scripted-daemon plan file cannot produce a needed flow, STOP and report"). */
export async function restartDaemon(handle: DaemonHandle): Promise<void> {
  await handle.restart();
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
