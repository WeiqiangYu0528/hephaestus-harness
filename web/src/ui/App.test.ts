// `App.tsx` is a `.tsx` render (JSX) with no DOM to render into at layer 1 (Global Constraint
// 13, no jsdom; the coordinator's Batch W3 addendum #7). `dataAttributesFor` is the pure part
// of it -- the `data-*` contract this task declares once (spec §10.3 mechanism 3) -- and is
// exactly what a layer-1 test CAN assert against with no DOM at all: this file imports it
// straight out of the `.tsx` module (no JSX needed here) and checks its output directly.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { DATA_ATTRIBUTES } from "../constants";
import { initialState } from "../runtime/store";
import type { AppState, ChatItem } from "../runtime/store";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import {
  activeSummaryOf,
  childSessionIdsOf,
  dataAttributesFor,
  dialectForModel,
  gridTemplateColumnsFor,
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
    { name: "fast", model_tag: "gpt-x-mini", dialect: "openai", base_url: "http://127.0.0.1:11434" },
    { name: "claude-sonnet", model_tag: "claude-sonnet", dialect: "anthropic", base_url: "https://api.anthropic.com" },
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

describe("Header -- the status chip, only for a status worth saying", () => {
  it("renders no chip with no session, or for an idle one", () => {
    expect(renderHeader({ status: null })).not.toContain('role="status"');
    expect(renderHeader({ status: "ready" })).not.toContain('role="status"');
  });

  // The polish pass (2026-10-01): the labels are in sentence case, like the sidebar card's. The
  // `data-session-status` attribute is the raw state and stays lower-case -- it is what the e2e
  // suite and Electron read, never the chip's text.
  it("working: `bg-tint-accent text-live`, labelled `Working`, mirroring data-session-status", () => {
    const markup = renderHeader({ status: "working" });
    expect(markup).toMatch(/<span[^>]*role="status"[^>]*data-session-status="working"[^>]*>Working<\/span>/);
    expect(markup).toContain("bg-tint-accent text-live");
  });

  it("needs approval and needs input: `bg-tint-accent text-accent`", () => {
    for (const [status, label] of [
      ["approval", "Needs approval"],
      ["input", "Needs input"],
    ] as const) {
      const markup = renderHeader({ status });
      expect(markup).toContain(`>${label}</span>`);
      expect(markup).toContain(`data-session-status="${status}"`);
      expect(markup).toContain("bg-tint-accent text-accent");
    }
  });

  it("failed: `bg-tint-bad text-danger`", () => {
    const markup = renderHeader({ status: "failed" });
    expect(markup).toContain(">Failed</span>");
    expect(markup).toContain("bg-tint-bad text-danger");
  });

  it("anything else (monitoring): `bg-surface-field text-muted`", () => {
    const markup = renderHeader({ status: "monitoring" });
    expect(markup).toContain(">Monitoring</span>");
    expect(markup).toContain("bg-surface-field text-muted");
  });

  it("is a small pill: rounded-full, px-2 py-px, 11px medium", () => {
    const markup = renderHeader({ status: "working" });
    for (const token of ["rounded-full", "px-2", "py-px", "text-[11px]", "font-medium"]) {
      expect(markup).toContain(token);
    }
  });
});
