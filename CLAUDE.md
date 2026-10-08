# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Hephaestus is an event-sourced coding-agent harness in Rust, built solo as a learning and
research platform. Pre-1.0: no compatibility promises, no migrations.

**Every subsystem already has a decided design with written rationale.** Read
[docs/design.md](docs/design.md) before any architectural change, and the crate's own spec in
`docs/design/<crate>-crate.md` before changing that crate. Do not silently re-decide something
the docs decided; if the design looks wrong, say so and amend the spec in the same change.

## Commands

```bash
cargo test --workspace                    # the gate: everything must be green
cargo test -p hephaestus-core             # one crate
cargo test -p hephaestus-core turn::      # one module's inline tests (substring filter)
cargo test -p hephaestus-events --test worked_examples   # one integration-test file
cargo test -p hephaestus-gateway --example scripted_daemon  # an EXAMPLE's own #[cfg(test)] tests — `--workspace` and `-p` alone never run these
cargo clippy --all-targets -- -D warnings
python3 scripts/check_boundaries.py       # the crate dependency graph, web/'s layer map, and electron/'s dependency and identifier rules — must pass
npm --prefix web run check                # web client: tsc --noEmit && eslint && vitest run
npm --prefix web run e2e                  # web client: Playwright against a real scripted daemon
npm --prefix electron run check           # electron shell: tsc --noEmit over checkJs sources
npm --prefix electron run test            # electron shell: node --test, pure functions only
npm --prefix electron run e2e             # electron shell: Playwright _electron against the real binary
npm --prefix electron start               # electron shell: `electron .` from a project directory
npm --prefix electron run dist            # electron shell: package the .app (mac-app.md §5.2) — maintainer/CI only, never an agent's default
```

None of the `npm` lines above are invoked from cargo, and cargo never invokes `npm`: `cargo test
--workspace` must never require Node (`web/` is not a workspace member, and `gateway`'s asset
build script is std-only — a missing `web/dist` yields an empty embed table, not a build
failure). `npm run e2e` needs `npm --prefix web run build` and
`cargo build --example scripted_daemon -p hephaestus-gateway` first; its `globalSetup` runs
both. **`cargo test --workspace` is the gate for every *library and integration* test, but it does
not run an example's own `#[cfg(test)]` module** — Cargo builds examples under `--all-targets` and
never harnesses them — so `crates/gateway/examples/scripted_daemon.rs`'s tests need the explicit
`--example` line above. Recorded 2026-09-04 (observability-plan.md Task 7) after a task's Done line
named `-p hephaestus-gateway` and would have passed with the example's tests never executed. The electron lines are the same story one crate over: `electron/` is not a Cargo workspace
member either, `npm --prefix electron run e2e` needs `$HEPHAESTUS_BIN` pointed at a built
`hephaestus` binary, and nothing under `crates/` calls into `electron/` in either direction.
`npm --prefix electron run dist` is not invoked from cargo, and cargo never invokes it either —
except this one script, which invokes `cargo build` *itself*, by hand, documented as the one
sanctioned exception (mac-app.md §5.2): it packages the `.app`, and it is run by the maintainer
(or CI building a release), never by an agent as part of its own ordinary gate.

Live provider tests hit real endpoints. They are `#[ignore]`d **and** env-gated, and skip
loudly (stderr) rather than failing when the gate is closed:

```bash
HEPH_LIVE_PROVIDER_TESTS=1 ANTHROPIC_API_KEY=... cargo test -p hephaestus-providers --test live -- --ignored
```

Running the binary:

```bash
cargo run -p hephaestus-cli -- [--db PATH] [--config PATH] [--continue] [--no-daemon]  # THE DEFAULT: the ratatui coding agent, attached to this directory's daemon
cargo run -p hephaestus-cli -- repl [--db PATH] [--config PATH]   # the line-based protocol REPL (conformance tool)
cargo run -p hephaestus-cli -- serve [--db PATH] [--config PATH]  # NDJSON JSON-RPC on stdin/stdout
cargo run -p hephaestus-cli -- serve --listen ws://127.0.0.1:PORT [--db PATH] [--config PATH] [--assets DIR] [--dev-origin URL] [--idle-shutdown off|SECONDS]  # daemon over WebSocket (gateway-crate.md §8.1)
cargo run -p hephaestus-cli -- gui [--db PATH] [--config PATH] [--no-open]  # find-or-start this directory's daemon, print http://127.0.0.1:PORT/#k=<secret>, open it (gateway-crate.md §8.2)
```

`serve --listen` **is** the daemon; `gui` *finds or starts* one and exits — which is why they
are two verbs and not `serve --open` (gateway-crate.md §8.2). One daemon per project directory,
keyed by the canonicalized cwd's state key (state-dir.md §2, shared with
`$HEPH_STATE_DIR/projects/`) in `$HEPH_STATE_DIR/daemons/` (default `~/.hephaestus`), mode
`0600`; the per-boot secret rides the URL fragment, never a query string
(gateway-crate.md §5.6, §6). An idle daemon exits after 300 s with no admitted connection and
no running turn — `--idle-shutdown off|SECONDS` overrides it (gateway-crate.md §6.6).

A bare `hephaestus` (or one carrying only flags) runs the TUI — the interactive client is the
product, and no peer harness makes you name it (cli-crate.md §6, amended 2026-08-22). `tui`
remains an explicit alias; a first argument that is neither a flag nor a known verb is still an
error, so a typo'd `hephaestus serv` never silently opens a UI.

**Since 2026-08-30 (gateway-crate.md §8.3, gui.md §8 item 6) a bare `hephaestus` — and the `tui`
alias — no longer runs its own in-process server: it runs `gui`'s discover-or-start loop, then
attaches to this directory's daemon over the WebSocket, refusing *before* connecting if the
registry record's protocol or schema version does not match this build.** `hephaestus_tui::run`
needed no change to accept a socket instead of two `std::io::pipe()` halves, which is the
measurement that landed with it (`crates/tui/` was untouched). `--no-daemon` is the named escape
hatch back to the old in-process pipes, verbatim, and starts no daemon and writes no registry
entry. One consequence is a recorded gap, not a feature: an attaching client's `--config` is
silently ignored when a daemon is already running, because `DaemonRecord` carries `db` but not
`config` (gateway-crate.md §16 Q12).

`--db` defaults to `$HEPH_STATE_DIR/projects/<key>/hephaestus.db` (default `~/.hephaestus`;
`<key>` is the canonical cwd with `/` → `-` plus a 16-hex FNV-1a hash —
docs/design/state-dir.md §2). An explicit `--db` is still relative to the current directory.
The project folder holds only user-authored files: `hephaestus.toml`, `.mcp.json`,
`.hephaestus/` (memory and skills). An old `./hephaestus.db` is never opened unless `--db` names
it, and a one-line stderr notice says so. With no config at all, providers are discovered: a
running Ollama at 127.0.0.1:11434, then `ANTHROPIC_API_KEY`, then `OPENAI_API_KEY` — models
listed live from each (docs/design/provider-wiring.md §3.9). `./hephaestus.toml` / `--config` /
`HEPH_OPENAI_*` override discovery: explicit beats discovered, and within explicit config the
`HEPH_OPENAI_BASE_URL` / `HEPH_OPENAI_MODEL` / `HEPH_OPENAI_API_KEY` overlay follows
env > file > default (the default `[provider]` profile only). Only when discovery also finds
nothing does the server start with no provider configured — and even then it keeps trying:
`models/list` on such a daemon re-runs discovery before answering (`AgentIngredients::rediscover`,
`crates/server/src/dispatch.rs`, provider-wiring.md §3.9 reopened 2026-08-30), so starting
Ollama (or exporting a key) after the daemon is already up is picked up the next time anything
asks for the roster, not only on the next restart. A daemon started WITH an explicit config
never re-probes — explicit still beats discovered. Named `[models.<name>]` tables in
`hephaestus.toml` define the `/model` roster (discovered models fill it the same way); a
session's model is fixed at creation — `/model` starts a new session.
The REPL has no line editing by design — run it under `rlwrap` for history.

## Architecture

An append-only SQLite event log is the single source of truth; the model-visible context is a
**projection** over it. Compaction, oversized-output eviction, forking, replay, and metrics are
all the same mechanism — a different projection, or a different event, over the same log. That
sentence is now **demonstrated rather than promised**: see
[docs/design/compaction.md](docs/design/compaction.md) for the worked proof. Compaction's
pruning tier is literally the oversized-output eviction sequence applied by *age* instead of by
*size* — the same `Supersede`, the same preview builder (`core::eviction::build_preview`, one
function, two callers), the same `Seq` pointer at the full body still in the log — and the whole
capability, both tiers plus the wire method, cost **zero** change to `events::SCHEMA_VERSION`.

### Crate graph (enforced by `scripts/check_boundaries.py`)

