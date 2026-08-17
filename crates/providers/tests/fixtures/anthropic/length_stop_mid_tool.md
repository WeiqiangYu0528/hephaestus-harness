# length_stop_mid_tool.sse

- **Model:** `claude-sonnet-4-5-20250929`.
- **Captured:** not a live capture. Hand-authored on 2026-08-17 to exercise spec §3.3, pi's
  salvage hazard.
- **Hazard demonstrated:** a single `bash` tool-use block whose arguments parse cleanly (the
  JSON is syntactically complete) closes normally, and *then* `message_delta` reports
  `stop_reason: max_tokens`. The rule is not "the JSON failed to parse" — it did parse — the
  rule is "the model ran out of output budget while (or just after) a tool block was open", so
  `ToolBatchInvalidated { LengthStop }` must fire even though `ToolCallParsed` already looked
  fine. Used by test 7 (`length_stop_invalidates_the_batch`) and, with the tool block stripped
  in-test, by test 8 (`length_stop_without_tools_does_not_invalidate`).
