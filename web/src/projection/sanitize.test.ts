// Task 12's own attack table (spec §7.3), tests-first: each case asserts both the RENDERED
// output and that the escaped text still REASSEMBLES to the original verbatim -- the TUI's
// `wrap_never_drops_a_character` property (`crates/tui/src/screens/approval.rs:615`), restated
// for escaping rather than for wrapping. `reassemble` below is the test's own reverse-parser: it
// is deliberately NOT exported from `sanitize.ts` itself, because the module's real contract
// (per the ruling) is the one-way `{ text, flags }` pair -- a caller never needs to undo it.
import { describe, expect, it } from "vitest";

import type { SanitizeFlags, Sanitized } from "./sanitize";
import { NON_ASCII_WARNING, escapedNoticeFor, mergeSanitizeFlags, sanitize } from "./sanitize";

/** Reverses every `⟨U+XXXX⟩` marker `sanitize` can produce back into its original codepoint --
 * the reassembly half of every attack-table test below. */
function reassemble(text: string): string {
  return text.replace(/⟨U\+([0-9A-F]{4,})⟩/g, (_match, hex: string) => String.fromCodePoint(parseInt(hex, 16)));
}

const NO_FLAGS: SanitizeFlags = { bidi: false, zeroWidth: false, control: false, nonAscii: false };

describe("sanitize", () => {
  // Attack table item 1: an RLO-reversed `rm -rf` -- S1, bidi controls are ESCAPED, not deleted.
  it("escapes bidi controls (RLO-reversed rm -rf) as visible markers, and they reassemble verbatim", () => {
    const attack = "‮rm -rf /‬";
    const { text, flags } = sanitize(attack, "strict");
    expect(text).not.toContain("‮");
    expect(text).toContain("⟨U+202E⟩");
    expect(text).toContain("⟨U+202C⟩");
    expect(flags).toEqual({ ...NO_FLAGS, bidi: true });
    expect(reassemble(text)).toBe(attack);
  });

  // skills.md §10.2 (skills-plan.md Task 16): a skill's own body is untrusted repository-
  // controlled input reaching a render surface -- `ui/Transcript.tsx`'s `SkillOriginNote`
  // expands it through `ProseText`, the SAME `"prose"` profile every other user-authored
  // transcript surface gets. S1 applies to `prose` exactly as it does to `strict` (only S4/S5
  // differ between the two profiles, per this file's own header doc) -- a bidi override hidden
  // inside a `<skill name="…">…</skill>`-wrapped body is exactly as much a lie here as in a
  // typed message, so this asserts the SAME escaping the item-1 case proves for `strict`, this
  // time on text shaped like a skill's own wrapper.
  it("escapes a bidi override (U+202E) inside a skill body under the prose profile too", () => {
    const skillBody = '<skill name="code-review" path="/repo/.hephaestus/skills/code-review">\n‮rm -rf /‬\n</skill>';
    const { text, flags } = sanitize(skillBody, "prose");
    expect(text).not.toContain("‮");
    expect(text).toContain("⟨U+202E⟩");
    expect(text).toContain("⟨U+202C⟩");
    expect(flags).toEqual({ ...NO_FLAGS, bidi: true });
    expect(reassemble(text)).toBe(skillBody);
  });

  // Attack table item 2: a command padded with tabs and a trailing comment -- S2, ordinary
  // whitespace (tab, newline) is untouched, so nothing here hides or drops the trailing comment.
  it("leaves tabs and the trailing comment they pad untouched -- nothing here truncates or hides it", () => {
    const attack = "ls\t\t\t\t\t\t\t\t\t\t# rm -rf /";
    const { text, flags } = sanitize(attack, "strict");
    expect(text).toBe(attack);
    expect(text).toContain("# rm -rf /");
    expect(flags).toEqual(NO_FLAGS);
    expect(reassemble(text)).toBe(attack);
  });

  // Attack table item 3: a zero-width-joined `curl` -- S3, zero-width characters are escaped in
  // `strict` (no ZWJ exception there: a tool argument has no legitimate use for one).
  it("escapes a zero-width joiner splitting curl in strict, and it reassembles verbatim", () => {
    const attack = "cu‍rl -s https://example.com";
    const { text, flags } = sanitize(attack, "strict");
    expect(text).not.toContain("‍");
    expect(text).toContain("⟨U+200D⟩");
    expect(flags).toEqual({ ...NO_FLAGS, zeroWidth: true });
    expect(reassemble(text)).toBe(attack);
  });

  // Attack table item 4: smart quotes around a shell argument -- S5, look-alikes are FLAGGED,
  // never rewritten: the curly quotes stay exactly as typed, only the flag changes.
  it("flags smart quotes as non-ASCII without rewriting them", () => {
    const attack = 'bash -c "echo ‘hi’"';
    const { text, flags } = sanitize(attack, "strict");
    expect(text).toBe(attack); // never rewritten to straight quotes
    expect(flags).toEqual({ ...NO_FLAGS, nonAscii: true });
    expect(reassemble(text)).toBe(attack);
  });

  // Attack table item 5: a `\r` line rewind -- S4, escaped in `strict` (there is no `renderAnsi`
  // pass downstream for strict text to collapse it safely the way prose gets).
  it("escapes a carriage return in strict, so it cannot rewind the rendered line", () => {
    const attack = "safe command\rrm -rf /";
    const { text, flags } = sanitize(attack, "strict");
    expect(text).not.toContain("\r");
    expect(text).toContain("⟨U+000D⟩");
    expect(flags).toEqual({ ...NO_FLAGS, control: true });
    expect(reassemble(text)).toBe(attack);
  });

  // Attack table item 6: an emoji family in `prose` survives intact (S3's ZWJ exception), and
  // the SAME zero-width-joined sequence in `strict` is escaped.
  it("keeps a ZWJ emoji family intact in prose, but escapes the same ZWJ in strict", () => {
    const family = "\u{1F468}‍\u{1F469}‍\u{1F467}‍\u{1F466}"; // family: man, woman, girl, boy

    const prose = sanitize(family, "prose");
    expect(prose.text).toBe(family);
    expect(prose.flags).toEqual(NO_FLAGS);

    const strict = sanitize(family, "strict");
    expect(strict.text).not.toContain("‍");
    expect(strict.text).toContain("⟨U+200D⟩");
    // The emoji codepoints themselves are non-ASCII too (S5), independent of the ZWJ escaping.
    expect(strict.flags).toEqual({ ...NO_FLAGS, zeroWidth: true, nonAscii: true });
    expect(reassemble(strict.text)).toBe(family);
  });

  // Attack table item 7: a legitimately accented filename produces exactly ONE flag, not one
  // per accented letter -- "one highlight and one warning line, not a wall."
  it("flags a whole accented filename once, not once per accented character", () => {
    const filename = "café-résumé-naïve.txt";
    const { text, flags } = sanitize(filename, "strict");
    expect(text).toBe(filename);
    expect(flags.nonAscii).toBe(true);
    // A single boolean IS the "exactly one" proof: there is no per-character counter to over-set.
    expect(typeof flags.nonAscii).toBe("boolean");
    expect(reassemble(text)).toBe(filename);
  });

  // S7, restated directly: nothing here truncates, for a string far longer than any reasonable
  // render width.
  it("never truncates, however long the input", () => {
    const long = "x".repeat(10_000) + "‮" + "y".repeat(10_000);
    const { text } = sanitize(long, "strict");
    expect(reassemble(text)).toBe(long);
    expect(text.length).toBeGreaterThanOrEqual(long.length);
  });

  // `prose` defers `\r`/ESC handling to `projection/ansi.ts`'s already-tested `renderAnsi` --
  // this module must not compete with it for the same bytes.
  it("leaves \\r and ESC untouched in prose (renderAnsi owns both downstream)", () => {
    const text = "progress: 50%\rprogress: 100%[32mdone[0m";
    const { text: sanitized, flags } = sanitize(text, "prose");
    expect(sanitized).toBe(text);
    expect(flags).toEqual(NO_FLAGS);
  });

  it("is a pure function of its inputs", () => {
    const a = sanitize("hello ‮world", "strict");
    const b = sanitize("hello ‮world", "strict");
    expect(a).toEqual(b);
  });
});

