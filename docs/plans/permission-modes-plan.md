# Implementation Plan — Permission modes (`PermissionMode`, the `ModePolicy` decorator, one method, one event)

**STATUS: CLOSED 2026-09-20. All thirteen tasks landed** — `2eaf9d7`, `65d7d71` (Tasks 2+3),
`08f6d27`, `67db8ce` (Tasks 5+8), `12e62f6`, `74aa73a`, `33afb84`, `80f1057`, `30582db`, `26aead5`,
and this commit for Task 13. **They did not land in task order**, because the plan's own sequencing
note and the concurrent-turns work interleaved: Tasks 1-5 and 8-10 and 12 landed 2026-09-19, then
Tasks 6, 7 and 11 on 2026-09-20 on top of concurrent-turns Task 3. **Two things are owed and
neither is claimed here**: the Playwright spec is written and unrun (Task 12), and §0.1 measurement
(6), the outcome half, has no number and a pre-registered default of removal. The result record is
[permission-modes.md](../design/permission-modes.md) **§0.2** and the **Permission modes** row in
[docs/experiments/README.md](../experiments/README.md).

Executable by implementer subagents working test-first. **Thirteen tasks** in dependency order;
each is self-contained given the Global Constraints plus that task's own text, and each is
independently re-launchable from a partially-built tree. The tree compiles and the workspace gate
is green **after every task**, not only at the end.

