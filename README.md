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
| `tools` | read / write / edit / bash / grep / glob / todo / memory / webfetch / ask_user, plus `websearch` and the two MCP proxy tools when configured | events |
| `sandbox` | `confine(argv, policy) → argv' + enforcement label`; macOS Seatbelt + Linux bubblewrap, file writes (plus a network deny and read-only carve-outs, used by Auto mode) | — |
| `core` | Agent loop, steering, ToolOrchestrator, error taxonomy | events, providers, tools, sandbox |
| `server` | Owns the event log, serves the client protocol | core, protocol, events |
| `cli` | `hephaestus` binary: REPL client | server, protocol |

The dependency graph is enforced: `python3 scripts/check_boundaries.py`.

## Where state lives

Hephaestus keeps its own state out of your project folder, under `$HEPH_STATE_DIR`
(default `~/.hephaestus`):

- `projects/<key>/hephaestus.db` — the event log for one project folder (`<key>` is the folder's
  path with `/` → `-`, plus a hash), with SQLite's `-wal`/`-shm` and `evicted/<session id>/` (full
  bodies of oversized tool outputs, one folder per session) beside it.
- `daemons/<key>.json` — the running daemon's registry record (mode 0600), with its `<key>.log`
  beside it.
- `mcp.json`, `hooks.json`, `mcp-approvals.json` — user-scope config, and what you approved with
  "Allow always" (MCP tools, web hosts, the search provider, bash command prefixes per project).

Files you write or curate stay in the project: `hephaestus.toml`, `.mcp.json`, and `.hephaestus/`
(memory and skills).

`--db PATH` overrides the database. An older `./hephaestus.db` is left untouched; run with
`--db ./hephaestus.db` to keep using it. In a git repository, turn snapshots live in that
repository's `.git` under `refs/hephaestus/`. So does the copy of your files that a rewind saves before
it puts them back (`refs/hephaestus/restores/`): the web client can fork a session from any message and,
in a git repository, rewind the project's files to it, with an Undo (docs/design/rewind.md).

## Development

```bash
cargo check --workspace
python3 scripts/check_boundaries.py
```

## License

MIT OR Apache-2.0 (license texts to be added before the repo goes public).
