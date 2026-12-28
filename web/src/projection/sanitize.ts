// The sanitizer, and the `Sanitized` brand (web-client-plan.md Task 12; spec §7.3 S1-S7, the
// branding ruling; gui.md §4.6). A pure function in `projection/` -- no HTML, no renderer, no
// React (Global Constraint 14's `projection/` row) -- that decides what is SAFE to show a human
// who is about to approve a tool call, or read a chat message, without ever deciding what it
// MEANS (that is `projection/tools.ts`'s and `projection/chat.ts`'s job) or how wide a line is
// (S7: nothing here truncates -- length is the renderer's problem, and the renderer scrolls).
//
// Two profiles (spec §7.3):
//   - `strict` -- tool names, tool arguments, policy summaries, tool-output previews, cwds,
//     session ids, and every error message. Nothing here is expected to carry legitimate
//     terminal control sequences, so every control/format character this module recognizes is
//     escaped into a visible marker.
//   - `prose` -- assistant and user message text. This text ALREADY has a safe rendering path:
//     `projection/ansi.ts`'s `renderAnsi` (Task 11, Constraint 22's anser-JSON-mode ruling)
//     collapses `"\r"` overwrites and interprets ANSI color/SGR codes as data, never markup.
//     Escaping `ESC`/`CR` here as well would not just be redundant, it would actively BREAK that
//     already-tested pipeline (a real color code would render as a wall of `⟨U+001B⟩` markers
//     instead of color). So `prose` leaves every ordinary C0/C1/DEL control character alone
//     (S4 below) and defers to `renderAnsi` downstream -- this is a load-bearing interaction,
//     not an oversight, and it is why S4 is gated on `profile === "strict"` while S1/S3 are not:
//     a bidi override or a covert zero-width channel is exactly as much a lie in a chat message
//     as it is in a tool argument, and `renderAnsi` does nothing to defend against either.
//
// The seven rules (spec §7.3's table), each with its own provenance comment below: S1 (bidi
// controls, escaped not deleted), S2 (ordinary ASCII whitespace -- tab/newline -- is never
// touched, so wrapping and reassembly stay exact), S3 (zero-width characters, with the ZWJ
// exception in `prose`), S4 (every other control/format character, `strict` only -- CR and ESC
// included, since `prose` already has `renderAnsi` for both), S5 (non-ASCII is FLAGGED, never
// rewritten -- `strict` only, one boolean for the whole string, never a per-character mark),
// S6 (ANSI/CSI introducers are a `strict`-only instance of S4 -- `prose` explicitly exempts them
// so `renderAnsi` keeps working, per this module's header doc above), S7 (nothing here
// truncates; `ApprovalTakeover`'s CSS is what proves this on the render side, `sanitize.test.ts`
// proves it on this side by reassembling every escaped string back to its input verbatim).
import { assertNever } from "../wire/assertNever";

export type SanitizeProfile = "strict" | "prose";

/** A nominal brand over `string` -- the packet's own ruling, verbatim: "the approval panel
 * accepts only branded `Sanitized` strings." `__sanitized`'s `unique symbol` type is declared
 * ONLY here, so no object literal built anywhere else in this codebase can structurally satisfy
 * it -- there is no symbol VALUE to reference from outside this file, and TypeScript treats each
 * `unique symbol` type position as its own nominal identity (the same idiom `SessionId`/
 * `ToolCallId`/`ApprovalId` already use in `wire/generated/*.ts`, one level stronger here
 * because those brand on a string-literal tag, which a determined caller could still spell by
 * hand). `sanitize` below is the only place a value of this type is ever produced, via one `as`
 * assertion at the exact point the escaping/flagging above it has actually run.
 *
 * This does NOT stop a direct `"raw" as Sanitized` re-assertion elsewhere -- no branded-string
 * pattern in this codebase does, `SessionId`'s own `as SessionId` test helper included -- what
 * it stops is the accidental case a review can miss: passing a plain, un-cast `string` (a raw
 * server field with no `sanitize()` call anywhere in its path) into a prop typed `Sanitized`.
 * That is a compile error with NO cast required to trigger it, which is what
 * `sanitize.test.ts`'s `@ts-expect-error` fixture proves. */
export type Sanitized = string & { readonly __sanitized: unique symbol };

