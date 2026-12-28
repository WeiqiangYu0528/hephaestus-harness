// The ONE place the build stamp is computed. Callers: `vite.config.ts` (the real build),
// `vitest.config.ts` (the env-exposure wiring `src/constants.test.ts` pins), and
// `tests/global-setup.ts` (the skip-unchanged-build check).
//
// DETERMINISM IS THE POINT, and it is a recorded divergence from web-client-plan.md Task 1's
// "short git rev plus the Vite build timestamp" (Task 19 records the amendment): a
// `Date.now()` component made every `npm run build` emit byte-different `dist/` files, and
// `crates/gateway/build.rs` embeds those bytes at COMPILE time — so every Playwright run
// (whose globalSetup builds) invalidated `hephaestus-gateway`, and with it `cli` and every
// dependent test binary, turning the next workspace test run into a 20+ minute rebuild.
// PROVENANCE: measured in this repo, 2026-08-30 — workspace gate 182s of tests riding on
// ~20min of gateway/cli recompiles traced to dist churn (batch W4's report first flagged it;
// the W8-era gate reproduced it).
//
// The stamp still identifies the bundle exactly:
//   clean tree            -> "<short-rev>"
//   dirty web/ inputs     -> "<short-rev>-dirty.<12 hex>" where the hex digests `git status
//                            --porcelain -uall -- .` plus `git diff HEAD -- .` (tracked content
//                            changes) plus the BYTES of every untracked file under web/ (their
//                            paths alone would miss content edits).
// Same inputs -> same stamp -> byte-identical dist -> no gateway rebuild. Any web/ source
// change -> new stamp -> a real rebuild. Freshness-by-wall-clock is gone by design; Task 9's
// staleness banner compares the daemon's own server_version across reconnects, not this stamp.
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const WEB_DIR = join(dirname(fileURLToPath(import.meta.url)), "..");

export function computeBuildId(webDir = WEB_DIR) {
  function git(args) {
    return execFileSync("git", args, { cwd: webDir, encoding: "utf8" });
  }
  let rev;
  try {
    rev = git(["rev-parse", "--short", "HEAD"]).trim();
  } catch {
    // No `.git` reachable (a source tarball) — an honest placeholder, never a build failure.
    return "unknown";
  }
  try {
    // `-uall` lists every untracked FILE (not collapsed directories), so new files are seen
    // individually and their bytes can be digested below.
    const porcelain = git(["status", "--porcelain", "-uall", "--", "."]);
    if (porcelain.trim().length === 0) {
      return rev;
    }
    const hash = createHash("sha1");
    hash.update(porcelain);
    hash.update(git(["diff", "HEAD", "--", "."]));
    // Porcelain paths start at the repo root. Resolving them from web/
    // silently skipped web/web/src/... and reused stale inspector bundles.
    // ls-files returns paths relative to web/ and preserves special names.
    const untracked = git(["ls-files", "--others", "--exclude-standard", "-z", "--", "."]);
    for (const path of untracked.split("\0")) {
      if (!path) continue;
      try {
        hash.update(path);
        hash.update(readFileSync(join(webDir, path)));
      } catch {
        // A file deleted between `ls-files` and the read: its porcelain line already fed the
        // hash, which is change enough.
      }
    }
    return `${rev}-dirty.${hash.digest("hex").slice(0, 12)}`;
  } catch {
    // `git` present but a subcommand failed — fall back to the rev alone rather than failing
    // a build over a stamp.
    return rev;
  }
}
