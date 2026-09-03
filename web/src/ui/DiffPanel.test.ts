// `DiffPanel.tsx`'s own pure functions (diffs-plan.md Task 12): the line classifier, the §3.4/
// §5.5 honesty sentences, and the sanitizer's own application to diff text. No DOM, no renderer
// (Global Constraint 13, `vitest.config.ts`'s own `environment: "node"` ruling) -- `DiffPanel`/
// `DiffText`/`DiffFetchArea` themselves hold `useState` and are exercised by Task 13's Playwright
// suite instead, the same split `ui/ModelChip.test.ts` already established for a stateful `ui/`
// component (its menu state machine is pure functions tested directly; the component itself,
// which calls `useState`, is never invoked as a plain function in that file either).
import { describe, expect, it } from "vitest";

import { classifyDiffLines, diffCollapsedLine, honestyLineForNoSnapshot } from "./DiffPanel";
import type { WorkspaceSnapshottedItem } from "./DiffPanel";
import { sanitize } from "../runtime/store";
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
