# text_only.sse

- **Model:** `claude-sonnet-4-5-20250929`.
- **Captured:** not a live capture. Hand-authored on 2026-08-17, modeled on the shape of
  `docs/design/providers-crate.md` §5.2's event table, minimized to the simplest complete stream.
- **Hazard demonstrated:** the base case — one text block, no tools, `stop_reason: end_turn` →
  `StopReason::EndTurn`. No `ping`, no cache hit, no tool batch. Everything else in the suite is
  a variation away from this.
- **Framing hazard (T4.2 closure):** doubles as the suite's only chunk-boundary coverage for two
  SSE shapes `sse.rs`'s own unit tests exercise but no fixture used to. The `message_start`
  frame's `data:` payload is split across two `data:` lines (joined with `\n` at a JSON-safe
  point — right after `"content":[],`, before the next key — so the parsed value is unchanged);
  the `content_block_delta` frame uses `\r\n` line endings instead of `\n`. Both ride through
  `normalize_at_all_chunk_sizes` at every chunk size in `support::CHUNK_SIZES`, so this is real
  coverage of `SseReader` under the fixture harness, not just its standalone unit tests.
