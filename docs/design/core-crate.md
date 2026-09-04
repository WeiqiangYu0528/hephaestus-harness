# `core` — Design Spec

The agent loop. The last major component, and the only crate that is allowed to *decide*
anything: every other crate is a vocabulary, a seam, or a mechanism, and `core` is the policy
that drives them.

Binding parent decisions: [docs/design.md](../design.md) 1.5 (own loop, written from scratch —
"the loop/steering/recovery machinery *is* the learning payload"), 2.3 (overlapped execution),
2.4 (steer/follow-up with paired synthetic results), 2.5 (one `ToolOrchestrator` choke point
with swappable policy), 2.7 (frozen system prompt; cache-prefix stability as an invariant with
break instrumentation), 3.4 (oversized-output eviction), 3.5 (parsed-bash allowlist), 4.3
(central error/retry taxonomy; every constant cites its incident).

Builds on all seven merged crates. Their invariants are preconditions here, not suggestions.
Contestable points: [§13 Open questions](#13-open-questions).

Status: spec, pre-implementation. Plan: [docs/plans/core-crate-plan.md](../plans/core-crate-plan.md).

---

## 1. Scope — and what v1 deliberately omits

`core` v1 owns: the turn/step state machine, overlapped tool dispatch, the tool orchestrator
(approve → sandbox → run → escalate) with the parsed-bash allowlist as its v1 policy, the
error/recovery taxonomy with real budgets, the eviction sequence, cache-break instrumentation,
metrics-as-events, system-prompt assembly, and the two steering channels.

**Not in v1, deliberately, each a separate pipeline after this one:**

| Omitted | Why | design.md |
|---|---|---|
| Compaction wiring | The `Shadow` mechanism, `SurfaceRange` legality, and `ReplaceAcrossOpenCall` all exist and are tested; what is missing is a *cut-point chooser*, which is a policy experiment needing measurement. v1 ships pruning-only per 3.2 and even that waits. | v1 item 9 |
| Replay runner | Needs a stable loop to replay *against*. Building it concurrently would measure a moving target. | v1 item 8 |
| Subagents, skills, memory, MCP, todo tool, TUI | Deferred experiments with written hypotheses. | docs/experiments |

Two consequences worth stating so they are not mistaken for oversights: **`Capability::Compaction`
stays `not_yet_served`** after this crate lands, and `core` appends no `Shadow` event except the
eviction `Supersede` of §7 — which is the same mechanism but a different decision.

**Two built subsystems ship un-wired to the live transport in v1: mid-turn Steering and
interactive Approvals.** `Server::handle` is synchronous — it runs a turn to completion
before returning, and the NDJSON transport reads the next client message only afterward
(server §6.1). A mid-turn `turn/steer` or an `approval/respond` therefore cannot reach a
running turn: the transport thread is inside `handle → run_turn`, not reading the socket.
This is a deadlock, not a patchable bug — the fix is the reader/writer-thread transport split
the design scheduled for the TUI phase (server §6.1, cli §10 Q3). So `TurnExecution` is
served; **`Steering` and `Approvals` stay `not_yet_served`** alongside `Compaction`. Task
6.5's `Approver` gate, the steering queues, and `skip_unstarted` are complete and tested —
only their live wiring waits.

---

## 2. Concurrency: threads, scoped, no runtime

> **Ruling: `std::thread::scope` per tool batch. No async runtime, anywhere.**

This is settled by facts on the ground rather than taste. `providers` transports over **`ureq`
(blocking)**, and `Provider::stream` hands back
`Box<dyn Iterator<Item = Result<ProviderEvent, ProviderError>> + 'a>` — a blocking, pull-based
iterator whose cancellation mechanism is `drop`. There is **zero async in the workspace** today.
Introducing `tokio` here would make it the largest dependency in the project, force `providers`
to be rewritten or wrapped, and buy nothing: the loop's concurrency requirement is "run N child
processes and file reads while one blocking iterator is being drained", which is exactly what
threads are for.

The enabling detail is that **`tools`' seams are already `Send + Sync`**
(`FsOperations: Send + Sync`, `ExecOperations: Send + Sync`), so a scoped thread can borrow
`&dyn FsOperations` from the step's stack frame without `Arc` or `'static` gymnastics:

```
main thread                          scoped tool threads
───────────                          ───────────────────
drain ProviderStream  ── spawn ──▶   tool.execute(&ctx, args)   (blocking)
  ToolCallParsed ─────────┘
  …more stream…                      …
  Finished                           ── mpsc ──▶ results
join scope ◀──────────────────────────────────────┘
```

One thread per in-flight tool call, bounded by the batch size the model produced. No pool, no
work-stealing: a batch is a handful of calls, and a pool would add a tuning constant with no
incident to size it (§9).

---

## 3. Seams — what `core` owns versus receives

`core` sits below `server` in the dependency graph (`server → core`), so it cannot call the
server. Everything it needs from above arrives as a trait it defines and `server` implements.

### 3.1 `EventSink` — the only way `core` writes

```rust
/// Appending is `server`'s to perform: it owns the single writer and the SQLite transaction.
/// `core` decides WHAT to append and never how it is stored.
pub trait EventSink {
    /// Mints the `Seq` and persists.
    fn append(&mut self, at: Timestamp, body: EventBody) -> Result<Seq, SinkError>;

    /// One transaction. Used wherever the log would otherwise be briefly inconsistent —
    /// the turn frame, a batch of synthetic results.
    ///
    /// ALL OR NOTHING: on `SinkError::Invariant` the log is left exactly as it was, with no
    /// prefix of drafts partially applied. The one exception is
    /// `SinkError::Storage { kind: Poisoned }`, where the in-memory log may be ahead of disk
    /// — that is what poisoning means. `core` must not continue the turn in that case; the
    /// session has to be reloaded to converge.
    fn append_batch(&mut self, drafts: &[(Timestamp, EventBody)]) -> Result<Vec<Seq>, SinkError>;

    /// The projection `providers::Provider::shape` consumes. `server` computes it from the
    /// log it just wrote, so `core` cannot desynchronize its view from the durable truth.
    fn context(&self) -> Result<ModelContext, SinkError>;

    /// Added 2026-09-02 (compaction-plan.md Task 7, [compaction.md](compaction.md) §4.5).
    /// The same projection, narrowed to `range` and re-headed with a caller-supplied
    /// system prompt: what the summarizer sends. See the note below — what it is *not* is
    /// the load-bearing half.
    fn summary_context(&self, range: SurfaceRange, prompt: SystemPrompt)
        -> Result<ModelContext, SinkError>;
}

**The fourth method, and what it is not (amended 2026-09-02, compaction-plan.md Task 7).**
`EventSink` was three methods — `append` / `append_batch` / `context` — for the whole of v1.
The summarizer needs a *narrowed* view of the log under a *different* system prompt, and
compaction.md §4.5 rules that this arrives as a second projection function over a real log
rather than as a `ModelContext` constructor (there is still no `ModelContext::new`, no
`Deserialize`, no field setter — plan Global Constraint 20).

**It returns a `ModelContext`, and that is the point.** `core` still cannot read a
`JournalEvent` through this seam, cannot see an unanswered call, cannot see a `Seq`, and cannot
see anything the surface projection hides. "Model-visible ⟺ logged" crosses the boundary
**exactly as narrowly as before**: one more function returning the same opaque projection type,
not a raw-event read. todo.md §5.4 asked in writing that the seam not be widened to raw events
when compaction landed; this is the answer, and the narrowness is the answer's substance. A
later capability that wants journal events through `EventSink` is asking for a different seam
and must argue for it on its own, not inherit this one's precedent.

`SystemPrompt` and `SurfaceRange` are both `events` types `core` already names, so the fourth
method adds no dependency and no vocabulary — the seam grew by one method and by nothing else,
which is the cost compaction.md §0.1 pre-registered as a prediction of its own rather than
hiding inside "no vocabulary".

/// Why not `AppendError`: that type is exclusively a vocabulary of log-invariant violations,
/// and the sink crosses a disk. The two failures want different responses and a shared
/// variant would lie about which happened.
#[derive(Clone, PartialEq, Debug)]
pub enum SinkError {
    /// `core` built an illegal event — a `core` BUG. Never retryable: the same append fails
    /// identically. Fail the turn loudly and diagnosably.
    Invariant(AppendError),
    /// The store could not persist. Environmental and terminal — and this is the EVENT store;
    /// the eviction side-car file (§7) fails separately and is never a `SinkError`. And —
    /// decisively — it means `core` cannot append ANYTHING, including an event describing the
    /// failure. So a storage failure is never logged and never enters the recovery ladder
    /// (§8.1): it is propagated to `server`, which still has a working protocol channel to
    /// report it on. Retrying a model call because the disk is full would spend money on a
    /// result that cannot be stored.
    Storage { kind: StorageFailure, detail: String },
}

/// Carried instead of `server`'s `StoreError` because `core` cannot name it — the dependency
/// runs `server -> core`. Two variants, because they imply different operator actions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StorageFailure {
    /// The in-memory log is ahead of disk after a failed commit. Reloading the session
    /// converges it (server spec §2.3).
    Poisoned,
    /// The store could not be read or written at all — disk full, IO error, a closed or
    /// unloaded session.
    Unavailable,
}
```

Three properties this buys, none of them achievable if `core` held an `EventLog` directly:

- Every `core` append is **persisted, and recorded for the subscriber fan-out**, through the
  same store as a client's `log/append`. The fan-out itself is not the sink's: `SessionStore`
  provides the transaction, and `Server::notify_subscribers` builds the outbound messages.
  The server-side adapter therefore **accumulates** what it appended, and `dispatch` drains
  that buffer after the turn and emits it **before** the response — preserving the ordering
  the streaming contract actually requires (server spec §6.2), namely that a subscriber never
  sees a response citing a `Seq` it has not been shown.

  The honest cost: turn notifications arrive in one burst when the turn ends, not as it runs.
  That is not a choice made here — `Server::handle` returns `Vec<ServerMessage>` and does not
  return until the turn completes, so nothing reaches the transport mid-turn wherever the
  buffer lives. Fixing it means passing an outbound closure into `handle`
  (`out: &mut dyn FnMut(ServerMessage)`), which preserves the purity that made the protocol
  testable without a socket. v1's only client cannot use mid-turn streaming anyway — the REPL
  is blocked reading a response, the limitation already recorded as cli spec §10 Q3 — so one
  redesign fixes both, in the TUI phase.
- `core` cannot bypass the sixteen append invariants, because it has no other writer.
- `context()` re-projects from the durable log rather than from a `core`-side cache, so the
  model's view and the stored truth cannot drift.

### 3.2 The other three seams

| Seam | Shape | Supplied by |
|---|---|---|
| Providers | `Vec<Box<dyn Provider>>`, indexed; rotation picks a different index | `server`/config |
| Tool operations | `&dyn FsOperations`, `&dyn ExecOperations` | `tools::ops::local` for fs; `core` **wraps** exec (§6.3) — where the sandbox enters |
| Approval | `trait Approver { fn request(&mut self, prompt: ApprovalPrompt) -> ApprovalDecision; }` | **v1: `DenyingApprover`** — every `Ask` denies without blocking, because interactive approval needs the transport split (§1). TUI phase: a server-side push that blocks on `approval/respond`. Core defines the trait and the consult; only the impl is swapped. |

**The dispatch seam is a compile-time hole, not a runtime injection point.** `Server` owns
`store`, `subs`, `handshaken`, `capabilities` — there is no field, trait object, or hook for
`core` today, and the five seam methods sit behind an `unreachable!` that the capability gate
guarantees. Plugging `core` in is therefore three deliberate edits, not a registration call:
add `hephaestus-core` back to `crates/server/Cargo.toml` (its `lib.rs` doc already says
"`hephaestus-core` returns once turn execution lands"), move the capabilities out of
`not_yet_served`, and replace the `unreachable!` arms with real dispatch that notifies
subscribers **before** returning the response.

**Provider rotation has a borrow shape worth naming.** `stream<'a>(&'a self, …)` ties the
stream's lifetime to the provider, so `core` holds `&providers[i]` for the duration of a
stream. Rotation is therefore only legal *after* the stream terminates — which is exactly when
it happens, since a rotation is a response to a terminal `Err`. Hold an index, re-borrow per
attempt; never try to swap providers mid-stream.

---

## 4. The turn/step state machine

Vocabulary is `events`': a **step** is one model request plus the tools it calls; a **turn** is
zero or more steps, opening before its first input is claimed and closing once nothing is owed.

```
turn/submit ──▶ TurnStarted { turn, trigger }
                  │
                  ├─▶ StepStarted { step: (turn, k) }
                  │     prelude: drain steer queue → UserMessage(s)
                  │     RequestStarted { prefix_digest, params_digest }
                  │     ── stream ── StreamDelta* ── ToolCallParsed* (speculative starts)
                  │     AssistantMessage { calls, stop_reason, source_deltas }
                  │     ToolCallDispatched* (buffered until now — §5)
                  │     approve → sandbox → run → evict → ToolResult*
                  │     StepEnded
                  │
                  ├─▶ more steps while stop_reason == ToolUse
                  │
                  └─▶ follow-up queue non-empty? → reopen with another step
                      else TurnEnded { turn, reason }
