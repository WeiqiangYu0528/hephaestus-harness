// `traceRows.ts`'s own test file (observability-plan.md Task 4, "Tests first"): the rail-glyph
// record is exhaustive over `TraceRow["kind"]`; each row kind's rendering, including
// `(tool call only)` and `—`; sentence-cased labels; the compacted row's own strata sentence for
// all three `ShadowCause` variants. No DOM (Global Constraint 13).
import { describe, expect, it } from "vitest";

import type { TraceRow } from "../projection/trace";
import type { Sanitized } from "../projection/sanitize";
import type { Seq } from "../wire/generated/Seq";
import type { StepId } from "../wire/generated/StepId";
import type { TurnId } from "../wire/generated/TurnId";
import {
  assistantRowText,
  cellText,
  compactedRowText,
  EMPTY_CELL,
  originLabel,
  RAIL_GLYPH,
  railGlyphFor,
  rowFillClass,
  sentenceCase,
  TOOL_CALL_ONLY_TEXT,
  toolRowFields,
} from "./traceRows";

function seq(n: number): Seq {
  return n as Seq;
}
function turn(n: number): TurnId {
  return n as TurnId;
}
function step(t: number, s: number): StepId {
  return { turn: turn(t), step: s };
}
function sanitized(s: string): Sanitized {
  return s as unknown as Sanitized;
}

describe("RAIL_GLYPH -- total over TraceRow[\"kind\"]", () => {
  it("assigns a glyph to each row kind including provider compatibility", () => {
    expect(RAIL_GLYPH).toEqual({
      compatibility: "none",
      recovery: "none",
      input: "hollow",
      assistant: "solid",
      tool: "solid",
      compacted: "dashed",
      turn_end: "none",
    });
  });

  it("railGlyphFor reads the same record for a real row of each kind", () => {
    const input: TraceRow = { kind: "input", seq: seq(1), turn: turn(1), step: step(1, 1), origin: "human", text: sanitized("hi") };
    const assistant: TraceRow = { kind: "assistant", seq: seq(2), turn: turn(1), step: step(1, 1), text: sanitized("hi") };
    const tool: TraceRow = {
      kind: "tool",
      seq: seq(3),
      turn: turn(1),
      step: step(1, 1),
      call: "c1" as never,
      name: sanitized("read"),
      argsSummary: sanitized("a.txt"),
      resultPreview: null,
      durationMs: null,
      failed: false,
      skipped: false,
      skipReason: null,
    };
    const compacted: TraceRow = { kind: "compacted", seq: seq(4), cause: { cause: "pruning", nodes_pruned: 1 } };
    const turnEnd: TraceRow = { kind: "turn_end", seq: seq(5), turn: turn(1), reason: "completed", durationMs: 100 };
    expect(railGlyphFor(input)).toBe("hollow");
    expect(railGlyphFor(assistant)).toBe("solid");
    expect(railGlyphFor(tool)).toBe("solid");
    expect(railGlyphFor(compacted)).toBe("dashed");
    expect(railGlyphFor(turnEnd)).toBe("none");
  });
});

describe("cellText -- the empty-cell rule", () => {
  it("passes a real string through unchanged", () => {
    expect(cellText("hello")).toBe("hello");
  });

  it("renders EMPTY_CELL (—) for null, never a blank string", () => {
    expect(cellText(null)).toBe(EMPTY_CELL);
    expect(EMPTY_CELL).toBe("—");
  });
});

describe("rowFillClass -- selected, hovered, or neither", () => {
  it("gives the selected row --surface-selected", () => {
    expect(rowFillClass(true, true)).toBe("bg-surface-selected");
  });

  it("never lets the hover fill reach the selected row -- it would blink the selection off under the pointer", () => {
    expect(rowFillClass(true, true)).not.toContain("hover:");
    expect(rowFillClass(true, false)).not.toContain("hover:");
  });

  it("gives a clickable, unselected row a hover fill one step lighter", () => {
    expect(rowFillClass(false, true)).toBe("hover:bg-surface-field");
  });

  it("gives a row nothing can select no fill at all", () => {
    expect(rowFillClass(false, false)).toBe("");
  });
});

