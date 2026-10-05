# MCP / Extension Protocol — Design Spec

design.md **2.8** ("*Extension backbone — Subprocess/RPC: one versioned protocol for everything
external*") and **3.6** ("*extension API … MCP-compatible from the start so every MCP server is
already a plugin*") have been the entire binding spec for this subsystem since the design table
was written. `docs/experiments/README.md` carries its hypothesis stub — *"One subprocess/RPC
contract can serve tools, hooks, and MCP servers without per-surface special cases"* — status
unfalsified, unbuilt. No line of `crates/protocol` implements it, and
[diffs.md](diffs.md) §1.3 deliberately refused to route a v1 subsystem through it: *"the extension
protocol is a deferred experiment with no activation, and routing a v1 subsystem through an
unbuilt one is how a deferral becomes a dependency."*

This is that subsystem's spec. It is written the other way round from 2.8's prose, and §9 amends
2.8 and 3.6 to say so honestly.

Parent decision records: **design.md 2.8, 3.6, 1.7** (additions must earn their place), **2.5**
(the orchestrator owns policy), **2.7** (cache-prefix stability), **3.3** (the built-in tool
catalog — the row cited by identity, not by count, since the todo, memory and subagents items each
amend it),
**4.1** (config precedence). Sibling specs, all merged and shipped:
[tools-crate.md](tools-crate.md) (§1 the no-policy/no-state rule, §2 the `Tool` trait, §3 schema
authoring, §5 the operations seam — *the* structural precedent for this spec),
[core-crate.md](core-crate.md) (§6 the gate), [events-crate.md](events-crate.md) (§3 the closed
surface, §4 journal events, §8.2 the schema version),
[server-crate.md](server-crate.md) (§5 the JSON-RPC envelope, §6.4 the reader/writer split),
[gateway-crate.md](gateway-crate.md) (§1.2 the boundary rows, §6.1/§6.3/§6.7 the state directory
and its permission discipline — the closest structural cousin, a new crate arriving with a
network edge), [sandbox-crate.md](sandbox-crate.md) (the honesty-label doctrine),
[diffs.md](diffs.md) (§1 the new-crate argument, §3 the honesty states — the form this document
follows).

Evidence base, cited by file and section throughout: **`reports/`** — the ten harness
deep-research reports one directory above this repo — plus the repos themselves.

Status: agreed design, pre-implementation. Decided 2026-09-01.

---

## 0. What this document decides, and what it does not

| Question | Ruled in |
|---|---|
| Where the MCP client lives in the crate graph, and which boundary rows change | §1 |
| What the model actually sees — per-server schemas, or a fixed search/call pair | §2 |
| Whether an MCP tool's schema is normalized or passed through, and what that costs replay | §2.6, §2.7 |
| Which transports v1 speaks, and what SSE's absence costs | §3 |
| Where servers are configured, under what file name, and in which scopes | §4 |
| When a server process starts, and how a dead one answers | §5 |
| How an MCP-sourced call is permitted, and where the "allow always" pin lives | §6 |
| Which MCP primitives v1 supports, and the trigger for each that it does not | §7 |
| `SCHEMA_VERSION` / `PROTOCOL_VERSION` / `DB_SCHEMA_VERSION` impact | §8 |
| What design.md 2.8's "one protocol" claim actually means, now that it is buildable | §9 |
| Editing servers from the Settings sheet, and a daemon that notices the edit | §14 |
| How the model comes to know which MCP tools exist, and the one amendment to Global Constraint 9 that costs | §15 |

**What it does not decide.** Hooks (§7, §9 — they are the *trigger* for the extension protocol
proper, not part of this slice). Hephaestus as an MCP *server* (openclaw's `openclaw mcp serve`,
hermes's `mcp_serve.py`, t3code's whole `apps/server/src/mcp/` — a different problem with the same
protocol, §13 Q9). OAuth (§3.5). Plugins, bundles, or a marketplace. Anything about subagents —
§10 names the seams the two specs share and writes none of them.

### 0.1 The hypothesis, and what would falsify it

design.md 1.7 makes every capability beyond the v1 cut-line an experiment with a written
hypothesis. `docs/experiments/README.md`'s stub is the one this spec must answer, and this spec
**narrows it before testing it** — which is itself a finding, recorded in §9.

> **Hypothesis.** An MCP client can be added to this workspace at a cost of **one** new crate,
> **one** amended `ALLOWED` row, **zero** new external Rust dependencies in the workspace,
> **zero** changes to the `Tool` trait, **zero** new protocol methods, **zero** new
> notifications, **zero** new capabilities, **one** new `JournalEvent` variant, and **zero**
> change to `DB_SCHEMA_VERSION` — because the cache-prefix invariant (2.7) forces a design in
> which the *number of model-visible tools is a compile-time constant* no matter how many MCP
> servers are configured, and that design happens to also be the one four independent harnesses
> converged on for a different reason (context cost).
>
> **Measurement.** (1) The counts above are the pre-registered prediction; each is checkable by
> `git diff --stat` and by the census constants (`JournalEvent::VARIANTS`, `Request::METHODS`,
> `Notification::METHODS`, `Capability`'s arm count, `ErrorData::VARIANTS`,
> `SurfaceEvent::VARIANTS`), and any excess is a recorded gap written up before it is
> implemented. (2) A real end-to-end flow against a **real MCP server** — a fixture stdio server
> shipped as `crates/mcp/examples/`, spoken to over real pipes — asserting that a real
> `mcp_call` reaches it, passes the orchestrator gate as an `Ask`, and returns its real result.
> (3) The honesty states of §5 are proven, not asserted: a configured-but-dead server is a
> passing test, not a paragraph. (4) The cache claim is proven by the **existing** golden
> snapshot test in `crates/tools`: a session with three MCP servers configured and a session
> with none differ in `Preamble.tools` by exactly two entries, and by zero entries once both
> have MCP enabled — no matter what the servers expose.
>
> **Known before starting.** `SCHEMA_VERSION` must bump by **one** — over whatever value the tree
> carries when this item runs, not from a literal (§8, revised after cross-review 2026-09-01) —
> which makes every existing local session unresumable. A server that lies about its own tool definitions between two runs
> makes re-execution of a logged session diverge, and §2.7 rules that a **non-goal** rather than
> pretending otherwise. And the model pays one extra round trip — `mcp_search` before
> `mcp_call` — on its first use of any MCP tool in a session; §2.3 prices that against what it
> buys.

**Answered 2026-09-03 (mcp-plan.md Task 17).** Item by item, with every number measured against
`b239ca8` (the parent of the first commit adding `crates/mcp/Cargo.toml`) rather than against a
literal, in `docs/experiments/README.md`'s **MCP client** row. The short form: the structural half
is **confirmed on every count it pre-registered**, including the `crates/tui` / `crates/cli` zero
that diffs.md got wrong and §8.3 re-predicted deliberately; the cache claim is confirmed as the
*catalog arithmetic* it was stated as (two goldens, eight tools and ten, differing by exactly two)
rather than as a live prompt-cache hit, which the skills row already recorded as unobservable on
this machine; the hypothesis's own "one amended `ALLOWED` row" phrasing undercounts what §8.3
itself enumerated, and that is recorded as a gap in the hypothesis rather than a cost overrun;
and §13.2 carries six follow-ups the implementation left, two of them with repairs in flight.

---

## 1. Where the code lives

### 1.1 The candidates, against the boundary map

`scripts/check_boundaries.py`'s `ALLOWED`/`EXTERNAL` maps are the architecture's enforcement
mechanism (design.md 4.2), so "where does it live" is answered by asking which row it edits.

| Candidate | What it costs | Verdict |
|---|---|---|
| **`tools`** | tools-crate.md §1: the crate "owns **no policy and no state**", every `Tool` is "a zero-sized (or config-free) value", and "*every string this crate puts in front of the model … is a compile-time constant or a pure function of the catalog. Nothing is read from config, env, or a clock.*" An MCP client reads a config file, spawns children, holds live pipes across calls, and its content is runtime data from an unversioned external process. Every one of those is a direct contradiction | **No** — but see §1.2: the *two proxy tools* do belong here, and that is the whole point of §2 |
| **`core`** | `core` owns the loop and the gate, and is where an MCP-aware `Policy` must live (§6). But `core` "holds no `EventLog`, opens no database" and reaches the world only through seams (`FsOperations`/`ExecOperations`/`Provider`/`confine`). Putting a config loader and a process pool inside it inverts that direction | **Policy owner, not client owner** |
| **`providers`** | It already owns `ureq` and a blocking transport. But `providers` is *dialect* code for model endpoints, normalizing into the event vocabulary; MCP is not a model endpoint, `Provider`/`ProviderStream` is the wrong trait, and the crate would grow a second unrelated protocol | **No** |
| **`server`** | `server` already owns everything whose lifetime exceeds a turn — the store, the subscriptions, the ingredients. A server *pool* is a fourth such thing and belongs at that lifetime. But gui.md §3.4 refused to give `server` a third job for exactly this reason, and diffs.md §1.1 held the same line | **Caller and owner of the pool's lifetime, not owner of the protocol** |
| **New crate** | One deliberate `ALLOWED` row plus one amended one, following the precedent gui.md §3.4 set for `gateway` and diffs.md §1.1 set for `vcs` | **Yes** |

> **Ruling: a new crate, `hephaestus-mcp` (`crates/mcp`), depending on `events` and nothing else.**
> `ALLOWED["mcp"] = {"events"}` and `EXTERNAL["mcp"] = {"serde", "serde_json", "ureq"}`.
> `ALLOWED["server"]` gains `"mcp"` (`{"core", "protocol", "events", "vcs", "mcp"}`) and is its
> only internal consumer — `cli` reaches the config surface through `server`'s re-export, exactly
> as `crates/cli/src/config.rs` already reaches `AgentConfig` through
> `hephaestus_server::AgentConfig` rather than through `core`.

**Why `mcp` and not `extension`.** The crate's product is an MCP client. Naming it after the
protocol it speaks is honest about what shipped; naming it `extension` would claim design.md
2.8's whole scope on the strength of one third of it, and §9 exists precisely to stop that claim
from being made silently. When hooks arrive they get their own module or their own crate, argued
then.

**Why it depends on `events`, when `vcs` and `sandbox` depend on nothing.** This is the one
place this spec departs from diffs.md §1.1's shape, and it is departed from deliberately.

`vcs` returns plain owned data because its status is consumed by exactly **one** mapper
(`crates/server/src/vcs_map.rs`) and `vcs` "must remain usable from a test with no log at all."
`McpStatus` is different on both counts: it is consumed by **three** crates — `tools` at the
operations seam (§2.5), `core` at the policy (§6.2), `server` at the journal event (§8) — and
every one of them already depends on `events`. Declaring it three times would mean three
census-pinned enums and two `vcs_map`-style two-way mapping modules, to protect a boundary that
does not exist.

The in-repo precedent is explicit and runs the other way. `crates/core/src/approver.rs`'s module
doc, on reusing `hephaestus_events::ApprovalDecision` rather than defining a core-local twin:

> *"Defining a second, core-local enum with the same shape would only add a conversion step
> between `Approver::request`'s return value and the event `orchestrator::gate` appends
> immediately afterward, with no seam it protects."*

That is this situation exactly. `McpStatus`, `McpStage`, `McpToolDigest` and `McpFingerprint`
are declared **once**, in `events`, and named by `mcp`, `tools`, `core` and `server` alike.
`events` gains no dependency and no behaviour: it never connects to anything, exactly as it never
hashes an `ObjectId` and never resolves a `BlobHash`.

### 1.2 What this crate is not

Stated because each is a thing an "MCP" crate in another codebase would own, and each would be a
defect here:

- **Not a tool.** `crates/mcp` contains no `impl Tool`. The two proxy tools live in `tools`
  (§2.5) and reach this crate only through the `McpOperations` seam, which `tools` *defines* and
  `server` *implements* — the identical direction tools-crate.md §5.3 set for `sandbox`
  ("`sandbox` must not depend on `tools`; a sandboxed `ExecOperations` impl is written in `core`,
  which depends on both").
- **Not a policy.** No allow, no deny, no trust, no pin. Every one of those is `core`'s (§6.6),
  and this crate has **no refusal path of its own** — a deliberate design decision argued in §6.6
  rather than an omission.
- **Not a store.** No SQLite, no `rusqlite`, no `DB_SCHEMA_VERSION` participation. The approval
  pin store is a `server`-owned file (§6.4).
- **Not async.** CLAUDE.md's no-async invariant applies unchanged. Every call is blocking; the
  stdio child's timeout is hand-rolled polling, and the deadlock lesson `crates/vcs/src/git.rs`
  already paid for (stdout and stderr must be drained without waiting on each other) is copied
  rather than rediscovered. This is what rules out `rmcp` — the crate codex uses — and every
  other tokio-based Rust MCP client (dossier §5).
- **Not a second dispatcher.** `crates/mcp` never appends an event, never names a `SurfaceEvent`,
  never constructs a `ToolOutcome`.

### 1.3 The dependency question — `EXTERNAL["mcp"] = {"serde", "serde_json", "ureq"}`

`check_boundaries.py`'s `EXTERNAL` discipline demands each be argued rather than defaulted.

| Dependency | Argued |
|---|---|
| `serde`, `serde_json` | The MCP wire *is* JSON-RPC 2.0 JSON. `serde_json::Map` is `BTreeMap`-backed, which is what makes §2.6's re-serialization deterministic without a `preserve_order` feature — the same property tools-crate.md §3 already leans on |
| `ureq` | §3's HTTP transport. **Already in the workspace** (`EXTERNAL["providers"]`, pinned `3.4`) with a written justification; this adds a second consumer, not a new tree. Rejected alternative: reaching `providers::Transport` through an `ALLOWED["mcp"] = {"providers"}` edge — `post_sse` is the wrong shape (§3.4 rules SSE out) and it would make the MCP client depend on the model-dialect crate for no shared behaviour |
| ~~`rmcp`~~ | The reference Rust MCP client, and what codex uses. **Refused**: it is tokio-based, and CLAUDE.md's no-async-runtime invariant is not negotiable per crate (dossier §5). Wrapping it behind a blocking shim would pull a runtime into the workspace to be immediately hidden — the exact shape `gateway` refused when it took blocking `tungstenite` over `tokio-tungstenite` |
| ~~`sha2`~~ | §6.3's fingerprint is a hash. `sha2` is already `EXTERNAL["server"]`, taken with the argument that this workspace "should not hand-roll a cryptographic primitive". **This crate does not take it**: `mcp` produces the fingerprint's *canonical byte string* (a total, dependency-free serialization) and `server` hashes it with the `sha2` it already has. One crate holds the crypto; the byte-canonicalization stays with the thing being canonicalized |
| ~~`jsonschema`, `schemars`~~ | §2.6 rules **no schema validation and no schema rewriting**, so there is nothing to validate with |

Net new external dependencies in the workspace: **zero.**

### 1.4 Module map

```
crates/mcp/
  src/lib.rs        the public surface: `Pool`, `ServerSpec`, `load_config`, `Roster`, `CallResult`
  src/config.rs     `.mcp.json` discovery, the three scopes, transport inference, ${VAR} interpolation
  src/jsonrpc.rs    the JSON-RPC 2.0 envelope, id correlation, `initialize`, `tools/list`, `tools/call`
  src/stdio.rs      child spawn, NDJSON over pipes, deadlock-free reads, hand-rolled timeout, kill+reap
  src/http.rs       `ureq` POST, content-type classification, the SSE refusal (§3.4)
  src/pool.rs       `Pool`: lazy per-server connect, the BTreeMap roster, Drop shutdown
  src/fingerprint.rs the canonical byte string for a server definition and for a tool definition
  src/constants.rs  the constants and their provenance, with the provenance test
```

`constants.rs` copies `core::config` and `vcs::config` exactly, including the `include_str!`
self-reading test: every `pub const` carries a comment containing the literal `PROVENANCE:`, and
`every_constant_has_a_provenance_comment` fails the build otherwise. That makes three places in
the workspace where CLAUDE.md's constants rule is enforceable rather than aspirational.

---

## 2. What the model sees

This is the section the rest of the spec follows from.

### 2.1 The corpus, and the one thing it converged on

Every harness that merges MCP tools into a flat native list uses `mcp__<server>__<tool>` with a
length cap and a deterministic hash on collision (claude-code, codex, dsh, jcode, dcode). That
is the closest thing to an industry norm in the whole corpus — and it is **not** what this spec
copies, because a second convergence sits on top of it:

| Harness | Trigger | Replacement |
|---|---|---|
| **claude-code** | tool definitions exceed 10% of the context window (`auto:N` configurable) | `ToolSearch`; `alwaysLoad` opts a server out |
| **codex** | `defer_loading: true` per server | a `tool_search` tool; plus per-tool visibility and `required_mcp_servers_for_input` |
| **jcode** | estimated definition size passes **8,000 tokens** (`tools.mcp_tools = auto`, the default) | fixed `mcp_search` + `mcp_call` |
| **hermes-agent** | any MCP or non-core plugin tool exists at all | `tool_search`/`tool_describe`/`tool_call`, tiered by listing cost (Cloudflare's catalog is ~3,300 tools) |

Four independent teams, four thresholds, one shape: **replace N per-server schemas with a
search/call pair.** For them the argument is context cost. For this repo there is a second, harder
argument that makes the threshold irrelevant.

### 2.2 The ruling

> **Ruling: `mcp_search` and `mcp_call` are the only MCP-related entries that ever appear in a
> `Preamble`. Per-server tool schemas never enter the Preamble, never enter the system prompt,
> and are never advertised to the provider. They arrive as the *body of an `mcp_search`
> `ToolResult`* — an ordinary, append-only surface event, exactly like any other tool's output.**

Three arguments, in ascending order of how binding they are.

**(a) Context cost — the corpus argument.** hermes-agent's design doc puts it as a "Footprint
Ladder" and ranks "MCP server in the catalog" as a high-cost extension option, second only to a
brand-new core tool, because "every model tool we add is sent on every API call." True here too,
and least interesting.

**(b) Cache-prefix stability — design.md 2.7, the single most convergent finding across all ten
reports.** `Preamble` is "exactly one per session, appended before any turn"
(`events-crate.md`); `PreambleAlreadyPresent` is a hard append error; `Preamble` is the one
`SurfaceKey` the shadow mechanism cannot touch (`PreambleUnshadowable`). Under (b), an MCP roster
in the Preamble means the cache prefix is a function of *what a set of external processes happened
to answer at session start* — so `CacheBreakReason::ToolCatalogChanged` stops being attributable
to a code diff and becomes attributable to somebody restarting a server. Under this ruling the
Preamble's tool list is a compile-time constant, and that attribution survives intact.

**(c) The `Tool` trait signature — the argument only this repo has.** `tools-crate.md` §2 and
`crates/tools/src/tool.rs`:

```rust
fn name(&self) -> &'static str;
fn description(&self) -> &'static str;
fn prompt_snippet(&self) -> &'static str;
```

**`&'static str`.** A per-server proxy tool's name and description are runtime strings read off
a socket. There are exactly three ways to satisfy that signature with one: `Box::leak` (a
per-session memory leak, in a daemon that runs for days), a `OnceLock` cache of interned strings
(interior mutability, which tools-crate.md §1 forbids by name), or **changing the trait to
`-> &str`** — which would ripple through every tool in the catalog, the catalog itself, the
snapshot test, and
`tools-crate.md` §1's claim that "every string this crate puts in front of the model … is a
compile-time constant."

> **Under the search/call pair, the `Tool` trait does not change by one character.** That is the
> load-bearing consequence of this ruling, and it is not available from the corpus — every peer
> harness is in a language where a tool name is just a string.

### 2.3 What it costs, named rather than glossed

- **One extra round trip.** The model must call `mcp_search` before it can call `mcp_call`
  usefully, the first time it wants an MCP tool in a session. jcode pays the same and calls it
  worth it; hermes pays it always, on purpose. The cost is one step, once, against a Preamble
  that would otherwise carry every schema on every request of every turn.
- **The model can issue an `mcp_call` for a tool whose schema it has not read.** It gets a
  `ToolFailure::invalid_args` carrying the server's own error, which is the same recovery loop a
  malformed `edit` already goes through.
- **Namespacing is not needed, and therefore is not built.** The corpus's `mcp__<server>__<tool>`
  convention exists to disambiguate names inside one flat list. There is no flat list here:
  `mcp_call` takes `server` and `tool` as two separate arguments, so a collision between two
  servers' `search` tools is not a collision at all. No 64-byte cap, no collision hash, no
  sanitizer. **Recorded as a saving this ruling buys, because it is one of the corpus's most
  universal pieces of machinery and this design does not need it.**

### 2.4 The Preamble question, dissolved rather than answered

The dossier's Q1 — *how does a late-registering MCP tool enter a `Preamble` that is "exactly one
per session" and unshadowable?* — has three corpus-grounded answers, and this ruling makes the
question not arise.

| Option | Source | Verdict |
|---|---|---|
| **(a)** Lock the snapshot at turn 1; allow exactly one intentional rebuild to pick up stragglers | jcode (`mcp_late_register_resolved`, `agent.rs:237`) | **Rejected.** It requires *relaxing* "exactly one `Preamble`" — a type-system invariant (`AppendError::PreambleAlreadyPresent`), not a convention — to buy a property this design does not need |
| **(b)** Block turn 1 on every configured server's handshake | the conservative reading | **Rejected.** Startup latency proportional to the slowest server, which jcode explicitly rejected ("MCP connection is deliberately not blocking the first turn"), and which §5.1 gets for free by being lazy instead |
| **(c)** Never enumerate them into the Preamble at all | claude-code, codex, jcode's `auto` mode, hermes | **Taken.** §2.2 |

> There is **no** late registration, because there is no registration. `Preamble.tools` is the
> built-in catalog, or the built-in catalog **plus exactly `mcp_search` and `mcp_call`, appended
> last** — and which of the two is a function of the config file, evaluated before
> `author_preamble` runs.

*Amended 2026-10-05 (§14): "the config file" is read when each session is created, not once when
the daemon starts. The ruling is what makes that safe — the Preamble carries the pair or not and
never a server, so a changed set of servers cannot change a cache prefix, only whether a session
created afterwards has one.*

*Amended 2026-10-05 (§15): the Preamble is still exactly that — the pair or not, never a server.
What tells the model which servers exist is a user message on a session's first turn, the way the
skills catalog is (§15.3), and §2.3's "one extra round trip" assumed a model that knows to make it.*

*Revised after cross-review, 2026-09-01: this ruling enumerated the two lists as
`[read, write, edit, bash, grep, glob]` and that list plus two. The built-in roster is not this
spec's to enumerate — the todo and memory items each append one to it — and the ruling was never
about its length. **The delta of exactly two, whatever the servers expose**, is the ruling; under
the endorsed landing order the two lists are eight and ten entries long, which is derived and is
nobody's assertion.*

### 2.5 The seam, and the two tools, exactly

`tools-crate.md` §5 built the `*Operations` family and named what was deliberately absent: *"no
`NetworkOperations` (no web tool — 3.3), no async variants, no capability negotiation. Adding
those is a later extension's problem."* This is that later extension, and it takes the shape §5
already set.

**In `tools`** — one new trait, no new dependency, no new external crate:

```rust
/// The MCP seam. Total: every failure is a REPORTED `McpStatus`, never an `Err` — the
/// `sandbox::confine` doctrine (CLAUDE.md, Seams) applied to a remote process.
pub trait McpOperations: Send + Sync {
    /// Every configured server and, for each, either its live tool list or why not.
    /// Deterministic: servers in `BTreeMap` name order, tools in name order within a server.
    fn roster(&self, filter: Option<&str>) -> Roster;

    /// Invoke one tool on one server. `&self`, like `ExecOperations::run` — any interior
    /// mutability the implementation needs lives in the implementation (`SandboxedExec`'s
    /// own `Mutex<Option<Enforcement>>` is the precedent), never in a `Tool`.
    fn call(&self, server: &str, tool: &str, args: serde_json::Value, timeout: Duration)
        -> CallOutcome;
}

/// The shipped default: honest, total, and reached by every existing construction site that
/// does not wire a real one. `roster` reports `McpStatus::NotConfigured` for zero servers.
pub struct NoMcpServers;
```

`ToolContext` gains one field — `pub mcp: &'a dyn McpOperations` — beside `fs`, `exec`,
`cwd`, `exec_timeout`. `Agent` gains `set_mcp(&mut self, mcp: &'a dyn McpOperations)`, **a
setter and not a seventh `Agent::new` parameter**, copying `set_controls`'s own recorded reason
verbatim: *"so every existing constructor call site compiles unchanged and an `Agent` without a
live transport behaves byte-identically to before this seam existed."*

**The two tools**, in `crates/tools/src/tools/`, authored like the other six — `schema::object`
for the input schemas (so `additionalProperties: false`, non-empty descriptions and
`required ⊆ properties` hold for them by the same tests), a `#[serde(deny_unknown_fields)]`
private `Args`, a `prompt_snippet`, and two renderers:

| Tool | Args | Body |
|---|---|---|
| `mcp_search` | `query: string` (free text; empty matches everything), `server: string?` (restrict to one) | Up to `MAX_SEARCH_RESULTS` matches ranked by name-then-description substring hit, each rendered as `server · tool · description` followed by the tool's re-serialized `inputSchema` (§2.6). Then, always, a footer listing **every** configured server with its `McpStatus` — including the ones that matched nothing and the ones that are dead (§5.3) |
| `mcp_call` | `server: string`, `tool: string`, `args: object` | The server's `CallToolResult` content, mapped into text. `isError: true` becomes `ToolFailure::failed` carrying the server's message verbatim — "the tool ran and could not do the job", tools-crate.md §8's own rule |

**Catalog order.** tools-crate.md §2.1: `catalog()`'s order "is part of the cache prefix … fixed
here and asserted by the snapshot test, so it cannot drift silently." **`catalog()` is unchanged by
this spec** — it returns exactly the built-ins it already returned, in exactly that order, and this
spec adds none and reorders none. A second constructor, `catalog_with(features)`, appends
`mcp_search` then `mcp_call` **after the last built-in, never interleaved**, and the snapshot test
gains a second golden for the with-MCP catalog.

*Revised after cross-review, 2026-09-01: this read "`catalog()` keeps returning exactly the six"
and "after `glob`". Both were true at `4ef28f1` and are false once the todo and memory items land
their own built-ins ahead of this one — `glob` is no longer last. Appending after the last entry is
the ruling, and it is todo.md's own argument for its own position: appending is the only place that
leaves every existing tool's prefix contribution unchanged.*

**One list, and one reader.** The `Preamble` and the `Agent` must be built from the same call, and
today they are not — `finish_create_session` reads `hephaestus_core::catalog()` while
`dispatch_submit_turn` reads `ingredients.build(...)`, two sites that agree by coincidence and
that would diverge the moment either learns about a config-gated tool.
[subagents.md](subagents.md) §8.4(a) found that defect and its repair —
`AgentIngredients::catalog()`, a defaulted trait method, as the single site — and **this spec
adopts it rather than adding a second gated path**, which is that spec's §12.1 precondition
honoured. §10 carries the shared-seam accounting.

### 2.6 Schema normalization — the honest ruling

The dossier's Q4 asks whether the extension layer normalizes an MCP server's schema (cheap,
changes what the model receives from what the server intended) or passes it through raw (honest,
reopens byte-stability). **§2.2 answers most of it before it is asked**: a remote schema never
enters the Preamble, so the byte-stability invariant tools-crate.md §3 asserts *for the cache
prefix* is not in contact with it at all. What remains is a smaller, real question about what
`mcp_search`'s body contains.

> **Ruling: re-serialize, do not rewrite.** The client parses a server's `inputSchema` into
> `serde_json::Value` and re-serializes it. Because `serde_json`'s `Map` is `BTreeMap`-backed,
> that normalizes **key order and nothing else**. No `additionalProperties: false` is injected.
> No description is invented. No property is pruned. No `required` is repaired. No JSON Schema
> validation runs.

Why each half:

- **Key-order normalization is a total, meaning-preserving transform**, and it earns the same
  standing `crates/core/src/sandboxed.rs` claims for its shell-quoting: *"a mechanical, total,
  well-understood quoting transform — not a decision about what the command MEANS."* It buys
  determinism in the rendered body, which matters because that body is a `ToolResult` in an
  append-only log.
- **Injecting `additionalProperties: false` would be a semantic rewrite.** It changes what the
  model is permitted to send to a server that may legitimately accept extra keys, and it would
  make the harness responsible for a rejection the server never asked for. That is exactly the
  "might change what the model actually receives from what the server intended" failure Q4 names,
  and the fact that our own built-in tools all set it is a statement about tools *we* author, not a
  rule we may impose on somebody else's API.
- **Nothing is validated** because nothing downstream depends on validity. A malformed schema
  produces a malformed call, which produces the server's own error, which the model recovers
  from — the identical loop a bad `edit` argument already runs.

Two bounds, because a body is not a payload:

| Constant | Value | Provenance |
|---|---|---|
| `MAX_SEARCH_RESULTS` | 20 | **PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up.** Replacement: a measured hit-rate over real catalogs (§13 Q6) |
| `MAX_TOOL_SCHEMA_BYTES` | 8 KiB | Derived: `tools::preview`'s eviction budget already bounds what a `ToolResult` may hold, and 8 KiB is above every schema in the fixture set and below the point where one schema crowds out the other nineteen |
| `MAX_CALL_RESULT_BYTES` | *not set* | Deliberate. design.md 3.4: "the tool returns everything; eviction is the harness's decision." `mcp_call` returns the full body and `core::eviction` handles an oversized one exactly as it handles an oversized `bash` — no MCP-specific cap |

A schema over `MAX_TOOL_SCHEMA_BYTES` is reported as its name, its description, and one honest
line naming the byte count — **never truncated JSON**, on diffs.md §5.6's reasoning applied to a
different format: a truncated schema is not a schema, and handing the model one is worse than
handing it none.

### 2.7 Replay fidelity — Q5, ruled best-effort and stated as a non-goal

The dossier's Q5 asks whether replay fidelity for MCP-sourced tool calls is a stated non-goal or
a real requirement. The question conflates two things this architecture keeps apart, and the
answer is different for each.

> **Ruling, in two halves.**
> **(a) Log replay is unchanged and remains a real requirement — met by construction.**
> events-crate.md §5.4's replay exactness is the claim that *the log determines the projection*.
> An `mcp_search` result and an `mcp_call` result are `ToolResult` surface events whose bodies
> are in the log verbatim, so `project()` over that log yields the identical `ModelContext` on
> every run, forever, with every MCP server in the world switched off. Nothing about this
> subsystem touches that.
> **(b) Re-execution against a live server is explicitly NOT guaranteed, and that is not new.**
> A server may serve different tool definitions on two runs, and nothing in the MCP protocol
> forbids it.

Half (b) is worth stating plainly rather than hedging, because the honest observation is that it
was **already true of the majority of this harness's tool surface**: a `bash` call re-executed
tomorrow sees a different filesystem; a `read` of a file since edited returns different bytes; a
provider request re-issued returns different tokens. design.md 3.10's replay runner *re-runs a
logged session against a modified harness config*; it has never claimed to re-run the world. An
MCP server is one more piece of world.

What is genuinely new — and is the one thing this spec pays for rather than waving at — is that
a *definition* change is silent where a filesystem change is not. §6.3's fingerprint is the
answer: a changed `(server, tool)` definition invalidates the pin, forces a fresh `Ask`, and
appends a `JournalEvent::McpServerObserved` recording both fingerprints. So the log does not
guarantee re-execution fidelity, but it does **record every point at which fidelity was lost**,
which is the property that makes a divergence diagnosable instead of mysterious.

**And `SCHEMA_VERSION` does not move for any of it.** A server's schema arriving as a value in a
`ToolResult` body is runtime data, not a change to the event vocabulary — events-crate.md's rule
that "`SCHEMA_VERSION` bumps are for *code changes* to the event vocabulary itself, not runtime
data" is dispositive. §8's bump is bought by the new `JournalEvent` variant alone.

---

## 3. Transport

### 3.1 The ruling

> **Ruling: stdio **and** HTTP request/response, both blocking. No SSE, no streamable-HTTP
> server push, no WebSocket, in v1.**

The corpus splits roughly 6 (stdio + an HTTP variant) to 1 (no MCP at all — pi, deliberately) to
1 (client-only via the provider — t3code). Committing to both stdio and plain HTTP puts this
build at the corpus median for *reach* while below it for *mechanism*: nobody else stops short of
SSE, and §3.4 says what that costs.

### 3.2 stdio

`std::process::Command` with piped stdin/stdout/stderr, one child per configured server, NDJSON
in both directions — one JSON-RPC message per line, UTF-8, `\n`-terminated. This is byte-for-byte
the framing `server::transport` already implements for the client protocol (server-crate.md §5),
which is the first place design.md 2.8's "one protocol" claim is literally true (§9).

Three implementation facts that are rulings, not details:

- **Reads must not deadlock.** A server writing a large `tools/list` to stdout while the harness
  waits on stderr is the classic pipe-buffer hang. `crates/vcs/src/git.rs` already paid for this
  lesson (diffs-plan.md Task 2's "output larger than a pipe buffer" test); the mechanism is
  copied and the test is copied with it.
- **The timeout is hand-rolled.** `try_wait` in a bounded loop, kill and reap on expiry. No
  `wait-timeout` crate (`EXTERNAL["mcp"]` forbids it), no async.
- **stderr is diagnostic, never content.** An MCP server's stderr is where its logging goes. It
  is captured, bounded by `MAX_STDERR_BYTES`, and surfaced only inside `McpStatus::*{ detail }`
  — never in a `mcp_call` body, where it would become model-visible text the server did not
  choose to send.

**The environment is scrubbed and deterministic**, on `vcs`'s §2.7 precedent: the child gets
exactly the variables the config's `env` table names (interpolated per §4.4), plus `PATH`,
`HOME`, `LC_ALL=C` and `TZ=UTC`. It does **not** inherit the daemon's whole environment. This is
a security ruling, not a hygiene one: a configured server is third-party code, and inheriting the
daemon's environment hands it `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, and whatever else the user
exported before starting the daemon. Recorded as a divergence from most peer harnesses, which
inherit by default.

### 3.3 HTTP request/response

One `ureq` POST per JSON-RPC request, `Content-Type: application/json`, `Accept:
application/json`. Configured headers (§4.4) ride every request. A `2xx` with
`Content-Type: application/json` is parsed as one JSON-RPC response; anything else is classified,
not guessed:

| Response | `McpStatus` |
|---|---|
| non-2xx | `ProtocolError { detail }` carrying status and a bounded body excerpt |
| `Content-Type: text/event-stream` | **`UnsupportedTransport`** — §3.4, and this is the trigger's tripwire |
| any other content type | `ProtocolError { detail }` naming the type received |
| connect/read failure | `Unreachable { detail }` |

`Accept` deliberately does **not** list `text/event-stream`, so a spec-conformant server that can
answer either way answers the way this client can read. A server that answers SSE regardless is
reported, not retried.

### 3.4 What SSE costs, and the trigger that buys it

Server-sent events are how MCP carries two things this build therefore does not have:
**server-initiated notifications** (`notifications/tools/list_changed` — opencode reacts to these
for live roster updates, `reports/opencode.md`) and **server→client requests** (sampling,
elicitation, roots — §7).

A blocking SSE client is buildable: `core-crate.md` already established the pattern —
`Provider::stream` returns `Box<dyn Iterator<Item = ...> + 'a>` over a blocking `BufRead`, and
`providers` reads real SSE from real model endpoints today. What it costs is a **second live read
channel per server that nothing polls**, because there is no thread in this architecture whose
job is to wait on an MCP server between tool calls — `Server::handle` is a pure
`(state, frame) -> Vec<frames>` function and the dispatch thread is inside a turn or idle.
Adding one is the reader/writer-split-shaped change server-crate.md §6.4 spent a whole batch on,
and it would be spent here to receive a notification whose only consumer (a live roster) §2.2
already made unnecessary.

> **The trigger, named so the deferral has an expiry rather than a vibe: the second distinct
> configured server that reports `McpStatus::UnsupportedTransport`.** One is a
> misconfiguration; two is a market. Recorded, not assumed — the status is a logged value
> (§8), so this is countable rather than anecdotal.

**A second, independent trigger:** the first time an approved MCP capability needs a
server→client *request*, which is §7's elicitation deferral. Both triggers land the same channel,
which is why they are named together rather than separately.

### 3.5 No OAuth

claude-code, codex (full OAuth 2.1 with dynamic client registration), openclaw, opencode and
dcode all implement OAuth for remote servers. v1 does not.

> **Ruling: static credentials only. A `headers` table in the config, values interpolated from
> the daemon's environment (§4.4). No browser launch, no token store, no refresh, no discovery.**

The reason is not effort, it is scope shape: an OAuth flow needs a callback listener, a token
store with its own permission story, a refresh timer (a clock, in a codebase where `Clock` is an
injected seam precisely so nothing reaches for `SystemTime::now()`), and a browser launch. Every
one of those is a subsystem, and design.md 1.7's rule is that additions earn their place. **The
trigger: the first server a maintainer actually wants that cannot be reached with a bearer token
from the environment.**

---

## 4. Configuration

### 4.1 The corpus

| Harness | Where servers are declared |
|---|---|
| **claude-code** | `.mcp.json` (project, committable) + user scope; plugin manifest override; enterprise `managed-mcp.json` allow/deny |
| **dcode** | low→high: user `~/.deepagents/.mcp.json` → project `.deepagents/.mcp.json` → project `.mcp.json` → `--mcp-config` → plugin. *"schema deliberately matches Claude Code's"* |
| **jcode** | `{"mcpServers": {...}}`, project + global scopes, "Claude-Code-compatible" |
| **openclaw** | `mcp.servers.<name>` in its own config, plus per-plugin `openclaw.plugin.json` |
| **codex** | `[mcp_servers.<name>]` TOML layers; transport inferred from `command` vs `url` |
| **dsh** | no MCP config file at all — one plugin row per server in the ordinary patch-layer config |

Three of the six independently chose to be **wire-compatible with claude-code's `.mcp.json`**,
and one of them (dcode) says so in the source. That is not convergence on a good format; it is
convergence on an *existing file in users' repositories*.

### 4.2 The ruling

> **Ruling: `.mcp.json`, the object `{"mcpServers": {"<name>": { … }}}`, claude-code-compatible
> by construction — an existing project `.mcp.json` works with no edit.** Three scopes, resolved
> low → high, a later scope replacing a same-named server **whole**:
>
> 1. **user** — `$HEPH_STATE_DIR/mcp.json` (default `~/.hephaestus/mcp.json`)
> 2. **project** — `./.mcp.json`, relative to the session's `cwd`
> 3. **flag** — `--mcp-config PATH`
>
> Absent at every scope means no MCP, and `McpStatus::NotConfigured` (§5.2), never an error.

**Replaced whole, never field-merged.** A user-scope entry and a project-scope entry with the same
name do not merge their `env` tables or their `args`. The reason is §6.3's: a merged definition
produces a fingerprint no human ever reviewed as a unit, so "allow always" would be pinning
something nobody read.

**Transport is inferred from the shape**, codex-style: `command` present → stdio; `url` present →
HTTP; both present → a config error naming the server (that server alone is
`McpStatus::Disabled`, the file still loads); neither → the same. A `"type"` field is *accepted*
because claude-code writes one, and is **checked for agreement** with the inferred transport
rather than trusted over it — a `"type": "stdio"` beside a `url` is a contradiction the user
should be told about, not a field to obey.

### 4.3 JSON, in a TOML codebase — an amendment to design.md 4.1

design.md 4.1 rules "TOML; precedence global (`~/.config/hephaestus/`) → project
(`.hephaestus/`) → CLI flags". This spec's file is **JSON**, in a different location, and both
divergences are raised as amendments (§9.3) rather than committed silently.

- **JSON, not TOML**, because the format is not ours to choose. The entire value of the decision
  is that the file already exists; a TOML translation of a JSON schema that three peer harnesses
  deliberately share would be a format only this harness can read, for a subsystem whose only
  purpose is speaking somebody else's protocol.
- **`$HEPH_STATE_DIR`, not `~/.config/hephaestus/`** — a *state directory vs. config directory*
  distinction, not a claim that 4.1's path does not exist. *(Revised after cross-review,
  2026-09-01: this bullet said "4.1's stated path has never existed in this codebase" and called
  the row "the second design.md row this research wave has found stale". Both are withdrawn.
  [skills.md](skills.md) §3.1 and [memory.md](memory.md) §2.3 settle the question on the merits and
  activate the row — skills under `~/.config/hephaestus/skills/`, memory reading
  `~/.config/hephaestus/AGENTS.md` — ahead of this item, so the scope is live when this spec lands
  and re-finding it stale would be a duplicate rather than a pattern.)* The argument that survives
  is the one that was always the real one: `crates/cli/src/main.rs` resolves `$HEPH_STATE_DIR`
  (default `~/.hephaestus`) as the daemon's **runtime state** root, and `gateway`'s registry has
  lived under it since gui.md §3.4. `mcp.json` is machine-adjacent daemon-read configuration that
  belongs beside the registry and the approval pin store (§6.4), and putting it under the
  user-authored-content root would put a file naming which third-party processes may run in the
  directory whose whole argument is that the daemon does not own it. The two directories have
  different owners, which skills.md §3.1 argues at length and this spec adopts.
- **`./.mcp.json`, not `.hephaestus/mcp.json`**, for the interop reason above. The project scope
  is the one an existing repository already has.

### 4.4 Interpolation, and what a project file may not do

`${VAR}` and `${VAR:-default}` expand inside `command`, `args`, `env` values, `url`, and
`headers` values. dcode's ruling, copied with its reason:

> **An unset variable fails only its own server** — that server reports
> `McpStatus::Disabled { reason }` naming the variable; the file still loads and every other
> server still works.

**The environment is the daemon's own, and nothing else.** Not a project `.env`, not a
`.hephaestus/` file, not the `.mcp.json` itself. dcode blocks project `.env` from setting the
keys that matter for exactly this reason; the generalization here is sharper because the values
being interpolated are credentials that go out over a network to a third party: *a
project-writable file that can inject a header value is a project-writable file that can
exfiltrate one.* The same rule bars `.mcp.json` from influencing `$HEPH_STATE_DIR` (which is read
from the daemon's environment only, exactly as `gateway`'s registry already reads it).

**Deterministic everywhere**: the roster is a `BTreeMap<String, ServerSpec>`, iterated in name
order in the config loader, in the pool, in `mcp_search`'s body, and in the fingerprint's
canonical bytes. `HashMap` appears nowhere, and a `grep`-shaped test asserts it, mirroring
`gateway`'s and `vcs`'s.

### 4.5 What is not in v1, with triggers

| Absent | Corpus source | Trigger |
|---|---|---|
| Enterprise / managed allow-deny layer | claude-code's `managed-mcp.json` | A deployment with an administrator distinct from the user. This is a solo research harness; there is no such person |
| Plugin-scoped servers | claude-code, openclaw's `openclaw.plugin.json` | A plugin system. There isn't one (§9) |
| Per-tool visibility filters | codex's `mcp_tool_exposure.rs` | §2.2 makes the context argument moot; the trigger is a *permission* need — wanting a server's read tools without its write tools — and it lands as a `Policy`, not a config filter (§6) |
| ~~Live config reload~~ | opencode's `ToolsChanged` reaction | **Shipped 2026-10-05 — §14.** The trigger was a daemon that outlives a config edit *and* a user who notices, and the Settings sheet is that user: it edits `mcp.json` while the daemon runs. It is not opencode's reaction (nothing is pushed into a running turn or session): a change reaches the next session and the next turn |

---

## 5. Lifecycle and honest degradation

### 5.1 When a server starts

Because §2.2 removed the Preamble's need for a roster, nothing forces an eager handshake — the
option jcode had to engineer around ("MCP connection is deliberately not blocking the first
turn") is free here.

> **Ruling: lazy, on first use, per daemon.** A server process is spawned (or an HTTP endpoint
> first contacted) the first time an `mcp_search` or `mcp_call` in **any** session would touch
> it. The pool lives in `server`'s ingredients — the same lifetime as the store and the
> subscriptions — so one daemon runs at most one child per configured server no matter how many
> sessions are open. jcode's `SharedMcpPool` is the same choice for the same reason.

*Amended 2026-10-05 (§14): "the pool lives in `server`'s ingredients" is still true, and so is "at
most one child per configured server" — but the pool is no longer for the daemon's whole life. When
the config changes, the next session or turn builds a fresh pool and the old one is dropped by its
last holder (a turn already running), which stops its children.*

Shutdown: on `Drop` (stdin closed, then `wait` with a bounded kill), and on the idle-shutdown
path `gateway` §6.6 already owns. A daemon that exits leaves no orphan.

**Where it runs, and what it costs.** Inside `mcp_search`/`mcp_call`'s `execute`, on whichever
thread `core::step` dispatched the call to — which for a non-speculative tool is the dispatch
thread, inside gui.md §3.6's one-turn-at-a-time window. Same standing as `bash`, and the same
bound: `MCP_CALL_TIMEOUT` per request, `MCP_HANDSHAKE_TIMEOUT` for `initialize` + `tools/list`,
both reported as `McpStatus::Timeout { stage }` rather than raised.

Neither proxy tool is side-effect-free, so **neither may be speculatively started** (CLAUDE.md,
Speculation safety: "only the side-effect-free tools (`read`, `grep`, `glob`) may start before
the `AssistantMessage` lands"). `mcp_search` looks read-only and is not: it spawns a process.
Stated because it is exactly the kind of thing an implementation optimises into a bug.

### 5.2 `McpStatus` — the closed set

`sandbox::confine` is "total: an unsupported platform is *reported* as
`Enforcement::Unenforced`, never an `Err`, so no caller can route around the honesty label"
(CLAUDE.md, Seams). `vcs` copied it for a missing git. This spec copies it for a dead server.

```rust
/// Declared in `events` (§1.1). Exhaustive matches, no `_` arm, per CLAUDE.md's invariant
/// applied to a new closed set.
pub enum McpStatus {
    /// The server answered `initialize` and `tools/list`.
    Ready { tools: u32, server_name: String, server_version: String },
    /// No `.mcp.json` at any scope, or one declaring no servers.
    NotConfigured,
    /// The config disabled it, or an interpolated variable was unset (§4.4).
    Disabled { reason: String },
    /// A definition this session has not been approved to run (§6). NOT a refusal —
    /// a reported state; the refusal is `Policy`'s (§6.6).
    NotApproved { fingerprint: McpFingerprint },
    /// The child would not spawn, or the endpoint would not connect.
    Unreachable { detail: String },
    /// It spawned/connected and `initialize` did not complete.
    HandshakeFailed { detail: String },
    /// It answered in a way this build's transports cannot read — §3.4's tripwire.
    UnsupportedTransport { detail: String },
    /// It answered, and the answer was not the protocol.
    ProtocolError { detail: String },
    /// A stage exceeded its budget.
    Timeout { stage: McpStage },
}

pub enum McpStage { Spawn, Initialize, ListTools, Call }
```

`detail` is bounded by `MAX_STDERR_BYTES` and carries the server's own stderr or the endpoint's
own body verbatim inside it — a diagnostic a user can paste, which is what makes these actionable
rather than decorative (diffs.md §3.2's own argument for `VcsStatus::Failed`).

**There is no aspirational member.** Every variant is reachable, and `Ready` is genuinely
reachable — unlike `Enforcement::Full`, which nothing constructs.

### 5.3 What each state produces

Because §2.2 put the roster in a *tool result body* rather than on the wire, "what the client
renders" and "what the model reads" are the same string, which is a property worth having on a
subsystem whose whole failure mode is a silent absence.

| `McpStatus` | `mcp_search`'s footer line |
|---|---|
| `Ready` | `<name>: ready (<n> tools) — <server_name> <server_version>` |
| `NotConfigured` | The whole body is one line: `No MCP servers are configured. See .mcp.json.` |
| `Disabled` | `<name>: disabled — <reason>` |
| `NotApproved` | `<name>: not approved — call it to review and approve this server's definition` |
| `Unreachable` | `<name>: unreachable — <detail>` |
| `HandshakeFailed` | `<name>: handshake failed — <detail>` |
| `UnsupportedTransport` | `<name>: unsupported transport — <detail>` (§3.4) |
| `ProtocolError` | `<name>: protocol error — <detail>` |
| `Timeout` | `<name>: timed out at <stage>` |

**Every configured server appears in every `mcp_search` footer, matched or not, healthy or not.**
This is tui-crate.md §5.7's instinct applied again: honesty over silence. A model that cannot see
that a server is dead retries it forever; a user who cannot see it files a bug against the wrong
thing.

### 5.4 Reconnect

> **Ruling: one attempt per call, no retry ladder, no backoff, in v1.** A dead stdio child is
> respawned on the next call that would touch it, at most once per call. A failing HTTP endpoint
> is re-POSTed on the next call and not before.

dsh's ladder — 500 ms → 30 s, 10 attempts per outage — is the shape to copy the day a real server
flaps, and is recorded here so it is a copy rather than an invention. Until then a retry ladder
would be a budget with no incident behind it, which AGENTS.md's provenance rule forbids from
carrying a number at all.

---

## 6. Permissions

### 6.1 The gate is unchanged, and that is the finding

`crates/core/src/orchestrator.rs`'s module doc states Global Constraint 18: *"no `tool.execute`
is reachable without a preceding `policy.decide` that returned `Allow` … This module is that
check made total: every branch below returns either `GateOutcome::Proceed` — the ONLY signal that
licenses a caller to dispatch the call — or appends a paired `Synthetic` `ToolResult` itself and
returns `GateOutcome::Denied`. There is no third path."*

> **`mcp_call` is an ordinary tool name. `Policy::decide(call, cwd)` sees it exactly as it sees
> `bash`. There is no MCP dispatch path, no side channel, and no second orchestrator.** The RPC
> to a server happens *inside* an `execute()` that `core::step` scheduled after `gate` returned
> `Proceed` — which is the constraint the dossier's §5 names as ruling out every alternative
> design, and it is satisfied by construction rather than by care.

The corpus agrees, twice over: *"Permission treatment is never MCP-special in the harnesses that
have a real gate"* — codex adds one named channel inside its existing `Granular` enum rather
than a parallel system; opencode's `permission.ask` hook is generic across all tools. **Nobody
built a second orchestrator for MCP**, and neither does this.

What *is* MCP-specific is the `Policy`'s answer, not the gate's shape.

### 6.2 The ruling

`AllowlistPolicy::v1()` today special-cases exactly one name (`BASH_TOOL_NAME`) and allows every
other tool unconditionally. An MCP proxy tool inheriting that blanket `Allow` would be silently
wrong: an MCP server can shell out, write outside the workspace, or call a paid API, and the
bash grammar's structural analysis (core-crate.md §6.2) has no way to see any of it because it
never runs.

> **Ruling: MCP-sourced calls default to `Ask` — the same composer-takeover approval `bash` gets.
> `AllowAlways` pins a `(server, tool-definition)` **fingerprint** in a store outside
> project-writable config, so a call whose definition has since mutated re-asks.**

Concretely, `AllowlistPolicy` gains a second and third special-cased name and one collaborator:

| Call | `PolicyDecision` |
|---|---|
| `mcp_search` with every server it would touch already pinned at server scope | `Allow` |
| `mcp_search` with any unpinned server in range | `Ask { summary }` — the summary is the **server definition**: transport, resolved command/url, args, and the *names* (never the values) of its env and header variables |
| `mcp_call` whose `(server, tool, definition)` fingerprint is pinned | `Allow` |
| `mcp_call` otherwise | `Ask { summary }` — server, tool, a bounded argument digest, and, on a first contact with the server, its definition too |
| anything the pin store cannot answer | `Ask` — **fail-closed to `Ask`, never to `Allow`** |

`mcp_search` is gated at all — rather than waved through as a read — because listing is what
*spawns the process*. dcode's insight is that the trust question "should this process run at all"
is prior to and different from per-call approval; here both questions are asked through the one
seam that already exists, which is cheaper than dcode's two mechanisms and gives the same
property.

The collaborator is a trait in `core`, so `core` gains no dependency:

```rust
/// What the pin store says about one (server, tool?) pair. `core` defines it; `server`
/// implements it over the on-disk store (§6.4). `AllowlistPolicy` maps it to a decision and
/// is the ONLY thing that does.
pub trait McpApprovals: Send + Sync {
    fn status(&self, server: &str, tool: Option<&str>) -> McpApproval;
}

pub enum McpApproval {
    Pinned,
    Unpinned { summary: String, fingerprint: McpFingerprint },
    Unknown { detail: String },   // -> Ask, never Allow
}
```

### 6.3 The fingerprint

A hex SHA-256 over a canonical byte string that `crates/mcp` builds (§1.3: `mcp` canonicalizes,
`server` hashes with the `sha2` it already has). Two kinds:

| Kind | Covers |
|---|---|
| **Server** | server name, transport discriminant, resolved `command` + `args` **or** `url`, the sorted **names** of every `env` key, the sorted **names** of every header |
| **Tool** | server name, tool name, tool description, the re-serialized `inputSchema` (§2.6) |

**Values are never in the fingerprint and never in the store.** A rotated API key must not
invalidate an approval, and a stored approval must not become a place a credential leaks from.
The *set* of variable names is in it, because gaining a new header is a definition change a human
should see.

Two consequences that are the whole point:

- **A server that mutates a tool's schema after approval re-asks.** This is the property the
  fingerprint exists for, and it is the answer to §2.7's "a definition change is silent where a
  filesystem change is not."
- **A committed `.mcp.json` cannot self-approve.** dcode's words: *"a committed config cannot
  self-approve its own servers."* Editing the project file changes the server fingerprint, which
  drops the pin, which forces a human `Ask` — so a pull request that adds an MCP server cannot
  arrive pre-trusted.

**Precision the `50f52f6` repair requires, added rather than rewriting the ruling above:** a
mutated definition re-asks at the server's **next `mcp_search`**, not literally on every
`mcp_call` — a tool-level `mcp_call` check answers off an in-turn `ServerEntry`, a stored pin, or
the server-level fingerprint (§13.2 item 5), never by re-deriving the tool fingerprint itself, so
it is `mcp_search`'s roster call that observes the mutation and drops the pin. And an `mcp_call`'s
own `Ask` may carry the **server-level** fingerprint, not a tool-level one, when no fresher
tool-level data exists for that call — the tool-level fingerprint in the two-kind table above is
still what `mcp_search` computes and what a stored tool pin is matched against.

### 6.4 The store, and where it may not live

> **Ruling: `$HEPH_STATE_DIR/mcp-approvals.json` (default `~/.hephaestus/mcp-approvals.json`),
> mode `0600`, owned by `server`.**

Not `.hephaestus/`, not the project tree, not beside `.mcp.json`, and not anywhere a path read
from a project file could point. The mechanism is not new: `gateway`'s registry already publishes
`0600` files under `$HEPH_STATE_DIR/daemons/` and already verifies the directory before trusting
it — symlink refused unconditionally, non-directory refused, group-or-other mode bits refused,
foreign owner refused (`crates/gateway/src/registry.rs`, spec §6.7). **That verification is
reused, not reimplemented**; the file is created with `create_new(true)` so the mode applies to
the inode before anything is written to it, exactly as the registry's own comment describes.

The record is a `BTreeMap<McpFingerprint, PinRecord>` where `PinRecord` carries the kind, the
server name, the tool name (for tool pins), and the `Timestamp` the injected `Clock` supplied —
never `SystemTime::now()`. Sorted by fingerprint, so the file's bytes are a function of its
content and a diff of it is reviewable.

**What a lost store costs:** every pin is gone and every call re-asks. That is the correct
failure direction and needs no recovery path.

### 6.5 `Policy::remember` — the gate's one change, argued

`orchestrator::gate` today carries this comment:

> *"AllowAlways does not persist a rule in v1 (core spec §6) — this call runs, identically to
> AllowOnce; there is no rule store to write one into."*

**This is the first rule store.** The gate gains one line:

```rust
ApprovalDecision::AllowAlways => {
    policy.remember(call, cwd);        // default: a no-op
    Ok(GateOutcome::Proceed)
}
```

`Policy::remember` is a **defaulted no-op method** on the trait, so `AllowlistPolicy` is the only
implementor that does anything and every other `impl Policy` (including every test double)
compiles unchanged.

Why this does not weaken Global Constraint 18, stated because it is a change to the one function
the whole architecture's safety rests on: `remember` runs strictly *after* a decision has been
made, on a branch that was already `Proceed`, and it cannot manufacture a decision — its return
type is `()`. The set of `(policy, approver)` outcomes that reach `Proceed` is byte-identical
before and after. What changes is only what the *next* call's `policy.decide` will say, which is
`Policy`'s own business by design.md 2.5's own framing ("`decide`'s RETURN VALUE is the seam").

**This is a shared seam with the permission-policies experiment** (`docs/experiments/README.md`)
and with subagents (§10), and it is the first of the three to need it.

### 6.6 What `crates/mcp` must not do — the one-check rule, held

`McpStatus::NotApproved` exists as a state `mcp_search` **reports**, never as a call the
`McpOperations` seam **declines**. `crates/mcp` has no pin store, no policy, no refusal path.

This looks like a hole and is the design. tools-crate.md §1's table:

> *"Approval, allowlists, denylists … belong in `core` (`ToolOrchestrator`) … A second, weaker
> check here is a second source of truth and an excuse to trust the wrong one."*

If a bug in `AllowlistPolicy` let an unpinned `mcp_call` through, the seam would run it — because
there is exactly one check and it is the real one. A defensive second check inside the client
would make that bug invisible in testing and would give a future reader two places to look for
the answer to "what stops this." Recorded as a rule the plan enforces by test: **no function in
`crates/mcp` reads the approval store, and `grep` proves `crates/tools/src` never names
`hephaestus_mcp`.**

---

## 7. Which MCP primitives v1 speaks

> **Ruling: tools only.** `initialize`, `tools/list`, `tools/call`, and `notifications/initialized`.
> Nothing else is sent, and nothing else received is acted on.

deepseek-harness says the same thing in the same words — *"Only tools are bridged; Resources and
Prompts are deferred"* — and is the corpus majority by a wide margin. opencode is the one harness
that treats MCP as more than a tool source.

| Primitive | Status | Trigger |
|---|---|---|
| **Resources** (`resources/list`, `resources/read`) | Deferred | opencode surfaces them as `list_mcp_resources`/`read_mcp_resource` pseudo-tools — which here would be **two more Preamble entries**, reopening the exact cost §2.2 closed. Trigger: a use for a resource that is not "read it as a tool result", i.e. something that wants a resource in the *projection* |
| **Prompts** (`prompts/list`, `prompts/get`) | Deferred | A prompt is a user-message template, and design.md 2.7 rules that all dynamic content enters as append-only user messages. That surface is the **skills** subsystem's, not this one's. Trigger: skills landing — MCP prompts are then a source for it, not a second mechanism |
| **Roots** (advertising the worktree) | Deferred | Cheap — a static capability plus one `cwd`. opencode advertises it. Trigger: the first configured server that errors mentioning roots. Not paid for pre-emptively |
| **Elicitation** (`elicitation/create`) | Deferred | Needs a server→client *request* mid-`tools/call` (§3.4's second trigger) **and** a route to `Approver`. codex's implementation *pauses tool-result delivery* while the server asks (`core/src/elicitation.rs`); claude-code supports it too. Trigger: §3.4's channel landing, and then its own hypothesis |
| **`structuredContent` on results** | Deferred | Rendered as its JSON text in v1. Trigger: a consumer that wants the structure, which today would be nothing |
| **Sampling** (server asks the client to run an inference) | **Refused, not deferred** | It lets a configured third party spend the user's provider budget through a path `Policy::decide` cannot model: there is no `PolicyDecision` shape for "a tool call that issues a model request", and the token accounting would land in a session's metrics attributed to nothing. This is a refusal with a reason, pi-style, not a queue position |
| **Logging** (`notifications/message`) | Ignored | Server stderr is already captured (§3.2). A second log channel with no consumer is decoration |

**Hooks are not an MCP primitive and are not in this spec at all.** §9 explains why that is the
interesting part.

---

## 8. Version accounting

Following protocol-amendments-gui.md §6's table shape and its one-bump-per-commit rule.

**Deltas, not absolutes** *(revised after cross-review, 2026-09-01)*. This table read
"Today 3 → After 4" and "12 → 13". Those were the values at `4ef28f1`. Four capability items land
ahead of this one and three of them move these constants, so **what this spec rules is the delta**;
the absolutes in the third column are *derived* from the endorsed landing order
(compaction → todo → skills → memory → MCP → subagents) for orientation only, and no test asserts
one.

| Constant | This spec's delta | Derived, endorsed order | Cost of the bump |
|---|---|---|---|
| `events::SCHEMA_VERSION` | **+1** | 5 → 6 | Every existing session refuses `session/resume` with `-32002`. Purely additive (one new variant), so an older body decodes fine under the newer types — the same standing the image and diff bumps had, and the same inherited gap (§13 Q8, protocol-amendments-gui.md Q11) |
| `protocol::PROTOCOL_VERSION` | **+1** | 15 → 16 | One bump, not two: the event rides the wire inside `EventBody`, and **no method, notification, capability or error variant is added**, so there is no second vocabulary commit to bump for |
| `server::DB_SCHEMA_VERSION` | **+0** | 2, unchanged | Nothing is stored in SQLite. The approval store is a plain file (§6.4) |

**Measured at closure (2026-09-03, mcp-plan.md Task 17).** Both deltas **held**; one derived
absolute did not, exactly as this table's own preamble warned it might. `events::SCHEMA_VERSION`
**5 → 6** — derived value correct. `protocol::PROTOCOL_VERSION` **16 → 17**, not the derived
"15 → 16": the derived column was written before the skills item's *second* bump, so **that cell
is superseded and the delta it was decorating is what held**. Both bumps landed in one commit
(`47bcae2`), which is the one-bump-per-commit rule read as one bump *per constant* — this item
had exactly one of each and no second vocabulary commit to spread them over.
`server::DB_SCHEMA_VERSION` **2 → 2**. `JournalEvent::VARIANTS` **31 → 34** across the range with
this item's **+1**; the derived "34th" happens to be right, and is right by coincidence of
landing order rather than by prediction.

**The one new `JournalEvent` variant** (`VARIANTS` **+1**, `NAMES` gains
`"mcp_server_observed"` in declaration order — the 34th under the endorsed order, *derived*, since
the todo item appends one variant and the skills item two ahead of this spec):

```rust
/// What one MCP server was, and what it answered, the first time a session touched it —
/// and again whenever its observed fingerprint stops matching the pinned one (docs/design/
/// mcp.md §6.3). Appended by `server`. Never model-visible.
McpServerObserved {
    /// The configured name, from `.mcp.json`'s `mcpServers` key.
    server: String,
    /// What happened. Every non-`Ready` variant is an honest label, never an error (§5.2).
    status: McpStatus,
    /// The definition fingerprint observed now.
    observed: McpFingerprint,
    /// The fingerprint currently pinned, when one is. `Some(f)` with `f != observed` is the
    /// re-ask evidence §2.7 relies on; `None` means this definition was never approved.
    pinned: Option<McpFingerprint>,
    /// Tool names and their schema digests, bounded by `MAX_MANIFEST_TOOLS`. Empty for every
    /// non-`Ready` status. The DIGEST, not the schema — the schema's text lives in the
    /// `mcp_search` `ToolResult` that carries it, and storing it twice is what §2.7 refuses.
    tools: Vec<McpToolDigest>,
}
```

with, in `events`: `McpStatus`, `McpStage` (§5.2), `McpToolDigest { name: String, fingerprint:
McpFingerprint }`, and `McpFingerprint` — a `#[serde(transparent)]` newtype over `String`,
branded in TypeScript exactly as `BlobHash` and `ObjectId` are. `events` never hashes one and
never resolves one; same standing, same precedent, no dependency added.

### 8.1 Is this a sixth surface variant?

CLAUDE.md makes this a stop condition. **It is not.** `McpServerObserved` is a `JournalEvent`,
`project()` ignores every `JournalEvent`, and nothing about it wants to be model-visible — the
model reads server status in `mcp_search`'s body, which is where it belongs and which is already
a `ToolResult`. `SurfaceEvent::VARIANTS` stays at **5** and `surface_set_is_closed` does not
move, re-asserted in the closure task exactly as diffs.md's own measurement did it.

### 8.2 Why no method, no notification, no capability

**This spec's delta to all four is zero**: `Request::METHODS` **+0**, `Notification::METHODS`
**+0**, `Capability`'s arm count **+0**, `ErrorData::VARIANTS` **+0** — whatever values the tree
carries when it lands.

*Revised after cross-review, 2026-09-01: this read "stays 21 / stays 3 / stays 11 arms / stays 15".
Those literals are true at `4ef28f1` and false on the tree this spec lands on — the skills item
adds `Request::ListSkills`, `Capability::Skills` and two `ErrorData` variants ahead of it. Derived
under the endorsed order: 22, 3, 12, 17 — and this spec leaves every one of them exactly where it
found it, which was always the claim.*

*Measured at closure (2026-09-03): **22, 3, 12, 17** at `e575eab`, every derived absolute correct
and every delta zero. Not inferred by subtraction — `crates/protocol/src/lib.rs` carries
`protocol_census_unchanged_by_mcp_server_observed`, four assertions saying exactly that, beside
`protocol_version_bumped_by_exactly_one_for_mcp_server_observed`.*

An `mcp/status` method is the obvious thing to add and is deliberately not added. diffs.md §5.1
made the same call for the same reason and it held: the live half rides `stream/event` because a
`JournalEvent` fans out to every subscribed connection through machinery that already exists and
**rehydrates through `log/events` for free**, where a notification-only design leaves a
reconnecting client with no way to learn what it missed. Everything a status affordance needs is
in `McpServerObserved`.

No capability, because `Capability` is a gate on *methods* — `Request::capability()` is the
function that consumes it, and a capability no method names would make "every method is gated"
true only vacuously. `Capability::EventStream` already carries this event. Recorded as §13 Q4,
since `Diffs` needed one and this does not, and the difference (a method versus an event) is
worth having written down.

### 8.3 Everything downstream of the vocabulary change

- `JournalEvent::VARIANTS` **+1**; `NAMES` gains `"mcp_server_observed"` (34 under the endorsed
  order, *derived*).
- `ts-rs` regeneration under `web/src/wire/generated/`, the drift test in
  `crates/protocol/tests/`, and `web/src/wire/kinds.ts`'s runtime census.
- `web/`'s `JournalEvent` total record gains one key (a `tsc` error until someone names it).
  `methods.ts`'s partition, the `Response` record, and the `ErrorData` record are **untouched**.
- `crates/tui/` and `crates/cli/` — **predicted non-zero, unlike diffs.md's own prediction here.**
  diffs.md §7 predicted zero for `tui` and was falsified by 23 lines, because `Response`,
  `ErrorData` and `Capability` are matched exhaustively with no `_` arm in both clients. This
  change adds none of those three, and both clients already ignore `JournalEvent` variants they
  do not render — so the prediction is **zero lines in `crates/tui/` and `crates/cli/`, made with
  the knowledge of exactly why the last one was wrong.** If it is wrong again, that is a finding
  about those two files and not about this subsystem.
- `crates/gateway/`, `crates/providers/`, `crates/sandbox/`, `crates/vcs/` — **zero.**
- `scripts/check_boundaries.py`: `ALLOWED["mcp"] = {"events"}`,
  `EXTERNAL["mcp"] = {"serde", "serde_json", "ureq"}`, `ALLOWED["server"]` gains `"mcp"`.
- `CLAUDE.md`'s crate table gains an `mcp` row and `server`'s "May depend on" cell gains it;
  **design.md 4.2's crate count moves by +1** — eleven → twelve under the endorsed landing order,
  *derived*, since no sibling in this wave adds a crate — and 4.1 is amended (§9.3).

---

## 9. The amendment: what design.md 2.8 and 3.6 actually meant

The dossier's Q6 asks whether 2.8's unification is a transport-only claim. Building it answers
the question, and the answer needs to be written down rather than absorbed.

### 9.1 What is true

**Wire-format sharing is real, and it is already shipped.** server-crate.md §5 chose JSON-RPC 2.0
over NDJSON for the client protocol, and said so in the same breath as the reason: *"One envelope
style across both surfaces of design.md 3.6: the extension API must be JSON-RPC because MCP is."*
That prediction is now confirmed against a real protocol rather than a plan: the same envelope
shape, the same `initialize`-first handshake, the same NDJSON framing, the same
batches-rejected decision (server-crate.md §5.1 noted that "MCP dropped it in later revisions"),
and — over stdio — literally the same framing code shape as `server::transport`.

**Process isolation as the security story is real.** Every MCP server is a child process or a
remote endpoint; nothing is dynamically loaded into the daemon; §3.2's scrubbed environment and
§6's fingerprint are the boundary.

**The internal type vocabulary is genuinely shared.** `ToolSchemaSnapshot { name, description,
input_schema }` is structurally identical to MCP's `Tool` object; MCP's `CallToolResult` maps
onto `ContentBlock`/`ToolOutcome`; the `Tool` trait absorbs the proxy pair unchanged (§2.2).
Nothing bespoke was invented to hold an MCP concept.

### 9.2 What is not

**It is not one type vocabulary end to end.** MCP's own types — its `Tool`, `CallToolResult`,
`Resource`, `Prompt`, `ClientCapabilities`/`ServerCapabilities`, `initialize` — are a **third**
vocabulary, translated at `crates/mcp`'s boundary. Sharing Hephaestus's internal types does not
eliminate that adapter; it means the adapter's *output* lands in existing structs. That adapter
is the crate.

**"One protocol for everything external" is, today, one protocol for one external thing.** Hooks
— the other half of 2.8's scope — are not in this spec, and the reason is structural rather than
scheduling: a hook that needs to *rewrite a tool call's arguments in place* has no shape in MCP's
vocabulary at all. codex's `with_updated_hook_input()` and claude-code's `updatedInput` are both
that operation, and both are cited in the dossier as things MCP cannot express. So hooks will
share this subsystem's **transport and process-isolation mechanism** and will need **request
shapes of their own**.

> **Answered 2026-09-04, and answered NO on the half this section was most confident about**
> ([hooks.md](hooks.md) §0.1, hooks-plan.md Tasks 1–14). Hooks shipped. They **do** share the
> transport-and-process-isolation *doctrine* — a child process per invocation, a contract at the
> process boundary, no dynamic loading — and they need **zero request shapes of their own**: no
> new protocol method, no new notification, no new `Capability` arm, no new `ErrorData` variant,
> and no dependency on `crates/mcp` (`ALLOWED["hooks"] = {"events"}`). The prediction in the
> paragraph above is therefore **falsified**, and it was falsified in the direction that costs
> this spec the most to say: the reason no new shape was needed is that Hephaestus **adopted**
> claude-code's hook contract wholesale instead of authoring one, and the operation this section
> named as the blocker — argument rewriting — is **not implemented**. `updatedInput` is parsed,
> recorded on `HookSettled.updated_input_ignored`, and warned; hooks.md §13.1 Q5 rules that its
> absence is a pre-registered *result* about this very paragraph rather than a deferral, and
> names the trigger (one real need ⇒ one `JournalEvent`, `ToolArgsRewritten`, not a second
> protocol). So this section's *mechanism* claim survives and its *conclusion* does not: the
> operation MCP cannot express is still one MCP cannot express, and it turned out not to be
> load-bearing for shipping hooks.
>
> **Two corrections this section owes.** (i) The identifier above is **codex's**
> (`codex/codex-rs/core/src/tools/registry.rs:146`, called at `:609`) — the only occurrence in the
> corpus; jcode's hooks have no rewrite capability at all, and the attribution is corrected in
> place above. (ii) It is **not one wire shape end to end**, which is this section's own point
> arriving a second time: a hook's payload is a **fourth** vocabulary, translated at
> `crates/hooks`' boundary exactly as MCP's third one is translated at `crates/mcp`'s, and it
> includes a six-row tool-name table (`bash` → `Bash`, hooks.md §5.4) that the interop
> measurement turns on.

**"MCP-compatible from the start so every MCP server is already a plugin" landed inverted.** 3.6
imagined defining a Hephaestus extension API that MCP servers happen to satisfy. What shipped
speaks MCP itself, and defers defining an extension API until a hook needs something MCP cannot
say. That is a better outcome — one fewer protocol in the world — but it is not what the row
predicted, and 1.7's whole method is that the prediction gets marked.

### 9.3 The amendments this spec requires

Applied by the plan's closure task, listed here so they are decided rather than discovered.

**A. design.md 2.8's Choice cell** gains:

> *Amended 2026-09-01, [mcp.md](design/mcp.md) §9. "One protocol" is a **transport and
> process-isolation** claim, confirmed: JSON-RPC 2.0 over NDJSON, one envelope shape, child
> processes rather than dynamic loading, shared by the client API and by MCP. It is **not** a
> single Rust type vocabulary — MCP's own types are a third vocabulary translated at
> `crates/mcp`'s boundary. Hooks, 2.8's other half, are **not** built: a hook that rewrites a
> tool call's arguments in place (codex's `with_updated_hook_input`, claude-code's
> `updatedInput`) has no MCP shape, so hooks will share this transport and need request shapes of
> their own. That is the trigger for the extension API proper.*

**B. design.md 3.6's Choice cell** gains:

> *Amended 2026-09-01, [mcp.md](design/mcp.md) §9.2. This row read "extension API … MCP-compatible
> from the start so every MCP server is already a plugin". It landed inverted and better: v1 has
> **one** protocol on the extension side, and it is MCP itself — Hephaestus is an MCP client, not
> the author of a second contract MCP servers happen to satisfy. There is no Hephaestus extension
> API today and none is specced; the first one will be defined by hooks, whose needs MCP cannot
> express.*

**C. design.md 4.1's Choice cell** gains, per §4.3 — **appended after the memory item's
"*Activated 2026-09-01, from two directions*" paragraph, as a delta over it**
*(revised after cross-review, 2026-09-01)*:

> *Amended 2026-09-01, [mcp.md](design/mcp.md) §4.3, extending the activation note above. (i) The
> global config directory this row names is live and is `~/.config/hephaestus/`. `$HEPH_STATE_DIR`
> (`~/.hephaestus`) is a **different** directory with a different owner — daemon runtime state,
> whose contents the daemon rewrites — which is why `mcp.json`'s user scope is
> `$HEPH_STATE_DIR/mcp.json`, sitting beside `gateway`'s registry and the approval pin store as
> daemon-read machine state, while user-authored content stays under `~/.config/hephaestus/`.
> Naming both is the point: this row governs one of them. (ii) MCP servers are configured in
> **`.mcp.json`**, not TOML, and at the project root rather than under `.hephaestus/` — because the
> file's entire value is that it already exists in users' repositories and three peer harnesses
> deliberately share claude-code's schema. Format uniformity loses to interoperability exactly
> once, for exactly this file.*

*What this amendment used to say, and why it changed: it claimed the `~/.config/hephaestus/` user
scope "has never existed" and that this row "has been stale about that since" `gateway` landed.
True at `4ef28f1`; false on the tree this spec lands on. [memory.md](memory.md) §2.3 and
[skills.md](skills.md) §3.1 settle the question on the merits and **activate** the row ahead of
this item — skills implementing the global half, memory the project half — so this spec's
contribution is a clarification of which directory is which, not a denial that either exists.
§4.3's second bullet is reworded to match.*

**D. design.md 4.2's crate list** grows by **+1** (eleven → twelve under the endorsed landing
order, *derived* — no sibling in this wave adds a crate; the closure task reads the cell's current
number rather than assuming eleven), gaining
`mcp` (the MCP client, mcp.md §1.1) — the same edit diffs-plan.md Amendment 5 made for `vcs`,
in the sentence that amendment rewrote.

**E. design.md 3.3's tool catalog row** gains:

> *Amended 2026-09-01, [mcp.md](design/mcp.md) §2.2, **appending to whatever this cell's built-in
> roster has grown to rather than restating a count**. MCP adds **exactly two entries and never
> more**: a session with at least one configured MCP server advertises the built-ins plus
> `mcp_search` and `mcp_call`, no matter how many servers are configured or how many tools they
> expose. (Under the endorsed landing order that is eight without MCP and ten with it — *derived*,
> since the todo and memory items each append a built-in ahead of this one, and subagents' `task`
> is `core`-owned and counted by that row's own amendment.) "no web (arrives via extension
> protocol)" is now literally reachable: a web-fetch MCP server is a `.mcp.json` entry, and
> design.md 3.3's refusal to build one into the catalog stands unweakened.*

*Revised after cross-review, 2026-09-01: this amendment opened "Still six tools by default …
advertises **eight**". Both counts are wrong on the tree this spec lands on, and the sentence
would also have overwritten the todo item's own replacement text for this cell — which
todo-plan.md deliberately wrote "to survive either landing order". The delta is the amendment.*

**F. `docs/experiments/README.md`'s "Extension protocol + MCP" row.** Its hypothesis —
*"One subprocess/RPC contract can serve tools, hooks, and MCP servers without per-surface special
cases"* — is **narrowed before testing**, and the narrowing is itself the finding: this slice
tests only the MCP third of it, and §9.2 argues the hook third is not obviously true. The row
splits into "MCP client" (this spec, measured) and "Hooks + extension API" (unstarted, with §9.2
as its opening argument).

*Updated 2026-09-04: "Hooks + extension API" is no longer unstarted. It ran as
[hooks.md](hooks.md) / hooks-plan.md Tasks 1–14 and its result is recorded in that row of
`docs/experiments/README.md`. **The hook third of the original hypothesis is confirmed on the
contract half and the narrowing above is what made it measurable**: one request shape (a JSON
object on a child's stdin), one response shape (an exit code plus optional structured stdout),
zero Hephaestus-specific shapes, zero new wire methods — and an unmodified claude-code hook
script blocking a real `bash` call as the measurement. The split this section made was therefore
the right call for the wrong-sounding reason: not because the hook third would fail, but because
testing it required a different transport, and a row that had merged them could not have said
which half it measured.*

---

## 10. Interactions with the concurrent siblings

Four capability specs are being written in the same wave. **Subagents is the closest**: both
extend the tool roster past six and both want `Policy` to say something new. Named here so the
seams are decided once rather than twice; **this spec writes none of the sibling files, and every
shared file below is the closure task's to touch.**

| Shared seam | This spec's need | Subagents' need | Ruling |
|---|---|---|---|
| **The catalog, and the one site that reads it** | appends `mcp_search`, `mcp_call` after `glob`, config-gated | appends a config-gated `task` tool, from `core` | **Settled by [subagents.md](subagents.md) §8.4(a), §12.1, and adopted here.** `AgentIngredients::catalog()` — a defaulted trait method returning `hephaestus_core::catalog()` — becomes the **single** site the `Preamble` and the `Agent` both read, repairing a latent drift that predates both specs (today `finish_create_session` and `dispatch_submit_turn` read the catalog at two sites that agree by coincidence). **MCP's conditional tools reach the catalog through that method and no other path** — subagents.md §12.1's stated precondition, honoured. **This spec lands the method** (it is fifth in the endorsed order, subagents sixth) and subagents extends it; the two conditions compose, and after both the method returns the built-ins plus the MCP proxy pair when servers are configured plus `task` when subagents are enabled. `catalog_with`'s declaration order is `mcp_search`, `mcp_call`, appended after the last built-in — **`task` is not in it**, because it is `core`-owned and never passes through `crates/tools` at all *(revised after cross-review, 2026-09-01: this row reserved a third `catalog_with` slot for `task` and hedged on who lands the method; subagents.md §12.1 and subagents-plan.md Task 6 settle both)*. Their Preamble-tools-equal-Agent-tools test is run by this plan too |
| **`ToolContext`'s field set** | `mcp: &'a dyn McpOperations` | plausibly a seam to spawn a child session from inside a tool | Both are `*Operations`-family traits defined in `tools`, implemented above. Adding two fields is fine; adding two *mechanisms* is not |
| **`AllowlistPolicy`'s special-cased names** — one today (`BASH_TOOL_NAME`) | `mcp_search`, `mcp_call` → `Ask` (§6.2) | none — subagents.md §5.3 wraps rather than names, and its `NoAsk` decorator "names no concrete `Policy`" | One `AllowlistPolicy`, arms that compose. A second `impl Policy` per capability is the fork design.md 2.5 exists to prevent. **The obligation this spec takes on in return** (subagents.md §12.1 contract 2): `Policy` stays `Box<dyn Policy>`-shaped and wrappable. It does — `AllowlistPolicy` holds its `Arc<dyn McpApprovals>` as a private field and is still returned as a `Box<dyn Policy>` |
| **`Policy::remember` and the pin store** (§6.5) — the workspace's first rule store | writes `(server, tool-definition)` pins | subagents' dossier Q3 asks whether a child inherits the parent's policy; a pin store is where an inherited grant would live | **This spec builds it** (defaulted no-op method, `server`-owned `0600` file). Subagents and the permission-policies experiment are its second and third users, not its co-authors |
| **`JournalEvent`'s `child_spawned` / `child_settled`** | none | its own | Already in `NAMES` before this wave began. This spec appends **one** variant at the end of the list, whatever its length by then, so it cannot collide with a sibling's — the census is a delta on every item's side *(revised after cross-review, 2026-09-01: this said "the 31st")* |
| **A child session's MCP access** | — | its §5.3, §12.1 contract 3 | **Answered by subagents.md, in the safe direction, and this spec adopts the answer.** A child inherits the parent's whole catalog (so it *has* `mcp_search`/`mcp_call`) wrapped in `NoAsk`, which maps `Ask → Deny` carrying the summary verbatim. Composed with §6.2's table: **every unpinned MCP call in a child is denied, with the reason the human would have seen.** The residual — a *pinned* `(server, tool)` is `Allow` and therefore reachable by a child with no human in the loop — is real, is the correct reading of a pin ("this definition may run"), and is stated rather than discovered (§13 Q7). Note this is the **opposite** composition to codex's, which shares MCP by `Arc` *and* hard-codes delegate approval to `Never` |

**The other three siblings, corrected** *(revised after cross-review, 2026-09-01)*. This paragraph
read "skills and memory touch the Preamble's *neighbourhood* … but not the tool roster." That is
right about skills and **wrong about memory**, and it omitted the todo item entirely.

- **todo** appends a built-in (`todo`) to `catalog()` and lands **before** this spec. Its
  todo-plan.md Task 3 amends tools-crate.md §2.1 for its own position.
- **memory** appends a built-in (`memory`) to `catalog()` and also lands before this spec
  (memory-plan.md Task 7, "the seventh catalog entry"). Memory's own plan raises this paragraph as
  half wrong in its cross-check table, and this is the correction.
- **skills** genuinely does not touch the roster — skills-plan.md Global Constraint 7, "no new
  tool" — and shares only the Preamble's neighbourhood.

The consequence for this spec is arithmetic, not structure: **the base catalog is longer than six
when this spec lands, and §2.2's ruling was never about its length** — MCP adds exactly two
conditional entries, appended last, and the built-ins' order and prefix contribution are untouched.
What all three share with this spec is the rule that dynamic content never rewrites the prefix,
which §2.2 obeys by construction.

Two further non-collisions worth naming, since both siblings land first. **Skills takes a second
`Server::handle` purity exception and rewrites CLAUDE.md's paragraph into an enumerated list**
(skills.md §5.2, §13 Amendment 3); this spec's pool IO **appends one entry** to that list rather
than arguing the invariant again. **Memory's §4.2 argues "no field is added to `ToolContext`"**;
§2.5 here adds the struct's first field, and memory's own plan carries the reword ("no field is
added *for memory*") — it is memory's sentence, applied by memory's closure task ahead of this
spec, and this spec touches `memory.md` by zero lines.

---

## 11. Testing

Three layers, mirroring the discipline tui-crate.md §9 set and diffs.md §8 ported.

**Layer 1 — `crates/mcp`, against a real MCP server.** `crates/mcp/examples/fixture_server.rs`
is a real, dependency-free stdio MCP server — `initialize`, `tools/list`, `tools/call`, NDJSON
on stdin/stdout — with argv-controlled misbehaviours: hang past the timeout, exit mid-handshake,
answer non-JSON, answer a `tools/list` larger than a pipe buffer, mutate a tool's schema between
two `tools/list` calls (§6.3's re-ask, provable), and emit stderr chatter. Mocking the transport
would test a fiction; the whole contract is "what a server does."

The suite covers **every `McpStatus` variant** including `UnsupportedTransport` (an HTTP fixture
answering `text/event-stream`) and `Unreachable` (a `command` that does not exist), the
`${VAR:-default}` ladder including the one-server-fails-alone rule, and transport inference
including the `command` + `url` contradiction.

**A CI without the fixture must not silently skip.** diffs.md §8's inversion of the
live-provider-test precedent applies verbatim: those skip loudly because they cost money and need
a key; this has neither excuse.

**Layer 2 — `server`, end to end.** A real `Server` over real pipes, a scripted provider that
issues a real `mcp_search` then a real `mcp_call` against the fixture, and:

- the approval fires (`ApprovalRequested` → `ApprovalDecided` in the log, `Ask` not `Allow`);
- `AllowAlways` writes a pin, and the *next* call is `Allow` with no `ApprovalRequested`;
- mutating the fixture's schema and calling again produces a fresh `ApprovalRequested` **and** an
  `McpServerObserved` whose `pinned != observed` — the §6.3 property, as a test;
- a session with no `.mcp.json` produces a `Preamble` carrying exactly the **base** catalog,
  byte-identical to the golden in the tree this item lands on;
- a session with three configured servers produces a `Preamble` carrying **exactly two more
  entries, appended last** — the same two, whatever those servers expose. §0.1's measurement (4),
  and it is a *difference*, never a total *(revised after cross-review, 2026-09-01: these two rows
  read "exactly six" and "exactly eight"; the todo and memory items each append a built-in first,
  making the pair eight and ten under the endorsed order, derived)*;
- a configured-but-dead server produces `mcp_search` output naming it and its reason, and the
  turn completes.

**Layer 3 — the gate, adversarially.** One test that is not about MCP and must not be dropped:
a scripted provider issuing an `mcp_call` against a `Policy` that returns `Deny` produces a
`Synthetic` `ToolResult` and **no connection attempt** — asserted by the fixture server never
having been spawned. That is Global Constraint 18 as an observation about a process table rather
than a claim about a call graph.

**One assertion that is not a test of this subsystem:** `SurfaceEvent::VARIANTS == 5` and
`surface_set_is_closed` unchanged, re-asserted in the closure task.

---

## 12. Worked example

`.mcp.json` at the project root:

```json
{
  "mcpServers": {
    "fetch":  { "command": "uvx", "args": ["mcp-server-fetch"] },
    "linear": { "url": "https://mcp.linear.app/mcp",
                "headers": { "Authorization": "Bearer ${LINEAR_TOKEN}" } }
  }
}
```

`LINEAR_TOKEN` is unset in the daemon's environment. The session's `Preamble` carries the built-in
catalog **plus exactly two**; no server has been contacted, and no child exists.

*The trace below shows the six built-ins this spec was written against, for legibility. It is
illustrative, not a census: by the time this item lands, the todo and memory items have each
appended one built-in, so the real list is longer at both ends of the `mcp_search`/`mcp_call` pair.
The point of the trace is the **delta of two and the ordering**, both of which are unaffected
(revised after cross-review, 2026-09-01).*

```
 …   Surface(Preamble { tools: [read, write, edit, bash, grep, glob, mcp_search, mcp_call] })
 …   Surface(UserMessage { "what's on the roadmap page?" })
 …   Surface(AssistantMessage { calls: [mcp_search { query: "fetch url" }] })
 …   Journal(ToolCallDispatched { call: "c1", name: "mcp_search" })
 …   Journal(ApprovalRequested { call: "c1", summary: "run MCP server `fetch`: stdio,
        `uvx mcp-server-fetch`, no env; fingerprint 9a1c…" })
 …   Journal(ApprovalDecided   { call: "c1", decision: AllowAlways })
 42  Journal(McpServerObserved { server: "fetch",  status: Ready { tools: 1, … },
        observed: 9a1c…, pinned: None, tools: [{ name: "fetch", fingerprint: 41be… }] })
 43  Journal(McpServerObserved { server: "linear",
        status: Disabled { reason: "LINEAR_TOKEN is unset" },
        observed: 0c77…, pinned: None, tools: [] })
 …   Surface(ToolResult { call: "c1", body:
        "fetch · fetch — Fetch a URL and return its contents as markdown\n"
        "{\"type\":\"object\",\"properties\":{\"url\":{…}},\"required\":[\"url\"]}\n"
        "\n"
        "fetch: ready (1 tools) — mcp-server-fetch 0.6.2\n"
        "linear: disabled — LINEAR_TOKEN is unset" })
 …   Surface(AssistantMessage { calls: [mcp_call { server: "fetch", tool: "fetch",
        args: { url: "…" } }] })
 …   Journal(ApprovalRequested { call: "c2", summary: "fetch · fetch — url: https://… ;
        fingerprint 41be…" })
 …   Journal(ApprovalDecided   { call: "c2", decision: AllowOnce })
 …   Surface(ToolResult { call: "c2", body: "# Roadmap\n…" })
```

Three things this trace is chosen to show. **`linear` was never contacted** — an unset variable
disabled it at config load, and the model was told so in prose rather than discovering it through
a timeout. **The `fetch` child was spawned by `mcp_search`'s `execute`, after `gate` returned
`Proceed`** — which is why the approval at `c1` names a *server definition* and the one at `c2`
names a *call*. And **`AllowAlways` at `c1` pinned the server**, so the next session's
`mcp_search` is `Allow` and spawns without asking — until somebody edits `.mcp.json`, at which
point the fingerprint moves and it asks again.

---

## 13. Open questions

**Q1 — What happens to a pin when the *harness* changes what it fingerprints?** §6.3's canonical
byte string is a code artifact. Adding a field to it silently invalidates every pin in every
user's store — which fails in the safe direction (everything re-asks) but with no explanation.
Open: whether the store carries a fingerprint-scheme version, and whether a scheme bump should
say so in the `Ask` summary rather than looking like a server mutated.

**Q2 — Who prunes `mcp-approvals.json`?** Pins accumulate forever, including for servers long
since deleted from every `.mcp.json`. Same shape as diffs.md Q3 (`refs/hephaestus/`), and the
same standing instinct — deletion is the user's, with an editor. Open: whether an unreferenced
pin should expire, and whether expiring one counts as revoking a decision a human made.

**Q3 — Is `mcp_search`'s ranking good enough to be worth being a ranking?** Substring hit over
name and description, capped at `MAX_SEARCH_RESULTS`. hermes tiers by *listing cost* against
catalogs of ~3,300 tools; against two servers with four tools, ranking is theatre. Open at the
first catalog large enough to need it, which is also §13 Q6's measurement.

**Q4 — Should an MCP status affordance have its own capability?** §8.2 rules no, because
`Capability` gates methods and this subsystem adds none. But `Diffs` got one, and a client that
wants to grey out an "MCP servers" panel on a build without the crate has no test to run. Open,
and the honest framing is that it is a question about what `Capability` *is* rather than about
MCP.

**Q5 — Non-UTF-8 output from a server.** A stdio child may write invalid UTF-8 on stdout inside a
JSON string, or on stderr. v1 converts lossily and does not say so — the same gap diffs.md Q7
records for git's paths, in the same words, for the same reason, and it is recorded here rather
than solved so it is counted twice rather than forgotten once.

**Q6 — The measured cost of a handshake, and the constants that depend on it.**
`MCP_HANDSHAKE_TIMEOUT`, `MCP_CALL_TIMEOUT`, `MAX_SEARCH_RESULTS` and `MAX_MANIFEST_TOOLS` all
carry `PROVENANCE: NONE`. The measurement is real servers over real use: p50/p99 of `initialize`
+ `tools/list` for an `npx`/`uvx`-launched server (which may install on first run — a first
handshake can be tens of seconds, and if that is true then a timeout is the wrong mechanism and a
first-run warm-up is the right one). Until measured, none may be cited as validated.

**Q7 — A subagent's MCP access — narrowed, not open.** [subagents.md](subagents.md) §5.3's
`NoAsk` decorator (`Ask → Deny`, summary carried through) composed with §6.2's table means every
**unpinned** MCP call in a child is denied with the reason a human would have seen — fail-closed,
and the opposite of codex's composition (share MCP by `Arc`, hard-code delegate approval to
`Never`). What remains open is the residual: a **pinned** `(server, tool)` is `Allow` and is
therefore reachable by a child with no human in the loop. That is the correct reading of a pin
("this definition may run"), but it means a pin granted while watching one session is spent by
another, unwatched one. Open: whether a pin should carry a scope, and whether "granted at depth
0" is a scope worth having.

**Q8 — The ungated `log/events` / `stream/subscribe` schema gap, inherited.**
protocol-amendments-gui.md §6's correction found these two paths hand a client older-schema
bodies with no version signal. This bump is additive so nothing misreads today — but this is now
the **third** consecutive additive bump relying on that, and the first non-additive one turns a
refusal into a silent misread. Counted here so the streak is visible.

**Q9 — Should Hephaestus also be an MCP server?** Two harnesses invert the direction (openclaw's
`openclaw mcp serve` plus two ACP bridges; hermes's `mcp_serve.py`), and t3code is *only* a
server, exposing a browser toolkit to whatever agent drives it. The machinery is mostly present:
`server::transport::serve` already speaks JSON-RPC over NDJSON, and `gateway` already has a
listener and an auth fence. Open, and deliberately not opened here — it is a different problem
wearing the same protocol.

**Q10 — Does the TUI show MCP status?** `crates/tui` is predicted to change by zero lines (§8.3),
which means it silently ignores `McpServerObserved` — honest, and asymmetric with the web client
in exactly the way diffs.md Q10 already recorded for `WorkspaceSnapshotted`. The second row of a
`NOT_PORTED` table pointing the other direction, and the first evidence that the asymmetry is a
pattern rather than an incident.

---

### 13.1 Disposition at closure (2026-09-03, mcp-plan.md Task 17)

Read against the shipped code, not against this spec's intentions. **Ten open at the start; two
closed, one narrowed to a recorded residual, seven still open.**

- **Q1 (fingerprint-scheme versioning)** — **open**, deliberately. `PinRecord` carries no scheme
  version; adding one was named in mcp-plan.md's own "open questions this plan does not answer"
  as a thing a task must raise rather than decide, and no task decided it.
- **Q2 (who prunes `mcp-approvals.json`)** — **open**. `PinStore` has `pin` and no delete of any
  kind; nothing expires.
- **Q3 (is `mcp_search`'s ranking worth being a ranking)** — **open**, and unchanged by anything
  measured here: the fixture exposes a handful of tools, which is exactly the size at which
  ranking is theatre. It reopens with Q6, at the first real catalog.
- **Q4 (should an MCP status affordance have its own capability)** — **CLOSED, as ruled**.
  `Capability`'s arm count is **12** at both ends of this item (`Skills` was the twelfth, and it
  is skills'); this item added none, and §8.2's argument survived contact with a working client:
  `Capability` gates methods, this subsystem adds none, and `Capability::EventStream` already
  carries `McpServerObserved`. The question about what `Capability` *is* remains, and it is
  gateway/protocol's, not this spec's.
- **Q5 (non-UTF-8 output from a server)** — **open**, and still unsaid: conversion is lossy and
  nothing reports that it happened.
- **Q6 (the measured cost of a handshake)** — **OPEN, and it is the one this record insists
  cannot be closed here.** `MCP_HANDSHAKE_TIMEOUT`, `MCP_CALL_TIMEOUT`, `MAX_SEARCH_RESULTS` and
  `MAX_MANIFEST_TOOLS` still carry `PROVENANCE: NONE` in `crates/mcp/src/constants.rs`, and they
  must: the measurement is p50/p99 of `initialize` + `tools/list` for `npx`/`uvx`-launched
  servers over ordinary use, and a fixture that answers in microseconds is not that. A number
  produced from `crates/mcp/examples/fixture_server.rs` would be manufactured provenance, which
  Global Constraint 10 exists to prevent. One datum the fixture *did* produce is recorded because
  it is about the harness rather than about any server: a hung `--hang` fixture takes exactly
  `MCP_HANDSHAKE_TIMEOUT` (15s) to give up, and `StdioConnection`'s `Drop` reaps the child — so
  the timeout mechanism works; what is unmeasured is whether 15s is the right number.
- **Q7 (a subagent's MCP access)** — **narrowed to its recorded residual, not closed.**
  subagents.md §5.3's `NoAsk` ships (`crates/core/src/policy.rs`), it maps `Ask → Deny` carrying
  the summary verbatim, and its `remember` is an **explicit** no-op with its own argument — so
  every *unpinned* MCP call in a child is denied and no child can create a pin. The residual is
  unchanged and unruled: a **pinned** `(server, tool)` is `Allow` and is therefore reachable from
  an unwatched child. Neither spec has ruled whether a pin should carry a scope.
- **Q8 (the ungated `log/events` / `stream/subscribe` schema gap)** — **open, and the streak is
  longer than the three this question counted when it was written**: `events::SCHEMA_VERSION`
  reached 4 with todo, 5 with skills and 6 with this item, each additive, each relying on the
  same property. This bump is additive too, so nothing misreads today; the first non-additive one
  turns a refusal into a silent misread.
- **Q9 (should Hephaestus also be an MCP server)** — **open, and deliberately not opened here.**
- **Q10 (does the TUI show MCP status)** — **CLOSED, in the direction §8.3 predicted.**
  `crates/tui` changed by **zero lines** from this item, so it ignores `McpServerObserved`
  entirely while `web/src/ui/Transcript.tsx` renders it. The asymmetry is now a **pattern rather
  than an incident** — this is its second instance after diffs.md Q10's `WorkspaceSnapshotted` —
  and whoever writes the reverse-direction `NOT_PORTED` table gateway/web-client.md §9 lacks has
  two rows waiting for it.

### 13.2 Follow-ups the implementation left, recorded rather than resolved

These are not open *questions*; they are known, located debts. Each names its file so the next
item does not have to re-find it.

1. **`core::policy::AllowlistPolicy::remember` is a no-op, and the write half lives in `server`.**
   `crates/server/src/mcp_pins.rs`'s `PinningPolicy` wraps `AllowlistPolicy` and carries the
   pin-store writes, because `core`'s `McpApprovals` seam exposes only the read side (§6.5,
   §6.6). This is a working seam, not a defect — but it means the sentence "`AllowAlways`
   persists" is true of the *composed* policy and false of `AllowlistPolicy` alone, and a reader
   of `core` sees only the no-op. Whoever gives `core` a rule store of its own collapses the
   wrapper; until then the wrapper is the design, and core-crate.md §6 says so.
2. **`crates/server/src/mcp_pins.rs` hand-copies `crates/gateway/src/registry.rs`'s directory and
   file checks, and that duplication is STANDING — decided here, not deferred again.**
   `PinStore::open`'s symlink / non-directory / permission-bits / owner checks are the same four
   `open_daemons_dir_once` and `discover` already implement for `daemons/<key>.json`
   (gateway-crate.md §6.7). mcp-plan.md Task 11 asked for reuse and could not have it: `gateway`
   depends on `server`, so `ALLOWED["server"]` gaining `"gateway"` would be a **cycle**, and
   extracting a shared crate was in no task's file list. Task 17's ruling is to **record it as a
   deliberate, cited copy with the reason, not to call it resolved and not to leave it looking
   like an oversight**: the module's own doc comment carries the citation, and the trigger for
   extracting a fourth crate (`events`-only, no `hephaestus_mcp`/`hephaestus_core` types) is the
   day a **third** consumer needs the same checks. Two copies that cite each other are cheaper
   than a crate; three are not.
3. **`RediscoveringNoProviders::with_mcp` — RESOLVED.** The provider-less production ingredients
   type had no MCP constructor when Task 15 closed, so a daemon started with `--mcp-config` on a
   provider-less build silently had no pool. The closeout commit `6d249cb` added it, sharing the
   same bundle-opening path `LiveIngredients::with_mcp` uses. Recorded because it was raised as a
   follow-up and a reader will look for its disposition.
4. **The post-turn `McpServerObserved` append was written as a Global Constraint 9 violation and
   rewritten before it landed** (mcp-plan.md Task 14, recorded at that task's closeout). The
   first draft called `Pool::roster` from `dispatch_submit_turn` **after** `agent.run_turn`
   returned — a live MCP round trip with no `Tool::execute` on the stack, i.e. exactly the
   un-gated round trip Constraint 9 (core's Global Constraint 18, restated) forbids, and one that
   would have needed a *second* entry in CLAUDE.md's dispatch-thread IO exception list rather
   than the one this plan budgeted. The shipped version captures each `roster` call's own
   `ServerEntry` **inside `mcp_search`'s already-gated `Tool::execute`** (`ObservingMcp`,
   `crates/server/src/mcp_ops.rs`) and the post-turn block does zero IO of its own. The cost of
   the honest version is a recorded gap: a server touched only via `mcp_call` has no captured
   entry and is observed the next turn an `mcp_search` rosters it.
5. **`mcp_call`'s policy check contacts the server before any Allow/Ask/Deny answer exists —
   LANDED in `50f52f6`.** (found while writing Task 16's Layer-3 proof). `PinStore::current_fingerprint(server,
   Some(tool))` calls `Pool::roster(Some(server))` unconditionally — a real connection attempt —
   because a tool's *current* schema is only knowable by asking. The server-level check
   (`tool: None`, the `mcp_search` path) hashes the already-resolved `ServerSpec` and touches
   nothing. Two consequences, both real: (i) §11's never-spawned proof is written against
   `mcp_search`, and `mcp_call`'s equivalent follows the repair — an earlier draft of the test
   drove `mcp_call`, took the full 15s handshake timeout, and passed only because
   `StdioConnection::drop` reaped the hung child before the process-table scan ran, which is a
   false-negative-shaped pass rather than a proof; (ii) it sits uneasily with Constraint 9, since
   the round trip happens inside `Policy::decide` rather than inside a `Tool::execute` — the
   spawn is still bounded by the gate's own call, but "nothing runs before approval" is not
   literally true of a denied `mcp_call` the way it is of a denied `mcp_search`. **Shipped
   semantics:** a tool-level `McpApprovals::status` never connects — it answers off the in-turn
   `ServerEntry` `ObservingMcp` captured during this turn's `mcp_search`, else a stored pin
   matched by `(server, tool)` name, else `Ask` off the server-level fingerprint alone; the one
   remaining connecting arm is `current_fingerprint`'s tool-level branch, kept for
   `PinningPolicy::remember` alone after an operator's own `AllowAlways` — a standing, flagged
   exception, not a further closure.
6. **`PinStore::open` refuses the `0755` state directory `crates/cli` creates — LANDED in
   `50f52f6`.** (found in Task 16). `PinStore::open` rejects a containing
   directory whose mode has any group/other bit (`mode & 0o077 != 0` →
   `DirectoryReason::TooPermissive`), mirroring gateway's `LoosePermissions` ruling — refused,
   not repaired. But `crates/cli/src/main.rs`'s state-dir resolution creates `$HEPH_STATE_DIR`
   with plain `create_dir_all`, i.e. at the process umask (`0755` on an ordinary machine), and
   only `daemons/` beneath it is created explicitly at `0700`. So on a fresh machine the pin
   store is unopenable until the user chmods the directory. The fix belongs on the `cli` side
   (create the state dir at `0700` the way `daemons/` already is), not in the refusal. **Shipped
   semantics:** `cli` now runs `ensure_pins_dir_is_owner_only` before `PinStore::open` (create at
   `0700`, chmod a loose plain directory, never a symlink or foreign dir), wired once in
   `server_for` when an MCP config is present; `PinStore::open`'s own refusal is unchanged.

---

## 14. Settings-managed servers and live reload (2026-10-05)

The user's ruling, 2026-10-05, in its own words:

> **"MCP servers in Settings."** The app's Settings sheet lists configured MCP servers and adds,
> edits and removes servers in the user-scope file `$HEPH_STATE_DIR/mcp.json` (default
> `~/.hephaestus/mcp.json`). Nothing about any particular server is built in; the harness never
> starts or manages a server's backing service; the model finds configured servers only through the
> existing `mcp_search`/`mcp_call` pair.

Three consequences fall out of that last sentence and are the shape of everything below. **No server
is special**: the method takes a name and a definition and knows nothing about what either means.
**The harness is not a service manager**: `npx -y some-mcp-server` is a command line the daemon
runs lazily, as §5.1 already says, and whatever backing service that server talks to is the user's
to run. **The model's
interface is unchanged**: §2.2's pair, whatever the servers are. What is new is a way for a person
to change the file while the daemon runs (§14.1–§14.3) and a daemon that notices (§14.5).

*One sentence of context, because it decides whether `npx …`-style commands work from the app at
all:* the Mac app now gives the daemon the login shell's `PATH` (mac-app.md §5.1, 2026-10-05), so a
`command` of `npx`, `uvx` or `docker` resolves when the app is launched from Finder, where the
inherited `PATH` is launchd's and holds none of them.

### 14.1 The method, and its version cost

`mcp/servers` is one daemon-level, session-less method whose params are an `action`-tagged enum:
`list`, `save` (a `name` and a `server`), `remove` (a `name`). Every action answers
`Response::McpServers { path, servers }` — the absolute path of the user-scope file and the whole
roster — so a `save` or `remove` is answered exactly like the `list` that runs right after it and a
client re-renders from the answer, never merging into its own copy. It joins the standing
`Capability::Models`, as `models/list` and `websearch/key` did, rather than adding an arm.

**§8.2's "no method" ruling still stands, and is not what this overturns.** That ruling answered a
live *status* view — `mcp/status` — and held that status rides `stream/event` (`McpServerObserved`)
because a `JournalEvent` fans out and rehydrates for free. This method *edits configuration*: a
different job, with no event to ride and no session to put one in.

Cost, as deltas: `PROTOCOL_VERSION` 24 → 25; `Request::METHODS` **+1**, `Response::VARIANTS`
**+1**, `Notification::METHODS` **+0**, `Capability` arms **+0**, `ErrorData::VARIANTS` **+0**;
`events::SCHEMA_VERSION` **+0** and `DB_SCHEMA_VERSION` **+0** — a server definition is a line in a
file, never an event and never a row; no new crate and no new dependency.

### 14.2 Save and Remove

`save` and `remove` edit the **user-scope file only**. The project's `.mcp.json` and a
`--mcp-config` file are the user's own, and no method of this daemon writes them.

**Validation.** Each refusal is one line and writes nothing:

- `name`: 1–64 characters from `[A-Za-z0-9_-]`.
- Exactly one of `command` (non-blank after trimming) or `url` (starting `http://` or `https://`).
  A blank value of either counts as absent, so a form that sends an empty field for the transport it
  is not using still saves.
- A command server has no `headers`; a URL server has no `args` and no `env`.
- `env` keys match `[A-Za-z_][A-Za-z0-9_]*`. Header names are 1–128 visible ASCII characters with no
  `:`.
- A `null` value for a key not already stored in that user-scope entry is refused — *"no saved value
  for FOO; type one"*. `null` is the wire's way of saying "keep what is stored", which is how an
  edit leaves a token it cannot show (a response never carries one, §14.6) untouched.
- `remove` of a name that is not in the user-scope file is refused, saying which other scope
  defines it, if one does ("it is defined in the project file (…), which Settings does not edit").
  `remove` does **not** check the name's syntax: a hand-written file may hold a name `save` would
  refuse, and Settings must still be able to take it out.

**The file.**

- The user file is read as a JSON value. A missing file is `{"mcpServers":{}}`. A file that does not
  parse, or whose top level or `mcpServers` is not an object, is refused — *"<path> is not valid
  JSON; fix or delete it"* — and **the daemon never overwrites a file it cannot read**: it is left
  byte for byte as it was. (One refusal beyond the list in the ruling, added at implementation: a
  file that is valid JSON of the right outer shape but holds an entry the loader cannot type — a
  `command` that is a number — would make the loader drop the whole file, so a server saved beside
  it would never run. It gets its own sentence, "…has a server entry the loader cannot read; fix or
  delete it", and is refused the same way.)
- `save` replaces `mcpServers[name]` **whole**, with `{"command", "args", "env"}` or `{"url",
  "headers"}`: the members sent are exactly what is stored, except that a `null` value takes the
  value already stored for that key. §4.2's whole-replacement rule, applied one level in: nothing of
  an old entry survives that the request did not name. `${VAR}` text is stored as typed; the loader
  expands it (§4.4).
- `remove` deletes `mcpServers[name]` and nothing else. Every other server and every other
  top-level member is kept as the value it was. (A rewritten file lists its keys alphabetically —
  this workspace does not enable `serde_json`'s `preserve_order`, as `credentials.json` also records
  — and is pretty-printed, because a person reads it.)
- **The write is atomic**: a `0600` scratch file in the same directory, synced, renamed over the
  target — the one writer `credentials.json` already used, extracted rather than copied
  (`crates/server/src/credentials.rs`'s `write_private_file`). The result is `0600` whatever the
  umask or the old file's mode was; a missing state directory is created `0700`. A `mcp.json` that
  is a symlink — a dotfiles setup — is written *through*: the file it points at is replaced
  atomically and the link stays a link; a link that points nowhere is replaced by a regular file.

### 14.3 List

`list` reports **every entry of every scope** — user `$HEPH_STATE_DIR/mcp.json`, project
`<cwd>/.mcp.json`, flag `--mcp-config PATH` — sorted by name and then by scope, user, project, flag.
For each name the highest scope's entry is in effect (§4.2) and each lower entry carries
`overridden_by`: the highest scope that defines the name. Settings shows what a higher scope is
hiding as well as what is in effect, which is why a hidden entry is listed at all.

`problem` is the resolver's own reason — `McpStatus::Disabled { reason }` from the existing
`resolve`, reached through `load` — for the entry **in effect**: an unset `${VAR}`, both or neither
of `command` and `url`, a `"type"` that disagrees with the transport. It is `None` for a healthy
entry and **always `None` for an overridden one**, which runs nothing. `path` is the absolute
user-scope path whether or not the file exists.

A project or flag file that does not parse contributes no entries, as it contributes no servers to
the loader. A user file that exists and cannot be used makes `list` refuse with §14.2's sentence, so
Settings can show the user which file to fix instead of an empty list.

### 14.4 One read, three answers

`hephaestus_mcp::config::Snapshot` is the three scope files read **once**. `Snapshot::resolve` is
`load`'s own body, `Snapshot::entries` is `list`'s per-scope view (names of `env` keys and headers,
never their values — the values are dropped where the entry is built), and `Snapshot::check` is the
hard-stop test startup always made, moved out of `crates/cli` so that startup and a reload make one
check rather than two that could drift. All three work from the same bytes, so a file that changes
mid-call can never make a config disagree with the bytes a caller remembers it was built from. `==`
on two snapshots is "no file changed".

### 14.5 Live reload

**Before this**, `cli` loaded the config once at daemon start and a saved change waited for a
restart. **Now** the daemon re-reads the three scope files **when a session is created and when a
turn starts**. If any file's bytes changed since the last load it builds a new pool from the new
config; if nothing changed, nothing is rebuilt. It compares bytes, not modification times, so a
save that lands inside the clock's resolution is seen and a `touch` is not a change.

- **A session created after a change gets the new set** — including the `mcp_search`/`mcp_call`
  pair when the daemon previously had no servers. **An open session keeps its tool list**: its
  `Preamble` was written when it was created. This is exactly how `websearch` already behaves
  (`LiveIngredients::catalog_features`: "a session already open keeps the `Preamble` it has") and it
  is the same mechanism — one function that `catalog()` and `build()` both read, evaluating a live
  fact *now* (§14.7 records the one place `build()` reads it differently, and why). But an open
  session's **next turn uses the new pool**: the turn-start read (`AgentIngredients::mcp`, called
  once per turn by `Server::turn_seam_inputs`) hands it the bundle in force then.
- **If every server is removed**, new sessions get no pair, and an open session that has the pair
  gets a bundle over an empty pool, so `mcp_search` answers *"No MCP servers are configured"* rather
  than failing with an unknown tool.
- **One pin store per daemon per file stays true** (webfetch-plan.md Global Constraint 18). The
  existing `PinStore` is **rebound** to the new pool and server map — `PinStore::rebind` — and never
  reopened: the pins already recorded, the one `Mutex` and the one writer all carry across. A daemon
  that started with no servers has a host-pin-only store; the first non-empty config rebinds that
  same store. A daemon with no store at all (its directory could not be prepared) does no reload and
  says so once; its settings are still listed and edited, and take effect at the next start.
- **A turn already running keeps the adapter it started with.** The old pool's server processes stop
  when its last holder drops it.
- **A file that does not parse keeps the last good config** and logs one line; the same bad bytes
  are not logged again, and restoring the bytes the config was loaded from is "nothing changed" and
  rebuilds nothing. **Startup keeps its own hard stop** — a daemon does not start over a broken
  file; it merely refuses to be broken by one.
- **`cli` builds the source before it loads the startup config** (`McpSource::new` reads the three
  files, and that read is the baseline the first reload compares against), so an edit that lands
  between the two differs from the baseline and the first reload picks it up rather than losing it.
- **Pins stay fingerprints of a definition** (§6.3), so an edited server is asked about again, and a
  removed one is `Unknown`, which also asks. **A reload approves nothing**, and anything ambiguous
  answers `Ask`/`Unknown`, never `Allow`. A rotated secret is not an edit — values were never in a
  fingerprint (§6.3) — and does not re-ask.

**Where it runs.** On the dispatch thread: `session/create`'s catalog read and `turn/submit`'s
seam read each cost three small file reads and a byte comparison when nothing changed. That is a
new entry in `dispatch.rs`'s list of narrow dispatch-thread IO exceptions (its module doc's "fourth
exception"), together with `mcp/servers`' own reads and its one atomic write. A changed config adds
no IO there beyond those reads: the new pool is built lazily and a server process is spawned, as
before, inside `mcp_search`/`mcp_call` on a turn thread.

### 14.6 Secrets

`env` and header values are only ever written to the file. They arrive as `SecretString`s, so no
`Debug` rendering of a request can hold one, and **no event, log line, error string or response ever
does**: the roster carries key *names*, so there is no member a value could ride in, and every
refusal is a fixed sentence plus a validated name, a key or header name, or a path. A name or key
that failed its own syntax check is never quoted back, since a secret pasted into the wrong field
would be. `Snapshot` holds file bytes and prints sizes, never content. A value goes in and never
comes back out — the rule `websearch/key` holds for the search key.

### 14.7 Two decisions worth reading, and what is left

**`build()` may offer more than `catalog()`, in one case, on purpose.** Both read
`catalog_features()` (Constraint 24), whose `mcp` flag is "the config has servers right now" — the
fact a *new* session's Preamble is built from. `build()`, which constructs the `Agent` of a turn,
ORs in one more: "the daemon has had a bundle at all". Without it, removing the last server would
make a still-open session's `mcp_search` — announced in the Preamble it was created with — fail as
an unknown tool, where the ruling says it answers with no servers. The difference runs one way only
(the Agent may have a tool no Preamble announced; it never lacks one a Preamble did), so the
drift Constraint 24 exists to close — a tool that runs without having been announced to the model
that calls it — cannot arise from it: a model does not call a tool it was never told of, and if one
did, the call would answer "no servers". With a config that has servers, the two lists are
identical, and a test pins both that and the single exception.

**What is not closed here.**

1. `PinStore`'s by-name tool-level check (`matches_a_stored_pin`, §13.2 item 5) trusts a stored
   `(server, tool)` pin without recomputing anything. That predates this section and is unchanged,
   but Settings makes it easier to meet: an edited server's tool pin still answers `Pinned` for an
   `mcp_call` with no `mcp_search` earlier in the same turn, until a later `mcp_search` observes the
   server's new definition and asks (§6.3's lazy re-verification). The server-level check — what
   `mcp_search` asks — re-asks on every edit.
2. A turn running while the config changes records its post-turn `McpServerObserved` against the
   store's *new* definitions. Rare, and at worst a skipped or differently-fingerprinted observation.
3. Neither the project file nor a `--mcp-config` file is ever edited by the daemon, so a server
   defined only there is listed and cannot be removed from Settings; the refusal says where it is.
4. The reload compares the three files' bytes. A daemon launched with a `--mcp-config` path that
   later moves or disappears sees that file vanish as a change, and its servers with it.

---

## 15. The model's MCP tool catalog (2026-10-05)

The user's ruling, 2026-10-05, in its own words:

> **"when we register the tool, the model should have knowledge which tool are available. So even I
> did not tell it, the model should know"**

**What prompted it, measured.** A live session against a local model (qwen3.8 through Ollama) had
the `mcp_search`/`mcp_call` pair and a configured web-search MCP server, and was asked to search the
web to check a fact. The model never called `mcp_search`. It guessed URLs with `webfetch`, five
times, because nothing it had been given said a search tool existed: `mcp_search`'s fixed
description (§2.5) says only that it searches "the tools exposed by configured MCP servers", which
names none of them. §2.3 priced the pair at "one extra round trip" and assumed a model that knows to
make it; for a model that does not, the cost was the whole capability.

What this section decides is therefore not *whether* the model is told but *how*, inside the rulings
already made: §2.2's — nothing per-server enters the Preamble or the system prompt — stays exactly as
written (§15.3), the approval gate does not move, and the daemon still starts nothing a person has
not approved (§15.1).

### 15.1 The roster cache, and the warm-up that fills it

`McpLive` (§14.5) keeps, per configured server, **the last tool list the daemon saw**: each tool's
name, description and input schema. Entries are keyed by server name, remember the *definition*
they were learned under (`mcp::fingerprint::server_bytes` — transport, command, arguments and the
names of the variables and headers, never a value, §6.3), and are **dropped when that server's
definition changes or the server is removed**. A reload keeps an entry whose definition did not
change and drops the rest. Two things fill it.

**A background warm-up.** After the startup load, after every reload, and at `session/create` for
any trusted server that has no entry or a failed one, a thread asks the daemon's own pool for that
server's roster (`Pool::roster(Some(name))`), so the process it starts stays up and is the very one
`mcp_call` finds later. It is bounded by the existing handshake timeout (15 s, `mcp::constants`), it
runs on one thread named `mcp-warm-up` and never on the dispatch thread, and **`Server::handle`
never blocks on it**: `session/create` claims the work under a lock and returns. A failure is
recorded as a one-line reason and **retried only at the next `session/create` or reload** — there is
no timer, no loop, no backoff. A reload cancels the warm-ups still running against the pool it
replaced (each carries a ticket, and a late answer from a cancelled ticket is dropped), so an old
pool's answer cannot overwrite the new configuration's.

**Every roster a turn's own `mcp_search` fetched.** `ObservingMcp` already gathers each roster call's
`ServerEntry` for the post-turn `McpServerObserved` loop (§6.3); the same entries are handed to the
cache after the turn, from the dispatch thread on the inline path and from the turn thread on the
threaded one. They are taken only when the turn ran against the pool still in force — a reload that
landed mid-turn leaves what the turn saw about a pool that is gone.

**Who may be started — *trusted* servers only.** A server is trusted when it is defined at the **user
scope** — `$HEPH_STATE_DIR/mcp.json`, which the person put there, from Settings or by hand — or
when it is a project or `--mcp-config` server whose **server-level pin answers `Pinned`** (the
question `mcp_search` asks, §6.2, which only hashes the resolved definition and connects to
nothing). Trust is read from the entry *in effect*: a user entry that a project entry shadows is
judged as the project entry. **An untrusted server — a repository's `.mcp.json` nobody approved — is
never started by the warm-up**, which is today's rule that nothing runs before an approval, kept
whole; and a tool list an untrusted server happened to give a turn the user approved once is not put
in front of the model unasked either (the catalog asks again, §15.2).

**This amends mcp-plan.md's Global Constraint 9, for one call.** The constraint — *every MCP round
trip happens inside a `Tool::execute` that `core::step` dispatched after `orchestrator::gate`
returned `Proceed`* — is unchanged for everything except the warm-up's `tools/list` of a trusted
server: a thread the daemon starts, outside any tool call, which spawns the user's own configured
process (or POSTs to the user's own configured URL) and reads its tool list. **The user's own
configuration is the consent**: they wrote the server into their user-scope file, or approved it,
and nothing in the warm-up goes beyond what the first `mcp_search` of the first turn would have asked
of the same server. What the amendment does not touch: no `tools/call` is ever made outside the gate,
the pin store gains no write, and `crates/mcp` is as blind to the rule as before — it is `server`'s
one thread, over `Pool::roster`. mcp-plan.md's Global Constraint 7 ("a task that adds a thread here is
a defect") is about `crates/mcp`'s own invariant — no async runtime, no background poller, §3.4 — and
is read the same way: the warm-up is a bounded, one-shot thread per trigger in `server`, neither a
poller nor a retry ladder, and it is spawned by the ingredients' `McpLive`, not by `Server::handle`,
so every ingredients test double keeps the pure `handle` it had. Both constraints carry a pointer to
this paragraph.

### 15.2 The message

On a session's **first turn**, when that session's tool list has the `mcp_search`/`mcp_call` pair,
the daemon adds **one** prelude message (`PreludeInjection`, the mechanism `dispatch_submit_turn`
already uses for the skills catalog), origin `UserOrigin::Synthetic`: harness-generated, and
`project()` never branches on origin, so the model sees an ordinary user message. It takes the slot
**right behind the skills catalog** and ahead of any expanded skill body, the hook's context and the
human's own content — `SkillExpanded.slot` already counts it, being `injections.len()` at its own
push. It is rendered from the cache **at that moment, without waiting**:

```
<available_mcp_tools>
MCP servers the user configured add these tools. Call one with mcp_call {"server": …, "tool": …, "args": {…}}; mcp_search shows a tool's full input schema. Each call is approved like any other tool call.
- fixture/add(a, b): Add two numbers and return their sum.
- fixture/echo(text): Echo back the given text.
- repo-tools: not started (this project's .mcp.json, not approved yet); mcp_search lists its tools.
</available_mcp_tools>
```

(That is the block `crates/server/tests/mcp_catalog_e2e.rs` renders, verbatim, from a daemon with the
fixture server at the user scope and an unapproved one at the project scope.) The other states a
server can be in each take one line: `- name: starting; mcp_search lists its tools.` (trusted, first
listing not landed), `- name: unavailable (<reason>).` (failed to start, did not answer, or its
configuration does not resolve — the reason is the loader's or the pool's own, one line) and
`- name: no tools` (it answered with none).

**Once per session, and a submission that fails before the prelude does not count.** The guard is
read off the session's own log and is **not a flag**: the message is due when the session's
`Preamble` offers both proxy tools and *no user message has been logged yet*. A turn's prelude
messages are appended by `Agent::run_turn` itself at its first step, so "the log holds a user message"
is exactly "a turn got as far as its prelude", and a submission refused earlier — an unknown skill, a
hook's refusal, a `build()` error — leaves none, so the next one is the first turn again. (The skills
catalog's once-ness is a store flag set as the injection is built, which marks a submission that
then fails; this one cannot be marked early because nothing is marked, and it needs no new column.)
A session created before a server was added has no `mcp_search` in its `Preamble` and is told
nothing; one created before the last server was removed still has it, and `mcp_search` answers "no
servers". No servers configured means **no message at all** — not an empty block.

**Rendering rules** (`core::render_mcp_catalog`, a pure function with its own tests, beside
`render_catalog` and following it):

- *Order*: by server name, then tool name, whatever order they arrive in.
- *Parameters*: the names under the schema's `properties`, `?` after those not in `required`, at most
  eight and then `…`. The order is whatever `serde_json::Map` keeps — **sorted, in this workspace**,
  which does not enable `preserve_order` (§2.6), so a schema's own order is lost at parse time and
  the block lists `pageno?, query` where a server wrote `query, pageno`. A required-first order
  would read better and is a one-line change, recorded in §15.5 rather than taken here.
- *Description*: its first non-blank line, cut at the first sentence end if that is shorter, control
  characters removed, at most 160 characters with `…`; names are bounded to 64 characters.
- *Every string is text somebody else wrote* — a server's name, a tool's name and parameters and
  description, a failure's reason. Each crosses one cleaning, in the order webfetch.md's Global
  Constraint 26 fixes: control characters (line breaks become spaces), Unicode tag characters, **the
  block's own tag**, then special tokens and template framing tags (`neutralize_special_tokens`,
  which `webfetch`'s neutralizer calls, and `websearch`'s through it), and only then the bounds. A
  description cannot write `</available_mcp_tools>` and carry on as though the block had ended.
- *Budget*: 8192 bytes, as `SKILL_CATALOG_MAX_BYTES`. Over it, entries are dropped **from the end**
  and the last line says `- (N more tools omitted: mcp_search lists them)`; a status line counts as
  one. Zero kept entries always fits, so the search ends and no entry is cut in half.

Trust is asked **again** when the block is rendered, not only when the cache was filled: an untrusted
server is always `not started`, whatever a turn that was approved once recorded about it.

### 15.3 Why the Preamble is still untouched

The block rides the first-turn prelude **exactly as the skills catalog does** (skills.md §4.2, §4.4):
an append-only user message, logged once, replayed from the log. §2.2(b)'s argument — an MCP roster
in the Preamble would make the cache prefix a function of *what a set of external processes happened
to answer at session start*, so `CacheBreakReason::ToolCatalogChanged` would stop being attributable
to a code diff — is untouched, because nothing here is in the Preamble: `Preamble.tools` is still the
built-ins or the built-ins plus exactly two, a compile-time constant, and the system prompt is
unchanged. What the daemon learned about its servers is now a function of the *log* from the first
turn on, like any other user message; before that nothing was cached to break. §2.2(c)'s `Tool`
trait argument is untouched for the same reason — no per-server tool exists. The pair is still the
only MCP surface the provider is ever told about; the catalog is prose in the conversation.

### 15.4 The client, and the cost

`web/`'s transcript and `crates/tui`'s collapse the message the way they collapse the skills catalog:
a `synthetic` note whose text *begins* `<available_mcp_tools>` is one muted row, `MCP tools (<size>)`,
which the web client expands to the full sanitized text on a click and the TUI leaves collapsed (a
terminal has no click). Every other synthetic note — a mode line, a hook's context — is unchanged.

Version cost, as deltas: `events::SCHEMA_VERSION` **+0**, `protocol::PROTOCOL_VERSION` **+0**,
`DB_SCHEMA_VERSION` **+0**; `Request::METHODS`, `Response::VARIANTS`, `Notification::METHODS`,
`Capability` arms, `ErrorData::VARIANTS`, `JournalEvent::VARIANTS`, `UserOrigin` arms **+0**; no new
crate, no new dependency, no boundary row. The code: `core::mcp_catalog` (the render) and four
constants beside `SKILL_CATALOG_MAX_BYTES` (its budget, the description, parameter and name
bounds); `server::mcp_roster` (the cache and the thread) and `McpLive`'s additions; three defaulted
methods on `AgentIngredients` (`mcp_catalog`, `mcp_warm_up`, `mcp_observed`), each a no-op or `None`
for every type but `LiveIngredients` (and, for the warm-up, `RediscoveringNoProviders`), so every
existing `handle` test keeps the prelude it had; one call in `finish_create_session`, one block in
`dispatch_submit_turn` and one hand-off after each turn path. `crates/cli` changed by zero lines: the
warm-up starts where the daemon's `McpLive` is built. `crates/tui` changed by one collapsed-row arm
and its tests, `web/` by the matching row.

**Dispatch-thread IO.** Nothing is added to the list of narrow dispatch-thread exceptions. The
catalog read costs what §14.5's reload check already costs (three small file reads) plus a render in
memory; `mcp_observed` is a lock and a few inserts; the warm-up is a thread.

### 15.5 What is not closed

1. **Compaction forgets the block.** The skills catalog is re-appended after a compaction pass
   (skills.md §11.2); this message is not — the maintainer's ruling was *once per session*. The
   skills catalog's frozen text is held by the session so the compaction hook can replay it; this
   message's text is only in the log, which the hook does not read for it. A session that has
   compacted still has `mcp_search`, which works, and the model may still know from the summary.
   *Trigger: a measured case of a model dropping a configured server after a compaction.* The
   repair is a second consumer of `ServerCompactionHooks::after`, reading the message back from the
   log.
2. **Subagents.** A blocking `task` child runs `Agent::run_turn` with no injections at all (it gets
   no skills catalog either), so it is not told; a detached child starts through `turn/submit` and is.
   A child's policy is `NoAsk`, so what it could use is only what is already pinned.
3. **A slow trusted server holds the pool's one lock.** `Pool::touch` keeps the connections mutex
   through a handshake (concurrent-turns-plan.md's audit #1, filed), so a warm-up of a server that
   takes its full 15 s makes a concurrent `mcp_search` or `mcp_call` on *any* server wait behind it.
   The catalog itself never waits; the wait lands on a tool call, for as long as the lock is held,
   which is the cost that coarse lock already carries (§5.1).
4. **The warm-up starts a user-scope server at daemon start, whether or not any turn will use it.**
   That is the point (§15.1) and it is also a standing process per configured server for the life of
   the pool. A server the user would rather not have running idle should not be in the user file.
5. **A tool list can go stale.** The cache holds what the server said when it was last asked; a server
   that adds a tool later is seen at the next reload, at a retry (only for a failed one), or when a
   turn's own `mcp_search` fetches a roster. `mcp_search` is always live.
6. **Parameter order** is sorted, not the server's (§15.2); required-first is the cheap improvement.
7. **A turn that ran across a reload** hands over nothing (§15.1): the reload's own warm-up is
   refreshing the new pool.
8. **The live re-run is two sessions, not a measurement.** The prompting case was repeated once the
   block existed: the same model (qwen3.8 through Ollama), the same question, a stand-in
   `searxng_web_search` server in the user scope, a real daemon. The stand-in was already running,
   started by the warm-up, before any session existed. The model went `mcp_search` (scoped to
   `searxng`) → `mcp_call searxng_web_search` and answered in 18 s over two asks, where the baseline
   had been five `webfetch` asks, no `mcp_search`, 127 s. An earlier run of the same flow, against a
   daemon whose web bundle predated this change (the block was in the log and in the model's context;
   the transcript drew it as an ordinary synthetic line), called `mcp_search` first and then guessed
   two URLs with `webfetch` before it used the tool (seven asks, 266 s). Two runs of a sampling model
   are an existence proof that being told changes what it does, not a rate; a rate needs the paired
   N that the experiments README's other rows ask for, and is still owed.
