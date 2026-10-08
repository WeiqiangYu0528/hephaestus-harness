// `App.tsx` is a `.tsx` render (JSX) with no DOM to render into at layer 1 (Global Constraint
// 13, no jsdom; the coordinator's Batch W3 addendum #7). `dataAttributesFor` is the pure part
// of it -- the `data-*` contract this task declares once (spec §10.3 mechanism 3) -- and is
// exactly what a layer-1 test CAN assert against with no DOM at all: this file imports it
// straight out of the `.tsx` module (no JSX needed here) and checks its output directly.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { DATA_ATTRIBUTES } from "../constants";
import { awaitingQuestion, initialState } from "../runtime/store";
import type { AppState, ChatItem } from "../runtime/store";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import {
  OVERLAY_ESCAPE_LISTENER_OPTIONS,
  ShellSheet,
  activeSummaryOf,
  childSessionIdsOf,
  dataAttributesFor,
  dialectForModel,
  escapeClosureFor,
  gridTemplateColumnsFor,
  isFilledFieldInOverlay,
  panelPreference,
  sessionKeysFor,
  shellLayoutFor,
  titleOfSession,
} from "./App";
import { Header } from "./Header";
import type { HeaderProps } from "./Header";

function stateWith(overrides: Partial<AppState>): AppState {
  return { ...initialState(), ...overrides };
}

/** A `ready` entry naming `session` -- the minimum `dataAttributesFor` needs to have a session
 * ON SCREEN at all, which is what `approvalsForActiveSession` filters against. */
function readyOn(session: SessionId): AppState["entry"] {
  return {
    kind: "ready",
    models: [],
    summary: {
      id: session,
      cwd: "/repo",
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
      title: null,
      mode: null,
    },
  };
}

function approvalOn(session: SessionId): AppState["approvals"][number] {
  return {
    approval: 0 as never,
    session,
    prompt: { call: "toolu_1" as never, name: "bash", args: { command: "date" }, summary: "s", policy: "p" },
  };
}

function questionOn(session: SessionId): AppState["questions"][number] {
  return {
    question: 3 as never,
    session,
    questions: [{ question: "Which database?", header: null, options: [{ label: "SQLite", description: null }, { label: "Postgres", description: null }], multiple: false }],
    sending: false,
    error: null,
  };
}