Spec: **[docs/design/permission-modes.md](../design/permission-modes.md)** (2026-09-19, **amended
the same day by review 1**) — **authoritative**. Its rulings are decided; this plan sequences them
and does not re-open them. **Review 1's four behavioural amendments are folded into the tasks
below** — §3.2 rule (c) and `PLAN_SAFE_COMMANDS` (Task 2, Task 11), §5.3 Ruling P6a on
`last_declared` (Task 3, Task 6), §6.2 Ruling P9a on idempotence vs. an outstanding pending change
(Task 6), and the re-aimed `AutoEdit` alarm (Task 2). Read the spec's Status paragraph first.
**Five of them are coordinator defaults taken with the maintainer away and marked "awaiting
ratification" (spec §13.1); they are binding on implementation exactly as if ratified.** Where
implementing one surfaces a contradiction with a sibling spec, it goes in
[Amendments this plan requires](#amendments-this-plan-requires) rather than being patched silently.

Parent decision records: **docs/design.md 2.5** (the swappable policy this composes over), **2.7**
(cache-prefix stability and the frozen system prompt), **1.7** (additions earn their place — the
authority for two refused arms), **2.6** (sandbox honesty labels), **2.1** (event-sourced), **2.4**,
**3.3**.
Siblings, all merged and shipped: [hooks.md](../design/hooks.md) **§4.1 (the ruling this item
challenges — Task 2 is where it bites), §4.2, §10**; [subagents.md](../design/subagents.md) §5.3,
§12.1; [mcp.md](../design/mcp.md) §6.2, §6.4, §6.5, §8;
[compaction.md](../design/compaction.md) §8.1, §8.5; [skills.md](../design/skills.md) §4.4;
[todo.md](../design/todo.md) §0.1, §11 Q6; [tools-crate.md](../design/tools-crate.md) §1;
[core-crate.md](../design/core-crate.md) §6, §13 Q2;
[events-crate.md](../design/events-crate.md) §3, §4, §8.2;
[server-crate.md](../design/server-crate.md) §5, §6.4; [web-client.md](../design/web-client.md) §3.3;
[observability.md](../design/observability.md) §0.1.

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the new **Permission modes** row, whose
text the spec's §14 already carries verbatim, and **Task 13 records its measurement**.

Form and closest content precedent: [hooks-plan.md](hooks-plan.md) (a `core` seam plus a wire bump
plus a client slice) and the **ctx-window** pass recorded in CLAUDE.md (one field on
`SessionSummary`, one `PROTOCOL_VERSION` bump, and a struct-literal tax counted in advance —
Task 4 repeats that count deliberately).

---

## What this plan owns

| Scope | Owner |
|---|---|
| **`PermissionMode`, `ModePolicy`, `session/setMode`, `PermissionModeChanged`, the chip and the keybinding** | **this plan, Tasks 1–13** |
| A better `Policy` (blast-radius classifier, reviewer model) | the **Permission policies** experiment row; a different bet, and Amendment 9 notes the adjacency |
| Sandbox modes / `SandboxPolicy` changes | not started; spec §0 |
| Per-tool and per-glob permission rules | deferred; spec §13.2 Q3, trigger named |
| A `bypass` arm and unattended runs | **refused, not deferred**; spec §3.1 Refusal 2, trigger is the **Scored evals** row |
| hooks.md §10's `delegate.rs` gap | **deliberately not fixed here**; spec §9, §13.2 Q4. Task 7 opens the file and must not repair it |

**Not in scope, by ruling, and a task that seems to need one is a plan defect to raise rather than
a scope to reinterpret:**

- **No `AutoEdit` arm and no `Bypass` arm.** Spec §3.1. Two arms: `Ask`, `Plan`.
- **No `ExitPlanMode` tool, no plan file, no `<proposed_plan>` machinery.** Spec §10.
- **No change to `tools::catalog()`, `catalog_with`, or the `Tool` trait.** Spec §3.3, §13.2 Q2.
- **No change to `Policy`, `Approver`, `PolicyDecision`, `GateOutcome` or `orchestrator::gate`.**
  Spec §4.2 — and a task that finds itself adding a `gate` parameter has **falsified half 1 of the
  hypothesis** and must raise it, loudly, rather than implement it.
- **No new crate and no `scripts/check_boundaries.py` edit.** Spec §1.1.
- **No new external dependency, Rust or npm.**
- **No `DB_SCHEMA_VERSION` change and no new `sessions` column.** Spec §5.2.
- **No sixth `SurfaceEvent` variant, no new `SyntheticReason`, `UserOrigin`, `ErrorData`,
  `Capability` or `Notification` member.**
- **No second `CompactionHooks` implementor and no third `after` body.** Spec §9; compaction.md
  §8.5 is binding.
- **No `Command` variant in `crates/tui`.** Spec §12.2 — the affordance is a keybinding, which is
  what keeps `command.rs`, `web_parity.rs` and `tui-commands.generated.ts` untouched.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**
Code comments cite these by number, as `core`'s, `mcp`'s and `hooks`' do.

### Inherited — preconditions, not suggestions

1. **No async runtime.** No `tokio`, `async-std`, or `futures`, transitively.
2. **No `HashMap`/`HashSet` anywhere iteration order can reach an event, a serialized value, or a
   rendered string.** `Vec`/`BTreeMap`. It bites in exactly one place here: `MUTATING_TOOLS`, which
   is a sorted `&[&str]` constant, not a set.
3. **`SessionStore` stays the single writer.** No task opens a database connection, adds a table,
   or touches `DB_SCHEMA_VERSION`.
4. **`Server::handle` stays a pure `(state, frame) -> Vec<frames>` function** in
   server-crate.md's sense. **This plan appends NOTHING to CLAUDE.md's enumerated dispatch-thread
   IO list** — `session/setMode` performs no IO beyond the `SessionStore` append every method
   already performs. The zero is stated so Task 6 does not add an entry out of habit.
5. **The closed surface is untouched.** `SurfaceEvent::VARIANTS` stays 5, asserted **by value** in
   Task 4 — the one literal in this plan that may be, because it is a standing project invariant
   rather than a census that drifts. `project()` continues to ignore every `JournalEvent`.
6. **Global Constraint 18 is not weakened.** `GateOutcome::Proceed` stays the only signal that
   licenses dispatch, and **no path through `ModePolicy::decide` produces `Allow` from an inner
   decision that was not `Allow`.** Proven by the lattice table in Task 2, not by review.
7. **Constants cite provenance.** Every `pub const` this plan adds carries a `PROVENANCE:` comment
   naming a concrete file:line in the corpus or an incident. `PROVENANCE: NONE — an invented
   bound, flagged as such` is provenance; "seemed reasonable" is not. The two prelude texts and
   `MUTATING_TOOLS` each need one.
8. **Lints.** `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` hold; Edition 2024, default
   `cargo fmt`.
9. **Test-first**, tests inline as `#[cfg(test)] mod tests` unless the task says otherwise
   (end-to-end suites live in `crates/*/tests/`).
10. **Amend in the same commit.** When behaviour differs from what a spec says, the spec changes in
    that commit or the change does not land. Known amendments are listed at the bottom; a new one
    is raised, not absorbed.

### Specific to this plan

11. **`PROTOCOL_VERSION` bumps by exactly one, once, in Task 4** — `N → N + 1`, where `N` is
    whatever the tree carries when this plan runs — and is never bumped ahead of a change. One
    bump, not three: the method, the `Response` variant and the `SessionSummary` field are one
    protocol change. Derived off `b0aa7f7` for orientation and never for a test: 19 → 20.
12. **`SCHEMA_VERSION` bumps by exactly one, once, in Task 4**, with its own comment line in
    events-crate.md §8.2's style. Task 1 leaves it alone (it adds a type, not a variant); every
    task after must not touch it. Derived: 7 → 8.
13. **One agent at a time on `crates/events` and on `crates/protocol`.** Tasks 1, 4 and 5 are the
    only tasks that touch them and they are **strictly sequential**: 1 lands `PermissionMode` with
    no variant and no bump; 4 lands the `JournalEvent` variant, the method, the `Response` variant,
    the summary field and **both** bumps; 5 regenerates the bindings. No other task may open a file
    in either crate; a task that believes it must has found a sequencing defect.
14. **`Policy` stays `Box<dyn Policy>`-shaped and wrappable, and `Policy`/`Approver` are
    UNCHANGED by this plan.** subagents.md §12.1 contract 2 depends on the first; the hypothesis's
    half 1 depends on the second. A task that adds a method to either, or a parameter to `gate`,
    `speculation_safe` or `run_step`, **has falsified the hypothesis and must raise it rather than
    implement it** (spec §0.1).
15. **`ModePolicy` is pure.** No IO, no process, no clock, no allocation beyond the inner
    `decide`'s own. This is the entire reason hooks.md §4.1's refusal does not reach it (spec
    §4.1); a task that gives it a side effect has rebuilt the thing that spec argued against.
16. **The decorator stack order is `NoAsk` → `ModePolicy` → `PinningPolicy` → `AllowlistPolicy`,
    outside → inside** (spec §4.3), asserted by a test that builds the orderings and pins which are
    legal. Never assembled by accident of call order.
17. **The mode is captured at turn start and is immutable for that turn** (spec §7.1). No task
    introduces a shared cell, an atomic, or a `TurnControls` method for it. A mid-turn
    `session/setMode` appends `pending: true` and changes nothing about the running turn.
18. **A `setMode` to the mode already in force appends nothing** (spec §6.2) — idempotent, so a
    client re-sending on reconnect does not litter the transcript.
19. **`MUTATING_TOOLS` is a partition, not a list.** Task 2's test asserts every name in
    `catalog_with(CatalogFeatures { mcp: true })` plus `task` is in exactly one of the mutating and
    read-only sets, so a newly appended tool is a **test failure**, never a silent `Allow` in plan
    mode.
20. **`bash` is NOT in `MUTATING_TOOLS`** (spec §3.2, §13.1 Q3), and Task 11's regression table
    must pass with it absent — the mode narrows the shell **by command**, never by banning the
    tool. **Amended by review 1:** `Plan` does carry one bash-shaped rule, spec §3.2's rule (c)
    over `PLAN_SAFE_COMMANDS`, because two allowlisted lines (`git diff --output=<file>`,
    `cargo test`) write the tree. That rule is *ruled*, so implementing it is not a violation;
    inventing a **different** bash rule, or putting `bash` in `MUTATING_TOOLS`, still is. A task
    that finds rule (c) insufficient has a finding to raise, not a carve-out to add.
21. **No exhaustive match gets a `_` arm** — on `PermissionMode`, `PolicyDecision`, `JournalEvent`,
    `Capability`, `ErrorData`, `Response` or `Request`. Adding a variant must be a compile error.
22. **`web/` output is untrusted text reaching a review surface.** The mode chip renders a fixed
    closed set of labels from a total record over `PermissionMode`, never server-supplied prose;
    `dangerouslySetInnerHTML` stays banned.
23. **Scoped gates only.** Every task's gate is `cargo nextest run -p <crate>` /
    `cargo clippy -p <crate> --all-targets -- -D warnings` for the crates that task owns, plus
    `python3 scripts/check_boundaries.py`, plus `npm --prefix web run check` where the task touches
    `web/`. **No task runs `cargo nextest run --workspace`, `cargo clippy --all-targets` over the
    workspace, or Playwright.** The coordinator runs the workspace gate once per batch and
    `npm --prefix web run e2e` once per pipeline.

---

## Sequencing against `concurrent-turns` (added by review 1, 2026-09-19)

**[docs/plans/concurrent-turns-plan.md](concurrent-turns-plan.md) was written the same day, against
the same baseline, and predicts the same absolutes. The two cannot both be right, and the
coordinator must serialize them.**

**1. Version constants: predictions are DELTAS; whichever lands second re-derives.**
concurrent-turns.md §8 predicts `events::SCHEMA_VERSION` **+1** (derived 7), `PROTOCOL_VERSION`
**+1** (derived 19), `JournalEvent::VARIANTS` **+1** (derived 36, `ChildDetached`), plus
`ErrorData::VARIANTS` **+1** (`TurnInFlight`). This plan predicts the identical three absolutes,
7→8 / 19→20 / 36→37. **Both documents' third columns are orientation off `b0aa7f7` and nothing
more.** The task that lands second reads the value off the tree first and bumps from there
(`8 → 9`, `20 → 21`, `37 → 38` if this plan is second), and its completion note records the
re-derivation as such — not as a deviation. Global Constraints 11 and 12 already say "`N → N + 1`,
where `N` is whatever the tree carries"; this section is why that wording was not decoration.

**2. One agent at a time on `crates/events` and `crates/protocol` — across BOTH plans.** Global
Constraint 13 serializes Tasks 1/4/5 within this plan. It does not know about
concurrent-turns-plan.md Task 7, which opens `crates/events/src/journal.rs`,
`crates/events/src/lib.rs`, `crates/protocol/src/{error,response,lib}.rs` for the same kind of
change. **Task 4 of this plan and Task 7 of that one must never be in flight together**, and the
second of them re-derives per point 1.

**3. Shared files both plans open — serialize or expect conflicts.** Measured, not guessed:

| File | This plan | concurrent-turns-plan.md |
|---|---|---|
| `crates/events/src/{journal,lib}.rs` | Task 4 (variant + `SCHEMA_VERSION`) | Task 7 (variant + `SCHEMA_VERSION`) |
| `crates/protocol/src/{response,lib}.rs` | Task 4 (`ModeSet`, `SessionSummary.mode`, bump) | Task 7 (`TurnSubmitted` reshaped, `ErrorData`, bump) |
| `crates/server/src/dispatch.rs` | Tasks 6, 7 | Tasks 1, 2, 3, 4, 5, 8 — **the heaviest overlap in the repo** |
| `crates/server/src/delegate.rs` | Task 7 | Tasks 8, 9 |
| `crates/server/src/store.rs` | Tasks 4, 6 | Task 5 (the load-time walk) |
| `web/src/wire/generated/` | Task 5 | Task 7's regeneration |
| `web/src/projection/chat.ts` + `chat.test.ts` | Task 8 (`permission_mode_changed`, `SHOWN` 14→15) | Task 7 / Task 10 (`child_detached`) — **both add a `JOURNAL_TABLE` key, so `SHOWN_JOURNAL_COUNT`/`HIDDEN_JOURNAL_COUNT` collide** |
| `web/src/runtime/methods.ts` + `methods.test.ts` | Task 8 (`SLOT_BOUND` +1) | Task 7 asserts it **unchanged** — that assertion fails if this plan lands first, and is a re-derivation, not a defect |
| `web/src/ui/App.tsx` | Task 9 | Task 11 |
| `crates/tui/src/{app.rs,screens/session.rs}` | Tasks 4, 10 | Task 12 |

**4. A third party is already in the tree.** At the time of review the working tree carried
uncommitted work by other agents in `crates/tui/src/render.rs` (+350 lines, plus a new
`crates/tui/src/theme.rs`), `web/src/runtime/methods*.ts`, `web/src/notported/*`, `web/src/ui/*`
and `docs/experiments/README.md`. That work has **already** moved two numbers this plan depends on
(`SLOT_BOUND` 15 → 16, `NEVER` 4 → 3) and one symbol (`render::status_line` `:1643` → `:1706`).
**Every `web/` count and every `crates/tui/src/render.rs` line in this plan is orientation. Read
the tree.**

---

# Part I — the vocabulary and the seam (no wire change, nothing on the protocol moves)

## Task 1: `events` — `PermissionMode`, and nothing else

**LANDED 2026-09-19, commit `2eaf9d7`.** One public type, `crates/events/src/mode.rs` (a dedicated module, not beside `DrainMode` — the implementer's call, recorded in the completion note). `SCHEMA_VERSION` measured unchanged at 7, as this task predicted. 218 events tests.

**Files:** `crates/events/src/lib.rs` (the module declaration and the re-export), and one new
module for the type (`crates/events/src/mode.rs`, or beside `DrainMode` if that file is the
natural home — the implementer picks and says which in the completion note).

Lands **one public type and zero version-constant movement** (spec §8's own row for this): a
`JournalEvent` variant does not exist yet, so nothing is on the wire, nothing is `ts-rs`-exported,
and `SCHEMA_VERSION` does not move. This is hooks-plan.md Task 1's exact shape, and it exists as
its own task for the same reason — so `core` (Task 2) has a type to name without opening
`crates/protocol` and without a bump in flight.

`PermissionMode`, exactly as spec §3.1's snippet: two arms, `Ask` first and `#[default]`,
`#[serde(rename_all = "snake_case")]`, deriving `Clone, Copy, PartialEq, Eq, Debug, Default,
Serialize, Deserialize, TS`. The doc comment carries the narrow-only property in the words spec
§3.1 uses, and the `Default` derive carries the argument for `Ask` (spec §3.1, *"the fallback rule
the corpus states is about approval strictness, not capability strictness"*) — not just the
attribute.

**Tests first:** the two arms round-trip through serde as `"ask"` / `"plan"` (the wire spelling is
a fact clients depend on, so it is pinned by value here and never re-derived);
`PermissionMode::default() == PermissionMode::Ask`; an absent field in a containing struct
deserializes to `Ask`.

**Explicitly NOT in this task:** no `JournalEvent` variant, no `NAMES` entry, no `VARIANTS` change,
no `SCHEMA_VERSION` touch, no `ts-rs` regeneration. All four are Task 4's.

**Gate:** `cargo nextest run -p hephaestus-events`;
`cargo clippy -p hephaestus-events --all-targets -- -D warnings`;
`python3 scripts/check_boundaries.py`.

**Done:** `git diff --stat` shows `crates/events` only, and
`grep -n 'SCHEMA_VERSION' crates/events/src/lib.rs` shows the value unchanged.

## Task 2: `core` — `ModePolicy`, `MUTATING_TOOLS`, `plan_denial`, and the lattice

**LANDED 2026-09-19, commit `65d7d71`** (with Task 3, one commit — both are `core`-only and small; the split was for the diff's reviewability, not a landing requirement). **`orchestrator.rs`, `step.rs`, `turn.rs` and `dispatch.rs` all changed by 0 lines — half 1 of the hypothesis, holding by construction rather than by review.** `lib.rs`'s `pub use policy::{..}` grew by exactly five names, as predicted after rule (c). 405 core tests.

**Files:** `crates/core/src/policy.rs`, `crates/core/src/lib.rs` (the new `pub use`s — five after
review 1's rule (c), not three).

**This is the task the hypothesis lives in.** Its whole claim is that it touches
`crates/core/src/policy.rs` and `lib.rs` and **nothing else in `crates/core`** — no
`orchestrator.rs`, no `step.rs`, no `turn.rs`, no `dispatch.rs`. If the implementer finds a reason
to open any of those four, **stop and raise it**: that is half 1 of the hypothesis being falsified
and it is a result, not an obstacle (Global Constraint 14, spec §0.1).

Write, exactly as spec §4.2's snippet:

- `pub struct ModePolicy { mode: PermissionMode, inner: Box<dyn Policy> }` with
  `ModePolicy::new(mode, inner)`, placed **beside `NoAsk`** (`crates/core/src/policy.rs:352`) and
  documented in `NoAsk`'s register — a decorator that composes with whatever it wraps, names no
  concrete implementor, and never inspects the wrapped policy's type (subagents.md §12.1
  contract 2).
- `impl Policy for ModePolicy`: `decide` per spec §3.2's two rules, in that order; `remember`
  **forwarded**, with spec §4.2's written-out comment explaining why the forward is right here and
  why `NoAsk` overrides it to a no-op for the opposite reason. **The asymmetry is the point and
  the comment is not optional** — an inherited default here would be a silent break of the pin
  store in `Ask`.
- `pub const MUTATING_TOOLS: &[&str]` — sorted, with a `PROVENANCE:` comment (Global Constraint 7)
  naming spec §3.2's table. Contents: `edit`, `mcp_call`, `mcp_search`, `memory`, `write`.
  **Not `bash`** (Global Constraint 20). **Not `task`, `todo`, `read`, `grep`, `glob`.**
- `PLAN_SAFE_COMMANDS` and `fn plan_safe_bash(call: &ToolCallRef) -> bool` — **spec §3.2 rule (c),
  added by review 1.** The constant is sorted `(program, Option<subcommand>)` pairs with a
  `PROVENANCE:` comment naming spec §3.2 and the two lines that forced it
  (`git diff --output=src/main.rs`, `cargo test`): `AllowlistPolicy::v1()`'s **bare-name `allowed`
  set** plus exactly `("git", "status")` and `("git", "log")`. `git diff` and every `cargo`
  subcommand are excluded, each with its reason in the comment (`--output=<file>` writes; build
  scripts, proc macros and test binaries are arbitrary code and all three write `target/`).
  `plan_safe_bash` re-parses the line with `crate::bash::commands_invoked` — the **same** parse
  `AllowlistPolicy` uses, no IO, so Global Constraint 15 holds — and answers `true` only if every
  command's `(name, args.first())` is in the list. A line that does not parse never reaches it
  (rule (b) already denied it).
- `pub fn plan_denial(tool_name: &str) -> String` — one function, not a format string at two call
  sites. Its text names the mode and says the human leaves plan mode, not the model (spec §3.2).

**Tests first, and the table is the deliverable:**

1. **The lattice.** `PermissionMode` (2) × `PolicyDecision` (3) × the tool classes of spec §3.2,
   written as a table rather than as individual cases. Asserts: **no cell produces `Allow` from a
   non-`Allow`** (Global Constraint 6); **no cell produces `Ask` under `Plan`** (spec §3.2's "Plan
   denies, never asks"); and `Ask` is the identity function on every cell, asserted by comparing
   against the inner policy's answer directly.
2. **The partition** (Global Constraint 19). Every name in
   `hephaestus_tools::catalog_with(CatalogFeatures { mcp: true })` plus
   `crate::config::TASK_TOOL_NAME` is in exactly one of `MUTATING_TOOLS` or the read-only set. A
   newly appended tool fails here.
2a. **The second partition, over the allowlist** (spec §3.2 rule c, §11 layer 1). Every program in
   `AllowlistPolicy::v1()`'s `allowed` set **and** every `(program, subcommand)` pair in its
   `subcommands` map is deliberately in or out of `PLAN_SAFE_COMMANDS` — a partition, so a future
   allowlist entry is a **test failure** rather than a silent plan-mode widening. Plus the two
   lines that forced the rule, asserted denied in `Plan` and allowed in `Ask`:
   `git diff --output=src/main.rs` and `cargo test`; and the positive half, `git status` and
   `git log` allowed in both.
3. **`auto_edit_would_be_a_no_op`** — spec §0.1 measurement (3), and it is a **standing alarm on a
   refusal**, so its failure message must say so in those words:
   `AllowlistPolicy::v1().decide()` answers `Allow` for a `write` call and for an `edit` call.
   **Review 1 re-aimed the message and the comment must carry the corrected version:** the day it
   does not, what has fired is the **`Permission policies`** row's trigger — an auto-accept posture
   would need a seam that can *widen*, and `PermissionMode` is narrow-only, so the arm is
   inexpressible here against any policy (spec §3.1 Refusal 1, §13.1 Q2). The message must **not**
   say "add the `AutoEdit` arm". It is not a regression guard and the comment must not let a later
   reader delete it as one.
4. **Composition order** (Global Constraint 16, spec §4.3). Build the three decorators in the
   orderings that matter and pin which two are legal: `NoAsk(ModePolicy(inner))` folds a
   `Plan`-produced answer correctly and `ModePolicy` outside a pin-granting inner policy retightens
   a pinned `Allow` to `Deny`. The inverted order — `PinningPolicy` outside `ModePolicy` — is
   asserted to be the wrong answer, so the ordering is a test rather than a convention.
5. **Purity** (Global Constraint 15). `ModePolicy::decide` called on a call the inner policy denies
   leaves a recording `FsOperations`/`ExecOperations` double with **zero** observed operations —
   the type-level claim made observable.
6. `plan_denial`'s text contains the mode name and the exit instruction, asserted by substring so a
   later copy edit that drops either fails.

**Gate:** `cargo nextest run -p hephaestus-core`;
`cargo clippy -p hephaestus-core --all-targets -- -D warnings`.

**Done:** `git diff --stat` shows **exactly two files** under `crates/core`, and the completion
note states — as a number, for the closure task's census — that `orchestrator.rs`, `step.rs`,
`turn.rs` and `dispatch.rs` changed by **0 lines**. That zero is half 1 of the hypothesis and it is
this task's real output.

## Task 3: `core` — the two prelude texts and the inject-iff-changed predicate

**LANDED 2026-09-19, commit `65d7d71`** (with Task 2). `crates/core/src/mode_prelude.rs`; `mode_prelude_needed(None, Ask) == false` pinned as §0.1 measurement (4)'s exact zero. Four more `pub use`s than §8's *"+5 exports"* row counted — see §0.2 (9).

**Files:** `crates/core/src/policy.rs` or a small sibling module (the implementer picks; say which),
`crates/core/src/lib.rs`.

Small on purpose, and separate from Task 2 so the decision half and the telling-the-model half are
separately reviewable.

- `pub const MODE_PRELUDE_PLAN: &str` and `pub const MODE_PRELUDE_ASK: &str`, each with a
  `PROVENANCE:` comment naming `deepseek-harness/packages/plan/plan-mode/README.md:143` and
  `t3code/apps/server/src/provider/CodexDeveloperInstructions.ts:30-60` as the two texts they were
  written against. Spec §5.4 carries the `Plan` text verbatim; the `Ask` text is its symmetric
  counterpart and exists for the same reason — a model told a standing condition must be told when
  it ends.
- `pub fn mode_prelude(mode: PermissionMode) -> &'static str` — total, no `_` arm.
- `pub fn mode_prelude_needed(last_declared: Option<PermissionMode>, now: PermissionMode) -> bool`
  — the inject-iff-changed predicate, adopted by name from deepseek-harness's *"only when the text
  actually changed"* rule (`reports/deepseek-harness.md:71`). `None` (no turn has opened yet this
  session) plus `Ask` is **false** — that is spec §0.1 measurement (4)'s exact zero, and it lives
  in this one function.
  **`last_declared` has a precise definition and it is NOT "the last mode event"** (spec §5.3
  Ruling P6a, review 1 finding M1): it is *the mode in force at the most recent `TurnStarted`*.
  The parameter's doc comment must say so, and must carry the defect it prevents — fold it off
  `PermissionModeChanged` instead and a `session/setMode(Plan)` sent **between** turns advances
  both values in one walk, the predicate answers `false`, and **the model is never told it is in
  plan mode for the whole session**. Task 6 owns the fold; this function owns the contract.

**Tests first:** the four-cell truth table for `mode_prelude_needed`, with the
`(None, Ask) == false` cell carrying a comment naming it as measurement (4); `mode_prelude` is
total; both texts name the mode they describe.

**Gate:** `cargo nextest run -p hephaestus-core`;
`cargo clippy -p hephaestus-core --all-targets -- -D warnings`.

**Done:** `git diff --stat` shows `crates/core` only; `crates/core/src/turn.rs` is still **0 lines**
changed by this plan.

---

# Part II — the wire (`SCHEMA_VERSION` **+1**, `PROTOCOL_VERSION` **+1**; ONE task, run alone)

## Task 4: `events` + `protocol` — the variant, the method, the response, the field, and both bumps

**LANDED 2026-09-19, commit `08f6d27`**, run alone per Global Constraint 13. Both bumps, no re-derivation needed (concurrent-turns-plan.md Task 7 was not in flight). **Measured: `SCHEMA_VERSION` 7 → 8, `PROTOCOL_VERSION` 19 → 20, `JournalEvent::VARIANTS` 36 → 37, `Request::METHODS` 22 → 23, `Response::VARIANTS` 21 → 22 — every delta as predicted.** Amendment 5 applied here, as this plan directs. **Two corrections to this task's own forced-line accounting, recorded rather than smoothed over:** `crates/server/src/dispatch.rs` was named as no forced-line site at all and took real `Request::SetMode` handling in two exhaustive `Request` matches (`route()`, `request_carries_image`) plus `dispatch_set_mode`, `permission_mode_in_force` and `summary.mode` wiring — server work this plan had filed under Task 6; and this task's completion note says *"measured exactly 6 in tui/cli"*, which is **7** — `crates/tui/src/trace_stats.rs`'s exhaustive `JournalEvent` match forced a seventh arm in this same commit's diff (spec §0.2 (1)).

**Run this task alone.** Global Constraint 13. No other task may have `crates/events` or
`crates/protocol` open.

**Files:** `crates/events/src/journal.rs`, `crates/events/src/lib.rs`,
`crates/protocol/src/request.rs`, `crates/protocol/src/response.rs`,
`crates/protocol/src/rpc.rs`, `crates/protocol/src/lib.rs` — **plus the seven forced lines below**,
which are in other crates and are part of this task because the tree must compile after it.

**The `events` half:**

- `JournalEvent::PermissionModeChanged { from, to, pending }` exactly as spec §6.3, including the
  doc comment that carries the argument for `from` being a deliberate duplication.
- `VARIANTS` **+1**, `NAMES` gains `"permission_mode_changed"` in declaration order, `kind()`
  gains its arm (no `_` arm).
- `SCHEMA_VERSION` **+1**, with its own comment line in events-crate.md §8.2's style over the value
  the tree carries.

**The `protocol` half:**

- `Request::SetMode { session, mode }` with `#[serde(rename = "session/setMode")]`, copying
  `Request::Compact`'s shape (`crates/protocol/src/request.rs:195`). `METHODS` **+1**;
  `method()`, `capability()` → **`Some(Capability::Sessions)`**, and `session()` each gain an arm.
- `Response::ModeSet { session, mode, pending }`. `VARIANTS` **+1**.
- `SessionSummary.mode: Option<PermissionMode>` with `#[serde(default)]`, placed last, and a doc
  comment that states the one way it differs from `context_window`'s `None`: **here `None` means
  "this summary was not built from a loaded log"** (spec §5.2), in those words.
- `PROTOCOL_VERSION` **+1**, with the version-history paragraph the file's convention requires
  (`crates/protocol/src/lib.rs:190` and the doc block above it).
- **Amendment 5 is applied here, not at closure**: `Capability::Sessions`' doc comment
  (`crates/protocol/src/rpc.rs:252`) lists four methods, has silently omitted `session/delete`
  since that method landed, and now needs `session/setMode` too — four → six. It is the same file
  and the same edit, and deferring a doc repair to a task seven steps away leaves six trees in
  which the comment is wrong about a method this task just added.

**The six forced lines, predicted in advance** (spec §8's `crates/tui`/`crates/cli` row) — a struct
field addition breaks every literal, so they are this task's or the tree does not compile:

- `crates/tui/src/app.rs`, `crates/tui/src/screens/approval.rs`,
  `crates/tui/src/screens/model_picker.rs`, `crates/tui/src/screens/session.rs`,
  `crates/cli/src/render.rs` — one `mode: None,` line each, **the exact five sites the
  `context_window` field cost** (CLAUDE.md's ctx-window paragraph, `6eb3caa9`).
- `crates/tui`'s exhaustive `Response` match — one forced arm for `Response::ModeSet`.
  `crates/cli/src/render.rs`'s `Response` match keeps a `_` arm (compaction's finding), so it
  forces **nothing** there.
- **`crates/server/src/store.rs`'s `SessionSummary` struct literal — added by review 1 (M3), and
  it is the one the first draft missed.** It is the **production** builder, and it already carries
  `context_window: None` with a comment saying `dispatch.rs` overwrites it before any of the three
  summary-carrying responses is emitted. `mode: None` goes beside it with the identical
  placeholder comment. Without this line `crates/server` does not compile, and **the task's own
  gate would not have noticed** — which is why `-p hephaestus-server` is now in it.

**The completion note counts the forced lines and compares them to the prediction — six in
`tui`/`cli` plus one in `server` — and records any deviation as a falsified sub-prediction rather
than rounding it to "about right."**
diffs.md predicted zero for `crates/tui` and got 23; hooks.md predicted zero and got zero; the
ctx-window pass predicted a 5/1 split and got 4/1. This prediction is made knowing all three.

**Tests first:** `journal_variants_census` and `journal_names_census` updated; `methods_census`
(both directions, no duplicates, `crates/protocol/src/request.rs:986-1021`);
`capability_mapping_is_total`; the two version-bump tests in `crates/protocol/src/lib.rs`'s own
style — **`PROTOCOL_VERSION` moved by exactly one for exactly this change**, asserted as a delta
comment and a census, never as an absolute; `surface_set_is_closed` re-asserted **by value** at 5
(Global Constraint 5); a serde round-trip of the new `Response` variant and the new `Request`
variant; and `SessionSummary` deserializing from a JSON object with no `mode` key, landing `None`
(the two hand-typed fixtures in `crates/cli/src/session.rs` and `crates/cli/src/repl.rs` are why
`#[serde(default)]` is there, exactly as for `context_window`).

**Gate:** `cargo nextest run -p hephaestus-events -p hephaestus-protocol -p hephaestus-server -p hephaestus-tui -p hephaestus-cli`;
`cargo clippy -p hephaestus-events -p hephaestus-protocol -- -D warnings`;
`python3 scripts/check_boundaries.py`.

**Done:** both constants moved by exactly one, in **one commit**; `Capability` arms, `ErrorData`
variants, `Notification::METHODS` and `SurfaceEvent::VARIANTS` all unchanged, each stated in the
completion note as a number.

## Task 5: the `ts-rs` regeneration and the census

**LANDED 2026-09-19, commit `67db8ce`** (with Task 8, rather than left red between them — this task's own gate is red until Task 8's total records land, and the plan's Task 5 Gate line says so). Six generated files: `PermissionMode.ts` new, five modified. §8's *"`wire/generated/` **+2 files**"* measured **+1 new file** (spec §0.2 (9)).

**Files:** `web/src/wire/generated/` (regenerated), `web/src/wire/kinds.ts` (hand-maintained
census arrays).

Run the regeneration the drift test names rather than hand-writing anything:

```
HEPH_UPDATE_TS_BINDINGS=1 cargo test -p hephaestus-protocol --test ts_bindings
```

Expected: **two new files** (`PermissionMode.ts` and the new `Response`/`Request` shapes'
supporting types, whichever the generator emits — the implementer reports the actual filenames and
count rather than asserting this one) plus edits to `SessionSummary.ts`, `Response.ts`,
`Request.ts` and `JournalEvent.ts`. `kinds.ts`'s `REQUEST_METHODS` and `JOURNAL_KINDS` arrays are
hand-maintained and gain their entries here.

**Tests:** the drift test itself, run *without* the env var, is the gate — it asserts set equality
over filenames **and** byte equality over contents. Plus the header test.

**Gate:** `cargo nextest run -p hephaestus-protocol`; `npm --prefix web run check` (which will
**fail** on `chat.ts`'s total record and `methods.ts`'s partition until Task 8 — **this is
expected and is the mechanism working**; the task's own gate is the Rust half, and its completion
note records the two tsc errors by name as proof that the compile-time partition caught them).

**Done:** `git diff --stat` shows `web/src/wire/` only.

---

# Part III — the daemon

## Task 6: `server` — the fold, the method, the append, the summary field, the policy stack, the prelude

**LANDED 2026-09-20, commit `80f1057`.** The turn-start capture, the prelude, `wrap_mode_policy` over **both** the inline and the threaded turn paths, and `decide_set_mode` unifying Rulings P9/P9a/P10 across the off-turn and mid-turn seams — closing the two gaps Task 4's completion note named. **One deviation from this task's own predicted file list, amended into the spec in the same commit:** the mode fold stays a set of **pure free functions over `EventLog::events()`** (`permission_mode_in_force`, `permission_mode_outstanding`, `last_declared_mode`) rather than a `LoadedSession` field reconstructed by `load`'s walk — Task 4 made that call first and this task continued it rather than inventing a second shape. `controls.rs` was not in this task's file list and the mid-turn accept could not be built without it.

**Files:** `crates/server/src/store.rs`, `crates/server/src/dispatch.rs`, `crates/server/src/lib.rs`
(one re-export if needed).

Five pieces, all in `server`, none of them new machinery:

1. **The fold** (spec §5.1, §5.3). `LoadedSession` gains a process-local `mode: PermissionMode`
   beside `closed`/`hidden`/`last_turn` (`crates/server/src/store.rs`, the struct at `:86`),
   initialized `Ask` at `create_session` and reconstructed by `load`'s **existing** walk over every
   persisted row: on `PermissionModeChanged { to, pending: false }` set it to `to`; on
   `pending: true` leave it.
   **Do NOT write the comment the first draft asked for** (review 1, finding M5): it said *"like
   `closed`/`hidden`, it is reconstructed from the log"*, and that is false — both of those are
   initialized from the `sessions` SQL columns (`closed_at IS NOT NULL`, `hidden_at IS NOT NULL`),
   which is exactly the mirrored-column shape spec §5.2 **declines** for the mode. So `mode` is the
   **first** `LoadedSession` field whose value comes from walking events, and its doc comment says
   that in those words, naming §5.2's reason there is no column to read it from instead.
1a. **`last_declared`, and it is a different fold** (spec §5.3 Ruling P6a, review 1 M1). A second
   process-local, defined as *the mode in force at the most recent `TurnStarted`*: in the same
   walk, advance a candidate on each `PermissionModeChanged { pending: false }` and **commit** the
   candidate to `last_declared` on each `TurnStarted`; `None` before the first turn. Folding it the
   same way as `mode` is the defect this ruling exists to prevent — see Task 3's note. The
   turn-start `pending: false` append (item 3) lands **before** `TurnStarted`, so the live path and
   the replayed path agree by construction; a test asserts they do.
2. **`dispatch_set_mode`** (spec §6.1, §6.2 **and Ruling P9a**, §7.1). Refuse
   unknown/closed/hidden/poisoned with the existing `ErrorData::Session` reason arm; otherwise
   append `PermissionModeChanged { from, to, pending }` where `pending` is *"a turn is open"*, and
   answer `Response::ModeSet { session, mode, pending }`.
   **Idempotence is measured against the EFFECTIVE TARGET — the mode in force overlaid by any
   outstanding `pending: true` request — not against the mode in force** (review 1, M2). A request
   naming the effective target with nothing outstanding is the zero-append success Global
   Constraint 18 requires. A request naming the **in-force** mode **while a pending change is
   outstanding** is a *cancellation*: it appends `{ from, to: <in-force mode>, pending: true }`,
   and the turn-start capture takes the **last** pending `to`. Without this, a human who toggles
   to `Plan` mid-turn and immediately toggles back gets a zero-append no-op and **still enters plan
   mode at the next turn**.
3. **The turn-start capture** (spec §7.1, Global Constraint 17). `dispatch_submit_turn` reads the
   session's mode once, at the top. If a `pending: true` change is outstanding, it appends the
   second `PermissionModeChanged { .., pending: false }` **before** the turn's first step and uses
   the new value. **No shared cell, no atomic** — a task that adds one has missed §7.1.
4. **The policy stack** (Global Constraint 16, spec §4.3). Wrap the `policy` local
   `dispatch_submit_turn` already builds — the `match mcp_handle.zip(observing_mcp)` at
   `crates/server/src/dispatch.rs:2932-2947` — in `ModePolicy::new(mode, policy)`, **after** that
   match, so the mode is outside `PinningPolicy` in every branch including the `None` one. One
   binding, with the ordering comment citing spec §4.3.
5. **The prelude injection** (spec §5.4). Push a `PreludeInjection { origin: UserOrigin::Synthetic,
   content: [text(mode_prelude(mode))] }` onto the existing `Vec<PreludeInjection>` **at the front**,
   ahead of skills' catalog, skills' bodies and hook context — and gated by
   `mode_prelude_needed(last_declared, mode)`. `last_declared` is a second process-local on
   `LoadedSession`, folded the same way in the same walk. The ordering comment extends hooks.md
   §10's ordering row rather than replacing it.

**Tests first:** the fold across a simulated restart (append, drop, `load`, observe), **including
`last_declared` — a `setMode(Plan)` sent between turns, then a turn, must inject the prelude
(the M1 regression, and it fails against the naive fold)**; `setMode` idempotence appends **zero**
events; the **five** named `pending` cases of spec §7.3, the fifth being the cancellation of an
outstanding pending change; the prelude line
present on the first `Plan` turn, **absent** on the second `Plan` turn, present again on the turn
that returns to `Ask`; **zero** prelude bytes in an all-`Ask` session, asserted on the projected
`ModelContext` (spec §0.1 measurement 4); the prelude ordering asserted **by slot**, mode first;
the policy stack asserted by observing that a pinned `mcp_call` is denied under `Plan`; and a
`write` in `Plan` producing exactly one `ToolResult { outcome: Synthetic { reason: Denied } }` at
the call's declared slot, carrying `plan_denial`'s text.

**Gate:** `cargo nextest run -p hephaestus-server`;
`cargo clippy -p hephaestus-server --all-targets -- -D warnings`.

**Done:** `git diff --stat` shows `crates/server` only (`store.rs`'s one `mode: None` placeholder
line is **Task 4's**, already in the tree); `DB_SCHEMA_VERSION` unchanged at its current value; **no entry added to CLAUDE.md's dispatch-thread IO list** (Global Constraint 4), and
the completion note says so explicitly rather than leaving the absence to be noticed.

## Task 7: `server` — subagent inheritance, and one gap deliberately not fixed

**LANDED 2026-09-20, commit `30582db`.** `wrap_child_mode_policy` in `delegate.rs`, called by **both** `TurnDelegate::run` and `ChannelTurnDelegate::run`. **Three call sites, not the predicted two** — see Amendment 11, raised by this task. hooks.md §10's gap opened and **deliberately not repaired**, with its own named test unmodified and still passing.

**Files:** `crates/server/src/delegate.rs`, `crates/server/src/dispatch.rs` (**one call site**).

The child's policy becomes `NoAsk::new(Box::new(ModePolicy::new(parent_mode, policy)))` — the
parent's mode threaded in as a constructor argument (`crates/server/src/delegate.rs:314` is the
line that wraps). The child appends **no** `PermissionModeChanged` of its own and has no
`session/setMode` path (spec §13.1 Q5).

**Two corrections from review 1 (finding M4), because the first draft's "delegate.rs only" is not
achievable:**

- **`parent_mode` has to arrive from somewhere, and `delegate.rs` has no access to it.** The
  child's parts are built fresh from `self.ingredients.build(&cwd, &summary.model)`
  (`delegate.rs:282`), which knows nothing about modes. So `TurnDelegate::new` (`:101`, ten
  parameters today) gains an eleventh, and its **two** call sites change with it:
  `crates/server/src/dispatch.rs:3095` (production) and `crates/server/src/delegate.rs:642` (the
  test constructor). `git diff --stat` therefore shows two files, not one.
- **The value passed is the parent turn's CAPTURED mode, never a fresh read of the session's
  folded mode** (spec §7.1, §9's subagents row). `dispatch_submit_turn` already read the mode once
  at the top (Task 6 item 3); that binding is what `TurnDelegate::new` receives. A live re-read
  would let a mid-turn `session/setMode` reach a child spawned later in the same turn — turn-scoped
  immutability broken through the one door §7 does not watch. **A test asserts it:** a mid-turn
  `setMode(Plan)` followed by a `task` spawn in the same turn produces a child that still writes.

> **This task opens the file hooks.md §10 records as an open gap — `delegate.rs` never calls
> `Agent::set_tool_hooks`, so a child runs on `NoToolHooks` and its `PostCompact` is inert, with
> the trigger recorded as *"the next subagents pass"*. DO NOT FIX IT HERE.** A different
> subsystem's gap repaired in passing, by an agent briefed on modes, with no hook test in this
> plan's suite, is how an untested fix lands. Amendment 4 records that the trigger has fired and
> hands it back. A task that fixes it anyway is a plan violation even if it works.

**Tests first:** a `Plan`-mode parent's child denies a `write` and the denial text names the mode;
the stack order is `NoAsk` outermost (asserted by the fold an inner `Ask` takes); the child's log
contains **zero** `PermissionModeChanged` events; and an `Ask`-mode parent's child behaves exactly
as it does today, asserted by comparing appended event sequences against the pre-task behaviour.

**Gate:** `cargo nextest run -p hephaestus-server`;
`cargo clippy -p hephaestus-server --all-targets -- -D warnings`.

**Done:** `git diff --stat` shows `crates/server/src/delegate.rs` and the one `TurnDelegate::new`
call site in `crates/server/src/dispatch.rs` — **and nothing else** — and the completion note
states that `Agent::set_tool_hooks` is still **not** called there.

---

# Part IV — the clients

## Task 8: `web/` — the partitions, the counts, and the journal row

**LANDED 2026-09-19, commit `67db8ce`** (with Task 5). `JOURNAL_TABLE` +1 key with the pending-pair collapse as a real fold (`findPendingModeChange`), `SHOWN_JOURNAL_COUNT` 14 → 15 with `HIDDEN_JOURNAL_COUNT` unchanged at 22, `SLOT_BOUND` 16 → 17 and the sum 22 → 23, `JOURNAL_ROLE` `"ignored"` in the trace pane. web 1087 → 1099. **The `NOT_PORTED` row this task's packet named did not exist yet to update** — there was no mode-shaped `TUI_KEY_AFFORDANCES` member before Task 9/10, and the task said so rather than inventing an affordance ahead of the task that owns it.

**Files:** `web/src/runtime/methods.ts`, `web/src/runtime/methods.test.ts`,
`web/src/projection/chat.ts`, `web/src/projection/chat.test.ts`.

This is the task that clears the two `tsc` errors Task 5 deliberately left standing.

- **`methods.ts`**: `session/setMode` joins **`SLOT_BOUND`** (`:66`), not `CONTROL`. The file's own
  rule at `:32-34` is that `CONTROL` exists *only* for the deadlock where the server blocks waiting
  on a client answer; nothing blocks on a mode change, so it takes `turn/compact`'s route. The
  bucketing comment must cite that rule rather than restating the choice.
  In `methods.test.ts`, the partition-arithmetic assertions (cited **by symbol** — the file is being
  edited by other work in flight and the line numbers move): `SLOT_BOUND.length` **16 → 17** and the
  sum **22 → 23**, with `CONTROL` and `NEVER` unchanged at **3 and 3**. **Review 1, finding H2:
  this plan first said "15 → 16 … `NEVER` 4", which was `b0aa7f7`'s value; another agent's
  `session/delete` re-bucketing (`NEVER → SLOT_BOUND`, landed 2026-09-19) moved it before this task
  will ever run. Re-derive all four off the tree and treat the numbers here as orientation only —
  the delta is +1 to `SLOT_BOUND` and +1 to the sum, and that is the only part this plan asserts.**
  The `it(...)` title carries the arithmetic and must be updated with the values, as the existing
  one does. The layer-1 walk needs either a step that drives the new method or
  a named carve-out beside the existing five (`blob/get`, `turn/diff`, `turn/compact`,
  `skill/list`, `log/events`) — **drive it**, since it is a one-frame request with no fixture
  needs, and record the choice.
- **`chat.ts`**: `JOURNAL_TABLE` (`:488`) gains `permission_mode_changed: "shown"` (spec §13.1 Q4).
  The census at `:552` picks it up for free. The row renderer gains its arm.
  `chat.test.ts`: `SHOWN_JOURNAL_COUNT` 14 → 15 (verified against the working tree).
  **`HIDDEN_JOURNAL_COUNT` stays 22** — the task must not touch it, and the completion note says
  so, because the sum assertion beside it passes either way and a task that "fixed" both literals
  would leave the shown/hidden split wrong with a green suite. **If `concurrent-turns-plan.md`'s
  `child_detached` key landed first, both counts have already moved: re-derive** (see *Sequencing
  against concurrent-turns*).
- The rendered row reads `permission mode · ask → plan`, built from a **total record** over
  `PermissionMode` (Global Constraint 22) so a third arm is a `tsc` error. A `pending: true` event
  followed by its `pending: false` twin collapses to **one** row carrying the pending affordance
  (spec §5.3).

**Tests first:** the census (a missing or extra `JOURNAL_TABLE` key is a compile error, and the
runtime census is the belt); the three partition literals; the row's text for both directions; the
pending-pair collapse.

**Gate:** `npm --prefix web run check`.

**Done:** `npm --prefix web run check` is green for the first time since Task 5, and the completion
note names the two errors it cleared.

## Task 9: `web/` — the chip

**LANDED 2026-09-19, commit `12e62f6`.** The chip, the two folded `AppState` fields, the `set_mode` `AppEvent` and the `awaiting_set_mode` one-shot. `TUI_KEY_AFFORDANCES` 12 → 13, `PORTED` 34 → 35, the whole set 48 → 49; `methods.test.ts`'s layer-1 carve-out list 6 → 5 now that the method has a real caller. web 1099 → 1128.

**Files:** `web/src/ui/Composer.tsx`, a new `web/src/ui/ModeChip.tsx` (shaped on
`web/src/ui/ModelChip.tsx`), `web/src/ui/App.tsx` (the fold and the handler),
`web/src/notported/affordances.ts`, `web/src/notported/tables.ts`.

- The chip sits in the composer strip (`Composer.tsx:846`, `data-composer-strip`), **to the left of
  the model chip**, with a `data-mode-chip` attribute for Playwright (the `data-bench-toggle`
  precedent — an attribute hook, never scraped copy).
- **`--steel`, never `--heat`** — `ui-product-pass.md:48-49`, *"heat means happening/do, steel means
  where/what"*. **No animation** — `:135-137`, *"Nothing else moves."*
- Labels come from a total record over `PermissionMode`: `ask`, `plan`, and `plan · next turn`
  while `pending`. Lowercase mono, like the model chip. **A chip names the state it is in, not the
  action it performs** (spec §12.1's proposed rule; Amendment 8 adds it to the Copy section).
- The value is a **fold**: seeded from `SessionSummary.mode` on `SessionCreated`/`SessionResumed`,
  advanced by `PermissionModeChanged` off the stream. Not local state, not a request-response
  round trip the UI trusts — observability.md's pure-client-side-fold shape.
- The TUI affordance (Task 10) is registered here as a `key:` member of `TUI_KEY_AFFORDANCES`
  (`affordances.ts:28`) with its `PORTED` row (`tables.ts:45`). The generated half only covers
  slash commands, and spec §12.2 rules there is no slash command, so this half is hand-added — the
  `Exclude`/`Record` pair makes forgetting it a `tsc` error.

**Tests first:** the label total record; the fold (summary seed, then two events, then a `pending`
pair); the chip is absent when the session has no mode (`SessionSummary.mode == null`, spec §5.2) —
**rendering nothing, not rendering `ask`**, because `None` means "not loaded" and a chip that
guesses is a chip that lies; the `notported` partition invariants.

**Gate:** `npm --prefix web run check`.

**Done:** `git diff --stat` shows `web/src/` only.

## Task 10: `crates/tui` — the keybinding and the status segment

**LANDED 2026-09-19, commit `74aa73a`.** `KeyCode::BackTab`, the status segment (placed immediately after the turn state and therefore ahead of the heat gauge — Ruling P14's placement re-derived against the restyle rather than copied), `ChatItem::ModeChanged` with the same one-row collapse, and a new dated `docs/design/tui-crate.md` §14. tui 316 → 325. **One coordinator instruction was refused in favour of this task's own text and the refusal is recorded:** the brief asked for the help/shortcut overlay, and this task's file list and Done line exclude `crates/tui/src/command.rs` by name — so **`/help` still does not mention `Shift+Tab`**, and that is an open gap at closure (spec §0.2 (8)), not a decision.

**Files:** `crates/tui/src/screens/session.rs`, `crates/tui/src/render.rs`,
`crates/tui/src/app.rs` (the mode field on the client's session state).

- **`Shift+Tab` cycles the mode**, in the `match key.code` at
  `crates/tui/src/screens/session.rs:103` — **below** the four overlay guards (approval modal,
  sessions overlay, model picker, skills overlay), so it is inert while any is open.
  **Verify, do not assume, that `BackTab` reaches that match and is not consumed by
  `EditorAction::from_key` at `:114`**; if it is, say so and pick the binding with a written
  argument rather than silently moving the guard order. Two facts measured by review 1 to start
  from: `grep -rn BackTab crates/tui` is **empty** today, so nothing handles it yet; and crossterm
  delivers Shift+Tab as `KeyCode::BackTab` rather than `Tab` with a SHIFT modifier on most
  terminals, so the arm matches `KeyCode::BackTab` and does not test `key.modifiers`.
- **No `Command` variant.** `crates/tui/src/command.rs`, `crates/tui/tests/web_parity.rs` and
  `web/src/notported/tui-commands.generated.ts` are **untouched**, and the completion note states
  that as three zeros — it is the measured saving spec §12.2 claims.
- **The status segment.** `render::status_line` gains one parameter and its **one** call site in
  `screens/session.rs` gains one argument. Rendered **immediately after the turn state**, **dim**
  (the accent belongs to the model), and **only when the mode is not `Ask`** — a default mode costs
  zero columns. **Cited by symbol on purpose (review 1, L1): `render.rs` is being rewritten by
  other work in flight — `status_line` has already moved `:1643` → `:1706` and a new `theme.rs`
  has appeared — so every `render.rs` line number in this plan and in the spec is orientation
  only. Re-locate the symbols, and re-check the dim/accent convention against whatever the theme
  refactor landed before copying it.**
- The client's mode comes from `SessionSummary.mode` and then from `PermissionModeChanged` on the
  stream, the same fold the web client does.

**Tests first:** the existing `status_line` tests (find them by name — `status_line_idle_…`,
`status_line_running_…`, `status_line_before_a_session_…`, `status_line_renders_a_hot_heat_gauge…`;
their line numbers have already moved) extended with a mode case and a no-mode case asserting the segment is **absent** in `Ask`; the
keybinding dispatches only when no overlay is open (one case per overlay); the fold.

**Gate:** `cargo nextest run -p hephaestus-tui`;
`cargo clippy -p hephaestus-tui --all-targets -- -D warnings`.

**Done:** `git diff --stat` shows `crates/tui/src` only — **not** `crates/tui/tests`, and not
`crates/tui/src/command.rs`.

---

# Part V — proof and closure

## Task 11: end-to-end, and the claude-code regression as a measurement

**LANDED 2026-09-20, commit `26aead5`.** `crates/server/tests/permission_modes_e2e.rs`, **nine tests** (five over a bare `.handle()` topology, four over a real `serve()` pipe pair, because a mid-turn `session/setMode` is only reachable through `ControlInbox::classify_mid_turn`). Spec §11 gains the measurement-to-test mapping table. **Two premises in the pre-registered text were corrected at implementation rather than worked around** — `SessionStore::resume` refuses a closed session outright, so the durability claim is measured by reopening a fresh `Server`/`SessionStore` on the same file; and §9's lattice commutation is a claim about decision **kind**, so the test compares kinds and excludes the documented M6 asymmetry cell by name (spec §0.2 (6)).

**Files:** `crates/server/tests/permission_modes_e2e.rs` (new).

The layer-3 suite, and **measurement (2) is the point of it** (spec §0.1, §11).

- **The regression table.** `touch x`, `rm -rf x`, `echo pwned > src/main.rs`, `PATH=. cat x`,
  **`git diff --output=src/main.rs`** and **`cargo test`** — each submitted as a real `bash` call in
  a `Plan`-mode session, each producing `ToolResult { outcome: Synthetic { reason: Denied } }` at
  its declared slot. **The last two are review 1's, and they are the point of the table now:** the
  first four are denied by the allowlist (rule b), those two by `PLAN_SAFE_COMMANDS` (rule c), and
  the test **labels which rule denied each row**, because the whole finding is that the first
  mechanism did not cover the second pair. **The test still asserts the mechanism, not the
  outcome**: it includes an assertion that `MUTATING_TOOLS` does **not** contain `"bash"`, so a
  later carve-out that reaches the denials by banning the tool **fails this test**. Its doc comment
  carries `claude-code/CHANGELOG.md:1013` — the shipped plan mode in which `touch` and `rm`
  auto-ran — plus the 2026-09-19 review finding, and says in those words that measurement (2)'s
  original claim was falsified before implementation and what replaced it.
- A `Plan`-mode session where an allowlisted `bash` line (`git status`, and `git log`) **runs**,
  proving the mode is not a blanket shell ban (Global Constraint 20's positive half).
- The mode surviving `session/close` → `session/resume` in a fresh `SessionStore`.
- A mid-turn `session/setMode` answered `pending: true`, the running turn's decisions unchanged,
  and exactly two `PermissionModeChanged` events by the next turn's first step.
- A pending `ApprovalRequested` that outlives a mode change: the approval resolves normally and the
  gate's appended event sequence is **byte-identical** to the same run with no mode change (spec
  §7.2).
- **A cancelled pending change does not apply** (spec §6.2 Ruling P9a): mid-turn `setMode(Plan)`,
  then `setMode(Ask)`, then the next turn — which runs in `Ask` and writes.
- **A child spawned after a mid-turn `setMode` inherits the turn's CAPTURED mode, not the new one**
  (spec §9's subagents row, Task 7): mid-turn `setMode(Plan)`, then a `task` call in the same turn,
  whose child still writes.
- The mode × hooks commutation lattice (spec §9): `PermissionMode` (2) × `PolicyDecision` (3) ×
  `HookNarrowing` (3), asserting composition order cannot change the outcome. This is the assertion
  spec §9's hooks row says replaces a sentence.

**Gate:** `cargo nextest run -p hephaestus-server`.

**Done:** every assertion in spec §0.1 measurements (2) and (5) has a named test, and the
completion note maps each measurement to its test name.

## Task 12: the Playwright spec and the scripted-daemon fixture

**LANDED 2026-09-19, commit `33afb84`.** `web/tests/e2e/permission-modes.spec.ts`, **written and NOT RUN** — Global Constraint 23 forbids Playwright to every task in this plan, and the coordinator's batch-end `npm --prefix web run e2e` is where it is owed. Its denial case is `test.fixme`d with a ready body; **the reason it was fixmed no longer holds** (Task 6 landed the `ModePolicy` composition), so it is now enable-able and is deliberately not claimed as passing. This task amended its own text in the same commit: the filename, the "popover" copy that predates Task 9's two-arm toggle, and the "the scripted daemon gains a handler" line (it already had one, for free, the day Task 4 landed).

**Files:** `web/tests/e2e/permission-modes.spec.ts` (new).

**Amended at implementation (2026-09-19), two corrections and one deferral, none of them a
reopening of the ruling:**

1. **Filename.** This task's own text named `web/tests/mode.spec.ts`; every existing spec in
   this suite (`hooks.spec.ts`, `session-delete.spec.ts`, `subagent.spec.ts`, …) lives under
   `web/tests/e2e/`, and there is no `web/tests/*.spec.ts` outside that directory — the plan's
   own filename was never going to be picked up by `playwright.config.ts`'s test-match glob.
   Corrected to `web/tests/e2e/permission-modes.spec.ts`, no `scripted_daemon.rs` change: Task
   4's `dispatch_set_mode` (`crates/server/src/dispatch.rs`) reads and appends through
   `self.store()` alone, no `AgentIngredients` call and no IO beyond the append every method
   already performs (its own doc, Global Constraint 4), and `Request::SetMode` maps to
   `Capability::Sessions` (`crates/protocol/src/request.rs:315`), served in BOTH
   `Capabilities::v1_without_loop` and `v1_with_controls` (`crates/protocol/src/rpc.rs`) — so
   `session/setMode` already answers against a `--plan`-mode `QueueIngredients` daemon (or
   `--echo`) with zero fixture work. "The scripted daemon gains a `session/setMode` handler" is
   corrected here: it already had one, for free, the day Task 4 landed.
2. **Interaction shape.** "click → popover → pick `plan`" is corrected to what Task 9 actually
   shipped (`web/src/ui/ModeChip.tsx`'s own header doc): a two-arm enum needs no roster to pick
   from, so the chip is a plain `<button data-mode-chip data-mode={mode}>` whose click (or
   Enter/Space) asks the reducer's `set_mode` case for the OTHER arm directly — no popover, no
   intermediate list.
3. **The denial assertion is deferred, not dropped.** "a `write` in the scripted turn shows the
   denial" needs the server-side `ModePolicy` (Task 6) composed into `dispatch_submit_turn`
   (Task 6/11) — not landed as of this task. Asserting it now would either pass for the wrong
   reason (nothing yet narrows the decision) or fail permanently until Task 6 lands. The spec
   carries this case as `test.fixme(...)`, body written against `web/tests/plans/write-file.json`
   (reused, not a new fixture) and a comment naming "enabled by Task 6/11" — flip to `test(...)`
   once that task composes `ModePolicy` into the real gate.

The spec drives: chip reads `ask` on a cold-loaded session; click → `session/setMode` →
`Response::ModeSet` → chip reads `plan`; the `permission_mode_changed` transcript row appears
with the right copy (`ui/Transcript.tsx`'s `permissionModeChangedText`); `page.reload()` →
`SessionSummary.mode` refolds the SAME session (the `--continue` default, `pickResumeTarget`) →
chip still reads `plan`; toggle back → `ask`. All addressed by `data-mode-chip`/`data-mode`/
`data-chat-kind="permission_mode_changed"`, never by scraped copy.

**Gate:** `npm --prefix web run check`. No `scripted_daemon.rs` change landed, so no
`cargo test -p hephaestus-gateway --example scripted_daemon` run is owed by this task's own
diff — the coordinator's standing note about that gate (CLAUDE.md, 2026-09-04) applies to a
change this task did not make. **This task does not run Playwright** (Global Constraint 23); the
coordinator runs `npm --prefix web run e2e` once per pipeline.

**Done:** the spec file exists at `web/tests/e2e/permission-modes.spec.ts` and is registered; the
denial case is `test.fixme`d with its enabling task named in the comment.

## Task 13: documentation closure, the amendments, and the experiment record

**LANDED 2026-09-20** — this commit. Executed as specced: **no code file is touched and no `cargo` or `npm` command was run**; every number below is read off the tree or off the ten implementation commits' own messages.

**Files:** the ten amendment targets below, plus `docs/experiments/README.md`.

Applies **every** amendment except two, and the two exceptions are named rather than discovered:
**Amendment 5** was applied by Task 4 in its own file (see its note), and **Amendment 9's first
half** — the new experiments row — was applied by the spec pass on 2026-09-19 and is **verified,
not re-applied** (a task that appends a second **Permission modes** row has duplicated it).
Records the experiment result. Documentation only: **no code file is touched and no `cargo`
command is run** beyond the read-only census commands the measurement list names.

The result block is appended to the **Permission modes** row already standing in
`docs/experiments/README.md` — first confirmed byte-identical to spec §14 — and must carry, each
measured against the tree at closure rather than asserted:

1. **The census as deltas** — every row of spec §8's table, with the absolutes read off the tree at
   landing time. Any value that came out other than predicted is named as a **falsified
   sub-prediction**, not smoothed over. The six-forced-line prediction (Task 4) and the
   zero-lines-in-`orchestrator.rs`/`step.rs`/`turn.rs`/`dispatch.rs` claim (Task 2) are the two
   that matter most: the first is a repeat of a prediction this repo has now got wrong twice and
   right once, and the second **is** half 1 of the hypothesis.
2. **`git diff --stat` over the six paths spec §8's last row names**, proving the zeros.
3. **Measurement (2)'s result** — the regression table, which rule denied each row, and whether
   `MUTATING_TOOLS` stayed free of `bash`. **The write-up must lead with the falsification, not
   bury it:** the original "no mode-specific carve-out at all" claim died at review on 2026-09-19,
   and rule (c) is what replaced it. A measurement that reports only the green table has hidden its
   own result.
4. **Measurement (3)'s result** — `auto_edit_would_be_a_no_op` passing, i.e. `AutoEdit` is still a
   no-op and the refusal still stands, with the re-aimed alarm text quoted (spec §0.1 (3)).
5. **Measurement (4)'s result** — the byte count of mode-prelude content in an all-`Ask` session,
   which must be **0**.
6. **Measurement (6) is OWED, not delivered.** The outcome half needs N ≥ 15 paired tasks of
   ordinary use on one named model, and the pre-registered default is **removal of the `Plan` arm**.
   The row says so rather than implying the item is finished — todo.md §0.1's standing, adopted.
7. **Which of spec §13.1's five coordinator defaults are still unratified** at closure. None is
   promoted to a settled ruling by having shipped.

**Gate:** `python3 scripts/check_boundaries.py`.

---

## After Task 13

**Filled in at closure, 2026-09-20.** Each bullet below was written before implementation; each
now carries what actually happened to it.

- **`AutoEdit` has an alarm, not a backlog entry.** `auto_edit_would_be_a_no_op` fails the day the
  policy starts asking about writes, and that failure is the trigger firing.
- **`bypass` stays refused** until the **Scored evals** row needs unattended runs, and lands as a
  run posture with a sandbox precondition — never as a fourth clickable arm.
- **`PLAN_SAFE_COMMANDS` is a second list that must track `AllowlistPolicy::v1()`.** Task 2's
  partition test is what makes drift a failure rather than a silent plan-mode widening, and the
  standing cost is recorded in spec §13.1 Q3 rather than left for whoever next edits the
  allowlist.
- **Spec §13.1 Q1's step-boundary refinement** is the largest deferred piece, with a named,
  countable trigger (one `pending` mode outliving two follow-ups).
- **hooks.md §10's `delegate.rs` gap** has a fired trigger and still no owner (Amendment 4). It is
  not this plan's, and Task 7 was told so in writing.
- **Measurement (6) is owed**, on the same standing as todo's completion-rate number and
  observability's outcome half.

**What closure adds to that list — the state of each, measured:**

1. **`auto_edit_would_be_a_no_op` is green.** `AllowlistPolicy::v1().decide` still returns `Allow`
   unconditionally for `write` and `edit`, and the re-aimed alarm text ships verbatim (spec §0.2
   (4)). The refusal stands on both grounds.
2. **`bypass` is still refused**, untouched by this pass; its trigger (the **Scored evals** row's
   unattended runs) has not fired.
3. **`PLAN_SAFE_COMMANDS` exists, and so does its partition test** — over `AllowlistPolicy::v1()`'s
   `allowed` set *and* its `subcommands` map, in `crates/core/src/policy.rs`. The standing cost is
   recorded at spec §13.1 Q3, which is **still unratified**, and §0.2's regression table now shows
   the two rows that only rule (c) denies. That is the concrete price of the ruling, available to a
   maintainer deciding whether to keep it.
4. **Spec §13.1 Q1's step-boundary refinement is still the largest deferred piece**, and its trigger
   (one `pending` mode outliving two follow-ups) has produced **no observation** — the mid-turn path
   exists and is tested, but nobody has used it in anger.
5. **hooks.md §10's `delegate.rs` gap is still open, still unowned, and its trigger has now fired
   twice** — once when Task 7 opened the file, and once in the record: Task 7's own commit says so,
   and the gap's own named test is unmodified and still passing, which is the proof it is still
   there.
6. **Measurement (6) is owed**, unchanged.

**And three things this plan did not know it would owe:**

7. **The Playwright spec is unrun.** `web/tests/e2e/permission-modes.spec.ts` is written against the
   chip Task 9 shipped, and its `test.fixme`d denial case is now **enable-able** because Task 6
   landed the `ModePolicy` composition it was waiting on. Owed to the coordinator's batch-end
   `npm --prefix web run e2e`.
8. **`/help` in `crates/tui/src/command.rs` does not mention `Shift+Tab`.** Task 10's own exclusion
   (no `Command` variant, no `command.rs` in the diff) is what keeps `web_parity.rs` and
   `tui-commands.generated.ts` untouched, and the copy gap is its cost. A later pass that adds the
   line must not add a `Command` variant to do it.
9. **`crates/tui` now has an exhaustive `JournalEvent` match** (`trace_stats.rs`, since
   observability, 2026-09-04) as well as an exhaustive `Response` match. Every future `JournalEvent`
   variant costs that crate a forced arm. This plan's §8 forced-line survey missed it and measured
   7 where it predicted 6; the next spec that predicts a `crates/tui` line count should start from
   this sentence.

---

## Amendments this plan requires

Each names a target and its replacement or addition. **Task 13 applies them, with exactly one
exception**: Amendment 5 is applied by **Task 4**, the task that opens that file and adds the
method the comment must name. Any task that trips over any of the others must cite it rather than
working around it.

***APPLIED 2026-09-20 by Task 13 — all eleven, and the two exceptions the task text names are
honoured: Amendment 5 was applied by Task 4 in `crates/protocol/src/rpc.rs` (four methods becoming
six in the same edit that added the sixth), and Amendment 9's first half was VERIFIED rather than
re-applied — the standing **Permission modes** row in `docs/experiments/README.md` was diffed
against permission-modes.md §14 and is byte-identical, and the result block was appended to it
rather than a second row inserted.*** Two amendments name files this task's own brief did not
enumerate — Amendment 7 (`docs/design/compaction.md` §8.5) and Amendment 8
(`docs/plans/ui-product-pass.md` §Copy). Both were applied, because "apply every amendment in the
list" is the instruction the list exists to serve and neither file is in flight; the deviation is
recorded here rather than left as two silently unapplied rows. Each amendment below is marked with
what it became.

**Two are corrections this plan inherits rather than causes** (spec §2.3), listed first because
they are provenance repairs under CLAUDE.md's *"Constants cite provenance"* discipline applied to
prose, not consequences of this work.

### Amendment 1 — the `CODEX_PLAN_MODE_DEVELOPER_INSTRUCTIONS` provenance correction

***APPLIED 2026-09-20*** — `docs/design/todo.md`, the *"What it does not decide"* paragraph: the identifier corrected to `codexPlanModeDeveloperInstructions(browserToolsAvailable)` with its file:line, and the deferral marked answered by this spec.

`docs/design/todo.md:44` cites that identifier. It does not exist in the checked-out tree; the
symbol is a function, `codexPlanModeDeveloperInstructions(browserToolsAvailable)`, at
`t3code/apps/server/src/provider/CodexDeveloperInstructions.ts:24`. The claim the sentence makes
survives; the citation does not. The same line gains the note that the deferral it records is
answered by `docs/design/permission-modes.md`.

### Amendment 2 — the deepseek-harness "forbids" correction

***APPLIED 2026-09-20*** — `docs/design/todo.md`'s corpus table, the deepseek-harness row: which half of `reports/deepseek-harness.md:154` is load-bearing is now written down.

`docs/design/todo.md:163`'s row rests on `reports/deepseek-harness.md:154`, which says plan mode
keeps the identical catalog *"listing mutation tools it forbids purely to keep the request shape
stable."* The **catalog** half stands and is the half todo.md relies on; the **forbids** half is
contradicted by the current repo — *"Plan mode guides rather than restricts: every tool stays
available"* (`deepseek-harness/packages/plan/README.md:13`). The row notes which half is
load-bearing, so a later reader does not take this spec's much stricter §3.2 for a copy of
deepseek-harness's.

### Amendment 3 — `docs/design.md` 2.5 and 2.7

***APPLIED 2026-09-20*** — both cells gain a dated amendment paragraph in the file's own style.

2.5's rationale gains the mode decorator: the swappable policy is now also a **composable** one,
with two shipped decorators (`NoAsk`, `ModePolicy`) and the stack order ruled at
permission-modes.md §4.3. 2.7 gains the mode prelude as a named instance of *"content that changes
within a session enters as append-only user messages"* — the fourth, after skills, todo's
restatement and hook context.

### Amendment 4 — `docs/design/hooks.md` §4.1 and §10

***APPLIED 2026-09-20*** — §4.1 gains the effects-not-shape cross-reference **with the measurement attached** (0 forced `core` lines against hooks' 44), and §10's subagents row gains the fired-trigger note.

**§4.1** gains a cross-reference recording the scope of its own refusal: it declined the
`Policy`-decorator shape because *"a hook subprocess is a world-mutation"*, i.e. on grounds of
**effects**, and permission-modes.md §4.1 takes the decorator for a pure narrowing on exactly that
reading. Recorded whichever way the measurement goes, so §4.1's scope is written rather than
ambiguous.

**§10**'s subagents row reads *"Trigger: the next subagents pass, which owns that file."* It gains:
the trigger has **fired** — permission-modes-plan.md Task 7 opens `delegate.rs` — and the gap was
**deliberately not fixed** there, with the reason (no hook test in that plan's suite, and a
different subsystem's repair by an agent briefed on modes is how an untested fix lands). It is
handed back, still owned by subagents.

### Amendment 5 — `crates/protocol/src/rpc.rs:252` (**applied by Task 4, not Task 13**)

***APPLIED 2026-09-19 by Task 4 (`08f6d27`)*** — verified at closure, not re-applied.

`Capability::Sessions`' doc comment lists four methods. It has silently omitted `session/delete`
since that method landed (`crates/protocol/src/request.rs:300` maps it here) and now needs
`session/setMode`. Four → six. Applied in the same edit that adds the method, because a doc repair
deferred seven tasks leaves six trees in which the comment is wrong about a method that already
exists.

### Amendment 6 — `docs/design/subagents.md` §5

***APPLIED 2026-09-20*** — §5.3 gains the mode-inheritance ruling, the full stack order, and (per Amendment 11) `ChannelTurnDelegate` beside `TurnDelegate`.

Gains the mode-inheritance ruling (permission-modes.md §9), its provenance — claude-code shipped a
`mode` parameter on `Task` and **deprecated and ignored it** in favour of inheritance
(`claude-code/CHANGELOG.md:1048`) — and the full stack order
`NoAsk` → `ModePolicy` → `PinningPolicy` → `AllowlistPolicy`.

### Amendment 7 — `docs/design/compaction.md` §8.5

***APPLIED 2026-09-20*** — §8.5 gains the considered-and-declined record with its census trigger. *(This file is outside this task's enumerated brief; see the note above.)*

Gains the record that a third `ServerCompactionHooks::after` body was **considered and declined**
(permission-modes.md §9), with the census trigger that would land it — so the ruling's
*"do not invent a second hook"* is shown holding under a case that tested it, rather than only
asserted.

### Amendment 8 — `docs/plans/ui-product-pass.md` §Copy

***APPLIED 2026-09-20*** — one sentence, flagged as newly proposed rather than cited as pre-existing. *(This file is outside this task's enumerated brief; see the note above.)*

The Copy section (`:139-143`) carries four sentences and **no naming rule for chips** — checked,
not assumed. It gains one sentence: **a chip names the state it is in, not the action it
performs**, derived from the two chips that exist (the model chip names the model; the heat gauge
names the heat) and flagged as newly proposed by permission-modes.md §12.1 rather than cited as
pre-existing.

### Amendment 9 — `docs/experiments/README.md`

***HALF VERIFIED, HALF APPLIED, 2026-09-20*** — the **Permission modes** row was confirmed byte-identical to spec §14 by diff and the result block appended to it; the **Permission policies** row gained its adjacency sentence.

**Half of this amendment is already applied and Task 13 VERIFIES it rather than re-applying it.**
The new **Permission modes** row — permission-modes.md §14's text, byte-for-byte — was appended by
the spec pass itself, on 2026-09-19, immediately after the **Observability** row. Task 13 confirms
it is present and byte-identical to §14, and then **appends the result block to it**; a task that
inserts a second row has duplicated it.

**The half still to apply:** the existing **Permission policies** row gains one adjacency sentence
— the two are neighbours, and what separates them is that a mode **narrows** a policy while that
row **replaces** one. *(Cited by position rather than by line number: the table is appended to by
other work in flight, so a line citation goes stale. Find the row by its `| Permission policies |`
cell.)*

### Amendment 10 — `CLAUDE.md`

***APPLIED 2026-09-20*** — the deferred-capabilities paragraph gains the permission-modes block, and the `Seams` bullet on `Policy` + `Approver` names both decorators. **No crate-table row and no dispatch-thread IO entry were added**, and the block says so in as many words.

The deferred-capabilities paragraph gains the permission-modes block. The `Seams` bullet on
`Policy` + `Approver` gains `ModePolicy` beside `NoAsk`. **No crate-table row is added and no entry
is appended to the dispatch-thread IO list** — this item adds neither, and both zeros are stated in
the paragraph rather than left to be noticed, since a reader arriving from the hooks paragraph
would reasonably expect one of each.

### Amendment 11 — Task 7's own file list, and Amendment 6/permission-modes.md's "two call sites"

***APPLIED 2026-09-20*** — the owed prose this amendment flagged is now written: `docs/design/subagents.md` §5.3 and `docs/design/permission-modes.md` §9's subagents row both name `ChannelTurnDelegate` and the three call sites.

**Correction found at Task 7's own implementation, not by review.** Task 7's text (and
permission-modes.md's own row on subagents inheritance) says `TurnDelegate::new` "gains an
eleventh [parameter], and its **two** call sites change with it" — written when `TurnDelegate` was
the only `Delegate` a turn could get. concurrent-turns-plan.md Task 3, landed the same day, added a
SECOND, independent delegate for a threaded turn's blocking child, `ChannelTurnDelegate`
(`crates/server/src/delegate.rs`), with its own `new` and its own policy-wrapping site in
`ChannelTurnDelegate::run` — a type `docs/design/subagents.md` and `docs/design/permission-modes.md`
do not name anywhere (grepped: zero hits for `ChannelTurnDelegate` in either). Left unwired, a
`Plan`-mode parent's child spawned from a THREADED turn would not inherit the mode at all — the
exact one-tool escape §9's inheritance ruling exists to close, reopened through a door the plan
text did not know existed yet.

**What Task 7 does instead:** both delegates' `run` methods call one shared helper,
`wrap_child_mode_policy` (`crates/server/src/delegate.rs`), that builds
`NoAsk::new(Box::new(ModePolicy::new(parent_mode, inner)))` — so the two cannot independently
drift the way two hand-written copies of the same four-line wrap could. `ChannelTurnDelegate::new`
gains a `parent_mode: PermissionMode` parameter alongside `TurnDelegate::new`'s eleventh, and its
one production call site (`crates/server/src/dispatch.rs`'s `spawn_turn_thread` closure) is
threaded with the SAME captured `mode` `wrap_mode_policy` already uses one line above it — so
`git diff --stat` on this task shows the two files Task 7 named, not a third, even though the
parameter count inside `dispatch.rs` is now three call sites deep (`TurnDelegate::new` production
+ `ChannelTurnDelegate::new` production + `TurnDelegate::new`'s own test constructor in
`delegate.rs`), not the two the plan's text predicted.

`docs/design/subagents.md` §5.3/§9 and `docs/design/permission-modes.md`'s own subagents row
should gain `ChannelTurnDelegate` beside `TurnDelegate` wherever they say "the child's policy" or
name `TurnDelegate::new`'s two call sites — recorded here as owed prose, not applied in this pass
(this task's own scope is `crates/server/src/delegate.rs` and dispatch.rs's call sites, not a
second open-file pass over two spec documents already carrying five coordinator defaults awaiting
ratification).

---

## Open questions this plan does not answer

**Carried forward unchanged at closure, 2026-09-20 — every one of them is still open, and none was
answered by having shipped.** Spec §13.1's five coordinator defaults are all **unratified**; §13.2's
Q1 (plan mode's output home depends on todo's survival), Q2 (`MUTATING_TOOLS` vs
`Tool::side_effect_free()`), Q4 (hooks.md §10's `delegate.rs` gap — trigger fired, still no owner)
and Q5 (telling a resumed client that a `pending` change was dropped) are all untouched by
implementation. The one thing closure changes is the **evidence available for Q3**: §0.2's regression
table now shows, in a test, the two rows that only `PLAN_SAFE_COMMANDS` denies.

- **Spec §13.1 Q3 is the one to look at first.** Review 1 reversed its original ruling on evidence
  (`git diff --output=<file>` and `cargo test` are allowlisted and both change the world), and the
  replacement — rule (c) plus `PLAN_SAFE_COMMANDS` — is a coordinator default, not a maintainer
  decision. The alternative, written out in that section, is to keep the allowlist un-narrowed and
  **relabel** plan mode's promise honestly. **Ratifying the alternative deletes one constant, one
  function, two regression rows and two sentences of prelude copy — cheap to reverse, and cheaper
  now than after the mode ships with a false promise on the chip.**
- **Spec §13.1's five defaults** are the maintainer's to ratify. This plan implements them; Task 13
  records which are still unratified at closure.
- **Spec §13.2 Q1** — plan mode's output home depends on the `todo` tool surviving its own
  experiment, whose pre-registered default is removal. Jointly owned; neither spec can answer it.
- **Spec §13.2 Q2** — `MUTATING_TOOLS` is a name list where a `Tool::side_effect_free()`
  declaration belongs, and taking it would put a policy fact on a tool trait that tools-crate.md §1
  says holds no policy. Which rule gives is a maintainer question.
- **Spec §13.2 Q5** — whether a resumed client should be told that a `pending` mode change was
  dropped. A UX question with no obvious cheap answer, and this plan ships the silent behaviour.