/** What `sanitize` found, so a renderer can show ONE honest line about it instead of decorating
 * every offending character (S5's own "not a wall" ruling, generalized to the other three
 * flags: a renderer that wants a per-instance highlight has to re-scan `text` for the marker
 * strings itself -- this module hands back a fact, not a layout). */
export interface SanitizeFlags {
  /** S1: at least one bidi control character was escaped. */
  readonly bidi: boolean;
  /** S3: at least one zero-width character (other than an exempted `prose` ZWJ) was escaped. */
  readonly zeroWidth: boolean;
  /** S4/S6: at least one other control/format character was escaped (`strict` only -- always
   * `false` for `prose`, which defers to `renderAnsi`). */
  readonly control: boolean;
  /** S5: at least one non-ASCII codepoint was found and left untouched (`strict` only -- always
   * `false` for `prose`, where non-ASCII text is the ordinary case, not a warning). */
  readonly nonAscii: boolean;
}

export interface SanitizeResult {
  readonly text: Sanitized;
  readonly flags: SanitizeFlags;
}

/** S5's exact sentence (Constraint 10: one honest fact, one wording, never re-composed at each
 * call site) -- the single line a renderer shows for the whole string when `flags.nonAscii`.
 *
 * PROVENANCE: NONE -- a fixed disclosure sentence, not a measured or tunable value. */
export const NON_ASCII_WARNING =
  "this text contains characters that are not plain ASCII — check them before allowing";

/** S1's exact codepoint set (spec §7.3): the bidi override/embedding/isolate controls plus the
 * Arabic Letter Mark and the two directional marks. PROVENANCE: Unicode TR9's own enumeration of
 * the characters capable of visually reordering surrounding text -- the same set an RLO-style
 * `rm -rf` attack (attack table item 1) relies on. */
function isBidiControl(cp: number): boolean {
  return (cp >= 0x202a && cp <= 0x202e) || (cp >= 0x2066 && cp <= 0x2069) || cp === 0x061c || cp === 0x200e || cp === 0x200f;
}

/** S3's codepoint set: zero-width joiner/non-joiner, zero-width space, word joiner, and the
 * byte-order mark -- every codepoint capable of hiding inside or splitting a token with no
 * visible trace (attack table item 3's zero-width-joined `curl`). */
const ZWJ = 0x200d;
function isZeroWidth(cp: number): boolean {
  return cp === 0x200b || cp === 0x200c || cp === ZWJ || cp === 0x2060 || cp === 0xfeff;
}

/** S4/S6: every other C0/C1 control or DEL, EXCLUDING the two ASCII whitespace characters S2
 * protects (`\t`, `\n`) -- `\r` (attack table item 5's line rewind) and `ESC` (S6's ANSI
 * introducer) are deliberately INCLUDED here, not carved out, because this function is only
 * ever called for `strict` text (see `sanitize`'s own branch below) -- text that has no
 * `renderAnsi` pass downstream to collapse a `\r` or interpret an `ESC` sequence safely. */
function isOtherControl(cp: number): boolean {
  if (cp <= 0x1f) {
    return cp !== 0x09 && cp !== 0x0a;
  }
  return cp === 0x7f || (cp >= 0x80 && cp <= 0x9f);
}

/** The visible marker S1/S3/S4 render instead of deleting the character (spec §7.3: "deleting
 * them would silently change the text a human is approving, which is its own lie"). Uppercase,
 * zero-padded to at least four hex digits -- `⟨U+202E⟩`, matching the packet's own example
 * verbatim -- and built from `String.fromCodePoint`'s own numeric input, never from a source
 * substring, so a marker is well-formed even for a lone low surrogate a malformed frame could
 * carry (defensive; every REAL bidi/zero-width/control codepoint this module recognizes is in
 * the BMP and never actually exercises that edge). */
function marker(cp: number): string {
  const hex = cp.toString(16).toUpperCase().padStart(4, "0");
  return `⟨U+${hex}⟩`;
}

/** The pure sanitizer. Iterates by CODE POINT (`for...of` over a `string`, exactly like
 * `projection/tools.ts`'s `truncateSummary`) rather than by UTF-16 code unit, so an astral
 * character (an emoji, in the `prose` family-emoji test) is never split across two markers. */
