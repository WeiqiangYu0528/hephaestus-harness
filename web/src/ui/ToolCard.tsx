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
// names, tool arguments, ... tool-output previews". Flags are merged once per card, including
// content hidden behind a disclosure. Client-authored labels never contribute flags.
import { useLayoutEffect, useRef, useState, type ReactElement } from "react";

import type { ChildInfo, ToolCard as ToolCardModel } from "../runtime/store";
import { decisionLabel, escapedNoticeFor, mergeSanitizeFlags, processText, sanitize, truncateSummary } from "../runtime/store";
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

/** subagents.md §10.1 items 1-2. `SHORT_ID_CHARS` -- `ui/sessionCard.ts`'s own convention (a
 * session's id is never shown in full, and never with a "model" column beside it, that
 * constant's own doc) -- kept as a bare literal here rather than an import: the two files render
 * the id in two different registers (a sidebar card vs. a card's own child line) and neither
 * depends on the other's choice of 8 staying fixed. */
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

/** Keep the full log out of the DOM until requested. Expanding never runs
 * a command or fetches output from an edited workspace. */
function ExpandableOutput({ preview, more }: {
  readonly preview: string;
  readonly more: NonNullable<ToolCardModel["moreOutput"]>;
}): ReactElement {
  const [open, setOpen] = useState(false);
  const output = useRef<HTMLPreElement>(null);
  useLayoutEffect(() => {
    // A test runner normally prints the verdict last. Keep earlier lines scrollable.
    const node = output.current;
    if (node) node.scrollTop = open ? node.scrollHeight : 0;
  }, [open]);
  return (
    <div className={CODE_BLOCK}>
      <pre ref={output} data-tool-output className="max-h-[40vh] overflow-auto whitespace-pre-wrap leading-relaxed text-muted [overflow-wrap:anywhere]">
        {open ? `${preview}\n${more.text}` : preview}
      </pre>
      <button type="button" aria-expanded={open} data-output-toggle
        onClick={() => setOpen((value) => !value)}
        className="mt-1.5 flex items-center gap-1 rounded text-[11px] text-link hover:underline">
        <IconChevronRight size={12} aria-hidden="true" className={open ? "rotate-90" : ""} />
        {open ? "Show less" : `Show all ${more.total} lines`}
      </button>
    </div>
  );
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

/** A successful tool response alone says nothing about a shell's exit. */
function statusOf(card: ToolCardModel): ReactElement {
  const { state, durationMs, approvalMs, process } = card;
  if (card.waitingApproval) {
    return <span className="text-muted">Waiting for approval</span>;
  }
  if (state.kind === "skipped") {
    const outcome = {
      // The policy gate and pre-tool hooks also emit "denied". Only
      // attribute a refusal to the reviewer if a decision was recorded.
      denied: card.approval === "deny" ? "Declined"
        : card.approval === "cancelled" ? "Interrupted"
        : card.approval === "timed_out" ? "Approval timed out" : "Blocked",
      aborted: "Interrupted", steered_away: "Interrupted",
      approval_timeout: "Approval timed out", truncated_batch: "Unavailable",
    }[state.reason];
    return <span data-action-outcome={state.reason} className="text-muted">
      {outcome}{card.decidedElsewhere && card.approval === "deny" ? " · decided elsewhere" : ""}
    </span>;
  }
  if (state.kind === "ok" && state.partialSearch) {
    return <span className="text-muted">Partial search · some paths were unreadable</span>;
  }
  const unknown = state.kind === "ok" && card.name === "bash" && card.exitCode === null;
  const failed = state.kind === "failed" || (card.exitCode !== null && card.exitCode !== 0);
  const figures = [
    card.approval ? `${decisionLabel(card.approval)}${card.decidedElsewhere ? " elsewhere" : ""}` : null,
    process ? processText(process) : card.exitCode !== null ? `Exit ${card.exitCode}` : unknown ? "Status unavailable" : null,
    durationMs !== null ? `${formatDuration(durationMs)} run` : null,
    approvalMs != null ? `${formatDuration(approvalMs)} approval` : null,
  ].filter(Boolean).join(" · ");
  return (
    <span className="flex flex-wrap items-center justify-end gap-1.5 text-muted tnum">
      {state.kind === "running" ? (
        <IconSpinner size={INLINE_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="text-live motion-safe:animate-spin" />
      ) : failed ? (
        <IconWarning size={INLINE_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="text-danger" />
      ) : state.kind === "ok" && !unknown ? (
        <IconCheck size={INLINE_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="text-good" />
      ) : null}
      {!unknown ? <span className="sr-only">{failed ? "failed" : STATE_WORD[state.kind]}</span> : null}
      {figures.length > 0 ? <span className={failed ? "text-danger" : undefined}>{figures}</span> : null}
    </span>
  );
}

export function ToolCard({ card, onWatch }: ToolCardProps): ReactElement {
  const { state } = card;
  const detail = state.kind === "ok" ? state.preview : state.kind === "running" ? [] : [state.message];
  const toolName = sanitize(card.name, "strict");
  const argument = sanitize(card.summary, "strict");
  const name = toolName.text;
  const summary = argument.text;
  const details = detail.map((text) => sanitize(text, "strict"));
  const detailTexts = details.map(({ text }) => text);
  const child = card.child;
  const childSanitized = child !== null ? sanitize(child.description, "strict") : null;
  const flagsWithChild = mergeSanitizeFlags([
    toolName.flags, card.summaryFlags ?? argument.flags,
    ...details.map(({ flags }) => flags),
    ...(card.moreOutput ? [card.moreOutput.flags] : []),
    ...(childSanitized ? [childSanitized.flags] : []),
  ]);
  const escapedNotice = escapedNoticeFor(flagsWithChild);

  const notes = (
    <>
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
      <details className="text-muted">
        <summary className="w-fit cursor-pointer hover:text-body">Reason</summary>
        <p className="mt-1 whitespace-pre-wrap [overflow-wrap:anywhere]">{detailTexts[0] || state.reason}</p>
      </details>
    ) : null;
  const output = state.kind === "ok" && detailTexts.length > 0 ? detailTexts.join("\n")
    : state.kind === "failed" && (card.process || card.moreOutput) ? detailTexts[0] ?? null : null;

  if (isTaskCard(card)) {
    // subagents.md §10.1 items 1-3, in the compact card shape: the robot icon, the description
    // (the child's own once `ChildSpawned` attached one; the call's args summary until then), the
    // child session id shortened, a status word, and a quiet "watch" text button carrying
    // `data-child-status` (this task's own UI note, verbatim). `data-tool-child` marks the row
    // only once `ChildSpawned` has attached (`card.child !== null`, `projection/chat.ts`'s own doc
    // on why a `task` card starts with `child: null`).
    const description = (childSanitized ? truncateSummary(childSanitized.text) : summary) || "delegated task";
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
              {card.moreOutput ? `${output}\n${card.moreOutput.text}` : output}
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
      data-tool-state={card.waitingApproval ? "waiting" : state.kind}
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
      {output !== null && card.moreOutput ? (
        <ExpandableOutput preview={output} more={card.moreOutput} />
      ) : output !== null ? (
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
