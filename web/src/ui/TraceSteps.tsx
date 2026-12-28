// The step list (observability-plan.md Task 4; observability.md §4.4, §4.5, §4.9): a
// chronological `role="list"` of `role="listitem"` rows, one per `TraceRow`, dispatched through a
// total record keyed by `TraceRow["kind"]` (Constraint 6 -- the record, no `kinds.ts` census).
// Row TEXT arrives already built and already sanitized from `TraceLog.rows()`
// (`projection/trace.ts`'s own ruling, §1.3); this file renders it and decides only the two
// things `traceRows.ts` does not already decide for it: which rows are currently VISIBLE
// (search, and the two collapse buttons) and where a per-step dot lands in the rail. The one field
// still built HERE rather than in `projection/trace.ts` is the compacted row's own strata
// sentence (`traceRows.ts`'s `compactedRowText`, unsanitized on arrival by
// `projection/trace.ts`'s own design) -- sanitized at THIS render site, mirroring
// `ui/Transcript.tsx`'s own `sanitize(causeText(item.cause), "strict").text` call.
import type { ReactElement } from "react";

import type { TraceRow, TraceTurn } from "../projection/trace";
import { decisionLabel, sanitize, turnNoteText } from "../runtime/store";
import type { Seq } from "../wire/generated/Seq";
import type { StepId } from "../wire/generated/StepId";
import type { TurnId } from "../wire/generated/TurnId";
import { assistantRowText, compactedRowText, originLabel, RAIL_GLYPH, rowFillClass, sentenceCase, toolRowFields } from "./traceRows";
import type { RailGlyph } from "./traceRows";
import { formatDuration } from "./toolStats";

// ---------------------------------------------------------------------------------------
// Visibility -- search (§4.5) and the two collapse buttons (§4.2), composed before the rail ever
// sees a row. Not exported: this is TraceSteps' own internal decision over ROW GROUPING, distinct
// from `traceRows.ts`'s per-row presentation decisions (this file's own header).
// ---------------------------------------------------------------------------------------

function matchesSearch(row: TraceRow, matchedSeqs: ReadonlySet<Seq> | null | undefined): boolean {
  return matchedSeqs == null || matchedSeqs.has(row.seq);
}

/** §4.2's "Calls" chip: "Collapse/expand the tool rows nested under each assistant row that has
 * any." Every `tool` row in this projection is exactly that -- a call an `AssistantMessage`
 * declared -- so collapsing simply omits `tool` rows from the visible list; nothing else in
 * `traceRows.ts`/`projection/trace.ts` currently threads a nesting relationship a collapsed
 * summary badge could count, so the omission is what "collapse" means here rather than a summary
 * count on the assistant row above it. Recorded rather than silently assumed: a future
 * enhancement that adds the count needs a real field to read, not a guess at render time. */
function passesCallsFilter(row: TraceRow, callsCollapsed: boolean): boolean {
  return !(callsCollapsed && row.kind === "tool");
}

type DisplayItem =
  | { readonly kind: "step-dot"; readonly step: StepId }
  | { readonly kind: "row"; readonly row: TraceRow }
  | { readonly kind: "turn-summary"; readonly turn: TurnId; readonly rowCount: number; readonly durationMs: number | null; readonly key: Seq };

/** Every row carrying a `turn` field, or `null` for the one kind that does not (`compacted` --
 * `TraceRow`'s own doc: a compaction spans a RANGE, not one turn). */
function turnOf(row: TraceRow): TurnId | null {
  return "turn" in row ? row.turn : null;
}

/** §4.2's "Turns" chip: "Collapse/expand every turn that holds more than one row, into a
 * one-line summary carrying the turn's own `TurnTotal` duration and step count" -- adapted to
 * "row count" here (this projection's own list has no separate step-count field per turn
 * independent of counting rows; `TraceStep.step.turn` could supply one, but `steps` is not
 * threaded into this grouping pass, keeping it a single walk over `rows` alone). A turn with only
 * ONE row (a single `turn_end` and nothing else, an aborted turn with no steps) is never
 * collapsed -- there is nothing to summarize away. */
