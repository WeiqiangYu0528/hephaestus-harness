# Implementation Plan — Concurrent turns (the append server, turn-runner threads, background children)

Executable by implementer subagents working test-first. **Fourteen tasks** in dependency order
(Tasks 1–13, with Task 3 split into **3** and **3b** by Global Constraint 19);
each is self-contained given the Global Constraints plus that task's own text, and each is
independently re-launchable from a partially-built tree. The tree compiles and the workspace gate
is green **after every task**, not only at the end.

Spec: **[docs/design/concurrent-turns.md](../design/concurrent-turns.md)** (2026-09-19) —
**authoritative**. Its rulings are decided; this plan sequences them and does not re-open them.
Where implementing one surfaces a contradiction with a sibling spec, it goes in
[Amendments this plan requires](#amendments-this-plan-requires) rather than being patched silently.

Parent decision records: **[gui.md](../design/gui.md)** §3.2, §3.6, §4.4, §5.3, §5.6, §9 Q4;
**[server-crate.md](../design/server-crate.md)** §2.3, §6.1, §6.2, §6.4 (all seven sub-sections);
**[subagents.md](../design/subagents.md)** §2, §5, §6, §7, §8, §9, §10, §13 Q1/Q5/Q10;
**[design.md](../design.md)** 1.7, 2.2, 2.5, 2.7, 2.9, 4.4.
Siblings, all merged and shipped: [diffs.md](../design/diffs.md) §3, §4.1;
[compaction.md](../design/compaction.md) §8.1; [hooks.md](../design/hooks.md) §6.2, §9, §10;
[mcp.md](../design/mcp.md) §2.5; [observability.md](../design/observability.md) §4.1;
[web-client.md](../design/web-client.md) §3.3, §4.3, §6.2, §9, §10.4;
[events-crate.md](../design/events-crate.md) §4, §10 Q5.

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the **Concurrent turns** row, appended by
this plan's own scaffolding and **measured by Task 13**.

> **STATUS: LANDED 2026-09-21. Tasks 1-13 are all committed — see
> [the closure record](#the-closure-record--every-task-with-its-hash) for the hash and the
> one-line result of each, and [concurrent-turns.md](../design/concurrent-turns.md) §0.2 for the
> measurement.** Both halves of the hypothesis held and no falsifier clause fired. **One named
> task is NOT done and is not a discovery — it was deferred deliberately, with a reason, and is
> gated on nothing any more: Task 4b** (deleting §4.4's three now-dead-in-production mechanisms).
> Nine more follow-ups are listed with the closure record, of which the two a reader should notice
> first are that **the Playwright spec is written and unrun** and that **the registered throughput
> instrument was substituted** for an in-process fixture. Constraint 20's "the tree is NOT
> shippable between Task 3 and Task 6" window is **closed**: both Phase A stand-ins are
> `grep`-asserted gone as of Task 6.

Form and closest content precedent: [hooks-plan.md](hooks-plan.md) (a seam landed across `core`
and `server` with a single events/protocol task in the middle and a client slice after it) and
[subagents-plan.md](subagents-plan.md) (the `Delegate` seam this plan extends by exactly one
method).

---

## What this plan owns

| Scope | Owner |
|---|---|
| **The append server, turn-runner threads, control routing, background children, the two clients** | **this plan, Tasks 1–13 (with 3b)** |
| Workspace isolation (worktrees, path leases) | deferred; concurrent-turns.md §5.3, trigger named |
| Lifting `NoAsk` for children | deferred; §6.6, one remaining trigger |
| A `wait_for_child` tool | deferred; §11 Q4 |
| Moving session-lifecycle hook/skill IO off the dispatch thread | deferred; §3.4, §11 Q2 |
| Remote reach, backpressure, fair scheduling | unstarted; §11 Q6, Q8 |

**Not in scope, by ruling. A task that seems to need one is a plan defect to raise rather than a
scope to reinterpret:**

- **No `tokio`, `async-std`, `futures`, `rayon`, `crossbeam`, `parking_lot` or any other
  concurrency crate.** `std::thread`, `std::sync::mpsc`, `std::sync::Arc`, `std::sync::Mutex`.
- **No `Mutex`/`RwLock` over `SessionStore`, `Subscriptions`, `Connections`, the turn registry or
  the approval registry, in any form.** Constraint 3.
- **No second `rusqlite::Connection`** beyond the existing `BlobReader`. Not per turn, not for
  blobs (§3.3 rules a channel), not "just for reads".
- **No new protocol method, notification or `Capability` arm.** concurrent-turns.md §8.3.
- **No sixth `SurfaceEvent` variant**, and no new `UserOrigin`, `SyntheticReason`, `ChildOutcome`
  or `VcsStatus` arm.
- **No new crate, no `scripts/check_boundaries.py` row, no new external dependency (Rust or npm).**
- **No `DB_SCHEMA_VERSION` change.** Nothing new enters SQLite.
- **No `Send` bound added to any `core` trait.** concurrent-turns.md §2.3: parts are built on the
  thread that uses them; only handles cross.
- **No workspace-wide cargo command inside a task.** Constraint 12.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**
Code comments cite these by number, as `core`'s, `gateway`'s, `vcs`'s, `mcp`'s and `hooks`' do.

### Inherited — preconditions, not suggestions

1. **No async runtime**, transitively included. `cargo tree -e normal` must contain zero
   occurrences of `tokio` for every workspace crate, before and after. A `grep`-shaped test
   asserts it, and Task 13 re-measures it as a headline figure.
2. **`SessionStore` stays the single writer, and it stays single-writer BY TYPE.** It is never
   `Send`, never `Sync`, never wrapped, never moved. Exactly one thread — the dispatch thread —
   may name one. Task 2 lands the `grep`-shaped test that pins this and it runs from then on.
3. **No lock is added that is not in concurrent-turns.md §3.2's table.** The table has six rows,
   two of which say "none" and three of which pre-date this plan. A task that needs a seventh has
   found a spec defect.
4. **`Server::handle` stays a pure `(state, frame) -> Vec<frames>` function** in
   server-crate.md's sense — no sockets of its own, not no syscalls. A bare `Server` with no
   transport runs a turn inline on the caller's thread and **every existing pure-`handle` test
   keeps its exact meaning, byte for byte** (concurrent-turns.md §10). Task 3 owns the test that
   proves the inline and threaded paths produce identical event sequences.
5. **This plan SHRINKS CLAUDE.md's enumerated dispatch-thread IO list.** Entry 3 is struck, entry 4
   is narrowed, entry 2 is split — **by Task 4, the task that lands the move**, not by Task 13 with
   the other amendments (hooks-plan.md Constraint 7's rule: a stale hard-rules list is worse than a
   late one). Deferring it would leave the list self-violating for the rest of the plan. **Entry 3
   is struck and entry 4 narrowed — and the same edit adds one sentence naming what the list still
   does NOT enumerate** (`vcs` capture, twice per turn; `turn/compact`'s provider round trip), so
   the shrinkage is not read as a claim that nothing else blocks (concurrent-turns.md §12
   Amendment 6, §3.4).
6. **The closed surface is untouched.** `SurfaceEvent::VARIANTS` stays 5, asserted by value in
   Task 6 — the one literal in this plan that may be, because it is a standing project invariant
   rather than a census that drifts. `project()` continues to ignore every `JournalEvent`.
7. **No `HashMap`/`HashSet` anywhere iteration order can reach an event, a serialized value, or a
   rendered string** (CLAUDE.md, Determinism). The turn registry and the approval registry are
   `BTreeMap`. This matters more than usual here: the registry's iteration order determines
   interrupt-cascade order (§6.4), which reaches the log.
8. **Constants cite provenance.** `max_turns` and `max_concurrent_children` each carry a
   `PROVENANCE:` comment naming the corpus figure or, where there is none,
   `PROVENANCE: NONE — an invented bound, flagged as such`, which is provenance. "Seemed
   reasonable" is not.
9. **Lints.** `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` unchanged. Edition 2024, default
   `cargo fmt`.
10. **Test-first**, tests inline as `#[cfg(test)] mod tests` unless a spec says otherwise; the
    end-to-end suites live in `crates/server/tests/`.
11. **Global Constraint 6 (`core`'s) holds unchanged**: every call an `AssistantMessage` declares
    gets exactly one `ToolResult` at its declared slot. Backgrounding changes what the result says,
    never whether there is one.

### This plan's own

12. **NEVER a workspace-wide cargo command in a task.** Each task's gate is scoped
    (`cargo nextest run -p <crate>`, `cargo clippy -p <crate> -- -D warnings`). The single
    workspace gate per batch is the coordinator's, run outside any task.
13. **One agent on `events`/`protocol` at a time.** Task 6 is the ONLY task that edits
    `crates/events/src/` or `crates/protocol/src/`; Task 7 is the only one that edits
    `web/src/wire/generated/`. Neither may run concurrently with the other or with anything else
    touching those trees.
14. **Every version bump is stated as a DELTA and checked as a delta.** A test or a Done line that
    asserts `SCHEMA_VERSION == 8` is a defect even if it passes: read each census constant on the
    commit before Task 1 and on the commit after Task 13 and compare the two readings
    (subagents.md §11.1's binding rule, inherited).
15. **`core` never learns that turns are concurrent.** `crates/core/` gains exactly one
    `Delegate` method (Task 8) and the `background` argument's plumbing. A task that adds a
    "concurrency" concept to `core` is a defect to raise.
16. **A background child uses no mechanism a foreground turn does not.** Same turn-runner thread,
    same registry entry, same store handle, same control routing. If Task 8 finds itself writing a
    second spawn path, the pipeline is wrong and the task must stop and report.
17. **Nothing is deleted quietly.** concurrent-turns.md §4.4 deletes four mechanisms; each deletion
    names the section that justified it in the removing task's own commit message, so a later
    reader can tell a removal from a regression.
18. **Predictions that come out wrong are RECORDED, not rounded.** Each task's completion note
    compares its forced-line and census predictions to reality. `crates/tui/` is predicted
    **non-zero** here, deliberately and with its mechanism named (§9.2) — the inverse of the
    prediction diffs.md got wrong and mcp/hooks got right.
19. **No task may exceed ~400 changed lines of non-test code**, and a task that discovers it will
    says so and is split rather than landed large. The reference figure a reader can check:
    `dispatch_submit_turn` alone is ~470 lines today (`crates/server/src/dispatch.rs`, roughly
    2850-3320), which is why Tasks 2, 3 and 3b exist as three tasks and not one.
20. **The tree is NOT shippable between Task 3 and Task 6.** Phase A's two stand-ins (below) are
    wire-visible while they exist: a refusal that should be `-32010 TurnInFlight` is emitted as
    `-32005 Storage` carrying a marker string, and `Response::TurnSubmitted` carries a
    `TurnEndReason::Completed` it has not yet earned. Both are internal, both are `grep`-asserted
    gone by Task 6 — but a coordinator who cuts a build in that window ships a lie on the wire.
    Stated as a constraint so that is a decision rather than an accident.
21. **A test fixture whose `AgentIngredients::build` has a side effect must be keyed by session
    before any task runs two turns at once.** `QueueIngredients` holds one
    `Mutex<VecDeque<TurnScript>>` and `build()` pops its front
    (`crates/server/tests/streaming_e2e.rs`, `crates/gateway/examples/scripted_daemon.rs`), so two
    concurrent `turn/submit`s draw each other's scripts. This is not a Task 11 concern (where the
    plan first noticed it) — it is Task 3's precondition, because Task 3's central test and the
    §0.1 falsifier both depend on the two sessions' scripts being independent.

---

# Phase A — concurrent turns in `server`

**No protocol change in this phase, and that is an argument rather than a hope.** Everything Phase
A lands is a change to *which thread calls what*: the frames on the wire, their order, their
shapes and their ids are identical before and after. The two things that do change shape —
`Response::TurnSubmitted`'s `reason` and the new `ErrorData::TurnInFlight` — are held back to
Task 6 on purpose, and Tasks 3, 3b, 4 and 5 run against **temporary internal stand-ins** (a `#[doc(hidden)]`
`TurnInFlight` mapped onto the existing `ErrorData::Storage` with a marker string, and
`TurnSubmitted` filled with `TurnEndReason::Completed` at acceptance). Both stand-ins are deleted
by Task 6, and Task 6's own tests are what prove they were stand-ins rather than behaviour. This
keeps Constraint 13's one-agent rule satisfiable without serializing the whole plan behind it.

## Task 1: the `Send` audit — `Arc` the ingredients and the clock, audit the three shared services

**Files:** `crates/server/src/dispatch.rs` (`Server.ingredients`, `Server.clock`, `Server::new`,
`Server::with_ingredients`, and every call site that reads either field), `crates/server/src/lib.rs`
(re-exports if the signatures move), `crates/gateway/examples/scripted_daemon.rs` (its own
`QueueIngredients` construction), and the `AgentIngredients` construction sites in
`crates/server/tests/{memory_e2e,todo_e2e,subagents_e2e,subagents_controls_e2e,diffs_e2e,mcp,streaming_e2e,compaction_e2e,hooks}.rs`
and `crates/tui/tests/end_to_end.rs`.

**This is a pure type change with zero behaviour change**, landed first so the diff that follows is
about threads rather than about `Box` versus `Arc`. `Server.ingredients: Box<dyn AgentIngredients>`
becomes `Arc<dyn AgentIngredients>` and `Server.clock: Box<dyn CoreClock>` becomes
`Arc<dyn CoreClock>`. Both traits **already** carry `Send + Sync`
(`crates/server/src/dispatch.rs:137`, `crates/core/src/sink.rs:207`), so no bound is added
anywhere — concurrent-turns.md §2.3's table is the checklist, and the completion note reports
whether it was complete.

**The blast radius is the twelve-fixture kind the context-window plan hit** (CLAUDE.md's own
falsified-sub-prediction paragraph): every `QueueIngredients` construction site passes a `Box`
today. Budget it as a wide, mechanical, low-risk diff and report the true count against a
prediction of **≈14 construction sites across 11 files**.

**The three audits, which are the real work and must produce a written answer, not a shrug:**

1. `hephaestus_mcp::Pool` behind `Arc<Pool>` (`crates/server/src/mcp_ops.rs`) — read its interior
   mutability and answer, in a doc comment on `McpAdapter`, whether two concurrent `mcp_call`s
   against one stdio child are serialized correctly. Confirmed-safe or filed as a gap with its
   own trigger; **not left unexamined**.
2. `mcp::PinStore` (`crates/server/src/mcp_pins.rs`) — same question, same two possible answers.
3. `Server.hook_reaper: Arc<Mutex<DetachedReaper>>` — assert by test that the guard is never held
   across a blocking `wait()`, only across `push`/`try_wait`. This discipline exists today by
   accident of there being one turn; from Task 3 it is load-bearing.

**Tests first:** a compile-level assertion that `Arc<dyn AgentIngredients>` and `Arc<dyn CoreClock>`
are `Send + Sync` (a `fn assert_send_sync<T: Send + Sync>()` call); the hook-reaper guard-scope
test; and every existing `server` test unchanged, which is the point.

**Gate:** `cargo nextest run -p hephaestus-server`;
`cargo clippy -p hephaestus-server --all-targets -- -D warnings`.

**Done:** `git diff --stat` shows `crates/server`, `crates/gateway/examples`, `crates/tui/tests`
only. Zero behaviour change, asserted by the unchanged test suite. The two MCP audits have written
answers in the commit message.

---

## Task 2: the append server — `StoreOp`, `TurnSink`, `ChannelBlobs`, and the end of the turn-share dance

**Corrected against the code at implementation time — see [Amendment 6](#amendments-this-plan-requires),
2026-09-19: there are SIX restore sites, not five (`dispatch_compact` was the missed one, and
belongs in the plain-`&mut` bucket below), and `dispatch_submit_turn`'s own share dance does NOT
go away in this task — `TurnDelegate` is not rebuilt until Task 3, and wiring a channel round
trip into a still-single-threaded call would deadlock. Read the table and the "Done" line below
with that correction already applied; the surrounding prose is left as originally written, with
Amendment 6 as the record of what changed and why, per this plan's own Constraint 18 (predictions
that come out wrong are recorded, not rounded).**

**Files:** `crates/server/src/controls.rs` (`Inbound` gains `Store`), a new
`crates/server/src/turnsink.rs`, `crates/server/src/dispatch.rs` (the four turn-share fields and
their **six** restore sites; `StoreSink`), `crates/server/src/lib.rs` (the module line).

**The new vocabulary**, exactly:

```rust
/// A turn thread's request to the ONE thread that may name a `SessionStore`
/// (concurrent-turns.md §3.1). Rides `Inbound` — the SAME channel reader threads use — because
/// `std::sync::mpsc` has no `select` and server-crate.md §6.4.4 already rejected side channels
/// on exactly that ground.
pub(crate) enum StoreOp {
    Append { session: SessionId, at: Timestamp, body: EventBody },
    AppendBatch { session: SessionId, drafts: Vec<(Timestamp, EventBody)> },
    Context { session: SessionId },
    SummaryContext { session: SessionId, range: SurfaceRange, prompt: SystemPrompt },
    Blob { hash: BlobHash },
    /// Replies `Minted(ApprovalId)` OR `NoListener` — the nobody-is-listening guard reads
    /// `Connections`, which stays on the dispatch thread (concurrent-turns.md §4.1).
    MintApproval { session: SessionId, request: ApprovalRequest },
    /// `TurnDelegate::begin`'s two store calls — `create_session` + `author_preamble` — for a
    /// BLOCKING child, which still runs inside the parent's tool call and therefore on the
    /// parent's TURN thread, where there is no store to borrow. Not a Task 8 concern: blocking
    /// subagents already ship, and the tree must compile after Task 3.
    BeginChild { parent: SessionId, req: ChildSpec },
    // Tasks 3, 4 and 8 append to this enum; nothing else does.
}
```

(`ApprovalRequest` above was this plan's own placeholder name; it resolves to the type that
already carries this exact payload, `hephaestus_core::ApprovalPrompt` — no new type was invented
for it.)

Each `StoreOp` carries the turn's own `Sender<StoreReply>`. **One reply channel per turn thread,
created once at turn start and reused** — never one per operation: a streaming turn appends once
per `StreamDelta` and per-call channel allocation would be the pipeline's dominant cost
(concurrent-turns.md §3.2 row 6).

**A reply that never comes is a `SinkError`, not a hang** (concurrent-turns.md §3.1): the turn
thread's `recv()` returning `Err(RecvError)` means dispatch dropped the op's `Sender` without
answering, and that maps to the existing `SinkError` category the turn already ends on. Never an
`unwrap()`. A test kills the receiving end mid-turn and asserts the turn thread exits rather than
blocking forever.

`TurnSink` implements `EventSink` over `(Sender<Inbound>, Receiver<StoreReply>)`; `ChannelBlobs`
implements `BlobSource` the same way, because `get(&self, hash) -> Option<BlobBytes>` returns owned
bytes and keeps no borrow alive. **`BlobReader` is NOT used and NOT widened** — it cannot open a
`:memory:` database, which most of this repo's tests use, and the exception list stays one entry
long (§3.3; record this in `ChannelBlobs`' own doc so nobody re-derives the cheap-looking option).

**`Server::handle_store_op` (`dispatch.rs`) answers `Append`/`AppendBatch`/`Context`/
`SummaryContext`/`Blob` for real, and `BeginChild` for real** (`create_session` + `author_preamble`
against `self.store_mut()`, needing nothing `ControlInbox` owns — the same reason
`finish_create_session` doesn't either). **`MintApproval` answers `NoListener` unconditionally, on
purpose, not as an oversight**: `ControlInbox::request_approval` (`controls.rs`) already owns
minting, broadcasting and the pending-approval registry `approval/respond` resolves against, and
concurrent-turns.md §4.1's "`ControlInbox` splits into a router and a per-turn endpoint" is Task 4's
work to rebuild that machinery around this channel. Minting an `ApprovalId` here ahead of that split
would either duplicate `ControlInbox::next_approval`'s counter (a collision risk for Task 4 to
inherit) or reimplement the registry Task 4 owns — so this task answers conservatively instead of
inventing a partial stand-in Task 4 would have to unwind.

**The deletion this task is really about — partially, per Amendment 6.** `Server.store`,
`Server.subs`, `Server.connections` and `emit` are `Option`-taken into `Rc<RefCell<_>>` turn shares
and restored via `unwrap_turn_share`. **There are SIX restore sites, not five** (Amendment 6
finding 1 — `dispatch_compact` was the missed one) — find them by function name, not by line
number, since `dispatch.rs` is ~5 000 lines and under concurrent edit:

| Function | After this task |
|---|---|
| `finish_create_session` | plain `&mut` — `StoreSink` survives here |
| `dispatch_session_start_hook` | plain `&mut` — `StoreSink` survives here |
| `dispatch_session_end_hook` | plain `&mut` — `StoreSink` survives here |
| `dispatch_user_prompt_submit_hook` | plain `&mut` — `StoreSink` survives here |
| `dispatch_compact` | plain `&mut` — `StoreSink` survives here (Amendment 6 finding 1 — the plan's own first draft omitted this row) |
| **`dispatch_submit_turn`** | **unchanged** (Amendment 6 finding 2) — its `TurnDelegate` is not rebuilt until Task 3 and still needs these shares; wiring a channel round trip into a still-single-threaded call here would deadlock |

That dance exists because `StoreSink` held a static `&mut` for a turn's whole duration. A `StoreOp`
is a statement, not a turn, so the fields go back to being plain fields for the FIVE functions
above `dispatch_submit_turn` in the table — concurrent-turns.md §4.4's fourth deletion is therefore
**five-sixths landed here, not entire**: `dispatch_submit_turn`'s own dance is Task 3's to remove,
once `TurnSink`'s channel round trip has a thread on the other end of it to make it meaningful
(Amendment 6). **Do the five in this task, not later**, because every later task would otherwise be
written against a shape that is about to disappear.

`StoreSink` survives for the inline path (Constraint 4), for the five session-lifecycle/hook/
compaction dispatches above (a new plain-`&mut` constructor, `StoreSink::from_mut`, alongside the
unchanged `StoreSink::new`), and for `dispatch_submit_turn`, which keeps `StoreSink::new`'s
`Rc<RefCell<_>>` shares.

**Tests first:** a `StoreOp` round trip against a real `SessionStore` producing the same `Seq` as a
direct `append`; `ChannelBlobs::get` returning the same bytes as a direct `SessionStore` resolve for
a `:memory:` database; `TurnSink` and `ChannelBlobs` are `Send` (`assert_send`); the
**`grep`-shaped Constraint 2 test** — no `Mutex`/`RwLock` wrapping `SessionStore`, and exactly one
`Connection::open*` call site outside `BlobReader` — which runs from here on; and every existing
`dispatch.rs` test green with the turn-share dance removed from the five non-delegate functions.

**Gate:** `cargo nextest run -p hephaestus-server`;
`cargo clippy -p hephaestus-server --all-targets -- -D warnings`.

**Done (corrected, Amendment 6):** `unwrap_turn_share` has exactly ONE caller left in
`crates/server/src/` — `dispatch_submit_turn` — down from six; `Rc::try_unwrap` still appears
(inside `unwrap_turn_share` itself, and in `dispatch_submit_turn`'s own construction), and the
commit message names concurrent-turns.md §4.4 as the justification for the five deletions that DID
land (Constraint 17) and Amendment 6 as the reason the sixth did not. No turn runs on a thread yet
— that is Task 3.

---

## Task 3: turn-runner threads, the turn registry, and acceptance-time `turn/submit`

**Files:** `crates/server/src/dispatch.rs` (`dispatch_submit_turn`, a new `TurnRegistry`,
`Server::turns_idle`), **`crates/server/src/delegate.rs`** (`TurnDelegate` rebuilt over the channel
— see below), `crates/server/src/controls.rs` (`Inbound::TurnFinished`),
`crates/server/src/transport.rs` (`dispatch_loop`'s break condition), a new
`crates/server/tests/concurrency_e2e.rs`, and the `QueueIngredients` fixtures this task's tests use
(Constraint 21).

**Two preconditions this task owns and an earlier draft did not name.**

1. **The blocking-subagent path must move with the turn.** `dispatch_submit_turn` builds
   `crate::delegate::TurnDelegate::new(...)` over the same four `Rc<RefCell<_>>` shares
   `StoreSink` held, and `crates/server/src/delegate.rs` constructs a **second `StoreSink`** for
   the child (`StoreSink`'s own doc says so). A blocking child runs inside the parent's tool call,
   so after this task it runs on the **parent's turn thread**, where there is no store to share.
   `TurnDelegate` is rebuilt over the parent's `TurnSink`/channel, and `begin`'s
   `create_session` + `author_preamble` go through Task 2's `StoreOp::BeginChild`.
   **`background: false` must produce a byte-identical event sequence after this task** — asserted,
   because the blocking path is already shipped behaviour and this is where it silently breaks.
2. **Nothing in this task may test two concurrent sessions**, because the fixture cannot express
   them yet: `QueueIngredients`'s single `Mutex<VecDeque<TurnScript>>` would have the two sessions
   draw each other's scripts (Constraint 21). Task 3b keys it by session and owns every
   two-session test and the first throughput number. This task's tests are all single-session or
   single-session-plus-a-refusal.

`dispatch_submit_turn` stops calling `Agent::run_turn`. It:

1. refuses with the **temporary internal `TurnInFlight` stand-in** (Phase A's note) if this session
   already has a registry entry, or if the registry is at `[concurrency] max_turns`;
2. inserts a `LiveTurn { session, turn, parent: Option<SessionId>, controls: Sender<ControlEvent>,
   replies: Sender<StoreReply> }` into the `BTreeMap` registry (Constraint 7 — the order reaches
   the interrupt cascade, which reaches the log);
3. spawns a named thread (`thread::Builder::new().name(format!("turn-{session}"))`) carrying
   `Arc<dyn AgentIngredients>`, `Arc<dyn CoreClock>`, a `TurnSink`, a `TurnControls`, the session,
   the content and the skills — **and builds the whole `Agent` inside the thread**, so no `!Send`
   part ever crosses (concurrent-turns.md §2.3);
4. emits `Response::TurnSubmitted` **immediately**, at acceptance.

The thread ends by sending `Inbound::TurnFinished { session, turn, outcome }`; dispatch removes the
registry entry on receipt. `dispatch_loop`'s break condition gains `&& server.turns_idle()`.

**The dispatch-side tail moves with the registry entry, and it is the half of this task a reader
will not expect.** `dispatch_submit_turn` does store-bound work on *both* sides of
`Agent::run_turn` that stays on dispatch: `hephaestus_vcs::capture(..., Baseline, ...)` before the
turn, and afterwards the `McpServerObserved` append, `capture(..., Head, ...)`, the
`WorkspaceSnapshotted` append, and the response emission. `Baseline` stays where it is (it already
runs before the turn, and now runs at acceptance). **Everything after `Agent::run_turn` moves,
verbatim, into the `Inbound::TurnFinished` handler**, and the state it needs —
`repo_root`, `turn_ref_segment`, `commit_timestamp`, the MCP observation handle — is carried on
`LiveTurn` (concurrent-turns.md §2.2's field list) rather than re-derived. It is a mechanical move,
it keeps `diffs_e2e.rs` and `mcp.rs` green, and skipping it would silently stop appending
`WorkspaceSnapshotted` for every threaded turn.

**The inline path is kept as a named mode, not as a fallback that might silently engage**
(Constraint 4): a `Server` with no transport attached runs the turn on the caller's thread through
the surviving `StoreSink`. A test asserts the two paths produce **identical event sequences** for
one scripted turn, which is what makes every existing pure-`handle` test meaningful rather than
merely passing.

**Tests first:** one scripted turn runs on a turn thread and its event sequence is **byte-identical
to the pre-task serial baseline**; a second `turn/submit` on a busy session is refused and appends
**no events at all** (the atomic-refusal discipline
`submit_turn_with_unknown_skill_name_errors_with_no_new_events` already holds for skills);
`turns_idle()` is false with a live turn and no connections; inline-vs-threaded event-sequence
identity; `WorkspaceSnapshotted` and `McpServerObserved` still bracket a threaded turn
(`diffs_e2e.rs`/`mcp.rs` unchanged and green — the tail move's only real assertion); a blocking
`task` child still produces its byte-identical event sequence (`subagents_e2e.rs` unchanged);
a dropped reply channel ends the turn rather than hanging it; and a turn thread panicking is
observed as `TurnFinished { outcome: Failed }` with the registry entry removed rather than as a
poisoned server.

**Gate:** `cargo nextest run -p hephaestus-server`;
`cargo clippy -p hephaestus-server --all-targets -- -D warnings`.

**Done:** every existing `server` e2e suite is green **with no edits to its assertions** — that,
not a throughput number, is what proves the turn moved threads without changing what it does.

**Amendment 7 — Task 3's own text corrected against the code, six findings, 2026-09-19 (the Task
3 implementing agent, CODE-ONLY — no cargo/nextest/clippy available to this task; the coordinator
runs the gate from the message file this task writes). Per Constraint 18 (predictions/plans that
come out wrong are recorded, not smoothed over) and CLAUDE.md's own rule to amend the spec/plan in
the same change.**

1. **`AgentIngredients::build` moves BEFORE the inline/threaded branch point, not after it, and
   the branch is NOT where an earlier draft of this task placed it (right before `Agent::new`,
   after `Baseline` capture).** Two reasons, both load-bearing, neither stated as a hard
   constraint anywhere the implementing agent could find before discovering them the hard way:
   `Provider` (`crates/providers/src/provider.rs`) and `Approver` (`crates/core/src/
   approver.rs`) carry NO `Send` bound — concurrent-turns.md §2.3's own table only claims
   `Policy`/`Tool`/`McpOperations` are "already `Send + Sync`", and reading that table as
   implying `Provider`/`Approver` are too (because they are `build()`'s other two return values)
   is the trap: they are not, and this plan's own "not in scope" list forbids adding the bound
   ("No `Send` bound added to any `core` trait"). So `Box<dyn Provider>`/`Box<dyn Approver>`
   cannot be moved into a spawned thread's closure at all — `build()` must run ON the turn
   thread, which concurrent-turns.md §2.3's prose already says ("call it on the turn thread and
   every one of those is born there and dies there") but this plan's own Task 3 text never
   states as an implementation requirement. Separately, and independently sufficient on its own:
   several `crates/server/tests/*.rs` `QueueIngredients` fixtures pop a scripted turn off a
   queue INSIDE `build()` (CLAUDE.md's own falsified-sub-prediction paragraph about
   `context_window` documents this exact hazard once already, for a different call site) —
   calling `build()` on dispatch (for the inline path's own use) AND again on a turn thread
   would silently drain two scripted turns for one `turn/submit`. `dispatch_submit_turn`'s own
   branch therefore sits right after the `UserPromptSubmit` hook dispatch and right before
   `ingredients.build`, not after `Baseline` capture as an earlier draft had it; `Baseline`
   capture itself is duplicated (cheaply — it is a `git` shell-out, not a store call) into the
   threaded branch's own small pre-turn block, since it needs nothing `build()` returns.

2. **`crates/server/src/delegate.rs`'s `TurnDelegate` is NOT rebuilt in place.** A NEW, sibling
   type, `ChannelTurnDelegate`, implements `Delegate` over the channel instead — `TurnDelegate`
   itself, and every line of its existing `Rc<RefCell<_>>`-sharing body, is untouched (diffed
   against this task's own starting tree: zero lines changed in the `TurnDelegate` struct or its
   `impl` block). This is the one deviation from the plan's own WORDING — "`TurnDelegate` is
   rebuilt over the parent's `TurnSink`/channel" — done deliberately rather than by oversight:
   `TurnDelegate` is exercised by dozens of existing tests (this file's own `mod tests`, plus
   `crates/server/tests/subagents_e2e.rs`) that construct and assert on it directly, and this
   task runs with NO compiler available to verify an in-place refactor before the coordinator's
   gate — the risk of silently breaking that surface for a plan-text preference a sibling type
   satisfies operationally (the same depth/budget/model-resolution rules, the same
   `StoreOp::BeginChild` round trip, the same `ChildOutcome` mapping) was judged not worth
   taking. **One coordination note this affects**: the "Sequencing against permission-modes"
   table below names `crates/server/src/delegate.rs`'s `NoAsk::new(...)` constructor line as
   something this plan's Task 3 rewrites, to be landed under by permission-modes' Task 7
   afterward — that line (inside `TurnDelegate::run`) is UNTOUCHED by this task, so
   permission-modes' one-line change lands on an unmodified target either way; the note's own
   ordering advice is now moot rather than wrong.

3. **`StoreOp` gains one variant this plan's own Task 2 sketch did not name: `SessionSummary`.**
   `ChannelTurnDelegate::begin`'s depth walk (subagents.md §6.1's `ancestor_depth`, which reads
   `session_summary` repeatedly up the `.parent` chain) and its own `parent_summary` read both
   need it — there is no other way to reach `SessionStore::session_summary` from a turn thread.
   This also corrects a Task 2 documentation claim: `StoreOp::BeginChild`'s own doc said the
   caller's depth/budget/model-resolution steps "stay on the turn thread because none of them
   touches the store" — true of budget (an in-memory counter) and model resolution
   (`AgentIngredients::build`, no store), but NOT of depth, which walks `session_summary`. Fixed
   in `turnsink.rs`'s own doc comment in this same commit.

4. **`turnsink.rs`'s `Inbound::Store` doc comment still said "one channel per turn thread,
   created once and reused" — the ORIGINAL, pre-fix design Task 2's own post-commit fix (in the
   same task) replaced with a fresh, single-use channel per operation.** `turnsink.rs`'s own
   module doc and `StoreOp`'s own doc were already corrected at that time; `controls.rs`'s
   `Inbound::Store` variant doc was not, and is fixed in this commit — a second doc site Task 2's
   own fix missed, not a new finding.

5. **Steering, approvals, MCP, compaction hooks and tool hooks are NOT wired for a threaded
   turn in this task — five named gaps, not silently dropped.** `agent.set_controls` is never
   called (Task 4's own `ControlInbox` router/per-turn-endpoint split, concurrent-turns.md §4.1,
   builds the `Send`-safe `TurnControls` this would need); `agent.set_mcp` is never called (the
   `ObservingMcp` recorder's borrow does not cross a thread, and this task does not build a
   `Send`-safe replacement); `agent.set_compaction_hooks`/`agent.set_tool_hooks` are never called
   (`ServerCompactionHooks`/`ServerToolHooks` both hold `!Send` `Rc<RefCell<SessionStore>>`
   shares). A threaded turn's `Approver` is the ingredients-built one, UNWRAPPED — no
   `ChannelApprover` analog — so every `Ask` on a threaded turn goes straight to
   `DenyingApprover` on every production path, which is exactly what `ChannelApprover` itself
   already falls back to on `StoreOp::MintApproval`'s unconditional `NoListener` (Task 2's own
   conservative stance) — not a new gap, the same one made to apply here too. Each is documented
   at its own call site (`Server::spawn_turn_thread`'s doc, `ChannelTurnDelegate`'s own doc) with
   its own trigger. Consistent with, and covered by, Constraint 20's own acknowledgment that the
   tree is not shippable between Task 3 and Task 6.

6. **`transport::dispatch_loop`'s break condition does NOT gain `&& server.turns_idle()` in this
   task**, though Task 3's own text says "`dispatch_loop`'s break condition gains
   `&& server.turns_idle()`." Deliberately not done: `Server::enable_turn_threads` (the new,
   explicit, opt-in seam this task adds so no EXISTING test or production call site is affected —
   Global Constraint 4's own "named mode, not a fallback that might silently engage") is never
   called by any caller of `dispatch_loop` that ships in this task (not `transport::serve`, not
   `crates/gateway`, not `crates/cli`) — the only caller that ever enables it is this task's own
   `crates/server/tests/concurrency_e2e.rs`. Widening a shared, heavily-tested function's break
   condition for a code path nothing production-shaped exercises yet was judged a worse risk than
   leaving it unwidened and naming the gap: **a future task that wires `enable_turn_threads` into
   a real daemon must widen this break condition in the same change**, or `dispatch_loop` can
   return while a turn is still running, leaking that turn's own `Inbound::TurnFinished` into a
   channel a later `dispatch_loop` call may or may not still be draining (harmless in this
   process's memory — the registry entry is still cleared whenever SOME future call does drain
   it — but a client waiting on that session's stream would see nothing until then). This task's
   own tests never trigger the gap: every test drains the turn to completion (polling
   `log/events` for `WorkspaceSnapshotted`) before disconnecting.

`max_turns` (concurrent-turns.md §4.3) is a NEW `Server`-local `u32` field with a setter
(`Server::set_max_turns`), defaulting to 8 with the doc's own provenance ("an analogy... not a
measurement") — **not yet wired to `[concurrency] max_turns` in `AgentConfig`/`hephaestus.toml`**,
since that TOML surface is `crates/core/src/config.rs`'s own file, assigned by this plan's own
Task 7 file list (background children) to the task that also lands `max_concurrent_children`. Not
a deviation — Task 3's own text names the refusal condition ("if the registry is at `[concurrency]
max_turns`") without naming where the config value comes from, and no earlier task lands that
file.

`crates/server/src/dispatch.rs` +595, `delegate.rs` +346, `controls.rs` +29, `transport.rs` +9,
`turnsink.rs` +52 (`git diff --numstat` against this task's own starting tree, non-test and test
lines together — this task's own new test file, `crates/server/tests/concurrency_e2e.rs`, is
separate and not counted in those five). **Flagged per Constraint 19's own instruction** ("a task
that discovers it will [exceed the ~400 non-test-line budget] says so"): this overruns it, for the
same reason Task 2's own commit message gave when it overran — the overrun's source is traceable
(the inline/threaded split needed a real extraction, not a small diff; `ChannelTurnDelegate` is a
genuinely new ~350-line type, not a generalization; every new mechanism needed the same
provenance-comment density this codebase already carries elsewhere) rather than diffuse. The
coordinator's call on whether this should have been two tasks.

---

## Task 3b: the concurrency fixture, the two-session suite, and the first throughput number

**Files:** the `QueueIngredients` implementations in
`crates/server/tests/{streaming_e2e,subagents_e2e,compaction_e2e,diffs_e2e,mcp,memory_e2e,todo_e2e}.rs`
and `crates/gateway/examples/scripted_daemon.rs` (keying), a new
`crates/server/tests/concurrency_e2e.rs`.

**Test-only, and that is the point** — it is split from Task 3 so the thread move lands against
unchanged fixtures (the strongest evidence it changed nothing) and the fixture change lands against
an unchanged server.

**The fixture defect, measured rather than assumed** (Constraint 21): `QueueIngredients` holds one
`Mutex<VecDeque<TurnScript>>` and `AgentIngredients::build` pops its front — and `build` is called
per `turn/submit`, per `session/create`, per `session/list` and inside `dispatch_compact`. With two
turns running, the two sessions draw each other's scripts, so a two-session test is not merely
flaky, it is meaningless. **Key the queue by `SessionId`** (a `Mutex<BTreeMap<SessionId,
VecDeque<TurnScript>>>` with the existing single-queue constructor kept for every one-session test,
so no existing fixture's call sites move). CLAUDE.md's own falsified-sub-prediction paragraph about
`context_window` is the precedent for why a side-effecting `build` is a footgun; this is the second
time it has bitten.

**Tests first:** two scripted sessions submitted back to back both reach `TurnEnded`, and each
session's appends replay **byte-identically to its serial baseline** (the §0.1 falsifier, landed
as a test rather than deferred to Task 13); the two turns demonstrably overlap in wall clock;
`max_turns` refuses the N+1th submit with the Phase A stand-in and appends nothing; an approval
pending in session A does not affect session B's turn.

**Gate:** `cargo nextest run -p hephaestus-server`;
`cargo test -p hephaestus-gateway --example scripted_daemon`
(CLAUDE.md: an example's own `#[cfg(test)]` module is not run by `-p` alone).

**Done:** the completion note carries this pipeline's first throughput number, with the method
(fixed per-step delay, five runs, median and spread) stated so Task 13 can re-run it identically.

---

## Task 4: the control router — split `ControlInbox`, delete the three seam mechanisms, shrink CLAUDE.md's IO list

**Files:** `crates/server/src/controls.rs` (the split; `classify_mid_turn`; the deferred
`VecDeque`; `begin_turn`/`end_turn`; `ChannelApprover`; `LiveControls`),
`crates/server/src/dispatch.rs` (`initialize_at_seam`/`subscribe_at_seam` collapsing back into
`initialize`/`dispatch_subscribe`; the approval registry), `crates/server/src/transport.rs`
(`dispatch_loop`'s deferred-queue branch and the `Connected` redelivery dance), `CLAUDE.md`
(the dispatch-thread IO list), `crates/server/tests/subagents_controls_e2e.rs`,
`crates/server/tests/multi_client_e2e.rs`.

`ControlInbox` splits along the thread boundary it now straddles (concurrent-turns.md §4.1):
dispatch keeps a `ControlRouter` (`BTreeMap<SessionId, LiveTurn>` — the Task 3 registry, now also
the routing table — plus `BTreeMap<ApprovalId, SessionId>` plus the `ApprovalId` minter); each turn
thread owns a `TurnControls` with its own `Receiver<ControlEvent>`, its own latch and its own
pending approval. `ChannelApprover` and `LiveControls` are rebuilt over `TurnControls` **on the
turn thread**, so neither gains a `Send` bound and neither crosses anything.

**`ApprovalId` minting stays on dispatch** (`StoreOp::MintApproval`), so ids stay strictly
increasing across the process — the property `controls.rs` promises today and which N independent
minters would silently break. **The reply is two-valued**: `Minted(ApprovalId)` or `NoListener`,
because the guard that decides whether anyone could possibly hear the broadcast reads
`Connections`, which stays on dispatch (concurrent-turns.md §4.1). On `NoListener` the turn thread
consults its own fallback approver (`DenyingApprover` on every production path) and no
`ApprovalId` is minted — the rule CLAUDE.md already records, now reachable as a steady state
rather than only as a teardown race, because §4.5 permits a turn with no connection attached.

**`Inbound::Disconnected` stops aborting turns, and this is a repair rather than an addition**
(concurrent-turns.md §4.2.1). Today `ControlInbox::evict` returns `Connections::is_idle()` — a
**process-wide** predicate — and its callers turn that into `ControlEvent::Disconnected`, which
`core`'s boundary poll turns into `TurnEndReason::Aborted`. With N turns that has no answer to
*which* turn it aborts, and §4.5 requires a detached child to outlive every client. After this task
a disconnect evicts the connection and drops its subscriptions and **ends no turn**; a client that
wants a turn stopped sends `turn/interrupt`. **Land this with Task 5's idle-shutdown change or
neither works**: without it §4.5 is unreachable, and without §4.5 this leaves a turn alive for a
daemon that will time out and kill it 300 s later.

**The four newly-exposed methods are refused** (concurrent-turns.md §4.2.1). Deleting the deferred
`VecDeque` makes `log/append`, `turn/compact`, `session/delete` and `session/resume` reachable
against a live turn for the first time. All four answer the Phase A `TurnInFlight` stand-in
(`-32010` after Task 6) when the named session has a live turn — `session/delete` also when it has
live descendants. This is not optional tidying: `dispatch_append` appends arbitrary drafts with no
guard, and `dispatch_compact` runs a **provider round trip** and a `Shadow::Replace` over a context
a turn thread is mid-step on. A task that deletes the queue without landing these refusals ships a
regression.

**Three deletions, each naming its section in the commit message** (Constraint 17): the deferred
`VecDeque` and `dispatch_loop`'s pop-the-queue branch; `classify_mid_turn`'s service of
`initialize`/`stream/subscribe` at the turn's seams; the immediate-and-redelivered
`Inbound::Connected` dance. All three exist only because dispatch blocked inside a turn.

**CLAUDE.md's dispatch-thread IO list shrinks in this task** (Constraint 5): entry 3 struck with
its reason (`Tool::execute` no longer runs on the dispatch thread, so its own text is false), entry
4 narrowed to `session/create`/`session/resume`/`session/close`, entry 2 split. This is the first
removal from that list in the repo's history and the commit message says so.

**Tests first:** a steer routed to session A while session B also runs reaches A's queue and not
B's; two approvals pending on two sessions at once, each answered by `ApprovalId`, first-answer-wins
per approval, with `approval/resolved` broadcast for each; a wrong `ApprovalId` still answers
`-32007` and **does not burn** the real pending request; a mid-turn `initialize` and
`stream/subscribe` now succeed on the ordinary path (the seam-service tests are rewritten to assert
the ordinary path, not deleted — the *behaviour* they pinned must survive their mechanism);
`DrainMode` validation reads the routed turn's configured mode; `multi_client_e2e.rs`'s
fan-out ordering is unchanged under two concurrent turns; **the last connection disconnecting does
NOT end a running turn** (the §4.2.1 repair, asserted on the turn's own event stream — no
`TurnEnded { Aborted }`); **`MintApproval` answers `NoListener` with no connections attached and
the turn's fallback approver decides immediately** rather than waiting out the 30-minute timeout;
and **`log/append`, `turn/compact`, `session/delete` and `session/resume` are each refused against
a live turn and each append nothing**, with the idle-session path for all four unchanged.

**Gate:** `cargo nextest run -p hephaestus-server`;
`cargo clippy -p hephaestus-server --all-targets -- -D warnings`.

**Done:** `classify_mid_turn` no longer names `initialize` or `stream/subscribe`; CLAUDE.md's IO
list is three entries with entry 3 gone; `transport::serve` flips to threaded again
(`server.enable_turn_threads()` re-added at its own entry, Task 3c's B1, reverted the same day
it landed and deferred here — see Task 3c's own addendum for the measured reason) and the eight
tests Task 3c's table names plus `concurrency_e2e.rs`'s
`a_serve_driven_server_answers_turn_submitted_at_acceptance_while_the_turn_still_runs` are
un-ignored (or, per that table's third row, deleted rather than un-ignored, where the row says
so). **Amended below**: the Done line's opening clause ("`classify_mid_turn` no longer names
`initialize` or `stream/subscribe`") is corrected — the MECHANISM is not deleted, only
unreachable in production; see the addendum's first item.

**Addendum — the design review's fix pass (review-t4.md, 2026-09-20, CODE-ONLY).** The review's
recommendation was (b): commit after a named fix list, not a redesign. Landed here, on the same
uncommitted tree, before the commit:

1. **H1 (HIGH, production hole), fixed.** A client disconnect while an approval is genuinely
   pending (a listener existed at MINT time, per `handle_mint_approval`'s own guard, and then
   left mid-wait) left `ThreadedApprover::request` blocked on the full 30-minute
   `APPROVAL_TIMEOUT`, with nothing re-running the "nobody could hear it" guard after mint —
   only the inline path's `consume_during_wait`/`request_approval` (controls.rs:1030/1059) had
   this covered. Fixed in `Server::handle_inbound`'s `Inbound::Disconnected` arm (dispatch.rs): a
   new `Server::fail_pending_approvals_no_listener` pushes a synthetic
   `RoutedControl::ApprovalDecision { .. , Cancelled }` down every live turn's own channel once
   the same guard (`local_writer.is_none() && connections().is_idle()`) goes true, converging on
   the SAME `StoreOp::ResolveApproval` exit a real decision does. The `serve`/stdio path's own
   half of the hole — `local_writer` was cleared only by `TeardownOnDrop::drop`, i.e. only once
   `dispatch_loop` had ALREADY broken, which a live approval wait's own `turns_idle()` conjunct
   prevented — is fixed by clearing it eagerly, at the ordinary mid-loop `Inbound::Disconnected`
   this arm already handles for `LOCAL`, not only at teardown. Regression test:
   `transport::tests::disconnect_while_an_approval_is_pending_ends_the_turn_promptly_not_after_30_minutes`.
2. **H4 (HIGH, batch-blocking), `crates/tui/` casualties `#[ignore]`d, not fixed — out of file
   list.** `crates/tui/tests/end_to_end.rs` is left FAILING/HUNG under the re-flipped selector by
   `app.rs:1476` (`Response::on_response`'s `TurnSubmitted` arm sets `TurnState::Idle`
   unconditionally, correct under the old completion-time contract, wrong now that the response
   arrives at ACCEPTANCE) — a client-side gap `crates/tui/src/` is not in this task's own file
   list to fix, ruled Task 12's (Constraint 20 already declares the tree unshippable through Task
   6). Five were named with certainty at THIS pass and `#[ignore]`d with a reason naming Task 12
   and `app.rs:1476` — **corrected by the routing-debug fix pass below (item 9): the coordinator's
   own measured gate (2026-09-20 10:53) showed only THREE of the five actually fail** —
   `approval_request_renders_and_allow_once_runs_the_tool_end_to_end`,
   `denying_the_approval_resolves_the_call_as_a_synthetic_denial`,
   `turn_events_render_live_mid_turn_before_the_turn_submitted_response` — **stay `#[ignore]`d**,
   still for `app.rs:1476`'s reason, still Task 12's to fix. The other two,
   `esc_interrupts_a_running_turn_which_ends_aborted` and `enter_mid_turn_steers_the_running_
   turn_and_the_drain_reconciles_the_echo`, were un-ignored and RUN (not guessed) by the
   routing-debug pass and PASS on this tree — the app.rs:1476 gap this item names evidently does
   not reach either scenario's own assertions (neither test inspects `TurnState` directly, unlike
   the three that still fail). **The remaining four
   Task 3c's own text named ("plus four more that HUNG") are NOT identified here, named rather
   than guessed**: `end_to_end.rs` holds exactly 13 tests, of which exactly 9 drive a real
   `serve`-backed server (`start`/`start_with`/`start_controls`) — the five above account for all
   four `ServerUnder::Controls` tests plus one `ServerUnder::Echo` test, leaving exactly four
   more real-server tests unaccounted for
   (`entry_lands_in_a_session_and_say_renders_chat_items`,
   `continue_resumes_the_latest_open_session_and_replay_rebuilds_the_chat`,
   `sessions_overlay_lists_humane_rows_and_esc_closes`,
   `slash_quit_returns_and_the_server_thread_joins_clean`) — a count that matches "four more"
   suggestively but not conclusively: the last of those four submits no turn at all before
   `/quit` and has no plausible mechanism to hang by, which breaks the clean 4-for-4 match: a
   coincidence in the ARITHMETIC is not a proof about WHICH four. Rather than `#[ignore]` tests
   that may still be green (three of the four plausibly race `Harness::settle`'s in-flight-based
   quiescence against the new acceptance-time ordering but are not confirmed broken; the fourth
   very likely is NOT), this addendum leaves them un-ignored and hands Task 12 the instruction:
   run `cargo nextest run -p hephaestus-tui` first and `#[ignore]` whatever it actually finds,
   the same way Task 3c did for `transport.rs`/`gateway`. Task 12's own Done line is amended to
   say so.
3. **H2 (HIGH), fixed.** The plan's own "Tests first" paragraph (above) named the replacement
   explicitly and it had not landed: "the last connection disconnecting does NOT end a running
   turn." Landed as `transport::tests::disconnect_mid_turn_does_not_abort_the_turn`, inverting
   the deleted `disconnect_mid_turn_closes_the_turn_durably` (same rig — `EofFlagged`/
   `TestGate`/`gated_controls_server` — kept, not rebuilt) — asserts `TurnEnded{Completed}`, that
   `serve` returns `Ok`, and that a resume on a fresh `Server` over the same store repairs
   NOTHING. `subagents_controls_e2e.rs`'s twin
   (`disconnect_during_a_child_aborts_child_then_parent_durably`'s own inverted replacement) is
   **not** landed in this pass — named here as a gap this addendum did not close, since a
   blocking child's own rig is a separate file this fix pass did not open; flagged for the same
   fast follow-up Task 5 already owns.
4. **H3 (HIGH), landed at minimum.** `dispatch.rs`'s `mod tests` gained: the five `TurnInFlight`
   refusals (`log_append_against_a_live_threaded_turn_is_refused_turn_in_flight`,
   `turn_compact_against_a_live_threaded_turn_is_refused_turn_in_flight`,
   `session_delete_against_a_live_threaded_turn_is_refused_turn_in_flight`,
   `session_resume_against_a_live_threaded_turn_is_refused_turn_in_flight`,
   `session_close_against_a_live_threaded_turn_is_refused_turn_in_flight` — each refused +
   appends nothing; the idle path is asserted unchanged for `log/append`, `session/delete` and
   `session/close` in the same test, and left to this crate's own pre-existing compaction/resume
   suites for `turn/compact`/`session/resume`, which Task 4 did not touch); the wrong-`ApprovalId`
   test (`a_wrong_approval_id_answers_the_error_and_does_not_burn_the_real_pending_request`); the
   two-session approval test
   (`two_approvals_pending_on_two_sessions_are_each_answered_independently_by_id`); and the
   `NoListener`-at-mint test
   (`mint_approval_with_no_connections_attached_answers_no_listener_immediately`). **Not landed**
   (named per this fix's own "at minimum" instruction, folded to a Task 4b below): the mid-turn
   `initialize`/`stream/subscribe` seam-service rewrite, and `multi_client_e2e.rs`'s fan-out
   ordering under two concurrent turns.
5. **M2 (MED), fixed.** `transport::tests::mid_turn_interrupt_end_to_end_over_pipes`'s racy
   `sessions_at < turn_ended_at` assertion (nothing orders a same-thread pipe answer against a
   DIFFERENT thread's own boundary poll) is dropped; `interrupted_at < turn_ended_at` replaces it
   (genuinely ordered: `interrupted_at` IS the ack for the frame that routes the interrupt the
   turn thread's poll then drains), alongside the two assertions already sound
   (`submitted_at < interrupted_at`, `interrupted_at < sessions_at`).
6. **M4 (MED, cosmetic), fixed.** `transport::tests::turn_events_stream_mid_turn_before_the_response`
   renamed to `turn_events_stream_mid_turn_after_the_acceptance_response` — its own assertion
   (`at > turn_submitted_at`) now proves the opposite of what its old name claimed; substance
   unchanged (`saw_prelude` still proves genuine mid-turn delivery, deltas still sit strictly
   between `TurnStarted`/`TurnEnded`).
7. **M1 (MED), this paragraph.** The Done line above ("`classify_mid_turn` no longer names
   `initialize` or `stream/subscribe`") is false of this tree and stays false: the deferred
   `VecDeque`, the seam service, and the `Inbound::Connected` redelivery dance
   (concurrent-turns.md §4.4's three named mechanisms) are UNCHANGED in `controls.rs`. The
   agent's own reasoning for not deleting them is sound and is RATIFIED here rather than merely
   accepted in a commit message: Global Constraint 4 requires the inline path (a bare `Server`,
   `handle`/`handle_emit` only) stay byte-identical, and this mechanism is what backs it — ~6
   `controls.rs` tests plus all of `multi_client_e2e.rs` (which drives `dispatch_loop` directly
   and never calls `enable_turn_threads`) depend on it. §4.4's deletion is therefore NOT free the
   way §4.4 itself assumed, and deleting blind with no compiler is exactly how this pipeline
   already lost 9 hours once (Task 3c's own B1 measurement). **Ruling: leave the code. Task 5 is
   NOT the task that deletes it** (Task 5 is lifecycle, a different file's worth of scope) — a
   new **Task 4b** is named as the owner of that deletion, gated on Task 5/6 landing first so the
   inline path's own remaining production callers (if any survive Task 6's stand-in resolution)
   are known before the mechanism backing them is removed. CLAUDE.md's own entry-2/entry-4
   divergence from this plan's ORIGINAL predicted text (entry 4 narrows to drop `turn/submit`;
   entry 2 splits) is likewise already recorded in CLAUDE.md itself (its "Server and client"
   paragraph, 2026-09-20) — this paragraph is the plan-side half of that same Constraint 18
   record, since a commit message is not where a plan's own false prediction gets corrected.
8. **M3, L1, L2, L3 — not fixed, named.** M3 (coverage illusion: `multi_client_e2e.rs`, the
   `controls.rs` seam tests and every bare-`Server` test now exercise a path no real daemon
   takes) folds into item 4's Task 4b line above. L1 (a post-timeout `approval/respond` is acked
   but never applied — a narrow wire lie in that one race window) is documented here rather than
   fixed: comparing the incoming decision against `LiveTurn.pending_approval` before acking is
   the priced repair, left to Task 4b alongside the seam-mechanism deletion it would want to
   re-verify against anyway. L2 (re-ignoring `a_panicking_dispatch_lets_serve_return_rather_than_hang`)
   was already correct per Task 3c's own table and needed no further action. L3 (`RoutedDelegatedControls::poll`'s
   unreachable `ControlEvent::Disconnected` arm) is harmless and left as is.

9. **Routing debug pass (2026-09-20, coordinator-directed, same uncommitted tree), the
   coordinator's measured gate's own eight failures traced and fixed.** Two PRODUCTION defects,
   both silent until this pass ran the eight named tests by name with `--no-capture` and added
   temporary `eprintln!`s (removed before landing):
   - **`crates/gateway/src/lib.rs`'s `Listener::run` never called `Server::enable_turn_threads()`.**
     `transport::serve`/`transport::serve_stdio` each call it at their own entry (this task's own
     "Done" line above), but `Listener::run` — the REAL WebSocket daemon's own loop
     (`hephaestus serve --listen`, the one `gui`/the TUI/the web client actually attach to,
     `scripted_daemon.rs`'s own `listener.run` included) — drives `transport::spawn_connection`/
     `dispatch_loop` DIRECTLY, never through `transport::serve`, and so never opted in. Every
     `turn/submit` over a real gateway daemon silently stayed on the pre-Task-4 INLINE path this
     whole task's own effort was never actually reaching — `turn/submit` blocked dispatch for a
     turn's entire duration and answered at COMPLETION, not ACCEPTANCE. Caught by
     `hephaestus-gateway::tests::a_controls_bearing_daemon_delivers_an_approval_request_for_a_
     real_tool_call`'s own `turn_submitted_seen` assertion (only possible on the inline path: the
     `approval/request` notification arriving before `turn/submit`'s own response). Fixed with one
     line, `server.enable_turn_threads();`, at `Listener::run`'s own entry, mirroring `transport::
     serve`'s identical call.
   - **`crate::controls::ThreadedApprover::request` read the bare `APPROVAL_TIMEOUT` constant
     directly**, never `Server::set_approval_timeout`'s override — the inline path's own
     `ControlInbox::request_approval` already honors that override (`self.approval_timeout`), but
     `ThreadedApprover` was built with no way to learn it at all. A threaded turn's `Ask` therefore
     always waited out the real 30-minute production constant regardless of what a test injected —
     invisible whenever nothing needed the override, and a full-hang whenever it did (the FIRST
     thing `mid_turn_steer_end_to_end_over_pipes` needs: `gated_controls_server`'s own 200ms
     injected timeout is what is supposed to fail the "curl" `Ask` closed quickly since nobody
     ever answers it). Fixed with a new `ControlInbox::approval_timeout()` accessor
     (`controls.rs`), read once on dispatch in `dispatch_submit_turn_threaded` and threaded through
     `Server::spawn_turn_thread`'s new 9th parameter into `ThreadedApprover::new`'s new `timeout`
     field, replacing the bare constant in `request`'s own deadline computation.

   Four TEST-ONLY defects, all downstream of the SAME root cause — several pipe-topology tests
   synchronize "close the connection" against `turn/submit`'s own response, which used to fire at
   COMPLETION (so closing right after it was safe) and now fires at ACCEPTANCE (so closing right
   after it races ahead of the turn's own progress): `crates/server/src/transport.rs`'s
   `mid_turn_interrupt_end_to_end_over_pipes` and `mid_turn_steer_end_to_end_over_pipes` each
   moved their own `sink.wait_for_substring(..)` gate from `"type":"turn_submitted"` to
   `"type":"turn_ended"`, so the deliberate `drop(line_tx)` teardown can no longer race ahead of
   the scenario under test. Once a connection genuinely does disconnect mid-turn (the whole point
   of `disconnect_mid_turn_does_not_abort_the_turn`,
   `disconnect_while_an_approval_is_pending_ends_the_turn_promptly_not_after_30_minutes`, and
   `crates/server/tests/streaming_e2e.rs`'s `disconnect_during_approval_wait_closes_the_turn_
   durably`), `Server::handle_inbound`'s `Inbound::Disconnected{LOCAL}` arm tears down
   `local_writer` EAGERLY (H1, item 1 above) — correct production behavior, but it means NOTHING
   the turn appends afterward, `TurnEnded` included, can ever reach that SAME connection's own
   captured sink again (`fan_out_events`'s own documented no-op). All three tests' pre-fix bodies
   still looked for `TurnEnded`/`ApprovalDecided` in that now-permanently-silent stream; fixed by
   reading the durable log off a FRESH `Server` over the same store instead (the identical
   mechanism each test already used for its OWN "no repairs" check), with `TurnEndReason::
   Completed` now asserted explicitly where it previously was not — the very claim concurrent-
   turns.md §4.2.1 exists to prove and the one thing the pre-fix bodies never actually checked.
   `streaming_e2e.rs`'s `full_lifecycle_streams_controls_and_closes_cleanly` needed the same
   "response now answers at acceptance" correction applied throughout (both turns' own `pre`/
   `pre2` sections, `post`/`post2`'s own stopping conditions and ordering assertions), plus
   dropping one comparison between a same-thread dispatch fact and a different-thread turn-thread
   fact (`submitted2`/`listed` vs `ended2`) that M2 (item 5 above) already established is not
   provable in general — the identical racy comparison, not a new one.

   Two TUI tests un-ignored and confirmed by running them, not guessed: `esc_interrupts_a_
   running_turn_which_ends_aborted` and `enter_mid_turn_steers_the_running_turn_and_the_drain_
   reconciles_the_echo` — item 2 (H4) above is corrected in place to name exactly the THREE that
   still fail under `app.rs:1476`'s gap, rather than the five this pass originally `#[ignore]`d
   sight-unseen.

   Files touched: `crates/gateway/src/lib.rs`, `crates/server/src/controls.rs`,
   `crates/server/src/dispatch.rs`, `crates/server/src/transport.rs`,
   `crates/server/tests/streaming_e2e.rs`, `crates/tui/tests/end_to_end.rs`,
   `docs/plans/concurrent-turns-plan.md` (this section, item 2 above). No new files, no `_` arms,
   no new deps, `tokio` still 0.

**Task 4b (new, named by item 7 above): delete concurrent-turns.md §4.4's three now-dead-in-
production mechanisms** (the deferred `VecDeque`, `classify_mid_turn`'s seam service, the
`Inbound::Connected` redelivery dance) from `controls.rs`, rewriting or deleting whatever subset
of its own `#[cfg(test)]` cases and `multi_client_e2e.rs`'s tests pin the mechanism itself rather
than the inline-path BEHAVIOR it currently implements — gated on Task 5/6 so the inline path's
surviving production callers, if any, are known first. Also takes L1's ack-but-not-applied repair
and M3's coverage-illusion sentence.

---

## Task 5: lifecycle — interrupt cascade, `session/close` refusal, idle shutdown, crash recovery

**Files:** `crates/server/src/dispatch.rs` (`Request::Interrupt`, `Request::CloseSession`),
`crates/server/src/recovery.rs` (the unpaired-child rule), `crates/server/src/store.rs` (the
load-time walk that feeds it), `crates/gateway/src/lib.rs` (`Listener::run`'s idle branch),
`crates/server/tests/concurrency_e2e.rs`.

- **`turn/interrupt` cascades** to every live descendant, innermost first, by walking the registry's
  `parent` links (concurrent-turns.md §6.4). Deterministic order, `BTreeMap` (Constraint 7).
  Each descendant gets `TurnEnded { Aborted }` in its own log and `ChildSettled { Aborted }` in its
  parent's; no follow-up is injected into a session that is itself aborting.
- **`session/close` — and `session/delete` — with a live turn or live descendants are refused**
  with the Phase A stand-in for `TurnInFlight`. This is the hooks-plan defect (`CloseSession`
  sealed the log before `SessionEnd` and that append was silently dropped) with more threads;
  a typed refusal that says "interrupt first" is the answer, and a deferred response is a mechanism
  this protocol does not have. `session/delete` is the harder of the two — it removes rows a turn
  thread is still appending to — and concurrent-turns.md §6.3 step 5 depends on **both** being
  refused for its "an orphan you can open, never a loss" property to hold.
- **Idle shutdown**: `gateway::Listener::run`'s idle branch asks `Server::turns_idle()` rather than
  tracking turns itself. A daemon with a live detached turn and no connections stays up. **This is
  only reachable because Task 4 stopped a disconnect from aborting the turn** — the two changes are
  one behaviour and this task's test asserts the pair, not the predicate alone.
- **Crash recovery**: the ladder gains the unpaired-child rule concurrent-turns.md §8.2 makes
  decidable — **written here against `ChildSpawned`/`ChildSettled` only, and extended to
  `ChildDetached` by Task 8**, because Task 6 has not run yet. The task text says so explicitly so
  the follow-up is scheduled rather than forgotten.

**Tests first:** interrupting a parent aborts a two-deep lineage innermost-first, asserted on the
event streams of all three sessions; `session/close` **and `session/delete`** on a busy session are
each refused and append nothing; a gateway with `--idle-shutdown 1` and a running turn **whose last
client has disconnected** does not exit, and does exit once the turn ends (the Task 4 + Task 5 pair,
asserted together); a session loaded with a `ChildSpawned` and no `ChildSettled` gets a synthesized
`ChildSettled { Aborted }` and the child's own log gets `TurnEnded { Interrupted }`.

**Gate:** `cargo nextest run -p hephaestus-server`;
`cargo nextest run -p hephaestus-gateway`;
`cargo clippy -p hephaestus-server --all-targets -- -D warnings`;
`cargo clippy -p hephaestus-gateway --all-targets -- -D warnings`.

**Done:** `crates/gateway/src/`'s only change is the idle predicate — a single call, reported as a
line count against a prediction of **≤5 lines**.

**Addendum — landed 2026-09-20 (CODE-ONLY), one falsified prediction recorded rather than
smoothed over, plus what this task confirmed rather than re-did.**

1. **`session/close`/`session/delete`'s own-turn refusal was already Task 4's** (H3, five
   `TurnInFlight` tests including `session_close_against_a_live_threaded_turn_is_refused_turn_in_
   flight`). Not re-implemented. What THIS task added is the "or live descendant" half
   `turn_in_flight_for`'s own doc left explicitly unchecked ("no `LiveTurn` yet carries
   parent-link data") — a new `Server::turn_in_flight_for_lineage` (layered on
   `turn_in_flight_for`, not folded into it, since `log/append`/`turn/compact`/`session/resume`
   deliberately keep the narrower self-only check per §4.2.1's own table) plus
   `Server::live_descendants_innermost_first`, both `dispatch.rs`. Interrupt cascade
   (`Request::Interrupt`) reuses the same descendant walk.
2. **The interrupt cascade's descendants are reached via `session/create { parent }` linkage,
   not `ChildSpawned`.** Before Task 8's background detach, a blocking child never gets its own
   `self.turns` entry (it runs nested on the parent's turn thread —
   `crate::delegate::ChannelTurnDelegate`'s own doc), so the only way a "live descendant" exists
   today is a session a client linked directly and separately `turn/submit`ted — exactly §6.4's
   own words for the detached-child case, reached early. `live_descendants_innermost_first`
   walks `SessionStore::session_summary(..).parent` per live turn rather than a `LiveTurn`-carried
   parent field, for that reason.
3. **Falsified: "the child's own log getting `TurnEnded { Interrupted }` costs no new code at
   all."** This task's own first draft claimed `repair`'s existing `LogViolation::UnclosedTurn`
   pass would close a crashed child's dangling turn for free, the moment the child is `resume`d.
   False: `events::validate`'s own `UnclosedTurn` check EXCLUDES a log's last turn
   (`Some(*turn) != last_turn`, `crates/events/src/validate.rs`) precisely because an ordinary
   caller cannot tell "still running" from "crashed mid-turn" by structure alone — and a crashed
   blocking child's dangling turn is always its log's last one. `events` cannot be touched here
   (Constraint 13), so the fix is a NEW `server`-local function, `crate::recovery::
   dangling_last_turn`, called only by `SessionStore::resume`'s own unpaired-child pass — the one
   caller that DOES know the ambiguity does not apply, because it only reaches a child THROUGH an
   unpaired `ChildSpawned` in the parent's own log. Reuses the existing `RepairAction::
   TurnInterrupted` shape to describe it (truthfully — the appended event is byte-identical to
   what `repair`'s own Pass 2 produces for a non-last unclosed turn), so no protocol change either.
4. **Confirmed, not re-decided: `ControlInbox`'s three dead-in-production mechanisms stay.** Task
   4's addendum item 7 already ruled Task 5 is not the task that deletes them and named Task 4b as
   the owner, gated on Task 5/6 landing first. This task touches none of `controls.rs`'s deferred
   `VecDeque` / seam-service / `Connected`-redelivery code — Task 4b still owns that deletion.
5. **The parent's own synthesized `ChildSettled { Aborted }` is likewise not reported through
   `Vec<RepairAction>`** — same Constraint 13 reason as item 3 — a named, deliberate gap: the
   append is durably committed either way (it rides the same contiguous `Seq` range every other
   repair in the same `resume` call does), only an already-subscribed watcher could miss an
   immediate push for it, learning it on the next fetch like any other repair that lands while
   unwatched.

Files touched beyond the plan's own list: none. `crates/server/src/controls.rs` untouched (item 4
above). No new deps, `tokio` still 0, no `_` arm added, no `HashMap`/`HashSet` reaching event
order.

---

# Phase B — events and protocol, alone

## Task 6: `events` + `protocol` — `ChildDetached`, `TurnInFlight`, the `TurnSubmitted` reshape, two bumps

**Runs alone. Nothing else may touch `crates/events/src/` or `crates/protocol/src/` while it does**
(Constraint 13).

**Files:** `crates/events/src/journal.rs` (the variant, `name()`, `turn()`, `VARIANTS`),
`crates/events/src/lib.rs` (`SCHEMA_VERSION`), `crates/protocol/src/error.rs`
(`ErrorData::TurnInFlight`, `VARIANTS`, the code mapping), `crates/protocol/src/response.rs`
(`TurnSubmitted` loses `reason`; both docstrings), `crates/protocol/src/lib.rs`
(`PROTOCOL_VERSION`), `crates/server/src/dispatch.rs` + `crates/server/src/recovery.rs` (the two
Phase A stand-ins deleted and replaced with the real types), `crates/tui/src/app.rs` +
`crates/tui/src/screens/session.rs` + `crates/cli/src/render.rs` (the forced arms).

```rust
/// Records that a spawned child was DETACHED — the parent stopped waiting for it and its
/// result will arrive later as a follow-up (concurrent-turns.md §6.2). Appended to the
/// PARENT's log, between `ChildSpawned` and the `task` call's `ToolResult`. Never
/// model-visible.
///
/// It earns its `SCHEMA_VERSION` bump on the recovery side, not the rendering side: with it,
/// `server::recovery` can tell a crashed BLOCKING child (`ChildSpawned`, no `ChildDetached`,
/// no `ChildSettled`) from a crashed BACKGROUND one (`ChildDetached`, no `ChildSettled`) —
/// subagents.md §13 Q10, decidable for the first time.
ChildDetached {
    /// The detached session.
    child: SessionId,
    /// The tool call that spawned it.
    call: ToolCallId,
},
```

```rust
/// A turn is already running where one was asked for (concurrent-turns.md §4.3). Answers
/// `turn/submit` on a busy session, `turn/submit` when `[concurrency] max_turns` are running,
/// and `session/close` on a session with a live turn or live descendants. The exact inverse of
/// `NoActiveTurn`, and deliberately NOT an idempotent success or an implicit steer: the client
/// decides which it meant.
TurnInFlight {
    /// The session that is busy.
    session: SessionId,
},
```

**`Response::TurnSubmitted` drops `reason`**, reshaped not added — `Response::VARIANTS` stays 21.
Its docstring's own claim (*"a client that wants the detail reads it back off the stream/log rather
than this response carrying a second copy"*) becomes true for the first time; `Response::Interrupted`'s
*"`turn/submit`'s own response reports the aborted reason"* is struck.

**Two bumps, one commit**: `events::SCHEMA_VERSION` **+1**, `protocol::PROTOCOL_VERSION` **+1**.
`DB_SCHEMA_VERSION` **+0**.

**The forced arms are the honest scope and are predicted here rather than discovered.**
`crates/tui/` matches `Response` and `ErrorData` exhaustively with no `_` arm (the mechanism that
falsified diffs.md's zero-line prediction by 23), so `ErrorData::TurnInFlight` forces at least one
arm and `TurnSubmitted`'s dropped field forces at least one destructuring site.
`crates/cli/src/render.rs`'s `Response` match still carries a `_` arm, so its cost is the
`ErrorData` arm and any `reason` read. **Predicted: `crates/tui/` ≥2 lines, `crates/cli/` ≥1** —
and Task 13 records the true numbers against these.

**Tests first:** the two census constants move by exactly one each and `SurfaceEvent::VARIANTS` is
asserted **by value at 5** (Constraint 6 — the one permitted literal); `ChildDetached` round-trips
through serde and through `SessionStore::append`/`load`; `project()` ignores it; `TurnInFlight`
maps to its code and renders; a `Response::TurnSubmitted` with no `reason` round-trips; and the two
Phase A stand-ins are gone (a `grep`-shaped assertion, because a stand-in that survives is a lie in
the tree).

**Gate:** `cargo nextest run -p hephaestus-events`;
`cargo nextest run -p hephaestus-protocol`; `cargo nextest run -p hephaestus-server`;
`cargo nextest run -p hephaestus-tui`; `cargo nextest run -p hephaestus-cli`;
`cargo clippy -p hephaestus-events -- -D warnings`;
`cargo clippy -p hephaestus-protocol -- -D warnings`.

**Done:** the delta column of concurrent-turns.md §8.1 is checkable against this commit alone.

---

## Task 7: the `ts-rs` regeneration, the total records, the census

**Runs after Task 6 and alone with respect to `web/src/wire/generated/`** (Constraint 13).

**Files:** `web/src/wire/generated/` (regenerated, committed), `web/src/wire/census.ts`,
`web/src/projection/chat.ts` (`JOURNAL_TABLE` gains `child_detached`),
`web/src/runtime/reducer.ts` (the `ErrorData` total record gains `turn_in_flight`),
`web/src/runtime/methods.ts` (**unchanged** — no method moves bucket; assert it).

`child_detached` enters `JOURNAL_TABLE` as **`"shown"`** (Task 11 gives it a card state;
`"hidden"` here would be a second edit to the same key). `turn_in_flight` gets its render string.
`TurnSubmitted`'s dropped `reason` is removed wherever the client reads it — which, per
web-client.md §4.3's slot discipline, should be nowhere but the reply handler.

**Tests first:** the `ts-rs` drift test in `crates/protocol/tests/` is green against the committed
tree; the runtime census in `web/src/wire/census.test.ts` counts the new keys; the total records'
missing-key and extra-key are both `tsc` errors (asserted through the existing eslint fixtures);
`methods.ts`'s partition is byte-identical.

**Gate:** `npm --prefix web run check && npm --prefix web test`;
`cargo nextest run -p hephaestus-protocol`;
`python3 scripts/check_boundaries.py`.

**Done:** `git diff --stat` on `web/` shows `wire/generated/`, `wire/census.ts`,
`projection/chat.ts` and `runtime/reducer.ts` only.

---

# Phase C — background children

## Task 8: `background: true` — `Delegate::detach`, the detach receipt, the return path

**Files:** `crates/core/src/delegate.rs` (the `detach` method; `DelegateRequest::background`;
`DelegateRefusal::ConcurrencyExceeded`; `NoDelegate`'s refusal),
`crates/core/src/dispatch.rs` (`run_delegated`'s one new branch), `crates/core/src/turn.rs` (the
`task` tool's schema and `prompt_snippet`), `crates/server/src/delegate.rs`
(`TurnDelegate::detach`), `crates/server/src/dispatch.rs` (`StoreOp::StartChildTurn`, the
`TurnFinished` handler's parent-injection branch), `crates/server/src/recovery.rs` (extending
Task 5's rule to `ChildDetached`), `crates/server/tests/subagents_e2e.rs`.

**Constraint 16 is the test of this task:** `TurnDelegate::detach` asks dispatch to start a turn
through the **same** `dispatch_submit_turn` path Task 3 built. If a second spawn path appears, the
pipeline is wrong and the task stops and reports.

**`detach` sits on `begin`'s side of the trait's split, not `run`'s.** It returns
`Result<(), DelegateRefusal>` because it governs a *precondition* — can this turn start at all —
exactly as `begin` does; `run` stays total because it governs an *outcome*. Do not copy the
"TOTAL, like `run`" phrasing an earlier draft of concurrent-turns.md §6.2 carried over that
signature: it was self-contradictory and is corrected in the spec.

**`DelegateRequest` gains `background: bool` and `DelegateRefusal` gains `ConcurrencyExceeded`**
(concurrent-turns.md §6.5), so `begin` — which already enforces `max_depth` and
`max_children_per_turn` — can also enforce Task 9's `max_concurrent_children` instead of `detach`
re-deriving a bound. Both are `core` types with no wire representation: **no census constant
moves**, and the completion note says so explicitly rather than letting a reader check.

**The `crates/server/src/delegate.rs` rebuild is NOT this task's** — Task 3 already moved
`TurnDelegate` onto the channel, because blocking children ship today and the tree must compile
after Task 3. This task adds `detach` to a delegate that already lives on a turn thread.

`run_delegated` gains one branch between steps 2 and 3 of its existing five-step sequence
(concurrent-turns.md §6.2): `detach`, then `sink.append(ChildDetached { child, call })`, then
`record_result` with the §6.2 receipt as `ToolOutcome::Ok`. Everything else is untouched — the
refusal path still appends no `ChildSpawned`, and Global Constraint 11 still gives the call exactly
one `ToolResult` at its declared slot.

**The return path is all on the dispatch thread** (§6.3), which is why it has no race: on
`TurnFinished` for a session with a `parent`, dispatch appends `ChildSettled` to the **parent's**
log — the one place this plan departs from subagents.md §8.3's "the parent's log is `core`'s to
write", because no `core` frame is on the parent's stack — and then reads one map to choose:
parent has a live turn ⇒ enqueue on its follow-up queue through the existing steer machinery;
parent is idle ⇒ start a turn, `TurnTrigger::UserInput`, message `origin: Synthetic`, **empty
skills list, no injections**.

**The wake-up turn is EXEMPT from `max_turns`, and dropping it is never an option**
(concurrent-turns.md §6.3). There is no client to refuse: `ChildSettled` is already in the parent's
log, so an undelivered refusal is a silent loss of exactly the work this pipeline exists to
produce. The same handler is releasing the settling child's own registry slot one step earlier, so
the exemption is usually net-zero; a simultaneous fan-out can push the registry to `max_turns + k`
for as long as `k` wake-ups overlap, and that bound-violated-by-a-bounded-amount is the ruling.
A test asserts it: `max_turns` filled by human turns, one detached child settling, and the
parent's wake-up turn **runs** rather than being dropped or erroring.

**Record which `UserOrigin` the follow-up path actually forced.** §6.3 rules `Synthetic` and
predicts no new arm either way; if the path forces `FollowUp`, that variant's doc (*"a follow-up
the human sent"*) is amended here, together with hooks.md's recorded gap (c), which is the same
sentence telling the same untruth about the same path. **No new arm in either case.**

**Tests first:** a scripted parent issues `task` with `background: true`, gets its receipt in the
same step, ends its turn, and is later re-woken by a new turn carrying the child's framed text;
the same flow with the parent still running ⇒ the result lands in the **same** turn via the
follow-up queue; `ChildSpawned` → `ChildDetached` → `ToolResult` → (later) `ChildSettled` is the
parent's event order; `background: false` produces the byte-identical event sequence it produced
before this task (the blocking path is not a casualty); `NoDelegate::detach` refuses honestly; and
a detached child interrupted directly aborts alone, its parent getting `ChildSettled { Aborted }`
plus a follow-up saying so.

**Gate:** `cargo nextest run -p hephaestus-core`; `cargo nextest run -p hephaestus-server`;
`cargo clippy -p hephaestus-core --all-targets -- -D warnings`;
`cargo clippy -p hephaestus-server --all-targets -- -D warnings`.

**Done:** `crates/core/`'s diff is the one `Delegate` method, the one `run_delegated` branch and
the schema — Constraint 15 asserted by the diff.

---

## Task 9: limits, `NoAsk` under detachment, and the adversarial end-to-end

**Files:** `crates/core/src/config.rs` (`max_concurrent_children`; `[concurrency] max_turns`),
`crates/cli/src/main.rs` (the config literal — the struct-literal exhaustiveness tax that cost
compaction one line and subagents nine, predicted again here at **≤10 lines**),
`crates/server/src/delegate.rs` (the concurrency check), `crates/server/tests/subagents_e2e.rs`,
`crates/server/tests/concurrency_e2e.rs`.

Both constants carry `PROVENANCE:` comments verbatim from concurrent-turns.md §4.3 and §6.5
(Constraint 8) — including `PROVENANCE: NONE — an invented bound, flagged as such` for
`max_concurrent_children`, which **is** provenance.

**`NoAsk` is re-asserted rather than re-decided** (§6.6): a test proves a *detached* child's `Ask`
still folds to `Deny` carrying the summary verbatim, with a `DenyingApprover` behind it, and that
no `Notification::ApprovalRequest` is ever emitted for a session the user has not opened. The
argument that this case is *stronger* than subagents.md §5.2's belongs in the test's own comment.

**Adversarial coverage**, because a concurrency change's failure modes are not reachable from the
happy path: three children detached from one parent concurrently, all three settling; the fourth
refused by `max_concurrent_children` as a `ToolFailure` naming the bound; a child detached from a
parent whose turn ends between detach and settle; a child whose parent is interrupted mid-flight;
`max_turns` reached by a mix of human turns and detached children; and a detached child at
`max_depth` finding no `task` tool in its catalog (enforcement by absence, unchanged).

**Gate:** `cargo nextest run -p hephaestus-server`; `cargo nextest run -p hephaestus-core`;
`cargo nextest run -p hephaestus-cli`;
`cargo clippy -p hephaestus-server --all-targets -- -D warnings`.

**Done:** the `cli` forced-line count is reported against the ≤10 prediction.

---

# Phase D — the web client

## Task 10: `web/` runtime — per-session turn state, the sixth sidebar status

**Files:** `web/src/runtime/reducer.ts` (`AppState.turn`; the `SessionStatus` union and its doc
block; the status resolver), `web/src/runtime/store.ts`, `web/src/runtime/effects.ts`,
`web/src/runtime/slot.ts` (**unchanged** — assert it).

**Find these by symbol, never by line number.** An earlier draft cited `reducer.ts:193` and
`reducer.ts:1456`; both are already stale on this branch, and `web/src/runtime/reducer.ts` is a
file other work touches. Cite `SessionStatus`, `AppState.turn` and the resolver by name.

`AppState.turn: TurnState` is one global flag whose docstring collapses two facts that could not
previously disagree: the transport slot, and whether a turn is running. Split them. The **slot
stays a single global** (web-client.md §4.3 is about request ids and is untouched — and because
`turn/submit` now answers at acceptance, the slot is held for a round trip instead of for a turn,
which is why the client change is small). Running-turn state becomes a per-session map fed by
`TurnStarted`/`TurnEnded`.

`SessionStatus` gains **`monitoring`**, restoring t3code's sixth state with its original meaning.
Its doc block's *"`monitoring` is deliberately left out: nothing in this harness backgrounds a
session"* is the sentence this pipeline falsifies, and it is rewritten with the citation rather
than deleted. Web-only TypeScript union: **zero protocol, zero census**.

The five-state resolution order is t3code's and stays verbatim (*"the ordering is the design"*);
`monitoring` slots below `working` and above `ready`.

**Tests first:** two sessions running at once both read `running`, and switching the active session
does not clear the other's state; a sidebar row for a non-active session with a live turn resolves
to `working`; a session whose only activity is a detached child resolves to `monitoring`; and the slot's two
cases are tested **separately, because they now differ** — two submits on the **same** session
(the second is refused `TurnInFlight` and queued visibly per web-client.md §8.2) versus two submits
on **different** sessions (the slot releases after a round trip, nothing is queued, and both turns
run concurrently). Asserting the second and calling it the first is the easy mistake here.

**Gate:** `npm --prefix web run check && npm --prefix web test`;
`python3 scripts/check_boundaries.py`.

**Done:** `runtime/slot.ts` and `runtime/methods.ts` are byte-identical.

---

## Task 11: `web/` UI — the roster, the background-child card, the Playwright spec

**Files:** `web/src/ui/Sidebar.tsx`, `web/src/ui/ToolCard.tsx`, `web/src/ui/App.tsx`,
`web/src/ui/StatusBar.tsx`, `web/src/projection/chat.ts` (the `child_detached` row),
`web/src/ui/DiffPanel.tsx` (the §5.2 overlap label), a new
`web/tests/e2e/concurrency.spec.ts`, `web/tests/e2e/subagent.spec.ts`,
`crates/gateway/examples/scripted_daemon.rs` (a two-session scripted fixture).

- **The roster is the sidebar** (concurrent-turns.md §9.1 item 4), built to t3code's shape: stable
  order, fixed-height rows, static status dots, every in-flight state collapsed to one label. **Not
  a second panel** — a separate roster would be a second list of the same rows, which is the thing
  subagents.md §10.1 declined for a different reason.
- **The `task` card gains a background state**: `ChildDetached` moves the row to "running in
  background — watch", the existing watch control is unchanged, and `ChildSettled` settles it. The
  injected follow-up then appears in the parent's transcript as an ordinary user message, which is
  what it is.
- **The diff overlap label** (§5.2): a diff whose turn's `[TurnStarted, TurnEnded]` interval
  overlaps another session's is labelled as possibly including another turn's changes. Derived
  client-side from data already held; **zero protocol**.

**Playwright, against a real scripted daemon:** two sessions submitted from one tab both run, both
sidebars light, both transcripts fill, and the second submit is not refused; a background child
shows the card's background state, the watch control switches the transcript to the child, and the
result later appears in the parent; an approval raised in session A does not hijack session B.
`screenshots.spec.ts` gains the two new states. The scripted daemon's per-session
`QueueIngredients` keying **already landed in Task 3b** — this task consumes it and adds the
two-session `--plan` fixture on top of it, rather than inventing the keying a second time.

**Gate:** `npm --prefix web run check && npm --prefix web test`;
`npm --prefix web run e2e`;
`cargo test -p hephaestus-gateway --example scripted_daemon`
(CLAUDE.md: an example's own `#[cfg(test)]` module is not run by `-p` alone).

**Done:** `web/src/runtime/` is untouched by this task (Task 10 owns it), asserted by the diff.

---

# Phase E — the TUI

## Task 12: TUI — the forced arms, per-session running state, parity

**Files:** `crates/tui/src/app.rs`, `crates/tui/src/screens/session.rs`,
`crates/tui/src/client.rs`, `crates/tui/tests/end_to_end.rs`,
`crates/tui/tests/web_parity.rs`, `web/src/notported/tables.ts` (**assert unchanged**).

The session overlay shows per-session running state — the same information the web sidebar now
shows, in the surface the TUI already has. Esc still sends `turn/interrupt { session }` for the
focused session, which now cascades (§6.4) rather than aborting the only turn there is.

**This task is predicted NON-ZERO and the mechanism was named in advance** (Constraint 18,
concurrent-turns.md §9.2): Task 6 already forced the `ErrorData::TurnInFlight` arm and the
`TurnSubmitted` destructuring site, because `Response` and `ErrorData` are matched exhaustively
here with no `_` arm — the exact mechanism that falsified diffs.md's zero prediction by 23 lines
and that mcp.md and hooks.md each rode to a correct zero by adding no variant. **This plan adds
one to each enum on purpose, so a zero here would mean the accounting is wrong.**

**No TUI affordance is added**, so `web/src/notported/`'s `PORTED`/`NOT_PORTED` partition and
`crates/tui/tests/web_parity.rs` do not move — asserted, not assumed. The web-only roster and
background-child card are the reverse direction, which those tables do not model; they are recorded
in web-client.md §9's prose by Task 13.

**Tests first:** the layer-2 end-to-end suite runs two sessions concurrently against a real
`server` and both transcripts fill; `TurnInFlight` renders as a notice and does not tear anything
down (web-client.md §4.3's R7 instinct, TUI side); the overlay marks a session with a live turn;
`web_parity.rs` is green with no table edit.

**Gate:** `cargo nextest run -p hephaestus-tui`;
`cargo clippy -p hephaestus-tui --all-targets -- -D warnings`.

**Done:** the forced-line count is reported against Task 6's `≥2` prediction. **Also un-ignore
the `crates/tui/tests/end_to_end.rs` casualties Task 4's own review fix pass (review-t4.md H4,
this plan's Task 4 addendum) named and `#[ignore]`d rather than fixed** — **corrected by the
routing-debug fix pass (Task 4 addendum item 9): two of the original five were run (not guessed)
and PASS on this tree, un-ignored there already** —
`esc_interrupts_a_running_turn_which_ends_aborted` and `enter_mid_turn_steers_the_running_turn_
and_the_drain_reconciles_the_echo`. Task 12 owns the remaining THREE, still `#[ignore]`d for
`app.rs:1476`'s reason (`approval_request_renders_and_allow_once_runs_the_tool_end_to_end`,
`denying_the_approval_resolves_the_call_as_a_synthetic_denial`,
`turn_events_render_live_mid_turn_before_the_turn_submitted_response`), plus whichever of the
remaining real-server tests in that file (`entry_lands_in_a_session_and_say_renders_chat_items`,
`continue_resumes_the_latest_open_session_and_replay_rebuilds_the_chat`,
`sessions_overlay_lists_humane_rows_and_esc_closes`) a fresh `cargo nextest run -p hephaestus-tui`
confirms are ALSO broken by the acceptance-time `TurnSubmitted` ordering — Task 4's own fix pass
could not run that command (CODE-ONLY) and named this uncertainty rather than guess at a full
list of nine.

---

# Phase F — closure

## Task 13: documentation closure, the twelve amendments, the experiment record

**Files:** `docs/design/gui.md` (§3.6, §9 Q4), `docs/design/subagents.md` (§2.3, §2.4, §6.2, §7.2,
§13 Q5, §13 Q10), `docs/design/server-crate.md` (§6.4.4, §6.4.5), `docs/design/web-client.md`
(§6.2, §9), `docs/design/hooks.md` (recorded gap (c), if Task 8 touched it), `CLAUDE.md` (the
"Server and client" paragraph and the deferred-capabilities list — **not** the IO list, which Task
4 already owned), `docs/experiments/README.md`, `docs/design/concurrent-turns.md` and this plan
(the closure record).

Apply concurrent-turns.md §12's Amendments 1–12 **as written there**, except Amendment 6, which
Task 4 already applied (Constraint 5). Amendment 3's narrowing of server-crate.md §6.4.4 is the
one that most needs care: the row is **narrowed, not reversed**, and its "one ruling applied twice"
note about subagents.md §2.1 is narrowed with it — *lifting this one lifted that one, exactly as
predicted*, which is the sentence that closes both forward references at once.

**The measurement, recorded rather than asserted:**

1. Every census constant read on the commit **before** Task 1 and on the commit **after** Task 12,
   compared as a delta and reported against §8.1's table — **never against a literal from this
   plan** (Constraint 14).
2. `cargo tree -p hephaestus-server -e normal | grep -c tokio` and the same for every workspace
   member: `0`, quoted with the line count the way mcp's 73 and hooks' 34 were.
3. `Cargo.lock`'s package count before and after: predicted **unchanged**.
4. The throughput ratio: two scripted turns of equal length, five runs, median and spread, against
   the 1.7× target and the 1.5× falsifier.
5. Per-session replay identity: each session's `log/events` under concurrency byte-identical to its
   serial baseline.
6. The forced-line counts for `crates/tui/`, `crates/cli/`, `crates/gateway/src/` against the
   predictions in Tasks 5, 6, 9 and 12, with every miss written up as a falsified sub-prediction
   rather than rounded.

**Gate:** `python3 scripts/check_boundaries.py`; no cargo command (this task edits no Rust).

**Done:** subagents.md §2.4 no longer contains an unresolved forward reference, gui.md §9 Q4 reads
**RESOLVED**, and the experiments README's Subagents row's half-2 split points at the Concurrent
turns row.

**Landed 2026-09-21 (DOCS-ONLY — no cargo/npm command run by this task, no code edited).** All
three Done clauses hold. Amendments 1-5 and 7-12 applied at the sections they name; Amendment 6
was applied early by Task 4 per Constraint 5, with **two thirds of its predicted text not landing**
and both divergences recorded at CLAUDE.md's entry 3 and in concurrent-turns.md §12's own heading
note. **Amendment 11 cites the wrong file** — Ruling A8 lives in
[protocol-amendments-gui.md](../design/protocol-amendments-gui.md) §1.8, not in server-crate.md;
the narrowing is applied where server-crate.md carries the predicate (§6.4.3's shutdown table) and
the edit at A8's own site is **owed**, in a file this task's own list does not name. Four
task-level items deferred to this task were also applied rather than left: Task 2's correction of
concurrent-turns.md **§3.2 row 6** (the reused-`Sender` liveness defect, flagged by a CODE-ONLY task
"for the plan/spec owner to reconcile in the spec itself"), Task 12's pointer at **web-client.md
§13 Q4**, Task 11's web-side additions in **web-client.md §9**, and Task 8's **§6.3** ordering
correction, whose second half — the `UserOrigin::FollowUp` docstring — **could not be applied here
at all, because it is a code change**, and is recorded as owed in three places (§6.3, hooks.md's
Gap 2, and the experiments row).

Measurement (1)-(6) are recorded in **concurrent-turns.md §0.2** and in the experiments README's
**Concurrent turns** row, not duplicated here. Two of the six carry a qualification rather than a
clean number: **(4) the throughput ratio was measured on Task 3b's `TimedProvider` fixture, not on
the `scripted_daemon` instrument §0.1 registered** — the method is unchanged, the instrument is
not, and the registered run is still owed; and **(6) the forced-line counts held on their floors
and missed one mechanism** (`crates/tui/src/trace_stats.rs`'s exhaustive `JournalEvent` match,
which permission-modes had recorded as its own falsified sub-prediction one item earlier and this
plan did not carry forward).

---

## The closure record — every task, with its hash

Each row is the commit that landed that task. Where a task's own text was corrected against the
code, the correction lives in that task's own section above or in its commit message; this table
is the index, not a second account.

| Task | Commit | Landed | Note |
|---|---|---|---|
| 1 — the `Send` audit | `c1f302e` | ✅ | `Server.ingredients`/`clock` → `Arc`. Predicted ~14 external construction-site edits, **measured 0 files outside `crates/server/src`** — falsified downward. Three shared-service audits written as doc comments with real findings: `mcp::Pool::call`'s TOCTOU gap **filed, not fixed**; `PinStore::pin` confirmed safe; `DetachedReaper::reap_with_deadline` holding its guard across a blocking `wait()` filed as the exception §3.2's locking story carries. `core::Agent` is deliberately `!Send`, exactly as §2.3 anticipated |
| 2 — the append server | `b14a74a` | ✅ | `StoreOp`/`StoreReply`/`TurnSink`/`ChannelBlobs` land as real, tested types on `Inbound::Store`. The turn-share dance ends for **five of six** restore sites — Amendment 6's own correction, made in the commit rather than smoothed over. Overran Constraint 19 (~600-650 non-test lines) and said so. Post-commit: the reused-`Sender` hang and its fix (spec §3.2 row 6, reconciled by Task 13) |
| 3 + 3c — turn-runner threads | `0a49129` | ✅ | Threads spawn and own the whole `Agent`; the turn registry lands; `turn/submit` answers at acceptance behind Constraint 20's two stand-ins. **3c flipped the selector and the coordinator reverted it the same day** after a gate run put ≥12 tests FAILED and 4 hung for nine hours. B2-B5 kept, B1 deferred to Task 4. `.config/nextest.toml` added |
| 3b — the concurrency fixture | `6c30acb` | ✅ | The two-session suite and **the first throughput number** (1.107 ratio, 1.807× against serial-two). A real incident inside it, fixed rather than smoothed: a wrong assertion unwound past `gate.release()` and hung `std::thread::scope` — `ReleaseOnDrop` and a `catch_unwind` cleanup are the repair |
| 4 — the control router | `e672d93` | ✅ | `RoutedControl`/`RoutedInbox`/`ThreadedControls`/`ThreadedApprover`; `MintApproval`/`ResolveApproval`/`SteerAcked`; five `TurnInFlight` refusals; the selector re-flipped for good. **CLAUDE.md's IO list shrinks for the first time in this repo's history.** Includes the review fix pass (H1's disconnect-while-pending hole, `fail_pending_approvals_no_listener`) and the routing-debug pass that found `Listener::run` had never opted in at all |
| 5 — lifecycle | `1ce4d00` | ✅ | The interrupt cascade (innermost first, `BTreeMap` order), the lineage refusal Task 4 left open, idle shutdown asking the registry by name, and the unpaired-child recovery rule — **with one falsified prediction recorded**: the child's dangling last turn does NOT repair for free, because `events::validate` excludes a log's last turn on purpose |
| 6 — events + protocol | `4999778` | ✅ | `ChildDetached`, `ErrorData::TurnInFlight`, the `TurnSubmitted` reshape, two bumps. Both Phase A stand-ins `grep`-asserted gone. ≈290 non-test production lines, **under** Constraint 19. Absolutes re-derived off the tree (8→9, 20→21, 37→38, 17→18, 22 and 23 unmoved); three version-pin tests amended plus a fourth a fix-up pass caught; `crates/cli`'s e2e suite re-sequenced for acceptance-time responses |
| 7 — the `ts-rs` regeneration | `6a37f6e` | ✅ | `JOURNAL_TABLE` shown 15 → 16; `turn_submitted`'s `reason` cost **seven test-fixture sites and zero reducer logic** — `rpc_reply` already freed the slot on any reply, so this task's own packet's prediction that `reducer.ts` needed a production change was wrong and is recorded as such. 1132 web tests |
| 8 — `background: true` | `79cd3ec` | ✅ | `Delegate::detach`, `StoreOp::StartChildTurn`, the atomic detach receipt batch, and the §6.3 return path. **Four post-hoc debug passes**, of which two found real defects: the `ChildDetached`/`ToolResult` ordering window (closed with one `append_batch`) and the lost path-(a) settlement (`pending_child_follow_ups`, booked and cleared on `SteerAcked`). Deviation recorded: `UserOrigin::FollowUp`, not §6.3's original `Synthetic` |
| 9 — limits and `NoAsk` | `7f9ee2e` | ✅ | `SUBAGENT_MAX_CONCURRENT_CHILDREN`, `ConcurrencyConfig.max_turns` wired through `cli` in **7 lines against a ≤10 prediction**, and the adversarial end-to-end suite. **Two real defects found by it**: a detached child's missing `NoAsk` (`wrap_session_policy`), and `parent.is_some()` mistaken for detachment (`Server::detached_children`). A third fixed quietly: a `StartChildTurn` refusal that settles `Failed` naming the bound instead of being thrown away |
| 10 — `web/` runtime | `4c6ae33` | ✅ | `AppState.turnBySession`, the sixth sidebar status `monitoring`, and the deliberate decision **not** to clear a session's state on switch. Recorded gap: `SessionSummary` carries no running-turn field, so an unsubscribed row still gets no badge |
| 11 — `web/` UI | `b28e523` | ✅ | The roster **is the sidebar**; the `task` card's `background` state; `concurrent-turns.spec.ts` **WRITTEN, NOT RUN**. Two things named rather than shipped: §5.2's diff-overlap label (no data source for the interval) and `AppState.approvals` not being session-keyed |
| 12 — TUI | `6521282` | ✅ | `TurnState` re-anchored off `TurnStarted`/`TurnEnded`; `TurnInFlight` no longer tears down a running turn; the per-active-session ledger marker; the three `#[ignore]`d e2e tests un-ignored. **A "traced, not run" claim in its own note was wrong and a real run caught it** — the tests also pinned `Client::in_flight` staying occupied for the approval's whole wait, which acceptance-time responses deliberately removed |
| merge fix — permission-modes × concurrent-turns | `11b3cd1` | ✅ | `dispatch_set_mode` never learned about the live turn registry, so a mid-turn `session/setMode` against a real threaded daemon applied immediately instead of pending; and `permission_modes_e2e.rs`'s four `serve()` tests still read `TurnSubmitted` **after** their mid-turn round trip. **Two plans' assumptions, each correct alone, neither re-checked against the other** |
| 13 — documentation closure | *this commit* | ✅ | DOCS-ONLY. The twelve amendments, §0.2's result block, the experiment record, and this table |
| **4c — the three unwired seams + `session/resume` mid-turn** | *post-closure* | ✅ | 2026-09-21, after the first full Playwright run. Tool hooks, MCP and compaction hooks reach a threaded turn at last — **unwired on every real daemon from Task 3c's selector flip to this date**, since the threaded path is the only one a daemon takes. Two of the three recorded reasons were **false of the tree** and are corrected in that section. `session/resume` stops refusing a live turn (§4.2.1 amended): resume is a read plus a ladder, and only the ladder was unsafe. Six Playwright tests un-`fixme`d, bodies unchanged |
| **4b — delete §4.4's dead mechanisms** | — | ❌ **NOT DONE** | Named by Task 4's addendum item 7, gated on Tasks 5/6 (both landed). Owns the deferred `VecDeque`, `classify_mid_turn`'s seam service, the `Inbound::Connected` redelivery dance, L1's ack-but-not-applied approval repair, M3's coverage-illusion sentence, and `subagents_controls_e2e.rs`'s missing disconnect twin |

**Follow-ups this plan is closing WITH, named so a reader can tell a deferral from an oversight.**
None is a blocker for the pipeline; each is a debt with an owner or a trigger.

1. **Task 4b**, above. The only one that is already planned rather than merely named.
2. **`npm --prefix web run e2e` has not run against `web/tests/e2e/concurrent-turns.spec.ts`.**
   Written by Task 11, two tests plus a `test.fixme` that Tasks 8/9 have since made enable-able.
   **Recorded as pending, never as passing.**
3. **`AppState.approvals` is not session-scoped** (`web/src/ui/App.tsx`). Pre-existing; N turns make
   it reachable. The spec's second test asserts the requirement; whether the client meets it is
   unverified.
4. **A detached child's permission mode is its own session's folded mode**, not the parent turn's
   captured mode a blocking child inherits. Carrying it means widening `StoreOp::StartChildTurn`'s
   payload. `NoAsk` is mode-independent, so §6.6's claim holds regardless.
5. **`UserOrigin::FollowUp`'s docstring was never amended in `crates/events/src/surface.rs`.**
   Specified in concurrent-turns.md §6.3, relied on by hooks.md's Gap 2. Constraint 13 made Task 6
   the only task licensed to open that tree and it did not make the edit; a DOCS-ONLY closure
   cannot land it. **One line, owed.** **Landed 2026-09-21: the docstring now carries the §6.3
   amendment as a dated addition, in a CODE-ONLY follow-up.**
6. **Cross-session running state in the TUI** — web-client.md §13 Q4 stays open for both clients.
   The cheaper of its two options (a status field on `SessionSummary`) is now a *smaller* change
   than when it was written, because the server has a registry that answers exactly that question.
7. **concurrent-turns.md §5.2's diff-overlap label** is specced and not built, investigated and
   declined rather than skipped quietly.
8. **The narrowing of Ruling A8 at its own site** (protocol-amendments-gui.md §1.8), which
   Amendment 11 mis-filed under server-crate.md.
9. **§11 Q10 (provider rate limits under N turns) and Q11 (refuse vs defer) stay OPEN**, and **Q7
   keeps its honesty: `max_turns = 8` is still an analogy, not a measurement.** The only throughput
   figure this pipeline has is at N = 2; the N = 2, 4, 8 sweep Q7 names was not run.
10. **The registered throughput instrument** (`crates/gateway/examples/scripted_daemon.rs`) has not
    been run; §0.2's number comes from Task 3b's in-process fixture.

*Not this plan's debt, recorded only so it is not mistaken for one:* the Linux-container sandbox
run (sandbox-linux-plan.md Task 5) is still blocked on a Docker daemon and belongs to an unrelated
stream.

---

## After Task 13

The coordinator's single workspace gate for the batch — `cargo nextest run --workspace`, plus the
one-off `cargo clippy --all-targets -- -D warnings`, `python3 scripts/check_boundaries.py`,
`npm --prefix web run check`, `npm --prefix web run e2e`,
`cargo test -p hephaestus-gateway --example scripted_daemon` — run **outside** any task
(Constraint 12).

**Run, with results (2026-09-21).**

| Gate | Result |
|---|---|
| `cargo nextest run --workspace` | **2977 tests**, green **except seven `crates/gateway/tests/scripted_daemon.rs` tests that time out under `--workspace` load and pass when run alone.** Diagnosed, not waved away: macOS Gatekeeper's first-launch verification of the freshly built example binary costs roughly **160 s per spawn** under that load. **A `--workspace` timeout on that file is a scheduling artifact and must be re-run in isolation before it is believed** |
| `cargo clippy --all-targets -- -D warnings` | clean, no `#[allow]` added anywhere in this plan's diff |
| `python3 scripts/check_boundaries.py` | green; **no row moved in either direction**, as §1.1 required |
| `npm --prefix web run check` | **1148 tests**, `tsc --noEmit` and `eslint` clean |
| `cargo test -p hephaestus-gateway --example scripted_daemon` | green (the example's own `#[cfg(test)]` module, which `--workspace` never runs) |
| `npm --prefix web run e2e` | **PENDING at the time this record was written — recorded as pending, not claimed.** `web/tests/e2e/concurrent-turns.spec.ts` has never been executed |
| `cargo tree -e normal`, every workspace member | **0** occurrences of `tokio`; `Cargo.lock` **166** packages, unchanged |

---

## Amendments this plan requires

**Amendment 1 — concurrent-turns.md §12's twelve amendments are this plan's Task 13**, except
Amendment 6 (Task 4). Listed here so a reader of the plan alone sees the documentation debt.

**Amendment 2 — subagents.md §8.3's "the parent's log is `core`'s to write".** Task 8 departs from
it for exactly one event: `ChildSettled` for a *detached* child is appended by `server`, because no
`core` frame is on the parent's stack when it settles. The rule is **narrowed to the blocking
path**, where it still holds verbatim, rather than deleted — and `Delegate` still never touches the
parent's log, which is the property the rule existed to protect.

**Amendment 3 — hooks.md §10's specced-and-not-wired gap (a).** *"A child session's `Agent` never
gets the parent's `ToolHooks`"* — `crates/server/src/delegate.rs` constructs the child's hooks with
no config. Its own trigger reads *"the next subagents pass"*, and Task 8 **is** the next subagents
pass. Fix it there or record, in Task 8's completion note, why it was deliberately left: a detached
child running with inert `PostCompact` and no `PreToolUse` is a *larger* silent difference than a
blocking one, because nobody is watching it.

**Amendment 4 — `Response::TurnSubmitted`'s reshape reaches `crates/gateway/examples/scripted_daemon.rs`.**
compaction predicted zero lines for `crates/gateway/` and paid one (a struct-literal field in a
test fixture); the same mechanism applies here to any `TurnSubmitted` literal. Predicted and
counted rather than discovered.

**Amendment 5 — `server-crate.md` §6.4.3's three-thread diagram.** It says "the dispatch thread"
owns `Server`; it still does, but the diagram now needs a fourth box. Redrawn in Task 13 against
concurrent-turns.md §2.2's, not invented twice.

**Amendment 6 — Task 2's own text corrected against the code, two findings, 2026-09-19 (the
Task 2 implementing agent, following up on Task 1's own "the plan's Task 2 restore-site count and
its dispatch_submit_turn claim both need a second look before that task starts" note).**

1. **Six restore sites, not five.** Task 2's table ("There are FIVE restore sites, not four")
   missed `dispatch_compact`: its own doc comment ("The off-turn take/share/restore dance
   (`finish_create_session`'s own precedent...)") already named it as running the identical
   `Option`-take/`Rc<RefCell<_>>`-share/restore dance for `Server::store`/`subs`/`connections`,
   the same as the other four. `StoreSink`'s own doc, before this task, listed it too: *"wrapped
   and unwrapped by `dispatch_submit_turn`/`finish_create_session`/`dispatch_compact` with the
   same `unwrap_turn_share` dance the other three fields already use."* `dispatch_compact`
   belongs in the plain-`&mut` bucket, alongside `finish_create_session` and the three hook
   dispatches — measured by counting `unwrap_turn_share`'s own callers before this task landed:
   six (`finish_create_session`, `dispatch_session_start_hook`, `dispatch_session_end_hook`,
   `dispatch_user_prompt_submit_hook`, `dispatch_compact`, `dispatch_submit_turn`), not five.

2. **`dispatch_submit_turn`'s share dance does NOT go away in this task.** Task 2's own prose —
   *"That dance exists because `StoreSink` held a static `&mut` for a turn's whole duration...
   so the fields go back to being plain fields and the dance goes away"* — read as applying to
   `dispatch_submit_turn` too, per its own table row ("the share dance goes away entirely...
   this is the one the deletion is for"). That is premature: `TurnDelegate`
   (`crates/server/src/delegate.rs`) is not rebuilt until Task 3 and still needs the SAME
   `Rc<RefCell<_>>` shares `StoreSink`/`dispatch_submit_turn` share with it today (`TurnDelegate::
   new`'s own four share parameters), and wiring `TurnSink`'s channel round trip into a still-
   single-threaded `dispatch_submit_turn` — sending `Inbound::Store` on a channel only the SAME
   thread would ever drain — would deadlock the moment anything tried it. **What this task
   actually lands**: the dance is removed for the five simple, non-delegate-touching functions
   named in finding 1 (`StoreSink::from_mut`, a plain-`&mut` constructor, alongside the unchanged
   `StoreSink::new`); `dispatch_submit_turn` keeps `StoreSink::new`'s `Rc<RefCell<_>>` shares,
   `unwrap_turn_share`, and its own `TurnDelegate` construction **byte-for-byte** (diffed against
   the pre-Task-2 tree: identical). `StoreOp`/`TurnSink`/`ChannelBlobs` land as real, tested types
   (`Server::handle_store_op` answers `Inbound::Store` for real) with no production caller yet —
   Task 3's turn-runner thread is the first one, and it is also what finally lets
   `dispatch_submit_turn`'s own dance go away, on the terms Task 2's prose described a task too
   early.

Do not invent a stand-in the plan does not name: no new mechanism replaces `dispatch_submit_turn`'s
dance in this task, and none should until Task 3's threading makes one meaningful.

**Amendment 7 — Task 3's own text corrected against the code, six findings, 2026-09-19 (the Task
3 implementing agent, CODE-ONLY).** Full text lives in Task 3's own section, immediately after its
"Done" line (the same placement Amendment 6 above would have used, had Task 2's own note not
already been folded up here) — listed here, per Amendment 1's own rule, so a reader of this
section alone sees the documentation debt. Headline: the inline/threaded branch point moved
earlier than an initial draft placed it (`AgentIngredients::build` cannot run on dispatch AND on
a turn thread for one submission — two independent reasons, both load-bearing); `TurnDelegate` is
NOT rebuilt in place — a new sibling type, `ChannelTurnDelegate`, is built instead, for risk
reasons stated there; `StoreOp` gains `SessionSummary`, not named in Task 2's own sketch;
steering, approvals, MCP, compaction hooks and tool hooks are none of them wired for a threaded
turn in this task (five named gaps); `dispatch_loop`'s break condition does NOT gain
`&& server.turns_idle()` in this task, deliberately, with the trigger for whoever must add it
named; and this task overran Constraint 19's ~400-line budget, flagged rather than smoothed over.

---

## Task 3c — the design review's own narrow follow-up, before Task 4 (2026-09-19, CODE-ONLY,
landed in the same commit as Task 3, which had not yet been gated or committed on its own)

**Scope, exactly as the review at the time (`review-t3.md`) ruled it**: name the flip owner
Amendment 7 finding 6 left unnamed, close the three silent-loss holes the review's section 5
found, and land the four tests the review's coverage table listed as missing. Explicitly NOT in
scope: wiring steering/approvals (Task 4) or MCP/hooks (Task 4/8) into a threaded turn — Task
3c's job was only to make the silence around those five gaps LOUD, not to close them.

**What it did.**

1. **The selector was made automatic, per concurrent-turns.md §10 read literally — then
   DEFERRED to Task 4 the same day, by the coordinator's own gate.** `transport::serve` calling
   `Server::enable_turn_threads()` at its own entry landed in this task's commit, then measured
   badly: `cargo nextest run --no-fail-fast -p hephaestus-server -p hephaestus-gateway
   -p hephaestus-tui` on the flipped tree (2026-09-19 23:29) put ≥12 tests FAILED and 4 never
   finished (hung until killed, 9h wall clock) — every one a test that steers, interrupts,
   disconnects, or answers an approval mid-turn against a threaded turn whose control surface
   Task 4 has not wired yet. **B1 (the `enable_turn_threads()` call itself) is reverted; B2–B5
   below stand.** `transport::serve` still runs every turn inline, exactly as every version of
   this crate before Task 3 did, with the deferred call's own reasoning left in place at its
   original site (`transport.rs`'s own doc on `serve`) for Task 4 to re-add as its own first
   line. The public seam `Server::enable_turn_threads`, the turn registry, and
   `transport::dispatch_loop`'s widened break condition (`&& server.turns_idle()`, Amendment 7
   finding 6's own named trigger) all STAY — vacuously true/empty on the now-universally-inline
   `serve` path, exactly as they already were on every bare-`Server` test, and load-bearing again
   the moment Task 4 re-adds the call. `crates/server/tests/concurrency_e2e.rs`'s own harness
   (which calls `Server::enable_turn_threads()` directly and drives `dispatch_loop` without
   `serve`'s wrapper, per Constraint 21) is UNCHANGED and still proves the threaded path works —
   only `a_serve_driven_server_answers_turn_submitted_at_acceptance_while_the_turn_still_runs`,
   which asserts `serve` itself threads, is now `#[ignore = "concurrent-turns-plan.md Task 4
   flips the selector"]`. Global Constraint 4's inline path — a bare `Server` driven only through
   `handle`/`handle_emit`, never through `dispatch_loop` — was never at risk either way.
2. **Three silent-loss holes closed (review section 5 / finding F2).**
   `TurnOutcome::ConstructFailed`/`Panicked` now synthesize a `TurnEnded { Error }` (and a
   `TurnStarted` first, unless one is already logged) through a new
   `Server::synthesize_turn_ended_on_failure` — the client, already told `TurnSubmitted {
   Completed }` at acceptance, is no longer left hearing silence forever on a turn that never
   actually completed. `route`'s `Request::Steer`/`Request::Interrupt` arms now check
   `self.turns.contains_key(&session)` before answering the idle `NoActiveTurn` — for a session
   with a genuinely live threaded turn that answer would be a lie, so a new, named stand-in
   (`steering_unwired_for_threaded_turn_stand_in`) fires instead, refusing loudly rather than
   silently misrepresenting the session as idle. `ApprovalResponse`'s idle arm needed no change,
   documented why (a threaded turn never mints an `ApprovalId`, so "unknown `ApprovalId`" is
   already the truth). No new `ErrorData` variant, per this plan's own "not in scope" list — both
   stand-ins reuse `ErrorData::Storage` with a named marker, the same shape `turn_in_flight_
   stand_in` already uses.
3. **`ChannelTurnDelegate.home_dir` removed, not wired** (a clippy `-D warnings` gate failure):
   its doc claim was false, not merely unused — a blocking child's `Preamble` is authored on
   DISPATCH, via `StoreOp::BeginChild`/`Server::handle_begin_child`, which already threads
   `Server.home_dir` (the identical value) into `build_system_prompt` there. A second copy on
   this type was dead by construction; removed, with the struct doc explaining why rather than
   an `#[allow(dead_code)]`.
4. **`McpServerObserved`'s absence and the no-op LOCAL-subscriber `emit` both documented and
   pinned**, neither changed in behavior: MCP genuinely cannot be observed for a threaded turn
   without Task 4/8's own wiring (out of scope), now proven by a test rather than left as an
   unchecked doc claim; the `&mut |_| {}` closure `handle_turn_finished`/`handle_store_op` pass
   to `notify_subscribers` was already correct (review, MED) — documented at both call sites now,
   matching `handle_store_op`'s own pre-existing rationale.
5. **De-raced `a_second_submit_on_a_busy_session_is_refused_with_no_new_events`**
   (`concurrency_e2e.rs`) — new `TurnGate`/`GatedProvider`/`GatedIngredients` (`dispatch.rs`,
   `pub`, mirroring `EchoIngredients`' own crate-boundary reason) let the test hold the first
   turn open until AFTER the busy refusal is asserted, synchronizing on real registry state
   rather than on the relative timing of the first turn's own completion versus the second
   submission's arrival (the review's own finding: registry REMOVAL, unlike insertion, is
   async).
6. **The four tests the review's coverage table named as missing, landed**: inline-vs-threaded
   event-sequence identity (§10's own named test, `concurrency_e2e.rs`'s
   `inline_and_threaded_event_sequences_are_identical_for_one_echo_turn`, comparing `Event::
   kind()` sequences rather than full equality); a turn-thread panic → `TurnFinished`/`TurnEnded`
   + a client-visible log entry (`dispatch.rs`'s two `handle_turn_finished_on_construct_failed_
   ...`/`..._on_panicked_...` tests); a dropped reply channel ending a LIVE spawned turn thread
   as `SinkFailed`, not a hang (`dispatch.rs`'s `a_dropped_reply_channel_ends_a_live_threaded_
   turn_as_sink_failed_not_a_hang`); and a `ChannelTurnDelegate` coverage test — landed only
   partially (a grep-shaped test pinning the review's MED finding 3 as a tracked gap;
   `begin`/preamble-with-`home_dir` and a blocking child's summary through `StoreOp::
   SessionSummary` still have no direct test, flagged below).

**What it deliberately left to Tasks 4/8, unwired on purpose (unchanged from Amendment 7
finding 5, restated here because Task 3c is where a reader would look for whether it changed)**:
`agent.set_controls`, `agent.set_mcp`, `agent.set_compaction_hooks`, `agent.set_tool_hooks`,
and a real `ChannelApprover` for a threaded turn's `Ask`. Task 4 (`ControlInbox` splitting into
a router + a per-turn `TurnControls`, concurrent-turns.md §4.1) is the task that wires all five
and is therefore also the task that must UN-ignore every test this task's own selector flip
broke (below) — Task 3c's job was only to make each gap loud, never to close one.

**Every test this task ignored, with its un-ignore trigger, because flipping `transport::serve`
to always thread breaks any EXISTING test built around the old "dispatch blocks inside the
turn, mid-turn control frames get intercepted by `classify_mid_turn`" model** — none deleted,
each carried a named `#[ignore = "..."]` reason in its own source. **All eight are UN-IGNORED
again as of the coordinator's revert above**: with B1 reverted, `serve` runs every turn inline
again, so every test in this table is back to testing the model it was written against and
passes unmodified — the `#[ignore]` attribute and its doc-comment reason were deleted from each
site, not merely flipped to `false`, since the reason itself (in every row but one) named a
FUTURE state ("under threading...") that is no longer true of this tree. This table is kept as a
historical record of what Task 3c's flip broke, for Task 4 to consult when it re-flips the
selector and needs to re-ignore (or, per the third row, delete) the same eight:

| File | Test | Why it broke when `serve` threaded | Re-ignore trigger |
|---|---|---|---|
| `crates/server/src/transport.rs` | `turn_events_stream_mid_turn_before_the_response` | acceptance arrives before the turn's own events stream, inverting the ordering this test pins | Task 4 |
| `crates/server/src/transport.rs` | `mid_turn_interrupt_end_to_end_over_pipes` | `turn/interrupt` never reaches `classify_mid_turn` for a threaded turn | Task 4 |
| `crates/server/src/transport.rs` | `disconnect_mid_turn_closes_the_turn_durably` | tests the OLD §4.2.1 disconnect-aborts-a-turn mechanism, which Task 4 REPAIRS (removes) on purpose for a threaded server | Task 4 (likely deleted there, not re-ignored) |
| `crates/server/src/transport.rs` | `mid_turn_steer_end_to_end_over_pipes` | same as `mid_turn_interrupt`, `turn/steer` instead | Task 4 |
| `crates/server/src/transport.rs` | `a_panicking_dispatch_lets_serve_return_rather_than_hang` | `PanickingIngredients::build` would run on the TURN thread's own `catch_unwind`, never reaching dispatch — `serve` itself would no longer panic | needs a fresh dispatch-thread-panic trigger; not Task 4's |
| `crates/gateway/src/lib.rs` | `a_controls_bearing_daemon_delivers_an_approval_request_for_a_real_tool_call` | `StoreOp::MintApproval` never mints an `ApprovalId` for a threaded turn | Task 4 |
| `crates/gateway/tests/scripted_daemon.rs` | `a_scripted_date_turn_produces_a_real_approval_request_and_runs_after_allow_once` | same | Task 4 |
| `crates/gateway/tests/scripted_daemon.rs` | `keep_polling_plus_turn_interrupt_ends_the_turn_aborted_never_max_steps` | `turn/interrupt` unwired | Task 4 |

**The bare-server/serve-driven selector-test pair, corrected by the same revert**:
`dispatch::tests::a_bare_server_still_runs_turn_submit_inline_and_never_answers_the_stand_in`
already pinned the CURRENT truth (a bare `Server` never sees `serve`, stays inline regardless of
B1) and needed no change. Its mirror,
`concurrency_e2e.rs`'s `a_serve_driven_server_answers_turn_submitted_at_acceptance_while_the_turn
_still_runs`, asserted the FUTURE truth this task's B1 made real for one day — it is now
`#[ignore = "concurrent-turns-plan.md Task 4 flips the selector"]` rather than deleted, since
Task 4 re-adding the `enable_turn_threads()` call is exactly what makes it true again.

**Confirmed by the coordinator's own measurement, not merely flagged**: `crates/tui/tests/
end_to_end.rs` (a DEV_ALLOWED test-only `server`+`core` edge, ~2600 lines, outside Task 3/3c's
own file list) has its own `ServerUnder::Controls` suite driving real approval/steer/interrupt
flows through a real `serve` call, and the coordinator's `cargo nextest run -p hephaestus-tui`
against the flipped tree (2026-09-19 23:29) confirmed the breakage this section had only
flagged by name-level grep: `approval_request_renders_and_allow_once_runs_the_tool_end_to_end`,
`denying_the_approval_resolves_the_call_as_a_synthetic_denial` (FAILED),
`esc_interrupts_a_running_turn_which_ends_aborted`,
`enter_mid_turn_steers_the_running_turn_and_the_drain_reconciles_the_echo`,
`turn_events_render_live_mid_turn_before_the_turn_submitted_response` (FAILED), plus four more
that HUNG (approval/steer waits with no bounded timeout). None of these five-plus-four needed any
edit for this revert: they carry no `#[ignore]` today and were never touched by Task 3c, so
reverting B1 alone restores their old (inline) passing behavior with zero code change in
`crates/tui/`. **Task 4's own follow-up, unchanged from this task's original instruction**: run
`cargo nextest run -p hephaestus-tui` again once Task 4 re-flips the selector, and `#[ignore]`
(or fix) whatever it finds, the same way this
task did for `transport.rs`/`gateway`.

**Global Constraint 19**: Task 3c overran the ~400-line budget too, on top of Task 3's own
overrun — roughly 800 more lines (`dispatch.rs` +~430, `delegate.rs` +~45, `transport.rs` +~60,
`concurrency_e2e.rs` +~230, `crates/gateway/{src/lib.rs,tests/scripted_daemon.rs}` +~35) —
flagged per the constraint's own instruction rather than split after the fact: this task ran
CODE-ONLY, discovering the budget only by writing the code, with no way to stop mid-task and
ask the coordinator to re-plan around it. The coordinator's call on whether Task 3c should
itself have been split.

**Done**: `cargo clippy -p hephaestus-server --all-targets -- -D warnings` clean (the two named
failures fixed with no `#[allow]`); `dispatch::tests::a_bare_server_still_runs_turn_submit_
inline_and_never_answers_the_stand_in` passes; every test this task's own selector flip broke is
either fixed (none needed fixing directly — every break traced to a Task-4-owned gap) or
`#[ignore]`d with a named, provenanced reason; the four review-listed missing tests land, one
(`ChannelTurnDelegate`'s own construction/execution) only partially.

**Addendum — the coordinator's B1 revert (2026-09-19, same day, CODE-ONLY):** the gate run above
measured badly (see point 1's rewrite above); `server.enable_turn_threads()` is removed from
`transport::serve`'s body, the eight ignored tests this task's own table lists are un-ignored
(they pass again once `serve` is inline), and the `concurrency_e2e.rs` serve-selector test is
`#[ignore]`d instead. Two more unit tests, not caused by B1 but caught by the SAME gate run
because they never compiled/passed on this tree before: `delegate::tests::
channel_turn_delegate_run_does_not_wire_controls_mcp_compaction_or_tool_hooks_task_4_8_gap`
scanned for the four setters' bare NAMES rather than their CALL syntax, so it self-matched the
doc comment naming all four gaps (`delegate.rs`, just above `ChannelTurnDelegate::run`'s
`agent.run_turn` call) and failed against unmodified, correct code — fixed to scan for
`agent.set_controls(` etc. instead. `dispatch::tests::
agent_ingredients_census_skills_default_survives_every_impl_but_two`'s `named` list was missing
`GatedIngredients` (this task's own new fixture, item 5 above) — one more `impl AgentIngredients
for` block than the census counted, so the length assertion failed; `GatedIngredients` is now
named in the census with its provenance, plus the same `skills().is_none()` assertion every
other test double gets, per the coordinator's own instruction not to delete a fixture other
tests depend on. `.config/nextest.toml` is added at the worktree root (`slow-timeout = { period
= "120s", terminate-after = 2 }`) so a future hang fails a gate run instead of blocking it for
hours, the way this one did.

---

## Task 4c — the three seams Task 4 named and nobody wired, plus `session/resume` mid-turn (2026-09-21, CODE-ONLY, post-closure)

**Files:** `crates/server/src/dispatch.rs`, `crates/server/src/turnsink.rs`,
`crates/server/src/controls.rs`, `crates/server/src/store.rs`,
`crates/server/src/mcp_pins.rs`, `crates/server/src/delegate.rs` (one doc comment),
`docs/design/concurrent-turns.md` (§4.2.1 and §10 amendments), this section,
`web/tests/e2e/{hooks,mcp,reconnect,concurrent-turns}.spec.ts` (un-`fixme`, bodies untouched).

**What forced it.** The first full Playwright run this pipeline has ever had
(2026-09-21, 42 passed / 13 failed / 1 skipped, against a real `scripted_daemon` built from
`gui-design` HEAD) — the gate this plan's own closure record lists as **PENDING**, run at last.
Nine failures were `web/` defects and are fixed in that batch; four were blocked on Rust and were
`test.fixme`d with their bodies intact. This task is those four, plus the spec question they
raised.

### The defect, stated as the plan's own prediction failing

Task 4's addendum item 5 named five things unwired for a threaded turn — steering, approvals,
MCP, compaction hooks, tool hooks — and Task 4 wired the first two. The other three were left to
"Task 8's own scope"; Task 8 wired `background: true` and did not touch them; Task 13 closed the
plan without noticing. **Between Task 3c's selector flip and 2026-09-21, therefore, hooks and MCP
did not work on any real daemon at all** — not "in a named mode", not "pending a later task": the
threaded path is the only path `serve`/`serve_stdio`/`Listener::run` take (§0.2's own measured
correction), so "a named gap in the new path" and "the feature is off in production" had become
the same sentence and nothing said so.

**Two of the three recorded reasons were also false of the tree, not merely stale** — recorded
here rather than smoothed over, because a wrong reason is what kept them unwired through two
tasks and a closure:

1. *"`ServerCompactionHooks`/`ServerToolHooks` both hold `!Send` `Rc<RefCell<SessionStore>>`
   shares."* True of the first, **false of the second**: `crate::hooks::ServerToolHooks` is an
   `Arc<HookConfig>`, a `SessionId`, a `String` and an `Arc<Mutex<DetachedReaper>>`, and its own
   struct doc argues — correctly — that every field must be `Send` because `Server` is moved
   between threads. It could have been constructed on a turn thread the day it was written.
2. *"`AgentIngredients::mcp()`'s own `ObservingMcp` recorder borrows `&dyn McpOperations` for a
   single stack frame, so wiring MCP would need a `Send`-safe recorder."* The boundary was drawn
   in the wrong place: the `Arc<dyn McpOperations>` crosses the thread (the trait is already
   `Send + Sync`), and the recorder is built **on the far side from it**, where its borrow never
   leaves the turn thread's own stack — the same "only handles cross, never parts" rule §2.3
   states for `Provider`/`Tool`/`Policy`/`Approver`.

Only `ServerCompactionHooks` was genuinely `!Send`, and only because of one field.

### Done

1. **One reader, one installer, so the two paths cannot drift again.**
   `Server::turn_seam_inputs` is the ONE read site for `self.hooks`, `self.hook_reaper` and
   `self.ingredients.mcp()`, returning a `Send` `TurnSeamInputs` that the inline path uses in
   place and the threaded path MOVES into its closure. `install_turn_seams` is the ONE call that
   puts MCP, compaction hooks and tool hooks on an `Agent`; `wrap_mcp_policy` is the ONE call
   that applies the pin stack (the threaded path had none at all, which is why a real daemon's
   first MCP approval read *"no MCP approvals store is wired for this session"* instead of
   `PinStore::describe`'s server definition). `set_controls`/`set_delegate` stay at their own
   sites: both are genuinely path-shaped.
2. **`CompactionLogReader` unpicks the one real `!Send`.** `ServerCompactionHooks`'s store share
   becomes an enum: `Shared(Rc<RefCell<SessionStore>>)` for the inline turn, `Routed(Sender<
   Inbound>)` for the threaded one, over a new `StoreOp::TodoReinjection` — `todo_reinjection`
   folds on the dispatch thread, only the owned `Option<Vec<ContentBlock>>` crosses back. The
   struct stays `!Send` (the `Shared` arm), and is built ON the turn thread, exactly as §2.3
   requires. `TurnSink::send`'s body is lifted to a free `crate::turnsink::round_trip` so this
   second turn-side caller reuses the rendezvous rather than open-coding one.
3. **A threaded turn appends `McpServerObserved` again.** `collect_mcp_observations` runs on the
   turn thread after `run_turn` returns (no live round trip — `PinStore::observe` reads the entry
   the turn's own gated `mcp_search` captured), and `StoreOp::ObserveMcp` carries the result to
   `Server::append_mcp_observations`, the SAME function the inline tail calls, so §6.3's dedupe
   has one implementation. `Server::handle_turn_finished`'s "recorded gap" doc is corrected: it
   still appends nothing there, and now because the turn thread already did.
4. **`session/resume` is allowed during a live turn — a spec amendment, not a local exception.**
   §4.2.1 ruled it refused with the four other methods, on the ground that *"the log is still
   growing underneath it"*. That is true of resume's RECOVERY LADDER and false of the READ that
   resume also is, and the spec's own §4.5 (reconnect mid-turn) and §9.1 (watch N sessions work)
   both require the read against exactly such a session. `SessionStore::attach` is the read half
   — the same closed/unknown checks, the same `load`, no repair — and `resume` now calls it for
   its own first three steps, so the two cannot answer a closed session differently. Concretely,
   two repair passes would have mis-fired mid-turn and neither is reached: the
   unpaired-`ChildSpawned` pass would settle a still-running child `Aborted`, and Pass 1 would
   synthesize a `ToolResult` for a `task` call that has not returned. (`LogViolation::
   UnclosedTurn` was never a risk: `events::validate` already excludes a log's own last turn.)
   The `SessionStart` hook does NOT fire on such a resume — it would make dispatch append to a
   session a turn thread owns, which is the very thing §4.2.1 refuses `log/append` for.
   **The other four refusals are unchanged and still tested.**
5. **Ruling A6 reaches a reattaching client.** `LiveTurn.pending_approval` gains the wire prompt,
   and `Server::replay_threaded_pending_approval` sends a subscribing connection the pending
   approval — same `ApprovalId`, same prompt — and adds it to `sent_to`, so `approval/resolved`
   reaches it too. Before this, Ruling A6 fired only from the inline path's
   `ControlInbox::classify_mid_turn`, which no real daemon reaches, so the tab that dropped
   mid-approval reattached to a screen with nothing on it.

### Tests

- `inline_and_threaded_turns_install_the_same_three_seams` — grep-shaped over this file's own
  production half: both functions call `install_turn_seams`, neither calls `agent.set_mcp(`/
  `agent.set_compaction_hooks(`/`agent.set_tool_hooks(` directly.
- `a_threaded_turn_fires_its_pre_tool_use_hook_like_an_inline_one` — the twin of
  `pre_tool_use_hook_via_real_hooks_json_narrows_a_real_gate_decision`, same real `hooks.json`
  and same real `crates/hooks/examples/block` binary, with turn threads on.
- `a_threaded_turn_observes_its_mcp_servers_like_an_inline_one` — the twin of
  `mcp_search_against_two_servers_appends_two_events_then_none_on_repeat`, same real
  `fixture_server` and same real `PinStore`.
- `a_threaded_compaction_hook_reads_the_same_todo_reinjection_as_an_inline_one` — both
  `CompactionLogReader` arms over the SAME `SessionStore`, asserting byte-identical appends.
- `session_resume_against_a_live_threaded_turn_attaches_instead_of_refusing_task_4c` — replaces
  H3's method 4 of 5 **in place**, keeping its "appends nothing" assertion and reversing its
  claim; the other four refusal tests are untouched.
- `a_subscribe_during_a_threaded_turn_replays_its_pending_approval`.
- `handle_turn_finished_never_appends_mcp_server_observed_for_a_threaded_turn_task_4_8_gap` —
  **updated, not deleted**, exactly as its own failure message asked: same assertion, new reason.
- Playwright: `hooks.spec.ts` (2), `mcp.spec.ts` (2), `reconnect.spec.ts` (1) and
  `concurrent-turns.spec.ts`'s switch-back are `test`s again, bodies and assertions unchanged
  across the one day they were `test.fixme`. The background-child `test.fixme` stays: it is
  blocked on a missing fixture, not on this.

### What this task does NOT do, named rather than silent

- **A blocking child inside a threaded turn still gets none of the three seams.**
  `ChannelTurnDelegate::run` (`delegate.rs`) wires `set_controls` and nothing else; closing it
  means giving that type a `TurnSeamInputs` of its own (a child's cwd, a child's session id, a
  child's catalog). That is Constraint 16's "wire all four or collapse this type into
  `TurnDelegate`" instruction, and it is still Task 8's. Its own grep-shaped test is unchanged
  and still passes; its doc now says the gap is its own rather than shared.
- **`hephaestus_mcp::pool::Pool::call`'s TOCTOU race becomes reachable for the first time.** Task
  1's audit #1 named this exact trigger — "the first time two turn-runner threads can each call
  `mcp_call` against the same configured MCP server" — and assigned the fix to the `mcp` crate,
  which this task does not open. Recorded at `spawn_turn_thread`'s own doc, where the reachability
  now lives.
- **`SessionSummary` still carries no running-turn field**, so a resumed-mid-turn client learns
  the turn is live from the replayed `turn_started` with no matching `turn_ended`, exactly as
  Task 10's own recorded gap says. Adding one is a `crates/protocol` change (Constraint 13) and
  web-client.md §13 Q4's open question, not this task's.
- **Task 4b is still not done.** Nothing here deletes §4.4's dead mechanisms; this task
  *narrows* what "dead in production" means for one of them, since `subscribe_at_seam`'s own
  Ruling-A6 replay now has a threaded twin that a real daemon does reach.


---

## Sequencing against permission-modes

**[permission-modes.md](../design/permission-modes.md) + [its plan](permission-modes-plan.md) were
written the same day, in parallel, and predict the same two bumps this plan does.** Neither is
wrong; both are stating a **delta**, which is the whole point of stating deltas (CLAUDE.md's todo
paragraph: *"skills in fact landed during todo's own closure pass and took `SCHEMA_VERSION` on to
5, which changes todo's delta not at all and is exactly why this project records deltas"*).

> **Ruling for the coordinator: the second of the two batches to land re-derives its absolutes off
> the tree at that moment; neither plan's parenthesised figure is a prediction and neither may be
> asserted.** Read on 2026-09-19, before either batch: `events::SCHEMA_VERSION = 7`,
> `protocol::PROTOCOL_VERSION = 19`. Each plan moves each by **+1**, so whichever lands first sees
> 7→8 / 19→20 and the second sees 8→9 / 20→21. Both plans' events/protocol tasks (this plan's
> **Task 6**, permission-modes' **Task 4**) declare "runs alone" — **that means alone with respect
> to each other too** (Constraint 13), and they must be separated by a landed commit, not merely by
> a different agent.

**Files both plans edit. Serialize on every row; the rightmost column is the cheaper order.**

| File | This plan | permission-modes | Notes |
|---|---|---|---|
| `crates/events/src/journal.rs`, `events/src/lib.rs` | Task 6 (`ChildDetached`, `SCHEMA_VERSION`) | Task 4 (`PermissionModeChanged`, `SCHEMA_VERSION`) | Hard serialize. Second re-derives |
| `crates/protocol/src/{error,response,request,rpc,lib}.rs` | Task 6 (`TurnInFlight`, `TurnSubmitted` reshape, `PROTOCOL_VERSION`) | Task 4 (`session/setMode`, `Response::ModeSet`, `PROTOCOL_VERSION`) | Hard serialize. Note permission-modes also moves `Request::METHODS` **+1** and `Response::VARIANTS` **+1**, which this plan predicts at ±0 — **that is not a conflict, it is two independent deltas**, and a closure pass that reads the counter without knowing the other batch landed will mis-attribute it |
| `web/src/wire/generated/`, `wire/census.ts` / `kinds.ts` | Task 7 | Task 5 | Regenerate after whichever events/protocol task is second; do not merge two generated trees by hand |
| `crates/server/src/delegate.rs` | Task 3 (channel rebuild), Task 8 (`detach`) | Task 7 (`NoAsk::new(ModePolicy::new(...))`) | The same constructor line. Land permission-modes' one-line change **after** this plan's Task 3, or it is rewritten under it |
| `crates/server/src/dispatch.rs`, `store.rs` | Tasks 1–5, 8 | Task 6 (the mode fold on `LoadedSession`) | The largest overlap. Do not interleave |
| `web/src/runtime/methods.ts` | Task 10 **asserts byte-identical** | Task 8 adds `session/setMode` to `SLOT_BOUND` | **Direct contradiction if interleaved.** If permission-modes lands first, this plan's assertion becomes "unchanged *by this plan*", and Task 10's Done line must say so |
| `web/src/notported/tables.ts`, `affordances.ts` | Task 12 **asserts unchanged** | Task 9 edits both | Same shape, same fix |
| `web/src/projection/chat.ts` (`JOURNAL_TABLE`) | Task 7 (`child_detached`) | Task 8 (`permission_mode_changed`) | Two keys in one total record; serialize or resolve one trivial conflict |
| `crates/tui/src/{app.rs,screens/session.rs,render.rs}` | Tasks 6, 12 | Tasks 4, 10 | The TUI status line and the session screen. Both plans predict non-zero here for different reasons |

**Also in flight on this branch and touched by neither plan's task list**: `web/src/runtime/reducer.ts`,
`web/src/ui/Sidebar.tsx`, `crates/tui/src/{lib,render}.rs` are uncommitted-dirty right now. Both
plans' client tasks assume a clean base; the coordinator commits that work before either batch
starts.

## Open questions this plan does not answer

They are concurrent-turns.md §11's, unchanged and not re-argued here: the per-append round trip's
real cost (Q1), session-lifecycle IO on the dispatch thread (Q2), when children get to ask (Q3),
`wait_for_child` (Q4), a TUI roster (Q5), backpressure (Q6), what `max_turns` is worth (Q7), fair
scheduling (Q8), cross-session compaction pressure (Q9), provider rate limits under N turns (Q10),
and whether the four newly-exposed methods should be refused or deferred to a step boundary (Q11).

One is a question about **this plan** rather than about the design: **should Phase A's two
temporary stand-ins exist at all, or should Task 6 run first?** Running events/protocol first would
delete the stand-ins but would put the wire change in the tree before anything exercised it, and
would serialize Tasks 1–5 behind a task that cannot be written until their shape is known. The
stand-ins are chosen, they are `grep`-asserted gone by Task 6, and the choice is recorded here so a
reader can disagree with it.
