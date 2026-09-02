# Memory — Design Spec

The subsystem [design.md](../design.md) 3.12 deferred outright — "**Deferred** with a written
hypothesis stub … least-converged subsystem in all 10 reports (three harnesses, three different
answers) — great later experiment, bad v1 commitment." This is that experiment, scoped down to
the one shape the corpus agrees on, plus the repair of a second thing 3.8 claims and the code
does not do.

Parent decision records: **[design.md](../design.md)** — 2.7 (the frozen prompt and the
cache-prefix invariant), 3.3 (the six-tool catalog), 3.8 (project instructions, `AGENTS.md`
first, `CLAUDE.md` fallback, "pi-style precedence chain"), 3.12 (memory, deferred), 4.1 (config
precedence, global → project → flags); **[core-crate.md](core-crate.md)** — §10 (the system
prompt and the `Preamble`), §13 Q5 (project instructions are read once, at session start, by
deliberate omission); **[events-crate.md](events-crate.md)** — §3 (the closed surface), §8.2
(the schema version); **[tools-crate.md](tools-crate.md)** — §1 (tools are stateless), §6 (path
resolution is not containment); **[docs/experiments/README.md](../experiments/README.md)** — the
Memory row, which this spec converts from a stub into a hypothesis.

Form and closest structural precedent: **[diffs.md](diffs.md)** — a subsystem that landed by
reusing a mechanism the architecture already had (identity in the log, text derived on demand)
rather than by inventing a store. This spec makes the same move with a different mechanism: the
one-`Preamble` invariant.

Evidence base, cited by file throughout: **`reports/`** — the ten harness deep-research reports
one directory above this repo — plus the repos themselves.

Status: agreed design, pre-implementation. Decided 2026-09-01.

---

## 0. What this document decides, and what it does not

The maintainer's ruling of 2026-09-01 fixed the scope to two things and left everything inside
them open:

| Question | Ruled in |
|---|---|
| The exact instruction precedence chain 3.8 names and the code does not implement | §2 |
| How several instruction files merge into one prompt layer, and what bounds them | §2.4–§2.6 |
| Where the memory file lives, and what it is called | §3 |
| Why there is no global memory file, when there *is* a global instruction file | §3.3 |
| The write tool's shape: append-only, whole-file rewrite, or anchored edits | §4 |
| Where the tool lives, and what it costs the closed six-tool catalog | §4.1, §4.6 |
| Where memory enters the model's context, and when a write becomes visible | §5 |
| Whether stale memory can be retracted, and what `Shadow` has to do with it | §5.4 |
| Whether memory survives compaction | §5.5 |
| What each client can edit, and what that costs the parity registries | §6 |
| Version accounting, stated as deltas because three siblings are in flight | §7 |
| What the concurrent siblings asked of this spec, and the answers | §9 |

**What it does not decide.** Embeddings, vector search, a memory index, `memory_search`-style
tool-driven recall, background consolidation, cross-session ranking, or any second memory file
(`USER.md`, `SOUL.md`, `DREAMS.md`) — the maintainer's ruling excluded all of it from v1 by name
("No embeddings, no indexed recall, no recall machinery in v1"), and §8's open questions record
the ones with a trigger. It also does not decide the todo tool (design.md 3.3's own first
planned experiment), which collides with this one on exactly one seam — §9 names it.

### 0.1 The hypothesis, and what would falsify it

design.md 1.7 makes every capability beyond the v1 cut-line an experiment with a written
hypothesis. The Memory row in docs/experiments/README.md currently has no hypothesis at all —
only the observation that the corpus disagrees. This is the hypothesis it gets.