function groupByTurn(rows: readonly TraceRow[], turns: readonly TraceTurn[], turnsCollapsed: boolean): readonly DisplayItem[] {
  if (!turnsCollapsed) {
    return rows.map((row) => ({ kind: "row", row }));
  }
  const durationByTurn = new Map<TurnId, number | null>();
  for (const t of turns) {
    durationByTurn.set(t.turn, t.durationMs);
  }
  const items: DisplayItem[] = [];
  let i = 0;
  while (i < rows.length) {
    const row = rows[i];
    if (row === undefined) {
      break;
    }
    const thisTurn = turnOf(row);
    if (thisTurn === null) {
      items.push({ kind: "row", row });
      i++;
      continue;
    }
    let j = i;
    let count = 0;
    while (j < rows.length) {
      const candidate = rows[j];
      if (candidate === undefined || turnOf(candidate) !== thisTurn) {
        break;
      }
      count++;
      j++;
    }
    if (count > 1) {
      items.push({ kind: "turn-summary", turn: thisTurn, rowCount: count, durationMs: durationByTurn.get(thisTurn) ?? null, key: row.seq });
    } else {
      items.push({ kind: "row", row });
    }
    i = j;
  }
  return items;
}

/** One dot per step (§4.4: "the left rail is one continuous `--rule` hairline with a per-step
 * dot in the gutter"), inserted immediately before the first VISIBLE row of that step -- a step
 * every one of whose rows search/collapse hid gets no dot, which is correct: there is nothing on
 * screen to mark. */
function withStepDots(items: readonly DisplayItem[]): readonly DisplayItem[] {
  const out: DisplayItem[] = [];
  let lastStepKey: string | null = null;
  for (const item of items) {
    if (item.kind === "row" && "step" in item.row) {
      const key = `${item.row.step.turn}:${item.row.step.step}`;
      if (key !== lastStepKey) {
        out.push({ kind: "step-dot", step: item.row.step });
        lastStepKey = key;
      }
    }
    out.push(item);
  }
  return out;
}

// ---------------------------------------------------------------------------------------
// The rail glyph's markup -- muted tick shapes (hollow ring / solid dot / dashed for a
// compaction / no tick at all for turn_end), the vocabulary the transcript's seq rail used before
// it left the transcript (docs/plans/ui-mac-native-plan.md D8). Structure is greyscale, so every
// one of them is `text-muted`'s colour.
// ---------------------------------------------------------------------------------------

function RailTick({ glyph }: { readonly glyph: RailGlyph }): ReactElement | null {
  if (glyph === "none") {
    return null;
  }
  const shape =
    glyph === "hollow"
      ? "border border-muted bg-surface-page"
      : glyph === "dashed"
        ? "border border-dashed border-muted bg-surface-page"
        : "bg-muted";
  // `top-[9px]`: the 6px tick centred on a row's first line (4px of padding, then a 16px line --
  // `ROW_SHELL` below).
  return <span aria-hidden="true" className={`absolute top-[9px] left-[7px] h-1.5 w-1.5 rounded-[1px] ${shape}`} />;
}

// ---------------------------------------------------------------------------------------
// The row dispatch table -- total over `TraceRow["kind"]` (Constraint 6).
// ---------------------------------------------------------------------------------------

/** What every row shares: baseline-aligned cells, 4px above and below a 16px line (so a row is
 * 24px tall -- `RailTick`'s `top` is placed against that). The caller's wrapper owns the rail's
 * gutter, so a row carries no left padding of its own. */
const ROW_SHELL = "flex items-baseline gap-2 py-1 leading-4";
/** A 12px row: the message text, the tool call, the compaction sentence. */
const ROW_TEXT = `${ROW_SHELL} text-[12px]`;
/** Muted turn endings and routine provider diagnostics. */
const ROW_NOTE = `${ROW_SHELL} text-[11px] text-muted`;

type RowRenderers = { readonly [K in TraceRow["kind"]]: (row: Extract<TraceRow, { kind: K }>) => ReactElement };

