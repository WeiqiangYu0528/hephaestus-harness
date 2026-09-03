# `tools` — Design Spec

The tool catalog: six definitions (`read`, `write`, `edit`, `bash`, `grep`, `glob`), their JSON
schemas, their model-facing prompt snippets, their renderers, and their blocking execution
against a swappable filesystem/exec seam.

Binding parent decisions: [docs/design.md](../design.md) 2.3 (overlapped execution — tools are
blocking functions the loop schedules), 2.5 (the `ToolOrchestrator` choke point lives in
`core`; **this crate holds no policy**), 2.7 (cache-prefix stability — schemas and prompt text
are frozen at session start), 3.3 (six tools, tools own prompt snippets and renderers), 3.4
(oversized output evicted to file: preview + path + token count, full output shadowed), 3.5
(bash allowlisting is parsed in `core`, not here), 4.2 (crate graph: `tools` → `events` only),
4.3 (central error taxonomy). Upstream vocabulary:
[events-crate.md](events-crate.md) (`ToolSchemaSnapshot`, `ToolOutcome`, `Shadow`/`Supersede`,
`ShadowCause::OversizedOutput`, `ContentBlock`). This spec does not re-decide any of them;
genuine disagreements are parked in [§12 Open questions](#12-open-questions).

Status: spec, pre-implementation. Implementation plan:
[docs/plans/tools-crate-plan.md](../plans/tools-crate-plan.md).

---

## 1. What this crate is, and is not

`tools` is a **definitions + execution** crate. It owns:

- the `Tool` trait and the six implementations,
- their JSON input schemas and the small builder that authors them,
- their prompt snippets (system-prompt text) and renderers (human-facing lines),
- the `FsOperations` / `ExecOperations` seam and its one local implementation,
- preview generation for oversized output — the tool half of design.md 3.4,
- lexical path resolution, so `core` can state what a tool will touch before dispatch.

It owns **no policy and no state**. One internal dependency (`events`), external dependencies
`serde`, `serde_json`, and `regex` (§5.1). In particular:

| Tempting to put here | Actually belongs in | Why |
|---|---|---|
| Approval, allowlists, denylists, `rm -rf` special cases | `core` (`ToolOrchestrator`) | design.md 2.5 centralizes it, 3.5 parses bash rather than string-matching it. A second, weaker check here is a second source of truth and an excuse to trust the wrong one. |
| Path containment ("is this inside the workspace root?") | `core` | The root is configuration; the check is a decision. `tools` supplies the *mechanism* (`resolve`, §6) and a guarantee about which path it will touch. |
| Sandbox construction, Seatbelt profiles | `sandbox`, wired by `core` | `sandbox` must not depend on `tools`; a sandboxed `ExecOperations` impl is written in `core`, which depends on both (§5.3). |
| Timeouts, eviction thresholds, retry budgets | `core` | AGENTS.md requires every such constant to cite its incident. `tools` *enforces* a timeout it is handed and *generates* a preview when told to; it chooses neither number (§4.2, §7). |
| Token counting, pricing | `core` / `providers` | The tokenizer is the provider's. `core` measures and hands `tools` the number to quote (§7). |
| Scheduling, concurrency, `FuturesOrdered`, cancellation | `core` | design.md 2.3. Every `execute` is a plain blocking call; `core` decides what runs where and when a call is abandoned. |
| Session state: which files were read, freshness/staleness checks | `core` | The log is the only session state (design.md 2.1). A "you must read before writing" rule is answerable from the log; a cache inside a tool would be a second, unloggable one. |
| Emitting events, appending to the log | `core` / `server` | `tools` returns values. It never constructs a `ToolResult` event, never touches an `EventLog`. |
| Truncating output to fit the context window | `core` | design.md 3.4: the tool returns everything; eviction is the harness's decision (§7). |

Two consequences worth naming, because most of this spec follows from them:

**Statelessness.** A `Tool` is a zero-sized (or config-free) value; `execute` is a function of
`(args, ToolContext, the world)`. There is no `&mut self`, no interior mutability, no cache, no
`OnceLock` holding filesystem data. This is what makes the six safe to call concurrently from
an overlapped batch (2.3), and what makes every test a tempdir and a function call.

**Purity of model-facing text.** Every string this crate puts in front of the model —
descriptions, schemas, prompt snippets — is a compile-time constant or a pure function of the
catalog. Nothing is read from config, env, or a clock. Therefore
`CacheBreakReason::ToolCatalogChanged` can only ever be caused by a *code change*, never by a
runtime condition, and §9's golden snapshot test turns that into a reviewable diff.

---

## 2. The `Tool` trait

```rust
pub trait Tool: Send + Sync {
    /// Stable identifier as advertised to the provider. Never changes without a schema
    /// snapshot change (§9) — the model, the log, and the policy all key on it.
    fn name(&self) -> &'static str;

    /// The `description` field of the advertised schema. Says *what* the tool does and what
    /// its arguments mean. Cross-tool guidance ("prefer this over bash") goes in
    /// `prompt_snippet`, not here.
    fn description(&self) -> &'static str;

    /// The JSON Schema for `args`. Built with the `schema` module (§3), never hand-rolled
    /// as a raw literal.
    fn input_schema(&self) -> serde_json::Value;

    /// System-prompt text for this tool, included only when the tool is in the active
    /// catalog (pi's `promptGuidelines`). One to four lines. Usage discipline, not a
    /// restatement of the description.
    fn prompt_snippet(&self) -> &'static str;

    /// Run. Blocking, by design (design.md 2.3: `core` owns overlap and scheduling).
    ///
    /// `ToolOutput::body` is the FULL model-facing text — never truncated, never capped
    /// (design.md 3.4). `Err` is reserved for "the tool could not do the job"; a command that
    /// runs and exits non-zero, a grep with no matches, and a read of an empty file are all
    /// `Ok` (§8).
    fn execute(&self, ctx: &ToolContext<'_>, args: serde_json::Value)
        -> Result<ToolOutput, ToolFailure>;

    /// The model-facing replacement body when `core` decides this result is too large
    /// (design.md 3.4, §7). `core` supplies the facts it owns — where the full output went, how
    /// big it is, what it would have cost — plus the budget and, when `execute` recorded one,
    /// the `eviction_hint` it produced; the tool supplies the preview and the "how to get the
    /// rest" instruction, because only the tool knows what a useful fragment of its own output
    /// looks like. `hint` is `None` for tools that never write one, for a tool that does but
    /// had a bug on this particular call, or as a defensive fallback against a hint some other
    /// bug corrupted — an override MUST degrade to a reasonable preview in any of those cases,
    /// never panic. Default: head/tail lines, hint-blind (§7).
    fn evicted_body(
        &self,
        args: &serde_json::Value,
        full: &str,
        hint: Option<&serde_json::Value>,
        evicted: &Eviction,
        budget: PreviewBudget,
    ) -> String {
        preview::head_tail(full, evicted, budget)
    }

    /// One line describing the call, for a human. Pure function of the logged arguments:
    /// no filesystem access, no clock, no state. MUST NOT panic on malformed args — the
    /// surface stores what the model *said*, including calls that failed validation.
    fn render_call(&self, args: &serde_json::Value) -> String;

    /// One to three lines describing the outcome, for a human. Same purity rules.
    /// Never echoes the whole body — the client already has it.
    fn render_result(&self, args: &serde_json::Value, result: ResultView<'_>) -> String;

    /// A log-only mirror of this call's accepted result, for clients that need a typed,
    /// canonical read of tool state the transcript only carries as text (docs/design/todo.md
    /// §4.4). `None` for every tool but `todo`; `core` appends whatever this returns in the
    /// SAME `append_batch` as the `ToolResult`, so a call can never be logged with one and not
    /// the other. Only a success can mirror — the parameter is `&ToolOutput`, which exists only
    /// on the `Ok` branch, so the invariant is in the signature.
    fn journal_mirror(
        &self,
        _args: &serde_json::Value,
        _output: &ToolOutput,
        _call: &ToolCallId,
    ) -> Option<JournalEvent> {
        None
    }
}
```

Object-safe on purpose: `core` holds `Vec<Box<dyn Tool>>` and dispatches by name.

**`journal_mirror` has exactly one implementor, and that is stated rather than discovered.**
*Added 2026-09-02 (todo-plan.md Task 3, Amendment 4; docs/design/todo.md §4.4.)* It exists so
`core` can append a typed mirror of an accepted `todo` list without ever naming the tool — the
alternative was `core` special-casing one tool's schema, which is the opposite of design.md 3.3's
tool-agnostic-core ruling. It is generic in shape and singular in practice: the six pre-existing
tools take the default and changed by **zero lines**. Whether a seam with one implementor is a
seam at all is [todo.md](todo.md) §11 Q3, left open on purpose — and todo.md's own removal path
takes this method with it if no second implementor has appeared by the time that experiment is
decided.

`ToolContext` gains **no** field for this. Read-back is refused outright by todo.md §1.3, so the
tool needs none — which is the answer [memory.md](memory.md) §9.3 asked to be given, and
todo-plan.md Task 11 pins it as a `git diff --stat` rather than a claim.

```rust
/// What `execute` produces. `body` is the full model-facing text, never truncated (design.md
/// 3.4). `eviction_hint` is whatever the tool needs to build a good preview WITHOUT
/// re-deriving it from `body` — its schema is PRIVATE to the tool that writes it, since the
/// same tool is the only reader (§7's ruling). `None` for a tool whose preview is head/tail.
#[derive(Clone, PartialEq, Debug)]
pub struct ToolOutput {
    pub body: String,
    pub eviction_hint: Option<serde_json::Value>,
}

impl ToolOutput {
    /// The common case: a body with no hint.
    pub fn plain(body: impl Into<String>) -> Self;
}
```

```rust
/// Everything a tool is allowed to touch. Borrowed, not owned: tools are stateless.
pub struct ToolContext<'a> {
    /// Session working directory, absolute. Supplied by `core`; tools never call
    /// `std::env::current_dir` and NEVER call `set_current_dir` — that is process-global
    /// state and design.md 2.3 runs tool calls concurrently.
    pub cwd: &'a Path,
    pub fs: &'a dyn FsOperations,
    pub exec: &'a dyn ExecOperations,
    /// Wall-clock budget for one child process, chosen by `core` (whose constant carries the
    /// incident comment AGENTS.md requires). `bash` *enforces* it; no other tool reads it.
    pub exec_timeout: Duration,
}

/// A tool that ran and could not do the job. Maps 1:1 onto `ToolOutcome::Failed`.
/// `class` is private: the three constructors are the only classes a tool may produce.
pub struct ToolFailure { class: ErrorClass, message: String }

impl ToolFailure {
    /// Arguments did not match the schema: wrong shape, wrong type, missing field.
    /// -> `ErrorClass::InvalidRequest`.
    pub fn invalid_args(message: impl Into<String>) -> Self;
    /// The job could not be done: file missing, `old_string` not found, spawn failed.
    /// -> `ErrorClass::ToolFailure`.
    pub fn failed(message: impl Into<String>) -> Self;
    /// The child process outlived `ctx.exec_timeout`. -> `ErrorClass::Timeout`.
    pub fn timed_out(message: impl Into<String>) -> Self;
}

/// The single mapping from a tool's return value to the event vocabulary, so `core` does not
/// re-derive it. `Ok` keeps only `body` — the hint is `core`'s, not the model's, and never
/// reaches the log through this function; `core` must read `eviction_hint` off the `Result`
/// itself, before calling this, if it wants it for the eviction sequence (§7). `tools` still
/// never *appends* anything (§1).
pub fn outcome(result: Result<ToolOutput, ToolFailure>) -> ToolOutcome;
```

`SandboxDenied`, `ApprovalDenied`, and every `Synthetic` reason are deliberately unreachable
from here: they describe things that happen *around* a tool, and `core` is the only crate that
knows they happened.

### 2.1 The catalog

```rust
/// The built-ins, in design.md 3.3's order. Order is part of the cache prefix (2.7): it is
/// fixed here and asserted by the snapshot test, so it cannot drift silently.
pub fn catalog() -> Vec<Box<dyn Tool>>;

/// `Preamble.tools` as `events` wants it.
pub fn snapshots(tools: &[Box<dyn Tool>]) -> Vec<ToolSchemaSnapshot>;

/// The tool section of the system prompt: a fixed heading plus each active tool's
/// `prompt_snippet`, in catalog order. Assembly only — no editorializing text lives here
/// that is not attributable to a tool, so disabling a tool shrinks the prompt exactly
/// (pi's rule).
pub fn prompt_section(tools: &[Box<dyn Tool>]) -> String;
```

`core` may pass a subset (a read-only session is `read`/`grep`/`glob`); both functions take the
slice they are given rather than reaching for the global built-in list.

**This section deliberately states no catalog length.** *Amended 2026-09-02 (todo-plan.md
Task 11, Amendment 4).* [todo.md](todo.md) appends **one built-in tool, `todo`, after `glob`** —
position **"last"**, never an ordinal (todo.md §1.4). Appending is the only position that leaves
every existing tool's contribution to the cache prefix byte-identical, which is why the rule is
"grow by append, never insert" rather than a fixed sequence. `todo` is a tool rather than a crate
for the reasons todo.md §1.4 gives: it holds no state, opens nothing, and its whole job is to
validate a list and echo it back. `crates/tools/tests/catalog.snapshot.txt` moved by exactly one
added tool in the same commit, deliberately.

*Amended 2026-09-03 (memory-plan.md Task 10, Amendment 9), as a delta over the paragraph above.*
[memory.md](memory.md) §4.1 appends **one more built-in, `memory`, after `todo`** — again the
position **"last"**, never an ordinal, and again the snapshot moved by exactly one added tool in
the same commit. This obeys the append-never-insert rule this section already states rather than
amending it: every earlier entry's contribution to the cache prefix is byte-identical across the
change. The one thing about this tool a reader of this section would not predict: **it takes no
`path` parameter at all** (memory.md §4.6, memory-plan.md Global Constraint 16). Its target is
derived from `ctx.cwd` alone — `<project root>/.hephaestus/MEMORY.md`, the project root being
`tools::roots::project_root`'s `.git` ancestor walk — so it is the only entry in `catalog()`
whose target is not `resolve(cwd, arg)`, which is why §6's containment invariant needed a second,
narrowly argued licence for its `.git` probes rather than inheriting the existing one unchanged
(`crates/tools/src/catalog.rs::is_a_project_root_git_probe`).

A count is not written here on purpose: three sibling specs append to this same catalog
([memory.md](memory.md) §7 item 3, [mcp.md](mcp.md) §2.2's conditional pair behind
`catalog_with(features)`, [subagents.md](subagents.md) §14's `task` tool), so a number in this
prose goes stale silently while the snapshot test and the census never do. mcp's and subagents'
shared amendment lands **after** this one and is written as a delta over it: it leaves
`catalog()`'s built-in list and its golden snapshot exactly as this amendment left them and
appends the conditional constructor beside them.

*Amended 2026-09-03 (mcp-plan.md Task 17, Amendment 1), [mcp.md](mcp.md) §2.2/§10 and
[subagents.md](subagents.md) §8.4(a).* `catalog()`'s order is still fixed here and still asserted
by its golden snapshot, whatever built-ins the list has grown to; **this amendment adds none and
reorders none**. What it adds is the first *conditional* entries: a second constructor,
`catalog_with(features)`, **appends** them **after the last built-in, never interleaved** — today
`mcp_search` then `mcp_call`, in that order — and gets its own golden per feature combination
(`crates/tools/tests/catalog_with.snapshot.txt`, beside the existing
`crates/tools/tests/catalog.snapshot.txt`, which this change leaves byte-identical). Appending is
the only position that leaves every existing tool's prefix contribution unchanged, and a fixed
order is what keeps a session's cache prefix a function of its configuration rather than of link
order. `task` is **not** in this list: it is `core`-owned and reaches the `Preamble` through
`AgentIngredients::catalog()` (subagents.md §12.1), which is the other half of this amendment.
**One list, and one reader:** `AgentIngredients::catalog()` is the only site the `Preamble` and the
`Agent` are built from, pinned by a test asserting they name the same tools — without which a
config-gated tool can be advertised at one site and unresolvable at the other.

*Checked against the sibling wording rather than assumed, as mcp-plan.md Amendment 1's shared-file
note requires:* subagents-plan.md Amendment 2 targets [server-crate.md](server-crate.md) §7's
"Seams for `core`" and adds `catalog()` to the `AgentIngredients` description; this amendment
targets this section. Different files, different sentences, and the two say the same thing — one
list, one reader — so neither contradicts the other. server-crate.md §7 already carries its half
(landed by mcp-plan.md Task 11, extended by subagents-plan.md Task 6).

---

## 3. Schema authoring

**No `schemars`.** Deriving schemas from Rust types sounds like the DRY answer and is the wrong
trade here: the schema is *model-facing prose* — every property description is prompt
engineering — and a derive puts that prose in `#[doc]` attributes where it is hard to review as
a block, while dragging in a proc-macro dependency and its output-stability risk into the one
place (2.7) where byte stability is an invariant.

**No raw `json!` literals either.** A blob-per-tool cannot be checked for the properties that
actually matter. Instead a ~70-line internal builder:

```rust
pub mod schema {
    /// An object schema with `additionalProperties: false` and the given required keys.
    /// Panics at construction (i.e. in a test) if a required key is not among the properties.
    pub fn object(properties: &[(&str, Value)], required: &[&str]) -> Value;
    pub fn string(description: &str) -> Value;
    pub fn integer(description: &str, minimum: i64) -> Value;
    pub fn boolean(description: &str) -> Value;
    /// A string constrained to a fixed set, e.g. grep's `mode`.
    pub fn string_enum(description: &str, variants: &[&str]) -> Value;
}
```

What the builder buys, expressed as tests that run over all six schemas:

1. Every schema is an object with `additionalProperties: false` (a model that invents a
   `timeout` argument gets a provider-side error rather than silent ignoring).
2. Every property has a non-empty `description`.
3. `required` ⊆ `properties`.
4. Schemas serialize byte-identically across two calls, and `serde_json`'s default `Map` is a
   `BTreeMap`, so key order is deterministic without a `preserve_order` feature. Cache
   stability (2.7) depends on this and is asserted, not assumed.

**No injected `intent` field.** jcode injects a required `intent` on every tool centrally
(`ensure_intent_in_schema`) to drive its activity display. Ruled out for v1: it taxes every
call of every tool with a required string whose only consumer would be a TUI that does not
exist yet (design.md 3.7 puts the TUI after the REPL), and the same information is already in
the assistant's text. If the TUI later wants it, it is one function in `snapshots()` — the
injection point exists; the field does not.

---

## 4. Arguments

Each tool defines a private `#[derive(Deserialize)] struct Args` with
`#[serde(deny_unknown_fields)]` and `Option<T>` for optional fields, and parses with
`serde_json::from_value`. Parse failure is `ToolFailure::invalid_args` carrying serde's message
verbatim plus the tool name — models recover from "unknown field `timeout`" reliably and from
"invalid arguments" not at all.

Defaults live in **two** places on purpose and must agree: the schema's `description` (what the
model is told) and the `unwrap_or` in the tool (what happens). A test per tool asserts the
default is named in the description string. Duplication with a test beating a lookup table:
the description is prose the model reads, and a table would still have to be transcribed into
it.

---

## 5. The operations seam

pi builds every tool over a `*Operations` interface so SSH, container, and micro-VM execution
can be extensions rather than forks. That seam lands **now**, minimally:

```rust
pub trait FsOperations: Send + Sync {
    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>>;
    /// Write via temp-file-and-rename in the same directory, preserving the existing file's
    /// mode when it exists. No half-written file is ever observable (§8.2).
    fn write_file_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    /// Follows symlinks.
    fn stat(&self, path: &Path) -> io::Result<FileMeta>;
    /// Does NOT follow symlinks: entries report their own kind, sorted by name so every
    /// walk is deterministic.
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>>;
}

pub trait ExecOperations: Send + Sync {
    fn run(&self, req: ExecRequest<'_>) -> io::Result<ExecOutcome>;
}

pub struct FileMeta { pub len: u64, pub kind: FileKind }
pub enum FileKind { File, Dir, Symlink, Other }
pub struct DirEntry { pub name: OsString, pub kind: FileKind }

pub struct ExecRequest<'a> {
    pub command: &'a str,
    pub cwd: &'a Path,
    pub env: EnvSpec<'a>,
    pub timeout: Duration,
}
/// `Inherit` is what `core` uses; `Exact` is what makes a test hermetic. Two variants,
/// both with a caller.
pub enum EnvSpec<'a> { Inherit, Exact(&'a BTreeMap<String, String>) }

pub struct ExecOutcome { pub stdout: String, pub stderr: String, pub status: ExecStatus }
pub enum ExecStatus { Exited { code: i32 }, Signalled { signal: i32 }, TimedOut }
```

Implementations shipped: `LocalFsOperations` and `LocalExecOperations`. Nothing else.

**Why a trait at all, when there is one implementation and tests use a real tempdir?** Because
a seam with a single implementation and no test is decoration — the events spec deleted a
marker trait for exactly that reason. This one earns its place twice: it is the extension point
design.md 1.7 asks for, *and* it is the only way to test the error paths that matter. A
permission-denied read, an `ENOSPC` on write, and a spawn failure are all one line with a
fake `FsOperations` and near-impossible in a tempdir. The plan therefore requires **at least
one fault-injection test per fallible tool** (Global Constraint 4).

Deliberately absent: no `SearchOperations` (grep/glob are `FsOperations` walks plus `regex`,
so a remote backend gets search for free), no `NetworkOperations` (no web tool — 3.3), no async
variants, no capability negotiation. Adding those is a later extension's problem.

*Amended 2026-09-03 (mcp-plan.md Task 17, Amendment 2), [mcp.md](mcp.md) §2.5.* `McpOperations`
is the third member of this family — `roster` and `call`, both `&self`, both total, with
`NoMcpServers` as the shipped honest default (`crates/tools/src/mcp.rs`). It is **not** the
`NetworkOperations` the paragraph above refused: no tool gains a URL argument, design.md 3.3's
"no web tool" stands, and a fetch capability arrives as somebody else's MCP server rather than as
a seventh built-in. The impl lives in `server` (`crates/server/src/mcp_ops.rs`), not in `tools` —
the identical direction §5.3 set for `sandbox`, and the reason `grep -rn 'hephaestus_mcp'
crates/tools/src` returns nothing.

### 5.1 The `regex` dependency, and why not system `grep`

`grep` needs a regex engine. Three options, one answer.

*Shell out to `grep`/`rg`*: rejected. BSD and GNU `grep` disagree on flags and on output for
binary files, so the tool's contract would vary by machine; it routes a read-only search
through `ExecOperations`, so a sandbox that blocks exec would silently kill search; and it
means building a shell command string from a model-supplied pattern — the injection surface the
`grep` tool exists to avoid.

*The `grep`/`ignore` crates (ripgrep as a library)*: rejected for v1 — a large dependency tree
for gitignore semantics and parallel walking we have not yet measured a need for.

*The `regex` crate*: **chosen**, added to `EXTERNAL["tools"]` in the same change that uses it.
It also carries a safety argument that neither alternative does: `regex` has no backtracking
and guarantees linear time, so a model-authored catastrophic pattern cannot hang a tool call
until `core`'s timeout fires. Cost: no lookaround and no backreferences. That cost is *stated
in `grep`'s description* so the model does not spend calls discovering it.

`glob` compiles its pattern to a `regex` over the path string (§8.6) rather than shipping a
second matcher.

### 5.2 No `.gitignore` awareness in v1

`grep` skips `.git` and skips binary files; `glob` skips `.git` but does not sniff file
contents — it matches names against a pattern and never reads a byte of the files it finds, so
"binary" is not a concept it has (Task 3 review finding M10; §8.6 was already correct, this
sentence was not). Neither respects anything else. Ignoring build
directories is a real quality-of-life win and a real dependency (`ignore`), and it is also a
*correctness* choice — a harness that cannot see `target/` or `dist/` cannot debug a build.
Deferred to `docs/experiments/` with the measurable question: does gitignore-aware search
reduce tokens per successful search enough to pay for the dependency and the surprise?

*Amended 2026-09-01, diffs-plan.md Amendment 7 (a cross-reference, not a conflict).* Unrelated
to, and not contradicted by, [diffs.md](diffs.md) §2.6: the workspace snapshot honours ignore
rules because `git add -A` does, and `vcs` could only avoid that with `--force` at a cost of
gigabytes per turn. This ruling is about what the `grep`/`glob` **tools** consult when the model
searches; that one is about what `git` stages when the harness snapshots. The shared consequence
is worth naming once: a change the agent makes to an ignored path is invisible in a diff, and
`grep` will still find it.

### 5.3 How sandboxing arrives later

`sandbox` must not depend on `tools` (4.2), and it does not need to: `ExecOperations` is
defined here, and `core` — which depends on `tools` *and* `sandbox` — writes the
`SandboxedExec` implementation that wraps a Seatbelt invocation. The `bash` tool never learns
that it happened. Similarly, a future remote/SSH backend is an `FsOperations` +
`ExecOperations` pair supplied through the extension protocol (3.6).

---

## 6. The safety floor, and why it is thin

**`tools` performs no containment check.** No workspace root, no `..` rejection, no deny-globs.
Three reasons, in order of weight:

1. design.md 2.5 puts approve → sandbox → run at one choke point. A second, weaker check here
   would be a second source of one truth, and the predictable failure is a reviewer concluding
   "tools already validates paths" and relaxing the real one.
2. Any check `tools` could perform is *lexical*, and lexical containment is a guarantee that is
   already known to be false: a symlink or a hard link inside the root can point anywhere
   (codex hits exactly this and answers it with an OS sandbox, not a path check).
3. The root is configuration, and configuration is policy.

What `tools` provides instead is the mechanism that makes `core`'s check sound:

```rust
/// Resolve `path` against `cwd` and normalize `.` / `..` lexically. Touches no filesystem,
/// makes no decision, follows no symlink. `core` compares the result against its roots.
pub fn resolve(cwd: &Path, path: &str) -> PathBuf;

/// Model-facing rendering of a path: relative to `cwd` when it is inside `cwd`, absolute
/// otherwise. Shorter, machine-independent, and stable across sessions.
pub fn display_path(path: &Path, cwd: &Path) -> String;
```

with a guarantee stated as a contract and enforced by a test per path-taking tool:

> The only paths a tool opens are `resolve(ctx.cwd, <path argument>)`; that resolved path's own
> parent directory, for `write`'s `create_dir_all` (§8.2); and, for `glob`/`grep`, paths reached
> by `FsOperations::read_dir` recursion beneath it.

The parent-directory clause is the drifted half of that sentence, not a change to what `write`
does: §8.2 has specified parent-directory creation since Task 2 (§12 Q2 records the trade-off),
and this guarantee simply hadn't caught up — same shape as the §5.2 fix in b749780 (Task 6
review I2). `core`'s pre-dispatch containment check must treat a contained `write` call as also
touching that one ancestor, not only the resolved leaf path, or a `write` whose target passes
containment could still reach one directory further up than the check accounted for.

