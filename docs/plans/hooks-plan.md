# Implementation Plan — Hooks (`hephaestus-hooks`, the `ToolHooks` seam, the two events)

Executable by implementer subagents working test-first. **Fourteen tasks** in dependency order;
each is self-contained given the Global Constraints plus that task's own text, and each is
independently re-launchable from a partially-built tree. The tree compiles and the workspace gate
is green **after every task**, not only at the end.

Spec: **[docs/design/hooks.md](../design/hooks.md)** (2026-09-04) — **authoritative**. Its rulings
are decided; this plan sequences them and does not re-open them. **Six of them are coordinator
defaults taken with the maintainer away and marked "awaiting ratification" (hooks.md §13.1); they
are binding on implementation exactly as if ratified.** Where implementing one surfaces a
contradiction with a sibling spec, it goes in
[Amendments this plan requires](#amendments-this-plan-requires) rather than being patched silently.

Parent decision records: **docs/design.md 2.8** (the row this completes), **3.6**, **1.7**,
**2.4** (steer vs. follow-up), **2.5** (the orchestrator owns policy), **2.7** (cache-prefix
stability), **3.3** (the catalog, cited by identity not by count), **4.1**, **4.2**.
Siblings, all merged and shipped: [mcp.md](../design/mcp.md) §1.1, §3.2, §4.3, §5.2, §6.2, §6.5,
§7, §8; **[compaction.md](../design/compaction.md) §8.1 and §8.5 — binding, and Task 10 is where
they bite**; [subagents.md](../design/subagents.md) §5.3, §12.1;
[skills.md](../design/skills.md) Ruling S12; [tools-crate.md](../design/tools-crate.md) §1, §5;
[core-crate.md](../design/core-crate.md) §6; [events-crate.md](../design/events-crate.md) §3, §4,
§8.2; [server-crate.md](../design/server-crate.md) §5, §6.4; [diffs.md](../design/diffs.md) §3, §8.

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the **Hooks + extension API** row, whose
replacement text hooks.md §14 already carries verbatim, and **Task 14 records its measurement**.

Form and closest content precedent: [mcp-plan.md](mcp-plan.md) (a new crate arriving with its own
boundary rows, a `SCHEMA_VERSION` bump, and a client slice) and
[compaction-plan.md](compaction-plan.md) (a `core` seam with a `server` implementor handed in by
`dispatch_submit_turn`).

---

## What this plan owns

The **hooks two-thirds** of `docs/experiments/README.md`'s original "Extension protocol + MCP" row,
i.e. the remainder of design.md 2.8 after mcp-plan.md took the MCP third.

| Scope | Owner |
|---|---|
| **The hook runner, the eleven points, the `ToolHooks` seam, the two events** | **this plan, Tasks 1–14** |
| Plugins, bundles, a marketplace | unstarted; design.md 2.8's third noun, and nothing here builds one |
| Project-scope hooks and their trust store | deferred; hooks.md §13.1 Q2, trigger named |
| Hephaestus *as* an MCP server | unstarted; mcp.md §13 Q9 |

**Not in scope, by ruling, and a task that seems to need one is a plan defect to raise rather than
a scope to reinterpret:**

- **No `updatedInput` honoring.** hooks.md §7.2. Parsed, recorded, warned, not applied.
- **No `prompt`- or `agent`-type handlers.** hooks.md §3.2 — refused, not deferred, on mcp.md §7's
  sampling reasoning.
- **No project scope, no trust store, no `--trust-project-hooks`.** hooks.md §13.1 Q2.
- **No `PreCompact`, and no `CompactionHooks::before`.** hooks.md §13.1 Q4.
- **No second implementor of `CompactionHooks`.** compaction.md:1198-1200, binding. A task that
  finds itself writing one has missed the ruling.
- **No new protocol method, notification, capability, or `ErrorData` variant.** hooks.md §8.
- **No new external Rust dependency in the workspace.** No regex crate, no `wait-timeout`.
- **No `DB_SCHEMA_VERSION` change.** Nothing enters SQLite.
- **No sixth `SurfaceEvent` variant, and no new `SyntheticReason` or `UserOrigin` arm.**
- **No `Tool` trait change, and no change to `tools::catalog()`.**

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**
Code comments cite these by number, as `core`'s, `gateway`'s, `vcs`'s and `mcp`'s do.

### Inherited — preconditions, not suggestions

1. **No async runtime.** No `tokio`, `async-std`, or `futures`, transitively included. Every hook
   invocation is a blocking call; the timeout is hand-rolled polling (`try_wait` + a bounded
   sleep), copied as a *pattern* from `crates/mcp/src/stdio.rs:31-38`, never imported.
2. **No `HashMap`/`HashSet` anywhere iteration order can reach an event, a serialized value, or a
   rendered string** (CLAUDE.md, Determinism). `Vec`/`BTreeMap`. This bites in three places: the
   handler roster, the tool-name table (hooks.md §5.4), and the fold's tie-breaking. A
   `grep`-shaped test asserts the crate contains neither, mirroring `gateway`'s, `vcs`'s and
   `mcp`'s.
3. **`EXTERNAL["hooks"] = {"serde", "serde_json"}`, and nothing else ever.** Not `regex`, not
   `wait-timeout`, not `shlex`, not `tempfile`. A task that believes it needs one has found a spec
   defect and must raise it. (The shell-style argv split of hooks.md §5.1 is hand-written; it is
   about thirty lines doing **three** jobs — split on unquoted whitespace, honor `'`/`"` grouping,
   and **strip the grouping quotes** — plus a table of refused metacharacters, not a crate. The
   third job is the one that gets subtly wrong and the one the corpus actually exercises: 6 of
   claude-code's 13 shipped `type:"command"` strings are `bash "<path>" "<path>"`
   (`claude-code/plugins/security-guidance/hooks/hooks.json:9, 20, 30, 39, 47, 62`), and a splitter
   that passes `"…"` through with its quotes attached breaks every one of them with an unreadable
   file-not-found. hooks.md §11 makes it a test table rather than a sentence.)
4. **`ALLOWED["hooks"] = {"events"}.`** `hooks` may name `events` and no other `hephaestus-` crate.
   In particular it may **not** name `core`, `tools` or `mcp`.
5. **`server` is the only internal consumer.** `ALLOWED["server"]` gains `"hooks"`; no other row
   changes. `cli` reaches the config surface through `server`'s re-export and **never names
   `hephaestus_hooks`** — mcp-plan.md Constraint 5's exact rule, with `crates/cli/src/main.rs`'s
   own `crate_source_never_names_the_mcp_crate` test as the shape to copy.
6. **`SessionStore` stays the single writer.** No task opens a database connection, adds a table,
   or touches `DB_SCHEMA_VERSION`.
7. **`Server::handle` stays a pure `(state, frame) -> Vec<frames>` function** in
   server-crate.md's sense — no threads and no sockets *of its own*, not no syscalls. **This plan
   appends exactly one entry to CLAUDE.md's enumerated dispatch-thread IO list**: hook subprocess
   IO (hooks.md §9), **appended by Task 10 — the task that lands the IO — and not by Task 14 with
   the other amendments.** A task that lands hook IO without that append has left the hard rules'
   own list stale, so deferring this one append to closure would have made the constraint
   self-violating for the four tasks in between. It is the single amendment Task 14 does not own,
   and Amendment 7 says so in its own text. **A task that adds a thread to `server` is a defect**; the reader
   threads a hook child needs live inside `crates/hooks` and are joined before the runner returns.
8. **The closed surface is untouched.** `SurfaceEvent::VARIANTS` stays 5, asserted by value in
   Task 7 — the one literal in this plan that may be, because it is a standing project invariant
   rather than a census that drifts. `project()` continues to ignore every `JournalEvent`.
9. **Global Constraint 18 is not weakened.** `GateOutcome::Proceed` stays the only signal that
   licenses dispatch, and `HookNarrowing` has **no `ToAllow` variant** — the narrow-only rule is a
   property of the type, not of the function that consumes it. Proven by test in Tasks 5 and 12,
   not by review.
10. **Constants cite provenance.** `crates/hooks/src/constants.rs` carries every `pub const` with a
    `PROVENANCE:` comment and the `include_str!` self-reading test copied from
    `crates/mcp/src/constants.rs:148-215` (`every_constant_has_a_provenance_comment`).
    `PROVENANCE: NONE — an invented bound, flagged as such`
    is provenance; "seemed reasonable" is not.
11. **Lints.** `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` on the new crate. Edition 2024,
    default `cargo fmt`.
12. **Test-first**, inline `#[cfg(test)] mod tests` unless the task says otherwise (end-to-end
    suites live in `crates/*/tests/`).
13. **Amend in the same commit.** When behaviour differs from what a spec says, the spec changes in
    that commit or the change does not land. Amendments this plan already knows it needs are listed
    at the bottom; a new one is raised, not absorbed.

### Specific to this plan

14. **`PROTOCOL_VERSION` bumps by exactly one, once, in Task 7** — `N → N + 1`, where `N` is
    whatever the tree carries when this plan runs — and is never bumped ahead of a change. One
    bump, not two: no method, notification, capability or error variant is added. Derived off
    `6eb3caa` for orientation and never for a test: 18 → 19.
15. **`SCHEMA_VERSION` bumps by exactly one, once, in Task 7**, with its own comment line in
    events-crate.md §8.2's style, over the value the tree carries. Every task before 9 leaves it
    alone; every task after must not touch it. Derived: 6 → 7.
16. **Honesty states are values, never errors.** No function in `crates/hooks` returns
    `Result<_, HookIsBroken>`. `HookOutcome` is the return channel for a missing binary, a spawn
    failure, a timeout and a parse failure (hooks.md §6.3 — `sandbox::confine`'s exact shape). A
    task that adds a `?` where a `HookOutcome` belongs has broken the doctrine.
17. **No exhaustive match gets a `_` arm** — on `HookPoint`, `HookOutcome`, `HookDecision`,
    `HookNarrowing`, `PolicyDecision`, `JournalEvent`, `Capability`, `ErrorData`, `Response` or
    `Request`. Adding a variant must be a compile error.
18. **`crates/hooks` holds no policy.** It produces a `HookVerdict`; it never decides whether a
    call runs. mcp.md §6.6's one-check rule verbatim: a task that adds a refusal path there has
    built the "second, weaker check" tools-crate.md §1 exists to prevent.
19. **`crates/hooks` never names `CompactionHooks`.** `PostCompact` is a body appended to
    `ServerCompactionHooks::after` (Task 10). compaction.md §8.5 is binding and a task that writes a
    new implementor has missed it.
20. **A hook child gets a scrubbed environment** (hooks.md §5.5): cleared, then exactly `PATH`,
    `HOME`, `LC_ALL=C`, `TZ=UTC`, `HEPH_HOOKS_DISABLED=1`. No `env` table, no interpolation. The
    recursion guard is jcode's and is honored by `cli` (Task 11).
21. **Every child is reaped**, including detached observers. `kill()` without `wait()` is a defect
    (mcp.md §3.2). The detached reaper is Task 4's, and its test is a process-table observation,
    not a call-graph claim.
22. **Hook output is untrusted text reaching a review surface.** The web client's sanitizer applies
    exactly as it does to diff text and MCP output (web-client.md §7.3, mcp-plan.md Constraint 20),
    and `dangerouslySetInnerHTML` stays banned. `stderr_summary` is capped at `HOOK_STDERR_CAP`
    before it is ever appended.
23. **The fixture hook binaries are required by the test suite and must fail loudly when absent** —
    never skipped. Same inversion of the live-provider precedent diffs-plan.md Constraint 21 made
    for `git` and mcp-plan.md Constraint 23 for the MCP fixture.
24. **The interop fixture is asserted byte-identical to upstream.** Task 12 copies
    `claude-code/examples/hooks/bash_command_validator_example.py` into
    `crates/server/tests/fixtures/` and asserts its bytes against the recorded upstream digest, so
    "make the test pass by editing the hook" is itself a test failure. That is the whole point of
    measurement (2).
25. **`Policy` stays `Box<dyn Policy>`-shaped and wrappable**, and `Policy`/`Approver` are
    **unchanged by this plan**. subagents.md §12.1 contract 2 depends on the first; hooks.md §4.2's
    hypothesis half 2 depends on the second. A task that adds a method to either has falsified the
    hypothesis and must raise it rather than implement it.
26. **Scoped gates only.** Every task's gate is `cargo test -p <crate>` / `cargo clippy -p <crate>
    --all-targets -- -D warnings` for the crates that task owns, plus
    `python3 scripts/check_boundaries.py`, plus `npm --prefix web run check` / `npm --prefix web
    run build` where the task touches `web/`. **No task runs `cargo test --workspace`,
    `cargo clippy --all-targets` over the workspace, or Playwright.** The coordinator runs the
    workspace gate once per batch and `npm --prefix web run e2e` once per pipeline.
27. **One agent at a time on `crates/events` and on `crates/protocol`.** Tasks 1, 7 and 8 are the
    only tasks that touch them and they are strictly sequential (1 lands the four additive
    vocabulary types with no variant and no bump; 7 lands the two `JournalEvent` variants and both
    bumps; 8 regenerates the bindings). No other task may open a file in
    either crate; a task that believes it must has found a sequencing defect.

---

# Part I — the vocabulary and the `hooks` crate (no seam, no wire change, nothing depends on it)

Tasks 1–4 add a crate nothing depends on yet. The workspace stays green throughout and **no
constant moves and no `JournalEvent` variant is added** — the same deliberate sequencing
mcp-plan.md and diffs-plan.md used, for the same reason: the least reversible part (a
`SCHEMA_VERSION` bump) does not begin until the subsystem underneath it is proven against real
processes.

**One thing does land in `crates/events` here, and it is deliberate rather than a leak.** Task 1
adds the four hook *vocabulary* types — `HookPoint`, `HookOutcome`, `HookDecision`,
`HookHandlerId` — because `crates/hooks` names all four from Task 2 onward: `config.rs` builds a
`HookHandlerId`, `verdict.rs` returns a `HookDecision`, `runner.rs` returns a `HookOutcome`, and
each of their test suites asserts over every variant. `ALLOWED["hooks"] = {"events"}` exists for
exactly this; a `crates/hooks` that defined its own copies would force `events` to convert between
two vocabularies for the same fact, which is the shape hooks.md §5.4 calls a lie about
compatibility one layer down. **Adding a type no `JournalEvent` names changes nothing on the
wire**, so Task 1 bumps neither `SCHEMA_VERSION` nor `PROTOCOL_VERSION` and exports nothing through
`ts-rs`; Task 7 does both, once, when `JournalEvent` first names these types. Constraint 27 governs
the sequencing: Tasks 1, 7 and 8 are the only tasks that open a file in `crates/events`, and they
are strictly ordered.

## Task 1: the `events` hook vocabulary, the `crates/hooks` scaffold, the boundary rows, and the seven fixture hooks

**Files (owned exclusively by this task):** `crates/events/src/hooks.rs` (new),
`crates/events/src/lib.rs` (module wiring and re-exports only), `crates/hooks/Cargo.toml`,
`crates/hooks/src/lib.rs`,
`crates/hooks/examples/{allow,block,structured_deny,slow,crash,garbage,rewrite}.rs`,
`Cargo.toml` (workspace members), `scripts/check_boundaries.py`.

**The four vocabulary types first, because every later `crates/hooks` task names them**
(hooks.md §7.1): `HookPoint` (11 variants, hooks.md §3.1), `HookOutcome` (`Exited { code }`,
`MissingBinary`, `SpawnFailed`, `TimedOut`, `Detached` — 5), `HookDecision` (`NoOpinion`, `Ask`,
`Deny`, `Context`, `Halt`, `Unparseable` — 6), and `HookHandlerId`, a `#[serde(transparent)]`
newtype over `String` with a doc saying `events` never constructs one from parts and never parses
one.

**This task changes no constant and adds no `JournalEvent` variant.** `SCHEMA_VERSION`,
`PROTOCOL_VERSION` and `JournalEvent::VARIANTS` are untouched — nothing on the wire names these
types yet, so nothing on the wire has changed. **No `ts-rs` derive and no export here either**: the
`#[derive(TS)]` and the branded `#[ts(type = ...)]` attribute land in Task 7, in the same commit as
the `JournalEvent` variants that make them reachable, so Task 8's regeneration has exactly one
cause. A task that bumps a version here has violated Constraints 14 and 15.

Then create the crate with `serde`, `serde_json` and `hephaestus-events`.
`scripts/check_boundaries.py` gains `ALLOWED["hooks"] = {"events"}` and
`EXTERNAL["hooks"] = {"serde", "serde_json"}`, each with a comment in the map's own style: the
`ALLOWED` comment names hooks.md §1.1 and states why the row is `{"events"}` and not `set()` like
`vcs`'s (the two `JournalEvent` bodies are built here); the `EXTERNAL` comment names `regex` and
`wait-timeout` as **refused by name**, with Constraint 3's reasons.
`ALLOWED["server"]` does **not** gain `"hooks"` yet — that is Task 10.

The crate's module doc names the three mechanisms copied from `crates/mcp/src/stdio.rs`
(reader-thread-per-pipe, the `try_wait` poll, kill-and-reap) **and says they are copied, not
imported**, the same self-reference `stdio.rs:13-29` makes about `crates/vcs/src/git.rs`.

**`examples/` lands here, first, deliberately.** Seven dependency-free hook programs, each existing
to prove exactly one outcome: `allow` (exit 0, silent), `block` (exit 2, a fixed stderr line),
`structured_deny` (exit 0, `{"hookSpecificOutput":{"permissionDecision":"deny", …}}`), `slow`
(sleeps 60 s), `crash` (exit 1), `garbage` (exit 0, `not json` on stdout), `rewrite` (exit 0,
`updatedInput`). Writing them first means every later task has something real to test against and
nobody is tempted to mock a process.

**Tests first:** each of the four enums round-trips through serde and is matched exhaustively with
no `_` arm (Constraint 17); `HookPoint` has exactly 11 variants and `HookOutcome`/`HookDecision`
exactly 5 and 6, each asserted against its own `VARIANTS`-style census rather than a literal in
this document; `SCHEMA_VERSION`, `PROTOCOL_VERSION` and `JournalEvent::VARIANTS` are **unchanged**
by this task's diff. Then: each example, run through `std::process::Command`, produces exactly the
exit code and streams its name claims.

**Gate:** `cargo test -p hephaestus-events`; `cargo test -p hephaestus-hooks`;
`cargo clippy -p hephaestus-events -p hephaestus-hooks --all-targets -- -D warnings`;
`python3 scripts/check_boundaries.py`.

**Done:** **The completion note records the baseline this plan measures its deltas against** —
`events::SCHEMA_VERSION`, `JournalEvent::VARIANTS`, `protocol::PROTOCOL_VERSION`,
`Request::METHODS.len()`, `Notification::METHODS.len()`, `Capability`'s arm count,
`ErrorData::VARIANTS`, `Response::VARIANTS`, `SurfaceEvent::VARIANTS`, `UserOrigin`'s and
`SyntheticReason`'s arm counts, `catalog().len()` — **read off the tree as it actually arrives, not
copied from this document.** Every later task's census assertion is a delta against those recorded
numbers. Also record `cargo tree -p hephaestus-hooks -e normal` and `grep -c tokio` over it (zero).

## Task 2: `config.rs` — `hooks.json`, the triage, the matcher grammar

**Files:** `crates/hooks/src/config.rs`, `crates/hooks/src/lib.rs` (module wiring).

hooks.md §5.1, exactly. The `{"hooks": {"<Event>": [{"matcher", "hooks": [...]}]}}` object;
`HookHandlerId` built as `"{scope}:{event}:{group}:{handler}"` (codex's identity shape,
`codex-rs/protocol/src/protocol.rs:1612-1619`); handler triage — `"command"` honored,
`"prompt"`/`"agent"` **refused at load with a message naming mcp.md §7's reasoning**, everything
else warned and skipped (dsh's disposition); the matcher grammar (`*`, empty, exact, `|`-alternation,
everything else never matching and named once); the shell-metacharacter refusal; the
`${…}`-interpolation refusal; and the **hard stop** for a file that exists and does not parse,
mirroring `crates/cli/src/config.rs:16-25`'s treatment of a broken `.mcp.json`.

The loader returns a `HookConfig` **plus a `Vec<String>` of load-time notices**, never a log
side effect — `crates/hooks` writes nothing; Task 11 is what prints them.

**Tests first:** the worked example of hooks.md §12 parses to the expected handler ids in
declaration order; a bare `{"PreToolUse": …}` (settings-shaped) is rejected with a message naming
the wrapper; `"type": "prompt"` is refused and `"type": "http"` is skipped-with-notice, each
distinguishable; every matcher form, including three unsupported regex forms that must match
nothing; a `command` containing each of `|`, `>`, `&&`, `;`, `$(` is refused at load; a missing file
yields an empty config and no notice; a malformed file is a hard error; ordering is stable across
100 loads (Constraint 2).

**Gate:** `cargo test -p hephaestus-hooks`; `cargo clippy -p hephaestus-hooks --all-targets --
-D warnings`.

**Done:** `git diff --stat` shows `crates/hooks` only.

## Task 3: `payload.rs` and `names.rs` — the fourth vocabulary

**Files:** `crates/hooks/src/payload.rs`, `crates/hooks/src/names.rs`,
`crates/hooks/src/lib.rs` (module wiring).

The eleven stdin payload builders of hooks.md §5.2, with claude-code's field names verbatim,
**including the deliberate `prompt`/`user_prompt` duplication and its recorded reason**, and
including the two omitted fields (`transcript_path`, `permission_mode`) named in a doc comment
rather than silently absent.

`names.rs` is hooks.md §5.4's table as a `&'static [(&str, &str)]` plus a `PASS_THROUGH` list —
**two lists, not a map with a default**, so the partition test in Task 10 has something to partition
against. Its doc comment carries §5.4's argument: this is the fourth vocabulary translated at this
crate's boundary, mcp.md:1123-1128's third one being MCP's.

**Tests first:** each of the eleven payloads round-trips to the exact JSON object hooks.md §5.2
specifies, asserted as a whole `serde_json::Value` rather than field by field; `bash` translates to
`Bash` and `mcp_call` passes through; the matcher `"Bash"` matches the translated name and the
matcher `"bash"` does **not** (the direction that makes the interop measurement meaningful, pinned
so a later "helpful" case-insensitive match cannot land silently); `MAPPED` and `PASS_THROUGH` are
disjoint.

**Gate:** as Task 2.

## Task 4: `runner.rs`, `verdict.rs`, `constants.rs` — the process and the fold

**Files:** `crates/hooks/src/runner.rs`, `crates/hooks/src/verdict.rs`,
`crates/hooks/src/constants.rs`, `crates/hooks/src/lib.rs`.

`runner.rs`: spawn through **one** `new_command` wrapper (so the crate keeps exactly one occurrence
of `std::process::Command` for a grep-shaped acceptance check to find — `stdio.rs:4-11`'s trick),
the scrubbed environment (Constraint 20), the stdin write-then-close, one reader thread per pipe
joined before return, the `try_wait` poll at `HOOK_POLL_INTERVAL`, kill-**and**-reap on expiry, and
the detached-observer `Vec<Child>` reaper (Constraint 21).

`verdict.rs`: exit code + stdout → `HookVerdict` (hooks.md §5.3's table), and the
`Deny > Ask > Allow` fold as a **pure function over a slice**, so it is testable without a process.
All matched handlers run; the first `deny` in declaration order supplies the reason and the first
`ask` the summary (hooks.md §4.3).

`constants.rs`: `HOOK_TIMEOUT_DEFAULT` (5 000 ms, `PROVENANCE:
jcode/crates/jcode-config-types/src/lib.rs:891`), `HOOK_STDERR_CAP` (2 000 bytes, `PROVENANCE:
jcode/docs/HOOKS.md:76`), `HOOK_STOP_BLOCK_CAP` (8, `PROVENANCE:
claude-code/CHANGELOG.md:2276`), `HOOK_DETACHED_DEADLINE` and `HOOK_POLL_INTERVAL` (both
`PROVENANCE: NONE — an invented bound, flagged as such`, and both named in hooks.md §13.2 Q9 as
owed a measurement). Plus the `include_str!` self-reading test.

**Tests first:** every `HookOutcome` variant against the Task 1 fixtures, including `slow` proving
kill-and-reap (the child is gone from the process table after the call returns, observed rather
than inferred) and a missing path proving `MissingBinary`; every `HookDecision` variant; the fold
over all six orderings of `{allow, ask, deny}` yielding the same decision and a deterministic
reason string; a hook writing more stdout than a pipe buffer holds does not deadlock (the property
`git.rs`'s own test proves, restated here); `stderr_summary` is capped exactly at
`HOOK_STDERR_CAP`; the scrubbed environment is asserted by a fixture hook that prints its own
environment and must show exactly the five variables.

**Gate:** as Task 2.

**Done:** the completion note records the measured wall-clock of one `allow` fixture invocation —
hooks.md §13.2 Q9's measurement, started rather than owed.

---

# Part II — the seam (`core` only, no wire change)

## Task 5: `core` — `ToolHooks`, `NoToolHooks`, the gate stage, and speculation

**Files:** `crates/core/src/hooks.rs` (new), `crates/core/src/orchestrator.rs`,
`crates/core/src/turn.rs` (the setter, the field, and the one `run_step` call site at `:627`),
`crates/core/src/lib.rs` (the `pub use` at `:116`), `crates/core/src/step.rs`,
`crates/core/src/eviction.rs` (one `gate` call site, `:1291`), `crates/core/src/dispatch.rs`
(`run_delegated`'s signature), `crates/core/tests/mcp_remember.rs` (two `gate` call sites,
`:121` and `:171`).

**The file list is long because the signature changes are, and this is the honest scope rather
than the optimistic one.** hooks.md §4.4's table has the counts; the short version is that `gate`
is called from `run_step` (`step.rs:370`), so `gate` cannot gain a parameter without `run_step`
gaining one, and `run_step` is a 12-parameter free function with **29** call sites
(`turn.rs:627` plus 28 in `step.rs`'s own tests). Add `gate`'s own 11 sites, `speculation_safe`'s
3, and `run_delegated`'s 1, and this task edits **≈44 call-site lines, ≈41 of them test
fixtures**. Budget it as a mechanical, wide, low-risk diff — not as "the `speculation_safe`
signature and its one call site", which is what an earlier draft of this task said and which
understated the blast radius by a factor of forty.

hooks.md §4.2, exactly: `HookNarrowing` (three variants, **no `ToAllow`**), `ToolHooks`,
`NoToolHooks`, `Agent::set_tool_hooks` — written as a separate setter with the same doc-comment
reason `set_controls`, `set_compaction_hooks`, `set_delegate` and `set_mcp` each carry
(`crates/core/src/turn.rs:307-343`), so every existing constructor call site compiles unchanged.

**All eight `ToolHooks` methods are declared here**, with `NoToolHooks` implementing every one as
a no-op and **no defaulted trait method** (hooks.md §4.2): `pre_tool_use`, `post_tool_use`, `stop`,
the four observers `on_approval_requested` / `on_approval_decided` / `on_subagent_start` /
`on_subagent_stop`, and `gates_pre_tool_use`. Declaring them all now is what lets Task 6 add call
sites without reopening the trait; a divergence from §4.2's signatures is an amendment, not a
judgement call.

**Three of the eight get their call sites in this task**, because they sit where `gate` and
`run_delegated` already append:

- `pre_tool_use` — `gate` gains one `hooks: &mut dyn ToolHooks` parameter and one stage between
  `policy.decide` and the existing match, written exactly as hooks.md §4.2's snippet.
- `on_approval_requested` / `on_approval_decided` — called from `gate` immediately after the
  `ApprovalRequested` (`orchestrator.rs:75`) and `ApprovalDecided` (`orchestrator.rs:89`) appends
  it already makes. **These two points have no other seam**: both events are minted by `core`
  through `EventSink`, and `crates/server/src/dispatch.rs` never observes either, so a plan that
  dispatched them from `server` would be dispatching from a place that cannot see them.

**`on_subagent_start` / `on_subagent_stop` get theirs too**, one file over:
`core::dispatch::run_delegated` gains the same `hooks` parameter and calls them immediately after
its own `ChildSpawned` and `ChildSettled` appends (steps 2 and 4 of that function's own five-step
doc, `crates/core/src/dispatch.rs:124-126`). **Not `crates/server/src/delegate.rs`**, which mints
the child and appends nothing to the parent's log and says so in its own comment
(`crates/server/src/delegate.rs:207-209`).

**`speculation_safe` gains a `hooks: &dyn ToolHooks` parameter** and answers `false` when
`hooks.gates_pre_tool_use()` (hooks.md §4.4, §13.1 Q1). **It is re-exported**
(`crates/core/src/lib.rs:116`, `pub use step::{StepError, StepOutcome, run_step,
speculation_safe};`), so this and `run_step`'s parameter are changes to `hephaestus-core`'s
**public surface**, registered as such in hooks.md §8 rather than filed as internal plumbing.

**One existing line changes and the task text says so rather than promising it does not.**
`orchestrator.rs:63` is `match policy.decide(call, cwd) {` — an expression match with no binding;
the scrutinee becomes the new `decision` local. **The match's arms are untouched, byte for byte;
the scrutinee line is not.** "The existing match is not touched" would be false, and a task that
asserts a zero-line diff it cannot deliver teaches the next agent to work around the assertion.

**No `PostToolUse` or `Stop` call site yet** — Task 6 adds both. This task lands the vocabulary,
the gate stage and the four observer call sites so the decision half and the injection half are
separately reviewable.

**Tests first:** the narrowing lattice as a table — `{Allow, Ask, Deny} × {Unchanged, ToAsk,
ToDeny}` — nine cases, asserting no cell produces `Allow` from a non-`Allow`; a `ToDeny` produces
exactly one `Synthetic` `ToolResult` with `SyntheticReason::Denied` at the declared slot through the
**existing** `deny()` helper; a `ToAsk` on an `Allow` reaches the `Approver` and appends
`ApprovalRequested`/`ApprovalDecided`; `NoToolHooks` makes `gate` byte-identical to its behaviour
before this task (asserted by comparing appended event sequences); `speculation_safe("read",
&NoToolHooks)` is `true` and with a `gates_pre_tool_use()`-true double is `false`;
`speculation_safe_is_false_for_task` (`crates/core/src/step.rs:3086`) is updated to the new
signature; an observer double records that `on_approval_requested` and `on_approval_decided` fire
exactly once each around a real `Ask`, in that order, and that neither can change the outcome (the
type has no return channel for one — asserted by the trait's own signature, plus a test that a
double which appends nothing leaves `gate`'s event sequence identical); `run_delegated` calls
`on_subagent_start`/`on_subagent_stop` exactly once each, immediately after `ChildSpawned` and
`ChildSettled`, asserted on the parent's event stream.

**The completion note counts the forced lines and compares them to the prediction** — hooks.md
§4.4 predicts **≈44 across four signatures (11 + 3 + 29 + 1)**, and any deviation is recorded as a
falsified sub-prediction rather than rounded to "about right". This is the number that replaced an
earlier "one forced fixture line", and getting the replacement right is the point.

**Gate:** `cargo test -p hephaestus-core`; `cargo clippy -p hephaestus-core --all-targets --
-D warnings`.

**Done:** `git diff --stat` shows `crates/core` only; `Policy` and `Approver` are **untouched**
(asserted by the diff, Constraint 25).

## Task 6: `core` — `PostToolUse` at the batch drain, and `Stop` at the turn boundary

**Files:** `crates/core/src/step.rs`, `crates/core/src/turn.rs`, `crates/core/src/hooks.rs`,
`crates/core/src/compaction.rs` (one visibility change).

`step.rs`: after the batch drains and every paired `ToolResult` has landed, call
`hooks.post_tool_use(...)` once per call in slot order. **It appends no `UserMessage`** — it
returns the handlers' `additionalContext` as `Vec<ContentBlock>`, which `run_step` accumulates
onto a new `StepOutcome.hook_context` field (hooks.md §4.2.1).

**Why the injection is not here, which is the ruling this task exists to implement.** At
`post_tool_use` time, inside `run_step`'s batch drain, **step N+1 does not exist**: there is no
projection to compute a free slot against and no `StepId` to hand a hook. And the slot the first
draft of this plan would have guessed — "the following step, `first_free_slot`-threaded" — is
already taken: `steering::drain_queue` (`crates/core/src/steering.rs:160-203`), the shared body
behind `drain_steer` and `drain_follow_up`, numbers unconditionally from zero —

```rust
for slot in 0..count {
```

— despite its own doc one line above (`steering.rs:158`) claiming *"the next free slot in `step`'s
prelude"*. `turn.rs`'s module doc states the consequence as an invariant: a step's prelude is
drained from **exactly one** of three sources, *"never more than one … both number their
`UserMessage`s from slot 0, so draining two sources into the same step would collide on slot 0"*
(`turn.rs:49-53`; the arm is `AppendError::KeyOccupied`, `crates/events/src/log.rs:523`). A hook
writing Prelude slot 0 at step N+1 is the fourth source that comment says cannot exist, and it
would fail at append time, not at review time.

`turn.rs` therefore injects, at its own step boundary: on the next step that actually opens,
**after** that step's `injections`/`drain_steer`/`drain_follow_up` have run, at
`next_prelude_slot(&ctx, step)` recomputed live — the same mechanism `compaction::pass` already
uses one branch earlier in the same loop (`crates/core/src/compaction.rs:1259`,
`turn.rs:493-496`). `compaction::next_prelude_slot` (`compaction.rs:1118`) becomes `pub(crate)`
for this; **no second slot-finder is written.**

**If the turn ends before another step opens, the context is dropped**, and that is a recorded gap
rather than a bug to work around (hooks.md §4.2.1): the `HookSettled` is already in the log with
`decision: Context`, so the log stays honest. A task that "fixes" this by appending to a step that
never runs, or by reopening the turn, has invented `Stop`'s mechanism at a point that is not
`Stop`.

`turn.rs`: immediately before the `has_pending_follow_up()` check at the top of the
`TurnEndReason::Completed` branch (`crates/core/src/turn.rs:576`), call the `Stop` batch. A block
enqueues a follow-up through the **existing** `SteeringQueues::enqueue`, and the outer loop reopens
the same turn — no new mechanism, no new event (hooks.md §3.1). A local consecutive-block counter,
reset by any non-block, ends the turn with a notice after `HOOK_STOP_BLOCK_CAP` (8).

**`ToolHooks` gains no methods here** — all eight were declared in Task 5. This task adds the two
remaining call sites (`post_tool_use`, `stop`) and the consecutive-block counter, which is a
`turn.rs` local rather than trait state. Any divergence from hooks.md §4.2's signatures is an
amendment, not a judgement call.

**Tests first:** a `PostToolUse` returning `additionalContext` appends exactly one
`UserMessage { origin: Synthetic }` **on the next step that opens, after that step's own drain, at
the next free slot** — asserted on the `SurfaceKey`, not on "slot 0" — and `SurfaceEvent::VARIANTS`
is still 5; **a `PostToolUse` context and a pending follow-up on the same step do not collide**
(the case that would have hit `AppendError::KeyOccupied` under the first draft, and the one test
that proves the ruling above rather than restating it); a compaction pass and a `PostToolUse`
context on the same step boundary both land, in that order, with no gap and no overlap in slots; a
`PostToolUse` whose turn ends first appends **no** `UserMessage` and its `HookSettled` still
carries `decision: Context` (the recorded gap, pinned so it cannot silently become an orphan);
a `Stop` block reopens the **same** `TurnId` (asserted on the event stream, not on a return value)
and its drained message carries `UserOrigin::FollowUp` — **hooks.md §3.1 Gap 2's attribution gap,
asserted rather than left to be discovered**, so a later change to `UserOrigin` has to come past
this test; nine consecutive blocks end the turn after the eighth with the notice, and a single
non-block resets the counter; a `PostToolUse` hook that fails changes nothing about the turn
(Constraint 16, fail-open away from the gate).

**Gate:** as Task 5.

---

# Part III — the event, the wire, and the client (`SCHEMA_VERSION` **+1**, `PROTOCOL_VERSION` **+1**)

**Tasks 7 and 8 are the only tasks touching `crates/events` and `crates/protocol` after Task 1's
additive vocabulary, and all three are strictly sequential — one agent at a time, Constraint 27.**

## Task 7: `events` + `protocol` — the two variants and the two bumps

**Files:** `crates/events/src/hooks.rs` (Task 1's, extended with the `ts-rs` derives only),
`crates/events/src/journal.rs`, `crates/events/src/lib.rs`, `crates/protocol/src/lib.rs`, and
**`crates/events/src/surface.rs` (one stale test only)** — found and fixed during
implementation, not predicted here: `schema_version_bumped_by_exactly_one_for_mcp_server_observed`
asserts `crate::SCHEMA_VERSION` LIVE (`before + 1 == 6`), so it goes red the instant this task's
own `SCHEMA_VERSION` bump lands, exactly the live-vs-historical distinction
`protocol::PROTOCOL_VERSION`'s tests already draw for the identical reason. mcp-plan.md Task 13
touched this same file for skills' equivalent test one bump earlier
(`schema_version_is_five` → `schema_version_bumped_by_exactly_one_for_mcp_server_observed`); this
task repeats that exact treatment (the now-stale test frozen to a historical delta, a fresh
`schema_version_bumped_by_exactly_one_for_hook_events` added beside it) rather than leaving the
gate red or silently absorbing the omission. **`crates/events/src/mcp.rs` (one stale test
only)**, for the identical reason: `schema_version_and_journal_event_variants_bumped_by_exactly_
one_for_mcp_server_observed` also asserts both `crate::SCHEMA_VERSION` and
`crate::journal::JournalEvent::VARIANTS` LIVE, and both go red the instant this task's bumps
land; frozen to a historical record the same way, in the same commit. Global Constraint 13 —
amend in the same commit.

**This is the expensive task and the one that invalidates local sessions. Land it in one commit.**

The four vocabulary types already exist (Task 1). What this task adds to them is their **wire
presence**: `#[derive(TS)]` on all four, and on `HookHandlerId` the branded
`#[ts(type = "string & { readonly __brand: \"HookHandlerId\" }")]`, opaque exactly as
`McpFingerprint`, `BlobHash` and `ObjectId` are. Nothing about their Rust shape changes; a task
that finds itself editing a variant list here has found a Task 1 defect and must raise it rather
than fix it in passing.

`JournalEvent::HookInvoked` and `JournalEvent::HookSettled` exactly as hooks.md §7.1 writes them,
including `turn: Option<TurnId>` and the total match over `HookPoint` that decides which points may
carry `None`. `JournalEvent::VARIANTS` **+2** over the value this task finds; `NAMES` gains
`"hook_invoked"`, `"hook_settled"` in declaration order.

`SCHEMA_VERSION` **+1** with its own comment line; `PROTOCOL_VERSION` **+1**, once
(Constraints 14, 15). Both stated as deltas over Task 1's recorded values; neither is a literal in
this document's gift.

**This plan's delta to the protocol census is zero on every axis:** `Request::METHODS` +0,
`Notification::METHODS` +0, `Capability`'s arm count +0, `ErrorData::VARIANTS` +0,
`Response::VARIANTS` +0. A task that moves any of them has contradicted hooks.md §8 and must raise
it.

**Tests first:** `NAMES` has exactly `VARIANTS` entries and equals `all_variants().map(kind)` in
declaration order; serde round-trips both bodies including a `turn: None`, an
`exit_code: None`, and every `HookOutcome`/`HookDecision` variant; `project()` ignores both — a
`ModelContext` over a log containing them is **identical** to one built without them, which is
hooks.md §8.1's claim as a test; `surface_set_is_closed` unchanged and `SurfaceEvent::VARIANTS == 5`
asserted **by value** (Constraint 8 — the one literal permitted); `UserOrigin`'s and
`SyntheticReason`'s arm counts unchanged as a **delta of zero against Task 1's recorded values**,
which is also where hooks.md §8's correction of the research dossier's 7-and-6 gets pinned;
`EventLog::append` accepts both bodies with no new `AppendError` arm; the five protocol census
constants asserted unchanged as deltas of zero, in a named test beside
`protocol_census_unchanged_by_mcp_server_observed`'s precedent, plus
`protocol_version_bumped_by_exactly_one_for_hook_events`.

**Gate:** `cargo test -p hephaestus-events`; `cargo test -p hephaestus-protocol`;
`cargo clippy -p hephaestus-events -p hephaestus-protocol --all-targets -- -D warnings`.

**Done:** both version comments name hooks.md §8; a pre-existing local `hephaestus.db` now refuses
`session/resume` with `-32002`, and that is the expected, documented cost. **`npm --prefix web run
check` and the ts-rs drift test are now RED, deliberately** — Task 8 is where they go green, and
the completion note says exactly which assertions are failing so the next agent can tell an
expected red from a real one.

## Task 8: the `ts-rs` regeneration and the census

**Files:** `web/src/wire/generated/**` (regenerated), `crates/protocol/tests/ts_bindings.rs` (only
if the generator's file list needs the new types named).

Run the generator:

```
HEPH_UPDATE_TS_BINDINGS=1 cargo test -p hephaestus-protocol --test ts_bindings
```

**Its own task, deliberately**, for the reason mcp-plan.md learned across its Tasks 13–15: a
regeneration commit that also contains hand-written TypeScript makes the generated diff unreviewable
and makes a stale binding indistinguishable from a deliberate edit. Nothing in this task is
hand-written except a file-list line if one is needed.

**Tests first:** the drift test — red since Task 7 — passes; `web/src/wire/generated/kinds.ts`'s
`JournalEvent` array gains `hook_invoked` and `hook_settled` and its counts match the Rust census
constants; `HookHandlerId` generates as a **branded** `string`, not a bare one (the landmine
`EXTERNAL["events"]`'s own comment describes).

**Gate:** `cargo test -p hephaestus-protocol`; `python3 scripts/check_boundaries.py`.

**Done:** `npm --prefix web run check` is red **only** on the total record Task 9 fills in, and the
completion note names which keys.

## Task 9: `web/` — the total record, the projection, the row

**Files:** `web/src/projection/chat.ts`, `web/src/projection/chat.test.ts`,
`web/src/ui/Transcript.tsx`, `web/src/ui/Transcript.test.ts`, plus whatever total records `tsc`
names.

`JOURNAL_TABLE` gains **two** keys: `hook_invoked: "hidden"` (with a comment carrying hooks.md
§7.3's reason, beside `tool_call_dispatched`'s and `skill_indexed`'s identical ones) and
`hook_settled: "shown"`. The `shown` arm projects into one `ChatItem` and renders as one transcript
row **with the form copied from the `mcp_server_observed` row**
(`web/src/ui/Transcript.tsx:552-563`): a `META` `role="listitem"` div, `data-chat-kind` and a status
data attribute, a first line `<handler>: <outcome sentence>` through `sanitize(…, "strict")`, and a
second `role="alert"` line carrying the reason **only** when `decision` is `Deny` or `Ask`.

The projection stays pure: no React, no IO, no `fetch`.

**Tests first:** every `HookOutcome` and every `HookDecision` projects to a distinct,
distinguishable item; `hook_invoked` pushes nothing; the second line appears for `Deny`/`Ask` and
not otherwise; hook-authored text crosses the sanitizer at the render surface (the assertion
`Transcript.test.ts:148`'s `mcp_server_observed` case already makes, extended).

**Three assertions in `web/src/projection/chat.test.ts` go red and all three must be updated —
not one.** `:1054` and `:1055` assert `HIDDEN_JOURNAL_COUNT === 21` and
`SHOWN_JOURNAL_COUNT === 13` **by value**; only `:1056` is the sum-equals-census check. Adding
`hook_invoked: "hidden"` and `hook_settled: "shown"` makes them **22** and **14**, and
`JOURNAL_KINDS.length` **36**. The test's own name (`"JOURNAL_KINDS has 34 entries and this
module's own table matches it exactly, 21 hidden"`) and the running accounting comment above it
(`:1040-1051`, which narrates every prior move from 30 onward) are updated in the same edit, in
that comment's established form: *"hooks-plan.md Task 9 (hooks.md §7.3) adds `hook_invoked` as a
TWENTY-SECOND hidden entry and `hook_settled` as a FOURTEENTH non-hidden arm
(`JournalEvent::VARIANTS` 34 → 36) — 22 hidden, 14 shown."* A task that fixes only the sum check
leaves two by-value assertions red and the file's own narrative stale.

**Gate:** `npm --prefix web run check`; `npm --prefix web run build`;
`python3 scripts/check_boundaries.py`.

---

# Part IV — the daemon wiring (no wire change; this is where the events start being appended)

**This part comes after Part III on purpose.** `ServerToolHooks` appends `HookInvoked`/`HookSettled`
— it is the first code that does — and those variants do not exist until Task 7. A `server` task
scheduled before them would either not compile or would ship a runner that logs nothing, with no
later task owning the repair, and Task 12's "every `HookInvoked` has exactly one `HookSettled`"
would then test code nobody wrote. The `core` seam (Part II) has no such dependency: it defines the
trait and the gate stage, and `NoToolHooks` appends nothing.

## Task 10: `server` — `ServerToolHooks`, the session-scoped points, and `PostCompact`

**Files:** `crates/server/src/hooks.rs` (new), `crates/server/src/dispatch.rs`,
`scripts/check_boundaries.py`, `crates/server/Cargo.toml`, **`CLAUDE.md` (the dispatch-thread IO
list, entry 4 only — see below)**.

`ALLOWED["server"]` gains `"hooks"`. `ServerToolHooks` implements `core::ToolHooks` over a
`hephaestus_hooks::HookRunner`, holding the turn-scoped store share `LiveControls`,
`ChannelApprover` and `ServerCompactionHooks` already carry — constructed and handed in by
`dispatch_submit_turn` beside them (the `ServerCompactionHooks` literal it copies is at
`crates/server/src/dispatch.rs:2716`, inside the `let outcome = { … }` block that starts at
`:2704`), through `agent.set_tool_hooks(...)`.

**Three points are dispatched from `dispatch.rs` directly, and exactly three**: `UserPromptSubmit`
in `dispatch_submit_turn` **before** the `Agent` is built, pushing its `additionalContext` as a
`PreludeInjection { origin: Synthetic }` **after** the skills injections already pushed there
(hooks.md §10's fixed order); `SessionStart` on `session/create` and `session/resume` **after** the
`Preamble` is authored, output discarded except for the log (hooks.md §3.2); and `SessionEnd`,
detached, on `session/close`.

**`Notification`, `ApprovalDecided`, `SubagentStart` and `SubagentStop` are NOT dispatched from
here.** Their call sites are in `core` and landed in Task 5 (`gate` at `orchestrator.rs:75`/`:89`;
`core::dispatch::run_delegated` at its `ChildSpawned`/`ChildSettled` appends). What this task adds
is `ServerToolHooks`' **bodies** for the four observer methods — spawn detached, append
`HookInvoked`/`HookSettled`, register the child with the reaper — and nothing in `dispatch.rs`
calls any of the four. A task that finds itself adding an observer dispatch to `dispatch.rs` has
misread hooks.md §4.2: `dispatch.rs` cannot see those events, which is why the observers exist.
`crates/server/src/delegate.rs` is **not** in this task's file list, deliberately: it mints the
child and appends nothing (`delegate.rs:207-209`).

**`PostCompact` is a third body appended to `ServerCompactionHooks::after`**
(the struct at `crates/server/src/dispatch.rs:3541`, its `after` at `:3596`), after todo's
re-injection and skills' catalog re-append,
threading `first_free_slot`. **No new implementor of `CompactionHooks` is written**
(Constraint 19; compaction.md:1198-1200, binding). A task that finds `ServerCompactionHooks`
genuinely insufficient raises an amendment to compaction.md rather than forking the mechanism.

**`PostCompact` sends no `trigger`, and it does not fire on a manual `turn/compact`** (hooks.md
§3.1 Gap 1, §5.2). `CompactionHooks::after` receives no trigger discriminator and
`CompactionOutcome` carries none, so there is nothing to send; and `dispatch_compact`
(`crates/server/src/dispatch.rs:3090`) runs the pass on `hephaestus_core::NoHooks`
(`dispatch.rs:3171`) by compaction.md §8.1's written ruling, quoted in that function's own doc at
`:3087-3089`. **This task does not change either fact.** A task that wires a second
`ServerCompactionHooks` into `dispatch_compact` has taken compaction.md §8.1's ownership decision
on its own authority; the gap is recorded with its trigger and stays recorded.

**This task appends CLAUDE.md's dispatch-thread IO entry 4**, in Amendment 7's exact text — hook
subprocess IO on `session/create`, `session/resume`, `turn/submit` and `session/close`
(`HookRunner`/`ServerToolHooks`, 2026-09-04). It is the **one** amendment Task 14 does not apply,
because Constraint 7 makes a tree that has the IO without the entry a defect, and this is the tree
that first has the IO. An append to that list, never a re-argument of the doctrine.

**The tool-name partition test lives here**, in the one crate that sees both `hephaestus_hooks` and
`hephaestus_tools`: every entry of `catalog_with(CatalogFeatures { mcp: true })` plus the
`core`-owned `task` is in exactly one of `MAPPED` / `PASS_THROUGH` (hooks.md §5.4).

**Tests first:** the partition test above; a `PreToolUse` hook configured through a real
`hooks.json` and a real fixture binary narrows a real gate decision inside a real `Server`;
`UserPromptSubmit` context lands as a prelude message **after** the skills ones; a detached observer
leaves no zombie (process-table observation); `PostCompact` fires after `CompactionCompleted` and
its slot return threads correctly with a todo re-injection in the same pass; a `Server` with no
`hooks.json` behaves byte-identically to one built before this task.

**Gate:** `cargo test -p hephaestus-server`; `cargo clippy -p hephaestus-server --all-targets --
-D warnings`; `python3 scripts/check_boundaries.py`.

**Done:** `git diff --stat` shows `crates/server`, `scripts/check_boundaries.py`, one
`Cargo.toml`, and `CLAUDE.md` at **+4 lines** (entry 4 and nothing else — the crate-table row and
the deferred-capabilities paragraph are Task 14's).

## Task 11: `cli` — loading `hooks.json`, the notices, the recursion guard

**Files:** `crates/cli/src/config.rs`, `crates/cli/src/main.rs`, `crates/server/src/lib.rs`
(one re-export line).

A `load_hooks`/`load_hooks_with_env` pair beside the existing `load_mcp`/`load_mcp_with_env`
(`crates/cli/src/config.rs:135-180`), reaching `hephaestus-hooks`' own `load` **only through
`hephaestus_server`'s re-export** (Constraint 5), with the same hard-stop-on-unparseable rule the
MCP loader already applies. Task 2's load-time notices are printed here, once, at startup — the one
place in this plan that writes to a terminal.

`HEPH_HOOKS_DISABLED=1` in the process environment means **no hooks are loaded at all** — jcode's
recursion guard honored at the outermost point, so a hook that shells out to `hephaestus` cannot
recurse.

**Tests first:** `crate_source_never_names_the_hooks_crate`, copying
`crate_source_never_names_the_mcp_crate`'s shape exactly; an unparseable `hooks.json` is a hard
startup failure with a message naming the file; a missing one is silent; `HEPH_HOOKS_DISABLED=1`
yields an empty config even with a valid file present; the `env_only_config` literal compiles —
**the struct-literal exhaustiveness tax, predicted in hooks.md §8 rather than falsified a third
time**, and the completion note counts its lines.

**Gate:** `cargo test -p hephaestus-cli`; `cargo clippy -p hephaestus-cli --all-targets --
-D warnings`.

---

# Part V — proof and closure

## Task 12: end-to-end, the interop measurement, and the gate proved adversarially

**Files:** `crates/server/tests/hooks.rs` (new),
`crates/server/tests/fixtures/bash_command_validator_example.py` (a byte-identical copy),
`crates/server/tests/fixtures/hookify_hooks.json` (a byte-identical copy of
`claude-code/plugins/hookify/hooks/hooks.json`).

hooks.md §11's layers 2 and 3, in full.

**The interop measurement is this task's centrepiece and is written first.**
`claude-code/examples/hooks/bash_command_validator_example.py` is copied byte-for-byte into
`crates/server/tests/fixtures/` with a header comment naming its origin, and the test **asserts its
bytes against a recorded digest** (Constraint 24). Wired through a real `hooks.json` with
`"matcher": "Bash"`, a real `bash { "command": "grep TODO src" }` must be blocked, observed as
`ToolResult { outcome: Synthetic { reason: Denied } }` at the declared slot with the script's own
`Use 'rg' (ripgrep) instead of 'grep'` line in the message. **If the script needs an edit, half 1
of the hypothesis is falsified and the edit is the finding** — the task's completion note says so
rather than the agent fixing it.

**The second interop measurement is the honest negative, and it is written here too**
(hooks.md §0.1(2b), §3.2). Measurement (2) above deliberately uses the one hook artifact in the
corpus that has **no `hooks.json`** — a standalone script neither of this spec's two refusals can
touch — so measuring only it would answer an easier question than the experiments row asks.
So: `claude-code/plugins/hookify/hooks/hooks.json`, copied **byte-for-byte** (digest asserted,
Constraint 24's rule applied a second time) to a session's `$HEPH_STATE_DIR/hooks.json`, must
**load** — four handlers registering with the expected `user:<Event>:0:0` ids across `PreToolUse`,
`PostToolUse`, `Stop` and `UserPromptSubmit` — and then **fire nothing**, because every one of its
`command` strings carries `${CLAUDE_PLUGIN_ROOT}`, which hooks.md §3.2 refuses to interpolate.
**The assertion is on the load-time notice, by handler id and by variable name**, not on the
absence of an effect: a later build that silently began interpolating must fail this test rather
than quietly "fix" it. The completion note records the pair of numbers the write-up needs:
**13 of 13 shipped plugin commands load, 0 of 13 fire**, against **0 of 13** containing any refused
shell metacharacter. **This result is expected and is not a reason to hold the task**; it is the
measured price of user-scope-only with no interpolation, and hooks.md §13.1 Q2 owns the trigger
for changing it.

Then, over a real `Server` on real pipes: a `PreToolUse` `Ask` fires the approval and the call runs
on allow; a hook `ToAsk` on a `Policy`-`Deny`d call stays `Deny`; `PostToolUse` context lands as one
`Synthetic` `UserMessage`; a `Stop` block reopens the same turn and the ninth block ends it; every
`HookInvoked` has exactly one `HookSettled` with the same `handler` across a session exercising all
eleven points; a session with no `hooks.json` produces a log byte-identical to one from before this
plan.

**Layer 3, adversarially, and it must not be dropped:**

- a scripted provider issuing a `read` with a `PreToolUse` hook configured — the read must be
  observed **not** to have started before the `AssistantMessage` landed (hooks.md §0.1(4)), the
  mirror image of the existing overlap assertion, which stays green in its own no-hooks form;
- a hook printing `permissionDecision: "allow"` against a `Policy` that returns `Deny` — the call
  is denied **and the tool process is never spawned**, observed on the process table. That is
  Global Constraint 18 as an observation about the world and is the empirical proof of §4.2's
  no-`ToAllow` claim.

**Gate:** `cargo test -p hephaestus-server`; `cargo clippy -p hephaestus-server --all-targets --
-D warnings`.

**Done:** the completion note carries the interop result verbatim — blocked or not, and if not,
what the edit would have been.

## Task 13: the Playwright spec, and the scripted-daemon fixture

**Files:** `web/tests/e2e/hooks.spec.ts` (new), `crates/gateway/examples/scripted_daemon.rs`.

`scripted_daemon` gains a `--hooks` mode. It writes a real `hooks.json` at
**`state_dir.join("hooks.json")`** — `$HEPH_STATE_DIR`, resolved by that file's own
`resolve_state_dir()` (`crates/gateway/examples/scripted_daemon.rs:670`) exactly as
`setup_mcp`'s pin store already does (`:629`, `state_dir.join("mcp")`) — pointing at
`crates/hooks/examples/`' fixture binaries, building them with `cargo build --example … -p
hephaestus-hooks` if not already present beside the daemon.

**Not the daemon process's own `cwd`.** `--mcp` writes `.mcp.json` to `cwd`
(`scripted_daemon.rs:579`) because `.mcp.json` is **project** scope; `hooks.json` is **user** scope,
`$HEPH_STATE_DIR/hooks.json` (hooks.md §5.1), which is where Task 11's loader reads it. A daemon
started with the file at `cwd` loads **no hooks at all** and the Playwright spec below fails with
no diagnosis — the exact failure this sentence exists to prevent.

**`--hooks` is `--plan`-only** and errors alongside `--echo`, beside the three checks already there
(`scripted_daemon.rs:340-348`: `--compaction-window`, `--subagents`, `--mcp` each `requires --plan,
not --echo`). And the flag's own doc says "the pattern `--mcp` uses", **naming one pattern rather
than two**: skills has **no** flag at all (`scripted_daemon.rs:161-165` — *"no `--skills-dir` flag,
no mode switch"*), so "the pattern its `--mcp` and skills modes already use" named one pattern and
one non-pattern and is corrected here.

It needs **no new boundary edit**, because `scripted_daemon` is an example inside `gateway`'s
existing `DEV_ALLOWED` row and reaches the hook config only through `hephaestus_server`'s
re-export, never naming `hephaestus_hooks`.

`web/tests/e2e/hooks.spec.ts` drives the real flow: submit → a `bash` tool card → the hook row
appears in the transcript with its outcome sentence → the denial's ⚠ second line renders → the
turn completes. Plus the honest-degradation case: a `slow` fixture on the gate produces an approval
modal (the fail-to-`Ask` ruling, hooks.md §6.1, visible on screen) and the turn completes.

**This task WRITES the spec and does not RUN it.** Constraint 26: no task runs Playwright; the
coordinator runs `npm --prefix web run e2e` once per pipeline, after the batch gate.

**Tests first:** the spec itself is the test; additionally, the `PORTED`/`NOT_PORTED` `Exclude`
proof still compiles and `crates/tui/tests/web_parity.rs` is **unchanged** — a hook row is not a TUI
affordance and buckets nowhere (hooks.md §7.3, §13.2 Q10).

**Gate:** `npm --prefix web run check`; `npm --prefix web run build`;
`cargo build --example scripted_daemon -p hephaestus-gateway`;
`python3 scripts/check_boundaries.py`.

## Task 14: documentation closure, the amendments, and the experiment record

**Files:** `docs/design.md`, `docs/design/hooks.md`, `docs/design/mcp.md`,
`docs/design/compaction.md`, `CLAUDE.md`, `AGENTS.md`, `docs/experiments/README.md`,
`docs/plans/hooks-plan.md`.

Apply every amendment below. Then write the experiment result block in the form the existing blocks
use, answering hooks.md §0.1's measurement honestly — **including any count that came out higher
than predicted, named as a falsified sub-prediction rather than smoothed over.** The precedent is
diffs-plan.md Task 14's own `crates/tui` finding, recorded rather than absorbed, and mcp-plan.md
Task 17's two in-flight repairs.

The measurements this task must actually run and record, not assert:

- `git diff --stat` proving `crates/providers/`, `crates/sandbox/`, `crates/vcs/`, `crates/mcp/`,
  `crates/gateway/` (non-example), `crates/tui/` and `crates/cli/src/render.rs` changed by **zero
  lines**. The `tui` half is the prediction diffs and skills each got wrong and MCP got right;
  getting it right again is a claim about *why*, and getting it wrong is a finding about those
  files.
- The five protocol census constants and the three surface-enum arm counts, each **unchanged by
  this plan's diff**, recorded as a delta of zero against Task 1's recorded values with those
  values printed beside them. `SurfaceEvent::VARIANTS` still **5** is the one literal.
- `PROTOCOL_VERSION` and `SCHEMA_VERSION` at exactly **+1** over their pre-Task-9 values, both
  numbers printed; `DB_SCHEMA_VERSION` at **+0**.
- `cargo tree -p hephaestus-hooks -e normal`, and `grep -c tokio` over it — zero. The workspace's
  total external dependency set before and after — predicted **identical**.
- **Both interop results** (Task 12). (2) stated as pass or fail, and if pass, stated *with* the
  six-row tool-name table named as a cost hooks.md §5.4 flagged and the original hypothesis did
  not — **and with the statement that (2)'s fixture is the one corpus artifact carrying no
  `hooks.json`, so it exercises the wire contract and not the loader.** (2b) stated as the pair of
  numbers it is: **13 of 13 shipped plugin commands load, 0 of 13 fire** (`${CLAUDE_PLUGIN_ROOT}`),
  against **0 of 13** carrying a refused shell metacharacter. The write-up says plainly that the
  refusal this spec first called its largest interop gap costs nothing measured, and the one it
  called a footnote costs everything — that inversion is a finding about how the spec chose its
  measurement, and hooks.md §0.1 records it in the spec's own words.
- The forced-line count across the four signature changes: `gate` (**11** sites),
  `speculation_safe` (**3**), `run_step` (**29**), `run_delegated` (**1**) — hooks.md §4.4 predicts
  **≈44**, and the closure task prints the real number beside it. Plus `cli`'s `env_only_config`
  (Task 11). All **predicted** in this plan rather than discovered — and the ≈44 is itself the
  correction of an earlier prediction of "one", which the write-up states as the sub-prediction
  that was falsified before implementation rather than after.
- **Which four of the eleven point names diverge from claude-code**, measured against its own
  validator's nine-name list (`plugins/plugin-dev/skills/hook-development/scripts/
  validate-hook-schema.sh:41`), and the two recorded gaps of hooks.md §3.1 — `PostCompact` not
  firing on a manual `turn/compact`, and a `Stop` block's text arriving as `UserOrigin::FollowUp`
  — each restated with its trigger and confirmed still open.
- Which of hooks.md §13.2's five genuinely-open questions are closed, and which are not — Q9's
  measurement in particular is *started* by Task 4's note and not finished, and saying so is the
  answer.
- **Which of the six §13.1 defaults the maintainer has since ratified, reversed, or not yet seen.**
  A default still unratified at closure is recorded as such, not silently promoted.

**Gate:** `python3 scripts/check_boundaries.py`. (No code changes; the coordinator's batch gate
covers the tree.)

**Done:** every citation in every amended section resolves; no spec section depends on an unruled
decision; hooks.md §0.1's prediction is answered item by item.

---

## After Task 14

- **Plugins** are the last unbuilt noun in design.md 2.8, and this item's result is their opening
  argument rather than a blank page — the same handover mcp.md §9.2 gave this item.
- **Project-scope hooks** (hooks.md §13.1 Q2) are the largest deferred piece, with three named
  candidate trust mechanisms and an identity shape (§7.1's handler id) already built for the first.
- **hooks.md §13.2 Q9's constant measurement** is owed and is not this plan's to deliver: it needs
  real hooks over ordinary use, not fixtures. Same standing as mcp.md §13 Q6.
- **§13.2 Q10** — the third web/TUI asymmetry — is now countable rather than anecdotal.

---

## Amendments this plan requires

Each names a target and its replacement or addition. **Task 14 applies them, with exactly one
exception**: Amendment 7's item 2 (CLAUDE.md's dispatch-thread IO entry 4) is applied by **Task
10**, the task that lands the IO, because Global Constraint 7 makes a tree carrying the IO without
the entry a defect on that day rather than at closure. Any task that trips over any of the others
must cite it rather than working around it.

**Three of them are corrections this plan inherits rather than causes**, and they are listed first
because they are provenance repairs under CLAUDE.md's own "Constants cite provenance" discipline
applied to prose, not consequences of this work.

### Amendment 1 — the `with_updated_hook_input` provenance correction (five sites, four files)

**Cause.** `docs/design.md:35`, `docs/design/mcp.md:1134` **and `:1156`**, `CLAUDE.md:433` and
`docs/experiments/README.md:13` all attribute `with_updated_hook_input` to **jcode**. The only
occurrence of that identifier anywhere in the corpus is
`codex/codex-rs/core/src/tools/registry.rs:146` (called at `:609`). jcode's hooks
(`jcode/docs/HOOKS.md`, `jcode/crates/jcode-base/src/hooks.rs`) have **no rewrite capability at
all**: exit 0 allows, exit 2 blocks, anything else fails open.

**Five sites, not four, and the wording differs at three of them — so this is not one literal
find-and-replace.** An earlier draft of this amendment prescribed replacing
``(jcode's `with_updated_hook_input`, claude-code's `updatedInput`)``, which matches only two of
the five. Each site's **current text** is given below so a fresh agent can match it exactly; in
every case only the attributing word changes, and each edit carries a short parenthetical saying it
is a correction and naming `codex-rs/core/src/tools/registry.rs:146` as where the identifier
actually lives.

| # | Site | Current text (match this) | Becomes |
|---|---|---|---|
| 1 | `docs/design.md:35` (row 2.8) | ``in place (jcode's `with_updated_hook_input`, claude-code's `updatedInput`) has no MCP shape, so`` | ``jcode's`` → ``codex's`` |
| 2 | `docs/design/mcp.md:1134` (§9.2) | ``vocabulary at all. jcode's `with_updated_hook_input()` and claude-code's `updatedInput` are both`` | ``jcode's`` → ``codex's`` (note the `()` and the `and`, not a parenthesised pair) |
| 3 | `docs/design/mcp.md:1156` (§9.3(A), the quoted design.md amendment) | ``> tool call's arguments in place (jcode's `with_updated_hook_input`, claude-code's`` / ``> `updatedInput`) has no MCP shape, so hooks will share this transport and need request shapes of`` — **the pair is split across two lines** | ``jcode's`` → ``codex's`` |
| 4 | `CLAUDE.md:433` | ``  `with_updated_hook_input`, claude-code's `updatedInput`) has no shape in MCP's vocabulary at`` — the attributing ``(jcode's`` is on **`:432`**, one line up | ``jcode's`` → ``codex's`` on `:432` |
| 5 | `docs/experiments/README.md:13` | ``— jcode's `with_updated_hook_input()`, claude-code's `updatedInput` — has **no shape in MCP's vocabulary at all**`` | subsumed: Amendment 10 replaces this row in full, and §14's replacement text must not reintroduce the misattribution |

**`CLAUDE.md:426` is not a site.** It is that paragraph's first line (*"MCP has now left the
deferred list…"*); the identifier is seven lines below it. An agent that opens `:426` and edits
what it finds there has edited the wrong sentence.

**The claim those sentences make survives intact** — the operation genuinely has no shape in MCP's
vocabulary — and only the citation changes.

### Amendment 2 — `docs/design.md:96-99`, the deferred list

**Cause.** The list reads *"subagents · extension-protocol activation (incl. MCP) · skills loading ·
memory · TUI · …"*. Subagents, skills, memory, TUI and the MCP third have all left it; the line was
never repaired, and the word "hooks" never appears in it — so the item this plan completes is
invisible in the one list that is supposed to name it. mcp.md's closure left the entry standing
because it only took a third of it.

**Edit.** The entry `extension-protocol activation (incl. MCP)` is **removed** from the list, and a
dated paragraph is appended below in the form the todo, memory, subagents and MCP paragraphs already
use, recording: the MCP third landed 2026-09-03; the hooks two-thirds landed with this plan; and
**plugins** are what remains of design.md 2.8, named explicitly so the list stops under-describing
itself. The `subagents`, `skills loading`, `memory` and `TUI` entries are **not** this plan's to
touch — they are already covered by their own paragraphs, and this amendment removes exactly one
entry.

### Amendment 3 — `docs/design.md:59` (4.1), the "exactly once" clause

**Cause.** 4.1's MCP amendment says *"Format uniformity loses to interoperability exactly once, for
exactly this file."* hooks.md §5.1 makes the same trade a second time, for `hooks.json`, on the same
reasoning. Leaving the sentence alone would make a written decision quietly false.

**Edit.** Appended to 4.1 as a delta over the MCP amendment, never a rewrite of it: *Amended
2026-09-04, [hooks.md](design/hooks.md) §5.1. The clause above read "exactly once, for exactly this
file". It is now **twice, for exactly these two files** — `.mcp.json` at the project root and
`hooks.json` under `$HEPH_STATE_DIR` — and for one reason stated once: a config file whose entire
value is that it already exists in users' setups is not a file whose format we get to choose.
`hooks.json` is user scope only in v1, and the project scope is a separate ruling with a named trust
trigger (hooks.md §13.1 Q2).*

### Amendment 4 — `docs/design.md:35` (2.8) and `:47` (3.6), the rows this item completes

**Edit to 2.8**, appended after the MCP amendment: the transport-and-process-isolation claim is
confirmed a second time by a subsystem that **does not use the same transport** — hooks are
subprocess-per-invocation, not NDJSON-over-a-long-lived-pipe — which narrows "one protocol" further
than mcp.md did: it is one *doctrine* (child processes, not dynamic loading; a contract at the
process boundary), realized twice with two wire shapes. Whether that counts as "one protocol" is
the finding, stated rather than assumed.

**Edit to 3.6**: *"the first one will be defined by hooks, whose needs MCP cannot express"* gets its
answer — the first extension API was **adopted, not authored**, and the sentence's premise (that
hooks would need request shapes of their own) is answered by hooks.md §0.1's measurement rather
than by assertion.

### Amendment 5 — `docs/design.md:60` (4.2), the crate count

**+1**, twelve → thirteen, gaining `hooks` (the hook runner, hooks.md §1.1) — the same edit
diffs-plan.md Amendment 5 made for `vcs` and mcp-plan.md Amendment 5 for `mcp`, in the sentence
those amendments rewrote. **The closure task reads the cell's current number rather than assuming
twelve.**

### Amendment 6 — `docs/design/mcp.md` §9.2 and §9.3(F)

§9.2's prediction — *"hooks will share this subsystem's transport and process isolation and will
need request shapes of their own"* — gets a dated answer beneath it, in whichever direction Task 12
measured, **including the case where it was wrong**, which is the outcome hooks.md §0.1 pre-registers
as the interesting one. §9.3(F)'s "Hooks + extension API (unstarted)" line is updated to name this
spec and its result. `:1134`'s citation is corrected by Amendment 1.

### Amendment 7 — `CLAUDE.md`

Five edits, each in the shape mcp-plan.md Amendment 5 already made:

1. The **crate-graph table** gains a `hooks` row (*"Hook runner: subprocess per invocation,
   claude-code's contract; drives child processes"*, May depend on: `events`), and `server`'s "May
   depend on" cell gains `hooks`.
2. **Entry 4** appended to the enumerated dispatch-thread IO exception list — hook subprocess IO on
   `session/create`, `session/resume`, `turn/submit` and `session/close`
   (`HookRunner`/`ServerToolHooks`, 2026-09-04). **An append, not a re-argument** — that list's
   shape exists so a later subsystem appends. **Applied by Task 10, not by Task 14**: Global
   Constraint 7 says a task that lands hook IO without this append has left the hard rules' own
   list stale, and Task 10 is the task that lands it. Task 14 verifies the entry is there and
   applies the other four edits in this amendment.
3. The **deferred-capabilities paragraph**: *"the extension API proper — hooks and plugins"* becomes
   hooks-landed / plugins-deferred, with this item's result block and its own version-cost table in
   the form the todo, memory, subagents and MCP paragraphs use.
4. The `:426` **provenance correction** (Amendment 1).
5. The **capability paragraphs** around `:242-261`: no `Capability` arm is added, and that zero is
   stated in the same paragraph that records `Compaction` emptying
   `v1_with_controls().not_yet_served` — because a reader of that paragraph will otherwise expect a
   new subsystem to have added one.

### Amendment 8 — `AGENTS.md`

One new hard rule, in the form the `tools`-strings and skill-body rules already take:

> **A hook is out-of-process and passes the gate** (hooks.md §4.2, added 2026-09-04): a hook may
> make a tool call **more** restricted and may never license one. `HookNarrowing` has no `ToAllow`
> variant and `GateOutcome::Proceed` stays the only signal that licenses dispatch. A design that
> wants a hook to approve something has misread Global Constraint 18, not found a gap in it. And
> hook config is **user scope only**: a project-scope `hooks.json` is exactly the checked-in file
> executing code without passing the choke point that the rule above this one calls the one thing
> the permission design exists to make impossible.

### Amendment 9 — `docs/design/compaction.md` §8.5 and §8.1

Its ruling — *"do not invent a second hook"* — was followed and is now **tested** rather than
promised. A dated note records that `PostCompact` is a third body on `ServerCompactionHooks::after`,
that no second implementor of `CompactionHooks` exists, and that `PreCompact`/`before` was
**declined** on §8.1's own zero-consumers rule with its trigger re-stated (hooks.md §13.1 Q4).

**And it records the two things the extension protocol found that §8.1 did not anticipate**, so
they are compaction.md's to own rather than hooks.md's to carry alone:

1. **`CompactionHooks::after` cannot tell a hook why the pass ran.** Its inputs are `outcome`,
   `at`, `first_free_slot`, and `CompactionOutcome` carries no trigger discriminator — the trigger
   lives in `PassRequest`, which `after` never sees. claude-code's `PostCompact` payload has one;
   Hephaestus's cannot, so it sends none (hooks.md §5.2). Trigger for changing it: a consumer that
   needs the discriminator, at which point `CompactionOutcome` gains a field.
2. **§8.1's ownership ruling means `PostCompact` never fires on a manual `turn/compact`.**
   `dispatch_compact` runs on `NoHooks` by that ruling (`crates/server/src/dispatch.rs:3087-3089`),
   so the out-of-process hook inherits the same silence the in-process extensions have. Recorded as
   a gap of compaction.md's, with its trigger: the first subsystem that wants a post-pass extension
   on the idle path.

### Amendment 10 — `docs/experiments/README.md`

Line 13's **Hooks + extension API** row is replaced in full by hooks.md §14's verbatim text,
**including the evidence-trail cell**, which changes from
`reports/jcode.md, reports/claude-code.md, reports/pi.md` to
`reports/codex.md, reports/claude-code.md, reports/jcode.md, reports/deepseek-harness.md,
reports/openclaw.md, reports/pi.md` — codex is the load-bearing reference (the only 12-event Rust
implementation, the only `mcp_tool` handler kind, the only actual `with_updated_hook_input`), dsh
is the only harness that wrote down a merge rule and a log-event pairing, and openclaw is the only
per-hook failure-policy map. The result block is appended to it by Task 14.

### Amendment 11 — `scripts/check_boundaries.py`

`ALLOWED["hooks"] = {"events"}` and `EXTERNAL["hooks"] = {"serde", "serde_json"}` (Task 1);
`ALLOWED["server"]` gains `"hooks"` (Task 10). **No other row changes**, and the `EXTERNAL` comment
names `regex` and `wait-timeout` as refused by name with their reasons, as `mcp`'s row names `rmcp`.

---

## Open questions this plan does not answer

- **hooks.md §13.1's six defaults** are the maintainer's to ratify. This plan implements them; Task
  14 records which are still unratified at closure.
- **hooks.md §13.2 Q9's constant measurement** needs real hooks over ordinary use.
  `HOOK_DETACHED_DEADLINE` and `HOOK_POLL_INTERVAL` ship as `PROVENANCE: NONE` and may not be cited
  as validated until it exists.
- **Whether `Stop` should fire inside a child session** (§13.2 Q8) is jointly owned with
  subagents.md and cannot be answered by either spec alone.
- **Whether the web/TUI journal-event asymmetry should become a written rule** (§13.2 Q10) is a
  question about `NOT_PORTED`'s meaning, not about hooks.

---

## Closure record — Task 14, 2026-09-04

**Applied.** Amendments 1–6, 7 (items 1, 3, 4, 5), 8, 9 and 10. **Amendment 7 item 2 was verified,
not re-applied**: Task 10 (`1f278e2`) appended entry 4 to CLAUDE.md's dispatch-thread IO list on
the day it landed the IO, exactly as Global Constraint 7 requires — the entry is present and only
its *citation* changed here (see the defect below). **Amendment 11 was likewise verified rather
than applied**: `scripts/check_boundaries.py` already carries `ALLOWED["hooks"] = {"events"}` and
`EXTERNAL["hooks"] = {"serde", "serde_json"}` from Task 1 (`6450192`, with `regex` and
`wait-timeout` refused by name in the row's own comment) and `ALLOWED["server"]` gaining `"hooks"`
from Task 10. No other row changed. The experiment result block is in
`docs/experiments/README.md`'s **Hooks + extension API** row, appended to §14's verbatim
replacement text; every measurement in it was run at closure against `9ebdbfa`.

**A defect in this plan's own text, recorded rather than quietly fixed in the write-up.** Task
14's measurement list restates interop (2b) as *"13 of 13 shipped plugin commands load, 0 of 13
fire"* **for the hookify fixture**. That conflates two different counts.
`claude-code/plugins/hookify/hooks/hooks.json` carries **four** `type:"command"` strings, not
thirteen; **13 of 13** is the corpus-wide figure across claude-code's five shipped plugin hook
files (`explanatory-output-style` 1, `hookify` 4, `learning-output-style` 1, `ralph-wiggum` 1,
`security-guidance` 6), and hooks.md §0.1(2b) and §14 both state it correctly. The write-up
records the real per-fixture numbers — **4 parsed, 0 registered, 5 notices** after the fix pass —
beside the corpus-wide 13/13 and the 0-of-13 metacharacter count, rather than repeating this
plan's conflation.

**Also corrected at closure:** `HookRunner` — cited by this plan's Task 4, by hooks.md §1.3, §6.2
and §9, and by CLAUDE.md's entry 4 — **is a type that was never built**. `crates/hooks` ships
`runner::run` and `runner::spawn_detached` as free functions plus the `DetachedReaper` struct,
composed by `server`'s `ServerToolHooks`. Every citation now names the real symbols.

**Gate:** `python3 scripts/check_boundaries.py`. This task changed documentation only; no code
file was touched, and no `cargo` command was run beyond the read-only
`cargo tree -p hephaestus-hooks -e normal` the measurement list names.

