# tool_calls_no_index.sse

- **Server modeled:** some vLLM/llama.cpp builds, which stream `tool_calls` deltas without ever
  setting the `index` field (spec §5.3's tolerance rule 2).
- **Captured:** not a live capture. Hand-authored on 2026-08-17 as `tool_calls.sse` with every
  `"index": N` key stripped from the `tool_calls` array entries — otherwise byte-identical model,
  ids, and argument fragments.
- **Hazard demonstrated:** rule 2's fallback correlation path — with no `index` to key on, a
  chunk carrying an `id` must be read as starting a NEW call, and an argument-only chunk (no
  `id`, no `index`) must be read as continuing whichever call is currently open. Must normalize
  to the exact same `Vec<ProviderEvent>` as `tool_calls.sse` — that equality is the test.
