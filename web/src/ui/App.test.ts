// `App.tsx` is a `.tsx` render (JSX) with no DOM to render into at layer 1 (Global Constraint
// 13, no jsdom; the coordinator's Batch W3 addendum #7). `dataAttributesFor` is the pure part
// of it -- the `data-*` contract this task declares once (spec §10.3 mechanism 3) -- and is
// exactly what a layer-1 test CAN assert against with no DOM at all: this file imports it
// straight out of the `.tsx` module (no JSX needed here) and checks its output directly.
import { describe, expect, it } from "vitest";

import { DATA_ATTRIBUTES } from "../constants";
import type { AppState } from "../runtime/store";
import { dataAttributesFor } from "./App";

function stateWith(connection: AppState["connection"]): AppState {
  return { connection, appliedCount: 0 };
}

describe("dataAttributesFor", () => {
  it("reports the connection type and attempt count", () => {
    const attrs = dataAttributesFor(stateWith({ type: "reconnecting", attempt: 4, retryInSeconds: 2 }));
    expect(attrs[DATA_ATTRIBUTES.connection]).toBe("reconnecting");
    expect(attrs[DATA_ATTRIBUTES.attempts]).toBe("4");
  });

  it("reports zero attempts outside reconnecting", () => {
    const attrs = dataAttributesFor(stateWith({ type: "connected" }));
    expect(attrs[DATA_ATTRIBUTES.connection]).toBe("connected");
    expect(attrs[DATA_ATTRIBUTES.attempts]).toBe("0");
  });

  it("declares every attribute this task's contract names, even as a placeholder", () => {
    const attrs = dataAttributesFor(stateWith({ type: "connecting" }));
    for (const name of Object.values(DATA_ATTRIBUTES)) {
      expect(attrs).toHaveProperty(name);
    }
  });
});