describe("dataAttributesFor", () => {
  it("reports the connection type and attempt count", () => {
    const attrs = dataAttributesFor(stateWith({ connection: { type: "reconnecting", attempt: 4, retryInSeconds: 2 } }));
    expect(attrs[DATA_ATTRIBUTES.connection]).toBe("reconnecting");
    expect(attrs[DATA_ATTRIBUTES.attempts]).toBe("4");
  });

  it("reports zero attempts outside reconnecting", () => {
    const attrs = dataAttributesFor(stateWith({ connection: { type: "connected" } }));
    expect(attrs[DATA_ATTRIBUTES.connection]).toBe("connected");
    expect(attrs[DATA_ATTRIBUTES.attempts]).toBe("0");
  });

  // observability.md §4.1, §12 Amendment 11 (constants.ts's own amended header sentence):
  // "`ui/App.tsx` writes the shell-level attributes; a pane that owns its own subtree writes its
  // own." Five of `DATA_ATTRIBUTES`'s eleven names -- `tracePane`/`traceLane`/`traceSpan`/
  // `traceRow`/`traceFigure` -- are written by `ui/TraceTimeline.tsx`/`ui/TraceSteps.tsx`/
  // `ui/TraceStats.tsx` instead (observability-plan.md Tasks 3-4), so `dataAttributesFor` never
  // declares them, and this test's own universe is narrowed to match -- the OLD, wider assertion
  // (every `DATA_ATTRIBUTES` value, no exceptions) was true only while `App.tsx` was the shell's
  // one and only component to write any of them, which observability.md §4.1 itself names as the
  // true-but-unstated assumption the amendment corrects.
  const TRACE_OWNED_DATA_ATTRIBUTES: string[] = [
    DATA_ATTRIBUTES.tracePane,
    DATA_ATTRIBUTES.traceLane,
    DATA_ATTRIBUTES.traceSpan,
    DATA_ATTRIBUTES.traceRow,
    DATA_ATTRIBUTES.traceFigure,
  ];

  it("declares every SHELL-level attribute this task's contract names, even as a placeholder (the five trace-pane-owned attributes are TraceTimeline/TraceSteps/TraceStats's own, not App.tsx's)", () => {
    const attrs = dataAttributesFor(stateWith({}));
    for (const name of Object.values(DATA_ATTRIBUTES)) {
      if (TRACE_OWNED_DATA_ATTRIBUTES.includes(name)) {
        continue;
      }
      expect(attrs).toHaveProperty(name);
    }
  });

  it("never declares a trace-pane-owned attribute -- that would be a second, competing declaration site (Amendment 11's own rule: one declaration site, no attribute name invented elsewhere)", () => {
    const attrs = dataAttributesFor(stateWith({}));
    for (const name of TRACE_OWNED_DATA_ATTRIBUTES) {
      expect(attrs).not.toHaveProperty(name);
    }
  });

  it("reports data-view as the honest default (transcript) when no view argument is given, and the real value when one is", () => {
    expect(dataAttributesFor(stateWith({}))[DATA_ATTRIBUTES.view]).toBe("transcript");
    expect(dataAttributesFor(stateWith({}), "trace")[DATA_ATTRIBUTES.view]).toBe("trace");
  });

  it("reports data-turn from the running/idle flag, never fabricated", () => {
    expect(dataAttributesFor(stateWith({ turn: "idle" }))[DATA_ATTRIBUTES.turn]).toBe("idle");
    expect(dataAttributesFor(stateWith({ turn: "running" }))[DATA_ATTRIBUTES.turn]).toBe("running");
  });

  it("reports data-seq-high as the honest 0 before any event has arrived", () => {
    expect(dataAttributesFor(stateWith({ seqHigh: null }))[DATA_ATTRIBUTES.seqHigh]).toBe("0");
  });

  it("reports the real seqHigh once events have arrived", () => {
    expect(dataAttributesFor(stateWith({ seqHigh: 7 as never }))[DATA_ATTRIBUTES.seqHigh]).toBe("7");
  });

  it("reports data-echo as none before any message has been sent", () => {
    expect(dataAttributesFor(stateWith({}))[DATA_ATTRIBUTES.echo]).toBe("none");
  });

  it("reports data-approval as none before any request has arrived", () => {
    expect(dataAttributesFor(stateWith({}))[DATA_ATTRIBUTES.approval]).toBe("none");
  });

  it("reports data-approval as open once a request is queued FOR THE SESSION ON SCREEN (Task 13's own small necessary widening of this file)", () => {
    const state = stateWith({
      entry: readyOn("s1" as SessionId),
      approvals: [approvalOn("s1" as SessionId)],
    });
    expect(dataAttributesFor(state)[DATA_ATTRIBUTES.approval]).toBe("open");
  });

  // 2026-09-21, `runtime/reducer.ts`'s `approvalsForActiveSession`: with N turns running
  // (docs/design/concurrent-turns.md), a session the human is NOT looking at can raise an
  // approval while they work in another. `AppState.approvals` is a flat queue and keeps that
  // request -- it is genuinely outstanding -- but the screen must report the session it is
  // actually showing. `web/tests/e2e/concurrent-turns.spec.ts`'s own second flow is the
  // end-to-end proof; this is the same claim with no DOM.
  it("reports data-approval as none when the only queued request belongs to ANOTHER session", () => {
    const state = stateWith({
      entry: readyOn("s2" as SessionId),
      approvals: [approvalOn("s1" as SessionId)],
    });
    expect(dataAttributesFor(state)[DATA_ATTRIBUTES.approval]).toBe("none");
  });

  // The ask_user spec (2026-10-06): a pending question is a "needs you" fact like an approval, and
  // the Mac app's dock badge reads `data-approval` and nothing else (`electron/src/badge.js`), so
  // the question has to raise it -- for the session on screen only, exactly as an approval does --
  // and the sidebar card and the header chip, which read `data-session-status`, say "approval".
  it("reports data-approval as open, and the session status as approval, while a question is pending FOR THE SESSION ON SCREEN", () => {
    const state = stateWith({ entry: readyOn("s1" as SessionId), questions: [questionOn("s1" as SessionId)] });
    const attrs = dataAttributesFor(state);
    expect(attrs[DATA_ATTRIBUTES.approval]).toBe("open");
    expect(attrs[DATA_ATTRIBUTES.sessionStatus]).toBe("approval");
  });

  it("reports data-approval as none and an unchanged status when the only pending question belongs to ANOTHER session", () => {
    const bare = dataAttributesFor(stateWith({ entry: readyOn("s2" as SessionId) }));
    const attrs = dataAttributesFor(stateWith({ entry: readyOn("s2" as SessionId), questions: [questionOn("s1" as SessionId)] }));
    expect(attrs[DATA_ATTRIBUTES.approval]).toBe("none");
    expect(attrs[DATA_ATTRIBUTES.sessionStatus]).toBe(bare[DATA_ATTRIBUTES.sessionStatus]);
    expect(attrs[DATA_ATTRIBUTES.sessionStatus]).not.toBe("approval");
  });

  it("a question with no session on screen at all raises nothing", () => {
    const attrs = dataAttributesFor(stateWith({ questions: [questionOn("s1" as SessionId)] }));
    expect(attrs[DATA_ATTRIBUTES.approval]).toBe("none");
    expect(attrs[DATA_ATTRIBUTES.sessionStatus]).toBe("none");
  });

  it("an approval and a question together are still the one open signal", () => {
    const state = stateWith({
      entry: readyOn("s1" as SessionId),
      approvals: [approvalOn("s1" as SessionId)],
      questions: [questionOn("s1" as SessionId)],
    });
    expect(dataAttributesFor(state)[DATA_ATTRIBUTES.approval]).toBe("open");
  });
});

