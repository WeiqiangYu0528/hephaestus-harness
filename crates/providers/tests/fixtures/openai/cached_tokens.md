# cached_tokens.sse

- **Server modeled:** OpenAI proper, or a vLLM deployment with prefix caching enabled —
  both expose `usage.prompt_tokens_details.cached_tokens`.
- **Captured:** not a live capture. Hand-authored on 2026-08-17; the token counts deliberately
  echo `anthropic/two_tools.sse`'s cache numbers (4211 vs. here 4096 input, 3968 cached) so the
  two fixtures read as the "same shape of cache hit" across dialects.
- **Hazard demonstrated:** tolerance rule 5 (spec §5.3) — `cache_read` comes from
  `prompt_tokens_details.cached_tokens` when present, and `cache_write` is always `0`: no
  OpenAI-compatible endpoint exposes a cache-write count, and inventing one would corrupt
  design.md 2.7's metric. `cache_read: 3968 > 0` also drives `CacheObservation { hit: true }`.
