# Implementation Plan — memory (the instruction chain, the `MEMORY.md` layer, the seventh tool)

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
15. **`ToolContext` gains no field.** memory.md §4.2. Its four fields are unchanged and its
    construction sites compile untouched. A task that wants a fifth field has found
    the spec defect §9.3 predicts and must raise it against the todo sibling.
16. **The `memory` tool takes no path parameter, ever.** memory.md §4.6. Its target is derived
    from `ctx.cwd` alone. Task 6 pins this with a test against `input_schema`, so a later edit
    that adds one fails a test rather than a review.
17. **Honest degradation, values not errors, for reading.** A missing instruction file, an
    unreadable one, a missing global directory, a missing memory file: all are *absences* that produce a
    shorter prompt, never an error that fails `session/create`. The existing
    `read_project_instructions` already behaves this way and the chain must not regress it.
    **Writing is the opposite** (memory.md §4.5): a `memory` write that cannot be done correctly
    is a `ToolFailure`, never a silent partial success.
18. **`tools::catalog()`'s order is part of the cache prefix.** `memory` is **appended** after
    `glob`. No task reorders the existing six.
19. **No exhaustive match gets a `_` arm** on any set this plan touches. Nothing here adds a
    variant to a closed set, so this constraint mostly means: do not *introduce* a new closed set
    with a wildcard, either.

---

# Part I — the instruction precedence chain (no new tool, no memory)

