# Hephaestus

An event-sourced agent harness in Rust, built solo as a learning and research platform.

**Pre-1.0: no compatibility promises.** Everything here may change without notice.

The core idea: an append-only SQLite event log is the single source of truth, and the
model-visible context is a projection over it — which makes compaction, oversized-output
eviction, forking, replay, and metrics all the same mechanism. Full design rationale,
with provenance from deep-research reports on 10 existing harnesses, lives in
[docs/design.md](docs/design.md).

## Goals

In the desktop or web composer, type `/goal` followed by a measurable objective.

```text
/goal Fix the parser regression. Keep existing tests unchanged.
```

Choose an attempt limit (5 by default, 1–20) and optionally **Add checks** such
as `cargo test`. One attempt is one agent turn and may include several tool
calls. If a selected check fails, is skipped or becomes stale, the harness
can try again within the same budget. A goal without checks relies on the
agent's completion report. For a latency target, choose a benchmark that
exits nonzero when the target is missed.

Use `/goal` for status, `/goal pause` or Stop to interrupt, `/goal resume`
to spend the remaining attempts, and `/goal clear` to remove the goal.
Switching chats leaves work running. After a daemon restart, interrupted
goals wait for you to resume. Pause and clear leave edits on disk.

[How goal decisions and checks work](docs/design/goals.md)

## Agent teams

Pick **Hybrid** (default), **Centralized** or **Swarm** in **Settings → Agent teams**. Click **Team** beside Send and choose access for one message.

| Access | What happens |
| --- | --- |
| **Discuss** (default) | Answer a question using the goal and team messages. |
| **Inspect** | Search and read project files. Two workers claim separate assignments. |
| **Edit** | One worker edits existing files. A separate reviewer reads the saved files and assesses the result. Use **Add checks** to select exact verification commands. |

The usual permissions apply. Plan mode allows Discuss and Inspect. Without selected checks, an approved edit is labeled **Reviewed without tests**. Check the verification card for the result on the final workspace.

Open **Agents** in the sidebar to see teams and delegated tasks together. **Tasks and messages** shows the board, tool activity, and review. Select a team member to read their reports and messages, or open a delegated task to see its conversation. Team activity is saved locally for new runs.

**Continue team** starts a follow-up using the selected team’s findings, even after restarting the app. It opens in Discuss. **Resume** picks up an interrupted discussion or inspection from the last completed step. Edit runs always require a fresh choice of access.

**Settings → Agent teams → Resource limits** controls model calls, reported tokens, model time and simultaneous team calls per model. The default of one shared slot suits local Ollama. Open a run in **Agents** to see its usage and any limit reached.

[See how each mode routes messages](docs/design/agent-teams.md) or run the scripted example locally.

```sh
cargo run --locked -p hephaestus-server --example team -- swarm
```

## Verified completion

In the web or desktop composer, choose **Checks** and enter one command per line.
For a Rust change you might use `cargo test` and `cargo fmt --check`. Send the
request as usual, or send just the checks to verify the existing workspace.
The agent requests each command through the usual permission and sandbox rules.

The result beside the diff shows what ran and whether it applied to the files
**at the end of that turn**. A later edit can invalidate a pass. **Reuse checks**
copies the commands into a draft for review. Send it to request another run.

This build uses event schema 12 and protocol 39. Rebuild the client and
daemon together. Goals leave the event schema unchanged.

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
