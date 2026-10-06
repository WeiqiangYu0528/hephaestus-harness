// `ui/sessionCard.ts`'s own tests (docs/plans/ui-mac-native-plan.md T4): every function in the pure
// half of the sidebar's session cards, in node with no DOM (Global Constraint 13). The first six
// describe blocks are the old row's helpers, moved here with the code unchanged -- they used to be
// pinned in `Sidebar.test.ts` when they lived in `Sidebar.tsx`.
import { describe, expect, it } from "vitest";

import type { SessionStatus } from "../runtime/store";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import {
  NEEDS_ANSWER_LABEL,
  NOW_BUCKET_MS,
  UNTITLED_SESSION_LABEL,
  activeChildCount,
  agentsLabel,
  cardStatusFor,
  cardTooltip,
  childCountFor,
  compactAge,
  cwdBasename,
  forkedFromLabel,
  forkedFromName,
  groupSessions,
  isChildSession,
  isLiveStatus,
  monogram,
  quantizeNowMs,
  relativeTime,
  sanitizedTitle,
  searchMatches,
  searchOpensSettled,
  seqSpanFor,
  sidebarRowFields,
  visibleSessions,
  workingLabel,
} from "./sessionCard";

const SECOND = 1000;
const MINUTE = 60 * SECOND;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const WEEK = 7 * DAY;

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

