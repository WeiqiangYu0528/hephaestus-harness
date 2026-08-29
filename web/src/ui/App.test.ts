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

  it("declares every attribute this task's contract names, even as a placeholder", () => {
    const attrs = dataAttributesFor(stateWith({}));
    for (const name of Object.values(DATA_ATTRIBUTES)) {
      expect(attrs).toHaveProperty(name);
    }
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
