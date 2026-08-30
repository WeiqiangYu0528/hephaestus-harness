// One tool-call card (spec §5 (v2)): `…` while running, resolved in place once its
// `ToolResult` lands. Pure presentation over `projection/chat.ts`'s `ToolCard` -- no wire types,
// no IO (Global Constraint 17: components never decode a frame or hold transcript state of
// their own).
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

const MARK: Record<ToolCardModel["state"]["kind"], string> = {
  running: "⠋",
  ok: "✓",
  failed: "✗",
  skipped: "⊘",
};

/** Card border/mark colour per tool-call state -- a DIFFERENT, narrower vocabulary than the five
 * ruled session-status colours (hard pin: this is "did this one call succeed," not "how is the
 * session doing"), so it is free to use `--color-quench` (the one affirmative hue, reserved for
 * exactly this "a tool finished cleanly" moment) rather than borrowing a ruled name. `running`
 * gets no border colour of its own -- the ember mark IS its signal (see `index.css`'s own doc on
 * `.ember-dot`). */
const STATE_BORDER: Record<ToolCardModel["state"]["kind"], string> = {
  running: "border-forge-600",
  ok: "border-quench/50",
  failed: "border-status-red/50",
  skipped: "border-forge-600",
};

const STATE_MARK_COLOR: Record<ToolCardModel["state"]["kind"], string> = {
  running: "text-ember",
  ok: "text-quench",
  failed: "text-status-red",
  skipped: "text-forge-500",
};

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
      className={`rounded-sm border bg-forge-800 px-3 py-2 text-sm ${STATE_BORDER[state.kind]}`}
    >
      {state.kind === "running" ? (
        <span aria-hidden="true" className="ember-dot mr-1.5" />
      ) : (
        <span aria-hidden="true" className={`mr-1 font-mono ${STATE_MARK_COLOR[state.kind]}`}>
          {MARK[state.kind]}
        </span>
      )}
      <strong className="font-mono text-forge-100">{name}</strong>
      {card.summary.length > 0 ? <span className="text-forge-400"> : {summary}</span> : null}
      {state.kind === "ok" ? (
        <pre className="forge-scroll mt-1.5 rounded-sm bg-forge-900 p-2 font-mono text-xs text-forge-300" style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
          {detailTexts.join("\n")}
        </pre>
      ) : state.kind === "failed" ? (
        <p className="mt-1 text-status-red">{detailTexts[0]}</p>
      ) : state.kind === "skipped" ? (
        <p className="mt-1 text-forge-500">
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
