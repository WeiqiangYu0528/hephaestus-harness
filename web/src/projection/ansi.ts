// ANSI as data (spec §11.2): tool output and provider text may carry terminal escape
// sequences, and this module is the one place that turns them into RENDERABLE DATA -- never
// markup, per Global Constraint 22 (`dangerouslySetInnerHTML` is banned; `anser`'s HTML mode is
// banned by the same lint). `anser` runs in JSON mode only (Constraint 11(13)'s WEB_EXTERNAL
// entry, Constraint 22): its output is a flat list of `{content, fg, bg, decorations}` records
// this module reshapes into `AnsiLine[]`, which `ui/`'s renderer turns into React elements
// carrying class names -- this module itself imports no `react` (Constraint 14's `projection/`
// row), so it stays a pure, unit-testable function of a string.
import Anser from "anser";

/** One colored run of text within a line. `fg`/`bg` are `anser`'s own CSS color strings (e.g.
 * `"187, 0, 0"`, an rgb triple with no `rgb()` wrapper -- `anser`'s own convention), `null` when
 * unset; `decorations` are `anser`'s decoration names (`"bold"`, `"italic"`, ...). */
export interface AnsiSegment {
  readonly text: string;
  readonly fg: string | null;
  readonly bg: string | null;
  readonly decorations: readonly string[];
}

/** One rendered line: its colored segments, in order. Always at least one line for non-empty
 * input; a blank source line renders as a line with zero segments rather than being dropped,
 * so vertical spacing in the original output survives. */
export interface AnsiLine {
  readonly segments: readonly AnsiSegment[];
}

/** Appended as a final synthetic line when {@link renderAnsi} stripped at least one
 * cursor-control sequence (spec §11.2), so the honest caveat travels with the text it
 * qualifies rather than living in a tooltip nobody opens.
 *
 * PROVENANCE: NONE -- a fixed disclosure sentence (Constraint 10: one honest fact, one wording),
 * not a measured or tunable value; there is nothing to measure. */
export const CURSOR_CONTROL_NOTICE =
  "this output used terminal cursor control; the rendering is approximate";

export interface AnsiRender {
  readonly lines: readonly AnsiLine[];
  /** How many cursor-control sequences (anything CSI that is not an SGR/color code) were
   * stripped. `0` means {@link CURSOR_CONTROL_NOTICE} was not appended. */
  readonly cursorControlCount: number;
}

/** Every ANSI CSI sequence (`ESC [ params final-letter`), color codes (`m`) included -- this is
 * the one place both categories are recognized, so the split below cannot miss a sequence
 * `anser` itself would also have recognized. */
// Deliberate: this regex's whole job is to recognize the literal ESC (0x1B) byte that
// starts a CSI sequence -- `no-control-regex` exists to catch an ACCIDENTAL one.
// eslint-disable-next-line no-control-regex
const CSI_RE = /\[[0-9;?]*([A-Za-z])/g;

/** Strips every CSI sequence whose final letter is NOT `m` (cursor movement, erase-line,
 * erase-screen, and the rest of the CSI grammar that has no color meaning), counting them as it
 * goes. SGR (`m`) sequences are left in place for `anser` to interpret below -- they are colors
 * and decorations, not cursor control, and stripping them here would just make `anser` do
 * nothing. */
function stripCursorControl(text: string): { readonly cleaned: string; readonly count: number } {
  let count = 0;
  const cleaned = text.replace(CSI_RE, (match, final: string) => {
    if (final === "m") {
      return match;
    }
    count += 1;
    return "";
  });
  return { cleaned, count };
}

/** Collapses a line's `"\r"`-separated segments to the LAST one -- what a real terminal would
 * be showing once every carriage return had overwritten the segment before it (spec §11.2). A
 * line with no `"\r"` at all is returned unchanged (the common case, one segment). */
function collapseCarriageReturns(line: string): string {
  const segments = line.split("\r");
  return segments[segments.length - 1] ?? "";
}

function segmentsFor(line: string): AnsiSegment[] {
  return Anser.ansiToJson(line)
    .filter((entry) => !entry.isEmpty())
    .map((entry) => ({
      text: entry.content,
      fg: entry.fg || null,
      bg: entry.bg || null,
      decorations: entry.decorations,
    }));
}

/** Turns raw text -- possibly carrying ANSI color codes, `"\r"` overwrites, and cursor-control
 * sequences -- into renderable lines, per spec §11.2. Every line is processed independently
 * (a deliberate simplification: a real terminal's color state can carry across lines, but tool
 * output and provider text in this client's own worked examples never rely on that, and
 * treating each line as its own SGR scope keeps this function a pure, order-independent map
 * over `text.split("\n")` rather than a stateful walk). */
export function renderAnsi(text: string): AnsiRender {
  const { cleaned, count } = stripCursorControl(text);
  const lines: AnsiLine[] = cleaned.split("\n").map((line) => ({
    segments: segmentsFor(collapseCarriageReturns(line)),
  }));
  if (count > 0) {
    lines.push({ segments: [{ text: CURSOR_CONTROL_NOTICE, fg: null, bg: null, decorations: [] }] });
  }
  return { lines, cursorControlCount: count };
}