// The T2b brief's second leftover from the question card: a pending question is the `approval`
// STATUS (the describe block above pins that, attribute for attribute), but it is not an approval, so
// the header chip and the sidebar card say "Needs your answer" instead of "Needs approval". The
// words come from `awaitingQuestion`; the attributes -- which the Mac app's dock badge and the e2e
// suite read -- must not move at all.
describe("awaitingQuestion -- the words for the `approval` status, never its attributes", () => {
  it("is true while a question is pending FOR THE SESSION ON SCREEN and no approval is", () => {
    expect(awaitingQuestion(stateWith({ entry: readyOn("s1" as SessionId), questions: [questionOn("s1" as SessionId)] }))).toBe(true);
  });

  it("is false for an approval alone, and for both together: the approval's card is the one in front", () => {
    expect(awaitingQuestion(stateWith({ entry: readyOn("s1" as SessionId), approvals: [approvalOn("s1" as SessionId)] }))).toBe(false);
    expect(
      awaitingQuestion(
        stateWith({ entry: readyOn("s1" as SessionId), approvals: [approvalOn("s1" as SessionId)], questions: [questionOn("s1" as SessionId)] }),
      ),
    ).toBe(false);
  });

  it("is false for another session's question, for a question with no session on screen, and for nothing pending", () => {
    expect(awaitingQuestion(stateWith({ entry: readyOn("s2" as SessionId), questions: [questionOn("s1" as SessionId)] }))).toBe(false);
    expect(awaitingQuestion(stateWith({ questions: [questionOn("s1" as SessionId)] }))).toBe(false);
    expect(awaitingQuestion(stateWith({ entry: readyOn("s1" as SessionId) }))).toBe(false);
  });

  it("an approval waiting for ANOTHER session does not hide this session's question", () => {
    const state = stateWith({
      entry: readyOn("s1" as SessionId),
      approvals: [approvalOn("s2" as SessionId)],
      questions: [questionOn("s1" as SessionId)],
    });
    expect(awaitingQuestion(state)).toBe(true);
  });

  it("changes no data-* attribute: a question raises exactly the attributes an approval does", () => {
    const asking = dataAttributesFor(stateWith({ entry: readyOn("s1" as SessionId), questions: [questionOn("s1" as SessionId)] }));
    const approving = dataAttributesFor(stateWith({ entry: readyOn("s1" as SessionId), approvals: [approvalOn("s1" as SessionId)] }));
    expect(asking).toEqual(approving);
    expect(asking[DATA_ATTRIBUTES.approval]).toBe("open");
    expect(asking[DATA_ATTRIBUTES.sessionStatus]).toBe("approval");
  });
});

// Regression (2026-09-04, trace.spec.ts assertion 2 / subagent.spec.ts item 5): `middleBody`
// mounts `<Transcript>` and `<TracePane>` as siblings under one Fragment, each `key`ed by the
// active session so a session switch remounts fresh (`ui/App.tsx`'s own `middleBody` doc). The
// two used to share the literal SAME key string (`sessionId ?? "no-session"`) -- `key`
// uniqueness is required among every sibling of a parent, not merely within one element TYPE
// (`sessionKeysFor`'s own doc has the full mechanism), so the collision let `TracePane`'s
// existing-children map entry silently overwrite `Transcript`'s, leaking a second, permanently
// frozen `Transcript` into the DOM on every session-id change. These tests pin the property that
// actually matters -- the two keys are never equal -- with no DOM at all (Global Constraint 13).
describe("sessionKeysFor", () => {
  it("never returns the same key for the transcript and the trace pane, for any session id", () => {
    for (const sessionId of [null, "s1" as SessionId, "1788523689526-000000" as SessionId]) {
      const keys = sessionKeysFor(sessionId);
      expect(keys.transcript).not.toBe(keys.trace);
    }
  });

  it("changes both keys together when the session id changes, so both remount on a switch", () => {
    const a = sessionKeysFor("parent" as SessionId);
    const b = sessionKeysFor("child" as SessionId);
    expect(a.transcript).not.toBe(b.transcript);
    expect(a.trace).not.toBe(b.trace);
  });

  it("holds both keys stable when the session id does not change, so neither remounts needlessly", () => {
    const first = sessionKeysFor("s1" as SessionId);
    const second = sessionKeysFor("s1" as SessionId);
    expect(first).toEqual(second);
  });

  it("gives the no-session state (activeId null, before any session is ready) its own distinct pair too", () => {
    const keys = sessionKeysFor(null);
    expect(keys.transcript).toBe("transcript-no-session");
    expect(keys.trace).toBe("trace-no-session");
  });
});

// ---------------------------------------------------------------------------------------
// The macOS-native restyle's T3 (docs/plans/ui-mac-native-plan.md): the shell's layout decisions
// and the lookups it threads to the Sidebar/Transcript/Composer. `App`'s own render is
// Playwright's territory; everything below is a pure function of its arguments, asserted with no
// DOM (Global Constraint 13).
// ---------------------------------------------------------------------------------------

/** A full `SessionSummary` -- `readyOn` above builds the same shape inline for the one test that
 * needs a ready entry; these tests need rows with their own ids, models and titles. */
function summaryFor(id: string, overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
    id: id as SessionId,
    cwd: "/repo",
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
    title: null,
    mode: null,
    ...overrides,
  };
}

