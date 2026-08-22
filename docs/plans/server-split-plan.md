# Implementation Plan — the §6.4 reader/writer split

Executable by implementer subagents working test-first. Eleven tasks in dependency order; each
is self-contained given the Global Constraints plus that task's own text.

Spec: [docs/design/server-crate.md](../design/server-crate.md) **§6.4** (amendment,
2026-08-22), which rules every design question this plan implements — read it before any task.
Foundations: server-crate.md §6.1–6.3 (the original split and ordering contract),
core-crate.md (the loop, the `Approver` and `EventSink` seams, steering), tui-crate.md §4/§10
(the client-side consequences). Hard rules: [AGENTS.md](../../AGENTS.md), CLAUDE.md.

What this plan delivers, in one sentence: a turn's events stream to the client **as they are
appended**, and `approval/respond`, `turn/steer`, and `turn/interrupt` work **mid-turn** —
which flips `Approvals` and `Steering` to `served` and retires the burst limitation
tui-crate.md §4 documents.

*(Status, 2026-08-22: **all eleven tasks landed** — Tasks 1–4 commit 4a24191, Tasks 5–8
commit 0085ba1, Tasks 9–11 with this note. Spec §6.4 is marked implemented; deviations are
recorded in each task's own amendments block below.)*

Out of scope, explicitly (a separate client plan owns these): the TUI's streaming render, its
approval prompt UI, its steer-from-composer affordance, and the tui-crate.md §10 retirements
(the `/help` burst notice, the layer-2 burst test inversion). This plan ends at the wire; the
TUI's §4 capability gate opens on its own the moment the handshake advertises the flip.
*(Recorded deviation, 2026-08-22, Task 4: the layer-2 burst test's INVERSION landed with this
plan after all — `crates/tui/tests/end_to_end.rs` is a test file, not TUI src, and once
append-time flush shipped, the test's burst-quiescence doc comments were lies Global
Constraint 5 forbids leaving stale; its own doc comment had named this exact moment. The rest
of the §10 retirements — the `/help` notice, the streaming render, the affordances — stay with
the client plan as written.)*

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**

1. **Fail-safe approver, always.** No path may run a tool call whose gate outcome was not
   `Proceed`. `DenyingApprover` remains the served-path default for any `Server` without a
   control inbox; `ChannelApprover` denies on timeout (`TimedOut`) and on interrupt/disconnect
   (`Cancelled`). There is no "assume yes" branch anywhere, including under error.
2. **§6.2 ordering holds at every task boundary.** Notifications for the seqs a request minted
   are emitted before that request's response; `stream/subscribe` keeps its
   response-before-historical exception; a subscriber never sees a response citing a `Seq` it
   has not been shown. Every frame travels through one ordered path to one writer.
3. **No async runtime.** `std::thread` (scoped) and `std::sync::mpsc` only. No `tokio`,
   `async-std`, `futures`, no polling loops with hand-rolled sleeps where a blocking `recv` /
   `recv_timeout` serves.
4. **The pure-`handle` testing story survives.** `Server::handle(msg) -> Vec<ServerMessage>`
   remains public and remains a collector over `handle_emit`; its output order is
   byte-identical to today's for every existing test. New behavior is tested through
   `handle_emit` with a `Vec` collector, or over in-memory pipes — never by spawning real OS
   processes.
5. **Every existing test stays green, every task.** `cargo test --workspace` and
   `python3 scripts/check_boundaries.py` pass at the end of each task. A task that needs to
   *change* an existing test's expectation must cite the spec section that re-ruled the
   behavior in the test's comment (the `bad_nested_enum_value_...` precedent in transport.rs).
6. **Single-writer stays a property of the type.** `SessionStore` and `Server` never cross a
   thread boundary and gain no `Send`/`Sync` bound, no `Arc<Mutex<_>>`, no second connection.
   Only the reader's `R` and writer's `W` halves move to threads.
7. **Capabilities are advertised honestly, flipped only in the task where the served path
   actually works,** and only for a `Server` constructed with a control inbox
   (spec §6.4.6). `Compaction` is not touched by this plan (blocked on spec §4.2a).
8. **Constants cite provenance.** `APPROVAL_TIMEOUT` carries its openclaw citation and the
   rejected codex alternative (spec §6.4.5a) in a comment at its definition.
9. **`core` changes are exactly the ones spec §6.4.5c names** — `controls.rs`
   (`ControlEvent`, `TurnControls`, `NoControls`), `Agent::set_controls`, and the
   top-of-loop boundary poll in `run_turn`. `Approver`, `SteeringQueues`, `orchestrator`,
   `step.rs`, and the events crate are not modified. A live interrupt ends a turn as
   `TurnEndReason::Aborted`, never `Interrupted` (crash-recovery-only, events
   `journal.rs:375-377`).
10. **Determinism conventions unchanged**: no `HashMap`/`HashSet` near anything serialized or
    ordered; injected clocks for timestamps; `#![forbid(unsafe_code)]`,
    `#![deny(missing_docs)]`, edition 2024, default fmt.

---

## Task 1: Protocol additions

**Files:** `crates/protocol/src/response.rs`, `crates/protocol/src/error.rs`,
`crates/protocol/src/rpc.rs`, `crates/protocol/src/lib.rs`.

Add, exactly as spec §6.4.7's delta table rules:

- `Response::Steered { session: SessionId, item: SteerItemId, channel: SteerChannel }`,
  `Response::Interrupted { session: SessionId }`,
  `Response::ApprovalRecorded { approval: ApprovalId }` — internally tagged like their
  siblings; doc comments name which method each answers and why each is thin (the durable
  evidence travels on the stream).
- `ErrorData::NoActiveTurn { session: SessionId }` → existing `codes::NOT_FOUND` (`-32008`);
  `ErrorData::SteerRejected { session: SessionId, requested: DrainMode, configured: DrainMode }`
  → new `codes::STEER_REJECTED` (`-32009`). Extend `ErrorData::code()`'s exhaustive match and
  the dispatch-side `describe` text (that half lands in Task 2's crate, but the protocol test
  here pins the code mapping).
- `Capabilities::v1_with_controls()` — `served` += `Steering`, `Approvals`; `Compaction` stays
  in `not_yet_served`. Doc comment cites spec §6.4.6's construction-decides rule.
- `PROTOCOL_VERSION` 0 → 1, citing `lib.rs`'s own bump rule and spec §6.4.7.

**Test-first:** serde shape tests for the three `Response` variants (tag + field names on the
wire); code-mapping tests for both `ErrorData` variants; extend the disjoint-and-covering
capabilities test to `v1_with_controls` (both splits partition the same universe); the
existing `v1_capabilities_split_matches_the_spec` stays untouched.

**Done when:** `cargo test -p hephaestus-protocol` green; no other crate touched (the version
constant is read, not duplicated, by cli/tui).

## Task 2: Emit-sink refactor (mechanical; zero behavior change)

**Files:** `crates/server/src/dispatch.rs`.

Introduce `pub fn handle_emit(&mut self, msg: ClientMessage, emit: &mut dyn FnMut(ServerMessage))`
per spec §6.4.1. Convert every internal path that today builds a `Vec<ServerMessage>` —
`route`, `notify_subscribers`, `dispatch_*` — to forward frames to `emit` at the same points,
in the same order. Reimplement `handle` as the collector wrapper.

**Test-first:** one new test asserting `handle` and `handle_emit`-with-collector produce
identical frame sequences for a representative request set (create / subscribe / append /
resume-with-repairs / submit-turn on `echo_server`). Every existing dispatch and transport
test passes **unmodified** — that is the task's real acceptance gate.

**Done when:** `cargo test -p hephaestus-server` green with no test-file edits other than the
new test; `describe`/`map_store_error` gain arms for Task 1's new `ErrorData` variants
(exhaustive matches force this here).

## Task 3: Writer thread — transport reworked, streaming becomes possible

**Files:** `crates/server/src/transport.rs`.

`serve` spawns the writer thread (`std::thread::scope`): it owns `W`, drains an unbounded
`mpsc::Receiver<ServerMessage>` through `write_message`, exits when the channel closes or a
write fails (spec §6.4.3's table). The read half stays inline in `serve`'s loop for this task;
`emit` becomes a closure over the writer `Sender`. Add `R: Send`/`W: Send` bounds. A failed
`send` (writer dead) makes `serve` stop cleanly per the disconnect row of §6.4.3 (the mid-turn
half of that row activates in Task 7).

*Known obstacle this task owns:* transport.rs's test doubles `SharedWriter`/`LineFeed` are
built on `Rc<RefCell<_>>`/`Cell` (`transport.rs:687-751`) and cannot cross into the writer
thread — port them to `Arc<Mutex<_>>`/`AtomicUsize`/`AtomicBool` with the same assertions
(including `output_is_flushed_per_message`'s mid-loop flush check, which now proves the writer
thread flushes per frame, not per batch).

**Test-first:** all existing transport tests green after the port; one new test that a frame
emitted while dispatch is still inside `handle_emit` reaches `W` before `handle_emit` returns
(a blocking-write `W` double that signals the test thread).

**Done when:** `cargo test --workspace` green; module doc's precondition 2 (pipelining
deadlock) is rewritten as resolved-by-writer-thread; precondition 1 remains, marked "until
Task 5/7".

## Task 4: Append-time flush through the `EventSink`

**Files:** `crates/server/src/dispatch.rs`.

`StoreSink` gains `subs: &Subscriptions` and the emit sink; after each committed
`SessionStore::append` it emits `stream/event` per minted seq for a watched session
(spec §6.4.2). Delete the post-turn `sink.appended` drains in `finish_create_session` and
`dispatch_submit_turn` (the `appended` accumulator itself can go once nothing reads it).
Non-turn paths keep their existing `notify_subscribers` call sites.

**Test-first (the streaming inversion, server-side):** over in-memory pipes with a subscribed
session and `echo_server`-style ingredients, drive `turn/submit` with a `W` double that
records arrival order relative to dispatch's progress: every turn `stream/event` — including
the step-0 prelude `UserMessage` — is written **before** the `TurnSubmitted` response; a
scripted multi-event provider proves deltas arrive between `TurnStarted` and `TurnEnded`, not
after. Also assert `handle`'s collected `Vec` for the same input is order-identical to
pre-task output (Global Constraint 4).

**Done when:** the inversion test passes; all prior tests green (the burst tests in
`crates/server` asserted notifications-before-response, which append-time flush satisfies a
fortiori — any test asserting literal after-turn batching must cite spec §6.4.2 when its
expectation flips, per Global Constraint 5).

## Task 5: Reader thread, `Inbound`, and the deferred queue

**Files:** `crates/server/src/transport.rs`, `crates/server/src/controls.rs` (new).

Reader thread per spec §6.4.3: owns `R`, runs `parse_line`, sends
`Inbound::Frame(ClientMessage)` / `Inbound::Malformed { id, error }`, drops its sender at EOF.
`controls.rs` introduces `ControlInbox`: the `Receiver<Inbound>`, the deferred
`VecDeque<Inbound>`, a writer `Sender` clone, `next_approval: u64`, and the idle-path helper
that classifies control frames when **no** turn is running: `turn/steer` and `turn/interrupt`
answer `NoActiveTurn` (`-32008`), `approval/respond` answers `-32007` — spec §6.4.4's table.
Dispatch's loop becomes: pop deferred, else `recv`; route through `handle_emit`.

**Test-first:** EOF-mid-queue drains already-read frames then returns `Ok(())`; idle
`turn/interrupt` answers `NoActiveTurn` not success; idle `approval/respond` answers
`-32007`; frame order (control and non-control interleaved while idle) is answered in pipe
order. Note the capability gate still refuses steer/interrupt/respond on a bare `Server` —
these tests construct the inbox-bearing server (a construction seam this task adds,
`Server::with_controls`, advertisement still unflipped until Tasks 9–10).

**Done when:** `cargo test --workspace` green; transport module doc's precondition 1 is
rewritten: the loop can now read while dispatch blocks — what remains is wiring the seams
(Tasks 6–8).

*(Recorded amendments, 2026-08-22, as built:)*

- *Connection lifecycle the spec's sketch left implicit: the inbox's inbound channel is
  installed per connection (`ControlInbox::connect`, called by `serve` — a fresh channel per
  `serve` call, draining any prior connection's unread frames into the deferred queue), the
  writer sender is attached per connection (`attach_writer`), and it MUST be detached when
  the connection's dispatch loop ends (`detach_writer`): the writer thread's shutdown signal
  is its channel closing, and a sender clone left inside the inbox holds it open forever —
  found as a real deadlock in `serve`'s writer join, not hypothesized.*
- *`Server::with_controls` advertises the full `Capabilities::v1_with_controls`, `Approvals`
  included, from this task — §6.4.6's construction-decides rule names that split for the
  inbox-bearing construction, and this task's own test-first list needs `approval/respond`'s
  idle `-32007` to be reachable through the capability gate. This is honest: with no
  registry entry possible before Task 10's `ChannelApprover`, every `approval/respond` names
  an unknown `ApprovalId` and `-32007` IS the served answer. Ordinary clients still see
  `v1_without_loop` because `serve` constructs no inbox until Task 9 — whose "minus
  `Approvals`" staging therefore applies to what `serve` constructs (a staged set at the
  `serve` construction site), not to `with_controls` itself.*

## Task 6: `core::controls` — the boundary poll and the interrupt seam

**Files:** `crates/core/src/controls.rs` (new), `crates/core/src/turn.rs`,
`crates/core/src/lib.rs`.

Exactly spec §6.4.5c, nothing more: `ControlEvent`, `TurnControls { poll, steer_enqueued }`
(trait doc carries the honored-at-this-boundary contract), `NoControls`;
`Agent::set_controls`; `run_turn` polls at the top of each loop iteration before
`StepStarted` — steers go through `SteeringQueues::enqueue` (durable `SteeringEnqueued`
first) then `steer_enqueued(item)`; `Interrupt`/`Disconnected` set
`reason = TurnEndReason::Aborted` and break.

**Test-first (in `core`, with `MemorySink` and a scripted `TurnControls`):** (a) interrupt
delivered at poll N ends the turn with `TurnEnded { Aborted }` after step N−1's results are
all paired — `validate()` clean; (b) a polled steer is enqueued durably and drained into the
*next* step's prelude by the existing drain path, and `steer_enqueued` received the minted id;
(c) `NoControls` (and `set_controls` never called) leaves every existing turn test
byte-identical; (d) interrupt before step 0 yields `TurnStarted` + `TurnEnded { Aborted }`
and validates; (e) an exhaustive-reason assertion that no live path emits
`TurnEndReason::Interrupted` (Global Constraint 9).

**Done when:** `cargo test -p hephaestus-core` green; no other core module diffs.

## Task 7: Mid-turn interrupt, end to end

**Files:** `crates/server/src/controls.rs`, `crates/server/src/dispatch.rs`,
`crates/server/src/transport.rs`.

`LiveControls` (server-side `TurnControls` over the shared `ControlInbox`):
`dispatch_submit_turn` captures the turn context (session, `cfg.drain_mode`) into the inbox,
calls `agent.set_controls`, and clears the context after the turn. `poll` drains the inbox:
`Interrupt` frames emit `Response::Interrupted` (ack-at-consumption, licensed by the trait
contract; duplicate interrupts each acked, latest-wins) and surface as
`ControlEvent::Interrupt`; disconnect (channel closed / send failed) surfaces as
`Disconnected` with no frame. Deferred non-control frames are answered after the turn, in
order. Wire the §6.4.3 disconnect rows: reader EOF or writer death mid-turn aborts at the next
boundary and still appends `TurnEnded { Aborted }` durably.

**Test-first (pipes, scripted multi-step provider):** `turn/interrupt` sent mid-turn →
`Interrupted` response, then `TurnEnded { Aborted }` on the stream, then `TurnSubmitted
{ reason: "aborted" }`, in that order; client disconnect mid-turn → process of `serve`
returns `Ok`, and a follow-up `session/resume` on the same store finds **no** crash-window
violations (the log closed cleanly — the test that proves the "rejected: finish and discard /
kill" ruling paid off).

**Done when:** green workspace; `Steering` still *advertised* unserved (flip is Task 9 —
until then the capability gate refuses the method for ordinary clients; tests reach it via
the inbox-bearing construction).

## Task 8: Mid-turn steering

**Files:** `crates/server/src/controls.rs`, `crates/server/src/dispatch.rs`.

`poll` delivers buffered `turn/steer` frames as `ControlEvent::Steer` FIFO;
`steer_enqueued(item)` pops the matching buffered `RequestId` and emits
`Response::Steered { session, item, channel }`. Enforce the drain ruling (spec §6.4.5b): a
steer whose `drain` differs from the captured `cfg.drain_mode` answers `-32009 SteerRejected`
and is not delivered to `core`; a steer naming a different session than the running turn's
answers `NoActiveTurn`.

**Test-first:** steer mid-turn → `SteeringEnqueued` appears on the stream **before** the
`Steered` response (durability precedes the ack); the drained `UserMessage { origin: Steer }`
lands in the next step's prelude and streams live; two steers ack in FIFO order with distinct
`SteerItemId`s; drain mismatch → `-32009` with both modes named; steer during an approval
wait is buffered and enqueued at the next boundary (this test can pre-stage against Task 10's
approver or use a blocking scripted provider — keep it provider-based here so Tasks 8 and 10
stay independent).

**Done when:** green workspace.

## Task 9: `Steering` capability flip

**Files:** `crates/server/src/dispatch.rs` (capability selection), `crates/server/src/transport.rs`
(serve constructs with controls), `CLAUDE.md`, `crates/server/src/transport.rs` module doc.

Both members of the `Steering` method family (`turn/steer` Task 8, `turn/interrupt` Task 7)
now work, so flip: `serve` constructs the `Server` with the inbox and the server advertises
`Capabilities::v1_with_controls()` minus `Approvals` — mechanically, capability selection is
by construction (spec §6.4.6), staged so `Approvals` joins in Task 10. Bare `Server::new`
keeps `v1_without_loop`. Update CLAUDE.md's "Capabilities are advertised…" paragraph (the
"Steering, Approvals … not yet served / don't work around it" text is false the moment this
lands) and finish rewriting transport.rs's precondition doc as historical.

**Test-first:** handshake over `serve` advertises `Steering` served, `Approvals`/`Compaction`
not; handshake against bare `Server::handle` still advertises `v1_without_loop`; the
capability gate now routes `turn/steer`/`turn/interrupt` (idle paths from Task 5 become
reachable by ordinary clients — re-run those tests through the public gate).

**Done when:** green workspace including cli integration tests (which read capabilities off
the handshake).

*(Recorded amendments, 2026-08-22, as built:)*

- *The construction site is `cli::server_for`, not `transport::serve`: as Tasks 5–8 landed,
  the inbox lives inside `Server` (`with_controls`) and `serve` simply uses whichever shape
  it is handed — so "serve constructs with controls" cashes out as `server_for` building
  `Server::with_controls` for every subcommand and BOTH provider paths (`LiveIngredients`
  when configured, `NoProvidersConfigured` — made `pub` for this — when not: the control
  methods' idle answers are served honestly even on a build where no turn can start).*
- *The "minus `Approvals`" staged set never existed on any commit: Tasks 9 and 10 landed in
  one change, so `v1_with_controls` went to production whole — consistent with the Task 5
  amendment that `with_controls` always advertised the full split.*
- *`crates/cli/tests/end_to_end.rs`'s harness moved to the production `with_controls`
  construction, and its test 13 (`raw` steer probe) re-pinned from `-32000 not_yet_served`
  to spec §6.4.4's idle answer `-32008 no_active_turn` (renamed
  `raw_control_frame_reaches_its_typed_idle_error`; Global Constraint 5 citation in the
  test's doc).*

## Task 10: `ChannelApprover`, the `ApprovalId` registry, and the `Approvals` flip

**Files:** `crates/server/src/controls.rs`, `crates/server/src/dispatch.rs`,
`crates/server/src/transport.rs`.

Implement spec §6.4.5a in full: `ChannelApprover` over the shared inbox — mint from
`next_approval`, single-entry registry `(ApprovalId, ToolCallId)`, emit
`Notification::ApprovalRequest`, block with
`APPROVAL_TIMEOUT` (30 min; provenance comment per Global Constraint 8), and the wait-loop
behaviors: matching respond → `ApprovalRecorded` + decision; mismatched id → `-32007`, keep
waiting; steer → buffer; interrupt/disconnect → ack/latch and return `Cancelled`; timeout →
`TimedOut`. `dispatch_submit_turn` substitutes `ChannelApprover` for the ingredients-built
approver **only when the inbox exists**; otherwise the ingredients' `DenyingApprover` stands
(Global Constraint 1). Flip `Approvals`: `serve`-constructed servers now advertise the full
`v1_with_controls`.

**Test-first (the `bash date` scenario, spec §6.4.6's worked example, as a pipe test):**
allowlist-missing `bash` call → `ApprovalRequested` stream event precedes the
`approval/request` notification; `approval/respond { allow_once }` → `ApprovalRecorded`,
`ApprovalDecided` on stream, tool actually executes, real `ToolResult`. Plus: deny decision →
synthetic denied result, turn continues; timeout (inject a short test timeout through the
inbox constructor, never a 30-minute test) → `ApprovalTimeout` synthetic, fail-safe; wrong
`ApprovalId` → `-32007` while the real request stays answerable; interrupt during the wait →
`Cancelled` deny then `TurnEnded { Aborted }`; bare-`Server` turn still auto-denies via
`DenyingApprover` (the existing `ask_denies_in_the_served_path` test keeps passing —
unmodified).

**Done when:** green workspace; handshake advertises `Steering` + `Approvals` served,
`Compaction` not.

*(Recorded amendments, 2026-08-22, as built:)*

- *The shared-inbox mechanics: `Agent` owns its approver as `Box<dyn Approver>` (`'static`),
  so `ChannelApprover` cannot borrow the inbox `LiveControls` already holds. The inbox is
  moved into a TURN-SCOPED `Rc<RefCell<_>>` share (`dispatch_submit_turn` takes it out of
  `Server`, clones the `Rc` into both seams, and unwraps it back the moment the turn
  returns). Single dispatch thread, dynamic borrows disjoint by construction (the approval
  wait sits inside a step, the boundary poll between steps), nothing crosses a thread —
  Global Constraint 6 intact.*
- *The timeout injection seam is `Server::set_approval_timeout` (a documented test-only
  method) rather than an inbox-constructor parameter — `with_controls`' signature and every
  existing call site stay untouched; the production constant stands at its definition with
  the openclaw provenance comment (`controls::APPROVAL_TIMEOUT`).*
- *The wire prompt's `policy` label duplicates `core::orchestrator`'s private
  `POLICY_LABEL` ("tool-policy") as a server-side const with a citing comment — exporting
  the core const would exceed Global Constraint 9's core-change budget; the bash-`date`
  test pins the two strings equal so the duplication cannot drift.*
- *Consequence for the Task 7/8 rigs (Global Constraint 5 citations in-file): their `Ask`
  now blocks in `ChannelApprover`, so `injecting_server`/`gated_controls_server` inject a
  200 ms timeout (scenarios that never answer fail closed in milliseconds), and
  `mid_turn_approval_respond_without_pending_is_refused` re-pinned its probe from
  `ApprovalId(0)` — which Task 10 made a genuinely MATCHING respond — to a stale
  `ApprovalId(7)`, per §6.4.5a's mismatch row.*
- *During the approval wait, control frames are handled by the same `classify_mid_turn`
  as the boundary poll (steers validated/buffered as latched `ControlEvent`s, interrupts
  acked-and-latched), so §6.4.4's validation table has exactly one implementation.*

## Task 11: End-to-end suite and consistency sweep

**Files:** `crates/server/tests/` (or `crates/cli/tests/`, matching where the existing
end-to-end suites live), doc touch-ups.

- The full streaming end-to-end: subscribe → `turn/submit` with a delta-scripted provider →
  assert the complete §6.4.6 frame ordering (deltas and prelude echo before `TurnSubmitted`;
  approval round trip inline; `§6.2` response-last invariant) — the server-side half of the
  inversion tui-crate.md §10 predicted, with a comment naming that section.
- Disconnect-mid-turn durability and EOF-drain tests promoted to the e2e level.
- Sweep for stale prose: transport.rs module doc, `approver.rs`'s `DenyingApprover` doc ("it
  is replaced by the interactive, transport-backed approver once `Approvals` is served" — now
  true, cite `ChannelApprover`), `Capabilities::v1_without_loop`'s long deadlock rationale
  (still correct for bare servers; add the §6.4 pointer), dispatch.rs §6.1 citations.
- Confirm the out-of-scope list stands: **no TUI changes in this plan** — client streaming
  render, approval UI, steer affordance, and the tui burst-test inversion belong to the
  follow-up client plan (tui-crate.md §10 lists exactly what to retire there).

**Done when:** `cargo test --workspace`, `cargo clippy --all-targets -- -D warnings`,
`python3 scripts/check_boundaries.py` all green; every §6.4 ruling has at least one test that
names it.

*(Recorded amendments, 2026-08-22, as built: the suite is
`crates/server/tests/streaming_e2e.rs` — the server-side e2e belongs to the crate whose
contract it pins, and the cli e2e suite already covers the same topology at its own layer.
Two tests: the full lifecycle (subscribe → mid-turn streaming → steer buffered through the
approval wait → the §6.4.6 `bash date` round trip with the tool REALLY running → interrupted
second turn with a strictly-increasing `ApprovalId` → deferred drain → clean EOF → zero-repair
resume) and the disconnect-mid-approval-wait durability test. Doc sweep landed in the same
change: spec §6.4 marked implemented, CLAUDE.md's capabilities paragraph rewritten (Task 9's
duty), tui-crate.md §4, §5.2, and §5.5's deferral table amended where they claimed
steering/approvals unreachable,
`DenyingApprover`'s and `v1_without_loop`'s docs updated with the §6.4 pointers, and the tui
coverage-checklist test's comment re-grounded (its set-equality assertion stays: the TUI
still emits nothing beyond the REPL list until the client plan adds the affordances).)*