const ROW_RENDERERS: RowRenderers = {
  recovery: (row) => (
    <div role="listitem" data-trace-row="recovery" data-seq={row.seq} className={ROW_NOTE}>
      <span className="shrink-0">Recovery</span>
      <span className="min-w-0 [overflow-wrap:anywhere]">{row.detail}</span>
    </div>
  ),
  compatibility: (row) => (
    <div role="listitem" data-trace-row="compatibility" data-seq={row.seq} className={ROW_NOTE}>
      <span className="shrink-0">Provider compatibility</span>
      <span className="min-w-0 [overflow-wrap:anywhere]">{row.detail}</span>
    </div>
  ),
  input: (row) => (
    <div role="listitem" data-trace-row="input" data-seq={row.seq} className={ROW_TEXT}>
      <span className="text-[11px] text-muted">{originLabel(row.origin)}</span>
      {row.setup ? (
        <details className="min-w-0 flex-1" data-trace-setup="">
          <summary className="cursor-pointer">{row.setup.label}</summary>
          <pre className="mt-1 whitespace-pre-wrap font-mono [overflow-wrap:anywhere]">{row.setup.body}</pre>
        </details>
      ) : <span className="min-w-0 flex-1 truncate text-body">{row.text}</span>}
    </div>
  ),
  assistant: (row) => (
    <div role="listitem" data-trace-row="assistant" data-seq={row.seq} className={ROW_TEXT}>
      <span className="text-[11px] text-muted">Assistant</span>
      <span className="min-w-0 flex-1 truncate text-body">{assistantRowText(row)}</span>
    </div>
  ),
  tool: (row) => {
    const fields = toolRowFields(row);
    const isBad = row.failed || row.skipped;
    return (
      <div role="listitem" data-trace-row="tool" data-seq={row.seq} data-tool-state={row.waitingApproval ? "waiting" : row.skipped ? "skipped" : row.failed ? "failed" : row.resultPreview === null ? "running" : "ok"} className={ROW_TEXT}>
        {/* The tool's own name, as the log spelled it: an identifier, so it stays lowercase and
            monospaced rather than being sentence-cased into a word it is not. */}
        <span className={`rounded-[5px] bg-surface-field px-1.5 font-mono text-[11px] ${isBad ? "text-danger" : "text-muted"}`}>{fields.name}</span>
        <span className="min-w-0 flex-1 truncate text-muted">
          {fields.args}
          <span aria-hidden="true"> → </span>
          <span className={isBad ? "text-danger" : "text-body"}>{row.waitingApproval ? "Waiting for approval" : fields.result}</span>
        </span>
        <details className="max-w-[30%] text-[11px] text-muted" data-trace-call="">
          <summary className="cursor-pointer">Call details</summary>
          <code className="[overflow-wrap:anywhere]">{sanitize(row.call, "strict").text}</code>
          {row.approvalId !== undefined ? <div>Approval {row.approvalId}</div> : null}
          {row.decision ? <div>{decisionLabel(row.decision)}</div> : null}
        </details>
        {row.approvalMs != null ? <span className="tnum shrink-0 text-[11px] text-muted">approval {formatDuration(row.approvalMs)}</span> : null}
        {row.durationMs !== null && !row.skipped ? <span className="tnum shrink-0 text-[11px] text-muted">run {formatDuration(row.durationMs)}</span> : null}
      </div>
    );
  },
  compacted: (row) => {
    const { text } = sanitize(compactedRowText(row.cause), "strict");
    return (
      <div role="listitem" data-trace-row="compacted" data-seq={row.seq} className={`${ROW_TEXT} text-muted italic`}>
        Context compacted — {text}
      </div>
    );
  },
  turn_end: (row) => (
    <div role="listitem" data-trace-row="turn_end" data-seq={row.seq} className={ROW_NOTE}>
      <span className="min-w-0 flex-1">{sentenceCase(turnNoteText(row.reason))}</span>
      {row.durationMs !== null ? <span className="tnum shrink-0">{formatDuration(row.durationMs)}</span> : null}
    </div>
  ),
};

