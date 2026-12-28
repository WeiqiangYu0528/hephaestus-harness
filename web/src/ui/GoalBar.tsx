import type { ReactElement } from "react";
import { sanitize } from "../runtime/store";
import type { GoalView } from "../wire/generated/GoalView";

const labels = {
  running: "Working",
  paused: "Paused",
  blocked: "Needs input",
  exhausted: "Limit reached",
  complete: "Reported complete",
} satisfies Record<GoalView["status"], string>;

export function GoalBar({ goal, busy, canResume, onAction }: {
  goal: GoalView;
  busy: boolean;
  canResume: boolean;
  onAction: (action: "pause" | "resume" | "clear") => void;
}): ReactElement {
  const running = goal.status === "running";
  const paused = goal.status === "paused" || goal.status === "blocked";
  const objective = sanitize(goal.objective, "strict").text;
  const action = "rounded-md px-2 py-1 font-medium text-body hover:bg-surface-selected disabled:opacity-50";
  return (
    <section aria-label="Goal" data-goal-status={goal.status}
      className="mx-auto w-full max-w-[800px] shrink-0 px-[26px] text-[12px] text-muted max-sm:px-4">
      <div className="flex items-start gap-2 px-1">
        <details className="min-w-0 flex-1">
          <summary className="flex cursor-pointer items-center gap-2 py-1 hover:text-body" title={objective}>
            <span className="shrink-0 font-medium text-strong">Goal</span>
            <span className="min-w-0 truncate">{objective}</span>
            <span role="status" className="ml-auto shrink-0 tabular-nums">
              {labels[goal.status]} · {goal.attempt}/{goal.max_attempts}
            </span>
          </summary>
          <div className="max-h-32 overflow-auto py-1 select-text">
            <p className="whitespace-pre-wrap wrap-anywhere text-body">{objective}</p>
            {goal.checks.length === 0 ? <p>No checks selected</p> : goal.checks.map((command) =>
              <code key={command} className="block wrap-anywhere">{sanitize(command, "strict").text}</code>)}
          </div>
        </details>
        {running ? (
          <button type="button" aria-label="Pause goal" className={action} disabled={busy} onClick={() => onAction("pause")}>Pause</button>
        ) : (
          <>
            {paused && goal.attempt < goal.max_attempts && (
              <button type="button" aria-label="Resume goal" className={action} disabled={busy || !canResume}
                onClick={() => onAction("resume")}>Resume</button>
            )}
            <button type="button" aria-label="Clear goal" className={action} disabled={busy} onClick={() => onAction("clear")}>Clear</button>
          </>
        )}
      </div>
      {goal.detail && <p className="px-1 wrap-anywhere">{sanitize(goal.detail, "strict").text}</p>}
    </section>
  );
}
