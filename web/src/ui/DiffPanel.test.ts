// `DiffPanel.tsx`'s own pure functions (diffs-plan.md Task 12): the line classifier, the §3.4/
// §5.5 honesty sentences, and the sanitizer's own application to diff text. No DOM (Global
// Constraint 13, `vitest.config.ts`'s own `environment: "node"` ruling). `DiffPanel` itself holds
// one `useState` -- the expanded flag -- and is only ever rendered COLLAPSED here; its markup is
// `DiffPanelView`, a hook-free function of its props, which `react-dom/server`'s
// `renderToStaticMarkup` (a renderer that needs no DOM; `ui/Composer.test.ts` and `ui/App.test.ts`
// use the same pattern, `createElement` and no JSX because this file is `.ts`) renders in BOTH
// states below. The click-through (expand, "View diff", the real request) is Task 13's Playwright
// suite.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { DIFF_LINE_CLASS, DiffPanel, DiffPanelView, classifyDiffLines, deltaFigureOf, diffCollapsedLine, honestyLineForNoSnapshot } from "./DiffPanel";
import type { DiffLineKind, WorkspaceSnapshottedItem } from "./DiffPanel";
import { findFailure, indexReview, lineKey, reviewKey } from "./reviewLines";
import { sanitize } from "../runtime/store";
import type { DiffFetchState } from "../runtime/store";
import type { FileChange } from "../wire/generated/FileChange";
import type { NoSnapshotReason } from "../wire/generated/NoSnapshotReason";
import type { VcsStatus } from "../wire/generated/VcsStatus";

function fileChange(path: string, added: number | null, removed: number | null): FileChange {
  return { path, previous_path: null, status: "modified", added, removed };
}

function snapshotItem(status: VcsStatus, files: FileChange[] = [], added: number | null = 0, removed: number | null = 0): WorkspaceSnapshottedItem {
  return {
    kind: "workspace_snapshotted",
    turn: 1 as never,
    status,
    files,
    truncated: false,
    omitted_files: 0,
    added,
    removed,
  };
}

describe("classifyDiffLines -- position-tracked, not prefix-only (diffs-plan.md Task 12's named bug)", () => {
  it("a line starting with '--' INSIDE a hunk body classifies as content (remove), never as a header", () => {
    const diff = [
      "diff --git a/list.md b/list.md",
      "index aaaaaaa..bbbbbbb 100644",
      "--- a/list.md",
      "+++ b/list.md",
      "@@ -1,2 +1,2 @@",
      "-- item one",
      "+- item two",
      " trailing context",
      "\\ No newline at end of file",
    ].join("\n");

    const lines = classifyDiffLines(diff);

    expect(lines).toEqual([
      { text: "diff --git a/list.md b/list.md", kind: "header" },
      { text: "index aaaaaaa..bbbbbbb 100644", kind: "header" },
      { text: "--- a/list.md", kind: "header" },
      { text: "+++ b/list.md", kind: "header" },
      { text: "@@ -1,2 +1,2 @@", kind: "hunk" },
      // The classic bug: this line starts with "--" but is INSIDE the hunk body -- it must
      // classify by its own leading "-" alone (removed content), never as a "---"-style header.
      { text: "-- item one", kind: "remove" },
      { text: "+- item two", kind: "add" },
      { text: " trailing context", kind: "context" },
      { text: "\\ No newline at end of file", kind: "no_newline" },
    ]);
  });

  it("a second file's 'diff --git' line resets the header zone -- its own '---'/'+++' are headers again, not leaked body state", () => {
    const diff = [
      "diff --git a/one.txt b/one.txt",
      "--- a/one.txt",
      "+++ b/one.txt",
      "@@ -1 +1 @@",
      "-old",
      "+new",
      "diff --git a/two.txt b/two.txt",
      "--- a/two.txt",
      "+++ b/two.txt",
      "@@ -1 +1 @@",
      "-old2",
      "+new2",
    ].join("\n");

    const lines = classifyDiffLines(diff);
    const kinds = lines.map((l) => l.kind);

    expect(kinds).toEqual(["header", "header", "header", "hunk", "remove", "add", "header", "header", "header", "hunk", "remove", "add"]);
  });

  it("a 'Binary files ... differ' line (no hunk at all for that file) stays a header, never falls into body classification", () => {
    const diff = ["diff --git a/img.png b/img.png", "index 111..222 100644", "Binary files a/img.png and b/img.png differ"].join("\n");
    expect(classifyDiffLines(diff)).toEqual([
      { text: "diff --git a/img.png b/img.png", kind: "header" },
      { text: "index 111..222 100644", kind: "header" },
      { text: "Binary files a/img.png and b/img.png differ", kind: "header" },
    ]);
  });

  it("an empty string classifies to no lines at all", () => {
    expect(classifyDiffLines("")).toEqual([]);
  });
});

