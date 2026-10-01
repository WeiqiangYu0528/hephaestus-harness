// Pins `index.css`'s semantic token layer structurally -- NOT by rendering anything (this
// layer-1 suite runs under Vitest's `environment: "node"`, no jsdom, Global Constraint 13) but
// by reading the stylesheet's own text with `node:fs` and parsing just enough CSS to check what
// ui-mac-native-plan.md binds for the token layer:
//
//   1. parity: the light and dark blocks declare the same set of custom properties, except the
//      tokens that do not vary by theme (the motion tokens), which are declared once, on
//      `:root`, and must never be redeclared in a dark block;
//   2. twin identity: the two dark blocks are verbatim twins;
//   3. reduced motion: the `prefers-reduced-motion` `:root` block collapses the durations and
//      comes after the light `:root` block, so it wins on equal specificity;
//   4. contrast floors per text role (D11), in both themes -- including body ink on the three
//      tints and the selected fill, which are MIXED here by the stylesheet's own `color-mix`
//      formulas rather than read as hex;
//   5. pinned values: every token's exact light and dark value, so a typo in any token fails;
//   6. the handful of utility names other files already pin (`traceLanes.test.ts`,
//      `Markdown.test.ts`) still exist in the `@theme` mapping.
//
// No new dependency: the brace-matching block extractor, the `color-mix` resolver and the WCAG
// contrast function below are all hand-rolled, deliberately -- this file IS the test for whether
// `index.css` parses the way this suite assumes, so pulling in a real CSS parser would just move
// the risk rather than remove it, and the file is small and regular enough (nothing nests but
// `color-mix(...)`, which uses parens, not braces) that a depth-counting brace matcher is
// sufficient.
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
 * block extractor, the property-name scan nor the twin-identity comparison can be fooled by
 * example syntax quoted inside a comment -- `index.css`'s own comments literally contain strings
 * like `` `:root[data-theme="dark"]` `` and `` `--shadow-composer: var(--composer-shadow)` `` as
 * prose. */
function stripComments(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, "");
}

