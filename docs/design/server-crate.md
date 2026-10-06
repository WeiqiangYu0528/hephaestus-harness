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
[docs/plans/server-crate-plan.md](../plans/server-crate-plan.md). The §6.4 reader/writer split
(amendment, 2026-08-22) has its own plan:
[docs/plans/server-split-plan.md](../plans/server-split-plan.md).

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
  closed_at           INTEGER,
  hidden_at           INTEGER             -- session/delete (Task 12); NULL = visible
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

CREATE TABLE blobs (
  hash       TEXT    NOT NULL PRIMARY KEY,  -- lowercase hex sha-256 of `bytes`
  mime       TEXT    NOT NULL,              -- derived from the bytes at ingest, never asserted
  width      INTEGER NOT NULL,
  height     INTEGER NOT NULL,
  size       INTEGER NOT NULL,              -- length(bytes); a cache, like sessions.next_seq
  bytes      BLOB    NOT NULL,
  created_at INTEGER NOT NULL
) STRICT;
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
- **`sessions.hidden_at`** (Task 12) is the same kind of denormalised cache, for the same
  reason: `session/list` is SQL-only and serves non-resident sessions, so it cannot read the
  log to learn whether `SessionHidden` was appended. `load` asserts the column and the log
  agree, the same tripwire style as `next_seq`.
- **The `blobs` table** (Task 12, protocol-amendments-gui.md §2.3) has four things worth
  stating up front:
  - **No `session` column and no foreign key.** A blob is content-addressed, so one screenshot
    pasted into three sessions is one row — a `session` column would defeat deduplication and
    would be a lie the moment a session is forked (design.md 4.4).
  - **`STRICT` but *with* a rowid** — no `WITHOUT ROWID`, unlike `events`. `blobs` rows run up
    to `MAX_BLOB_BYTES`, and `WITHOUT ROWID` would put megabyte payloads in the index B-tree.
  - **Append-only, like events.** No `blob/delete`, no GC (Open Question Q8). Reclaiming space
    remains the user's, with `rm` on the file.
  - **`size` is denormalised** for the same reason `sessions.next_seq` is: read by
    `list`-shaped queries that must not load the payload. `length(bytes)` is the truth and the
    ingest path asserts they agree.

### 2.2 Two version gates, both fail-closed

| Constant | Guards | Checked |
|---|---|---|
| `events::SCHEMA_VERSION` | the event vocabulary | per session, on load |
| `server::DB_SCHEMA_VERSION` | the SQL shape above | per database, on open |

Neither has migrations pre-1.0 (design.md 4.5). A mismatch is refused outright with the found
and expected values — dsh's `SESSION_FORMAT_VERSION` stance. They are separate because they
change for different reasons: adding an index bumps one, adding a journal variant bumps the
other, and conflating them would force spurious rejections.

Task 12 (the `blobs` table plus `JournalEvent::SessionHidden`) is the first change that bumps
**both** constants in the same commit: a new table is the SQL shape
(`DB_SCHEMA_VERSION` 1 → 2), and a new journal variant is the event vocabulary
(`events::SCHEMA_VERSION` 1 → 2, landed by Task 11). That is the design working as intended,
not a conflation — the two bumps still guard independent things and either could in principle
land alone; this change simply happens to touch both.

### 2.3 Append: the single writer

`SessionStore` owns the `rusqlite::Connection` by value. It is not `Clone` and not `Sync`, and
every mutation takes `&mut self`. **Single-writer is therefore a property of the type, not a
convention** — the same technique as `ModelContext`'s absent constructor. There is no lock to
forget to take because there is nothing to share.

**The one deliberate exception (coordinator ruling, batch G2b, 2026-08-30): `BlobReader`.**
`gateway`'s per-connection HTTP handshake threads need to answer `GET /blob/{hash}` (§2.3's
own item 6) without ever reaching the `SessionStore` that `Listener::run`'s own thread holds as
a bare `&mut Server` for the WebSocket path alone — the batch that shipped the client half
(gui.md §8 item 7) found no seam and STOPPED rather than route around this doc's own words.
`BlobReader` (`crates/server/src/store.rs`) is that seam, and it does not weaken the invariant
above: it opens a SEPARATE connection to the same database file with
`SQLITE_OPEN_READ_ONLY` — no sessions, no events, no writes (a write attempted through it is
refused by SQLite itself, proven by `store::tests::blob_reader_connection_refuses_a_write`) —
and it is safe alongside `SessionStore`'s own writer connection for two reasons already true of
this database, not a new relaxation invented for this batch: it runs `journal_mode = WAL`
(`schema::initialize`), which is SQLite's own mechanism for admitting any number of concurrent
readers beside the one writer; and `blobs` rows are immutable by construction —
content-addressed, so the row's name IS the bytes — so a second connection can never observe a
half-written row or race a mutation the way it could against `sessions`/`events`. Every other
claim in this section — no lock, nothing to share, single writer by type — is unchanged: a
`BlobReader` cannot write, so it is not a second writer, only a second reader, which WAL mode
was always built to admit.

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

*Resolved 2026-09-01, [compaction.md](compaction.md) §3.3 and compaction-plan.md Task 1.
`EventLog` now carries a `declared_calls` index populated from `AssistantMessage::calls`, and
check 6c consults `open_calls ∪ declared_calls`, so a `Replace` over a step with a
declared-but-undispatched call is rejected with the same `AppendError::ReplaceAcrossOpenCall`
(its doc widened, no new variant). The alternative — refusing or shrinking the range at the
caller — was rejected because the caller is `core`, which holds no `EventLog` and reaches the
log only through `EventSink::context()`: a `ModelContext` exposes surviving nodes, not
unanswered calls, so the "cheaper" fix would have needed a **new seam on `EventSink`** to
deliver information `validate_surface` already had in a local field.*

*(Applied 2026-09-02, compaction-plan.md Task 15. The section stays rather than being deleted:
it is the record of a bug found by reading the spec rather than by a failure, and the
"Unreachable in v1" paragraph above is now history rather than a live claim — `turn/compact`
is served, and what makes the case unreachable is the widened check, not the refused method.)*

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

*Confirmed 2026-09-03 (mcp-plan.md Task 17, Amendment 7), [mcp.md](mcp.md) §9.1.* The first
sentence's "the extension API must be JSON-RPC because MCP is" is no longer a forward reference:
`crates/mcp` speaks JSON-RPC 2.0 over NDJSON to stdio servers with the same envelope shape, the
same `initialize`-first handshake, and the same batches-rejected decision this section made — and
the note in §5.1 that "MCP dropped it in later revisions" is now checked against a real client
rather than a spec reading. What did **not** follow, and is amended at design.md 3.6: sharing the
envelope did not produce a shared Rust type vocabulary. MCP's own types are a third vocabulary
translated at `crates/mcp`'s boundary, and that adapter is most of the crate.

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
    Sessions, Append, EventStream, Projection,           // v1: served
    TurnExecution, Steering, Approvals, Compaction,      // v1: not_yet_served
    Models, Blobs,                                       // added later, both splits (below)
    // Diffs,       added by diffs-plan.md, both splits
    // Compaction moved to `served` in both splits: compaction-plan.md Task 9, 2026-09-02
}