describe("review locations", () => {
  const lines = classifyDiffLines([
    'diff --git a/test.py b/test.py', '--- a/test.py', '+++ b/test.py',
    '@@ -2 +2 @@', '-old', '+new',
    'diff --git a/tests/test.py b/tests/test.py', '--- a/tests/test.py', '+++ b/tests/test.py',
    '@@ -2 +2 @@', '-old', '+new',
    '@@ -25,2 +26,3 @@', ' context', '+extra', '-before', '+after',
  ].join("\n"));
  const index = indexReview(lines);

  it("keeps both hunk counters and chooses the most specific path", () => {
    expect(index.locations.get(15)).toEqual({ file: 1, line: 26, side: "base" });
    expect(index.locations.get(16)).toEqual({ file: 1, line: 28, side: "head" });
    expect(findFailure(index, ['  File "/work/tests/test.py", line 2, in test_math'])).toBe(11);
    expect(findFailure(index, ['  File "tests/test.py", line 28'])).toBe(16);
    expect(findFailure(index, ['  File "tests/test.py", line 21'])).toBeNull();
    expect(findFailure(index, ['  File "mytest.py", line 2'])).toBeNull();
  });

  it("decodes quoted Git headers and accepts Cargo panic locations", () => {
    const quoted = indexReview(classifyDiffLines([
      'diff --git a/demo.rs b/demo.rs', '--- /dev/null', '+++ "b/tests/caf\\303\\251.rs"',
      '@@ -0,0 +1 @@', '+assert!(false);',
    ].join("\n")));
    expect(quoted.files[0]?.path).toBe("tests/café.rs");
    expect(findFailure(quoted, ["thread 'demo' (42) panicked at tests/café.rs:1:5:"])).toBe(4);
  });

  it("keeps the two sides of a line and different revisions separate", () => {
    const file = { path: "test.py", start: 0, test: true };
    const line = { file: 0, line: 2 };
    expect(lineKey(file, {...line, side:"base"})).not.toBe(lineKey(file, {...line, side:"head"}));
    const snapshot = (head: string) => snapshotItem({
      status: "captured", root: "/proj", base: "a".repeat(40) as never, head: head.repeat(40) as never,
    });
    expect(reviewKey(snapshot("b"))).not.toBe(reviewKey(snapshot("c")));
  });
});

describe("the sanitizer fires on diff text before this module ever classifies it (Global Constraint 20)", () => {
  it("a U+202E bidi override inside a diff line is escaped to its ⟨U+202E⟩ marker, and the flag is raised", () => {
    const raw = ["diff --git a/rm.sh b/rm.sh", "--- a/rm.sh", "+++ b/rm.sh", "@@ -1 +1 @@", "+rm ‮foo.txt"].join("\n");
    const { text: safe, flags } = sanitize(raw, "strict");

    expect(flags.bidi).toBe(true);
    expect(safe).toContain("⟨U+202E⟩");
    expect(safe).not.toContain("‮");

    // The exact pipeline `DiffText` runs: sanitize THEN classify -- the marker survives into the
    // classified add-line verbatim, and the line is still classified by its own leading "+",
    // unaffected by the substitution.
    const lines = classifyDiffLines(safe);
    const added = lines.find((l) => l.kind === "add");
    expect(added?.text).toContain("⟨U+202E⟩");
  });
});

