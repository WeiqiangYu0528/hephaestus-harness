import { describe, expect, it } from "vitest";

import {
  cancelModelSwitch,
  closeModelMenu,
  confirmModelSwitch,
  initialModelMenuState,
  modelChipFacts,
  modelChipHandlers,
  modelRowBadge,
  pickModelRow,
  toggleModelMenu,
} from "./ModelChip";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";

function model(overrides: Partial<ModelProfileView> = {}): ModelProfileView {
  return {
    name: "local",
    model_tag: "qwen3.8:27b-mlx",
    dialect: "openai (ollama)",
    base_url: "http://127.0.0.1:11434",
    ...overrides,
  };
}

describe("modelChipFacts -- Constraint 2's gate, and the roster row facts", () => {
  it("is hidden on an empty roster (the only way an unserved Models capability ever reaches this component -- see the doc on `visible`)", () => {
    expect(modelChipFacts([], "anything").visible).toBe(false);
  });

  it("is visible with a non-empty roster", () => {
    expect(modelChipFacts([model()], "local").visible).toBe(true);
  });

  it("carries the current name through verbatim -- no re-derivation", () => {
    expect(modelChipFacts([model()], "local").currentName).toBe("local");
  });

  it("marks a row current by name OR by model_tag -- the same either/or `runtime/reducer.ts`'s own switch_model check uses", () => {
    const roster = [model({ name: "default", model_tag: "gpt-4o" })];
    expect(modelChipFacts(roster, "default").rows[0]?.isCurrent).toBe(true);
    expect(modelChipFacts(roster, "gpt-4o").rows[0]?.isCurrent).toBe(true);
    expect(modelChipFacts(roster, "something-else").rows[0]?.isCurrent).toBe(false);
  });

  it("marks only roster[0] as default, regardless of which one is current", () => {
    const roster = [model({ name: "first" }), model({ name: "second" })];
    const facts = modelChipFacts(roster, "second");
    expect(facts.rows[0]).toMatchObject({ name: "first", isDefault: true, isCurrent: false });
    expect(facts.rows[1]).toMatchObject({ name: "second", isDefault: false, isCurrent: true });
  });
});

describe("modelRowBadge -- both conditions independent, per InContext.dc.html's own combined case", () => {
  it("renders nothing for neither", () => {
    expect(modelRowBadge({ isCurrent: false, isDefault: false })).toBe("");
  });
  it("renders current alone", () => {
    expect(modelRowBadge({ isCurrent: true, isDefault: false })).toBe("· current");
  });
  it("renders default alone", () => {
    expect(modelRowBadge({ isCurrent: false, isDefault: true })).toBe("· default");
  });
  it("renders both together when a roster[0] entry is also the active model", () => {
    expect(modelRowBadge({ isCurrent: true, isDefault: true })).toBe("· current · default");
  });
});

describe("the popover's local menu state machine (no DOM, no store -- Main.dc.html's own renderVals, ported)", () => {
  it("starts closed with nothing staged", () => {
    expect(initialModelMenuState()).toEqual({ open: false, pending: null });
  });

  it("toggle opens a closed menu", () => {
    expect(toggleModelMenu(initialModelMenuState())).toEqual({ open: true, pending: null });
  });

  it("toggle closes an open menu and drops any staged pick", () => {
    expect(toggleModelMenu({ open: true, pending: "local" })).toEqual({ open: false, pending: null });
  });

  it("picking the CURRENT row closes the menu with no staged pick", () => {
    const next = pickModelRow({ name: "local", isCurrent: true });
    expect(next).toEqual({ open: false, pending: null });
  });

  it("picking a DIFFERENT row stages it for confirmation, menu stays open", () => {
    const next = pickModelRow({ name: "sonnet", isCurrent: false });
    expect(next).toEqual({ open: true, pending: "sonnet" });
  });

  it("cancel drops the staged pick but keeps the menu open on the row list", () => {
    const staged = pickModelRow({ name: "sonnet", isCurrent: false });
    expect(cancelModelSwitch(staged)).toEqual({ open: true, pending: null });
  });

  it("confirm closes the menu entirely (the wire half is a separate, explicit dispatch -- see modelChipHandlers below)", () => {
    expect(confirmModelSwitch()).toEqual({ open: false, pending: null });
  });

  it("Esc / click-outside close the same way the chip's own toggle-to-close does", () => {
    expect(closeModelMenu()).toEqual({ open: false, pending: null });
  });
});

describe("modelChipHandlers -- wires the confirm button to the EXISTING /model AppEvent, no second path", () => {
  it("dispatches exactly switch_model { name }, the same event `reducer.test.ts`'s own \"/model switching\" tests prove runs the three-request unsubscribe -> create -> subscribe chain and pushes the new-session notice", () => {
    const dispatched: unknown[] = [];
    const store = { getSnapshot: () => { throw new Error("unused"); }, subscribe: () => () => {}, dispatch: (e: unknown) => dispatched.push(e) };
    const handlers = modelChipHandlers(store);
    handlers.onSwitchModel("sonnet");
    expect(dispatched).toEqual([{ type: "switch_model", name: "sonnet" }]);
  });

  it("picking-current never reaches this handler at all (asserted at the pure-state level above: pickModelRow's current branch never produces a `pending` for confirmModelSwitch/onSwitchModel to act on)", () => {
    // No store interaction to assert here, deliberately -- the guarantee is structural: the
    // confirm strip (and therefore `handleConfirm`/`onSwitchModel`) only ever renders/fires
    // when `menu.pending !== null`, and `pickModelRow`'s own test above proves the current row
    // never sets `pending`.
    expect(pickModelRow({ name: "local", isCurrent: true }).pending).toBeNull();
  });
});