impl Capabilities {
    pub fn v1_without_loop() -> Self;
    pub fn v1_with_controls() -> Self;
    pub fn serves(&self, cap: Capability) -> bool;
}
```

*(`v1_with_controls` named explicitly here, and `v1_without_loop` re-labeled — amended
2026-09-04, server-collapse-plan.md Task 2: every `Server` constructor (`new`,
`with_ingredients`, and the now-deleted `with_controls` folded into both) produces
`v1_with_controls`; `not_yet_served` is empty by construction, §6.4.6. `v1_without_loop` is
unchanged as a value — `served` = `{Sessions, Append, EventStream, Projection, TurnExecution}`,
`not_yet_served` = `{Steering, Approvals}` — but no constructor produces it any more: it
survives only as a peer/fixture shape, hand-built afterward via the `Server::set_capabilities`
test seam. `scripted_daemon --echo` is the one production build that still advertises it,
explicitly rather than by construction; the rest of its 36 call sites across 5 crates are
client-side fixtures in `tui`/`cli`/`protocol` testing behaviour against a peer that does not
serve `Steering`/`Approvals`.)*

*(`Export` removed 2026-08-23: gateway-crate.md §9 takes `log/export` out of the protocol
outright — not narrowed to `not_yet_served`, REMOVED, the first deletion `PROTOCOL_VERSION`'s
own doc block has tracked (`crates/protocol/src/lib.rs`, 2 → 3). This enum, the method table
below, and the `Request`/`Response` shapes in the rest of §5.3 and in §5.5 all drop their
`Export`-shaped entries together. See §10 Q7 for the ruling in full.)*

*(`Models` and `Blobs` added: `models/list` (protocol-amendments-gui-plan.md Task 9,
`PROTOCOL_VERSION` 5 → 6) and `blob/put`/`blob/get` (Task 15) each needed a capability the
original `served`/`not_yet_served` split above did not name. Both are served in BOTH
capability splits from the start — see §5.3's rows for why neither depends on the control
inbox.)*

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
| `session/delete` | `Sessions` | no — it loads on demand | served |
| `log/append` | `Append` | **yes** | served |
| `log/events` | `EventStream` | no — SQL only | served |
| `log/eventsBySeq` | `EventStream` | **yes** — uses `EventLog::get` | served |
| `log/context` | `Projection` | **yes** — projects the in-memory log | served |
| `stream/subscribe`, `stream/unsubscribe` | `EventStream` | no | served |
| `models/list` | `Models` | no — asked before any session exists | served (both splits, Task 9) |
| `turn/submit` | `TurnExecution` | **yes** | served (core Task 10) |
| `turn/steer`, `turn/interrupt` | `Steering` | **yes** | served under the §6.4 split (amended 2026-08-22) |
| `turn/compact` | `Compaction` | **yes** | served (compaction-plan.md Task 10; §4.2a resolved) |
| `approval/respond` | `Approvals` | **yes** | served under the §6.4 split (amended 2026-08-22) |
| `blob/put` | `Blobs` | no — session-less, content-addressed | served |
| `blob/get` | `Blobs` | no — session-less, content-addressed | served |
| `skill/list` | `Skills` | no — it reads the session *summary*'s cwd, then the filesystem | served (both splits, skills-plan.md Task 11/12) |
| `mcp/servers` | `Models` | no — daemon-level; reads the three MCP scope files and, for `save`/`remove`, writes the user-scope `mcp.json` | served (both splits; docs/design/mcp.md §14, 2026-10-05) |
| `question/respond` | `Approvals` | no — it names no session; a control method (§6.4), accepted while a turn runs | served (docs/design/ask-user.md §5, 2026-10-06) |
| `approval/remembered` | `Approvals` | no — daemon-level; `list` answers from the pin store's memory, `remove` rewrites the pin file | served (docs/design/bash-approvals.md §6, 2026-10-06) |
| `session/fork` | `Sessions` | no — it reads the source's rows from SQL, and the fork it makes is loaded | served (docs/design/rewind.md §6, 2026-10-06) |
| `workspace/undoRestore` | `Diffs` | no — it reads the session *summary* (for its `cwd`), never the log, so the session need not be live | served (docs/design/rewind.md §6, 2026-10-06) |

*(Table amended for Task 18: `session/delete`'s residency cell — "no — it loads on demand" —
is the first cell in this table that is neither a flat yes/no/SQL-only. `hide_session` (Ruling
C3) loads the session via `SessionStore::load` if it is not already resident, appends
`SessionHidden`, and evicts it again afterward if it was not resident before the call.
Requiring residency first would force a client through `session/resume` — which runs crash
recovery — just to hide a session, so a structurally corrupt session could never be hidden at
all without first being repaired (Open Question Q5's cost, accepted on purpose).)*

*(Table amended for Task 15: `blob/put`/`blob/get` land session-less — a blob is content-
addressed, not scoped to any one session — and `Blobs` is served in BOTH capability splits from
the start, unlike every capability above it: neither method depends on the control inbox, and a
build with the `blobs` table (i.e. any build, since `DB_SCHEMA_VERSION` fails closed) can serve
them honestly. See protocol-amendments-gui.md §2.4/§5.2.)*

*(Table amended 2026-09-03 for skills-plan.md Task 18, Amendment 6 — two rows' worth of change,
one new and one widened.*

*__`skill/list` is the new row.__ It takes a `session` and not a `cwd`, deliberately: a
client-supplied server-side path is what killed `log/export` (gateway-crate.md §9), so the server
reads the cwd out of the session **summary** instead. That is why its residency cell is "no" —
`dispatch_list_skills` calls `SessionStore::session_summary`, never `SessionStore::load`, so a
session that is on disk but not resident answers without being loaded and without running crash
recovery. `Capability::Skills` is served in **both** splits unconditionally, joining `Models`,
`Blobs`, `Diffs` and `Compaction`: the test it passes is a fact about the build — this binary can
read directories — not about the control inbox (skills.md §7.2). A build wired with no
`SkillSource` at all answers an honestly **empty** index rather than an error, for the same
reason: `Capability::Skills` describes the binary, and "no skills here" is a value, not a failure
(skills.md §2.5's honesty doctrine, reaching the wire intact).*

*__`turn/submit`'s row is widened, not moved.__ The request gains one field —
`skills: Vec<SkillInvocation>`, defaulting to empty — and gains no capability, no second method
and no new residency requirement; its cell above still reads `TurnExecution` / **yes** / served.
There is deliberately no `skill/invoke` (skills.md §7.1, Ruling S13): a separate method would have
to answer "does it start a turn?", and both answers are bad. The field's cost is one refusal shape
in §6.4.4's validation table below, and nothing else in this table.)*

*(Table amended for Task 9: `models/list` is session-less for the same reason `blob/put`/
`blob/get` are — a client needs a model string BEFORE `session/create` can be called at all
(`{ cwd, model }`), so the method must be answerable with no session in play — and is served in
BOTH capability splits from the start, for the same reason `Blobs` is. Its response,
`ModelProfileView`, is a **hand-built DTO with four named fields and no `From<ProviderProfile>`
impl**, so a field added to `ProviderProfile` (`crates/core/src/ingredients.rs:50-73`, whose
`api_key` lives at `:60`) can never widen this response by accident (spec Ruling D3) —
`api_key` never crosses this seam. The named tripwire is
`models_list_never_carries_a_credential` and it is not optional.)*

*(Table amended 2026-08-22: the last four rows originally all read "not served". `turn/submit`
flipped with core-crate-plan.md Task 10; `Steering` and `Approvals` flip with the §6.4
reader/writer split — and only for a `Server` actually running under it, see §6.4.6.
`Compaction` stays refused until the §4.2a shadow-over-undispatched-call fix lands — **that fix
landed 2026-09-01 (compaction-plan.md Task 1) and the method flipped to served in Task 10, so
this clause is closed**; see §4.2a's own resolution note.)*

*(Table amended 2026-08-23: the `log/export` row is removed, not flipped — gateway-crate.md
§9 takes the method out of the protocol entirely (`PROTOCOL_VERSION` 2 → 3), because the
streamed replacement `log/export` was always going to need already existed under a different
name: `log/events`. A client now exports by paging it from `Seq(0)` and writing the file
itself. See §10 Q7.)*

*(Table amended 2026-10-06: four rows for methods that landed after the last amendment, each in its own
spec. `question/respond` and `approval/remembered` join `Approvals`. `session/fork` joins `Sessions` and
`workspace/undoRestore` joins `Diffs`. None needs a loaded session: a fork reads its source from disk
(`SessionStore::fork_session`), and an undo reads only the session's summary. The table still has no rows
for `turn/diff`, `session/setMode` and `websearch/key`.)*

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
    // `ExportJsonl` removed 2026-08-23 (`log/export`, gateway-crate.md §9, §10 Q7): the
    // client exports by paging `GetEvents` from `Seq(0)` and writing the file itself.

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
    // Reshaped, not added, by compaction-plan.md Task 9 (compaction.md §6.1): both fields
    // became `Option` — `None`/`None` is "harness, choose the cut and the tier".
    Compact { session: SessionId, range: Option<SurfaceRange>,
              strategy: Option<CompactionStrategy> },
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
    // `Exported` removed 2026-08-23 alongside `Request::ExportJsonl` — see the note above
    // and §10 Q7.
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
    /// Whether `session/delete` hid this session. Present on every summary, not only under
    /// `HiddenFilter::Include`, so a client rendering a mixed list does not have to infer it
    /// from which query it ran.
    pub hidden: bool,
    /// The model's configured context window, in tokens, or `None` when unconfigured — the
    /// ordinary state for a discovered model with no known window, not a degraded one
    /// (ctx-window-plan.md Tasks 1-3, `PROTOCOL_VERSION` 17 → 18). Derived at response time from
    /// the session's already-stored `model` plus server config
    /// (`AgentIngredients::context_window`) — never persisted, so `DB_SCHEMA_VERSION` is
    /// unchanged by it.
    pub context_window: Option<u32>,
    /// The first line of the first human-origin `UserMessage` that has any text, or `None`
    /// before one has been appended (ui-mac-native-plan.md T1, `PROTOCOL_VERSION` 22 → 23).
    /// A human prompt with no text (an image alone, or only whitespace) is skipped, so a later
    /// one can name the session. Derived at response time from the log via
    /// `SessionStore::find_human_message` plus `server::title::session_title` — never
    /// persisted, the identical placeholder-then-fill shape `context_window` set immediately
    /// above.
    pub title: Option<String>,
    /// The session's permission mode (permission-modes.md §5.2, Ruling P7), `#[serde(default)]`
    /// like the two fields above. `None` is not "unknown" the way `context_window`'s is: it means
    /// "this summary was not built from a loaded log". `Response::SessionCreated` and
    /// `Response::SessionResumed` always carry `Some`; `Response::Sessions` rows for sessions this
    /// process has not loaded carry `None`.
    pub mode: Option<PermissionMode>,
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

