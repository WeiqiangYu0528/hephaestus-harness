// `rewindModel.ts`'s pure decisions (the T1c brief, 2026-10-06), with no DOM (Global Constraint 13,
// `vitest.config.ts`'s `environment: "node"` ruling): when the message actions and the header's
// "Fork session" are enabled and what they say when they are not, the rewind dialog's words, the
// restore banner's undo/redo states and its file list, where the fork divider sits in a transcript,
// and where a message's menu opens.
import { describe, expect, it } from "vitest";

import type { ChatItem, RestoreMemory } from "../runtime/store";
import { NO_SNAPSHOT_SENTENCE } from "../runtime/store";
import type { FileChange } from "../wire/generated/FileChange";
import type { RestoreSummary } from "../wire/generated/RestoreSummary";
import type { SessionId } from "../wire/generated/SessionId";
import type { TurnId } from "../wire/generated/TurnId";
import {
  FILE_LIST_LIMIT,
  NO_SNAPSHOT_TOOLTIP,
  REWIND_BODY,
  REWIND_TITLE,
  WAIT_FOR_TURN_TOOLTIP,
  capturedRoots,
  forkDividerIndex,
  forkDividerText,
  forkSessionAction,
  menuPlacement,
  messageActionsFor,
  messageMenuItems,
  restoreBannerFor,
  restoredCount,
  rewindScopeLine,
} from "./rewindModel";

const turn = (value: number): TurnId => value as TurnId;

// ---------------------------------------------------------------------------------------
// The enable/disable table.
// ---------------------------------------------------------------------------------------

describe("messageActionsFor -- the brief's enable/disable table, every cell", () => {
  it("idle with a captured snapshot: both are enabled and carry no tooltip", () => {
    const states = messageActionsFor({ turnRunning: false, snapshotCaptured: true });
    expect(states.fork).toEqual({ enabled: true, tooltip: null });
    expect(states.rewind).toEqual({ enabled: true, tooltip: null });
  });

  it("idle with no captured snapshot: fork is enabled, rewind is disabled and says why in the brief's words", () => {
    const states = messageActionsFor({ turnRunning: false, snapshotCaptured: false });
    expect(states.fork.enabled).toBe(true);
    expect(states.rewind).toEqual({
      enabled: false,
      tooltip: "No snapshot for this turn. The project is not a git repository, or the turn did not finish.",
    });
  });

  it("a running turn disables BOTH, with `Wait for the turn to finish`, whether or not a snapshot was captured", () => {
    for (const snapshotCaptured of [true, false]) {
      const states = messageActionsFor({ turnRunning: true, snapshotCaptured });
      expect(states.fork).toEqual({ enabled: false, tooltip: "Wait for the turn to finish" });
      expect(states.rewind).toEqual({ enabled: false, tooltip: "Wait for the turn to finish" });
    }
  });

  it("the tooltip is the daemon's own no-snapshot sentence -- one fact, one sentence, before a click and after it", () => {
    expect(NO_SNAPSHOT_TOOLTIP).toBe(NO_SNAPSHOT_SENTENCE);
    expect(WAIT_FOR_TURN_TOOLTIP).toBe("Wait for the turn to finish");
  });

  it("the header's Fork session is enabled when idle and disabled, with the same tooltip, while a turn runs", () => {
    expect(forkSessionAction(false)).toEqual({ enabled: true, tooltip: null });
    expect(forkSessionAction(true)).toEqual({ enabled: false, tooltip: "Wait for the turn to finish" });
  });
});

describe("messageMenuItems -- the two items, in order, with the brief's names", () => {
  it("is `Fork from here` then `Rewind to here…` (the real ellipsis character)", () => {
    const items = messageMenuItems(messageActionsFor({ turnRunning: false, snapshotCaptured: true }));
    expect(items.map((item) => item.id)).toEqual(["fork", "rewind"]);
    expect(items.map((item) => item.label)).toEqual(["Fork from here", "Rewind to here…"]);
  });

  it("carries each item's enabled state and tooltip straight from the table", () => {
    const items = messageMenuItems(messageActionsFor({ turnRunning: false, snapshotCaptured: false }));
    expect(items.map((item) => item.enabled)).toEqual([true, false]);
    expect(items.map((item) => item.tooltip)).toEqual([null, NO_SNAPSHOT_SENTENCE]);
  });
});