**`bash` gets no allowlisting, no denylist, and no `rm -rf` special case.** design.md 3.5 puts
command classification in `core`, against a tree-sitter-bash parse rather than raw strings,
because claude-code's changelog is a graveyard of string-matching bypasses. A partial
string-matching layer here would inherit every one of those bypasses and add the illusion of
depth. The tool's entire safety contribution is honesty: it runs exactly the string it was
given, in exactly `ctx.cwd`, with exactly the environment it was handed.

Two mechanical rules that are safety-relevant and cheap:

- **Never `std::env::set_current_dir`.** It is process-global and 2.3 runs tool calls
  concurrently; `bash` sets the child's directory with `Command::current_dir`, which is
  per-child.
- **Never read `std::env::var` for behavior.** The environment enters through `EnvSpec` or not
  at all, so a test and a production run differ only in their arguments.

Known gap, recorded rather than papered over: killing a timed-out child does not kill its
descendants (`sleep 100 &` survives). Process-group isolation needs `libc`/`pre_exec` and this
crate is `#![forbid(unsafe_code)]`; the real answer is the sandbox (design.md 2.6), which owns
process containment. Until then, `bash`'s timeout is a timeout on the *child*, and the spec
says so rather than implying more. The same gap has a second, easier-to-miss symptom on the
*successful* path: a command that exits 0 but backgrounds a descendant holding the pipes open
(`npm run dev &`, `make -j &`) does not return until the drain loop's own deadline, so it
consumes the full `exec_timeout` before reporting `Exited{0}` — the field symptom is "this
command always takes exactly the timeout, then succeeds," not a hang and not a `TimedOut`.

