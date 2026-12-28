// The step list's pure presentation half (observability-plan.md Task 4; observability.md §4.4).
// Every row's TEXT already arrived built, truncated and sanitized from `TraceLog.rows()`
// (`projection/trace.ts`'s own ruling, §1.3) -- this module decides only what a row LOOKS like:
// which rail glyph it draws, what an empty cell shows, how a row's label is cased, and the one
// field this file must still build itself, the compacted row's strata sentence (below).
//
// Imports the `TraceRow` type and NOTHING else -- no `projection/` value, no `runtime/` module
// (observability-plan.md Task 4's own text). Every other field this file needs (a row's own
// `origin`, `cause`) is derived from that ONE type import via `Extract<...>`, never a second
// import.
import type { TraceRow } from "../projection/trace";

// ---------------------------------------------------------------------------------------
// Sentence case (docs/plans/ui-mac-native-plan.md "Type": no uppercase eyebrows).
// ---------------------------------------------------------------------------------------

/** `text` with its first character upper-cased and the rest untouched -- the one way a lowercase
 * sentence authored elsewhere (`runtime/`'s `turnNoteText`, whose words the transcript prints
 * mid-flow) becomes a row label here. Never title case, and never touches a tool name or any other
 * identifier, which stay exactly as the log spelled them. */