describe("shellLayoutFor -- `sidebar | main | [bench]`, the bench closed until asked for", () => {
  const WIDE = { benchRegimeIsColumn: true, sidebarRegimeIsColumn: true };
  const NARROW = { benchRegimeIsColumn: false, sidebarRegimeIsColumn: false };
  const UNASKED = { benchShown: null, sidebarShown: null };

  it("THE BENCH IS CLOSED BY DEFAULT in a wide window (it used to open wherever it fitted as a column)", () => {
    const layout = shellLayoutFor(UNASKED, WIDE);
    expect(layout.benchOpen).toBe(false);
    expect(layout.benchIsColumn).toBe(false);
    expect(layout.benchIsSheet).toBe(false);
  });

  it("...and in a narrow one", () => {
    const layout = shellLayoutFor(UNASKED, NARROW);
    expect(layout.benchOpen).toBe(false);
    expect(layout.benchIsColumn).toBe(false);
    expect(layout.benchIsSheet).toBe(false);
  });

  it("an explicitly opened bench is a column where the grid has room for one, a sheet where it does not", () => {
    expect(shellLayoutFor({ benchShown: true, sidebarShown: null }, WIDE)).toMatchObject({ benchOpen: true, benchIsColumn: true, benchIsSheet: false });
    expect(shellLayoutFor({ benchShown: true, sidebarShown: null }, NARROW)).toMatchObject({ benchOpen: true, benchIsColumn: false, benchIsSheet: true });
  });

  it("an explicitly opened bench survives a resize -- the same preference, either regime, stays open", () => {
    const prefs = { benchShown: true, sidebarShown: null };
    expect(shellLayoutFor(prefs, WIDE).benchOpen).toBe(true);
    expect(shellLayoutFor(prefs, NARROW).benchOpen).toBe(true);
  });

  it("the bench is column-capable at >= 1100px only: the bench regime and the sidebar regime are independent", () => {
    const layout = shellLayoutFor({ benchShown: true, sidebarShown: null }, { benchRegimeIsColumn: false, sidebarRegimeIsColumn: true });
    expect(layout).toMatchObject({ benchIsSheet: true, sidebarIsColumn: true });
  });

  it("THE SIDEBAR IS OPEN BY DEFAULT as a column in a wide window, exactly as before", () => {
    expect(shellLayoutFor(UNASKED, WIDE)).toMatchObject({ sidebarOpen: true, sidebarIsColumn: true, sidebarIsSheet: false });
  });

  it("...and closed by default as a sheet in a narrow one (a sheet over every narrow load would be wrong)", () => {
    expect(shellLayoutFor(UNASKED, NARROW)).toMatchObject({ sidebarOpen: false, sidebarIsColumn: false, sidebarIsSheet: false });
  });

  it("the sidebar can now be hidden at a wide width too: an explicit `false` leaves neither a column nor a sheet", () => {
    expect(shellLayoutFor({ benchShown: null, sidebarShown: false }, WIDE)).toMatchObject({
      sidebarOpen: false,
      sidebarIsColumn: false,
      sidebarIsSheet: false,
    });
  });

  it("an explicitly opened sidebar in a narrow window is a sheet", () => {
    expect(shellLayoutFor({ benchShown: null, sidebarShown: true }, NARROW)).toMatchObject({ sidebarIsColumn: false, sidebarIsSheet: true });
  });

  // The polish pass (2026-10-01): the narrow-width sheet (`ShellSheet`) already prints "Bench" and a
  // close button above its children, so the bench inside it must not draw its own title row too --
  // the word showed twice. `App` hands `BenchPanel` `titled={benchTitled}`.
  it("`benchTitled`: the bench draws its own title row in the grid column, and not in the sheet that already prints it", () => {
    expect(shellLayoutFor({ benchShown: true, sidebarShown: null }, WIDE)).toMatchObject({ benchIsColumn: true, benchIsSheet: false, benchTitled: true });
    expect(shellLayoutFor({ benchShown: true, sidebarShown: null }, NARROW)).toMatchObject({ benchIsColumn: false, benchIsSheet: true, benchTitled: false });
  });

  it("`benchTitled` is exactly `!benchIsSheet`, for every preference in both regimes (a closed bench draws nothing, so it stays true)", () => {
    for (const regimes of [WIDE, NARROW, { benchRegimeIsColumn: false, sidebarRegimeIsColumn: true }, { benchRegimeIsColumn: true, sidebarRegimeIsColumn: false }]) {
      for (const benchShown of [null, true, false]) {
        const layout = shellLayoutFor({ benchShown, sidebarShown: null }, regimes);
        expect(layout.benchTitled, JSON.stringify({ regimes, benchShown })).toBe(!layout.benchIsSheet);
      }
    }
    expect(shellLayoutFor(UNASKED, NARROW).benchTitled).toBe(true);
  });

  it("the sidebar's sheet does not untitle the bench: only the bench's OWN sheet does", () => {
    expect(shellLayoutFor({ benchShown: true, sidebarShown: true }, { benchRegimeIsColumn: true, sidebarRegimeIsColumn: false })).toMatchObject({
      sidebarIsSheet: true,
      benchIsSheet: false,
      benchTitled: true,
    });
  });

  it("`anySheetOpen` is true exactly when either panel is floated", () => {
    expect(shellLayoutFor(UNASKED, WIDE).anySheetOpen).toBe(false);
    expect(shellLayoutFor(UNASKED, NARROW).anySheetOpen).toBe(false);
    expect(shellLayoutFor({ benchShown: true, sidebarShown: null }, NARROW).anySheetOpen).toBe(true);
    expect(shellLayoutFor({ benchShown: null, sidebarShown: true }, NARROW).anySheetOpen).toBe(true);
    expect(shellLayoutFor({ benchShown: true, sidebarShown: true }, WIDE).anySheetOpen).toBe(false);
  });
});

