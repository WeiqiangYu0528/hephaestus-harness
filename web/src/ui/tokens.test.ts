// Pins `index.css`'s semantic token layer structurally -- NOT by rendering anything (this
// layer-1 suite runs under Vitest's `environment: "node"`, no jsdom, Global Constraint 13) but
// by reading the stylesheet's own text with `node:fs` and parsing just enough CSS to check four
// things ui-mac-native-plan.md's T2 binds: the light/dark blocks declare the same set of custom
// properties (deprecated aliases excepted), the two dark blocks are verbatim twins, the
// hard-coded colour pairs clear their documented WCAG floor (D11), and the handful of utility
// names other files already pin (`traceLanes.test.ts`, `Markdown.test.ts`) still exist in the
// `@theme` mapping.
//
// No new dependency: the brace-matching block extractor and the WCAG contrast function below
// are both hand-rolled, deliberately -- this file IS the test for whether `index.css` parses the
// way this suite assumes, so pulling in a real CSS parser would just move the risk rather than
// remove it, and the file is small and regular enough (nothing nests but `color-mix(...)`, which
// uses parens, not braces) that a depth-counting brace matcher is sufficient.
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

const CSS_PATH = join(dirname(fileURLToPath(import.meta.url)), "..", "index.css");
const CSS = readFileSync(CSS_PATH, "utf8");

// ------------------------------------------------------------------------------------------
// A minimal, brace-depth-counting block extractor -- not a CSS parser. Safe here because no
// declaration VALUE in this file contains a literal `{`/`}` (the one nested construct,
// `color-mix(...)`, uses parens, which this function never looks at).
// ------------------------------------------------------------------------------------------

/** Finds the first match of `selector` (a regex ending in the block's opening `{`) and returns
 * the text between that brace and its depth-matched closing one. Throws loudly on a miss or an
 * unbalanced result rather than silently handing back an empty string. */
function block(source: string, selector: RegExp, label: string): string {
  const m = selector.exec(source);
  if (!m) {
    throw new Error(`tokens.test.ts: could not find ${label} (pattern ${selector}) in index.css`);
  }
  const start = m.index + m[0].length;
  let depth = 1;
  let i = start;
  while (depth > 0) {
    if (i >= source.length) {
      throw new Error(`tokens.test.ts: unbalanced braces reading ${label} in index.css`);
    }
    if (source[i] === "{") depth++;
    else if (source[i] === "}") depth--;
    i++;
  }
  return source.slice(start, i - 1);
}

/** Strips `/* … *\/` comments (no nesting in CSS, so a non-greedy match is exact) so neither the
 * property-name scan nor the twin-identity comparison can be fooled by example syntax quoted
 * inside a comment -- this file's own header comment literally contains strings like
 * `` `--shadow-composer: var(--composer-shadow)` `` as prose. */
function stripComments(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, "");
}

