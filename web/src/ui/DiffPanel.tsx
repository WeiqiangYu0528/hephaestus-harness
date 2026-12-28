// The diffs panel (diffs-plan.md Task 12, diffs.md §6.1 items 1-4): renders one
// `workspace_snapshotted` `ChatItem` as a collapsed one-line row, an expandable file list that
// costs no request (item 2), and a "View diff" control that issues `turn/diff` through the
// store's ordinary slot exactly once (item 3, `runtime/diffs.ts`'s own dedup -- this component
// never re-dispatches for a turn already `loading`/`loaded`/`no_snapshot`; that guard lives in
// `runtime/reducer.ts`'s `fetch_turn_diff` case, not here). Two callers mount it: `Transcript.tsx`
// (its `workspace_snapshotted` row) and `ui/BenchPanel.tsx` (the Changes section) -- the same
// "leaf renderer, no wire types beyond the ones the props already carry" shape
// `ToolCard.tsx`/`Markdown.tsx` already use.
//
// Look (docs/plans/ui-mac-native-plan.md, T7): every file row is its path in `font-mono` 12px plus
// `+N −M` -- `--good` and `--danger` -- on the right; the diff text is ONE `font-mono` 12px
// `<pre>` on `--surface-well`, with added lines on `--tint-good` and removed lines on
// `--tint-bad`. Code is monospace (`--font-label` is the sans stack now), and structure -- the
// `diff --git` headers, the `@@` hunk lines, the chrome around the diff -- is greyscale: `--accent`
// is the user's own voice and stays off a review surface.
//
// Global Constraint 20 (diffs-plan.md): diff text is repository-controlled, untrusted input
// reaching a review surface. `DiffText` below sanitizes with `sanitize(_, "strict")` BEFORE
// splitting into lines -- S1/S3's bidi/zero-width markers and S4/S6's control/ANSI-introducer
// escaping all apply, matching `ToolCard.tsx`'s own profile choice for server-authored text
// (`strict`, not `prose`: this is not chat text with its own `renderAnsi` pipeline to defer to,
// diffs.md §6.1's own no-highlighter ruling forecloses treating it as anything richer than
// plain lines). No `dangerouslySetInnerHTML`, no HTML sink, no markdown, no syntax highlighter
// that emits markup (§6.1's "a parser that emits markup is an HTML sink wearing a library's
// name," reused from web-client.md §11.2 verbatim). Wrapping is CSS `white-space: pre-wrap` +
// `overflow-wrap: anywhere` on the `<pre>` -- NEVER `runtime/approvals.ts`'s `wrap()` helper:
// that function's own precedent is web-client.md's scar ("silently collapsed tabs, dropped
// indentation and rewrote U+00A0 -- rewriting the very text a human approves"), and a diff is
// exactly that kind of surface, one degree more so, since a reviewer is deciding whether to
// trust a change based on literally this text. The honesty sentences below cross the same
// sanitizer: one of them embeds git's own stderr verbatim (`VcsStatus::Failed`'s `detail`).
//
// Every §3.4 honesty state renders its own sentence (Task 11's `Transcript.tsx` stopgap already
// established the wording for the four non-`Captured` `VcsStatus` variants; this file is now
// the one place that wording lives, extended with §5.5's three `NoSnapshotReason` variants for
// a resolved `no_snapshot` reply -- `not_captured` reuses the SAME `VcsStatus` sentence rather
// than a second wording for the same fact, per this codebase's "one fact, one sentence" rule).
// `default` branches (not exhaustive switches with no fallback): `ui/` may not import
// `wire/assertNever` (Global Constraint 14's `ui/` row), so a value-level fallback is what
// actually enforces "render something honest" here, mirroring `Transcript.tsx`'s own
// `causeText`/`workspaceSnapshotSummary` precedent.
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ReactElement } from "react";