> **Hypothesis.** Persistent cross-session memory, plus the real instruction precedence chain
> design.md 3.8 has claimed since the design was written, costs **zero** version-constant bumps:
> no `SCHEMA_VERSION`, no `PROTOCOL_VERSION`, no `DB_SCHEMA_VERSION`. It costs **zero** new
> events, **zero** new protocol methods, **zero** new capabilities, **zero** new error variants,
> **zero** new external dependencies, and **zero** changed lines in `crates/events`,
> `crates/protocol`, `crates/tui`, `crates/gateway`, `crates/vcs`, and `web/`. The claim is that
> the two mechanisms the architecture already enforces — the one-`Preamble`-per-session check and
> the tool catalog — are between them a complete memory subsystem, and that the least-converged
> feature in the corpus becomes the cheapest one this repo has shipped precisely because it is
> scoped to the part every harness agrees on: a curated Markdown file.
>
> **Measurement.** (1) The counts above are the pre-registered prediction, each checkable by
> `git diff --stat` and by the census constants (`SCHEMA_VERSION`, `PROTOCOL_VERSION`,
> `DB_SCHEMA_VERSION`, `JournalEvent::VARIANTS`, `SurfaceEvent::VARIANTS`, `Request::METHODS`,
> `Capability`'s arm count, `ErrorData::VARIANTS`). Any excess is a recorded gap written up
> before it is implemented, the way diffs.md §7's `crates/tui` note was corrected rather than
> smoothed over. (2) An end-to-end test in which a scripted turn calls `memory`, the file on disk
> changes, the *same* session's projected context does **not**, and a *new* session's `Preamble`
> contains the note — the frozen-snapshot claim of §5.3 as a passing test rather than a
> paragraph. (3) A `crates/core` test asserting the chain against a real four-deep directory
> fixture, one file per level, proving order, per-directory name preference, de-duplication, and
> the byte caps.
>
> **Known before starting.** A memory write is invisible to the session that made it (§5.3) —
> deliberate, and hermes' behaviour verbatim, but it will read as a bug the first time someone
> hits it. Memory is per project and does not cross projects (§3.3); the fact learned in project
> A is not available in project B, which is the whole value proposition of jcode's, hermes' and
> codex's global stores, and it is being declined. A session **resumed** from before this change
> keeps its frozen pre-memory `Preamble` and therefore has no `memory` tool and no memory layer
> (§5.6) — correct behaviour that will look like a regression. And the agent can write a secret
> into a file that then rides every future prompt, with no redaction pass; codex has one and we
> do not (§8 Q9).

---

## 1. What the repo does today — evidence, and one correction

The task that produced this spec began from the working hypothesis that Hephaestus loads no
project instructions at all. That is false, and the correction is load-bearing enough to open
with:

- **`crates/core/src/prompt.rs:74-81`, `read_project_instructions(fs, cwd)`** — checks
  **`cwd` only**, no directory walk, for `AGENTS.md` then `CLAUDE.md`; first found wins; every
  read failure (missing, permissions, a directory in the file's place) falls through silently,
  and non-UTF-8 content is lossily decoded rather than rejected.
- **`crates/core/src/prompt.rs:34-60`, `assemble_system_prompt`** — joins three layers in
  order (harness identity → project instructions → tool section), pure and deterministic, with a
  `None` instructions layer omitted cleanly rather than left as an empty section.
- **`crates/server/src/dispatch.rs`, `finish_create_session`** — the **only** call site. It runs
  once, inside `session/create`, and hands the assembled prompt to `author_preamble`.
- **`crates/core/src/session.rs`, `author_preamble`** — appends the log's one `Preamble`.
  `EventLog::append` rejects a second (`AppendError::PreambleAlreadyPresent`), so "frozen at
  session start" is structural, not conventional.
- **No memory exists anywhere.** No `MEMORY.md` reader or writer, no memory tool, no
  consolidation, and nothing in `tools::catalog()` beyond design.md 3.3's v1 six — that last
  clause describes the repository **at this spec's 2026-09-01 baseline**, before any sibling in
  this batch landed, and is a dated observation rather than a standing count.

So the gap is two gaps, and they are different in kind:

1. **design.md 3.8 says "pi-style precedence chain" and the code implements a
   single-directory two-name fallback.** pi's `resource-loader.ts` searches *each* directory —
   the global agent dir, then every cwd ancestor — for `AGENTS.override.md` > `AGENTS.md` >
   `AGENTS.MD` > `CLAUDE.md` > `CLAUDE.MD`, first match per directory, and merges what it finds
   (`reports/pi.md`). One of the two — the ruling or the code — is wrong, and §2 rules that it is
   the code.
2. **Memory is wholly unbuilt** and, until this document, unscoped past a one-line stub.

---

## 2. The instruction precedence chain

### 2.1 What the corpus actually does

| Harness | Directories consulted | Names, per directory | Merge |
|---|---|---|---|
| **pi** | global agent dir, then every ancestor of cwd | `AGENTS.override.md` > `AGENTS.md` > `AGENTS.MD` > `CLAUDE.md` > `CLAUDE.MD`, first match wins | concatenate; git-worktree-aware de-dup |
| **codex** | project root → cwd | `AGENTS.md` + configurable fallbacks + `AGENTS.override.md` | concatenate with a `--- project-doc ---` separator; the bundled prompt *teaches* "nearest file wins, direct instructions outrank file" |
| **deepseek-harness** | `$DSH_HOME`, then git root → cwd | `AGENTS.md`/`CLAUDE.md` + `.local.md` overlays | concatenate; byte-identical siblings collapse to one |
| **opencode** | cwd → worktree root, plus `~/.config/opencode/AGENTS.md` and `~/.claude/CLAUDE.md` | `AGENTS.md`, `CLAUDE.md`, deprecated `CONTEXT.md` | concatenate |
| **jcode** | exactly two fixed paths: `./AGENTS.md` and `~/AGENTS.md` | one name | concatenate |
| **claude-code** | nested per-directory files | `CLAUDE.md` only | concatenate; `@path` imports; caps at 200 lines / 25 KB |
| **deepagents** (`dcode`) | `~/.deepagents/{agent}/AGENTS.md` → `{project}/.deepagents/AGENTS.md` → `{project}/AGENTS.md` | one name per location | concatenate; symlinks followed only if the target stays inside the project root |

Nine of ten walk more than one directory. Ten of ten concatenate rather than first-wins across
directories. Two of ten — codex and deepseek-harness — put a *visible separator* between files.
One — codex — teaches the model the precedence rule in prose, because concatenation does not
encode it.

### 2.2 The ruling

> **Ruling: implement pi's two-axis chain literally.**
>
> **Axis 1 — the directories, outermost first:**
> 1. `~/.config/hephaestus/` — design.md 4.1's global config directory, and
>    [skills.md](skills.md) §3.1's rank 3. Omitted when no home directory is injected.
> 2. Every ancestor of `cwd` from the **project root** down to `cwd` inclusive, where the project
>    root is the nearest ancestor of `cwd` (inclusive) containing a `.git` entry, and is `cwd`
>    itself when there is none.
>
> **Axis 2 — the names, per directory, first match wins:**
> `AGENTS.override.md`, then `AGENTS.md`, then `CLAUDE.md`.
>
> **Merge: concatenate in that order**, each file preceded by its own provenance separator line,
> the whole block preceded by one harness-authored sentence teaching that later files are more
> specific and that a direct instruction outranks all of them.

Every clause of that is a decision, and each is argued below.

### 2.3 Why each clause

**Why a `.git` stop and not the filesystem root.** Walking to `/` sweeps in `~/AGENTS.md` and,
on a machine where the user keeps notes in a home-directory Markdown file, whatever else happens
to be named that. It also makes the prompt depend on where the repository was cloned. codex
stops at the project root; deepseek-harness stops at the git root; opencode stops at the worktree
root. Three independent teams, one boundary.

**Why a walk at all, when [skills.md](skills.md) §3.1 refuses one.** skills rules against walking
to the worktree root because "*walking up would make the answer depend on where in a monorepo the
daemon happened to start — a determinism problem, not a feature.*" That is correct **for skills
and wrong for instructions**, and the distinction is one sentence:

> **Skills *shadow*: one winner per name, so a walk changes which definition wins and the answer
> becomes start-dependent. Instructions *merge*: every file found is concatenated, so a walk only
> ever *adds* a layer and can never remove one.**

Concretely: a session started in `crates/vcs/` with no walk sees `crates/vcs/AGENTS.md` and
**misses the repository root's** — which is the exact failure design.md 3.8's "pi-style precedence
chain" exists to prevent, and which nine of the ten harnesses in §2.1's table walk to avoid. The
walk makes a deep session's instruction set a *superset* of a shallow one's, never a different
one. Recorded because two sibling specs reaching opposite conclusions about the same directory
tree looks like drift and is not.

**Why detect `.git` and not shell out to `git`.** `crates/vcs` exists now and knows how to ask
(diffs.md §1). It is unreachable from here: `ALLOWED["core"] = {"events", "providers", "tools",
"sandbox"}`, and `server` — which *may* depend on `vcs` — is the caller, not the owner, of prompt
assembly. `FsOperations::stat` already exists on the seam and answers the only question that
matters ("is there a `.git` entry here"), for a file *or* a directory, so a linked worktree
(whose `.git` is a file) is handled by the same call. Zero new seam methods, zero new crate
edges, zero subprocesses on the `session/create` path.

**Why the project root is `cwd` when there is no `.git`.** Because then the walk yields exactly
one directory and the behaviour is **byte-identical to today's** for every non-repository
workspace. That is the property that makes this change safe to land: a user outside a repo sees
no difference at all.

**Why `~/.config/hephaestus/` and not `$HEPH_STATE_DIR` or `~/AGENTS.md`.**
An earlier draft of this section ruled `$HEPH_STATE_DIR` (default `~/.hephaestus`) on the grounds
that it is the only global directory the code actually resolves, while design.md 4.1's
`~/.config/hephaestus/` has never been implemented. **[skills.md](skills.md) §3.1 refutes that,
and this spec yields to it:** "*`~/.hephaestus/` is daemon **runtime** state — the registry and
the per-project daemon records. Putting user-authored content there would conflate configuration
with runtime state and would put user files in a directory whose contents the daemon rewrites.*"
A global `AGENTS.md` is user-authored content. Two concurrent specs landing two different global
directories is precisely the "user-visible inconsistency" skills' own Ruling S2 warns about, and
the argument on the merits runs skills' way.

`~/AGENTS.md` (jcode's choice) is rejected for a different reason: it is a shared namespace other
harnesses already read, so putting *our* global instructions there means every other tool on the
machine reads them too, and the user cannot give Hephaestus an instruction without giving it to
codex.

**Interop needs no extra directory here**, unlike skills. skills.md reads `.claude/skills/` and
`.agents/skills/` because a skill is a *directory* and the ecosystem's directories differ. An
instruction file is a *filename*, and the ecosystem's filename — `CLAUDE.md` — is already the
third entry of Axis 2's name list, in every directory the chain visits. opencode additionally
reads `~/.claude/CLAUDE.md` as a global interop root (`reports/opencode.md`); that is a larger
claim (it turns the user's Claude Code global instructions into Hephaestus's) and is deferred,
§8 Q12.

**Why `AGENTS.override.md` is in the name list.** It is the one part of "pi-style" that has no
other way in: a local, uncommitted file that beats the committed one in the same directory. It
costs one string in an array. pi and codex both ship it. Semantics ruled as pi's — it wins
*within its directory*, not against the whole chain — and codex's reading (a global override that
suppresses the rest) is rejected because a chain whose middle element can silently delete its
outer elements is a chain nobody can reason about from one file.

**Why the uppercase variants (`AGENTS.MD`, `CLAUDE.MD`) are not.** pi and openclaw both carry
them. v1 is Unix-only and macOS's default filesystem is case-insensitive, so on the primary
development platform `AGENTS.MD` already matches `AGENTS.md` through the OS and the extra names
are dead code; on Linux they buy a file nobody in this project's history has created. Two extra
`stat` calls per directory per session for a case convention no tool in the corpus writes.
Rejected, and recorded so the absence is a decision.

**Why no `@path` imports** (claude-code's mechanism). An import resolver is a recursive
file-reading surface with cycle detection, a path-escape question, and a second budget. It is a
whole feature wearing a syntax's clothes. Deferred, §8 Q3.

**Why no conditional injection** (claude-code's `.claude/rules/*.md` with `paths:` frontmatter,
jcode's embedding-triggered injection). Both make *what is in the prompt* depend on what the
agent has done, which means the prompt is no longer assembled once. That is a direct collision
with the one-`Preamble` invariant and would have to enter as a user message — which is the skills
sibling's mechanism, not this one's. §9 hands it to skills.

### 2.4 The merge, exactly

The assembled instructions layer is:

```
The project instructions below come from 3 files, outermost first. Where two conflict, the
later, more specific file wins. A direct instruction in this conversation outranks all of them.

--- instructions: /Users/u/.config/hephaestus/AGENTS.md ---
<contents, trimmed>

--- instructions: /Users/u/proj/AGENTS.md ---
<contents, trimmed>

--- instructions: /Users/u/proj/crates/vcs/AGENTS.md ---
<contents, trimmed>
```

- **The teaching sentence is authored by the harness, not by a file**, and it is what makes
  concatenation encode precedence. codex's bundled prompt does exactly this and it is the only
  harness in the corpus that does; every other one concatenates and hopes. The count is
  interpolated so the sentence is never wrong about how many files there are.
- **When exactly one file is found, the teaching sentence is omitted** and the separator with it.
  A single-file layer is then byte-identical to today's output — the second half of the
  no-difference-outside-a-repo property (§2.3).
- **The separator is a plain line, not an HTML comment.** claude-code uses HTML comments for
  content deliberately *hidden* from the model (`reports/claude-code.md`); reusing that syntax to
  carry text the model must read would be borrowing a convention to mean its opposite. codex's
  `--- project-doc ---` is the shape copied.
- **The separator carries the absolute path.** That is the whole of this subsystem's provenance
  story (§7 rules out a journal event for it): the `Preamble` is in the log, the paths are in the
  `Preamble`, so "which files fed this prompt" is answerable from the log with no new vocabulary.
- **Every layer is trimmed** before joining, exactly as `assemble_system_prompt` already trims
  its three layers, so a trailing newline never becomes a blank line at a boundary.

### 2.5 De-duplication, and what it misses

The same file can appear twice: `~/.config/hephaestus/` may itself be an ancestor of `cwd` (a
session run inside one's own config tree), and a session run directly in the project root
produces a one-element walk that could coincide with it.

> **Ruling: de-duplicate by lexically-normalized absolute path, keeping the first (outermost)
> occurrence.**

Every path in the walk is derived by popping components off an already-absolute `cwd`, and the
global root is built from an injected absolute home directory, so lexical comparison is sound for
every path this function constructs. `FsOperations` has no `canonicalize`, and adding
one to the seam for this would be a new method on every implementor of the trait — the real one,
two test doubles in `tools::testutil`, and one in `core::eviction` — to serve a duplicate-block
cosmetic.

**What it misses, named:** two directories that reach the same file through a symlink are not
recognised as the same file, and its content appears twice. Harmless (a duplicated instruction is
still the same instruction) and bounded by §2.6's total cap. deepseek-harness goes further and
collapses **byte-identical** siblings; that needs a content comparison of every pair and is
deferred, §8 Q4.

### 2.6 Bounds, and the truncation rule

A chain reads up to `MAX_INSTRUCTION_DEPTH` files where the code previously read one, so the
prompt's size is now a function of the user's directory layout. Every harness in the corpus that
walks caps what it walks.

| Constant | Value | Provenance |
|---|---|---|
| `MAX_INSTRUCTION_FILE_BYTES` | 25_000 | **claude-code's own `CLAUDE.md` limit** — the only per-file cap in the corpus a shipping harness enforces (`reports/claude-code.md`: hard caps, 200 lines / 25 KB) |
| `MAX_INSTRUCTION_TOTAL_BYTES` | 60_000 | **openclaw's `DEFAULT_BOOTSTRAP_TOTAL_MAX_CHARS = 60_000`** (`reports/openclaw.md`) — the corpus's only across-files total |
| `MAX_INSTRUCTION_DEPTH` | 16 | **PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up.** A source tree sixteen directories below its git root is already pathological. The principled replacement is a measured depth distribution from the maintainer's own repositories; §8 Q5 is the question that gets it |

> **Ruling: an over-cap instruction file is included, truncated at a line boundary, with a
> visible notice naming the omitted byte count. Never silently, and never dropped whole.**

Truncating in the middle of a line can turn `Never run cargo publish` into `Never run cargo`,
which is a different instruction. Line boundaries are the smallest unit at which a Markdown
instruction file stays honest. The notice is a line of the harness's own text, in the same
register as the separator:

```
--- instructions: /Users/u/proj/AGENTS.md (truncated: 8,412 bytes omitted) ---
```

The total cap works the same way: files are taken in order until the next would exceed it, and
the block ends with one notice line naming how many files were omitted and their combined size.
Outermost-first ordering means the **least specific** files are the ones that survive a total-cap
truncation, which is backwards from what a user wants. Recorded as a cost of taking the ordering
from the merge rule; the alternative (truncate from the outside in) would make the block's
ordering and its truncation ordering disagree, which is worse to explain. §8 Q6.

openclaw's answer to the same problem is a bespoke `AGENTS.md` trimmer keeping `must`/`never`/
`security`-shaped lines first (`reports/openclaw.md`). That is a heuristic that reorders a human's
document, and it is rejected on the same instinct web-client.md records as its own scar: a helper
that "silently collapsed tabs, dropped indentation and rewrote U+00A0 — rewriting the very text a
human approves."

### 2.7 What is still read once

> **Ruling: core-crate.md §13 Q5 is upheld, not reopened. The chain is read once, at session
> creation, into the one `Preamble`. An `AGENTS.md` edited mid-session is invisible until a new
> session.**

Q5 recorded this as "a deliberate v1 omission, not an oversight," and every argument it gave
survives the chain: pi and dsh re-inject on change as user messages, that mechanism exists here
and would work, and it is still not being built. The chain makes the omission slightly *more*
costly (there are now more files that could change) and slightly *more* defensible (a re-injection
design has to decide what happens when file 2 of 5 changes — re-inject one file, or the whole
merged block, or a diff of it — and none of those three has an obvious answer). §8 Q7 keeps the
door.

---

## 3. Where memory lives

### 3.1 The corpus, on location

| Harness | Location | Scope |
|---|---|---|
| **hermes-agent** | `MEMORY.md` + `USER.md` under `HERMES_HOME` | global |
| **codex** | `~/.codex/memories/raw_memories.md` + `rollout_summaries/`, with its own git history | global |
| **claude-code** | index-based `MEMORY.md` | per user |
| **openclaw** | `MEMORY.md`, `memory/YYYY-MM-DD.md`, `USER.md`, `DREAMS.md` in the workspace | per workspace |
| **jcode** | a petgraph store with local embeddings | global, consolidated by a background daemon |

Four of five put memory somewhere global. Every one of the four is a process model where one
agent process owns the store.

### 3.2 The ruling

> **Ruling: one file, per project, at `<project root>/.hephaestus/MEMORY.md`, where the project
> root is the same root §2.2's walk computes. Plain UTF-8 Markdown. No global memory file in v1.**

**Why `.hephaestus/` and not a bare `MEMORY.md` at the root.** design.md 4.1 already names
`.hephaestus/` as the project-level directory ("precedence global (`~/.config/hephaestus/`) →
project (`.hephaestus/`) → CLI flags"), and nothing has ever created it. Using it activates the
project half of an existing ruling rather than inventing a twelfth convention. A bare `MEMORY.md`
at a repository root is also a filename users already use for their own purposes, and this file
gets **written by an agent** — colliding with a human's file is a bad first impression.

**Why the project root and not `cwd`.** A user running a session in `crates/vcs/` and a user
running one in the repository root mean the same project. Keying memory on `cwd` would give them
two different memories with no visible reason, and would make "where is my memory file" a
question with N answers. The cost of this choice is §3.4's, and it is paid deliberately.

**Why not the SQLite log.** The maintainer's ruling requires plain text humans edit, and that is
also the right answer independently: `SessionStore` is the single writer (server-crate.md §2.3)
and lives in `server`; a tool runs in `tools` behind a `ToolContext` that holds no store, no
session id and no log (§4.2). Putting memory in the log would mean either a new seam on
`ToolContext` or a new protocol method — and would make the file uneditable by the human whose
notes it is.

### 3.3 Why there is a global *instruction* file and no global *memory* file

This is the honest answer the per-project daemon boundary demands, and the asymmetry is the
whole of it.

> **Ruling: the global layer exists for content the harness only ever *reads*, and does not exist
> for content the harness *writes*.**

- `~/.config/hephaestus/AGENTS.md` is **human-authored and read-only to the harness**. Its writer is
  the user, editing one file with one editor. N daemons reading it concurrently is not a hazard;
  it is just N reads.
- A global `MEMORY.md` would be **agent-written**, and the architecture's single-writer property
  is scoped to a project: "one daemon per project directory, keyed by canonicalized cwd", one
  SQLite log per project (CLAUDE.md). Two daemons for two different projects have no coordination
  of any kind, and a global file is the first shared mutable state the design would have had.
- And it leaks: a note learned in a client's private repository would ride the prompt of every
  session in every other project on the machine. Every harness with a global store accepts that;
  none of them has this one's per-project daemon topology.

**What this costs, stated rather than glossed:** a fact learned in project A is not available in
project B, which is precisely the value jcode's graph, hermes' `HERMES_HOME` and codex's
`~/.codex/memories/` deliver. That is the largest single thing this design declines. §8 Q1 keeps
it, with a trigger.

### 3.4 The concurrency the per-project ruling does *not* buy

Honesty requires naming the gap the previous section could be read as closing.

The daemon is keyed by **canonicalized cwd**. The memory file is keyed by **project root**. Those
are different keys: a daemon started in `~/proj` and a daemon started in `~/proj/crates/vcs` are
two daemons, two databases — and one memory file.

What holds anyway:
- `FsOperations::write_file_atomic` is temp-file-and-rename, so **no torn file is ever
  observable**, whatever races.
- Every operation re-reads the file immediately before writing it (§4.3), so the lost-update
  window is one read-modify-write, not a session.

What does not hold: two simultaneous writes can lose one entry, last-writer-wins.

> **Ruling: accepted, unlocked, and recorded. The exposure is not new — it is inherent in the
> maintainer's own ruling that humans edit the file as plain text, because a human's editor
> races the agent's write in exactly the same way and no lock inside this process would prevent
> it.**

The principled fix is an `O_EXCL` lock file beside `MEMORY.md`, and it is not built because it
would protect against one of the two writers while the other (a text editor) walks past it. §8 Q2
carries it with the trigger: the first observed lost entry.

---

## 4. The tool

### 4.1 One tool, appended to the catalog

design.md 3.3 rules a closed six-tool catalog and names the todo tool as the first planned
experiment to be *cut*, not added. **Any** added tool is therefore an amendment to 3.3, and it is
raised as one (§7).

The catalog's own doc comment anticipated this exactly — `crates/tools/src/catalog.rs:1-4`:
"*the crate-wide invariant tests that run once, over `catalog()`, rather than being re-derived
per tool: **a seventh tool inherits every one of them for free**.*" The scaffolding for this
change was written into the crate a year of commits before it was needed.

> **Ruling: one new tool, `memory`, appended to `tools::catalog()` as its new last entry. The
> catalog grows by exactly one. `tools::catalog()` order is part of the cache prefix, so it is
> appended, never inserted.**

**This ruling deliberately names no ordinal and no total** (revised after cross-review,
2026-09-01). [todo.md](todo.md) §1.4 concedes the same point from the other side — "*the position
is 'last', not 'seventh'*" — and under the coordinator's endorsed landing order todo's tool is
already in the catalog when memory's arrives, so any absolute here would be wrong on arrival.
**The delta is one; the total is the census test's to report** (§7, and the plan's Task 7).

### 4.2 The structural fact that decides the tool's shape

`ToolContext` is `{ cwd: &Path, fs: &dyn FsOperations, exec: &dyn ExecOperations, exec_timeout:
Duration }` (`crates/tools/src/tool.rs:83`). It carries no session id, no `EventSink`, no log, and
no way to read back anything the model previously said. Tools are "stateless functions of
`(args, ToolContext, world)`" (CLAUDE.md).

That constraint is the one the todo tool cannot get around: a todo list's state lives in the log,
and a tool cannot read the log, so a todo tool must be handed its prior state or must replace it
wholesale from the model's own message every time.

> **Memory does not have that problem, and the reason is worth stating precisely: the memory
> file is on the filesystem, and `ToolContext::fs` is the filesystem seam. Read-back is already
> available, through a seam the tool already holds, at zero cost.**

This is the single most important asymmetry between this spec and its todo sibling, and it is why
the two tools that look alike from a distance get different shapes. It is also why **memory adds
no field to `ToolContext`** — a struct whose every construction site across `tools` and `core` a
new field would break.

> **This is a claim about memory, not a claim about the struct** (reworded 2026-09-01 after
> cross-review; it previously read "no field is added to `ToolContext`", which reads as the
> latter). [mcp.md](mcp.md) §10 **does** add one — `mcp: &dyn McpOperations`, the first field
> addition to `ToolContext` in the workspace's history — and under the endorsed landing order MCP
> lands **after** this item, so the sentence above must be true of memory alone and must not be
> read as a prediction about the struct's future shape. Memory needs no field either way: its
> target is derived from `ctx.cwd` alone (§4.6), so a field existing for another reason changes
> nothing here except the rhetoric. §9.5 records the interaction; the reword is unconditional and
> is applied here rather than left to a closure task's "if MCP lands first" branch, because that
> branch could never fire.

### 4.3 The three operations

> **Ruling: hermes' shape. One tool, one required `op` of `add | replace | remove`, anchored by
> unique-substring match. Not append-only, not whole-file rewrite.**

```
memory {
  op: "add",     text: "The e2e suite needs `npm --prefix web run build` first.",
                 section: "Build"          // optional; created at the end if absent
}
memory { op: "replace", find: "<unique existing substring>", text: "<replacement>" }
memory { op: "remove",  find: "<unique existing substring>" }
```

Every operation is a read-modify-write through `ctx.fs`: `read_file` → edit in memory →
`write_file_atomic`. The file is re-read on every call; nothing is cached across calls, which is
what bounds §3.4's window.

**Why not append-only** (the cheapest shape, and the one that needs no read-back at all): a note
can never be corrected or removed, so the file grows monotonically and rots. That is exactly the
failure claude-code's 200-line cap and its "compact the index" reminder exist to fight, and it is
the failure openclaw built a whole `memory forget` CLI for. A memory that cannot forget is a
memory that gets worse over time.

**Why not whole-file rewrite** (`memory { content }`): the model must reproduce the entire file
on every write, which costs tokens proportional to the file's size on every save; and it clobbers
by construction — a model writing from a snapshot taken at session start silently discards
anything the human edited in between. Since §5.3 rules that the model's view of memory *is* a
session-start snapshot, whole-file rewrite would make silent loss the **normal** case rather than
the rare one. That is the decisive argument.

**Why anchored by unique substring rather than by index or heading.** hermes' `add/replace/remove`
match on a unique substring (`reports/hermes-agent.md`); this repo's own `edit` tool already
works this way, so the model needs no new mental model and the failure mode is one it has already
seen. An index would go stale the moment a human edits the file; a heading anchor cannot address
one bullet among several.

**Uniqueness is enforced, and a miss is a failure, not a no-op.** Zero matches or two-or-more
matches both return `ToolFailure::invalid_args` naming the count found. A `replace` that silently
does nothing is how a model comes to believe it has saved something it has not.

### 4.4 What the tool returns

A short confirmation naming the operation, the resulting entry count, the resulting byte count,
**the absolute path of the file**, and one sentence saying the change takes effect next session
(§5.3). It never returns the file's contents: memory is already in the prompt, and echoing it
would pay for it twice in the same context.

The path in the result body is also this design's entire discoverability story (§6.2).

### 4.5 Failure modes, and one asymmetry with instructions

| Condition | Result |
|---|---|
| `find` matches 0 times, or ≥ 2 times | `invalid_args`, naming the count |
| The file is not valid UTF-8 | `failed` — **not** a lossy read |
| `add` would exceed `MAX_MEMORY_BYTES` or `MAX_MEMORY_ENTRIES` | `failed`, with a message telling the model to consolidate existing entries first |
| The project root is not writable, or `create_dir_all` fails | `failed`, carrying the io error |
| The file does not exist | Not a failure — `add` creates it (and `.hephaestus/`); `replace`/`remove` fail on the uniqueness rule, having found zero matches |

> **The asymmetry, stated because it looks like an inconsistency: instructions are read
> lossily (`String::from_utf8_lossy`, unchanged from today), and memory is not. We may
> approximate what we only read. We may not approximate what we write back — a lossy decode
> followed by a write is silent data destruction of the user's own file.**

**Why an over-cap `add` fails instead of truncating.** §2.6 truncates an over-cap *instruction*
file, and this refuses to truncate an over-cap *memory* file, by the same rule: instructions are
read-only, memory is written. claude-code's own behaviour is the precedent — the agent is
*reminded to compact the index* near the limit (`reports/claude-code.md`), not silently trimmed.

| Constant | Value | Provenance |
|---|---|---|
| `MAX_MEMORY_BYTES` | 25_000 | **claude-code's `MEMORY.md` cap**, the same 25 KB as its `CLAUDE.md` limit |
| `MAX_MEMORY_ENTRIES` | 200 | **claude-code's 200-line cap**, read as entries because this file's unit is a bullet |

### 4.6 The orchestrator, the policy, and the argument that it is safe

`core::orchestrator` is the single choke point — no `tool.execute` is reachable without a
preceding `Policy::decide` (CLAUDE.md). `AllowlistPolicy` "allows every other tool
unconditionally" (`crates/core/src/policy.rs:47-51`); only `bash`'s arguments are a language
worth parsing. So a `memory` call is allowed without an approval prompt, and that needs an
argument rather than an assumption.

> **The `memory` tool takes no path parameter of any kind. Its target is derived entirely from
> `ctx.cwd` by the same root walk §2.2 uses. No model-authored string reaches a path.**

That is diffs.md §2.9's standing, restated for a different subsystem: the model influences the
*content* written, never the *location*. It is also strictly narrower than what the model can
already do — `write` and `edit` are allowed unconditionally by the same policy and take an
arbitrary path, so `write { path: ".hephaestus/MEMORY.md" }` is available today and this tool
takes capability away rather than adding it.

Recorded, because it is a real hole and not one worth plugging: nothing *prevents* the model from
editing `MEMORY.md` through `write`/`edit`. The `memory` tool exists to give the behaviour a name,
a prompt snippet, an entry cap, and a rendered result — not to be the only door.

---

## 5. Where memory enters context

### 5.1 The tension in design.md 2.7

design.md 2.7 reads: "*Minimal layered system prompt, frozen at session start; all dynamic
content (**project instructions, skills, memory**) enters as append-only user messages.*"

Taken literally, that sentence decides this section — memory is a user message. It is also
**already false about the first item in its own list**: project instructions are a `Preamble`
layer today, ruled as such by core-crate.md §10, and have been since the prompt was built. The
sentence enumerates three things and the implementation disagrees with it about one of them.

So the sentence cannot be read as a ruling without first explaining why one third of it was
ignored. The invariant it exists to protect is stated in its other half and in CLAUDE.md:
**exactly one `Preamble`, authored at session start; nothing rewrites history; cache breaks are
instrumented with a reason.**

### 5.2 The ruling

> **Ruling: memory is a fourth `Preamble` layer, authored at session creation alongside project
> instructions. Layer order: harness identity → project instructions → **memory** → tool
> section.**

Three reasons, in order of weight:

1. **It is the same kind of content as project instructions, so it belongs in the same place.**
   Both are a curated Markdown file, read once from disk at session creation, unchanged for the
   session's life. design.md 1.7's rule is that additions must earn their place; a second
   mechanism for the same shape of content earns nothing.
2. **The one-`Preamble` check then supplies both properties memory most wants, for free.**
   "Memory is frozen for the session" is `EventLog::append`'s `PreambleAlreadyPresent` rejection,
   not a convention (§5.3). "Memory survives compaction" is the `Preamble`'s structural
   unshadowability, not a special case (§5.5). Neither costs a line.
3. **It costs zero vocabulary.** A user-message injection would have to decide *which* event
   carries it, where it sits relative to the `Preamble`, and how `session/resume` avoids
   injecting it a second time over a log that already has one — three decisions and at least one
   new invariant, to buy a property (mid-session mutability) that §5.3 declines anyway.

**Why memory comes after instructions and before the tool section.** Instructions are the human's
contract with the agent; memory is the agent's own notes. Ordering the agent's notes ahead of the
human's contract would be the wrong default the first time they disagree. The tool section stays
last because it is the mechanical reference and is already last.

**The signature change this implies**, and one small guard on it: `assemble_system_prompt` gains
a layer, and two adjacent `Option<&str>` parameters (`project_instructions`, `memory`) are an
argument-transposition bug waiting to happen at a call site nobody re-reads. The two are passed
in a small `PromptLayers { instructions: Option<String>, memory: Option<String> }` struct
instead, so a transposition is a type error.

### 5.3 A write is visible next session, not this one

> **Ruling: a `memory` write hits disk immediately and is visible to the model only from the
> **next** session. The session that made the write does not see its own note.**

This is not a compromise; it is hermes' behaviour copied deliberately — "*writes hit disk
immediately, but the prompt keeps the session-start snapshot, refreshing next session*"
(`reports/hermes-agent.md`). It is also the only behaviour §5.2 permits: the `Preamble` cannot be
rewritten, and re-injecting the note as a user message would put the same text in the context
twice, in two different places, with the second copy silently authoritative.

It is the sharpest edge in this design and it will read as a bug. Two mitigations, both cheap:
- The tool's result body says so in one sentence (§4.4), so the model is told rather than left to
  infer.
- The tool's `prompt_snippet` says so too, so the model knows before it calls.

Symmetry note worth having: this makes memory behave **exactly** like project instructions
already do under core-crate.md §13 Q5. Two files, one rule, one sentence to explain.

### 5.4 Retraction, and why `Shadow` never comes up

The open question this spec inherited was whether stale memory needs to be retracted from the
model's view with a `Shadow`, and whether that means new `ShadowOp` semantics.

> **Ruling: the question dissolves. Memory is never injected mid-session, so there is nothing in
> the model's view to retract. `Shadow` is not used. `ShadowOp::VARIANTS` stays 2 and
> `SurfaceEvent::VARIANTS` stays 5.**

And it is stronger than "unchosen": the `Preamble`'s unshadowability is structural (events §2.1
note 3), so a `Shadow` targeting the memory layer would be **rejected by `EventLog::append`**.
The option is unavailable, not merely declined — which is the clearest possible sign that §5.2
put memory somewhere the architecture already had opinions about.

Retraction of the *content* is `memory { op: "remove" }`, on disk, effective next session. That is
the whole retraction story and it needs no event vocabulary at all.

### 5.5 Compaction

> **Memory survives compaction trivially, and the reason is one sentence: it is in the
> `Preamble`, and the `Preamble` cannot be shadowed.**

The consequence the compaction sibling needs to know, stated plainly because it runs the other
way: **memory bytes are permanently unreclaimable within a session.** Compaction's job is to buy
back context; the `Preamble` is the one region it structurally cannot touch. Every byte of
`MEMORY.md` is paid at session start and is still being paid at step 200.

That is the real reason `MAX_MEMORY_BYTES` exists and why it is set at a peer harness's measured
number rather than at something generous. A 25 KB cap on unreclaimable context is a decision about
compaction as much as about memory, and §9 hands it to that sibling as a shared constraint rather
than leaving it to be discovered.

### 5.6 Resumed sessions, and the cache

Two consequences fall out of the frozen `Preamble` and are recorded so they are not discovered as
bugs:

- **A session resumed from before this change has no memory layer and no `memory` tool.** Its
  `Preamble` was authored with the layers and the tool snapshots that existed at the time, and
  resume replays the log.
  This is what "frozen" means, it is correct, and it will look like a regression to whoever hits
  it first.
- **No cache break occurs.** The prompt is assembled once and never changes within a session, so
  the prefix is as stable as it was. A *new* session after a memory write has a different prefix
  from the previous session's — that is a new prefix, not a broken one, and design.md 2.7's
  instrumentation has nothing to report. Stated because "we changed the system prompt" and "we
  broke the cache" are easy to confuse.

---

## 6. Clients, and what they may edit

### 6.1 The three shapes, against the parity registries

| Shape | What it costs here |
|---|---|
| **(a) File-only** — the user edits `MEMORY.md` in their own editor, exactly as they edit `AGENTS.md` today | Nothing. No wire type, no capability, no bucket, no `NOT_PORTED` row |
| **(b) A protocol method** (`memory/get`, `memory/set`) | `PROTOCOL_VERSION` **+1**; **one more** `Capability` arm; two entries in `Request::METHODS`; a bucket each in `web/src/runtime/methods.ts`'s three-way partition; arms in the web client's `Response` and `ErrorData` total records; and — measured, not guessed — arms in `crates/tui/src/app.rs` and `crates/cli/src/render.rs`, both of which match `Response`, `ErrorData` and `Capability` exhaustively with no `_` arm. diffs.md §7's own amendment records that this cost 23 lines in `tui` and 11 in `cli` for a feature neither client uses |
| **(c) Agent-only writes, no human path at all** | Cheapest, and wrong: the maintainer's ruling is "humans edit as plain text" |

> **Ruling: (a), file-only, in v1. No `memory/*` method, no capability, no `PROTOCOL_VERSION`
> bump, and no `NOT_PORTED` row — because there is no affordance in any client, so there is no
> parity loss to track.**

The parity registries reward this: `web/src/notported/` exists to record what the GUI lost
relative to the TUI, and a feature no client has cannot be lost by one of them. Nothing enters
either side of the `PORTED`/`NOT_PORTED` `Exclude` proof, and `crates/tui/tests/web_parity.rs`
is untouched.

### 6.2 Discoverability, without a surface

The obvious objection to (a) is that the user cannot find the file. The answer costs nothing:

> **The `memory` tool's `render_result` names the file's absolute path, so every memory write
> shows the path in the transcript — in the TUI, the web client, and the REPL alike, through the
> tool-renderer seam that already exists.**

design.md 3.3's ruling that "tools own their prompt snippets and renderers" is what makes this
free: one `render_result` implementation reaches all three clients with no client-side change,
because every client already renders tool results through it.

### 6.3 What (b) would be, and its trigger

A `memory/get` + `memory/set` pair, `SLOT_BOUND` in the partition (an ordinary read/write with
none of the deadlock shape the three control methods have), gated by a `Capability::Memory`
served in both construction splits — it needs no control inbox. Its trigger is named: **the first
time a user asks to edit memory without leaving the client.** Not paid for pre-emptively
(design.md 1.7).

---

## 7. Version accounting

Following protocol-amendments-gui.md §6's table shape and its §6.2 rule that accountings are
**relative, not absolute, and deliberately so** — which matters more here than it has for any
previous item, because three sibling specs are in flight and two of them
([skills.md](skills.md) §9, [todo.md](todo.md) §7) each predict `SCHEMA_VERSION` +1 and
`PROTOCOL_VERSION` +1. The baseline is 2026-09-01: `SCHEMA_VERSION` 3, `PROTOCOL_VERSION` 12,
`DB_SCHEMA_VERSION` 2.

**This is the first table in this series whose entire delta column is zero.**

| Constant | Delta | At the 2026-09-01 baseline | Why |
|---|---|---|---|
| `events::SCHEMA_VERSION` | **0** | 3 → **3** | No event vocabulary changes. The `Preamble` gains layer *content*, not fields; `Preamble.tools` gains a member, which is a longer `Vec`, not a new type |
| `protocol::PROTOCOL_VERSION` | **0** | 12 → **12** | No request, response, notification, capability or error variant changes |
| `server::DB_SCHEMA_VERSION` | **0** | 2 → **2** | Nothing is stored in SQLite. §3.2's ruling buys this outright |

**Stated as deltas on purpose.** If skills or todo lands first, the absolute numbers in the third
column are stale and the second column is still exactly right — and the plan's census task must
assert *unchanged from whatever it found*, never the literals. A plan that hard-codes
`SCHEMA_VERSION == 3` breaks the moment a sibling merges, which would be this spec's own
accounting discipline failing on contact with the thing it was written for.

**Everything else that does not move, enumerated so the closure task can assert rather than
claim** — every one of these is "unchanged by this item", not a literal: `JournalEvent::VARIANTS`
· `JournalEvent::NAMES` · `SurfaceEvent::VARIANTS` and `surface_set_is_closed` ·
`ShadowOp::VARIANTS` · `Request::METHODS` · `Notification::METHODS` · `Capability`'s arm count ·
`ErrorData::VARIANTS` · `Response::VARIANTS` · `UserOrigin`'s arm count (§9.1 declines skills'
offer of a `Memory` variant) · no `ts-rs` regeneration, so `web/src/wire/generated/**` and
`web/src/wire/kinds.ts` are untouched and the drift test in `crates/protocol/tests/` stays green
by not being challenged.

**Crates that change by zero lines:** `events`, `protocol`, `providers`, `sandbox`, `vcs`,
`gateway`, `tui`, and `web/src/` in its entirety.

**Crates that change:** `tools` (the `project_root` walk, the appended tool, the catalog), `core`
(the chain and the memory layer, both inside skills' `core::instructions` module — §9.1 — plus
the constants), `server` (one injected home directory, shared with skills), `cli` (passing the
home directory it already reads inside `resolve_state_dir_from`).

**Boundary map:** `scripts/check_boundaries.py` is **unchanged**. No new crate, no new internal
edge (`core` already depends on `tools`; `server` already depends on `core`), no new external
dependency in any row.

### 7.1 Measured, 2026-09-03 (memory-plan.md Task 9)

**Every delta above held. Nothing in this table was falsified.** The measurement baseline is
`b239ca8` — the commit carrying skills Tasks 1–6 and the todo tool, and the last commit before
any of this item's own code — chosen rather than the 2026-09-01 pre-batch base `fbd2923` because
this item's whole diff is post-`b239ca8`, with the single exception of
`crates/tools/src/roots.rs`, which skills Task 2 had already landed *inside* `b239ca8` and which
is therefore skills' line count, not this item's (memory-plan.md Task 1 was satisfied by it
outright and wrote no code).

| Measured | At `b239ca8` | In the tree | This item's delta | Whose the movement is |
|---|---|---|---|---|
| `events::SCHEMA_VERSION` | 4 | 5 | **0** | skills (`UserOrigin::Skill`, `SkillIndexed`, `SkillExpanded` — named in the constant's own doc comment) |
| `protocol::PROTOCOL_VERSION` | 14 | 15 | **0** | skills (`SubmitTurn.skills` plus those events on the wire — named in the constant's own doc comment) |
| `server::DB_SCHEMA_VERSION` | 2 | 2 | **0** | nobody; unmoved since before the batch |
| `JournalEvent::VARIANTS` | 31 | 33 | **0** | skills (+2) |
| `JournalEvent::NAMES` | 31 entries | 33 | **0** | skills (`"skill_indexed"`, `"skill_expanded"`) |
| `SurfaceEvent::VARIANTS` | 5 | 5 | **0** | the one literal this item may assert, and it holds |
| `ShadowOp::VARIANTS` | 2 | 2 | **0** | — |
| `UserOrigin`'s arms | 5 | 6 | **0** | skills (`Skill`; §9.1 ask 3's declined `Memory` variant does not exist) |
| `Request::METHODS` | 21 | 21 | **0** | — |
| `Notification::METHODS` | 3 | 3 | **0** | — |
| `Capability`'s arms | 11 | 11 | **0** | — |
| `ErrorData::VARIANTS` | 15 | 15 | **0** | — |
| `Response::VARIANTS` | 20 | 20 | **0** | — |

**Constraint 13, the zero-lines claim, partitioned by content rather than asserted.**
`git diff b239ca8 --stat -- crates/events crates/protocol crates/tui crates/gateway crates/vcs
web/` is **not** empty — 30 files, 1651 insertions, 95 deletions — and every line of it is a
sibling's. The partition is decisive rather than judgemental: across the 2685-line diff, the
string `memory` does not appear on a single added or removed line, in any case, and neither does
`read_memory`, `PromptLayers`, `MAX_MEMORY`, `load_instructions`, `home_dir` or
`.hephaestus/MEMORY.md`. The only lines matching `instruction` or `home` at all are five of
skills' own (`/home/user/.claude/skills` test fixtures, and `UserOrigin`'s TypeScript union
gaining `"skill"`). **This item's share of those six trees is zero lines.**

`git diff b239ca8 --stat -- scripts/` shows 32 added lines, all of them MCP's two rows
(`ALLOWED["mcp"]`, `EXTERNAL["mcp"]`) with their arguments; no row this item needed was added or
changed, so §7's boundary-map claim holds as stated. `npm --prefix web run check` was **not** run
by the closure task — the gates belong to the batch coordinator — and the `web/` claim is
established the stronger way regardless, by the content partition above: no wire type this item
touches exists.

**Amendments this spec requires** (applied by the plan's closure task, listed here so the cost is
visible with the accounting):

1. **design.md 3.8** — restate the chain as ruled in §2.2. The current cell claims a "pi-style
   precedence chain" the code has never implemented; after this it does, and the exact chain
   belongs in the cell rather than in an adjective.
2. **design.md 3.12** — "Memory: **Deferred** with a written hypothesis stub" becomes the v1
   ruling, pointing here.
3. **design.md 3.3** — `memory` is named in the tool cell, **as an addition to that cell rather
   than a replacement of it, and with no catalog total stated** (revised 2026-09-01 after
   cross-review). [todo.md](todo.md)'s plan amends the same cell first, to text that deliberately
   states no total, and its amendment gives the rule for every plan that reaches the cell, not
   just the next one: whichever lands at all after the first edits the sentence rather than
   replacing it. This spec's plan obeys that; see its Amendment 3. The census test is the only
   place a catalog count belongs.
4. **design.md 2.7** — the parenthetical "(project instructions, skills, memory)" is false about
   two of its three members. Restate: content read **once at session start** (project
   instructions, memory) is a `Preamble` layer and its once-ness is enforced by the one-`Preamble`
   check; content that changes **within** a session (skills, and anything a mid-session event
   injects) enters as append-only user messages. The invariant is unchanged; only the
   enumeration was wrong. **Applied as a two-edit delta, never as a cell replacement** (revised
   2026-09-01 after cross-review): [todo.md](todo.md)'s plan lands first and **appends** its own
   parenthetical to this same cell, which a wholesale replacement would discard — so the closure
   task edits the one wrong sentence and appends one dated note, leaving todo's text intact.
   **[skills.md](skills.md)'s plan raised the same correction to the CLAUDE.md half of it (its
   Amendment 2), independently and from the other side; the maintainer ruled this spec's
   resolution the accepted one, and skills' escalation is a pointer at it.** Two specs finding the
   same defect from opposite directions is the strongest evidence available that it is one.
5. **design.md 4.1** — **already settled by [skills.md](skills.md) §3.1, and this spec records
   the settlement rather than reopening it.** 4.1's `~/.config/hephaestus/` (global) and
   `.hephaestus/` (project) are the directories for **user-authored content**;
   `$HEPH_STATE_DIR` (`~/.hephaestus`) stays daemon **runtime** state. skills implements the
   global half for the first time (its rank 3) and this spec implements the project half for the
   first time (§3.2's `MEMORY.md`), so 4.1 stops being aspirational in the same batch, from two
   directions. The row gains a sentence recording that, and naming which spec activated which
   half. **The appended text is self-dating and states the row's status explicitly** (strengthened
   2026-09-01 after cross-review): `~/.config/hephaestus/` is **live from this batch onward**, and
   a later amendment to this row — [mcp.md](mcp.md)'s in particular, which lands fifth — must be
   written as a delta over that paragraph and must not describe the scope as dormant or as never
   having existed.
6. **core-crate.md §10** — the prompt has four layers, and the instructions layer is a chain.
7. **core-crate.md §13 Q5** — upheld and extended to memory, with hermes' frozen-snapshot as new
   corpus provenance for the same answer.
8. **CLAUDE.md** — the crate table's `tools` row gains `memory`; the cache-prefix bullet carries
   the same stale enumeration as design.md 2.7 and gets the same correction.
9. **AGENTS.md** — **nothing.** Its hard rule reads "nothing may mutate the system prompt or
   rewrite history after session start," which this design obeys exactly. Checked and recorded so
   the absence is a result rather than an omission.
10. **docs/experiments/README.md** — the Memory row's stub becomes §0.1's hypothesis, and gains a
    result block.
11. **[tools-crate.md](tools-crate.md) §2.1 and §8** — added 2026-09-01 after cross-review; it was
    missing from this list, and from the plan's closure-task file list, even though §4.1 appends an
    entry to `catalog()` and §2.1 is the section that rules what `catalog()` is. Two short edits:
    §2.1 records the appended tool beside todo's entry (and that it takes **no path parameter**,
    §4.6 — the one thing about it a §2.1 reader would not predict), and §8's heading stops naming
    a total, gaining a short `memory` subsection that points here rather than restating §4. **A
    delta in both directions**: todo's amendment to §2.1 lands before it and mcp's lands after it,
    and no writer restates the list's length or rewrites a predecessor's sentence.

---

## 8. Open questions

**Tally at the closure task, 2026-09-03 (memory-plan.md Task 10): fourteen open, zero closed —
which is the pre-registered outcome, not a shortfall.** The plan closes none of them by
construction, and four of them (Q1, Q5, Q7, Q9) it names as questions a task might be tempted to
answer in passing and must not; none was. Two are singled out because they *cannot* be closed by
an implementation at all — **Q5** (`MAX_INSTRUCTION_DEPTH`'s provenance: the measurement is a
depth distribution over real repositories, and the constant ships flagged
`PROVENANCE: NONE` as required) and **Q8** (whether consolidation ever happens: only ordinary use
answers it) — and **saying so is the answer**, on diffs.md §10 Q5's precedent. Two more are now
*live* rather than hypothetical, which is a change in their standing but not in their status:
**Q9** (secret redaction) and **Q13** (a subagent writing the project's memory) both became
reachable the moment the tool shipped. **Q11** gained a small piece of evidence in its favour:
`Instructions::sources` exists and is populated, so an `InstructionsLoaded` event would have
something to carry — and it still costs a `SCHEMA_VERSION` bump, so it stays open.

**Q1 — A global memory file.** §3.3 declines it, and the decline is the largest thing this design
gives up. **Revisit trigger:** the first time the maintainer wants a preference stated in one
project to hold in another. The shape it would take is not the same file in a shared directory —
it is a separate `$HEPH_STATE_DIR/MEMORY.md`, read-only to the agent and written only by the
human, which sidesteps §3.3's whole argument by making the global layer human-authored like the
global instruction file. Worth trying before anything with a lock in it.

**Q2 — The lost update between two daemons in one repository.** §3.4 accepts it. **Trigger:** the
first observed lost entry. The fix is a lock file, and it protects against one of the two writers.

**Q3 — `@path` imports in instruction files.** claude-code's mechanism, deferred in §2.3. A
recursive resolver needs cycle detection, a containment rule, and its own budget — a feature, not
a syntax.

**Q4 — Byte-identical sibling collapse.** deepseek-harness collapses duplicate instruction files
so the same text is shown once. §2.5 de-duplicates by path only. The gap is a symlinked or copied
`AGENTS.md` appearing twice.

**Q5 — `MAX_INSTRUCTION_DEPTH` has no provenance.** The measurement is the depth distribution of
the maintainer's own repositories. Until then it is an invented bound flagged as such and may not
be cited as validated. Same standing as diffs.md §10 Q5's two constants.

**Q6 — Total-cap truncation drops the most specific files.** §2.6 takes files outermost-first, so
a chain that busts the total cap loses `cwd`'s own `AGENTS.md` — the one the user most likely just
wrote. Open: whether the total cap should be applied innermost-first while the *rendering* stays
outermost-first, which is correct and is two orderings in one function.

**Q7 — Mid-session re-injection, for instructions and memory alike.** core-crate.md §13 Q5's
question, now doubled. pi and dsh both re-inject on change as user messages, and dsh even re-arms
when compaction shadows the injection. Open, and the interesting sub-question is what "changed"
means for a five-file chain.

**Q8 — Who consolidates memory, and when.** claude-code reminds the agent near the cap; codex
spawns a local-write-only consolidation sub-agent against a git history of its memory directory;
openclaw "dreams" offline into a reviewable diary. This spec does none of it — over-cap is a
failure with an instruction to consolidate, and the consolidating is the model's own work in the
ordinary loop. Open: whether that ever actually happens, which is a question only use answers.

**Q9 — Secret redaction.** codex redacts secrets when writing memories (`reports/codex.md`). This
design does not. An agent that writes an API key into `MEMORY.md` has put it in every future
prompt, and — because `.hephaestus/` is not gitignored by anything this spec creates — possibly
into a commit. Open, and the cheap partial answers are a `.hephaestus/.gitignore` written on
first use and a prompt-snippet instruction never to record credentials. Neither is a redactor.

**Q10 — Symlinked instruction files.** `FsOperations::read_file` follows symlinks, so an
`AGENTS.md` symlinked to `~/.ssh/config` puts its contents in the prompt. True today for `cwd`;
the chain widens it to N directories. deepagents follows symlinks only when the target stays
inside the project root (`reports/deepagents.md`). Bounded here by `MAX_INSTRUCTION_FILE_BYTES`
and made visible by the separator line naming the path — mitigations, not a fix.

**Q11 — An `InstructionsLoaded` journal event.** claude-code fires a hook on load. §2.4 puts the
provenance in the assembled text instead, which is free and is in the log via the `Preamble`. Open:
whether a structured event is worth a `SCHEMA_VERSION` bump the day something wants to *query*
which files fed a session, rather than read them out of the prompt.

**Q12 — A global interop instruction root.** opencode reads `~/.claude/CLAUDE.md` as a global
root alongside its own (`reports/opencode.md`), and [skills.md](skills.md) §3.1 takes the
equivalent step for skill *directories* (ranks 4 and 5, `~/.claude/skills/` and
`~/.agents/skills/`). §2.3 declines the instruction equivalent because it silently turns a user's
Claude Code global instructions into Hephaestus's. Open, and the asymmetry with skills is the
interesting part: skills' interop roots are opt-in by having put a skill there, and a global
`CLAUDE.md` is opt-in by nothing.

**Q13 — May a subagent write the project's memory?** §9.6 says yes in v1, by construction. A
child's note lands in the shared file unreviewed and invisible to the parent until the next
session. **Trigger:** the first time a child writes something the parent would have rejected. The
fix is a per-session tool filter, which neither this spec nor subagents.md has.

**Q14 — Does the REPL need a way to exercise this?** cli-crate.md §4.1 rules the REPL's job is
conformance, and this subsystem adds no protocol surface at all — so there is nothing for a
conformance client to conform to. The first thing that changes that answer is §6.3's `memory/*`
pair.

---

## 9. Interactions with the concurrent siblings

Written explicitly because these four specs are being drafted at the same time and each can
silently invalidate another. **Shared files are edited only by a closure task, never mid-plan.**

### 9.1 Skills — the closest sibling, and the three asks answered

[skills.md](skills.md) §11.1 states three asks of this spec, each of which it says memory "*may
accept or contest through the closure task*". All three are answered here. The coordinator's
endorsed order ([compaction.md](compaction.md) §8.7) lands skills **before** memory, so in the
expected case the machinery below already exists and this spec consumes it rather than creating
it.

**Ask 1 — adopt `instructions::RootChain` rather than resolving a second, differently-ordered
set of directories. → ACCEPTED, with one carve-out.**

skills' Ruling S2 makes `hephaestus_core::instructions` the shared `FsOperations`-taking reader
family. This spec adopts it wholesale: the chain of §2, its capped read, and §5's memory read all
live in `core::instructions`, not in a second module, and this spec's `read_text` **is** skills'
`read_text(fs, path, cap) -> ReadOutcome` rather than a private capped read of its own. The
global root is skills' rank 3, `~/.config/hephaestus/` (§2.3 yields on `$HEPH_STATE_DIR`), and
the home directory is injected as `Option<&Path>` exactly as `resolve_for_cwd(fs, cwd, home, leaf)`
takes it — **one injected home field on `Server`, added by whichever spec lands first, not two.**

> **The one carve-out: `project_root(fs, cwd)` — the `.git` ancestor walk — must live in
> `crates/tools/src/roots.rs`, not in `core::instructions`.** The `memory` **tool** needs it
> (§4.6: the tool derives its target from `ctx.cwd` and takes no path), and `tools` may not depend
> on `core`. `tools` is the only crate both `core::instructions` and `tools::tools::memory` can
> reach. `core::instructions` calls it; nothing duplicates it. This is a one-function exception to
> S2, argued rather than taken.

**And one genuine disagreement, raised rather than absorbed — now ruled.** skills' rank 0 was
`<cwd>/.hephaestus/skills/`; this spec's memory file is `<project root>/.hephaestus/MEMORY.md`.
Those were the **same directory name resolved by two different rules**, which is exactly the
user-visible inconsistency S2 exists to prevent: in a monorepo, a session started in
`crates/vcs/` would have looked for skills in `crates/vcs/.hephaestus/` and memory in
`<repo>/.hephaestus/`.

The argument this spec made for its side: §2.3's merge-vs-shadow argument does not rescue skills
here — skills shadows, so a *walk* really would be start-dependent — but `project_root` is **not a
walk in that sense**: it is a function of the repository, returning the same directory from every
cwd inside it. It removes start-dependence rather than adding it, which is the opposite of what
skills.md §3.1's "why no walk to the worktree root" paragraph is defending against.

> **RULED 2026-09-01 (revised after cross-review): the project root wins, for both subsystems.**
> This spec's recommendation was accepted. [skills.md](skills.md) is being revised so its rank-0
> root resolves through `tools::roots::project_root` — the same function, called from the same
> place — and this spec's `<project root>/.hephaestus/MEMORY.md` is **unchanged**. `.hephaestus/`
> therefore names **one directory, resolved one way**, for both subsystems, in a monorepo and out
> of it. The alternative that was on the table — memory moving to `<cwd>/.hephaestus/MEMORY.md`,
> losing §3.2's "one project, one memory" property — is closed and is not to be re-proposed.
> **The item is settled, not deferred: the closure task records the ruling and neither re-opens
> nor re-argues it.**

**Verified at the closure task, 2026-09-03 (memory-plan.md Task 10).** The ruling is *landed*, not
merely recorded: `tools::roots::project_root` exists (`crates/tools/src/roots.rs`, written by
skills-plan.md Task 2, which satisfied this plan's Task 1 outright), `core::instructions`'s
`resolve_for_cwd` calls it rather than duplicating the walk
(`crates/core/src/instructions.rs:152`), and skills' project-scoped roots hang off the same
function with a test that says so by name
(`crates/core/src/skills/discover.rs::project_roots_hang_off_project_root_not_raw_cwd`).
`.hephaestus/` therefore names one directory, resolved one way, from exactly one implementation.
**Closed.**

**Ask 2 — adopt skills' §4.4 first-turn slot ordering, with memory injections before the
catalog. → DECLINED, in a way that costs skills nothing and simplifies its table.**

Memory injects **no `UserMessage` at all** (§5.2: it is a `Preamble` layer). Slots `0..M` in
skills' §4.4 table are therefore empty forever, `M` is 0, and the `AppendError::KeyOccupied`
hazard skills names does not exist. **Skills may delete the reserved row.** Its assumption that
memory would inject was reasonable — design.md 2.7's enumeration says so, and §5.1 explains why
that sentence cannot be read as a ruling.

skills.md §4.2's own argument is the reason the two specs land in different places, and it is
worth quoting because it reads at first like a contradiction and is not: skills refuses the
`Preamble` because a catalog there "*would be frozen at session creation, which is strictly
earlier than §4.5's frozen-at-first-turn ruling, for identical cache behaviour*", and because
`PreambleUnshadowable` means "*anything in the Preamble is permanently unremovable*", which
forecloses a future compaction pass. **Both properties are what memory wants.** Frozen at session
creation is the ruling (§5.3, hermes' frozen snapshot). Permanently unremovable is the feature
(§5.5: memory survives compaction). skills' two arguments against are this spec's two arguments
for, on the same mechanism — which is the clearest evidence available that the two subsystems
genuinely belong in different places rather than one of them being misfiled.

**Ask 3 — `UserOrigin` gains `Memory` in memory's own `SCHEMA_VERSION` bump. → DECLINED.**
There is no memory `SCHEMA_VERSION` bump (§7) and no memory `UserMessage` to carry an origin.
skills should not add the variant speculatively, and its §11.1 already says it will not.

**One coordination point neither spec's asks cover:** the `Preamble` has one owner and it is
`assemble_system_prompt`. This spec adds a `PromptLayers` struct (§5.2) so that a further layer is
a named field rather than a fourth positional `Option<&str>` — relevant to skills only in that
skills adds no layer, which is now a decision recorded in both documents rather than an absence in
each.

**And one thing skills is the right home for:** conditional injection. §2.3 refuses claude-code's
`paths:`-frontmatter rules and jcode's embedding-triggered injection for *instructions*, because
both make the prompt depend on what the agent has done. Skills' whole mechanism is progressive
disclosure via user messages (design.md 3.11), which is where that belongs.

### 9.2 Compaction

**Memory survives compaction, trivially and structurally** (§5.5) — it is in the `Preamble`, which
cannot be shadowed. Three live points with [compaction.md](compaction.md), which landed after this
section was first written.

**1. `CompactionHooks::before` — the seam is declined in v1, and the decline costs compaction
nothing.** compaction.md §8.2 installs a `before` hook for openclaw's pre-compaction "*memory
flush*" and says "*memory.md owns what a flush writes and where*". Answered:

> **Memory does not consume `CompactionHooks::before` in v1.** A flush is an *automatic* write —
> the harness deciding, on a threshold, to make the model save notes. openclaw implements it by
> injecting a **synthetic turn** just before auto-compaction (`reports/openclaw.md`), which is a
> prompt, a budget, and a turn the user did not ask for. That is consolidation machinery, and the
> maintainer's ruling excluded it by name. In v1 the only writer of `MEMORY.md` is the model
> calling the `memory` tool because it decided to.
>
> **Revisit trigger:** the first time a maintainer loses something to compaction that they wanted
> remembered. The seam being already installed is exactly why this is cheap to change later, and
> naming it now was the right call — this spec simply is not its first consumer.

Consequently **compaction.md §8.7's Note 1 was wrong about one of its three names**: "*todo and
skills and memory all consume `CompactionHooks`*" holds for todo and skills and not for memory.
Raised, not patched — compaction.md is not this spec's file.

> **Verified fixed at the closure task, 2026-09-03 (memory-plan.md Task 10).** compaction lands
> first, so by the time this was checked the note already read "*todo and skills — **and only
> those two** — consume `CompactionHooks`*", with memory named as the reason the `before` half is
> not shipped at all (`docs/design/compaction.md:1349-1356`). Nothing was outstanding and nothing
> was rewritten from this spec: the landing order held, and the verification is the result.

**2. The `Preamble` sentence in compaction.md §8.3, read carefully, is not a prohibition on this
spec.** §8.3 says of skills that "*putting skills there would break cache-prefix stability
outright (`AppendError::PreambleUnshadowable`)*". A careless reading makes memory-in-the-`Preamble`
a violation. It is not, and the difference is *when*:

> Content assembled **at session creation** and authored into the one `Preamble` **is** the cache
> prefix; it cannot break it. Content injected **after** session creation cannot go in the
> `Preamble` at all — it would need a second one, which `AppendError::PreambleAlreadyPresent`
> refuses. Skills are the second kind (skills.md §4.4 injects at the first step). Memory is the
> first kind. `PreambleUnshadowable` is what makes skills' case impossible and what makes memory's
> case *desirable*, on the same mechanism.

**3. The constraint running the other way, and it matters more than the other two.** compaction.md
§2.4 computes `body_budget = window − preamble_tokens − reserve` and fires on *body* fullness, so
**every byte of `MEMORY.md` shrinks the compactable budget directly and permanently**, for the
session's whole life. That makes `MAX_MEMORY_BYTES` (§4.5) a compaction-facing number rather than
a memory-facing one, and compaction.md's own worked example — "*a session with a 40 k-token
preamble in a 200 k window has 160 k of body budget*" — is the argument for keeping it small.

> **If compaction.md wants a ceiling on unreclaimable `Preamble` bytes, that ceiling wins over
> §4.5's 25 000.** Named here so it is negotiated at the closure task rather than discovered when
> someone's memory file eats their context window.

**One handover.** dsh **re-arms** an injected instruction when compaction shadows it
(`reports/deepseek-harness.md`) — irrelevant to memory, which is never injected, and directly
relevant to the choice compaction.md §8.3 hands to skills.

### 9.3 Todo

- **The last-position collision.** Both this spec and the todo experiment want to be the tool
  after `glob`. design.md 3.3's amendment (§7 item 3) must name whichever lands first and leave
  room, and **must state no total and no ordinal**; `tools::catalog()`'s order is part of the
  cache prefix, so tools are **appended**, never inserted, and the two specs must not both claim
  the same position.
- **The read-back asymmetry** (§4.2) is the thing to cross-read: todo state is log-derived and a
  `ToolContext` cannot read the log; memory state is file-derived and a `ToolContext` can read the
  filesystem. If the todo spec solves its read-back problem by adding a field to `ToolContext`,
  that changes this spec's §4.2 argument from "no field is added" to "a field was added for
  another reason and we could have used it" — which is a fine outcome, but it should be a noticed
  one.

> **Both points are now answered by [todo.md](todo.md), which read this section before it was
> written.** (a) Its §1.4 concedes the ordinal explicitly — "*the position is 'last', not
> 'seventh'*" — so design.md 3.3's amendment must be written to survive either landing order, and
> §7 item 3's replacement text is phrased that way. (b) Its §1.2 confirms the read-back asymmetry
> independently and rules out extending `ToolContext` ("*a change to the seam every tool sees, for
> one tool*"), so **§4.2's "no field is added to `ToolContext`" argument stands unchanged** — which
> is exactly the thing this section asked to be told. Nothing is outstanding between the two specs
> except the catalog ordinal, and that is the closure task's to sequence.
>
> One further difference worth recording, since the two tools look alike from a distance: todo
> pays `SCHEMA_VERSION` +1 and `PROTOCOL_VERSION` +1 (todo.md §7) and memory pays neither (§7).
> The whole of that gap is that todo's state must be in the log to survive a turn and memory's is
> a file — the same asymmetry, showing up a second time, in the version accounting.

### 9.4 Diffs (shipped)

No interaction, and one negative result worth recording: `vcs` knows how to find a repository
root and this spec does not use it (§2.3), because `core` cannot reach `vcs`. Two root-finders
now exist in the workspace with different mechanisms — `git rev-parse --show-toplevel` in `vcs`,
a `.git` `stat` walk in `tools`. They agree in every ordinary case and disagree in the ones
diffs.md §10 Q4 already lists (linked worktrees, `core.bare`). Named so the duplication is a
recorded consequence of the boundary map rather than an accident.

### 9.5 MCP

One live point. [mcp.md](mcp.md) §10 proposes adding `mcp: &'a dyn McpOperations` to
`ToolContext` — the first field addition to that struct in the workspace's history, and precisely
the scenario §9.3 asked to be told about. It does **not** weaken §4.2's argument: memory needs no
field regardless of whether one exists for another reason, and its target still comes from
`ctx.cwd` alone (§4.6). It does change the *rhetoric* — "no field is added to `ToolContext`"
becomes "no field is added **for memory**".

> **That edit is made, unconditionally, and it is already in §4.2** (revised 2026-09-01 after
> cross-review). It previously sat behind an "if MCP lands first" condition that **can never
> fire**: the endorsed order lands MCP **fifth**, after this item, and mcp's plan amends no
> section of this document. Leaving the conditional in place would have left a sentence that reads
> as a claim about the struct standing forever, with the thing that was supposed to fix it
> unreachable. §4.2 now scopes the claim to memory in its own words and names
> `mcp: &dyn McpOperations` as the field MCP adds.

mcp.md's own note that "*skills and memory touch the Preamble's neighbourhood … but not the tool
roster*" is **half wrong about this spec and worth correcting there**: memory appends a tool to
`tools::catalog()` (§4.1), so it does touch the roster. **The correction mcp.md needs is a
relative one** (revised 2026-09-01 after cross-review): its roster arithmetic (`mcp_search`,
`mcp_call`) must count **the built-in roster as it stands when MCP lands — eight under the
endorsed order**, being v1's six plus todo's entry and memory's, not the six mcp.md assumes and
not the seven an earlier draft of this paragraph said. Stated relatively on purpose: a literal
here goes stale the moment the landing order changes. Raised, not patched — mcp.md is not this
spec's file, and mcp's own plan is being corrected against the same arithmetic.

### 9.6 Subagents

[subagents.md](subagents.md) §4.3 records "skills, memory, todo — **not inherited: they do not
exist**", and says whoever lands one must answer the question in their own spec. Answered:

> **A child session inherits memory by construction, not by a decision.** subagents.md §4.3
> inherits `cwd` verbatim from the parent's `SessionConfig`, and memory is a pure function of
> `cwd` (§3.2's project-root resolution). A child created in the parent's `cwd` therefore reads
> the same `MEMORY.md` and the same instruction chain, through the same `session/create` path,
> with no inheritance mechanism at all. The same is true of the `memory` tool: the child builds
> its `Agent` from the same catalog.

**The consequence that is a decision, and is deferred:** a child can therefore *write* the
project's memory, and its note lands in the shared file with no parent review and no way for the
parent to see it before the next session. v1 accepts this — a gate would need a per-session tool
filter, which neither spec has — and §8 Q13 records it with a trigger.

---

## 10. Worked example

`~/proj` is a git repository. `~/proj/AGENTS.md` exists; `~/.config/hephaestus/AGENTS.md` exists; the
session's cwd is `~/proj/crates/vcs`, which has its own `AGENTS.md`. A previous session left one
memory note.

**Session creation** — `finish_create_session` walks:

```
project root:  ~/proj                        (nearest ancestor with .git)
directories:   ~/.config/hephaestus          -> AGENTS.md      (1,204 bytes)
               ~/proj                        -> AGENTS.md      (3,880 bytes)
               ~/proj/crates                 -> (none)
               ~/proj/crates/vcs             -> AGENTS.md        (612 bytes)
memory:        ~/proj/.hephaestus/MEMORY.md                      (318 bytes)
```

and assembles one `Preamble`:

```
You are Hephaestus, an autonomous coding agent …            <- identity

The project instructions below come from 3 files, outermost first. …

--- instructions: /Users/u/.config/hephaestus/AGENTS.md ---
…
--- instructions: /Users/u/proj/AGENTS.md ---
…
--- instructions: /Users/u/proj/crates/vcs/AGENTS.md ---
…

Notes you saved in earlier sessions. Update them with the `memory` tool; changes take
effect in your next session.

--- memory: /Users/u/proj/.hephaestus/MEMORY.md ---
## Build
- The e2e suite needs `npm --prefix web run build` first.

# Tools                                                      <- tool section, 7 snippets
…
```

**Mid-session**, the model calls the tool:

```
 …  Surface(AssistantMessage { calls: [memory] })
 …  Journal(ToolCallDispatched { call: "c1", name: "memory", … })
 …  Surface(ToolResult { call: "c1", content: [text(
        "Added 1 entry under \"Build\". Memory is now 2 entries, 401 bytes, at
         /Users/u/proj/.hephaestus/MEMORY.md. It will be in your context from your
         next session."
     )] })
```

`~/proj/.hephaestus/MEMORY.md` on disk now has two entries. **The projected `ModelContext` for
this session still shows one** — the `Preamble` is frozen, and the log has no second one to
append. The *next* `session/create` in this project reads the file again and shows both.

Nothing was appended to the log except the ordinary `ToolCallDispatched`/`ToolResult` pair every
tool produces. No constant moved.

---

## 11. Testing

Three layers, mirroring the discipline tui-crate.md §9 set and diffs.md §8 continued.

**Layer 1 — `tools` and `core`, against real temporary directory trees.** The root walk and the
chain are filesystem behaviour, so the tests build real four-deep fixtures in `TempDir`s and run
against `LocalFsOperations`, exactly as `crates/core/src/prompt.rs`'s existing tests already do
(it builds a local `TempDir` and uses the real seam rather than a fake, and the comment there
explains why). Coverage: order; per-directory name preference including `AGENTS.override.md`; a
directory with no file at all is skipped without a gap; the `.git` stop; a `.git` *file* (linked
worktree) stops the walk exactly as a `.git` directory does; no `.git` anywhere yields today's
single-directory behaviour **byte-for-byte** (an equality assertion against the old function's
output, not a shape check); de-duplication when the global root is an ancestor of `cwd`;
per-file and total truncation at line boundaries with the notice present; depth cap; a `None`
home directory omits the global layer cleanly.

**Layer 1b — the `memory` tool.** Every row of §4.5's failure table has a named test. Plus: `add`
creates `.hephaestus/` and the file; `replace` on a two-match anchor fails and **leaves the file
byte-identical** (read it, call, read it again); a non-UTF-8 file fails and is not rewritten;
`add` at the entry cap fails with the consolidate message; the tool has no `path` parameter
(asserted against `input_schema`, so a future edit that adds one fails a test rather than a
review).

**Layer 2 — `server`, end to end.** A real `Server` over real pipes in a real directory tree: a
scripted turn whose provider issues a `memory` call; assert the file on disk changed; assert
`log/context` for that session is **unchanged** by it (the §5.3 frozen-snapshot claim as a
passing test); then `session/create` again in the same cwd and assert the new `Preamble` contains
the note. Plus a session in a non-git temp directory producing exactly today's prompt.

**Layer 3 — none, deliberately.** There is no protocol surface and no client affordance (§6), so
there is nothing for Playwright to click. Recorded as a *result* — the absence of a layer-3 suite
here is the §6 ruling being true — rather than as a gap.

**Assertions that are not tests of this subsystem but must not be dropped**, re-asserted in the
closure task — **every one of them as a delta of zero against a baseline the plan captures before
Task 1, never as a literal** (rewritten 2026-09-01 after cross-review; this list previously spelled
out absolutes, which is the exact discipline §7 spends four paragraphs establishing, failing on
contact with its own siblings): `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION` and
`server::DB_SCHEMA_VERSION` **unchanged from the captured values**; `JournalEvent::VARIANTS`,
`Request::METHODS.len()`, `Capability`'s arm count and `ErrorData::VARIANTS` likewise unchanged.
Three siblings land before this one and two of them move some of these numbers, so any literal
written here is stale before the plan starts. **The one exception is `SurfaceEvent::VARIANTS == 5`,
which stays a literal on purpose** — with `surface_set_is_closed` — because it is a standing
project invariant (CLAUDE.md) rather than a version constant, and no sibling proposes to move it.
§0.1's whole prediction is a census assertion, so the census is the measurement.
