import type { CheckProcess } from "../wire/generated/CheckProcess";
import type { JournalEvent } from "../wire/generated/JournalEvent";
import type { Timestamp } from "../wire/generated/Timestamp";

/** Pending facts for one dispatch, consumed exactly once by its result. */
export interface ToolTiming {
  readonly startAt: Timestamp;
  approvalRequestedAt: Timestamp | null;
  approvalDecidedAt: Timestamp | null;
  finished?: Extract<JournalEvent, { type: "tool_call_finished" }>;
}

export function toolTiming(timing: ToolTiming, resolvedAt: Timestamp, skipped: boolean) {
  const { startAt, approvalRequestedAt: requested, approvalDecidedAt: decided, finished } = timing;
  const end = Math.max(startAt, resolvedAt);
  const waitStart = requested === null ? null : Math.min(end, Math.max(startAt, requested));
  const waitEnd = waitStart === null ? null : Math.min(end, Math.max(waitStart, decided ?? end));
  const approvalMs = waitStart === null || waitEnd === null ? null : waitEnd - waitStart;
  // Inline tools have no worker measurement. Only count the interval after
  // permission was granted. Denied or interrupted requests never ran.
  const fallbackStart = waitEnd ?? startAt;
  const run = skipped || (requested !== null && decided === null) ? null
    : finished === undefined ? { start: fallbackStart, ms: end - fallbackStart }
    : { start: finished.started_at, ms: finished.duration_ms };
  return { run, approvalMs, waitStart, waitEnd };
}

export function processFailed(process: CheckProcess | null): boolean {
  return process !== null && (process.kind !== "exited" || process.code !== 0);
}

export function processText(process: CheckProcess): string | null {
  switch (process.kind) {
    case "not_run": return null;
    case "execution_error": return "Execution error";
    case "exited": return `Exit ${process.code}`;
    case "signalled": return `Signal ${process.signal}`;
    case "timed_out": return "Timed out";
  }
}
