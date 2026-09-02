# Implementation Plan — todo tool (the appended tool, the mirror event, the re-injection, the panel)

Executable by implementer subagents working test-first. **Eleven tasks** in dependency order;
each is self-contained given the Global Constraints plus that task's own text, and each is
independently re-launchable from a partially-built tree. The tree compiles and
`cargo test --workspace` is green **after every task**, not only at the end.

Spec: **[docs/design/todo.md](../design/todo.md)** (2026-09-01) — **authoritative**. Its rulings
are decided; this plan sequences them and does not re-open them. Where implementing one surfaces
a contradiction with a sibling spec, it goes in
[Amendments this plan requires](#amendments-this-plan-requires) rather than being patched
silently.

Parent decision records: **[docs/design.md](../design.md)** — 1.7 (additions must earn their
place, citing this exact removal), 2.5 (the orchestrator choke point), 2.7 (cache-prefix
stability and the append-only user-message rule), 3.3 (the tool catalog this item appends one
built-in to), 3.4 (oversized output). Experiment charter:
**[docs/experiments/README.md](../experiments/README.md)** — the **Todo/plan tool** row's
hypothesis is binding, Task 11 rewrites it in full, and **Task 11 does not get to record a
result**, because §0.1's measurement needs ordinary use rather than a test run.

Form and closest content precedent: **[diffs-plan.md](diffs-plan.md)** (a vocabulary change
landing across `events` → `core` → `web`, with `SurfaceEvent::VARIANTS` re-asserted in the
closure task and a falsified zero-line prediction recorded rather than smoothed over) and
[tools-crate-plan.md](tools-crate-plan.md) (the shape a tool arrives in).

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md).

---

## What this plan owns

**One thing: the Todo/plan-tool experiment's implementation, from
`docs/experiments/README.md`'s first row.** It owns no `gui.md` §8 item — that list is closed and
all ten have run.

**Not in scope, by ruling, and a task that seems to need one is a plan defect to raise rather
than a scope to reinterpret:**

- **No new protocol method, capability, notification, or `ErrorData` variant.** todo.md §6.1. A
  task that adds one has contradicted the spec and must raise it.
- **No new crate, no new boundary row, no new external dependency**, Rust or npm.
  `scripts/check_boundaries.py` is **untouched by every task in this plan**; a diff to it is a
  defect.
- **No side store.** No SQLite table, no `.hephaestus/todos/*.json`, no field on any struct
  caching the list. todo.md §4.5: the current list is derived from the log or it does not exist.
- **No merge, no CRUD, no read call, no `id`, no `priority`.** todo.md §1.3, §2.1.
- **No server-merged unforgeable fields.** todo.md §2.4.
- **No TUI panel and no `/todos` command.** todo.md §6.3. Task 9 *measures* that `crates/tui/`
  changed by zero lines; a task that adds a `Command` variant has taken a ruled deferral.
- **No human-editable list.** todo.md §6.2 item 4 — a write path with no method behind it.
- **No compaction subsystem, and no *new* hook — but the existing one is wired.** *(revised after
  cross-review, 2026-09-01.)* Compaction lands **before** this item in the endorsed order and
  ships both halves of the seam: `core::compaction::CompactionHooks` and its `server`-side
  implementor **`ServerCompactionHooks`**, constructed and handed to `Agent::set_compaction_hooks`
  by `dispatch_submit_turn`, with an initially trivial `after` body (compaction.md §8.1,
  compaction-plan.md Tasks 8 and 10). This plan builds the re-injection *builder* in `events` and
  **Task 5 extends that existing `after` body to call it** — it does not define a trait, a second
  hooks struct, or a parallel notification path (compaction.md §8.5 forbids the last outright), and
  it does not touch compaction's own triggers, tiers, ranges or budgets. A task that finds itself
  writing `pub trait` next to the word *hook* has taken the compaction spec's decision.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**
Code comments cite these by number, as `core`'s, `gateway`'s and `vcs`'s do.

### Inherited — preconditions, not suggestions

1. **No async runtime.** No `tokio`, `async-std`, `futures`, transitively included.
2. **No `HashMap`/`HashSet` anywhere iteration order can reach an event, a serialized value, or
   a rendered string** (CLAUDE.md, Determinism). The todo list is a `Vec` and its order is
   semantic (todo.md §2.1) — a task that reaches for a map keyed by content or status has broken
   both the determinism rule and the identity ruling at once.
3. **No new external dependency, Rust or npm.** No `regex` for parsing four status strings, no
   date crate, nothing. `EXTERNAL` and `WEB_EXTERNAL` in `scripts/check_boundaries.py` are
   unchanged by every task here.
4. **No new internal dependency edge.** `ALLOWED` is unchanged. `tools` → `events` already
   exists (`outcome()`, `snapshots()`); `core` → `events`/`tools` already exists. A task that
   believes it needs a new edge has found a spec defect and must raise it.
5. **`SessionStore` stays the single writer.** No task opens a database connection, adds a
   table, or touches `DB_SCHEMA_VERSION` (todo.md §7). If a task appears to need to, todo.md
   §1.4's "not a store" ruling has been violated — stop and report.
6. **The closed surface is untouched.** `SurfaceEvent::VARIANTS` stays **5**. No task may add a
   surface variant. The two doors are the existing `ToolResult` and the existing
   `UserMessage { origin: Synthetic }` (todo.md §3.1); a task that wants a third has hit
   CLAUDE.md's stop condition.
7. **`project()` continues to ignore every `JournalEvent`**, `TodoUpdated` included (todo.md
   §4.1). Task 1 pins it as a test.
8. **Every tool call passes the orchestrator gate.** `core::orchestrator` is "the single choke
   point — no `tool.execute` is reachable without a preceding `Policy::decide`" (CLAUDE.md). The
   todo tool is not special-cased anywhere, and **Task 4 proves it by test rather than by
   assertion**. `AllowlistPolicy` gains zero lines (todo.md §1.4).
9. **`core` never names `todo`.** The mirror reaches the log through a generic `Tool` trait
   method (todo.md §4.4). A `match tool.name() { "todo" => … }` anywhere in `crates/core` is a
   defect even if the tests pass — design.md 3.3's tool-agnostic-core ruling is what it breaks.
10. **Constants cite provenance.** Every `pub const` this plan adds carries a `PROVENANCE:`
    comment, and the two invented bounds carry `PROVENANCE: NONE — an invented bound, flagged as
    such rather than dressed up` verbatim, naming todo.md §0.1's measurement as their replacement.
    The `include_str!` self-reading test from `crates/core/src/config.rs` (ported once already in
    `crates/vcs/src/config.rs`) applies wherever the new constants land.
11. **No exhaustive match gets a `_` arm** — on `TodoStatus`, `JournalEvent`, `SurfaceEvent`,
    `UserOrigin`, or any TypeScript total record. Adding a variant must be a compile error.
12. **Lints.** `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` hold in every crate touched.
    Edition 2024, default `cargo fmt`.
13. **Test-first**, inline `#[cfg(test)] mod tests` unless the task says otherwise (end-to-end
    suites live in `crates/*/tests/`).
14. **Amend in the same commit.** When behaviour differs from what a spec says, the spec changes
    in that commit or the change does not land (CLAUDE.md). Amendments this plan already knows it
    needs are listed at the bottom; a new one is raised, not absorbed.
15. **The web client's total records and partition are part of the deliverable, not follow-up.**
    A task that lands a Rust variant and leaves `npm --prefix web run check` red has not
    finished. `python3 scripts/check_boundaries.py` and `npm --prefix web run check` are gates.

### Specific to this plan

16. **`SCHEMA_VERSION` bumps by exactly one, exactly once, in Task 1**, with its own comment line
    in events-crate.md §8.2's style. Every task after 1 must not touch it. **Stated as a delta,
    not a number** (todo.md §7): `memory.md` and `skills.md` are being written concurrently and
    each predicts a bump of the same constant, so Task 1 reads the current value and adds one
    rather than writing a literal `4`.
17. **`PROTOCOL_VERSION` bumps by exactly one, exactly once, in Task 1**, in the *same commit*,
    because the event rides the wire and nothing else in this plan changes the wire vocabulary.
    **There is no second bump.** A task that finds itself bumping it has added a protocol method,
    which the scope list forbids (todo.md §6.1). Note the deliberate difference from diffs, which
    paid two because its method landed in a separate commit. Same delta-not-number rule as 16.
