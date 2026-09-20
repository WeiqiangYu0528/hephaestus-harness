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
import type { ChildInfo, ToolCard as ToolCardModel } from "../runtime/store";
import { NON_ASCII_WARNING, escapedNoticeFor, sanitize } from "../runtime/store";
import type { SessionId } from "../wire/generated/SessionId";
import { eyebrowFor, formatDuration } from "./toolStats";

/** subagents.md §10.1 items 1-2's status-dot vocabulary, on the child row a `task` card grows
 * once it has seen its own `ChildSpawned` -- the state-is-tint grammar's dot form (this file's
 * own header doc), semantic tokens only (`ui/README.md`): `running` pulses `--heat` (the same
 * breathing-opacity idiom `Transcript.tsx`'s `compacting` row already uses -- no glow, no
 * gradient; the 2 s glow belongs to the seq rail's live tick alone), `completed` is `--good`, `failed` is `--bad`, and `aborted` -- "no in-flight
 * vocabulary beyond 'working'" is the ONE thing `ChildStatus` adds over `ChildOutcome`, but
 * `aborted` itself is honestly neither a success nor a failure -- gets the neutral `--muted`,
 * the same middle ground `skipped` already occupies in {@link STATE_SURFACE} above.
 *
 * `background` (concurrent-turns-plan.md Task 11, concurrent-turns.md §9.1 item 3) pulses the
 * SAME `--heat` as `running` -- a detached child is still genuinely working, the fact this dot
 * exists to show; only {@link CHILD_LABEL} below says the two apart in words. */
const CHILD_DOT: Record<ChildInfo["status"], string> = {
  running: "animate-pulse bg-heat",
  background: "animate-pulse bg-heat",
  completed: "bg-good",
  failed: "bg-bad",
  aborted: "bg-muted",
};

/** The child row's own quiet text control (concurrent-turns-plan.md Task 11, concurrent-turns.md
 * §9.1 item 3's own wording, verbatim): plain `"watch"` for every state except `background`,
 * which spells out the one fact this row exists to add over the blocking case -- the child is
 * running WITHOUT the parent's own turn waiting on it. `data-child-status` (below) still carries
 * the raw `ChildStatus` for the e2e contract; this is presentation text only, over the SAME
 * vocabulary. */
const CHILD_LABEL: Record<ChildInfo["status"], string> = {
  running: "watch",
  background: "running in background — watch",
  completed: "watch",
  failed: "watch",
  aborted: "watch",
};

/** subagents.md §10.1 items 1-2. `SHORT_ID_CHARS` -- `ui/Sidebar.tsx`'s own convention (a
 * session's id is never shown in full, and never with a "model" column beside it,
 * `Sidebar.tsx:20-26`'s own doc) -- kept as a bare literal here rather than an import: the two
 * files render the id in two different registers (a sidebar row vs. a card's own child line) and
 * neither depends on the other's choice of 8 staying fixed. */
const CHILD_SHORT_ID_CHARS = 8;

/** Card surface per state -- the state-is-tint grammar verbatim: tinted fill, full-strength
 * 1px border in the same hue. `skipped` is the one neutral: "did not run" is not a failure and
 * not a success, so it keeps the plain raised card. */
const STATE_SURFACE: Record<ToolCardModel["state"]["kind"], string> = {
  running: "border-heat bg-tint-heat",
  ok: "border-good bg-tint-good",
  failed: "border-bad bg-tint-bad",
  skipped: "border-rule bg-surface-card",
};

/** Right-side status text colour -- the same hue as the border, so the card reads as ONE state
 * from edge to label (mockups: `▶ running · 12 s` in accent, `✓ exit 0` in good). */
const STATE_TEXT: Record<ToolCardModel["state"]["kind"], string> = {
  running: "text-heat",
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
  /** subagents.md §10.1 item 3: the child row's "watch" control -- reuses whatever the session
   * sidebar already does to switch/subscribe (`ui/Sidebar.tsx`'s own `onSwitch`, both wired to
   * the identical `{ type: "switch_session", target }` `AppEvent` in `ui/App.tsx`), so this
   * component never constructs a `stream/subscribe` request itself (Global Constraint 17: no
   * component holds transport state). Optional so a card with no child never has to thread a
   * handler it will not call. */
  readonly onWatch?: (session: SessionId) => void;
}