describe("panelPreference -- what a show/hide request stores", () => {
  it("storing the regime's own default stores `null` (unpinned), so a dismissed SHEET never collapses the column it becomes at a wider width", () => {
    expect(panelPreference(false, false)).toBeNull(); // closing a sheet (or the bench) lands back on the default
    expect(panelPreference(true, true)).toBeNull(); // re-showing a hidden column does too
  });

  it("anything else is stored as a real boolean, which survives a resize", () => {
    expect(panelPreference(true, false)).toBe(true); // the human opened the (default-closed) bench
    expect(panelPreference(false, true)).toBe(false); // the human collapsed the (default-open) sidebar column
  });

  it("the bench's regime default is `false`: opening it stores `true`, closing it unpins -- the round trip leaves no residue", () => {
    const afterOpen = panelPreference(true, false);
    expect(afterOpen).toBe(true);
    expect(shellLayoutFor({ benchShown: afterOpen, sidebarShown: null }, { benchRegimeIsColumn: true, sidebarRegimeIsColumn: true }).benchOpen).toBe(true);
    const afterClose = panelPreference(false, false);
    expect(afterClose).toBeNull();
    expect(shellLayoutFor({ benchShown: afterClose, sidebarShown: null }, { benchRegimeIsColumn: true, sidebarRegimeIsColumn: true }).benchOpen).toBe(false);
  });
});

describe("gridTemplateColumnsFor -- the plan's track list", () => {
  it("the main column alone is `minmax(0, 1fr)` -- never a bare 1fr, which would refuse to shrink below its content", () => {
    expect(gridTemplateColumnsFor({ sidebarIsColumn: false, benchIsColumn: false })).toBe("minmax(0, 1fr)");
  });

  it("a sidebar column is `clamp(260px, 24vw, 340px)`", () => {
    expect(gridTemplateColumnsFor({ sidebarIsColumn: true, benchIsColumn: false })).toBe("clamp(260px, 24vw, 340px) minmax(0, 1fr)");
  });

  it("a bench column is 360px", () => {
    expect(gridTemplateColumnsFor({ sidebarIsColumn: false, benchIsColumn: true })).toBe("minmax(0, 1fr) 360px");
  });

  it("both, in DOM order: sidebar | main | bench", () => {
    expect(gridTemplateColumnsFor({ sidebarIsColumn: true, benchIsColumn: true })).toBe("clamp(260px, 24vw, 340px) minmax(0, 1fr) 360px");
  });
});

describe("activeSummaryOf -- the session the header describes", () => {
  it("is null until the entry sequence reaches `ready`: nothing is on screen to describe", () => {
    expect(activeSummaryOf(stateWith({}))).toBeNull();
  });

  it("is the roster's row for the active session -- T1b keeps its title filled there", () => {
    const state = stateWith({
      entry: { kind: "ready", models: [], summary: summaryFor("s1", { title: null }) },
      sessions: [summaryFor("s0"), summaryFor("s1", { title: "Fix image loading" })],
    });
    expect(activeSummaryOf(state)?.title).toBe("Fix image loading");
  });

  it("falls back to the entry's own summary while the roster has not caught up with a brand-new session", () => {
    const state = stateWith({
      entry: { kind: "ready", models: [], summary: summaryFor("s9", { cwd: "/Users/max/code/commander" }) },
      sessions: [summaryFor("s0")],
    });
    expect(activeSummaryOf(state)?.cwd).toBe("/Users/max/code/commander");
  });
});

describe("titleOfSession -- the Transcript's `titleFor` lookup", () => {
  const sessions = [summaryFor("a", { title: "First" }), summaryFor("b", { title: null })];

  it("is the roster title of the named session", () => {
    expect(titleOfSession(sessions, "a" as SessionId)).toBe("First");
  });

  it("is null while the server has no title for it, and for a session the roster does not list", () => {
    expect(titleOfSession(sessions, "b" as SessionId)).toBeNull();
    expect(titleOfSession(sessions, "missing" as SessionId)).toBeNull();
  });
});

describe("childSessionIdsOf -- the distinct child sessions of the active transcript's `task` cards", () => {
  function toolItem(call: string, child: string | null): ChatItem {
    return {
      kind: "tool",
      card: {
        call: call as ToolCallId,
        name: child === null ? "bash" : "task",
        summary: "s",
        state: { kind: "running" },
        index: 1,
        durationMs: null,
        exitCode: null,
        child: child === null ? null : { session: child as SessionId, description: "d", status: "running" },
        ranUnaskedInAuto: false,
      },
    };
  }

  it("is empty for an empty transcript", () => {
    expect(childSessionIdsOf([])).toEqual([]);
  });

  it("collects each task card's child session id, in order of first appearance", () => {
    expect(childSessionIdsOf([toolItem("c1", "kid-a"), toolItem("c2", "kid-b")])).toEqual(["kid-a", "kid-b"]);
  });

  it("is distinct: two cards naming the same child count once", () => {
    expect(childSessionIdsOf([toolItem("c1", "kid-a"), toolItem("c2", "kid-a"), toolItem("c3", "kid-b")])).toEqual(["kid-a", "kid-b"]);
  });

  it("skips tool cards that never spawned a child, and every non-tool item", () => {
    const items: ChatItem[] = [
      { kind: "notice", text: "hello" },
      toolItem("c1", null),
      toolItem("c2", "kid-a"),
      { kind: "user", text: "hi", echo: "confirmed", images: [] },
    ];
    expect(childSessionIdsOf(items)).toEqual(["kid-a"]);
  });
});

describe("dialectForModel -- the Sidebar's provider-monogram lookup", () => {
  const roster: ModelProfileView[] = [
    { name: "fast", model_tag: "gpt-x-mini", dialect: "openai", base_url: "http://127.0.0.1:11434", efforts: [], default_effort: null },
    { name: "claude-sonnet", model_tag: "claude-sonnet", dialect: "anthropic", base_url: "https://api.anthropic.com", efforts: [], default_effort: null },
  ];

  it("is the dialect of the profile whose NAME the session's model reads back as", () => {
    expect(dialectForModel(roster, "fast")).toBe("openai");
    expect(dialectForModel(roster, "claude-sonnet")).toBe("anthropic");
  });

  it("is null for a model the roster does not know, and for an empty roster", () => {
    expect(dialectForModel(roster, "retired-model")).toBeNull();
    expect(dialectForModel([], "fast")).toBeNull();
  });

  it("matches by name alone: a session whose model is another profile's raw `model_tag` borrows no dialect", () => {
    expect(dialectForModel(roster, "gpt-x-mini")).toBeNull();
  });
});