*(Amended 2026-08-23: superseded — see §10 Q1. A `Server` now serves **N connections from one
dispatch thread** (protocol-amendments-gui.md §1). The dispatch thread owns the `SessionStore`,
the `Subscriptions` set and the `Connections` registry, so after each append it pushes a
`stream/event` to each subscribed connection's writer channel directly. No bus, no shared
state, no `Arc<Mutex<_>>` — "N connections" means N reader threads, N writer threads and N map
entries, not N things running at once. One turn still runs at a time, server-wide (gui.md
§3.6). The diagram below is therefore the N=1 case: `transport::spawn_connection` generalises
"reader thread" and "writer thread" to one pair per connection, and `transport::dispatch_loop`
generalises "dispatch thread" to drain every connection's frames off the same `Connections`-
and `Subscriptions`-owning thread.)*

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

*(Amended 2026-08-22: the shipped v1 `transport.rs` collapsed this diagram into a single
`read → handle → write` loop, sound only under two preconditions its own module doc names —
`handle` never blocks, and every notification originates from a client request. Serving a real
turn broke the first precondition, which is why `Steering` and `Approvals` stayed
`not_yet_served` and why a turn's events reach the client as one burst after `TurnSubmitted`.
§6.4 rules the split this section always specified, extended to mid-turn control frames. The
`handle`-as-pure-function contract survives it: `handle` becomes a thin collector over
`handle_emit`, see §6.4.1.)*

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

*(Amended 2026-08-22: under the §6.4 split this contract is enforced at **append time**, not by
a post-hoc drain — the store-backed `EventSink` emits each `stream/event` the moment its append
commits (§6.4.2), so a turn's events reach the wire mid-turn. The ordering half of the contract
is unchanged and now holds by construction: every frame a request causes — its notifications
and then its response — travels through one ordered channel to one writer thread, so a
subscriber still never sees a response citing a `Seq` it has not been shown, and `subscribe`'s
response-before-historical exception (§8.1) is likewise preserved verbatim.)*

*(Amended 2026-08-23: the contract is now stated **per connection**. The notifications a
connection receives are exactly the events appended to the sessions **it** subscribed to while
it was subscribed. Steps 1–3 are unchanged and run per connection inside one synchronous
`subscribe_at_seam` call, which is also what a mid-turn subscribe uses — so the no-gap /
no-duplicate property has one implementation, not two. protocol-amendments-gui.md §1.)*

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

### 6.4 The split, extended to control frames — amendment, 2026-08-22

Plan: [docs/plans/server-split-plan.md](../plans/server-split-plan.md).

**Status: IMPLEMENTED, 2026-08-22** — all eleven plan tasks landed. The emit sink (§6.4.1),
append-time flush (§6.4.2), the three threads (§6.4.3), the control inbox and its
classification (§6.4.4), all three control paths — `ChannelApprover` with the single-entry
`ApprovalId` registry and `APPROVAL_TIMEOUT`, mid-turn steering, the boundary-poll interrupt
seam (§6.4.5) — and the construction-decided capability flip (§6.4.6) are live;
`cli::server_for` constructs every production server with the inbox, so a real handshake
advertises `Steering` + `Approvals` served. The worked `bash date` sequence below is pinned
frame for frame by `crates/server/tests/streaming_e2e.rs`.

Three live failures, all one root cause, motivate landing §6.1's split now
(observed 2026-08-21/22 in the TUI):

1. **No streaming.** A turn's events (`StreamDelta`, `ToolCallDispatched`, …) reach the client
   as one burst after `TurnSubmitted`, because `Server::handle` buffers everything in its
   return `Vec` and the single loop (`crates/server/src/transport.rs:75-131`) writes only after
   `handle` returns.
2. **The user's own message doesn't render until turn end.** Same mechanism: the prelude
   `UserMessage` is appended at step 0 (`crates/core/src/turn.rs:270-276`) but its
   `stream/event` sits in the buffer for the whole turn.
3. **`bash date` was auto-denied.** Interactive approvals cannot be served over a blocking
   loop, so the served path wires `DenyingApprover`
   (`crates/core/src/approver.rs:53-60`, `EchoIngredients`/`build_agent_parts`) — fail-safe,
   and correct until this amendment, but useless for a human at a TUI.

This section rules the fix in five parts: the emit sink (§6.4.1), append-time flush (§6.4.2),
the three threads and their shutdown semantics (§6.4.3), control-frame routing — the
channel-backed approver, mid-turn steering, and the interrupt seam (§6.4.4–6.4.5) — and the
capability flip (§6.4.6). §6.4.7 lists what does *not* change, and the additive protocol
deltas, honestly.

#### 6.4.1 The emit sink — `handle` grows an output channel, not a new shape

| | Ruling |
|---|---|
| **Chosen** | `Server::handle_emit(&mut self, from: ConnectionId, msg: ClientMessage, emit: &mut dyn FnMut(ServerMessage))`. Every frame the request produces — notifications first, response last, exactly today's `Vec` order — is passed to `emit` at the moment it exists. `handle(msg) -> Vec<ServerMessage>` **stays**, reimplemented as a three-line collector over `handle_emit` (`self.handle_emit(ConnectionId::LOCAL, msg, &mut |m| out.push(m))`), so the pure-function testing story is untouched — see the amendment below for what "untouched" means once `from` exists. |
| **Rejected: `emit` as a `Server` field** (`Box<dyn FnMut>` / a stored `Sender`) | Entangles transport with dispatch at construction time; `Server::new` in tests would need a drainable stateful sink; and the effect becomes invisible in `handle`'s signature — the signature *is* the documentation that this function pushes frames mid-call. |
| **Rejected: keep `Vec` return, flush from the loop** | That is the current code and the current bug: nothing can leave the process while `handle` is still executing `Agent::run_turn`. |

The sink is a parameter, threaded by reference; production passes a closure over the
writer-channel `Sender` (§6.4.3), tests pass a `Vec` collector.

