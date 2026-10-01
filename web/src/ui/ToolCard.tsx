// One tool-call card (spec §5 (v2)): a spinner while the call runs, resolved in place once its
// `ToolResult` lands. Pure presentation over `projection/chat.ts`'s `ToolCard` -- no wire types,
// no IO (Global Constraint 17: components never decode a frame or hold transcript state of their
// own), and no hooks, so `ToolCard.test.ts` calls it as a plain function and walks the element it
// returns (Global Constraint 13: no DOM at layer 1).
//
// Where it sits (docs/plans/ui-mac-native-plan.md D6): `ui/Transcript.tsx` collapses a run of
// consecutive tool calls into one work row, and THIS card is what that row reveals -- always
// mounted, hidden with the `hidden` attribute while the row is closed, so `data-chat-kind`,
// `data-tool-name` and `data-tool-state` are in the DOM either way. There is no numbered header:
// the card opens with the tool's name in mono, and a status -- a check and the duration, a
// warning, or a spinner. The command and its output sit in `--surface-well` code blocks. A `task`
// (subagent) card never goes in a group and has its own compact shape, further down.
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
import { ICON_STROKE, IconAgents, IconCheck, IconChevronRight, IconSpinner, IconWarning } from "./icons";
import { formatDuration } from "./toolStats";
import { isTaskCard } from "./workGroups";

/** The size of an icon set beside this card's 12px text. PROVENANCE: chosen, not measured -- two
 * pixels under `icons.ts`'s 16px default, so a status icon reads as part of the line rather than
 * as a button. */
const INLINE_ICON_SIZE = 14;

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

/** The compact task card's status word per child status. `background` has none: its button
 * already says "running in background", and the same words twice on one line read as a stutter. */
const CHILD_STATUS_TEXT: Record<ChildInfo["status"], string> = {
  running: "running",
  background: "",
  completed: "completed",
  failed: "failed",
  aborted: "aborted",
};

/** The colour of that word: `--live` for a child still working, `--danger` for a failed one,
 * quiet greys for the settled ones (structure is greyscale; a finished child is not news). */
const CHILD_STATUS_TONE: Record<ChildInfo["status"], string> = {
  running: "text-live",
  background: "text-live",
  completed: "text-faint",
  failed: "text-danger",
  aborted: "text-muted",
};

/** The compact task card's status word while no child has attached (before `ChildSpawned`, or
 * for good when the spawn was refused): the call's own state. */
const TASK_STATE_TEXT: Record<ToolCardModel["state"]["kind"], string> = {
  running: "starting",
  ok: "done",
  failed: "failed",
  skipped: "skipped",
};

/** subagents.md §10.1 items 1-2. `SHORT_ID_CHARS` -- `ui/Sidebar.tsx`'s own convention (a
 * session's id is never shown in full, and never with a "model" column beside it,
 * `Sidebar.tsx:20-26`'s own doc) -- kept as a bare literal here rather than an import: the two
 * files render the id in two different registers (a sidebar row vs. a card's own child line) and
 * neither depends on the other's choice of 8 staying fixed. */
const CHILD_SHORT_ID_CHARS = 8;

/** The state as a word, for a screen reader: the header shows an icon, and an icon has no name. */
const STATE_WORD: Record<ToolCardModel["state"]["kind"], string> = {
  running: "running",
  ok: "ok",
  failed: "failed",
  skipped: "skipped",
};

/** A command or output block: the one code surface this card draws, always monospace. */
const CODE_BLOCK = "rounded-[8px] bg-surface-well px-2.5 py-2 font-mono text-[12px]";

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

/** The header's right-hand status: what state the call is in, and -- once it has resolved -- how
 * long it took. A spinner while `running`, a check when `ok`, a warning when `failed`; a
 * `skipped` call (it never ran) has no icon, and says why in the body. The state is also a
 * visually hidden word, since the icon alone names nothing. `exitCode` and `durationMs` are real
 * projection fields that are `null` when the wire does not carry them (`ToolCard.exitCode`'s own
 * doc: always `null` today), and a `null` renders nothing -- never a fabricated `0`. */
