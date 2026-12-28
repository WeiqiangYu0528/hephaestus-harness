// Composes the Trace view's four pieces (observability-plan.md Task 4; observability.md §4.1-§4.7):
// the timeline strip, the toolbar (a three-button segmented control and the search field), the
// step list, and the footer stats strip, plus the `Session log` export button. Props-in/
// callbacks-out (Task 6's own text: "so `TracePane` stays props-in/callbacks-out and holds no
// store") -- `traceLog` arrives as a `TraceLog` VALUE through props (constructed and mutated by
// `runtime/reducer.ts`, Task 5, not by this file), typed via a `projection/trace` TYPE import only
// (Constraint 14's table). Calling a few read methods on an object received through props is not
// "this file importing a `projection/` value" any more than any other component reading a prop's
// own fields is.
//
// Local UI state ONLY (search text, the two collapse buttons, which span/row is selected) -- no
// store, no socket, no transport (Global Constraint 17). The one exception, Duration's own
// persisted choice, follows `ui/theme.ts:77-98`'s exact shape (observability.md §4.2's own
// citation): a narrow storage interface defaulting to `window.localStorage`, `try/catch` on the
// read AND the write, falling back to the default on anything that throws. Nothing mechanical
// enforces this (`FORBIDDEN_OUTSIDE_RUNTIME` does not list `localStorage`,
// observability-plan.md Global Constraint 3) -- followed by name, not by a check.
//
// Layout (docs/plans/ui-mac-native-plan.md): every section sits in the transcript's own centred
// column -- `mx-auto w-full max-w-[800px] px-[26px]` -- so switching between the two views does
// not move the text. The hairlines between sections run the full width of the pane; the column is
// inside them. The strip, the toolbar and the footer stay pinned; only the step list scrolls.
import { type ChangeEvent, type ReactElement, useState } from "react";

import type { TraceAxis, TraceLog } from "../projection/trace";
import type { Seq } from "../wire/generated/Seq";
import { RequestInspector, type InspectorControl } from "./RequestInspector";
import { TraceSteps } from "./TraceSteps";
import { TraceStats as TraceStatsPanel } from "./TraceStats";
import type { TraceTokenTotals } from "./traceFormat";
import { TraceTimeline } from "./TraceTimeline";

const AXIS_STORAGE_KEY = "hephaestus.trace.axis";

/** The transcript's column (docs/plans/ui-mac-native-plan.md: "max 800px, centred, 26px side
 * padding"). `TraceStats.tsx` spells the same classes for its own footer; keep the two in step. */
const COLUMN = "mx-auto w-full max-w-[800px] px-[26px]";

/** The minimal storage surface this file needs -- `Window.localStorage` satisfies it
 * structurally; a caller could hand a plain in-memory fake to {@link loadTraceAxis}/
 * {@link saveTraceAxis} directly (`ui/theme.ts`'s own `ThemeStorage`, ported). */
export interface TraceAxisStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function realLocalStorage(): TraceAxisStorage {
  return window.localStorage;
}

/** Pure: an unrecognized or missing stored value means the DEFAULT axis, `"time"` (§4.2: Duration
 * defaults ON, i.e. the timed axis, because every Hephaestus event carries `at` -- unlike
 * deepseek's own cells, which often do not). */
export function parseStoredAxis(raw: string | null): TraceAxis {
  return raw === "sequence" ? "sequence" : "time";
}

export function loadTraceAxis(storage: TraceAxisStorage = realLocalStorage()): TraceAxis {
  try {
    return parseStoredAxis(storage.getItem(AXIS_STORAGE_KEY));
  } catch {
    return "time";
  }
}

export function saveTraceAxis(axis: TraceAxis, storage: TraceAxisStorage = realLocalStorage()): void {
  try {
    storage.setItem(AXIS_STORAGE_KEY, axis);
  } catch {
    // Private windows / blocked storage: persistence is best-effort, never fatal -- the same
    // guard `ui/theme.ts`'s own `saveTheme` takes.
  }
}

