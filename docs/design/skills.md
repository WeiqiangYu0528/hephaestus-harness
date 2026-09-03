# Skills — Design Spec

The capability [design.md](../design.md) 3.11 committed to in one line — *"Read Claude-compatible
`SKILL.md` directories, progressive disclosure, name-only listing in context"* — and which
[docs/experiments/README.md](../experiments/README.md) has carried as an **unresulted** row ever
since, grouped with subagents, MCP, memory, the todo tool, Linux sandboxing and shadow-summary
compaction as deferred and hypothesis-gated. This is that row's spec.

Parent decision records: **[design.md](../design.md)** — 2.7 (the frozen prompt and the
append-only rule, *"the single most convergent finding across all 10 reports"*), 3.8 (project
instructions), 3.9 (the interop stance that makes reading `.claude/skills/` a goal rather than an
accident), 3.11 (skills), 4.1 (the config precedence chain), 1.7 (every capability beyond the v1
cut-line is an experiment). Binding hard rules: **[CLAUDE.md](../../CLAUDE.md)**,
**[AGENTS.md](../../AGENTS.md)**.

Sibling specs, all merged and shipped: [events-crate.md](events-crate.md) (§3 the closed surface,
§4 journal events, §8.2 the schema version), [core-crate.md](core-crate.md) (§10 the frozen
prompt, §13 Q5 the deliberate no-re-injection ruling this spec leans on twice),
[server-crate.md](server-crate.md) (§5 the protocol, §6.4 the reader/writer split, §6.4.4 the
validation table), [tools-crate.md](tools-crate.md) (§5 the operations seam),
[protocol-amendments-gui.md](protocol-amendments-gui.md) (§5 the capability audit, §6 the version
accounting), [web-client.md](web-client.md) (§9 the parity table, §10.4 the method partition),
[tui-crate.md](tui-crate.md) (§5.3 the slash-command grammar), [gui.md](gui.md) (§7.5 what was
deliberately not added). Form and closest structural precedent: **[diffs.md](diffs.md)** — a
subsystem that landed inside the closed surface by recording a new kind of thing in the log
without inventing a sixth surface variant, and whose §7 version accounting this document copies
wholesale.

Evidence base, cited by file and section throughout: **`reports/`** — the ten harness
deep-research reports one directory above this repo — read directly where a report summarises
rather than quotes.

Status: agreed design, pre-implementation. Decided 2026-09-01, after a maintainer grilling whose
two binding rulings are recorded verbatim in §0.2.

---

## 0. What this document decides, and what it does not

design.md 3.11 ruled the **stance** (read Claude-compatible directories; do not put bodies in the
prompt). It did not rule any of the following, and every one has to be ruled before a line is
written:

| Question | Ruled in |
|---|---|
| Which layer reads the files, given `core` has no `std::fs` | §1 |
| The file format, and what a malformed skill does | §2 |
| Discovery roots, their precedence, and the interop dirs | §3 |
| Where the catalog enters context, and what it costs the cache | §4 |
| Whether the catalog is re-injected when the directory changes mid-session | §4.5 |
| How a body is delivered — and the purity exception that buys it | §5 |
| Arguments: substitution, and what is deliberately not supported | §6 |
| The wire: `skill/list`, and why there is no `skill/invoke` | §7 |
| Replay fidelity when `SKILL.md` mutates on disk | §8 |
| `SCHEMA_VERSION` / `PROTOCOL_VERSION` / `DB_SCHEMA_VERSION` impact | §9 |
| What the TUI, the web client and the REPL each get | §10 |

**What it does not decide.** Model-autonomous triggering (§5.4 — v1.1, measured separately, with
its own hypothesis). Skill *authoring* or *management* from inside the harness (hermes's
`skill_manage`, jcode's curator: `reports/hermes-agent.md`, `reports/jcode.md` — a write path with
a different risk profile). Bundled `references/`/`scripts/`/`assets/` sub-resources (§2.4,
deferred with a named trigger). Embedding-similarity triggering (jcode's, `reports/jcode.md` §skills
— it needs an embedding model this harness does not have). Remote skill registries (opencode's
`index.json`, `reports/opencode.md`). Per-skill tool restrictions (`disallowed-tools`) — §2.3
rules the frontmatter key **ignored**, not honoured, and says why refusing is safer than
half-honouring.

### 0.1 The hypothesis, and what would falsify it

design.md 1.7 makes every capability beyond the v1 cut-line an experiment with a written
hypothesis. The experiments README's Skills row currently carries a *claim* — *"Claude-compatible
SKILL.md with name-only listing adds capability at near-zero context cost"* — and **no
hypothesis, no measurement plan and no result block**. This section supplies the first two; the
plan's closure task supplies the third.

> **Hypothesis.** The whole skills subsystem costs **one** new protocol method (`skill/list`),
> **one** new capability (`Capability::Skills`), **one** new field on an existing method
> (`turn/submit.skills`), **one** new `UserOrigin` variant, **two** new `JournalEvent` variants,
> **zero** new surface variants, **zero** new notifications, **zero** new tools, **zero** new
> crates, **zero** new external Rust dependencies, **zero** changes to `DB_SCHEMA_VERSION`, and
> **zero** lines changed in `providers`, `sandbox`, `vcs` or `gateway`. The append-only
> user-message rule design.md 2.7 already states absorbs a whole capability surface, and the
> `FsOperations` seam already carries the one filesystem access it needs.
>
> **Measurement.** (1) Every count above is pre-registered and checkable by `git diff --stat` and
> by the census constants, **stated as deltas against whatever the tree holds when this lands, not
> as absolutes** (revised after cross-review, 2026-09-01 — five siblings land around this one and
> three of them move these same constants): `SurfaceEvent::VARIANTS` is **unchanged** (5 today,
> *derived*), `JournalEvent::VARIANTS` goes current → **current+2**, `Request::METHODS` goes
> current → **current+1**, `Capability`'s arm count goes current → **current+1**. Any excess is a
> recorded gap, written up *before* it is implemented, the way tui-crate.md §12 records Q5/Q6 and
> the way diffs.md's own falsified `crates/tui/` prediction was recorded rather than smoothed
> over. (2) **The cache measurement, which is the actual claim.** design.md 2.7 makes cache-prefix
> stability an invariant with instrumented break *reasons*; the claim "near-zero context cost" is
> only true if the catalog lands inside the cached prefix. The measurement is a two-turn session
> with a non-empty catalog whose second turn reports a cache **hit** covering the catalog message,
> observed through the existing `CacheObservation`/`PrefixWitness` machinery (`crates/core`), not
> asserted. (3) The honesty states of §2.5 are proven, not asserted: a `SKILL.md` with no
> frontmatter, one whose `name` disagrees with its directory, and one shadowed by a
> higher-precedence root are each a passing test that produces a *listed reason*, not a silent
> omission. (4) A Playwright end-to-end flow against a real daemon in a real directory tree,
> invoking a real skill from the web composer and asserting the expanded body reaches the model.
>
> **Known before starting.** `SCHEMA_VERSION` must bump by **exactly one** (current → current+1;
> it is 3 in the tree this spec was written against and todo, landing first, is expected to have
> already taken it to 4 — *derived*, read the constant, never write the literal), which makes every existing local
> session unresumable — the same cost diffs.md §7 paid and protocol-amendments-gui.md §6 already
> corrected the wording for. The catalog is *frozen* at the session's first turn (§4.5), so a
> skill authored mid-session is invocable but invisible to the model until the next session; that
> is a deliberate, recorded limitation, not an oversight. And a skill body is **repository-
> controlled text that reaches the model with the user's authority** — §6.3 carries the argument
> for why no `!`bash`` pre-execution and no `@file` inclusion may ever be added.

### 0.2 The two binding rulings this document was handed

Recorded verbatim, because the rest of the document is an elaboration of them and a reader should
be able to tell which parts were decided elsewhere:

> **Ruling M1 — delivery.** *Host-side expansion — on invoke, the daemon reads the skill file and
> appends the body as an append-only `UserMessage` (the dsh/hermes pattern). This is a second
> narrow exception to `Server::handle` purity; the precedent is `RediscoveringNoProviders`
> (`crates/server/src/dispatch.rs`) — study how that exception was scoped, documented and
> test-guarded, and scope yours the same way.*
>
> **Ruling M2 — invocation in v1.** *Explicit `/name` from the user (TUI + web + REPL parity),
> plus an always-resident catalog (names and descriptions) so the model can **ask** for one
> through the same mechanism. Model-autonomous triggering is v1.1, measured separately.*

M1 overrides what the corpus majority does. Four of the ten harnesses (codex, openclaw, opencode,
pi) put only names and descriptions in the prompt and let the model fetch a body by issuing an
ordinary `read` — cheaper against the purity invariant, but costing a model round-trip per
invocation and, more importantly, **giving the model the choice of whether to load a skill the
user explicitly asked for**. The three that expand host-side (dsh, hermes, jcode) all did so for
the same stated reason Hephaestus already holds as an invariant: `reports/hermes-agent.md` records
that skill slash commands are *"injected as user messages, never system-prompt edits"*, quoted
there as the pattern that protects per-conversation caching. M1 puts Hephaestus in that group.
§5.2 pays the invariant cost in full and in public.

---

## 1. Where the code lives

### 1.1 The candidates, against the boundary map

`scripts/check_boundaries.py`'s `ALLOWED`/`EXTERNAL` map is the architecture's enforcement
mechanism (design.md 4.2), so "where does it live" is answered by asking which row it edits.

