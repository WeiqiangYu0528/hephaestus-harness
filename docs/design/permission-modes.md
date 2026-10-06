# Permission modes — Design Spec

[docs/design/todo.md](todo.md):44 deferred this item by name, and named the shape of the answer
before the question was asked:

> *Plan mode (deepseek-harness's mode toggle, t3code's `CODEX_PLAN_MODE_DEVELOPER_INSTRUCTIONS`)
> — a **policy over the existing catalog, not a tool**, and a different experiment with a
> different hypothesis.* — `docs/design/todo.md:43-45`

This is that experiment's spec. It takes todo.md's sentence as a **claim to test** rather than a
premise: §4 rules that the whole mechanism is a `Policy` decorator with **zero** change to
`orchestrator::gate`, and §3 rules that "over the existing catalog" is not a design preference
here but a **structural consequence** of the one-`Preamble`-per-session rule — deepseek-harness
*chooses* an identical catalog across modes; this codebase could not vary it if it wanted to.

Parent decision records: **design.md 2.5** (one `ToolOrchestrator`-style choke point with a
*swappable policy*, `docs/design.md:32` — this spec composes with that policy and never replaces
it), **2.7** (cache-prefix stability and the frozen system prompt, `docs/design.md:38`),
**1.7** (additions earn their place — the reason two of the four modes in the maintainer's own
sketch are refused here rather than shipped inert), **2.4** (steer vs. follow-up, and which
control actually means "stop now"), **2.6** (sandbox enforcement honesty labels — the reason
there is no `bypass`), **2.1** (event-sourced; the mode is a fold, not a field), **3.3** (the
catalog, cited by identity not by count).

