# Implementation Plan — subagents (the `Delegate` seam, the `task` tool, the child card)

**Status: COMPLETE — 2026-09-03, with one measurement owed and named.** All twelve tasks landed
(Tasks 1–5, 7 and 10 in `10b972d`; Tasks 6 and 8 in `058fb23`; Task 9 in `e6e3329`; Task 11's
Playwright pair and its `scripted_daemon --subagents` fixture on top of it; Task 12 — this
closure). **Every amendment is applied or verified.** Amendments 1, 3, 4, 6, 7 and 9 were written
in Task 12 (design.md 3.3 and 2.9, events-crate.md §10 Q5, CLAUDE.md, server-crate.md §6.4.4,
web-client.md §9); Amendment 2's *fix* landed early — `AgentIngredients::catalog()` by
mcp-plan.md Task 11, extended by this plan's Task 6, with the drift test Constraint 18 requires —
and Task 12 wrote its consequential edit into server-crate.md §7, which had never named the seam
at all; Amendment 5 is the experiments README row's split plus its **Result block**. **Amendment 8
is raised, not applied, by ruling** — mcp.md is a concurrent sibling's file and §10's own rule is
that every shared file is the closure task's to touch — and Task 12 **verified** that mcp.md §10's
Interactions table and its §13 Q7 already carry subagents.md §12.1's ruling in substance, adopted
on mcp's own side at cross-review; this plan touched `mcp.md` by zero lines. Amendment 6's two
negative checks were **checked rather than assumed**: CLAUDE.md's crate-graph table gains no row
and no cell change (no new crate), and `AGENTS.md` gains no hard rule.

**The one thing owed, stated here rather than left to a reader to discover.** Task 11's
`web/tests/e2e/subagent.spec.ts` (two tests) has **not been observed green**. It is blocked
outside this plan: the concurrent mcp-plan.md Task 14 has regenerated
`web/src/wire/generated/kinds.ts` with a 34th journal kind (`mcp_server_observed`) while
`web/src/projection/chat.ts`'s `JOURNAL_TABLE` does not yet carry its row, so that module's
load-time `census(...)` throws, the web bundle never boots, and both tests fail at
`[data-conn]` before reaching any subagent assertion. Nothing in `web/tests/` or `crates/` was
changed to work around it. The server-side equivalent of every fact those two tests assert **is**
proven — `crates/server/tests/subagents_e2e.rs` (2) and `subagents_controls_e2e.rs` (4) — so what
is owed is measurement (2)'s client half, not the mechanism. The result — including the census
read as a delta at both ends, Constraints 2/3 asserted rather than assumed, **one falsified
sub-prediction** (`crates/cli/` was predicted to change by zero lines and changed by 9), and the
half of the hypothesis that is **unanswerable by construction** and was **not** softened into a
pending item — is the Subagents row of
[docs/experiments/README.md](../experiments/README.md).

Executable by implementer subagents working test-first. **Twelve tasks** in dependency order;
each is self-contained given the Global Constraints plus that task's own text, and each is
independently re-launchable from a partially-built tree. The tree compiles and
`cargo test --workspace` is green **after every task**, not only at the end.

