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

import { causeText } from "./Transcript";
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