function normalizeWhitespace(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

/** Every `--name` declared directly in `body` (i.e. `--name:` at any depth-0 position) -- var()
 * *uses* never match, since nothing follows them with a bare colon. */
function declaredNames(body: string): Set<string> {
  const names = new Set<string>();
  for (const m of stripComments(body).matchAll(/--([a-zA-Z0-9-]+)\s*:/g)) {
    const name = m[1];
    if (name !== undefined) names.add(name);
  }
  return names;
}

/** The trimmed value of `--name` as declared directly in `body` (not resolved through `var()`).
 * Used only for the hand-picked hex literals the contrast floors check -- every token named in
 * ui-mac-native-plan.md's D11 table is a literal `#RRGGBB`, never a `var()`/`color-mix()`
 * chain. */
function declaredValue(body: string, name: string): string {
  const m = new RegExp(`--${name}\\s*:\\s*([^;]+);`).exec(stripComments(body));
  const captured = m?.[1];
  if (captured === undefined) {
    throw new Error(`tokens.test.ts: --${name} not declared in the block under test`);
  }
  return captured.trim();
}

const LIGHT_ROOT = block(CSS, /:root\s*\{/, "the light :root block");
const DARK_MEDIA_OUTER = block(
  CSS,
  /@media\s*\(prefers-color-scheme:\s*dark\)\s*\{/,
  "the dark prefers-color-scheme media block",
);
const DARK_MEDIA = block(DARK_MEDIA_OUTER, /:root:not\(\[data-theme="light"\]\)\s*\{/, "the dark media :root:not(...) block");
const DARK_ATTR = block(CSS, /:root\[data-theme="dark"\]\s*\{/, 'the :root[data-theme="dark"] block');
const THEME_STATIC = block(CSS, /@theme\s+static\s*\{/, "the @theme static block");

// Sanity: confirm block() found the blocks this file MEANS, not some other `:root { … }` later
// in the file (the reduced-motion media query also opens one) -- a signature token each real
// token block must carry, so a future reordering fails loudly here instead of silently comparing
// the wrong text.
for (const [label, body] of [
  ["light :root", LIGHT_ROOT],
  ["dark media", DARK_MEDIA],
  ["dark attr", DARK_ATTR],
] as const) {
  if (!declaredNames(body).has("surface-page")) {
    throw new Error(`tokens.test.ts: the ${label} block found does not declare --surface-page -- wrong block?`);
  }
}

// ------------------------------------------------------------------------------------------
// WCAG 2.x relative luminance / contrast ratio -- hand-rolled, no new dependency (see header).
// https://www.w3.org/TR/WCAG21/#dfn-relative-luminance / #dfn-contrast-ratio
// ------------------------------------------------------------------------------------------

function hexToRgb(hex: string): readonly [number, number, number] {
  const m = /^#([0-9a-fA-F]{6})$/.exec(hex.trim());
  const captured = m?.[1];
  if (captured === undefined) {
    throw new Error(`tokens.test.ts: expected a 6-digit hex colour, got ${JSON.stringify(hex)}`);
  }
  const n = parseInt(captured, 16);
  return [(n >> 16) & 0xff, (n >> 8) & 0xff, n & 0xff];
}

function srgbChannelToLinear(channel: number): number {
  const s = channel / 255;
  return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
}

function relativeLuminance(hex: string): number {
  const [r, g, b] = hexToRgb(hex);
  return 0.2126 * srgbChannelToLinear(r) + 0.7152 * srgbChannelToLinear(g) + 0.0722 * srgbChannelToLinear(b);
}

/** Order-independent: always >= 1. */
function contrastRatio(hexA: string, hexB: string): number {
  const a = relativeLuminance(hexA);
  const b = relativeLuminance(hexB);
  const lighter = Math.max(a, b);
  const darker = Math.min(a, b);
  return (lighter + 0.05) / (darker + 0.05);
}

// ------------------------------------------------------------------------------------------
// 1. Parity -- same set of custom property names in light vs. each dark block, except the
//    three DEPRECATED aliases (`--heat`/`--heat-core`/`--steel`), which `index.css` declares
//    once, in `:root` only, specifically because `var()` resolves at USE time against whichever
//    theme is active -- both dark blocks inherit them without redeclaring them.
// ------------------------------------------------------------------------------------------

describe("token parity: light :root vs. each dark block", () => {
  const DEPRECATED_LIGHT_ONLY = new Set(["heat", "heat-core", "steel"]);
  const lightNames = declaredNames(LIGHT_ROOT);
  const expectedDarkNames = new Set([...lightNames].filter((n) => !DEPRECATED_LIGHT_ONLY.has(n)));

  it("the three deprecated aliases are declared in :root (and nowhere redundantly)", () => {
    for (const name of DEPRECATED_LIGHT_ONLY) {
      expect(lightNames.has(name)).toBe(true);
    }
  });

  it("the dark media block declares exactly light's names minus the deprecated aliases", () => {
    expect(declaredNames(DARK_MEDIA)).toEqual(expectedDarkNames);
  });

  it('the :root[data-theme="dark"] block declares exactly light\'s names minus the deprecated aliases', () => {
    expect(declaredNames(DARK_ATTR)).toEqual(expectedDarkNames);
  });
});

// ------------------------------------------------------------------------------------------
// 2. Twin identity -- the two dark blocks must be edited together; this is the regression proof
//    that they still are, byte-identical once whitespace is normalised (no comments live inside
//    either block today, so comment-stripping is a no-op here, not load-bearing for this pin).
// ------------------------------------------------------------------------------------------

describe("twin identity: the two dark blocks", () => {
  it("are identical after whitespace normalisation", () => {
    expect(normalizeWhitespace(stripComments(DARK_MEDIA))).toBe(normalizeWhitespace(stripComments(DARK_ATTR)));
  });
});

// ------------------------------------------------------------------------------------------
// 3. Contrast regression floors (ui-mac-native-plan.md D11). These are a DOCUMENTED TRADE --
//    screenshot fidelity over full AA on a couple of filled-bubble pairs -- not a claim that
//    every pair clears WCAG AA's usual 4.5:1 for body text; the floors below are what D11 binds,
//    not what WCAG would ask for everywhere.
// ------------------------------------------------------------------------------------------

interface ContrastCase {
  readonly fg: string; // a token name resolved against the theme block, or a literal hex
  readonly bgs: readonly string[]; // token names resolved against the same theme block
  readonly floor: number;
}

const CONTRAST_FLOORS: readonly ContrastCase[] = [
  { fg: "text-body", bgs: ["surface-page", "surface-sidebar", "surface-card"], floor: 4.5 },
  { fg: "text-strong", bgs: ["surface-page", "surface-sidebar", "surface-card"], floor: 4.5 },
  { fg: "text-muted", bgs: ["surface-page", "surface-sidebar"], floor: 3.5 },
  { fg: "text-faint", bgs: ["surface-page"], floor: 2.0 },
  { fg: "#FFFFFF", bgs: ["accent", "danger", "stop"], floor: 3.0 },
  { fg: "link", bgs: ["surface-page"], floor: 4.5 },
  { fg: "live", bgs: ["surface-page"], floor: 4.5 },
];

function resolve(themeBody: string, nameOrHex: string): string {
  return nameOrHex.startsWith("#") ? nameOrHex : declaredValue(themeBody, nameOrHex);
}

describe.each([
  ["light", LIGHT_ROOT],
  ["dark", DARK_ATTR],
] as const)("contrast floors (D11) -- %s theme", (_themeName, themeBody) => {
  for (const { fg, bgs, floor } of CONTRAST_FLOORS) {
    for (const bg of bgs) {
      it(`${fg} on ${bg} >= ${floor}:1`, () => {
        const ratio = contrastRatio(resolve(themeBody, fg), resolve(themeBody, bg));
        expect(ratio).toBeGreaterThanOrEqual(floor);
      });
    }
  }
});

// ------------------------------------------------------------------------------------------
// 4. Pinned names exist in the `@theme` mapping -- the exact utility keys other suites already
//    depend on (`traceLanes.test.ts:309`'s `var(--tint-steel)`/`var(--surface-page)` string,
//    `Markdown.test.ts`'s `font-label` className), named here as `--color-*`/`--font-*`/
//    `--radius-*` KEYS (the `@theme` side, not the semantic `index.css` token of the same root
//    name -- "check how `--color-body` yields `text-body`").
// ------------------------------------------------------------------------------------------

describe("pinned utility keys exist in @theme static", () => {
  const themeNames = declaredNames(THEME_STATIC);

  it.each(["color-surface-well", "color-rule", "color-accent", "color-tint-steel", "color-surface-page"])(
    "--%s is declared",
    (name) => {
      expect(themeNames.has(name)).toBe(true);
    },
  );

  it("the --font-label family (display/body/label/mono) is declared", () => {
    for (const name of ["font-display", "font-body", "font-label", "font-mono"]) {
      expect(themeNames.has(name)).toBe(true);
    }
  });

  it("--radius-chip is declared", () => {
    expect(themeNames.has("radius-chip")).toBe(true);
  });
});
