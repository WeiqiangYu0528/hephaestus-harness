// Vite config (spec §2.2, §2.3). Beyond the bare React + Tailwind plugins, this computes the
// build stamp — "the short git rev plus the Vite build timestamp" (spec §2.3) — and writes it
// to `dist/build-id`, the one line `gateway`'s asset table embeds (gateway-crate.md §7.1).
//
// The stamp reaches `import.meta.env.VITE_BUILD_ID` by being assigned onto `process.env` here,
// at config-evaluation time, BEFORE Vite's own env loading runs (config loading strictly
// precedes it in Vite's startup sequence) — riding Vite's ordinary `VITE_*`-prefixed env
// exposure rather than a bespoke `define` rule for a nested `import.meta.env.X` member
// expression, which is a less-documented use of `define` than this repo wants to depend on.
import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const here = dirname(fileURLToPath(import.meta.url));

function shortGitRev(): string {
  try {
    return execFileSync("git", ["rev-parse", "--short", "HEAD"], {
      cwd: here,
      encoding: "utf8",
    }).trim();
  } catch {
    // No `.git` reachable (e.g. a source tarball with the history stripped) — an honest
    // placeholder, never a build failure over a stamp nothing downstream treats as load-bearing
    // for correctness (Task 9's build-stamp banner is non-fatal by design).
    return "unknown";
  }
}

const BUILD_ID = `${shortGitRev()}-${Date.now()}`;
process.env.VITE_BUILD_ID = BUILD_ID;

export default defineConfig({
  plugins: [
    react(),
    tailwindcss(),
    {
      // `closeBundle` runs after Vite has finished writing `dist/`, so this never races the
      // directory's own creation. `apply: "build"` — `vite dev` never calls this, matching
      // spec §2.3's "no switch in client code": dev serves the daemon-proxied path, not this
      // file.
      name: "hephaestus-build-id",
      apply: "build",
      closeBundle() {
        writeFileSync(resolve(here, "dist/build-id"), `${BUILD_ID}\n`);
      },
    },
  ],
});