function normalizeWhitespace(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

/** Every `--name: value;` declaration directly in `body`, in source order, with the value's
 * whitespace normalised (a long value may wrap across lines in the source). var() *uses* never
 * match, since nothing follows them with a bare colon. A name declared twice appears twice here;
 * `declarations` keeps the LAST, exactly as CSS itself would. */
function declarationList(body: string): Array<readonly [name: string, value: string]> {
  const out: Array<readonly [string, string]> = [];
  for (const m of stripComments(body).matchAll(/--([a-zA-Z0-9-]+)\s*:\s*([^;]+);/g)) {
    const name = m[1];
    const value = m[2];
    if (name !== undefined && value !== undefined) out.push([name, normalizeWhitespace(value)]);
  }
  return out;
}

/** name -> value (not resolved through `var()`) for every custom property declared in `body`. */
function declarations(body: string): Map<string, string> {
  return new Map(declarationList(body));
}

/** Every `--name` declared directly in `body`. */
function declaredNames(body: string): Set<string> {
  return new Set(declarations(body).keys());
}

/** Names declared more than once in `body` -- CSS would let the later one silently win. */
function duplicateNames(body: string): string[] {
  const seen = new Set<string>();
  const dupes = new Set<string>();
  for (const [name] of declarationList(body)) {
    if (seen.has(name)) dupes.add(name);
    seen.add(name);
  }
  return [...dupes];
}

// Everything below reads the stylesheet with its comments stripped, so a brace or a `:root {`
// quoted inside a comment can never be mistaken for the real thing.
const CSS_CODE = stripComments(CSS);

const LIGHT_ROOT = block(CSS_CODE, /:root\s*\{/, "the light :root block");
const DARK_MEDIA_OUTER = block(
  CSS_CODE,
  /@media\s*\(prefers-color-scheme:\s*dark\)\s*\{/,
  "the dark prefers-color-scheme media block",
);
const DARK_MEDIA = block(DARK_MEDIA_OUTER, /:root:not\(\[data-theme="light"\]\)\s*\{/, "the dark media :root:not(...) block");
const DARK_ATTR = block(CSS_CODE, /:root\[data-theme="dark"\]\s*\{/, 'the :root[data-theme="dark"] block');
const THEME_STATIC = block(CSS_CODE, /@theme\s+static\s*\{/, "the @theme static block");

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
// Resolving a token's declared VALUE to a hex colour. A contrast floor names tokens, and a token
// is declared as a hex, as `var(--other)`, or as the tint formula `color-mix(in srgb, A N%, B)`:
// N% of A over the rest, B. The tints are the colours text actually sits on, so the floors have
// to be computed over them; the percentages are READ from the stylesheet and never restated here,
// so retuning one in `index.css` moves its floor with it.
// ------------------------------------------------------------------------------------------

function rgbToHex(r: number, g: number, b: number): string {
  return "#" + [r, g, b].map((channel) => channel.toString(16).padStart(2, "0")).join("");
}

/** `pct`% of `a` over the rest `b`, in sRGB, channel by channel, rounded to the 8-bit value a
 * browser paints. CSS Color 4 mixes in gamma-encoded sRGB, so this is plain linear interpolation
 * of the 0-255 channels (both inputs here are opaque, so premultiplying changes nothing). */
function mixSrgb(a: string, pct: number, b: string): string {
  const [ar, ag, ab] = hexToRgb(a);
  const [br, bg, bb] = hexToRgb(b);
  const channel = (x: number, y: number): number => Math.round((x * pct + y * (100 - pct)) / 100);
  return rgbToHex(channel(ar, br), channel(ag, bg), channel(ab, bb));
}

const NAMED_COLORS: ReadonlyMap<string, string> = new Map([
  ["black", "#000000"],
  ["white", "#ffffff"],
]);
const VAR_REFERENCE = /^var\(--([a-zA-Z0-9-]+)\)$/;
const COLOR_MIX = /^color-mix\(in srgb,\s*(.+?)\s+(\d+(?:\.\d+)?)%\s*,\s*(.+)\)$/;

/** Resolves a declared value against the theme block it came from: a 6-digit hex, `black`/`white`,
 * `var(--name)` (followed, so `--bad` -> `--danger`), or `color-mix(in srgb, A N%, B)`. Throws on
 * anything else (`transparent`, an `rgb()`, an undeclared token, a cycle) -- a floor must never
 * pass because a colour quietly resolved to nothing. */
function resolveColor(tokens: ReadonlyMap<string, string>, value: string, via: readonly string[] = []): string {
  const text = value.trim();
  if (/^#[0-9a-fA-F]{6}$/.test(text)) {
    return text.toLowerCase();
  }
  const named = NAMED_COLORS.get(text);
  if (named !== undefined) {
    return named;
  }
  const reference = VAR_REFERENCE.exec(text)?.[1];
  if (reference !== undefined) {
    if (via.includes(reference)) {
      throw new Error(`tokens.test.ts: --${reference} refers to itself (${[...via, reference].join(" -> ")})`);
    }
    const declared = tokens.get(reference);
    if (declared === undefined) {
      throw new Error(`tokens.test.ts: --${reference} not declared in the block under test`);
    }
    return resolveColor(tokens, declared, [...via, reference]);
  }
  const mix = COLOR_MIX.exec(text);
  if (mix?.[1] !== undefined && mix[2] !== undefined && mix[3] !== undefined) {
    return mixSrgb(resolveColor(tokens, mix[1], via), Number(mix[2]), resolveColor(tokens, mix[3], via));
  }
  throw new Error(`tokens.test.ts: cannot resolve ${JSON.stringify(value)} to a hex colour`);
}

// ------------------------------------------------------------------------------------------
// 1. Parity -- same set of custom property names in light vs. each dark block, except the tokens
//    that do not vary by theme, which `index.css` declares ONCE, in `:root` only: the motion
//    tokens (`--dur-*`, `--ease`). A dark block matches at specificity (0,2,0) and would
//    out-rank the (0,1,0) `:root` block inside `prefers-reduced-motion`, leaving the collapsed
//    durations dead in dark mode (review A, 2026-10-01).
// ------------------------------------------------------------------------------------------

const MOTION_TOKENS = ["dur-fast", "dur-base", "dur-slow", "ease"] as const;
const ROOT_ONLY: ReadonlySet<string> = new Set<string>(MOTION_TOKENS);

describe("token parity: light :root vs. each dark block", () => {
  const lightNames = declaredNames(LIGHT_ROOT);
  const expectedDarkNames = new Set([...lightNames].filter((n) => !ROOT_ONLY.has(n)));

  it("the motion tokens are declared in :root", () => {
    for (const name of ROOT_ONLY) {
      expect(lightNames.has(name), `--${name} is not declared in :root`).toBe(true);
    }
  });

  it("the dark media block declares exactly light's names minus the root-only tokens", () => {
    expect(declaredNames(DARK_MEDIA)).toEqual(expectedDarkNames);
  });

  it('the :root[data-theme="dark"] block declares exactly light\'s names minus the root-only tokens', () => {
    expect(declaredNames(DARK_ATTR)).toEqual(expectedDarkNames);
  });

  it.each([
    ["the dark media block", DARK_MEDIA],
    ['the :root[data-theme="dark"] block', DARK_ATTR],
  ] as const)("%s does not redeclare a motion token", (_label, body) => {
    const names = declaredNames(body);
    expect(MOTION_TOKENS.filter((n) => names.has(n))).toEqual([]);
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
// 3. Reduced motion -- the `--dur-*` collapse must reach every theme. It does only because the
//    reduced-motion `:root` block (specificity (0,1,0)) is the one place the durations are
//    redeclared after the light `:root` block, and no dark block (0,2,0) redeclares them (see
//    section 1).
// ------------------------------------------------------------------------------------------

describe("reduced motion collapses the durations in every theme", () => {
  const REDUCED_MOTION_AT = /@media\s*\(prefers-reduced-motion:\s*reduce\)\s*\{/;
  // The FIRST reduced-motion media query in the file is the top-level one that holds a `:root`
  // block; the two later ones live inside `@layer components` and hold only class rules. If that
  // order ever changes, `block` throws here, loudly, rather than checking the wrong rule.
  const reducedRoot = declarations(
    block(
      block(CSS_CODE, REDUCED_MOTION_AT, "the top-level prefers-reduced-motion media block"),
      /:root\s*\{/,
      "the :root block inside the top-level prefers-reduced-motion media block",
    ),
  );

  it.each(["dur-fast", "dur-base", "dur-slow"])("--%s is collapsed to 0.01ms", (name) => {
    expect(reducedRoot.get(name)).toBe("0.01ms");
  });

  it("the reduced-motion block comes after the light :root block, so it wins on equal specificity", () => {
    expect(CSS_CODE.search(REDUCED_MOTION_AT)).toBeGreaterThan(CSS_CODE.search(/:root\s*\{/));
  });
});

// ------------------------------------------------------------------------------------------
// 4. Contrast floors per text role (ui-mac-native-plan.md D11), enforced in BOTH themes. The
//    floors differ by role because the roles do different jobs: body and strong ink carry the
//    reading, muted ink is secondary copy, faint ink is timestamps and placeholders (the
//    weakest tier, held only to a floor that keeps it visible), and the filled message colours
//    trade contrast for fidelity to the reference screenshot -- D11's documented trade, the same
//    one Apple's Messages makes.
//
//    A role colour as TEXT on a tint is not held to a floor, because it is not allowed: accent on
//    `--tint-accent` and danger on `--tint-bad` are about 2.8:1 in the light theme and accent on
//    `--surface-selected` is about 2.7:1 (review B2, 2026-10-01). Text on a tint or the selected
//    fill is body ink, held to 4.5:1 below, and the role colour moves to a dot, an icon or an edge.
// ------------------------------------------------------------------------------------------

interface ContrastRow {
  readonly fgs: readonly string[]; // token names, resolved against the theme block under test
  readonly bgs: readonly string[]; // token names (a tint is mixed by its own formula), same block
  readonly floor: number;
}

const CONTRAST_FLOORS: readonly ContrastRow[] = [
  // body and strong, on every surface ink can sit on
  {
    fgs: ["text-body", "text-strong"],
    bgs: ["surface-page", "surface-sidebar", "surface-card", "surface-selected"],
    floor: 4.5,
  },
  // muted: full AA on the page, a relaxed floor on the tinted surfaces
  { fgs: ["text-muted"], bgs: ["surface-page"], floor: 4.5 },
  { fgs: ["text-muted"], bgs: ["surface-sidebar", "surface-card", "surface-selected"], floor: 3.5 },
  // faint: timestamps and placeholders
  { fgs: ["text-faint"], bgs: ["surface-page", "surface-sidebar", "surface-selected"], floor: 2.0 },
  // live and link: full AA on the page, relaxed on the selected row
  { fgs: ["live", "link"], bgs: ["surface-page"], floor: 4.5 },
  { fgs: ["live", "link"], bgs: ["surface-selected"], floor: 3.5 },
  // good and danger when they are the TEXT colour (ok ticks, diff additions, failure copy)
  { fgs: ["good", "danger"], bgs: ["surface-page"], floor: 3.5 },
  // the ink ON a filled accent / danger / stop surface -- D11's documented trade
  { fgs: ["on-accent"], bgs: ["accent", "danger", "stop"], floor: 3.0 },
  // body ink ON the three tints: full AA. This is where status text sits (the header chips, the
  // offline banner, the sanitizer's notes); the role colour is carried by a dot, an icon or an
  // edge, never by the text. The fourth fill the rule names, the selected one (a card's "Needs
  // approval"), is the first row's `surface-selected`.
  { fgs: ["text-body"], bgs: ["tint-accent", "tint-bad", "tint-good"], floor: 4.5 },
];

/** A token's colour as hex, resolved through `var()` and `color-mix` against its own theme block. */
function hexOf(tokens: ReadonlyMap<string, string>, name: string): string {
  return resolveColor(tokens, `var(--${name})`);
}

describe.each([
  ["light", LIGHT_ROOT],
  ["dark", DARK_ATTR],
] as const)("contrast floors (D11) -- %s theme", (_themeName, themeBody) => {
  const tokens = declarations(themeBody);
  for (const { fgs, bgs, floor } of CONTRAST_FLOORS) {
    for (const fg of fgs) {
      for (const bg of bgs) {
        it(`${fg} on ${bg} >= ${floor.toFixed(1)}:1`, () => {
          const ratio = contrastRatio(hexOf(tokens, fg), hexOf(tokens, bg));
          const message = `${fg} on ${bg} is ${ratio.toFixed(2)}:1, floor ${floor.toFixed(1)}:1`;
          expect(ratio, message).toBeGreaterThanOrEqual(floor);
        });
      }
    }
  }
});

// The floors above are only as good as the colours they compute, so the tints are pinned to what a
// browser actually paints. MEASURED in Chromium (a probe page reading `getComputedStyle(el)
// .backgroundColor` for each formula, 2026-10-01), which reports the unrounded mix as
// `color(srgb r g b)`; times 255 and rounded to the 8-bit value that reaches the screen:
//   light  accent 12% over #f3f3f3 -> srgb(0.866353 0.901647 0.954353) -> #dde6f3
//   light  good   14% over #f3f3f3 -> srgb(0.836549 0.886510 0.848078) -> #d5e2d8
//   light  danger 14% over #f3f3f3 -> srgb(0.949098 0.859059 0.866745) -> #f2dbdd
//   dark   accent 12% over #2a2a2c -> srgb(0.172706 0.208000 0.267608) -> #2c3544
//   dark   good   14% over #2a2a2c -> srgb(0.168000 0.256392 0.196706) -> #2b4132
//   dark   danger 14% over #2a2a2c -> srgb(0.267373 0.181176 0.190667) -> #442e31
describe("the tint resolver matches what a browser paints", () => {
  const THEME_BLOCK = { light: LIGHT_ROOT, dark: DARK_ATTR } as const;
  const MEASURED: ReadonlyArray<readonly [theme: keyof typeof THEME_BLOCK, token: string, hex: string]> = [
    ["light", "tint-accent", "#dde6f3"],
    ["light", "tint-good", "#d5e2d8"],
    ["light", "tint-bad", "#f2dbdd"],
    ["dark", "tint-accent", "#2c3544"],
    ["dark", "tint-good", "#2b4132"],
    ["dark", "tint-bad", "#442e31"],
  ];

  it.each(MEASURED)("%s --%s mixes to %s", (theme, token, hex) => {
    expect(hexOf(declarations(THEME_BLOCK[theme]), token)).toBe(hex);
  });

  it("follows var() through an alias: --tint-bad is built on --bad, which is --danger", () => {
    const tokens = declarations(LIGHT_ROOT);
    expect(hexOf(tokens, "bad")).toBe(hexOf(tokens, "danger"));
    expect(mixSrgb(hexOf(tokens, "danger"), 14, hexOf(tokens, "surface-card"))).toBe(hexOf(tokens, "tint-bad"));
  });

  it("mixes N% of the FIRST colour over the rest: 100% is the first, 0% is the second", () => {
    expect(mixSrgb("#ff0000", 100, "#0000ff")).toBe("#ff0000");
    expect(mixSrgb("#ff0000", 0, "#0000ff")).toBe("#0000ff");
    expect(mixSrgb("#000000", 50, "#ffffff")).toBe("#808080");
  });

  it("refuses a value it cannot resolve, an undeclared token and a cycle, instead of passing a floor on nothing", () => {
    const tokens = new Map([
      ["loop-a", "var(--loop-b)"],
      ["loop-b", "var(--loop-a)"],
    ]);
    expect(() => resolveColor(tokens, "transparent")).toThrow(/cannot resolve/);
    expect(() => resolveColor(tokens, "var(--missing)")).toThrow(/not declared/);
    expect(() => resolveColor(tokens, "var(--loop-a)")).toThrow(/refers to itself/);
  });
});

// ------------------------------------------------------------------------------------------
// 5. Pinned values -- every token's exact light and dark value, so a typo in ANY token fails a
//    test (the floors above only notice a typo that happens to cross one). Three tables, which
//    together must cover exactly the tokens `index.css` declares:
//      - PLAN_TOKEN_TABLE: the plan's own token table, copied verbatim (hex spelled as the plan
//        spells it; compared case-insensitively);
//      - DERIVED_TOKENS: tokens the plan's table does not list -- formulas over table tokens
//        (`color-mix`, `var()`) and the non-colour tokens (shadows, alignment) -- both themes;
//      - ROOT_ONLY_TOKENS: the motion tokens, declared once on `:root`.
//    Adding a token to `index.css` therefore fails the completeness test below until it is
//    pinned here on purpose, in the same change.
// ------------------------------------------------------------------------------------------

type Pinned = readonly [token: string, light: string, dark: string];

// docs/plans/ui-mac-native-plan.md, "Tokens: light (measured from the screenshot) / dark
// (macOS-derived twin)" -- with the three light values deepened by review A (2026-10-01):
// `--text-muted` #808080 -> #737373, `--text-faint` #A8A8A8 -> #9E9E9E, `--good` #34C759 -> #1F7A34.
// `--rule` / `--rule-strong` share one row in the plan and are split here.
const PLAN_TOKEN_TABLE: readonly Pinned[] = [
  ["--surface-page", "#FFFFFF", "#1C1C1E"],
  ["--surface-sidebar", "#F6F6F6", "#232325"],
  ["--surface-selected", "#E0E0E0", "#38383A"],
  ["--surface-field", "#EEEEEE", "#2C2C2E"],
  ["--surface-card", "#F3F3F3", "#2A2A2C"],
  ["--surface-well", "#F5F5F7", "#161618"],
  ["--rule", "#E8E8E8", "#323234"],
  ["--rule-strong", "#DEDEDE", "#3E3E40"],
  ["--text-strong", "#000000", "#FFFFFF"],
  ["--text-body", "#252525", "#E6E6E6"],
  ["--text-muted", "#737373", "#98989D"],
  ["--text-faint", "#9E9E9E", "#6C6C70"],
  ["--accent", "#3B86F6", "#3B86F6"],
  ["--live", "#2E6A9E", "#6AA8E6"],
  ["--link", "#3C5C99", "#8AB4F0"],
  ["--danger", "#EC4856", "#E5484D"],
  ["--stop", "#F42B2D", "#FF453A"],
  ["--good", "#1F7A34", "#30D158"],
  ["--on-accent", "#FFFFFF", "#FFFFFF"],
];

// Not in the plan's table. `--composer-shadow`'s light value is the plan's "Shape" value; the
// popover shadow and both dark shadows are `index.css`'s own (heavier on dark). Every other row
// is a formula over table tokens, written out in full so a changed percentage or a swapped input
// fails here too.
const DERIVED_TOKENS: readonly Pinned[] = [
  ["--bad", "var(--danger)", "var(--danger)"],
  [
    "--accent-hover",
    "color-mix(in srgb, var(--accent) 88%, black)",
    "color-mix(in srgb, var(--accent) 88%, white)",
  ],
  [
    "--selection",
    "color-mix(in srgb, var(--accent) 28%, transparent)",
    "color-mix(in srgb, var(--accent) 28%, transparent)",
  ],
  ["--btn-primary-bg", "var(--accent)", "var(--accent)"],
  ["--btn-primary-fg", "#ffffff", "#ffffff"],
  ["--btn-primary-border", "var(--accent)", "var(--accent)"],
  [
    "--tint-accent",
    "color-mix(in srgb, var(--accent) 12%, var(--surface-card))",
    "color-mix(in srgb, var(--accent) 12%, var(--surface-card))",
  ],
  [
    "--tint-good",
    "color-mix(in srgb, var(--good) 14%, var(--surface-card))",
    "color-mix(in srgb, var(--good) 14%, var(--surface-card))",
  ],
  [
    "--tint-bad",
    "color-mix(in srgb, var(--bad) 14%, var(--surface-card))",
    "color-mix(in srgb, var(--bad) 14%, var(--surface-card))",
  ],
  [
    "--tint-steel",
    "color-mix(in srgb, var(--text-muted) 14%, var(--surface-card))",
    "color-mix(in srgb, var(--text-muted) 14%, var(--surface-card))",
  ],
  [
    "--composer-shadow",
    "0 1px 2px rgb(0 0 0 / .06), 0 4px 16px rgb(0 0 0 / .06)",
    "0 1px 2px rgb(0 0 0 / .35), 0 4px 16px rgb(0 0 0 / .35)",
  ],
  ["--popover-shadow", "0 8px 28px rgb(0 0 0 / .14)", "0 8px 28px rgb(0 0 0 / .5)"],
  ["--prose-align", "start", "start"],
];

// Declared once, on `:root` (section 1): the motion tokens (150/200/300 ms with a plain `ease`,
// unchanged from the prior identity).
const ROOT_ONLY_TOKENS: ReadonlyArray<readonly [token: string, value: string]> = [
  ["--dur-fast", "150ms"],
  ["--dur-base", "200ms"],
  ["--dur-slow", "300ms"],
  ["--ease", "ease"],
];

describe("pinned token values", () => {
  const light = declarations(LIGHT_ROOT);
  const darkMedia = declarations(DARK_MEDIA);
  const darkAttr = declarations(DARK_ATTR);

  // Hex is spelled upper-case in the plan and lower-case in the stylesheet; everything else is
  // lower-case on both sides already.
  const valueOf = (theme: ReadonlyMap<string, string>, token: string): string | undefined =>
    theme.get(token.replace(/^--/, ""))?.toLowerCase();

  it.each([...PLAN_TOKEN_TABLE, ...DERIVED_TOKENS])("%s -- light %s, dark %s", (token, lightValue, darkValue) => {
    expect(valueOf(light, token), `${token} in the light :root block`).toBe(lightValue.toLowerCase());
    expect(valueOf(darkMedia, token), `${token} in the dark media block`).toBe(darkValue.toLowerCase());
    expect(valueOf(darkAttr, token), `${token} in the :root[data-theme="dark"] block`).toBe(darkValue.toLowerCase());
  });

  it.each(ROOT_ONLY_TOKENS)("%s -- %s (declared once, in :root)", (token, value) => {
    expect(valueOf(light, token), `${token} in the light :root block`).toBe(value.toLowerCase());
  });

  it("pins every token the stylesheet declares, and only those", () => {
    const pinned = new Set(
      [...PLAN_TOKEN_TABLE, ...DERIVED_TOKENS, ...ROOT_ONLY_TOKENS].map(([token]) => token.replace(/^--/, "")),
    );
    const declared = declaredNames(LIGHT_ROOT);
    expect({
      declaredButNotPinned: [...declared].filter((n) => !pinned.has(n)),
      pinnedButNotDeclared: [...pinned].filter((n) => !declared.has(n)),
    }).toEqual({ declaredButNotPinned: [], pinnedButNotDeclared: [] });
  });

  it.each([
    ["the light :root block", LIGHT_ROOT],
    ["the dark media block", DARK_MEDIA],
    ['the :root[data-theme="dark"] block', DARK_ATTR],
  ] as const)("%s declares no token twice", (_label, body) => {
    expect(duplicateNames(body)).toEqual([]);
  });
});

// ------------------------------------------------------------------------------------------
// 6. Pinned names exist in the `@theme` mapping -- the exact utility keys other suites already
//    depend on (`traceLanes.test.ts`'s `var(--tint-steel)` fill in "draws a settled compaction
//    span as structure" and its `var(--tint-steel)`/`var(--surface-page)` gradient string in
//    "builds the TTFT hard-stop gradient", `Markdown.test.ts`'s `font-label` className), named
//    here as `--color-*`/`--font-*`/`--radius-*` KEYS (the `@theme` side, not the semantic
//    `index.css` token of the same root name -- "check how `--color-body` yields `text-body`").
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