describe("sentenceCase -- the first character up, everything else untouched", () => {
  it("capitalises the first letter of a lowercase sentence", () => {
    expect(sentenceCase("turn completed")).toBe("Turn completed");
    expect(sentenceCase("you stopped it")).toBe("You stopped it");
  });

  it("leaves the rest of the text exactly as it was -- never title case", () => {
    expect(sentenceCase("the harness stopped between steps")).toBe("The harness stopped between steps");
    expect(sentenceCase("a TTFT of 12ms")).toBe("A TTFT of 12ms");
  });

  it("is a no-op on an empty string and on text that already starts upper-case", () => {
    expect(sentenceCase("")).toBe("");
    expect(sentenceCase("Turn completed")).toBe("Turn completed");
  });
});

describe("originLabel -- total over UserOrigin, sentence case", () => {
  it("uses §4.4's own four example words, capitalised", () => {
    expect(originLabel("human")).toBe("You");
    expect(originLabel("steer")).toBe("Steered");
    expect(originLabel("skill")).toBe("Skill");
    expect(originLabel("synthetic")).toBe("Synthetic");
  });

  it("spells out the two origins that used to leak their wire identifiers", () => {
    expect(originLabel("follow_up")).toBe("Follow-up");
    expect(originLabel("project_instructions")).toBe("Project instructions");
  });

  it("never shows an underscore or starts lower-case, for any origin", () => {
    for (const origin of ["human", "steer", "follow_up", "project_instructions", "synthetic", "skill"] as const) {
      expect(originLabel(origin)).not.toContain("_");
      expect(originLabel(origin)).toBe(sentenceCase(originLabel(origin)));
    }
  });
});

describe("assistantRowText -- the honest (tool call only) sentence", () => {
  it("returns the row's own text when it carried any", () => {
    const row: Extract<TraceRow, { kind: "assistant" }> = { kind: "assistant", seq: seq(1), turn: turn(1), step: step(1, 1), text: sanitized("hello") };
    expect(assistantRowText(row)).toBe("hello");
  });

  it("returns the exact deepseek wording for a call-only message (text: null)", () => {
    const row: Extract<TraceRow, { kind: "assistant" }> = { kind: "assistant", seq: seq(1), turn: turn(1), step: step(1, 1), text: null };
    expect(assistantRowText(row)).toBe(TOOL_CALL_ONLY_TEXT);
    expect(TOOL_CALL_ONLY_TEXT).toBe("(tool call only)");
  });
});

describe("toolRowFields -- name, args, result, each falling back to the empty cell", () => {
  function toolRow(overrides: Partial<Extract<TraceRow, { kind: "tool" }>> = {}): Extract<TraceRow, { kind: "tool" }> {
    return {
      kind: "tool",
      seq: seq(1),
      turn: turn(1),
      step: step(1, 1),
      call: "c1" as never,
      name: sanitized("read"),
      argsSummary: sanitized("a.txt"),
      resultPreview: sanitized("12 lines"),
      durationMs: 5,
      failed: false,
      skipped: false,
      skipReason: null,
      ...overrides,
    };
  }

  it("renders every field when all three are present", () => {
    expect(toolRowFields(toolRow())).toEqual({ name: "read", args: "a.txt", result: "12 lines" });
  });

  it("falls back to the empty cell for a still-running call (resultPreview: null)", () => {
    expect(toolRowFields(toolRow({ resultPreview: null })).result).toBe(EMPTY_CELL);
  });

  it("falls back to the empty cell for a skipped call's own missing name/args", () => {
    const skipped = toolRow({ name: null, argsSummary: null, resultPreview: null, skipped: true, skipReason: "aborted" });
    expect(toolRowFields(skipped)).toEqual({ name: EMPTY_CELL, args: EMPTY_CELL, result: EMPTY_CELL });
  });
});

describe("compactedRowText -- the strata sentence, built from the raw ShadowCause", () => {
  it("pruning: singular vs plural", () => {
    expect(compactedRowText({ cause: "pruning", nodes_pruned: 1 })).toBe("1 tool output trimmed");
    expect(compactedRowText({ cause: "pruning", nodes_pruned: 3 })).toBe("3 tool outputs trimmed");
  });

  it("summary: names the model and the token delta, thousands-grouped", () => {
    expect(compactedRowText({ cause: "summary", model: "claude-sonnet", tokens_before: 12_345, tokens_after: 6_789 })).toBe(
      "summarized by claude-sonnet (12,345 → 6,789 tokens)",
    );
  });

  it("oversized_output: bytes, tokens, and the saved path", () => {
    expect(compactedRowText({ cause: "oversized_output", path: "/tmp/out.txt", bytes: 4096, tokens: 900 })).toBe(
      "output evicted (4096 bytes, 900 tokens) -- saved to /tmp/out.txt",
    );
  });
});
