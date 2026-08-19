# Implementation Plan — `hephaestus-core`

Executable by implementer subagents working test-first. Ten tasks in dependency order; each is
self-contained given the Global Constraints plus that task's own text.

Spec: [docs/design/core-crate.md](../design/core-crate.md). Upstream (all merged):
[events](../design/events-crate.md), [providers](../design/providers-crate.md),
[tools](../design/tools-crate.md), [sandbox](../design/sandbox-crate.md),
[server](../design/server-crate.md). Parent decisions: [docs/design.md](../design.md). Hard
rules: [AGENTS.md](../../AGENTS.md).

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**

### Inherited invariants — preconditions, not suggestions

1. **`core` never calls `server`.** The dependency runs `server → core`. Everything from above
   arrives as a trait `core` defines and `server` implements (spec §3.1).
2. **Every append goes through `EventSink`,** which returns `SinkError`, not `AppendError`.
   `core` holds no `EventLog`, opens no database, and mints no `Seq`. `SinkError::Invariant`
   means `core` built an illegal event — a bug, never retryable. `SinkError::Storage` is
   terminal and **must not be logged or retried**: core cannot append anything at that point.
3. **Model-visible ⟺ logged.** The only `ModelContext` `core` ever sees comes from
   `EventSink::context()`. Never cache a context across appends.
4. **Cache-prefix stability.** Exactly one `Preamble` per session, authored at session start.
   Nothing rewrites history; the only `Shadow` `core` appends is the eviction `Supersede` of
   Task 5.
5. **The `Enforcement` label is never dropped.** `ConfinedCommand::into_parts()` hands back
   `(argv, enforcement)` together precisely so it cannot be. Record it; never discard it, and
   never try to construct `Enforcement::Full`/`Partial` — variant-level `#[non_exhaustive]`
   makes that a compile error, and that is deliberate.
6. **Paired results are mandatory.** Every call an `AssistantMessage` declares gets exactly one
   `ToolResult` at its declared slot — ran, skipped, denied, or truncated. A batch that ends
   otherwise is a defect, not a degraded case.

### Concurrency

7. **No async runtime. No `tokio`, no `async-std`, no `futures`.** `providers` is blocking
   (`ureq`), `tools` is blocking, and the workspace has zero async today (spec §2).
8. **Overlapped execution uses `std::thread::scope`**, one thread per in-flight call, bounded
   by the batch. No thread pool — a pool needs a size constant and no incident sizes one.

### Dependencies

9. `core` depends on `hephaestus-{events,providers,tools,sandbox}` — already in its manifest —
   **plus `tree-sitter` and `tree-sitter-bash`**, added in Task 4 with the `EXTERNAL` map in
   `scripts/check_boundaries.py` edited in the same change. Nothing else. No `regex` for bash
   parsing: design.md 3.5 exists because string matching is "a graveyard of bypasses".
10. `core` does **not** depend on `hephaestus-protocol`. `EventDraft` lives there; `EventSink`
    takes `(Timestamp, EventBody)` so the dependency is unnecessary — `server` converts.

### The constants rule

11. **Every numeric constant carries a provenance comment** naming either a measured local
    observation or a specific peer harness's documented default with a file reference
    (spec §8.2). A constant with neither is a defect, and "it seemed reasonable" is not
    provenance. All of them live in one module (Task 2) so the rule is auditable by reading
    one file.

### Engineering conventions

12. **Test-first.** Write the failing test, watch it fail, then implement. Tests inline as
    `#[cfg(test)] mod tests` except where a task says otherwise.
13. **Crate lints:** `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`.
14. **Determinism:** no `HashMap`/`HashSet` where iteration order reaches an event or a
    rendered string. Timestamps arrive from an injected `Clock`, never `SystemTime::now()`
    inside logic.
15. **Rust edition 2024**, `cargo fmt` default style.
16. **Every task ends green on:**
    ```bash
    cargo test -p hephaestus-core        # and -p hephaestus-tools where touched
    cargo test --workspace
    python3 scripts/check_boundaries.py
    ```
17. **Do not implement outside the task's listed files.** If a task needs a type from a later
    task, that is a plan defect — report it rather than inventing the type.
18. **Every tool execution passes the policy gate exactly once.** No call reaches
    `tool.execute` without a `policy.decide` that returned `Allow` (directly, or via an `Ask`
    the `Approver` approved). A `Deny` never executes and always produces a paired
    `Synthetic{Denied}`. This is design.md 2.5's choke point; a path around it is a defect
    even if confined by the sandbox.

---

## Task 1: The eviction seam — carrying structure through `tools`

**Files:** `crates/tools/src/tool.rs`, `crates/tools/src/tools/grep.rs`,
`crates/tools/src/tools/read.rs`, `docs/design/tools-crate.md`.

**Touches `tools`, not `core`** — a prerequisite, the same shape as cli's Task 1 and events'
Tasks 7–10.

### Goal

`grep::evicted_body` currently recovers per-file match counts by **parsing grep's own rendered
output**, a grammar that is ambiguous once a path contains a `:<digits>:` run. Three review
rounds hardened it and left three documented residual families (R1, R3, and the base
`notes:1:draft.txt` case). The tools whole-branch review recorded two exits and addressed the
choice to `core`'s eviction-seam design; spec §7 rules **exit (a): carry the structure**.

### Change

```rust
/// What a tool produces. `body` is the full model-facing text, never truncated (design.md 3.4).
///
/// `eviction_hint` is whatever the tool needs to build a good preview WITHOUT re-deriving it
/// from `body`. Its schema is PRIVATE to the tool that writes it: the same tool is the only
/// reader, so there is no shared grammar to become ambiguous, and `serde_json::Value` encodes
/// any path byte-exactly. `None` for tools whose preview is head/tail.
#[derive(Clone, PartialEq, Debug)]
pub struct ToolOutput {
    pub body: String,
    pub eviction_hint: Option<serde_json::Value>,
}

impl ToolOutput {
    /// The common case: a body with no hint.
    pub fn plain(body: impl Into<String>) -> Self;
}

pub trait Tool: Send + Sync {
    // …unchanged methods…

    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolFailure>;

    fn evicted_body(
        &self,
        _args: &serde_json::Value,
        full: &str,
        hint: Option<&serde_json::Value>,
        evicted: &Eviction,
        budget: PreviewBudget,
    ) -> String {
        crate::preview::head_tail(full, evicted, budget)
    }
}

/// `Ok(output)` keeps only `output.body`; the hint is `core`'s, not the model's.
pub fn outcome(result: Result<ToolOutput, ToolFailure>) -> ToolOutcome;
```

`grep::execute` serializes its `Vec<FileHit>` (as `[{"path": …, "matches": N}, …]`) into the
hint; `grep::evicted_body` deserializes it and **deletes the two-pass text classifier entirely**
along with R1/R3/colon-path. `read`'s override takes the new parameter and ignores it. The
other four tools change only their `Ok(...)` construction, via `ToolOutput::plain`.

Amend `docs/design/tools-crate.md`: §7's step 1 and step 6 for the new signatures, and §12 Q5
to record that exit (a) was taken and why (spec §7 has the reasoning — do not re-argue it,
cite it).

### Tests

