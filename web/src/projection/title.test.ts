import { describe, expect, it } from "vitest";

import type { ContentBlock } from "../wire/generated/ContentBlock";
import { SESSION_TITLE_MAX_CHARS, sessionTitle } from "./title";

function text(value: string): ContentBlock {
  return { type: "text", text: value };
}

function thinking(value: string): ContentBlock {
  return { type: "thinking", text: value, signature: null };
}

/** `title.rs`'s own image block: a 64-character hash, `image/png`, 1x1. */
function image(): ContentBlock {
  return { type: "image", hash: "a".repeat(64), mime: "image/png", width: 1, height: 1 };
}

type Case = readonly [name: string, blocks: ContentBlock[], expected: string | null];

// ---------------------------------------------------------------------------------------
// THE DRIFT GUARD. `crates/server/src/title.rs::session_title` is the source of truth for the
// title rule; this file and that file's `#[cfg(test)] mod tests` are the two suites that keep the
// client's port from drifting from it. The first block below repeats EVERY case `title.rs` tests,
// with the same inputs and the same expected outputs, in the same order. If `title.rs` gains a
// case, it is added here in the same commit.
// ---------------------------------------------------------------------------------------

describe("sessionTitle -- every case of crates/server/src/title.rs's own tests", () => {
  // `session_title_covers_the_table`, row for row: plain line; leading blank lines; CRLF;
  // multi-line (only the first counts); multiple text blocks joined; image-only; whitespace-only.
  const table: readonly Case[] = [
    ["plain line", [text("Investigate system gaps")], "Investigate system gaps"],
    ["leading blank lines", [text("\n\n  \nHello there")], "Hello there"],
    ["CRLF treated the same as LF", [text("Hello\r\nWorld")], "Hello"],
    ["multi-line: only the first line counts", [text("First line\nSecond line\nThird line")], "First line"],
    [
      "multiple text blocks joined with a space before line-splitting",
      [text("Hello"), text("world")],
      "Hello world",
    ],
    ["image-only first prompt has nothing textual to title with", [image()], null],
    ["whitespace-only content", [text("   \n\t  \n   ")], null],
  ];

  it.each(table)("%s", (_name, blocks, expected) => {
    expect(sessionTitle(blocks)).toBe(expected);
  });

  // `caps_on_a_char_boundary_through_a_multi_byte_character`.
  it("caps on a char boundary through a multi-byte character", () => {
    const title = sessionTitle([text("字".repeat(SESSION_TITLE_MAX_CHARS + 2))]);
    expect(title).not.toBeNull();
    expect(Array.from(title ?? "").length).toBe(SESSION_TITLE_MAX_CHARS);
    expect(title).toBe("字".repeat(SESSION_TITLE_MAX_CHARS));
  });
});

describe("SESSION_TITLE_MAX_CHARS", () => {
  // `title.rs`'s own test builds its input from the constant, so a Rust-side edit of the number
  // would pass that suite and leave this port capping at the old value. The literal is pinned
  // here so a one-sided change fails a test: change both constants in the same commit.
  it("is 50, the value of crates/server/src/title.rs's SESSION_TITLE_MAX_CHARS", () => {
    expect(SESSION_TITLE_MAX_CHARS).toBe(50);
  });
});

// ---------------------------------------------------------------------------------------
// The edges `title.rs`'s own tests leave implicit and a JavaScript port could easily get wrong.
// Every expected value below was MEASURED, not reasoned out: the body of `session_title` was
// compiled standalone with rustc and run on each of these inputs (2026-10-01). Where the
// obvious JavaScript idiom (`String.prototype.trim`, `.slice`, `.length`) gives a different
// answer, the case says so.
// ---------------------------------------------------------------------------------------