describe("capturedRoots -- which turns the client holds a captured snapshot for", () => {
  const snapshot = (forTurn: number, status: Extract<ChatItem, { kind: "workspace_snapshotted" }>["status"]): ChatItem => ({
    kind: "workspace_snapshotted",
    turn: turn(forTurn),
    status,
    files: [],
    truncated: false,
    omitted_files: 0,
    added: 0,
    removed: 0,
  });
  const captured = (root: string): Extract<ChatItem, { kind: "workspace_snapshotted" }>["status"] => ({
    status: "captured",
    root,
    base: "b" as never,
    head: "h" as never,
  });

  it("maps a turn to the repository root its captured snapshot names", () => {
    const roots = capturedRoots([snapshot(0, captured("/repo")), snapshot(1, captured("/repo"))]);
    expect(roots.get(turn(0))).toBe("/repo");
    expect(roots.get(turn(1))).toBe("/repo");
    expect(roots.has(turn(2))).toBe(false);
  });

  it("holds nothing for a turn whose snapshot was not captured -- every other status, no matter what it says", () => {
    const roots = capturedRoots([
      snapshot(0, { status: "no_repository" }),
      snapshot(1, { status: "git_unavailable", detail: "x" }),
      snapshot(2, { status: "timeout", stage: "capture" as never }),
      snapshot(3, { status: "failed", stage: "capture" as never, detail: "x" }),
    ]);
    expect(roots.size).toBe(0);
  });

  it("ignores every other kind of row, and a turn with no snapshot row at all (it has not ended)", () => {
    const roots = capturedRoots([
      { kind: "user", text: "hi", echo: "confirmed", images: [], turn: turn(0) },
      { kind: "turn_note", turn: turn(0), reason: "error" },
      { kind: "notice", text: "n" },
    ]);
    expect(roots.size).toBe(0);
  });
});

// ---------------------------------------------------------------------------------------
// The rewind dialog's words.
// ---------------------------------------------------------------------------------------

describe("the rewind dialog's copy -- the brief's own words, character for character", () => {
  it("the title is `Rewind to this message?`", () => {
    expect(REWIND_TITLE).toBe("Rewind to this message?");
  });

  it("the body is the brief's paragraph, as one line of prose", () => {
    expect(REWIND_BODY).toBe(
      "Every file changed since this message goes back to how it was then: the agent's edits, command side effects and your own edits. " +
        "Files ignored by .gitignore are left alone. The current state is saved first, so you can undo. " +
        "You continue in a new session; this one stays in the sidebar.",
    );
    expect(REWIND_BODY).not.toContain("\n");
  });

  it("adds the whole-repository line only when the snapshot's root is not the session's folder", () => {
    expect(rewindScopeLine("/work/repo", "/work/repo/packages/app")).toBe("This covers the whole repository at /work/repo, not only this folder.");
    expect(rewindScopeLine("/work/repo", "/work/repo")).toBeNull();
  });

  it("a trailing slash on either side is not a difference", () => {
    expect(rewindScopeLine("/work/repo/", "/work/repo")).toBeNull();
    expect(rewindScopeLine("/work/repo", "/work/repo//")).toBeNull();
  });

  it("says nothing when the turn names no root, and sanitizes the root it does name", () => {
    expect(rewindScopeLine(null, "/work/repo")).toBeNull();
    expect(rewindScopeLine("/work/re‮po", "/work/other")).toBe("This covers the whole repository at /work/re⟨U+202E⟩po, not only this folder.");
  });
});

// ---------------------------------------------------------------------------------------
// The banner.
// ---------------------------------------------------------------------------------------

function change(path: string, overrides: Partial<FileChange> = {}): FileChange {
  return { path, previous_path: null, status: "modified", added: 1, removed: 0, ...overrides };
}

function restore(files: FileChange[], overrides: Partial<RestoreSummary> = {}): RestoreSummary {
  return { session: "s1" as SessionId, label: "L1", files, truncated: false, omitted_files: 0, ...overrides };
}

function memory(files: FileChange[], overrides: { undone?: boolean; restore?: Partial<RestoreSummary>; error?: string | null } = {}): RestoreMemory {
  return {
    fork: "s2" as SessionId,
    restore: restore(files, overrides.restore),
    undone: overrides.undone ?? false,
    error: overrides.error ?? null,
  };
}

