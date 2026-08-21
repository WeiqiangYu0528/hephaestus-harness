# reasoning_alias.sse

- **Server modeled:** Ollama, which streams `delta.reasoning` — not `delta.reasoning_content` —
  for reasoning models.
- **Captured:** not a byte-exact capture of this transcript. Modeled on Ollama `qwen3.8:27b-mlx`,
  2026-08-19, live probe: that probe is what discovered the field is spelled `reasoning` on this
  server (not the DeepSeek/vLLM `reasoning_content` this dialect already handled), and that
  without an alias serde silently dropped it — 27 reasoning chunks lost, with no error, no
  warning. Hand-authored here as `reasoning_content.sse`'s transcript with the two reasoning
  fragments respelled `reasoning` and the model name changed to match the probe.
- **Hazard demonstrated:** models the `reasoning` alias (tolerance rule 7) — `delta.reasoning`
  normalizes to `Delta::Thinking` exactly like `delta.reasoning_content` does, proving the alias
  is additive (both spellings work), not a replacement.
