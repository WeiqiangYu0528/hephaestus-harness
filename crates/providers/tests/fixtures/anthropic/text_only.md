# text_only.sse

- **Model:** `claude-sonnet-4-5-20250929`.
- **Captured:** not a live capture. Hand-authored on 2026-08-17, modeled on the shape of
  `docs/design/providers-crate.md` §5.2's event table, minimized to the simplest complete stream.
- **Hazard demonstrated:** the base case — one text block, no tools, `stop_reason: end_turn` →
  `StopReason::EndTurn`. No `ping`, no cache hit, no tool batch. Everything else in the suite is
  a variation away from this.