const paths = (count: number): FileChange[] => Array.from({ length: count }, (_, i) => change(`src/file-${i}.ts`));

describe("restoreBannerFor -- the sentence and the button, in each state", () => {
  it("a restore says how many files went back and offers Undo", () => {
    const view = restoreBannerFor(memory(paths(3)));
    expect(view.sentence).toBe("3 files restored to how they were before this message.");
    expect(view.action).toBe("undo");
    expect(view.actionLabel).toBe("Undo");
  });

  it("one file reads `1 file restored to how it was` -- not `1 files restored to how they were`", () => {
    expect(restoreBannerFor(memory(paths(1))).sentence).toBe("1 file restored to how it was before this message.");
  });

  it("once undone it says `Undone: N files put back.` and offers Redo", () => {
    const view = restoreBannerFor(memory(paths(3), { undone: true }));
    expect(view.sentence).toBe("Undone: 3 files put back.");
    expect(view.action).toBe("redo");
    expect(view.actionLabel).toBe("Redo");
  });

  it("one file undone is `Undone: 1 file put back.`", () => {
    expect(restoreBannerFor(memory(paths(1), { undone: true })).sentence).toBe("Undone: 1 file put back.");
  });

  it("keeps toggling: restored -> Undo, undone -> Redo, restored again -> Undo", () => {
    const states = [false, true, false, true].map((undone) => restoreBannerFor(memory(paths(2), { undone })).actionLabel);
    expect(states).toEqual(["Undo", "Redo", "Undo", "Redo"]);
  });

  it("zero files is still a sentence, with a plural: `0 files restored ...`", () => {
    expect(restoreBannerFor(memory([])).sentence).toBe("0 files restored to how they were before this message.");
  });

  it("carries the last refusal through, for the banner to say", () => {
    expect(restoreBannerFor(memory(paths(1), { error: "Another session is still working." })).error).toBe("Another session is still working.");
    expect(restoreBannerFor(memory(paths(1))).error).toBeNull();
  });
});

describe("restoredCount -- how many files, and when nobody knows", () => {
  it("is the listed files plus the ones the daemon could not carry", () => {
    expect(restoredCount(restore(paths(20), { truncated: true, omitted_files: 35 }))).toBe(55);
    expect(restoredCount(restore(paths(2)))).toBe(2);
  });

  it("is unknown (null) when the list could not be computed at all: truncated, empty, none omitted -- never a lied-about 0", () => {
    expect(restoredCount(restore([], { truncated: true, omitted_files: 0 }))).toBeNull();
    expect(restoredCount(restore([], { truncated: false, omitted_files: 0 }))).toBe(0);
  });

  it("an unknown count reads as a sentence with no number in either state", () => {
    const unknown = { restore: { truncated: true, omitted_files: 0 } };
    expect(restoreBannerFor(memory([], unknown)).sentence).toBe("Files restored to how they were before this message.");
    expect(restoreBannerFor(memory([], { ...unknown, undone: true })).sentence).toBe("Undone: files put back.");
  });
});

describe("the banner's file list -- the first 20, then `+M more`", () => {
  it("the limit is twenty", () => {
    expect(FILE_LIST_LIMIT).toBe(20);
  });

  it("a short list shows every path in the daemon's order and no `more`", () => {
    const view = restoreBannerFor(memory([change("b.ts"), change("a.ts")]));
    expect(view.paths).toEqual(["b.ts", "a.ts"]);
    expect(view.more).toBe(0);
    expect(view.moreLabel).toBeNull();
  });

  it("exactly twenty shows all twenty and no `more`", () => {
    const view = restoreBannerFor(memory(paths(20)));
    expect(view.paths).toHaveLength(20);
    expect(view.moreLabel).toBeNull();
  });

  it("twenty-three shows the first twenty and `+3 more`", () => {
    const view = restoreBannerFor(memory(paths(23)));
    expect(view.paths).toEqual(paths(20).map((file) => file.path));
    expect(view.more).toBe(3);
    expect(view.moreLabel).toBe("+3 more");
  });

  it("files the daemon could not carry count toward `more`: 20 listed, 35 omitted is `+35 more`; 23 listed, 5 omitted is `+8 more`", () => {
    expect(restoreBannerFor(memory(paths(20), { restore: { truncated: true, omitted_files: 35 } })).moreLabel).toBe("+35 more");
    expect(restoreBannerFor(memory(paths(23), { restore: { truncated: true, omitted_files: 5 } })).moreLabel).toBe("+8 more");
  });

  it("the sentence counts every file, listed or not", () => {
    expect(restoreBannerFor(memory(paths(23), { restore: { truncated: true, omitted_files: 5 } })).sentence).toBe(
      "28 files restored to how they were before this message.",
    );
  });

  it("a list that could not be computed has nothing to disclose", () => {
    const view = restoreBannerFor(memory([], { restore: { truncated: true, omitted_files: 0 } }));
    expect(view.paths).toEqual([]);
    expect(view.moreLabel).toBeNull();
  });

  it("every path is sanitized: a bidi override or a control character becomes a visible marker", () => {
    const view = restoreBannerFor(memory([change("evil‮gnp.exe"), change("a\u001b[31mb")]));
    expect(view.paths).toEqual(["evil⟨U+202E⟩gnp.exe", "a⟨U+001B⟩[31mb"]);
  });
});