import type { ChatItem, DiffFetchState, TurnDiffResult } from "../runtime/store";
import { escapedNoticeFor, sanitize } from "../runtime/store";
import type { ChangeStatus } from "../wire/generated/ChangeStatus";
import type { NoSnapshotReason } from "../wire/generated/NoSnapshotReason";
import type { VcsStatus } from "../wire/generated/VcsStatus";
import type { ComparisonControl } from "./TestComparison";
import { findFailure, indexReview, lineKey, loadNotes, reviewKey } from "./reviewLines";
import { VerificationCard } from "./VerificationCard";
import { ICON_STROKE, IconChevronDown, IconChevronRight, IconClose, IconSpinner } from "./icons";

export type WorkspaceSnapshottedItem = Extract<ChatItem, { kind: "workspace_snapshotted" }>;

export function fileList(files: WorkspaceSnapshottedItem["files"], onReview?: (path: string) => void): ReactElement {
  return (
    <ul className="flex flex-col gap-1 font-mono text-[12px] text-body">
      {files.map((file, i) => {
        const delta = deltaFigureOf(file.added, file.removed);
        return (
          // Files have no other stable identity than their position within one manifest.
          <li key={i} className="flex items-baseline justify-between gap-3">
            {onReview ? (
              <button type="button" className="min-w-0 text-left [overflow-wrap:anywhere] hover:underline"
                onClick={() => onReview(file.path)}>{sanitize(file.path, "strict").text}</button>
            ) : <span className="min-w-0 [overflow-wrap:anywhere]">{sanitize(file.path, "strict").text}</span>}
            <span className="tnum flex shrink-0 items-baseline gap-1.5">
              <span className="text-muted">{STATUS_LETTER[file.status]}</span>
              {delta.binary ? <span className="text-muted">binary</span> : null}
              {delta.added !== null ? <span className="text-good">{delta.added}</span> : null}
              {delta.removed !== null ? <span className="text-danger">{delta.removed}</span> : null}
            </span>
          </li>
        );
      })}
    </ul>
  );
}

/** One classified diff line's kind (diffs.md §6.1 item 3: "per-line classes for `+`/`-`/`@@`/
 * header"), plus the two this codebase's own render needs beyond that literal list: `context`
 * (an ordinary unchanged line, so it gets its own neutral class rather than falling into
 * `header` by default) and `no_newline` (git's `\ No newline at end of file` footer marker,
 * named explicitly by this task's own "Tests first" item so it never gets misread as body
 * content starting with a backslash). */
export type DiffLineKind = "header" | "hunk" | "add" | "remove" | "context" | "no_newline";

export interface ClassifiedDiffLine {
  readonly text: string;
  readonly kind: DiffLineKind;
}

/** Classifies every line of an ALREADY-SANITIZED unified diff (Constraint 20: sanitize first,
 * classify second -- `DiffText` below is the one production caller and does exactly that
 * order) by POSITION, not by a line's own prefix in isolation. This is the fix for the bug
 * diffs-plan.md Task 12 names verbatim: "a line starting with `--` INSIDE a hunk body is
 * content, not a header." `git`'s own unified-diff grammar has exactly two zones per file
 * section --
 *
 * - a HEADER zone: `diff --git a/x b/y`, `index ..`, `--- a/x`, `+++ b/y`, the rename/copy/mode/
 *   similarity lines, or a `Binary files a/x and b/y differ` line with no hunks at all for that
 *   file -- running from a `diff --git` line up to that section's first `@@` hunk header;
 * - a BODY zone after it, where a line's FIRST character alone decides its kind.
 *
 * A `---`/`+++`-shaped line that shows up INSIDE the body (a removed or added source line that
 * itself starts with two or three dashes -- a Markdown rule, a SQL comment, a CLI flag) is
 * exactly as much ordinary hunk content as any other `-`/`+`-prefixed line, because the header
 * grammar simply does not apply once a hunk has started. A `diff --git` line always resets back
 * to the header zone, since a multi-file diff repeats this whole two-zone shape once per file. */