*(Amended 2026-08-25: `handle_emit` gained a second parameter, `from: ConnectionId`, at plan
Task 3 (protocol-amendments-gui.md §1.3's connection axis) — reflected in the signature above.
It is used only for the per-connection handshake gate; frames a request produces still all go
to the same `emit`, nothing fans out to other connections here (that is Task 4). This section
originally claimed "every existing dispatch test are untouched, byte for byte." That is true of
every test that calls `Server::handle` — the common case, and the one Global Constraint 11
actually binds: byte-identical output for a one-connection server — but not of the smaller
number that call `handle_emit` directly, each of which needed a `ConnectionId` argument added
to its call site. protocol-amendments-gui.md §1.12 carries this correction; its own amendment
list did not originally cover this section, which is recorded there too.)*

#### 6.4.2 Append-time flush — the streaming contract enforced structurally

`StoreSink` (`crates/server/src/dispatch.rs:995-1046`, the server's `EventSink` impl) gains a
borrow of `Subscriptions` and the emit sink. Its `append`/`append_batch`, after
`SessionStore::append` commits, immediately emits one `stream/event` per minted seq if the
session is watched — the same check `notify_subscribers` (`dispatch.rs:652-672`) performs
today, moved from after-the-turn to at-the-append. The post-turn `sink.appended` drain is
deleted; `notify_subscribers` itself converts to emit-based and keeps serving the non-turn
paths (`log/append`, `session/close`, `session/resume` repairs) at their existing call sites.

Consequences, stated so they cannot be missed:

- `StreamDelta` (events `journal.rs:92`), `ToolCallDispatched`, `ApprovalRequested`, the step-0
  prelude `UserMessage` — everything the loop appends — reaches the writer channel **mid-turn,
  in append order**. This is the burst inversion tui-crate.md §10 predicted.
- §6.2's ordering is *strengthened*, not renegotiated: notifications for a request's seqs are
  emitted strictly before that request's response, because appends happen before the response
  is built. The `subscribe` response-first exception is untouched (`dispatch_subscribe`,
  `dispatch.rs:752-790`, already emits response-then-historical through the same path).
- Borrowing is a split borrow of `Server`'s fields (`&mut store`, `&subs`, plus the `emit`
  parameter) — no `RefCell`, no clone of the subscription set.

#### 6.4.3 The three threads — channels, ownership, shutdown

```
            reader thread                    dispatch (the serve caller's thread)          writer thread
 stdin ──▶  owns R: BufRead          ──mpsc─▶ owns Server (store + subs + control inbox) ──mpsc─▶ owns W: Write ──▶ stdout
            parse_line only, no               handle_emit; runs turns; classifies                 write_message,
            protocol knowledge                control frames (§6.4.4)                             one frame per line
```

> **Amended 2026-09-21 — there is a FOURTH box, and the middle one's job changed**
> ([concurrent-turns.md](concurrent-turns.md) §2.2, concurrent-turns-plan.md Amendment 5). Dispatch
> still owns `Server` and still never crosses a thread boundary, so §2.3's
> single-writer-**by-type** property is untouched and `Server` still needs no `Send`. What it no
> longer does is *run turns*:
>
> ```
>    reader thread(s)           dispatch (the serve caller's thread)            writer thread(s)
>  ──▶ parse_line only  ──mpsc─▶ owns Server: store + subs + connections  ──mpsc─▶ write_message
>      no protocol             + the turn registry + the approval registry        one frame per line
>      knowledge               SERVES appends; routes control frames
>                                    ▲                    │
>                        Inbound::Store(op, reply)   RoutedControl
>                        Inbound::TurnFinished       (steer / interrupt / approval decision)
>                                    │                    ▼
>                            N turn-runner threads — one per LIVE turn, up to
>                            [concurrency] max_turns. Each owns its whole Agent
>                            (provider, tools, approver, delegate), reaches the
>                            store ONLY by asking, and dies when its turn ends.
> ```
>
> The diagram is redrawn from concurrent-turns.md §2.2's rather than invented a second time. Three
> properties a reader should take from it: the turn threads reach `SessionStore` through **no
> handle at all** — they send a `StoreOp` and block on a single-use reply channel, which is why
> §2.3 needed no weakening; `Inbound::Store` and `Inbound::TurnFinished` ride the **same** inbound
> channel the reader threads already use, because `std::sync::mpsc` has no `select`; and the turn
> registry is a plain `BTreeMap` field of `Server`, so "which turns are live" is answered by
> reading one map on one thread.
>
> **The shutdown table's "Reader EOF mid-turn" row is NARROWED by the same change, and this is
> where server-crate.md carries the predicate protocol-amendments-gui.md §1.8's Ruling A8 states.**
> That ruling moved the predicate from *"this connection's reader hit EOF"* to *"the connection set
> is now empty"*; it is narrowed again now: **`Connections::is_idle()` stops being evidence that a
> turn should end at all.** With N turns it has no answer to WHICH turn an empty connection set
> should abort, and concurrent-turns.md §4.5 requires a detached child to outlive every client. It
> keeps its other job — one conjunct of three in the idle-shutdown predicate — and
> `ControlInbox::evict`'s return value no longer feeds `ControlEvent::Disconnected`. **Turn
> liveness belongs to the turn registry; a client that wants a turn stopped sends
> `turn/interrupt`.** In the code this is not a new check but the absence of one:
> `RoutedInbox::poll` never synthesizes `ControlEvent::Disconnected`, so the old test
> `disconnect_mid_turn_closes_the_turn_durably` was **deleted** rather than re-ignored and
> `disconnect_mid_turn_does_not_abort_the_turn` was written to pin the inverse. One real hole was
> found and closed on the way: a disconnect while an approval was genuinely pending used to leave
> the turn thread blocked for the full 30-minute `APPROVAL_TIMEOUT` with `serve` unable to return,
> because the "nobody could hear it" guard ran only at mint time — `Inbound::Disconnected` now
> re-runs it and cancels every live turn's pending approval. **The amendment at Ruling A8's own
> site is still owed**: concurrent-turns.md §12 Amendment 11 cites this file for it, but A8 lives
> in [protocol-amendments-gui.md](protocol-amendments-gui.md) §1.8, which Task 13's file list does
> not name.

- **Reader** owns the read half. It runs today's `parse_line` and *nothing else* — it sends
  `Inbound::Frame(ClientMessage)` or `Inbound::Malformed { id, error }` (the four envelope
  errors, §6.3) down one channel and never constructs any other frame. On EOF it drops its
  `Sender` and exits.
- **Dispatch** is the thread that called `serve` — `Server` never crosses a thread boundary,
  so `SessionStore`'s single-writer-by-type property (§2.3) is untouched and `Server` needs no
  `Send`. Its loop: pop the deferred queue (§6.4.4), else `recv`; `Malformed` becomes an error
  frame; `Frame` goes through `handle_emit` with `emit` forwarding to the writer channel.
- **Writer** owns the write half: `recv` → `write_message` (flush per frame, U+2028/29
  escaping — unchanged) until its channel closes. A write error (client hung up:
  `BrokenPipe`) exits the writer early; dispatch observes the next `send` failing and treats
  it as a disconnect (below).

**Channel types: `std::sync::mpsc::channel` (unbounded), both hops.** Rejected:
`sync_channel` (bounded) for dispatch→writer — a full channel would block the dispatch thread
mid-turn on a slow-reading client, recreating the §6.1 deadlock one layer down. Unbounded is
*(amended 2026-08-23: the "one local client (Q1) makes the memory bound acceptable" clause here
is superseded by §10 Q1 — see the pointer below)* safe here regardless: the reader thread
guarantees a connection's own client can never be blocked *writing* to us (transport.rs's old
precondition 2 dissolves), and a client that stops reading costs memory in our process, not
liveness. No `tokio`, no async — two threads, two channels, per CLAUDE.md's no-async-runtime
invariant.

*(Amended 2026-08-23: unbounded is still correct here for the reason above — a bounded channel
would block dispatch mid-turn. What changed is the *bound*: with N connections the memory cost
is per connection and is unbounded in session size, not just in time. Measured, not solved:
gui.md §5.6, protocol-amendments-gui.md §1.11. **Do not bound this channel without re-deriving
the deadlock argument above.**)*

**Shutdown and error paths, exhaustively:**

| Event | Ruling |
|---|---|
| Reader EOF, dispatch idle | Reader's sender drops; dispatch drains what was already read, drops the writer sender; writer drains and exits; `serve` joins both and returns `Ok(())`. |
| Reader EOF mid-turn (client disconnected) | The control inbox reports `Disconnected` (§6.4.4): a blocked approval wait returns `Cancelled`, and the turn **aborts at the next step boundary**, appending `TurnEnded { reason: Aborted }` durably. Already-read frames are then drained normally (a half-closed client may still be reading), then shutdown as above. **Rejected: finish the turn and discard** — spends a whole model turn plus tool executions for nobody, and a pending approval would sit until timeout. **Rejected: kill the turn non-cooperatively** — there is no safe way to kill a thread, and even the cooperative equivalent of "stop without closing the turn" would manufacture a crash-window log (§4.1) needing repair on resume when a clean `TurnEnded` was one append away. |
| Writer write error (`BrokenPipe` etc.) | Writer exits. Dispatch's next emit `send` fails → same disconnect path as reader-EOF-mid-turn: abort at next seam, durable close, stop. `serve` maps `EPIPE` to a clean return per transport.rs's existing `ServeError::Io` guidance. |
| Dispatch done | Drops the writer sender — the writer's `recv` `Err` is its shutdown signal, after draining every queued frame. No sentinel message, no flag. |

*(Amended 2026-08-23: the "Reader EOF mid-turn" and "Writer write error" rows' predicate is now
"**the connection set became empty**", not "this connection's reader hit EOF". One connection
leaving evicts its `Connections` entry and its subscriptions and does nothing else —
`serve_stdio`'s behaviour is bit-for-bit unchanged, its connection set having exactly one
member. protocol-amendments-gui.md §1.8.)*

`serve<R, W>` keeps its signature plus `R: BufRead + Send`, `W: Write + Send`, and uses
`std::thread::scope` so borrowed readers/writers still work. **Termination contract,
documented at `serve`:** the connection ends when the client closes its write end (EOF). A
client that neither reads nor closes can leave `serve` blocked in the reader — exactly as true
of the old single loop blocked in `read_until`, so this is not a regression, but it is now a
stated contract rather than an accident. Both in-repo clients close their pipe ends on exit,
and stdio serving ends at process death.

#### 6.4.4 Control frames — classified by dispatch, consumed at the turn's seams

While a turn runs, three methods must still make progress: `approval/respond`, `turn/steer`,
`turn/interrupt` (the control frames). Everything else waits — one client, one dispatch
thread, no concurrent turns (Q1 stands).

