# Compaction — Design Spec

The subsystem [design.md](../design.md) 3.2 ruled the *shape* of four specs ago and then deferred
half of: "*shadow summaries … applied in two-tier order … with audit-before-accept. **v1
implements pruning only***". This is the spec that lights the whole thing up, and it opens by
recording that the v1 cut it inherited has been **overridden by the maintainer** (§0.2).

Parent decision records: **[design.md](../design.md)** — 2.1 (the log is the truth, the context
is a projection), 2.7 (cache-prefix stability, the single most convergent finding in the corpus),
3.1 (the closed surface), 3.2 (the composite compaction ruling this spec both implements and
amends), 3.4 (oversized-output eviction — the same mechanism, already shipped), 4.3 (the
error/recovery taxonomy, which already declares a `Compress` rung), 5 item 9 (the v1 cut-line
row). Sibling specs, all merged and shipped: [events-crate.md](events-crate.md) (§2.1 the
coordinate system, §2.2 the whole-step range, §3 the closed surface, §4 journal events, §6 the
projection, §8.2 the schema version), [server-crate.md](server-crate.md) (§4.1/§4.2/**§4.2a** —
the one concrete blocker this spec must clear, §5.3 the method table, §6.4 the reader/writer
split, §6.4.6 the capability flip), [core-crate.md](core-crate.md) (§7 eviction, §8.1 the
recovery ladder, §11 steering), [providers-crate.md](providers-crate.md) (§2.3 the
shape/stream split, §5.5 cache-break attribution),
[protocol-amendments-gui.md](protocol-amendments-gui.md) (§6 the version accounting and its
"relative, not absolute" rule), [diffs.md](diffs.md) (the closest structural precedent: a
subsystem lighting up a pre-registered wire method, with an honesty-label vocabulary and a
two-gates ruling), [sandbox-crate.md](sandbox-crate.md) (the honesty-label doctrine this spec
copies wholesale), [web-client.md](web-client.md) (§10.4 the three-way method partition).

Evidence base, cited by file and section throughout: **`reports/`** — the ten harness
deep-research reports one directory above this repo — plus the repos themselves, read directly
where a report summarises rather than quotes.

Status: agreed design, pre-implementation. Decided 2026-09-01.

---

## 0. What this document decides, and what it does not

design.md 3.2 ruled the **shape** (shadow summaries, two-tier, audit-before-accept) and named the
three harnesses to copy from. It ruled nothing below, and every one of these has to be ruled
before a line is written:

| Question | Ruled in | By whom |
|---|---|---|
| What fires compaction, and on what measurement | §2 | maintainer (the trigger), architect (the measurement) |
| Where the context-window number comes from, and what happens when there is none | §2.3 | architect |
| How coarse a cut may be | §3.1 | architect |
| How server-crate.md §4.2a is fixed | §3.3 | architect, on a maintainer instruction to rule it |
| What the two tiers actually *do*, and why "cheap first" is coherent | §4.2 | architect |
| How the escalation re-measures without a second model call | §4.4 | architect |
| How a summarization request is built without fabricating a `ModelContext` | §4.5 | architect |
| What audits a summary, and what happens when it is rejected | §4.6 | architect |
| Which crate the code lives in, and where the blocking provider call runs | §1, §4.7 | architect |
| The wire shape, its capability, and the `NEVER` re-bucketing | §6 | architect |
| The hook a post-compaction re-injection uses | §8.1 | maintainer (that it exists), architect (its name and contract) |
| `SCHEMA_VERSION` / `PROTOCOL_VERSION` / `DB_SCHEMA_VERSION` impact | §7 | architect |

**What it does not decide.** What the todo list's re-injected text says (§8.1 — this spec names
the hook, todo.md owns the payload) or what the skill catalog re-appends (§8.3 — same hook, same
split of ownership). Whether the model can *retrieve* what pruning removed (§12 Q6 — hermes'
`session_search_tool` is a tool-catalog change, design.md 3.3, and a different spec). A
`/context` budget visualiser (§9.2, deferred with a trigger). Per-*session* compaction of a
child session's own log (subagents.md's, §8.4).

### 0.1 The hypothesis, and what would falsify it

design.md 1.7 makes every capability beyond the v1 cut-line an experiment with a written
hypothesis. The experiments README's standing stub for this row reads: "*Appending an audited
summary event that shadows a range beats pruning-only on long sessions, and audit-before-accept
(openclaw safeguard) prevents lossy summaries from persisting.*" That stub is about *outcomes*
and needs a week of use. This spec adds a second, structural claim that a single implementation
answers:

> **Hypothesis.** Compaction was designed into the event vocabulary four specs ago, and lighting
> it up is **driving existing types, not adding them**. Concretely: **zero** new `SurfaceEvent`
> variants, **zero** new `JournalEvent` variants, **zero** new `ShadowCause` variants, **zero**
> new `CompactionStrategy` variants, **zero** new `AppendError` variants, **zero** new
> `ErrorData` variants, **zero** new `Capability` arms, **zero** new `Request::METHODS` entries,
> **zero** new notifications, **zero** new crates, **zero** new external dependencies, **zero**
> change to `events::SCHEMA_VERSION`, and **zero** change to `DB_SCHEMA_VERSION`. The whole wire
> cost is **one** new `Response` variant and one reshaped `Request` variant, i.e.
> `PROTOCOL_VERSION` **current+1**. The one seam that grows is `EventSink`, by **one** method
> (§4.5) — recorded as a prediction of its own rather than hidden inside "no vocabulary", because
> a seam change is the kind of cost this project has learned to name (providers-crate.md §9's
> falsified "both shaping tables gain a row and nothing else moves").
>
> **Measurement.** (1) Each count above is a pre-registered prediction checkable by the census
> constants (`SurfaceEvent::VARIANTS`, `JournalEvent::VARIANTS`/`NAMES`, `Request::METHODS`,
> `Notification::METHODS`, `Response::VARIANTS`, `ErrorData::VARIANTS`, `Capability`'s arm count)
> and by `git diff --stat`. Any excess is a recorded gap written up before it is implemented, the
> way diffs.md §7 records its own two falsified sub-predictions. (2) A `crates/server/tests/`
> end-to-end flow: a scripted session driven past the threshold produces, in order,
> `CompactionStarted` → N `Shadow` events → `CompactionCompleted`, the next request's
> `MetricSample::CachePrefix` carries `break_reason: HistoryRewritten` **with no new attribution
> code written** (§5.3), and `project()` over the resulting log yields a context whose
> `replace_generation` advanced. (3) An audit rejection is a passing test, not a paragraph: a
> scripted provider returning a truncated summary produces `CompactionRejected` and a log whose
> projection is byte-identical to the pre-compaction one.
>
> **Known before starting.** Compaction is the first thing in this project that makes a
> **blocking provider call outside a step** (§4.7), and it is paid on the dispatch thread inside
> gui.md §3.6's one-turn-at-a-time window, so it is latency the user feels directly. It is also
> the first subsystem whose *default configuration* cannot use half of it: the zero-config
> discovery path (provider-wiring.md §3.9) knows no context window, so the preventive trigger is
> unavailable there and only the reactive one fires (§2.3). And `Capability::Compaction` is the
> **last** member of `Capabilities::v1_with_controls`'s `not_yet_served`
> (`crates/protocol/src/rpc.rs`), so serving it empties that list — which makes one shipped
> table-driven test vacuous for that split, named in §7 rather than discovered late.

**Answered 2026-09-02 (compaction-plan.md Task 15).** The hypothesis above is checked clause by
clause, with the measurements run rather than asserted, in
[docs/experiments/README.md](../experiments/README.md)'s **Shadow-summary compaction** row — a
result block in the form the TUI, Linux-sandboxing and GUI rows use. **Held on every count**, with
**two falsified sub-predictions recorded there rather than smoothed over** (one in `crates/gateway/`,
one in `crates/cli/`, both a line or a direction rather than a design). The *outcome* half of the
standing stub — whether an audited summary beats pruning-only on long sessions — is **not**
answered and needs a week of real use, which that block says in as many words. Every one of the
three "known before starting" costs materialised as written: the blocking call is on the dispatch
thread, the discovery path gets no preventive trigger, and serving `Compaction` emptied
`v1_with_controls().not_yet_served`.

### 0.2 The maintainer's three binding rulings, and the design.md amendment one of them forces

Recorded at the top, cited as `M1`/`M2`/`M3` throughout, because two of them close questions this
document would otherwise have to argue.

> **M1 — Trigger.** Auto at a fraction-of-window threshold, **scoped codex-style to the tokens
> after the frozen `Preamble`**, plus a manual `/compact` command. (§2.2 implements it; §2.4 says
> how "tokens after the preamble" is obtained in a workspace with no tokenizer.)
>
> **M2 — Scope.** **Both tiers ship together**: prune *and* LLM-summarize, as an escalation —
> prune first, summarize if still over.
>
> **M3 — Todo interlock.** After a compaction, the todo list is re-appended as a stable-header
> `UserMessage`. This spec must leave a hook for post-compaction re-injection; it names the hook,
> todo.md owns the text.

**M2 overrides design.md 3.2's v1 cut, and the override is a maintainer decision recorded as
one.** design.md 3.2's Choice cell ends "**v1 implements pruning only**", and design.md §5's
cut-line item 9 reads "Pruning-only compaction (shadow-summary compaction is v1.1)"; the
`Deferred with hypothesis stubs` list carries `shadow-summary compaction` as a separate deferral.
Those three lines are now false together, and the plan's closure task amends all three by name
(compaction-plan.md Amendments 1–3). The reason the override is cheap is §0.1's hypothesis: the
summarization tier costs *no new vocabulary* over the pruning tier, because
`ShadowCause::Summary` and `CompactionStrategy::Summarize` were both drawn for it in the same
commit as `Pruning`/`Prune` (`crates/events/src/surface.rs`, `crates/events/src/journal.rs`).
Shipping one tier and deferring the other would have deferred a *policy*, not a *cost* — and the
policy is where the whole research value of this subsystem lives.

**A fourth ruling is this architect's, and it is a scope addition beyond M1 and M2 rather than an
override of either** (revised after cross-review, 2026-09-01). §2.2 adds a **third** trigger M1
does not name — reactive recovery on `ErrorClass::ContextOverflow`, i.e.
`recovery_for(ContextOverflow, 1) → Recovery::Compress` (§2.5) — for a reason M1 could not have
anticipated: without it, the *default* configuration gets no automatic compaction at all (§2.3),
and `Recovery::Compress` is a rung the ladder already declares and currently answers with `Abort`
plus an apology string (`crates/core/src/recovery.rs` `CONTEXT_OVERFLOW_ABORT_DETAIL`: "*context
overflow: no compaction is available in v1 to recover it, so the turn aborts rather than silently
dropping history*"). Leaving that string true after shipping compaction would be the subsystem
refusing to fix the exact failure it exists for. *(The string quoted here is the pre-Task-8 one,
kept as the record of what the ruling was reacting to. It was rewritten — not deleted, since the
`Abort` arm stays reachable — in Task 8; the current text names a compaction that ran and did not
free enough. Plan Amendment 8.)*

**M1 ruled a preventive threshold and a manual command; M2 ruled that both tiers ship. Neither
ruled a recovery-ladder rung, so the third trigger is scope this spec added and is counted as
added** — here, in §2.5, in §0.1's accounting, and in the plan's Task 8 completion note, which
states it as a scope addition rather than letting a reader infer it from M1.

**It also needs its own dispatch-path argument, because §4.7's was written for the preventive
path.** §4.7's site (a) already reads "*preventive and reactive*", but the reasoning printed
beside it — that the summarization call is "*the same call the very next line of the same loop is
about to make*" — describes only the preventive site, at the top of `run_turn`'s step loop. This
is the argument behind the other word. The reactive trigger fires one level in, on
`run_step_with_recovery`'s `Recovery::Compress` arm, and that is **the same thread and the same
call stack**: `run_step_with_recovery` is called *from* that step loop, the `Provider` it uses is
the turn's own, and the step it is about to re-issue is the very request whose overflow opened the
arm. Site (a)'s ruling therefore covers it verbatim — one blocking call, no thread, no channel, on
the one dispatch thread — and the recovery path is in fact the *narrower* case of the two, because
it fires only after a provider has already refused the request, so the round trip it costs buys
back a turn that was otherwise going to abort. What it does **not** get is a second attempt: §2.5
caps it at `attempt == 1` precisely so a blocking call on the dispatch thread can never become a
loop of them.

---

## 1. Where the code lives

### 1.1 The candidates, against the boundary map

`scripts/check_boundaries.py`'s `ALLOWED` map is the architecture's enforcement mechanism
(design.md 4.2), so "where does it live" is answered by asking which row it would have to edit.

| Candidate | What it costs | Verdict |
|---|---|---|
| **A new crate** (diffs.md §1.1's answer) | `vcs` earned a crate because it drove an external program and depended on nothing. A compaction policy depends on the projection (`events`), the provider (`providers`), and the sink — i.e. on exactly `core`'s dependency row. A crate with `ALLOWED = {"events", "providers"}` that `core` then depends on is `core`'s own inner half wearing a second name | **No** |
| **`events`** | `events` is policy-free by construction: it decides what a legal log *is*, never what should be written. A threshold, a retained tail, and a summarizer prompt are all policy | **No** — but §3.3 puts one *legality* change here, which is the correct half |
| **`server`** | `server` owns the store and the single writer. But the auto trigger fires *inside a running turn*, where only `core` is, and it needs the provider list, the projected context and the sink — all of which `server` has already handed to `core::Agent` for the turn's duration | **Caller for the manual path only** (§6.4) |
| **`core`** | `core` already owns the turn loop, the recovery ladder, the eviction sequence (the *other* shadow producer, `crates/core/src/eviction.rs`), the provider rotation, and the one step-boundary seam a periodic check belongs at (`crates/core/src/turn.rs`'s `TurnControls::poll` site). Every input compaction needs is already a field on `Agent` | **Yes** |

> **Ruling: compaction is a `core` module — `crates/core/src/compaction.rs` — with no new crate,
> no new boundary row, and no new external dependency. `EXTERNAL` and `ALLOWED` are untouched by
> this spec in their entirety.** `server` gains one call site (§6.4) and `events` gains one
> legality check plus one projection constructor (§3.3, §4.5); neither is a dependency change.

This is the first subsystem since the crate graph was drawn that adds *nothing* to
`check_boundaries.py`. Stated as a result rather than assumed, because the two most recent
subsystems (`gateway`, `vcs`) each added a row and diffs.md §1.1 spends a table arguing for one.

### 1.2 What this is not

- **Not a tool.** design.md 3.3's six-tool catalog is untouched. The model never calls
  `compact`, and the deferred alternative — codex's `new_context` tool, which lets the model
  self-trigger (`reports/codex.md`) — is refused in §2.5 with a reason.
- **Not async.** CLAUDE.md's no-async-runtime invariant applies unchanged. jcode's *background*
  summarization (`BackgroundStarted`) and claude-code's reactive retry loop are both built on
  spawned tasks this workspace does not have; §4.7 rules where the blocking call runs instead,
  and names what it costs.
- **Not a store change.** No table, no column, no index, no `DB_SCHEMA_VERSION` participation
  (§7). `SessionStore` stays the single writer (server-crate.md §2.3); every append this
  subsystem makes goes through the `EventSink` `core` already holds.
- **Not a sixth surface variant.** §5.1 answers the CLAUDE.md stop condition explicitly.

### 1.3 Module map

```
crates/core/src/compaction.rs     the policy: readiness, the budget, the cut, the two tiers,
                                  the audit, the circuit breaker, the `CompactionHooks` seam
crates/core/src/prompt.rs         (existing) gains SUMMARIZER_PROMPT, the one constant string
                                  a compaction request's system prompt is built from (§4.5)
crates/core/src/config.rs         (existing) gains five constants, each with PROVENANCE (§2.6)
crates/core/src/turn.rs           (existing) one call at the step-boundary seam (§2.6)
crates/core/src/recovery.rs       (existing) `ContextOverflow` climbs to `Compress` (§2.5)
crates/events/src/log.rs          (existing) check 6c widened (§3.3)
crates/events/src/projection.rs   (existing) gains `project_for_summary` (§4.5)
crates/server/src/dispatch.rs     (existing) `dispatch_compact`, the idle manual path (§6.4)
```

---

## 2. The trigger

### 2.1 The corpus

| Harness | What fires it | Measured against |
|---|---|---|
| **codex** | Pre-sampling, mid-turn: `ContextWindowTokenStatus` vs `auto_compact_token_limit`; also `/compact`; the model may self-trigger via a `new_context` tool | Tokens **after** the cached prefix |
| **deepagents** | `trigger=("fraction", 0.85)`, `keep=0.10`; fixed 170 k / keep 6 when no model profile is known | Fraction of the whole window |
| **jcode** | 0.80 warn / 0.95 critical; **and** on a provider context-limit error, up to 5 retries | Fraction of the whole window |
| **openclaw** | Four paths: threshold (`contextTokens > window - reserveTokens`, reserve 16 384), preemptive pre-prompt, post-error overflow recovery, timeout | Window minus a fixed reserve |
| **pi** | `contextTokens > contextWindow - reserveTokens` (16 384), then walk back to `keepRecentTokens` (20 000) | Window minus a fixed reserve |
| **opencode** | Tier 1 on `PRUNE_PROTECT = 40 000` tokens of protected tail exceeded; tier 2 on `usable = limit.input - reserved` (20 k buffer) | Two different budgets, one per tier |
| **claude-code** | Model-tuned threshold; **reactive seed from the actual overflow size**; user-driven "summarize up to here" | Window, then the observed failure |
| **t3code** | Never unprompted — "context window management is observed, not performed" | n/a |

### 2.2 The ruling

> **Ruling (M1, plus one architect addition): three triggers, and no fourth.**
>
> 1. **Preventive, automatic.** At the step boundary, when the tokens **after the frozen
>    `Preamble`** reach `COMPACTION_TRIGGER_PERCENT` of the body budget (§2.4). Codex's scoping,
>    for the reason design.md 2.7 makes it the only compatible reading: the preamble is frozen
>    for the session's life, so counting it toward a "how full is the context" fraction would let
>    a large-but-stable prefix force compaction it can never relieve.
> 2. **Reactive, automatic** *(architect's addition, §0.2)*. On `ErrorClass::ContextOverflow`,
>    the recovery ladder climbs to `Recovery::Compress` — compact, then re-issue the same step —
>    once per step, then `Abort` as today. claude-code's reactive seed and jcode's
>    context-limit-error path; and the rung is already declared in `crates/events/src/error.rs`.
> 3. **Manual.** `turn/compact`, the method that has existed and been refused since the protocol
>    was drawn (`crates/protocol/src/request.rs`, `crates/server/src/dispatch.rs`'s
>    `unreachable!`), reshaped by §6.1 so the *harness* owns the cut by default.
>
> **Refused: a model-facing trigger.** codex's `new_context` tool and its
> `get_context_remaining` companion are both refusals under design.md 3.3 (a seventh tool) and
> under 2.7 (a tool schema is part of the frozen prefix, so adding one to let the model manage
> the prefix is self-defeating). Recorded so the absence is a decision.
>
> **Refused: a timeout trigger** (openclaw's fourth path). A session idle long enough to matter
> has no running turn, so there is nothing to relieve; and the daemon's own idle path already
> exits after 300 s (gateway-crate.md §6.6).

### 2.3 The three facts the preventive trigger needs, and the honesty state when one is missing

The preventive trigger needs three numbers. This workspace has **no tokenizer** and takes none —
`EXTERNAL` has no row for one, and every peer that estimates locally either ships a tokenizer or
guesses. So all three come from somewhere already in the repo, or the trigger honestly does not
fire:

| Fact | Source | Absent when |
|---|---|---|
| The model's **context window** | Configuration: a new optional `context_window` field on a `[models.<name>]` table (provider-wiring.md §3.8), reaching `core` as `SessionConfig::context_window: Option<u32>` | Always, on the zero-config discovery path — a discovered Ollama or hosted model reports no window (provider-wiring.md §3.9) |
| The **preamble's** token cost | The `input` count of the session's **first** `MetricSample::Tokens` (`crates/core/src/step.rs` appends one per request when the provider reports usage) | The session has issued no request yet, or the provider reports no usage at all — `step.rs`'s own comment: "`usage: None` emits NOTHING — a zeroed token count is indistinguishable from a free request" |
| The **current** input size | The `input` count of the session's **newest** `MetricSample::Tokens` | Same |

> **Ruling: readiness is a reported value, never an error, and never a guess.**
> `core::compaction::Readiness` is a closed set — `Ready { body_tokens, body_budget }`,
> `NoContextWindow`, `NoUsageObserved`, `BudgetExhausted` — matched exhaustively with no `_` arm.
> A session whose model has no configured window **never fires the preventive trigger and says
> so**; it does not fall back to an invented default window.

This is `sandbox::confine`'s doctrine at a third site (`Enforcement::Unenforced` is *reported*,
never an `Err`) and diffs.md §3.2's `VcsStatus` at a second. The alternative — a
`DEFAULT_CONTEXT_WINDOW` constant — is refused on the ground that both directions of a wrong
guess are harmful and asymmetric: too small silently destroys context the model still needed; too
large aborts the turn at the wall. deepagents is the corpus precedent *for* a fallback ("fixed
170 k / keep 6 when no model profile"), and it is rejected here because deepagents ships a model
profile table and we do not — a fallback with no table behind it is the whole mechanism.

**The named cost, and it is the largest single cost of this spec: the default configuration gets
no preventive compaction.** `hephaestus` with no `hephaestus.toml` discovers its providers and
knows no windows, so such a session relies entirely on trigger 2 (reactive). That is precisely
why trigger 2 exists (§0.2), and §12 Q1 carries the measurement that would replace it.

### 2.4 The formula

Integer arithmetic in `u64` throughout — no floats anywhere near a threshold, so the decision is
bit-reproducible under the replay runner (design.md 3.10) and CLAUDE.md's determinism rule is not
merely satisfied but obviously satisfied.

```
window          = cfg.context_window                     // Option<u32>; None => NoContextWindow
reserve         = cfg.params.max_output_tokens           // already required by both dialects
preamble_tokens = first  MetricSample::Tokens { input }  // the frozen prefix's measured cost
latest_input    = newest MetricSample::Tokens { input }

body_budget = window - preamble_tokens - reserve         // saturating; 0 => BudgetExhausted
body_tokens = latest_input - preamble_tokens             // saturating

fires  iff  body_tokens * 100 >= body_budget * COMPACTION_TRIGGER_PERCENT
target      = body_budget * COMPACTION_TARGET_PERCENT / 100
deficit     = body_tokens - target                       // saturating; in tokens
```

**Why the fraction is of the *body budget* and not of the window.** This is M1's "scoped
codex-style" read literally, and it has a property a flat fraction does not: a large frozen
preamble shrinks the denominator honestly instead of inflating the numerator. A session with a
40 k-token preamble in a 200 k window has 160 k of body budget minus the output reserve, and
compaction fires when the *body* is 85 % full — not when the preamble plus a nearly-empty body
crosses 85 % of 200 k, which is a threshold the preamble alone could never let the session get
under.

**`reserve = max_output_tokens`, not a constant.** openclaw and pi both hardcode
`reserveTokens = 16384`. This repo already has a real, per-session, configured number for exactly
this — `RequestParams::max_output_tokens`, which `crates/providers/src/config.rs` documents as
sent on both dialects precisely "so the two dialects have identical failure modes at the limit".
Using it means the reserve is *the same number the provider will actually reserve*, which is
strictly better provenance than a peer default, and it adds no constant to `core::config`.

**`preamble_tokens` over-counts, and by exactly how much is stated rather than hidden.** The
session's first request carries the preamble, the tool schemas **and** the first user message, so
this measurement includes that message. The error is one user message's worth of tokens; it makes
`body_tokens` slightly too small (compact later) and `body_budget` slightly too small (compact
sooner), so the two errors partly cancel and neither is unbounded. It is recorded as an
approximation in the constant's own comment and as §12 Q2, not smoothed over. The alternative —
isolating the preamble by shaping a request containing only it and asking the provider to count
it — is a real extra round trip per session, for a correction smaller than the noise between two
providers' tokenizers.

**The web client's own approximation of this formula is a documented over-estimate, never an
under-estimate.** `web/src/ui/App.tsx`'s heat gauge runs `bodyTokens = input + cache_read +
cache_write` (no `preamble_tokens` subtraction) against the raw `bodyBudget = window` (no
`reserve` subtraction) — both omissions push the same way, so the client's gauge goes hot AT OR
BEFORE this formula's real trigger, never after (`App.tsx`'s own comment argues the direction in
full; ctx-window-plan.md §(b)).

### 2.5 The reactive trigger, exactly

`crates/core/src/recovery.rs` today:

```rust
ErrorClass::ContextOverflow => Recovery::Abort,
```

with `CONTEXT_OVERFLOW_ABORT_DETAIL` naming the gap in prose.

> **Ruling: `recovery_for(ErrorClass::ContextOverflow, attempt)` returns `Recovery::Compress` for
> `attempt == 1` and `Recovery::Abort` thereafter.** One compaction attempt per step, then the
> ladder gives up exactly as it does today. `CONTEXT_OVERFLOW_ABORT_DETAIL` is rewritten (it
> currently asserts "no compaction is available in v1") and the constant is kept, because the
> `Abort` arm is still reachable — after one `Compress` that did not free enough, or in a session
> whose readiness is not `Ready`.

**This rung is scope beyond M1 and M2, and is counted as scope.** M1 ruled the preventive
threshold and the manual command; M2 ruled that both tiers ship. Neither ruled a recovery-ladder
rung, so §2.2's trigger 2 is this spec's own addition (§0.2), it carries its own dispatch-path
argument there because §4.7's was written for the preventive site, and the plan's Task 8
completion note names it as an addition rather than as an M1 consequence.

**Why one attempt and not jcode's five.** jcode retries the *provider call* up to five times
around its own compaction; the ladder here already provides the retry cadence
(`MAX_ATTEMPTS_PER_STEP`) and `attempt` is monotonic across a step by
`run_step_with_recovery`'s own contract, so a second `Compress` would be compaction re-running
against a context it just failed to shrink enough. claude-code's own thrash detection
("refill-to-limit 3× running") exists to stop exactly that loop; declining to build the loop is
cheaper than detecting it.

**Why the reactive path needs no window.** The provider told us we were over. `deficit` for a
reactive pass is not computed from a budget at all: the pass compacts to the retained tail
(§3.2), which is the most it can legally reclaim, and re-issues. That is claude-code's "reactive
seed from actual overflow size" without needing to parse a size out of an error message.

### 2.6 Where the check runs, and the constants

The preventive check runs at **one place**: the top of `run_turn`'s step loop, immediately after
the existing `TurnControls::poll` and before `MAX_STEPS_PER_TURN` and `StepStarted`
(`crates/core/src/turn.rs`). That site is already the loop's only seam, already documented as the
place where "an `Interrupt`/`Disconnected` returned here WILL end the turn at this boundary", and
already the point at which the previous step's tool results have all landed — which matters,
because a step with an unanswered call cannot be inside a legal cut (§3.3).

The reactive check runs inside `run_step_with_recovery`, on the `Recovery::Compress` arm.

Five constants, in `crates/core/src/config.rs` under its existing `PROVENANCE:` discipline and
its self-reading `every_constant_has_a_provenance_comment` test:

| Constant | Value | Provenance |
|---|---|---|
| `COMPACTION_TRIGGER_PERCENT` | 85 | deepagents' documented default (`trigger=("fraction", 0.85)`). jcode warns at 80 and criticals at 95; this is the middle of three independent choices, the same reasoning `MAX_ATTEMPTS_PER_STEP` already uses for its own "middle of three" |
| `COMPACTION_TARGET_PERCENT` | 60 | **PROVENANCE: NONE — an invented bound between two peer shapes, flagged as such rather than dressed up.** deepagents keeps 0.10 of the window; opencode/pi/openclaw keep a fixed 20 000-token tail instead. Neither converts to a percentage of a body budget without inventing something. §12 Q3 is the measurement that replaces it |
| `RETAINED_TAIL_STEPS` | 10 | jcode's `RECENT_TURNS_TO_KEEP = 10`, an exact peer default with a name. Expressed in this project's own unit (whole steps, §3.1) because the peers' token-denominated tails need a tokenizer to enforce |
| `PRUNE_PROTECT_STEPS` | 3 | **PROVENANCE: NONE — invented, flagged.** opencode protects the most recent `PRUNE_PROTECT = 40 000` tokens' worth of output from its prune tier; the *shape* is opencode's and the *number* is not, because the token unit is unavailable here. It must be strictly less than `RETAINED_TAIL_STEPS` or the escalation stops being additive (§4.3), and that relation is asserted by a `const` assertion, not by a comment |
| `MAX_COMPACTION_REJECTIONS` | 3 | claude-code's circuit breaker ("after 3 attempts"), applied per session |

---

## 3. The cut

### 3.1 Granularity — whole steps, and it is final for this spec

`SurfaceRange` is whole steps only, with private fields, a hand-written `Deserialize`, and a
`new()` that refuses an inverted range (`crates/events/src/surface_key.rs`). Its module doc states
the intent outright: "*`SurfaceRange`'s whole-step shape is what makes an illegal compaction cut
unrepresentable*".

Four harnesses in the corpus implement a *snapping algorithm* to reach the same guarantee at
runtime: openclaw's `findCutPoint()` never cuts at a `toolResult`; pi cuts only "at a legal
boundary (never at a tool result)"; jcode has a named `safe_compaction_cutoff` that "never orphans
tool_use/tool_result"; dsh "snaps left until tool-call pairing balanced". Four independent teams,
four bug classes patched by four algorithms.

> **Ruling: whole-step granularity is accepted as final for this spec. No experiment gets a finer
> cut, and the type is not widened.**

Widening it would reintroduce, as a runtime obligation, the exact invariant the type currently
discharges for free — and it would do so in the one place the architecture is least willing to
pay for it, since CLAUDE.md's rule is that "*every call an `AssistantMessage` declares gets
exactly one `ToolResult` at its declared slot*… A batch ending otherwise is a **defect**, not a
degraded case".

**The case a finer cut is usually wanted for is already handled by a different, shipped
mechanism.** pi's "split turns" case — one step so large it dominates the context — is an
oversized *tool result*, and `crates/core/src/eviction.rs` has evicted those at
`EVICTION_THRESHOLD_BYTES` since core Task 5. §4.2's pruning tier is that same mechanism applied
retroactively by age instead of by size. So the demand for sub-step cuts is met without moving the
coordinate system.

> **Deferred, with its trigger named: finer cuts land the day a single step's *non-tool* content
> alone exceeds the body budget** — i.e. an `AssistantMessage` bigger than the room left for it.
> That requires `max_output_tokens` to exceed `body_budget`, which is a misconfiguration §2.4's
> `BudgetExhausted` already reports, not a workload. Not paid for pre-emptively.

### 3.2 The retained tail, and what may be cut

Given the newest step `n` in the session's projection:

- **The summarizable head** is steps `first_live ..= n - RETAINED_TAIL_STEPS`, where `first_live`
  is the lowest step not already covered by an existing `Replace` range. A pass over fewer than
  two steps is `NothingToDo` — a `Replace` over a single step buys a summary for one step and
  costs a cache break.
- **The prunable region** is steps `first_live ..= n - PRUNE_PROTECT_STEPS`, which deliberately
  *overlaps and extends past* the summarizable head (§4.3).
- **Nothing may be cut that contains an unanswered call** (§3.3). In practice the boundary-poll
  site guarantees this for the head, since the previous step's results have all landed; the check
  exists for the manual path and for the reactive path mid-recovery.

**Nested compaction is legal and is how a second pass reclaims more.** `EventLog::append` rejects
a `Replace` whose range is already fully covered (`RangeAlreadyShadowed`,
`crates/events/src/log.rs`), so a second summary must genuinely widen — the type system enforces
that escalation reclaims *more*, never re-shadows the same steps for free. That path is already
proven end to end at the log layer by `nested_compaction_shadows_the_earlier_summary`
(`crates/events/tests/worked_examples.rs`).

### 3.3 server-crate.md §4.2a — the ruling

The blocker, verbatim from server-crate.md §4.2a: `AppendError::ReplaceAcrossOpenCall` guards
calls in `open_calls` — dispatched ones. The index is populated only by
`JournalEvent::ToolCallDispatched` / `ToolCallSkipped` (`crates/events/src/log.rs`,
`validate_journal`'s `Effect::OpenCall`), so a call an `AssistantMessage` **declared** but that
was never dispatched is not in the set, and `Replace` may legally shadow its step. Recovery's
synthetic `ToolResult` then hits `AppendIntoShadowedRange` forever — "data loss dressed as
caution", the failure §4.1 exists to prevent, reappearing in a sub-case. §4.2a states the
precondition in so many words: "**This must be fixed before `Capability::Compaction` moves to
`served`.**"

The two candidate fixes (dossier Q5): extend the guard, or refuse/shrink any range containing an
undispatched call's step.

> **Ruling: extend the guard. `EventLog` gains a `declared_calls: BTreeMap<ToolCallId, StepId>`
> index, populated from `AssistantMessage::calls` at append time and drained when a call is
> answered; check 6c consults `open_calls ∪ declared_calls`. The reported error stays
> `AppendError::ReplaceAcrossOpenCall { range, call }` — its doc comment widens from
> "dispatched-but-unanswered" to "declared-or-dispatched but unanswered". No new `AppendError`
> variant.**

Four reasons, in order of weight:

1. **Range-shrinking is not the cheaper option where it actually has to live.** The shrink would
   have to be computed by the *caller* choosing the cut, which is `core` — and `core` holds no
   `EventLog`. It reaches the log only through `EventSink::context()`, and a `ModelContext`
   exposes surviving nodes, not unanswered calls. So the "cheap" fix needs a **new seam on
   `EventSink`** (a `unanswered_calls()` query, `core`'s only read channel growing a second
   method) to deliver information `EventLog::validate_surface` already has in a local field.
   Extending the check is strictly less API.
2. **The guarantee has to be at the append, not at the policy.** events-crate.md's whole doctrine
   is that illegal states are unrepresentable or rejected at `append`, not avoided by discipline
   — and design.md 1.7 promises *swappable* compaction experiments. A caller-side shrink protects
   exactly the caller that implements it; every future policy would have to re-derive it.
3. **It costs no vocabulary.** `AppendError` derives `Serialize`/`TS` and rides the wire, so a new
   variant would be a `SCHEMA_VERSION` bump on its own. Reusing the variant and widening its
   doc keeps §0.1's zero-bump prediction intact.
4. **It is what the spec that raised the bug already named as the intended resolution**, and a
   spec that quietly takes the alternative to its predecessor's stated intent has re-decided
   something without saying so (CLAUDE.md).

**Does the widened check invalidate any existing log?** A log written before this change could
contain a `Replace` the new check rejects, and `SessionStore` re-runs every check against every
persisted row on load with no trusted fast path (CLAUDE.md) — so such a log would become
unloadable, which is normally a `SCHEMA_VERSION` matter. It cannot happen in practice and the
reason is checkable: **nothing in this workspace has ever appended a `ShadowOp::Replace`.**
`core::eviction` appends only `Supersede`; `Capability::Compaction` has never been served, so
`turn/compact` has never run; `crates/server/src/dispatch.rs`'s `Request::Compact` arm is an
`unreachable!`. The one residual route is a client hand-authoring a `Replace` through the served
`log/append` method — a log that was already sitting in §4.2a's danger zone, pre-1.0, with no
compatibility promises. §7 records this as the single named risk of predicting no bump, and the
plan proves the premise by grep rather than asserting it.

`core` still narrows its *chosen* range to avoid a guaranteed `AppendError` — but that is a policy
convenience over a guarantee, not the guarantee itself, and the distinction is why both halves
exist.

### 3.4 Determinism

Every collection the cut walks is ordered: `BTreeMap` for `open_calls`/`declared_calls`
(`crates/events/src/log.rs` already iterates `open_calls` in `BTreeMap` order specifically "so the
reported call is deterministic"), `Vec` in projection order for the nodes. No `HashMap`/`HashSet`
anywhere in `compaction.rs`. The threshold is integer arithmetic (§2.4). The consequence worth
stating: **the same log, replayed under the replay runner (design.md 3.10) with the same config,
chooses the same cut** — which is what makes a compaction policy an experiment rather than an
anecdote.

---

## 4. The two tiers

### 4.1 The corpus, read carefully

design.md 3.2 names opencode for the two-tier order. What opencode's two tiers actually *are*
turns out to be the whole design:

| Harness | Tier 1 (cheap, no model call) | Tier 2 (expensive) |
|---|---|---|
| **opencode** | `compaction.prune` — "erases old **tool-result output** in place once `PRUNE_PROTECT = 40 000` tokens' worth is exceeded" | A hidden agent summarizes a selected **head range**, records a `CompactionPart` + `tail_start_id` |
| **dsh** | "tool-result pruner runs first (head 4096 / tail 1024 chars)" | Shadow-summary event with `surfaceOp: replace` over a range |
| **hermes** | — | Summary of middle turns via a cheap aux model, protecting head + a budgeted tail |
| **deepagents** | — | LangChain summarization middleware; evicted messages appended to a file |

**Both corpus sources for the cheap tier prune *tool-result bodies in place*, not whole turns.**
That is not an incidental detail; it is what makes "cheap first, expensive second" coherent at
all, and it is the thing a careless reading of design.md 3.2 gets backwards.

### 4.2 The ruling

> **Ruling (M2, made coherent): the two tiers act on *different targets*, and each maps onto a
> `ShadowOp` that already exists.**
>
> **Tier 1 — `CompactionStrategy::Prune`: retroactive tool-output eviction.** For each
> `Lane::Results` node in the prunable region (§3.2), oldest first, append
> `Shadow { op: Supersede { target }, replacement: ToolResult { preview }, cause: Pruning { nodes_pruned } }`.
> No model call, no network, no cost. This is `crates/core/src/eviction.rs`'s step 7 applied by
> *age* instead of by *size*, reusing `PREVIEW_BUDGET` and the same preview builder.
>
> **Tier 2 — `CompactionStrategy::Summarize`: head-range summarization.** Append one
> `Shadow { op: Replace { range }, replacement: User { summary }, cause: Summary { model, tokens_before, tokens_after } }`
> over the summarizable head. One provider call (§4.5), audited before it is accepted (§4.6).

**Why this reading and not "prune = drop old steps".** If both tiers replaced the same head range,
the escalation would be **backwards**: a `Replace` with a terse `<pruned N steps>` placeholder
reclaims strictly *more* than a `Replace` with a summary, so "prune first, summarize if still
over" would be doing the aggressive thing first and the gentle thing second — a summary could
never recover ground a prune had already taken. Under the ruling above the order is not merely
coherent, it is the **only legal one at the log layer**, which is the strongest evidence available
that the vocabulary was drawn for it:

> `EventLog::check_not_shadowed` is called for `Shadow::Supersede` (on its `target`) and
> **deliberately not** for `Shadow::Replace` — its own doc says "*`Replace` never calls this — a
> widening `Replace` legitimately lands inside an earlier range (nested compaction)*"
> (`crates/events/src/log.rs`). So a `Supersede` whose target already sits inside a `Replace`
> range is rejected with `AppendIntoShadowedRange`, while a `Replace` over already-superseded
> nodes is fine. **Prune-then-summarize appends; summarize-then-prune does not.**

**What this costs in vocabulary: two doc comments, and nothing else.**
`ShadowCause::Pruning { nodes_pruned }` reads "Old steps were pruned to reclaim context space";
`CompactionStrategy::Prune` reads "Old steps were dropped outright". Both become "old tool
outputs", and `nodes_pruned` — a *node* count, which fits per-node supersedes better than it ever
fitted a step range — keeps its meaning exactly. A doc comment is not an event-vocabulary change,
so `SCHEMA_VERSION` does not move for it (§7); the plan states that explicitly because
over-bumping is the likelier mistake.

**`nodes_pruned` carries the batch's total on every shadow in the batch**, not `1` on each. That
is a shape this codebase already uses and already argued: `VoidReason::TruncatedBatch` is "*named
for the batch, not this call's arguments: every call in the message is voided… A variant called
`TruncatedArguments` would state something false about them*" (`crates/events/src/surface.rs`).

**The named cost of tier 1: the pruned body is no longer reachable by the model.** It is still in
the log — durable, exact, addressable by `Seq` — and the preview names that `Seq` so a human
client can fetch it with `log/eventsBySeq`. The model cannot. hermes solves this with an FTS5
`session_search_tool` that "lets the model re-query old content at zero LLM cost"; that is a
seventh tool (design.md 3.3) and belongs to a different spec. §12 Q6.

**A node already superseded is skipped, not re-superseded.** `AppendError::AlreadySuperseded`
(`crates/events/src/log.rs`) rejects the second attempt, and a result evicted for size is already
at preview length — pruning it again reclaims nothing. Tested per §10.

### 4.3 Why the escalation is additive

Tier 1's prunable region extends to `n - PRUNE_PROTECT_STEPS`; tier 2's summarizable head stops at
`n - RETAINED_TAIL_STEPS`. Because `PRUNE_PROTECT_STEPS < RETAINED_TAIL_STEPS` (a `const`
assertion, §2.6), tier 1 reclaims bytes **inside the tail tier 2 keeps verbatim** — so the two
passes do not merely overlap:

- If tier 1 alone reaches the deficit, tier 2 never runs and nothing is wasted.
- If tier 1 does not, tier 2's `Replace` subsumes tier 1's work *in the head* — that work was
  free — while tier 1's work *in the retained tail* survives and adds to the total.

This is opencode's own arrangement (a protected recent window for the prune tier, a `tail_start_id`
for the summary tier), expressed in whole steps because that is the unit this coordinate system
has.

### 4.4 Re-measuring between the tiers, without a second model call

M2's escalation says "re-measure after pruning". The provider is the only authority on tokens and
asking it again costs a round trip, which would make the *cheap* tier expensive. The way out is
that we do not need a token count — we need to know whether the bytes reclaimed cover the deficit.

> **Ruling: the pass calibrates a bytes-per-token ratio from the session's own most recent
> measurement, and re-measures in bytes.**
>
> ```
> context_bytes    = total byte length of the current projection's node content + system prompt
> bytes_per_token  = max(1, context_bytes / latest_input)      // integer, floored at 1
> deficit_bytes    = deficit_tokens * bytes_per_token
> ```
>
> Tier 1 accumulates `reclaimed_bytes = Σ (full body bytes − preview bytes)` and stops at
> `reclaimed_bytes >= deficit_bytes` or at the protected boundary. Tier 2 runs iff tier 1 stopped
> short.

This is **measured, per session, per model, over this session's own content** — not an invented
"4 characters per token". Its provenance line is `MEASURED LOCALLY (per pass)`, and it needs no
`config.rs` constant at all, which is why it is preferred to every alternative that would.

Its error is named: `latest_input` describes the projection as of the last *request*, while
`context_bytes` is measured *now*, so the ratio drifts by one step's worth of content. Both
quantities include the preamble, so they are commensurable, and the ratio is what is used — never
either absolute. §12 Q3 is the measurement that would tell us whether the drift matters.

### 4.5 The summarization request

Three things make this harder here than in any corpus harness, and each is a rule this repo
already enforces:

1. **`ModelContext` has no public constructor and no `Deserialize`.** `project()` is the only way
   to obtain one — "that is how 'model-visible ⟺ logged' crosses the crate boundary" (CLAUDE.md).
   So a summarization request cannot be assembled from a hand-built context.
2. **`Provider::shape(&ModelContext, &RequestParams, &dyn BlobSource)`** takes the context as its
   *only* context input, deliberately: "*that is how the closed-surface invariant crosses this
   crate boundary by type*" (`crates/providers/src/provider.rs`). There is no `extra_instruction`
   parameter and adding one would be a `providers` API change for a `core` policy.
3. **The tool schemas ride the `Preamble`,** so a projected context always advertises the session's
   tools — while pi's hardened summarizer explicitly exposes **no** tools.

> **Ruling: the summarization request is a *narrowed projection* of the session's own log,
> obtained through a second — and only other — `ModelContext` constructor:
> `events::project_for_summary(&log, range, prompt: SystemPrompt) -> ModelContext`.** It returns
> the nodes inside `range` (post-shadow, i.e. what the model would actually have seen), **no
> tools**, and `prompt` as the system prompt in place of the session's.

- **It is still a real projection of a real log.** Every message in it is an event that was
  logged; the constructor cannot be handed content that is not. The invariant CLAUDE.md's rule
  protects — "no other crate can fabricate a context that isn't a real projection of a log" —
  holds, and `ModelContext` gains no public constructor in the sense that matters.
- **The one thing in it that is not from the log is `prompt`,** and it is a `const` in
  `crates/core/src/prompt.rs` beside the session prompt the same module already owns: harness-
  authored, reviewable in source, never model-authored and never caller-supplied. This is the
  honest edge of the invariant and it is stated rather than glossed. Its output is logged verbatim
  as the `Shadow`'s replacement, so the *audit trail* is complete in the log even though the
  request is not.
- **`tools: vec![]` achieves pi's hardening structurally**, not by inspection: a model with no
  tool schemas has nothing to call. §4.6's tool-call check remains as belt and braces, because
  a model can still emit a tool-use block a dialect normalizes.
**`core` holds no log, so the seam grows by exactly one method — and by the narrowest one that
works.**

> **Ruling: `EventSink` gains `fn summary_context(&self, range: SurfaceRange, prompt: SystemPrompt)
> -> Result<ModelContext, SinkError>`, in the exact shape of the `context()` method beside it.
> `server` implements it over `SessionStore` by calling `project_for_summary`. `EventSink` does
> **not** gain a raw-event read.**

This matters beyond compaction, and todo.md §5.4 asks for it by name: "*This spec's request: do
not widen `EventSink` for todo. If the hook needs it, it needs it for compaction's own reasons and
should be argued there.*" Argued here, and honoured: the method returns a **`ModelContext`**, so
`core` still cannot read a `JournalEvent` through the sink and the "model-visible ⟺ logged"
crossing is exactly as narrow as it was. A `raw_events()` accessor would have been the easy
version and would have handed `core` the whole journal to answer one question.

- **The prompt is a fixed schema, copied from openclaw:** *Goal / Constraints / Progress /
  Decisions / NextSteps / CriticalContext*, plus openclaw's identifier-preservation instruction
  (UUIDs, hashes, IPs and paths reproduced verbatim rather than paraphrased) — the corpus's most
  developed summary prompt, and the one whose failure mode (a summary that renames the file the
  agent was editing) is the one that actually bites.
- **Iterative summaries.** When the range already contains an earlier summary node (nested
  compaction, §3.2), it is inside `range` and therefore already in the narrowed projection —
  which gives pi's and opencode's "feed the previous summary forward" behaviour for free, with no
  chaining state to carry.
- **`RequestParams` is reused verbatim** — same model, same `max_output_tokens`, same sampling.
  Zero new constants; §4.6's size check is what bounds the summary, not a separate budget.

**Cache lineage: the summarization request is outside it, and must stay outside it.** Its system
prompt and tool set differ from the session's, so `PrefixWitness`'s `system_digest` and
`tools_digest` differ and it will not hit the session's cached prefix.

> **Ruling: the summarization request never updates `Agent::witness`, and emits
> `MetricSample::Tokens` but **not** `MetricSample::CachePrefix`.** Updating the witness would
> make the *next real* request attribute a spurious `SystemPromptChanged` break, corrupting
> design.md 2.7's instrumentation with harness-caused noise; emitting a `CachePrefix` sample for a
> request that is not in the lineage would put a `FirstRequest` break in the session's cache
> record every time compaction ran. The token sample **is** emitted, because compaction spends
> real money and jcode's cost-transparency instinct (design.md 3.4's provenance) says the user
> gets to see it.

### 4.6 Audit before accept

`JournalEvent::CompactionRejected { reason: String }` has existed since the vocabulary was drawn
and nothing produces it. openclaw's `safeguard` mode is the corpus precedent: "*audits the summary
and aborts rather than persisting a bad one*".

Corpus options: (a) a second LLM pass grades the summary (openclaw); (b) structural checks only,
pi's hardened summary request rejecting truncated or tool-calling responses; (c) no audit.

> **Ruling: (b), structural and deterministic. Four checks, no second model call.**
>
> 1. **Terminality.** `stop_reason == StopReason::EndTurn`. A `MaxTokens` stop means the summary
>    is truncated mid-sentence, which is a summary that lies about the history it replaces —
>    pi's own rejection rule.
>
>    *Corrected 2026-09-02 (compaction-plan.md Task 7/Task 15): this clause was written
>    `StopReason::Completed`, which is not a variant of `providers::StopReason` — `Completed` is a
>    `TurnEndReason`, one layer up (core-crate.md §4). The variant meaning "the model stopped
>    normally" is **`EndTurn`**, and that is what `audit_terminality` matches
>    (`crates/core/src/compaction.rs`). The check the sentence describes is unchanged; only the
>    name was wrong, and it was wrong in a direction that would have compiled as nothing at all.*
> 2. **No tool calls.** `calls.is_empty()`. Structurally near-impossible given §4.5's empty tool
>    set; kept because "near" is not "is", and a normalizer can surface a tool block a dialect
>    emitted anyway.
> 3. **Non-empty.** At least one non-whitespace text block. An empty summary replacing a range is
>    a silent deletion wearing a compaction's name.
> 4. **Net reclamation.** The summary's byte length is strictly less than the byte length of the
>    content it replaces. A "summary" larger than its source makes the compaction a net loss *and*
>    breaks the cache for nothing.
>
> Any failure appends `CompactionRejected { reason }` and **no `Shadow`**. History is untouched,
> which is `Shadow`'s whole point: a failed compaction experiment is free (design.md 3.2's own
> provenance note).

**Why not a second LLM pass.** It doubles the blocking provider calls on the dispatch thread
inside gui.md §3.6's one-turn-at-a-time window (§4.7), and it grades with the same class of model
whose output is in question. openclaw can afford it because it summarizes off the critical path;
we cannot, and saying so is better than shipping a grader that is really a coin flip with a
latency bill.

**What the turn does next after a rejection** (the dossier's open half of Q4):

> **Ruling: tier 1's result stands, tier 2 is skipped for this pass, and the turn proceeds
> uncompacted.** No retry, no error to the user mid-turn, no abort. On the reactive path (§2.5)
> the step is re-issued anyway and will fail again at `ContextOverflow` with `attempt == 2`,
> which the ladder answers with `Abort` and its (rewritten) detail string — so a rejected summary
> degrades into today's behaviour rather than into a loop.

**The circuit breaker.** After `MAX_COMPACTION_REJECTIONS` rejections in one session, tier 2 is
disabled for that session and the final `CompactionRejected`'s `reason` says so. claude-code's
own breaker, at claude-code's own number. Tier 1 keeps running: it cannot be rejected, having
nothing to audit.

### 4.7 Where the blocking call runs

This is the hard-constraint question, and it has already been answered by a shipped path.

`server::dispatch::Server::handle` is documented as "a pure `(state, frame) -> Vec<frames>`
function: no IO, no threads" (CLAUDE.md), with one narrow exception recorded 2026-08-30 —
`models/list`'s `RediscoveringNoProviders` re-discovery probe. But `handle_submit_turn`
(`crates/server/src/dispatch.rs`) runs an entire `core::Agent::run_turn` inside `handle`, making
**many** provider calls, on the dispatch thread, and diffs.md's Global Constraint 7 already ruled
what "pure" means here: "*'Pure' in server-crate.md's sense means no threads and no sockets, not
no syscalls.*"

> **Ruling: every compaction provider call is blocking, on the dispatch thread, at one of two
> sites — and neither is a new kind of IO for this crate.**
>
> **(a) Automatic (preventive and reactive):** inside `core`, in `run_turn`'s step loop, using the
> `Provider` the turn already holds. This is *the same call the very next line of the same loop is
> about to make*; it is not a new IO site at all, only an extra one.
>
> **(b) Manual (`turn/compact` while idle):** inside `server::dispatch::dispatch_compact`, which
> builds ingredients exactly as `dispatch_submit_turn` already does
> (`self.ingredients.build(...)`) and calls one `core::compaction` entry point. The standing is
> narrower than `handle_submit_turn`'s — at most one provider call, no tool execution, no
> approval gate — and no wider than `dispatch_turn_diff`'s, which spawns `git` from the same
> thread (diffs-plan.md Global Constraint 7).
>
> **No thread is spawned, no channel is added, `SessionStore` stays the single writer, and
> `Server` stays `!Send`-free in the way `transport::dispatch_loop` needs.**

`RediscoveringNoProviders` is cited as the *narrowest* prior exception rather than the governing
one: it is the precedent for a nominally read-only method doing IO, and `turn/compact` is not
read-only. The governing precedent is `turn/submit`.

**What it costs, named rather than glossed.** A summarization call is one full model round trip
that the user waits for, mid-turn, on the only dispatch thread the server has — so **every other
connection's frames wait too** (gui.md §3.6). jcode's answer is background summarization and
claude-code's is a reactive retry loop; both need a runtime this workspace does not have
(CLAUDE.md, no-async). The mitigations are structural, not clever: tier 1 runs first and often
suffices without any call at all (§4.3); the trigger is preventive, so it fires at a step boundary
rather than under a user-visible stall; and §9.1 makes the wait *honest* rather than hidden, which
is t3code's ruling that "`message.status === "compacting"` is reported as UI state `waiting`" —
"no lying spinner". §12 Q4 records the deferred alternative (`std::thread::scope`, the mechanism
`core` already uses for tool overlap, design.md 2.3) and the trigger that would make it worth its
complexity.

---

## 5. The events — what already exists, and what does not change

### 5.1 The hard-constraint check: is any of this a sixth surface variant?

CLAUDE.md makes this a stop condition: "*Do not add a sixth surface variant; if a change seems to
need one, stop and report.*"

> **It is not, and it never comes close.** The summary rides `SurfaceEvent::Shadow` with
> `ShadowReplacement::User { content }` — the shape `EventLog` *requires* for a `Replace`, by an
> append check whose own comment explains why: "*Check 6a: `Replace` requires a `User`
> replacement. A compaction summary is prose; a `ToolResult` replacement here would place a
> tool-result node at the range head with no preceding tool call — a pairing violation*"
> (`crates/events/src/log.rs`). `SurfaceEvent::VARIANTS` stays **5** and `surface_set_is_closed`
> does not move; both are re-asserted in the plan's closure task.

The pruning tier is the mirror image and is equally constrained: `Supersede` on a `Lane::Results`
key *requires* `ShadowReplacement::ToolResult`, enforced by `AppendError::ReplacementRoleMismatch`.
The vocabulary leaves compaction exactly one shape per tier and no others.

### 5.2 The three journal events, and one invariant that replaces a field

| Event | When | Carries |
|---|---|---|
| `CompactionStarted { range, strategy }` | once per **tier**, before its first `Shadow` | For tier 1, `range` is the prunable region — "the steps whose tool outputs I pruned", which a `SurfaceRange` expresses exactly. For tier 2, the summarized head |
| `CompactionCompleted { shadow: Seq }` | once per tier, after its last `Shadow` | The `Seq` of the **final** `Shadow` the tier produced |
| `CompactionRejected { reason }` | in place of `Completed`, on an audit failure or the circuit breaker | The failing check, named |

`CompactionCompleted.shadow` is singular while tier 1 produces one `Shadow` per pruned node. Rather
than widening the field (a `SCHEMA_VERSION` bump for a bookkeeping nicety), the field keeps its
meaning — the shadow that *completes* the pass — and the set is recovered by an invariant:

> **Invariant: every `Shadow` whose `Seq` lies strictly between a `CompactionStarted` and its
> matching `CompactionCompleted` belongs to that compaction pass.** It holds because a pass runs
> inside one `core` call with the sink to itself, and it is pinned by a test rather than asserted
> by a sentence.

**How the three events are actually appended, decided at implementation and recorded here
(2026-09-02, compaction-plan.md Task 6).** The spec above left the transaction shape open; it is
now fixed, and the split is not arbitrary:

- **`CompactionStarted` and every `Shadow` of the pass go out in ONE `append_batch`.** That
  method is all-or-nothing on `SinkError::Invariant` (core-crate.md §3.1), which is what makes a
  *partially applied* prune impossible — a log carrying `CompactionStarted` plus three of five
  shadows would satisfy the invariant above while describing something that never happened. It is
  also where §4.2's prune-before-summarize ordering is *proved* rather than asserted: if the
  captured context predates a `Replace` on an overlapping range, the first affected supersede
  hits `AppendError::AppendIntoShadowedRange` and the **whole batch is rejected**, including
  every candidate that came before it.
- **`CompactionCompleted` is necessarily a separate, final `append` after the batch succeeds.**
  Its payload *is* the last minted `Seq`, which nothing knows until `append_batch` returns —
  and `EventSink` exposes no `next_seq()` a caller could use to precompute one. Adding such a
  method to satisfy a bookkeeping preference would have been a second seam widening in a spec
  that pre-registered exactly one (`summary_context`, §4.5), so the second append is the cheaper
  honesty. It is safe because a bare `JournalEvent` carries no log invariant of its own
  (`EventLog::validate_journal`), so this append can fail only on `SinkError::Storage` — the
  terminal, reload-to-converge failure that already aborts the turn everywhere else.

The consequence for a reader of a log: a `CompactionStarted` with shadows and **no**
`CompactionCompleted` means the process died between the two appends, which is the same residue
shape crash recovery already handles — not a partially applied compaction, which the batch makes
unrepresentable.

### 5.3 Cache-break instrumentation — already correct, and this is the proof

design.md 2.7 requires that "*cache breaks are instrumented with a reason*", and
`CacheBreakReason::HistoryRewritten` is documented as "*A `Shadow` rewrote history behind the
cache point — compaction's real cost*" (`crates/events/src/metrics.rs`).

**No attribution code is written by this spec.**
`providers::cache::attribute_cache_break`'s row 7 is a prefix-extension check —
"`!current.message_digests.starts_with(&previous.message_digests)`" — and its own doc already
spells out this exact case: "*A compaction that rewrites message k fails at index k*"
(`crates/providers/src/cache.rs`). The first request after a compaction therefore reports
`HistoryRewritten` by construction. §0.1's measurement (2) asserts it as a test, which makes this
subsystem the first thing to *exercise* an instrumentation path that has been correct and unused
since it was written.

Two consequences worth stating because an implementation could get them wrong:

- **`ModelContext::replace_generation()` is deliberately not a component of the witness**, and
  must not become one. Its own doc in `cache.rs` says why: it counts every `Shadow` in the log
  regardless of whether that shadow reached the wire, "*so using it here would fire
  `HistoryRewritten` for rewrites the cache never noticed*". Tier 1's supersedes advance it.
- **One pass costs one cache break, not two.** Tier 1's supersedes and tier 2's replace both land
  before the next request, so the next request's digests diverge once. §8.1's re-injection lands
  in the same window and is therefore free — which is the reason the hook fires where it does.

---

## 6. The wire

### 6.1 The method — reshaped, not added

`Request::Compact { session, range: SurfaceRange, strategy: CompactionStrategy }` already exists
(`crates/protocol/src/request.rs`), is already in `Request::METHODS` as `"turn/compact"`, and
already maps to `Some(Capability::Compaction)` in `Request::capability()`. **`Request::METHODS`
does not grow.**

Its current shape is wrong for M2, and in two ways that are worth separating:

- A required `range` asks the *client* to choose a compaction cut. No harness in the corpus does
  that; the cut is a policy (a retained tail, a legality snap, a deficit) and policies live in the
  harness. A client that had to compute one would need the retained-tail constant, the open-call
  set, and the shadow ranges — i.e. `core::compaction`, in TypeScript.
- A required `strategy` contradicts M2 outright: an escalation decides its own tier by
  re-measuring, so a caller-supplied `Prune`-or-`Summarize` is a caller overriding the ruling.

> **Ruling: both fields become optional; `None` means "the harness decides".**
>
> ```rust
> Request::Compact {
>     session: SessionId,
>     /// The steps to compact. `None` — the ordinary case, and what a `/compact` command sends —
>     /// means the harness chooses the cut (spec §3.2). An explicit range is honoured, and is
>     /// what makes this method a research affordance for the replay runner rather than a
>     /// second copy of the policy.
>     range: Option<SurfaceRange>,
>     /// `None` runs the escalation (spec §4.3). An explicit strategy runs exactly that tier and
>     /// does not escalate — which is how an experiment isolates one tier's contribution.
>     strategy: Option<CompactionStrategy>,
> }
> ```

The explicit forms are kept rather than removed because design.md 3.10's replay runner is the
whole measurement apparatus for design.md 3.2's hypothesis, and "re-run this logged session with
pruning only" is the comparison the experiments README's stub is written to answer.

### 6.2 The response — an honesty set, and therefore no new error

> **Ruling: one new `Response` variant, and *zero* new `ErrorData` variants. Rejection, nothing-to-do
> and unavailability are reported values, never errors.**

```rust
Response::Compacted {
    session: SessionId,
    outcome: CompactionOutcome,
}

/// What a compaction pass did. A closed set, matched exhaustively with no `_` arm. Every
/// non-`Compacted` member is an honest answer to a well-formed request, not a failure —
/// `sandbox::confine`'s doctrine (`Enforcement::Unenforced` is reported, never an `Err`) and
/// `VcsStatus`'s shape (diffs.md §3.2) at a third site.
pub enum CompactionOutcome {
    /// A pass ran and appended shadows.
    Compacted {
        strategy: CompactionStrategy,
        range: SurfaceRange,
        /// Every `Shadow` the pass appended, in append order (spec §5.2's invariant, made
        /// explicit on the wire so a client need not derive it).
        shadows: Vec<Seq>,
        /// `Some` only for `Summarize`; the two counts `ShadowCause::Summary` also carries.
        tokens_before: Option<u64>,
        tokens_after: Option<u64>,
    },
    /// Nothing was eligible: fewer than two steps outside the retained tail, or every candidate
    /// already shadowed.
    NothingToDo,
    /// The summary was produced and refused (spec §4.6), or the session's circuit breaker is
    /// open. History is intact; `reason` is the failing check.
    Rejected { reason: String },
    /// The preventive measurement is unavailable in this session (spec §2.3). Carries WHICH, so
    /// a client renders the reason rather than a dead button.
    Unavailable { reason: CompactionUnavailable },  // NoContextWindow | NoUsageObserved
                                                    // | BudgetExhausted | NoProvider
    /// An explicit `range` names steps this log cannot legally compact (spec §3.3). The params
    /// decoded perfectly, so this is an outcome and not `-32602`.
    RangeIllegal { detail: String },
}
```

`Response::VARIANTS` current+1. `ErrorData::VARIANTS` **unchanged** — the only failures that reach
the error channel are the pre-existing store failures (`store_error`), exactly as every other
session-scoped method.

**No notification.** `Notification::METHODS` is **unchanged** — a delta of zero over whatever its
length is when this lands, not a claim about a number (protocol-amendments-gui.md §6.2's
"relative, not absolute" rule; it is 3 today and would be 3 under the endorsed order, which is a
*derived* value and not the assertion). The live half is carried by
`stream/event`: `CompactionStarted`/`Completed`/`Rejected` are ordinary `JournalEvent`s and the
`Shadow` is an ordinary `SurfaceEvent`, so they fan out through machinery that exists and
rehydrate through `log/events` for free. This is diffs.md §5.1's argument, reused, and it is
stronger here because a compaction that happened *automatically* has no request to correlate a
notification with in the first place.

### 6.3 The capability

> **Ruling: `Capability::Compaction` moves to `served` in BOTH construction splits,
> unconditionally** — joining `Models`, `Blobs` and `Diffs` as the fourth such capability
> (`crates/protocol/src/rpc.rs`).

server-crate.md §6.4.6's rule is that what a `Server` serves is decided by how it was constructed,
and the axis is the control inbox. `turn/compact` needs no inbox: it reads a log, decides a cut,
maybe makes one provider call, and appends. A bare `Server::new` answers it as honestly as a
`Server::with_controls` can. §4.2a — the *actual* blocker, and the one both spec and comment name
— is cleared by §3.3 before the flip, which is the precondition being honoured rather than
declared satisfied.

**One shipped test goes vacuous, and it is named here rather than discovered in the task.**
`Capabilities::v1_with_controls().not_yet_served` is `vec![Capability::Compaction]` — a
one-element list. Serving it empties the list, so
`every_seam_answers_not_yet_served`'s table-driven walk over that split iterates nothing. The plan
keeps the test honest by asserting the *emptiness* deliberately for that split and keeping the
walk meaningful against `v1_without_loop` (whose list keeps `Steering` and `Approvals`). This is a
milestone worth naming: **the controls-bearing build becomes the first in this project's history
that serves every capability the protocol defines.**

*Amended 2026-09-04 (server-collapse-plan.md Task 2): the premise above — a `v1_without_loop`
build for the walk to stay meaningful against — expires. Every `Server` now advertises
`v1_with_controls`, so `every_seam_answers_not_yet_served` was rewritten to hand-build a
capability set via `Server::set_capabilities` instead of walking a real constructor's split;
see server-crate.md §6.4.6's own amendment for the replacement text.*

### 6.4 Idle versus mid-turn, and why `turn/compact` is not a control frame

`turn/compact` is not one of the three control methods (`approval/respond`, `turn/steer`,
`turn/interrupt`), so a `Compact` frame arriving mid-turn is **deferred** by `ControlInbox` and
served in arrival order after the turn ends (server-crate.md §6.4.4).

> **Ruling: it stays deferred. `turn/compact` does not become a fourth control frame.**

The three control frames bypass deferral because a turn *blocks* on them — an approval the client
cannot answer is a deadlock (server-crate.md §6.4.4's own rejected-alternatives table). Nothing in
a turn waits for a compaction. And the need a mid-turn manual compact would serve — "this turn is
about to blow the window" — is exactly what triggers 1 and 2 handle automatically, from inside the
loop, where the decision has the measurements. Adding a fourth control method would re-open the
classification argument for a case the automatic path already covers.

Consequence, stated because a client will hit it: a `/compact` typed during a long turn takes
effect when the turn ends. §9.1 renders that honestly rather than appearing to hang.

---

## 7. Version accounting

Following protocol-amendments-gui.md §6's table shape and its **relative, not absolute** rule —
"one bump per commit that changes the vocabulary, never batched ahead".

| Constant | Today | After | Cost of the bump |
|---|---|---|---|
| `events::SCHEMA_VERSION` | current | **current — unchanged** | Nothing in the event vocabulary changes: no variant, no field, no rename. Two doc comments change (§4.2) and doc comments are not vocabulary. **This is the prediction most likely to be falsified and the one whose falsification is cheapest to detect** — the drift test and the census constants both fire the moment it is wrong |
| `protocol::PROTOCOL_VERSION` | current | **current+1** | One commit, one bump: `Request::Compact`'s two fields become `Option`, `Response::Compacted` + `CompactionOutcome` + `CompactionUnavailable` arrive, and `Capability::Compaction` moves into `served`. All of it is one wire change landing in one task (plan Task 9), so plan Global Constraint 15's per-commit rule fires exactly once — unlike diffs, which predicted and paid two because its event half and its method half were separable. Nothing here is separable: the response and the capability flip are meaningless apart |
| `server::DB_SCHEMA_VERSION` | current | **current — unchanged** | No table, no column, no index. §6.4's handler reads the log the store already loads |

**The named risk on the `SCHEMA_VERSION` prediction** (§3.3): a log hand-authored through the
served `log/append` method could contain a `ShadowOp::Replace` that the widened check 6c now
rejects on load. No production path has ever appended one — `core::eviction` appends only
`Supersede`, and `turn/compact` has never been served — so the population is "sessions a developer
built by hand while the method was refused". Pre-1.0, with no migrations and no compatibility
promises, that is an accepted and named cost rather than a reason to invalidate every local
session on disk. The plan proves the premise by grep in the same task that makes the change.

**Everything downstream of the protocol change, enumerated so no task discovers it late:**

- `Response::VARIANTS` current+1; `Request::METHODS` **unchanged**; `Notification::METHODS`
  **unchanged**; `Capability`'s arm count **unchanged**; `ErrorData::VARIANTS` **unchanged**;
  `JournalEvent::VARIANTS`/`NAMES` **unchanged**; `SurfaceEvent::VARIANTS` **unchanged**.
  **Every count in this list is a delta over the value at the moment the work runs, never an
  absolute** — five sibling capabilities were specified concurrently with this one and any of them
  could move a census before or between these tasks. `SurfaceEvent::VARIANTS` is the single
  exception worth stating absolutely, and only because CLAUDE.md makes a sixth variant a stop
  condition rather than a number: it is **5**, and a plan that finds it otherwise has found the
  closed surface broken, not a stale count.
- `Capabilities::v1_without_loop().not_yet_served` loses one member (keeps `Steering`,
  `Approvals`); `Capabilities::v1_with_controls().not_yet_served` becomes **empty** (§6.3).
- `crates/server/src/dispatch.rs`'s `Request::Compact => unreachable!(…)` arm is **deleted** and
  replaced by a real handler — the first `unreachable!` in this file ever retired.
- `ts-rs` regeneration under `web/src/wire/generated/`, the drift test in
  `crates/protocol/tests/`, and `web/src/wire/kinds.ts`'s runtime census gain
  `turn_compact`-shaped entries for the response and the two new supporting enums.
- `web/`'s total records: the `Response` table gains `compacted`; `methods.ts`'s partition
  **re-buckets `"turn/compact"` from `NEVER` to `SLOT_BOUND`** (§9.1) — a deliberate re-decision
  of a bucket whose current comment reads "*has no path in ANY client yet*"
  (`web/src/runtime/methods.ts`).
- `web/src/notported/` gains a `PORTED` row for `/compact` and `NOT_PORTED` rows for §9.2's
  deferrals; `crates/tui/tests/web_parity.rs`'s generated slash list is regenerated.
- **`crates/tui/` changes by a non-zero number of lines, and this spec predicts non-zero rather
  than zero.** diffs.md §7 predicted zero, was falsified by 23 lines, and recorded the reason:
  `crates/tui/src/app.rs`'s match on `Response` and `crates/tui/src/render.rs`'s matches on
  `ErrorData` and `Capability` are exhaustive with no `_` arm. `Response::Compacted` therefore
  forces an arm here by the same mechanism, before any deliberate TUI work. §9.1 then adds
  deliberate work on top.
- `crates/cli/src/render.rs` has the same exhaustive-match shape and takes the same forced arm.
  **Falsified, measured 2026-09-02 (Task 15): it took no forced arm and changed by zero lines.**
  `render.rs`'s exhaustive matches are on `ErrorData` and `Capability`, and this capability moves
  neither census — `Response::Compacted` is a `Response` variant, and `repl.rs`'s own `Response`
  match still carries the `_` arm diffs.md §7 correctly said it had. `crates/cli/` did change, by
  **127 lines**, and every one of them is deliberate: `config.rs`'s `context_window` parsing and
  its validation tests (Task 10's closeout, Amendment 7). The prediction was right about the
  mechanism and wrong about which enum this capability touches.
- `crates/core/src/config.rs` gains five constants and its provenance test covers them
  automatically.
- `scripts/check_boundaries.py`: **nothing.** No crate, no dependency, no layer (§1.1).

---

## 8. Interactions

Every cross-capability dependency this spec creates or inherits, named explicitly. Five sibling
specs were written concurrently with this one; **all five landed on disk before this section was
finalised and each has been read**, so the rows below are reconciled against what those specs
actually decided rather than against what this one guessed they would. Two of the guesses were
wrong and are corrected in place (§8.2, §8.3) — the corrections are the point of the section.

### 8.1 todo.md — the hook (M3)

> **Ruling: `core::compaction::CompactionHooks`, a `core`-defined seam with **one** method and a
> `NoHooks` default implementation — exactly `TurnControls`/`NoControls`' shape
> (`crates/core/src/controls.rs`).**
>
> ```rust
> pub trait CompactionHooks {
>     /// Called once, AFTER `CompactionCompleted`, with the pass's outcome. This is M3's
>     /// re-injection point: the todo list is re-appended here as a `UserMessage`, and
>     /// skills.md §11.2's catalog is re-appended through the same call.
>     fn after(&mut self, sink: &mut dyn EventSink, clock: &dyn Clock,
>              outcome: &CompactionOutcome, at: StepId, first_free_slot: u16)
>              -> Result<u16, SinkError>;
> }
> ```
>
> `at` is **the step that follows the shadowed range** — never a step inside it. `first_free_slot`
> is the next unoccupied `Lane::Prelude` slot at that step; the return value is the next free slot
> after whatever the hook appended, so two consumers compose in one pass.

**A `before` half was drafted and is not shipped.** openclaw's pre-compaction memory flush and
deepagents' evicted-message archive both looked like consumers, and memory.md turned out not to be
one: memory is a fourth `Preamble` layer and survives compaction structurally (§8.2). A trait
method with **zero** consumers is exactly what design.md 1.7 refuses, and diffs.md §4.4's "one
event per turn, not two" is the same refusal at the same weight. **Deferred with its trigger
named: `before` lands the day a subsystem actually wants the range before it disappears** — the
likeliest candidate is an archive of evicted content (deepagents' `/conversation_history/`, and
§12 Q6's retrieval question), and it is one method on an existing trait when it arrives.

*Tested 2026-09-04 ([hooks.md](hooks.md) §13.1 Q4, §3.2): the extension protocol arrived and
**declined `PreCompact` on this paragraph's own rule** — an out-of-process `PreCompact` handler
nobody has written is zero consumers wearing a costume. The trigger above is unchanged and now
has a second named candidate beside §12 Q6's archive: a real, written `PreCompact` handler. §8.5
carries the full note, including the two costs the extension protocol found in `after`'s own
shape.*

**Who implements it, and why that answers todo.md §5.4's table.** todo.md offers two homes and
says the choice changes its cost: `server` (which holds the log) or `core` (where a mid-turn
compaction runs), with the second requiring a raw-event read on `EventSink` it explicitly asks
this spec not to add.

> **Ruling: neither, and both. The *trait* is `core`'s; the *implementation* is `server`'s,
> handed in by `dispatch_submit_turn` exactly as `LiveControls` and `ChannelApprover` already are
> (`crates/server/src/dispatch.rs`).** That implementation holds the turn-scoped
> `Rc<RefCell<SessionStore>>` share those two already carry, so it can read the log's journal
> events — `TodoUpdated` included — without `core` ever gaining that ability, and without
> `EventSink` growing a raw-event read. `EventSink` grows exactly one method in this whole spec
> and it returns a `ModelContext` (§4.5).

**And *this* spec ships that implementation, not todo.md** (revised after cross-review,
2026-09-01). The first draft of this section said where the implementor lives without saying who
writes it, and the cross-review found the predictable consequence: this plan deferred it to
todo's plan while todo's plan deferred it back here, so a `server`-side implementor that both
specs depend on was owned by neither.

> **Ruling (ownership): compaction's own plan ships `ServerCompactionHooks`, a struct in
> `crates/server/src/dispatch.rs` implementing `core::compaction::CompactionHooks`, constructed
> and handed in by `dispatch_submit_turn` alongside `LiveControls` and `ChannelApprover` and
> carrying the same turn-scoped store share.** Its `after` body is **initially trivial** — it
> returns `first_free_slot` unchanged and appends nothing, because when compaction lands there are
> no consumers yet. That is deliberate: the struct exists so that the wiring point, the store
> share and the slot accounting are all already correct and already tested when the first consumer
> arrives, and so that no later plan has to invent a `server` type in order to use a `core` seam.
>
> **Later pipelines EXTEND that struct; they do not replace it and they do not add a second one.**
> todo.md's re-injection (§8.1) is the first extension, skills.md's catalog re-append (§8.3) the
> second. Each adds a body to the existing `after`, in the order `ServerCompactionHooks` composes
> them, threading `first_free_slot` through. A sibling plan that finds itself writing a *new*
> implementor of `CompactionHooks` has missed this ruling; a sibling plan that finds
> `ServerCompactionHooks` genuinely insufficient raises an amendment to this spec (§8.5's rule),
> and does not fork the mechanism.

`NoHooks` survives as the `core`-side default for `Agent`'s own tests and for any construction
that is not a served turn; it is not the production wiring, and the production wiring is explicit
rather than reached by omission.

todo.md's request is therefore honoured literally: `EventSink` is widened for **compaction's own
reason**, to a projection accessor, and not for todo at all.

What this spec owns and what todo.md owns:

- **This spec owns:** that the hook exists, its signature, that it fires exactly once per
  completed pass, that its append lands at a step strictly greater than `range.last_step()`,
  **that the `server`-side implementor `ServerCompactionHooks` exists and is wired in by
  `dispatch_submit_turn`**, and that the message is an ordinary append-only `UserMessage` with
  `origin: UserOrigin::Synthetic`
  (design.md 2.7's rule for all dynamic content, and the origin variant drawn for exactly this:
  "*Generated by the harness itself, attributed to no human keystroke*").
- **todo.md owns:** the text, the stable header, and how a re-injection supersedes its own prior
  copy.

**The concrete trap the todo architect needs, stated once:** a `UserMessage` appended at a step
**inside** the shadowed range is rejected by `AppendError::AppendIntoShadowedRange`
(`crates/events/src/log.rs`) — permanently, since the shadow's `Seq` is lower. Re-injection must
land after the range or it cannot land at all. The hook's `at` parameter is what makes that
structural instead of a rule someone has to remember.

**Cost accounting for the interlock: the re-injection is free in cache terms.** It lands inside
the same rewrite window as the shadow, so the next request's prefix diverges once and reports one
`HistoryRewritten` (§5.3) — not two.

**todo.md §5.5's claim, discharged here as a theorem rather than left as its test's hope.** That
section asserts copies do not accumulate because "compaction *n+1* shadows a range that includes
everything appended before it — including re-injection *n*", and pins it with a test against a
hand-built log because it is "*a claim about a subsystem this spec does not own*". Under §3.2's
cut rules it is not merely true, it is forced: re-injection *n* lands at
`range_n.last_step() + 1`, and pass *n+1*'s head begins at `first_live` = the lowest step not
covered by an existing `Replace` = exactly that step. **Every re-injection is the first step of
the next pass's head range**, so it is swallowed by construction or the next pass is `NothingToDo`
and there was no second copy to accumulate. todo.md's test passes against this cut chooser, and
the two specs meet where §5.5 said they would.

### 8.2 memory.md — a guess this spec got wrong, and the constraint that replaces it

**This spec's draft assumed memory would consume a `before` hook. memory.md §5.2 rules
otherwise:** memory is a **fourth `Preamble` layer**, authored at session creation, and §5.5 says
so in one sentence — "*Memory survives compaction trivially… it is in the `Preamble`, and the
`Preamble` cannot be shadowed.*" There is no interaction to build, and the seam it would have
justified is deferred (§8.1).

What runs the other way is a real, permanent constraint on this spec's arithmetic, and memory.md
§5.5 hands it over explicitly: **memory bytes are unreclaimable within a session.**

> **Accepted, and it is already priced.** §2.4's formula subtracts `preamble_tokens` from the
> window *before* taking the fraction, so every byte of `MEMORY.md` shrinks `body_budget`
> honestly instead of silently consuming the fraction compaction is allowed to work in. A
> flat-fraction-of-window trigger — the thing M1 told us not to build — would have hidden this
> exactly.

The consequence worth stating in both specs: `MAX_MEMORY_BYTES` is a compaction constant wearing a
memory name. A session with a 25 KB memory layer starts every turn with that much of its context
window permanently spent, and the *only* place that shows up is `body_budget`. memory.md §9 hands
it over as a shared constraint; this is it, accepted, with the arithmetic that carries it.

### 8.3 skills.md — the question is asked of this spec, and here is the answer

**This spec's draft handed the choice to skills.md. skills.md §11.2 hands it back**, and it is
right to: "*the compaction spec must either exclude `UserOrigin::Skill` catalog messages from a
`Replace` range, or re-append the catalog after compacting… Owned by the compaction spec*"
(§11.2, Q4). The catalog sits in the first steps of a session and is therefore "*in the first
range any `Shadow::Replace` compaction pass would cover*".

> **Ruling: re-append after, through `CompactionHooks::after`. Exclusion is refused — and it is
> refused because it is unrepresentable, not because it is unattractive.**

`SurfaceRange` is a *contiguous* inclusive range of whole steps with private fields (§3.1).
"Every step in the head except the one holding the skill catalog" is not a `SurfaceRange` and
cannot be made into one. The two ways to approximate it are both worse than re-appending:
truncating the head to stop before the catalog pins every future cut to wherever a skill happened
to be injected (and a session that injects a skill at step 40 could then never compact past step
39); splitting into two `Replace`s leaves the earlier one adjacent to `RangeAlreadyShadowed`
bookkeeping for no gain. **The type refuses the option, which is §3.1's whole-step ruling paying
out a second time.**

Re-appending is also what skills.md itself prefers on its own terms: §4.2 notes the catalog is
"*deliberately shadowable, which is what gives compaction the freedom to re-render it*". A
re-append is a *fresher* catalog — it can drop skills that turned out unused and reflect a root
that changed mid-session — which pinning could never do. skills.md owns the text, exactly as
todo.md owns its own; this spec owns that `after` is called and where its append lands.

**One consequence for skills.md to price:** two consumers now share one `after` call, so the
`first_free_slot` return value is load-bearing rather than decorative, and the order between them
is the order `server`'s implementation composes them in. This spec does not rule which goes first;
it rules that the slot accounting makes either order correct.

**And the mechanism has a named owner, so skills.md inherits one rather than building one**
(revised after cross-review, 2026-09-01). The re-append lands in `ServerCompactionHooks::after`
(§8.1) — a struct this spec's own plan ships with a trivial body. skills.md's plan **extends that
body**; it does not write a second implementor of `CompactionHooks` and does not construct its own
wiring at `dispatch_submit_turn`, because both already exist by the time skills lands under the
endorsed order (§8.7). The sequencing this protects is concrete: the skill catalog is a
`UserOrigin::Skill` `UserMessage` at the session's very first step, so it sits inside the *first*
`Replace` range any pass chooses (`first_live` starts at the lowest unshadowed step). Serving
`Capability::Compaction` is therefore the moment the catalog becomes shadowable in production, and
this section's re-append ruling is the only thing that puts it back.

### 8.4 subagents.md — three contracts, all three answered by subagents.md §12.2

1. **A child session compacts its own log.** Child sessions nest under a parent in the event log
   (design.md 2.9) but a child is a session with its own `EventLog` and its own projection, so it
   gets its own readiness, its own budget and its own passes. opencode's arrangement exactly:
   "*subagents get their own child session + own compaction (inspectable)*".
2. **The parent's compaction shadows the child's *result*, not the child's log.** A subagent's
   output reaches the parent as a `ToolResult`, which tier 1 prunes by age like any other. The
   `ChildSpawned`/`ChildSettled` journal events are untouched — `project()` ignores every
   `JournalEvent`, so the parent's audit trail of what it spawned survives every compaction.
3. **Subagents are the one deferred capability that could invalidate this spec's threading
   assumption.** §4.7's argument rests on one dispatch thread running one turn at a time. A
   subagent implementation that runs children concurrently re-opens where the summarization call
   runs. Flagged here so subagents.md prices it rather than discovering it.

**subagents.md §12.2 answers all three, agrees with all three, and adds one cost this spec could
not have known:** a compaction pass *inside a child* extends the parent's blocking wait on that
child, since §2.2 ships children sequentially — so the parent pays a child's summarization latency
on top of its own. That is accepted here rather than argued: it is the same latency §4.7 already
names, one level down, and the mitigation is the same one (tier 1 first, often sufficing with no
call at all). Its §12.2 also confirms that **§2.2's sequential execution keeps §4.7's argument
intact for now**, and that §2.4's concurrency is where both specs' threading assumptions come due
together — which is the honest statement of item 3 and is recorded in both places.

### 8.5 mcp.md / the extension protocol — do not invent a second hook

claude-code exposes `PreCompact` and `PostCompact` hooks; opencode exposes
`session.compacting` / `compaction.autocontinue` plugin hooks. Both map exactly onto §8.1's
`CompactionHooks`.

> **When the extension protocol activates, its compaction hooks must be an *implementation* of
> `CompactionHooks`, out of process — not a second, parallel hook mechanism.** design.md 2.8's
> whole ruling is "build one protocol, not four extension systems"; the in-process seam defined
> here is the shape the out-of-process one wraps. mcp.md owns the wire form and the process
> isolation; it does not own re-deciding where a hook fires.

**Followed, and now tested rather than promised** (added 2026-09-04, [hooks.md](hooks.md) §3.1,
§10; hooks-plan.md Task 14). The extension protocol activated and this ruling held literally:
`PostCompact` is a **third body appended to `ServerCompactionHooks::after`**
(`crates/server/src/dispatch.rs`), after todo's re-injection and skills' catalog re-append,
threading `first_free_slot` through exactly as they do. **No second implementor of
`CompactionHooks` exists** anywhere in the tree, `crates/hooks` never names that trait, and
hooks.md §3.1 quotes the two paragraphs above as binding on itself. `PreCompact` /
`CompactionHooks::before` was **declined**, on §8.1's own zero-consumers rule rather than on
scheduling — with §8.1's trigger restated unchanged: `before` lands the day a subsystem actually
wants the range before it disappears, as one method on the existing trait, and the candidates are
a written `PreCompact` handler or §12 Q6's evicted-content archive, whichever comes first
(hooks.md §13.1 Q4, a coordinator default **awaiting ratification**). The interop price of that
decline is recorded in hooks.md §3.1 and is worth naming here too: `PreCompact` is the one
compaction event a portable claude-code `hooks.json` *can* name, and `PostCompact` — the one this
spec ships — is rejected by claude-code's own schema validator.

**And two things the extension protocol found that §8.1 did not anticipate. They are recorded
here, as this spec's own, rather than carried alone by hooks.md.**

1. **`CompactionHooks::after` cannot tell a hook *why* the pass ran.** Its whole input is
   `outcome`, `at`, `first_free_slot` (`crates/core/src/compaction.rs`), and `CompactionOutcome`
   carries `strategy`, `range`, `shadows`, `tokens_before`, `tokens_after` — **no trigger
   discriminator**. The trigger lives in `PassRequest`, which `after` never sees. claude-code's
   own `PostCompact` payload has one; Hephaestus's cannot, so it **sends none** (hooks.md §5.2) —
   a divergence from the adopted contract that is this trait's shape rather than that spec's
   choice. *Trigger for changing it: a consumer that actually needs the discriminator, at which
   point `CompactionOutcome` gains a field and every implementor of `after` sees it at once.*
2. **§8.1's ownership ruling means `PostCompact` never fires on a manual `turn/compact`.**
   `dispatch_compact` runs the pass on `hephaestus_core::NoHooks` by that ruling, quoted in its
   own doc (`crates/server/src/dispatch.rs`), so the out-of-process hook inherits exactly the
   silence the in-process extensions already have: `PostCompact` fires on the preventive in-turn
   pass and on nothing else. Recorded as **a gap of this spec's**, measured rather than deduced —
   it is the one of hooks' eleven points that could not be proven in the eleven-point round-trip
   session and needed a dedicated automatic-compaction test instead. *Trigger: the first
   subsystem that wants a post-pass extension on the idle, turn-less path — which is this
   section's ownership question, not hooks.md's.*

**A third `after` body was CONSIDERED and DECLINED, 2026-09-20** ([permission-modes.md](permission-modes.md)
§9, permission-modes-plan.md Amendment 7). *Recorded because this section's ruling — "do not invent
a second hook" — is worth more when it is shown holding under a case that tested it than when it is
only asserted.* Permission modes asked the obvious question: a mode's model-visible prelude line
(permission-modes.md §5.4) is a `UserMessage { origin: Synthetic }` at turn start, and a compaction
can summarize it away, so **should the mode re-inject through `ServerCompactionHooks::after`, as
todo's list re-injection already does?** The answer is **no, and no re-injection ships** — not
because a third body would have violated this section (it would not: it is the *same* seam, the
third body on the *same* `after`, which is exactly the arrangement §8.5 prescribes for anything
that wants a post-pass hook) but because the subsystem does not need one: `plan_denial`'s refusal
text names the mode at precisely the moment the model needs to know it and never otherwise, so a
compacted-away prelude line is **self-repairing at the cost of one step**. *The trigger, named and
measurable rather than left to taste:* a census of mode-`Denied` tool results per plan-mode
session, split by whether a compaction preceded them — a session showing **repeated
post-compaction denials** is re-injection earning its place, and this section is satisfied either
way, because the seam it would take is `after`'s third body and not a second hook.

### 8.6 diffs.md — one shared partition, one inherited milestone

`turn/diff` and `turn/compact` both land in `web/src/runtime/methods.ts`'s `SLOT_BOUND` bucket and
for compatible reasons (neither has the deadlock shape that licenses a `CONTROL` bypass). No
interaction beyond that: a compaction shadows the model's context and a workspace snapshot records
the filesystem; neither reads the other. The inherited fact is §6.3's — `Diffs` was the third
both-splits capability and `Compaction` is the fourth, which is what empties `not_yet_served`.

### 8.7 The recommended implementation order — endorsed, with two notes

The coordinator's order is **compaction → todo → skills → memory → MCP → subagents**. Endorsed,
and the reasons are §8.1–§8.6:

- **Compaction first is right** and not merely convenient: it is the only one of the six that
  *installs* a seam the others consume, and it is the only one blocked on a named defect
  (§4.2a) whose fix (§3.3) is in `events` and therefore under everything else.
- **Note 1:** todo and skills — **and only those two** — consume `CompactionHooks`
  (revised after cross-review, 2026-09-01: the draft said "todo and skills and memory", and
  memory declined; memory.md §5.2 makes memory a fourth `Preamble` layer that survives compaction
  structurally, so it consumes nothing and is the reason the `before` half is not shipped at all,
  §8.2). Whichever of the two lands second must *use* the seam, not redefine it — concretely, it
  extends `ServerCompactionHooks::after` (§8.1), the implementor this spec's own plan ships. If a
  sibling finds it insufficient, that is an amendment to this spec raised in that sibling's plan,
  not a second trait and not a second implementor.
- **Note 2:** MCP after memory is right for §8.5's reason — the out-of-process hook contract
  should be derived from a seam with two real in-process consumers, not from one. And subagents
  last is right for §8.4 item 3: it is the capability most likely to re-open §4.7.

### 8.8 web-client.md — the first thing to put `SessionConfig::context_window` on the wire

This spec's formula (§2.4) reads `window = cfg.context_window` on the server side from the day
`turn/submit` first served the preventive/reactive triggers — but nothing in the protocol ever
exposed that fact to a client, so the web client's heat gauge (`ui-product-pass.md`, "Signature"
item 2) shipped permanently `unknown` ("no window"), honestly, rather than guessing. **ctx-window-
plan.md Tasks 1-5 are the first thing in this project's history to put `SessionConfig::context_
window` on the wire at all** — one field, `SessionSummary.context_window: Option<u32>`,
`PROTOCOL_VERSION` 17 → 18, `events::SCHEMA_VERSION` and `server::DB_SCHEMA_VERSION` both
unchanged. It is not this spec's own field (this spec never needed one — the server always had
`window` locally) and it changes nothing about §2.4's formula; it only lets a client compute its
own honest approximation of it, per §2.4's note above.

---

## 9. What the clients render, and what waits

### 9.1 The first slice, in both clients

Most of it already exists, which is worth stating before anything is built:

- `web/src/projection/chat.ts` already projects `SurfaceEvent::Shadow` into a
  `{ kind: "compacted", cause }` chat item, with the comment "*`Shadow` is how anything leaves the
  model's view — rendered as a one-line notice, never a silent disappearance*", and
  `web/src/ui/Transcript.tsx` already renders it as a quiet meta row.
- `crates/tui/src/render.rs` already has `shadow_cause_tag` and `shadow_facts`, rendering a
  `Shadow`'s op, range and cause.

So the client work is four things, none of them a renderer:

1. **Re-bucket `"turn/compact"` from `NEVER` to `SLOT_BOUND`** in `web/src/runtime/methods.ts`,
   deliberately, with the reason string saying why it is not `CONTROL` (§6.4: nothing on the
   server blocks waiting for a client to ask for a compaction, so there is no deadlock for a
   bypass to solve). CLAUDE.md's partition "fails until someone buckets it deliberately" — this is
   that decision, made rather than defaulted.
2. **A `/compact` command in both clients**, issuing `turn/compact { session, range: null,
   strategy: null }` and rendering the `CompactionOutcome`. Every non-`Compacted` outcome renders
   its own sentence — `Unavailable { NoContextWindow }` is a *reason*, not a dead button, which is
   diffs.md §3.4's table shape at a second site.
3. **An honest in-progress state.** A `CompactionStarted` with no matching
   `Completed`/`Rejected` yet puts the transcript into an explicit "compacting" state — derived
   from events already on the wire, zero protocol cost. This is t3code's ruling, copied for its
   own stated reason: `message.status === "compacting"` is reported as UI state `waiting`, "no
   lying spinner". A summarization round trip is seconds of silence on a single-turn server and
   the user is told what it is.
4. **The `compacted` row grows two facts** it can already reach: the strategy (from the cause tag)
   and, for `Summary`, the `tokens_before → tokens_after` delta the cause already carries. pi's
   `compaction` session-entry type is the precedent for making it a first-class entry rather than
   a footnote.

The TUI gets all four, and `/compact` therefore becomes a `PORTED` row in `web/src/notported/`
with `crates/tui/tests/web_parity.rs` regenerated. That cost is paid deliberately: the state this
spec exists to end is "a served capability no client can reach", and shipping it into only one of
two clients would half-end it.

**The REPL** — the conformance client (cli-crate.md §4.1) — is left to cli-crate.md, following
diffs.md §13 Q13's precedent verbatim, and recorded as §12 Q7 rather than answered here. The
argument for is sharper than it was for diffs: `turn/compact` *mutates the log*, and a mutating
method whose only Rust-side exercise is a test is a thinner conformance story than a read.

### 9.2 What is deferred, each with a reason

| Deferred | Reason |
|---|---|
| **A `/context` budget visualiser** (claude-code's `/context`, `/usage`; deepagents' `/context-doctor`) | Needs the context window on the wire — a field on `ModelProfileView` and therefore a second protocol change — to show a percentage. **Trigger: the first time a user asks why compaction fired when it did.** Until then the events say what happened and that is the honest minimum |
| **`PreCompact`/`PostCompact` extension hooks** | The extension protocol is a deferred experiment with no activation (design.md 2.8). §8.5 rules that when it activates it implements `CompactionHooks` rather than inventing its own |
| **Model-visible retrieval of pruned content** (hermes' `session_search_tool`) | A seventh tool, design.md 3.3. §12 Q6 |
| **Background summarization** (jcode's `BackgroundStarted`) | No async runtime. §4.7 and §12 Q4 |
| **Per-message rendering of what a summary replaced** ("show me the 40 steps behind this line") | The data is in the log and `log/eventsBySeq` reaches it; building the UI before anyone has asked is scaffolding for a need that has not spoken (design.md 1.7) |
| **A resume-time "compact and continue / keep full history" dialog** (t3code's) | Presupposes a session too large to resume, which `SCHEMA_VERSION`'s fail-closed gate already refuses for a different reason. Revisit when a resumable session first exceeds a window |

Each becomes a committed row with its reason string under the discipline web-client.md §9
enforces — a closed list, a reason per member, never an empty string, checked by a type and
re-derived at runtime — so the absence stays a reviewed decision rather than drift.

*Corrected 2026-09-02 (compaction-plan.md Task 12/Task 15): this sentence said "a committed
`NOT_PORTED`-style row … in the table web-client.md §9 already enforces", which reads as a row in
`NOT_PORTED` itself, and that is **not** where they landed and not where they belong.
`NOT_PORTED`'s keys are typed `Exclude<TuiAffordance, keyof typeof PORTED>` — a TUI-parity
partition — and none of the six rows above is a TUI-parity fact: two are inherited architectural
rulings with no TUI counterpart at all, and `crates/tui` gains none of the other four either.
They ship as their own closed set in `web/src/notported/compactionDeferrals.ts`, a
`Record<CompactionDeferredAffordance, string>` with its own `.test.ts`, following
`diffDeferrals.ts`'s shape for exactly this case (diffs.md §6.2) rather than re-arguing it. **The
`/compact` command itself is the row that does go in `tables.ts`, in the `PORTED` half** —
compaction-plan.md Task 13 added it, after `Command::Compact` made the generated key exist.*

---

## 10. Testing

Three layers, mirroring the discipline diffs.md §8 set.

**Layer 1 — `events`, at the log.** The §3.3 guard extension gets the test §4.2a has been waiting
for: an `AssistantMessage` declaring two calls of which one is dispatched, then a `Replace` over
its step — **rejected** with `ReplaceAcrossOpenCall` naming the *undispatched* call, where today
it is accepted. Plus: the same `Replace` accepted once every declared call is answered; the
`Supersede`-then-`Replace` order legal and the reverse rejected (§4.2's ordering argument, as a
test); `project_for_summary` returning only in-range nodes, no tools, and the supplied prompt; and
`SurfaceEvent::VARIANTS == 5` re-asserted.

**Layer 2 — `core`, against a `MemorySink`.** The readiness table (one test per `Readiness`
variant, including a provider that reports no usage); the trigger arithmetic at the boundary
(fires at exactly the threshold, not one token early); the cut chooser refusing a range with an
unanswered call and refusing a range of fewer than two steps; tier 1 skipping an already-superseded
node; the escalation running tier 2 only when tier 1 stopped short; each of §4.6's four audit
checks rejecting, with `CompactionRejected` appended and the projection **byte-identical** to
before; the circuit breaker opening after `MAX_COMPACTION_REJECTIONS`; `Recovery::Compress`
re-issuing the step exactly once; and `CompactionHooks` firing once each with the promised `at`
step — proven by a hook that appends a `UserMessage` and asserting it lands *outside* the shadow
and survives the projection.

**Layer 3 — `server`, end to end.** A real `Server` over real pipes with a scripted provider:
drive a session past the threshold and assert the event order `CompactionStarted` → `Shadow`(s) →
`CompactionCompleted`, all before the next `RequestStarted`; assert the next request's
`MetricSample::CachePrefix` carries `break_reason: HistoryRewritten` (§0.1 measurement 2, and the
one assertion that proves an instrumentation path shipped correct and unexercised); assert a bare
`Server::new` serves `turn/compact` (the both-splits claim); assert a mid-turn `Compact` frame is
deferred and answered after the turn; assert `Unavailable { NoContextWindow }` on a session whose
model has no configured window.

**Layer 4 — Playwright.** `/compact` from the composer, the compacting state appearing and
clearing, the `compacted` transcript row carrying its token delta, and the `Unavailable` sentence
rendering with no control on a daemon whose model has no window.

**One assertion that is not a test of this subsystem but must not be dropped:**
`JournalEvent::VARIANTS`, `SurfaceEvent::VARIANTS`, `Request::METHODS.len()`,
`Notification::METHODS.len()` and `ErrorData::VARIANTS` all unchanged, re-asserted in the closure
task — §0.1's prediction, proven rather than assumed.

---

## 11. Worked example

A session with a configured 200 000-token window and `max_output_tokens = 8192`. The preamble's
first-request `input` was 12 000. Body budget = 200 000 − 12 000 − 8 192 = **179 808**. Trigger at
85 % = 152 836. Target at 60 % = 107 884.

At the boundary before step `(3, 0)` the newest `MetricSample::Tokens` reports
`input: 168 000`, so `body_tokens = 156 000` — over. `deficit = 156 000 − 107 884 = 48 116`
tokens. The current projection is 611 000 bytes over 168 000 tokens, so
`bytes_per_token = 3` and `deficit_bytes = 144 348`.

```
seq  body
---  ---------------------------------------------------------------------
 …   Journal(StepEnded { step: (2,7) })
     -- boundary poll: TurnControls, then the compaction check --
910  Journal(CompactionStarted { range: (0,0)..=(2,11), strategy: Prune })
911  Surface(Shadow { Supersede{(0,3),Results,0}, ToolResult{preview},
                      Pruning { nodes_pruned: 9 } })
 …   ( eight more, oldest first )
919  Surface(Shadow { Supersede{(2,11),Results,1}, … })
920  Journal(CompactionCompleted { shadow: Seq(919) })
     -- reclaimed 96 400 bytes; short of 144 348 -> escalate --
921  Journal(CompactionStarted { range: (0,0)..=(2,4), strategy: Summarize })
     -- one provider call over project_for_summary(log, (0,0)..=(2,4), SUMMARIZER_PROMPT):
        no tools, session prompt replaced, witness untouched, no CachePrefix sample --
922  Journal(Metric { Tokens { model, input: 41 200, output: 890, … } })
     -- audit: Completed, no calls, non-empty, 3 400 bytes < 402 000 bytes replaced. Accept. --
923  Surface(Shadow { Replace{(0,0)..=(2,4)}, User{summary},
                      Summary { model, tokens_before: 134 000, tokens_after: 890 } })
924  Journal(CompactionCompleted { shadow: Seq(923) })
     -- CompactionHooks::after(outcome, at = (3,0), first_free_slot = 0) --
925  Surface(UserMessage { step: (3,0), slot: 0, origin: Synthetic, content: [todo list] })
 …   Journal(StepStarted { step: (3,0) })
 …   Surface(UserMessage { step: (3,0), slot: 1, origin: Steer, … })
 …   Journal(Metric { CachePrefix { hit: false, break_reason: Some(HistoryRewritten) } })
```

Four things in that trace are worth pointing at:

- **`seq 911–919` are `Supersede`s and `seq 923` is a `Replace`, in that order** — the only order
  the log's own append checks permit (§4.2).
- **`seq 925` lands at step `(3,0)`, slot 0 — one step *after* `range.last_step()`**, which is why
  it is appendable at all (§8.1), and it takes slot 0 before the step's own steer drain takes
  slot 1.
- **`seq 922` is a `Tokens` sample with no `CachePrefix` sample beside it** — the compaction
  request is outside the session's cache lineage and does not pollute its instrumentation (§4.5).
- **The one `HistoryRewritten` at the bottom** was attributed by code that already existed and was
  never exercised (§5.3).

---

## 12. Open questions

**Disposition after implementation (2026-09-02, compaction-plan.md Task 15) — checked against
the shipped code, not against this spec's intentions.** **Eleven open, one closed by ruling**, and
the count is stated before the list so nobody has to total it:

| Q | After Tasks 1–15 |
|---|---|
| Q1 context window's source | **Open, and cannot be closed here.** Config-only shipped (`ProviderProfile.context_window`, provider-wiring.md §3.8); `grep` finds no `DEFAULT_CONTEXT_WINDOW`, no shipped catalog, no per-dialect probe anywhere under `crates/`. It needs a week of the maintainer's own long sessions, not a test. The revisit trigger stands unmet |
| Q2 `preamble_tokens` over-counts | **Open, untouched.** No session-start measurement request was added |
| Q3 two invented constants | **Open, and cannot be closed here.** `COMPACTION_TARGET_PERCENT` and `PRUNE_PROTECT_STEPS` still carry `PROVENANCE: NONE` verbatim in `crates/core/src/config.rs`, and `bytes_per_token` still carries its named drift. The replacement is measured use, which this record does not have and does not pretend to |
| Q4 overlap the summarization call | **Open.** Ruled blocking and built blocking; no p50 latency was measured, so the revisit trigger cannot even be evaluated yet |
| Q5 summarize the middle instead | **Open, untried.** `RETAINED_TAIL_STEPS` ships on jcode's number; hermes' shape was not attempted, and it is gated on Q1 as this entry already said |
| Q6 retrieval of pruned content | **Open, and the door is still a door.** Tier 1's preview names a `Seq`; `crates/tools/` changed by zero lines and there is no seventh tool |
| Q7 a REPL `compact` verb | **Open, left to cli-crate.md as ruled.** `crates/cli/src/repl.rs` gained no verb — its only change under this plan is `config.rs`'s window parsing |
| Q8 `Shadow` under the replay runner | **Open, unruled, and it is the one that most directly gates this row's own outcome hypothesis** — a replay of a log containing shadows still has no decision on replay-as-data versus re-derive |
| Q9 two summaries, one turn | **Open, unmeasured.** Nested compaction is legal and the widening requirement holds; nothing has measured whether a summary of a summary degrades |
| Q10 ungated `log/events` schema gap | **Open, inherited, and *exactly* as it was.** This capability bumped `SCHEMA_VERSION` by **zero**, so it neither worsened nor relieved the gap — recorded so the count stays honest rather than appearing resolved by absence |
| Q11 summarizer and `TODO_REINJECTION_HEADER` | **Closed by the ruling this section already made, and confirmed by construction:** `grep TODO_REINJECTION_HEADER crates/core/src/compaction.rs` finds nothing — the summarizer does no special-casing, so todo's vocabulary stayed out of compaction's policy. The revisit trigger (a summary restating a stale todo list as history) is unmet and stands |
| Q12 `CompactionHooks`'s `before` half | **Open.** One method shipped (`after`), exactly as ruled; the deferral is counted here rather than lost in §8.1 |


**Q1 — Where should a context window actually come from?** §2.3 rules configuration-only, so the
zero-config discovery path gets no preventive trigger. Three replacements exist and none is free:
a shipped catalog (pi's approach, a maintenance liability that is wrong for local models), a
per-dialect probe (Anthropic and OpenAI-compatible endpoints do not report windows uniformly, and
llama.cpp/Ollama/vLLM each answer differently), or a learned floor from observed
`ContextOverflow` errors (claude-code's reactive seed, promoted to a per-model memory).
**Revisit trigger:** the first time the reactive path fires twice in one session on the default
configuration.

**Q2 — `preamble_tokens` over-counts by one user message.** §2.4 states the error and its partial
cancellation. Open: whether a `Preamble`-only measurement request at session start is worth one
round trip per session, and whether the error is even measurable against the difference between
two providers' tokenizers.

**Q3 — Two invented constants, and the calibration that would replace them.**
`COMPACTION_TARGET_PERCENT` and `PRUNE_PROTECT_STEPS` both carry `PROVENANCE: NONE`, and §4.4's
`bytes_per_token` carries a named drift. The measurement is the maintainer's own long sessions:
the distribution of `body_tokens` at trigger time, how often one pass suffices, how often tier 1
alone suffices, and the observed bytes-per-token spread per model. Until then none may be cited as
validated, and a task that replaces one with a confident number has invented provenance.

**Q4 — Should the summarization call overlap the turn?** §4.7 rules it blocking on the dispatch
thread and names the cost. `core` already overlaps work with `std::thread::scope` (design.md 2.3),
so the mechanism exists; what does not exist is a reason, because a preventive compaction fires at
a boundary where nothing else is running anyway. **Revisit trigger:** a measured p50 summarization
latency that exceeds a step's own p50.

**Q5 — Is a summary ever worth *more* than the tail it protects?** §3.2 retains
`RETAINED_TAIL_STEPS` verbatim on jcode's number. hermes instead budgets a "lean" 10–25 k tail and
summarizes the *middle*, keeping head and tail — a genuinely different shape this spec did not
take and did not argue against at length, because it needs a token budget to enforce a tail (§2.3).
Open, and cheap to try under the replay runner once Q1 lands.

**Q6 — Can the model get pruned content back?** §4.2's named cost: tier 1's previews point at a
`Seq` only a human client can fetch. hermes' FTS5 `session_search_tool` is the corpus answer and
is a seventh tool (design.md 3.3). Recorded here so the door stays a door.

**Q7 — Does the REPL gain a `compact` verb?** §9.1 leaves it to cli-crate.md, following diffs.md
Q13. Sharper here than there: this is a *mutating* method, and cli-crate.md §4.1 rules the REPL's
job is conformance.

**Q8 — What happens to a `Shadow` under the replay runner?** design.md 3.10's replay runner
re-runs a logged session against a modified harness config, which is how design.md 3.2's
hypothesis gets tested at all. A replay of a log that *contains* compaction shadows must decide
whether to replay them as data or re-derive them from the modified config — and those are
different experiments. Unruled, and it is the question that most directly gates the experiments
README's own stub for this row.

**Q9 — Two summaries, one turn.** Nested compaction is legal (§3.2) and the widening requirement
means a second pass in the same session summarizes a superset including the first summary. Open:
whether a summary of a summary degrades measurably, which is the thing hermes' iterative
Resolved/Pending shape and pi's "previous summary passed in" are both structured to resist, and
which nobody in the corpus reports having measured.

**Q10 — The ungated `log/events` / `stream/subscribe` schema gap, inherited.**
protocol-amendments-gui.md Q11 and diffs.md Q9 both record that those two paths hand a client
older-schema bodies with no version signal. This spec bumps `SCHEMA_VERSION` by **zero**, so it
neither worsens nor relieves the gap — recorded so the count stays honest rather than appearing to
have been resolved by absence.

**Q11 — Should the summarizer recognise `TODO_REINJECTION_HEADER` and skip re-summarizing that
block?** todo.md §5 makes the header a `pub const` in `events` specifically so "*a compactor can
match on it*", and names that as hermes' own second half. **Ruled for now: no special-casing.** A
prior re-injection inside the summarized range is ordinary content, it is short, and §8.1's
`after` hook re-appends a fresh one immediately afterwards — so the worst case is a few tokens of
a stale list inside a summary that is followed, in the same rewrite window, by the current one.
Special-casing a todo-owned constant inside `core::compaction` would put one capability's
vocabulary in another's policy, which is the coupling both specs spent a section avoiding.
**Revisit trigger:** a summary observed restating a stale todo list *as if it were history* — at
which point the fix is a `UserOrigin`-based exclusion, not a string match, and it is
skills.md §11.2's problem shape rather than a new one.

**Q12 — Does `CompactionHooks` want its `before` half back?** §8.1 ships one method because
memory.md turned out not to need two. The trigger is named there; recorded here so the deferral is
counted among the open questions rather than lost in a subsection.