export function ToolCard({ card, onWatch }: ToolCardProps): ReactElement {
  const { state } = card;
  const detail =
    state.kind === "ok" ? state.preview : state.kind === "failed" ? [state.message] : state.kind === "skipped" ? [state.message] : [];
  const { texts, flags } = sanitizeAll([card.name, card.summary, ...detail]);
  const [name, summary, ...detailTexts] = texts;
  // Task 12 (spec §7.3): the child row's `description` is server-authored (the `task` call's own
  // args, subagents.md §7.2) exactly like `name`/`summary`/`detail` above -- `strict`, sanitized
  // and merged into the SAME flags so the card still renders at most one escape notice and one
  // non-ASCII warning (S5's "not a wall" ruling), never folded into `detailTexts` itself (that
  // array feeds the `ok`/`failed`/`skipped` body directly by POSITION -- appending a fourth
  // string there would corrupt it).
  const childSanitized = card.child !== null ? sanitize(card.child.description, "strict") : null;
  const flagsWithChild = childSanitized !== null ? mergeFlags(flags, childSanitized.flags) : flags;
  const escapedNotice = escapedNoticeFor(flagsWithChild);

  return (
    <div
      role="status"
      data-chat-kind="tool"
      data-tool-state={state.kind}
      data-tool-name={card.name}
      className={`flex flex-col gap-2.5 rounded-card border p-4 ${STATE_SURFACE[state.kind]}`}
    >
      <div className="flex items-center justify-between gap-3">
        <span className="font-label text-[12px] tracking-[0.09em] text-muted uppercase tnum">
          {eyebrowFor(card.index, name ?? "")}
        </span>
        <span
          className={`font-label text-[11px] tracking-[0.05em] uppercase tnum ${STATE_TEXT[state.kind]}`}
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
      {flagsWithChild.nonAscii ? (
        <p role="note" data-sanitize-flag="non-ascii">
          {NON_ASCII_WARNING}
        </p>
      ) : null}
      {escapedNotice !== null ? (
        <p role="note" data-sanitize-flag="escaped">
          {escapedNotice}
        </p>
      ) : null}
      {/* subagents.md §10.1 items 1-3: the compact child line -- a status dot, the description,
          the child session id shortened, and a quiet "watch" text button carrying
          `data-child-status` (this task's own UI note, verbatim). Only ever present once
          `ChildSpawned` has attached (`card.child !== null`, `projection/chat.ts`'s own doc on
          why a `task` card starts with `child: null`). */}
      {card.child !== null
        ? (() => {
            // Narrowed once into a local, rather than re-narrowing `card.child` at each use below
            // -- `card.child` re-read inside the `onClick` closure would not stay narrowed to
            // non-null (TypeScript does not track that a captured property access cannot change
            // between the check and the callback firing).
            const child = card.child;
            return (
              <div data-tool-child className="flex items-center gap-2 border-t border-rule pt-2.5">
                <span aria-hidden="true" className={`inline-block h-1.5 w-1.5 shrink-0 rounded-full ${CHILD_DOT[child.status]}`} />
                <span className="min-w-0 flex-1 truncate font-label text-[12px] text-muted">
                  {childSanitized?.text || "delegated task"} · {child.session.slice(0, CHILD_SHORT_ID_CHARS)}
                </span>
                {onWatch !== undefined ? (
                  <button
                    type="button"
                    data-child-status={child.status}
                    onClick={() => onWatch(child.session)}
                    // Steel: switching the transcript to the child is structure ("where"), not
                    // activity -- and the global `:focus-visible` ring in `index.css` is what
                    // makes it keyboard-visible; nothing here suppresses an outline.
                    className="shrink-0 rounded-chip font-label text-[11px] text-steel underline-offset-2 hover:underline"
                  >
                    {CHILD_LABEL[child.status]}
                  </button>
                ) : null}
              </div>
            );
          })()
        : null}
    </div>
  );
}