| Candidate | What it costs | Verdict |
|---|---|---|
| **A new crate (`hephaestus-skills`)** | The `vcs` precedent (diffs.md §1.1): one deliberate `ALLOWED` row for a subsystem that spawns processes and has a real external-dependency question. Skills has neither — it is a directory walk and a text parse, both of which have an existing seam | **No** |
| **`tools`** | Would make skills a *tool*, which is exactly the design this spec rejects (§5.1): the model would choose whether the user's explicit invocation happens. It also grows design.md 3.3's deliberate six-tool catalog to seven for something the model never calls | **No** |
| **`server`** | `server` is the caller — it is where `LocalFsOperations` is already handed to a `core` reader (`crates/server/src/dispatch.rs:1718`). But putting the *parser* there would give the single-writer crate a text-format job, and would make the whole subsystem untestable from `core`'s own test suite | **Caller, not owner** |
| **`core`** | `core` already owns the instruction-file machinery this shares: `crates/core/src/prompt.rs`'s `read_project_instructions(fs: &dyn FsOperations, cwd: &Path)` is *the* precedent — a `core` function that reads files, takes the seam as an argument, and names no `std::fs` | **Yes** |

> **Ruling S1: `crates/core/src/skills/`, a new module in an existing crate. No new crate, no new
> boundary row, no new external dependency.** Every function that touches the filesystem takes
> `&dyn FsOperations`; `server` supplies `LocalFsOperations`, exactly as
> `finish_create_session` already does for project instructions.

**Why this does not violate "`core` has no filesystem access."** It does not, and the invariant is
narrower than its shorthand. CLAUDE.md's Seams section says `FsOperations`/`ExecOperations` are
*"the only place `std::fs` / `std::process::Command` appear"* — a statement about which symbols
may be named, not about which crate may describe a file read. `read_project_instructions` has
lived in `core` since core-crate-plan.md's prompt task and names no `std::fs`; `crates/core`'s own
tests for it construct a real temp directory and hand it `LocalFsOperations`, because the seam is
the thing being tested. `skills/` copies that shape verbatim. `scripts/check_boundaries.py` is the
arbiter and its `EXTERNAL["core"]` row does not move.

### 1.2 The shared seam, named — and why memory has to know about it

**This is the coordination point with the memory spec, and it is named here so both documents can
cite one sentence rather than each inventing a reader.**

> **Ruling S2: the shared seam is `hephaestus_core::instructions` — the `FsOperations`-taking
> instruction-file reader family that `prompt.rs::read_project_instructions` is the first member
> of.** Skills adds root-chain resolution to it (§3); memory, when its spec lands, extends the
> same module rather than opening a second file-reading path in `server`.

Concretely, `skills/` factors out and shares three things memory provably also needs:

| Shared piece | What it does | Why memory needs the same one |
|---|---|---|
| `instructions::Root` + `RootChain` | An ordered, ranked list of project-scoped and user-global *parent* directories, resolved against a cwd, a home directory **and a caller-supplied leaf** (`"skills"` here, `"MEMORY.md"` for memory), with a rank each | Memory has the identical global/project precedence question (design.md 4.1's chain), and two independent answers to it would be a user-visible inconsistency |
| `instructions::read_text(fs, path, cap)` | One capped, lossy-UTF-8, never-panicking read that reports absence as `None` and oversize as a *value* | The honesty doctrine (§2.5) has to be identical or "why isn't my file loading" gets two different answers |
| The first-turn prelude slot ordering (§4.4) | Which injected `UserMessage`s land at which slots, in what order, before the human's own content | Memory injects into the same step, at the same lane, and slot collisions are an `AppendError::KeyOccupied`, i.e. a hard failure |

**The chain resolves parents, and the caller names its leaf** (revised after cross-review,
2026-09-01). The signature is
`RootChain::resolve(cwd: &Path, home: Option<&Path>, leaf: &str) -> Vec<ResolvedRoot>`: the six
ranked *parents* of §3.1 are the chain's own answer, and `leaf` is what each parent is joined
with — `"skills"` for this spec (a directory), `"MEMORY.md"` for memory (a file). Without the
third parameter the seam resolves only skills' own leaf and memory has to reach its file some
other way, which is the second answer to "which file wins" that Ruling S2 exists to prevent. The
memory plan's Task 2 declares and consumes **this exact three-argument signature**; the earlier
two-argument form (`resolve(cwd, home)`) is superseded and is a defect wherever it survives.

§11 (Interactions) states the slot-order ruling this spec proposes and flags it as requiring the
memory spec's assent through the plan's closure task. Nothing here is written into a shared file
except through that task.

### 1.3 Module map

```
crates/core/src/skills/
  mod.rs           the vocabulary: Skill, SkillIndex, SkillSkipped, SkillRoot, Provenance. No IO.
  frontmatter.rs   the hand-rolled `---`-fenced two-key parser, and its documented incompleteness
  discover.rs      the root chain, the read_dir walk over FsOperations, precedence and shadowing
  catalog.rs       deterministic catalog rendering, the budget, the honest omission footer
  expand.rs        $ARGUMENTS substitution, the trailing-block fallback, the body size cap
```

`crates/core/src/instructions.rs` holds §1.2's shared pieces; `prompt.rs::read_project_instructions`
is refactored onto them in the same task, so the sharing is proven by an existing caller rather
than asserted for a future one.

---

## 2. The file format

### 2.1 The corpus, and what all ten agree on

`reports/` §skills across the corpus: nine of ten harnesses that implement skills natively read a
file literally named `SKILL.md` with YAML frontmatter. Eight require `name` and `description`;
codex requires only `description` (`reports/codex.md`); dsh additionally accepts a flat
`<name>.md` beside the directory form (`reports/deepseek-harness.md`). deepagents/dcode and
opencode both **require the frontmatter `name` to equal the directory name**, opencode enforcing
it with a regex; pi deliberately *relaxes* that rule so a directory can be shared across harnesses
(`reports/pi.md`).

> **Ruling S3: directory form only — `<root>/<name>/SKILL.md`. Frontmatter is a `---`-fenced
> block at byte 0. `name` and `description` are both required. `name` must equal the containing
> directory's name, and must match `^[a-z0-9][a-z0-9-]{0,63}$`. Every other frontmatter key is
> read, recorded, and ignored (§2.3). A file that fails any of these is *listed as skipped with a
> reason* (§2.5), never silently dropped and never an error.**

**Why directory-only, rejecting dsh's flat form.** The flat `<name>.md` form has no place to put
the bundled resources §2.4 defers, so adopting it now would mean supporting two layouts and then
deprecating one. It also makes the name-equals-directory check (below) inexpressible, which is the
check that makes invocation unambiguous.

**Why `name` must equal the directory, rejecting pi's relaxation.** pi relaxes it *because* it
points its settings straight at `~/.claude/skills` and `~/.codex/skills` and cannot control what
is in them. Hephaestus reads those directories too (§3), so the same pressure exists — but the
consequence of relaxing differs. Invocation here is by **name typed by a human** (M2), so the name
must be derivable from the path a user can see in their file browser; a skill whose directory is
`code-review/` but whose frontmatter says `name: reviewer` is invocable only as `/reviewer`, which
is a support question waiting to happen. Enforcing equality costs one skipped skill in a
foreign directory and buys an unambiguous rule. The skip is *listed*, with its reason, in
`skill/list` — so the fix is discoverable in the UI rather than in a log file.

**Why the name is slug-restricted.** The name becomes a slash-command verb in three clients and a
`turn/submit` field value. A name containing whitespace, a slash, or a leading dash would need
quoting rules in the TUI parser, the REPL parser and the web composer independently. The regex is
the same shape opencode enforces (`reports/opencode.md`) and it is checked in one place.

### 2.2 The frontmatter parser — hand-rolled, and why

`EXTERNAL["core"]` does not gain `serde_yaml` or any YAML crate. The hypothesis pre-registers zero
new external dependencies, and diffs.md §1.3 already established the discipline that a subsystem
argues for a dependency in the spec or does without one.

> **Ruling S4: a hand-rolled line parser over the `---`-fenced block, reading exactly two scalar
> keys (`name`, `description`) in the form `key: value` on a single line, with optional
> surrounding single or double quotes stripped and no escape processing. Every other line in the
> block — nested maps, sequences, multi-line scalars, anchors, comments — is skipped, and the fact
> that it was skipped is recorded on the `Skill` as `unparsed_keys: Vec<String>` so `skill/list`
> can say so.**

This is deliberately not a YAML parser and the doc comment says so in those words. The honest
consequence is that `description: >` followed by an indented block yields a *missing description*
and therefore a **skipped** skill with reason `MissingDescription` — not a truncated or
mis-parsed one. Failing loudly and visibly on a construct we do not support is the sandbox crate's
doctrine (`Enforcement::Unenforced` is a value, never an `Err`) applied to a text format: the user
sees "this skill was skipped because its description could not be read on one line" in the skill
list, and fixes it in ten seconds.

**The rejected alternative** is accepting a YAML dependency to be permissive. It was rejected
because permissiveness here has a cost the corpus already found: `reports/deepseek-harness.md`
records that dsh's typed invocation policy *"fails closed on a misspelled key"* and treats that as
a feature. A parser that silently half-understands a skill is worse than one that visibly refuses
it, because the failure surfaces as the model behaving oddly rather than as a listed reason.

### 2.3 Frontmatter keys that are read and ignored — including the dangerous one

Claude Code's `SKILL.md` supports `disallowed-tools`, `effort`, `context: fork`, `background`, and
`disable-model-invocation`; openclaw supports `user-invocable` and `command-dispatch`; hermes
supports `platforms` and a `metadata.hermes.config` block (`reports/claude-code.md`,
`reports/openclaw.md`, `reports/hermes-agent.md`).

> **Ruling S5: every one of these is ignored in v1, and `disallowed-tools` is ignored
> *loudly*.** A skill carrying `disallowed-tools` is still listed and still invocable, and both
> `skill/list` and the `JournalEvent::SkillIndexed` record that the key was present and not
> honoured.

Honouring `disallowed-tools` would mean a `SKILL.md` — a file that may have arrived from a
`.claude/skills` directory the user cloned from a template repository — reaching into
`orchestrator.rs`'s policy decision. CLAUDE.md's own sentence is that *"no `tool.execute` is
reachable without a preceding `Policy::decide` returning `Allow`"*; a per-skill tool list is a
second input to that decision arriving from an untrusted file. The permission subsystem is a
separate deferred experiment with its own hypothesis, and this spec does not get to pre-empt it by
smuggling in a restriction mechanism. **Ignoring it silently would be worse than ignoring it
loudly**, because a user who wrote `disallowed-tools: [bash]` believes something is enforced. The
listed "present, not honoured" note is the honesty label.

### 2.4 Bundled resources — deferred, with a trigger

Claude Code's three-tier progressive disclosure loads `references/`, `scripts/` and `assets/` only
as needed, and never puts script *contents* in context (`reports/claude-code.md`). Hephaestus's
`read`/`glob`/`grep` tools already give the model everything it needs to reach a sibling file, and
§5's expanded body includes the skill's own directory path, so a body that says "see
`references/api.md` in this directory" already works with zero new machinery.

> **Ruling S6: no bundled-resource mechanism in v1. The expanded body carries the skill's
> absolute directory path in a trailing provenance line so the model can `read` a sibling file
> through the ordinary, policy-gated tool path. The trigger that reopens this: a measured case
> where a skill's useful body exceeds §2.6's cap because the reference material cannot be split
> out.**

### 2.5 Honesty vocabulary — absence is a value, never an error

Copied wholesale from the doctrine `sandbox` established (`confine` is total; an unsupported
platform is *reported* as `Enforcement::Unenforced`, never an `Err`) and `vcs` inherited
(diffs.md §3.1).

```rust
/// Why a candidate directory did not become a listed skill. Every variant is a value the
/// user can be shown, never an error a caller can route around.
pub enum SkipReason {
    NoFrontmatter,                    // a PRESENT `SKILL.md` with no `---` fence at byte 0
    UnterminatedFrontmatter,          // opening fence, no closing fence
    MissingName,
    MissingDescription,               // includes "present but not a one-line scalar" (§2.2)
    NameMismatch { declared: String }, // frontmatter `name` != directory name
    NameNotSlug { name: String },
    DescriptionTooLong { bytes: usize },
    BodyTooLarge { bytes: usize },
    Unreadable { io_kind: String },   // permissions, a directory where SKILL.md should be, …
    Shadowed { by_root: SkillRoot },  // a higher-precedence root defines this name (§3.2)
    IndexFull { cap: usize },         // the scan was already full when this candidate was
                                      // reached; says nothing about the candidate itself
}
```

**Amendment 11, added 2026-09-02 during implementation, applied 2026-09-03 (skills-plan.md
Task 18): `IndexFull { cap }` is the eleventh variant, and it exists because the tenth was being
made to lie.** `SKILL_COUNT_MAX` (§2.6) had no honest variant of its own, so `discover.rs` was
reusing `Unreadable { io_kind }` with a hand-written message for a candidate whose `SKILL.md` had
been read and validated *just fine* — a claim about an unreadable file that was flatly false, and
exactly the kind of near-miss this whole vocabulary exists to prevent. The reason a lie was
reachable at all is worth recording: `Unreadable` carries a free-form `String`, which makes it the
one variant that can be bent to describe anything, and a free-form field is where an honesty
vocabulary erodes first.

**`IndexFull` is the one variant that says nothing about the candidate itself.** Every other
member of this enum is a verdict on the directory it names — its frontmatter is malformed, its
name disagrees with its directory, its body is too large, a higher-precedence root already owns
its name. `IndexFull` is a verdict on the **scan**: the candidate was valid, the cap was simply
already reached when the walk arrived at it, and a differently-ordered scan would have listed it.
That asymmetry is deliberate and is why the variant carries `cap` — the number is the whole
explanation, and a reader who is shown it can tell instantly that the fix is a bigger cap or fewer
skills, not a repair to the file.

**Amendment 12, same date: an absent `SKILL.md` is not a candidate.** A directory found under a
skills root with no `SKILL.md` inside it *at all* is ignored **silently** — no listed entry and no
`SkillSkipped` entry — in the same spirit as `ScannedRoot`'s "a missing root is not a skip":
`~/.claude/` holding a `settings.json` and a `plugins/` directory is the normal case, not a
malformation to report. Only a **present but malformed** `SKILL.md` (empty, no fence, unterminated
fence, missing key, …) produces `NoFrontmatter` or another `SkipReason`, which is why that
variant's comment above now says *a present `SKILL.md`* rather than just "no `---` fence at byte
0". The directory entry still counts toward `ScannedRoot::entries_seen`, because that cap protects
the **scan** — it bounds how much of a hostile directory the walk will look at — rather than
describing the disposition of each entry.

No function in `crates/core/src/skills/` returns `Result<_, SkipReason>`. `discover` returns a
`SkillIndex { listed: Vec<Skill>, skipped: Vec<SkillSkipped>, roots_scanned: Vec<ScannedRoot> }`
in which absence, unreadability, malformation and shadowing are all *data*. A missing root
directory is not even a skip — it is a `ScannedRoot { exists: false }`, because "you have no
`~/.config/hephaestus/skills`" is the normal case and reporting it as a problem would be noise.

### 2.6 Caps, with provenance

Every constant lives in `crates/core/src/config.rs` beside the existing ones, each with a
`PROVENANCE:` comment and the `include_str!` self-reading test the crate already uses. CLAUDE.md:
*"'Seemed reasonable' is not provenance."*

| Constant | Value | Provenance |
|---|---|---|
| `SKILL_DESCRIPTION_MAX_BYTES` | 1024 | opencode enforces exactly 1024 characters on `description` with a regex (`reports/opencode.md`). Adopted unchanged rather than invented |
| `SKILL_BODY_MAX_BYTES` | 65_536 | Claude Code's guidance is a body under 5,000 words (`reports/claude-code.md`) ≈ 32 KiB at typical English density; doubled, because the cap here is a refusal threshold rather than a style guideline and should not fire on a legitimately long skill |
| `SKILL_CATALOG_MAX_BYTES` | 8_192 | openclaw budgets its `<available_skills>` block at 18,000 characters / 150 skills (`reports/openclaw.md`). Halved: openclaw's block sits *above* its cache-boundary sentinel in a memoized prefix, while this one is paid inside the session's first turn (§4.4), so the same budget buys less |
| `SKILL_COUNT_MAX` | 200 | openclaw's 150, rounded up to the next round number. `PROVENANCE: NONE` on the rounding itself, flagged as such |
| `SKILL_DIR_SCAN_MAX_ENTRIES` | 1000 | `PROVENANCE: NONE` — an invented bound, flagged as such. A guard against a root pointed at a directory with a million entries; the scan stops and the root is reported truncated |

---

## 3. Discovery and precedence

### 3.1 The roots

design.md 4.1 fixes the config precedence chain as global `~/.config/hephaestus/` → project
`.hephaestus/` → CLI flags, i.e. **more specific wins**. design.md 3.9 makes reading
Claude-compatible directories an explicit interop goal (*"inherits an ecosystem for free"*, 3.11).
Six of the ten harnesses read a `.agents/skills` directory at both scopes as the emerging
cross-harness convention (`reports/codex.md`, `reports/deepseek-harness.md`,
`reports/hermes-agent.md`, `reports/openclaw.md`, `reports/opencode.md`, `reports/pi.md`).

> **Ruling S7 (revised after cross-review, 2026-09-01): six roots, ranked. Rank 0 wins. The three
> project-scoped roots hang off `project_root(cwd)`, not off the raw cwd.**
>
> | Rank | Root | Scope | Why |
> |---|---|---|---|
> | 0 | `<project_root(cwd)>/.hephaestus/skills/` | project, native | design.md 4.1's project config dir. The most specific thing a user can write |
> | 1 | `<project_root(cwd)>/.claude/skills/` | project, interop | design.md 3.9/3.11's stated goal, and the largest existing corpus of skills |
> | 2 | `<project_root(cwd)>/.agents/skills/` | project, interop | the cross-harness convention, 6/10 of the corpus |
> | 3 | `~/.config/hephaestus/skills/` | global, native | design.md 4.1's global config dir |
> | 4 | `~/.claude/skills/` | global, interop | pi and jcode both point at exactly this path (`reports/pi.md`, `reports/jcode.md`) |
> | 5 | `~/.agents/skills/` | global, interop | the global half of rank 2 |
>
> **Project beats global; within a scope, native beats interop.** A name defined at rank *r* wins;
> every later definition of the same name is `Shadowed { by_root }` and listed as such.
>
> `project_root` is `tools::roots::project_root(fs, cwd)` — the nearest ancestor of `cwd`
> containing a `.git`, falling back to `cwd` itself when there is none — the **same function**
> memory.md §3.2 resolves `<project_root>/.hephaestus/MEMORY.md` against. It lives in `tools`
> rather than `core::instructions` because the `memory` tool needs it and `tools` may not depend
> on `core` (memory.md §9.1's carve-out); `core::instructions` calls it, and nothing duplicates it.

**Why the maintainer overruled this spec's first answer.** The draft hung the three project roots
off the raw `cwd` on determinism grounds, and memory.md §9.1 raised the disagreement rather than
absorbing it: memory's file is `<project root>/.hephaestus/MEMORY.md`, so `.hephaestus/` would
have meant **two different directories** in one session started under `crates/vcs/` — skills in
`crates/vcs/.hephaestus/`, memory in `<repo>/.hephaestus/`. That is precisely the user-visible
inconsistency Ruling S2 exists to prevent, and one of the two specs had to move.

> **The ruling records this spec's objection and overrules it.** The objection was that walking up
> makes the answer depend on where the daemon started. It does not: `project_root` is a **pure
> function of `cwd` with exactly one answer per repository** — every cwd inside a worktree yields
> the same directory, so it *removes* start-dependence rather than adding it. What §3.1's
> next paragraph refuses is a different thing and is still refused: scanning a skills directory at
> *every* ancestor level, which would make the merged set depend on depth.

**Why not `$HEPH_STATE_DIR`.** `~/.hephaestus/` is daemon *runtime* state — the registry and the
per-project daemon records (`crates/cli/src/main.rs`, gateway-crate.md §5.6). Putting
user-authored content there would conflate configuration with runtime state and would put
user files in a directory whose contents the daemon rewrites. design.md 4.1 already names the
config directories and this spec uses them.

**Why no *scan* at every ancestor level** (rewritten after cross-review, 2026-09-01 — the
worktree-root half of this paragraph was overruled above). opencode collects skill directories at
**every** ancestor between the cwd and the worktree root (`reports/opencode.md`). That is still
refused: it makes the listed set — and therefore which definition shadows which — depend on how
deep in the tree the session started, which is a real determinism problem. What this spec now does
instead is resolve **one** project directory, `project_root(cwd)`, and scan its three roots and
only its three. One directory per scope, exactly as before; it is simply chosen by the repository
rather than by the cwd. Recorded as §12 Q3 rather than decided against forever.

**Why interop is read-only in every sense.** Nothing in this subsystem ever writes to any root,
and `.claude/skills/` is not treated as more trustworthy for being Claude's. §2.3's refusal to
honour `disallowed-tools` and §6.3's refusal of body-embedded command execution both apply
identically to interop roots — in fact §6.3 exists *because* of them.

### 3.2 The walk, and determinism

`FsOperations::read_dir` already *"[returns] entries sorted by name"* (`crates/tools/src/ops/mod.rs`),
so the seam supplies half the determinism guarantee for free. The rest:

- Roots are scanned in rank order, 0 → 5. `ScannedRoot` records `{ root, path, exists, entries_seen, truncated }`.
- Within a root, `read_dir` order (sorted by name) is preserved.
- **A directory entry with no `SKILL.md` in it is skipped over *before* the candidate steps run,
  not inside them** (added 2026-09-03, skills-plan.md Task 18, Amendment 12). The walk reads
  `<root>/<entry>/SKILL.md`; if that file is simply not there, the entry is not a skill candidate
  and produces neither a listed entry nor a `SkipReason` — the frontmatter parse, the name check
  and the shadow check are never reached for it. It still increments `entries_seen`. This is what
  keeps a real `~/.claude/` directory — which holds settings files, plugin directories and a
  `skills/` folder side by side — from generating a wall of skip reasons about directories that
  were never trying to be skills.
- `SkillIndex::listed` is sorted by `name`, ties impossible (a name has exactly one winner).
- `SkillIndex::skipped` is sorted by `(root_rank, name)`.
- No `HashMap`/`HashSet` anywhere. `Vec` and `BTreeMap` only (CLAUDE.md, Determinism).

A symlinked skill directory is followed (`read_dir` reports `FileKind::Symlink` without following;
the subsequent `stat` on `<dir>/SKILL.md` follows, per the seam's documented doctrine). A symlink
loop is bounded by the fact that the walk is exactly one level deep — the scan reads
`<root>/*/SKILL.md` and nothing deeper. This is stated because "one level deep, always" is what
makes the walk cheap enough to run synchronously at `session/create` (§4.3).

---

## 4. The catalog: where it enters context, and what it costs

### 4.1 The constraint, quoted

CLAUDE.md, Invariants, first bullet — the sentence this whole section is bound by:

> **Cache-prefix stability.** Exactly one `Preamble` per session, authored at session start.
> Nothing rewrites history; dynamic content (project instructions, skills, memory) enters as
> append-only user messages. Cache breaks are instrumented with a *reason*.

Skills are **named in that sentence**, in the append-only bucket. This forecloses openclaw's
pattern as literally practiced — `reports/openclaw.md` records its `<available_skills>` block
sitting *above* the harness's own cache-boundary sentinel, inside the memoized prefix, which is
Hephaestus's `Preamble` position. It is not permitted here, and §4.2 shows it would buy nothing
anyway.

### 4.2 Why the Preamble is not merely forbidden but also pointless

The Preamble is authored once at `session/create` and can never be re-authored — `EventLog::append`
returns `AppendError::PreambleAlreadyPresent` and `author_preamble` deliberately does not
pre-check, so the log is the single decider (`crates/core/src/session.rs`). A catalog in the
Preamble would therefore be frozen at *session creation*, which is strictly earlier than §4.5's
frozen-at-first-turn ruling, for identical cache behaviour.

**Identical, because cache prefixes are positional, not structural.** A provider caches a prefix of
the request. A message that is (a) authored once, (b) never rewritten, and (c) positioned before
every message that varies is inside the cached prefix whether it is called a system prompt or a
user message. The catalog satisfies all three at the first turn's slot 0. The only thing the
Preamble buys is being 30 seconds earlier in wall-clock time, for the cost of violating the one
invariant the project describes as *"the single most convergent finding across all 10 reports"*.

There is a second, structural reason. `AppendError::PreambleUnshadowable` exists so that the frozen
system prompt can never be superseded. Anything in the Preamble is permanently unremovable from
the model's view. A skill catalog is exactly the kind of thing a future compaction pass might want
to shrink or re-render (§11 names this as the compaction spec's problem); putting it somewhere it
can never be shadowed forecloses that.

### 4.3 What the catalog contains

One `ContentBlock::Text`, rendered deterministically:

```
<available_skills>
Skills are prewritten instruction files the user can invoke. You cannot load one
yourself in this version. If a skill below would help, say so by name and the user
will invoke it.

- code-review: Review a diff for correctness bugs and reuse cleanups.
- release-notes: Draft release notes from the commits since the last tag.
</available_skills>
```

The `<available_skills>` element name is openclaw's, adopted deliberately
(`reports/openclaw.md`) — it is the corpus's most-used framing and models are demonstrably
familiar with it. The second paragraph is the M2 "the model can ask" mechanism, stated plainly:
v1 gives the model no way to load a body, and the prompt says so rather than letting the model
discover it by failing. `reports/codex.md`'s footer convention supplies the over-budget form:
when the rendered block would exceed `SKILL_CATALOG_MAX_BYTES`, entries are dropped from the end
of the (root-rank, name) order and a final line reads `- (N more skills omitted: the catalog
budget is <bytes> bytes)`.

**When the index is empty, no catalog message is appended at all** — not an empty block. A session
in a directory with no skills anywhere costs exactly zero tokens and zero events, which is what
makes "near-zero context cost" true in the common case rather than approximately true.

### 4.4 Where it lands

> **Ruling S8: the catalog is one `UserMessage` with `origin: UserOrigin::Skill`, appended by
> `core` as a prelude message of the session's **first step** — step `(0, 0)`, `Lane::Prelude`,
> slot 0 — with the human's own content shifted to the next free slot. It is appended exactly
> once per session and never re-appended (§4.5).**

**Why the first turn and not `session/create`.** A `UserMessage` carries a `StepId` and its
`SurfaceKey` is `node(step, Lane::Prelude, slot)` (`crates/events/src/surface.rs`). At
`session/create` no step exists. Minting `(0,0)` there would put a prelude node inside a step that
has no `StepStarted` and that may never exist at all — a session created and closed without a turn
would carry a dangling prelude. Appending at the first step's prelude uses the machinery
`drain_steer`/`drain_follow_up` already use (`crates/core/src/turn.rs`'s own module doc: both
*"number their `UserMessage`s from slot 0"*), so multiple prelude messages per step is an existing,
tested shape rather than a new one.

**The slot ordering, which is a real ruling and not an implementation detail.** `turn.rs` today
hardcodes the human's first-step content at slot 0. This spec changes that to:

| Slot | Content | Present when |
|---|---|---|
| 0..M | memory injections | the memory spec lands (§11 — reserved, not built here) |
| M | the skill catalog | the session's first step, and the index is non-empty |
| M+1..M+K | expanded skill bodies, in the order the user named them | the submission carried `skills` (§5) |
| last | the human's own content | always |

**The human's content is always last.** That is the ruling. Injected context precedes the request
it is context *for*; a model reading the transcript sees the skill body and then the instruction
that uses it, which is the order every harness in the corpus that expands host-side produces
(`reports/deepseek-harness.md`, `reports/hermes-agent.md`). It also means the human's slot index
is not a stable number, which is why nothing may depend on "the user's message is slot 0" — the
plan has a task whose only job is to find and fix the places that currently do.

### 4.5 Re-injection: the catalog is frozen, invocation is live

> **Ruling S9: the catalog is resolved once, at `session/create`, and frozen for the session's
> life. A skill directory that changes mid-session does not produce a second catalog message.
> Invocation, by contrast, resolves against the live filesystem at submit time (§5.3) — so a skill
> authored mid-session is immediately invocable by name, and merely invisible to the model's
> catalog until the next session.**

**Precedent, twice over.** `crates/core/src/prompt.rs`'s own doc records the identical decision for
project instructions: *"`core` spec §13 Q5 records the deliberate choice not to re-inject project
instructions when the file changes mid-session, so nothing in this crate calls this function more
than once per session."* And CLAUDE.md records the same shape for the model: *"a session's model
is fixed at creation — `/model` starts a new session."* Skills making a third, different choice
would be an inconsistency a user would have to learn.

**The alternative, and why not.** `reports/deepseek-harness.md` records dsh rendering a durable
`<available_skills>` catalog at `agent/pre-step` and **re-injecting it as a complete replacement on
digest change** — not a diff. That is a good design for a harness whose catalog lives in a
rebuildable prompt tier. Here it would mean appending a second, third and fourth catalog
`UserMessage` over a session's life, each one a cache break with a *reason* that has to be
instrumented (design.md 2.7's invariant), for a workflow — editing skills while a session is open
— that nobody has yet measured. The **trigger that reopens this**: a measured session in which a
user authors a skill mid-session and wants the model to see it without starting a new session. If
that trigger fires, dsh's complete-replacement-on-digest-change is the design to copy, and the
digest is already computed (`SkillIndexed` carries it, §8.2).

**The honest consequence, stated in the UI rather than hidden.** `skill/list` re-scans live and
returns `catalog_digest_at_session_start` alongside the live index, so a client can render "3
skills added since this session started — the model cannot see them yet" without guessing. That
is one field, and it turns a limitation into an explanation.

### 4.6 The cache cost, quantified

At ~35 tokens per catalog entry (a name, a colon, a one-line description) plus ~60 tokens of
framing, a 20-skill catalog is roughly **760 tokens, paid once**. From the second step of the
first turn onward it is inside the cached prefix — position 2 in the request, after the system
prompt, before anything that varies — so its marginal cost is zero for the rest of the session.
§0.1's measurement (2) is the test that this is true rather than assumed; the machinery to observe
it (`CacheObservation`, `PrefixWitness`) already exists in `core` and already exists because
design.md 2.7 required cache breaks to be instrumented with reasons.

---

## 5. Delivery: host-side expansion, and the purity exception it costs

### 5.1 The three options, and why M1 chose the expensive one

| Option | Mechanism | Cost |
|---|---|---|
| **A — client-side expansion** | each client reads the file and submits already-expanded text | **Not implementable.** The web client is a browser tab behind the gateway with no filesystem access at all, and the REPL is deliberately *"dumb line-based"* (design.md 3.7). `reports/t3code.md` documents `ClaudeSkills.ts` existing precisely as a workaround for a backing agent hiding skill paths from the client — that is the failure mode, not a model |
| **B1 — the model reads it** | the catalog nudges the model to `read` the path; body arrives as a `ToolResult` | The corpus majority (codex, openclaw, opencode, pi). Costs zero new machinery — but costs a model round-trip per invocation and, decisively, **lets the model decline a skill the user explicitly invoked** |
| **B2 — host-side expansion** | the daemon reads the file and appends the body as a `UserMessage` | dsh, hermes, jcode. Deterministic, one round-trip, user-authoritative. Costs the purity exception §5.2 pays |

**Ruling M1 selects B2**, and the deciding argument is the one B1 cannot answer: under M2,
invocation is *the user's explicit act*. A design in which the user types `/code-review` and the
model may or may not then choose to read the file has made an explicit instruction advisory. B1 is
the right design when the *model* decides — which is exactly why §5.4 keeps B1 on the table as the
mechanism for v1.1's model-autonomous triggering, where the decision genuinely is the model's.

### 5.2 The exception, scoped exactly like `RediscoveringNoProviders`

First, the honest part, because it makes the exception smaller than it looks:

**`Server::handle` already does filesystem IO, in two places, both blessed.**
`finish_create_session` calls `hephaestus_core::read_project_instructions(&hephaestus_core::LocalFsOperations, …)`
at `crates/server/src/dispatch.rs:1718`, on the `session/create` path. And `turn/diff` shells out
to the `git` binary — diffs-plan.md Global Constraint 7 states the interpretation in terms:
*"'Pure' in server-crate.md's sense means no threads and no sockets, not no syscalls."* So reading
a `SKILL.md` inside `handle` is precedented three ways and is **not** what this section is asking
for.

What *is* new is the same thing `models/list`'s re-discovery was new: **the meaning of an incoming
frame now depends on mutable state outside the frame.** A `turn/submit` carrying
`skills: ["code-review"]` produces different appended events depending on what is on disk at that
instant. That is the class of exception `RediscoveringNoProviders` opened, and it gets the
identical four guards — three copied, one added.

> **Ruling S10: skill resolution enters `dispatch` through a trait method on `AgentIngredients`
> with a no-op default.**
>
> ```rust
> /// Resolves and expands skills for a submission. Default: none — this build serves no
> /// skills, and `turn/submit` with a non-empty `skills` list answers `ErrorData::UnknownSkill`.
> ///
> /// Every ingredients type in this file's own tests, and `NoProvidersConfigured` itself,
> /// keep this default, so `Server::handle`'s documented "no IO" testing story (this
> /// module's doc) is unaffected everywhere except the one production type that overrides it.
> fn skills(&self) -> Option<&dyn SkillSource> {
>     None
> }
> ```

The four guards, against the precedent:

| Guard | `RediscoveringNoProviders` (2026-08-30) | `SkillSource` (this spec) |
|---|---|---|
| **1. Default is a no-op** | `fn rediscover(&self) -> Option<Box<dyn AgentIngredients>> { None }`; every test double and `NoProvidersConfigured` keep it | `fn skills(&self) -> Option<&dyn SkillSource> { None }`; identical discipline, identical sentence in the doc comment |
| **2. Named in the module doc, dated** | The module doc's *"One exception, 2026-08-30"* paragraph, which names the method, the condition, and the one production type that overrides it | A second paragraph, *"A second exception, 2026-09-01"*, in the same shape. **CLAUDE.md's "One narrow exception" paragraph is rewritten in the same commit as an *enumerated list* of dispatch-thread IO exceptions, designed to be appended to** (§13, Amendment 3, revised after cross-review, 2026-09-01) — a prose count in the hard rules goes stale the moment a third entry arrives, and mcp.md's dispatch-thread IO is that third entry |
| **3. A test proving the default holds** | Every existing `handle` test stays pure because every double keeps the default | Explicit: a census test walking every `AgentIngredients` impl in `dispatch.rs` and asserting `skills().is_none()` for all but the named production type. Stronger than the precedent, because a census cannot rot the way "every existing test" can |
| **4. Injectable, so the production path itself is testable** | `RediscoveringNoProviders::with_env_and_transport` — the real type, fake env and transport | `LiveSkillSource::new(fs: Box<dyn FsOperations>, roots: RootChain)` — the real type over an injected seam. The production path is provable **without touching the real filesystem at all**, which the precedent could not manage for its network probes |

Guard 4 is why this exception is narrower than the first one in practice: `rediscover` can only be
exercised in production by actually probing the network, whereas every line of `LiveSkillSource`
is reachable from a unit test with a fake `FsOperations`. The *policy* exception is the same size;
the *untested surface* it creates is smaller.

### 5.3 What expansion produces

On `turn/submit` with `skills: [{ name, arguments }, …]`, in list order, before `Agent::new`:

1. Resolve `name` against a **freshly scanned** index (§4.5 — live, not the frozen catalog).
   Unknown name → the whole submission fails with `ErrorData::UnknownSkill { name, known: Vec<String> }`
   before any event is appended. **The turn does not start.** A partially-expanded turn would be a
   worse failure than a refused one.
2. Read the body through `FsOperations`, capped at `SKILL_BODY_MAX_BYTES`. Over cap, unreadable, or
   changed-to-invalid since the scan → `ErrorData::SkillUnreadable { name, reason }`, same
   no-events-appended rule.
3. Substitute arguments (§6).
4. Wrap:

```
<skill name="code-review" path="/repo/.hephaestus/skills/code-review">
…the expanded body…
</skill>
```

The `path` attribute is §2.4's deferred-resources mechanism: it is how a body says "read
`references/api.md` next to me" and the model can act on it through the ordinary, policy-gated
`read` tool.

5. `core` appends each as a prelude `UserMessage` with `origin: UserOrigin::Skill`, at the slots
   §4.4's table assigns, and `server` appends one `JournalEvent::SkillExpanded` per skill
   recording its identity (§8.2).

### 5.4 Model-autonomous triggering is v1.1, and its mechanism is already chosen

M2 defers it. When it is measured, the mechanism is **B1** — the catalog's framing paragraph
changes from "say so by name and the user will invoke it" to naming the path, and the model
reaches a body through the existing `read` tool, arriving as an ordinary `ToolResult` through
`orchestrator.rs`'s existing policy gate. That costs **zero** new machinery on top of this spec:
no new tool, no new event, no new method, no second expansion path. It is a prompt change and a
hypothesis. Recording that here is the point — v1's design does not have to be undone to get
there, which is the test of whether v1 was scoped correctly.

---

## 6. Arguments

### 6.1 The ruling

> **Ruling S11: `$ARGUMENTS` substitution only. The whole argument string, substituted verbatim
> at every occurrence. If the body contains no `$ARGUMENTS`, the arguments are appended as a
> trailing `<arguments>…</arguments>` block rather than silently discarded. `$1`..`$N` positional
> substitution is deferred (§12 Q1).**

`reports/claude-code.md` is the only corpus source for argument substitution at the invocation
site, and it supports `$ARGUMENTS`, `$1..$N`, `` !`bash` `` pre-execution and `@file` inclusion.
This spec takes the first, defers the second, and permanently refuses the last two (§6.3).

**Why the trailing-block fallback rather than dropping.** A user who types `/code-review src/auth.rs`
against a skill whose author forgot `$ARGUMENTS` has given an instruction. Dropping it silently
produces a review of the wrong thing; appending it produces a review of the right thing with
slightly awkward prose. The failure modes are not symmetric.

**Why not `$1..$N` in v1.** Positional arguments require a quoting and splitting grammar — is
`/x "a b" c` two arguments or three? — replicated identically in the TUI parser, the REPL parser
and the web composer, or the same invocation means different things in different clients, which
the parity registries exist to prevent. `$ARGUMENTS` needs no grammar at all: everything after
the name, trimmed. §12 Q1 records the trigger.

### 6.2 Substitution is textual and total

The substitution is a literal string replacement, performed after the size cap check and before
the `<skill>` wrapper is added. It is not a template language: `$ARGUMENTS` inside a code fence is
substituted too, because a body author who fenced it meant it. Arguments are capped at
`SKILL_DESCRIPTION_MAX_BYTES` (reusing the constant deliberately — a skill argument longer than a
skill description is a paste, not an argument) and truncated with a visible marker rather than
refused, because refusing a submission over an argument length would be a hostile failure at the
point of use.

### 6.3 What is permanently refused, and why this is a security ruling

> **Ruling S12: a skill body is inert text. `` !`command` `` pre-execution and `@file` inclusion
> are not supported, will not be added, and a body containing them is expanded with those
> sequences left as literal text.**

`orchestrator.rs` is *"the single choke point — no `tool.execute` is reachable without a preceding
`Policy::decide` returning `Allow`"* (CLAUDE.md). A `SKILL.md` is a file that can arrive in
`~/.claude/skills/` or `<project_root>/.agents/skills/` from a cloned template repository, a shared
dotfiles repo, or a teammate's PR. Honouring `` !`command` `` would mean **that file executing a
command with no `Policy::decide` and no approval prompt**, triggered by a user typing a slash
command they believe merely loads instructions. That is the precise failure the choke point exists
to prevent, and there is no version of "but only for trusted roots" that survives contact with
`.claude/skills/` being an interop directory this spec deliberately reads.

`@file` inclusion is refused on the smaller version of the same argument: it would let a skill
body pull arbitrary file contents into the model's context outside the `read` tool's policy gate
and outside the log's tool-result accounting. The model can `read` the file itself, through the
gate, and the `path` attribute (§5.3) tells it where to look.

This ruling is called out in `AGENTS.md`'s hard-rules list by the plan's closure task, because it
is the kind of constraint a future contributor would otherwise reasonably relax.

---

## 7. The wire

### 7.1 The ruling: one method, one field, one capability — and no `skill/invoke`

> **Ruling S13:**
> - **`skill/list`** — one new `Request` variant, one new `Response` variant, gated by one new
>   `Capability::Skills`, served in **both** capability splits unconditionally.
> - **`turn/submit` gains `skills: Vec<SkillInvocation>`**, defaulting to empty.
> - **There is no `skill/invoke` method.**

**Why `skill/list` must exist.** The web client has no filesystem access; the TUI needs
names and descriptions to offer completion and to validate a name before submitting; the REPL
needs it to be a conformance tool for the feature at all. `reports/t3code.md` records
`ClaudeSkills.ts` scanning skill directories from the client *because* its backing agent's
handshake surfaced skills only as slash-command names without paths — a client that cannot ask is
a client that hand-rolls a worse answer.

**Why `skill/list` takes a `session` rather than a `cwd`.** A client-supplied server-side path is
exactly what killed `log/export` (gateway-crate.md §9: a browser should never hand the daemon a
path). The session carries its cwd in its summary; the server reads it there.

**Why no `skill/invoke`.** A separate invoke method would have to answer "does it start a turn?"
and both answers are bad. *Yes* duplicates `turn/submit` — two methods that append a `UserMessage`
and run the loop, with two capability gates and two sets of validation. *No* means it appends a
prelude `UserMessage` into a step that does not exist yet, which §4.4 already established is not
expressible. A field on `turn/submit` has neither problem: the skills and the human's message are
one submission, one turn, one atomic validation, and the ordering in §4.4's table is guaranteed by
construction rather than by clients calling two methods in the right order.

**Why not a magic string in `turn/submit`'s content.** dsh's mechanism is *"a whitespace-bounded
`/name` token anywhere in a user message"* (`reports/deepseek-harness.md`) — deterministic and
shared across all its surfaces, which is genuinely attractive. It is refused here for three
reasons. (1) There is no escape hatch: a user discussing `/code-review` in prose triggers it.
(2) It is invisible to `web/src/runtime/methods.ts`'s partition — an affordance that cannot be
bucketed cannot be *proven* ported, and the partition exists precisely so that a new capability
fails the build until someone buckets it deliberately. (3) It cannot be capability-gated: a client
cannot grey out a skill menu based on a string convention, and gui.md's capability-gating-both-
directions behaviour is a `PORTED` row this feature would quietly hole.

### 7.2 The shapes

```rust
// protocol
Request::ListSkills { session: SessionId }          // "skill/list"
Response::Skills {
    listed: Vec<SkillView>,        // name, description, root, path, unparsed_keys,
                                   // disallowed_tools_present (§2.3)
    skipped: Vec<SkillSkippedView>,// name-or-dirname, root, path, reason
    roots: Vec<ScannedRootView>,   // root, path, exists, truncated
    catalog_digest_at_session_start: Option<String>,  // §4.5's honesty field
    catalog_digest_now: String,
}
Request::SubmitTurn { session, content, skills: Vec<SkillInvocation> }
struct SkillInvocation { name: String, arguments: Option<String> }
Capability::Skills
ErrorData::UnknownSkill { name: String, known: Vec<String> }
ErrorData::SkillUnreadable { name: String, reason: String }
```

`Capability::Skills` is served in both splits unconditionally, joining `Models`, `Blobs` and
`Diffs`. The reasoning is the one `crates/protocol/src/rpc.rs` already gives for `Diffs`: the test
it passes is a fact about the *build* — this binary can read directories — not about whether the
control inbox exists. A bare `Server::new` answers `skill/list` as honestly as a
`Server::with_controls` does.

`ErrorData::UnknownSkill` carries `known` because the client that asked is the client that will
render "did you mean". Returning the list costs nothing (it is already in hand) and saves a round
trip at exactly the moment the user is confused.

### 7.3 Version accounting, relative

`PROTOCOL_VERSION` was **12** (`crates/protocol/src/lib.rs:114`) when this spec was written,
reached by diffs — *derived, and stale by the time this lands: compaction and todo both bump it
first.* The rule is protocol-amendments-gui.md §6.2's: **bump by exactly one per commit that
changes the wire vocabulary, never ahead of a change.** This spec's changes fall into two commits,
and the table below is deltas only (revised after cross-review, 2026-09-01 — the literal
parentheticals it used to carry were three siblings out of date):

| Commit | Change | `PROTOCOL_VERSION` | `SCHEMA_VERSION` |
|---|---|---|---|
| The event + the field | `UserOrigin::Skill`, `JournalEvent::SkillIndexed`, `JournalEvent::SkillExpanded`, `turn/submit.skills` | current → current+1 | current → current+1 |
| The method | `skill/list`, `Capability::Skills`, `Response::Skills`, two `ErrorData` variants | current+1 → current+2 | unchanged |

`DB_SCHEMA_VERSION` stays **2** (*derived*): no table, no column, no index. The `SCHEMA_VERSION` bump makes every
existing local session unresumable, which is the pre-1.0 cost diffs.md §7 already paid and
protocol-amendments-gui.md §6 already wrote the honest wording for.

**Stated relatively on purpose.** If a concurrent sibling spec (compaction, memory, todo, MCP,
subagents) lands first and moves either constant, these are current+1 and current+2 at the time of
the commit, not literally 13 and 14. The plan's Global Constraints carry this as a rule rather
than a number, and the closure task records the *actual* values reached against the *predicted
deltas* — the delta is the falsifiable claim, not the absolute.

---

## 8. Replay fidelity

### 8.1 The ruling, and the inversion of diffs.md

> **Ruling S14: the log stores the fully expanded body text. A `SKILL.md` that is edited, moved
> or deleted after a turn cannot change what that turn's replay shows the model. Identity —
> path, root, SHA-256, byte length — is recorded alongside, in a `JournalEvent`, for provenance
> only.**

diffs.md §4 titled its equivalent section *"The event — identity, not text"* and stored an object
id, deriving the diff text on demand. **This spec does the exact opposite, and the difference is
the reason.** diffs could store identity because git's object store is a durable, content-
addressed backing store *the harness itself wrote to* — `vcs::capture` creates the commit under
`refs/hephaestus/turns/`, so the bytes are pinned by construction. A `SKILL.md` has no such store
behind it. It is a user's file. Storing only its hash would mean a replay of a six-month-old
session either reconstructs nothing or reconstructs today's file and calls it history.

The load-bearing invariant is `events`' own: *"`ModelContext` has no public constructor and no
`Deserialize` impl. `project()` is the only way to obtain one — that is how 'model-visible ⟺
logged' crosses the crate boundary."* If a skill body's text were derived from the filesystem at
projection time, `project()` would need filesystem access and the biconditional would be false.
Storing the expanded text keeps it true by construction: **everything the model saw is in the log,
and only what is in the log was seen.**

This also disposes of the dossier's open question 5 without reopening gateway-crate.md §16 Q12's
`--config`-on-attach divergence. That divergence exists because a `DaemonRecord` carries `db` but
not `config`, so two attaching clients can disagree about state that was never written down. Here
the state *is* written down, in the event that used it.

### 8.2 The two journal events

Both are `JournalEvent`s — logged, never model-visible. `JournalEvent::VARIANTS` goes **current →
current+2** (a delta, never a literal: read the constant and add two).
Neither is a sixth surface variant; the closed surface stays at five, and `project()` continues to
ignore every `JournalEvent` (§9's hard-constraint check).

```rust
JournalEvent::SkillIndexed {
    roots: Vec<ScannedRootRecord>,   // rank, path, exists, entries_seen, truncated
    listed: Vec<SkillRecord>,        // name, root_rank, path, sha256, bytes
    skipped: Vec<SkillSkipRecord>,   // dirname, root_rank, path, reason
    catalog_digest: String,          // SHA-256 of the rendered catalog text
    catalog_appended: bool,          // false when the index was empty (§4.3)
}
JournalEvent::SkillExpanded {
    name: String,
    root_rank: u8,
    path: String,
    sha256: String,
    body_bytes: u32,
    arguments_present: bool,
    substituted: bool,               // false ⇒ §6.1's trailing-block fallback was used
    step: StepId,
    slot: u16,                       // the prelude slot the expanded UserMessage took
}
```

**Why two and not one.** `SkillIndexed` is what makes *"why isn't my skill listed"* answerable from
`log/events` alone, with no re-scan and no guessing — it records the roots that were scanned,
including the ones that did not exist, and every skip with its reason. `SkillExpanded` is
per-invocation provenance. Collapsing them would mean either logging the whole index on every
invocation (wasteful and noisy) or losing the discovery record entirely (which is the more
valuable of the two for support). Two variants is the pre-registered cost.

**`SkillExpanded` records `slot`.** Because §4.4 made the human's slot index unstable, an
investigator reading a log needs the mapping written down rather than inferred.

---

## 9. Hard-constraint check

Every binding constraint, checked explicitly, in the style diffs.md §4.3 established.

| Constraint (source) | Status |
|---|---|
| **The closed surface: exactly five surface bodies; do not add a sixth** (CLAUDE.md, `events`) | **Held.** `SurfaceEvent::VARIANTS` stays 5. The catalog and every expanded body are `UserMessage` — an existing surface body. The two new event types are `JournalEvent`s, which are never model-visible. `UserOrigin::Skill` is a variant of a *field enum inside* `UserMessage`, not a surface variant — precisely the move diffs.md made with `JournalEvent::WorkspaceSnapshotted` |
| **Exactly one `Preamble` per session, authored at session start** | **Held, untouched.** Nothing in this spec appends, rewrites or reads a `Preamble`. §4.2 argues at length why the catalog stays out of it |
| **Cache-prefix stability; dynamic content enters as append-only user messages** | **Held, and this is the spec's spine.** CLAUDE.md's sentence names skills explicitly in the append-only bucket; §4.1 quotes it verbatim and §4.4 implements exactly it. Nothing is ever rewritten; §4.5's freezing is what keeps the prefix stable across the session |
| **`Server::handle` is pure; narrow, enumerated dispatch-thread IO exceptions** | **A further exception is taken, deliberately, under Ruling M1.** §5.2 scopes it with four guards against the first exception's three, and CLAUDE.md's paragraph is rewritten in the same commit as an appendable numbered list rather than a prose count (§13 Amendment 3, revised after cross-review, 2026-09-01 — mcp.md is the third entry). Every existing `handle` test stays pure by the no-op default, and a census test proves it rather than trusting it |
| **`core` has no filesystem access except through `tools::ops` seams** | **Held.** No `std::fs` symbol appears in `crates/core/src/skills/`; every read is `&dyn FsOperations`. This is `read_project_instructions`'s existing shape (`crates/core/src/prompt.rs:74`), and the plan refactors that function onto the shared helper so the sharing is proven by a live caller |
| **Determinism: no `HashMap`/`HashSet` where order reaches an event or a rendered string** | **Held.** `FsOperations::read_dir` already returns entries sorted by name; the index is a `Vec` sorted by name; skips are sorted by `(root_rank, name)`; the catalog renders in that order and its digest depends on it. §3.2 |
| **Every call an `AssistantMessage` declares gets exactly one `ToolResult`** | **Untouched.** No tool is added; the six-tool catalog (design.md 3.3) is unchanged; the model issues no skill-related call in v1 |
| **No async runtime** | **Held.** The scan is blocking `read_dir`/`read_file` through the seam, on the dispatch thread, inside `session/create` and `turn/submit` — exactly where `read_project_instructions` and `vcs::capture` already run |
| **No wildcard match arms on closed sets; a variant addition must be a compile error** | **Held and extended.** `UserOrigin`, `JournalEvent`, `Capability`, `Request`, `Response`, `ErrorData` and the new `SkipReason` all get exhaustive matches with no `_` arm, in Rust and — via the total-record mechanism — in TypeScript |
| **TUI/web parity registries; the method partition** | **Held, as deliverables.** §10. Two new `Command` variants → two generated affordance rows → both `PORTED`; `skill/list` → bucketed `SLOT_BOUND`. The build fails until both are done, which is the mechanism working |
| **Deferred capabilities are experiments with a hypothesis and a measurement plan** | **Supplied.** §0.1, and the experiments README's Skills row gains both in the plan's first task rather than its last |
| **`SessionStore` stays the single writer; `DB_SCHEMA_VERSION` does not move** | **Held.** No connection, no table, no column |

---

## 10. The three clients

### 10.1 The TUI

Two new `Command` variants (`crates/tui/src/command.rs`), which is the whole parity cost:

```rust
Command::Skills,                                        // `/skills`
Command::Skill { name: String, arguments: Option<String> },  // `/skill <name> [args]`
```

Both are rendered into `web/src/notported/tui-commands.generated.ts` by
`crates/tui/tests/web_parity.rs` (whose `slash_name` match has no wildcard arm, so *not* handling
them is a compile error), and both go in **`PORTED`** — the web client gets both affordances in
the same change.

**The `/name` sugar, and how it keeps `parse` pure.** M2 asks for explicit `/name`, not
`/skill name`. The composer resolves it: a `/`-prefixed line whose verb is not a known `Command`
verb but *is* a name in the last `skill/list` result is rewritten to `Command::Skill` **before**
`parse` runs. `parse` gains a `&[&str]` of known skill names as a parameter and stays a pure
function of its arguments — no global, no catalog lookup inside the parser. A verb in neither set
is still `ParseError::Unknown`, rendered as a local error block with nothing sent, exactly as
today. `/skill <name>` remains the canonical, always-available form, which matters when a skill's
name collides with a built-in verb: **built-in verbs always win**, and `/skill status` is the
escape hatch for a skill named `status`.

`UserOrigin::Skill` messages render collapsed — a one-line `▸ skill: code-review (2.1 KB)`,
expandable — using the same treatment `render.rs` already gives `ProjectInstructions` and
`Synthetic`. That existing arm is why this is a small change: `crates/tui/src/render.rs:168` and
`crates/cli/src/render.rs:274` both already map every `UserOrigin` exhaustively, so the new
variant is a compile error until handled, in both.

### 10.2 The web client

- `skill/list` bucketed **`SLOT_BOUND`** in `web/src/runtime/methods.ts`, with the reasoning
  written into its provenance comment: it rides the ordinary in-flight slot like every other
  read, and has none of the deadlock shape that puts a method in `CONTROL` (nothing on the server
  blocks waiting for a client to ask for a skill list).
- `Capability::Skills` gates the composer's skill menu — greyed out with a reason when
  not served, per gui.md's capability-gating-both-directions behaviour.
- The composer's `/` menu is populated from `skill/list`, showing name + description, and marks
  entries added since session start as "not yet visible to the model" (§4.5's honesty field).
- Skipped skills are shown in the same menu, greyed, with their reason — this is where §2.5's
  vocabulary earns its keep, and it is why the reasons are typed rather than strings.
- `UserOrigin::Skill` messages render collapsed, matching the TUI, through the existing total
  record over `UserOrigin`.
- Skill body text is **untrusted repository-controlled input reaching a render surface**: the
  sanitizer applies (web-client.md §7.3), `dangerouslySetInnerHTML` stays banned. Identical to
  diffs' Global Constraint 20 and for identical reasons.

### 10.3 The REPL

M2 requires REPL parity, and the REPL is the conformance tool (cli-crate.md §4.1) — a wire feature
with no REPL verb is a wire feature with no conformance coverage. Two verbs in
`crates/cli/src/command.rs`: `skills` (calls `skill/list`, renders the three lists) and
`skill <name> [args]` (submits a turn carrying one `SkillInvocation` and no content, which is the
minimal legal submission — the human's slot is simply absent).

`crates/tui/tests/end_to_end.rs`'s thirteen-method set-equality assertion for the REPL/TUI becomes
fourteen. That test asserts set equality rather than a partition, so it fails loudly on the
addition, which is the intended behaviour.

---

## 11. Interactions with the concurrent siblings

Five sibling specs are being written at the same time as this one (compaction, todo, memory, MCP,
subagents, in `docs/design/` and `docs/plans/`). **Nothing in this spec writes to a shared file
except through the plan's closure task.** These are the couplings this spec knows about, stated so
the other documents can cite or contest them.

### 11.1 Memory — the closest sibling

The shared machinery is real and named in §1.2: `hephaestus_core::instructions`, the
`FsOperations`-taking reader family. Three concrete asks, each of which the memory spec may accept
or contest through the closure task:

1. **Adopt `instructions::RootChain`** rather than resolving a second, differently-ordered set of
   global/project directories. Two answers to "which file wins" is a user-visible inconsistency.
2. **Adopt the §4.4 slot ordering**, with memory injections *before* the skill catalog and the
   human's content always last. The concrete hazard is not stylistic: two injectors both writing
   `Lane::Prelude` slot 0 at step `(0,0)` is `AppendError::KeyOccupied`, a hard append failure at
   runtime.
3. **`UserOrigin` gains `Memory` in memory's own `SCHEMA_VERSION` bump**, not this one. This spec
   adds exactly one variant and does not speculatively add a second.

### 11.2 Compaction — a live hazard, answered by a ruling and implemented here

**(Revised after cross-review, 2026-09-01. The previous text called this "dormant" on the grounds
that `Capability::Compaction` is "not served in either split". That was true of the tree, and is
false on landing: compaction lands **two** items before this spec in the endorsed order
([compaction.md](compaction.md) §8.7) and its plan's Task 9 moves `Compaction` into `served` in
**both** `v1_without_loop` and `v1_with_controls`. The conflict is live from compaction's landing
onward, and nothing here may be deferred against a dormancy that no longer exists.)**

*(Amended 2026-09-04, server-collapse-plan.md Task 2: "both" splits survives only because
`v1_without_loop` survives as a fixture value — no `Server` constructor produces it any more,
every one produces `v1_with_controls` unconditionally, server-crate.md §6.4.6. The hazard this
subsection rules on is unaffected — `Capability::Compaction` sits in `served` for both values
exactly as it did the day this was written.)*

The catalog `UserMessage` sits at step `(0,0)`, at the very front of the transcript — **inside the
first range any `Shadow::Replace` compaction pass would cover.** Compacting it away silently
removes the model's knowledge that skills exist, with no error and no notice.

> **The ruling, made by compaction.md §8.3, which this spec asked for and now consumes:
> re-append after, through `CompactionHooks::after`.** Exclusion was refused as
> *unrepresentable*, not merely unattractive: `SurfaceRange` is a contiguous inclusive range of
> whole steps with private fields, and "every step except the one holding the catalog" is not one.

**What this spec owes in return, and it is code, not prose.** compaction.md §8.3 rules *that*
`after` is called and where its append lands; the catalog text is this spec's to write. The
protection therefore does not exist until a consumer implements it, and no plan had one — the
gap that cross-review found. Ownership is now settled:

| Who | What |
|---|---|
| compaction's plan | Defines `core::compaction::CompactionHooks` (one method, `NoHooks` default) and ships **`ServerCompactionHooks`** in `server`, wired by `dispatch_submit_turn`, with a trivial `after` |
| todo's plan | Extends the same `ServerCompactionHooks::after` with its list re-injection |
| **this spec's plan** | Extends the same `ServerCompactionHooks::after` to **re-append the skill catalog `UserMessage`** at the hook's `at` step, taking `first_free_slot` and returning the next free slot |

Two consumers now share one `after` call, so `first_free_slot`'s return value is load-bearing
rather than decorative, and the order between todo and skills is the order `server` composes them
in — compaction.md §8.3 rules that the slot accounting makes either order correct.

**The re-appended catalog is re-rendered, not replayed.** It is rendered from the *frozen*
session index (Ruling S9 — the freeze is about what the model is told skills are, and a compaction
must not silently change that answer), and it carries `origin: UserOrigin::Skill` exactly as the
original did. A client can therefore tell the two apart only by step, which is correct: they say
the same thing.

Note that §4.2's argument cuts the same way twice: the catalog is *deliberately* shadowable, which
is what gives compaction the freedom to re-render it. Had it gone in the `Preamble`,
`AppendError::PreambleUnshadowable` would have made that impossible.

### 11.3 Subagents

`reports/deepagents.md` records dcode's `SubAgent.skills` field — delegated agents inherit an
explicit skill subset. Whether a Hephaestus subagent inherits the parent's catalog, a subset, or
nothing is the subagents spec's ruling, not this one's. The mechanism it would use already exists
here: a subagent session gets its own catalog message at its own first turn, from its own index.
Flagged, not decided.

### 11.4 Todo and MCP

**One coupling, added after cross-review (2026-09-01): todo and skills are the two consumers of
`CompactionHooks::after`**, through the single `ServerCompactionHooks` implementation compaction's
plan ships (§11.2's table). Todo lands first and extends it first; this spec's plan extends the
same struct rather than adding a second one, and the shared `first_free_slot` accounting is what
makes the two composable in either order. Beyond that: the todo tool would be a seventh entry in
`tools::catalog` and touches nothing here; MCP/extension-protocol activation adds an extension API
surface that this spec's methods do not overlap — though note that mcp.md also takes dispatch-thread
IO, which is why §13's Amendment 3 makes CLAUDE.md's exception paragraph a list rather than a count. If MCP servers grow their own skill-like prompt registry, that is a second catalog
and §12 Q5 records it as an open question rather than a conflict.

---

## 12. Open questions this spec does not answer

**Q1 — `$1..$N` positional arguments.** §6.1 defers them on grammar-duplication grounds. Trigger:
a measured skill whose usefulness depends on structured arguments that `$ARGUMENTS` cannot
express. The fix, if triggered, is a shared splitter in `protocol` that all three clients call,
not three parsers.

**Q2 — Skill authoring from inside the harness.** hermes's `skill_manage` and jcode's curator
(which *archives* stale agent-created skills and never deletes them —
`reports/hermes-agent.md`, `reports/jcode.md`) are the corpus designs. A write path has a
different risk profile and belongs in its own spec.

**Q3 — Walking up to a worktree root.** *(Half-answered by ruling, 2026-09-01.)* The **root**
half is decided: the three project roots hang off `project_root(cwd)` — the nearest `.git`
ancestor — so a session started deep in a monorepo sees the repository's skills, and skills and
memory agree on what `.hephaestus/` means (§3.1, memory.md §9.1). What remains open is the
**multi-level scan** opencode does: collecting skills from every ancestor between the cwd and the
repository root, which §3.1 still refuses because the listed set would depend on start depth.
Reopens if users report skills in an intermediate directory (a nested package inside a monorepo)
being invisible.

**Q4 — Compaction's treatment of the catalog. ANSWERED, 2026-09-01, and no longer open.**
compaction.md §8.3 ruled re-append-after through `CompactionHooks::after`; §11.2 records the
ruling and this spec's plan implements the consumer in `ServerCompactionHooks::after`. It is not
dormant: compaction lands before this spec and serves `Capability::Compaction` in both splits.
What remains is a *measurement*, not a question — whether a re-appended catalog's cache break is
worth its instrumented reason (§0.1's measurement 2, one compaction pass later).

**Q5 — A second catalog from MCP servers.** §11.4. If the extension protocol brings its own
prompt/skill registry, does it merge into `<available_skills>` or render separately? Merging
would make one block whose entries have two different invocation mechanisms, which sounds worse.
Unowned.

**Q6 — The `.claude/skills` trust question.** §2.3 and §6.3 refuse the two dangerous frontmatter
features outright, which makes trust-tiering unnecessary in v1. hermes gates project-tier skills
behind an explicit `hermes skills trust` command (`reports/hermes-agent.md`). If v1.1's
model-autonomous triggering lands, an untrusted skill becomes something the *model* can pull in
without the user's per-invocation act, and the trust question becomes live. Recorded now so v1.1
cannot skip it.

**Q7 — Does the frozen catalog need an escape hatch?** §4.5's honesty field tells the user their
new skill is invisible to the model; it does not give them a way to fix it short of a new session.
A `skills/reload` method that appends a replacement catalog message (dsh's design) is the obvious
answer and is deliberately not built. Trigger: the measurement in §0.1 showing users hitting it.

---

## 13. Amendments this spec requires

Each is made in the commit that makes it true, per CLAUDE.md's *"amend the spec in the same
change"*. The plan sequences them; several touch files owned by concurrent siblings and go through
the closure task.

**Amendment 1 — design.md 3.11 is narrowed and corrected.** Its current text — *"Read
Claude-compatible `SKILL.md` directories, progressive disclosure, name-only listing in context"* —
is wrong in two particulars now. The listing is **name and description**, not name-only (every
harness in the corpus that lists at all lists both, because a name alone cannot tell a model when
a skill applies). And "progressive disclosure" as pi and opencode practice it means *the model
fetches the body*, which Ruling M1 replaced with host-side expansion. The row's provenance column
gains dsh/hermes beside pi/opencode.

**Amendment 2 — CLAUDE.md's cache-prefix bullet. RESOLVED BY RULING; no action here** (revised
after cross-review, 2026-09-01). This spec raised that the bullet's *"project instructions,
skills, memory"* list is wrong about project instructions: they are the **second system-prompt
layer** (`crates/core/src/prompt.rs::assemble_system_prompt`), baked into the `Preamble` by
`finish_create_session` (`crates/server/src/dispatch.rs:1718-1727`), not an append-only user
message. The maintainer has ruled: **the sentence is corrected, the Preamble layer stays** — it is
deliberate per core-crate.md §10, and `UserOrigin::ProjectInstructions` being minted by nothing is
a vocabulary leftover, not evidence of an unbuilt design. The correction is made by
**memory-plan's Amendment 4**, which owns the bullet. This spec's own claim on the bullet is
narrower and unaffected: skills *are* append-only user messages, and §4.4 implements exactly that.

**Amendment 3 — CLAUDE.md's `Server::handle` paragraph becomes an enumerated, extensible list**
(revised after cross-review, 2026-09-01). The draft said *"'One narrow exception' becomes two"*.
Counting in prose is the defect: mcp.md also puts IO on the dispatch thread, and a document that
says "two" while three things are true is worse than one that says none. The paragraph is
therefore **rewritten as a numbered list of narrow dispatch-thread IO exceptions**, each entry
naming the method, the condition, the production type and its date:

1. `models/list` on a provider-less production build (`RediscoveringNoProviders`, 2026-08-30) —
   one bounded local re-discovery probe before answering.
2. `turn/submit` and `session/create` skill resolution (`SkillSource`, 2026-09-01) — one
   `FsOperations` read of the skill roots, §5.2.

The list is explicitly declared **open for appending**, and the sentence that closes it says so:
a later subsystem adds an entry rather than re-deciding the doctrine or contradicting the count.
The invariant itself is unchanged and restated above the list — no threads, no sockets, syscalls
through an injected seam only (diffs-plan.md Global Constraint 7's reading).

**Amendment 4 — docs/experiments/README.md's Skills row gains a hypothesis and a measurement
plan.** It currently carries only a claim. §0.1 supplies both, and the plan's **first** task
records them — before implementation, as design.md 1.7 requires — with the result block written by
the closure task.

**Amendment 5 — events-crate.md §3/§4: the journal-event census moves current → current+2, and
`UserOrigin` gains a variant.** §8.2. Stated as a delta, not a pair of numbers (revised after
cross-review, 2026-09-01): the constant is **30** in the tree this spec was written against and
todo lands one more before this does, so the absolute is not knowable from here — read
`JournalEvent::VARIANTS`, add two. The closed-surface count (5) is explicitly unchanged, and the
amendment says so in words, because a reader counting new event types should not have to infer it.

**Amendment 6 — server-crate.md §6.4.4's validation table gains a `skill/list` row**, and §5's
method table gains the method. `turn/submit`'s row gains its new field.

**Amendment 7 — core-crate.md §13 Q5 gains a second citer.** The "not re-injected mid-session"
ruling was written about project instructions; §4.5 now leans on it for skills, and the Q should
name both so a future reader reopening it knows the blast radius.

**Amendment 8 — web-client.md §9's `PORTED` table gains two rows and §10.4's partition gains one
method.** Both are mechanically forced by the build; the amendment is the prose.

**Amendment 9 — AGENTS.md gains Ruling S12** (a skill body is inert text; no command execution,
no file inclusion) in its short-form hard rules. It is a security constraint a future contributor
would otherwise reasonably relax, and short-form is where such rules are read.
