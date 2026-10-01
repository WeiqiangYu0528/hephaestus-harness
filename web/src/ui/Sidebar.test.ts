import type { ReactNode } from "react";
import { isValidElement } from "react";
import { describe, expect, it } from "vitest";

import { SidebarRow, cwdBasename, isChildSession, relativeTime, seqSpanFor, sidebarHandlers, sidebarRowFields, sortSessionsForDisplay, visibleSessions } from "./Sidebar";
import type { SidebarRowProps } from "./Sidebar";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";

/** The first element anywhere under `node` carrying `attr` as a prop key, depth-first -- the
 * identical helper `ui/ToolCard.test.ts` already established for the identical "call the
 * function component directly, walk the tree by hand" pattern (Global Constraint 13: no DOM, no
 * renderer). `SidebarRow`'s own return uses a `<>...</>` fragment for the confirm/cancel pair,
 * which `isValidElement` and a `props.children` recursion already handle with no special case --
 * a `Fragment` is a plain element whose `props.children` is itself an array. */
function findByAttr(node: ReactNode, attr: string): Record<string, unknown> | undefined {
  if (node === null || node === undefined || typeof node === "boolean" || typeof node === "string" || typeof node === "number") {
    return undefined;
  }
  if (Array.isArray(node)) {
    for (const child of node as readonly ReactNode[]) {
      const found = findByAttr(child, attr);
      if (found !== undefined) {
        return found;
      }
    }
    return undefined;
  }
  if (isValidElement(node)) {
    const props = node.props as Record<string, unknown>;
    if (attr in props) {
      return props;
    }
    return findByAttr(props.children as ReactNode, attr);
  }
  return undefined;
}

/** The first element anywhere under `node` whose `aria-label` is exactly `label` -- same walk as
 * {@link findByAttr}, matching on a VALUE rather than a key's mere presence (the close button
 * carries no `data-session-*` attribute of its own to search by, unlike delete's three). */
function findByAriaLabel(node: ReactNode, label: string): Record<string, unknown> | undefined {
  if (node === null || node === undefined || typeof node === "boolean" || typeof node === "string" || typeof node === "number") {
    return undefined;
  }
  if (Array.isArray(node)) {
    for (const child of node as readonly ReactNode[]) {
      const found = findByAriaLabel(child, label);
      if (found !== undefined) {
        return found;
      }
    }
    return undefined;
  }
  if (isValidElement(node)) {
    const props = node.props as Record<string, unknown>;
    if (props["aria-label"] === label) {
      return props;
    }
    return findByAriaLabel(props.children as ReactNode, label);
  }
  return undefined;
}

function summary(overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
    id: "abcdefgh12345" as SessionId,
    cwd: "/home/me/project",
    model: "m",
    created_at: 0 as never,
    updated_at: 0 as never,
    next_seq: 0 as never,
    closed: false,
    parent: null,
    forked_from: null,
    last_turn: null,
    last_step: null,
    hidden: false,
    context_window: null,
    // ui-mac-native-plan.md T1: `SessionSummary.title`, `null` the same "not measured by this
    // fixture" default -- a fresh session has no human prompt to derive one from yet.
    title: null,
    // permission-modes-plan.md Task 5/8 (permission-modes.md §5.2, Ruling P7): `null` is the
    // honest default here too, the same "not measured by this fixture" shape `context_window`'s
    // own default already uses.
    mode: null,
    ...overrides,
  };
}

describe("relativeTime (overlay.rs:737-748, ported)", () => {
  it("under a minute reads 'just now'", () => {
    expect(relativeTime(1000, 1000)).toBe("just now");
    expect(relativeTime(1000 + 59_000, 1000)).toBe("just now");
  });

  it("buckets minutes, hours, days", () => {
    expect(relativeTime(5 * 60_000, 0)).toBe("5m ago");
    expect(relativeTime(3 * 3_600_000, 0)).toBe("3h ago");
    expect(relativeTime(2 * 86_400_000, 0)).toBe("2d ago");
  });

  it("a future timestamp (clock skew) reads 'just now', never negative time", () => {
    expect(relativeTime(1000, 5000)).toBe("just now");
  });
});

describe("cwdBasename (overlay.rs:750-757, ported)", () => {
  it("returns the last path segment", () => {
    expect(cwdBasename("/home/me/project")).toBe("project");
  });

  it("strips a trailing slash before taking the basename", () => {
    expect(cwdBasename("/home/me/project/")).toBe("project");
  });

  it("a cwd of '/' (no basename) shows as itself", () => {
    expect(cwdBasename("/")).toBe("/");
  });
});