export function sanitize(text: string, profile: SanitizeProfile): SanitizeResult {
  // Long ASCII logs need no character array. Exclude CR, ESC and DEL here
  // so the regular control-character checks still apply.
  if (!/[^\t\n -~]/.test(text)) return { text: text as Sanitized, flags: NO_FLAGS };
  let bidi = false;
  let zeroWidth = false;
  let control = false;
  let nonAscii = false;
  const out: string[] = [];

  for (const ch of text) {
    const cp = ch.codePointAt(0);
    if (cp === undefined) {
      continue; // unreachable: `for...of` never yields an empty string.
    }

    if (isBidiControl(cp)) {
      bidi = true;
      out.push(marker(cp));
      continue;
    }

    if (isZeroWidth(cp)) {
      // S3's own exception: a ZWJ inside `prose` text survives intact -- it is what stitches a
      // multi-codepoint emoji sequence (a family, a skin-tone modifier) into one glyph, and
      // escaping it would turn a legitimate chat emoji into visible garbage (attack table item
      // 6). No such exception in `strict`: a tool argument has no legitimate use for it.
      if (profile === "prose" && cp === ZWJ) {
        out.push(ch);
        continue;
      }
      zeroWidth = true;
      out.push(marker(cp));
      continue;
    }

    switch (profile) {
      case "strict":
        if (isOtherControl(cp)) {
          control = true;
          out.push(marker(cp));
          continue;
        }
        if (cp > 0x7f) {
          // S5: flagged, never rewritten -- the character itself is kept byte-for-byte; only
          // the flag changes. Deliberately a single boolean, set at most once in meaning even
          // though this branch may run many times for one string (attack table item 7: a whole
          // accented filename sets it exactly once, never once per accented letter).
          nonAscii = true;
        }
        break;
      case "prose":
        // S4/S6 do not apply here (this module's own header doc): `renderAnsi` already owns
        // `\r`/`ESC` for prose text, and ordinary non-ASCII prose (emoji, other scripts, smart
        // punctuation typed by a human) is the expected case, not a warning.
        break;
      default:
        assertNever(profile);
    }
    out.push(ch);
  }

  return {
    text: out.join("") as Sanitized,
    flags: { bidi, zeroWidth, control, nonAscii },
  };
}

const NO_FLAGS: SanitizeFlags = { bidi: false, zeroWidth: false, control: false, nonAscii: false };

/** ORs every flag across several `sanitize` calls (Task 13's own need: an approval panel calls
 * `sanitize` once per FIELD -- name, arguments, summary, policy -- but renders at most ONE
 * escape notice and ONE non-ASCII warning for the whole panel, mirroring S5's own "not a wall"
 * ruling generalized past a single string). `ui/ToolCard.tsx` (Task 12) has its own identical
 * local copy predating this export; kept there rather than retrofitted to call this one, since
 * neither task's file list authorizes editing the other's component for a pure refactor. */
export function mergeSanitizeFlags(flagsList: readonly SanitizeFlags[]): SanitizeFlags {
  let merged = NO_FLAGS;
  for (const flags of flagsList) {
    merged = {
      bidi: merged.bidi || flags.bidi,
      zeroWidth: merged.zeroWidth || flags.zeroWidth,
      control: merged.control || flags.control,
      nonAscii: merged.nonAscii || flags.nonAscii,
    };
  }
  return merged;
}

/** The one sentence a renderer shows for the escape-marker flags (bidi/zero-width/control),
 * distinct from {@link NON_ASCII_WARNING} (Constraint 10: two different facts, two different
 * sentences) -- `null` when nothing was escaped. Centralized here, the same reason `bannerFor`
 * lives in `runtime/reducer.ts` rather than being composed per call site in `ui/`. */
export function escapedNoticeFor(flags: SanitizeFlags): string | null {
  if (!flags.bidi && !flags.zeroWidth && !flags.control) {
    return null;
  }
  const kinds: string[] = [];
  if (flags.bidi) {
    kinds.push("bidirectional-text controls");
  }
  if (flags.zeroWidth) {
    kinds.push("zero-width characters");
  }
  if (flags.control) {
    kinds.push("control characters");
  }
  return `this text contained ${kinds.join(", ")} — shown as ⟨U+xxxx⟩ markers rather than run`;
}