```

The inner loop runs while the last assistant message stopped for `ToolUse`; the outer loop
re-enters when `follow_up` drained non-empty — pi's two-level shape, chosen in design.md 2.4.

**The step loop's top now carries two seam calls, in a fixed order (amended 2026-09-02,
compaction-plan.md Task 8, [compaction.md](compaction.md) §2.6).** It had one: `TurnControls`'s
poll, the turn's single mid-flight boundary. The preventive compaction check is the second, and
it runs **after** the poll, immediately before the step budget and `StepStarted`:

```
loop head ──▶ 1. controls.poll()      steer / interrupt / disconnect
              2. compaction check     readiness → should_compact → run_compaction_pass
              3. step budget, StepStarted, prelude, request …
```

The order is not arbitrary and §2.6 gives the reason in both directions. **Compaction runs at
the poll's boundary** because that boundary is already the one place where the previous step's
tool results have all landed — a step with an unanswered call cannot be inside a legal cut
(§3.3) — so the unanswered set is honestly empty here rather than something to query.
**Compaction runs *after* the poll** because an `Interrupt` ends the turn at this same boundary,
and a turn that is about to end has nothing left for a compaction pass to buy back: polling
first is what stops a wasted re-projection on the one iteration that would discard it.

This is a **boundary seam**, not a new concurrency point: the pass is a blocking provider call
on this same thread inside this same loop (§4.7), which is why it can sit between two existing
statements at all.

`TurnEndReason` mapping is exhaustive and boring on purpose: `EndTurn`/`StopSequence` →
`Completed`; `MaxTokens` without tool calls → `Completed` (the model simply ran out of room);
step budget exhausted → `MaxSteps`; abort → `Aborted`; a terminal unrecovered error → `Error`.
`Interrupted` is never emitted here — it belongs to crash recovery alone (server spec §4.2),
and `core` emitting it would destroy the one signal that unambiguously means "the process
died".

---

## 5. Overlapped dispatch, and the ordering rule that constrains it

design.md 2.3 wants tool calls dispatched *as they finish parsing*. `events` causal rule 4 says
`ToolCallDispatched` must follow the `AssistantMessage` that declares the call. Both hold,
because **execution start and log append are separate acts**:

| Moment | What happens |
|---|---|
| `ProviderEvent::ToolCallParsed` | start the tool (if speculation-safe, §5.1); buffer a pending `ToolCallDispatched` |
| `ProviderEvent::Finished` | append `AssistantMessage` built from the `ToolCallParsed` calls **and nothing else** |
| immediately after | flush the buffered `ToolCallDispatched` events, in slot order |
| `ProviderEvent::ToolBatchInvalidated` | cancel every started tool; discard the buffer; §8.3 |

The buffer is small (one batch) and lives on the step's stack. This is the whole of
carry-forward 5, and it is why the events spec's rule 4 was worth arguing about: the log stays
causally sound while the wall clock still overlaps.

### 5.1 Speculation safety — a rule the carry-forwards did not ask for

Starting a tool before its `AssistantMessage` lands means starting it before we know the
message is valid. If the stream then ends at a length stop, `ToolBatchInvalidated` voids the
batch — and a speculatively-started **`write`, `edit`, or `bash` has already had its side
effect**, while the log will say the call was never dispatched. That is both a real mutation
the model never learned about and a false statement in the transcript.

> **Ruling: speculate only on side-effect-free tools.** `read`, `grep`, `glob` start on
> `ToolCallParsed`. `write`, `edit`, `bash` start after `AssistantMessage` lands.

This keeps 2.3's intent — the tools that benefit most from a head start are exactly the ones
that scan the filesystem, and `bash`'s own runtime dwarfs the few hundred milliseconds of
overlap it would gain — while making `TruncatedBatch` invalidation *harmless* rather than
merely *logged*. The classification is `core`'s policy (2.5), held as an explicit set rather
than a name-matching heuristic, and §13 Q2 records the case for pushing it into `tools` as a
`Tool::side_effect_free()` declaration instead.

Speculation is gated. A side-effect-free tool starts on `ToolCallParsed` **only if
`policy.decide` returns `Allow`**; `Ask`/`Deny` defer the call to the post-`AssistantMessage`
batch. So the full rule is *speculate iff side-effect-free **and** policy-allows*, which keeps
a swapped-in policy's `Deny` on a read from being silently bypassed and never blocks the
stream drain on a human approval.

---

## 6. The `ToolOrchestrator`

design.md 2.5's single choke point. Every tool call passes through it; there is no other path
from a parsed call to a running process.

```
        ┌── policy.decide(call) ────────────────────────────────┐
        │   Allow            → run                              │
