# Hephaestus

An event-sourced agent harness in Rust, built solo as a learning and research platform.

**Pre-1.0: no compatibility promises.** Everything here may change without notice.

The core idea: an append-only SQLite event log is the single source of truth, and the
model-visible context is a projection over it — which makes compaction, oversized-output
eviction, forking, replay, and metrics all the same mechanism. Full design rationale,
with provenance from deep-research reports on 10 existing harnesses, lives in
[docs/design.md](docs/design.md).

## Layout

| Crate | Role | Internal deps |
|---|---|---|
| `events` | Event vocabulary + closed-surface invariant | — |
| `protocol` | Client API + MCP-compatible extension API | events |
| `providers` | Anthropic + OpenAI-compatible, normalized to events | events |
| `tools` | read / write / edit / bash / grep / glob | events |
| `sandbox` | `confine(argv, policy) → argv' + enforcement label`; macOS Seatbelt + Linux bubblewrap, file writes (plus a network deny and read-only carve-outs, used by Auto mode) | — |
| `core` | Agent loop, steering, ToolOrchestrator, error taxonomy | events, providers, tools, sandbox |
| `server` | Owns the event log, serves the client protocol | core, protocol, events |
| `cli` | `hephaestus` binary: REPL client | server, protocol |

The dependency graph is enforced: `python3 scripts/check_boundaries.py`.

## Development

```bash
cargo check --workspace
python3 scripts/check_boundaries.py
```

## License

MIT OR Apache-2.0 (license texts to be added before the repo goes public).