// ---------------------------------------------------------------------------------------
// Adversarial review B (2026-10-01), finding 2: `App`'s Escape listener moved from the bubble phase
// of `document` to the capture phase of `window`, so an Escape meant for an open panel or sheet is
// decided BEFORE the approval takeover's own capture listener can read it as "deny". Whether the
// listener sits in the right phase is a fact about a constant (no DOM here, Global Constraint 13);
// WHAT one Escape closes is a pure function of three booleans and one DOM fact. The ordering itself
// -- the panel closes and the approval stays -- is `tests/e2e/approvals.spec.ts` flow 3e.
// ---------------------------------------------------------------------------------------

describe("OVERLAY_ESCAPE_LISTENER_OPTIONS -- the Escape listener's phase, as data", () => {
  it("is the CAPTURE phase: it decides before the takeover's document-level capture listener can see the key", () => {
    expect(OVERLAY_ESCAPE_LISTENER_OPTIONS).toEqual({ capture: true });
    expect(OVERLAY_ESCAPE_LISTENER_OPTIONS.capture).toBe(true);
  });
});

describe("escapeClosureFor -- what one Escape closes, or null when it is not the shell's to handle", () => {
  const NONE = { activePanel: null, benchIsSheet: false, sidebarIsSheet: false } as const;
  const CLOSES_NOTHING = { panel: false, benchSheet: false, sidebarSheet: false } as const;
  const UNOWNED = { menuIsOpen: false, filledFieldInOverlay: false } as const;

  it("is null with nothing open: the key must reach the takeover (which denies, armed), the composer, or the field it was aimed at", () => {
    expect(escapeClosureFor(NONE, UNOWNED)).toBeNull();
    expect(escapeClosureFor(NONE, { menuIsOpen: true, filledFieldInOverlay: true })).toBeNull();
  });

  it("an open panel closes -- each of the three -- and takes no sheet with it", () => {
    for (const activePanel of ["status", "help", "settings"] as const) {
      expect(escapeClosureFor({ ...NONE, activePanel }, UNOWNED), activePanel).toEqual({ ...CLOSES_NOTHING, panel: true });
      // even with both sheets open behind it: one layer per key, the panel first
      expect(escapeClosureFor({ activePanel, benchIsSheet: true, sidebarIsSheet: true }, UNOWNED), activePanel).toEqual({
        ...CLOSES_NOTHING,
        panel: true,
      });
    }
  });

  it("with no panel, the open responsive sheets close -- the bench's, the sidebar's, or both together as before", () => {
    expect(escapeClosureFor({ ...NONE, benchIsSheet: true }, UNOWNED)).toEqual({ ...CLOSES_NOTHING, benchSheet: true });
    expect(escapeClosureFor({ ...NONE, sidebarIsSheet: true }, UNOWNED)).toEqual({ ...CLOSES_NOTHING, sidebarSheet: true });
    expect(escapeClosureFor({ ...NONE, benchIsSheet: true, sidebarIsSheet: true }, UNOWNED)).toEqual({
      ...CLOSES_NOTHING,
      benchSheet: true,
      sidebarSheet: true,
    });
  });

  it("an open popover (a role=menu menu, or the sidebar's project popover) owns Escape: the shell yields (null) over a panel and over a sheet alike, so one key closes one layer", () => {
    const menuOpen = { ...UNOWNED, menuIsOpen: true };
    expect(escapeClosureFor({ ...NONE, activePanel: "status" }, menuOpen)).toBeNull();
    expect(escapeClosureFor({ ...NONE, benchIsSheet: true }, menuOpen)).toBeNull();
    expect(escapeClosureFor({ activePanel: "settings", benchIsSheet: true, sidebarIsSheet: true }, menuOpen)).toBeNull();
    // The narrow sidebar sheet with the project popover open (App's DOM query reads it as `menuIsOpen`):
    // the first key is the popover's, so the shell yields; with the popover gone the next key closes the sheet.
    expect(escapeClosureFor({ ...NONE, sidebarIsSheet: true }, menuOpen)).toBeNull();
    expect(escapeClosureFor({ ...NONE, sidebarIsSheet: true }, UNOWNED)).toEqual({ ...CLOSES_NOTHING, sidebarSheet: true });
  });

  it("a filled text field inside the overlay clears itself first: the shell yields, so the sessions sheet's search keeps its Escape cascade", () => {
    const filledField = { ...UNOWNED, filledFieldInOverlay: true };
    expect(escapeClosureFor({ ...NONE, sidebarIsSheet: true }, filledField)).toBeNull();
    expect(escapeClosureFor({ ...NONE, activePanel: "status" }, filledField)).toBeNull();
    // ...and once the field is empty the very next key is the shell's, and closes the sheet
    expect(escapeClosureFor({ ...NONE, sidebarIsSheet: true }, UNOWNED)).toEqual({ ...CLOSES_NOTHING, sidebarSheet: true });
  });

  it("never closes a seated column: a layout with both panels as COLUMNS offers Escape nothing", () => {
    const layout = shellLayoutFor({ benchShown: true, sidebarShown: true }, { benchRegimeIsColumn: true, sidebarRegimeIsColumn: true });
    expect(layout.benchIsColumn && layout.sidebarIsColumn).toBe(true);
    expect(escapeClosureFor({ activePanel: null, benchIsSheet: layout.benchIsSheet, sidebarIsSheet: layout.sidebarIsSheet }, UNOWNED)).toBeNull();
  });
});

