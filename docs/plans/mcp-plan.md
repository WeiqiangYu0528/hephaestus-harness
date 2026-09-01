# Implementation Plan — MCP (`hephaestus-mcp`, the seam, the proxy pair, the pin store)

Executable by implementer subagents working test-first. **Seventeen tasks** in dependency order;
each is self-contained given the Global Constraints plus that task's own text, and each is
independently re-launchable from a partially-built tree. The tree compiles and
`cargo test --workspace` is green **after every task**, not only at the end.

Spec: **[docs/design/mcp.md](../design/mcp.md)** (2026-09-01) — **authoritative**. Its rulings are
decided; this plan sequences them and does not re-open them. Where implementing one surfaces a
contradiction with a sibling spec, it goes in
[Amendments this plan requires](#amendments-this-plan-requires) rather than being patched
silently.

Parent decision records: **docs/design.md 2.8, 3.6** (the two rows §9 amends), **1.7** (additions
earn their place), **2.5** (the orchestrator owns policy), **2.7** (cache-prefix stability),
**3.3** (the six-tool catalog), **4.1** (config precedence). Siblings, all merged and shipped:
[tools-crate.md](../design/tools-crate.md) §1, §2, §3, §5;
[core-crate.md](../design/core-crate.md) §6; [events-crate.md](../design/events-crate.md) §3, §4,
§8.2; [server-crate.md](../design/server-crate.md) §5, §6.4;
[gateway-crate.md](../design/gateway-crate.md) §1.2, §6.3, §6.7;
[sandbox-crate.md](../design/sandbox-crate.md) (the honesty doctrine);
[diffs.md](../design/diffs.md) §1, §3, §7 (the form).

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the **Extension protocol + MCP** row's
hypothesis is binding, is **narrowed** by mcp.md §9.2 before it is tested, and **Task 17 records
its measurement and the narrowing together**.

Form and closest content precedent: [diffs-plan.md](diffs-plan.md) (a new crate arriving with its
own boundary rows, a `SCHEMA_VERSION` bump, and a client slice) and
[gateway-crate-plan.md](gateway-crate-plan.md) (a new crate at a network edge, with a `0600` state
file and a permission-verified directory this plan reuses rather than reinvents).

---

## What this plan owns

The **MCP-client third** of `docs/experiments/README.md`'s "Extension protocol + MCP" row.

| Scope | Owner |
|---|---|
| **MCP client — stdio + HTTP, tools only** | **this plan, Tasks 1–17** |
| Hooks, and the extension API proper | unstarted; mcp.md §9.2 is its opening argument |
| Hephaestus *as* an MCP server | unstarted; mcp.md §13 Q9 |

**Not in scope, by ruling, and a task that seems to need one is a plan defect to raise rather
than a scope to reinterpret:**

- **No per-server tool advertisement.** mcp.md §2.2. `Preamble.tools` is six or eight, never
  more. A task that puts a remote schema in a `Preamble` has broken the spec's central ruling.
- **No SSE, no streamable-HTTP server push, no WebSocket.** mcp.md §3.1, §3.4.
- **No OAuth, no token store, no browser launch.** mcp.md §3.5.
- **No resources, prompts, roots, elicitation, logging, or sampling.** mcp.md §7. Sampling is a
  *refusal*, not a queue position.
- **No new protocol method, notification, capability, or `ErrorData` variant.** mcp.md §8.2.
- **No new external Rust dependency in the workspace.** mcp.md §1.3.
- **No `DB_SCHEMA_VERSION` change.** The pin store is a plain file.
- **No `Tool` trait change.** mcp.md §2.2(c). A task that believes it needs `-> &str` has found
  the spec's central argument to be wrong and must raise it, loudly, not implement around it.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**
Code comments cite these by number, as `core`'s, `gateway`'s and `vcs`'s do.

### Inherited — preconditions, not suggestions

1. **No async runtime.** No `tokio`, `async-std`, or `futures`, transitively included. Every MCP
   request is a blocking call; the stdio timeout is hand-rolled polling (`try_wait` + a bounded
   sleep). **`rmcp` is forbidden by name** (mcp.md §1.3), as is any crate that pulls a runtime.
2. **No `HashMap`/`HashSet` anywhere iteration order can reach an event, a serialized value, or a
   rendered string** (CLAUDE.md, Determinism). `Vec`/`BTreeMap`. This bites in three places: the
   server roster, `mcp_search`'s body, and the fingerprint's canonical bytes. A `grep`-shaped
   test asserts the crate contains neither, mirroring `gateway`'s and `vcs`'s.
3. **`EXTERNAL["mcp"] = {"serde", "serde_json", "ureq"}`, and nothing else ever.** Not `rmcp`,
   not `sha2`, not `jsonschema`, not `schemars`, not `tempfile`, not `wait-timeout`. mcp.md §1.3
   argues each; a task that believes it needs one has found a spec defect and must raise it.
4. **`ALLOWED["mcp"] = {"events"}`.** `mcp` may name `events` and no other `hephaestus-` crate.
   In particular it may **not** name `tools` — the `McpOperations` impl lives in `server`, which
   depends on both, exactly as `SandboxedExec` lives in `core` (tools-crate.md §5.3).
5. **`server` is the only internal consumer.** `ALLOWED["server"]` gains `"mcp"`; no other row
   changes. `core`, `tools`, `providers`, `sandbox`, `gateway`, `vcs`, `tui` and `cli` gain
   nothing. `cli` reaches the config surface through `server`'s re-export, exactly as
   `crates/cli/src/config.rs` already reaches `AgentConfig`.
6. **`SessionStore` stays the single writer.** No task opens a database connection, adds a table,
   or touches `DB_SCHEMA_VERSION`.
7. **`Server::handle` stays a pure `(state, frame) -> Vec<frames>` function.** The pool does IO on
   the dispatch thread, exactly as `SessionStore`'s SQLite calls and `vcs`'s `git` child already
   do — "pure" in server-crate.md's sense means no threads and no sockets *of its own*, not no
   syscalls. **A task that adds a thread here is a defect**, and a task that adds a background
   poller has built §3.4's deferred SSE channel by accident.
8. **The closed surface is untouched.** `SurfaceEvent::VARIANTS` stays 5. No task may add a
   surface variant, and `project()` continues to ignore every `JournalEvent`.
9. **Global Constraint 18 is not weakened.** Every MCP round trip happens inside a
   `Tool::execute` that `core::step` dispatched after `orchestrator::gate` returned `Proceed`.
   `crates/mcp` is reachable from no other path, and `crates/tools/src` never names
   `hephaestus_mcp` — both proven by test, not by review (Tasks 10, 16).
10. **Constants cite provenance.** `crates/mcp/src/constants.rs` carries every `pub const` with a
    `PROVENANCE:` comment and the `include_str!` self-reading test copied from
    `crates/core/src/config.rs` and `crates/vcs/src/config.rs`. "Seemed reasonable" is not
    provenance; `PROVENANCE: NONE — an invented bound, flagged as such` is.
11. **Lints.** `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` on the new crate. Edition
    2024, default `cargo fmt`.
12. **Test-first**, inline `#[cfg(test)] mod tests` unless the task says otherwise (end-to-end
    suites live in `crates/*/tests/`).
13. **Amend in the same commit.** When behaviour differs from what a spec says, the spec changes
    in that commit or the change does not land. Amendments this plan already knows it needs are
    listed at the bottom; a new one is raised, not absorbed.

### Specific to this plan

14. **`PROTOCOL_VERSION` bumps by exactly one, once, in Task 13** (12 → 13), and is never bumped
    ahead of a change. **One bump, not two** — mcp.md §8 predicts it, because no method,
    notification, capability or error variant is added.
15. **`SCHEMA_VERSION` 3 → 4 happens exactly once, in Task 13**, with its own comment line in
    events-crate.md §8.2's style. Every task before 13 leaves it alone; every task after must not
    touch it.
16. **Honesty states are values, never errors.** No function in `crates/mcp` returns
    `Result<_, ServerIsDead>`. `McpStatus` is the return channel for absence, misconfiguration,
    unreachability, timeout, protocol failure and non-approval (mcp.md §5.2 —
    `sandbox::confine`'s exact shape). A task that adds a `?` where an `McpStatus` belongs has
    broken the doctrine.
17. **No exhaustive match gets a `_` arm** — on `McpStatus`, `McpStage`, `McpApproval`,
    `Transport`, `JournalEvent`, `Capability`, `ErrorData`, `Response`, or `Request`. Adding a
    variant must be a compile error.
18. **`crates/mcp` holds no policy and no pin store.** mcp.md §6.6: `McpStatus::NotApproved` is a
    state the crate *reports*, never a call it *declines*. A task that adds a refusal path there
    has built the "second, weaker check" tools-crate.md §1 exists to prevent, and must raise it.
19. **Credential values never enter a fingerprint, a pin record, a log line, a rendered string, or
    a `Debug` impl.** Variable *names* may; values may not (mcp.md §6.3). `ServerSpec`'s `Debug`
    is hand-written and redacted, on `gateway`'s `Secret` precedent.
20. **A configured MCP server is untrusted third-party code.** Its child gets a scrubbed
    environment (mcp.md §3.2), its stderr is diagnostic and never model-visible, and its output
    reaches a review surface — so the web client's sanitizer applies exactly as it does to diff
    text (web-client.md §7.3), and `dangerouslySetInnerHTML` stays banned.
21. **Neither proxy tool is speculation-safe.** `mcp_search` looks read-only and spawns a
    process. A task that adds either to `core::step`'s speculative set (`read`, `grep`, `glob`)
    has broken CLAUDE.md's speculation-safety rule.
22. **The web client's total records and partition are part of the deliverable, not follow-up.**
    A task that lands a Rust variant and leaves `npm --prefix web run check` red has not
    finished. `scripts/check_boundaries.py` and `npm --prefix web run check` are gates.
23. **The fixture MCP server is required by the test suite and must fail loudly when absent** —
    never skip silently. Same inversion of the live-provider precedent diffs-plan.md Constraint
    21 made for `git`.
24. **The catalog has exactly one read site: `AgentIngredients::catalog()`.** This is
    [subagents.md](../design/subagents.md) §8.4(a)'s seam repair and §12.1's stated precondition,
    adopted by mcp.md §10. A task that reads `hephaestus_tools::catalog_with` anywhere the
    `Preamble` or the `Agent` is built — other than inside that one method's implementation — has
    reintroduced the latent drift both specs exist to close, and the Preamble-tools-equal-Agent-tools
    test (Task 11) is what catches it. Whichever of the two specs lands the method first owns it;
    the second extends it.
25. **`Policy` stays `Box<dyn Policy>`-shaped and wrappable.** subagents.md §12.1 contract 2
    depends on it: its `NoAsk(Box<dyn Policy>)` decorator wraps whatever this plan leaves behind.
    `AllowlistPolicy` holds its `Arc<dyn McpApprovals>` as a **private field** and is still handed
    out as a `Box<dyn Policy>`; a task that changes that shape has broken a sibling.

---

# Part I — the `mcp` crate (no seam, no wire change, nothing depends on it)

Tasks 1–7 add a crate nothing depends on yet. `cargo test --workspace` stays green throughout and
no client, wire type, or constant moves — the same deliberate sequencing diffs-plan.md used, for
the same reason: the least reversible part (a `SCHEMA_VERSION` bump) does not begin until the
subsystem underneath it is proven against a real server.

## Task 1: `crates/mcp` scaffold, the boundary rows, and the fixture server

**Files:** `crates/mcp/Cargo.toml`, `crates/mcp/src/lib.rs`,
`crates/mcp/examples/fixture_server.rs`, `Cargo.toml` (workspace members),
`scripts/check_boundaries.py`.

Create the crate with `serde`, `serde_json`, `ureq` and `hephaestus-events`.
`scripts/check_boundaries.py` gains `ALLOWED["mcp"] = {"events"}` and
`EXTERNAL["mcp"] = {"serde", "serde_json", "ureq"}`, each with a comment in the map's own style:
the `ALLOWED` comment names mcp.md §1.1 and states **why this row is not `set()` like `vcs`'s**
(three consumer crates, `approver.rs`'s anti-duplication argument); the `EXTERNAL` comment names
`ureq`'s existing `providers` row as the reason it is not a new tree, and names `rmcp` as
refused with the no-async reason. `ALLOWED["server"]` does **not** gain `"mcp"` yet — that is
Task 11.

**`examples/fixture_server.rs` lands here, first, deliberately.** It is a real, dependency-free
stdio MCP server: reads NDJSON JSON-RPC on stdin, answers `initialize`, `tools/list`,
`tools/call`, and `notifications/initialized`, exposing two trivial tools (`echo`, `add`). Its
misbehaviours are argv-selected and each exists to prove one `McpStatus` variant or one hazard:
`--hang`, `--die-mid-handshake`, `--garbage`, `--huge-list` (a `tools/list` larger than a pipe
buffer), `--mutate-schema` (a different `inputSchema` on the second `tools/list`), `--chatty`
(continuous stderr). Writing it first means every later task has something real to test against
and nobody is tempted to mock a transport.

**Tests first:** the fixture answers a hand-written `initialize` line piped through
`std::process::Command` and returns valid JSON-RPC; each misbehaviour flag changes exactly the
behaviour it names.

**Done:** `python3 scripts/check_boundaries.py` passes; `cargo test --workspace` green;
`cargo tree -p hephaestus-mcp -e normal` shows `ureq` and `events` and no runtime crate
(`grep -c tokio` is 0).

## Task 2: `events` — the shared vocabulary, ahead of its consumers

**Files:** `crates/events/src/mcp.rs` (new), `crates/events/src/lib.rs`.

`McpStatus` (nine variants, mcp.md §5.2), `McpStage` (four), `McpToolDigest`, and
`McpFingerprint` — a `#[serde(transparent)]` newtype over `String`,
`#[ts(type = "string & { readonly __brand: \"McpFingerprint\" }")]`, opaque exactly as `BlobHash`
and `ObjectId` are, with a doc comment saying `events` never computes one and never resolves one.

**No `JournalEvent` variant yet, and no version bump yet.** Adding types that nothing serializes
into an event body is not an event-vocabulary change; Task 13 is where the variant and both
bumps land, together, in one commit (Constraints 14, 15). Stated because it looks like the bump
belongs here.

**Tests first:** every `McpStatus` variant serde-round-trips; `McpFingerprint` is transparent in
both directions; the `TS::decl()` smoke test shows a branded `string`, not a bare one (the
landmine `EXTERNAL["events"]`'s own comment describes); `SCHEMA_VERSION` is still **3** and
`JournalEvent::VARIANTS` is still **30**, asserted so a task that bumps early fails here.

**Done:** `cargo test --workspace` green; `git diff --stat crates/events` shows one new file and
two touched lines in `lib.rs`.

## Task 3: `config.rs` — `.mcp.json`, the three scopes, interpolation

**Files:** `crates/mcp/src/config.rs`.

mcp.md §4. `ServerSpec` (with a **hand-written redacted `Debug`**, Constraint 19), `Transport`
(`Stdio { command, args, env } | Http { url, headers }`), and
`load(cwd, state_dir, flag) -> Config` where `Config` carries a
`BTreeMap<String, Result<ServerSpec, McpStatus>>` — a per-server failure is a value beside its
name, never a lost entry (§4.4's "an unset variable fails only its own server").

Scopes resolved low → high: `$HEPH_STATE_DIR/mcp.json` → `<cwd>/.mcp.json` → the `--mcp-config`
path. A same-named server in a higher scope **replaces the lower one whole** — never field-merged,
and the reason (§4.2: a merged definition is a fingerprint nobody reviewed) is a code comment.

Transport inference from shape, with `"type"` accepted and **checked for agreement** rather than
obeyed. `${VAR}` / `${VAR:-default}` expansion in `command`, `args`, `env` values, `url`, and
`headers` values, resolved through an **injected** `&dyn Fn(&str) -> Option<String>` — the same
injectable-env pattern `core::discover` and `cli::config::load_with_env` already use, so the
ladder is testable without mutating process env.

**Tests first:** a real claude-code `.mcp.json` (checked in as a fixture, verbatim from its own
documented shape) loads with no edit; scope precedence including whole-replacement of a
same-named server; `command` + `url` together disables **that server alone** and the file still
loads; neither disables that server alone; `"type": "stdio"` beside a `url` is reported as a
contradiction naming both; `${VAR:-default}` supplies the default; an unset `${VAR}` yields
`Disabled { reason }` naming the variable and every other server still loads; a `${VAR}` in a
header value never appears in `ServerSpec`'s `Debug` output (Constraint 19, asserted on the
formatted string).

**Done:** no `HashMap` in the module; the redaction test is present and would fail if `Debug`
were derived.

## Task 4: `jsonrpc.rs` — the envelope, shared by both transports

**Files:** `crates/mcp/src/jsonrpc.rs`.

One JSON-RPC 2.0 message per line, UTF-8 — **the same envelope shape `server::transport` already
implements** (server-crate.md §5), which is mcp.md §9.1's confirmed claim and is worth a code
comment saying so. Request id minting (monotonic `u64` per connection), response correlation,
and the typed MCP payloads this build sends and receives: `InitializeParams`/`InitializeResult`
(protocol version, client info, an empty `capabilities` object — **no** `sampling`, **no**
`roots`, **no** `elicitation`, per mcp.md §7), `ToolsListResult { tools: Vec<WireTool> }`,
`CallToolParams`, `CallToolResult { content, is_error }`.

`WireTool.input_schema` is a `serde_json::Value`, **stored and re-serialized, never rewritten**
(mcp.md §2.6). A code comment states the three things this crate deliberately does not do to it:
inject `additionalProperties: false`, invent a description, repair `required`.

Server→client *requests* (as opposed to responses) are classified, not handled: an inbound
message carrying a `method` and an `id` is answered with JSON-RPC `-32601` and recorded — it is
what an elicitation or a sampling attempt looks like, and answering it honestly is better than
hanging. Notifications from the server are ignored (mcp.md §7's logging row).

**Tests first:** a `tools/list` response round-trips including a tool whose `inputSchema` has no
`additionalProperties` and no `required` — and comes back byte-identical apart from key order
(the §2.6 property); an out-of-order response is matched to its request by id; a response with an
unknown id is a `ProtocolError`, not a panic; an inbound server request is answered `-32601`; a
`CallToolResult { is_error: true }` decodes with its message intact.

**Done:** `grep -c 'additionalProperties' crates/mcp/src` is 0 outside comments and tests.

## Task 5: `stdio.rs` — the child, the pipes, the timeout

**Files:** `crates/mcp/src/stdio.rs`.

The one place `std::process::Command` appears in this crate. Spawn with the **scrubbed
environment** of mcp.md §3.2 — `env_clear()`, then exactly the spec's `env` table, plus `PATH`,
`HOME`, `LC_ALL=C`, `TZ=UTC` — and a code comment saying why inheriting is refused (a configured
server is third-party code and the daemon's environment holds provider API keys).

**Reads must not deadlock.** `crates/vcs/src/git.rs` already solved this for a child writing to
both pipes; copy the mechanism and copy its test. State which mechanism in a comment.
The timeout is `try_wait` in a bounded loop, killing **and reaping** the child on expiry — a
leaked zombie is a defect. stderr is captured into a ring bounded by `MAX_STDERR_BYTES` and is
never returned as content (Constraint 20).

`Drop` closes stdin, waits briefly, then kills. A daemon that exits leaves no orphan.

**Tests first, against Task 1's fixture:** a full `initialize` + `tools/list` + `tools/call`
against `fixture_server`; `--huge-list` (output larger than a pipe buffer on both pipes) is
captured whole and does not hang — **the deadlock test, and the point of this task**; `--hang`
yields `Timeout { stage }` and `try_wait` afterwards shows no zombie; `--die-mid-handshake`
yields `HandshakeFailed`; `--garbage` yields `ProtocolError`; a nonexistent `command` yields
`Unreachable` and never panics; `--chatty`'s stderr appears in a `detail` and **never** in a call
result body; the child's environment is exactly what §3.2 lists, asserted by a fixture mode that
echoes its own environment back as a tool result.

**Done:** `grep -c 'Command::new' crates/mcp/src` is 1; no `unwrap` on a child handle.

## Task 6: `http.rs` — `ureq` POST, and the SSE refusal

**Files:** `crates/mcp/src/http.rs`.

One blocking `ureq` POST per JSON-RPC request. `Content-Type: application/json`, `Accept:
application/json` — **`text/event-stream` is deliberately not in `Accept`**, and the reason
(mcp.md §3.3: a server that can answer either way answers the way this client can read) is a code
comment, because its absence looks like an oversight.

mcp.md §3.3's classification table, exhaustively: non-2xx → `ProtocolError` with status and a
bounded body excerpt; `text/event-stream` → **`UnsupportedTransport`**, §3.4's tripwire, with a
comment naming the trigger that would build it; any other content type → `ProtocolError` naming
the type; connect/read failure → `Unreachable`. Configured headers ride every request and their
values never reach a `detail` string (Constraint 19).

**Tests first:** against a fixture HTTP endpoint (a `std::net::TcpListener` in the test, no new
dependency): a 200 JSON response decodes; a 401 yields `ProtocolError` carrying the status; a 200
`text/event-stream` yields **`UnsupportedTransport`**; a 200 `text/html` yields `ProtocolError`
naming the type; a refused connection yields `Unreachable`; a configured
`Authorization: Bearer secret` header is sent, and the literal `secret` appears in no returned
`detail` on any of the failure paths (Constraint 19, asserted across every branch).

**Done:** `grep -c 'event-stream' crates/mcp/src` finds it only in the classification arm and its
comment.

## Task 7: `pool.rs`, `fingerprint.rs`, `constants.rs`

**Files:** `crates/mcp/src/pool.rs`, `crates/mcp/src/fingerprint.rs`,
`crates/mcp/src/constants.rs`, and the call sites in Tasks 3–6 that held inline consts.

`Pool` — lazy per-server connect (mcp.md §5.1), a `BTreeMap<String, Connection>`, one attempt per
call with no retry ladder (§5.4, and a comment naming dsh's 500 ms→30 s/10-attempt shape as what
to copy when a real server flaps), `Drop` shutdown. `Pool::roster(filter) -> Roster` and
`Pool::call(server, tool, args, timeout) -> CallResult`, both **total**: every failure is an
`McpStatus` (Constraint 16).

`fingerprint.rs` — the canonical byte string for a **server** definition and for a **tool**
definition (mcp.md §6.3's two tables), built from sorted components with an unambiguous
separator, containing **variable names and never values** (Constraint 19). This module **does not
hash**: it returns `Vec<u8>`, and `server` hashes it with the `sha2` it already has (mcp.md §1.3).

`constants.rs` — `MCP_HANDSHAKE_TIMEOUT`, `MCP_CALL_TIMEOUT`, `MAX_SEARCH_RESULTS`,
`MAX_TOOL_SCHEMA_BYTES`, `MAX_MANIFEST_TOOLS`, `MAX_STDERR_BYTES`, each with the `PROVENANCE:`
comment mcp.md §2.6 gives, verbatim — including the four that read
`PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up`, with §13 Q6 named
as the measurement that replaces them. Port
`crates/core/src/config.rs`'s `every_constant_has_a_provenance_comment` wholesale, `include_str!`
mechanism included.

**Tests first:** the pool spawns nothing until the first `roster`/`call`; a second `roster` does
not respawn; `Drop` leaves no child (asserted by pid); a dead server's entry is present in the
roster with its status and the healthy ones still answer; the canonical bytes are **byte-stable
across two builds of the same spec** and **differ** when a schema, a description, an arg, or the
*name* of an env var changes — and are **identical** when only an env var's *value* changes (the
Constraint 19 property, as a test); the provenance test is green and would fail on a constant
added without a comment (prove it by a scratch edit, watch it fail, revert — record the
observation in the completion note, do not commit the failing state).

**Done:** `cargo test --workspace` green; `cargo tree -p hephaestus-mcp` unchanged from Task 1.

---

# Part II — the seam and the two tools (`tools` + `core`, no wire change)

## Task 8: `tools` — the `McpOperations` seam

**Files:** `crates/tools/src/ops.rs` (or a new `crates/tools/src/mcp.rs`),
`crates/tools/src/tool.rs`, `crates/tools/src/lib.rs`.

mcp.md §2.5. `McpOperations` — `roster(filter) -> Roster`, `call(server, tool, args, timeout) ->
CallOutcome`, both `&self`, both total. `Roster`/`ServerEntry`/`ToolEntry`/`CallOutcome` are
`tools` types carrying `events::McpStatus` (Task 2) — no third declaration (mcp.md §1.1).

`ToolContext` gains `pub mcp: &'a dyn McpOperations`. `NoMcpServers` is the shipped default:
`roster` reports `McpStatus::NotConfigured`, `call` reports it too. **Every existing
`ToolContext` construction site in the workspace gains one field pointing at it** — the tree
compiles and every existing test behaves byte-identically, which is the property that makes this
task safe to land alone.

**`tools` gains no dependency and no external crate.** `ALLOWED["tools"]` and
`EXTERNAL["tools"]` are unchanged, and a task that edits either has broken Constraint 4.

**Tests first:** `NoMcpServers` is total on both methods and allocates no process; a fake
`McpOperations` recording its calls is added to `crates/tools/src/testutil.rs` beside the
existing fakes; `grep -rn 'hephaestus_mcp' crates/tools/src` finds nothing (Constraint 9, as a
test, not a review note).

**Done:** `cargo test --workspace` green with zero behavioural test changes;
`python3 scripts/check_boundaries.py` green.

## Task 9: `tools` — `mcp_search`, `mcp_call`, and `catalog_with`

**Files:** `crates/tools/src/tools/mcp_search.rs`, `crates/tools/src/tools/mcp_call.rs`,
`crates/tools/src/catalog.rs`.

The two tools, authored exactly like the other six: `schema::object` input schemas (so
`additionalProperties: false`, non-empty descriptions and `required ⊆ properties` hold for them
by the *existing* crate-wide tests), private `#[serde(deny_unknown_fields)] struct Args`,
`prompt_snippet`, `render_call`, `render_result`. **All three `&'static str` accessors return
literals** — that is mcp.md §2.2(c)'s whole argument, and a task that reaches for `Box::leak`,
a `OnceLock`, or a trait change has contradicted the spec's central ruling and must raise it.

`mcp_search`'s body: up to `MAX_SEARCH_RESULTS` ranked matches, each `server · tool · description`
plus the re-serialized `inputSchema`, then **always** a footer naming **every** configured server
and its status (mcp.md §5.3's table, one line per row). A schema over `MAX_TOOL_SCHEMA_BYTES` is
replaced by an honest byte-count line, **never truncated JSON**.

`mcp_call`: `is_error: true` becomes `ToolFailure::failed` carrying the server's message verbatim
(tools-crate.md §8's "the tool ran and could not do the job"); a transport `McpStatus` becomes
`ToolFailure::failed` carrying the status's own `detail`; **no cap on the success body** — design.md
3.4, `core::eviction` handles an oversized result exactly as it handles an oversized `bash`.

`catalog()` **keeps returning exactly the six.** `catalog_with(features: CatalogFeatures)` appends
`mcp_search` then `mcp_call` **after `glob`**, and its declaration order is the single fixed list
Amendment 1 reserves for every conditional tool — `mcp_search`, `mcp_call`, then `task`
(subagents.md §12.1's slot, left open here, not filled).

**These tools may reach a `Preamble` through exactly one site**, and it is not this function
directly: `AgentIngredients::catalog()` (subagents.md §8.4(a)). Task 11 wires it; this task must
not add a second read site, and Constraint 24 makes that a rule rather than a note.

**Tests first:** the two schemas pass every existing crate-wide invariant test with no new
exemption; `catalog()` is byte-identical to before (the six-tool golden snapshot is
**unchanged**, and that is the assertion); `catalog_with` yields eight in the fixed order and gets
its own golden; `mcp_search` over a fake roster renders one footer line per §5.3 row, including
for servers that matched nothing; an over-budget schema renders the byte-count line and the output
contains no unbalanced brace; `mcp_call` maps `is_error` to `Failed` and a healthy result to `Ok`;
`render_call`/`render_result` do not panic on malformed args (tools-crate.md §2's purity rule).

**Done:** `Preamble.tools` for a `catalog()` session is byte-identical to the pre-change golden —
proven, not assumed.

## Task 10: `core` — the policy, the setter, and `Policy::remember`

**Files:** `crates/core/src/policy.rs`, `crates/core/src/orchestrator.rs`,
`crates/core/src/turn.rs`, `crates/core/src/mcp_approvals.rs` (new).

`mcp_approvals.rs`: the `McpApprovals` trait and `McpApproval` enum (mcp.md §6.2). `core` gains
**no dependency** — the trait is `core`'s, `server` implements it (Task 11).

`policy.rs`: `MCP_SEARCH_TOOL_NAME` and `MCP_CALL_TOOL_NAME` beside `BASH_TOOL_NAME`.
`AllowlistPolicy` gains an `Option<Arc<dyn McpApprovals>>`; `decide` implements mcp.md §6.2's
table exhaustively, and **`McpApproval::Unknown` maps to `Ask`, never `Allow`** — fail-closed, and
a test asserts it by name. An `AllowlistPolicy` with `None` (every existing construction site)
answers `Ask` for both names, which is the correct default for a build with no approvals wired.

`orchestrator.rs`: `Policy::remember(&self, call, cwd)` — a **defaulted no-op** trait method — is
called on the `AllowAlways` arm, and the comment that currently reads "*there is no rule store to
write one into*" is replaced with one naming mcp.md §6.5 and the argument that `remember` cannot
manufacture a decision (it runs after `Proceed` and returns `()`).

`turn.rs`: `Agent::set_mcp(&mut self, mcp: &'a dyn McpOperations)`, **a setter and not a seventh
`Agent::new` parameter**, with `set_controls`'s own recorded reason quoted. `Agent`'s
`ToolContext` construction passes it, defaulting to `&NoMcpServers`.

**Tests first:** `decide` returns `Ask` for `mcp_call` with no approvals wired; `Allow` for a
`Pinned` fake; `Ask` for `Unpinned`; **`Ask` for `Unknown`** (the fail-closed test, named);
`bash`'s existing decisions are byte-identical (the full existing policy suite passes untouched);
`gate` calls `remember` exactly once on `AllowAlways` and **never** on `AllowOnce`, `Deny`,
`TimedOut` or `Cancelled`; a `Policy` that does not override `remember` compiles and the whole
existing gate suite is unchanged; an `Agent` with no `set_mcp` behaves byte-identically to
before.

**Done:** `git diff --stat crates/core` shows `orchestrator.rs` changed by fewer than ten lines,
and the completion note quotes the diff of `gate` itself — this is the one function in the
workspace whose every changed line is worth reading aloud.

---

# Part III — the daemon wiring (still no wire change)

## Task 11: `server` — the pool, the adapter, and the pin store

**Files:** `crates/server/Cargo.toml`, `crates/server/src/mcp_ops.rs` (new),
`crates/server/src/mcp_pins.rs` (new), `crates/server/src/dispatch.rs`,
`crates/server/src/lib.rs`, `scripts/check_boundaries.py`.

`check_boundaries.py`: `ALLOWED["server"]` gains `"mcp"` with a comment in the map's style naming
mcp.md §1.1 and stating that `server` is the **caller and lifetime owner** while `mcp` owns the
protocol — the `vcs` row's own caller/owner phrasing, reused.

`mcp_ops.rs` — the `impl McpOperations` over `Arc<mcp::Pool>`. This is the crate's
`sandboxed.rs`: the only place `hephaestus_mcp`'s types become `hephaestus_tools`' types, and it
holds the exhaustive two-way mapping with **no `_` arm**, so a variant added on either side is a
compile error.

`mcp_pins.rs` — `$HEPH_STATE_DIR/mcp-approvals.json`, mode `0600`, `create_new(true)`.
**Reuses `gateway`'s directory verification rather than reimplementing it** (symlink refused,
non-directory refused, group/other bits refused, foreign owner refused —
`crates/gateway/src/registry.rs`, gateway-crate.md §6.7); if that machinery is not reachable from
`server`, **raise it** rather than copying the checks by hand, because two copies of a permission
check is how one of them rots. Records are a `BTreeMap<McpFingerprint, PinRecord>`; timestamps
come from the injected `Clock`, never `SystemTime::now()`. This module implements
`core::McpApprovals` and computes fingerprints by hashing `mcp::fingerprint`'s canonical bytes
with the existing `sha2` (mcp.md §1.3).

`dispatch.rs`: `LiveIngredients` holds the `Arc<Pool>` and the pin store — the same lifetime as
the store and the subscriptions, so a daemon runs at most one child per configured server across
every session (mcp.md §5.1). `handle_submit_turn` calls `Agent::set_mcp` beside its existing
`set_controls`.

**`AgentIngredients::catalog()` is the one read site** (Constraint 24, subagents.md §8.4(a)): a
defaulted trait method returning `hephaestus_core::catalog()`, overridden by `LiveIngredients` to
return `catalog_with` when servers are configured, and called by `finish_create_session` **instead
of** the free function it calls today. `build()` returns the same list through the same path.
**If subagents-plan.md has already landed this method, extend it rather than redeclaring it, and
say so in the completion note; if it has not, this task owns it and subagents extends it.** Either
way the method exists once.

`server` re-exports `mcp`'s config surface (`ServerSpec`, `load`) so `cli` never names the crate
(Constraint 5).

**Tests first:** **the `Preamble`'s tool snapshot names exactly the tools the `Agent` is built
with** — subagents.md §8.4(a)'s test, run here too because Constraint 24 is the thing it proves,
and it fails today for a config-gated tool read at two sites; a `LiveIngredients` with no
`.mcp.json` builds a six-tool catalog and a
`Preamble` byte-identical to the pre-change golden; with servers configured it builds eight; the
pin file is created `0600` and a pre-existing looser-mode file is **refused**, not fixed; a
symlinked state directory is refused; a pin written by `remember` is readable by a second
`McpApprovals::status` call; the two-way `McpStatus` mapping is exhaustive in both directions;
`Server::handle` still returns `Vec<ServerMessage>` and spawns no thread (Constraint 7).

**Done:** `python3 scripts/check_boundaries.py` green; `crates/core/`, `crates/tools/` and
`crates/gateway/` changed by zero lines in this task.

## Task 12: `cli` — loading the config, and saying what it found

**Files:** `crates/cli/src/config.rs`, `crates/cli/src/main.rs`.

`--mcp-config PATH`, parsed with the same bare-argv shape as `--config` and `--db`
(`crates/cli/src/main.rs`'s own `config_path`, copied). The three scopes are resolved through
`server`'s re-export; **`cli` never names `hephaestus_mcp`** (Constraint 5).

Startup lines to stderr, before any terminal takes over the screen, in the shape the
`discovered:` lines already use: one line per configured server naming its transport and, for a
disabled one, its reason. A `.mcp.json` that exists but fails to parse **stops hard**, exactly as
a broken `./hephaestus.toml` does — `crates/cli/src/config.rs`'s own recorded reason ("the same
class of mistake as a bad `--config`") applies unchanged.

One thing this task must **not** do: silently ignore `--mcp-config` when attaching to an
already-running daemon. That is gateway-crate.md §16 Q12's existing recorded gap for `--config`,
and this task **widens it** — so it prints a warning naming the gap rather than pretending, and
Amendment 4 records the widening.

**Tests first:** `--mcp-config` parses like `--config`; a broken `.mcp.json` stops hard with a
message naming the file; a missing one at every scope is silent and yields no servers; the
startup lines name a disabled server and its reason; attaching to a running daemon with
`--mcp-config` warns.

**Done:** `cargo test --workspace` green; `python3 scripts/check_boundaries.py` green with
`ALLOWED["cli"]` **unchanged**.

---

# Part IV — the event and the wire (`SCHEMA_VERSION` 3 → 4, `PROTOCOL_VERSION` 12 → 13)

## Task 13: `events` + `protocol` — `McpServerObserved` and the two bumps

**Files:** `crates/events/src/journal.rs`, `crates/events/src/lib.rs`,
`crates/protocol/src/lib.rs`.

**This is the expensive task and the one that invalidates local sessions. Land it in one commit.**

`JournalEvent::McpServerObserved { server, status, observed, pinned, tools }` exactly as mcp.md §8
writes it. `JournalEvent::VARIANTS` 30 → 31; `NAMES` gains `"mcp_server_observed"` in declaration
order. `tools` is bounded by `MAX_MANIFEST_TOOLS` and carries **digests, not schemas** — a task
that puts an `input_schema` in an event body has broken mcp.md §2.7.

`SCHEMA_VERSION` 3 → 4 with its own comment line in events-crate.md §8.2's style.
`PROTOCOL_VERSION` 12 → 13, **once** (Constraint 14).

**`Request::METHODS` stays 21. `Notification::METHODS` stays 3. `Capability` stays 11 arms.
`ErrorData::VARIANTS` stays 15.** A task that adds any of them has contradicted mcp.md §8.2 and
must raise it.

**Tests first:** the census constants match the enum by count and by name; serde round-trips the
new body including every `McpStatus` variant, a `pinned: None`, and a `pinned != observed`;
`project()` ignores `McpServerObserved` (assert a `ModelContext` over a log containing one is
identical to one built without it — the §8.1 claim, as a test); `SurfaceEvent::VARIANTS == 5` and
`surface_set_is_closed` unchanged; the four "stays at" constants asserted by value; `EventLog::append`
accepts the new body with no new `AppendError` arm.

**Done:** `cargo test --workspace` green; both version comments name mcp.md §8; a pre-existing
local `hephaestus.db` now refuses `session/resume` with `-32002`, and that is the expected,
documented cost.

## Task 14: `server` — append the event; `ts-rs` regeneration and the census

**Files:** `crates/server/src/mcp_ops.rs`, `crates/server/src/dispatch.rs`,
`web/src/wire/generated/**` (regenerated), `web/src/wire/kinds.ts`, `crates/protocol/tests/`.

Append one `McpServerObserved` per `(session, server)` the **first time a session touches it**,
and **again** whenever the observed fingerprint differs from the pinned one (mcp.md §6.3's re-ask
evidence). Via the existing `notify_subscribers` path, not through `StoreSink`.

Run the ts-rs generator. The drift test is **red** — it has been since Task 13 — and this is where
it goes green. `kinds.ts`'s runtime census gains `mcp_server_observed`.

**Tests first:** a session that calls `mcp_search` against two configured servers appends exactly
two events, one per server; a second `mcp_search` in the same session appends **none**; mutating
the fixture's schema (`--mutate-schema`) and calling again appends one whose
`pinned != observed`; the drift test passes; `kinds.ts`'s counts match the Rust census constants;
the generated `McpFingerprint` is a branded `string`, not a bare one.

**Done:** `cargo test --workspace` green; `npm --prefix web run check` is red only on the total
record Task 15 fills in, and the completion note says which.

## Task 15: `web/` — the total record, the projection, the row

**Files:** `web/src/projection/chat.ts`, `web/src/ui/Transcript.tsx`, plus whatever total records
`tsc` names.

The `JournalEvent` total record gains an `mcp_server_observed` key. It projects into one
`ChatItem` rendering the server name and its status sentence — mcp.md §5.3's table, one line per
row — and, when `pinned` is `Some` and differs from `observed`, one additional line saying the
server's definition changed since it was approved. The projection stays pure: no React, no IO,
no `fetch`.

`methods.ts`'s partition, the `Response` record and the `ErrorData` record are **untouched**; a
task that edits one has contradicted mcp.md §8.2.

Constraint 20: server-supplied text (`detail`, `server_name`, `server_version`, tool names)
reaches a review surface, so the existing sanitizer applies and `dangerouslySetInnerHTML` stays
banned.

**Tests first (layer 1, no DOM):** the projection maps every `McpStatus` variant to a distinct
rendered state; a `pinned != observed` event renders the definition-changed line and a
`pinned == observed` one does not; the sanitizer fires on a `detail` carrying U+202E.

**Done:** `npm --prefix web run check` green; `python3 scripts/check_boundaries.py` green;
`git diff --stat crates/tui crates/cli` shows **zero lines** — the mcp.md §8.3 prediction, made
with knowledge of why diffs.md's equivalent was falsified, and recorded either way.

---

# Part V — proof and closure

## Task 16: end-to-end, and the gate proved adversarially

**Files:** `crates/server/tests/mcp.rs` (new), `crates/gateway/examples/scripted_daemon.rs`,
`web/tests/e2e/mcp.spec.ts`.

mcp.md §11's layers 2 and 3, plus the one test that is not about MCP.

Layer 2, a real `Server` over real pipes against Task 1's fixture: the approval fires as `Ask`;
`AllowAlways` writes a pin and the *next* call is `Allow` with no `ApprovalRequested`;
`--mutate-schema` produces a fresh `ApprovalRequested` **and** an `McpServerObserved` with
`pinned != observed`; a session with no `.mcp.json` produces a **six**-tool `Preamble`
byte-identical to the pre-change golden; a session with three configured servers produces
**eight** whatever they expose (§0.1's measurement 4); a configured-but-dead server produces
`mcp_search` output naming it and its reason, and the turn completes normally.

**Layer 3, the gate, adversarially, and it must not be dropped:** a scripted provider issues an
`mcp_call` against a `Policy` that returns `Deny`. Assert a `Synthetic` `ToolResult` **and that
the fixture server process was never spawned** — observed on the process table, not inferred from
a call graph. That is Global Constraint 18 as an observation about the world.

`scripted_daemon` gains a mode that writes a `.mcp.json` pointing at the fixture, so the
Playwright flow is: submit → `mcp_search` tool card → approval modal naming the **server
definition** → allow → result → `mcp_call` card → approval modal naming the **call** → allow →
real result on screen. Plus the dead-server case: its status sentence renders and the turn
completes. **`scripted_daemon` is an example, not shipped code**, and stays inside `gateway`'s
existing `DEV_ALLOWED` row — no boundary edit.

**Tests first:** the flows above; the `PORTED`/`NOT_PORTED` `Exclude` proof still compiles;
`crates/tui/tests/web_parity.rs` unchanged.

**Done:** `npm --prefix web run e2e` green; the never-spawned assertion is present and would fail
if the seam were reachable without the gate.

## Task 17: documentation closure, the amendments, and the experiment record

**Files:** `docs/design.md`, `docs/design/mcp.md`, `docs/design/tools-crate.md`,
`docs/design/core-crate.md`, `docs/design/server-crate.md`, `docs/design/gateway-crate.md`,
`CLAUDE.md`, `AGENTS.md`, `docs/experiments/README.md`, `docs/plans/mcp-plan.md`.

Apply every amendment below. Then write the experiment result block in the form the existing
blocks use, answering §0.1's measurement honestly — including any count that came out higher than
predicted, named as a falsified sub-prediction rather than smoothed over. The precedent is
diffs-plan.md Task 14's own `crates/tui` finding, recorded rather than absorbed.

The measurements this task must actually run and record, not assert:

- `git diff --stat` proving `crates/providers/`, `crates/sandbox/`, `crates/vcs/`,
  `crates/gateway/` (non-example), `crates/tui/` and `crates/cli/render.rs` changed by **zero
  lines**. The `tui`/`cli` half is the prediction diffs.md got wrong; getting it right this time
  is a claim about *why* it was wrong, and getting it wrong again is a finding about those files.
- `Request::METHODS.len()` still 21; `Notification::METHODS.len()` still 3; `Capability`'s arm
  count still 11; `ErrorData::VARIANTS` still 15; `SurfaceEvent::VARIANTS` still 5.
- `cargo tree -p hephaestus-mcp -e normal`, and `grep -c tokio` over it — zero.
- The workspace's total external dependency set before and after — predicted **identical**.
- The final `PROTOCOL_VERSION` (predicted 13), `SCHEMA_VERSION` (predicted 4), and
  `DB_SCHEMA_VERSION` (predicted unchanged at 2).
- The two `Preamble.tools` goldens, side by side: six and eight, and the six byte-identical to
  the pre-change one.
- Which of mcp.md §13's ten open questions are closed, and which are not. Q6 in particular cannot
  be closed without real servers over real use, and saying so is the answer.

**Done:** every citation in every amended section resolves; no spec section depends on an unruled
decision; mcp.md §0.1's prediction is answered item by item.

---

## After Task 17

- **Hooks and the extension API proper** are the unstarted two-thirds of design.md 2.8, and
  mcp.md §9.2 is their opening argument rather than a blank page.
- **mcp.md §13 Q6's measurement** is owed and is not this plan's to deliver: it needs real
  servers over ordinary use, not a fixture.
- **Q7 (a subagent's MCP access)** is jointly owned with subagents.md and cannot be answered by
  either spec alone.
- **§3.4's SSE trigger is now countable** rather than anecdotal, because `UnsupportedTransport` is
  a logged value.

---

## Amendments this plan requires

Each names a section and its replacement or addition. None is applied by an early task; **Task 17
applies them**, and any task that trips over one must cite it rather than working around it.

**Cross-checked against the sibling specs.** Amendments 5–7 are shared-file decisions the
concurrent capability specs also want (mcp.md §10); Amendment 4 is a gap this plan **widens**
rather than one it found.

### Amendment 1 — `tools-crate.md` §2.1: the catalog is one list, read at one site

**Cause.** §2.1 rules `catalog()`'s order "is part of the cache prefix … fixed here and asserted
by the snapshot test, so it cannot drift silently." mcp.md §2.2 adds two conditional tools;
[subagents.md](../design/subagents.md) §8.4(a) adds one more **and** finds the latent defect
underneath: the catalog is read at two sites today that agree only by coincidence.

**Text to append to §2.1:**

> *Amended 2026-09-01, [mcp.md](mcp.md) §2.2/§10 and [subagents.md](subagents.md) §8.4(a).
> `catalog()` still returns exactly the six, in exactly this order, and its golden snapshot is
> unchanged. A second constructor, `catalog_with(features)`, appends conditional tools **after
> `glob`** from **one** fixed declaration order — `mcp_search`, `mcp_call`, `task` — and gets its
> own golden per feature combination. Two capability specs may not both claim position 7, and the
> fixed order is what keeps a session's cache prefix a function of its configuration rather than
> of link order. **One list, and one reader:** `AgentIngredients::catalog()` is the only site the
> `Preamble` and the `Agent` are built from, pinned by a test asserting they name the same tools —
> without which a config-gated tool can be advertised at one site and unresolvable at the other.*

**Shared-file note.** This amendment and subagents-plan.md's Amendment 2 are the **same edit**.
Whichever plan's closure task runs second must find the other's text already applied and extend it
rather than restating it — and must say in its completion note which it found.

### Amendment 2 — `tools-crate.md` §5: the `*Operations` family gains its third member

**Cause.** §5 named what was deliberately absent: "*no `SearchOperations` …, no
`NetworkOperations` (no web tool — 3.3), no async variants, no capability negotiation. Adding
those is a later extension's problem.*" This is that later extension, and the sentence should
record which of its predictions held.

**Text to append to §5:**

> *Amended 2026-09-01, [mcp.md](mcp.md) §2.5. `McpOperations` is the third member of this family
> — `roster` and `call`, both `&self`, both total, with `NoMcpServers` as the shipped honest
> default. It is **not** the `NetworkOperations` this paragraph refused: no tool gains a URL
> argument, design.md 3.3's "no web tool" stands, and a fetch capability arrives as somebody
> else's MCP server rather than as a seventh built-in. The impl lives in `server`, not in
> `tools` — the identical direction §5.3 set for `sandbox`.*

### Amendment 3 — `core-crate.md` §6 and `orchestrator.rs`: `AllowAlways` now persists

**Cause.** `crates/core/src/orchestrator.rs` carries "*AllowAlways does not persist a rule in v1
(core spec §6) — this call runs, identically to AllowOnce; there is no rule store to write one
into.*" mcp.md §6.5 builds the first rule store.

**Replacement text for that comment, and for core-crate.md §6's corresponding sentence:**

> *Amended 2026-09-01, [mcp.md](mcp.md) §6.5. `AllowAlways` calls `Policy::remember(call, cwd)` —
> a defaulted no-op trait method, overridden today only by `AllowlistPolicy` when MCP approvals
> are wired. Global Constraint 18 is unweakened and the argument is worth restating rather than
> assuming: `remember` runs strictly after a decision that was already `Proceed`, and its return
> type is `()`, so the set of `(policy, approver)` outcomes reaching `Proceed` is byte-identical
> before and after. What changes is only what the NEXT call's `decide` says, which is `Policy`'s
> own business by design.md 2.5's framing.*

### Amendment 4 — `gateway-crate.md` §16 Q12's recorded gap is widened, not inherited quietly

**Cause.** Q12 records that an attaching client's `--config` is silently ignored when a daemon is
already running, because `DaemonRecord` carries `db` but not `config`. `--mcp-config` has the
same shape and makes the gap worse: an ignored provider config is a confusing turn failure, an
ignored MCP config is a *permission* surface the user thought they had changed.

**Text to append to §16 Q12:**

> *Widened 2026-09-01, [mcp.md](mcp.md) §4 and mcp-plan.md Task 12. `--mcp-config` joins
> `--config` in this gap, and raises its stakes: the ignored file is the one naming which
> third-party processes may run. v1's answer is a printed warning naming the gap rather than a
> silent ignore, which is honest and not a fix. The fix is `DaemonRecord` carrying the config
> paths — one field per path, plus a mismatch refusal at attach time in the same place the
> protocol/schema version refusal already lives (§8.3) — and it is owed to whichever item next
> touches the record.*

### Amendment 5 — `design.md` 2.8, 3.6, 4.1, 4.2, 3.3

The five rows mcp.md §9.3 (A–E) writes replacement text for, applied verbatim. Two of them are
worth flagging as more than bookkeeping:

- **4.1 is stale by more than this change.** Its `~/.config/hephaestus/` user scope has never
  existed; `$HEPH_STATE_DIR` has been the real one since `gateway` landed. **This is the second
  design.md row this research wave has found stale in exactly the way diffs-plan.md Amendment 5
  found 4.2's crate list stale** — raised as a pattern rather than fixed in passing, because
  whether the design table should be audited as a whole is a maintainer's judgement, not a
  plan's.
- **4.2's count moves eleven → twelve**, in the sentence diffs-plan.md Amendment 5 rewrote to say
  "the count is a consequence of the seams rather than a target." The first test of that sentence.

**Consequential edits:** `CLAUDE.md`'s crate-graph table gains an `mcp` row (`MCP client: stdio +
HTTP JSON-RPC, tools only; drives child processes and ureq` / `events`) and `server`'s "May
depend on" cell gains `mcp`. `CLAUDE.md`'s deferred-capabilities paragraph moves "MCP/extension
protocol" from the deferred list to a recorded result, with the §9.2 narrowing named — the
extension protocol itself stays deferred, and saying only "MCP shipped" would misreport what was
tested. `AGENTS.md` gains one hard rule: **no model-facing string in `tools` is a runtime value**
(the `&'static str` invariant mcp.md §2.2(c) rests on, previously a consequence nobody had to
state).

### Amendment 6 — `docs/experiments/README.md`: the row splits

**Cause.** mcp.md §9.3(F). The row's hypothesis — "*One subprocess/RPC contract can serve tools,
hooks, and MCP servers without per-surface special cases*" — is narrowed before testing, and the
narrowing is the finding.

**Replacement:** two rows. "**MCP client**" (this plan; hypothesis mcp.md §0.1; result recorded
by Task 17) and "**Hooks + extension API**" (unstarted; hypothesis opens from mcp.md §9.2's
argument that a hook rewriting a tool call's arguments in place has no MCP shape, so the "without
per-surface special cases" half is the part still in question). Splitting rather than editing
keeps the original claim legible instead of retconning it into the thing that turned out to be
true.

### Amendment 7 — `server-crate.md` §5's extension-API forward reference resolves

**Cause.** §5 justifies the client protocol's envelope with "*the extension API must be JSON-RPC
because MCP is*" — a forward reference to a thing that did not exist.

**Text to append to §5:**

> *Confirmed 2026-09-01, [mcp.md](mcp.md) §9.1. It is no longer a forward reference: `crates/mcp`
> speaks JSON-RPC 2.0 over NDJSON to stdio servers with the same envelope shape, the same
> `initialize`-first handshake, and the same batches-rejected decision this section made — and
> the note above that "MCP dropped it in later revisions" is now checked against a real client
> rather than a spec reading. What did **not** follow, and is amended at design.md 3.6: sharing
> the envelope did not produce a shared Rust type vocabulary. MCP's own types are a third
> vocabulary translated at `crates/mcp`'s boundary, and that adapter is most of the crate.*

---

## Open questions this plan does not answer

mcp.md §13 carries ten, numbered, and this plan closes none of them by construction. Four are
named here because a task might be tempted to answer one in passing, and must not:

- **Q1 (fingerprint-scheme versioning)** — Task 7 builds the canonical bytes and Task 11 hashes
  them. A task that adds a scheme version to the store has answered a question the spec left
  open. Raise it.
- **Q2 (who prunes the pin store)** — Task 11 writes pins and nothing deletes them. A task that
  adds expiry has decided that revoking a human's decision is the daemon's business. Raise it.
- **Q6 (measured cost)** — Task 7's four `PROVENANCE: NONE` constants stay flagged. A task that
  replaces one with a number and a confident comment has invented provenance, which Constraint 10
  exists to prevent. Note specifically: if an `npx`/`uvx` first-run install turns out to dominate
  the handshake, the answer is a warm-up, not a bigger timeout — and choosing that is a spec
  change, not a constant edit.
- **Q7 (a subagent's MCP access)** — subagents.md §5.3's `NoAsk` decorator already answers most of
  it, fail-closed: an unpinned MCP call in a child becomes `Deny` carrying the summary. The
  residual — a **pinned** call is reachable from a child with no human watching — is real and
  unruled. A task that adds a scope to a pin record to close it has answered a question neither
  spec has ruled. Raise it.