describe("diffCollapsedLine -- one sentence per §3.4 honesty state", () => {
  it("Captured, non-empty manifest: 'N files changed, +A -R'", () => {
    const item = snapshotItem({ status: "captured", root: "/proj", base: "a".repeat(40) as never, head: "b".repeat(40) as never }, [
      fileChange("src/lib.rs", 3, 1),
    ], 3, 1);
    expect(diffCollapsedLine(item)).toBe("1 file changed, +3 -1");
  });

  it("Captured, non-empty manifest, plural files", () => {
    const item = snapshotItem(
      { status: "captured", root: "/proj", base: "a".repeat(40) as never, head: "b".repeat(40) as never },
      [fileChange("a", 1, 0), fileChange("b", 0, 2)],
      1,
      2,
    );
    expect(diffCollapsedLine(item)).toBe("2 files changed, +1 -2");
  });

  it("Captured, non-empty manifest, an all-binary aggregate renders 'binary' -- never '?', never a lying 0 (defect fix)", () => {
    const item = snapshotItem(
      { status: "captured", root: "/proj", base: "a".repeat(40) as never, head: "b".repeat(40) as never },
      [fileChange("img.png", null, null)],
      null,
      null,
    );
    expect(diffCollapsedLine(item)).toBe("1 file changed — binary");
  });

  it("Captured, empty manifest: a positive statement, not an absent panel", () => {
    const item = snapshotItem({ status: "captured", root: "/proj", base: "a".repeat(40) as never, head: "b".repeat(40) as never }, [], 0, 0);
    expect(diffCollapsedLine(item)).toBe("no file changes this turn");
  });

  it("NoRepository: names the reason, no root fabricated (the wire variant carries none)", () => {
    const item = snapshotItem({ status: "no_repository" });
    expect(diffCollapsedLine(item)).toBe("diffs need a git repository — this workspace is not one");
  });

  it("GitUnavailable: names the reason", () => {
    const item = snapshotItem({ status: "git_unavailable", detail: "no such file" });
    expect(diffCollapsedLine(item)).toBe("git was not found on PATH, so changes cannot be shown");
  });

  it("Timeout: names the stage", () => {
    const item = snapshotItem({ status: "timeout", stage: "baseline" });
    expect(diffCollapsedLine(item)).toBe("capturing this turn's changes took too long and was stopped (baseline)");
  });

  it("Failed: names the stage and git's own stderr, unaltered", () => {
    const item = snapshotItem({ status: "failed", stage: "head", detail: "fatal: not a valid object name" });
    expect(diffCollapsedLine(item)).toBe("capturing this turn's changes failed (head): fatal: not a valid object name");
  });
});

describe("honestyLineForNoSnapshot -- §5.5's three NoSnapshotReason sentences", () => {
  it("no_such_turn", () => {
    const reason: NoSnapshotReason = { reason: "no_such_turn" };
    expect(honestyLineForNoSnapshot(reason)).toBe("this turn is unknown to the daemon — its diff cannot be found");
  });

  it("not_captured reuses the SAME VcsStatus sentence as the item's own collapsed row -- one fact, one wording", () => {
    const reason: NoSnapshotReason = { reason: "not_captured", status: { status: "timeout", stage: "manifest" } };
    expect(honestyLineForNoSnapshot(reason)).toBe("capturing this turn's changes took too long and was stopped (manifest)");
  });

  it("refs_missing", () => {
    const reason: NoSnapshotReason = { reason: "refs_missing" };
    expect(honestyLineForNoSnapshot(reason)).toBe("the git refs this diff depended on are gone, so the text can no longer be derived");
  });
});

// ---------------------------------------------------------------------------------------
// The macOS restyle (docs/plans/ui-mac-native-plan.md, T7): the per-file `+N −M` column, the diff
// `<pre>`'s look, and the hooks the e2e suite (`tests/e2e/diff.spec.ts`) reads.
// ---------------------------------------------------------------------------------------

describe("deltaFigureOf -- the per-file `+N −M` column: a word or the known figures, never a '?'", () => {
  it("a known pair prints as +N and −M (U+2212, the typographic minus)", () => {
    expect(deltaFigureOf(3, 1)).toEqual({ binary: false, added: "+3", removed: "−1" });
  });

  it("a genuine zero is the truth and IS printed -- a file with no removals reads −0, not nothing", () => {
    expect(deltaFigureOf(4, 0)).toEqual({ binary: false, added: "+4", removed: "−0" });
    expect(deltaFigureOf(0, 0)).toEqual({ binary: false, added: "+0", removed: "−0" });
  });

  it("both counts unknown (git's numstat '-' column) is the word 'binary' and no figure at all -- the '+? −?' defect fix", () => {
    expect(deltaFigureOf(null, null)).toEqual({ binary: true, added: null, removed: null });
  });

  it("one side unknown (cannot occur on the wire, but must not lie if it does) omits that side -- never '?', never a defaulted 0", () => {
    expect(deltaFigureOf(5, null)).toEqual({ binary: false, added: "+5", removed: null });
    expect(deltaFigureOf(null, 2)).toEqual({ binary: false, added: null, removed: "−2" });
  });

  it("no outcome ever contains a question mark", () => {
    for (const [a, r] of [[1, 2], [0, 0], [null, null], [3, null], [null, 3]] as const) {
      expect(JSON.stringify(deltaFigureOf(a, r))).not.toContain("?");
    }
  });
});