18. **Exactly one rendering function.** `hephaestus_events::render_todo_list` is the only place a
    todo list becomes text for the model. The tool's echo (todo.md §3.2) and the re-injection
    (§5.3) both call it; a second `format!` that builds a list is a defect, because §5's whole
    claim is that the model sees the same bytes twice.
19. **The panel's hide predicate and the re-injection's skip predicate are one function**
    (todo.md §5.3, §6.2). They are in different languages, so "one function" means one Rust
    predicate with a byte-identical TypeScript twin and a shared test-case table — not two
    independent `if` chains that happen to agree today.
20. **Todo `content` is untrusted input.** It is model-authored text reaching a human-read
    surface. The web sanitizer applies (web-client.md §7.3, gui.md §4.6),
    `dangerouslySetInnerHTML` stays banned, and no markdown renderer is added for it.
21. **This plan does not produce an experiment result.** Task 11 records the hypothesis, the
    instrument, and that the result is **owed** — the same discipline diffs.md §10 Q5 is held to.
    A task that reports a completion-rate number from a test fixture has manufactured evidence.

---

# Part I — the vocabulary (`SCHEMA_VERSION` **current+1**, `PROTOCOL_VERSION` **current+1**)

*Deltas, not literals (Constraints 16 and 17, todo.md §7) — and this heading was a literal until
the cross-review of 2026-09-01 caught it. Compaction lands first and takes `PROTOCOL_VERSION` to
current+1 already (compaction-plan.md Task 9), so any absolute this plan was drafted against is
stale on landing. Task 1 reads both constants and adds one.*

## Task 1: `events` — `TodoStatus`, `TodoItem`, the render, `TodoUpdated`, `latest_todo_list`, and the two bumps

**Files:** `crates/events/src/todo.rs` (new), `crates/events/src/journal.rs`,
`crates/events/src/lib.rs`, `crates/protocol/src/lib.rs`.

**This is the expensive task and the one that invalidates local sessions. Land it in one commit.**

`todo.rs` owns, with `#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]` and
`#[serde(rename_all = "snake_case")]` where the vocabulary needs it:

- `TodoStatus` — `Pending | InProgress | Completed | Cancelled` (todo.md §2.2), plus a
  `NAMES`-style census and a `from_wire(&str) -> Option<Self>` used by Task 2's parser. **No
  `From<&str>` that infallibly coerces, and no synonym table, ever** — the doc comment cites
  jcode's `canonical_todo_status` shim by name as the thing being avoided.
- `TodoItem { content: String, status: TodoStatus }` (todo.md §4.2).
- `pub fn render_todo_list(todos: &[TodoItem]) -> String` — todo.md §3.2's exact output, header
  line included, ASCII markers `[ ] [~] [x] [-]`, 1-based numbering, and the one-line
  `todo list cleared — 0 items` form for an empty slice. **Global Constraint 18: this is the only
  such function in the workspace.**