1. `tool_output_plain_has_no_hint` — `ToolOutput::plain("x").eviction_hint.is_none()`.
2. `grep_hint_round_trips_pathological_paths` — a repo containing `notes:1:draft.txt` and a
   file named `other-3-x`: assert the hint carries **exact** per-file counts for both. Then
   assert `evicted_body` renders those counts. **These are R1/R3/the base case; the old parser
   got them wrong, so this test is the ruling's proof.**
3. `grep_evicted_body_does_not_parse_body` — grep's `evicted_body` must produce identical
   output when `full` is replaced with `"garbage"` and the hint is unchanged. If it still reads
   `full`, this fails — the strongest available assertion that the parse is gone.
4. `grep_evicted_body_without_a_hint_degrades` — `hint: None` (a log replayed from before this
   change) falls back to head/tail rather than panicking.
5. `every_tool_returns_tool_output` — the catalog compiles and all six execute paths type-check
   (a build-level assertion; keep one smoke test per tool).
6. `outcome_discards_the_hint` — `outcome(Ok(ToolOutput { body, hint: Some(..) }))` produces
   `ToolOutcome::Ok` whose content is exactly `body`. The hint must never reach the model.

### Acceptance criteria

- `grep.rs` contains no function that parses `path:line:text` for eviction; the residual-family
  comments are deleted with the code they described.
- The tools snapshot (`catalog.snapshot.txt`) is **byte-identical** — this change touches no
  advertised schema, and a changed snapshot means the model-visible prefix moved.
- `cargo test -p hephaestus-tools` green; `cargo test --workspace` green;
  `python3 scripts/check_boundaries.py` green.

---

## Task 2: Crate skeleton — `EventSink`, session state, and the constants

**Files:** `crates/core/src/lib.rs`, `crates/core/src/sink.rs`, `crates/core/src/config.rs`.

**Depends on:** nothing (Task 1 is independent).

### Goal

The seams and the numbers. Everything later builds on these, and the constants module is where
Global Constraint 11 is enforced by being readable in one place.

### `sink.rs`

```rust
/// The only way `core` writes. `server` implements this over `SessionStore`, which is what
/// puts every turn event through the same transaction and subscriber fan-out as a client's
/// `log/append` (server spec §6.2).
pub trait EventSink {
    fn append(&mut self, at: Timestamp, body: EventBody) -> Result<Seq, SinkError>;
    fn append_batch(&mut self, drafts: &[(Timestamp, EventBody)]) -> Result<Vec<Seq>, SinkError>;
    /// Re-projected from the durable log, never cached by `core`.
    fn context(&self) -> Result<ModelContext, SinkError>;
}

/// Test double: an in-memory `EventLog` behind the same trait. Lives in `src/`, not `tests/`,
/// because every later task's tests need it.
pub struct MemorySink { /* private: EventLog */ }

impl MemorySink {
    pub fn new(session: SessionId) -> Self;
    pub fn log(&self) -> &EventLog;
}

impl EventSink for MemorySink { /* … */ }

/// Injected so every timestamp in a test is chosen, not observed.
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}
pub struct SystemClock;
pub struct FixedClock { /* private */ }
impl FixedClock {
    pub fn new(start_ms: u64) -> Self;
    pub fn advance(&self, ms: u64);
}
```

### `config.rs` — every constant, with provenance

```rust
/// Model-request attempts per step before the recovery ladder gives up.
///
/// PROVENANCE: pi's agent-level retry default (`AgentSession._prepareRetry`, 3 retries). dsh
/// chose 2, opencode 5; this is the middle of three independent choices. No local incident
/// exists yet — this project has shipped nothing — so a peer default with a file reference is
/// the honest substitute, per AGENTS.md's rule read in spec §8.2.
pub const MAX_ATTEMPTS_PER_STEP: u32 = 3;

/// PROVENANCE: pi and opencode both chose a 2s base with exponential backoff.
pub const RETRY_BASE_DELAY: Duration = Duration::from_secs(2);

/// PROVENANCE: opencode's cap for header-less backoff (`session/retry.ts`).
pub const RETRY_MAX_DELAY: Duration = Duration::from_secs(30);

/// Wall-clock budget for one child process.
///
/// PROVENANCE: MEASURED LOCALLY. The tools lane found that a backgrounded `cmd &` consumes the
/// FULL budget before reporting `Exited{0}` (203ms observed against a 200ms budget) because
/// there are no process groups — so this constant directly sizes that worst case, not a
/// typical workload. See core spec §13 Q3: a slow-but-legitimate `cargo test` reaching 120s is
/// indistinguishable from a hung daemon, which is a known cost of this shape.
pub const EXEC_TIMEOUT: Duration = Duration::from_secs(120);

/// Steps in one turn before the loop stops.
///
/// PROVENANCE: NONE. This is an invented bound to stop an infinite tool loop, and it is
/// flagged as such rather than dressed up (spec §13 Q6). The principled replacement is a loop
/// DETECTOR — dsh's repeated-identical-action intervention, openclaw's `ToolLoopIntervention` —
/// not a larger ceiling.
pub const MAX_STEPS_PER_TURN: u32 = 50;

/// Body size above which a tool result is evicted (spec §7).
///
/// PROVENANCE: opencode's `Truncate.Service` default (50 KB) and dsh's `maxInlineBytes`
/// (50000) independently chose the same figure.
pub const EVICTION_THRESHOLD_BYTES: usize = 50_000;

/// PROVENANCE: opencode's tool-output default (2000 lines); head/tail split follows dsh's
/// compaction pruner (head 4096 / tail 1024 chars, i.e. ~4:1).
pub const PREVIEW_BUDGET: PreviewBudget =
    PreviewBudget { head_lines: 40, tail_lines: 10, max_bytes: 4_000 };

/// Session configuration `server` supplies.
pub struct SessionConfig {
    pub cwd: PathBuf,
    pub params: RequestParams,
    pub eviction_dir: PathBuf,
    pub drain_mode: DrainMode,
}
```

### Tests

1. `memory_sink_appends_and_projects` — append a preamble and a user message; `context()`
   reflects both.
2. `memory_sink_surfaces_append_errors` — a second `Preamble` returns
   `SinkError::Invariant(AppendError::PreambleAlreadyPresent)` through the trait.
3. `append_batch_is_all_or_nothing` — a batch whose third draft is invalid leaves the log
   unchanged and returns `Err`.
4. `fixed_clock_is_deterministic` — two reads without `advance` return the same `Timestamp`.
5. `every_constant_has_a_provenance_comment` — read `config.rs`'s own source via
   `include_str!("config.rs")` and assert every `pub const` is preceded by a comment containing
   `PROVENANCE:`. **A constant added without provenance fails the build's tests**, which is the
   only way Global Constraint 11 is enforceable rather than aspirational.

### Acceptance criteria

- `core` has no `SystemTime::now()` outside `SystemClock`.
- Test 5 present and passing; `MAX_STEPS_PER_TURN`'s comment says `PROVENANCE: NONE` honestly
  rather than inventing one.
- `cargo test -p hephaestus-core` green; boundaries green.

---

## Task 3: System prompt and the `Preamble`

**Files:** `crates/core/src/prompt.rs`, `crates/core/src/session.rs`.

**Depends on:** Task 2.