call ──▶│   Ask              → Approver::request → Allow | Deny  │──▶ sandbox ──▶ run ──▶ evict
        │   Deny{reason}     → ToolResult Synthetic{Denied}     │
        └───────────────────────────────────────────────────────┘
```

The gate runs inside `run_step`, per call, before any child process — it is a separate act
from `SandboxedExec`, which only *confines* a call it is already told to run. v1's policy is
`bash` → the parsed allowlist (§6.2); `read`/`grep`/`glob`/`write`/`edit` → `Allow`. That is
deliberate, not a gap: `bash` is the sole arbitrary-execution vector, the destructive shell
cases are caught by §6.2's redirection/allowlist rules, and a `write` tool confined to cwd is
the coding agent's purpose. Per-write gating is the blast-radius experiment.

`Ask` consults the `Approver` and appends `ApprovalRequested` then `ApprovalDecided`;
`AllowOnce`/`AllowAlways` run, `Deny`/`TimedOut`/`Cancelled` become
`Synthetic{Denied|ApprovalTimeout|Aborted}`. A policy `Deny` appends the `Synthetic{Denied}`
result directly, with no `ApprovalRequested` — nothing was asked.

*Amended 2026-09-03 (mcp-plan.md Task 17, Amendment 3), [mcp.md](mcp.md) §6.5.* This paragraph
read "`AllowAlways` does not persist a rule in v1; a rule store is a deferred stateful-policy
experiment", and `crates/core/src/orchestrator.rs` carried the same sentence as a comment. It is
superseded: `AllowAlways` calls `Policy::remember(call, cwd)` — a defaulted no-op trait method
(§6.1), overridden today only where MCP approvals are wired. Global Constraint 18 is unweakened
and the argument is worth restating rather than assuming: `remember` runs strictly after a
decision that was already `Proceed`, and its return type is `()`, so the set of
`(policy, approver)` outcomes reaching `Proceed` is byte-identical before and after. What changes
is only what the NEXT call's `decide` says, which is `Policy`'s own business by design.md 2.5's
framing. The first rule store is `server`-owned, not `core`-owned — mcp.md §6.4's `0600`
`$HEPH_STATE_DIR/mcp-approvals.json`, reached through `PinningPolicy`
(`crates/server/src/mcp_pins.rs`) wrapping `AllowlistPolicy`, because the write half needs a store
`core`'s read-only `McpApprovals` seam does not expose. `AllowlistPolicy::remember` in this crate
is therefore still a no-op, and `NoAsk::remember` is an **explicit** no-op with its own argument
(subagents.md §12.1: pins flow down, never up). Recorded as a standing follow-up in mcp.md §13.2
rather than presented as finished.

**v1's served path uses a `DenyingApprover`.** Interactive approval needs the transport split
(§1), so the live server supplies an approver whose `request` returns `Deny` without
blocking. v1's policy `Ask`s for non-allowlisted or unparseable `bash` — common — and each
becomes `ApprovalRequested → ApprovalDecided{Deny} → Synthetic{Denied}`, the command never
running. This is **fail-safe and strengthens GC18**: nothing unapproved runs, and an
un-approvable command is denied rather than prompted. The interactive approver replaces it
when Approvals is served; the gate is fully live now.

### 6.1 The policy seam

```rust
/// Swappable per design.md 2.5. v1 ships `AllowlistPolicy`; the deferred experiments
/// (blast-radius classifier, reviewer model) are alternative impls, not forks of the loop.
pub trait Policy {
    fn decide(&self, call: &ToolCallRef, cwd: &Path) -> PolicyDecision;

    /// Record that this call was approved with `AllowAlways`, so a later `decide` may answer
    /// differently. Defaulted to a no-op (mcp.md §6.5, amendment above): every policy that
    /// has no rule store inherits the v1 behaviour unchanged, and `remember` is called
    /// strictly AFTER a decision that already reached `Proceed`, never as part of making one.
    fn remember(&self, _call: &ToolCallRef, _cwd: &Path) {}
}