describe("DIFF_LINE_CLASS -- added lines on tint-good, removed on tint-bad, structure greyscale", () => {
  it("is a total record over every line kind", () => {
    const kinds: DiffLineKind[] = ["header", "hunk", "add", "remove", "context", "no_newline"];
    expect(Object.keys(DIFF_LINE_CLASS).sort()).toEqual([...kinds].sort());
  });

  it("added lines carry bg-tint-good and removed lines bg-tint-bad (the T7 brief)", () => {
    expect(DIFF_LINE_CLASS.add).toContain("bg-tint-good");
    expect(DIFF_LINE_CLASS.remove).toContain("bg-tint-bad");
  });

  it("no line kind is coloured by the accent or by a retired heat/steel name -- the colour roles keep structure greyscale", () => {
    for (const kind of Object.keys(DIFF_LINE_CLASS) as DiffLineKind[]) {
      expect(DIFF_LINE_CLASS[kind]).not.toMatch(/accent|heat|steel|text-bad|bg-bad/);
    }
  });
});

const CAPTURED: VcsStatus = { status: "captured", root: "/proj", base: "a".repeat(40) as never, head: "b".repeat(40) as never };

function capturedItem(files: FileChange[]): WorkspaceSnapshottedItem {
  const added = files.every((f) => f.added !== null) ? files.reduce((n, f) => n + (f.added ?? 0), 0) : null;
  const removed = files.every((f) => f.removed !== null) ? files.reduce((n, f) => n + (f.removed ?? 0), 0) : null;
  return snapshotItem(CAPTURED, files, added, removed);
}

function renderView(item: WorkspaceSnapshottedItem, over: { expanded?: boolean; diffState?: DiffFetchState | undefined } = {}): string {
  return renderToStaticMarkup(
    createElement(DiffPanelView, {
      item,
      diffState: over.diffState,
      onViewDiff: () => undefined,
      expanded: over.expanded ?? false,
      onDismissReview: over.diffState?.kind === "loaded" ? () => undefined : undefined,
      onToggle: () => undefined,
    }),
  );
}

const DIFF_TEXT = ["diff --git a/hello.txt b/hello.txt", "--- a/hello.txt", "+++ b/hello.txt", "@@ -1 +1 @@", "-old line", "+new line", " kept line"].join("\n");

function loaded(text: string): DiffFetchState {
  return { kind: "loaded", diff: { text, truncated: false, omittedFiles: 0, totalBytes: text.length } as never };
}