Spec: **[docs/design/subagents.md](../design/subagents.md)** (2026-09-01) — **authoritative**.
Its rulings are decided; this plan sequences them and does not re-open them. Where implementing
one surfaces a contradiction with a sibling spec, it goes in
[Amendments this plan requires](#amendments-this-plan-requires) rather than being patched
silently.

Parent decision records: **[docs/design.md](../design.md)** 2.9 (the deferral this lifts by
half), 2.5 (pluggable `Policy`), 3.3 (the tool catalog — Amendment 1);
**[docs/design/events-crate.md](../design/events-crate.md)** §10 Q5 (the vocabulary reservation
this cashes); **[docs/design/gui.md](../design/gui.md)** §3.2, §3.6, §9 Q4 (the concurrency
trigger). Siblings, all merged and shipped:
[server-crate.md](../design/server-crate.md) §2.3, §6.1, §6.4 (the single most-cited section);
[core-crate.md](../design/core-crate.md) §2, §5.1, §6;
[tools-crate.md](../design/tools-crate.md) §1;
[sandbox-crate.md](../design/sandbox-crate.md) (the honesty doctrine);
[diffs.md](../design/diffs.md) (the closest form precedent — a subsystem specced, planned and
measured against a pre-registered version prediction);
[web-client.md](../design/web-client.md) §3.3, §5.1, §9, §10.4.

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the **Subagents** row, whose hypothesis
this plan splits rather than claims to answer whole (subagents.md §0.1, Amendment 5). **Task 12
records that measurement.**

Form precedent: [diffs-plan.md](diffs-plan.md) — a subsystem landing across `core`, `server` and
`web` with a pre-registered constant accounting and a named amendment list.

---

## Preconditions on the sibling pipelines

This plan is **last** in the wave's recommended implementation order. It cites seams the earlier
specs land, and they are named here rather than assumed.

**Revised after cross-review, 2026-09-01.** No sibling is a *hard* blocker — every row degrades to
a no-op — but three rows are now **compose-with** rather than "nothing," because this plan lands
sixth and the seams it touches already exist by then.

| Precondition | Owner | What breaks without it | Hard blocker? |
|---|---|---|---|
| **No task requires a sibling's code to exist**, but three tasks must **extend** what a sibling landed rather than declare it fresh (Task 6, and Task 8's two setters) | mcp, compaction | Redeclaring a landed seam, or dropping a setter the parent gets | **No** |
| `AgentIngredients::catalog()` exists — defaulted, overridden by `LiveIngredients` to return `catalog_with(features)` for configured servers, and already the single read site ([mcp.md](../design/mcp.md) §2.5, mcp-plan.md Task 11) | mcp | Task 6 **extends** it (appends `task` when the feature is on, composing with mcp's override) instead of declaring it. mcp's plan states the same contract from its side. If mcp has not landed, Task 6 declares it and says so | No |
| `Agent::set_mcp` and a live `&dyn McpOperations` on `LiveIngredients` ([mcp.md](../design/mcp.md) §2.5) | mcp | Task 8's child would get `NoMcpServers` while advertising the proxy tools — proxy calls answer `NotConfigured` instead of the ruled inherit-and-`NoAsk`-deny (subagents.md §12.1) | No |
| `tools::catalog_with(features)` exists and holds the single fixed order for conditional tools ([mcp.md](../design/mcp.md) §2.5) | mcp | Nothing here. **This plan does not touch `crates/tools/` at all** — `task` lives in `core` (subagents.md §1.1, §12.1) and never claims a position in that list. mcp.md §10 predicted a collision that does not exist, and **mcp's own cross-review struck the `task` slot it had reserved inside `catalog_with`'s fixed order**; `task` is pushed in `core::ingredients::build_agent_parts` (Task 5) | No |
| `Policy::remember` and the pin store ([mcp.md](../design/mcp.md) §6.5) | mcp | Nothing here. Task 2's `NoAsk` implements `remember` as an explicit no-op with a comment (a child can never reach `AllowAlways`), which compiles whether or not the method exists yet — it is defaulted. If mcp lands first, Task 2 adds the explicit impl; if not, Task 2's `NoAsk` has nothing to override and Task 12 records that | No |
| `AllowlistPolicy`'s special-cased names ([mcp.md](../design/mcp.md) §6.2) | mcp | Nothing here. **This plan adds no arm** — `AllowlistPolicy` already returns `Allow` for every non-`bash` name, which is the right answer for `task` (subagents.md §12.1) | No |
| `ToolContext`'s field set | mcp / skills | Nothing here. **This plan adds no field** — subagents.md §8.1 rules a `ToolContext` seam structurally unusable, since `Tool::execute` runs on a scoped worker thread | No |
| Compaction's readiness/budget/passes, `SessionConfig::context_window`, and its `CompactionHooks` seam ([compaction.md](../design/compaction.md) §4.7, §8.1) | compaction | **This plan consumes no hook and adds no exemption** — a child is a session and whatever fires in a parent's turn fires in a child's (subagents.md §12.2 contract 1) — but Task 8 must *carry them across*: the child's `SessionConfig` comes from the same `ingredients.build(…)` path as the parent's (`context_window` populated, not defaulted to `None`) and the child's `Agent` gets the same `CompactionHooks` implementor the parent's does. A hand-rolled child config would make compaction.md §8.4 item 1 false in practice while this plan claims it is true by construction. compaction.md §8.4 item 3 asks this plan to price its threading assumption; subagents.md §12.2 does, and the answer is that §4.7 holds unchanged because §2.2 adds no concurrency | No |
| Whatever moves `SCHEMA_VERSION` / `PROTOCOL_VERSION` first | compaction, mcp, skills, memory, todo | Constraint 14 is phrased as a delta precisely so a sibling's correct bump does not falsify this plan's prediction | No |

**The one thing this plan asks of a sibling, and it asks it of mcp:** run Task 6's test
(*the `Preamble`'s tools are exactly the tools `Agent::new` is built with*) against the with-MCP
catalog too. It is the only thing that catches a tool advertised but unresolvable, and mcp's two
proxy tools are the second population it protects.

---

## What this plan owns

**Exactly one thing: switching on design.md 2.9, in its nested-blocking form.**

**Not in scope, by ruling, and a task that seems to need one is a plan defect to raise rather
than a scope to reinterpret:**

- **No background children, no second thread, no concurrency of any kind.** subagents.md §2.2,
  §2.4. A task that adds a `thread::spawn`, an `Arc<Mutex<_>>`, or a second
  `rusqlite::Connection` has contradicted the spec's central ruling. **Stop and report.**
- **No second SQLite file, no second `SessionStore`.** subagents.md §3.
- **No forked children.** subagents.md §4.4.
- **No new protocol method, notification, capability, `ErrorData` variant, `JournalEvent`
  variant, or surface variant.** subagents.md §11 predicts every census constant unchanged. A
  task that believes it needs one has found a spec defect. **Stop and report.**
- **No agent-definition file format** (`subagent_type`, frontmatter, markdown agent files).
  subagents.md §7.2.
- **No child approvals.** subagents.md §5.3. A task that makes `ChannelApprover` reachable from a
  child has reversed the spec's hardest ruling.
- **No roster panel.** subagents.md §10.1.
- **No new external Rust dependency, and no `check_boundaries.py` row changes at all.**
  subagents.md §1.1.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**
Code comments cite these by number, as `core`'s, `gateway`'s and `vcs`'s do.

### Inherited — preconditions, not suggestions

1. **No async runtime.** No `tokio`, `async-std`, `futures`, transitively included. The child's
   turn is a synchronous call on the dispatch thread.
2. **No new thread, anywhere.** `Server::handle` still spawns none (server-crate.md's purity
   contract, as amended for syscalls by diffs-plan Constraint 7). The daemon still runs three
   threads plus one reader/writer pair per connection, and Task 12 asserts it.
3. **`SessionStore` stays the single writer, with exactly one `rusqlite::Connection`.**
   server-crate.md §2.3, §6.1. Task 12 asserts the connection count.
4. **No `HashMap`/`HashSet` anywhere iteration order can reach an event, a serialized value, or a
   rendered string.** `Vec`/`BTreeMap`.
5. **The closed surface is untouched.** `SurfaceEvent::VARIANTS` stays 5; `project()` continues
   to ignore every `JournalEvent`. No task may add a surface variant (CLAUDE.md's stop
   condition).
6. **Every child tool call passes `core::orchestrator::gate`.** CLAUDE.md's Global Constraint 18
   — "no `tool.execute` is reachable without a preceding `Policy::decide`" — is not weakened,
   special-cased, or routed around for a child. The child's `Agent` is an ordinary `Agent`.
7. **Paired results.** Every call an `AssistantMessage` declares gets exactly one `ToolResult` at
   its declared slot — including a `task` call refused for depth, refused for budget, or whose
   child aborted (subagents.md §7.4).
8. **Honesty states are values, never errors.** `Delegate::run` returns a `DelegateResult`, never
   a `Result`. `sandbox::confine`'s exact shape (CLAUDE.md, Seams).
9. **No exhaustive match gets a `_` arm** — on `ChildOutcome`, `DelegateRefusal`,
   `PolicyDecision`, `TurnEndReason`, `JournalEvent`, `Response`, `ErrorData`, `Request`.
10. **Constants cite provenance.** Every subagent limit carries a `PROVENANCE:` comment naming
    the concrete peer-harness default it came from, and `crates/core/src/config.rs`'s
    `every_constant_has_a_provenance_comment` `include_str!` test covers any that land there.
11. **Lints.** `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]`, edition 2024, default
    `cargo fmt`.
12. **Test-first**, inline `#[cfg(test)] mod tests` unless the task says otherwise (end-to-end
    suites live in `crates/*/tests/`).
13. **Amend in the same commit.** When behaviour differs from what a spec says, the spec changes
    in that commit or the change does not land.

### Specific to this plan

14. **NO VERSION CONSTANT MOVES — measured as a DELTA over this plan, not as an absolute value.**
    `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION` and `server::DB_SCHEMA_VERSION` each
    end this plan at whatever value they held when Task 1 began. This plan is **last** in the
    wave's recommended order (compaction → todo → skills → memory → mcp → subagents) and
    **several** siblings ahead of it bump `SCHEMA_VERSION` and `PROTOCOL_VERSION` — mcp.md §8
    alone adds a `JournalEvent` variant — so Task 1's first act is to **record the three values as
    they stand** and Task 12 asserts they are unchanged **against that recording, never against a
    literal**. This is the plan's central falsifiable claim (subagents.md §11.1). A task that
    bumps one has either found a spec defect or made a mistake, and either way it **stops and
    reports** rather than bumping. A task that writes an absolute assertion has broken this
    constraint even if it happens to pass on the day it is written.
15. **`crates/events/` and `crates/protocol/` change by ZERO lines.** So do `crates/tools/`,
    `crates/providers/`, `crates/sandbox/`, `crates/vcs/`, `crates/gateway/` (non-example),
    `crates/tui/` and `crates/cli/`. Task 12 proves each with `git diff --stat`. **`crates/tui/`
    is the one most likely to be falsified** — diffs.md predicted zero there and got 23, because
    exhaustive `Response`/`ErrorData` matches forced arms. This plan adds no variant to any enum
    the TUI matches, so zero is the prediction; if it moves, record it as a falsified
    sub-prediction rather than smoothing it.
16. **`web/src/wire/generated/**` is NOT regenerated and does not change.** No Rust wire type
    moves, so the drift test stays green throughout without a codegen run. A task that finds the
    drift test red has violated Constraint 14 or 15.
17. **The `[subagents]` table defaults to `enabled = false`.** Every existing session's
    `Preamble` stays byte-identical, and `cargo test --workspace` passes with the feature off at
    every task. The tests that exercise it turn it on explicitly.
18. **The two catalog read sites must agree, and a test says so.** Amendment 2. A task that adds
    `task` to one and not the other has shipped a tool the model can call and the agent cannot
    resolve.
19. **The child's policy is a decorator over the parent's, never a replacement.** No task may
    name `AllowlistPolicy` inside the delegation path (subagents.md §5.3, §12.1 contract 2).
20. **The child's output is framed as data.** The result header's injection framing
    (subagents.md §7.3) and the `task` tool's `prompt_snippet` both carry it; neither is
    optional decoration.

---

# Part I — `core`: the seam, the policy, the tool (no `server`, no wire, no version move)

Tasks 1–5 add machinery nothing reaches yet. `cargo test --workspace` stays green throughout;
`NoDelegate` is the only implementor and it refuses everything.

## Task 1: `core::delegate` — the seam and its vocabulary

**Files:** `crates/core/src/delegate.rs` (new), `crates/core/src/lib.rs`.

subagents.md §8.2 verbatim: the `Delegate` trait (`begin` + `run`), `DelegateRequest`,
`DelegateResult`, `DelegateRefusal`, and `NoDelegate`.

`ChildOutcome` is **imported from `events`**, not redeclared — `core` already depends on `events`,
so unlike `vcs`/`server`'s `VcsStatus` pair there is no boundary reason for a second copy, and a
second copy would need a census test to stay honest. State that in a module comment, because the
`vcs_map.rs` precedent makes redeclaring look like the house style.

`run` is **total**: it returns `DelegateResult`, never a `Result`. `begin` returns
`Result<SessionId, DelegateRefusal>` because a refusal genuinely means no child exists, which is a
different fact than "a child ran and failed" — Constraint 8 governs outcomes, not preconditions.

`NoDelegate::begin` returns `DelegateRefusal::Unavailable { detail }` with a sentence a model can
act on ("this server does not run subagents"), never a panic and never a silent empty result.

**Also in this task, and it takes one line:** record the current values of
`events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION` and `server::DB_SCHEMA_VERSION` in the
completion note, **together with the commit sha they were read at**. Constraint 14 is a delta and
Task 12 needs the baseline, mechanically re-readable rather than retyped.

**And the census baseline the later tasks compare against (added at cross-review, 2026-09-01):**
record `hephaestus_core::catalog().len()` and the `Preamble` tool list a provider-less
`AgentIngredients` authors at this commit. Five pipelines land built-ins ahead of this one, so
"the catalog is N and becomes N+1" and "no existing session's `Preamble` changes" are both claims
about *this* baseline, not about the six-tool v1 catalog. Tasks 5, 6 and 8 read N from it.

**Tests first:** `NoDelegate` refuses `begin` and its `run` is unreachable (assert by making it
`unreachable!()` with a comment citing `UnknownTool`'s precedent, and by having no test call it);
`DelegateRefusal` renders each variant to a distinct actionable string; the module names no type
from `server` (it cannot — the dependency runs `server -> core` — stated so a reader knows why the
refusal carries `String` rather than a `StoreError`).

**Done:** `cargo test --workspace` green; `python3 scripts/check_boundaries.py` green with no row
edited.

## Task 2: `core::policy::NoAsk` — the child's policy decorator

**Files:** `crates/core/src/policy.rs`.

subagents.md §5.3. `pub struct NoAsk(Box<dyn Policy>)` with `Policy::decide` passing `Allow` and
`Deny` through untouched and mapping `Ask { summary }` to `Deny { reason }` carrying the summary
verbatim inside a sentence that says *what would have been asked and why nobody could be asked*.

The doc comment carries §5.2's three blockers in one sentence each, because the next reader's
first question is "why can't a child just ask?" and the answer must be at the type, not only in
the spec.

**Constraint 19 is this task's whole point:** `NoAsk` must not name `AllowlistPolicy`, must not
inspect the wrapped policy's type, and must work over any `Box<dyn Policy>` — including a test
double that always `Ask`s.

**If [mcp.md](../design/mcp.md) §6.5's `Policy::remember` has already landed**, `NoAsk` gains an
explicit `remember` that is a **no-op with a comment**, not a forwarding call: a child can never
reach `ApprovalDecision::AllowAlways` (that is the whole of §5.3), so a forwarding impl would be
unreachable code, and events-crate.md §10 Q9 already ruled that "an untestable branch is worse
than that hypothetical." Pins flow **down** into a child through the wrapped policy and never
**up** out of one — subagents.md §12.1's ruling, which is the answer mcp.md §10's last row and
§13 Q7 ask this spec for. If `remember` has not landed, `NoAsk` overrides nothing and Task 12
records which.

**Tests first:** over a stub policy returning each of the three decisions in turn, `NoAsk` returns
`Allow`/`Deny`/`Deny`; the mapped `Deny`'s reason **contains the original summary text verbatim**
(a substring assertion, so the wrapping prose can change without breaking the contract that the
text survives); wrapping twice is idempotent; `NoAsk(AllowlistPolicy::v1())` allows `git status`
and denies `npm install` (the two ends of subagents.md §5.3's named capability loss, as a test
rather than a paragraph).

**Done:** `grep -c 'AllowlistPolicy' ` over `NoAsk`'s own impl block is 0.

## Task 3: `core::task_tool` — the `Tool` impl the model sees

**Files:** `crates/core/src/task_tool.rs` (new), `crates/core/src/lib.rs`,
`crates/core/src/config.rs`.

The `TaskTool` `Tool` impl: `name() == "task"`, `description()`, `input_schema()` exactly as
subagents.md §7.2 writes it (three properties, two required, `additionalProperties: false`),
`prompt_snippet()` carrying §7.3's injection framing, and `render_call`/`render_result` for the
two clients.

**`execute` is `unreachable!()`**, with the same comment shape `UnknownTool` carries
(`crates/core/src/dispatch.rs:105-114`): a `task` call never reaches `start_call`, because
`step.rs` routes it inline (Task 4). Cite `UnknownTool` by file and line so the pattern reads as
deliberate.

`config.rs` gains `TASK_TOOL_NAME` — the single source of the string, so `step.rs`'s routing check
and the tool's own `name()` cannot drift.

`render_call(args)` renders the `description`, never the `prompt` (a card titled with four
kilobytes is subagents.md §7.2's named failure). `render_result` renders the header line and the
first line of the body. Both must not panic on malformed args (the `Tool` trait's own rule).

**Tests first:** the schema round-trips and rejects an unknown property; `render_call` on
`{"description":"x"}` with no `prompt` does not panic; `render_call` never contains the prompt
text; `prompt_snippet` contains the framing sentence; `name()` equals `config::TASK_TOOL_NAME`.

**Done:** `cargo test --workspace` green; nothing yet references `TaskTool` from a catalog.

## Task 4: `core::turn`/`core::step` — `set_delegate` and the inline dispatch branch

**Files:** `crates/core/src/turn.rs`, `crates/core/src/step.rs`, `crates/core/src/dispatch.rs`.

**This is the task that changes the loop, and it is the riskiest in Part I.**

`turn.rs`: `Agent` gains `delegate: Option<&'a mut dyn Delegate>` and
`pub fn set_delegate(&mut self, delegate: &'a mut dyn Delegate)`. **`Agent::new`'s signature is
untouched**, so every existing constructor call site compiles unchanged — the `set_controls`
precedent (server-crate.md §6.4.5c) copied exactly.

`step.rs`: `run_step` gains a `delegate: Option<&mut dyn Delegate>` parameter and the branch
subagents.md §8.3 diagrams. The `running: Vec<RunningCall>` becomes a
`pending: Vec<Pending>` where `Pending` is `Spawned(RunningCall) | Inline(ToolCallRef)`; the
existing `sort_by_key(slot)` and the slot-order join loop are preserved verbatim in shape.

`run_delegated` implements §8.3's five steps: `begin` → refusal records a paired `ToolFailure`
**with no `ChildSpawned`**; success appends `ChildSpawned { child, call }`, calls `run`, appends
`ChildSettled { child, outcome }`, then `record_result` through the ordinary eviction sequence.
The `ChildSpawned`/`ChildSettled` appends go through the **parent's** `sink` and nowhere else —
`Delegate` never touches the parent's log, which is the structural mirror of
`orchestrator::gate`'s `ApprovalRequested`/`ApprovalDecided` bracketing (cite it in a comment).

A `task` call arriving when `delegate` is `None` records `ToolFailure::failed` naming that this
server does not run subagents — **never** an unresolved-tool result, because the tool *was*
advertised and the model is owed a straight answer.

`speculation_safe` is **not** touched: `task` is not in its three-name list, so a `task` call can
never start before its `AssistantMessage` lands. Assert it as a test rather than trusting it.

**Tests first (all against `MemorySink` and a stub `Delegate`, no store):**
- a `task` call is never passed to `start_call` (stub `Tool` whose `execute` panics; the test
  passes only because it is never called);
- the parent's log after a successful child contains, in order: `ToolCallDispatched`,
  `ChildSpawned`, `ChildSettled`, `ToolResult` — and `ToolResult`'s slot equals the call's;
- a `DelegateRefusal` produces **no** `ChildSpawned` and exactly one `Failed` `ToolResult`
  (Constraint 7 at the refusal path — the gate's own `Deny` precedent);
- `ChildOutcome::Failed` and `::Aborted` each produce a `Failed` result, not an `Ok` one
  (subagents.md §7.4 — cite events-crate.md §9.4's "read a failed build as a success" argument in
  the test name);
- a batch of `[task@slot 0, bash@slot 1]` records both results, in slot order, with the `bash`
  thread joined after the inline call ran;
- a batch of `[bash@slot 0, task@slot 1]` likewise;
- an oversized child message goes through the eviction sequence exactly as an oversized `bash`
  output does (assert the `Shadow::Supersede` lands);
- `speculation_safe("task")` is false.

**Done:** `crates/core/src/orchestrator.rs`, `eviction.rs`, `recovery.rs`, `steering.rs` change by
**zero lines** (`git diff --stat` in the completion note); `cargo test --workspace` green.

## Task 5: `AgentConfig`'s `[subagents]` table, and the conditional catalog

**Files:** `crates/core/src/ingredients.rs`, `crates/core/src/config.rs`.

`AgentConfig` gains `#[serde(default)] pub subagents: SubagentConfig` with `enabled: bool`
(default **false**, Constraint 17), `max_depth: u32` (default 1) and `max_children_per_turn: u32`
(default 5) — each default function carrying subagents.md §6.1/§6.2's `PROVENANCE:` comment
verbatim, naming openclaw's `DEFAULT_SUBAGENT_MAX_SPAWN_DEPTH`, opencode's `subagent_depth`,
hermes's `max_spawn_depth`, and openclaw's 5-children cap — and saying explicitly that
`max_children_per_turn` is **not** a concurrency bound because there is no concurrency.

`build_agent_parts` pushes `Box::new(TaskTool)` onto the catalog when `cfg.subagents.enabled`.
A `depth`-aware variant is **not** built here: `build_agent_parts` does not know the session's
depth, and Task 8 is where the child's catalog is assembled.

**Tests first:** a TOML with no `[subagents]` table parses and yields `enabled: false` (the v1
file shape, unchanged — mirroring `toml_without_models_parses_and_resolves`); an explicit table
overrides each field; **catalog arithmetic as a delta, never as literals (revised after
cross-review, 2026-09-01):** `build_agent_parts` with the feature **off** returns a catalog of
length **N**, and with it **on** returns **N+1** whose **last** member is named `task` and whose
first N members are the off-catalog unchanged, in order. The test **computes N** from the
feature-off call in the same test body; it does not hard-code it. *(Derived, and context rather
than assertion: N was 6 when this plan was written, and is **8** by the time this plan runs —
todo and memory each append one built-in ahead of it — and more again when mcp servers are
configured, since `catalog_with` appends `mcp_search`/`mcp_call` too. Any literal here would be
wrong on landing.)* The provenance test still passes.

**Done:** `cargo test --workspace` green with `enabled` defaulting false; `crates/tools/` unchanged.

---

# Part II — `server`: the implementation (still no wire, still no version move)

## Task 6: `AgentIngredients::catalog()` — **extending** the seam, not declaring it

**Files:** `crates/server/src/dispatch.rs`.

Amendment 2. **Revised after cross-review, 2026-09-01: mcp lands this method, this task extends
it.** mcp-plan.md's own text is explicit — *"if subagents-plan.md has already landed this method,
extend it rather than redeclaring it; if it has not, this task owns it and subagents extends it"* —
and in the endorsed order mcp is **fifth** and this plan is **sixth**, so by the time Task 6 runs
the method **already exists**: defaulted on `AgentIngredients` returning `hephaestus_core::catalog()`,
overridden by `LiveIngredients` to return `catalog_with(features)` when MCP servers are configured,
and already called by `finish_create_session` for both the `Preamble` snapshot and
`assemble_system_prompt`. The latent two-read-site defect Amendment 2 names is therefore **already
repaired** when this task starts.

**What this task changes, and it is a delta:** `LiveIngredients::catalog()` additionally appends
`task` when `cfg.subagents.enabled`, **composing with** mcp's override rather than replacing it —
so a daemon with MCP servers configured *and* subagents on returns the MCP proxies **and** `task`
from one call. `task` is appended last, after whatever `catalog_with` returned; it claims no
position inside `catalog_with`'s fixed order. Per mcp's own cross-review fix, **`catalog_with` no
longer reserves a `task` slot** — that reservation was mcp's misreading of this spec and is struck
on its side; `task` is pushed in `core::ingredients::build_agent_parts` (Task 5) and enters
`server` only through this method, exactly as subagents.md §12.1 rules.

**If Task 6 finds no `catalog()` on `AgentIngredients`**, mcp has not landed and this task owns
declaring it in the shape mcp-plan.md Task 11 specifies (defaulted method returning
`hephaestus_core::catalog()`; `NoProvidersConfigured`, `RediscoveringNoProviders` and
`EchoIngredients` need no edit; `finish_create_session` calls it instead of the free function),
then applies the delta above. Say in the completion note **which of the two it found**, the way
mcp-plan.md asks its own task to.

**Tests first, and the first one is the point of the task:**
- **the `Preamble`'s `tools` snapshot names exactly the tools `Agent::new` is built with**, for a
  `LiveIngredients` with subagents on and with it off — Constraint 18, as one test that would have
  caught the latent drift before either plan existed;
- **and with MCP servers configured as well as subagents on**, the same assertion holds and the
  snapshot contains the MCP proxy tools **and** `task` — the composition test, which is the one
  neither plan can write alone;
- `EchoIngredients` and both provider-less ingredients author a `Preamble` **byte-identical to
  the one they author on the commit before Task 1** — captured as a golden at Task 1 and compared,
  rather than pinned to a literal tool count, so the "no existing session changes" claim survives
  the siblings that added built-ins ahead of this plan;
- a session created with subagents on has a `Preamble` whose tool list is exactly the
  subagents-off list **plus `task` at the end** (N+1 over N, both read in the test — *derived:
  N is 8 with no MCP servers configured by the time this plan runs, 10 with the two proxies; a
  literal would be wrong*), and its system prompt contains the `task` snippet.

**Done:** `git diff --stat` shows `crates/server/src/dispatch.rs` only; `cargo test --workspace`
green.

## Task 7: the `emit` share

**Files:** `crates/server/src/dispatch.rs`.

subagents.md §8.4(b). `StoreSink::emit` becomes
`Rc<RefCell<&'a mut dyn FnMut(ServerMessage)>>`, promoted the way plan Task 5 promoted `store`,
`subs` and `connections` — and `dispatch_submit_turn`/`finish_create_session` wrap `emit` into the
share and unwrap it back the same way, with `unwrap_turn_share`.

`flush_appended` takes the emit borrow **last**, after the store borrow has been dropped, and
never holds it across one — Constraint 9's discipline extended to a fourth field. Say so in the
field's doc, next to the existing three.

**This task changes no behaviour.** It is a pure refactor whose whole justification is Task 8, and
that is exactly why it is its own task: a behaviour-preserving borrow change is reviewable, and
mixed into Task 8 it would not be.

**Tests first:** every existing `dispatch.rs` and `streaming_e2e.rs` test passes **byte for byte
unchanged** — the frame sequences pinned by `crates/server/tests/streaming_e2e.rs` are the
assertion that this refactor is invisible. Add one new test: two sequential `StoreSink`s over the
same shares (not yet nested — Task 8 nests them) each emit their own session's events to the same
collector.

**Done:** `streaming_e2e.rs` unchanged (`git diff --stat`); no `RefCell` borrow panic under
`cargo test --workspace`.

## Task 8: `server::delegate` — the `Delegate` implementation

**Files:** `crates/server/src/delegate.rs` (new), `crates/server/src/dispatch.rs`,
`crates/server/src/lib.rs`.

**The expensive task.** subagents.md §8.4(c)–(e).

`TurnDelegate` holds the four shares, `&dyn AgentIngredients`, `&dyn CoreClock`, the parent id,
`depth`, a `spawned` counter, and the `SubagentConfig`. Built inside `dispatch_submit_turn`
alongside the existing `LiveControls`/`ChannelApprover` construction, handed to
`agent.set_delegate(&mut …)`, and dropped with the same block — so `unwrap_turn_share`'s
`Rc::try_unwrap` stays total.

`begin`:
1. depth = walk `session_summary(parent).parent` up the chain (opencode's exact mechanism), refuse
   `DepthExceeded` at the cap;
2. refuse `BudgetExceeded` when `spawned >= max_children_per_turn`;
3. resolve the model through `resolve_profile` — an unknown one refuses `UnknownModel` carrying
   `resolve_profile`'s own already-actionable string, not a rewritten one;
4. `store.create_session(cwd, model, Some(ParentLink { session: parent, at }), None)`;
5. author the child's `Preamble` through `core::session::author_preamble` +
   `ingredients.catalog()`, **with `task` removed when the child would be at `max_depth`**
   (enforcement by absence, subagents.md §6.1);
6. `spawned += 1`.

`run`: build a second `StoreSink` over the same four shares for the child session; build a
`core::Agent` with `NoAsk(policy)` and `DenyingApprover`; set `DelegatedControls` (Task 9);
**wire the inherited seams below**; `run_turn(TurnId(0), TurnTrigger::UserInput, brief)`; read the
child's final `AssistantMessage` text back out of the child's own log; map `TurnEndReason` →
`ChildOutcome` (`Completed→Completed`, `Error→Failed`, `MaxSteps→Failed`, `Aborted→Aborted`) —
exhaustive, no `_`.

**The child's `Agent` is built with every setter `dispatch_submit_turn` uses for the parent, not
only the two this plan introduces (revised after cross-review, 2026-09-01).** A setter the parent
gets and the child does not is a silent capability difference, and two siblings landing ahead of
this plan each add one:

- **`Agent::set_mcp(&mut self, mcp: &dyn McpOperations)`** ([mcp.md](../design/mcp.md) §2.5,
  called beside `set_controls` in `dispatch_submit_turn`). subagents.md §12.1 rules that *a child
  inherits the parent's whole tool catalog, MCP proxy tools included*, wrapped in `NoAsk` — so the
  child must be handed the **same** `&dyn McpOperations` the parent was. Without `set_mcp` the
  child falls back to `NoMcpServers` and every proxy call reports `McpStatus::NotConfigured`,
  which is a *wrong* answer rather than a denial: the tool is in the child's advertised catalog
  (Task 6), so the model is told "no MCP servers are configured" in a workspace where they are.
  The ruled behaviour is that a call the parent could make, the child can make; a call that would
  have prompted collapses to `NoAsk`'s deny-carrying-the-summary. If mcp has not landed, this
  bullet is a no-op and Task 12 records that it was.
- **Compaction's wiring.** [compaction.md](../design/compaction.md) §8.4 item 1 rules that *a
  child session compacts its own log* — its own readiness, its own budget, its own passes. That is
  free only if the child's `SessionConfig` is the one `build_agent_parts`/`ingredients.build(…)`
  authors, **`context_window` included** (compaction.md's new `[models.<name>]` field, reaching
  `core` as `SessionConfig::context_window: Option<u32>`). Take the child's parts from the same
  `ingredients.build(cwd, model)` path the parent's come from and hand the resulting
  `SessionConfig` to the child's `Agent` — never a hand-rolled default, which would silently give
  every child `None` (no window ⇒ no readiness ⇒ a child that never compacts and dies on a
  provider overflow instead). Likewise set whatever `CompactionHooks` implementor
  `dispatch_submit_turn` sets for the parent (`ServerCompactionHooks`, compaction.md §8.1) — the
  child is a session and the hook fires for it as for any other. This plan still **consumes no
  hook and adds no exemption**; it only refuses to drop one on the floor.

**Tests first, and two of them are the point of the task:**
- **the nested sinks do not panic**: a scripted parent turn issuing a `task` call, against a real
  in-memory `SessionStore`, completes — the `RefCell` borrow proof (subagents.md §3.2). Assert it
  under a child that appends many events, not one;
- **the store holds exactly one `rusqlite::Connection` throughout** and both sessions' events are
  in the same file, queryable by `session/list`;
- the child's `SessionStarted` carries `parent: Some(ParentLink { session: <parent>, at })` and
  `at` is the parent `Seq` that will hold `ChildSpawned`;
- a second `task` call in the same turn increments `spawned`; the sixth refuses `BudgetExceeded`;
- a child at `max_depth` gets the **same tool list its parent would get with subagents off** —
  N tools, no `task`, computed in the test rather than written as a literal (*derived: 8 with no
  MCP servers configured by the time this plan runs*) — and its system prompt has no `task`
  snippet;
- **the child's MCP access is the parent's**: with a `LiveIngredients` holding configured servers,
  the child's catalog contains the proxy tools and an `mcp_search` issued by the child returns the
  parent's roster, **not** `McpStatus::NotConfigured` — the `set_mcp` proof (subagents.md §12.1).
  Paired with: a child MCP call that would have prompted is denied by `NoAsk` **with the summary
  text intact**, and emits zero `approval/request` frames;
- **the child's `SessionConfig` is the built one**: its `context_window` equals the parent's for
  the same model (`Some(_)` when the profile declares one), so compaction.md §8.4 item 1's "a
  child compacts its own log" is true by construction. Assert the field, not a compaction run —
  a full child compaction is compaction's own suite, not this one's;
- an unknown `model` refuses with `resolve_profile`'s verbatim string;
- the child's policy denies `npm install` and allows `git status` **without any approval
  notification being emitted** (assert on the frame collector: zero `approval/request` frames —
  subagents.md §5.3, as a wire-level assertion rather than a code reading);
- a child whose turn ends `Error` yields `ChildOutcome::Failed` and the parent's `ToolResult` is
  `Failed`;
- `turn/diff` on the parent's turn includes a file the **child** wrote (subagents.md §12.3, as a
  test rather than a paragraph).

**Done:** `cargo test --workspace` green; `grep -c 'thread::spawn\|Arc<Mutex' crates/server/src/delegate.rs`
is 0; `crates/core/` changed by zero lines in this task.

## Task 9: `DelegatedControls` — interrupt, steer, subscribe during a child

**Files:** `crates/server/src/controls.rs`, `crates/server/src/delegate.rs`.

subagents.md §9. A `TurnControls` implementor that polls the same `Rc<RefCell<ControlInbox>>` the
parent's `LiveControls` does — so `classify_mid_turn` keeps serving `initialize` and
`stream/subscribe` at the child's step boundaries — and **re-latches everything it consumes that
belongs to the parent**:

- `Interrupt` / `Disconnected`: returned to the child (ending the child's turn `Aborted`) **and**
  pushed back onto `inbox.latched`, so the parent's next boundary poll ends the parent too.
- `Steer`: **not** returned to the child. Pushed straight back onto `latched`, reaching the
  parent's `SteeringQueues` at the parent's next boundary through the ordinary path.

`ControlInbox::begin_turn`/`end_turn` are **not** made re-entrant and the turn context stays the
parent's — which is only safe because Task 8 guarantees no child approval is ever announced.
Assert that coupling in a comment on `begin_turn`, so a future reader who lifts §5.3 sees what
else must change.

**Tests first:**
- one `turn/interrupt` during a child produces: one ack, `ChildSettled { Aborted }`, a `Failed`
  `task` result, and `TurnEnded { Aborted }` on the **parent** — in that order, pinned frame for
  frame in the style `streaming_e2e.rs` uses;
- a `turn/steer` during a child never reaches the child (assert the child's log has no
  `SteeringEnqueued`) and does reach the parent's queue at its next boundary, with its
  `Response::Steered` correlated as usual;
- a `stream/subscribe` for the **child** session, sent while the child is running, is served at
  the child's seam and the subscriber receives the child's remaining events live — the whole
  live-watch story, as a wire assertion;
- a client disconnect during a child aborts child then parent, both durably closed.

**Done:** `crates/core/` unchanged; the existing steering and interrupt suites pass byte for byte.

---

# Part III — the client, the proof, the record

## Task 10: `web/` — the child card

**Files:** `web/src/projection/chat.ts`, `web/src/ui/` (the tool-card component and the
transcript), `web/src/runtime/store.ts`, `web/src/ui/Sidebar*`.

subagents.md §10.1. `JOURNAL_TABLE`'s `child_spawned` and `child_settled` flip `"hidden"` →
`"shown"`. `ChildSpawned` projects onto the **existing** `task` tool card by its `call` id — not
as a second `ChatItem` — carrying the description, the child session id, and a status dot;
`ChildSettled` updates the dot.

A "watch" control issues `stream/subscribe` for the child and switches the transcript. The
transcript component needs **no** changes: a child is a real session.

The sidebar filters `summary.parent !== null` out of the default list, with a toggle. No
`session/list` change, no `HiddenFilter`, no `SessionHidden` append (subagents.md §10.1's named
rejection).

The projection stays pure — no React, no IO, no `fetch` (web-client-plan.md's own constraint,
enforced by `check_boundaries.py`'s web half). `"task"` needs no entry in
`web/src/runtime/methods.ts`: it is a tool name, not a protocol method, and the partition covers
`Request::METHODS` only. **State that in the completion note**, because "a new thing the model can
do" reads like it should be in the partition and is not.

**Tests first (layer 1, no DOM):** the projection attaches `child_spawned` to the right tool card
and creates no orphan item; a `child_settled` with each `ChildOutcome` renders a distinct state;
a `child_spawned` whose `call` matches no card degrades to a standalone row rather than throwing
(a log from a build that logged the event and not the call is possible after a crash — subagents.md
§13 Q10); the sidebar predicate hides children and the toggle shows them.

**Done:** `npm --prefix web run check` green; `python3 scripts/check_boundaries.py` green;
`web/src/wire/generated/**` unchanged (Constraint 16).

## Task 11: the end-to-end proof

**Files:** `crates/gateway/examples/scripted_daemon.rs`, `web/tests/e2e/subagent.spec.ts`.

`scripted_daemon` gains a mode whose scripted provider issues a real `task` call on the parent's
first step and, **for the child session**, a scripted second script that emits one assistant
message and stops. This is the piece that makes the flow deterministic without a live provider;
it stays inside `gateway`'s existing `DEV_ALLOWED` row — **no boundary edit**.

`subagent.spec.ts` proves, against a real daemon with a real database:
1. the parent's tool card appears with the `description`;
2. the child row appears **with no request having been made** (asserted on the wire via the
   transport method-log observer — a statement about frames, not about React);
3. the card settles to `completed`;
4. the parent's transcript shows the inlined result containing the child's text **and** the
   framing header;
5. clicking "watch" subscribes to the child and renders the child's own transcript;
6. `session/list` contains both sessions and the sidebar shows one.

Plus the negative flow: a daemon with `[subagents] enabled = false` never advertises `task`, and
a scripted call to it produces one `Failed` result naming why (the Constraint 17 proof).

**Tests first:** the two flows above; `crates/tui/tests/web_parity.rs` unchanged; the
`PORTED`/`NOT_PORTED` `Exclude` proof still compiles.

**Done:** `npm --prefix web run e2e` green; the wire-side assertion in step 2 would fail if the
client fetched instead of reading the event.

## Task 12: documentation closure, the amendments, and the experiment record

**Files:** `docs/design.md`, `docs/design/events-crate.md`, `docs/design/server-crate.md`,
`docs/design/subagents.md`, `docs/design/web-client.md`, `CLAUDE.md`,
`docs/experiments/README.md`, `docs/plans/subagents-plan.md`.

Apply every amendment below. Then write the experiment result block for the **Subagents** row in
the form the existing blocks use, and it must answer subagents.md §0.1's measurement honestly —
**including the half it cannot answer**, named as unanswerable-by-construction rather than as a
pending item.

The measurements this task must actually run and record, not assert:

- `git diff --stat` proving `crates/events/`, `crates/protocol/`, `crates/tools/`,
  `crates/providers/`, `crates/sandbox/`, `crates/vcs/`, `crates/gateway/` (non-example),
  `crates/tui/` and `crates/cli/` changed by **zero lines** each. Constraint 15.
- Every census constant in subagents.md §11.1's table, read from the code rather than retyped —
  and recorded as a **delta against the value Task 1 wrote down**, never as a bare absolute.
- **The three version constants, as deltas (revised after cross-review, 2026-09-01).** Re-read
  `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION` and `server::DB_SCHEMA_VERSION` and
  assert each **equals the value Task 1 recorded in its completion note** — that is, *this plan's
  delta is zero on all three*. Capture the pair mechanically: the constant on the commit before
  Task 1 (`git show <base>:crates/events/src/lib.rs`, `…:crates/protocol/src/lib.rs`,
  `…:crates/server/src/store.rs`) against the same constant in the working tree, and assert
  equality of the two readings rather than of a reading and a literal. **No absolute assertion
  (`== 3`, `== 12`, `== 2`) may be written**: this plan lands **last**, after compaction, todo,
  skills, memory and mcp, several of which bump `SCHEMA_VERSION` and `PROTOCOL_VERSION` before
  Task 1 ever runs, so an absolute would be falsified by a sibling's *correct* behaviour and
  would measure nothing. This is Constraint 14 stated as the test that discharges it, and
  subagents.md §11.1's own form.
- `SurfaceEvent::VARIANTS == 5` and `surface_set_is_closed` unchanged.
- The daemon's thread count and the store's connection count (Constraints 2, 3).
- Which of subagents.md §13's ten open questions are closed and which are not. Q1 in particular
  cannot be closed without a week of use, and saying so is the answer.

**Done:** every citation in every amended section resolves; no spec section depends on an unruled
decision; subagents.md §0.1's prediction is answered item by item.

---

## After Task 12

- **gui.md §9 Q4's concurrent-turns pipeline** is now carrying two dependents rather than one:
  the GUI's "watch N agents at once," and subagents.md §2.4's background children. Whoever specs
  it should read subagents.md §2.3's benefit paragraph first — nested-blocking is currently
  *paying* for workspace safety, and concurrency stops paying.
- **subagents.md §13 Q1 (child approvals)** is the most likely first follow-up and is cheap: two
  `server`-local changes, zero protocol.
- **§13 Q10 (a `ChildSpawned` with no `ChildSettled` after a crash)** is the most likely first
  bug report, and it is a `server::recovery` change, not a client one.

---

## Amendments this plan requires

Each names a section and its replacement or addition. **Task 12 applies them**; any earlier task
that trips over one must cite it rather than working around it.

**Cross-checked against the sibling specs.** Amendment 2 is a defect that **predates this item**
and is raised here because this is the first change that would trip over it — the same standing
diffs-plan.md Amendment 5 took. Amendments 1 and 3–7 are this spec's own consequences.

### Amendment 1 — design.md 3.3 gains the `core`-owned `task` tool

**A delta edit over whatever 3.3 then says — never a replacement cell (revised after
cross-review, 2026-09-01).**

subagents.md §14 Amendment 1, applied as an **edit to the sentences this change concerns**. Two
siblings amend this same cell before this plan lands: **todo** (second in the wave — its
Amendment 1 states the rule for every editor after the first, not just the next one: the cell is
edited, never replaced, and each later editor composes over whatever clauses are already there,
because four plans reach this one cell; "whichever lands second" is not the instruction, whichever
lands at all after the first is, and no amendment may claim an ordinal) and **memory** (fourth —
a delta appending the `memory` tool beside the existing clauses, stating no total tool count).
Dropping a verbatim replacement cell here would silently revert both, which is the exact failure
their coordination note was written to prevent.

**What this plan adds to the cell, and nothing else:** one sentence naming `task`, with its two
reasons. It must **not** restate a total tool count, must **not** reintroduce "No todo tool"
(todo's own amendment retired that claim), and must **not** claim an ordinal position:

> **Plus one `core`-owned tool, `task`, advertised only when `[subagents] enabled`
> (subagents.md §7)** — it is not a `tools` tool because it needs an `EventSink`, which is exactly
> what `tools` is defined by not having, and because `Tool::execute` runs on a worker thread where
> an `EventSink` cannot go (subagents.md §8.1). Appended, never inserted; `hephaestus_tools`'
> own catalog is unchanged by this spec.

If Task 12 finds the cell still reading "Six tools … No todo tool", the wave has landed out of its
endorsed order and todo's closure task has not run: **stop and report** rather than editing around
it, because composing onto the wrong base is how the revert happens.

### Amendment 2 — the two catalog read sites (predates this plan)

**Conflict.** `finish_create_session` builds the `Preamble`'s tool snapshot and the system prompt
from `hephaestus_core::catalog()` (`crates/server/src/dispatch.rs`), while `dispatch_submit_turn`
builds the `Agent`'s tools from `self.ingredients.build(...)`. The two agree today only because
both bottom out in the same free function. Nothing tests that they agree, and the first
configuration-dependent catalog makes them able to disagree silently — advertising a tool the
agent cannot resolve, which reaches the model as `unknown tool: task`.

**Fix, landed by Task 6:** `AgentIngredients` gains a defaulted `catalog()`;
`finish_create_session` calls it. **Raised as a named amendment rather than fixed in passing**
because the defect is older than this item and because the test it brings —
*the `Preamble`'s tools are exactly the `Agent`'s tools* — is worth more than the fix.

**Consequential edit:** server-crate.md §7 ("Seams for `core`") gains `catalog()` in the
`AgentIngredients` description, noting it is defaulted so no existing implementor changed.

**Not a shared edit (checked at cross-review, 2026-09-01).** mcp-plan.md's Amendment 1 amends
**tools-crate.md §2.1**; this amendment amends **server-crate.md §7**. Different files, different
sentences — this plan makes no claim that the two are one edit, and mcp's side of that claim is
struck on its own plan. What *is* shared is the fix underneath, and mcp lands it first: by the
time Task 6 runs the method exists and Task 6 extends it (see Task 6). If Task 12 finds
server-crate.md §7 already naming `catalog()`, mcp's closure task got there first — add the
subagents clause beside it rather than restating the paragraph, and say so in the completion note.

### Amendment 3 — events-crate.md §10 Q5 is cashed

subagents.md §14 Amendment 3, applied verbatim. Q5 keeps its original text — deleting it would
erase the record of a reservation that turned out to be exactly right — and gains the appended
paragraph recording that it cost `SCHEMA_VERSION` nothing, and that the same-file-versus-own-file
half it left open is now ruled in subagents.md §3.

### Amendment 4 — design.md 2.9's deferral is half lifted

subagents.md §14 Amendment 4, applied verbatim. The row's text gains the nested-blocking ruling
and the explicit statement that background children remain deferred behind gui.md §9 Q4.

### Amendment 5 — the experiments README row splits

subagents.md §14 Amendment 5, applied verbatim. **This is the amendment most likely to be
softened under pressure and must not be**: the row's second half ("beats single-context work on
parallelizable tasks") is not merely unmeasured, it is unmeasurable by what ships, and a result
block that implies otherwise would be the first dishonest one in this repo's record.

### Amendment 6 — CLAUDE.md's deferred list and crate-graph prose

**Strike this plan's own member from the list as it then stands (revised after cross-review,
2026-09-01)** — do not quote the list. When this plan was written the list read
"(subagents, MCP/extension protocol, skills, memory, todo tool, Linux sandboxing, shadow-summary
compaction)"; five of those seven are struck by the closure tasks of the five pipelines that land
ahead of this one, so a verbatim quote here would be stale on arrival and re-adding it would
un-graduate their capabilities. Task 12 removes **`subagents`, and only `subagents`**, from
whatever members remain, leaves the surrounding wording alone, and joins `subagents` to the
implemented-with-a-spec sentence beside TUI, GUI and diffs — with the background half explicitly
still deferred and the trigger named. The crate-graph table gains **no row** (no new crate) and no cell changes; say so
in the completion note, because a reader expecting a new row will look for one. `AGENTS.md` gains
no new hard rule.

### Amendment 7 — server-crate.md §6.4.4's rejection row gains a cross-reference

subagents.md §14 Amendment 7, applied verbatim. The "Rejected: run the turn on its own thread"
row now carries two decisions and should say so, so that lifting it is understood to lift both.

### Amendment 8 — mcp.md §10's Interactions table and §13 Q7

**Not a conflict; a prediction this spec answers.** mcp.md §10 was written concurrently and
predicted four shared seams with subagents. **Three of them dissolve** — subagents.md §12.1 has
the row-for-row answer — and the fourth (a child's MCP access and pins) is ruled there:
*a child inherits the parent's catalog and its pin store, may USE a pin, and can never CREATE one;
pins flow down, never up.*

**mcp.md's own §10 says every shared file is the closure task's to touch, so this amendment is
raised, not applied by this plan.** Text for the closure task to append to mcp.md §10, and to
resolve §13 Q7 against:

> *Answered 2026-09-01 by [subagents.md](subagents.md) §12.1. Three of the four predicted
> collisions do not exist: subagents' tool is named `task`, lives in `core` (not `tools`), enters
> through `AgentIngredients::catalog()` rather than `catalog_with(features)`, needs no
> `AllowlistPolicy` arm, and needs no `ToolContext` field — `Tool::execute` runs on a scoped
> worker thread, so a child-session seam there could never be used. `catalog_with`'s declaration
> order is uncontested and this spec's golden snapshot needs no second claimant. The fourth row
> is ruled: a child inherits the parent's catalog (MCP proxy tools included) and the parent's
> `Policy` including its pins, so it may exercise a pin; it can never create one, because
> `NoAsk` collapses every `Ask` before an `Approver` is consulted and `Policy::remember` is
> reachable only from the `AllowAlways` branch. The residual risk codex's shape creates is named
> and accepted in subagents.md §12.1, with §13 Q9 carrying the open half.*

### Amendment 9 — web-client.md §9's `NOT_PORTED` prose

The child card is a web-side affordance with no TUI counterpart — the same *reverse*-direction
asymmetry diffs.md §10 Q10 recorded for the diff panel, which §9's table does not model (it
enumerates TUI affordances the web lacks, not the converse). §9 gains one sentence naming the
child card alongside the diff panel as web-only, and pointing at subagents.md §13 Q7 for the
question of whether the TUI should gain one.

---

## Open questions this plan does not answer

subagents.md §13 carries ten. Four are named here because a task might be tempted to answer one
in passing, and must not:

- **Q1 (child approvals)** — Task 8 wires `NoAsk` and `DenyingApprover`. A task that makes
  `ChannelApprover` reachable from a child has reversed the spec's hardest ruling. Raise it.
- **Q2 (`TurnTrigger::Delegated`)** — Task 8 passes `TurnTrigger::UserInput` and Task 12 amends
  its doc. A task that adds a variant has bumped `SCHEMA_VERSION` (Constraint 14). Stop.
- **Q3 (per-child workspace snapshots)** — Task 8's `run` calls `Agent::run_turn` directly and
  captures nothing. A task that adds a `vcs::capture` around it has answered a deferred question
  and put a `git add -A` on the critical path twice per child.
- **Q10 (a `ChildSpawned` with no `ChildSettled` after a crash)** — Task 10 makes the client
  degrade gracefully. A task that adds a recovery rule for it has extended
  `server::recovery`'s ladder without a ruling. Raise it.
