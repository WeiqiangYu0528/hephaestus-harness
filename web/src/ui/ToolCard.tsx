// One tool-call card (spec §5 (v2)): `…` while running, resolved in place once its
// `ToolResult` lands. Pure presentation over `projection/chat.ts`'s `ToolCard` -- no wire types,
// no IO (Global Constraint 17: components never decode a frame or hold transcript state of
// their own).
//
// Visual language (docs/plans/ui-redesign-plan.md T3 -- the state-is-tint grammar, binding):
// the card's WHOLE surface carries its state -- running = `--tint-accent` fill + full-strength
// `--accent` border, success = `--tint-good` + `--good`, failure = `--tint-bad` + `--bad`,
// skipped stays neutral (`--surface-card` + `--rule`). 1px borders, no shadows; the header is a
// mono uppercase label row (tool name left, glyph + status right, tabular figures); the args
// summary sits in a `--surface-well` inset with a muted `$` prefix when the tool is `bash`.
// Unicode glyphs only (▶ ✓ ✕ ⊘) -- no emoji, no icon imports. The mockups' two-digit index
// (`01 — bash`) is now plumbed all the way from the event log (`projection/chat.ts`'s
// `ToolCard.index`, reset per turn in dispatch order) -- `eyebrowFor` below just formats it; the
// tool-card stats task is what closed the gap this comment used to describe (a fallback to the
// plain tool name because nothing upstream carried an ordinal).
//
// The mockups' `· exit N` and `· 2 m 21 s` figures are the same story: `ToolCard.durationMs` and
// `ToolCard.exitCode` are real projection fields now, derived from the event envelope's own
// timestamps and the wire's `ToolOutcome` respectively (see their doc comments in
// `projection/chat.ts`) -- `exitCode` is honestly `null` today (no `ToolOutcome` variant carries
// a structured exit code; see `exitCodeOf`'s own investigation note), so `· exit N` never
// actually renders yet, but the plumbing is real, not a stub: the day a structured exit code
// exists on the wire, this card shows it with no further UI change.
//
// Task 12 (spec §7.3): every string on this card is server-authored (the tool name, the args
// summary, the ok/failed/skipped message) and none of it has been through `renderAnsi` the way
// prose chat text has -- `strict` is exactly the profile Task 12's own text names for "tool
// names, tool arguments, ... tool-output previews". Sanitized once per render, not once per
// field manually: `sanitizeAll` below folds every field through `sanitize(_, "strict")` and
// merges the flags, so ONE warning line renders for the whole card (S5's "not a wall" ruling)
// rather than one per field.
import type { ReactElement } from "react";

import type { SanitizeFlags } from "../projection/sanitize";
import type { ToolCard as ToolCardModel } from "../runtime/store";
import { NON_ASCII_WARNING, escapedNoticeFor, sanitize } from "../runtime/store";
import { eyebrowFor, formatDuration } from "./toolStats";

/** Card surface per state -- the state-is-tint grammar verbatim: tinted fill, full-strength
 * 1px border in the same hue. `skipped` is the one neutral: "did not run" is not a failure and
 * not a success, so it keeps the plain raised card. */
const STATE_SURFACE: Record<ToolCardModel["state"]["kind"], string> = {
  running: "border-accent bg-tint-accent",
  ok: "border-good bg-tint-good",
  failed: "border-bad bg-tint-bad",
  skipped: "border-rule bg-surface-card",
};

/** Right-side status text colour -- the same hue as the border, so the card reads as ONE state
 * from edge to label (mockups: `▶ running · 12 s` in accent, `✓ exit 0` in good). */
const STATE_TEXT: Record<ToolCardModel["state"]["kind"], string> = {
  running: "text-accent",
  ok: "text-good",
  failed: "text-bad",
  skipped: "text-muted",
};

/** Glyph + word, mono uppercase -- the state alone, unchanged by this task (`statusTextFor`
 * below appends the honest `· exit N` / `· 2m21s` segments, when the card actually has them, to
 * this same label rather than replacing it). */
const STATE_LABEL: Record<ToolCardModel["state"]["kind"], string> = {
  running: "▶ running",
  ok: "✓ ok",
  failed: "✕ failed",
  skipped: "⊘ skipped",
};

