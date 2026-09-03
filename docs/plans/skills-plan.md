# Implementation Plan — skills (`core::skills`, the catalog, host-side expansion, `skill/list`)

**Status: COMPLETE — 2026-09-03.** All eighteen tasks landed (Tasks 1–6 in `b239ca8`, Tasks 7–10
and 14–15 in `10b972d`, Tasks 11–12 and 16–17 in `058fb23`, Task 18 — this closure — on top of it).
Every amendment below is applied or verified: Amendments 1, 5, 6, 7, 8, 9, 11 and 12 written in
Task 18; Amendment 3 landed early in Task 9 (the hard rules must never be stale, not even for one
commit); Amendment 4's hypothesis and measurement plan written in Task 1 and its **Result block**
written in Task 18; Amendment 2 required no action and was **verified present** in CLAUDE.md —
memory-plan's Amendment 4 owns that sentence and had already corrected it; Amendment 10 required
no action and the crate list was **checked** rather than rediscovered. The result — including the
cache measurement, two falsified sub-predictions, one unregistered `ErrorData` cost, and the one
half of the hypothesis that could not be measured on this machine and was **not** softened to fit
— is the Skills row of [docs/experiments/README.md](../experiments/README.md).

Executable by implementer subagents working test-first. **Eighteen tasks** in dependency order;
each is self-contained given the Global Constraints plus that task's own text, and each is
independently re-launchable from a partially-built tree. The tree compiles and
`cargo test --workspace` is green **after every task**, not only at the end.

Spec: **[docs/design/skills.md](../design/skills.md)** (2026-09-01) — **authoritative**. Its
rulings (S1–S14) and the two maintainer rulings it records (M1, M2) are decided; this plan
sequences them and does not reopen them. Where implementing one surfaces a contradiction with a
sibling spec, it goes in [Amendments this plan requires](#amendments-this-plan-requires) rather
than being patched silently.

Parent decision records: **[docs/design.md](../design.md)** — 1.7 (every deferred capability is an
experiment), 2.7 (the frozen prompt, the append-only rule, cache-prefix stability), 3.8 (project
instructions), 3.9/3.11 (the interop stance and the skills row), 4.1 (the config precedence
chain). Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md).

Siblings, all merged and shipped: [events-crate.md](../design/events-crate.md) §3, §4, §8.2;
[core-crate.md](../design/core-crate.md) §10, §13 Q5; [server-crate.md](../design/server-crate.md)
§5, §6.4, §6.4.4; [tools-crate.md](../design/tools-crate.md) §5;
[protocol-amendments-gui.md](../design/protocol-amendments-gui.md) §5, §6;
[web-client.md](../design/web-client.md) §3, §7.3, §9, §10.4;
[tui-crate.md](../design/tui-crate.md) §5.3; [cli-crate.md](../design/cli-crate.md) §4.1.

Experiment charter: [docs/experiments/README.md](../experiments/README.md) — the **Skills loading**
row. It has a claim but **no hypothesis, no measurement plan and no result**. Task 1 writes the
first two *before any implementation*; Task 18 records the third.

Form and closest content precedent: **[diffs-plan.md](diffs-plan.md)** — a subsystem landing across
`events`/`protocol`/`server`/`web` with two version constants moving, whose Global Constraints
numbering, part structure, and amendment discipline this plan copies. Content precedent for the
`server` seam: **[protocol-amendments-gui-plan.md](protocol-amendments-gui-plan.md)** (a vocabulary
change across four crates).

---

## What this plan owns

The **Skills loading** row of docs/experiments/README.md — one row, in full, at the v1 scope
skills.md §0 defines.

**Not in scope, by ruling. A task that seems to need one of these is a plan defect to raise
rather than a scope to reinterpret:**

- **No model-autonomous triggering.** skills.md §5.4, Ruling M2. v1.1, measured separately. Its
  mechanism is already chosen and costs nothing on top of this plan.
- **No skill authoring, editing or management from inside the harness.** skills.md §12 Q2.
- **No bundled `references/`/`scripts/`/`assets/` mechanism.** skills.md §2.4, deferred with a
  trigger. The `path` attribute in the expansion wrapper is the whole v1 answer.
- **No `` !`bash` `` pre-execution and no `@file` inclusion, ever.** skills.md §6.3, Ruling S12.
  This is a security ruling; a task that adds either has broken the orchestrator's choke point.
- **No `$1..$N` positional arguments.** skills.md §6.1. `$ARGUMENTS` only.
- **No `skill/invoke` method.** skills.md §7.1. Invocation is a field on `turn/submit`.
- **No `skills/reload`.** skills.md §12 Q7. The catalog is frozen; the honesty field explains it.
- **No new crate, no new external Rust dependency, no seventh tool.** skills.md §1.1, §0.1.
- **No `disallowed-tools` enforcement.** skills.md §2.3. Read, recorded, ignored — *loudly*.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.** Code
comments cite these by number, as `core`'s, `gateway`'s and `vcs`'s already do ("Global
Constraint 11").

### Inherited — preconditions, not suggestions

