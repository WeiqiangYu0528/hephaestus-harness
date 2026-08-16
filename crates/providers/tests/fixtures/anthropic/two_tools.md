# two_tools.sse

- **Model:** `claude-sonnet-4-5-20250929` (as named in `message_start.message.model`).
- **Captured:** not a live capture. Hand-authored on 2026-08-17 to be byte-identical to the
  transcript printed in `docs/design/providers-crate.md` §8 ("Worked example: one Anthropic
  transcript, exactly"), unwrapping that document's line-wrapped `message_start` `data:` line
  into the single physical line real SSE requires (the spec's markdown wrapping has no `data:`
  prefix on the continuation lines, so it cannot be literal wire bytes).
- **Hazard demonstrated:** the worked example itself — a `text` block followed by two `tool_use`
  blocks (`read` then `bash`), each closing (and its `ToolCallParsed` emitted) *before* the next
  tool block opens. Pins: `ping` and the empty `content_block_start` text produce nothing;
  `slot` (0, 1) tracks tool-call order while `block` (1, 2) tracks content-block order;
  `output_tokens` comes from `message_delta` (94), not `message_start`'s placeholder (1);
  `cache_read_input_tokens: 3968 > 0` yields `CacheObservation { hit: true }`.