export function classifyDiffLines(text: string): readonly ClassifiedDiffLine[] {
  if (text.length === 0) {
    return [];
  }
  const out: ClassifiedDiffLine[] = [];
  let inHeader = true;
  for (const line of text.split("\n")) {
    if (line.startsWith("diff --git ")) {
      inHeader = true;
      out.push({ text: line, kind: "header" });
      continue;
    }
    if (line.startsWith("@@ ")) {
      inHeader = false;
      out.push({ text: line, kind: "hunk" });
      continue;
    }
    if (inHeader) {
      out.push({ text: line, kind: "header" });
      continue;
    }
    // BODY zone from here down -- classified by the line's OWN first character alone, never by
    // a multi-character prefix (that conflation is the classic bug this function exists to
    // avoid; see the header doc above).
    if (line.startsWith("+")) {
      out.push({ text: line, kind: "add" });
    } else if (line.startsWith("-")) {
      out.push({ text: line, kind: "remove" });
    } else if (line.startsWith("\\")) {
      // git's own footer marker, e.g. "\ No newline at end of file" -- never body content
      // despite the leading non-space character (this task's own "Tests first" item).
      out.push({ text: line, kind: "no_newline" });
    } else {
      out.push({ text: line, kind: "context" });
    }
  }
  return out;
}

/** §3.4's honesty sentence for one non-`Captured` `VcsStatus` -- shared verbatim between this
 * item's own collapsed row (via {@link diffCollapsedLine}) and a `no_snapshot` reply's nested
 * `not_captured.status` (via {@link honestyLineForNoSnapshot}), since both describe the same
 * fact: "what happened instead of a capture." The `captured` arm is defensive only -- neither
 * call site should ever reach it (an item's own `captured` status is handled separately by
 * {@link diffCollapsedLine} before this function runs, and `NotCaptured`'s own name promises its
 * nested status is never `captured` either, diffs.md §5.5) -- but a value-level fallback still
 * beats a blank line if a future defect ever proved that wrong. */
function honestyLineForVcsStatus(status: VcsStatus): string {
  switch (status.status) {
    case "captured":
      return "a snapshot was captured — nothing to report";
    case "no_repository":
      return "diffs need a git repository — this workspace is not one";
    case "git_unavailable":
      return "git was not found on PATH, so changes cannot be shown";
    case "timeout":
      return `capturing this turn's changes took too long and was stopped (${status.stage})`;
    case "failed":
      return `capturing this turn's changes failed (${status.stage}): ${status.detail}`;
    default:
      return "unknown workspace snapshot status";
  }
}

/** The collapsed row's own text (diffs.md §6.1 item 1 / §3.4): "N files changed, +A -R" for a
 * non-empty `Captured` manifest, "no file changes this turn" for an empty one (a positive
 * statement, not an absent panel -- Task 11's own "Tests first" item 2), and the shared honesty
 * sentence for every other status. Exported so a test can assert every §3.4 state's wording
 * directly, with no component render involved.
 *
 * DEFECT FIX (coordinator's in-product review, "Recorded, not fixed"): the line count itself
 * (`item.files.length`) IS scoped to this turn -- `bench/selectors.ts`'s own header comment on
 * `changesFigure` records the investigation (`crates/server/src/dispatch.rs`'s baseline/head
 * capture, freshly taken per turn, never reused) -- so "N files changed" needed no relabeling.
 * What needed fixing was the trailing `+A -R`: this used to fall back to a bare `?`/`?` for an
 * all-binary manifest (`aggregateOf`'s own null/null pair, `projection/chat.ts`), which read as
 * two unrelated unknowns rather than the one fact it is. "binary" -- one word, matching this
 * same file's own per-file {@link deltaFigureOf} for the identical null/null shape one level
 * down -- replaces it, and is never combined with a number the way `+? -?` was. */
export function diffCollapsedLine(item: WorkspaceSnapshottedItem): string {
  if (item.status.status !== "captured") {
    return honestyLineForVcsStatus(item.status);
  }
  if (item.files.length === 0) {
    return "no file changes this turn";
  }
  const fileWord = item.files.length === 1 ? "file" : "files";
  if (item.added === null || item.removed === null) {
    return `${item.files.length} ${fileWord} changed — binary`;
  }
  return `${item.files.length} ${fileWord} changed, +${item.added} -${item.removed}`;
}

