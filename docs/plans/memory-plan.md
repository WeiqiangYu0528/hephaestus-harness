# Implementation Plan — memory (the instruction chain, the `MEMORY.md` layer, the appended tool)

Executable by implementer subagents working test-first. **Ten tasks** in dependency order; each
is self-contained given the Global Constraints plus that task's own text, and each is
independently re-launchable from a partially-built tree. The tree compiles and
`cargo test --workspace` is green **after every task**, not only at the end.

Spec: **[docs/design/memory.md](../design/memory.md)** (2026-09-01) — **authoritative**. Its
rulings are decided; this plan sequences them and does not re-open them. Where implementing one
surfaces a contradiction with a sibling spec, it goes in
[Amendments this plan requires](#amendments-this-plan-requires) rather than being patched
silently.

Parent decision records: **[docs/design.md](../design.md)** — 2.7 (the frozen prompt), 3.3 (the
six-tool catalog), 3.8 (project instructions), 3.12 (memory, deferred), 4.1 (config precedence);
**[docs/design/core-crate.md](../design/core-crate.md)** §10, §13 Q5;
**[docs/design/tools-crate.md](../design/tools-crate.md)** §1, §6;
**[docs/design/events-crate.md](../design/events-crate.md)** §3, §8.2.

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the **Memory** row currently has no
hypothesis; memory.md §0.1 supplies it and **Task 10 records its measurement**.

Form and closest content precedent: [diffs-plan.md](diffs-plan.md) — a subsystem landing across
several crates with a pre-registered version-cost prediction and a closure task that measures it
rather than asserting it. The difference between the two is the whole point of this one:
diffs-plan predicted three constants moving; **this plan predicts none.**

**Where this plan sits in the batch.** [compaction.md](../design/compaction.md) §8.7 endorses the
coordinator's order **compaction → todo → skills → memory → MCP → subagents**, which puts this
plan **fourth**. Written for that order but not dependent on it: every task that touches shared
machinery ([skills.md](../design/skills.md)'s `core::instructions`, the injected home directory,
`tools::catalog()`'s ordinal) says what it does when the sibling landed first and what it does
when it did not. If the order holds, Tasks 1, 2 and 4 are mostly *consumption* of machinery that
already exists, and this plan gets smaller rather than larger.

---

## What this plan owns

| Item | Owner |
|---|---|
| The instruction precedence chain (memory.md §2) | **this plan, Tasks 1–4** |
| The memory file as a `Preamble` layer (memory.md §5) | **this plan, Task 5** |
| The `memory` tool (memory.md §4) | **this plan, Tasks 6–7** |
| The end-to-end proof and the census (memory.md §0.1) | **this plan, Tasks 8–9** |
| Documentation closure and the experiment record | **this plan, Task 10** |

**Not in scope, by ruling, and a task that seems to need one is a plan defect to raise rather
than a scope to reinterpret:**

- **No embeddings, no index, no vector store, no `memory_search`, no recall machinery.** The
  maintainer's ruling of 2026-09-01 excluded all of it by name.
- **No pre-compaction memory flush**, and therefore no `CompactionHooks::before` consumer.
  compaction.md §8.2 offers the seam; memory.md §9.2 declines it for v1 because a flush is an
  automatic write. A task that wires the hook has re-opened the maintainer's ruling.
- **No global memory file.** memory.md §3.3. The global layer is instructions-only.
- **No second memory file** — no `USER.md`, `SOUL.md`, `DREAMS.md`, no dated `memory/*.md`.
- **No protocol surface.** memory.md §6. No `memory/*` method, no capability, no
  `PROTOCOL_VERSION` bump. A task that adds one has contradicted §6 and must raise it.
- **No mid-session re-injection**, for instructions or memory. core-crate.md §13 Q5 is upheld
  (memory.md §2.7, §5.3).
- **No `@path` imports, no conditional/`paths:`-frontmatter injection, no uppercase name
  variants, no global interop root (`~/.claude/CLAUDE.md`).** memory.md §2.3, §8 Q12.
- **No `UserMessage` of any kind, and no `UserOrigin` variant.** memory.md §9.1 declines skills'
  ask 2 and ask 3; a task that appends a prelude message has contradicted §5.2.
- **No new external dependency, anywhere.** No `tempfile`, no `walkdir`, no `dirs`.
- **No new crate, and no edit to `scripts/check_boundaries.py`.** memory.md §7: the boundary map
  is unchanged. A task that needs to edit it has found a spec defect.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**
Code comments cite these by number, as `core`'s, `gateway`'s and `vcs`'s do.

### Inherited — preconditions, not suggestions

1. **Exactly one `Preamble` per session, authored at session start.** No task may add a second
   `author_preamble` call, re-author a preamble, or introduce any path that rebuilds the system
   prompt mid-session. `EventLog::append`'s `PreambleAlreadyPresent` is the enforcement; nothing
   here routes around it.
2. **The closed surface is untouched.** `SurfaceEvent::VARIANTS` stays 5, `surface_set_is_closed`
   unchanged, `ShadowOp::VARIANTS` stays 2. No task appends a `Shadow` for anything in this plan
   (memory.md §5.4).
3. **No async runtime.** No `tokio`, `async-std`, `futures`. Every filesystem call is blocking,
   through `FsOperations`.
4. **No `HashMap`/`HashSet` anywhere iteration order can reach an event, a serialized value, or a
   rendered string** (CLAUDE.md, Determinism). The instruction chain's directory list, the
   de-duplication set, and the memory file's parsed entries are all `Vec`/`BTreeSet` — and the
   chain's output is *directly* a rendered string in the `Preamble`, so this one is not
   theoretical.
5. **`std::fs` and `std::process::Command` appear only behind `tools::ops`.** No task may call
   `std::fs` from `core`, from the new `roots` module, or from the `memory` tool. Everything goes
   through `FsOperations`. Test fixtures may use `std::fs` directly, exactly as
   `crates/core/src/prompt.rs`'s existing `TempDir` helper already does.
6. **No environment reads outside `cli`.** The home directory is read by
   `crates/cli/src/main.rs` (which already reads `$HOME` inside `resolve_state_dir_from`) and
   *injected* into `Server`, never read by `server` or `core`. This is the `Clock` seam's rule ("timestamps are injected, never
   `SystemTime::now()` in logic") applied to a path, and it is what keeps `Server::handle`
   testable without touching process-wide state.
7. **Determinism of the assembled prompt.** `assemble_system_prompt` stays pure: the same inputs
   produce the same bytes. `prompt_is_byte_stable` in `crates/core/src/prompt.rs` is an existing
   test and must keep passing with the new layers.
8. **Constants cite provenance.** Every new constant lands in `crates/core/src/config.rs` with a
   `PROVENANCE:` comment naming the peer harness and report it came from, and is covered by that
   file's existing `every_constant_has_a_provenance_comment` self-reading test. "Seemed
   reasonable" is not provenance; `PROVENANCE: NONE — an invented bound, flagged as such` is
   (memory.md §2.6's `MAX_INSTRUCTION_DEPTH`).
9. **Lints.** `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` unchanged on every touched
   crate. Edition 2024, default `cargo fmt`.
10. **Test-first**, inline `#[cfg(test)] mod tests` unless the task says otherwise (end-to-end
    suites live in `crates/*/tests/`).
11. **Amend in the same commit.** When behaviour differs from what a spec says, the spec changes
    in that commit or the change does not land (CLAUDE.md). Amendments this plan already knows it
    needs are listed at the bottom; a new one is raised, not absorbed.

### Specific to this plan

12. **No version constant moves — stated as a delta of zero, never as a literal.**
    `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION` and `server::DB_SCHEMA_VERSION` end
    this plan at **exactly the values they held when it started**. No task may write
    `assert_eq!(SCHEMA_VERSION, 3)`: two sibling specs ([skills.md](../design/skills.md) §9,
    [todo.md](../design/todo.md) §7) each predict +1 to two of these, so a literal is stale the
    moment either merges (memory.md §7). Capture the baseline at Task 1 and assert against the
    captured value. A task that believes it must bump one has falsified memory.md §0.1's headline
    prediction and must **stop and report** before implementing, not bump and continue.
13. **Zero lines in `crates/events`, `crates/protocol`, `crates/tui`, `crates/gateway`,
    `crates/vcs`, and `web/`.** Task 9 proves it with `git diff --stat`. A task that finds itself
    editing one of these has found a spec defect.
14. **`scripts/check_boundaries.py` is not edited.** No `ALLOWED` row, no `EXTERNAL` row, no
    `WEB_*` row changes. `core → tools` and `server → core` already exist and are the only edges
    used.
15. **This plan adds no field to `ToolContext`.** memory.md §4.2. Its field set is unchanged *by
    this plan* and its construction sites compile untouched. **This is a claim about memory, not
    a claim about the struct** (revised after cross-review, 2026-09-01): [mcp.md](../design/mcp.md)
    §10 adds `mcp: &dyn McpOperations` when MCP lands **fifth**, after this plan, and that is
    expected rather than a conflict — memory needs no field either way, because its target comes
    from `ctx.cwd` alone. A task *in this plan* that wants a new field has found a spec defect and
    must raise it.
16. **The `memory` tool takes no path parameter, ever.** memory.md §4.6. Its target is derived
    from `ctx.cwd` alone. Task 6 pins this with a test against `input_schema`, so a later edit
    that adds one fails a test rather than a review.
17. **Honest degradation, values not errors, for reading.** A missing instruction file, an
    unreadable one, a missing global directory, a missing memory file: all are *absences* that produce a
    shorter prompt, never an error that fails `session/create`. The existing
    `read_project_instructions` already behaves this way and the chain must not regress it.
    **Writing is the opposite** (memory.md §4.5): a `memory` write that cannot be done correctly
    is a `ToolFailure`, never a silent partial success.
18. **`tools::catalog()`'s order is part of the cache prefix.** `memory` is **appended** — it
    becomes the catalog's new **last** entry, after whatever entry is last when this plan starts
    (`glob` at the baseline; todo's entry if todo landed first, which the endorsed order says it
    did). Stated as a **position, never as an ordinal or a total** (revised after cross-review,
    2026-09-01): the catalog grows by exactly one, and the census test is the only place a number
    belongs. No task reorders any existing entry.
19. **No exhaustive match gets a `_` arm** on any set this plan touches. Nothing here adds a
    variant to a closed set, so this constraint mostly means: do not *introduce* a new closed set
    with a wildcard, either.

---

# Part I — the instruction precedence chain (no new tool, no memory)

Tasks 1–4 repair design.md 3.8. Nothing about memory exists yet, and `cargo test --workspace`
stays green throughout. This is deliberate: the chain is the riskier half (it changes what every
existing session's prompt contains) and it lands and is proven before a new tool is added on
top of it.

## Task 1: `crates/tools/src/roots.rs` — `project_root`, and the baseline capture

**Files:** `crates/tools/src/roots.rs` (new), `crates/tools/src/lib.rs`.

The **one carve-out** from skills' Ruling S2 (memory.md §9.1): everything else in the shared
reader family lives in `hephaestus_core::instructions`, but `project_root` cannot, because the
`memory` **tool** needs it (Task 6) and `tools` may not depend on `core`. One public function:

```rust
/// The nearest ancestor of `cwd` (inclusive) containing a `.git` entry — file or directory,
/// so a linked worktree resolves exactly as a normal checkout does. `cwd` itself when there
/// is none (memory.md §2.3: this is what makes a non-repository workspace behave exactly as
/// it did before the chain existed).
///
/// The one piece of `hephaestus_core::instructions`' family (skills.md Ruling S2) that lives
/// here instead: `tools` is the only crate both `core::instructions` and `tools::tools::memory`
/// can reach (memory.md §9.1).
pub fn project_root(fs: &dyn FsOperations, cwd: &Path) -> PathBuf;
```

`.git` detection is `fs.stat(dir.join(".git")).is_ok()` — presence, not kind, so a worktree's
`.git` *file* and a checkout's `.git` *directory* are the same answer (Constraint 5: no
`std::fs::metadata`).

**Also in this task, and it is not bookkeeping:** record the three version constants' current
values in the completion note. Constraint 12 forbids literals in assertions, so Task 9 asserts
against *this* captured baseline; if a sibling merged between Task 1 and Task 9, the captured
value is what makes the delta-of-zero claim checkable at all.

**Tests first:** a four-deep fixture with `.git` at level 1 returns level 1 from every level;
`.git` as a *file* is found identically; no `.git` anywhere returns `cwd` itself; a path with `..`
components normalizes before walking; a `cwd` at the filesystem root terminates.

**Done:** `cargo test -p hephaestus-tools` green; `python3 scripts/check_boundaries.py` green
(unchanged — Constraint 14); `grep -rn 'std::fs' crates/tools/src/roots.rs` finds nothing outside
`#[cfg(test)]`.

**Coordination:** if skills' Task that creates `core::instructions` has already landed, this task
adds only `project_root` and **does not** duplicate `RootChain` or `read_text`. If it has not,
this task still adds only `project_root` — Task 2 declares the rest, and the closure task
reconciles.

## Task 2: `crates/core/src/instructions.rs` — the chain, the merge, the caps

**Files:** `crates/core/src/instructions.rs`, `crates/core/src/prompt.rs`.

**This is skills' module, adopted rather than duplicated** (memory.md §9.1, skills.md Ruling S2).
If skills has landed it, extend it; if not, create it in the shape skills-plan describes — `Root`,
the pure `RootChain::resolve(project_root, home, leaf)`, the IO-taking
`resolve_for_cwd(fs, cwd, home, leaf)`, `read_text(fs, path, cap) -> ReadOutcome` — and the closure
task records which spec created it.

> **[skills-plan.md](skills-plan.md) owns `resolve`'s signature; this plan consumes it** (revised
> after cross-review, 2026-09-01). The form adopted here previously read
> `RootChain::resolve(cwd, home)`, which matched skills-plan's signature line but not its prose:
> that prose always promised a *subdirectory* argument "*so memory can ask for its own leaf under
> the same six parents*", and without the parameter there was no way to ask for a leaf through the
> shared seam at all — which would have forced exactly the second, differently-ordered resolution
> Ruling S2 exists to prevent. skills-plan's settled shape splits the seam in two: a pure
> `RootChain::resolve(project_root: &Path, home: Option<&Path>, leaf: &str) -> Vec<ResolvedRoot>`
> with no IO, and a thin `resolve_for_cwd(fs, cwd, home, leaf)` that does the `.git` walk via
> `tools::roots::project_root` and calls `resolve`. This task passes memory's leaf (`"MEMORY.md"`)
> through `resolve_for_cwd` rather than re-deriving the parents.

**Do not write a second capped read**: `read_text`'s
`Present`/`Absent`/`TooLarge`/`Unreadable` is the honesty vocabulary both specs use, and two
answers to "why isn't my file loading" is the inconsistency Ruling S2 exists to prevent.

Replace `prompt.rs::read_project_instructions(fs, cwd) -> Option<String>` with:

```rust
/// The merged project-instruction layer (memory.md §2). Total, never fails: absence of every
/// file yields `Instructions::default()` with `text: None`, exactly as the single-directory
/// predecessor returned `None`.
///
/// `home` is the injected user home directory, `None` when none is discoverable — the same
/// parameter `resolve_for_cwd(fs, cwd, home, leaf)` takes, so the global root
/// (`~/.config/hephaestus/`, skills.md §3.1 rank 3) is resolved once, one way.
pub fn load_instructions(
    fs: &dyn FsOperations,
    home: Option<&Path>,
    cwd: &Path,
) -> Instructions;

pub struct Instructions {
    /// The assembled layer, headers and teaching sentence included. `None` when no file was
    /// found anywhere.
    pub text: Option<String>,
    /// Provenance, for tests and for a future `InstructionsLoaded` event (memory.md §8 Q11).
    /// Nothing serializes this in v1.
    pub sources: Vec<InstructionSource>,
}
```

Per directory, first match of `["AGENTS.override.md", "AGENTS.md", "CLAUDE.md"]` wins
(memory.md §2.2). Content is `String::from_utf8_lossy`-decoded and trimmed, exactly as today.

The merge is memory.md §2.4's, literally:
- **Exactly one file found → the teaching sentence and the separator are BOTH omitted**, and the
  output is byte-identical to the old function's. This is a *test*, not a comment (below).
- Two or more → the teaching sentence with the interpolated count, then one
  `--- instructions: <abs path> ---` line per file, then its trimmed content, blank-line
  separated.
- Per-file over-cap → truncate at a **line boundary** and render
  `--- instructions: <path> (truncated: N bytes omitted) ---`.
- Total over-cap → stop taking files, append one notice line naming the omitted file count and
  their combined bytes.

**Tests first:** the byte-identical single-file assertion, written as
`assert_eq!(load_instructions(..).text, Some(old_expected))` against a fixture whose old-function
output is spelled out in the test; order across four levels; `AGENTS.override.md` beats
`AGENTS.md` in the same directory and does **not** suppress other directories; a directory with
no file leaves no gap and no stray separator; the teaching sentence's count matches the number of
separators; per-file truncation never splits a line (assert the last kept byte is a `\n`); total
truncation drops from the inner end and says so; a non-UTF-8 file is included lossily and does not
fail; `sources` matches the separators one-for-one.

**Done:** `cargo test -p hephaestus-core prompt::` green; `read_project_instructions` no longer
exists and its one caller is red until Task 4 — **so this task and Task 4 land in one commit**
(noted here rather than discovered).

## Task 3: `crates/core/src/config.rs` — the constants

**Files:** `crates/core/src/config.rs`, and the inline consts Tasks 1–2 held.

`MAX_INSTRUCTION_FILE_BYTES`, `MAX_INSTRUCTION_TOTAL_BYTES`, `MAX_INSTRUCTION_DEPTH`,
`MAX_MEMORY_BYTES`, `MAX_MEMORY_ENTRIES`, each with the `PROVENANCE:` comment memory.md §2.6 and
§4.5 give **verbatim** — including `MAX_INSTRUCTION_DEPTH`'s
`PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up`, with memory.md
§8 Q5 named as the measurement that replaces it.

The three claude-code/openclaw numbers cite the report file **and** the specific mechanism
(`reports/claude-code.md` — the 200-line / 25 KB `CLAUDE.md` cap; `reports/openclaw.md` —
`DEFAULT_BOOTSTRAP_TOTAL_MAX_CHARS`). A citation that names a harness but not the mechanism is
not provenance under Constraint 8.

No constant is duplicated in `tools`: Task 1's carve-out is `project_root` alone, which takes no
cap, and Task 6's tool constants (`MAX_MEMORY_BYTES`, `MAX_MEMORY_ENTRIES`) are declared in
`tools` because `tools` cannot depend on `core`. Those two are the only duplicated pair; both
comments name the other and a test in `core::config` asserts equality against `hephaestus_tools`'
public copies — a compile-time-visible link in the one direction the boundary map allows.

**Done:** `every_constant_has_a_provenance_comment` green, and proven to still bite by adding a
comment-less constant in a scratch edit, watching it fail, and reverting — record the observation
in the completion note, do not commit the failing state.

## Task 4: `server` and `cli` — injecting the home directory

**Files:** `crates/server/src/dispatch.rs`, `crates/cli/src/main.rs`,
`crates/server/tests/` (a new file or an existing end-to-end one).

`Server` gains `home_dir: Option<PathBuf>` and **one setter**, not a new constructor parameter:

```rust
/// The user's home directory, injected rather than read (Global Constraint 6), from which
/// the global root `~/.config/hephaestus/` is derived (memory.md §2.3, skills.md §3.1 rank 3).
/// `None` — every existing construction site, and every test — means no global layer, which
/// is honest rather than degraded: the chain simply starts at the project root.
///
/// **Shared with skills**: `resolve_for_cwd(fs, cwd, home, leaf)` takes the same value. If skills
/// landed first this field already exists and this task only wires the new call site.
pub fn with_home_dir(mut self, dir: PathBuf) -> Self;
```

Every existing `Server::new` / `with_ingredients` / `with_controls` call site compiles
**unchanged**, which is the whole reason for a setter over a parameter. `finish_create_session`
calls `load_instructions(&LocalFsOperations, self.home_dir.as_deref(), Path::new(cwd))` and
passes the result into `assemble_system_prompt`.

`cli` passes the home directory into every `Server` it builds — the `serve`, `serve --listen`,
`repl`, and in-process-TUI paths alike. **It already reads `$HOME`**, inside
`resolve_state_dir_from(heph_state_dir, home)` (`crates/cli/src/main.rs`), so this is a second
consumer of a value that file already has, not a new environment read anywhere (Constraint 6).
Factor the read out if that is cleaner, but do not move it out of `cli`.

**Tests first:** a `Server::new` with no home directory produces exactly today's prompt for a
single-`AGENTS.md` cwd (regression proof); a server built `with_home_dir` pointed at a fixture
containing `.config/hephaestus/AGENTS.md` produces a two-file merged layer; the global file
appears **first**; a home directory with no `.config/hephaestus/` is an absence, not an error
(Constraint 17); `Server::handle` still returns `Vec<ServerMessage>` and spawns no thread.

**Done:** `cargo test --workspace` green; `git diff --stat` shows `crates/protocol` and
`crates/events` at **zero lines** (Constraint 13, first checkpoint).

---

# Part II — memory

## Task 5: the memory layer in the `Preamble`

**Files:** `crates/core/src/instructions.rs`, `crates/core/src/prompt.rs`,
`crates/server/src/dispatch.rs`.

The read half only — no tool yet, so the file is human-authored. This is a shippable slice on its
own: a user who writes `.hephaestus/MEMORY.md` by hand gets it in their prompt.

```rust
/// `<project_root(cwd)>/.hephaestus/MEMORY.md` (memory.md §3.2), read once at session start.
/// Absent, unreadable, or empty -> `None`, which omits the layer entirely.
pub fn read_memory(fs: &dyn FsOperations, cwd: &Path) -> Option<String>;
```

`assemble_system_prompt`'s signature becomes
`assemble_system_prompt(identity: &str, layers: &PromptLayers, tools: &[Box<dyn Tool>])`, with
`PromptLayers { instructions: Option<String>, memory: Option<String> }` — memory.md §5.2's guard
against two adjacent `Option<&str>` parameters transposing at a call site. Layer order: identity
→ instructions → memory → tools.

The memory layer is the harness's one-sentence introduction (memory.md §10's text), then
`--- memory: <abs path> ---`, then the trimmed content. It is **not** capped on read: the tool
enforces `MAX_MEMORY_BYTES` on write (Task 6), and truncating a human's own file on read would
violate memory.md §4.5's read/write asymmetry in the wrong direction — a file a human made
oversized by hand is a file we show whole. **Record this in a code comment**, because it looks
like a missing cap.

**Tests first:** `prompt_layers_in_order` extended to four layers; a `None` memory layer leaves no
stray blank line (the existing `no_project_instructions_omits_the_layer` assertion, extended to
every combination of the two `Option`s — four cases, all asserted); `prompt_is_byte_stable` still
green; `read_memory` finds the file from a subdirectory of the project root, not just from the
root; no `.git` anywhere resolves the file relative to `cwd`.

**Done:** `cargo test --workspace` green; a hand-written `.hephaestus/MEMORY.md` reaches the
`Preamble` in an end-to-end server test.

## Task 6: `crates/tools/src/tools/memory.rs` — the tool

**Files:** `crates/tools/src/tools/memory.rs` (new), `crates/tools/src/tools/mod.rs`.

memory.md §4.3–§4.6. One `Tool` impl, `name() == "memory"`, `input_schema` built with the crate's
internal `schema` module exactly as the existing tools do:

- `op`: required, one of `"add" | "replace" | "remove"`.
- `text`: required for `add` and `replace`.
- `find`: required for `replace` and `remove`.
- `section`: optional, `add` only.
- **No `path`. Ever.** (Constraint 16.)

`execute` resolves `<project_root(ctx.cwd)>/.hephaestus/MEMORY.md` via `tools::roots`, then:
`fs.read_file` → decode as UTF-8 **strictly** (a decode failure is `ToolFailure::failed`, never
lossy — memory.md §4.5) → apply the op → check `MAX_MEMORY_BYTES` / `MAX_MEMORY_ENTRIES` →
`fs.create_dir_all` → `fs.write_file_atomic`. Nothing is cached between calls; the file is re-read
every time (memory.md §3.4).

`find` uniqueness: count matches; 0 or ≥2 is `ToolFailure::invalid_args` naming the count. The
file is **not** written on any failure path.

`prompt_snippet` states the three ops, the entry cap, and — memory.md §5.3 — that a write takes
effect from the next session. `render_call` names the op; `render_result` names the op, the
resulting entry and byte counts, and **the absolute path** (memory.md §6.2 — this is the whole
discoverability story, so a test asserts the path is present). `evicted_body` keeps the default:
the body is a sentence and eviction never fires.

The constants are `core::config`'s (Task 3) — but `tools` cannot depend on `core`, so they are
declared here with the same `PROVENANCE:` comments and cross-referenced, the same duplication
Task 3 already established for `MAX_INSTRUCTION_DEPTH`, and pinned by the same equality test.

**Tests first, one per row of memory.md §4.5's table, plus:** `add` creates `.hephaestus/` and the
file when neither exists; `add` with a `section` creates the heading if absent and appends under
it if present; `replace` with a two-match anchor fails and leaves the file **byte-identical**
(read, call, read, `assert_eq!`); a non-UTF-8 file fails and is not rewritten (same byte-identical
proof); `add` at `MAX_MEMORY_ENTRIES` fails with a message containing the word "consolidate";
`input_schema` has **no** property named `path` (Constraint 16, asserted structurally against the
schema JSON); the result body contains the absolute path.

**Done:** `cargo test -p hephaestus-tools` green; `grep -n 'path' crates/tools/src/tools/memory.rs`
shows no schema property by that name.

## Task 7: the appended catalog entry

**Files:** `crates/tools/src/catalog.rs`.

`catalog()` gains `Box::new(Memory)` **at the end of the list** (Constraint 18) — after `Glob` at
the baseline, after todo's entry if todo landed first. The module doc's tool-count wording is
updated in the same edit, and **updated to name the census constant rather than a new number**: it
is the first line of the file, and a literal there goes stale the next time the catalog grows
(revised after cross-review, 2026-09-01).

The crate-wide invariant tests that run once over `catalog()` pick the new tool up automatically —
that is `catalog.rs`'s own documented design ("*a seventh tool inherits every one of them for
free*"), and this task is its first exercise. Any of them failing on `memory` is a finding worth
recording in the completion note even if it is trivially fixed, because it is evidence about
whether that claim was true.

**Tests first, every count a delta against Task 1's captured baseline** (Constraint 12, applied to
the census as well as to the version constants): `catalog()` is **exactly one entry longer** than
it was before this task and `memory` is **last** — assert the position and the delta, never a
total, because todo's entry may already be in the list; the snapshot/order test's expected list is
updated deliberately in the same commit (an order change is a cache-prefix change);
`prompt_section` emits one more snippet than before, still under one heading; `snapshots()`
round-trips the new `ToolSchemaSnapshot`.

