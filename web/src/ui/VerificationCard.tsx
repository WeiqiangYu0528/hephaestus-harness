import type { ReactElement } from "react";

import { processText, sanitize } from "../runtime/store";
import type { CheckEvidence } from "../wire/generated/CheckEvidence";
import type { CheckUnavailable } from "../wire/generated/CheckUnavailable";
import type { WorkspaceSnapshottedItem } from "./DiffPanel";
import { IconCheck, IconChecks, IconWarning } from "./icons";

type Evidence = NonNullable<WorkspaceSnapshottedItem["verification"]>;

const unavailableText: Record<CheckUnavailable, string> = {
  not_run: "No exact run was recorded",
  execution_error: "No reliable process result",
  missing_snapshot: "Workspace snapshot unavailable",
  changed_during_check: "Files changed during the check",
  concurrent_work: "Another turn or tool could have changed files",
};

function detailFor(check: CheckEvidence): string {
  const { verdict } = check;
  const detail = verdict.status === "unavailable" && verdict.reason === "not_run" && check.step !== null
    ? "A later attempt did not run"
    : verdict.status === "unavailable" ? unavailableText[verdict.reason]
    : verdict.status === "stale" ? "Files changed after this check" : null;
  return [processText(check.process), detail].filter(Boolean).join(" · ");
}

/** Completion and evidence are independent. A clean exit never overrides a stop. */
export function verificationTitle(evidence: Evidence): string {
  switch (evidence.end) {
    case "max_steps": return "Step budget exhausted";
    case "aborted": return "Turn stopped";
    case "interrupted": return "Turn interrupted";
    case "error": return "Turn blocked by an error";
    case null: return "Turn outcome unavailable";
    case "completed": break;
  }
  const has = (status: CheckEvidence["verdict"]["status"]) => evidence.checks.some((c) => c.verdict.status === status);
  if (has("failed")) return "Blocked by failed checks";
  if (has("stale")) return "Checks need a rerun";
  if (has("unavailable") || evidence.checks.length === 0) return "Verification incomplete";
  return "Selected checks passed";
}

interface Props {
  readonly evidence: Evidence;
  readonly onReuse: ((commands: string[]) => void) | undefined;
}

export function VerificationCard({ evidence, onReuse }: Props): ReactElement {
  const { checks, historical, head_tree: tree } = evidence;
  const passed = checks.filter((c) => c.verdict.status === "passed").length;
  const verified = !historical && evidence.end === "completed" && checks.length > 0 && passed === checks.length;
  const failed = !historical && checks.some((c) => c.verdict.status === "failed");
  const Icon = verified ? IconCheck : failed ? IconWarning : IconChecks;
  // Preserve the selected command order for reuse, especially dependent checks.
  const ordered = [...checks].sort((a, b) => Number(b.verdict.status === "failed") - Number(a.verdict.status === "failed"));
  const cwd = sanitize(evidence.cwd, "strict").text;
  return (
    <section aria-label="Verification at turn end" data-verification={verified ? "passed" : historical ? "historical" : "incomplete"}
      className="min-w-0 rounded-card border border-rule bg-surface-card px-3.5 py-3 text-[13px] text-body">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <Icon size={15} className={verified ? "text-good" : failed ? "text-danger" : "text-muted"} aria-hidden="true" />
        <strong className="font-semibold">{verificationTitle(evidence)}</strong>
        <span className="tnum text-muted">{passed}/{checks.length} passed</span>
        {onReuse !== undefined ? (
          <button type="button" onClick={() => onReuse(checks.map((c) => c.command))}
            title="Add these commands to the composer for review before sending"
            className="ml-auto text-accent hover:underline">Reuse checks</button>
        ) : null}
      </div>
      <details className="mt-0.5 break-all text-[11px] text-muted">
        <summary className="w-fit cursor-pointer hover:text-body">
          {historical ? "Earlier turn" : "At turn end"} · Workspace details
        </summary>
        <p>{cwd}{tree ? ` · tree ${tree}` : ""}</p>
        {ordered.map((check) => check.before && check.before !== tree ? (
          <p key={check.command}>{sanitize(check.command, "strict").text} · checked tree {check.before}</p>
        ) : null)}
      </details>
      <ul className="mt-2 space-y-1.5">
        {ordered.map((check) => (
          <li key={check.command} className="border-t border-rule pt-1.5">
            <div className="flex items-baseline justify-between gap-2">
              <code className="min-w-0 text-[12px] whitespace-pre-wrap [overflow-wrap:anywhere]">{sanitize(check.command, "strict").text}</code>
              <span data-check={check.verdict.status} className={"shrink-0 capitalize " +
                (verified ? "text-good" : check.verdict.status === "failed" ? "text-danger" : "text-muted")}>
                {check.verdict.status}
              </span>
            </div>
            <p className="text-[11px] text-muted">
              {detailFor(check)}
            </p>
          </li>
        ))}
      </ul>
    </section>
  );
}