// ---------------------------------------------------------------------------------------
// The three view buttons (§4.2) -- `<button aria-pressed>`, not checkboxes: toggles on a VIEW --
// drawn as one segmented control: a 26px track with a hairline border, the pressed segment filled
// `--surface-selected` (the same "pressed" fill `ui/Header.tsx`'s round buttons take). Any number
// may be pressed at once, which is why this is a group of toggles and not a radio group.
// ---------------------------------------------------------------------------------------

function segmentClass(pressed: boolean, first: boolean): string {
  return [
    // The end segments round their own outer corners (not `overflow-hidden` on the track, which
    // would clip the keyboard focus ring `index.css` draws outside each button).
    "px-2.5 text-[12px] transition-colors duration-(--dur-fast) ease-(--ease) first:rounded-l-[6px] last:rounded-r-[6px]",
    first ? "" : "border-l border-rule",
    pressed ? "bg-surface-selected text-strong" : "text-muted hover:bg-surface-field hover:text-body",
  ]
    .filter((c) => c.length > 0)
    .join(" ");
}

function Segment({
  label,
  pressed,
  first = false,
  onToggle,
}: {
  readonly label: string;
  readonly pressed: boolean;
  readonly first?: boolean;
  readonly onToggle: () => void;
}): ReactElement {
  return (
    <button type="button" aria-pressed={pressed} onClick={onToggle} className={segmentClass(pressed, first)}>
      {label}
    </button>
  );
}

// ---------------------------------------------------------------------------------------
// The `Session log ⤓` export button (§4.7) -- props-in/callback-out. The paging/download
// MECHANICS (the `log/events` request chain, the `download_text` effect) are `runtime/`'s own
// job (Task 5); this file only renders the three states §4.7 names. A secondary pill: neutral
// fill, body ink, fully rounded, the same 26px as the segmented control and the search field.
// ---------------------------------------------------------------------------------------

export type SessionLogState = { readonly status: "idle" } | { readonly status: "busy"; readonly page: number } | { readonly status: "error"; readonly message: string };

function SessionLogButton({ state, onExport }: { readonly state: SessionLogState; readonly onExport: (() => void) | undefined }): ReactElement {
  if (state.status === "busy") {
    return (
      <button
        type="button"
        disabled
        aria-busy="true"
        data-session-log-status="busy"
        className="h-[26px] rounded-full bg-surface-field px-3 text-[12px] text-muted"
      >
        Preparing… (page {state.page})
      </button>
    );
  }
  return (
    <div className="flex items-center gap-2">
      <button
        type="button"
        data-session-log-status={state.status}
        disabled={onExport === undefined}
        onClick={onExport}
        className="h-[26px] rounded-full bg-surface-field px-3 text-[12px] text-body transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-selected disabled:opacity-50"
      >
        Session log ⤓
      </button>
      {state.status === "error" ? (
        <p role="alert" className="text-[12px] text-danger">
          {state.message}
        </p>
      ) : null}
    </div>
  );
}

// ---------------------------------------------------------------------------------------
// The component
// ---------------------------------------------------------------------------------------

export interface TracePaneProps {
  readonly inspector?: InspectorControl;
  readonly traceLog: TraceLog;
  readonly tokens: TraceTokenTotals | null;
  readonly sessionLog?: SessionLogState;
  readonly onExportSessionLog?: () => void;
  /** Fix pass (observability.md §4.1, the view-switch defect): `ui/App.tsx` keeps BOTH
   * `Transcript` and `TracePane` mounted across a view switch now (`ui/Transcript.tsx`'s own
   * `hidden` prop carries the identical doc) -- rendered verbatim as the DOM `hidden` attribute
   * on this component's own root `<div data-trace-pane>`, which is what lets the search text, the
   * selected span/row and the Duration/Turns/Calls button state all survive a switch away and back
   * with no store round-trip. Defaults to `false` so every existing caller keeps rendering
   * exactly as before. */
  readonly hidden?: boolean;
}

