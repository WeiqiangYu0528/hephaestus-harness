import { describe, expect, it } from "vitest";

import { parseCommand, resolveModel } from "./commands";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";

function model(overrides: Partial<ModelProfileView> = {}): ModelProfileView {
  return { name: "default", model_tag: "gpt-4o", dialect: "openai", base_url: "http://x", ...overrides };
}

describe("parseCommand", () => {
  it("plain text is not a command", () => {
    expect(parseCommand("run the tests")).toEqual({ kind: "not_a_command" });
    expect(parseCommand("")).toEqual({ kind: "not_a_command" });
  });

  it("/new survives unchanged (spec §6.4)", () => {
    expect(parseCommand("/new")).toEqual({ kind: "new" });
  });

  it("/model <name> survives (Constraint 4/item 3 landed)", () => {
    expect(parseCommand("/model gpt-4o")).toEqual({ kind: "model", name: "gpt-4o" });
    expect(parseCommand("/model  local-llama  ")).toEqual({ kind: "model", name: "local-llama" });
  });

  it("/model with no argument is unknown, not a silent no-op", () => {
    expect(parseCommand("/model")).toEqual({ kind: "unknown", raw: "/model" });
    expect(parseCommand("/model ")).toEqual({ kind: "unknown", raw: "/model" });
  });

  it("/compact with no argument survives (compaction.md §9.1 item 2)", () => {
    expect(parseCommand("/compact")).toEqual({ kind: "compact" });
    expect(parseCommand("  /compact  ")).toEqual({ kind: "compact" });
  });

  it("/compact rejects an argument -- the harness owns the cut (compaction.md §6.1), the inverse of /model's rule", () => {
    expect(parseCommand("/compact prune")).toEqual({ kind: "unknown", raw: "/compact prune" });
  });

  it("/sessions, /status, /help become UI (spec §6.4)", () => {
    expect(parseCommand("/sessions")).toEqual({ kind: "ui", target: "sessions" });
    expect(parseCommand("/status")).toEqual({ kind: "ui", target: "status" });
    expect(parseCommand("/help")).toEqual({ kind: "ui", target: "help" });
  });

  it("/context, /log, /seq, /export, /wire, /quit are dropped (Task 17 rows)", () => {
    for (const name of ["context", "log", "seq", "export", "wire", "quit"]) {
      expect(parseCommand(`/${name}`)).toEqual({ kind: "dropped", name });
    }
  });

  it("an unrecognized command names itself, verbatim", () => {
    expect(parseCommand("/frobnicate")).toEqual({ kind: "unknown", raw: "/frobnicate" });
  });

  it("command names are matched case-insensitively", () => {
    expect(parseCommand("/NEW")).toEqual({ kind: "new" });
    expect(parseCommand("/Model gpt-4o")).toEqual({ kind: "model", name: "gpt-4o" });
  });

  it("leading/trailing whitespace around the whole line does not defeat detection", () => {
    expect(parseCommand("  /new  ")).toEqual({ kind: "new" });
  });
});

describe("resolveModel", () => {
  const roster = [model({ name: "default", model_tag: "gpt-4o" }), model({ name: "local", model_tag: "llama3" })];

  it("matches by the selection key (name) first", () => {
    expect(resolveModel(roster, "local")).toEqual(roster[1]);
  });

  it("falls back to matching by model_tag", () => {
    expect(resolveModel(roster, "llama3")).toEqual(roster[1]);
  });

  it("name wins a tie over model_tag", () => {
    const tied = [model({ name: "a", model_tag: "shared" }), model({ name: "shared", model_tag: "other" })];
    expect(resolveModel(tied, "shared")).toEqual(tied[1]);
  });

  it("returns null for no match, never throws", () => {
    expect(resolveModel(roster, "nonexistent")).toBeNull();
    expect(resolveModel([], "anything")).toBeNull();
  });
});