---

## 7. Oversized output: the eviction seam

design.md 3.4: the tool returns everything, `core` evicts to a file and shadows the full result
with a preview + path + token count. The division of labour is exact.

```rust
/// The three facts `core` owns about an eviction. Mirrors `ShadowCause::OversizedOutput`
/// field for field, so `core` builds one value and uses it twice: once here, once in the
/// event it appends.
pub struct Eviction { pub path: String, pub bytes: u64, pub tokens: u64 }

/// How much of the body a preview may spend. Chosen by `core`. There is deliberately NO
/// `Default` impl and no threshold constant anywhere in this crate: the decision to evict and
/// the size of what replaces it are policy (§1).
pub struct PreviewBudget { pub head_lines: usize, pub tail_lines: usize, pub max_bytes: usize }

pub mod preview {
    /// The default `Tool::evicted_body`: notice first, then head lines, an omission marker,
    /// then tail lines, clamped to `budget.max_bytes` on a line boundary.
    pub fn head_tail(full: &str, evicted: &Eviction, budget: PreviewBudget) -> String;
    /// `3.1 MB`, `812 KB`, `41 bytes` — shared by every notice so the wording is one string.
    pub fn human_bytes(n: u64) -> String;
}
```

**`max_bytes` is a hard cap on variable content; a tool's mandatory notice and advice are
exempt.** An `evicted_body` override may exceed `budget.max_bytes` only by the length of
whatever lines it must always emit — the notice (which is the only place `evicted.path` and
`evicted.tokens` appear) and any closing advice. Everything else it produces — summarized or
excerpted content, and any omission marker describing what got dropped — is variable and MUST
fit inside `max_bytes` alongside those mandatory lines, never past it. A notice that silently
vanishes to spare a few bytes is worse than a small, bounded overshoot from keeping it;
realistic budgets are large enough relative to a notice's length that this exemption is rarely
exercised — it matters only at the pathological end (`max_bytes: 0` or similarly tiny), where
the correct degradation is "notice + advice, nothing else," not fabricated content and not a
budget violation past what the mandatory lines cost. `grep`'s `evicted_body` (§8.5) is held to
this exactly; other overrides' pathological-budget behavior is unaudited and tracked
separately. (Task 4 review I3.) The default `head_tail` above predates this rule and clamps
the WHOLE assembled preview — notice included — absolutely, which can degrade to an empty body
rather than overshoot; that gap is tracked separately, not fixed by this amendment.