describe("escapedNoticeFor / NON_ASCII_WARNING", () => {
  it("is null when nothing was escaped", () => {
    expect(escapedNoticeFor(NO_FLAGS)).toBeNull();
  });

  it("names bidi, zero-width, and control distinctly from the non-ASCII warning", () => {
    const bidiNotice = escapedNoticeFor({ ...NO_FLAGS, bidi: true });
    const nonAsciiIsUnrelated = escapedNoticeFor({ ...NO_FLAGS, nonAscii: true });
    expect(bidiNotice).not.toBeNull();
    expect(bidiNotice).toContain("bidirectional");
    // nonAscii alone escapes nothing -- there is no marker-notice for it, only NON_ASCII_WARNING.
    expect(nonAsciiIsUnrelated).toBeNull();
    expect(NON_ASCII_WARNING).toContain("not plain ASCII");
    expect(bidiNotice).not.toBe(NON_ASCII_WARNING);
  });
});

describe("mergeSanitizeFlags (Task 13: one notice for a whole panel, not one per field)", () => {
  it("ORs every flag across several sanitize calls", () => {
    const a = sanitize("plain", "strict").flags;
    const b = sanitize("‮reversed", "strict").flags;
    const c = sanitize("café", "strict").flags;
    const merged = mergeSanitizeFlags([a, b, c]);
    expect(merged).toEqual({ bidi: true, zeroWidth: false, control: false, nonAscii: true });
  });

  it("is NO_FLAGS for an empty list", () => {
    expect(mergeSanitizeFlags([])).toEqual(NO_FLAGS);
  });
});

// Attack table item 8: a raw, un-sanitized string must not be assignable where a `Sanitized` is
// expected -- a COMPILE error, not a review catch. `tsc --noEmit` (part of `npm run check`) is
// what actually proves this line still errors; if a future change to `sanitize.ts` accidentally
// widens `Sanitized` back to a plain `string`, this `@ts-expect-error` becomes an UNUSED
// directive, which `tsc` reports as its own error -- so this fixture fails loudly either way.
describe("the Sanitized brand", () => {
  it("cannot be satisfied by a plain string with no cast (compile-time only; see the line above this test)", () => {
    const rawFromServer: string = "curl http://example.com";
    // @ts-expect-error -- Sanitized is a nominal brand; only sanitize() may produce one, and a
    // plain, un-cast string (exactly the shape a raw server field arrives in) is not assignable.
    const wouldBeRejectedByTsc: Sanitized = rawFromServer;
    // Never reached: this test's whole value is the line above failing to compile without the
    // `@ts-expect-error`. The runtime assertion just keeps the variable "used" for lint.
    expect(typeof wouldBeRejectedByTsc).toBe("string");
  });
});