### Goal

design.md 2.7's frozen prefix, authored exactly once per session.

### API

```rust
/// Layers, in order: harness identity → project instructions → tool section.
/// Assembled once, at session start. There is deliberately no way to rebuild it mid-session:
/// that is what "frozen" means, and the append checks enforce it (one `Preamble` per log).
pub fn assemble_system_prompt(
    identity: &str,
    project_instructions: Option<&str>,
    tools: &[Box<dyn Tool>],
) -> SystemPrompt;

/// `AGENTS.md`, then `CLAUDE.md` as fallback (design.md 3.8). Read ONCE, at session start —
/// spec §13 Q5 records the deliberate omission of mid-session re-injection.
pub fn read_project_instructions(fs: &dyn FsOperations, cwd: &Path) -> Option<String>;

/// The minimal identity layer. Includes the `cmd &` guidance the tools lane asked for:
/// a backgrounded command consumes the entire `EXEC_TIMEOUT` before reporting success.
pub const HARNESS_IDENTITY: &str;

/// Appends the session's one `Preamble`. Fails loudly if called twice — the append check
/// catches it, and this function must not paper over that.
pub fn author_preamble(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    prompt: SystemPrompt,
    tools: &[Box<dyn Tool>],
) -> Result<Seq, SinkError>;
```

### Tests

1. `prompt_layers_in_order` — identity, then instructions, then `# Tools`; assert the order by
   byte offset, not by `contains`.
2. `no_project_instructions_omits_the_layer` — `None` produces a prompt with no empty section
   and no stray blank lines.
3. `agents_md_wins_over_claude_md` — both present → `AGENTS.md` content; only `CLAUDE.md` →
   its content; neither → `None`.
4. `identity_carries_the_background_command_guidance` — assert `HARNESS_IDENTITY` mentions
   that backgrounding with `&` consumes the full timeout. This is carry-forward 9 and the only
   fix available short of process groups.
5. `preamble_is_authored_once` — a second `author_preamble` returns
   `SinkError::Invariant(AppendError::PreambleAlreadyPresent)`, and the log still holds exactly one.
6. `preamble_carries_the_catalog` — the appended `Preamble.tools` equals
   `tools::snapshots(&catalog())`.
7. `prompt_is_byte_stable` — assembling twice from identical inputs produces identical bytes.
   Cache-prefix stability starts here; a prompt that varies run to run breaks every request.

### Acceptance criteria

- No function rebuilds or mutates a `SystemPrompt` after `author_preamble`.
- `cargo test -p hephaestus-core` green; boundaries green.

---

## Task 4: The `ToolOrchestrator` — policy, parsed bash, sandbox

**Files:** `crates/core/src/policy.rs`, `crates/core/src/bash.rs`,
`crates/core/src/sandboxed.rs`, `crates/core/Cargo.toml`,
`scripts/check_boundaries.py`.

**Depends on:** Task 2.

### Goal

design.md 2.5's single choke point and 3.5's parsed-bash allowlist. **Add `tree-sitter` and
`tree-sitter-bash`** to `core`'s manifest and to the `EXTERNAL` map in the same change.

### API

**AMENDED (Task 4 review C1–C3/I1, landed as Task 4.5): `programs_invoked`'s name-only
signature is replaced by `commands_invoked`, which carries the structural facts a name set
discards.** See docs/design/core-crate.md §6.2 for the full ruling; the API block below is the
amended, current signature — `programs_invoked` no longer exists.

```rust
/// Swappable per design.md 2.5. v1 ships `AllowlistPolicy`; the deferred experiments
/// (blast-radius classifier, reviewer model) are alternative impls, not forks of the loop.
pub trait Policy: Send + Sync {
    fn decide(&self, call: &ToolCallRef, cwd: &Path) -> PolicyDecision;
}

#[derive(Clone, PartialEq, Debug)]
pub enum PolicyDecision {
    Allow,
    Ask { summary: String },
    Deny { reason: String },
}

pub struct AllowlistPolicy { /* private */ }
impl AllowlistPolicy {
    /// The v1 allowlist: read-mostly programs, plus a git/cargo subcommand rule. Small on
    /// purpose — it is the baseline the permission experiments will be measured against, not a
    /// claim to completeness. Drops `rg` (I1: `--pre` executes an arbitrary preprocessor) and
    /// `env` (C1: an arbitrary executor, not a program with a bounded effect) versus the
    /// pre-amendment allowlist.
    pub fn v1() -> Self;
}

#[derive(Clone, PartialEq, Debug)]
pub struct Command {
    /// `None` when the name is not a clean literal (an expansion, a substitution, a
    /// concatenation) — the same resolution discipline already applied to names in the original
    /// `programs_invoked`, now load-bearing for the `Allow` decision itself.
    pub name: Option<String>,
    /// Every argument, resolved with that same discipline. A non-literal argument forces
    /// `opaque` on the whole command.
    pub args: Vec<String>,
    /// A `NAME=value` assignment prefix in this command's own parse-tree node (C2:
    /// `PATH=. cat x` rebinds what `cat` means before it runs).
    pub has_assignment_prefix: bool,
    /// A write redirection (`>`, `>>`, `&>`, `&>>`, `>|`, or `>&FILE`) reachable from this
    /// command (C3: `echo pwned > src/main.rs` mutates the workspace through an allowlisted
    /// program; round-2 review: `echo pwned >& src/main.rs` does too — `>&` is a write whenever
    /// its operand is not a digit sequence). Never set by `<`, `<&`, `<<<`, or `>&` with a
    /// numeric fd operand (`2>&1`) or no operand (`>&-`).
    pub has_write_redirection: bool,
    /// The name, an argument, or anything else about this command failed to resolve as a clean
    /// literal. An opaque command can never be `Allow`.
    pub opaque: bool,
}

/// Every command a bash command line invokes, from the PARSE TREE, never the raw string
/// (design.md 3.5: "claude-code's changelog is a graveyard of string-matching bypasses").
/// `git status && rm -rf /` yields two commands, not one opaque string. Supersedes
/// `programs_invoked` (Task 4 review C1–C3/I1).
///
/// `None` when the command does not parse. An unparseable command is `Ask`, never `Allow` —
/// it is precisely the case a string matcher would have been fooled by.
pub fn commands_invoked(command: &str) -> Option<Vec<Command>>;

/// Wraps `LocalExecOperations` with confinement. The ONLY place a tool's child acquires a
/// sandbox, which is what makes "one choke point" true of processes and not merely of policy.
pub struct SandboxedExec { /* private: inner, policy */ }

impl SandboxedExec {
    /// Workspace cwd + TMPDIR at minimum — build tools write to TMPDIR constantly, and denying
    /// it turns `cargo test` into a confusing failure rather than a policy decision.
    pub fn new(cwd: &Path) -> Result<Self, PolicyError>;
    /// The label from the most recent `confine()`, for `ToolCallDispatched` and
    /// `ErrorSource::Sandbox`.
    pub fn last_enforcement(&self) -> Option<Enforcement>;
}

impl ExecOperations for SandboxedExec { /* … */ }

/// A `sandbox-exec` runner failure, distinguished from a policy denial.
///
/// The sandbox lane recorded that `RUNNER_ERROR_PREFIX` + exit 65 MISSES the exit-64 usage
/// signature, so this accepts either 64 or 65 with the prefix. Spec §13 Q4 records that this
/// widening is a guess at a shape nobody has enumerated.
pub fn is_runner_failure(status: ExecStatus, stderr: &str) -> bool;
```