describe("seqSpanFor (ui-product-pass.md U2: the ledger's own `seq a-b` span)", () => {
  it("spans Seq 0 through next_seq - 1 -- the log's first sequence number is Seq::ZERO", () => {
    expect(seqSpanFor(1)).toBe("0\u20130");
    expect(seqSpanFor(12)).toBe("0\u201311");
  });

  it("groups thousands the way the plan's own sketch writes them, with no locale dependence", () => {
    expect(seqSpanFor(1_205)).toBe("0\u20131,204");
    expect(seqSpanFor(1_000_001)).toBe("0\u20131,000,000");
  });

  it("an empty log has NO span -- never a fabricated `0-(-1)` range", () => {
    expect(seqSpanFor(0)).toBeNull();
  });

  it("refuses a negative or non-finite next_seq rather than rendering nonsense", () => {
    expect(seqSpanFor(-1)).toBeNull();
    expect(seqSpanFor(Number.NaN)).toBeNull();
  });
});

describe("sidebarRowFields -- set equality against SessionSummary (Task 15 test 1)", () => {
  it("every rendered fact traces back to a SessionSummary field, nothing invented", () => {
    const s = summary({ last_turn: 3 as never, closed: false, next_seq: 9 as never, model: "sonnet" });
    const fields = sidebarRowFields(s, 10_000);
    expect(fields).toEqual({
      relativeTime: relativeTime(10_000, s.updated_at),
      turns: 4,
      cwd: cwdBasename(s.cwd),
      shortId: s.id.slice(0, 8),
      closed: false,
      seqSpan: seqSpanFor(s.next_seq),
      model: "sonnet",
      parentShortId: null,
    });
    // Set-equality over the KEYS: exactly these eight, nothing else (subagents-plan.md Task 10
    // added `parentShortId`; ui-product-pass.md U2 added `seqSpan` and `model` for the ledger
    // row the plan's Layout section specifies).
    expect(Object.keys(fields).sort()).toEqual(
      ["closed", "cwd", "model", "parentShortId", "relativeTime", "seqSpan", "shortId", "turns"].sort(),
    );
  });

  it("the model is SessionSummary.model verbatim -- never re-derived or prettified", () => {
    expect(sidebarRowFields(summary({ model: "qwen3.8:27b-mlx" }), 0).model).toBe("qwen3.8:27b-mlx");
  });

  it("a session with an empty log carries a null span, not a range", () => {
    expect(sidebarRowFields(summary({ next_seq: 0 as never }), 0).seqSpan).toBeNull();
  });

  it("a child session's parentShortId is its parent's short id (subagents.md §10.1 item 4)", () => {
    const s = summary({ parent: { session: "0123456789abcdef" as SessionId, at: 3 as never } });
    expect(sidebarRowFields(s, 0).parentShortId).toBe("01234567");
  });

  it("last_turn: null renders as 0 turns, never a fabricated count", () => {
    expect(sidebarRowFields(summary({ last_turn: null }), 0).turns).toBe(0);
  });

  it("the short id is never the full id", () => {
    const s = summary({ id: "0123456789abcdef" as SessionId });
    expect(sidebarRowFields(s, 0).shortId).toBe("01234567");
    expect(sidebarRowFields(s, 0).shortId).not.toBe(s.id);
  });

  it("carries the closed flag through unchanged", () => {
    expect(sidebarRowFields(summary({ closed: true }), 0).closed).toBe(true);
  });
});

describe("sortSessionsForDisplay (overlay.rs:636-642, ported independently of the reducer's own sort)", () => {
  it("open sessions lead, newest-first; closed sessions follow, also newest-first", () => {
    const older = summary({ id: "s-older" as SessionId, updated_at: 1 as never, closed: false });
    const newer = summary({ id: "s-newer" as SessionId, updated_at: 2 as never, closed: false });
    const closedNewer = summary({ id: "s-closed-newer" as SessionId, updated_at: 5 as never, closed: true });
    const closedOlder = summary({ id: "s-closed-older" as SessionId, updated_at: 3 as never, closed: true });

    const sorted = sortSessionsForDisplay([older, closedOlder, newer, closedNewer]);
    expect(sorted.map((s) => s.id)).toEqual(["s-newer", "s-older", "s-closed-newer", "s-closed-older"]);
  });

  it("is stable: same-timestamp rows keep the server's own order", () => {
    const a = summary({ id: "a" as SessionId, updated_at: 1 as never });
    const b = summary({ id: "b" as SessionId, updated_at: 1 as never });
    expect(sortSessionsForDisplay([a, b]).map((s) => s.id)).toEqual(["a", "b"]);
    expect(sortSessionsForDisplay([b, a]).map((s) => s.id)).toEqual(["b", "a"]);
  });
});