/** §5.5's three `NoSnapshotReason` sentences, for a resolved `turn/diff` reply that could not
 * derive a diff. `not_captured` reuses {@link honestyLineForVcsStatus} rather than a second
 * wording for the same fact (this codebase's "one fact, one sentence" rule, restated in this
 * file's header doc). Exported for the same reason as {@link diffCollapsedLine}. */
export function honestyLineForNoSnapshot(reason: NoSnapshotReason): string {
  switch (reason.reason) {
    case "no_such_turn":
      return "this turn is unknown to the daemon — its diff cannot be found";
    case "not_captured":
      return honestyLineForVcsStatus(reason.status);
    case "refs_missing":
      return "the git refs this diff depended on are gone, so the text can no longer be derived";
    default:
      return "unknown reason";
  }
}

/** `ChangeStatus` -> the one-letter column `git diff --name-status` itself prints, matching
 * `git`'s own convention rather than inventing a new one. A plain `Record` (not a `switch`):
 * the same "missing key is a compile error" shape `ToolCard.tsx`'s `STATE_LABEL` already uses
 * for an exhaustive closed set in a file that cannot import `wire/assertNever`. */
const STATUS_LETTER: Record<ChangeStatus, string> = {
  added: "A",
  modified: "M",
  deleted: "D",
  renamed: "R",
  copied: "C",
  type_changed: "T",
};

/** One file row's counts, as data: either the word "binary" (both counts unknown) or the figures
 * that ARE known -- never a placeholder like `?`. */
export interface DeltaFigure {
  /** Both counts are unknown -- `FileChange`'s own doc: "`None` for a binary file ... reporting
   * `0` would be a lie" (diffs.md §4.2's honesty-at-field-granularity rule). The row then says
   * "binary" and carries no figure at all. */
  readonly binary: boolean;
  /** `+N`, or `null` when the added count is unknown -- OMITTED, never `+?` and never a
   * defaulted `+0`. */
  readonly added: string | null;
  /** `−M` (U+2212, the typographic minus: the system fonts this client ships have it, which the
   * webfont this client used to ship did not -- `bench/selectors.ts`'s `changesFigure` records
   * why the older figures stayed ASCII), or `null` when the removed count is unknown. */
  readonly removed: string | null;
}

/** One file's counts column. The wire only ever sends both counts `null` together for a binary
 * file (`git --numstat`'s `-` column applies to the whole row), so the one-sided case cannot
 * occur on a real manifest -- but if it ever did, defaulting the missing side to `0` would be
 * exactly the lie the doc above names, so the known side is shown and the unknown one omitted.
 * A genuine `0` (a file with no removals) is the truth and is printed. */
export function deltaFigureOf(added: number | null, removed: number | null): DeltaFigure {
  if (added === null && removed === null) {
    return { binary: true, added: null, removed: null };
  }
  return {
    binary: false,
    added: added === null ? null : `+${added}`,
    removed: removed === null ? null : `−${removed}`,
  };
}

/** Per-line render classes (diffs.md §6.1 item 3), semantic tokens only -- never a raw hex
 * (`web/src/ui/README.md`). `add`/`remove` get a full-line tint and keep body ink: the tint is
 * the signal (the leading `+`/`-` is still there), and body ink on it stays legible where a
 * full-strength `--danger` on `--tint-bad` would not (about 2.8:1 in the light theme). `hunk`
 * gets the field fill and muted ink, `header`/`no_newline` stay muted, `context` stays plain
 * body text. No `--accent` anywhere: structure is greyscale (the colour roles,
 * docs/plans/ui-mac-native-plan.md).
 *
 * PROVENANCE: NONE -- presentation, not a tuned value; the kinds are {@link DiffLineKind}'s
 * closed set and the treatments are the T7 brief's (added lines `bg-tint-good`, removed lines
 * `bg-tint-bad`). */
export const DIFF_LINE_CLASS: Record<DiffLineKind, string> = {
  header: "text-muted",
  hunk: "bg-surface-field text-muted",
  add: "bg-tint-good text-body",
  remove: "bg-tint-bad text-body",
  context: "text-body",
  no_newline: "text-muted italic",
};

/** The secondary pill -- a soft grey fill, no border, the macOS secondary-button register
 * (`ui/EmptyState.tsx`'s "Check again" wears the same). */