**Done:** `cargo test --workspace` green; **`events::SCHEMA_VERSION` is unchanged from Task 1's baseline** — a longer
`Preamble.tools` vector is content, not vocabulary (memory.md §7). If anything suggests otherwise,
Constraint 12 applies: stop and report.

## Task 8: `server` — the end-to-end frozen-snapshot proof

**Files:** `crates/server/tests/` (extending Task 4's file).

The measurement memory.md §0.1 item (2) names, as one test:

1. Create a session in a real temp git repository.
2. Submit a turn whose scripted provider issues one `memory { op: "add", … }` call.
3. Assert the file on disk now contains the note.
4. Assert `log/context` for **that session** does **not** contain it — the frozen-snapshot claim
   (memory.md §5.3) as a passing test rather than a paragraph.
5. `session/create` again in the same cwd; assert the **new** session's `Preamble` contains it.

Plus: a session in a non-git temp directory produces exactly today's prompt shape; a second
`memory` call in the same session sees the *first* call's write on disk (proving the re-read of
§3.4, and distinguishing "the model can't see it" from "the tool can't see it").

**Tests first:** the five steps above as one named test whose name says what it proves.

**Done:** `cargo test -p hephaestus-server` green; the test asserts on `log/context`, not on the
prompt string, so it is a statement about the projection rather than about formatting.