| | Ruling |
|---|---|
| **Chosen: one inbound channel; dispatch-side classification; control consumed at the turn's seams** | The reader stays protocol-ignorant. Dispatch owns a `ControlInbox` (new `crates/server/src/controls.rs`): the inbound `Receiver`, a `VecDeque` of deferred non-control frames, a clone of the writer `Sender`, and the per-turn context (pending `ApprovalId`, the session's `DrainMode`). While a turn runs, the turn's two natural blocking points pull from the inbox — the approval wait (§6.4.5a) and the step-boundary poll (§6.4.5b–c). Control frames are acted on there; every other frame is deferred and served in arrival order after the turn. Ordering between control and non-control frames is thus exactly pipe order, observable in one place. |
| **Rejected: reader-side classification onto three side channels + an atomic interrupt flag** | The reader gains protocol knowledge it otherwise doesn't need; ordering between a control frame and the non-control frame before it becomes a cross-channel race; the idle path forces dispatch to poll multiple channels with no `select` in `std::sync::mpsc`; and the atomic flag is redundant once the inbox exists — an `Interrupt` frame on the one channel wakes a blocked `recv_timeout` just as well. |
| **Rejected: run the turn on its own thread, keep dispatch free** | Requires `SessionStore`/`Server` behind `Arc<Mutex<_>>` — the exact "single writer as a convention, not a type" regression §2.3 forbids — or a second store connection (two writers, §6.1 forbids). And it buys nothing: the turn's seams are precisely where control input is *consumable* anyway; between seams the loop is inside a provider stream or a tool, where a steer could not legally take effect regardless. Latency between seams is bounded by the provider/tool timeouts `core` already owns and is honest: an interrupt takes effect at the next step boundary, and a running `bash` completes (or hits `EXEC_TIMEOUT`) first. *This rejection is cited again, at child-session scope, by [subagents.md](subagents.md) §2.1 — which reaches the same conclusion for the same two reasons and rules nested-blocking rather than a second thread. The two are one ruling applied twice, and lifting either lifts both.* **NARROWED 2026-09-19 by [concurrent-turns.md](concurrent-turns.md) §2.1, landed 2026-09-21. This row's disjunction — `Arc<Mutex<_>>` or a second connection — enumerated the ways to give a turn thread ACCESS to the store, and BOTH REMAIN REJECTED. It did not consider giving the turn thread no access at all: the turn asks, and the dispatch thread (still the sole owner, still the single writer) serves. The row's second reason — "it buys nothing, the turn's seams are where control input is consumable anyway" — was correct about steering, which is what this row rules on, and does not price throughput, which is what the concurrency spec rules on. The "one ruling applied twice" note is likewise NARROWED: lifting this one lifted subagents.md §2.1, exactly as predicted, and §2.4's deferral of background children was cashed in the same pipeline.** *The narrowing is measured, not merely argued: no `Mutex`/`RwLock` over `SessionStore` exists anywhere in `crates/server/src/`, and there is still exactly one read-write `rusqlite::Connection` (`SessionStore::open`) plus the one pre-existing read-only `BlobReader` — both pinned by `constraint_2_no_lock_over_session_store_and_one_writer_connection`.* |

*(Amended 2026-08-23: two more frames are consumed at the seams — `initialize` and
`stream/subscribe` — because with N connections a five-minute turn would otherwise leave a
newly attached client unable to complete its handshake, and therefore unable to be shown the
approval that turn is blocked on. Both are served from a turn-scoped `Rc<RefCell<_>>` share of
the store and the subscription set, through narrow functions the ordinary dispatch path also
calls. Everything else still defers. protocol-amendments-gui.md §1.4.

A third frame is ALSO consumed immediately at this seam, for a reason this amendment did not
originally cover: `Inbound::Connected` itself. A brand-new connection cannot reach
`initialize`/`stream/subscribe` at all if its own registration is deferred, so it is registered
immediately AND still redelivered via the deferred queue afterward, solely so
`transport::dispatch_loop`'s `pending` admission counter — a mechanism entirely private to that
loop — still sees it.)*

*(Amended 2026-09-21, [concurrent-turns.md](concurrent-turns.md) §4.4 / §12 Amendment 4,
concurrent-turns-plan.md Tasks 4 and 4b. **Everything the 2026-08-23 amendment above describes —
the mid-turn seam service of `initialize` and `stream/subscribe`, the `Inbound::Connected`
redelivery dance, and the deferred `VecDeque` all three sit on — is DEAD IN PRODUCTION.** The
problem it solved does not exist any more: dispatch no longer blocks inside a turn, so a
five-minute turn cannot leave a newly attached client unable to handshake, and `classify_mid_turn`
is never reached by any `serve` / `serve_stdio` / `Listener::run` daemon. **The mechanism is
nonetheless STILL IN THE TREE, and that distinction is the honest one.** A bare `Server` driven
only through `handle`/`handle_emit` — concurrent-turns-plan.md Global Constraint 4's inline path,
now test-only — still takes it, and roughly six `controls.rs` tests plus all of
`multi_client_e2e.rs` pin that mechanism rather than the behaviour it implements. Deleting it
blind, with no compiler in the deleting task, is what cost this pipeline a nine-hour gate run
once; the deletion is named as that plan's **Task 4b** and is **not done**. Read this amendment as
history of a real problem, not as a description of a live code path — and read the coverage it
still carries with suspicion, since every test exercising it exercises a path no real daemon
takes.)*

**Validation, ruled per frame** (all typed, none silent):

| Frame | Situation | Answer |
|---|---|---|
| `approval/respond` | no approval pending, or `ApprovalId` ≠ the pending one | `-32007` `ErrorData::Approval { approval }` (exists; the pending entry, if any, is kept — a wrong id must not burn the real request) |
| `turn/steer` | no turn running in that session | `-32008` **`ErrorData::NoActiveTurn { session }`** (new variant; the category fits its charter — "the session exists; the thing asked for inside it does not") |
| `turn/steer` | `drain` ≠ the running session's configured `DrainMode` | **refused**, new category `-32009` **`ErrorData::SteerRejected { session, requested, configured }`** — see the obstacle note in §6.4.5b |
| `turn/interrupt` | no turn running | `-32008` `NoActiveTurn` — **rejected: idempotent success**, which would claim an effect that did not happen; the TUI's Esc handler treats the typed error as its no-op |
| `turn/interrupt` | turn running, interrupt already pending | consumed; second ack emitted (latest-wins, idempotent while a turn is live) |
| `turn/submit` | `skills` names a skill the **fresh** scan does not list | `-32008` **`ErrorData::UnknownSkill { name, known }`** (`NOT_FOUND`, reused — same charter as `UnknownSeq`/`NoActiveTurn`/`UnknownBlob`: the session exists, the thing named inside it does not) (skills-plan.md Task 10, skills.md §7.2). `known` is carried because the client that asked is the client that will render "did you mean", and the list is already in hand |
| `turn/submit` | `skills` names a listed skill whose body cannot be read (permissions, over `SKILL_BODY_MAX_BYTES`, vanished between scan and read) | `-32005` **`ErrorData::SkillUnreadable { name, reason }`** (`STORAGE`, reused — the name *resolved*; this is an IO failure reading a file, which is what that code already means) |
| `skill/list` | a turn is running in that session | **not a control frame** — deferred by `ControlInbox` and served in arrival order after the turn, exactly like every other ordinary request. Nothing on the server blocks waiting for a client to ask for a skill list, so there is no deadlock for a bypass to solve |

