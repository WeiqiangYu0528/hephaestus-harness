//! The SQL shape (docs/design/server-crate.md §2.1): pragmas, DDL, and the per-database
//! version gate.

use rusqlite::Connection;

use crate::store::StoreError;

/// The SQL shape. Distinct from `events::SCHEMA_VERSION`, which versions the event
/// vocabulary: adding an index bumps this, adding a journal variant bumps that. Pre-1.0 there
/// are no migrations — a mismatch is refused (docs/design.md 4.5).
pub const DB_SCHEMA_VERSION: u32 = 0;

/// Exactly the DDL in docs/design/server-crate.md §2.1. Applied inside one transaction.
///
/// `sessions.next_seq` is a cache — `MAX(seq) + 1` from `events` is the truth, and load
/// asserts they agree. `events` is `PRIMARY KEY (session, seq)`, not a global `seq` primary
/// key: `Seq` is per-session, so a global key would collide on every session's `Seq(0)`.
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