const SECONDARY_PILL =
  "self-start rounded-full bg-surface-field px-3 py-1 text-[12px] font-medium text-body transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-selected";

/** The resolved diff text, sanitized (Constraint 20) and classified line by line, plus its own
 * truncation notice (diffs.md §6.1 item 3: "`truncated` renders one honest line naming
 * `omitted_files` and `total_bytes`") and the sanitizer's own flag notices -- the same two
 * notices `ToolCard.tsx` renders for the identical reason. No JS wrapper (this file's header
 * doc): wrapping is the `<pre>`'s own `white-space: pre-wrap` + `overflow-wrap: anywhere`. The
 * `<pre>` carries no horizontal padding; each line does, so a tinted line runs edge to edge of
 * the rounded well. There is exactly ONE `<pre>` per panel (`tests/e2e/diff.spec.ts` locates the
 * diff text by it). */
function DiffText({ diff, showIds, lines, flags, index, notes, edit, target }: {
  diff: TurnDiffResult; showIds: boolean; lines: readonly ClassifiedDiffLine[];
  flags: ReturnType<typeof sanitize>["flags"]; index: ReturnType<typeof indexReview>;
  notes: ReadonlyMap<string, string>; edit: (row: number) => void; target: number | null;
}): ReactElement {
  const notice = escapedNoticeFor(flags);
  return (
    <div className="flex flex-col gap-1.5">
      <pre
        className="slim-scroll overflow-x-auto rounded-[8px] bg-surface-well py-2 font-mono text-[12px] leading-[1.5]"
        style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}
      >
        {lines.map((line, i) => {
          if (!showIds && line.kind === "header" && /^index [0-9a-f]+[.][.][0-9a-f]+(?: [0-7]+)?$/.test(line.text)) return null;
          const point = index.locations.get(i);
          const file = point && index.files[point.file];
          const note = point && file && notes.get(lineKey(file, point));
          return (
            <div key={i} data-review-row={i} data-review-target={target === i || undefined}
              className={`flex scroll-mt-3 items-start px-3 ${DIFF_LINE_CLASS[line.kind]} ${target === i ? "ring-1 ring-inset ring-body" : ""}`}>
              {point && file && (
                <button type="button" onClick={() => edit(i)}
                  className="mr-3 w-10 shrink-0 text-right text-muted hover:text-body hover:underline"
                  title={note ? "Edit note" : "Add note"}
                  aria-label={`${note ? "Edit" : "Add"} note · ${sanitize(file.path, "strict").text} · ${point.side === "base" ? "old" : "new"} line ${point.line}`}>
                  {note ? "• " : ""}{point.line}
                </button>
              )}
              <span className="min-w-0 flex-1">{line.text || " "}
                {note && <span className="my-1 block border-l-2 border-body pl-2 font-sans text-body">{sanitize(note, "strict").text}</span>}
              </span>
            </div>
          );
        })}
      </pre>
      {diff.truncated ? (
        <p className="text-[11px] text-muted">
          diff truncated — {diff.omittedFiles} file(s) omitted to fit the size limit ({diff.totalBytes} bytes total)
        </p>
      ) : null}
      {/* The sanitizer's notes sit on `--tint-bad` (`index.css`'s `[data-sanitize-flag]` rule), and
          text on a tint is body ink: muted on that tint is only 3.6:1 in the light theme (review
          B2, ui-mac-native-plan.md D11). The rule's own edge carries the role colour. */}
      {notice !== null ? (
        <p role="note" data-sanitize-flag="escaped" className="text-[11px] text-body">
          {notice}
        </p>
      ) : null}
    </div>
  );
}

/** A native dialog escapes both the Bench and transcript widths. The
 * browser owns focus containment. Both entry points reuse one cached diff. */
