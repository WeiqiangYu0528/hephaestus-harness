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
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative, sep } from "node:path";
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

// ---------------------------------------------------------------------------------------
// F8 fix (adversarial review 2026-08-29, batch W6): the census above only ever read
// `constants.ts` -- Task 8's own text asked for "one auditable module," but nothing enforced
// a constant actually LIVING there. Two real offenders shipped in this exact batch outside
// this file (`runtime/approvals.ts`'s `ARGUMENT_BLOCK_STYLE` and `ui/ApprovalTakeover.tsx`'s
// now-deleted `ARGUMENT_WRAP_WIDTH`, both found in review) with zero provenance coverage,
// because the OLD test never looked at either file. Widened here to scan every top-level
// `export const` under `web/src` (excluding `*.test.ts` and the `@generated` `wire/generated/`
// tree, Global Constraint 15's own carve-out -- generated code is never hand-edited, so a
// provenance comment on it would be meaningless) -- "the next offender is caught
// automatically," the review's own words, regardless of which file it lands in.
// ---------------------------------------------------------------------------------------

const SRC_ROOT = fileURLToPath(new URL(".", import.meta.url));

/** Every `.ts`/`.tsx` file under `SRC_ROOT`, excluding `*.test.ts`, anything under a
 * `generated/` directory, and any individual `*.generated.ts`/`*.generated.tsx` file living
 * OUTSIDE such a directory -- a plain recursive walk (no glob dependency: Global Constraint 13's
 * "no jsdom, no testing-library" neighbours a similar "no extra dependency for something three
 * lines of `node:fs` already does" instinct).
 *
 * Task 17 (web-client-plan.md) landed `notported/tui-commands.generated.ts` -- a
 * `// @generated ... DO NOT EDIT BY HAND` file (the same Constraint 15 discipline as the
 * `wire/generated/` tree) that sits directly in `notported/`, not inside a `generated/`
 * directory, because it is Task 17's ONE committed generated file rather than a whole mirrored
 * tree (`crates/tui/tests/web_parity.rs`'s own module doc: "narrowed to ONE committed file").
 * The directory-only exclusion above predates that file and does not see it, which is a real
 * gap in this test found while finishing Task 17/18, not by design -- the same "generated code
 * is never hand-edited, so a provenance comment on it would be meaningless" reasoning this
 * file's own comment already states for `wire/generated/` applies identically here; the fix is
 * to recognize the `*.generated.ts` naming convention as well as the directory convention,
 * rather than to hand-add a `PROVENANCE:` comment a future regeneration would silently erase. */
function sourceFilesUnder(dir: string): string[] {
  const found: string[] = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    const stats = statSync(full);
    if (stats.isDirectory()) {
      if (entry === "generated") {
        continue;
      }
      found.push(...sourceFilesUnder(full));
      continue;
    }
    if (
      (entry.endsWith(".ts") || entry.endsWith(".tsx")) &&
      !entry.endsWith(".test.ts") &&
      !entry.endsWith(".test.tsx") &&
      !entry.endsWith(".generated.ts") &&
      !entry.endsWith(".generated.tsx")
    ) {
      found.push(full);
    }
  }
  return found;
}

describe("every export const under web/src carries a PROVENANCE: comment (F8's widened census)", () => {
  it("has no offenders anywhere in the real, on-disk source tree", () => {
    const files = sourceFilesUnder(SRC_ROOT);
    // The same zero-guard as the narrow test above, restated for the whole tree: a refactor
    // that somehow left no file with an `export const` anywhere would make this test vacuously
    // pass for the wrong reason.
    let totalDeclarations = 0;
    const offenders: string[] = [];
    for (const file of files) {
      const source = readFileSync(file, "utf8");
      const declarations = exportedConstDeclarations(source);
      totalDeclarations += declarations.length;
      for (const name of missingProvenance(source)) {
        offenders.push(`${relative(SRC_ROOT, file)}: ${name}`);
      }
    }
    expect(totalDeclarations).toBeGreaterThan(0);
    expect(offenders).toEqual([]);
  });

  it("the walk actually reaches subdirectories, not just this file (the gap the review found)", () => {
    // `missingProvenance` itself is already proven (above) to catch a bare, uncommented
    // constant wherever it is asked to look; what was actually missing before this fix was the
    // WALK ever asking it to look anywhere but `constants.ts`. This proves the walk really
    // does descend into `runtime/` and `projection/` -- the two directories that shipped a
    // real offender in this exact batch (`ARGUMENT_BLOCK_STYLE`'s `maxHeight: "16em"`,
    // `runtime/approvals.ts`, and the now-deleted `ARGUMENT_WRAP_WIDTH`,
    // `ui/ApprovalTakeover.tsx`) with zero provenance coverage under the old, narrow census.
    const relativePaths = sourceFilesUnder(SRC_ROOT).map((f) => relative(SRC_ROOT, f));
    expect(relativePaths).toContain(join("runtime", "approvals.ts"));
    expect(relativePaths).toContain(join("projection", "chat.ts"));
    expect(relativePaths.some((p) => p.includes(`generated${sep}`))).toBe(false);
  });

  it("catches a synthetic offender the way the real one shipped -- a constant with no comment, in a non-constants.ts-shaped file", () => {
    // The exact shape of the review's own finding, reproduced as a fixture rather than by
    // mutating a real file: a numeric/threshold value living in an ordinary module with no
    // `PROVENANCE:` marker at all.
    const fixture = [
      '/** The wrapped argument block\'s max height before it scrolls. */',
      'export const ARGUMENT_WRAP_WIDTH = 100;',
      "",
    ].join("\n");
    expect(missingProvenance(fixture)).toEqual(["ARGUMENT_WRAP_WIDTH"]);
  });
});

// ---------------------------------------------------------------------------------------
// The approval takeover's key-arming delay moved here from `ui/ApprovalTakeover.tsx` (the
// 2026-10-01 closure, F8's precedent above: a threshold lives in the one auditable module and the
// census reads it). The census already proves SOME provenance comment sits over it; these two pin
// WHICH one, and that no second copy of the number grows back beside the component that reads it.
// ---------------------------------------------------------------------------------------

describe("KEY_ARM_DELAY_MS -- the takeover's quiet period lives in constants.ts, with Firefox as its provenance", () => {
  const constantsSource = readFileSync(fileURLToPath(new URL("./constants.ts", import.meta.url)), "utf8");

  it("is declared here, under a real PROVENANCE comment naming `security.dialog_enable_delay` (not `NONE`)", () => {
    const declaration = exportedConstDeclarations(constantsSource).find(({ name }) => name === "KEY_ARM_DELAY_MS");
    expect(declaration).toBeDefined();
    const comment = precedingCommentText(constantsSource, declaration?.line ?? 0);
    expect(comment).toContain("PROVENANCE:");
    expect(comment).toContain("security.dialog_enable_delay");
    expect(comment).not.toContain("PROVENANCE: NONE");
  });

  it("is imported by `ui/ApprovalTakeover.tsx`, never declared again there", () => {
    const component = readFileSync(fileURLToPath(new URL("./ui/ApprovalTakeover.tsx", import.meta.url)), "utf8");
    expect(component).toMatch(/import \{[^}]*\bKEY_ARM_DELAY_MS\b[^}]*\} from "\.\.\/constants";/);
    expect(component).not.toMatch(/\bconst KEY_ARM_DELAY_MS\b/);
  });
});