Tasks 1–4 repair design.md 3.8. Nothing about memory exists yet, and `cargo test --workspace`
stays green throughout. This is deliberate: the chain is the riskier half (it changes what every
existing session's prompt contains) and it lands and is proven before a seventh tool is added on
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
`RootChain::resolve(cwd, home)`, `read_text(fs, path, cap) -> ReadOutcome` — and the closure task
records which spec created it. **Do not write a second capped read**: `read_text`'s
`Present`/`Absent`/`TooLarge`/`Unreadable` is the honesty vocabulary both specs use, and two
answers to "why isn't my file loading" is the inconsistency Ruling S2 exists to prevent.

Replace `prompt.rs::read_project_instructions(fs, cwd) -> Option<String>` with:

```rust
/// The merged project-instruction layer (memory.md §2). Total, never fails: absence of every
/// file yields `Instructions::default()` with `text: None`, exactly as the single-directory
/// predecessor returned `None`.
///
/// `home` is the injected user home directory, `None` when none is discoverable — the same
/// parameter `RootChain::resolve` takes, so the global root (`~/.config/hephaestus/`,
/// skills.md §3.1 rank 3) is resolved once, one way.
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
/// **Shared with skills**: `RootChain::resolve(cwd, home)` takes the same value. If skills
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
internal `schema` module exactly as the six do:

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

## Task 7: the seventh catalog entry

**Files:** `crates/tools/src/catalog.rs`.

`catalog()` gains `Box::new(Memory)` **after `Glob`** (Constraint 18). The module doc's "the six
tools" wording is updated in the same edit — it is the first line of the file and it would
otherwise be wrong for the rest of the repository's life.

The crate-wide invariant tests that run once over `catalog()` pick the new tool up automatically —
that is `catalog.rs`'s own documented design ("*a seventh tool inherits every one of them for
free*"), and this task is its first exercise. Any of them failing on `memory` is a finding worth
recording in the completion note even if it is trivially fixed, because it is evidence about
whether that claim was true.

**Tests first:** `catalog()` has seven entries and `memory` is last; the snapshot/order test's
expected list is updated deliberately in the same commit (an order change is a cache-prefix
change); `prompt_section` emits seven snippets under one heading; `snapshots()` round-trips the
seventh `ToolSchemaSnapshot`.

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
  from Task 1's recorded values. If a sibling merged mid-plan they will differ from 3/12/2, and
  that is not this plan's delta.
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

**Files:** `docs/design.md`, `docs/design/core-crate.md`, `docs/design/memory.md`, `CLAUDE.md`,
`docs/experiments/README.md`, `docs/plans/memory-plan.md`.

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

## After Task 10

- **memory.md §8 Q1 (a global memory file)** is the most likely first follow-up, and the shape
  worth trying first is the cheap one: a human-authored `$HEPH_STATE_DIR/MEMORY.md`, read-only to
  the agent, which needs none of §3.3's machinery.
- **memory.md §6.3's `memory/*` method pair** lands the first time a user asks to edit memory
  without leaving the client. It is the first thing in this subsystem that costs a
  `PROTOCOL_VERSION` bump.
- **The `project_root` / `core::instructions` reconciliation with skills** (memory.md §9.1) is
  the one thing this plan leaves genuinely open, and it is the closure task's, not a later
  follow-up's: skills' rank 0 is `<cwd>/.hephaestus/skills/` and memory's file is
  `<project root>/.hephaestus/MEMORY.md` — the same directory name resolved two ways. Either
  skills adopts `project_root` (memory.md §9.1's recommendation, with the argument) or memory
  moves to `<cwd>`. **Two answers is the one outcome neither spec accepts.**

---

## Amendments this plan requires

Each names a section and its replacement or addition. None is applied by an early task;
**Task 10 applies them**, and any task that trips over one must cite it rather than working
around it.

**Cross-checked against the sibling specs.** Amendment 5 is a defect that predates this item and
is raised here because this is the first subsystem to need a global directory. Amendments 1–4 and
6–7 are this spec's own consequences.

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

### Amendment 3 — design.md 3.3's tool count

**Cause.** "Six tools: `read`, `write`, `edit`, `bash`, `grep`, `glob`. No todo tool (first
planned experiment — deepagents' evals cut it)."

**Replacement text for the Choice cell's opening:**

> *Amended 2026-09-01, [memory.md](design/memory.md) §4.1.* **Seven tools:** `read`, `write`,
> `edit`, `bash`, `grep`, `glob`, `memory`. `memory` is **appended** — catalog order is part of
> the cache prefix, so tools are never inserted. The "no todo tool" ruling stands unchanged: it
> was cut on deepagents' evals, and adding a *different* seventh tool is not evidence about that
> one.

**Coordination note for the todo sibling** (memory.md §9.3): if todo lands too, this cell names
eight and the two specs must not both claim the position after `glob`.

### Amendment 4 — design.md 2.7's enumeration is false about two of its three members

**Conflict.** 2.7 reads "all dynamic content (project instructions, skills, memory) enters as
append-only user messages." Project instructions have been a `Preamble` layer since the prompt was
built (core-crate.md §10), and memory becomes one here. The *invariant* is untouched; the
*enumeration* was wrong before this change and would be wrong in a second way after it.

**Replacement text for 2.7's Choice cell:**

> Minimal layered system prompt, frozen at session start. Content read **once at session start**
> — project instructions (3.8) and memory (3.12) — is a `Preamble` layer, and its once-ness is
> enforced structurally by the one-`Preamble`-per-log check rather than by convention. Content
> that changes **within** a session — skills (3.11), and anything a mid-session event injects —
> enters as append-only user messages. **Cache-prefix stability is an invariant**, with
> instrumentation reporting *why* any cache prefix broke. *Enumeration corrected 2026-09-01,
> [memory.md](design/memory.md) §5.1: as originally written this cell listed project instructions
> among the user-message content, which the implementation never did.*

**Consequential edit:** `CLAUDE.md`'s cache-prefix bullet carries the same stale enumeration and
gets the same correction. **[skills-plan.md](skills-plan.md)'s Amendment 2 raises the identical
CLAUDE.md correction, independently and from the other side** (it found that
`UserOrigin::ProjectInstructions` exists in the vocabulary and is minted by nothing). Whichever
closure task runs first applies it; the second records that it was already applied and does not
write a second version of the same paragraph. **`AGENTS.md` needs nothing** — its hard rule states the invariant
("nothing may mutate the system prompt or rewrite history after session start") without the
enumeration, and this design obeys it exactly. Checked and recorded so the absence is a result.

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

**Text to append to design.md 4.1:**

> *Activated 2026-09-01, from two directions. Both directories in this row existed only on paper
> until this batch: [skills.md](design/skills.md) §3.1 implements the global half
> (`~/.config/hephaestus/skills/`, its rank 3) and [memory.md](design/memory.md) §2.3/§3.2
> implements the project half (`.hephaestus/MEMORY.md`) and reads
> `~/.config/hephaestus/AGENTS.md`. `$HEPH_STATE_DIR` (`~/.hephaestus`,
> `crates/cli/src/main.rs::resolve_state_dir`) is **not** this row's global directory and is not
> becoming one: it is daemon runtime state — the registry and the per-project daemon records —
> whose contents the daemon rewrites, and skills.md §3.1 argues at length why user-authored
> content must not live there. The two are different directories with different owners, and that
> is now a decision rather than an accident.*

**Coordination:** if skills' closure task applied this first, this task records that and does not
re-apply it. Both specs must not append two paragraphs to the same row.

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

- The `tools` row's Role cell: `read / write / edit / bash / grep / glob` gains `/ memory`.
- The deferred-capabilities paragraph lists "skills, memory, todo tool" among the experiments;
  **memory** graduates and gains a one-sentence result pointer in the style the TUI, GUI, Electron
  and diffs entries already use.
- The cache-prefix bullet takes Amendment 4's correction.

---

### Amendments that touch concurrent siblings — through the closure task, never directly

memory.md §9 answers every ask the sibling specs have made of this one, and makes one of its own.
**Task 10 raises all of them for reconciliation; this plan writes to no sibling's file.**

| Ask | This plan's answer |
|---|---|
| skills.md §11.1 ask 1 — adopt `instructions::RootChain` | **Accepted** (Task 2), with one carve-out: `project_root` lives in `tools::roots` because the `memory` tool needs it and `tools` cannot depend on `core` (Task 1) |
| skills.md §11.1 ask 2 — adopt the §4.4 first-turn slot ordering, memory before the catalog | **Declined, and skills gains by it.** Memory injects no `UserMessage` at all, so slots `0..M` are empty forever, `M` is 0, and the `AppendError::KeyOccupied` hazard does not exist. **skills may delete the reserved row** |
| skills.md §11.1 ask 3 — `UserOrigin::Memory` in memory's own `SCHEMA_VERSION` bump | **Declined.** There is no memory `SCHEMA_VERSION` bump and no memory `UserMessage` to carry an origin |
| subagents.md §4.3 — "whoever lands memory must answer whether a child inherits it" | **Answered** (memory.md §9.6): inherited by construction, because memory is a function of `cwd` and a child inherits `cwd` verbatim. The consequence — a child can write the project's memory unreviewed — is memory.md §8 Q13 |
| mcp.md §10 — proposes the first-ever `ToolContext` field | **No conflict.** Memory needs no field either way; if MCP lands first, Task 10 rewords memory.md §4.2's "no field is added to `ToolContext`" to "no field is added **for memory**" |
| mcp.md §10's note that "skills and memory … [do] not [touch] the tool roster" | **Half wrong about this spec, raised not patched.** Memory adds a seventh built-in (Task 7), so MCP's roster arithmetic should count seven |
| compaction.md §8.2 — `CompactionHooks::before`, "memory owns what a flush writes" | **Declined in v1** (memory.md §9.2): a pre-compaction flush is an automatic write, which the maintainer's ruling excluded. The seam costs compaction nothing by going unused, and memory.md §9.2 names the revisit trigger |
| compaction.md §8.7 Note 1 — "todo and skills and memory all consume `CompactionHooks`" | **Wrong about memory**, right about the other two. Raised for correction in compaction.md, not patched here |
| compaction.md §8.3 — "putting skills [in the `Preamble`] would break cache-prefix stability outright" | **Not a prohibition on this spec**, and memory.md §9.2 point 2 spells out why: content assembled at session creation *is* the prefix; content injected afterwards cannot go there at all. Suggest compaction.md scope the sentence to post-creation injection |
| compaction.md §2.4 — `body_budget = window − preamble_tokens − reserve` | **Accepted as binding on `MAX_MEMORY_BYTES`.** Memory bytes shrink the compactable budget permanently; if compaction wants a ceiling on unreclaimable `Preamble` bytes, **that ceiling wins over memory.md §4.5's 25 000** and Task 3's constant changes to match |
| **This plan's own ask, of skills:** adopt `project_root` for skills' three project roots | Argued in memory.md §9.1. Unresolved, and the one item Task 10 must not close unilaterally |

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