- `pub const TODO_REINJECTION_HEADER: &str` — todo.md §5.3's literal, `pub` so a compactor can
  match on it (hermes's mechanism, cited in the doc comment).
- `pub fn todo_list_is_live(todos: &[TodoItem]) -> bool` — false for empty and for
  all-`Completed`-or-`Cancelled` (Global Constraint 19's Rust half).
- `pub fn latest_todo_list(log: &EventLog) -> Option<&Vec<TodoItem>>` — a backward scan of
  `log.events()` for the newest `TodoUpdated` (todo.md §4.5). No index, no cache.

`journal.rs` gains `JournalEvent::TodoUpdated { call: ToolCallId, todos: Vec<TodoItem> }` exactly
as todo.md §4.2 writes it, with its doc comment. `JournalEvent::VARIANTS` **current+1** — read the
constant, add one, write no literal. (Derived, for orientation only: the endorsed order puts
compaction before this item and it adds no `JournalEvent` variant, while `skills.md`'s two land
after, so the value reached is expected to be 31 — an expectation the census test confirms, not a
number to type in.) `NAMES`
gains `"todo_updated"` in **declaration order**.

`SCHEMA_VERSION` **+1** (Constraint 16). `PROTOCOL_VERSION` **+1** (Constraint 17), both with
comment lines naming todo.md §7. Read the current values; do not write the literals this plan was
drafted against.

**Tests first:**
- The census constants match the enum by count and by name; `TodoStatus`'s own census likewise.
- Serde round-trips `TodoUpdated` with an empty list, a one-item list, and one item per status.
- `render_todo_list` is pinned **byte for byte** for: the todo.md §3.2 example; an empty slice;
  a list with one item per status; a list at Task 2's `MAX_TODO_ITEMS`; content containing a
  newline and a non-ASCII character (rendered verbatim — the renderer never rewrites content).
- `todo_list_is_live`: false for `[]`, false for all-completed, false for all-cancelled, false
  for a mix of completed and cancelled, **true** for one pending among completed ones.
- `latest_todo_list` over a log with zero mirrors (`None`), one (that one), three (the newest by
  `Seq`), and — the important one — **a log whose newest `todo` call was rejected**: a
  `ToolCallDispatched { name: "todo" }` and a `ToolResult { Failed }` with no `TodoUpdated` after
  an older accepted one, asserting the older accepted list is returned (todo.md §4.3 item 2).
- **`project()` ignores `TodoUpdated`**: a `ModelContext` built over a log containing one is
  identical to one built without it (Constraint 7, todo.md §4.1's claim as a test).
- `SurfaceEvent::VARIANTS == 5` and `surface_set_is_closed` unchanged (Constraint 6).
- `EventLog::append` accepts the new body with no new `AppendError` arm.

**Done:** `cargo test --workspace` green; the two version comments name todo.md §7; a pre-existing
local `hephaestus.db` now refuses `session/resume` with `-32002`, and that is the expected,
documented cost. The `ts-rs` drift test is **red** from here until Task 6, and the completion note
says so.

---

# Part II — the tool

## Task 2: `crates/tools/src/tools/todo.rs` — parse, validate, normalize, echo

**Files:** `crates/tools/src/tools/todo.rs` (new), `crates/tools/src/tools/mod.rs`,
`crates/tools/src/schema.rs` (if the argument schema needs a helper it lacks).

The `Todo` unit struct and its `Tool` impl — **but not yet in `catalog()`** (Task 3), so
`cargo test --workspace` stays green and the catalog snapshot test does not move yet. This
mirrors diffs-plan.md Part I's discipline: prove the thing before the vocabulary depends on it.

`input_schema()` is todo.md §2.1's two-field object, built with the crate's internal `schema`
module like every other tool's.

The parser is one private function: `serde_json::Value -> Result<Vec<TodoItem>, ToolFailure>`,
implementing **every row of todo.md §2.3's table**: trim, reject empty-after-trim, preserve order,
allow duplicates, parse `status` through `TodoStatus::from_wire` or reject, enforce the caps.

`execute()` returns `ToolOutput::plain(render_todo_list(&accepted))` — Task 1's function, never a
local `format!` (Constraint 18) — and `eviction_hint: None`.

`prompt_snippet()` states the write-whole-list contract, the four statuses, and the
"one item in progress at a time" **convention** — explicitly as a convention, since the tool does
not enforce it (todo.md §2.6).

`render_call` / `render_result` are the human one-liners the TUI and web tool cards use (design.md
3.3: tools own their renderers). `render_call` says how many items and how many are done;
`render_result` echoes the same. Both are pure and must not panic on malformed args — the
crate-wide invariant Task 3 turns on.

The three constants (`MAX_TODO_ITEMS`, `MAX_TODO_CONTENT_BYTES`, `MAX_TODO_RESULT_BYTES`) land
with `PROVENANCE:` comments verbatim from todo.md §2.5, covered by the crate's provenance
mechanism (Constraint 10). `MAX_TODO_RESULT_BYTES`'s comment names `core`'s eviction threshold
**by value, not by import**.

**Tests first — one named test per row of §2.3's table, plus:**
- Every rejection's **message content** is asserted, not just its existence: an unknown status
  names the offending value **and all four legal ones**; a cap violation names the limit and the
  actual count (todo.md §2.2's "what the rejection has to do to be worth it").
- A list at exactly `MAX_TODO_ITEMS` is accepted; `+1` is rejected.
- Content of exactly `MAX_TODO_CONTENT_BYTES` is accepted; `+1` byte is rejected, and the
  rejection is at a **byte** boundary that never splits a UTF-8 character in the message.
- An empty `todos` array is **accepted** and renders the cleared form (todo.md §5.3's row 2 needs
  this to be a value, not an error).
- Malformed args (`todos` missing, a non-array, an item that is not an object) each produce a
  `ToolFailure`, never a panic.
- `render_call`/`render_result` on `serde_json::Value::Null` do not panic.

**Done:** `cargo test --workspace` green with `catalog()`'s length **unchanged from this task's
base commit** (the tool is written but not yet registered);
`grep -c 'format!' crates/tools/src/tools/todo.rs` shows no list-rendering `format!` (Constraint
18 — the messages are diagnostics, the list is `render_todo_list`).

## Task 3: the `journal_mirror` seam, and the tool joins the catalog

**Files:** `crates/tools/src/tool.rs`, `crates/tools/src/tools/todo.rs`,
`crates/tools/src/catalog.rs`, `crates/tools/tests/catalog.snapshot.txt` (the committed fixture,
regenerated by `crates/tools/tests/catalog_snapshot.rs`).

`Tool` gains one method, generic in shape and defaulting to `None` (todo.md §4.4):

```rust
/// A log-only mirror of this call's accepted result, for clients that need a typed,
/// canonical read of tool state the transcript only carries as text (docs/design/todo.md §4.4).
/// `None` for every tool but `todo`; `core` appends whatever this returns in the SAME
/// `append_batch` as the `ToolResult`, so a call can never be logged with one and not the other.
fn journal_mirror(
    &self,
    _args: &serde_json::Value,
    _output: &ToolOutput,
) -> Option<JournalEvent> {
    None
}
```

`Todo` overrides it, re-parsing its own accepted args — **the same private parser `execute` used**,
so the mirror and the echo cannot describe different lists. (Re-parsing rather than threading the
list through `ToolOutput` is deliberate: `ToolOutput::body` is a `String` by design and widening it
for one tool would change what a tool's output *is*. The parser is pure and the cost is a second
walk over at most `MAX_TODO_ITEMS` items.)

`catalog()` gains `Box::new(Todo)` — **appended, last, whatever the current length is**, because
catalog order is part of the cache prefix (`catalog.rs`'s own comment) and appending is the only
position that leaves the existing tools' prefix contribution unchanged. **Not "seventh":**
[memory.md](../design/memory.md) §4.1 rules a `memory` tool into the same slot and §9.3 raised the
collision; todo.md §1.4 concedes the ordinal and claims only the append discipline, so this task
must work whether it lands before or after that one. The snapshot test's fixture
(`crates/tools/tests/catalog.snapshot.txt`) is updated in the same commit, deliberately, with a
comment naming todo.md §0.1's catalog-cost measurement.

**Tests first:**
- Every **pre-existing** entry in `catalog()` returns `None` from `journal_mirror` (a walk over
  the catalog rather than a hand-written list, so a *future* appended tool cannot silently start
  mirroring).
- `Todo::journal_mirror` returns `Some(JournalEvent::TodoUpdated { .. })` whose `todos` equal the
  list `execute`'s echo rendered — asserted by rendering the mirror's list and comparing to the
  `ToolOutput::body` string.
- `catalog()`'s **last** entry is `Todo` and the preceding entries are unchanged in order (a
  prefix assertion, not a length assertion — the length depends on whether `memory` landed);
  `prompt_section` contains the todo snippet exactly once and the section still ends with one
  trailing newline.
- The crate-wide invariant tests (`no_tool_touches_a_path_it_was_not_given` and its siblings) pass
  over the whole catalog including `Todo`, with no per-tool exception — this is the first real
  test of
  `catalog.rs`'s own claim that "*a seventh tool inherits every one of them for free*", and the
  completion note says whether it held.

**Done:** `cargo test -p hephaestus-tools` green; `cargo test --workspace` green; the catalog
snapshot diff is one added tool and nothing else.

## Task 4: `core` — append the mirror, and prove the gate

**Files:** `crates/core/src/eviction.rs` (and its inline `#[cfg(test)] mod tests` — `crates/core`
has no `tests/` directory and does not grow one here), `crates/server/tests/todo_e2e.rs` (new,
following `crates/server/tests/diffs_e2e.rs`'s shape for the layer-2 half).

In `record_result`, read `journal_mirror` off the `Ok` branch **before** `outcome()` consumes the
`Result` (the same ordering `eviction_hint` already requires, and the existing comment there says
why). When it returns `Some`, append the `ToolResult` and the mirror through **one
`append_batch`** rather than two `append`s (Constraint: `EventSink::append_batch` is "ALL OR
NOTHING", `crates/core/src/sink.rs`) — so the log never holds an echo without its mirror. When it
returns `None`, the existing single `append` path is unchanged, byte for byte, for the six other
tools.

The returned `Seq` contract in `record_result`'s doc comment is amended in the same commit to say
which `Seq` a mirrored call returns (the `ToolResult`'s, so `evict_if_oversized` still measures
the right node).

**Global Constraint 9 applies hardest here:** no string comparison against `"todo"` anywhere in
this diff.

**Tests first:**
- A scripted turn issuing a `todo` call appends exactly one `ToolResult` and exactly one
  `TodoUpdated`, adjacent, with the same accepted list in both.
- A `todo` call that fails validation appends a `ToolResult { Failed }` and **no** `TodoUpdated`
  (todo.md §4.3 item 2's invariant, on the durable log).
- The six other tools' turns append no `TodoUpdated` at all.
- The call reaches `tool.execute` **only** through `orchestrator`'s gate, asserted with a
  `Policy` test double that records what it was asked (Constraint 8) — and `AllowlistPolicy::v1`
  answers `Allow` for it with zero policy code changed.
- `append_batch`'s all-or-nothing property: a `SinkError::Invariant` on the mirror leaves neither
  event in the log.
- An oversized `todo` body still runs the eviction sequence correctly — the mirror is appended and
  is **not** shadowed, because `Shadow` reaches surface events only (this is the property §5 rests
  on, tested here rather than assumed).

**Done:** `git diff --stat` shows `crates/core/src/eviction.rs` as the only non-test `core` file
touched; `grep -rn '"todo"' crates/core/src` finds nothing.

---

# Part III — surviving compaction

## Task 5: the re-injection builder, and the one line that makes it fire

*(Revised after cross-review, 2026-09-01. The earlier version of this task shipped a builder with
no caller and deferred the caller to the compaction spec, which deferred it back here — so
`CompactionHooks::after` had **zero** implementors and this builder would have shipped dead. The
maintainer's ruling: compaction lands first and ships `ServerCompactionHooks` with a trivial
`after`; **this task extends that body**.)*

**Files:** `crates/events/src/todo.rs`, `crates/events/tests/` (a worked-examples-style file),
the `server` file holding **`ServerCompactionHooks`** (created by compaction-plan.md Task 10 —
`crates/server/src/dispatch.rs` or the module it was factored into; find the struct, do not guess
the path), and `crates/server/tests/todo_e2e.rs` (already created by Task 4, extended here).

One pure function, in `events` beside the rest:

```rust
/// The one `UserMessage` a compaction appends so the model does not lose its own plan
/// (docs/design/todo.md §5). `None` when there is nothing live to restate — no list, an empty
/// list, or every item done or cancelled (§5.3's table, which is `todo_list_is_live`).
///
/// This function does NOT append. `ServerCompactionHooks::after` (crates/server) owns *when*
/// and owns the `UserMessage` it builds around this; this owns *what* (docs/design/todo.md §5.4).
pub fn todo_reinjection(log: &EventLog) -> Option<Vec<ContentBlock>>
```

Body: `latest_todo_list(log)`, filtered through `todo_list_is_live`, rendered as
`TODO_REINJECTION_HEADER` + `"\n"` + `render_todo_list(..)`, wrapped in exactly one
`ContentBlock::Text`. **No `UserOrigin` is chosen here** — the caller builds the `UserMessage` and
must use `UserOrigin::Synthetic` (todo.md §5.2), which the doc comment states and Task 11's
amendment to design.md 2.7 records.

**The caller: extend `ServerCompactionHooks::after`, do not add anything beside it.** Compaction's
plan lands the struct in `server`, handed to `Agent::set_compaction_hooks` by
`dispatch_submit_turn` alongside `LiveControls` and `ChannelApprover`, carrying the same
turn-scoped `Rc<RefCell<SessionStore>>` share — which is exactly the read access `todo_reinjection`
needs and the reason todo.md §5.4's `server` column costs this spec nothing. Its `after` body is
trivial when this task starts. This task adds to it, in place:

1. Read the session's log through the share, call `todo_reinjection(log)`.
2. On `Some(blocks)`, append **one** `SurfaceEvent::UserMessage { origin: UserOrigin::Synthetic }`
   carrying those blocks, at the hook's `at` step and its `first_free_slot` — never at a step
   inside the shadowed range, which `AppendIntoShadowedRange` rejects permanently
   (compaction-plan.md Task 8's own trait doc says so).
3. **Return `first_free_slot + 1`**, not `first_free_slot`. The return value is the next free
   slot so that two consumers compose in one pass; skills.md §11.2 is the second consumer and
   arrives after this item, so returning the input unchanged would silently overwrite it.
4. On `None`, append nothing and return `first_free_slot` unchanged (§5.3's skip table).

**What this task must not do:** define a trait or a second hooks struct; change `after`'s
signature; widen `EventSink` (todo.md §4.5 asks compaction not to, and compaction agreed —
compaction.md §8.1 gives the hook the store share instead); or touch compaction's triggers, tiers,
ranges, or budgets. If `after`'s signature turns out to be insufficient, that is an amendment
raised against compaction.md, **not a second hook mechanism** (compaction.md §8.5).

**Tests first, in the worked-examples style `crates/events/tests/` already uses:**
- Each of §5.3's four skip conditions returns `None`; a live list returns exactly one
  `ContentBlock::Text`.
- The returned text **starts with `TODO_REINJECTION_HEADER`** and its remainder is byte-identical
  to the `render_todo_list` output the tool's own echo produced for that same list — Global
  Constraint 18's payoff, and §5's claim that the model sees the same bytes twice.
- **The §5.5 accumulation test, and it is the point of this task.** Hand-build a log with:
  mirror A → re-injection A (as a `Synthetic` `UserMessage`) → `Shadow { Replace }` covering that
  range → mirror B → re-injection B → a second `Shadow { Replace }` covering *its* range.
  `project()` the result and assert **exactly one** re-injection survives, and it is B's. Compaction
  has already landed by the time this task runs, so this is no longer a prediction about an unbuilt
  subsystem: it is the fast, localized half of a property the wiring tests below then check against
  the **real** range. If the two disagree, the failure message says so in words, naming todo.md
  §5.5 and compaction.md §8.1's theorem.
- A log in which the newest mirror is followed by a `Shadow { Replace }` still returns that
  mirror's list — the mirror is a journal event and `Shadow` never touches one (todo.md §4.1),
  which is the load-bearing fact for the whole section.

**Tests first — the wiring half, in `crates/server/tests/todo_e2e.rs`.** These replace the
now-dead "door (b) never fires" caveat the earlier draft of this task carried: door (b) **does**
fire, and each of these would fail if the `after` body were left trivial.

- **The live case.** A session with an accepted, live todo list is compacted; after
  `CompactionCompleted`, the log carries **exactly one** `UserMessage { origin: Synthetic }` whose
  text starts with `TODO_REINJECTION_HEADER`, and `project()` shows it — asserted on the projected
  context, not just the raw log, since surviving the shadow is the whole claim.
- **The skip cases actually skip.** A session that never called `todo`, one whose newest list is
  empty, and one whose items are all `Completed`/`Cancelled` each compact with **zero** synthetic
  re-injection appended (§5.3's table, end to end rather than at the builder).
- **The slot contract.** `after`'s return value is one greater than its `first_free_slot` argument
  when a message was appended and equal to it when none was — the property skills.md §11.2's
  later consumer depends on, tested here while this plan is the only consumer.
- **The step contract.** The appended message's step is the hook's `at`, which is strictly greater
  than the shadowed range's last step; an attempt to append inside the range would be
  `AppendIntoShadowedRange` and the test names that error so a future refactor cannot silently
  move the append site.
- **Two passes do not accumulate.** Compact twice over a session whose list changed between
  passes; `project()` carries exactly one re-injection and it is the newer one. This is §5.5's
  claim discharged against the *real* compaction range rather than a hand-built log — the
  hand-built version above stays, because it fails faster and localizes the defect.

**Done:** `cargo test -p hephaestus-events` and `cargo test -p hephaestus-server` green;
`grep -rn "todo_reinjection" crates/core` finds **nothing** (`core` never learns this name — Global
Constraint 9 — the caller is in `server`) while `grep -rn "todo_reinjection" crates/server` finds
**exactly one** call site, inside `ServerCompactionHooks::after`; `git diff --stat` shows no new
file under `crates/server/src/` and no change to `CompactionHooks`' definition in `crates/core`;
the completion note records that compaction.md §8.1's seam now has its **first real implementor
body** and quotes todo.md §5.4's revised handoff sentence.

---

# Part IV — the clients

## Task 6: `ts-rs` regeneration, the drift test, the census

**Files:** `web/src/wire/generated/**` (regenerated), `web/src/wire/kinds.ts`,
`crates/protocol/tests/` (whatever the drift test needs).

Run the generator. The drift test has been **red since Task 1** and this is where it goes green.
`kinds.ts`'s runtime census gains `todo_updated`. `REQUEST_METHODS` is **unchanged** — if the
regeneration changes it, todo.md §6.1 has been violated somewhere and this task raises it rather
than accepting the diff.

**Tests first:** the drift test passes; `kinds.ts`'s counts match the Rust census constants —
`JournalEvent::VARIANTS` at **current+1 against this plan's base commit** (31 if nothing else
landed in between; derived, not asserted), `SurfaceEvent::VARIANTS` still 5 (a closed set, so this
one *is* an absolute), and `Request::METHODS` / `Notification::METHODS` / `ErrorData::VARIANTS`
asserted as **unchanged** rather than by literal, which is both the cheapest possible proof of
§6.1 and the only form that survives a sibling landing first; `TodoStatus` generates as a
four-member union, not a bare `string`.

**Done:** `cargo test --workspace` green; `npm --prefix web run check` is red only on the total
records Task 7 fills in, and the completion note says which.

## Task 7: `web/` — the total record, the store selector, the panel

**Files:** `web/src/projection/chat.ts`, `web/src/runtime/store.ts`,
`web/src/ui/TodoPanel.tsx` (new), `web/src/ui/App.tsx` (or wherever the transcript's frame lives),
plus whatever total records `tsc` names.

`chat.ts`: `JOURNAL_TABLE` gains a `todo_updated` key marked **hidden**, and `applyJournal` gains
an explicit `case "todo_updated": return;` in the named-no-op group beside `tool_call_dispatched`
— **not** in the shared fallthrough arm, with a comment saying why (todo.md §6.2: the transcript
already shows the tool card; a second item would render the list twice). The projection stays
pure.

`store.ts`: the latest accepted list, derived from the event stream the same way every other piece
of derived client state is — the newest `todo_updated` seen, keyed by session, cleared on session
switch. **No fetch, no request, no method** (Constraint: there is none to call).

`TodoPanel.tsx`: todo.md §6.2 items 1–4. Auto-hide via the TypeScript twin of `todo_list_is_live`
(Constraint 19), the four statuses with semantic tokens only, the "N of M done" line, and no
interactivity. `web/src/ui/README.md`'s rules apply literally: semantic utilities only, **no raw
hex**, no `forge-*`/`ember*`/`status-*` alias, and if the panel floats over the transcript it uses
`bg-surface-page` rather than `bg-surface-card` for the reason that file gives.

Constraint 20: `content` goes through the existing sanitizer before render; no
`dangerouslySetInnerHTML`, no markdown.

**Tests first (layer 1, no DOM):**
- The projection pushes **no** `ChatItem` for `todo_updated` (asserted over a log containing one,
  by comparing the item list against the same log without it).
- The store's selector returns the newest list, not the first; a `todo_updated` for another
  session does not leak into this one.
- The hide predicate's TypeScript twin agrees with the Rust one on a **shared table of cases**
  committed once and read by both (Constraint 19) — empty, all-completed, all-cancelled, mixed
  done, one-pending.
- The sanitizer fires on a `content` carrying U+202E.

**Done:** `npm --prefix web run check` green; `python3 scripts/check_boundaries.py` green **with
no diff to that file**; `grep -rn 'dangerouslySetInnerHTML\|innerHTML' web/src` finds nothing new.

## Task 8: `web/` — the deferral rows, and the Playwright flow

**Files:** `web/src/notported/todoDeferrals.ts` (new), `web/src/notported/todoDeferrals.test.ts`,
`crates/gateway/examples/scripted_daemon.rs`, `web/tests/e2e/todo.spec.ts`.

`todoDeferrals.ts` follows `diffDeferrals.ts` **exactly**, including its reasoning about why it is
its own closed set rather than a `TuiAffordance` member: one committed row per todo.md §6.4
deferral, a reason per member, never an empty string, and a `Record<TodoDeferredAffordance,
string>` annotation so a missing key and an extra key are both `tsc` errors.
`ALL_TUI_AFFORDANCES` and `tables.ts`'s committed counts are **unchanged** — a task that moves
them has folded a scope deferral into an affordance partition that does not describe it.

`scripted_daemon` gains a scripted turn that issues todo calls. **This is example code inside
`gateway`'s existing `DEV_ALLOWED` row — no boundary edit.**

`todo.spec.ts` proves the flow end to end: submit a turn whose scripted provider issues a `todo`
call → the tool card appears → **the panel appears with three rows and no request was made**
(asserted on the wire via the method-log observer, which is what makes it a statement about frames
rather than about React) → a second call marks one complete and the panel updates, still with no
request → a third call with an empty list auto-hides the panel.

**Tests first:** the flow above; `todoDeferrals`'s `Record` proof compiles and a deliberate
`@ts-expect-error` fixture pins both failure modes; `crates/tui/tests/web_parity.rs` **unchanged**
(no `Command` variant was added — todo.md §6.3).

**Done:** `npm --prefix web run e2e` green; the wire-side assertion is present and would fail if
the client fetched the list instead of reading the event.

## Task 9: the TUI and CLI measurement, and the deliberate bucket

**Files:** none expected. If the measurement says otherwise, whatever `rustc` names.

**This task's deliverable is a measurement, not a change.** todo.md §6.3 predicts `crates/tui/`
and `crates/cli/` change by **zero lines**, and diffs.md §7 made the same prediction and was wrong
by 23 and 11 lines respectively — because `Response`, `ErrorData` and `Capability` are matched
exhaustively there with no `_` arm.

Run `git diff --stat -- crates/tui crates/cli` against this plan's base commit and record the
number. The reasoning for expecting zero is that this item adds **no** `Response`, `ErrorData`, or
`Capability` variant (todo.md §6.1) and both clients ignore `JournalEvent` variants they do not
render — which is the half of the diffs claim that *did* hold.

**If it is not zero**, do not pad the code to match the prediction and do not quietly fix the spec:
record the arm-by-arm reason in the completion note, and Task 11 writes it into todo.md §6.3 and
§7 as a falsified sub-prediction, in the form diffs.md §7's own inline amendments use.

The deliberate bucket is also recorded here rather than left implicit: **the TUI gets the tool card
and the `OriginNote`, and nothing else** — no panel, no `/todos`. The completion note states that
todo.md §11 Q4 now holds the *second* instance of the TUI-asymmetry question (diffs.md §10 Q10 is
the first), which is Amendment 5's whole content.

**Done:** the `git diff --stat` output is in the completion note verbatim; `cargo test --workspace`
and `npm --prefix web run check` green.

---

# Part V — the experiment

## Task 10: the measurement instrument

**Files:** `scripts/todo_experiment.py` (new), and nothing else.

todo.md §0.1 names four numbers, all derivable from events the log **already carries**. This task
ships the reader, not the result (Constraint 21).

The script takes one or more `hephaestus.db` paths plus an arm label (`with-todo` /
`control`) and emits, per session and aggregated:

1. **The permanent tax** — the token count of the `todo` entry in the session's one `Preamble`
   (`ToolSchemaSnapshot`) plus its prompt snippet. Measured against the real tokenizer via a
   recorded count, **not estimated**; if no tokenizer is reachable the script reports bytes and
   says so rather than guessing.
2. **The variable tax** — summed tokens of every `todo` `ToolResult` body and every re-injection
   `UserMessage` (identified by `TODO_REINJECTION_HEADER`).
3. **Completion and efficiency** — per session: `TurnEnded` reasons, `StepStarted` count, and
   `MetricSample::Tokens { input }` summed. The task's own acceptance check is **not** in the log
   and the script takes it as an input column; it does not infer completion from the transcript,
   which is the exact self-report §2.4 declines to trust. **Child sessions are excluded from the
   sample** (todo.md §10.1) — identified by the parent's `JournalEvent::ChildSpawned { child }`
   — and the script reports how many it excluded rather than dropping them silently.
4. **The compaction subset** — the same, restricted to sessions containing a
   `Shadow { Replace }`.

Plus the §11 Q5 counter: `todo` calls whose outcome was `Failed`, and how many were followed by a
corrected `todo` call in the same turn.

**Tests first:** the script runs against a fixture database built by a scripted `server` test and
produces the expected counts; a database with no todo calls produces zeroes and not an error; a
missing tokenizer degrades to bytes with an explicit label.

**Done:** the script runs; `python3 scripts/check_boundaries.py` is unaffected (it is a standalone
script, not a boundary participant); the completion note states plainly that **no measurement has
been taken** and names what taking one requires (N ≥ 20 paired tasks, ordinary use, one model
named).

## Task 11: documentation closure, the amendments, and the experiment record

**Files, exactly — this is the only task that edits shared documents:**
`docs/design.md`, `docs/design/todo.md`, `docs/design/tools-crate.md`,
`docs/design/events-crate.md`, `docs/design/diffs.md`, `docs/experiments/README.md`,
`CLAUDE.md`, `docs/plans/todo-plan.md`.

**`AGENTS.md` is deliberately absent from that list: no new hard rule is added.**

Apply every amendment below. Then rewrite `docs/experiments/README.md`'s **Todo/plan tool** row in
the form the TUI and GUI rows use — hypothesis, measurement, known-before-starting — and record
that the **result is owed**, naming what would produce it. Constraint 21: this row does not get a
`Result (…)` block.

The measurements this task must actually run and record, not assert:

- `git diff --stat` for `crates/tui/` and `crates/cli/` (Task 9's number, carried up).
- `git diff --stat` proving `crates/sandbox/`, `crates/providers/`, `crates/vcs/` and
  `scripts/check_boundaries.py` changed by **zero lines**, and `crates/gateway/`'s only touched
  file is `examples/scripted_daemon.rs`.
- `SurfaceEvent::VARIANTS` still **5**; `surface_set_is_closed` unchanged.
- `Request::METHODS.len()`, `Notification::METHODS.len()`, `Capability`'s arm count and
  `ErrorData::VARIANTS` each **unchanged against this plan's base commit** — recorded as a delta
  of zero with the absolutes printed beside it as *derived* (21 / 3 / 11 / 15 as of 2026-09-01;
  compaction lands before this item and moves none of the four, but the assertion is the delta).
- `JournalEvent::VARIANTS`, `SCHEMA_VERSION` and `PROTOCOL_VERSION` each **+1** against this
  plan's base commit — one bump each, not diffs' two for `PROTOCOL_VERSION` (Constraint 17) —
  recorded as *deltas plus the absolute values actually reached*, since a concurrently-landed
  sibling changes the absolutes. `DB_SCHEMA_VERSION` **0**, unchanged at 2.
- `catalog()`'s last entry is `Todo`, its length **+1** against this plan's base commit, and the
  absolute recorded as *derived* rather than predicted (7 if this is the only tool to have landed).
- **`ServerCompactionHooks::after` has exactly one re-injection call site**, and
  `crates/core/src/compaction.rs`'s `CompactionHooks` definition changed by **zero lines** — the
  measurement that proves Task 5 extended compaction's seam rather than inventing one.
- **`ToolContext` changed by zero lines** — `git diff --stat -- crates/tools/src/tool.rs` shows
  only the `journal_mirror` addition to the `Tool` trait, and no field on `ToolContext`. This is
  the answer memory.md §9.3 asked to be given (see *After Task 11*), and it is a measurement
  rather than a claim.
- Which of todo.md §11's eight open questions are closed (expected: **none**), and why saying so
  is the answer for Q5 and Q8 in particular.

**Done:** every citation in every amended section resolves; **no spec section depends on an unruled
decision** — todo.md §5.4's hook was the one exception until the cross-review of 2026-09-01, and it
is now ruled (compaction.md §8.1 owns the seam, `ServerCompactionHooks` owns the call, Task 5 owns
the body), so §5.4 and §10's Compaction row must read as *settled and consumed*, not as handed
over; todo.md §0.1's prediction is
answered item by item for every clause that a build can answer, and the clauses that need ordinary
use are marked owed.

---

## After Task 11

- **The measurement is owed and is not this plan's to deliver.** N ≥ 20 paired tasks of ordinary
  use, one named model, and the §0.1 decision rule applied to the numbers Task 10's script emits.
- **The removal path is pre-registered and costed** (todo.md §0.1): a **second `+1`** to
  `SCHEMA_VERSION` (whatever it reads at removal time), `catalog()` **−1**, the re-injection call
  removed from `ServerCompactionHooks::after` leaving that body as compaction found it, and — per
  §11 Q3 — `Tool::journal_mirror` going with it if no second implementor has appeared. Stated as
  deltas for the same reason the landing costs are: the absolutes will have moved.
- **Door (b) fires from day one** *(revised after cross-review, 2026-09-01)*. Compaction lands
  first and Task 5 wires the re-injection into `ServerCompactionHooks::after`, so this item does
  **not** degrade to door (a) alone — the position opencode and claude-code are still in. What is
  now owed instead is §0.1's *compaction subset* measurement (Task 10's number 4), which finally
  has data to read because the path it measures actually runs.
- **`ServerCompactionHooks::after` gains a second consumer two items later.** skills.md §11.2's
  catalog re-append composes through the same call and the same `first_free_slot` accounting
  (compaction.md §8.3). Whichever lands second **uses** the seam and extends the body; it does not
  redefine either (compaction.md §8.5).
- **todo.md §11 Q4** — the TUI's missing panel — is now the second instance of one question and
  should be ruled once for both, not deferred a third time.

### One answer handed to a sibling, which this plan deliberately does not write

memory.md §9.3's second bullet asks to be told one thing: "*If the todo spec solves its read-back
problem by adding a field to `ToolContext`, that changes this spec's §4.2 argument … it should be
a noticed one.*"

**The answer is no.** todo.md §1.3 refuses read-back outright — including the side-file route
jcode takes, on the grounds that state the model acts on must not live outside the event log — and
takes write-whole-list, the shape that needs none. memory.md §4.2's "**no field is added to
`ToolContext`**" claim therefore stands unchanged, and **no task in this plan touches
`ToolContext`**, which Task 11's measurement can assert with a one-line `git diff --stat`.

**That answer belongs in memory.md, and this plan does not write it there.** `docs/design/
memory.md` is a sibling spec's file; the memory plan's own closure task applies it, citing
todo.md §1.3. Recorded here so the handover is explicit rather than assumed.

---

## Amendments this plan requires

Each names a section and its replacement or addition. **Task 11 applies them**; any earlier task
that trips over one must cite it rather than working around it.

### Amendment 1 — design.md 3.3's "No todo tool" is no longer true, and the sentence has to say what replaced it

**Applied 2026-09-02.** This plan was the **first** editor of 3.3's Choice cell: the cell still read the original "*Six tools … **No todo tool** (first planned experiment — deepagents' evals cut it), no web …*" verbatim — compaction did not touch it — so **no sibling clause was found present** and this plan's text became the whole cell, as the amendment provides for. The consequential edit landed too: `todo tool` is out of design.md's "Deferred with hypothesis stubs" list, with a dated note that the experiment is *running* and its result **owed**.

**Cause.** 3.3's Choice cell reads: "*Six tools: `read`, `write`, `edit`, `bash`, `grep`, `glob`.
**No todo tool** (first planned experiment — deepagents' evals cut it), no web (arrives via
extension protocol). Tools own their prompt snippets and renderers.*" The parenthetical is still
exactly right about *why*; the leading claim stops being true at Task 3.

**Replacement text for 3.3's Choice cell — written to survive *any* landing order**, because this
is not a two-way collision. **Four plans reach this one cell**, and the endorsed landing order puts
them in this sequence: **this one first**, then [memory.md](../design/memory.md) §7 item 3 (a
`memory` tool — §9.3 raised the collision back when it looked like a pair), then
[mcp.md](../design/mcp.md) §2.2 (two conditional tools behind `catalog_with(features)`), then
[subagents.md](../design/subagents.md) §14 Amendment 1 (a `core`-owned `task` tool).

> **The rule for every one of them, not just the next one: this cell is edited, never replaced.**
> The first to land writes the text below. **Every later editor composes over whatever it finds** —
> it reads the cell, adds its own clause beside the existing ones, and leaves every earlier clause
> intact. "Whichever lands second" is not the instruction; *whichever lands at all after the first*
> is. An amendment whose diff replaces the cell wholesale has silently reverted a sibling's landed
> work, which is precisely the defect the 2026-09-01 cross-review found on the subagents side, and
> it is a defect no test catches. **No amendment to this cell may claim the catalog's *current*
> length or a tool's ordinal position** ("the seventh tool", "seven tools now") — the count is the
> census test's business, and prose that names it goes stale the next time one of these lands. The
> historical "six tools at v1" is fine precisely because it is dated and never moves. Each editor's
> completion note says which clauses it found already present.

Text for this plan's clause, and for the whole cell if this plan lands first:

> Six tools at v1: `read`, `write`, `edit`, `bash`, `grep`, `glob`. **The catalog grows by
> append while an experiment runs** — order is part of the cache prefix, so a tool is added at
> the end, never inserted. The **todo** tool was the first planned experiment (deepagents' evals
> cut theirs; pi refused one outright; claude-code deprecated `TodoWrite` on its newest models)
> and it landed behind its own spec, [design/todo.md](design/todo.md), with a pre-registered
> decision rule whose **default outcome is removal** and whose removal cost (a second
> `SCHEMA_VERSION` bump, and the catalog shrinking back) is named in advance. No web tool
> (arrives via extension protocol). Tools own their prompt snippets and renderers — which is what
> let a new tool arrive without `core` learning its name (todo.md §4.4).

**Consequential edit, same file:** the "**Deferred with hypothesis stubs**" list loses `todo tool`
and the experiment is *running*, not deferred — the same treatment TUI got when it graduated.

**If any sibling already landed** — `memory`'s tool, mcp's conditional pair, subagents' `task`
(none should have, on the endorsed order, but order is a plan and not a fact): do not rewrite its
sentence. Add todo's clause beside it, keep every clause already there, and
leave the catalog's length unstated in prose, since the census test is the place a number belongs.

### Amendment 2 — design.md 2.7's dynamic-content list gains its third member

**Applied 2026-09-02, as an append.** The parenthetical was appended to the end of 2.7's Choice cell and **the leading sentence was left exactly as found** — its "*project instructions, skills, memory*" enumeration is memory-plan.md's Amendment 4 to correct, as a delta over this append.

**Cause.** 2.7 reads "*all dynamic content (project instructions, skills, memory) enters as
append-only user messages*". todo.md §5.2 is the **first actual use** of that escape hatch in
shipped code, and diffs.md §4.3 had already named it in the abstract without exercising it.

**Text to append to 2.7's Choice cell:**

> *(First exercised 2026-09-01 by [design/todo.md](design/todo.md) §5: a compaction restates the
> current todo list as one `UserMessage { origin: Synthetic }` carrying a stable, publicly
> exported header a compactor can recognise and skip re-summarizing — hermes-agent's mechanism.
> The list itself is derived from the log's newest `JournalEvent::TodoUpdated`, never from a side
> store, so the rule holds in both directions: nothing is rewritten, and nothing dynamic lives
> outside the log.)*

**Coordination note, recorded on both sides so neither editor has to infer it**
*(added after cross-review, 2026-09-01)*: this amendment **appends** to 2.7's Choice cell and
leaves the existing sentence intact. [memory-plan.md](memory-plan.md)'s **Amendment 4** rewrites
the same cell — its cause is that 2.7's "*project instructions, skills, memory*" enumeration is
false about two of its three members — and memory lands **after** this item. **Memory's Amendment 4
must therefore land as a delta over this append, not as a whole-cell replacement**: it corrects the
enumeration in the leading sentence and leaves this parenthetical, and its dated first-use claim,
standing. A replacement would delete the record of design.md 2.7's first exercised use, which is
the only thing this amendment exists to add.

### Amendment 3 — CLAUDE.md's crate table and deferred-capabilities paragraph

**Applied 2026-09-02, two of three edits.** The `tools` row and the deferred-capabilities paragraph landed as written (the paragraph's new sentence records `SCHEMA_VERSION` +1 / `PROTOCOL_VERSION` +1 as one bump each, the derived absolutes 4 and 14, and the owed result). **The third edit was already unnecessary**: compaction-plan.md Task 15 had already replaced the "*all 29 `JournalEvent` variants*" parenthetical with the census-naming form ("*every closed set it consumes*", plus an explicit "*Counts are deliberately not written here*"), so **no literal count remained** and nothing was adjusted — which is the outcome this amendment asked for, reached by a sibling first.

**Cause.** The crate table's `tools` row reads "`read / write / edit / bash / grep / glob`", and
the deferred-capabilities paragraph lists "todo tool" among things needing a hypothesis before any
implementation. Both are stale at Task 3.

**Edits:**
- The `tools` row's Role cell becomes `read / write / edit / bash / grep / glob / todo (experiment,
  docs/design/todo.md)`.
- The deferred-capabilities paragraph drops `todo tool` from the deferred list and gains a
  sentence in the shape the TUI and GUI sentences already use: the experiment is **running**, its
  spec and plan are named, its version cost is recorded as **`SCHEMA_VERSION` +1 and
  `PROTOCOL_VERSION` +1 — one bump each** *(the absolute values reached are read off the tree at
  landing time and written in as derived; this bullet said "3 → 4" and "12 → 13" until the
  cross-review of 2026-09-01, and both were already wrong, because compaction lands before this
  item and takes `PROTOCOL_VERSION` to current+1 on its own)*, and **its result is owed** — no
  completion-rate number exists yet, and the default outcome is removal.
- The "**No wildcard match arms**" bullet's parenthetical count "*all 29 `JournalEvent` variants*"
  was already stale when this plan was drafted (diffs moved it) and this item moves it again.
  Corrected to name the census constant rather than **any** number, so it stops going stale as
  siblings land: "*every `JournalEvent` variant (`JournalEvent::VARIANTS`)*". Substituting a fresh
  literal for the old one is the wrong fix and is called out here so nobody makes it.

### Amendment 4 — tools-crate.md's fixed-count framing, and the new trait method

**Applied 2026-09-02.** §2.1 now records the append ("one built-in tool, `todo`, after `glob`", position **last**, never an ordinal) and cites todo.md §1.4, and it **states no catalog length**, so mcp-plan.md's / subagents-plan.md's later shared amendment has nothing to correct. The trait section gained `journal_mirror` with its default, its sole-implementor status stated plainly, todo.md §11 Q3 cited, and the `ToolContext`-gains-no-field answer recorded for memory.md §9.3. One thing this amendment did not anticipate: the method that landed carries a **fourth parameter** (`call: &ToolCallId`) — see the completion record below and todo.md §4.4's inline amendment.

**Cause.** tools-crate.md describes a catalog of exactly the six built-ins and a `Tool` trait
without `journal_mirror`. Task 3 changes both.

**Edits, phrased as deltas rather than as a new count** *(revised after cross-review,
2026-09-01 — this amendment said "the seventh tool", which depends on a prior count that does not
hold)*: the catalog section records that **this item appends one built-in tool, `todo`, after
`glob`** — position "last", never "seventh" (todo.md §1.4) — and cites todo.md §1.4 for why it is
a tool rather than a crate; the trait section gains `journal_mirror` with its default, its
sole-implementor status stated plainly, and todo.md §11 Q3 cited as the open question about
whether a seam with one implementor is a seam.

**Shared-file note, and this amendment is not the last word on the section it touches.**
tools-crate.md §2.1 is amended again by [mcp-plan.md](mcp-plan.md)'s Amendment 1 (which is the
same edit as [subagents-plan.md](subagents-plan.md)'s Amendment 2), landing after this item and
introducing `catalog_with(features)` for conditional tools. That amendment is written as a **delta
over this one**: it leaves `catalog()`'s built-in list and its golden snapshot as this item left
them and appends the conditional constructor beside them. Symmetrically, **this amendment must not
state a catalog length**, so that the later edit has nothing to correct — and `memory`'s own
appended tool lands between the two, moving any count this section might have named.

### Amendment 5 — diffs.md §10 Q10 now has a second instance, and should be ruled once

**Applied 2026-09-02**, appended to diffs.md §10 Q10 verbatim.

**Cause.** diffs.md §10 Q10 asks "*Does the TUI get a diff view?*" and calls it "*a candidate
first row of a `NOT_PORTED` table pointing the other direction*". todo.md §6.3 refuses a TUI todo
panel on the same reasoning. Two deferrals of one question is the point at which deferring again
is the wrong move.

**Text to append to diffs.md §10 Q10:**

> *Second instance, 2026-09-01: [todo.md](todo.md) §6.3 refuses a TUI todo panel for the same
> reason and records it as [todo.md](todo.md) §11 Q4. The asymmetry gui.md §4.3's `NOT_PORTED`
> discipline creates — the GUI's losses are tracked, the TUI's are not — now has two instances and
> no mechanism. The next capability that renders in one client and not the other should rule it
> rather than adding a third.*

### Amendment 6 — events-crate.md §8.2's schema-version ledger

**Applied 2026-09-02.** The ledger line reads `3 -> 4: JournalEvent::TodoUpdated (todo.md §4.2, §7)` — the value Task 1 actually **reached**, read off the tree, not the value this plan was drafted against (that they coincide is landing order, not a prediction allowed to stand). The third-consecutive-additive-bump note landed with it, counting todo.md §11 Q7 beside diffs.md §10 Q9 and protocol-amendments-gui.md Q11. **One thing beyond the amendment's text was corrected and is flagged rather than hidden**: the block's own declaration still read `pub const SCHEMA_VERSION: u32 = 2;` — stale for three bumps, since neither diffs nor compaction updated it — and a stale absolute sitting beside a live ledger is the exact failure the ledger exists to prevent, so it now reads `4`.

**Cause.** §8.2 records each `SCHEMA_VERSION` bump and its cause. Task 1 adds one.

**Text:** one line in the existing style — the ledger records **absolutes by construction**, so
this is the one place a literal is correct, and it is written **from the value Task 1 actually
reached** (`N → N+1`, read off the tree, not the `3 → 4` this plan was drafted against) —
`JournalEvent::TodoUpdated`, additive, docs/design/todo.md §7, with the note that it is the
**third consecutive additive bump** relying
on the ungated `log/events`/`stream/subscribe` gap (todo.md §11 Q7, diffs.md §10 Q9,
protocol-amendments-gui.md Q11) — recorded so the count is visible rather than rediscovered.

### Amendment 7 — todo.md's own §6.3 and §7, if Task 9's measurement falsifies them

**NOT TRIGGERED, 2026-09-02 — the prediction held, and the evidence is recorded anyway.** Task 9's raw `git diff fbd2923 --stat -- crates/tui crates/cli` is **not** zero (347 lines across `crates/tui/src/chat.rs` and `render.rs`, `crates/cli/` at zero), but **not one of those lines is this item's**: they are the concurrent *compaction transcript collapse* defect fix (compaction.md §5.2, §9.1), riding commit `3845265` alongside this plan's Tasks 1–2. The attribution is by **content**, not by commit boundary — which is what a commit-boundary reading would have got wrong here: the whole `crates/tui` diff contains **zero** case-insensitive occurrences of `todo` and **zero** of `skill`. So §6.3 and §7 stand as written, and §6.3 now carries the verbatim command output plus this attribution, so a future reader running the same command does not read a falsification that is not there.

**Conditional, and it is listed here so a task cannot decide to skip it.** todo.md §6.3 and §7
predict `crates/tui/` and `crates/cli/` at zero lines. If Task 9 measures otherwise, Task 11
writes the correction **inline in todo.md**, dated, in the exact form diffs.md §7's own two
falsification notes use — naming the file, the match, and the line count, and saying which half of
the claim held.

---

## Open questions this plan does not answer

todo.md §11 carries eight. Three are named here because a task might be tempted to answer one in
passing and must not:

- **Q3 (is `journal_mirror` a seam or a special case?)** — Task 3 adds it with one implementor. A
  task that adds a second implementor "*for symmetry*" has answered a question the spec left open.
  Raise it.
- **Q5 (does a rejection actually teach the model?)** — Task 2 asserts the *message content*, not
  the behaviour. Only Task 10's instrument, run over real sessions, can say. A task that claims
  the closed enum is validated has invented evidence.
- **Q7 (the ungated schema gap)** — Amendment 6 counts it a third time and fixes nothing. A task
  that adds version gating to `log/events`/`stream/subscribe` has taken protocol-amendments-gui.md
  Q11's decision.


---

## Completion record — Tasks 9 and 11 (2026-09-02)

**No commit was made by this task**; the amendments are in the working tree beside todo Task 8's
concurrent web/gateway work.

### The partition, stated explicitly

Two capabilities were landing into one tree. Every number below is a **delta over this plan's base
commit `fbd2923`** (the commit before Task 1) with **skills' files excluded**, and skills' files
are identified by **content**, never by path or commit alone: `UserOrigin::Skill`, `SkillIndexed`
and `SkillExpanded` are skills', as are `crates/core/src/{instructions.rs, skills/, config.rs,
prompt.rs}` and `crates/tools/src/roots.rs`. At the time of this reading skills had **not** yet
touched `crates/events` or `crates/protocol`, so every constant below carries this item's `+1` and
nothing else; skills' own later bumps are **its** deltas and not a correction to these. todo Task
8's four concurrent files (`crates/gateway/examples/scripted_daemon.rs`,
`web/src/notported/todoDeferrals.ts` + test, `web/tests/e2e/todo.spec.ts`,
`web/tests/plans/todo-turns.json`) **are** part of this plan's diff and are counted here.

### The measurements

| # | Command | Result |
|---|---|---|
| 1 | `git diff fbd2923 --stat -- crates/tui crates/cli` | 347 lines in `crates/tui/`, **0** in `crates/cli/` — **all 347 attributed to compaction**, zero `todo`/`skill` occurrences in the diff. Prediction **held**; Amendment 7 not triggered |
| 2 | `git diff fbd2923 --stat -- crates/sandbox crates/providers crates/vcs scripts/check_boundaries.py` | empty — **0 lines each**, as predicted |
| 3 | `git diff fbd2923 --stat -- crates/gateway` | `examples/scripted_daemon.rs` only, +30 — inside the existing `DEV_ALLOWED` row, **no boundary edit** |
| 4 | `SurfaceEvent::VARIANTS`; `surface_set_is_closed` | **5**, unchanged; the test is untouched in the diff |
| 5 | `Request::METHODS.len()` / `Notification::METHODS.len()` / `Capability` arms / `ErrorData::VARIANTS` | **delta 0** each — `request.rs`, `rpc.rs`, `error.rs` are absent from the diffstat entirely. Derived absolutes **21 / 3 / 11 / 15** |
| 6 | `JournalEvent::VARIANTS` | **+1**, 30 → **31** |
| 7 | `events::SCHEMA_VERSION` | **+1**, 3 → **4** |
| 8 | `protocol::PROTOCOL_VERSION` | **+1**, 13 → **14** — one bump, not diffs' two |
| 9 | `server::DB_SCHEMA_VERSION` | **delta 0**, **2**; `crates/server/src/schema.rs` absent from the diffstat |
| 10 | `catalog()` | last entry `Todo`, **+1**, 6 → **7** derived; the six preceding entries unchanged in order |
| 11 | `grep -rn 'todo_reinjection' crates/server/src` | **exactly one call site** (`dispatch.rs`, inside `ServerCompactionHooks::after`) plus one import and two doc references. `crates/core` finds **nothing** |
| 12 | `git diff fbd2923 -- crates/core/src/compaction.rs` | **empty — zero lines**. `CompactionHooks`' definition is exactly as compaction left it |
| 13 | `git diff fbd2923 -- crates/tools/src/tool.rs` | the `journal_mirror` method plus its `use` line, nothing else. **`ToolContext` zero lines** — memory.md §9.3's answer as a measurement |

### Deviations, recorded rather than smoothed over

1. **`Tool::journal_mirror` took a fourth parameter.** todo.md §4.4 quotes
   `(&self, args, output) -> Option<JournalEvent>`; what landed is
   `(&self, args, output, call: &ToolCallId)`, because `JournalEvent::TodoUpdated { call, todos }`
   needs a `ToolCallId` and `ToolContext` carries none — and must not gain one, since memory.md
   §4.2's argument rests on that. Recorded as an **inline amendment to todo.md §4.4**, with the
   four properties the original ruling claimed re-checked one by one against the landed signature
   (all four survive).
2. **Global Constraint 19 is two-thirds satisfied.** `web/tests/fixtures/todo-liveness-cases.json`
   is the shared table and the TypeScript twin reads it; the Rust `todo_list_is_live_cases` test
   asserts the same five cases **by hand** and does not read the file, so "one function" is
   currently one Rust predicate + one TS twin + a table only the TS side consumes.
   `web/src/projection/todo.ts`'s header comment **already claims** the Rust test reads it, which
   is not true today. Raised as **todo.md §11 Q9** with a revisit trigger; the stale comment is in
   a file Task 11 is not permitted to edit and is left for whoever fixes the mechanism.
3. **events-crate.md §8.2's declaration literal was stale by three bumps** (`= 2`) and was
   corrected to `4` alongside Amendment 6's ledger line — flagged in that amendment's own note.
4. **design.md's "Deferred with hypothesis stubs" list still contains `TUI`**, although Amendment
   1 describes removal from that list as "the same treatment TUI got when it graduated." Only
   `todo tool` was removed, as instructed; the TUI entry is a pre-existing inconsistency in a
   sibling's closure and is named here rather than fixed in passing.

### §11 open-question tally

**Eight were open; eight remain open; one was added, so §11 now carries nine.** Nothing was closed,
which is the predicted and correct outcome.

| Q | Status |
|---|---|
| Q1 `priority` / list order | Open — no list long enough to need grouping has been produced |
| Q2 read call after a compaction | Open — §5 is the intended answer and door (b) now fires, but only ordinary use can say whether it suffices |
| Q3 is `journal_mirror` a seam? | Open, and **sharper**: it shipped with exactly one implementor and one *more* parameter than the ruling quoted |
| Q4 the TUI's missing panel | Open, now formally the **second instance** of diffs.md §10 Q10 (Amendment 5) — and the plan's own *After Task 11* says it should be ruled once for both rather than deferred a third time |
| Q5 rejection as a teaching channel | Open **and can only close through ordinary use**. Task 2 asserted the *message content*; whether a model self-corrects is a behavioural claim, and `scripts/todo_experiment.py` carries the counter (`Failed` `todo` calls, and how many were followed by a corrected call in the same turn) with no data to read yet |
| Q6 goals / acceptance criteria | Open — untouched by this plan |
| Q7 the ungated schema gap | Open, **counted a third time** by Amendment 6 and fixed by nothing, which is the whole observation |
| Q8 model-conditionality | Open **and can only close through ordinary use**. No run has happened, so no model has been named — and §0.1 says a result that does not name its model is not a result |
| **Q9 (new)** the shared liveness table | Open — raised by this task's own measurement, deviation 2 above |

**Q5 and Q8 in particular are answered by saying they are owed**, and that is the answer rather
than a deferral of one: both are claims about model behaviour, and Global Constraint 21 forbids
producing either from a fixture.

### Concurrency addendum — skills landed mid-pass

The measurements above are a **pinned reading** taken against `fbd2923` with skills' files excluded
by content, at a moment when skills had not yet touched `crates/events` or `crates/protocol`.
**Skills landed into the same working tree while this closure task was running.** What it moved,
recorded so nobody reads the pinned numbers as stale rather than as scoped:

- `events::SCHEMA_VERSION` **4 → 5** (`UserOrigin::Skill`, `JournalEvent::SkillIndexed`,
  `JournalEvent::SkillExpanded` and their supporting records). events-crate.md §8.2's `4 -> 5`
  ledger line is **skills' closure task to write**, not this one's; this plan's amendment left the
  declaration at its own landing value and said so.
- `JournalEvent::VARIANTS` **31 → 33** (in flight at the time of writing: the doc comment records
  `31 -> 33` while the constant still read 31).
- `crates/cli/src/render.rs` **+3** and three more lines in `crates/tui/src/render.rs` — both
  naming skills and neither naming todo, so **Task 9's attribution is unchanged**: this item still
  cost `crates/tui/` and `crates/cli/` zero lines.

**Not one delta in this record changes.** That is the whole reason this project states deltas and
pins its readings: the tree moved under the measurement and the measurement survived it.

### AGENTS.md

**Deliberately not edited, and verified untouched.** No new hard rule was added by this plan — the
Global Constraints it introduced are plan-scoped, and every invariant it leans on (the closed
surface, determinism, no async runtime, constants cite provenance, no wildcard arms) already exists
there unchanged.