The sequence `core` runs, which this seam exists to make writable without re-reading this spec:

| # | `core` does | Using |
|---|---|---|
| 1 | `let result = tool.execute(&ctx, args.clone()); let hint = result.as_ref().ok().and_then(\|o\| o.eviction_hint.clone()); let outcome = tools::outcome(result);` | §2 |
| 2 | append `Surface ToolResult { call, step, slot, outcome }` → node key `K` | events §3.1 |
| 3 | measure the body (`Ok`'s joined text, or `Failed`'s `message`); if under threshold, stop | core's threshold |
| 4 | write the full body to the eviction directory → `path`, `bytes` | core's directory policy |
| 5 | count tokens → `tokens` | provider tokenizer |
| 6 | `let body = tool.evicted_body(&args, &full, hint.as_ref(), &Eviction { path, bytes, tokens }, budget);` | §2 |
| 7 | append `Surface Shadow { op: Supersede { target: K }, replacement: ToolResult { content: vec![ContentBlock::text(body)] }, cause: OversizedOutput { path, bytes, tokens } }` | events §9.4 |

Step 1 reads `eviction_hint` off the `Result` **before** it is handed to `outcome()`, because
`outcome()` keeps only `body` (§2) — the hint must never reach the model or the log, so this is
the one and only place `core` may look at it. `hint` then rides untouched through steps 2–5 to
be handed to `evicted_body` at step 6.

Three things this ordering gets right, all of them enforced next door rather than here:

