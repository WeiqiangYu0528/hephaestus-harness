// Tool-card summaries and previews (spec §5 (v2)) -- the direct port of
// `crates/tui/src/chat.rs`'s `truncate_summary`/`args_summary`/`preview_of` (chat.rs:553-620).
// Pure, no React, no IO (Global Constraint 14's `projection/` row).
import type { ContentBlock } from "../wire/generated/ContentBlock";
import { sanitize, type SanitizeFlags, type SanitizeResult } from "./sanitize";

/** How many preview lines an `Ok` tool result shows on its card. PROVENANCE: ported verbatim
 * from `crates/tui/src/chat.rs`'s `PREVIEW_LINES` -- same constant, same value, kept equal on
 * purpose so the two renderers can be diffed by eye. */
export const PREVIEW_LINES = 3;

/** Character budget for a tool card's args summary. PROVENANCE: ported verbatim from
 * `crates/tui/src/chat.rs`'s `SUMMARY_MAX_CHARS`. */
export const SUMMARY_MAX_CHARS = 60;

/** Exported (subagents-plan.md Task 10): `projection/chat.ts`'s own `descriptionOf` needs the
 * identical opaque-args narrowing this module already uses for `argsSummary`'s `bash`/
 * `read`/`write`/`edit` arms, one call id join over -- not a second copy of the same three-line
 * check. */
export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** `str::lines()`, ported: splits on `"\n"` WITHOUT yielding a trailing empty element for a
 * string that ends in `"\n"` -- the one place `String.prototype.split` disagrees with Rust's
 * iterator, and the mismatch that would otherwise off-by-one every line count and preview
 * length this module computes. `"".lines()` is zero lines, not one. */
function rustLines(text: string): string[] {
  if (text.length === 0) {
    return [];
  }
  const parts = text.split("\n");
  if (text.endsWith("\n")) {
    parts.pop();
  }
  return parts;
}

/** Truncate to [`SUMMARY_MAX_CHARS`] characters with an ellipsis, and flatten newlines so a
 * summary is always one line (`chat.rs:620-628`'s `truncate_summary`). Counts by Unicode code
 * point (`Array.from`, mirroring Rust's `.chars()`), not by UTF-16 code unit
 * (`String.prototype.length`), so a summary containing astral characters truncates at the same
 * boundary in both renderers. */
export function truncateSummary(text: string): string {
  const oneLine = text.replaceAll("\n", " ⏎ ");
  const chars = Array.from(oneLine);
  if (chars.length > SUMMARY_MAX_CHARS) {
    return `${chars.slice(0, SUMMARY_MAX_CHARS).join("")}…`;
  }
  return oneLine;
}

/** What an `ask_user` card says: the first question's text, or `N questions: ` and then that text
 * when the call asks several (the port of `ask_user_summary` in `crates/tui/src/chat.rs`). The
 * question is the model's prose and may hold line breaks; every run of whitespace becomes one
 * space to keep the question on a single line. Falls back to compact JSON when
 * `questions` is not a list, is empty, or its first entry has no question text. */
function askUserSummary(args: unknown): string | undefined {
  if (!isRecord(args) || !Array.isArray(args.questions)) {
    return undefined;
  }
  const questions: unknown[] = args.questions;
  const first = questions[0];
  if (!isRecord(first) || typeof first.question !== "string") {
    return undefined;
  }
  const text = first.question.split(/\s+/).filter((word) => word !== "").join(" ");
  if (text === "") {
    return undefined;
  }
  return questions.length > 1 ? `${questions.length} questions: ${text}` : text;
}

/** The per-tool args digest a card shows (`chat.rs:630-647`'s `args_summary`): `bash` -> its
 * `command`, `read`/`write`/`edit` -> their `path`, `webfetch` -> its `url`, `websearch` -> its
 * `query`, `ask_user` -> its first question, anything else -> compact JSON truncated to
 * [`SUMMARY_MAX_CHARS`]. Matching is on the
 * tool NAME, exactly as the
 * Rust source does, because the args are opaque JSON -- an unknown name falls to the JSON arm,
 * never throws.
 *
 * The `webfetch` arm is the port of the `"webfetch"` arm webfetch-plan.md Task 16 adds to
 * `args_summary` in `crates/tui/src/chat.rs` (`args.get("url")`): a port that gains an arm its
 * source lacks has drifted (webfetch.md §9.3), so the two land together. The URL is shown as the
 * model wrote it and never parsed (webfetch.md §9.2) -- a summary line is not where a host gets
 * decided; the approval card is, and it shows the server's own summary of the scope.
 *
 * The `websearch` arm is the port of the `"websearch"` arm `args_summary` gains in
 * `crates/tui/src/chat.rs` (`args.get("query")`), landed together for the same drift reason: the
 * query is shown as the model wrote it, flattened to one line and cut to the same budget.
 *
 * The `ask_user` arm is the port of `ask_user_summary`, the arm `args_summary` gains in the same
 * file (docs/design/ask-user.md): see {@link askUserSummary}. */