export function sentenceCase(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

// ---------------------------------------------------------------------------------------
// The row's own fill: selected, hovered, or neither.
// ---------------------------------------------------------------------------------------

/** The selected row takes `--surface-selected`; any other CLICKABLE row only hints at it on hover,
 * one step lighter (`--surface-field`); a row nothing can select gets no fill at all. The hover
 * rule is never applied to the selected row: it would blink the selection off under the pointer.
 * Class names are spelled out in full because Tailwind scans source text and cannot assemble one
 * at runtime. */
export function rowFillClass(selected: boolean, clickable: boolean): string {
  if (selected) {
    return "bg-surface-selected";
  }
  return clickable ? "hover:bg-surface-field" : "";
}

// ---------------------------------------------------------------------------------------
// The empty-cell rule (§4.4: "An empty cell renders —, never a blank").
// ---------------------------------------------------------------------------------------

/** PROVENANCE: observability.md §4.4's own words, verbatim -- "An empty cell renders —, never a
 * blank." The glyph itself is not a tuned value; the RULE that one exists is the spec's. */
export const EMPTY_CELL = "—";

/** `text` when it is a real string, `EMPTY_CELL` for `null` -- the one rule every nullable field
 * on a `tool` row (`name`, `argsSummary`, `resultPreview`) shares. NOT used for the `assistant`
 * row's own `text` field, which has its own honest wording ({@link assistantRowText}) rather
 * than the generic dash. */
export function cellText(text: string | null): string {
  return text ?? EMPTY_CELL;
}

// ---------------------------------------------------------------------------------------
// The left rail (§4.4's own table: "Left rail" column).
// ---------------------------------------------------------------------------------------

export type RailGlyph = "hollow" | "solid" | "dashed" | "none";

/** PROVENANCE: NONE -- these are glyph NAMES, not tuned values (`DATA_ATTRIBUTES`'s own
 * precedent, `web/src/constants.ts`). Total over `TraceRow["kind"]` (Constraint 6: client-invented
 * union, no `kinds.ts` census -- `tsc` catches a missing or extra key on this object literal,
 * which is the whole mechanism). */
export const RAIL_GLYPH: Record<TraceRow["kind"], RailGlyph> = {
  compatibility: "none",
  recovery: "none",
  input: "hollow",
  assistant: "solid",
  tool: "solid",
  compacted: "dashed",
  turn_end: "none",
};

export function railGlyphFor(row: TraceRow): RailGlyph {
  return RAIL_GLYPH[row.kind];
}

// ---------------------------------------------------------------------------------------
// The `input` row's origin label (§4.4: "the origin (you / steered / skill / synthetic)").
// ---------------------------------------------------------------------------------------

type InputRow = Extract<TraceRow, { kind: "input" }>;

/** Total over `UserOrigin` (derived from `TraceRow`'s own `input` variant, per this file's
 * header -- no second import of the wire type). Four of six words are §4.4's own examples
 * (`you`/`steered`/`skill`/`synthetic`); the other two (`follow_up`/`project_instructions`) are
 * spelled out rather than leaked as wire identifiers. All six are sentence case: the label is a
 * muted 11px word, not an uppercase eyebrow (docs/plans/ui-mac-native-plan.md "Type"). */
const ORIGIN_LABEL: Record<InputRow["origin"], string> = {
  human: "You",
  steer: "Steered",
  follow_up: "Follow-up",
  project_instructions: "Project instructions",
  synthetic: "Synthetic",
  skill: "Skill",
};

export function originLabel(origin: InputRow["origin"]): string {
  return ORIGIN_LABEL[origin];
}

// ---------------------------------------------------------------------------------------
// The `assistant` row's honest empty state (§4.4: "`(tool call only)` when the message carried
// no text at all -- deepseek's own wording, and the honest one").
// ---------------------------------------------------------------------------------------

type AssistantRow = Extract<TraceRow, { kind: "assistant" }>;

/** PROVENANCE: deepseek-harness's own wording, adopted verbatim (observability.md §4.4: "deepseek's
 * own wording, and the honest one"). */
export const TOOL_CALL_ONLY_TEXT = "(tool call only)";

export function assistantRowText(row: AssistantRow): string {
  return row.text ?? TOOL_CALL_ONLY_TEXT;
}

// ---------------------------------------------------------------------------------------
// The `tool` row's three fields, in the order §4.4 names them: "the tool name in a mono badge,
// `argsSummary(name, args)`, `→`, and the result's first preview line."
// ---------------------------------------------------------------------------------------

type ToolRow = Extract<TraceRow, { kind: "tool" }>;

export interface ToolRowFields {
  readonly name: string;
  readonly args: string;
  readonly result: string;
}

export function toolRowFields(row: ToolRow): ToolRowFields {
  return { name: cellText(row.name), args: cellText(row.argsSummary), result: cellText(row.resultPreview) };
}

// ---------------------------------------------------------------------------------------
// The `compacted` row's strata sentence (§4.4, `projection/trace.ts`'s own doc on this row):
// `causeText` is `ui/Transcript.tsx`'s own presentation function over the identical `ShadowCause`
// shape, unreachable from `projection/` (the layer graph runs the other way) and not re-exported
// through `runtime/store.ts` (only `turnNoteText`/`sanitize`/`escapedNoticeFor`/`renderAnsi` are).
// This file builds its OWN sentence from the same raw fact instead -- the divergence
// `projection/trace.ts`'s own doc names as accepted precedent (`strategyOf`'s two call sites in
// `projection/chat.ts`, each computing a presentation fact from the same raw `ShadowCause`
// independently). `ui/TraceSteps.tsx` sanitizes this string at render time (`sanitize(_,
// "strict")` from `runtime/store`), mirroring `ui/Transcript.tsx`'s own call site
// (`sanitize(causeText(item.cause), "strict").text`) -- this module stays sanitizer-free, per its
// header's "imports nothing else" rule.
// ---------------------------------------------------------------------------------------

type CompactedRow = Extract<TraceRow, { kind: "compacted" }>;
type Cause = CompactedRow["cause"];

export function compactedRowText(cause: Cause): string {
  switch (cause.cause) {
    case "pruning":
      return `${cause.nodes_pruned} tool output${cause.nodes_pruned === 1 ? "" : "s"} trimmed`;
    case "summary": {
      const bothCountsPresent = typeof cause.tokens_before === "number" && typeof cause.tokens_after === "number";
      if (!bothCountsPresent) {
        return `summarized by ${cause.model}`;
      }
      const before = cause.tokens_before.toLocaleString("en-US");
      const after = cause.tokens_after.toLocaleString("en-US");
      return `summarized by ${cause.model} (${before} → ${after} tokens)`;
    }
    case "oversized_output":
      return `output evicted (${cause.bytes} bytes, ${cause.tokens} tokens) -- saved to ${cause.path}`;
    default:
      // No `assertNever` (this file's own header: `ui/` may import `wire/generated/*` for TYPES
      // only, and `wire/assertNever` is a VALUE) -- a `default` arm is the honest substitute,
      // `Transcript.tsx`'s own `causeText` uses the identical shape for the identical reason.
      return "unknown cause";
  }
}