- Step 2 happens **before** the size check, because 3.4 requires the full output to be in the
  log. Eviction is a projection concern, not a storage one.
- The replacement carries no `call` and no error flag; the projection inherits both from the
  node it supersedes (events §3.1). So an oversized *failing* `cargo build` still reads as an
  error — the mainline case, since a failing build is the likeliest source of oversized output
  in a coding agent.
- `AlreadySuperseded` makes double-eviction an append error, so `core` need not track which
  results it has already evicted.

**Why the preview is per-tool.** The default head/tail is right for `bash` and `write`, and
wrong for the two tools whose output has structure:

- **`grep`** overrides it with per-file match counts — a lossless summary at a fraction of the
  size — plus the advice to narrow with `path`/`glob` or switch to `mode: "files"`. Head/tail
  of a match list tells the model about two directories out of four hundred.
- **`read`** overrides it to *not mention the eviction file at all*. The content is already a
  file, on disk, at a path the model knows; the useful instruction is "call `read` again with
  `offset`/`limit`", which is what deepagents' eviction message teaches and what makes the next
  call cheap instead of redundant.

`write`, `edit`, `glob`, and `bash` take the default. That is the ratio that justifies a
defaulted trait method rather than six implementations or one shared function.

---

## 8. The tools specified here

*Heading amended 2026-09-03 (memory-plan.md Task 10, Amendment 9): it no longer names a total.
It read "The six tools" and then, from 2026-09-02, "The six **v1** tools" with a note that
`todo` was a built-in specified elsewhere; a second such tool (`memory`) arrived the next day and
a third and fourth are in flight, so a literal here goes stale on every append — the same
treatment `JournalEvent::VARIANTS` got in CLAUDE.md, for the same reason. The subsections below
are the **v1** tools, whose behaviour this document specifies in full; `todo`
([todo.md](todo.md)) and `memory` ([memory.md](memory.md)) are built-ins of `catalog()` specified
in their own documents, and §8.7 points at the latter. The conventions below apply to every one
of them unchanged. §2.1 is the place that describes the catalog, and it states no length.*

Shared conventions, stated once:

- **Notes are bracketed.** Any line the tool writes about its own output — not content —
  starts with `[` and ends with `]`: `[no matches]`, `[exit 101]`, `[edited src/lib.rs: 1
  replacement at line 42]`. Models distinguish frame from content reliably this way, renderers
  can lift the first note without parsing prose (§9.2), and it is one convention rather than
  six formats.
- **Never empty.** A successful call with nothing to report returns a note, never `""`. An
  empty tool result reads as a malfunction and provokes a retry.
- **Paths are `display_path`.** Relative to `cwd` when inside it.
- **Full output.** No tool caps its own result (§7). The one shape that looks like an exception
  is `read`'s `limit`, which is *paging* — a contract with a stated default and a stated way to
  get the next page — not truncation of a fixed request.

### 8.1 `read`

```json
{
  "type": "object", "additionalProperties": false,
  "properties": {
    "path":   {"type": "string",  "description": "File to read. Relative paths resolve against the working directory."},
    "offset": {"type": "integer", "minimum": 1, "description": "First line to return, 1-based. Defaults to 1."},
    "limit":  {"type": "integer", "minimum": 1, "description": "Maximum lines to return. Defaults to 2000."}
  },
  "required": ["path"]
}
```

Output is line-numbered `cat -n` style: the 1-based line number right-aligned in six columns, a
tab, then the line verbatim.

```
     1	use std::fs;
     2	
     3	fn main() {
```

*Why numbered, and why a tab.* Numbers let the model cite locations, make `edit` failures
diagnosable ("line 42" means something), and are what `cat -n` and every code listing in the
training data look like. A tab separator cannot be confused with content the way `|` or `:`
can — both appear constantly in real code.

*The prefix hazard.* A numbered listing invites the model to paste the prefix into `edit`'s
`old_string`. This is the single most common edit failure in practice, and it is answered in
`edit`'s diagnostics (§8.3) rather than by dropping the numbers.

Contract details:

- Partial reads end with `[showing lines 1-2000 of 5231; call read with offset=2001 for more]`.
  A complete read has no trailing note — the common case pays nothing.
- Empty file → `[file is empty: src/x.rs]`.
- `offset` beyond EOF → `[file has 120 lines; offset 500 is past the end]`, as `Ok`. It is
  information, not a failure.
- CRLF: a trailing `\r` is stripped for display and the output ends with
  `[file uses CRLF line endings]`, once. Invisible `\r` is how an `edit` mysteriously fails,
  and this note plus `edit`'s CRLF diagnostic close that loop from both sides.
- Binary: a NUL byte in the first 8 KiB → `Err(failed)` naming the size, rather than dumping
  replacement characters. Non-UTF-8 that is not NUL-bearing is decoded lossily and read.
- Path is a directory → `Err(failed)`: `"src is a directory; use glob to list files"`. The
  misuse is frequent enough to be worth a pointer.
- Missing file → `Err(failed)`: `"no such file: src/x.rs"`. No spelling suggestions: a
  suggestion that is wrong costs a whole call.
- Symlink to a file: followed (`stat` follows). A symlink loop surfaces as the OS error.

Default `limit = 2000`: large enough that the overwhelming majority of source files arrive in
one call, small enough that a stray 200k-line log does not depend on eviction to stay sane.

`evicted_body` override: §7.

### 8.2 `write`

```json
{
  "type": "object", "additionalProperties": false,
  "properties": {
    "path":    {"type": "string", "description": "File to write. Relative paths resolve against the working directory."},
    "content": {"type": "string", "description": "Complete new contents of the file. Replaces the file entirely."}
  },
  "required": ["path", "content"]
}
```

- Creates or replaces the whole file. There is no append mode and no partial write: `edit` is
  the tool for changing part of a file, and two ways to do one thing is how a model picks the
  wrong one.
- **Parent directories are created.** The counter-argument is real — a typo'd path silently
  succeeds and leaves a junk directory. It loses to this: the alternative forces the model to
  call `bash mkdir -p`, which moves work out of the constrained tool and into the unconstrained
  one. A harness should not make its safest tool insufficient. (§12 Q2.)
- **Atomic**: written temp-file-and-rename, `fsync`-free, so an interrupted write never leaves
  a truncated source file. When the target already exists, the path is canonicalized first —
  symlinks followed, matching `stat`'s own "follows symlinks" doctrine — and the temp file is
  created, written, and renamed into place in the *canonical* target's directory, which is not
  necessarily `path`'s own parent when an ancestor or the leaf is a symlink; a symlinked `path`
  therefore updates the file the link points at, since `rename` never follows symlinks and so
  never replaces the link itself. When the target does not yet exist there is nothing to
  resolve, and it is written at that literal path. Either way its mode is copied onto the temp
  file first when a prior file existed, so `rename` does not silently drop the executable bit —
  the bug that makes a rewritten script stop running.

  Honesty note: for a pre-existing target this means the seam's actual filesystem operations
  land on the canonicalized path, not literally `resolve(cwd, arg)` as handed to the call — §6's
  path guarantee describes the argument a tool passes to the seam, not the path the OS
  ultimately touches for a write. Containment for writes is therefore the sandbox's job, not
  this seam's — §6 concedes exactly this (a symlink can point anywhere no lexical check
  catches).
- Result: `[wrote src/a.rs: 42 lines, 1.2 KB]`, or `[overwrote src/a.rs: was 30 lines, now 42]`.
  The before/after is what lets a human spot a truncating write in the transcript.
- Existing path is a directory → `Err(failed)`.
- No read-before-write requirement here. That rule is answerable from the log and belongs to
  the orchestrator (§1); a tool-local cache of "files I have read" would be exactly the
  unloggable session state design.md 2.1 forbids.

### 8.3 `edit`

```json
{
  "type": "object", "additionalProperties": false,
  "properties": {
    "path":        {"type": "string",  "description": "File to edit."},
    "old_string":  {"type": "string",  "description": "Exact text to replace, copied verbatim from the file. Must appear exactly once unless replace_all is true."},
    "new_string":  {"type": "string",  "description": "Text to replace it with."},
    "replace_all": {"type": "boolean", "description": "Replace every occurrence instead of requiring exactly one. Defaults to false."}
  },
  "required": ["path", "old_string", "new_string"]
}
```

