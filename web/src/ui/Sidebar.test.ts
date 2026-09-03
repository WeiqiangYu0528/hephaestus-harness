import { describe, expect, it } from "vitest";

import { cwdBasename, isChildSession, relativeTime, seqSpanFor, sidebarHandlers, sidebarRowFields, sortSessionsForDisplay, visibleSessions } from "./Sidebar";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";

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
  it("wires switch/new/close to the store's dispatch API with the right AppEvent shapes", () => {
    const dispatched: unknown[] = [];
    const store = { getSnapshot: () => { throw new Error("unused"); }, subscribe: () => () => {}, dispatch: (e: unknown) => dispatched.push(e) };
    const handlers = sidebarHandlers(store);
    handlers.onSwitch("s2" as SessionId);
    handlers.onNew();
    handlers.onClose("s3" as SessionId);
    expect(dispatched).toEqual([
      { type: "switch_session", target: "s2" },
      { type: "new_session" },
      { type: "close_session", target: "s3" },
    ]);
  });
});
