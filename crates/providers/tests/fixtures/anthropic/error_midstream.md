# error_midstream.sse

- **Model:** `claude-sonnet-4-5-20250929`.
- **Captured:** not a live capture. Hand-authored on 2026-08-17 to exercise spec §3.1 /
  §5.6: an `event: error` frame arriving after some content, in place of the usual
  `content_block_stop` / `message_delta` / `message_stop` tail.
- **Hazard demonstrated:** the stream never reaches `message_stop`. `providers` must yield the
  content already seen, then exactly one `Err(ProviderError { class: Overloaded, .. })`
  classified from the error frame's `error.type: "overloaded_error"`, and the iterator must be
  fused afterward — two further `next()` calls return `None`. Used by test 9
  (`midstream_error_is_terminal_and_fused`).