function DiffReview({ item, diff, onDismiss, comparison }: {
  readonly comparison?: ComparisonControl | undefined;
  readonly item: WorkspaceSnapshottedItem;
  readonly diff: TurnDiffResult;
  readonly onDismiss: () => void;
}): ReactElement {
  const dialog = useRef<HTMLDialogElement>(null);
  const [showIds, setShowIds] = useState(false);
  const [target, setTarget] = useState<number | null>(null);
  const [selected, setSelected] = useState(0);
  const [editing, setEditing] = useState<number | null>(null);
  const [draft, setDraft] = useState("");
  const [saveError, setSaveError] = useState(false);
  const key = reviewKey(item);
  const [notes, setNotes] = useState(() => loadNotes(key));
  const { lines, flags, index } = useMemo(() => {
    const safe = sanitize(diff.text, "strict");
    const lines = classifyDiffLines(safe.text);
    return { lines, flags: safe.flags, index: indexReview(lines) };
  }, [diff.text]);
  const { files, locations } = index;
  const result = comparison?.result;
  const reproduced = result?.caught && result.params.turn === item.turn ? result : null;
  const failure = useMemo(() => findFailure(index, [
    ...(item.failures ?? []), ...(reproduced ? [reproduced.before] : []),
  ]), [index, item.failures, reproduced]);
  function jump(row: number) {
    const el = dialog.current?.querySelector<HTMLElement>(`[data-review-row="${row}"]`);
    if (!el) return;
    el.scrollIntoView({ block: "start" });
    setTarget(row);
    setSelected(files.findLastIndex((file) => file.start <= row));
  }
  function move(file: number) {
    const row = files[file]?.start;
    if (row !== undefined) jump(row);
  }
  function edit(row: number) {
    const point = locations.get(row);
    const file = point && files[point.file];
    if (!key || !point || !file) return;
    setSaveError(false);
    setDraft(notes.get(lineKey(file, point)) ?? "");
    setEditing(row);
    setTarget(row);
  }
  const point = editing === null ? undefined : locations.get(editing);
  const file = point && files[point.file];
  function save(text: string) {
    if (!key || !point || !file) return;
    const next = new Map(notes);
    const address = lineKey(file, point);
    if (text.trim()) next.set(address, text.trim());
    else next.delete(address);
    try {
      if (next.size) sessionStorage.setItem(key, JSON.stringify([...next]));
      else sessionStorage.removeItem(key);
      setNotes(next);
      setEditing(null);
    } catch { setSaveError(true); }
  }
  // Close before unmount, while the opener can still reclaim focus.
  useLayoutEffect(() => {
    const element = dialog.current;
    if (!element) return;
    element.showModal();
    return () => element.close();
  }, []);
  const title = item.files.length === 1 ? item.files[0]?.path : undefined;
  return (
    <dialog ref={dialog} aria-label="Review changes" data-diff-review=""
      onCancel={(event) => {
        if (editing !== null) { event.preventDefault(); setEditing(null); }
        else onDismiss();
      }}
      onKeyDown={(e) => {
        if (e.altKey || e.ctrlKey || e.metaKey || e.target instanceof HTMLTextAreaElement) return;
        if (e.target instanceof HTMLSelectElement && e.key !== "[" && e.key !== "]") return;
        if (e.key === "]") move(selected + 1);
        else if (e.key === "[") move(selected - 1);
        else if (e.key === "f" && failure !== null) jump(failure);
        else if (e.key === "t" || e.key === "i") move(files.findIndex((file) => file.test === (e.key === "t")));
        else return;
        e.preventDefault();
      }}
      className="m-auto h-[90dvh] max-h-[900px] w-[94vw] max-w-[1440px] overflow-hidden rounded-2xl border border-rule bg-surface-page p-0 text-body shadow-xl backdrop:bg-black/25">
      <div className="flex h-full min-w-0 flex-col">
        <header className="flex items-center gap-3 border-b border-rule px-4 py-3">
          <div className="min-w-0 flex-1">
            <h2 className="truncate text-[15px] font-medium">{title ? sanitize(title, "strict").text : "Review changes"}</h2>
            <p className="tnum text-[12px] text-muted">{diffCollapsedLine(item)}</p>
          </div>
          <button type="button" className={SECONDARY_PILL} aria-pressed={showIds} onClick={() => setShowIds(!showIds)}>
            {showIds ? "Hide Git IDs" : "Show Git IDs"}
          </button>
          <button type="button" aria-label="Close diff" title="Close (Esc)" onClick={onDismiss}
            className="rounded-full p-1.5 text-muted hover:bg-surface-field hover:text-body">
            <IconClose size={16} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
        </header>
        {item.verification && <div className="slim-scroll max-h-[23vh] shrink-0 overflow-auto px-4 pt-3">
          <VerificationCard evidence={item.verification} onReuse={undefined} />
        </div>}
        <div className="flex min-w-0 flex-wrap items-center gap-3 border-b border-rule px-4 py-2 text-[12px]">
          {files.length > 0 && <>
            <select aria-label="Changed file" value={selected} onChange={(e) => move(Number(e.target.value))}
              className="min-w-0 flex-1 truncate rounded-md bg-surface-field px-2 py-1 font-mono">
              {files.map((file, i) => <option key={i} value={i}>{sanitize(file.path,"strict").text}</option>)}
            </select>
            <button type="button" disabled={selected <= 0} className="disabled:opacity-35" onClick={() => move(selected-1)} title="Previous file ([)">Previous</button>
            <button type="button" disabled={selected >= files.length-1} className="disabled:opacity-35" onClick={() => move(selected+1)} title="Next file (])">Next</button>
            {files.some((f) => f.test) && files.some((f) => !f.test) && <>
              <button type="button" title="First implementation file (i)" onClick={() => move(files.findIndex((f) => !f.test))}>Implementation</button>
              <button type="button" title="First test file (t)" onClick={() => move(files.findIndex((f) => f.test))}>Test</button>
            </>}
          </>}
          {failure !== null ? <button type="button" title="Go to failing line (f)" className="font-medium underline underline-offset-2" onClick={() => jump(failure)}>
            {reproduced ? "Original failure" : "Failing line"}
          </button> : (reproduced || item.failures?.length) ? <span className="text-muted">Failure location unavailable in this diff</span> : null}
        </div>
        <div className="slim-scroll min-h-0 min-w-0 flex-1 overflow-auto p-4" tabIndex={0} aria-label="Changed lines">
          {item.truncated && <p className="text-[12px] text-muted">{item.omitted_files} more files omitted from the file list</p>}
          <DiffText {...{diff,showIds,lines,flags,index,notes,edit,target}} />
        </div>
        {point && file && <form onSubmit={(e) => { e.preventDefault(); save(draft); }}
          className="space-y-2 border-t border-rule px-4 py-3 text-[12px]">
          <label className="block truncate" htmlFor="review-note">Note · {sanitize(file.path, "strict").text} · {point.side === "base" ? "old" : "new"} line {point.line}</label>
          <textarea id="review-note" autoFocus rows={2} maxLength={3000} value={draft} onChange={(e) => setDraft(e.target.value)}
            className="block w-full resize-none rounded-md bg-surface-field px-2 py-1.5" />
          <div className="flex items-center gap-3">
            <span className="mr-auto text-muted">{saveError ? "Storage unavailable. Copy your note before closing." : "Private to this window and revision"}</span>
            {notes.has(lineKey(file, point)) && <button type="button" className="text-danger" onClick={() => save("")}>Delete note</button>}
            <button type="button" onClick={() => setEditing(null)}>Cancel</button>
            <button type="submit" className={SECONDARY_PILL} disabled={!draft.trim()}>Save note</button>
          </div>
        </form>}
      </div>
    </dialog>
  );
}

