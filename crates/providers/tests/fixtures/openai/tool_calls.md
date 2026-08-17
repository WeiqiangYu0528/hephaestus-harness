# tool_calls.sse

- **Server modeled:** OpenAI proper, the well-behaved multi-tool-call shape (`index` present and
  correlating correctly on every chunk).
- **Captured:** not a live capture. Hand-authored on 2026-08-17, this dialect's analogue of
  `anthropic/two_tools.sse` — a text block followed by two tool calls (`read` then `bash`), so
  the two worked examples can be compared side by side.
- **Hazard demonstrated:** tolerance rule 1 (blocks are synthesized: text is block 0 regardless
  of arrival order, tool calls take blocks `1..` in first-appearance order) and rule 2's
  index-present correlation path — `function.arguments` fragments carry the SAME `index` as the
  chunk that opened the call, with no `id` repeated, and must reassemble onto that call. `read`'s
  `ToolCallParsed` fires the instant `bash`'s `index: 1` chunk arrives (the "next index starts"
  close rule), before `bash` itself opens — mirroring the overlapped-dispatch property
  `anthropic/two_tools.sse` demonstrates. `tool_calls_no_index.sse` is the same transcript with
  every `index` field stripped, and must normalize to the identical event sequence.