// ---------------------------------------------------------------------------------------
// The fork divider.
// ---------------------------------------------------------------------------------------

describe("forkDividerIndex -- where `everything above was copied` sits", () => {
  const rows = (...seqs: (number | undefined)[]): { seq?: number | undefined }[] => seqs.map((seq) => ({ seq }));

  it("goes right after the last row at or before the last copied seq", () => {
    expect(forkDividerIndex(rows(0, 1, 2, 5, 6, 9), 6)).toBe(5);
    expect(forkDividerIndex(rows(0, 1, 2), 2)).toBe(3);
  });

  it("a row whose seq is exactly the last copied one is above the divider, the next one below", () => {
    expect(forkDividerIndex(rows(0, 4, 5), 4)).toBe(2);
  });

  it("with the new session's own rows after the copied ones, the divider stays between them", () => {
    expect(forkDividerIndex(rows(0, 1, 2, 3, 8, 9), 3)).toBe(4);
  });

  it("a client-authored row (no seq) is neither copied nor a reason to move the divider", () => {
    expect(forkDividerIndex(rows(0, 1, undefined, 9), 1)).toBe(2);
    expect(forkDividerIndex(rows(0, 1, 2, undefined), 2)).toBe(3);
  });

  it("is null while no row at or before the cut is on screen yet (nothing above to talk about)", () => {
    expect(forkDividerIndex([], 4)).toBeNull();
    expect(forkDividerIndex(rows(7, 8), 4)).toBeNull();
    expect(forkDividerIndex(rows(undefined), 4)).toBeNull();
  });

  it("while the copied events replay in, the divider rides the tail and settles when they are all there", () => {
    const seen = [0, 1, 2, 3];
    const indices = seen.map((_, i) => forkDividerIndex(rows(...seen.slice(0, i + 1)), 3));
    expect(indices).toEqual([1, 2, 3, 4]);
  });

  it("says `Forked from <name> · everything above was copied`", () => {
    expect(forkDividerText("Fix the login bug")).toBe("Forked from Fix the login bug · everything above was copied");
  });
});

// ---------------------------------------------------------------------------------------
// Where a message's menu opens.
// ---------------------------------------------------------------------------------------

describe("menuPlacement -- opened off the button, kept inside the window", () => {
  const viewport = { width: 1000, height: 800 };
  const size = { width: 184, height: 80 };

  it("opens below the button, right edge to right edge, when there is room", () => {
    const placement = menuPlacement({ top: 100, bottom: 122, right: 600 }, viewport, size);
    expect(placement).toEqual({ left: 600 - 184, top: 122 + 4, bottom: null });
  });

  it("flips above the button when it would not fit below", () => {
    const placement = menuPlacement({ top: 760, bottom: 782, right: 600 }, viewport, size);
    expect(placement.top).toBeNull();
    expect(placement.bottom).toBe(800 - 760 + 4);
  });

  it("stays inside the left edge of the window", () => {
    expect(menuPlacement({ top: 100, bottom: 122, right: 120 }, viewport, size).left).toBe(8);
  });

  it("stays inside the right edge of the window", () => {
    expect(menuPlacement({ top: 100, bottom: 122, right: 1200 }, viewport, size).left).toBe(1000 - 184 - 8);
  });
});