function sid(id: string): SessionId {
  return id as SessionId;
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
    expect(seqSpanFor(1)).toBe("0–0");
    expect(seqSpanFor(12)).toBe("0–11");
  });

  it("groups thousands the way the plan's own sketch writes them, with no locale dependence", () => {
    expect(seqSpanFor(1_205)).toBe("0–1,204");
    expect(seqSpanFor(1_000_001)).toBe("0–1,000,000");
  });

  it("an empty log has NO span -- never a fabricated `0-(-1)` range", () => {
    expect(seqSpanFor(0)).toBeNull();
  });

  it("refuses a negative or non-finite next_seq rather than rendering nonsense", () => {
    expect(seqSpanFor(-1)).toBeNull();
    expect(seqSpanFor(Number.NaN)).toBeNull();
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

describe("compactAge (D9: now, 4m, 1h, 3d, 2w)", () => {
  it("under a minute reads 'now'", () => {
    expect(compactAge(1000, 1000)).toBe("now");
    expect(compactAge(MINUTE - 1, 0)).toBe("now");
  });

  it("buckets minutes up to the hour", () => {
    expect(compactAge(MINUTE, 0)).toBe("1m");
    expect(compactAge(4 * MINUTE + 30 * SECOND, 0)).toBe("4m");
    expect(compactAge(HOUR - 1, 0)).toBe("59m");
  });

  it("buckets hours up to the day", () => {
    expect(compactAge(HOUR, 0)).toBe("1h");
    expect(compactAge(DAY - 1, 0)).toBe("23h");
  });

  it("buckets days up to the week", () => {
    expect(compactAge(DAY, 0)).toBe("1d");
    expect(compactAge(3 * DAY + 5 * HOUR, 0)).toBe("3d");
    expect(compactAge(WEEK - 1, 0)).toBe("6d");
  });

  it("everything from a week on reads in whole weeks -- there is no month or year bucket", () => {
    expect(compactAge(WEEK, 0)).toBe("1w");
    expect(compactAge(15 * DAY, 0)).toBe("2w");
    expect(compactAge(365 * DAY, 0)).toBe("52w");
  });

  it("a future timestamp (clock skew) reads 'now', never negative time", () => {
    expect(compactAge(1000, 5000)).toBe("now");
  });
});

describe("workingLabel (D9: 'Working Nm')", () => {
  it("an unknown start (null) reads bare 'Working' -- never a duration invented from a stale updated_at", () => {
    expect(workingLabel(10 * HOUR, null)).toBe("Working");
  });

  it("under a minute reads bare 'Working'", () => {
    expect(workingLabel(MINUTE - 1, 0)).toBe("Working");
  });

  it("from a minute up it carries whole minutes", () => {
    expect(workingLabel(MINUTE, 0)).toBe("Working 1m");
    expect(workingLabel(5 * MINUTE + 59 * SECOND, 0)).toBe("Working 5m");
    expect(workingLabel(HOUR - 1, 0)).toBe("Working 59m");
  });

  it("from an hour up it carries whole hours", () => {
    expect(workingLabel(HOUR, 0)).toBe("Working 1h");
    expect(workingLabel(25 * HOUR, 0)).toBe("Working 25h");
  });

  it("a start in the future (clock skew) reads bare 'Working'", () => {
    expect(workingLabel(1000, 5000)).toBe("Working");
  });
});

describe("quantizeNowMs (the stable clock `useNowMs` hands useSyncExternalStore)", () => {
  it("rounds down to a bucket boundary", () => {
    expect(quantizeNowMs(0)).toBe(0);
    expect(quantizeNowMs(NOW_BUCKET_MS - 1)).toBe(0);
    expect(quantizeNowMs(NOW_BUCKET_MS)).toBe(NOW_BUCKET_MS);
    expect(quantizeNowMs(1_700_000_012_345)).toBe(1_700_000_010_000);
  });

  it("is the SAME value for every instant inside one bucket -- the property getSnapshot needs", () => {
    const start = 1_700_000_010_000;
    const answers = new Set<number>();
    for (let offset = 0; offset < NOW_BUCKET_MS; offset += 1000) {
      answers.add(quantizeNowMs(start + offset));
    }
    expect([...answers]).toEqual([start]);
  });

  it("never runs ahead of the clock, and never lags it by a whole bucket", () => {
    for (const now of [1, 14_999, 15_000, 29_999, 1_700_000_012_345]) {
      const quantized = quantizeNowMs(now);
      expect(quantized).toBeLessThanOrEqual(now);
      expect(now - quantized).toBeLessThan(NOW_BUCKET_MS);
    }
  });

  it("the bucket is far finer than the minute step of every label it feeds", () => {
    expect(NOW_BUCKET_MS).toBeLessThan(MINUTE);
  });
});

describe("monogram (D9: the provider's neutral letter)", () => {
  it("is the dialect's first letter, uppercased", () => {
    expect(monogram("openai")).toBe("O");
    expect(monogram("anthropic")).toBe("A");
  });

  it("is null for an unknown dialect", () => {
    expect(monogram(null)).toBeNull();
  });

  it("is null for an empty or blank dialect rather than an empty circle", () => {
    expect(monogram("")).toBeNull();
    expect(monogram("   ")).toBeNull();
  });

  it("skips leading whitespace and takes a whole code point, not half a surrogate pair", () => {
    expect(monogram("  vertex")).toBe("V");
    expect(monogram("\u{1d4b3}x")).toBe("\u{1d4b3}");
  });
});

describe("agentsLabel", () => {
  it("is singular for one and plural otherwise", () => {
    expect(agentsLabel(1)).toBe("1 agent");
    expect(agentsLabel(7)).toBe("7 agents");
  });
});

describe("childCountFor (D9: rows whose parent is this session)", () => {
  const parent = sid("parent");
  const child = (id: string, of: SessionId = parent, overrides: Partial<SessionSummary> = {}) =>
    summary({ id: sid(id), parent: { session: of, at: 1 as never }, ...overrides });

  it("counts the rows whose parent.session is the id", () => {
    const sessions = [summary({ id: parent }), child("c1"), child("c2"), summary({ id: sid("other") })];
    expect(childCountFor(sessions, parent)).toBe(2);
  });

  it("is zero for a session with no children", () => {
    expect(childCountFor([summary({ id: parent }), summary({ id: sid("other") })], parent)).toBe(0);
  });

  it("counts closed and hidden children too, and only DIRECT children", () => {
    const sessions = [
      summary({ id: parent }),
      child("c1", parent, { closed: true }),
      child("c2", parent, { hidden: true }),
      child("grandchild", sid("c1")),
    ];
    expect(childCountFor(sessions, parent)).toBe(2);
    expect(childCountFor(sessions, sid("c1"))).toBe(1);
  });

  it("counts the WHOLE roster, so a child the default filter hides still counts", () => {
    const sessions = [summary({ id: parent }), child("c1")];
    expect(visibleSessions(sessions, false).map((s) => s.id)).toEqual(["parent"]);
    expect(childCountFor(sessions, parent)).toBe(1);
  });

  it("a forked session is not a child: only `parent` counts, never `forked_from`", () => {
    const forked = summary({ id: sid("fork"), forked_from: { session: parent, at: 1 as never } });
    expect(childCountFor([forked], parent)).toBe(0);
  });
});

describe("activeChildCount (D9: the larger of the roster's count and the transcript's)", () => {
  it("takes the roster's count when it is larger", () => {
    expect(activeChildCount(3, [sid("a")])).toBe(3);
  });

  it("takes the transcript's distinct ids when the roster lags", () => {
    expect(activeChildCount(0, [sid("a"), sid("b")])).toBe(2);
  });

  it("is zero when neither knows of a child", () => {
    expect(activeChildCount(0, [])).toBe(0);
  });

  it("counts a repeated id once -- the transcript's list is distinct, and a duplicate must not inflate it", () => {
    expect(activeChildCount(0, [sid("a"), sid("a")])).toBe(1);
  });
});

describe("sanitizedTitle (the review-A amendment: a title can be model-written)", () => {
  it("passes an ordinary title through unchanged, never truncated", () => {
    expect(sanitizedTitle("Fix the failing test")).toBe("Fix the failing test");
    const long = "x".repeat(500);
    expect(sanitizedTitle(long)).toBe(long);
  });

  it("no title is null", () => {
    expect(sanitizedTitle(null)).toBeNull();
  });

  it("a blank title is no title, so the card falls back to the placeholder", () => {
    expect(sanitizedTitle("")).toBeNull();
    expect(sanitizedTitle("   \t")).toBeNull();
  });

  it("escapes a bidi override into a visible marker instead of letting it reorder the card", () => {
    expect(sanitizedTitle("fix ‮gnp.exe")).toBe("fix ⟨U+202E⟩gnp.exe");
  });

  it("escapes a zero-width character and a terminal escape into visible markers", () => {
    expect(sanitizedTitle("a​b")).toBe("a⟨U+200B⟩b");
    expect(sanitizedTitle("red \u001b[31mtext")).toBe("red ⟨U+001B⟩[31mtext");
  });

  it("leaves non-ASCII text alone -- a title in any script is the ordinary case", () => {
    expect(sanitizedTitle("修复 登录 bug")).toBe("修复 登录 bug");
  });
});

describe("searchMatches (D9: titles and cwd, case-insensitive)", () => {
  const titled = summary({ title: "Investigate System Gaps", cwd: "/work/Commander2" });

  it("an empty or blank query matches everything", () => {
    expect(searchMatches(titled, "")).toBe(true);
    expect(searchMatches(titled, "   ")).toBe(true);
  });

  it("matches a substring of the title, ignoring case", () => {
    expect(searchMatches(titled, "system")).toBe(true);
    expect(searchMatches(titled, "SYSTEM GAPS")).toBe(true);
    expect(searchMatches(titled, "gaps ")).toBe(true);
    expect(searchMatches(titled, "missing")).toBe(false);
  });

  it("matches the cwd's BASENAME, ignoring case", () => {
    expect(searchMatches(titled, "commander")).toBe(true);
    expect(searchMatches(titled, "COMMANDER2")).toBe(true);
  });

  it("does not match the rest of the path -- only the basename the card shows", () => {
    expect(searchMatches(titled, "work")).toBe(false);
    expect(searchMatches(titled, "/work")).toBe(false);
  });

  it("an untitled session never matches on the placeholder words 'New session'", () => {
    const untitled = summary({ title: null, cwd: "/work/other" });
    expect(searchMatches(untitled, "new")).toBe(false);
    expect(searchMatches(untitled, UNTITLED_SESSION_LABEL)).toBe(false);
    expect(searchMatches(untitled, "other")).toBe(true);
  });

  it("matches what the card shows: the sanitized title, so a marker is searchable and the raw escape is not", () => {
    const spoofed = summary({ title: "fix ‮gnp.exe" });
    expect(searchMatches(spoofed, "u+202e")).toBe(true);
  });
});

describe("searchOpensSettled (D9: auto-opens while a search has settled matches)", () => {
  it("is true only while a search is running AND something closed matched it", () => {
    expect(searchOpensSettled("fix", 1)).toBe(true);
    expect(searchOpensSettled("fix", 0)).toBe(false);
  });

  it("is false with no search, however many closed sessions there are -- the group is collapsed by default", () => {
    expect(searchOpensSettled("", 39)).toBe(false);
    expect(searchOpensSettled("   ", 39)).toBe(false);
  });
});

describe("isLiveStatus (D9: working, monitoring and approval make a card live)", () => {
  it("is true for exactly those three", () => {
    const expected: [SessionStatus | null, boolean][] = [
      ["working", true],
      ["monitoring", true],
      ["approval", true],
      ["input", false],
      ["failed", false],
      ["ready", false],
      [null, false],
    ];
    for (const [status, live] of expected) {
      expect(isLiveStatus(status)).toBe(live);
    }
  });
});

describe("groupSessions (D9: live / idle / settled)", () => {
  /** A `statusFor` over a plain map: an id with no entry has no live status, the honest default
   * for a session this client has never subscribed to. */
  function statusesOf(entries: Record<string, SessionStatus>): (id: SessionId) => SessionStatus | null {
    return (id) => entries[id] ?? null;
  }
  const ids = (list: readonly SessionSummary[]): string[] => list.map((s) => s.id);

  it("splits open sessions by status and puts closed ones in settled", () => {
    const sessions = [
      summary({ id: sid("busy"), updated_at: 5 as never }),
      summary({ id: sid("quiet"), updated_at: 4 as never }),
      summary({ id: sid("done"), updated_at: 3 as never, closed: true }),
    ];
    const groups = groupSessions(sessions, statusesOf({ busy: "working", quiet: "ready" }), "");
    expect(ids(groups.live)).toEqual(["busy"]);
    expect(ids(groups.idle)).toEqual(["quiet"]);
    expect(ids(groups.settled)).toEqual(["done"]);
  });

  it("monitoring and approval are live; input and failed are idle", () => {
    const sessions = ["m", "a", "i", "f"].map((id) => summary({ id: sid(id) }));
    const groups = groupSessions(sessions, statusesOf({ m: "monitoring", a: "approval", i: "input", f: "failed" }), "");
    expect(ids(groups.live).sort()).toEqual(["a", "m"]);
    expect(ids(groups.idle).sort()).toEqual(["f", "i"]);
  });

  it("a session with no status at all is idle", () => {
    const groups = groupSessions([summary({ id: sid("x") })], () => null, "");
    expect(ids(groups.idle)).toEqual(["x"]);
    expect(groups.live).toEqual([]);
  });

  it("a CLOSED session is settled whatever status this client last saw for it", () => {
    const groups = groupSessions([summary({ id: sid("x"), closed: true })], () => "working", "");
    expect(ids(groups.settled)).toEqual(["x"]);
    expect(groups.live).toEqual([]);
  });

  it("sorts the live group by status (approval, working, monitoring), then newest-first", () => {
    const sessions = [
      summary({ id: sid("mon-new"), updated_at: 90 as never }),
      summary({ id: sid("work-old"), updated_at: 10 as never }),
      summary({ id: sid("appr"), updated_at: 1 as never }),
      summary({ id: sid("work-new"), updated_at: 50 as never }),
      summary({ id: sid("mon-old"), updated_at: 20 as never }),
    ];
    const groups = groupSessions(
      sessions,
      statusesOf({ "mon-new": "monitoring", "work-old": "working", appr: "approval", "work-new": "working", "mon-old": "monitoring" }),
      "",
    );
    expect(ids(groups.live)).toEqual(["appr", "work-new", "work-old", "mon-new", "mon-old"]);
  });

  it("sorts the idle and settled groups newest-first by updated_at", () => {
    const sessions = [
      summary({ id: sid("i-old"), updated_at: 1 as never }),
      summary({ id: sid("s-old"), updated_at: 2 as never, closed: true }),
      summary({ id: sid("i-new"), updated_at: 9 as never }),
      summary({ id: sid("s-new"), updated_at: 8 as never, closed: true }),
    ];
    const groups = groupSessions(sessions, () => null, "");
    expect(ids(groups.idle)).toEqual(["i-new", "i-old"]);
    expect(ids(groups.settled)).toEqual(["s-new", "s-old"]);
  });

  it("is stable: same-timestamp rows keep the roster's own order", () => {
    const a = summary({ id: sid("a"), updated_at: 1 as never });
    const b = summary({ id: sid("b"), updated_at: 1 as never });
    expect(ids(groupSessions([a, b], () => null, "").idle)).toEqual(["a", "b"]);
    expect(ids(groupSessions([b, a], () => null, "").idle)).toEqual(["b", "a"]);
  });

  it("hides child sessions by default and shows them under showChildren, in whichever group they belong", () => {
    const root = summary({ id: sid("root"), updated_at: 2 as never });
    const child = summary({ id: sid("child"), updated_at: 1 as never, parent: { session: sid("root"), at: 1 as never } });
    const statusFor = statusesOf({ child: "working" });
    expect(ids(groupSessions([root, child], statusFor, "").idle)).toEqual(["root"]);
    expect(groupSessions([root, child], statusFor, "").live).toEqual([]);
    const shown = groupSessions([root, child], statusFor, "", true);
    expect(ids(shown.live)).toEqual(["child"]);
    expect(ids(shown.idle)).toEqual(["root"]);
  });

  it("keeps a HIDDEN session -- the wire already leaves it out unless 'show hidden' is on, and then it is wanted", () => {
    const groups = groupSessions([summary({ id: sid("h"), hidden: true })], () => null, "");
    expect(ids(groups.idle)).toEqual(["h"]);
  });

  it("filters every group by the query -- title or cwd basename -- and leaves empty groups empty", () => {
    const sessions = [
      summary({ id: sid("live-hit"), title: "Fix login bug" }),
      summary({ id: sid("live-miss"), title: "Write docs", cwd: "/w/docs" }),
      summary({ id: sid("idle-hit"), title: null, cwd: "/w/login-service" }),
      summary({ id: sid("settled-hit"), title: "login redesign", closed: true }),
      summary({ id: sid("settled-miss"), title: "other", closed: true }),
    ];
    const groups = groupSessions(sessions, statusesOf({ "live-hit": "working", "live-miss": "working" }), "LOGIN");
    expect(ids(groups.live)).toEqual(["live-hit"]);
    expect(ids(groups.idle)).toEqual(["idle-hit"]);
    expect(ids(groups.settled)).toEqual(["settled-hit"]);
    const none = groupSessions(sessions, () => null, "zzz-no-such");
    expect([none.live, none.idle, none.settled]).toEqual([[], [], []]);
  });

  it("does not mutate the roster it is given, and asks statusFor only for open sessions it keeps", () => {
    const sessions = [summary({ id: sid("a"), updated_at: 1 as never }), summary({ id: sid("b"), updated_at: 2 as never }), summary({ id: sid("c"), closed: true })];
    const before = [...sessions];
    const asked: string[] = [];
    const statusFor = (id: SessionId): SessionStatus | null => {
      asked.push(id);
      return null;
    };
    groupSessions(sessions, statusFor, "");
    expect(sessions).toEqual(before);
    expect(asked.sort()).toEqual(["a", "b"]);
  });
});

describe("cardStatusFor (D9: the card's right-hand label)", () => {
  const now = 10 * MINUTE;

  it("working carries the spinner's kind and 'Working Nm' from the turn's start", () => {
    expect(cardStatusFor("working", now, 5 * MINUTE, 0)).toEqual({ kind: "working", label: "Working 5m" });
  });

  it("working with no known start reads bare 'Working' -- not a duration from updated_at", () => {
    expect(cardStatusFor("working", now, null, 0)).toEqual({ kind: "working", label: "Working" });
  });

  it("approval reads 'Needs approval'", () => {
    expect(cardStatusFor("approval", now, null, 0)).toEqual({ kind: "approval", label: "Needs approval" });
  });

  // The T2b brief's second leftover from the question card: a pending `ask_user` question is the
  // `approval` STATUS (so every `data-*` attribute and the card's look stay), but it is not an
  // approval, so the card's words say what it is.
  it("approval reads 'Needs your answer' when what the session waits on is a question -- the same kind, so the same look", () => {
    expect(NEEDS_ANSWER_LABEL).toBe("Needs your answer");
    expect(cardStatusFor("approval", now, null, 0, true)).toEqual({ kind: "approval", label: "Needs your answer" });
    expect(cardStatusFor("approval", now, null, 0, false)).toEqual({ kind: "approval", label: "Needs approval" });
  });

  it("the question wording is for `approval` alone: every other status reads exactly as it does without it", () => {
    const states: (SessionStatus | null)[] = ["working", "monitoring", "input", "failed", "ready", null];
    for (const state of states) {
      expect(cardStatusFor(state, now, 5 * MINUTE, 4 * MINUTE, true), String(state)).toEqual(cardStatusFor(state, now, 5 * MINUTE, 4 * MINUTE, false));
    }
  });

  it("monitoring reads 'Monitoring'", () => {
    expect(cardStatusFor("monitoring", now, null, 0)).toEqual({ kind: "monitoring", label: "Monitoring" });
  });

  it("every other state -- input, failed, ready, none -- reads the compact age of updated_at", () => {
    const states: (SessionStatus | null)[] = ["input", "failed", "ready", null];
    for (const state of states) {
      expect(cardStatusFor(state, now, 5 * MINUTE, 4 * MINUTE)).toEqual({ kind: "age", label: "6m" });
    }
  });
});

describe("sidebarRowFields -- set equality against SessionSummary (Task 15 test 1)", () => {
  it("every rendered fact traces back to a SessionSummary field, nothing invented", () => {
    const s = summary({ last_turn: 3 as never, closed: false, next_seq: 9 as never, model: "sonnet", title: "Fix the build" });
    const fields = sidebarRowFields(s, 10_000);
    expect(fields).toEqual({
      relativeTime: relativeTime(10_000, s.updated_at),
      age: compactAge(10_000, s.updated_at),
      turns: 4,
      cwd: cwdBasename(s.cwd),
      fullCwd: s.cwd,
      shortId: s.id.slice(0, 8),
      closed: false,
      seqSpan: seqSpanFor(s.next_seq),
      model: "sonnet",
      parentShortId: null,
      title: "Fix the build",
    });
    // Set-equality over the KEYS: exactly these eleven, nothing else (subagents-plan.md Task 10
    // added `parentShortId`; ui-product-pass.md U2 added `seqSpan` and `model` for the ledger
    // row the plan's Layout section specifies; the macOS-native restyle's T4 added `age`, `fullCwd`
    // and `title` for the session card).
    expect(Object.keys(fields).sort()).toEqual(
      ["age", "closed", "cwd", "fullCwd", "model", "parentShortId", "relativeTime", "seqSpan", "shortId", "title", "turns"].sort(),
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

  it("the age is the compact form of updated_at, the tooltip's relativeTime the long form", () => {
    const fields = sidebarRowFields(summary({ updated_at: 0 as never }), 4 * MINUTE + 10 * SECOND);
    expect(fields.age).toBe("4m");
    expect(fields.relativeTime).toBe("4m ago");
  });

  it("the title is sanitized: a null title stays null and a spoofed one carries markers, not the raw override", () => {
    expect(sidebarRowFields(summary({ title: null }), 0).title).toBeNull();
    expect(sidebarRowFields(summary({ title: "a‮b" }), 0).title).toBe("a⟨U+202E⟩b");
  });

  it("the cwd is the basename for the project label and the whole path for the tooltip", () => {
    const fields = sidebarRowFields(summary({ cwd: "/Users/me/code/hephaestus" }), 0);
    expect(fields.cwd).toBe("hephaestus");
    expect(fields.fullCwd).toBe("/Users/me/code/hephaestus");
  });
});

describe("cardTooltip (the old ledger line's facts, then the model and the full cwd)", () => {
  it("reads the seq span, the turn count and the humane age, then the model, then the whole cwd", () => {
    const fields = sidebarRowFields(
      summary({ next_seq: 1_205 as never, last_turn: 11 as never, updated_at: 0 as never, model: "sonnet", cwd: "/home/me/project" }),
      3 * MINUTE,
    );
    expect(cardTooltip(fields)).toBe("seq 0–1,204 · 12 turns · 3m ago\nsonnet\n/home/me/project");
  });

  it("an empty log says 'no events yet' rather than a range, and one turn is singular", () => {
    const fields = sidebarRowFields(summary({ next_seq: 0 as never, last_turn: 0 as never }), 0);
    expect(cardTooltip(fields)).toBe("no events yet · 1 turn · just now\nm\n/home/me/project");
  });

  it("a session with no turn at all reads '0 turns'", () => {
    const fields = sidebarRowFields(summary({ last_turn: null }), 0);
    expect(cardTooltip(fields)).toContain("0 turns");
  });
});

// The T1c brief (2026-10-06): a card whose summary has `forked_from` gets a small branch icon with the
// tooltip "Forked from <source title, or its short id>".
describe("forkedFromName / forkedFromLabel -- what a fork calls the session it was cut from", () => {
  const source = summary({ id: sid("src-session-1"), title: "Fix the login bug" });
  const fork = summary({ id: sid("fork-session-2"), forked_from: { session: sid("src-session-1"), at: 7 as never } });

  it("is null for a session that is not a fork", () => {
    expect(forkedFromName(source, [source, fork])).toBeNull();
    expect(forkedFromLabel(source, [source, fork])).toBeNull();
  });

  it("names the source by its title", () => {
    expect(forkedFromName(fork, [source, fork])).toBe("Fix the login bug");
    expect(forkedFromLabel(fork, [source, fork])).toBe("Forked from Fix the login bug");
  });

  it("falls back to the source's short id (eight characters) when it has no title", () => {
    const untitled = summary({ id: sid("src-session-1"), title: null });
    expect(forkedFromName(fork, [untitled, fork])).toBe("src-sess");
    expect(forkedFromLabel(fork, [untitled, fork])).toBe("Forked from src-sess");
  });

  it("falls back to the short id when the roster does not list the source at all (hidden, or not loaded)", () => {
    expect(forkedFromLabel(fork, [fork])).toBe("Forked from src-sess");
    expect(forkedFromLabel(fork, [])).toBe("Forked from src-sess");
  });

  it("a title that is blank once sanitized is no title, exactly as the card reads", () => {
    const blank = summary({ id: sid("src-session-1"), title: "   \t " });
    expect(forkedFromName(fork, [blank, fork])).toBe("src-sess");
  });

  it("the source's title is sanitized: a bidi override becomes a visible marker", () => {
    const evil = summary({ id: sid("src-session-1"), title: "fix ‮gnp.exe" });
    expect(forkedFromName(fork, [evil, fork])).toBe("fix ⟨U+202E⟩gnp.exe");
  });

  it("finds the source among rows the sidebar would filter out: a closed one, a child, a hidden one", () => {
    const closedChild = summary({ id: sid("src-session-1"), title: "Old work", closed: true, hidden: true, parent: { session: sid("p"), at: 1 as never } });
    expect(forkedFromName(fork, [closedChild, fork])).toBe("Old work");
  });
});

describe("cardTooltip with a fork -- the branch icon's words, said again where a screen reader finds a card's description", () => {
  it("adds `Forked from ...` as a fourth line, and nothing for a session that is not a fork", () => {
    const fields = sidebarRowFields(summary(), 0);
    expect(cardTooltip(fields).split("\n")).toHaveLength(3);
    expect(cardTooltip(fields, null).split("\n")).toHaveLength(3);
    expect(cardTooltip(fields, "Forked from Fix the login bug").split("\n")[3]).toBe("Forked from Fix the login bug");
  });
});