### Tests

In `bash.rs`:
1. `chained_commands_yield_every_program` — `git status && rm -rf /` → `{"git", "rm"}`;
   `a; b | c` → `{"a","b","c"}`; a subshell and a `$(…)` substitution each contribute theirs.
2. `string_matching_bypasses_do_not_survive_the_parser` — the adversarial set:
   `g\it status`, `git${IFS}status`, `"rm" -rf /`, `echo hi; rm -rf /`. Assert the extracted
   program set, and specifically that `rm` is found where a naive `starts_with("git")` check
   would have allowed the line. **This test is why 3.5 exists.**
3. `unparseable_command_is_none` — an unbalanced quote returns `None`.

In `policy.rs`:
4. `allowlisted_program_is_allowed` / `unlisted_program_asks`.
5. `mixed_command_takes_the_strictest_decision` — `git status && rm -rf /` is `Ask` (or
   `Deny`), never `Allow`: one unlisted program in a chain governs the whole line.
6. `unparseable_command_asks` — never `Allow`.
7. `non_bash_tools_are_allowed` — `read`/`grep`/`glob` do not consult the bash grammar.

**AMENDED (Task 4 review C1–C3/I1, landed as Task 4.5): 6 additional regression tests,
mandated by the architect ruling.** Each demonstrated `Allow` against the pre-amendment,
name-only policy (RED) and must `Ask` against the structural one (GREEN):

8. `env_is_not_an_allowlisted_executor` — `env rm -rf /` → `Ask` (C1: `env` dropped from v1;
   even if it were present, an arbitrary executor cannot be allowlisted by name).
9. `assignment_prefix_forces_ask` — `PATH=. cat x` and `FOO=bar cat x` → `Ask` (C2: a leading
   assignment forces `Ask` regardless of which allowlisted name follows it).
10. `write_redirection_forces_ask` — `echo pwned > src/main.rs` → `Ask` (C3); AND a
    redirection-free allowlisted line stays `Allow`; AND a read/dup redirection
    (`echo x 2>&1`, `cmd < in`) does **not** force `Ask` on that basis alone.
11. `allowlisted_program_with_exec_flag_asks` — `rg --pre /tmp/evil.sh foo` → `Ask` (I1: `rg`
    is dropped from v1, so this asks on that basis; the test's point is that the line never
    reaches `Allow`).
12. `global_flag_before_subcommand_asks` — `git -c core.sshCommand=x status` → `Ask`: a flag
    preceding the subcommand is not a bare `status` invocation, and the subcommand rule must
    not be foolable by a global flag injected ahead of it.
13. `bare_subcommand_is_allowed` — `git status`, `cargo test` → `Allow`: the subcommand rule's
    positive case, proving the git/cargo exclusion from the original v1 allowlist is resolved
    soundly rather than left as a permanent scope gap.

Also re-verify C1/C2/C3 end-to-end: asserting `decide() == Ask` for all three is sufficient
(the sandbox already confines what executes; the point of this amendment is that none of the
three reaches `Allow` any longer).

**AMENDED AGAIN (round 2 of the adversarial review, 2026-08-18): 4 more regression tests, and 3
programs dropped from `v1()`'s `allowed` set.** Round 2 reviewed the Task 4.5 fix by EXECUTING
`decide()` (and, independently, real `bash`) rather than reading the code, and found two more
holes in the same C1/C3 classes the fix was mandated to close:

14. `dup_operator_with_a_file_operand_forces_ask` — `echo pwned >& src/main.rs`, `echo pwned
    >&f`, `cat a >&out`, `echo x 1>& out` → `Ask` (C3 reopened: `>&` with a non-numeric operand
    is a documented bash synonym for `>FILE 2>&1`, a truncating write, which the round-1 fix
    missed by keying only on the operator token). The reviewer proved this by execution:
    `echo pwned >& src/main.rs` against a real `bash` truncated a real `src/main.rs` to
    `"pwned"` while `decide()` returned `Allow`.
15. `dup_operator_with_an_fd_operand_stays_allowed` — `echo x >&2`, `echo x >& 3`, `echo x >&-`
    stay `Allow`: the fix must key on the `destination` field's `number`-vs-not distinction, not
    turn every `>&` into a blanket `Ask`.
16. `state_mutating_allowlist_candidates_are_not_allowlisted` — `hostname evil`, `date -s
    2020-01-01`, `date --set=2020-01-01`, `file -C -m magic.mgc` → `Ask` (C1 class: an
    allowlisted program's own bare positional or flag mutates state, with zero redirection
    needed — `hostname`, `date`, and `file` are dropped from `v1()`'s `allowed` set).

`v1()`'s `allowed` set shrinks from 17 to 14: `ls`, `cat`, `pwd`, `echo`, `true`, `false`,
`head`, `tail`, `wc`, `diff`, `grep`, `whoami`, `uname`, `printenv`. Every remaining entry was
re-audited against "can this mutate state or execute code via ANY flag or bare positional, with
no redirection?" and found to have no such form.

In `sandboxed.rs`:
8. `exec_is_confined` — the argv actually run begins with `SANDBOX_EXEC` on macOS; on other
   platforms it is unchanged **and** `last_enforcement()` reports `Unenforced`.
9. `enforcement_is_recorded_not_dropped` — after a run, `last_enforcement()` is `Some`.
10. `policy_includes_cwd_and_tmpdir` — both appear among `writable_roots()`, canonicalized
    (on macOS assert `/private/tmp`, not `/tmp` — the canonicalization is the point).
11. `runner_failure_detects_both_exit_codes` — exit 64 and exit 65 with `RUNNER_ERROR_PREFIX`
    both return true; exit 1 with the prefix absent returns false; **exit 65 without the
    prefix returns false** (a program may legitimately exit 65).

### Acceptance criteria

- `tree-sitter`/`tree-sitter-bash` in `core`'s manifest **and** the `EXTERNAL` map, same change.
- No `regex` and no `str::contains` anywhere in the bash decision path.
- `SandboxedExec` never exposes its inner `LocalExecOperations`.
- `cargo test -p hephaestus-core` green; boundaries green.

---

## Task 5: The eviction sequence

**Files:** `crates/core/src/eviction.rs`.

**Depends on:** Tasks 1, 2.

### Goal

Run tools spec §7's seven steps, verbatim. They are reproduced here so an implementer need not
open that spec:

| # | `core` does | Using |
|---|---|---|
| 1 | `let outcome = tools::outcome(tool.execute(&ctx, args.clone()));` | tools §2 |
| 2 | append `Surface ToolResult { call, step, slot, outcome }` → node key `K` | events §3.1 |
| 3 | measure the body (`Ok`'s joined text, or `Failed`'s `message`); if under threshold, stop | `EVICTION_THRESHOLD_BYTES` |
| 4 | write the full body to the eviction directory → `path`, `bytes` | `SessionConfig::eviction_dir` |
| 5 | count tokens → `tokens` | Task 5's estimator |
| 6 | `let body = tool.evicted_body(&args, &full, hint, &Eviction { path, bytes, tokens }, budget);` | tools §2 |
| 7 | append `Surface Shadow { op: Supersede { target: K }, replacement: ToolResult { content: vec![ContentBlock::text(body)] }, cause: OversizedOutput { path, bytes, tokens } }` | events §9.4 |

```rust
pub fn record_result(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    fs: &dyn FsOperations,
    cfg: &SessionConfig,
    tool: &dyn Tool,
    call: &ToolCallRef,
    step: StepId,
    result: Result<ToolOutput, ToolFailure>,
) -> Result<Seq, SinkError>;

/// Rough token estimate. There is no tokenizer in the workspace and adding one for a preview
/// notice would be the largest dependency here; bytes/4 is the standard approximation and the
/// number is advisory (it appears in a human-readable notice, never in a budget decision).
pub fn estimate_tokens(body: &str) -> u64;
```

`record_result`'s doc (design §7's amendment): step 4's write is non-fatal. An `io::Error` from
steps 4–6 (the side-car eviction-file write) is caught, steps 5–7 are skipped — no `Shadow` is
appended — and the degradation is logged as `RecoveryApplied { recovery: FallBack, detail }`,
`detail` naming the eviction directory and the `io::Error`; the turn continues, returning the
step-2 `Seq`. Only steps 2 and 7 — the event-store appends — may still produce `SinkError`.

