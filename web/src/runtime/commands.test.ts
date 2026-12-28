import { describe, expect, it } from "vitest";

import { BUILTIN_SLASH_VERBS, parseCommand, resolveModel, resolveSlashLine } from "./commands";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";

function model(overrides: Partial<ModelProfileView> = {}): ModelProfileView {
  return { name: "default", model_tag: "gpt-4o", dialect: "openai", base_url: "http://x", efforts: [], default_effort: null, ...overrides };
}

describe("parseCommand", () => {
  it("reserves goal controls and retains the full objective, even with a skill named goal", () => {
    expect(parseCommand("/goal")).toEqual({ kind: "goal", argument: "" });
    expect(parseCommand("/goal PAUSE")).toEqual({ kind: "goal", argument: "pause" });
    expect(resolveSlashLine("/goal Resume the Parser", BUILTIN_SLASH_VERBS, ["goal"]))
      .toEqual({ kind: "goal", argument: "Resume the Parser" });
    expect(resolveSlashLine("/skill goal", BUILTIN_SLASH_VERBS, ["goal"]))
      .toEqual({ kind: "skill", name: "goal", arguments: null });
  });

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

  // skills-plan.md Task 16 (skills.md §10.1): `/skill <name> [args]`, the canonical form.
  it("/skill <name> [args] carries the name and the verbatim argument string", () => {
    expect(parseCommand("/skill code-review src/auth.rs")).toEqual({
      kind: "skill",
      name: "code-review",
      arguments: "src/auth.rs",
    });
    // No arguments at all: `null`, never `""` (skills.md §7.2's own distinction).
    expect(parseCommand("/skill code-review")).toEqual({ kind: "skill", name: "code-review", arguments: null });
  });

  it("/skill with no name is unknown, the same shape /model's own missing-argument rule uses", () => {
    expect(parseCommand("/skill")).toEqual({ kind: "unknown", raw: "/skill" });
    expect(parseCommand("/skill   ")).toEqual({ kind: "unknown", raw: "/skill" });
  });

  it("/skills becomes UI: the composer's own `/` menu (skills.md §10.2)", () => {
    expect(parseCommand("/skills")).toEqual({ kind: "ui", target: "skills" });
  });
});

// skills-plan.md Task 16 (skills.md §10.1): the `/name` sugar's own resolver --
// `crates/tui/src/command.rs::parse`'s resolution order, ported: built-ins first, always; then
// a known skill name; then unknown.
describe("resolveSlashLine", () => {
  it("plain text is not a command", () => {
    expect(resolveSlashLine("hello", BUILTIN_SLASH_VERBS, [])).toEqual({ kind: "not_a_command" });
  });

  // Test (3): `/status` parses as the BUILT-IN even when a skill is literally named `status` --
  // built-ins always win, and `/skill status` is the escape hatch (the pinning test).
  it("/status is the built-in EVEN WHEN a skill named status exists", () => {
    const known = ["status", "wire", "quit"];
    expect(resolveSlashLine("/status", BUILTIN_SLASH_VERBS, known)).toEqual({ kind: "ui", target: "status" });
    // The escape hatch: `/skill status` reaches the skill a bare `/status` cannot.
    expect(resolveSlashLine("/skill status", BUILTIN_SLASH_VERBS, known)).toEqual({
      kind: "skill",
      name: "status",
      arguments: null,
    });
  });

  // Test (2): `/code-review x` with `code-review` known parses to the EXACT SAME `ParsedCommand`
  // as spelling it out with `/skill`.
  it("a known skill name is sugar for /skill <name>, byte-identical either way", () => {
    const known = ["code-review", "release-notes"];
    const sugar = resolveSlashLine("/code-review x", BUILTIN_SLASH_VERBS, known);
    const spelled = resolveSlashLine("/skill code-review x", BUILTIN_SLASH_VERBS, known);
    expect(sugar).toEqual(spelled);
    expect(sugar).toEqual({ kind: "skill", name: "code-review", arguments: "x" });
    // No arguments: still sugar, still `null`.
    expect(resolveSlashLine("/release-notes", BUILTIN_SLASH_VERBS, known)).toEqual({
      kind: "skill",
      name: "release-notes",
      arguments: null,
    });
  });

  // Test (4): `/nope` with an EMPTY known list is unknown.
  it("/nope with no known skills is unknown", () => {
    expect(resolveSlashLine("/nope", BUILTIN_SLASH_VERBS, [])).toEqual({ kind: "unknown", raw: "/nope" });
  });

  it("an unknown verb that is also not a known skill names itself, verbatim", () => {
    expect(resolveSlashLine("/nope", BUILTIN_SLASH_VERBS, ["code-review"])).toEqual({ kind: "unknown", raw: "/nope" });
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
