# no_usage_no_finish.sse

- **Server modeled:** llama.cpp's `/v1/chat/completions` streaming endpoint, which — unlike
  OpenAI — does not send `stream_options`-gated `usage`, and in this transcript closes the HTTP
  connection right after its last content chunk without ever sending a `finish_reason` chunk or
  `data: [DONE]`.
- **Captured:** not a live capture. Hand-authored on 2026-08-17 to be the sharpest instance of
  spec §10 Q3's ruling: two complete, well-formed SSE frames, then a clean EOF with nothing else
  — no truncated frame, no dangling `data:` line.
- **Hazard demonstrated:** tolerance rules 3 and 4 together (spec §5.3), and the accepted
  limitation spec §9.6 writes up honestly — this exact byte shape is indistinguishable from a
  server that crashed the instant after writing "All tests pass." and never got to send a
  `finish_reason`. This crate reads it as `StopReason::EndTurn` with `usage: None` and
  `CacheObservation { hit: false, unreported: true }`, which is the RULED tolerance, not an
  oversight. Contrast with cutting a fixture's bytes mid-frame (`truncated_stream_is_transport_error`
  in `tests/normalize_openai.rs`), which is never tolerated.
