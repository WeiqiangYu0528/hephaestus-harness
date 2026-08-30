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

// Coordinator finding (live-Ollama drive, 2026-08-30): an Ollama-discovered model's row rendered
// a redundant second line -- "qwen3.8:27b-mlx · qwen3.8:27b-mlx · openai" -- because a discovered
// `ModelProfileView` has no `[models.<name>]` table name of its own, so its `name` IS its
// `model_tag` verbatim (`ModelProfileView.name`'s own doc: "the default profile's key is its own
// model tag"), and the row's first line already renders `name`. `detail` is the row's own second
// line, derived once here rather than re-derived (or, worse, left to duplicate itself) at render
// time: `tag · dialect` for a NAMED profile, where the tag actually disambiguates something the
// name does not already say -- just `dialect` alone when they are identical, since repeating the
// same string right under itself states nothing new.
describe("ModelRowFacts.detail -- the popover row's own second line, never the name repeated as its own tag", () => {
  it("renders `tag · dialect` for a named profile, where the tag differs from the name", () => {
    const roster = [model({ name: "local", model_tag: "qwen3.8:27b-mlx", dialect: "openai" })];
    expect(modelChipFacts(roster, "local").rows[0]?.detail).toBe("qwen3.8:27b-mlx · openai");
  });

  it("renders just the dialect when tag === name (an Ollama-discovered model) -- no redundant repeat", () => {
    const roster = [model({ name: "qwen3.8:27b-mlx", model_tag: "qwen3.8:27b-mlx", dialect: "openai" })];
    expect(modelChipFacts(roster, "qwen3.8:27b-mlx").rows[0]?.detail).toBe("openai");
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