describe("DiffPanelView -- the hooks `tests/e2e/diff.spec.ts` reads survive the restyle", () => {
  it("collapsed: data-chat-kind, data-vcs-status, data-diff-toggle=collapsed, the '1 file changed' sentence, and nothing expanded", () => {
    const markup = renderView(capturedItem([fileChange("src/lib.rs", 3, 1)]));
    expect(markup).toContain('data-chat-kind="workspace_snapshotted"');
    expect(markup).toContain('data-vcs-status="captured"');
    expect(markup).toContain('data-diff-toggle="collapsed"');
    expect(markup).toContain("1 file changed, +3 -1");
    expect(markup).not.toContain("<ul");
    expect(markup).not.toContain("<pre");
    expect(markup).toContain('data-diff-action="view"');
  });

  it("the stateful DiffPanel starts collapsed", () => {
    const markup = renderToStaticMarkup(
      createElement(DiffPanel, { item: capturedItem([fileChange("a.txt", 1, 0)]), diffState: undefined, onViewDiff: () => undefined }),
    );
    expect(markup).toContain('data-diff-toggle="collapsed"');
  });

  it("expanded: data-diff-toggle=expanded, the file path, and the idle 'View diff' control (data-diff-action=view)", () => {
    const markup = renderView(capturedItem([fileChange("hello.txt", 1, 0)]), { expanded: true });
    expect(markup).toContain('data-diff-toggle="expanded"');
    expect(markup).toContain("hello.txt");
    expect(markup).toMatch(/<button[^>]*data-diff-action="view"[^>]*>View diff<\/button>/);
    // No diff text has been asked for yet, so there is no <pre> -- the e2e spec locates the diff
    // text by `row.locator("pre")`, which must resolve to exactly one element once it loads.
    expect(markup).not.toContain("<pre");
  });

  it("a non-captured status renders its honest sentence and NO control at all (§3.4: 'No control')", () => {
    const markup = renderView(snapshotItem({ status: "no_repository" }));
    expect(markup).toContain('data-vcs-status="no_repository"');
    expect(markup).toContain("diffs need a git repository");
    expect(markup).not.toContain("data-diff-toggle");
    expect(markup).not.toContain("data-diff-action");
  });

  it("an empty captured manifest is a positive statement with no expand control", () => {
    const markup = renderView(snapshotItem(CAPTURED, [], 0, 0));
    expect(markup).toContain("no file changes this turn");
    expect(markup).not.toContain("data-diff-toggle");
  });
});

describe("DiffPanelView -- the file rows: path in mono, +N green, −M red, 'binary' for unknown counts", () => {
  const expanded = (files: FileChange[]) => renderView(capturedItem(files), { expanded: true });

  it("each row is the path in font-mono 12px with +N in text-good and −M in text-danger", () => {
    const markup = expanded([fileChange("src/lib.rs", 3, 1)]);
    expect(markup).toMatch(/<ul class="[^"]*font-mono[^"]*text-\[12px\][^"]*">/);
    expect(markup).toContain("src/lib.rs");
    expect(markup).toContain('<span class="text-good">+3</span>');
    expect(markup).toContain('<span class="text-danger">−1</span>');
  });

  it("a binary file says 'binary' and prints no figure and no question mark", () => {
    const markup = expanded([fileChange("img.png", null, null)]);
    expect(markup).toContain(">binary<");
    expect(markup).not.toContain("text-good");
    expect(markup).not.toContain("text-danger");
    expect(markup).not.toContain("?");
  });

  it("file paths cross the sanitizer (Constraint 20): a bidi override in a path is escaped, not rendered", () => {
    const markup = expanded([fileChange("evil‮txt.sh", 1, 0)]);
    expect(markup).not.toContain("‮");
    expect(markup).toContain("⟨U+202E⟩");
  });
});

describe("DiffPanelView -- the resolved diff text: ONE font-mono <pre> on the well, tinted add/remove lines", () => {
  const withDiff = (diffState: DiffFetchState) => renderView(capturedItem([fileChange("hello.txt", 1, 1)]), { expanded: true, diffState });

  it("renders exactly one <pre>, rounded 8px on bg-surface-well in font-mono 12px", () => {
    const markup = withDiff(loaded(DIFF_TEXT));
    expect(markup.match(/<pre\b/g)).toHaveLength(1);
    const pre = markup.match(/<pre[^>]*>/)![0];
    for (const token of ["rounded-[8px]", "bg-surface-well", "font-mono", "text-[12px]"]) {
      expect(pre).toContain(token);
    }
    expect(pre).not.toContain("font-label");
  });

  it("added lines are bg-tint-good, removed lines bg-tint-bad, and the @@ hunk line is not the accent", () => {
    const markup = withDiff(loaded(DIFF_TEXT));
    expect(markup).toMatch(/<div [^>]*bg-tint-good[^>]*>(?:(?!<\/div>).)*\+new line<\/span>/);
    expect(markup).toMatch(/<div [^>]*bg-tint-bad[^>]*>(?:(?!<\/div>).)*-old line<\/span>/);
    expect(markup).toMatch(/<div [^>]*bg-surface-field[^>]*><span [^>]*>@@ -1 \+1 @@<\/span>/);
    expect(markup).not.toContain("accent");
  });

  it("diff text is sanitized before it is classified: a bidi override renders as its ⟨U+202E⟩ marker, with the notice", () => {
    const markup = withDiff(loaded(["diff --git a/x b/x", "@@ -1 +1 @@", "+rm ‮foo"].join("\n")));
    expect(markup).not.toContain("‮");
    expect(markup).toContain("⟨U+202E⟩");
    expect(markup).toContain('data-sanitize-flag="escaped"');
  });

  it("loading: a polite status line with the spinner (--live), not an accent-coloured word", () => {
    const markup = withDiff({ kind: "loading" });
    expect(markup).toMatch(/<span role="status"[^>]*>/);
    expect(markup).toContain("loading diff…");
    expect(markup).toContain("text-live");
    expect(markup).not.toContain("text-accent");
  });

  it("no_snapshot: its permanent honest sentence, and no control", () => {
    const markup = withDiff({ kind: "no_snapshot", reason: { reason: "refs_missing" } });
    expect(markup).toContain("the git refs this diff depended on are gone");
    expect(markup).not.toContain("data-diff-action");
  });

  it("no_snapshot's sentence is sanitized too: it can embed git's own stderr (Constraint 20)", () => {
    const markup = withDiff({
      kind: "no_snapshot",
      reason: { reason: "not_captured", status: { status: "failed", stage: "head", detail: "fatal: bad ‮path" } },
    });
    expect(markup).not.toContain("‮");
    expect(markup).toContain("⟨U+202E⟩");
  });
});

