# stop_with_tool_calls.sse

- **Server modeled:** a generic OpenAI-compatible proxy that reports `finish_reason: "stop"` even
  when the message actually ended by invoking a tool — several such servers exist in practice
  (spec §5.4).
- **Captured:** not a live capture. Hand-authored on 2026-08-17: one tool call (`bash`), closed
  by `finish_reason: "stop"` rather than the expected `"tool_calls"`.
- **Hazard demonstrated:** spec §5.4's cross-dialect `StopReason` override — without it, `core`
  would end the turn on a wire-literal `EndTurn` while a tool call sat dispatched and unanswered,
  and `validate()` would reject the log as `LogViolation::UnansweredCall`. This crate normalizes
  the stop reason to `ToolUse` whenever any call was parsed, regardless of what the wire said.