pub enum PolicyDecision {
    Allow,
    Ask { summary: String },
    Deny { reason: String },
}
```

`Deny` never reaches the model as a tool failure — it becomes
`ToolOutcome::Synthetic { reason: Denied, .. }`, because the tool did not run. That distinction
is `tools`' own: `ToolFailure` can only be built with the three constructors for things that
happen *inside* a tool, and `SandboxDenied`/`ApprovalDenied`/every `Synthetic` reason are
documented there as belonging to `core`.

Every `Allow` this seam grants is decided from a call's parsed **structure**, never from its
name or raw string form alone — §6.2 is where that discipline is load-bearing for `bash`, the
one tool whose arguments are themselves a language.

### 6.2 The parsed-bash allowlist (design.md 3.5) — allowlist over structure, not names

**Amended by the Task 4 review (2026-08-17): a name-only allowlist is a name-set wearing a
parse tree's clothes.** The first implementation of this section allowlisted `bash` calls by
collecting the *set of program names* a command line invokes and checking each against a fixed
list. Task 4's review found three CRITICAL bypasses that a name-only check cannot see, because
each hides in parse-tree structure the name set deliberately discards: `env rm -rf /`
(`env` is an arbitrary executor, not a program with a bounded effect — allowlisting its *name*
allowlists everything it might run); `PATH=. cat x` (a leading assignment rebinds what `cat`
*means* before it runs, so allowlisting the name `cat` says nothing about which binary
executes); and `echo pwned > src/main.rs` (a write redirection is a shell construct sitting
beside the command, invisible to a check that only ever looks at the command's name). A fourth
finding, `rg --pre /tmp/evil.sh foo`, showed the same hole in the v1 allowlist's own
illustrative membership: `rg` executes an arbitrary preprocessor via `--pre`, so even a program
this section names explicitly is unsound to allowlist by name alone.

The fix is **not** a denylist of dangerous names or dangerous flags layered on top — design.md
3.5 exists precisely because a blocklist is a treadmill (today's `rm`, tomorrow's `env`, the day
after's next arbitrary executor no one has thought of yet). The fix is to make the allowlist
check the same structural facts a human reviewer would: what does this command line assign, what
does it redirect, and what, exactly, unambiguously, does it name.

Concretely, the parse walk now yields one `Command` per `command` node, not one bare name:

```rust
pub struct Command {
    /// `None` when the command name is not a clean literal (an expansion, a substitution, a
    /// concatenation) — the same resolution discipline §6.2's original text already applied to
    /// names, now load-bearing for the decision itself rather than merely descriptive.
    pub name: Option<String>,
    /// Every argument, resolved with that same discipline. An argument that does not resolve to
    /// a clean literal forces `opaque` on the whole command — a subcommand rule (below) cannot
    /// trust an argument it cannot read.
    pub args: Vec<String>,
    /// A `NAME=value` (or several) preceding the command name in the same parse-tree `command`
    /// node — structurally what `PATH=. cat x` is, not a name to pattern-match for.
    pub has_assignment_prefix: bool,
    /// A `>`, `>>`, `&>`, `&>>`, `>|` redirection, OR a `>&FILE` form (bash's documented synonym
    /// for `>FILE 2>&1` whenever the operand is not a digit sequence — see below), reachable
    /// from this command. Never set by `<`, `<&`, `<<<`, or `>&` with a numeric fd operand
    /// (`2>&1`) or no operand at all (`>&-`): those move bytes into the process, or duplicate/
    /// close a descriptor, never write a file.
    pub has_write_redirection: bool,
    /// The name, an argument, or anything else about this command failed to resolve as a clean
    /// literal. An opaque command can never be `Allow`, by construction.
    pub opaque: bool,
}

/// Every command a bash line invokes, from the PARSE TREE, never the raw string. Supersedes the
/// name-only `programs_invoked` this section originally specified.
pub fn commands_invoked(command: &str) -> Option<Vec<Command>>;
```

`AllowlistPolicy::decide` allows a line only when **every** `Command` in it clears all five
gates: not opaque, no assignment prefix, no write redirection, a clean literal name that is on
the allowlist, and — for a program with a subcommand rule (`git`, `cargo`) — a first argument
that is itself a literal, on that program's allowed-subcommand list, and not itself a flag (so
`git -c core.sshCommand=evil status` cannot slip a global flag in ahead of the subcommand and
still read as `git status`). Any command that fails any gate forces `Ask` for the **whole**
line, matching the existing mixed-command rule. This is a strictly narrower relation than the
old name-only check on every input: nothing that used to `Ask` starts `Allow`-ing, and every
sound `Allow` (`ls`, `cat f`, `git status`, `cargo test`) still holds.

`AllowlistPolicy::v1()` **drops `rg` and `env`** from the allowlist: `rg` because `--pre`
executes an arbitrary preprocessor (finding I1, and search is the `grep` tool's job, not
`bash`'s, so losing `rg` from the allowlist costs nothing `grep` doesn't already cover); `env`
because it is not a program with a bounded effect at all — it is a general-purpose executor,
and no set of structural checks on *its* argument list closes that hole without reimplementing
`env`'s own argument grammar. `git` and `cargo` gain the subcommand rule described above
(`status`/`diff`/`log` and `check`/`test`/`build` respectively) rather than staying excluded
wholesale, which resolves the git/cargo scope gap the Task 4 review flagged: the block was
never that subcommand awareness was impossible, only that `programs_invoked`'s name-only
signature couldn't carry it.

The rest of §6.2's original claim stands unchanged: a command that fails to parse is `Ask`,
never `Allow`, and the v1 allowlist remains small and read-mostly — a starting point for the
permission-policy experiments, not a claim to completeness.

**Amended again by round 2 of the adversarial review (2026-08-18): `>&` is conditionally a write,
and three allowlisted programs had unaudited state-mutating forms.** Round 1 above stated `>&`
was a read/dup form alongside `<`/`<&`/`2>&1` — that was wrong, and round 2's review proved it by
execution: `echo pwned >& src/main.rs` truncated a real `src/main.rs` to `"pwned"` while
`decide()` returned `Allow`, because `file_redirect_is_write` keyed on the operator token alone.
bash defines `n>&word` as a synonym for `n>word 2>&1` whenever `word` is not a digit sequence (or
`-`) — a real, TRUNCATING write — and only degrades to a benign fd-duplication when `word` *is*
a bare digit sequence (`2>&1`) or absent entirely (`>&-`). The parse tree already carries this
distinction on the `file_redirect`'s `destination` field child (a `number` node for the fd case,
anything else for a filename), so the fix is structural, not a new string check: `>&`'s
operand kind, not just its operator token, now gates `has_write_redirection`.

The same review round found `hostname`, `date`, and `file` — three programs round 1's v1
allowlist carried forward unaudited from the original, pre-structural allowlist — each have a
state-mutating form the allowlist's own soundness argument requires NOT to exist: `hostname NAME`
sets the system hostname from a bare positional (no flag needed at all); `date -s`/`--set=` sets
the system clock; `file -C`/`--compile` writes a compiled `.mgc` magic file. `allowed`-list
membership carries zero argument scrutiny by design (that scrutiny is what the subcommand rule
above exists for, and none of these three fits that shape — they're flags or bare positionals,
not a first-word subcommand), so a program belongs in `allowed` only when NO flag or positional
gives it a mutating or code-executing form — exactly Task 4 review C1's test, now applied
retroactively to the whole list rather than only to the two findings that prompted it. All three
are dropped; every remaining program in `v1()`'s `allowed` set was re-audited against that same
question and found to have no such form.

### 6.3 Sandbox composition

`tools` already ships `LocalFsOperations` and `LocalExecOperations`, so `core` implements
neither from scratch. What it adds is **confinement**, as a decorator:

```rust
/// Wraps `LocalExecOperations`. `confine()` rewrites the argv; the inner ops runs it.
/// This is the only place a tool's child process acquires a sandbox, which is what makes
/// design.md 2.5's "one choke point" true of processes and not just of policy.
pub struct SandboxedExec { inner: LocalExecOperations, policy: SandboxPolicy }
impl ExecOperations for SandboxedExec { /* confine → into_parts → inner.run */ }
```

The decorator shape matters: `bash` reaches `ExecOperations` through `ToolContext` at call
time, so a tool cannot obtain an unconfined runner even by accident — there is no unwrapped
`LocalExecOperations` anywhere in a session's object graph.

`core` builds the `SandboxPolicy` and is the only crate that can, because `SandboxPolicy::new`
takes owned `PathBuf`s and canonicalizes them:

```rust
SandboxPolicy::new([session_cwd.to_path_buf(), std::env::temp_dir()])
```

**Workspace cwd plus `TMPDIR` at minimum.** `TMPDIR` is not a convenience: build tools,
compilers, and test harnesses write there constantly, and a sandbox that denies it turns
`cargo test` into a confusing failure rather than a policy decision. Canonicalization matters
here — on macOS `/tmp` resolves to `/private/tmp`, and `SandboxPolicy::new` handles it.

Two honesty properties `core` inherits and must not launder:

- **`Enforcement` cannot be forged.** `Full` and `Partial` are variant-level
  `#[non_exhaustive]`, so `core` literally cannot construct a claim that something was
  sandboxed. It can only receive one from `confine()` and record it. `Unenforced` *is*
  constructible, deliberately, so `core` can exercise its unenforced path on a dev machine.
