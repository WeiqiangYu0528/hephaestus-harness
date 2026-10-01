# Todo tool — Design Spec

design.md 3.3 lists this as "*the first planned experiment*" and refuses it from the v1 catalog
in the same sentence: "*No todo tool (first planned experiment — deepagents' evals cut it)*".
[docs/experiments/README.md](../experiments/README.md)'s first row carries the hypothesis stub,
and it is a **skeptical** one — "*A planning tool must improve task completion or efficiency
enough to justify its permanent context cost. deepagents' evals led them to remove it.*" This is
the spec that turns that stub into something falsifiable, and it is written by an author who
expects the tool to be **removed**.

Parent decision records: **[design.md](../design.md)** — 1.7 (additions must earn their place,
citing this exact removal), 2.5 (the orchestrator choke point), 2.7 (cache-prefix stability, and
the append-only user-message rule for all dynamic content), 3.3 (the tool catalog), 3.4
(oversized output). Form precedent, and the closest structural one: **[diffs.md](diffs.md)** —
§4 (a `JournalEvent` mirror of state the UI needs), §4.3 (the sixth-surface-variant check), §7
(version accounting). Sibling specs: [tools-crate.md](tools-crate.md) (§1 the stateless-tool
contract, §5 the operations seam), [events-crate.md](events-crate.md) (§3 the closed surface, §4
journal events, §8.2 the schema version), [core-crate.md](core-crate.md) (the gate, the eviction
sequence), [web-client.md](web-client.md) (§3.3 total records, §9 `NOT_PORTED`, §10.4 the method
partition), [tui-crate.md](tui-crate.md) (§5 the chat-first presentation).

Evidence base: **`reports/`** — the ten harness deep-research reports one directory above this
repo — plus the repos themselves, read directly where a report summarises rather than quotes.

Status: agreed design, pre-implementation. Decided 2026-09-01.

---

## 0. What this document decides, and what it does not

| Question | Ruled in |
|---|---|
| Whether the tool is one call or a CRUD family, and what shape fits the stateless seam | §1 |
| The exact argument schema, and the three fields the corpus has that this does not | §2 |
| Closed enum or free string for `status` | §2.2 |
| Whether the tool echoes verbatim or validates, normalizes, and echoes the *accepted* list | §2.3 |
| Whether any field is server-merged and unforgeable by the model | §2.4 |
| How the list reaches the model, given the closed surface | §3 |
| The `JournalEvent` mirror: its shape, who appends it, and what it duplicates | §4 |
| How the list survives a compaction | §5 |
| What the web client renders, what the TUI does not, and why that is a decision | §6 |
| `SCHEMA_VERSION` / `PROTOCOL_VERSION` / `DB_SCHEMA_VERSION` impact | §7 |