### Tests

1. `small_result_is_not_evicted` — one append, no `Shadow`.
2. `oversized_result_is_superseded` — two appends; the second is a `Shadow` with
   `Supersede { target }` pointing at the first, and `cause: OversizedOutput`.
3. `full_body_is_in_the_log_before_eviction` — the `ToolResult` at step 2 carries the **entire**
   body. 3.4 requires the full output in the log; eviction is a projection concern.
4. `evicted_failure_still_reads_as_an_error` — an oversized `Failed` outcome: the projected
   node has `is_error == true`. The replacement carries no error flag, so this proves the
   projection inherits it — the mainline case, since a failing build is the likeliest source of
   oversized output.
5. `evicted_result_keeps_its_call_id` — the projected node's `call` matches, though the
   replacement carries no call id.
6. `double_eviction_is_an_append_error` — a second `Supersede` on the same key returns
   `AlreadySuperseded`, so `core` need not track what it has already evicted.
7. `eviction_writes_the_file` — the path in the notice exists and holds the full body.
8. `grep_uses_its_hint` — an oversized grep result whose hint is present renders per-file
   counts, not head/tail. This is Task 1's payoff observed from `core`.
9. `eviction_file_failure_degrades_not_aborts` — a `FailingFs` that errors on
   `write_file_atomic` (or `create_dir_all`). Assert `record_result` returns **`Ok`**, not
   `Err`; the log holds the full `ToolResult` from step 2 (assert the whole body is present);
   **no `Shadow`/`Supersede` was appended**; exactly one `RecoveryApplied { FallBack, detail }`
   whose `detail` names the eviction directory and the io error; `validate(sink.log())` is
   `Ok(())`; and the projected node at the result's key carries the **full body inline** with
   `shadowed() == false`.

### Acceptance criteria

- Step 2 precedes the size check in the code, not just in the comment.
- `cargo test -p hephaestus-core` green; boundaries green.

---

## Task 6: The step — stream, overlap, and instrumentation

**Files:** `crates/core/src/step.rs`, `crates/core/src/dispatch.rs`.

**Depends on:** Tasks 2, 4, 5.

### Goal

One model request end to end: shape, stream, overlap tool starts, land the
`AssistantMessage`, flush buffered dispatches, run the batch, instrument the cache.

### The ordering rule this task exists to honor

design.md 2.3 wants tools started as they parse; events causal rule 4 requires
`ToolCallDispatched` to **follow** the `AssistantMessage`. Both hold because execution start
and log append are separate acts:

| Moment | Action |
|---|---|
| `ToolCallParsed` | start the tool **if side-effect-free** (below); buffer a pending `ToolCallDispatched` |
| `Finished` | append `AssistantMessage` built from the `ToolCallParsed` calls and nothing else |
| immediately after | flush buffered `ToolCallDispatched`, slot order; start the deferred (mutating) tools |
| `ToolBatchInvalidated` | cancel started tools; discard the buffer; Task 7 owns the rest |

```rust
/// Side-effect-free tools may start before their `AssistantMessage` lands. Mutating ones may
/// not: if the stream then ends at a length stop, `ToolBatchInvalidated` voids the batch, and a
/// speculatively-started `write` would have mutated the workspace while the log says the call
/// was never dispatched — a real side effect AND a false transcript.
///
/// Spec §13 Q2 records the case for moving this to a `Tool::side_effect_free()` declaration.
pub fn speculation_safe(tool_name: &str) -> bool;   // read, grep, glob

pub struct StepOutcome {
    pub stop_reason: StopReason,
    pub calls: Vec<ToolCallRef>,
    pub usage: Option<Usage>,
}

pub fn run_step(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    provider: &dyn Provider,
    witness: &mut Option<PrefixWitness>,
    after_transport_retry: bool,
    step: StepId,
    cfg: &SessionConfig,
) -> Result<StepOutcome, StepError>;
```

Instrumentation, in the same function because it is per-request:

- `RequestStarted { prefix_digest, params_digest }` from `shaped.witness`.
- `ShapingDiagnostics::detail()` non-`None` → `RecoveryApplied { FallBack, detail }`
  (carry-forward 2). `FallBack` because the request went out reduced rather than failing.
- One `StreamDelta` per `ProviderEvent::Delta`, durable, never dropped.
- `attribute_cache_break(previous, &shaped.witness, observed, after_transport_retry)` →
  `Metric { CachePrefix { … } }`. `after_transport_retry` is **`core`'s fact** — the wire
  cannot know it.
- `Finished { usage: Some(u) }` → `Metric { Tokens { … } }`. **`usage: None` emits nothing**,
  because a zeroed token count is indistinguishable from a free request in later analysis.
- `Latency { TimeToFirstToken }` and `{ Request }`.

### Tests (a scripted `Provider` returning canned `ProviderEvent`s)

1. `assistant_message_is_built_from_tool_call_parsed_only` — a stream with `BlockStarted
   { ToolUse }` and `ToolCallParsed` produces `calls` from the latter alone.
2. `dispatch_events_follow_the_assistant_message` — assert every `ToolCallDispatched`'s `Seq`
   is greater than the `AssistantMessage`'s. This is events causal rule 4, and the whole reason
   dispatch is buffered.
3. `dispatch_events_are_in_slot_order` — the flush order is 0, 1, 2 regardless of parse order.
4. `read_starts_before_the_message_lands` — instrument the scripted tool to record when it was
   called; assert it started before `Finished` was consumed. This is design.md 2.3 observed.
5. `write_does_not_start_before_the_message_lands` — the converse, and the reason §5.1's rule
   exists. Assert the mutating tool's start timestamp is after the `AssistantMessage` append.
6. `deltas_are_all_appended` — 13 `Delta` events → 13 `StreamDelta`s, and the
   `AssistantMessage.source_deltas` names exactly those seqs.