- **`ConfinedCommand` has no argv-only accessor.** `into_parts()` hands back
  `(Vec<String>, Enforcement)` together, so the label cannot be dropped on the floor. `core`
  records it on the `ToolCallDispatched` event and in `ErrorSource::Sandbox { label }`.

A `sandbox-exec` runner failure is distinguished from a policy denial by
`RUNNER_ERROR_PREFIX` on stderr plus exit 65. **The prefix check is known-incomplete**: the
sandbox lane recorded that it misses the exit-64 usage signature. `core` therefore treats
*either* exit 64 or 65 with the prefix as a runner failure, and §13 Q4 records the residue.

---

## 7. The eviction sequence, and the §12 Q5 ruling

`tools` spec §7 specifies seven steps for `core` to run; they are reproduced in the plan
verbatim. The load-bearing ordering facts: the full `ToolResult` is appended **before** the
size check (3.4 requires the full output in the log — eviction is a projection concern, not a
storage one), and the `Shadow` replacement carries neither `call` nor an error flag because the
projection inherits both from the node it supersedes, so an oversized *failing* build still
reads as an error.

**This sequence now has a second caller (amended 2026-09-02, compaction-plan.md Task 6,
[compaction.md](compaction.md) §4.2).** Compaction's pruning tier is this sequence applied by
**age** instead of by **size**: same `Supersede`, same preview, same `Seq` pointer at the full
body, same `ShadowCause` family. Step 4's preview builder was factored out to
`crate::eviction::build_preview` and the pruning tier calls it — one builder, two callers, on
purpose.

**The two must not diverge**, and the reason is a user-visible one rather than a tidiness one: a
human reading a projected transcript sees pruned bodies and evicted bodies side by side, and if
the two rendered differently the difference would read as a difference in *what happened to the
content* rather than in *why*. It is also the only thing keeping compaction.md §12 Q6 a single
question: "can the model get pruned content back" and "can it get evicted content back" have the
same answer only while the two previews point at a `Seq` the same way. A change to
`build_preview` is a change to both tiers; a task that wants one shape for pruning and another
for eviction is proposing a second vocabulary and must say so.

> **Step 4's write is non-fatal, and this is the one place the distinction matters.** Steps 2
> and 7 append to the event store; a failure there is a genuine `SinkError::Storage` (§8.1) —
> the log is compromised, abort. Step 4 writes a side-car preview file to
> `SessionConfig::eviction_dir`, which may sit on a different volume than the database. Its
> failure means only that the preview optimization cannot run — and by step 2 the **full result
> is already durably in the log** (3.4). So `record_result` catches an `io::Error` from steps
> 4–6, skips steps 5–7 (no `Shadow` is appended, so nothing ever references the missing file),
> and returns the step-2 `Seq`; the full body projects inline for the rest of the turn. With no
> compaction in v1 (§1) that is the same body that would have sat on disk anyway — the model
> just sees more of it. Aborting a turn whose result is already safe, because a side-car on a
> full volume could not be written, would be the tail wagging the dog.
>
> The degradation is **logged, never silent**: `core` appends
> `RecoveryApplied { recovery: FallBack, detail }`, `detail` naming the eviction directory and
> the `io::Error` — the shape §8.5 uses for a reduced request. An eviction-file failure is
> therefore **never a `SinkError`**; `SinkError` from `record_result` means the event store
> failed and nothing else, which keeps §8.1's "core cannot append anything" premise true
> wherever that error appears.

### The ruling on tools §12 Q5

> **Exit (a): carry structure through the seam.** `Tool::execute` returns
> `ToolOutput { body: String, eviction_hint: Option<serde_json::Value> }`, and
> `Tool::evicted_body` receives the hint.

`grep` currently recovers per-file match counts by **parsing its own rendered output** — a
grammar that is ambiguous once a path contains a colon-digits-colon run, with three documented
residual families (R1, R3, and the base `notes:1:draft.txt` case) that three review rounds
hardened but could not eliminate. The defect class only closes by removing the parse.

Of the two exits the tools lane recorded, (b) — derive the preview from count mode's
`path:N` rendering — still parses text, just a less ambiguous grammar, and would require
re-running the search on the eviction path. Exit (a) removes parsing entirely: `execute`
already computed `Vec<FileHit>`; it serializes what it has, and the same tool deserializes it.
Because the producer and consumer are the same tool, the encoding is *private* — there is no
shared grammar to get ambiguous, and `serde_json::Value` handles any path byte-exactly.

Why the return type rather than the alternatives considered: a `RefCell` slot on `ToolContext`
would work and is a smaller diff, but it is a side channel whose failure modes (a stale hint
from a previous call, a tool forgetting to clear it) are exactly the class this project keeps
ruling against. The trait stays object-safe either way, so object-safety does not force the
side channel; only diff size argued for it, and that is not a design argument.

This is a `tools` amendment, landing as this plan's Task 1 — the same prerequisite shape as
cli's Task 1 (server fixes) and events' Tasks 7–10.

---

## 8. Errors, recovery, and the three provider anomalies

### 8.1 The taxonomy

`providers::classify` produces an `ErrorClass`; `core` maps class → `Recovery` and is the only
crate that may. `ProviderError::into_harness_error(recovery)` *requires* the recovery argument
and there is deliberately no `From` impl — so an error cannot be logged until `core` has
decided what it did about it.

| `ErrorClass` | v1 `Recovery` | Note |
|---|---|---|
| `RateLimit`, `Overloaded`, `Timeout`, `Transport` | `Retry` → `Rotate` → `FallBack` → `Abort` | ladder, budget below |
| `Auth` | `Rotate` (a different credential may work), then `Abort` | never retried in place |
| `ContextOverflow` | `Compress` at attempt 1, then `Abort` (amended 2026-09-02) | §1, and below |
| `InvalidRequest`, `ProviderRefusal` | `Abort` | retrying a malformed request just spends money |
| `ToolFailure`, `SandboxDenied`, `ApprovalDenied` | not provider errors; they become tool results | §6 |
| `Internal` | `Abort` | |
| `SinkError::Storage` | **not in the ladder** — abort the turn, propagate to `server`. Core cannot log it (§3.1), and retrying a model call because the disk is full spends money on an unstorable result. | |

`ContextOverflow → Abort` was an honest v1 admission rather than a design choice: the recovery
that belongs there is compaction, compaction was deferred, and pretending otherwise would mean
silently dropping history. The error message said so.

***Amended 2026-09-02 (compaction-plan.md Task 8, [compaction.md](compaction.md) §2.5): the
ladder grows a rung, and `Abort` stays reachable.*** `ContextOverflow` now maps to `Compress`
on **attempt 1 only**, then `Abort`. The `Compress` arm runs a compaction pass from
`run_step_with_recovery` — the same step loop, the same thread, the same call stack, the turn's
own `Provider` — and then re-issues the very request that overflowed; the attempt-1 cap is what
makes an unhelpful compaction cost one wasted pass rather than a loop, since the attempt counter
is monotonic across the step (next paragraph) and a second overflow therefore lands on `Abort`.

**This is a scope addition beyond the maintainer's M1/M2 rulings**, recorded as such rather than
folded in: M1 and M2 ruled on *which tiers ship*, not on a second trigger. It is justified by the
dispatch path and by nothing else — the reactive pass runs where an ordinary step already runs,
so it introduces no thread (Global Constraint 1), no second provider, and no new seam.