describe("sessionTitle -- the join", () => {
  const cases: readonly Case[] = [
    ["a thinking block is excluded from the join", [thinking("secret"), text("visible")], "visible"],
    ["thinking-only content has no title", [thinking("secret")], null],
    ["no blocks at all has no title", [], null],
    ["a single empty text block has no title", [text("")], null],
    // `["a", "", "b"]` joins to `"a  b"`: an empty text block still gets its separators.
    ["an empty text block in the middle still contributes its separator", [text("Hello"), text(""), text("world")], "Hello  world"],
    ["a thinking block between texts leaves ONE space, not two", [text("a"), thinking("t"), text("b")], "a b"],
    ["an image block between texts leaves ONE space, not two", [text("a"), image(), text("b")], "a b"],
    ["blocks can span a line break: the break is found in the joined text", [text(""), text("\n"), text("x")], "x"],
  ];

  it.each(cases)("%s", (_name, blocks, expected) => {
    expect(sessionTitle(blocks)).toBe(expected);
  });
});

describe("sessionTitle -- which characters end a line", () => {
  const cases: readonly Case[] = [
    ["a lone CR is a line break", [text("a\rb")], "a"],
    ["CR CR then text skips both empty lines", [text("\r\rb")], "b"],
    ["LF CR LF then indented text", [text("\n\r\n  c")], "c"],
    ["a tab-indented first line is trimmed", [text("\t\tindented")], "indented"],
    // U+2028/U+2029 are line terminators to ECMAScript's regex engine, not to this rule.
    ["U+2028 inside a line is not a line break", [text("abc\u{2028}def")], "abc\u{2028}def"],
    ["U+2029 inside a line is not a line break", [text("abc\u{2029}def")], "abc\u{2029}def"],
    ["a vertical tab inside a line is not a line break", [text("a\u{0b}b")], "a\u{0b}b"],
    ["a line that is blank only by NEL is skipped for the next line", [text("\u{85}\nsecond")], "second"],
    // U+FEFF is not whitespace to Rust, so this first line is NOT blank and wins.
    ["a line holding only a BOM is not blank, so it wins over the next line", [text("\u{feff}\nsecond")], "\u{feff}"],
  ];

  it.each(cases)("%s", (_name, blocks, expected) => {
    expect(sessionTitle(blocks)).toBe(expected);
  });
});

describe("sessionTitle -- what trim strips (Rust's White_Space set, not ECMAScript's)", () => {
  const cases: readonly Case[] = [
    // The two code points where the sets DIFFER. `"\u{85}".trim()` is itself in JavaScript (so a
    // `.trim()` port reports a one-character title); `"\u{feff}".trim()` is "" (so it reports
    // `null`). Rust is the other way round in both.
    ["NEL alone is whitespace: no title", [text("\u{85}")], null],
    ["NEL at both ends is trimmed", [text("\u{85}abc\u{85}")], "abc"],
    ["NEL twice then text is trimmed", [text("\u{85}\u{85}x")], "x"],
    ["a BOM alone is NOT whitespace: it is the title", [text("\u{feff}")], "\u{feff}"],
    ["two BOMs are both kept", [text("\u{feff}\u{feff}")], "\u{feff}\u{feff}"],
    ["a BOM at the start is kept", [text("\u{feff}abc")], "\u{feff}abc"],
    ["a BOM at the end is kept", [text("abc\u{feff}")], "abc\u{feff}"],
    ["spaces around a BOM go, the BOM stays", [text("  \u{feff}  ")], "\u{feff}"],
    // The rest of the set, where the two agree: pinned so a hand-written predicate that drops one
    // member fails here.
    ["NBSP alone is whitespace: no title", [text("\u{a0}")], null],
    ["NBSP at both ends is trimmed", [text("\u{a0}abc\u{a0}")], "abc"],
    ["ideographic space at both ends is trimmed", [text("\u{3000}abc\u{3000}")], "abc"],
    ["the U+2000 block, narrow NBSP, medium math space and ogham space are trimmed", [text("\u{2000}\u{200a}\u{202f}\u{205f}\u{1680}z\u{2000}")], "z"],
    ["U+2028 alone is whitespace: no title", [text("\u{2028}")], null],
    ["vertical tab and form feed are trimmed", [text("\u{0b}x\u{0c}")], "x"],
    // Neither side treats these as whitespace.
    ["a zero-width space alone is the title", [text("\u{200b}")], "\u{200b}"],
    ["a Mongolian vowel separator alone is the title", [text("\u{180e}")], "\u{180e}"],
  ];

  it.each(cases)("%s", (_name, blocks, expected) => {
    expect(sessionTitle(blocks)).toBe(expected);
  });
});