function DiffAction({ diffState, onViewDiff }: Pick<DiffPanelProps, "diffState" | "onViewDiff">): ReactElement {
  if (diffState?.kind === "no_snapshot") {
    return <p className="text-[12px] text-muted">{sanitize(honestyLineForNoSnapshot(diffState.reason), "strict").text}</p>;
  }
  // Keep the same launcher mounted during a fetch so closing the modal
  // returns keyboard focus to the button that opened it.
  const loading = diffState?.kind === "loading";
  return (
    <button type="button" data-diff-action="view" aria-haspopup="dialog" aria-disabled={loading}
      onClick={loading ? undefined : onViewDiff} className={SECONDARY_PILL}>
      {loading ? (
        <span role="status" className="flex items-center gap-1.5 text-[12px] text-muted">
          <IconSpinner size={12} strokeWidth={ICON_STROKE} aria-hidden="true" className="animate-spin text-live motion-reduce:animate-none" />
          loading diff…
        </span>
      ) : "View diff"}
    </button>
  );
}

export interface DiffPanelProps {
  readonly comparison?: ComparisonControl | undefined;
  readonly showVerification?: boolean;
  readonly onReuseChecks?: ((commands: string[]) => void) | undefined;
  readonly item: WorkspaceSnapshottedItem;
  /** `undefined` means idle -- `fetch_turn_diff` has never been dispatched for this
   * `(session, turn)` (`runtime/diffs.ts`'s own map: absence, not a fourth enum member, is
   * idle). Looked up by the caller (`Transcript.tsx`'s `DiffRenderContext`), never by this
   * component -- it holds no session id and reads no store (Global Constraint 14). */
  readonly diffState: DiffFetchState | undefined;
  /** Issues `fetch_turn_diff` for this item's own turn. Safe to call more than once -- the
   * store's own dedup (`runtime/diffs.ts`'s `shouldIssueDiffFetch`) serves every call after the
   * first from `diffState` instead of re-issuing. */
  readonly onViewDiff: () => void;
}

