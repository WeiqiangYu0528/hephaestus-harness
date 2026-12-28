// `SessionSummary.title`'s client-side twin (ui-mac-native-plan.md T1b): the one rule that turns
// a session's human prompts into the short string the restyled sidebar and header show.
//
// THE SHARED RULE, the same on both sides: a session's title is the title of the FIRST human
// message whose derived title is non-null. A prompt with no usable text (an image alone, or only
// whitespace) derives `null`, so it is skipped and a later prompt can name the session. The
// server walks the human messages in log order (`SessionStore::find_human_message`, with
// `session_title` as its picker); this client's `rosterRowFromEvent` leaves the row `null`
// through such a prompt and takes the next human message that derives a title.
//
// The SERVER owns the rule and answers `SessionSummary.title` on `session/create`,
// `session/resume` and `session/list` (`crates/server/src/title.rs::session_title`, never
// persisted). This module exists for the one moment the server's answer is stale on the client: a
// brand-new session's `title` is `null` until a human `UserMessage` with text lands in the log, and
// `runtime/reducer.ts`'s `rosterRowFromEvent` fills the row from that streamed event rather than
// spending the single ordinary slot on a `session/list` refresh (the same derive-don't-poll
// stance that function's own doc states for `updated_at`/`next_seq`/`last_turn`). Both sides must
// agree byte for byte or the title would visibly change at the next `session/list`, so this is
// a PORT, not a redesign: `title.test.ts` repeats every case of `title.rs`'s own tests with the
// same inputs and the same expected outputs, and those two suites are the guard against drift.
// Pure, no React, no IO (Global Constraint 14's `projection/` row).
import type { ContentBlock } from "../wire/generated/ContentBlock";
import { textOf } from "./tools";

/** The title cap, counted in Unicode scalar values (Rust's `char`s), not in UTF-16 code units.
 *
 * PROVENANCE: ported verbatim from `crates/server/src/title.rs`'s `SESSION_TITLE_MAX_CHARS` --
 * that constant is the SOURCE OF TRUTH: same name, same value, and the reasoning for the number
 * itself (opencode's own "<=50 characters" session-title prompt, and the sidebar card's width)
 * is recorded THERE, not repeated here. A change to that constant is a change to this one in
 * the same commit; `title.test.ts` pins the literal so a one-sided edit fails a test instead of
 * drifting. */
export const SESSION_TITLE_MAX_CHARS = 50;

/** Whether `code` (one UTF-16 code unit) is a Unicode `White_Space` character -- the exact set
 * Rust's `char::is_whitespace`, and therefore `str::trim`, uses (PropList.txt: U+0009..U+000D,
 * U+0020, U+0085, U+00A0, U+1680, U+2000..U+200A, U+2028, U+2029, U+202F, U+205F, U+3000).
 *
 * Written out rather than reached through `String.prototype.trim` or a regex `\s`, because
 * ECMAScript's own whitespace set is NOT the same set: it strips U+FEFF (a byte-order mark Rust
 * keeps) and does not strip U+0085 (NEL, which Rust strips). A first line that is nothing but one
 * of those two would come out `null` on one side and a one-character title on the other.
 * Every member is a single UTF-16 unit, so scanning code units is exact. */
function isRustWhitespace(code: number): boolean {
  return (
    (code >= 0x09 && code <= 0x0d) ||
    code === 0x20 ||
    code === 0x85 ||
    code === 0xa0 ||
    code === 0x1680 ||
    (code >= 0x2000 && code <= 0x200a) ||
    code === 0x2028 ||
    code === 0x2029 ||
    code === 0x202f ||
    code === 0x205f ||
    code === 0x3000
  );
}

/** `str::trim`, ported: strips {@link isRustWhitespace} characters from both ends. A scan from
 * each end that stops at the first non-whitespace character, rather than a `^\s+|\s+$` regex:
 * that shape retries `\s+` from every position of a long whitespace run in the MIDDLE of the
 * text and is quadratic there (measured, V8: two words with 40k spaces between them took 0.7 s,
 * with 80k took 2.7 s), and a pasted prompt can be exactly that. */
function rustTrim(text: string): string {
  let start = 0;
  let end = text.length;
  while (start < end && isRustWhitespace(text.charCodeAt(start))) {
    start++;
  }
  while (end > start && isRustWhitespace(text.charCodeAt(end - 1))) {
    end--;
  }
  return text.slice(start, end);
}

/** `SessionSummary.title` for one human `UserMessage`'s content blocks, or `null` when
 * nothing usable remains -- `crates/server/src/title.rs::session_title`, ported line for line:
 *
 * 1. Join every `text` block with `" "` (thinking and image blocks excluded) -- {@link textOf},
 *    the join `crates/tui/src/chat.rs`'s `text_of` and this client's chat/trace projections
 *    already use, so the title does not invent a fourth join rule for the same input. Empty
 *    text blocks still count: `["a", "", "b"]` joins to `"a  b"`.
 * 2. Take the first line that is not blank after trimming, splitting on `"\r"` or `"\n"`
 *    (a `"\r\n"` pair is two boundaries with an empty line between them, which the blank check
 *    skips). Those two characters are the only boundaries: `U+2028`, `U+2029` and the other
 *    Unicode line separators stay inside their line.
 * 3. Cap it at {@link SESSION_TITLE_MAX_CHARS} code points, no ellipsis (the sidebar clips
 *    overflow in CSS). Trim trailing whitespace and prefer the last complete word when possible.
 *    Counted with `Array.from`, which walks code points the way Rust's `.chars()` does, so an
 *    astral character (an emoji) is one unit of the cap, not two. A combining mark or a ZWJ
 *    sequence is NOT kept whole -- Rust counts scalar values, not grapheme clusters, and so
 *    does this.
 * 4. `null` if no non-blank line exists (whitespace-only text, no text block at all, or an
 *    image-only prompt). `null` is not final for the session: the caller moves on to the next
 *    human message, so the title is the first human message this answers non-null for. */
export function sessionTitle(blocks: readonly ContentBlock[]): string | null {
  for (const line of textOf(blocks).split(/[\r\n]/)) {
    const trimmed = rustTrim(line);
    if (trimmed.length === 0) {
      continue;
    }
    // `title.rs` ends `if capped.is_empty() { None }`, which cannot fire (`trimmed` is
    // non-empty, so its first code point is taken); not ported, so the function has no dead arm.
    const chars = Array.from(trimmed);
    const next = chars[SESSION_TITLE_MAX_CHARS];
    if (next === undefined) return trimmed;
    const space = (c: string) => isRustWhitespace(c.charCodeAt(0));
    const capped = chars.slice(0, SESSION_TITLE_MAX_CHARS);
    if (!space(next)) {
      const boundary = capped.map(space).lastIndexOf(true);
      if (boundary > 0) capped.length = boundary;
    }
    return rustTrim(capped.join(""));
  }
  return null;
}