7. `first_request_reports_first_request` — `break_reason == Some(FirstRequest)` when the
   witness is `None`.
8. `unchanged_prefix_reports_no_break` — second request with an identical prefix and
   `observed.hit` → `break_reason == None`.
9. `after_transport_retry_is_attributed` — a retried request with an otherwise-identical
   prefix reports `TransportRetry`, proving `core` passes its own fact through.
10. `no_usage_emits_no_token_metric` — `Finished { usage: None }` appends zero `Tokens`
    samples. Not zeros — **nothing**.
11. `shaping_diagnostics_become_recovery_applied` — a context with an unsigned thinking block
    produces one `RecoveryApplied { FallBack, detail }` naming the drop.

### Acceptance criteria

- `AssistantMessage.calls[i].slot == i` for every produced message (the append check enforces
  it; the test proves `core` builds it right).
- Tests 4 and 5 both present — they pin the two halves of the speculation rule.
- `cargo test -p hephaestus-core` green; boundaries green.

---

## Task 6.5: The orchestrator gate and the `Approver`

**Files:** `crates/core/src/dispatch.rs`, `crates/core/src/orchestrator.rs`,
`crates/core/src/approver.rs`, `crates/core/src/step.rs`.

**Depends on:** Tasks 4, 6.

### Goal — close the plan defect the Task 6 review found

Task 4 built `Policy::decide` and `SandboxedExec`, but nothing calls `decide` in the dispatch
path, and `run_step` runs the whole batch internally with no policy/approver parameter — so
spec §6's orchestrator (approve → sandbox → run) is never assembled and every declared call
runs unapproved (sandbox-confined, but the Ask flow bypassed). This task wires the gate. It is
security-critical and gets its own adversarial review, like Task 4.

### The gate

`run_step` gains two parameters (amended once, comprehensively, alongside Task 6's `tools`/
`tool_ctx`):

```rust
pub fn run_step(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    provider: &dyn Provider,
    tools: &[Box<dyn Tool>],
    tool_ctx: &ToolContext<'_>,
    policy: &dyn Policy,                // the gate
    approver: &mut dyn Approver,        // the Ask consult
    witness: &mut Option<PrefixWitness>,
    after_transport_retry: bool,
    step: StepId,
    cfg: &SessionConfig,
) -> Result<StepOutcome, StepError>;
```

Per call, before any child process:

```
policy.decide(call, cwd)
  Allow            → sandbox → run → ToolResult
  Ask{summary}     → ApprovalRequested → approver.request → ApprovalDecided
                       AllowOnce|AllowAlways → run
                       Deny        → ToolResult Synthetic{Denied}
                       TimedOut    → ToolResult Synthetic{ApprovalTimeout}
                       Cancelled   → ToolResult Synthetic{Aborted}
  Deny{reason}     → ToolResult Synthetic{Denied}   (no ApprovalRequested — nothing was asked)
```

**Speculation is gated (spec §5.1):** a `speculation_safe` tool starts on `ToolCallParsed`
**only if `policy.decide` returns `Allow`**; `Ask`/`Deny` defer it to the batch. `decide` is
pure, so a deferred call re-decided at batch time is harmless; a started call is marked and
never re-gated. On `ToolBatchInvalidated` no batch runs, so the gate is not consulted;
speculative Allow'd tools are cancelled by dropping the scope.

`AllowAlways` does **not** persist a rule in v1 — it runs this call, identically to `AllowOnce`.
Do not build a rule store; that is a deferred stateful-policy experiment.

### The Approver

```rust
pub trait Approver {
    fn request(&mut self, prompt: ApprovalPrompt) -> ApprovalDecision;
}
```

`core` defines and consults it and owns the `ApprovalRequested`/`ApprovalDecided` events and the
decision→outcome mapping. A `RecordingApprover` test double (canned decision, records prompts)
lives in `src/` for this and later tasks. Task 10 owns the server-side `impl Approver` that
pushes `approval/request` and blocks on `approval/respond`.

### Tests

1. `denied_bash_never_runs_and_pairs_synthetic` — a policy denying `bash` → the call never
   reaches `execute`, a `Synthetic{Denied}` `ToolResult` is paired at its slot, no
   `ApprovalRequested`.
2. `ask_approved_runs` — an `Ask` policy + a `RecordingApprover` returning `AllowOnce` →
   `ApprovalRequested` then `ApprovalDecided` then the tool runs.
3. `ask_denied_pairs_synthetic` — `Ask` + `Deny` decision → `Synthetic{Denied}`, both approval
   events present.
4. `speculative_read_is_gated` — a `Deny`-everything policy → the speculated `read` does **not**
   run and becomes `Synthetic{Denied}`. Proves the speculation gate.
5. `allow_all_policy_runs_the_batch` — v1's `Allow` tools (read/write/edit/grep/glob) still run
   under the real v1 policy; regression against over-gating.
6. **(folded from Task 6)** `write_does_not_start_before_the_message_lands` — strengthened:
   instrument the write tool to record its start timestamp, assert it is **after** the
   `AssistantMessage` append (an observation, not `!speculation_safe("write")`).
7. **(folded from Task 6)** `tool_batch_invalidated_lands_message_and_skips_batch` — on
   `ToolBatchInvalidated`, speculative tools are cancelled, the `AssistantMessage` lands with
   `stop_reason: MaxTokens` and its declared `calls`, the batch does **not** run, and
   `StepOutcome { stop_reason: MaxTokens, calls: <non-empty> }` is returned. That non-empty
   `calls` is the seam the turn loop reads to call Task 7's `void_batch` (empty calls +
   `MaxTokens` = `Completed`).

### Acceptance criteria

- `grep` `dispatch`/`step`: no `tool.execute` is reachable without a preceding `policy.decide`
  (Global Constraint 18).
- The v1 policy is `bash` → parsed allowlist; `read`/`grep`/`glob`/`write`/`edit` → `Allow`.
- `validate()` clean after every gated path (Deny, Ask-approved, Ask-denied, invalidated).
- `cargo test -p hephaestus-core` green; boundaries green.

---

## Task 7: Recovery — the ladder, the budgets, and the three anomalies

**Files:** `crates/core/src/recovery.rs`.

**Depends on:** Tasks 2, 6, 6.5.

### Goal

`ErrorClass → Recovery`, the retry ladder with its budgets, and the three provider anomalies
`core` is the only place that can absorb.

```rust
/// `core` is the ONLY crate that may decide this. `providers` deliberately has no
/// `From<ProviderError> for HarnessError` — `into_harness_error(recovery)` requires the
/// decision first, so an error cannot be logged before `core` has decided what it did.
pub fn recovery_for(class: ErrorClass, attempt: u32) -> Recovery;

/// Provider-supplied `retry_after_ms` ALWAYS wins over computed backoff: it is data, not a
/// tuned constant, and honoring it is why `providers` extracts it.
pub fn backoff(attempt: u32, retry_after_ms: Option<u64>) -> Duration;

/// A `Finished` that produced zero content blocks AND zero tool calls.
///
/// Providers spec §9.6 item 7: an empty/keepalive-only 200 surfaces as `Err(Transport)` on
/// Anthropic but `Ok(Finished { EndTurn, usage: None })` on OpenAI. `core` normalizes the
/// OpenAI shape into the same `Transport` classification Anthropic already reports, so the
/// retry ladder is written once and behaves identically across dialects. Spec §13 Q1 records
/// the case for a dedicated `ErrorClass::EmptyResponse` instead.
pub fn is_empty_response(content: &[ContentBlock], calls: &[ToolCallRef], stop: StopReason) -> bool;

/// Carry-forward 1. On `ToolBatchInvalidated { LengthStop }`: for EVERY declared call, append
/// `ToolCallSkipped { TruncatedBatch }` then `ToolResult { Synthetic { TruncatedBatch } }` at
/// its declared slot.
pub fn void_batch(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    step: StepId,
    calls: &[ToolCallRef],
) -> Result<Vec<Seq>, SinkError>;
```

