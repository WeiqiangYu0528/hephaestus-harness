# reasoning_content.sse

- **Server modeled:** DeepSeek's reasoning models (and vLLM deployments that pass the field
  through), which stream `delta.reasoning_content` ahead of `delta.content` — OpenAI proper never
  sends this field.
- **Captured:** not a live capture. Hand-authored on 2026-08-17: two `reasoning_content`
  fragments, fully assembled and closed, THEN a `content` fragment — chosen deliberately so the
  block-numbering test is exercising the reorder, not merely preserving arrival order: `content`
  is pinned to block 0 by rule 1 (spec §5.3) regardless of arriving second, while the reasoning
  block takes block 1 from the shared `1..` counter by arriving first.
- **Hazard demonstrated:** `delta.reasoning_content` normalizes to `Delta::Thinking` inside a
  `BlockKind::Thinking` block, with no signature (this wire has no signature concept at all,
  unlike Anthropic's `signature_delta`).
