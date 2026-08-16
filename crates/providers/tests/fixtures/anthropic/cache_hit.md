# cache_hit.sse

- **Model:** `claude-sonnet-4-5-20250929`.
- **Captured:** not a live capture. Hand-authored on 2026-08-17 to exercise spec §5.2 /
  design.md 2.7's cache instrumentation.
- **Hazard demonstrated:** `message_start.message.usage.cache_read_input_tokens: 4800 > 0`, so
  `Finished.cache` must be `CacheObservation { hit: true, unreported: false }`. Used by test 6
  (`cache_hit_observation`).