**What it does not decide.** Plan mode (deepseek-harness's mode toggle, t3code's
`CODEX_PLAN_MODE_DEVELOPER_INSTRUCTIONS`) — a *policy* over the existing catalog, not a tool, and
a different experiment with a different hypothesis. *(Amended 2026-09-20,
[permission-modes.md](permission-modes.md) §2.3 / permission-modes-plan.md Amendment 1. **Two
changes, and the first is a provenance repair.** (i) `CODEX_PLAN_MODE_DEVELOPER_INSTRUCTIONS` does
not exist in the checked-out tree; the symbol is a **function**,
`codexPlanModeDeveloperInstructions(browserToolsAvailable)`, at
`t3code/apps/server/src/provider/CodexDeveloperInstructions.ts:24`. The claim this sentence makes
survives intact; only the citation changed. (ii) **The deferral is answered.** Plan mode shipped
2026-09-19/20 behind its own spec, and the sentence above turned out to be right about the
mechanism and to have understated how strongly: "a policy over the existing catalog" is not a
preference there but a structural consequence of the one-`Preamble`-per-session rule, and the
whole thing lands as a pure `Policy` **decorator** — `ModePolicy` beside `NoAsk` — with **zero**
forced call-site lines in `crates/core` and **zero** entries changed in `tools::catalog()`
(permission-modes.md §0.2). One thing that sentence did not anticipate: plan mode needed a
**second** list, `PLAN_SAFE_COMMANDS`, because two of `AllowlistPolicy::v1()`'s own entries
(`git diff --output=<file>`, `cargo test`) write the tree, so "a policy over the existing catalog"
was true of the tools and not of the shell.)* Goals or acceptance criteria as a separate
persistent structure (dcode's `/goal`, jcode's parallel `goals`/`plan` files) — §11 Q6. A
rubric-grading reviewer with read-only repo access (dcode's `ReliableRubricMiddleware`) — that is
the permission-policy experiment's neighbourhood, not this one. Anything about subagents
inheriting or being denied the tool (opencode's `todowrite: deny` default) — §10, raised as a
dependency, not ruled here.

### 0.1 The hypothesis, and what would falsify it

design.md 1.7 makes every capability beyond the v1 cut-line an experiment with a written
hypothesis. This one is unusual in the repo: **the pre-registered default outcome is removal**,
and the experiment exists to see whether the evidence overturns that.

> **Hypothesis.** On multi-step tasks, a write-whole-list todo tool improves task completion
> *without* increasing total input tokens per completed task by more than a stated margin.
>
> **The null, and it is the default.** deepagents deleted `TodoListMiddleware`, the `write_todos`
> tool and the `todos` LangGraph channel in 0.7.0 as a **breaking change**, which is the strongest
> form of "the evals said no" a library can express. pi never built one, on a stated design
> philosophy — "*they confuse models*" — and lists it among its documented subtractive omissions
> beside MCP, subagents and plan mode. claude-code, which invented the shape everyone copied, has
> **deprecated `TodoWrite` on its newest models** (Opus 4.8, Sonnet 5, Fable 5, Mythos 5) behind
> `CLAUDE_CODE_ENABLE_TODO_TOOLS=1`, along with the whole `TaskCreate`/`Get`/`Update`/`List`
> family. Three independent teams, two of whom shipped the tool first, and all three arrived at
> the same place. **If this experiment merely confirms them, that is a result, not a failure.**
>
> **Why it is worth running anyway, stated in one sentence so the reader can disagree with it.**
> Every one of those three verdicts was reached on a harness whose todo state lived *outside* the
> event log — deepagents' LangGraph channel, claude-code's session store, opencode's `TodoTable` —
> so none of them measured the version of the question this repo can actually ask: whether the
> cost changes when the list is an ordinary projection over an append-only log, and whether the
> *compaction* case (§5), which is where a plan is most likely to earn its keep, behaves
> differently when the survival mechanism is designed rather than hoped for.
>
> **Measurement.** Four numbers, all derivable from events the log **already carries** — no new
> metric vocabulary, which is itself part of the claim:
>
> 1. **The permanent tax, exactly.** The tool's `ToolSchemaSnapshot` plus its `prompt_snippet`
>    are in every session's one `Preamble`. Their token count is a single constant per build,
>    measured once against the real tokenizer, not estimated. This is the number deepagents
>    weighed and lost on, and it is the only number in this list that is knowable before a single
>    task is run.
> 2. **The variable tax.** The sum of every todo `ToolResult` body's tokens in a session (the
>    echo, §3.2), plus every re-injection `UserMessage`'s tokens (§5). Derivable by walking the
>    log; no instrumentation.
> 3. **The benefit, if any.** Over **N ≥ 20 paired multi-step tasks** — the same task list, the
>    same model, the same seed prompt, run once with the tool in the catalog and once without —
>    compare (a) completion rate (`TurnEnded { reason: Completed }` **and** the task's own
>    acceptance check passing, because a completed turn is not a completed task), (b) median
>    steps per task (`StepStarted` count), (c) median total input tokens per *completed* task
>    (`MetricSample::Tokens { input }`, summed). **Child sessions are excluded** — §10.1's ruling
>    keeps the tool out of a child's catalog, so a child in the sample would only add noise.
> 4. **The compaction case, separately.** The same comparison restricted to sessions that
>    compacted at least once, because §5 is the half of the design the corpus did not test.
>
> **The decision rule, pre-registered so it cannot be chosen after seeing the numbers.** Keep the
> tool only if, over the N paired tasks, the todo arm shows **either** a strictly higher
> completion rate, **or** an equal completion rate at a median total-input-token cost no more than
> **10%** above the control arm. Anything else removes it. A tie on both is a removal, because the
> null is the default and the tool is not free.
>
> **Known before starting, and each is a real cost.**
> - **`SCHEMA_VERSION` must bump — `+1`, current+1 at the time this lands** (§7 states the delta;
>   the absolute is read off the tree, never written in advance). It makes every existing local
>   session unresumable. Paid four times already in this repo; this is the fifth.
> - **Removal costs a second `+1`** and a second session invalidation. This is stated *before* the
>   experiment runs, because the deepagents precedent says removal is the likely outcome and a cost
>   discovered at removal time would be a cost this section failed to name.
> - **The tool catalog grows by one appended entry, which is a cache-prefix fact.**
>   (Derived, as of 2026-09-01: 6 → 7. §1.4 rules the position "last", not an ordinal, and three
>   sibling specs append to the same catalog, so the count is the census test's to hold and not
>   this section's.) `CacheBreakReason::
>   ToolCatalogChanged` already exists in `crates/events/src/metrics.rs` for exactly this. Within
>   a session the preamble is frozen, so nothing breaks mid-session; across builds every session
>   started before the change has a different prefix, and the instrumentation says so.
> - **The measurement needs ordinary use, not a test run.** No task in the plan can close it, and
>   the plan says so rather than manufacturing a number (diffs.md §10 Q5's exact discipline).
> - **The corpus's own signal is model-conditional.** claude-code's deprecation is scoped to
>   frontier models, so a result measured on one model does not transfer to another, and the
>   record must name the model or it is not a result.

**Answered by the build, clause by clause — 2026-09-02 (todo-plan.md Task 11).** Every clause a
build *can* answer is answered here; every clause that needs ordinary use is marked **owed**, and
marking it owed is the answer rather than a placeholder for one.

| §0.1 clause | Status | What the build measured |
|---|---|---|
| **Hypothesis** ("improves completion without >10% more input tokens per completed task") | **Owed** | Not answerable by a test run. Needs N ≥ 20 paired multi-step tasks, ordinary use, one named model |
| **Measurement 1 — the permanent tax** | **Instrument shipped, number owed** | `scripts/todo_experiment.py` reads the session's one `Preamble` (`ToolSchemaSnapshot` + `prompt_snippet`) and counts against a real tokenizer, degrading to bytes with an explicit label when none is reachable. It has been run against a fixture database, never against a real session |
| **Measurement 2 — the variable tax** | **Instrument shipped, number owed** | The same script sums every `todo` `ToolResult` body and every re-injection `UserMessage` (found by `TODO_REINJECTION_HEADER`). Derivable by walking the log, as claimed: **no new metric vocabulary was added**, which was itself part of the claim and *is* answered — `MetricSample` gained nothing |
| **Measurement 3 — the benefit** | **Owed** | Completion rate needs the task's own acceptance check, which is not in the log and is an input column to the script by design (§2.4's refusal to trust self-report). `StepStarted` counts and `MetricSample::Tokens { input }` sums are already readable |
| **Measurement 4 — the compaction subset** | **Owed, and it now has a path to read** | Door (b) fires from day one (§5.4), so the subset restricted to sessions containing a `Shadow { Replace }` measures a path that actually runs. This is the clause that most distinguishes this run from the corpus's three verdicts, and it is exactly the one no test can close |
| **The decision rule** | **Answered as a commitment, unexercised** | Pre-registered before any number exists, which is the only property of it a build can establish |
| **Cost: `SCHEMA_VERSION` +1** | **Answered — held** | 3 → 4. Every pre-existing local session now refuses `session/resume` with `-32002` |
| **Cost: removal costs a second +1** | **Answered as a pre-registration** | Restated in *After Task 11* as a delta, with `catalog()` −1 and the re-injection call removed from `ServerCompactionHooks::after`, leaving that body as compaction found it |
| **Cost: the catalog grows by one appended entry** | **Answered — held** | `catalog()`'s last entry is `Todo`; 6 → 7 (derived). The position is "last", not an ordinal (§1.4) |
| **The measurement needs ordinary use** | **Answered by saying so** | No task in the plan closed it and none manufactured a number from a fixture (Global Constraint 21). This row is the answer, not a deferral of one |
| **Model-conditionality** | **Owed, and pre-committed** | §11 Q8. The record must name the model; no model has been named because no run has happened |

**Nothing in this table is a result.** The experiments README's row for this item carries a
hypothesis, a measurement and a known-before-starting block, and **no `Result (…)` block** — the
same discipline diffs.md §10 Q5 is held to.

---

## 1. The mechanism

### 1.1 What the corpus actually converged on

| Harness | Shape | Where state lives | Verdict |
|---|---|---|---|
| **claude-code** | `TodoWrite` (write-whole-list), plus a separate `TaskCreate`/`Get`/`Update`/`List` CRUD family | session-scoped store, listable via `/todos` | **Both deprecated on the newest models** behind an env flag |
| **opencode** | `todowrite` — write-whole-list only, no merge, no `id` in the schema; `toModelOutput` serializes the full list straight back into the tool result | its own SQLite `TodoTable`, written `delete`-then-`insert`; publishes `todo.updated` | live |
| **hermes-agent** | one `todo` tool: pass `todos` to write, omit to read; supports **merge** (by id) *or* **replace** | in-memory `TodoStore` on the agent instance, monotonic `_revision` | live |
| **jcode** | one `todo` tool, write-whole-list, three parallel structures (`todos`/`goals`/`plan`) in one call | out-of-band `.jcode/todos/{session}.json`, outside the transcript entirely | live |
| **codex** | a built-in `plan` tool | not detailed | live |
| **openclaw** | `update_plan`, filed under the catalog's "automation" section beside `cron` | not detailed | live |
| **deepseek-harness** | **no todo tool** — a *plan mode* toggle instead, keeping the identical catalog across modes for request-cache stability. *(Corrected 2026-09-20, [permission-modes.md](permission-modes.md) §2.3 Correction 2 / permission-modes-plan.md Amendment 2: this row rests on `reports/deepseek-harness.md:154`, which has two halves and only one of them survives a re-read of the repo. The **catalog** half — the identical catalog across modes — stands, and is the half this row relies on. The adjacent claim that plan mode "lists mutation tools it **forbids**" is contradicted by the current repo: "Plan mode guides rather than restricts: every tool stays available", `deepseek-harness/packages/plan/README.md:13`. Noted here so a later reader does not take permission-modes.md §3.2 — which genuinely denies a mutating tool set — for a copy of deepseek-harness's much looser arrangement.)* | n/a | live |
| **deepagents** | removed in 0.7.0 | n/a | **removed** |
| **pi** | never built | n/a | **refused** |
| **t3code** | owns none; normalizes whatever the wrapped agent emits into a `CanonicalItemType::plan` item | n/a | wrapper |

**The pattern, stated once.** Every harness with a *live* todo tool converges on
**write-whole-list** as the model-facing shape. CRUD and merge-by-id are the minority
(claude-code's deprecated `Task*` family; hermes's optional merge mode) and both require the tool
to read prior state. The two teams that studied the question hardest and said no — deepagents and
pi — did not cite a technical limitation; they cited net context cost.

### 1.2 The ruling

> **Ruling: exactly one tool, `todo`, that takes the whole list and writes it. No read call, no
> merge mode, no id-addressed update, no second tool.**

This is forced, not chosen. `Tool::execute(&self, ctx: &ToolContext<'_>, args) -> Result<ToolOutput,
ToolFailure>` and `ToolContext` is `{ cwd, fs, exec, exec_timeout }` (`crates/tools/src/tool.rs`)
— no session handle, no log, no prior-state accessor. CLAUDE.md states the contract in words:
"*Tools are stateless functions of `(args, ToolContext, world)` and hold no policy*". Write-whole-
list is the only shape that needs no read-back, which is exactly why the corpus converged on it.

### 1.3 Why not merge-by-id, spelled out

A merge tool must see the previous list. Three ways to give it one, all rejected:

| Option | Cost | Verdict |
|---|---|---|
| Extend `ToolContext` with a prior-state accessor | A change to the seam every tool sees, for one tool. `ToolContext` is deliberately the smallest thing that can run `read`, `write`, `edit`, `bash`, `grep`, `glob` | **No** |
| Let the tool read a side file (jcode's `.jcode/todos/{session}.json`) | It has `fs`, so it *could*. This is the one option that is technically available and it is refused on the log invariant: state the model acts on would live outside the event log, so replay would not reproduce the session, and "the append-only log is the single source of truth" (design.md 2.1) would become false for one tool | **No** |
| Reconstruct from the model's own history | The model already has the previous list in its context — it is the previous `ToolResult`. If the model can read it, it can resend it. Merge buys nothing the model cannot do itself | **No** |

The middle row is the interesting one, because jcode ships it and it works. What it costs jcode is
visible in jcode's own code: a session's todo state can diverge from its transcript, and the TUI's
delta renderer has to **scan backward through tool calls** to recover the previous list anyway.
This repo pays neither cost by not having the file.

### 1.4 Where it lives, and what it is not

> **Ruling: `crates/tools/src/tools/todo.rs`. `catalog()` gains one entry, **appended** — never
> inserted, because catalog order is part of the cache prefix (`crates/tools/src/catalog.rs`'s
> own comment). No new crate, no new boundary row, no new dependency.**

**The position is "last", not "seventh".** [memory.md](memory.md) §4.1 rules a `memory` tool
"*added to `tools::catalog()` after `glob`*" and its §9.3 names the collision first: both specs
want the same slot, and design.md 3.3's amendment must name whichever lands first. This spec
concedes the ordinal and claims only the discipline — **append, never insert** — so the two can
land in either order without either amendment being wrong. §10 carries it as a live dependency.

- **Not a new crate.** `vcs` earned one because it drives a subprocess and is called by the
  harness rather than the model (diffs.md §1.1). This is a tool the model calls; it is the
  definition of what `crates/tools` is for.
- **Not a policy.** `AllowlistPolicy::decide` returns `Allow` for every tool name that is not
  `bash` (`crates/core/src/policy.rs`, `BASH_TOOL_NAME`), so `todo` is allowed unconditionally and
  **no policy code changes**. It still passes the gate: `core::orchestrator` remains the single
  choke point and `todo` goes through `Policy::decide` like every other call, which is a test in
  the plan rather than a sentence here. *Recorded as a real divergence from the corpus:* opencode
  permission-gates its `todowrite` (`permission.assert`) and denies it to subagents by default.
  With no subagents and no per-tool permission vocabulary in v1, there is nothing here to gate;
  §10 carries it forward as a dependency for whoever specs subagents.
- **Not a store.** No SQLite, no `DB_SCHEMA_VERSION` participation (§7). This is the single
  biggest structural difference from opencode, which gave todos their own table.
- **Not stateful.** `Todo` is a zero-field unit struct like the other six
  (`crates/tools/src/catalog.rs`: "*Every tool struct here is a zero-field unit type*").

---

## 2. The schema

### 2.1 The arguments, and what is deliberately absent

```jsonc
{
  "todos": [
    { "content": "read the diffs spec", "status": "completed" },
    { "content": "write the todo spec",  "status": "in_progress" },
    { "content": "run the tests",        "status": "pending" }
  ]
}
```

Two fields. That is the whole schema. Three things the corpus has and this does not:

| Absent | Who has it | Why not here |
|---|---|---|
| **`id`** | hermes, jcode | Only merge-by-id needs addressing, and §1.3 rules merge out. **opencode's write schema has no `id` either** — its persistence layer derives `position` from array order. Position *is* identity, and the echo numbers the items (§3.2) so the model has a vocabulary for referring to one in prose |
| **`priority`** | jcode, opencode (`high`/`medium`/`low`) | The determinism rule already forces a `Vec` with a stable order (CLAUDE.md), so the list **has** an ordering. A `priority` field creates a second ordering that can disagree with the first, and nothing in v1's UI sorts by it. Deferred, §11 Q1, with its trigger: the first time a rendered list is long enough that reading order is not the right order |
| **`group`, `goals`, `plan`** | jcode (three parallel structures in one call) | Three structures in one tool call is three schemas to validate, three things to render, and three ways for the model to put the same fact in the wrong one. jcode's own tool signature is the argument against copying it. Deferred, §11 Q6 |

### 2.2 `status`: a closed enum, and jcode is the reason

> **Ruling: `TodoStatus` is a closed Rust enum with exactly four members —
> `Pending | InProgress | Completed | Cancelled` — serialized `snake_case`. An unrecognised
> string is a `ToolFailure`, never a coercion, and there will never be a synonym shim.**

The four are the corpus's own intersection: hermes, jcode and opencode all ship exactly
`pending`/`in_progress`/`completed`/`cancelled`, independently.

The argument for closing it is a warning jcode wrote about itself. jcode's own doc comment records
that "*the todo tool historically accepted any string, so persisted sessions can contain natural
completion synonyms*" — `done`, `finished`, `complete` — and a `canonical_todo_status`
compatibility shim now has to tolerate them **forever**, because the sessions are on disk. That is
the cautionary tale this repo is positioned to avoid rather than repeat, for two reasons it can
state precisely:

1. **The status reaches the event vocabulary** (§4.2). A free string would put arbitrary model
   output into a `JournalEvent` body, and a later canonicalisation would be a schema change
   pretending to be a bug fix.
2. **Pre-1.0 there are no migrations** (CLAUDE.md). Adding a fifth member later is a
   `SCHEMA_VERSION` bump — expensive, and *honest*. Accepting any string is free today and
   permanent tomorrow. This repo has consistently taken the loud cost over the silent one
   (`sandbox`'s `Enforcement`, `vcs`'s `VcsStatus`), and this is the same trade.

**What the rejection has to do to be worth it.** A `ToolFailure` is model-visible text; it is the
only teaching channel the tool has. The message names the offending value **and lists all four
legal ones verbatim**, so a model that guessed `done` self-corrects on its next call without a
human in the loop. A rejection that says only "invalid status" would make the closed enum a worse
choice than the shim, and the plan pins the message's content with a test rather than leaving it
to whoever writes the `format!`.

### 2.3 Validate and normalize, then echo the *accepted* list

> **Ruling: the tool does not echo its arguments. It parses them into the typed list, normalizes,
> and renders the **accepted** list — the same value that goes into the mirror event (§4) and the
> same one a re-injection restates (§5). Exactly one rendering function, in `events`, with three
> callers.**

Normalization, in full, so nothing is left to an implementer's taste:

| Step | Rule | Why not the alternative |
|---|---|---|
| Trim | Leading/trailing ASCII whitespace stripped from `content`; interior whitespace untouched | Trimming is invisible to meaning. Collapsing interior whitespace would rewrite the user-visible text a human reads, which is the mistake web-client.md's deleted `wrap()` helper made |
| Empty content | An item whose `content` is empty after trimming is a `ToolFailure` | A blank row renders as a blank row forever. Dropping it silently would mean the echo and the arguments disagree with no signal |
| Order | Preserved exactly as submitted. No sorting, ever | Order is identity (§2.1). Sorting by status would renumber items between calls and break the prose the model writes about "item 3" |
| Duplicates | Allowed | Two items with the same text can be two real pieces of work. Deduping is the tool inventing an opinion |
| Status | Parsed into `TodoStatus` or rejected (§2.2) | — |
| Caps | Enforced (§2.5), as a `ToolFailure` naming the limit and the actual count | — |

**Why the echo is the accepted list and not the raw arguments.** A verbatim echo makes the tool a
mirror the model could have written itself, which is deepagents' complaint in its purest form. The
echo earns its tokens only by carrying information the model did not send: that the list was
*accepted*, in this exact normalized form, and that this is the form the harness will restate
after a compaction. opencode's `toModelOutput` echoes the stored list for the same reason — the
round trip is the confirmation.

### 2.4 No server-merged, unforgeable fields in v1

jcode's todo tool appends `confidence` / `completion_confidence` / `confidence_history` **itself**,
merging server-side and ignoring any model-supplied history, so the model cannot retroactively
fabricate a clean progression. It is a genuinely clever anti-self-deception mechanism.

> **Ruling: no such field in v1. `execute` returns nothing the caller did not supply, beyond
> normalization and the fixed rendering.**

The reason is structural before it is a preference: **an append-only history is by definition
read-then-write.** To append to `confidence_history`, the tool must read the previous history —
which is §1.3's rejected read-back, arriving through a side door. jcode can do it because jcode's
list lives in a file the tool opens; this one cannot, and that is the stateless seam working, not
a gap in it.

Two smaller reasons, recorded so the ruling is not read as purely mechanical:

- It would make `todo` **the first tool in this workspace whose `execute` derives output the
  caller did not fully supply**, which is a change to what the word "tool" means here.
- Anti-self-deception is a *measurement* concern, and §0.1's decision rule already measures the
  thing confidence-history is a proxy for — whether tasks actually complete, checked by the task's
  own acceptance check rather than by the transcript's self-report. dcode reached the same place
  by a different road: its `ReliableRubricMiddleware` grader has **read-only repo access** and
  verifies against real files rather than trusting the transcript.

**What would reopen it:** §0.1's measurement showing high self-reported completion alongside a low
acceptance-check pass rate — i.e. the model marking things done that are not. That is evidence,
and it is named here so a future reader knows what would count.

### 2.5 Caps, and their provenance

hermes-agent is the one harness in the corpus that bounds this surface deliberately —
`MAX_TODO_CONTENT_CHARS`, `MAX_TODO_ITEMS`, `MAX_TODO_RESULT_CHARS` — and its stated reason is
precise: they "*defend against a forged oversized list replayed through history hydration*". A
list arrives as model output; a resumed session replays it; nothing else bounds it.

| Constant | Value | Provenance |
|---|---|---|
| `MAX_TODO_ITEMS` | 40 | **PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up.** hermes bounds this and does not publish a number. Replacement: the item-count distribution from §0.1's own N-task run, which produces it as a by-product |
| `MAX_TODO_CONTENT_BYTES` | 500 | **PROVENANCE: NONE — invented, flagged.** A todo item is a line, not a paragraph; 500 bytes is past any line a human reads. Same replacement |
| `MAX_TODO_RESULT_BYTES` | 32 KiB | Derived, not invented: it must sit far below `core`'s eviction threshold so a todo result is never the thing that trips the §3.4 eviction sequence — a shadowed, head/tail-previewed todo list would be a plan the model can no longer read, which is the one failure mode this tool exists to prevent. The two caps above already bound the render to well under this; it is the belt |

All three carry `PROVENANCE:` comments and are covered by `crates/core/src/config.rs`'s
self-reading `include_str!` test pattern, ported the way `crates/vcs/src/config.rs` ported it.

### 2.6 What the tool does *not* enforce

claude-code's and jcode's prompts both say "exactly one item may be `in_progress`". This tool does
**not** enforce that.

> **Ruling: the convention is stated in `prompt_snippet` and is never a `ToolFailure`.**

`crates/tools/src/lib.rs` opens with the rule: "*This crate holds no policy*". A count constraint
on statuses is a working convention, not a schema fact, and a tool that rejects a legal list
because it dislikes the plan is adversarial in a way none of the corpus's tools are. The prompt is
where conventions live; the schema is where invariants live.

---

## 3. The closed surface — where the list reaches the model

### 3.1 The ruling

> **Ruling: the list reaches the model through exactly two doors, and both already exist.**
> **(a)** The `ToolResult` of the `todo` call itself, carrying the echo (§3.2).
> **(b)** A `SurfaceEvent::UserMessage { origin: Synthetic }` re-injection after a compaction
> (§5). **Nothing else. No third door, and no new surface variant.**

This is not a preference; it is the closed surface (events-crate.md §3, CLAUDE.md: "*Do not add a
sixth surface variant*"). There are exactly five `SurfaceEvent` bodies and `ToolResult` is the
only one a tool can produce. Door (b) is the escape hatch design.md 2.7 already names for **all**
dynamic content — "*all dynamic content (project instructions, skills, memory) enters as
append-only user messages*" — and `UserOrigin::Synthetic` is already in the enum, documented as
"*Generated by the harness itself, attributed to no human keystroke*"
(`crates/events/src/surface.rs`).

### 3.2 The echo, exactly

One rendering function, `hephaestus_events::render_todo_list`, in `events` beside the types
(§4.2), called by the tool (this section), by the re-injection builder (§5.3), and by nothing
else. Its output for the §2.1 example:

```
todo list accepted — 3 items (1 completed, 1 in progress, 1 pending)
[x] 1. read the diffs spec
[~] 2. write the todo spec
[ ] 3. run the tests
```

An empty list — which is how the model says "the plan is finished" — renders as one line:

```
todo list cleared — 0 items
```

Five decisions inside that block, each with its reason:

- **ASCII markers, one byte each: `[ ]` pending, `[~]` in progress, `[x]` completed, `[-]`
  cancelled.** `[ ]`/`[x]` are GFM checkbox syntax, which is what claude-code's markdown renderer
  already leans on. `[~]` and `[-]` are chosen over opencode's `[•]`/`[✓]` because a TUI cell has
  a width and a Unicode symbol's width is a question; an ASCII byte is not.
- **Items are numbered 1..N.** Position is identity (§2.1); the numbers are the vocabulary the
  model uses to refer to an item in prose, and the reason `id` is absent rather than missing.
- **One header line, with counts.** Redundant with the list — deliberately. It is the only line
  an empty list has, and it is the line a truncated render keeps.
- **The status word appears in the header, not per row.** Per-row status words would cost roughly
  one token per item per call, forever, for information the marker already carries. §0.1 counts
  these tokens; this design tries to make the count small.
- **Deterministic, byte for byte, for a given list.** Same input, same bytes, every time — which
  is what makes §5's "the re-injection restates the same list" a checkable claim rather than a
  hopeful one.

### 3.3 The hard-constraint check: is this a sixth surface variant?

diffs.md §4.3 asks this of every event-vocabulary change and CLAUDE.md makes it a stop condition.

> **It is not, and the reasoning runs the *opposite* way from diffs'.** diffs could put its
> subsystem entirely in the journal because "*the model does not need to be told what it just
> changed — it issued the calls*". Todo content is the reverse: the model **does** need to see
> it, which is the entire point of the tool. That does not want a new variant either — it wants
> the two doors §3.1 names, both of which are existing surface bodies. `SurfaceEvent::VARIANTS`
> stays **5** and `surface_set_is_closed` does not move; the plan's closure task re-asserts both,
> as diffs-plan.md Task 14 did.

---

## 4. The mirror event

### 4.1 The ruling

> **Ruling: one new `JournalEvent` variant, `TodoUpdated { call, todos }`, appended once per
> *accepted* todo call, beside the `ToolResult` that carries the echo. The
> `WorkspaceSnapshotted` pattern exactly: log-only, never model-visible, the single canonical
> read for every UI.**

`project()` ignores every `JournalEvent` (events-crate.md §4), so this adds nothing to the model's
context. `Shadow` — including `Shadow::Replace`, which is how compaction works — operates on the
model surface and never touches journal events, so the mirror is **compaction-proof by
construction**, which is what makes it the correct source for §5's re-injection.

### 4.2 The variant, and the types

One added variant (`JournalEvent::VARIANTS` **current+1**; derived as of 2026-09-01, 30 → 31), in
`crates/events/src/journal.rs`:

```rust
/// The todo list as the `todo` tool ACCEPTED it (docs/design/todo.md §4). Appended by `core`
/// exactly once per accepted `todo` call, beside that call's `ToolResult`. Never model-visible:
/// the model's copy is the `ToolResult` echo (spec §3.2) and, after a compaction, the
/// re-injected `UserMessage` (spec §5). A REJECTED call appends no `TodoUpdated`, which is what
/// makes "the newest one" mean "the newest accepted list" without re-running validation.
TodoUpdated {
    /// The tool call that wrote this list. Ties the mirror to its own `ToolCallDispatched`
    /// and `ToolResult`; the envelope `Seq` supplies the ordering.
    call: ToolCallId,
    /// The accepted list, in submitted order. `Vec`, never a map — order is identity
    /// (spec §2.1) and CLAUDE.md's determinism rule forbids the alternative. An empty `Vec`
    /// is a real value: the model clearing its plan.
    todos: Vec<TodoItem>,
},
```

with, in `events`:

```rust
/// One todo item, exactly as the tool accepted it (docs/design/todo.md §2.1).
pub struct TodoItem {
    /// The item's text, trimmed. Never empty — an empty one is a `ToolFailure`, not a value.
    pub content: String,
    /// Its state. A closed set: spec §2.2 rules out the free string jcode is still paying for.
    pub status: TodoStatus,
}

/// The four states, `snake_case` on the wire. The intersection of hermes, jcode and opencode's
/// own vocabularies, arrived at independently by all three.
pub enum TodoStatus { Pending, InProgress, Completed, Cancelled }
```

**Why `call: ToolCallId` and not `turn: TurnId`.** `WorkspaceSnapshotted` carries a turn because a
turn has exactly one snapshot. A turn has *many* todo calls — updating the list as work proceeds is
the tool's whole purpose — so a turn id would not identify the event. The call id does, and it is
the join key a client already has from `ToolCallDispatched`.

**No `revision` counter.** hermes carries a monotonic `_revision` so UI clients can reject stale
updates. `Seq` is already that, minted by `EventLog::append` and totally ordered
(CLAUDE.md), and a second counter would be a second source of truth about ordering.

### 4.3 What this duplicates, named rather than glossed

`ToolCallDispatched { call, name, args }` is **already** a `JournalEvent`, and it already carries
the model's submitted `todos` array in `args`. jcode's TUI exploits exactly this: it "*recovers
the previous list by scanning backward for the last todo `ToolCall.input.todos`*" — reload-safe,
no token cost, no new vocabulary.

> **So this variant is duplication, and it costs a `SCHEMA_VERSION` bump. It is ruled in anyway,
> and here is what it buys that the scan does not.**

1. **It carries the *accepted* list, not the submitted arguments.** After §2.3's normalization,
   with `status` a parsed enum rather than a string. A client scanning `args` gets untrusted
   `serde_json::Value` and must re-implement validation to render it — in TypeScript, where the
   Rust enum's exhaustiveness does not reach.
2. **A rejected call appends no mirror.** That is the decisive one. `ToolCallDispatched` is
   appended for *every* call including the ones that fail validation, so "the newest
   `ToolCallDispatched` for `todo`" is not "the newest valid list" — a client would have to re-run
   the parser to find out. "The newest `TodoUpdated`" is, by construction. §5's re-injection
   depends on that being true without re-parsing.
3. **It reaches the clients through the mechanisms that already police them.** A new
   `JournalEvent` variant is a `tsc` error in `web/`'s total record until someone names it, and a
   runtime census entry in `kinds.ts`. Scanning `args` is invisible to both.

**And what it does not buy, stated plainly:** compaction survival. `ToolCallDispatched` is a
journal event too, so the scan survives compaction just as well. Anyone reading §5 should
understand that the mirror makes the derivation *typed and unambiguous*, not that it makes it
*possible*.

### 4.4 Who appends it, and the one seam this adds

The mirror must be appended by whoever appends the `ToolResult` — `core::eviction::record_result`
(`crates/core/src/eviction.rs`), which already receives `tool: &dyn Tool` and the tool's
`Result<ToolOutput, ToolFailure>`. Two ways to get the list from there:

| Option | Cost | Verdict |
|---|---|---|
| `core` special-cases the tool by name and re-parses its args | `core` gains knowledge of one tool's schema. design.md 3.3's whole point is the opposite — "*Tools own their prompt snippets and renderers*", so "*the core [stays] tool-agnostic*" (pi's lesson, cited in that row) | **No** |
| One new `Tool` trait method, generic, defaulting to `None` | `tools` already depends on `events` and already constructs its vocabulary — `outcome()` builds a `ToolOutcome`, `snapshots()` builds `ToolSchemaSnapshot`. A third is the same move | **Yes** |

> **Ruling: `Tool::journal_mirror(&self, args: &serde_json::Value, output: &ToolOutput) ->
> Option<JournalEvent>`, default `None`. `record_result` calls it once, and appends whatever comes
> back in the **same `append_batch`** as the `ToolResult`.**

**Inline amendment, 2026-09-02 (todo-plan.md Task 3, applied by Task 11).** The signature that
landed is

```rust
fn journal_mirror(
    &self,
    args: &serde_json::Value,
    output: &ToolOutput,
    call: &ToolCallId,
) -> Option<JournalEvent>
```

— **one parameter more than the ruling above quotes**, and the deviation is recorded rather than
reconciled by quietly rewriting the ruling. The cause: `JournalEvent::TodoUpdated { call, todos }`
(§4.2) needs the `ToolCallId`, and there is nowhere else to get it. `ToolContext` does not carry
one and **must not gain one** — §10's memory row and memory.md §4.2 both rest on "*this spec adds
no field to `ToolContext`*", which todo-plan.md Task 11 pins as a `git diff --stat` of
`crates/tools/src/tool.rs` showing this method and nothing else. `args` is the model's text and
`output` is the tool's, so neither carries the id; `&self` is a unit struct. The three-parameter
form in the ruling was written before that was checked.

**Every property the ruling claims survives the extra parameter unchanged:** `core` still never
names `todo` (it calls a trait method on `&dyn Tool`, now passing an id it already holds when it
appends the `ToolResult`); the six pre-existing tools still take the default and change by zero
lines; one `append_batch` still makes the echo and the mirror atomic; and only a success can
mirror, because `&ToolOutput` still exists on the `Ok` branch alone. The extra parameter widens
the seam by one argument, which makes §11 Q3's question — is one implementor a seam? — very
slightly sharper, not different in kind.

Four properties this shape has on purpose:

- **`core` never names `todo`.** It calls a trait method on `&dyn Tool`. The six existing tools
  take the default and change by zero lines.
- **One transaction.** `EventSink::append_batch` is "*ALL OR NOTHING*" (`crates/core/src/sink.rs`),
  so the log never holds an echo without its mirror or a mirror without its echo — which is what
  makes §4.3 item 2's invariant ("a rejected call has no mirror") true of the durable log, not
  just of the happy path.
- **Only a success can mirror.** The parameter is `&ToolOutput`, which exists only on the `Ok`
  branch. A `ToolFailure` cannot reach it. The invariant is in the signature.
- **It is generic on purpose and is the honest cost of this spec.** A trait method that exactly
  one implementor overrides is a seam widened for one caller, and §11 Q3 records the question of
  whether a second implementor ever appears. Named here so a reviewer weighs it rather than
  discovering it.

### 4.5 Deriving "the current list" — from the log, never from a side store

> **Ruling: the current list is `hephaestus_events::latest_todo_list(log) -> Option<&Vec<TodoItem>>`
> — a backward scan of `log.events()` for the newest `TodoUpdated`. There is no cached copy, no
> field on any struct, and no store. Whoever needs it derives it.**

This is `handle_turn_diff`'s own mechanism, one variant over: diffs-plan.md Task 9 rules "*scan
backwards for the newest `WorkspaceSnapshotted` whose `turn` matches*" and adds no index for it,
because a scan per user action is not a hot path. Same standing here — the re-injection runs once
per compaction, which is rarer still.

It lives in `events` because that is where the derivation-from-the-log functions live (`project()`
is the same shape at a larger scale), because a scan over `EventLog` needs `EventLog`, and because
`events` already owns `TodoItem`. It is a pure function with no clock, no IO and no allocation
beyond the borrow.

**One seam finding, raised here and since resolved by the sibling it was raised to.**
`EventSink` — `core`'s only view of the log — exposes `append`, `append_batch`, `context()` and
`blobs()`. **There is no raw-event read.** So `core` cannot call `latest_todo_list`. That is not a
defect of this spec; it is a constraint on §5's caller. **Resolved 2026-09-01:** compaction put the
hook's *implementation* in `server`, where the log is already reachable through the turn-scoped
store share, so `EventSink` is not widened for todo at all and this constraint costs this spec
nothing (compaction.md §8.1; §5.4 has the settled version).

---

## 5. Surviving compaction

### 5.1 The corpus, and the one harness that solved it deliberately

Compaction is where a plan is most likely to matter and most likely to be lost — the tool results
holding the list are precisely the "old, bulky" content a compactor prunes first.

| Harness | Mechanism |
|---|---|
| **hermes-agent** | `format_for_injection()` re-appends the list as a message tagged with a stable `TODO_INJECTION_HEADER` right after compression; `ContextCompressor` recognises the header and **skips re-summarizing it**. The one designed answer in the corpus |
| **jcode** | Todo state is persisted as `Role::User` messages "*so the model treats status/gate reminders as ordinary history*"; a 30-minute idle timer injects a one-shot "re-read the request, update the plan" nudge |
| **claude-code** | A changelog line — "*Improved todo list handling during compaction*" — and no published mechanism |
| **opencode** | The data survives in its own SQLite table regardless; **the model's own awareness does not** — that still depends on the `ToolResult` message surviving compaction like any other |
| **deepseek-harness, openclaw** | No dedicated mechanism: a fixed-schema summary with "Pending Jobs" / "Next Steps" sections, i.e. hoping the summarizer preserves it |

### 5.2 The ruling

> **Ruling: hermes's mechanism, on this repo's existing vocabulary. After a compaction, append
> exactly one `SurfaceEvent::UserMessage { origin: UserOrigin::Synthetic }` whose text begins
> with the stable constant `TODO_REINJECTION_HEADER` and continues with `render_todo_list` over
> `latest_todo_list(log)`. Zero new surface variants, zero new journal variants, zero new
> vocabulary of any kind.**

Three things make this nearly free here:

- **`UserOrigin::Synthetic` already exists** and its doc comment already describes this exact
  case. Its four siblings (`Human`, `Steer`, `FollowUp`, `ProjectInstructions`) are all wrong for
  it, and it needed no argument to add because it is already there.
- **Both clients already render it.** The TUI has `ChatItem::OriginNote { origin, text, images }`
  — "*a non-human `UserMessage` (steer / follow-up / project instructions / synthetic) — a dim
  one-liner labeled by origin*" (`crates/tui/src/chat.rs`). `web/src/projection/chat.ts` has the
  matching `origin_note` item. Neither changes by one line for door (b).
- **It is design.md 2.7's rule, not an exception to it.** "*All dynamic content (project
  instructions, skills, memory) enters as append-only user messages*", and the cache prefix is
  untouched because nothing before it is rewritten. diffs.md §4.3 already named this pattern as
  "*a `Shadow`-free, append-only user message*" — the escape hatch for telling the model something
  about its own state — and this is its first use.

### 5.3 The exact text and shape

```
[hephaestus] current todo list, restated after compaction:
todo list accepted — 3 items (1 completed, 1 in progress, 1 pending)
[x] 1. read the diffs spec
[~] 2. write the todo spec
[ ] 3. run the tests
```

- **`TODO_REINJECTION_HEADER` is a `pub const` in `events`**, exported so a compactor can match on
  it. This is the half hermes's design turns on: the compressor recognises the header and does not
  re-summarize the block. Publishing the constant is what makes that possible for a compactor this
  spec does not own.
- **The body is `render_todo_list`'s output, unchanged** — the same bytes the echo carried. The
  model sees a form it has already seen many times, which is the point.
- **One `ContentBlock::Text`.** No images, no second block.
- **`step` and `slot`** are whatever the appending caller's position requires; the re-injection is
  an ordinary `UserMessage` in the `Prelude` lane and claims no special coordinates.

**When it is skipped, and this matters as much as when it fires:**

| Condition | Behaviour |
|---|---|
| No `TodoUpdated` in the log at all | Append nothing. A session that never used the tool pays zero tokens for it after a compaction — which §0.1 measures |
| The newest list is empty (`todos: []`) | Append nothing. The model cleared its plan on purpose; restating "0 items" would be noise |
| Every item is `Completed` or `Cancelled` | Append nothing. There is no outstanding work to remember, and this is opencode's own auto-hide rule applied to tokens instead of pixels |
| Otherwise | Append exactly one message |

### 5.4 Who calls it — the dependency, and how it was settled

*(Revised after cross-review, 2026-09-01. This section originally offered compaction two homes for
the hook and deferred the choice. Compaction has since been specified and ordered **ahead of** this
item, and it took the decision. What follows is the settled answer, not an open question — and the
open version of it is preserved below only as the record of what was asked.)*

**This spec owns the text, the shape, the skip conditions and the derivation. It does not own the
hook — and it no longer needs to, because the hook exists before this item lands.**

> **Settled: `core::compaction::CompactionHooks::after`, implemented in `server` by
> `ServerCompactionHooks`, which `dispatch_submit_turn` hands to the `Agent` alongside
> `LiveControls` and `ChannelApprover` (compaction.md §8.1).** The trait is `core`'s; the
> implementation is `server`'s and carries the same turn-scoped `Rc<RefCell<SessionStore>>` share
> those two already carry, so it can read the log's journal events — `TodoUpdated` included —
> **without `core` gaining that ability and without `EventSink` growing a raw-event read.**

**This spec's one request was honoured literally.** §4.5 asked that `EventSink` not be widened for
todo's sake; it was not. `EventSink` grows exactly one method in the compaction spec and it returns
a `ModelContext`, for compaction's own reasons (compaction.md §4.5).

**What each side ships, so neither defers to the other.** The failure this ruling repairs is a real
one caught in review: both plans had named the other as the owner of the `after` body, leaving the
trait with zero implementors and this section's builder shipping dead.

| Side | Ships |
|---|---|
| **compaction** (lands first) | `CompactionHooks` and `NoHooks` in `core`; **`ServerCompactionHooks` in `server`, wired in by `dispatch_submit_turn`**, with an initially trivial `after` body — a real, reachable, tested wiring point |
| **this item** (lands second) | `todo_reinjection` in `events`, and the **extension of that existing `after` body** to call it: read the log through the store share, append one `UserMessage { origin: Synthetic }` at the hook's `at` step and `first_free_slot`, return `first_free_slot + 1` |

`at` is the step **following** the shadowed range, never one inside it —
`AppendIntoShadowedRange` rejects an append inside it permanently. The return value is the next
free `Lane::Prelude` slot, which is what lets a second consumer compose in the same pass;
[skills.md](skills.md) §11.2's catalog re-append is that consumer and arrives after this item
(compaction.md §8.3). Whichever of the two lands second **extends the body and uses the slot
accounting** — it does not add a second hook mechanism, which compaction.md §8.5 refuses outright.

**One thing is still compaction's and is not settled here:** whether the compactor recognises
`TODO_REINJECTION_HEADER` and skips re-summarizing that block — hermes's second half, and the
reason §5.3 makes the constant `pub`. This spec publishes the constant; it does not require the
skip.

*The original open question, kept for the record:* the two candidate homes were `server` (free for
this spec — `latest_todo_list` callable directly) and `core` (which would have needed a raw-event
read on `EventSink` this spec asked not to add). Compaction chose **neither and both**: the trait in
`core`, the implementation in `server`. Door (b) therefore fires from the day this item lands, and
this spec does **not** degrade to door (a) alone — the position opencode and claude-code are still
in, and which earlier drafts of this section named as the likely outcome.

**Landed, and this section is now consumed rather than settled — 2026-09-02 (todo-plan.md Tasks 5
and 11).** The three things this table promised are in the tree, and each was measured rather than
asserted:

- **`ServerCompactionHooks::after` (`crates/server/src/dispatch.rs`) contains exactly one
  `todo_reinjection` call site**, and `grep -rn "todo_reinjection" crates/core` finds **nothing** —
  `core` never learned the name.
- **`crates/core/src/compaction.rs` changed by zero lines.** `CompactionHooks`' definition is
  exactly as compaction left it: this item extended a body, it did not define a trait, add a second
  hooks struct, or change `after`'s signature. `EventSink` was not widened for todo (§4.5's one
  request, honoured).
- **The struct grew one field, and that is the only structural cost.** `after`'s signature carries
  `at` / `first_free_slot` / the outcome but **no `SessionId`**, and one `SessionStore` holds every
  session for the daemon's project directory — so `ServerCompactionHooks` remembers its own
  `session`, set once at construction in `dispatch_submit_turn` from the same session
  `StoreSink` / `LiveControls` / `ChannelApprover` are already scoped to. Recorded here because it
  is a real addition this section did not predict, small as it is.
- **The read goes through the store share; the append goes through the `sink` argument.** The
  borrow of `store` is taken, used and dropped *before* `sink.append` runs, because `StoreSink`
  holds its own clone of the same `Rc<RefCell<SessionStore>>` and would otherwise alias the read
  with its own `borrow_mut`.
- **The return is `first_free_slot + 1` when a message was appended and `first_free_slot`
  unchanged when none was**, which is the accounting skills.md §11.2's later consumer composes
  through (compaction.md §8.3), tested here while this plan is the seam's only consumer.

**Still compaction's and still open**, unchanged by any of the above: whether the compactor
recognises `TODO_REINJECTION_HEADER` and skips re-summarizing that block. This spec publishes the
constant `pub`; it does not require the skip, and none was built.

### 5.5 Copies do not accumulate — the property, and its test

An append-only re-injection raises an obvious objection: after five compactions, are there five
copies of the list in the model's context?

**No, and the reason is `Shadow::Replace`'s own semantics.** Compaction *n+1* shadows a range that
includes everything appended before it — including re-injection *n*. So the projection carries at
most one live re-injection: the most recent one. The raw log carries all of them, because history
is never deleted, and that is correct and costs nothing on the wire.

This is a *claim about a subsystem this spec does not own*, so the plan pins it as a test against a
hand-built log rather than trusting it: build a log with two `Shadow::Replace` events and two
re-injections, `project()` it, and assert exactly one re-injection survives. If compaction ships
with a range that excludes prior re-injections, that test fails and the two specs meet.

---

## 6. The wire, and the clients

### 6.1 Zero protocol additions, and why this one is cheaper than diffs

> **Ruling: no new method, no new capability, no new notification, no new `ErrorData` variant.
> The mirror event rides `stream/event` — which already fans out every `JournalEvent` — and
> rehydrates through `log/events` for free.**

diffs needed `turn/diff` because the diff *text* is derived on demand from two object ids and is
too large to log. The todo list is small, bounded (§2.5), and **already in the event body**. There
is nothing to fetch. `Request::METHODS`, `Notification::METHODS`, `Capability`'s arm count and
`ErrorData::VARIANTS` are each **unchanged by this item** — the binding claim is the zero delta,
and the absolutes (21 / 3 / 11 / 15) are this spec's dated reading of 2026-09-01, derived rather
than predicted, because siblings land on either side of this one. And
`web/src/runtime/methods.ts`'s `SLOT_BOUND`/`CONTROL`/`NEVER` partition is untouched — no method
to bucket.

### 6.2 The web client

**`web/src/projection/chat.ts` — `todo_updated` joins the hidden group and projects to no
`ChatItem`.** The transcript already shows the todo call: it is a tool call, so it renders as the
ordinary `ChatItem { kind: "tool" }` card with the tool's own `render_call`/`render_result` text.
Pushing a second item for the mirror would render the same list twice, one above the other.

The `JOURNAL_TABLE` total record still gains a `todo_updated` key marked hidden — that is the
mechanism working (a missing key is a `tsc` error), and `kinds.ts`'s runtime census gains the
name.

**`web/src/ui/TodoPanel.tsx` — a pinned panel, fed from the store's latest mirror event, not from
the transcript.** This is the corpus's own strongest signal about UI shape and it is unanimous
among the harnesses that ship one:

- **opencode**: a TUI sidebar panel that "*auto-hides when empty/all-completed*", and a web "dock"
  tray with a progress counter — "*a persistent UI surface, not a transcript bubble*".
- **jcode**: a persistent TUI "info widget".
- **hermes**: a dedicated `todoPanel.tsx` and a desktop-app todo store; over ACP the result becomes
  an `AgentPlanUpdate`, not a tool result.
- **t3code**: gives `plan` its own `CanonicalItemType` variant, *peer to* `tool_call` — first-class,
  not a tool bubble.
- **deepseek-harness**: an entire `ui-plan` frontend package.

*(Amended 2026-10-01, ui-mac-native-plan.md T7.)* The panel is now the **Plan section of the
Bench** (`ui/BenchPanel.tsx`, the right-hand inspector, **closed by default** and opened from the
header) rather than a surface of its own, so it is on screen only while the Bench is open. Items 1,
3 and 4 below hold unchanged; item 2's colours follow the macOS restyle's colour roles.

Behaviour, v1, deliberately small:

1. **Auto-hides** when there is no list, the list is empty, or every item is done or cancelled —
   opencode's rule, and the same predicate as §5.3's skip conditions, shared so the panel and the
   re-injection can never disagree about whether a plan is live.
2. **Renders the four statuses** with the panel's own visual treatment, not the ASCII markers
   (those are for the model): each row leads with a decorative marker — a `text-good` tick for
   completed, a `text-live` spinner for in progress (it is something happening right now), an
   empty `border-rule-strong` ring for pending, a `text-faint` cross for cancelled — and its text
   is `text-strong` for in progress, `text-body` for pending, and `text-muted` struck through for
   completed and cancelled. Semantic tokens only, per `web/src/ui/README.md`: **no raw hex** —
   that file's rule, verbatim. *(As first written, 2026-09-01: `text-good` for completed,
   `text-accent` for in progress, `text-muted` for pending and cancelled, on `bg-surface-card`
   with a `border-rule` border. The macOS restyle replaced those with the roles above.)*
3. **Shows one progress line** — "2 of 5 done" — which is the smallest version of opencode's
   animated X/Y counter and needs no animation to be useful.
4. **Is not interactive.** No checkboxes a human can tick. The list is the model's, and a human
   edit would be a write path with no protocol method behind it (§6.1). Recorded as a deferral,
   not an oversight.

Ordinary React elements, no `dangerouslySetInnerHTML`, no markdown, no highlighter —
web-client.md §7.3's S6 rule, which diffs.md §6.1 already restated for a text surface. `content`
is model-authored text on a surface a human reads, so **the sanitizer applies** (bidi overrides,
zero-width characters), exactly as it does to diff text.

### 6.3 The TUI — bucketed deliberately, and the bucket is "no"

> **Ruling: the TUI gets the tool card and nothing else. No pinned panel, no `/todos` command, no
> new `ChatItem` variant. `crates/tui/` is predicted to change by zero lines, and the plan
> measures that rather than asserting it.**

What the TUI gets for free, and it is not nothing: the todo call renders as an ordinary
`ChatItem::Tool(ToolCard)` using `Todo::render_call`/`render_result`, because design.md 3.3 already
made renderers the tool's own property. And door (b)'s re-injection renders as
`ChatItem::OriginNote { origin: Synthetic }` — a dim one-liner — with no TUI change at all.

What it does not get, and why each was refused rather than skipped:

| Deferred | Cost if taken | Why not now |
|---|---|---|
| A pinned todo panel (jcode's info widget, opencode's sidebar) | A new `ChatItem` variant or a new screen, plus layout in `render.rs` | This is diffs.md §10 Q10's open question — "*does the TUI get a diff view?*" — arriving a second time, and the answer should be one ruling for both, not two ad-hoc ones. §11 Q4 |
| A `/todos` command (claude-code has one) | A `Command` variant, which forces a `crates/tui/tests/web_parity.rs` regeneration **and** a `PORTED`/`NOT_PORTED` decision in `web/src/notported/tables.ts` | Real machinery, for an experiment whose pre-registered default outcome is removal. The list is already on screen in the tool card |

**The zero-line prediction is checkable and was wrong once before.** diffs.md §7 predicted zero
lines for `crates/tui/` and the measurement found **23**, because `Response`, `ErrorData` and
`Capability` are matched exhaustively there with no `_` arm. This item adds **none of those three**
(§6.1), and the TUI's `JournalEvent` handling ignores variants it does not render — which is the
half of the diffs claim that actually held. So the prediction is made again, with the previous
falsification as the reason to *measure* it rather than to trust it.

**Measured 2026-09-02 (todo-plan.md Task 9). The prediction HELD: this item cost `crates/tui/` and
`crates/cli/` zero lines.** The raw command is recorded verbatim, because it is **not** zero and a
future reader running it again would otherwise read a falsification that is not there:

```
$ git diff fbd2923 --stat -- crates/tui crates/cli
 crates/tui/src/chat.rs   | 264 ++++++++++++++++++++++++++++++++++++++++++++++-
 crates/tui/src/render.rs |  92 +++++++++++++++--
 2 files changed, 347 insertions(+), 9 deletions(-)
```

*(A pinned reading, and the pin matters: the concurrent skills item landed into the same tree
minutes later and the same command now also reports `crates/cli/src/render.rs` at +3 and three
more lines in `crates/tui/src/render.rs`. Those are **skills'** — the added lines name skills and
name nothing of this item — and they change this measurement not at all. A reading of "the tree"
rather than of a base commit and a content filter would have been unreproducible by the time it
was written down.)*

**Every one of those 347 lines is compaction's, not this item's, and the attribution is content-
based rather than commit-based.** They are the *compaction transcript collapse* — a defect fix
dated 2026-09-02 against compaction.md §5.2's bracket invariant and §9.1's wording rules, which
folds a prune pass's N `Shadow` events into one `Compacted` row (`chat.rs`) and replaces the
compacted row's log jargon with human wording plus thousands-grouped token counts (`render.rs`).
It happens to ride commit `3845265` alongside this item's Tasks 1–2 — a commit titled "*todo Tasks
1-2 and the compaction transcript collapse*" — which is why a commit-boundary attribution would
have got this wrong. The content check is the one that settles it: `git diff fbd2923 -- crates/tui`
contains **zero** occurrences of `todo` and **zero** of `skill`, case-insensitively. `crates/cli/`
changed by **zero lines**, exactly as predicted.

**So Amendment 7 of todo-plan.md is not triggered**, and §7's `crates/tui/` and `crates/cli/` rows
below stand as written. The reasoning that earned the prediction is also confirmed rather than
merely unrefuted: this item added no `Response`, `ErrorData` or `Capability` variant (§6.1) — the
three exhaustive matches that cost diffs 23 and 11 lines — and the TUI's `JournalEvent` handling
ignored `TodoUpdated` without a forced arm, which is the half of the diffs claim that held there
too.

### 6.4 Deferred, each with a reason

| Deferred | Reason |
|---|---|
| A human-editable list | A write path with no method behind it (§6.1) and no ruling on what it means for the model's plan to be edited underneath it |
| `priority` | §2.1: a second ordering that can disagree with the first |
| Goals / acceptance criteria as a separate structure | §0's scope; dcode's `/goal` is a different experiment (§11 Q6) |
| Nested subtasks (hermes's `parent`) | Nesting needs ids, ids need addressing, addressing is §1.3 |
| A transcript-inline *delta* render ("2 items completed since last call", jcode's renderer) | Presentation over data the client has; it is the second-best reason to have wanted the mirror event, and it can be built later from the same data with no vocabulary change |
| A TUI panel, a `/todos` command | §6.3 |
| Per-subagent catalog policy (opencode's `todowrite: deny`) | No subagents (§10) |

Each becomes a committed row in `web/src/notported/`, in the shape `diffDeferrals.ts` already
established for diffs, so the absence stays a reviewed decision rather than drift.

---

## 7. Version accounting

**Stated relatively, not absolutely, and deliberately so** — protocol-amendments-gui.md §6.2's
own rule. Sibling specs ([compaction.md](compaction.md), [memory.md](memory.md),
[skills.md](skills.md)) move the same two constants, and **compaction lands before this item in the
endorsed order**. Whichever lands later sees a different "today". **The binding prediction is the
delta in the middle column. The right-hand column is a dated derivation and nothing may be built
against it** — in particular, compaction takes `PROTOCOL_VERSION` to current+1 on its own before
this item runs, so the "12 → 13" below was already stale when it was written *(noted after
cross-review, 2026-09-01)*.

| Constant | Delta — **binding** | Derived, as of 2026-09-01 — **not binding** | Cost of the bump |
|---|---|---|---|
| `events::SCHEMA_VERSION` | **current+1 at the time this lands** | 3 → 4 | Every existing session refuses `session/resume` with `-32002`. The delta is purely additive (one variant), so an older body decodes fine under the new types — the **third consecutive** additive bump relying on the ungated `log/events`/`stream/subscribe` gap (§11 Q7, inherited from diffs.md Q9 and protocol-amendments-gui.md Q11) |
| `protocol::PROTOCOL_VERSION` | **current+1 — one bump, not two** | 12 → 13 *(stale: compaction lands first and spends a bump of its own, so this item's current+1 starts from a higher number)* | `Event` rides the wire, so an event-vocabulary change is a protocol change. Diffs paid **two** because its method landed in a separate commit from its event; this item has **no method** (§6.1), so the vocabulary commit is the only one that changes the wire |
| `server::DB_SCHEMA_VERSION` | **0 — unchanged** | 2 → 2 | Nothing is stored in SQLite. This is the ruling opencode's `TodoTable` did not take, and it is worth naming as the win it is |

**If this item lands adjacent to a sibling**, protocol-amendments-gui.md §6.2's batching ruling
applies and the two deltas may share one commit and therefore one bump — which invalidates local
sessions once rather than twice. That is a sequencing decision for whoever orders the batch, not
a change to this spec's delta.

**Everything downstream, enumerated so no task discovers it late:**

- `JournalEvent::VARIANTS` **current+1** (derived, 30 → 31 as of 2026-09-01); `NAMES` gains
  `"todo_updated"` in declaration order. [skills.md](skills.md) predicts +2 to the same constant
  and lands after this item, so the absolute depends on landing order and the census tests are what
  enforce agreement.
- `SurfaceEvent::VARIANTS` **unchanged at 5**; `surface_set_is_closed` unchanged (§3.3). This one
  *is* an absolute, because the set is closed by ruling and never grows.
- `Request::METHODS`, `Notification::METHODS`, `Capability`'s arms and `ErrorData::VARIANTS` —
  **all a delta of zero** (§6.1); derived absolutes 21 / 3 / 11 / 15 as of 2026-09-01.
- **`tools::catalog()` gains one appended entry** (derived: 6 → 7), and `prompt_section`'s output
  grows by one snippet. This is the expensive one in the sense §0.1 measures, and the cheap one in
  the sense this table measures: no constant moves for it. `crates/tools/src/catalog.rs`'s snapshot
  test changes, deliberately.
- One new `Tool` trait method with a default body (§4.4) — every pre-existing tool changes by zero
  lines.
- `crates/core/src/eviction.rs`'s `record_result` gains the mirror append.
- **`server`'s `ServerCompactionHooks::after` gains the re-injection call** (§5.4). The struct and
  its wiring in `dispatch_submit_turn` are compaction's, landed before this item; this item extends
  the body by a read, one conditional `UserMessage` append, and a `first_free_slot + 1` return.
  `core::compaction::CompactionHooks`' definition changes by **zero lines**, and `EventSink` is not
  widened for todo *(added after cross-review, 2026-09-01 — this line was missing and its absence
  is what let both specs believe the other owned the caller)*.
- `ts-rs` regeneration under `web/src/wire/generated/`, the drift test in
  `crates/protocol/tests/`, and `web/src/wire/kinds.ts`'s runtime census.
- `web/`'s `JournalEvent` total record gains `todo_updated`; `web/src/notported/` gains the §6.4
  rows; one new component.
- `crates/tui/` — **predicted zero** (§6.3), measured not asserted.
- `crates/cli/` — **predicted zero**, on the same reasoning and with the same diffs-derived
  caution: `crates/cli/src/render.rs`'s exhaustive `Capability`/`ErrorData` matches cost 11 lines
  last time, and this item touches neither enum.
- `crates/vcs/`, `crates/sandbox/`, `crates/providers/`, `crates/gateway/`,
  `scripts/check_boundaries.py` — **zero**. No new crate, no new dependency, no boundary row.
- `CLAUDE.md`'s deferred-capabilities paragraph, `docs/design.md` 3.3 and its deferred list, and
  `docs/experiments/README.md`'s first row — all edited by the plan's single closure task, listed
  there exactly.

### 7.1 What landed — the absolutes actually reached

*Recorded 2026-09-02 (todo-plan.md Task 11). **The deltas above are what was binding**; this
table is the derived reading, taken off the tree against this plan's base commit `fbd2923` (the
commit before Task 1). Nothing may be built against the right-hand column.*

**A word on the partition, because two capabilities were landing at once.** `skills.md`'s plan was
mid-flight in the same tree. Its files are excluded from every number below and identified by
**content**, not by path or commit: `UserOrigin::Skill`, `SkillIndexed` and `SkillExpanded` are
skills', as are `crates/core/src/{instructions.rs, skills/, config.rs, prompt.rs}` and
`crates/tools/src/roots.rs`. **The reading below was taken while skills had not yet touched
`crates/events` or `crates/protocol`**, so every constant in it carries this item's `+1` and
nothing else — which is the point of pinning a reading rather than describing "the tree".

**Skills landed into the same tree during this very closure pass**, and the addendum is recorded
rather than folded in: it took `SCHEMA_VERSION` **4 → 5** (`UserOrigin::Skill`,
`JournalEvent::SkillIndexed`, `JournalEvent::SkillExpanded` and their supporting vocabulary) and
`JournalEvent::VARIANTS` **31 → 33**, and it added lines to `crates/cli/src/render.rs` and
`crates/tui/src/render.rs`. **None of that changes a single delta below**, and correcting the
right-hand column to chase it would be exactly the mistake §7's opening paragraph warns against:
the absolute is a dated derivation, the delta is the claim.

| Measurement | Delta — **binding** | Absolute reached — **derived** |
|---|---|---|
| `events::SCHEMA_VERSION` | **+1** | 3 → **4** |
| `protocol::PROTOCOL_VERSION` | **+1** (one bump, not diffs' two) | 13 → **14** |
| `JournalEvent::VARIANTS` | **+1** | 30 → **31** |
| `SurfaceEvent::VARIANTS` | **0** | **5** — an absolute by ruling; `surface_set_is_closed` unchanged |
| `Request::METHODS.len()` | **0** | **21** |
| `Notification::METHODS.len()` | **0** | **3** |
| `Capability`'s arm count | **0** | **11** |
| `ErrorData::VARIANTS` | **0** | **15** |
| `server::DB_SCHEMA_VERSION` | **0** | **2** |
| `tools::catalog()` length | **+1**, appended last | 6 → **7**, last entry `Todo` |
| `crates/sandbox/`, `crates/providers/`, `crates/vcs/`, `scripts/check_boundaries.py` | **0 lines each** | — |
| `crates/gateway/` | one file only | `examples/scripted_daemon.rs`, +30 lines, inside the existing `DEV_ALLOWED` row — no boundary edit |
| `crates/tui/`, `crates/cli/` | **0 lines** (attribution in §6.3) | — |
| `crates/core/src/compaction.rs` | **0 lines** | `CompactionHooks`' definition untouched |
| `crates/tools/src/tool.rs` | the `journal_mirror` method and its import, nothing else | `ToolContext` **0 lines** — memory.md §9.3's answer, as a measurement |

The four zero-delta protocol constants are recorded **as deltas** on purpose: their absolutes
happen to match this spec's 2026-09-01 dated reading (21 / 3 / 11 / 15), and that coincidence is a
fact about landing order, not a prediction that came true.

---

## 8. Testing

**Layer 1 — `crates/tools`, inline.** Every normalization rule in §2.3's table as a named test;
every rejection in §2.2 and §2.5 asserting the message **names the legal values or the limit**,
not merely that it failed; `render_todo_list`'s output pinned byte for byte for the four statuses,
an empty list, and a list at `MAX_TODO_ITEMS`; the crate-wide catalog invariants inherited for
free (`crates/tools/src/catalog.rs` runs them once over `catalog()`, so "*a seventh tool inherits
every one of them*" is a claim this item is the first to test).

**Layer 1 — `crates/events`, inline.** Serde round-trip for `TodoUpdated` including an empty list
and every `TodoStatus`; the census constants by count and by name; **`project()` ignores
`TodoUpdated`** — a `ModelContext` built over a log containing one is identical to one built
without it, which is §4.1's claim as a test; `latest_todo_list` over a log with zero, one and
three mirrors, and over one whose newest todo call was *rejected* (§4.3 item 2 — the rejected call
has a `ToolCallDispatched` and no mirror, and the function must return the older accepted list);
the §5.5 accumulation test against a hand-built log with two `Shadow::Replace` events.

**Layer 2 — `crates/core`, end to end.** A scripted turn whose provider issues a `todo` call
appends exactly one `TodoUpdated` and one `ToolResult`, in one batch, with the same accepted list
in both; a rejected call appends a `ToolResult { Failed }` and **no** mirror; the call passes
through `Policy::decide` (asserted at the gate, not inferred) and is `Allow`ed; every **other**
tool in `catalog()` — walked, not hand-listed — returns `None` from `journal_mirror` and appends
nothing.

**Layer 2 — `crates/server`, the re-injection wiring** *(added after cross-review, 2026-09-01;
§5.4's caller is real and therefore testable, which the earlier draft's deferral made impossible).*
A session with a live list is compacted, and afterwards the log carries **exactly one**
`UserMessage { origin: Synthetic }` whose text starts with `TODO_REINJECTION_HEADER` — asserted on
`project()`'s output, since surviving the shadow is the claim; each of §5.3's three skip conditions
appends **nothing**; `ServerCompactionHooks::after` returns `first_free_slot + 1` when it appended
and the argument unchanged when it did not, which is what lets skills.md §11.2 compose in the same
pass; and two passes over a changed list leave exactly one live re-injection, the newer — §5.5
against the **real** compaction range rather than a hand-built log.

**Layer 3 — Playwright.** The `scripted_daemon` issues a todo call; the panel appears with three
rows; a second call marks one complete and the panel updates **with no request having been made**
— asserted on the wire via the method-log observer, which is what makes it a statement about
frames rather than about React (diffs-plan.md Task 13's own discipline); a third call clearing the
list auto-hides the panel.

**One assertion that is not a test of this subsystem and must not be dropped:**
`SurfaceEvent::VARIANTS == 5` and `surface_set_is_closed` unchanged, re-asserted in the closure
task (§3.3).

**The measurement is not a test.** §0.1's four numbers need N ≥ 20 paired tasks of ordinary use.
The plan ships the *instrument* — a script that reads the numbers out of existing `Metric` and
surface events — and records that the result is owed, exactly as diffs.md §10 Q5 is owed.

---

## 9. Worked example

A session in `~/proj`. The user asks for a three-part refactor; the model plans, then works.

```
seq  body
---  ------------------------------------------------------------------
 …   Journal(TurnStarted { turn: 7, trigger: UserInput })
 …   Surface(UserMessage { origin: Human, … })
 …   Surface(AssistantMessage { calls: [todo] })
 …   Journal(ToolCallDispatched { call: "c1", name: "todo", args: {todos:[…3…]} })
 88  Surface(ToolResult { call: "c1", outcome: Ok { "todo list accepted — 3 items …" } })
 89  Journal(TodoUpdated { call: "c1", todos: [
        { content: "extract the trait",  status: Pending },
        { content: "update call sites",  status: Pending },
        { content: "delete the old impl", status: Pending },
     ]})
 …   … many steps: edit, bash, read …
 …   Surface(AssistantMessage { calls: [todo] })
 …   Journal(ToolCallDispatched { call: "c9", name: "todo", args: { … } })
 …   Surface(ToolResult { call: "c9", … })
140  Journal(TodoUpdated { call: "c9", todos: [
        { content: "extract the trait",   status: Completed },
        { content: "update call sites",   status: InProgress },
        { content: "delete the old impl", status: Pending },
     ]})
 …   Surface(Shadow { op: Replace, range: …, cause: Compaction })          ← compaction runs
141  Surface(UserMessage { origin: Synthetic, content: [Text(
        "[hephaestus] current todo list, restated after compaction:\n\
         todo list accepted — 3 items (1 completed, 1 in progress, 1 pending)\n\
         [x] 1. extract the trait\n[~] 2. update call sites\n[ ] 3. delete the old impl")] })
```

The web panel re-renders from `seq 140` alone — no request. The re-injection at `141` was built
from `latest_todo_list`, which returned `140`'s list because journal events are outside
`Shadow`'s reach. `DB_SCHEMA_VERSION` never moved, and the model's context after compaction
contains the plan it made at `seq 89`, in the same bytes it saw then.

---

## 10. Interactions with the concurrent capability specs

Named because five sibling specs are being written in parallel and each touches something here.
**None of these are ruled by this document**; they are handed over.

| Sibling | The interaction | Who decides |
|---|---|---|
| **Compaction** | **Settled 2026-09-01, and this row is now a record rather than a handover.** §5.4's hook is `CompactionHooks::after`, defined in `core` and implemented in `server` by `ServerCompactionHooks`, which `dispatch_submit_turn` wires in; `EventSink` gains **no** raw-event read for todo's sake, which is what this spec asked for. Compaction lands **before** this item and ships a trivial `after` body; **this item extends that body** rather than adding a hook — the correction the cross-review forced, after both specs had deferred the caller to each other. §5.5's range is discharged by compaction.md §8.1's own theorem and re-tested here against the real range. **Still compaction's and still open:** whether the compactor recognises `TODO_REINJECTION_HEADER` and skips re-summarizing that block — hermes's second half, and why §5.3 makes the constant `pub`. **Consumed 2026-09-02** (todo-plan.md Task 5): the body is extended, `crates/core/src/compaction.rs` changed by **zero lines**, `ServerCompactionHooks` has **exactly one** `todo_reinjection` call site and `core` has none — §5.4's landed block has the measurements | **compaction spec** — decided and consumed, except the header-skip |
| **Memory** | **Three live collisions, and memory.md §9.3 raised the first one before this document existed.** (a) *The catalog slot*: both specs append a tool after `glob`; §1.4 concedes the ordinal and claims only "append, never insert", so design.md 3.3's amendment names whichever lands first (this plan's Amendment 1 must be written to survive either order). (b) *The read-back asymmetry*, which memory.md §4.2 states correctly and which this spec confirms: memory's state is on the filesystem and `ToolContext::fs` reaches it, so memory gets read-back free; todo's state is in the log and `ToolContext` cannot reach it, which is why §1.2 rules write-whole-list. **This spec adds no field to `ToolContext`**, so memory.md §4.2's "no field is added" argument stands unchanged — the thing memory.md asked to be told. (c) *The version constants*: both predict +1 to `SCHEMA_VERSION` and `PROTOCOL_VERSION`, so §7 is stated as a delta and the two may batch into one bump | **whoever orders the batch**, for (a) and (c); already settled for (b) |
| **Skills** | skills.md §11.4 finds "*no coupling*" from its side, and this spec agrees on the mechanism but names two things it did not. (a) skills.md Ruling S8 adds **`UserOrigin::Skill`**, a fifth member of the field enum §5.2 uses — no conflict (this spec takes `Synthetic`, which already exists) but the enum is now growing and both clients match it exhaustively. (b) The *experimental* coupling skills.md could not see: a skill **is** a candidate replacement for this tool. A planning discipline delivered as a named skill costs near-zero context until invoked, which is precisely the cost §0.1 says the tool must justify. **If skills land first, §0.1's control arm should be run against a planning skill as well as against nothing**, or the experiment compares the tool only against silence | **skills spec** for (a); **this experiment's own design** for (b) |
| **Subagents** | [subagents.md](subagents.md) §380 refuses to default and hands the question over in so many words — "*Whoever lands one of them inherits this question and must answer it in their own spec rather than defaulting*" — and its §1073 records that opencode's `todowrite: deny` "*is not adopted because we have no todo tool to deny*". **Answered below, §10.1**, rather than handed back | **this spec** |
| **MCP / extension protocol** | If a todo tool can arrive from a subprocess, `Tool::journal_mirror` (§4.4) must have an answer for an out-of-process tool that wants to mirror — probably "it cannot", since the return type is a `JournalEvent` from a closed enum | **extension-protocol spec** |
| **Permission policies** | opencode permission-gates its todo tool. Under `AllowlistPolicy` this is `Allow` with no code change (§1.4); a blast-radius classifier would need to classify one more tool that touches nothing | **permission spec** |

### 10.1 A child session does not get the todo tool

subagents.md asked for a ruling rather than a default, so here is one.

> **Ruling: when subagents land, a child session's tool catalog **excludes** `todo`. opencode's
> own default (`todowrite: deny` for subagents), adopted for a reason this spec can state
> precisely rather than by imitation.**

Three reasons, in order of weight:

1. **The tax is per-session and permanent; a child session is short by construction.** §0.1's
   number 1 — the schema plus prompt snippet in every `Preamble` — is paid in full by a child that
   runs four steps and returns a string. That is deepagents' complaint in its sharpest possible
   form, and refusing it costs nothing a child wanted.
2. **A plan the parent cannot see is a plan for nobody.** A child has its own `SessionId` and
   therefore its own log, so `latest_todo_list` (§4.5) scopes cleanly and there is no
   cross-contamination — but by the same token the parent's panel and the parent's re-injection
   never see the child's list, and the child's list dies with the child. deepagents forwarded
   parent state to children **minus `{messages, todos, structured_response}`** for the same
   reason: a todo list is not shared context.
3. **It keeps §0.1's measurement interpretable.** Two planners in one task run would make the
   per-task token totals in §0.1 number 3 a sum over agents rather than a measurement of one
   agent's behaviour. **The measurement excludes child sessions**, which is stated here and
   carried into the instrument's own definition.

**Revisit trigger, named:** a child session that is itself long and multi-step — a subagent doing
a whole refactor rather than a search. At that point reason 1 inverts and the ruling should be
re-argued, not quietly kept.

**What this does not decide:** the *mechanism*. This repo has no per-child catalog vocabulary
today, and inventing one here would be taking the subagents spec's decision. This ruling says
`todo` is on the excluded side of whatever line that spec draws.

---

## 11. Open questions

**Q1 — `priority`, and whether list order is really enough.** §2.1 refuses it because two
orderings can disagree. Open: whether a list long enough to need grouping arrives at all, given
`MAX_TODO_ITEMS`. **Revisit trigger:** the first rendered list where reading order is visibly the
wrong order.

**Q2 — Does the tool need a read call after all?** Every corpus tool that has one (hermes: omit
`todos` to read) has it for a client, not for the model — the model already has the list in
context. Open: whether a *resumed* session, where the model's context was rebuilt by `project()`
from a log whose todo `ToolResult`s were shadowed by compaction, leaves the model without its own
list and with no way to ask. §5 is the intended answer; if it turns out to be insufficient, a read
call is the fallback and it costs a schema field, not a seam.

**Q3 — Is `Tool::journal_mirror` a seam or a special case wearing a trait's clothes?** §4.4 adds a
trait method exactly one tool overrides. It is generic in shape and singular in practice. Open:
whether a second implementor ever appears — and the honest candidates are few, since diffs
deliberately did *not* route through a tool. If none appears by the time this experiment is
decided, removing the tool should remove the trait method with it.

**Q4 — The TUI's missing panel, which is now the second instance of one question.** §6.3 refuses a
TUI panel; diffs.md §10 Q10 refuses a TUI diff view. Both are the same asymmetry — gui.md §4.3's
`NOT_PORTED` discipline tracks the *GUI's* losses and nothing tracks the TUI's — and the second
instance is the point at which it should be ruled once rather than deferred twice.

**Q5 — Rejection as a teaching channel, unmeasured.** §2.2's whole case rests on a model
self-correcting from a `ToolFailure` that names the four legal statuses. That is a claim about
model behaviour and nothing here measures it. **It should be measured by §0.1's run**: count
`ToolOutcome::Failed` results from `todo` calls and how many were followed by a corrected retry.
If models routinely fail twice on the same list, the closed enum is costing more than jcode's
shim and §2.2 was wrong.

**Q6 — Goals, acceptance criteria, and whether a plan without them is the wrong artifact.**
deepagents removed its todo list and dcode filled the gap with `/goal` — "*a persistent objective
plus acceptance criteria*" — graded by a rubric middleware with read-only repo access. That is a
materially different bet: not "what are the steps" but "what does done mean." If §0.1 removes this
tool, the honest follow-up experiment is dcode's, not a better todo list.

*Amended 2026-09-20 ([permission-modes.md](permission-modes.md) §10, §13.2 Q1;
permission-modes-plan.md Amendment list, spec §15).* **Plan mode landed WITHOUT goals or acceptance
criteria and WITH this tool's list as its output home**, so Q6's question is **unchanged and
unabsorbed** — nothing about plan mode answers "what does done mean," and it was declined rather
than deferred: permission-modes.md §10 refuses an `ExitPlanMode` tool, a plan file and a
`<proposed_plan>` block, leaving the todo list plus the assistant's own reply as the whole artifact.
The dependency runs the other way and is registered at permission-modes.md §13.2 Q1: **if §0.1's
default of removal fires, plan mode keeps working and loses its artifact**, falling back to prose
alone — t3code's shape, survivable, and a second experiment's result reaching into a first one.

**Q7 — The ungated `log/events` / `stream/subscribe` schema gap, inherited twice over.**
protocol-amendments-gui.md Q11 found it; diffs.md Q9 recorded that its bump was the second
consecutive additive one relying on the reprieve. This is the third. The first non-additive bump
turns a refusal into a silent misread, and counting it once more without fixing it is the whole
observation.

**Q8 — Model-conditionality, and the experiment's shelf life.** claude-code deprecated `TodoWrite`
on frontier models specifically. A result measured on one model is a result about that model.
Open: whether §0.1's run should be repeated per model in the `[models.*]` roster, and what a split
verdict (helps a small local model, hurts a frontier one) would mean for a catalog that is fixed
at session start.

**Q9 — "One function" is currently two implementations and a table only one of them reads.**
*Raised 2026-09-02 by todo-plan.md Task 11's own measurement.* todo-plan.md's Global Constraint 19
says the panel's hide predicate (§6.2 item 1) and the re-injection's skip predicate (§5.3) are
**one function**, and — since they are in different languages — that "one function" means one Rust
predicate with a byte-identical TypeScript twin **and a shared test-case table both sides read**.
Two of those three landed. `web/tests/fixtures/todo-liveness-cases.json` is the shared table and
`web/src/projection/todo.test.ts` reads it; `crates/events/src/todo.rs`'s
`todo_list_is_live_cases` asserts **the same five cases by hand** and does not read the file. So
the equivalence is enforced by a human keeping two lists in step, which is the failure mode the
constraint was written to prevent — one case added on the TS side is caught, one added on the Rust
side is not, and a case *changed* on either side is caught nowhere. `web/src/projection/todo.ts`'s
own header comment already asserts the stronger arrangement ("*proven equivalent by a shared
test-case table both `todo.test.ts` and `crates/events/src/todo.rs`'s own `todo_list_is_live_cases`
test read*"), which is not true today. Open: whether the Rust test should `include_str!` the JSON
fixture — the mechanism `crates/core/src/config.rs`'s self-reading test already establishes in this
repo — or whether two hand-kept lists is the honest cost of a two-language predicate. **Revisit
trigger:** the first case added to either side, or `todo_list_is_live` changing at all.
