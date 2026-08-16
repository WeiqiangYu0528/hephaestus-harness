# `server` + `protocol` — Design Spec

The core-as-service layer. `server` owns the SQLite event log as a single writer and serves a
versioned client protocol; `protocol` holds that protocol's type vocabulary and depends only on
`events`.

Binding parent decisions: [docs/design.md](../design.md) 2.2 (core-as-service behind a small
versioned protocol), 3.1 (SQLite, single writer, closed-surface invariant, jsonl export), 3.6
(client API as event-stream superset), 3.7 (dumb REPL first), 3.10 (metrics-as-events, replay
runner), 4.2 (crate graph), 4.4 (linear session UX, branching in the log only). Builds on
[docs/design/events-crate.md](events-crate.md) — every invariant there is a precondition here,
not something this crate may relax. Contestable points are in
[§10 Open questions](#10-open-questions).

Status: spec, pre-implementation. Plan:
[docs/plans/server-crate-plan.md](../plans/server-crate-plan.md).

---

## 1. Shape of the thing

```
             ┌──────────── protocol (deps: events) ────────────┐
client ⇄ NDJSON ⇄ JSON-RPC 2.0: Request / Response / Notification / ContextView / errors
             └─────────────────────────────────────────────────┘
                                   ▲
                                   │ implements
             ┌──────────── server (deps: protocol, events) ─────┐
             │  transport → dispatch → SessionStore → SQLite    │
             │                    ↑ Subscriptions               │
             └─────────────────────────────────────────────────┘
```

**`server` v1 does not depend on `core`.** The ALLOWED map permits it, but the loop does not
exist yet and an unused dependency is decoration. `hephaestus-core` comes out of
`crates/server/Cargo.toml` for v1 and goes back when turn execution lands (§7). Removing a
dependency needs no boundary-map change: `check_boundaries.py` treats ALLOWED as a ceiling.

What v1 is, stated plainly: **a durable, queryable, subscribable event-log service.** It
persists what it is given, enforces all sixteen append invariants, projects, streams, exports,
and recovers from crashes. It executes nothing. That is a genuinely useful artifact — a session
browser and log tool the REPL can be built against — and it is the whole of design.md 5's
item 1 minus the loop.

### 1.1 Division of labour

| Concern | Crate | Why |
|---|---|---|
| JSON-RPC envelope, methods, responses, error codes | `protocol` | The client needs it and must not link `server` |
| `ContextView` (serializable projection) | `protocol` | Depends on `events` only; conversion is one-way (§5.4) |
| SQL schema, `Connection`, transactions | `server` | design.md 3.1 |
| Session registry, load, crash recovery | `server` | |
| NDJSON transport, dispatch, subscriptions | `server` | |
| Turn execution, steering, compaction | `core` (later) | §7 marks every seam |
| Metric aggregation, scoring | replay runner (later) | design.md 3.10 — server stores, it does not analyse |

### 1.2 Dependencies

`protocol`: `serde`, `serde_json`, `hephaestus-events`. Nothing else, ever.

`server`: adds **`rusqlite` 0.37 with features `["bundled"]`**. `bundled` vendors and compiles
SQLite from source rather than linking the system library — non-negotiable for a project that
must build identically on a dev Mac and a Linux CI box, and it guarantees a version new enough
for `STRICT` tables. No async runtime: v1 is threads and channels (§6.1).

`events` stays zero-internal-dep and gains no external dep. `rusqlite` appears in exactly one
`Cargo.toml`.

---

## 2. Persistence

### 2.1 Schema

```sql
PRAGMA journal_mode = WAL;      -- readers never block the writer
PRAGMA synchronous = NORMAL;    -- WAL + NORMAL is durable across process crash, which is the
                                -- failure this design actually recovers from (§4)
PRAGMA foreign_keys = ON;

CREATE TABLE meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
) STRICT;
-- ('db_schema_version', '0')  -- the SQL shape; distinct from the event vocabulary version

CREATE TABLE sessions (
  id                  TEXT PRIMARY KEY,
  cwd                 TEXT    NOT NULL,
  model               TEXT    NOT NULL,
  schema_version      INTEGER NOT NULL,   -- events::SCHEMA_VERSION at creation
  created_at          INTEGER NOT NULL,
  updated_at          INTEGER NOT NULL,
  next_seq            INTEGER NOT NULL,   -- denormalised; authoritative copy is MAX(seq)+1
  last_turn           INTEGER,            -- highest TurnStarted ordinal; NULL = no turns yet
  last_step_turn      INTEGER,            -- the two halves of the highest StepStarted's StepId
  last_step_step      INTEGER,            --   (NULL together, never one without the other)
  parent_session      TEXT,               -- child-session link (design.md 2.9)
  parent_seq          INTEGER,
  forked_from_session TEXT,               -- fork lineage (design.md 4.4)
  forked_from_seq     INTEGER,
  closed_at           INTEGER
) STRICT;

CREATE TABLE events (
  session TEXT    NOT NULL REFERENCES sessions(id),
  seq     INTEGER NOT NULL,
  at      INTEGER NOT NULL,
  kind    TEXT    NOT NULL,
  surface INTEGER NOT NULL,
  turn    INTEGER,
  step    INTEGER,
  lane    INTEGER,
  slot    INTEGER,
  body    TEXT    NOT NULL,
  PRIMARY KEY (session, seq)
) STRICT, WITHOUT ROWID;

CREATE INDEX events_surface ON events(session, surface, turn, step, lane, slot);
CREATE INDEX events_kind    ON events(session, kind, seq);

CREATE VIEW metrics AS
  SELECT session, seq, at, json_extract(body, '$.journal.sample.metric') AS metric, body
  FROM events WHERE kind = 'metric';
```

Notes that matter:

- **`PRIMARY KEY (session, seq)`, not `seq INTEGER PRIMARY KEY`.** The doc comment on
  `EventRow` in `crates/events/src/storage.rs` says the latter, which is wrong the moment a
  second session exists: `Seq` is per-session (events spec §5.1), so a global primary key would
  collide on every session's `Seq(0)`. Correcting that comment is a followup (§9).
- `WITHOUT ROWID` because the primary key *is* the natural access path and every row is
  reached by `(session, seq)` or by an index that already carries it.
- `STRICT` tables reject type-mismatched writes rather than coercing — the same fail-loud stance
  as `deny_unknown_fields` on `Event`.
- The two indexes exist for the two hot reads: `events_surface` makes "every surface row for a
  session, in `SurfaceKey` order" an index-only scan (that ordering is exactly why
  `Lane::as_u8` exists), and `events_kind` serves `GetEvents { kinds: [...] }`, which is how
  metrics are read (§5.5).
