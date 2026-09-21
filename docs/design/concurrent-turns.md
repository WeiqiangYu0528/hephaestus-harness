# Concurrent turns — Design Spec

The pipeline [gui.md](gui.md) §9 Q4 named as the *next core pipeline, not a v1.1 nicety*, and the
one [subagents.md](subagents.md) §2.4 named as the single trigger for background children. This is
that spec, and it is written to resolve both forward references in one document.

Parent decision records: **[gui.md](gui.md)** §3.6 (one turn at a time, server-wide — the ruling
this spec supersedes), §3.2 (one daemon per project directory — *unchanged*, and load-bearing),
§4.4 (sidebar status vocabulary), §9 Q4 (the trigger);
**[server-crate.md](server-crate.md)** §2.3 (the single writer), §6.1 (threads, not async), §6.4
(the reader/writer split and the control inbox — the most-cited section here, as in subagents.md),
§6.4.4 (the *"run the turn on its own thread"* rejection this spec reopens by name);
**[subagents.md](subagents.md)** §2.1–§2.4 (the collision, the nested-blocking ruling, the
deferral), §5 (`NoAsk`), §6 (limits), §7 (the tool), §8 (the `Delegate` seam), §9 (control frames
while a child runs), §13 Q1/Q5/Q10; **[design.md](../design.md)** 2.2, 2.5, 2.7, 2.9, 4.4.
Siblings, all merged and shipped: [diffs.md](diffs.md) (§3 honest degradation — this spec inherits
its snapshot and degrades it), [compaction.md](compaction.md) (§8.1 ownership),
[hooks.md](hooks.md) (§6.2 the detached reaper — the one `Arc<Mutex<_>>` already in `server`),
[mcp.md](mcp.md) (§2.5 the pool behind `Arc`), [observability.md](observability.md) (§4.1 the
client-side fold), [web-client.md](web-client.md) (§4.3 the slot and the control bypass, §6.2 the
five-state sidebar vocabulary, §10.4 the method partition), [events-crate.md](events-crate.md)
§10 Q5, [core-crate.md](core-crate.md) §2.

Status: agreed design, pre-implementation. Decided 2026-09-19, on the maintainer's 2026-09-03
ruling that the concurrent-turns pipeline is the next core milestone and background subagents are
its consumer.

---

## 0. What this document decides, and what it does not

| Question | Ruled in |
|---|---|
| Where N turns execute, given one SQLite writer and no async runtime | §2 |
| What crosses a thread boundary, and what provably does not | §2.3 |
| How N concurrent turns append to ONE `SessionStore`, and every lock by name | §3 |
| How steer / interrupt / approval reach the right running turn | §4 |
| What gui.md §3.6 becomes, and what mechanism that **deletes** | §4.3, §4.4 |
| What deleting the deferred queue **exposes**, and the four methods that need a new ruling | §4.2.1 |
| Idle-shutdown accounting with turns but no connections | §4.5 |
| What two turns sharing one working tree costs, and what is not built about it | §5 |
| Background subagents: the tool argument, the detach receipt, the return path | §6 |
| Cache-prefix stability under an injected child result | §7 |
| `SCHEMA_VERSION` / `PROTOCOL_VERSION` / `DB_SCHEMA_VERSION` impact | §8 |
| What the web client and the TUI render | §9 |