**Exact byte match, and a uniqueness requirement.** With `replace_all = false`, zero matches is
an error and two or more matches is an error; exactly one is replaced. This one rule is what
makes edits reliable, and the reasoning is worth keeping in front of whoever is tempted to
soften it:

> Every fuzzy-matching fallback ever shipped converts the failure mode "returned an error the
> model can fix in one turn" into "edited a different place than intended and reported
> success". The first costs a call. The second costs a debugging session, and the transcript
> gives no hint that it happened.

So: no whitespace normalization, no indentation repair, no nearest-match, no line-number
addressing. `edit` splices bytes.

Rejections, all `Err(failed)`:

| Condition | Message |
|---|---|
| 0 matches | `no match for old_string in src/lib.rs` + diagnostics below |
| ≥2 matches, `replace_all` false | `old_string appears 3 times in src/lib.rs (lines 12, 40, 58); add surrounding lines to make it unique, or set replace_all` |
| `old_string == new_string` | `old_string and new_string are identical` (the model misread the file; a silent no-op would read as success) |
| `old_string` empty | `old_string is empty; use write to create or replace a whole file` |
| file missing | `no such file: src/lib.rs; use write to create it` |

**Diagnostics on a failed match** are classification only — the tool never edits based on them.
Exactly three, each a cheap re-test of the same needle:

1. **Line-number prefix.** If `old_string` matches after stripping a `^ *\d+\t` prefix from
   every line: *"your old_string includes read's line-number prefixes; pass the file text
   itself"*. This is the most common failure and the direct cost of §8.1's format; paying for
   it with one diagnostic is cheaper than dropping line numbers.
2. **Line endings.** If it matches after converting the file's `\r\n` to `\n`: *"this file uses
   CRLF line endings; old_string uses LF"*.
3. **Trailing whitespace.** If it matches after stripping trailing spaces/tabs per line:
   *"the file has trailing whitespace on one or more of those lines"*.

If none apply, the error stands alone. No "did you mean" excerpt: a wrong guess is worse than
none.

Success body:

```
[edited src/lib.rs: 1 replacement at line 42]
    39	fn compute(input: &str) -> usize {
    40	    let trimmed = input.trim();
    41	
    42	    trimmed.len().saturating_sub(1)
    43	}
    44	
```

— the replaced region plus three lines of context, line-numbered *from the new file* so the
model can verify without a re-read, capped at 20 changed lines with `[… 480 more changed
lines]` beyond that. With `replace_all` and N > 1 replacements the body is the note alone
(`[edited src/lib.rs: 7 replacements at lines 12, 40, 58, 91, 104, 133, 176]`); echoing seven
regions is how a rename floods the context.

Writes go through the same atomic path as `write` (§8.2).

### 8.4 `bash`

```json
{
  "type": "object", "additionalProperties": false,
  "properties": {
    "command": {"type": "string", "description": "Shell command to run in the working directory."}
  },
  "required": ["command"]
}
```

One argument. No `cwd` (it is `ctx.cwd`; a per-call override would be a second source of truth
and a path-escape the orchestrator never sees — `cd x && y` inside the command is visible to
the parser instead). No `timeout` (core's, §2). No `intent` (§3). No `background` (2.3 already
overlaps calls; a background mode needs a process registry, which is state, which is `core`'s).

**Shell: `/bin/bash --noprofile --norc -c <command>`,** with the path resolved once at
`LocalExecOperations::new()` from a configured value rather than looked up on `PATH`, and a
loud error if it is absent. Two reasons, and one of them is a safety argument:

- design.md 3.5 classifies commands by parsing them with **tree-sitter-bash**. If the executor
  were `/bin/sh` — which is `dash` on Debian and `bash --posix` on macOS — the policy would be
  reasoning about a different language than the one that runs. Parser and executor must agree.
- `--noprofile --norc` keeps the run deterministic: no user aliases, no `~/.bashrc` PATH
  surgery, no per-machine surprises in a transcript that has to replay (3.10).

(§12 Q1 records the counter-position.)

Output capture: **separate pipes for stdout and stderr, drained by two reader threads.** The
threads are not optional — reading one pipe to EOF before the other deadlocks the moment the
unread pipe's buffer fills, which is the classic way a `cargo build` hangs a harness forever.
Interleaving is not attempted: it is already destroyed by the child's own buffering, and
attribution is the fact worth keeping.

Body:

```
<stdout verbatim>
[stderr]
<stderr verbatim>
[exit 101]
```

with the `[stderr]` section omitted when stderr is empty, the `[exit N]` line omitted on
success, and `[no output; exit 0]` when a successful command printed nothing. The command
itself is **not** echoed: it is already in the tool-use block the model just emitted, and the
renderer (§9) shows it to the human. This is exactly the split the body/renderer separation
exists for.

Outcomes:

- Exit code ≠ 0 is **`Ok`**, with `[exit N]`. A failing test suite is normal, expected agent
  input; classifying it `Failed` would poison the error taxonomy and the metrics derived from
  it (4.3, 3.10) with events that are not harness failures. deepagents makes the same call, and
  for the same stated reason: the model is expected to read the output and decide.
- Killed by signal → `Ok` with `[killed by signal 9]`.
- Timeout → `Err(timed_out)`, message = `command exceeded the 120s limit; partial output
  follows` + everything captured so far. Partial output is where the hang is, and events §9.4
  makes an oversized `Failed` message evictable exactly like an oversized `Ok`.
- Spawn failure, missing `cwd` → `Err(failed)`.

`stdout`/`stderr` are decoded lossily; a command that emits binary shows replacement
characters, which is its author's problem and not worth a mode flag.

### 8.5 `grep`

```json
{
  "type": "object", "additionalProperties": false,
  "properties": {
    "pattern":          {"type": "string",  "description": "Rust regex (no lookaround, no backreferences). Matched per line."},
    "path":             {"type": "string",  "description": "File or directory to search. Defaults to the working directory."},
    "glob":             {"type": "string",  "description": "Only search paths matching this glob, e.g. **/*.rs."},
    "case_insensitive": {"type": "boolean", "description": "Defaults to false."},
    "mode":             {"type": "string",  "enum": ["content", "files", "count"], "description": "content: matching lines. files: matching paths. count: matches per file. Defaults to content."},
    "context":          {"type": "integer", "minimum": 0, "description": "Lines of context around each match in content mode. Defaults to 0."}
  },
  "required": ["pattern"]
}
```

- Line-oriented: `.` does not cross a newline and there is no multiline mode. Stated in the
  description so it is not discovered by failure.
- Output follows GNU grep, which is what the training data looks like: `path:line:text` for
  matches, `path-line-text` for context lines, `--` between non-adjacent groups.
  `files` mode is one path per line; `count` mode is `path:N`.
- No `head_limit`. Truncating a search result is precisely the case design.md 3.4 replaced with
  eviction — and `grep`'s `evicted_body` (§7) turns an oversized search into per-file counts,
  which is more useful than a truncated head anyway.
- Skips: `.git` always; files containing NUL in the first 8 KiB; symlinked directories (the
  walker never follows them, which is also how it avoids cycles without bookkeeping). A
  trailing `[skipped 3 binary files]` appears only when the count is non-zero.
- Deterministic order: directory entries are sorted by name before recursion, so two runs over
  the same tree produce identical bytes. Tests depend on it and so does cache stability.
- No matches → `[no matches for "TODO" under src]`.
- Invalid regex → `Err(invalid_args)` with the `regex` crate's error, which points at the
  offending position and is directly actionable.

### 8.6 `glob`

```json
{
  "type": "object", "additionalProperties": false,
  "properties": {
    "pattern": {"type": "string", "description": "Glob over paths relative to the search root, e.g. src/**/*.rs. Supports *, ?, ** and [ranges]; * does not cross / or match a leading dot."},
    "path":    {"type": "string", "description": "Directory to search from. Defaults to the working directory."}
  },
  "required": ["pattern"]
}
```

- Matches **files only**. Directories as results are mostly noise for a coding agent, and
  `**/` patterns get confusing when both are eligible.
- Implemented by compiling the pattern to a `regex` over the relative path. The translation
  table:

  | Pattern construct | Regex | Segments matched |
  |---|---|---|
  | `**/` (anywhere, followed by `/`) | `(?:[^/]+/)*` | zero or more, including hidden ones |
  | trailing `/**` (pattern ends with `/**`) | the `/**` suffix compiles as a unit to `(?:/[^/]+)+`, appended after the literal prefix that precedes it (e.g. `src/**` → `^src(?:/[^/]+)+$`) | one or more, including hidden ones |
  | bare `**` (the whole pattern is exactly `**`) | `^.*$` | every relative path the walker yields, including hidden ones |
  | `*` | `[^/.][^/]*` at a segment start, `[^/]*` otherwise | zero or more chars, not crossing `/`; excludes a leading dot at a segment start |
  | `?` | `[^/]` | exactly one char, not crossing `/` |
  | `[a-z]` | passed through as a character class | — |
  | everything else | escaped | literal |

  One matcher engine in the crate, not two. `{a,b}` brace expansion is deliberately not
  supported — it doubles the translation's complexity for a pattern models rarely reach for,
  and two `glob` calls cost less than a subtly wrong matcher.

  **Why trailing and bare `**` get segment semantics too, not just `**/`.** The two new rows
  are an amendment (Task 3 review finding I2): the original table only special-cased the
  three-char `**/` sequence, so `src/**` degraded to two single-`*` translations and silently
  missed `src/a/b.rs` — while `Glob::description` already told the model "`**` matches zero or
  more path segments" without qualifying the position, and `src/**` (match everything under
  `src`) is the form the gitignore/globstar convention trains every model to reach for first. A
  matcher that only honors `**/` produces a *silent under-match* on that pattern — a search that
  looks complete but is not, this project's named serious failure class — rather than a loud
  error the model could act on. The ruling is to extend the matcher to what the description
  already promises, not to reword the description down to what the matcher used to do.

  **Dotfiles.** Both new forms follow `**/`'s existing precedent (traverses hidden
  directories) rather than `*`'s (excludes a leading dot): `**` in any position is a *segment*
  operator, not a *name* matcher, so it carries no opinion about a segment's first character.
  `src/**` therefore matches `src/.hidden/x`, and bare `**` matches `.hidden`.

  **Known residual, ratified close-as-won't-fix.** A `**` not adjacent to `/` on either side —
  e.g. `src/**.rs`, where `**` is immediately followed by `.rs` with no separating `/` — falls
  outside every row of the table above and degrades to two independent single-`*` translations,
  matching only within one path segment rather than the description's unqualified "zero or more
  path segments." Same overpromise family as the `a/**`-where-`a`-is-a-file case (unreachable in
  practice, since `glob` returns files only): narrow, since models rarely place `**` mid-segment,
  and not special-cased for the same reason `{a,b}` brace expansion is not — a correct four-way
  branch costs more than a well-documented, slightly-too-narrow three-way one.