| Crate | Role | May depend on |
|---|---|---|
| `events` | Event vocabulary, `EventLog`, projection, closed-surface invariant | — |
| `protocol` | JSON-RPC client API (+ future MCP-compatible extension API) | events |
| `providers` | Anthropic + OpenAI-compatible, normalized into event vocabulary | events |
| `tools` | read / write / edit / bash / grep / glob / todo (experiment, docs/design/todo.md) / memory (docs/design/memory.md) / webfetch (docs/design/webfetch.md) / ask_user (docs/design/ask-user.md; always advertised, reaching the human only through the `UserOperations` seam `server` implements) / websearch (docs/design/websearch.md), config-gated: advertised only when a search key is configured, reaching the network only through the `WebOperations` seam `server` implements, plus the two conditional MCP proxy tools mcp_search / mcp_call behind `catalog_with` (docs/design/mcp.md §2.2) — advertised only when servers are configured, and reaching `mcp` only through the `McpOperations` seam `server` implements | events |
| `sandbox` | `confine(argv, policy) → argv' + Enforcement`; macOS Seatbelt + Linux bubblewrap, file writes (plus a network deny and read-only carve-outs, used by Auto) | — |
| `vcs` | git snapshot capture, unified-diff rendering and restore (a rewind to a snapshot: the one entry point that writes the user's files, docs/design/rewind.md); drives the git binary, depends on nothing | — |
| `mcp` | MCP client: stdio + HTTP JSON-RPC, tools only; drives child processes and `ureq` | events |
| `hooks` | Hook runner: one child process per invocation, claude-code's contract adopted unchanged (`hooks.json`, JSON on stdin, exit code + optional structured stdout back); spawn/stdin/bounded-wait/kill-and-reap plus the detached-observer reaper, the config loader, the payload builders and the §5.4 tool-name table — no runtime, no regex crate (docs/design/hooks.md §1.1) | events |
| `fetch` | webfetch's HTTP client: the one URL parser, the address guard (refuses loopback, private, link-local and metadata addresses, pinning the resolved IP), one hop at a time over `ureq` with redirects handed back to the model, the HTML-to-markdown converter, the HTTP(S) proxy route (docs/design/webfetch.md), and one key-bearing JSON POST for search providers (https only, never follows a redirect) | — |
| `core` | Turn/step loop, steering, orchestrator gate, recovery ladder | events, providers, tools, sandbox |
| `server` | Owns the SQLite log (single writer), serves the protocol | core, protocol, events, vcs, mcp, hooks, fetch |
| `tui` | ratatui client: chat-first transcript, session overlay, line editing | protocol, events |
| `gateway` | The network edge: blocking WebSocket listener, Host/Origin fence + per-boot secret, per-project daemon registry, embedded web bundle — it *drives* `server::transport::serve`, it does not live inside `server` | server, protocol, events |
| `cli` | `hephaestus` binary: REPL + TUI clients, and both halves of the daemon (start one, attach to one) | server, protocol, events, tui, gateway |

Plus one client that is **not** a crate: `web/` beside `crates/` — the React client, the third
consumer of the client protocol and the first not written in Rust (docs/design/web-client.md).
It is not a Cargo workspace member and nothing in the Rust workspace depends on its source;
`gateway` embeds its *built* output (`web/dist`). Its wire types are generated from `events` and
`protocol` by `ts-rs`, committed under `web/src/wire/generated/`, and pinned by a drift test in
`crates/protocol/tests/` that fails `cargo test --workspace` when the committed tree goes stale.

The script pins internal (`ALLOWED`), external (`EXTERNAL`), and dev-only (`DEV_ALLOWED`)
dependencies, and — since web-client-plan.md Task 1 — the TypeScript half too: `WEB_EXTERNAL`
(the allowed npm packages, split `dependencies`/`devDependencies`) and `WEB_LAYERS` (the import
graph inside `web/src/`: `wire` → `projection` → `runtime` → `ui`, plus `notported`), with
forbidden-identifier rules keeping `new WebSocket`/`fetch(`/reconnect timers under `runtime/`.
One command polices both languages. Adding any dependency means editing that map deliberately in
the same commit, or the check fails. Two crates have a `DEV_ALLOWED` row today: `tui`'s test-only
`server` + `core` edges for its layer-2 end-to-end suite, and `gateway`'s test-only `core` edge —
scheduled for `examples/scripted_daemon.rs` (web-client-plan.md Task 2, gateway-crate.md §1.2)
but landed early, ahead of that task, to fix a daemon-crash bug no gateway test could otherwise
catch (`scripts/check_boundaries.py`'s own comment on the row has the incident). No `hephaestus`
crate's non-test code may name a `core` type through either edge.

### The closed surface (`crates/events`)

Exactly **five** event bodies may put bytes in front of the model: `Preamble`, `UserMessage`,
`AssistantMessage`, `ToolResult`, `Shadow`. Everything else is a `JournalEvent` — logged,
never model-visible. Do not add a sixth surface variant; if a change seems to need one, stop
and report.

- `EventLog::append` mints every `Seq` and rejects structurally illegal appends (`AppendError`).
  Loading a session re-runs every check against every persisted row — no trusted fast path
  (`crates/server/tests/load_budget.rs` is the evidence that this is affordable).
- Surface coordinates (`SurfaceKey` = lane + slot) are *derived* from typed identity via
  `SurfaceEvent::op()`, never stored — `Shadow` is the one exception, where the operation is
  the payload.
- `Shadow` is how anything leaves the model's view: `Supersede` (one node, e.g. evicted tool
  output) or `Replace` (a whole range, compaction). History is never mutated or deleted.
- `ModelContext` has no public constructor and no `Deserialize` impl. `project()` is the only
  way to obtain one — that is how "model-visible ⟺ logged" crosses the crate boundary.
- `SCHEMA_VERSION` is bumped on *any* event-vocabulary change; `PROTOCOL_VERSION` likewise for
  the protocol. Pre-1.0 there are no migrations — a mismatched session or client is rejected.

### The loop (`crates/core`)

`turn.rs` runs pi's two-level loop: the inner loop steps while `stop_reason == ToolUse`; the
outer loop drains the follow-up queue and reopens the *same* turn rather than starting a new
one. `step.rs` is one model request end to end.

Two rules shape `step.rs` and are easy to break accidentally:

- **Overlap vs. causal order.** Tools start as their calls finish parsing, but
  `ToolCallDispatched` events are buffered and only flushed *after* the `AssistantMessage`
  lands. Starting a tool and logging its dispatch are separate acts.
- **Speculation safety.** Only the side-effect-free tools (`read`, `grep`, `glob`) may start
  before the `AssistantMessage` lands. A voided batch (`ToolBatchInvalidated`) must never have
  already mutated the world.

Other `core` load-bearing pieces: `orchestrator.rs` is the single choke point — no
`tool.execute` is reachable without a preceding `Policy::decide` returning `Allow` (directly or
via an `Ask` the `Approver` resolved); `policy.rs`/`bash.rs` decide from the tree-sitter-bash
**parse tree**, never raw strings; `recovery.rs` owns the `ErrorClass → Recovery` ladder and is
the only place a recovery may be decided; `eviction.rs` implements the oversized-output
sequence (append full outcome first, then `Supersede` with a preview).

**Every call an `AssistantMessage` declares gets exactly one `ToolResult` at its declared
slot** — ran, skipped, denied, or truncated. A batch ending otherwise is a defect, not a
degraded case: broken transcripts poison the log and the cache.

### Seams

`core` defines traits; the layers above and below implement them. Respect the direction.

- `EventSink` (`core::sink`) — `core`'s only way to write or read context. `core` holds no
  `EventLog`, opens no database, mints no `Seq`. `server` implements it over `SessionStore`.
- `Policy` + `Approver` (`core`) — v1 is `AllowlistPolicy`; the deferred permission experiments
  are alternative impls, not forks of the loop. **`Policy` is also DECORATED, and two decorators
  ship** (added 2026-09-20, permission-modes.md §4.3): **`NoAsk`** (subagents.md §5.3 — a child
  cannot reach a human, so `Ask → Deny` carrying the summary verbatim) and **`ModePolicy`**
  (permission-modes.md §4.2 — a session-scoped permission mode, `Ask`/`Plan`/`Auto`). The stack order is
  **ruled, not incidental**: `NoAsk` → `ModePolicy` → `PinningPolicy` → `AllowlistPolicy`, outside
  → inside, asserted by a test that builds the orderings and pins which are legal. Both obey the
  same narrowing lattice `HookNarrowing` does — **no decorator may produce `Allow` from an inner
  decision that was not `Allow`** — **with exactly one exception, since 2026-09-25**: `ModePolicy`
  in `Auto` turns `bash` + inner `Ask` into `Allow` when the Auto sandbox enforces (auto-mode.md
  Ruling A0; a lattice test counts widened cells and asserts 1) — and `ModePolicy` is additionally
  **pure** (no IO, no process, no clock), which is the entire reason hooks.md §4.1's refusal of the
  decorator shape does not reach it: `step.rs` calls `policy.decide` bare on the speculative path.
  `AllowlistPolicy` itself now asks for `write`/`edit` outside the project or on a protected list,
  in every mode (auto-mode.md §10.5, `core::containment`).
- `confine(argv, policy) -> ConfinedCommand` (`sandbox`) — total: an unsupported platform is
  *reported* as `Enforcement::Unenforced`, never an `Err`, so no caller can route around the
  honesty label. Never drop the `Enforcement`; never try to construct one.
- `FsOperations` / `ExecOperations` (`tools::ops`) — the only place `std::fs` /
  `std::process::Command` appear. Tools are stateless functions of `(args, ToolContext, world)`
  and hold no policy.
- `Provider` / `ProviderStream` (`providers`) — dialect-specific wire types stay in
  `providers::wire`; `core::ingredients` is the one place a concrete dialect is named.
- `Clock` (`core`, `server`) — timestamps are injected, never `SystemTime::now()` in logic.

### Server and client

`server::dispatch::Server::handle` is a pure `(state, frame) -> Vec<frames>` function: no IO,
no threads, so the whole protocol is testable without a socket (syscalls through an injected
seam are not the thing forbidden, diffs-plan.md Global Constraint 7). It carries a numbered
list of narrow dispatch-thread IO exceptions, each entry naming the method, the condition, the
production type and its date. **Shrunk for the first time in this repo's history by
concurrent-turns-plan.md Task 4 (2026-09-20, Global Constraint 5): entry 3 (MCP pool IO on
`turn/submit`) is struck** — `transport::serve`/`serve_stdio` thread every turn now
(`Server::enable_turn_threads`, called unconditionally at `serve`'s own entry), so
`Tool::execute` — and every MCP round trip inside it — runs on the turn thread rather than
blocking dispatch on a child process or a `ureq` POST.

**The strike stands; its stated REASON was wrong and is corrected here (concurrent-turns-plan.md
Task 4c, 2026-09-21).** This paragraph used to say MCP calls "fail cleanly (an unwired
`McpOperations`)" for every real daemon, because `Server::spawn_turn_thread` never called
`agent.set_mcp`. That was true, and it was a defect, not a property: from Task 3c's selector flip
until 2026-09-21, `mcp_search` on a real daemon answered *"No MCP servers are configured"* against
a daemon that had one, and no tool hook fired at all — measured by `web/tests/e2e/mcp.spec.ts` and
`hooks.spec.ts`, the first full Playwright run this pipeline ever had. Task 4c wires MCP, tool
hooks and compaction hooks on the turn thread (one `Server::turn_seam_inputs` read, one
`install_turn_seams` call, both paths). The entry stays struck for the reason that was always the
real one — **dispatch does not do this IO; a turn thread does** — and the new cost is recorded at
`spawn_turn_thread`'s own doc: `hephaestus_mcp::pool::Pool::call`'s filed TOCTOU race is now
reachable, for the first time, by two turn threads calling one server.

The struck entry's own mechanism is not deleted:
a bare `Server` driven only through `handle`/`handle_emit` (Global Constraint 4's inline path,
now test-only — no `serve`/`serve_stdio` build reaches it) still runs `dispatch_submit_turn_
inline`, unchanged, MCP pool IO included; this list describes what a real daemon does, and no
real daemon takes that path any more.

1. `models/list` on a provider-less production build (`RediscoveringNoProviders`, 2026-08-30) —
   one bounded local re-discovery probe before answering (`AgentIngredients::rediscover`'s own
   doc, `crates/server/src/dispatch.rs`).
2. Skill resolution on `session/create` and `turn/submit` (`SkillSource` / `LiveSkillSource`,
   2026-09-02) — one `FsOperations` read of the skill roots (skills.md §5.2). Runs on dispatch
   for BOTH the inline and threaded `turn/submit` paths (`Server::dispatch_submit_turn`, before
   the branch point) — concurrent-turns-plan.md Task 4 did not move it.
3. Hook subprocess IO on `session/create`, `session/resume`, `turn/submit` and `session/close`
   (`hephaestus_hooks::runner::{run, spawn_detached}` + `DetachedReaper`, driven by `server`'s
   `ServerToolHooks`, 2026-09-04 — corrected at closure from `HookRunner`, a type that was
   specced and never built: the crate ships free functions, not a runner struct) — a configured
   hook's child-process spawn, stdin write and bounded wait, on the same standing
   `SessionStore`'s SQLite calls, `vcs`'s `git` child and `mcp`'s pool already have. **Not
   narrowed by Task 4, a deliberate divergence from the plan's own predicted text (recorded
   here rather than smoothed over, docs/plans/concurrent-turns-plan.md's own Constraint 18):**
   `turn/submit`'s `UserPromptSubmit` dispatch (`Server::dispatch_user_prompt_submit_hook`)
   runs on dispatch BEFORE the inline/threaded branch point, for both paths, unmoved by this
   task — session lifecycle hooks moving off the dispatch thread is its own separate, deferred
   trigger (`concurrent-turns.md` §3.4, §11 Q2; this file's own "Deferred capabilities" block,
   "Moving session-lifecycle hook/skill IO off the dispatch thread").
4. `websearch/key` (`status` / `set` / `clear`) and the catalog-flag read on `session/create`
   (`CredentialStore`, `crates/server/src/credentials.rs`, carried by `WebAdapter`, 2026-10-03) —
   a read of `<state root>/credentials.json` each time (none when `TAVILY_API_KEY` answers `status`
   or the flag) and, on `set` / `clear`, one atomic `0600` write (a scratch file, then a rename; a
   `clear` that leaves the file empty deletes it). The flag read decides whether the `Preamble`
   offers `websearch` (a child's `Preamble` asks too). **A store error never fails
   `session/create`**: no readable key means no `websearch` in that session, and `websearch/key`'s
   `status` is where the reason is shown. Only `LiveIngredients` and `RediscoveringNoProviders`
   wire a store, so every test double keeps the no-store default and every existing `handle` test
   stays pure. A search itself reads the key per call on a turn thread, inside `Tool::execute`,
   never on dispatch. This is a new entry 4: the hooks entry that hooks.md §9 calls "entry 4" has
   been entry 3 since the strike above. `dispatch.rs`'s module doc carries the same paragraph
   (there it is that file's third exception); the rest is in docs/design/websearch.md.
5. `approval/remembered` (`list` / `remove`) (`PinStore`, `crates/server/src/mcp_pins.rs`,
   2026-10-06) — `list` answers from the pin store's memory and reads no file. `remove` re-reads
   `<state root>/mcp-approvals.json` and writes it back atomically (a scratch file, then a rename,
   mode `0600`) without the one entry: file IO on the dispatch thread, on a click in Settings,
   never inside a turn. A daemon with no pin store (every test double) answers an empty list, so
   every existing `handle` test stays pure. A turn thread's own "Allow always" write
   (`PinStore::pin_bash` and its siblings, inside `Policy::remember`) is not this entry: it runs
   on the turn thread. The rest is in docs/design/bash-approvals.md.
6. `session/fork` and `workspace/undoRestore` (`SessionStore::fork_session` and
   `hephaestus_vcs::{restore, find_restore_snapshot, manifest}`, `crates/server/src/dispatch.rs`,
   2026-10-06) — git on the dispatch thread, as the per-turn snapshot does. A rewind (`session/fork` with
   `restore_files`) and an undo each run over a dozen `git` children (probes, `cat-file`, `add`,
   `write-tree`, `commit-tree`, `update-ref`, `read-tree` and two `diff-tree`), each bounded by the
   5-second `SNAPSHOT_TIMEOUT`. A plain fork runs no git, but it copies the source's whole log there: it
   reads the log twice, checks every copied event twice and writes one SQLite transaction, with no bound
   on the log's length. Both block only the append server, between other sessions' turn appends, and
   never run inside a turn. A rewind and an undo are refused while any session has a live turn, a fork
   while its source has one. The rest is in docs/design/rewind.md.

**What this list still does not enumerate, named rather than left implicit (concurrent-turns-
plan.md Task 4, Global Constraint 5): `vcs` capture — twice per turn, `Baseline` at `turn/submit`
acceptance and `Head` once `Inbound::TurnFinished` arrives — and `turn/compact`'s own provider
round trip.** Neither blocks a client's *own* turn the way the numbered entries above do — both
run on dispatch between OTHER turns' `StoreOp` round trips, so an unrelated session's append can
queue up behind either one (concurrent-turns.md §3.4's own priced cost) — which is why this
shrinkage is not read as a claim that nothing else on dispatch can stall a peer turn.

Every ingredients type in this crate's own tests keeps each trait's default no-op, so every
existing `handle` test stays exactly as pure as the first sentence claims. The list is open for
appending: a later subsystem that takes dispatch-thread IO adds an entry here, with its own date
and production type, rather than re-deciding the doctrine. `transport.rs` is only NDJSON
framing. `SessionStore` is the single writer and the only holder of the `rusqlite::Connection`.
A `Server` serves **N connections from one dispatch thread**, not one client per process — that
ruling was reopened and superseded 2026-08-23 (`docs/design/server-crate.md` §10 Q1,
`docs/design/protocol-amendments-gui.md` §1): "N connections" means N reader threads, N writer
threads and N entries in two `BTreeMap`s, and `handle`'s pure
`(state, frame) -> Vec<frames>` contract and `SessionStore`'s single-writer property are
unchanged by it. **The clause that used to end that sentence — "never N things running at once" —
is struck, 2026-09-21 (`docs/design/concurrent-turns.md` §2.2, concurrent-turns-plan.md Tasks
1-13): N turns DO run at once now, one per session, up to `[concurrency] max_turns` (default 8).**
Every `serve` / `serve_stdio` / `gateway::Listener::run` daemon threads its turns; `turn/submit`
answers `Response::TurnSubmitted` at **acceptance**, before the turn has run, and a second submit
on a session that is already busy is refused `-32010 ErrorData::TurnInFlight` rather than queued
invisibly. What did **not** change is the part that clause was protecting: the dispatch thread
still owns `Server`, `SessionStore`, `Subscriptions` and `Connections` outright, still crosses no
thread boundary, and is still the single writer. **It stopped being where turns run and became
where appends are served** — a turn thread holds no store handle at all; it sends an
`Inbound::Store(StoreOp, reply)` on the same inbound channel the reader threads already use and
blocks on a single-use reply channel. There is no `Mutex`/`RwLock` over `SessionStore` anywhere,
no second `rusqlite::Connection` beyond the pre-existing read-only `BlobReader`, and zero `tokio`
— all three pinned by tests, not by convention. A bare `Server` driven only through
`handle`/`handle_emit` still runs its turn inline on the caller's thread, unchanged and
byte-identical, which is what keeps every pure-`handle` test meaning what it meant; that path is
now **test-only**, and the coverage illusion that creates is recorded in
concurrent-turns-plan.md's Task 4b rather than papered over.

Capabilities are advertised at `initialize` as served vs. `not_yet_served`. **Since
server-collapse-plan.md Task 2 (2026-09-04) every `Server` — `new`, `with_ingredients`, and the
now-deleted `with_controls` folded into both (21 call sites rewritten) — owns the control inbox
and advertises `Capabilities::v1_with_controls()`; `not_yet_served` is empty by construction**
(`docs/design/server-crate.md` §6.4.6). **Hooks added no `Capability` arm and the zero is stated here
rather than left to be noticed** (added 2026-09-04, hooks.md §8.2): the arm count is still
**12**. A reader of this paragraph would otherwise expect a whole new subsystem to have added
one — `Capability` gates *methods*, hooks add none (no `hook/list`, declined with its trigger),
and hook activity reaches clients as `stream/event` carrying two new `JournalEvent`s that
rehydrate through `log/events` for free, exactly as `McpServerObserved` does. Every server runs under the §6.4 reader/writer thread
split: a turn's events stream at append time, and `Steering` (mid-turn
`turn/steer`/`turn/interrupt`, consumed at the step-boundary poll) and `Approvals`
(`ChannelApprover` blocks the gate on the client's `approval/respond`, 30-minute fail-closed
timeout) are **served** everywhere. A genuine `Ask` with nobody attached to hear it — no
control writer and an idle `Connections` — no longer waits out that timeout: `ChannelApprover`
falls back to the ingredients-built approver (`DenyingApprover` unless a real one is configured)
and returns its decision immediately, minting no `ApprovalId`. *(Corrected 2026-10-06: that holds for the
stdio server only. On a gateway daemon a control writer stays attached for the daemon's life: `gateway`
attaches each admitted connection's writer (`Server::attach_control_writer`) and nothing clears it, because
`Server::nobody_can_hear` needs `local_writer` absent and `Inbound::Disconnected` clears it only for
`ConnectionId::LOCAL`, which `gateway` never uses. So an approval or a question asked while no client is
connected waits for one, up to 30 minutes, and is sent again to a client that subscribes
(`replay_threaded_pending_approval`, `replay_pending_questions`). This is kept on purpose for the GUI
clients, so that a page that reloads finds the prompt still waiting: docs/design/ask-user.md §9.)*
`Blobs` (`blob/put`/`blob/get`),
`Models` (`models/list`), `Diffs` (`turn/diff`) and — since 2026-09-02 — `Compaction`
(`turn/compact`) were already served in BOTH of the old capability splits unconditionally, since
none depended on the control inbox — a blob is content-addressed and session-less, the model
roster is asked before any session exists, a diff is an ordinary read, and a manual compaction
is an ordinary request served at a turn boundary; that "served in both" history stands even
though there is now only one split for a real build to advertise. Because there is only one
split, the old table-driven proof that `-32000 NotYetServed` (never `-32601`) actually fires
had nothing left to walk against a real build: `every_seam_answers_not_yet_served` now
hand-builds a capability set via the `Server::set_capabilities` test seam (`Steering`/
`Approvals` moved back to `not_yet_served`) and proves the gate against that instead, alongside
a sibling assertion that a real build's own `initialize` reply carries an empty
`not_yet_served`. `Capabilities::v1_without_loop` is unchanged as a value but survives only as
a peer/fixture shape — no constructor produces it any more; `scripted_daemon --echo` is the one
production build that still advertises it, explicitly via `set_capabilities` rather than by
construction.

## Invariants and conventions

Binding — violating one is a defect even if tests pass. (`AGENTS.md` carries the same hard
rules in short form.)

- **Cache-prefix stability.** Exactly one `Preamble` per session, authored at session start.
  Nothing rewrites history. Content read **once at session start** — project instructions
  (design.md 3.8's chain) and memory (3.12) — is a `Preamble` layer, and its once-ness is
  enforced structurally by the one-`Preamble`-per-log check rather than by convention. Content
  that changes **within** a session — skills (3.11), todo's compaction restatement of the current
  list, and anything a mid-session event injects — enters as append-only user messages. Cache
  breaks are instrumented with a *reason*. *(Enumeration corrected 2026-09-01,
  [docs/design/memory.md](docs/design/memory.md) §5.1: as originally written this bullet listed
  project instructions among the user-message content, which the implementation never did.
  skills-plan.md's Amendment 2 raised the same defect independently, from the other side; the
  maintainer ruled memory-plan.md's Amendment 4 the accepted text and this is it, applied once.)*
- **Constants cite provenance.** Every retry budget, timeout, or threshold carries a comment
  naming the concrete incident or the peer harness default it came from. "Seemed reasonable" is
  not provenance. `core`'s live in one module so the rule is auditable by reading one file.
- **No async runtime.** No `tokio`, `async-std`, or `futures`. `providers` (`ureq`) and `tools`
  are blocking; overlap uses `std::thread::scope`, one thread per in-flight call.
- **Determinism.** No `HashMap`/`HashSet` anywhere iteration order can reach an event, a
  serialized value, or a rendered string. Use `Vec`/`BTreeMap`.
- **Lints.** Every crate starts `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]`.
  Edition 2024, default `cargo fmt` style.
- **Test-first**, tests inline as `#[cfg(test)] mod tests` unless a spec says otherwise
  (worked examples and end-to-end suites live in `crates/*/tests/`).
- **No wildcard match arms on `SurfaceEvent`** — adding a variant must be a compile error. The
  same invariant crosses into TypeScript by construction, not by convention: `web/` dispatches
  **every closed set it consumes** — `SurfaceEvent` and `JournalEvent` above all, plus
  `REQUEST_METHODS` and `NOTIFICATION_METHODS` — through a **total record** whose missing key and
  whose extra key are both `tsc` errors, backed by a runtime census against the generated
  `kinds.ts` (web-client.md §3.3). *Counts are deliberately not written here: the sets grow, and
  a number in this file goes stale silently while `kinds.ts` never does — read the census array.*
  `kinds.ts` also generates arrays for the sets `web/` narrows through type **guards** rather
  than dispatching (`ContentBlock`, `Delta`, `ToolOutcome`, `ShadowOp`, `ErrorData`, `Response`);
  those have no total record and no census test, measured and recorded 2026-09-02
  (web-client.md §3.3's second observation). **So the rule to rely on is this one:** a Rust
  variant addition fails the `ts-rs` drift test in `crates/protocol/tests/` first — that is what
  makes it impossible to land alone — and then `npm --prefix web run check`, wherever a consumer
  exists.
- **The web client's parity and reach are proven, not asserted.** Every TUI affordance is in
  exactly one of `PORTED` / `NOT_PORTED` (`web/src/notported/`) — overlap *and* omission are
  compile errors via `Exclude`, re-asserted at runtime, and pinned against the TUI's own
  `Command` enum by `crates/tui/tests/web_parity.rs`. Every `Request::METHODS` entry is in
  exactly one of `SLOT_BOUND` / `CONTROL` / `NEVER` (`web/src/runtime/methods.ts`), a partition
  rather than a set-equality check, so a *new* protocol method fails until someone buckets it
  deliberately.
- v1 is Unix-only (`tools` assumes a Unix host); there is no `cfg(windows)` fallback.
- Deferred capabilities (**plugins — all that is left of the extension API proper, since hooks
  landed 2026-09-04; see the hooks block below**, skills) are **experiments**:
  each needs a hypothesis and a measurement plan in
  [docs/experiments/README.md](docs/experiments/README.md) before any implementation. TUI (implemented — docs/design/tui-crate.md) has graduated all the way out:
  its hypothesis is confirmed — the end-to-end suite passed against unchanged `protocol` and
  `server` crates — and the result is recorded in the experiments README (2026-08-21). The
  **GUI client (web + daemon)** experiment is *partially* answered: gui.md §8 items **1 through 7**
  have run and their results are recorded in the same README (three result blocks, 2026-08-29 and
  2026-08-30). Item **8's UI half** has not (`session/delete` is bucketed `NEVER` in
  `web/src/runtime/methods.ts` by a written decision); item **10 (Electron) has run** — its
  result is recorded in the same README's Electron shell block (2026-08-31): the hypothesis held
  (zero changes under `crates/` or `web/src/`, the end-to-end milestone green,
  `check_boundaries.py`'s electron half green). **The packaged mac app (gui.md §8 item 11) is now
  in progress under [docs/plans/mac-app-plan.md](docs/plans/mac-app-plan.md).** **Item 9 (diffs)
  has now run too**
  (diffs-plan.md Task 14) — its result is recorded in the same README's diffs block (2026-09-01):
  the new crate `hephaestus-vcs` (`ALLOWED["vcs"] = set()`, `EXTERNAL["vcs"] = set()`, `server`
  its only consumer) drives the `git` binary to snapshot the workspace at the turn boundary and
  render `turn/diff` on demand, costing one method, one capability, one `JournalEvent` variant,
  zero new notifications, zero `DB_SCHEMA_VERSION` change and zero new external Rust dependencies
  — `PROTOCOL_VERSION` reached 12 as predicted — with one falsified sub-prediction recorded
  rather than smoothed over: diffs.md §7 predicted `crates/tui/` would change by zero lines, and
  it changed by 23, because `Response` and `ErrorData` are matched exhaustively there with no `_`
  arm, so `Response::TurnDiff` and `ErrorData::NoSnapshot` each forced a compile-time arm even
  though no TUI diff view exists to call either. **The GUI experiment row is now fully answered
  for items 1 through 10, with item 8's UI half the one standing decision** —
  `session/delete` staying bucketed `NEVER` is the partition mechanism working rather than an
  omission.
  **Shadow-summary compaction has now run too** (compaction-plan.md Tasks 1–15) — it has left
  the deferred list above and its result is recorded in the same README's compaction block
  (2026-09-02): **both** tiers ship, retroactive tool-output pruning and audited shadow-summary
  compaction, on three triggers (a preventive threshold at the step boundary, a reactive
  `ContextOverflow` recovery at attempt 1, and a manual `turn/compact`), costing **zero** new
  crates, zero new dependencies, zero new `SurfaceEvent`/`JournalEvent`/`ShadowCause`/
  `CompactionStrategy`/`AppendError`/`ErrorData` variants, zero new `Capability` arms, zero new
  `Request::METHODS` entries, zero new notifications, zero change to `events::SCHEMA_VERSION` and
  zero to `DB_SCHEMA_VERSION` — the whole wire cost being one `Response` variant and one reshaped
  `Request` variant, i.e. `PROTOCOL_VERSION` current+1, plus one new `EventSink` method
  (`summary_context`) pre-registered as a cost of its own. Two sub-predictions came out wrong and
  are recorded rather than smoothed over: `crates/gateway/`'s non-example code was predicted to
  change by zero lines and changed by **one** (a `context_window: None` in a test fixture's
  `SessionConfig` literal — struct-literal exhaustiveness, the same mechanism as an exhaustive
  match), and compaction.md §7 predicted `crates/cli/src/render.rs` would take a forced arm, which
  it did **not** — `Response::Compacted` is a `Response` variant and `repl.rs`'s `Response` match
  still carries a `_` arm, so `cli`'s only change was deliberate config work.
  **This closes design.md §5's cut-line item 9, the last of the nine.**

  **The todo tool has now left that deferred list too** (todo-plan.md Tasks 1-11) — it is
  **running**, not deferred, and its row in the same README is a hypothesis without a result on
  purpose. Spec [docs/design/todo.md](docs/design/todo.md), plan
  [docs/plans/todo-plan.md](docs/plans/todo-plan.md). Version cost: `events::SCHEMA_VERSION`
  **+1** and `protocol::PROTOCOL_VERSION` **+1** — **one bump each**, not diffs' two, because the
  item adds no protocol method (todo.md §6.1); the absolutes reached are **4** and **14**,
  derived off the tree at landing time rather than predicted, since compaction and skills move
  the same constants on either side of it — skills in fact landed during todo's own closure pass
  and took `SCHEMA_VERSION` on to 5, which changes todo's **delta** not at all and is exactly why
  this project records deltas. `DB_SCHEMA_VERSION` unchanged at 2, `catalog()` +1
  with `todo` appended last, `SurfaceEvent::VARIANTS` still 5, and zero new methods,
  capabilities, notifications or `ErrorData` variants. **Its result is owed** — no
  completion-rate number exists yet, `scripts/todo_experiment.py` is the instrument, taking a
  measurement needs N >= 20 paired tasks of ordinary use on one named model, and todo.md §0.1's
  pre-registered **default outcome is removal**.

  **Memory has now left the deferred list** (memory-plan.md Tasks 1-10) — spec
  [docs/design/memory.md](docs/design/memory.md), plan
  [docs/plans/memory-plan.md](docs/plans/memory-plan.md), result recorded in the same README's
  memory block (2026-09-03). It shipped design.md 3.8's real instruction precedence chain plus
  one curated `<project root>/.hephaestus/MEMORY.md` loaded into the `Preamble`, written by an
  appended `memory` tool, and its whole version cost is a **delta of zero**:
  `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION` and `DB_SCHEMA_VERSION` all unchanged
  by it, no new event, method, capability, notification, `ErrorData` variant or external
  dependency, `SurfaceEvent::VARIANTS` still 5, `scripts/check_boundaries.py` untouched by it,
  and zero lines of its own in `crates/events`, `crates/protocol`, `crates/tui`,
  `crates/gateway`, `crates/vcs` or `web/` — the first table in this series whose entire delta
  column is zero, and the first item that paid nothing on the wire. `catalog()` +1 with `memory`
  appended last. Two sub-predictions came out wrong and are recorded rather than smoothed over:
  `core`'s `read_project_instructions` was to be **removed** and is instead kept as a thin
  wrapper over `load_instructions`, because `crates/server/tests/memory_e2e.rs` uses it as the
  byte-identity oracle for the no-home regression; and `catalog.rs`'s "a newly appended tool
  inherits every invariant for free" claim held for every invariant except
  `no_tool_touches_a_path_it_was_not_given`, which needed a second, narrowly argued licence for
  `memory`'s `.git`-probe walk — a documented licence, not an exemption.

  **Subagents have now left the deferred list too — by half, and the half is named**
  (subagents-plan.md Tasks 1-12) — spec [docs/design/subagents.md](docs/design/subagents.md),
  plan [docs/plans/subagents-plan.md](docs/plans/subagents-plan.md), result recorded in the same
  README's Subagents row (2026-09-03). What ships is **nested-blocking** child sessions: a
  `core`-owned `task` tool, advertised only when `[subagents] enabled` (default **off**), whose
  child turn runs *inside* the parent's tool call on the dispatch thread, in the same SQLite file,
  through the same `SessionStore`. ~~**Background children remain deferred, and their trigger is
  named rather than left to judgement**: gui.md §9 Q4's concurrent-turns pipeline (subagents.md
  §2.4) — not a scheduling decision someone may take in passing.~~ **That trigger FIRED and
  background children SHIPPED 2026-09-21 — see the Concurrent turns paragraph below.** They are
  that pipeline's consumer, on the same turn-runner threads any turn uses, with no second spawn
  mechanism: `task` gains `background: true`, a detach receipt returns to the model in the same
  step, and the child's result comes back later as an ordinary follow-up `UserMessage` in the
  parent. What did **not** change is the ruling underneath it: a child still **cannot ask a
  human**, and the detached case makes that argument stronger rather than weaker, since a detached
  child runs in a session the operator never opened. Its whole version cost is a
  **delta of zero**: `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION` and
  `DB_SCHEMA_VERSION` all unchanged by it, no new `JournalEvent` variant (events-crate.md §10
  Q5's reservation was complete — `ChildSpawned`/`ChildSettled`/`ChildOutcome`/`ParentLink`/
  `SessionStarted.parent` all already existed), no new method, capability, notification or
  `ErrorData` variant, `SurfaceEvent::VARIANTS` still 5, no new crate and no
  `scripts/check_boundaries.py` row, `catalog()` **+0** (`task` is pushed in
  `core::ingredients::build_agent_parts` and never enters `crates/tools`). One sub-prediction came
  out wrong and is recorded rather than smoothed over: `crates/cli/` was predicted to change by
  zero lines and changed by **9** — a `subagents: Default::default()` in `env_only_config`'s
  `AgentConfig` literal plus its eight-line comment, struct-literal exhaustiveness, the same
  mechanism that cost compaction one line in `crates/gateway/` one item earlier. A child **cannot
  ask a human**: its `Policy` is the parent's wrapped in `NoAsk` (`Ask → Deny`, summary carried
  verbatim) with a `DenyingApprover` behind it, which is the spec's hardest ruling and not a
  simplification to be lifted casually (subagents.md §5.3, §13 Q1).

  **MCP has now left the deferred list — and the row it left was split first, because only one
  third of it was tested** (mcp-plan.md Tasks 1-17) — spec
  [docs/design/mcp.md](docs/design/mcp.md), plan [docs/plans/mcp-plan.md](docs/plans/mcp-plan.md),
  result recorded in the same README's **MCP client** row (2026-09-03). The old row claimed "one
  subprocess/RPC contract can serve tools, hooks, and MCP servers without per-surface special
  cases"; what shipped tests the **MCP third** of that, and mcp.md §9.2 argues the hook third is
  not obviously true — a hook that rewrites a tool call's arguments in place (codex's
  `with_updated_hook_input`, claude-code's `updatedInput` — attribution corrected 2026-09-04:
  the identifier lives at `codex/codex-rs/core/src/tools/registry.rs:146`, and jcode's hooks have
  no rewrite capability at all) has no shape in MCP's vocabulary at
  all. So **"MCP shipped" is the honest headline and "the extension protocol shipped" is not**:
  hooks will share this subsystem's transport and process isolation and will need request shapes
  of their own, and the row above keeps them deferred with that as their opening argument. What
  ships is a new crate, `hephaestus-mcp` (`ALLOWED["mcp"] = {"events"}`,
  `EXTERNAL["mcp"] = {"serde", "serde_json", "ureq"}`, `server` its only consumer), speaking
  JSON-RPC 2.0 over NDJSON to stdio child processes and over `ureq` to HTTP endpoints, blocking
  throughout — `cargo tree -p hephaestus-mcp -e normal` is **73 lines with zero occurrences of
  `tokio`**. The model sees **exactly two** conditional tools, `mcp_search` and `mcp_call`,
  appended last, no matter how many servers are configured. Version cost:
  `events::SCHEMA_VERSION` **+1** and `protocol::PROTOCOL_VERSION` **+1** (5 → 6 and 16 → 17, in
  one commit, `47bcae2`), `DB_SCHEMA_VERSION` **+0**, one new `JournalEvent` variant
  (`McpServerObserved`), and **zero** new methods, notifications, `Capability` arms,
  `ErrorData` variants, `SurfaceEvent` variants and external Rust dependencies — the workspace's
  external dependency set is byte-identical before and after. `crates/providers`,
  `crates/sandbox`, `crates/vcs`, `crates/gateway/src` (shipped code), `crates/tui` and
  `crates/cli/src/render.rs` each changed by **zero lines from this item** — the prediction
  diffs.md got wrong for `tui`, made again deliberately in mcp.md §8.3 with the reason the last
  one failed, and held. Two findings are recorded rather than smoothed over, both with repairs
  in flight at the time of writing: `mcp_call`'s own policy check contacts the server to
  fingerprint the live tool schema **before** any Allow/Ask/Deny answer exists, so the
  never-spawned Layer-3 proof covers `mcp_search` and `mcp_call`'s follows the repair; and
  `PinStore::open` refuses the `0755` `$HEPH_STATE_DIR` that `crates/cli` creates with
  `create_dir_all`, so the pin store is unopenable on a fresh machine until the state dir is
  created at `0700` the way `daemons/` already is.

  **The model's context window is now on the wire** (ctx-window-plan.md Tasks 1-5), the
  maintainer's ruling delivered verbatim: "put the configured context window on the wire so the
  heat gauge lights up — one field, one version bump." `SessionSummary` gains
  `context_window: Option<u32>` (`crates/protocol/src/response.rs`), riding the three EXISTING
  summary-carrying `Response` variants (`SessionCreated`, `SessionResumed`, `Sessions`) rather
  than a new one. Version cost: `protocol::PROTOCOL_VERSION` **+1** (17 → 18),
  `events::SCHEMA_VERSION` **+0**, `server::DB_SCHEMA_VERSION` **+0** — the field is never
  persisted, derived at response time from the session's already-stored `model` via a new
  `AgentIngredients::context_window` trait method (default body reuses `build`; `LiveIngredients`
  overrides it with a direct `resolve_profile` lookup). The web client's heat gauge
  (ui-product-pass.md, "Signature" item 2) is the reason: its `unknown` state ("no window") is no
  longer the gauge's *only* real state — `ui/App.tsx`'s `bodyBudget` reads the real field now,
  and the gauge's own honest proxy (`bodyTokens = input + cache_read + cache_write` against the
  raw window, no `preamble_tokens`/`reserve` subtraction) runs hot at or before
  `crates/core/src/compaction.rs`'s real trigger, never after (compaction.md §2.4). The plan's
  tui/cli forced-fixture-line prediction (five `context_window: None,` struct-literal sites,
  `SessionSummary` being a plain struct rather than an exhaustively-matched enum) held on the
  **total** — five sites, all `#[cfg(test)]`, zero production lines — but not on its own
  per-crate split: it predicted `crates/tui/` +5 / `crates/cli/` +1 (six), and the Rust commit's
  own message corrected this on the spot to the true count, `crates/tui/` **+4** /
  `crates/cli/` **+1** (`crates/tui/src/app.rs`, `screens/approval.rs`, `screens/model_picker.rs`,
  `screens/session.rs`, `crates/cli/src/render.rs`, one line each).

  **A falsified sub-prediction, recorded rather than smoothed over.** The plan predicted **zero**
  changes to test-only `AgentIngredients` implementors, reasoning that the trait's default
  `context_window` body reusing `build` was "cheap, not free" but still safe everywhere, since
  every test double's own `build()` already sets `context_window` deliberately. That reasoning
  missed a real class of fixture: several scripted `AgentIngredients` (`QueueIngredients` in
  `memory_e2e.rs`/`todo_e2e.rs`/`subagents_e2e.rs`/`subagents_controls_e2e.rs`/`diffs_e2e.rs`/
  `mcp.rs`/`streaming_e2e.rs`/`compaction_e2e.rs`/`tui/tests/end_to_end.rs`, plus
  `gateway/examples/scripted_daemon.rs`'s own `QueueIngredients`) implement `build` with a real
  side effect — `pop_front` on a scripted turn queue. The default body calling `build` to answer
  `context_window` would silently DRAIN one scripted turn on every `session/create`,
  `session/resume` and `session/list` — not only on `turn/submit`, where popping is safe — and
  desync the whole fixture. Twelve such fixtures (one production override on `LiveIngredients`
  plus twelve test-only overrides across ten files, `git show --stat 6eb3caa9`) now override
  `context_window` directly rather than through `build`. Read honestly: `build` is documented
  lazy/no-IO but is **not** side-effect-free for fixtures, and a trait default that calls it is a
  footgun for any embedder whose own `build` has effects. Named follow-up, not landed here:
  consider making `context_window` a **required** trait method instead of a defaulted one, so
  every implementor answers it explicitly rather than inheriting a body that assumes purity it
  cannot guarantee — the maintainer's call, not a default an implementing agent should re-decide.

  **Observability — the trace tab has now run** (observability-plan.md Tasks 1-10), gui.md §8
  **item 12**, spec [docs/design/observability.md](docs/design/observability.md). A second view of
  the middle column — a three-lane Input/Model/Tools timeline, a searchable step list, a footer
  stats line and a `Session log ⤓` export — and **its structural hypothesis held**: every figure is
  a pure client-side fold over the journal the client already receives from `Seq(0)`. Headline
  zeros, each confirmed against the tree at closure rather than asserted: `protocol::PROTOCOL_VERSION`
  **+0** (18, unchanged), `events::SCHEMA_VERSION` **+0** (6), `server::DB_SCHEMA_VERSION` **+0**
  (2), `Request::METHODS` **+0** (22), `Response::VARIANTS` **+0** (21), `Notification::METHODS`
  **+0** (3), `Capability` arms **+0** (12), `ErrorData::VARIANTS` **+0** (17),
  `SurfaceEvent::VARIANTS` **+0** (5), `JournalEvent::VARIANTS` **+0** (34); zero new crates, zero
  new boundary rows, zero new external dependencies Rust or npm. `git diff --stat` over the twelve
  paths observability.md §0.1 names is **empty except `crates/events`**, whose only change is a
  10-line `///` docstring correction (Amendment 9, declared in advance in the plan's own Task 10
  file list — a non-zero line count at a zero version cost, which is the distinction the
  measurement exists to make legible). The one wire-shaped change is a **re-bucketing**, not an
  addition: `log/events` moved `NEVER → SLOT_BOUND` in `web/src/runtime/methods.ts` for the export,
  the third re-bucketing the partition mechanism has caught, with `log/eventsBySeq` and
  `log/context` staying `NEVER` with their reason unchanged.

  **The pre-registered exception list stayed at exactly two, and both are instrumentation findings
  about `core` that writing a client-side spec produced.** (1) Per-tool-call execution time is not
  measured on the wire — `JournalEvent::ToolCallFinished` and `LatencyPhase::ToolExecution` are
  declared in the vocabulary and never appended by production code, so the trace substitutes
  `ToolResult.at − ToolCallDispatched.at` and states its two signed errors on its own surface (a
  lower bound for the three speculation-safe tools, an over-count across an approval wait).
  (2) `LatencyPhase::Request` is documented as *"total time for one provider request"* and measures
  the whole **step** — tools, approvals and `PostToolUse` hooks included — because `step.rs` takes
  `finished_at` after the tool batch; the model figures are derived from
  `[RequestStarted.at, AssistantMessage.at]` and the first `StreamDelta` instead. Both are filed
  against `core` (core-crate.md §13 Q9 and §9) with their cheapest repairs priced and **not taken**,
  and the `crates/events` docstring above is the correction that landed. **Falsified and near-miss
  sub-predictions, recorded rather than smoothed over**: `crates/tui` was predicted **non-zero** and
  is (+1297, the Rust twin of the stats fold — the prediction was made in that direction precisely
  because diffs.md and skills.md each predicted zero for this crate and were falsified);
  `crates/gateway/examples/scripted_daemon.rs` was said to "already have the harness shape" and had
  **no `#[cfg(test)]` module at all**; and `cargo test -p hephaestus-gateway` does **not** run an
  example's tests — `--example scripted_daemon` is the invocation that does. **The outcome half of
  the hypothesis stays owed**, with a pre-registered default of **removal**: its instrument is the
  maintainer's own use, and three of the four surveyed harnesses ship no timing view at all.

  **Hooks have now left the deferred list — and with them the extension API proper, leaving
  plugins as the whole of what remains of design.md 2.8** (hooks-plan.md Tasks 1-14, 2026-09-04)
  — spec [docs/design/hooks.md](docs/design/hooks.md), plan
  [docs/plans/hooks-plan.md](docs/plans/hooks-plan.md), result recorded in the experiments
  README's **Hooks + extension API** row. **The headline is that nothing was authored**: eleven
  hook points ship on **claude-code's contract adopted unchanged** — a JSON object on a child
  process's stdin, an exit code plus optional structured stdout back — with **zero**
  Hephaestus-specific request shapes, **zero** new wire methods and **zero** dependency on
  `crates/mcp`. mcp.md §9.2's prediction that hooks *"will need request shapes of their own"* is
  **falsified**, and it is falsified by measurement rather than by argument:
  `claude-code/examples/hooks/bash_command_validator_example.py`, byte-unmodified with its
  upstream digest asserted by the test itself, blocks a real `bash` call here as a
  `ToolResult { outcome: Synthetic { reason: Denied } }` at the call's own declared slot,
  carrying the script's stderr verbatim. What ships is a new crate, `hephaestus-hooks`
  (`ALLOWED["hooks"] = {"events"}`, `EXTERNAL["hooks"] = {"serde", "serde_json"}` with `regex`
  and `wait-timeout` refused **by name** in the row's own comment, `server` its only consumer) —
  `cargo tree -p hephaestus-hooks -e normal` is **34 lines with zero occurrences of `tokio`**,
  and the workspace's external dependency set is unchanged: `Cargo.lock` goes 160 → 161 packages
  and the single new name is the workspace member itself. Version cost:
  `events::SCHEMA_VERSION` **+1** (6 → 7) and `protocol::PROTOCOL_VERSION` **+1** (18 → 19), one
  bump each in one commit (`0868a37`), `DB_SCHEMA_VERSION` **+0** (2), two new `JournalEvent`
  variants (`HookInvoked`, `HookSettled`; `VARIANTS` 34 → 36), and **zero** new methods (22),
  notifications (3), `Capability` arms (12), `ErrorData` variants (17), `Response` variants (21),
  `SurfaceEvent` variants (5), `UserOrigin` arms (6), `SyntheticReason` arms (5) and catalog
  entries. `crates/providers`, `crates/sandbox`, `crates/vcs`, `crates/mcp`,
  `crates/gateway/src` (shipped code), `crates/tui` and `crates/cli/src/render.rs` each changed
  by **zero lines from this item** — the `tui` prediction diffs and skills each got wrong, made
  again deliberately on mcp.md §8.3's terms and held a second time. **Global Constraint 18 is not
  weakened**: `HookNarrowing` has no `ToAllow` arm, a hook may only tighten `Allow → Ask → Deny`,
  and `GateOutcome::Proceed` is still the only signal that licenses dispatch — now a hard rule in
  `AGENTS.md`.

  **Four falsified or corrected sub-predictions, recorded rather than smoothed over.** (1)
  `crates/cli` was predicted **non-zero** — the `env_only_config` struct-literal exhaustiveness
  tax that cost compaction one line and subagents nine — and came out **0**, because `HookConfig`
  is not an `AgentConfig` field: hooks are toggled by the presence of `$HEPH_STATE_DIR/hooks.json`,
  not by config, so the literal never grew. A prediction made *because* the same tax had bitten
  twice, wrong for a structural reason worth knowing. (2) The forced-line count for the four
  changed `core` signatures — `gate` **11**, `speculation_safe` **3**, `run_step` **29**,
  `run_delegated` **1** — landed at **44 against a predicted ≈44**, every sub-count exact; that
  ≈44 was itself the correction of an earlier prediction of *one*, made before implementation
  rather than discovered during it, and ≈41 of the 44 are test fixtures. (3) `HookRunner`, the
  type hooks.md §1.3/§6.2/§9 and this file's own dispatch-thread IO entry (renumbered to entry 3
  by concurrent-turns-plan.md Task 4's shrinkage, entry 4 at the time this paragraph was
  written) all cited, **was never built**: the crate ships free functions (`runner::run`,
  `runner::spawn_detached`) plus a
  `DetachedReaper`, composed by `server`'s `ServerToolHooks`, and every citation is corrected at
  closure rather than left resolving to nothing. (4) `HookSettled.duration_ms` shipped from Task
  7 as a bare TypeScript `bigint` and had to be branded `#[ts(type = "number")]` later — a Task 7
  omission caught by the web client, not by the Rust suite.

  **Three recorded gaps, each with its trigger, none of them fixed by pretending.** (a) A child
  session's `Agent` never gets the parent's `ToolHooks`: `crates/server/src/delegate.rs`
  constructs its `ServerCompactionHooks` with no hook config and never calls
  `Agent::set_tool_hooks`, so hooks.md §10's *"the child's `Agent` gets the SAME `ToolHooks` as
  the parent"* is **specced and not wired** — a child's `PostCompact` is inert. *Trigger: the
  next subagents pass.* (b) `PostCompact` never fires on a manual `turn/compact`, because
  `dispatch_compact` runs the pass on `NoHooks` by compaction.md §8.1's own ownership ruling —
  the only one of the eleven points that could not be proven in a single round-trip session and
  needed its own automatic-compaction test. (c) A `Stop` block's text arrives as
  `UserOrigin::FollowUp`, whose doc says *"a follow-up the human sent"* — harness text attributed
  to a keystroke; no variant is added, because one caller does not earn one. **And a ruling made
  at implementation time and recorded as a seventh default awaiting ratification:** at
  `UserPromptSubmit` no approver is reachable, so a hook's `Ask` and its `Deny` both fold to a
  turn refusal through the existing `ErrorData::Storage` — no new `ErrorData` variant, which is
  why that constant's **+0** survived contact with the one point that could have broken it.

  **The interop measurements, both of them, and the inversion they produced.** (2) passes as
  described above — *given* a six-row tool-name table (`bash` → `Bash`, hooks.md §5.4), a cost
  the hypothesis did not predict and the write-up names. (2b), the plugin-scope half, was
  pre-registered as an honest negative and **the negative was itself falsified before it was
  fixed**: claude-code's shipped `plugins/hookify/hooks/hooks.json`, copied byte-for-byte, was
  predicted to "load, warn, and fire nothing", and instead its literal, un-interpolated
  `${CLAUDE_PLUGIN_ROOT}` command **spawned** — `python3` exited 2 on the missing path, which
  reads as `Deny`, and at `UserPromptSubmit` that refused every turn. The fix pass makes an
  interpolated `command` a **load-time refusal** rather than a notice-only degrade: hookify now
  parses **4** handlers, registers **0**, and emits **5** notices (4 naming handler id +
  `CLAUDE_PLUGIN_ROOT`, 1 for the file's unknown top-level `"description"` key), and a real turn
  wired against it runs. **The plan's own "13 of 13" figure for this fixture was wrong and is
  corrected here**: hookify has **four** commands; 13 of 13 is the corpus-wide count across
  claude-code's five shipped plugin hook files, every one of which carries
  `${CLAUDE_PLUGIN_ROOT}` — against **0 of 13** carrying a refused shell metacharacter. So the
  gap this spec first billed as its largest (shell metacharacters) costs **nothing measured**,
  and the one it billed as a footnote (`${CLAUDE_PLUGIN_ROOT}`) costs **everything** — an
  inversion about how the spec chose its own measurement, not about the corpus. **Ten of the
  eleven points round-trip in one session** with paired `HookInvoked`/`HookSettled`, after a
  second fix-pass defect: `Request::CloseSession` sealed the log before dispatching `SessionEnd`,
  so that hook's own append was refused by `StoreError::SessionClosed` and silently dropped.
  **Six of the spec's rulings are coordinator defaults the maintainer has not yet seen** — none
  ratified, none reversed, all six still binding and reversible (hooks.md §13.1) — and the
  `UserPromptSubmit` fold above joins them as a seventh.

  **Linux sandboxing has now left the deferred list — the enforcement suite ran in a container
  and the hypothesis holds, with two probes still owed** (sandbox-linux-plan.md Tasks 1-5) —
  spec [docs/design/sandbox-linux.md](docs/design/sandbox-linux.md), plan
  [docs/plans/sandbox-linux-plan.md](docs/plans/sandbox-linux-plan.md), result recorded in
  the same README's **Linux sandboxing** row (2026-09-23). A second backend ships behind the
  unchanged `confine` seam — `crates/sandbox/src/bwrap.rs` emitting
  `bwrap --unshare-user --ro-bind / / --dev /dev [--bind R R]… -- <command…>`,
  `Backend::LinuxBubblewrap` reporting `Partial`, and `core::sandboxed::is_runner_failure`
  re-pointed from Seatbelt's hard-coded `"sandbox-exec: "` + `&[64, 65]` onto per-backend
  `Backend` accessors — and its whole version cost is a **delta of zero on the wire**:
  `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION` and `DB_SCHEMA_VERSION` all unchanged by
  it, no new crate, no new external dependency (`EXTERNAL["sandbox"]` still `set()`, `cargo tree
  -p hephaestus-sandbox -e normal` still **1 line**, `Cargo.lock` still **166** packages), no
  `scripts/check_boundaries.py` row, no new method, capability, notification, `ErrorData`,
  `SurfaceEvent` or `JournalEvent` variant, and **zero lines** in every crate except `sandbox` and
  `core`. Inside those two: `Backend` arms 1 -> 2, `Backend` public methods 2 -> 5, `Caveat`
  **1 -> 1** (`DeviceNodeWrites` was predicted, then refuted by the container run and deleted —
  Linux's caveat set is exactly `[HardLinkTraversal]`, shared verbatim with macOS), `Unenforced`
  1 -> 2, public consts 2 -> 3, one new source file, and `crates/core/src/sandboxed.rs` +101/-28
  — of which `SandboxedExec::run`'s production body is **0**, the falsifier clause that was
  predicted to hold for the seam and to fail for the classifier, and it did exactly that.
  **The enforcement suite has now run against a real `/usr/bin/bwrap`**, in Docker Desktop's
  `rust:1-bookworm` container (bubblewrap 0.8.0, kernel `6.12.76-linuxkit`): `cargo test --locked
  -p hephaestus-sandbox` passes lib unit tests **50/50** and the enforcement suite **13/13**, run
  both as root and as an unprivileged user, same result both ways. One prediction was refuted:
  the recursive `--ro-bind / /` carries the host's `/dev` in as `nodev`, which silently blocked
  every device node including `/dev/null`; the argv now also emits `--dev /dev`, mounting a fresh
  private pseudo-device set, and `Caveat::DeviceNodeWrites` was deleted as a result. **Still
  owed**: the nested-user-namespace remount (spec §5.3) and the Ubuntu 24.04 AppArmor userns gate
  (§10 Q3) are both unmeasured. `README.md`'s and the crate table's `sandbox` rows now say
  "macOS Seatbelt + Linux bubblewrap".

  **Permission modes have now left the deferred list — and left it with their own experiment row
  still carrying an owed half** (permission-modes-plan.md Tasks 1-13, 2026-09-19/20) — spec
  [docs/design/permission-modes.md](docs/design/permission-modes.md), plan
  [docs/plans/permission-modes-plan.md](docs/plans/permission-modes-plan.md), result recorded in
  the experiments README's **Permission modes** row and in the spec's own §0.2. **Two arms ship,
  `Ask` (default) and `Plan`, and two more were REFUSED rather than deferred**: `AutoEdit` because
  `AllowlistPolicy::v1()` already returns `Allow` unconditionally for `write` and `edit` — so the
  arm would change zero decisions (*corrected 2026-09-25: since auto-mode Task 0b this holds
  inside the project only; an `acceptEdits` arm would ask in the same outside/protected cells, so
  the refusal still stands*) — *and* because `acceptEdits` is a **widening** while
  `PermissionMode` is narrow-only by construction, which makes it inexpressible in this type
  against any policy; `bypass` because no v1 sandbox backend reports `Enforcement::Full`, so the
  arm would claim another layer is holding a line that layer reports, in a type, it is not. The
  mechanism is a **pure `Policy` decorator**, `ModePolicy` beside `NoAsk`, plus one journal event
  folded at load and one synthetic prelude line injected only when the mode changed. **Version
  cost:** `events::SCHEMA_VERSION` **+1** (7 → 8), `protocol::PROTOCOL_VERSION` **+1** (19 → 20),
  one `JournalEvent` variant (`PermissionModeChanged`, `VARIANTS` 36 → 37), one method
  (`session/setMode`, `METHODS` 22 → 23, joining the existing `Capability::Sessions` arm), one
  `Response` variant (`ModeSet`, `VARIANTS` 21 → 22), and **+0** on `DB_SCHEMA_VERSION` (2),
  `Capability` arms (12), `Notification::METHODS` (3), `ErrorData::VARIANTS` (17),
  `SurfaceEvent::VARIANTS` (5), `UserOrigin` (6), `SyntheticReason` (5), `PolicyDecision` arms (3),
  `tools::catalog()` (8 / 10 with MCP), new crates (13), `check_boundaries.py` rows, and new
  external dependencies in either language (`Cargo.lock` still 166 packages). **No crate-table row
  is added here and no entry is appended to the dispatch-thread IO list above, and both zeros are
  stated rather than left to be noticed** — a reader arriving from the hooks paragraph would
  reasonably expect one of each: permission modes add **no crate** (the code lives in
  `crates/core/src/policy.rs` and a new `mode_prelude.rs`), and `session/setMode` performs **no IO
  beyond the `SessionStore` append every method already performs**, including on its mid-turn path.
  **The structural hypothesis held on both halves, and the result worth reading is the
  falsification inside it.** Half 1 — the seam — measured **zero** forced call-site lines in
  `crates/core` against hooks' **44** across four signatures, with `Policy`, `Approver`,
  `PolicyDecision`, `orchestrator::gate`, `speculation_safe` and `run_step` all untouched; so
  hooks.md §4.1's refusal of the decorator shape is about **effects, not shape**, and that
  section is amended to say so. Half 2 — the catalog — measured **zero** entries changed, which
  here is structural rather than chosen (one `Preamble` per session). But **measurement (2), the
  claude-code plan-mode bash regression, falsified its own pre-registered claim before
  implementation began and implementation confirmed it**: the claim was that `touch`/`rm` and
  friends are denied with *no mode-specific carve-out*, because `AllowlistPolicy` decides from a
  tree-sitter-bash parse tree — and `git diff --output=<file>` and `cargo check|build|test` are
  **allowlisted** and both change the world, because `command_is_allowed` checks only
  `args.first()`. A six-row regression table now labels the mechanism per row, asserting `v1()`'s
  own `Allow` for those two directly, and only `PLAN_SAFE_COMMANDS` (a second list, rule (c))
  denies them. **The reusable finding: a parse-tree matcher closes the three gaps a name-only
  matcher has and closes none of the gaps an under-scrutinised allowlist *entry* has.** `bash` is
  still absent from `MUTATING_TOOLS`, asserted inside that same test so a later carve-out cannot
  reach the denials by banning the tool.

  **Three falsified sub-predictions, recorded rather than smoothed over, and the first one is
  worth carrying forward.** (1) `crates/tui`/`crates/cli` **forced** lines were predicted at **6**
  — the five `SessionSummary` struct-literal sites `context_window` cost, plus one
  `Response::ModeSet` arm — and measured **7**: `crates/tui/src/trace_stats.rs` walks
  `JournalEvent` **exhaustively with no wildcard** (it is the Rust twin of
  `web/src/projection/trace.ts`, landed by observability on 2026-09-04), so the new variant forced
  an arm there too. **`crates/tui` now has an exhaustive match over `JournalEvent` as well as over
  `Response`, so every future `JournalEvent` variant costs that crate a forced arm** — the next
  spec that predicts a line count for it should start there. (2) `crates/server` was predicted to
  take **one** struct-literal line and took that plus real, non-placeholder `Request::SetMode`
  handling in **two** exhaustive `Request` matches in `dispatch.rs`. (3) `web/src/wire/generated/`
  was predicted at **+2 files** and measured **+1** (`ts-rs` folds a new `Response` variant into
  the existing `Response.ts`), and `crates/core`'s public API was predicted at **+5 exports** and
  measured **9**. A fourth cost nobody predicted: a `SCHEMA_VERSION` bump forces amendments to
  **earlier** bumps' historical pin tests, three of them here, each taking a `before + 1 + 1`
  correction rather than a rewritten baseline. This is the **sixth** consecutive additive bump
  relying on mcp.md §13 Q8's gap.

  **What is owed, and none of it is claimed.** The **outcome half** — does plan mode produce a plan
  the human acts on without a rollback more often than `Ask` — has **no number**, needs N ≥ 15
  paired tasks on one named model, and its pre-registered default is **removal of the `Plan` arm**,
  i.e. of the subsystem. The **Playwright spec is written and unrun**
  (`web/tests/e2e/permission-modes.spec.ts`); its `test.fixme`d denial case is now enable-able
  because the composition it waited on landed. The TUI's **`/help` text was not updated** for
  `Shift+Tab` — Task 10's own file list excludes `command.rs` by name, which is what keeps
  `web_parity.rs` and the generated command table untouched. **hooks.md §10's unwired child
  `ToolHooks` gap is still open**: permission modes opened the exact file that gap names and
  deliberately did not repair it. And **all five of the spec's §13.1 rulings are coordinator
  defaults the maintainer has not seen, none ratified, none reversed, all five still binding** —
  none of them promoted to a settled ruling by having shipped.

  **Concurrent turns have now landed — the pipeline gui.md §9 Q4 named as the next core
  milestone, and the one subagents.md §2.4 named as the sole trigger for background children**
  (concurrent-turns-plan.md Tasks 1-13, 2026-09-19/21) — spec
  [docs/design/concurrent-turns.md](docs/design/concurrent-turns.md), plan
  [docs/plans/concurrent-turns-plan.md](docs/plans/concurrent-turns-plan.md), result recorded in
  the experiments README's **Concurrent turns** row and in the spec's own §0.2. **N turns now run
  at once, one per SESSION, up to `[concurrency] max_turns` (default 8).** The claim underneath it
  is that this is an **ownership** change rather than a locking one, and it held: the dispatch
  thread stopped running turns and became an **append server**, keeping sole ownership of
  `SessionStore`, `Subscriptions` and `Connections` while N turn-runner threads reach it only by
  asking, over the same single inbound channel the reader threads already use. **Version cost:**
  `events::SCHEMA_VERSION` **+1** (8 → 9), `protocol::PROTOCOL_VERSION` **+1** (20 → 21), one
  `JournalEvent` variant (`ChildDetached`, `VARIANTS` 37 → 38), one `ErrorData` variant
  (`TurnInFlight`, `VARIANTS` 17 → 18), one **reshaped** `Response` variant (`TurnSubmitted` drops
  `reason`, so `VARIANTS` stays 22) — and **+0** on `DB_SCHEMA_VERSION` (2), `Request::METHODS`
  (23), `Notification::METHODS` (3), `Capability` arms (12), `SurfaceEvent::VARIANTS` (5),
  `UserOrigin` (6), `SyntheticReason` (5), `ChildOutcome` (3), new crates (13),
  `scripts/check_boundaries.py` rows, and external dependencies in either language (`Cargo.lock`
  still **166** packages, `tokio` still **0** occurrences). The absolutes are each one higher than
  the spec's own `now:` column because permission-modes landed between that column being written
  and this work starting — **the deltas, which are the claim, are exactly as predicted**, which is
  the entire reason this project records deltas. `crates/providers`, `crates/sandbox`,
  `crates/vcs`, `crates/mcp`, `crates/hooks` and `crates/tools` changed by **zero lines**, checked
  commit by commit rather than as one range diff. **The outcome half held too**, with its
  instrument qualified rather than claimed: two scripted turns of equal length on two sessions ran
  in **0.5535×** the wall clock of the same two run serially — a **1.807× speedup** against a
  registered 1.7× target and a 1.5× falsifier — measured five runs with the spread, but on a test
  fixture rather than on the `scripted_daemon` instrument the hypothesis registered.

  **The two results worth reading are findings the hypothesis had no way to predict, and both are
  about the same mistake in two places.** (1) **A detached background child's policy stack was
  missing `NoAsk` entirely.** A blocking child's `Agent` is built in `crates/server/src/delegate.rs`,
  which wraps it; a detached child's first turn starts through `Server::dispatch_submit_turn`
  instead — the same path an ordinary `turn/submit` takes — which wrapped with `ModePolicy` alone.
  So a detached child's off-allowlist `bash` call reached the approval gate, logged
  `ApprovalRequested` into a session nobody had opened, broadcast a request nobody asked for, and
  parked for the full 30-minute timeout, so it never settled and its parent never learned. **The
  reusable half: "the mechanism is already identical for both kinds of child" was a claim about
  the code that builds a BLOCKING child and said nothing about the path a detached one takes — a
  shared-mechanism claim is only as good as the enumeration of callers behind it.** The repair is
  one seam, `wrap_session_policy`, that both submit paths call. (2) **`parent.is_some()` is not
  "detached".** Both that repair and the child-settlement return path derived detachment from
  `SessionSummary::parent`, on the theory that only `StoreOp::BeginChild` sets it —
  but `Request::CreateSession { parent }` lets an ordinary client set the identical field, which is
  exactly what makes a detached child individually addressable. Plain lineage sessions were
  therefore wrongly `NoAsk`-wrapped and their ordinary turn ends misread as child settlements.
  `Server::detached_children: BTreeSet<SessionId>`, populated in exactly one place, is the repair:
  **`parent` is a lineage fact and detachment is a provenance fact, and the spec used one word for
  both.**

  **One paragraph of the spec was falsified by implementation and is corrected in place.**
  concurrent-turns.md §6.3's *"the race that would exist in any other design does not exist in this
  one"* answers "did the parent's turn end between the check and the inject?" — window-free, and
  the wrong question. The real one is *"will the parent's turn ever LOOK at this steer?"*, which
  the turn registry cannot answer, because `core::turn` polls `TurnControls` at exactly one site:
  a settlement steered into a parent running its final step was reproducibly lost. The repair
  books each steered settlement and clears the booking on the turn thread's own durable
  `SteerAcked`, re-delivering anything still booked through the wake-up-turn path — no scheduler,
  and still one map read on one thread.

  **Three falsified or corrected sub-predictions, recorded rather than smoothed over.** (a)
  `crates/tui`'s forced arms were predicted at **≥2** with the mechanism named, and measured
  **3** — the two predicted (`render.rs`'s `TurnInFlight`, `app.rs`'s `TurnSubmitted`
  destructuring) plus `trace_stats.rs`'s `ChildDetached` arm, **which is the exact cost permission
  modes had recorded one item earlier as its own falsified sub-prediction** and which this spec,
  written the same day, did not carry forward. `crates/cli` was predicted ≥1 and measured exactly
  1 forced arm. (b) **CLAUDE.md's dispatch-thread IO list shrank for the first time in this repo's
  history, but only by one third of what was predicted**: entry 3 is struck, entry 4 did **not**
  narrow and entry 2 was **not** split, because `UserPromptSubmit` hook dispatch and skill
  resolution both still run on dispatch for BOTH paths, ahead of the branch point — both
  divergences are recorded at entry 3 itself. (c) **The "this pipeline removes more mechanism than
  it adds" sub-prediction is a claim in credit, not collected**: the four-field turn-share dance is
  genuinely gone, but `ControlInbox`'s deferred queue, its mid-turn seam service and the
  `Inbound::Connected` redelivery dance are **dead in production and still in the tree**, because
  the now test-only inline path is what backs them and deleting them blind is what cost one gate
  run nine hours. Named as that plan's **Task 4b** and not done.

  **What is owed, and none of it is claimed.** Task 4b, above. The Playwright spec
  (`web/tests/e2e/concurrent-turns.spec.ts`) was **written and unrun** at closure — RUN on
  2026-09-21, and what it found is the paragraph after this one. `AppState.approvals` was **not
  session-keyed**, a pre-existing web gap that N turns made reachable for the first time; fixed
  in the same 2026-09-21 batch (`approvalsForActiveSession`). Both are recorded as closed rather
  than deleted, so the shape of what the closure missed stays legible.
  concurrent-turns.md §5.2's diff-overlap label is **specced and not built**, because the client
  retains no past turn's `[TurnStarted, TurnEnded]` interval to compute overlap from. A detached
  child's permission **mode** is its own session's folded mode, not the parent turn's captured one
  a blocking child inherits. `UserOrigin::FollowUp`'s docstring amendment — specified in
  concurrent-turns.md §6.3 and relied on by hooks.md's Gap 2 — **never landed in
  `crates/events/src/surface.rs`** and is owed as a one-line change. **Worktree isolation is NOT
  built**, declining subagents.md §13 Q5's explicit instruction to spec it *with* this unlock, with
  the reason and the trigger written down (§5.3) — two turns share one working tree and that debt
  was inherited knowingly. And §11's eleven open questions all stay open, **Q7 included: 8 is
  still an analogy, not a measurement**, and the only throughput figure this pipeline has is at
  N = 2.

  **What running it found (2026-09-21, Task 4c) — the largest single lesson this pipeline has
  produced.** The first full Playwright run against a real `scripted_daemon` (42 passed / 13
  failed / 1 skipped) caught, among nine web defects, that **tool hooks and MCP had not worked on
  any real daemon since Task 3c's selector flip**. Task 4's addendum named five seams unwired for
  a threaded turn, wired two, and assigned three to "Task 8's own scope"; Task 8 did not take
  them and Task 13 closed the plan. The flip is what turned those three from *a gap in a new
  mode* into *the feature is off in production*, and **nothing in the tree registered that
  change**: §10's own "the two paths produce identical event sequences" test passed the entire
  time, because an echo turn calls no tool, configures no MCP server and compacts nothing.
  **Equivalence asserted over a fixture is not equivalence asserted over the code.** The repair
  is one read site (`Server::turn_seam_inputs`) and one install site (`install_turn_seams`), with
  a grep-shaped test that fails the moment either path installs a seam the other does not. Two of
  the three recorded REASONS for the gap were also false of the tree — `ServerToolHooks` was
  already `Send` and always had been — which is why a wrong reason in a doc comment is worse than
  no comment: it survived two tasks and a closure unchallenged. **A selector flip is not done
  when the selector flips; it is done when every difference between the two paths has been
  enumerated and closed or named with an owner.**

  **`session/resume` stops refusing a live turn (Task 4c, concurrent-turns.md §4.2.1 amended).**
  The same run showed the refusal made a mid-turn reconnect and opening a working session from
  the roster structurally impossible — two flows §4.5 and §9.1 exist for. Resume is a read plus a
  recovery ladder, and only the ladder was unsafe over a growing log; `SessionStore::attach` is
  the read half, and a session with a live turn has not crashed. The other four refusals
  (`log/append`, `turn/compact`, `session/delete`, `session/close`) are unchanged.

  **One operational finding, worth more than it looks.** A test waiting forever on an approval a
  threaded turn could not deliver blocked one gate run for **nine hours** before it was killed;
  this repo had no `.config/nextest.toml` at all. One was added
  (`slow-timeout = { period = "120s", terminate-after = 2 }`), so a hung test now FAILS in four
  minutes instead of blocking indefinitely. **A deadlock introduced by a threading change presents
  as an infinite gate, not as a failure, and a repo with no slow-timeout cannot tell them apart.**
  A second, narrower one: under `cargo nextest run --workspace` load, seven
  `crates/gateway/tests/scripted_daemon.rs` tests time out and pass in isolation — macOS
  Gatekeeper's first-launch verification of the freshly built example binary costs roughly 160 s
  per spawn under that load. Re-run that file alone before believing a `--workspace` timeout on it.
  A `[[profile.default.overrides]]` row keyed on `filter = 'binary(scripted_daemon)'` now gives
  just that binary a 300s/terminate-after-3 budget instead of raising the default for every test.

  **Auto mode has landed; the hand-check is owed** (auto-mode-plan.md Tasks 0–10, 13, 2026-09-25)
  — spec [docs/design/auto-mode.md](docs/design/auto-mode.md), plan
  [docs/plans/auto-mode-plan.md](docs/plans/auto-mode-plan.md), result in the spec's §0.1 and the
  experiments README's **Permission modes** row. A third arm, `PermissionMode::Auto`: off-allowlist
  `bash` runs **unasked**, but only inside a tighter sandbox — **no network** (macOS
  `(deny network-outbound)`, loopback included; Linux `--unshare-net` + `--tmpfs /run` +
  `--new-session`) and `.git/hooks`, `.git/config`, the `.git` path, `.git/commondir`,
  `.git/config.worktree`, `.mcp.json` and `hephaestus.toml` read-only. Local git history is
  destructible in Auto (ratified). Auto is refused on a host whose sandbox does not enforce (bwrap
  is probed at runtime). `SandboxedExec` gets one policy per mode, set per turn, at every turn
  site. Start in Auto with `--permission-mode auto` or `[permission] default_mode`. **Two
  pre-existing holes closed on the way, in every mode:** `crates/vcs` git calls no longer run
  planted repo config (filters, fsmonitor, hooks; repo resolved once and pinned), and `write`/`edit`
  ask outside the project and on a protected list. **Version cost:** `SCHEMA_VERSION` 9 → 10,
  `PROTOCOL_VERSION` 21 → 22, no new event, method, crate or dependency. **Named gaps:** on Linux,
  bwrap can protect only paths that exist, so an absent `commondir`/`config.worktree`/
  `hephaestus.toml` can be created and a symlinked protected name can be replaced; TIOCSTI and
  osascript/`open` are unmeasured; a cold-container eviction-test flake is unexplained. Full list:
  the plan's "Result — closure".

  **The macOS-native restyle has landed** (2026-10-01) — plan
  [docs/plans/ui-mac-native-plan.md](docs/plans/ui-mac-native-plan.md), result in its closure
  section. The user's four rulings: server-derived session titles (`SessionSummary.title`), a hidden
  Bench inspector behind a header ⋯ menu, macOS light/dark appearance, and traffic lights inset in
  the sidebar. The binding token table and colour roles live in that plan. The page stays
  host-unaware: Window Controls Overlay CSS env vars only, and `scripts/check_boundaries.py` forbids
  `windowControlsOverlay` in `web/src/`. One narrow exception since 2026-10-04: the Mac app appends
  `&project-menu=1` to the launch fragment, and the page may then ask for the app's native project
  menu with `window.open("hephaestus-app:project-menu?x=&y=")`; no path crosses in either direction
  (electron-shell.md §5.2). **Version cost:** `PROTOCOL_VERSION` 22 → 23,
  `SCHEMA_VERSION`/`DB_SCHEMA_VERSION` +0, no new crate, npm +1 (`lucide-react`) −3 (`@fontsource`).

  **The state directory has landed** (2026-10-02) — spec [state-dir.md](docs/design/state-dir.md),
  plan [state-dir-plan.md](docs/plans/state-dir-plan.md), result in the spec's §0.1. The default
  database and the eviction side-cars moved out of the project folder to
  `$HEPH_STATE_DIR/projects/<key>/`; user-authored files, `.hephaestus/` and `.git/refs/hephaestus/`
  did not, and an old `./hephaestus.db` is never opened unless `--db` names it. The registry
  re-keyed with it (`<key>` = flattened path + 16-hex FNV-1a hash), closing gateway Q11. A
  transitional guard (`live_legacy_record`, §3.4) refuses a second daemon on a database an older
  build's daemon still serves; remove it at 1.0, or once the maintainer rules no pre-change daemon
  can still run. **Version cost:** `SCHEMA_VERSION`/`PROTOCOL_VERSION`/`DB_SCHEMA_VERSION` +0,
  `DaemonRecord` +0 fields (its file name changed), zero lines of code in `core` and `web/`.
  **Gaps (§13):** a cross-session eviction collision, no Electron notice, no retention sweep. *(The
  first is closed 2026-10-06, FX-c: each session saves oversized tool output in its own folder,
  `evicted/<session id>/`, state-dir.md §7.3.)*

  **The `ask_user` tool has landed** (2026-10-06) — spec [ask-user.md](docs/design/ask-user.md).
  Mid-turn the model asks the human one to four multiple-choice questions, and the answers return as
  the tool result. A threaded turn holds a `ThreadedUser` that parks the turn thread while the
  dispatch thread records the question and never blocks. The inline test path and every child
  session get `NoUser`, and a child is never offered the tool. The TUI shows a question in its own
  modal (`crates/tui/src/screens/question.rs`, 2026-10-06). **Version cost:**
  `PROTOCOL_VERSION` 25 → 26, `SCHEMA_VERSION`/`DB_SCHEMA_VERSION` +0, `catalog()` +1, no new
  crate, dependency or `Capability` arm. **Gaps (§9):** on a gateway daemon "nobody to ask" never
  fires, so a question with no client connected waits up to 30 minutes; the TUI modal cannot go back
  to an earlier question; the Mac app's Approve menu does nothing for a question; a half-filled web
  card resets when the session changes.

  **"Allow always" for bash has landed** (2026-10-06) — spec
  [bash-approvals.md](docs/design/bash-approvals.md). It used to remember nothing for `bash`. It now
  remembers a command prefix for the project (`git push origin main` → `git push`, `python3 x.py`
  → `python3`), and Settings lists and removes it. A command with a redirect, a variable prefix, a
  substitution, a wrapper like `sudo` or a flag where the subcommand belongs always asks. The pin
  store now writes by read-modify-write, so two project daemons stop dropping each other's pins.
  **Version cost:** `PROTOCOL_VERSION` 26 → 27 (`approval/remembered`),
  `SCHEMA_VERSION`/`DB_SCHEMA_VERSION` +0, `catalog()` +0, no new crate, dependency or `Capability`
  arm, one dispatch-thread IO entry (5, above). **Gaps (§9):** a remembered bare name such as `rm`
  is broad; MCP approvals are not listed in Settings; a daemon keeps its own in-memory copy of the
  pin file; a numeric argument is now a clean literal, and a `number` that holds an expansion stays
  opaque (`74a505c`, the same day).

  **Fork and rewind have landed** (2026-10-06) — spec [rewind.md](docs/design/rewind.md).
  `session/fork` copies a session's log up to a message into a new session, every event on the `Seq` it
  had. With `restore_files` it first puts the project's files back to how they were when that message was
  sent, after saving the current state under `refs/hephaestus/restores/`. `workspace/undoRestore` reverses
  a restore and can itself be undone. A rewind needs a git repository and a session inside the daemon's
  own project, and is refused while any session has a live turn; other projects get fork only. The web
  client has both and the TUI neither. **Version cost:** `PROTOCOL_VERSION` 27 → 28,
  `SCHEMA_VERSION`/`DB_SCHEMA_VERSION` +0 (a restore is recorded only by its git ref, so Undo lasts until
  the page reloads), `catalog()` +0, no new crate, dependency or `Capability` arm, one dispatch-thread IO
  entry (6, above). **Gaps (§11):** the restore covers the whole repository and is not atomic; a path
  ignored now but tracked in the snapshot is overwritten without a copy; a session inside a submodule
  checkout gets no snapshots; a fork copies the whole log on the dispatch thread with no bound.

  **The thinking level has landed** (2026-10-08) — spec [effort.md](docs/design/effort.md). A turn can say
  how hard the model thinks, from the levels its model reports. The level is a field in the API request,
  never prompt text: the OpenAI-compatible dialect sends `reasoning_effort` and the Anthropic dialect ignores
  it. A profile lists its levels in `hephaestus.toml` (`reasoning_efforts`, `reasoning_effort`); with no
  config, discovery asks Ollama's `/api/show` once per model. `turn/submit` carries the choice as `effort`,
  and the server refuses a level the session's model does not list (`-32602`). The web client has a
  "Thinking" chip beside the model picker, kept per session; the TUI has no control. **Version cost:**
  `PROTOCOL_VERSION` 28 → 29 (three fields, no method), `SCHEMA_VERSION`/`DB_SCHEMA_VERSION` +0 (no event: the
  level a request used shows in the log only through `params_digest`), `catalog()` +0, no new crate,
  dependency or `Capability` arm; entry 1 of the dispatch-thread IO list above now also makes up to 20
  `/api/show` calls. **Gaps (§8):** Anthropic thinking is not wired, so a profile that lists levels for it
  shows a picker that does nothing; the level is not logged by value; the TUI cannot set it; discovery learns
  levels only from Ollama.

  **Security fixes, 2026-10-06.** Fix batches FX-a, FX-b and FX-c closed holes found in the day's own
  work. `50b9502`: a line that sets or exports a shell variable (`PATH=/tmp/evil:$PATH; ls`) was `Allow`;
  it now always asks and is never remembered (the hole is older than "Allow always"). `74a505c` and FX-c:
  a `>&` operand is a descriptor only when it is plain digits, so `>&10#12`, `>&0x1` and `>&16#$(cmd)`
  are file writes that ask. `d24dfee` and `9b5d2db`: `vcs` refuses a repository whose config sets
  `core.worktree` (a restore rewrote files outside the project) and sets `GIT_NO_LAZY_FETCH` and
  `GIT_ALLOW_PROTOCOL` on every call (a planted promisor remote ran a command). `7aabafb`: one spelling of
  the project keys, looks up and lists a bash pin, and a file lock closes the read-modify-write window on
  the pin file. `bb977e2`: only a connection shown a question may answer it. `14803ca` and `2d87788`:
  every `ask_user` text is trimmed, capped and screened. FX-c also gave each session its own eviction
  folder and limited rewind and undo to the daemon's own project.

## Where the docs are

- [docs/design.md](docs/design.md) — the decision table for the whole system, with provenance
  from deep-research reports on 10 existing harnesses. Section numbers (2.3, 3.1, …) are cited
  throughout the code; keep those references intact.
- `docs/design/<crate>-crate.md` — per-crate spec: the contract, the seams, the rulings.
- `docs/plans/<crate>-crate-plan.md` — the task-by-task implementation plan, each opening with
  binding **Global Constraints** for that crate. Code comments cite these ("Global Constraint
  18", "Task 6.5"); when behavior changes, amend the spec/plan in the same commit rather than
  leaving the citation stale.
