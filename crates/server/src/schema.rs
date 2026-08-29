//! The SQL shape (docs/design/server-crate.md §2.1): pragmas, DDL, and the per-database
//! version gate.

use rusqlite::Connection;

use crate::store::StoreError;

/// The SQL shape. Distinct from `events::SCHEMA_VERSION`, which versions the event
/// vocabulary: adding an index bumps this, adding a journal variant bumps that. Pre-1.0 there
/// are no migrations — a mismatch is refused (docs/design.md 4.5).
///
/// Bumped 0 -> 1: added `sessions.last_turn`/`last_step_turn`/`last_step_step` (docs/plans/
/// cli-crate-plan.md Task 1a).
///
/// Bumped 1 -> 2: added the `blobs` table and `sessions.hidden_at` (protocol-amendments-gui-plan.md
/// Task 12, spec §2.3/§3.3). The first delta to bump both `DB_SCHEMA_VERSION` and
/// `events::SCHEMA_VERSION` in the same change — a new table plus a new `JournalEvent` variant
/// (`SessionHidden`) — which server-crate.md §2.2's two-gate design predicted rather than
/// conflated: one constant versions the SQL shape, the other the event vocabulary, and this
/// change happens to touch both.
pub const DB_SCHEMA_VERSION: u32 = 2;

/// Exactly the DDL in docs/design/server-crate.md §2.1 (plus the Task 1a `last_turn`/
/// `last_step_*` columns). Applied inside one transaction.
///
/// `sessions.next_seq` is a cache — `MAX(seq) + 1` from `events` is the truth, and load
/// asserts they agree. `events` is `PRIMARY KEY (session, seq)`, not a global `seq` primary
/// key: `Seq` is per-session, so a global key would collide on every session's `Seq(0)`.
///
/// `last_turn`/`last_step_turn`/`last_step_step` are the SAME kind of cache, following the
/// `next_seq` precedent exactly: `MAX(events.turn)` cannot serve this because
/// `TurnStarted`/`StepStarted` are journal events, so `events.turn`/`events.step` are `NULL`
/// for the very rows that open a turn/step — a `MAX` over those columns misses a turn opened
/// but not yet spoken into and hands the next client an ordinal already in use. `last_step_turn`
/// and `last_step_step` are `NULL` together (a lineage-style pair; a half-written pair is
/// `StoreError::Inconsistent`, not a fabricated default).
///
/// `sessions.hidden_at` (Task 12) is a denormalised cache for exactly the reason `last_turn`
/// is: `session/list` is SQL-only and serves non-resident sessions, so it cannot read the log
/// to find out whether `SessionHidden` was appended — `json_extract` over `events.body` would
/// put event-vocabulary knowledge into SQL, the second-definition hazard that keeps the
/// projection out of SQL (server-crate.md §3). NULL means visible; `load` asserts the column
/// and the log agree, the same tripwire style as `next_seq`.
///
/// The `blobs` table (Task 12, spec §2.3) has four things worth stating up front:
/// - **No `session` column and no foreign key.** A blob is content-addressed, so one
///   screenshot pasted into three sessions is one row — a `session` column would defeat
///   deduplication and would be a lie the moment a session is forked (design.md 4.4).
/// - **`STRICT` but *with* a rowid** — no `WITHOUT ROWID`, unlike `events`. `blobs` rows run up
///   to `MAX_BLOB_BYTES`, and `WITHOUT ROWID` would put megabyte payloads in the index B-tree.
///   The two tables differ for a reason, and the reason is payload size.
/// - **Append-only, like events.** No `blob/delete`, no GC (Global Constraint 3, Open Question
///   Q8). Reclaiming space remains the user's, with `rm` on the file.
/// - **`size` is denormalised** for the same reason `sessions.next_seq` is: it is read by
///   `list`-shaped queries that must not load the payload. `length(bytes)` is the truth and the
///   ingest path asserts they agree.
pub const DDL: &str = "
CREATE TABLE meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
) STRICT;

CREATE TABLE sessions (
  id                  TEXT PRIMARY KEY,
  cwd                 TEXT    NOT NULL,
  model               TEXT    NOT NULL,
  schema_version      INTEGER NOT NULL,
  created_at          INTEGER NOT NULL,
  updated_at          INTEGER NOT NULL,
  next_seq            INTEGER NOT NULL,
  parent_session      TEXT,
  parent_seq          INTEGER,
  forked_from_session TEXT,
  forked_from_seq     INTEGER,
  closed_at           INTEGER,
  last_turn           INTEGER,
  last_step_turn      INTEGER,
  last_step_step      INTEGER,
  hidden_at           INTEGER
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
";

/// Applies pragmas, creates the schema if absent, and checks `DB_SCHEMA_VERSION`.
///
/// Pragmas run before the DDL transaction, never inside it: `journal_mode = WAL` implicitly
/// commits any open transaction, so issuing it mid-transaction would be rejected. `WAL` +
/// `synchronous = NORMAL` is durable across a process crash, which is the failure this design
/// actually recovers from (§4) — readers never block the writer, and `foreign_keys = ON`
/// keeps `events.session` honest against `sessions.id`.
pub fn initialize(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;",
    )?;

    let schema_exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta')",
        [],
        |row| row.get(0),
    )?;

    if !schema_exists {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(DDL)?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('db_schema_version', ?1)",
            rusqlite::params![DB_SCHEMA_VERSION.to_string()],
        )?;
        tx.commit()?;
    }

    let found: String = conn.query_row(
        "SELECT value FROM meta WHERE key = 'db_schema_version'",
        [],
        |row| row.get(0),
    )?;
    // Written exclusively by this function as `DB_SCHEMA_VERSION.to_string()`, so a value
    // that fails to parse is exactly as much a version mismatch as one that parses to a
    // different number — there is no other legitimate way for `meta.value` to be malformed.
    let found: u32 = found.parse().unwrap_or(u32::MAX);
    if found != DB_SCHEMA_VERSION {
        return Err(StoreError::DbSchemaVersion {
            found,
            expected: DB_SCHEMA_VERSION,
        });
    }

    Ok(())
}