1. **The closed surface stays at five.** `SurfaceEvent::VARIANTS` == 5 after every task. No task
   may add a surface variant. The catalog and every expanded body ride `UserMessage`; the two new
   event types are `JournalEvent`s and `project()` continues to ignore every one of them
   (skills.md §9). A task that believes it needs a sixth surface variant must **stop and report**
   (CLAUDE.md's own words).
2. **Exactly one `Preamble` per session, and this plan never touches it.** No task appends,
   rewrites, reads or re-authors a `Preamble`; `assemble_system_prompt` gains no fourth layer.
   skills.md §4.2 argues this at length. A task that adds the catalog to the system prompt has
   inverted the spec's spine.
3. **Cache-prefix stability.** Nothing rewrites history. The catalog is authored once, at the
   session's first step, and never re-authored (skills.md §4.5). Any cache break this subsystem
   causes must be instrumented with a *reason* through the existing `CacheObservation`/
   `PrefixWitness` machinery — that instrumentation is Task 18's measurement, not an afterthought.
4. **`core` names no `std::fs` and no `std::process::Command`.** Every read in
   `crates/core/src/skills/` and `crates/core/src/instructions.rs` goes through `&dyn FsOperations`
   (`crates/tools/src/ops/mod.rs`). The precedent is `crates/core/src/prompt.rs:74`'s
   `read_project_instructions(fs: &dyn FsOperations, cwd: &Path)`; copy its shape exactly. Test
   modules may use `std::fs` to build fixtures, as `prompt.rs`'s own tests already do.
5. **No new dependency, internal or external.** `ALLOWED` and `EXTERNAL` in
   `scripts/check_boundaries.py` do not change — not one row. Not `serde_yaml`, not any YAML
   crate, not `sha2` if `events`/`server` already has a hasher reachable within the boundary map
   (check first; if no hasher is reachable from the crate that needs one, **raise it** — do not
   add a dependency). A task that believes it needs a dependency has found a spec defect.
6. **No new crate.** skills.md §1.1, Ruling S1. `crates/core/src/skills/` is a module.
7. **No new tool.** design.md 3.3's six-tool catalog is untouched. `tools::catalog()` returns the
   same six after every task, and a test asserts it.
8. **No async runtime.** Every scan and read is blocking, on the dispatch thread, exactly where
   `read_project_instructions` and `vcs::capture` already run.
9. **Determinism.** No `HashMap`/`HashSet` anywhere iteration order can reach an event, a
   serialized value, or a rendered string (CLAUDE.md). `Vec`/`BTreeMap`. This bites in
   `discover.rs`, where the natural shape is a name-keyed map for shadow detection — use a
   `BTreeMap<String, …>` for the winner table and emit a `Vec` sorted by name.
   `FsOperations::read_dir` already returns entries sorted by name; do not re-sort and do not
   assume it without citing the seam's own doc.
10. **`SessionStore` stays the single writer. `DB_SCHEMA_VERSION` does not move.** No connection,
    no table, no column, no index. If a task believes it must, skills.md §8.1 has been violated —
    stop and report.
11. **Constants cite provenance.** Every `pub const` this plan adds lands in
    `crates/core/src/config.rs` with a `PROVENANCE:` comment and is covered by that module's
    existing `include_str!` self-reading test. skills.md §2.6 supplies all five values and their
    provenance verbatim; `PROVENANCE: NONE — an invented bound, flagged as such` is a legitimate
    provenance and two of the five carry it.
12. **Honesty states are values, never errors.** No function in `crates/core/src/skills/` returns
    a `Result` whose error is a `SkipReason`. `SkillIndex { listed, skipped, roots_scanned }` is
    the return channel for absence, malformation, unreadability and shadowing (skills.md §2.5,
    `sandbox::confine`'s exact shape). A task that adds a `?` where a `SkipReason` belongs has
    broken the doctrine. **A missing root directory is not a skip** — it is
    `ScannedRoot { exists: false }`.
13. **No exhaustive match gets a `_` arm** — on `UserOrigin`, `SkipReason`, `SkillRoot`,
    `JournalEvent`, `Capability`, `ErrorData`, `Response`, `Request`, or `Command`. Adding a
    variant must be a compile error, in Rust and — via `web/`'s total records — in TypeScript.
14. **Lints.** `#![deny(missing_docs)]` applies; every new public item is documented. Edition
    2024, default `cargo fmt`.
15. **Test-first**, tests inline as `#[cfg(test)] mod tests` unless a task says otherwise
    (end-to-end suites live in `crates/*/tests/`).
16. **Amend in the same commit.** When behaviour differs from what a spec says, the spec changes in
    that commit or the change does not land (CLAUDE.md). Amendments this plan already knows it
    needs are listed at the bottom; a new one is **raised**, not absorbed.

### Specific to this plan

17. **Version constants move by a *delta*, not to a number.** `PROTOCOL_VERSION` bumps by exactly
    one per commit that changes the wire vocabulary, and is never bumped ahead of a change
    (protocol-amendments-gui.md §6.2). This plan makes **two** such commits: Task 8 (the event
    vocabulary and `turn/submit`'s field) takes it current → current+1; Task 12 (the method) takes
    it current+1 → current+2. It was **12** at the commit this plan was written against (*derived,
    and known stale: compaction and todo each bump it before this plan starts*). **Read the
    constant, add one; never write a literal from this document.** The same rule covers every
    census in this plan — `JournalEvent::VARIANTS`, `Request::METHODS`, `Response::VARIANTS`,
    `Capability`'s arm count: deltas in the text, deltas in the assertions, and any absolute that
    appears anywhere in this plan is a *derived* observation of the tree at drafting time, not a
    target. Task 18 records the actual values reached against the predicted deltas, and the delta
    is the falsifiable claim.
18. **`SCHEMA_VERSION` bumps by exactly one, exactly once, in Task 7**, with its comment gaining
    its own line in the style events-crate.md §8.2 shows. Every task before 7 leaves it alone;
    every task after 7 must not touch it.
19. **The catalog is frozen; invocation is live.** Two different resolutions, deliberately
    (skills.md §4.5). The index behind the catalog is scanned once, at `session/create`. The index
    behind an expansion is scanned fresh, at `turn/submit`. A task that "optimises" these into one
    cached scan has silently reversed Ruling S9 — the divergence is the feature.
20. **The human's content is always the last prelude slot.** skills.md §4.4. `turn.rs` currently
    hardcodes slot 0 for the first step's user content; Task 8 changes that, and **Task 8's own
    text requires finding every place that assumes "the user's message is slot 0"** — production
    code, tests, and the TUI/web projections — rather than leaving them to fail later.
21. **`Server::handle` purity: one more enumerated exception, and its four guards.** Task 9 takes
    it, under Ruling M1, scoped exactly as skills.md §5.2's table specifies: (a) a trait method
    with a no-op default that every test double and `NoProvidersConfigured` keep, (b) a dated
    module-doc paragraph in the same shape as the 2026-08-30 one, (c) a **census test** walking
    every `AgentIngredients` impl in `dispatch.rs` and asserting `skills().is_none()` for all but
    the named production type, (d) an injectable production type provable with a fake
    `FsOperations`. **CLAUDE.md's `Server::handle` paragraph is rewritten in the same commit as an
    enumerated, appendable list of dispatch-thread IO exceptions** (Amendment 3, revised after
    cross-review, 2026-09-01 — *not* "one becomes two": mcp lands after this plan with a third
    entry, so a prose count would be stale on arrival). A task that takes IO into `handle` by any
    other route has not followed the precedent.
22. **A skill body is untrusted, repository-controlled input.** It reaches the model and it reaches
    a render surface. The web sanitizer applies (web-client.md §7.3), `dangerouslySetInnerHTML`
    stays banned, and no expansion step may interpret the body as anything but text (Ruling S12).
    Identical to diffs-plan.md Global Constraint 20, for identical reasons.
23. **The parity registries are part of the deliverable, not follow-up.** A task that lands a
    `Command` variant, a `Request` variant or a `UserOrigin` variant and leaves
    `npm --prefix web run check`, `python3 scripts/check_boundaries.py`, or
    `cargo test --workspace` red has not finished.
24. **Every root path is derived server-side.** No client ever supplies a filesystem path to this
    subsystem. `skill/list` takes a `SessionId` and the server reads the cwd from the session
    summary (skills.md §7.1 — the `log/export` lesson, gateway-crate.md §9). A task that adds a
    path parameter to any protocol shape here has reintroduced exactly that hole.

---

# Part 0 — the charter

## Task 1: the experiment record, written before any code

**Why first.** design.md 1.7: a deferred capability needs a hypothesis and a measurement plan in
`docs/experiments/README.md` *before any implementation*. The Skills row today carries a one-line
claim and nothing else. Every other graduated capability (TUI, GUI, Electron, diffs) went through
this, and diffs-plan.md put its record last only because its hypothesis already lived in gui.md §0.
This one has no parent hypothesis, so it goes first.

**Do:** add the hypothesis and measurement plan from skills.md §0.1 to the Skills loading row,
verbatim in substance — the pre-registered counts, the four measurements (the census, **the cache
measurement**, the honesty states, the Playwright flow), and the "known before starting"
paragraph. Leave the Result block absent; Task 18 writes it.

**Done:** the row names a falsifiable prediction, and a reader can tell what would falsify it
without opening skills.md. No code changed; `cargo test --workspace` is untouched and green.

---

# Part I — the reader (no protocol change, no version bump)

Tasks 2–6 add a module nothing calls yet. `cargo test --workspace` stays green throughout and no
client, wire type or constant moves. This is deliberate, copying diffs-plan.md's Part I: the
riskiest and least reversible part of the change (a `SCHEMA_VERSION` bump) does not begin until
the subsystem underneath it is proven.

## Task 2: `core::instructions` — the shared seam, with a live caller

**Do:** create `crates/core/src/instructions.rs` holding the three shared pieces skills.md §1.2
names, and **refactor `prompt.rs::read_project_instructions` onto them in the same task**, so the
sharing is proven by an existing caller rather than asserted for a future one.

- `Root` — a ranked, scoped directory identity (project/global × native/claude/agents), with a
  `rank(&self) -> u8` and no `Ord` derived from field order (an explicit rank, so reordering the
  enum cannot silently reorder precedence).
- `RootChain::resolve(project_root: &Path, home: Option<&Path>, leaf: &str) -> Vec<ResolvedRoot>`
  — pure, no IO, returns the six paths of skills.md §3.1 in rank order. **The third parameter is the
  point** (revised after cross-review, 2026-09-01: the draft's prose promised it and the draft's
  signature omitted it, so memory could not reach its own leaf through the shared seam). The
  chain owns the six ranked *parents*; the caller names what hangs off each one — `"skills"`
  here (a directory), `"MEMORY.md"` for memory (a file). `ResolvedRoot` carries the joined path
  and the `Root` it came from. `home: None` (no home directory discoverable) yields the three
  project roots only, and is a value, not an error. **memory-plan's Task 2 declares and consumes
  this exact three-argument signature**; anywhere the two-argument `resolve(cwd, home)` survives
  in a sibling document it is superseded, and the closure task says so rather than letting two
  signatures land.

  `cwd` here is the **session's** cwd, and the three project parents are resolved against
  `tools::roots::project_root(fs, cwd)` — the nearest `.git` ancestor, falling back to `cwd`
  (skills.md §3.1's Ruling S7 as revised, memory.md §9.1's carve-out). `project_root` lives in
  `tools`, not here, because the `memory` tool needs it and `tools` may not depend on `core`;
  **this task does not create it** — memory-plan Task 1 does, and if memory has not landed yet
  (it lands after this plan), this task creates `crates/tools/src/roots.rs` with `project_root`
  **alone**, exactly as memory-plan Task 1 describes it, so whichever lands first owns it and the
  second consumes it. The walk needs `fs`, which is why it is the **caller's** job and
  `resolve`'s first parameter is the already-resolved project root rather than the raw cwd — that
  is what keeps the "pure, no IO" property test (1) below asserts. `instructions` exposes one thin
  `resolve_for_cwd(fs, cwd, home, leaf)` that does the walk and then calls `resolve`; it is the
  only IO-taking item in the pair, and it is what `server` calls.
- `read_text(fs: &dyn FsOperations, path: &Path, cap: usize) -> ReadOutcome` — `Present(String)`
  / `Absent` / `TooLarge { bytes }` / `Unreadable { io_kind }`. Lossy UTF-8, never panics, never
  returns `Err`.

**Tests first:** (1) `RootChain::resolve` is pure and its order is exactly skills.md §3.1's table,
asserted against a literal expected `Vec` — the order is a ruling, so it is pinned by a test that
fails on a reorder. (1b) The **same** `resolve` call with `leaf: "MEMORY.md"` yields the six
memory paths — memory's leaf reached through the shared seam, asserted here rather than
discovered by memory-plan, because a seam with one caller's leaf hardcoded is not a seam.
(1c) `resolve_for_cwd` over a fake `FsOperations` returns the *repository's* roots from a nested
cwd (`<repo>/crates/vcs` → `<repo>/.hephaestus/skills`) and falls back to the cwd itself when no
`.git` ancestor exists — the two halves of `project_root`, and the reason skills and memory now
agree on what `.hephaestus/` means. (2) `home: None` yields three roots. (3) `read_text` on a missing file is
`Absent`, on a directory is `Unreadable`, on an over-cap file is `TooLarge` carrying the real byte
count, on invalid UTF-8 is `Present` with replacement characters. (4) `read_project_instructions`'s
own existing three tests (`agents_md_wins_over_claude_md` and friends) still pass **unchanged** —
that is the proof the refactor preserved behaviour.

**Done:** `prompt.rs::read_project_instructions` is implemented over `instructions::read_text`, its
doc comment gains a line naming the shared seam and pointing at skills.md §1.2, and no behaviour
changed. `check_boundaries.py` green with no row edited.

## Task 3: `core::skills` — the vocabulary, no IO

**Do:** create `crates/core/src/skills/mod.rs` with the types and nothing that touches a
filesystem: `Skill`, `SkillIndex`, `SkillSkipped`, `ScannedRoot`, `SkipReason` (skills.md §2.5's
ten variants, verbatim), `SkillRoot` (re-exported from `instructions::Root`), and
`SkillIndex`'s accessors — `listed_sorted()`, `find(name)`, `is_empty()`.

**Tests first:** (1) `SkipReason` is matched exhaustively with no `_` arm in a `reason_label`
helper — adding a variant is a compile error (Global Constraint 13). (2) `SkillIndex::find` is
exact-match only, never prefix or fuzzy — a fuzzy match here would make invocation ambiguous
across clients. (3) The types hold no `HashMap`/`HashSet` (Global Constraint 9), asserted by
inspection in the module doc and by the fact that no such import exists.

**Done:** `crates/core/src/lib.rs` re-exports the vocabulary. Nothing constructs a `SkillIndex`
yet.

## Task 4: `frontmatter.rs` — the hand-rolled parser and its documented incompleteness

**Do:** implement skills.md §2.2's parser: a `---` fence at byte 0, a closing `---` fence, and
`key: value` single-line scalars for exactly `name` and `description`, with optional surrounding
single or double quotes stripped and **no escape processing**. Every other line in the block is
skipped and its key (the text before the first `:`) is recorded in `unparsed_keys: Vec<String>`.

**The module doc must say, in these words, that this is not a YAML parser**, and must name the
constructs it does not support and what they produce: `description: >` followed by an indented
block yields a missing description and therefore a **skipped** skill, not a truncated one.

**Tests first, and the incompleteness cases are the interesting half:** (1) a well-formed block
with both keys. (2) No fence at byte 0 → `NoFrontmatter`; a leading blank line before the fence is
*also* `NoFrontmatter`, deliberately (byte 0 means byte 0). (3) Opening fence, no closing fence →
`UnterminatedFrontmatter`. (4) `name` present, `description` absent → `MissingDescription`.
(5) `description: >` + indented block → `MissingDescription`, **asserted explicitly as the
documented behaviour, with the test named for it** — this is the case a future reader will suspect
is a bug, so the test is where the answer lives. (6) Quoted values, both quote styles, unwrapped.
(7) `disallowed-tools: [bash]` lands in `unparsed_keys` and the skill still parses (skills.md
§2.3). (8) A `:` inside a value (`description: it does x: y`) splits on the *first* colon only.

**Done:** parsing is a pure function of a `&str`. No IO in this file.

## Task 5: `discover.rs` — the walk, precedence, shadowing and the caps

**Do:** `discover(fs: &dyn FsOperations, cwd: &Path, home: Option<&Path>) -> SkillIndex`. It gets
its six roots from `instructions::resolve_for_cwd(fs, cwd, home, "skills")` — so the three project
roots hang off `project_root(cwd)`, not the raw cwd (Ruling S7 as revised, Task 2). For each
of the six roots in rank order: `read_dir` the root (absent → `ScannedRoot { exists: false }`,
**not** a skip); for each entry that is a directory, `read_text` its `SKILL.md`; parse; validate
name-equals-directory (Ruling S3) and the slug regex; check the description cap; check the body
cap; then either list it or record a `SkillSkipped` with its reason.

Shadowing: a name already listed by a lower-numbered rank is `Shadowed { by_root }` — recorded,
never silently dropped (Global Constraint 12).

Caps: `SKILL_COUNT_MAX` stops listing (further candidates are skipped with a reason);
`SKILL_DIR_SCAN_MAX_ENTRIES` stops a single root's scan and sets `ScannedRoot { truncated: true }`.

The slug check is a hand-rolled character walk against `^[a-z0-9][a-z0-9-]{0,63}$` — **no regex
crate** (Global Constraint 5).

**Tests first, all against a fake `FsOperations`** (a `BTreeMap<PathBuf, Vec<u8>>`-backed double
living in this module's test submodule — deterministic, no temp directories, and it makes the
six-root precedence table testable in one fixture): (1) the full precedence table — the same name
in all six roots resolves to rank 0 and produces five `Shadowed` entries naming the right winner.
(1b) A fixture with a `.git` at `<repo>` and a cwd of `<repo>/crates/vcs` finds the skills in
`<repo>/.hephaestus/skills/` and **not** in `<repo>/crates/vcs/.hephaestus/skills/` — Ruling S7's
revision, pinned where a reader will look for it.
(2) Project beats global; native beats interop within a scope. (3) A missing root is
`exists: false` and produces no skip. (4) `NameMismatch` carries the declared name. (5)
`BodyTooLarge` carries the real byte count. (6) `Unreadable` for a `SKILL.md` that is a directory.
(7) Ordering: `listed` sorted by name, `skipped` sorted by `(root_rank, name)`, and a fixture
whose insertion order differs from both proves the sort is real. (8) `SKILL_COUNT_MAX` and
`SKILL_DIR_SCAN_MAX_ENTRIES` both fire and both are visible in the result. (9) One test with a
**real** `LocalFsOperations` and a real temp directory, mirroring `prompt.rs`'s own test style —
so the seam itself is exercised, not only the double.

**Done:** `discover` is total. It returns a `SkillIndex` for every input including a nonexistent
cwd.

## Task 6: `catalog.rs` and `expand.rs` — the two renderings

**Do:** two pure functions over a `SkillIndex`.

`render_catalog(index: &SkillIndex) -> Option<String>` — skills.md §4.3's `<available_skills>`
block, entries in `listed` order, `None` (not an empty block) when `listed` is empty. Over
`SKILL_CATALOG_MAX_BYTES`, entries drop from the end and a final `- (N more skills omitted: …)`
line is added, so the block is *always* within budget and *always* says what it dropped.

`expand(skill: &Skill, body: &str, arguments: Option<&str>) -> Expansion` — `$ARGUMENTS`
substituted at every occurrence; when the body contains none, a trailing
`<arguments>…</arguments>` block (Ruling S11's fallback); arguments truncated at
`SKILL_DESCRIPTION_MAX_BYTES` with a visible marker; the `<skill name= path=>` wrapper added last.
`Expansion` carries `substituted: bool` because `JournalEvent::SkillExpanded` records it.

**Tests first:** (1) An empty index renders `None` — this is the "near-zero cost in the common
case" claim, so it is a test. (2) The block is byte-identical for the same index across runs
(determinism, and it is what makes the digest meaningful). (3) The budget fires, drops from the
end, and the footer names the right N. (4) A single skill whose description alone exceeds the
budget still produces a valid block with a footer — the degenerate case must not panic or produce
a half-line. (5) `$ARGUMENTS` substituted at multiple occurrences including inside a code fence
(deliberate, skills.md §6.2). (6) No `$ARGUMENTS` → the trailing block, and `substituted == false`.
(7) `arguments: None` and a body with `$ARGUMENTS` → substituted with the empty string, no
trailing block. (8) Over-long arguments truncated with the marker, not refused. (9) A body
containing `` !`rm -rf /` `` and `@/etc/passwd` passes through **as literal text** — the test is
named for Ruling S12 so nobody removes it (Global Constraint 22).

Also in this task: the five constants land in `crates/core/src/config.rs` with skills.md §2.6's
provenance text verbatim, and the module's existing self-reading `include_str!` test covers them.

**Done:** the whole reader is implemented and tested with zero callers. `cargo test --workspace`
green; no constant outside `config.rs` moved.

---

# Part II — the event and the expansion (`SCHEMA_VERSION` +1, `PROTOCOL_VERSION` +1)

## Task 7: `events` — `UserOrigin::Skill`, the two journal events, the bumps, the census

**Do:** add `UserOrigin::Skill` (skills.md §4.4), `JournalEvent::SkillIndexed` and
`JournalEvent::SkillExpanded` (skills.md §8.2's field lists, verbatim). Bump `SCHEMA_VERSION` by
**exactly one — current → current+1** — with its own comment line (Global Constraint 18). Move
`JournalEvent::VARIANTS` to **current+2** and update its census test.

**Deltas, never literals** (revised after cross-review, 2026-09-01). An earlier draft of this task
said "29 → 31" and "3 → 4". Both were already wrong when written and are wronger on landing:
`JournalEvent::VARIANTS` is **30** at the commit this plan was written against
(`crates/events/src/journal.rs:298` — diffs already moved it; *derived*), and todo, which lands
immediately before this plan, adds one more and takes `SCHEMA_VERSION` to 4 itself (*derived*). **Read both constants,
add the delta, and write no number from this document into the tree.** The written test asserts
the *delta* — it captures the pre-change count in the same commit's diff and asserts two new
names appear — not an absolute global, so a sibling's landing cannot make it fail for the wrong
reason.

**The closed-surface assertion is part of this task, not implied:** a test asserting
`SurfaceEvent::VARIANTS == 5` after the change, and a test asserting `project()` yields no bytes
for either new journal event. skills.md §9's table claims both; Task 7 proves them.

**Tests first:** (1) `SurfaceEvent::VARIANTS == 5`. (2) Both new journal events round-trip through
serde. (3) `project()` ignores both. (4) A `UserMessage` with `origin: Skill` projects identically
to one with `origin: Human` — the origin is metadata for clients, not something the projection
branches on. (5) The census tests (`JournalEvent::VARIANTS`, the `NAMES` list) fail before the
constant is updated, proving they are load-bearing.

**Done:** `SCHEMA_VERSION` is exactly one higher than the commit before this task left it, and
`JournalEvent::VARIANTS` exactly two higher — stated as the diff, not as a value, so the criterion
survives a sibling landing first. `crates/tui/src/render.rs:168` and `crates/cli/src/render.rs:274`
each gain a `UserOrigin::Skill` arm — both match exhaustively today with no `_` arm, so this is a
compile error until done, and handling it here (rather than in Part IV) is what keeps the tree
green after every task.

## Task 8: `core::turn` — the prelude slot ordering, and the audit it forces

**Do:** `Agent::run_turn` gains an `injections: Vec<PreludeInjection>` parameter —
`{ origin: UserOrigin, content: Vec<ContentBlock> }` — appended as prelude `UserMessage`s at slots
`0..N` of step `(turn, 0)`, with the human's own content at slot `N` (Global Constraint 20,
skills.md §4.4).

**The audit is the task, not a side effect.** `turn.rs`'s current `slot: 0` hardcode is one line;
the assumption "the first step's user message is slot 0" may be spread across production code,
tests, the TUI projection, and `web/src/projection/`. Find every one, by grep and by reading, and
either fix it or record it. A task that changes the one line and leaves a projection quietly
mis-attributing messages has done the easy half.

**Tests first:** (1) Zero injections → byte-identical behaviour to today, asserted against the
existing turn tests, which must pass **unchanged**. (2) Two injections → slots 0, 1, human at 2,
all in `Lane::Prelude` of step `(T,0)`, no `AppendError::KeyOccupied`. (3) Injections only, no
human content → the submission is legal and the turn runs (this is the REPL's `skill <name>` form,
Task 15). (4) Injections are appended *before* `RequestStarted`, so the model sees them in the
same request. (5) An injection on a step other than 0 is not expressible — the parameter is
consumed at step 0 and the type makes a second use impossible.

**Done:** `core`'s own tests are green and the injection path has no caller yet.

## Task 9: `server` — the `SkillSource` seam and the second purity exception

**Do:** exactly what Global Constraint 21 and skills.md §5.2 specify, and nothing more.

- `trait SkillSource` in `dispatch.rs`: `fn index(&self, cwd: &Path) -> SkillIndex` and
  `fn read_body(&self, skill: &Skill) -> ReadOutcome`.
- `AgentIngredients::skills(&self) -> Option<&dyn SkillSource>`, defaulting to `None`, with the
  doc comment skills.md §5.2 quotes — including the sentence naming which types keep the default
  and why the "no IO" testing story survives.
- `LiveSkillSource::new(fs: Box<dyn FsOperations>, ...)` — the injectable production type
  (guard 4). `LiveIngredients` returns it; `NoProvidersConfigured`, `RediscoveringNoProviders`,
  `EchoIngredients` and every `#[cfg(test)]` double keep the default `None`.
- The module-doc paragraph: *"A second exception, 2026-09-01"*, in the same shape as the
  2026-08-30 one, naming the method, the condition, the production type, and pointing at
  skills.md §5.2.
- **The census test (guard 3):** a test enumerating every `AgentIngredients` impl in this crate and
  asserting `skills().is_none()` for all but `LiveIngredients` and one named test double. This is
  stronger than the first exception's guard, which relies on "every existing test happens to keep
  the default" — a census cannot rot.

**Tests first:** (1) The census. (2) `LiveSkillSource` over a fake `FsOperations` produces the same
`SkillIndex` `core::skills::discover` does — proving the production path is exercised without a
real filesystem. (3) A bare `Server::new` still does zero filesystem IO on every existing path.

**Done:** **CLAUDE.md's `Server::handle` paragraph is rewritten in this commit as an enumerated,
appendable list** (Amendment 3, revised after cross-review, 2026-09-01). Not "one becomes two":
counting in prose is the defect. The paragraph keeps its invariant sentence — `handle` is a pure
`(state, frame) -> Vec<frames>` function, no threads and no sockets (syscalls through an injected
seam are not the thing forbidden, diffs-plan.md Global Constraint 7) — and then carries a
**numbered list of narrow dispatch-thread IO exceptions**, each entry naming the method, the
condition, the production type and its date:

1. `models/list` on a provider-less production build (`RediscoveringNoProviders`, 2026-08-30) —
   one bounded local re-discovery probe before answering.
2. skill resolution on `session/create` and `turn/submit` (`SkillSource`, 2026-09-01) — one
   `FsOperations` read of the skill roots (skills.md §5.2).

The closing sentence states that **the list is open for appending**: a later subsystem that takes
dispatch-thread IO adds an entry here, with its own date and production type, rather than
re-deciding the doctrine or contradicting a count. This is deliberate and load-bearing — mcp
lands after this plan and does the same thing, and its plan appends entry 3 rather than arguing
that its IO is not an exception. A task that writes "two exceptions" anywhere in CLAUDE.md has
recreated the defect this amendment exists to remove.

## Task 10: `protocol` + `server` — `turn/submit.skills`, resolution, expansion, journaling

**Do:** `Request::SubmitTurn` gains `skills: Vec<SkillInvocation>` (default empty, so an old
client's frame still deserializes into a legal request — but the version bump makes that moot;
the default is for ergonomics, not compatibility). `PROTOCOL_VERSION` current → current+1
(Global Constraint 17).

`dispatch_submit_turn`, before `Agent::new`:
1. If `skills` is empty and `ingredients.skills()` is `None`, nothing changes at all — the
   existing path is byte-identical. **This is a test.**
2. Otherwise scan **fresh** (Global Constraint 19), resolve every name, and on the first
   unknown name emit `ErrorData::UnknownSkill { name, known }` and **append no events**. On an
   unreadable body, `ErrorData::SkillUnreadable`, same rule.
3. Expand each in list order; build the `PreludeInjection` vec for Task 8's parameter.
4. Append one `JournalEvent::SkillExpanded` per skill, recording the slot the injection took.

`session/create` additionally: scan once, render the catalog, stash it on the session state as the
frozen catalog, and append `JournalEvent::SkillIndexed` (with `catalog_appended: false` at this
point — the catalog message itself lands at the first turn). The first `turn/submit` prepends the
frozen catalog injection if it has not yet been appended, and updates nothing afterwards
(Ruling S9).

**And, in this same task: the compaction re-append, which is a BLOCKER's resolution and not a
nice-to-have** (added after cross-review, 2026-09-01). compaction.md §8.3 ruled that the skills
catalog is re-appended after a compaction pass through `CompactionHooks::after` — and until this
step exists, **no plan implements a consumer**, so the ruling protects nothing and a compaction
silently deletes the model's knowledge that skills exist. It lands here rather than in a
nineteenth task because the state it needs (the frozen catalog, stashed on the session above) and
the file it edits (`dispatch.rs`'s `dispatch_submit_turn` wiring) are already this task's.

- compaction's plan ships **`ServerCompactionHooks`** in `server` — the `CompactionHooks` impl,
  wired by `dispatch_submit_turn`, with a trivial `after`. Todo's plan (landing between
  compaction and this one) extends the same struct with its list re-injection.
- **This task extends the same `ServerCompactionHooks::after`** — it does not add a second hook
  type, a second trait, or a parallel mechanism (compaction.md §8.7 Note 1 forbids exactly that)
  — to re-append the frozen catalog as a `UserMessage` with `origin: UserOrigin::Skill` at the
  hook's `at` step, starting at the `first_free_slot` it was handed and **returning the next free
  slot after it**, so it composes with todo's append in either order.
- The catalog re-appended is the **frozen** one (Ruling S9): a compaction must not silently
  change what the model was told the skill set is. If the session's index was empty there is no
  catalog and `after` appends nothing and returns `first_free_slot` unchanged.

**Tests first for this step:** (a) a session with a non-empty catalog, compacted, has a catalog
`UserMessage` at the post-range step, and its bytes equal the original's; (b) `after` returns
`first_free_slot + 1` when it appends and `first_free_slot` when it does not, asserted both ways
— that return value is what makes two consumers composable, so it is tested rather than assumed;
(c) an empty-catalog session compacts with no re-append and no error; (d) `ServerCompactionHooks`
is extended, not replaced — a test asserting todo's re-injection still lands in the same pass,
which is the regression a second hook type would cause.

**Tests first:** (1) Empty `skills` + no source → zero behavioural change, asserted against
existing `turn/submit` tests passing unchanged. (2) Unknown name → typed error, **and the log has
no new events**, asserted by seq count. (3) A valid invocation → the expanded body is a prelude
`UserMessage` with `origin: Skill` at the right slot, the human's content last, and one
`SkillExpanded` journal event naming that slot. (4) Session's first turn carries the catalog;
its second turn does not (Ruling S9's freeze, as a test). (5) A skill added between
`session/create` and `turn/submit` is invocable but absent from the catalog — Global Constraint
19's divergence, proven rather than described. (6) An empty index appends **no** catalog message
at all (skills.md §4.3).

**Done:** end-to-end host-side expansion works over the wire, with no client changes yet, **and a
compaction pass no longer costs the model its catalog** — compaction.md §8.3's ruling has a live
consumer, which is the state this plan is responsible for leaving the tree in.

---

# Part III — the wire (`PROTOCOL_VERSION` +1)

## Task 11: `protocol` — `skill/list`, the capability, the response, the errors

**Do:** `Request::ListSkills { session }`, `Response::Skills { … }`, `Capability::Skills`,
`ErrorData::UnknownSkill`, `ErrorData::SkillUnreadable` — skills.md §7.2's shapes.

**Three censuses move, all by a delta** (revised after cross-review, 2026-09-01 — the draft named
`Request::METHODS` as "21 → 22" and forgot `Response::VARIANTS` entirely):

- `Request::METHODS` **current → current+1** (`skill/list`) and its census test. It was 21 at the
  commit this plan was written against (*derived*), and siblings landing first may have moved it.
- `Response::VARIANTS` **current → current+1** (`Response::Skills`) and its `NAMES` list
  (`crates/protocol/src/response.rs:247` — 19 at the commit this plan was written against,
  *derived*, and compaction bumps it before this plan starts). This is a real census with a real
  test, and omitting it here is how the task would land red for a reason nobody predicted.
- `Capability`'s arm count **current → current+1** (`Capability::Skills`).

`Capability::Skills` in **both** `v1_without_loop` and
`v1_with_controls` served sets, unconditionally, with the doc comment giving the `Diffs` reasoning
(a fact about the build, not the control inbox). `PROTOCOL_VERSION` current+1 → current+2.

**Tests first:** (1) The methods census fails before the constant is updated. (1b) The
`Response::VARIANTS`/`NAMES` census likewise — and both assertions are written as *deltas*
(the new name is present and the count grew by one), never against an absolute global, so a
sibling that landed a variant first cannot make them fail for the wrong reason. (2)
`Request::capability()` maps `ListSkills` to `Skills`, matched exhaustively. (3) Both capability
splits contain `Skills`. (4) Round-trip serde for the response and both errors. (5) `ListSkills`
carries a `SessionId` and **no path field** — a test asserting the shape, because Global Constraint
24 is the kind of thing that gets "helpfully" relaxed.

## Task 12: `server` — `handle_skill_list`

**Do:** the handler. Read the cwd from the session summary (never from the client). Scan live.
Return `listed`, `skipped`, `roots`, `catalog_digest_now`, and
`catalog_digest_at_session_start` from the frozen state (`None` if the session has not had its
first turn yet). Add the `skill/list` row to server-crate.md §6.4.4's validation table
(Amendment 6).

**Tests first:** (1) A session in a directory with three skills, one shadowed, one malformed —
all three lists populated correctly. (2) The two digests differ after a mid-session change, and
match before one. (3) `skill/list` on a build with `skills() == None` answers an honestly empty
result, not an error — the capability says the *build* can serve it, and an empty answer is the
honest one. (4) An unknown session id is the ordinary session error, unchanged.

## Task 13: `ts-rs` regeneration, the drift test, the censuses

**Do:** regenerate `web/src/wire/generated/`, commit it, and make every generated census
(`kinds.ts`, `REQUEST_METHODS`) consistent. `crates/protocol/tests/ts_bindings.rs`'s drift test
must fail *before* this task and pass after — verify that, do not assume it.

**Done:** `cargo test --workspace` green. `npm --prefix web run check` is now **red** on the new
total records — that is expected and Task 16 fixes it; note it in the task report so nobody
"fixes" it by weakening a record.

---

# Part IV — the clients

## Task 14: `tui` — two commands, the catalog-aware composer, the collapsed render

**Do:** `Command::Skills` and `Command::Skill { name, arguments }` (skills.md §10.1).
`parse(line, known_skill_names: &[&str])` — the catalog arrives as a parameter, so `parse` stays a
pure function of its arguments (no global, no lookup inside the parser). Resolution order:
**built-in verbs first, always**; then a known skill name; then `ParseError::Unknown`. `/skill
<name>` is the escape hatch when a skill name collides with a built-in verb.

`crates/tui/tests/web_parity.rs`'s `slash_name` match gains two arms — it has no wildcard, so this
is a compile error until done — and the generated `tui-commands.generated.ts` is regenerated with
`HEPH_UPDATE_WEB_PARITY=1 cargo nextest run -p hephaestus-tui --test web_parity`.

A `/skills` overlay listing name, description, and the skipped entries with their reasons. A
`UserOrigin::Skill` message renders collapsed (`▸ skill: code-review (2.1 KB)`), expandable.

**Tests first:** (1) `/skill code-review src/auth.rs` parses with the arguments intact. (2)
`/code-review x` with `code-review` in the known list parses to the same `Command`. (3) `/status`
parses as `Command::Status` **even when a skill named `status` exists** — built-ins win, and this
is the test that pins it. (4) `/nope` with an empty known list is `ParseError::Unknown` and sends
nothing. (5) `parse` with the same arguments is deterministic and holds no state.

## Task 15: `cli` REPL — two verbs, and the method-set assertion

**Do:** `skills` and `skill <name> [args]` in `crates/cli/src/command.rs` (skills.md §10.3).
`skill <name>` submits a turn carrying one `SkillInvocation` and **no content** — the minimal legal
submission Task 8 test (3) already proved works.

`crates/tui/tests/end_to_end.rs`'s coverage checklist gains a method (revised after cross-review,
2026-09-01 — **the draft's "thirteen becomes fourteen" was two counts stale**, and the fix is to
stop counting in prose rather than to write a fresher number). The shape, not the size, is what
matters: the test builds `repl_list`, subtracts `repl_only`, and asserts **set equality** against
the methods the TUI walk actually reached (`crates/tui/tests/end_to_end.rs:1174-1191` at the
commit this plan was written against — `repl_list` had 16 entries and `repl_only` 2, so the
asserted set was 14; *derived*, and siblings landing first may have moved both lists). Add the new
method to the right one of the two sets and let the set equality prove the walk; **do not weaken
it to a subset check**, and do not hand-edit a count in a comment to make it agree.

**Tests first:** (1) Both verbs parse, including `skill` with no arguments. (2) The rendered
`skills` output shows skipped entries and their reasons — the REPL is the conformance tool, so it
must be able to *show* the honesty vocabulary, not just carry it. (3) The method-set assertion
fails before the verb is added.

## Task 16: `web` — the buckets, the projection, the composer menu

**Do:** bucket `skill/list` into **`SLOT_BOUND`** in `web/src/runtime/methods.ts` with the
provenance comment skills.md §10.2 supplies (it rides the ordinary slot; it has none of the
deadlock shape that puts a method in `CONTROL`). Handle `UserOrigin::Skill` in the total record
over `UserOrigin` and `Capability::Skills` in the capability record. The `/` menu in the composer,
populated from `skill/list`, showing descriptions, marking post-session-start additions as "not
yet visible to the model" (skills.md §4.5's honesty field) and showing skipped skills greyed with
their reason. Submission attaches `skills` to `turn/submit`.

Skill body text goes through the sanitizer; `dangerouslySetInnerHTML` stays banned (Global
Constraint 22).

**Tests first:** (1) `partitionInvariants()` — the partition holds over the **whole** of
`Request::METHODS`, whatever its length is by then; it is a partition check, not a count, and no
number belongs in the assertion. (2) The total
records reject a missing key and an extra key at `tsc` time, re-asserted at runtime by the census.
(3) The composer's `/` menu resolution order matches the TUI's exactly (built-ins first) — a unit
test on the shared resolution helper, because "the same invocation means different things in
different clients" is what the parity registries exist to prevent.

**Done:** `npm --prefix web run check` green.

## Task 17: the `PORTED` rows, the partition proof, and the Playwright flow

**Do:** `/skills` and `/skill` into **`PORTED`** in `web/src/notported/tables.ts` with reasons.
The runtime census re-asserted. A Playwright flow against a real scripted daemon in a real
directory tree containing a real `SKILL.md`: open the composer's `/` menu, invoke the skill,
assert the expanded body appears as a collapsed skill message and that the turn ran with it.

**Tests first:** the parity failure modes are proven caught, not assumed — a scratch commit adding
a `Command` variant fails `cargo test --workspace` and then `npm --prefix web run check`, as
web-client-plan.md Task 17's own Done criterion requires.

## Task 18: documentation closure, the amendments, and the experiment result

**Do:** every amendment below, in this commit. Then the **Result block** in
docs/experiments/README.md's Skills row:

- The pre-registered counts against the actual `git diff --stat` and census values. **Every
  falsified sub-prediction is recorded, not smoothed over** — diffs.md §7 predicted zero lines in
  `crates/tui/` and got 23, and recording that honestly is the precedent this task follows.
- **The cache measurement**, which is the actual hypothesis: a two-turn session with a non-empty
  catalog, reporting the observed cache behaviour over the catalog message through
  `CacheObservation`/`PrefixWitness`. If the catalog does *not* land in the cached prefix, the
  hypothesis is **falsified** and that is the result — do not adjust the claim to fit.
- The actual `PROTOCOL_VERSION` and `SCHEMA_VERSION` reached, against the predicted *deltas*
  (+2 and +1) — and the same for every census this plan moved (`JournalEvent::VARIANTS` +2,
  `Request::METHODS` +1, `Response::VARIANTS` +1, `Capability` +1). **Deltas are the falsifiable
  claim; the absolutes are only recorded alongside them, marked derived.** Global Constraint 17.
- The honesty-state tests and the Playwright flow, named.
- **The compaction re-append**, named: `ServerCompactionHooks::after` re-appends the frozen
  catalog, compaction.md §8.3's ruling has a consumer, and the sibling reconciliation is recorded
  as *done* rather than *raised*.

**Also:** run `codegraph sync` after the commit, so the next plan's packets are indexed against a
current graph.

---

## After Task 18

The tree has: a `core::skills` module and a `core::instructions` seam whose three-argument
`resolve(project_root, home, leaf)` memory consumes next, with both subsystems agreeing that
`.hephaestus/` means the repository's directory; host-side expansion behind a documented,
census-guarded entry in CLAUDE.md's enumerated list of dispatch-thread IO exceptions; one new
method, one capability, one field, one `UserOrigin` variant, two journal events; a live consumer
of `CompactionHooks::after` that keeps the catalog across a compaction pass; three clients at
parity; and a result block that either confirms the near-zero-context-cost claim or records its
falsification.

What it does not have, by ruling: model-autonomous triggering (v1.1, mechanism already chosen),
skill management, bundled resources, positional arguments, and any path by which a `SKILL.md` can
execute a command.

---

## Amendments this plan requires

**Amendment 1 — design.md 3.11.** *"name-only listing in context"* → name **and description**;
*"progressive disclosure"* → host-side expansion on explicit invocation, with the model-fetch
variant recorded as v1.1. Provenance column gains dsh/hermes beside pi/opencode. (skills.md
Amendment 1.)

**Amendment 2 — CLAUDE.md's cache-prefix bullet. RESOLVED BY RULING; NO ACTION IN THIS PLAN**
(revised after cross-review, 2026-09-01). This plan escalated the bullet's *"project instructions,
skills, memory"* list as factually wrong about project instructions and asked the maintainer to
pick between two resolutions. **The maintainer picked: correct the sentence; the `Preamble` layer
stays** — it is deliberate per core-crate.md §10, and `UserOrigin::ProjectInstructions` being
minted by nothing is a vocabulary leftover, not an unbuilt design. **The fix is applied by
memory-plan's Amendment 4**, which owns that bullet. Task 18 does **not** re-raise it and writes
nothing here; it only checks that the corrected sentence is in the tree, since this plan's own
claim on the bullet (skills *are* append-only user messages) depends on it being right.

**Amendment 3 — CLAUDE.md's `Server::handle` paragraph becomes an enumerated, appendable list**
(revised after cross-review, 2026-09-01). Not "one becomes two": mcp lands after this plan with a
third dispatch-thread IO exception, so a prose count is stale on arrival. The paragraph keeps its
invariant sentence and gains a **numbered list** — entry 1 `RediscoveringNoProviders`
(2026-08-30), entry 2 `SkillSource` (2026-09-01, skills.md §5.2) — closing with a sentence
declaring the list open for appending, so a later subsystem adds an entry rather than
contradicting the doctrine. **Landed in Task 9, not Task 18** — the hard rules must never be
stale, not even for one commit. Task 9's own text has the exact wording.

**Amendment 4 — docs/experiments/README.md's Skills row** gains a hypothesis and measurement plan
(Task 1, before implementation) and a Result block (Task 18).

**Amendment 5 — events-crate.md §3/§4.** Journal-event census **current → current+2** (revised
after cross-review, 2026-09-01: the draft said "29 → 31" and the constant is **30** at the commit
this plan was written against, `crates/events/src/journal.rs:298` — diffs already moved it — with
todo adding one more before this plan starts; *derived*, read it and add two); `UserOrigin` gains
`Skill`; **the closed-surface count (5) is explicitly restated as unchanged, in words**, so a
reader counting new event types does not have to infer it.

**Amendment 6 — server-crate.md §5 and §6.4.4.** The method table gains `skill/list`; the
validation table gains its row; `turn/submit`'s row gains its new field.

**Amendment 7 — core-crate.md §13 Q5** gains skills as a second citer of the "not re-injected
mid-session" ruling, so a future reader reopening it knows the blast radius covers two subsystems.

**Amendment 8 — web-client.md §9's `PORTED` table** gains two rows; **§10.4's partition** gains one
method. Mechanically forced by the build; the amendment is the prose.

**Amendment 9 — AGENTS.md gains Ruling S12** in short form: a skill body is inert text — no
command execution, no file inclusion, ever. It is a security constraint a future contributor would
otherwise reasonably relax, and the short-form hard rules are where such things get read.

**Amendment 10 — design.md 4.2's crate list.** Unchanged by this plan (no new crate), stated here
only so the closure task does not have to rediscover that it checked.

**Amendment 11 — skills.md §2.5 gains an eleventh `SkipReason`, `IndexFull { cap }`** (added
2026-09-02 during implementation). Cause: the `SKILL_COUNT_MAX` cap had no honest variant of its
own — `discover.rs` was reusing `Unreadable { io_kind }` with a hand-written message, which is a
lie about an unreadable file for a candidate whose `SKILL.md` was read and validated just fine.
Task 18 applies this to skills.md §2.5's table: add a row, `IndexFull { cap }` — "the index
already holds `SKILL_COUNT_MAX` listed skills; this candidate was valid and was not listed" —
after `Shadowed { by_root }`, and note in the table's own prose that it is the one variant that
says nothing about the candidate itself, only about the scan being full when it was reached.

**Amendment 12 — skills.md §2.5: an absent `SKILL.md` is not a candidate** (2026-09-02). A
directory found under a skills root with no `SKILL.md` inside it at all is not a skill candidate
— it is ignored silently, the same spirit as `ScannedRoot`'s "a missing root is not a skip": no
listed entry and no `SkillSkipped` entry. Only a *present but malformed* `SKILL.md` (empty, no
fence, unterminated fence, …) produces `NoFrontmatter` or another `SkipReason`. The directory
entry still counts toward `ScannedRoot::entries_seen`, since that cap protects the scan itself
rather than describing the disposition of each entry. Task 18 applies this to skills.md §2.5:
`NoFrontmatter`'s row is narrowed to "a present `SKILL.md` with no `---` fence at byte 0," and §3.2's
walk description gets a sentence that an absent `SKILL.md` is skipped over before step 4, not
inside it.

### Amendments that touch concurrent siblings — through this task, never directly

skills.md §11 states three asks of the memory spec (adopt `instructions::RootChain` — now in its
revised three-argument `resolve(project_root, home, leaf)` form, which is what lets memory reach
its own leaf through the seam; adopt the §4.4 slot ordering with memory before the catalog and the
human's content last; add `UserOrigin::Memory` in memory's own bump) and one of the compaction
spec. **Task 18 raises the memory asks for reconciliation; this plan writes to no sibling's file.**

**The compaction ask is no longer an ask, and no longer dormant** (revised after cross-review,
2026-09-01). The draft said the conflict was dormant because *"`Capability::Compaction` is not
served in either split"*. That was true of the tree and is **false on landing**: compaction lands
**two items before this plan** in the endorsed order and its plan's Task 9 moves `Compaction`
into `served` in both `v1_without_loop` and `v1_with_controls`. The conflict is therefore live
from compaction's landing, and the protection is compaction.md §8.3's ruling — re-append after,
through `CompactionHooks::after`, exclusion refused as unrepresentable. **That ruling had no
consumer in any plan, which is the defect cross-review found; this plan now implements it** in
Task 10, by extending the `ServerCompactionHooks` struct compaction's plan ships (and todo's plan
already extends) rather than adding a second hook mechanism — compaction.md §8.7 Note 1 forbids
the second mechanism explicitly. Task 18 records the reconciliation as *done*, not as *raised*.

---

## Open questions this plan does not answer

skills.md §12, with **two of the seven closed by ruling** since this plan was drafted (revised
after cross-review, 2026-09-01):

- **Still open — Q1, Q2, Q5, Q6, Q7:** positional arguments, in-harness skill authoring, a second
  catalog from MCP servers, the `.claude/skills` trust question once v1.1 lands, and whether the
  frozen catalog needs a `skills/reload` escape hatch. Each carries a named trigger in the spec;
  none is a task here.
- **Q3 (worktree-root walking) — half-answered by ruling.** The three project roots now hang off
  `project_root(cwd)`; what stays refused is scanning *every* ancestor level. Task 2 and Task 5
  implement the decided half.
- **Q4 (compaction's treatment of the catalog) — answered, and this plan implements it.**
  compaction.md §8.3 ruled re-append-after; Task 10 is the consumer. It is not an open question
  and it is not dormant.
