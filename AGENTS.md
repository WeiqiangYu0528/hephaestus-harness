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
- **No model-facing string in `tools` is a runtime value** (mcp.md §2.2(c), added
  2026-09-03): `Tool::name`, `description`, `prompt_snippet` all return `&'static str`, and
  `input_schema` is built from the crate's own `schema` module — never from a config file, a
  server's response, or anything else read at run time. This is what makes a session's cache
  prefix a function of its *configuration* rather than of what a third party happened to answer
  today, and it is why an MCP server's tools reach the model through two fixed proxy tools
  instead of being spliced into the catalog. A tool whose advertised text varies per run breaks
  design.md 2.7 silently, with no test to catch it.
- **A skill body is inert text** (skills.md Ruling S12, added 2026-09-03): a `SKILL.md`
  is repository-controlled content that reaches the model with the user's authority, and
  the harness only ever *substitutes `$ARGUMENTS` into it and appends it as a user
  message*. No `` !`command` `` pre-execution, no `@file` inclusion, no shell, no
  interpolation of anything but `$ARGUMENTS` — not now, not behind a flag, not for
  Claude-Code compatibility. Adding either would let a checked-in file execute code
  without passing the `ToolOrchestrator` choke point, which is the one thing the
  permission design exists to make impossible.
- **A hook is out-of-process and passes the gate** (hooks.md §4.2, added 2026-09-04): a hook may
  make a tool call **more** restricted and may never license one. `HookNarrowing` has no
  `ToAllow` variant and `GateOutcome::Proceed` stays the only signal that licenses dispatch. A
  design that wants a hook to approve something has misread Global Constraint 18, not found a gap
  in it. And hook config is **user scope only**: a project-scope `hooks.json` is exactly the
  checked-in file executing code without passing the choke point that the rule above this one
  calls the one thing the permission design exists to make impossible.

## Verification

```bash
cargo check --workspace
cargo test --workspace
python3 scripts/check_boundaries.py
```