describe("isFilledFieldInOverlay -- Escape aimed at a text field with text in it, inside a dialog", () => {
  /** A plain object shaped like the DOM node a keydown was aimed at: `closest` answers whether it sits inside `ancestor`. */
  function field(shape: { readonly tagName: string; readonly type?: string; readonly value?: string; readonly inside?: string }): EventTarget {
    const { inside, ...properties } = shape;
    return { ...properties, closest: (selector: string) => (inside !== undefined && selector.includes(inside) ? {} : null), getAttribute: () => null } as unknown as EventTarget;
  }

  it("is true for a search box (or any text field) with a query, inside a role=dialog -- the sessions sheet", () => {
    expect(isFilledFieldInOverlay(field({ tagName: "INPUT", type: "search", value: "fix", inside: 'role="dialog"' }))).toBe(true);
    expect(isFilledFieldInOverlay(field({ tagName: "TEXTAREA", value: "x", inside: 'role="dialog"' }))).toBe(true);
  });

  it("is false once the field is empty: there is nothing to clear, so the key is the shell's", () => {
    expect(isFilledFieldInOverlay(field({ tagName: "INPUT", type: "search", value: "", inside: 'role="dialog"' }))).toBe(false);
  });

  it("is false for a filled field OUTSIDE an overlay: the composer's own Escape does not outrank an open panel", () => {
    expect(isFilledFieldInOverlay(field({ tagName: "TEXTAREA", value: "a draft" }))).toBe(false);
    expect(isFilledFieldInOverlay(field({ tagName: "INPUT", type: "search", value: "fix" }))).toBe(false);
  });

  it("is false for anything that is not a text field -- a button, a checkbox with its default `on` value, the page body, nothing at all", () => {
    expect(isFilledFieldInOverlay(field({ tagName: "BUTTON", value: "x", inside: 'role="dialog"' }))).toBe(false);
    expect(isFilledFieldInOverlay(field({ tagName: "INPUT", type: "checkbox", value: "on", inside: 'role="dialog"' }))).toBe(false);
    expect(isFilledFieldInOverlay(field({ tagName: "BODY", inside: 'role="dialog"' }))).toBe(false);
    expect(isFilledFieldInOverlay(null)).toBe(false);
    expect(isFilledFieldInOverlay({} as unknown as EventTarget)).toBe(false);
  });

  it("never throws on a node with no `closest` or no `value`", () => {
    expect(isFilledFieldInOverlay({ tagName: "INPUT", type: "text", value: "x" } as unknown as EventTarget)).toBe(false);
    expect(isFilledFieldInOverlay({ tagName: "INPUT", type: "text", closest: () => ({}) } as unknown as EventTarget)).toBe(false);
  });
});

// ---------------------------------------------------------------------------------------
// Review B, finding 7: the left sheet's header sat under the Electron shell's traffic lights.
// `ShellSheet` is exported so its markup can be pinned with no DOM.
// ---------------------------------------------------------------------------------------