*(Table amended 2026-09-03, skills-plan.md Task 18, Amendment 6.* **`turn/submit` earns two rows
here rather than one because the refusal is atomic and that is the load-bearing part.** Every name
in `skills` is resolved and expanded **before `Agent::new`** and before any store mutation
(`crates/server/src/dispatch.rs`'s `dispatch_submit_turn`): on the first unknown or unreadable
name the whole submission fails and **no event is appended at all** — not the catalog, not a
partial expansion, not a `TurnStarted`. A half-expanded turn would be a worse failure than a
refused one, and `submit_turn_with_unknown_skill_name_errors_with_no_new_events` is the test that
holds it. Resolution runs against a **fresh** scan, never the frozen catalog (skills.md §4.5,
Ruling S9): a skill authored mid-session is invocable immediately even though the model was not
told about it until the next session, and `skill/list`'s two digest fields —
`catalog_digest_at_session_start` and `catalog_digest_now` — are how a client says so honestly
rather than pretending the divergence does not exist. **`skill/list` gets a row in this table
despite never being a control frame** because the table is where a reader looks to find out
whether a method is one; a method that is silently absent reads as an oversight.*)

#### 6.4.5 The three control paths through `core`'s existing seams

**(a) Approvals — a channel-backed `Approver`, no `core` change.** `core::Approver`
(`approver.rs:39-44`) is already blocking by contract, and `orchestrator::gate`
(`orchestrator.rs:54-137`) already appends `ApprovalRequested` before consulting it, appends
`ApprovalDecided` after, and maps all five `ApprovalDecision`s — including `TimedOut` (→
synthetic `ApprovalTimeout` deny) and `Cancelled` (→ synthetic `Aborted` deny). The server
supplies `ChannelApprover` (in `server::controls`), which on `request(prompt)`:

1. Mints the next `ApprovalId` (the `next_approval` counter §6.1 reserved on `Server`;
   strictly increasing per connection) and records `(ApprovalId, ToolCallId)` as the pending
   registry entry — the registry §7 promised, at most one entry deep because approvals are
   serialized by construction. *(Amended 2026-09-21,
   [concurrent-turns.md](concurrent-turns.md) §4.1 / §12 Amendment 4: **at most one entry per
   RUNNING TURN**, not one entry server-wide. N turns can each be parked on their own `Ask` at
   once, so the registry is a second `BTreeMap<ApprovalId, SessionId>` on `Server` beside the turn
   registry, and each `LiveTurn` carries its own `pending_approval`. The ids still come from the
   one `next_approval` counter, so they stay strictly increasing regardless of which path minted
   them, and `approval/respond` is still first-answer-wins per approval — a decision for one
   session's id can never resolve another's. The mint itself is a single non-blocking round trip:
   the turn thread asks, dispatch mints and broadcasts and replies `Minted`/`NoListener`, and the
   turn thread then blocks on ITS OWN channel for the decision, so dispatch is never blocked on a
   human.)*
2. Emits `Notification::ApprovalRequest { approval, session, request }` (wire shape already in
   `rpc.rs:140-149`). Note the order on the wire: the gate's `ApprovalRequested` journal event
   was appended — and therefore flushed as `stream/event` (§6.4.2) — *before* this
   notification.

   *(Amended 2026-08-22 — **the wire prompt was dropping the arguments**, and a user hit it.
   `core::ApprovalPrompt` carries the whole `ToolCallRef` (`{ id, slot, name, args }`), but the
   wire `ApprovalPrompt` was only `{ call, summary, policy }`, and `ChannelApprover` narrowed
   the core prompt to `call: prompt.call.id` — dropping `name` and `args` at this exact line.
   The client therefore had nothing to render but a tool-call id and the policy's own reason
   text, so a TUI modal for `curl -s --max-time 10 "https://wttr.in/Vancouver?format=j1"` read
   `tool call call_yo7r2z80` / `curl: name or an argument is not a resolvable literal` and never
   once named the command. The report was exactly right: "I don't know what I am approving
   for." A permission prompt that cannot state what it is asking about is worse than none — it
   trains a human to say yes to nothing in particular.*

   *The wire `ApprovalPrompt` now carries **five** members:*

   | field | what it is | why it is here |
   |---|---|---|
   | `call` | `ToolCallId` | the correlation handle `approval/respond` answers against — NOT something a human reads a command out of |
   | `name` | the tool's name (`bash`, `write`, …) | the WHAT: tells a client which argument matters and how to present it |
   | `args` | the call's arguments, **verbatim** `serde_json::Value` | the WHAT, and the thing actually being authorised. No summarising, no eliding, no truncating at this seam: what a human approves and what runs must be the same text |
   | `summary` | the policy's `Ask { summary }` | the WHY — it explains the question, it does not answer "what would run" |
   | `policy` | `POLICY_LABEL` | which seam asked |

   *`ChannelApprover` fills `name`/`args` by cloning them off `prompt.call`; nothing else in
   this step changes. `PROTOCOL_VERSION` went 1 → 2 for it — additive on the wire, but this
   repo's rule is that ANY protocol-vocabulary change bumps, and a v1 client decoding a v2
   prompt would be missing precisely the two fields that make a prompt safe to answer.
   Tripwires: `approval_prompt_pins_name_and_verbatim_args_on_the_wire` and
   `a_prompt_without_name_and_args_does_not_decode` (`protocol/src/rpc.rs`),
   `the_wire_prompt_carries_the_bash_command_in_full` and
   `a_non_bash_call_crosses_the_seam_with_its_arguments_too` (`server/src/controls.rs`). The
   client half is tui-crate.md §10's amendment.)*
3. Blocks on the inbox with deadline **`APPROVAL_TIMEOUT` = 30 minutes** — provenance:
   openclaw's default exec-approval timeout, which fails closed on expiry
   (reports/openclaw.md §3, exec-approvals). **Rejected: codex Guardian's 90 s fail-closed
   window** (reports/codex.md §3) — that constant times out a *model* reviewer, not a human;
   a person who steps away mid-session would come back to a silently denied tool call.
   Timeout returns `ApprovalDecision::TimedOut` — the gate denies, so the fail-safe stance is
   preserved: **no path ever runs an unapproved call**, and the ingredients-built approver
   (`DenyingApprover` unless a real one is configured) remains the fallback for any `Server`
   without a live connection (§6.4.6; the fallback guard added just below).

   *Amended 2026-09-04 (server-collapse-plan.md Task 1) — a guard now precedes step 1 above,
   checked at Ask time rather than at turn start (a connection can attach mid-turn):
   `ControlInbox::request_approval` first checks whether anyone could possibly hear the
   broadcast in step 2 at all — no attached `LOCAL` writer AND an idle `Connections`. If so it
   mints no `ApprovalId`, broadcasts nothing, and returns `fallback.request(prompt)`
   immediately — `fallback` being the approver `dispatch_submit_turn` built from ingredients
   before substituting `ChannelApprover` in, no longer discarded the way it was before every
   `Server` owned a control inbox. The argument: an `ApprovalId` is learnable only through the
   `approval/request` notification below, which reaches only a subscribed connection, and with
   none present and no way for one to arrive (a late joiner can only appear as a real
   `Inbound::Connected` from a transport this server has none of) there is no one to time out
   waiting for — waiting the full 30 minutes for an answer nobody could hear is fail-*stuck*,
   not fail-safe. One genuine production behaviour change follows: a controls-bearing daemon
   whose last connection left mid-turn now denies a subsequent `Ask` instantly via
   `DenyingApprover` (`SyntheticReason::Denied`) instead of stalling 30 minutes and denying via
   `ApprovalTimeout` — strictly better, still fail-closed, and the turn was going to abort at
   the next boundary poll anyway (§6.4.3's disconnect row). Test:
   `an_ask_with_no_connection_to_ask_falls_back_to_the_built_approver_immediately`
   (`controls.rs`), which asserts an elapsed-time bound so a regression fails loudly instead of
   stalling CI for 30 minutes.*
4. While blocked: a matching `approval/respond` clears the registry, emits
   `Response::ApprovalRecorded { approval }` (new variant), and returns the decision; a
   mismatched id answers `-32007` and keeps waiting; a `turn/steer` is buffered in the inbox
   for the next boundary poll; a `turn/interrupt` or `Disconnected` emits its ack, latches in
   the inbox, and returns `Cancelled` — the gate denies the call as `Aborted`, and the latched
   interrupt ends the turn at the next boundary. Non-control frames defer as always.

*(Amended 2026-08-23: steps 5–6, protocol-amendments-gui.md §1.5 — multi-connection broadcast.)*

5. The `approval/request` notification goes to **every connection subscribed to the session**,
   not only the one that submitted the turn; the `ApprovalId` is process-scoped, so any of them
   may answer and the first matching `approval/respond` wins.
6. Every exit of the wait — answered, `TimedOut`, `Cancelled` — emits one
   `Notification::ApprovalResolved { approval, session }` to the same set. Turn completion
   cannot leave a request pending (the registry is cleared on every break path); `end_turn`
   asserts it.

**(b) Steering — enqueue into the queues `core` already has.** `SteeringQueues`
(`steering.rs:45-155`) and its durable `SteeringEnqueued`-then-drain contract exist and are
tested; both drain sites are already wired in `run_turn` (`turn.rs:277-281`). What is missing
is only a way for input to *reach* the queues mid-turn — the boundary poll (c) delivers each
buffered steer to `core`, which enqueues via the existing path (durable before ack) and
reports the minted `SteerItemId` back through `TurnControls::steer_enqueued`; the server then
emits `Response::Steered { session, item, channel }` (new variant) correlated FIFO with the
buffered `RequestId`s — order is preserved by construction, single thread, single queue.

*Obstacle, recorded honestly:* `Request::Steer` carries a per-request `drain: DrainMode`
(`request.rs:135-144`), but `SteeringQueues` fixes one `DrainMode` at construction from
`SessionConfig` (`steering.rs:57`, `turn.rs:215`). v1 resolves the mismatch by **refusal, not
reinterpretation**: dispatch captures `cfg.drain_mode` into the inbox when the turn's
ingredients are built, and a steer whose `drain` differs answers `-32009 SteerRejected`
naming both modes. Rejected: silently applying the configured mode (dishonest — the request
asked for something else); honoring per-item drain modes (a `core` queue redesign with
unclear mixed-mode semantics, far beyond this amendment's minimal-core-change budget). Both
in-repo ingredients configure `OneAtATime`, and the TUI sends what §5.3's docs tell it to.

**(c) Interrupt — the one genuine `core` change, named precisely.** `run_turn`'s loop has
**no abort seam today** (verified: `turn.rs:262-313` — `StepAttempt::Aborted` arises only from
the recovery ladder). The minimal change, in full:

- New module `crates/core/src/controls.rs`:
  `enum ControlEvent { Steer { channel: SteerChannel, content: Vec<ContentBlock> }, Interrupt, Disconnected }`;
  `trait TurnControls { fn poll(&mut self) -> Vec<ControlEvent>; fn steer_enqueued(&mut self, item: &SteerItemId); }`
  (poll is non-blocking, FIFO; `steer_enqueued` is called once per delivered `Steer`, in poll
  order — the trait doc states the contract that an `Interrupt`/`Disconnected` returned from
  `poll` **will** end the turn at this boundary, which is what licenses the server to ack it);
  `struct NoControls` (empty poll) as the default.
- `Agent` gains `controls: Option<&'a mut dyn TurnControls>` and
  `pub fn set_controls(&mut self, …)` — `Agent::new`'s signature is untouched, so every
  existing constructor call site compiles unchanged.
- `run_turn` polls **at the top of each loop iteration, before `StepStarted`**
  (`turn.rs:262`): steers → `SteeringQueues::enqueue` (durable, then `steer_enqueued`);
  `Interrupt`/`Disconnected` → `reason = TurnEndReason::Aborted; break` — the turn closes with
  the ordinary `TurnEnded` append, all calls already answered because the prior step
  completed. **`TurnEndReason::Interrupted` is not used and must never be**: events
  `journal.rs:375-377` reserves it for crash recovery, where its presence is unambiguous
  evidence of process death (§4.2). A live interrupt is an *orderly* abort.

Nothing else in `core` changes: not `Approver`, not `SteeringQueues`, not `orchestrator`, not
`step.rs`.

#### 6.4.6 The capability flip — advertised per construction, not per release

`Capabilities` gains `v1_with_controls()`: `served` += `Steering` (which is the whole
`turn/steer` + `turn/interrupt` method family, `request.rs:200-202`) and `Approvals`;
`Compaction` stays `not_yet_served` — its blocker is §4.2a's shadow-over-undispatched-call
fix, entirely unrelated to threading, and flipping it here would advertise a lie.

*Amended 2026-09-02 (compaction-plan.md Task 15, [compaction.md](compaction.md) §6.3): the
§4.2a blocker is resolved and `Compaction` is now `served` in **both** splits — the flip is
unrelated to threading in the other direction too, since a manual compaction is an ordinary
request served at a turn boundary and needs neither the control inbox nor the reader/writer
split. The consequence §6.3 predicted has landed: `v1_with_controls().not_yet_served` is now
**empty**, making the controls-bearing build the first in this project's history to serve every
capability the protocol defines, and making one table-driven test vacuous for that split —
which is why `every_seam_answers_not_yet_served` (`crates/server/src/dispatch.rs`) asserts the
emptiness by name rather than leaving a loop that iterates zero times.*

*Amended 2026-09-04 (server-collapse-plan.md Task 2): there is only one construction outcome
now, so "decided by how it was constructed" — the rest of this subsection's original text,
below — is retired. Every `Server` — `new`, `with_ingredients`, and the now-deleted
`with_controls` folded into both (21 call sites rewritten to `with_ingredients`) — owns a
`ControlInbox` and advertises `Capabilities::v1_with_controls()`. `not_yet_served` is empty by
construction for every build, not only the controls-bearing one that earned that description
above.*

**Why the old rule was wrong.** "Bare = no loop" was already false in the tree before this
change: `crates/gateway/examples/scripted_daemon.rs`'s `--echo` mode and
`crates/tui/tests/end_to_end.rs`'s `ServerUnder::Echo` both ran a bare-constructed `Server`
behind a real `serve` and the full §6.4.3 reader/writer thread split — a live inbound channel,
a live writer thread, a dispatch loop — and still advertised `Steering`/`Approvals`
`not_yet_served`. So the advertisement was under-claiming, not honest: "bare" never actually
meant "no loop," only "no `ControlInbox`," and a `ControlInbox` is cheap enough (one
`mpsc::channel` plus eight small fields, `ControlInbox::new`) that every embedder can afford
one. The one genuine cost — a live `Ask` blocking `APPROVAL_TIMEOUT` with nobody attached to
answer it — is removed by `ChannelApprover`'s fallback (§6.4.5a's amendment above) rather than
by refusing to serve the capability at all.

A caller that still wants to advertise `v1_without_loop` — a deliberately degraded peer, or a
fixture exercising how a client behaves against one — builds normally and then calls the
existing test seam `Server::set_capabilities(Capabilities::v1_without_loop())` afterward;
`scripted_daemon --echo` is the one production example, downgrading explicitly rather than by
construction. `Capabilities::v1_without_loop()` itself is kept as a value (§5.2): no
constructor produces it, but it remains a peer/fixture shape.

**Worked example — the `bash date` scenario, replayed under the split** (the exact failure
that motivated this amendment; client already initialized and subscribed):

```
C → {"jsonrpc":"2.0","id":7,"method":"turn/submit","params":{"session":"01JD…","content":[…"run date"…]}}
S → stream/event  TurnStarted {turn:2}                                  ← mid-turn, immediately
S → stream/event  StepStarted {step:(2,0)}
S → stream/event  UserMessage {…"run date"…}                            ← fix for failure 2: echoes NOW
S → stream/event  StreamDelta {…}  (× n, as the provider streams)       ← fix for failure 1
S → stream/event  AssistantMessage {calls:[{id:"toolu_9",name:"bash",…}]}
S → stream/event  ToolCallDispatched {call:"toolu_9"}                   ← step.rs appends before the gate
S → stream/event  ApprovalRequested {call:"toolu_9",…}                  ← the gate's journal event
S → {"jsonrpc":"2.0","method":"approval/request",
     "params":{"approval":0,"session":"01JD…",
               "request":{"call":"toolu_9","summary":"run `date`","policy":"tool-policy"}}}
      … dispatch blocks in ChannelApprover; reader still reading …      ← fix for failure 3
C → {"jsonrpc":"2.0","id":8,"method":"approval/respond",
     "params":{"approval":0,"decision":"allow_once"}}
S → {"jsonrpc":"2.0","id":8,"result":{"type":"approval_recorded","approval":0}}
S → stream/event  ApprovalDecided {call:"toolu_9",decision:"allow_once"}
S → stream/event  ToolResult {call:"toolu_9",…}                          ← date actually ran
S → stream/event  StepEnded, TurnEnded {reason:"completed"}, Metric {…}
S → {"jsonrpc":"2.0","id":7,"result":{"type":"turn_submitted","session":"01JD…",
     "turn":2,"reason":"completed"}}                                     ← response LAST, §6.2 intact
```

#### 6.4.7 What does not change — and the additive protocol deltas, honestly

Unchanged, verified against the code:

- **Request and Notification wire shapes.** `turn/steer`, `turn/interrupt`,
  `approval/respond` (`request.rs:133-168`) and `approval/request` (`rpc.rs:140-149`) ship
  today, byte for byte.
- **The closed surface** — no new `SurfaceEvent`, no events-crate change at all.
- **`SessionStore` single-writer** — the store never leaves the dispatch thread; no lock, no
  second connection.
- **One client per process** (Q1), and the cli/tui topology: same pipes, same `serve` entry
  points (`Send` bounds added); the TUI's reader thread already tolerates frames arriving at
  any time.
- **The pure-`handle` testing story** — `handle` remains, as the collector wrapper (§6.4.1).

Additive deltas — real protocol changes, not smuggled:

| Delta | Why |
|---|---|
| `Response::Steered { session, item: SteerItemId, channel }`, `Response::Interrupted { session }`, `Response::ApprovalRecorded { approval }` | The three methods had no answer shape (`response.rs:18-107` ends at `TurnSubmitted`) — same precedent as `TurnSubmitted`, which was added when `turn/submit` was first served. Each is deliberately thin: the durable evidence (`SteeringEnqueued`, `TurnEnded`, `ApprovalDecided`) travels on the stream, not in a second copy. |
| `ErrorData::NoActiveTurn { session }` → existing `-32008` | §6.4.4's idle-steer/idle-interrupt ruling. |
| `ErrorData::SteerRejected { session, requested, configured }` → new code `-32009` | §6.4.5b's drain-mode ruling; a tenth category because its client action ("fix the steer and resend") matches none of the nine. |
| `Capabilities::v1_with_controls()` | §6.4.6. |
| `PROTOCOL_VERSION` 0 → 1 | `protocol/src/lib.rs:24`'s own rule: "bumped on ANY change to the protocol vocabulary". (`TurnSubmitted` skipped this; the skip was wrong by the constant's own doc, and this amendment stops repeating it. Both clients compile against the same constant, so the bump costs nothing in-repo.) |

Later, unrelated deltas recorded the same way rather than left to accumulate silently — additive,
`events::SCHEMA_VERSION` and `server::DB_SCHEMA_VERSION` both `+0`, same discipline as this
table's four rows above:

| Delta | Why |
|---|---|
| `SessionSummary.context_window: Option<u32>` (§5.5) | ctx-window-plan.md Tasks 1-3: the configured context window, exposed so the web client's heat gauge can compute a real budget instead of staying `unknown` forever. `PROTOCOL_VERSION` 17 → 18. Never persisted — derived at response time from the session's stored `model` via `AgentIngredients::context_window` (a new trait method, default body reuses `build`, `LiveIngredients` overrides it with a direct profile lookup). |
| Every `Server` collapsed onto `Capabilities::v1_with_controls()` (§6.4.6) | server-collapse-plan.md Tasks 1-2, 2026-09-04: `Server::with_controls` deleted, folded into `new`/`with_ingredients` (21 call sites rewritten); `not_yet_served` empty by construction for every build; `ChannelApprover` gains a `fallback: Box<dyn Approver>` so a genuine `Ask` with no connection to hear it denies immediately instead of blocking `APPROVAL_TIMEOUT`. `protocol::PROTOCOL_VERSION` **+0**, `events::SCHEMA_VERSION` **+0**, `server::DB_SCHEMA_VERSION` **+0** — `Capabilities` the struct and `Capability`'s 12 arms are unchanged; only which split a given build advertises (now always the same one) changed. |
| `SessionSummary.title: Option<String>` (§5.5) | ui-mac-native-plan.md Task 1: the first line of the first human-origin `UserMessage` that has any text, for the restyled sidebar's task-title card — an image-only or blank prompt is skipped, so a later one can name the session. `PROTOCOL_VERSION` 22 → 23. Never persisted — derived at response time from the log via a new `SessionStore::find_human_message` (a lazy walk over the human messages in log order, one row at a time, `INDEXED BY events_kind`; works for a non-resident session) with `server::title::session_title` as its picker (join `ContentBlock::Text`, first non-blank line, capped at `SESSION_TITLE_MAX_CHARS` characters on a char boundary). `events::SCHEMA_VERSION` and `server::DB_SCHEMA_VERSION` both **+0**. |

Interrupt semantics, restated once for clients: an interrupt is honored at the **next step
boundary** — a mid-flight provider stream or tool call completes first (`EXEC_TIMEOUT` bounds
the worst case), the batch's results all land, and the turn closes as
`TurnEnded { reason: Aborted }`. `turn/submit`'s own response then reports
`reason: "aborted"`. Cheaper mid-step abort (killing the provider stream) is deliberately out
of scope: it would require an abort seam inside `step.rs`'s overlap machinery, and the
step-boundary version already makes Esc work.

---

## 7. Seams for `core`

Every method needing the loop exists in protocol v0, is advertised in
`Capabilities::not_yet_served`, and answers code **`-32000`** with
`ErrorData::NotYetServed { capability }` — never `-32601 MethodNotFound`, which would falsely
claim the method does not exist (§5.2). The point is that the REPL can be **built and shipped against the real protocol**
before `core` exists, and lights up without a protocol change.

| Request | Capability | What `core` will add | Status (amended 2026-08-22) |
|---|---|---|---|
| `turn/submit` | `TurnExecution` | run a turn, appending events through the same store | served (core Task 10) |
| `turn/steer`, `turn/interrupt` | `Steering` | enqueue on the two channels, drain at boundaries | served under the §6.4 split |
| `turn/compact` | `Compaction` | choose a legal cut, append the `Shadow` | served in **both** splits (amended 2026-09-02, compaction.md §6.3) — §4.2a is resolved, and this method never needed the control inbox: it is an ordinary request served at a turn boundary |
| `approval/respond` | `Approvals` | the pending-approval registry, empty until then | served under the §6.4 split |

The approval flow's shape is fixed now so it cannot be redesigned under pressure later: the
server pushes an `approval/request` notification, the client answers with an
`approval/respond` request, and the server appends `ApprovalDecided`.
*(Amended 2026-08-22: that shape held unmodified — §6.4.5a implements it verbatim, and the
"pending-approval registry" promised here landed as `ChannelApprover`'s single-entry registry
keyed by `ApprovalId`. On a build without the §6.4 split's control inbox the registry is
absent, `Approvals` is advertised `not_yet_served`, and `approval/respond` is refused by the
capability gate exactly as this section originally specified.)*

*(Amended 2026-08-23: the shape held again. Multi-client added one notification —
`approval/resolved` — and changed no request, no response, and no existing notification.)*

**Amended 2026-09-03 (subagents-plan.md Task 12, Amendment 2 — a seam this section never named,
added here because the defect it repairs is this section's business).** `AgentIngredients` — the
trait `Server::with_ingredients` takes, through which `core` supplies the provider roster, the
policy, the approver and the tool catalog — gains **`catalog()`**, and it is the single site the
tool list is read from. Before it, `finish_create_session` built the `Preamble`'s tool snapshot
and system prompt from `hephaestus_core::catalog()` while `dispatch_submit_turn` built the
`Agent`'s tools from `ingredients.build(…)`; the two agreed **by coincidence**, nothing tested
that they did, and the first configuration-dependent catalog (MCP's proxy pair, subagents' `task`)
makes them able to disagree silently — advertising a tool the agent cannot resolve, which reaches
the model as `unknown tool: task`. **The method is defaulted** (it returns
`hephaestus_core::catalog()`), so no existing implementor changed. The defect predates both
capabilities; mcp-plan.md Task 11 landed the method and subagents-plan.md Task 6 extended it, and
the test that matters is the one the amendment was raised for — *the `Preamble`'s tools are
exactly the `Agent`'s tools* (`crates/server/src/dispatch.rs`), run against the with-MCP catalog
as well as the plain one.

---

## 8. Worked examples

### 8.1 Create → append → subscribe

```
C → {"jsonrpc":"2.0","id":1,"method":"initialize",
     "params":{"protocol_version":0,"client":"hephaestus-repl/0.1.0"}}
S → {"jsonrpc":"2.0","id":1,"result":{"type":"initialized","protocol_version":0,
     "server_version":"0.1.0","schema_version":0,
     "capabilities":{"served":["sessions","append","event_stream","projection"],
                     "not_yet_served":["turn_execution","steering","approvals","compaction"]}}}
```

*(`export` removed 2026-08-23 from this `served` list — gateway-crate.md §12(d) pins the same
`initialize` payload, on the current protocol version, without it; showing `export` here for
an OLDER version would otherwise read as "this build still serves it somewhere." §10 Q7.)*

```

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
4. **`write_jsonl` returns `io::Result`** — `ExportJsonl` mapped it to `StorageFailure` with
   the `io::ErrorKind` in `detail`.
   *(Moot 2026-08-23: `ExportJsonl` — the dispatch arm this item describes — is deleted along
   with the rest of `log/export` (gateway-crate.md §9, §10 Q7). `write_jsonl` itself survives
   as `SessionStore::export_jsonl`'s in-process implementation; only the wire request that
   reached it is gone, so nothing maps its `io::Result` to an RPC error any more.)*

---

## 10. Open questions

**Q1 — One client per process, or many? → RULED: one. → SUPERSEDED 2026-08-23: many.**
The original ruling stands as written for the world it was written in, and it named its own
revisit trigger — "when the TUI and the REPL want to watch one live session at once". gui.md
§3.5 makes that trigger arrive by turning the TUI into a client of a discover-or-start daemon,
because `SessionStore` is a single non-`Sync` writer and two processes cannot open one
`hephaestus.db`. The amendment is
[protocol-amendments-gui.md](protocol-amendments-gui.md) §1: a connection dimension on
`Subscriptions` (`BTreeMap<(SessionId, ConnectionId), Seq>`), connection lifecycle as an
inbound frame rather than a shared registry, approval broadcast with first-answer-wins and an
`approval/resolved` notification, and pending-approval-on-attach. What Q1 declined to buy is
*still* not bought: no bus, no `Arc<Mutex<_>>`, no async runtime, one dispatch thread. The
headless-research-run answer is unchanged — a second process against a second database copy,
which event sourcing makes safe.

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

**Q7 — `ExportJsonl` writes a server-side path. → RESOLVED: removed (2026-08-23).**
Simple and right for a single-operator local tool, but it is a protocol request that writes an
arbitrary file. Acceptable under design.md 1.3 (author only, no compatibility promises) and
called out so it is a decision rather than an oversight. If the server ever listens on
anything but a unix socket, this must become a streamed response instead.

Resolved exactly that way, and then some: [gateway-crate.md](gateway-crate.md) §9 is the
"anything but a unix socket" this note predicted — a WebSocket listener — and its ruling goes
past "become a streamed response" to **removing the method outright**. `log/export`,
`Response::Exported`, and `Capability::Export` all leave the protocol (`PROTOCOL_VERSION`
2 → 3), because the streamed response this note asked for already existed under a different
name: `log/events`. A client now exports by paging it from `Seq(0)` and writing the file
itself, byte-identical to what `write_jsonl` always wrote. `SessionStore::export_jsonl` and
`events::write_jsonl` survive as in-process library functions — what changes is only that no
wire request can reach them any more. See gateway-crate.md §9 for the ruling in full and §9.3
for the exact change list.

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