function statusOf(card: ToolCardModel): ReactElement {
  const { state } = card;
  const figures = [card.exitCode !== null ? `exit ${card.exitCode}` : null, card.durationMs !== null ? formatDuration(card.durationMs) : null]
    .filter((figure): figure is string => figure !== null)
    .join(" · ");
  return (
    <span className="flex shrink-0 items-center gap-1.5 text-muted tnum">
      {state.kind === "running" ? (
        <IconSpinner size={INLINE_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="text-live motion-safe:animate-spin" />
      ) : state.kind === "ok" ? (
        <IconCheck size={INLINE_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="text-good" />
      ) : state.kind === "failed" ? (
        <IconWarning size={INLINE_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="text-danger" />
      ) : null}
      <span className="sr-only">{STATE_WORD[state.kind]}</span>
      {figures.length > 0 && (state.kind === "ok" || state.kind === "failed") ? <span>{figures}</span> : null}
    </span>
  );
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
  const child = card.child;
  const childSanitized = child !== null ? sanitize(child.description, "strict") : null;
  const flagsWithChild = childSanitized !== null ? mergeFlags(flags, childSanitized.flags) : flags;
  const escapedNotice = escapedNoticeFor(flagsWithChild);

  const notes = (
    <>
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
    </>
  );

  // A `failed` or `skipped` call says so in words, whatever shape the card has. The `ok` output
  // differs: an ordinary card shows its preview lines, and a `task` card folds them into a
  // `<details>` (below) -- a child's whole result under a one-line row is more than the transcript
  // needs open, and a native `<details>` keeps the card hook-free.
  const outcomeLine =
    state.kind === "failed" ? (
      <p className="text-danger">{detailTexts[0]}</p>
    ) : state.kind === "skipped" ? (
      <p className="text-muted">
        skipped ({state.reason}): {detailTexts[0]}
      </p>
    ) : null;
  const output = state.kind === "ok" && detailTexts.length > 0 ? detailTexts.join("\n") : null;

  if (isTaskCard(card)) {
    // subagents.md §10.1 items 1-3, in the compact card shape: the robot icon, the description
    // (the child's own once `ChildSpawned` attached one; the call's args summary until then), the
    // child session id shortened, a status word, and a quiet "watch" text button carrying
    // `data-child-status` (this task's own UI note, verbatim). `data-tool-child` marks the row
    // only once `ChildSpawned` has attached (`card.child !== null`, `projection/chat.ts`'s own doc
    // on why a `task` card starts with `child: null`).
    const description = (child !== null ? childSanitized?.text : summary) || "delegated task";
    const statusText = child !== null ? CHILD_STATUS_TEXT[child.status] : TASK_STATE_TEXT[state.kind];
    const statusTone = child !== null ? CHILD_STATUS_TONE[child.status] : "text-muted";
    const rowContent = (
      <>
        <IconAgents size={INLINE_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-muted" />
        <span className="min-w-0 flex-1 truncate text-[13px] text-body">
          {description}
          {child !== null ? <span className="text-faint"> · {child.session.slice(0, CHILD_SHORT_ID_CHARS)}</span> : null}
        </span>
        {statusText.length > 0 ? <span className={`shrink-0 text-[11px] ${statusTone}`}>{statusText}</span> : null}
        {child !== null && onWatch !== undefined ? (
          <button
            type="button"
            data-child-status={child.status}
            onClick={() => onWatch(child.session)}
            // Switching the transcript to the child is navigation, so it takes the link colour;
            // the global `:focus-visible` ring in `index.css` is what makes it keyboard-visible,
            // and nothing here suppresses an outline.
            className="shrink-0 rounded-chip text-[11px] text-link underline-offset-2 hover:underline"
          >
            {CHILD_LABEL[child.status]}
          </button>
        ) : null}
      </>
    );
    return (
      <div
        role="status"
        data-chat-kind="tool"
        data-tool-state={state.kind}
        data-tool-name={card.name}
        className="flex flex-col gap-1.5 rounded-card border border-rule px-3 py-2 text-[12px]"
      >
        {child !== null ? (
          <div data-tool-child className="flex items-center gap-2">
            {rowContent}
          </div>
        ) : (
          <div className="flex items-center gap-2">{rowContent}</div>
        )}
        {outcomeLine}
        {output !== null ? (
          <details className="group/result">
            <summary className="flex cursor-pointer list-none items-center gap-1 text-[11px] text-muted [&::-webkit-details-marker]:hidden">
              <IconChevronRight size={12} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 transition-transform group-open/result:rotate-90" />
              result
            </summary>
            <pre
              className={`mt-1.5 overflow-x-auto leading-relaxed text-muted ${CODE_BLOCK}`}
              style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}
            >
              {output}
            </pre>
          </details>
        ) : null}
        {notes}
      </div>
    );
  }

  return (
    <div
      role="status"
      data-chat-kind="tool"
      data-tool-state={state.kind}
      data-tool-name={card.name}
      className="flex flex-col gap-2 rounded-card bg-surface-card px-3 py-2 text-[12px]"
    >
      <div className="flex items-center justify-between gap-3">
        <span className="min-w-0 truncate font-mono text-muted">{name}</span>
        {statusOf(card)}
      </div>
      {card.summary.length > 0 ? (
        <div className={`text-body ${CODE_BLOCK}`} style={{ overflowWrap: "anywhere" }}>
          {card.name === "bash" ? (
            <span aria-hidden="true" className="text-muted">
              {"$ "}
            </span>
          ) : null}
          {summary}
        </div>
      ) : null}
      {output !== null ? (
        <pre
          className={`overflow-x-auto leading-relaxed text-muted ${CODE_BLOCK}`}
          style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}
        >
          {output}
        </pre>
      ) : (
        outcomeLine
      )}
      {notes}
    </div>
  );
}