describe("ShellSheet -- the left sheet's header clears the traffic lights and drags the window", () => {
  function renderSheet(side: "left" | "right"): string {
    return renderToStaticMarkup(createElement(ShellSheet, { side, label: side === "left" ? "Sessions" : "Bench", onClose: () => {}, children: null }));
  }
  /** The header row's opening tag: the `<div>` that holds the label and the close button. */
  function headerTag(markup: string): string {
    return markup.match(/<div[^>]*>(?=<span[^>]*>(?:Sessions|Bench)<\/span>)/)?.[0] ?? "";
  }

  it("the left header's left padding is the Window Controls Overlay variable, with a 16px gutter as the floor", () => {
    const header = headerTag(renderSheet("left"));
    expect(header).toContain("padding-left:max(16px, env(titlebar-area-x, 0px))");
  });

  it("the left header is a window drag region (the strip the lights sit in still moves the window), keeping its own look", () => {
    const header = headerTag(renderSheet("left"));
    expect(header).toContain("drag-region");
    for (const token of ["flex", "items-center", "justify-between", "border-b", "border-rule", "px-3", "py-2"]) {
      expect(header).toContain(token);
    }
  });

  it("the right (Bench) sheet's header is unchanged: no lights under it, so no padding variable and no drag region", () => {
    const header = headerTag(renderSheet("right"));
    expect(header).not.toContain("drag-region");
    expect(header).not.toContain("titlebar-area-x");
    expect(header).not.toContain("padding-left");
  });

  it("the sheet itself and its scrim stay `no-drag`, and the close button keeps its accessible name", () => {
    const markup = renderSheet("left");
    expect(markup).toMatch(/<div aria-hidden="true" class="no-drag fixed inset-0 z-30/);
    expect(markup).toMatch(/<div role="dialog" aria-label="Sessions" data-shell-sheet="left"[^>]*class="no-drag fixed inset-y-0 z-40/);
    expect(markup).toContain('aria-label="close Sessions"');
  });
});

// ---------------------------------------------------------------------------------------
// `Header.tsx`'s markup, statically rendered (`react-dom/server`, the pattern `ModeChip.test.ts`
// uses): the facts the shell, Electron and the e2e suite depend on. The ⋯ menu is closed in a
// static render (its open state is a `useState` default), so its rows are `menuModel.test.ts`'s.
// ---------------------------------------------------------------------------------------

function renderHeader(overrides: Partial<HeaderProps> = {}): string {
  return renderToStaticMarkup(
    createElement(Header, {
      title: "Cloudflare in project",
      subtitle: "commander · Connected",
      status: null,
      sidebarIsColumn: true,
      onShowSidebar: () => {},
      benchOpen: false,
      onToggleBench: () => {},
      view: "transcript",
      onSelectView: () => {},
      onOpenPanel: () => {},
      ...overrides,
    }),
  );
}

describe("Header -- the 44px strip", () => {
  it("is the window drag region: 44px tall, 26px side padding, page surface, no bottom border", () => {
    const markup = renderHeader();
    for (const token of ["drag-region", "h-[44px]", "px-[26px]", "bg-surface-page", "items-center", "gap-3", "shrink-0"]) {
      expect(markup).toContain(token);
    }
    expect(markup).not.toContain("border-b");
  });

  it("shows the title (bold, 13px) over the subtitle (grey, 11px)", () => {
    const markup = renderHeader();
    expect(markup).toContain(">Cloudflare in project<");
    expect(markup).toContain(">commander · Connected<");
    expect(markup).toMatch(/<h1[^>]*text-\[13px\][^>]*font-semibold[^>]*text-strong[^>]*>/);
    expect(markup).toMatch(/<p[^>]*text-\[11px\][^>]*text-muted[^>]*>/);
  });

  it("THE BENCH TOGGLE is the one element on the page carrying data-bench-toggle (Electron's ⌘B clicks it), reading `closed`", () => {
    const markup = renderHeader({ benchOpen: false });
    expect(markup.match(/data-bench-toggle/g)?.length).toBe(1);
    expect(markup).toContain('data-bench-toggle="closed"');
    expect(markup).toMatch(/<button[^>]*data-bench-toggle[^>]*aria-label="bench"[^>]*aria-pressed="false"/);
  });

  it("...and `open`, aria-pressed=true, once the bench is open -- still exactly one", () => {
    const markup = renderHeader({ benchOpen: true });
    expect(markup.match(/data-bench-toggle/g)?.length).toBe(1);
    expect(markup).toContain('data-bench-toggle="open"');
    expect(markup).toContain('aria-pressed="true"');
  });

  it("the ⋯ button is named `more`, opens a menu (aria-haspopup), and starts collapsed with no menu in the DOM", () => {
    const markup = renderHeader();
    expect(markup).toMatch(/<button[^>]*aria-label="more"[^>]*aria-haspopup="menu"[^>]*aria-expanded="false"/);
    expect(markup).not.toContain('role="menu"');
  });

  it("both right-hand buttons are 28px round hairline buttons with 16px icons", () => {
    const markup = renderHeader();
    expect(markup.match(/h-\[28px\] w-\[28px\]/g)?.length).toBe(2);
    expect(markup.match(/rounded-full border border-rule/g)?.length).toBe(2);
    expect(markup.match(/hover:bg-surface-field/g)?.length).toBe(2);
    expect(markup.match(/width="16"/g)?.length).toBe(2);
  });

  it("with the sidebar seated as a column the strip has no spacer and no `show sessions` toggle", () => {
    const markup = renderHeader({ sidebarIsColumn: true });
    expect(markup).not.toContain("show sessions");
    expect(markup).not.toContain("titlebar-area-x");
  });

  it("with the sidebar NOT a column: a spacer as wide as `env(titlebar-area-x)` (clear of the traffic lights), then the `show sessions` toggle", () => {
    const markup = renderHeader({ sidebarIsColumn: false });
    expect(markup).toContain("env(titlebar-area-x, 0px)");
    expect(markup).toMatch(/<button[^>]*data-shell-sessions-open[^>]*aria-label="show sessions"/);
    expect(markup.indexOf("titlebar-area-x")).toBeLessThan(markup.indexOf("show sessions"));
  });

  it("the header's interactive elements are, in DOM order: show sessions (when shown), bench, more", () => {
    const markup = renderHeader({ sidebarIsColumn: false });
    const order = ['aria-label="show sessions"', 'aria-label="bench"', 'aria-label="more"'].map((needle) => markup.indexOf(needle));
    expect(order.every((position) => position >= 0)).toBe(true);
    expect([...order].sort((a, b) => a - b)).toEqual(order);
    // and the buttons are the ONLY buttons: nothing else interactive hides in the strip
    expect(markup.match(/<button/g)?.length).toBe(3);
    expect(renderHeader({ sidebarIsColumn: true }).match(/<button/g)?.length).toBe(2);
  });

  it("carries none of the retired status bar's controls: no tablist, no Bench/Status/Help/Settings links", () => {
    const markup = renderHeader();
    expect(markup).not.toContain('role="tablist"');
    expect(markup).not.toContain('role="tab"');
    for (const word of [">status<", ">help<", ">settings<", ">Bench<", ">Sessions<"]) {
      expect(markup).not.toContain(word);
    }
  });
});

// The status chip's markup -- its always-mounted live region, body ink on the tint, the role colour
// as a dot -- is `Header.test.ts`'s (review B2, 2026-10-01). The describe that used to sit here
// asserted the old chip (role colour as TEXT, no live region while idle) and was superseded by it.
