// Composes the trace tab's four pieces (observability-plan.md Task 4; observability.md §4.1-§4.7):
// the timeline strip, the toolbar (three chips + search), the step list, and the footer stats
// strip, plus the `Session log` export button. Props-in/callbacks-out (Task 6's own text: "so
// `TracePane` stays props-in/callbacks-out and holds no store") -- `traceLog` arrives as a
// `TraceLog` VALUE through props (constructed and mutated by `runtime/reducer.ts`, Task 5, not by
// this file), typed via a `projection/trace` TYPE import only (Constraint 14's table). Calling a
// few read methods on an object received through props is not "this file importing a
// `projection/` value" any more than any other component reading a prop's own fields is.
//
// Local UI state ONLY (search text, the two collapse chips, which span/row is selected) -- no
// store, no socket, no transport (Global Constraint 17). The one exception, Duration's own
// persisted choice, follows `ui/theme.ts:77-98`'s exact shape (observability.md §4.2's own
// citation): a narrow storage interface defaulting to `window.localStorage`, `try/catch` on the
// read AND the write, falling back to the default on anything that throws. Nothing mechanical
// enforces this (`FORBIDDEN_OUTSIDE_RUNTIME` does not list `localStorage`,
// observability-plan.md Global Constraint 3) -- followed by name, not by a check.
import { type ChangeEvent, type ReactElement, useState } from "react";

import type { TraceAxis, TraceLog } from "../projection/trace";
import type { Seq } from "../wire/generated/Seq";
import { TraceSteps } from "./TraceSteps";
import { TraceStats as TraceStatsPanel } from "./TraceStats";
import type { TraceTokenTotals } from "./traceFormat";
import { TraceTimeline } from "./TraceTimeline";

const AXIS_STORAGE_KEY = "hephaestus.trace.axis";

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
// The three view chips (§4.2) -- `<button aria-pressed>`, not checkboxes: toggles on a VIEW.
// ---------------------------------------------------------------------------------------

function chipClass(pressed: boolean): string {
  return `rounded-chip border px-2.5 py-1 font-label text-[11px] tracking-[0.03em] uppercase transition-colors duration-(--dur-fast) ease-(--ease) ${
    pressed ? "border-steel bg-tint-steel text-steel" : "border-rule text-muted hover:border-rule-strong"
  }`;
}

// ---------------------------------------------------------------------------------------
// The `Session log ⤓` export button (§4.7) -- props-in/callback-out. The paging/download
// MECHANICS (the `log/events` request chain, the `download_text` effect) are `runtime/`'s own
// job (Task 5); this file only renders the three states §4.7 names.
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
        className="rounded-chip border border-rule px-3 py-1.5 font-label text-[11px] text-muted"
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
        className="rounded-chip border border-rule px-3 py-1.5 font-label text-[11px] text-body hover:border-rule-strong disabled:opacity-50"
      >
        Session log ⤓
      </button>
      {state.status === "error" ? (
        <p role="alert" className="text-[12px] text-bad">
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
  readonly traceLog: TraceLog;
  readonly tokens: TraceTokenTotals | null;
  readonly sessionLog?: SessionLogState;
  readonly onExportSessionLog?: () => void;
  /** Fix pass (observability.md §4.1, the view-switch defect): `ui/App.tsx` keeps BOTH
   * `Transcript` and `TracePane` mounted across a view switch now (`ui/Transcript.tsx`'s own
   * `hidden` prop carries the identical doc) -- rendered verbatim as the DOM `hidden` attribute
   * on this component's own root `<div data-trace-pane>`, which is what lets the search text, the
   * selected span/row and the Duration/Turns/Calls chip state all survive a switch away and back
   * with no store round-trip. Defaults to `false` so every existing caller keeps rendering
   * exactly as before. */
  readonly hidden?: boolean;
}

export function TracePane({ traceLog, tokens, sessionLog = { status: "idle" }, onExportSessionLog, hidden }: TracePaneProps): ReactElement {
  const [axis, setAxis] = useState<TraceAxis>(() => loadTraceAxis());
  const [turnsCollapsed, setTurnsCollapsed] = useState(false);
  const [callsCollapsed, setCallsCollapsed] = useState(false);
  const [query, setQuery] = useState("");
  const [selectedSeq, setSelectedSeq] = useState<Seq | null>(null);

  const stats = traceLog.stats();
  const rows = traceLog.rows();
  const turns = traceLog.turns();
  const timeline = traceLog.spans(axis);
  const matchedSeqs = query.trim().length > 0 ? traceLog.search(query) : null;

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
    <div data-trace-pane hidden={hidden} className="flex min-h-0 flex-1 flex-col">
      <div className="border-b border-rule px-6 pt-3 pb-2">
        <TraceTimeline timeline={timeline} axis={axis} matchedSeqs={matchedSeqs} selectedSeq={selectedSeq} onSelectSpan={setSelectedSeq} />
      </div>
      <div className="flex flex-wrap items-center gap-3 border-b border-rule px-6 py-2">
        <div className="flex items-center gap-1.5">
          <button type="button" aria-pressed={axis === "time"} onClick={toggleAxis} className={chipClass(axis === "time")}>
            Duration
          </button>
          <button type="button" aria-pressed={turnsCollapsed} onClick={() => setTurnsCollapsed((v) => !v)} className={chipClass(turnsCollapsed)}>
            Turns
          </button>
          <button type="button" aria-pressed={callsCollapsed} onClick={() => setCallsCollapsed((v) => !v)} className={chipClass(callsCollapsed)}>
            Calls
          </button>
        </div>
        <input
          type="search"
          value={query}
          onChange={onQueryChange}
          placeholder="search steps"
          aria-label="search trace steps"
          className="min-w-0 flex-1 rounded-chip border border-rule bg-surface-well px-3 py-1.5 font-label text-[12px] text-body placeholder:text-muted"
        />
        <div className="ml-auto">
          <SessionLogButton state={sessionLog} onExport={onExportSessionLog} />
        </div>
      </div>
      <div className="slim-scroll min-h-0 flex-1 overflow-y-auto">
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
      <TraceStatsPanel stats={stats} tokens={tokens} />
    </div>
  );
}