---

# Part III — closure

## Task 9: the census proof

**Files:** wherever the census assertions naturally live (`crates/protocol/tests/`,
`crates/events/src/`), plus the completion note.

memory.md §0.1's prediction **is** the measurement, so this task runs it rather than asserting it.
**Every item is a delta against Task 1's captured baseline, never a literal** (Constraint 12) —
`git diff` is the instrument, not a hard-coded number:

- `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION`, `server::DB_SCHEMA_VERSION`: unchanged
  from Task 1's recorded values. Three siblings land before this plan and two of them move some of
  these, so the recorded values are **expected** to differ from memory.md §7's dated 2026-09-01
  baseline — that difference is theirs, not this plan's delta, and no literal is written here.
- `JournalEvent::VARIANTS` and `NAMES`; `SurfaceEvent::VARIANTS` and `surface_set_is_closed`;
  `ShadowOp::VARIANTS`; `UserOrigin`'s arm count: all unchanged by this plan's diff.
- `Request::METHODS`; `Notification::METHODS`; `Capability`'s arm count; `ErrorData::VARIANTS`;
  `Response::VARIANTS`: unchanged by this plan's diff.
- `SurfaceEvent::VARIANTS == 5` **is** assertable as a literal — it is a standing project
  invariant (CLAUDE.md), not a version constant, and no sibling proposes to move it.