describe("DiffPanelView -- the look carries no retired class names and no uppercase eyebrows", () => {
  it("across collapsed, expanded and loaded states: no heat/steel/bad aliases, no uppercase, no letter-spacing, no label face on code", () => {
    const item = capturedItem([fileChange("a.txt", 2, 1), fileChange("b.png", null, null)]);
    const states = [
      renderView(item),
      renderView(item, { expanded: true }),
      renderView(item, { expanded: true, diffState: loaded(DIFF_TEXT) }),
      renderView(item, { expanded: true, diffState: { kind: "loading" } }),
    ];
    for (const markup of states) {
      expect(markup).not.toMatch(/(?:text|bg|border)-(?:heat|steel|bad)\b/);
      expect(markup).not.toMatch(/\buppercase\b/);
      expect(markup).not.toContain("tracking-");
      expect(markup).not.toContain("font-label");
    }
  });
});

describe("verification beside the turn diff", () => {
  type Evidence = NonNullable<WorkspaceSnapshottedItem["verification"]>;
  const tree = "a".repeat(40) as never;
  const evidence: Evidence = {
    end: "completed", historical: false, cwd: "/repo", head_tree: tree,
    checks: [{
      command: "cargo test", step: { turn: 1 as never, step: 2 },
      process: { kind: "exited", code: 0 }, before: tree, after: tree, verdict: { status: "passed" },
    }],
  };
  function render(change: Partial<Evidence> = {}): string {
    return renderView({ ...capturedItem([]), verification: { ...evidence, ...change } });
  }

  it("shows the command, cwd, process status and content identity for a verified patch", () => {
    const html = render();
    for (const fact of ['data-verification="passed"', "cargo test", "/repo", "Exit 0", "tree aaaaaaaa", "At turn end"]) {
      expect(html).toContain(fact);
    }
  });

  it("separates budget, interruption and historical results from current completion", () => {
    for (const end of ["aborted", "max_steps", "error", "interrupted", null] as const) {
      expect(render({ end })).not.toContain('data-verification="passed"');
    }
    expect(render({ end: "max_steps" })).toContain("Step budget exhausted");
    expect(render({ historical: true })).toContain('data-verification="historical"');
    expect(render({ historical: true })).not.toContain("text-good");
  });

  it("shows why a zero exit was inconclusive and never gives partial success a green mark", () => {
    const check = evidence.checks[0]!;
    const html = render({ checks: [check, {
      ...check, command: "cargo fmt --check", verdict: { status: "unavailable", reason: "concurrent_work" },
    }] });
    expect(html).toContain("Another turn or tool");
    expect(html).toContain("1/2 passed");
    expect(html).not.toContain("text-good");
    const failed = render({ checks: [{ ...check, process: { kind: "timed_out" }, verdict: { status: "failed" } }] });
    expect(failed).toContain("Timed out");
    expect(failed).toContain("Blocked by failed checks");
  });
});