/** The mockup's full status line -- glyph + word, then `· exit N` when the card's `exitCode` is
 * non-null, then `· <duration>` when its `durationMs` is non-null. Both are `null` while
 * `running` (no live-ticking clock; see `ToolCard.durationMs`'s own doc for why this stays
 * event-driven rather than reaching for `Date.now()`), and `exitCode` is `null` for every
 * outcome today (`projection/chat.ts`'s `exitCodeOf`), so in practice this renders as the plain
 * glyph while running and glyph-plus-duration once resolved -- never a fabricated segment. */
function statusTextFor(card: ToolCardModel): string {
  const exitPart = card.exitCode !== null ? ` · exit ${card.exitCode}` : "";
  const durationPart = card.durationMs !== null ? ` · ${formatDuration(card.durationMs)}` : "";
  return `${STATE_LABEL[card.state.kind]}${exitPart}${durationPart}`;
}

const NO_FLAGS: SanitizeFlags = { bidi: false, zeroWidth: false, control: false, nonAscii: false };

function mergeFlags(a: SanitizeFlags, b: SanitizeFlags): SanitizeFlags {
  return { bidi: a.bidi || b.bidi, zeroWidth: a.zeroWidth || b.zeroWidth, control: a.control || b.control, nonAscii: a.nonAscii || b.nonAscii };
}

/** Sanitizes every server-authored string on the card at once (`strict`), returning the merged
 * flags so the card renders at most one escape notice and one non-ASCII warning, never one per
 * field (S5, S7). */
function sanitizeAll(strings: readonly string[]): { readonly texts: readonly string[]; readonly flags: SanitizeFlags } {
  let flags = NO_FLAGS;
  const texts = strings.map((raw) => {
    const result = sanitize(raw, "strict");
    flags = mergeFlags(flags, result.flags);
    return result.text as string;
  });
  return { texts, flags };
}

export interface ToolCardProps {
  readonly card: ToolCardModel;
}

export function ToolCard({ card }: ToolCardProps): ReactElement {
  const { state } = card;
  const detail =
    state.kind === "ok" ? state.preview : state.kind === "failed" ? [state.message] : state.kind === "skipped" ? [state.message] : [];
  const { texts, flags } = sanitizeAll([card.name, card.summary, ...detail]);
  const [name, summary, ...detailTexts] = texts;
  const escapedNotice = escapedNoticeFor(flags);

  return (
    <div
      role="status"
      data-chat-kind="tool"
      data-tool-state={state.kind}
      data-tool-name={card.name}
      className={`flex flex-col gap-2.5 rounded-card border p-4 ${STATE_SURFACE[state.kind]}`}
    >
      <div className="flex items-center justify-between gap-3">
        <span className="font-label text-[12px] tracking-[0.09em] text-muted uppercase [font-feature-settings:'tnum']">
          {eyebrowFor(card.index, name ?? "")}
        </span>
        <span
          className={`font-label text-[11px] tracking-[0.05em] uppercase [font-feature-settings:'tnum'] ${STATE_TEXT[state.kind]}`}
        >
          {statusTextFor(card)}
        </span>
      </div>
      {card.summary.length > 0 ? (
        <div
          className="rounded-chip bg-surface-well px-3 py-2 font-label text-[13px] text-body"
          style={{ overflowWrap: "anywhere" }}
        >
          {card.name === "bash" ? (
            <span aria-hidden="true" className="text-muted">
              ${" "}
            </span>
          ) : null}
          {summary}
        </div>
      ) : null}
      {state.kind === "ok" && detailTexts.length > 0 ? (
        <pre
          className="overflow-x-auto rounded-chip bg-surface-well px-3 py-2 font-label text-xs leading-relaxed text-muted"
          style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}
        >
          {detailTexts.join("\n")}
        </pre>
      ) : state.kind === "failed" ? (
        <p className="text-[13px] text-bad">{detailTexts[0]}</p>
      ) : state.kind === "skipped" ? (
        <p className="text-[13px] text-muted">
          skipped ({state.reason}): {detailTexts[0]}
        </p>
      ) : null}
      {flags.nonAscii ? (
        <p role="note" data-sanitize-flag="non-ascii">
          {NON_ASCII_WARNING}
        </p>
      ) : null}
      {escapedNotice !== null ? (
        <p role="note" data-sanitize-flag="escaped">
          {escapedNotice}
        </p>
      ) : null}
    </div>
  );
}