- Output: matching paths, one per line, sorted lexicographically, then `[42 matches]`. Sorting
  by modification time (recently-touched first) is genuinely useful and genuinely
  non-deterministic; it is recorded as an experiment rather than shipped, because deterministic
  output is what makes replay (3.10) and these tests exact.
- Same skips as `grep`: `.git`, and symlinked directories are not descended.
- No matches → `[no files match src/**/*.rs under .]`.

### 8.7 `memory`

*Added 2026-09-03 (memory-plan.md Task 10, Amendment 9). A pointer, not a second specification.*

`memory` is a built-in of `catalog()`, appended last, and its behaviour is ruled by
[memory.md](memory.md) §4 rather than restated here: §4.3 for the three operations
(`add`/`replace`/`remove`, hermes' shape), §4.5 for the failure table and for the one asymmetry
worth knowing before reading this document's conventions — **reads degrade honestly, writes do
not**: a missing or unreadable `MEMORY.md` is an absence that shortens the prompt, while a write
that cannot be done correctly is a `ToolFailure`, never a silent partial success. Two properties
belong here because they are this document's own invariants rather than memory's: it takes **no
`path` parameter** (§2.1's note above, memory.md §4.6), and it keeps `evicted_body`'s default —
§7's eviction seam never fires for it, because its results are a sentence long.

---

## 9. Prompts and renderers

### 9.1 Prompt snippets

Two model-facing texts per tool, with a rule to keep them from drifting into each other:

- **`description`** (in the schema, sent on every request): what the tool does, what each
  argument means.
- **`prompt_snippet`** (in the system prompt, only when the tool is active): usage discipline —
  what a good call looks like and which mistakes to avoid.

Examples of the intended register:

```
edit:  Prefer edit over write for changing an existing file. old_string must appear exactly
       once — include the lines above and below it if it does not. Copy it from the file
       verbatim, without read's line-number prefixes.

bash:  Use read, grep, and glob instead of cat, grep, and find: they are cheaper and their
       output is structured. Reach for bash when a command has an effect — building, testing,
       git — rather than to look at files.
```

`bash`'s snippet names other tools, which couples it to the catalog. That coupling is
deliberate and cheap: it is guidance about *bash's* misuse, so it belongs to bash, and v1 ships
the six together (a test asserts it). If a future configuration disables `grep`, the snippet is
mildly stale prose, not a broken prompt.

`prompt_section` concatenates snippets under one fixed heading in catalog order and adds no
text of its own, so removing a tool removes exactly its lines — pi's property, which is what
makes a read-only session's prompt honestly shorter.

### 9.2 Renderers

Renderers are for humans. They are **pure functions of what the log contains** — args and the
projected outcome — with no filesystem access and no state, because a resumed or replayed
session must render identically to the live one, and there is nothing left to consult by then.

```rust
/// What `core` hands a renderer. `Evicted` is not a `ToolOutcome` variant: it is what the
/// projection produces after a `Supersede`, and a client that renders the shadow needs to
/// know it is looking at a preview.
pub enum ResultView<'a> {
    Ok { body: &'a str },
    Failed { class: ErrorClass, message: &'a str },
    Synthetic { reason: SyntheticReason, message: &'a str },
    Evicted { body: &'a str, path: &'a str, tokens: u64 },
}

/// For the three cases that are a plain outcome. `Evicted` is built by `core` from the shadow.
pub fn view(outcome: &ToolOutcome) -> ResultView<'_>;
```

Renderers stay deliberately dumb. `render_call` formats the arguments
(`read src/lib.rs:1-2000`, `bash $ cargo test -q`, `edit src/lib.rs`); `render_result` reports
the first bracketed note if the body has one, otherwise a line count, and failure messages
verbatim. It never re-derives facts by parsing prose — the `[...]` convention (§8) is a format
this crate emits and may therefore read back, and everything else is counted, not parsed.

**Panic-freedom is a contract, not a hope.** `ToolCallRef.args` on the surface is what the
*model* said, including calls that failed validation and never ran, so a renderer will be
handed `{"path": 42}` and `null`. A shared test drives every renderer with a fixed list of
malformed arguments and asserts it returns a string.

**Where the rendered line goes in v1: to `core`, and no further.** `cli` cannot depend on
`tools` (4.2) and renders generically from `events`. Delivering per-tool renderings to a client
needs a protocol field, and that is the TUI's decision to make when it arrives (3.7). Recorded
in §12 Q3 so nobody concludes the hook is unused and deletes it — `core`'s live activity
display is its first consumer.

---

## 10. Testing

Every tool is tested against a real temporary directory; every fallible path is tested against
a fake `FsOperations`/`ExecOperations`.

- **`TempDir`** is ~30 lines of test-only helper (`std::env::temp_dir()` + pid + an atomic
  counter, recursive delete on `Drop`). Not `tempfile`: it is a dependency in a crate whose
  dependency list is a reviewed artifact, and `check_boundaries.py` scans dev-dependencies too,
  so adding it later is a deliberate map edit — the sanctioned escape if the hand-rolled helper
  ever flakes.
- **Fault injection.** `FailingFs` returns a configured `io::Error` for a chosen operation;
  every tool that can fail on I/O has a test that proves the error reaches the model as a
  `ToolFailure` with a message naming the path.
- **bash portability.** Test commands are POSIX only — `printf`, `exit 3`, `sleep`, `pwd` — no
  GNU-isms, no bashisms, even though the executor is bash. Coverage: exit code, stderr
  separation, cwd honoured, `EnvSpec::Exact` hermetic env, timeout kill with partial output,
  large output (a `yes`-style loop) not deadlocking the pipes.
- **Determinism.** `grep` and `glob` over the same tree twice produce byte-identical output.
- **Golden catalog snapshot.** `tests/catalog_snapshot.rs` compares
  `snapshots(&catalog())` + `prompt_section(&catalog())` against a committed file. Its failure
  message says what the failure *means*: *"the tool catalog changed — this invalidates the
  prompt cache prefix for every existing session (design.md 2.7,
  `CacheBreakReason::ToolCatalogChanged`). Update the snapshot deliberately."* This is the same
  discipline as `events`' surface census and the `ALLOWED` map: the guard exists so the change
  is reviewed, not prevented.
- **Schema invariants** (§3) run over all six as a single parameterised test.
- **Path guarantee**: for each path-taking tool, a fake `FsOperations` records the paths it was
  handed and the test asserts they equal `resolve(cwd, arg)`.

v1 targets Unix (mode preservation, `/bin/bash`, signals). The crate states that rather than
implying portability it has not tested.

---

## 11. Worked examples

### 11.1 A read that fits

`read { "path": "src/main.rs" }` on a 3-line file:

```
     1	fn main() {
     2	    println!("hi");
     3	}
```

`ToolOutcome::Ok { content: [Text{..}] }`. No trailing note — the file arrived whole.
`render_call` → `read src/main.rs`; `render_result` → `3 lines`.

### 11.2 An edit that fails, then succeeds

`edit { path: "src/lib.rs", old_string: "    42\tlet x = 1;", new_string: "    let x = 2;" }`

```
Err(ToolFailure::failed(
  "no match for old_string in src/lib.rs — your old_string includes read's line-number \
   prefixes; pass the file text itself"))
```

→ `ToolOutcome::Failed { class: ToolFailure, message: … }`. The model retries with
`old_string: "let x = 1;"`, which occurs once:

```
[edited src/lib.rs: 1 replacement at line 42]
    39	fn compute(input: &str) -> usize {
    40	    let trimmed = input.trim();
    41	
    42	    let x = 2;
    43	}
```

### 11.3 An oversized failing build, evicted

`bash { "command": "cargo build" }` → exit 101 with 3.1 MB on stderr. The tool returns
`Ok(body)` — a non-zero exit is not a tool failure — where `body` is
`[stderr]\n<3.1 MB>\n[exit 101]`.

`core` appends the full `ToolResult` (events seq 25), decides it is oversized, writes
`.hephaestus/out/2f9c.txt`, counts 812,431 tokens, and calls

```rust
tool.evicted_body(&args, &body, &Eviction { path: ".hephaestus/out/2f9c.txt".into(),
                                            bytes: 3_251_002, tokens: 812_431 },
                  budget)
```

which returns (default head/tail — `bash` does not override):

```
[output too large: 3.1 MB, ~812431 tokens — full output saved to .hephaestus/out/2f9c.txt]
   Compiling hephaestus-core v0.1.0 (/repo/crates/core)
error[E0308]: mismatched types
  --> crates/core/src/orchestrator.rs:88:19
[… 41028 lines omitted …]
error: could not compile `hephaestus-core` (lib) due to 214 previous errors
[exit 101]
```

`core` appends the `Shadow { Supersede { target: (0,0)/Results/1 }, ToolResult { content },
OversizedOutput { path, bytes, tokens } }`. Had the same command been classified `Failed`
instead, everything above would be byte-identical — which is the point of events §9.4's
inheritance rule.

### 11.4 A grep too big to show

`grep { pattern: "unwrap\\(", path: "crates" }` → 7,213 matches. `core` evicts; `grep`'s
override produces:

```
[7213 matches in 412 files — too large to show; full output saved to .hephaestus/out/7b10.txt (~91k tokens)]
crates/core/src/loop.rs: 143
crates/server/src/store.rs: 98
crates/events/src/log.rs: 71
… 409 more files
[narrow with path or glob, or use mode="files"]
```

Head/tail of the raw match list would have described two directories out of four hundred.

---

## 12. Open questions

Contestable choices, flagged rather than silently decided.

**Q1 — `bash` executes `/bin/bash --noprofile --norc`, not `/bin/sh`.**
The argument is grammar agreement: design.md 3.5 classifies commands with tree-sitter-bash, and
a policy that parses bash while the executor runs `dash` is reasoning about a different
language than the one that runs. The cost is a hard dependency on a bash binary and a slightly
larger executed language than POSIX. A reviewer who values a minimal executed surface over
parser/executor agreement would choose `/bin/sh` and constrain the model's dialect in the
prompt instead. Worth a human ruling because it is the one choice here that the sandbox and
policy work both inherit.

**Q2 — `write` creates missing parent directories.**
Chosen because the alternative pushes `mkdir -p` into `bash`, moving work from the constrained
tool to the unconstrained one. The cost is real: a typo'd path succeeds and leaves a junk
directory, and there is no undo. The alternative — fail with `parent directory does not exist:
src/moduel` — is one extra call for a legitimate new module and one avoided mess for a typo.
Reasonable people differ; it is a one-line change in either direction.

**Q3 — How does a tool's rendering reach a client?**
Renderers exist (3.3 requires them) and `core` is their only v1 consumer, because `cli` cannot
depend on `tools` and the client protocol has no field for a per-tool rendered line. The
options are: (a) status quo — clients render generically from `events`, `core` uses renderers
for its own live display; (b) `core` attaches the rendered line to the protocol's tool-result
view, making it a protocol addition; (c) the TUI links `tools` directly, which the crate graph
forbids today. This spec assumes (a) and flags that (b) is the likely answer when the TUI
lands (3.7) — a decision for `protocol`, not for this crate to pre-empt.

**Q4 — No `.gitignore` awareness in `grep`/`glob` (§5.2).**
v1 skips only `.git` and binaries, so a search in a repo with a populated `target/` returns
build artifacts. Fixing it means the `ignore` crate (a real dependency) and a real behaviour
loss: a harness that cannot see its own build output cannot debug a build. Deferred as an
experiment with a measurable question rather than decided by default, but it will be the first
complaint in real use, and it is worth knowing that in advance.

**Q5 — `grep`'s `evicted_body` re-derives structure by parsing its own text output.**
`execute` builds `hits: Vec<FileHit>` with exact per-file match counts, then discards it once
`body` is assembled; `evicted_body` (§7) receives only `full: &str` and `args`, not that
structure, so it recovers per-file counts by parsing GNU-format `path:line:text` /
`path-line-text` output — a grammar that is inherently ambiguous once a path may itself contain
colons or hyphen-digit-hyphen runs. Three review rounds hardened that parser into a two-pass
classifier with three documented residual families: an established-prefix veto that can drop a
file named `<other>-N-...` at `context > 0` (R1); a colon-path match line's own path colliding
with the `:N:` separator grammar under the same veto (R3); and the base case, a path containing
a literal `:<digits>:` substring, which truncates unrecoverably regardless of context
(`notes:1:draft.txt`, documented and pinned). Two exits, addressed to `core`'s eviction-seam
design rather than decided here: (a) carry structure through the seam — change
`Tool::evicted_body`'s signature so `core` hands back what `execute` already computed instead of
only the rendered text, which is `core`'s contract to redesign (§7); or (b) derive the preview
from count mode's own `path:N` rendering via `parse_count_lines`, already ambiguity-free (its
whole remainder after the path is the digit count, nothing else to collide with), rather than
parsing content mode's richer and genuinely ambiguous grammar.

**Ruling: exit (a) taken.** `core` spec §7 rules this; see that spec for the reasoning, not
repeated here. `Tool::execute` returns `ToolOutput { body, eviction_hint }` (§2); `grep`
serializes its `Vec<FileHit>` into the hint and `evicted_body` (§7) reads it back instead of
parsing `full`. The two-pass classifier this question described — `naive_colon_path`,
`has_established_dash_prefix`, `parse_content_lines`, and every residual family they carried
(R1, R3, the base `notes:1:draft.txt` case) — is deleted along with the parse it existed to
patch; the defect class closes because there is no longer a shared grammar to be ambiguous about
in the first place. Landed as core-crate-plan.md Task 1, the same prerequisite shape as `cli`'s
Task 1 and `events`' Tasks 7–10.