describe("isChildSession / visibleSessions (subagents.md §10.1 item 4)", () => {
  it("isChildSession is true iff summary.parent is non-null", () => {
    expect(isChildSession(summary({ parent: null }))).toBe(false);
    expect(isChildSession(summary({ parent: { session: "p1" as SessionId, at: 1 as never } }))).toBe(true);
  });

  it("visibleSessions(showChildren=false) hides every child session, keeping every root", () => {
    const root = summary({ id: "root" as SessionId, parent: null });
    const child = summary({ id: "child" as SessionId, parent: { session: "root" as SessionId, at: 1 as never } });
    expect(visibleSessions([root, child], false).map((s) => s.id)).toEqual(["root"]);
  });

  it("visibleSessions(showChildren=true) -- the toggle -- shows every session, children included", () => {
    const root = summary({ id: "root" as SessionId, parent: null });
    const child = summary({ id: "child" as SessionId, parent: { session: "root" as SessionId, at: 1 as never } });
    expect(visibleSessions([root, child], true).map((s) => s.id).sort()).toEqual(["child", "root"]);
  });

  it("no session/list reshaping: visibleSessions is a pure filter over the SAME array, never a new request", () => {
    const sessions = [summary({ id: "a" as SessionId }), summary({ id: "b" as SessionId, parent: { session: "a" as SessionId, at: 1 as never } })];
    // Filtering neither mutates the input array nor invents an id absent from it.
    const before = [...sessions];
    visibleSessions(sessions, false);
    expect(sessions).toEqual(before);
  });
});

describe("sidebarHandlers", () => {
  it("wires switch/new/close/delete/toggle-hidden/reveal-children to the store's dispatch API with the right AppEvent shapes", () => {
    const dispatched: unknown[] = [];
    const store = { getSnapshot: () => { throw new Error("unused"); }, subscribe: () => () => {}, dispatch: (e: unknown) => dispatched.push(e) };
    const handlers = sidebarHandlers(store);
    handlers.onSwitch("s2" as SessionId);
    handlers.onNew();
    handlers.onClose("s3" as SessionId);
    // gui.md §8 item 8's UI half (landed 2026-09-19): the two new handlers this task adds.
    handlers.onDelete("s4" as SessionId);
    handlers.onToggleHidden();
    // 2026-09-21 (the Playwright triage of run 2): the "show children" toggle's ON direction now
    // asks for the roster it is about to render -- `runtime/reducer.ts`'s `reveal_child_sessions`
    // (a child session is created mid-turn and appears in no `session/list` this client has made).
    handlers.onRevealChildren();
    expect(dispatched).toEqual([
      { type: "switch_session", target: "s2" },
      { type: "new_session" },
      { type: "close_session", target: "s3" },
      { type: "delete_session", target: "s4" },
      { type: "toggle_hidden_sessions" },
      { type: "reveal_child_sessions" },
    ]);
  });
});