- `sessions.next_seq` is a cache. `MAX(seq) + 1` is the truth, and load asserts they agree —
  a cheap tripwire for a partially-applied write.
- **`last_turn` / `last_step_*` are denormalised for the same reason, and it has to be
  denormalisation rather than a query.** Both plausible alternatives fail:
  *SQL over the indexed columns* cannot work, because `turn`/`step` are populated only for
  **surface** events that occupy a `SurfaceKey::Node` — `TurnStarted` and `StepStarted` are
  **journal** events, so their columns are `NULL`, and `MAX(turn)` would silently miss a turn
  that was opened but not yet spoken into, handing the next client a turn ordinal already in
  use. Reaching into `json_extract(body, '$.journal.turn')` instead would put event-vocabulary
  knowledge into SQL — the same second-definition hazard that keeps the projection out of SQL
  (§3). *Deriving from the loaded log* cannot work either, because `session/list` returns
  summaries for sessions that are **not resident** — that is the whole point of `NotLoaded`.
  So: maintained in the same `UPDATE` as `next_seq`, inside the same transaction, with the
  same style of load-time tripwire (§2.4).

### 2.2 Two version gates, both fail-closed

| Constant | Guards | Checked |
|---|---|---|
| `events::SCHEMA_VERSION` | the event vocabulary | per session, on load |
| `server::DB_SCHEMA_VERSION` | the SQL shape above | per database, on open |

Neither has migrations pre-1.0 (design.md 4.5). A mismatch is refused outright with the found
and expected values — dsh's `SESSION_FORMAT_VERSION` stance. They are separate because they
change for different reasons: adding an index bumps one, adding a journal variant bumps the
other, and conflating them would force spurious rejections.

### 2.3 Append: the single writer

`SessionStore` owns the `rusqlite::Connection` by value. It is not `Clone` and not `Sync`, and
every mutation takes `&mut self`. **Single-writer is therefore a property of the type, not a
convention** — the same technique as `ModelContext`'s absent constructor. There is no lock to
forget to take because there is nothing to share.

Append order, per batch:

1. For each event, `EventLog::append(at, body)` on the in-memory log. This runs all sixteen
   invariant checks and mints the `Seq`. A rejection aborts the batch before any SQL runs.
2. One transaction: `INSERT` every row (`Event::to_row`), `UPDATE sessions SET next_seq,
   updated_at`.
3. Commit.

**A poisoned session records why.** `StoreError::Poisoned { session, cause: Box<StoreError> }`
captures the underlying failure at the moment of poisoning, and `Error::source()` returns it.
Without this the loop is invisible and unbreakable: the client resumes (which succeeds — disk
*reads* are fine), appends, poisons again, and nothing anywhere says "the disk is full". Since
`StoreError` is not `Serialize`, the cause reaches the wire folded into `RpcError.message`
rather than as structured data — no client will branch on `SQLITE_FULL` versus `SQLITE_IOERR`,
but an operator needs to read it.

