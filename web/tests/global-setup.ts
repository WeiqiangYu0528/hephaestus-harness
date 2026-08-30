// Runs ONCE, shared across every worker (spec §10.2), before any test file starts: `npm run
// build`, THEN `cargo build --example scripted_daemon -p hephaestus-gateway` -- in that exact
// order, because `crates/gateway/build.rs` walks `web/dist` at COMPILE time
// (`$CARGO_MANIFEST_DIR/../../web/dist`) and embeds whatever it finds there; building the
// example before `web/dist` exists (or building it stale) would ship a binary that serves
// nothing, or serves yesterday's bundle, and every test in this suite would still "pass" against
// the WRONG artifact. The tests run this embedded-bundle path, never the Vite dev server,
// because that is the path a real user gets (spec §2.3).
//
// The `cargo build` is the ONE scoped cargo command this batch may run (preamble §4's ban on
// `cargo test --workspace` and any workspace-wide invocation is about test/clippy runs across
// the whole workspace; this is a single scoped `--example` build of one crate).
//
// Caching: `npm run e2e` runs this on every invocation, and a `cargo build` with nothing to do
// still costs real wall-clock (fingerprint checks, process startup) even when it recompiles
// nothing. If the compiled binary is already newer than every file under `web/dist/` and
// `crates/` (plus the workspace manifest/lockfile), the cargo build is skipped outright --
// `npm run build` still always runs, so `web/dist` itself is never stale.
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";

// @ts-expect-error -- plain .mjs module, shared with vite.config.ts and vitest.config.ts.
import { computeBuildId } from "../scripts/build-id.mjs";
import { REPO_ROOT, SCRIPTED_DAEMON_BINARY } from "./harness";

const WEB_DIR = join(REPO_ROOT, "web");

/** The newest `mtimeMs` anywhere under `root` (a plain file's own mtime if `root` names one),
 * ignoring `target/`, `node_modules/`, and `.git/` -- the two build-output trees and version
 * control metadata, neither of which should ever gate a rebuild decision. `0` if `root` does
 * not exist, so a missing `web/dist` (a clean checkout that has never run `npm run build`)
 * always compares as "older than the binary" is false, i.e. never accidentally skips a needed
 * build. */
function newestMtimeMs(root: string): number {
  if (!existsSync(root)) {
    return 0;
  }
  const stat = statSync(root);
  if (stat.isFile()) {
    return stat.mtimeMs;
  }
  if (!stat.isDirectory()) {
    return 0;
  }
  let newest = stat.mtimeMs;
  for (const entry of readdirSync(root)) {
    if (entry === "target" || entry === "node_modules" || entry === ".git") {
      continue;
    }
    newest = Math.max(newest, newestMtimeMs(join(root, entry)));
  }
  return newest;
}

function scriptedDaemonIsUpToDate(): boolean {
  if (!existsSync(SCRIPTED_DAEMON_BINARY)) {
    return false;
  }
  const binaryMtime = statSync(SCRIPTED_DAEMON_BINARY).mtimeMs;
  const newestSource = Math.max(
    newestMtimeMs(join(WEB_DIR, "dist")),
    newestMtimeMs(join(REPO_ROOT, "crates")),
    newestMtimeMs(join(REPO_ROOT, "Cargo.toml")),
    newestMtimeMs(join(REPO_ROOT, "Cargo.lock")),
  );
  return binaryMtime > newestSource;
}

/** `dist/` is exactly the artifact a fresh `npm run build` would produce iff the committed
 * stamp on disk equals the stamp computed from today's inputs — `computeBuildId()` digests the
 * rev plus every dirty/untracked byte under `web/`, so "same stamp" means "same inputs" (see
 * scripts/build-id.mjs). Skipping the rebuild keeps `dist/`'s mtimes untouched, which is what
 * keeps `crates/gateway/build.rs` from re-embedding and cargo from rebuilding gateway -> cli
 * on the next workspace test run. PROVENANCE: the 20+ minute gate this caused is documented in
 * scripts/build-id.mjs. */
function distIsCurrent(): boolean {
  const buildIdFile = join(WEB_DIR, "dist", "build-id");
  if (!existsSync(buildIdFile)) {
    return false;
  }
  return readFileSync(buildIdFile, "utf8").trim() === computeBuildId();
}

export default function globalSetup(): void {
  if (distIsCurrent()) {
    console.log("[global-setup] dist/build-id matches computeBuildId() -- skipping npm run build");
  } else {
    execFileSync("npm", ["run", "build"], { cwd: WEB_DIR, stdio: "inherit" });
  }

  if (scriptedDaemonIsUpToDate()) {
    console.log("[global-setup] scripted_daemon is newer than web/dist and crates/ -- skipping cargo build");
    return;
  }

  execFileSync("cargo", ["build", "--example", "scripted_daemon", "-p", "hephaestus-gateway"], {
    cwd: REPO_ROOT,
    stdio: "inherit",
  });
}