export function TracePane({ traceLog, inspector, tokens, sessionLog = { status: "idle" }, onExportSessionLog, hidden }: TracePaneProps): ReactElement {
  const [axis, setAxis] = useState<TraceAxis>(() => loadTraceAxis());
  const [turnsCollapsed, setTurnsCollapsed] = useState(false);
  const [callsCollapsed, setCallsCollapsed] = useState(false);
  const [query, setQuery] = useState("");
  const [selectedSeq, setSelectedSeq] = useState<Seq | null>(null);

  // The projection still consumes every event. Only build the timeline and
  // rows on first use, then keep the mounted view and its scroll/selection.
  const [visited, setVisited] = useState(!hidden);
  if (!hidden && !visited) setVisited(true);
  if (hidden && !visited) return <div data-trace-pane hidden />;
  const stats = traceLog.stats();
  const rows = traceLog.rows();
  const turns = traceLog.turns();
  const timeline = traceLog.spans(axis);
  const matchedSeqs = query.trim().length > 0 ? traceLog.search(query) : null;
  const selectedRow = selectedSeq === null ? null : rows.find((row) => row.seq === selectedSeq);
  // Inputs precede the request that sees them. Results follow the request
  // that produced the call. Direct timeline selection retains the exact retry.
  const requestSeq = selectedRow?.kind === "input"
    ? traceLog.modelRequests().find((r) => r.seq > selectedRow.seq && r.step.turn === selectedRow.turn)?.seq ?? selectedSeq
    : selectedSeq;

  function toggleAxis(): void {
    setAxis((prev) => {
      const next: TraceAxis = prev === "time" ? "sequence" : "time";
      saveTraceAxis(next);
      return next;
    });
  }

  function onQueryChange(event: ChangeEvent<HTMLInputElement>): void {
    setQuery(event.target.value);
  }

  return (
    <div data-trace-pane hidden={hidden} className="flex min-h-0 flex-1 flex-col bg-surface-page">
      <div className="border-b border-rule">
        <div className={`${COLUMN} pb-2`}>
          <TraceTimeline timeline={timeline} axis={axis} matchedSeqs={matchedSeqs} selectedSeq={selectedSeq} onSelectSpan={setSelectedSeq} />
        </div>
      </div>
      <div className="border-b border-rule">
        <div className={`${COLUMN} flex flex-wrap items-center gap-2 py-2`}>
          <div role="group" aria-label="trace view options" className="flex h-[26px] shrink-0 rounded-[7px] border border-rule">
            <Segment label="Duration" pressed={axis === "time"} first onToggle={toggleAxis} />
            <Segment label="Turns" pressed={turnsCollapsed} onToggle={() => setTurnsCollapsed((v) => !v)} />
            <Segment label="Calls" pressed={callsCollapsed} onToggle={() => setCallsCollapsed((v) => !v)} />
          </div>
          <input
            type="search"
            value={query}
            onChange={onQueryChange}
            placeholder="search steps"
            aria-label="search trace steps"
            className="h-[26px] min-w-[120px] flex-1 rounded-[7px] bg-surface-field px-2 text-[12px] text-body placeholder:text-faint"
          />
          <div className="ml-auto flex gap-2">
            {inspector && <RequestInspector control={inspector} requests={traceLog.modelRequests()} selected={requestSeq} />}
            <SessionLogButton state={sessionLog} onExport={onExportSessionLog} />
          </div>
        </div>
      </div>
      <div className="slim-scroll min-h-0 flex-1 overflow-y-auto">
        <div className={`${COLUMN} py-2`}>
          <TraceSteps
            rows={rows}
            turns={turns}
            matchedSeqs={matchedSeqs}
            selectedSeq={selectedSeq}
            turnsCollapsed={turnsCollapsed}
            callsCollapsed={callsCollapsed}
            onSelectRow={setSelectedSeq}
          />
        </div>
      </div>
      <TraceStatsPanel stats={stats} tokens={tokens} />
    </div>
  );
}