`CONTEXT_OVERFLOW_ABORT_DETAIL` (`crates/core/src/recovery.rs`) is **kept**, not deleted, and
rewritten: the `Abort` arm is still reachable — after a `Compress` that did not free enough, and
in a session whose `Readiness` is not `Ready` at all (no configured context window, so the
preventive trigger is unavailable and the reactive one has nothing to measure against). A
diagnostic that names *that* is more useful than one claiming compaction does not exist.

The attempt counter is **monotonic across the whole step**: a `Rotate` or `FallBack` advances
to the next rung, it never resets the count. Resetting makes `Abort` unreachable and loops a
persistent transient or `Auth` error forever — which is also why a faithful ladder test could
not terminate until the reset was removed.

### 8.2 Budgets, and the AGENTS.md rule with no incidents yet

AGENTS.md: *"every retry budget or timeout constant carries a comment naming the concrete
failure that motivated it. No unexplained magic numbers."* This project has shipped nothing, so
it has no incidents. The rule still binds, and the honest reading is:

> **Every constant cites either a measured local observation or a named peer harness's
> documented default, with a file reference. A constant with neither provenance is a defect.**

| Constant | Value | Provenance |
|---|---|---|
| `MAX_ATTEMPTS_PER_STEP` | 3 | pi's agent-level retry default (`AgentSession._prepareRetry`, 3 retries); dsh uses 2, opencode 5 — the middle of three independent choices |
| `RETRY_BASE_DELAY` | 2 s, ×2, jitter | pi and opencode both chose 2 s base with exponential backoff |
| `RETRY_MAX_DELAY` | 30 s | opencode's cap for header-less backoff |
| `EXEC_TIMEOUT` | 120 s | **measured locally**: the tools lane found `cmd &` consumes the *full* budget before reporting `Exited{0}` (203 ms observed at a 200 ms budget), so this constant directly sizes that worst case — see §13 Q3 |
| `MAX_STEPS_PER_TURN` | 50 | no provenance; a stop-the-bleeding bound, flagged as such |

A provider-supplied `retry_after_ms` **always wins** over the computed backoff — it is data,
not a tuned constant. Honoring it is why `retry_after_ms` exists in `providers`.

### 8.3 `ToolBatchInvalidated` → `TruncatedBatch`

Carry-forward 1, and the reason `SyntheticReason::TruncatedBatch` shipped in events. On
`ProviderEvent::ToolBatchInvalidated { reason: LengthStop }`:

1. Cancel every speculatively-started tool (drop the scope; all of them are side-effect-free by
   §5.1, so cancellation is clean).
2. Append the `AssistantMessage` — it still happened, with `stop_reason: MaxTokens` and its
   declared `calls`.
3. For **every** declared call, append `ToolCallSkipped { reason: TruncatedBatch }` then
   `ToolResult { outcome: Synthetic { TruncatedBatch, .. } }` at its declared slot.
4. The provider contract guarantees exactly one `Finished` follows, so the step closes
   normally.

Naming the *batch* rather than the arguments is what makes step 3 honest for the calls whose
arguments were complete — the reasoning recorded in events §3.1.

### 8.4 The empty-200 divergence

> **Ruling: normalize to `ErrorClass::Transport`, and retry it on the transport ladder.**

Providers spec §9.6 item 7: an empty or keepalive-only 200 surfaces as `Err(Transport)` on
Anthropic but as `Ok(Finished { EndTurn, usage: None, cache.unreported })` on OpenAI. `core`
must handle "the model said nothing, politely".

Detection is dialect-independent and happens **inside `run_step`'s `Finished` handling**: a
`Finished` whose message produced zero content blocks and zero tool calls is not returned as
`StepOutcome { EndTurn }` but raised as `StepError::Provider` carrying a `core`-synthesized
`ErrorClass::Transport`. Past that raise the OpenAI empty-200 and the Anthropic
`Err(Transport)` are the **same code path** — the §8.1 ladder retries both, against the same
`MAX_ATTEMPTS_PER_STEP` budget, because an empty response is a transient. This is the
normalization done at the consumer, so no dialect is taught to lie and `turn.rs` gains no
second retry-decision site. `is_empty_response` is that check and has no other caller. A
genuinely terminal empty response is therefore retried and then aborts with a clear error —
the honest outcome for a model that repeatedly says nothing, and the accepted cost of not
silently succeeding on a broken transport. dsh's precedent is an explicit `EMPTY_RESPONSE`
retry class; §13 Q1 records the case for adding one to `ErrorClass` rather than reusing
`Transport`.

### 8.5 `ShapedRequest::diagnostics`

Carry-forward 2. `shape()` may silently drop thinking blocks (unsigned, or unsupported by the
dialect). `ShapingDiagnostics::detail()` returns `None` when clean, so the call site is:

```rust
if let Some(detail) = shaped.diagnostics.detail() {
    sink.append(now, journal(RecoveryApplied { recovery: Recovery::FallBack, detail }))?;
}
```

`FallBack` because the request went out in a reduced form rather than failing — the model got a
degraded prefix, and a session where that happened silently would be one where cache-break
attribution and transcript fidelity both quietly lie.

---

## 9. Cache instrumentation and metrics

Carry-forward 4, and the operational half of design.md 2.7's invariant.

`core` holds `Option<PrefixWitness>` in session state across requests. Per request:

```rust
let shaped = provider.shape(&ctx, &params)?;                       // carries the new witness
// … stream …
let reason = attribute_cache_break(
    previous_witness.as_ref(), &shaped.witness, observed, after_transport_retry,
);
sink.append(now, journal(Metric { sample: CachePrefix {
    hit: observed.hit, prefix_digest: shaped.witness.prefix_digest(), break_reason: reason,
}}))?;
previous_witness = Some(shaped.witness);
```

`after_transport_retry` is **`core`'s fact and nobody else's** — the wire cannot know it. It is
true when this attempt follows a transport-class retry of the same logical request, and getting
it wrong misattributes a genuine `TtlExpired` to a retry or vice versa.

Other metrics: `Tokens` from `Finished { usage }` — and **when `usage` is `None`, emit nothing
rather than zeros**, because a zeroed token count is indistinguishable from a free request in
any later analysis. `Latency` for `TimeToFirstToken`, `Request` and `TurnTotal`.

*Amended 2026-09-04 — observability.md §12 Amendment 9, observability-plan.md Task 10.* The
sentence above read "`Latency` for `TimeToFirstToken`, `Request`, `ToolExecution`, `TurnTotal`",
and observability.md §3.3 falsifies it twice over. **(1) `LatencyPhase::ToolExecution` is dropped from
the list: it has zero construction sites** outside its own enum definition
(`crates/events/src/metrics.rs`) — the arm is declared and never appended by any production path,
so listing it here described a measurement that does not exist. See §13 Q9. **(2) `Request` is kept
but does not mean what its name says: it measures the whole step, not one provider request.**
`crates/core/src/step.rs` takes `started_at` before the stream but the matching `finished_at`
**after** the `if !invalidated { … }` block — which runs `orchestrator::gate` (blocking on the
human `Approver`), `dispatch::join_and_record`/`run_delegated` for every call, the `unresolved`
fallbacks, and the whole `PostToolUse` hook loop. So `Latency{Request}.ms` contains every tool
call's execution time, every approval wait and every hook in that step. A consumer that wants the
model interval derives it from `[RequestStarted.at, AssistantMessage.at]` and the first
`StreamDelta`, both of which are exact and both already in the log; the trace tab
([observability.md](observability.md) §3.2) does exactly that and renders `Latency{Request}` under a
name that says "step". **The cheapest honest repair — move the `finished_at`/`Latency{Request}`
append to immediately after the `AssistantMessage` append, before the tool batch: one statement
moved, `SCHEMA_VERSION` +0, `PROTOCOL_VERSION` +0 — is recorded and deliberately not taken here**,
because observability.md §7's whole claim is that `crates/core` changes by zero lines from that
item. It is `core`'s change to make. The matching docstring on `LatencyPhase::Request` was corrected
in the same edit; **the append was not moved**.

