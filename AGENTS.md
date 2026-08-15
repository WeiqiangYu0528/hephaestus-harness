# Hephaestus — Agent Instructions

Event-sourced agent harness in Rust. Read [docs/design.md](docs/design.md) before
architectural changes — every subsystem has a decided design with rationale; don't
re-decide silently.

## Hard rules

- **Closed-surface invariant**: only the closed set of event types in `crates/events`
  may modify the model-visible surface. Never let model-visible state exist outside
  the event log.
- **Crate boundaries are enforced**: `python3 scripts/check_boundaries.py` must pass.
  To add an internal dependency, edit the ALLOWED map deliberately in the same change.
- **Cache-prefix stability is an invariant**: nothing may mutate the system prompt or
  rewrite history after session start; dynamic content enters as append-only user
  messages.
- **Retry constants cite incidents**: every retry budget or timeout constant carries a
  comment naming the concrete failure that motivated it. No unexplained magic numbers.
- **Deferred capabilities are experiments**: features listed in docs/experiments/
  require a hypothesis and measurement plan before implementation.

## Verification

```bash
cargo check --workspace
cargo test --workspace
python3 scripts/check_boundaries.py
```
