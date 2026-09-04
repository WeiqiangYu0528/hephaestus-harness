# Implementation Plan — Observability (the trace tab)

Executable by implementer subagents working test-first. **Ten tasks** in dependency order; each is
self-contained given the Global Constraints plus that task's own text, and each is independently
re-launchable from a partially-built tree. The tree compiles and every scoped gate is green **after
every task**, not only at the end.

Spec: **[docs/design/observability.md](../design/observability.md)** (2026-09-04) —
**authoritative**. Its rulings are decided; this plan sequences them and does not re-open them.
Where implementing one surfaces a contradiction with a sibling spec, it goes in
[Amendments this plan requires](#amendments-this-plan-requires) rather than being patched silently.

Parent decision records: **docs/design.md 3.10** (metrics are events in the same log) and **§5**'s
cut-line item 8 — this plan builds the *reading* half of both and builds no replay runner;
**1.7** (additions earn their place); **gui.md** §4.1 (the client projects), §8 (this becomes item
12). Siblings, all merged and shipped:
[web-client.md](../design/web-client.md) §3, §5, §6, §8, §9, §10;
[compaction.md](../design/compaction.md) §2.3, §2.4 (the `Readiness` honesty doctrine, applied here
to the cache figure); [diffs.md](../design/diffs.md) §3.2 (`VcsStatus`, the same doctrine one site
earlier); [tui-crate.md](../design/tui-crate.md) §5, §9;
[docs/plans/ui-product-pass.md](ui-product-pass.md) — the visual identity, **binding, value for
value**.

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — this item's row is written by **Task 10**,
verbatim from observability.md §11, and its **outcome half is owed, not claimed**.

Form and closest content precedent: [mcp-plan.md](mcp-plan.md) (Global Constraints, one task per
seam, a closure task that records the measurement and the amendments together) and
[ui-product-pass.md](ui-product-pass.md) (a web-only pass whose tasks gate on
`npm --prefix web run check` + `python3 scripts/check_boundaries.py` and nothing heavier).

---

## What this plan owns

The **client-side reading** of measurements `crates/core` already takes.

| Scope | Owner |
|---|---|
| The trace tab: projection, timeline, step list, search, stats, export | **this plan, Tasks 1–6, 9** |
| The scripted-daemon fixture that makes the e2e possible | **this plan, Task 7** |
| The TUI's one-line stats counterpart | **this plan, Task 8** |
| Appending `JournalEvent::ToolCallFinished` in `core` | **not this plan.** observability.md §3.3 names the one-line repair and §0.1 pre-registers the substitution instead |
| A replay runner (design.md §5 item 8's other half) | unstarted; not this plan, and this plan does not pretend otherwise |
| Cost in currency, OTel export, cross-session aggregates | ruled out by default with triggers — observability.md §10 Q3/Q4/Q5 |

**Not in scope, by ruling, and a task that seems to need one is a plan defect to raise rather than
a scope to reinterpret:**

- **No Rust change under `crates/` except two named files.** `crates/gateway/examples/scripted_daemon.rs`
  (Task 7, an *example*) and `crates/tui/` (Task 8). Every other crate changes by **zero lines**, and
  Task 10 proves it with `git diff --stat`.
- **No protocol change of any kind.** observability.md §7's table is all zeros for every version
  constant. A task that needs a field has falsified §0.1's hypothesis and must stop and report.
- **No new npm dependency**, so `WEB_EXTERNAL` is untouched. No charting library, no virtualizer, no
  date library — the strip is CSS percentages and the formatters already exist.
- **No new `WEB_LAYERS` row and no widening of `UI_RUNTIME_ALLOWED_MODULES`.**
- **No second transcript.** No message bodies, no markdown, no images in the trace pane
  (observability.md §1.2).

---

## Global Constraints

Binding for every task. A task that cannot satisfy one has found a plan defect and reports it
rather than working around it.

1. **Test-first.** The tests named in a task's "Tests first" block are written and failing before
   the implementation, and inline `#[cfg(test)] mod tests` for Rust unless the file is a `.tsx`
   component (web-client.md's layer split puts those decisions in pure sibling modules instead).
2. **Scoped gates only.** A task runs **its own** gate and nothing wider. Web tasks:
   `npm --prefix web run check` and `python3 scripts/check_boundaries.py`. Rust tasks:
   `cargo test -p <one crate>`. **Never `cargo test --workspace`, never `cargo clippy` on the
   workspace, never `npm --prefix web run e2e` inside a task.** The single workspace gate and the
   single Playwright run belong to the coordinator, once per batch, after the last task.
3. **Purity.** `web/src/projection/trace.ts` imports only from `wire/` and `projection/`. No React,
   no DOM, no `fetch`, no timer, no `localStorage`. **`scripts/check_boundaries.py`'s
   `FORBIDDEN_OUTSIDE_RUNTIME` enforces exactly four identifiers — `new WebSocket(`, `fetch(`,
   `setTimeout(`, `setInterval(` (`check_boundaries.py:452-457`) — and `localStorage` is
   deliberately not among them.** The layer map plus `_REACT_IMPORT_RE` cover React and the import
   graph; everything else here, `localStorage` included, is this constraint and the reviewer's eye.
   Task 4's one legitimate `localStorage` use therefore has **no mechanical guard** and must follow
   `ui/theme.ts:77-98`'s shape by name: a narrow storage interface defaulting to
   `window.localStorage`, `try/catch` on the read **and** on the write, falling back to the default
   rather than surfacing an error the user did not cause.
4. **No fabricated number** (Global Constraint 10, this repo's standing rule). A missing measurement
   is `null` all the way to the render seam, where it becomes a sentence naming *which* fact is
   missing. Never a `0`, never an em dash standing in for two different absences.
   `ui/heat.ts`'s `UnknownReason` is the exact precedent and the exact defect that produced it.
5. **No raw hex in any TSX**, semantic utilities only (`web/src/ui/README.md`). The heat/steel rule
   is binding, **and so is the ration**: `ui-product-pass.md`'s palette table restricts `--heat` to
   *"live activity + primary action ONLY"*, so a **settled** tool span is `--tint-heat` fill with a
   **`--rule-strong`** border, and **only** the in-flight span takes the `--heat` border, the full
   `--heat` fill and `.seq-tick-live`'s glow (observability.md §4.3). The Model lane keeps `--steel`
   borders throughout — `--steel` is the structure accent and is not rationed to activity. A task
   that gives forty settled bars a full-strength `--heat` border has spent the ration the identity
   exists to protect, and no amendment to `ui-product-pass.md` is requested or needed.
6. **Closed sets dispatch through total records.** For a set the wire owns, that means a **total
   record plus a runtime census against `kinds.ts`** (web-client.md §3.3 mechanisms (a) and (d)) —
   which is what the `JournalEvent` handling inside `TraceLog` gets, censused against
   `JOURNAL_KINDS`. **`TraceRow` and `TraceSpan["kind"]` get the total record and no census, and
   the difference is not an omission.** They are client-invented unions; no generated array exists
   to walk them against, and `kinds.ts` generates arrays only for sets `events`/`protocol` declare.
   The `Record<TraceRow["kind"], …>` whose missing key and extra key are both `tsc` errors is the
   whole mechanism available, and it is sufficient because the union and its record live in the
   same repository under the same `tsc` run. A task that writes a `kinds.ts` census for `TraceRow`
   has misread this constraint and will find nothing to census.
7. **Constraints cite provenance.** Every constant added under `web/src/` carries a `PROVENANCE:`
   comment naming the harness, incident or measurement it came from, or says `PROVENANCE: NONE.` and
   explains the bound. `web/src/constants.test.ts` scans every `export const` under `web/src` and
   will fail otherwise.
8. **Untrusted text is sanitized** — web-client.md **§7.3** and web-client-plan.md **Task 12**, the
   sanitizer's own spec and task; **Constraint 22** ("no HTML sink exists") is the standing rule
   beside it, and **Constraint 17** forbids a component rendering a server-supplied string through
   any sink. *(Not Constraint 20, which is "the reducer is pure" — a mis-citation in this plan's
   first draft, corrected because a fresh agent follows the number, not the sentence.)* Tool names,
   arguments, result previews, error details and model names all reach a render surface in the
   trace pane; every one crosses `sanitize(_, "strict")`, and — per observability.md §1.3's ruling
   — it crosses it **in `projection/trace.ts`**, so `TraceRow` arrives at `ui/` already
   `Sanitized`.
9. **`ui/` does no IO** — **Constraint 17** ("components never construct transports, retry loops,
   or RPC clients … may not decode a wire frame"), enforced by **Constraint 14**'s
   forbidden-identifier rules. *(Again not Constraint 20.)* The export's download goes through a
   new `Effect` variant and `runtime/effects.ts`, never a `Blob`/anchor in a component. Note what
   Constraint 14's rules actually cover — four identifiers, `localStorage` not among them
   (Constraint 3 above) — so this one is partly enforced and partly on the reviewer.
10. **Reuse before adding.** `formatDuration` (`ui/toolStats.ts`), `formatTokenCount`
    (`ui/heat.ts`), `argsSummary`/`truncateSummary`/`previewOf`/`isRecord`
    (`projection/tools.ts`), `sanitize` (`projection/sanitize.ts`), `.seq-tick-live`
    (`index.css`) and `AppState.tokens` all exist and are used as-is. A task that defines a second
    duration formatter or a second truncation budget has contradicted observability.md §4.4.
11. **Exclusive file ownership.** Each task's file list is exhaustive. A task that must touch a file
    another task owns stops and reports; the coordinator resequences. Two agents never hold
    `runtime/reducer.ts` at once.
12. **Timestamps are telemetry, not authority** (events-crate.md §5.1). No code in this plan may
    order, correlate or identify anything by `at`. `Seq` is the order; `at` is only ever a
    *duration input*, and a duration that comes out negative is clamped, counted and named
    (observability.md §4.8 state 5).

---

# Part I — the projection

## Task 1: `web/src/projection/trace.ts` — the fold

**Files:** `web/src/projection/trace.ts` (new), `web/src/projection/trace.test.ts` (new).

The whole of observability.md §3.2, §3.3's attribution ruling, §3.4 and §5, and nothing else.
`TraceLog` mirrors `ChatLog`'s shape and lifecycle: one mutator (`pushEvent`), in-place mutation of
its own arrays, and no knowledge of React, the store, or a session id.

Exports exactly the surface observability.md §5 names: `TraceLog`, `TraceAxis`, `TraceStats`,
`TraceTurn`, `TraceStep`, `TraceRow`, `TraceSpan`, `TraceTimeline`.

**This file also builds row text and the search index**, per §1.3's and §5's ruling: `rows()`
returns rows whose strings are already built with `argsSummary`/`truncateSummary`/`previewOf` and
already crossed `sanitize(_, "strict")`, and `search(query)` indexes those same strings. `ui/` may
import `projection/` for **types only** (Constraint 14's table; today's only such import is the
`import type` at `web/src/ui/ToolCard.tsx:35`), so building the strings in `ui/` would need a value
import that `check_boundaries.py` does not catch and the layer map does not permit. Task 4's
`ui/traceRows.ts` therefore decides presentation only.

**Six mechanisms this file must get right**, each named because each is a place the fold could
quietly become a guess — and the first three are places the first draft of this plan *did*:

- **Metric attribution by sample kind** (§3.3's ruling — read it before writing this, it is the
  mechanism the first draft of this plan got wrong). `Latency{TimeToFirstToken}` and
  `Latency{Request}` belong to the innermost open `StepStarted` … `StepEnded` bracket.
  `Latency{TurnTotal}` belongs to the innermost open **turn**, whose bracket runs `TurnStarted` …
  the *next* `TurnStarted` or the end of the log — **not** `TurnEnded`, because `core` appends
  `TurnTotal` *after* `TurnEnded` on every single turn (`crates/core/src/turn.rs:698-705`), so a
  `TurnEnded`-closed bracket would never hold one. `Tokens` and `CachePrefix` belong to the
  innermost open step, and to **session level** when none is open — which is the real case for
  preventive compaction (`turn.rs:549` runs the pass before `StepStarted` at `:557`) and for a
  manual `turn/compact` (`crates/server/src/dispatch.rs:3090`), both of which append a summarizer
  `Tokens` sample with no bracket at all. Session-level `Tokens` count toward `input`/`output` and
  toward the cache figure, are excluded from tok/s, and are counted in
  `sessionLevelTokenSamples` so §4.6's hover can say *"includes N summarizer requests"*.
  `unattributedMetric` counts only the **genuinely unplaceable**: a `Latency{Request}` or
  `Latency{TimeToFirstToken}` with no open step, or a `Latency{TurnTotal}` with no turn ever
  started. No production path produces one today, which is what makes a non-zero count worth
  surfacing.
- **The model interval, and why `Latency{Request}` is not it** (§3.2, §0.1 exception 2). `llmMs`
  sums `[RequestStarted.at, AssistantMessage.at]` — paired **sequentially inside the step bracket**,
  never by `StepId` alone, because a step that climbs the recovery ladder appends a second
  `RequestStarted`. `decodeMs` sums `AssistantMessage.at − (first StreamDelta of that request).at`.
  `stepMs` sums `Latency{Request}.ms` and is rendered as a **step** figure. A task that computes
  `decodeMs` as `Request.ms − TTFT.ms` has reintroduced the defect this spec exists to have caught.
- **Two `Tokens` samples in one step bracket** — a reactive `ContextOverflow` compaction
  (`turn.rs:862`) runs *inside* `run_step_with_recovery`, so its summarizer sample lands in the
  bracket and the re-issued request appends a second. **The tok/s gate takes the sample whose
  bracket also holds that request's `StreamDelta` + `AssistantMessage` pair — i.e. the last
  `Tokens` before `StepEnded`.** Both still count toward the token totals.
- **The cache three-state** (§3.4). `hit: false, break_reason: null` is `unreported` and counts
  toward neither numerator nor denominator; the count is carried as `unreportedRequests`.
  `cacheReported` is `false` when the session has no `Tokens` samples at all, or when every
  `CachePrefix` is unreported.
- **The union sweep** for `toolUnionMs` (§3.2's ruling), with `toolSumMs` computed alongside it — one
  pass over intervals sorted by start, the same shape deepseek's idle-compression sweep uses. Both
  numbers are kept; §4.6 decides which one the strip prints.

`spans(mode)` returns `null` — never an empty timeline — when no span survives, which is the honesty
state §4.8(1) renders.

**Tests first (layer 1, no DOM, hand-built `Event[]`):**
1. Each of §3.2's **fifteen** rows, one test apiece, against a canned two-turn burst — `llmMs` and
   `stepMs` are two of them and must come out **different** on a fixture with a tool call in it,
   which is the regression test for §0.1 exception 2.
2. `LLM time` excludes a request that failed (no `AssistantMessage` closes it) and the failed
   request's model span still exists, bounded by `RequestFailed.at`. A second test: a step holding
   `RequestStarted → RequestFailed → RequestStarted → AssistantMessage` (the recovery ladder)
   yields **two** model spans and one `llmMs` contribution.
3. `tool time` union **strictly less than** sum for two overlapping calls, and union == sum for two
   sequential ones. This layer is where the strict inequality is provable — the e2e (Task 9
   assertion 5) can only assert `union ≤ sum`, so the strict claim lives here or nowhere.
4. `tok/s` excludes a request missing any one of its inputs (`Tokens`, its first `StreamDelta`, its
   `AssistantMessage`), and the excluded count is reported. A separate test asserts `decodeMs` is
   computed from the two event stamps and **not** from `Request.ms − TTFT.ms`: a fixture whose step
   holds a long tool call must give the same `decodeMs` as one whose step holds none.
5. The cache three-state: a hit-bearing session, an all-attributed-miss session, an all-unreported
   session (→ `cacheReported: false`), and a mixed session (→ a percent **plus** a non-zero
   `unreportedRequests`).
6. **Attribution by kind, four tests, one per row of §3.3's ruling.** A `Latency{TurnTotal}` after
   `TurnEnded` (the shape *every* production turn has) is attributed to that turn and **the turn
   duration figure reads it** — `unattributedMetric` stays `0`. A `Tokens` sample before the first
   `StepStarted` of a turn (preventive compaction) lands at session level, counts toward
   `input`/`output`, is excluded from tok/s, and increments `sessionLevelTokenSamples`. A `Tokens`
   sample with no turn open at all (manual `turn/compact`) does the same. Two `Tokens` samples in
   one step bracket (reactive compaction) → tok/s uses the **last** one and both count toward the
   totals. A fifth, negative test: a `Latency{Request}` with no open step increments
   `unattributedMetric` and changes no figure — the only shape that still should.
7. A backwards clock (an event whose `at` precedes its opener's) clamps the span to zero width and
   increments `clockSkew` — it does not produce a negative duration and does not drop the row.
8. An in-flight request (a `RequestStarted` with no `AssistantMessage` and no `RequestFailed`)
   yields a live span with `durationMs: null`, and contributes to **no** footer figure.
9. **Idempotence:** replaying the identical `Event[]` through a fresh `TraceLog` yields a
   deep-equal `TraceStats` and an identical row list (web-client.md §4.6's claim, tested).
10. The `JournalEvent` total record's census matches `JOURNAL_KINDS` from `wire/generated/kinds.ts`.

**Done:** `npm --prefix web run check` green; `python3 scripts/check_boundaries.py` green; the file
imports nothing from `runtime/` or `ui/`.

---

## Task 2: `web/src/ui/traceFormat.ts` and the one new token

**Files:** `web/src/ui/traceFormat.ts` (new), `web/src/ui/traceFormat.test.ts` (new),
`web/src/index.css`.

The display half: turning Task 1's numbers into the sentences observability.md §4.6 specifies, and
adding the single token §4.3 needs.

- `traceStatsLine(stats): string | null` — the grouped, independently-gated line, `null` when every
  group gates out. It **calls** `formatDuration` (`ui/toolStats.ts`) and `formatTokenCount`
  (`ui/heat.ts`); it defines neither. The durations group has **three** independently-gated halves,
  not two — `steps {stepMs}` (§3.2's step-time row) and `LLM {llmMs}` are separate figures with
  separate labels, and printing one under the other's name is the defect §0.1 exception 2 records.
- `formatTokensPerSecond(tps): string` — one decimal below 10, whole at or above, deepseek's rule,
  cited.
- `formatCacheHitPercent(cacheRead, denominator): string | null` — §4.6's formatter. Exact `100`
  only when `cacheRead === denominator`; exact `0` only when `cacheRead === 0`; otherwise integer
  percent, escalating to one decimal when the integer would land on `100` or `0` without being one.
  **Integer arithmetic throughout** — no float touches the comparison, for
  `crates/core/src/compaction.rs` §2.4's stated reason.
- `traceFigureProvenance(figure, stats): string` — the hover sentence naming the sample count and
  the exclusions (§4.6's last paragraph).

`index.css` gains `--tint-steel: color-mix(in srgb, var(--steel) 14%, var(--surface-card))` in all
three theme blocks (`:root`, the `prefers-color-scheme: light` media block, and
`:root[data-theme="light"]` — the file's own "KEEP IN STEP" comment applies) plus its
`--color-tint-steel` entry in the `@theme` map. No other CSS in this task.

**Tests first:** a table per formatter, including both anti-rounding-lie boundaries (a ratio that
rounds to 100 but is not 100 → `99.7`-shaped; a ratio that rounds to 0 but is not 0 → `0.4`-shaped);
the gated-group table from §4.6 including the all-gated-out `null`; the provenance sentence naming
the right count for a partial session.

**Done:** `npm --prefix web run check` green; `python3 scripts/check_boundaries.py` green;
`constants.test.ts`'s provenance census still green.

---

# Part II — the pane

## Task 3: `web/src/ui/TraceTimeline.tsx` — the signature element

**Files:** `web/src/ui/TraceTimeline.tsx` (new), `web/src/ui/traceLanes.ts` (new),
`web/src/ui/traceLanes.test.ts` (new).

observability.md §4.3, and the layout constants are deepseek's, adopted verbatim with the citation
in the file header: lane pitch **14 px**, bar height **8 px**, min width **2 px**, per-side gap
`min(8% of own width, 1px)`, label gutter **44 px**, strip height **50 px**.

`traceLanes.ts` holds the pure half — which lane a span takes, which fill/border class, whether the
TTFT split draws and at what fraction, whether the approval split draws — as total functions the
test exercises directly, the split `ui/heat.ts` and `ui/Composer.tsx`'s `decideEnterAction` already
use. The `.tsx` file is markup and `style={{ '--trace-span-*': … }}` custom properties, exactly as
`ui/App.tsx` computes `gridTemplateColumns` inline (Tailwind v4 scans source text and cannot emit a
runtime-assembled class).

Load-bearing details, each a test:
- Settled spans: `--tint-steel`/`--steel` (model), `--tint-heat`/**`--rule-strong`** (tools — the
  ration, Constraint 5), `--surface-card`/`--rule-strong` (input — **not** `--surface-well`, which
  is the strip's own ground and would render the bar invisible against it, §4.3/§4.9). **Only**
  `data-live="true"` takes the `--heat` border and a full `--heat` fill, and it reuses
  `.seq-tick-live` verbatim rather than defining a second glow.
- The TTFT and approval splits are hard-stop gradients, and each **does not draw** unless its gate
  passes (both stamps present, ordered, finite). The TTFT split's fraction is
  `(first StreamDelta.at − RequestStarted.at) ÷ (AssistantMessage.at − RequestStarted.at)` — a
  fraction of the **model interval** (§3.2), never `TTFT.ms ÷ Request.ms`, whose denominator is the
  whole step.
- Errors override to `--bad` in both lanes; a `ToolCallSkipped` is a 2 px `--bad` marker carrying its
  `SyntheticReason`.
- The strip is `aria-hidden="true"` (§4.9) — the step list is the accessible representation.
- The strip scrolls inside its own `overflow-x: auto` container and never widens the page.

**Tests first:** the lane map is total over `TraceSpan["kind"]` (a `Record` whose missing and extra
keys are both `tsc` errors — **no `kinds.ts` census**, Constraint 6: `TraceSpan` is client-invented
and nothing generates an array to walk it against); width math for a three-span domain including the 2 px floor; the TTFT split's four gate
failures each yield no split; a live span carries `data-live` and no duration figure; `aria-hidden`
is present on the lane container.

**Done:** `npm --prefix web run check` green; `python3 scripts/check_boundaries.py` green.

---

## Task 4: the step list, the stats strip, and the pane that composes them

**Files:** `web/src/ui/TraceSteps.tsx` (new), `web/src/ui/TraceStats.tsx` (new),
`web/src/ui/TracePane.tsx` (new), `web/src/ui/traceRows.ts` (new),
`web/src/ui/traceRows.test.ts` (new).

observability.md §4.4, §4.5, §4.6, §4.7's button, §4.8's six sentences.

- **`TraceSteps`** — `role="list"` of `role="listitem"` rows, dispatched through a **total record**
  keyed by `TraceRow["kind"]` (Constraint 6 — the record, no `kinds.ts` census), each row carrying
  `data-seq` and `data-trace-row`, with the continuous `--rule` rail and the per-step dot in the
  gutter (`Step 3 of turn 2` on hover, clickable to select). **Row text arrives already built and
  already sanitized** from `TraceLog.rows()` (Task 1): `argsSummary`/`truncateSummary`/`previewOf`
  and `sanitize(_, "strict")` are called in `projection/trace.ts`, because Constraint 14 lets `ui/`
  import `projection/` for **types only** and today's sole such import is the `import type` at
  `ui/ToolCard.tsx:35`. This task imports the `TraceRow` **type** and renders it. An assistant row
  with no text reads `(tool call only)`. An empty cell reads `—`.
- **The search box** — one `<input type="search">`, whose matching is `TraceLog.search(query)`
  (Task 1): AND-of-substrings, case-folded, whitespace-split, over exactly the field list §4.5
  names and **not** over message prose — the same strings `rows()` built, indexed once rather than
  rebuilt here. This task owns the input, the debounce-free wiring, the filtering of the rendered
  list, and handing the matching `Seq` set up so the strip can dim non-matches. The empty-result
  state says what search covers.
- **`TraceStats`** — renders `traceStatsLine`, or nothing when it is `null`. Each figure carries
  `title` **and** `aria-describedby` (§4.9), `tnum`, and `data-trace-figure`.
- **`TracePane`** — composes strip + toolbar (three chips + search) + list + stats, plus the
  `Session log` button, which is props-in/callback-out and holds no state. The three chips are
  `<button aria-pressed>`; **Duration defaults on** (§4.2) and its state persists in `localStorage`
  through `ui/theme.ts:77-98`'s exact shape — a narrow storage interface defaulting to
  `window.localStorage`, `try/catch` on the read **and** on the write, falling back to the default
  on anything that throws, so a test hands it a plain in-memory fake. **Nothing mechanical enforces
  this** (Constraint 3): `FORBIDDEN_OUTSIDE_RUNTIME` does not list `localStorage`.
- **`traceRows.ts`** — the pure **presentation** decisions over an already-built `TraceRow`: which
  rail glyph, which fields render in which order, what an empty cell shows. It imports the
  `TraceRow` type and **nothing else** — no `projection/` value, no `runtime/` module. Tested
  directly.

**Tests first:** the row total record is exhaustive over `TraceRow["kind"]` (a `tsc` error on a
missing or extra key — no census, Constraint 6); each row kind's rendering including
`(tool call only)` and `—`; a `TraceRow` whose text already carries the sanitizer's escapes renders
them and does not re-sanitize (the U+202E and truncation-boundary cases are **Task 1's** tests, in
`trace.test.ts`, because that is where the strings are built); the search box filters the rendered
list for a matching `Seq` set and shows the empty state otherwise; each of §4.8's six sentences
rendered for its own state; the stats strip absent when every group gates out; the export button's
three states (idle / `aria-busy` / error notice).

**Done:** `npm --prefix web run check` green; `python3 scripts/check_boundaries.py` green;
`TracePane` imports no `runtime/` module other than `store.ts`.

---

# Part III — wiring

## Task 5: the runtime seam

**Files:** `web/src/runtime/reducer.ts`, `web/src/runtime/store.ts`, `web/src/runtime/effects.ts`,
`web/src/runtime/methods.ts`, `web/src/constants.ts`, `web/src/main.tsx`,
`web/src/notported/tables.ts`, plus the four sibling test files those already have.

Five edits, each small and each deliberate:

1. **`reducer.ts`** — `AppState.trace: TraceLog` beside `chat`, with the same doc about in-place
   mutation and `appliedCount`; `state.trace.pushEvent(event.event)` beside
   `state.chat.pushEvent(...)` in the `stream_event` case; `new TraceLog()` at the two sites
   `new ChatLog()` already appears (`initialState`, `installSessionForSwitch`) with the same
   stale-reading reason. Plus the `download_text` effect's emission for the export and the
   `log/events` paging chain (request → append page → request next → emit `download_text` on the last
   page), modelled on the existing `fetch_turn_diff` request chain.
2. **`effects.ts`** — `Effect` gains `{ type: "download_text"; filename; mimeType; text }` and
   `EffectContext` gains `downloadText`, dispatched through the existing `assertNever`-terminated
   switch. `main.tsx` wires it to the one `Blob`/`URL.createObjectURL`/anchor call site in the
   client, with the object URL revoked in a `finally`.
3. **`methods.ts`** — `log/events` moves `NEVER → SLOT_BOUND`, with the re-bucketing comment in the
   same shape `blob/put`/`blob/get`/`turn/compact` already carry: what the caller is, why it is not
   `CONTROL` (nothing on the server blocks waiting for a client to ask for a log page, so there is
   no deadlock for a bypass to solve), and that its capability, `Capability::EventStream`, is
   already served and already required by `stream/subscribe`. **The comment must also answer the
   reason the `NEVER` doc actually gives for `log/events`**, which is not `/export`'s: *"absent
   because spec §6.4 dropped them and cli-crate.md §4.1 keeps the REPL as the conformance tool."*
   observability.md §4.7 answers it in three parts — §6.4 dropped the three *inspectors* and the
   export is not one (no raw event is rendered; bytes go to a file); the REPL keeps the conformance
   job untouched; and `log/eventsBySeq` and `log/context` **stay `NEVER` with their reason
   unchanged**, which is what makes this one method's move a re-bucketing rather than an erosion.
   Rewrite the `NEVER` doc's clause accordingly, naming the two that stay. The partition invariants
   test is unchanged and must stay green.
4. **`constants.ts`** — `LOG_EXPORT_PAGE_SIZE` with a `PROVENANCE:` comment naming **500, from the
   TUI's own export loop** (`crates/tui/src/app.rs:918`'s local `let page_limit: u32 = 500`, whose
   own comment cites gateway-crate.md §12(e)'s worked example) — same artifact, same mechanism, same
   page size. And `DATA_ATTRIBUTES` gains **six** names, not one: `view`, `tracePane`, `traceLane`,
   `traceSpan`, `traceRow`, `traceFigure` (§4.1). In the same edit, the object's header sentence
   *"`ui/App.tsx` is the only place these are written to the DOM"* (`web/src/constants.ts:16-17`)
   is amended — five of the six are written by the trace's own components — to *"`ui/App.tsx`
   writes the shell-level attributes; a pane that owns its own subtree writes its own, and every
   name still lives here."* observability.md §12 Amendment 11; applied here rather than in Task 10
   because the sentence and the names must land together.
5. **`notported/tables.ts`** — `/export` moves `NOT_PORTED → PORTED` with observability.md §12
   Amendment 3's reasoning in the comment: the row's stated reason names `log/export`, which left
   the wire at gateway-crate.md §9, and the TUI's own `/export` has since paged `log/events`
   client-side. `TUI_SLASH_COMMANDS` is untouched, so the `Exclude`/`Record` proof must still
   compile with the row simply on the other side.

**Tests first:** the reducer resets `trace` on a session switch and does not on a reconnect (the
same pairing `chat` is already tested for); a `stream_event` applies to both projections and bumps
`appliedCount` once; the export chain emits exactly one `download_text` after the last page and none
before; `methods.test.ts`'s partition invariants and its "reaches every `SLOT_BOUND` member" walk
both still pass with `log/events` in the bucket; `tables.test.ts`'s runtime re-assertion still
passes with `/export` moved.

**Done:** `npm --prefix web run check` green; `python3 scripts/check_boundaries.py` green — in
particular `FORBIDDEN_OUTSIDE_RUNTIME` still passes, which is the real proof that the download lives
behind the effect seam.

---

## Task 6: the shell

**Files:** `web/src/ui/App.tsx`, `web/src/ui/StatusBar.tsx`, plus their two existing test files.

observability.md §4.1. `StatusBar` gains a two-item `role="tablist"` at its leading edge, before the
session title, with `role="tab"`/`aria-selected`/arrow-key navigation; `App.tsx` holds the
`view: "transcript" | "trace"` state beside the existing `activePanel`, stamps
`data-view` through `dataAttributesFor`, and renders `Transcript` or `TracePane` in the middle
column's body. The sidebar, the bench, the composer, the approval takeover and every breakpoint
behave exactly as they do today under both views.

`App.tsx` computes the trace pane's props once per render from state it already holds — a
`traceDataFor(state)` selector in the shape `benchDataFor` already has — so `TracePane` stays
props-in/callbacks-out and holds no store.

**Tests first:** the tab strip's roles and keyboard model; `data-view` reflects the selection;
switching views preserves the composer draft and the approval takeover (the same properties
`set_session_preserves_the_composer_draft` already pins for a session switch); the bench toggle and
both sheets behave identically under both views; at 600 px wide the trace pane renders and the page
does not scroll horizontally.

**Done:** `npm --prefix web run check` green; `python3 scripts/check_boundaries.py` green.

---

# Part IV — the fixture and the terminal

## Task 7: `scripted_daemon` learns to report usage and stream

**Files:** `crates/gateway/examples/scripted_daemon.rs`, `web/tests/plans/trace-session.json` (new).

The e2e in Task 9 needs metrics the example cannot currently produce. Today a plan can script
`usage_input` only; `step_script` hardcodes `output: 5`, `cache_read: 0`, `cache_write: 0`, and it
emits `ProviderEvent::BlockFinished` and never `ProviderEvent::Delta` — so `first_delta_at` is always
`None` in `crates/core/src/step.rs` and **no `TimeToFirstToken` latency is ever appended against this
daemon**. That is a fixture gap, not a client one, and it is what this task closes.

`StepSpec` gains four `#[serde(default)]` fields — `usage_output: Option<u64>`,
`usage_cache_read: Option<u64>`, `usage_cache_write: Option<u64>` and `deltas: Vec<String>` —
the first three folded into the existing `spec.usage_input.map(...)` construction so `usage` is
still `None` when no usage field is present at all, and so **every existing plan file parses and
behaves byte-identically** (the same backward-compatibility shape `usage_input` itself landed with
at compaction-plan.md Task 14). `deltas` are emitted as `ProviderEvent::Delta` events before the
step's `BlockFinished` blocks, so a scripted step produces real `StreamDelta` events, a real TTFT
and a real decode interval.

**And a fifth change, without which two of Task 9's assertions are unreachable: `cache` becomes
derived rather than hardcoded.** `scripted_daemon.rs:809-816` today sends
`cache: CacheObservation { hit: false, unreported: true }` on **every** `Finished`, wholly
independent of `usage`. On that path `attribute_cache_break` returns `None`
(`crates/providers/src/cache.rs:122-124`), so every `CachePrefix` on the wire is
`hit: false, break_reason: null` — observability.md §3.4 **state 1 for the whole session**, the
cache group never renders, and neither `cache 97%` nor the mixed case can appear however many usage
fields the plan sets.

**Ruling: derive it from the usage fields; do not add a fifth spec field.** The daemon's `cache` is
computed the way a real normalizer computes it (`crates/providers/src/normalize/openai.rs:574-598`,
whose logic this mirrors deliberately so the fixture cannot drift from the production shape):

```rust
// A plan that reports no usage at all reports no cache measurement either -- exactly what an
// endpoint with no `usage` object produces (`normalize/openai.rs:588-597`).
let cache = match &usage {
    None => CacheObservation { hit: false, unreported: true },
    Some(u) => CacheObservation { hit: u.cache_read > 0, unreported: false },
};
```

So a step with no `usage_*` fields keeps today's behaviour byte for byte (`unreported: true`); a
step with `usage_cache_read > 0` produces a **hit**; a step with usage and `usage_cache_read: 0`
produces an **attributed miss**. All three of §3.4's wire states become scriptable from the fields
a plan already writes, with **no fifth field to keep in sync** and no way to script a
usage/cache combination a real provider could not produce.

`web/tests/plans/trace-session.json` is the fixture Task 9 drives: three turns; a step with two
**parallel** tool calls; a step whose tool fails; a step with **no** `usage_*` fields at all (so the
"not reported" states are reachable); a step with `deltas` and full usage including
`usage_cache_read > 0` (so the cache figure prints a percent); a step with usage and
`usage_cache_read: 0` (the attributed miss, which is what makes the percent a *mixed* reading rather
than 100); and one approval, so the tool bar's wait split draws.

**Tests first:** a `#[test]` in the example's own test module (the file already has the harness
shape) asserting that a plan with no usage fields yields `usage: None` **and** `cache` unchanged at
`{ hit: false, unreported: true }`; that a plan with only `usage_input` yields the pre-existing
`output: 5 / 0 / 0` triple **unchanged**; that `usage_cache_read > 0` yields
`{ hit: true, unreported: false }` and `usage_cache_read: 0` with usage present yields
`{ hit: false, unreported: false }`; and that `deltas` produce `ProviderEvent::Delta` before
`BlockFinished` in event order.

**Done:** `cargo test -p hephaestus-gateway --example scripted_daemon` green. **No `--workspace`.**
`git diff --stat crates/` shows this one file. No `scripts/check_boundaries.py` edit — the example
stays inside the existing `DEV_ALLOWED["gateway"] = {"core"}` row.

*Corrected 2026-09-04 at Task 7's own execution, and it is a finding rather than a typo. This line
read `cargo test -p hephaestus-gateway`, which **never runs an example's tests**: Cargo builds
examples but does not harness them, so a Done line naming `-p hephaestus-gateway` would have gone
green with all six of this task's tests never executed. `--example scripted_daemon` is the
invocation that runs them, and CLAUDE.md's Commands block now carries the same correction. Second
finding from the same execution: this task's own prose said `scripted_daemon.rs` "already has the
harness shape" — **it had no `#[cfg(test)]` module at all**, and Task 7 created one.*

---

## Task 8: the TUI's stats line

**Files:** `crates/tui/src/trace_stats.rs` (new), `crates/tui/src/lib.rs` (one `mod` line),
`crates/tui/src/app.rs`, `crates/tui/src/screens/session.rs`.

observability.md §6. `trace_stats.rs` is the Rust twin of Task 1's fold, computing the same figures
from the events the TUI's `App` already receives, with inline `#[cfg(test)] mod tests` mirroring Task
1's test list figure for figure — deliberately, so the two implementations can be diffed by eye the
way `chat.rs`/`chat.ts` already are.

**`app.rs` is in this task's file list, and that is not an oversight to work around.** `App` keeps
**no raw event log** to fold after the fact: `crates/tui/src/app.rs:290-337` holds `transcript`
(rendered lines), `chat` (a `ChatLog`) and `tokens` (a `TokenTotals` fold), and `project_event`
(`app.rs:1230`) sees exactly one event at a time — the `Metric { Tokens }` accumulation there is the
precedent this follows. So the fold needs **a `TraceStats` field on `App` and one call in
`project_event`**, beside the `tokens` accumulation, and nothing else in that file. Constraint 11
(exclusive ownership) is satisfied because no other task in this plan touches `crates/tui/`; the
first draft of this plan omitted the file and would have made the task unrunnable as briefed.

The rendered line goes on the existing `/status` screen, in the same sentence shape §4.6 specifies,
with the same independent gating and the same "not reported" states.

`crates/tui/src/command.rs` is **not** touched: no `Command` variant is added, so
`TUI_SLASH_COMMANDS`, `web/src/notported/tui-commands.generated.ts` and
`crates/tui/tests/web_parity.rs` are all untouched. A task that adds a `/trace` command has
contradicted §6's ruling.

Integer arithmetic throughout, `u64`, saturating — the same rule
`crates/core/src/compaction.rs` §2.4 states and for the same reason.

**Tests first:** the same figure-by-figure table as Task 1 — including `step_ms` and `llm_ms` coming
out **different** on a fixture with a tool call in it (§0.1 exception 2), and the same attribution
rules by sample kind (§3.3), since a `TurnTotal` attributed positionally is as wrong in Rust as in
TypeScript — plus the three "not reported" states, plus a backwards-clock clamp, plus one test that
`App::project_event` feeds the fold (a scripted event sequence in, a non-default `TraceStats` out),
plus `crates/tui/tests/web_parity.rs` still green **unchanged**.

**Done:** `cargo test -p hephaestus-tui` green. **No `--workspace`.**

---

# Part V — proof and closure

## Task 9: the Playwright spec — written, not run

**Files:** `web/tests/e2e/trace.spec.ts` (new), `web/tests/e2e/coverage.spec.ts`.

Written to the same shape as every existing spec under `web/tests/e2e/` — a real `scripted_daemon`
subprocess, a real database, no mocks (web-client-plan.md **Constraint 24**, which is what the
suite starts and tears down; **Constraint 23** is the no-sleeps rule and binds here too, but it is
not the no-mocks one — a mis-citation in this plan's first draft) — driving Task 7's
`trace-session.json`:

1. Cold load → the tab strip is present with two tabs and `data-view="transcript"`.
2. Submit the plan's turns; click `Trace`; `data-view="trace"`.
3. The strip renders three lanes; the Tools lane holds two overlapping spans for the parallel step;
   the failed tool's span carries `data-trace-error="true"`.
4. The approval step's tool span carries the wait split.
5. Each footer figure's **text** is asserted, and the tool figure's union reading is
   **`union ≤ sum`** for the parallel step. *Deliberately not strict.* The two parallel calls in
   `trace-session.json` are speculation-safe (`read`/`grep`/`glob`) against a scripted daemon and
   settle in sub-millisecond time, so `union == sum == 0` is the honest expected outcome and a
   strict `<` here would be a test of the scheduler, not of the fold. **The strict inequality is
   pinned at layer 1** (Task 1 test 3), where two overlapping intervals are hand-built and the
   relation is a fact about the sweep. Making it strict at layer 3 would need a genuinely slow tool
   — `bash` — which the gate `Ask`s on and which would turn this assertion into an approval test.
   The substitution is recorded here rather than left as a flake somebody rediscovers, in the same
   shape web-client.md §10.4's flow-2 substitution takes.
   Also asserted, and this is the figure the §0.1 exception-2 defect would have broken: the **step**
   figure and the **LLM** figure read different values, with `steps > LLM`, on a fixture whose steps
   contain tool calls.
6. The no-usage step's presence makes `unreportedRequests` non-zero and the cache figure still prints
   a percent from the steps that did report — the mixed case, which is the one that would be a lie
   without §3.4.
7. Toggling **Duration** off changes span widths to equal and does not change the step list.
8. Toggling **Turns** and **Calls** collapses and expands the list and does not change the strip.
9. Search filters rows and dims non-matching spans; a query matching only message prose finds
   nothing, and the empty state says why.
10. `Session log ⤓` downloads a `.jsonl` whose first line decodes as an `Event` with `seq: 0`.
11. Switching back to `Transcript` preserves the transcript's scroll position and the composer draft.

`coverage.spec.ts` is updated in this task — **as bookkeeping, not as a repair.** The first draft of
this plan called it *"a red test somebody discovers"*; it is not, and the correction matters because
an implementer who expects red will go looking for a failure that never comes.
`web/tests/e2e/coverage.spec.ts:70-78`'s flow never opens the trace tab and never exports, so
`logged` contains no `log/*` method whatever this batch does: the `startsWith("log/")` loop stays
green because it is vacuous on that flow, and the `for (const method of NEVER)` loop merely **shrinks
by one** when `log/events` leaves the bucket. What this task changes is the *comment* — which
currently reads as a partition claim (*"Specifically: no `log/*` method"*) rather than as a
statement about this flow's reach — and it changes it to say which it is, so the next reader is not
misled the way this plan's first draft was. `reachableOnTheWire()` picks up `log/events`
automatically from Task 5's bucket move; no expected-set literal is edited.

> **This task does not run Playwright.** `npm --prefix web run e2e` is the coordinator's single run
> after the last task (Global Constraint 2), because it builds the web bundle and the
> `scripted_daemon` binary and then drives every spec in the suite — which is a batch gate, not a
> task gate.

**Done:** `npm --prefix web run check` green (which typechecks and lints the spec files);
`python3 scripts/check_boundaries.py` green.

---

## Task 10: documentation closure, the amendments, and the experiment record

**Files:** `docs/experiments/README.md`, `docs/design/gui.md`, `docs/design/web-client.md`,
`docs/design/core-crate.md`, `docs/design/gateway-crate.md`, `crates/events/src/metrics.rs`,
`docs/plans/ui-product-pass.md`, `web/src/ui/README.md`, `web/src/runtime/methods.ts`,
`CLAUDE.md`, `docs/design/observability.md`, `docs/plans/observability-plan.md`.

> **`crates/events/src/metrics.rs` is a docstring-only edit** (Amendment 9) and is the **one**
> exception to this plan's "no Rust change outside two named files" scope, declared here rather
> than discovered: it corrects `LatencyPhase::Request`'s doc from *"Total time for one provider
> request"* to what the code measures. It changes no behaviour, no variant and no constant, so
> `events::SCHEMA_VERSION` stays **+0** — but it **is** a non-zero line count in `crates/events`,
> and step 7's `git diff --stat` must therefore report `crates/events` as *"N lines, all
> `///` doc, Amendment 9"* rather than as zero. Saying so in advance is cheaper than explaining a
> surprised diff at closure. `web/src/runtime/methods.ts` appears here only for the `NEVER` doc's
> prose (Amendment 10); its bucket move is Task 5's and lands earlier.

1. **The experiments README row**, verbatim from observability.md §11, added to the table. Its
   **structural** half is answered by this task's own measurement; its **outcome** half is written as
   owed, with the pre-registered default of **removal** stated, exactly as the todo row does.
2. **`gui.md` §8 item 12** and **§7.5's fourth sentence** — observability.md §12 Amendments 1 and 2.
3. **`web-client.md` §6.6 and §8's fifth state** — Amendment 5. **§6.6, not §6.5**: `web-client.md`
   already has a `### 6.5 Visual identity (2026-08-30)` at `:1111`. And §8's own **opening
   sentence** — *"Four states this client must get right"* (`:1312`) — moves to **five** in the
   same edit, not just the list below it.
4. **`core-crate.md` §13's new Q** recording that `JournalEvent::ToolCallFinished`,
   `JournalEvent::RequestFinished` and `LatencyPhase::ToolExecution` are constructed only in
   `crates/events`' own tests, with §3.3's one-line repair — Amendment 6. **§13, not §10**: open
   questions are §13 (`core-crate.md:876`); §10 (`:777`) is "The system prompt and the `Preamble`".
   Placed beside **Q7** (`:950`), which already records a related instrumentation stretch.
4b. **`core-crate.md` §9's own sentence and `crates/events/src/metrics.rs:85`** — Amendment 9.
   §9 (`core-crate.md:771`) asserts *"`Latency` for `TimeToFirstToken`, `Request`, `ToolExecution`,
   `TurnTotal`"*, which §3.3 falsifies twice: `ToolExecution` has zero construction sites, and
   `Request` does not measure one provider request. Both that sentence and the `LatencyPhase::Request`
   docstring are corrected to say what the code does. **The append is not moved** — that is `core`'s
   change to make, recorded as the repair in observability.md §0.1 exception 2.
4c. **`web-client.md` §6.4's `/export` row and closing sentence, and §10.4's partition count** —
   Amendments 8 and 10. §6.4's row (`:1091`) carries the same stale ruling `notported/tables.ts`
   did, in stronger language, and Amendment 5 explicitly does not cover it; §6.4's closing sentence
   gains `log/events` entering the reachable set beside `log/append` leaving it; §10.4 is
   **re-counted from `methods.ts` as it stands** — `SLOT_BOUND` **fifteen**, `NEVER` **four** — for
   the fifth time and for the reason the second time gave.
4d. **`gateway-crate.md` §16 Q8 gains a second site** — Amendment 12: the browser export inherits
   the whole-buffer-in-memory cost and the uninterruptible wait, with less headroom and no Esc path.
   Q8 is **strengthened, not answered**; it stays the maintainer's.
5. **`ui-product-pass.md`'s palette table and `web/src/ui/README.md`'s tint section** gain
   `--tint-steel` — Amendment 4. (Task 2 added the CSS; this records the binding table.)
6. **`CLAUDE.md`'s deferred-capabilities paragraph** — Amendment 7, in the form the landed items use.
7. **The measurement, recorded either way.** Run and paste:
   `git diff --stat crates/ web/` for the whole batch, with the zero-line crates named individually;
   the version-constant table from observability.md §7 with each **+0** confirmed against the tree;
   the exception list's length (**must be 2** — per-tool-call execution time, and `Latency{Request}`
   measuring the step rather than the request); and **every falsified sub-prediction written up
   rather than smoothed over**, the way compaction's `gateway` +1 line, subagents' `cli` +9 and
   ctx-window's fixture census each were. The two predictions most likely to be wrong, named in
   advance so their falsification is cheap to record: `crates/tui` is predicted **non-zero** (Task 8,
   and now for a second reason — the `App` field and the `project_event` call site, not only
   `trace_stats.rs`), deliberately, because diffs.md and skills.md each predicted zero for this
   crate and were falsified; and `web/src/projection/chat.test.ts`'s by-value
   `HIDDEN_JOURNAL_COUNT` / `SHOWN_JOURNAL_COUNT` assertions are predicted **unchanged**, because
   this item moves no journal variant between the two buckets — a prediction that costs nothing to
   make and would otherwise be discovered as a red test.

   **The `git diff --stat` path list is the one observability.md §0.1 measurement 1 names**, twelve
   paths, so the two claims are checked once: `crates/events crates/protocol crates/core
   crates/server crates/providers crates/vcs crates/mcp crates/hooks crates/sandbox crates/tools
   crates/cli crates/gateway/src`. Every one is predicted **zero** except `crates/events`, whose
   Amendment 9 docstring edit is declared in this task's file-list note above — a non-zero line
   count with a zero version cost, which is exactly the distinction the measurement exists to make
   legible. `crates/tui/` and `crates/gateway/examples/` are outside the list because §7 names them
   as the two exceptions.

   **`coverage.spec.ts` is not among the predictions**, deliberately: Task 9 records why it stays
   green rather than turning red.

### Task 10's measurement, as run (2026-09-04)

Pasted rather than summarised, because a summarised measurement is an assertion.

```
$ git log --oneline 48a319e..HEAD
bdd57d1  Task 7  scripted_daemon: usage + deltas + derived cache
9bc2a87  Task 8  the TUI's stats line (crates/tui/src/trace_stats.rs)
b9b78dc  Tasks 5-6  the runtime seam and the shell
855c1e4  Tasks 3-4  the trace UI
233430c  Tasks 1-2  projection/trace.ts + ui/traceFormat.ts + --tint-steel

$ git diff --stat 48a319e..HEAD -- crates/events crates/protocol crates/core crates/server \
      crates/providers crates/vcs crates/mcp crates/hooks crates/sandbox crates/tools \
      crates/cli crates/gateway/src
(no output)

$ git diff --stat 48a319e -- <the same twelve paths>     # incl. Task 10's own working tree
 crates/events/src/metrics.rs | 11 ++++++++++-
 1 file changed, 10 insertions(+), 1 deletion(-)

  crates/events        10 lines, ALL `///` doc   (Amendment 9, declared in this task's file list)
  crates/protocol      0        crates/sandbox   0
  crates/core          0        crates/tools     0
  crates/server        0        crates/cli       0
  crates/providers     0        crates/gateway/src  0
  crates/vcs           0        crates/mcp       0        crates/hooks  0

$ git diff --stat 48a319e..HEAD -- crates/ web/          # the whole batch, exceptions included
 crates/gateway/examples/scripted_daemon.rs |  252 +++++-   (§7 exception 1 — an example)
 crates/tui/src/app.rs                      |   57 ++       (§7 exception 2 — crates/tui)
 crates/tui/src/lib.rs                      |    1 +
 crates/tui/src/screens/session.rs          |   15 +
 crates/tui/src/trace_stats.rs              | 1224 ++++++++++++++++++++++++++++
 web/  — 29 files                           | 5071 insertions, 65 deletions
 34 files changed, 6611 insertions(+), 74 deletions(-)
```

**The version table, each `+0` confirmed by reading the tree rather than by trusting the diff**
(the diff above already proves it for the ten of these that live under the twelve paths; the
constants are grepped anyway, because §7's table is a claim about values and not about line counts):

| Constant | §7 predicted | Measured at closure | Site |
|---|---|---|---|
| `events::SCHEMA_VERSION` | +0 | **6**, unchanged | `crates/events/src/lib.rs:89` |
| `JournalEvent::VARIANTS` | +0 | **34**, unchanged | `crates/events/src/journal.rs:399` |
| `SurfaceEvent::VARIANTS` | +0 | **5**, unchanged | `crates/events/src/surface.rs:34` |
| `protocol::PROTOCOL_VERSION` | +0 | **18**, unchanged — *the headline zero* | `crates/protocol/src/lib.rs:177` |
| `server::DB_SCHEMA_VERSION` | +0 | **2**, unchanged | `crates/server/src/schema.rs:21` |
| `Request::METHODS` | +0 | **22** entries, unchanged | `crates/protocol/src/request.rs:391` |
| `Response::VARIANTS` | +0 | **21**, unchanged | `crates/protocol/src/response.rs:349` |
| `Notification::METHODS` | +0 | **3**, unchanged | `crates/protocol/src/rpc.rs:189` |
| `Capability` arms | +0 | **12**, unchanged | `crates/protocol/src/rpc.rs:252-288` |
| `ErrorData::VARIANTS` | +0 | **17**, unchanged | `crates/protocol/src/error.rs:239` |
| `web/src/runtime/methods.ts` partition | 1 re-bucketed | `SLOT_BOUND` **15**, `CONTROL` **3**, `NEVER` **4**; sum **22** = `Request::METHODS` | `web/src/runtime/methods.ts` |

**The exception list is still exactly two** (§0.1): per-tool-call execution time, and
`Latency{Request}` measuring the step rather than the request. Nothing was added to it. **Four
implementation-level readings were recorded in code during Tasks 1-2 and are deliberately *not*
list entries**, because none of them substitutes for a missing measurement — they are choices about
folding events the log does carry: `Preamble` has no turn-scoped span home; a compacted row carries
the raw `ShadowCause` (its prose lives in `ui/`); `CachePrefix` and `Tokens` are paired by
co-occurrence within one bracket because no `StepId` is on `Metric`; and a `Latency{ToolExecution}`
sample, if one ever appeared, is counted as `unattributedMetric` rather than silently absorbed.
Naming the distinction is the point: a substitution changes what a figure *means*, a folding choice
does not.

**Every falsified or checked sub-prediction, written up rather than smoothed over.**

1. **`crates/tui` non-zero — HELD, and predicted in that direction on purpose.** +1297 lines
   (`trace_stats.rs`, one `mod` line, one `App` field, one `project_event` call site, one `/status`
   line). §7 predicted non-zero explicitly because diffs.md and skills.md each predicted *zero* for
   this crate and were falsified; making the prediction in the falsifying direction is what stopped
   it being a third surprise.
2. **`web/src/projection/chat.test.ts`'s by-value counts unchanged — HELD.**
   `HIDDEN_JOURNAL_COUNT` is **21** and `SHOWN_JOURNAL_COUNT` is **13** at `chat.test.ts:1054-1055`,
   and `git diff --stat 48a319e..HEAD -- web/src/projection/chat.test.ts` is empty. This item moves
   no journal variant between the two buckets. *A concurrent, separate hooks batch (cherry-picked
   the same day) does change these to 22/14; that change is **hooks Task 9's**, not this item's, and
   this prediction is about this item's own diff.*
3. **`scripted_daemon.rs` "already has the harness shape" — FALSE.** The file had **no
   `#[cfg(test)]` module at all**; Task 7 created one for its six tests. Task 7's Done line is
   corrected above with the second half of the same finding: `cargo test -p hephaestus-gateway`
   never runs an example's tests.
4. **"Tasks 5 and 6 are independently green" — FALSE, and they were landed as one batch.**
   `constants.ts`'s `DATA_ATTRIBUTES` +6 cannot land green without `App.tsx` explaining trace-pane
   ownership (Amendment 11's sentence and the attributes are one change), so the two tasks are not
   separable the way the plan implied.
5. **"§4.8 state 5's clock-skew formatter is Task 2's" — FALSE.** Tasks 3-4 found it homeless;
   `traceClockSkewSentence` landed in `ui/traceFormat.ts` in the Tasks 5-6 batch. Recorded because a
   formatter that arrives two tasks late is exactly the kind of drift a plan's file list is
   supposed to catch.
6. **"four sibling test files" — FALSE; the tree has six.** A count taken from the spec rather than
   from the tree, corrected at execution.
7. **One file outside the plan's file list was touched.** `web/src/ui/slashHelp.ts` keeps a total
   record keyed off `PORTED`, so moving `/export` `NOT_PORTED → PORTED` (Amendment 3, Task 5)
   forced one sentence there. Not a scope breach discovered late — a file list built from the spec's
   amendments that did not know about a downstream exhaustiveness record.
8. **`web/src/runtime/store.ts` needed no change** — the trace rides the existing
   `appliedCount` tick, which the plan predicted and which held.
9. **Amendment 10's `methods.ts` half had already landed** at Task 5 (the `NEVER` doc's answer and
   the two that stay named), so Task 10 applied only its `web-client.md` §10.4 half. Recorded so a
   reader does not read the amendment as half-applied.
10. **`TraceStats` (TUI, Task 8) is narrower than `TraceLog` (web)** — it carries no per-turn
    duration and no wait-split figure, aggregate only. That is §6's own scope read correctly, not a
    gap; recorded here because "the Rust twin of the web fold" would otherwise imply parity the
    §6 spec never claimed.
11. **`coverage.spec.ts` was deliberately not among the predictions** and is Task 9's to explain.
    Task 9's spec (`web/tests/e2e/trace.spec.ts`) is **written this batch but not yet run** —
    Playwright is the coordinator's single batch gate, after this task.

**What is still owed, and it is the half worth having.** The outcome hypothesis — *the maintainer
opens the trace tab unprompted during ordinary use, and at least once it changes what they do next*
— has no result and cannot get one from a test suite. Its pre-registered default is **removal**.

**Done:** every amendment applied; the README row present; the measurement pasted. **The
coordinator's batch gate follows this task and belongs to the coordinator, not to it:**
`cargo test --workspace`, `cargo clippy --all-targets -- -D warnings`,
`python3 scripts/check_boundaries.py`, `npm --prefix web run check`, `npm --prefix web run e2e` —
one run, one log.

---

## After Task 10

- `sh install.sh`, then drive the real product: open `hephaestus gui` against a live local model,
  run a turn with a real `bash` call and a real approval, open the trace tab in **both** themes at
  1440 px, 1000×700 and 600×800, and read the screenshots. Green tests are not product validation.
  Anything the screenshots show is fixed or recorded before handover.
- The **outcome** half of the experiment row stays owed. Its instrument is the maintainer's own use,
  and its pre-registered default is removal.

---

## Amendments this plan requires

Applied by Task 10 unless stated. **Numbers 1-12 are observability.md §12's own numbers**, so a
citation reads the same in both documents; anything this plan raises that the spec does not carry
is lettered `P*` instead of taking a number and colliding. (The first draft of this plan used `8`
for a plan-only item, which is now §12 Amendment 8 — a collision caught before either number was
cited anywhere.)

1. **`gui.md` §8 gains item 12** — the trace tab, behind its own spec. No renumbering.
2. **`gui.md` §7.5 gains a fourth "not added"** — no stats method, no telemetry endpoint, with
   observability.md §7.2's argument.
3. **`web/src/notported/tables.ts`'s `/export` row moves to `PORTED`** — applied by **Task 5**, not
   Task 10, because the code change and the table move must land together. Its stated reason is
   already stale: it names `log/export`, which left the protocol at gateway-crate.md §9, and the
   objection it raises (a client-supplied *server-side* path) does not apply to a browser download.
   **The staleness predates this item and is recorded as a finding.**
4. **`ui-product-pass.md`'s palette table and `web/src/ui/README.md` gain `--tint-steel`** — the CSS
   lands in Task 2, the binding table in Task 10. The table is described as binding value for value,
   so adding a token to it is an amendment.
5. **`web-client.md` §6 gains §6.6** — *not* §6.5, which is already "Visual identity (2026-08-30)"
   — **and §8 gains a fifth honest state, its opening "Four states" sentence moving to five with
   it.**
6. **`core-crate.md` §13 gains a Q** — *not* §10, which is "The system prompt and the `Preamble`" —
   recording the three declared-but-never-appended variants, beside Q7.
7. **`CLAUDE.md`'s deferred-capabilities paragraph gains the item.**
8. **`web-client.md` §6.4's `/export` row and its closing sentence.** The spec-level twin of
   Amendment 3, which Amendment 5 explicitly does not cover; plus `log/events` entering the
   reachable method set beside `log/append` leaving it.
9. **`crates/events/src/metrics.rs:85` and `core-crate.md:771` (§9)** — `LatencyPhase::Request`'s
   docstring and §9's `Latency` sentence say what the code measures. **Docstrings only; the append
   is not moved.** This is the one Rust file outside Tasks 7 and 8 that this plan touches, declared
   in Task 10's file list.
10. **`web/src/runtime/methods.ts`'s `NEVER` doc** (the reason it gives for `log/events`, answered
    on its own terms; the two that stay named) **and `web-client.md` §10.4's partition count**,
    re-counted from `methods.ts` as it stands: `SLOT_BOUND` fifteen, `NEVER` four.
11. **`web/src/constants.ts`'s `DATA_ATTRIBUTES` header sentence** — applied by **Task 5**, not
    Task 10, because the sentence and the six new names must land together.
12. **`gateway-crate.md` §16 Q8 gains a second site** — the browser export inherits the buffering
    and the uninterruptible wait; Q8 is strengthened, not answered.

**P1 — `web/tests/e2e/coverage.spec.ts`'s comment is updated** — applied by **Task 9**, in the same
batch as Task 5's bucket move. Plan-only; the spec carries no amendment for it. **Not** a red test:
that spec's flow reaches no `log/*` method either way, so the change is the comment's claim, not the
assertion's truth-value (Task 9 has the argument).

---

## Open questions this plan does not answer

Carried from observability.md §10, unchanged, with their defaults already ruled so no task is
blocked:

- **Q1** timeline zoom / drag-select — default: not in v1.
- **Q2** client fold vs server projection — default: client, permanently.
- **Q3** cost in currency — default: no; there is no price table and no design.md row for one.
- **Q4** OpenTelemetry export — default: no; codex's release-default vendor endpoint is the corpus's
  strongest argument against, not for.
- **Q5** cross-session aggregates — default: no.

And one this plan raises rather than the spec:

- **Q6 — does the TUI's stats fold want to be shared code?** Task 8 writes a Rust twin of Task 1's
  arithmetic, which is a second implementation of one specification, exactly as `chat.rs`/`chat.ts`
  already are. That duplication is deliberate and has a precedent, but it is duplication, and the
  moment a third client exists it becomes the wrong shape. **Default: two implementations, diffed by
  eye, each with its own test list.** *Trigger to reconsider: a third client, or a figure that comes
  out different in the two and is not caught by the paired test lists.*