function argumentText(name: string, args: unknown): string {
  let picked: string | undefined;
  if (name === "bash" && isRecord(args) && typeof args.command === "string") {
    picked = args.command;
  } else if (name === "ask_user") {
    picked = askUserSummary(args);
  } else if (
    (name === "read" || name === "write" || name === "edit") &&
    isRecord(args) &&
    typeof args.path === "string"
  ) {
    picked = args.path;
  } else if (name === "webfetch" && isRecord(args) && typeof args.url === "string") {
    picked = args.url;
  } else if (name === "websearch" && isRecord(args) && typeof args.query === "string") {
    picked = args.query;
  }
  if (picked !== undefined) {
    return picked;
  }
  // `{}` / `null` args carry no information worth a summary slot (chat.rs:640-646).
  const json = JSON.stringify(args) ?? "null"; // `JSON.stringify(undefined)` returns `undefined`.
  if (json === "{}" || json === "null") {
    return "";
  }
  return json;
}

export function argsSummary(name: string, args: unknown): string {
  return truncateSummary(argumentText(name, args));
}

/** Warning flags belong to the source. The UI may add a line-break glyph
 * or an ellipsis, and truncation may hide suspicious input further along. */
export function cardSummary(name: string, args: unknown): { summary: string; summaryFlags?: SanitizeFlags } {
  const raw = argumentText(name, args);
  const summary = truncateSummary(raw);
  return summary === raw ? { summary } : { summary, summaryFlags: sanitize(raw, "strict").flags };
}

/** Joined `ContentBlock::Text` text; thinking and image blocks are excluded (`chat.rs`'s
 * `text_of`). */
export function textOf(blocks: readonly ContentBlock[]): string {
  return blocks
    .filter((b): b is Extract<ContentBlock, { type: "text" }> => b.type === "text")
    .map((b) => b.text)
    .join(" ");
}

/** Keep the omitted text out of the preview. Only actual tool bytes go to
 * the sanitizer. The line count is rendered separately as a disclosure. */
export interface OutputRemainder extends SanitizeResult {
  readonly total: number;
}

/** A skipped subtree can fall below the first three visible lines. */
export function partialSearch(name: string, text: string): boolean {
  return (name === "glob" || name === "grep") &&
    /(?:^|\n)\[skipped \d+ unreadable (?:files|directories)\]\n?$/.test(text);
}

export function splitOutput(text: string): { preview: string[]; moreOutput?: OutputRemainder } {
  const lines = rustLines(text);
  const preview = lines.slice(0, PREVIEW_LINES);
  if (lines.length <= PREVIEW_LINES) return { preview };
  // History outside the mounted page needs no sanitized copy. The first
  // access (including warning flags before expansion) computes it once.
  const tail = lines.slice(PREVIEW_LINES).join("\n");
  const total = lines.length;
  let safe: SanitizeResult | undefined;
  const resolve = () => safe ??= sanitize(tail, "strict");
  return {
    preview,
    moreOutput: {
      total,
      get flags() { return resolve().flags; },
      get text() { return resolve().text; },
    },
  };
}

/** The `Ok` outcome's preview lines (`chat.rs:649-665`'s `preview_of`): `read` digests to
 * `"N lines"`; every other tool shows the first [`PREVIEW_LINES`] output lines plus a
 * `"… (+N more lines)"` marker when the output is longer. */
export function previewOf(name: string, content: readonly ContentBlock[]): string[] {
  const text = textOf(content);
  if (name === "read") {
    // Count without allocating every line, including on Trace replay.
    let count = text && !text.endsWith("\n") ? 1 : 0;
    for (let i = text.indexOf("\n"); i >= 0; i = text.indexOf("\n", i + 1)) count++;
    return [`${count} lines`];
  }
  const all = rustLines(text);
  const preview = all.slice(0, PREVIEW_LINES);
  if (all.length > PREVIEW_LINES) {
    preview.push(`… (+${all.length - PREVIEW_LINES} more lines)`);
  }
  return preview;
}