- `git diff --stat <base>..HEAD -- crates/events crates/protocol crates/tui crates/gateway
  crates/vcs web/` shows **zero lines** (Constraint 13). The output goes in the completion note
  verbatim — diffs-plan Task 14's precedent, where the equivalent claim turned out to be false in
  two places and was recorded as falsified rather than smoothed over.
- `python3 scripts/check_boundaries.py` green with **no diff to the script itself**
  (Constraint 14) — assert by `git diff --stat -- scripts/`.
- `npm --prefix web run check` green **without `web/` having been touched**, which is the
  strongest available form of "no wire type changed."

**If any of these fails, the hypothesis is falsified.** The task's deliverable is then the written
finding, not a fix: name which count moved, why, and whether it was avoidable — the way diffs.md
§7's two amended notes do.

**Done:** every number above recorded in the completion note with the command that produced it.

## Task 10: documentation closure, the amendments, and the experiment record

**Files:** `docs/design.md`, `docs/design/core-crate.md`, `docs/design/tools-crate.md`,
`docs/design/memory.md`, `CLAUDE.md`, `docs/experiments/README.md`, `docs/plans/memory-plan.md`.

**`docs/design/tools-crate.md` was missing from this list and is added** (revised after
cross-review, 2026-09-01): Task 7 changes `catalog()`, and tools-crate.md §2.1 is the section that
rules what `catalog()` is. A task that changes the catalog without touching the spec that
describes it has left the spec stale in exactly the way Global Constraint 11 forbids. The edit is
**Amendment 9** below, and it is a short delta, not a rewrite.

