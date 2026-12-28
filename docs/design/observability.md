# Observability — the trace tab

> **December 2026 update for web and desktop.** The [worker measurements](verification.md#command-results-and-timing)
> supersede the original dispatch-to-result estimate in §0.1, §3.2 and §3.3.
> Trace uses the union of `ToolCallFinished` worker intervals for tool time.
> The hover shows the sum across concurrent calls. Approval has a separate
> duration, measured from the request to the decision. Inline calls without
> worker measurements use the elapsed interval after approval, or after
> dispatch if no approval was required. Skipped calls contribute no tool time.
> Step and turn totals still include waiting. A failed process marks its
> command failed even when the tool delivered its output successfully.

## Desktop request activity and diagnostics

The transcript measures elapsed time from `RequestStarted`. The first streamed
text, thinking or tool argument ends the wait. Human approval has its own
status. For a local Ollama profile on port 11434 the server samples
[Ollama's list of running models](https://docs.ollama.com/api/ps) during turn
setup and while waiting. An absent model yields “Waiting for Ollama to load
the model”. A resident model can still be preparing a response. An unknown
state gets the ordinary provider wait label. There is no percentage or ETA.
The observer uses a fixed loopback endpoint, sends no credentials, does not
follow redirects and runs independently of the provider request.

Protocol 32 carries temporary `turn/progress` observations. A model observation
applies only to its session, turn and request sequence, including retries of
the same step. Reconnecting clients receive current observations after the
event range. The [live file preview](diffs.md#desktop-amendment--live-workspace-preview)
uses this channel too. Durable timings still come from the event stream.

Trace indexes the full sanitized details of failed attempts, retry delays,
provider compatibility changes and recovery actions. The transcript uses
one temporary retry status and preserves terminal errors, missing-image
warnings and failed preview saves. Preview punctuation comes from the UI.
Character warnings use the original command and output, including omitted
lines. Opening a long result reveals its end without issuing another command.

The skill catalog and automatic verification instructions appear as searchable,
expandable setup rows in Trace. The projection identifies each by its origin and
prefix. Explicitly invoked skills, human messages and unfamiliar notices stay
in chat. Trace also holds tool call IDs and any approval IDs observed live.
Chat shows the decision in words. A decision applies only to the card still
at the front of the active session when the user answers. A delayed click on a
replaced card cannot authorize its successor.

## Original design

A second view beside the transcript that reads the session as *timing* rather than as prose: a
three-lane timeline strip over a chronological step list, with a footer stats line. Written
2026-09-04 against the maintainer's ask, verbatim:

> "Another feature we can add is the observability. I love deepseek harness's observability page,
> so cool. We should design a similar one for our framework."

Parent decision records: **docs/design.md 3.10** (*"Metrics are events in the same log (tokens,
cache hit/miss + break reason, latency, tool counts) + a replay runner"*) — this item is the
**reading half** of that row and of §5's cut-line item 8; **1.7** (additions earn their place);
**gui.md** §1.1 (the GUI is the primary human surface), §4.1 (the client projects), §8 (order of
work — this becomes item 12); **web-client.md** §3 (the generated type contract), §5 (state and
the chat projection), §8 (honest states), §9 (the parity tables);
**docs/plans/ui-product-pass.md** (the visual identity, binding, value for value);
**events-crate.md** §5.1 — the one sentence this whole document is built on and constrained by:

> **Wall-clock `Timestamp` is authority for nothing; it is telemetry.**

Form and closest precedent: [mcp.md](mcp.md) and [hooks.md](hooks.md) (§0 hypothesis, §2 corpus,
§7/§8 version accounting, §13/§10 open questions), and [diffs.md](diffs.md) for a client-facing
capability that reads what the log already holds.

Status: agreed, pre-implementation. Plan:
[docs/plans/observability-plan.md](../plans/observability-plan.md).

---

## 0. What this document decides, and what it does not

**Decides.** That the trace view is a **pure projection over the event stream the client already
receives**, in a new module `web/src/projection/trace.ts` with the same purity contract
`projection/chat.ts` has; where the tab sits in the three-column shell; what the three chips
(Duration / Turns / Calls) actually do; how the three-lane timeline strip is laid out and
coloured against the Ledger-and-the-Forge palette; every footer figure's **exact** derivation and
its error bar; what "Session log ⤓" downloads; the honesty state for each way a session can fail
to produce a number; the TUI counterpart, and why it is a stats line rather than a screen; and the
pre-registered version deltas.

**Does not decide.** Cost in currency (no price table exists in this repo, and design.md has no row
for one — §10 Q3). OpenTelemetry export (§10 Q4). A replay runner — design.md §5's cut-line item 8
names one and none exists; this item does not build it and does not pretend to. Cross-session
aggregates (claude-code's `/stats`, opencode's `opencode stats`) — §10 Q5. Any change to how the
harness *measures*: this document adds no measurement, it reads the ones `crates/core` already
takes.

**Not in scope, by ruling.** A task that seems to need one of these is a spec defect to raise, not
a scope to reinterpret:

- **No new protocol method, notification, capability, `ErrorData` variant, event variant, or
  version bump.** §7 is the accounting; §0.1 is the falsifiable form of it.
- **No new subscription, poll, or fetch on the hot path.** The client already subscribes
  `stream/subscribe { from_seq: 0 }` from genesis (`web/src/runtime/entry.ts`'s `FROM_GENESIS`),
  so every event the trace needs has already crossed the wire for the transcript's sake. The one
  request this item adds is the export's `log/events` paging, on an explicit click (§4.7).
- **No server-side stats projection.** deepseek needs two (`sessionStats`, `tokenUsage`) plus a
  checkpoint cache; §2.5 argues why we need neither.
- **No second event log, no telemetry store, no metrics sidecar.**

---

### 0.1 The hypothesis, and what would falsify it

design.md 1.7 makes every capability beyond the v1 cut-line an experiment with a written
hypothesis. gui.md §0 inverted the TUI's "no changes needed" into "the changes are the ones we
named in advance." This item can afford the *stronger* form, because the measurement events already
exist and were designed for exactly this (design.md 3.10):

> **Hypothesis.** Every figure on the trace tab — the timeline's every bar, the step list's every
> row, and each of the footer's nine figures — is a **pure projection over the journal the client
> already receives**, with **zero** new wire fields, methods, notifications, capabilities, event
> variants, or version bumps. The client-side trace projection is testable exactly the way
> `projection/chat.ts` is: a hand-built `Event[]` in, a value out, no DOM.
>
> **The pre-registered exception list has exactly two items**, and the second was found by an
> adversarial read of `crates/core` against the first draft of this spec rather than by writing
> the client. Both are substitutions, both are signed, both are on the surface.
>
> **Exception 1 — per-tool-call execution time is not measured on the wire.**
> `JournalEvent::ToolCallFinished { call, duration_ms }` and
> `LatencyPhase::ToolExecution` are both declared in the vocabulary and **never appended by any
> production code path** (§3.3). The trace substitutes
> `ToolResult.at − ToolCallDispatched.at`, which the chat projection already computes
> (`ToolCard.durationMs`), and which carries two documented, signed errors: it is a **lower bound**
> for the three speculation-safe tools (`read`/`grep`/`glob`, whose execution starts before the
> dispatch is logged) and an **over-count** for any call that waited on an approval. Both are
> stated on the surface, not hidden.
>
> **Exception 2 — `Latency{Request}` does not measure a provider request; it measures the whole
> step.** `crates/events/src/metrics.rs:85` documents `LatencyPhase::Request` as *"Total time for
> one provider request"* and `docs/design/core-crate.md:771` repeats the claim. Neither is true.
> `crates/core/src/step.rs:243` takes `started_at` before the stream, but the matching
> `finished_at` (`step.rs:618`) is taken **after** the `if !invalidated { … }` block at
> `step.rs:420-565` — which runs `orchestrator::gate` (blocking on the human `Approver`),
> `dispatch::join_and_record`/`run_delegated` for every call, the `unresolved` fallbacks, and the
> whole `PostToolUse` hook loop. So `Latency{Request}.ms` contains every tool call's execution
> time, every approval wait, and every hook in that step. The trace therefore **does not use it**
> for any model figure: it derives the model interval from `[RequestStarted.at,
> AssistantMessage.at]` and the decode interval from the first `StreamDelta` (§3.2), both of which
> are exact and both of which are already in the log. `Latency{Request}` is kept and rendered — as
> a **step** figure, under a name that says so. The cheapest honest repair, recorded so a later
> item does not have to rediscover it: **move the `finished_at`/`Latency{Request}` append to
> immediately after the `AssistantMessage` append (`step.rs:403-412`), before the tool batch** —
> one statement moved, `SCHEMA_VERSION` **+0**, `PROTOCOL_VERSION` **+0** — or, if the step total
> is wanted too, add a second `LatencyPhase` arm for it, which **does** cost a `SCHEMA_VERSION`
> bump and is therefore the more expensive of the two. Amending the two docstrings is §12
> Amendment 9; **this item does not move the append**, because §7's whole claim is that
> `crates/core` changes by zero lines.
>
> **Measurement.**
> 1. `git diff --stat crates/events crates/protocol crates/core crates/server crates/providers
>    crates/vcs crates/mcp crates/hooks crates/sandbox crates/tools crates/cli crates/gateway/src`
>    shows **zero lines** from this item — the twelve paths §7's last row names, so the two are one
>    claim checked one way. (`crates/gateway/examples/` and `crates/tui/` are the two named
>    exceptions, §7, and are deliberately outside that path list.)
> 2. `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION`, `server::DB_SCHEMA_VERSION`,
>    `Request::METHODS`, `Response::VARIANTS`, `Notification::METHODS`, `Capability` arms,
>    `ErrorData::VARIANTS`, `SurfaceEvent::VARIANTS`, `JournalEvent::VARIANTS` — every one **+0**.
> 3. Every footer figure has a layer-1 test that computes it from a hand-built `Event[]` and a
>    Playwright assertion that reads the same number off the DOM against a real daemon. A figure
>    that exists only in one of those two places is not shipped.
> 4. The exception list above stays at **two** items. A third thing the tab turns out to need is a
>    recorded gap, written up before it is implemented, the way tui-crate.md §12 records Q5/Q6.
>    Two is the number this spec ships with, and it is a result rather than a failure to hide: the
>    first exception was found by grepping the vocabulary for variants nothing constructs, the
>    second by reading `step.rs`'s control flow against its own docstring. Both are instrumentation
>    findings about `core` that a client-side spec had no obligation to find, and both are filed
>    against `core` (§12 Amendments 6 and 9) rather than worked around silently.
>
> **Known before starting.** `web/src/runtime/methods.ts`'s partition moves **one** method,
> `log/events`, from `NEVER` to `SLOT_BOUND` for the export (§4.7) — the exact shape `blob/put`,
> `blob/get` and `turn/compact` each already went through, and a deliberate bucket re-decision
> rather than an unbucketed addition. And `web/src/notported/tables.ts`'s `/export` row moves from
> `NOT_PORTED` to `PORTED`, because its stated reason is **already stale** (§12 Amendment 3).

**Why this hypothesis is worth running even though it looks easy.** Because the corpus says the
easy version does not exist. Of the four harnesses surveyed in §2, **not one** has a per-step
timing view; three of them render durations inline in the transcript and stop. deepseek has the
view and pays for it with two durable server-side projection units and a checkpoint cache. If a
client-side fold over an append-only log gets the same page for nothing, that is a result about
event sourcing, not a UI feature — and it is the concrete cash-out of design.md's own claim that
"metrics are events in the same log."

---

## 1. Where the code lives

### 1.1 The candidates, against the layer map

`scripts/check_boundaries.py`'s `WEB_LAYERS` is `wire → projection → runtime → ui`, and
Constraint 14 narrows `ui/`'s reach into `runtime/` to `store.ts` alone
(`UI_RUNTIME_ALLOWED_MODULES = {"store"}`).

| Candidate | Verdict |
|---|---|
| **`web/src/projection/trace.ts`, a second fold beside `chat.ts`** | **Chosen.** The trace answers a different question over the same stream, so it is a different projection, not a widening of `ChatLog`. `chat.ts` is already ~1,290 lines and drops (`"hidden"`) every event the trace is built from — `metric`, `step_started`, `step_ended`, `turn_started`, `tool_call_dispatched`. Two folds over one stream is the shape this repo's own architecture sentence describes: *"a different projection, or a different event, over the same log."* |
| Widen `ChatLog` with timing fields | **Rejected.** It would make one class carry two unrelated retention policies (the chat log keeps text; the trace keeps intervals and drops text), and `ChatLog`'s three sanctioned in-place mutations (web-client.md §5.3) would become six. |
| A server-side projection answering a new method | **Rejected**, and this is the load-bearing rejection. It is deepseek's design (§2.5) and it costs a method, a `Response` variant, a capability, a `stateVersion`, and a checkpoint cache. gui.md §4.1 already ruled the opposite direction — *"the client projects; the server streams raw events"* — and the whole point of this item is that the ruling pays off here without an exception. |
| A `crates/` module computing stats for both clients | **Rejected.** `events` may not know about presentation; `core` holds no `EventLog`; `server` would then owe the number to a method. The TUI's own stats line (§6) is a small Rust twin of the same arithmetic with its own test, which is cheaper than a shared crate and is what `chat.rs`/`chat.ts` already do for the transcript. |

### 1.2 What this is not

- **Not a debugger.** No raw-event inspector, no frame log, no request-body view. The TUI keeps
  `/wire`, `/log`, `/seq` and `/context`, and `web-client.md` §9 keeps all four `NOT_PORTED` with
  the reason unchanged: *the REPL is the conformance tool* (cli-crate.md §4.1). The trace tab is an
  instrument, not an inspector — it answers *how long, how many, how much*, never *what exactly was
  on the wire*. The export (§4.7) is the escape hatch for the latter, and it hands the bytes to a
  file rather than rendering them.
- **Not a second transcript.** No message bodies, no markdown, no images. The step list's rows are
  one truncated line each, built with the *existing* `argsSummary`/`truncateSummary`
  (`web/src/projection/tools.ts`), so a reader who wants the content clicks through to the
  transcript.
- **Not a profiler.** It reports what the harness measured. It does not sample, instrument, or
  attribute time to anything the log does not already name.

### 1.3 Module map

```
web/src/projection/trace.ts     pure fold: TraceLog, spans, stats, ROW TEXT, search index  (no DOM, no IO)
web/src/ui/traceFormat.ts       display strings: durations, tok/s, the cache percent (pure, ui/-side)
web/src/ui/traceLanes.ts        pure: which lane, which fill/border, whether a split draws
web/src/ui/traceRows.ts         pure: per-row PRESENTATION only — rail glyph, empty cell, field order
web/src/ui/TraceTimeline.tsx    the three-lane strip
web/src/ui/TraceSteps.tsx       the step list + its search box
web/src/ui/TraceStats.tsx       the footer stats strip
web/src/ui/TracePane.tsx        composes the three + the export button
crates/tui/src/trace_stats.rs   the Rust twin of the stats fold (§6)
```

**Eight modules under `web/src/`, four of them pure and separately tested** — the count §7's
`web/` row carries and the plan's Tasks 1-4 create, reconciled here so the map and the plan cannot
drift apart.

> **Ruling: row *text* is built in `projection/trace.ts`, not in `ui/`.** Constraint 14's table
> lets `ui/` import `projection/` for **types only**, and today the client's sole `ui/`→
> `projection/` import is exactly that — an `import type` in `ui/ToolCard.tsx:35`, with the
> `sanitize` *value* re-exported through `runtime/store.ts` instead. `check_boundaries.py` does not
> mechanically enforce types-only, so a value import of `argsSummary`/`truncateSummary`/`previewOf`
> from `ui/traceRows.ts` would pass the check and still be the first breach of a documented rule.
> So `TraceRow` arrives at `ui/` with its strings already built and already sanitized;
> `ui/traceRows.ts` decides only what a row *looks* like, and imports nothing but the `TraceRow`
> type.

`traceFormat.ts` lives in `ui/`, not `projection/`, for the reason `ui/toolStats.ts`'s own header
already gives: *"turning a millisecond count into `2m21s` is a display concern, not a fact about
the log."* It **reuses** `toolStats.ts`'s `formatDuration` and `heat.ts`'s `formatTokenCount`
rather than defining new ones.

---

## 2. Corpus survey

### 2.1 The table

| Harness | Per-session cost/timing surface | A per-step timing view? | Structured export | Per-step timestamps persisted |
|---|---|---|---|---|
| **deepseek-harness** | A footer stats strip on the composer dock, under both tabs | **Yes — the only one.** `轨迹` tab: three-lane timeline + step list | `GET /api/session.export` → streamed ZIP of raw JSONL + attachments, byte-identical to the durable store, **no manifest, no derived stats** | Yes: `stepStartTime`, `firstTokenTime`, `tool/call.time`, `tool/result.callTime` |
| **claude-code** | `/usage` (with `/cost` and `/stats` as aliases into its tabs), `/context`, and a JSON-fed `statusline` script | **None.** Inline per-tool elapsed counters and an end-of-turn duration line (`✻ Sautéed for 23s`) | OpenTelemetry spans + metrics + logs, opt-in; `--output-format stream-json` carries `total_cost_usd` | JSONL at `transcript_path`; timestamps exist (a `/stats` crash on malformed ones proves it), schema not in the corpus. `PostToolUse` hooks receive `duration_ms` |
| **codex** | `/status` (token usage, context window, rate limits, credits), `/usage`, `/statusline` | **None.** `✓ • 1.4s` per exec cell | OTel, **on by default in release** to `ab.chatgpt.com`; ~20 `*_duration_ms` metrics incl. TTFT/TBT and `codex.turn.cost_microusd` | **Yes, and deliberately**: `RolloutLine.timestamp` (RFC3339) on every line, and `EventMsg::TokenCount` is explicitly persisted, so per-turn cost-over-time is reconstructible offline with `jq` |
| **opencode** | A sidebar "Context" panel (tokens, % used, spend); `opencode stats` for cross-session | **None.** Its `*timeline*` files are the message scroll, not a timing view | `opencode export [sessionID] --sanitize` → JSON; OTel logs+traces, no metrics | Yes: `part.time.{start,end}`, epoch ms from `Date.now()` — **wall clock, not monotonic** |

**Three findings worth carrying, each with a consequence here.**

1. **A per-step timing view is unclaimed ground.** Three of four harnesses render durations inline
   and stop; only deepseek built the view. That is the honest reason this item is worth doing and
   is also why §0.1's hypothesis is about *cost*, not about novelty: the interesting claim is not
   "we can draw bars", it is "an append-only log makes the bars free".
2. **codex persists usage into the timestamped log itself.** So does this repo, and has since
   design.md 3.10 — `JournalEvent::Metric` is an ordinary log row with an ordinary `at`. That is
   the property both codex and this repo have and the other two do not, and it is what makes §3
   possible at all.
3. **claude-code times turns with a monotonic clock**, after shipping negative durations from a
   clock adjustment (`CHANGELOG.md:865`). This repo cannot copy that — `Clock` is injected and
   `Timestamp` is wall-clock epoch ms by construction (`crates/events/src/ids.rs`) — so §4.8's
   honesty rules handle a negative interval explicitly rather than by hoping. opencode has the
   same exposure and has not fixed it.

### 2.2 deepseek-harness, read against the maintainer's screenshot — three corrections

The screenshot was read carefully and two of its readings are wrong about the code. Recorded here
so the design copies the mechanism rather than the appearance.

**(a) Duration / Turns / Calls are not three view modes.** They are three independent toggle
buttons in one toolbar (`packages/client/ui-trajectory/src/client/TrajectoryToolbar.tsx`), each
with its own `aria-pressed`:

- **Duration** (`toolbar.useActualDuration`) — *timeline only.* Switches the axis between
  `sequence` (every record occupies one equal-width ordinal slot, real time discarded) and
  recorded duration. Persisted browser-wide (`dsh.trajectory.duration`). **Default off**, i.e. the
  shipped default axis is ordinal, not time.
- **Turns** (`toolbar.collapseTurns`) — *step list only.* Collapses every turn holding more than
  one non-system, non-`requestOnly` record.
- **Calls** (`toolbar.collapseCalls`) — *step list only.* Collapses the tool rows nested under each
  assistant record that is followed by one.

There is a **fourth toggle, `hidden` in the shipped markup**: "Actual time" (实际时间), which
selects idle-compressed versus full wall-clock. `timelineMode` composes the two booleans into four
modes, of which only two are reachable.

**(b) The footer stats line is not part of the trace tab.** It registers on the
`conversation.composer.dock` slot (`ui-chat/src/client/apply.ts`), so it renders under *both* tabs,
below the composer. Its own comment states the placement rule this design adopts verbatim:

> *"Context occupancy deliberately lives on the composer's ContextMeter ring, not here — one home
> per fact."*

**(c) There is no `todo_write` row type in the trajectory ledger.** `TrajectoryCellKind` is a closed
seven: `system | user | context | compacted | message | tool | subtool`. `todo_write` gets a custom
row only in the *chat* view, through a different slot (`tool.call.toolview`); the trajectory list
renders every tool identically as name + args + `→` + result.

### 2.3 The timeline, exactly as deepseek builds it

`packages/client/ui-trajectory/src/client/timeline.ts`. Lanes are assigned by cell kind, hard-coded:

```ts
function laneFor(kind: TrajectoryCellKind): number {
  if (kind === 'tool' || kind === 'subtool') return 2
  if (kind === 'message' || kind === 'compacted') return 1
  return 0
}
```

so lane 0 = Input (`system`/`user`/`context`), lane 1 = Model, lane 2 = Tools. Each span's range
comes from **real wall-clock epoch-ms stamps**, never from accumulated durations:

```ts
function cellRange(cell: TrajectoryCellProps): TrajectoryTimeRange | null {
  if (!finite(cell.startedAt)) return null
  const durationMs = finite(cell.timeSeconds) ? Math.max(0, cell.timeSeconds * 1_000) : 0
  return { start: cell.startedAt, end: cell.startedAt + durationMs }
}
```

**A cell with no `startedAt` is dropped from the timed timeline entirely** — which is exactly why
deepseek's default axis is ordinal: its cells often lack one. Ours never do (§3.1), which is the
one place this design deliberately diverges (§4.2).

Width is a plain fraction of the full domain with a CSS floor, and the layout constants are worth
copying because they are the difference between a strip that reads and one that does not:

```css
.plot  { grid-template-columns: 44px minmax(0, 1fr); height: 50px; }
.span  { top: calc(var(--trajectory-span-lane) * 14px);
         left: calc(var(--trajectory-span-left) + var(--trajectory-span-gap));
         width: max(2px, calc(var(--trajectory-span-width)
                              - var(--trajectory-span-gap) - var(--trajectory-span-gap)));
         height: 8px; min-width: 2px; border-radius: 1px; }
```
```tsx
'--trajectory-span-gap': `min(${widthPercent * 0.08}%, 1px)`,
```

Lane pitch **14 px**, bar height **8 px**, min bar width **2 px**, per-side gap
**`min(8% of own width, 1px)`**, label gutter **44 px**, strip height **50 px**.

And the one detail that makes the Model lane informative rather than decorative: the assistant bar
is **split internally into TTFT and decoding** by a hard-stop gradient at
`ttftMs / (ttftMs + decodingMs)`, with the TTFT half mixed 54 % toward the page background. The
split is gated hard — `timingRecorded !== true`, or any non-finite stamp, or `first < start`, or
`completed < first`, and the split simply does not draw.

### 2.4 deepseek's stats fold, figure by figure

The authoritative source is a **durable server-side projection**,
`packages/session/session-stats/src/projection.ts` (`stateVersion: 1`), with a *window-scoped*
client fold (`deriveStats`) as a fallback that the code's own comment admits is not numerically
equivalent on a paged session.

| Figure | deepseek's derivation |
|---|---|
| 轮 turns | `turns + 1` at `step/end` when `lastTurn !== event.data.turn` — distinct turn numbers seen at a **closed** step. A turn with no closed step is uncounted |
| 步 steps | `steps + 1` per **`step/end`** — deliberately not per assistant message, so failed/cancelled/max-token steps count |
| LLM time | `Σ max(0, assistant/message.time − step/start.time)`, matched by `(turn, step)`. A cancelled step contributes 0 |
| 工具调用 tool time | `Σ max(0, tool/result.time − tool/call.time)` paired by `callId`. **Concurrent calls are summed, not unioned** — parallel tools inflate the figure. Unmatched calls are dropped at `turn/end` |
| 首 token 平均 | `ttftMs / ttftSteps`, a plain **mean** (not a median), where `ttftMs += max(0, firstTokenTime − stepStartTime)` only for steps that assembled a message *and* saw a non-empty first delta |
| tok/s | `decodeTokens / (decodeMs / 1000)` where `decodeMs += completedTime − firstTokenTime`. **Not** output ÷ request duration and **not** over session wall clock: it is output tokens over **decode time only**, TTFT excluded, tool time excluded, idle excluded |
| 缓存命中 % | `cacheReadTokens / (uncachedInputTokens + cacheReadTokens + cacheWriteTokens)` — the three disjoint prompt-side billing buckets |
| 输入 tok | the same three-bucket sum (`billedInputTokens`) |
| 输出 tok | `usage.outputTokens` |

Two mechanisms are worth stealing outright:

- **The anti-rounding-lie percent.** `formatCacheHitPercent` refuses to print `100` unless
  `promptTokens − cacheReadTokens === 0`, and escalates decimal places until the figure
  distinguishes itself from a true 100 (`99.9…8`). The rounding itself is exact integer arithmetic
  — a binary search over percent units — so no float drift can produce a `100` the tokens do not
  support. This is `Enforcement::Unenforced`'s doctrine applied to a percentage.
- **Independent group gating.** Each stats group is emitted only if its own precondition holds
  (`steps > 0`, `llmMs > 0`, `toolMs > 0`, `ttftSteps > 0`, `decodeMs > 0`), the groups are joined
  with ` | `, and `if (groups.length === 0) return null` unmounts the whole strip. Shipped
  snapshots show real partial lines in the wild — a cancelled turn renders
  `1 turns · 1 steps LLM {d} TTFT avg {d}` with no throughput and no token groups at all.

### 2.5 What deepseek needs that we will not

deepseek's footer rides two **named session projection units** served through
`@deepseek-ai/dsh-session-projection` — `sessionStats` (`stateVersion: 1`) and `tokenUsage`
(`stateVersion: 2`) — behind a `session-projection-cache` package that stores per-unit checkpoints
"so cold reads skip full log loads". If a deployment does not compose `sessionStats`, the footer
silently degrades to a *window-scoped* fold over paged-in nodes; if it does not compose
`tokenUsage`, the cache and token groups vanish.

**We need neither, and the reason is structural rather than clever.** This client subscribes
`stream/subscribe { from_seq: 0 }` from genesis on entry and on every session switch
(`web/src/runtime/entry.ts`'s `FROM_GENESIS`, `web/src/runtime/reducer.ts`'s switch/new/resume
chains), and on reconnect it resubscribes from `highestSeqSeen + 1`. So the browser has **already
seen every event of the open session**, from the `Preamble` forward, before the trace tab is opened
— there is no paging window to be scoped to, no cold read to checkpoint, and no half of the log the
client cannot see. deepseek's checkpoint cache exists to answer a question our fan-out already
answered.

The honest cost of that difference is named rather than glossed: our fold is **per attached
client** and lives only as long as the tab, whereas deepseek's is computed once and shared. For a
single-developer local harness with one turn at a time server-wide (gui.md §3.6) that is the right
trade; the trigger that would reverse it is §10 Q2.

---

## 3. What the log already answers

### 3.1 The events, and the one field that makes this possible

Every row in a Hephaestus log is an `Event { seq, session, at, body }`
(`crates/events/src/event.rs`), and **`at` is present on every one of them** — a caller-supplied
epoch-millisecond `Timestamp`, emitted to TypeScript as a plain `number`. There is no event without
a timestamp, and therefore no equivalent of deepseek's "cell with no `startedAt`, dropped from the
timeline". That single fact is why §4.2 can default the Duration chip **on** where deepseek defaults
it off.

**Two clocks stamp `at`, and the seam is named rather than glossed.** Everything `core` and the
dispatch thread append is stamped by the injected `CoreClock` — whose own doc
(`crates/server/src/dispatch.rs:1262-1265`) says the store's clock *"only stamps session
bookkeeping columns, never `EventDraft::at`"*. That sentence has exactly one counterexample, and
it is the first event of every session: `SessionStore::create_session` mints `SessionStarted` at
`Seq(0)` with `Timestamp(self.clock.now_ms())` from **`SessionStore`'s own** clock
(`crates/server/src/store.rs:678-694`). Both are `SystemClock` in production, so every interval in
this document is comparable — but the claim is "two wall clocks that happen to be the same clock",
not "one clock", and a fixture that injects a fake `CoreClock` without also faking the store's
will see `Seq(0)` from a different origin. Nothing in §3.2 measures across that seam (no figure
uses `SessionStarted.at`), which is why the seam is recorded here rather than handled.

The events the trace folds, all of them already on the wire and already dispatched through
`chat.ts`'s total `JournalEvent` record. **They are not all `"hidden"`** — that claim was wrong and
is corrected here: `turn_started`, `step_started`, `step_ended`, `tool_call_dispatched`,
`tool_call_skipped`, `approval_requested`, `approval_decided`, `compaction_completed` and `metric`
are `"hidden"`, while `turn_ended`, `request_started`, `request_failed`, `stream_delta`,
`compaction_started` and `compaction_rejected` are `"shown"`
(`web/src/projection/chat.ts:466-490`). §1.1's narrower claim — that `chat.ts` drops *the five
events the trace is mostly built from* — is the true one, and the trace's independence from
`chat.ts` does not rest on the bucket either way: `TraceLog` folds the raw `Event` stream, not
`ChatLog`'s output.

| Event | Carries | The trace reads |
|---|---|---|
| `TurnStarted { turn, trigger }` | `TurnId` | turn boundaries, turn count, the trigger label |
| `TurnEnded { turn, reason }` | `TurnEndReason` | turn end, and whether it completed |
| `Metric { Latency { TurnTotal, ms } }` | — | appended immediately after `TurnEnded` (`crates/core/src/turn.rs`) — the turn's own measured duration |
| `StepStarted { step }` / `StepEnded { step }` | `StepId = { turn, step }` | the step bracket, and the step count |
| `RequestStarted { step, model, prefix_digest, params_digest }` | `StepId` | **the model bar's start**, at the event's own `at` (`crates/core/src/step.rs:243` appends it with `started_at`) |
| `AssistantMessage` (surface) `{ step, content, calls, stop_reason, source_deltas }` | `StopReason` | **the model bar's end**, at the event's own `at` — appended at `step.rs:403-412` immediately after the stream loop closes and **before** the tool batch. The one honest terminator of a model request in this log |
| `StreamDelta { step, block, delta }` | `Delta` | **the decode split's start**: the first `StreamDelta` of a request is the first token off the wire, `step.rs:288-299` appending one per `ProviderEvent::Delta` at its own `clock.now()`. Note `first_delta_at` is a *separate*, marginally earlier `clock.now()` in the same arm — see the tok/s row for the one-millisecond tolerance that follows |
| `Metric { Latency { TimeToFirstToken, ms } }` | `ms` | TTFT as the harness measured it, `first_delta_at − started_at` (`step.rs:605-615`); emitted only when at least one `Delta` arrived. Note its **event** `at` is not the delta's — the append happens at the end of the step, so only the `ms` is meaningful |
| `Metric { Latency { Request, ms } }` | `ms` | the **step** total, not the request's (§0.1 exception 2): `finished_at − started_at` with `finished_at` taken after the tool batch (`step.rs:618-627`). Read as a step figure, never as a model one |
| `RequestFailed { step, error }` | `HarnessError` | a failed request's end, and the bar's error colour |
| `Metric { Tokens { model, input, output, cache_read, cache_write } }` | four counts | every token figure; emitted **only when the provider reported usage** |
| `Metric { CachePrefix { hit, prefix_digest, break_reason } }` | — | the cache figure's three-state honesty (§3.4) |
| `ToolCallDispatched { call, step, slot, name, args }` | `ToolCallId` | **the tool bar's start** and the step-list row's name + args |
| `ToolResult` (surface) `{ call, step, slot, outcome }` | `ToolOutcome` | **the tool bar's end** and the row's `→ result` half |
| `ToolCallSkipped { call, step, slot, reason }` | `SyntheticReason` | a zero-length tool marker with its reason |
| `ApprovalRequested { call, … }` / `ApprovalDecided { call, decision }` | `ToolCallId` | the tool bar's internal wait/execute split (§4.3) |
| `UserMessage` (surface) `{ step, slot, origin, content }` | `UserOrigin` | the Input lane's instantaneous markers |
| `Preamble` (surface) | — | the Input lane's first marker. **Not at `Seq(0)`** — `Seq(0)` is always `JournalEvent::SessionStarted`, appended inside `create_session`'s own transaction (`crates/server/src/store.rs:678`); the `Preamble` is authored at the first turn and lands after it |
| `CompactionStarted { range, strategy }` / `CompactionCompleted { shadow }` / `CompactionRejected { reason }` | — | the compaction span, drawn in the transcript's own strata idiom |

### 3.2 The derivation table — every figure, its source, its error bar

This is the load-bearing table of the document. Each row is a testable arithmetic statement.
"Union" means the measure of the set-union of intervals; "Σ" means their plain sum.

| Figure | Derivation | Error bar / honesty state |
|---|---|---|
| **turns** | count of `TurnStarted` events | Exact. An open turn is counted and marked live. |
| **steps** | count of `StepStarted` events | Exact. Includes failed, aborted and max-step-terminated steps — deepseek counts at `step/end` instead, which drops a step killed mid-flight; ours counts the step that *started*, which is the number a reader looking at a step list can verify by counting rows. |
| **LLM time** | `Σ` over **model intervals** — one per `RequestStarted`, ending at the `AssistantMessage` that closes it | Exact **and** equal to the union, because a model interval closes before its step's tool batch opens (`step.rs:403-412` precedes `step.rs:420-565`) and `step.rs` issues one request at a time — so two model intervals in one session's log can never overlap, whatever gui.md §3.6 does. Stated rather than assumed, and now for the right reason (§8's bullet is corrected to match). A request that failed mid-stream has **no** `AssistantMessage`: its interval ends at `RequestFailed.at`, is drawn, and is **excluded** from this Σ, with the excluded milliseconds named in the strip's tooltip rather than silently folded in. |
| **step time** | `Σ` over all `Metric { Latency { Request, ms } }` | **This is a step figure, not a model figure** (§0.1 exception 2): `finished_at` is taken after the tool batch, the approval waits and the `PostToolUse` hooks, so each sample is the whole step. Kept, printed as `steps 7m08s`, and never labelled "LLM". Its relation to the others is the honest reading the footer offers: `step time − LLM time − tool time ≈ approvals + hooks + orchestration`, and §4.6's hover says exactly that. |
| **tool time** | **union** over calls of `[ToolCallDispatched.at, ToolResult.at]` | Two signed errors, both surfaced: a **lower bound** for `read`/`grep`/`glob` (speculation starts them before their dispatch is logged — `crates/core/src/step.rs`'s deferred-flush rule, and `ToolCard.durationMs`'s own doc already says so); an **over-count** across an approval wait, which §4.3 splits out visually and §4.6's secondary reading subtracts. **Union, not Σ** — see the ruling below. |
| **TTFT avg** | `Σ Latency{TimeToFirstToken}.ms ÷ count of those samples` | A plain mean over *requests that streamed*, matching deepseek's shape with one stated divergence: ours is measured from `RequestStarted`, deepseek's from `step/start`, so ours **excludes** context projection and request shaping (`step.rs` calls `provider.shape` before `started_at`) and is the tighter of the two. A non-streaming provider emits none; the figure then reads **"not reported"**, never `0`. The sample count is printed beside it whenever it is smaller than the request count. Ours counts the first `Delta` of **any** block kind, thinking included, because that is exactly what `first_delta_at` counts — matching the harness's own metric was chosen over matching deepseek's `isTokenDelta` gate, so the two figures can never disagree. |
| **tok/s** | `Σ output ÷ (Σ decode_ms / 1000)`, where a request contributes iff its step bracket holds `Tokens`, its own first `StreamDelta` and its own `AssistantMessage`, and `decode_ms = AssistantMessage.at − first StreamDelta{step}.at` | deepseek's definition, now derived the same way deepseek derives it: `packages/session/session-stats/src/projection.ts:160-179` computes `decodeMs += event.time − open.firstTokenTime` in the `assistant/message` arm, from two event timestamps, **before any `tool/call` is folded**. Ours reads `AssistantMessage.at` and `StreamDelta.at`, the two counterparts, and is therefore output tokens over **decode time only** — TTFT excluded, tool time excluded, approvals excluded, idle excluded. *(Not `Request.ms − TTFT.ms`: `Request.ms` is the whole step, so that subtraction understates tok/s by the entire tool + approval + hook time of the step. §0.1 exception 2.)* The equivalent reconstruction `RequestStarted.at + TTFT.ms` is available as a cross-check, and the two are **near-identical rather than bit-identical** for a reason worth naming: `step.rs:289-293` takes `first_delta_at = clock.now()` and then calls `clock.now()` a **second** time for the `StreamDelta` append's own `at`, so the event's stamp is a hair later than the figure's origin. The projection asserts they agree to within one millisecond and records a `clockSkew` when they do not — a tolerance, not an equality, and stated so that a one-millisecond disagreement is not later read as a bug. Reads **"not reported"** when no request qualifies. A negative `decode_ms` excludes the request and increments a named counter surfaced in the tooltip. |
| **cache hit %** | `Σ cache_read ÷ Σ (input + cache_read + cache_write)` over `Tokens` samples | deepseek's `billedInputTokens` denominator, confirmed against its source. Three-state; see §3.4. Never prints `100` unless the numerator equals the denominator, and never prints `0` unless `Σ cache_read` is exactly `0` (§4.6). |
| **input tok** | `Σ (input + cache_read + cache_write)` | **Already computed.** `AppState.tokens.input` is this fold verbatim (`runtime/reducer.ts`: `input += input + cache_read + cache_write`), ported from `crates/tui/src/app.rs:1002-1003`. The trace reuses it and adds no second accumulator. |
| **output tok** | `Σ output` | `AppState.tokens.output`, likewise. |
| **per-request model bar** | `[RequestStarted.at, AssistantMessage.at]`, or `[RequestStarted.at, RequestFailed.at]` when the request failed | One bar **per request**, not per step — a step that climbs the recovery ladder appends a second `RequestStarted` (`turn.rs:776` logs the `RequestFailed`, then the loop re-issues), so a step can hold several. Pairing is **sequential within the step bracket**, never by `StepId` alone: each `RequestStarted` closes on the next `AssistantMessage` or `RequestFailed` that follows it. An unclosed one is the live state (§4.8 state 4). |
| **model bar TTFT split** | `(first StreamDelta{step}.at − RequestStarted.at) ÷ (AssistantMessage.at − RequestStarted.at)` | A fraction of the **model** interval, not of the step. Drawn only when a `StreamDelta` for that request exists and `0 ≤ ttft ≤ model interval`. Otherwise the bar draws flat, exactly as deepseek's gate does. The harness's own `Latency{TimeToFirstToken}.ms` is the cross-check, not the source, for the reason the row above gives: its **event** `at` is stamped at the end of the step, so only its `ms` is usable and only the `StreamDelta` gives a drawable point. |
| **per-call tool bar** | `[ToolCallDispatched{call}.at, ToolResult{call}.at]` | The chat projection's `ToolCard.durationMs`, one lane over. |
| **tool bar wait split** | `ApprovalDecided{call}.at` within the bar | Drawn only when an `ApprovalRequested` for that call exists. |
| **turn duration** | `Metric { Latency { TurnTotal, ms } }`, appended right after `TurnEnded` and therefore **outside every step bracket** (`turn.rs:698-705`) | Exact and measured — not `TurnEnded.at − TurnStarted.at`. Both are available and the projection asserts they agree; a disagreement is a recorded `clockSkew`, not a silently chosen winner. Attributed to the innermost open **turn**, not to a step: see §3.3 row 4, which is the ruling this row depends on. |

> **Ruling (tool time): the footer prints the union, not the sum.**
>
> `step.rs` spawns tool calls with `std::thread::scope`, one thread per in-flight call, so a step's
> calls genuinely overlap. deepseek sums, and its own field name concedes what that means: parallel
> tools inflate the figure. Summing would also make the footer disagree with the strip directly
> above it — the Tools lane draws the intervals, and a reader can see they overlap. The union is one
> sweep over intervals already sorted by `at`, it is the number that answers "how much of this
> session was spent in tools", and it is the number the picture shows. **The sum is kept as the
> hover reading** on the tool figure, labelled "summed across concurrent calls", because it is the
> right number for "how much tool work happened" and the two together are more honest than either
> alone. Provenance for the sum: deepseek's `session-stats` projection; provenance for choosing the
> union over it: this repo's own overlap rule (CLAUDE.md, "Overlap vs. causal order").

### 3.3 What the vocabulary declares and the code does not do

Four rows, found two ways. The first three by grepping the whole tree for each variant's
construction outside `#[cfg(test)]`; the fourth by reading `core`'s control flow rather than its
names, which is also how §0.1's second exception was found — a declared thing that is never
constructed and a constructed thing that does not measure what it is named are the same class of
defect seen from two sides. None of them is a bug to fix in **this** item: they are §0.1's
substitutions, and each row names the cheapest honest repair so a later item does not have to
rediscover it.

| Declared | Where | Appended in production? | What the trace uses instead | Cheapest honest repair, if ever wanted |
|---|---|---|---|---|
| `JournalEvent::ToolCallFinished { call, duration_ms }` | `crates/events/src/journal.rs:148` | **No.** Constructed only in `crates/events`' own `projection.rs`/`storage.rs` tests | `ToolResult.at − ToolCallDispatched.at` | One `sink.append` in `core::eviction::record_result`, beside the existing step-2 `ToolResult` append, carrying the measured duration. The variant already exists, so `SCHEMA_VERSION` **+0** and `PROTOCOL_VERSION` **+0** — it is one append and one `chat.ts` table entry that is already `"hidden"`. **The single cheapest wire improvement available to this subsystem**, and a pre-registered candidate rather than a requirement. |
| `LatencyPhase::ToolExecution` | `crates/events/src/metrics.rs:89` | **No.** The enum arm has zero construction sites outside its own definition | the same interval | Subsumed by the row above; a second measurement of the same fact would be worse, not better. |
| `JournalEvent::RequestFinished { step, stop_reason }` | `crates/events/src/journal.rs` | **No.** The one production append of a request terminator is `RequestFailed` (`crates/core/src/turn.rs:776`). *(`crates/core/src/recovery.rs:617` is **not** a second production site — it is inside that file's `#[cfg(test)] mod tests`, which opens at `recovery.rs:220`. Corrected here rather than left as a plausible-looking citation.)* | `SurfaceEvent::AssistantMessage`'s own `at` — the successful terminator, exact, and already the model bar's end (§3.2) | **None wanted for the trace.** `AssistantMessage` is the honest end of a model request and carries `stop_reason` besides. Recorded so a future reader does not add the event believing the trace needs it. |
| A `StepId` on `JournalEvent::Metric` | `crates/events/src/journal.rs` — `Metric { sample }` and nothing else | n/a | **attribution by sample kind** — see the ruling below. Positional-only attribution is wrong, and the first draft of this spec had it wrong | **None wanted**, but the reason is not the one first written. See the ruling. |

> **Ruling: a `Metric` is attributed by its sample kind, not by position alone. Production appends
> metrics outside every step bracket, on every turn.**
>
> The first draft of this row claimed *"`core` appends every metric on the dispatch thread inside
> that bracket, so the positional read is exact."* That is false, and three production sites
> falsify it:
>
> 1. **`Latency{TurnTotal}` on every single turn.** `crates/core/src/turn.rs:698-705` appends it
>    after `TurnEnded`, which is after `StepEnded` (`turn.rs:642`). `turn.rs:1339-1352`'s own frame
>    assertion spells the order out: `… step_ended → turn_ended → metric` (`Latency{TurnTotal}`).
>    No step bracket is open when it lands. **Every turn.**
> 2. **Preventive compaction's `Tokens` sample.** `turn.rs:549` runs `run_compaction_pass` at the
>    step boundary, *before* the `StepStarted` at `turn.rs:557`; the summarizer's own usage is
>    appended there (`crates/core/src/compaction.rs:934-946`). No step bracket is open.
> 3. **Manual `turn/compact`.** `crates/server/src/dispatch.rs:3090`'s `dispatch_compact` runs off
>    any turn at all — no turn bracket either, let alone a step one; same append.
>
> Had positional attribution shipped as written, a healthy session would report
> `unattributedMetric ≥ turnCount` — a counter this spec called *"the only way this could ever be
> wrong, and it is then visible rather than silent"* firing constantly, while the **turn duration**
> row of §3.2 quietly read nothing at all. So:
>
> | Sample | Attributed to | Because |
> |---|---|---|
> | `Latency { TurnTotal }` | the innermost open **turn** — `TurnStarted` … the *next* `TurnStarted` or end of log, not `TurnEnded` | it is appended after `TurnEnded` by construction, so a `TurnEnded`-closed bracket could never hold it |
> | `Latency { TimeToFirstToken }`, `Latency { Request }` | the innermost open **step** | both are appended inside the bracket (`step.rs:605-627`, before `turn.rs:642`'s `StepEnded`) |
> | `CachePrefix` | the innermost open **step**; **session level** if none is open | `step.rs:571-584` appends it in the bracket. No production path appends one outside today; the fallback exists so a future one is folded rather than dropped |
> | `Tokens` | the innermost open **step**; **session level** if none is open | the compaction sites above are exactly the "none open" case |
>
> **Session-level `Tokens` samples count toward `input tok` / `output tok` and toward `cache hit %`,
> and are excluded from tok/s.** They are real spend on the session's own behalf, and `AppState.tokens`
> — the accumulator §3.2's token rows reuse — already folds them silently today
> (`runtime/reducer.ts` folds every `Metric { Tokens }` it sees, with no bracket test). **Saying so
> is the change**: the footer's token hover reads *"includes N summarizer requests"* whenever a
> session-level sample exists, so a reader is never surprised by tokens with no step to point at.
>
> **The two-samples-in-one-step case, ruled.** A *reactive* compaction is different from the two
> above: `Recovery::Compress` at `turn.rs:862` runs inside `run_step_with_recovery`, so its
> summarizer `Tokens` sample lands **inside** the step bracket, and the re-issued request then
> appends a second one. One bracket, two `Tokens` samples. **The tok/s gate takes the sample whose
> bracket also holds that request's `StreamDelta`+`AssistantMessage` pair — i.e. the last `Tokens`
> before `StepEnded`.** The summarizer's sample is the earlier one, has no request of its own in
> that bracket, and is folded into the token totals only. Both still count toward `input tok` /
> `output tok`; only tok/s discriminates, because only tok/s pairs a token count with a decode
> interval.
>
> `unattributedMetric` survives, with its meaning corrected: it counts samples that are **genuinely
> unplaceable** — a `Latency{Request}` or `Latency{TimeToFirstToken}` with no open step, or a
> `Latency{TurnTotal}` with no turn ever started. Those cannot arise from any production path
> known today, which is exactly what makes a non-zero count worth surfacing.

### 3.4 Cache reporting: the three-state derivation, exactly

`providers` measures whether the endpoint said anything **at all** —
`CacheObservation { hit, unreported }`, whose doc is explicit and whose exact words matter here:
*"`true` when the endpoint reported **no usage at all**, so `hit == false` means 'unknown', not
'missed'. Without this, every local-model request would be attributed a spurious cache break."*
That flag is **not on the wire**: `MetricSample::CachePrefix` carries
`{ hit, prefix_digest, break_reason }`.

> **Read the flag's name honestly: `unreported` discriminates "no usage object" from "usage
> object", not "no cache accounting" from "cache accounting".** This distinction was blurred in
> the first draft of this section and the blur mattered, so it is spelled out.
> `crates/providers/src/normalize/openai.rs:574-598` sets `unreported: false` and
> `hit: cache_read_tokens > 0` on **any** response where `usage_seen` is true, and
> `crates/providers/src/shape.rs:857` always sends `stream_options {"include_usage": true}`, so
> essentially every OpenAI-compatible endpoint reports *something*. An endpoint that reports usage
> but keeps **no prefix cache at all** — Ollama, llama.cpp — therefore lands on
> `hit: false, unreported: false`, `attribute_cache_break` falls through to
> `Some(FirstRequest)`/`Some(TtlExpired)` (`crates/providers/src/cache.rs:125-151`), and the wire
> says *attributed miss*. That is a **real gap**, not a state we can render around, and it is
> recorded as one in §4.8 state 2.

It does not need to be, because `attribute_cache_break`
(`crates/providers/src/cache.rs:109-151`) returns `None` on exactly two paths — `observed.hit`, and
`observed.unreported` — and every other path returns `Some(_)`. So on the wire:

| `hit` | `break_reason` | Means | Counts toward |
|---|---|---|---|
| `true` | `None` | a real cache hit | numerator and denominator |
| `false` | `Some(reason)` | a real, attributed miss — the reason is `CacheBreakReason` | denominator |
| `false` | `None` | **the provider reported nothing.** `unreported`, recovered exactly | neither |

**Ruling: the cache figure has three states, and "not reported" is one of them.**

1. The session produced **no `Tokens` samples at all**, or every `CachePrefix` in it is
   `hit: false, break_reason: null` → the figure reads **"not reported"**. Never `0%`.
2. Otherwise the token-weighted percent of §3.2, with §4.6's rounding rule.
3. The count of unreported requests is carried in the strip's tooltip whenever it is non-zero, so a
   session on a mixed roster (a hosted model that reports and a local Ollama that does not) says so
   instead of quietly averaging over half its requests.

This is `sandbox::confine`'s doctrine at a fourth site, after `Enforcement::Unenforced`,
`VcsStatus` (diffs.md §3.2) and `Readiness` (compaction.md §2.3): the absence of a measurement is
*reported*, never rendered as a zero — **for the absence the wire can actually see.**

**What we do and do not improve on deepseek, stated precisely, because the first draft over-claimed
it.** deepseek's shipped snapshots show `Cache hit 0%` for two different situations that its data
cannot tell apart: an endpoint that sent no usage at all, and an endpoint that sent usage with no
cache accounting. **We fix the first and not the second.** The `unreported` path recovers "no
usage object" exactly, and that case reads *not reported* rather than `0%` — a real improvement,
and the one the three-state table above is about. The second case is indistinguishable from a
genuine 0% cache hit rate on our wire too, and the trace prints `0%` for it, exactly as deepseek
does. Writing a note like *"cache: 0% (provider reports usage but no cache accounting)"* would be
worse than printing nothing, because **it is not derivable**: nothing on the wire separates that
endpoint from a hosted model whose prefix genuinely missed. The honest repair is a
cache-**reported** flag alongside `hit` on `MetricSample::CachePrefix` — one field, a
`SCHEMA_VERSION` bump, and therefore out of scope for an item whose whole claim is zero bumps
(§0.1). It is recorded as a gap in §4.8 state 2 and nowhere pretended away.

---

## 4. The design

### 4.1 Where the tab lives in the three-column shell

ui-product-pass.md's Layout section fixes the shell: `sessions | transcript | bench`, the sidebar
232 px, the bench 280 px and collapsible below 1100 px, the sidebar a sheet below 720 px.

> **Ruling: the trace is a second view of the middle column only. The sidebar, the bench and the
> composer are unchanged and stay on screen under both tabs.**

- A two-item tab strip (`role="tablist"`, `Transcript` / `Trace`) sits at the **leading edge of the
  existing `StatusBar`**, before the session title. `StatusBar` is already the middle column's
  control strip (its own header says so), it already wraps gracefully at phone widths, and it costs
  no vertical space of its own. deepseek's own tab strip renders in the same relative position.
- The pane below it renders `Transcript` or `TracePane`. Nothing else in the shell branches.
- **The bench stays.** It answers "where does this stand right now" and that is true under both
  views; the trace answers "what did the time go to". Two instruments, one face.
- **The composer stays**, live and focusable, under both tabs — because a reader who spots a
  runaway tool in the trace should be able to steer without navigating away. web-client.md §6.1's
  "the composer is ALWAYS visible" ruling is not weakened by a second view.
- Below 1100 px the bench collapses exactly as it does today; the trace pane simply gets the room.
  Below 720 px the timeline strip keeps its height and scrolls horizontally inside its own
  `overflow-x: auto` container — it never widens the page.

**Why a tab and not a bench panel.** The bench is 280 px of stacked instrument panels reading
current state. A three-lane proportional timeline needs the full column width to be readable at
all, and the step list is a second chronology — putting either in a 280 px column would produce the
"five unrelated widgets" failure `bench/Section.tsx`'s own header already argues against.

**Why not a route or a modal.** The tab preserves scroll position and live subscription with no
mechanism at all: both views read the same store, both update on the same `appliedCount` tick, and
switching is a boolean in `ui/App.tsx` beside `activePanel`. A modal would have to decide what
happens when a turn lands underneath it.

Markup contract: **all six attributes are registered in `web/src/constants.ts`'s
`DATA_ATTRIBUTES`** — `view` (`data-view="transcript" | "trace"` on the shell root), `tracePane`,
`traceLane`, `traceSpan`, `traceRow`, `traceFigure` — the same idiom as `data-chat-kind`,
`data-bench-panel` and `data-heat-state`, and the same hooks accessibility needs (web-client.md
§10.3 mechanism 3). §7's row therefore reads **+6 attributes**, not +1.

That object's own header comment says *"`ui/App.tsx` is the only place these are written to the
DOM"* (`web/src/constants.ts:16-17`). Five of the six break it: only `data-view` is written by
`App.tsx`; the other five are written by `TraceTimeline.tsx`, `TraceSteps.tsx` and
`TraceStats.tsx`. The sentence was a true observation about a client that had one shell component
and is not a rule anybody stated — the rule the surrounding comment actually gives is *"declares
this contract ONCE … every later task extends the same object rather than inventing a new
attribute name somewhere else in the tree"*, and that rule is honoured exactly. **The sentence is
amended rather than quietly broken** (§12 Amendment 11): *"`ui/App.tsx` writes the shell-level
attributes; a pane that owns its own subtree writes its own, and every name still lives here."*

### 4.2 The three chips

deepseek's three, with §2.2(a)'s correction applied and one default inverted.

| Chip | Scope | Behaviour | Default |
|---|---|---|---|
| **Duration** (clock icon) | timeline only | `aria-pressed`. **On**: the axis is real time, each span at its own `at`, widths proportional to measured duration. **Off**: the axis is ordinal — one equal-width slot per step, real time discarded — which is the readable view for a session whose steps differ by three orders of magnitude | **On** |
| **Turns** | step list only | `aria-pressed`. Collapse/expand every turn that holds more than one row, into a one-line summary carrying the turn's own `TurnTotal` duration and step count | Off (expanded) |
| **Calls** | step list only | `aria-pressed`. Collapse/expand the tool rows nested under each assistant row that has any | Off (expanded) |

**Why Duration defaults on where deepseek defaults it off.** deepseek's default is a consequence of
its data: `cellRange` returns `null` for any cell without a `startedAt`, and enough of its cells
lack one that the timed axis is often empty. Every Hephaestus event carries `at` (§3.1), so the
timed axis is always complete and is the more informative of the two. The ordinal axis is kept —
it is genuinely better for a session with one 4-minute `bash` call and thirty 3-millisecond reads —
but it is the alternative, not the default. The chip's state persists per browser
(`localStorage`, one key), so a reader who prefers ordinal keeps it — **through `ui/theme.ts`'s
exact precedent** (`theme.ts:77-98`): a narrow `ThemeStorage`-shaped interface defaulting to
`window.localStorage`, with the read and the write each in their own `try/catch` that falls back to
the default rather than surfacing an error the user did not cause, so a private window or blocked
storage degrades silently and a test hands it a plain in-memory fake. That precedent is the whole
guard: `scripts/check_boundaries.py`'s `FORBIDDEN_OUTSIDE_RUNTIME` covers `new WebSocket(`,
`fetch(`, `setTimeout(` and `setInterval(` and **not** `localStorage`
(`check_boundaries.py:452-457`), so nothing mechanical stops a component from reaching for storage
badly — which is exactly why the shape is specified here by name rather than left to judgement.

**Refused: idle compression.** deepseek's fourth toggle (`hidden` in its own shipped markup)
subtracts the uncovered gaps between spans. Refused here for two reasons stated so the absence is a
decision: gui.md §3.6 runs one turn at a time server-wide, so there is no *intra*-turn idle to
compress; and compressing *inter*-turn idle — the time a human spent reading — would make an axis
labelled with wall-clock times not be wall-clock times, which is the one thing a timeline may not
do. The trigger that would reopen it is §10 Q2 (concurrent turns).

### 4.3 The timeline strip — the signature element

A 50 px strip pinned above the step list: a 44 px label gutter, then three lanes at a 14 px pitch,
bars 8 px tall with a 2 px minimum width and a `min(8% of own width, 1px)` gap per side. Those
constants are deepseek's, adopted verbatim and cited, because they are the difference between a
strip that reads at 700 px and one that does not.

The strip is the trace tab's answer to the transcript's seq rail, and it deliberately reuses that
element's vocabulary rather than inventing a second one:

| Rail element (`ui/Transcript.tsx`) | Strip element |
|---|---|
| one tick per chat item, at its `Seq` | one span per event interval, at its `at` |
| `data-seq` on the row, `data-live="true"` on the in-flight one | `data-seq` on the span, `data-live="true"` on the in-flight one |
| `.seq-tick-live` — the heat glow, `prefers-reduced-motion` collapses it | the same class, verbatim, on the live span. Not a second glowing mark |
| the coordinate figure in `--steel`, mono, tabular, on hover | the span's own `mm:ss.mmm` offset in `--steel`, mono, tabular, on hover |
| the dashed spine through a `compacted` row | the dashed treatment on a compaction span |

**The three lanes.**

| Lane | Contents | Fill | Border |
|---|---|---|---|
| **Input** (graphite) | the `Preamble`; every `UserMessage`, whatever its `UserOrigin` — typed, steered, skill-expanded, synthetic. Instantaneous, so each draws at the 2 px floor | `--surface-card` | `--rule-strong` |
| **Model** (steel) | one span per **request** (§3.2 — a retried step draws more than one) | `--tint-steel` (new token, §12 Amendment 4) | `--steel` |
| **Tools** (heat) | one span per call | `--tint-heat` (exists) | **`--rule-strong` when settled**, `--heat` only while live |

> **The heat/steel rule is not amended, and this is how — including the ration, which the first
> draft spent.** `web/src/ui/README.md:40-41` binds it: *heat means happening/do; steel means
> where/what*, and `docs/plans/ui-product-pass.md`'s palette table restricts `--heat` in as many
> words to *"live activity + primary action ONLY"*. The codebase's "state is tint, not fill"
> convention is quoted correctly — *"a running/notable block gets the tint as background plus the
> full-strength role colour as its border"* — but note the singular: **a** running block. A strip
> of forty settled tool bars each carrying a full-strength `--heat` border is precisely the
> un-rationing the identity forbids, however defensible each individual bar is.
>
> So: **a settled tool span is `--tint-heat` fill with a `--rule-strong` border** — the tint still
> says "this was tool work", the border says "structure", and neither says "happening now". **Only
> the in-flight span takes the `--heat` border, the full `--heat` fill and `.seq-tick-live`'s
> glow**, which is what makes it findable in a strip of dozens at a glance. The Model lane keeps
> `--steel` borders throughout, because `--steel` is the *structure* accent and is rationed to
> "structure, links, seq numbers, idle affordances" rather than to activity — a settled steel
> border spends nothing. No amendment to `ui-product-pass.md`'s ration is needed, and none is
> requested.
>
> **The Input lane's fill is `--surface-card`, not `--surface-well`.** §4.9 puts the strip's
> tinted fills on `--surface-well`, so an Input bar filled `--surface-well` would be invisible
> against its own ground — a defect caught before it shipped, recorded because "the same token for
> the ground and the mark" is an easy mistake to make twice. `--surface-card` sits one step lighter
> than the well in both themes and reads as a mark, and the `--rule-strong` border carries the
> shape regardless at the 2 px floor.

**Two internal splits**, both drawn with the hard-stop-gradient mechanism deepseek uses for one of
them, and both gated so an unmeasurable split simply does not draw:

- **Model bar: TTFT | decode.** Split at the first `StreamDelta{step}.at` inside
  `[RequestStarted.at, AssistantMessage.at]` — a real point on the bar's own axis, not a ratio of
  two latency samples (§3.2, §0.1 exception 2). The TTFT half is `--tint-steel` mixed further
  toward `--surface-page`; the decode half is `--tint-steel`. Drawn only when a `StreamDelta` for
  that request exists and lands inside the interval.
- **Tool bar: wait | execute.** Split at `ApprovalDecided{call}.at`. The wait half takes the
  `--rule-strong` hatch the transcript already uses for "not yet the harness's doing". Drawn only
  when an `ApprovalRequested` for that call exists. This is the visual form of §3.2's over-count
  error bar: the reader sees which part of a long tool bar was a human thinking.

**Error spans** override to `--bad` in both lanes: a `RequestFailed` step, and a `ToolResult` whose
outcome is `Failed` or `Synthetic`. A `ToolCallSkipped` draws a 2 px `--bad` marker carrying its
`SyntheticReason` in the tooltip — a skipped call is a fact about the session, not an absence.

**Compaction** draws as a span across the Model lane from `CompactionStarted.at` to
`CompactionCompleted.at` (or `CompactionRejected.at`), with the transcript's dashed strata
treatment, because this is where the log stops being continuous in the model's view and the strip
should say so in the same vocabulary the transcript already uses.

**Turn boundaries** are 1 px `--rule-strong` verticals across all three lanes with the turn number
in the gutter, exactly as deepseek's `turnBoundaries` do.

**Interaction.** Hover a span → a tooltip naming the kind, the absolute clock range, the total, and
the split (`ASSISTANT · 10:22:01.234 → 10:22:04.891 · 3.7s · TTFT 812ms · decode 2.8s`), after a
500 ms delay (deepseek's `TIMELINE_TOOLTIP_DELAY_MS`). Click a span → the step list scrolls that row
into view and marks it selected; the transcript tab, when returned to, has the same row's `data-seq`
scrolled into view. Wheel-zoom and drag-select are **deferred, not refused** — deepseek's are a real
subsystem (six tuned constants, an edge-pan model) and the strip is legible without them for a
session of the size this harness produces; §10 Q1 is the trigger.

### 4.4 The step list

A chronological list below the strip, one row per step-list record, virtualized only if a measured
session needs it (it is not, at the sizes this harness produces; scaffolding for a need that has not
spoken is what design.md 1.7 refuses).

Row kinds — a closed set, dispatched through a **total record** keyed by the discriminant, exactly
as `chat.ts` does, so a new kind is a compile error rather than a blank row:

| Row | Left rail | Content |
|---|---|---|
| `input` | hollow steel tick | the origin (`you` / `steered` / `skill` / `synthetic`) and the message's first line, truncated |
| `assistant` | solid steel tick | the reply's first line, or **`(tool call only)`** when the message carried no text — deepseek's own wording, and the honest one |
| `tool` | solid steel tick | the tool name in a mono badge, `argsSummary(name, args)`, `→`, and the result's first preview line |
| `compacted` | dashed tick | the strata sentence the transcript already renders (`causeText`) |
| `turn_end` | no tick | the turn's `TurnEndReason` and its `TurnTotal` duration |

Each row carries `data-seq` (the backing event's `Seq`) and, on the right, its own duration in the
`formatDuration` format `ToolCard` already uses (`123ms`, `2m21s`). The left rail is one continuous
`--rule` hairline with a per-step **dot** in the gutter — deepseek's request-boundary dot, mapped to
our `StepStarted`: one dot per step, `Step 3 of turn 2` on hover, clickable to select the step and
highlight its spans in the strip.

**Truncation is a character cap plus a `title`, not CSS alone**, following deepseek
(`PREVIEW_SOURCE_CHARACTERS = 2_048` → strip → `PREVIEW_OUTPUT_CHARACTERS = 512` → `…`). We already
have the mechanism at a smaller budget: `truncateSummary` (`SUMMARY_MAX_CHARS = 60`, ported from
`crates/tui/src/chat.rs`) and `previewOf`. **The trace reuses those two functions unchanged** rather
than introducing a third budget — a one-line row does not have room for 512 characters, and having
two truncation constants in one client would be the drift `projection/tools.ts` exists to prevent.
An empty cell renders `—`, never a blank.

**No `todo` row type**, matching deepseek's own ledger (§2.2(c)): a `todo` call is a `tool` row like
any other. The Plan panel in the bench is the todo list's one home, and it is on screen under this
tab too.

**The sanitizer applies unchanged** — web-client.md §7.3's own rule, with Constraint 22 ("no HTML
sink exists") and Constraint 17 ("a component may not render a server-supplied string through any
HTML sink") beside it. *(The first draft cited "Constraint 20" here and in the plan; 20 is "the
reducer is pure". Corrected, because a citation a fresh agent will follow is load-bearing.)* Tool
names, args and result text are model- or world-authored and reach a render surface here, so every
one of them crosses `sanitize(_, "strict")` — the same profile `ToolCard`, `TodoPanel`, `DiffPanel`
and `BenchPanel` already apply, and per §1.3's ruling it is crossed in `projection/trace.ts` so
that `ui/` receives `Sanitized` strings and imports no `projection/` value. No
`dangerouslySetInnerHTML`, no markdown, no highlighter.

### 4.5 Search

One `<input type="search">` in the toolbar beside the chips. It filters the step list to matching
rows and **dims non-matching spans in the strip** (deepseek's `data-search-match="false"` at 0.14
opacity), so the two stay in sync.

Matching is **AND-of-substrings, case-folded, whitespace-split** — deepseek's, verbatim, because it
is the behaviour a reader guesses without being told and it needs no query language. The index is
built lazily on first keystroke and rebuilt only for rows whose backing event changed.

**What is searchable**, named exhaustively so the box's reach is a decision rather than an
accident: the turn number (`turn 3`), the step number, the row kind word (`tool`, `assistant`), the
tool name, the tool's args as compact JSON, the result's preview text, the `ToolCallId`, the
`UserOrigin`, the `TurnEndReason`, the `SyntheticReason`, the `CacheBreakReason`, and the model
name from `RequestStarted`. deepseek additionally indexes full assistant prose, full reasoning text
and the system-prompt snapshot JSON; **we do not**, and the reason is §1.2's: the trace is not a
second transcript, and an index over every byte of every message is a retention decision this tab
has no business making on its own. The empty-result state says so — "no step matches · search
covers step metadata, tool names, arguments and results — not message text".

### 4.6 The footer stats strip

> **Ruling: the stats strip lives at the bottom edge of the trace pane, under the trace tab only —
> not on the composer dock.**

deepseek puts it on the dock so it shows under both tabs. We do not, for deepseek's *own* stated
reason, quoted in §2.2(b): **one home per fact.** The chat tab already has an instrument for "how
is this session doing right now" — the heat gauge in the composer's status strip
(ui-product-pass.md's second signature element), which reads the live context body. A session
*history* total beside it would be a second number answering a different question in the same
place, and `ui/heat.ts`'s `tokenReadout` doc already draws exactly that distinction ("a spend-to-date
total and a live body size are different numbers answering different questions").

**The line**, in the house's own sentence case, groups joined by ` · ` within a register and ` | `
between registers, each group **independently gated** (deepseek's mechanism, adopted whole):

```
3 turns · 34 steps | steps 7m08s · LLM 5m14s · tools 57.6s | first token 2.9s avg · 91 tok/s | cache 97% | 1.9M in · 42.1k out
```

| Group | Gate | Reads |
|---|---|---|
| counts | `steps > 0` | `{turns} turns · {steps} steps` |
| durations | `stepMs > 0`, `llmMs > 0` or `toolUnionMs > 0` | each third gated separately |
| speed | `ttftSamples > 0` or `decodeMs > 0` | each half gated separately |
| cache | §3.4 state 2 | `cache {percent}%` |
| tokens | `input > 0` or `output > 0` | `{input} in · {output} out`, via `formatTokenCount` |

**Why `steps` and `LLM` are two figures and in that order.** They are two different measurements
and the first draft of this document printed the first one under the second one's name (§0.1
exception 2). `steps` is `Σ Latency{Request}` — the whole step, tools and approvals and hooks
inside it. `LLM` is `Σ [RequestStarted.at, AssistantMessage.at]` — the model, and nothing else.
Printing both, adjacent, makes the relationship legible instead of hidden: `steps ≥ LLM + tools`
always, and the gap is approvals, hooks and orchestration. Each figure's hover says which it is,
in those words. `LLM 6m11s · tools 57.6s` on its own — the first draft's example line — implied
the two were disjoint slices of one budget; they were not, because the 57.6 s sat *inside* the
6m11s.

If every group is gated out, **the strip does not render** — deepseek's
`if (groups.length === 0) return null`, and the same Global-Constraint-10 rule the rest of this
client already follows: `null` is the honest answer, `0` is a claim.

**The percent formatter** (`ui/traceFormat.ts`, its own pure function with its own test table):

- `cacheRead === denominator` → `100`, exactly.
- `cacheRead === 0` → `0`, exactly.
- otherwise, the integer percent — **except** that a value which would round to `100` or to `0`
  without being one prints one more decimal place until it distinguishes itself (`99.7`, `0.4`).
  deepseek implements the `100` half of this with exact integer arithmetic and a
  decimal-escalation loop; we take the idea and both halves, and implement it as an integer
  numerator/denominator comparison rather than a float, for the same reason
  `crates/core/src/compaction.rs` does its threshold arithmetic in `u64`: *no floats anywhere near
  a threshold*.

**Every figure is hoverable and every hover says where the number came from** — the sample count,
the exclusions, and the phrase "measured by the harness, from the event log" — because a stats line
whose provenance is invisible is the thing that makes people distrust the whole page.

### 4.7 Session log ⤓

A button at the trace pane's top-right, `Session log` plus a download glyph.

> **Ruling: the export is the server's own bytes — `log/events` paged from `Seq(0)`, written as
> JSONL, one event per line — not the client's re-serialization of its projection.**

Provenance, two independent sources agreeing: deepseek's archive builder's own header —
*"every file is byte-identical to the backend's durable artifact or attachment store… No manifest
is written"* — and this repo's **own TUI**, whose `Command::Export` already does exactly this and
carries the reason in its doc: *"`/export <path>` — pages `log/events` from `Seq(0)` and writes the
file client-side (`log/export` left the wire, gateway-crate.md §9)."* Two clients, one artifact, one
mechanism.

**`log/export` is not coming back**, and this design does not want it. It was deleted at
gateway-crate.md §9 because it wrote a client-supplied server-side path, `PROTOCOL_VERSION` 2→3,
and `crates/protocol/src/request.rs` carries a tripwire test asserting it is not a known method. A
browser download writes to the *user's* download directory through the browser's own save path — it
never names a server path — so nothing about the original objection applies, and nothing about it
needs to be re-litigated.

**But `log/export` is a different method from `log/events`, and the paragraph above answers the
wrong objection.** `web/src/runtime/methods.ts`'s `NEVER` doc gives `log/events` a reason of its
own, and it is not the `log/export` one: *"the other three inspectors (`log/events`,
`log/eventsBySeq`, `log/context`) are absent because spec §6.4 dropped them and cli-crate.md §4.1
keeps the REPL as the conformance tool."* That reason is answered on its own terms, in three
parts:

1. **§6.4 dropped the three *inspectors*, and this is not an inspector.** web-client.md §6.4 drops
   `/context`, `/log` and `/seq` with one reason repeated — *"an inspector feature, not in gui.md
   §1.4's slice"* / *"the provenance walk is the REPL's job"*. §1.2 of this document rules the
   trace tab out of that class in advance and holds itself to it: the tab renders **no raw event**,
   no frame, no request body, and the export hands bytes to a file rather than to a view. What
   moves is not "the log becomes browsable" — it is "the log becomes **savable**", which is a
   `/export` affordance, and `/export` is a separate §6.4 row with a separate (and now stale)
   reason.
2. **The REPL keeps the conformance job untouched.** cli-crate.md §4.1's claim is that the REPL is
   where protocol conformance is *proven*; nothing here contests it. `log/eventsBySeq` and
   `log/context` stay `NEVER` with the reason unchanged, which is what keeps the ruling a ruling
   rather than an erosion — one method moves, on one affordance's back, and the two beside it do
   not.
3. **This is a re-bucketing, which is what the partition is for.** `blob/put`, `blob/get` and
   `turn/compact` each made this exact move when a client path appeared. The invariant is
   unchanged: still a partition, still pairwise disjoint, still equal to `REQUEST_METHODS`.

Both reasons — §6.4's inspector ruling here, and web-client.md §6.4's `/export` security row in
§12 Amendment 3 — are amended in the same task, because a bucket move that answers one and leaves
the other standing is the drift the partition exists to prevent (§12 Amendments 8 and 10).

**What it costs, pre-registered.** `log/events` moves from `NEVER` to `SLOT_BOUND` in
`web/src/runtime/methods.ts`. That is a **deliberate bucket re-decision**, the exact shape
`blob/put`, `blob/get` and `turn/compact` each already went through, and `methods.ts`'s own header
comment says the partition exists precisely so this is a decision rather than a default. Its
capability is `Capability::EventStream` — the same one `stream/subscribe` already needs, so **no
capability changes and none is added**. `web/tests/e2e/coverage.spec.ts`'s assertion (currently: the
method log names no `log/*` method) is updated in the same task, deliberately, with the reason in
the diff.

**Mechanics.** A new `Effect` variant `download_text { filename, mimeType, text }` and a matching
`EffectContext.downloadText`, wired in `main.tsx` — the same shape `fetch_blob` already has, and the
only legal one: `ui/` may not construct a `Blob` URL or click an anchor (Global Constraint 17 keeps
IO behind the store's effect seam — 20 is "the reducer is pure"; the first draft cited it here). Paging is sequential on the ordinary slot, bounded by
`LOG_EXPORT_PAGE_SIZE`. **Its `PROVENANCE:` is `500`, from the TUI's own export loop** — a local
`let page_limit: u32 = 500` in `App::issue_export` (`crates/tui/src/app.rs:918`), whose own comment
cites gateway-crate.md §12(e)'s worked example as *its* source. Same artifact, same mechanism, same
page size, and the provenance chain is written out rather than re-derived.

> **The inherited cost, named rather than rediscovered.** gateway-crate.md **§16 Q8** is open
> against exactly this loop and this design does not get to ignore it: the TUI's `ExportState`
> buffers the **whole** export in memory before one write, and occupies the single in-flight slot
> for as many round trips as the session has pages, refusing every other command with no Esc path
> out. Both costs are inherited here, and one of them is **worse** in a browser: a tab has less
> headroom than a terminal process, and a user who starts an export on a large session has no way
> to abandon it. What this design does about it is bounded and honest:
>
> - The button reads `Preparing… (page N)` with `aria-busy`, so the wait is visible and its length
>   is legible, rather than a spinner of unknown duration.
> - A failure at any page renders the RPC error as an ordinary notice, never a silent no-op, and
>   the partial buffer is dropped rather than written.
> - **Cancellation is not built, and that is Q8's answer to inherit, not this item's to re-decide.**
>   Q8 is held by the maintainer as a tui-crate.md §3.1 (single-in-flight-slot) decision; this item
>   adds a second client with the same exposure and therefore **strengthens** the case for it,
>   which is recorded on Q8 rather than acted on here (§12 Amendment 12).
>
> This is the same "record the inherited cost at the second site" shape compaction.md §2.4's
> over-estimating gauge note already set.

**Not exported**: any derived figure. The stats are a reading of the log, and shipping them inside
the log's own export would make the artifact ambiguous about which is the truth.

### 4.8 Honesty states

Six ways a session fails to produce numbers, each with a ruling. All six are testable at layer 1
against a hand-built `Event[]`.

1. **A session with no metrics at all** (a provider reporting no usage, no streaming, and a session
   with no completed request). The strip renders `no timing yet — run a turn` in the label gutter's
   own quiet register; the stats line does not render; the step list still renders every row it
   has, because rows come from events and events exist. Deepseek's `无计时数据` / "No timing data",
   one register quieter.
2. **A provider that reports no usage object at all.** §3.4 state 1 — every `CachePrefix` in the
   session is `hit: false, break_reason: null`, `cache` reads **not reported**, and it is excluded
   from the line entirely rather than printed as `0%`. This is the half of deepseek's failure the
   `unreported` path really does discriminate.

   **The other half is a recorded gap, and the trace prints `0%` for it.** An endpoint that reports
   usage but keeps no prefix cache — Ollama, llama.cpp — yields `hit: false, unreported: false` and
   an attributed break reason (§3.4), so the wire says *attributed miss*, the denominator is real,
   and the figure reads **`cache 0%`** — indistinguishable from a hosted model whose prefix
   genuinely missed every time. **No honest note is available here**: a rendering like *"0%
   (provider reports usage but no cache accounting)"* would be a claim the client cannot derive
   from anything on the wire, which is exactly the fabrication Global Constraint 4 forbids, and
   would be *wrong* on a real cache miss. The repair is a cache-**reported** discriminator on
   `MetricSample::CachePrefix`, which costs a `SCHEMA_VERSION` bump and therefore breaks §0.1's
   zero-bump claim; it is filed as a gap, with its price, and is not taken. Recorded so a reader
   who sees `0%` against Ollama knows the number is the wire's, not the tab's.
3. **A provider that reports no usage.** No `Tokens` samples → no token group, no cache group, no
   tok/s; the duration and count groups still render, because latency is measured by the harness
   and does not depend on the provider saying anything.
4. **A partial / in-flight turn.** The open step's model span is drawn from `RequestStarted.at` to
   *now*, marked `data-live="true"`, carrying `.seq-tick-live`'s glow and **no duration figure** —
   never a number that grows past what the log has said. Its tokens and latency are excluded from
   every footer figure until the metrics land. A running tool call is the same: a live bar, no
   figure. deepseek's rule, adopted verbatim (`streaming ? null : …`).
5. **A non-monotonic clock.** `Timestamp` is wall-clock (`crates/events/src/ids.rs`) and
   events-crate.md §5.1 says it is authority for nothing. A span whose end precedes its start is
   **clamped to zero width, counted, and named** — the strip's footer reads
   `2 intervals excluded — clock went backwards` rather than drawing a negative bar or silently
   dropping the rows. `formatDuration` already refuses to hide a negative
   (`toolStats.ts`'s own doc: *"if that is ever observed, the honest bug is upstream in the
   timestamps"*), and this is that policy one level up. opencode has this exposure unhandled;
   claude-code fixed it by switching to a monotonic clock, which is not available to us.
6. **A resumed session whose history predates the client.** Not a state: the client subscribes from
   genesis (§2.5), so the trace covers the whole log or the subscription itself failed, and a failed
   subscription is already a connection banner (web-client.md §8.4). Recorded so nobody builds a
   "partial history" affordance for a case that cannot arise.

### 4.9 Accessibility

- The tab strip is a real `role="tablist"` with `role="tab"`/`aria-selected`, arrow-key navigation
  and a `role="tabpanel"` body — the pattern `ui/App.tsx`'s sheets already follow for dialogs.
- **The timeline strip is decorative and is marked so.** `aria-hidden="true"` on the lanes, because
  a screen reader cannot use a proportional bar. The step list immediately below is the accessible
  representation of the identical data — same rows, same durations, same order — so nothing is
  reachable only through the picture. This is the honest version of "make the SVG accessible": the
  text equivalent already exists as a first-class surface rather than as an `aria-label` summarising
  what a sighted reader can see.
- The step list is a `role="list"` of `role="listitem"` rows, with the duration in the row's own
  text (not only in a `title`), and `role="presentation"` on the rail wrapper so list ownership
  survives it — the exact structure `ui/Transcript.tsx` already uses.
- The chips are `<button aria-pressed>`, not checkboxes: they are toggles on a view, and
  deepseek's own markup agrees.
- The footer figures are plain text with `tnum`; each figure's provenance sentence is a `title`
  **and** an `aria-describedby` target, so it is not hover-only.
- Colour is never the only channel: an error span carries `data-trace-error="true"` and its row
  carries the error word; the TTFT split is a gradient stop *and* a tooltip figure.
- `prefers-reduced-motion` collapses the live span's glow through the existing `--dur-*` tokens
  (`web/src/index.css`'s reduced-motion block already covers `.seq-tick-live`). Nothing else in the
  trace moves.
- Contrast: the strip's ground is `--surface-well` and every bar's fill is chosen to read against
  it — the tints (`--tint-steel`, `--tint-heat`) and, for the Input lane, `--surface-card` rather
  than the ground's own token (§4.3). `--text-muted` is not used below 13 px
  anywhere in this pane, per U3's recorded finding that light-theme `--text-muted` on
  `--surface-page` measures ≈4.0:1.

### 4.10 Motion

Nothing animates except the live span's heat glow, reusing `.seq-tick-live` verbatim. Switching
tabs is instant — no crossfade, no slide. ui-product-pass.md's Motion section says "nothing else
moves" and this pane adds nothing to the list.

---

## 5. The pure-projection module boundary

`web/src/projection/trace.ts` is subject to `projection/`'s row in Global Constraint 14 exactly as
`chat.ts` is: **no React, no DOM, no IO, no `fetch`, no timer.** It imports only from `wire/`
(types) and its sibling `projection/tools.ts` (`argsSummary`, `truncateSummary`, `previewOf`,
`isRecord`). `scripts/check_boundaries.py` enforces this with no edit to `WEB_LAYERS`.

What it exports:

```ts
export class TraceLog {                    // mirrors ChatLog's shape and lifecycle
  pushEvent(event: Event): void;           // the only mutator
  turns(): readonly TraceTurn[];
  steps(): readonly TraceStep[];
  rows(): readonly TraceRow[];             // the step list, a closed discriminated union
  stats(): TraceStats;                     // §3.2's fold, memoized per applied count
  spans(mode: TraceAxis): TraceTimeline | null;   // null === "no timing yet"
  search(query: string): ReadonlySet<Seq> | null; // null === empty query
}
export type TraceAxis = "time" | "sequence";
export interface TraceStats { turns; steps; stepMs; llmMs; toolUnionMs; toolSumMs;
  ttftMs; ttftSamples; decodeMs; decodeTokens; cacheRead; cacheDenominator;
  cacheReported: boolean; unreportedRequests; sessionLevelTokenSamples;
  clockSkew; unattributedMetric; }
```

`stepMs` is §3.2's step-time row (`Σ Latency{Request}`) and `llmMs` is the model row
(`Σ [RequestStarted.at, AssistantMessage.at]`) — two fields because they are two measurements
(§0.1 exception 2). `sessionLevelTokenSamples` counts the `Tokens` samples attributed outside any
step bracket (§3.3's ruling), which is what the token hover's *"includes N summarizer requests"*
reads.

**`rows()` returns rows whose text is already built and already sanitized.** `trace.ts` is where
`argsSummary`/`truncateSummary`/`previewOf`/`sanitize` are called, for §1.3's ruling: `ui/` may
import `projection/` for types only, and `ui/traceRows.ts` therefore imports the `TraceRow` type
and nothing else. `search(query)` likewise lives here — the index is over the fields §4.5 names,
which are the same strings `rows()` built, so building the index anywhere else would mean building
those strings twice.

**Wiring is three lines and one field**, all in `runtime/`:

- `AppState.trace: TraceLog`, beside `chat: ChatLog`, with the identical doc about in-place mutation
  and `appliedCount` being what tells `useSyncExternalStore` a new snapshot exists.
- `state.trace.pushEvent(event.event)` beside `state.chat.pushEvent(event.event)` in the reducer's
  `stream_event` case.
- `new TraceLog()` at the two sites `new ChatLog()` already appears — `initialState()` and
  `installSessionForSwitch()` — for the identical reason its own comment gives: a stale reading from
  the session just left must not paint the new one.
- Re-exported through `runtime/store.ts`, the only legal path a `projection/` value has into `ui/`.

**Tested exactly like `chat.ts`.** `web/src/projection/trace.test.ts` builds `Event[]` literals by
hand and asserts values — no DOM, `vitest.config.ts`'s `environment: "node"`. Global Constraint 13 is
the citation: it is `WEB_EXTERNAL`, and its own text is what bans `jsdom` and
`@testing-library/react` outright — *"layer 1 has no DOM by ruling (spec §10.1)"*. The ruling is
web-client.md §10.1; the constraint is what enforces it by refusing the dependency.
Every figure in §3.2 gets a test; every honesty state in §4.8 gets a test; the `JournalEvent`
dispatch goes through a **total record** with a census test against `kinds.ts`'s `JOURNAL_KINDS`, so
a new journal variant is a compile error here too (web-client.md §3.3 mechanisms (a) and (d)).

---

## 6. The TUI counterpart

> **Ruling: the TUI gets one stats line on the existing `/status` screen. It does not get a
> `/trace` screen, and the deferral names its price rather than leaving it to judgement.**

**What ships**: `crates/tui/src/trace_stats.rs`, a pure Rust twin of §3.2's fold with its own inline
`#[cfg(test)] mod tests`, and one rendered line on `crates/tui/src/screens/session.rs`'s status view,
in the same sentence shape as §4.6's. The TUI already accumulates the token half
(`crates/tui/src/app.rs`'s `TokenTotals`, whose doc already explains the three-bucket input sum), so
this adds the four timing figures beside numbers it already has.

**Why not a `/trace` screen** — three costs, in order of weight:

1. **It is not free in the parity mechanism.** A `Command::Trace` variant widens
   `TUI_SLASH_COMMANDS` (generated into `web/src/notported/tui-commands.generated.ts` and pinned by
   `crates/tui/tests/web_parity.rs`), which forces a `PORTED`/`NOT_PORTED` row, which forces the
   `Exclude`/`Record` proof to be re-satisfied. That is four files of mechanism, and the mechanism is
   working correctly — it is asking whether the screen is worth it. A line on an existing screen
   touches none of it.
2. **A proportional three-lane timeline in a terminal is its own project.** ratatui has no such
   idiom in this codebase; it would be a new widget, a new cell-rounding policy, and a new set of
   honesty rules for a strip 80 columns wide. gui.md §1.3 already assigns the jobs: *TUI = terminal
   product, GUI = primary surface*, and ui-product-pass.md's own Non-goals put "TUI restyle — a
   separate question" outside this kind of pass.
3. **The whole corpus agrees.** claude-code, codex and opencode each render per-step durations
   inline in the transcript and stop; none built a terminal timing view. Three independent teams
   reaching the same place is evidence, and the one team that built the view built it in a browser.

**The deferral's own trigger, named**: if the maintainer's own use produces *"I wanted the timeline
and I was in the terminal"*, `/trace` becomes a real item — and its price is the four files above,
stated now so it reads as a budget rather than a surprise.

---

## 7. Version accounting

Following mcp.md §8's and hooks.md §8's table shape. **Deltas, not absolutes.** The third column is
orientation only; no test asserts a derived absolute, and the values are re-read off the tree at
landing time.

| Constant | Delta | Cost of the bump, and the argument |
|---|---|---|
| `events::SCHEMA_VERSION` | **+0** | No event variant is added and none is changed. The four declared-but-unappended facts of §3.3 stay unappended; appending `ToolCallFinished` later would still be +0, since the variant exists |
| `JournalEvent::VARIANTS` | **+0** | Same reason. `NAMES` unchanged |
| `SurfaceEvent::VARIANTS` | **+0** | The closed surface does not move. Nothing here is ever model-visible; `project()` is untouched. `surface_set_is_closed` re-asserted in the closure task, as diffs, MCP and hooks each did |
| `protocol::PROTOCOL_VERSION` | **+0** | **The headline zero.** No method, no response variant, no notification, no capability, no error variant, no field. Every figure is derived from bytes already crossing the wire |
| `server::DB_SCHEMA_VERSION` | **+0** | Nothing enters SQLite. There is no checkpoint cache (§2.5) |
| `Request::METHODS` | **+0** | The export uses `log/events`, which has existed since the protocol was drawn |
| `Response::VARIANTS` / `Notification::METHODS` / `Capability` arms / `ErrorData::VARIANTS` | **+0** each | Registered explicitly. `log/events` gates on `Capability::EventStream`, already served and already required by `stream/subscribe` |
| `web/src/runtime/methods.ts` partition | **1 method re-bucketed**, `NEVER → SLOT_BOUND` | `log/events`, for the export (§4.7). Three precedents (`blob/put`, `blob/get`, `turn/compact`). The partition's own invariant is unchanged — it is still a partition, still pairwise disjoint, still equal to `REQUEST_METHODS` |
| `web/src/notported/tables.ts` | **1 row moved**, `NOT_PORTED → PORTED` | `/export`, whose stated reason is already stale (§12 Amendment 3). The "row expiring as designed" shape `/model` and `behavior:streaming-markdown` already set. `TUI_SLASH_COMMANDS` is **unchanged** — no TUI command is added |
| `web/` new modules | **8**, four of them pure and separately tested: `projection/trace.ts`, `ui/traceFormat.ts`, `ui/traceLanes.ts`, `ui/traceRows.ts` (each + a colocated `.test.ts`), plus `ui/TraceTimeline.tsx`, `ui/TraceSteps.tsx`, `ui/TraceStats.tsx`, `ui/TracePane.tsx` (no colocated tests — Constraint 1 puts `.tsx` decisions in the pure siblings). §1.3's map lists the same eight; the plan's Tasks 1-4 create the same eight. No new npm dependency, so `WEB_EXTERNAL` is untouched. No new `WEB_LAYERS` row |
| `web/src/index.css` | **+1 token** | `--tint-steel`, defined in all three theme blocks by the existing `color-mix` formula and registered in the `@theme` map. §12 Amendment 4 |
| `web/src/constants.ts` | **+1 constant, +6 attribute names** | `LOG_EXPORT_PAGE_SIZE` with its `PROVENANCE:` comment (500, from `crates/tui/src/app.rs:918`, §4.7), and `DATA_ATTRIBUTES` gaining `view`, `tracePane`, `traceLane`, `traceSpan`, `traceRow`, `traceFigure`. All policed by the existing `constants.test.ts` provenance census. The object's "only `App.tsx` writes these" sentence is amended, not broken — §4.1, §12 Amendment 11 |
| `crates/tui` | **non-zero, predicted** | §6's `trace_stats.rs`, one `mod` line, one rendered line on the `/status` screen, **and a `TraceStats` field on `App` plus one call in `App::project_event`** — `App` keeps no raw event log (`crates/tui/src/app.rs:290-337` holds `transcript`, `chat` and `tokens`, all folds), so a fold needs a field and a call site like every other. Predicted rather than claimed zero, because diffs.md and skills.md each predicted zero for this crate and were falsified |
| `crates/gateway/examples/scripted_daemon.rs` | **non-zero, and it is an example** | **Four** `#[serde(default)]` fields on `StepSpec` — output tokens, cache-read tokens, cache-write tokens, and `deltas` — **plus one derivation and no fifth field**: `cache` stops being hardcoded `hit: false, unreported: true` on every `Finished` regardless of usage (`scripted_daemon.rs:809-816`), which would otherwise make every §3.4 state but state 1 unreachable (§9), and is computed from the usage fields the way `normalize/openai.rs:574-598` computes it, so no plan can script a usage/cache pair a real provider could not produce. Every existing plan file parses unchanged. No boundary edit — it stays inside `DEV_ALLOWED["gateway"] = {"core"}` |
| `crates/events`, `crates/protocol`, `crates/core`, `crates/server`, `crates/providers`, `crates/vcs`, `crates/mcp`, `crates/hooks`, `crates/sandbox`, `crates/tools`, `crates/cli`, `crates/gateway/src` | **0 lines** | Named so the closure task can prove it with `git diff --stat` |
| New crates / `check_boundaries.py` rows | **+0** | |
| New external dependencies, Rust or npm | **0** | |

### 7.1 Is this a sixth surface variant?

CLAUDE.md makes this a stop condition. **It is not, and it is not any event at all.** This item
appends nothing to any log. It is a second reader of a stream that already has one.

### 7.2 Why no method, no notification, no capability

The client already receives every event from `Seq(0)` on subscribe (§2.5) and every metric is
already one of those events (design.md 3.10). A method returning computed stats would (a) put
presentation in the server, contradicting gui.md §4.1; (b) need a capability, a `Response` variant
and a version bump; and (c) leave a reconnecting client with a number it cannot recompute. An event
does none of those — the same argument diffs.md §5.1, mcp.md §8.2 and hooks.md §8.2 each made, at a
fourth site, and the first site where the answer is "and it also needs no new event."

---

## 8. Interactions with the shipped subsystems

- **compaction.md.** The strip draws the compaction span; `CompactionRejected` draws it in `--bad`
  with its reason. The footer does **not** show context occupancy — that is the heat gauge's fact
  (§4.6). compaction.md §2.4's own note that the web gauge over-estimates is unaffected: the trace
  reads spend-to-date, the gauge reads live body size, and §4.6 keeps them in separate homes.
- **diffs.md.** `WorkspaceSnapshotted` is `"shown"` in the chat projection and is **not** a trace
  row: it is a fact about the workspace, not about time, and the bench's CHANGES panel is its home.
  Recorded so its absence from the step list is a decision.
- **todo.md.** No `todo` row kind (§4.4), matching deepseek's own ledger.
- **subagents.md.** A `task` call is a `tool` row and a Tools-lane span like any other. A child
  session's *own* trace is the child's trace, reachable by the existing "watch child" control that
  switches the transcript — no nested lane, no `subtool` lane. deepseek has a `subtool` kind
  because its children are inline; ours are separate sessions with their own logs, so the honest
  representation is a separate trace. Recorded as a divergence with its reason.
- **mcp.md.** `mcp_search`/`mcp_call` are ordinary tool rows; `McpServerObserved` is not a trace row
  (the bench's MCP panel is its home).
- **hooks.md** (in flight, Tasks 1-6 landed). `HookInvoked`/`HookSettled` **do not exist yet** —
  they are the hooks milestone's *future* events, not journal variants the trace could read today:
  `JournalEvent::VARIANTS` is **34** (`crates/events/src/journal.rs:399`) and
  `web/src/wire/generated/kinds.ts` has no `hook_*` entry. Stated in those terms because this is
  the one bullet in a document whose headline is "zero bumps" that could be misread as depending on
  one: **adding them is a `SCHEMA_VERSION` bump**, it belongs to the hooks milestone, and it is not
  a cost this item pays or predicts. The day they land, hook latency becomes one row in §3.2's
  table and one lane decision, not a redesign — and hook time is *already* visible in this tab
  today, folded into the step-vs-LLM gap §4.6 prints (`step time − LLM − tools`), which is exactly
  where a reader would look for it. **This spec does not add the lane**; the trigger is a landed
  hooks milestone plus a measured session where hook time is visible.
- **gui.md §3.6, and the dependency is not the one first written.** The first draft said one turn
  at a time server-wide is what makes LLM time's `Σ` equal its union. It is not: even with
  concurrent turns, **two model intervals in one session's log cannot overlap**, because a model
  interval closes at its `AssistantMessage` before the step's tool batch opens
  (`step.rs:403-412` precedes `420-565`) and `step.rs` issues one request at a time within a step.
  The real dependency is that property, and it is `core`'s own control flow rather than a
  scheduling policy — which makes the claim **more** robust than advertised, not less. What gui.md
  §9 Q4 (concurrent turns) would actually break is different and is named here instead: the
  **strip's axis**, which assumes one session's spans are one session's story, and §4.2's refusal
  of idle compression, which rests on there being no *intra*-turn idle to compress. Subagents are
  the live case and are already handled: a child turn's requests go to the **child session's** log
  (§8's subagents bullet), so they never enter this session's Model lane at all.

---

## 9. Testing

Three layers, mirroring web-client.md §10 and tui-crate.md §9.

**Layer 1 — the projection, no DOM.** `web/src/projection/trace.test.ts`: hand-built `Event[]` in,
values out. Every §3.2 row, every §4.8 state, the total-record census against `JOURNAL_KINDS`, and a
property the fold must have and `chat.ts` also has: **replaying the same events twice through a
fresh `TraceLog` yields an identical `TraceStats`** (the idempotence claim web-client.md §4.6 makes
for the projection, tested rather than asserted). `web/src/ui/traceFormat.test.ts`: the duration
table, the tok/s table, and the cache-percent table including both anti-rounding-lie boundaries.

**Layer 2 — the shell, still no DOM.** `web/src/ui/TracePane.test.ts` and siblings exercise the pure
decision functions (which lane, which fill, which honesty sentence) directly, the split
`ui/heat.ts`, `ui/Composer.tsx`'s `decideEnterAction` and `ui/sessionCard.ts`'s `sidebarRowFields`
already use.

**Layer 3 — Playwright against a real daemon.** `web/tests/e2e/trace.spec.ts`, driving
`scripted_daemon` with a plan built for this: several turns, several steps, parallel tool calls,
one approval, one failing tool, one step with no reported usage, and reported output/cache tokens.
It asserts the tab switch, the strip's span count per lane, each footer figure's **text**, the
"not reported" state for the no-usage step, the search filter, and the export's download. The
metrics the plan needs and the daemon cannot currently emit are §7's `scripted_daemon` row: today a
plan can script `usage_input` only, `output` is hardcoded to `5`, `cache_read`/`cache_write` to `0`,
and no `ProviderEvent::Delta` is ever emitted — so **TTFT and decode are unmeasurable against the
current example**, which is a fixture gap and not a client one. Four `#[serde(default)]` fields
close that half — output, cache-read and cache-write token counts, and `deltas`.

> **And a fifth thing the fixture must learn, without which two of the assertions above are
> unreachable.** `scripted_daemon.rs:809-816` hardcodes
> `cache: CacheObservation { hit: false, unreported: true }` on **every** `Finished`, wholly
> independent of `usage`. Adding the usage fields alone changes nothing about it:
> `attribute_cache_break` returns `None` on the `observed.unreported` path
> (`crates/providers/src/cache.rs:122-124`), so every `CachePrefix` on the wire stays
> `hit: false, break_reason: null` — §3.4 **state 1 for the entire session**, the cache group never
> renders, and the `cache 97%` in §4.6's example line has no way to appear. The fixture must be
> able to produce a hit and an attributed miss, or the two assertions that matter most about §3.4
> are asserting nothing. **The plan's Task 7 derives `cache` from the usage fields** — mirroring
> `normalize/openai.rs:574-598`, so all three wire states become scriptable from fields a plan
> already writes, with no fifth field to keep in sync — and this section records why it must.

The Playwright suite asserts what the fixture can honestly produce and no more — in particular the
union-vs-sum relation is asserted as `union ≤ sum` at layer 3 and as a strict `union < sum` at
layer 1, for the reason the plan's Task 9 gives: two speculation-safe calls against a scripted
daemon settle in sub-millisecond time, so a strict inequality at layer 3 would be a test of the
scheduler rather than of the fold.

**Fix pass (2026-09-04).** Task 9 shipped with three of its eleven numbered assertions
deliberately not fabricated, each documented in `trace.spec.ts`'s own header at the time. All
three are now real:

- **`web/tests/plans/trace-session.json`'s `b1` step changed from `echo trace-session` to
  `date`** — `echo` sits on `AllowlistPolicy::v1()`'s unconditional allowlist and never asks,
  so no call in the fixture ever produced the `ApprovalRequested`/`ApprovalDecided` pair §4.3's
  wait-split bullet needs; `date` genuinely asks, so the fixture now exercises it, and
  `trace.spec.ts` answers the one real approval it produces the same way `compaction.spec.ts`/
  `mcp.spec.ts` answer theirs.
- **§4.5's exclusion is now enforced, not only stated.** `projection/trace.ts`'s
  `assistant_message` case folded the row's own text into its search entry, contradicting this
  section's own "we do not [index full assistant prose]" line; the fold is removed, and
  `trace.test.ts` pins a token appearing only in assistant prose as a non-match.
- **§4.1's "the tab preserves scroll position... with no mechanism at all" is now true of the DOM
  it produces.** `ui/App.tsx`'s `middleBody` swapped `<Transcript>`/`<TracePane>` as two
  different component types at one JSX slot, which unmounts the outgoing one on every switch
  regardless of `key`; it now keeps both mounted always and toggles the DOM `hidden` attribute
  on the inactive one, so scroll position, follow-live state and `TracePane`'s own search/
  selection all survive a view switch untouched.

---

## 10. Open questions

Five, each with a **default already ruled** so implementation is never blocked; the maintainer may
overrule any of them, and each names what would change.

**Q1 — Zoom and drag-select on the timeline. Default: not in v1.** deepseek's is a real subsystem
(six tuned constants, exponential wheel zoom, an edge-pan model, a minimum-selection rule). At the
session sizes this harness produces — one turn at a time, tens of steps — the full-domain strip is
legible, and the step list is the precise instrument. *Trigger to build it: a real session whose
strip is unreadable at full domain, screenshotted.*

**Q2 — Client fold or server projection. Default: client, permanently.** §2.5 argues it. *Trigger to
reverse: concurrent turns (gui.md §9 Q4) plus a session large enough that the fold is measurably
slow — measured, not guessed. Both, not either.*

**Q3 — Cost in currency. Default: no.** deepseek shows none; opencode and claude-code compute it
from local price tables; codex reports server credits with USD as an estimate and stores it as
integer micro-USD. This repo has **no price table and no design.md row for one**, and inventing one
would put a number on screen whose provenance is a hardcoded constant that goes stale silently —
which is exactly what `COMPACTION_TARGET_PERCENT`'s `PROVENANCE: NONE` flag exists to make visible.
*Trigger: a `[models.<name>]` price field arriving for another reason (provider-wiring.md), at which
point cost is a derived figure with real provenance and this row flips.*

**Q4 — OpenTelemetry export. Default: no, and the corpus makes it interesting rather than obvious.**
All three of claude-code, codex and opencode ship OTel; codex's is **on by default in release
builds, to a hardcoded vendor endpoint**, and is undocumented in its own config docs. That is the
strongest argument in the corpus *against* casual telemetry, not for it. This harness is a local
single-developer research tool whose log is already on disk and already exportable (§4.7). *Trigger:
a second machine, or a CI run whose sessions someone needs to compare without copying databases.*

**Q5 — Cross-session aggregates.** claude-code's `/stats` heatmap, opencode's `opencode stats
--days/--models/--tools`. **Default: no**, on design.md 1.7 — the trace answers a question about
*this* session, and a cross-session view needs a query surface over `session/list` that nothing has
asked for. *Trigger: the maintainer asking "which model is actually faster for me", which no
per-session view can answer.*

---

## 11. The experiments-README row, verbatim

To be added by the plan's closure task, as the row's own text:

> | Observability — the trace tab | **Hypothesis (structural, and the whole point):** a per-step
> timing view — three-lane timeline, step list, footer stats — is a **pure client-side projection**
> over the existing event log, costing **zero** new protocol methods, notifications, capabilities,
> `ErrorData` variants, event variants, external dependencies, boundary rows or version bumps
> (`PROTOCOL`/`SCHEMA`/`DB` all **+0**), with a pre-registered exception list of exactly **two**
> items, both instrumentation findings about `core` that writing this spec produced. **(1)**
> Per-tool-call execution time, substituted by
> `ToolResult.at − ToolCallDispatched.at` (a lower bound for the three speculation-safe tools; an
> over-count across an approval wait), because `JournalEvent::ToolCallFinished` and
> `LatencyPhase::ToolExecution` are declared in the vocabulary and never appended by production
> code. **(2)** `LatencyPhase::Request` is documented as *"total time for one provider request"*
> and measures the whole **step**, tools and approvals and hooks included, because `step.rs` takes
> `finished_at` after the tool batch — so the model figures are derived from
> `[RequestStarted.at, AssistantMessage.at]` and the first `StreamDelta` instead, and
> `Latency{Request}` is rendered under a name that says "step". Its cheapest repair (move one
> append before the tool batch) is recorded against `core` and not taken here.
> **Hypothesis (outcome, and it is the one worth measuring):** the maintainer opens the trace
> tab unprompted during ordinary use, and at least once it changes what they do next. The
> pre-registered default outcome is **removal** — three of the four surveyed harnesses ship no
> timing view at all and none of them appears to regret it. | observability.md, observability-plan.md,
> reports/deepseek-harness.md §7, reports/{claude-code,codex,opencode}.md |

---

## 12. The amendments this spec requires

**Twelve.** Each is listed for the plan's closure task; none is applied here. Amendment 3 is
applied by the plan's Task 5 rather than Task 10 (the code change and the table move must land
together); every other amendment is Task 10's. Amendments 8 through 12 were added by the
adversarial review of this spec's first draft — five sibling documents and code comments that the
first list left standing while contradicting them, which is the exact failure mode the amendment
list exists to prevent, caught before landing rather than after.

**Amendment 1 — `gui.md` §8 gains item 12.** "**Observability — the trace tab** — its own spec,
[observability.md](observability.md). A second view of the middle column, built entirely from
events already on the wire; its claim is that it needs zero protocol change, and that claim is the
item's measurement." The renumbering table needs no edit: item 12 is appended, nothing shifts.

**Amendment 2 — `gui.md` §7.5 ("Not added") gains a sentence.** It records that no `fs/*`, no PTY
and no compaction control were added. The trace adds a fourth: **no stats method and no telemetry
endpoint**, with §7.2's argument, recorded so the absence reads as a decision.

**Amendment 3 — `web/src/notported/tables.ts`'s `/export` row is stale and moves to `PORTED`.** It
currently reads: *"`log/export` takes a client-supplied server-side path; gui.md §6.2 blocks it
until it is streamed or path-restricted, and a browser should never have it regardless."* Both
clauses are dead. `log/export` **left the protocol** at gateway-crate.md §9 (`PROTOCOL_VERSION`
2→3, with a tripwire test), and the TUI's own `/export` has since been "pages `log/events` from
`Seq(0)` and writes the file client-side" — its `Command::Export` doc says so. So the row names a
method that does not exist and an objection (a client-supplied *server-side* path) that a browser
download does not have. This is the "row expiring as designed" shape `/model` and
`behavior:streaming-markdown` already set. **The staleness predates this item and is recorded as a
finding, not smuggled in as a consequence.**

**Amendment 4 — `docs/plans/ui-product-pass.md`'s palette table gains `--tint-steel`, and
`web/src/ui/README.md`'s tint-formula section names it.** `color-mix(in srgb, var(--steel) 14%,
var(--surface-card))`, the same formula and the same derived-against-this-theme's-own-card rule as
`--tint-good`/`--tint-bad`, which is why it needs no per-theme hex. It exists so the Model lane can
follow the binding "state is tint, not fill" convention instead of forcing an amendment to the
heat/steel rule (§4.3). The palette table is described as binding value-for-value, so adding a
token to it is an amendment and not an implementation detail.

**Amendment 5 — `docs/design/web-client.md` §6 gains a screen and §8 gains a state.** §6 gains
**"6.6 The trace view"** — *not* §6.5, which is already `### 6.5 Visual identity (2026-08-30)`
(`web-client.md:1111`); the number was wrong in the first draft and is corrected here rather than
collided with. §8 gains a **fifth** honest state, "no timing yet", pointing at §4.8 — and §8's own
opening sentence, *"Four states this client must get right"* (`web-client.md:1312`), moves to
**five** in the same edit, because a list that grows while its count sentence does not is exactly
the drift §10.4's four re-counting amendments exist to catch. §9's tables are amended by
Amendment 3 and not otherwise.

**Amendment 6 — `docs/design/core-crate.md` §13 gains a Q recording §3.3's finding.** Open
questions are **§13** (`core-crate.md:876`), not §10 — `§10` (`:777`) is "The system prompt and the
`Preamble`", and the first draft cited it wrongly. Q7 (`:950`) is the neighbour the new Q belongs
beside, since it already records a related instrumentation stretch (`RecoveryApplied { FallBack }`
standing in for an observability event that does not exist). The Q records that three declared
variants (`JournalEvent::ToolCallFinished`, `JournalEvent::RequestFinished`,
`LatencyPhase::ToolExecution`) are constructed only in `crates/events`' own tests, with the
one-line repair from §3.3's table.

**Amendment 7 — `CLAUDE.md`'s deferred-capabilities paragraph gains the item**, in the form the
other landed items use: what shipped, the delta table's headline zeros, and any falsified
sub-prediction recorded rather than smoothed over.

**Amendment 8 — `docs/design/web-client.md` §6.4's `/export` row and its closing sentence.** §12
Amendment 3 moves the *code* table's row (`web/src/notported/tables.ts`); the **spec** row is
`web-client.md:1091`, it carries the same stale ruling in stronger language — *"Dropped, and this
one is a security ruling"* — and Amendment 5 says in as many words that *"§9's tables are amended
by Amendment 3 and not otherwise"*, which leaves §6.4 covered by nothing. It is amended with §4.7's
reasoning and dated: `log/export` left the protocol at gateway-crate.md §9 with a tripwire test, so
the row names a method that does not exist, and the objection it raises — a client-supplied
*server-side* path — is not one a browser download has. **The security ruling is not weakened; its
subject is gone.** In the same edit, §6.4's closing sentence — *"it removes `log/append` from this
client's reachable method set (§10.4)"* — gains the counterpart fact, that `log/events` **enters**
that set for the export, so the section's own two statements about reachability agree.

**Amendment 9 — the `Latency{Request}` docstrings, in `crates/events` and in `core`'s spec.**
`crates/events/src/metrics.rs:85` reads *"Total time for one provider request"*; it measures the
whole step (§0.1 exception 2). `docs/design/core-crate.md:771` (§9, "Cache instrumentation and
metrics") repeats the same claim in the sentence *"`Latency` for `TimeToFirstToken`, `Request`,
`ToolExecution`, `TurnTotal`"* — which §3.3 falsifies twice over, since `ToolExecution` has **zero**
construction sites and `Request` does not measure what its name says. Both are corrected to say
what the code does, and §9's sentence additionally drops or qualifies `ToolExecution`. **The
docstring is the amendment; the append is not moved** — moving it is `core`'s change to make, filed
as the repair in §0.1 exception 2, and §7's whole claim is that `crates/core` changes by zero lines
from this item.

**Amendment 10 — `web/src/runtime/methods.ts`'s `NEVER` doc, and `web-client.md` §10.4's count.**
The `NEVER` bucket's own reason for `log/events` is *"spec §6.4 dropped them and cli-crate.md §4.1
keeps the REPL as the conformance tool"* — a different reason from `/export`'s, and the one §4.7
now answers on its own terms. The re-bucketing comment carries that answer, in the shape
`blob/put`/`blob/get`/`turn/compact` already set. And **§10.4's partition prose is re-counted from
`methods.ts` as it stands** — `SLOT_BOUND` becomes **fifteen** and `NEVER` **four**
(`log/append`, `log/eventsBySeq`, `log/context`, `session/delete`) — for the fifth time and for the
reason the second time gave. `REQUEST_METHODS` does not change: this is a re-bucketing, the third
the mechanism has caught.

**Amendment 11 — `web/src/constants.ts`'s `DATA_ATTRIBUTES` header sentence.** *"`ui/App.tsx` is
the only place these are written to the DOM"* becomes *"`ui/App.tsx` writes the shell-level
attributes; a pane that owns its own subtree writes its own, and every name still lives here."*
Five of this item's six attributes are written by the trace's own components (§4.1). The rule the
comment exists to state — one declaration site, no attribute names invented elsewhere in the tree —
is unchanged and honoured.

**Amendment 12 — `docs/design/gateway-crate.md` §16 Q8 gains a second site.** Q8 asks whether the
client-side `/export` loop should be cancellable and whether its whole-export in-memory buffering
matters, and is held by the maintainer as a tui-crate.md §3.1 decision. This item adds a **second**
client with the identical exposure and one worse property — a browser tab has less headroom than a
terminal process, and the user has no Esc path out (§4.7). Q8 is not answered here; it is
**strengthened**, and the second site is recorded on it so the open question reflects its real
weight rather than one client's.