// ---------------------------------------------------------------------------------------
// The component
// ---------------------------------------------------------------------------------------

export interface TraceStepsProps {
  readonly rows: readonly TraceRow[];
  readonly turns: readonly TraceTurn[];
  /** `null`/`undefined`: no active search. A non-null, possibly empty set: the search's own
   * matches (§4.5). */
  readonly matchedSeqs?: ReadonlySet<Seq> | null;
  readonly selectedSeq?: Seq | null;
  readonly turnsCollapsed?: boolean;
  readonly callsCollapsed?: boolean;
  readonly onSelectRow?: (seq: Seq) => void;
  readonly onSelectStep?: (step: StepId) => void;
}

export function TraceSteps({
  rows,
  turns,
  matchedSeqs = null,
  selectedSeq = null,
  turnsCollapsed = false,
  callsCollapsed = false,
  onSelectRow,
  onSelectStep,
}: TraceStepsProps): ReactElement {
  const searching = matchedSeqs !== null;
  const visible = rows.filter((row) => matchesSearch(row, matchedSeqs) && passesCallsFilter(row, callsCollapsed));

  if (searching && visible.length === 0) {
    return (
      <div role="list" aria-label="trace steps" className="py-4 pl-6 text-[12px] text-muted">
        no step matches · search covers step metadata, tool names, arguments and results — not message text
      </div>
    );
  }

  const items = withStepDots(groupByTurn(visible, turns, turnsCollapsed));

  return (
    <div role="list" aria-label="trace steps" className="flex flex-col">
      {items.map((item) => {
        if (item.kind === "step-dot") {
          const label = `step ${item.step.step} of turn ${item.step.turn + 1}`;
          return (
            <div key={`dot-${item.step.turn}-${item.step.step}`} role="presentation" className="relative h-0 pl-6">
              <span aria-hidden="true" className="absolute top-0 bottom-0 left-[10px] w-px bg-rule" />
              <button
                type="button"
                aria-hidden="true"
                tabIndex={-1}
                title={label}
                onClick={onSelectStep !== undefined ? () => onSelectStep(item.step) : undefined}
                className="absolute top-[-3px] left-[6px] h-2 w-2 rounded-full border border-muted bg-surface-page"
              />
            </div>
          );
        }
        if (item.kind === "turn-summary") {
          return (
            <div key={`turn-${item.turn}`} role="listitem" data-trace-row="turn_summary" data-seq={item.key} className="relative pb-1 pl-6">
              <span aria-hidden="true" className="absolute top-0 bottom-0 left-[10px] w-px bg-rule" />
              <div className="tnum flex items-baseline gap-2 rounded-[6px] bg-surface-field px-2 py-1 text-[11px] leading-4 text-muted">
                <span className="min-w-0 flex-1">
                  Turn {item.turn + 1} · {item.rowCount} rows
                </span>
                {item.durationMs !== null ? <span className="shrink-0">{formatDuration(item.durationMs)}</span> : null}
              </div>
            </div>
          );
        }
        const row = item.row;
        const render = ROW_RENDERERS[row.kind] as (r: TraceRow) => ReactElement;
        const glyph = RAIL_GLYPH[row.kind];
        const rowFill = rowFillClass(selectedSeq === row.seq, onSelectRow !== undefined);
        return (
          <div
            key={row.seq}
            role="presentation"
            data-seq={row.seq}
            onClick={onSelectRow !== undefined ? () => onSelectRow(row.seq) : undefined}
            className={`relative rounded-[6px] pl-6 ${onSelectRow !== undefined ? "cursor-pointer" : ""} ${rowFill}`}
          >
            <span aria-hidden="true" className={`absolute top-0 bottom-0 left-[10px] ${glyph === "dashed" ? "w-0 border-l border-dashed border-rule-strong" : "w-px bg-rule"}`} />
            <RailTick glyph={glyph} />
            {render(row)}
          </div>
        );
      })}
    </div>
  );
}