The v1 ladder (spec §8.1): `RateLimit`/`Overloaded`/`Timeout`/`Transport` → `Retry` while
attempts remain, then `Rotate`, then `FallBack`, then `Abort`. `Auth` → `Rotate` then `Abort`,
never retried in place. `ContextOverflow` → **`Abort`**, because the recovery that belongs
there is compaction and compaction is deferred (§1); the message says so rather than silently
dropping history. `InvalidRequest`/`ProviderRefusal`/`Internal` → `Abort`.

### Tests

1. `transient_classes_climb_the_ladder` — table-driven over the four transient classes:
   attempt 1–3 `Retry`, then `Rotate`, then `FallBack`, then `Abort`.
2. `auth_never_retries_in_place` — `Auth` at attempt 1 is `Rotate`, never `Retry`.
3. `context_overflow_aborts_with_a_reason` — `Abort`, and the logged message names compaction's
   absence rather than being generic.
4. `retry_after_beats_backoff` — `retry_after_ms: Some(30_000)` wins over the computed 2 s,
   **and** over the 30 s cap (a provider asking for 60 s gets 60 s).
5. `backoff_is_exponential_and_capped` — 2 s, 4 s, 8 s… clamped at `RETRY_MAX_DELAY`.
6. `empty_response_is_detected_in_both_dialects` — the OpenAI shape
   (`Finished { EndTurn, usage: None }`, no content, no calls) and the Anthropic shape
   (`Err(Transport)`) both end in `Recovery::Retry` on the same budget. **The point is that the
   two dialects become indistinguishable to the ladder.**
7. `content_bearing_finish_is_not_empty` — one text block → not an empty response, so a model
   that legitimately says "done" is never retried.
8. `void_batch_pairs_every_call` — three declared calls → three `ToolCallSkipped` + three
   `ToolResult { Synthetic { TruncatedBatch } }` at slots 0, 1, 2; `validate()` returns `Ok`.
9. `void_batch_covers_complete_arguments_too` — a three-call batch where only the third was
   truncated still voids all three, and all three carry `TruncatedBatch`. That is why the
   variant names the batch and not the arguments (events §3.1).
10. `errors_are_logged_with_their_recovery` — every `ErrorOccurred`/`RequestFailed` carries the
    `Recovery` that was actually taken.

### Acceptance criteria

- No `ErrorClass` match has a `_` arm — a thirteenth class must be a compile error here.
- `cargo test -p hephaestus-core` green; boundaries green.

---

## Task 8: Steering

**Files:** `crates/core/src/steering.rs`.

**Depends on:** Tasks 2, 6, 6.5.

### Goal

design.md 2.4's two channels with paired synthetic results.

```rust
pub struct SteeringQueues { /* private: steer, follow_up */ }

impl SteeringQueues {
    pub fn new(drain: DrainMode) -> Self;
    /// Appends `SteeringEnqueued` — content is held DURABLY so a crash between enqueue and
    /// drain loses no operator input.
    pub fn enqueue(
        &mut self, sink: &mut dyn EventSink, clock: &dyn Clock,
        channel: SteerChannel, content: Vec<ContentBlock>,
    ) -> Result<SteerItemId, SinkError>;

    /// Drained at the next tool-batch boundary, into the next step's prelude.
    pub fn drain_steer(
        &mut self, sink: &mut dyn EventSink, clock: &dyn Clock, step: StepId,
    ) -> Result<Vec<Seq>, SinkError>;

    /// Drained only when the agent would otherwise stop; reopens the turn.
    pub fn drain_follow_up(&mut self, /* … */) -> Result<Vec<Seq>, SinkError>;

    pub fn has_pending_steer(&self) -> bool;
    pub fn has_pending_follow_up(&self) -> bool;
}

/// When a steer arrives mid-batch, every UNSTARTED call is skipped and gets a paired synthetic
/// result at its declared slot. Started calls run to completion.
///
/// This is openclaw's rule and events §9.2's worked example: the transcript stays structurally
/// paired, so the provider accepts it and the prefix cache survives. A batch aborted without
/// pairing poisons both.
pub fn skip_unstarted(
    sink: &mut dyn EventSink, clock: &dyn Clock, step: StepId, unstarted: &[ToolCallRef],
) -> Result<Vec<Seq>, SinkError>;
```

### Tests

1. `enqueue_is_durable` — the `SteeringEnqueued` event carries the full content, so a crash
   before drain loses nothing.
2. `steer_drains_into_the_next_prelude` — the resulting `UserMessage` has
   `origin: Steer` and key `(turn, k+1)/Prelude/0`.
3. `drained_items_are_linked` — `SteeringDrained { into }` points at the `UserMessage`'s `Seq`.
4. `one_at_a_time_drains_one` — two queued, `OneAtATime` → one `UserMessage`; the second
   survives for the next boundary.
5. `all_drains_everything` — `DrainMode::All` → both, in enqueue order, slots 0 and 1.
6. `follow_up_does_not_drain_at_a_batch_boundary` — only `drain_follow_up` moves it.
7. `unstarted_calls_are_skipped_and_paired` — a three-call batch where call 0 started: calls 1
   and 2 get `ToolCallSkipped { SteeredAway }` + `Synthetic { SteeredAway }` at their slots,
   call 0 runs, and `validate()` returns `Ok(())`.
8. `skipped_message_is_the_documented_one` — the synthetic message is
   `"Skipped due to a queued user message."`, matching events §9.2.
9. `started_calls_are_not_skipped` — the started call's real result lands; no synthetic result
   is appended for it (which would be a `DuplicateResult` anyway — assert the absence).

### Acceptance criteria

- Every skip path appends the `ToolCallSkipped` **and** the paired `ToolResult`; a test asserts
  `validate()` is clean after each.
- `cargo test -p hephaestus-core` green; boundaries green.

---

## Task 9: The turn loop

**Files:** `crates/core/src/turn.rs`.

**Depends on:** Tasks 3, 5, 6, 6.5, 7, 8.

### Goal

pi's two-level loop, assembled from the pieces.

```rust
pub struct Agent<'a> { /* private: sink, clock, providers, tools, policy, approver, cfg, … */ }

impl<'a> Agent<'a> {
    /// Runs one turn to completion, appending everything.
    ///
    /// INNER loop: while the last `stop_reason == ToolUse`, run another step.
    /// OUTER loop: when the agent would stop, drain `follow_up`; non-empty reopens the turn.
    pub fn run_turn(
        &mut self,
        turn: TurnId,
        trigger: TurnTrigger,
        content: Vec<ContentBlock>,
    ) -> Result<TurnEndReason, TurnError>;
}
```

