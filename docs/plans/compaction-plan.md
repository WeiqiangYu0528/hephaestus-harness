# Implementation Plan — compaction (the guard, the two tiers, the method that was always there)

Executable by implementer subagents working test-first. **Fifteen tasks** in dependency order;
each is self-contained given the Global Constraints plus that task's own text, and each is
independently re-launchable from a partially-built tree. The tree compiles and
`cargo test --workspace` is green **after every task**, not only at the end.

Spec: **[docs/design/compaction.md](../design/compaction.md)** (2026-09-01) — **authoritative**.
Its rulings are decided; this plan sequences them and does not re-open them. Where implementing
one surfaces a contradiction with a sibling spec, it goes in
[Amendments this plan requires](#amendments-this-plan-requires) rather than being patched
silently.

Parent decision record: **[docs/design.md](../design.md)** — 2.1, 2.7 (binding), 3.2 (the ruling
this work both implements and amends), 3.4, 4.3, 5 item 9. Siblings, all merged and shipped:
[events-crate.md](../design/events-crate.md) §2.1/§2.2/§3/§6/§8.2;
[server-crate.md](../design/server-crate.md) §4.1/**§4.2a**/§5.3/§6.4/§6.4.6;
[core-crate.md](../design/core-crate.md) §7/§8.1/§11;
[providers-crate.md](../design/providers-crate.md) §2.3/§5.5;
[protocol-amendments-gui.md](../design/protocol-amendments-gui.md) §6;
[web-client.md](../design/web-client.md) §9/§10.4; [tui-crate.md](../design/tui-crate.md) §5.

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the **Shadow-summary compaction** row's
hypothesis stub is binding and **Task 15 replaces it with a hypothesis, a measurement plan and a
result block**, in the form the TUI, Linux-sandboxing and GUI rows already use.

Form and closest content precedent: [diffs-plan.md](diffs-plan.md) (a subsystem lighting up a
pre-registered wire method behind its own spec, with binding Global Constraints, an amendments
list applied by one closure task, and an experiment result that records falsified
sub-predictions).

---

## What this plan owns

design.md §5's v1 cut-line orders nine items. **This plan owns item 9, both halves.**

| design.md §5 item | Owner |
|---|---|
| 1–8 | shipped |
| **9 — compaction, pruning tier AND shadow-summary tier** | **this plan, Tasks 1–15** |

**Not in scope, by ruling, and a task that seems to need one is a plan defect to raise rather
than a scope to reinterpret:**

- **No new crate, no new boundary row, no new dependency.** compaction.md §1.1.
  `scripts/check_boundaries.py` is not edited by this plan at all.
- **No sixth surface variant.** compaction.md §5.1. `SurfaceEvent::VARIANTS` stays 5.
- **No new event vocabulary.** No `JournalEvent` variant, no `ShadowCause` variant, no
  `CompactionStrategy` variant, no `AppendError` variant, no field added to any of them.
  compaction.md §0.1.
- **No tokenizer**, no token-estimating dependency, no `DEFAULT_CONTEXT_WINDOW`.
  compaction.md §2.3.
- **No seventh tool.** design.md 3.3 is untouched; the model never calls `compact` and never
  gets a retrieval tool for pruned content (compaction.md §12 Q6).
- **No background thread, no async, no second provider call for auditing.** compaction.md §4.6,
  §4.7.
- **No `/context` visualiser, no extension hooks, no resume dialog.** compaction.md §9.2.
- **No REPL verb.** compaction.md §9.1 leaves it to cli-crate.md; Task 15 records it as an open
  question rather than answering it.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**
Code comments cite these by number, as `core`'s, `gateway`'s and `vcs`'s do.

### Inherited — preconditions, not suggestions

1. **No async runtime.** No `tokio`, `async-std`, or `futures`, transitively included. Every
   provider call this plan makes is a blocking `Provider::stream` on the dispatch thread
   (compaction.md §4.7). A task that spawns a thread for a summarization call has contradicted
   that ruling and must raise it.
2. **No new dependency, internal or external.** `scripts/check_boundaries.py` is not edited.
   `ALLOWED` and `EXTERNAL` are untouched in every row. A task that believes it needs an edit has
   found a spec defect (compaction.md §1.1).
3. **No `HashMap`/`HashSet` anywhere iteration order can reach an event, a serialized value, or a
   rendered string** (CLAUDE.md, Determinism). `Vec`/`BTreeMap`. This bites twice: the new
   `declared_calls` index in `EventLog` (Task 1) and the node walk in the pruning tier (Task 6),
   whose order decides which nodes get pruned and therefore what the log says.
4. **No floats in the trigger.** compaction.md §2.4's arithmetic is `u64` integer throughout, so
   the decision is bit-reproducible under the replay runner. A task that reaches for `f64` to
   express a percentage has broken the determinism claim (Constraint 3's sibling).
5. **`SessionStore` stays the single writer** (server-crate.md §2.3). This plan opens no
   connection, adds no table, no column and no index, and does not touch `DB_SCHEMA_VERSION`.
6. **`Server::handle` stays a pure `(state, frame) -> Vec<frames>` function.** `turn/compact`'s
   handler makes a blocking provider call on the dispatch thread, exactly as `handle_submit_turn`
   already does for a whole turn. "Pure" means no threads and no sockets of its own, not no
   syscalls (diffs-plan.md Global Constraint 7, quoted). A task that adds a *thread* here is a
   violation; a task that makes a provider call is not.
7. **The closed surface is untouched.** `SurfaceEvent::VARIANTS` stays 5, `surface_set_is_closed`
   does not move, and `project()` continues to ignore every `JournalEvent`.
8. **The `Preamble` is never shadowed and never rewritten.** design.md 2.7. Structurally
   guaranteed against `Replace` (a `SurfaceRange` never contains `Preamble`) and by
   `AppendError::PreambleUnshadowable` against `Supersede`; no task may weaken either.
9. **Constants cite provenance.** Every constant added to `crates/core/src/config.rs` carries a
   `PROVENANCE:` comment naming a peer harness default with a file reference, a measured local
   observation, or `PROVENANCE: NONE — an invented bound, flagged as such`. The existing
   `every_constant_has_a_provenance_comment` test covers them automatically; a task that adds one
   without a comment fails the build, which is the mechanism working.
10. **No exhaustive match gets a `_` arm** — on `Readiness`, `CompactionOutcome`,
    `CompactionUnavailable`, `CompactionStrategy`, `ShadowCause`, `ShadowOp`, `JournalEvent`,
    `Capability`, `ErrorData`, `Response`, or `Request`. Adding a variant must be a compile error.
11. **Lints unchanged:** `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]`, edition 2024,
    default `cargo fmt`.
12. **Test-first**, inline `#[cfg(test)] mod tests` unless the task says otherwise (worked
    examples and end-to-end suites live in `crates/*/tests/`).
13. **Amend in the same commit.** When behaviour differs from what a spec says, the spec changes
    in that commit or the change does not land (CLAUDE.md). Amendments this plan already knows it
    needs are listed at the bottom; a new one is raised, not absorbed.

### Specific to this plan

14. **`events::SCHEMA_VERSION` does NOT move.** compaction.md §7. Two *doc comments* change
    (Task 1) and a doc comment is not an event-vocabulary change. A task that bumps it has either
    added vocabulary — which is Constraint 15's stop condition — or over-bumped, which
    invalidates every local session on disk for nothing. If a task believes it must bump, stop and
    report.
15. **`protocol::PROTOCOL_VERSION` bumps by exactly one, in exactly one task (Task 9), and never
    ahead of the change** (protocol-amendments-gui.md §6.2). Every task before 9 leaves it alone;
    every task after 9 must not touch it. `DB_SCHEMA_VERSION` does not move at all.
16. **Honesty states are values, never errors.** No function in `core::compaction` returns
    `Result<_, NoContextWindow>`. `Readiness` and `CompactionOutcome` are the return channels for
    unavailability, nothing-to-do and rejection (compaction.md §2.3, §6.2 — `sandbox::confine`'s
    shape). A task that adds a `?` where a `Readiness` belongs has broken the doctrine.
17. **A failed compaction leaves the projection byte-identical.** compaction.md §4.6. On any
    audit failure, `CompactionRejected` is appended and **no `Shadow` is**. The test for every
    rejection path asserts `project(&log).model_view()` equality against the pre-compaction
    context, not merely that no panic occurred.
18. **Prune before summarize, always, and never the reverse.** compaction.md §4.2: the log's own
    append checks make the reverse order illegal (`check_not_shadowed` rejects a `Supersede`
    whose target sits inside an existing `Replace` range). A task that reorders the tiers will be
    caught by `AppendError::AppendIntoShadowedRange` at runtime; it must be caught by a test
    first.
19. **The summarization request never joins the session's cache lineage.** compaction.md §4.5:
    it does not update `Agent::witness` and emits `MetricSample::Tokens` but **not**
    `MetricSample::CachePrefix`. A task that instruments it like an ordinary step has corrupted
    design.md 2.7's own measurement with harness-caused noise.
20. **`ModelContext` gains no public constructor.** Task 2 adds `project_for_summary`, a second
    *projection function over a real log* — not a builder. No `ModelContext::new`, no
    `Deserialize`, no field setter. If a task needs a context that is not a projection of a log,
    it has found a spec defect (compaction.md §4.5).
21. **The web client's partition and total records are part of the deliverable, not follow-up.**
    A task that lands a Rust variant and leaves `npm --prefix web run check` red has not finished.
    `scripts/check_boundaries.py` and `npm --prefix web run check` are gates.
22. **`crates/tui/` will change, and the prediction is non-zero.** diffs.md §7 predicted zero here
    and was falsified by 23 lines because `app.rs`'s `Response` match and `render.rs`'s
    `ErrorData`/`Capability` matches are exhaustive with no `_` arm. `Response::Compacted` forces
    an arm by the same mechanism. Task 13 does the deliberate work on top; no task may add a `_`
    arm to dodge it. **The change reaches `crates/tui/tests/` too, and that half is deliberate
    rather than forced:** `end_to_end.rs`'s method checklist pins a *set equality* whose message
    asserts "compaction still has no path at all", so `Command::Compact` breaks it by design
    (Task 13).
23. **Every version constant and every census count is a DELTA over the value at the moment the
    task runs — never an absolute** (added after cross-review, 2026-09-01). Five sibling
    capabilities were specified concurrently with this one and land in an endorsed order
    (compaction.md §8.7) this plan must not encode as arithmetic: "current+1", "unchanged", "one
    lower than before" are the legal forms, and the "before" number is *captured* in the same
    task, not remembered from a spec written earlier. A parenthetical derived value is allowed
    where it helps a reader — *"3 under the endorsed order, derived"* — and must be marked
    derived. **No written test may assert an absolute global constant**: a test that would say
    `assert_eq!(PROTOCOL_VERSION, 13)` instead captures the pre-task value and compares the delta,
    or is dropped in favour of the completion note recording both numbers (Task 9's and Task 10's
    notes already work this way). The one exception is `SurfaceEvent::VARIANTS == 5`, which is a
    closed-surface **stop condition** rather than a census — Constraint 7 and CLAUDE.md make a
    sixth variant a defect to report, so a different value there is a broken surface, not drift.

---

# Part I — the log (no protocol change, no version bump)

Tasks 1–2 change `events` only. `cargo test --workspace` stays green throughout and no constant
moves. This is deliberate: the precondition server-crate.md §4.2a states in so many words —
"**This must be fixed before `Capability::Compaction` moves to `served`**" — is cleared eight
tasks before anything flips it.

## Task 1: `events` — close the §4.2a hole, and correct two doc comments

**Files:** `crates/events/src/log.rs`, `crates/events/src/surface.rs`,
`crates/events/src/journal.rs`.

**The change.** `EventLog` gains `declared_calls: BTreeMap<ToolCallId, StepId>`, populated when an
`AssistantMessage` is appended (from `message.calls`, each entry `(call.id, message.step)`) and
drained when a call is answered — the same point `open_calls` is drained,
`Effect::OccupyAndAnswerCall`'s `apply` arm. `Shadow::Replace`'s **check 6c** consults
`open_calls` **and** `declared_calls`: a range containing a step with any declared-but-unanswered
call is rejected.

The reported error stays `AppendError::ReplaceAcrossOpenCall { range, call }` — **no new
variant** (Constraint 14/15: `AppendError` derives `Serialize`/`TS` and rides the wire, so a
variant would be a `SCHEMA_VERSION` bump). Its doc comment widens from "dispatched-but-unanswered"
to "declared-or-dispatched but unanswered", citing compaction.md §3.3.

The `Effect` enum's `AssistantMessage` arm must now carry the declared calls (it currently yields
a bare `Occupy { key }`). `Effect` is a private type; widening it costs no vocabulary. Iterate
`declared_calls` in `BTreeMap` order when reporting, exactly as check 6c already does for
`open_calls` "so the reported call is deterministic" (Constraint 3).

**Two doc-comment corrections, in the same commit** (compaction.md §4.2):

- `ShadowCause::Pruning { nodes_pruned }`: "Old steps were pruned to reclaim context space" →
  old **tool outputs** were pruned; `nodes_pruned` is the batch's total, carried on every shadow
  in the batch, in `VoidReason::TruncatedBatch`'s own precedent and citing it.
- `CompactionStrategy::Prune`: "Old steps were dropped outright" → retroactive tool-output
  eviction by age; `Summarize`'s comment gains the pointer that a `Replace` requires a `User`
  replacement.

**These are comments. `SCHEMA_VERSION` does not move** (Constraint 14), and the task's completion
note states the constant's value before and after to prove it.

**Tests first:**
1. **The §4.2a test the spec has been waiting for.** An `AssistantMessage` at step `s` declaring
   two calls; one gets `ToolCallDispatched`, the other nothing; a `Replace` over a range
   containing `s` is **rejected** with `ReplaceAcrossOpenCall` naming the **undispatched** call.
   Assert the same append is **accepted today** by capturing the current behaviour in the same
   commit's message, not by leaving a skipped test.
2. Once every declared call is answered (dispatched + `ToolResult`), the same `Replace` is
   accepted.
3. A `ToolCallSkipped` counts as answered-in-progress exactly as `ToolCallDispatched` does — it
   already yields `Effect::OpenCall`, so this asserts the two indexes do not double-count.
4. A `Replace` over a step whose `AssistantMessage` declared **zero** calls is accepted (the
   guard must not become "no `AssistantMessage` in range").
5. Determinism: with two undispatched calls in range, the reported `call` is the `BTreeMap`-least
   one, asserted by name.
6. **The premise behind Constraint 14's zero-bump prediction, proven not asserted:** a test or a
   completion-note grep showing no production path in `crates/` constructs `ShadowOp::Replace` —
   `core::eviction` appends only `Supersede`, and `dispatch.rs`'s `Request::Compact` arm is still
   `unreachable!` at this point in the plan. Record the grep output in the completion note.

**Done:** `cargo test --workspace` green; `crates/events/tests/worked_examples.rs`'s two
compaction examples still pass **unchanged** (they use fully-answered fixtures, so the widened
guard must not touch them — if either needs editing, the guard is too broad and that is a defect
to raise); `events::SCHEMA_VERSION` unchanged.

## Task 2: `events` — `project_for_summary`, the second projection

**Files:** `crates/events/src/projection.rs`.

```rust
/// The narrowed projection a compaction summarization request is shaped from
/// (docs/design/compaction.md §4.5). The SECOND and only other way to obtain a `ModelContext` —
/// and, like `project`, it constructs one exclusively from events already in this log.
/// Global Constraint 20: this is a projection function, not a builder.
pub fn project_for_summary(
    log: &EventLog,
    range: SurfaceRange,
    prompt: SystemPrompt,
) -> ModelContext
```

Returns: `system_prompt: Some(prompt)` — the caller's, replacing the session's; `tools: vec![]` —
pi's hardening achieved structurally; `nodes` — exactly the surviving nodes whose key falls inside
`range`, **post-shadow** (an already-superseded node projects as its replacement, an already-
replaced sub-range projects as its summary, which is what gives iterative summaries for free);
`replace_generation` — the same log-wide count `project` computes, since it is a fact about the
log, not about the slice.

Share the shadow-resolution walk with `project` rather than copying it; a second copy of
`covered_by_higher`/`shadow_replacement_body` is how the two drift.

**Tests first:** a context containing only in-range nodes, asserted by key; `tools` empty even
though the log's `Preamble` advertises six; the supplied prompt present and the session's absent;
a range containing an earlier `Replace` projects that summary node (the iterative case, and the
one that makes chaining state unnecessary); a range containing a superseded `ToolResult` projects
the replacement, not the original; an empty range yields `is_empty()`; `ModelContext` still has no
public constructor and no `Deserialize` (a compile-fail fixture, in the style `web/`'s
`@ts-expect-error` fixtures already use for its own `Exclude` proofs).

**Done:** `cargo test --workspace` green; `SCHEMA_VERSION` and `PROTOCOL_VERSION` both unmoved;
`grep -c 'fn project' crates/events/src/projection.rs` is 2.

---

# Part II — `core`'s policy, with no model call

Tasks 3–6 build everything that can be decided and done without a provider. At the end of Task 6
the pruning tier works end to end and nothing has been summarized, which is deliberately the
shape design.md 3.2's *original* v1 cut described — reached as a checkpoint rather than as a
release.

## Task 3: `core::config` — five constants and the relation between two of them

**Files:** `crates/core/src/config.rs`.

`COMPACTION_TRIGGER_PERCENT` (85), `COMPACTION_TARGET_PERCENT` (60), `RETAINED_TAIL_STEPS` (10),
`PRUNE_PROTECT_STEPS` (3), `MAX_COMPACTION_REJECTIONS` (3) — each with the `PROVENANCE:` comment
compaction.md §2.6's table gives, **verbatim**, including the two that read
`PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up` with §12 Q3 named
as the measurement that replaces them.

`SessionConfig` gains `context_window: Option<u32>` with a doc comment saying that `None` is the
ordinary state on the zero-config discovery path and that it disables the preventive trigger
rather than defaulting one (compaction.md §2.3).

**One relation is asserted, not commented:**

```rust
const _: () = assert!(PRUNE_PROTECT_STEPS < RETAINED_TAIL_STEPS,
    "compaction.md §4.3: the prune tier must be able to reclaim INSIDE the tail the summary \
     tier keeps, or the escalation stops being additive");
```

**Tests first:** the existing `every_constant_has_a_provenance_comment` covers the five
automatically — prove it still bites by adding a sixth without a comment in a scratch edit,
watching it fail, and reverting (record the observation in the completion note, do not commit the
failing state); a compile-fail fixture for the `const` assertion.

**Done:** `cargo test -p hephaestus-core` green; `SessionConfig`'s new field threaded through
every construction site in `crates/server/` and `crates/core/`'s own tests as `None`, so no
behaviour changes yet.

## Task 4: `core::compaction` — readiness and the budget

**Files:** `crates/core/src/compaction.rs` (new), `crates/core/src/lib.rs`.

The pure half, and it is genuinely pure: given a `&ModelContext` and the session's
`MetricSample::Tokens` history, decide.

```rust
pub enum Readiness {
    Ready { body_tokens: u64, body_budget: u64 },
    NoContextWindow,
    NoUsageObserved,
    BudgetExhausted,
}

pub fn readiness(cfg: &SessionConfig, tokens: &TokenHistory) -> Readiness;
pub fn should_compact(r: &Readiness) -> bool;      // the §2.4 comparison
pub fn deficit_tokens(r: &Readiness) -> u64;       // saturating, 0 unless firing
pub fn bytes_per_token(ctx: &ModelContext, latest_input: u64) -> u64;  // floored at 1
```

`TokenHistory` is the first and newest `MetricSample::Tokens` of the session — two `Option<u64>`s,
not a vector. `core` cannot scan the log (it holds none), so this is derived by the caller from
what `EventSink::context()` and the turn's own bookkeeping provide; Task 8 decides how the values
reach here and this task takes them as arguments so every case is testable offline.

All arithmetic `u64`, saturating, no floats (Constraint 4).

**Tests first:** one test per `Readiness` variant, by name; the threshold fires at exactly the
boundary and not one token before; `body_budget` saturates to 0 rather than underflowing when
`preamble + reserve >= window` and reports `BudgetExhausted`; `bytes_per_token` floors at 1 when
`latest_input` exceeds `context_bytes` (a real case for a very short context) and never divides by
zero; `deficit_tokens` is 0 when not firing.

**Done:** `crates/core/src/compaction.rs` contains no `dyn Provider`, no `dyn EventSink` and no
`Clock` yet — this task's whole surface is total functions over values, and a later task adding IO
to these signatures is a defect.

## Task 5: `core::compaction` — the cut chooser

**Files:** `crates/core/src/compaction.rs`.

```rust
pub enum Cut {
    Chosen { summarizable: SurfaceRange, prunable: SurfaceRange },
    NothingToDo,
}
pub fn choose_cut(ctx: &ModelContext, unanswered: &[StepId]) -> Cut;
```

compaction.md §3.2's rules: the summarizable head is `first_live ..= n - RETAINED_TAIL_STEPS`; the
prunable region is `first_live ..= n - PRUNE_PROTECT_STEPS`; `first_live` is the lowest step not
already covered by an existing `Replace`; a summarizable head of fewer than two steps is
`NothingToDo`; **no range may contain a step in `unanswered`** — the head is truncated to end
before the earliest such step, and if that leaves fewer than two steps the result is
`NothingToDo`.

The `unanswered` list is the policy-side mirror of Task 1's guard (compaction.md §3.3's "policy
convenience over a guarantee"). It is a `&[StepId]` argument, not a query, so this function stays
total and offline-testable; Task 8 supplies it.

Walk the context's nodes in projection order (`Vec`, Constraint 3).

**Tests first:** a fresh session with fewer than `RETAINED_TAIL_STEPS + 2` steps is `NothingToDo`;
the tail is retained exactly (assert the boundary step by number, both sides); the prunable region
extends past the summarizable head by exactly `RETAINED_TAIL_STEPS - PRUNE_PROTECT_STEPS` steps —
the property Task 3's `const` assertion protects, asserted here as behaviour; an unanswered call
at a step inside the head truncates the head before it; an unanswered call at step `first_live`
yields `NothingToDo` rather than an inverted range (the `SurfaceRange::new` refusal, reached
deliberately); a log with an existing `Replace` chooses a `first_live` after it, so the second
pass genuinely widens (`RangeAlreadyShadowed` would otherwise reject it — assert the widening,
not just the non-panic).

**Done:** `choose_cut` never constructs a `SurfaceRange` by struct literal (it cannot — the fields
are private) and every construction goes through `SurfaceRange::new` with the `None` case handled,
never `unwrap`ped.

## Task 6: `core::compaction` — tier 1, the retroactive prune

**Files:** `crates/core/src/compaction.rs`, `crates/core/src/eviction.rs`.

The first task that writes to the log. For each `Lane::Results` node in the prunable region,
oldest first, whose target is **not already superseded**, append
`Shadow { op: Supersede { target }, replacement: ToolResult { preview }, cause: Pruning { nodes_pruned } }`,
accumulating `reclaimed_bytes = full_body_bytes - preview_bytes` and stopping at
`reclaimed_bytes >= deficit_bytes` or at the region's end.

Bracket the batch with `CompactionStarted { range: prunable, strategy: Prune }` and
`CompactionCompleted { shadow }` naming the **last** shadow (compaction.md §5.2's invariant).
A batch that prunes zero nodes appends **neither** — not an empty bracket.

`nodes_pruned` is the batch total on every shadow in the batch, cited to
`VoidReason::TruncatedBatch`'s own precedent.

The preview is built by the same code `eviction.rs` uses (`PREVIEW_BUDGET`, the existing preview
builder) — **factor it out rather than copying it**; two preview builders is how an evicted result
and a pruned one come to read differently. Where eviction's preview names a side-car file path,
a pruned preview names the **`Seq` of the full `ToolResult` in this log**, which is the honest
pointer (compaction.md §4.2's named cost) and needs no filesystem write.

Whether the whole batch is one `append_batch` or a sequence of `append`s is this task's call, but
state which in a comment and why: `EventSink::append_batch` is all-or-nothing on
`SinkError::Invariant`, which is the property that makes a partially-applied prune impossible.

**Tests first:** a prune over a fixture with five oversized results supersedes them oldest first
and stops the moment the deficit is met (assert the *count*, so an off-by-one that prunes one
extra fails); an already-superseded node (evicted for size) is **skipped**, not re-superseded —
`AppendError::AlreadySuperseded` never surfaces; a node in the protected region is never touched;
the bracket events are present, in order, with `CompactionCompleted.shadow` equal to the last
`Shadow`'s `Seq`; a zero-node pass appends nothing at all; `project()` after the pass shows the
previews and `replace_generation` advanced by the node count; **and the ordering proof
(Constraint 18): appending a `Replace` over the same range first and then attempting this pass
fails with `AppendIntoShadowedRange`**, which is the test that pins why the tiers run in this
order.

**Done:** `cargo test --workspace` green; `grep -c 'PREVIEW_BUDGET' crates/core/src` shows exactly
one construction site shared by both callers.

---

# Part III — the summarizer

## Task 7: `core::compaction` — tier 2, the request and the audit

**Files:** `crates/core/src/compaction.rs`, `crates/core/src/prompt.rs`.

`prompt.rs` gains `SUMMARIZER_PROMPT`, one `const &str` in openclaw's fixed schema — *Goal /
Constraints / Progress / Decisions / NextSteps / CriticalContext* — plus openclaw's
identifier-preservation instruction (UUIDs, hashes, IPs and paths reproduced verbatim). It sits
beside the session prompt this module already owns, and its doc comment records that it is the one
model-facing string in the system that is not itself a logged event (compaction.md §4.5's stated
edge).

The pass:

1. `sink.summary_context(range, SystemPrompt(SUMMARIZER_PROMPT))` — **the one new `EventSink`
   method this whole plan adds** (compaction.md §4.5), in the exact shape of the `context()`
   method beside it, implemented in `server` over `SessionStore` by calling Task 2's
   `project_for_summary`. It returns a `ModelContext`, **never raw events**: `core` still cannot
   read a `JournalEvent` through the sink, which is what honours todo.md §5.4's explicit request
   ("*do not widen `EventSink` for todo*") while widening it for compaction's own reason. Every
   existing `EventSink` implementor — `MemorySink` and `step.rs`'s `InstantRecordingSink` — gains
   the method; a task that gives either a `todo!()` body has left a test double that panics under
   a future test.
2. `provider.shape(&narrowed, &cfg.params, sink.blobs())` — the session's params verbatim.
3. `provider.stream(&shaped)`, drained through `into_terminal_stream` so the terminality contract
   covers a pre-stream failure, exactly as `step.rs` does.
4. Append `MetricSample::Tokens` if the provider reported usage. **Do not append
   `MetricSample::CachePrefix`. Do not touch `Agent::witness`** (Constraint 19).
5. Audit (compaction.md §4.6's four checks, each a named function so each has a named test):
   terminality, no tool calls, non-empty, net reclamation in bytes.
6. Accept → `Shadow { Replace { range }, User { summary }, Summary { model, tokens_before, tokens_after } }`
   bracketed by `CompactionStarted`/`CompactionCompleted`. Reject → `CompactionRejected { reason }`
   and **no `Shadow`** (Constraint 17).
7. The circuit breaker: a per-`Agent` rejection counter; at `MAX_COMPACTION_REJECTIONS` tier 2 is
   disabled for the session and the final `CompactionRejected.reason` says so.

A provider failure (not a rejection — a transport error, a 401) is **not** an audit rejection and
does **not** enter the recovery ladder: compaction is not a step. It yields
`CompactionOutcome::Unavailable { NoProvider }` for the manual path and is silently skipped on the
automatic path, with `CompactionRejected { reason }` recording the provider's message so the
session's log still says what happened.

**Tests first, against a scripted provider:** each of the four audit checks rejects, with the
projection asserted **byte-identical** to the pre-compaction one (Constraint 17) — four tests, not
one parameterised one, because the failure messages are the point; an accepted summary produces
exactly one `Shadow` whose `cause` carries both token counts; the request carries **no tools** and
the summarizer prompt (assert on the `ShapedRequest`'s body, which is what actually crosses the
wire); `Agent::witness` is unchanged after a pass and the **next real request** therefore
attributes `HistoryRewritten` and not `SystemPromptChanged` (the Constraint 19 test, and the one
that would catch the subtlest possible bug here); the breaker opens at exactly
`MAX_COMPACTION_REJECTIONS` and tier 1 keeps running after it does; a range already containing a
summary node feeds that summary into the request (the iterative case).

**Done:** `cargo test -p hephaestus-core` green; `grep -n 'CachePrefix' crates/core/src/compaction.rs`
finds nothing.

## Task 8: `core` — the escalation, the two triggers, and the `CompactionHooks` seam

**Files:** `crates/core/src/compaction.rs`, `crates/core/src/turn.rs`,
`crates/core/src/recovery.rs`.

**The seam** (compaction.md §8.1), in `compaction.rs`, in `TurnControls`/`NoControls`' exact
shape: `pub trait CompactionHooks { fn after(...) -> Result<u16, SinkError>; }` — **one method,
not two** — plus `pub struct NoHooks` with a no-op implementation and
`Agent::set_compaction_hooks`, a **separate setter** rather than a constructor parameter, so every
existing `Agent::new` call site compiles unchanged (the reason `set_controls` is a setter, quoted
in its own doc). A task that adds a `before` half has contradicted compaction.md §8.1's deferral,
which memory.md §5.2 is the evidence for; raise it.

`after`'s `at` parameter is **the step following `range.last_step()`** and its `first_free_slot`
is the next unoccupied `Lane::Prelude` slot there; the return value is the next free slot, so the
two known consumers (todo.md §5, skills.md §11.2) compose in one call. Document, on the trait, the
trap both sibling architects need: an append at a step *inside* the shadowed range is permanently
rejected by `AppendIntoShadowedRange`.

**Who implements it** (compaction.md §8.1's ruling, and the answer to todo.md §5.4's table): the
trait is `core`'s, the production implementation is `server`'s, handed in by
`dispatch_submit_turn` alongside `LiveControls` and `ChannelApprover` and carrying the same
turn-scoped `Rc<RefCell<SessionStore>>` share, so it can read the log's journal events without
`core` gaining that ability.

**And this plan ships that implementation** (revised after cross-review, 2026-09-01). An earlier
draft of this task deferred the `server`-side implementor to todo.md's plan while todo's plan
deferred it back here, leaving a type both depend on owned by neither. Under compaction.md §8.1's
ownership ruling: **this task ships `NoHooks` and the setter in `core`; Task 10 ships
`ServerCompactionHooks` in `server` and wires it in.** `NoHooks` stays what `Agent`'s own tests
and every non-served construction use; it is not the production wiring.

**The escalation driver:** `pass(...) -> CompactionOutcome` — tier 1, re-measure in bytes
(compaction.md §4.4), tier 2 iff short, then the `after` hook. An explicit `strategy` from the
manual path runs exactly that tier and does not escalate.

**Trigger 1 (preventive):** one call at the top of `run_turn`'s step loop, immediately after the
existing `TurnControls::poll` block and **before** the `MAX_STEPS_PER_TURN` check and
`StepStarted`. The `TokenHistory` Task 4 wants is maintained on `Agent` as two `Option<u64>`s
updated where `step.rs` already appends `MetricSample::Tokens`; the `unanswered` list Task 5 wants
is derived from the just-completed step's `AssistantMessage` — at this point in the loop the
previous step's results have all landed, so it is normally empty, and that is the invariant the
site is chosen for.

**Trigger 2 (reactive) — and it is a scope addition, not an M1 consequence.**
`recovery_for(ErrorClass::ContextOverflow, attempt)` returns `Recovery::Compress` for
`attempt == 1` and `Abort` thereafter.

`run_step_with_recovery` does **not** "gain" a `Recovery::Compress` arm — **the arm already
exists** (`crates/core/src/turn.rs:480-490, at 4ef28f1`) and is a deliberate placeholder: it
carries a comment saying `recovery_for` never returns this in v1, a
`debug_assert!(false, "recovery_for returned Compress; v1 has no compaction to act on it with")`,
and a `return Ok(StepAttempt::Aborted)`. This task **rewrites that arm's body and deletes the
assert**: run one pass to the retained tail (no budget arithmetic — the provider already said we
were over) and re-issue the step. The comment's second half — that `Recovery` has five variants
and this match must stay exhaustive against all of them without a `_` arm — stays true and stays
written; only its "not reachable by construction of that function today" half is now false, and
that half is what the rewrite replaces.

`CONTEXT_OVERFLOW_ABORT_DETAIL` is rewritten (Amendment 8): the constant survives because the
`Abort` arm is still reachable, but its current text ("*no compaction is available in v1*")
becomes false the moment this lands.

**The pinning test that must be updated, by name:**
`crates/core/src/recovery.rs`'s `context_overflow_aborts_with_a_reason`
(`crates/core/src/recovery.rs:337-348, at 4ef28f1`) asserts
`recovery_for(ErrorClass::ContextOverflow, 1) == Recovery::Abort` **and** that
`CONTEXT_OVERFLOW_ABORT_DETAIL.contains("compaction")`. This task flips the first assertion (to
`Recovery::Compress` at attempt 1, `Recovery::Abort` at attempt 2, in the shape
`auth_never_retries_in_place` beside it already uses for a two-rung ladder) and keeps the second —
the rewritten detail still names compaction, now as "the compaction that ran and did not free
enough" rather than as an absence, so the assertion that made the test worth writing survives the
change. **This is a named test edit, not a "still green" claim**; the neighbouring
`recovery_for` table test over transient classes does not include `ContextOverflow` and is
untouched, which is the check that this is the *only* pinning site.

**Tests first:** the preventive check does not fire below the threshold and fires at it; it does
not fire when `Readiness` is any non-`Ready` variant (four tests, by name); a pass that returns
`NothingToDo` does not append a bracket; the escalation runs tier 2 only when tier 1 stopped
short, and runs neither when the deficit is already met; an explicit `Prune` strategy never
summarizes; `Recovery::Compress` fires once and the step is re-issued exactly once, then `Abort`
at attempt 2 with the rewritten detail; **the `after` hook fires exactly once per completed pass,
with `at` strictly greater than `range.last_step()`** — proven by a test hook that appends a
`UserMessage` and asserting it survives `project()` after the shadow (the M3 interlock, as a test,
before todo.md's own implementation exists to need it); **and compaction.md §8.1's theorem, which
discharges todo.md §5.5:** with two passes and two test re-injections, the second pass's range
begins at exactly the first re-injection's step, so `project()` carries exactly one live
re-injection — the assertion todo.md's plan pins from its side, pinned here from this one;
`context_overflow_aborts_with_a_reason` updated as above; `interrupted_is_never_emitted` and every
other existing `turn.rs` test still green.

**Done:** `cargo test --workspace` green; `crates/core/src/turn.rs`'s step loop has exactly two
seam calls at its top (`TurnControls::poll`, then the compaction check) and a comment saying why
the order is that way.

**Completion note, three required statements** (the first two added after cross-review,
2026-09-01):

1. **The third trigger is scope this plan added, and the note says so in those words.**
   `recovery_for(ContextOverflow, 1) → Recovery::Compress` is **not** ruled by M1 (a preventive
   threshold plus a manual command) or by M2 (both tiers ship). It is compaction.md §0.2's fourth
   ruling — the architect's — and §2.5's rung. The note records it as **a scope addition beyond
   M1/M2**, not as an M1 consequence, so the experiment record Task 15 writes attributes it
   correctly.
2. **Its dispatch-path justification, stated rather than inherited.** §4.7's single-dispatch-thread
   argument was written for the *preventive* site: the summarization call is "*the same call the
   very next line of the same loop is about to make*". That sentence does not describe the
   reactive site. The note repeats §0.2's argument for it: `run_step_with_recovery` is called
   *from* that same step loop, on the same thread and the same call stack, using the turn's own
   `Provider`, and the step it re-issues is the very request whose overflow opened the arm — so
   §4.7 site (a)'s ruling covers it verbatim (one blocking call, no thread, no channel), and the
   `attempt == 1` cap is what keeps it from becoming a loop of blocking calls. Any implementer who
   cannot reproduce that argument has found a spec defect and must raise it rather than ship the
   arm.
3. The two seam calls and their order, as above.

---

# Part IV — the wire

## Task 9: `protocol` — the response, the reshaped request, the capability flip

**Files:** `crates/protocol/src/request.rs`, `crates/protocol/src/response.rs`,
`crates/protocol/src/rpc.rs`, `crates/protocol/src/lib.rs`.

`Request::Compact`'s `range` and `strategy` both become `Option<…>` (compaction.md §6.1), with the
doc comments that ruling gives. `Request::METHODS` is **unchanged**; `Request::method()` and
`Request::capability()` are unchanged.

`Response::Compacted { session, outcome: CompactionOutcome }` plus `CompactionOutcome` and
`CompactionUnavailable` exactly as compaction.md §6.2 writes them. `Response::VARIANTS`
current+1. **`ErrorData::VARIANTS` unchanged** — a task that adds an error variant here has
contradicted §6.2's honesty ruling and must raise it.

`Capability::Compaction` moves into `served` in **both** `Capabilities::v1_without_loop` and
`Capabilities::v1_with_controls`, with a comment in `Diffs`'s own style naming the test it passes
("a build that can read a log and reach a provider, i.e. every build") and citing compaction.md
§6.3 **and** server-crate.md §4.2a as cleared by Task 1. `v1_with_controls`'s `not_yet_served`
becomes empty.

**Sequencing note, for the sibling capabilities rather than for this task's implementer**
(added after cross-review, 2026-09-01). This is the task that makes compaction *reachable in
production*, and therefore the task after which any `UserMessage` at the head of a session is
shadowable for real. The concrete case is skills': its catalog is a `UserOrigin::Skill`
`UserMessage` at step `(0, 0)`, so it sits inside the **first** `Replace` range any pass can
choose — `first_live` starts at the lowest step not already covered by a `Replace`, which on a
fresh session is step 0. Nothing in this plan protects it, and nothing should: compaction.md
§8.3's ruling is **re-append after**, not exclude, because "every step except the catalog's" is
not a `SurfaceRange` and cannot be made into one. With the hook-ownership fix above, that
mechanism now has a complete owner chain — `CompactionHooks` (Task 8, `core`),
`ServerCompactionHooks` (Task 10, `server`, trivial body), skills' own plan extending that body —
so no sibling has to build a protection this plan declined to build. **If skills lands before
this task's flip, nothing breaks either way**: the catalog is shadowable only once the capability
is served.

`PROTOCOL_VERSION` current+1 (Constraint 15). `Notification::METHODS` **unchanged** — a delta of
zero over its length when this task runs, not an absolute (protocol-amendments-gui.md §6.2's
"relative, not absolute" rule; 3 under the endorsed order, which is derived and not the
assertion).

**Tests first:** `Request::METHODS.len()` unchanged and `"turn/compact"` still present;
`capability()` still returns `Some(Capability::Compaction)`; a `Compact` with both fields absent
round-trips as `null`/`null` and one with both present round-trips too (the wire compatibility of
making a required field optional, asserted in both directions); every `CompactionOutcome` variant
serializes under its snake_case tag; `not_yet_served_is_not_method_not_found` still holds;
`v1_with_controls().not_yet_served.is_empty()` **asserted deliberately** and
`v1_without_loop().not_yet_served` still carries `Steering` and `Approvals`;
`every_seam_answers_not_yet_served` is amended so its walk stays meaningful (it iterates the
`without_loop` split) and its now-vacuous case over the controls split is asserted as emptiness
rather than left silently iterating nothing — **name this in the completion note, it is
compaction.md §6.3's predicted consequence and the plan's own check that the prediction was
right.**

**Done:** `cargo test -p hephaestus-protocol` green; the `PROTOCOL_VERSION` comment names
compaction.md §7; `ErrorData::VARIANTS` and `Notification::METHODS.len()` both printed in the
completion note, unchanged.

## Task 10: `server` — `dispatch_compact`, and the first retired `unreachable!`

**Files:** `crates/server/src/dispatch.rs`, `crates/server/tests/` (a new end-to-end file).

Delete the `Request::Compact { .. } => unreachable!(…)` arm and replace it with
`self.dispatch_compact(id, session, range, strategy, emit)`. This is the first `unreachable!` in
this file ever retired and the comment above it (which explains why the capability gate refuses
`Compaction` before `route`) goes with it.

The handler: load the session's log and summary; build ingredients exactly as
`dispatch_submit_turn` does (`self.ingredients.build(Path::new(&summary.cwd), &summary.model)`);
call one `core::compaction` entry point on the dispatch thread (Constraint 6); emit
`Response::Compacted { session, outcome }`. Store failures go through the existing `store_error`
path and nothing else reaches the error channel.

`SessionConfig::context_window` is populated here from the merged config's `[models.<name>]` table
(Task 3 added the field; this is where it gets a value). A profile with no `context_window` yields
`None` — the ordinary case, and the one the tests must cover.

**Ship `ServerCompactionHooks` and wire it explicitly, not by omission** (revised after
cross-review, 2026-09-01 — this replaces an earlier "wire `NoHooks`, todo ships the implementor"
step, which paired with todo's own plan deferring the implementor back here to leave the type
unowned; compaction.md §8.1's ownership ruling now puts it in this task).

`dispatch.rs` gains `ServerCompactionHooks`, a struct implementing
`core::compaction::CompactionHooks`, constructed in `dispatch_submit_turn` and handed to
`Agent::set_compaction_hooks` beside the existing `set_controls` call. It carries the same
turn-scoped `Rc<RefCell<SessionStore>>` share `LiveControls` and `ChannelApprover` already carry,
so a later consumer can read journal events without `core` gaining that ability.

**Its `after` body is trivial in this task, and that is the deliverable, not a stub.** It returns
`first_free_slot` unchanged and appends nothing, because compaction ships first under the endorsed
order and has no consumers yet. What ships correct here is the part later pipelines cannot re-do
cheaply: the wiring site, the store share, the lifetime, and the slot accounting. The doc comment
on the struct says exactly that, and names its two known extenders — todo.md §5's re-injection and
skills.md §11.2's catalog re-append (compaction.md §8.3) — as **extensions to this body**, not as
replacements for the struct and not as a second implementor of the trait. A `todo!()` body or a
`NoHooks` in this position would be the wiring point nobody can find; this makes the next
capability's insertion a diff inside one named function.

`NoHooks` is still what `Agent`'s own tests and every non-served construction use, and Task 8's
tests exercise the trait through it.

**Tests first:** a captured session compacts and returns `Compacted` with a non-empty `shadows`;
a session with too few steps returns `NothingToDo`; a session whose model has no `context_window`
returns `Compacted` for an **explicit** range (the manual path needs no budget) and
`Unavailable { NoContextWindow }` for `range: None` **when the request would have to compute a
deficit** — state which of those two the implementation does and pin it, because it is the one
place the manual and automatic paths could plausibly diverge; an explicit illegal range (crossing
an unanswered call) returns `RangeIllegal`, **not** an `AppendError` escaping to the wire; a bare
`Server::new` serves the method (the both-splits claim); a `Compact` frame arriving **mid-turn** is
deferred and answered after the turn (server-crate.md §6.4.4's ordering, asserted on frame order);
the automatic path end to end — a scripted session driven past the threshold emits
`CompactionStarted` → `Shadow`(s) → `CompactionCompleted` on `stream/event` **before** the next
`RequestStarted`, and the next request's `MetricSample::CachePrefix` carries
`break_reason: HistoryRewritten` (compaction.md §0.1 measurement 2 — the assertion that proves an
instrumentation path shipped correct and unexercised); the load-budget suite still passes with
shadows in the log; **and `ServerCompactionHooks`' own two tests** — a served turn that compacts
calls `after` exactly once with an `at` strictly greater than `range.last_step()` (asserted on the
hook, so the wiring is proven and not merely written), and the trivial body returns
`first_free_slot` unchanged and appends nothing, which is the assertion a later extender edits
rather than deletes.

**Done:** `grep -c 'unreachable!' crates/server/src/dispatch.rs` is one lower than before (record
both numbers); `Server::handle` still returns `Vec<ServerMessage>` and spawns no thread
(Constraint 6); `python3 scripts/check_boundaries.py` green **with no file edited** (Constraint 2).

## Task 11: `ts-rs` regeneration, the drift test, and the census

**Files:** `web/src/wire/generated/**` (regenerated), `web/src/wire/kinds.ts`,
`crates/protocol/tests/` (whatever the drift test needs).

Run the generator. The drift test has been red since Task 9; this is where it goes green.
`kinds.ts`'s runtime census gains `compacted` and the two new supporting enums.

**Tests first:** the drift test passes; `kinds.ts`'s counts match the Rust census constants —
including the ones that did **not** move, which is this task's own check on §0.1's prediction;
`Request::Compact`'s optional fields generate `SurfaceRange | null` and
`CompactionStrategy | null`, not `undefined`-shaped optionals (the `Option` mapping `ts-rs`
already uses for `retry_after_ms`, whose own doc records what goes wrong when the null arm is
dropped).

**Done:** `cargo test --workspace` green; `npm --prefix web run check` is red only on the total
records Task 12 fills in, and the completion note says which.

---

# Part V — the clients

## Task 12: `web/` — the re-bucketing, the projection, the command

**Files:** `web/src/runtime/methods.ts`, `web/src/projection/chat.ts`,
`web/src/runtime/reducer.ts`, `web/src/runtime/store.ts`, `web/src/ui/Transcript.tsx`,
`web/src/notported/**`, plus whatever total records `tsc` names.

`methods.ts`: move `"turn/compact"` from `NEVER` to `SLOT_BOUND`. **Both** bucket doc comments
change — `NEVER`'s currently reads "*plus `turn/compact`, which has no path in ANY client yet*"
and that clause is deleted, while `SLOT_BOUND`'s gains the reason it is not `CONTROL`: nothing on
the server blocks waiting for a client to ask for a compaction, so there is no deadlock for a
bypass to solve (compaction.md §6.4). This is the partition mechanism being used as designed —
"a *new* protocol method fails until someone buckets it deliberately" (CLAUDE.md) — applied to a
**re-**bucketing, which the `blob/put`/`blob/get` row already set the precedent for.

`chat.ts`: the existing `{ kind: "compacted", cause }` item gains the strategy and, for
`Summary`, the `tokens_before → tokens_after` delta it can already reach off the cause. A new
`"compacting"` state derived from a `CompactionStarted` with no matching
`CompactionCompleted`/`CompactionRejected` (compaction.md §9.1 item 3) — the projection stays
pure: no React, no IO, no `fetch`.

`reducer.ts`/`store.ts`: a `/compact` command issuing
`turn/compact { session, range: null, strategy: null }` through the ordinary slot, and one
rendered sentence per `CompactionOutcome` variant. `Response`'s total record gains `compacted`.

`notported/`: `/compact` becomes a `PORTED` row; compaction.md §9.2's six deferrals become
`NOT_PORTED` rows with their reason strings and, where they have one, their expiry condition (the
`/model` row's precedent, which "expired exactly as designed").

**Tests first (layer 1, no DOM):** the partition is clean and `turn/compact` is in exactly one
bucket; the projection maps every `CompactionOutcome` variant to a distinct rendered state; a
`CompactionStarted` with no terminator yields the compacting state and a later
`CompactionCompleted` clears it; a `CompactionRejected` clears it to a reason, not to nothing; the
`compacted` row shows the token delta for `Summary` and no delta for `Pruning` (the honesty rule
at field granularity — a `0 → 0` delta would be a lie).

**Done:** `npm --prefix web run check` green; `python3 scripts/check_boundaries.py` green.

## Task 13: `crates/tui` — the forced arm, and the deliberate work on top

**Files:** `crates/tui/src/app.rs`, `crates/tui/src/render.rs`, `crates/tui/src/command.rs`,
`crates/tui/tests/web_parity.rs` (regenerated fixtures), **`crates/tui/tests/end_to_end.rs`**
(added after cross-review, 2026-09-01 — see below; omitting it leaves this task landing red).

`Response::Compacted` forces an arm in `app.rs`'s exhaustive `Response` match — Constraint 22's
prediction, and the completion note records the line count so §0.1's accounting is measured rather
than assumed. On top of that: `Command::Compact`, the compacting state in the transcript, and the
`CompactionOutcome` sentences, matching what Task 12 renders so the two clients say the same thing.

`crates/tui/tests/web_parity.rs` pins the generated slash list against the `Command` enum by set,
by byte, and by regeneration command; regenerate rather than hand-edit, and `/compact` must appear
in `web/src/notported/`'s `PORTED` half or the `Exclude` proof fails to compile — which is the two
tables working, not an obstacle.

**`crates/tui/tests/end_to_end.rs`'s method checklist, which this task breaks and must fix**
(added after cross-review, 2026-09-01). That file's layer-2 walk ends in a **set equality** —
`assert_eq!(reached, &repl_list - &repl_only, …)` (`crates/tui/tests/end_to_end.rs:1174-1215, at
4ef28f1`) — whose failure message ends "*compaction still has no path at all — spec §4 (amended),
§11.2*". `"turn/compact"` appears in **neither** `repl_list` nor `repl_only` today, precisely
because that sentence was true: no client had a path. `Command::Compact` gives the TUI its first
one, and the equality is a set equality rather than a subset check, so this is a break either way:

- **Add `"turn/compact"` to `repl_list`** and drive it from the walk, in the shape the
  `session/delete` block beside it uses — that block is the file's own worked precedent for a
  method moving from "no TUI affordance" into the proven-reachable set, and its comment records
  the move rather than silently editing the list. Do the same: a comment naming this task and
  compaction.md §9.1 as what gave the affordance.
- **Rewrite the assertion message.** "compaction still has no path at all" becomes false in this
  commit; leaving it would be a passing test that lies about why it passes, which is the one
  failure mode a set-equality checklist exists to prevent. `repl_only` is **not** where
  `turn/compact` goes — the REPL's own verb is compaction.md §12 Q7, still unruled (Task 15
  records it open), so a `repl_only` row would assert a REPL affordance this plan does not ship.

`repl_only`'s own guard (every member must be in `Request::METHODS`) is untouched.

**Tests first:** the `Response::Compacted` arm renders each outcome; `/compact` parses with no
argument and rejects arguments (the harness owns the cut, compaction.md §6.1); `web_parity.rs`'s
four tests green after regeneration; `end_to_end.rs`'s checklist green **with `turn/compact` in
the reached set and the message rewritten**, not green by the walk avoiding the new command.

**Done:** `cargo test --workspace` green; `npm --prefix web run check` green; the completion note
carries `git diff --stat -- crates/tui` split into "forced by exhaustiveness" and "deliberate" —
with the `end_to_end.rs` checklist edit counted as **deliberate**, since it follows from
`Command::Compact` and not from an exhaustive match.

## Task 14: the end-to-end flow

**Files:** `crates/gateway/examples/scripted_daemon.rs`, `web/tests/e2e/compaction.spec.ts`.

`scripted_daemon` gains a mode whose scripted provider reports token usage large enough to cross
the threshold on a configured small window, and a second mode with no configured window. **This is
an example, not shipped code**, and it stays inside `gateway`'s existing `DEV_ALLOWED` row — no
boundary edit (Constraint 2).

`compaction.spec.ts` proves both halves: **(a)** an automatic pass — submit turns until the
threshold is crossed, the compacting state appears, the `compacted` row lands with its token
delta, and **no `turn/compact` frame crossed the wire** (asserted via the transport method-log
observer, which is what makes it a statement about frames rather than about React); **(b)** the
manual path — `/compact` on the no-window daemon renders the `NoContextWindow` sentence and no
control, the diffs `NoRepository` flow's exact shape.

**Tests first:** the two flows above; the `PORTED`/`NOT_PORTED` `Exclude` proof still compiles.

**Done:** `npm --prefix web run e2e` green; the wire-side assertion is present and would fail if
the client issued a request for a compaction the server performed on its own.

## Task 15: documentation closure, the amendments, and the experiment record

**Files:** `docs/design.md`, `docs/design/server-crate.md`, `docs/design/events-crate.md`,
`docs/design/core-crate.md`, `docs/design/provider-wiring.md`, `docs/design/web-client.md`,
`docs/design/tui-crate.md`, `docs/design/protocol-amendments-gui.md`,
`docs/design/compaction.md`, `CLAUDE.md`, `AGENTS.md`, `docs/experiments/README.md`,
`docs/plans/compaction-plan.md`.

Apply every amendment below. Then rewrite the **Shadow-summary compaction** row in
`docs/experiments/README.md` — today a one-line stub — into the full
Hypothesis / Measurement / Known-before-starting / Result form the TUI, Linux-sandboxing and GUI
rows use, and answer compaction.md §0.1 clause by clause, **including any count that came out
higher than predicted, named as a falsified sub-prediction rather than smoothed over**. The
precedent is the diffs block's own two falsified sub-predictions.

The measurements this task must actually run and record, not assert. **Every one is a delta
against a value captured before the plan's first task, never an absolute** — five sibling
capabilities were specified concurrently with this one and any of them may land between these
tasks, so a recorded absolute would be a claim about their work as much as about this plan's. A
task that cannot produce the "before" number captures it from the merge base rather than guessing
one:

- `events::SCHEMA_VERSION` and `server::DB_SCHEMA_VERSION` **unchanged** (the two headline
  predictions), and `protocol::PROTOCOL_VERSION` at exactly current+1 from the pre-Task-9 value.
- `SurfaceEvent::VARIANTS` unchanged and `surface_set_is_closed` unmoved — the one census this
  task may also state absolutely (**5**), because CLAUDE.md makes a sixth variant a stop condition
  rather than a number, so a different value there is a broken closed surface and not a stale
  count; `JournalEvent::VARIANTS` and `NAMES` unchanged; `Request::METHODS.len()` unchanged;
  `Notification::METHODS.len()` unchanged; `ErrorData::VARIANTS` unchanged; `Capability`'s arm
  count unchanged; `Response::VARIANTS` at current+1.
- `git diff --stat` proving `crates/providers/`, `crates/tools/`, `crates/sandbox/`,
  `crates/vcs/` and `crates/gateway/` (non-example) changed by **zero** lines, and
  `scripts/check_boundaries.py` by zero.
- `crates/tui/` and `crates/cli/` line counts, split into forced-by-exhaustiveness and
  deliberate — Constraint 22's prediction, checked.
- `Capabilities::v1_with_controls().not_yet_served` is empty, recorded as the milestone
  compaction.md §6.3 predicted.
- Which of compaction.md §12's twelve open questions are closed and which are not. Q1 and Q3 in
  particular **cannot** be closed without real use, and saying so is the answer.

**Done:** every citation in every amended section resolves; no spec section depends on an unruled
decision; compaction.md §0.1's prediction is answered item by item; `docs/experiments/README.md`'s
row no longer reads as a stub.

**Completion note (2026-09-02).** All twelve amendments applied. Amendment 8 was already done in
Task 8 and was verified here by reading `crates/core/src/recovery.rs` rather than trusted:
`CONTEXT_OVERFLOW_ABORT_DETAIL` is rewritten and kept, `recovery_for`'s doc names `Compress` at
`attempt == 1`, and the `Compress` arm's `debug_assert!(false, …)` is gone. **`AGENTS.md` gains
nothing, checked rule by rule** rather than assumed: the closed-surface rule holds
(`SurfaceEvent::VARIANTS` is 5), the boundary rule holds (`check_boundaries.py` byte-identical),
the retry-constant rule holds (the new constants carry `PROVENANCE:` comments the existing test
covers), and the deferred-capabilities rule is what this task satisfies rather than changes. The
cache-prefix rule's phrase "rewrite history after session start" is the one a careful reader
should pause on — compaction rewrites what the model *sees*, by **appending** a `Shadow` and never
by mutating, and the cost is reported by the `CacheBreakReason::HistoryRewritten` the vocabulary
already carried for it. Left as written, and the pause is recorded in the experiments README's own
result block rather than resolved by an edit nobody asked for.

**Measurements run, not asserted** (baseline `890c5a9`; where a line count matters the `cargo fmt`
commit `7ee55fd` that sits between the baseline and Task 1 is separated out and both numbers
given). `events::SCHEMA_VERSION` 3 → 3; `server::DB_SCHEMA_VERSION` 2 → 2;
`protocol::PROTOCOL_VERSION` 12 → 13 (current+1). `SurfaceEvent::VARIANTS` 5 and
`surface_set_is_closed` unmoved (`surface.rs:504` → `:509`, five lines of doc above it);
`JournalEvent::VARIANTS`/`NAMES` 30 → 30; `Request::METHODS.len()` 21 → 21;
`Notification::METHODS.len()` 3 → 3; `ErrorData::VARIANTS` 15 → 15; `Capability` arms 11 → 11;
`Response::VARIANTS` 19 → 20. `crates/providers`, `crates/tools`, `crates/sandbox`, `crates/vcs`
and `scripts/check_boundaries.py`: **zero** lines against both baselines.
`Capabilities::v1_with_controls().not_yet_served` empty, asserted by name at
`crates/protocol/src/rpc.rs:722` and `crates/server/src/dispatch.rs:4709`. `unreachable!` in
`dispatch.rs` 15 → 14. `SLOT_BOUND` 12 → 13, `NEVER` 6 → 5. `ALL_TUI_AFFORDANCES` 45 → 46,
`PORTED` 29 → 30, `NOT_PORTED` 16 unchanged.

**Three falsified or corrected sub-predictions, recorded rather than smoothed over** — the full
write-ups are in the experiments README's result block: (a) `crates/gateway/src` was predicted at
zero lines and changed by **one** real line (`context_window: None` in a test fixture's
`SessionConfig` literal — **struct-literal** exhaustiveness, a mechanism neither §0.1 nor
Constraint 22 thought about, both having reasoned only about `match` arms); (b) compaction.md §7
predicted `crates/cli/src/render.rs` would take a forced arm and it took **none** — `crates/cli`'s
127 attributable lines are all deliberate config work; (c) `Response::VARIANTS` moving broke
nothing in `web/`, because `RESPONSE_KINDS` has no consumer — six of `kinds.ts`'s ten census
arrays have none, a pre-existing gap now recorded in web-client.md §3.3 and CLAUDE.md.

**Constraint 22's split, as required:** `crates/tui` 659 lines total, 12 of them `7ee55fd`'s fmt,
leaving 647 — **20 forced** (`crates/tui/src/app.rs:1632-1651`, the `Response::Compacted` arm) and
**627 deliberate**. `crates/cli` 148 total, 21 fmt, 127 deliberate, **0 forced**.

**compaction.md §12: eleven open, one closed** (Q11, by the ruling §12 already made and confirmed
by construction). The per-question disposition is a table in §12 itself. **Q1 and Q3 cannot be
closed by this task and saying so is the answer**; **Q8 is unruled and is the one that most
directly gates this row's own outcome hypothesis**. The outcome half of the experiment stub —
whether an audited summary beats pruning-only in practice — is **unmeasured**, and the result
block says so rather than letting a green suite stand in for a week of use.

*(This task ran while a workspace gate was in flight and therefore did not itself run
`cargo test`, `cargo clippy` or `npm`. Every number above comes from `git show`, `git diff --stat`
and `grep` over the tree as it stands; no green-suite claim in the amended documents originates
here — those are the implementing tasks' own reports, cited as theirs.)*

---

## After Task 15

**The handoff, stated so no later plan can claim any part of it is unowned** (revised after
cross-review, 2026-09-01). This plan ships **both** halves of the hook mechanism: the trait
`CompactionHooks` plus `NoHooks` and the setter in `core` (Task 8), **and** the production
implementor `ServerCompactionHooks` in `server`, wired in by `dispatch_submit_turn` (Task 10),
whose `after` body is trivial because compaction lands first and has no consumers yet. Later
pipelines **extend that struct's body**. They do not write a second implementor, do not add a
second wiring site, and do not redefine the trait.

- **todo.md's re-injection** is the first consumer of `CompactionHooks::after` and is the next
  item in the coordinator's order. Its contract is compaction.md §8.1. **Its work is a body added
  to `ServerCompactionHooks::after`, which already exists and is already wired** — todo's plan
  does not ship the implementor (an earlier draft of this bullet said it did, and todo's plan said
  the reverse, which is the defect this revision closes). It should need no other change to this
  subsystem.
- **skills.md's catalog re-append** (its §11.2, ruled by compaction.md §8.3) is the second
  consumer of the same call and arrives two items later, and lands in the **same**
  `ServerCompactionHooks::after` body beside todo's. The `first_free_slot` accounting Task 8 ships
  and Task 10 threads is what lets both run in one pass; whichever lands second must **use** the
  seam, not redefine it. If either finds it insufficient, that is an amendment to compaction.md
  raised in that sibling's plan — **not a second hook mechanism and not a second implementor**
  (compaction.md §8.5).
- **Only those two consume the seam.** memory declined (next bullet), so compaction.md §8.7
  Note 1's "todo and skills and memory" was wrong and is corrected there.
- **memory.md needs nothing from this plan**: memory is a `Preamble` layer and survives compaction
  structurally (memory.md §5.5). What runs the other way is a constraint Task 4 already prices —
  `MAX_MEMORY_BYTES` is unreclaimable context and therefore shrinks `body_budget`
  (compaction.md §8.2).
- **compaction.md §12 Q1 and Q3** are owed and are not this plan's to deliver: they need a week of
  the maintainer's own long sessions, not a test.
- **§12 Q8 (what the replay runner does with a log containing shadows)** is the question that most
  directly gates the experiments README's own outcome hypothesis for this row, and it is unruled.

---

## Amendments this plan requires

Each names a section and its replacement or addition. None is applied by an early task; **Task 15
applies them**, and any task that trips over one must cite it rather than working around it.

***All twelve applied 2026-09-02 (Task 15).*** Amendment 8 was applied by Task 8, as its own text
says, and verified here. Four of the twelve needed a wording repair on contact and each is noted
inline below: Amendment 4's "the parenthetical at §10" is in fact in server-crate.md §5.3 (the
quoted text is unique, so it resolved); Amendment 5 cited `VoidReason::TruncatedBatch` where the
shipped enum is `SyntheticReason::TruncatedBatch`; Amendment 9's `NOT_PORTED` half named the wrong
table (the six deferrals are their own closed set, `diffDeferrals.ts`'s shape — compaction.md §9.2
is corrected in place); and Amendment 11's CLAUDE.md census phrase was stale from diffs and is now
delta-free rather than re-numbered, because a count in that file goes stale silently while
`kinds.ts` never does.

**Cross-checked against the sibling specs.** Amendments 1–3 are the maintainer's M2 override made
explicit in the three places design.md states the superseded cut. Amendment 4 retires a limitation
this plan's own Task 1 clears. Amendment 8 is a **defect in shipped code**, not prose, and it
predates this plan.

**Not listed here, deliberately: edits to the five concurrent sibling specs.** compaction.md §8
answers three questions those specs explicitly hand over — todo.md §5.4 (the hook's name, home and
whether `EventSink` widens), skills.md §11.2 and its Q4 (exclude the catalog or re-append it), and
subagents.md §12.2's three contracts. **Those cross-references are each sibling's to apply in its
own plan's closure task, not this one's**, because a plan that edits five specs it does not own is
how two architects overwrite each other. Task 15 records only that the answers exist and where
they live; if a sibling lands first and cites a §8 subsection that has moved, that is a citation to
repair, not a ruling to re-open.

### Amendment 1 — design.md 3.2's "v1 implements pruning only" is overridden by the maintainer

**Cause.** design.md 3.2's Choice cell ends "**v1 implements pruning only**". Maintainer ruling M2
(2026-09-01, compaction.md §0.2) ships both tiers together.

**Replacement text for design.md 3.2's Choice cell:**

> Composite design: shadow summaries (append a summary event that shadows a range — never mutate;
> dsh) applied in two-tier order (cheap pruning before expensive summarization; opencode) with
> audit-before-accept (openclaw safeguard). *Amended 2026-09-01, maintainer ruling: **both tiers
> ship together**, as an escalation — the deferral of the summary tier was a deferral of policy,
> not of cost, since `ShadowCause::Summary` and `CompactionStrategy::Summarize` were drawn in the
> same commit as their pruning counterparts and the tier costs no new vocabulary
> ([compaction.md](design/compaction.md) §0.1, §0.2). The two tiers act on **different targets** —
> pruning supersedes old tool-result bodies, summarization replaces a head range — which is what
> makes "cheap first" coherent and is the only order the log's own append checks permit
> (compaction.md §4.2).*

### Amendment 2 — design.md §5's cut-line item 9

**Cause.** "9. Pruning-only compaction (shadow-summary compaction is v1.1)". False after Task 8.

**Replacement text:**

> 9. Compaction, both tiers: retroactive tool-output pruning and audited shadow-summary
>    compaction, on a preventive threshold, a reactive `ContextOverflow` recovery, and a manual
>    `turn/compact` ([compaction.md](design/compaction.md), 2026-09-01)

### Amendment 3 — design.md's deferred list loses a member

**Cause.** The `Deferred with hypothesis stubs` list carries `shadow-summary compaction`.

**Text:** strike `shadow-summary compaction` from the list. The row stays in
`docs/experiments/README.md`, where Task 15 converts it from a stub into a hypothesis with a
result — the same move the TUI row made when it "graduated all the way out".

### Amendment 4 — server-crate.md §4.2a is resolved, and its four dependent rows with it

**Cause.** §4.2a is titled "Known limitation" and states "**This must be fixed before
`Capability::Compaction` moves to `served`**". Task 1 fixes it; Task 9 moves it.

**Text to append to §4.2a** (the section stays — deleting it would erase the record of a bug found
by reading the spec rather than by a failure):

> *Resolved 2026-09-01, [compaction.md](compaction.md) §3.3 and compaction-plan.md Task 1.
> `EventLog` now carries a `declared_calls` index populated from `AssistantMessage::calls`, and
> check 6c consults `open_calls ∪ declared_calls`, so a `Replace` over a step with a
> declared-but-undispatched call is rejected with the same `AppendError::ReplaceAcrossOpenCall`
> (its doc widened, no new variant). The alternative — refusing or shrinking the range at the
> caller — was rejected because the caller is `core`, which holds no `EventLog` and reaches the
> log only through `EventSink::context()`: a `ModelContext` exposes surviving nodes, not
> unanswered calls, so the "cheaper" fix would have needed a **new seam on `EventSink`** to
> deliver information `validate_surface` already had in a local field.*

**Consequential edits, all in server-crate.md, all Task 15's:** §5.3's method table row for
`turn/compact` ("**not served** — blocked on §4.2a") becomes served; the §6.4.6 table row
("**not served** — blocked on §4.2a, not on threading") becomes served in **both** splits with
compaction.md §6.3's reasoning; and the parenthetical at §10 ("*`Compaction` stays refused until
the §4.2a shadow-over-undispatched-call fix lands*") is closed with the date.

### Amendment 5 — events-crate.md: two vocabulary comments and one widened check

**Cause.** events-crate.md documents `ShadowCause` and the append checks; Task 1 changes what two
of them mean.

**Text to add:** `ShadowCause::Pruning` is retroactive **tool-output** eviction by age, not step
dropping, and `nodes_pruned` is the batch total carried on every member (`VoidReason::TruncatedBatch`'s
precedent); check 6c's description widens to "declared-or-dispatched but unanswered". **And the
§2.2 whole-step ruling is explicitly upheld, not merely untouched:** compaction.md §3.1 rules it
final and names the four corpus harnesses whose runtime snapping algorithms it makes unnecessary —
a ruling being *confirmed by its first real consumer* is worth recording where the ruling lives.

### Amendment 6 — core-crate.md: the loop grows a second boundary seam, and the ladder grows a rung

**Cause.** core-crate.md §8.1 documents the ladder as ending `ContextOverflow → Abort`, and the
turn loop as having exactly one boundary seam (`TurnControls::poll`).

**Text to add:** the ladder's `ContextOverflow` row becomes `Compress` at attempt 1 then `Abort`;
the step loop's top now carries two seam calls, in a fixed order (controls, then compaction) with
compaction.md §2.6's reason; §7's eviction sequence gains a cross-reference saying its preview
builder is now shared with compaction's pruning tier and why the two must not diverge.

**And §3.1's `EventSink` contract gains its fourth method.** core-crate.md §3.1 enumerates the
seam as `append` / `append_batch` / `context` / `blobs`; Task 7 adds `summary_context`. The text
must say what it is *not*, because that is the load-bearing half: it returns a `ModelContext`, so
`core` still cannot read a `JournalEvent` through the sink and "model-visible ⟺ logged" crosses
the boundary exactly as narrowly as before (compaction.md §4.5, and todo.md §5.4's request that
the seam not be widened to a raw-event read).

### Amendment 7 — provider-wiring.md §3.8: `[models.<name>]` gains an optional key

**Cause.** Task 3 adds `SessionConfig::context_window` and Task 10 populates it from the merged
config; provider-wiring.md §3.8 is where the `[models.<name>]` table's keys are ruled.

**Text to add:** an optional `context_window` integer per profile; absent by default; **discovery
never supplies one** (provider-wiring.md §3.9's zero-config path knows no windows), and the
consequence is stated where a reader will look for it — the preventive compaction trigger is
unavailable on the discovery path and reports `NoContextWindow` rather than guessing
(compaction.md §2.3, §12 Q1).

### Amendment 8 — `crates/core/src/recovery.rs`'s `CONTEXT_OVERFLOW_ABORT_DETAIL` states something
that stops being true

**This is a code amendment, not a prose one, and it is the one item in this list that would be a
live defect if missed.** The constant reads:

> "*context overflow: no compaction is available in v1 to recover it, so the turn aborts rather
> than silently dropping history*"

and `recovery_for`'s doc says "*The recovery that belongs here is `Recovery::Compress`
(compaction), which v1 does not ship*". Both are false the moment Task 8 lands. The constant is
**kept** — the `Abort` arm is still reachable, after a `Compress` that did not free enough or in a
session whose readiness is not `Ready` — and its text is rewritten to say *that*, which is a more
useful diagnostic than the one it replaces. Task 8 does the rewrite; Task 15 checks it was done.

### Amendment 9 — web-client.md §10.4's slot-bound set, and §9's tables

**Cause.** §10.4's declared slot-bound set is enumerated in prose and has already been stale twice
(the ruling lists nine; batch G2 made it eleven without editing the list; diffs made it twelve).

**Text:** **re-count the set from `methods.ts` at the moment Task 15 runs and restate it at that
number** rather than incrementing the stale one, exactly as diffs-plan.md Amendment 3 did — the
count is `SLOT_BOUND`'s length as read, which is *current+1* over its pre-Task-12 length
(thirteen under the endorsed order, a derived value and not the target: five sibling capabilities
were specified concurrently and any of them could add a slot-bound method between now and Task 15,
which is exactly how this list went stale twice already). Add the reason string for
`turn/compact`: *a manual compaction is an ordinary
request with none of the deadlock shape the three control methods have — nothing on the server
blocks waiting for a client to ask for one, so there is no deadlock for a bypass to solve
(compaction.md §6.4).* §9's `NOT_PORTED` table gains compaction.md §9.2's six rows; the `PORTED`
half gains `/compact`.

### Amendment 10 — protocol-amendments-gui.md §6's composing accounting

**Cause.** §6.2's "relative, not absolute" ruling is what lets later accountings compose without
editing §6.1's table; diffs.md §7 already composed onto it once.

**Text to append after the diffs sentence:**

> *A third accounting composes onto this one under the same rule:
> [compaction.md](compaction.md) §7's `PROTOCOL_VERSION` current+1 with **`SCHEMA_VERSION`
> unchanged** — the first amendment since this document to change the wire without touching the
> event vocabulary at all, which is what keeps Q11's ungated `log/events` / `stream/subscribe`
> gap exactly where it was rather than one bump closer to biting.*

### Amendment 11 — CLAUDE.md, in three places

- **The capability paragraph:** "`Compaction` is not served in either split (blocked on spec
  §4.2a, not on threading)" becomes served in both splits, joining `Blobs`, `Models` and `Diffs`
  as the fourth both-splits capability, with the note that this empties
  `v1_with_controls`'s `not_yet_served`.
- **The deferred-capabilities paragraph:** `shadow-summary compaction` leaves the list, and the
  paragraph gains a compaction result sentence in the same shape the diffs one has.
- **The Architecture opening:** "*Compaction, oversized-output eviction, forking, replay, and
  metrics are all the same mechanism*" is now demonstrated rather than promised — the sentence
  stands and gains a pointer to compaction.md as the worked proof, since the pruning tier is
  literally the eviction sequence applied by age.

`AGENTS.md` gains **nothing**: this plan adds no hard rule, and the closed-surface and
cache-prefix rules it already carries are exactly the ones compaction respects.

### Amendment 12 — tui-crate.md §5's command list

**Cause.** Task 13 adds `Command::Compact`.

**Text:** one row for `/compact`, saying it takes no argument because the harness owns the cut
(compaction.md §6.1) and naming the outcome sentences it renders.

---

## Open questions this plan does not answer

compaction.md §12 carries twelve, numbered (the count read off that section, not carried forward —
an earlier draft here said ten while Task 15 said twelve), and this plan closes none of them by
construction. *(Measured after the fact, 2026-09-02: still true. §12's own disposition table
records **eleven open, one closed** — and the one, Q11, was closed by a ruling §12 itself made
before any task ran, then confirmed by construction when the summarizer shipped with no
special-casing. No task closed a question; one task proved a ruling.)* Four are named here because a task might be tempted to answer one in passing, and
must not:

- **Q1 (where a context window comes from)** — Task 3 adds an optional config field and Task 10
  populates it. A task that adds a `DEFAULT_CONTEXT_WINDOW`, a shipped model catalog, or a
  per-dialect probe has answered a question the spec deliberately left open, and has replaced an
  honesty state with a guess (Constraint 16). Raise it.
- **Q3 (the two invented constants and the bytes-per-token drift)** — Task 3's two
  `PROVENANCE: NONE` constants stay flagged. A task that replaces one with a number and a
  confident comment has invented provenance, which Constraint 9 exists to prevent.
- **Q4 (should the summarization call overlap the turn)** — Task 7 makes it blocking.
  A task that reaches for `std::thread::scope` here has contradicted compaction.md §4.7 and
  Constraint 1. Raise it.
- **Q6 (can the model get pruned content back)** — Task 6's preview names a `Seq` a human client
  can fetch. A task that adds a retrieval **tool** has changed design.md 3.3's six-tool catalog.
  Raise it.