describe("sessionTitle -- the cap", () => {
  const a49 = "a".repeat(49);
  const a50 = "a".repeat(50);
  const family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}"; // five scalar values, one grapheme

  const cases: readonly Case[] = [
    ["exactly the cap is kept whole", [text(a50)], a50],
    ["one over the cap loses its last character", [text(`${a50}a`)], a50],
    ["a 1000-character line is cut to the cap", [text("z".repeat(1000))], "z".repeat(50)],
    // No second trim after the cap: the 50th character here is the space, and it stays.
    ["trim a trailing space at the cap", [text(`${a49} tail`)], a49],
    ["keep a whole word", [text(`${"a".repeat(47)} word`)], "a".repeat(47)],
    ["a cap landing before a space does not reach it", [text(`${a50} tail`)], a50],
    ["leading whitespace is trimmed BEFORE the cap counts", [text(`   ${"b".repeat(60)}`)], "b".repeat(50)],
    ["only the first line is capped, a later one never enters", [text(`${"q".repeat(60)}\nnext`)], "q".repeat(50)],
    // Code points, not UTF-16 units: an emoji is one unit of the cap but two code units of a JS
    // string, so a `.slice(0, 50)` port would return 25 of them.
    ["60 emoji are cut to 50 emoji (100 UTF-16 units)", [text("\u{1f600}".repeat(60))], "\u{1f600}".repeat(50)],
    ["52 BMP CJK characters are cut to 50", [text("\u{5b57}".repeat(52))], "\u{5b57}".repeat(50)],
    // Scalar values, not grapheme clusters: a cap can separate a base letter from its accent, or
    // cut a ZWJ sequence part-way and leave a dangling joiner. That is what `.chars().take(n)`
    // does, so it is what the port must do.
    [
      "a cap can separate a base letter from its combining accent",
      [text(`x${"e\u{301}".repeat(30)}`)],
      `x${"e\u{301}".repeat(24)}e`,
    ],
    [
      "a cap can cut a ZWJ sequence part-way and leave a dangling joiner",
      [text(`x${family.repeat(11)}`)],
      `x${family.repeat(9)}\u{1f468}\u{200d}\u{1f469}\u{200d}`,
    ],
  ];

  it.each(cases)("%s", (_name, blocks, expected) => {
    expect(sessionTitle(blocks)).toBe(expected);
  });

  it("counts the cap in code points: the 50-emoji result is 100 UTF-16 units but 50 code points", () => {
    const title = sessionTitle([text("\u{1f600}".repeat(60))]);
    expect(title?.length).toBe(100);
    expect(Array.from(title ?? "").length).toBe(SESSION_TITLE_MAX_CHARS);
  });
});

describe("sessionTitle -- cost", () => {
  it("a long run of whitespace in the middle of the line does not make the trim quadratic", () => {
    // `/^\s+|\s+$/g` retries `\s+` from every position of a run that is not at the start: measured
    // on V8, 80k spaces between two words took 2.7 s and the cost grows with the square, so 200k
    // would take ~17 s under that shape. Scanning in from each end stops at the first
    // non-whitespace character on both sides, so this finishes in milliseconds.
    const started = performance.now();
    const title = sessionTitle([text(`a${" ".repeat(200_000)}b`)]);
    expect(title).toBe("a");
    expect(performance.now() - started).toBeLessThan(2000);
  });
});