`TurnEndReason` mapping, exhaustive: `EndTurn`/`StopSequence` → `Completed`; `MaxTokens` with
no calls → `Completed`; step budget → `MaxSteps`; abort → `Aborted`; terminal unrecovered
error → `Error`. **`Interrupted` is never emitted here** — it belongs to crash recovery alone
(server spec §4.2), and emitting it would destroy the one signal meaning "the process died".

### Tests

1. `single_step_turn` — a stream ending `EndTurn` produces exactly `TurnStarted`,
   `StepStarted`, `UserMessage`, …, `StepEnded`, `TurnEnded { Completed }`; `validate()` clean.
2. `tool_use_continues_the_inner_loop` — `ToolUse` then `EndTurn` → two steps, one turn.
3. `follow_up_reopens_the_turn` — a follow-up queued during step 0 produces a third step in the
   **same** turn, not a new one.
4. `step_budget_ends_the_turn` — `MAX_STEPS_PER_TURN` steps → `TurnEnded { MaxSteps }`.
5. `interrupted_is_never_emitted` — grep the crate: `TurnEndReason::Interrupted` is
   constructed nowhere in `core`. This is a standing guard, not a behavior test.
6. `turn_validates_clean` — after any of the above, `validate(sink.log())` returns `Ok(())`.
   Run it as a shared assertion in every turn-level test.
7. `worked_example_matches_the_spec` — build spec §12's turn (two tools, approval, steer,
   eviction) and assert the event sequence matches the table, including that `read`'s result
   occupies slot 0 though `bash` finished first.
8. `turn_total_latency_is_recorded` — one `Latency { TurnTotal }` per turn.

### Acceptance criteria

- Test 6's `validate()` assertion runs in every turn-level test — the loop's output being a
  legal log is the property, and asserting it once would not be enough.
- `cargo test -p hephaestus-core` green; boundaries green.

---

## Task 10: Server wiring — `turn/submit` and the capability move

**Files:** `crates/server/Cargo.toml`, `crates/server/src/dispatch.rs`,
`crates/protocol/src/rpc.rs`, `crates/cli/src/session.rs`.

**Depends on:** Task 9.

### Goal

Close the compile-time hole. The seam is not a registration point: it is an `unreachable!` arm
plus a capability list, both of which must be edited deliberately.

1. Add `hephaestus-core` back to `crates/server/Cargo.toml` — its `lib.rs` doc already says
   "`hephaestus-core` returns once turn execution lands".
2. Move **`TurnExecution`** into `served`. **`Steering`, `Approvals`, and `Compaction` STAY
   `not_yet_served`** — Steering/Approvals because interactive mid-turn messaging deadlocks
   the synchronous `Server::handle` (spec §1; fixed by the TUI-phase transport split),
   Compaction because it is out of scope (spec §1). A deliberate, forced deviation from the
   original step 2 — do not fake it.
3. Replace the `SubmitTurn`/`Steer`/`Interrupt`/`ApprovalResponse` arms of `route`'s
   `unreachable!` with real dispatch. Turn events reach subscribers by **draining the
   adapter's buffer** after `run_turn` and emitting those notifications **before** the
   response — same ordering rule as `dispatch_append`.
4a. Supply a **`DenyingApprover`** as the `&mut dyn Approver` for the served turn path (spec
    §6). REQUIRED, not optional: `TurnExecution` is served and will hit `Ask`s, and every one
    must deny without blocking so a non-allowlisted `bash` fails safe instead of deadlocking.
4. Implement `core::EventSink` for a store-backed adapter that (a) converts
   `(Timestamp, EventBody)` → `EventDraft`, (b) maps `StoreError` → `SinkError`:
   `Poisoned` → `Storage { kind: Poisoned, .. }`; `Sqlite`/`Json`/`Io`/`Inconsistent`/
   `SessionClosed`/`NotLoaded`/`UnknownSession`/both schema-version variants →
   `Storage { kind: Unavailable, .. }`; and (c) records each appended `Seq` for the drain in
   item 3. `detail` carries the `StoreError`'s `Display` so the operator sees the cause.
5. Map `TurnError` carrying `SinkError::Storage` to `-32005` / `ErrorData::Storage` — and
   `kind: Poisoned` to `-32001` / `Session { state: Poisoned }`, which is why the two are
   distinct variants rather than one string.
6. **`cli` stops fabricating a `Preamble`** — `core` owns the system prompt now. Delete the
   fabrication and its notice; `new` issues one protocol call again (cli spec §9).

### Tests

1. `turn_execution_is_served` — the `initialize` result no longer lists `TurnExecution` in
   `not_yet_served`; `Compaction` still is.
2. `submit_turn_appends_a_turn` — `turn/submit` against a scripted provider produces a complete
   turn in the store, and `validate()` on the reloaded log is clean.
3. `turn_events_reach_subscribers` — subscribe, then `turn/submit`; assert `stream/event`
   notifications for every appended event arrive **before** the response. This is the streaming
   contract, and turn events are the case it was written for.
4. `steer_enqueues_mid_turn` and 5. `approval_round_trip` (interactive) are **deferred to the
   transport-split phase** — both require reading a client message while a turn runs, which the
   synchronous transport cannot do (spec §1). **Add, and require, `ask_denies_in_the_served_
   path`**: a non-allowlisted `bash` through `turn/submit` produces `ApprovalRequested →
   ApprovalDecided{Deny} → Synthetic{Denied}`, the command does **not** run, and the turn
   completes. This is the live security behavior and must be tested, not deferred.
6. `cli_new_issues_one_call` — `new` no longer appends a preamble; assert exactly one protocol
   call and no `Preamble` in the log until a turn runs.
7. `end_to_end_repl_turn` — through the real pipes: `new`, `say`, and assert the REPL's `say`
   took the `turn/submit` branch (capability-driven, cli spec §3.3) rather than fabricating a
   five-event batch. **This is the capability branch written in the cli pass finally firing.**
8. `storage_failure_aborts_the_turn_without_logging` — force the store to fail mid-turn;
   assert the response is `-32005` (or `-32001` for a poisoned session), that **no**
   `ErrorOccurred` event was appended describing it (core cannot write at that point), and
   that the partial turn left on disk still passes `validate()`.

### Acceptance criteria

- `Capability::Compaction` remains in `not_yet_served`.
- No `unreachable!` remains for a served capability.
- `cargo test --workspace` green; `python3 scripts/check_boundaries.py` green.

---

## After Task 10

Not part of this plan, in likely order:

- **Compaction wiring** (v1 item 9): the cut-point chooser plus `Capability::Compaction`. Every
  mechanism it needs already exists and is tested.
- **Replay runner** (v1 item 8): re-run a logged session against a modified config. It is what
  makes every other experiment measurable, and it needs a stable loop to replay against.
- **Claude Code session importer** (3.9), which gives the replay runner real corpora.
- The open questions in spec §13, each of which is a small, self-contained change: an
  `ErrorClass::EmptyResponse` (Q1), `Tool::side_effect_free()` (Q2), a loop detector to replace
  `MAX_STEPS_PER_TURN` (Q6).