If step 1 fails, nothing happened — the in-memory log is unchanged (events guarantees "on any
error, `self` is unchanged"). If step 3 fails, the in-memory log is **ahead of disk** and there
is no un-append API. The session handle is then marked **poisoned**: every subsequent request
for it returns `SessionPoisoned` until a `ResumeSession` reloads from disk, which is
authoritative and always converges. Disk-full and IO errors are the only realistic causes, and
both are fatal to the process's usefulness anyway. See §10 Q3 for the alternative.

### 2.4 Loading — the Q10 ruling

> **Ruling: load every row through `EventLog::append_event`. No trusted fast path.**

Q10 (events spec §10) reserved this decision for the moment it was actually needed. It is now,
and the answer is the conservative one, for three reasons:

1. **The checks are the invariant.** A bypass lets a load produce a log that no sequence of
   live appends could produce — precisely the hazard Q10 named. Every guarantee downstream
   (`project`'s pairing property, the unanswerable-call impossibility, cache-prefix stability)
   is stated over logs built by `append`. A second construction path with weaker rules makes
   all of them conditional.
2. **The cost is not the bottleneck.** The checks are `BTreeMap`/`BTreeSet` operations, O(log n)
   each, against a session that will be measured in thousands of events and read once per
   resume — next to a single model round trip it is noise.
3. **It converts silent corruption into a loud error at the right row.** A lost or duplicated
   row surfaces as `AppendError::SeqOutOfOrder` naming the exact position. This is the direct
   payoff of deleting `LogViolation::SeqNotContiguous` from `validate()`: the check lives in
   one place, on the path everything traverses.

Because "the cost is not the bottleneck" is an empirical claim, the plan mandates a
**load-budget test** (a synthetic 50 000-event session must load in under 2 s in debug) so the
claim is evidence, and so anyone reopening Q10 has a number to argue with rather than a hunch.
That test is the trigger condition for revisiting, not a performance gate.

Load sequence:

```
open DB  →  check DB_SCHEMA_VERSION
resume   →  read sessions row  →  check schema_version == events::SCHEMA_VERSION
         →  SELECT ... FROM events WHERE session = ?1 ORDER BY seq
         →  row_to_event  →  EventLog::append_event   (all 16 checks, per row)
         →  assert next_seq == MAX(seq)+1
         →  assert last_turn / last_step match the maxima seen during the walk
         →  validate(&log)  →  repair if needed (§4)
```

---

## 3. The projection and metrics as SQL

The projection is **not** reimplemented in SQL. `events::project(&EventLog)` is the single
definition, and the server calls it on the in-memory log it already holds. SQL's job is to
reconstitute that log cheaply and to answer *filtered* questions the projection does not:

| Question | How |
|---|---|
| Model-visible context | `project(&log)` in memory → `ContextView` |
| Surface rows in model order | `WHERE surface = 1 ORDER BY turn, step, lane, slot` (index-only) |
| Events since `n` | `WHERE seq >= ?` — subscription replay |
| Metrics | `WHERE kind = 'metric'`, or the `metrics` view |
| Tool-call counts, token totals | **not the server's job** — replay runner, design.md 3.10 |

Reimplementing the projection in SQL would create a second definition of the model-visible
surface, which is the one thing the closed-surface invariant exists to prevent.

---

## 4. Crash recovery

Recovery is an **append, never a truncation** (dsh's rule, restated in events spec §7). It is
also where `validate()` finally has its real consumer: **its violation list is the repair
worklist.**

```
validate(&log) → Err(violations)

  pass 1 — for each LogViolation::UnansweredCall { step, call }:
      (a) call WAS dispatched or skipped  → read that event's exact (step, slot)
      (b) call was DECLARED but never dispatched → take (step, slot) from the
          AssistantMessage's own `calls[i]`, and first append
              ToolCallSkipped { call, step, slot, reason: Aborted }
      then, in both cases:
          append ToolResult { call, step, slot,
                              outcome: Synthetic { Aborted, "Interrupted by process exit." } }

  pass 2 — for each LogViolation::UnclosedTurn { turn }:
      append TurnEnded { turn, reason: Interrupted }
```

### 4.1 The two crash windows

Case (a) is the obvious one: a tool was running when the process died.

Case (b) is the **commoner** one, and an earlier draft of this spec missed it entirely. The gap
between appending an `AssistantMessage` and appending its `ToolCallDispatched` events is not
microseconds — the approval flow sits inside it (`ApprovalRequested` → *wait for a human* →
`ApprovalDecided` → `ToolCallDispatched`). "Crashed, or was killed, while an approval prompt sat
unanswered" is therefore a routine way for this process to die, and it lands squarely in case
(b). Without a repair for it, `validate()` reports `UnansweredCall` forever, `repair` returns
`Err`, and `resume` returns `StoreError::Recovery` permanently: the session is dead with no
path back. That is data loss dressed up as caution.

The repair involves **no guessing**. The `AssistantMessage` is the authoritative declaration of
a call's coordinate — `calls[i].slot == i` is an append-time invariant (`SlotNotDense`) and the
step is the message's own — so `(step, slot)` is *derived* from the same source `validate()`
itself reads. And the vocabulary was built for this: `ToolCallSkipped` means "the call was never
dispatched", which is exactly what happened, and `SyntheticReason::Aborted` is documented in
`events` as "the session was aborted **before the call could run**". The repair path simply was
not wired to vocabulary that already anticipated it.

Auto-healing does not hide anything from the operator, either: every repair is reported in
`SessionResumed.repaired`, so a UI can say *"this call never started; I marked it aborted."*
The alternative surfaces nothing and recovers nothing.

### 4.2 Rules the events design forces

- The synthetic result must carry the **exact `(step, slot)`** its dispatch (case a) or its
  declaration (case b) names, or `AppendError::ResultCoordinateMismatch` rejects it.
  `UnansweredCall` carries `step` but not `slot`, so recovery always reads the coordinate from
  an event rather than reconstructing it.
- Synthetic results are appended **before** any `TurnEnded`, so a turn closes over a log whose
  calls are already answered.
- `TurnEndReason::Interrupted` is emitted **only here**. No loop path produces it, so its
  presence in a log is unambiguous evidence of a process death — which is exactly why the
  variant exists.
- **Any append rejected during repair becomes residue, never a panic.** Repair runs against a
  log it did not build and must treat every `AppendError` as "this violation could not be
  fixed". The realistic case is a duplicate `ToolCallDispatched` (a legal sequence) where the
  coordinate lookup and the open-call set disagree.

  Precision about *which* append can fail, because an earlier draft of this spec got it
  backwards twice: `AppendIntoShadowedRange` is checked for **surface events only**
  (events plan Task 4, check 7b). `ToolCallSkipped` is a **journal** event, so case (b)'s
  first append can never hit it. The append that gets rejected is the **`ToolResult`** — and
  by then the skip is already durable, so the residue `validate()` reports is
  `SkippedWithoutSyntheticResult`, not `UnansweredCall`. See §4.2a.

### 4.2a Known limitation: compaction over an undispatched call

`AppendError::ReplaceAcrossOpenCall` guards calls in `open_calls` — i.e. **dispatched** ones. A
case-(b) call (declared by an `AssistantMessage`, never dispatched) is not in that set, so a
`Replace` may legally shadow its step. Recovery's `ToolResult` then hits
`AppendIntoShadowedRange`, the violation becomes residue, and the session is unrepairable —
the same "data loss dressed as caution" §4.1 rejected, reappearing in a sub-case.

**Unreachable in v1**: nothing appends a `Shadow` until `turn/compact` is served. The intended
resolution, for whoever lights up compaction: extend `ReplaceAcrossOpenCall` to cover
*declared-but-unanswered* calls, not merely dispatched ones — the `AssistantMessage` already
declares every call in the range, so the check has the information it needs. **This must be
fixed before `Capability::Compaction` moves to `served`.**

### 4.3 What a failed repair leaves behind

`repair` takes `&mut EventLog` and appends as it goes, so **on `Err` the log may already have
been mutated**. Its contract is therefore: *on error, discard the log and reload from disk.*
There is one way that matters beyond tidiness — if a dispatch's coordinate diverges from the
`AssistantMessage`'s declaration (`validate` reports `SlotMismatch`), pass 1's append is
permanent and wrong for any caller that keeps the log.

`resume` is immune because it repairs a **clone** and swaps it in only on success, so a failed
recovery leaves the store's live log untouched. A `StoreError::Recovery` therefore leaves the
session **loaded, unpoisoned, and writable** — deliberately. Poisoning means "in-memory is
ahead of disk, reload to converge", which would be a lie here: disk is fine, the log is simply
structurally invalid, and reloading changes nothing. The honest signal is the typed violation
list.

Repairs are appended through the normal path, so they are themselves invariant-checked, and a
`validate()` re-run after repair must return `Ok(())`. If it does not, the session is refused
with the remaining violations rather than served half-repaired.

## 5. The protocol

**JSON-RPC 2.0 over NDJSON.** One JSON-RPC message per line, UTF-8, `\n`-terminated. One
envelope style across both surfaces of design.md 3.6: the extension API must be JSON-RPC
because MCP is, and ACP/IDE interop later wants it client-side too.

The usual objection to JSON-RPC — that its numeric codes flatten a typed error taxonomy — is
answered in §5.6: `code` is a **coarse routing category**, and the full typed value travels in
`error.data`. Nothing is lost.

### 5.1 Envelope

```rust
/// Validating newtype: deserialization rejects anything but the literal "2.0", so a non-JSON-RPC
/// line fails at the envelope instead of somewhere confusing downstream. Same technique as
/// `SurfaceRange`'s hand-written `Deserialize` in `events`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)] // Serialize is hand-written: derived unit-struct Serialize emits null, not "2.0"
pub struct JsonRpcVersion;

impl Serialize for JsonRpcVersion { /* emits the literal "2.0" */ }
impl<'de> Deserialize<'de> for JsonRpcVersion { /* accepts only "2.0" */ }

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId { Number(u64), Text(String) }

/// Client → server. `id: None` would be a client notification; v1 defines none, and one is a
/// `BadFrame`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ClientMessage {
    pub jsonrpc: JsonRpcVersion,
    pub id: Option<RequestId>,
    /// Flattened: contributes `method` and `params`.
    #[serde(flatten)]
    pub request: Request,
}

/// Server → client. Disjoint by shape: a response carries `id` + `result`/`error`, a
/// notification carries `method`.
///
/// CLIENT GUIDANCE: branch on the presence of a `"method"` key before decoding — present
/// means notification, absent means response. Serde's `untagged` will try each arm in turn and
/// report a useless "data did not match any variant" on a malformed message; an explicit check
/// gives a diagnosable failure.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerMessage {
    Response(JsonRpcResponse),
    Notification(JsonRpcNotification),
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: JsonRpcVersion,
    /// `None` only when the request was unparseable enough that no id could be recovered.
    pub id: Option<RequestId>,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome { Result(Response), Error(RpcError) }

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct JsonRpcNotification {
    pub jsonrpc: JsonRpcVersion,
    #[serde(flatten)]
    pub notification: Notification,
}
```

`Request` and `Notification` are **adjacently tagged** — `#[serde(tag = "method",
content = "params")]` — which is precisely JSON-RPC's `{"method": …, "params": …}` shape. So the
typed enums *are* the wire format; there is no hand-written method-string dispatch table to
drift out of sync with them. (`Response` is *internally* tagged — `#[serde(tag = "type")]`,
§5.5 — since a result payload has no method/params split.)

**Batches are rejected** with `-32600`. JSON-RPC 2.0 permits array batching; MCP dropped it in
later revisions, our client is a REPL, and supporting it would complicate the `handle` →
`Vec<ServerMessage>` contract for no user-visible gain.

### 5.2 Handshake

`initialize` is a normal request — the LSP/MCP/ACP convention, and another payoff of picking
their envelope. Any other method before it is refused.

```rust
// Request::Initialize { protocol_version: u32, client: String }
// Response::Initialized { protocol_version, server_version, schema_version, capabilities }
```

Version mismatch fails closed, no N-1 window (openclaw has one because it ships to phones;
this ships to the author). **Capabilities are advertised here, not discovered by error** — the
served / not-yet-served split is unchanged from the typed-envelope design and remains the
mechanism that lets a REPL grey out its UI at connect time:

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Capabilities {
    pub served: Vec<Capability>,
    pub not_yet_served: Vec<Capability>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Sessions, Append, EventStream, Projection, Export,   // v1: served
    TurnExecution, Steering, Approvals, Compaction,      // v1: not_yet_served
}

impl Capabilities {
    pub fn v1_without_loop() -> Self;
    pub fn serves(&self, cap: Capability) -> bool;
}
```

An unserved method must **not** answer `-32601 MethodNotFound`. The method exists in this
protocol version; only this build does not serve it. Conflating the two would tell a client the
method is unknown and make capability negotiation a lie — hence the dedicated `-32000` (§5.6).

### 5.3 Methods

| Method | Capability | Needs a **loaded** session | v1 |
|---|---|---|---|
| `initialize` | — | — | served |
| `session/create` | `Sessions` | — | served |
| `session/resume` | `Sessions` | it *does* the loading | served |
| `session/list` | `Sessions` | no — SQL only | served |
| `session/close` | `Sessions` | **yes** — it appends | served |
| `log/append` | `Append` | **yes** | served |
| `log/events` | `EventStream` | no — SQL only | served |
| `log/eventsBySeq` | `EventStream` | **yes** — uses `EventLog::get` | served |
| `log/context` | `Projection` | **yes** — projects the in-memory log | served |
| `log/export` | `Export` | **yes** | served |
| `stream/subscribe`, `stream/unsubscribe` | `EventStream` | no | served |
| `turn/submit` | `TurnExecution` | **yes** | **not served** |
| `turn/steer`, `turn/interrupt` | `Steering` | **yes** | **not served** |
| `turn/compact` | `Compaction` | **yes** | **not served** |
| `approval/respond` | `Approvals` | **yes** | **not served** |

**Residency is a real precondition, and it must be visible.** A session on disk is not
automatically in memory: only `session/resume` loads one. Methods marked "yes" answer `-32001`
with `SessionErrorKind::NotLoaded` when the session exists but is not resident — never
`Unknown`, which would be a lie about a session `session/list` just returned, and which would
push a client into a speculative `session/resume`. That matters because **`session/resume` runs
crash recovery**: a client that auto-retries a *read* on `Unknown` would mutate the log it is
trying to read.

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Request {
    #[serde(rename = "initialize")]
    Initialize { protocol_version: u32, client: String },

    #[serde(rename = "session/create")]
    CreateSession { cwd: String, model: String,
                    parent: Option<ParentLink>, forked_from: Option<ParentLink> },
    #[serde(rename = "session/resume")]
    ResumeSession { session: SessionId },
    #[serde(rename = "session/list")]
    ListSessions { limit: u32, cwd: Option<String> },
    #[serde(rename = "session/close")]
    CloseSession { session: SessionId, reason: SessionEndReason },

    #[serde(rename = "log/append")]
    Append { session: SessionId, events: Vec<EventDraft> },
    #[serde(rename = "log/events")]
    GetEvents { session: SessionId, from_seq: Seq, limit: u32, kinds: Option<Vec<String>> },
    #[serde(rename = "log/eventsBySeq")]
    GetEventsBySeq { session: SessionId, seqs: Vec<Seq> },
    #[serde(rename = "log/context")]
    GetContext { session: SessionId },
    #[serde(rename = "log/export")]
    ExportJsonl { session: SessionId, path: String },

    #[serde(rename = "stream/subscribe")]
    Subscribe { session: SessionId, from_seq: Seq },
    #[serde(rename = "stream/unsubscribe")]
    Unsubscribe { session: SessionId },

    // ---- seams: real methods, `NotYetServed` until `core` lands (§7) ----
    #[serde(rename = "turn/submit")]
    SubmitTurn { session: SessionId, content: Vec<ContentBlock> },
    #[serde(rename = "turn/steer")]
    Steer { session: SessionId, channel: SteerChannel, drain: DrainMode,
            content: Vec<ContentBlock> },
    #[serde(rename = "turn/interrupt")]
    Interrupt { session: SessionId },
    #[serde(rename = "turn/compact")]
    Compact { session: SessionId, range: SurfaceRange, strategy: CompactionStrategy },
    #[serde(rename = "approval/respond")]
    ApprovalResponse { approval: ApprovalId, decision: ApprovalDecision },
}

/// An event minus the fields the single writer owns. A client cannot express a `Seq` — the
/// protocol-level restatement of "the writer mints every `Seq`".
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct EventDraft { pub at: Timestamp, pub body: EventBody }

impl Request {
    /// Exhaustive, no `_` arm. Dispatch answers `NotYetServed` uniformly off this.
    pub fn capability(&self) -> Option<Capability>;   // `None` for `initialize`
    pub fn session(&self) -> Option<&SessionId>;
    pub fn method(&self) -> &'static str;
}
```

### 5.4 Notifications — the event stream

Server-pushed events are **JSON-RPC notifications** (no `id`), which is exactly what
notifications are for and removes the invented `ServerFrame::Event` shape:

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Notification {
    #[serde(rename = "stream/event")]
    Event { session: SessionId, event: Event },
    /// Nothing generates these until `core` lands (§7).
    #[serde(rename = "approval/request")]
    ApprovalRequest { approval: ApprovalId, session: SessionId, request: ApprovalPrompt },
}

/// Opaque strings: `protocol` must not know about tools, sandboxes, or policies.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ApprovalPrompt { pub call: ToolCallId, pub summary: String, pub policy: String }
```

### 5.5 Responses

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Initialized { protocol_version: u32, server_version: String,
                  schema_version: u32, capabilities: Capabilities },
    /// Carries the whole summary rather than loose fields: a client that has just created or
    /// resumed a session needs `last_turn` before it can append, and a second round trip to
    /// learn it would reintroduce exactly the cost this field was added to remove.
    SessionCreated { summary: SessionSummary },
    SessionResumed { summary: SessionSummary, repaired: Vec<RepairAction> },
    Sessions { sessions: Vec<SessionSummary> },
    SessionClosed { session: SessionId },
    Appended { session: SessionId, seqs: Vec<Seq>, next_seq: Seq },
    Events { events: Vec<Event>, next_seq: Seq },
    Context { context: ContextView },
    Subscribed { session: SessionId, from_seq: Seq },
    Unsubscribed { session: SessionId },
    Exported { path: String, events: u64 },
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: SessionId, pub cwd: String, pub model: String,
    pub created_at: Timestamp, pub updated_at: Timestamp,
    pub next_seq: Seq, pub closed: bool,
    /// Highest turn opened in this session; `None` before the first `TurnStarted`.
    /// **This is what makes a session appendable without a scan.** Any client that appends
    /// must know which turn ordinal comes next, and before this field existed the only way to
    /// find out was to page every `turn_started` event — O(turns) round trips, reimplemented
    /// by every client. `core` needs it as much as the REPL does.
    pub last_turn: Option<TurnId>,
    /// Highest step opened; `None` before the first `StepStarted`. Distinct from `last_turn`
    /// because a turn can be open with no step in it yet.
    pub last_step: Option<StepId>,
    pub parent: Option<ParentLink>, pub forked_from: Option<ParentLink>,
}

/// What crash recovery appended, so a UI can report what it healed (§4).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "repair", rename_all = "snake_case")]
pub enum RepairAction {
    /// Case (a): the call was dispatched and never answered — one append.
    SyntheticResult { call: ToolCallId, seq: Seq },
    /// Case (b): the call was declared by an `AssistantMessage` and never dispatched — two
    /// appends. Kept distinct from `SyntheticResult` because the operator-visible difference
    /// is real: "the tool ran and we lost the result" versus "the tool never started".
    UndispatchedCall { call: ToolCallId, skip_seq: Seq, result_seq: Seq },
    TurnInterrupted { turn: TurnId, seq: Seq },
}
```

### 5.6 Errors — coarse code, typed `data`

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct RpcError {
    /// Routing category. See the table below.
    pub code: i32,
    /// Human text. `Display` of the underlying error.
    pub message: String,
    /// THE TYPED VALUE. This is where the taxonomy survives.
    pub data: Option<ErrorData>,
}
```

| `code` | Category | When |
|---|---|---|
| `-32700` | Parse error *(standard)* | line is not JSON |
| `-32600` | Invalid request *(standard)* | bad envelope, batch, client notification, method before `initialize` |
| `-32601` | Method not found *(standard)* | method is not in this protocol version at all |
| `-32602` | Invalid params *(standard)* | method is known, its params fail to decode |
| `-32603` | Internal error *(standard)* | a bug |
| `-32000` | **Not yet served** | method exists, this build does not serve it |
| `-32001` | **Session** | unknown / exists / closed / poisoned |
| `-32002` | **Version mismatch** | protocol, DB schema, or event schema |
| `-32003` | **Append rejected** | an `events::AppendError` |
| `-32004` | **Recovery failed** | residual `LogViolation`s after repair |
| `-32005` | **Storage** | SQLite, JSON, or IO failure |
| `-32006` | **Subscription** | not subscribed |
| `-32007` | **Approval** | unknown approval id |
| `-32008` | **Not found** | the session exists; the thing asked for inside it does not |

Classification is **structural, never string-matched** (§6.3): whether a method is known is
decided by `Request::is_known_method`, not by inspecting serde's `Display` text. That is what
makes `-32601` and `-32602` genuinely distinguishable rather than leaving one of them dead.

Nine application categories, chosen so that **each implies a different client action** — give
up on a feature, reload a session, fix params, show a rejection, report a broken disk. One code
per error variant would be a numeric re-encoding of the type system and would need a spec bump
per variant; the typed value belongs in `data`, which is what `data` is for.

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ErrorData {
    NotInitialized,
    BadFrame { detail: String },
    NotYetServed { capability: Capability },
    Session { session: SessionId, state: SessionErrorKind },
    VersionMismatch { which: VersionKind, found: u32, expected: u32 },
    /// The FULL typed rejection — all sixteen variants, structured.
    AppendRejected { session: SessionId, error: AppendError },
    /// The FULL residual violation list.
    RecoveryFailed { session: SessionId, violations: Vec<LogViolation> },
    Storage { detail: String, io_kind: Option<String> },
    Subscription { session: SessionId },
    Approval { approval: ApprovalId },
    /// `log/eventsBySeq` naming seqs the log does not hold — carries the MISSING subset, not
    /// the requested one. Deliberately **not** `-32602`: those params decoded perfectly, the
    /// seqs are simply absent, and claiming a decode failure is the same category error as
    /// answering `-32601` for an unserved method (§5.2). Deliberately **not** `-32001`
    /// either: that category is session *lifecycle* (unknown / closed / poisoned), and folding
    /// a lookup miss into it would dilute the one thing a client routes on.
    UnknownSeq { session: SessionId, seqs: Vec<Seq> },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionErrorKind {
    /// No such session on disk.
    Unknown,
    Exists,
    Closed,
    /// In-memory log is ahead of disk after a failed commit; reload required (§2.3).
    Poisoned,
    /// The session EXISTS on disk but is not resident in memory. Distinct from `Unknown`
    /// because the client actions differ absolutely: `NotLoaded` means "call `session/resume`,
    /// then retry", `Unknown` means "this session does not exist, stop asking". Conflating
    /// them pushes a client into speculative resumes — and `session/resume` runs crash
    /// recovery, so a client auto-retrying a *read* would mutate the log it is trying to read.
    NotLoaded,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionKind { Protocol, DbSchema, EventSchema }

impl ErrorData {
    /// The single definition of the code mapping. Exhaustive, no `_` arm — a new variant is a
    /// compile error until it is given a category.
    pub fn code(&self) -> i32;
}
```

`ErrorData::AppendRejected` and `RecoveryFailed` carry `events` types directly, which
**requires `AppendError` and `LogViolation` to gain `Serialize + Deserialize`** — the Q4
question, now forced and ruled yes (§10 Q4). A client can therefore match on
`AppendError::PreambleAlreadyPresent` rather than string-matching a message, which is the whole
point of having paid for a typed taxonomy.

### 5.7 `ContextView` — the projection on the wire

Unchanged by the envelope decision. `ModelContext` has no public constructor and no
`Deserialize` — mechanism 5 of the closed-surface invariant — so it cannot be the wire type.
`protocol` defines a DTO with a **one-way** conversion:

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ContextView {
    pub system_prompt: Option<String>,
    pub tools: Vec<ToolSchemaSnapshot>,
    pub nodes: Vec<ContextNodeView>,
    pub replace_generation: u32,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ContextNodeView {
    pub key: SurfaceKey,
    /// Provenance — resolve with `log/eventsBySeq`.
    pub source: Seq,
    pub shadowed: bool,
    pub body: NodeBody,
}

impl ContextView {
    /// One-way. There is deliberately no `into_model_context`: a `ModelContext` may only come
    /// from `project()`, so a client cannot round-trip a hand-edited view back into something
    /// a provider would accept.
    pub fn from_model_context(ctx: &ModelContext) -> Self;
}
```

### 5.8 Metrics — what the server adds

Almost nothing, deliberately. Metrics are already journal events (design.md 3.10), so:

- `log/events` with `kinds: ["metric"]` reads them, served by the `events_kind` index.
- The `metrics` SQL view exists for the replay runner and for ad-hoc `sqlite3` poking.
- **No aggregation method.** Sums, rates, cache-hit ratios and cost belong to the replay
  runner; putting them here would mean two places that know what a token costs. A UI wanting a
  live token counter sums the `Tokens` samples its subscription already delivers.

## 6. Runtime

### 6.1 Threads, not async

v1 serves **one client per process**. That removes an entire concurrency layer: the dispatch
thread owns the `SessionStore`, so after each append it can push a `stream/event` notification
straight to the subscribers it also owns. No bus, no shared state, no `Arc<Mutex<_>>`.

Headless research runs (design.md 2.2) are served by **a second process against a second
database file** — and event sourcing is what makes that safe rather than a fudge: a session is
a self-contained append-only log, so copying the file copies the whole truth, and a replay run
against the copy cannot perturb the original. Two writers over one file is the thing that would
be unsafe, and this design has no way to express it.

```
 stdin ──▶ reader thread ──mpsc──▶ dispatch thread ──mpsc──▶ writer thread ──▶ stdout
                                    owns SessionStore
                                    owns Subscriptions
```

Two threads exist only so a subscription push cannot deadlock behind a half-read request. No
`tokio`: an async runtime would be the largest dependency in the workspace, bought for a
server with one client and no network. Multi-client is §10 Q1.

```rust
pub struct Server { /* private: store, subscriptions, next_approval */ }

impl Server {
    pub fn new(store: SessionStore) -> Self;
    /// Serves one client to completion. Returns when the client disconnects.
    pub fn serve<R: BufRead, W: Write>(&mut self, input: R, output: W) -> Result<(), ServeError>;
    /// Handles exactly one message. The unit of test — no IO, no threads.
    pub fn handle(&mut self, msg: ClientMessage) -> Vec<ServerMessage>;
}
```

`handle` returning `Vec<ServerMessage>` (a response, plus any pushed notifications) is what
makes the whole protocol testable without a socket, a thread, or a temp file.

### 6.2 Subscriptions

`Subscribe { session, from_seq }` must not drop or duplicate an event that lands mid-setup.
Because the dispatch thread owns both the store and the subscription set, the fix is ordering,
not locking:

1. Record the subscription and snapshot `next_seq`.
2. Emit historical events `[from_seq, snapshot)` from SQLite. If `from_seq > snapshot` the
   historical range is **empty**, not inverted — the *historical read* emits nothing below
   `from_seq`. (Live delivery is governed by step 3's `seq >= snapshot` alone: a subscriber
   with a future `from_seq` still receives live events, else it would starve forever.)
3. Live events (all with `seq >= snapshot`) flow from the append path as `stream/event`
   notifications.

Since only the dispatch thread appends, nothing can interleave between 1 and 2.

**The streaming contract, stated once so it cannot be read narrowly:** *the notifications a
subscriber receives are exactly the events appended to that session while it was subscribed —
regardless of which method caused the append.* `log/append` is not privileged.
`session/close` appends a `SessionEnded`, and `session/resume` appends repairs; both mint real
seqs and both must notify. A subscriber that misses them ends up with a hole in its view while
believing it is current up to `next_seq`, which is worse than an obvious gap.

This is not tidiness. The event stream exists so a UI can watch a turn *run*, and when `core`
lands, turn events will not come from `log/append` either — they will be appended by the loop
inside the server. Exempting server-side appends now would set a precedent that the very first
thing `core` does would violate. Mechanically: every `SessionStore` method that appends returns
the seqs it minted, and dispatch fans them out through the one notification path, ordered
before the response as always.

### 6.3 Classifying a bad line

Four outcomes, decided by structure alone — no matching on serde's `Display` output, which is
not a stable interface:

| Input | Code |
|---|---|
| not valid UTF-8, or not valid JSON | `-32700` |
| valid JSON with no `method` string — **including a JSON array (a batch)** | `-32600` |
| `method` present but `!Request::is_known_method(m)` | `-32601` |
| `method` known, full decode fails | `-32602` |

`is_known_method` lives in `protocol` beside `Request::method()` and is backed by a
`Request::METHODS` constant with a census test asserting the two agree — the same discipline as
`SurfaceEvent::NAMES` in `events`. Without this split, `-32602` is unreachable: every
params-decode failure on a known method gets misfiled as an envelope error.

---

## 7. Seams for `core`

Every method needing the loop exists in protocol v0, is advertised in
`Capabilities::not_yet_served`, and answers code **`-32000`** with
`ErrorData::NotYetServed { capability }` — never `-32601 MethodNotFound`, which would falsely
claim the method does not exist (§5.2). The point is that the REPL can be **built and shipped against the real protocol**
before `core` exists, and lights up without a protocol change.

| Request | Capability | What `core` will add |
|---|---|---|
| `turn/submit` | `TurnExecution` | run a turn, appending events through the same store |
| `turn/steer`, `turn/interrupt` | `Steering` | enqueue on the two channels, drain at boundaries |
| `turn/compact` | `Compaction` | choose a legal cut, append the `Shadow` |
| `approval/respond` | `Approvals` | the pending-approval registry, empty until then |

The approval flow's shape is fixed now so it cannot be redesigned under pressure later: the
server pushes an `approval/request` notification, the client answers with an
`approval/respond` request, and the server appends `ApprovalDecided`.
In v1 the registry is always empty, so every response is `UnknownApproval` — honest, and the
capability list says why.

---

## 8. Worked examples

### 8.1 Create → append → subscribe

```
C → {"jsonrpc":"2.0","id":1,"method":"initialize",
     "params":{"protocol_version":0,"client":"hephaestus-repl/0.1.0"}}
S → {"jsonrpc":"2.0","id":1,"result":{"type":"initialized","protocol_version":0,
     "server_version":"0.1.0","schema_version":0,
     "capabilities":{"served":["sessions","append","event_stream","projection","export"],
                     "not_yet_served":["turn_execution","steering","approvals","compaction"]}}}

C → {"jsonrpc":"2.0","id":2,"method":"session/create",
     "params":{"cwd":"/w/hephaestus","model":"claude-opus-5","parent":null,
               "forked_from":null}}
```

The server inserts the `sessions` row, then appends `SessionStarted` as `Seq(0)` in the same
transaction — so a session and its first event are atomically present or atomically absent.

```
S → {"jsonrpc":"2.0","id":2,"result":{"type":"session_created","summary":{
     "id":"01JD…","cwd":"/w/hephaestus","model":"claude-opus-5","next_seq":1,
     "closed":false,"last_turn":null,"last_step":null, …}}}
```

The client now appends its own preamble. **The server cannot build one** — the system prompt
and tool catalog belong to `core` and `tools` — which is exactly why `log/append` is generic:

```
C → {"jsonrpc":"2.0","id":3,"method":"log/append","params":{"session":"01JD…","events":[
      {"at":1755300000000,"body":{"surface":{"type":"preamble", …}}},
      {"at":1755300000001,"body":{"journal":{"type":"turn_started","turn":0,
                                             "trigger":"user_input"}}},
      {"at":1755300000002,"body":{"journal":{"type":"step_started",
                                             "step":{"turn":0,"step":0}}}},
      {"at":1755300000003,"body":{"surface":{"type":"user_message", …}}}]}}
S → {"jsonrpc":"2.0","id":3,"result":{"type":"appended","seqs":[1,2,3,4],"next_seq":5}}
```

All four land in one transaction. Note the ordering: `step_started` precedes the user message
at that step, per events spec §9.1 — a client that gets this backwards is rejected later by
`validate()`, not by `append`, which is why the REPL should copy the worked example.

```
C → {"jsonrpc":"2.0","id":4,"method":"stream/subscribe",
     "params":{"session":"01JD…","from_seq":0}}
S → {"jsonrpc":"2.0","id":4,"result":{"type":"subscribed","from_seq":0}}
S → {"jsonrpc":"2.0","method":"stream/event",
     "params":{"session":"01JD…","event":{"seq":0, …}}}       ← notification, no id
S →  … seq 1..4 …
```

From here every append emits its `stream/event` notifications before the `appended` response is
written, so a subscriber never sees a response referencing a `Seq` it has not been shown.

### 8.2 Resume from SQLite after a crash

The process died mid-turn: `bash` was dispatched at `(0,0)` slot 1 and never answered, and
turn 0 never closed.

```
C → {"jsonrpc":"2.0","id":1,"method":"session/resume","params":{"session":"01JD…"}}
```

Server:

1. `sessions.schema_version == events::SCHEMA_VERSION` → else `-32002` / `VersionMismatch`.
2. `SELECT … ORDER BY seq` → `row_to_event` → `append_event` per row. All sixteen checks run;
   a lost row would fail here as `SeqOutOfOrder` naming the position.
3. `next_seq == MAX(seq)+1`, and `last_turn`/`last_step` match the maxima observed while
   walking the rows → else `-32005` / `Storage` (partially-applied write). The walk is already
   happening for `append_event`, so both tripwires are free.
4. `validate(&log)` → `[UnansweredCall { step: (0,0), call: "toolu_2" },
   UnclosedTurn { turn: 0 }]`.
5. Repair, reading the dispatch event for `toolu_2` to recover **slot 1** — guessing would trip
   `ResultCoordinateMismatch`:
   - append `ToolResult { call: toolu_2, step: (0,0), slot: 1, Synthetic { Aborted, … } }`
   - append `TurnEnded { turn: 0, reason: Interrupted }`
6. `validate(&log)` again → `Ok(())`. Otherwise `-32004` / `RecoveryFailed` carrying the
   residual violations as typed values, rather than
   serving a half-repaired session.

```
S → {"jsonrpc":"2.0","id":1,"result":{"type":"session_resumed",
     "summary":{"id":"01JD…","next_seq":42,"last_turn":3,
                "last_step":{"turn":3,"step":1}, …},
     "repaired":[{"repair":"synthetic_result","call":"toolu_2","seq":40},
                 {"repair":"turn_interrupted","turn":0,"seq":41}]}}
```

The repairs are ordinary appended events, so they persist, replay, and export like any other —
and the projection now shows a paired, provider-valid transcript that the next turn can build
on.

---

## 9. Followups this design inherits

Small, and each lands naturally here rather than in `events`:

1. **`EventLog::get(&self, seq: Seq) -> Option<&Event>`** — ruled in as a server prerequisite
   (§10 Q5), amended into the events plan as Task 7. `GetEventsBySeq`, provenance resolution,
   and crash recovery's dispatch lookup all need it, and events are contiguous from `Seq(0)` so
   it is an O(1) indexed read.
2. **`Lane::from_u8` gets its first consumer** — a schema round-trip test asserting that
   `(turn, step, lane, slot)` read back from SQLite reconstructs the same `SurfaceKey` that
   `event.op().key()` produces. Until now the function existed with zero callers; a column
   nobody can invert is a column nobody can trust.
3. **`EventRow`'s DDL doc comment says `seq INTEGER PRIMARY KEY`** — wrong once a second
   session exists (§2.1). Doc-only fix in `crates/events/src/storage.rs`.
4. **`write_jsonl` returns `io::Result`** — `ExportJsonl` maps it to `StorageFailure` with the
   `io::ErrorKind` in `detail`.

---

## 10. Open questions

**Q1 — One client per process, or many? → RULED: one.**
This deletes the event bus and all shared state (§6.1). Multi-client would cost a
`Subscriptions` registry behind a lock and an `Arc<Event>` fan-out — not hard, but concurrency
bought before a second client exists. Headless research runs use a second process against a
second database *copy*, which event sourcing makes safe rather than a fudge: a session is a
self-contained append-only log, so copying the file copies the whole truth and a replay run
cannot perturb the original. Revisit when the TUI and the REPL want to watch one live session
at once — that, not headless runs, is the real trigger.

**Q2 — Typed envelope or JSON-RPC 2.0? → RULED: JSON-RPC 2.0.**
One envelope style across both surfaces of design.md 3.6: the extension API must be JSON-RPC
because MCP is, and ACP/IDE interop later wants it client-side too. The error-flattening
objection is answered rather than accepted — `code` is a coarse routing category and the full
typed value rides in `error.data` (§5.6), so a client can still match on
`AppendError::PreambleAlreadyPresent`. Residual cost, recorded honestly: `data` is not part of
JSON-RPC's contract, so a generic JSON-RPC client sees only `code` + `message`. That is
acceptable because every client we intend to have is ours.

**Q3 — Poisoning versus a rollback API.**
§2.3 poisons a session when the SQL commit fails after the in-memory append succeeded. The
alternative is an `EventLog::rollback_last()` in `events` — but a public un-append is a loaded
weapon aimed squarely at the append-only invariant, and I would rather force a reload than own
that API. If commit failures turn out to be common (they should not be; they mean the disk is
gone), revisit.

**Q4 — Should `AppendError` gain `Serialize`? → RULED: yes, and `LogViolation` too.**
Forced by the Q2 ruling: putting the typed taxonomy in `error.data` is the entire reason the
JSON-RPC envelope costs nothing, and that requires both types to serialize. The price is real —
sixteen `AppendError` shapes and nine `LogViolation` shapes become wire format, so renaming a
field is now a protocol change. Acceptable at `SCHEMA_VERSION = 0` / `PROTOCOL_VERSION = 0`
with no compatibility promises (design.md 4.5), and these are the most heavily reviewed types
in the workspace. Both gain `Serialize + Deserialize` (clients decode, not just servers
encode) — events plan Task 8.

**Q5 — `EventLog::get(seq)`: server-side scan or events-side accessor?**
Ruled: accessor (§9.1). The scan alternative is O(n) per lookup and `GetEventsBySeq` with a
list of provenance seqs would be O(n·m), for a lookup that is trivially O(1) given contiguity.
This is a genuine widening of the events API, hence flagged rather than assumed.

**Q6 — NDJSON and U+2028/U+2029.**
`serde_json` emits those code points raw inside strings. Rust clients are fine
(`BufRead::lines` splits only on `\n`), but a JavaScript client using `readline` will split a
line in half — the exact trap pi documents for its RPC mode. Options: escape them on write
(cheap, slightly non-standard output), or document the constraint and let clients cope. I lean
escape; flagging because it makes our output differ byte-wise from vanilla `serde_json`.

**Q7 — `ExportJsonl` writes a server-side path.**
Simple and right for a single-operator local tool, but it is a protocol request that writes an
arbitrary file. Acceptable under design.md 1.3 (author only, no compatibility promises) and
called out so it is a decision rather than an oversight. If the server ever listens on
anything but a unix socket, this must become a streamed response instead.

**Q8 — `session/list` fails wholesale when one row is corrupt. → DECIDED: per-row degrade, not
yet implemented.**
`list_sessions` maps every row through `row_to_summary`, so a single `Inconsistent` row (a
half-written lineage pair, say) fails the entire listing. That is the wrong shape of fail-loud:
the user loses sight of every *healthy* session — including the ids they would need to
investigate the broken one — and a browse operation is exactly where partial results beat none.
Fail-loud exists to prevent silent progress on wrong data, which a per-row degrade satisfies so
long as the failure is *reported* rather than skipped: return the summaries that decode, plus an
explicit entry naming each row that did not and why. Recorded so this is a decision with a
rationale rather than an accident of `collect::<Result<_, _>>()`; the change belongs with
whoever next touches `row_to_summary`.
