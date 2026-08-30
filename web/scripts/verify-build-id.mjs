#!/usr/bin/env node
// Runs automatically after `npm run build` (npm's `postbuild` lifecycle hook — `build` itself
// stays exactly `vite build`, per web-client-plan.md Task 1's pinned script text).
//
// Known plan defect #5 (web-client-plan.md Task 1): the plan asks for "one Vitest test
// asserting `import.meta.env` carries a non-empty `VITE_BUILD_ID` under `vite build`." Vitest
// does not run `vite build` — it evaluates modules through its own dev-mode pipeline, so that
// assertion would read whatever the TEST config defines, not the BUILD config, making it
// either tautological (if the two happen to agree) or false, never a real check. This script
// is the replacement: it inspects the actual `vite build` OUTPUT on disk, after the fact, which
// is the only place "the build stamp did not silently go missing" is a fact about the real
// artifact rather than a fact about the test harness.
//
// Three things are asserted, each catching a different way this could regress:
//   1. `dist/build-id` exists, is one non-empty line, and looks like `<rev>` or
//      `<rev>-dirty.<hash>` (scripts/build-id.mjs; a Task 19-recorded divergence from spec
//      §2.3's `<rev>-<epoch-ms>`) — catches the write step (`vite.config.ts`'s `closeBundle` hook) silently
//      not running or writing garbage.
//   2. `dist/index.html` and at least one file under `dist/assets/` exist — catches a build
//      that produced no usable bundle at all.
//   3. The exact build-id STRING from (1) appears verbatim inside at least one built JS asset
//      — catches `import.meta.env.VITE_BUILD_ID` silently failing to be replaced (e.g. the
//      `process.env.VITE_BUILD_ID` assignment in `vite.config.ts` running too late, or a future
//      refactor losing the one line in `main.tsx` that reads it, so nothing forces Vite to
//      inline it anywhere).

import { readFileSync, readdirSync, existsSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const distDir = join(here, "..", "dist");

function fail(message) {
  console.error(`verify-build-id: ${message}`);
  process.exit(1);
}

const buildIdPath = join(distDir, "build-id");
if (!existsSync(buildIdPath)) {
  fail(`${buildIdPath} does not exist — did \`vite build\` run?`);
}

const rawBuildId = readFileSync(buildIdPath, "utf8");
const lines = rawBuildId.split("\n").filter((line) => line.length > 0);
if (lines.length !== 1) {
  fail(`dist/build-id must be exactly one non-empty line, found ${lines.length}: ${JSON.stringify(rawBuildId)}`);
}
const buildId = lines[0];
if (!/^(?:[0-9a-f]{4,40}(?:-dirty\.[0-9a-f]{12})?|unknown)$/.test(buildId)) {
  fail(`dist/build-id's content ${JSON.stringify(buildId)} does not look like "<short-git-rev>" or "<short-git-rev>-dirty.<12 hex>" (see scripts/build-id.mjs)`);
}

const indexHtmlPath = join(distDir, "index.html");
if (!existsSync(indexHtmlPath)) {
  fail(`${indexHtmlPath} does not exist`);
}

const assetsDir = join(distDir, "assets");
if (!existsSync(assetsDir)) {
  fail(`${assetsDir} does not exist`);
}
const assetFiles = readdirSync(assetsDir).filter((name) => name.endsWith(".js"));
if (assetFiles.length === 0) {
  fail(`${assetsDir} contains no .js file`);
}

const foundIn = assetFiles.find((name) => readFileSync(join(assetsDir, name), "utf8").includes(buildId));
if (!foundIn) {
  fail(
    `the build id ${JSON.stringify(buildId)} from dist/build-id was not found in any of ${assetFiles.length} ` +
      `built JS asset(s) — import.meta.env.VITE_BUILD_ID did not make it into the compiled bundle`,
  );
}

console.log(`verify-build-id: OK (${buildId}, inlined in ${foundIn})`);