export interface DiffPanelViewProps extends DiffPanelProps {
  /** Whether the inline file list is open. */
  readonly expanded: boolean;
  readonly onToggle: () => void;
  readonly onDismissReview?: (() => void) | undefined;
}

/** Both the inline list and review content can be rendered in static tests. */
export function DiffPanelView({ item, comparison, diffState, onViewDiff, expanded, onToggle, onDismissReview, onReuseChecks, showVerification = true }: DiffPanelViewProps): ReactElement {
  const collapsedLine = sanitize(diffCollapsedLine(item), "strict").text;
  const collapsible = item.status.status === "captured" && item.files.length > 0;

  return (
    <div data-chat-kind="workspace_snapshotted" data-vcs-status={item.status.status} className="flex flex-col gap-1.5">
      {showVerification && item.verification !== undefined ? <VerificationCard evidence={item.verification} onReuse={onReuseChecks} /> : null}
      {collapsible ? (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <button
            type="button"
            data-diff-toggle={expanded ? "expanded" : "collapsed"}
            aria-expanded={expanded}
            onClick={onToggle}
            className="tnum flex items-center gap-1 text-[12px] text-muted transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:text-body"
          >
            {expanded ? (
              <IconChevronDown size={12} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0" />
            ) : (
              <IconChevronRight size={12} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0" />
            )}
            {collapsedLine}
          </button>
          <DiffAction diffState={diffState} onViewDiff={onViewDiff} />
        </div>
      ) : (
        <p className="tnum text-[12px] text-muted">{collapsedLine}</p>
      )}
      {item.truncated ? (
        <p className="text-[11px] text-muted">manifest truncated — {item.omitted_files} more file(s) not shown</p>
      ) : null}
      {collapsible && expanded ? fileList(item.files) : null}
      {onDismissReview && diffState?.kind === "loaded" ? (
        <DiffReview item={item} comparison={comparison} diff={diffState.diff} onDismiss={onDismissReview} />
      ) : null}
    </div>
  );
}

/** Opening the file list is independent of requesting the full diff. */
export function DiffPanel({ item, comparison, diffState, onViewDiff, onReuseChecks, showVerification = true }: DiffPanelProps): ReactElement {
  const [expanded, setExpanded] = useState(false);
  const [reviewing, setReviewing] = useState(false);
  return (
    <DiffPanelView
      comparison={comparison}
      item={item}
      onReuseChecks={onReuseChecks}
      showVerification={showVerification}
      diffState={diffState}
      onViewDiff={() => {
        setReviewing(true);
        if (!diffState) onViewDiff();
      }}
      onDismissReview={reviewing ? () => setReviewing(false) : undefined}
      expanded={expanded}
      onToggle={() => setExpanded((was) => !was)}
    />
  );
}
