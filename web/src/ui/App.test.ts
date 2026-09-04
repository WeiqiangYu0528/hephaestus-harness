// `App.tsx` is a `.tsx` render (JSX) with no DOM to render into at layer 1 (Global Constraint
// 13, no jsdom; the coordinator's Batch W3 addendum #7). `dataAttributesFor` is the pure part
// of it -- the `data-*` contract this task declares once (spec §10.3 mechanism 3) -- and is
// exactly what a layer-1 test CAN assert against with no DOM at all: this file imports it
// straight out of the `.tsx` module (no JSX needed here) and checks its output directly.
import { describe, expect, it } from "vitest";

import { DATA_ATTRIBUTES } from "../constants";
import { initialState } from "../runtime/store";
import type { AppState } from "../runtime/store";
import { dataAttributesFor } from "./App";

function stateWith(overrides: Partial<AppState>): AppState {
  return { ...initialState(), ...overrides };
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

  it("reports data-approval as open once a request is queued (Task 13's own small necessary widening of this file)", () => {
    const state = stateWith({
      approvals: [
        {
          approval: 0 as never,
          session: "s1" as never,
          prompt: { call: "toolu_1" as never, name: "bash", args: { command: "date" }, summary: "s", policy: "p" },
        },
      ],
    });
    expect(dataAttributesFor(state)[DATA_ATTRIBUTES.approval]).toBe("open");
  });
});
