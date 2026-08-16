# thinking.sse

- **Model:** `claude-sonnet-4-5-20250929`.
- **Captured:** not a live capture. Hand-authored on 2026-08-17 to exercise spec §5.2's
  `thinking_delta` / `signature_delta` rows (unreachable in v1 per spec §9.5, but implemented
  and fixture-tested so enabling extended thinking is a params change, not a normalizer change).
- **Hazard demonstrated:** a `thinking` block whose text arrives in two `thinking_delta`
  fragments and whose signature arrives in two separate `signature_delta` fragments, which emit
  nothing on the wire and must be concatenated and attached to the block only at
  `content_block_stop`. Followed by an ordinary text block so the fixture also exercises two
  blocks assembling independently. Used by test 14 (`thinking_block_assembles_with_signature`).
