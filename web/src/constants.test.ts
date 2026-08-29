// The plan's one missing Task 1 test (web-client-plan.md Task 1, "Tests first"): the build
// stamp must not silently go missing. `vite.config.ts`'s `closeBundle` hook writes it to
// `dist/build-id` under a real `vite build`, and `scripts/verify-build-id.mjs` proves it landed
// in the compiled bundle — but neither of those runs under Vitest, so this test cannot re-check
// the *build output*. What it CAN check, and what it exists to pin, is the wiring: Vitest and
// Vite share the same `import.meta.env.VITE_*` exposure mechanism (`loadEnv` merges
// `process.env` before Vite's `define` step runs), so `vitest.config.ts` computes the exact
// same short-git-rev-plus-timestamp stamp `vite.config.ts` does and assigns it to
// `process.env.VITE_BUILD_ID` before `defineConfig` runs. If that wiring ever regresses — the
// assignment is deleted, reordered after config evaluation, or the two configs' formats
// diverge — `import.meta.env.VITE_BUILD_ID` reads `undefined` here and this test fails, in this
// toolchain, instead of only being caught by a human staring at a production `dist/build-id`.
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

describe("import.meta.env.VITE_BUILD_ID", () => {
  it("is a non-empty string", () => {
    const buildId = (import.meta.env as Record<string, string | undefined>).VITE_BUILD_ID;

    expect(typeof buildId).toBe("string");
    expect(buildId).not.toHaveLength(0);
  });
});

// ---------------------------------------------------------------------------------------
// Task 9's own Done criterion, `crates/core/src/config.rs:115-158`'s
// `every_constant_has_a_provenance_comment` ported to TypeScript (Global Constraint 8): every
// top-level `export const` in `constants.ts` -- ladder steps, timeouts, thresholds, and
// `DATA_ATTRIBUTES` alike -- carries a comment naming its provenance directly above it, with
// `PROVENANCE: NONE` plus a stated bound standing in where no incident or peer default exists.
// Reads the file's own SOURCE TEXT (not its runtime values, which erase which lines had
// comments at all) via plain `node:fs`, mirroring `config.rs`'s own test reading its own
// module's source. No `?raw` import: `vitest.config.ts` runs in Vite's pipeline, which supports
// `?raw`, but a bare `fs.readFileSync` is one line simpler and needs no query-suffix import to
// get right under `verbatimModuleSyntax`.
// ---------------------------------------------------------------------------------------

const EXPORT_CONST_PATTERN = /^export const ([A-Za-z][A-Za-z0-9_]*)\b/;

/** Every top-level `export const NAME` declaration's line index (0-based) and name, in the
 * order they appear in `source`. */
function exportedConstDeclarations(source: string): { readonly line: number; readonly name: string }[] {
  const lines = source.split("\n");
  const found: { line: number; name: string }[] = [];
  for (let line = 0; line < lines.length; line++) {
    const text = lines[line] ?? "";
    const match = EXPORT_CONST_PATTERN.exec(text);
    if (match?.[1] !== undefined) {
      found.push({ line, name: match[1] });
    }
  }
  return found;
}

/** The comment text directly above `declarationLine` (0-based, exclusive): either a contiguous
 * run of `//` line comments, or one `/** ... *\/`-style block comment -- whichever actually sits
 * there, matching this file's own style of "the provenance comment sits directly above the
 * const, no blank line between." Returns `""` when neither is present, which the caller treats
 * as "no PROVENANCE comment" exactly like any other miss. */
function precedingCommentText(source: string, declarationLine: number): string {
  const lines = source.split("\n");
  let i = declarationLine - 1;
  if (i < 0) {
    return "";
  }

  if ((lines[i] ?? "").trim().endsWith("*/")) {
    const collected: string[] = [];
    let j = i;
    while (j >= 0) {
      const text = lines[j] ?? "";
      collected.unshift(text);
      if (text.trim().startsWith("/**") || text.trim().startsWith("/*")) {
        break;
      }
      j--;
    }
    return collected.join("\n");
  }

  const collected: string[] = [];
  while (i >= 0 && (lines[i] ?? "").trim().startsWith("//")) {
    collected.unshift(lines[i] ?? "");
    i--;
  }
  return collected.join("\n");
}

/** Every declared constant lacking a `PROVENANCE:`-bearing comment directly above it. */
function missingProvenance(source: string): string[] {
  const offenders: string[] = [];
  for (const { line, name } of exportedConstDeclarations(source)) {
    if (!precedingCommentText(source, line).includes("PROVENANCE:")) {
      offenders.push(name);
    }
  }
  return offenders;
}

describe("every constant in constants.ts carries a PROVENANCE: comment", () => {
  it("has no offenders in the real, on-disk constants.ts", () => {
    const path = fileURLToPath(new URL("./constants.ts", import.meta.url));
    const source = readFileSync(path, "utf8");

    // A real file with zero exported constants would make this test vacuously (and silently)
    // useless -- guard against that so a future refactor that deletes every `export const`
    // cannot make this test "pass" for the wrong reason.
    expect(exportedConstDeclarations(source).length).toBeGreaterThan(0);
    expect(missingProvenance(source)).toEqual([]);
  });

  // "Prove, do not assert": the two cases above only show the real file currently has no
  // offenders -- they say nothing about whether `missingProvenance` would actually CATCH one.
  // These fixtures delete the behaviour (a provenance comment) the way the packet's own
  // discipline asks, on a synthetic source string rather than mutating the real file.
  it("catches a constant with no comment at all", () => {
    const fixture = `export const UNEXPLAINED_TIMEOUT_MS = 5000;\n`;
    expect(missingProvenance(fixture)).toEqual(["UNEXPLAINED_TIMEOUT_MS"]);
  });

  it("catches a constant whose preceding comment omits the PROVENANCE: marker", () => {
    const fixture = `// seemed reasonable\nexport const UNEXPLAINED_TIMEOUT_MS = 5000;\n`;
    expect(missingProvenance(fixture)).toEqual(["UNEXPLAINED_TIMEOUT_MS"]);
  });

  it("accepts a block-comment PROVENANCE, a line-comment PROVENANCE, and PROVENANCE: NONE alike", () => {
    const fixture = [
      "/** PROVENANCE: the widget spec, table 3. */",
      "export const A = 1;",
      "// PROVENANCE: measured on staging, 2026-01-01.",
      "export const B = 2;",
      "/** PROVENANCE: NONE -- explained here. */",
      "export const C = 3;",
      "",
    ].join("\n");
    expect(missingProvenance(fixture)).toEqual([]);
  });
});
