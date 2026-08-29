# Implementation Plan — the GUI protocol amendments

Executable by implementer subagents working test-first. Twenty tasks in dependency order; each
is self-contained given the Global Constraints plus that task's own text, and each is
**independently re-launchable from a partially-built tree** (Constraint 24).

Spec: [docs/design/protocol-amendments-gui.md](../design/protocol-amendments-gui.md) — it rules
every design question this plan implements; read it before any task. Its rulings are **decided**:
this plan sequences them, it does not re-open them. Parent decision record:
[gui.md](../design/gui.md) §0, §5, §7, §8. Foundations:
[server-crate.md](../design/server-crate.md) §2, §5, §6.2, §6.4;
[events-crate.md](../design/events-crate.md) §3.1, §8;
[providers-crate.md](../design/providers-crate.md) §4;
[tui-crate.md](../design/tui-crate.md) §4, §5.8, §12. Hard rules:
[CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the **GUI client (web + daemon)** row's
hypothesis is binding and Task 20 records this plan's half of its measurement.

Form follows [tui-crate-plan.md](tui-crate-plan.md) and [events-crate-plan.md](events-crate-plan.md);
the closest precedent for reaching into `core`'s turn loop is
[server-split-plan.md](server-split-plan.md), whose §6.4 machinery every task in Part I extends.

**Status: plan, pre-implementation.**

---

## What this plan owns, and what it does not

gui.md §8 orders ten stages. This plan owns **four of them, and they are not contiguous**:

| gui.md §8 stage | Amendment | Spec section | Part here |
|---|---|---|---|
| **2** — multi-client attach | **A** | §1 | Part I, Tasks 1–8 |
| **3** — `models/list` + the workspace root on `Initialized` | **D** + gui.md §7.6 | §4, gui.md §7.6 | Part II, Tasks 9–10 |
| **7** — `ContentBlock::Image` + the BLOB table | **B** | §2 | Part III, Tasks 11–17, 19 |
| **8** — `session/delete` | **C** | §3 | Part III, Tasks 11–12, 18 |

**Stage numbers are gui.md §8's *current* ones.** §8 was amended on 2026-08-23 (`models/list` and
the workspace root moved from item 7 to item 3; diffs left the §1.4 cut-line), and it carries a
**renumbering table** with the ruling that a citation to an old item "resolves through this table;
the plans correct their own citations as they go." The spec was written against the pre-amendment
numbers and says "stages 2, 6 and 7"; this plan uses the current ones and corrects the spec in
[Amendment 5](#amendments-this-plan-requires).

Stages **1** (the `gateway` crate), **4** (`ts-rs` codegen), **5** (the web client), **6** (TUI
discover-or-start-then-attach), **9** (diffs) and **10** (Electron) belong to sibling plans.
Cross-plan dependencies, by stage number, stated once:

- **Stage 1 → this plan (one-directional, and it is a deletion).**
  [gateway-crate.md](../design/gateway-crate.md) §2.3 ships **one admitted WebSocket connection
  at a time**, refusing a second with close code `1013` behind an `AtomicBool` busy flag, and
  names stage 2 as the thing that removes the limit. **Task 4 of this plan deletes that flag and
  its `1013` path.** Nothing in Part I requires the gateway to exist first (spec §7, coupling 3):
  every ruling in §1 is exercised by two in-process pipe pairs against one `Server` in one
  `std::thread::scope`.
- **Stage 1 → version accounting.** gateway-crate.md §9.3 takes `PROTOCOL_VERSION` **2 → 3** when
  it removes `log/export`, `Response::Exported` and `Capability::Export` from the wire. This plan's
  accounting is therefore **relative** (Constraint 15): every task that changes the wire vocabulary
  adds one to whatever it finds.
- **This plan → stage 4 and stage 5.** gui.md §8 stage 3 is a **prerequisite for the web client**:
  a wire-only client has no `cwd` and no model roster and therefore cannot call `session/create`
  at all (gui.md §7.6, web-client.md §6.1, §12.2). Part II is deliberately two tasks and lands
  before Part III for that reason. gui.md §8 stage 3 also lands before stage 4, so the `ts-rs`
  drift test does not commit TypeScript for a protocol that is about to change again — spec §7's
  closing note.
- **This plan → stage 5.** Ruling B3a keeps `blob/get` in the protocol *and* names
  `GET /blob/{hash}` on the gateway origin (web-client.md §11.3, gateway-crate.md §2.3 item 6).
  This plan builds only the protocol half. The HTTP route is the gateway's.
- **web-client.md §11.3 predicts its own breakage** at Task 11: "v1 handles two content variants
  and the third one breaks the build the day it lands. That is not a defect; it is §3.3's
  mechanism doing its job." Task 11 must not try to prevent it.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**

### The closed surface — inherited, and not negotiable in any task here

1. **Do not add a sixth `SurfaceEvent` variant.** `SurfaceEvent::VARIANTS` stays **5** and
   `SurfaceEvent::NAMES` is unchanged (`crates/events/src/surface.rs:33-42`); `kind()` and `op()`
   gain no arm; the `surface_set_is_closed` census (`surface.rs:408`) does not move. Both new
   vocabulary items in this plan are *inside* the closed set, not additions to it, and the spec
   checks each explicitly: `ContentBlock::Image` is a payload type embedded in existing bodies
   (spec §2.1, "Confirmed: it is not"), and `JournalEvent::SessionHidden` is a journal event
   (spec §3.1's rejected-alternatives table, first row). **A task that seems to need a sixth
   surface variant stops and reports** — CLAUDE.md's own words. It does not add one, and it does
   not work around the rule by widening an existing variant's meaning.
2. **No wildcard match arms on `SurfaceEvent`, `ContentBlock`, or `Notification`.** The
   `SurfaceEvent` half is CLAUDE.md. The `ContentBlock` half is what makes spec §2.7's list
   *finite*: "`ContentBlock` has no `#[non_exhaustive]` and no wildcard arms in production code,
   which is what makes this list finite and this table a compile-error checklist." **The
   `Notification` half is the same argument applied to the wire vocabulary
   `Notification::METHODS` pins (spec §5.4, Task 1): a hand-maintained census only stays honest
   if the compiler forces every match on the enum to grow an arm when a variant does — a `_ =>`
   defeats that exactly as it would on `ContentBlock`.** Task 1's `frame_labels`
   (`dispatch.rs:3942-3982`) and its twin `label` (`streaming_e2e.rs:288-325`) are the concrete
   precedent this rule was already being followed by, in comments, before it said so in words
   (Amendment 1a). A task that silences a broken match with `_ =>` instead of giving it a real
   arm destroys the only mechanism that will catch the *next* variant. Verification, per task
   that touches one: `grep -n '_ =>' <file>` finds nothing inside a `match` on `ContentBlock`
   or `Notification`.
3. **Nothing rewrites history, and `Shadow` is still the only way anything leaves the model's
   view.** `SessionHidden` hides a *listing row*, not context: `project()` is journal-blind
   (events-crate.md §6.1), so resuming a hidden session gives the model bit-identical context
   (spec §3.4). `session/delete` deletes nothing — no row, no event, and no blob. The `blobs`
   table is append-only for the same reason (spec §2.3): there is no `blob/delete` and no
   garbage collection in this plan.
4. **Ruling B2: no `Shadow` replacement may carry an `Image`.** `ShadowReplacement::{User,
   ToolResult}` both take a `Vec<ContentBlock>` (`crates/events/src/surface.rs:298-318`), so
   nothing structurally forbids it — this is a convention enforced by a named `core` test,
   `no_shadow_replacement_carries_an_image` (Task 11). This is Objection **O1**'s residue and it
   is the weakest guarantee in the closed surface; it is weaker on purpose, because making it
   structural means a second content enum (spec §2.2's ruling). Do not "improve" it into a type.
5. **Exactly one `Preamble` per session, authored by the server at `session/create`, and
   cache-prefix stability is measured rather than assumed.** No task here appends a `Preamble`,
   and no task changes when one is authored. Amendment B does change what a *settled* message may
   contain — an image inside history is re-sent as base64 on every request (spec §2.6's cache
   note) — so Task 16 records the measurement rather than asserting the cost is zero.
6. **Capability gating binds BOTH directions, and — extended by this spec — a field *inside* an
   advertised push.** CLAUDE.md's rule, learned at tui-crate.md §10 (2026-08-22) and pinned by
   `an_unadvertised_approval_request_is_refused_and_never_prompts`
   (`crates/tui/src/screens/approval.rs:415`). Spec §5.3 states the general form: **the capability
   that gates an affordance gates every inbound datum whose only use is that affordance.** Two
   applications in this plan, each with its named test: `approval/resolved` under `Approvals`
   (Task 1), and a `ContentBlock::Image` block under `Blobs` even though the `stream/event`
   carrying it arrived under `EventStream` (Task 19).
7. **Fail-safe approver, always** (server-split-plan Global Constraint 1). No path may run a tool
   call whose gate outcome was not `Proceed`. Broadcast and first-answer-wins add *readers* of a
   pending approval, never a second way to answer one: `approval/respond` stays keyed by
   `ApprovalId` (`crates/server/src/controls.rs:346-353` is already id-keyed, not
   connection-keyed), and every non-decision exit of the wait still fails closed (`TimedOut`,
   `Cancelled`).

### Concurrency and ownership — what "N connections" is allowed to cost

8. **Single-writer stays a property of the type.** `SessionStore` gains no `Clone`, no `Sync`, no
   `Arc<Mutex<_>>` and no second `rusqlite::Connection`; `Server` never crosses a thread boundary
   (server-crate.md §2.3, server-split-plan Global Constraint 6). "N connections" means N reader
   threads, N writer threads and N entries in two `BTreeMap`s — **not N things running at once**
   (spec Ruling A0). One turn still runs at a time, server-wide (gui.md §3.6).
9. **The turn-scoped `Rc<RefCell<_>>` share is turn-scoped, single-threaded, and unwrapped on
   return** — the pattern `dispatch.rs:783-786` and `:816-829` already use for the control inbox.
   One rule keeps it sound and **must appear as a comment on `StoreSink`**: *the store borrow
   never spans an `emit`.* `append` takes `borrow_mut()` for the commit, drops it, then takes
   `borrow()` inside `flush_appended` — two sequential borrows, never nested (spec §1.4, "The
   cost, stated plainly"). The same rule applies to every seam added in Part I: **collect what
   you need, drop the borrow, then send.**
10. **No async runtime.** `std::thread` (scoped) and `std::sync::mpsc` only. No `tokio`,
    `async-std`, `futures`; no polling loop with a hand-rolled sleep where a blocking `recv` /
    `recv_timeout` serves (server-split-plan Global Constraint 3).
11. **`Server::handle` stays a pure `(state, frame) -> Vec<frames>` collector, byte-identical for
    a one-connection server.** `handle(msg)` runs as `ConnectionId::LOCAL` and its output order is
    unchanged for every existing test (spec Ruling A2). The 44 inline dispatch tests, the transport
    tests, and `crates/server/tests/streaming_e2e.rs` pass **unmodified** through Part I; a task
    that needs to change one must cite the spec section that re-ruled the behaviour in the test's
    own comment (the `bad_nested_enum_value_…` precedent in `transport.rs`).
12. **§6.2's ordering contract holds per connection, at every task boundary.** A subscriber never
    sees a response citing a `Seq` it has not been shown; `stream/subscribe` keeps its
    response-before-historical exception; every frame for one connection travels one `Sender` to
    one writer thread in append-then-respond order. Across connections there is no ordering
    guarantee and none is needed (spec §1.3, "Ordering, per connection").
13. **`ConnectionId` is never on the wire.** No method addresses a connection, no notification
    names one, and a client has no id for itself (spec §1.2). This is what makes presence,
    facepiles and single-owner handoff unimplementable without a protocol change — gui.md §5.5's
    point. A task that puts a `ConnectionId` in a `Request`, `Response`, `Notification` or event
    body is a plan defect to report.

### Dependencies, versions, determinism

14. **Crate boundaries change in exactly one place in this plan, deliberately.**
    `EXTERNAL["server"]` in `scripts/check_boundaries.py` goes from `{serde, serde_json, rusqlite}`
    to `{serde, serde_json, rusqlite, sha2, base64}` (spec §2.4's table), edited in Task 13 with
    the spec's own justification in a comment. **`events` gains nothing** — no hasher, no clock,
    no image crate; `BlobHash` is an opaque string there and `base64` is a `String` field on the
    wire. `protocol` gains nothing. Any other dependency is a plan defect to raise, never a
    constraint to reinterpret. `python3 scripts/check_boundaries.py` passes after every task.
15. **Version bumps: exactly one per constant per task, never ahead of the change, and the
    accounting is relative.** Spec §6.2's ruling: "`PROTOCOL_VERSION` bumps by exactly one per
    commit that changes the vocabulary, and is never bumped ahead of a change." Adding a
    vocabulary item that nothing yet emits **is** the change (precedent: server-split-plan Task 1
    added `Response::Steered`/`Interrupted`/`ApprovalRecorded` and bumped 0 → 1 five tasks before
    anything emitted them). The full per-task sequence is the table below and it is binding.
16. **Determinism.** No `HashMap`/`HashSet` anywhere iteration order can reach an event, a
    serialized value, a rendered string — or, new in this plan, **the order a broadcast's frames
    are emitted in**. `Subscriptions` is one `BTreeMap<(SessionId, ConnectionId), Seq>`;
    `Connections` is a `BTreeMap<ConnectionId, ConnectionState>`; `EventLog::referenced_blobs`
    returns a `BTreeSet<BlobHash>` so a jsonl prologue's order is reproducible (spec §1.2, §1.3,
    §2.5).
17. **Every constant cites provenance.** New in this plan: `MAX_BLOB_BYTES` (openclaw's 12 MiB
    Control-UI source limit, `openclaw/docs/gateway/clients.md:178`, with the rejected "no limit"
    alternative named) and `MAX_FRAME_BYTES` (derived from `MAX_BLOB_BYTES` × 4/3 for base64 plus
    envelope slack). Spec §2.4 carries both comments verbatim; copy them, do not paraphrase.
    "Seemed reasonable" is not provenance.
18. **`api_key` never crosses the `models/list` seam.** `ModelProfileView` is a **hand-built DTO
    with four named fields and no `From<ProviderProfile>` impl**, so adding a field to
    `ProviderProfile` (`crates/core/src/ingredients.rs:50-73`, whose `api_key` is at `:60`) can
    never widen this response by accident (spec Ruling D3). The named tripwire is
    **`models_list_never_carries_a_credential`** (Task 9) and it is not optional.
19. **Crate lints unchanged:** every crate keeps `#![forbid(unsafe_code)]` and
    `#![deny(missing_docs)]`; edition 2024; default `cargo fmt`. Every new public item gets a doc
    comment saying *why it exists*, not what its fields are named.

### Process

20. **Test-first.** Write the failing test, watch it fail, then implement. Tests inline as
    `#[cfg(test)] mod tests` in the module under test, except the end-to-end suites, which live in
    `crates/<crate>/tests/` (Task 7 adds `crates/server/tests/multi_client_e2e.rs`, beside the
    existing `streaming_e2e.rs`).
21. **No sleeps in tests.** Not `thread::sleep`, not a polling loop with a timeout, not a "give it
    a moment" comment. Synchronise on channels, on a blocking-write `W` double that signals the
    test thread (the `transport.rs` Task 3 precedent), or on the deterministic shutdown ordering
    `transport.rs:196-203` already documents. The one injected duration allowed anywhere is the
    approval-timeout test seam `Server::set_approval_timeout` (`dispatch.rs:391`), used at
    millisecond scale — never the 30-minute constant.
22. **Every task ends green on all four:**
    ```bash
    cargo test --workspace
    cargo clippy --all-targets -- -D warnings
    python3 scripts/check_boundaries.py
    cargo doc --workspace --no-deps        # missing-docs on every new public item
    ```
    **The tree compiles and the whole workspace suite is green after every task, with no
    exceptions and no "the next task fixes it".** Where adding an enum variant breaks an
    exhaustive match in another crate, **the task that adds the variant fixes the match** — every
    such site is named in that task's text, by `file:line`.
23. **Do not implement outside the task's listed files.** A type needed from a later task is a
    plan bug — report it rather than inventing it. Do not silently patch the spec either: a
    ruling that is wrong or ambiguous goes in [Amendments this plan requires](#amendments-this-plan-requires)
    with replacement text, in the same change.
24. **Each task is independently re-launchable from a partially-built tree.** Implementer sessions
    die mid-flight. Before writing anything, a task **re-reads its own listed files and skips what
    is already done** — the completion criteria, not the diff, decide whether a task is finished.
    Every task's criteria are written so they can be checked against a tree, not against a memory
    of what was typed. A task that finds its predecessor half-done stops and reports rather than
    guessing which half.
25. **Amend the spec in the same change, per CLAUDE.md.** Spec §1.12, §2.9, §3.5 and §4.5 carry
    **replacement text** for `server-crate.md`, `events-crate.md`, `providers-crate.md` and
    `tui-crate.md`. Each task lands the amendment paragraphs for the sections it makes false — the
    task text names them. A code comment citing "Global Constraint 9" or "Task 11" must not
    outlive the thing it cites.

---

## Version accounting — the global sequence

Three constants, all fail-closed, **none with an N-1 window** (server-crate.md §2.2, §5.2), and
pre-1.0 there are **no migrations**:

| Constant | Guards | Checked | What a mismatch sees |
|---|---|---|---|
| `protocol::PROTOCOL_VERSION` (`crates/protocol/src/lib.rs:37`, today **2**) | the wire vocabulary | per **connection**, at `initialize` (`dispatch.rs:479-489`) | `-32002 VersionMismatch { which: Protocol, found, expected }` and no session at all. Both in-repo clients compile against the constant, so the in-repo cost of a bump is zero |
| `events::SCHEMA_VERSION` (`crates/events/src/lib.rs:42`, today **1**) | the event vocabulary | per **session**, on load (`store.rs:845`, checked against `sessions.schema_version`) | `StoreError::EventSchemaVersion` → `-32002 { which: EventSchema }`. **Every existing session in the developer's database becomes unreadable** |
| `server::DB_SCHEMA_VERSION` (`crates/server/src/schema.rs:14`, today **1**) | the SQL shape | per **database**, on open (`schema.rs:115-120`) | `StoreError::DbSchemaVersion`. **The entire database is refused** — strictly worse than the above |

### Which task bumps what

Bumps are **relative**: gateway-crate.md §9.3 takes `PROTOCOL_VERSION` 2 → 3 at gui.md §8 stage 1,
before any task here. Each task below adds one to whatever it finds. The `n` column is the value
assuming the gateway has landed (i.e. starting from 3).

| Task | `PROTOCOL_VERSION` | `SCHEMA_VERSION` | `DB_SCHEMA_VERSION` | Why |
|---|---|---|---|---|
| 1 | **+1** → 4 | — | — | `Notification::ApprovalResolved` (spec §6.1, amendment A row) |
| 2–8 | — | — | — | `ConnectionId`, `Connections`, `Inbound`'s axis and the turn seams are **internal**; nothing reaches the wire (Constraint 13) |
| 9 | **+1** → 5 | — | — | `models/list`, `Response::Models`, `ModelProfileView`, `Capability::Models`, `Response::Initialized.workspace` |
| 10 | — | — | — | retirement of in-process plumbing; no wire change |
| **11** | **+1** → 6 | **1 → 2** | — | `ContentBlock::Image` **and** `JournalEvent::SessionHidden`, in one commit — **one** `SCHEMA_VERSION` bump for both. `EventBody` rides `Notification::Event` and `Request::SubmitTurn`, so the wire vocabulary changes too |
| **12** | **+1** → 7 | — | **1 → 2** | the `blobs` table **and** `sessions.hidden_at`, in one commit — **one** `DB_SCHEMA_VERSION` bump for both. `SessionSummary.hidden` + `HiddenFilter` are the wire half |
| 13, 14 | — | — | — | `server::blob` and `MAX_FRAME_BYTES` are internal |
| 15 | **+1** → 8 | — | — | `blob/put`, `blob/get`, `Capability::Blobs`, `Response::BlobStored`/`Blob`, `ErrorData::UnknownBlob` |
| 16, 17 | — | — | — | the `BlobSource` resolver is a `core`/`providers` signature; the jsonl prologue is a **file format**, not the wire (`log/export` has left the wire — gateway §9) |
| 18 | **+1** → 9 | — | — | `session/delete`, `Response::SessionDeleted`, `ListSessions.hidden`, `SessionErrorKind::Hidden` |
| 19, 20 | — | — | — | client surface and the measurement |

**Six `PROTOCOL_VERSION` bumps, one `SCHEMA_VERSION` bump, one `DB_SCHEMA_VERSION` bump.**

### What batches, and why

Spec §6.2 rules that `SCHEMA_VERSION` and `DB_SCHEMA_VERSION` "may be batched **only** by landing
B and C in one commit, and that is worth considering", and gives the reason plainly: *each
`SCHEMA_VERSION` bump makes every existing session unreadable and each `DB_SCHEMA_VERSION` bump
destroys the whole local database. Landing them separately costs a developer their working
sessions twice instead of once, for no benefit.* The ruling permits either (it spells out the
unbatched sequence 1 → 2 → 3 as well).

**This plan takes the batched reading, and applies it to the constants rather than to the whole
of B and C**: Task 11 carries both amendments' **event-vocabulary** deltas and bumps
`SCHEMA_VERSION` once; Task 12 carries both amendments' **SQL** deltas and bumps
`DB_SCHEMA_VERSION` once. Everything else in B and C stays in separate tasks.

A strict "all of B and all of C in one commit" reading is **rejected**, for two reasons that are
about this plan's own constraints rather than about the ruling: it would put a change spanning
seven crates into one implementer session, and it would not be independently re-launchable
(Constraint 24). The developer cost §6.2 names — sessions destroyed twice, database destroyed
twice — is paid exactly once either way under this split, which is the whole of the ruling's
argument. This is a **refinement recorded in [Amendments](#amendments-this-plan-requires)**, not a
re-decision.

### What a mismatched client or session sees, concretely

- **A client built against an older `PROTOCOL_VERSION`** is refused at `initialize` with
  `-32002 VersionMismatch { which: Protocol, found: <its>, expected: <ours> }` and gets no
  session. It cannot degrade, because there is no N-1 window. Both in-repo clients (`cli`, `tui`)
  read the constant rather than duplicating it, so an in-repo bump costs a recompile and nothing
  else. **The first out-of-repo client is the web client (stage 5)**, whose generated bindings
  carry the number — which is why gui.md §8 puts the `ts-rs` codegen at stage 4, *after* Part II,
  and why spec §7 says stage 3's codegen "should land after whichever of these four lands last".
  Both cannot hold; see [Amendments](#amendments-this-plan-requires).
- **A session written before Task 11** has `sessions.schema_version = 1`; `load` refuses it
  (`store.rs:845`'s check) with `-32002 { which: EventSchema }`, and `session/list` still lists it
  (SQL-only, no load). The developer's remedy is the pre-1.0 one: a new database file.
- **A database created before Task 12** is refused wholesale at open with
  `StoreError::DbSchemaVersion { found: 1, expected: 2 }` — `schema.rs:115-120` — before any
  session is touched. The remedy is the same: a new file. **Task 12 must say this in its own
  completion criteria**, because it is the task that costs the maintainer their working database.

---

# Part I — Amendment A: multi-client attach (gui.md §8 stage 2)

Spec §1. Supersedes server-crate.md §10 Q1. Contains Objection **O2** (Tasks 5–7): making
gui.md §5.4 reachable is the single most invasive change in the spec, and it is invisible in
gui.md's framing.

## Task 1: `approval/resolved` — the notification, the census, and the client gate

**Files:** `crates/protocol/src/rpc.rs`, `crates/protocol/src/lib.rs`,
`crates/cli/src/render.rs`, `crates/cli/src/connection.rs` (tests),
`crates/tui/src/app.rs`, `crates/tui/src/screens/approval.rs`,
`crates/server/src/dispatch.rs` (test helper only), `crates/server/tests/streaming_e2e.rs`
(test helper only) — the one place this task legitimately reaches into `hephaestus-server`
(Amendment 1a).

Spec §1.5 (Rulings A4/A5's wire shape), §5.3 (the inbound gate), §5.4 (the census).

`Notification` (`crates/protocol/src/rpc.rs:126-149`) gains a third variant — spec §1.5's block
**verbatim, doc comments included**:

```rust
#[serde(rename = "approval/resolved")]
ApprovalResolved { approval: ApprovalId, session: SessionId },
```

It is **thin on purpose** (Ruling A5): it says *dismiss your dialog*, not *here is the answer*.
The answer is already durable and already on the stream as `ApprovalDecided { call, decision }`.
Do not add an `outcome` field; spec §1.5's rejected-alternatives table gives the reason and it is
the `ShadowReplacement` hazard — two sources for one fact.

`Notification` gains `METHODS` (spec §5.4's block verbatim), because notifications are about to be
decoded by a second client in a second language (gui.md §4.2's drift test) and a list nothing
checks is a list that drifts.

`PROTOCOL_VERSION` +1, with a new comment line naming this delta and citing spec §6.1's amendment-A
row — including *why* a single additive notification bumps it: a client that ignores
`approval/resolved` leaves a dismissed dialog on screen forever.

**Exhaustive matches this variant breaks — all six fixed in this task** (Constraint 22):

| file:line | What the new arm does |
|---|---|
| `crates/cli/src/render.rs` `render_notification` | one `{NOTE}approval {n} resolved` line — the REPL is the conformance tool, it names the frame |
| `crates/tui/src/app.rs` `on_notification` | the gated dismissal below |
| `crates/cli/src/connection.rs`, first notification-matching test | `panic!("unexpected resolved notification")`, matching its siblings |
| `crates/cli/src/connection.rs`, second notification-matching test | same |
| `crates/server/src/dispatch.rs` `frame_labels` (test helper) | one `notif:approval_resolved:{id}` frame label — a real arm, not `_ =>`, so the next `Notification` variant breaks here too (Global Constraint 2, widened by this plan's adversarial-review pass to name `Notification` explicitly) |
| `crates/server/tests/streaming_e2e.rs` `label` (test helper) | same — the twin of `dispatch.rs`'s `frame_labels`; found only by replaying Task 1 alone onto `aa51b2b` (Amendment 1a) |

> **Locate every site in this table by symbol name, not by line number.** The four original rows
> carried line numbers that were already ~150 lines stale when Round 1 executed (`on_notification`
> was cited at `:936` and lives at `:1089`), in the two files that grow fastest —
> `crates/tui/src/app.rs` and `crates/server/src/dispatch.rs`. Line numbers were removed from this
> table on 2026-08-25 rather than refreshed, because refreshing them only resets a clock.

**The TUI's arm, and the gate.** `crates/tui/src/app.rs`'s approval queue
(`self.ui.approvals` in `app.rs`) already has removal-by-`ApprovalId` -- reuse it, do not add a second. The gate mirrors
`approval/request`'s exactly (`app.rs:962-976`): **a server that never advertised `Approvals` has
no business dismissing a prompt this client is showing, any more than it had business opening
one** — refuse with a banner, change no dialog state.

**Tests first:**
1. `approval_resolved_serde_shape` — `{"method":"approval/resolved","params":{"approval":3,"session":"…"}}`, both directions.
2. `notification_methods_census` — set equality between `Notification::METHODS` and a
   hand-written table of one value per variant, in declaration order. Same discipline as
   `methods_census` (`request.rs:615`) and `surface_set_is_closed` (`surface.rs:408`).
3. `an_unadvertised_approval_resolved_is_refused_and_dismisses_nothing` (spec §5.3's named test) —
   in `crates/tui/src/screens/approval.rs`, beside
   `an_unadvertised_approval_request_is_refused_and_never_prompts` (`:415`): with `Approvals`
   `not_yet_served`, a `resolved` for the open prompt produces a banner and the prompt is
   **still open**.
4. `a_served_approval_resolved_dismisses_exactly_that_prompt` — with `Approvals` served, the
   matching id closes it; an unknown id is a silent no-op (never a panic, never a banner: a
   `resolved` may legitimately name an approval this connection was sent before it unsubscribed).

**Done when:** the six exhaustive matches compile with no `_` arm added; `PROTOCOL_VERSION` reads
one higher with its comment; the census test fails if a fourth notification is added without
listing it; `cargo test --workspace` green.

## Task 2: `ConnectionId` and the composite-key `Subscriptions`

**Files:** `crates/server/src/subscriptions.rs`, `crates/server/src/lib.rs` (re-export),
`crates/server/src/dispatch.rs` (call sites only).

Spec §1.2, including its rejected-shapes table — the chosen shape is
**`BTreeMap<(SessionId, ConnectionId), Seq>`**: one map, one invariant, range-scan fan-out in a
deterministic order. Copy the doc comments verbatim; they carry why each rejected shape was
rejected, and the determinism note (Constraint 16) is the load-bearing one: *this order reaches
the wire, because it is the order a broadcast's frames are emitted in*.

`ConnectionId(pub u64)` with `LOCAL = ConnectionId(0)` and the private `MIN`/`MAX` the range scan
needs. `Subscriptions` gains `subscribe(connection, session, from)`,
`unsubscribe(connection, &session) -> bool`, `watches(connection, &session) -> bool`,
`subscribers(&session) -> impl Iterator<Item = ConnectionId> + '_`, `watched(&session) -> bool`,
`drop_connection(connection) -> usize`.

**Call sites to re-point, all passing `ConnectionId::LOCAL` so behaviour is unchanged:**

| file:line | Change |
|---|---|
| `crates/server/src/dispatch.rs:860` (`notify_subscribers`) | `self.subs.watches(session)` → `self.subs.watched(session)` — the cheap "does anyone care" guard |
| `crates/server/src/dispatch.rs:982` (`dispatch_subscribe`) | `subscribe(ConnectionId::LOCAL, session, from_seq)` |
| `crates/server/src/dispatch.rs:1008` (`dispatch_unsubscribe`) | `unsubscribe(ConnectionId::LOCAL, &session)` |
| `crates/server/src/dispatch.rs:1261` (`StoreSink::flush_appended`) | `watches` → `watched` |

**Tests first** (inline, extending `subscriptions.rs:49-92`):
1. The four existing tests, re-expressed per connection, keeping their names and their meaning —
   `resubscribe_replaces_the_recorded_seq` especially, because "a duplicate `(session,
   connection)` pair is unrepresentable" is the structural property spec §1.2 keeps.
2. `subscribers_yields_every_connection_in_ascending_id_order` — subscribe `(s1, 7)`, `(s1, 2)`,
   `(s2, 5)` in that order; `subscribers(&s1)` yields `2, 7`. This is the fan-out determinism
   Constraint 16 requires, and it is why the map is keyed by the pair.
3. `watched_is_true_while_any_connection_watches_and_false_after_the_last_leaves`.
4. `drop_connection_removes_only_that_connections_rows_and_reports_the_count`.
5. `subscribers_of_an_unwatched_session_is_empty` — the range scan must not spill into the next
   session's rows (the one way a composite key can go wrong).

**Done when:** no `HashMap` TYPE is used anywhere in the module — a doc comment naming
`HashMap` as the rejected alternative, copied verbatim per this task's own instruction above,
is not a violation of this criterion and must stay; only a `use` or a value/type position
naming it would be. `grep -n 'HashMap' crates/server/src/subscriptions.rs | grep -v '///'`
finds nothing (the original wording — "`grep -n 'HashMap' …` finds nothing", no exclusion —
was self-contradictory: it demanded exactly the string the verbatim-copy instruction requires
the file to contain). Every existing dispatch and transport test passes **unmodified**
(Constraint 11).

## Task 3: `Inbound`'s connection axis, the `Connections` registry, per-connection `handshaken`

**Files:** `crates/server/src/controls.rs`, `crates/server/src/dispatch.rs`,
`crates/server/src/transport.rs`.

Spec §1.3, Rulings A1 and A2.

**`Inbound` gains two variants and a `connection` field on the existing two** — spec §1.3's block
verbatim. `Connected { connection, writer }` is how a reader thread announces itself *and hands
over the `Sender` its own writer thread drains*: **connection lifecycle is an inbound frame, not a
shared registry** (Ruling A1). The rejected alternative is named in the doc comment — an
`Arc<Mutex<BTreeMap<ConnectionId, Sender<_>>>>` written by an accept loop is a lock between two
threads for a map dispatch can own outright.

**`Connections` and `ConnectionState`** land in `dispatch.rs`, spec §1.3's block verbatim. Two
things move into `ConnectionState`:
- `writer: Option<Sender<ServerMessage>>` — `None` for `ConnectionId::LOCAL` on a bare `Server`,
  whose frames leave through `handle`'s collector `emit` and nowhere else. **Every fan-out skips
  a `None` writer**, which is why a one-connection server's `Vec` is unchanged.
- `handshaken: bool` — **moves off `Server`** (`dispatch.rs:262-265`). Two clients handshake
  independently; a second `initialize` on *one* connection is still `BadFrame` while the other
  connection's is still the first.

`Connections` starts holding exactly one entry — `LOCAL`, no writer, not handshaken — so a
`Server` that never sees a `Connected` frame **is the server that exists today**.

**`handle_emit` gains its origin:** `handle_emit(&mut self, from: ConnectionId, msg, emit)`.
`handle(msg)` becomes `handle_emit(ConnectionId::LOCAL, msg, &mut collector)` and keeps its full
public contract (Ruling A2, Constraint 11). Frames for the originating connection still go to
`emit`; nothing fans out yet — that is Task 4.

`transport::serve` tags every frame it constructs `ConnectionId::LOCAL` and is otherwise
untouched in this task.

**Tests first:**
1. Every existing `dispatch.rs` and `transport.rs` test passes **unmodified**. That is this task's
   real acceptance gate (the server-split-plan Task 2 precedent).
2. `a_second_initialize_on_one_connection_is_still_bad_frame` — the existing behaviour, now
   per connection.
3. `two_connections_handshake_independently` — `Connected(1)`, `initialize` on 1, then a
   pre-handshake method on `LOCAL` is still `NotInitialized`, and 1's own second `initialize` is
   `BadFrame`.
4. `a_disconnected_frame_evicts_the_registry_entry_and_every_subscription_it_held` — using
   Task 2's `drop_connection`.
5. `handle_and_handle_emit_agree_frame_for_frame` — extend the existing equivalence test to the
   new signature.

**Done when:** `Server` has no `handshaken` field; `cargo test --workspace` green with **zero**
edits to existing test bodies; `Connections` is a `BTreeMap` (Constraint 16).

## Task 4: the multi-connection transport seam — and the gateway's `1013` refusal is deleted

**Files:** `crates/server/src/transport.rs`, `crates/server/src/dispatch.rs`,
`crates/gateway/src/*` (**only if stage 1 has landed** — see the note below).

Spec §1.3 (Ruling A1's ownership story), §1.8 (Ruling A8, the single-connection half), §1.11
(the one thing this amendment **must** do: eviction).

Today `serve` owns one reader thread, one writer thread and the dispatch loop inside one
`std::thread::scope` (`transport.rs:108-268`), and gets its inbound channel from
`Server::connect_controls` (`dispatch.rs:350`). Three functions replace that arrangement, and
`serve` is re-expressed on top of them with **bit-identical behaviour**:

- `Server::inbound_sender(&mut self) -> Sender<Inbound>` — a clonable sender onto the one inbound
  channel `Server` owns. Replaces `connect_controls`; the per-connection writer for every REMOTE
  connection no longer arrives through `attach_control_writer` but through the `Connected` frame
  (Ruling A1). **`ConnectionId::LOCAL` is the one exception, and `attach_control_writer`/
  `detach_control_writer` do NOT retire — Amendment 13 corrects this bullet's original claim
  that they would**: `Connections::connect` refuses to register a writer for `LOCAL` at all,
  even one arriving through a real `Connected` frame, because doing so would let a forged
  `Connected { connection: LOCAL, .. }` reset its `handshaken` flag and would double-deliver
  every fanned-out frame once `Server::handle`'s pure-`Vec` contract (Constraint 11) requires
  `LOCAL` to stay writer-less in the registry. `attach_control_writer`/`detach_control_writer`
  widen instead: `serve` uses them as `LOCAL`'s dedicated writer-attachment
  (`Server::local_writer`), alongside their pre-existing job of arming the mid-turn control-ack
  channel.
- `transport::spawn_connection<'s, R, W>(scope, connection, inbound_tx, input, output)` — spawns
  one connection's reader and writer thread pair, sends `Connected { connection, writer }` first
  and exactly once, then feeds `Frame`/`Malformed` down the same channel, and sends
  `Disconnected { connection }` at EOF. Keeps `transport.rs:196-203`'s deterministic shutdown
  ordering (the `Sender` drops before `R` is released) — tests key their waits off it.
- `transport::dispatch_loop(server: &mut Server) -> Result<(), ServeError>` — the loop, on the
  caller's thread. `Server` never crosses a thread boundary (Constraint 8).

**The termination condition changes, and the change is the point.** Today the loop ends when the
inbound channel closes (`transport.rs:217-219`). With a persistent `Sender` inside `Server` the
channel never closes, so **the loop returns when the connection set becomes empty** — which is
exactly spec §1.8's predicate applied to the loop rather than to the turn. `serve_stdio`'s
behaviour is bit-for-bit unchanged: one connection, reader EOF, `Disconnected`, set empty, return.
Spec §1.3 implies this and does not state it; recorded in
[Amendments](#amendments-this-plan-requires).

**Eviction — the one thing §1.11 says this amendment must do.** A connection whose writer thread
is gone is removed from `Connections` **and** from `Subscriptions` on the **first failed
`Sender::send`**, or a dead browser tab accumulates the entire remaining session in memory. This
replaces `controls.rs:240-242`'s process-wide `writer_dead` latch for the non-turn path (the
mid-turn half lands in Task 5).

**Replace the watched-guard, do not add fan-out beside it.** `notify_subscribers`
(`dispatch.rs:847`) and `StoreSink::flush_appended` (`dispatch.rs:1253`) already guard on
`Subscriptions::watched` — "does *anyone* watch" — but still emit exactly once, to the
frame's originating connection only. That is safe today because `dispatch_subscribe` is
hard-coded to `ConnectionId::LOCAL` until Task 5, so "anyone" and "the originator" are the
same connection and the guard's boolean answer has been enough. This task's fan-out changes
that: **replace the `watched()` check and the single `emit(...)` / `(self.emit)(...)` call in
both functions with an iteration over `Subscriptions::subscribers(session)` that sends each
event to every subscribed connection's own writer, in the ascending order `subscribers()`
yields (Constraint 16).** Do not leave the existing guard in place and add fan-out beside it —
that would keep delivering to the originating connection regardless of whether it is
subscribed, which is exactly what test 2 below (the fan-out determinism test) is written to
catch.

**What is deliberately not built** (spec §1.10, §1.11, gui.md §5.5, §5.6): no session locking, no
handoff verb, no presence, and **the dispatch→writer channel stays an unbounded `mpsc`**. Do not
bound it. server-crate.md §6.4.3's deadlock argument is unchanged and gui.md §5.6 forbids touching
it without re-deriving that argument. Spec §1.11's Ruling A9 records the two candidate fixes for a
later measurement; neither is in scope.

**The gateway coupling.** gateway-crate.md §2.3 admits one WebSocket at a time behind an
`AtomicBool` busy flag, closing a second with `1013` and a reason naming stage 2. **This task
deletes the flag and the `1013` path** — a deletion in `gateway`, not a change to it (spec §7,
coupling 3). If stage 1 has not landed when this task runs, the deletion is a no-op and the task
says so in its report; the gateway plan then never ships the flag. Either way, gateway-crate.md
§2.3's cost note ("stage 1 cannot serve the browser and the TUI at once") becomes false and must
be struck in the same change (Constraint 25).

**Tests first:**
1. `two_pipe_pairs_against_one_server_both_handshake_and_both_subscribe` — two
   `std::io::pipe()` pairs, one `Server`, one `std::thread::scope`, `spawn_connection` twice,
   `dispatch_loop` once. This rig is the one every later Part I test builds on; write it well.
2. `an_append_fans_out_to_every_subscribed_connection_in_connection_id_order` — the
   determinism Task 2 built the map for, now observable on two wires.
3. `one_connection_closing_leaves_the_other_serving` — connection 2 drops; connection 1 keeps
   receiving `stream/event`s and its next request is answered.
4. `a_connection_whose_writer_is_gone_is_evicted_on_the_first_failed_send` — a `W` double that
   fails after N frames; assert `Subscriptions::subscribers` no longer yields it and no further
   frame is queued for it.
5. `serve_stdio_behaviour_is_unchanged` — every existing `transport.rs` test passes
   **unmodified**, including the EOF-drain and writer-death tests.

**Done when:** `cargo test --workspace` green with no edits to existing transport test bodies;
`serve`'s signature is unchanged; no `Arc<Mutex<_>>` anywhere in the diff (Constraint 8);
`transport.rs`'s module doc describes the new termination contract.

## Task 5: the turn's seams — `initialize` and `stream/subscribe` (Objection O2)

**Files:** `crates/server/src/dispatch.rs`, `crates/server/src/controls.rs`.

Spec §1.4, Ruling A3. **This is the expensive part**, and Objection **O2** is the record of why:
gui.md §5.4 called pending-approval-on-attach "cheap" because the registry holds at most one
entry. That is true about the *registry* and false about the *delivery* — with §6.4.4's rule that
non-control frames defer, a connection attaching mid-approval cannot even complete `initialize`,
so **there is nothing to deliver the prompt to**. The obstacle is fact 3 of spec §0: for a turn's
whole duration, `StoreSink` holds `&mut self.store` and `&self.subs`
(`crates/server/src/dispatch.rs:798-815`).

**The change.** During a turn, the store, the subscription set and the connection registry are
reachable from the seams through the same turn-scoped `Rc<RefCell<_>>` share the control inbox
already uses (`dispatch.rs:783-786`, unwrapped at `:816-829`), and **exactly two more frames are
served there: `initialize` and `stream/subscribe`. Everything else still defers.**

- `StoreSink` holds `Rc<RefCell<SessionStore>>` and takes `borrow_mut()` **per append**, releasing
  it before it emits (`flush_appended` then takes `borrow()`). **The store borrow never spans an
  `emit`** — Constraint 9, and it must be a comment on the type. There is no second thread, so
  there is no race; the only way to panic is to nest a borrow by hand.
- `Subscriptions` and `Connections` likewise move into `Rc<RefCell<_>>` for the turn and are
  unwrapped back into plain ownership when `run_turn` returns, by the same `Rc::try_unwrap`
  pattern and with the same `unreachable!` on a leaked clone.
- The seam calls **narrow free functions, never `Server::route`**: `subscribe_at_seam(...)` and
  `initialize_at_seam(...)`, **each also called by the ordinary `dispatch_*` path**, so subscribe
  has one definition and cannot drift between the two call sites. This is what makes acceptance
  criterion 6 (below, Task 7) inherited rather than reimplemented.
- `initialize_at_seam` needs `self.capabilities` (`Clone`, and the inbox holds a copy) plus the
  connection's own `handshaken` flag (Task 3). **It touches no store.**
- `classify_mid_turn` (`controls.rs:278-364`) gains exactly two arms. Nothing else is promoted:
  `session/list`, `session/resume`, `session/create` and every `log/*` still defer and are served
  in arrival order after the turn (spec §1.4's last bullet; the cost is Open Question **Q3**).

**§1.8's predicate lands here.** `ControlEvent::Disconnected` keeps its `core` contract and its
variant; its *predicate* becomes **"the connection set is now empty"**, read off the shared
`Connections`. One connection leaving evicts its entry and its subscriptions and does nothing
else. A browser tab closing must not kill a turn a terminal started (spec §1.8's rejected
alternative, and gui.md §5.5). `serve_stdio` is unchanged in behaviour, its connection set having
exactly one member.

**Tests first:**
1. `a_connection_subscribing_mid_turn_sees_the_turn_so_far_then_the_rest_live` —
   **acceptance criterion 3** (`CHANGELOG.md:502`). Two pipe pairs; connection 1 submits a turn
   against a scripted multi-step provider; connection 2 handshakes and subscribes **while the turn
   runs**; assert it receives the already-appended events with no gap and no overlap at the
   snapshot, then the rest live.
2. `a_subscribe_at_a_turn_seam_replays_and_streams_with_no_gap_and_no_duplicate` —
   **acceptance criterion 6** (`CHANGELOG.md:3605`). Recording the subscription and snapshotting
   `next_seq` happen in one synchronous step on the one dispatch thread; the historical range is
   closed at that snapshot. Assert the seq sequence received by connection 2 is contiguous from
   `from_seq` with no repeats, with an append landing *during* the subscribe path.
3. `a_mid_turn_session_list_still_defers_and_is_answered_after_the_turn` — Q3's boundary, pinned
   so a later widening is deliberate.
4. `the_store_borrow_never_spans_an_emit` — drive a mid-turn subscribe from inside a
   `flush_appended` emit (an `emit` double that re-enters the seam) and assert no panic. If this
   cannot be provoked, assert the property structurally instead and say so in the test's comment.
5. `one_connection_leaving_mid_turn_does_not_abort_the_turn_and_the_last_one_does` — §1.8, both
   halves, with `TurnEnded { reason: Aborted }` durable in the second.
6. Every existing test in `crates/server/tests/streaming_e2e.rs` passes **unmodified**.

**Done when:** `cargo test --workspace` green; `subscribe_at_seam` has exactly two call sites and
`dispatch_subscribe` is one of them; no `Rc` clone outlives `run_turn` (the `try_unwrap` is total);
server-crate.md §6.4.4's chosen-ruling cell carries spec §1.12's amendment paragraph
(Constraint 25).

## Task 6: approval broadcast, first-answer-wins, and `approval/resolved` on every exit path

**Files:** `crates/server/src/controls.rs`.

Spec §1.5 (Rulings A4/A5), §1.7 (Ruling A7).

**The registry retains the prompt.** `pending_approval: Option<(ApprovalId, ToolCallId)>`
(`controls.rs:106-111`) becomes `Option<PendingApproval>` — spec §1.6's block, **plus one field
the spec's block omits and Ruling A4 requires**:

```rust
struct PendingApproval {
    approval: ApprovalId,
    session: SessionId,
    prompt: WireApprovalPrompt,
    /// Every connection this request was SENT to — the set `approval/resolved` goes to on
    /// every exit path (§1.5's Ruling A4). Not recomputable from `Subscriptions` at exit
    /// time: §1.5's rejected-alternative 3 turns on a connection that unsubscribes while
    /// its dialog is open still being dismissed. A `Vec`, in `ConnectionId` order, never a
    /// `HashSet` (Global Constraint 16).
    sent_to: Vec<ConnectionId>,
}
```
Recorded in [Amendments](#amendments-this-plan-requires).

**Broadcast (Ruling A4).** `request_approval` (`controls.rs:400-458`) sends
`Notification::ApprovalRequest` to **every connection subscribed to the approval's session**,
read off the turn-scoped shares Task 5 installed. **The borrow rule (Constraint 9) governs the
broadcast**: take `subscriptions.borrow()` and `connections.borrow()`, clone the `Sender`s into a
local `Vec`, **drop both borrows, then send**. Never send while holding either.

**Per-connection replies.** `ControlInbox::send` becomes `send_to(connection, frame)` — a reply
correlating one `RequestId` goes to the connection that sent it, which `Inbound::Frame { connection,
.. }` now carries (Task 3). `Response::ApprovalRecorded`, `Response::Steered`,
`Response::Interrupted`, `-32007` and `-32009` are all per-connection. A failed send evicts that
connection (Task 4's rule) rather than latching a process-wide `writer_dead`.

**First-answer-wins.** Unchanged in mechanism and that is the point: `controls.rs:346-353` is
already **id-keyed, not connection-keyed**, so `approval/respond` naming an id that is not the
pending one is `-32007` **regardless of which connection sent it** — a late answer from the loser
of a race is a typed error, never a second decision (spec §1.7, consequence 1).

**`ApprovalId` does not change shape** (Ruling A7) — **the comment does.** Replace
`controls.rs:103-105`'s doc comment with spec §1.7's replacement block verbatim: the counter has
always been process-scoped (`ControlInbox::connect`, `:159-166`, has never reset it), and under N
connections the old "per connection" wording is a lie about the one identifier every client
answers against.

**`approval/resolved` on every exit path (Ruling A4).** One emission point at the end of
`request_approval`, to `sent_to`, before the registry is cleared. All four exits:

| Exit | Where | Emits `resolved` |
|---|---|---|
| answered | `consume_during_wait` (`controls.rs:467-499`) returns a decision | yes — **including to the winner** (spec §1.5's rejected-alternative 2: one dismissal path, not two) |
| `TimedOut` | the deadline breaks the loop (`controls.rs:440-441`, `:449`) | yes |
| `Cancelled` — interrupt | `consume_during_wait`'s `ends_wait` (`:487-495`) | yes |
| `Cancelled` — every connection gone / reader EOF | `:433-437`, `:453` | yes (the send is best-effort; an evicted connection is simply absent) |

**Turn completion is structurally unreachable and must stay that way.** Every break path already
clears the registry, so `pending_approval` is `None` whenever no wait is in progress.
`ControlInbox::end_turn` (`controls.rs:212-229`) gains
`debug_assert!(self.pending_approval.is_none())` so that if approvals ever become asynchronous the
assertion fires rather than a client's dialog hanging forever (spec §1.5).

**Wire order is observable and is asserted** (spec §1.5's block): `stream/event
ApprovalRequested` → `approval/request` → *(the answer, or the wait ending)* →
`approval/resolved` → `stream/event ApprovalDecided`. `resolved` is emitted inside
`request_approval` as the wait ends; `ApprovalDecided` is appended by `core`'s gate *after*
`Approver::request` returns. The gap is one dispatch-thread statement wide, and emitting
`resolved` after the decision is durable would require a `core` change this amendment does not
need.

**Tests first** (two pipe pairs, Task 4's rig, an injected millisecond timeout via
`Server::set_approval_timeout` — Constraint 21):
1. `an_approval_request_reaches_every_subscribed_connection` — and **not** an unsubscribed one.
2. `the_first_matching_respond_wins_and_the_loser_is_refused_minus_32007` — with the loser's
   refusal reaching **the loser's connection only**.
3. `every_exit_path_emits_approval_resolved_to_everyone_it_was_sent_to` — four cases: answered,
   timeout, interrupt, all-connections-gone.
4. `approval_resolved_precedes_approval_decided_on_every_connection` — the wire-order block above.
5. `a_turn_never_ends_with_an_approval_still_pending` (spec §1.5's named test).
6. `a_connection_that_unsubscribed_mid_dialog_still_receives_resolved` — spec §1.5's
   rejected-alternative 3, reason 2, made a test.

**Done when:** `cargo test --workspace` green; `controls.rs` has no remaining process-wide
`writer_dead` latch on the approval path; server-crate.md §6.4.5a carries spec §1.12's steps 5–6.

## Task 7: pending approval on attach, and the six acceptance criteria

**Files:** `crates/server/src/dispatch.rs` (`subscribe_at_seam`),
`crates/server/src/controls.rs`, `crates/server/tests/multi_client_e2e.rs` (new).

Spec §1.6 (Ruling A6), §1.9.

**Ruling A6:** a connection that subscribes to a session with a pending approval is sent that
approval, **with the same `ApprovalId` and the same prompt**, immediately after the historical
replay and before live delivery would otherwise begin. The new connection is appended to
`sent_to` (Task 6), so it receives `resolved` too.

Frame order for a newly attached connection B, mid-approval — spec §1.6's block, and the test
asserts it literally:

```
S→B  {"id":N,"result":{"type":"subscribed","session":"01JD…","from_seq":0}}
S→B  stream/event  … historical [from_seq, snapshot) …
S→B  stream/event  ApprovalRequested {call:"toolu_9", …}   ← in the historical range
S→B  approval/request {approval:0, session:"01JD…", request:{…}}   ← replayed live state
```

The prompt comes **after** the historical range because it is live server state, not history —
and **after** the `Subscribed` response, because a client's inbound capability gate (Constraint 6)
is only meaningful once its subscription exists.

**`§1.4` and `§1.6` land in the same commit or neither does** (spec §1.6): without
`stream/subscribe` at the seam, B's subscribe defers until the turn ends, by which time there is
nothing pending. Task 5 may land alone; **this task may not land without it**, and its
completion check is to verify Task 5's `subscribe_at_seam` exists before writing anything
(Constraint 24).

**The six acceptance criteria** (spec §1.9) go in `crates/server/tests/multi_client_e2e.rs`, each
with a comment naming its `../claude-code/CHANGELOG.md` line — these are behaviours shipped by a
product that built exactly this feature, read as requirements:

| # | Behaviour that must not occur | CHANGELOG | Named test |
|---|---|---|---|
| 1 | a reconnecting client re-sent a growing backlog; a live session reported as stuck | `:161` | `a_reconnect_from_the_last_rendered_seq_replays_nothing_already_seen` |
| 2 | a connection attaching after an approval appeared is not shown it | `:371` | `a_connection_subscribing_mid_wait_is_sent_the_pending_approval` |
| 3 | a client joining mid-run sees an empty view of work in progress | `:502` | `a_connection_subscribing_mid_turn_sees_the_turn_so_far_then_the_rest_live` *(landed in Task 5; re-run here at e2e level)* |
| 4 | a client must wait for the next state transition to learn the current state | `:633` | `nothing_a_client_renders_is_reachable_only_through_a_future_event` |
| 5 | state updates lost when a connection recovers | `:673` | `a_connection_that_drops_and_reattaches_mid_turn_loses_no_event_and_no_prompt` |
| 6 | new events interleaving with the historical flush at connection time | `:3605` | `a_subscribe_at_a_turn_seam_replays_and_streams_with_no_gap_and_no_duplicate` *(landed in Task 5; re-run here)* |

Notes the implementer needs:
- **Criterion 1** is satisfied by `from_seq` being **the client's** parameter
  (`Request::Subscribe { session, from_seq }`) — the server never chooses it — and by the
  historical range being closed at `[from_seq, snapshot)` (`dispatch.rs:972-980`). The test
  reconnects from the last rendered `Seq` and asserts zero already-seen events.
- **Criterion 4** is a **census**, not a scenario: assert that the only non-log server state
  pushed to clients is `approval/request`. Enumerate the frames a `Server` can emit that are not
  derived from an appended event, and assert the set is exactly `{approval/request,
  approval/resolved}` — `resolved` being a *dismissal* of that same one piece of state. If a
  later change adds a second, this test fails, which is the point.
- **Criterion 5** rests on there being **zero** at-most-once deliveries left in the protocol: the
  log is the state and a reconnect replays it; the one at-most-once delivery was the approval
  prompt, and Ruling A6 makes it replayable.

**Done when:** all six tests green and each names its CHANGELOG line in a comment;
`cargo test --workspace` green; server-crate.md §6.1, §6.2, §6.4.3 and §7 carry spec §1.12's
amendment paragraphs, and **§10 Q1 is replaced in full** with spec §1.12's text (Constraint 25).

## Task 8: consistency sweep for Part I

**Files:** `docs/design/server-crate.md`, `CLAUDE.md`, `crates/server/src/transport.rs` (module
doc), `crates/server/src/dispatch.rs` (doc comments), `docs/design/gateway-crate.md` §2.3.

Prose that Part I made false, swept in one pass rather than left to rot:

- `dispatch.rs:256-258`'s `Server` doc — "one client per process, so one dispatcher owning both is
  sufficient" — is now wrong. Replace with spec §1.12's §6.1 text.
- `CLAUDE.md`'s "Server and client" paragraph: `SessionStore` is still the single writer and
  `handle` is still pure, but "one client per process" no longer holds anywhere. Add the N-connection
  sentence and the pointer to spec §1.
- server-crate.md's **channel-types paragraph must stay unchanged** except for its "one local
  client (Q1) makes the memory bound acceptable" clause, which is now false — replace **only that
  clause** with spec §1.12's pointer text. **Do not bound the channel** (Constraint: gui.md §5.6).
- `transport.rs`'s module doc: the termination contract (Task 4) and the connection-set predicate.
- gateway-crate.md §2.3: the `1013` ruling and its cost note are struck, with a dated line saying
  stage 2 removed the limit.

**Tests first:** none new. The gate is that no doc in the repo claims a behaviour Part I changed.
Grep discipline: `grep -rn "one client per process" docs crates` returns only historical,
explicitly-dated text.

**Done when:** all four commands green; every `§6.4`, `§6.2` and `§10 Q1` citation in `crates/server`
still resolves to a section that says what the comment claims it says.

---

# Part II — Amendment D and the workspace root (gui.md §8 stage 3)

Spec §4. gui.md §7.6. **Small and early on purpose:** the web client (stage 5) cannot perform its
first action without both halves — `session/create { cwd, model }` requires a working directory a
browser cannot see and a model string a wire-only client cannot learn (web-client.md §6.1).

**Open Question Q10 is ANSWERED and is dropped from the open list.** Spec §9 Q10 recorded that
`session/create` needs a `cwd` a browser does not have, and deliberately did **not** add the field,
because gui.md §7 is a pre-registered list and anything beyond it is a recorded gap. That write-up
did its job: **gui.md §7.1 and §7.6 were amended the same day and now rule the field.** The
measurement worked; the question is closed. See [Objections and Open Questions](#objections-and-open-questions).

## Task 9: `models/list` and the workspace root, end to end

**Files:** `crates/protocol/src/request.rs`, `crates/protocol/src/response.rs`,
`crates/protocol/src/rpc.rs`, `crates/protocol/src/lib.rs`,
`crates/server/src/dispatch.rs`, `crates/cli/src/main.rs`, `crates/cli/src/repl.rs`,
`crates/cli/src/render.rs`, `crates/tui/src/render.rs`, `crates/tui/src/app.rs`,
`crates/tui/src/client.rs`.

Spec §4.1 (Ruling D1: a method, not a handshake field), §4.2 (the shape, Ruling D2), §4.3 (where
the server gets it, Ruling D3), §5.1, §5.2 (why a new capability), §5.4 (the census).
gui.md §7.6 for the workspace root.

**Protocol.**
- `Request::ListModels {}` — an **empty struct, not a unit variant**, so `params` is `{}` and not
  absent, matching every other adjacently-tagged method (spec §4.2). Arms in `capability()`
  (`request.rs:183-204`) → `Some(Capability::Models)`, `session()` (`:213-233`) → `None`,
  `method()` (`:236-256`) → `"models/list"`, and the `METHODS` census (`:262-280`).
- `Response::Models { models: Vec<ModelProfileView> }` and `ModelProfileView { name, model_tag,
  dialect, base_url }` — spec §4.2's block **verbatim**, doc comments included. **The first entry
  is the default**; there is deliberately no `default` field and no `is_default` flag, because two
  sources for one fact is the `ShadowReplacement` hazard (`crates/events/src/surface.rs:307-314`).
  Ruling D2: **carry the parts, never a rendered label** — a server must not decide a client's
  presentation string.
- `Capability::Models` (`rpc.rs:201-220`), **served in both splits** (`v1_without_loop` at
  `rpc.rs:247-263`, `v1_with_controls` at `:277-291`) — spec §5.1's table. Spec §5.2 gives the
  reason a new capability is right rather than `capability() -> None`: `None` is reserved for
  `initialize`, and widening that hole to a second method makes "every method is gated" false.
- `Response::Initialized` gains **`workspace: Option<String>`** — the daemon's project directory
  (gui.md §7.6). `None` on a build that was never told one (a bare `Server::handle` test server);
  `Some(<canonicalized absolute path>)` in production. `Option` because a fabricated path is worse
  than an absent one: the alternative is a client asserting a fact about a filesystem it cannot
  see, and `session/create` records that string in `SessionStarted { cwd, … }`
  (`crates/events/src/journal.rs:22-32`) — a lie in the log, permanently (web-client.md §6.1's
  rejected-options table). **The field's shape is specified nowhere**; recorded in
  [Amendments](#amendments-this-plan-requires).
- `PROTOCOL_VERSION` +1, one comment line naming all five deltas.

**Server.** `AgentIngredients` (`dispatch.rs:58-76`) gains `fn roster(&self) -> Vec<ModelProfileView>`
— spec §4.3's block verbatim — with three impls:
- `NoProvidersConfigured::roster()` → `vec![]`. A build where every `turn/submit` fails loudly
  advertises an **honest empty** roster and a client renders the no-provider notice — the same
  honesty mechanism as `Enforcement::Unenforced` (tui-crate.md §5.7). **Never a fabricated list.**
- `LiveIngredients::roster()` → the default `[provider]` profile first (named by its own model
  tag, which is what `core::resolve_profile` rule 1 accepts), then `config.models` in `BTreeMap`
  order — deterministic by construction, `crates/core/src/ingredients.rs:35-41` chose `BTreeMap`
  for exactly this (Constraint 16).
- `EchoIngredients::roster()` → one entry, so `crates/cli`'s integration tests can exercise the
  method without naming a `core` type.

`Server` gains `workspace: Option<PathBuf>` and `Server::set_workspace(path)`. `Server::new` leaves
it `None` — **no IO in a constructor**. `cli::server_for` (`crates/cli/src/main.rs:221-227`) sets it
from the canonicalized process cwd, the same value the TUI already passes to `session/create`.
`initialize` (now `initialize_at_seam`, Task 5) fills the response field.

The `route` arm for `Request::ListModels {}` answers `Response::Models { models:
self.ingredients.roster() }`. No store access, no session — it is asked *before* one exists.

**Exhaustive matches this task breaks — all fixed here** (Constraint 22):

| file:line | Fix |
|---|---|
| `crates/server/src/dispatch.rs:511-…` `route` | the `ListModels` arm |
| `crates/cli/src/render.rs:478-489` `capability_tag` | `Capability::Models => "models"` |
| `crates/tui/src/render.rs:239-250` `capability_tag` | same |
| `crates/tui/src/app.rs:1165-1345` `Response` router | the `Response::Models` arm (stores the roster — Task 10 renders it) |
| `crates/cli/src/repl.rs:45-50` | the `Initialized` destructure gains `workspace`; the connect banner gains a `workspace: <path>` line (the REPL is the conformance tool — cli-crate.md §4.1 — so a field no client reads is a field nothing pins) |
| `crates/tui/src/client.rs:319` | the `Initialized` destructure; `Connected` carries the workspace |

**Tests first:**
1. `models_list_serde_shape` — `{"method":"models/list","params":{}}` and
   `{"models":[{"name":…,"model_tag":…,"dialect":…,"base_url":…}]}`, exactly four fields.
2. `methods_census` extended — `"models/list"` present; the census fails if `method()` and
   `METHODS` disagree.
3. `capabilities_partition_the_same_universe` extended — `Models` served in **both** splits and
   the two splits still partition `Capability`'s full set disjointly.
4. **`models_list_never_carries_a_credential`** — Ruling D3's named tripwire, in
   `crates/server/src/dispatch.rs`'s inline tests where `ProviderProfile` is visible. Build an
   `AgentConfig` whose default profile **and** every `[models.<name>]` profile carries
   `api_key: "hephaestus-tripwire-DO-NOT-LEAK"`; serialize `Response::Models { models:
   LiveIngredients::new(cfg).roster() }` with `serde_json::to_string`; assert the JSON does **not**
   contain the substring. Second assertion in the same test: `ModelProfileView`'s serialized object
   has exactly the four keys `name`, `model_tag`, `dialect`, `base_url` — so a fifth field cannot
   be added without this test noticing.
5. `no_provider_configured_advertises_an_empty_roster` — and the response is `Models { models: [] }`,
   not an error.
6. `the_default_profile_is_first_then_named_profiles_in_btreemap_order`.
7. `initialized_carries_the_workspace_when_set_and_none_when_not`.
8. `models_list_needs_no_session_and_no_residency` — answered against a store with zero sessions.

**Done when:** all four commands green; `grep -rn "From<ProviderProfile>" crates` finds nothing
(Constraint 18); server-crate.md §5.3's method table gains the `models/list` row (`Models`, no
session, served) and its residency column reads "—".

## Task 10: retire `cli::model_roster`, `RunOptions.models` and `ModelChoice`

**Files:** `crates/cli/src/main.rs`, `crates/tui/src/lib.rs`, `crates/tui/src/app.rs`,
`crates/tui/src/screens/session.rs`, `crates/tui/src/render.rs`,
`crates/tui/tests/end_to_end.rs`.

Spec §4.3's closing paragraph, §4.5 (the tui-crate.md §12 Q6 replacement).

`cli::model_roster` (`crates/cli/src/main.rs:405-430`), `RunOptions.models`
(`crates/tui/src/lib.rs:63-73`) and `ModelChoice` (`crates/tui/src/lib.rs:45-58`) exist **only
because the protocol could not answer the question**. With `models/list` the TUI asks the server
like every other client, and one less thing travels as in-process plumbing.

- Delete `model_roster`; `RunOptions` keeps `continue_session` and loses `models`.
- Delete `ModelChoice`; the TUI stores `Vec<ModelProfileView>` from the `models/list` response.
- **`endpoint_label` moves from `crates/cli/src/main.rs:435-445` into `tui`** — Ruling D2: the
  rendered label is the client's, built from `dialect` + `base_url`. Keep the function body and
  its "no url crate, the label is cosmetic" comment intact.
- The TUI issues `models/list` after the handshake and **before** `session/create`, sequentially:
  **one request in flight at a time** (tui-crate-plan.md Global Constraint 2 — the server's loop
  and the pipe-buffer deadlock its doc comment names). The startup effect sequence becomes
  handshake → `models/list` → `session/create` → `stream/subscribe`.
- Everything tui-crate.md §5.8 rules about the *surface* is unchanged: overlay picker,
  `/model <name>` direct, new-session switch, roster name in the status bar, honest empty state.
- **Ruling D5:** a resumed session may name a model the roster no longer contains, and the client
  renders the **raw string**. The config can change between sessions; the log cannot. Substituting
  "unknown" would hide what the session actually ran under.
- **Ruling D4:** the roster is a creation-time menu and a display dictionary, **never a control**.
  `models/list` has no session parameter, no effect, and no counterpart that changes anything.
  A session's model is fixed at creation and `/model` starts a new session (tui-crate.md §5.8
  Ruling 3, from the one-`Preamble` invariant — Constraint 5).

**The TUI keeps using its own process cwd for `session/create`** and ignores `Initialized.workspace`.
It has a filesystem; the field exists for clients that do not (stage 5). Changing the TUI's cwd
source would be a behaviour change smuggled into a task about the roster — say so in a comment.

**Tests first:**
1. `the_startup_effect_sequence_is_handshake_then_models_list_then_create_then_subscribe` — and
   never two requests outstanding at once.
2. `an_unknown_model_name_is_a_local_error_listing_the_fetched_roster` — nothing sent
   (tui-crate.md §5.8 Ruling 2).
3. `an_empty_roster_renders_the_no_provider_state` — the honest empty state, unchanged.
4. `a_resumed_session_naming_an_absent_model_renders_the_raw_string` — Ruling D5.
5. The layer-2 coverage checklist (`crates/tui/tests/end_to_end.rs:1108`) — its **set-equality**
   assertion gains `models/list`. This is the test that would otherwise silently drift.

**Done when:** `grep -rn "ModelChoice\|model_roster" crates` finds nothing; `cargo test --workspace`
green; tui-crate.md §12 **Q6 is replaced in full** with spec §4.5's text and §5.8 Ruling 1 is
amended with it (Constraint 25).

---

# Part III — Amendments B and C (gui.md §8 stages 7 and 8)

Spec §2 and §3. The two amendments share Tasks 11 and 12 so that `SCHEMA_VERSION` and
`DB_SCHEMA_VERSION` each bump exactly once (spec §6.2; see
[Version accounting](#version-accounting--the-global-sequence)).

## Task 11: the event vocabulary — `ContentBlock::Image`, `JournalEvent::SessionHidden`, and every match arm

**Files (fifteen, and the list is the task):** `crates/events/src/content.rs`,
`crates/events/src/journal.rs`, `crates/events/src/lib.rs`,
`crates/events/src/projection.rs`, `crates/core/src/eviction.rs`,
`crates/tools/src/tool.rs`, `crates/providers/src/shape.rs`,
`crates/cli/src/render.rs`, `crates/tui/src/render.rs`, `crates/tui/src/chat.rs`,
`crates/protocol/src/lib.rs`, `docs/design/events-crate.md`.

Spec §2.1 (the hard-constraint check), §2.2 (the variant), §3.1 (the journal event), §2.7 (the
compile-error checklist), §6.2 (the batching).

**First, the hard-constraint check, and it is not a formality.** `ContentBlock` is **not** a
`SurfaceEvent` variant — it is a payload type (`crates/events/src/content.rs:11-25`) embedded
*inside* existing surface bodies. `SurfaceEvent::VARIANTS` stays **5**, `NAMES` is unchanged,
`kind()` and `op()` gain no arm, and `surface_set_is_closed` (`surface.rs:408`) does not move
(Constraint 1). `SessionHidden` is a journal event for the same kind of reason: hiding a session
changes nothing the model sees.

**`crates/events/src/content.rs`** — spec §2.2's enum **verbatim**, including every doc comment.
The four fields and why each is there:

| Field | Why it is in the closed surface |
|---|---|
| `hash: BlobHash` | the only way to reach the bytes; content-addressed, so one screenshot pasted into two sessions is one row and copying the database copies every image a session refers to |
| `mime: String` | it **reaches the model** — Anthropic's `source.media_type`, the `data:` URL's type on the OpenAI path. A `String`, not an enum: `events` must not know what a dialect accepts, exactly as it must not interpret `ToolSchemaSnapshot::input_schema` |
| `width` / `height: u32` | they do **not** reach the model. They are here so a client can lay out the transcript, and re-lay it out on resume, **without fetching a byte** — which is the entire reason the bytes are not inline |

`BlobHash(String)`, `#[serde(transparent)]`, with **no validating `Deserialize`**: it has no
value-internal invariant to defend, and events-crate.md §2.2 is explicit that adding one to a type
that has none is wrong. The invariant that matters — *these bytes hash to this name* — is enforced
once, at ingest (Task 13), by the only component that has both the bytes and a hasher. **`events`
gains no dependency, no hasher and no clock** (Constraint 14).

**`crates/events/src/journal.rs`** — `SessionHidden` in the session-lifecycle group beside
`SessionEnded`, spec §3.1's block verbatim, and the arm in `kind()`
(`journal.rs:250-281`) → `"session_hidden"`. **That is the only exhaustive `JournalEvent` match in
the workspace**: `turn()` (`:284-298`) and `step()` (`:301-313`) both end `_ => None`, and every
other site across `events`, `core`, `server`, `cli` and `tui` uses `if let`, `matches!`, or a
pattern with a fallthrough. Verified 2026-08-23; re-verify with
`grep -rn --include='*.rs' 'JournalEvent::' crates | grep '=>'` before relying on it.

**`crates/events/src/lib.rs`** — `SCHEMA_VERSION` **1 → 2**, with two comment lines (spec §2.9's
replacement text plus one for `SessionHidden`).

**`crates/protocol/src/lib.rs`** — `PROTOCOL_VERSION` +1: `EventBody` rides `Notification::Event`
and `Request::SubmitTurn { content: Vec<ContentBlock> }`, so the wire vocabulary changed too.

### The compile-error checklist — every exhaustive `ContentBlock` match

Spec §2.7 lists these and **its table is one row short**; the missing site is marked. Every one is
fixed **in this task** (Constraint 22), and none is fixed with a wildcard (Constraint 2).

| # | file:line | Function | The `Image` arm |
|---|---|---|---|
| 1 | `crates/events/src/content.rs:11-25` | the enum itself | the variant |
| 2 | `crates/core/src/eviction.rs:162-171` | `joined_text` | contributes no text, like `Thinking` — an image is not evictable output |
| 3 | `crates/tools/src/tool.rs:191-202` | `view` | contributes no body text |
| 4 | `crates/providers/src/shape.rs:229-259` | `anthropic_content_blocks` | **interim**: drop + `image_dropped_unsupported`. Task 16 replaces it with the real encoding |
| 5 | `crates/providers/src/shape.rs:440-455` | `openai_join_text` | drop + `image_dropped_unsupported` (final — the array-form path lives in the message builder, not here) |
| 6 | `crates/cli/src/render.rs:82-91` | `content_text` | `[image 1024×640 image/png]` — the REPL names the block, it does not render it |
| 7 | **`crates/cli/src/render.rs:356-365`** | **`format_content_blocks`** | **NOT IN SPEC §2.7's TABLE.** Production code (this file's `#[cfg(test)]` starts at `:667`), the exact counterpart of row 9. `format!("image {mime} {width}x{height} {hash}")` |
| 8 | `crates/tui/src/render.rs:291-300` | `content_text` | as row 6 |
| 9 | `crates/tui/src/render.rs:304-313` | `format_content_blocks` | `format!("image {mime} {width}x{height} {hash}")` — `/wire` mode shows the wire fact |
| 10 | `crates/tui/src/chat.rs:528-537` | `text_of` | contributes no text |
| 11 | `crates/tui/src/chat.rs:540-549` | `thinking_of` | contributes no text |
| 12 | `crates/events/src/projection.rs:490-495` | `block_contains` — **test-only**, fails the same way, fixed here | `false` |

`crates/providers/src/shape.rs:24-45` — `ShapingDiagnostics` gains the two counters spec §2.6
names, verbatim, and `is_clean()` / `detail()` grow to match:
`image_dropped_unsupported` and `image_dropped_unresolved`. Both are zero until Task 16 gives the
second one a way to happen; land them together so `is_clean()` has one definition.

**Not affected** — matches with a wildcard, and construction sites. Named so no one "fixes" them:
`crates/core/src/eviction.rs:673-676` (test, `other =>`), `crates/core/src/turn.rs:1355-1360`
(test, `_ => false`), `crates/tui/src/app.rs:1600-1610` (test, `other =>`),
`crates/tui/src/screens/session.rs:1265-1274` (test, `matches!`), and every
`ContentBlock::{Text,Thinking}` constructor in `crates/providers/src/normalize/*.rs`.
**Ruling B1 is what keeps the normalizers off this list**: `Image` is **input-only** in v1 —
`Delta` (`crates/events/src/journal.rs:325-347`) gains **no** variant and
`providers::normalize::*` never produces one. The model may see an image; it may not emit one.

### Also changed, without a compile error to force it

Spec §2.7's dangerous half. Named here, landed later, and **this task's report must list them so a
dead session does not lose them**:
- `crates/tui/src/chat.rs:103-124` — `ChatItem::User { text, echo }` and
  `ChatItem::Assistant { thinking, text }` carry `String`s, so an **image-only message renders as
  an empty bubble**. Silence is the failure mode. → **Task 19.**
- `crates/server/src/store.rs:1213-1218` — `export_jsonl`. → **Task 17.**
- `crates/events/src/storage.rs:107-114` and `:164-180` — `write_jsonl` / `read_jsonl`. → **Task 17.**

**Tests first:**
1. `image_block_serde_round_trip` — `{"type":"image","hash":"9f2b…","mime":"image/png","width":1024,"height":640}`.
2. `surface_set_is_closed` **unchanged and still passing**, plus an explicit assertion in this
   task's tests that `SurfaceEvent::VARIANTS == 5` after the change (Constraint 1 made visible).
3. `journal_kind_census` — `"session_hidden"` present; `SessionHidden` round-trips.
4. **`no_shadow_replacement_carries_an_image`** — Ruling B2, in `crates/core/src/eviction.rs`'s
   inline tests, which is where the only production `Shadow` producer lives. Run the oversized-output
   eviction sequence over a `ToolResult` whose content includes an `Image` and assert the
   `ShadowReplacement::ToolResult { content }` it produces carries **no** `Image` block. Objection
   **O1**'s resolution, and the weakest guarantee in the closed surface (Constraint 4).
5. `an_image_block_contributes_no_text` — in `core` (`joined_text`) and `tools` (`view`).
6. Renderer snapshots for rows 6–11: the placeholder text, in both crates, in both modes.
7. `shaping_diagnostics_are_not_clean_when_an_image_is_dropped`.

**Done when:** `cargo test --workspace` green; `grep -n '_ =>' ` finds no wildcard in any of the
twelve matches; `SCHEMA_VERSION` reads 2 with both comment lines; events-crate.md §3.1's neutral-content
block and §8.2's constant are replaced with spec §2.9's text, and **§10 Q4 is replaced in full**.

**Say this in the report:** every session in the developer's database is now unreadable
(`-32002 { which: EventSchema }`). That is the cost §6.2 predicted and it is paid once.

## Task 12: the SQL shape — the `blobs` table, `sessions.hidden_at`, and one `DB_SCHEMA_VERSION` bump

**Files:** `crates/server/src/schema.rs`, `crates/server/src/store.rs`,
`crates/protocol/src/response.rs`, `crates/protocol/src/lib.rs`,
`docs/design/server-crate.md` §2.1, §2.2.

Spec §2.3 (the table and its four notes), §3.3 (the column and the SQL), §6.2.

**`schema.rs`.** Add spec §2.3's `blobs` DDL **verbatim, with its four notes as comments**, and
`sessions.hidden_at INTEGER` (NULL = visible). `DB_SCHEMA_VERSION` **1 → 2**, one comment line per
delta. The notes that matter and must not be lost:
- **No `session` column and no foreign key.** A blob is content-addressed, so one screenshot in
  three sessions is one row — a `session` column would defeat deduplication and would be a lie the
  moment a session is forked (design.md 4.4).
- **`STRICT` but *with* a rowid** — no `WITHOUT ROWID`, unlike `events` (`schema.rs:66`). `blobs`
  rows run to `MAX_BLOB_BYTES`, and `WITHOUT ROWID` would put megabyte payloads in the index
  B-tree. The two tables differ for a reason and the reason is payload size.
- **Append-only, like events.** No `blob/delete`, no GC (Constraint 3, Open Question **Q8**).
- **`size` is denormalised** for the same reason `sessions.next_seq` is, and the ingest path
  asserts `size == length(bytes)`.

**`store.rs`.**
- `SESSION_COLUMNS` / `read_summary_row` / `finish_summary` read `hidden_at`.
- **`SessionStore::hide_session(&mut self, session) -> Result<Seq, StoreError>`** — Ruling C2.
  `SessionStore::append`'s closed guard (`store.rs:744-746`) **stays exactly as it is**: relaxing
  it would let a client append arbitrary surface events after `SessionEnded`, which is what the
  guard exists to prevent. `hide_session` is a **separate narrow mutator** that appends exactly one
  `SessionHidden`, commits it with `sessions.hidden_at` in the **same transaction**, and does
  nothing else. Nothing in `validate()` objects — no `LogViolation` concerns itself with what
  follows `SessionEnded`.
- **Ruling C3: load on demand, and restore prior residency.** `hide_session` calls
  `SessionStore::load` (`store.rs:845`) if the session is not resident, and **evicts it again
  afterwards if it was not resident before**. Requiring residency would force a client to
  `session/resume` first — and `resume` runs **crash recovery**, so deleting a session would first
  repair it. `load` is non-mutating; `resume` is the one that appends. The honest cost: a
  **structurally corrupt** session cannot be hidden, because `load` rejects it at the offending
  row — the one session a user would most want out of their picker (Open Question **Q5**).
- **Already hidden → `StoreError`** mirroring `SessionClosed` exactly: the request asked for a
  state transition that cannot happen, and idempotent success would claim an effect that did not
  occur. Add `StoreError::SessionHidden(SessionId)` beside `SessionClosed` (`store.rs:142-143`).
- `list_sessions` (`store.rs:607-633`) takes a `HiddenFilter` and puts
  `hidden_at IS NULL` / `hidden_at IS NOT NULL` **in the `WHERE`, not filtered in Rust after the
  fact, so `LIMIT` counts the rows the client asked for** (spec §3.3).
- `load` asserts `sessions.hidden_at` and the log agree — the same tripwire style as `next_seq`
  (`StoreError::Inconsistent`).
- `SessionStore::put_blob(hash, mime, w, h, bytes)` / `get_blob(&hash)` / `has_blob(&hash)` — pure
  SQL. The probe and the hash are the **caller's** (Task 13), so this layer has no image knowledge.
  Re-putting bytes already stored is `Ok`, same hash, **no second row and no error**: dedup is
  silent and is the whole point of a content address.

**`protocol`.** `SessionSummary` gains `hidden: bool` (spec §3.3) — **present on every summary, not
only under `HiddenFilter::Include`**, so a client rendering a mixed list does not have to infer it
from which query it ran. `HiddenFilter { Exclude | Include | Only }` lands here too — Ruling C4's
**three-valued filter, not a boolean**: with `hidden: bool` and `limit: 20`, an include-style
listing can return twenty visible sessions and zero hidden ones, and a "recently deleted" view
becomes impossible without paging the whole table client-side. `PROTOCOL_VERSION` +1.
No `Request`/`Response` **variant** changes here, so `Server::route` is untouched; only
`SessionSummary`'s construction sites move (`store.rs`'s `finish_summary`, plus test fixtures in
`protocol`, `server`, `cli` and `tui` — the compiler names them).

**Tests first:**
1. `a_fresh_database_opens_at_db_schema_version_2` and `a_version_1_database_is_refused_wholesale`.
2. `hide_session_appends_exactly_one_session_hidden_and_sets_hidden_at_in_one_transaction`.
3. `hide_session_works_on_a_closed_session` — the common case, and the reason `append`'s guard
   could not be reused.
4. `hide_session_loads_on_demand_and_restores_prior_residency` — both directions: resident stays
   resident, non-resident is evicted again, and **no crash recovery ran** (assert the log gained
   exactly one event).
5. `hiding_an_already_hidden_session_is_refused`.
6. `list_sessions_filters_in_sql_so_limit_counts_the_rows_asked_for` — 25 sessions, 10 hidden,
   `limit: 20`, each of the three filters.
7. `resuming_a_hidden_session_gives_bit_identical_context` — spec §3.4's soft-delete property:
   `project()` is journal-blind, so this is what makes it a soft delete rather than a euphemism.
8. `put_blob_is_idempotent_on_the_same_hash` and `get_blob_round_trips_bytes_and_metadata`.
9. `blobs_survive_a_reopen` and `size_agrees_with_length_bytes`.

**Done when:** all four commands green; server-crate.md §2.1 carries the `blobs` DDL with its four
notes and the `hidden_at` column, and §2.2's two-gate table gains the row noting that this is the
first change to bump both constants at once — **the design working, not a conflation**.

**Say this in the report:** the maintainer's local `hephaestus.db` is now refused at open. That is
the second and last destructive bump in this plan.

## Task 13: `server::blob` — the content address and the header reader

**Files:** `crates/server/src/blob.rs` (new), `crates/server/src/lib.rs`,
`crates/server/Cargo.toml`, `scripts/check_boundaries.py`.

Spec §2.4 (Ruling B4 and the constants).

**Ruling B4: `blob/put` takes only the bytes. The server derives `mime`, `width` and `height` from
them, and refuses a format it cannot read.** The client echoes the server's own four values into
the `ContentBlock::Image` it later sends, so **every field in the closed surface is a fact the
server measured**, not a claim a client made. `mime` reaches the model, so a client-asserted
`image/png` over JPEG bytes is a provider 400 that looks like a harness bug; `width`/`height` do
not reach the model but do drive layout, and an unverified value in an append-only log is a value
the log asserts falsely forever.

- `probe(bytes: &[u8]) -> Result<BlobMeta, BlobError>` — a header reader for the four types both
  dialects accept: PNG `IHDR`, JPEG `SOF0/1/2`, GIF logical screen descriptor, WebP
  `VP8X`/`VP8`/`VP8L`. Bounded, testable from fixtures, **no image crate**.
- `content_address(bytes) -> BlobHash` — lowercase hex SHA-256, via `sha2`.
- `MAX_BLOB_BYTES` — spec §2.4's constant **with its provenance comment verbatim** (openclaw's
  12 MiB Control-UI source limit, `openclaw/docs/gateway/clients.md:178`, and the rejected "no
  limit" alternative: `read_until` grows an unbounded `Vec`, so an unbounded blob is an unbounded
  allocation reachable from one line of input).

**Two new external dependencies, deliberately** (Constraint 14). `EXTERNAL["server"]` in
`scripts/check_boundaries.py:64` gains `sha2` and `base64`, with spec §2.4's justification as a
comment: a wrong hash is a wrong content address, i.e. **silently serving the wrong image** — this
workspace hand-rolls a word-wrapper and a U+2028 escape and should not hand-roll a cryptographic
primitive; base64 is ~60 lines and getting padding or the URL-safe alphabet wrong is a silent
corruption at exactly the boundary this amendment exists to cross. **Neither reaches `events` or
`protocol`.**

**Tests first** (fixtures under `crates/server/tests/fixtures/` or inline byte arrays — a 1×1 of
each format is enough, and small enough to inline):
1. `probe_reads_png_jpeg_gif_and_webp_dimensions` — one case per format, plus WebP's three
   sub-chunk forms.
2. `probe_refuses_bytes_it_does_not_recognise` — including a valid PNG header truncated mid-`IHDR`,
   and a text file.
3. `probe_refuses_a_png_whose_header_claims_dimensions_the_file_cannot_have` — zero width.
4. `content_address_is_lowercase_hex_sha256` — against a known vector.
5. `the_same_bytes_always_address_the_same` and `one_flipped_bit_changes_the_address`.

**Done when:** `python3 scripts/check_boundaries.py` green with the two new rows; `cargo test -p
hephaestus-server` green; nothing outside `crates/server` names `sha2` or `base64`.

## Task 14: `MAX_FRAME_BYTES` — the reader's line cap

**Files:** `crates/server/src/transport.rs`, `crates/protocol/src/error.rs` (no new variant; the
existing `BadFrame` detail carries the limit).

Spec §2.4's `MAX_FRAME_BYTES` paragraph, and **Open Question Q9, which says this should be
reviewed as its own thing rather than absorbed into an amendment about images. That is why it is
its own task.**

Today `transport.rs:159`'s `read_until(b'\n', &mut buf)` will buffer a line of any length.
`blob/put` is the first method that makes long lines a normal occurrence rather than a pathology,
so the cap is **required by amendment B, not optional**. Over-limit is `-32700` with a `BadFrame`
detail naming the limit and the actual size, and **the reader resynchronises at the next `\n`** —
the same "one bad line must not kill the session" invariant `transport.rs:152-158` already
documents. Critically, the line is **refused without being buffered**, which is the point.

`MAX_FRAME_BYTES = 20 * 1024 * 1024` with spec §2.4's derivation comment verbatim: base64 inflates
`MAX_BLOB_BYTES` by 4/3 (16 MiB) plus the JSON-RPC envelope; 20 MiB is that with slack.

**Q9's honest cost, which this task's report must state:** the cap applies to *every* method, so a
pathologically large `log/append` batch that works today would start being refused. That is almost
certainly right — an unbounded allocation reachable from one line of input is a defect under a
listener — but it is a behaviour change to a shipped path.

**Tests first:**
1. `a_line_over_the_cap_is_refused_with_parse_error_naming_the_limit` — and the frame's `data` is
   `BadFrame { detail }` containing both numbers.
2. `the_reader_resynchronises_at_the_next_newline_after_an_over_cap_line` — an over-cap line
   followed by a valid request, which is answered normally.
3. `the_over_cap_line_is_not_fully_buffered` — assert the reader's buffer never exceeds the cap by
   more than one read chunk (expose the check, or drive it with a reader that would OOM).
4. Every existing transport test passes **unmodified**.

**Done when:** all four commands green; the constant carries its derivation comment;
`transport.rs`'s module doc names the cap.

## Task 15: `blob/put` and `blob/get` on the wire

**Files:** `crates/protocol/src/request.rs`, `crates/protocol/src/response.rs`,
`crates/protocol/src/error.rs`, `crates/protocol/src/rpc.rs`,
`crates/protocol/src/lib.rs`, `crates/server/src/dispatch.rs`, `crates/cli/src/render.rs`,
`crates/tui/src/render.rs`, `crates/tui/src/app.rs`.

Spec §2.4 (Ruling B3, the wire shapes, the refusal table, Ruling B3a), §5.1, §5.2.

**Ruling B3: bytes cross as base64 inside a JSON string, one blob per frame, no chunking.** The
transport is NDJSON — one JSON-RPC message per line, UTF-8, `\n`-terminated (server-crate.md §5).
There is no binary frame and no second channel, and adding one would mean a second framing to
test, version and debug for a payload measured in single-digit megabytes.

Protocol shapes, spec §2.4's blocks verbatim:
- `Request::PutBlob { data: String }`, `Request::GetBlob { hash: BlobHash }`.
- `Response::BlobStored { hash, mime, width, height, size }` — **every field derived from the
  bytes, never taken from the client** — and `Response::Blob { hash, mime, width, height, size, data }`.
- `ErrorData::UnknownBlob { hash }` → existing `codes::NOT_FOUND` (`-32008`). The charter fits
  ("the session exists; the thing asked for does not" — here, the thing asked for) and it is the
  same shape as `UnknownSeq`. **Deliberately not `-32602`: the params decoded perfectly.**
- `Capability::Blobs`, covering **both** methods — spec §5.2: splitting them across `Append` and
  `EventStream` would spread one client-facing affordance (*paste an image*) across two capability
  checks, so a client could not grey out one button with one test. **One capability per
  affordance.** Served in both splits.
- `PROTOCOL_VERSION` +1; `Request::METHODS` gains `"blob/put"` and `"blob/get"`.

The refusal table, all typed, implemented exactly (spec §2.4):

| Situation | Answer |
|---|---|
| decoded length > `MAX_BLOB_BYTES` | `-32600 INVALID_REQUEST` (amended 2026-08-29), `BadFrame { detail }` naming the limit **and the actual size** |
| `data` is not valid base64 | `-32600 INVALID_REQUEST` (amended 2026-08-29) |
| `probe` does not recognise the bytes | `-32600 INVALID_REQUEST` (amended 2026-08-29), `BadFrame { detail: "unsupported image format" }` — **deliberately not `-32005 Storage`: nothing failed, the input was wrong** |
| `blob/get` on an absent hash | `-32008`, `UnknownBlob { hash }` |
| re-putting stored bytes | `Ok`, same hash, no second row — no `deduplicated: bool`, because no caller would branch on it |

**Ruling B3a, recorded so nobody deletes `blob/get` later:** `GET /blob/{hash}` on the gateway
origin (web-client.md §11.3, gateway-crate.md §2.3 item 6) is an **accelerator for the one
transport that has an origin**, not a replacement. `blob/get` stays for three reasons: the TUI is
not an HTTP client and `hephaestus serve` on stdio has no origin at all; capability negotiation
lives in the protocol and an HTTP route cannot be *negotiated*; and content addressing is what lets
the route serve `Cache-Control: immutable` truthfully, which retires the worst line of spec §1.11's
backpressure table. **The write direction stays protocol-only** — there is no `POST /blob`, because
a second ingest path would mean two places deciding what an acceptable image is.

**Exhaustive matches this task breaks — all fixed here:**

| file:line | Fix |
|---|---|
| `crates/protocol/src/error.rs:188-202` `ErrorData::code()` | `UnknownBlob` → `codes::NOT_FOUND` |
| `crates/server/src/dispatch.rs:1099` `describe` | the `UnknownBlob` message |
| `crates/server/src/dispatch.rs:511-…` `route` | the two new arms |
| `crates/cli/src/render.rs:478-489` `capability_tag` | `Blobs => "blobs"` |
| `crates/cli/src/render.rs:581-665` (recovery-hint renderer) | the `UnknownBlob` hint |
| `crates/tui/src/render.rs:239-250` `capability_tag` | `Blobs => "blobs"` |
| `crates/tui/src/render.rs:633-738` (recovery-hint renderer) | the `UnknownBlob` hint |
| `crates/tui/src/app.rs:1165-1345` `Response` router | the `BlobStored` / `Blob` arms |

**Tests first:**
1. `blob_put_derives_every_field_from_the_bytes` — put a known PNG, assert the response's four
   derived values, and assert the client's own (wrong) claims could not have influenced them,
   because the request carries none.
2. `blob_put_then_get_round_trips_the_exact_bytes`.
3. The five refusal rows, one test each, asserting the **code and the typed `data`**.
4. `blob_put_is_idempotent_and_mints_no_second_row`.
5. `blobs_capability_is_served_in_both_splits_and_the_splits_still_partition`.
6. `methods_census` extended.
7. `a_blob_method_on_a_build_that_did_not_advertise_blobs_is_minus_32000` — the outbound half of
   Constraint 6, reachable by constructing a server with a hand-built capability set.

**Done when:** all four commands green; server-crate.md §5.3 gains two rows (`blob/put` and
`blob/get`: `Blobs`, no session, served).

## Task 16: the `BlobSource` resolver and the per-dialect encodings

**Files:** `crates/events/src/content.rs`, `crates/core/src/sink.rs`,
`crates/core/src/step.rs`, `crates/providers/src/provider.rs`,
`crates/providers/src/anthropic.rs`, `crates/providers/src/openai.rs`,
`crates/providers/src/shape.rs`, `crates/server/src/dispatch.rs`,
`crates/providers/tests/shape.rs`, `docs/design/providers-crate.md`.

Spec §2.6 (Ruling B6, the two dialect tables, the diagnostics), §2.8 (Ruling B7).

**The boundary problem.** `ContentBlock::Image` carries a hash, not bytes. The bytes are in SQLite,
which `providers` must never touch (`ALLOWED["providers"] == {"events"}`). And `ModelContext`
cannot carry them either: `project()` is a pure function of an `EventLog` (events-crate.md §6.1),
and `events` opens no database.

**Ruling B6: `shape()` gains a blob resolver parameter.**
`trait BlobSource { fn get(&self, hash: &BlobHash) -> Option<BlobBytes>; }` is defined in `events`
beside `ContentBlock` — it is part of what an `Image` block *means* — implemented by
`server::SessionStore`, and reaches `providers` the way a `ModelContext` does: as data `core` hands
over. `core::EventSink` (`crates/core/src/sink.rs:16-33`) gains
`fn blobs(&self) -> &dyn BlobSource`, which is a `core`-defined seam a layer above implements —
the direction CLAUDE.md's "Seams" section prescribes.

Shaping stays **pure relative to its inputs**: the resolver is an argument, like the context and
the params, and a fixture `BlobSource` keeps the shaping tests as offline as they are today.

Signature changes, all of them:
- `Provider::shape(&self, ctx, params)` (`crates/providers/src/provider.rs:24-28`) →
  `shape(&self, ctx, params, blobs: &dyn BlobSource)`; both impls
  (`anthropic.rs:42`, `openai.rs:32`) and both free functions (`shape.rs:306`, `:458`).
- The one production caller, `crates/core/src/step.rs:145`, passes `sink.blobs()`.
- The three `EventSink` impls gain `blobs()`: `MemorySink` (`crates/core/src/sink.rs:120`) and
  `InstantRecordingSink` (`crates/core/src/step.rs:613`) return an empty source;
  `StoreSink` (`crates/server/src/dispatch.rs:1281`) returns the store.
- `crates/providers/tests/{shape,end_to_end,live}.rs` pass a fixture source.

**Anthropic** (`shape.rs:229-259`) — one arm, replacing Task 11's interim drop:
`{"type":"image","source":{"type":"base64","media_type": mime,"data": <base64 of the resolved
bytes>}}`. Dimensions are **not** sent; Anthropic derives them. A hash the resolver cannot find is
**dropped and counted** as `image_dropped_unresolved`. Anthropic accepts image blocks inside
`tool_result.content` as well as in user messages, so the `ToolResult` path needs no special case.

**OpenAI-compatible** — and here the shape genuinely changes:

| Concern | Ruling |
|---|---|
| `user` message content | becomes an **array of parts** — `[{"type":"text",…},{"type":"image_url","image_url":{"url":"data:<mime>;base64,<data>"}}]` — **only when the message actually contains an image.** With no image it stays the plain `String` it is today, **byte for byte**. Most local servers this dialect exists to reach (llama.cpp, vLLM, Ollama, LM Studio) accept only the string form; emitting the array unconditionally would break every one of them for a feature they were not asked for |
| the coalescing merge at `shape.rs:489-509` | today it reads `last_value["content"].as_str()` and joins with `"\n"`. It must handle **string ∥ array**: if either side is an array the merged content is an array (text parts joined as today, image parts appended in surface order). **This line is where the change actually bites** |
| `assistant` content | unchanged — Ruling B1 makes an assistant `Image` unreachable; one in an imported log is dropped and counted |
| `tool` message content | a `{"role":"tool"}` message's `content` is a plain string with **no image representation at all**, so an `Image` inside a `ToolResult` is dropped and counted as `image_dropped_unsupported` on this dialect |

This is the same asymmetry §4.1/§4.2 already ship for `Thinking` blocks, handled the same way:
drop, count, surface. **`image_dropped_unresolved` is the sharper counter** — non-zero means the
blob table and the log disagree, i.e. the database is internally inconsistent. It should always be
zero and is worth an alert, not just a count.

**Ruling B7 (spec §2.8): a provider that cannot accept an image gets sent one anyway**, and the
endpoint's 400 travels the ladder that already exists — `ErrorClass::InvalidRequest`, which
`core::recovery` already maps. No new failure mode, no new code path. The rejected alternative
(`images: bool` on `ProviderProfile`) is the first row of a per-endpoint quirks config that
providers-crate.md §10 Q3 deliberately defers. The honest cost is Open Question **Q7**: a user
pastes a screenshot into a session pointed at a text-only local model and gets a hard turn failure
whose message comes from llama.cpp.

**Cache note, recorded not solved** (Constraint 5): an image inside settled history is re-sent as
base64 on every request. On the Anthropic path the rolling breakpoint (providers §4.1 marker 3)
covers it once the message is outside the current step, so it is paid once per session rather than
once per turn; on the OpenAI path caching is automatic and unaddressable, so it is paid per
request. Put this in a comment at the Anthropic arm.

**Tests first** (fixture `BlobSource`, no network, no database):
1. `an_anthropic_user_message_with_an_image_emits_a_base64_source_block` — and no dimensions.
2. `an_anthropic_tool_result_may_carry_an_image` — no special case needed.
3. `an_openai_user_message_without_an_image_is_byte_identical_to_today` — **the regression this
   whole ruling exists to prevent**; diff the shaped JSON against a golden fixture.
4. `an_openai_user_message_with_an_image_becomes_an_array_of_parts`.
5. `the_openai_coalescing_merge_handles_string_and_array_in_both_orders` — four cases.
6. `an_image_in_an_openai_tool_message_is_dropped_and_counted_unsupported`.
7. `an_unresolvable_hash_is_dropped_and_counted_unresolved_on_both_dialects`.
8. `shape_is_still_pure_given_its_inputs` — same context + same fixture source ⇒ byte-identical
   request, twice.

**Done when:** all four commands green; providers-crate.md §4.1, §4.2 and §4.4 carry the new rows
and counters, and **§9 limitation 4 is replaced in full** with spec §2.9's text — including the one
thing the original prediction missed: `shape()` takes a resolver, because the block carries a
content address and this crate may not open a database.

## Task 17: the jsonl blob prologue

**Files:** `crates/events/src/storage.rs`, `crates/server/src/store.rs`,
`crates/events/src/log.rs`, `crates/events/tests/worked_examples.rs`,
`docs/design/server-crate.md` §10 Q7.

Spec §2.5 (Rulings B5 and B5a).

An export that names blobs it does not carry is not a portable session; it is a manifest.

**Ruling B5: a jsonl export gains a blob prologue. Every blob line precedes every event line, in
the same file.** The format is the contract both producers write and `read_jsonl` reads:

```
{"blob":{"hash":"9f2b…","mime":"image/png","width":1024,"height":640,"size":184320,"data":"iVBORw0…"}}
{"seq":0,"session":"01JD…","at":1756…,"body":{"surface":{"type":"preamble", … }}}
```

The five reasons, each of which constrains the implementation:
- **One file**, because "one file is the whole truth" is what makes copying a session safe
  (server-crate.md §6.1). A sidecar directory would make an export a manifest plus a directory.
- **A prologue rather than inline**, because `Event` is `#[serde(deny_unknown_fields)]`
  (events-crate.md §8.1): an `Image` line carrying an extra `bytes` member would fail to re-import.
  A blob line is a **different top-level shape**, so `Event`'s encoding is untouched and every
  existing export — and every `jq` recipe over one — still reads.
- **Blobs first**, so a streaming reader materializes the bytes before it meets a reference to
  them: import needs no second pass and no deferred resolution.
- **The reader tells them apart by the presence of a `"blob"` key, checked *before* decoding** —
  the exact technique server-crate.md §5.1 prescribes for `ServerMessage`, because serde's
  `untagged` reports a useless "data did not match any variant". An `Event` has no `blob` field and
  `deny_unknown_fields` would reject one, so the two shapes cannot collide.
- **A missing hash is loud**: `JsonlError::MissingBlob { line, hash }` on import, never a silent
  hole — the same stance as `SeqOutOfOrder`.

Changes:
- `events` gains **exactly one function**: `EventLog::referenced_blobs(&self) -> BTreeSet<BlobHash>`,
  walking the log's `ContentBlock::Image` blocks. A `BTreeSet` so the prologue's order is
  deterministic (Constraint 16). **`events` still never touches a disk.**
- `read_jsonl`'s signature widens to return the decoded blobs alongside the `EventLog`, for the
  importer to store. It is not on any hot path.
- `write_jsonl` (`storage.rs:107-114`) stays **unchanged**; `SessionStore::export_jsonl`
  (`store.rs:1213-1218`) writes the prologue from the `blobs` table and then calls it.
- `JsonlError` gains `MissingBlob { line, hash }`; its `Display` and any exhaustive match on it
  gain arms.

**Two producers, one format (Ruling B5a).** gateway-crate.md §9 **removes `log/export` from the
wire**; `SessionStore::export_jsonl` survives as an in-process library function. So the second
producer is now **a client paging `log/events` from `Seq(0)`**, collecting `ContentBlock::Image`
hashes as it pages and issuing one `blob/get` per distinct hash. **A client-side export of a
session with images is not a pure paging loop**, and it can fail for a reason paging alone never
could (`-32008 UnknownBlob`). A client that cannot fetch a blob **must fail the export loudly**
rather than write a file whose prologue is short: a jsonl that silently drops an image is worse
than no jsonl, because it looks complete. This is the first real cost of gateway §9's argument and
it must be recorded there as well as here (Constraint 25).

**server-crate.md §10 Q7 is conditional on landing order.** If gateway §9 has landed, Q7's subject
is gone and this task adds nothing there. If it has not, Q7 gains spec §2.9's amendment paragraph.
Check, do not assume.

**Tests first:**
1. `referenced_blobs_walks_every_surface_body_and_the_journal` — the **four** surface bodies
   (`UserMessage.content`, `AssistantMessage.content`, `ToolResult` via `ToolOutcome::Ok`, and
   `Shadow` via **both** arms of `ShadowReplacement`) plus `JournalEvent::SteeringEnqueued`
   (`journal.rs:168`). This test is Objection **O1** made structural: gui.md §7.2's first draft
   said three, and the fourth is `Shadow`.
2. `an_export_with_images_round_trips_through_read_jsonl` — bytes identical, log identical.
3. `a_prologue_missing_a_referenced_hash_is_missing_blob_not_a_silent_hole`.
4. `an_export_with_no_images_is_byte_identical_to_today` — no prologue lines at all, so every
   existing `jq` recipe and the existing `export_jsonl_round_trips` test (`store.rs:2726`) pass
   unmodified.
5. `the_prologue_order_is_deterministic` — two exports of the same session are byte-identical.
6. `a_blob_line_is_recognised_by_its_key_before_decoding` — an `Event` line whose body happens to
   contain the string `"blob"` is still decoded as an `Event`.

**Done when:** all four commands green; `write_jsonl`'s signature is unchanged; `events` has no new
dependency.

## Task 18: `session/delete` on the wire, and the listing filter

**Files:** `crates/protocol/src/request.rs`, `crates/protocol/src/response.rs`,
`crates/protocol/src/error.rs`, `crates/protocol/src/lib.rs`,
`crates/server/src/dispatch.rs`, `crates/cli/src/render.rs`, `crates/cli/src/repl.rs`,
`crates/tui/src/render.rs`, `crates/tui/src/app.rs`, `docs/design/tui-crate.md`.

Spec §3.3 (the method, the filter, the summary), §3.4 (Ruling C5), §3.5, §5.1.

- `Request::DeleteSession { session }` — `#[serde(rename = "session/delete")]`, `Sessions`
  capability (**no new capability**: it names a session and is asked about one — spec §5.1),
  arms in `capability()`, `session()`, `method()`, `METHODS`.
- `Request::ListSessions` gains `hidden: HiddenFilter` (the type landed in Task 12). **A required
  field is a breaking wire change for any client that omits it. Pre-1.0 with no N-1 window
  (server-crate.md §5.2), that is the intended cost of the bump**, and both in-repo clients
  compile against the same constant.
- `Response::SessionDeleted { session, seq }` — **thin**, per server-crate.md §6.4.7's precedent:
  the durable evidence is the `SessionHidden` event on the stream.
- `SessionErrorKind::Hidden` (`crates/protocol/src/error.rs:157-171`) — **mirrors `Closed`
  exactly**: the request asked for a state transition that cannot happen, and idempotent success
  would claim an effect that did not occur.
- `PROTOCOL_VERSION` +1.
- `dispatch.rs`: the `DeleteSession` route arm over Task 12's `hide_session`, with the
  `StoreError::SessionHidden` → `ErrorData::Session { state: Hidden }` mapping in
  `map_store_error`; the `ListSessions` arm passes the filter through.

**Ruling C5 — `session/delete` does not close, and `session/close` does not hide.** All four
combinations are legal (spec §3.4's table): a live session the operator removed from their list is
odd but legal, and **it still streams to anyone subscribed**. A client that wants both sends both,
in that order. Making delete imply close would append a durable `SessionEnded { reason }` the
operator never chose a reason for — and `SessionEndReason` has three, none of which means "the user
tidied their picker". Two consequences to state in comments so nobody derives them wrong:
**hiding does not unsubscribe**, and **hiding does not affect the projection**.

**Exhaustive matches this task breaks — all fixed here:**

| file:line | Fix |
|---|---|
| `crates/server/src/dispatch.rs:511-…` `route` | the `DeleteSession` arm; the `ListSessions` arm gains the filter |
| `crates/cli/src/render.rs:510-518` `session_error_kind_tag` | `Hidden => "hidden"` |
| `crates/tui/src/render.rs:254-262` `session_error_kind_tag` | `Hidden => "hidden"` |
| `crates/tui/src/app.rs:1165-1345` `Response` router | the `SessionDeleted` arm |
| `crates/cli/src/repl.rs:333` and every `ListSessions` construction | the `hidden` field |

The REPL gains `delete <session>` and a `--hidden` argument on `list`, because it is the
conformance tool (cli-crate.md §4.1) and **a method it cannot call is a method nothing pins**
(spec §2.4's Ruling B3a reason 1, applied here). The TUI's picker **is not obliged to gain the
affordance** — spec §3.5 is explicit: "The TUI's picker gains the affordance when it wants it;
nothing here obliges it to."

**Tests first:**
1. `session_delete_appends_session_hidden_and_answers_thin` — the `stream/event` precedes the
   response (§6.2's ordering, per connection).
2. `a_hidden_session_is_omitted_by_default_included_on_request_and_alone_under_only`.
3. `deleting_an_already_hidden_session_is_minus_32001_with_state_hidden`.
4. `session_delete_on_a_closed_session_succeeds` — the common case.
5. `session_delete_does_not_close_and_session_close_does_not_hide` — Ruling C5, all four
   combinations reachable.
6. `a_hidden_session_keeps_streaming_to_a_subscribed_connection` — the consequence stated above,
   made a test, and it needs Part I's fan-out.
7. `a_hidden_session_resumes_with_bit_identical_context` — re-asserted at the protocol layer.
8. `methods_census` extended.
9. `a_corrupt_session_cannot_be_hidden` — Q5's cost, pinned rather than discovered.

**Done when:** all four commands green; tui-crate.md §12 **Q5 is replaced in full** with spec
§3.5's text; server-crate.md §5.3 gains the `session/delete` row whose residency cell is
**"no — it loads on demand"**, the first such cell in the table.

## Task 19: the client surface for images — conformance, placeholders, and the `Blobs` gate

**Files:** `crates/cli/src/command.rs`, `crates/cli/src/repl.rs`, `crates/cli/src/render.rs`,
`crates/tui/src/chat.rs`, `crates/tui/src/render.rs`, `crates/tui/src/app.rs`,
`crates/tui/tests/end_to_end.rs`.

Spec §5.3 (the second inbound-gating row), §2.7's silent-break list.

**The REPL gains `blob put <path>` and `blob get <hash>`** — the conformance half. Spec Ruling B3a
reason 1: "the REPL is the conformance tool (cli-crate.md §4.1), so a method it cannot call is a
method nothing pins." `blob put` reads a local file, base64-encodes it, sends it, and prints the
four derived values; `blob get` prints the metadata and the byte count, **not** the bytes. A `match`
on `&str`, no `clap` (cli spec §4).

**The TUI's silent-break fix.** `ChatItem::User { text, echo }` and
`ChatItem::Assistant { thinking, text }` (`crates/tui/src/chat.rs:103-124`) carry `String`s, so an
image-only message renders as an **empty bubble** — spec §2.7 names this as the dangerous half of
the list, because nothing breaks the build. Give the chat projection an explicit image affordance:
each item gains an image count (or a `Vec` of `(mime, width, height)`), and the renderer emits
`[image 1024×640 image/png]` alongside whatever text there is. **Silence is the failure mode; a
placeholder is not.**

**The gate (Constraint 6, spec §5.3's general rule).** `stream/event` carrying a
`ContentBlock::Image` arrives under `EventStream`, which is served — **but acting on the block
means issuing a request the server did not advertise.** So: render an inert placeholder and
**never call `blob/get`** without `Blobs`. In the TUI's case v1 never calls `blob/get` at all — a
terminal cannot render the bytes — so the rule is pinned from the other side: **no TUI code path
emits `blob/get` in either capability configuration.** The fetch half of §5.3's row belongs to the
web client (stage 5) and must be named in its plan; record that here rather than leaving it
implied.

**Tests first:**
1. `an_image_block_without_the_blobs_capability_renders_a_placeholder_and_fetches_nothing` —
   spec §5.3's named test.
2. `no_tui_code_path_emits_blob_get_in_either_capability_configuration` — a coverage assertion in
   the style of `crates/tui/tests/end_to_end.rs:1108`'s set-equality checklist.
3. `an_image_only_user_message_is_not_an_empty_bubble` — the silent-break fix, as a snapshot.
4. `repl_blob_put_then_get_round_trips_over_the_wire` — in `crates/cli/tests/end_to_end.rs`,
   against a real `Server` and a temp database.
5. The REPL's parser table gains the two verbs, plus an unknown-argument case.

**Done when:** all four commands green; the layer-2 coverage checklist's method set gains
`blob/put` and `blob/get` (via the REPL) and **not** via the TUI.

---

# Part IV — the measurement

## Task 20: record this plan's half of the gui.md §0 measurement

**Files:** `docs/experiments/README.md` (the **GUI client (web + daemon)** row),
`docs/design/gui.md` §7 (if anything was added beyond the pre-registered list),
`docs/design/protocol-amendments-gui.md` §8, §9, `CLAUDE.md`.

Follows [tui-crate-plan.md](tui-crate-plan.md) Task 10 and the **TUI row** of
`docs/experiments/README.md`, which is the model: it records the confirmation **and the one gap
found**, and it strikes a candidate that turned out not to be needed. Do the same shape here.

gui.md §0 makes the hypothesis falsifiable, and its first measurement is exactly this plan's
business:

> **(1)** The enumerated-additions list in §7 is the pre-registered prediction; **any method,
> event body, or content variant added beyond it is a recorded gap** written up the way
> tui-crate.md §12 records Q5 and Q6.

**What to record, for this plan's scope only** (measurements 2 and 3 — the Playwright suite and the
`NOT_PORTED` table — belong to stage 5 and are not this plan's to answer):

1. **The pre-registered list, checked item by item.** gui.md §7.1's four methods, §7.2's content
   variant, §7.4's `session/delete`, §7.6's workspace root. For each: predicted, landed, and at
   what cost. `turn/diff` is stage 9 and out of scope — say so rather than leaving it blank.
2. **Everything added beyond the list**, with the reason it was unavoidable. The honest inventory,
   known in advance from writing this plan, is:
   - `Capability::Blobs` and `Capability::Models` — two capabilities gui.md §7 did not enumerate,
     each required by CLAUDE.md's own gating rule (spec §5.2).
   - `Notification::ApprovalResolved` — enumerated by gui.md §5.3, not by §7.1's method table.
   - `ErrorData::UnknownBlob`, `SessionErrorKind::Hidden`, `HiddenFilter`, `SessionSummary.hidden`,
     `Response::SessionDeleted`, `Response::BlobStored`/`Blob`, `ModelProfileView` — the
     supporting vocabulary each ruled method needs.
   - `MAX_FRAME_BYTES` (Open Question **Q9**) — a behaviour change to a shipped path, made in an
     amendment about images.
   - `BlobSource` on `core::EventSink` and a fourth parameter on `Provider::shape` —
     providers-crate.md §9 limitation 4 predicted "both shaping tables gain a row and nothing else
     moves", and **one thing else moved**. That is a falsified sub-prediction and should be
     recorded as one.
   Whether these count as "beyond the list" or as its unavoidable implementation is the judgement
   the row must actually make, in writing, rather than dodge.
3. **The six claude-code acceptance criteria**, with the test that pins each and whether any
   required a design change beyond spec §1.
4. **`SurfaceEvent::VARIANTS` is still 5** (Constraint 1), and `surface_set_is_closed` never moved.
   The closed surface survived its first content-variant change — that is gui.md §0's "known
   before starting" clause, resolved.
5. **Objections O1 and O2, and the ten Open Questions** — which are closed, which are still open,
   and which changed shape. See the section below for the ledger this task updates.
6. **The version cost, actually paid:** how many `PROTOCOL_VERSION` bumps, and whether batching the
   two schema constants into Tasks 11 and 12 saved the developer-sessions §6.2 predicted it would.

**Done when:** the GUI row reads as a **partial result with a named scope** ("stages 2, 3, 7, 8 of
gui.md §8"), not a stub and not a claim about stages this plan did not touch; no doc references a
task or behaviour that shipped differently; CLAUDE.md's closed-surface and capabilities paragraphs
match reality; all four commands green.

---

## The claude-code acceptance criteria — behaviour, test, task

Spec §1.9 turns six lines of `../claude-code/CHANGELOG.md` into numbered behaviours **the design
must not exhibit**. Each line is a fix, i.e. a bug that existed, shipped by a product that built
exactly this feature. All six verified against the file, 2026-08-23.

| # | CHANGELOG | The behaviour that must not occur | Satisfied by | Named test | Task |
|---|---|---|---|---|---|
| 1 | `:161` | a reconnecting client re-sent a growing event backlog; a live session misreported as stuck | `from_seq` is the **client's** parameter and the range is closed at `[from_seq, snapshot)` (`dispatch.rs:972-980`) | `a_reconnect_from_the_last_rendered_seq_replays_nothing_already_seen` | **7** |
| 2 | `:371` | a viewer connecting after a permission prompt appeared is not shown it | spec §1.4 + §1.6 — and without §1.4 it is unreachable (Objection **O2**) | `a_connection_subscribing_mid_wait_is_sent_the_pending_approval` | **7** (needs **5**, **6**) |
| 3 | `:502` | a client joining mid-run sees an empty view of work in progress | everything a client renders is a projection of already-logged events (gui.md §4.1); the replay covers the turn so far with no gap at the snapshot | `a_connection_subscribing_mid_turn_sees_the_turn_so_far_then_the_rest_live` | **5**, re-run in **7** |
| 4 | `:633` | a client attaching to a terminal-hosted session waits for the next transition to learn the state | the server holds **no** renderable state outside the log, with exactly one exception — the pending approval, which is why §1.6 exists | `nothing_a_client_renders_is_reachable_only_through_a_future_event` (a **census**, not a scenario) | **7** |
| 5 | `:673` | state updates lost when a connection recovers | the log is the state and a reconnect replays it; the one at-most-once delivery was the prompt, and §1.6 makes it replayable, so there are now **zero** | `a_connection_that_drops_and_reattaches_mid_turn_loses_no_event_and_no_prompt` | **7** |
| 6 | `:3605` | new messages interleaving with the historical flush during the initial connection flush | §6.2's snapshot rule restated per connection; the seam path calls the **same** `subscribe_at_seam`, so it inherits the property rather than reimplementing it | `a_subscribe_at_a_turn_seam_replays_and_streams_with_no_gap_and_no_duplicate` | **5**, re-run in **7** |

A task may not be reported complete with its criterion's test absent or `#[ignore]`d.

---

## Objections and Open Questions

The spec carries **2 objections and 10 open questions**. Every one is either resolved by a task
here, or has the task that must surface it — and to whom — named.

### Objections

| # | What it says | Disposition |
|---|---|---|
| **O1** | gui.md §7.2 said `ContentBlock` reaches **three** of the five surface bodies. It reaches **four** — `UserMessage.content`, `AssistantMessage.content`, `ToolResult` via `ToolOutcome::Ok`, **and `Shadow` via both arms of `ShadowReplacement`** (`crates/events/src/surface.rs:298-318`), plus `JournalEvent::SteeringEnqueued` off the surface. The fourth is the one body whose payload **rewrites what the model sees** | **Resolved by Task 11** (`no_shadow_replacement_carries_an_image`, Ruling B2) and **structurally re-asserted by Task 17** (`referenced_blobs_walks_every_surface_body_and_the_journal`, which fails if the fourth is forgotten). gui.md §7.2 was already amended on 2026-08-23 to say four. **The ruling stands and the guarantee is deliberately weaker than the rest of the closed surface** — Global Constraint 4 says why, and Task 20 records that it stayed weak |
| **O2** | gui.md §5.4 undersells pending-approval-on-attach: "cheap" is true of the *registry* and false of the *delivery*. With §6.4.4's deferral rule a mid-approval attacher cannot complete `initialize`, so there is nothing to deliver the prompt to. Making §5.4 reachable requires promoting two frames to the turn's seams and sharing the store and the subscription set through an `Rc<RefCell<_>>` — **the single most invasive change in the spec** | **Resolved by Tasks 5, 6 and 7.** Task 5 *is* O2. gui.md §5.4 was already amended the same day to record the cost. The decision does not change (the alternative is re-shipping `CHANGELOG.md:371`), but the plan sizes it honestly: three tasks, the `RefCell` borrow rule as Global Constraint 9, and a test that the borrow never spans an `emit` |

### Open questions

| # | Question | Disposition in this plan |
|---|---|---|
| **Q1** | Does the emit sink still belong as a parameter with N connections? `handle_emit(from, msg, emit)` carries the connection twice and nothing enforces that they agree | **Left open, and Task 3 is the task that must surface it — to the reviewer, in its report.** The type-level fix is an `Emit<'_>` newtype pairing a `ConnectionId` with its sink, constructible only from a `Connections` entry; the spec declined it because it turns `handle`'s three-line collector into something with a constructor, and server-crate.md §6.4.1's rejected-alternatives table is explicit that the signature **is** the documentation. Revisit **the first time the pair is mismatched in review** — Task 3's report says so in those words |
| **Q2** | Should a turn survive every client leaving? | **Not this plan's to answer.** §1.8 rules that an empty connection set aborts at the next boundary, preserving `serve_stdio` exactly; Task 5 implements that. The alternative depends on the daemon's own lifecycle (does it exit when idle? after how long?) and is **owned by gateway-crate.md**, whose §6.6 already rules a 300 s idle shutdown. **Task 4's report raises it to the gateway plan's author**, because Task 4 is where the two lifecycles first touch |
| **Q3** | "Everything else defers" versus a five-minute turn: a mid-turn attacher can watch and answer an approval but cannot list, resume or create until the turn ends | **Left open and pinned by a test** (`a_mid_turn_session_list_still_defers_and_is_answered_after_the_turn`, Task 5), so a later widening is deliberate rather than accidental. The honest fix needs re-entrancy through `&mut Server` and a restructuring of `Server::route`. **gui.md §9 Q4 asks the same question from the product side and the two must be answered together** — Task 20 records this plan's evidence for that answer |
| **Q4** | Un-hiding | **Not shipped, and additive whenever it is wanted.** The shape is recorded in spec §3.1: a second journal variant `SessionUnhidden`, a `session/restore` method under `Sessions`, "highest-`Seq` of the two wins", and the `hidden_at` cache set to `NULL` in the same transaction — one `SCHEMA_VERSION` bump. A mistaken delete is already fully recoverable (readable, resumable, exportable, listable under `HiddenFilter::Only`). **Revisit the first time someone deletes the wrong row** |
| **Q5** | A structurally corrupt session cannot be hidden — the one session a user would most want out of their picker | **Accepted as option (a), and pinned by `a_corrupt_session_cannot_be_hidden` (Task 18)** so it is a known cost rather than a discovery. The spec leans (c) then (a): a per-row `session/list` degrade, which is **server-crate.md §10 Q8's already-decided-but-unimplemented change**. Task 18's report raises Q8 to whoever next touches `row_to_summary`, which is Q8's own stated handoff |
| **Q6** | `ContentBlock::Image` has no `size`, and `blob/get` is all-or-nothing | **Not added.** gui.md §7.2 rules four fields and spec §2.2 obeys. The cheaper of the two options is a `blob/stat` method (a `PROTOCOL_VERSION` bump, no surface change) rather than a fifth field (a `SCHEMA_VERSION` bump and a deviation from gui.md). **Nothing has measured the fetch yet** — Task 20 records that no measurement exists, which is the honest state |
| **Q7** | An image sent to an endpoint that cannot take one: a hard turn failure whose message comes from llama.cpp | **Accepted, per Ruling B7 (Task 16).** The fix is providers-crate.md §10 Q3's per-endpoint quirks config, deliberately deferred until local models are actually being run; adding an `images: bool` now would be the first row of a config that does not exist. **Task 16's report raises it to the providers-crate owner** with the observation that this is the second caller now waiting on that config |
| **Q8** | Blobs are never reclaimed; the file grows monotonically | **Accepted, per spec §2.3.** A reference count would be a second source of truth for a fact only the event bodies hold, and enumerating referrers means parsing every `body` in the database. The eventual answer is an offline `hephaestus vacuum` walking every session's `referenced_blobs()` — **which Task 17 adds anyway** — and deleting the complement: offline, explicit, never on the serving path. Not v1. Task 17's report notes that the hard half of `vacuum` now exists |
| **Q9** | `MAX_FRAME_BYTES` changes an existing invariant, and it lands in an amendment about images | **Given its own task (Task 14) for exactly this reason**, with its own tests and a report that states the behaviour change to a shipped path in isolation: a pathologically large `log/append` batch that works today starts being refused. The spec's own words — "it should be reviewed as its own thing rather than absorbed" — are the task's justification |
| **Q10** | `session/create` needs a `cwd`, and a browser has no filesystem | **ANSWERED, and dropped from the open list.** gui.md §7.6 (added 2026-08-23, same day) rules that **`Initialized` carries the daemon's workspace root**, and gui.md §7.1 lists it among the pre-registered additions. Spec §9 Q10 declined to add it unilaterally because gui.md §7 is a pre-registered list and anything beyond it is a recorded gap written up first — **that write-up is what caused the amendment**, which is gui.md §0's measurement working on day one. **Task 9 implements it.** One residual tension is carried into [Amendments](#amendments-this-plan-requires): spec §4.1's second reason argues that *nothing riding on the handshake can be capability-gated*, and gui.md §7.6 puts a field there anyway |

---

## Amendments this plan requires

Where the spec is wrong, ambiguous, or silent, this plan does not silently patch it. Each item
below names the section and the replacement or additional text, and the task that lands it
(Constraint 25).

**1. Spec §2.7's compile-error checklist is one row short.**
*Section:* protocol-amendments-gui.md §2.7, the production table ("Ten rows: the variant itself,
plus **nine** exhaustive matches across five crates").
*Defect:* `crates/cli/src/render.rs:356-365` (`format_content_blocks`) is an exhaustive production
match on `ContentBlock` and is not in the table. It is the exact counterpart of the listed
`crates/tui/src/render.rs:304-313`, and this file's `#[cfg(test)]` does not begin until `:667`, so
it is not test-only. Verified 2026-08-23.
*Replacement:* add the row —
`| crates/cli/src/render.rs:356-365 | format_content_blocks | format!("image {mime} {width}x{height} {hash}") — cli spec §8's content: shape |`
— and change the closing sentence to "**Eleven rows: the variant itself, plus ten exhaustive
matches across five crates** … Eight of the ten are a one-line arm; the two in `shape.rs` are the
actual work."
*Lands in:* **Task 11.**

**1a. Task 1's own exhaustive-match table is two rows short, and both are in a crate Task 1 may
not edit.**
*Section:* this plan, Task 1, the table headed "Exhaustive matches this variant breaks — all four
fixed in this task".
*Defect:* adding `Notification::ApprovalResolved` also breaks two exhaustive `Notification`
matches in `hephaestus-server` — `frame_labels` (an inline `#[cfg(test)]` labelling helper in
`crates/server/src/dispatch.rs`) and its twin in `crates/server/tests/streaming_e2e.rs`. Neither
is named. Confirmed 2026-08-25 by `cargo check -p hephaestus-server --all-targets`, which reports
`E0004: non-exhaustive patterns` twice, and independently by both the Task 1 and Task 2
implementers. A workspace-wide sweep for `Notification::` confirms these are the *only* two
undercounted sites: every other match either already carries a wildcard or is one of the four
correctly named.
*Why it matters beyond the count:* Constraint 24 requires every task to be independently
re-launchable from a partially-built tree. Task 1 alone, run from scratch against `aa51b2b`,
hits a compile break in a crate its own Files line does not list and its own text does not
mention. In this run it was masked — Task 2 happened to be editing `dispatch.rs` in parallel, so
the tree went green for a reason unrelated to Task 1's correctness. That is luck, not coverage,
and both implementers said so rather than letting it pass.
*Replacement:* add the two rows to Task 1's table, and add `crates/server/src/dispatch.rs`
(test helper only) and `crates/server/tests/streaming_e2e.rs` to Task 1's **Files** line — noting
that they are the one place Task 1 legitimately reaches into `hephaestus-server`, and that both
arms are real arms, never `_ =>`, per Global Constraint 2.
*Lands in:* **Split, and the split is the point.** The two match arms themselves —
`dispatch.rs`'s `frame_labels`, `streaming_e2e.rs`'s `label` — were applied by hand during
Round 1 (2026-08-25), Constraint 2 reasoning included as a comment at each site; that half was
true. **Task 1's own text was not touched at the time.** This line previously read "already
applied 2026-08-25" for the whole amendment, which over-claimed: a re-launched Task 1 reads
its Files line and its table, neither of which had been edited, so it would still miss both
files and hit the same `E0004`s this amendment exists to prevent (Constraint 24). The
replacement above — the two table rows and the two Files-line entries — is applied to Task 1's
own text in the adversarial-review pass that caught this line's over-claim (2026-08-25).
*General lesson, for every remaining task in this plan:* neither the plan's break tables nor any
audit of them produced by reading is trustworthy for a change that adds an enum variant or alters
a signature. Make the change, let the **compiler** enumerate the breaks, and brief from that list.

**2. Spec §1.6's `PendingApproval` cannot satisfy Ruling A4 as written.**
*Section:* protocol-amendments-gui.md §1.6, the `struct PendingApproval` block.
*Defect:* Ruling A4 requires `approval/resolved` to reach "every connection that was sent the
request", and §1.5's rejected-alternative 3 (reason 2) turns specifically on a connection that
**unsubscribes while its dialog is open** still being dismissed. That set is therefore not
recomputable from `Subscriptions` at exit time, and the struct does not retain it.
*Replacement:* add a fourth field to the block, with the doc comment given in Task 6's text
(`sent_to: Vec<ConnectionId>` — a `Vec` in `ConnectionId` order, never a `HashSet`).
*Lands in:* **Task 6.**

**3. Spec §1.3 does not state the dispatch loop's termination condition under N connections.**
*Section:* protocol-amendments-gui.md §1.3, after the `Connections` block.
*Gap:* with `Server` holding a persistent `Sender<Inbound>` so connections can clone one, the
inbound channel never closes, so `transport.rs:217-219`'s "`None` means the connection is over"
no longer terminates anything.
*Additional text:* "**The dispatch loop returns when `Connections` becomes empty**, not when the
inbound channel closes — `Server` holds a `Sender` so the channel cannot close. This is §1.8's
predicate applied to the loop as well as to the turn, and it preserves `serve_stdio` exactly: one
connection, reader EOF, `Disconnected`, set empty, return. The three functions the seam needs are
`Server::inbound_sender`, `transport::spawn_connection` and `transport::dispatch_loop`; `serve`
is re-expressed over them and keeps its signature."
*Lands in:* **Task 4.**

**4. `Response::Initialized.workspace` has no specified shape anywhere.**
*Sections:* gui.md §7.6 rules the field's existence; protocol-amendments-gui.md §4 does not
specify it, having argued against it in §4.1 and recorded it as Q10.
*Additional text (a new spec §4.6, "The workspace root"):* the field is
`workspace: Option<String>`, a canonicalized absolute path; `None` on a build that was never told
one (a bare `Server::handle` test server), `Some(path)` in production, set by `cli::server_for`
from the canonicalized process cwd. `Option` rather than a fabricated default because
`session/create` records the string in `SessionStarted { cwd, … }` — a lie in the log, permanently
(web-client.md §6.1's rejected-options table).
**And the tension must be recorded, not resolved by silence:** spec §4.1's reason 2 argues that
*nothing riding on the handshake can be capability-gated*, and §9 Q10 says that if the workspace
is added the author "would expect it to be a `workspace/describe` method under a capability rather
than a field". gui.md §7.6 ruled the field. This plan implements gui.md's ruling and records the
carve-out: **the gating rule binds affordances — an inbound datum whose only use is an action the
client could take — and the workspace root is an identity fact about the server with no action
attached, so there is nothing to gate.** If a later addition to `Initialized` *does* carry an
affordance, §4.1's reason 2 applies to it in full and `workspace` is not a precedent.
*Lands in:* **Task 9.**

**5. Spec §7's stage numbers are pre-amendment, and gui.md §8 already says whose job that is.**
*Section:* protocol-amendments-gui.md §7, first paragraph and coupling 2.
*Defect:* it reads "gui.md §8 orders the work: **1** gateway, **2** multi-client, **3** `ts-rs`,
**4** web client, **5** TUI discover-or-start, **6** image, **7** `session/delete` + `models/list`
… The four amendments here are stages 2, 6 and 7", and coupling 2 says B and C sit "adjacently at
stages 6 and 7". gui.md §8 was amended the same day and now carries an explicit **renumbering
table** mapping every old item to its current one, with the ruling: *"A citation in
`gateway-crate.md`, `protocol-amendments-gui.md` or `web-client.md` to an §8 item resolves through
this table; **the plans correct their own citations as they go**, and nothing else needs
renumbering."* This plan therefore uses the **current** numbers throughout — stages **2, 3, 7 and
8** — and this amendment is the correction gui.md licensed, not a discovery.
*Replacement:* in spec §7, "The four amendments here are stages **2, 3, 7 and 8**", with the
current ten-item order restated. Coupling 2's argument is unaffected — B and C are still adjacent,
now at **7 and 8**. Couplings 1 and 3 are unchanged.
*Lands in:* **Task 20** (the documentation-closure task), or earlier if a task trips over it.

**6. gui.md §8's own closing sentence was not renumbered.**
*Section:* gui.md §8, the last line before the horizontal rule.
*Defect:* it reads "The three expensive items are 2 (reopens a ruling), **5** (changes how every
existing client starts), and **6** (touches the closed surface across three crates)." Those
descriptions are the **pre-amendment** items 5 (TUI attach) and 6 (`ContentBlock::Image`); under
the renumbering table in the same section they are now **6** and **7**. As written, the sentence
points at "web client" and "TUI attach" while describing something else. The renumbering note two
paragraphs above covers citations *in the three crate specs* and does not cover §8's own prose.
*Replacement:* "The three expensive items are 2 (reopens a ruling), **6** (changes how every
existing client starts), and **7** (touches the closed surface across three crates)."
*Lands in:* **Task 20.** It is one line, and it is in the parent decision record, so it is worth
raising to the maintainer rather than editing silently — the report says so.

**7. Spec §7's `ts-rs` note and gui.md §8's ordering cannot both hold.**
*Sections:* protocol-amendments-gui.md §7's closing paragraph; gui.md §8 stages 3 and 4.
*Defect:* spec §7 says stage 3's codegen "should land after whichever of these four lands last, or
it commits generated TypeScript for a protocol that is about to change four times." Under the
amended gui.md §8, the codegen is stage **4** and two of this plan's amendments (image at 7,
`session/delete` at 8) land **after** it — so the codegen will be regenerated at least twice
regardless.
*Replacement:* "Stage 4's `ts-rs` codegen commits TypeScript for a protocol that this plan changes
**twice more** (stages 7 and 8), so the drift test must be written to make a regeneration a
one-command, reviewed change rather than a manual sync — that is the drift test's job and it is
the reason gui.md §4.2 committed the output. Stage 5's web client pins `PROTOCOL_VERSION` and will
be refused at `initialize` by any daemon built after stages 7 or 8 until its bindings are
regenerated; that refusal is the mechanism working."
*Lands in:* **Task 20**, and it is a note for the stage-4 plan's author.

**8. Spec §6.2's batching ruling is applied to the constants, not to the whole of B and C.**
*Section:* protocol-amendments-gui.md §6.2, second ruling.
*Refinement (not a re-decision — the ruling permits both):* the developer cost the ruling names is
paid once per **constant**, so batching the two event-vocabulary deltas into one task (Task 11) and
the two SQL deltas into one task (Task 12) buys the whole of the ruling's benefit without putting
a seven-crate change into one implementer session, and without producing a task that cannot be
re-launched from a partially-built tree. The rest of B and C stay separate. Full argument in
[Version accounting](#version-accounting--the-global-sequence).
*Lands in:* this plan; recorded in the spec by **Task 20**.

**9. Spec §1.2's `ConnectionId` doc comment states a Task-4 fact in the present tense on a type
that lands at Task 2.**
*Section:* protocol-amendments-gui.md §1.2, the `ConnectionId` doc comment block.
*Defect:* "Minting is the listener's; `serve` mints exactly one" was true of the *design*
(spec §1.3 rules that Task 4's `transport::spawn_connection` mints one `ConnectionId` per
accepted connection) but false of the *tree* at every point between Task 2 (which lands the
type) and Task 4 (which lands the minter) — `crates/server/src/transport.rs` names no
`ConnectionId` at all until then. Task 1's own text instructs "copy the doc comments verbatim,"
so the false claim was carried unmodified from spec to code (`crates/server/src/subscriptions.rs:17`,
before this pass), where `#![deny(missing_docs)]` would have caught the comment's *absence*
but has no way to catch its *falsity* — a doc comment existing is not the same fact as a doc
comment being true, and nothing enforces the second one.
*Replacement:* the block's doc comment now reads: "Minting will be the listener's, starting at
Task 4: `transport::spawn_connection` mints one per accepted connection and hands it to
dispatch on the `Inbound::Connected` frame (§1.3, below). **Not yet, though** — as of Task 2
(the task that lands this type), `transport.rs` does not construct a `ConnectionId` at all, and
the only value actually in use anywhere is the `LOCAL` constant below." Applied identically to
`crates/server/src/subscriptions.rs`'s copy (adjusted only to cross-reference this document by
name, since the code copy cannot say "below").
*General lesson:* "copy verbatim" is right for keeping a spec and its code in sync, but a
verbatim copy of a claim that names a *future* task is only true starting at that task — a
doc comment landing at task N stating what becomes true at task N+k should say so explicitly
("as of task N, X; task N+k makes X true"), not assert the end state as already present. Worth
naming here because the failure mode is invisible to every automated gate this plan already
runs: `cargo doc --workspace --no-deps` and `#![deny(missing_docs)]` both only check that a doc
comment *exists*, never that it is *true*.
*Lands in:* this adversarial-review pass (2026-08-25) — `crates/server/src/subscriptions.rs`
and this spec's own §1.2 block, in the same change.

**10. Global Constraint 15's "add the vocabulary, bump, emit later" precedent is directional,
and the plan never says so.**
*Section:* this plan, Global Constraints, Constraint 15.
*Defect:* Constraint 15 licenses landing a vocabulary item before anything uses it — "Adding a
vocabulary item that nothing yet emits **is** the change (precedent: server-split-plan Task 1
added `Response::Steered`/`Interrupted`/`ApprovalRecorded` and bumped 0 → 1 five tasks before
anything emitted them)." The named precedent is SERVER -> CLIENT: a `Response` variant only
dispatch can construct, which a client cannot forge by hand. `ContentBlock::Image` (Task 11) is
this plan's first INBOUND vocabulary item landed under that same licence, and inbound is exactly
backwards from the precedent — a client can put an `Image` block in `turn/submit`'s,
`turn/steer`'s, or `log/append`'s content the moment the variant exists on the wire, whether or
not `Capability::Blobs` (Task 15), the `blobs` table (Task 12), or ingest validation (Task 13)
have landed. Spec §5.3's rule — "the capability that gates an affordance gates every inbound
datum whose only use is that affordance" — is written and tested only for the OUTBOUND
direction: Task 19's placeholder-rendering test on the client, gated by whether the SERVER
advertised `Blobs`. Nothing names an inbound gate for the interval between Task 11 (lands the
variant) and Task 15 (lands `Capability::Blobs`, the thing that would gate it for real).
Confirmed exploitable, not merely theoretical: a raw `turn/submit` carrying
`{"type":"image","hash":"../../../../etc/passwd","mime":"text/html","width":0,"height":0}` was
accepted at `4de0ef4` (Task 11 landed, Task 15 not) and reached the append-only events table —
Global Constraint 3 makes that write permanent. At `c0b47ae` (before Task 11) the identical line
was refused with `unknown variant 'image', expected 'text' or 'thinking'`; Task 11 is what
opened the hole, by adding inbound vocabulary under a licence that was only ever proven for the
outbound direction.
*Replacement:* append to Constraint 15, directly after the `Response::Steered`/`Interrupted`/
`ApprovalRecorded` precedent sentence: "This precedent is directional: it licenses 'add the
vocabulary, bump, emit later' only for SERVER -> CLIENT types, which a client cannot forge by
hand — the whole reason five tasks could pass before anything emitted them safely. A vocabulary
item a CLIENT can put on the wire has no such interval: from the moment it deserializes, it is
also a datum dispatch must decide whether to accept, store, or refuse. `ContentBlock::Image`
(Task 11) is this plan's first inbound vocabulary item, and spec §5.3's rule must be applied to
the inbound half in the SAME task that lands the variant, not deferred to Task 19 (the outbound,
client-side half only) or assumed to wait for Task 15 (when the real `Capability::Blobs` gate
becomes nameable). Until Task 15 lands, every inbound request whose content carries a
`ContentBlock::Image` must be refused outright — there is no partial-credit gate available
before then, because there is nothing yet built to honor a `Blobs`-served answer either way."
Proof: `crates/server/src/dispatch.rs`'s `BLOBS_SERVED`/`request_carries_image`/
`image_blocks_refusal` (Fix 1, adversarial review 2026-08-25, a stopgap named to be deleted the
moment Task 15 lands) and `transport::tests::
the_hostile_image_wire_line_is_refused_by_real_serve_and_appends_nothing`, which replays the
exact line above against the real `serve` topology.
*Lands in:* the stopgap code lands in this adversarial-review pass (2026-08-25), because Task 11
has already landed without it. The correction belongs in Task 11's own text — it is the task
that adds inbound vocabulary and should have named its own gate — but Task 11 is done, so this
amendment records the gap at Constraint 15 instead of rewriting a completed task's history; Task
15 is where the stopgap constant this pass adds is deleted in favor of the real
`self.capabilities.serves(Capability::Blobs)` check (see `BLOBS_SERVED`'s own doc comment for
the exact two call sites Task 15 must change).

**11. Task 3's "zero edits to existing test bodies" criterion is unsatisfiable by construction.**
*Section:* this plan, Task 3, the "Done when" line.
*Defect:* Task 3 gives `handle_emit` a new, required, leading parameter —
`handle_emit(&mut self, from: ConnectionId, msg: ClientMessage, emit: ..)`, where it was
`handle_emit(&mut self, msg: ClientMessage, emit: ..)` — and, in the same breath, requires
"`cargo test --workspace` green with **zero** edits to existing test bodies." A required
signature change and zero edits to every existing caller of that signature cannot both hold, in
Rust or in any statically typed language: a call written against the old arity does not compile
against the new one. Verified directly against this plan's own landed diff (`git diff c0b47ae
HEAD -- crates/server/src/dispatch.rs`, 2026-08-25): before Task 3, `dispatch.rs`'s
`#[cfg(test)] mod tests` called the two-argument `handle_emit(msg, emit)` at **10** existing
call sites and constructed the pre-Task-3 `Inbound::Frame { msg }` (no `connection` field) at
**3** more — every one of the 13 needed an edit to keep compiling, and the landed diff shows
exactly that happening, e.g. `b.handle_emit(msg(id, request), ..)` became
`b.handle_emit(ConnectionId::LOCAL, msg(id, request), ..)`. The criterion was not met, could not
have been met by any correct implementation, and the tree is green anyway — because the
criterion as worded was never the property that actually mattered.
*Why it matters beyond the count:* Constraint 24 requires a task's completion criteria, not a
diff, to decide whether it is finished — but a criterion that contradicts the task's own primary
change (a new required parameter) cannot be satisfied by any implementation, correct or not. Left
as worded, it either gets silently ignored (as it was here) or sends a re-launched session
hunting for a way to avoid a compile error the task itself requires, or misleads whoever reads
Task 3 as a template for how the NEXT signature-changing task should state its own criteria.
*Replacement:* reword Task 3's "Done when" line to: "**Done when:** `Server` has no `handshaken`
field; `cargo test --workspace` green; `Connections` is a `BTreeMap` (Constraint 16); and the
BEHAVIOURAL claim underneath the old wording — `Server::handle`'s `Vec` output is byte-identical
to before this task, for every existing caller of `handle` (Ruling A2) — holds, pinned by
`handle_and_handle_emit_produce_identical_frames`. Every pre-existing call to the OLD
two-argument `handle_emit`, and every pre-existing construction of the OLD connection-less
`Inbound::Frame`, necessarily gains one argument/field each — that is this task's own signature
change working as intended, not a defect to avoid. 'Zero edits to existing test bodies' was true
of the alternative Ruling A2's own rejected-alternatives table names and rejects (an
`emit`-holding `Server` field, avoided precisely because the signature IS the documentation) and
false of the one actually chosen; state the invariant that must survive a required signature
change, not an implementation detail the change itself makes impossible to preserve."
*General lesson:* the same one Amendment 1a already drew, from the other side — neither the
plan's own criteria nor an audit of them is trustworthy for a change that alters a signature.
Here the unreliable artifact was not a missed break (1a's case) but a criterion that can never
be literally true; both are symptoms of writing implementation-shaped criteria for a
signature-shaped change instead of stating the behavioural invariant directly.
*Lands in:* this adversarial-review pass (2026-08-25), correcting Task 3's own "Done when" text.
No code changes: `handle_and_handle_emit_produce_identical_frames` already pinned the
behavioural property correctly when Task 3 landed, and needs no change here.

**12. A hazard for Task 4: `handle_inbound`'s `emit` is connection-blind.**
*Section:* protocol-amendments-gui.md §1.3 (Ruling A2); this plan, Task 4.
*Gap:* Ruling A2 states "`emit` stays the originating connection's sink; fan-out to *other*
connections goes through `Connections`," and Task 4's own text builds that fan-out inside
`notify_subscribers`/`StoreSink::flush_appended`, not inside `handle_inbound`. But
`Server::handle_inbound` (`crates/server/src/dispatch.rs:546-562`) already has three of its four
`Inbound` arms carrying a `connection` that need not be the same one `emit` writes to, and does
nothing with the distinction:
```rust
Inbound::Malformed { id, error, .. } => {
    emit(error_frame(id, error));  // `connection` is discarded by the `..` above
}
Inbound::Frame { connection, msg } => {
    self.handle_emit(connection, msg, emit);  // `connection` reaches the handshake gate
    // correctly, but every frame `handle_emit` PRODUCES still leaves through this SAME
    // `emit` — not a sink selected by `connection`.
}
```
This is invisible today only because `transport::serve`'s single-connection loop tags every
frame `ConnectionId::LOCAL` and always supplies `LOCAL`'s own writer as `emit` — `connection`
and "whichever connection `emit` writes to" coincide by construction, everywhere `handle_inbound`
is called in production. Task 4's `dispatch_loop` drives the SAME `handle_inbound` over N
connections, multiplexing frames from different readers onto one channel: a `Malformed` line
from connection 7, or a `Frame` popped for connection 7 while the loop's own `emit` closure
happens to be wired for connection 0, is answered on connection 0's writer — connection 7's own
malformed-line error, or its own request's response, silently delivered to the wrong client.
*Additional text (recorded as a plan-level hazard on `handle_inbound`'s existing signature,
since spec §1.3 does not name it and Ruling A2 does not yet need to):* "**Hazard for Task 4:**
`Server::handle_inbound`'s `emit` parameter is connection-blind — one sink, handed once by the
caller — while `Frame` and `Malformed` each carry a `connection` that need not match it, and
`Malformed`'s arm discards its `connection` field via `..` outright. Task 4's `dispatch_loop`
must either give `handle_inbound` a way to pick `emit` BY `connection` (a lookup into
`Connections`, not a single parameter), or stop discarding `Malformed`'s `connection` field and
route its error frame the same way — before N connections make 'whichever `emit` the caller
happened to pass' the wrong answer instead of a tautology."
*Lands in:* this adversarial-review pass (2026-08-25), as a hazard recorded for Task 4's
implementer. Not fixed here: this fix pass's scope is proven bugs (Fixes 1–5), each reproduced
by a probe against the tree as it stands, and this hazard has no probe today —
`transport::serve`'s single-connection invariant makes "connection 7's response reaches
connection 0" structurally unreachable until Task 4's minter and multi-connection
`dispatch_loop` exist to produce a connection 7 and a connection 0 at the same time.

**13. Task 4's own text says `attach_control_writer`/`detach_control_writer` "retire"; Fix 5
means they do not, and completing Task 4 as written would have broken `LOCAL`'s fan-out.**
*Section:* this plan, Task 4, the `Server::inbound_sender` bullet: "...the per-connection writer
no longer arrives through `attach_control_writer` but through the `Connected` frame (Ruling A1),
so `attach_control_writer`/`detach_control_writer` retire."
*Defect:* that sentence is true for every REMOTE connection and false for `ConnectionId::LOCAL`.
`Connections::connect` (Fix 5, adversarial review 2026-08-25 — landed before this pass, in the
same change as `Connections::disconnect`'s and `handshaken`'s own Fix 4/Fix 5 hardening) refuses
to install a writer for `LOCAL` at all, even one arriving correctly through a real `Connected`
frame off `transport::spawn_connection`: `Server::inbound_sender()` returns a `pub`, clonable
`Sender<Inbound>`, so nothing stops a caller from feeding it a hand-built
`Connected { connection: ConnectionId::LOCAL, .. }`, and honoring that write would (a) reset
`LOCAL`'s `handshaken` flag on an otherwise-idle bare `Server`, breaking Global Constraint 11's
byte-identical output, and (b) give fan-out a real writer to route `LOCAL`'s frames through
*beside* `handle_emit`'s own `emit`, delivering every fanned-out frame to `LOCAL` twice — see
`Connections::connect`'s own doc comment, which spells out both failure modes. `LOCAL` therefore
stays permanently writer-less in `Connections`, by construction, for every caller — including
the entirely legitimate one, `transport::serve` calling `spawn_connection(.., ConnectionId::LOCAL,
..)` on its own single connection. That is exactly the writer `attach_control_writer` supplies
instead: `serve` (`crates/server/src/transport.rs`) calls
`server.attach_control_writer(spawned.writer.clone())` immediately after `spawn_connection`
returns, and `Server::local_writer` (not a `Connections` entry) is what
`notify_subscribers`/`StoreSink::flush_appended` route `LOCAL`'s share of a fan-out through.
Verified by reading through the full call graph, not merely asserted: `dispatch.rs`'s own
`local_writer` field doc states the property directly ("`Connections` never gives `LOCAL` a
registered writer... so this is the ONLY way a fanned-out `stream/event` reaches a
`serve`-driven connection instead of `Server::handle`'s own collector").
*Why it matters beyond the naming:* had this pass followed Task 4's sentence literally and
deleted `attach_control_writer`/`detach_control_writer`, a `serve`-driven single connection would
have kept handshaking and appending correctly (those go through `handle_emit`'s own `emit`
unconditionally) but silently stopped receiving fanned-out `stream/event`s the moment another
part of the same turn (or a second `log/append` call) tried to notify a `LOCAL` subscriber
through a writer that no longer existed — a regression `transport.rs`'s own real-socket/pipe
tests would have caught, but the pure-`handle` tests (which never attach a writer at all) would
not have, since `Server::handle`'s own contract is unaffected either way. This is the same shape
of gap Amendment 12 recorded one layer up: a plan sentence that was true of the design's shape in
the abstract, contradicted by a concrete hazard the adversarial-review passes (Fix 4, Fix 5) had
already found and fixed by the time an implementer sat down to do the literal thing the sentence
said.
*Replacement:* the `Server::inbound_sender` bullet's closing clause should read: "...the
per-connection writer for every REMOTE connection now arrives through the `Connected` frame
(Ruling A1). `ConnectionId::LOCAL` is the one exception: `Connections::connect` refuses to
register a writer for it at all (Fix 5) — installing one would both let a forged
`Connected { connection: LOCAL, .. }` reset its `handshaken` flag and double-deliver every
fanned-out frame once `Server::handle`'s pure-`Vec` contract requires `LOCAL` to stay
writer-less in the registry. `attach_control_writer`/`detach_control_writer` do NOT retire —
they widen, exactly as their own doc comments already say: `serve` uses them as `LOCAL`'s
dedicated writer-attachment (`Server::local_writer`), a role distinct from, and additional to,
their pre-existing job of arming the mid-turn control-ack channel."
*Lands in:* this pass (2026-08-27), correcting Task 4's own text. No code change accompanies
this amendment: `dispatch.rs`'s `Connections::connect`, `Server::attach_control_writer`,
`Server::detach_control_writer` and `Server::local_writer` already implement and document the
corrected behaviour — Fix 5 landed before this pass began, and this amendment's whole content is
bringing Task 4's prose into agreement with code that was already right.

**14. `dispatch_loop`'s termination predicate trusted `Connections::is_idle()` alone — dishonest
once a caller can admit connections concurrently with dispatch.**
*Section:* this plan, Task 4, `transport::dispatch_loop`'s own design ("returns once the
connection set becomes idle").
*Defect:* `spawn_connection` sends `Inbound::Connected` before `Connections` registers anything —
registration happens a full `dispatch_loop` iteration later, inside `handle_inbound`. Between
those two moments, `connections_idle()` can read `true` while a `Connected` (and, if its reader
thread is fast, that connection's first `Frame` right behind it) is already sitting in the
channel, unread. Measured directly, deterministically (queued before `dispatch_loop` ever ran,
not a race): connection 1 connects then disconnects; connection 2's `Connected` and its first
frame are already queued behind connection 1's `Disconnected` — `connections_idle()` read `true`
the instant connection 1 was evicted, and the loop returned having never looked at connection 2's
already-queued frames. Task 4's own design did not anticipate this because nothing drove
`dispatch_loop`/`spawn_connection` for more than one connection concurrently until `gateway`'s own
`Listener::run` was rewired onto this seam (see the "After Task 20" note on `gui.md §8 stage 1`,
below) — the gap was latent in the seam from the day it landed, reachable only once a caller
actually exercises it that way.
*Fix:* `spawn_connection` and `dispatch_loop` both gained a `pending: &AtomicUsize` parameter,
shared by every `spawn_connection` call a caller makes against the same `dispatch_loop`.
`spawn_connection` increments it as the very first thing it does — before its `Connected` send,
before either thread is spawned. `dispatch_loop` decrements it the moment it actually *receives*
(not merely handles) the matching `Connected`, and its termination check is
`connections_idle() && pending == 0`, evaluated BEFORE each blocking receive rather than after —
which also closes a second, independent failure mode: called with `pending` at 0 and the set
already idle, the loop now returns immediately instead of blocking forever on a receive with no
timeout (`Server` exposes none). One degenerate edge remains, and is documented on
`dispatch_loop` rather than closed: a frame sent directly through the `pub`
`Server::inbound_sender()`, for a connection nobody admitted through `spawn_connection`, carries
no matching `pending` increment — it is not lost (`Server` retains its own inbound `Sender` for
its whole lifetime, so the channel never closes and the next `dispatch_loop` call drains it), but
it can still cause an early return. Closing that edge fully needs `Server` to expose a
non-blocking receive it does not have today (`InboundChannel::try_recv`/`recv_timeout` already
exist, `crates/server/src/controls.rs:134,139`, but are private to that module) — a
`dispatch.rs`/`controls.rs` change, out of this fix's own scope.
*Lands in:* round 3 packet (2026-08-28). `crates/server/src/transport.rs`: `spawn_connection`,
`dispatch_loop`, `serve` (threads `pending` through; behaviour unchanged for the N=1 case), and
three new tests pinning all three measured edges directly
(`dispatch_loop_returns_immediately_when_nothing_was_ever_admitted`,
`a_stray_disconnected_for_a_never_admitted_connection_ends_the_loop_quickly_but_is_not_lost`,
`dispatch_loop_does_not_abandon_a_connection_queued_behind_a_departing_one`).

**15. Round 3A packet: the multi-client admission fix (Amendment 14) shipped nine further
defects, one critical.**
*Section:* this plan, Task 4 (`transport::spawn_connection`/`dispatch_loop`) and the "After Task
20" note on `gateway`'s `Listener::run` rewiring, both amended again by this pass.
*Defects, fixes, and proof* (probes named are the adversarial review's own reproductions; each
is now pinned by a test):
1. **CRITICAL — the daemon panicked on the first turn requesting approval.** `Listener::run`'s
   rewiring onto `spawn_connection`/`dispatch_loop` (Amendment 14) never called
   `Server::attach_control_writer` on that path — only `transport::serve` did.
   `ControlInbox::send` (`controls.rs:309`) is `self.writer.as_ref().expect(...)`, so
   `ChannelApprover::request_approval` (any turn asking for approval) and `classify_mid_turn`
   (any mid-turn `turn/interrupt`/`turn/steer`/`approval/respond`) panicked the dispatch thread,
   taking every connected client down with it. *Fix:* the relay thread now hands each
   connection's own writer sender to `run`'s thread over a second channel; `run` attaches it
   before calling `dispatch_loop`. *Test:* `gateway` cannot itself construct a turn that asks
   for approval — it may not depend on `hephaestus_core` (this plan's own crate-graph
   boundary), and `EchoIngredients`, the only `AgentIngredients` it can legally reference,
   never proposes a tool call — so the reproduction lives in `crates/server/src/transport.rs`'s
   own tests instead, which already depend on `hephaestus_core` and already own both
   primitives `Listener::run` composes:
   `gateway_shaped_admission_without_attach_control_writer_panics_on_approval` (probes A/B) and
   `..._with_attach_control_writer_serves_the_approval_request` (probe C). This is a gap in the
   test surface, not only in the one fixture: no crate in this workspace's dependency graph may
   both drive a `gateway::Listener` and construct a custom `Provider`, so a true end-to-end
   regression test for this exact defect cannot be written anywhere today. *Known second-order,
   recorded not fixed:* `classify_mid_turn` still ignores which connection a mid-turn frame
   arrived on and acks through the single attached writer, so under multiplexing client B's
   interrupt ack can reach client A's socket — the `send_to(connection, frame)` work Tasks 5/6
   own.
2. **`pending` underflowed to `usize::MAX` on a stray `Connected`, wedging `dispatch_loop`
   forever** (PROBE H: "returned=false pending=18446744073709551615"). `dispatch_loop`
   decremented `pending` unconditionally on any `Connected`, including one with no matching
   `spawn_connection` increment. *Fix:* the decrement now saturates at zero
   (`fetch_update` + `saturating_sub`) instead of wrapping.
3. **Two termination edges still blocked forever** (PROBE J1, J2). J2: `spawn_connection`
   spawned its writer thread — the one fallible step in the function — BEFORE sending
   `Connected`, so a spawn failure there left `pending` incremented with nothing that could
   ever match it. *Fix:* `Connected` is now sent before either thread is spawned. J1: a
   `Disconnected` for an id arriving before that same id's own `Connected` does (reachable only
   via a direct, hand-built `Inbound` sequence on the `pub` `Server::inbound_sender` — no real
   caller can produce this ordering) re-registered a phantom connection nothing would ever
   report gone again, so `connections_idle()` never read `true` again. *Fix:* `dispatch_loop`
   now tracks, for its own call only, which ids it has seen a `Disconnected` for with no
   intervening `Connected`, and refuses to register a `Connected` for one. Both pinned by new
   tests in `dispatch_loop`'s own module; closing J1 fully across separate `dispatch_loop`
   calls would need a tombstone inside `Connections` itself (`dispatch.rs`), out of this fix's
   scope for the same reason as Amendment 14's own remaining edge.
4. **Every reader/writer `io::Error` for a gateway connection was silently dropped.** The relay
   thread called `spawn_connection` with no binding, so `SpawnedConnection::join` — which folds
   both threads' `io::Error`s into one `ServeError` — was never reachable; `dispatch_loop`
   itself always returns `Ok(())`, so `Listener::run`'s own `if let Err(e) = ... eprintln!` was
   unreachable dead code besides. *Fix:* `SpawnedConnection::join` is now `pub`; the relay
   thread binds `spawn_connection`'s return and joins it on a per-connection reaper thread
   (never synchronously — that would recreate the second-client regression Amendment 14 fixed),
   reporting any error.
5. **Post-shutdown admissions leaked two OS threads each, unbounded** (PROBE E: "101 in
   1.24ms, then NOTHING for 5s"; 50 held-open connections took OS threads from 8 to 108).
   Amendment 14's relay thread is detached specifically so `run` can return at idle shutdown
   without waiting for it — but that also means `admitted_rx` outlives `run`, so a connection
   admitted after `run` returns still got real reader/writer threads and a real
   `Inbound::Connected` that nothing would ever drain again. At the commit before Amendment 14,
   the identical attempt closed immediately and cost nothing (see spec §16 Q9, corrected by
   this same packet — Amendment 15a's sibling note in the maintainer's own round 3A report,
   since this plan does not hold that file). *Fix:* the relay thread now probes whether `run`'s
   own signal channel is still alive — a cheap reuse of the existing wake-up send, checked
   rather than ignored — BEFORE calling `spawn_connection`, and drops the connection
   immediately if not.
6. **The stray-frame regression test could hang instead of fail.**
   `a_stray_disconnected_for_a_never_admitted_connection_ends_the_loop_quickly_but_is_not_lost`'s
   own "not lost" half called the blocking `Server::next_inbound()` directly; a mutation that
   made `dispatch_loop` actually consume the frame turned a should-be FAIL into an unbounded
   hang (TIMEOUT under mutation testing; an unbounded wedge under plain `cargo test`, which has
   no per-test timeout). *Fix:* moved to its own thread, joined with a 5s deadline.
7. **One spurious idle-clock reset per multi-connection dispatch.** A signal for a connection
   serviced INSIDE a running `dispatch_loop` call stayed queued until `run`'s next loop
   iteration, where it triggered a second, spurious `IdleClockEvent::Reset` matching no live
   admission — delaying idle shutdown by up to one more full window than the last real
   disconnect earned. *Fix:* the signal-channel drain that used to run only before
   `dispatch_loop` now also runs immediately after it returns, silently absorbing anything
   queued during the call it just finished.
*Lands in:* round 3A packet (2026-08-28). `crates/server/src/transport.rs`
(`spawn_connection`, `dispatch_loop`, `SpawnedConnection::join`, six new/modified tests) and
`crates/gateway/src/lib.rs` (`Listener::run`'s relay thread and dispatch loop).

**15a. Record, not fixed by the round 3A packet: a connection admitted mid-turn gets no bytes
until the turn ends.**
*Section:* this plan, Task 4 / `gui.md` §8 stage 1 ("both served concurrently").
*Gap:* `Server::poll_turn` (`dispatch.rs`) defers `Inbound::Connected` into `self.deferred`
while a turn is running, so a tab opened while an agent is mid-turn — the actual GUI case this
plan's multi-client work is for — receives nothing at all until that turn's boundary poll
drains the deferral, measured at 750ms for one representative turn. "Both served concurrently"
(this plan's own Task-4-era framing, and Amendment 14's "3 and 25 concurrent clients verified"
claim) holds for connections already live before a turn starts; it does not yet hold for one
admitted during it.
*Why not fixed here:* the seam is `dispatch.rs`/`controls.rs` (`poll_turn`, the deferral
queue), not `transport.rs`/`gateway`'s `lib.rs` — this packet's own scope, and the same
boundary Amendment 14 already drew around the one degenerate edge it left open.
*Lands in:* unassigned — flagged for Tasks 5/6, which already own the per-connection routing
(`send_to(connection, frame)`) Amendment 15's own "known second-order" note (item 1) also
depends on.

**16. `transport::serve` never reset `ConnectionId::LOCAL`'s handshake between calls — every
reconnect after the first `initialize` failed.**
*Section:* this plan, Task 3/4 (`Connections`'s `handshaken` state, `transport::serve`'s
identity contract) and this plan's own Amendment 3 text ("`serve` is re-expressed over
[`Server::inbound_sender`, `transport::spawn_connection`, `transport::dispatch_loop`] and keeps
its signature").
*Defect:* every `transport::serve` call tags its connection `ConnectionId::LOCAL` (by design —
`Server::handle`'s pure `Vec` contract needs `LOCAL`'s registry row to survive forever, Fix 5).
`Connections::disconnect` therefore refuses to evict `LOCAL`'s entry at all — it only flips the
separate `local_connected` bit — so `handshaken(LOCAL)` never resets, no matter how many times
`serve` is called over the same `Server`. Proven sequentially, one client at a time, three
rounds against one daemon: `initialize` -> `Ok(Initialized)`, then `Error(-32600 "`initialize`
was already completed on this connection")` on round 2 and round 3. A caller that legitimately
drives `transport::serve` more than once over one `Server` — a browser refresh or a restarted
client attaching through it, or (today) simply a second `serve` call in the same process — can
never again obtain `Response::Initialized`, the only carrier of
`protocol_version`/`schema_version`/`capabilities`, after the first successful handshake. Bears
on spec §1.9 acceptance criterion 1. Nothing tested it: there was no sequential-reconnect test
anywhere, and the multi-`serve`-call tests that DID exist (nine of them, enumerated below)
relied on the SAME persistence to skip re-`initialize`-ing on their own later `serve` calls —
exactly the assumption this amendment corrects.
*The constraint that makes the fix non-trivial:* `disconnect` must NOT be the thing that clears
`handshaken(LOCAL)`. `Server::inbound_sender()` is `pub`, `Inbound` is re-exported, and
`ConnectionId`'s field is `pub`, so a forged `Inbound::Disconnected { connection: LOCAL }` is
reachable from any caller holding a `&mut Server` — clearing the bare server's live handshake on
that forged wire frame is exactly what Fix 5 (this plan's own Task 3 text) exists to prevent,
and the fix must not reopen it.
*Fix:* a new method, not reachable from any `Inbound` variant —
`Connections::reset_local_handshake` (private) and `Server::reset_local_handshake`
(`pub(crate)`) — resets ONLY `live[LOCAL].handshaken` back to `false`, touching nothing
`connect`/`disconnect` already own. `transport::serve` calls it once, as the first line of its
body, before `spawn_connection` can hand `dispatch_loop` any frame for the new call — a `serve`
call is a NEW logical connection under `serve`'s own control, not the wire's, so resetting it
there does not reopen Fix 5's hole. Pinned by
`transport::tests::a_second_serve_call_can_reinitialize_after_the_first_disconnects` (two
sequential `serve` calls over one `Server`, both asserting `Ok(Initialized)`) — reverting the
one new `server.reset_local_handshake()` call reproduces the exact proven symptom
(`Error(-32600, "already completed")` on the second call).
*Fallout: nine existing tests encoded the bug as a feature.* Every test in
`crates/server/src/transport.rs` that called `serve` more than once over the same `Server` and
did NOT re-send `initialize` on its later call(s) relied on the handshake persisting across the
boundary — `round_trips_a_session_over_pipes`'s own comment said so explicitly ("`handle` is
stateful across calls, `serve` just drives it"). Under the corrected model each `serve` call is
a new connection, so each now opens with its own fresh `initialize`:
`round_trips_a_session_over_pipes`, `one_message_per_line`,
`turn_events_stream_mid_turn_before_the_response`, `mid_turn_interrupt_end_to_end_over_pipes`,
`mid_turn_steer_end_to_end_over_pipes`, `disconnect_mid_turn_closes_the_turn_durably`,
`the_hostile_image_wire_line_is_refused_by_real_serve_and_appends_nothing` (its 2nd AND 3rd
`serve` calls), `a_text_only_turn_submit_over_real_serve_is_unaffected_by_the_image_gate`, and
`a_panicking_dispatch_lets_serve_return_rather_than_hang`. Found by running the actual suite
after the fix, not by inspection alone — Amendment 1a's own lesson ("make the change, let the
compiler enumerate the breaks") applied to a behavioural change instead of a compile break:
audit by running, brief from what actually failed.
*Lands in:* round 3B packet (2026-08-28). `crates/server/src/dispatch.rs`
(`Connections::reset_local_handshake`, `Server::reset_local_handshake`, and a doc correction on
`Server::handle_inbound`'s `Inbound::Disconnected` arm, which used to claim the handshake was
permanent "matching its permanent registration" the same way the subscription is — it is not)
and `crates/server/src/transport.rs` (`serve`'s new first line and doc, one new test, and the
nine existing tests above).

**17. The `pub` seam silently dropped every response for `ConnectionId::LOCAL` when a caller
skipped `Server::attach_control_writer`.**
*Section:* this plan, Task 4 (`Server::attach_control_writer`, `Connections::writer_of`,
`transport::spawn_connection`'s own doc) and Amendment 15's item 1 (the round 3A fix — a
DIFFERENT half of the same method).
*Defect:* `Connections::connect` deliberately discards the writer for `LOCAL` (Fix 5 — `LOCAL`
never occupies the `Connections` registry, so its responses route through `Server::local_writer`
instead). `local_writer` is set ONLY by `Server::attach_control_writer`, which `transport::serve`
calls explicitly, right after `spawn_connection` — but nothing on the `pub` API required it.
Driving `LOCAL` over the primitives `spawn_connection`'s own doc describes —
`Server::inbound_sender`, `transport::spawn_connection`, `transport::dispatch_loop` — with no
`attach_control_writer` call produced 0 frames: `initialize` was fully PROCESSED (the handshake
really did complete — a second `initialize` sent over the same rig answers "already completed",
not `NotInitialized`) but the response was silently dropped, because `Server::writer_for(LOCAL)`
fell back to `local_writer`, read `None`, and `handle_emit` was driven with a no-op `emit`
closure. (REMOTE connections are unaffected by this specific hole — their responses route
through the `Connections` registry regardless of `attach_control_writer`; only the round-3A
mid-turn-ack half of that method mattered for them.)
*Fix (made unrepresentable, not merely documented):* `Server::handle_inbound`'s
`Inbound::Connected` arm now calls `self.attach_control_writer(writer.clone())` itself whenever
`connection == ConnectionId::LOCAL`, before `Connections::connect` runs — so ANY caller sending
`Connected { connection: LOCAL, .. }` through the `pub` `Inbound` pipeline, by any route, gets
`local_writer` wired before that same pipeline can hand off a `Frame` for it (Ruling A1: a real
`Connected` always precedes a connection's own `Frame`/`Malformed`/`Disconnected`).
`transport::serve` still calls `attach_control_writer` explicitly too — redundant on that path
now, and harmless: `ControlInbox::attach_writer`'s own doc already treats re-attaching the same
live sender as an ordinary, supported case ("re-attaching... replaces the previous, possibly
dead, sender"). Pinned by `transport::tests::
local_via_the_public_seam_without_attach_control_writer_still_gets_its_response` (the exact
repro above, over the existing `spawn_rig_connection` harness, deliberately never calling
`attach_control_writer`) — reverting the new block in `handle_inbound` reproduces the exact
proven symptom (a 10s `wait_for_flushes` timeout, "got 0" frames).
*Lands in:* round 3B packet (2026-08-28). `crates/server/src/dispatch.rs`
(`Server::handle_inbound`'s `Inbound::Connected` arm, plus a doc addition on
`Server::attach_control_writer` recording that it is now also called automatically from there)
and `crates/server/src/transport.rs` (one new test).

---

## After Task 20

Not part of this plan, and named so the boundary is a decision rather than an omission:

- **gui.md §8 stage 1** — the `gateway` crate. Task 4 deletes its `1013` refusal; nothing else in
  THIS PLAN touches it. (Update, round 3 packet, 2026-08-28: `gateway::Listener::run` has since
  been rewired, out of band from this plan, onto the `spawn_connection`/`dispatch_loop` seam Task
  4 built — closing the regression that rewiring's absence had caused: a second admitted
  connection served by nothing until the first's `serve` call returned. That rewiring is recorded
  in `crates/gateway/src/lib.rs`'s own doc on `Listener::run`, not here — this plan's own scope
  still ends at the seam, unchanged; this note exists only so a future reader of this exact
  sentence is not misled into thinking the gateway crate still drives one connection at a time.)
- **Stage 4** — `ts-rs` codegen and the drift test. See Amendment 7.
- **Stage 5** — the web client, including the **fetch half** of spec §5.3's `Blobs` gate (Task 19
  pins only the placeholder half) and `GET /blob/{hash}` on the gateway origin (Ruling B3a).
- **Stage 6** — TUI discover-or-start-then-attach. Part I makes it *possible* (a daemon can serve
  the browser and the terminal at once); it does not make the TUI a daemon client.
- **Stages 9 and 10** — diffs (their own spec first, gui.md §7.3) and the Electron shell.
- **Open Questions Q1–Q9**, per the ledger above: each is either accepted with a pinning test or
  raised, by name, to the plan that owns it.
- **Backpressure** (gui.md §5.6, spec §1.11 Ruling A9). Two candidate fixes are recorded — evict a
  connection whose queue exceeds a byte budget, or cap `stream/subscribe`'s historical range and
  make the client page — and **neither is built**. The unbounded `mpsc` stays unbounded until
  someone re-derives server-crate.md §6.4.3's deadlock argument with a measured session.
