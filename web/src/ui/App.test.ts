// `App.tsx` is a `.tsx` render (JSX) with no DOM to render into at layer 1 (Global Constraint
// 13, no jsdom; the coordinator's Batch W3 addendum #7). `dataAttributesFor` is the pure part
// of it -- the `data-*` contract this task declares once (spec §10.3 mechanism 3) -- and is
// exactly what a layer-1 test CAN assert against with no DOM at all: this file imports it
// straight out of the `.tsx` module (no JSX needed here) and checks its output directly.
import { describe, expect, it } from "vitest";

import { DATA_ATTRIBUTES } from "../constants";
import { initialState } from "../runtime/store";
import type { AppState } from "../runtime/store";
import type { SessionId } from "../wire/generated/SessionId";
import { dataAttributesFor, sessionKeysFor } from "./App";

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