// gui.md §8 item 8's UI half (landed 2026-09-19): `SidebarRow`'s own markup, proven the same way
// `ui/ToolCard.test.ts` already proves `ToolCard`'s -- calling the hook-free function component
// directly and walking its returned element tree by hand (`findByAttr`, this file's own header
// doc), no DOM, no renderer (Global Constraint 13). The stateful two-step confirm ITSELF
// (clicking "delete" reveals "confirm"/"cancel") is `confirmDeleteId`'s own `useState` in
// `Sidebar`, one level up -- out of reach for a hook-free direct-invocation test, and Playwright's
// own job instead (`web/tests/e2e/session-delete.spec.ts`); what this level CAN prove, and does,
// is that `SidebarRow` renders the RIGHT markup for each of the two states `Sidebar` can put it
// in via `confirmingDelete`.
describe("SidebarRow markup (gui.md §8 item 8's UI half)", () => {
  function rowProps(overrides: Partial<SidebarRowProps> = {}): SidebarRowProps {
    return {
      summary: summary(),
      active: false,
      status: null,
      nowMs: 0,
      onSwitch: () => {},
      onClose: () => {},
      confirmingDelete: false,
      onRequestDelete: () => {},
      onConfirmDelete: () => {},
      onCancelDelete: () => {},
      ...overrides,
    };
  }

  it("an open, not-yet-confirming row carries a keyboard-reachable data-session-delete button, and a close button", () => {
    const shortId = summary().id.slice(0, 8);
    const tree = SidebarRow(rowProps({ summary: summary({ closed: false }) }));
    const deleteButton = findByAttr(tree, "data-session-delete");
    expect(deleteButton?.type).toBe("button");
    expect(deleteButton?.["aria-label"]).toBe(`delete session ${shortId}`);
    expect(findByAttr(tree, "data-session-delete-confirm")).toBeUndefined();
    expect(findByAriaLabel(tree, `close session ${shortId}`)?.type).toBe("button");
  });

  it("a CLOSED row still carries the delete button -- delete is not close-only (gui.md §7.4: hiding a closed session is the common case)", () => {
    const tree = SidebarRow(rowProps({ summary: summary({ closed: true }) }));
    expect(findByAttr(tree, "data-session-delete")).toBeDefined();
  });

  it("confirmingDelete swaps the single delete button for a confirm/cancel pair -- never the browser's own confirm()", () => {
    const tree = SidebarRow(rowProps({ confirmingDelete: true }));
    expect(findByAttr(tree, "data-session-delete")).toBeUndefined();
    const confirmButton = findByAttr(tree, "data-session-delete-confirm");
    const cancelButton = findByAttr(tree, "data-session-delete-cancel");
    expect(confirmButton?.type).toBe("button");
    expect(cancelButton?.type).toBe("button");
  });

  it("clicking confirm/cancel calls the matching callback, not onSwitch/onClose", () => {
    let confirmed = false;
    let cancelled = false;
    const tree = SidebarRow(rowProps({ confirmingDelete: true, onConfirmDelete: () => { confirmed = true; }, onCancelDelete: () => { cancelled = true; } }));
    const confirmButton = findByAttr(tree, "data-session-delete-confirm");
    const cancelButton = findByAttr(tree, "data-session-delete-cancel");
    (confirmButton?.onClick as () => void)();
    expect(confirmed).toBe(true);
    expect(cancelled).toBe(false);
    (cancelButton?.onClick as () => void)();
    expect(cancelled).toBe(true);
  });

  it("a hidden session carries the data-session-hidden-tag annotation; a non-hidden one does not", () => {
    const hiddenTree = SidebarRow(rowProps({ summary: summary({ hidden: true }) }));
    expect(findByAttr(hiddenTree, "data-session-hidden-tag")).toBeDefined();
    const plainTree = SidebarRow(rowProps({ summary: summary({ hidden: false }) }));
    expect(findByAttr(plainTree, "data-session-hidden-tag")).toBeUndefined();
  });

  it("clicking delete calls onRequestDelete, not onSwitch/onClose", () => {
    let requested = false;
    const tree = SidebarRow(rowProps({ onRequestDelete: () => { requested = true; } }));
    const deleteButton = findByAttr(tree, "data-session-delete");
    (deleteButton?.onClick as () => void)();
    expect(requested).toBe(true);
  });
});

// concurrent-turns-plan.md Task 11 (concurrent-turns.md §9.1 item 4): THE ROSTER widened
// `data-session-status` from active-row-only to every row `Sidebar`'s own call site hands a
// non-null `status` -- `SidebarRow` itself no longer gates on `active` at all (`Sidebar.tsx`'s
// own comment on the attribute has the full argument); this is the direct-invocation proof of
// that, mirroring the "SidebarRow markup" describe block's own shape one level up.
describe("SidebarRow's data-session-status (Task 11's roster: no longer active-row-only)", () => {
  function rowProps(overrides: Partial<SidebarRowProps> = {}): SidebarRowProps {
    return {
      summary: summary(),
      active: false,
      status: null,
      nowMs: 0,
      onSwitch: () => {},
      onClose: () => {},
      confirmingDelete: false,
      onRequestDelete: () => {},
      onConfirmDelete: () => {},
      onCancelDelete: () => {},
      ...overrides,
    };
  }

  it("a NON-active row with a live status (the roster's own reduced vocabulary) carries data-session-status", () => {
    const tree = SidebarRow(rowProps({ active: false, status: "working" }));
    expect(findByAttr(tree, "data-session-status")?.["data-session-status"]).toBe("working");
  });

  it("a NON-active row's monitoring status renders too -- the sixth state is not active-row-only either", () => {
    const tree = SidebarRow(rowProps({ active: false, status: "monitoring" }));
    expect(findByAttr(tree, "data-session-status")?.["data-session-status"]).toBe("monitoring");
  });

  it("a row with no derivable status (never subscribed, or idle with nothing live) carries no data-session-status at all", () => {
    const tree = SidebarRow(rowProps({ active: false, status: null }));
    expect(findByAttr(tree, "data-session-status")?.["data-session-status"]).toBeUndefined();
  });

  it("the ACTIVE row still carries its own (full-vocabulary) status exactly as before", () => {
    const tree = SidebarRow(rowProps({ active: true, status: "approval" }));
    expect(findByAttr(tree, "data-session-status")?.["data-session-status"]).toBe("approval");
  });
});
