// Vite config (spec §2.2, §2.3). Beyond the bare React + Tailwind plugins, this computes the
// build stamp — DETERMINISTIC: the short git rev, plus a content digest only when web/ is
// dirty (see scripts/build-id.mjs for the rationale and the Task 19-recorded divergence from
// spec §2.3's "plus the Vite build timestamp") — and writes it to `dist/build-id`, the one
// line `gateway`'s asset table embeds (gateway-crate.md §7.1).
//
// The stamp reaches `import.meta.env.VITE_BUILD_ID` by being assigned onto `process.env` here,
// at config-evaluation time, BEFORE Vite's own env loading runs (config loading strictly
// precedes it in Vite's startup sequence) — riding Vite's ordinary `VITE_*`-prefixed env
// exposure rather than a bespoke `define` rule for a nested `import.meta.env.X` member
// expression, which is a less-documented use of `define` than this repo wants to depend on.
import { writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const here = dirname(fileURLToPath(import.meta.url));

// @ts-expect-error -- plain .mjs module, shared with vitest.config.ts and tests/global-setup.ts.
import { computeBuildId } from "./scripts/build-id.mjs";

const BUILD_ID: string = computeBuildId();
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
