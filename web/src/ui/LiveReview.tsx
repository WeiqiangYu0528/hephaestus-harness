import { useLayoutEffect, useMemo, useRef, useState, type ReactElement } from "react";

import type { EditExcerpt } from "../projection/liveChanges";
import { type EditPreview, escapedNoticeFor, sanitize, singleArgumentText, type PendingApproval } from "../runtime/store";
import { classifyDiffLines, DIFF_LINE_CLASS } from "./DiffPanel";
import { indexReview } from "./reviewLines";

const safe = (s: string) => sanitize(s, "strict").text;

/** A point-in-time, read-only view. Neither the final diff cache nor the
 * approval controls are mounted inside this dialog. */
export function LiveReview({ preview, excerpts, pending, dismiss }: {
  preview: EditPreview;
  excerpts: readonly EditExcerpt[];
  pending: PendingApproval | undefined;
  dismiss: () => void;
}): ReactElement {
  const dialog = useRef<HTMLDialogElement>(null);
  const [selection, select] = useState(preview.path);
  const { diff, error } = preview;
  const { lines, files, locations, notice } = useMemo(() => {
    const clean = sanitize(diff?.text ?? "", "strict");
    const lines = classifyDiffLines(clean.text);
    return { lines, ...indexReview(lines), notice: escapedNoticeFor(clean.flags) };
  }, [diff]);
  const useExcerpts = !diff && !!error;
  const options = useExcerpts ? excerpts : files;
  const path = selection ?? options[0]?.path;
  const idx = options.findIndex((f) => f.path === path);
  const prompt = pending?.prompt;
  useLayoutEffect(() => {
    const el = dialog.current;
    el?.showModal();
    return () => el?.close();
  }, []);
  useLayoutEffect(() => {
    dialog.current?.querySelector("[data-live-edit]")?.scrollIntoView({ block: "center" });
  }, [diff, path]);
  return (
    <dialog ref={dialog} data-diff-review="" data-live-review="" aria-label="Review live edits"
      onCancel={(event) => { event.preventDefault(); dismiss(); }}
      className="m-auto h-[80dvh] max-h-[900px] w-[92vw] max-w-[1060px] overflow-hidden rounded-2xl border border-rule bg-surface-page p-0 text-body shadow-xl backdrop:bg-black/25">
      <div className="flex h-full flex-col text-[13px]">
        <header className="flex items-center gap-4 px-5 py-4">
          <h2 className="flex-1 text-[15px] font-medium">Live edits</h2>
          <button type="button" className="rounded-lg border border-rule px-3 py-1.5" onClick={dismiss}>Close</button>
        </header>
        {prompt && <div className="mx-5 mb-3 max-h-[22vh] overflow-auto rounded-lg bg-surface-well px-3 py-2">
          <span className="text-[12px] text-muted">Awaiting approval · {safe(prompt.name)}
            {prompt.matched_check ? " · Matches selected check" : prompt.check_mismatch ? " · Does not match selected checks" : ""}
          </span>
          <pre className="whitespace-pre-wrap [overflow-wrap:anywhere]">{safe(singleArgumentText(prompt.name, prompt.args))}</pre>
        </div>}
        {preview.pending ? <p role="status" className="px-5">Loading workspace changes…</p> : <>
          <div className="flex flex-wrap items-center gap-3 border-b border-rule px-5 pb-3">
            {options.length > 0 && <select aria-label="Changed file" className="min-w-0 flex-1 rounded-md bg-surface-field p-1 font-mono"
              value={path} onChange={(e) => select(e.target.value)}>
              {idx < 0 && <option value={path}>{safe(path ?? "")}</option>}
              {options.map((file) => <option key={file.path} value={file.path}>{safe(file.path)}</option>)}
            </select>}
            <span className="text-[12px] text-muted">{useExcerpts ? "Excerpt from last successful edit per file" :
              diff?.truncated || diff?.omitted_files ? "Excerpt · some changes omitted" : "Workspace at time of review"}</span>
          </div>
          {error && <p className="px-5 py-2 text-muted">{safe(error)}</p>}
          {notice && <p className="px-5 py-2" data-sanitize-flag="escaped">{notice}</p>}
          <div key={path} className="slim-scroll min-h-0 flex-1 overflow-auto py-2">
            {useExcerpts && idx >= 0 && <pre className="whitespace-pre-wrap px-5 [overflow-wrap:anywhere]">{safe(excerpts[idx]?.text ?? "")}</pre>}
            {diff && idx < 0 && <p className="px-5 text-muted">{!diff.text ? "No net changes at review time." : "This file is missing from the preview."}</p>}
            {diff && idx >= 0 && <pre className="font-mono text-[12px] leading-5 whitespace-pre-wrap [overflow-wrap:anywhere]">
              {lines.slice(files[idx]?.start, files[idx + 1]?.start).map((line, i) => {
                if (line.kind === "header" && /^(?:diff --git |index [0-9a-f]+\.\.|--- |[+]{3} )/.test(line.text)) return null;
                const loc = locations.get((files[idx]?.start ?? 0) + i);
                const changed = line.kind === "add" || line.kind === "remove";
                return <div key={i} data-live-edit={changed || undefined} className={`flex gap-4 px-4 ${DIFF_LINE_CLASS[line.kind]}`}>
                  <span className="w-10 shrink-0 text-right text-muted">{loc?.line}</span><span>{line.text}</span>
                </div>;
              })}
            </pre>}
          </div>
        </>}
      </div>
    </dialog>
  );
}
