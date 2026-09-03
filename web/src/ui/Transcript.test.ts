// `Transcript.tsx`'s own pure text helper (compaction-plan.md Task 12), tested the same way
// `DiffPanel.test.ts` tests `classifyDiffLines`/`diffCollapsedLine`/`honestyLineForNoSnapshot`:
// no DOM, no renderer (Global Constraint 13, `vitest.config.ts`'s own `environment: "node"`
// ruling) -- `Transcript` itself holds no state of its own worth calling as a plain function, but
// `causeText` is a total, pure function over `ShadowCause` and is exported for exactly this.
//
// Defect fix, 2026-09-02: `causeText` used to embed log jargon ("node(s)", the raw "->" arrow)
// that a person reading the transcript never typed and would not recognize. These cases assert
// the human wording that replaced it -- verbatim against `crates/tui/src/render.rs`'s
// `shadow_cause_detail_uses_human_wording_not_log_jargon` test, so a wording change on either
// side without the other is a defect, not a style choice.
import { describe, expect, it } from "vitest";

import { causeText, skillNoteLabel } from "./Transcript";
import type { ShadowCause } from "../wire/generated/ShadowCause";

describe("causeText -- human wording, no log jargon (compaction.md §9.1 item 4, defect fix 2026-09-02)", () => {
  it("a pruning cause names the tool-output count in plain words, plural by default", () => {
    const cause: ShadowCause = { cause: "pruning", nodes_pruned: 5 };
    const text = causeText(cause);
    expect(text).toBe("5 tool outputs trimmed");
    // No log jargon: neither "node" nor "shadow" ever appears in this sentence.
    expect(text).not.toContain("node");
    expect(text).not.toContain("shadow");
    // A `0 -> 0` delta would be a lie (Global Constraint 10): the honest shape is that no arrow
    // or token count ever appears for this cause at all, not a zeroed pair.
    expect(text).not.toContain("→");
    expect(text).not.toContain("tokens");
  });

  it("a pruning cause of exactly one uses the singular", () => {
    const text = causeText({ cause: "pruning", nodes_pruned: 1 });
    expect(text).toBe("1 tool output trimmed");
  });

  it("a summary cause shows the model and the tokens_before -> tokens_after delta, grouped", () => {
    const cause: ShadowCause = { cause: "summary", model: "claude-x", tokens_before: 1200, tokens_after: 400 };
    const text = causeText(cause);
    expect(text).toBe("summarized by claude-x (1,200 → 400 tokens)");
  });

  it("an oversized_output cause (pre-existing eviction, unrelated to compaction) is untouched -- names bytes, tokens, and the saved path", () => {
    const cause: ShadowCause = { cause: "oversized_output", path: "/tmp/evicted.txt", bytes: 5000, tokens: 900 };
    const text = causeText(cause);
    expect(text).toContain("5000 bytes");
    expect(text).toContain("900 tokens");
    expect(text).toContain("/tmp/evicted.txt");
  });

  it("the three causes render distinct text -- the projection never collapses two causes into the same sentence", () => {
    const texts = [
      causeText({ cause: "pruning", nodes_pruned: 1 }),
      causeText({ cause: "summary", model: "m", tokens_before: 1, tokens_after: 1 }),
      causeText({ cause: "oversized_output", path: "/p", bytes: 1, tokens: 1 }),
    ];
    expect(new Set(texts).size).toBe(3);
  });
});

// skills.md §10.1 (skills-plan.md Task 16): the collapsed header a `UserOrigin::Skill` origin
// note renders (`ui/Transcript.tsx`'s `SkillOriginNote`) -- tested at the pure-function level,
// the same "no DOM, no renderer" discipline `causeText`'s own header doc states, since
// `vitest.config.ts` runs this suite under `environment: "node"` (Global Constraint 13).
// `crates/tui/src/render.rs`'s own `skill_note_label` tests are the parity oracle: both sides
// must agree the worked example (2150 bytes -> "2.1 KB") comes out identically.
describe("skillNoteLabel -- the collapsed `▸ skill: <name> (<KB>)` header (skills.md §10.1)", () => {
  it("pulls the name off a <skill name=\"…\"> wrapper and reports the WHOLE text's own byte size", () => {
    const body = '<skill name="code-review" path="/repo/.hephaestus/skills/code-review">\nbody text here\n</skill>';
    const label = skillNoteLabel(body);
    expect(label.startsWith("skill: code-review (")).toBe(true);
    expect(label.endsWith(" KB)")).toBe(true);
  });

  it("falls back to \"skill catalog (<KB>)\" for the wrapper-less <available_skills> message", () => {
    const catalog = "<available_skills>\n- code-review: review a diff\n</available_skills>";
    const label = skillNoteLabel(catalog);
    expect(label.startsWith("skill catalog (")).toBe(true);
    expect(label.endsWith(" KB)")).toBe(true);
  });

  // `crates/tui/src/render.rs`'s own worked example, ported verbatim: 2150 bytes / 1024 =
  // 2.0996… -> "2.1 KB".
  it("matches the TUI's own worked example: 2150 bytes -> 2.1 KB", () => {
    const wrapper = '<skill name="code-review" path="/x"></skill>';
    const body = "a".repeat(2150 - wrapper.length);
    const text = `<skill name="code-review" path="/x">${body}</skill>`;
    expect(new TextEncoder().encode(text).length).toBe(2150);
    expect(skillNoteLabel(text)).toBe("skill: code-review (2.1 KB)");
  });

  it("uses the BYTE length, not the UTF-16 code-unit length, for a non-ASCII body", () => {
    // Each "é" is one UTF-16 code unit but two UTF-8 bytes -- a label computed off
    // `string.length` instead of the byte count would under-report the size.
    const body = '<skill name="x" path="/x">' + "é".repeat(600) + "</skill>";
    expect(body.length).toBeLessThan(new TextEncoder().encode(body).length);
    const label = skillNoteLabel(body);
    const kb = new TextEncoder().encode(body).length / 1024;
    expect(label).toBe(`skill: x (${kb.toFixed(1)} KB)`);
  });
});