Apply every amendment below. Then write the experiment result block for the **Memory** row of
docs/experiments/README.md, in the form the existing blocks use, answering §0.1's measurement item
by item — including any count that came out differently, named as a falsified sub-prediction
rather than smoothed over.

Measurements this task must record, not assert:
- Task 9's full census output.
- Which of memory.md §8's fourteen open questions are closed and which are not. **Q5
  (`MAX_INSTRUCTION_DEPTH`'s provenance) and Q8 (whether consolidation ever happens) cannot be
  closed without ordinary use, and saying so is the answer** — diffs.md §10 Q5's precedent.
- Whether `catalog.rs`'s "a seventh tool inherits every invariant for free" claim held (Task 7).

**Done:** every citation in every amended section resolves; no spec section depends on an unruled
decision; memory.md §0.1's prediction is answered item by item.

---

## Completion record — Tasks 9 and 10 (2026-09-03)

**Baseline: `b239ca8`.** Not the pre-plan base `fbd2923`: every line of this plan's code is
post-`b239ca8` **except** `crates/tools/src/roots.rs`, which skills-plan Task 2 landed *inside*
`b239ca8` and which therefore belongs to skills' line count. Task 1 accordingly wrote no code and
is recorded as satisfied by a sibling rather than performed. `b239ca8` carries skills Tasks 1–6
and the todo tool; the memory tool, `load_instructions` and `read_memory` are all absent from it
(`git cat-file -e b239ca8:crates/tools/src/tools/memory.rs` → absent).

### Task 9 — the census, with the command that produced each number

| Measured | Command | `b239ca8` | tree | memory's delta |
|---|---|---|---|---|
| `events::SCHEMA_VERSION` | `git show b239ca8:crates/events/src/lib.rs \| grep 'pub const SCHEMA_VERSION'` vs the same grep in-tree | 4 | 5 | **0** |
| `protocol::PROTOCOL_VERSION` | same shape on `crates/protocol/src/lib.rs` | 14 | 15 | **0** |
| `server::DB_SCHEMA_VERSION` | same shape on `crates/server/src/schema.rs` | 2 | 2 | **0** |
| `JournalEvent::VARIANTS` | grep `pub const VARIANTS` in `crates/events/src/journal.rs` | 31 | 33 | **0** |
| `JournalEvent::NAMES` | `diff <(baseline NAMES strings) <(tree NAMES strings)` | 31 | 33 | **0** (the diff is exactly `"skill_indexed"`, `"skill_expanded"`) |
| `SurfaceEvent::VARIANTS` | grep in `crates/events/src/surface.rs` | 5 | 5 | **0** — asserted as the literal **5**, per the plan's own carve-out |
| `ShadowOp::VARIANTS` | grep in `crates/events/src/surface.rs` | 2 | 2 | **0** |
| `UserOrigin`'s arms | `awk '/^pub enum UserOrigin \{/,/^\}/' \| grep -cE '^ {4}[A-Z]'` | 5 | 6 | **0** (`Skill`) |
| `Request::METHODS` | `awk` over the `METHODS` array in `crates/protocol/src/request.rs`, count quoted entries | 21 | 21 | **0** |
| `Notification::METHODS` | same shape in `crates/protocol/src/rpc.rs` | 3 | 3 | **0** |
| `Capability`'s arms | `awk '/^pub enum Capability \{/,/^\}/'` over `crates/protocol/src/rpc.rs` | 11 | 11 | **0** |
| `ErrorData::VARIANTS` | grep in `crates/protocol/src/error.rs` | 15 | 15 | **0** |
| `Response::VARIANTS` | grep in `crates/protocol/src/response.rs` | 20 | 20 | **0** |

**Constraint 13.** `git diff b239ca8 --stat -- crates/events crates/protocol crates/tui
crates/gateway crates/vcs web/` → **30 files, 1651 insertions, 95 deletions**, all siblings'. The
claim is proven by partition, not by an empty stat: in the whole 2685-line diff,
`git diff … | grep -E '^[+-]' | grep -iE 'memory|read_memory|PromptLayers|MAX_MEMORY|load_instructions|home_dir'`
returns **nothing**. The only `instruction`/`home` matches are five of skills' own. **memory's
share: zero lines.**

**Constraint 14.** `git diff b239ca8 --stat -- scripts/` → 32 insertions in
`check_boundaries.py`, all MCP's (`ALLOWED["mcp"]`, `EXTERNAL["mcp"]`). No row memory needed
moved; no `tools -> core` edge was requested. **memory's share: zero lines.**

**Not run, and recorded as not-run rather than claimed:** `npm --prefix web run check`,
`python3 scripts/check_boundaries.py`, and every `cargo` gate — the batch coordinator owns them
and sibling pipelines were mid-flight in the same tree. The `web/` half of the prediction rests on
the content partition above instead, which is the stronger evidence in any case.

**Nothing was falsified in the census.** Every memory-attributable delta is zero.

### Task 10 — deviations recorded

1. **`read_project_instructions` was kept, not removed** (Task 2's Done clause said it "no longer
   exists"). It is a one-line wrapper over `load_instructions(fs, None, cwd).text`, kept because
   `crates/server/tests/memory_e2e.rs` uses it as the byte-identity oracle for the no-home
   regression. Deliberate. **Residual, not fixed here:** `crates/core/src/prompt.rs`'s doc comment
   still says "memory-plan Task 4 deletes this wrapper", which Task 4 did not and could not;
   `prompt.rs` is outside this closure task's file list.
2. **Amendment 1's replacement text was corrected on one clause as it was applied.** It named
   `$HEPH_STATE_DIR` as the chain's outermost directory; memory.md §2.3, §9.1 and Amendment 5 all
   rule the opposite (`~/.config/hephaestus/`, skills' rank 3), and the implementation
   (`crates/core/src/instructions.rs::instruction_directories`) does the ruled thing. design.md
   3.8 was written to match the code, with the correction named in the cell.
3. **Amendment 6's replacement dropped one existing sentence** (the pi/dsh re-injection
   simplification note in core-crate.md §10), because the plan's replacement text subsumes it with
   "(§13 Q5, now covering two files rather than one)" and keeping both restated §13 Q5 twice in
   four lines.
4. **Amendment 4's CLAUDE.md half had not been applied by skills** (whose closure has not run), so
   this task applied it — once. Amendment 5's design.md 4.1 paragraph likewise had no predecessor
   text to be a delta over.
5. **`AGENTS.md` is untouched, and that is the result** (memory.md §7 item 9). Verified: its hard
   rule states the invariant without the enumeration design.md 2.7 and CLAUDE.md carried, so it
   needed no correction.
6. **The "seventh tool for free" claim held for every crate-wide invariant but one.**
   `no_tool_touches_a_path_it_was_not_given` needed a second, narrowly argued licence
   (`is_a_project_root_git_probe`) for `memory`'s `.git`-probe walk, because `memory` is the only
   catalog entry whose target is not `resolve(cwd, arg)`. A documented licence, not an exemption.
7. **memory.md §8: fourteen open, zero closed** — the pre-registered outcome. Q5 and Q8 cannot be
   closed without ordinary use, and saying so is the answer.
8. **Global Constraint 15 held, and its revision earned its keep.** `ToolContext` *did* gain a
   field in this tree — `pub mcp: &'a dyn McpOperations` (`crates/tools/src/tool.rs`), MCP's, as
   the revised constraint and memory.md §4.2 both predicted. No field was added **for memory**:
   the `memory` tool's target still comes from `ctx.cwd` alone (§4.6), and its `input_schema` has
   no `path` property, pinned by `crates/tools/tests/catalog.snapshot.txt`.

---

## After Task 10

- **memory.md §8 Q1 (a global memory file)** is the most likely first follow-up, and the shape
  worth trying first is the cheap one: a human-authored `$HEPH_STATE_DIR/MEMORY.md`, read-only to
  the agent, which needs none of §3.3's machinery.
- **memory.md §6.3's `memory/*` method pair** lands the first time a user asks to edit memory
  without leaving the client. It is the first thing in this subsystem that costs a
  `PROTOCOL_VERSION` bump.
- **The `project_root` / `core::instructions` reconciliation with skills** (memory.md §9.1) was
  the one thing this plan left genuinely open. **It is now closed** (revised after cross-review,
  2026-09-01). The collision was real: skills' rank 0 was `<cwd>/.hephaestus/skills/` and memory's
  file is `<project root>/.hephaestus/MEMORY.md` — the same directory name resolved two ways, so
  in a monorepo a session started in `crates/vcs/` would have found skills in
  `crates/vcs/.hephaestus/` and memory in `<repo>/.hephaestus/`.

  > **Ruling: the project root wins, for both subsystems.** memory.md §9.1's recommendation was
  > accepted; skills' spec is being revised to resolve its rank-0 root through
  > `tools::roots::project_root` (Task 1's function), and memory keeps
  > `<project root>/.hephaestus/MEMORY.md` unchanged. `.hephaestus/` therefore names **one
  > directory, resolved one way**, for both — which was the whole of the ask.

  **Nothing in this plan's tasks changes as a result**: Task 1 already builds `project_root`, and
  it is skills that moves onto it. What changes is that **Task 10 records a closed ruling instead
  of an open reconciliation**, and must not re-argue it.

---

## Amendments this plan requires

Each names a section and its replacement or addition. None is applied by an early task;
**Task 10 applies them**, and any task that trips over one must cite it rather than working
around it.

**Cross-checked against the sibling specs.** Amendment 5 is a defect that predates this item and
is raised here because this is the first subsystem to need a global directory. Amendments 1–4 and
6–9 are this spec's own consequences.

**Three of them are deltas over text a sibling wrote first, and say so in their own words**
(revised after cross-review, 2026-09-01): Amendment 3 (design.md 3.3), Amendment 4's design.md 2.7
half, and Amendment 9 (tools-crate.md §2.1). **No amendment in this plan replaces a shared cell
wholesale.** That is the standing rule for this plan's closure task: where a sibling landed before
this one and wrote into the same section, the edit is targeted — the wrong sentence, and an
appended dated note — and the sibling's text survives byte-identical. Verify the predecessor's
text is present before editing; if it is absent the order did not hold, and that is a finding to
record, not a licence to rewrite the section.

### Amendment 1 — design.md 3.8's Choice cell names a chain it never had

**Cause.** 3.8 reads "`AGENTS.md` first, `CLAUDE.md` fallback, pi-style precedence chain." The
code implemented a single-directory two-name fallback (`crates/core/src/prompt.rs:74-81`); the
adjective "pi-style precedence chain" described nothing.

**Replacement text for 3.8's Choice cell:**

> *Amended 2026-09-01, [memory.md](design/memory.md) §2.* Per directory, first match of
> `AGENTS.override.md` > `AGENTS.md` > `CLAUDE.md`. Directories, outermost first:
> `$HEPH_STATE_DIR` (when injected), then every ancestor of `cwd` from the project root — the
> nearest ancestor containing a `.git` entry, or `cwd` itself — down to `cwd`. All matches are
> **concatenated** in that order behind a harness-authored sentence teaching that the later, more
> specific file wins and that a direct instruction outranks all of them (codex's bundled-prompt
> mechanism, the only one in the corpus that teaches precedence rather than assuming it), with a
> `--- instructions: <path> ---` separator per file. Capped per file and in total; truncation is
> at line boundaries and is announced. Read **once**, at session start, into the one `Preamble`
> (core-crate.md §13 Q5, upheld).

### Amendment 2 — design.md 3.12 stops being a deferral

**Replacement text for 3.12's Choice cell:**

> *Amended 2026-09-01.* **v1: one curated `MEMORY.md` per project, at
> `<project root>/.hephaestus/MEMORY.md`** — plain Markdown a human edits, written by the agent
> through a `memory` tool with hermes' `add`/`replace`/`remove` shape, loaded once into the
> `Preamble` beside project instructions. **No embeddings, no index, no recall machinery** — the
> three shapes the corpus disagrees about are exactly what is deferred; the curated file is what
> it agrees on. Decisions: [memory.md](design/memory.md).

### Amendment 3 — design.md 3.3's tool list gains `memory`

*(revised after cross-review, 2026-09-01: rewritten as a **delta**, and stripped of its count. The
original proposed a replacement cell opening "**Seven tools:** …", which under the endorsed order
would both have been wrong — todo's tool is already in the catalog when memory's arrives — and
would have discarded todo's own amendment to the same cell.)*

**Cause.** The cell as originally written read "Six tools: `read`, `write`, `edit`, `bash`,
`grep`, `glob`. No todo tool (first planned experiment — deepagents' evals cut it)."

**Coordination, verified against the sibling.** [todo-plan.md](todo-plan.md)'s Amendment 1 lands
**second**, before this plan, and rewrites this cell to text that deliberately states no total and
gives the rule for every plan that reaches it, not just the next one: "*whichever lands at all
after the first is* [the one that] *edits the sentence rather than replacing it*", because four
plans reach this one cell, and no amendment may claim an ordinal. This amendment obeys that
instruction literally.

**Edit — an addition beside todo's clause, not a replacement of the cell.** Do not restate the
catalog's length and do not name an ordinal; the census test is where a number belongs (Task 7).

> *Amended 2026-09-01, [memory.md](design/memory.md) §4.1: the **memory** tool arrived the same
> way — appended at the end, behind its own spec, [design/memory.md](design/memory.md). Unlike
> todo it is not on a removal clock: memory.md §7's accounting is a delta of zero across all three
> version constants, so nothing about its arrival is provisional.*

**If todo has *not* landed** (the order did not hold): apply todo-plan's Amendment 1 framing
first — the cell must stop naming a total before either tool is named in it — then append the
sentence above. Either way **the cell ends with no catalog count in it**, which is the outcome
both plans want.

### Amendment 4 — design.md 2.7's enumeration is false about two of its three members

**This amendment now carries the maintainer's ruling** (revised after cross-review, 2026-09-01).
The resolution below — for the design.md 2.7 half *and* the `CLAUDE.md` cache-prefix half — is the
accepted one; [skills-plan.md](skills-plan.md)'s escalation of the same point is downgraded to a
pointer at this amendment. Nothing here is a proposal any more.

**Conflict.** 2.7 reads "all dynamic content (project instructions, skills, memory) enters as
append-only user messages." Project instructions have been a `Preamble` layer since the prompt was
built (core-crate.md §10), and memory becomes one here. The *invariant* is untouched; the
*enumeration* was wrong before this change and would be wrong in a second way after it.

#### The design.md 2.7 half — a delta over the cell as todo left it

*(revised after cross-review, 2026-09-01. The original proposed "replacement text for 2.7's Choice
cell", which would have replaced the cell **wholesale** and silently discarded todo's own addition
to it.)*

[todo-plan.md](todo-plan.md)'s Amendment 2 lands **second**, before this plan, and **appends** a
parenthetical to this same cell recording todo's `UserMessage { origin: Synthetic }` compaction
restatement as the first actual use of the append-only escape hatch. **That parenthetical is
correct, it is not this plan's to remove, and it must survive this edit byte-identical.** So this
amendment makes two targeted edits to the cell and no others — the same shape as the CLAUDE.md
coordination note below, which this half previously lacked.

**Edit 1 — replace the one wrong sentence, in place.** The sentence "*all dynamic content (project
instructions, skills, memory) enters as append-only user messages*" becomes:

> Content read **once at session start** — project instructions (3.8) and memory (3.12) — is a
> `Preamble` layer, and its once-ness is enforced structurally by the one-`Preamble`-per-log
> check rather than by convention. Content that changes **within** a session — skills (3.11),
> todo's compaction restatement of the current list ([design/todo.md](design/todo.md) §5), and
> anything a mid-session event injects — enters as append-only user messages.

**Edit 2 — append one dated note at the very end of the cell**, after todo's parenthetical:

> *Enumeration corrected 2026-09-01, [memory.md](design/memory.md) §5.1: as originally written
> this cell listed project instructions among the user-message content, which the implementation
> never did.*

**Untouched, and checked to be untouched:** the minimal-layered-prompt sentence, the
frozen-at-session-start sentence, the "**Cache-prefix stability is an invariant**" clause with its
instrumentation sentence, and todo's parenthetical in its entirety. **Verify before editing:** if
todo's parenthetical is absent (the order did not hold), make both edits anyway — the result is
the same cell minus a paragraph this plan never owned, and todo's closure task then appends it.

#### The CLAUDE.md half

`CLAUDE.md`'s cache-prefix bullet carries the same stale enumeration and gets the same correction.
**[skills-plan.md](skills-plan.md)'s Amendment 2 raised the identical CLAUDE.md correction,
independently and from the other side** (it found that `UserOrigin::ProjectInstructions` exists in
the vocabulary and is minted by nothing) — two specs finding one defect from opposite directions
is the strongest evidence available that it is one. **Ruled 2026-09-01: this amendment's
resolution is the accepted text, and skills' escalation becomes a pointer here.** Since skills
lands **third** and this plan fourth, skills' closure task records the pointer and **this** task
applies the correction; if the order does not hold and skills applied it first, this task records
that it was already applied and does not write a second version of the same paragraph.

**`AGENTS.md` needs nothing** — its hard rule states the invariant ("nothing may mutate the system
prompt or rewrite history after session start") without the enumeration, and this design obeys it
exactly. Checked and recorded so the absence is a result.

### Amendment 5 — design.md 4.1's directories stop being aspirational, from two directions

**Not a conflict any more — a settlement, recorded.** 4.1 reads: "TOML; precedence global
(`~/.config/hephaestus/`) → project (`.hephaestus/`) → CLI flags", and until this batch **neither
directory was implemented anywhere**. An earlier draft of memory.md ruled `$HEPH_STATE_DIR`
instead and raised the divergence as a defect; [skills.md](../design/skills.md) §3.1 settled it
on the merits — `~/.hephaestus/` is daemon **runtime** state, whose contents the daemon rewrites,
and user-authored content does not belong there — and memory.md §2.3 yields to that argument.

skills implements the **global** half (its rank 3, `~/.config/hephaestus/skills/`); this plan
implements the **project** half (memory.md §3.2's `<project root>/.hephaestus/MEMORY.md`) and
reads `~/.config/hephaestus/AGENTS.md` as the chain's outermost directory. One row, two specs, one
batch.

**Text to append to design.md 4.1** — written to be **self-dating and unmisreadable by a later
delta-editor** (strengthened after cross-review, 2026-09-01; see the coordination note below for
why):

> ***Status: ACTIVE since 2026-09-01. Both directories named in this row are implemented and in
> use; neither is aspirational, and no later amendment may describe either as dormant, unbuilt, or
> "never existing" — check this paragraph's date before writing about this row.***
>
> *Activated 2026-09-01, from two directions. Both directories in this row existed only on paper
> **before** that date: [skills.md](design/skills.md) §3.1 implements the global half
> (`~/.config/hephaestus/skills/`, its rank 3) and [memory.md](design/memory.md) §2.3/§3.2
> implements the project half (`.hephaestus/MEMORY.md`) and reads
> `~/.config/hephaestus/AGENTS.md` as the instruction chain's outermost directory — so **the
> global scope `~/.config/hephaestus/` is live, read on every `session/create`, from the memory
> batch onward.** `$HEPH_STATE_DIR` (`~/.hephaestus`,
> `crates/cli/src/main.rs::resolve_state_dir`) is **not** this row's global directory and is not
> becoming one: it is daemon runtime state — the registry and the per-project daemon records —
> whose contents the daemon rewrites, and skills.md §3.1 argues at length why user-authored
> content must not live there. The two are different directories with different owners, and that
> is now a decision rather than an accident.*

**Coordination, both directions:**

- **Backward, to skills:** if skills' closure task applied this first, this task records that and
  does not re-apply it. Both specs must not append two paragraphs to the same row.
- **Forward, to MCP** (added after cross-review, 2026-09-01): [mcp.md](../design/mcp.md)'s own
  Amendment 5 targets this same 4.1 row and, as drafted, described `~/.config/hephaestus/` as a
  scope that "has never existed" — true before this batch, false after it, and MCP lands
  **fifth**, after this plan. mcp's plan is being fixed to write its 4.1 text as a **delta over
  this paragraph** rather than as a fresh description of a dormant row. The status line above
  exists so that fix cannot silently regress: a later editor who reads the row at all reads the
  activation date first. **This plan raises nothing further about it and edits no MCP file.**

### Amendment 6 — core-crate.md §10's layer list

**Cause.** §10 reads "Layers, in order: harness identity → project instructions (`AGENTS.md`, then
`CLAUDE.md` fallback, per 3.8) → `tools::prompt_section()`."

**Replacement text:**

> Layers, in order: harness identity → project instructions (the precedence chain of
> [memory.md](memory.md) §2, per 3.8) → memory ([memory.md](memory.md) §5.2) →
> `tools::prompt_section()`. The two middle layers are passed as one `PromptLayers` struct rather
> than as two adjacent `Option<&str>` parameters, so a transposed call site is a type error.
> **Both** are read once at session start, into the preamble (§13 Q5, now covering two files
> rather than one).

### Amendment 7 — core-crate.md §13 Q5 is upheld and doubled

**Text to append to Q5:**

> *Upheld and extended 2026-09-01, [memory.md](memory.md) §2.7 and §5.3.* The same answer now
> covers two files rather than one: memory is also read once, at session start, and a write is
> visible only from the next session. That is not a compromise forced by the invariant — it is
> hermes' behaviour verbatim ("*writes hit disk immediately, but the prompt keeps the
> session-start snapshot, refreshing next session*", `reports/hermes-agent.md`), chosen because
> re-injecting a note the `Preamble` already carries would put the same text in context twice with
> the second copy silently authoritative. The chain makes the omission slightly costlier (more
> files can change) and slightly more defensible (a re-injection design must decide what "changed"
> means for a five-file merge, and none of the three obvious answers is obvious). Recorded as
> memory.md §8 Q7.

### Amendment 8 — CLAUDE.md's crate table and deferred-capabilities paragraph

- The `tools` row's Role cell gains `/ memory` **at the end of whatever the cell already lists**
  (revised after cross-review, 2026-09-01): todo-plan's Amendment 3 lands first and has already
  appended its own entry to this cell, so this is an append to that, not a replacement of the
  baseline `read / write / edit / bash / grep / glob`.
- The deferred-capabilities paragraph lists "skills, memory, todo tool" among the experiments;
  **memory** graduates and gains a one-sentence result pointer in the style the TUI, GUI, Electron
  and diffs entries already use. Remove **only** memory's own name from the deferred list; todo's
  and skills' entries are theirs to move.
- The cache-prefix bullet takes Amendment 4's correction.

### Amendment 9 — tools-crate.md §2.1's catalog, and §8's tool list

*(added after cross-review, 2026-09-01. Task 7 changes `catalog()`; tools-crate.md is the spec that
describes `catalog()`; the amendment list did not name it, and Task 10's file list did not carry
it. Both are fixed.)*

**Cause.** tools-crate.md §2.1 rules what `catalog()` is and that its order "*is part of the cache
prefix … fixed here and asserted*", and §8 is headed "The six tools" with one subsection each.
Task 7 appends an entry to that list.

**Written as a delta, over the text as todo left it, and expecting one after it.** This section
has three writers in this batch, in landing order: [todo-plan.md](todo-plan.md)'s Amendment 4
(second) records **its** tool here and adds the `journal_mirror` trait method; **this** amendment
(fourth) is a delta over that; [mcp-plan.md](mcp-plan.md)'s Amendment 1 (fifth) appends its own
text to §2.1 and is being written as a delta over **this** one. **No writer restates the list's
length**, and none rewrites a predecessor's sentence.

**Edits — two, both short:**

1. **§2.1, appended beside todo's entry:** one sentence recording that `memory` is appended as the
   catalog's new **last** entry, that the append (never insert) is the cache-prefix rule §2.1
   already states being obeyed rather than amended, and that its target is derived from `ctx.cwd`
   with **no path parameter** ([memory.md](../design/memory.md) §4.6, Global Constraint 16) —
   which is the one thing about this tool a reader of §2.1 would not predict.
2. **§8's heading and list:** the heading stops naming a total (the same treatment
   `JournalEvent::VARIANTS` got in CLAUDE.md, and for the same reason — a literal here goes stale
   on the next append), and a short `memory` subsection is added at the end pointing at
   memory.md §4 for the operations, the failure table and the read/write asymmetry, rather than
   restating them.

**Do not** touch §2's purity rule, §5's `*Operations` family (mcp's Amendment 2 owns that), or §7's
eviction seam — memory keeps `evicted_body`'s default and eviction never fires for it.

---

### Amendments that touch concurrent siblings — through the closure task, never directly

memory.md §9 answers every ask the sibling specs have made of this one, and makes one of its own.
**Task 10 raises all of them for reconciliation; this plan writes to no sibling's file.**

| Ask | This plan's answer |
|---|---|
| skills.md §11.1 ask 1 — adopt `instructions::RootChain` | **Accepted, and DONE** (Task 2), with one carve-out: `project_root` lives in `tools::roots` because the `memory` tool needs it and `tools` cannot depend on `core` (Task 1). *Verified 2026-09-03: `crates/core/src/instructions.rs` is skills' module extended, not a second one — `resolve_for_cwd` (line 152) calls `hephaestus_tools::roots::project_root`, and `read_text`/`Root`/`RootChain` are shared rather than duplicated. Task 1 wrote no code: skills-plan Task 2 had already landed `crates/tools/src/roots.rs` inside `b239ca8`.* |
| skills.md §11.1 ask 2 — adopt the §4.4 first-turn slot ordering, memory before the catalog | **Declined, and skills gains by it.** Memory injects no `UserMessage` at all, so slots `0..M` are empty forever, `M` is 0, and the `AppendError::KeyOccupied` hazard does not exist. **skills may delete the reserved row** |
| skills.md §11.1 ask 3 — `UserOrigin::Memory` in memory's own `SCHEMA_VERSION` bump | **Declined.** There is no memory `SCHEMA_VERSION` bump and no memory `UserMessage` to carry an origin |
| subagents.md §4.3 — "whoever lands memory must answer whether a child inherits it" | **Answered** (memory.md §9.6): inherited by construction, because memory is a function of `cwd` and a child inherits `cwd` verbatim. The consequence — a child can write the project's memory unreviewed — is memory.md §8 Q13 |
| mcp.md §10 — proposes the first-ever `ToolContext` field | **No conflict, and the rewording is now unconditional** (revised after cross-review, 2026-09-01). The old answer here read "*if MCP lands first, Task 10 rewords §4.2*" — a conditional that can never fire: **MCP lands fifth, after this plan**, and mcp's plan amends no memory.md section. memory.md §4.2 is therefore reworded **in this batch, unconditionally**, to claim only that *memory* adds no field, and to name `mcp: &dyn McpOperations` as the field MCP adds when it lands. Memory needs no field either way; its target comes from `ctx.cwd` alone (§4.6) |
| mcp.md §10's note that "skills and memory … [do] not [touch] the tool roster" | **Half wrong about this spec, raised not patched — and the arithmetic it should use is relative** (revised after cross-review, 2026-09-01). Memory appends a built-in (Task 7), so mcp's roster arithmetic must count **the built-in roster as it stands at mcp's landing — eight under the endorsed order** (v1's six, plus todo's entry and memory's), not the six mcp.md assumes and not the seven this row previously said. Stated relatively on purpose: mcp's plan is being corrected against the same arithmetic, and a literal in either document goes stale the moment the landing order changes |
| compaction.md §8.2 — `CompactionHooks::before`, "memory owns what a flush writes" | **Declined in v1** (memory.md §9.2): a pre-compaction flush is an automatic write, which the maintainer's ruling excluded. The seam costs compaction nothing by going unused, and memory.md §9.2 names the revisit trigger |
| compaction.md §8.7 Note 1 — "todo and skills and memory all consume `CompactionHooks`" | **DONE — verified, not raised.** *2026-09-03: `docs/design/compaction.md:1349` reads "todo and skills — **and only those two** — consume `CompactionHooks`", with memory named as the reason the `before` half is not shipped at all. The landing order held; nothing was outstanding and nothing was rewritten from this plan.* **Wrong about memory**, right about the other two — and **already fixed in compaction.md's own repair** (revised after cross-review, 2026-09-01; this row previously read "raised for correction … not patched here", which is stale). Nothing is outstanding: compaction lands **first**, so by the time Task 10 runs the note is correct, and Task 10 **verifies** it rather than raising it. If the verification finds the old wording, that is a landing-order failure to report, not a note to rewrite from this plan |
| compaction.md §8.3 — "putting skills [in the `Preamble`] would break cache-prefix stability outright" | **Not a prohibition on this spec**, and memory.md §9.2 point 2 spells out why: content assembled at session creation *is* the prefix; content injected afterwards cannot go there at all. Suggest compaction.md scope the sentence to post-creation injection |
| compaction.md §2.4 — `body_budget = window − preamble_tokens − reserve` | **Accepted as binding on `MAX_MEMORY_BYTES`.** Memory bytes shrink the compactable budget permanently; if compaction wants a ceiling on unreclaimable `Preamble` bytes, **that ceiling wins over memory.md §4.5's 25 000** and Task 3's constant changes to match |
| **This plan's own ask, of skills:** adopt `project_root` for skills' three project roots | **DONE — ruled 2026-09-01 and landed; verified 2026-09-03** in `crates/core/src/skills/discover.rs` (module doc line 25, and the test `project_roots_hang_off_project_root_not_raw_cwd` at line 494). **Ruled in this plan's favour** (revised after cross-review). The **project root wins for both subsystems**: skills' spec is being revised to resolve its rank-0 root through `tools::roots::project_root`, and memory's `<project root>/.hephaestus/MEMORY.md` is unchanged, so `.hephaestus/` means one directory resolved one way. Argued in memory.md §9.1. **Closed** — Task 10 records the ruling; it neither re-opens nor re-argues it, and it is no longer "the one item Task 10 must not close" |

---

## Open questions this plan does not answer

memory.md §8 carries fourteen, numbered, and this plan closes none of them by construction. Four
are named here because a task might be tempted to answer one in passing, and must not:

- **Q1 (a global memory file)** — Task 4 injects a home directory and it would be one line to
  also read `~/.config/hephaestus/MEMORY.md`. Do not. memory.md §3.3 argues the read/write asymmetry that makes
  a global *instruction* file safe and a global *memory* file not, and a task that collapses the
  two has answered a question the spec deliberately left open.
- **Q5 (`MAX_INSTRUCTION_DEPTH`'s provenance)** — Task 3's constant stays flagged. A task that
  replaces `PROVENANCE: NONE` with a number and a confident comment has invented provenance, which
  Constraint 8 exists to prevent.
- **Q7 (mid-session re-injection)** — a task that adds a filesystem watcher, a re-read on any
  path, or a second `author_preamble` call has broken Constraint 1 *and* reopened core-crate.md
  §13 Q5 without a ruling. Raise it.
- **Q9 (secret redaction)** — Task 6 writes whatever the model sends. A task that adds a
  credential scanner has added an unruled security surface with its own false-positive story.
  Raise it; the two cheap partial answers memory.md §8 Q9 names (a `.gitignore` on first use, a
  prompt-snippet instruction) are also not this plan's to add without a ruling.