**What it does not decide.** Worktree isolation per turn (§5.3, deferred against subagents.md §13
Q5's own instruction — with the reason written down rather than skipped). Lifting `NoAsk` for
children (§6.6 — one of its two named triggers is *satisfied* by this pipeline and the other is
not). Peer/swarm topologies (design.md 2.1, still later). A roster panel (§9.1 builds the thing
subagents.md §10.1 named as "the first thing §2.4's unlock should build", and nothing beyond it).
Remote reach (gui.md §3.1). Backpressure on the dispatch→writer channel (gui.md §5.6's recorded
gap, re-pointed in §11 Q6 because N turns make it N times more likely, not different in kind).

### 0.1 The hypothesis, and what would falsify it

> **Hypothesis (structural).** N turns can run concurrently — one per session, N sessions at
> once — with **zero** new crates, **zero** new boundary rows, **zero** new external dependencies
> (Rust or npm), **zero** new protocol methods, **zero** new notifications, **zero** new
> `Capability` arms, **zero** new `SurfaceEvent` variants, **zero** change to
> `DB_SCHEMA_VERSION`, **zero** occurrences of `tokio` anywhere in `cargo tree -e normal`, and
> **no `Mutex` over `SessionStore` in any form** — at a cost of exactly **one** new
> `JournalEvent` variant (`ChildDetached`, §8.2), **one** new `ErrorData` variant
> (`TurnInFlight`, §4.3), **one** reshaped `Response` variant (`TurnSubmitted` drops `reason`,
> §4.3), and therefore `events::SCHEMA_VERSION` **+1** and `protocol::PROTOCOL_VERSION` **+1**,
> one bump each — plus **two `core`-internal shapes that never reach the wire and are listed
> anyway**: `DelegateRequest.background` and `DelegateRefusal::ConcurrencyExceeded` (§6.5), because
> a delta column is only trustworthy if the cheap-to-omit deltas are in it. The claim underneath it is that the dispatch thread stops being where turns
> *run* and becomes where appends are *served*, and that this is an ownership change rather than
> a locking one.
>
> **Hypothesis (outcome).** Two turns of equal scripted length submitted back to back on two
> sessions complete in **less than 0.6×** the wall clock of the same two run serially — i.e. at
> least a 1.7× throughput ratio — with every session's `log/events` replay **byte-identical** to
> its serial baseline.
>
> **Measurement.** (1) Each census constant read on the commit *before* Task 1 and on the commit
> *after* the last task, compared as a delta — never against a literal typed in this file
> (subagents.md §11.1's binding rule, inherited verbatim). (2) A `grep`-shaped test asserting no
> `Mutex<SessionStore>`, no `RwLock<SessionStore>`, and exactly one `rusqlite::Connection`
> constructed outside `BlobReader`. (3) `cargo tree -p hephaestus-server -e normal | grep -c
> tokio` is `0`. (4) The two-turn throughput ratio, measured against
> `crates/gateway/examples/scripted_daemon.rs` with a fixed per-step delay, five runs, median
> reported with the spread.
>
> **What falsifies it.** A throughput ratio below **1.5×** (the pipeline does not deliver the
> unlock it exists for). A single lost, duplicated or reordered event in any session's replay. A
> `SQLITE_BUSY` on any path. Any `tokio` occurrence. Any second writer connection. Or a census
> delta the accounting in §8 did not predict — recorded as a falsified sub-prediction, written up
> before it is smoothed over, the way diffs.md, compaction.md and hooks.md each recorded theirs.
>
> **Known before starting.** Two turns share one working tree and one `git` repository, and this
> spec ships **no isolation** for that (§5). Three kinds of work still run on the dispatch thread
> and therefore stall every running turn's next append: `session/create`'s skill resolution and
> `SessionStart` hooks, the two `git` captures that bracket every turn, and — the largest —
> `turn/compact`'s provider round trip (§3.4, all three recorded with their one shared repair
> named and not taken). And the sidebar's own comment — *"nothing in this harness backgrounds a
> session"* (`web/src/runtime/reducer.ts`, `SessionStatus`'s doc block) — becomes false the day
> Task 3 lands.
>
> **One thing that is NOT a cost and is easy to mistake for one**: deleting the deferred frame
> queue (§4.4) exposes four methods that were previously unreachable while a turn ran, and three
> of them are unsafe against a live turn. §4.2.1 rules them. That is a ruling this spec had to
> make and did, not a gap left behind — but a plan that skips §4.2.1 ships a regression, so it is
> listed here rather than only in §4.

### 0.2 The result (2026-09-21, concurrent-turns-plan.md Tasks 1-13)

> **Structural half — CONFIRMED. Outcome half — CONFIRMED on the number and QUALIFIED on the
> instrument. Not one falsifier clause fired.** The result worth reading is not that the
> hypothesis held; it is the two findings the hypothesis had no way to predict, and the one
> paragraph of this spec that implementation proved wrong.

**Every falsifier clause, measured rather than argued.** §0.1 registered six.

| Falsifier | Measured |
|---|---|
| A throughput ratio below **1.5×** | **Did not fire.** `1.107` (two-concurrent / one-turn), i.e. **0.5535× of serial-two — a 1.807× speedup**, clearing the 1.7× target as well as the 1.5× floor. Numbers below |
| A single lost, duplicated or reordered event in any session's replay | **Did not fire.** §0.1's own clause landed as a test: `a_sessions_own_replay_is_byte_identical_whether_or_not_a_peer_session_runs_concurrently` (`crates/server/tests/concurrency_e2e.rs`, Task 3b), beside `two_sessions_submitted_back_to_back_both_complete_without_cross_contamination` (gap-free per-session `Seq`, every event's own `session` field checked) and `inline_and_threaded_event_sequences_are_identical_for_one_echo_turn` (§10's own named test, Task 3c) |
| A `SQLITE_BUSY` on any path | **Did not fire**, and structurally could not: the writer count never left **one** |
| Any `tokio` occurrence | **0.** `Cargo.lock` contains the string zero times, before and after; no `Cargo.toml` in the workspace was opened by any task in this plan |
| Any second writer connection | **Did not fire.** `constraint_2_no_lock_over_session_store_and_one_writer_connection` (Task 2, `crates/server/src/dispatch.rs`) is the grep-shaped test §0.1 measurement (2) asked for: no `Mutex`/`RwLock` wrapping `SessionStore` anywhere in `crates/server/src/`, exactly **one** read-only `open_with_flags` (`BlobReader`) and exactly **one** read-write `open` (`SessionStore::open`) |
| A census delta §8 did not predict | **Did not fire on the wire.** Every row of §8.1 landed exactly as written — see the table below |

**(1) The census, re-derived off the tree rather than copied from §8.1's `now:` column.** Read on
`67db8ce` (the commit before Task 1) and on `7f9ee2e` (after Task 12):

| Constant | Before | After | Delta | §8.1 predicted |
|---|---|---|---|---|
| `events::SCHEMA_VERSION` | 8 | 9 | **+1** | +1 ✓ |
| `protocol::PROTOCOL_VERSION` | 20 | 21 | **+1** | +1 ✓ |
| `JournalEvent::VARIANTS` | 37 | 38 | **+1** | +1 ✓ |
| `ErrorData::VARIANTS` | 17 | 18 | **+1** | +1 ✓ |
| `Response::VARIANTS` | 22 | 22 | **±0** | ±0 ✓ (a reshape) |
| `Request::METHODS` | 23 | 23 | **±0** | ±0 ✓ |
| `Notification::METHODS` | 3 | 3 | **±0** | ±0 ✓ |
| `Capability` arms | 12 | 12 | **±0** | ±0 ✓ |
| `SurfaceEvent::VARIANTS` | 5 | 5 | **±0** | ±0 ✓ (asserted by value, Constraint 6) |
| `UserOrigin` / `SyntheticReason` / `ChildOutcome` arms | 6 / 5 / 3 | 6 / 5 / 3 | **±0** | ±0 ✓ |
| `server::DB_SCHEMA_VERSION` | 2 | 2 | **±0** | ±0 ✓ |
| `Cargo.lock` packages | 166 | 166 | **±0** | ±0 ✓ |
| New crates / `check_boundaries.py` rows / external deps (Rust or npm) | — | — | **0 / 0 / 0** | 0 / 0 / 0 ✓ |
| `core::DelegateRequest` fields / `DelegateRefusal` arms | — | — | **+1 each** | +1 each ✓ (`background`, `ConcurrencyExceeded`) |

**The absolutes are one higher than §8.1's parenthesised `now:` column on every moving row, and
that is the sequencing rule working, not a miss.** Those figures were read 2026-09-19 before
permission-modes' own events/protocol task landed; that batch took `SCHEMA_VERSION` 7→8 and
`PROTOCOL_VERSION` 19→20 on 2026-09-19, so this plan's Task 6 started from 8/20 and re-derived
its own absolutes off the tree, exactly as concurrent-turns-plan.md's "Sequencing against
permission-modes" ruling required. **The deltas — which are the claim — are unmoved.** One cost
nobody predicted recurred for the seventh consecutive additive bump: a `SCHEMA_VERSION` bump
forces amendments to *earlier* bumps' historical pin tests, and Task 6 amended four
(`crates/events/src/{hooks,surface}.rs`, two census pins in `crates/protocol/src/lib.rs`) plus a
fifth its own sweep missed and a fix-up pass caught (`protocol_version_bumped_by_exactly_one_for_
permission_modes`), each taking a dated `before + 1 + 1` correction rather than a rewritten
baseline.

**(2) Half 2 — the throughput number, with its instrument named honestly.** Task 3b, `delay =
200 ms`, a fresh `Server` / fresh SQLite file / fresh session directories per run, five runs,
measured on the maintainer's mac 2026-09-20:

```
one-turn ms  = [265.16, 262.68, 260.22, 265.54, 257.70]   median = 262.7 ms
two-turn ms  = [290.76, 294.67, 288.24, 302.69, 288.24]   median = 290.8 ms
ratio (two-concurrent / one-turn)                      = 1.107
against serial-two (2 × 262.7 = 525.4 ms)              = 0.5535×  →  1.807× speedup
```

> **The qualification, stated rather than buried: this is §0.1's METHOD on a different
> INSTRUMENT.** §0.1 registered `crates/gateway/examples/scripted_daemon.rs` with a fixed
> per-step delay; what was measured is `TimedQueueIngredients`/`TimedProvider`
> (`crates/server/src/dispatch.rs`, Task 3b's own fixture) driving
> `crates/server/tests/concurrency_e2e.rs`'s real `spawn_connection`/`dispatch_loop` harness — a
> real threaded server over real pipes, but sharing a test process's scheduling with everything
> else in it rather than running as the standalone daemon binary §0.1 named. The method is
> unchanged (fixed per-step delay, five runs, median with the spread) and the shipped assertion
> is deliberately the generous one (`two_concurrent_turns_beat_a_generous_throughput_bound`,
> ratio < 1.5), so the suite pins the floor rather than the headline. **Read as: the unlock is
> real and the registered instrument is still owed.**

**(3) Two findings the hypothesis could not have predicted, and they are the reason to read this
section.**

**(a) Detachment silently became a permission decision — §6.1 says it must never be.** §6.6
re-asserts `NoAsk` for a detached child and argues its case is *stronger* than a blocking
child's. The argument was sound; the code did not implement it. A blocking child's `Agent` is
built in `crates/server/src/delegate.rs`, which calls `wrap_child_mode_policy` — but a
**detached** child's first turn is started through `Server::dispatch_submit_turn`, the same path
an ordinary `turn/submit` takes, and both ends of that path wrapped with `wrap_mode_policy`
(`ModePolicy` only, whose own doc said "`NoAsk` is deliberately NOT applied here"). Correct for a
top-level turn; wrong for the child sessions that path also serves. So a detached child's
off-allowlist `bash` call reached `orchestrator::gate`'s `Ask` arm: `ApprovalRequested` in a log
nobody opened, a `Notification::ApprovalRequest` no operator asked for, and the child's turn
thread parked for the full 30-minute `APPROVAL_TIMEOUT` — so it never reached `TurnEnded`, never
reported `Inbound::TurnFinished`, and its parent never got `ChildSettled` either. Found by
Task 9's own e2e test, written to *prove* a property §6.6 believed already true. Repair:
`crate::dispatch::wrap_session_policy(mode, is_child, policy)`, one seam both submit paths call,
so all three of a child's policy stacks (inline-blocking, threaded-blocking, detached) are minted
at one site and cannot drift. **The reusable half: "the mechanism is already identical for both
kinds of child" was true of the code that builds a BLOCKING child and said nothing about the path
a detached one actually takes — a shared-mechanism claim is only as good as the enumeration of
callers behind it.**

**(b) `parent.is_some()` is not "detached".** The repair in (a), and Task 8's own return path
before it, both derived "is this session a detached background child" from
`SessionSummary::parent.is_some()`, on the documented theory that `.parent` is set only by
`StoreOp::BeginChild`. False: `Request::CreateSession { parent }` lets an ordinary client set the
identical field, which is exactly what §6.4's "a detached child is an ordinary session with an
ordinary id" row makes possible and what Task 5's interrupt cascade relies on generically. Plain
client-linked lineage sessions were therefore wrongly `NoAsk`-wrapped, and their ordinary turn
ends were misread as child settlements — appending spurious `ChildSettled` events and starting
unscripted wake-up turns. Repair: `Server::detached_children: BTreeSet<SessionId>`, populated in
exactly one place (`Server::handle_begin_child`, reachable only through `StoreOp::BeginChild`),
replacing the heuristic at all three sites. **`parent` is a lineage fact; detachment is a
provenance fact; this spec used one word for both.**

**(4) The paragraph of this spec that implementation falsified.** §6.3's *"The race that would
exist in any other design does not exist in this one"* is **wrong**, and is corrected in place
rather than quietly deleted. It answers "did the parent's turn end between the check and the
inject?" — window-free and irrelevant. The question path (a) rests on is *"will the parent's turn
ever LOOK at this steer?"*, which the registry cannot answer, because `core::turn` polls
`TurnControls` at exactly one site. A detached child with a one-step turn settles squarely inside
the parent's final step, and the settlement was observably, reproducibly lost. The repair is
`Server::pending_child_follow_ups` plus `StoreOp::SteerAcked` (§6.3's own correction block). It
adds no scheduler and it does not weaken §2.2 property 5 — it establishes that property 5 does
not, on its own, say what §6.3 claimed it said.

**(5) The mechanism-removal sub-prediction is PARTLY true, and the honest split matters.** §0.1's
sharpest claim was that this pipeline removes more mechanism than it adds.
- **Removed for real:** the four-field `Option`-take / `Rc<RefCell<_>>`-share / restore turn dance
  is gone from five of its six sites (Task 2) and from the sixth (Task 3); `Connections::is_idle`
  no longer feeds `ControlEvent::Disconnected` (§4.2.1, Amendment 11), and
  `disconnect_mid_turn_closes_the_turn_durably` was deleted rather than re-ignored because the
  behaviour it pinned is now the repair, not the contract.
- **Not removed:** §4.4's other three named mechanisms — `ControlInbox`'s deferred `VecDeque`,
  `classify_mid_turn`'s `initialize`/`stream/subscribe` seam service, and the `Inbound::Connected`
  redelivery dance — are **dead in production and still in the tree**. Every `serve`/`serve_stdio`
  and `Listener::run` daemon threads its turns, so nothing production-shaped reaches them; a bare
  `Server` driven through `handle`/`handle_emit` (Global Constraint 4's inline path, now test-only)
  still does, and ~6 `controls.rs` tests plus all of `multi_client_e2e.rs` pin them. Deleting them
  blind, with no compiler, is what cost this pipeline nine hours once (below), so the deletion was
  named as **Task 4b** and deliberately not attempted. **§4.4's "the pipeline pays for itself in
  mechanism" is therefore a claim in credit, not a claim collected.**
- **CLAUDE.md's dispatch-thread IO list did shrink for the first time in this repo's history** —
  entry 3 (MCP pool IO on `turn/submit`) is struck — but **two thirds of Amendment 6's predicted
  text did not land and both divergences are recorded**: entry 4 (hooks) did **not** narrow, because
  `dispatch_user_prompt_submit_hook` still runs on dispatch for both paths, before the branch
  point; and entry 2 (skills) was **not** split, for the same reason. Moving session-lifecycle
  hook/skill IO off the dispatch thread stays §3.4 / §11 Q2's own deferred trigger.

**(6) The forced-line predictions, against §9.2's and the plan's.** `crates/tui/` was predicted
**non-zero, ≥2**, deliberately and with the mechanism named. Measured: Task 6 forced **three**
production arms, not two — `render.rs`'s `ErrorData::TurnInFlight` arm and `app.rs`'s
`Response::TurnSubmitted { session, turn }` destructuring site, both predicted, **plus
`trace_stats.rs`'s `ChildDetached` arm**, which §9.2 did not name. That third arm is the exact cost
permission-modes recorded one item earlier as its own falsified sub-prediction — *"`crates/tui`
now has an exhaustive match over `JournalEvent` as well as over `Response`, so every future
`JournalEvent` variant costs that crate a forced arm"* — and this spec, written the same day, did
not carry it forward. **The prediction held on its floor and missed its mechanism.**
`crates/cli/` was predicted ≥1 and measured exactly **1** forced arm (`render.rs`'s
`TurnInFlight`, 7 lines with its doc); its other 15 production lines
(`config.rs`/`main.rs`) are Task 9's deliberate `[concurrency] max_turns` wiring, **7 lines in
`main.rs` against a ≤10 prediction**. `crates/gateway/src/` was predicted ≤5 production lines for
Task 5's idle predicate and measured **2 functional lines across two tasks** — the
`&& server.turns_idle()` conjunct (Task 5) and `Listener::run`'s own
`server.enable_turn_threads()` (Task 4's routing-debug pass) — the rest of that file's ~200-line
diff being its own `#[cfg(test)] mod tests`. `crates/providers`, `crates/sandbox`, `crates/vcs`,
`crates/mcp`, `crates/hooks` and `crates/tools` changed by **zero lines**, as §10 said they would,
checked commit by commit rather than as one range diff (this branch interleaves permission-modes).

**(7) Costs beyond the file lists, all real, none predicted.** Task 6's `TurnSubmitted` reshape
reached **three files in `crates/server/src/`, ten of `crates/server/tests/`'s e2e suites,
`crates/gateway/tests/scripted_daemon.rs` and `crates/cli/tests/end_to_end.rs`** — Amendment 4
predicted the gateway file by name and nothing else, and the rest is test code, so it costs
nothing against the ~400-line non-test budget while being entirely real. The deeper, recurring
shape: **a response that used to answer at completion and now answers at acceptance invalidates
every test that used it as a synchronization point**, and that class of breakage outnumbered the
compile-forced arms by an order of magnitude. Task 9's `ConcurrencyConfig` (a whole struct, not a
bare field) cost a struct-literal exhaustiveness tax at **thirteen** call sites across `core`,
`cli`, `server` and one `gateway` example — the same tax that cost compaction one line and
subagents nine, an order of magnitude larger here and predicted nowhere.

**(8) Global Constraint 19 (the ~400-line non-test budget) was overrun by three tasks and each
said so** rather than being split after the fact: Task 2 (~600-650), Task 3 (~1560), Task 3c
(~800 more). Task 6, the wire task, came in **under** it at ≈290 production lines across
`events`/`protocol`/`server`/`tui`/`cli`. The coordinator's standing question — whether Tasks 2,
3 and 3c should each have been two tasks — is recorded here unanswered.

**(9) The operational finding, worth more than it looks.** A test waiting forever on an approval
that a threaded turn could not deliver blocked one gate run for **nine hours** of wall clock
(2026-09-19, Task 3c's selector flip) before it was killed. There was no
`.config/nextest.toml` in this repo at all; Task 3c added one
(`[profile.default] slow-timeout = { period = "120s", terminate-after = 2 }`), so a hung test now
FAILS a gate in four minutes instead of blocking it indefinitely. The second-order finding is the
one to keep: **a deadlock introduced by a threading change presents as an infinite gate, not as a
failure**, and a repo with no slow-timeout has no way to tell them apart. A related operational
fact from the batch gate: under `cargo nextest run --workspace` load, seven
`crates/gateway/tests/scripted_daemon.rs` tests time out and pass when run alone — macOS
Gatekeeper's first-launch verification of the freshly built example binary costs roughly 160 s
per spawn under that load. A `--workspace` timeout on that file is a scheduling artifact, not a
regression, and should be re-run in isolation before it is believed.

**(10) Counts at closure.** The coordinator's batch gate measured **2977 workspace tests** with
the seven scripted-daemon timeouts above (each green in isolation); `clippy --all-targets -D
warnings` clean; `python3 scripts/check_boundaries.py` green with no row moved; `web/` vitest
**1128 → 1132** (Task 7) **→ 1148** (Tasks 10/11), `tsc --noEmit` and `eslint` clean;
`JOURNAL_TABLE` shown/hidden **15 / 22 → 16 / 22**; `SessionStatus` variants **5 → 6**;
`ChildStatus` variants **4 → 5**. `crates/server/tests/concurrency_e2e.rs` is new at **12** tests.

**(11) What is NOT done, and none of it is claimed.**
- **Task 4b** — deleting §4.4's three dead-in-production mechanisms, plus L1's
  ack-but-not-applied approval repair and M3's coverage-illusion sentence. Named, owned, unstarted.
- **`web/tests/e2e/concurrent-turns.spec.ts` is WRITTEN AND UNRUN** (two tests plus one
  `test.fixme` for the background-child card, which Tasks 8/9 have now made runnable). No task in
  this plan may run Playwright; the coordinator's batch `npm --prefix web run e2e` is where it is
  owed. **Not claimed as passing.**
- **`AppState.approvals` is not session-keyed** (`web/src/ui/App.tsx`'s `pending =
  state.approvals[0]`, no session filter, not cleared on a switch) — a real, pre-existing gap that
  N concurrent turns make reachable for the first time. The Playwright spec's second test asserts
  the honest requirement; whether the client meets it today is **unverified**.
- **The §5.2 diff-overlap label is not built.** Investigated and declined rather than skipped: no
  data source in the web client retains a past turn's `[TurnStarted, TurnEnded]` interval keyed by
  `(session, turn)`, so the label could only be fabricated or approximated — on a label whose
  entire job is honesty about what a diff might hide.
- **The TUI shows a live-turn marker only for the ACTIVE session's row** — one connection, one
  subscription, so it can vouch for nothing else. web-client.md §13 Q4 stays OPEN for both clients.
- **A detached child's `mode` is its own session's folded `PermissionMode`** (default `Ask`), not
  the parent turn's captured mode a blocking child inherits through `TurnDelegate::parent_mode`.
  Carrying it would widen `StoreOp::StartChildTurn`'s payload. `NoAsk` is mode-independent, so
  §6.6's restored claim holds regardless — but the inheritance asymmetry is real and named.
- **`UserOrigin::FollowUp`'s docstring is still the old sentence in the code.** §6.3's last
  paragraph specifies the replacement text and hooks.md's Gap 2 is amended against it here, but
  `crates/events/src/surface.rs` still reads *"A follow-up the human sent after a turn completed."*
  Task 6 was the only task licensed to touch `crates/events/src/` and did not make this edit. **A
  docs-only closure cannot land it; it is owed as a one-line `crates/events` change**, and until it
  lands, hooks.md Gap 2's own complaint is literally still true of the tree.
- **§11 Q10 (provider rate limits under N turns) and Q11 (refuse vs defer the four exposed
  methods) are OPEN**, unchanged and unargued. Q7 (what `max_turns` is worth) keeps its answer:
  **8 is still an analogy, not a measurement** — `CONCURRENCY_MAX_TURNS` carries that provenance
  verbatim, and the N = 2, 4, 8 sweep Q7 names was not run.
- **Worktree isolation (§5.3) is unbuilt**, as ruled. The Linux-container sandbox run blocked on
  Docker is an unrelated stream and is not this row's debt.

---

## 1. Where the code lives

### 1.1 No new crate, and no `check_boundaries.py` row

The same method diffs.md §1.1 and subagents.md §1.1 each used — ask which `ALLOWED` row would
have to change — gives the same answer as subagents.md's, for a stronger reason: **nothing new is
being added to the system at all.** Every piece this pipeline needs already exists and is owned by
`crates/server/`: the inbound channel (`controls.rs`), the connection registry and the fan-out
(`dispatch.rs`), the writer threads (`transport.rs`), and the store (`store.rs`). What changes is
*which thread calls `Agent::run_turn`*.

> **Ruling: `crates/server/` is the whole of the Rust change, plus one variant each in
> `crates/events` and `crates/protocol` and the forced arms those cost. `core`, `providers`,
> `tools`, `sandbox`, `vcs`, `mcp`, `hooks` and `gateway` gain no new type and no new trait; `core`
> gains one `Delegate` method (§6.2) and nothing else.** `scripts/check_boundaries.py` is not
> edited: no row's `ALLOWED`, `EXTERNAL` or `DEV_ALLOWED` set moves in either direction.

**`core` does not learn that turns are concurrent, and that is the test of whether this design is
right.** `Agent::run_turn` is handed an `EventSink`, a `Policy`, an `Approver`, a `Controls` and a
`Delegate` exactly as today; whether the sink writes through an `Rc<RefCell<SessionStore>>` or
through a channel is `server`'s business, which is precisely what the `EventSink` seam was defined
for (CLAUDE.md, Seams). If a task finds itself adding a "concurrency" concept to `crates/core/`,
that is a design defect to raise, not a scope to widen.

### 1.2 What this subsystem is not

- **Not an executor.** There is no scheduler, no work-stealing, no task queue and no `Future`.
  One turn gets one OS thread for its own duration, which is the same unit `std::thread::scope`
  already hands every overlapping tool call (`core::dispatch::start_call`).
- **Not the step multiplexer.** subagents.md §2.4 rejected Option C in passing — *"it reinvents by
  hand, without ecosystem support, exactly the executor `tokio` was rejected to avoid"* — and §2.5
  below re-prices it against this design rather than inheriting the rejection unexamined.
- **Not a second writer.** §3 is the whole of this spec's answer, and the answer is that the
  number of writers stays exactly **one**.
- **Not multi-project.** gui.md §3.2 is unchanged and unweakened: one daemon per project
  directory, one file, one writer. This pipeline makes the *sessions inside one daemon*
  concurrent; it does not make one daemon serve two projects.
- **Not a change to the client's slot discipline.** web-client.md §4.3's "exactly one ordinary
  request in flight" is a *transport* rule about request ids, not a turn rule, and it survives
  untouched — see §9.1, where it turns out to be the reason the web change is small.

---

## 2. The execution model

### 2.1 The collision, restated — and which of its three facts actually moved

subagents.md §2.1 stated three facts, each "independently non-negotiable in this workspace." They
are restated here with their status under this spec, because a reader's first question is which
invariant is being spent.

| Fact | Status |
|---|---|
| **1. One turn runs at a time, server-wide** (gui.md §3.6) | **This is the one being spent, and it is the only one.** It was always a *consequence* — `transport::dispatch_loop` blocks inside `Server::handle_emit` for a frame's whole duration, and a `turn/submit` frame's duration is a turn — never an invariant with its own justification. gui.md §3.6's own text calls it "honest and cheap" and "the direct denial of the most-cited reason to open a GUI" |
| **2. One writer per SQLite file, and the design has no way to express two** (server-crate.md §6.1) | **Unchanged, and strengthened.** §3 makes `SessionStore` *unreachable* from a turn thread rather than merely uncontended on one. Today the single-writer property holds because `Server` never crosses a thread; after this spec it holds for the same reason, with the same words |
| **3. No async runtime** (CLAUDE.md) | **Unchanged.** `std::thread`, `std::sync::mpsc`, `std::sync::Arc`. Zero new dependencies; `tokio 0` stays a measured figure |

server-crate.md §6.4.4's rejection row — *"run the turn on its own thread, keep dispatch free …
Requires `SessionStore`/`Server` behind `Arc<Mutex<_>>` … or a second store connection"* — is a
**true disjunction over the options it considered and an incomplete enumeration of the options
that exist**. It names two ways to give a turn thread access to the store and rejects both. It
does not consider the third: give the turn thread **no access to the store at all**, and let it
ask.

That is this spec, and it is worth saying plainly that §6.4.4 was not wrong. Its second reason —
*"it buys nothing: the turn's seams are precisely where control input is consumable anyway"* —
was correct about **steering**, which is what it was ruling on. It is not correct about
**throughput**, which is what this spec is ruling on, and which §6.4.4 never claimed to price.
The rejection is narrowed, not reversed; §12 Amendment 3 carries the text.

### 2.2 The ruling

> **Ruling: ONE TURN PER SESSION, N SESSIONS CONCURRENTLY. Each turn runs on its own
> turn-runner thread, which owns its whole `Agent`. The dispatch thread stops running turns and
> becomes an APPEND SERVER: it keeps sole ownership of `SessionStore`, `Subscriptions`,
> `Connections` and the new turn registry, and it serves every turn thread's store operation over
> the SAME single inbound channel the reader threads already use. No `Arc<Mutex<SessionStore>>`,
> no second connection, no executor, no `tokio`.**

```
 reader threads            dispatch thread (the append server)              writer threads
 (1 per connection) ─┐     owns SessionStore  (the ONE writer)         ┌─▶ (1 per connection)
                     ├mpsc▶ owns Subscriptions + Connections ──────────┤
 turn-runner threads ┘      owns the turn registry + approval registry └─▶ local_writer
 (1 per RUNNING turn)       routes control frames by session id
        │                                     │
        └── owns its own Agent, Provider, ─────┘  one reply channel per turn thread
            tools, Approver, Delegate            (Seq, ModelContext, ApprovalId, …)
```

Five properties, each of which is the reason a cheaper-looking design was not taken:

1. **One channel, not two.** A turn thread sends `Inbound::Store(StoreOp)` on a *clone of the same
   `Sender<Inbound>`* a reader thread sends `Inbound::Frame` on. `std::sync::mpsc` has no
   `select`, and server-crate.md §6.4.4 already rejected side channels on exactly that ground
   ("the idle path forces dispatch to poll multiple channels with no `select` in
   `std::sync::mpsc`"). The same argument, one sender later.
2. **Ordering between a client frame and a turn's append is pipe order**, observable in one
   place, for the same reason §6.4.4 gave for control frames. There is no cross-channel race to
   reason about because there is no second channel.
3. **The fan-out does not move.** `stream/event` is still pushed by the thread that owns
   `Subscriptions` and `Connections`, in `ConnectionId` order, immediately after the append
   commits — byte-identical to today. server-crate.md §6.4.2's append-time-flush contract is
   enforced *more* structurally than before: a turn thread has no way to emit a frame except by
   asking the thread that owns the registry.
4. **`Server::handle_emit` stays a pure `(state, frame) -> Vec<frames>` function that spawns no
   socket of its own** — and it gets dramatically *more* pure, because its longest call stops
   being "a whole turn" and becomes "one SQLite commit plus a fan-out."
5. **The turn registry is single-threaded state.** `BTreeMap<SessionId, LiveTurn>` on the dispatch
   thread. Every question this spec has to answer about races — "did the parent's turn end before
   the child's result arrived?", "is a turn already running for this session?", "which turns are
   descendants of this one?" — is answered by reading a map on one thread, with no lock and no
   window. §6.3 leans on this hard.

**`LiveTurn` is also where the turn's dispatch-side tail lives, and the field list is part of the
ruling.** Today `dispatch_submit_turn` does work on *both* sides of `Agent::run_turn` that a reader
will otherwise assume disappeared: it captures the `Baseline` workspace snapshot before the turn,
and after the turn it appends `McpServerObserved`, captures `Head`, appends `WorkspaceSnapshotted`
and only then answers the request. The turn thread does none of that — it is store-bound work and
the store is dispatch's. So the tail moves to the `Inbound::TurnFinished` handler, and every value
it needs is carried in the registry entry rather than re-derived:

```rust
struct LiveTurn {
    session: SessionId,
    turn: TurnId,
    parent: Option<SessionId>,          // the interrupt cascade and §6.3's routing
    controls: Sender<ControlEvent>,     // §4.1
    // the dispatch-side tail, captured at acceptance (§3.4's vcs row):
    repo_root: Option<String>,
    turn_ref_segment: String,
    commit_timestamp: i64,
    mcp_observations: McpObservationHandle,
}
```

There is **no** `Sender<StoreReply>` on this struct: the reply channel belongs to the turn thread
and rides each `StoreOp`, because a registry entry outlives no operation (§3.2 row 6).

### 2.3 What makes it affordable: only handles cross, never parts

The reason this is a tractable change rather than a rewrite is a single observation that a reader
should check rather than take on trust:

> **The `Agent` is built ON the turn thread. Nothing `!Send` ever crosses a thread boundary,
> because nothing `!Send` is ever constructed on the wrong side of one.**

**`Agent` is not `Send`, and that is stated rather than left to be discovered.**
`core::turn::Agent<'a>` holds `&'a mut dyn EventSink`, `&'a dyn Clock`, `Vec<Box<dyn Provider>>`,
`Vec<Box<dyn Tool>>`, `Box<dyn Policy>`, `Box<dyn Approver>` and five
`Option<&'a mut dyn …>`/`Option<&'a dyn …>` seams (`controls`, `compaction_hooks`, `delegate`,
`mcp`, `tool_hooks`), and not one of those trait objects carries a `Send` bound. Asking "is `Agent`
`Send`?" is asking the wrong question: `std::thread::Builder::spawn` bounds the **closure**
(`F: Send + 'static`), not the values the closure constructs inside itself. So the discipline is
exactly two rules, and every task is checkable against them:

1. **Everything captured by the spawn closure is `Send + 'static`.** That is why the ingredients and
   the clock become `Arc<dyn …>` rather than staying `Box` or becoming `&`: a borrow of a dispatch-
   thread field is not `'static`, and `Box<dyn AgentIngredients>` cannot be shared by two turns.
2. **Everything `!Send` is constructed after the closure starts running**, on the turn thread's own
   stack: the `TurnSink`, the `ChannelBlobs` it owns, the `TurnControls`, the `ChannelApprover`, the
   `Delegate`, the hooks, and the `Agent` that borrows them.

`AgentIngredients::build` returns the `Provider`, the tool catalog, the `Policy`, the `Approver`
and the `SessionConfig`. Call it on the turn thread and every one of those is born there and dies
there. What actually has to cross is a short list, and every member of it is already `Send`:

| Crossing | Today | After | `Send`? |
|---|---|---|---|
| The ingredients | `Server.ingredients: Box<dyn AgentIngredients>` | `Arc<dyn AgentIngredients>`, cloned per turn | **already** — `pub trait AgentIngredients: Send + Sync` (`dispatch.rs:137`) |
| The core clock | `Box<dyn CoreClock>` | `Arc<dyn CoreClock>` | **already** — `pub trait Clock: Send + Sync` (`core/src/sink.rs:207`) |
| The sink | `StoreSink` over `Rc<RefCell<SessionStore>>` — `!Send` | `TurnSink { ops: Sender<Inbound>, replies: Receiver<StoreReply> }` | **yes**, by construction |
| The blob resolver | `&dyn BlobSource` into the store | `ChannelBlobs`, a `BlobSource` that round-trips on the same channel | **yes** (§3.3) |
| Controls / approvals | `Rc<RefCell<ControlInbox>>` — `!Send` | `TurnControls { rx: Receiver<ControlEvent>, ops: Sender<Inbound> }` | **yes** (§4.1) |
| Hooks config, MCP pool, hook reaper | `Arc<HookConfig>`, `Arc<Pool>`, `Arc<Mutex<DetachedReaper>>` | unchanged | **already** — all three are `Arc` today |
| The request payload | `SessionId`, `Vec<ContentBlock>`, `AgentConfig`, skills | moved into the thread | **yes**, plain owned data |

**Not one of `core`'s traits gains a `Send` bound.** `Approver`, `Provider`, `ToolHooks`,
`CompactionHooks` and `Delegate` stay exactly as they are, because their implementors are
constructed on the thread that uses them. `Policy: Send + Sync`, `Tool: Send + Sync` and
`McpOperations: Send + Sync` already carry theirs and are unaffected.

That three-crate audit — ingredients and clock from `Box` to `Arc`, and nothing else — is the
whole `Send` cost of the pipeline, and it is the number the plan's Task 1 is sized against.

### 2.4 What it costs, priced rather than glossed

subagents.md §2.3 priced nested-blocking's costs honestly and this section owes the same.

| Cost | Detail |
|---|---|
| **Every `EventSink` call becomes a channel round trip** | An append on the turn thread is now `send` + `recv` instead of a direct `borrow_mut()`. The round trip is sub-microsecond against a SQLite commit measured in hundreds of microseconds, so the *ratio* is right — but it is not zero, and a streaming turn appends once per `StreamDelta`. **Mitigation, ruled rather than hoped**: `append_batch` already exists and is already the path for a turn's frame and for synthetic-result batches; nothing new batches, and if the delta rate proves to be the cost, that is a measured finding for §11 Q1 rather than a speculative optimisation here |
| **The dispatch thread is now a global serialization point for appends** | Two turns appending at the same instant serialize behind one thread. That is *correct* — they serialize behind one SQLite writer either way — but it means the dispatch thread's own blocking work stalls every turn, which is why §3.4 records `session/create`'s hook and skill IO as a real cost |
| **N turns means N provider connections, N tool subprocesses and N sandboxed `bash` children** | Bounded by `[concurrency] max_turns` (§4.3), not by the operating system. A daemon that runs eight turns holds eight `ureq` sockets and up to eight concurrent `bash` children in one project directory |
| **Two turns share one working tree** | The benefit subagents.md §2.3 explicitly banked — *"nested-blocking makes the shared-workspace question disappear … we lose it the day §2.4's deferral is lifted"* — is spent here, in full, on purpose. §5 is the whole of what is done about it, and what is done is honesty plus a bound, not isolation |
| **A `turn/diff` may contain another turn's edits** | The direct consequence of the row above, called out separately because it is a *wire-visible* degradation of an existing feature rather than a new risk (§5.2) |
| **`Response::TurnSubmitted` stops carrying the turn's outcome** | It has to: the response is emitted at acceptance, not at completion. Its own docstring already said the detail belongs on the stream; this makes that true (§4.3) |

### 2.5 The alternatives, priced

**A — `Arc<Mutex<SessionStore>>` + N turn threads.** Rejected. server-crate.md §2.3's "single
writer as a convention, not a type" regression is the standing reason, and there is a second,
sharper one this spec can now state: a `Mutex<SessionStore>` protects *one call*, and the
operations that must be atomic are *sequences* — `context()` then `append()` at a step boundary,
`create_session()` then `author_preamble()` at a child spawn, the read-modify-write on
`sessions.next_seq`. Expressing those under a `Mutex` means holding the guard across a provider
round trip, which is a global lock held for seconds, which is this design with worse latency and
no type-level guarantee. Ownership is strictly better than a lock here, and cheaper.

**B — a dedicated store thread, separate from dispatch.** Rejected in passing. It splits the owner
of `SessionStore` from the owner of `Subscriptions`/`Connections`, so every append needs a second
hop to reach the fan-out, and the two threads then need their own ordering discipline between
them. Dispatch already owns all four things; making it the append server is strictly fewer moving
parts and zero new ordering questions.

**C — a second `SessionStore` per turn over the same file.** Rejected. WAL admits N readers and
exactly **one** writer; a second writer connection buys `SQLITE_BUSY` and a forked in-memory
residency map (`SessionStore.open: BTreeMap<SessionId, LoadedSession>` holds `next_seq`, the
poison flag, `last_turn`/`last_step` and the frozen skills catalog — two copies of that is two
truths). `BlobReader` remains the one sanctioned read-only exception and this spec does not widen
it (§3.3).

**D — N files, N stores, N dispatch threads.** Rejected, by subagents.md §3.3 unchanged: it makes
gui.md §3.2 false, and it breaks `session/list`, `stream/subscribe`, `log/events`,
`session/resume`, `turn/diff` and `log/export`'s one-file-is-the-whole-truth property, each of
which would then need its own answer.

**E — the cooperative step multiplexer** (subagents.md §2.4's Option C, re-priced rather than
inherited). It round-robins steps of N turns on one thread, buying concurrency with no new thread.
Against *this* design it is strictly worse on three counts: it makes the dispatch thread's unit of
work "one step of N interleaved turns", so `Server::handle_emit` stops being a function over one
frame; it cannot overlap a blocking tool call with anything (a five-minute `bash` still stops the
world, because there is nowhere else to be); and it is a hand-rolled scheduler with no ecosystem
behind it, which is the exact thing `tokio`'s rejection was meant to avoid buying by hand. The
original rejection stands and is now priced against a built alternative rather than against
nothing.

---

## 3. The single writer, stated precisely

### 3.1 The invariant, in the form it must be checkable

> **Invariant: at every instant, exactly one thread may name a `SessionStore`, and it is the
> dispatch thread. `SessionStore` is neither `Send` nor `Sync` (it holds a
> `rusqlite::Connection`), it is never wrapped in `Arc`, `Mutex` or `RwLock`, and it is never
> moved. Every write to the database in this process originates from one `Server` value on one
> thread, exactly as it does today.**

That sentence is *identical in force* to server-crate.md §6.1's. What changed is not the
invariant but the population of threads that want to write, and the answer for the new population
is that they do not write — they send a request to the thread that does.

**How N concurrent turns append to one `SessionStore`:** they do not append. They send
`Inbound::Store(StoreOp)` and block on their own reply channel until the dispatch thread has
executed the operation and fanned out its events. Appends from two turns interleave at the
*channel*, are executed one at a time by one thread against one connection, and each turn's own
appends stay in that turn's issue order because a turn thread has exactly one operation
outstanding at a time. **A session's `Seq` sequence is therefore totally ordered and gap-free by
construction, and no session's log can interleave with another's, because `events` is
`PRIMARY KEY (session, seq)` and `Seq` is minted per session** (`schema.rs`'s own note).

> **Ruling: a reply that never comes is a `SinkError`, not a hang.** A turn thread's
> `Receiver<StoreReply>::recv()` returns `Err(RecvError)` exactly when the dispatch thread dropped
> the operation's `Sender` without answering — a dispatch-side panic, or `dispatch_loop` having
> broken. That maps to the existing `SinkError` category the turn already knows how to end on, so
> the turn closes at its next seam and the thread exits through the ordinary
> `Inbound::TurnFinished`. It is never an `unwrap()`, never a `panic!`, and never a blocking wait
> on a channel with no sender: a turn thread that outlives its append server must die, not spin.

**WAL is not load-bearing for this and the spec says so, to stop a future reader from assuming
it is.** `journal_mode = WAL` + `synchronous = NORMAL` are already set (`schema::initialize`) and
their job is what it has always been: admitting `BlobReader`'s concurrent reads alongside the one
writer. This pipeline adds no reader and no writer, so it neither needs WAL nor is made safe by
it. A design that *did* need WAL to be safe would be design C above, and C is rejected.

### 3.2 Every lock, named

The list is short on purpose, and a task that adds an entry to it has found a spec defect.

| # | Lock | Scope | Status |
|---|---|---|---|
| 1 | **None over `SessionStore`** | — | The point of §3.1. A `grep`-shaped test asserts no `Mutex<SessionStore>`/`RwLock<SessionStore>` exists in the tree |
| 2 | **None over `Subscriptions`, `Connections`, the turn registry, or the approval registry** | — | All four are plain fields of `Server`, owned by one thread, unreachable from any other |
| 3 | `Server.hook_reaper: Arc<Mutex<DetachedReaper>>` | pre-existing (hooks.md §6.2) | **Now genuinely contended** — two turns can spawn detached hook children at once. Held only across `push` and `try_wait`, never across a blocking `wait()`; that discipline exists already and becomes load-bearing rather than incidental. Pinned by a test |
| 4 | `hephaestus_mcp::Pool`, reached as `Arc<Pool>` through `McpAdapter` | pre-existing (mcp.md §2.5) | Already `Send + Sync` behind `McpOperations`. **An audit, not an assumption**: the plan's Task 1 reads the pool's interior mutability and records whether two concurrent `mcp_call`s against one stdio child are serialized correctly, or whether that is a gap to file |
| 5 | `mcp::PinStore` | pre-existing | A second file with its own writer. Same audit, same task, same outcome shape: confirmed-safe or filed |
| 6 | The per-turn reply channel | new | A rendezvous, not a lock. ~~One `Sender`/`Receiver` pair per turn thread, created once at turn start (never per operation — a turn appends thousands of times and per-call channel allocation would be the pipeline's dominant cost), and dropped when the turn ends.~~ **Corrected at implementation time — see the ruling below this table** |

> **Row 6 corrected 2026-09-19 (concurrent-turns-plan.md Task 2, reconciled into this file by Task
> 13 — the task that wrote the code flagged it for the spec owner rather than editing the spec
> from a code task).** *"Created once … reused for every operation"* is not merely a performance
> choice; **it is unimplementable against `std::sync::mpsc`'s own liveness signal**, and it hung.
> `TurnSink`/`ChannelBlobs` first held a permanent `Sender<StoreReply>` clone as a struct field and
> cloned it onto each outgoing `Inbound::Store`. Because `self`'s own clone stays alive for the
> whole `&self`-borrowed duration of the call, the sender count can never reach zero, so mpsc's
> *"all senders dropped ⇒ `Err(RecvError)`"* signal can never fire — no matter what the dispatch
> side does with its own clone. A dispatch-side drop (or a panic before `reply.send`) was therefore
> indistinguishable from a slow answer, and `TurnSink`'s own
> `a_reply_that_never_comes_is_a_sink_error_not_a_hang` test hung forever rather than failing.
> **Ruling: one fresh, single-use `mpsc::channel()` per `StoreOp`/`Blob` call**, so the reply
> `Sender` riding the message is the only sender for that channel and a dispatch-side drop
> collapses the count to zero immediately. The feared cost is one small heap allocation per
> operation, negligible beside the SQLite commit each `StoreOp` already waits behind (§2.4); the
> avoided cost was the whole liveness property. **Rejected: an invented timeout** —
> `turn/compact`'s inline provider round trip (§3.4) can legitimately stall the append server for
> a full model call with no safe upper bound to race against. The general finding: *reusing one
> `Sender` across many operations trades away the only end-of-life signal the channel has, and no
> test written against such a design can tell a hang from a wait.*

**`git` is the sixth thing that looks like a lock and is not one.** `vcs`'s workspace snapshot
drives the `git` binary, which takes `index.lock`. Capture is a `server`-side operation appended as
`WorkspaceSnapshotted` at the turn boundary, and this spec **keeps it on the dispatch thread** —
`Baseline` at acceptance, before the thread is spawned, and `Head` in the `Inbound::TurnFinished`
handler (§2.2's `LiveTurn` carries what `Head` needs). So two concurrent turns cannot race
`index.lock`: they are serialized by the same ownership everything else is. What they *can* do is
capture each other's edits, which is §5.2's honesty problem, not a locking one.

**That serialization is bought, not free, and the price is in §3.4.** Two `git` child processes per
turn now run on the append server, so every other running turn's next append waits behind them.
`git` stays here anyway, because the alternative — capture on the turn thread — trades a bounded
stall for a genuine `index.lock` race between N turns, which is the one failure mode this table
exists to prevent.

### 3.3 Blobs: a channel, not a second connection

`EventSink::blobs(&self) -> &dyn BlobSource` cannot hand a turn thread a reference into the
dispatch thread's store.

> **Ruling: `TurnSink` owns a `ChannelBlobs`, a `BlobSource` whose `get(&self, hash) ->
> Option<BlobBytes>` is one round trip on the same channel. `BlobReader`'s read-only-second-
> connection exception is NOT widened.**

`BlobSource::get` takes `&self` and returns owned bytes, so it round-trips with no borrow to keep
alive — and the alternative (a `BlobReader` per turn) fails outright against the `:memory:`
databases most of this repo's tests use, on top of turning a deliberately-one-entry exception list
into an open one. The cheap-looking option is the one that does not work; recorded so nobody
re-derives it.

### 3.4 What still blocks the dispatch thread, honestly

CLAUDE.md enumerates four narrow dispatch-thread IO exceptions. This pipeline changes their
character, and the change is a real result rather than bookkeeping:

| Entry | After this pipeline |
|---|---|
| 1. `models/list` re-discovery | **Unchanged.** Still on dispatch, still bounded, still outside any turn |
| 2. Skill resolution on `session/create` **and `turn/submit`** | **Split.** The `turn/submit` half moves to the turn thread (it happens before `Agent::new`, which is now on the turn thread). The `session/create` half stays on dispatch |
| 3. MCP pool IO on `turn/submit` | **DELETED from the list.** Its own text is *"inside a `Tool::execute` the dispatch thread is already blocked on"* — after this pipeline the dispatch thread is not blocked on it, because `Tool::execute` runs on the turn thread's scoped worker. The entry becomes false and is struck rather than reworded |
| 4. Hook subprocess IO on `session/create`, `session/resume`, `turn/submit`, `session/close` | **Narrowed** to the three session-lifecycle points. The `turn/submit` half (`UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `Stop`, `PostCompact`) moves to the turn thread with the rest of the turn |

**Two dispatch-thread stalls the list never enumerated, named here because concurrency is what
makes them matter.** CLAUDE.md's list enumerates the *exceptions someone argued for*; it has always
mentioned in passing that `SessionStore`'s SQLite calls, `vcs`'s `git` child and `mcp`'s pool run
there too. With N turns, two of those stop being footnotes:

| Not on the list, but on the thread | After this pipeline |
|---|---|
| **`vcs` capture, twice per turn** (`hephaestus_vcs::capture`, `Baseline` at acceptance and `Head` in the `TurnFinished` handler) | **Kept on dispatch, deliberately** (§3.2): it is what makes `index.lock` unraceable. Two `git` children per turn stall every other turn's next append. Bounded by the repository's size, not by a timeout, which is the uncomfortable half |
| **`turn/compact`'s summarization request** (`dispatch_compact` builds providers and runs a **provider round trip** inline) | **The largest stall in the system after this change** — an LLM request on the append server. Before this pipeline it was invisible, because a manual compaction could only ever be served at a turn boundary where nothing else was running. §4.2 refuses it against a session with a live turn; it still blocks every *other* session's appends for the length of one model call |

**The cost that survives, stated rather than buried.** `session/create` and `session/close` still
run a hook child's spawn/stdin/bounded-wait on the dispatch thread, and skill resolution still
reads the skill roots there. While either runs, **every running turn's next append waits**. That
is a new class of stall — it did not exist before, because before there were no running turns to
stall. It is bounded by the hook timeout, it is FIFO, and it is not fixed here. **The repair is
named and not taken**: run the session-lifecycle points on a short-lived worker thread the way a
turn now runs, and have it reply through the same channel. It is deferred because it is a second
application of the same mechanism and would double Task 3's blast radius for a stall the
measurement in §0.1 can detect (§11 Q2) — and the same repair is the obvious home for
`turn/compact` and for `Head` capture, which is why Q2's scope is stated as three callers and not
one.

---

## 4. Control frames, subscriptions, and what gui.md §3.6 becomes

### 4.1 `ControlInbox` splits into a router and a per-turn endpoint

Today `ControlInbox` is one object on the dispatch thread holding the inbound `Receiver`, a
`VecDeque` of deferred frames, the writer `Sender`, and **one** turn context — session plus
`DrainMode` plus the single pending `ApprovalId` — captured by `begin_turn(session, drain_mode)`
(`controls.rs:418`). Every one of those singular nouns is a statement that one turn runs at a
time.

> **Ruling: the inbox splits along the thread boundary it now straddles. The dispatch thread keeps
> a `ControlRouter` — `BTreeMap<SessionId, LiveTurn>` plus `BTreeMap<ApprovalId, SessionId>` plus
> the `ApprovalId` minter. Each turn thread owns a `TurnControls` — its own
> `Receiver<ControlEvent>`, its own latch, its own pending approval. `begin_turn`/`end_turn`
> become registry insert/remove, and the per-turn context is per-turn by construction rather than
> by being the only one.**

Three consequences worth naming individually:

- **`ApprovalId` minting stays on the dispatch thread.** A turn thread asks
  (`StoreOp::MintApproval`), dispatch mints, records `ApprovalId → SessionId`, and broadcasts
  `Notification::ApprovalRequest { approval, session, request }`. Ids come from the one
  `next_approval` counter `Server` already owns, so they stay strictly increasing process-wide —
  which satisfies server-crate.md §6.4.5a's "strictly increasing per connection" and is what N
  independent minters would break.
- **`MintApproval`'s reply is two-valued, because the nobody-is-listening guard reads
  `Connections`.** CLAUDE.md records the rule: a genuine `Ask` with no control writer and an idle
  `Connections` must not wait out the 30-minute fail-closed timeout — it falls back to the
  ingredients-built approver (`DenyingApprover` on every production path) and mints no
  `ApprovalId`. `Connections` stays on the dispatch thread (§3.2 row 2), so the turn thread cannot
  evaluate that guard itself. **The reply is therefore `Minted(ApprovalId)` or `NoListener`, and
  the turn thread consults its own fallback approver on `NoListener`.** This is not a detail: §4.5
  newly permits a turn to run with *no connection attached at all*, so `NoListener` is now a
  reachable steady state rather than a teardown race.
- **The approval registry stops being at-most-one-deep.** server-crate.md §6.4.5a's *"at most one
  entry deep because approvals are serialized by construction"* becomes false; it is now
  at-most-one-per-running-turn. The `BTreeMap` is the whole change, and `-32007`'s wrong-id rule
  is unchanged (a wrong id must not burn the real request).
- **`Notification::ApprovalRequest` already carries `session`.** Two approvals pending on two
  sessions are already expressible on the wire, today, with no protocol change whatsoever. This
  is the single strongest zero in §8's accounting and it is a dividend of gui.md §5.3's
  broadcast-and-first-answer-wins ruling having been made for multi-client reasons.

### 4.2 Every frame, ruled

| Frame | Behaviour | Why |
|---|---|---|
| `turn/steer { session, .. }` | Routed by `session` into that turn's `ControlEvent` channel; consumed at that turn's own step-boundary poll. Sessions with no live turn answer `-32008 NoActiveTurn` on the ordinary path | The frame already carries the session. Routing is a map lookup; `DrainMode` validation now reads the *routed* turn's configured mode rather than "the" turn's |
| `turn/interrupt { session }` | Same routing. **Cascades to every live descendant turn** (walk the registry's `ParentLink` lineage), innermost first | subagents.md §9's ruling, generalised from "the child on this stack" to "every live descendant", because under §6 a descendant is no longer on the parent's stack. Aborting a parent while a detached child keeps running would leave a child with nothing to report to |
| `approval/respond { approval, .. }` | `ApprovalId → SessionId` lookup, then routed to that turn. Unknown or non-pending id: `-32007`, unchanged | |
| `turn/submit { session }` **while that session has a live turn** | **`-32010 ErrorData::TurnInFlight { session }`** — new variant, `NOT_FOUND`-adjacent but its own category: the session exists and is busy | §4.3. Deliberately not idempotent success and deliberately not an implicit steer: the client decides which it meant, and the web client already queues a submit visibly (web-client.md §8.2) |
| `turn/submit` while `max_turns` are already running | **`-32010 TurnInFlight`** as well, carrying the *requested* session — with the bound named in the message | One typed refusal, not two. A second variant for "the server is busy" would be a second name for "come back later" |
| `session/close` on a session with a live turn, or with live descendant turns | **`-32010 TurnInFlight`** | Sealing a log while a turn appends to it is the hooks-plan defect (`CloseSession` sealed the log before `SessionEnd` and that hook's append was silently dropped) with more threads. A typed refusal that says "interrupt first" is honest; a deferred response is a mechanism this protocol does not have |
| `initialize`, `stream/subscribe`, `stream/unsubscribe`, `Inbound::Connected` | **Served on the ordinary `route` path. Their mid-turn seam service is DELETED** | §4.4 |
| `Inbound::Disconnected` | Evicts the connection from `Connections` and drops its `Subscriptions`. **It aborts NO turn.** Turn liveness is the registry's; the connection set's emptiness is no longer evidence about it | §4.2.1 — the rule this replaces is the one §4.5 would otherwise contradict |
| `log/append` on a session with a live turn | **`-32010 TurnInFlight`** | §4.2.1 |
| `turn/compact` on a session with a live turn | **`-32010 TurnInFlight`** | §4.2.1 |
| `session/delete` on a session with a live turn, or with live descendant turns | **`-32010 TurnInFlight`** | §4.2.1 — `session/close`'s twin, and a harder case: it removes rows a turn thread is still appending to |
| `session/resume` on a session with a live turn | **Served: the read is performed, the recovery ladder is skipped** (amended 2026-09-21, concurrent-turns-plan.md Task 4c) | §4.2.1's own amendment — a mid-turn reconnect (§4.5) and opening a working session from the roster (§9.1) are both a resume, and neither is a repair |
| every remaining method — `initialize`, `session/create`, `session/list`, `log/events`, `log/eventsBySeq`, `log/context`, `models/list`, `turn/diff`, `blob/put`, `blob/get`, `skill/list`, `approval/respond`, `turn/steer`, `turn/interrupt` | **Served immediately, in arrival order. The deferred `VecDeque` is DELETED** | §4.4, and §4.2.1 for why the catch-all is an enumeration now |

### 4.2.1 The catch-all is an enumeration, because deleting the deferred queue re-rules every method

The table above used to end in *"everything else — served immediately."* That sentence is what a
reader would write if they thought the deferred `VecDeque` (§4.4 deletion 1) existed only to keep
clients responsive. **It also, incidentally, made every non-control method unreachable while a turn
ran**, and three of them are unsafe the moment that stops being true. This is the one place in this
spec where deleting a mechanism costs a new ruling rather than saving one, and it is written out so
a later reader can tell the ruling from an oversight.

| Method | What it does today | Why it cannot simply be "served immediately" |
|---|---|---|
| `log/append` | `dispatch_append` appends arbitrary `EventDraft`s to any session, with no turn-liveness guard | A client-supplied `UserMessage` landing between an `AssistantMessage` and its declared `ToolResult`s breaks the invariant CLAUDE.md calls a defect rather than a degraded case. The log is not a place a second writer may interleave *semantically*, even though it is a place one may interleave *structurally* |
| `turn/compact` | `dispatch_compact` builds providers and runs a **provider summarization request** inline on the dispatch thread, then applies `Shadow::Replace` | Two separate problems. Against the *target* session it rewrites a context the turn thread is mid-step on, which is the cache-prefix invariant broken from outside. Against *every other* session it holds the append server for a model round trip (§3.4) |
| `session/delete` | Removes the session's rows | A turn thread is still appending to them |
| `session/resume` | Re-runs the recovery ladder over the persisted log | The log is still growing underneath it — **amended 2026-09-21, see below: true of the ladder, false of the read** |

> **Ruling: all four answer `-32010 TurnInFlight` against a session with a live turn (or, for
> `session/delete`, live descendant turns), exactly as `turn/submit` and `session/close` do. One
> typed refusal, one category, one client-side handler.** A `turn/compact` against an *idle* session
> is unchanged and still served immediately — it is an ordinary request, it is simply no longer
> true that "a turn boundary" and "now" are the same moment.

> **AMENDED 2026-09-21 (concurrent-turns-plan.md Task 4c): `session/resume` leaves the list. Four
> methods refuse, not five.** The ruling above was made before this pipeline had ever been run
> end to end against a browser. The first full Playwright run (2026-09-21) measured what the
> fifth entry costs: a **mid-turn reconnect is structurally impossible**, because a reconnecting
> client re-runs its whole entry sequence (`initialize → models/list → session/list →
> session/resume → stream/subscribe`) and hits this refusal on the session it was already
> watching; and **opening a working session from §9.1's roster is structurally impossible**,
> because the sidebar's switch chain is `stream/unsubscribe → session/resume → stream/subscribe`.
> §4.5 requires the first and §9.1 exists for the second, so this section contradicted two others
> in the same document.
>
> The reason given — *"the log is still growing underneath it"* — is **true of the recovery
> ladder and false of the read**, and `session/resume` is both. Two of `repair`'s passes would
> genuinely mis-fire against a live turn: the unpaired-`ChildSpawned` pass would settle a child
> that is still running as `Aborted`, and its synthetic-`ToolResult` pass would answer a `task`
> call that has not returned. (`LogViolation::UnclosedTurn` was never among them —
> `crates/events/src/validate.rs` already excludes a log's own last turn, precisely because
> structure cannot tell "still running" from "crashed mid-turn".) **So the ladder is what a live
> turn skips, and the read is served**: the closed/unknown-session checks, the load, and the
> `next_seq` — nothing else. A session with a live turn is by construction not a crashed one;
> running crash recovery over it was never the honest thing to do.
>
> Two consequences worth stating, because they are what make this safe rather than merely
> convenient. (a) The response shape does not change: `repaired` is empty on that path, and a
> client cannot — and need not — tell "resumed, nothing to repair" from "attached to a running
> turn", since what it does next is `stream/subscribe`, which replays from its own cursor either
> way. (b) **`SessionStart` does not fire for such a resume.** hooks.md §3.1 fires it on
> `session/resume`, but dispatching it APPENDS (`HookInvoked`/`HookSettled`) from the dispatch
> thread — which is exactly what this section refuses `log/append` for. Skipping it preserves the
> property this whole pipeline rests on: **dispatch appends nothing to a session a turn thread
> owns**. A reader arriving is not a session starting.
>
> `log/append`, `turn/compact`, `session/delete` and `session/close` are unchanged, still refuse,
> and still have their own tests.

**Rejected: deferring these four to the target turn's next step boundary** — i.e. keeping a much
smaller `VecDeque`, keyed by session. It preserves today's behaviour exactly and it is the reason
§11 Q11 exists rather than this being closed. It is not taken here because a deferred response is a
mechanism this protocol does not have (the same argument §4.2 makes for `session/close`), and
because re-introducing a per-session deferral queue would re-introduce the thing §4.4 is spending
the pipeline's simplification budget to delete.

**And the `Disconnected` row is a repair, not an addition.** Today `ControlInbox::evict` returns
`Connections::is_idle()` — a **process-wide** predicate — and its callers turn that into
`ControlEvent::Disconnected`, which `core`'s boundary poll turns into `TurnEndReason::Aborted`. So
today the last client going away aborts the running turn. That rule cannot survive this pipeline for
two independent reasons: with N turns it has no answer to *which* turn it aborts, and §4.5
explicitly requires a detached child to keep running with no connection attached — which is
unreachable while the connection set's emptiness is what ends turns. **The connection set stops
being evidence about turn liveness.** A client that wants a turn stopped sends `turn/interrupt`,
which it could always have done.

### 4.3 What gui.md §3.6 becomes

> **Ruling: gui.md §3.6's "one turn at a time, server-wide" becomes "ONE TURN PER SESSION AT A
> TIME, up to `[concurrency] max_turns` sessions concurrently." A session is the unit of
> serialization, and it is the right unit because a session is what has one linear log, one
> `Preamble`, one cache prefix and one `Seq` space.**

```toml
[concurrency]
max_turns = 8          # server-wide ceiling on simultaneously running turns
```

```rust
/// PROVENANCE: openclaw's `DEFAULT_MAX_CONCURRENT_SUBAGENTS = 8` — the nearest corpus figure,
/// and named as an ANALOGY rather than a match: openclaw bounds one agent's children, this
/// bounds one daemon's turns. claude-code's 20 and hermes's 10 are the same species of number.
/// What the bound exists for is stated rather than implied: at N turns this daemon holds N
/// provider sockets and may hold N concurrent `bash` children in ONE project directory (§5).
pub max_turns: u32 = 8;
```

**`turn/submit`'s response moves from completion to acceptance, and `Response::TurnSubmitted`
loses a field.** Today it is `{ session, turn, reason: TurnEndReason }`, emitted after the turn
ends. It cannot carry an end reason it does not yet know, so:

> **Ruling: `Response::TurnSubmitted { session, turn }`. The `reason` field is removed, not made
> optional. The turn's end is observed as `TurnEnded` on the event stream, which every client
> already consumes.**

This is a **reshaped `Response` variant, not a new one** — `Response::VARIANTS` stays 21, the same
shape compaction paid (CLAUDE.md's compaction paragraph: "one `Response` variant and one reshaped
`Request` variant"). And it makes the variant's own docstring true for the first time: *"a client
that wants the detail reads it back off the stream/log rather than this response carrying a second
copy."* `reason` was that second copy. `Response::Interrupted`'s doc — *"`turn/submit`'s own
response reports the aborted reason"* — becomes false in the same change and is amended with it
(§12 Amendment 5).

**No `Capability` arm, and the argument is the protocol version.** A client cannot be attached to
a daemon whose `PROTOCOL_VERSION` differs from its own — the handshake refuses it, and the TUI
refuses *before* connecting by reading the registry record (CLAUDE.md, gateway-crate.md §8.3).
Because §8 bumps `PROTOCOL_VERSION`, **no client that can connect is unaware that turns are
concurrent**, so there is nothing to advertise. A capability that gates no method would make
`Capability`'s own contract false (subagents.md §11.3's argument, reused at its strongest).

**The honest weakness in that argument, priced rather than skipped.** `Capability` gates *methods*;
this change alters *behaviour a client could previously assume* — "at most one turn is running
anywhere" was an unadvertised invariant a client was entitled to hold, and a client that sees two
running turns is looking at a genuinely different server. The reason `±0` is still right is that
the handshake is a **version** gate, not a feature gate: there is no build of any client in this
repo that can reach a post-bump daemon while still holding the pre-bump assumption, because the
version refusal happens first and refuses both directions. Pre-1.0, with no migrations and no
compatibility promise, a version bump *is* the capability announcement. That trade is made once,
here, deliberately — so a future reader can find it rather than concluding the question was never
asked.

### 4.4 What this DELETES — the pipeline pays for itself in mechanism

Three mechanisms exist only because the dispatch thread blocks inside a turn. They stop having a
reason to exist, and a spec that added N turns *and kept* them would be carrying dead weight that
a later reader could not tell from load-bearing structure.

1. **`ControlInbox`'s deferred `VecDeque` and `dispatch_loop`'s "pop the deferred queue, else
   `recv`" branch.** Nothing needs deferring: dispatch never blocks, so an ordinary frame is
   served when it arrives.
2. **`classify_mid_turn`'s service of `initialize` and `stream/subscribe` at the turn's seams**
   (server-crate.md §6.4.4's 2026-08-23 amendment, and protocol-amendments-gui.md §1.4). Its
   entire justification is *"with N connections a five-minute turn would otherwise leave a newly
   attached client unable to complete its handshake"*. There is no five-minute block left to
   escape. `initialize_at_seam`/`subscribe_at_seam` collapse back into the ordinary `initialize`/
   `dispatch_subscribe` they were factored out of.
3. **The immediate-and-redelivered `Inbound::Connected` dance**, whose whole purpose was to let a
   brand-new connection register while a turn held the thread.

And one more, at the layer below: **the turn-scoped `Option`-take/`Rc<RefCell<_>>`-share/
`Rc::try_unwrap`-restore dance on `Server.store`, `Server.subs`, `Server.connections` and `emit`**
(`dispatch.rs`, four fields, four restore sites). It exists because `StoreSink` held a static
`&mut` for the turn's whole duration and something else had to reach the same state mid-turn.
After this spec the store is never borrowed across a blocking call at all — an append is a
statement, not a turn — so the fields go back to being plain fields. That is the single largest
simplification in the change, and the plan's Task 2 is sized around it.

**A pipeline that adds concurrency and removes four mechanisms is the shape this repo's specs keep
finding** (compaction reusing the eviction sequence, hooks authoring nothing). It is recorded here
because it is also the strongest available argument that the design is right rather than merely
possible.

### 4.5 Idle shutdown

Today the daemon exits after 300 s with no admitted connection and no running turn, and the "no
running turn" half is free because a running turn *is* the dispatch thread not reaching the idle
check (`dispatch_loop`'s `connections_idle() && pending == 0`; gateway-crate.md §6.6).

That freeness is spent. A detached background child can be the only thing running, with **no
connection attached at all** — exactly the state the idle clock is built to shut down.

**That state is not reachable today, and making it reachable is §4.2.1's `Disconnected` repair, not
this section's.** Today the last connection going away *ends* the running turn
(`ControlInbox::evict` → `Connections::is_idle()` → `ControlEvent::Disconnected` →
`TurnEndReason::Aborted`), so "a live turn and no connections" never happens. The two rulings are
one change and must land together: without the `Disconnected` repair, this section's ruling is
unreachable; without this section's ruling, the repair produces a daemon that keeps a turn alive
and then times out and kills it 300 seconds later.

> **Ruling: `Server::turns_idle()` — the turn registry being empty — joins the break condition in
> `transport::dispatch_loop` AND the idle branch of `gateway::Listener::run`. The gateway ASKS the
> server; it does not track turns itself.** A daemon with a live turn and no connections stays up,
> finishes the turn, appends its events, and only then becomes eligible to exit. Killing a
> detached child by timing out the process that owns its log would be a silent data loss dressed
> as a resource policy.

The idle *clock* is unchanged (300 s, `IDLE_TICK` 10 s, jcode's number); only the predicate grows
a third conjunct. `IdleClockEvent::Reset` fires on admission as it does now; a turn ending does
not reset it, because a turn ending is exactly when the daemon should start counting.

---

## 5. Two turns, one working tree — the debt this spec inherits

subagents.md §2.3 banked a benefit and named the day it would be spent:

> *"Nested-blocking makes the shared-workspace question disappear … We get the safe answer for
> free, and we lose it the day §2.4's deferral is lifted — which is worth writing down now, so
> the concurrency spec inherits the problem knowingly."*

This is that spec, and it inherits the problem knowingly. It does not solve it.

### 5.1 The ruling

> **Ruling: v1 of this pipeline ships NO workspace isolation. Concurrent turns in one daemon share
> one `cwd`, one filesystem and one `git` repository, and the risk is bounded by
> `[concurrency] max_turns` and reported honestly — not eliminated.**

What that concretely permits, each stated so it cannot be discovered as a surprise:

- **Two turns may edit the same file.** `write` and `edit` are read-modify-write through
  `FsOperations` with no lock and no compare-and-swap; the second writer wins and the first turn
  is not told. deepagents shares the filesystem outright and accepts exactly this
  (`reports/deepagents.md`); we now do too, with the difference that we wrote it down first.
- **Two turns may run `bash` in the same directory at the same time**, subject to the same
  `AllowlistPolicy` and the same `confine` as always — `cargo build` twice concurrently takes
  cargo's own lock, and `git` twice concurrently takes `index.lock`, and both of those produce an
  honest blocking wait or an honest error rather than corruption.
- **A tool's `ToolResult` may describe a world another turn has already changed.** This is a
  degradation of *truthfulness*, not of safety, and it is the reason §5.2 exists.

### 5.2 `turn/diff` degrades, and says so

`WorkspaceSnapshotted` brackets a turn with a baseline and a head object, and `turn/diff` renders
between them (diffs.md §4). With two turns overlapping in wall clock, turn A's bracket contains
turn B's edits. **The diff stays correct about the *workspace*; it stops being a statement about
*this turn*.**

> **Ruling: capture stays on the dispatch thread (serialized, no `index.lock` race, §3.2), the
> event vocabulary does not change, and the honesty is client-side: a diff rendered for a turn
> that overlapped another running turn is labelled as possibly including another turn's changes.
> `VcsStatus` gains no variant and `SCHEMA_VERSION` pays nothing for this.**

The label is derivable from data the client already has — two `TurnStarted`/`TurnEnded` pairs
whose intervals overlap — which is why it costs nothing. diffs.md §3's honest-degradation doctrine
is the precedent: an honest label, never a silent wrong answer, and never an error for a condition
that is not one.

### 5.3 Worktree isolation is deferred, against subagents.md §13 Q5's own instruction

Q5 reads: *"§2.4's unlock makes it mandatory rather than optional, and it should be specced with
that unlock, not after."* **This spec does not do that, and the disagreement is recorded rather
than quietly skipped.**

The reason: hermes's worktree-per-child works because hermes also ships **the parent reviewing and
merging** (`reports/hermes-agent.md` §4). The isolation is the cheap half; the merge is a product
surface — a review UI, a conflict vocabulary, a rule for what happens when a child's worktree
cannot be merged, and a decision about whether a child may see the parent's uncommitted work at
all. Coupling that to this pipeline would make the concurrency experiment untestable until a merge
UI exists, which inverts the order design.md 1.7 asks for: measure the cheap thing, then decide.

**Rejected in passing, with their costs**: (a) a worktree per *turn* rather than per child —
strictly worse, because a human's two concurrent sessions in one project almost certainly *want*
to see each other's edits; (b) a dispatch-owned path-lease table (a turn declares the paths it
will write, dispatch refuses an overlapping claim) — it is a hand-rolled lock manager with a
pessimistic-locking failure mode and no corpus support, i.e. the same species of invention as
Option E.

**Trigger, named so this is a door and not a hole: the first measured lost write** — a turn whose
`write`/`edit` result is contradicted by a later read in the same turn, with another turn's
`ToolResult` in between. Until then, `max_turns` and the label are the answer.

---

## 6. Background subagents: the consumer

subagents.md §2.4 said background children's trigger is *"the concurrent-turns pipeline landing,
and nothing else"*, and that *"when that pipeline is specced, background children are a consumer
of it, and this section is the forward reference it should resolve against."* This section is the
resolution.

> **Ruling: a background child is a `turn/submit` the harness issued instead of a human. It uses
> the SAME turn-runner thread, the SAME registry entry, the SAME store handle and the SAME control
> routing as any other turn. If implementing it requires a second mechanism, the pipeline is wrong
> and the plan must stop and report.**

### 6.1 The tool argument, and the rejection it reverses

subagents.md §7.2 rejected `background: bool` with a specific and now-void reason:

> *"§2.2 forbids the `true` branch. A boolean that can only be `false` is a lie in a JSON Schema,
> and the model will try it."*

The `true` branch is no longer forbidden. The row is reversed with its own text quoted, which is
the form this repo uses for a rejection whose premise expired (§12 Amendment 2).

```json
{
  "type": "object",
  "properties": {
    "description": { "type": "string" },
    "prompt":      { "type": "string" },
    "model":       { "type": "string" },
    "background":  { "type": "boolean", "default": false }
  },
  "required": ["description", "prompt"],
  "additionalProperties": false
}
```

**Default `false`, and the default is a decision.** claude-code, hermes and dsh all background by
default (subagents.md §2.3's table). We do not, for one reason: a blocking child's result is in
the parent's context *at the moment the parent asked for it*, which is what a model expects from a
tool call; a background child's result arrives later, in a different turn, and a model that
spawned five of them has to reason about which came back. Backgrounding is the *right* default for
a fan-out and the *wrong* default for "go find out one thing", and only the model knows which it
is doing. The `prompt_snippet` says so in one line.

### 6.2 The detach receipt

`core::Delegate` gains exactly one method beside `begin` and `run`:

```rust
/// Starts the child's turn on its own turn-runner thread and returns immediately
/// (concurrent-turns.md §6.2). Sits on `begin`'s side of this trait's split, NOT `run`'s:
/// it governs a PRECONDITION (can this turn start at all?) and therefore returns a
/// `Result`, exactly as `begin` does — Global Constraint 8, `Delegate`'s own doc.
/// `run` stays total because it governs an OUTCOME, and nothing here changes that.
/// The child's outcome does NOT come back through this call — it arrives later, as a
/// follow-up on the parent's session (§6.3).
fn detach(&mut self, child: &SessionId, brief: Vec<ContentBlock>) -> Result<(), DelegateRefusal>;
```

**An earlier draft of this block said *"TOTAL, like `run`: a refusal is a value, never an `Err`"*
over that exact signature. It was self-contradictory and is corrected here rather than left for an
implementer to copy verbatim.** The `Result`/total split in `core::delegate` is load-bearing — a
refusal means no child turn started and therefore no `ChildDetached`, the same way `begin`'s
refusal means no child exists and therefore no `ChildSpawned`.

`core::dispatch::run_delegated` gains one branch, between steps 2 and 3 of its existing five-step
sequence, and nothing else moves:

1. `delegate.begin(&req)` → `Err(refusal)` ⇒ record a `ToolFailure`, **no `ChildSpawned`**
   (unchanged — nothing was spawned).
2. `sink.append(ChildSpawned { child, call })` into the parent's log (unchanged).
3. **If `background`:** `delegate.detach(&child, brief)`, then
   `sink.append(ChildDetached { child, call })`, then `record_result` with the receipt below —
   `ToolOutcome::Ok`, and the parent's step continues immediately.
   **Else:** `delegate.run(...)`, `sink.append(ChildSettled { .. })`, `record_result` (unchanged).

```
[child session s-2026-09-19-0007 — started in the background. Its result will arrive as a
 follow-up message in this session when it settles; you do not need to wait for it, and you
 cannot read it before then.]
```

Three details that are rulings, not defaults:

- **The receipt is `ToolOutcome::Ok`, not `Synthetic`.** Something real happened and it succeeded:
  a session was created and a turn was started. `SyntheticReason` gains no arm.
- **It names the session id**, for the same reason §7.3's blocking header does: the parent can cite
  it, a human can open it, and a UI can join it to `ChildSpawned`/`ChildDetached`.
- **It tells the model it cannot wait**, because the alternative is a model that burns steps
  polling. There is no `wait_for_child` tool and this spec does not add one (§11 Q4).

**Global Constraint 6 is unchanged**: the `task` call gets exactly one `ToolResult` at its declared
slot, and it gets it inside the step that made the call. Backgrounding changes *what* the result
says, never *whether* there is one.

### 6.3 The return path

> **Ruling: the child's result reaches the parent as a follow-up `UserMessage`, carrying
> subagents.md §7.3's framing header verbatim. `ChildSettled` is appended to the parent's log by
> `server` — the one place this spec departs from subagents.md §8.3's "the parent's log is
> `core`'s to write" — because at that moment no `core` frame is on the parent's stack to write
> it. `UserOrigin::FollowUp`, not `Synthetic` as originally ruled here — corrected at
> implementation time; see step 4's own note below for why.**

The sequence, all of it on the dispatch thread, which is why there is no race to reason about:

1. The child's turn-runner thread finishes and sends `Inbound::TurnFinished { session: child, .. }`.
2. Dispatch removes the child from the turn registry, reads the child's final `AssistantMessage`
   out of the child's own log, and maps `TurnEndReason → ChildOutcome` exactly as
   `TurnDelegate::run` does today.
3. Dispatch appends `ChildSettled { child, outcome }` **to the parent's log**.
4. Dispatch delivers the framed text into the parent, choosing between two existing paths by
   reading one map:
   - **the parent has a live turn** ⇒ enqueue on that turn's follow-up queue, through the exact
     `turn/steer` machinery, so `turn.rs`'s outer loop drains it and reopens the *same* turn
     (CLAUDE.md, "The loop"). The child's answer lands in the turn that asked for it.
   - **the parent has no live turn** ⇒ start one, exactly as `turn/submit` would, with
     `TurnTrigger::UserInput` and the message's own `origin: Synthetic` recording that no human
     typed it (subagents.md §4.2's precedent, reused rather than extended). It carries an **empty
     skills list and no injections** — a human's `turn/submit` carries the skills the human picked,
     and the harness picks none on their behalf.
     >
     > **Corrected at implementation time (concurrent-turns-plan.md Task 8, 2026-09-20): `TurnTrigger::
     > FollowUp`, not `UserInput`.** `core::turn::origin_for_trigger` has no seam through which a
     > caller can override a `TurnTrigger::UserInput` turn's own content origin away from `Human` —
     > and Task 8's own scope (Global Constraint 15: `core` gains exactly one `Delegate` method and
     > the `background` argument's plumbing, nothing else) forbids widening that seam or adding a
     > new `TurnTrigger` variant to get `Synthetic` honestly. `TurnTrigger::FollowUp` already exists,
     > already means *"the harness continued automatically after a completed turn"* (its own doc),
     > and already maps to `UserOrigin::FollowUp` — which is also what path (a) above already
     > produces (`SteeringQueues`' own `SteerChannel::FollowUp` drain). Reusing it here means BOTH
     > halves of this return path converge on the identical, honestly-labelled origin instead of
     > disagreeing, at the cost of this ruling's own literal `Synthetic` — struck and replaced by
     > `FollowUp` below and in the "`UserOrigin` gains no arm" paragraph just after this list.
5. If the parent session is **closed or deleted**, nothing is injected; `ChildSettled` is not
   appendable to a sealed log either. §4.2 makes both unreachable by refusing `session/close` *and*
   `session/delete` while descendants run — and the child's own log is complete regardless, which is
   the property that makes the failure mode "an orphan you can open" rather than "a loss."

> **Ruling: the wake-up turn in path (b) is EXEMPT from `[concurrency] max_turns`, and dropping it
> is never an option.** `turn/submit` at the ceiling answers `-32010 TurnInFlight` (§4.2), but path
> (b) has no client to refuse: `ChildSettled` is already in the parent's log by step 3, so a
> refusal that is not delivered anywhere is a **silent loss of exactly the work this pipeline
> exists to produce**. The exemption is also close to free in the common case, because the same
> `TurnFinished` handler is releasing the settling child's own registry slot one step earlier — so
> a wake-up started here is usually net-zero against the ceiling rather than net-plus-one.
>
> The honest cost: a fan-out of three detached children all settling at once can push the registry
> to `max_turns + 2` for as long as three wake-up turns overlap. That is a bound violated by a
> bounded amount, for a bounded reason, and it is strictly better than the alternatives —
> **rejected: drop it** (data loss), **rejected: queue it until a slot frees** (a second scheduler,
> Option E by the back door, with its own starvation question and no bound on how long a child's
> answer sits unread).

**The race that would exist in any other design does not exist in this one.** "Did the parent's
turn end between the check and the inject?" has no window, because the check (`registry.get`), the
turn-start and the turn-finish are all writes to one map on one thread. This is the payoff §2.2
property 5 was banked for, and it is why the return path needed no new mechanism.

> **Corrected at implementation time (concurrent-turns-plan.md Task 8, 2026-09-21): the paragraph
> above answers the wrong question, and path (a) needed one small mechanism after all.** "Did the
> parent's turn end between the check and the inject?" is indeed window-free — but that was never
> the question path (a) actually depends on. The real one is *"will the parent's turn ever LOOK at
> this steer?"*, and the registry cannot answer it: `core::turn`'s loop polls `TurnControls` at
> exactly one site, the top of each step iteration, and decides whether to reopen by checking only
> what that poll already enqueued. A steer that arrives while the parent is running its **final**
> step is therefore pushed into a `RoutedInbox` that is never polled again, and the turn ends
> without it — while the registry entry stays present for that whole window, because it is removed
> only when `Inbound::TurnFinished` arrives. A detached child with a short turn settles squarely
> inside that window; this was observed as a real, reproducible loss
> (`crates/server/tests/subagents_e2e.rs`'s `background_task_call_gets_an_immediate_receipt_and_
> later_rewakes_the_parent_with_the_childs_result`: `ChildSettled { Completed }` in the parent's
> log, and then no follow-up, ever).
>
> The fix keeps both paths and adds no scheduler: dispatch **books** each steered settlement body
> as undelivered (`Server::pending_child_follow_ups`) before sending it, and `StoreOp::SteerAcked`
> — the turn thread's own report that `SteeringQueues::enqueue` appended `SteeringEnqueued`
> durably — clears the booking. Both messages travel the one `Sender<Inbound>` every turn thread
> shares, so an ack for a steer the turn really did take is always processed before that turn's
> own `TurnFinished`; "still booked when the parent's turn finishes" is therefore an exact,
> race-free test for "the steer was dropped", still answered by reading a map on the one dispatch
> thread. Whatever is still booked is re-delivered through this section's OTHER path, the wake-up
> turn (path b), which is legal again the instant the registry entry is removed. §2.2 property 5
> is intact — it just does not, on its own, say what path (a) needed it to say.

**`UserOrigin` gains no arm.** The follow-up path forces `UserOrigin::FollowUp` in BOTH branches
(see path b's own correction above) — whose doc said *"a follow-up the human sent"*, which is
amended here, the way subagents.md §4.2 amended `TurnTrigger::UserInput`'s, and hooks.md's
recorded gap (c) is amended alongside it, since it is the same sentence telling the same untruth
about the same path: *"A follow-up the human sent after a turn completed — OR the harness itself,
continuing automatically after a completed turn (`TurnTrigger::FollowUp`'s own doc): a detached
subagent's settlement (concurrent-turns.md §6.3), delivered as an ordinary follow-up either way."*
**No new variant**, and this is the answer the plan's own Task 8 was asked to record: `FollowUp`,
not this section's own original `Synthetic`, both times.

> **Owed at closure, 2026-09-21 (Task 13), and named rather than assumed landed: the docstring
> above is still the OLD sentence in the code.** `crates/events/src/surface.rs`'s
> `UserOrigin::FollowUp` reads *"A follow-up the human sent after a turn completed."* verbatim on
> this tree. The replacement text is specified in this paragraph, and
> [hooks.md](hooks.md) §6's Gap 2 — whose whole complaint is that exact sentence — is amended
> against it here; but Global Constraint 13 made Task 6 the only task licensed to open
> `crates/events/src/`, and Task 6 did not make this edit. The count is unaffected (`UserOrigin`
> is 6 arms before and after, §0.2's census); what is owed is **one docstring**, and until it
> lands, hooks.md Gap 2's complaint is still literally true of the tree while its record says it
> was answered. Trigger: the next change that opens `crates/events/src/surface.rs` for any reason.
>
> **Landed 2026-09-21: `crates/events/src/surface.rs`'s `UserOrigin::FollowUp` now carries this
> paragraph's amendment as a dated addition, so hooks.md Gap 2's complaint is no longer true of
> the tree.**

### 6.4 Turn end, interrupt, and close

| Situation | Ruling |
|---|---|
| **The parent's turn ends while children run** | It ends. A detached child does not hold its parent's turn open, and a turn that waited for its detached children would be a blocking child with extra steps. `TurnEnded` is appended, the registry entry is removed, and the child's result later starts a new turn (§6.3, path b) |
| **`turn/interrupt` on the parent** | Cascades to every live descendant, innermost first, then aborts the parent — subagents.md §9's ruling generalised. Each descendant gets `TurnEnded { Aborted }` in its own log and a `ChildSettled { Aborted }` in its parent's; no follow-up is injected into a session that is itself aborting |
| **`turn/interrupt` on a detached child directly** | Works today, with zero new code: a detached child is an ordinary session with an ordinary running turn and an ordinary id. Only that child aborts; its parent gets `ChildSettled { Aborted }` and a follow-up saying so. **A background child is individually addressable and that is free** |
| **`session/close` on a parent with live descendants** | `-32010 TurnInFlight` (§4.2). Interrupt first |
| **The daemon dies mid-child** | subagents.md §13 Q10's recorded gap, now *answerable* — see §8.2, which is the whole reason `ChildDetached` earns a variant |

### 6.5 Limits — one ruling reversed, one unchanged

subagents.md §6.2 reads: *"There is no concurrency limit, because there is no concurrency … a knob
that could only ever hold the value 1."* That is now false and is reversed.

```toml
[subagents]
enabled = true
max_depth = 1                  # UNCHANGED (subagents.md §6.1)
max_children_per_turn = 5      # UNCHANGED — still a CUMULATIVE cost bound
max_concurrent_children = 3    # NEW — a genuine concurrency bound
```

```rust
/// PROVENANCE: NONE — an invented bound, flagged as such, and deliberately set BELOW
/// `max_children_per_turn` so the cumulative cap still bites on a fan-out. The corpus's
/// concurrency caps (claude-code 20, openclaw 8, hermes 10) are all far larger and all sit on
/// harnesses with no server-wide turn ceiling; here every child also consumes one of
/// `[concurrency] max_turns`'s 8 slots, so a large per-parent number would only ever be the
/// smaller of two bounds pretending to be the binding one.
pub max_concurrent_children: u32 = 3;
```

`max_depth` is unchanged and still enforced by **absence** — the `task` tool removed from a
capped child's advertised catalog, never a runtime refusal (subagents.md §6.1). Exceeding
`max_concurrent_children` is a `ToolFailure` naming the bound, like the other two: the model is
told, so it can spawn serially or do the work itself.

**Where the check lives, and the two `core` shapes it costs.** `max_depth` and
`max_children_per_turn` are enforced in `Delegate::begin`, which is the precondition half of that
trait (§6.2). `max_concurrent_children` is the same species of precondition and belongs beside them
— but `begin` cannot apply it today, because `DelegateRequest` carries `parent`, `call`,
`description` and `model` and **nothing that says this child is meant to be backgrounded**. So:

> **Ruling: `DelegateRequest` gains `background: bool`, and `DelegateRefusal` gains a
> `ConcurrencyExceeded { running: u32, max: u32 }` arm. Both are `core` types with no wire
> representation — no `SCHEMA_VERSION`, no `PROTOCOL_VERSION`, no census constant moves for
> either** (§8.1's table is unaffected, and this is the sentence that says why it is unaffected
> rather than leaving the reader to check). `Delegate::detach` then never has to re-derive a bound
> `begin` already checked, and a `background: true` call that is refused for concurrency appends no
> `ChildSpawned`, exactly as a depth refusal does.

### 6.6 Policy: `NoAsk` holds, and its reason changes

subagents.md §5.3 rules a child's `Policy` is the parent's wrapped in `NoAsk`, with a
`DenyingApprover` behind it, and §5.3 names **both** triggers that would lift it: (a)
`ControlInbox`'s turn context becoming a bounded stack so a prompt names the child honestly, and
(b) the approval broadcast set computed over the lineage.

**Trigger (a) is satisfied by this pipeline** — §4.1's registry gives every running turn its own
context, its own pending approval and its own session id, which is strictly better than the
stacked context §5.3 asked for. Trigger (b) is not built.

> **Ruling: `NoAsk` stands for every child, blocking and background alike — and for background
> children the case against asking is STRONGER than the one §5.2 made, not weaker.**

§5.2's blocker 3 was that a human's attention is on the parent. With a detached child that is not
merely true, it is structural: the child is running in a session the human never opened, possibly
minutes after the parent's turn ended, possibly with no client attached at all (§4.5). An approval
takeover for a session the user has never seen, about work they have forgotten asking for, is a
worse experience than a denial that says exactly what would have been asked — which is what
`NoAsk` already produces, carrying the summary verbatim.

**The remaining trigger, narrowed to one item**: the lineage-wide broadcast set *plus* a client
affordance that can render an approval for a non-active session without hijacking the active one.
Both are cheap; neither is built; §11 Q3.

---

## 7. Cache-prefix stability and the log

**Cache-prefix stability is untouched, and the argument is one sentence: turns are serialized per
session, and a cache prefix is a per-session object.** Exactly one `Preamble` per session, authored
at session start, never rewritten. No turn ever observes a context another turn mutated mid-flight,
because no two turns share a log.

The one genuinely new thing entering a session's surface is §6.3's injected child result, and it
enters as an **append-only `UserMessage`** — which is precisely the category CLAUDE.md's
cache-prefix rule already names: *"Content that changes within a session … enters as append-only
user messages."* A follow-up appended to a live turn extends the prefix; a follow-up that starts a
new turn extends it too. Neither invalidates it, and the ordinary instrumented cache-break reason
covers both.

**The ordering property that has to hold, and does — and the premise is the dispatch thread, not
the turn thread.** It is tempting to write "a session's events are appended by exactly one turn
thread at a time", and that sentence is **false**: §6.3 step 3 has the *dispatch thread itself*
append `ChildSettled` into a parent's log while the parent's turn thread is mid-step, and
`log/append`, `turn/compact` and the post-turn `WorkspaceSnapshotted`/`McpServerObserved` tail are
all dispatch-side appends to a session too. The true statement is one layer down and is the whole
of §3.1: **every append for every session is executed by the dispatch thread, against one
connection, in channel arrival order.** A session's `Seq` sequence is therefore dense and monotonic
and its `stream/event` fan-out is in `Seq` order no matter how many sources issue appends, because
there is exactly one executor and it mints `Seq` per session.

**Why a foreign append mid-step is legal, stated rather than assumed.** `EventLog::append` rejects
structurally illegal appends, and the structure it enforces is that every call an
`AssistantMessage` declares gets exactly one `ToolResult` at its declared slot — a statement about
*slots and identities*, not about adjacency. A `JournalEvent` interleaving between two surface
events changes no slot and satisfies no different check; this is the same property that already
lets `McpServerObserved` and `WorkspaceSnapshotted` be appended around a turn. `ChildSettled` is a
`JournalEvent`, so the injection in §6.3 is legal by the same argument, and the model-visible
follow-up that accompanies it is **not** a foreign append at all: it enters through the turn's own
`ControlEvent` channel and is appended by `core` at the turn's next step boundary, where every
other steer lands.

What is
*not* guaranteed, and is not supposed to be, is any relationship between two sessions' event
timestamps — `Timestamp` is caller-supplied and two turns stamp independently. Nothing joins two
sessions by time; the join key between a parent and a child is `ParentLink` and `ToolCallId`, both
identities, never a clock. (diffs.md §4.1's identity-not-text doctrine, one layer over.)

---

## 8. Version accounting

### 8.1 The claim

Stated as **deltas**. The parenthesised figures are **`now:` — the value read off the tree on
2026-09-19, BEFORE Task 1** — not the absolute this change lands on, and never the prediction. They
are context for a reader who wants to know where the counters stand today; diffs.md's *"`PROTOCOL_VERSION`
reached 12 as predicted"* is the *other* kind of number and is recorded at closure, not here. A test
that asserts one of these literals is a defect even if it passes (subagents.md §11.1's binding rule,
inherited), and a closure pass that compares its readings against this column instead of against
the pre-Task-1 commit has measured nothing.

| Constant | Delta | Why |
|---|---|---|
| `events::SCHEMA_VERSION` | **+1** (now: 7) | Exactly one new `JournalEvent` variant — §8.2 |
| `protocol::PROTOCOL_VERSION` | **+1** (now: 19) | One new `ErrorData` variant plus one reshaped `Response` variant, in one commit |
| `server::DB_SCHEMA_VERSION` | **±0** (now: 2) | Nothing enters SQLite. The turn registry is in-memory; `sessions.parent_session`/`parent_seq` already exist |
| `JournalEvent::VARIANTS` | **+1** (now: 36) | `ChildDetached` |
| `ErrorData::VARIANTS` | **+1** (now: 17) | `TurnInFlight` |
| `Response::VARIANTS` | **±0** (now: 21) | `TurnSubmitted` is **reshaped**, not added |
| `Request::METHODS.len()` | **±0** (now: 22) | §8.3 |
| `Notification::METHODS.len()` | **±0** (now: 3) | §8.3 — the strongest zero here |
| `Capability` arms | **±0** (now: 12) | §4.3's protocol-version argument, with its own weakness priced |
| `SurfaceEvent::VARIANTS` | **±0** (5, and it has never moved) | §8.4 |
| `UserOrigin` arms | **±0** (now: 6) | `Synthetic` already means this (§6.3) |
| `SyntheticReason` arms | **±0** (now: 5) | The detach receipt is `Ok` (§6.2) |
| `core::DelegateRequest` fields, `core::DelegateRefusal` arms | **+1 each** | §6.5 — `background` and `ConcurrencyExceeded`. Neither is a census constant and neither reaches the wire; listed so the delta column is complete rather than only cheap |
| `ChildOutcome` arms | **±0** (3) | `Completed`/`Failed`/`Aborted` cover a detached child exactly |
| `VcsStatus` arms | **±0** | §5.2's label is client-side |
| `tools::catalog()` | **±0** | `task` lives in `core` and gains an argument, not a sibling |
| New crates / boundary rows / external deps (Rust or npm) | **0 / 0 / 0** | §1.1 |
| `cargo tree -e normal` occurrences of `tokio` | **0** | The measured figure, re-measured |

> **Measured at closure, 2026-09-21 — §0.2's own table is the reading, and this one is the
> prediction it is read against.** Every delta above landed exactly as written. The
> parenthesised `now:` figures are each **one lower than the absolute this change started from**,
> because permission-modes' own events/protocol task landed between this column being written
> (2026-09-19) and Task 1 starting — which is what the plan's "Sequencing against
> permission-modes" ruling anticipated and why this column was never a prediction. The absolutes
> are `SCHEMA_VERSION` 8→9, `PROTOCOL_VERSION` 20→21, `JournalEvent::VARIANTS` 37→38,
> `ErrorData::VARIANTS` 17→18, with `Response::VARIANTS` at 22 and `Request::METHODS` at 23
> throughout.

### 8.2 The one new event, and why it earns its bump

> **`JournalEvent::ChildDetached { child: SessionId, call: ToolCallId }`** — appended to the
> **parent's** log at detach time, between `ChildSpawned` and the `task` call's `ToolResult`.

Two things it buys, and the second is the load-bearing one:

1. **A client renders "running in the background" from a positive statement.** The alternative is
   inferring it from the *absence* of a `ChildSettled` before the `ToolResult`, which is an
   implicit ordering contract of exactly the kind this repo refuses to rely on — and which is
   additionally unavailable to a client that joined late and replayed from `Seq(0)` with a
   different arrival interleaving.
2. **It makes subagents.md §13 Q10 answerable instead of merely recorded.** Q10: *"the parent's
   log has a `ChildSpawned` with no `ChildSettled`, which no recovery rule currently addresses …
   a UI will render a child card that spins forever."* Under this pipeline that state is no longer
   unambiguous — it is **legitimate** while a background child runs and **broken** after a crash.
   With `ChildDetached`, `server::recovery`'s ladder can tell them apart at load time: a
   `ChildSpawned` with no `ChildDetached` and no `ChildSettled` is a crashed blocking child; a
   `ChildDetached` with no `ChildSettled` is a crashed background child; both get a synthesized
   `ChildSettled { outcome: Aborted }`, and the child's own log gets the `TurnEnded { Interrupted }`
   recovery already gives it. **Without the variant, a recovery rule that distinguished them would
   have to guess.** That is what a `SCHEMA_VERSION` bump is for.

**Rejected: putting a `background: bool` on `ChildSpawned` instead.** Same bump (a field change is
a vocabulary change), worse shape: the detach is a distinct moment with a distinct time, and
folding it into the spawn event loses the interval between "a child exists" and "the parent stopped
waiting for it" — which is the interval every timing view (observability.md §4.1) would want.

### 8.3 The two zeros that are surprising, argued

**No new protocol method.** A reader expects one — something like `turn/list` or `turn/status`.
There is nothing for it to return that the client does not already have: a session has a running
turn iff its log shows `TurnStarted` with no matching `TurnEnded`, and every client already
projects every session it subscribes to from `Seq(0)`. observability.md proved this exact shape at
a larger scale (*"every figure is a pure client-side fold over the journal the client already
receives"*), and this is the same argument for a much smaller fold. A method would be a second
definition of a derivable fact.

**No new notification.** This is the one that looks impossible and is free, and the reason is a
ruling made for a different purpose: gui.md §5.3 required approvals to be **broadcast** to every
subscribed connection with the session on the frame, so `Notification::ApprovalRequest` has carried
`{ approval, session, request }` since before there was anything to disambiguate. N concurrent
approvals are already expressible. `stream/event` has always been per-session. `approval/resolved`
already carries the id. **The wire was multi-turn-ready before the server was**, and this spec is
where that is collected.

### 8.4 The hard-constraint check: is this a sixth surface variant?

CLAUDE.md makes this a stop condition. **It is not.** Everything this pipeline puts in front of a
model uses the five that exist: the child's brief is a `UserMessage`, the detach receipt is a
`ToolResult` at the `task` call's declared slot, the child's own output is `AssistantMessage`s in
the *child's* log, and the returned result is a `UserMessage` in the parent's. `ChildDetached` is a
`JournalEvent`, and `project()` ignores every `JournalEvent`. `SurfaceEvent::VARIANTS` stays **5**
and `surface_set_is_closed` does not move — asserted by value in the plan's events task, the one
literal that may be asserted because it is a standing project invariant rather than a drifting
census.

---

## 9. What the clients render

### 9.1 The web client

Four changes, and the first is the only structural one.

1. **`AppState.turn: TurnState` becomes per-session.** Today it is one global flag whose docstring
   is *"Whether a `turn/submit` currently occupies the slot"* — two different facts (a transport
   slot and a running turn) collapsed into one field because they could not disagree. They can now.
   The slot stays a single global (`runtime/slot.ts`, web-client.md §4.3, **unchanged** — it is
   about request ids, and `turn/submit`'s response now arrives on acceptance, so the slot is held
   for a round trip instead of for a turn). The running-turn state becomes
   `ReadonlyMap<SessionId, TurnState>`, fed by `TurnStarted`/`TurnEnded` per session.
   **One consequence to state precisely, because it is easy to test the wrong thing:**
   web-client.md §8.2's *visibly queued submit* is now only reachable for **two submits on the same
   session** — the second is refused with `TurnInFlight` and the client queues it. Two submits on
   **different** sessions contend for nothing at all: the slot releases after a round trip, and
   both turns run. A test that submits twice and expects a queue must say which case it is
   exercising.
2. **The sidebar shows live status for rows that are not the active session.**
   `reducer.ts`'s `SessionStatus` comment says today that the five-state vocabulary *"applies in
   full only to the ACTIVE session — a sidebar row for any OTHER session renders none of this"*,
   and that `monitoring` is left out because *"nothing in this harness backgrounds a session"*.
   **That second sentence is the sentence this pipeline falsifies**, and the fix is to restore
   t3code's sixth state with its original meaning. `SessionStatus` gains `monitoring`; it is a
   web-only TypeScript union with no generated `kinds.ts` array, so this costs zero protocol and
   zero census.
3. **The `task` tool card gains a background state.** subagents.md §10.1 flipped `child_spawned`
   and `child_settled` from `"hidden"` to `"shown"` in `projection/chat.ts`'s `JOURNAL_TABLE`;
   `child_detached` joins them as `"shown"` and moves the card's row from "working" to "running in
   background — watch", with the existing watch control (which issues `stream/subscribe` for the
   child and switches the transcript) unchanged. When `ChildSettled` arrives the row settles, and
   the injected follow-up appears in the parent's transcript as an ordinary user message — which
   is what it is.
4. **A roster.** subagents.md §10.1 declined one and named the condition: *"We have at most one
   running child, ever (§2.2), so a roster would be a panel that renders one row. Recorded as a
   decision, and named as the first thing §2.4's unlock should build."* This is that unlock, so
   this is that panel — and it is built to t3code's shape deliberately: stable spawn order,
   fixed-height rows, static status dots, every in-flight state collapsed to one "Working" label
   (`reports/t3code.md`, `AgentsPanel.tsx`). **It is the sidebar, not a second panel**: the sidebar
   already lists sessions and already has status dots, and a separate roster would be a second list
   of the same rows.

`web/src/runtime/methods.ts`'s `SLOT_BOUND`/`CONTROL`/`NEVER` partition does not move — no method
is added or re-bucketed. The `ts-rs` drift test fails first on the new `JournalEvent` and
`ErrorData` variants, as designed, and the total records in `web/src/projection/` and
`web/src/runtime/` each gain one key.

### 9.2 The TUI

> **Ruling: the TUI gains per-session running state in its session overlay and nothing else. It
> is NOT predicted to change by zero lines, and the mechanism is named in advance.**

diffs.md predicted zero for `crates/tui/` and was falsified by 23 lines, because `Response` and
`ErrorData` are matched exhaustively there with no `_` arm. mcp.md and hooks.md made the same
prediction deliberately, with that reason, and held — because neither added a variant to either
enum. **This spec adds one `ErrorData` variant and reshapes one `Response` variant**, so the same
mechanism that falsified diffs.md's prediction guarantees a change here. Predicted:
`ErrorData::TurnInFlight` forces one arm; `Response::TurnSubmitted`'s dropped `reason` forces at
least one destructuring site. Anything beyond that is the session overlay's own work.

The TUI's slot and its Esc handler are unchanged in *shape*: Esc still sends
`turn/interrupt { session }` for the focused session, which now cascades (§6.4) rather than
aborting the only turn there is.

### 9.3 Parity

`web/src/notported/` and `crates/tui/tests/web_parity.rs` partition every TUI *affordance* into
`PORTED`/`NOT_PORTED`. This spec adds no TUI command, so neither table moves. The web-only roster
and the background-child card state are the reverse direction, which those tables do not model —
recorded in web-client.md §9's `NOT_PORTED` prose as web-side additions, exactly as the diff panel
and the trace tab were, with the TUI's lack of them as §11 Q5.

---

## 10. What does not change

- `Server::handle` is still a pure `(state, frame) -> Vec<frames>` collector over `handle_emit`,
  and every existing pure-`handle` test keeps its exact meaning: a bare `Server` with no transport
  runs a turn **inline on the caller's thread**, because there is no turn-runner to hand it to
  (§4.3's registry is empty and `handle` has no channel to reply on). **The inline path is kept as
  a named mode, not as a fallback that might silently engage in production** — `serve`-driven
  servers always use turn threads, and a test asserts the two paths produce identical event
  sequences for one turn.
- `SessionStore` keeps exactly one `rusqlite::Connection`, one writer, and its residency map.
- `core::orchestrator`, `core::eviction`, `core::recovery`, `core::steering`, `core::policy`,
  `core::compaction` and `NoAsk` are untouched.
- `crates/tools/`, `crates/sandbox/`, `crates/vcs/`, `crates/providers/`, `crates/mcp/` and
  `crates/hooks/` gain **zero lines** from this item.
- gui.md §3.2 (one daemon per project directory) and §3.4 (the gateway owns the network edge) are
  unchanged and unweakened.
- The oversized-output eviction ladder bounds a child's returned text exactly as it bounds a
  blocking child's today (subagents.md §7.3).
- `AGENTS.md` gains no new hard rule; CLAUDE.md's dispatch-thread IO list **shrinks** (§3.4).

> **Measured 2026-09-21 (Task 13).** Every bullet above held, with two sentences now sharper than
> when they were written. (1) *"`serve`-driven servers always use turn threads"* is literally true
> and reached three entry points, not two: `transport::serve`, `transport::serve_stdio` (which is
> `serve` over stdio) and — found only by a failing gateway test after Task 4 had already
> "flipped the selector" — `gateway::Listener::run`, the real WebSocket daemon's own loop, which
> drives `spawn_connection`/`dispatch_loop` directly and had silently stayed inline. **The named
> mode was named and one of its callers was still missed; a selector is only flipped once every
> driver of the loop it selects has been enumerated.** (2) *"The inline path is kept as a named
> mode"* is now also a statement about test coverage: no production build takes it, so every
> bare-`Server` test exercises a path no real daemon does. That coverage illusion is recorded, not
> repaired, and folded into concurrent-turns-plan.md Task 4b. (3) The identical-event-sequence
> test §10 asks for exists by name:
> `inline_and_threaded_event_sequences_are_identical_for_one_echo_turn`
> (`crates/server/tests/concurrency_e2e.rs`), comparing the ordered `Event::kind()` sequence
> rather than full equality, since two independent sessions' `Seq`/`at` legitimately differ.
> `AGENTS.md` gained no rule, as written.

> **Corrected 2026-09-21 (concurrent-turns-plan.md Task 4c), and it is the sharpest thing this
> section now says.** The bullet above promises *"a test asserts the two paths produce identical
> event sequences for one turn"*, and that test exists
> (`inline_and_threaded_event_sequences_are_identical_for_one_echo_turn`). It passed the whole
> time the two paths were **not** equivalent: from Task 3c's selector flip until this date, a
> threaded turn ran with **no tool hooks, no MCP and no compaction hooks**, because Task 4's
> addendum named those three as gaps and no later task closed them. An echo turn calls no tool,
> configures no MCP server and compacts nothing, so its event sequence is identical either way —
> the test was true and the claim it was standing in for was false.
>
> **The lesson, stated so it is not re-learned: "the inline path is kept as a named mode" is only
> honest while the two paths are the same code.** They are now: one `TurnSeamInputs` read, one
> `install_turn_seams` call and one `wrap_mcp_policy` call serve both, with a grep-shaped test
> (`inline_and_threaded_turns_install_the_same_three_seams`) failing the moment either path
> installs a seam the other does not. Equivalence asserted over a *fixture* is weaker than
> equivalence asserted over the *code*, and this section had only the former.

---

## 11. Open questions

> **Status at closure, 2026-09-21 (Task 13): all eleven stay OPEN, and three of them were
> approached closely enough during implementation to say something new.** **Q1** is now cheaper to
> answer than when it was written — the round trip is a real, named type (`StoreOp`/`TurnSink`)
> with a per-call single-use reply channel, so the instrument is a `LatencyPhase` comparison on
> one scripted turn, unchanged. **Q7** keeps its answer unchanged and its honesty intact: 8 is
> still an analogy, `core::config::CONCURRENCY_MAX_TURNS` carries that provenance verbatim, and
> the N = 2, 4, 8 sweep was not run — the only throughput figure this pipeline has is at N = 2
> (§0.2 item 2). **Q11** is the one a reader should look at first: refusal shipped, the five
> `TurnInFlight` refusals are tested, and nobody has yet hit `turn/compact`'s refusal in ordinary
> use — which is exactly the trigger Q11 names, so the question is open in the sense of *not yet
> exercised*, not in the sense of *not yet decided*. **Q10** is untouched and unmeasured: N turns
> still climb `core::recovery`'s ladder independently against one API key, `max_turns` is still
> the only thing between the daemon and a retry storm, and the cheap measurement (does an 8-turn
> daemon actually get rate limited?) has still not been taken.

**Q1 — Is the per-append round trip measurable?** §2.4 prices it as negligible against a SQLite
commit and does not measure it. The instrument is `observability.md`'s own trace tab: a step's
`LatencyPhase` figures before and after, on the same scripted turn. If appends dominate, the repair
is batching `StreamDelta`s, and it is a `server`-local change.

**Q2 — Should session-lifecycle IO move off the dispatch thread too?** §3.4 records the stall and
names the repair. Trigger: a measured append latency spike correlated with a `session/create`.

**Q3 — When do children get to ask?** §6.6 narrows subagents.md §13 Q1 to a single remaining item:
lineage-wide approval broadcast plus a client affordance for a non-active session's approval.

**Q4 — Should there be a `wait_for_child` tool?** §6.2 says a background child's result cannot be
read before it arrives, and offers no way to block on it. A parent that spawns three children and
genuinely needs all three has to end its turn and be re-woken three times, which costs three
prefills. The alternative is a tool that blocks the parent's turn on a child's completion — i.e.
nested-blocking, re-invented per call. Deferred, because the cheap measurement (do parents actually
end up in that shape?) has not been taken.

**Q5 — A TUI roster.** §9.3 ships none, the same asymmetry diffs.md §10 Q10 and subagents.md §13 Q7
each record, deliberate for the same reason.

**Q6 — Backpressure.** gui.md §5.6 recorded the unbounded dispatch→writer `mpsc` as a gap sound for
a colocated TUI and unsound for a backgrounded browser tab. N turns make it N times more productive
of frames. Do not bound the channel without re-deriving server-crate.md §6.4.3; the deadlock that
ruling escaped is still there.

**Q7 — What is `max_turns` actually worth?** 8 is an analogy (§4.3), not a measurement. The honest
instrument is the maintainer's own use plus the throughput ratio at N = 2, 4, 8 — and the answer
may well be that the binding constraint is the shared working tree (§5), not the thread count.

**Q8 — Fair scheduling.** The dispatch thread serves store operations in channel arrival order,
which is FIFO and therefore starvation-free but not fair: a turn that appends per `StreamDelta`
issues far more operations than one blocked in a `bash` call. Nothing here needs fairness today.
Recorded so that a future reader knows FIFO was chosen rather than inherited.

**Q9 — Cross-session compaction pressure.** N turns compact independently, each holding the
dispatch thread for its own `Shadow::Replace` batch. Measured, not solved.

**Q10 — Provider rate limits under N turns.** N turns climb `core::recovery`'s ladder
independently against one API key and one `[provider]` profile, each backing off privately and
knowing nothing about the others. A 429 is therefore N times likelier and N turns answer it with N
uncoordinated retries — the exact shape a shared token bucket exists to fix, and the exact shape
this harness has no seam for. `max_turns` is the only thing standing between the daemon and that
storm today. **Not built**, because the cheap measurement (does an 8-turn daemon actually get rate
limited on ordinary use?) has not been taken, and because a shared limiter would be the first piece
of cross-turn coordination in a design whose whole argument is that there is none. Trigger: a
measured 429 attributable to concurrency rather than to volume.

**Q11 — Should `log/append`, `turn/compact` and `session/delete` be REFUSED against a live turn,
or DEFERRED to that turn's next step boundary?** (`session/resume` was the fourth until
2026-09-21; §4.2.1's own amendment removes it from the question entirely — it is neither refused
nor deferred, it is served, because it was never a mutation. Q11 is one method narrower, and its
answer for the remaining three is unchanged.) §4.2.1 rules refusal and
records deferral as the rejected alternative. Deferral preserves today's behaviour exactly and
costs a small per-session queue; refusal costs a client-visible error for a case that used to
block invisibly. The refusal is chosen because a deferred response is a mechanism this protocol
does not have and because §4.4 is spending its budget deleting exactly that queue — but the two
are close, and `turn/compact` is the one where a user could reasonably prefer waiting to being
told no. Trigger: a user (or the maintainer) hitting `TurnInFlight` on `turn/compact` and finding
the refusal worse than the wait.

---

## 12. Amendments this spec requires

Applied by the plan's final task, not silently.

> **Applied 2026-09-21 (concurrent-turns-plan.md Task 13), with one exception and one
> correction, both recorded rather than smoothed over.** Amendment 6 was applied early, by Task 4
> — the task that landed the move — per concurrent-turns-plan.md Global Constraint 5's rule that a
> stale hard-rules list is worse than a late one, and **two thirds of its predicted text did not
> land**: entry 3 is struck, entry 4 did **not** narrow and entry 2 was **not** split, because
> `dispatch_user_prompt_submit_hook` and skill resolution both still run on dispatch for BOTH the
> inline and threaded `turn/submit` paths, ahead of the branch point (§0.2 item 5, and CLAUDE.md's
> own entry 3, which carries the divergence at the site). **Amendment 11 names the wrong
> document**: Ruling A8 lives in [protocol-amendments-gui.md](protocol-amendments-gui.md) §1.8,
> not in server-crate.md — server-crate.md only *cites* the predicate, in §6.4.3's shutdown table,
> which is where the narrowing is applied here. The narrowing at A8's own site is **owed**, in a
> file Task 13's own list does not name; whoever next opens
> `protocol-amendments-gui.md` should carry it. Every other amendment is applied at the section it
> names, with the date and the plan task on the edit. A per-amendment status line closes each one
> below.

**Amendment 1 — gui.md §3.6 and §9 Q4.** §3.6's Choice cell gains, appended never replaced:
*"Superseded 2026-09-19 by [concurrent-turns.md](concurrent-turns.md): one turn per SESSION at a
time, up to `[concurrency] max_turns` sessions concurrently. The dispatch thread no longer runs
turns — it serves appends for N turn-runner threads and keeps sole ownership of `SessionStore`,
`Subscriptions` and `Connections`, so §6.1's single-writer property is unchanged. Parallelism no
longer requires two projects and two daemons."* §9 Q4 gains **RESOLVED**, with the measurement
pointer.

*Applied 2026-09-21 (Task 13): gui.md §3.6's Choice cell gains the superseding paragraph, appended; §9 Q4 reads **RESOLVED** with the measurement pointer at §0.2.*

**Amendment 2 — subagents.md §2.4, §7.2 and §6.2.** §2.4's deferral is **lifted** and its forward
reference resolved: *"Cashed 2026-09-19 by [concurrent-turns.md](concurrent-turns.md), which is
the pipeline this section named as the sole trigger. Background children ship as its consumer
(§6 there), on the same turn-runner threads any turn uses — no second mechanism."* §7.2's
`background: bool` rejection row is reversed with its own text quoted (§6.1). §6.2's *"There is no
concurrency limit, because there is no concurrency"* is reversed and `max_concurrent_children` is
added (§6.5). §2.3's banked shared-workspace benefit is marked spent, pointing at §5.

*Applied 2026-09-21 (Task 13), across five sections rather than the three named — §2.3's banked shared-workspace benefit is marked **spent** and §10.1's declined roster is marked **built** in the same pass, both of which this amendment's own text asks for in passing.*

**Amendment 3 — server-crate.md §6.4.4's rejection row is NARROWED, not reversed.** Text to append:
*"Narrowed 2026-09-19 by [concurrent-turns.md](concurrent-turns.md) §2.1. This row's disjunction —
`Arc<Mutex<_>>` or a second connection — enumerated the ways to give a turn thread ACCESS to the
store, and both remain rejected. It did not consider giving the turn thread no access at all: the
turn asks, and the dispatch thread (still the sole owner, still the single writer) serves. The
row's second reason — 'it buys nothing, the turn's seams are where control input is consumable
anyway' — was correct about steering, which is what this row rules on, and does not price
throughput, which is what the concurrency spec rules on. The 'one ruling applied twice' note about
subagents.md §2.1 is likewise narrowed: lifting this one lifted that one, exactly as predicted."*

*Applied 2026-09-21 (Task 13), verbatim, plus the "one ruling applied twice" note narrowed with it — lifting this one lifted subagents.md §2.1, exactly as predicted, and subagents.md §2.4's own lifting is the other half of the same edit.*

**Amendment 4 — server-crate.md §6.4.4's 2026-08-23 amendment and §6.4.5.** The mid-turn seam
service of `initialize`, `stream/subscribe` and `Inbound::Connected` is **deleted**, and the
deferred queue with it (§4.4). §6.4.5a's *"at most one entry deep because approvals are serialized
by construction"* becomes at-most-one-per-running-turn.

*Applied 2026-09-21 (Task 13) with a correction the implementation forced: the mid-turn seam service and the deferred queue are **dead in production, not deleted** — every `serve`/`serve_stdio`/`Listener::run` daemon threads its turns and never reaches them, while a bare `Server` (Global Constraint 4's now test-only inline path) still does. The deletion is named as concurrent-turns-plan.md **Task 4b** and is not done. §6.4.5a's "at most one entry deep" becomes at-most-one-per-running-turn as written.*

**Amendment 5 — `Response::TurnSubmitted` and `Response::Interrupted` docs.** The first loses
`reason` and its doc's "a client that wants the detail reads it back off the stream/log" becomes
true; the second's *"`turn/submit`'s own response reports the aborted reason"* is struck.

*Applied by Task 6 (`4999778`) in the code itself, which is where those docstrings live; both edits landed with the reshape rather than at closure.*

**Amendment 6 — CLAUDE.md's dispatch-thread IO list SHRINKS, and says what it still does not
enumerate.** Entry 3 (MCP pool IO on `turn/submit`) is struck with its reason; entry 4 (hooks) is
narrowed to the three session-lifecycle points; entry 2 (skills) is split. **This is the first
amendment in this repo's history to remove an entry from that list**, and the removal is the
pipeline's own evidence that the dispatch thread stopped being where work happens. Applied by the
task that lands the move, not by the closure task — hooks-plan.md Global Constraint 7's rule that a
stale hard-rules list is worse than a late one.

**The same amendment adds one sentence to the list's own preamble, because a shrinking list that
hides a growing cost is worse than no list.** The list enumerates *argued exceptions*; the
paragraph above it already notes in passing that `SessionStore`'s SQLite calls, `vcs`'s `git` child
and `mcp`'s pool run there too. Under N turns two of those become load-bearing and neither becomes
an entry: `vcs` capture (twice per turn, kept on dispatch deliberately so `index.lock` cannot be
raced — §3.2) and `turn/compact`'s **provider round trip** (`dispatch_compact`, the largest single
block on the thread after this change — §3.4). The sentence to add names both and points at §3.4,
so the list's shrinkage is not read as a claim that nothing else blocks.

**Amendment 7 — CLAUDE.md's "Server and client" paragraph.** *"A `Server` serves N connections
from one dispatch thread … 'N connections' means N reader threads, N writer threads and N entries
in two `BTreeMap`s, **never N things running at once**"* — the bolded clause is exactly what
changes, and the sentence is rewritten rather than left to be read as still true. The deferred
list's subagents paragraph loses "Background children remain deferred."

*Applied 2026-09-21 (Task 13): the "never N things running at once" clause is rewritten, and the deferred list's subagents paragraph loses "Background children remain deferred" and gains this pipeline's closure record.*

**Amendment 8 — subagents.md §13 Q5 and Q10.** Q5 (worktree isolation) records that this spec
declined its instruction to spec isolation *with* the unlock, with §5.3's reason and trigger. Q10
(a crashed child's unpaired `ChildSpawned`) records that `ChildDetached` makes it decidable and
that the recovery rule lands with this pipeline rather than staying recorded.

*Applied 2026-09-21 (Task 13). Q10's recovery rule did land with this pipeline (Task 5's `recovery::unpaired_children` plus `dangling_last_turn`, Task 6's `child_was_detached` classifier) — and Task 5 recorded a falsified prediction inside it: the child's own dangling turn does **not** close for free, because `events::validate`'s `UnclosedTurn` check excludes a log's LAST turn on purpose.*

**Amendment 9 — web-client.md §6.2 and §9.** §6.2's *"`monitoring` is deliberately left out:
nothing in this harness backgrounds a session"* is reversed with the sentence quoted (§9.1). §9's
`NOT_PORTED` prose gains the roster and the background-child card as web-side additions.

*Applied 2026-09-21 (Task 13); §13 Q4 is amended in the same pass, since Tasks 10/11 answered half of it and the other half is now an explicitly open question for both clients.*

**Amendment 10 — the experiments README.** A new **Concurrent turns** row carrying §0.1's
hypothesis and falsifier, and the **Subagents** row's Amendment-5 split resolved: *"Half 2 (beats
single-context work on parallelizable tasks) stays open behind §2.4's trigger"* becomes *"Half 2's
trigger fired 2026-09-19 (concurrent-turns.md); it is now testable and its measurement belongs to
the Concurrent turns row."*

*Applied 2026-09-21 (Task 13): the Concurrent turns row gains its result, and the Subagents row's half-2 split is re-pointed here.*

**Amendment 11 — server-crate.md's Ruling A8 (the connection-idle predicate) is NARROWED.**
`Connections::is_idle()` stops being evidence that a turn should end. It keeps its other job
(the idle-shutdown predicate, now one conjunct of three — §4.5), and `ControlInbox::evict`'s
return value stops feeding `ControlEvent::Disconnected`. Text to append: *"Narrowed 2026-09-19 by
[concurrent-turns.md](concurrent-turns.md) §4.2.1. With N turns this predicate has no answer to
WHICH turn an empty connection set should abort, and §4.5 requires a detached child to outlive
every client. Turn liveness is the turn registry's; a client that wants a turn stopped sends
`turn/interrupt`."*

*Applied 2026-09-21 (Task 13) **at server-crate.md §6.4.3's shutdown table**, which is where server-crate.md carries this predicate. **Ruling A8 itself lives in protocol-amendments-gui.md §1.8** — this amendment's own citation is wrong, and the edit at A8's own site is owed (see the note under this section's heading). The behaviour is landed regardless: `RoutedInbox::poll` never synthesizes `ControlEvent::Disconnected` at all, which is why `disconnect_mid_turn_closes_the_turn_durably` was **deleted** rather than re-ignored and `disconnect_mid_turn_does_not_abort_the_turn` replaces it.*

**Amendment 12 — subagents.md §7.4's refusal table and `core::delegate`'s doc.** `DelegateRequest`
gains `background: bool` and `DelegateRefusal` gains `ConcurrencyExceeded` (§6.5); the table's
"refused before the child existed" row gains the third bound, and `Delegate`'s trait doc gains
`detach` on `begin`'s side of the precondition/outcome split (§6.2). No wire cost, no census
movement — recorded because §8.1's delta column is only trustworthy if the non-wire deltas are
listed too.

*Applied 2026-09-21 (Task 13) for §7.4; `core::delegate`'s own trait doc was amended by Task 8 (`79cd3ec`) in the code, where it lives.*