---

## 10. The system prompt and the `Preamble`

design.md 2.7: minimal, layered, **frozen at session start**; all dynamic content enters as
append-only user messages.

`core` authors exactly one `Preamble` per session, at session start, carrying the assembled
system prompt and `tools::snapshots()`. Its unshadowability is structural (events §2.1 note 3),
and the append checks make a second one impossible, so "frozen" is enforced rather than
promised.

Layers, in order: harness identity → project instructions (the precedence chain of
[memory.md](memory.md) §2, per 3.8) → memory ([memory.md](memory.md) §5.2) →
`tools::prompt_section()`. The two middle layers are passed as one `PromptLayers` struct rather
than as two adjacent `Option<&str>` parameters, so a transposed call site is a type error.
**Both** are read once at session start, into the preamble (§13 Q5, now covering two files
rather than one).

One line of the prompt is owed to the tools lane: **guidance steering the model away from bare
`cmd &`**, which consumes the full `EXEC_TIMEOUT` before reporting success (carry-forward 9).
Prompt guidance is the cheap fix; the expensive one is process groups, which the lane measured
as out of reach.

**`cli` stops fabricating a `Preamble` the day this lands** — my own carry-forward from the cli
pass, now due (cli spec §9).

---

## 11. Steering

design.md 2.4, pi's two channels. Both queues live in `core`; `server` enqueues from
`turn/steer`.

| Channel | Drained | Becomes |
|---|---|---|
| `steer` | at the next tool-batch boundary, before the next model request | `UserMessage { origin: Steer }` in the next step's prelude |
| `follow_up` | only when the agent would otherwise stop | reopens the turn with a new step |

Drain modes `All` and `OneAtATime` (default), per 2.4.

**The rule that makes steering safe**: when a steer message arrives mid-batch, every
*unstarted* call in that batch is skipped, and every skipped call gets
`ToolCallSkipped { SteeredAway }` plus a paired
`ToolResult { Synthetic { SteeredAway, "Skipped due to a queued user message." } }` at its
declared slot. Started calls run to completion. This is openclaw's rule and the events spec's
§9.2 worked example — the transcript stays structurally paired, so the provider accepts it and
the prefix cache survives.

`SteeringEnqueued` carries the content durably (so a crash between enqueue and drain loses
nothing) and `SteeringDrained { into }` links it to the `UserMessage` it became.

Both queues and `skip_unstarted` are built and tested, but v1 does not wire mid-turn steering
to the live transport — a `turn/steer` arriving during a synchronous `handle` cannot be read
until the turn ends (§1). Draining within a turn `core` drives works; live mid-turn steer is
TUI-phase, and `Steering` stays `not_yet_served`.

---

## 12. Worked example — one turn, two tools, a steer, an eviction

Operator submits "fix the failing test". The model calls `read` (slot 0) and `bash` (slot 1);
`bash` needs approval, produces 3.1 MB, and a steer lands while it runs.

| Seq | Event | Note |
|---|---|---|
| 12 | `TurnStarted { turn 0, UserInput }` | |
| 13 | `StepStarted { (0,0) }` | opens before anything carrying its `StepId` |
| 14 | `UserMessage { (0,0)/Prelude/0, Human }` | |
| 15 | `RequestStarted { prefix_digest "a1…" }` | |
| 16 | `Metric { CachePrefix { hit: false, FirstRequest } }` | first request of the session |
| 17–29 | `StreamDelta` ×13 | durable, never dropped |
| — | *(`ToolCallParsed` read@0 → **started**; bash@1 → held, mutating)* | §5.1 |
| 30 | `AssistantMessage { calls: [read#0, bash#1], ToolUse, source_deltas: 17..=29 }` | |
| 31 | `ToolCallDispatched { read, slot 0 }` | flushed buffer, slot order |
| 32 | `ToolCallDispatched { bash, slot 1 }` | bash starts **now** |
| 33 | `ApprovalRequested { bash, "cargo test" }` | |
| 34 | `ApprovalDecided { bash, AllowOnce }` | |
| 35 | `ToolResult { read, slot 0, Ok }` | finished first; surface key `(0,0)/Results/0` |
| 36 | `SteeringEnqueued { s1, Steer, OneAtATime }` | arrives mid-batch; nothing to skip — both calls started |
| 37 | `ToolResult { bash, slot 1, Ok { 3.1 MB } }` | **full body**, per 3.4 |
| 38 | `Shadow { Supersede { (0,0)/Results/1 }, ToolResult { preview }, OversizedOutput }` | §7 steps 3–7 |
| 39 | `Metric { Tokens { … } }` | |
| 40 | `StepEnded { (0,0) }` | |
| 41 | `StepStarted { (0,1) }` | |
| 42 | `UserMessage { (0,1)/Prelude/0, Steer }` | the drained steer |
| 43 | `SteeringDrained { s1, into: 42 }` | |

Three things to read off it. The results appear in **model order** despite `read` finishing
first, because surface keys come from slots, not arrival. The 3.1 MB body is in the log at seq
37 and invisible to the model from seq 38 — storage and projection genuinely separated. And the
steer became an ordinary user message in the *next* step's prelude, so the model sees a clean
transcript with no mid-batch interruption.

Had the stream ended at a length stop instead of `ToolUse`, seqs 31–38 would be replaced by
`ToolCallSkipped { TruncatedBatch }` + `ToolResult { Synthetic { TruncatedBatch } }` for both
slots — and because `read` was the only speculatively-started call, nothing would have been
mutated on the way (§5.1).

---

## 13. Open questions

**Q1 — Should `ErrorClass` gain `EmptyResponse`?**
§8.4 normalizes the empty-200 to `Transport`, which makes the retry ladder dialect-independent
without a schema bump. dsh models it as its own class and retries it on the same budget, which
is more precise for later analysis ("how often did the model return nothing?" is a real
question a replay runner would ask, and `Transport` buries it). Adding it is a
`SCHEMA_VERSION` bump — cheap now, and this is the last comfortable moment before logs
accumulate.

**Q2 — Speculation safety: `core` policy or a `Tool` declaration?**
§5.1 holds the side-effect-free set in `core`, which is defensible (2.5 makes `core` the policy
owner) but means adding a seventh tool requires remembering to classify it — a silent-default
failure. A `Tool::side_effect_free() -> bool` declaration would make it the tool author's
decision and impossible to forget, mirroring dsh's `isConcurrencySafe` opt-in. I kept it in
`core` for v1 to avoid a second `tools` amendment in the same pass as §7's, not because it is
the better home.

**Q3 — `EXEC_TIMEOUT` is sized by a pathology, not a workload.**
120 s is chosen so a backgrounded `cmd &` fails in bounded time, since the tools lane measured
that it consumes the entire budget. But that means the constant is set by the *worst* case
rather than by what a legitimate `cargo test` needs, and a slow test suite hitting 120 s is
indistinguishable from a hung daemon. Process groups would fix it properly; the lane recorded
them as out of reach.

**Q4 — The `sandbox-exec` runner-failure signature is incomplete.**
`RUNNER_ERROR_PREFIX` + exit 65 misses the exit-64 usage signature (sandbox lane). §6.3 widens
`core`'s check to 64-or-65, but that is a guess at a shape nobody has enumerated — a
mis-detected runner failure reads as a policy denial, which is the wrong story to tell a model
and a user.