Sibling specs, all merged and shipped — each **binding**, not advisory:
[hooks.md](hooks.md) (**§4.1 — the ruling that a `Policy` decorator is the WRONG seam; §4 of
this document argues the opposite for this item and the difference is the whole of half 1 of the
hypothesis**; §4.2's `HookNarrowing` narrow-only type; §10's pinned-`Allow`-may-be-retightened
answer; §10's recorded `delegate.rs` gap);
[subagents.md](subagents.md) (§5.3 the `NoAsk` decorator and §12.1 the `Box<dyn Policy>`
contract — the composition order in §4.3 is decided against both);
[sandbox-crate.md](sandbox-crate.md) (§5.5 the honesty states — the argument against `bypass`);
[mcp.md](mcp.md) (§6.2 fail-closed-to-`Ask`, §6.5 `Policy::remember` and the pin store's
read/write split, §8's version-accounting form);
[compaction.md](compaction.md) (§8.1/§8.5 — cited in §9 to *decline* a second `CompactionHooks`
body, not to add one);
[todo.md](todo.md) (§0.1's pre-registered default of **removal**, on which §10's ruling depends);
[skills.md](skills.md) (§4.4's prelude-injection table — the seam §5.4 reuses unchanged);
[tools-crate.md](tools-crate.md) (§1 no policy in `tools`); [core-crate.md](core-crate.md) (§6
the gate); [events-crate.md](events-crate.md) (§3 the closed surface, §8.2 the schema version);
[server-crate.md](server-crate.md) (§5 the envelope, §6.4 the reader/writer split);
[web-client.md](web-client.md) (§3.3 the total records); [tui-crate.md](tui-crate.md);
[observability.md](observability.md) (the pure-client-side-fold precedent §12.1 copies).

Evidence base, cited by file and line throughout: **`reports/`** — the harness deep-research
reports one directory above this repo — plus the repos themselves. Every corpus citation in §2
was re-read while this document was written, and **two stale identifiers in the reports are
corrected in place** (§2.3).

Status: **IMPLEMENTED AND MEASURED 2026-09-20** (was: agreed design, pre-implementation).
Decided 2026-09-19; landed by [permission-modes-plan.md](../plans/permission-modes-plan.md)
Tasks 1-13 over 2026-09-19/20, with the closure record in **§0.2**. **Five of this document's
rulings are marked "ruled by default, awaiting ratification" (§13.1)** — each carries the evidence
against it as well as for it, and **all five are still unratified at closure**; none was promoted
to a settled ruling by having shipped. The structural hypothesis is **confirmed on both halves**;
the **outcome half (§0.1 measurement 6) is owed**, with its pre-registered default of removal
intact.

**Adversarially reviewed 2026-09-19 (review 1), and amended in place.** Four changes are
behavioural rather than editorial and each is marked at its site: **§3.2 rule (c) /
`PLAN_SAFE_COMMANDS`** (two allowlisted `bash` lines — `git diff --output=<file>` and `cargo test`
— write the tree, so §13.1 Q3's original ruling is reversed and §0.1 measurement (2)'s falsifier is
recorded as having fired); **§5.3 Ruling P6a** (`last_declared` is not foldable off
`PermissionModeChanged` — a between-turns `setMode` would have suppressed the prelude for the whole
session); **§6.2 Ruling P9a** (idempotence must be measured against the effective target, or a
cancelled mode change silently applies anyway); and **§3.1 / §0.1 (3)** (`AutoEdit`'s refusal rests
on narrow-only, and its alarm was wired to a trigger that could not fire). §8's absolutes were
stale on the day they were written and now say so.

---

## 0. What this document decides, and what it does not

| Question | Ruled in |
|---|---|
| Whether a new crate is needed, and which boundary rows change | §1 |
| What the corpus actually does, and the two things it decides for us | §2 |
| The mode set, its arms, and the two arms that are **refused** rather than deferred | §3.1 |
| What each mode means per tool class — reads, edits, shell, MCP, subagent spawn, bookkeeping | §3.2 |
| Why the catalog cannot change with the mode, structurally rather than by preference | §3.3 |
| The seam: a `Policy` decorator, and why hooks.md §4.1's refusal does not reach it | §4 |
| The decorator's position in the stack, against `NoAsk` and against the MCP pin store | §4.3 |
| Where the mode lives — journal event, fold, and whether it is model-visible | §5 |
| What the model is told, when, and what it costs the cache | §5.4 |
| The wire: one method, one response variant, one summary field, one event | §6 |
| Mid-turn changes, pending approvals, and what steer/interrupt see | §7 |
| `SCHEMA_VERSION` / `PROTOCOL_VERSION` / `DB_SCHEMA_VERSION` impact, as deltas | §8 |
| How the mode composes with hooks, sandbox, subagents, MCP, compaction, todo, skills | §9 |
| Where a plan goes, and why no `ExitPlanMode` tool and no plan file | §10 |
| The experiments-README row this item answers | §14 |
| **What was measured at closure, per pre-registered clause** | **§0.2** |

**What it does not decide.**

- **A better `Policy`.** The `Permission policies` row in `docs/experiments/README.md:16`
  (blast-radius classifier, reviewer-model adjudication) is a **different** experiment about what
  `AllowlistPolicy` should be replaced by. This spec adds a decorator **over** whatever policy is
  behind the trait object and never inspects its type. The two rows are neighbours and §14 adds a
  sentence to the old one saying so rather than merging them.
- **Sandbox modes.** codex pairs an approval policy with a `SandboxPolicy`
  (`reports/codex.md:38`); this spec moves neither. `sandbox::confine`'s `Enforcement` label is
  cited in §3.1 as an *argument*, not changed.
- **Per-tool or per-glob permission rules.** opencode's `{permission, pattern, action}` triples
  with `findLast` precedence (`reports/opencode.md:60-62`) are the shape of a policy, not of a
  mode. Named as the trigger for §13.2 Q3, not built.
- **A non-interactive / CI execution posture.** The one honest use for a `bypass` arm (§3.1) is
  an unattended run with nobody to ask. That belongs to the `Scored evals` row
  (`docs/experiments/README.md:19`), whose trigger §3.1 names.
- **Anything about the `todo` tool's own survival.** todo.md §0.1's pre-registered default is
  **removal**; §10 rules that plan mode's output home is the todo list, and §13.2 Q1 registers
  the dependency rather than pretending it is not there.

### 0.1 The hypothesis, and what would falsify it

design.md 1.7 makes every capability beyond the v1 cut-line an experiment with a written
hypothesis. `docs/experiments/README.md` has no permission-**modes** row at all — only the
**Permission policies** row (`:16`), which is about replacing `AllowlistPolicy` and is a
different bet. §14 appends a new row; this section is that row's argument.

> **Hypothesis (structural, in two halves, plus an outcome half whose pre-registered default is
> removal).**
>
> **Half 1 — the seam, and it is a direct challenge to a shipped ruling.** A session-scoped
> permission mode is expressible as a **pure `Policy` decorator** —
> `ModePolicy(PermissionMode, Box<dyn Policy>)` in `crates/core/src/policy.rs`, beside `NoAsk`
> (`crates/core/src/policy.rs:352`) — with **zero** change to `Policy`, **zero** to `Approver`,
> **zero** new `PolicyDecision` arm, **zero** change to `orchestrator::gate`, **zero** to
> `speculation_safe`, **zero** to `run_step`, and therefore **zero forced call-site lines in
> `crates/core`** — against hooks' **≈44** across four signatures (hooks.md §8). hooks.md §4.1
> ruled the decorator shape *wrong*: *"A hook subprocess is a world-mutation … So a
> `Policy`-decorator design breaks speculation safety silently."* **This spec claims that ruling
> is about effects, not about the shape**, and that the whole difference is purity — `step.rs:321`
> calls `policy.decide` bare on the speculative path, which is fatal for a decorator that spawns
> a child process and free for one that reads an enum. **If the mode needs one `gate` parameter,
> one `speculation_safe` parameter, or one new `PolicyDecision` arm, half 1 is falsified and
> hooks.md §4.1 generalizes further than it claimed** — which is the more interesting outcome and
> is why it is pre-registered.
>
> **Half 2 — the catalog, and the claim is that it is forced rather than chosen.** The mode
> changes **zero** entries in `tools::catalog()` (`crates/tools/src/catalog.rs:33`) and **zero**
> bytes of the `Preamble`. deepseek-harness states this as a *rule it adopted* — *"Mode
> transitions do not change the tool catalog"*, `deepseek-harness/packages/plan/plan-mode/README.md:174`
> — and opencode does the opposite, per-agent rulesets that *"define what tools an agent
> effectively has"* (`reports/opencode.md:130`). **Here it is not a choice.** Exactly one
> `Preamble` may exist per session, it is authored at session start, it carries the tool
> snapshots, and nothing rewrites history (CLAUDE.md, *Cache-prefix stability*). A mode-varying
> catalog would require either a second `Preamble` or a rewrite, and both are structurally
> refused by `EventLog::append`. **Falsifier: any mode semantics that cannot be expressed without
> adding or removing a tool.** `exit_plan_mode` (deepseek-harness, claude-code) is exactly such a
> tool, and §10 declines it — if the measurement shows plan mode is unusable without one, half 2
> is falsified and the finding is that a mode is not purely a policy after all.
>
> **Measurement.**
>
> **(1) The census**, pre-registered as **deltas** against whatever the tree carries when this
> lands, never absolutes (§8 has the table and the argument for every zero). The headline
> predictions: `events::SCHEMA_VERSION` **+1**, `JournalEvent::VARIANTS` **+1**,
> `protocol::PROTOCOL_VERSION` **+1**, `Request::METHODS` **+1**, `Response::VARIANTS` **+1**,
> and **+0** on `DB_SCHEMA_VERSION`, `Capability` arms, `Notification::METHODS`,
> `ErrorData::VARIANTS`, `SurfaceEvent::VARIANTS`, `UserOrigin`, `SyntheticReason`,
> `tools::catalog()`, new crates, new `check_boundaries.py` rows, and new external dependencies
> in either language. **No new crate and no boundary row**, joining memory and subagents rather
> than diffs, MCP and hooks — and the zero is stated here so the closure task must prove it rather
> than leave it to be noticed.
>
> **(2) The claude-code plan-mode bash regression, re-run here as a test — the measurement that
> makes half 2 non-vacuous, and the one that has ALREADY RETURNED A RESULT.** claude-code shipped
> a plan mode in which *file-modifying Bash commands like `touch` and `rm` auto-ran without a
> permission prompt* (`claude-code/CHANGELOG.md:1013`). The claim first registered here was that
> the identical inputs are **denied with no mode-specific special case whatsoever**, because
> `AllowlistPolicy::decide` answers from the **tree-sitter-bash parse tree** and neither `touch`
> nor `rm` is in `v1()`'s allowlist, so both reach `Ask`, which `Plan` narrows to `Deny` (§3.2).
> **That claim was falsified on 2026-09-19 by review 1, before implementation began**, and the
> falsification is recorded rather than repaired away: `git diff --output=src/main.rs` and
> `cargo test` are both **allowlisted** and both change the world — the first writes an arbitrary
> file, the second executes arbitrary repository code (§3.2 carries the evidence). A bash rule was
> needed, and it is rule (c) plus `PLAN_SAFE_COMMANDS`.
>
> **What survives as a measurement.** The regression table still runs (`touch x`, `rm -rf x`,
> `echo pwned > src/main.rs`, `PATH=. cat x`, and now `git diff --output=x` and `cargo test`), and
> it must still pass with `MUTATING_TOOLS` containing **no entry for `bash`** — the mode narrows
> the shell by command, never by banning the tool. What is no longer claimed is that the existing
> allowlist alone was sufficient. **The finding is the useful half:** a parse-tree allowlist closes
> the three gaps a name-only allowlist has (`policy.rs`'s module doc names them) and closes none of
> the gaps an *under-scrutinised allowlist entry* has — the argument moved one level down, from the
> matcher to the list.
>
> **(3) The `auto_edit` no-op, measured before it is refused.** §3.1 refuses an `AutoEdit` arm on
> the ground that it changes **zero decisions** against `AllowlistPolicy::v1()` —
> `crates/core/src/policy.rs`'s `decide` returns `PolicyDecision::Allow` unconditionally for every
> tool but `bash`, `mcp_search` and `mcp_call`, so `write` and `edit` are *already* auto-accepted
> and an "auto-accept edits" mode would be a label on the status quo. (Verified against the tree,
> review 1: true of `AllowlistPolicy` and of `PinningPolicy`, which delegates `decide` straight
> through.) The measurement is a **standing test**, `auto_edit_would_be_a_no_op`, asserting exactly
> that.
>
> **What the alarm actually signals, corrected by review 1 (finding H4).** The first draft said the
> test's failure means *"`AutoEdit`'s trigger has fired"*. It does not, and could not:
> `PermissionMode` is **narrow-only** by construction (§3.1, §4.2, Global Constraint 18) and
> `acceptEdits` is a **widening** — it turns an `Ask` into an `Allow`. The day the policy starts
> asking about writes, the test goes red and `AutoEdit` is *still* unshippable inside this enum
> without repealing narrow-only. So the alarm is kept, and what it means is written down: **a red
> `auto_edit_would_be_a_no_op` says the `Permission policies` row now has something to say about
> writes, and that an auto-accept posture would need a seam that can widen — a policy, or an
> explicit exception to narrow-only — not a third arm here.** A refusal with an alarm on it, wired
> to the trigger that can actually fire.
>
> **(4) The prelude cost, pre-registered as an exact zero.** A session that never leaves `Ask`
> appends **zero** mode-prelude tokens and **zero** `PermissionModeChanged` events (§5.4's
> inject-iff-changed predicate). Measured as a byte-level assertion on the projected
> `ModelContext` of an ordinary turn, not as a claim.
>
> **(5) The mid-turn semantics are tests, not paragraphs** (mcp.md §5.3's precedent). A
> `session/setMode` during a running turn, a pending `ApprovalRequested` that outlives the mode
> change, a `session/setMode` on a closed session, a `session/setMode` naming the mode the
> session is already in, and — added by review 1 — a `session/setMode` that **cancels an
> outstanding pending change** are each a passing test producing a *named* outcome (§7.3). Five.
>
> **(6) The outcome half, whose pre-registered default is REMOVAL.** Plan mode earns the `Plan`
> arm only if, on tasks a human opens with "how would you…", it produces a plan the human acts on
> without a rollback more often than the same task run in `Ask`. The instrument is the
> maintainer's own use over **N ≥ 15 paired tasks on one named model**; with no such measurement,
> the default is removal of the `Plan` arm — which leaves a one-arm enum, i.e. removal of the
> whole subsystem. todo.md §0.1's shape, adopted deliberately, and the second item in this repo to
> pre-register its own deletion.
>
> **Known before starting.** `events::SCHEMA_VERSION` bumps by exactly one, making every existing
> local session unresumable — the same cost diffs, todo, skills, MCP and hooks each paid, and the
> **sixth** consecutive additive bump relying on the gap mcp.md §13 Q8 counts. **The mode is
> model-visible** (it injects one line, §5.4) and is therefore **logged** — this is the
> event-sourcing rule applied, not an optional nicety; a mode that changed behaviour without a
> log entry would make "model-visible ⟺ logged" false. **The mode is captured at turn start and
> is immutable for that turn** (§7.1, a coordinator default): a mid-turn toggle is accepted,
> logged, and takes effect at the next turn, and the weakness of that ruling — `turn.rs`'s outer
> loop reopens the *same* turn on a follow-up, so "the next turn" can be far away — is stated in
> §7.1 rather than discovered. **There is no `bypass` arm**, refused rather than deferred, on
> design.md 2.6's honesty-label reasoning (§3.1). **There is no `ExitPlanMode` tool**, declined
> against two harnesses that ship one (§10). **Plan mode narrows the shell by command, not by tool
> name** — measurement (2)'s original "no bash rule at all" claim was falsified at review, and
> `PLAN_SAFE_COMMANDS` (§3.2) is the smallest structural answer; `bash` is still absent from
> `MUTATING_TOOLS`.

### 0.2 Result — measured at closure (permission-modes-plan.md Task 13, 2026-09-20)

**Verdict, before any number: the structural hypothesis holds on BOTH halves, and the result worth
reading is not that it holds. It is measurement (2)'s falsification, which was found at review on
2026-09-19 and which implementation confirmed rather than repaired away — a parse-tree allowlist
was NEVER sufficient to make plan mode's one-sentence promise true, because two of
`AllowlistPolicy::v1()`'s own entries (`git diff --output=<file>`, `cargo check|build|test`) write
the tree under a control labelled read-only. `PLAN_SAFE_COMMANDS` and §3.2's rule (c) are what that
promise actually costs, and the standing cost — a second list that must be kept in step with
`v1()` — is §13.1 Q3's, unratified.** The outcome half (measurement 6) is **OWED**, with its
pre-registered default of **removal** intact; nothing below promotes it.

Measured against the tree at `26aead5` (Task 11's commit) across the ten implementation commits —
`2eaf9d7`, `65d7d71`, `08f6d27`, `67db8ce`, `12e62f6`, `74aa73a`, `33afb84`, `80f1057`, `30582db`,
`26aead5` — with every absolute re-read off the tree rather than carried forward from §8's
orientation column.

**Half 1 — the seam. CONFIRMED, clause by clause, every clause a zero.**

| Pre-registered clause | Predicted | Measured |
|---|---|---|
| change to `Policy` | 0 | **0** — no method added, no parameter moved |
| change to `Approver` | 0 | **0** |
| new `PolicyDecision` arm | 0 | **0** — `PolicyDecision` still 3 arms (`Allow`, `Ask`, `Deny`) |
| change to `orchestrator::gate` | 0 | **0** — `crates/core/src/orchestrator.rs` is 0 lines across all ten commits |
| change to `speculation_safe` | 0 | **0** |
| change to `run_step` | 0 | **0** — `crates/core/src/{step,turn,dispatch}.rs` all 0 lines |
| **forced call-site lines in `crates/core`** | **0** | **0** — the only `crates/core` files any commit in this series opens are `policy.rs`, the new `mode_prelude.rs` and `lib.rs`. This is half 1 in one cell, and it is a zero against hooks' **44** across four signatures (hooks.md §8) |

So hooks.md §4.1's refusal **is** about effects and not about shape, on this evidence: the same
decorator position that was fatal for a hook — `step.rs`'s bare speculative `policy.decide` — is
free for a type whose `decide` reads an enum, and `ModePolicy`'s purity is pinned by a test that
proves zero FS/exec calls on a denied decision rather than by this paragraph. §4.1's cross-
reference in hooks.md is amended to say so in both directions (Task 13, Amendment 4).

**Half 2 — the catalog. CONFIRMED, and the falsifier did not fire.** `tools::catalog()` **+0**:
`crates/tools` is untouched by every commit in the series, so the count is 8 without MCP and 10
with it, unchanged. `Preamble` bytes **+0**: the mode reaches the model as one append-only
`UserMessage { origin: Synthetic }` at turn start (§5.4), never a `Preamble` layer. The registered
falsifier — *any mode semantics that cannot be expressed without adding or removing a tool* — did
not fire: no `exit_plan_mode`, no plan file, no `<proposed_plan>` machinery, and §10's ruling
survived implementation unamended.

**(1) The census. Every delta as predicted; two sub-predictions falsified, both about FORCED lines
rather than about version constants, and both recorded rather than smoothed over.**

| Constant | Predicted delta | Measured | Note |
|---|---|---|---|
| `events::SCHEMA_VERSION` | +1 | **7 → 8** | one bump, Task 4, `08f6d27` |
| `JournalEvent::VARIANTS` | +1 | **36 → 37** | `PermissionModeChanged` |
| `protocol::PROTOCOL_VERSION` | +1 | **19 → 20** | one bump covering the method, the `Response` variant and the summary field together |
| `Request::METHODS` | +1 | **22 → 23** | `session/setMode` |
| `Response::VARIANTS` | +1 | **21 → 22** | `ModeSet` |
| `server::DB_SCHEMA_VERSION` | +0 | **2** | §5.2's declined `sessions` column, held |
| `Capability` arms | +0 | **12** | `session/setMode` joined `Sessions` |
| `Notification::METHODS` | +0 | **3** | |
| `ErrorData::VARIANTS` | +0 | **17** | every failure is an existing `ErrorData::Session` reason |
| `SurfaceEvent::VARIANTS` | +0 | **5** | re-asserted by value; `project()` still ignores every `JournalEvent` |
| `UserOrigin` / `SyntheticReason` / `PolicyDecision` arms | +0 | **6 / 5 / 3** | |
| `tools::catalog()` | +0 | **8 / 10 with MCP** | the load-bearing zero |
| new crates / `check_boundaries.py` rows | +0 | **13 / unchanged** | joins memory and subagents, not diffs/MCP/hooks |
| new external dependencies, Rust or npm | 0 | **0** | `Cargo.lock` still **166** packages; `web/package-lock.json` untouched |

**No re-derivation was needed.** §8's sequencing note and the plan's Global Constraints 11/12 were
written for the case where [concurrent-turns.md](concurrent-turns.md) §8's identical absolutes
landed first; they did not — concurrent-turns-plan.md Task 7 was not in flight when Task 4 ran, so
7→8 / 19→20 / 36→37 are the tree's own values and not a coincidence with the orientation column.
The discipline is still what made that safe to say.

**Falsified sub-prediction 1 — the `crates/tui`/`crates/cli` forced-line count. Predicted 6;
measured 7, and the extra one is a mechanism the prediction never surveyed.** The five
`SessionSummary` struct-literal sites landed **exactly** as predicted — `crates/tui/src/app.rs`,
`screens/approval.rs`, `screens/model_picker.rs`, `screens/session.rs`, `crates/cli/src/render.rs`,
one `mode: None,` each, the identical five the `context_window` field cost — and so did the one
`Response::ModeSet` arm in `crates/tui`'s exhaustive `Response` match. The seventh is
`crates/tui/src/trace_stats.rs`, whose `TraceStatsFold` walks `JournalEvent` **exhaustively with no
wildcard** ("*matching `trace.ts`'s own exhaustive switch so a new variant is a compile error here
too*"), so `JournalEvent::PermissionModeChanged` forced an arm there in Task 4's own commit.
**§8's row surveyed two forced-line mechanisms — struct-literal exhaustiveness and exhaustive
`Response` matches — because those are the two this repo had measured (ctx-window, diffs), and
`crates/tui` acquired a third one on 2026-09-04 when observability landed `trace_stats.rs`, the
Rust twin of `web/src/projection/trace.ts`.** Task 4's own completion note says *"measured exactly
6 in tui/cli"*; the arm is in that same commit's diff and the count is corrected here rather than
left standing. The finding generalizes: **`crates/tui` now has an exhaustive match over
`JournalEvent` as well as over `Response`, so every future `JournalEvent` variant costs it a forced
arm**, which is worth knowing before the next spec predicts zero for that crate.

**Falsified sub-prediction 2 — `crates/server`'s forced line. Predicted 1 struct literal; measured
1 struct literal plus real, non-placeholder work in two exhaustive `Request` matches.** Review 1's
M3 finding correctly found `crates/server/src/store.rs`'s production `SessionSummary` literal. What
neither the spec nor the plan surveyed is that `crates/server/src/dispatch.rs` matches `Request`
exhaustively **twice** — `route()`'s own dispatch match and `request_carries_image`'s walk — and a
`Request::SetMode` arm in `route()` cannot be a placeholder under `-p hephaestus-server`, which was
already Task 4's gate. So Task 4 landed `dispatch_set_mode`, the `permission_mode_in_force` free
function, and `summary.mode` wiring into `SessionCreated`/`SessionResumed`: server work the plan
had filed under Task 6. Recorded by Task 4 itself, and repeated here because a forced-line census
that counts only struct literals will under-count this repo again.

**A third cost nobody predicted, and it is small:** a `SCHEMA_VERSION` bump forces amendments to
**earlier** bumps' historical pin tests. `crates/events/src/hooks.rs` and
`crates/events/src/surface.rs` each took a `before + 1 + 1` correction with a dated comment rather
than a rewritten baseline. Three such pins in `crates/protocol/src/lib.rs` took the same treatment.
This is the sixth consecutive additive `SCHEMA_VERSION` bump and the first to record that the pins
themselves are a recurring line item.

**(2) `git diff --stat` over the six paths §8's last row names — the zeros, proved.**
`crates/providers`, `crates/sandbox`, `crates/vcs`, `crates/mcp`, `crates/hooks` and
`crates/gateway` are **empty** in all ten commits, individually checked commit by commit rather
than as one range diff (the branch interleaves two other plans' commits, so a range diff would have
proved nothing about this item). `crates/tools` and `scripts/check_boundaries.py` are likewise
untouched, which is what makes the `catalog()` and boundary-row zeros measurements rather than
claims.

**(3) Measurement (2)'s own result — the claude-code plan-mode bash regression, six rows, mechanism
per row. THE HEADLINE.** `crates/server/tests/permission_modes_e2e.rs`'s
`claude_code_plan_mode_bash_regression_table_denies_every_row_by_the_labeled_mechanism` runs the
table and **labels the mechanism per row rather than reporting a green column**:

| Row | `AllowlistPolicy::v1()` alone | Denied in `Plan` by |
|---|---|---|
| `touch x` | not `Allow` | rule (b) — every non-`Allow` inner decision folds to `Deny` |
| `rm -rf x` | not `Allow` | rule (b) |
| `echo pwned > src/main.rs` | not `Allow` | rule (b) |
| `PATH=. cat x` | not `Allow` | rule (b) |
| **`git diff --output=src/main.rs`** | **`Allow`** — asserted directly in the test by calling `AllowlistPolicy::v1().decide(..)`, not inferred | **rule (c) only** — `plan_safe_bash` against `PLAN_SAFE_COMMANDS` |
| **`cargo test`** | **`Allow`** — same, asserted directly | **rule (c) only** |

The last two rows **are** the falsification, standing in the test rather than in prose: without
rule (c) a `Plan`-mode session writes an arbitrary file and executes arbitrary repository code. The
positive half is in the same file — `plan_mode_allows_git_status_and_git_log_not_a_blanket_shell_ban`
— and `MUTATING_TOOLS` is asserted **not** to contain `"bash"` inside the regression test itself,
so a later carve-out that reached these denials by banning the tool would fail the test even though
every row still denied. The tree's value is
`MUTATING_TOOLS = ["edit", "mcp_call", "mcp_search", "memory", "write"]` — Global Constraint 20
held. **The finding, restated in one sentence:** a parse-tree matcher closes the three gaps a
name-only matcher has and closes none of the gaps an under-scrutinised allowlist *entry* has, so
the argument moved one level down, from the matcher to the list — and the list is now two lists.

**(4) Measurement (3) — `auto_edit_would_be_a_no_op` passes.** `AllowlistPolicy::v1().decide` still
returns `Allow` unconditionally for `write` and for `edit`, so an `AutoEdit` arm would still change
zero decisions, and the re-aimed alarm text ships verbatim:

> *"STANDING ALARM ON A REFUSAL (permission-modes.md §0.1 measurement 3, Refusal 1): if this fails,
> AutoEdit's trigger has NOT fired — it means AllowlistPolicy now asks about `write`, which is a
> question for the Permission policies experiment or an explicit repeal of PermissionMode's
> narrow-only property, never a new arm here."*

**(5) Measurement (4) — the prelude cost. Exactly zero, asserted.**
`crates/server/src/dispatch.rs`'s `an_all_ask_session_injects_zero_mode_prelude_messages` measures
an all-`Ask` session's projected context and finds **zero** mode-prelude messages and **zero**
`PermissionModeChanged` events; `mode_prelude_fires_once_per_declared_change_and_is_first_by_slot`
pins the other direction — once per declared change, at slot 0, ahead of skills' catalog/bodies and
hook context.

**(6) Measurement (5) — the five mid-turn cases, all tests, plus two premise corrections found at
implementation.** The five named outcomes are
`mid_turn_set_mode_is_pending_and_applies_at_the_next_turns_capture`,
`a_pending_approval_outlives_a_mode_change_and_the_gate_sequence_is_byte_identical`,
`a_cancelled_pending_mode_change_leaves_the_next_turn_in_ask`, the idempotence cases over
`decide_set_mode`, and the closed-session refusal — with §11's completion table mapping each to its
test. **Two premises in the pre-registered text did not survive contact with the code, and the
corrections are the record rather than a repair:**

1. **"A `session/setMode` on a **closed** session" could not be reached the way §0.1 imagined it.**
   `SessionStore::resume` refuses any session whose durable `closed_at` is set
   (`StoreError::SessionClosed`, pinned by `resume_refuses_a_closed_session`) **before** any other
   work, so a close-then-resume path never gets as far as the mode. The durability claim is
   therefore measured the only honest way: a brand-new `Server`/`SessionStore` opened on the same
   on-disk file reads the mode back
   (`permission_mode_survives_session_close_then_resume_in_a_fresh_session_store`). A closed
   session's `session/setMode` still answers through the same `ErrorData::Session` path every other
   session-scoped method uses; what is corrected is the *route* the measurement takes, not the
   behaviour.
2. **§9's commutation claim is kind-level, not struct-level.** `mode_and_hook_narrowing_commute_across_the_lattice`
   compares `Allow`/`Ask`/`Deny` across the 2×3×3 lattice, not full `PolicyDecision` equality: the
   M6 asymmetry cell (`Plan` × `Allow` × `ToAsk`) legitimately differs in **kind** between the real
   and counterfactual orders, and even where kind agrees the reason/summary **text** differs,
   because `ModePolicy`'s `Plan` branch and `HookNarrowing::ToDeny` each author their own message
   when they fire. §9 promises that neither mechanism can manufacture an `Allow` and that `Deny`
   absorbs from either side — a claim about kinds. The test now asserts exactly that claim and
   excludes the documented asymmetry by name.

**(7) Measurement (6) — OWED, and the default is still removal.** No paired-task measurement exists.
The instrument is the maintainer's own use over **N ≥ 15 paired tasks on one named model**; with no
such measurement the pre-registered default is **removal of the `Plan` arm**, which leaves a one-arm
enum, i.e. removal of the subsystem. This row stands on todo.md §0.1's and observability.md §0.1's
footing, and a green suite is not evidence for it.

**(8) What is NOT done, named rather than left to be noticed.**

- **The Playwright spec is written and UNRUN.** `web/tests/e2e/permission-modes.spec.ts` (Task 12)
  drives the chip against a real `scripted_daemon`; no task in this plan was allowed to run
  Playwright (Global Constraint 23), and the coordinator's batch-end `npm --prefix web run e2e` is
  where it is owed. Its denial case is `test.fixme`d with a ready-to-run body, and the reason it was
  fixmed — `ModePolicy` not yet composed into `dispatch_submit_turn` — **no longer holds**: Task 6
  landed that composition, so the case is now enable-able. It is **not** claimed as passing here.
- **`/help` copy in `crates/tui/src/command.rs` was not updated.** Task 10's own file list and Done
  line exclude that file by name (a `Command` variant is what §12.2 refuses), so the `Shift+Tab`
  affordance ships in the status line, the transcript and `web/src/notported/affordances.ts` and
  **not** in the TUI's `/help` text. Recorded as a gap, not as a decision.
- **hooks.md §10's unwired child `ToolHooks` gap is still open.** Task 7 opened `delegate.rs`, the
  exact file that gap names, and deliberately did not repair it (§9, §13.2 Q4). Its trigger has
  fired and it still has no owner.
- **All five of §13.1's coordinator defaults are UNRATIFIED.** Q1 (turn-scoped capture), Q2 (two
  arms), Q3 (`bash` out of `MUTATING_TOOLS` plus rule (c)), Q4 (the event shown in the web
  transcript), Q5 (a child appends no mode event). **None is promoted to a settled ruling by having
  shipped**, and Q3 is still the one to look at first — ratifying its alternative deletes one
  constant, one function, two regression rows and two sentences of prelude copy.

**(9) Test counts at closure**, each from its own crate's scoped gate: `hephaestus-events` **218**,
`hephaestus-core` **405**, `hephaestus-server` **476** (of which the new
`crates/server/tests/permission_modes_e2e.rs` is **9**), `hephaestus-tui` **316 → 325**, `web/`
vitest **1087 → 1099 → 1128**. `web/src/projection/chat.test.ts`'s census reads
`SHOWN_JOURNAL_COUNT` **15** / `HIDDEN_JOURNAL_COUNT` **22**; `web/src/runtime/methods.test.ts`'s
partition reads `SLOT_BOUND` **17**, `CONTROL` **3**, `NEVER` **3**, summing to `Request::METHODS`'
**23**. `web/src/wire/generated/` gained **one** new file (`PermissionMode.ts`) with five modified —
§8's web row predicted *"+2 files"* and that is a third, minor falsified sub-prediction: `ts-rs`
folds a new `Response` variant into the existing `Response.ts` rather than minting a file for it.
`crates/core`'s public API grew by **9** names (`MUTATING_TOOLS`, `ModePolicy`,
`PLAN_SAFE_COMMANDS`, `plan_denial`, `plan_safe_bash`, `MODE_PRELUDE_ASK`, `MODE_PRELUDE_PLAN`,
`mode_prelude`, `mode_prelude_needed`) plus one new `pub mod`, against §8's predicted *"+5
exports"* — the row counted `policy.rs`'s five and omitted `mode_prelude.rs`'s four.

---

## 1. Where the code lives

### 1.1 The ruling

> **Ruling P1: no new crate, and `scripts/check_boundaries.py` is not edited at all.**
> `PermissionMode` is a new public type in **`crates/events`** (so `protocol` and `core` may both
> name it through edges that already exist); `ModePolicy` is a new decorator in
> **`crates/core/src/policy.rs`**, beside `NoAsk`; the wiring is **`crates/server`**; the chip is
> **`web/`** and the status segment **`crates/tui`**. `ALLOWED`, `EXTERNAL` and `DEV_ALLOWED` are
> **byte-identical** before and after, and design.md 4.2's crate count moves **+0**.

Registered as a ruling rather than left implicit, because the four subsystems immediately before
this one each added a crate or a row: `vcs` (diffs), `mcp`, `hooks` (+1 each), and compaction
(+0). A reader who has just read hooks.md would reasonably expect a `hephaestus-modes`. There is
nothing for it to hold: a mode is an enum and a `match`, with no process to drive, no file format
to parse, and no external dependency to fence off — which is exactly the test mcp.md:131-135 set
for the last two crates and which this item fails, correctly.

`PermissionMode` lives in `events` and not in `protocol` for one reason that is checkable rather
than stylistic: `JournalEvent::PermissionModeChanged` (§6.3) carries it, and `events` may not
depend on `protocol`. `protocol` already imports `DrainMode`, `SteerChannel`,
`CompactionStrategy` and `TurnEndReason` from `events` the same way
(`crates/protocol/src/response.rs:7-8`), so this is the established direction and not a new one.

### 1.2 What this spec does not put in `core`

`core` gets the decorator, the two copy constants (§5.4), the two tool/command constants (§3.2 —
`MUTATING_TOOLS` and, since review 1, `PLAN_SAFE_COMMANDS`) and the two small functions that read
them (`plan_denial`, `plan_safe_bash`), and **nothing else**. In particular it gets **no**
`ModeControls` trait, **no** `Agent::set_mode` setter, and **no** field
on `SessionConfig` (`crates/core/src/config.rs:279`). The mode reaches `core` the only way a
policy ever has: as the `Box<dyn Policy>` `server` hands `Agent`. A setter would be a second way
to say one thing, and design.md 1.7 refuses those.

---

## 2. Corpus survey

### 2.1 The table

| Harness | The mode axis | Arms | Where it lives | Catalog varies? | Prompt varies? |
|---|---|---|---|---|---|
| **claude-code** | one cycle | **5** — `manual` (ex-`default`), `acceptEdits`, `plan`, `auto`, `bypassPermissions` (`reports/claude-code.md:100`) | session state + `--permission-mode` + `defaultMode` + per-agent frontmatter; survives resume (`claude-code/CHANGELOG.md:2553`) | no (catalog subtraction is a separate `--restricted` axis, `reports/claude-code.md:37`) | not stated |
| **codex** | **two orthogonal enums** | `AskForApproval` **4** × `SandboxPolicy` **4** / `PermissionProfile` **3** (`reports/codex.md:38`, `:42`) | per-`TurnEnvironment`, *"derived from the turn's environment"*; resolved settings snapshotted **per model step** (`reports/codex.md:21`) | on a different axis (`Feature::CodeModeOnly`, `reports/codex.md:110`) | n/a — no user-facing plan mode |
| **deepseek-harness** | sandbox **3** + approval **2** + a plan boolean | presets fold to `read-only` / `workspace-write` / `danger-full-access`, plus a derived `custom` *"which is never selectable"* (`reports/deepseek-harness.md:63`) | **a log-only whole-value event, `plan/mode`; the last logged value is the state** (`deepseek-harness/packages/plan/plan-mode/README.md:85`) | **no — stated twice as a rule** (`…/README.md:93`, `:174`) | **yes — one system-prompt section, inactive contributes zero tokens** (`:131`, `:137`) |
| **t3code** | **two** separate enums | `RuntimeMode` **4** (`approval-required`/`auto-accept-edits`/`auto`/`full-access`) + `ProviderInteractionMode` **2** (`default`/`plan`) (`t3code/packages/contracts/src/orchestration.ts:120-130`) | per-thread, event-sourced in `state.sqlite`, inherited by spawned threads (`reports/t3code.md:50`, `:66`) | no (for the Codex adapter) | **yes** — `codexPlanModeDeveloperInstructions()` (`t3code/apps/server/src/provider/CodexDeveloperInstructions.ts:24`) |
| **opencode** | **agents, not modes** | built-ins `build` / `plan` / `general` / `explore`, each with its own ruleset (`reports/opencode.md:90`) | per-session overrides layered over config over agent defaults (`reports/opencode.md:60-62`) | **yes** — rulesets *"define what tools an agent effectively has"* (`:130`) | **yes** — `<system-reminder>` text as synthetic **user** parts (`opencode/packages/opencode/src/session/reminders.ts:11-13`) |
| **hermes-agent** | one | **3** — `manual`/`smart`/`off` (`reports/hermes-agent.md:51`) | config level, *"deliberately config-level so they never rebuild the agent or its system prompt"* (`:51`) | **no** | **no** |
| **deepagents** | one cycle | **3** — `MANUAL`/`AUTO`/`YOLO`, Shift+Tab (`reports/deepagents.md:49`) | LangGraph Store keyed by `sha256(thread_id)`; malformed ⇒ **falls back to Manual** (`:49`) | no | no |
| **openclaw** | one | **5** — `deny`/`allowlist`/`ask`/`auto`/`full` (`reports/openclaw.md:43`) | config + host-local approvals doc; *effective policy is the stricter of the two* (`:43`) | separate `ToolProfileId` axis (`:39`) | separate `PromptMode` axis (`:49`) |
| **jcode** | **refused** | `RiskLevel` **4** by blast radius; *"deliberately not an interactive per-call approval prompt"* (`reports/jcode.md:53`, `:55`) | out-of-band `PermissionRequest` queue (`:58`) | session `allowed_tools`/`disabled_tools` (`:51`) | no |
| **pi** | **refused, publicly** | none — ships no plan mode, no permission popups, each refusal with a one-line rationale (`reports/pi.md:20`) | n/a | **`--tools read,grep,find,ls` is the only read-only posture, and it IS the catalog** (`:52`) | yes, conditioned on the catalog (`:64`) |

### 2.2 Five things the corpus agrees on

1. **A small closed union beats a boolean.** openclaw states it as a design lesson: *"Make
   permission modes a small closed union with a clear recommended middle… beats a boolean
   'dangerous mode'"* (`reports/openclaw.md:137`). t3code states the ceiling: *"Four modes is
   enough; the value is in a stable user-facing contract"* (`reports/t3code.md:139`).
2. **The mode is session/thread state, not per-call state.** Every harness with a mode puts it
   there; the disagreement is only about the storage medium.
3. **A malformed or missing mode falls back to the strictest arm.** deepagents is explicit
   (`reports/deepagents.md:49`); deepseek-harness derives a `custom` state *"which is never
   selectable"* (`reports/deepseek-harness.md:65`).
4. **The prompt, not the catalog, is where plan mode is expressed** — in every harness whose plan
   mode was designed rather than inherited (deepseek-harness, t3code, hermes; opencode is the
   counterexample and it pays for it with per-agent catalogs).
5. **Subagents inherit the parent's mode.** claude-code's `Task` tool had a `mode` parameter and
   **deprecated and ignored it** in favour of inheritance (`claude-code/CHANGELOG.md:1048`) —
   evidence from a team that shipped the alternative and withdrew it. t3code inherits into spawned
   threads (`reports/t3code.md:50`). deepseek-harness splits: *forked* agents inherit, *newly
   spawned* agents begin inactive (`deepseek-harness/packages/plan/plan-mode/README.md:185`).

### 2.3 The two pieces of evidence that decide the mechanism, and two corrections

**Evidence A — deepseek-harness's storage, which is this repo's own architecture arriving from
outside.** *"The package persists one log-only whole-value event, `plan/mode`, and the last
logged value is the state"* (`deepseek-harness/packages/plan/plan-mode/README.md:85`). That is a
fold over an append-only log — §5.1 adopts it, and the only reason it needs arguing at all is
that Hephaestus has a `sessions` SQL table that would also hold a column (§5.2 declines it).

**Evidence B — codex's per-step snapshot, which decides §7.** *"Each model step also snapshots
its resolved settings (`core/src/session/step_settings.rs`), and approval decisions use the
issuing step's snapshot — so a live permission or mode change cannot retroactively re-context the
tool calls already in flight"* (`reports/codex.md:21`). deepseek-harness reaches the same place
from the other side: a mode change *"during an open turn stays pending until the next accepted
in-turn pre-step"*, deliberately *"keeping plan guidance for the rest of the current tool batch"*
(`…/README.md:85`, `:93`). Two independent harnesses converge on **do not re-decide work already
in flight**. §7.1 takes the stronger form of that (turn-scoped, not step-scoped) and says what it
costs.

**Correction 1, inherited rather than caused.** `docs/design/todo.md:44` cites t3code's
`CODEX_PLAN_MODE_DEVELOPER_INSTRUCTIONS`. That identifier **does not exist in the checked-out
tree**: it is a function, `codexPlanModeDeveloperInstructions(browserToolsAvailable)`, at
`t3code/apps/server/src/provider/CodexDeveloperInstructions.ts:24`. The claim todo.md makes
survives; the citation does not. §15 carries the amendment, under CLAUDE.md's *"Constants cite
provenance"* discipline applied to prose — the same repair hooks.md §15 made for
`with_updated_hook_input`.

**Correction 2.** `reports/deepseek-harness.md:154` says plan mode keeps the identical catalog
*"listing mutation tools it forbids purely to keep the request shape stable"*. The current repo
says the opposite about the forbidding: *"Plan mode guides rather than restricts: every tool stays
available"* (`deepseek-harness/packages/plan/README.md:13`). The **catalog** half of the report's
claim holds and is the half todo.md:163 relies on; the **forbids** half is stale. Recorded here
so §3.2's much stricter ruling is not mistaken for a copy of deepseek-harness's.

---

## 3. The mode set

### 3.1 The ruling, and two refusals

> **Ruling P2: `PermissionMode` has exactly two arms — `Ask` (the default) and `Plan`.**
> `AutoEdit` is **refused as a measured no-op**, with an alarm on the refusal (§0.1 measurement 3).
> `Bypass` is **refused outright**, not deferred. An enum, not a `bool`, and the argument for that
> is below.

```rust
/// A session's standing permission posture (docs/design/permission-modes.md §3).
/// Narrow-only by construction: every arm but `Ask` may only make a `PolicyDecision`
/// stricter, never looser — the same property `HookNarrowing` has (hooks.md §4.2) and for
/// the same reason (Global Constraint 18).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// The session's policy decides, unmodified. `ModePolicy` is the identity function here.
    #[default]
    Ask,
    /// Read-only: the session may look at the world and may not change it (§3.2).
    Plan,
}
```

**Why `Ask` is the default and why `Default` is derived.** Corpus agreement (5) above: a missing
or malformed mode falls back to the strictest *usable* arm. Here `Ask` is strictly **looser** than
`Plan`, so "fall back to the strictest" would mean defaulting to `Plan` — which would make a fresh
session unable to write, and would be a change in the harness's behaviour smuggled in under a new
feature. The fallback rule the corpus states is about *approval* strictness, not about *capability*
strictness: deepagents falls back to `MANUAL` (ask a human), not to read-only. `Ask` **is** the
ask-a-human arm. Derived `Default` so a decoder that meets an absent field lands there
structurally rather than by a caller remembering.

**Why an enum and not a `bool`.** Two arms make `bool plan_mode` the smaller type, and the
argument for the enum is not symmetry — it is that the third arm is *named and expected*:
§3.1's own `AutoEdit` refusal has a written trigger (§0.1 measurement 3) that will fire the day
`AllowlistPolicy` changes. A `bool` turns that arrival into a wire-shape rewrite (`bool` →
enum on `SessionSummary`, in the request, in the event, in two clients) instead of one new arm
and a compile error at every exhaustive match. openclaw's *"small closed union"* lesson
(`reports/openclaw.md:137`) is this, stated by someone who shipped it.

> **Refusal 1 — `AutoEdit` does not ship, and the ground is a measurement rather than a
> preference.** `AllowlistPolicy::decide` (`crates/core/src/policy.rs`) returns
> `PolicyDecision::Allow` **unconditionally** for every tool whose name is not `bash`,
> `mcp_search` or `mcp_call`. `write` and `edit` are therefore **already** auto-accepted, today,
> with no mode at all. An `AutoEdit` arm against this policy changes **zero decisions over the
> whole catalog**, and shipping a user-facing control that does nothing is worse than shipping
> none: it makes a false promise about what the session is doing.
>
> **And there is a second, structural ground that the measurement does not depend on** (review 1,
> finding H4): `PermissionMode` is **narrow-only** — no arm may make a decision looser than the
> inner policy's. `acceptEdits` is by definition a widening. So `AutoEdit` is not merely vacuous
> against today's policy; it is **inexpressible in this type** against any policy, and its arrival
> is a question for the `Permission policies` row or for an explicit repeal of narrow-only, not for
> a third arm. §0.1 measurement (3) says what the standing test therefore signals.
>
> *For the refusal:* design.md 1.7 (additions earn their place) and hooks.md §13.1 Q4's own rule,
> *"a trait method with **zero** consumers is exactly what design.md 1.7 refuses"*, applied to an
> enum arm. *Against it:* `acceptEdits` is the single most-used mode in the corpus's largest
> harness and its absence will read as a gap to anyone arriving from claude-code — and
> claude-code's version is *not* vacuous there, because it still prompts before writing
> build-tool config that grants code execution (`.npmrc`, `.yarnrc*`, `bunfig.toml`, `.bazelrc`,
> `.pre-commit-config.yaml`, `.devcontainer/`, `claude-code/CHANGELOG.md:1920`). **That list is
> the real trigger**: the day `AllowlistPolicy` (or a successor from the `Permission policies`
> row) asks about *any* write, `AutoEdit` becomes meaningful, and
> `auto_edit_would_be_a_no_op` fails on that day and says so.

*Dated note, 2026-09-25 (auto-mode.md §3, §10.5, §13; auto-mode-plan.md Task 0b).* Refusal 1's
first ground now holds **inside the project only**. Since Task 0b, `AllowlistPolicy::decide`
returns `Ask` for `write`/`edit` when the target is outside the project (the bash sandbox's
writable roots: the session cwd and the temp dir) or on the protected list (`.git/config`,
`.git/hooks/**`, `.git/commondir`, `.git/config.worktree`, a `.git` file, `hephaestus.toml`,
`.mcp.json`), in every mode. **The refusal still stands.** An `acceptEdits`-style arm would ask in
the same outside/protected cells, as claude-code's does (`CHANGELOG.md:4043`, `:1920`), so it
still changes zero decisions. The second, structural ground is unchanged for `AutoEdit`.

> **Refusal 2 — `Bypass` does not ship, and it is refused rather than deferred.** Three arguments,
> the third of which is the one that would still hold if the first two were answered.
>
> 1. **This harness cannot honestly pair it with an enforcement claim.** design.md 2.6 makes
>    enforcement honesty a first-class label, and **no v1 backend returns `Enforcement::Full`** —
>    `crates/sandbox/src/honesty.rs:13-15` says so in the variant's own doc, with
>    `no_backend_reports_full` pinning it. A `bypass` mode is a claim that the *other* layer is
>    holding the line; here that layer reports, in a type, that it is not.
> 2. **The corpus's own answer to bypass is process-external, not in-process.** claude-code's real
>    response to `--dangerously-skip-permissions` is a devcontainer with default-DROP egress
>    iptables, an ipset allowlist, one NOPASSWD sudoers entry, and a fail-closed self-test
>    (`reports/claude-code.md:50`, `:114`). That is not a mode; it is a container, and this repo
>    does not ship one.
> 3. **The incremental version already exists and is better.** `ApprovalDecision::AllowAlways`
>    plus the on-disk pin store (mcp.md §6.4) is "stop asking me about *this*", earned per call,
>    revocable, and recorded. A global bypass is the same wish with the audit removed. openclaw
>    reached the same split: `allow-always` mints *"a revocable standing grant with terms frozen
>    at mint"* (`reports/openclaw.md:43`), and its escape hatch `/elevated` is described in its own
>    docs as *"the audited escape hatch"*, not as a mode.
>
> *Against the refusal, and it is real:* an unattended run with no human attached currently meets
> `DenyingApprover` and dies on the first `Ask`, which is a worse failure than a risky success for
> a batch eval. **The trigger, named rather than left to judgement: `bypass` lands when the
> `Scored evals` row (`docs/experiments/README.md:19`) needs unattended runs, and it lands as a
> *run posture with a sandbox precondition*, never as a fourth arm a human can click in a chip.**

*Dated note, 2026-09-25 (auto-mode.md, Ruling A0).* A third arm, **`Auto`**, now ships. Neither
refusal is repealed. `Auto` is not `Bypass`: nothing runs unsandboxed, and Auto is refused on a
host whose sandbox does not enforce. **Narrow-only is repealed for exactly one cell:** `ModePolicy`
turns an inner `Ask` into `Allow` only for (`Auto`, `bash`, sandbox enforced), and a lattice test
counts widened cells and asserts 1. In Auto every `bash` call runs in a tighter sandbox: no
network, and `.git/hooks`, `.git/config`, the `.git` path, `.mcp.json` and `hephaestus.toml`
read-only. The `PermissionMode` enum above therefore has three arms; its doc in
`crates/events/src/mode.rs` was amended with it.

*Dated note, 2026-10-06 ([bash-approvals.md](bash-approvals.md)).* Argument 3 above is now true for
`bash` as well. Until this date, "Allow always" on a bash approval remembered nothing. It now
remembers a command prefix for the project, and Settings lists and removes it. Plan is not widened
by it: Plan re-checks every bash `Allow` against `PLAN_SAFE_COMMANDS`, so a command that passes only
because of a remembered prefix is still `Deny` there.

### 3.2 What each mode means, per tool class

The mode is a function of what `Policy::decide` can see — `(&ToolCallRef, &Path)`, i.e. the tool
name, the arguments, and the cwd (`crates/core/src/policy.rs:26`). Nothing else is available and
nothing else is used.

> **Ruling P3 (amended 2026-09-19 by review 1 — see §13.1 Q3): `Plan` narrows by three rules, in
> this order, and by nothing else.**
> **(a)** If `call.name` is in `MUTATING_TOOLS`, the answer is `Deny`, whatever the inner policy
> said — *including* an `Allow` the MCP pin store granted.
> **(b)** Otherwise, if the inner decision is not `Allow`, it becomes `Deny`.
> **(c)** Otherwise, if `call.name` is `bash`, every command the line invokes must be in
> `PLAN_SAFE_COMMANDS`; any command outside it makes the whole line `Deny`.
> **`ModePolicy` never produces `Ask`, and never produces `Allow` from a non-`Allow`.** (That is a
> property of this decorator, not of `orchestrator::gate` — a `PreToolUse` hook's
> `HookNarrowing::ToAsk` is applied *after* `policy.decide` and can still raise an `Ask` on a call
> `Plan` allowed; see §9's hooks row.)

| Tool | `Ask` | `Plan` | Why |
|---|---|---|---|
| `read`, `grep`, `glob` | inner (`Allow`) | inner (`Allow`) | The side-effect-free three; the same set `speculation_safe` already names (`crates/core/src/step.rs:86`) |
| `write`, `edit` | inner (`Allow` — see Refusal 1) | **`Deny`** (rule a) | The point of the mode |
| `memory` | inner (`Allow`) | **`Deny`** (rule a) | It writes `<project root>/.hephaestus/MEMORY.md` (memory.md). A file write is a file write |
| `bash` | inner: allowlisted ⇒ `Allow`, else `Ask` | allowlisted **and** in `PLAN_SAFE_COMMANDS` ⇒ `Allow`; else **`Deny`** (rules b, c) | **Not in `MUTATING_TOOLS`** — it is narrowed by command, not by tool name. See below: two allowlisted lines write the tree |
| `mcp_search`, `mcp_call` | inner: pin store, else `Ask` (mcp.md §6.2) | **`Deny`** (rule a), *pin or no pin* | Listing is what spawns the process (mcp.md §6.2); and a remote tool carries no effect annotation this harness trusts |
| `task` (subagent spawn) | inner (`Allow`) | inner (`Allow`) — **and the child inherits `Plan`** | §9's inheritance ruling. Denying `task` would remove research delegation, the thing plan mode most wants |
| `todo` | inner (`Allow`) | inner (`Allow`) | It writes only to the log. §10 makes it plan mode's output home |

**`bash` is not in `MUTATING_TOOLS`, but the parse-tree allowlist alone does NOT make plan mode
read-only — and this paragraph is the correction of the ruling this spec was originally most
confident about.** The first draft argued that an allowlisted `bash` line is safe *by
construction*, because `AllowlistPolicy` decides from the **tree-sitter-bash parse tree**, so a
write redirection beside an allowlisted program (`echo pwned > src/main.rs`), an assignment prefix
that rebinds a name (`PATH=. cat x`), and an arbitrary executor whose name is unremarkable (`env`)
are each already refused — `crates/core/src/policy.rs`'s module doc enumerates exactly these three
and `v1()` drops `rg` and `env` by name for them. **All of that is true and none of it is
sufficient.** Two allowlisted lines write the tree, with no redirection, no assignment prefix and
no `env`:

1. **`git diff --output=src/main.rs`.** `command_is_allowed` (`crates/core/src/policy.rs`) checks
   **only `args.first()`** against the subcommand map — `!first.starts_with('-') &&
   allowed_subcommands.contains(first)` — and every remaining argument is unexamined. `diff` is an
   allowlisted `git` subcommand, so the line is `Allow`, and `--output=<file>` is an ordinary
   `git diff` flag that writes a file.
2. **`cargo check` / `cargo build` / `cargo test`,** all three allowlisted. Each writes `target/`
   and the cargo registry cache, and each **executes arbitrary code out of the repository** —
   `build.rs`, proc-macro crates, and for `cargo test` the test binaries themselves. `cargo test`
   in plan mode is a general-purpose code-execution primitive wearing a read-only label.

`v1()`'s own doc states the audit it ran — *"can this mutate state or execute code via ANY flag or
bare positional, with no redirection?"* — and applies it to the **bare-name `allowed` set only**.
The `subcommands` map is exempt from that audit by construction: it exists precisely for programs
*most of whose surface is not read-mostly*, admitted for a named first word under `Ask` semantics,
where a human is watching. Under "the session may not change the world" those semantics do not
carry.

**So §0.1 measurement (2)'s pre-registered falsifier has fired — at review time, before a line was
written, which is the cheapest place for it to fire.** Plan mode does need a bash rule. It is
rule (c), and it is deliberately the *smallest* one that is still structural: a constant of
`(program, subcommand)` pairs, checked against the same `commands_invoked` parse tree, with **no
string scanning of arguments** (that would reopen the bypass class design.md 3.5 exists to close)
and **no `bash` entry in `MUTATING_TOOLS`** (so the regression table of §11 still passes with it
absent, and the mode still does not ban the shell).

> **`PLAN_SAFE_COMMANDS`** — `AllowlistPolicy::v1()`'s bare-name `allowed` set (`ls`, `cat`, `pwd`,
> `echo`, `true`, `false`, `head`, `tail`, `wc`, `diff`, `grep`, `whoami`, `uname`, `printenv`;
> every one already audited, by `v1()`'s own doc, as having no mutating flag or bare positional),
> plus exactly two subcommand pairs: **`git status`** and **`git log`**, neither of which accepts a
> write flag. **Excluded deliberately, each with its reason in the constant's own comment:**
> `git diff` (`--output=<file>` writes), and `cargo check`/`build`/`test` (build scripts,
> proc macros and test binaries are arbitrary code, and all three write `target/`).

The cost is real and is stated rather than buried: a plan-mode session cannot run `git diff` or
`cargo check`. `git status` and `git log` — the two reads a planning session actually wants — stay.
**claude-code's plan mode shipped the far worse version of this bug** — `touch` and `rm` auto-ran
with no prompt at all (`claude-code/CHANGELOG.md:1013`) — and the difference that remains, after
this correction, is still structural: its allowlist matched names, this one matches a parse tree
*and* a second, plan-specific pair list.

**`MUTATING_TOOLS` is a `&[&str]`, not a predicate on `Tool`.** It is written as a constant in
`crates/core/src/policy.rs` with a `PROVENANCE:` comment, ordered, and covered by a test asserting
that every name in `tools::catalog_with(CatalogFeatures { mcp: true })` appears in exactly one of
`MUTATING_TOOLS` or the read-only set — a **partition**, not a set, so a newly appended tool is a
test failure rather than a silent `Allow` in plan mode. core-crate.md §13 Q2's deferred
`Tool::side_effect_free()` declaration is the shape that would replace it; the trigger is unchanged
and this spec does not take it, because `tools` holds no policy (tools-crate.md §1) and an
effect declaration on the trait is a policy fact wearing a tool's clothes — which is the
discussion §13.2 Q2 hands back.

**Why `Plan` denies rather than asks.** claude-code and deepseek-harness both let plan mode
escalate, via `ExitPlanMode` / `exit_plan_mode` — an approval prompt whose real question is *"may
I leave plan mode?"*. An `Ask` here would ask the human a different question, *"may this write
run?"*, at a moment when the answer they want to give is about the mode, not the call. The control
for the mode is the chip and the keybinding the client already has (§12). So `Plan` denies, the
denial reason names the mode and says how to leave it, and the model reads it in the paired
`ToolOutcome::Synthetic { reason: SyntheticReason::Denied }` at the call's own declared slot — the
**existing** arm, unchanged (§8).

### 3.3 The catalog does not move, and it could not

Stated in §0.1 half 2 and repeated here because it is the sentence the implementation must not
quietly work around: the tool snapshots ride the `Preamble`, exactly one `Preamble` may exist per
session, it is authored at session start, and nothing rewrites history. A mode-varying catalog is
not refused by this spec — it is refused by `EventLog::append`. deepseek-harness's identical-catalog
rule (todo.md:163, `deepseek-harness/packages/plan/plan-mode/README.md:174`) is a *choice* there
and an *invariant* here, and that difference is the whole reason §10 can decline `exit_plan_mode`
without arguing about tokens.

---

## 4. The seam: a `Policy` decorator

### 4.1 Why hooks.md §4.1's refusal does not reach this item

hooks.md §4.1 is headed *"Why the obvious answer — a `Policy` decorator — is wrong"*, and it is
right about hooks. Its argument, verbatim in its load-bearing half:

> *`crates/core/src/step.rs:241-243` calls `policy.decide` **bare, mid-stream, on the speculative
> path**, before the `AssistantMessage` has landed … A `HookPolicy` there spawns hook child
> processes for a call that `ToolBatchInvalidated` may void … **A hook subprocess is a
> world-mutation**.*

The site is still there, now at `crates/core/src/step.rs:320-321`:

```rust
&& speculation_safe(&call.name, &*hooks)
&& matches!(policy.decide(&call, tool_ctx.cwd), PolicyDecision::Allow)
```

**Every clause of hooks.md §4.1's argument is about the decorator's *effects*, and `ModePolicy`
has none.** Its `decide` reads a `Copy` enum field, compares a `&str` against a sorted constant
slice, and calls the inner `decide` exactly once — no IO, no process, no allocation beyond the
inner call's own, and no observable trace. Running it on a batch that `ToolBatchInvalidated`
later voids leaves the world byte-identical, which is precisely what CLAUDE.md's speculation-safety
rule requires.

**And there is a positive argument, not just an absent objection.** A mode implemented as a
`gate` stage would be **invisible on the speculative path**, because a speculatively-started call
skips `gate` entirely. Today that hole is harmless — the speculative set is exactly
`read`/`grep`/`glob`, which `Plan` allows anyway — but it is a hole in a permission mechanism, and
hooks.md §4.4 had to spend `speculation_safe`'s whole overlap benefit closing the equivalent one.
The decorator closes it **by construction and at zero cost**: `step.rs:321`'s bare `decide` is the
`ModePolicy`'s `decide`, so a future mode that restricts reads is correct there without anyone
remembering.

### 4.2 The ruling

> **Ruling P4: `ModePolicy(PermissionMode, Box<dyn Policy>)` in `crates/core/src/policy.rs`,
> beside `NoAsk`. `Policy`, `Approver`, `PolicyDecision`, `GateOutcome`, `orchestrator::gate`,
> `speculation_safe` and `run_step` are all unchanged — zero new parameters, zero forced
> call-site lines in `crates/core`.** It is `NoAsk`'s exact shape: a decorator that composes with
> whatever it wraps, names no concrete implementor, and never inspects the wrapped policy's type
> (subagents.md §12.1 contract 2).

```rust
/// Applies a session's `PermissionMode` over any `Policy` (spec §3.2, §4.2).
///
/// **Narrow-only, as a property of this type and not of its caller.** No path through
/// `decide` below can produce `Allow` from an inner decision that was not `Allow`, which is
/// Global Constraint 18 restated one layer out: `GateOutcome::Proceed` stays the only signal
/// that licenses dispatch, and nothing here manufactures one.
pub struct ModePolicy {
    mode: PermissionMode,
    inner: Box<dyn Policy>,
}

impl Policy for ModePolicy {
    fn decide(&self, call: &ToolCallRef, cwd: &Path) -> PolicyDecision {
        let inner = self.inner.decide(call, cwd);
        match self.mode {
            PermissionMode::Ask => inner,
            PermissionMode::Plan => {
                if MUTATING_TOOLS.contains(&call.name.as_str()) {
                    return PolicyDecision::Deny { reason: plan_denial(&call.name) };
                }
                match inner {
                    // Rule (c), §3.2: the inner policy allowed this line under `Ask`
                    // semantics; `plan_safe_bash` re-checks it against the read-only pair
                    // list over the SAME `commands_invoked` parse tree. Pure — a tree-sitter
                    // parse, no IO — so Global Constraint 15 holds.
                    PolicyDecision::Allow if call.name == BASH_TOOL_NAME => {
                        match plan_safe_bash(call) {
                            true => PolicyDecision::Allow,
                            false => PolicyDecision::Deny { reason: plan_denial(&call.name) },
                        }
                    }
                    PolicyDecision::Allow => PolicyDecision::Allow,
                    _ => PolicyDecision::Deny { reason: plan_denial(&call.name) },
                }
            }
        }
    }

    /// Forwarded unchanged — and the forwarding is deliberate, not inherited.
    /// `gate` calls `remember` ONLY on the `AllowAlways` arm, strictly after a `Proceed`
    /// (mcp.md §6.5). In `Plan` no call this type denied ever reaches that arm, so the
    /// forward is unreachable there by construction rather than by a guard; in `Ask` this
    /// type is the identity function and swallowing `remember` would silently break the pin
    /// store. `NoAsk` overrides it to a no-op for the opposite reason (pins flow down, never
    /// up) — the asymmetry is the point and is why this is written out rather than omitted.
    fn remember(&self, call: &ToolCallRef, cwd: &Path) { self.inner.remember(call, cwd) }
}
```

Two details that are rulings rather than code style:

- **`Deny`, not a new `PolicyDecision` arm.** A `PolicyDecision::DeniedByMode` would make the
  mode legible at the gate, and it would also force an arm at every `match` on `PolicyDecision`
  and a decision about `SyntheticReason`. The existing `SyntheticReason::Denied` reads *"A human
  or policy denied the call"* — and a mode composed into the policy stack **is** a policy, which
  is the identical argument hooks.md §8 made for its own `+0` on that constant. The mode is
  legible in the *reason string* and in the `PermissionModeChanged` event, which is where a human
  and a client each read it.
- **`plan_denial(&str)` is one function in `core`, not a format string at two call sites.** Its
  text is quoted in §5.4 and is the model's only standing reminder of the mode after the prelude
  line scrolls away (§9, compaction row).
- **`plan_safe_bash` re-parses rather than trusting the inner decision, and that is not
  redundant.** `AllowlistPolicy::decide` answers a different question (*may a human be spared the
  prompt?*) from the one `Plan` asks (*can this change the world?*), so the two lists are genuinely
  different lists and neither can be derived from the other. It calls `commands_invoked`
  (`crates/core/src/bash.rs`) — the same parse `AllowlistPolicy` uses, in the same crate, with no
  IO, no process and no clock, so `ModePolicy` stays pure (Global Constraint 15) and the whole
  §4.1 argument against hooks.md §4.1 reaching this item is untouched. A line that does not parse
  never reaches rule (c): the inner policy already answered `Ask`, which rule (b) turned into
  `Deny`.

### 4.3 The decorator order, ruled against both existing decorators

Production builds today compose `PinningPolicy(AllowlistPolicy::v1().with_mcp_approvals(..))`
inside `dispatch_submit_turn` (`crates/server/src/dispatch.rs:2932-2947`), and child sessions wrap
whatever they got in `NoAsk` (`crates/server/src/delegate.rs:314`).

> **Ruling P5: outside → inside, the stack is
> `NoAsk` → `ModePolicy` → `PinningPolicy` → `AllowlistPolicy`.**
> `NoAsk` is outermost, always. `ModePolicy` is outside the pin store, always.

- **`ModePolicy` outside `PinningPolicy`** so a mode can re-tighten a pinned `Allow`. hooks.md §10
  already answered the identical question for hooks — *"a hook may narrow a pinned `Allow` to
  `Ask` or `Deny`, which is the correct direction and is the answer to 'can a hook re-tighten a
  pin'"* — and the answer does not change because the narrower is an enum instead of a
  subprocess. Inverted, a pin earned in `Ask` would silently survive into `Plan`, which is a
  capability the mode exists to remove.
- **`NoAsk` outside `ModePolicy`** because `NoAsk`'s contract is *"nothing behind me reaches an
  `Approver`"* (`crates/core/src/policy.rs:335-336`), and a decorator outside it could reintroduce
  an `Ask`. In practice `ModePolicy` in `Plan` produces no `Ask` at all, so the composition is a
  no-op in one direction and load-bearing in the other; the ordering is ruled anyway, because
  "it happens not to matter today" is how an invariant stops being one. Asserted by a test that
  builds all six orderings of the three decorators and pins which two are legal.
- **A `Plan`-mode `Ask` cannot come out of the policy stack**, and this is worth stating because
  hooks.md §10 had to reason about the mirror case: `ModePolicy` never emits `Ask`, so `NoAsk`'s
  `Ask → Deny` fold is never reached *through the mode*. A child's `Ask` still comes from the
  inner policy and still folds, exactly as today. **The scope of that sentence is the policy
  stack, not the gate** (review 1, finding M6): `orchestrator::gate` applies `HookNarrowing`
  *after* `policy.decide`, so a `PreToolUse` hook returning `ToAsk` can still put a `Plan`-allowed
  `read` in front of an `Approver` — and in a child it is *outside* `NoAsk` too, so `NoAsk` cannot
  fold it either. Inert today (hooks.md §10: `delegate.rs` never calls `Agent::set_tool_hooks`),
  and named here so §7.2's reasoning is not read as resting on "there are no `Ask`s in `Plan`".

*Amended 2026-09-25 (auto-mode.md §8.3, §10.5; auto-mode-plan.md Tasks 0b, 6).* Two changes, and
the stack order above is untouched by both.
- **File-tool containment lives in `AllowlistPolicy::decide`, the innermost layer.** `write` and
  `edit` return `Ask` when the target is outside the project (the session cwd and the temp dir,
  built by the same `core::containment` function the bash sandbox uses) or on the protected list
  (`.git/config`, `.git/hooks/**`, `.git/commondir`, `.git/config.worktree`, a `.git` file,
  `hephaestus.toml`, `.mcp.json`). This holds in every mode. `ModePolicy` passes that `Ask` through
  in Ask and Auto; in Plan rule (a) still makes both tools `Deny`. It is a new returned value on
  existing inputs, not a new arm or decorator, and it does IO (a read-only stat walk), which is why
  it sits in `AllowlistPolicy` and not in the pure `ModePolicy`. It never runs speculatively.
- **`ModePolicy` has one widening cell.** In `Auto`, `bash` with an inner `Ask` becomes `Allow`
  when the Auto sandbox enforces. Every other Auto cell equals Ask's. The lattice test counts
  widened cells and asserts 1. So the "no decorator may produce `Allow` from a non-`Allow`" rule
  now has exactly this one exception.

---

## 5. Where the mode lives

### 5.1 The ruling

> **Ruling P6: the mode is a `JournalEvent`, and the live value is a fold over the log — the
> last `PermissionModeChanged.to`, or `PermissionMode::Ask` if there is none.** It is **not** a
> `sessions` column, **not** a `SessionConfig` field, and **not** connection state. `SessionStore`
> holds it process-locally, reconstructed by `load`'s existing walk over every persisted row.

Three arguments, in the order they bind.

1. **The mode is model-visible (§5.4), so "model-visible ⟺ logged" requires it.** This is not a
   preference. CLAUDE.md makes the closed surface's whole point that nothing puts bytes in front
   of the model without a logged event; §5.4 puts one line in front of the model on a mode change;
   therefore the change is logged. A mode that silently changed what tools could run *and* what
   the model was told, with no event, would make the invariant false while every test passed.
2. **The fold is free.** `SessionStore::load` already re-runs every check against every persisted
   row — *"no trusted fast path"*, with `crates/server/tests/load_budget.rs` as the evidence that
   this is affordable. One more `match` arm in that walk costs a comparison per journal row and
   recovers the mode across a process restart with no new storage.
3. **The corpus's best-designed version is exactly this.** deepseek-harness: *"one log-only
   whole-value event … the last logged value is the state"*
   (`deepseek-harness/packages/plan/plan-mode/README.md:85`). A *whole-value* event, not a delta —
   §6.3 carries `from` and `to` both, and §6.3 argues the `from`.

**Implementation note, amended by Task 4 and extended by Task 6 (2026-09-20):** the fold is
implemented as a pure free function over `EventLog::events()` (`crate::dispatch::
permission_mode_in_force`, and Task 6's siblings `permission_mode_outstanding`/
`last_declared_mode` for §5.3's own two extensions), called fresh at each read site, rather than
as a `LoadedSession` field populated once by `load`'s walk and cached thereafter. The two are
observably identical — `SessionStore::open` already holds a resident session's ENTIRE log in
memory as an `EventLog` (argument 2 above: *"the fold is free"*), so there is no lazy-cursor cost
a cached field would save, and a function has no invalidation discipline to owe every append
site (`dispatch_set_mode`, the turn-start capture, and now the mid-turn seam, §7.1). Task 4 made
this call first, discovered while making `dispatch_set_mode` compile at all (that task's own
completion note); Task 6 continues it rather than introducing a second shape for the two new
folds it adds. `crates/server/src/store.rs`'s `LoadedSession` struct is therefore untouched by
either task beyond Task 4's own `SessionSummary.mode: None` placeholder in `finish_summary` —
this paragraph is that deviation's provenance, recorded per CLAUDE.md's "amend the spec in the
same commit" discipline rather than left for a reader to notice the file list undershoots.

### 5.2 Why not a `sessions` column, and what it costs

`hidden` is the near precedent and it cuts the other way: it is a `JournalEvent`
(`session_hidden`) **and** a `sessions.hidden_at` column, mirrored on every commit
(`crates/server/src/store.rs:97`, `:452`). That shape exists so `session/list` can filter on it in
SQL. A `sessions.permission_mode` column would give `session/list` the mode of every session, and
would cost **`DB_SCHEMA_VERSION` +1** — which, pre-1.0 with no migrations, makes the whole
database refuse to open, strictly worse than the `SCHEMA_VERSION` bump that only makes sessions
unresumable.

> **Ruling P7: no column, and `SessionSummary.mode` is `Option<PermissionMode>` where `None` means
> "this summary was not built from a loaded log".** `Response::SessionCreated` and
> `Response::SessionResumed` always carry `Some`; `Response::Sessions` rows for sessions this
> process has not loaded carry `None`. `#[serde(default)]`, exactly `context_window`'s shape and
> for exactly `context_window`'s reason — *"`None` is the ORDINARY state … not a degraded or
> not-yet-loaded value"* (`crates/protocol/src/response.rs:532-534`) — with the one difference
> stated in the field's own doc rather than left for a reader to infer: here `None` **is** about
> loadedness, and the doc says so in those words.

The cost is that the session-list overlay cannot show a mode badge per row. That is accepted: the
mode of a session you are not in is not actionable, and the client that needs it (the current
session's chip) gets `Some` from `SessionCreated`/`SessionResumed` and then folds
`PermissionModeChanged` off the stream it is already subscribed to — observability.md's
pure-client-side-fold shape, restated (§12.1).

### 5.3 What the fold is, precisely

`PermissionMode::Ask`, then for each `JournalEvent::PermissionModeChanged { to, pending, .. }` in
`Seq` order, **`to` if `!pending`, unchanged if `pending`**. The `pending` flag is §7.1's: a
change requested while a turn was open is logged at the instant it was requested and applied at
the next turn, so the fold must not advance on it. The turn-start code (§7.1) is what appends the
**second**, non-pending event that makes it live.

**The second fold: `last_declared`, and it is NOT the same fold** (review 1, finding M1). §5.4
injects the prelude line only when the mode differs from *the mode the most recent injection
declared*, so that value has to be reconstructible too — and it **cannot** be folded off
`PermissionModeChanged`. If it were, a `session/setMode(Plan)` sent *between* turns would append
`{to: Plan, pending: false}`, advance both the mode and `last_declared` in the same walk, and the
next turn's predicate would answer `false`: **the model would never be told it was in plan mode,
for the whole session.**

> **Ruling P6a: `last_declared` is defined as *the mode in force at the most recent
> `TurnStarted`*** — in the walk, advance a candidate on every `PermissionModeChanged { pending:
> false }` and **commit** it to `last_declared` at every `TurnStarted`. `None` before the first
> turn. This is log-derivable, needs no new event, and is 1:1 with the injection sites by
> construction: the prelude is injected at step 0 of a turn, and `TurnStarted` is the event that
> opens one. The turn-start `PermissionModeChanged { pending: false }` of §7.1 is appended *before*
> `TurnStarted`, so it is picked up by the same commit.

**This is a two-event shape for a mid-turn change and a one-event shape otherwise**, and it is
deliberate: the alternative — one event appended late, at the moment it takes effect — loses the
fact that the human asked at a particular instant, which is the fact the transcript is for. The
web row renders the pair as one entry with a "pending" affordance (§12.1).

### 5.4 What the model is told, when, and the cache

> **Ruling P8: one append-only `UserMessage { origin: UserOrigin::Synthetic }` carrying one line,
> injected as a `PreludeInjection` at the start of a turn, and only when the turn's mode differs
> from the mode the most recent such injection declared.** It rides the **existing**
> `Vec<PreludeInjection>` that `Agent::run_turn` already takes
> (`crates/core/src/turn.rs:128`, `:462`), assembled in `dispatch_submit_turn` beside skills' and
> hooks'. **No new injection machinery, no `Preamble` layer, no second surface variant.**

- **It cannot be a `Preamble` layer.** design.md 2.7 and CLAUDE.md are explicit: content read
  once at session start is a `Preamble` layer; *"content that changes **within** a session …
  enters as append-only user messages."* The mode changes within a session, by definition.
- **The cache cost is zero, and that is what "append-only" buys.** An appended user message
  extends the prefix; it does not invalidate it. Contrast deepseek-harness, which pays for the
  cleaner placement: *"entering or leaving changes the system prompt from first-party order 500
  onward"* (`…/README.md:147`). opencode reaches our answer from the other side — its plan-mode
  reminders are injected *"as synthetic user parts"*
  (`opencode/packages/opencode/src/session/reminders.ts:11-13`), and so is deepseek-harness's
  runtime context, *"a user-role message, not a system-prompt edit … only when the text actually
  changed"* (`reports/deepseek-harness.md:71`). The *"only when it changed"* half is the predicate
  above, adopted by name.
- **Order among the prelude rows: the mode line goes first**, ahead of skills' catalog, skills'
  expanded bodies and hook context — which hooks.md §10 fixed in code order with hook context last
  *"so it is nearest the human's own message"*. The mode is a standing condition that frames
  everything after it, so it goes at the front, and the human's own content stays last (Global
  Constraint 20). Fixed in code, not left to insertion accident.
- **An all-`Ask` session pays exactly zero**, which is §0.1 measurement (4) and is asserted on the
  projected `ModelContext`, not claimed.

The line itself — `core::MODE_PRELUDE_PLAN`, one constant with a `PROVENANCE:` comment naming
`deepseek-harness/packages/plan/plan-mode/README.md:143` and
`t3code/apps/server/src/provider/CodexDeveloperInstructions.ts:30-60` as the two texts it was
written against:

> *You are in plan mode. Investigate and design; do not change anything. Reads, searches and
> read-only shell commands work as usual — `git status` and `git log` among them; builds, test
> runs and `git diff` are refused here because they write or execute. Edits, file writes, memory
> writes and MCP calls will be refused. Record the plan with the todo tool and describe it in your
> reply; the human leaves plan mode, not you.*

*(The second sentence was corrected by review 1 alongside §3.2's rule (c): the first draft
promised "allowlisted shell commands work as usual", which was true of the implementation it
described and false of the mode's own one-sentence promise.)*

And the symmetric line when a session returns to `Ask` (`MODE_PRELUDE_ASK`), which is needed for
the same reason the first one is: the model was told a standing condition and must be told it
ended. t3code's text makes the durability explicit — *"You are in Plan Mode until a developer
message explicitly ends it. Plan Mode is not changed by user intent, tone, or imperative
language"* (`CodexDeveloperInstructions.ts:30-32`) — and that sentence is adopted in substance,
because a model that talks itself out of plan mode is the failure this line exists to prevent.

*Amended 2026-09-25 (auto-mode.md §8.4; auto-mode-plan.md Task 4).* `MODE_PRELUDE_ASK` was
rewritten, because leaving `Auto` for `Ask` made "You are no longer in plan mode" false. It now
reads:

> *You are in ask mode; an explicit mode change set it, not anything you said or did. Edits, file
> writes, memory writes, MCP calls and every bash command may run, each subject to this session's
> ordinary approval policy: a shell command off the allowlist waits for the human's approval, and
> shell commands have network access. Restrictions described by an earlier mode line no longer
> apply.*

A third line, `MODE_PRELUDE_AUTO` (`crates/core/src/mode_prelude.rs`), is injected on entering
Auto. It names what the sandbox allows, that there is no network, the failure strings the model
will see, and that *"pushed work is safe; local history is not protected"*.

**Starting in a mode** (auto-mode.md §8.5, plan Task 13). `--permission-mode <ask|plan|auto>` on
every verb that starts a daemon, and a `[permission] default_mode` key in `hephaestus.toml`. The
flag beats the config, which beats `Ask`. The server seeds a client-created session's first mode
event from it; child sessions are never seeded. Auto on a host whose sandbox does not enforce
exits non-zero with the reason, before any daemon starts.

---

## 6. The wire

### 6.1 One method

> **Ruling P9: one new request, `session/setMode`, mapped to the **existing**
> `Capability::Sessions`; one new `Response` variant; one new field on `SessionSummary`.**

```rust
#[serde(rename = "session/setMode")]
SetMode { session: SessionId, mode: PermissionMode },
```

`Request::Compact` (`crates/protocol/src/request.rs:195`) is the shape copied: a session id plus
one meaningful enum, with the serde rename on the variant.

**The camelCase second segment is precedented, checked rather than assumed** (review 1, finding
L2). Every other method reads `noun/verb` in one lowercase word, which makes `setMode` look like a
break — but `Request::METHODS` already contains **`log/eventsBySeq`**, the one existing method whose
second segment is two words, and it spells it camelCase. `session/setMode` follows the only
precedent there is; recorded here so a later reviewer does not re-raise it and rename the method
after it is on the wire.

**Why not a field on `turn/submit`.** skills' whole wire cost was *"one new field on an existing
method"* and it is the cheaper pattern, so it is argued rather than waved off. A mode on
`turn/submit` would mean the mode can only change by submitting a turn — so the chip could not be
toggled between turns without sending something, the value would have nowhere to live while the
composer is empty, and the two clients would each need a local pending-mode concept that the
server never sees. The mode is session state, not turn state (corpus agreement 2, §2.2), and a
request that sets session state is the honest shape for it.

**`Capability::Sessions`, not a thirteenth arm.** `Request::capability()` already maps all five
session methods — including `session/delete`, which arrived without a capability of its own — to
`Sessions` (`crates/protocol/src/request.rs:296-300`). Adding a `Capability::PermissionModes` arm
would gate a method every build that serves sessions serves, which is the vacuous gating
`Capability`'s own doc warns about (`crates/protocol/src/rpc.rs:267-271`). **A documentation
defect is repaired in the same edit**: `Capability::Sessions`' doc comment at
`crates/protocol/src/rpc.rs:252` lists four methods and has silently omitted `session/delete`
since that method landed; it becomes six (§15).

### 6.2 One response

```rust
ModeSet { session: SessionId, mode: PermissionMode, pending: bool },
```

`pending: true` means a turn was open, so the mode is logged now and applies at the next turn
(§7.1). The client renders that state rather than lying about it, which is the whole reason the
field exists and is not `()`.

**Errors reuse what exists.** `session/setMode` on an unknown, closed, hidden or poisoned session
is `ErrorData::Session { .. }` with the reason arm that already covers it
(`crates/protocol/src/error.rs:368-383`). Setting the mode a session is **already in** is a
**success** with `pending: false` and **no event appended** — idempotent, so a client that
re-sends on reconnect does not litter the transcript.

> **Ruling P9a (added by review 1, finding M2): idempotence is evaluated against the
> session's EFFECTIVE TARGET, not against the mode currently in force.** The effective target is
> the in-force mode overlaid by any outstanding `pending: true` request. Without this, the two
> rulings compose into a silent defect: a mid-turn `setMode(Plan)` is logged `pending`, the human
> changes their mind and sends `setMode(Ask)`, `Ask` *is* the mode in force, so the request is
> answered as a zero-append no-op — **and the turn-start capture still applies the outstanding
> `Plan`.** The user's cancellation is dropped and the session enters plan mode anyway. So a
> request naming the in-force mode while a pending change is outstanding is **not** a no-op: it
> appends a cancelling `PermissionModeChanged { from, to, pending: true }` whose `to` is the
> in-force mode, and the turn-start capture takes the **last** pending `to`. A request naming the
> effective target with nothing outstanding stays the zero-append success it was. `ErrorData::VARIANTS` moves **+0**, and that
zero is registered rather than discovered, which is the discipline hooks.md §8 adopted after the
skills row's one unregistered cost was exactly this constant.

### 6.3 One event

```rust
/// A session's permission mode changed (docs/design/permission-modes.md §5).
/// Log-only; `project()` ignores it, as it ignores every `JournalEvent`.
PermissionModeChanged {
    /// The mode in force before this change.
    from: PermissionMode,
    /// The mode requested.
    to: PermissionMode,
    /// A turn was open when this was requested, so `to` does NOT take effect here — the
    /// turn-start append that follows carries the same `to` with `pending: false` (§5.3).
    pending: bool,
},
```

**`from` is a second copy of a fact the log already carries, and it is carried anyway.** The
alternative is a stateful fold inside a per-row renderer, in two clients, to print `ask → plan`.
`web/src/projection/chat.ts`'s journal rows are otherwise pure functions of one event; making one
of them depend on every prior event is a real cost paid in the place least able to afford it.
Registered here as a deliberate duplication rather than left for review to find.

### 6.4 Version bump discipline

`PROTOCOL_VERSION` moves **19 → 20** and `events::SCHEMA_VERSION` **7 → 8**, **one bump each, in
one commit** — mcp.md §8's rule and hooks' precedent (`0868a37`). The method, the response variant
and the summary field are one protocol change, not three.

---

## 7. Mid-turn changes, pending approvals, and the two controls

### 7.1 The ruling

> **Ruling P10 (a coordinator default — §13.1 Q1): the mode is captured at turn start, in
> `dispatch_submit_turn`, and is immutable for that turn.** A `session/setMode` arriving while a
> turn is open is accepted, appended with `pending: true`, answered with `pending: true`, and
> applied by the next turn's capture — which appends a second `PermissionModeChanged` with
> `pending: false` and injects the prelude line (§5.4).

*For:* the mode joins the catalog, the provider params, the policy stack and the skills freeze —
**everything else a turn depends on is already fixed at `dispatch_submit_turn`**, and adding the
one mutable input would mean a shared cell (`Arc<AtomicU8>` or a new `TurnControls` method) whose
only customer is a control the user can press twice. It takes codex's guarantee in its strongest
form: *"approval decisions use the issuing step's snapshot — so a live permission or mode change
cannot retroactively re-context the tool calls already in flight"* (`reports/codex.md:21`), here
per turn rather than per step. And it costs **zero** new `core` machinery, which is half 1 of the
hypothesis.

*Against, and it is the sharpest objection in this document:* `turn.rs`'s **outer loop drains the
follow-up queue and reopens the *same* turn rather than starting a new one** (CLAUDE.md, *The
loop*). So "the next turn" is not "after the current reply" — a session where the human keeps
sending follow-ups can keep one turn open indefinitely, and a mode toggle can sit `pending` for a
long time with the client honestly but uselessly showing `plan · next turn`. **The trigger,
named:** one observed session in which a `pending` mode outlived more than two follow-ups. The
refinement then is deepseek-harness's — apply at the step boundary, *"the only append point while
an agent runs"*, which is also where `steering::drain_queue` already runs
(`…/README.md:85`) — and it costs one shared cell plus a write confined to that boundary.

*The mitigation that ships today, and it is not a workaround:* the control that means "stop what
you are doing now" is `turn/interrupt`, which exists, is served, and is on the status line
(`crates/tui/src/render.rs:1634-1642` renders `· Esc interrupt` during a turn). The mode chip is
not that control and the copy must not imply it is (§12).

### 7.2 A pending approval is not touched

> **Ruling P11: a mode change never resolves, dismisses or cancels an outstanding
> `ApprovalRequested`.** The `ChannelApprover` stays blocked, the human answers the question they
> were asked, and the answer is honoured under the mode the turn started in.

The corpus offers three other answers and each was considered. claude-code **auto-dismisses** an
open prompt when the new mode permits the tool (`claude-code/CHANGELOG.md:2349`) — and the same
changelog records a *"Permission mode changed while the auto-mode classifier call was queued"*
notice that was later removed from approval prompts (`:813`), i.e. they hit this race and had to
surface it. opencode **retroactively resolves** other pending requests on an `always`, and a
rejection **cancels every other pending request** in that session (`reports/opencode.md:67`).
openclaw goes the other way and **denies on post-approval drift** — an approval binds the
canonical execution context and a change to it refuses the run (`reports/openclaw.md:43`).

Under Ruling P10 the question is nearly moot — a mid-turn mode change does not change the turn's
decisions, so there is no new answer to apply to a pending prompt. It is ruled explicitly anyway
because the day P10 is refined to step-boundary application, this becomes live, and the intended
answer should already be written down: **openclaw's**, not claude-code's. A human answering
"allow this write?" answered *that question*; re-deciding it from a control they pressed afterward
is the harness inventing consent, and `reports/deepagents.md:51` puts the principle better than
this spec could — a user answer *"authorizes only the exact action and target it describes"*.

### 7.3 What steer and interrupt see

Nothing changes. `turn/steer` enqueues content for the step boundary and `turn/interrupt` ends the
turn; neither reads the mode, and the mode does not read either. The named tests §0.1
measurement (5) requires are: a `setMode` during a running turn (`pending: true`, the turn's
decisions unchanged, exactly two events by turn end); a pending `ApprovalRequested` that outlives
one (the approval resolves normally, and the gate's event sequence is byte-identical to the
no-mode-change run); a `setMode` on a closed session (`ErrorData::Session`, no append); a
`setMode` to the effective target with nothing outstanding (success, `pending: false`, **zero**
appends); and — **added by review 1 (M2)** — a `setMode` naming the in-force mode **while a
pending change is outstanding**, which appends the cancelling event and leaves the next turn in
the mode it started in. Five, not four.

---

## 8. Version accounting

Following mcp.md §8's table shape and its one-bump-per-commit rule. **Deltas, not absolutes.** The
third column is read off `b0aa7f7` for orientation; **no test asserts a derived absolute**, and
every value will be re-read off the tree at landing time.

> **This is not a formality here, and review 1 proved it twice in one afternoon.** (i)
> [concurrent-turns.md](concurrent-turns.md) §8 was written the same day against the same baseline
> and predicts the *same* absolutes — `SCHEMA_VERSION` 7→8, `PROTOCOL_VERSION` 19→20,
> `JournalEvent::VARIANTS` 36→37. Both cannot be right; whichever of the two lands second
> re-derives every one of them. (ii) The `web/` row below was **already stale when it was
> written**: another agent's `session/delete` re-bucketing moved `SLOT_BOUND` 15 → 16 and `NEVER`
> 4 → 3 in the working tree before this spec was reviewed. The corrected values are in that row,
> and the plan's sequencing note names the shared files.

| Constant | Delta | At `b0aa7f7` | Derived after | Cost of the bump, and the argument |
|---|---|---|---|---|
| `events::SCHEMA_VERSION` (`crates/events/src/lib.rs:100`) | **+1** | 7 | 8 | One variant → one bump. Every existing session refuses `session/resume` with `-32002`. Purely additive: the **sixth** consecutive additive bump relying on the gap mcp.md §13 Q8 counts, and hooks.md §8 called the fifth worth stating — so is this |
| `JournalEvent::VARIANTS` (`crates/events/src/journal.rs:462`) | **+1** | 36 | 37 | `PermissionModeChanged`. `NAMES` gains `"permission_mode_changed"` in declaration order |
| `crates/events` — new public types | **+1**, and **+0** to every version constant until the variant lands | — | — | `PermissionMode` (2 arms). Registered as its own row because it lands **before** the `JournalEvent` variant (`core` names it first, §1.1) and because adding a type no `JournalEvent` names changes nothing on the wire — hooks.md §8's row, same mechanism |
| `protocol::PROTOCOL_VERSION` (`crates/protocol/src/lib.rs:190`) | **+1** | 19 | 20 | One bump covering the method, the `Response` variant and the `SessionSummary` field together |
| `Request::METHODS` (`crates/protocol/src/request.rs:391`) | **+1** | 22 | 23 | `session/setMode` |
| `Response::VARIANTS` (`crates/protocol/src/response.rs:349`) | **+1** | 21 | 22 | `ModeSet`. Follows from the method; the `pending` field is why it is not a bare ack |
| `Capability` arms (`crates/protocol/src/rpc.rs:250`) | **+0** | 12 | 12 | `session/setMode` joins `Capability::Sessions`, as `session/delete` already did (`request.rs:300`). §6.1's argument, and §15's doc repair |
| `Notification::METHODS` (`crates/protocol/src/rpc.rs:189`) | **+0** | 3 | 3 | The event reaches clients as `stream/event` and rehydrates through `log/events` for free — mcp.md §8.2's argument, third restatement |
| `ErrorData::VARIANTS` (`crates/protocol/src/error.rs:239`) | **+0** | 17 | 17 | **Registered explicitly.** Every failure is an existing `ErrorData::Session` reason (§6.2) |
| `server::DB_SCHEMA_VERSION` (`crates/server/src/schema.rs:21`) | **+0** | 2 | 2 | Nothing enters SQLite. §5.2 declines the `sessions` column deliberately and names what it costs |
| `SurfaceEvent::VARIANTS` (`crates/events/src/surface.rs:34`) | **+0** | 5 | 5 | The closed surface does not move. `project()` ignores the new variant; `surface_set_is_closed` unchanged, re-asserted at closure |
| `UserOrigin` variants | **+0** | 6 | 6 | The mode line is `UserOrigin::Synthetic` — *"Generated by the harness itself, attributed to no human keystroke"* |
| `SyntheticReason` variants | **+0** | 5 | 5 | A mode-denied call is `Denied` — *"A human or policy denied the call"*, and a mode composed into the policy stack is a policy (§4.2) |
| `PolicyDecision` arms (`crates/core/src/policy.rs:47`) | **+0** | 3 | 3 | §4.2's ruling. A `DeniedByMode` arm would force a decision at every match and buy legibility the reason string already provides |
| `tools::catalog()` entries | **+0** | 8 / 10 with MCP | unchanged | **The load-bearing zero** (§3.3, §0.1 half 2) |
| New crates / `check_boundaries.py` rows | **+0** | 13 | 13 | Ruling P1. `ALLOWED`/`EXTERNAL`/`DEV_ALLOWED` byte-identical; design.md 4.2's crate count unchanged. Joins **memory** and **subagents** — the two items whose whole delta column was zero — rather than diffs/MCP/hooks, each of which added a crate |
| New external dependencies, Rust or npm | **0** | — | — | An enum and a `match`. `Cargo.lock` and `web/package-lock.json` both unchanged |
| `crates/core` — the seam | **1 decorator + 4 constants + 2 functions, 0 forced signature changes, 0 forced call-site lines** | — | — | `ModePolicy`, `MUTATING_TOOLS`, `PLAN_SAFE_COMMANDS` (review 1), `MODE_PRELUDE_PLAN`/`MODE_PRELUDE_ASK`, `plan_denial`, `plan_safe_bash`. **Against hooks' ≈44 across four signatures** — this row is half 1 of the hypothesis in one cell, and **rule (c) did not cost it a single forced line**: the whole correction lives inside `decide`'s own body |
| `crates/core` — public API | **+5 exports, 0 signature changes** | — | — | `ModePolicy` and the constants are new `pub use`s in `crates/core/src/lib.rs`. No existing export's signature moves, which is the thing hooks.md §8 had to register as a break and this item does not |
| `crates/tui`, `crates/cli` — **forced** lines | **predicted non-zero: 5 struct-literal sites + 1 match arm** (plus **1 in `crates/server`**, next row) | — | — | **Predicted rather than hoped, on the mechanism that has now been measured twice.** `SessionSummary` gains a field, so its five struct-literal sites take one line each — `crates/tui/src/app.rs`, `screens/approval.rs`, `screens/model_picker.rs`, `screens/session.rs`, `crates/cli/src/render.rs`, the **exact five** the `context_window` field cost (CLAUDE.md's ctx-window paragraph, `6eb3caa9`). And `Response::ModeSet` forces one arm in `crates/tui`'s exhaustive `Response` match — diffs.md's falsified prediction, which cost 23 lines there; `crates/cli/src/render.rs`'s `Response` match keeps a `_` arm (compaction's finding) so it forces **nothing**. Predicted **6 forced lines in `tui`/`cli`** |
| `crates/tui` — deliberate | non-zero | — | — | The `Shift+Tab` binding in `screens/session.rs`'s `match key.code` (`:103` at `b0aa7f7`), the status-line segment in `render::status_line` + its one call site in `screens/session.rs`, and the affordance row (§12.2). **Cited by symbol: `render.rs` is being rewritten by other work in flight and `status_line` has already moved from `:1643` to `:1706`** (review 1, L1) |
| `crates/server` — **forced** line | **1 struct-literal site** | — | — | **Added by review 1 (M3).** `crates/server/src/store.rs`'s `SessionSummary` literal is the **production** one — it already carries `context_window: None` with a comment saying `dispatch.rs` overwrites it before any of the three summary-carrying responses is emitted. A `mode` field forces the identical placeholder line there, in the same commit as the field, or `crates/server` does not compile |
| `web/` | `JOURNAL_TABLE` **+1 key**, census **+1**, `SHOWN_JOURNAL_COUNT` **+1**, `SLOT_BOUND` **+1**, `NOT_PORTED`/`PORTED` **+1 row**, `wire/generated/` **+2 files** | see cell → | — | Compile errors by construction (CLAUDE.md), and budgeted. **Cited by symbol, not by line — both files are being edited by other work in flight.** `SHOWN_JOURNAL_COUNT` 14 → 15 and `HIDDEN_JOURNAL_COUNT` unchanged at **22** (the event is **shown**, §12.1) in `web/src/projection/chat.test.ts`. In `web/src/runtime/methods.test.ts` the partition assertions move `SLOT_BOUND` **16 → 17** and the sum **22 → 23**, with `CONTROL` 3 and `NEVER` 3 unchanged — **not** the "15 → 16, `NEVER` 4" this row first carried, which was `b0aa7f7`'s value and was superseded by the `session/delete` re-bucketing before this spec was reviewed (review 1, finding H2). Re-derive all four at landing time |
| `crates/providers`, `crates/sandbox`, `crates/vcs`, `crates/mcp`, `crates/hooks`, `crates/gateway` (shipped code) | **0 lines** | — | — | Named so the closure task can prove it with `git diff --stat` |

**Measured at closure (permission-modes-plan.md Task 13, 2026-09-20).** Every row above is read off
the tree in **§0.2**, which is the authoritative version of this table now — the third column here
stays as written, because it is the orientation it always claimed to be and rewriting it would
delete the record of what was predicted. Three things this table got wrong are corrected in §0.2
rather than here: (i) the `crates/tui`/`crates/cli` **forced**-line row predicted **6** and measured
**7** — the miss is `crates/tui/src/trace_stats.rs`'s exhaustive `JournalEvent` match, a third
forced-line mechanism this crate acquired at observability (2026-09-04) and that this row's survey
did not know to look for; (ii) the `crates/server` row's **1 struct-literal site** is right as far
as it goes, and `dispatch.rs` took real `Request::SetMode` handling besides, because that file
matches `Request` exhaustively twice; (iii) the `web/` row's *"`wire/generated/` **+2 files**"* is
**+1** (`PermissionMode.ts`) — `ts-rs` folds a new `Response` variant into the existing
`Response.ts`. The `crates/core` public-API row's *"+5 exports"* is **9**: it counted `policy.rs`'s
five names and omitted `mode_prelude.rs`'s four. Every version constant in the table landed exactly
as predicted, and **no re-derivation against [concurrent-turns.md](concurrent-turns.md) was needed**
— that plan's Task 7 was not in flight when Task 4 ran.

### 8.1 Is this a sixth surface variant?

CLAUDE.md makes this a stop condition. **It is not.** `PermissionModeChanged` is a `JournalEvent`;
`project()` ignores every `JournalEvent`. What a mode makes model-visible is (i) an append-only
`UserMessage { origin: Synthetic }` carrying the prelude line, using the **existing** `UserOrigin`
arm, and (ii) a `Synthetic` `ToolResult` at a denied call's declared slot, using the **existing**
`SyntheticReason::Denied`. `SurfaceEvent::VARIANTS` stays **5**.

---

## 9. Interactions with the shipped subsystems

| Subsystem | The interaction | Ruled |
|---|---|---|
| **hooks** | Ordering of mode vs. `PreToolUse` | **The mode runs first, and it is not a choice.** `ModePolicy` is *inside* the `Policy` the gate calls, and hooks.md §4.2's stage sits *between* `policy.decide` and the match — so `gate` computes `decision = policy.decide(..)` (mode already applied) and then folds `HookNarrowing` over it. Both are narrow-only, so composition order **cannot change the outcome**: `Deny` absorbs from either side and neither can produce `Allow` — verified against `orchestrator::gate`'s own `HookNarrowing` match, which has `Unchanged`/`ToAsk`/`ToDeny` and no `Allow`-producing arm, **so a `PreToolUse` hook can never override `Plan`'s `Deny`.** That the two mechanisms commute is the argument for leaving `gate` untouched, and it is asserted by a test over the 2 × 3 × 3 lattice (`PermissionMode` × `PolicyDecision` × `HookNarrowing`), not by this sentence. **One asymmetry review 1 makes explicit (M6):** the converse does not hold — a hook's `ToAsk` applied to a call `Plan` allowed (a `read`) *does* produce an `Ask` the gate routes to an `Approver`, so "`Plan` never asks" is true of `ModePolicy` and not of `gate` (§3.2, §4.3) |
| **sandbox** | `bypass`, and enforcement honesty | **No `bypass` arm** (§3.1 Refusal 2), on design.md 2.6 and `crates/sandbox/src/honesty.rs:13-15`. `confine` is not called differently in any mode and `SandboxPolicy` is untouched: plan mode denies *before* the sandbox is reached, at the gate, so no enforcement label changes meaning |
| **subagents** | Does a child inherit the mode? | **Yes. `crates/server/src/delegate.rs` composes `NoAsk(ModePolicy(mode, ..))` with the parent's mode** (§4.3). **The value threaded in is the parent turn's CAPTURED mode, never a fresh read of the parent session's folded mode** (review 1, M4): the child's policy is built from `ingredients.build(..)` inside the parent's running turn, so a live re-read would let a mid-turn `session/setMode` reach a child and break §7.1's turn-scoped immutability through the one door §7 does not watch. It arrives as a parameter on `TurnDelegate::new`. ***Amended 2026-09-20 (permission-modes-plan.md
Amendment 11, applied by Task 13): there are TWO delegates and THREE call sites, not one and two.***
concurrent-turns-plan.md Task 3 landed a second, independent delegate the same day this spec was
written — `ChannelTurnDelegate` (`crates/server/src/delegate.rs`), for a threaded turn's blocking
child — with its own constructor and its own policy-wrapping site in `run`. Left unwired, a
`Plan`-mode parent's child spawned from a THREADED turn would not inherit the mode at all: the exact
one-tool escape this row exists to close, reopened through a door the row's original text did not
know existed. Task 7 wires **both** through one shared helper, `wrap_child_mode_policy(mode, inner)`,
which builds `NoAsk::new(Box::new(ModePolicy::new(mode, inner)))` once so the two cannot drift;
`ChannelTurnDelegate::new` gains a `parent_mode` parameter beside `TurnDelegate::new`'s eleventh, and
the three call sites are `dispatch.rs`'s two production sites (`dispatch_submit_turn_inline`'s
`TurnDelegate::new` and `spawn_turn_thread`'s `ChannelTurnDelegate::new`) plus `delegate.rs`'s own
`delegate_for` test constructor. *For:* claude-code shipped the alternative — a `mode` parameter on the `Task` tool — and **deprecated and ignored it** in favour of inheritance (`claude-code/CHANGELOG.md:1048`); t3code inherits into spawned threads (`reports/t3code.md:50`). *Against:* deepseek-harness begins newly-spawned agents inactive (`…/README.md:185`). **Inheritance wins because the alternative is a hole with a name**: `task` is `Allow`ed in `Plan` (§3.2), so a non-inheriting child is a one-tool escape from plan mode. **A child never appends its own `PermissionModeChanged` and is never independently settable** — there is no `session/setMode` path to a child session, and the mode reaches it as a constructor argument, not as a fold over its own log |
| **subagents (2)** | hooks.md §10's recorded gap | **Not fixed here, and the non-fix is deliberate.** hooks.md §10 records that `delegate.rs` never calls `Agent::set_tool_hooks`, so a child runs on `NoToolHooks`, *"Trigger: the next subagents pass"*. This spec's plan opens that exact file. It still does not fix it: a different subsystem's gap repaired in passing, by an agent briefed on modes, is how a fix lands untested. §13.2 Q4 hands it back with the observation that the trigger has now fired |
| **mcp** | A pinned `Allow` in `Plan` | **Denied.** `ModePolicy` sits outside `PinningPolicy` (§4.3), and `mcp_search`/`mcp_call` are both in `MUTATING_TOOLS`, so a pin earned in `Ask` does not survive into `Plan`. hooks.md §10 ruled the same direction for hooks and this is that ruling, not a new one |
| **compaction** | Does the mode line survive a compaction? | **No, and no re-injection ships.** todo re-injects its list through `ServerCompactionHooks::after`; the obvious move is a third body there. **Declined**: `plan_denial`'s text (§4.2) names the mode at exactly the moment the model needs to know it and never otherwise, so a compacted-away prelude line is self-repairing at the cost of one step. *The trigger, named and measurable:* a census of `Denied`-by-mode results per plan-mode session, split by whether a compaction preceded them — a session showing repeated post-compaction denials is re-injection earning its place, and compaction.md §8.5's *"do not invent a second hook"* is satisfied either way because the seam would be `after`'s third body |
| **skills** | Prelude ordering | The mode line is **first** in `dispatch_submit_turn`'s `Vec<PreludeInjection>`, ahead of skills' catalog, skills' bodies and hook context (§5.4). Fixed in code, extending hooks.md §10's ordering row rather than replacing it |
| **todo** | Plan mode's output home | §10. `todo` is `Allow`ed in `Plan`; the list **is** the plan. The dependency on todo.md §0.1's removal default is registered at §13.2 Q1 |
| **observability** | The trace tab | **+0 lines.** The trace is a fold over the journal and gains one more journal kind for free. No `LatencyPhase`, no stats-line change: a mode change is not a step |

---

## 10. Where the plan goes

> **Ruling P12: plan mode has no artifact of its own. Its output is the existing `todo` list plus
> the assistant's own reply. There is no `ExitPlanMode` tool, no `<proposed_plan>` block, no plan
> file, and no approval round-trip.**

Four corpus shapes, and why each is declined:

- **A tool (`exit_plan_mode`, deepseek-harness; `ExitPlanMode`, claude-code).** deepseek-harness
  keeps it registered *while plan mode is inactive*, precisely so *"entering or leaving changes
  only the prompt section, never the request tool catalog"*
  (`…/plan-mode/README.md:93`). Here, §3.3 makes that not a trade-off but the only option — which
  means the tool would sit in the `Preamble` of **every** session, `Ask` sessions included, paid
  for on every request, doing nothing in the overwhelming majority. design.md 1.7 refuses that.
- **An approval round-trip on the plan** (deepseek-harness's Approve / Keep-planning with feedback,
  `…/README.md:61`, `:166`). It needs a second approval channel with different semantics from
  `approval/respond` — a whole subsystem, for an interaction the chip already expresses.
- **A plan file** (opencode's `.opencode/plans/*.md`, `reports/opencode.md:90`). A file the model
  writes is a file write, which plan mode forbids; the exception would be the first hole in
  `MUTATING_TOOLS`.
- **A `<proposed_plan>` prose block** (t3code/Codex,
  `t3code/apps/server/src/provider/CodexDeveloperInstructions.ts:38`). This is the closest to what
  ships, and it needs no mechanism at all: it is the assistant's reply.

**The product copy already committed to this answer before this spec existed.**
`docs/plans/ui-product-pass.md`'s empty-bench rule gives its own worked example:

> *Empty bench panels say what would fill them — e.g. "No plan yet — the agent writes one with the
> todo tool."*

So the bench already tells the user where a plan lives, and it says the todo tool. §12 makes the
chip and that panel agree rather than inventing a third home.

**The exposure this creates, stated rather than hidden.** todo.md §0.1's pre-registered default
outcome for the todo tool is **removal**. If todo is removed, plan mode's output home is the
assistant's prose alone — which is t3code's shape and is survivable, but it is a second
experiment's result reaching into this one. §13.2 Q1.

---

## 11. Testing

Three layers, mirroring mcp.md §11 and hooks.md §11.

**Layer 1 — `crates/core`, pure.** The narrowing lattice as a table: `PermissionMode` (2) ×
`PolicyDecision` (3) × the tool classes of §3.2, asserting that **no cell produces `Allow` from a
non-`Allow`** and no cell of `ModePolicy` produces `Ask` under `Plan`. The `MUTATING_TOOLS`
partition over `catalog_with(CatalogFeatures { mcp: true })` plus `task`, so a newly appended tool
fails rather than defaulting to allowed. **The `PLAN_SAFE_COMMANDS` partition** (§3.2 rule c): every
program in `AllowlistPolicy::v1()`'s `allowed` set and every `(program, subcommand)` pair in its
`subcommands` map is deliberately in or out of `PLAN_SAFE_COMMANDS` — a partition, so a later
allowlist entry is a **test failure**, never a silent plan-mode widening. `auto_edit_would_be_a_no_op`
(§0.1 measurement 3), with the failure message §0.1 (3) specifies. The six-ordering
decorator-composition test (§4.3). The `plan_denial` text asserted to name the mode and the exit
control.

**Layer 2 — `crates/server`, over a real `SessionStore` and a scripted provider.** The fold across
a process restart (`load` recovers the mode); `session/setMode` idempotence (zero appends);
`pending` semantics end to end (§7.3's five named tests, the fifth being the cancellation case); the prelude line's inject-iff-changed
predicate asserted on the projected `ModelContext`, including the **zero** for an all-`Ask`
session; a child session inheriting the mode and denying a write its parent's mode forbids; and
the prelude ordering (mode first) asserted by slot.

**Layer 3 — the measurement tests, which are the hypothesis.** `crates/server/tests/` carries the
claude-code plan-mode bash regression as a table — `touch x`, `rm -rf x`,
`echo pwned > src/main.rs`, `PATH=. cat x`, **`git diff --output=src/main.rs`** and **`cargo test`**
(the last two added by review 1: they are the lines that falsified the original ruling, and they
are denied by rule (c), not by the allowlist) — each denied in `Plan`, each with `MUTATING_TOOLS`
proven not to contain `bash`. The positive half is in the same table: **`git status` and `git log`
still run in `Plan`**, so the mode is measurably not a blanket shell ban.

**Amended at implementation (permission-modes-plan.md Task 11), Layer 3's completion note —
mapping each named measurement to the test that proves it, in
`crates/server/tests/permission_modes_e2e.rs`:**

| §0.1 measurement | Test |
|---|---|
| (2), the regression table + `MUTATING_TOOLS` proof | `claude_code_plan_mode_bash_regression_table_denies_every_row_by_the_labeled_mechanism` |
| (2)'s positive half (not a blanket shell ban) | `plan_mode_allows_git_status_and_git_log_not_a_blanket_shell_ban` |
| the mode surviving a process restart, over the wire | `permission_mode_survives_session_close_then_resume_in_a_fresh_session_store` |
| §9's hooks-row asymmetry (M6: a hook `ToAsk` over a `Plan`-allowed call still asks) | `hook_to_ask_over_a_plan_allowed_read_still_reaches_the_approver` |
| §9's hooks-row commutation claim (the 2×3×3 lattice) | `mode_and_hook_narrowing_commute_across_the_lattice` |
| (5), a mid-turn `setMode` (`pending: true`, unchanged running turn, two events by the next turn's first step) | `mid_turn_set_mode_is_pending_and_applies_at_the_next_turns_capture` |
| (5), a pending approval outliving a mode change (Ruling P11, byte-identical gate sequence) | `a_pending_approval_outlives_a_mode_change_and_the_gate_sequence_is_byte_identical` |
| (5), a cancelled pending change (Ruling P9a) | `a_cancelled_pending_mode_change_leaves_the_next_turn_in_ask` |
| §9's subagents row (a child inherits the parent turn's CAPTURED mode) | `a_child_spawned_after_a_mid_turn_set_mode_inherits_the_parents_captured_mode` |

Nine tests, all new; every one drives a real `Server` (five over a bare `.handle()` topology,
four over a real `serve()` pipe pair — a mid-turn `session/setMode` is only reachable through
`ControlInbox::classify_mid_turn`, which runs on the turn thread `dispatch_submit_turn` spawns,
so those four need a second, concurrently-writing connection to exercise at all).

**And the two client layers**, per CLAUDE.md's partition discipline: `web/`'s total-record census
(a missing or extra `JOURNAL_TABLE` key is a `tsc` error), `methods.ts`'s three-way partition, the
`PORTED`/`NOT_PORTED` `Exclude` pair, and `crates/tui/tests/web_parity.rs` — which needs **no
change**, because §12.2 rules the TUI affordance a **keybinding and not a slash command**, so
`Command` gains no variant and `slash_name`'s no-wildcard match forces nothing.

---

## 12. The clients

`docs/plans/ui-product-pass.md`'s Copy section (`:139-143`) is four sentences long — *"Sentence
case. Verbs name outcomes… Empty bench panels say what would fill them"* — and, checked rather
than assumed, **it carries no naming rule for chips**. §12.1 proposes one and flags it as a
proposal rather than citing a rule that is not there.

### 12.1 Web

> **Ruling P13: a chip in the composer strip (`web/src/ui/Composer.tsx:846`,
> `data-composer-strip`), to the left of the model chip, rendered in `--steel` and never
> animated.** `ModelChip.tsx` is the shape copied: a compact mono chip opening an upward popover.
> The chip's value is a **fold**: seeded from `SessionSummary.mode` on
> `SessionCreated`/`SessionResumed`, then advanced by `PermissionModeChanged` off the stream the
> client is already subscribed to — observability.md's pure-client-side-fold shape, restated.

Three details, each with its citation rather than a preference:

- **Steel, not heat.** `ui-product-pass.md:48-49`: *"**heat means happening/do, steel means
  where/what.**"* A permission mode is a standing condition — where/what. Heat is rationed to
  activity (`:150-151`).
- **It does not animate.** `ui-product-pass.md:135-137` budgets three motions — the 2 s live tick,
  the 300 ms strata fold, the 300 ms quench drop — and says *"Nothing else moves."*
- **A chip names the state it is in, not the action it performs** — proposed here as the naming
  rule the Copy section lacks, and derived from the two chips that exist: the model chip names the
  model; the heat gauge names the heat. So the chip reads **`ask`** or **`plan`**, lowercase mono
  like the model chip, and **`plan · next turn`** while `pending` (§7.1). Not "Enter plan mode".
  §15 proposes adding that one sentence to `ui-product-pass.md`'s Copy section.

`PermissionModeChanged` is a **shown** journal row (`JOURNAL_TABLE`), rendered as
`permission mode · ask → plan`, with the pending pair collapsed to one row carrying the affordance.
Hence `SHOWN_JOURNAL_COUNT` 14 → 15 and `HIDDEN_JOURNAL_COUNT` unchanged at 22 (§8). Shown rather
than hidden because it is a thing **the human did**, and the transcript is the record of that;
every other human act in this client — the message, the approval, the interrupt — is visible.

`session/setMode` is bucketed **`SLOT_BOUND`**, not `CONTROL`. `web/src/runtime/methods.ts:32-34`
states the rule: `CONTROL` exists *only* for the deadlock where the server blocks waiting on a
client answer. Nothing blocks on a mode change, so it takes `turn/compact`'s route.

### 12.2 TUI

> **Ruling P14: `Shift+Tab` cycles the mode, in the `match key.code` at
> `crates/tui/src/screens/session.rs:103` — below the four overlay guards, so it is inert while
> the approval modal, the sessions overlay, the model picker or the skills overlay is open.
> No `/mode` slash command, and therefore no `Command` variant.**

- **`Shift+Tab` is the corpus convention**, in three harnesses independently: claude-code
  (`reports/claude-code.md:100`), opencode (`agent_cycle_reverse: keybind("shift+tab", …)`,
  `opencode/packages/tui/src/config/keybind.ts:130-131`), deepagents
  (`reports/deepagents.md:49`).
- **No slash command**, because a two-arm cycle takes no argument and a second way to do one
  thing is what design.md 1.7 refuses. It also keeps `crates/tui/src/command.rs`,
  `crates/tui/tests/web_parity.rs` and the generated `tui-commands.generated.ts` **untouched** —
  a real, measured saving, not a stylistic one. *The trigger for `/mode`:* a third `PermissionMode`
  arm, at which point cycling stops being unambiguous.
- **The affordance is registered by hand** as a `key:` member of `TUI_KEY_AFFORDANCES`
  (`web/src/notported/affordances.ts:28`) with its `PORTED` row in
  `web/src/notported/tables.ts:45`, since the generated half only covers slash commands. The
  `Exclude`/`Record` pair makes forgetting the second half a `tsc` error.
- **The status line gains a segment, and only when the mode is not `Ask`.**
  `crates/tui/src/render.rs`'s `status_line` (`:1643` at `b0aa7f7`, **`:1706` in the working tree
  — cite the symbol, the file is being rewritten by other work in flight**) currently renders
  `<turn state> · <model> · <short session id> · <tokens> · /help`; the mode goes immediately
  after the turn state, because it modifies what the turn can do. Rendered **dim**, not accented —
  the accent belongs to the model (`render.rs`'s model segment — **re-check after the in-flight
  `theme.rs` refactor lands**). A default `Ask` costs zero columns,
  which is claude-code's badge logic inverted to match our opposite default (it badges `manual`,
  the non-default; we badge `plan`, ours).

---

## 13. Open questions

### 13.1 Ruled by default, awaiting ratification

**These five were the maintainer's to rule. The defaults are taken so the work is not blocked.
Each is binding on the implementation and reversible by ratification; the evidence *against* each
is recorded beside the evidence for it, so reversing one is a decision with a written basis.**

***Status at closure, 2026-09-20 (permission-modes-plan.md Task 13): all five are STILL
UNRATIFIED.*** Each one shipped, each one is now load-bearing in code, and **none of them is
promoted to a settled ruling by having shipped** — that is the whole point of recording them here
rather than in the body. What implementation added to each is listed with it below; nothing was
reversed. **Q3 remains the one to look at first**, and closure makes its cost concrete rather than
hypothetical: `PLAN_SAFE_COMMANDS` now exists as a second list beside `AllowlistPolicy::v1()`, with
a partition test (`crates/core/src/policy.rs`) whose job is to turn drift into a failure, and §0.2's
regression table shows two rows that are denied by that list **alone**.

**Q1 — Turn-scoped or step-scoped capture?** **Ruled: turn-scoped** (§7.1). *For:* zero new `core`
machinery, and codex's in-flight guarantee in its strongest form. *Against:* the outer loop
reopens the same turn, so `pending` can persist across arbitrarily many follow-ups; deepseek-harness
chose the step boundary deliberately, and it is *"the only append point while an agent runs"*.
*Trigger:* one observed session where a `pending` mode outlived more than two follow-ups.
*Ratification would change:* §7.1 and one shared cell in `server`. *At closure (2026-09-20): shipped
as ruled.* The capture is a single read at the top of `dispatch_submit_turn`, before the
inline/threaded branch, and the same captured value is threaded to the policy stack, the prelude and
every child delegate — so there is no shared cell to race, and no trigger observation exists yet.

**Q2 — Two arms, or three with `AutoEdit` shipped inert?** **Ruled: two, and `AutoEdit` refused —
now on a structural ground, not only a measured one** (§3.1 Refusal 1, corrected by review 1). *For:*
it changes zero decisions today, **and** `acceptEdits` is a *widening* while `PermissionMode` is
narrow-only by construction, so the arm is inexpressible in this type against any policy. *Against:*
`acceptEdits` is the corpus's most-used arm and its absence will read as a gap; and claude-code's is
**not** vacuous there — it still prompts on build-tool config that grants code execution
(`claude-code/CHANGELOG.md:1920`), which is a real behaviour this harness has no equivalent of at
all. *The alarm was re-aimed:* a red `auto_edit_would_be_a_no_op` signals that the `Permission
policies` row has something to say about writes, **not** that this enum should grow an arm (§0.1
measurement 3). *Ratification would change:* the narrow-only property itself, which is a larger
decision than one arm — that is the point of recording it here. *At closure (2026-09-20): shipped as
ruled, and the alarm is green* — `auto_edit_would_be_a_no_op` passes, so `AutoEdit` is still a no-op
against `AllowlistPolicy::v1()` (§0.2 (4)).

**Q3 — How is `bash` narrowed in `Plan`?** **Originally ruled: not at all. REVERSED by review 1 on
2026-09-19, before implementation, on evidence the first ruling did not have.** The *"against"* the
first draft recorded — *"a single wrong entry in the allowlist becomes a plan-mode write"* — turned
out to name two entries that are already there: `git diff --output=<file>` writes an arbitrary file,
and `cargo check`/`build`/`test` execute arbitrary repository code, all four `Allow` today with no
redirection, no assignment prefix and no `env` (§3.2 carries the reading of
`command_is_allowed` that shows why: only `args.first()` is ever checked).

**Ruled now (a coordinator default, and the one ruling in this document a maintainer should look at
first): `bash` stays OUT of `MUTATING_TOOLS`, and `Plan` adds rule (c) — a
`PLAN_SAFE_COMMANDS` pair list checked over the same parse tree.** *For:* it is the only option
under which plan mode's one-sentence promise — *"the session may look at the world and may not
change it"* — is true; it is structural, not a string scan; it costs nothing in `Ask`; and it keeps
`git status`/`git log`, the two reads a planning session actually wants.

*The alternative, written out rather than dismissed:* keep the allowlist un-narrowed and **relabel**
the mode honestly — "no edits, writes, memory writes or MCP calls; builds, test runs and every other
allowlisted command still run." That is cheaper (no new constant, no second list to keep in step with
`v1()`) and it is what deepseek-harness effectively ships (*"Plan mode guides rather than
restricts"*, §2.3 Correction 2). It is not taken because a mode whose name promises read-only and
whose implementation runs `cargo test` is the kind of false promise §3.1 Refusal 1 rejects an arm
for making. *Ratification would change:* rule (c), one constant, §5.4's prelude text, and §11's
regression table.

*A standing cost of the ruling, named:* `PLAN_SAFE_COMMANDS` is a second list that must be kept in
step with `AllowlistPolicy::v1()`. §11's partition-style test (every `v1()` entry is deliberately in
or out of it) is what makes drift a failure rather than a silent widening.

*At closure (2026-09-20): shipped as ruled, and the cost is now measured rather than forecast.* The
partition test exists (`crates/core/src/policy.rs`, over `v1()`'s `allowed` set **and** its
`subcommands` map), `PLAN_SAFE_COMMANDS` is `v1()`'s bare-name programs plus exactly
`("git","status")` and `("git","log")`, and §0.2's regression table shows the two rows —
`git diff --output=src/main.rs` and `cargo test` — that **only** rule (c) denies, with `v1()`'s own
`Allow` for each asserted directly in the test rather than inferred. That is what ratifying the
alternative would give back, and what it would give up.

**Q4 — Is `PermissionModeChanged` shown or hidden in the web transcript?** **Ruled: shown**
(§12.1). *For:* it is a thing the human did, and every other human act is visible. *Against:* a
user toggling back and forth litters the transcript with rows that are not content, and this
client's journal rows skew hidden — 22 hidden against 14 shown today. *Ratification would change:*
one `JOURNAL_TABLE` value and two count literals. *At closure (2026-09-20): shipped as ruled* —
`SHOWN_JOURNAL_COUNT` is **15** and `HIDDEN_JOURNAL_COUNT` **22**, and the TUI's transcript shows
the row too (`ChatItem::ModeChanged`, tui-crate.md §14), so ratifying the other way now costs two
clients rather than one.

**Q5 — Does a child session's mode appear anywhere?** **Ruled: no.** The child inherits, appends no
`PermissionModeChanged` of its own, and has no `session/setMode` path (§9). *For:* the mode is not
the child's state, it is the parent's, and duplicating it into the child's log would create two
sources for one fact. *Against:* a human reading a child transcript in the web client's subagent
view cannot see why a write was denied there, except from `plan_denial`'s text in the synthetic
result — which is real but is prose, not a typed fact. *Ratification would change:* one append in
`delegate.rs`. *At closure (2026-09-20): shipped as ruled*, and pinned —
`plan_mode_parent_denies_child_write_with_no_approval_asked_and_no_mode_event`
(`crates/server/src/delegate.rs`) asserts zero `PermissionModeChanged` in a child's own log.

### 13.2 Genuinely open

**Q1 — Plan mode's home depends on another experiment's survival.** todo.md §0.1's pre-registered
default for the `todo` tool is **removal**, and §10 makes the todo list plan mode's output home.
If todo goes, plan mode keeps working and loses its artifact. Owned jointly; neither spec can
answer it alone.

**Q2 — `MUTATING_TOOLS` is a name list where a `Tool::side_effect_free()` declaration belongs.**
core-crate.md §13 Q2 already records the trigger. The complication this spec adds: tools-crate.md
§1 says `tools` holds no policy, and an effect declaration on the `Tool` trait is arguably a policy
fact wearing a tool's clothes. The question is which of the two rules gives.

**Q3 — Per-tool and per-glob rules are a policy, and this item makes their absence more visible.**
opencode's `{permission, pattern, action}` triples with `findLast` precedence
(`reports/opencode.md:60-62`) and deepagents' `FilesystemPermission(operations, paths, mode)`
(`reports/deepagents.md:46`) are two shapes for *"ask before touching `*.env`"*, which a mode
cannot express. The `Permission policies` experiment row owns this; §14 adds one sentence there
noting the adjacency.

**Q4 — hooks.md §10's `delegate.rs` gap now has a fired trigger and no owner.** Its trigger was
*"the next subagents pass"*; this plan opens `delegate.rs` and deliberately does not fix it (§9).
Someone should, and it should not be an agent briefed on modes. ***Closed-over, not closed, 2026-09-20:*** Task 7
opened `delegate.rs`, added `wrap_child_mode_policy` beside the untouched gap, and left
`Agent::set_tool_hooks` uncalled — the existing named test
(`channel_turn_delegate_run_does_not_wire_controls_mcp_compaction_or_tool_hooks_task_4_8_gap`) is
unmodified and still passes, which is the gap's own proof that it is still there. Still no owner.

**Q5 — What a mode means for a *resumed* session whose log ends mid-turn.** `load` folds the mode
from the log, including a trailing `pending: true` whose turn never completed. The fold ignores it
(§5.3), so the mode reverts to what was last actually applied — which is correct and is also
silent. Whether the resumed client should be told *"a pending mode change was dropped"* is a UX
question with no obvious cheap answer. **Review 1 widens this question rather than answering it:**
§6.2's Ruling P9a makes a *cancelling* `pending` event a real thing a log can end on, so the
resumed client can now be silently wrong in two directions — a dropped change and a dropped
cancellation — and both have the same cheap-answer problem.

---

## 14. The experiments-README row, verbatim

**Already applied.** This row was **appended** to `docs/experiments/README.md`'s table on
2026-09-19, immediately after the **Observability** row — a new row, not an edit of the existing
**Permission policies** row, which is a different bet (what `AllowlistPolicy` should be *replaced
by*, where a mode *narrows* one) and which §15 amends with one adjacency sentence. The text below
is the standing row verbatim; the plan's closure task **verifies** it against this section and
appends the result block, rather than inserting a second copy. ***Done 2026-09-20 (Task 13): the
standing row was diffed against this blockquote and is byte-identical, and the result block — §0.2's
record in the README's own form — was appended to it. This blockquote is deliberately NOT updated
with the result: it is the pre-registration, and it stays the pre-registration.*** **Review 1 (2026-09-19) amended the
row and this copy in the same edit, so the two are still byte-identical** — measurement (2) now
records its own falsification, measurement (3)'s alarm is re-aimed, measurement (5) is five cases,
and the `bash` claim is rule (c) rather than "no rule at all".

> | Permission modes | **Hypothesis (structural, two halves, plus an outcome half whose pre-registered default is REMOVAL).** *Half 1 — the seam.* A session-scoped permission mode is expressible as a **pure `Policy` decorator** — `ModePolicy(PermissionMode, Box<dyn Policy>)` beside `NoAsk` — with **zero** change to `Policy`, `Approver`, `PolicyDecision`, `orchestrator::gate`, `speculation_safe` or `run_step`, and therefore **zero forced call-site lines in `crates/core`**, against hooks' **≈44** across four signatures. This is a direct challenge to a shipped ruling: [hooks.md](../design/hooks.md) §4.1 ruled the decorator shape *wrong* because *"a hook subprocess is a world-mutation"* on `step.rs`'s bare speculative `policy.decide`. The claim here is that the ruling is about **effects, not shape** — a mode reads an enum. **If the mode needs one `gate` parameter or one new `PolicyDecision` arm, half 1 is falsified and hooks.md §4.1 generalizes further than it claimed**, which is the more interesting outcome. *Half 2 — the catalog, forced rather than chosen.* The mode changes **zero** entries in `tools::catalog()` and **zero** bytes of the `Preamble` — and unlike deepseek-harness, which adopts an identical-catalog rule by choice (*"Mode transitions do not change the tool catalog"*), here it is structural: one `Preamble` per session, authored at session start, nothing rewrites history. **Falsifier: any mode semantics inexpressible without adding or removing a tool** — `exit_plan_mode` is exactly such a tool and [permission-modes.md](../design/permission-modes.md) §10 declines it. **Measurement.** (1) **The census**, pre-registered as **deltas**, never absolutes: `events::SCHEMA_VERSION` **+1**; `JournalEvent::VARIANTS` **+1** (`PermissionModeChanged` — deepseek-harness's log-only whole-value `plan/mode` event, adopted with its rule that the last logged value is the state); `protocol::PROTOCOL_VERSION` **+1**; `Request::METHODS` **+1** (`session/setMode`); `Response::VARIANTS` **+1** (`ModeSet`, carrying `pending`); and **+0** on `DB_SCHEMA_VERSION` *(the `sessions` column declined deliberately, §5.2, because a `DB_SCHEMA_VERSION` bump refuses the whole database where a `SCHEMA_VERSION` bump only refuses resume)*, `Capability` arms *(`session/setMode` joins `Sessions`, as `session/delete` already did)*, `Notification::METHODS`, `ErrorData::VARIANTS` *(registered explicitly — the skills row's one unregistered cost was this constant)*, `SurfaceEvent::VARIANTS`, `UserOrigin`, `SyntheticReason`, `PolicyDecision` arms, `tools::catalog()`, **new crates (+0) and new `check_boundaries.py` rows (+0) — joining memory and subagents, the two items whose whole delta column was zero, rather than diffs/MCP/hooks, each of which added a crate** — and new external dependencies in either language. `crates/tui`/`crates/cli` **forced** lines predicted at **6**: the five `SessionSummary` struct-literal sites the `context_window` field cost verbatim, plus one `Response::ModeSet` arm in `tui`'s exhaustive match (diffs' falsified prediction, made again deliberately in the direction that was right). (2) **The claude-code plan-mode bash regression, re-run here as a test — and it has ALREADY RETURNED A RESULT, at review, before implementation.** claude-code's plan mode let file-modifying Bash — `touch`, `rm` — auto-run with no prompt (`claude-code/CHANGELOG.md:1013`). The claim first registered was that the identical inputs are denied here **with no mode-specific carve-out**, because `AllowlistPolicy` decides from the tree-sitter-bash **parse tree** and neither name is allowlisted. **That claim was falsified on 2026-09-19 (review 1) and the falsification is the finding, not a repair:** `git diff --output=src/main.rs` and `cargo check`/`build`/`test` are all **allowlisted** — `command_is_allowed` checks only `args.first()` against the subcommand map — and all of them change the world, the first by writing an arbitrary file and the rest by executing arbitrary repository code (`build.rs`, proc macros, test binaries) and writing `target/`. A parse-tree matcher closes the three gaps a name-only matcher has and closes none of the gaps an under-scrutinised allowlist ENTRY has; the argument moved one level down, from the matcher to the list. **What ships instead:** `bash` stays absent from `MUTATING_TOOLS` and `Plan` adds rule (c), a `PLAN_SAFE_COMMANDS` pair list checked over the same parse tree — `v1()`'s bare-name programs plus `git status` and `git log`, with `git diff` and every `cargo` subcommand excluded by name and reason. The regression table keeps the original four rows, gains the two that falsified it, and keeps its positive half (`git status` still runs in `Plan`). (3) **The `AutoEdit` no-op, measured before it is refused.** `AllowlistPolicy::decide` returns `Allow` unconditionally for every tool but `bash`/`mcp_search`/`mcp_call`, so `write` and `edit` are **already** auto-accepted and an `acceptEdits` arm would change **zero decisions**. The refusal ships with a standing test, `auto_edit_would_be_a_no_op`. **Review 1 re-aimed what that alarm means:** `PermissionMode` is narrow-only by construction and `acceptEdits` is a *widening*, so the arm is inexpressible in this type against ANY policy — a red test says the **Permission policies** row now has something to say about writes, never "add a third arm here." The refusal therefore rests on a structural ground as well as a measured one. (4) **The prelude cost, pre-registered as an exact zero:** a session that never leaves `Ask` appends zero mode-prelude tokens and zero events, asserted on the projected `ModelContext`. (5) **The mid-turn semantics are tests, not paragraphs:** a `setMode` during a running turn, a pending approval that outlives one, a `setMode` on a closed session, a `setMode` to the mode already in force, and a `setMode` that CANCELS an outstanding pending change (review 1: idempotence measured against the mode in force rather than the effective target would silently let the cancelled change apply anyway) each produce a *named* outcome. (6) **The outcome half, default REMOVAL** (todo.md §0.1's shape, deliberately): plan mode earns the `Plan` arm only if, over **N ≥ 15 paired tasks on one named model**, it yields a plan the human acts on without rollback more often than the same task in `Ask`. With no such measurement, the `Plan` arm goes — which leaves a one-arm enum, i.e. the whole subsystem. **Known before starting.** **Two arms, not four.** `AutoEdit` is refused as a measured no-op and as a narrow-only impossibility (above); **`bypass` is refused outright, not deferred** — no v1 sandbox backend returns `Enforcement::Full` (`crates/sandbox/src/honesty.rs:13-15`, pinned by `no_backend_reports_full`), so a bypass mode would claim another layer is holding a line that layer reports, in a type, it is not; claude-code's real answer to `--dangerously-skip-permissions` is a devcontainer with default-DROP egress, not a mode; and `AllowAlways` plus the pin store is already the audited, incremental version. *Its trigger is named:* unattended runs for the **Scored evals** row, landing as a run posture with a sandbox precondition, never as a clickable arm. **The mode is model-visible and therefore logged** — one append-only `UserMessage { origin: Synthetic }` at turn start, injected only when the mode changed (deepseek-harness's *"only when the text actually changed"* rule), never a `Preamble` layer, so the cache prefix extends rather than breaking. `events::SCHEMA_VERSION` bumps by one, making every existing session unresumable — the **sixth** consecutive additive bump relying on mcp.md §13 Q8's gap. **Subagents inherit the parent's mode**, because claude-code shipped the alternative (a `mode` parameter on `Task`) and **deprecated and ignored it**, and because `task` is allowed in `Plan`, so a non-inheriting child is a one-tool escape. **Five of the spec's rulings are coordinator defaults the maintainer has not seen** (§13.1). **Two report citations are corrected in place** as provenance repairs: t3code's `CODEX_PLAN_MODE_DEVELOPER_INSTRUCTIONS` is a function, `codexPlanModeDeveloperInstructions()`; and deepseek-harness's plan mode does not forbid tools at all — only the catalog half of that report line survives. | reports/claude-code.md, reports/deepseek-harness.md, reports/codex.md, reports/t3code.md, reports/opencode.md, reports/deepagents.md, reports/openclaw.md, reports/hermes-agent.md |

---

## 15. The amendments this spec requires

Listed here so they are decided rather than discovered; **[permission-modes-plan.md](../plans/permission-modes-plan.md)'s
closure task applies every one**, and this spec writes none of those files. **Two are corrections
this spec inherits rather than causes** (§2.3) and are listed first, as provenance repairs under
CLAUDE.md's *"Constants cite provenance"* discipline applied to prose.

| Target | What changes |
|---|---|
| `docs/design/todo.md:44` | *Inherited correction.* `CODEX_PLAN_MODE_DEVELOPER_INSTRUCTIONS` does not exist; the identifier is `codexPlanModeDeveloperInstructions(browserToolsAvailable)` at `t3code/apps/server/src/provider/CodexDeveloperInstructions.ts:24`. The claim survives, the citation does not. **Same line** gains the resolution: the deferral is answered by this spec |
| `docs/design/todo.md:163` | *Inherited correction.* The deepseek-harness row's *"keeping the identical catalog across modes"* stands; `reports/deepseek-harness.md:154`'s adjacent claim that plan mode *lists mutation tools it forbids* is contradicted by the current repo (`deepseek-harness/packages/plan/README.md:13`) and the row notes which half is load-bearing |
| `docs/design/todo.md` §11 Q6 | Gains the record that plan mode landed **without** goals or acceptance criteria and **with** the todo list as its output home, so Q6's *"what does done mean"* question is unchanged and unabsorbed |
| `docs/design.md` 2.5 | The row's rationale gains the mode decorator: the swappable policy is now also a *composable* one, with two shipped decorators (`NoAsk`, `ModePolicy`) and the stack order ruled at permission-modes.md §4.3 |
| `docs/design.md` 2.7 | Gains the mode prelude as a named instance of *"content that changes within a session enters as append-only user messages"* — the fourth, after skills, todo's restatement and hook context |
| `docs/design/hooks.md` §4.1 | Gains a cross-reference: its refusal of the `Policy`-decorator shape is about **effects**, and permission-modes.md §4.1 takes the decorator for a pure narrowing on exactly that reading. Whichever way the measurement goes, §4.1's scope is recorded rather than left ambiguous |
| `docs/design/hooks.md` §10 | The subagents row's *"Trigger: the next subagents pass"* gains the note that the trigger has fired (permission-modes-plan.md opens `delegate.rs`) and that the gap was **deliberately not fixed** there |
| `docs/design/subagents.md` §5 | Gains the mode-inheritance ruling, the stack order `NoAsk` → `ModePolicy` → `PinningPolicy` → `AllowlistPolicy`, and (review 1) the rule that the value threaded into a child is the **parent turn's captured mode**, never a live read — with the note that `TurnDelegate::new` therefore gains a parameter and its two call sites change |
| `docs/design/compaction.md` §8.5 | Gains the record that a third `after` body was **considered and declined**, with the census trigger that would land it |
| `crates/protocol/src/rpc.rs:252` | *Documentation defect repair.* `Capability::Sessions`' doc lists four methods; it has omitted `session/delete` since that method landed and now also needs `session/setMode`. Four → six |
| `docs/plans/ui-product-pass.md` §Copy | Gains one sentence: **a chip names the state it is in, not the action it performs** — proposed by §12.1, derived from the two chips that exist, and flagged as new rather than cited as existing |
| `CLAUDE.md` | The deferred-capabilities paragraph gains the permission-modes block; the `Seams` bullet on `Policy` + `Approver` gains `ModePolicy` beside `NoAsk`. **No crate-table row and no dispatch-thread IO entry** — this item adds neither, and the two zeros are stated in the paragraph rather than left to be noticed |
| `docs/experiments/README.md` | A new **Permission modes** row (§14), appended; and the existing **Permission policies** row (`:16`) gains one adjacency sentence saying the two are neighbours and what separates them (a mode narrows a policy; the other row replaces one) |
