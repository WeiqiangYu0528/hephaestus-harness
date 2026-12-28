import { type ReactElement, useMemo, useState } from "react";

import { type AppState, sanitize } from "../runtime/store";
import type { DiffRenderContext } from "./Transcript";
import { classifyDiffLines, type WorkspaceSnapshottedItem } from "./DiffPanel";
import { indexReview } from "./reviewLines";

type Result = NonNullable<AppState["comparison"]>;
type Selection = Omit<Result["params"], "session">;
export interface ComparisonControl {
  readonly result: Result | null;
  readonly disabled: boolean;
  readonly run: (selection: Selection) => void;
}

export function comparisonOptions(item: WorkspaceSnapshottedItem): Pick<Selection, "command" | "path">[] {
  const evidence = item.verification;
  if (item.status.status !== "captured" || !evidence || evidence.end !== "completed" || item.files.length < 2) return [];
  const choices: Pick<Selection, "command" | "path">[] = [];
  for (const { command, verdict } of evidence.checks) {
    if (verdict.status !== "passed") continue;
    const python = /^python3?( -B)? -m unittest -v$/.test(command);
    if (!python && !/^cargo test( --locked| --offline)?$/.test(command)) continue;
    for (const { path, status } of item.files) {
      if (status === "deleted") continue;
      if (python ? /(^|\/)test[^/]*\.py$/.test(path) : /(^|\/)tests\/.+\.rs$/.test(path)) {
        choices.push({ path, command });
      }
    }
  }
  return choices;
}

const strict = (text: string) => sanitize(text, "strict").text;
const field = "w-full rounded-lg border border-rule bg-surface-page px-2 py-1.5 font-mono text-[12px] text-body";

/** Only suggest one unambiguous new definition in the selected test file.
 * Require a complete snapshot and exclude definitions also present on the old side. */
export function addedTest(text: string, path: string): string | null {
  const lines = classifyDiffLines(text);
  const { files, locations } = indexReview(lines);
  const added: string[] = [];
  const existing = new Set<string>();
  const python = path.endsWith(".py");
  for (const [i, point] of locations) {
    if (files[point.file]?.path !== path) continue;
    const line = lines[i];
    if (!line) continue;
    const name = (python ? /^.\s*(?:async\s+)?def\s+(test\w*)\s*\(/ :
      /^.\s*(?:async\s+)?fn\s+([A-Za-z_]\w*)\s*\(/).exec(line.text)?.[1];
    if (!name) continue;
    if (line.kind !== "add") existing.add(name);
    else if (python || /^.\s*#\[(?:\w+::)?test\]/.test(lines[i - 1]?.text ?? "")) added.push(name);
  }
  const fresh = added.filter((n) => !existing.has(n));
  return fresh.length === 1 ? fresh[0] ?? null : null;
}

function useSuggestedTest(text: string | null, path: string | undefined): string | null {
  return useMemo(() => text && path ? addedTest(text, path) : null, [text, path]);
}

export function TestComparison({ item, control, context }: {
  readonly context?: DiffRenderContext;
  readonly item: WorkspaceSnapshottedItem;
  readonly control: ComparisonControl | undefined;
}): ReactElement | null {
  const [edited, setTest] = useState<string | null>(null);
  const [choice, setChoice] = useState(0);
  const choices = comparisonOptions(item);
  const selected = choices[choice];
  const snapshot = context?.diffFor(item.turn);
  const text = snapshot?.kind === "loaded" && !snapshot.diff.truncated && !snapshot.diff.omittedFiles
    ? snapshot.diff.text : null;
  const suggested = useSuggestedTest(text, selected?.path);
  if (!control || !selected) return null;
  const test = edited ?? suggested ?? "";
  const result = control.result?.params.turn === item.turn ? control.result : null;
  const valid = selected.command.startsWith("cargo ")
    ? /^[a-zA-Z0-9_:]+$/.test(test) : /^test[a-zA-Z0-9_]*$/.test(test);
  const label = result ? result.pending ? "Comparing snapshots…" : result.caught ? "Regression reproduced" : "Comparison inconclusive" : "Would this test catch the bug?";
  return (
    <details data-comparison onToggle={(e) => {
      if (!e.currentTarget.open) return;
      e.currentTarget.scrollIntoView({ block: "nearest" });
      if (!snapshot) context?.onFetchDiff(item.turn);
    }} className="mt-2 min-w-0 scroll-mb-6 text-[13px] text-body">
      <summary className="w-fit cursor-pointer text-muted hover:text-body">{label}</summary>
      <div className="mt-2 space-y-2 rounded-card border border-rule px-3 py-3 [overflow-wrap:anywhere]">
        {result && (
          <div role="status">
            <p className="font-medium">{strict(result.params.test)} · {strict(result.params.path)}</p>
            <code className="text-[12px] text-muted">{strict(result.params.command)}</code>
            <p className="my-1">{strict(result.message)}</p>
            {[result.before, result.after].map((body, i) => body && (
              <details key={i} className="mb-1">
                <summary className="cursor-pointer">{i === 0 ? "Before" : "After"} · {strict(body.split("\n", 1)[0] ?? "")}</summary>
                <pre className="mt-1 max-h-48 overflow-auto whitespace-pre-wrap rounded-md bg-surface-well p-2 text-[12px]">{strict(body)}</pre>
              </details>
            ))}
          </div>
        )}
        <p>Run the same command in two temporary copies. Only the selected test file is copied onto the original code.</p>
        {choices.length > 1 ? (
          <select aria-label="Test file and check" className={field} value={choice}
            onChange={(e) => { setChoice(Number(e.target.value)); setTest(null); }}>
            {choices.map((opt, i) => <option key={i} value={i}>{strict(opt.path)} · {strict(opt.command)}</option>)}
          </select>
        ) : (
          <code className="block text-[12px]">{strict(selected.path)} · {strict(selected.command)}</code>
        )}
        <label className="block text-[12px] text-muted">
          {selected.command.startsWith("cargo ") ? "Test name, including module path" : "Test method name"}
          <input value={test} onChange={(e) => setTest(e.target.value)} maxLength={256} spellCheck={false}
            className={field} placeholder="Enter the test name" />
          {edited === null && suggested && <span data-suggested-test>Suggested from the new test in this patch</span>}
        </label>
        <button type="button" disabled={control.disabled || !valid} className="font-medium text-accent enabled:hover:underline disabled:text-muted"
          onClick={() => control.run({ ...selected, test, turn: item.turn })}>Run both checks</button>
      </div>
    </details>
  );
}
