# text_only.sse

- **Server modeled:** OpenAI proper (`api.openai.com`), the reference shape every other
  fixture in this directory deviates from in some named way.
- **Captured:** not a live capture. Hand-authored on 2026-08-17, modeled on OpenAI's documented
  `chat.completions` streaming shape with `stream_options: {"include_usage": true}` set (which
  this crate always sends, spec §4.2).
- **Hazard demonstrated:** the base case — `finish_reason: "stop"` arrives on a chunk with an
  otherwise-empty `delta` (content already closed), `usage` arrives on a SEPARATE, later chunk
  with `choices: []` (OpenAI's actual two-chunk shape when `include_usage` is set — the
  `finish_reason` chunk and the `usage` chunk are never the same chunk), and a trailing
  `data: [DONE]` closes the stream. Pins: the empty `content: ""` echo on the first chunk
  produces nothing; `usage: null` on the finish_reason chunk is not the final usage.