**Q5 — Project instructions are read once, at session start.**
Simplest thing that satisfies 2.7 and 3.8, and it makes the preamble genuinely frozen. But an
`AGENTS.md` edited mid-session is invisible until a new session, where pi and dsh both re-inject
on change as user messages (dsh even re-arms when compaction shadows the injection). The
append-only-user-message mechanism exists and would work; this is a deliberate v1 omission, not
an oversight.

> *Upheld and extended 2026-09-01, [memory.md](memory.md) §2.7 and §5.3.* The same answer now
> covers two files rather than one: memory is also read once, at session start, and a write is
> visible only from the next session. That is not a compromise forced by the invariant — it is
> hermes' behaviour verbatim ("*writes hit disk immediately, but the prompt keeps the
> session-start snapshot, refreshing next session*", `reports/hermes-agent.md`), chosen because
> re-injecting a note the `Preamble` already carries would put the same text in context twice with
> the second copy silently authoritative. The chain makes the omission slightly costlier (more
> files can change) and slightly more defensible (a re-injection design must decide what "changed"
> means for a five-file merge, and none of the three obvious answers is obvious). Recorded as
> memory.md §8 Q7.

> *Cited a second time, and by a different subsystem, 2026-09-03 ([skills.md](skills.md) §4.5,
> skills-plan.md Task 18, Amendment 7).* **The blast radius of this Q is now two subsystems, not
> one, and a future reader reopening it should know that before they start.** skills.md §4.5
> leans on exactly this ruling for its own freeze: the skill **catalog** is authored once, at the
> session's first turn, and is never re-authored — a skill added mid-session is *invocable
> immediately* (invocation resolves against a fresh scan) but *invisible to the model* until the
> next session. Note the shape is not identical and the difference is the interesting part: the
> `Preamble` makes project instructions and memory frozen **structurally** (one `Preamble` per
> log, enforced by `AppendError`), whereas the catalog is an ordinary append-only `UserMessage`
> and is therefore frozen only **by policy** — nothing in the type system stops a second one
> being appended, and skills.md §4.5 chose not to append one anyway, for the cache-prefix reason
> this Q's own answer gives. That policy freeze is what `skill/list`'s two digest fields
> (`catalog_digest_at_session_start` vs. `catalog_digest_now`) exist to make visible rather than
> silent, and it is also why compaction can legally *re-append* the frozen text after shadowing
> it ([compaction.md](compaction.md) §8.3) — something no `Preamble` could ever do. Reopening
> "read once at session start" therefore means reopening it for **three** files and one catalog,
> under two different enforcement mechanisms. skills.md §12 Q7 (whether the frozen catalog needs
> a `skills/reload` escape hatch) is that reopening, scoped to the catalog half.

**Q6 — `MAX_STEPS_PER_TURN = 50` has no provenance.**
Every other constant in §8.2 cites a measured observation or a named peer default. This one is
a bound invented to stop an infinite tool loop, and it is flagged rather than dressed up. The
principled replacement is a loop *detector* (dsh's repeated-identical-action intervention,
openclaw's `ToolLoopIntervention`) rather than a step ceiling.

**Q7 — Eviction-skip is logged as `RecoveryApplied { FallBack }`.**
`FallBack` is the least-wrong of the five recoveries for "kept the result inline because the
side-car write failed," but it is a stretch — the result went out *larger*, not reduced. A
dedicated observability event (or a `MetricSample` variant) would read honestly. Not worth a
`SCHEMA_VERSION` bump in v1; recorded so the reuse is a decision, not drift.

**Q9 — Three declared instrumentation facts are constructed only in `crates/events`' own tests.**
*(Numbered 9 but placed here, beside Q7, rather than at the end: it is Q7's failure mode seen from
the other side — Q7 records an event **reused** for a fact it does not quite name, this one records
three names with **no** event behind them at all. Added 2026-09-04, observability.md §12 Amendment
6 and §3.3.)* Found by grepping the whole tree for each variant's construction outside
`#[cfg(test)]`:

| Declared | Where | Appended in production? | Cheapest honest repair |
|---|---|---|---|
| `JournalEvent::ToolCallFinished { call, duration_ms }` | `crates/events/src/journal.rs` | **No** — only `crates/events`' own `projection.rs`/`storage.rs` tests | **One `sink.append` in `core::eviction::record_result`**, beside the existing step-2 `ToolResult` append, carrying the measured duration. The variant already exists, so `SCHEMA_VERSION` **+0** and `PROTOCOL_VERSION` **+0**; `chat.ts`'s table already lists it as `"hidden"`. The single cheapest wire improvement available here |
| `LatencyPhase::ToolExecution` | `crates/events/src/metrics.rs` | **No** — the arm has zero construction sites outside its own definition | Subsumed by the row above. A second measurement of the same fact would be worse, not better — which is why §9's sentence now drops it rather than promising it |
| `JournalEvent::RequestFinished { step, stop_reason }` | `crates/events/src/journal.rs` | **No** — the one production request terminator is `RequestFailed` (`crates/core/src/turn.rs`). `crates/core/src/recovery.rs`'s occurrence is inside that file's own `#[cfg(test)] mod tests`, not a second production site | **None wanted.** `SurfaceEvent::AssistantMessage` is the honest end of a successful request, is exact, and carries `stop_reason` besides. Recorded so a future reader does not add the append believing a consumer needs it |

**Nothing is fixed here, deliberately.** The trace tab (gui.md §8 item 12) substitutes
`ToolResult.at − ToolCallDispatched.at` for the first two rows and states the substitution's two
signed errors on its own surface — a **lower bound** for the three speculation-safe tools
(`read`/`grep`/`glob`, whose execution starts before the dispatch is logged) and an **over-count**
across an approval wait. That substitution is one of exactly two pre-registered exceptions on
observability.md §0.1's list; the other is §9's `Latency{Request}` correction above. Both are
instrumentation findings about `core` that a client-side spec had no obligation to find, and both
are filed here rather than worked around silently. The consequence worth naming: **`core` today
declares a per-tool-call duration it never measures**, so no consumer — trace tab, TUI, or a future
eval harness — can have the exact figure until the one append lands.

**Q8 — `PrefixWitness` is turn-scoped in every production path, never session-scoped.**
`Agent::witness` (§9's cache instrumentation) is carried across the *steps* of one turn — that
part works and is what §9 measures — but `Agent::new` always starts it `None`, and both
production constructors (`server::dispatch_submit_turn`, one per `turn/submit`;
`server::delegate::TurnDelegate::run`, one per child turn) build a fresh `Agent` per turn. So a
session's SECOND turn never sees the first turn's witness, no matter what the provider's own
cache did. This is a **measured** gap, not a guess: the Skills experiment's cache measurement
(docs/experiments/README.md's Skills row, 2026-09-03) tried to observe a second turn reporting a
cache hit against the catalog `UserMessage` and could not — every second-turn cache-break
observed reports `break_reason: "first_request"`, because the witness that would let
`attribute_cache_break` compare against the *previous* turn's shape simply does not exist yet at
that point. It predates skills, and no provider choice changes it. **Not restructured here**:
fixing it means deciding where a cross-turn witness lives and who re-injects it into a freshly
built `Agent` — `core` holds no state between `Agent` values today (Global Constraint: `core`
holds no `EventLog`, no session-lifetime state of its own), so the natural owner is `server`
(the one thing already alive for a session's whole lifetime), which would need to persist the
witness alongside the session and hand it to `Agent::new` (or a new setter) on the next turn's
construction — a real design decision (what invalidates a carried-forward witness on a
compaction or a provider swap, for one), not a bug fix in passing.
