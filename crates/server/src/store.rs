//! `SessionStore`: the single writer that owns the `rusqlite::Connection` and turns
//! `events`/`protocol` types into rows (docs/design/server-crate.md §2.3).
//!
//! **The single-WRITER invariant is unchanged by [`BlobReader`], below — the one deliberate
//! exception (coordinator ruling, batch G2b, 2026-08-30).** `BlobReader` opens a SEPARATE
//! connection to the same database file with `SQLITE_OPEN_READ_ONLY`: it holds no in-memory
//! session state, mints no `Seq`, and cannot write — a statement that tries is refused by
//! SQLite itself, not merely by convention (see that type's own tests). It is safe precisely
//! because of two facts already true of this database: it runs `journal_mode = WAL`
//! (`schema::initialize`), which is SQLite's own mechanism for admitting any number of
//! concurrent readers alongside the one writer; and `blobs` rows are immutable by
//! construction — content-addressed, so the row's name IS the bytes (`schema.rs`'s DDL) — so a
//! second connection can never observe a half-written row or race a mutation the way it could
//! against `sessions`/`events`. `BlobReader` is `gateway`'s one path to blob bytes from an HTTP
//! handshake thread that must never touch `SessionStore` itself; everything else about a
//! session — residency, poisoning, the append path — stays exactly as single-writer as before.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use rusqlite::{Connection, OpenFlags, params, params_from_iter, types::Value};

use hephaestus_events::{
    AppendError, BlobBytes, BlobHash, BlobSource, ChildOutcome, ContentBlock, Event, EventBody,
    EventLog, EventRow, JournalEvent, LogViolation, ModelContext, ParentLink, Seq,
    SessionEndReason, SessionId, StepId, SurfaceEvent, SurfaceRange, SystemPrompt, Timestamp,
    TurnEndReason, TurnId,
};
use hephaestus_protocol::{EventDraft, HiddenFilter, RepairAction, SessionSummary};

use crate::recovery::{dangling_last_turn, repair, unpaired_children};
use crate::schema;

/// Injected so tests are deterministic; `events` never reads a clock and neither does any
/// pure path here (Global Constraint 15 — `server` may read the clock only at this seam).
pub trait Clock: Send + 'static {
    /// Milliseconds since the Unix epoch, as this clock sees it.
    fn now_ms(&self) -> u64;
}

/// The real clock. The only place this crate calls [`SystemTime::now`].
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is set before the Unix epoch")
            .as_millis() as u64
    }
}

/// Test double. Returns a fixed value, advanced explicitly. Interior mutability
/// (`Cell`) so `advance` can take `&self`, matching `Clock::now_ms`'s `&self`.
pub struct FixedClock {
    now_ms: Cell<u64>,
}

impl FixedClock {
    /// Starts the clock at `start_ms`.
    pub fn new(start_ms: u64) -> Self {
        Self {
            now_ms: Cell::new(start_ms),
        }
    }

    /// Moves the clock forward by `ms`.
    pub fn advance(&self, ms: u64) {
        self.now_ms.set(self.now_ms.get() + ms);
    }
}

impl Clock for FixedClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.get()
    }
}

/// Everything about one session this process is holding open: the in-memory log every
/// mutation runs through (Global Constraint 2 — no bypassing `EventLog::append`).
struct LoadedSession {
    log: EventLog,
    /// Set once `close_session` has successfully appended `SessionEnded` for this session.
    /// Consulted so a second `close_session` call is rejected instead of silently appending
    /// a duplicate `session_ended` event into the append-only log (nothing rewrites history).
    /// Initialized from `sessions.closed_at IS NOT NULL` on `load`, so a session closed in a
    /// prior process cannot be double-closed after resume — this in-memory flag alone would
    /// otherwise forget a closure that happened before the current process started.
    closed: bool,
    /// Set once `hide_session` has successfully appended `SessionHidden` for this session.
    /// Mirrors `closed` exactly: consulted so a second `hide_session` call is rejected instead
    /// of silently appending a duplicate `session_hidden` event. Initialized from
    /// `sessions.hidden_at IS NOT NULL` on `load`.
    hidden: bool,
    /// Set when a SQL commit fails after `log` already advanced past what is on disk (spec
    /// §2.3 point 3 / Q3). `log` is then ahead-of-disk and there is no un-append API, so every
    /// further operation against this session is refused until `load` reloads from disk —
    /// which is authoritative and always converges — and installs a fresh, unpoisoned
    /// `LoadedSession`.
    ///
    /// Carries the `Display` text of the `StoreError` that triggered the poisoning — NOT the
    /// error itself: `StoreError` cannot be `Clone` (it wraps `rusqlite::Error` /
    /// `serde_json::Error` / `std::io::Error`, none of which are), so there is no way to keep
    /// the original around AND hand a fully independent one back to every subsequent refused
    /// call. The `Display` text is the only thing anything downstream actually reads — an
    /// operator's log line, or `RpcError.message` — so it alone survives here; the one place
    /// the true typed error is preserved (for `Error::source()`) is the single `Err` return at
    /// the moment of poisoning itself, built directly from the real `StoreError` before it is
    /// ever summarized into this field. See `SessionStore::already_poisoned`.
    poison: Option<String>,
    /// Highest turn opened, mirrored into `sessions.last_turn` on every commit (Task 1a).
    /// Initialized from `create_session` (`None` — only `SessionStarted` exists) or from the
    /// maxima observed while `load` walks the log through `append_event`; advanced by `append`
    /// from the `TurnStarted` drafts in a batch. `close_session`/`resume` never change it —
    /// neither appends a `TurnStarted`.
    last_turn: Option<TurnId>,
    /// Highest step opened, mirrored into `sessions.last_step_turn`/`last_step_step`. Same
    /// lifecycle as `last_turn`, driven by `StepStarted` instead.
    last_step: Option<StepId>,
    /// The skills catalog frozen at `session/create` (skills-plan.md Task 10, Ruling S9 —
    /// docs/design/skills.md §4.5): `render_catalog`'s output over the index scanned at that
    /// moment, or `None` when the index was empty (or no skill source is configured at all).
    /// Never re-scanned or re-rendered for the life of this session — the freeze IS the point.
    ///
    /// Process-local, like `closed`/`hidden`/`last_turn` above, but — unlike those three — NOT
    /// reconstructed from the log on [`SessionStore::load`]: the log's own
    /// `JournalEvent::SkillIndexed` carries a digest of this text, never the text itself
    /// (skills.md §8.2), so a session resumed in a fresh process cannot recover the exact
    /// frozen bytes without re-scanning, and re-scanning would violate the freeze. `load`
    /// leaves this `None` — a known, recorded gap: a session whose first turn has not yet run
    /// when the process restarts loses its catalog for good rather than risk re-freezing
    /// against a since-changed index. Flagged for the coordinator rather than silently
    /// papered over.
    skills_catalog: Option<String>,
    /// Whether `skills_catalog` (above) has already been prepended to a turn's prelude
    /// (skills-plan.md Task 10, Ruling S9: appended exactly once, on the session's first turn,
    /// never again). `load` conservatively sets this `true` whenever the session has already
    /// run at least one turn (`last_turn.is_some()` at load time) — see that call site's own
    /// comment — so a resumed session can never re-inject a catalog into a LATER turn even
    /// though the exact original text may be lost; the failure mode load leaves open is only
    /// ever "never (re)shows the catalog", never "shows it twice", which is the safer of the
    /// two wrong answers.
    skills_catalog_appended: bool,
}

/// Owns the connection. NOT `Clone`, NOT `Sync`; every mutation takes `&mut self`. Single
/// writer is therefore enforced by ownership — there is no lock to forget to take because
/// there is nothing to share (docs/design/server-crate.md §2.3).
pub struct SessionStore {
    conn: Connection,
    clock: Box<dyn Clock>,
    open: BTreeMap<SessionId, LoadedSession>,
    /// Monotonic per-process counter, paired with the clock to mint session ids. See
    /// [`SessionStore::next_session_id`].
    next_counter: u64,
}

/// What went wrong opening the database, loading a session, or applying a mutation.
#[derive(Debug)]
pub enum StoreError {
    /// A SQLite operation failed.
    Sqlite(rusqlite::Error),
    /// Encoding or decoding an event body as JSON failed.
    Json(serde_json::Error),
    /// `DB_SCHEMA_VERSION` mismatch on open.
    DbSchemaVersion {
        /// The version recorded in the database.
        found: u32,
        /// The version this build expects.
        expected: u32,
    },
    /// `events::SCHEMA_VERSION` mismatch on session load.
    EventSchemaVersion {
        /// The session whose recorded schema version disagreed.
        session: SessionId,
        /// The version recorded for that session.
        found: u32,
        /// The version this build expects.
        expected: u32,
    },
    /// No session exists with the given id.
    UnknownSession(SessionId),
    /// A session with the given id already exists.
    SessionExists(SessionId),
    /// The session is closed and cannot accept further mutation.
    SessionClosed(SessionId),
    /// `hide_session` on a session already hidden (Ruling C2). Mirrors `SessionClosed` exactly:
    /// the request asked for a state transition that cannot happen, and idempotent success
    /// would claim an effect that did not occur.
    SessionHidden(SessionId),
    /// In-memory log is ahead of disk after a failed commit; reload required (spec §2.3).
    /// CARRIES THE CAUSE: without it the failure loop is invisible and unbreakable — the
    /// client resumes (which succeeds, since disk *reads* are fine), appends, poisons again,
    /// and nothing anywhere records that the disk is full. `Error::source()` returns it.
    Poisoned {
        /// The session whose in-memory log ran ahead of disk.
        session: SessionId,
        /// The failure that triggered the poisoning.
        cause: Box<StoreError>,
    },
    /// Session exists on disk but is not resident in memory. NOT `UnknownSession` — see
    /// spec §5.3's residency table.
    NotLoaded(SessionId),
    /// A denormalized cache column disagreed with the value it caches, or a half-written pair
    /// was found — a partially applied write. Covers `sessions.next_seq` vs `MAX(seq)+1`
    /// drift, `last_turn`/`last_step_*` drift against the maxima observed while `load` walks
    /// the log, and a half-written lineage (`parent_session`/`parent_seq`,
    /// `forked_from_session`/`forked_from_seq`) or `last_step_turn`/`last_step_step` pair —
    /// never a fabricated default for the missing half.
    Inconsistent {
        /// The session whose row disagreed.
        session: SessionId,
        /// What disagreed, human-readable (e.g. "next_seq 99 disagrees with MAX(seq)+1 =
        /// Some(1)", or "parent_session is set but parent_seq is NULL").
        detail: String,
    },
    /// An event was rejected by one of `EventLog`'s append invariants.
    Append(AppendError),
    /// Residual `validate()` violations after recovery (Task 5).
    Recovery(Vec<LogViolation>),
    /// I/O failed while exporting a session (`export_jsonl`). Kept distinct from `Sqlite` —
    /// this is a filesystem failure, not a database one — and the `io::ErrorKind` is
    /// preserved so a caller can put it in `detail` instead of just a string.
    Io(std::io::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Sqlite(e) => write!(f, "sqlite error: {e}"),
            StoreError::Json(e) => write!(f, "json error: {e}"),
            StoreError::DbSchemaVersion { found, expected } => write!(
                f,
                "db schema version mismatch: found {found}, expected {expected}"
            ),
            StoreError::EventSchemaVersion {
                session,
                found,
                expected,
            } => write!(
                f,
                "{session:?}: event schema version mismatch: found {found}, expected {expected}"
            ),
            StoreError::UnknownSession(session) => write!(f, "unknown session {session:?}"),
            StoreError::SessionExists(session) => write!(f, "session {session:?} already exists"),
            StoreError::SessionClosed(session) => write!(f, "session {session:?} is closed"),
            StoreError::SessionHidden(session) => {
                write!(f, "session {session:?} is already hidden")
            }
            StoreError::Poisoned { session, cause } => {
                write!(
                    f,
                    "session {session:?} is poisoned; a resume is required: {cause}"
                )
            }
            StoreError::NotLoaded(session) => write!(
                f,
                "session {session:?} exists but is not loaded in this process; call \
                 `session/resume` or otherwise load it first"
            ),
            StoreError::Inconsistent { session, detail } => {
                write!(f, "{session:?}: {detail}")
            }
            StoreError::Append(e) => write!(f, "append rejected: {e}"),
            StoreError::Recovery(violations) => {
                write!(
                    f,
                    "recovery left {} violation(s) unresolved",
                    violations.len()
                )
            }
            StoreError::Io(e) => write!(f, "i/o error: {e}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Sqlite(e) => Some(e),
            StoreError::Json(e) => Some(e),
            StoreError::Append(e) => Some(e),
            StoreError::Io(e) => Some(e),
            StoreError::Poisoned { cause, .. } => Some(cause.as_ref()),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sqlite(e)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        StoreError::Json(e)
    }
}

/// Column list shared by `list_sessions` and `session_summary`, kept in one place so the
/// two queries and `read_summary_row` cannot drift apart.
const SESSION_COLUMNS: &str = "id, cwd, model, created_at, updated_at, next_seq, closed_at, \
                                parent_session, parent_seq, forked_from_session, forked_from_seq, \
                                last_turn, last_step_turn, last_step_step, hidden_at";

/// Raw columns read straight off one `sessions` row, before the lineage/`last_step` pairing
/// invariant is checked. Kept separate from `SessionSummary` because that check can fail with a
/// `StoreError`, and rusqlite's row-mapping closures (`query_row`/`query_map`) must return
/// `rusqlite::Result`, not an arbitrary error type.
struct RawSummaryRow {
    id: String,
    cwd: String,
    model: String,
    created_at: i64,
    updated_at: i64,
    next_seq: i64,
    closed_at: Option<i64>,
    parent_session: Option<String>,
    parent_seq: Option<i64>,
    forked_from_session: Option<String>,
    forked_from_seq: Option<i64>,
    last_turn: Option<i64>,
    last_step_turn: Option<i64>,
    last_step_step: Option<i64>,
    hidden_at: Option<i64>,
}

fn read_summary_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawSummaryRow> {
    Ok(RawSummaryRow {
        id: row.get(0)?,
        cwd: row.get(1)?,
        model: row.get(2)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
        next_seq: row.get(5)?,
        closed_at: row.get(6)?,
        parent_session: row.get(7)?,
        parent_seq: row.get(8)?,
        forked_from_session: row.get(9)?,
        forked_from_seq: row.get(10)?,
        last_turn: row.get(11)?,
        last_step_turn: row.get(12)?,
        last_step_step: row.get(13)?,
        hidden_at: row.get(14)?,
    })
}

/// Fix 2: casts a stored `i64` column to `u32`, converting an out-of-range value into
/// `StoreError::Inconsistent` naming the offending column instead of the fail-open `as u32`
/// truncation this replaces (e.g. a stored `4294967296` wrapping to `0`). Same treatment
/// `load` already gives `schema_version` (this file, `load`, "Fix 4") — `last_turn`,
/// `last_step_turn`, and `last_step_step` are the three sites that were still truncating: a
/// truncated `last_turn` would make `load`'s drift tripwire silently AGREE on corrupt data
/// (both sides read the same wrapped `0`), and a truncated ordinal read through
/// `session_summary`/`list_sessions` reaches the wire — the colliding-ordinal failure this
/// denormalized-column mechanism exists to prevent.
fn checked_u32(session: &SessionId, column: &str, value: i64) -> Result<u32, StoreError> {
    u32::try_from(value).map_err(|_| StoreError::Inconsistent {
        session: session.clone(),
        detail: format!("{column} does not fit in u32: {value}"),
    })
}

/// Requires a lineage-style pair to be NULL together or present together. The ledger note this
/// task fixes: `parent_session`/`parent_seq` (or `forked_from_session`/`forked_from_seq`) is a
/// pair, and fabricating `Seq(0)` when only the session half is present silently papers over a
/// half-written row — this returns `StoreError::Inconsistent` instead.
fn paired_lineage(
    session: &SessionId,
    field: &str,
    session_half: Option<String>,
    seq_half: Option<i64>,
) -> Result<Option<ParentLink>, StoreError> {
    match (session_half, seq_half) {
        (None, None) => Ok(None),
        (Some(linked_session), Some(seq)) => Ok(Some(ParentLink {
            session: SessionId::new(linked_session),
            at: Seq(seq as u64),
        })),
        (session_half, seq_half) => Err(StoreError::Inconsistent {
            session: session.clone(),
            detail: format!(
                "{field} is a half-written pair: session={session_half:?}, seq={seq_half:?}"
            ),
        }),
    }
}

/// Same rule as `paired_lineage`, applied to the `last_step_turn`/`last_step_step` pair (Task
/// 1a): `NULL` together (no step opened yet) or present together, never half-written.
fn paired_last_step(
    session: &SessionId,
    last_step_turn: Option<i64>,
    last_step_step: Option<i64>,
) -> Result<Option<StepId>, StoreError> {
    match (last_step_turn, last_step_step) {
        (None, None) => Ok(None),
        (Some(turn), Some(step)) => {
            let turn = checked_u32(session, "last_step_turn", turn)?;
            let step = checked_u32(session, "last_step_step", step)?;
            Ok(Some(StepId::new(turn, step)))
        }
        (turn, step) => Err(StoreError::Inconsistent {
            session: session.clone(),
            detail: format!(
                "last_step_turn/last_step_step is a half-written pair: turn={turn:?}, step={step:?}"
            ),
        }),
    }
}

/// Validates the lineage/`last_step` pairing invariants on a raw row and builds the
/// `SessionSummary` those checks guard.
fn finish_summary(raw: RawSummaryRow) -> Result<SessionSummary, StoreError> {
    let session = SessionId::new(raw.id);
    let parent = paired_lineage(
        &session,
        "parent_session/parent_seq",
        raw.parent_session,
        raw.parent_seq,
    )?;
    let forked_from = paired_lineage(
        &session,
        "forked_from_session/forked_from_seq",
        raw.forked_from_session,
        raw.forked_from_seq,
    )?;
    let last_step = paired_last_step(&session, raw.last_step_turn, raw.last_step_step)?;
    let last_turn = raw
        .last_turn
        .map(|t| checked_u32(&session, "last_turn", t))
        .transpose()?
        .map(TurnId);

    Ok(SessionSummary {
        id: session,
        cwd: raw.cwd,
        model: raw.model,
        created_at: Timestamp(raw.created_at as u64),
        updated_at: Timestamp(raw.updated_at as u64),
        next_seq: Seq(raw.next_seq as u64),
        closed: raw.closed_at.is_some(),
        parent,
        forked_from,
        last_turn,
        last_step,
        hidden: raw.hidden_at.is_some(),
        // ctx-window-plan.md Task 2: never read from SQL — `context_window` is derived at
        // response-build time, in `dispatch.rs`, from the session's `model` plus the server's
        // already-loaded `AgentConfig` (`AgentIngredients::context_window`), never persisted.
        // `SessionStore` stays config-blind by design (this file's own module doc); this
        // struct-literal field is a compiler-forced placeholder `dispatch.rs` overwrites
        // before any of the three summary-carrying responses is emitted, not a second source
        // of truth.
        context_window: None,
        // ui-mac-native-plan.md T1: `title` is never read from SQL either — the identical
        // placeholder shape `context_window` is immediately above. Overwritten by
        // `dispatch.rs`'s own `title_for` helper for ALL THREE summary-carrying responses
        // (`SessionCreated`, `SessionResumed`, `Sessions`) — unlike `mode` immediately below,
        // which a `session/list` row leaves `None` by design, `title` is log-derived through
        // `SessionStore::find_human_message`, which works for a non-resident session too (that
        // method's own doc), so every `session/list` row gets a real title fill, not a
        // placeholder left in place.
        title: None,
        // permission-modes-plan.md Task 4: `mode` is never read from SQL either (§5.2's
        // ruling: no `sessions` column). This struct-literal field is a compiler-forced
        // placeholder — the identical shape `context_window` is immediately above —
        // overwritten by `dispatch.rs`'s own `permission_mode_in_force` fold for the two
        // response paths Ruling P7 requires it (`SessionCreated`, `SessionResumed`); a
        // `session/list` row leaves it `None` by design (§5.2: "not built from a loaded log"
        // describes every `list_sessions` row, resident or not — that query never touches
        // `self.open`'s in-memory log at all).
        mode: None,
    })
}

/// Inserts one event row. Takes `&Connection` so it works uniformly against a bare
/// connection or (via `Transaction`'s `Deref`) an open transaction.
fn insert_event_row(conn: &Connection, row: &EventRow<'_>) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO events (session, seq, at, kind, surface, turn, step, lane, slot, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            row.session,
            row.seq as i64,
            row.at as i64,
            row.kind,
            row.surface,
            row.turn.map(i64::from),
            row.step.map(i64::from),
            row.lane.map(i64::from),
            row.slot.map(i64::from),
            row.body,
        ],
    )?;
    Ok(())
}

/// The `sessions` row fields `commit_batch` writes alongside inserting new event rows —
/// bundled into one struct so `commit_batch` takes a sane number of arguments (Task 1a added
/// `last_turn`/`last_step` to what used to be just `next_seq`/`updated_at`/`closed_at`).
struct SessionUpdate<'a> {
    session: &'a SessionId,
    now_ms: u64,
    next_seq: Seq,
    last_turn: Option<TurnId>,
    last_step: Option<StepId>,
    closed_at: Option<u64>,
    /// `Some` only from `hide_session`, which is the only caller that ever sets this column.
    /// `None` here means "leave `hidden_at` as it is" (via SQL `COALESCE`), the same
    /// leave-it-alone meaning `closed_at: None` already carries for that column.
    hidden_at: Option<u64>,
}

/// Persists the events at `seqs` — already appended to `log` — inside one transaction:
/// `INSERT` each row, then `UPDATE sessions.next_seq`/`updated_at`/`last_turn`/`last_step_*`
/// (and `closed_at`, when given). A free function, not a `SessionStore` method: it borrows only
/// `conn`, so a caller already holding a `&mut LoadedSession` borrowed out of `self.open` (a
/// disjoint field) can call it without the borrow checker treating that as a second borrow of
/// all of `self` (the problem an `&mut self` method here would create).
///
/// Returning `Err` here is exactly the moment `self` is *ahead of disk*: the caller must have
/// already applied the mutation to `log` before calling this, so a failure here is the
/// poisoning trigger (spec §2.3 point 3 / Q3), not a "nothing happened" rejection.
fn commit_batch(
    conn: &mut Connection,
    log: &EventLog,
    seqs: &[Seq],
    update: &SessionUpdate<'_>,
) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    for &seq in seqs {
        let event = log.get(seq).expect("seq was just appended to this log");
        let row = event.to_row()?;
        insert_event_row(&tx, &row)?;
    }
    let SessionUpdate {
        session,
        now_ms,
        next_seq,
        last_turn,
        last_step,
        closed_at,
        hidden_at,
    } = *update;
    let last_turn = last_turn.map(|t| t.0 as i64);
    let last_step_turn = last_step.map(|s| s.turn.0 as i64);
    let last_step_step = last_step.map(|s| s.step as i64);
    let hidden_at = hidden_at.map(|h| h as i64);
    match closed_at {
        Some(closed_at) => tx.execute(
            "UPDATE sessions SET next_seq = ?1, updated_at = ?2, closed_at = ?3, \
             last_turn = ?4, last_step_turn = ?5, last_step_step = ?6, \
             hidden_at = COALESCE(?7, hidden_at) WHERE id = ?8",
            params![
                next_seq.0 as i64,
                now_ms as i64,
                closed_at as i64,
                last_turn,
                last_step_turn,
                last_step_step,
                hidden_at,
                session.as_str(),
            ],
        )?,
        None => tx.execute(
            "UPDATE sessions SET next_seq = ?1, updated_at = ?2, last_turn = ?3, \
             last_step_turn = ?4, last_step_step = ?5, hidden_at = COALESCE(?6, hidden_at) \
             WHERE id = ?7",
            params![
                next_seq.0 as i64,
                now_ms as i64,
                last_turn,
                last_step_turn,
                last_step_step,
                hidden_at,
                session.as_str(),
            ],
        )?,
    };
    tx.commit()?;
    Ok(())
}

/// Builds the `StoreError::Poisoned` returned for a session already marked poisoned by an
/// earlier failed commit (spec §2.3 point 3 / Q3) — as opposed to the moment of poisoning
/// itself, where the real `StoreError` is captured directly (see the three `commit_batch`
/// call sites in `SessionStore::close_session`/`append`/`resume`). `detail` is that original
/// failure's `Display` text, stashed in `LoadedSession::poison`; it is re-wrapped here as an
/// `io::Error` purely as a vessel — `StoreError::Io` is the nearest existing variant with a
/// message-carrying `source()` — never matched on for its `Io`-ness. Nothing downstream reads
/// the cause's discriminant: `map_store_error` only inspects the OUTER `Poisoned` variant, and
/// the cause exists solely so `Display`/`Error::source()` can surface the original text.
fn already_poisoned(session: &SessionId, detail: &str) -> StoreError {
    StoreError::Poisoned {
        session: session.clone(),
        cause: Box::new(StoreError::Io(std::io::Error::other(detail.to_string()))),
    }
}

/// One row read back out of `blobs` by [`SessionStore::get_blob`]. Every field is exactly what
/// was stored by `put_blob` — this layer never re-derives `mime`/`width`/`height`, it only
/// persists and returns what the caller measured (Ruling B4 is enforced in `blob.rs`, not
/// here).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBlob {
    /// The media type recorded at ingest.
    pub mime: String,
    /// Pixel width recorded at ingest.
    pub width: u32,
    /// Pixel height recorded at ingest.
    pub height: u32,
    /// `length(bytes)`, denormalised the same way `sessions.next_seq` is.
    pub size: u64,
    /// The raw bytes.
    pub bytes: Vec<u8>,
}

/// A narrow, read-only accessor for the `blobs` table — the ONE deliberate exception to
/// `SessionStore`'s single-writer property (this module's own doc, coordinator ruling batch
/// G2b, 2026-08-30). Opens its OWN connection to the same database file, `SQLITE_OPEN_READ_ONLY`:
/// no sessions, no events, no writes — [`BlobReader::get_blob`] is the entire surface, on
/// purpose, the narrowest this seam could be.
///
/// `gateway` is this type's one caller: its per-connection HTTP handshake threads
/// (`crates/gateway/src/lib.rs`'s `handshake`) have no path to the `SessionStore` that
/// `Listener::run`'s own thread holds as a bare `&mut Server` for the WebSocket path alone
/// (Global Constraint 1 — `server` never leaves that one thread), and `BlobReader` answers
/// `GET /blob/{hash}` without ever touching it.
pub struct BlobReader {
    conn: Connection,
}

impl BlobReader {
    /// Opens a READ-ONLY connection to the database at `path` — the SAME file a `SessionStore`
    /// writes. `SQLITE_OPEN_READ_ONLY` carries no `CREATE` flag: a database that does not exist
    /// yet is refused, not silently brought into existence — a `BlobReader` only ever reads a
    /// database some `SessionStore::open` already created. A connection that cannot be opened
    /// this way (missing file, permissions, a directory instead of a file) is an honest
    /// `StoreError`, never a panic and never a lazily-retried `Option`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(Self { conn })
    }

    /// The bytes and stored `mime` for `hash`, or `None` if no row names it. Serves `mime`
    /// exactly as `put_blob` stored it — never sniffed, never re-derived — the same as-stored
    /// discipline `SessionStore::get_blob`'s own `StoredBlob::mime` doc states; this method is
    /// deliberately narrower than that one, returning a plain tuple rather than the full
    /// `StoredBlob` (`width`/`height`/`size` are not this route's business — `gateway` serves
    /// bytes and a `Content-Type`, nothing else).
    pub fn get_blob(&self, hash: &BlobHash) -> Result<Option<(Vec<u8>, String)>, StoreError> {
        let result = self.conn.query_row(
            "SELECT bytes, mime FROM blobs WHERE hash = ?1",
            params![hash.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        );
        match result {
            Ok(row) => Ok(Some(row)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(StoreError::Sqlite(e)),
        }
    }
}

impl SessionStore {
    /// Opens or creates the database at `path` (`:memory:` accepted for tests — SQLite
    /// treats that literal path specially, so no branching is needed here).
    pub fn open(path: &Path, clock: Box<dyn Clock>) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        schema::initialize(&conn)?;
        Ok(Self {
            conn,
            clock,
            open: BTreeMap::new(),
            next_counter: 0,
        })
    }

    /// User preference shared by conversations in this server database. The
    /// desktop uses an ephemeral browser partition so window storage is insufficient.
    // Like team receipts, this is session control metadata. Replaying or forking
    // events must never grant the authority to spend a new attempt.
    pub(crate) fn goal(
        &self,
        session: &SessionId,
    ) -> Result<Option<hephaestus_protocol::GoalView>, StoreError> {
        use rusqlite::OptionalExtension;
        if !self.conn.table_exists(None, "session_goals")? {
            return Ok(None);
        }
        let json = self
            .conn
            .query_row(
                "SELECT state FROM session_goals WHERE session = ?1",
                [session.as_str()],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(json.as_deref().map(serde_json::from_str).transpose()?)
    }

    pub(crate) fn set_goal(
        &mut self,
        session: &SessionId,
        goal: Option<&hephaestus_protocol::GoalView>,
    ) -> Result<(), StoreError> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS session_goals (
                session TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
                state TEXT NOT NULL
             ) STRICT;",
        )?;
        if let Some(goal) = goal {
            self.conn.execute(
                "INSERT INTO session_goals(session,state) VALUES (?1,?2)
                 ON CONFLICT(session) DO UPDATE SET state=excluded.state",
                params![session.as_str(), serde_json::to_string(goal)?],
            )?;
        } else {
            self.conn.execute(
                "DELETE FROM session_goals WHERE session=?1",
                [session.as_str()],
            )?;
        }
        Ok(())
    }

    pub(crate) fn team_settings(
        &mut self,
        mode: Option<hephaestus_protocol::TeamMode>,
        limits: Option<hephaestus_protocol::TeamLimits>,
    ) -> Result<
        (
            hephaestus_protocol::TeamMode,
            hephaestus_protocol::TeamLimits,
        ),
        StoreError,
    > {
        use rusqlite::OptionalExtension;
        let tx = self.conn.transaction()?;
        for (key, value) in [
            ("team_mode", mode.map(|v| serde_json::to_string(&v))),
            ("team_limits", limits.map(|v| serde_json::to_string(&v))),
        ] {
            if let Some(json) = value {
                tx.execute("INSERT INTO meta(key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![key,json?])?;
            }
        }
        let read = |key: &str| {
            tx.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| {
                r.get::<_, String>(0)
            })
            .optional()
        };
        let mode = read("team_mode")?
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default();
        let limits = read("team_limits")?
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default();
        tx.commit()?;
        Ok((mode, limits))
    }

    /// Only accepted activations can feed a subsequent turn. The immutable
    /// header (ordinal zero) records the mode/access before any report, so a
    /// stop during the first participant is also recoverable.
    pub(crate) fn team_checkpoint(
        &self,
        session: &SessionId,
        link: hephaestus_protocol::TeamLink,
    ) -> Result<Option<crate::team::Checkpoint>, StoreError> {
        use rusqlite::OptionalExtension;
        if !self.conn.table_exists(None, "team_receipts")? {
            return Ok(None);
        }
        let header:Option<(String,String,String,bool)>=self.conn.query_row(
            "SELECT r.mode,r.step,json_extract(e.body,'$.surface.content[0].text'),
                EXISTS(SELECT 1 FROM events x WHERE x.session=r.session AND x.kind='turn_ended'
                   AND json_extract(x.body,'$.journal.turn')=r.turn AND json_extract(x.body,'$.journal.reason')='completed')
             FROM team_receipts r JOIN events e ON e.session=r.session AND e.turn=r.turn
             WHERE r.session=?1 AND r.turn=?2 AND r.ordinal=0 AND e.kind='user_message'
                AND json_extract(e.body,'$.surface.origin')='human' ORDER BY e.seq LIMIT 1",
            params![session.as_str(),link.turn],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))
        ).optional()?;
        let Some((mode, first, goal, completed)) = header else {
            return Ok(None);
        };
        let first: hephaestus_protocol::TeamStep = serde_json::from_str(&first)?;
        let mut stmt=self.conn.prepare("SELECT ordinal,step FROM team_receipts WHERE session=?1 AND turn=?2 AND ordinal>0 ORDER BY ordinal")?;
        let mut rows = stmt.query(params![session.as_str(), link.turn])?;
        let mut steps = Vec::new();
        while let Some(row) = rows.next()? {
            if row.get::<_, usize>(0)? != steps.len() + 1 {
                return Ok(None);
            }
            steps.push(serde_json::from_str(&row.get::<_, String>(1)?)?);
        }
        Ok(Some(crate::team::Checkpoint {
            link,
            mode: serde_json::from_str(&mode)?,
            goal,
            completed,
            access: first.work.map(|w| w.access),
            steps,
        }))
    }

    /// Optional UI history. This table has no role in session replay and can be
    /// absent in older projects. Only the server's scheduler writes to it.
    pub(crate) fn observe_team(
        &mut self,
        session: &SessionId,
        turn: hephaestus_events::TurnId,
        progress: &hephaestus_protocol::TurnProgress,
    ) -> Result<(), StoreError> {
        let hephaestus_protocol::TurnProgress::Team { mode, steps } = progress else {
            return Ok(());
        };
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS team_activity (
               id INTEGER PRIMARY KEY,
               session TEXT NOT NULL REFERENCES sessions(id),
               turn INTEGER NOT NULL,
               mode TEXT NOT NULL,
               steps TEXT NOT NULL,
               UNIQUE(session, turn)
             ) STRICT;
             CREATE TABLE IF NOT EXISTS team_receipts (
               session TEXT NOT NULL REFERENCES sessions(id),
               turn INTEGER NOT NULL,
               ordinal INTEGER NOT NULL,
               mode TEXT NOT NULL,
               step TEXT NOT NULL,
               PRIMARY KEY(session,turn,ordinal)
             ) STRICT;",
        )?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO team_activity(session, turn, mode, steps) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(session, turn) DO UPDATE SET steps = excluded.steps",
            params![
                session.as_str(),
                turn.0,
                serde_json::to_string(mode)?,
                serde_json::to_string(steps)?
            ],
        )?;
        if let Some(current) = steps.last().filter(|s| s.stats.is_some()) {
            let insert = |index: usize,
                          step: &hephaestus_protocol::TeamStep|
             -> Result<(), StoreError> {
                tx.execute("INSERT INTO team_receipts(session,turn,ordinal,mode,step) VALUES(?1,?2,?3,?4,?5)
                    ON CONFLICT(session,turn,ordinal) DO NOTHING",
                    params![session.as_str(),turn.0,index,serde_json::to_string(mode)?,serde_json::to_string(step)?])?;
                Ok(())
            };
            // Restored steps are copied once when a resumed turn first publishes.
            if !tx.query_row("SELECT EXISTS(SELECT 1 FROM team_receipts WHERE session=?1 AND turn=?2 AND ordinal=0)",params![session.as_str(),turn.0],|r|r.get::<_,bool>(0))? {
                insert(0,current)?;
                for (i,step) in steps.iter().enumerate().take_while(|(_,s)|s.report.is_some()) { insert(i+1,step)?; }
            }
            if current.report.is_some() {
                insert(steps.len(), current)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Read in stable insertion order. Reconcile with the parent journal so a
    /// stopped, failed or recovered turn cannot look like a completed team.
    pub(crate) fn team_activity(
        &self,
        before: Option<u32>,
        include_hidden: bool,
        live: impl Fn(&SessionId, hephaestus_events::TurnId) -> bool,
    ) -> Result<(Vec<hephaestus_protocol::TeamRunView>, Option<u32>), StoreError> {
        use hephaestus_protocol::{TeamRunStatus, TeamRunView};
        if !self.conn.table_exists(None, "team_activity")? {
            return Ok((Vec::new(), None));
        }
        // events.turn indexes surface nodes only. Journal events carry their
        // owning turn in the JSON payload, including nested request step IDs.
        // Four runs × eight desktop activations × two 8 KiB strings per
        // activation bounds the page before escaping. Fetch one lookahead.
        let mut stmt = self.conn.prepare(
            "SELECT a.id, a.session, a.turn, a.mode, a.steps,
              (SELECT substr(json_extract(body, '$.surface.content[0].text'), 1, 240)
                 FROM events WHERE session=a.session AND turn=a.turn AND kind='user_message'
                  AND json_extract(body, '$.surface.origin')='human' ORDER BY seq LIMIT 1),
              (SELECT json_extract(body, '$.journal.reason') FROM events
                 WHERE session=a.session AND kind='turn_ended' AND json_extract(body, '$.journal.turn')=a.turn ORDER BY seq DESC LIMIT 1),
              EXISTS(SELECT 1 FROM events
                 WHERE session=a.session AND kind='request_failed' AND json_extract(body, '$.journal.step.turn')=a.turn)
             FROM team_activity a JOIN sessions s ON s.id=a.session
             WHERE a.id < coalesce(?1, 4294967296) AND (?2 OR s.hidden_at IS NULL)
             ORDER BY a.id DESC LIMIT 5"
        )?;
        let mut rows = stmt.query(params![before, include_hidden])?;
        let mut runs: Vec<TeamRunView> = Vec::new();
        while let Some(row) = rows.next()? {
            if runs.len() == 4 {
                let next = runs.last().map(|r| r.id);
                return Ok((runs, next));
            }
            let session = SessionId::new(row.get::<_, String>(1)?);
            let turn = hephaestus_events::TurnId(row.get(2)?);
            let reason: Option<String> = row.get(6)?;
            let status = match reason.as_deref() {
                Some("completed") => TeamRunStatus::Completed,
                Some("error" | "max_steps") => TeamRunStatus::Failed,
                Some("aborted") if row.get::<_, bool>(7)? => TeamRunStatus::Failed,
                None if live(&session, turn) => TeamRunStatus::Running,
                _ => TeamRunStatus::Stopped,
            };
            runs.push(TeamRunView {
                id: row.get(0)?,
                session,
                turn,
                status,
                mode: serde_json::from_str(&row.get::<_, String>(3)?)?,
                steps: serde_json::from_str(&row.get::<_, String>(4)?)?,
                goal: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
            });
        }
        Ok((runs, None))
    }

    /// Mints a fresh session id from the clock plus a monotonic per-process counter:
    /// `format!("{now_ms:013}-{counter:06}")`. No `uuid` dependency — ids need to be unique
    /// within one operator's machine, not globally, and the zero-padded decimal format
    /// sorts lexicographically in creation order, which is exactly `session/list`'s
    /// newest-first ordering (`ORDER BY id DESC`), for free.
    fn next_session_id(&mut self, now_ms: u64) -> SessionId {
        let counter = self.next_counter;
        self.next_counter += 1;
        SessionId::new(format!("{now_ms:013}-{counter:06}"))
    }

    /// Inserts the `sessions` row AND appends `SessionStarted` as `Seq(0)` in ONE
    /// transaction, so a session and its first event are atomically present or absent.
    pub fn create_session(
        &mut self,
        cwd: &str,
        model: &str,
        parent: Option<ParentLink>,
        forked_from: Option<ParentLink>,
    ) -> Result<(SessionId, Seq), StoreError> {
        let now_ms = self.clock.now_ms();
        let session_id = self.next_session_id(now_ms);

        let mut log = EventLog::new(session_id.clone());
        let seq = log
            .append(
                Timestamp(now_ms),
                EventBody::Journal(JournalEvent::SessionStarted {
                    cwd: cwd.to_string(),
                    model: model.to_string(),
                    parent: parent.clone(),
                    forked_from: forked_from.clone(),
                }),
            )
            .map_err(StoreError::Append)?;

        {
            let event = log.get(seq).expect("just appended");
            let row = event.to_row()?;
            let next_seq_value = log.next_seq().0 as i64;

            let tx = self.conn.transaction()?;
            tx.execute(
                "INSERT INTO sessions (
                    id, cwd, model, schema_version, created_at, updated_at, next_seq,
                    parent_session, parent_seq, forked_from_session, forked_from_seq, closed_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL)",
                params![
                    session_id.as_str(),
                    cwd,
                    model,
                    i64::from(hephaestus_events::SCHEMA_VERSION),
                    now_ms as i64,
                    now_ms as i64,
                    next_seq_value,
                    parent.as_ref().map(|p| p.session.as_str()),
                    parent.as_ref().map(|p| p.at.0 as i64),
                    forked_from.as_ref().map(|p| p.session.as_str()),
                    forked_from.as_ref().map(|p| p.at.0 as i64),
                ],
            )?;
            insert_event_row(&tx, &row)?;
            tx.commit()?;
        }

        let next_seq = log.next_seq();
        self.open.insert(
            session_id.clone(),
            LoadedSession {
                log,
                closed: false,
                hidden: false,
                poison: None,
                last_turn: None,
                last_step: None,
                skills_catalog: None,
                skills_catalog_appended: false,
            },
        );
        Ok((session_id, next_seq))
    }

    /// Starts a session that holds `source`'s conversation through `at` (the fork/rewind brief,
    /// 2026-10-06): the source's `cwd` and `model`, `parent: None`, `forked_from: Some(source,
    /// at)`, its own `SessionStarted` as `Seq(0)`, and then every source event with
    /// `0 < seq <= at`, in order, each with its ORIGINAL timestamp.
    ///
    /// **Every copied event lands on the `Seq` it had in the source** — a `Shadow`, a
    /// `StreamDelta` source list and every other pointer into the log keep meaning what they
    /// meant — and that is checked per event, not assumed. Each goes in through the ordinary,
    /// validated [`EventLog::append`], so a prefix that is not a legal log is refused here and not
    /// found on a later load. The `Preamble` is copied byte for byte, on purpose: it is the one
    /// per session, and an identical prefix is what lets a provider's prompt cache hit.
    ///
    /// **One transaction** writes the `sessions` row and every event row, so after any failure
    /// nothing of the fork exists. The fork is then LOADED, the way any stored session is
    /// ([`load`](SessionStore::load)): the todo list, the permission mode, "the first turn already
    /// had its prelude" and every other fold are computed by the code that already computes them,
    /// and the `next_seq`/`last_turn`/`last_step` cached on the row are checked against the log by
    /// that same load. The one limit is `load`'s own: a session loaded before any turn has run has
    /// no frozen skills catalog to show on its first turn (`LoadedSession::skills_catalog`).
    ///
    /// The source is only READ, from disk — which is authoritative (`get_events`' own doc) — so it
    /// need not be loaded, and its rows, its in-memory state and its poisoned flag are never
    /// touched. A closed source is fine: it is its conversation that is copied. `at` must name a
    /// real event, and the range must hold neither `SessionEnded` nor `SessionHidden`: the fork is
    /// open and visible, and `load` rejects a log whose `SessionHidden` its row does not match. The
    /// cut `server::fork::fork_point` computes never reaches either.
    pub fn fork_session(
        &mut self,
        source: &SessionId,
        at: Seq,
    ) -> Result<(SessionId, Seq), StoreError> {
        let (cwd, model, schema_version): (String, String, i64) = self
            .conn
            .query_row(
                "SELECT cwd, model, schema_version FROM sessions WHERE id = ?1",
                params![source.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => StoreError::UnknownSession(source.clone()),
                other => StoreError::Sqlite(other),
            })?;
        // The gate `load` applies: rows written under another event vocabulary are not rows to
        // copy into, and re-validate as, a session of this one.
        if schema_version != i64::from(hephaestus_events::SCHEMA_VERSION) {
            return Err(StoreError::EventSchemaVersion {
                session: source.clone(),
                found: u32::try_from(schema_version).unwrap_or(u32::MAX),
                expected: hephaestus_events::SCHEMA_VERSION,
            });
        }
        let copied = self.events_through(source, at)?;

        let now_ms = self.clock.now_ms();
        let fork_id = self.next_session_id(now_ms);
        let mut log = EventLog::new(fork_id.clone());
        log.append(
            Timestamp(now_ms),
            EventBody::Journal(JournalEvent::SessionStarted {
                cwd: cwd.clone(),
                model: model.clone(),
                parent: None,
                forked_from: Some(ParentLink {
                    session: source.clone(),
                    at,
                }),
            }),
        )
        .map_err(StoreError::Append)?;

        // The maxima `load` re-derives from the same events and compares with the row.
        let mut last_turn: Option<TurnId> = None;
        let mut last_step: Option<StepId> = None;
        for event in &copied {
            match &event.body {
                EventBody::Journal(
                    JournalEvent::SessionEnded { .. } | JournalEvent::SessionHidden,
                ) => {
                    return Err(StoreError::Inconsistent {
                        session: source.clone(),
                        detail: format!(
                            "a fork may not copy the event that ends or hides a session \
                             (Seq({}) of the source)",
                            event.seq.0
                        ),
                    });
                }
                EventBody::Journal(JournalEvent::TurnStarted { turn, .. }) => {
                    last_turn = Some(last_turn.map_or(*turn, |t| t.max(*turn)));
                }
                EventBody::Journal(JournalEvent::StepStarted { step }) => {
                    last_step = Some(last_step.map_or(*step, |s| s.max(*step)));
                }
                _ => {}
            }
            let seq = log
                .append(event.at, event.body.clone())
                .map_err(StoreError::Append)?;
            if seq != event.seq {
                return Err(StoreError::Inconsistent {
                    session: source.clone(),
                    detail: format!(
                        "a copied event would land on Seq({}) in the fork but was Seq({}) in the \
                         source",
                        seq.0, event.seq.0
                    ),
                });
            }
        }

        let next_seq = log.next_seq();
        {
            let tx = self.conn.transaction()?;
            tx.execute(
                "INSERT INTO sessions (
                    id, cwd, model, schema_version, created_at, updated_at, next_seq,
                    parent_session, parent_seq, forked_from_session, forked_from_seq, closed_at,
                    last_turn, last_step_turn, last_step_step
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, ?8, ?9, NULL, ?10, ?11, ?12)",
                params![
                    fork_id.as_str(),
                    cwd,
                    model,
                    i64::from(hephaestus_events::SCHEMA_VERSION),
                    now_ms as i64,
                    now_ms as i64,
                    next_seq.0 as i64,
                    source.as_str(),
                    at.0 as i64,
                    last_turn.map(|t| i64::from(t.0)),
                    last_step.map(|s| i64::from(s.turn.0)),
                    last_step.map(|s| s.step as i64),
                ],
            )?;
            for event in log.events() {
                insert_event_row(&tx, &event.to_row()?)?;
            }
            tx.commit()?;
        }

        // Loaded back like any stored session. Rows that read back as no session at all are a
        // defect, not something a caller can cause — and the one way left for a fork to exist
        // after a failure, so they go too.
        if let Err(error) = self.load(&fork_id) {
            self.open.remove(&fork_id);
            let _ = (|| -> Result<(), rusqlite::Error> {
                let tx = self.conn.transaction()?;
                tx.execute(
                    "DELETE FROM events WHERE session = ?1",
                    params![fork_id.as_str()],
                )?;
                tx.execute(
                    "DELETE FROM sessions WHERE id = ?1",
                    params![fork_id.as_str()],
                )?;
                tx.commit()
            })();
            return Err(error);
        }
        Ok((fork_id, next_seq))
    }

    /// `source`'s events with `0 < seq <= at`, read from disk in `Seq` order — and only if every
    /// one of them is there: an `at` past the last event, or a row missing from the middle, is
    /// `Inconsistent`, never a shorter copy.
    fn events_through(&self, source: &SessionId, at: Seq) -> Result<Vec<Event>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, at, body FROM events WHERE session = ?1 AND seq > 0 AND seq <= ?2 \
             ORDER BY seq",
        )?;
        let rows = stmt.query_map(
            params![source.as_str(), i64::try_from(at.0).unwrap_or(i64::MAX)],
            |row| {
                let seq: i64 = row.get(0)?;
                let at: i64 = row.get(1)?;
                let body: String = row.get(2)?;
                Ok((seq as u64, at as u64, body))
            },
        )?;
        let mut events = Vec::new();
        for row in rows {
            let (seq, at_ms, body_json) = row?;
            events.push(hephaestus_events::row_to_event(
                seq,
                source.as_str(),
                at_ms,
                &body_json,
            )?);
        }
        if events.len() as u64 != at.0 {
            return Err(StoreError::Inconsistent {
                session: source.clone(),
                detail: format!(
                    "a fork at Seq({}) needs {} events after the first, and the log holds {}",
                    at.0,
                    at.0,
                    events.len()
                ),
            });
        }
        Ok(events)
    }

    /// Lists sessions, newest-first, optionally filtered to one `cwd`.
    /// Lists sessions, newest-first, optionally filtered to one `cwd`, and filtered by
    /// `hidden` (Task 12, spec §3.3). The hidden predicate lands in the SQL `WHERE`, not
    /// filtered out of the result in Rust afterward, so `limit` counts the rows the client
    /// actually asked for — filtering post-hoc would let `Only` (or `Exclude` against a mostly
    /// hidden table) return fewer than `limit` rows even when more exist.
    pub fn list_sessions(
        &self,
        limit: u32,
        cwd: Option<&str>,
        hidden: HiddenFilter,
    ) -> Result<Vec<SessionSummary>, StoreError> {
        let mut summaries = Vec::new();
        let hidden_predicate = match hidden {
            HiddenFilter::Exclude => "hidden_at IS NULL",
            HiddenFilter::Include => "1 = 1",
            HiddenFilter::Only => "hidden_at IS NOT NULL",
        };
        match cwd {
            Some(cwd) => {
                let mut stmt = self.conn.prepare(&format!(
                    "SELECT {SESSION_COLUMNS} FROM sessions WHERE cwd = ?1 AND {hidden_predicate} \
                     ORDER BY id DESC LIMIT ?2"
                ))?;
                for row in stmt.query_map(params![cwd, limit], read_summary_row)? {
                    summaries.push(finish_summary(row?)?);
                }
            }
            None => {
                let mut stmt = self.conn.prepare(&format!(
                    "SELECT {SESSION_COLUMNS} FROM sessions WHERE {hidden_predicate} \
                     ORDER BY id DESC LIMIT ?1"
                ))?;
                for row in stmt.query_map(params![limit], read_summary_row)? {
                    summaries.push(finish_summary(row?)?);
                }
            }
        }
        Ok(summaries)
    }

    /// Reads one session's summary row.
    pub fn session_summary(&self, session: &SessionId) -> Result<SessionSummary, StoreError> {
        let raw = self
            .conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?1"),
                params![session.as_str()],
                read_summary_row,
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => StoreError::UnknownSession(session.clone()),
                other => StoreError::Sqlite(other),
            })?;
        finish_summary(raw)
    }

    /// Stashes `catalog` as the session's frozen skills catalog (skills-plan.md Task 10, Ruling
    /// S9) — called exactly once, from `finish_create_session`, right after the one scan
    /// `session/create` ever performs. `None` when the index was empty or no skill source is
    /// configured; either way nothing is ever re-rendered for this session's life.
    pub fn set_skills_catalog(
        &mut self,
        session: &SessionId,
        catalog: Option<String>,
    ) -> Result<(), StoreError> {
        let loaded = self
            .open
            .get_mut(session)
            .ok_or_else(|| StoreError::UnknownSession(session.clone()))?;
        loaded.skills_catalog = catalog;
        Ok(())
    }

    /// The session's frozen skills catalog, verbatim — `None` when the index was empty, no
    /// skill source is configured, or (see `LoadedSession::skills_catalog`'s own doc) this
    /// process resumed the session after a restart with no turn yet run.
    pub fn skills_catalog(&self, session: &SessionId) -> Result<Option<String>, StoreError> {
        Ok(self
            .open
            .get(session)
            .ok_or_else(|| StoreError::UnknownSession(session.clone()))?
            .skills_catalog
            .clone())
    }

    /// Whether the session's frozen catalog (if any) has already been prepended to a turn's
    /// prelude — see `dispatch_submit_turn`'s Ruling S9 gate and `LoadedSession::skills_catalog_appended`'s
    /// own doc for the load-time approximation.
    pub fn skills_catalog_appended(&self, session: &SessionId) -> Result<bool, StoreError> {
        Ok(self
            .open
            .get(session)
            .ok_or_else(|| StoreError::UnknownSession(session.clone()))?
            .skills_catalog_appended)
    }

    /// Marks the session's frozen catalog as having been prepended — called the moment
    /// `dispatch_submit_turn` actually builds the catalog `PreludeInjection`, so no LATER turn
    /// in this same process ever re-injects it (Ruling S9: exactly once, ever).
    pub fn mark_skills_catalog_appended(&mut self, session: &SessionId) -> Result<(), StoreError> {
        let loaded = self
            .open
            .get_mut(session)
            .ok_or_else(|| StoreError::UnknownSession(session.clone()))?;
        loaded.skills_catalog_appended = true;
        Ok(())
    }

    /// Marks a session closed and appends `SessionEnded` recording why. Returns the `Seq` it
    /// minted for that event — so dispatch can fan it out to subscribers through the same
    /// notification path `append` uses (spec amendment 39f6d6e: every append notifies, not
    /// just `log/append`).
    pub fn close_session(
        &mut self,
        session: &SessionId,
        reason: SessionEndReason,
    ) -> Result<Seq, StoreError> {
        if !self.open.contains_key(session) {
            return Err(self.residency_error(session)?);
        }
        let loaded = self
            .open
            .get_mut(session)
            .expect("just checked contains_key");

        if let Some(detail) = &loaded.poison {
            return Err(already_poisoned(session, detail));
        }
        if loaded.closed {
            return Err(StoreError::SessionClosed(session.clone()));
        }

        let now_ms = self.clock.now_ms();
        let seq = loaded
            .log
            .append(
                Timestamp(now_ms),
                EventBody::Journal(JournalEvent::SessionEnded { reason }),
            )
            .map_err(StoreError::Append)?;
        // `EventLog::append` guarantees `loaded.log` is unchanged on `Err`, so returning above
        // left it untouched — nothing to poison. From here `loaded.log` already carries the
        // new event; a commit failure below is now the ahead-of-disk case.

        let next_seq = loaded.log.next_seq();
        match commit_batch(
            &mut self.conn,
            &loaded.log,
            &[seq],
            &SessionUpdate {
                session,
                now_ms,
                next_seq,
                last_turn: loaded.last_turn,
                last_step: loaded.last_step,
                closed_at: Some(now_ms),
                hidden_at: None,
            },
        ) {
            Ok(()) => {
                loaded.closed = true;
                Ok(seq)
            }
            Err(e) => {
                loaded.poison = Some(e.to_string());
                Err(StoreError::Poisoned {
                    session: session.clone(),
                    cause: Box::new(e),
                })
            }
        }
    }

    /// Hides a session from `session/list`'s default listing (Ruling C2): appends exactly one
    /// `SessionHidden` and sets `sessions.hidden_at` in the same transaction. A separate,
    /// narrow mutator from `append` — `append`'s closed guard stays exactly as it is (relaxing
    /// it would let a client append arbitrary surface events after `SessionEnded`, which is
    /// what the guard exists to prevent); hiding is not that, and nothing in `validate()`
    /// objects to what follows `SessionEnded`. Works on a closed session — that is the common
    /// case, and the reason `append`'s guard could not simply be reused here.
    ///
    /// Ruling C3: loads the session on demand if it is not already resident, and evicts it
    /// again afterward if it was not resident before this call. Requiring residency would
    /// force a client to `session/resume` first — and `resume` runs crash recovery, so hiding a
    /// session would first repair it. `load` is non-mutating; `resume` is the one that appends.
    /// The honest cost: a structurally corrupt session cannot be hidden, because `load` rejects
    /// it at the offending row — the one session a user would most want out of their picker
    /// (Open Question Q5).
    pub fn hide_session(&mut self, session: &SessionId) -> Result<Seq, StoreError> {
        let was_resident = self.open.contains_key(session);
        if !was_resident {
            self.load(session)?;
        }

        let result = (|| {
            let loaded = self
                .open
                .get_mut(session)
                .expect("resident: just loaded, or was already resident");

            if let Some(detail) = &loaded.poison {
                return Err(already_poisoned(session, detail));
            }
            if loaded.hidden {
                return Err(StoreError::SessionHidden(session.clone()));
            }

            let now_ms = self.clock.now_ms();
            let seq = loaded
                .log
                .append(
                    Timestamp(now_ms),
                    EventBody::Journal(JournalEvent::SessionHidden),
                )
                .map_err(StoreError::Append)?;
            // Same reasoning as `close_session`: `EventLog::append` leaves `loaded.log`
            // untouched on `Err`, so a commit failure from here on is the ahead-of-disk case.

            let next_seq = loaded.log.next_seq();
            match commit_batch(
                &mut self.conn,
                &loaded.log,
                &[seq],
                &SessionUpdate {
                    session,
                    now_ms,
                    next_seq,
                    last_turn: loaded.last_turn,
                    last_step: loaded.last_step,
                    closed_at: None,
                    hidden_at: Some(now_ms),
                },
            ) {
                Ok(()) => {
                    loaded.hidden = true;
                    Ok(seq)
                }
                Err(e) => {
                    loaded.poison = Some(e.to_string());
                    Err(StoreError::Poisoned {
                        session: session.clone(),
                        cause: Box::new(e),
                    })
                }
            }
        })();

        // Restore prior residency regardless of outcome: this call loaded the session purely
        // to perform the mutation above, so a caller that never asked for it resident should
        // not find it resident afterward — success or failure.
        if !was_resident {
            self.open.remove(session);
        }

        result
    }

    /// Appends a batch. Order (spec §2.3):
    ///   1. `EventLog::append` per draft — all sixteen checks, minting each `Seq`. A
    ///      rejection returns `StoreError::Append`: the live log, and disk, are untouched,
    ///      and no SQL has run. For a single-draft batch this validates straight against the
    ///      live log (see the comment at the split below); for two or more drafts it
    ///      validates against a *clone* first and only swaps the clone in once the whole
    ///      batch passes.
    ///   2. Once every draft in the batch validates, ONE transaction inserts every row
    ///      (`Event::to_row`) and updates `sessions.next_seq`/`updated_at`.
    ///   3. Commit. On failure the live log is now ahead of disk (step 2 already happened
    ///      in-memory) with no un-append API to undo it: the session is marked poisoned and
    ///      `StoreError::Poisoned` is returned. Disk stays authoritative; `load` reloads and
    ///      converges.
    pub fn append(
        &mut self,
        session: &SessionId,
        drafts: &[EventDraft],
    ) -> Result<Vec<Seq>, StoreError> {
        if !self.open.contains_key(session) {
            return Err(self.residency_error(session)?);
        }
        let loaded = self
            .open
            .get_mut(session)
            .expect("just checked contains_key");

        if let Some(detail) = &loaded.poison {
            return Err(already_poisoned(session, detail));
        }
        if loaded.closed {
            return Err(StoreError::SessionClosed(session.clone()));
        }

        // Fix 3: an empty batch is a true no-op. Falling through to the code below would
        // still open a transaction, still bump `updated_at` (reordering `list_sessions` for
        // nothing done), and — if that pointless write happened to fail — would poison a
        // session that was never actually ahead of disk. Bail out before any of that.
        if drafts.is_empty() {
            return Ok(Vec::new());
        }

        // Fix 2: `EventLog::append` guarantees `self` is unchanged on `Err` (its own doc
        // comment, crates/events/src/log.rs). For a single draft that guarantee already IS
        // the atomicity a scratch-clone trial exists to provide: a rejection leaves
        // `loaded.log` — and disk — untouched with nothing to roll back, so appending
        // straight to the live log is correct and skips an O(n) clone of the whole log for
        // the overwhelmingly common one-draft call. Only two-or-more-draft batches need the
        // clone: appending draft 2 straight to the live log after draft 1 already succeeded
        // would leave the live log holding draft 1 alone if draft 2 is then rejected — a
        // partially-applied batch — which only validating against a clone first avoids.
        let seqs = if let [draft] = drafts {
            let seq = loaded
                .log
                .append(draft.at, draft.body.clone())
                .map_err(StoreError::Append)?;
            vec![seq]
        } else {
            let mut trial = loaded.log.clone();
            let mut seqs = Vec::with_capacity(drafts.len());
            for draft in drafts {
                let seq = trial
                    .append(draft.at, draft.body.clone())
                    .map_err(StoreError::Append)?;
                seqs.push(seq);
            }
            loaded.log = trial;
            seqs
        };

        // Every draft validated and is now committed to the live log (directly, or via the
        // clone swap above). From this point a SQL failure is the ahead-of-disk case, not a
        // "nothing happened" rejection.
        let next_seq = loaded.log.next_seq();
        let now_ms = self.clock.now_ms();

        // Task 1a: `last_turn`/`last_step` advance from the `TurnStarted`/`StepStarted`
        // drafts in THIS batch — never derived via `MAX(events.turn)`, which would miss a
        // turn/step opened by a journal event (see `schema::DDL`'s doc comment). `.max()`
        // rather than a plain overwrite so an out-of-order batch (which `validate()` would
        // reject anyway) can never regress the cached high-water mark.
        let mut last_turn = loaded.last_turn;
        let mut last_step = loaded.last_step;
        for draft in drafts {
            match &draft.body {
                EventBody::Journal(JournalEvent::TurnStarted { turn, .. }) => {
                    last_turn = Some(last_turn.map_or(*turn, |t| t.max(*turn)));
                }
                EventBody::Journal(JournalEvent::StepStarted { step }) => {
                    last_step = Some(last_step.map_or(*step, |s| s.max(*step)));
                }
                _ => {}
            }
        }

        match commit_batch(
            &mut self.conn,
            &loaded.log,
            &seqs,
            &SessionUpdate {
                session,
                now_ms,
                next_seq,
                last_turn,
                last_step,
                closed_at: None,
                hidden_at: None,
            },
        ) {
            Ok(()) => {
                loaded.last_turn = last_turn;
                loaded.last_step = last_step;
                Ok(seqs)
            }
            Err(e) => {
                loaded.poison = Some(e.to_string());
                Err(StoreError::Poisoned {
                    session: session.clone(),
                    cause: Box::new(e),
                })
            }
        }
    }

    /// Loads a session from SQLite. EVERY row goes through `EventLog::append_event` — no
    /// trusted fast path (spec §2.4, the Q10 ruling). Checks `events::SCHEMA_VERSION`, then
    /// `sessions.next_seq == MAX(seq)+1`. Does NOT repair; Task 5 owns that.
    ///
    /// Replaces whatever `LoadedSession` this process was holding for `session` — including
    /// clearing `poisoned`, since disk is authoritative and a fresh load always converges to
    /// it — and initializes `closed` from `closed_at IS NOT NULL` and `hidden` from
    /// `hidden_at IS NOT NULL`, so a session closed or hidden by a prior process cannot be
    /// double-closed or double-hidden after resume.
    pub fn load(&mut self, session: &SessionId) -> Result<&EventLog, StoreError> {
        // Named so clippy's `type_complexity` lint doesn't force this 7-tuple inline (it grew
        // one field, `hidden_at`, in Task 12).
        type LoadRow = (
            i64,
            Option<i64>,
            i64,
            Option<i64>,
            Option<i64>,
            Option<i64>,
            Option<i64>,
        );
        let (
            schema_version,
            closed_at,
            cached_next_seq,
            cached_last_turn_raw,
            cached_last_step_turn_raw,
            cached_last_step_step_raw,
            hidden_at,
        ): LoadRow = self
            .conn
            .query_row(
                "SELECT schema_version, closed_at, next_seq, last_turn, last_step_turn, \
                 last_step_step, hidden_at FROM sessions WHERE id = ?1",
                params![session.as_str()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => StoreError::UnknownSession(session.clone()),
                other => StoreError::Sqlite(other),
            })?;

        // Fix 4: `schema_version as u32` is a fail-open cast in a fail-closed gate — a stored
        // value like `4294967296` (one past `u32::MAX`) wraps to `0`. That collision with
        // `hephaestus_events::SCHEMA_VERSION` is latent today (the constant is `2`, not `0`)
        // but would silently PASS this gate again the moment `SCHEMA_VERSION` is ever bumped
        // back to `0`. `try_from` makes "does not fit in `u32`" its own rejection instead of a
        // bit-truncated alias, so the gate doesn't depend on which value the wrap lands on.
        let found_schema_version = match u32::try_from(schema_version) {
            Ok(version) => version,
            Err(_) => {
                return Err(StoreError::EventSchemaVersion {
                    session: session.clone(),
                    found: u32::MAX,
                    expected: hephaestus_events::SCHEMA_VERSION,
                });
            }
        };
        if found_schema_version != hephaestus_events::SCHEMA_VERSION {
            return Err(StoreError::EventSchemaVersion {
                session: session.clone(),
                found: found_schema_version,
                expected: hephaestus_events::SCHEMA_VERSION,
            });
        }

        // Task 1a: validate the cached `last_step_turn`/`last_step_step` pair up front — the
        // same half-written-pair rule `finish_summary` applies to `sessions` rows read through
        // `session_summary`/`list_sessions`, applied here to the raw columns `load` reads
        // directly.
        // Fix 2: `checked_u32` (not `as u32`) — an out-of-range cached `last_turn` must reject,
        // not wrap to a value that could spuriously AGREE with `observed_last_turn` below.
        let cached_last_turn: Option<TurnId> = cached_last_turn_raw
            .map(|t| checked_u32(session, "last_turn", t))
            .transpose()?
            .map(TurnId);
        let cached_last_step: Option<StepId> = paired_last_step(
            session,
            cached_last_step_turn_raw,
            cached_last_step_step_raw,
        )?;

        let mut log = EventLog::new(session.clone());
        // Task 1a: the maxima observed while walking rows through `append_event` below — free,
        // since the walk already happens for the Q10 replay check. `MAX(events.turn)` cannot
        // serve this in SQL: `TurnStarted`/`StepStarted` are journal events, so `events.turn`/
        // `events.step` are NULL on the very rows that open a turn/step (schema::DDL's doc
        // comment; `turn_opened_without_a_surface_event_still_counts` pins this).
        let mut observed_last_turn: Option<TurnId> = None;
        let mut observed_last_step: Option<StepId> = None;
        // Task 12: whether a `SessionHidden` journal event was observed while walking the log
        // — compared against `hidden_at` below the same way `next_seq`/`last_turn`/`last_step`
        // are, so a denormalized `hidden_at` that disagrees with the log is `Inconsistent`
        // rather than silently trusted.
        let mut observed_hidden = false;
        {
            let mut stmt = self
                .conn
                .prepare("SELECT seq, at, body FROM events WHERE session = ?1 ORDER BY seq")?;
            let rows = stmt.query_map(params![session.as_str()], |row| {
                let seq: i64 = row.get(0)?;
                let at: i64 = row.get(1)?;
                let body: String = row.get(2)?;
                Ok((seq as u64, at as u64, body))
            })?;
            for row in rows {
                let (seq, at, body_json) = row?;
                let event = hephaestus_events::row_to_event(seq, session.as_str(), at, &body_json)?;
                match &event.body {
                    EventBody::Journal(JournalEvent::TurnStarted { turn, .. }) => {
                        observed_last_turn =
                            Some(observed_last_turn.map_or(*turn, |t| t.max(*turn)));
                    }
                    EventBody::Journal(JournalEvent::StepStarted { step }) => {
                        observed_last_step =
                            Some(observed_last_step.map_or(*step, |s| s.max(*step)));
                    }
                    EventBody::Journal(JournalEvent::SessionHidden) => {
                        observed_hidden = true;
                    }
                    _ => {}
                }
                // The Q10 ruling: every persisted row re-enters through `append_event`,
                // inheriting all sixteen checks. A lost or duplicated row surfaces here as
                // `AppendError::SeqOutOfOrder`, naming the exact position — not silently.
                log.append_event(event).map_err(StoreError::Append)?;
            }
        }

        let observed_next_seq = log.next_seq().0;
        if observed_next_seq != cached_next_seq as u64 {
            return Err(StoreError::Inconsistent {
                session: session.clone(),
                detail: format!(
                    "next_seq {cached_next_seq} disagrees with MAX(seq)+1 = {:?}",
                    if log.is_empty() {
                        None
                    } else {
                        Some(observed_next_seq)
                    }
                ),
            });
        }
        if observed_last_turn != cached_last_turn {
            return Err(StoreError::Inconsistent {
                session: session.clone(),
                detail: format!(
                    "last_turn {cached_last_turn:?} disagrees with the highest TurnStarted \
                     observed while loading, {observed_last_turn:?}"
                ),
            });
        }
        if observed_last_step != cached_last_step {
            return Err(StoreError::Inconsistent {
                session: session.clone(),
                detail: format!(
                    "last_step {cached_last_step:?} disagrees with the highest StepStarted \
                     observed while loading, {observed_last_step:?}"
                ),
            });
        }
        if observed_hidden != hidden_at.is_some() {
            return Err(StoreError::Inconsistent {
                session: session.clone(),
                detail: format!(
                    "hidden_at {hidden_at:?} disagrees with whether a SessionHidden event was \
                     observed while loading, {observed_hidden}"
                ),
            });
        }

        self.open.insert(
            session.clone(),
            LoadedSession {
                log,
                closed: closed_at.is_some(),
                hidden: hidden_at.is_some(),
                poison: None,
                last_turn: observed_last_turn,
                last_step: observed_last_step,
                // See `LoadedSession::skills_catalog`'s own doc: the exact frozen text cannot
                // be recovered here, so a session resumed into a fresh process starts with no
                // catalog to re-show. `skills_catalog_appended` is set conservatively from
                // whether ANY turn has already run, so a later turn can never re-inject one —
                // only ever fail to show it on the turn it was originally due.
                skills_catalog: None,
                skills_catalog_appended: observed_last_turn.is_some(),
            },
        );

        Ok(&self.open.get(session).expect("just inserted").log)
    }

    /// `load`, after refusing a closed or unknown session — **the READ half of
    /// [`resume`](SessionStore::resume), with no recovery ladder at all**
    /// (concurrent-turns-plan.md Task 4c, 2026-09-21, amending concurrent-turns.md §4.2.1): the
    /// same closed/unknown-session checks `resume` makes, the same `load` (which is what makes
    /// the session resident and its log replayable), the same `next_seq` — and none of the
    /// repair.
    ///
    /// Refuses a closed session with `StoreError::SessionClosed`, checked against the
    /// durable `closed_at` column before any other work — like every other mutation path.
    /// Appending past a `SessionEnded` is indefensible, and `close_session` never calls
    /// `validate`, so a closed-but-structurally-invalid session is a real state this guard
    /// must catch, not a theoretical one.
    ///
    /// **Why this exists.** §4.2.1 ruled `session/resume` refused `-32010 TurnInFlight` against
    /// a session with a live turn, on the stated ground that *"the log is still growing
    /// underneath it"*. That ground is true of the REPAIR and false of the READ, and the spec's
    /// own §4.5 (reconnect mid-turn, "no gap, no duplicate") plus §9.1's roster (watch N
    /// sessions work at once) both require the read against exactly such a session — a client
    /// re-running its entry sequence, or switching to a session that is working, does nothing
    /// but read and subscribe. Concretely, two of `repair`'s own passes are genuinely unsafe
    /// mid-turn and neither is reached from here: the unpaired-`ChildSpawned` pass would settle
    /// a child that is still running as `Aborted`, and Pass 1 would synthesize a `ToolResult`
    /// for a `task` call that has not returned yet. (`LogViolation::UnclosedTurn` is NOT among
    /// them: `crates/events/src/validate.rs` already excludes a log's own last turn, precisely
    /// because structure cannot tell "still running" from "crashed", so the live turn itself was
    /// never at risk.)
    ///
    /// A session with a live turn is BY CONSTRUCTION not a crashed one — this process is running
    /// its turn on a thread it owns — so skipping recovery for it is not a weakening of the
    /// ladder; it is declining to run crash recovery over a session that has not crashed.
    /// `Server::route`'s `Request::ResumeSession` arm is the one caller that chooses between the
    /// two, on `Server::turns`, the registry that answers that question by name — call this
    /// directly for a live turn; call [`resume`](SessionStore::resume) for a session that may
    /// have crashed.
    pub fn attach(&mut self, session: &SessionId) -> Result<Seq, StoreError> {
        let closed_at: Option<i64> = self
            .conn
            .query_row(
                "SELECT closed_at FROM sessions WHERE id = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => StoreError::UnknownSession(session.clone()),
                other => StoreError::Sqlite(other),
            })?;
        if closed_at.is_some() {
            return Err(StoreError::SessionClosed(session.clone()));
        }

        self.load(session)?;

        Ok(self
            .open
            .get(session)
            .expect("`load` above just inserted this session")
            .log
            .next_seq())
    }

    /// [`attach`](SessionStore::attach), then the repair ladder: persists any repairs through
    /// the normal `append` path so they are themselves invariant-checked (Task 5). The
    /// closed/unknown-session checks and the `load` are `attach`'s body now — called here
    /// rather than copied (concurrent-turns-plan.md Task 4c), so the two entry points cannot
    /// answer a closed or unknown session differently.
    ///
    /// **Call `attach` instead of this when the session has a live turn** — a client
    /// reconnecting mid-turn (concurrent-turns.md §4.5, "no gap, no duplicate") or switching to
    /// a session that is currently working (§9.1's roster). This function's repair ladder is
    /// only safe over a session that actually crashed; `attach`'s own doc has the reasoning
    /// (§4.2.1, amended 2026-09-21) and names the two `repair` passes that would misfire over a
    /// live turn.
    ///
    /// Runs `repair` against a scratch clone of the freshly loaded log — the same
    /// trial-then-swap shape `append` uses for a multi-draft batch — so a residual-violation
    /// `Err` (mapped to `StoreError::Recovery`) leaves the live `LoadedSession` exactly as
    /// `load` left it: nothing partially repaired sits ahead of disk to poison. When `validate`
    /// is already `Ok`, `repair` returns an empty action list and this returns early — nothing
    /// is appended, and `next_seq` is unchanged. Once `repair` succeeds with real work, the
    /// newly appended events are persisted in ONE transaction via the same `commit_batch`
    /// `append` uses; a commit failure there is the ordinary ahead-of-disk case and poisons
    /// the session the same way.
    ///
    /// # State after `StoreError::Recovery`
    /// The session is left **loaded, unpoisoned, and writable** — deliberate, not an
    /// oversight. `Poisoned` means "in-memory is ahead of disk, reload to converge"; that
    /// message would be a lie here, because disk is fine and the log loaded from it is simply
    /// structurally invalid. Poisoning would tell a caller to do something (`load`) that
    /// cannot fix the actual problem. The honest signal is the typed residual violation list
    /// already carried in `StoreError::Recovery`, and `log`/`get_events` keep answering
    /// normally because the poison flag was never involved.
    ///
    /// # concurrent-turns-plan.md Task 5: the unpaired-child rule
    /// Before `repair` runs, every `JournalEvent::ChildSpawned` this session's own log carries
    /// with no matching `ChildSettled` (`crate::recovery::unpaired_children`'s own doc — a
    /// crashed blocking OR background child, decidable via `crate::recovery::child_was_detached`
    /// since Task 6 landed `JournalEvent::ChildDetached`, though this pass treats both
    /// identically by spec's own ruling, concurrent-turns.md §8.2) gets a synthetic
    /// `ChildSettled { outcome: Aborted }` appended to THIS trial, in spawn order, BEFORE
    /// `repair`'s own passes — mirroring `core::dispatch::run_delegated`'s real append order
    /// (settle, then the call's own result) rather than the order these two passes happen to run
    /// in. `EventLog::append` has no structural rule over `ChildSettled` to reject this on
    /// (`recovery.rs`'s own doc), so this is best-effort the same way `repair`'s own case (c) is:
    /// a rejection here is silently skipped rather than surfaced, since there is no
    /// `LogViolation` for this pairing to residue into. **Not reported through the returned
    /// `Vec<RepairAction>`** — that type is `hephaestus_protocol::RepairAction`, and Global
    /// Constraint 13 (concurrent-turns-plan.md) reserves every change to `crates/protocol` for
    /// Task 6 alone, so this pass cannot mint a variant for it. A named, deliberate gap rather
    /// than a silent one: the synthesized `Seq` IS durably committed (it rides the same
    /// contiguous `seqs` range every other repair in this call does, `commit_batch`'s own
    /// argument below), so `log`/`get_events`/a later `context`/replay all see it correctly —
    /// only a subscriber already watching THIS session at the exact instant of THIS `resume`
    /// call could miss an immediate `stream/event` push for it, learning it on their next fetch
    /// instead, the same way every client learns of every OTHER repair that happens to land while
    /// they are not subscribed.
    ///
    /// The other half of §8.2's rule — the CHILD's own log getting `TurnEnded { Interrupted }` —
    /// is NOT free, and an earlier draft of this doc claimed it was: `repair`'s own
    /// `LogViolation::UnclosedTurn` pass deliberately EXCLUDES a log's own LAST turn
    /// (`crates/events/src/validate.rs`'s own `Some(*turn) != last_turn` check), because an
    /// ordinary caller cannot tell "still genuinely running" from "crashed mid-turn" by structure
    /// alone — and a crashed blocking child's own log, reached only via an unpaired
    /// `ChildSpawned`, has its dangling turn as exactly that last one. This function does two
    /// things per unpaired child, recursively, best-effort, once THIS session's own commit has
    /// succeeded: `resume`s the child (closing any OTHER, non-last violation its own log carries
    /// through the ordinary `repair` path — a child that already closed cleanly before the crash,
    /// only the PARENT's own `ChildSettled` append lost, answers `SessionClosed` here, silently
    /// ignored, which is correct), then — the part `repair` structurally cannot do —
    /// `crate::recovery::dangling_last_turn` finds that log's own still-open last turn and this
    /// closes it directly, over the same generic [`SessionStore::append`] path the parent's own
    /// `ChildSettled` used above (reusing `RepairAction::TurnInterrupted` to report it, since
    /// this appends the byte-identical event `repair`'s own Pass 2 would for a NON-last unclosed
    /// turn — no new vocabulary needed for the same fact). No cycle risk: session lineage is a
    /// DAG by construction (a child's `parent` is fixed at creation, naming a session that
    /// necessarily already existed), so this recursion is bounded by the crash's own real
    /// lineage depth.
    pub fn resume(&mut self, session: &SessionId) -> Result<(Seq, Vec<RepairAction>), StoreError> {
        let seq_before = self.attach(session)?;

        let now_ms = self.clock.now_ms();
        let loaded = self
            .open
            .get_mut(session)
            .expect("`attach` above just loaded this session");

        let mut trial = loaded.log.clone();

        // Task 5's unpaired-child pass — see this function's own doc above. Appended before
        // `repair` so a synthesized `ToolResult` for the `task` call (if `repair`'s own Pass 1
        // finds one) lands after the child it answers for has already settled.
        let unpaired = unpaired_children(&trial);
        for child in &unpaired {
            let _ = trial.append(
                Timestamp(now_ms),
                EventBody::Journal(JournalEvent::ChildSettled {
                    child: child.clone(),
                    outcome: ChildOutcome::Aborted,
                }),
            );
        }

        let actions = repair(&mut trial, Timestamp(now_ms)).map_err(StoreError::Recovery)?;

        if actions.is_empty() && unpaired.is_empty() {
            // `repair` appended nothing and there was no unpaired child either, so `trial` is
            // identical to `loaded.log` (already disk-accurate from `load` above) — nothing to
            // persist.
            return Ok((seq_before, actions));
        }

        let seqs: Vec<Seq> = (seq_before.0..trial.next_seq().0).map(Seq).collect();
        let next_seq = trial.next_seq();
        loaded.log = trial;

        let result = match commit_batch(
            &mut self.conn,
            &loaded.log,
            &seqs,
            &SessionUpdate {
                session,
                now_ms,
                next_seq,
                last_turn: loaded.last_turn,
                last_step: loaded.last_step,
                closed_at: None,
                hidden_at: None,
            },
        ) {
            Ok(()) => Ok((next_seq, actions)),
            Err(e) => {
                loaded.poison = Some(e.to_string());
                Err(StoreError::Poisoned {
                    session: session.clone(),
                    cause: Box::new(e),
                })
            }
        };

        // Task 5's own doc above: the other half of the unpaired-child rule, recursive and
        // best-effort, ordered after THIS session's own commit has actually succeeded.
        if result.is_ok() {
            for child in &unpaired {
                // Ordinary repair first — any OTHER, non-last violation the child's own log
                // carries closes through the normal `repair` path recursion into `resume`
                // already runs.
                let _ = self.resume(child);
                // The part `repair` structurally cannot do (this function's own doc):
                // `dangling_last_turn` finds the child's own still-open LAST turn — `self.log`
                // only succeeds if `resume` actually loaded it above (a closed or unknown child
                // answers `Err` there, skipped).
                if let Ok(log) = self.log(child)
                    && let Some(turn) = dangling_last_turn(log)
                {
                    let _ = self.append(
                        child,
                        &[EventDraft {
                            at: Timestamp(now_ms),
                            body: EventBody::Journal(JournalEvent::TurnEnded {
                                turn,
                                reason: TurnEndReason::Interrupted,
                            }),
                        }],
                    );
                }
            }
        }

        result
    }

    /// The in-memory log this process is holding for `session`, if any.
    pub fn log(&self, session: &SessionId) -> Result<&EventLog, StoreError> {
        let loaded = self.loaded(session)?;
        Ok(&loaded.log)
    }

    /// The store's own clock, exposed read-only (Global Constraint 15: `server` may read the
    /// clock only at this seam). permission-modes-plan.md Task 6: `crate::controls::
    /// ControlInbox::classify_mid_turn`'s mid-turn `session/setMode` accept needs to stamp the
    /// `PermissionModeChanged` it appends directly through `shares.store`, with no `&Server`/
    /// `self.clock` of its own to read — every other mid-turn control frame either appends
    /// nothing (`turn/steer`/`turn/interrupt`) or goes through `core`'s own `TurnSink`, which
    /// carries its own clock reference; this is the first mid-turn control frame that appends
    /// directly against the store instead, so it is the first caller of this accessor.
    pub(crate) fn now(&self) -> Timestamp {
        Timestamp(self.clock.now_ms())
    }

    /// Pages events, optionally filtered by `Event::kind()`, starting at `from` and in `Seq`
    /// order — a SQL query against the `events` table, not a scan of the in-memory log
    /// (Fix 1 / Q10 review). `events_kind` is `(session, kind, seq)`: a `kind`-filtered read
    /// is exactly the query it exists to serve, and reading it through an in-memory filter
    /// instead orphaned it. Global Constraint 6 does not forbid this — it forbids
    /// reimplementing the *projection* in SQL (`events::project` stays the only place that
    /// decides what the model sees); its own text says SQL "reconstitutes the log and answers
    /// filtered queries", which is precisely this method.
    ///
    /// Deliberately does NOT require `session` to be in `self.open`: a session that is on
    /// disk but not loaded by this process CAN be answered — that is the design (spec §2.1:
    /// "`events_kind` serves `GetEvents { kinds: [...] }`"; plan: "served by `events_kind`").
    /// A genuinely absent session (no `sessions` row at all) is still `UnknownSession`.
    ///
    /// Deliberately does NOT poison-gate, unlike every other accessor here (`loaded()`). The
    /// poison flag exists because the in-memory log can run ahead of disk after a failed
    /// commit (spec §2.3 point 3 / Q3) — but this method reads disk directly, and disk is
    /// never ahead of itself. There is nothing here for the poison flag to protect against.
    pub fn get_events(
        &self,
        session: &SessionId,
        from: Seq,
        limit: u32,
        kinds: Option<&[String]>,
    ) -> Result<Vec<Event>, StoreError> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
            params![session.as_str()],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(StoreError::UnknownSession(session.clone()));
        }

        // `Some(&[])` matches the prior in-memory-filter semantics: an explicit empty kind
        // list matches nothing, so there is no query worth running.
        if let Some(kinds) = kinds
            && kinds.is_empty()
        {
            return Ok(Vec::new());
        }

        let mut values: Vec<Value> = vec![
            Value::Text(session.as_str().to_string()),
            Value::Integer(from.0 as i64),
        ];
        let mut sql =
            String::from("SELECT seq, at, body FROM events WHERE session = ?1 AND seq >= ?2");
        if let Some(kinds) = kinds {
            // The `kind IN (...)` probe against a fixed `session` is what `events_kind`
            // exists to serve.
            let start = values.len() + 1;
            let placeholders: Vec<String> = (0..kinds.len())
                .map(|i| format!("?{}", start + i))
                .collect();
            sql.push_str(&format!(" AND kind IN ({})", placeholders.join(", ")));
            values.extend(kinds.iter().map(|k| Value::Text(k.clone())));
        }
        let limit_placeholder = values.len() + 1;
        sql.push_str(&format!(" ORDER BY seq LIMIT ?{limit_placeholder}"));
        values.push(Value::Integer(i64::from(limit)));

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), |row| {
            let seq: i64 = row.get(0)?;
            let at: i64 = row.get(1)?;
            let body: String = row.get(2)?;
            Ok((seq as u64, at as u64, body))
        })?;

        let mut events = Vec::new();
        for row in rows {
            let (seq, at, body_json) = row?;
            events.push(hephaestus_events::row_to_event(
                seq,
                session.as_str(),
                at,
                &body_json,
            )?);
        }
        Ok(events)
    }

    /// Walks `session`'s human-origin `UserMessage`s in `Seq` order, hands each one's content to
    /// `pick`, and returns the first `Some` it answers — `None` if `pick` accepts none, which
    /// covers a session with no human message yet (always true right after `session/create`)
    /// and one this store has never heard of, folded into the same honest `None`. This is the
    /// read behind `SessionSummary.title` (ui-mac-native-plan.md T1, docs/design/server-crate.md
    /// §5.5): `dispatch.rs`'s `title_for` passes `title::session_title` as `pick`, so the title
    /// comes from the first human prompt that has any text, and an image-only first prompt does
    /// not leave the session untitled forever.
    ///
    /// Vocabulary-blind by design, the way `SessionStore` is config-blind: it knows which rows
    /// are human prompts and when to stop, and nothing about titles — what counts as usable is
    /// `pick`'s call, so the title rule lives in `title.rs` alone. It is also lazy: rows are
    /// stepped and decoded one at a time and the walk ends at the first `Some`, so the usual
    /// case (the first human prompt has text) reads ONE row. The worst case, a session with no
    /// usable prompt, reads every `user_message` row it has — a count of user messages, not of
    /// events.
    ///
    /// What the index does. `INDEXED BY events_kind` (`schema.rs`: `CREATE INDEX events_kind ON
    /// events(session, kind, seq)`) makes SQLite probe `session = ?1 AND kind = 'user_message'`
    /// and read the matches already in `seq` order: no other event is visited and nothing is
    /// sorted. It does NOT serve the `json_extract(body, '$.surface.origin')` filter — `body`
    /// is not in the index — so that runs per `user_message` row, after the row is fetched. The
    /// hint is there because nothing in this crate runs `ANALYZE`: with no `sqlite_stat1`,
    /// SQLite plans `session = ?1` off the primary key and walks the session's events from seq
    /// 0, checking `kind` on each (batch-A review, 3k events: 0.09 ms that way, 0.01 ms through
    /// the index) — a full scan per `session/list` row for a session with no human message.
    /// The hint also makes the index required: if `events_kind` is dropped or reshaped,
    /// `prepare` fails ("no such index" / "no query solution") instead of silently going back
    /// to that scan.
    ///
    /// Filtering on origin, not just kind, is required: turn 0 can carry a skill-catalog
    /// `UserMessage` (`UserOrigin::Skill`) appended BEFORE the human's own (`dispatch.rs`'s
    /// skill injection) — taking the first `user_message` row would return the skill prelude's
    /// content instead. `json_extract` follows the same SQL-reads-JSON precedent `schema.rs`'s
    /// `metrics` view already sets, rather than inventing a second one: `EventBody` is
    /// externally tagged (`event.rs`'s own doc), so a `UserMessage`'s `body` column is shaped
    /// `{"surface": {"type": "user_message", ..., "origin": "human", ...}}`.
    ///
    /// Deliberately does NOT require `session` to be in `self.open` — see `get_events`'s own
    /// doc immediately above for why that is safe here too: this reads disk directly through
    /// `self.conn`, never `self.open`'s in-memory log, so there is nothing for the poison flag
    /// to protect against and no load is triggered. Called from `dispatch.rs`'s `title_for` —
    /// an ordinary `SessionStore` read like every other method on this type, so it is NOT a new
    /// entry on CLAUDE.md's "Server and client" dispatch-thread IO list, which enumerates
    /// child-process/network IO on the dispatch thread, not the SQLite reads dispatch already
    /// performs synchronously through this store on every request.
    pub fn find_human_message<T>(
        &self,
        session: &SessionId,
        mut pick: impl FnMut(Vec<ContentBlock>) -> Option<T>,
    ) -> Result<Option<T>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, at, body FROM events INDEXED BY events_kind \
             WHERE session = ?1 AND kind = 'user_message' \
               AND json_extract(body, '$.surface.origin') = 'human' \
             ORDER BY seq",
        )?;
        let rows = stmt.query_map(params![session.as_str()], |row| {
            let seq: i64 = row.get(0)?;
            let at: i64 = row.get(1)?;
            let body: String = row.get(2)?;
            Ok((seq as u64, at as u64, body))
        })?;
        for row in rows {
            let (seq, at, body_json) = row?;
            let event = hephaestus_events::row_to_event(seq, session.as_str(), at, &body_json)?;
            if let EventBody::Surface(SurfaceEvent::UserMessage(message)) = event.body
                && let Some(found) = pick(message.content)
            {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    /// Read only human messages and captured paths, including for unopened sessions.
    pub(crate) fn search_sessions(
        &self,
        query: &str,
        sessions: &[SessionId],
    ) -> Result<Vec<(SessionId, String, String)>, StoreError> {
        let needle = query.trim().to_lowercase();
        let excerpt = |s: &str| {
            let pos = s.to_lowercase().find(&needle)?;
            // Lowercasing can change UTF-8 length. Map the offset back before slicing.
            let mut bytes = 0;
            let at = s
                .chars()
                .take_while(|c| {
                    if bytes >= pos {
                        return false;
                    }
                    bytes += c.to_lowercase().map(char::len_utf8).sum::<usize>();
                    true
                })
                .count();
            let skip = at.saturating_sub(42);
            let mut chars = s.chars().skip(skip);
            let mut snippet = if skip > 0 {
                String::from("…")
            } else {
                String::new()
            };
            snippet.extend(chars.by_ref().take(100 + needle.chars().count()));
            if chars.next().is_some() {
                snippet.push('…');
            }
            Some(snippet)
        };
        let mut paths = self.conn.prepare(
            "SELECT json_extract(f.value, '$.path'), json_extract(f.value, '$.previous_path')
             FROM events AS e INDEXED BY events_kind, json_each(e.body, '$.journal.files') AS f
             WHERE e.session = ?1 AND e.kind = 'workspace_snapshotted' ORDER BY e.seq DESC",
        )?;
        let mut results = Vec::new();
        for session in sessions {
            // If the user supplied a file name, show its actual changed path even
            // when the prompt mentioned it too. For prose, prefer the prompt.
            let prompt = self.find_human_message(session, |blocks| {
                blocks.into_iter().find_map(|block| match block {
                    ContentBlock::Text { text } => excerpt(&text),
                    _ => None,
                })
            })?;
            let mut file = None;
            if prompt.is_none() || needle.contains(['/', '.']) {
                let mut rows = paths.query(params![session.as_str()])?;
                'paths: while let Some(row) = rows.next()? {
                    for index in 0..=1 {
                        let Some(path) = row.get::<_, Option<String>>(index)? else {
                            continue;
                        };
                        if let Some(text) = excerpt(&path) {
                            let lower = path.to_lowercase();
                            if lower == needle || lower.rsplit('/').next() == Some(needle.as_str())
                            {
                                file = Some(text);
                                break 'paths;
                            }
                            if file.is_none() && prompt.is_none() {
                                file = Some(text);
                            }
                        }
                    }
                }
            }
            if let Some(text) = file {
                results.push((session.clone(), "path".into(), text));
            } else if let Some(text) = prompt {
                results.push((session.clone(), "prompt".into(), text));
            }
        }
        Ok(results)
    }

    /// Resolves specific seqs against the loaded log — provenance, `source_deltas`,
    /// `SteeringDrained.into`. Uses `EventLog::get`. A `Seq` with nothing at that position is
    /// omitted rather than erred: every caller in this design derives `seqs` from provenance
    /// already read out of the same log, so a miss here would be a caller bug, not a
    /// user-facing condition this task's `StoreError` vocabulary has a variant for.
    ///
    /// Fix 6 (contract, not a bug here): because a miss is silently dropped rather than
    /// erred, the caller — the dispatch layer — MUST diff the `seqs` it requested against the
    /// events actually returned and surface any miss itself. This silent-drop behavior is a
    /// deliberate, adjudicated contract of *this* layer, not an oversight for a future
    /// `StoreError` variant to duplicate.
    pub fn get_events_by_seq(
        &self,
        session: &SessionId,
        seqs: &[Seq],
    ) -> Result<Vec<Event>, StoreError> {
        let loaded = self.loaded(session)?;
        Ok(seqs
            .iter()
            .filter_map(|&seq| loaded.log.get(seq).cloned())
            .collect())
    }

    /// The model-visible projection of a session's log. The only way to obtain a
    /// `ModelContext` is `events::project` (Global Constraint 4) — dispatch converts it to
    /// `ContextView` at the wire edge, not here.
    pub fn context(&self, session: &SessionId) -> Result<ModelContext, StoreError> {
        let loaded = self.loaded(session)?;
        Ok(hephaestus_events::project(&loaded.log))
    }

    /// The narrowed projection compaction's tier 2 shapes its summarization request from
    /// (compaction.md §4.5, compaction-plan.md Task 7). Calls `events::project_for_summary` —
    /// the second and only other way to obtain a `ModelContext` (Global Constraint 20) — never
    /// a raw event read, exactly like [`Self::context`] above.
    pub fn summary_context(
        &self,
        session: &SessionId,
        range: SurfaceRange,
        prompt: SystemPrompt,
    ) -> Result<ModelContext, StoreError> {
        let loaded = self.loaded(session)?;
        Ok(hephaestus_events::project_for_summary(
            &loaded.log,
            range,
            prompt,
        ))
    }

    /// Exports a session's log as JSONL (docs/design.md 3.1) and returns the number of events
    /// written. `events::write_jsonl`'s `io::Result` maps to `StoreError::Io`, preserving the
    /// `ErrorKind` so dispatch can carry it in `detail` rather than flattening it to a string.
    ///
    /// **Task 17, Ruling B5: a blob prologue precedes the events, in the SAME file.** Every
    /// blob `loaded.log` references (`EventLog::referenced_blobs`) is written first, one
    /// `{"blob": {...}}` line per hash, sorted by hash (that method's own `BTreeSet`) so two
    /// exports of the same session are byte-identical (Global Constraint 16). A session with no
    /// images writes zero prologue lines — byte-identical to `write_jsonl`'s own untouched
    /// output, so every existing `jq` recipe over an export still reads. `write_jsonl` itself
    /// stays exactly as it was; only this function's own body changed.
    pub fn export_jsonl(&self, session: &SessionId, path: &Path) -> Result<u64, StoreError> {
        let loaded = self.loaded(session)?;
        let mut file = std::fs::File::create(path).map_err(StoreError::Io)?;
        self.write_blob_prologue(&loaded.log, &mut file)?;
        hephaestus_events::write_jsonl(&loaded.log, &mut file).map_err(StoreError::Io)?;
        Ok(loaded.log.len() as u64)
    }

    /// The blob-prologue half of [`Self::export_jsonl`], split out only so that method's own
    /// doc stays about the export as a whole. See its doc for the ordering/determinism
    /// rationale; the only thing added here is the one failure mode unique to writing bytes
    /// this layer already has in the `blobs` table: a hash `loaded.log` references but this
    /// store has no row for. `blobs` is append-only (Global Constraint 3) and every reference
    /// is put via `blob/put` before it can ever reach the log (Global Constraint 6, the
    /// `Blobs`-capability gate), so this should be unreachable outside a hand-edited database —
    /// `StoreError::Inconsistent` names it rather than silently writing a short prologue.
    fn write_blob_prologue<W: Write>(&self, log: &EventLog, w: &mut W) -> Result<(), StoreError> {
        for hash in log.referenced_blobs() {
            let blob = self
                .get_blob(&hash)?
                .ok_or_else(|| StoreError::Inconsistent {
                    session: log.session().clone(),
                    detail: format!(
                        "log references blob {} which is not in the blobs table (blobs are \
                     append-only and never deleted — this should be unreachable)",
                        hash.as_str()
                    ),
                })?;
            let line = serde_json::json!({
                "blob": {
                    "hash": hash.as_str(),
                    "mime": blob.mime,
                    "width": blob.width,
                    "height": blob.height,
                    "size": blob.size,
                    "data": base64::engine::general_purpose::STANDARD.encode(&blob.bytes),
                }
            });
            serde_json::to_string(&line)
                .map_err(|e| {
                    StoreError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                })
                .and_then(|text| {
                    w.write_all(text.as_bytes()).map_err(StoreError::Io)?;
                    w.write_all(b"\n").map_err(StoreError::Io)
                })?;
        }
        Ok(())
    }

    /// Stores one blob's bytes and metadata (Task 12, spec §2.3). Pure SQL — the probe and the
    /// hash are the CALLER's (`blob::probe`/`blob::content_address`, Task 13), so this layer
    /// has no image knowledge at all. `INSERT OR IGNORE` makes re-putting bytes already stored
    /// under the same hash `Ok` with no second row and no error: dedup is silent and is the
    /// whole point of a content address (spec §2.4's refusal table).
    pub fn put_blob(
        &mut self,
        hash: &BlobHash,
        mime: &str,
        width: u32,
        height: u32,
        bytes: &[u8],
    ) -> Result<(), StoreError> {
        let now_ms = self.clock.now_ms();
        self.conn.execute(
            "INSERT OR IGNORE INTO blobs (hash, mime, width, height, size, bytes, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                hash.as_str(),
                mime,
                width,
                height,
                bytes.len() as i64,
                bytes,
                now_ms as i64,
            ],
        )?;
        Ok(())
    }

    /// Reads one stored blob's metadata and bytes back, or `None` if `hash` names no row.
    pub fn get_blob(&self, hash: &BlobHash) -> Result<Option<StoredBlob>, StoreError> {
        let result = self.conn.query_row(
            "SELECT mime, width, height, size, bytes FROM blobs WHERE hash = ?1",
            params![hash.as_str()],
            |row| {
                let width: i64 = row.get(1)?;
                let height: i64 = row.get(2)?;
                let size: i64 = row.get(3)?;
                Ok(StoredBlob {
                    mime: row.get(0)?,
                    width: width as u32,
                    height: height as u32,
                    size: size as u64,
                    bytes: row.get(4)?,
                })
            },
        );
        match result {
            Ok(blob) => Ok(Some(blob)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(StoreError::Sqlite(e)),
        }
    }

    /// Resolves `hash` to base64, for [`BlobSource::get`]. `Err` and "no such row" both become
    /// `None`: the trait's flat `Option` return gives shaping nowhere else to put a distinct
    /// storage failure, and either way the honest answer at this seam is the same — shaping
    /// counts it as `image_dropped_unresolved` and moves on (protocol-amendments-gui.md §2.6).
    fn resolve_blob_base64(&self, hash: &BlobHash) -> Option<BlobBytes> {
        let blob = self.get_blob(hash).ok()??;
        Some(BlobBytes(
            base64::engine::general_purpose::STANDARD.encode(&blob.bytes),
        ))
    }

    /// Whether `hash` names a stored blob, without reading its bytes.
    pub fn has_blob(&self, hash: &BlobHash) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM blobs WHERE hash = ?1)",
            params![hash.as_str()],
            |row| row.get(0),
        )?)
    }

    /// Shared lookup behind every read-only session accessor that needs the session loaded:
    /// the residency split (spec §5.3 — `NotLoaded` vs. genuinely-absent `UnknownSession`),
    /// then poisoned (Global Constraint 5 — a store whose in-memory state may be ahead of disk
    /// refuses further use, reads included, until `load` reloads and converges).
    fn loaded(&self, session: &SessionId) -> Result<&LoadedSession, StoreError> {
        let loaded = match self.open.get(session) {
            Some(loaded) => loaded,
            None => return Err(self.residency_error(session)?),
        };
        if let Some(detail) = &loaded.poison {
            return Err(already_poisoned(session, detail));
        }
        Ok(loaded)
    }

    /// Distinguishes a session that is on disk but not resident (`NotLoaded`) from one that
    /// genuinely does not exist (`UnknownSession`) — the residency split spec §5.3 requires.
    /// `Unknown` would be a lie about a session `session/list` might just have returned, and
    /// would push a client into a speculative `session/resume` — which runs crash recovery, so
    /// a client auto-retrying a READ on `Unknown` would mutate the log it is trying to read.
    fn residency_error(&self, session: &SessionId) -> Result<StoreError, StoreError> {
        let exists: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
            params![session.as_str()],
            |row| row.get(0),
        )?;
        Ok(if exists {
            StoreError::NotLoaded(session.clone())
        } else {
            StoreError::UnknownSession(session.clone())
        })
    }
}

/// `server::SessionStore` is the one implementor named by Ruling B6
/// (protocol-amendments-gui.md §2.6): the bytes a `ContentBlock::Image` addresses live in this
/// crate's own `blobs` table, and nowhere `events` or `providers` may reach directly.
impl BlobSource for SessionStore {
    fn get(&self, hash: &BlobHash) -> Option<BlobBytes> {
        self.resolve_blob_base64(hash)
    }
}

#[cfg(test)]
impl SessionStore {
    /// Test-only escape hatch: the raw connection, so a cross-module test (`dispatch`'s
    /// `poisoned_error_carries_the_cause_on_the_wire`) can force a commit to fail via `PRAGMA
    /// query_only = ON` — the same technique `store::tests::close_session_poisoning_requires_reload`
    /// uses in-module.
    pub(crate) fn conn_for_test(&self) -> &Connection {
        &self.conn
    }
}

/// Minimal `tempfile`-free tempdir: a process- and call-unique directory under
/// `std::env::temp_dir()`. No `tempfile` dependency — this crate's dependency list is fixed by
/// the plan (Global Constraint 9).
///
/// Unique via `std::process::id()` PLUS a monotonic per-process `AtomicU64` counter PLUS a
/// wall-clock nanosecond timestamp — all three, not any one alone. The counter alone handles
/// two calls in the same process landing in the same nanosecond (observed as a real flake under
/// a parallel `cargo test` run: two tests racing to create a tempdir at the same instant
/// collided on the same path) — but it resets to `0` every process, so it does nothing against
/// a *different* process reusing a recycled PID and finding a stale directory an earlier,
/// unrelated run left behind at the same `hephaestus-server-test-<pid>-0` path (`create_dir_all`
/// on an existing directory succeeds silently, so this was a real, if rare, collision — not
/// hypothetical). The nanosecond component closes that: two processes reusing the same PID
/// still need the same nanosecond to collide, which the counter's per-process guarantee cannot
/// provide on its own. `pub(crate)` so every module's tests share one definition (`store`,
/// `dispatch`) instead of drifting ad-hoc copies.
#[cfg(test)]
pub(crate) fn temp_db_path() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is set before the Unix epoch")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "hephaestus-server-test-{}-{}-{}",
        std::process::id(),
        nanos,
        counter
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("session.db")
}

#[cfg(test)]
mod tests {
    use hephaestus_events::{
        AssistantMessage, ContentBlock, Lane, LatencyPhase, MetricSample, Preamble, StepId,
        StopReason, SurfaceEvent, SurfaceKey, SystemPrompt, ToolCallId, ToolCallRef, ToolOutcome,
        ToolResult, TurnEndReason, TurnId, TurnTrigger, UserMessage, UserOrigin,
    };

    use super::*;

    fn open_memory_store(start_ms: u64) -> SessionStore {
        SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(start_ms))).unwrap()
    }

    // `temp_db_path` (process id + an atomic counter, not wall-clock nanoseconds — see its
    // definition above `mod tests`) is brought in via `use super::*;`.

    // ---- `EventDraft` builders shared by the append/load tests below ----

    fn preamble_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![],
            })),
        }
    }

    fn turn_started_draft(at: u64, turn: u32) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(turn),
                trigger: TurnTrigger::UserInput,
            }),
        }
    }

    fn step_started_draft(at: u64, step: StepId) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::StepStarted { step }),
        }
    }

    fn turn_ended_draft(at: u64, turn: u32, reason: TurnEndReason) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::TurnEnded {
                turn: TurnId(turn),
                reason,
            }),
        }
    }

    // concurrent-turns-plan.md Task 5's own fixture: a `ChildSpawned` naming `child`, with no
    // matching `ChildSettled` — `SessionStore::resume`'s doc has the full rationale for why this
    // needs no `ToolCallDispatched`/`AssistantMessage` around it to be a legal append (`events`
    // imposes no structural rule over this pair — `crate::recovery::unpaired_children`'s own
    // doc).
    fn child_spawned_draft(at: u64, child: &SessionId) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::ChildSpawned {
                child: child.clone(),
                call: ToolCallId::new("task-1"),
            }),
        }
    }

    fn user_message_draft(at: u64, step: StepId, slot: u16) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step,
                slot,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("hi")],
            })),
        }
    }

    /// A `UserMessage` carrying one `ContentBlock::Image`, for Task 17's export/import tests.
    fn image_user_message_draft(
        at: u64,
        step: StepId,
        hash: BlobHash,
        mime: String,
        width: u32,
        height: u32,
    ) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step,
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::Image {
                    hash,
                    mime,
                    width,
                    height,
                }],
            })),
        }
    }

    /// A minimal, `blob::probe`-recognisable 1x1 PNG (signature + a complete 13-byte IHDR
    /// declaring width=height=1; `probe_png` never reads past IHDR, so the CRC that would
    /// normally follow is omitted, exactly as that function's own doc explains a CRC guards
    /// against bit-rot, not a crafted input). `seed` is appended as trailing bytes purely so
    /// distinct calls hash to distinct `BlobHash`es — Task 17's determinism test needs several.
    fn one_pixel_png(seed: &str) -> Vec<u8> {
        let mut bytes = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, // signature
            0x00, 0x00, 0x00, 0x0d, // IHDR chunk length: 13
            0x49, 0x48, 0x44, 0x52, // "IHDR"
            0x00, 0x00, 0x00, 0x01, // width = 1
            0x00, 0x00, 0x00, 0x01, // height = 1
            0x08, 0x00, 0x00, 0x00,
            0x00, // bit depth, color type, compression, filter, interlace
        ];
        bytes.extend_from_slice(seed.as_bytes());
        bytes
    }

    fn tool_call_ref(id: &str, slot: u16) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot,
            name: "read".to_string(),
            args: serde_json::json!({}),
        }
    }

    fn assistant_message_draft(at: u64, step: StepId, calls: Vec<ToolCallRef>) -> EventDraft {
        let stop_reason = if calls.is_empty() {
            StopReason::EndTurn
        } else {
            StopReason::ToolUse
        };
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step,
                content: vec![ContentBlock::text("ok")],
                calls,
                stop_reason,
                source_deltas: vec![],
            })),
        }
    }

    fn dispatch_draft(at: u64, call: &str, step: StepId, slot: u16) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: ToolCallId::new(call),
                step,
                slot,
                name: "read".to_string(),
                args: serde_json::json!({}),
            }),
        }
    }

    fn tool_result_draft(at: u64, call: &str, step: StepId, slot: u16) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new(call),
                step,
                slot,
                outcome: ToolOutcome::Ok { content: vec![] },
            })),
        }
    }

    fn metric_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::Metric {
                sample: MetricSample::Latency {
                    phase: LatencyPhase::Request,
                    ms: 1,
                },
            }),
        }
    }

    #[test]
    fn open_creates_the_schema() {
        let store = open_memory_store(0);

        let mut stmt = store
            .conn
            .prepare("SELECT type, name FROM sqlite_master ORDER BY type, name")
            .unwrap();
        let names: Vec<(String, String)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();

        for expected in [
            ("table", "meta"),
            ("table", "sessions"),
            ("table", "events"),
            ("index", "events_surface"),
            ("index", "events_kind"),
            ("view", "metrics"),
        ] {
            let (kind, name) = expected;
            assert!(
                names.iter().any(|(k, n)| k == kind && n == name),
                "missing {kind} {name} in sqlite_master: {names:?}"
            );
        }
    }

    #[test]
    fn open_is_idempotent() {
        let path = temp_db_path();

        {
            let _store = SessionStore::open(&path, Box::new(FixedClock::new(0))).unwrap();
        }
        let store = SessionStore::open(&path, Box::new(FixedClock::new(0))).unwrap();

        let count: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM meta WHERE key = 'db_schema_version'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    /// Task 12 test 1 (a): a brand-new database, opened with this build, records
    /// `DB_SCHEMA_VERSION` 2 — the `blobs` table and `sessions.hidden_at` bump (1 -> 2).
    #[test]
    fn a_fresh_database_opens_at_db_schema_version_2() {
        let path = temp_db_path();
        let store = SessionStore::open(&path, Box::new(FixedClock::new(0))).unwrap();

        let found: String = store
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'db_schema_version'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(found, "2");
        assert_eq!(schema::DB_SCHEMA_VERSION, 2);
    }

    /// Task 12 test 1 (b): a database created by a build that only knew `DB_SCHEMA_VERSION` 1
    /// (no `blobs` table, no `hidden_at` column) is refused wholesale by this build, not
    /// migrated — pre-1.0 has no migrations (docs/design.md 4.5).
    #[test]
    fn a_version_1_database_is_refused_wholesale() {
        let path = temp_db_path();

        {
            let store = SessionStore::open(&path, Box::new(FixedClock::new(0))).unwrap();
            store
                .conn
                .execute(
                    "UPDATE meta SET value = '1' WHERE key = 'db_schema_version'",
                    [],
                )
                .unwrap();
        }

        let err = match SessionStore::open(&path, Box::new(FixedClock::new(0))) {
            Err(e) => e,
            Ok(_) => panic!("expected DbSchemaVersion, got Ok"),
        };
        match err {
            StoreError::DbSchemaVersion { found, expected } => {
                assert_eq!(found, 1);
                assert_eq!(expected, 2);
            }
            other => panic!("expected DbSchemaVersion, got {other:?}"),
        }
    }

    #[test]
    fn db_schema_version_mismatch_is_refused() {
        let path = temp_db_path();

        {
            let store = SessionStore::open(&path, Box::new(FixedClock::new(0))).unwrap();
            store
                .conn
                .execute(
                    "UPDATE meta SET value = '99' WHERE key = 'db_schema_version'",
                    [],
                )
                .unwrap();
        }

        // `SessionStore` is intentionally not `Debug` (it owns a `Box<dyn Clock>`), so
        // `unwrap_err` isn't available here — match directly instead.
        let err = match SessionStore::open(&path, Box::new(FixedClock::new(0))) {
            Err(e) => e,
            Ok(_) => panic!("expected DbSchemaVersion, got Ok"),
        };
        match err {
            StoreError::DbSchemaVersion { found, expected } => {
                assert_eq!(found, 99);
                assert_eq!(expected, schema::DB_SCHEMA_VERSION);
            }
            other => panic!("expected DbSchemaVersion, got {other:?}"),
        }
    }

    #[test]
    fn strict_tables_reject_bad_types() {
        let store = open_memory_store(0);
        store
            .conn
            .execute(
                "INSERT INTO sessions (id, cwd, model, schema_version, created_at, updated_at, next_seq)
                 VALUES ('s1', '/repo', 'claude', 0, 0, 0, 0)",
                [],
            )
            .unwrap();

        let err = store
            .conn
            .execute(
                "INSERT INTO events (session, seq, at, kind, surface, body) \
                 VALUES ('s1', 'not-an-integer', 0, 'k', 0, '{}')",
                [],
            )
            .unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("seq"),
            "expected a STRICT type-mismatch error naming `seq`, got: {err}"
        );
    }

    #[test]
    fn team_receipts_survive_reopen_and_do_not_trust_the_activity_view() {
        use hephaestus_protocol::{TeamLink, TeamMode, TeamStats, TeamStep, TurnProgress};
        let path = temp_db_path();
        let open = || SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        let mut store = open();
        let (owner, _) = store.create_session("/repo", "model", None, None).unwrap();
        let (other, _) = store.create_session("/repo", "model", None, None).unwrap();
        store
            .append(
                &owner,
                &[
                    preamble_draft(1),
                    turn_started_draft(2, 0),
                    step_started_draft(3, StepId::new(0, 0)),
                    user_message_draft(4, StepId::new(0, 0), 0),
                ],
            )
            .unwrap();
        let link = TeamLink {
            turn: 0,
            resume: true,
        };
        let progress = |report: Option<String>| TurnProgress::Team {
            mode: TeamMode::Swarm,
            steps: vec![TeamStep {
                stats: Some(TeamStats {
                    limits: Default::default(),
                    calls: 1,
                    tools: 0,
                    tokens: None,
                    active_ms: 0,
                    waiting: false,
                    blocked: None,
                    continuation: None,
                }),
                work: None,
                member: "analyst".into(),
                phase: "work".into(),
                report,
                sent: vec![],
            }],
        };
        store
            .observe_team(&owner, TurnId(0), &progress(None))
            .unwrap();
        assert!(
            store
                .team_checkpoint(&owner, link)
                .unwrap()
                .unwrap()
                .steps
                .is_empty()
        );
        store
            .observe_team(&owner, TurnId(0), &progress(Some("accepted".into())))
            .unwrap();
        store
            .observe_team(&owner, TurnId(0), &progress(Some("new UI text".into())))
            .unwrap();
        drop(store);
        let store = open();
        let saved = store.team_checkpoint(&owner, link).unwrap().unwrap();
        assert_eq!(saved.goal, "hi");
        assert_eq!(saved.steps.len(), 1);
        assert_eq!(saved.steps[0].report.as_deref(), Some("accepted"));
        assert!(saved.validate(TeamMode::Swarm, None).is_ok());
        assert!(saved.validate(TeamMode::Hybrid, None).is_err());
        assert!(
            saved
                .validate(TeamMode::Swarm, Some(hephaestus_protocol::TeamAccess::Edit))
                .is_err()
        );
        assert!(store.team_checkpoint(&other, link).unwrap().is_none());
    }

    #[test]
    fn team_activity_pages_survive_reopen_and_respect_hidden_sessions() {
        use hephaestus_protocol::{TeamMode, TeamRunStatus, TeamStep, TurnProgress};
        let path = temp_db_path();
        let open = || SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        let mut store = open();
        assert!(
            store
                .team_activity(None, false, |_, _| false)
                .unwrap()
                .0
                .is_empty()
        );
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store.append(&session, &[preamble_draft(2)]).unwrap();
        for turn in 0..5 {
            let progress = |report| TurnProgress::Team {
                mode: TeamMode::Swarm,
                steps: vec![TeamStep {
                    stats: None,
                    work: None,
                    member: "reviewer".into(),
                    phase: "work".into(),
                    report,
                    sent: vec![("analyst".into(), "Check the units".into())],
                }],
            };
            store
                .append(&session, &[turn_started_draft(3, turn)])
                .unwrap();
            store
                .observe_team(&session, TurnId(turn), &progress(None))
                .unwrap();
            assert_eq!(
                store
                    .team_activity(None, false, |s, t| s == &session && t == TurnId(turn))
                    .unwrap()
                    .0[0]
                    .status,
                TeamRunStatus::Running
            );
            store
                .observe_team(
                    &session,
                    TurnId(turn),
                    &progress(Some(format!("answer {turn}"))),
                )
                .unwrap();
            let reason = if turn == 4 {
                TurnEndReason::Aborted
            } else {
                TurnEndReason::Completed
            };
            store
                .append(&session, &[turn_ended_draft(4, turn, reason)])
                .unwrap();
        }
        drop(store);
        let mut store = open();
        let (runs, cursor) = store.team_activity(None, false, |_, _| false).unwrap();
        assert_eq!(runs.len(), 4);
        assert_eq!(runs[0].status, TeamRunStatus::Stopped);
        assert_eq!(runs[1].status, TeamRunStatus::Completed);
        assert_eq!(runs[1].steps[0].report.as_deref(), Some("answer 3"));
        assert_eq!(runs[1].steps[0].sent[0].1, "Check the units");
        let (rest, end) = store.team_activity(cursor, false, |_, _| false).unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].turn, TurnId(0));
        assert_eq!(end, None);
        store.hide_session(&session).unwrap();
        assert!(
            store
                .team_activity(None, false, |_, _| false)
                .unwrap()
                .0
                .is_empty()
        );
        assert_eq!(
            store.team_activity(None, true, |_, _| false).unwrap().0,
            runs
        );
        drop(store);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn create_session_is_atomic() {
        let mut store = open_memory_store(1_000);

        let (session, next_seq) = store.create_session("/repo", "claude", None, None).unwrap();
        assert_eq!(next_seq, Seq(1));

        let session_count: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM sessions WHERE id = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(session_count, 1);

        let event_count: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM events WHERE session = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(event_count, 1);

        let kind: String = store
            .conn
            .query_row(
                "SELECT kind FROM events WHERE session = ?1 AND seq = 0",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kind, "session_started");
    }

    #[test]
    fn create_session_records_lineage() {
        let mut store = open_memory_store(1_000);

        let parent = ParentLink {
            session: SessionId::new("parent-session"),
            at: Seq(3),
        };
        let forked_from = ParentLink {
            session: SessionId::new("fork-source"),
            at: Seq(7),
        };

        let (session, _) = store
            .create_session(
                "/repo",
                "claude",
                Some(parent.clone()),
                Some(forked_from.clone()),
            )
            .unwrap();

        let summary = store.session_summary(&session).unwrap();
        assert_eq!(summary.parent, Some(parent));
        assert_eq!(summary.forked_from, Some(forked_from));
    }

    /// Task 1a test 1: fresh session, no turn or step opened yet.
    #[test]
    fn new_session_has_no_last_turn() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        let summary = store.session_summary(&session).unwrap();
        assert_eq!(summary.last_turn, None);
        assert_eq!(summary.last_step, None);
    }

    /// Task 1a test 2: a five-event `say`-shaped batch advances `last_turn`/`last_step`;
    /// a second batch advances them again.
    #[test]
    fn append_advances_last_turn_and_step() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    turn_started_draft(2, 0),
                    step_started_draft(3, StepId::new(0, 0)),
                    user_message_draft(4, StepId::new(0, 0), 0),
                    assistant_message_draft(5, StepId::new(0, 0), vec![]),
                ],
            )
            .unwrap();

        let summary = store.session_summary(&session).unwrap();
        assert_eq!(summary.last_turn, Some(TurnId(0)));
        assert_eq!(summary.last_step, Some(StepId::new(0, 0)));

        store
            .append(
                &session,
                &[
                    turn_started_draft(6, 1),
                    step_started_draft(7, StepId::new(1, 0)),
                    user_message_draft(8, StepId::new(1, 0), 0),
                    assistant_message_draft(9, StepId::new(1, 0), vec![]),
                ],
            )
            .unwrap();

        let summary = store.session_summary(&session).unwrap();
        assert_eq!(summary.last_turn, Some(TurnId(1)));
        assert_eq!(summary.last_step, Some(StepId::new(1, 0)));
    }

    /// Task 1a test 3: `last_turn`/`last_step` survive a reload into a fresh `SessionStore`,
    /// answered by `session/list` WITHOUT loading the session — the case in-memory derivation
    /// could never serve.
    #[test]
    fn last_turn_survives_reload() {
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            store
                .append(
                    &session,
                    &[
                        preamble_draft(1),
                        turn_started_draft(2, 0),
                        step_started_draft(3, StepId::new(0, 0)),
                        user_message_draft(4, StepId::new(0, 0), 0),
                        assistant_message_draft(5, StepId::new(0, 0), vec![]),
                    ],
                )
                .unwrap();
            session
            // `store` drops here — nothing resident in a fresh process.
        };

        let fresh_store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        let sessions = fresh_store
            .list_sessions(10, None, HiddenFilter::Exclude)
            .unwrap();
        let summary = sessions
            .iter()
            .find(|s| s.id == session)
            .expect("session must appear in the unloaded listing");
        assert_eq!(summary.last_turn, Some(TurnId(0)));
        assert_eq!(summary.last_step, Some(StepId::new(0, 0)));
    }

    /// ui-mac-native-plan.md T1: the golden path, and the test that pins `find_human_message`'s
    /// `json_extract(body, '$.surface.origin')` path against REAL `serde_json` output — the
    /// message is appended through the normal `append` path (`user_message_draft`, like every
    /// other append test in this module), not hand-typed as a JSON string, so this proves the
    /// query string actually matches what `EventBody`'s externally-tagged serialization
    /// produces, not a guess at its shape. It also runs the `INDEXED BY events_kind` clause
    /// through `prepare`, which fails outright if that index cannot serve the query.
    #[test]
    fn find_human_message_pins_the_json_path_against_a_real_append() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    turn_started_draft(2, 0),
                    step_started_draft(3, StepId::new(0, 0)),
                    user_message_draft(4, StepId::new(0, 0), 0),
                ],
            )
            .unwrap();

        let content = store
            .find_human_message(&session, Some)
            .unwrap()
            .expect("a human UserMessage was appended");
        assert_eq!(content, vec![ContentBlock::text("hi")]);
    }

    /// Spec test "unloaded session": `find_human_message` reads straight off `self.conn`, not
    /// `self.open` — proven the same way `last_turn_survives_reload` proves it for `last_turn`
    /// immediately above: create and append in one `SessionStore`, drop it, then query a FRESH
    /// store that has never loaded this session at all.
    #[test]
    fn find_human_message_works_for_an_unloaded_session() {
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            store
                .append(
                    &session,
                    &[
                        preamble_draft(1),
                        turn_started_draft(2, 0),
                        step_started_draft(3, StepId::new(0, 0)),
                        user_message_draft(4, StepId::new(0, 0), 0),
                    ],
                )
                .unwrap();
            session
            // `store` drops here — nothing resident in a fresh process.
        };

        let fresh_store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        assert_eq!(
            fresh_store
                .search_sessions("HI", std::slice::from_ref(&session))
                .unwrap(),
            vec![(session.clone(), "prompt".into(), "hi".into())]
        );
        let content = fresh_store
            .find_human_message(&session, Some)
            .unwrap()
            .expect("a human UserMessage was appended");
        assert_eq!(content, vec![ContentBlock::text("hi")]);
    }

    /// Spec test: a skill-catalog/expansion `UserMessage` (`UserOrigin::Skill`) can precede the
    /// human's own in turn 0's Prelude lane (`dispatch.rs`'s skill-catalog injection, the shape
    /// proven end to end at `dispatch.rs` ~11893-11932) — `find_human_message` must skip it and
    /// return the human one, not whichever came first by `seq`.
    #[test]
    fn find_human_message_skips_a_skill_prelude_before_the_human_message() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    turn_started_draft(2, 0),
                    step_started_draft(3, StepId::new(0, 0)),
                    EventDraft {
                        at: Timestamp(4),
                        body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                            step: StepId::new(0, 0),
                            slot: 0,
                            origin: UserOrigin::Skill,
                            content: vec![ContentBlock::text("# code-review\n...")],
                        })),
                    },
                    EventDraft {
                        at: Timestamp(5),
                        body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                            step: StepId::new(0, 0),
                            slot: 1,
                            origin: UserOrigin::Human,
                            content: vec![ContentBlock::text("please review")],
                        })),
                    },
                ],
            )
            .unwrap();

        let content = store
            .find_human_message(&session, Some)
            .unwrap()
            .expect("the human message, not the skill prelude");
        assert_eq!(content, vec![ContentBlock::text("please review")]);
    }

    /// Spec test "steer/follow_up only": a session whose only `UserMessage`s are
    /// `Steer`/`FollowUp` origin (no `Human` turn yet) has no title source — the origin filter
    /// in the SQL, not just the `kind = 'user_message'` probe, is what this pins.
    #[test]
    fn find_human_message_is_none_for_steer_and_follow_up_only() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    turn_started_draft(2, 0),
                    step_started_draft(3, StepId::new(0, 0)),
                    EventDraft {
                        at: Timestamp(4),
                        body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                            step: StepId::new(0, 0),
                            slot: 0,
                            origin: UserOrigin::Steer,
                            content: vec![ContentBlock::text("steered in mid-turn")],
                        })),
                    },
                    EventDraft {
                        at: Timestamp(5),
                        body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                            step: StepId::new(0, 0),
                            slot: 1,
                            origin: UserOrigin::FollowUp,
                            content: vec![ContentBlock::text("a follow-up")],
                        })),
                    },
                ],
            )
            .unwrap();

        assert_eq!(store.find_human_message(&session, Some).unwrap(), None);
    }

    /// Review A: an image-only human prompt must not end the walk. `pick` is offered it, finds
    /// no text, answers `None`, and the walk moves on to the next human message. The old
    /// `LIMIT 1` query returned the image-only message and nothing after it, so a session whose
    /// first prompt was a pasted image stayed untitled forever. The `pick` here is the same
    /// "is there a text block" test `title::session_title` applies, written out rather than
    /// called, because this module stays vocabulary-blind and does not know about titles.
    #[test]
    fn find_human_message_skips_an_image_only_first_prompt() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    turn_started_draft(2, 0),
                    step_started_draft(3, StepId::new(0, 0)),
                    image_user_message_draft(
                        4,
                        StepId::new(0, 0),
                        BlobHash::new("a".repeat(64)),
                        "image/png".to_string(),
                        1,
                        1,
                    ),
                    EventDraft {
                        at: Timestamp(5),
                        body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                            step: StepId::new(0, 0),
                            slot: 1,
                            origin: UserOrigin::Human,
                            content: vec![ContentBlock::text("then some words")],
                        })),
                    },
                ],
            )
            .unwrap();

        let mut offered: Vec<Vec<ContentBlock>> = Vec::new();
        let found = store
            .find_human_message(&session, |blocks| {
                offered.push(blocks.clone());
                blocks.into_iter().find_map(|block| match block {
                    ContentBlock::Text { text } => Some(text),
                    ContentBlock::Thinking { .. } | ContentBlock::Image { .. } => None,
                })
            })
            .unwrap();

        assert_eq!(found.as_deref(), Some("then some words"));
        assert_eq!(
            offered.len(),
            2,
            "the image-only prompt is offered first and declined, then the text one: {offered:?}"
        );
        assert!(
            matches!(offered[0].as_slice(), [ContentBlock::Image { .. }]),
            "the first offer is the image-only prompt: {offered:?}"
        );
    }

    /// The walk is lazy: it ends at the first `Some` instead of decoding every human message.
    /// A `pick` that counts its calls and accepts everything must be called exactly once, with
    /// the FIRST human message, though a second one is on disk behind it.
    #[test]
    fn find_human_message_stops_at_the_first_match() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    turn_started_draft(2, 0),
                    step_started_draft(3, StepId::new(0, 0)),
                    user_message_draft(4, StepId::new(0, 0), 0),
                    EventDraft {
                        at: Timestamp(5),
                        body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                            step: StepId::new(0, 0),
                            slot: 1,
                            origin: UserOrigin::Human,
                            content: vec![ContentBlock::text("a second human prompt")],
                        })),
                    },
                ],
            )
            .unwrap();

        let mut calls = 0;
        let content = store
            .find_human_message(&session, |blocks| {
                calls += 1;
                Some(blocks)
            })
            .unwrap();

        assert_eq!(
            calls, 1,
            "pick must not be called again once it has accepted a message"
        );
        assert_eq!(content, Some(vec![ContentBlock::text("hi")]));
    }

    /// Task 1a test 4: a corrupted `sessions.last_turn` is detected on `load`.
    #[test]
    fn load_detects_last_turn_drift() {
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            store
                .append(&session, &[preamble_draft(1), turn_started_draft(2, 0)])
                .unwrap();
            store
                .conn
                .execute(
                    "UPDATE sessions SET last_turn = 99 WHERE id = ?1",
                    params![session.as_str()],
                )
                .unwrap();
            session
        };

        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        let err = store.load(&session).unwrap_err();
        match err {
            StoreError::Inconsistent { session: s, detail } => {
                assert_eq!(s, session);
                assert!(
                    detail.contains("last_turn"),
                    "expected a last_turn mismatch in {detail:?}"
                );
            }
            other => panic!("expected Inconsistent, got {other:?}"),
        }
    }

    /// Task 1a test 5 — THE test that proves SQL derivation (`MAX(events.turn)`) would have
    /// been wrong: `TurnStarted { turn: 7 }` appended alone, with no surface event to carry
    /// `turn` into the `events` table's indexed column (`events.turn` is populated only for
    /// surface rows — `schema::DDL`'s doc comment). A `MAX(events.turn)` implementation would
    /// see turn 6 (or nothing) here and hand the next client an ordinal already in use.
    #[test]
    fn turn_opened_without_a_surface_event_still_counts() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        // Fold-in: the fixture is a single `TurnStarted { turn: 7 }` — nothing else. No surface
        // event ever appends, so `events.turn` is NULL on every row in this session (per
        // `schema::DDL`'s doc comment, that column is populated only for surface rows). A
        // `MAX(events.turn)` implementation would see NULL here, not 6 — there is no turn 6, or
        // any other turn, anywhere in this session's log.
        store.append(&session, &[turn_started_draft(1, 7)]).unwrap();

        let summary = store.session_summary(&session).unwrap();
        assert_eq!(
            summary.last_turn,
            Some(TurnId(7)),
            "a TurnStarted with no surface event must still advance last_turn"
        );

        // Reload confirms the denormalized column, not just the in-memory path, carries it.
        let path = temp_db_path();
        {
            let mut disk_store =
                SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (disk_session, _) = disk_store
                .create_session("/repo", "claude", None, None)
                .unwrap();
            disk_store
                .append(&disk_session, &[turn_started_draft(1, 7)])
                .unwrap();
            let mut fresh = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
            fresh.load(&disk_session).unwrap();
            let summary = fresh.session_summary(&disk_session).unwrap();
            assert_eq!(summary.last_turn, Some(TurnId(7)));
        }
    }

    /// Task 1a test 6: a half-written lineage pair, and a half-written `last_step_*` pair, are
    /// both rejected as `Inconsistent` rather than fabricating `Seq(0)`/a default `StepId`.
    #[test]
    fn half_written_lineage_is_rejected() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        store
            .conn
            .execute(
                "UPDATE sessions SET parent_session = 'p1', parent_seq = NULL WHERE id = ?1",
                params![session.as_str()],
            )
            .unwrap();
        match store.session_summary(&session).unwrap_err() {
            StoreError::Inconsistent { session: s, detail } => {
                assert_eq!(s, session);
                assert!(
                    detail.contains("parent_session"),
                    "expected a parent_session/parent_seq mismatch in {detail:?}"
                );
            }
            other => panic!("expected Inconsistent, got {other:?}"),
        }

        // Repair the lineage pair, then half-write `last_step_turn`/`last_step_step` instead.
        store
            .conn
            .execute(
                "UPDATE sessions SET parent_session = NULL, parent_seq = NULL, \
                 last_step_turn = 3, last_step_step = NULL WHERE id = ?1",
                params![session.as_str()],
            )
            .unwrap();
        match store.session_summary(&session).unwrap_err() {
            StoreError::Inconsistent { session: s, detail } => {
                assert_eq!(s, session);
                assert!(
                    detail.contains("last_step"),
                    "expected a last_step_turn/last_step_step mismatch in {detail:?}"
                );
            }
            other => panic!("expected Inconsistent, got {other:?}"),
        }
    }

    #[test]
    fn list_sessions_filters_and_limits() {
        let mut store = open_memory_store(1_000);

        let (s1, _) = store
            .create_session("/repo-a", "claude", None, None)
            .unwrap();
        let (s2, _) = store
            .create_session("/repo-b", "claude", None, None)
            .unwrap();
        let (s3, _) = store
            .create_session("/repo-a", "claude", None, None)
            .unwrap();

        let all = store
            .list_sessions(10, None, HiddenFilter::Exclude)
            .unwrap();
        assert_eq!(
            all.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
            vec![s3.clone(), s2.clone(), s1.clone()],
            "expected newest-first ordering"
        );

        let filtered = store
            .list_sessions(10, Some("/repo-a"), HiddenFilter::Exclude)
            .unwrap();
        assert_eq!(
            filtered.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
            vec![s3.clone(), s1.clone()]
        );

        let limited = store.list_sessions(1, None, HiddenFilter::Exclude).unwrap();
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].id, s3);
    }

    /// Task 12 test 6: the hidden predicate lands in the SQL `WHERE`, not filtered out in Rust
    /// after `LIMIT` already ran — 25 sessions, the 10 NEWEST hidden, `limit: 20`. A buggy
    /// "limit first, filter after" implementation would take the 20 newest rows (10 hidden + 10
    /// visible) and then filter to 10 visible under `Exclude`, when the correct answer is all 15
    /// visible sessions that exist.
    #[test]
    fn list_sessions_filters_in_sql_so_limit_counts_the_rows_asked_for() {
        let mut store = open_memory_store(1_000);

        let sessions: Vec<SessionId> = (0..25)
            .map(|_| {
                store
                    .create_session("/repo", "claude", None, None)
                    .unwrap()
                    .0
            })
            .collect();

        // Hide the 10 newest (last created) sessions.
        for session in &sessions[15..25] {
            store.hide_session(session).unwrap();
        }

        let excluded = store
            .list_sessions(20, None, HiddenFilter::Exclude)
            .unwrap();
        assert_eq!(
            excluded.len(),
            15,
            "all 15 visible sessions must come back even though 10 newer rows are hidden"
        );
        let expected_excluded: Vec<SessionId> = sessions[0..15].iter().rev().cloned().collect();
        assert_eq!(
            excluded.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
            expected_excluded
        );

        let included = store
            .list_sessions(20, None, HiddenFilter::Include)
            .unwrap();
        assert_eq!(included.len(), 20, "Include respects the limit over all 25");
        let expected_included: Vec<SessionId> = sessions[5..25].iter().rev().cloned().collect();
        assert_eq!(
            included.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
            expected_included
        );

        let only = store.list_sessions(20, None, HiddenFilter::Only).unwrap();
        assert_eq!(only.len(), 10, "exactly the 10 hidden sessions exist");
        let expected_only: Vec<SessionId> = sessions[15..25].iter().rev().cloned().collect();
        assert_eq!(
            only.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
            expected_only
        );
        assert!(
            only.iter().all(|s| s.hidden),
            "Only must return hidden summaries"
        );
        assert!(
            excluded.iter().all(|s| !s.hidden),
            "Exclude must return visible summaries"
        );
    }

    /// Task 12 test 2: `hide_session` appends exactly one `session_hidden` event and sets
    /// `sessions.hidden_at` — both inside the one transaction `commit_batch` runs.
    #[test]
    fn hide_session_appends_exactly_one_session_hidden_and_sets_hidden_at_in_one_transaction() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        let seq = store.hide_session(&session).unwrap();
        assert_eq!(
            seq,
            Seq(1),
            "hide_session mints the next Seq after session_started"
        );

        let hidden_at: Option<i64> = store
            .conn
            .query_row(
                "SELECT hidden_at FROM sessions WHERE id = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(hidden_at.is_some(), "hidden_at must be set");

        let kinds: Vec<String> = {
            let mut stmt = store
                .conn
                .prepare("SELECT kind FROM events WHERE session = ?1 ORDER BY seq")
                .unwrap();
            stmt.query_map(params![session.as_str()], |row| row.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        assert_eq!(
            kinds,
            vec!["session_started".to_string(), "session_hidden".to_string()],
            "exactly one session_hidden event, and nothing else, must have been appended"
        );

        let summary = store.session_summary(&session).unwrap();
        assert!(summary.hidden);
    }

    /// Finding 2 (review): the test above pins the END STATE of a successful `hide_session`,
    /// but two separate transactions landing back-to-back would leave the exact same end
    /// state — nothing there distinguishes "one transaction" from "two". Pinning atomicity
    /// structurally means making something fail BETWEEN the `INSERT INTO events` and the
    /// `UPDATE sessions` inside `commit_batch`, and checking that the first write did not
    /// survive on its own.
    ///
    /// The sabotage: rename the `sessions` table out from under the live connection. The
    /// `INSERT INTO events` (a different table, untouched by the rename) still succeeds; the
    /// `UPDATE sessions ...` that follows it in the same `commit_batch` call cannot find its
    /// target and fails. If those two statements ever ran in separate transactions, the events
    /// insert would already be committed and would survive the later failure. Because they
    /// share one transaction, the failed `UPDATE` rolls the whole thing back — including the
    /// `INSERT` that, taken alone, already succeeded — and the event never lands either. That
    /// is exactly what this test asserts: a real injection between the two statements, reached
    /// without any new seam, so the `include_str!`-on-`commit_batch` fallback this task allows
    /// as a last resort (the "M1 escape") was not needed.
    #[test]
    fn hide_session_commit_batch_is_one_transaction_not_two() {
        let path = temp_db_path();
        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        let events_before: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM events WHERE session = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();

        // `sessions` is gone; `events` is not. `commit_batch`'s INSERT still succeeds, its
        // UPDATE cannot.
        store
            .conn
            .execute_batch("ALTER TABLE sessions RENAME TO sessions_renamed_away;")
            .unwrap();

        let err = store.hide_session(&session).unwrap_err();
        match err {
            StoreError::Poisoned { session: s, .. } => assert_eq!(s, session),
            other => {
                panic!("expected Poisoned (ahead-of-disk after a failed commit), got {other:?}")
            }
        }

        // Put the table back so we can read what actually landed on disk.
        store
            .conn
            .execute_batch("ALTER TABLE sessions_renamed_away RENAME TO sessions;")
            .unwrap();

        let events_after: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM events WHERE session = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            events_after, events_before,
            "the session_hidden INSERT ran inside the same transaction as the failed UPDATE \
             sessions and must have rolled back with it — a two-transaction implementation \
             would have let it survive on its own"
        );

        let hidden_at: Option<i64> = store
            .conn
            .query_row(
                "SELECT hidden_at FROM sessions WHERE id = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            hidden_at.is_none(),
            "hidden_at must not have been set by the rolled-back transaction either"
        );
    }

    /// Task 12 test 3: the common case — hiding a session that is already closed. `append`'s
    /// closed guard does not apply to `hide_session`, which is a separate narrow mutator.
    #[test]
    fn hide_session_works_on_a_closed_session() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .close_session(&session, SessionEndReason::Closed)
            .unwrap();

        let seq = store.hide_session(&session).unwrap();
        assert_eq!(seq, Seq(2));

        let summary = store.session_summary(&session).unwrap();
        assert!(summary.closed);
        assert!(summary.hidden);
    }

    /// Task 12 test 4 (Ruling C3): both residency directions, and no crash recovery ran.
    #[test]
    fn hide_session_loads_on_demand_and_restores_prior_residency() {
        // Direction 1: already resident (freshly created) stays resident.
        {
            let mut store = open_memory_store(1_000);
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            assert!(store.open.contains_key(&session));

            store.hide_session(&session).unwrap();
            assert!(
                store.open.contains_key(&session),
                "a session already resident before hide_session must still be resident after"
            );
        }

        // Direction 2: not resident is loaded on demand, then evicted again — and loading (not
        // resuming) means crash recovery never runs, so the log gains EXACTLY one event.
        //
        // Finding 3 (review): the fixture below ends mid-turn (no `TurnEnded`) specifically so
        // that `resume` — which runs `repair` — WOULD append something over it. That is proved
        // below, on an independently-built second copy of the exact same fixture (same clock,
        // same steps, so the same session id), BEFORE trusting the "`load` appended nothing but
        // the SessionHidden itself" assertion: without that control, an already-inert fixture
        // would make this test pass regardless of whether `load` or `resume` ran underneath
        // `hide_session`.
        {
            fn build_mid_turn_fixture(path: &Path) -> SessionId {
                let mut store = SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap();
                let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
                // Deliberately NOT just "ends mid-turn": `validate()`'s own `UnclosedTurn`
                // exempts a turn that is the last one in the log (`in_flight_turn_is_not_a_
                // violation`, recovery.rs's own doc comment on `LogViolation::UnclosedTurn`) —
                // an in-flight turn is fine, not something `repair` would ever touch. What
                // DOES survive that exemption is a call dispatched but never resulted
                // (`LogViolation::UnansweredCall`, no such carve-out), which is exactly the
                // structural defect this fixture needs `resume` to find and repair.
                store
                    .append(
                        &session,
                        &[
                            preamble_draft(1),
                            turn_started_draft(2, 0),
                            step_started_draft(3, StepId::new(0, 0)),
                            assistant_message_draft(
                                4,
                                StepId::new(0, 0),
                                vec![tool_call_ref("t1", 0)],
                            ),
                            dispatch_draft(5, "t1", StepId::new(0, 0), 0),
                            // `t1` never answers.
                        ],
                    )
                    .unwrap();
                session
                // dropped: nothing resident in a fresh process
            }

            let path = temp_db_path();
            let session = build_mid_turn_fixture(&path);

            // The discriminating control: an independently-built copy of the identical
            // fixture, run through `resume` instead of `hide_session`, must actually repair
            // something.
            let control_path = temp_db_path();
            let control_session = build_mid_turn_fixture(&control_path);
            assert_eq!(
                control_session, session,
                "both fixtures are built the same way off the same fixed clock — they must \
                 mint the same session id, or this isn't actually the same fixture"
            );
            {
                let mut control_store =
                    SessionStore::open(&control_path, Box::new(FixedClock::new(1_500))).unwrap();
                let (_, actions) = control_store.resume(&control_session).unwrap();
                assert!(
                    !actions.is_empty(),
                    "the fixture must be strong enough for `resume` to actually repair \
                     something (an unclosed turn) — otherwise the assertion below, that `load` \
                     appends nothing beyond the SessionHidden itself, proves nothing"
                );
            }

            let mut fresh_store =
                SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
            assert!(!fresh_store.open.contains_key(&session));

            let event_count_before: i64 = fresh_store
                .conn
                .query_row(
                    "SELECT count(*) FROM events WHERE session = ?1",
                    params![session.as_str()],
                    |row| row.get(0),
                )
                .unwrap();

            fresh_store.hide_session(&session).unwrap();

            assert!(
                !fresh_store.open.contains_key(&session),
                "a session not resident before hide_session must be evicted again after"
            );

            let kinds_after: Vec<String> = {
                let mut stmt = fresh_store
                    .conn
                    .prepare("SELECT kind FROM events WHERE session = ?1 ORDER BY seq")
                    .unwrap();
                stmt.query_map(params![session.as_str()], |row| row.get(0))
                    .unwrap()
                    .map(|r| r.unwrap())
                    .collect()
            };
            assert_eq!(
                kinds_after.len() as i64,
                event_count_before + 1,
                "load (not resume) ran: the log gained exactly one event, the session_hidden \
                 itself — no crash recovery repaired anything"
            );
            assert_eq!(
                kinds_after.last().map(String::as_str),
                Some("session_hidden"),
                "the one event the log gained must be the SessionHidden itself, not a repair \
                 action"
            );
        }
    }

    /// Task 12 test 5: mirrors `double_close_is_rejected` — hiding an already-hidden session
    /// claims no new effect.
    #[test]
    fn hiding_an_already_hidden_session_is_refused() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store.hide_session(&session).unwrap();

        let err = store.hide_session(&session).unwrap_err();
        match err {
            StoreError::SessionHidden(id) => assert_eq!(id, session),
            other => panic!("expected SessionHidden, got {other:?}"),
        }

        let event_count: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM events WHERE session = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            event_count, 2,
            "a rejected second hide must not append a duplicate session_hidden event"
        );
    }

    /// Task 12 test 7 (spec §3.4's soft-delete property): `project()` is journal-blind, so
    /// resuming a hidden session gives bit-identical model-visible context. This is what makes
    /// `session/delete` a soft delete rather than a euphemism.
    #[test]
    fn resuming_a_hidden_session_gives_bit_identical_context() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    turn_started_draft(2, 0),
                    step_started_draft(3, StepId::new(0, 0)),
                    user_message_draft(4, StepId::new(0, 0), 0),
                    assistant_message_draft(5, StepId::new(0, 0), vec![]),
                ],
            )
            .unwrap();

        let context_before = store.context(&session).unwrap();
        store.hide_session(&session).unwrap();
        let (_, _) = store.resume(&session).unwrap();
        let context_after = store.context(&session).unwrap();

        assert_eq!(
            context_before, context_after,
            "SessionHidden is a journal event; project() is journal-blind, so hiding must not \
             change the model-visible context at all"
        );
    }

    /// Task 12 test 8 (a): re-putting bytes already stored under the same hash is `Ok`, same
    /// hash, and mints no second row — dedup is silent.
    #[test]
    fn put_blob_is_idempotent_on_the_same_hash() {
        let mut store = open_memory_store(1_000);
        let hash = BlobHash::new("abc123");
        let bytes = b"pretend-png-bytes";

        store.put_blob(&hash, "image/png", 10, 20, bytes).unwrap();

        let rowid_1: i64 = store
            .conn
            .query_row(
                "SELECT rowid FROM blobs WHERE hash = ?1",
                params![hash.as_str()],
                |row| row.get(0),
            )
            .unwrap();

        // Finding 9 (review): re-putting the same bytes must be a true no-op on the EXISTING
        // row, not a delete-and-reinsert (`INSERT OR REPLACE`) that happens to leave the same
        // `count() == 1` — the old assertion — and could even, by SQLite's ordinary
        // `rowid = MAX(rowid)+1` reuse when this is the only row, coincidentally land on the
        // same rowid too. Poison `created_at` with a sentinel no real clock would ever
        // produce: if the second `put_blob` call is a genuine no-op (`INSERT OR IGNORE`'s
        // conflict-does-nothing), the sentinel survives untouched; if it ever deletes and
        // reinserts the row, `created_at` reverts to whatever the clock says instead.
        const SENTINEL_CREATED_AT: i64 = -999_999;
        store
            .conn
            .execute(
                "UPDATE blobs SET created_at = ?1 WHERE hash = ?2",
                params![SENTINEL_CREATED_AT, hash.as_str()],
            )
            .unwrap();

        store.put_blob(&hash, "image/png", 10, 20, bytes).unwrap();

        let rowid_2: i64 = store
            .conn
            .query_row(
                "SELECT rowid FROM blobs WHERE hash = ?1",
                params![hash.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        let created_at_2: i64 = store
            .conn
            .query_row(
                "SELECT created_at FROM blobs WHERE hash = ?1",
                params![hash.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        let count: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM blobs WHERE hash = ?1",
                params![hash.as_str()],
                |row| row.get(0),
            )
            .unwrap();

        assert_eq!(
            count, 1,
            "re-putting the same hash must not mint a second row"
        );
        assert_eq!(
            rowid_1, rowid_2,
            "re-putting the same hash must not delete and reinsert the row"
        );
        assert_eq!(
            created_at_2, SENTINEL_CREATED_AT,
            "re-putting the same hash must leave the existing row's created_at untouched — \
             INSERT OR REPLACE would delete and reinsert, overwriting the sentinel with the \
             clock's current value"
        );
    }

    /// Task 12 test 8 (b): a stored blob's metadata and bytes round-trip exactly.
    #[test]
    fn get_blob_round_trips_bytes_and_metadata() {
        let mut store = open_memory_store(1_000);
        let hash = BlobHash::new("def456");
        let bytes = vec![1u8, 2, 3, 4, 5];

        store
            .put_blob(&hash, "image/jpeg", 640, 480, &bytes)
            .unwrap();

        let blob = store.get_blob(&hash).unwrap().expect("blob must exist");
        assert_eq!(blob.mime, "image/jpeg");
        assert_eq!(blob.width, 640);
        assert_eq!(blob.height, 480);
        assert_eq!(blob.size, bytes.len() as u64);
        assert_eq!(blob.bytes, bytes);

        assert!(store.has_blob(&hash).unwrap());
        assert!(!store.has_blob(&BlobHash::new("nonexistent")).unwrap());
        assert!(
            store
                .get_blob(&BlobHash::new("nonexistent"))
                .unwrap()
                .is_none()
        );
    }

    /// Task 12 test 9 (a): blobs persist across a reopen of the database (they are ordinary
    /// rows in a `STRICT` table, not anything session-scoped or in-memory).
    #[test]
    fn blobs_survive_a_reopen() {
        let path = temp_db_path();
        let hash = BlobHash::new("ghi789");
        let bytes = vec![9u8, 8, 7];

        {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            store.put_blob(&hash, "image/gif", 100, 50, &bytes).unwrap();
        }

        let fresh_store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        let blob = fresh_store
            .get_blob(&hash)
            .unwrap()
            .expect("blob must survive a reopen");
        assert_eq!(blob.bytes, bytes);
        assert_eq!(blob.mime, "image/gif");
    }

    // -----------------------------------------------------------------------------------
    // BlobReader (batch G2b: the one deliberate exception to the single-writer property —
    // see this module's own doc, above `SessionStore`).
    // -----------------------------------------------------------------------------------

    /// Reads back exactly what `put_blob` wrote, through a SEPARATE read-only connection —
    /// proving the seam actually reaches real bytes on disk, not merely that it compiles.
    #[test]
    fn blob_reader_reads_what_put_blob_wrote() {
        let path = temp_db_path();
        let hash = BlobHash::new("blobreader-roundtrip");
        let bytes = vec![1u8, 2, 3, 4, 5];

        {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            store.put_blob(&hash, "image/png", 10, 20, &bytes).unwrap();
        }

        let reader = BlobReader::open(&path).unwrap();
        let (read_bytes, mime) = reader
            .get_blob(&hash)
            .unwrap()
            .expect("blob must be visible through BlobReader");
        assert_eq!(read_bytes, bytes);
        assert_eq!(mime, "image/png");
    }

    /// `None` for a hash that names no row — the same "unknown ⇒ `None`, never an error" shape
    /// `SessionStore::get_blob` has.
    #[test]
    fn blob_reader_returns_none_for_an_unknown_hash() {
        let path = temp_db_path();
        {
            let _ = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        }
        let reader = BlobReader::open(&path).unwrap();
        assert!(
            reader
                .get_blob(&BlobHash::new("nonexistent"))
                .unwrap()
                .is_none()
        );
    }

    /// PROVEN, not asserted by naming alone: a write attempted through `BlobReader`'s own
    /// connection is refused by SQLite itself (`SQLITE_READONLY`), the fact the whole seam's
    /// safety argument rests on (this module's own doc). Reaches the private `conn` field
    /// directly — legal from this file's own `mod tests` — because `BlobReader` exposes no
    /// public write method to call instead; the point of this test is that there is nothing to
    /// call, so it must attack the connection underneath one layer down.
    #[test]
    fn blob_reader_connection_refuses_a_write() {
        let path = temp_db_path();
        {
            let _ = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        }
        let reader = BlobReader::open(&path).unwrap();
        let result = reader.conn.execute(
            "INSERT INTO blobs (hash, mime, width, height, size, bytes, created_at) \
             VALUES ('x', 'image/png', 1, 1, 0, x'', 0)",
            [],
        );
        assert!(
            result.is_err(),
            "a write through BlobReader's own connection must be refused, not silently applied"
        );
    }

    /// `BlobReader::open` against a database file that does not exist yet is an honest error
    /// (`SQLITE_OPEN_READ_ONLY` carries no `CREATE` flag) — never a panic, never a freshly
    /// created empty database.
    #[test]
    fn blob_reader_open_refuses_a_missing_database() {
        let path = temp_db_path(); // minted, never created by anything in this test
        assert!(BlobReader::open(&path).is_err());
    }

    /// Task 12 test 9 (b): `size` (denormalised, read by `list`-shaped queries that must not
    /// load the payload) agrees with `length(bytes)` (the truth).
    #[test]
    fn size_agrees_with_length_bytes() {
        let mut store = open_memory_store(1_000);
        let hash = BlobHash::new("jkl012");
        let bytes = vec![0u8; 4096];
        store.put_blob(&hash, "image/webp", 1, 1, &bytes).unwrap();

        let (size, length_bytes): (i64, i64) = store
            .conn
            .query_row(
                "SELECT size, length(bytes) FROM blobs WHERE hash = ?1",
                params![hash.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(size, length_bytes);
        assert_eq!(size, bytes.len() as i64);
    }

    #[test]
    fn close_session_marks_closed_and_appends() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        let seq = store
            .close_session(&session, SessionEndReason::Closed)
            .unwrap();
        assert_eq!(
            seq,
            Seq(1),
            "close_session must return the Seq it minted for session_ended"
        );

        let summary = store.session_summary(&session).unwrap();
        assert!(summary.closed);
        assert_eq!(
            summary.next_seq,
            Seq(2),
            "next_seq must advance past the appended session_ended event"
        );

        let kind: String = store
            .conn
            .query_row(
                "SELECT kind FROM events WHERE session = ?1 AND seq = 1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(kind, "session_ended");
    }

    #[test]
    fn double_close_is_rejected() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        store
            .close_session(&session, SessionEndReason::Closed)
            .unwrap();

        let summary_after_first_close = store.session_summary(&session).unwrap();
        assert!(summary_after_first_close.closed);

        let closed_at_after_first_close: i64 = store
            .conn
            .query_row(
                "SELECT closed_at FROM sessions WHERE id = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();

        let err = store
            .close_session(&session, SessionEndReason::Closed)
            .unwrap_err();
        match err {
            StoreError::SessionClosed(id) => assert_eq!(id, session),
            other => panic!("expected SessionClosed, got {other:?}"),
        }

        let summary_after_second_close = store.session_summary(&session).unwrap();
        assert_eq!(
            summary_after_second_close.next_seq, summary_after_first_close.next_seq,
            "next_seq must not advance on a rejected second close"
        );

        let closed_at_after_second_close: i64 = store
            .conn
            .query_row(
                "SELECT closed_at FROM sessions WHERE id = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            closed_at_after_second_close, closed_at_after_first_close,
            "closed_at must not change on a rejected second close"
        );

        let event_count: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM events WHERE session = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            event_count, 2,
            "a rejected second close must not append a duplicate session_ended event"
        );
    }

    #[test]
    fn unknown_session_errors() {
        let store = open_memory_store(0);
        let missing = SessionId::new("missing");

        let err = store.session_summary(&missing).unwrap_err();
        match err {
            StoreError::UnknownSession(id) => assert_eq!(id, missing),
            other => panic!("expected UnknownSession, got {other:?}"),
        }
    }

    /// The `Lane::from_u8` consumer: appends events covering all three lanes plus a
    /// `Preamble` and a journal event, writes each through `Event::to_row`, reads the sort
    /// columns back out of SQLite, and rebuilds a `SurfaceKey` via `Lane::from_u8`. A
    /// column nobody can invert is a column nobody can trust.
    #[test]
    fn surface_columns_invert_to_the_same_key() {
        let conn = Connection::open_in_memory().unwrap();
        schema::initialize(&conn).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, cwd, model, schema_version, created_at, updated_at, next_seq)
             VALUES ('s1', '/repo', 'claude', 0, 0, 0, 0)",
            [],
        )
        .unwrap();

        let mut log = EventLog::new(SessionId::new("s1"));
        let mut at = 0u64;
        let mut append = |log: &mut EventLog, body: EventBody| -> Seq {
            let seq = log.append(Timestamp(at), body).unwrap();
            at += 1;
            seq
        };

        // Preamble: no surface columns.
        append(
            &mut log,
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![],
            })),
        );
        // A journal event: no surface columns either.
        append(
            &mut log,
            EventBody::Journal(JournalEvent::StepStarted {
                step: StepId::new(0, 0),
            }),
        );
        // Lane::Prelude.
        append(
            &mut log,
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("hi")],
            })),
        );
        // Lane::Assistant.
        append(
            &mut log,
            EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step: StepId::new(0, 0),
                content: vec![ContentBlock::text("on it")],
                calls: vec![],
                stop_reason: StopReason::EndTurn,
                source_deltas: vec![],
            })),
        );
        // Opens the call `Lane::Results` will answer.
        append(
            &mut log,
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 0,
                name: "read".to_string(),
                args: serde_json::json!({}),
            }),
        );
        // Lane::Results.
        append(
            &mut log,
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 0,
                outcome: ToolOutcome::Ok { content: vec![] },
            })),
        );

        for event in log.events() {
            let row = event.to_row().unwrap();
            insert_event_row(&conn, &row).unwrap();
        }

        type SortColumns = (i64, Option<i64>, Option<i64>, Option<i64>, Option<i64>);

        let mut stmt = conn
            .prepare("SELECT seq, turn, step, lane, slot FROM events ORDER BY seq")
            .unwrap();
        let rows: Vec<SortColumns> = stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(rows.len(), 6);

        for (seq, turn, step, lane, slot) in rows {
            let event = log.get(Seq(seq as u64)).unwrap();
            match (turn, step, lane, slot) {
                (None, None, None, None) => {
                    // Preamble and the journal event: NULL across the board.
                    assert!(
                        matches!(event.body, EventBody::Journal(_))
                            || matches!(event.body.as_surface(), Some(SurfaceEvent::Preamble(_))),
                        "unexpected NULL-column event at seq {seq}: {event:?}"
                    );
                }
                (Some(turn), Some(step), Some(lane), Some(slot)) => {
                    let rebuilt = SurfaceKey::node(
                        StepId::new(turn as u32, step as u32),
                        Lane::from_u8(lane as u8).expect("valid lane discriminant"),
                        slot as u16,
                    );
                    let expected = event
                        .body
                        .as_surface()
                        .expect("node-bearing row must be a surface event")
                        .op()
                        .key();
                    assert_eq!(rebuilt, expected, "seq {seq} did not invert to its own key");
                }
                other => panic!("partially-populated surface columns at seq {seq}: {other:?}"),
            }
        }
    }

    #[test]
    fn append_mints_contiguous_seqs_and_persists() {
        let path = temp_db_path();
        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        let drafts = vec![
            preamble_draft(1),
            step_started_draft(2, StepId::new(0, 0)),
            user_message_draft(3, StepId::new(0, 0), 0),
        ];
        let seqs = store.append(&session, &drafts).unwrap();
        assert_eq!(seqs, vec![Seq(1), Seq(2), Seq(3)]);

        let original_events = store.log(&session).unwrap().events().to_vec();

        // A fresh `SessionStore` over the same file, loaded cold, must see exactly what was
        // appended — the Q10 payoff for the happy path: load reproduces live state exactly.
        let mut fresh_store = SessionStore::open(&path, Box::new(FixedClock::new(9_999))).unwrap();
        let loaded_events = fresh_store.load(&session).unwrap().events().to_vec();

        assert_eq!(loaded_events, original_events);
    }

    #[test]
    fn append_batch_is_atomic() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        let before_next_seq = store.log(&session).unwrap().next_seq();

        // Third draft is a second `Preamble` — invalid.
        let drafts = vec![
            preamble_draft(1),
            user_message_draft(2, StepId::new(0, 0), 0),
            preamble_draft(3),
        ];
        let err = store.append(&session, &drafts).unwrap_err();
        match err {
            StoreError::Append(AppendError::PreambleAlreadyPresent) => {}
            other => panic!("expected Append(PreambleAlreadyPresent), got {other:?}"),
        }

        // Rejection aborts the batch before any SQL runs: no row from the batch — not even
        // the two individually-valid leading drafts — is in SQLite, and `next_seq` (both the
        // in-memory log's and the persisted column's) is unchanged.
        assert_eq!(store.log(&session).unwrap().next_seq(), before_next_seq);

        let event_count: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM events WHERE session = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(event_count, 1, "only the original session_started row");

        let persisted_next_seq: i64 = store
            .conn
            .query_row(
                "SELECT next_seq FROM sessions WHERE id = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(persisted_next_seq, before_next_seq.0 as i64);

        // The store itself is not poisoned by a draft-level rejection: a well-formed batch
        // still succeeds afterward.
        store.append(&session, &[preamble_draft(4)]).unwrap();
    }

    /// Final fix batch: `append_batch_is_atomic` above exercises the MULTI-draft (clone-trial)
    /// path — this test is its single-draft twin, exercising the fast path that appends
    /// straight to the live log (see `SessionStore::append`'s own doc comment on why a
    /// single-draft batch skips the clone). A batch of exactly ONE invalid draft must: surface
    /// the rejection, leave `next_seq` unchanged both in-memory and on disk, and NOT poison the
    /// session — `EventLog::append`'s own "on any error, `self` is unchanged" guarantee is
    /// nothing to poison over, unlike a real ahead-of-disk commit failure.
    #[test]
    fn single_draft_rejection_does_not_poison() {
        let path = temp_db_path();
        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store.append(&session, &[preamble_draft(1)]).unwrap();

        let before_next_seq = store.log(&session).unwrap().next_seq();
        let persisted_before: i64 = store
            .conn
            .query_row(
                "SELECT next_seq FROM sessions WHERE id = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();

        // A second `Preamble`, alone in its own batch — the single-draft fast path.
        let err = store.append(&session, &[preamble_draft(2)]).unwrap_err();
        match err {
            StoreError::Append(AppendError::PreambleAlreadyPresent) => {}
            other => panic!("expected Append(PreambleAlreadyPresent), got {other:?}"),
        }

        assert_eq!(
            store.log(&session).unwrap().next_seq(),
            before_next_seq,
            "in-memory next_seq must be unchanged by a rejected single-draft append"
        );
        let persisted_after: i64 = store
            .conn
            .query_row(
                "SELECT next_seq FROM sessions WHERE id = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            persisted_after, persisted_before,
            "persisted next_seq must be unchanged by a rejected single-draft append"
        );

        // Not poisoned: an ordinary read still succeeds, and so does a good append.
        store.log(&session).unwrap();
        store
            .append(&session, &[step_started_draft(3, StepId::new(0, 0))])
            .unwrap();
    }

    /// Fix 3: an empty batch is a true no-op — no transaction, no `updated_at` bump. Uses two
    /// `SessionStore`s over the same file with different clocks (1_000 then 5_000) so a bump
    /// would be visible: `FixedClock` doesn't advance on its own, so a single-store test with
    /// one fixed `now_ms` couldn't distinguish "updated_at bumped" from "nothing happened".
    #[test]
    fn append_with_empty_batch_is_a_no_op() {
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            session
        };

        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(5_000))).unwrap();
        store.load(&session).unwrap();
        let before = store.session_summary(&session).unwrap();

        let seqs = store.append(&session, &[]).unwrap();
        assert_eq!(seqs, Vec::<Seq>::new());

        let after = store.session_summary(&session).unwrap();
        assert_eq!(
            after.updated_at, before.updated_at,
            "an empty batch must not bump `updated_at` (clock now reads 5_000; it must stay \
             at 1_000, the value from `create_session`) — nothing happened"
        );
        assert_eq!(after.next_seq, before.next_seq);
    }

    #[test]
    fn append_rejections_surface_the_variant() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        let err = store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    tool_result_draft(2, "missing", StepId::new(0, 0), 0),
                ],
            )
            .unwrap_err();
        match err {
            StoreError::Append(AppendError::UnknownCall { call }) => {
                assert_eq!(call, ToolCallId::new("missing"));
            }
            other => panic!("expected Append(UnknownCall), got {other:?}"),
        }
    }

    /// The Q10 ruling's payoff test: a lost row must be loud, at the right row, not silently
    /// tolerated.
    #[test]
    fn load_goes_through_append_event() {
        let path = temp_db_path();
        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    step_started_draft(2, StepId::new(0, 0)),
                    user_message_draft(3, StepId::new(0, 0), 0),
                    assistant_message_draft(4, StepId::new(0, 0), vec![tool_call_ref("t1", 0)]),
                    dispatch_draft(5, "t1", StepId::new(0, 0), 0),
                    tool_result_draft(6, "t1", StepId::new(0, 0), 0),
                ],
            )
            .unwrap();

        // Corrupt: delete a middle row with raw SQL, entirely bypassing the store.
        let deleted = store
            .conn
            .execute(
                "DELETE FROM events WHERE session = ?1 AND seq = 3",
                params![session.as_str()],
            )
            .unwrap();
        assert_eq!(deleted, 1);

        let mut fresh_store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        let err = fresh_store.load(&session).unwrap_err();
        match err {
            StoreError::Append(AppendError::SeqOutOfOrder { expected, found }) => {
                assert_eq!(expected, Seq(3), "naming the missing position");
                assert_eq!(found, Seq(4), "the next surviving row after the gap");
            }
            other => panic!("expected Append(SeqOutOfOrder), got {other:?}"),
        }
    }

    #[test]
    fn load_checks_the_event_schema_version() {
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            store
                .conn
                .execute(
                    "UPDATE sessions SET schema_version = 99 WHERE id = ?1",
                    params![session.as_str()],
                )
                .unwrap();
            session
        };

        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        let err = store.load(&session).unwrap_err();
        match err {
            StoreError::EventSchemaVersion {
                session: s,
                found,
                expected,
            } => {
                assert_eq!(s, session);
                assert_eq!(found, 99);
                assert_eq!(expected, hephaestus_events::SCHEMA_VERSION);
            }
            other => panic!("expected EventSchemaVersion, got {other:?}"),
        }
    }

    #[test]
    fn load_detects_next_seq_drift() {
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            store
                .conn
                .execute(
                    "UPDATE sessions SET next_seq = 99 WHERE id = ?1",
                    params![session.as_str()],
                )
                .unwrap();
            session
        };

        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        let err = store.load(&session).unwrap_err();
        match err {
            StoreError::Inconsistent { session: s, detail } => {
                assert_eq!(s, session);
                assert!(
                    detail.contains("99"),
                    "expected the cached 99 in {detail:?}"
                );
                // One event on disk (`session_started`, seq 0) => MAX(seq)+1 == 1.
                assert!(
                    detail.contains("Some(1)"),
                    "expected MAX(seq)+1 == 1 in {detail:?}"
                );
            }
            other => panic!("expected Inconsistent, got {other:?}"),
        }
    }

    /// Fix 1: `get_events` is now a SQL query over the `events` table (using `events_kind`
    /// for the kind filter), not an in-memory scan of `loaded.log.events()` — so it must
    /// answer identically whether or not this process happens to have the session loaded.
    /// Fix 4: `schema_version as u32` on the stored `i64` fails open — `4294967296 as u32`
    /// wraps to `0`. Today that collision with `hephaestus_events::SCHEMA_VERSION` is latent
    /// (the constant is `2`, not `0`), so this test can't rely on the wrap producing a wrong
    /// *value*; it pins the wrap being rejected as an out-of-range *value* at all, by asserting
    /// `found == u32::MAX` — the sentinel `u32::try_from` failure maps to. That assertion would
    /// go red if `try_from` were reverted to the `as` cast, regardless of what `SCHEMA_VERSION`
    /// happens to be at the time.
    #[test]
    fn load_rejects_an_out_of_range_stored_schema_version() {
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            store
                .conn
                .execute(
                    "UPDATE sessions SET schema_version = 4294967296 WHERE id = ?1",
                    params![session.as_str()],
                )
                .unwrap();
            session
        };

        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        let err = store.load(&session).unwrap_err();
        match err {
            StoreError::EventSchemaVersion {
                session: s,
                found,
                expected,
            } => {
                assert_eq!(s, session);
                assert_eq!(
                    found,
                    u32::MAX,
                    "u32::try_from's rejection sentinel — pins the rejection PATH, not a \
                     version-dependent wrapped value"
                );
                assert_eq!(expected, hephaestus_events::SCHEMA_VERSION);
            }
            other => panic!("expected EventSchemaVersion, got {other:?}"),
        }
    }

    /// Fix 2: `raw.last_turn.map(|t| TurnId(t as u32))` (`finish_summary`) and
    /// `cached_last_turn_raw.map(|t| TurnId(t as u32))` (`load`) were fail-open casts in
    /// fail-closed machinery — a stored `4294967296` (one past `u32::MAX`) wraps to `0`. In
    /// `load` that would make the drift tripwire silently AGREE (`cached_last_turn` and
    /// `observed_last_turn` both read `0`); in `session_summary`/`list_sessions` the truncated
    /// `0` would reach the wire — exactly the colliding-ordinal failure this denormalized
    /// column exists to prevent. `checked_u32` (`u32::try_from`) must reject it in both places
    /// instead of truncating.
    #[test]
    fn out_of_range_stored_last_turn_is_rejected_not_truncated() {
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            store
                .conn
                .execute(
                    "UPDATE sessions SET last_turn = 4294967296 WHERE id = ?1",
                    params![session.as_str()],
                )
                .unwrap();
            session
        };

        // `session_summary` reads the raw column directly — no `load` involved.
        let store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        match store.session_summary(&session).unwrap_err() {
            StoreError::Inconsistent { session: s, detail } => {
                assert_eq!(s, session);
                assert!(
                    detail.contains("last_turn") && detail.contains("4294967296"),
                    "expected a last_turn/4294967296 detail in {detail:?}"
                );
            }
            other => panic!("expected Inconsistent, got {other:?}"),
        }

        // `load` must reject it too — not silently truncate to `0` and let the drift tripwire
        // agree with a corrupt `observed_last_turn` of `None`.
        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(3_000))).unwrap();
        match store.load(&session).unwrap_err() {
            StoreError::Inconsistent { session: s, detail } => {
                assert_eq!(s, session);
                assert!(
                    detail.contains("last_turn"),
                    "expected a last_turn detail in {detail:?}"
                );
            }
            other => panic!("expected Inconsistent, got {other:?}"),
        }
    }

    /// Fix 2: same fail-open cast, on `paired_last_step`'s `StepId::new(turn as u32, step as
    /// u32)` — covers both the `last_step_turn` and `last_step_step` halves, exercised through
    /// both `session_summary` (`finish_summary`) and `load` (the cached-pair validation).
    #[test]
    fn out_of_range_stored_last_step_is_rejected_not_truncated() {
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            store
                .conn
                .execute(
                    "UPDATE sessions SET last_step_turn = 0, last_step_step = 4294967296 \
                     WHERE id = ?1",
                    params![session.as_str()],
                )
                .unwrap();
            session
        };

        let store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        match store.session_summary(&session).unwrap_err() {
            StoreError::Inconsistent { session: s, detail } => {
                assert_eq!(s, session);
                assert!(
                    detail.contains("last_step_step") && detail.contains("4294967296"),
                    "expected a last_step_step/4294967296 detail in {detail:?}"
                );
            }
            other => panic!("expected Inconsistent, got {other:?}"),
        }

        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(3_000))).unwrap();
        match store.load(&session).unwrap_err() {
            StoreError::Inconsistent { session: s, detail } => {
                assert_eq!(s, session);
                assert!(
                    detail.contains("last_step_step"),
                    "expected a last_step_step detail in {detail:?}"
                );
            }
            other => panic!("expected Inconsistent, got {other:?}"),
        }
    }

    /// Finding 5 (review): `load`'s `hidden_at`-vs-log tripwire (the
    /// `observed_hidden != hidden_at.is_some()` check, same style as the `next_seq`/`last_turn`/
    /// `last_step` drift checks above) had no test forcing the two sides to disagree. Both
    /// directions: a hidden session whose `hidden_at` was cleared underneath it, and a
    /// never-hidden session whose `hidden_at` was set underneath it.
    #[test]
    fn load_rejects_hidden_at_disagreeing_with_the_log() {
        // Direction 1: `SessionHidden` is in the log, but `hidden_at` was cleared underneath it.
        {
            let path = temp_db_path();
            let session = {
                let mut store =
                    SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
                let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
                store.hide_session(&session).unwrap();
                store
                    .conn
                    .execute(
                        "UPDATE sessions SET hidden_at = NULL WHERE id = ?1",
                        params![session.as_str()],
                    )
                    .unwrap();
                session
            };

            let mut fresh_store =
                SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
            match fresh_store.load(&session).unwrap_err() {
                StoreError::Inconsistent { session: s, detail } => {
                    assert_eq!(s, session);
                    assert!(
                        detail.contains("hidden_at"),
                        "expected a hidden_at detail in {detail:?}"
                    );
                }
                other => panic!("expected Inconsistent, got {other:?}"),
            }
        }

        // Direction 2 (the converse): never hidden — no `SessionHidden` event — but
        // `hidden_at` was set underneath it.
        {
            let path = temp_db_path();
            let session = {
                let mut store =
                    SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
                let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
                store
                    .conn
                    .execute(
                        "UPDATE sessions SET hidden_at = 1234 WHERE id = ?1",
                        params![session.as_str()],
                    )
                    .unwrap();
                session
            };

            let mut fresh_store =
                SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
            match fresh_store.load(&session).unwrap_err() {
                StoreError::Inconsistent { session: s, detail } => {
                    assert_eq!(s, session);
                    assert!(
                        detail.contains("hidden_at"),
                        "expected a hidden_at detail in {detail:?}"
                    );
                }
                other => panic!("expected Inconsistent, got {other:?}"),
            }
        }
    }

    /// Fix 5: `close_session`'s poison branch (store.rs, on commit failure) had no coverage.
    #[test]
    fn close_session_poisoning_requires_reload() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        // Same technique as `poisoning_requires_reload`: `query_only` makes the commit inside
        // `close_session` fail.
        store.conn.execute_batch("PRAGMA query_only = ON;").unwrap();

        let err = store
            .close_session(&session, SessionEndReason::Closed)
            .unwrap_err();
        match err {
            StoreError::Poisoned { session: s, .. } => assert_eq!(s, session),
            other => panic!("expected Poisoned, got {other:?}"),
        }

        // Sticky, per Global Constraint 5: every further op against this session refuses too.
        assert!(matches!(
            store
                .close_session(&session, SessionEndReason::Closed)
                .unwrap_err(),
            StoreError::Poisoned { .. }
        ));
        assert!(matches!(
            store.log(&session).unwrap_err(),
            StoreError::Poisoned { .. }
        ));

        // And a reload clears it, same as every other poisoned session.
        store
            .conn
            .execute_batch("PRAGMA query_only = OFF;")
            .unwrap();
        store.load(&session).unwrap();
        store
            .close_session(&session, SessionEndReason::Closed)
            .unwrap();
    }

    #[test]
    fn get_events_filters_by_kind_via_sql_including_not_loaded_session() {
        let path = temp_db_path();
        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    metric_draft(2),
                    user_message_draft(3, StepId::new(0, 0), 0),
                    metric_draft(4),
                ],
            )
            .unwrap();

        let metrics = store
            .get_events(&session, Seq(0), 100, Some(&["metric".to_string()]))
            .unwrap();
        assert_eq!(
            metrics.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![Seq(2), Seq(4)],
            "seq order, metrics only"
        );
        assert!(metrics.iter().all(|e| e.kind() == "metric"));
        drop(store);

        // The not-loaded-session case: a fresh store over the same file that never calls
        // `load` for this session. Spec: a session on disk but not loaded CAN be answered —
        // that is the point of serving this from SQL instead of `self.open`.
        let fresh_store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        let via_disk = fresh_store
            .get_events(&session, Seq(0), 100, Some(&["metric".to_string()]))
            .unwrap();
        assert_eq!(
            via_disk, metrics,
            "an unloaded session must be answered identically from disk"
        );
    }

    /// Fix 1: events strictly before `from` are excluded.
    #[test]
    fn get_events_respects_from() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    step_started_draft(2, StepId::new(0, 0)),
                    user_message_draft(3, StepId::new(0, 0), 0),
                ],
            )
            .unwrap();

        let events = store.get_events(&session, Seq(2), 100, None).unwrap();
        assert_eq!(
            events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![Seq(2), Seq(3)],
            "events before `from` must be excluded"
        );
    }

    /// Fix 1: `limit` actually truncates a longer result, not just caps an already-short one.
    #[test]
    fn get_events_limit_truncates() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    step_started_draft(2, StepId::new(0, 0)),
                    user_message_draft(3, StepId::new(0, 0), 0),
                ],
            )
            .unwrap();

        let events = store.get_events(&session, Seq(0), 2, None).unwrap();
        assert_eq!(
            events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![Seq(0), Seq(1)],
            "limit must truncate a 4-event result down to 2"
        );
    }

    /// Fix 1: a genuinely absent session (no `sessions` row at all) is still `UnknownSession`
    /// — only the "on disk but not loaded" case changed.
    #[test]
    fn get_events_unknown_session_still_errors() {
        let store = open_memory_store(0);
        let missing = SessionId::new("missing");
        let err = store.get_events(&missing, Seq(0), 10, None).unwrap_err();
        match err {
            StoreError::UnknownSession(id) => assert_eq!(id, missing),
            other => panic!("expected UnknownSession, got {other:?}"),
        }
    }

    /// Fix 1: `get_events` reads disk directly, and disk is never ahead of itself — so unlike
    /// every other accessor here (`loaded()`), a poisoned in-memory log does not block it.
    #[test]
    fn get_events_is_not_poison_gated() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        store.conn.execute_batch("PRAGMA query_only = ON;").unwrap();
        let err = store.append(&session, &[preamble_draft(1)]).unwrap_err();
        assert!(matches!(err, StoreError::Poisoned { .. }));

        let events = store.get_events(&session, Seq(0), 10, None).unwrap();
        assert_eq!(
            events.len(),
            1,
            "only `session_started`; the poisoned append never committed"
        );
    }

    #[test]
    fn get_events_by_seq_resolves_provenance() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    step_started_draft(2, StepId::new(0, 0)),
                    user_message_draft(3, StepId::new(0, 0), 0),
                    assistant_message_draft(4, StepId::new(0, 0), vec![tool_call_ref("t1", 0)]),
                    dispatch_draft(5, "t1", StepId::new(0, 0), 0),
                    tool_result_draft(6, "t1", StepId::new(0, 0), 0),
                ],
            )
            .unwrap();

        let context = store.context(&session).unwrap();
        let source = context.sources().next().expect("at least one node");

        let resolved = store.get_events_by_seq(&session, &[source]).unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].seq, source);
        assert_eq!(
            &resolved[0],
            store.log(&session).unwrap().get(source).unwrap(),
            "resolved event must be the one that produced the node"
        );
    }

    #[test]
    fn context_matches_direct_projection() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    step_started_draft(2, StepId::new(0, 0)),
                    user_message_draft(3, StepId::new(0, 0), 0),
                ],
            )
            .unwrap();

        let via_store = store.context(&session).unwrap();
        let direct = hephaestus_events::project(store.log(&session).unwrap());
        assert_eq!(via_store, direct);
    }

    #[test]
    fn export_jsonl_round_trips() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    step_started_draft(2, StepId::new(0, 0)),
                    user_message_draft(3, StepId::new(0, 0), 0),
                ],
            )
            .unwrap();

        let export_path = temp_db_path().with_file_name("export.jsonl");
        let count = store.export_jsonl(&session, &export_path).unwrap();
        assert_eq!(count, 4, "session_started + the 3 appended drafts");

        let file = std::fs::File::open(&export_path).unwrap();
        let (reloaded, blobs) =
            hephaestus_events::read_jsonl(session.clone(), std::io::BufReader::new(file)).unwrap();

        assert_eq!(reloaded.events(), store.log(&session).unwrap().events());
        assert!(blobs.is_empty(), "this fixture carries no images");
    }

    /// Task 17, test 4: a session with no images exports byte-identical to what
    /// `write_jsonl` alone always produced — zero prologue lines, not an empty-but-present
    /// prologue marker. Every existing `jq` recipe over an export, and
    /// `export_jsonl_round_trips` above, must keep working unmodified.
    #[test]
    fn an_export_with_no_images_is_byte_identical_to_today() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    step_started_draft(2, StepId::new(0, 0)),
                    user_message_draft(3, StepId::new(0, 0), 0),
                ],
            )
            .unwrap();

        let export_path = temp_db_path().with_file_name("export_no_images.jsonl");
        store.export_jsonl(&session, &export_path).unwrap();

        let via_export_jsonl = std::fs::read(&export_path).unwrap();

        let mut via_write_jsonl_directly = Vec::new();
        hephaestus_events::write_jsonl(store.log(&session).unwrap(), &mut via_write_jsonl_directly)
            .unwrap();

        assert_eq!(
            via_export_jsonl, via_write_jsonl_directly,
            "no images referenced => zero prologue lines => byte-identical to write_jsonl alone"
        );
        assert!(
            !String::from_utf8(via_export_jsonl)
                .unwrap()
                .contains("\"blob\""),
            "no prologue line at all, not an empty one"
        );
    }

    /// Task 17, test 5: two exports of the same session (same blobs, same log) are
    /// byte-identical — the prologue's order is deterministic (`EventLog::referenced_blobs`'s
    /// `BTreeSet`, Global Constraint 16), not incidentally stable.
    #[test]
    fn the_prologue_order_is_deterministic() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        let hashes = ["3-hash", "1-hash", "2-hash"];
        let mut drafts = vec![preamble_draft(1)];
        for (i, hash) in hashes.iter().enumerate() {
            let bytes = one_pixel_png(hash);
            let meta = crate::blob::probe(&bytes).unwrap();
            let content_hash = crate::blob::content_address(&bytes);
            store
                .put_blob(&content_hash, &meta.mime, meta.width, meta.height, &bytes)
                .unwrap();
            drafts.push(image_user_message_draft(
                2 + i as u64,
                StepId::new(0, i as u32),
                content_hash,
                meta.mime,
                meta.width,
                meta.height,
            ));
        }
        store.append(&session, &drafts).unwrap();

        let path1 = temp_db_path().with_file_name("export1.jsonl");
        let path2 = temp_db_path().with_file_name("export2.jsonl");
        store.export_jsonl(&session, &path1).unwrap();
        store.export_jsonl(&session, &path2).unwrap();

        let bytes1 = std::fs::read(&path1).unwrap();
        let bytes2 = std::fs::read(&path2).unwrap();
        assert_eq!(
            bytes1, bytes2,
            "two exports of the same session must be byte-identical"
        );
    }

    /// Task 17, test 2: an export carrying images round-trips through `read_jsonl` — the
    /// decoded blob bytes come back identical, and the replayed `EventLog` is identical to the
    /// original (the prologue's `data` matches what `blob/put` originally stored, and every
    /// `ContentBlock::Image` reference resolves).
    #[test]
    fn an_export_with_images_round_trips_through_read_jsonl() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        let bytes = one_pixel_png("only-image");
        let meta = crate::blob::probe(&bytes).unwrap();
        let hash = crate::blob::content_address(&bytes);
        store
            .put_blob(&hash, &meta.mime, meta.width, meta.height, &bytes)
            .unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    image_user_message_draft(
                        2,
                        StepId::new(0, 0),
                        hash.clone(),
                        meta.mime.clone(),
                        meta.width,
                        meta.height,
                    ),
                ],
            )
            .unwrap();

        let export_path = temp_db_path().with_file_name("export_with_image.jsonl");
        store.export_jsonl(&session, &export_path).unwrap();

        let file = std::fs::File::open(&export_path).unwrap();
        let (reloaded, blobs) =
            hephaestus_events::read_jsonl(session.clone(), std::io::BufReader::new(file)).unwrap();

        assert_eq!(reloaded.events(), store.log(&session).unwrap().events());
        assert_eq!(blobs.len(), 1);
        assert_eq!(blobs[0].hash, hash);
        assert_eq!(blobs[0].mime, meta.mime);
        assert_eq!(blobs[0].width, meta.width);
        assert_eq!(blobs[0].height, meta.height);
        assert_eq!(blobs[0].size, bytes.len() as u64);
        assert_eq!(
            blobs[0].data,
            base64::engine::general_purpose::STANDARD.encode(&bytes),
            "the prologue's data must be exactly what blob/put originally stored"
        );
    }

    #[test]
    fn poisoning_requires_reload() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        // Simulate a commit failure: `query_only` makes every subsequent write statement fail
        // with `SQLITE_READONLY`, portably (unlike chmod, this doesn't depend on the OS not
        // having a root user around to ignore file permissions).
        store.conn.execute_batch("PRAGMA query_only = ON;").unwrap();

        let err = store.append(&session, &[preamble_draft(1)]).unwrap_err();
        match err {
            StoreError::Poisoned { session: s, .. } => assert_eq!(s, session),
            other => panic!("expected Poisoned, got {other:?}"),
        }

        // The poisoning is sticky: not just append, every operation against this session
        // refuses until a reload, per Global Constraint 5.
        assert!(matches!(
            store.log(&session).unwrap_err(),
            StoreError::Poisoned { .. }
        ));
        assert!(matches!(
            store.append(&session, &[preamble_draft(2)]).unwrap_err(),
            StoreError::Poisoned { .. }
        ));

        // `load` reloads from disk — still just the original `session_started` row, since the
        // poisoned append never committed — and clears the poison.
        store
            .conn
            .execute_batch("PRAGMA query_only = OFF;")
            .unwrap();
        store.load(&session).unwrap();
        assert_eq!(store.log(&session).unwrap().next_seq(), Seq(1));

        // The store is usable again.
        store.append(&session, &[preamble_draft(3)]).unwrap();
    }

    /// Carry-forward from the Task 3 review (c1d2fee only guarded double-close in-memory,
    /// within one process): `load` must restore `closed` from `closed_at IS NOT NULL`, or a
    /// session closed by a prior process could be double-closed after a fresh resume.
    #[test]
    fn load_restores_closed_flag_and_rejects_double_close() {
        let path = temp_db_path();
        let session = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
            store
                .close_session(&session, SessionEndReason::Closed)
                .unwrap();
            session
        };

        // A new process — fresh store, fresh connection, no in-memory history — resumes the
        // already-closed session.
        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap();
        store.load(&session).unwrap();

        let err = store
            .close_session(&session, SessionEndReason::Closed)
            .unwrap_err();
        assert!(
            matches!(err, StoreError::SessionClosed(_)),
            "a session closed by a prior process must not be double-closeable after resume, \
             got {err:?}"
        );

        // And append must refuse it too, for the same reason.
        let err = store.append(&session, &[preamble_draft(1)]).unwrap_err();
        assert!(matches!(err, StoreError::SessionClosed(_)));
    }

    // `resume` refuses a closed session before doing any work — like every other mutation
    // path (`close_session`, `append`).
    #[test]
    fn resume_refuses_a_closed_session() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store.append(&session, &[preamble_draft(1)]).unwrap();
        store
            .close_session(&session, SessionEndReason::Closed)
            .unwrap();
        let next_seq_before = store.session_summary(&session).unwrap().next_seq;

        let err = store.resume(&session).unwrap_err();
        match err {
            StoreError::SessionClosed(id) => assert_eq!(id, session),
            other => panic!("expected SessionClosed, got {other:?}"),
        }

        assert_eq!(
            store.session_summary(&session).unwrap().next_seq,
            next_seq_before,
            "a refused resume must append nothing"
        );
    }

    // `repair` returns an empty action list for an already-valid log (Task 5 acceptance:
    // "returns early when `validate` is already `Ok`") — `resume` must not append anything
    // for it.
    #[test]
    fn resume_on_a_valid_log_returns_early() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store.append(&session, &[preamble_draft(1)]).unwrap();
        let next_seq_before = store.log(&session).unwrap().next_seq();

        let (next_seq, actions) = store.resume(&session).unwrap();

        assert!(actions.is_empty(), "a valid log needs no repair");
        assert_eq!(next_seq, next_seq_before, "resume must append nothing");
    }

    // `OrphanResult` is a violation `repair` cannot fix. `resume` must map it to
    // `StoreError::Recovery` and leave the live, disk-backed log exactly as `load` left it —
    // the partial repair only ever touched a scratch clone.
    #[test]
    fn resume_leaves_the_live_log_untouched_on_residue() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    step_started_draft(2, StepId::new(0, 0)),
                    dispatch_draft(3, "orphan", StepId::new(0, 0), 0),
                    tool_result_draft(4, "orphan", StepId::new(0, 0), 0),
                ],
            )
            .unwrap();
        let len_before = store.log(&session).unwrap().len();

        let err = store.resume(&session).unwrap_err();
        match err {
            StoreError::Recovery(violations) => {
                assert_eq!(
                    violations,
                    vec![LogViolation::OrphanResult {
                        call: ToolCallId::new("orphan"),
                    }]
                );
            }
            other => panic!("expected Recovery, got {other:?}"),
        }

        assert_eq!(
            store.log(&session).unwrap().len(),
            len_before,
            "log() is poison-gated, but a `Recovery` error does not poison the session — the \
             clone absorbed the partial repair, so this only proves anything because the live \
             log truly was left untouched"
        );
    }

    // Following `resume_leaves_the_live_log_untouched_on_residue`: `StoreError::Recovery`
    // must not poison the session. Poisoning means "in-memory ran ahead of disk"; disk is
    // fine here, the log is just structurally invalid, so every ordinary read accessor must
    // keep answering.
    #[test]
    fn resume_after_recovery_error_is_not_poisoned() {
        let mut store = open_memory_store(1_000);
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store
            .append(
                &session,
                &[
                    preamble_draft(1),
                    step_started_draft(2, StepId::new(0, 0)),
                    dispatch_draft(3, "orphan", StepId::new(0, 0), 0),
                    tool_result_draft(4, "orphan", StepId::new(0, 0), 0),
                ],
            )
            .unwrap();

        let err = store.resume(&session).unwrap_err();
        assert!(matches!(err, StoreError::Recovery(_)));

        assert!(
            store.log(&session).is_ok(),
            "log() must not report Poisoned after a Recovery error"
        );
        assert!(
            store.get_events(&session, Seq(0), 100, None).is_ok(),
            "get_events must not report Poisoned after a Recovery error"
        );
    }

    // concurrent-turns-plan.md Task 5 (concurrent-turns.md §8.2): `resume` on the PARENT
    // synthesizes `ChildSettled { outcome: Aborted }` for a `ChildSpawned` with no matching
    // settle, and recursively closes the CHILD's own dangling turn as `Interrupted` too — the
    // two halves of the unpaired-child rule, `SessionStore::resume`'s own doc.
    #[test]
    fn resume_synthesizes_a_child_settled_and_recursively_closes_the_childs_own_turn() {
        let mut store = open_memory_store(1_000);
        let (parent, _) = store.create_session("/repo", "claude", None, None).unwrap();
        let (child, _) = store
            .create_session(
                "/repo",
                "claude",
                Some(ParentLink {
                    session: parent.clone(),
                    at: Seq(1),
                }),
                None,
            )
            .unwrap();

        // The parent's own turn closes normally — isolating this test to the unpaired-child
        // pass alone, not `repair`'s own `UnclosedTurn` pass on the PARENT's side too.
        store
            .append(
                &parent,
                &[
                    preamble_draft(1),
                    turn_started_draft(2, 0),
                    child_spawned_draft(3, &child),
                    turn_ended_draft(4, 0, TurnEndReason::Completed),
                ],
            )
            .unwrap();
        // The child's own turn never closes — the process died mid-child. A single turn, so
        // `events::validate` alone would call this "possibly still running", not a violation —
        // exactly the case `dangling_last_turn`'s own doc explains this caller may override.
        store
            .append(&child, &[preamble_draft(1), turn_started_draft(2, 0)])
            .unwrap();

        let (_, actions) = store.resume(&parent).unwrap();
        assert!(
            actions.is_empty(),
            "the unpaired-child repairs are NOT reported through the PARENT's own \
             RepairAction list (Global Constraint 13 — only Task 6 may touch crates/protocol \
             with a new variant; the child's own TurnInterrupted, if a caller resumes the CHILD \
             directly later, is reported normally through THAT call), got {actions:?}"
        );

        let parent_events = store.get_events(&parent, Seq(0), 100, None).unwrap();
        let settled_outcome = parent_events.iter().find_map(|e| match &e.body {
            EventBody::Journal(JournalEvent::ChildSettled { child: c, outcome }) if c == &child => {
                Some(*outcome)
            }
            _ => None,
        });
        assert_eq!(
            settled_outcome,
            Some(ChildOutcome::Aborted),
            "expected a synthesized ChildSettled{{Aborted}} in the parent's log: {parent_events:?}"
        );

        // The recursive resume + `dangling_last_turn` close ran: the child's own log now has
        // TurnEnded{Interrupted}.
        let child_events = store.get_events(&child, Seq(0), 100, None).unwrap();
        assert!(
            child_events.iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::TurnEnded { reason, .. })
                    if *reason == TurnEndReason::Interrupted
            )),
            "expected the child's own dangling turn to close as Interrupted: {child_events:?}"
        );
    }

    // Idempotency: a second `resume` on the parent must not re-synthesize a second
    // `ChildSettled` for the same child now that the first one paired it, and must not
    // re-close the child's turn a second time either.
    #[test]
    fn resume_unpaired_child_pass_is_idempotent() {
        let mut store = open_memory_store(1_000);
        let (parent, _) = store.create_session("/repo", "claude", None, None).unwrap();
        let (child, _) = store
            .create_session(
                "/repo",
                "claude",
                Some(ParentLink {
                    session: parent.clone(),
                    at: Seq(1),
                }),
                None,
            )
            .unwrap();
        store
            .append(
                &parent,
                &[
                    preamble_draft(1),
                    turn_started_draft(2, 0),
                    child_spawned_draft(3, &child),
                    turn_ended_draft(4, 0, TurnEndReason::Completed),
                ],
            )
            .unwrap();
        store
            .append(&child, &[preamble_draft(1), turn_started_draft(2, 0)])
            .unwrap();

        store.resume(&parent).unwrap();
        let parent_len_after_first = store.get_events(&parent, Seq(0), 100, None).unwrap().len();
        let child_len_after_first = store.get_events(&child, Seq(0), 100, None).unwrap().len();

        store.resume(&parent).unwrap();
        let parent_len_after_second = store.get_events(&parent, Seq(0), 100, None).unwrap().len();
        let child_len_after_second = store.get_events(&child, Seq(0), 100, None).unwrap().len();

        assert_eq!(
            parent_len_after_first, parent_len_after_second,
            "a second resume must not append a second ChildSettled for the same child"
        );
        assert_eq!(
            child_len_after_first, child_len_after_second,
            "a second resume must not close the child's already-closed turn a second time"
        );
    }

    // ---- fork_session (the fork/rewind brief, 2026-10-06) ----

    /// A source with two turns' worth of events and what the dispatch layer would add between
    /// them: 0 SessionStarted, 1 Preamble, 2 TurnStarted(0), 3 StepStarted(0,0), 4 UserMessage,
    /// 5 TurnEnded(0), 6 TurnStarted(1), 7 StepStarted(1,0), 8 UserMessage, 9 TurnEnded(1). Every
    /// event has a timestamp of its own (`seq * 10`), so a copy that re-stamped them would show.
    fn two_turn_source(store: &mut SessionStore) -> SessionId {
        let (source, _) = store
            .create_session("/work/project", "claude", None, None)
            .unwrap();
        store
            .append(
                &source,
                &[
                    preamble_draft(10),
                    turn_started_draft(20, 0),
                    step_started_draft(30, StepId::new(0, 0)),
                    user_message_draft(40, StepId::new(0, 0), 0),
                    turn_ended_draft(50, 0, TurnEndReason::Completed),
                    turn_started_draft(60, 1),
                    step_started_draft(70, StepId::new(1, 0)),
                    user_message_draft(80, StepId::new(1, 0), 0),
                    turn_ended_draft(90, 1, TurnEndReason::Completed),
                ],
            )
            .unwrap();
        source
    }

    fn all_events(store: &SessionStore, session: &SessionId) -> Vec<Event> {
        store.get_events(session, Seq(0), 10_000, None).unwrap()
    }

    fn row_counts(store: &SessionStore, source: &SessionId) -> (i64, i64) {
        let sessions = store
            .conn
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        let others = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM events WHERE session != ?1",
                params![source.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        (sessions, others)
    }

    #[test]
    fn fork_session_copies_the_prefix_seq_for_seq_with_the_original_timestamps() {
        let mut store = open_memory_store(1_000);
        let source = two_turn_source(&mut store);
        let before = all_events(&store, &source);
        let source_summary = store.session_summary(&source).unwrap();

        let (fork, next_seq) = store.fork_session(&source, Seq(5)).unwrap();

        assert_eq!(next_seq, Seq(6));
        let forked = all_events(&store, &fork);
        assert_eq!(
            forked.len(),
            6,
            "SessionStarted, then source Seq(1)..=Seq(5)"
        );
        // Seq(0) is the fork's own, naming where it came from.
        assert_eq!(forked[0].seq, Seq(0));
        assert_eq!(forked[0].session, fork);
        match &forked[0].body {
            EventBody::Journal(JournalEvent::SessionStarted {
                cwd,
                model,
                parent,
                forked_from,
            }) => {
                assert_eq!(cwd, "/work/project");
                assert_eq!(model, "claude");
                assert_eq!(*parent, None);
                assert_eq!(
                    *forked_from,
                    Some(ParentLink {
                        session: source.clone(),
                        at: Seq(5),
                    })
                );
            }
            other => panic!("expected SessionStarted, got {other:?}"),
        }
        // Everything else is the source's, on the same `Seq`, with the same body and timestamp.
        for seq in 1..=5usize {
            assert_eq!(forked[seq].seq, before[seq].seq, "Seq({seq})");
            assert_eq!(forked[seq].at, before[seq].at, "timestamp of Seq({seq})");
            assert_eq!(forked[seq].body, before[seq].body, "body of Seq({seq})");
            assert_eq!(forked[seq].session, fork);
        }
        // Nothing past the cut: turn 1 is not in the fork.
        assert!(forked.iter().all(|event| !matches!(
            &event.body,
            EventBody::Journal(JournalEvent::TurnStarted { turn, .. }) if *turn == TurnId(1)
        )));

        // The row: lineage, the cached counters `load` verified, and the source's cwd and model.
        let summary = store.session_summary(&fork).unwrap();
        assert_eq!(summary.parent, None);
        assert_eq!(
            summary.forked_from,
            Some(ParentLink {
                session: source.clone(),
                at: Seq(5),
            })
        );
        assert_eq!(summary.cwd, "/work/project");
        assert_eq!(summary.model, "claude");
        assert_eq!(summary.next_seq, Seq(6));
        assert_eq!(summary.last_turn, Some(TurnId(0)));
        assert_eq!(summary.last_step, Some(StepId::new(0, 0)));
        assert!(!summary.closed && !summary.hidden);

        // The source is exactly as it was: events, row, and residency.
        assert_eq!(all_events(&store, &source), before);
        assert_eq!(store.session_summary(&source).unwrap(), source_summary);
    }

    #[test]
    fn a_fork_is_a_live_session_and_a_turn_in_it_never_reaches_the_source() {
        let mut store = open_memory_store(1_000);
        let source = two_turn_source(&mut store);
        let (fork, _) = store.fork_session(&source, Seq(5)).unwrap();
        let source_before = all_events(&store, &source);

        // The fork's own next turn continues the numbering: its `last_turn` came from the copy.
        let seqs = store
            .append(
                &fork,
                &[
                    turn_started_draft(100, 1),
                    turn_ended_draft(110, 1, TurnEndReason::Completed),
                ],
            )
            .unwrap();
        assert_eq!(seqs, vec![Seq(6), Seq(7)]);
        assert_eq!(
            store.session_summary(&fork).unwrap().last_turn,
            Some(TurnId(1))
        );
        assert_eq!(all_events(&store, &source), source_before);
        assert_eq!(store.session_summary(&source).unwrap().next_seq, Seq(10));
    }

    #[test]
    fn a_fork_survives_a_reopen_of_the_store() {
        let path = temp_db_path();
        let (source, fork) = {
            let mut store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
            let source = two_turn_source(&mut store);
            let (fork, _) = store.fork_session(&source, Seq(9)).unwrap();
            (source, fork)
        };

        let mut reopened = SessionStore::open(&path, Box::new(FixedClock::new(5_000))).unwrap();
        let (next_seq, repairs) = reopened.resume(&fork).unwrap();
        assert_eq!(next_seq, Seq(10));
        assert!(repairs.is_empty(), "a fork needs no repair: {repairs:?}");
        assert_eq!(
            reopened.session_summary(&fork).unwrap().forked_from,
            Some(ParentLink {
                session: source,
                at: Seq(9),
            })
        );
    }

    #[test]
    fn forking_at_seq_zero_copies_nothing_and_starts_a_blank_numbering() {
        let mut store = open_memory_store(1_000);
        let source = two_turn_source(&mut store);
        let (fork, next_seq) = store.fork_session(&source, Seq(0)).unwrap();
        assert_eq!(next_seq, Seq(1));
        assert_eq!(all_events(&store, &fork).len(), 1);
        let summary = store.session_summary(&fork).unwrap();
        assert_eq!((summary.last_turn, summary.last_step), (None, None));
    }

    #[test]
    fn fork_session_refuses_a_missing_source_and_a_point_past_the_log() {
        let mut store = open_memory_store(1_000);
        let source = two_turn_source(&mut store);
        let before = row_counts(&store, &source);

        match store.fork_session(&SessionId::new("nope"), Seq(1)) {
            Err(StoreError::UnknownSession(id)) => assert_eq!(id, SessionId::new("nope")),
            other => panic!("expected UnknownSession, got {other:?}"),
        }
        // The log ends at Seq(9): there is no Seq(10) to cut at.
        match store.fork_session(&source, Seq(10)) {
            Err(StoreError::Inconsistent { session, .. }) => assert_eq!(session, source),
            other => panic!("expected Inconsistent, got {other:?}"),
        }
        assert_eq!(
            row_counts(&store, &source),
            before,
            "a refusal creates nothing"
        );
        assert_eq!(store.open.len(), 1, "and loads nothing");
    }

    #[test]
    fn fork_session_refuses_a_source_written_under_another_event_schema() {
        let mut store = open_memory_store(1_000);
        let source = two_turn_source(&mut store);
        store
            .conn
            .execute(
                "UPDATE sessions SET schema_version = schema_version - 1 WHERE id = ?1",
                params![source.as_str()],
            )
            .unwrap();
        match store.fork_session(&source, Seq(5)) {
            Err(StoreError::EventSchemaVersion { session, .. }) => assert_eq!(session, source),
            other => panic!("expected EventSchemaVersion, got {other:?}"),
        }
    }

    #[test]
    fn a_closed_source_can_be_forked_but_never_through_the_event_that_closed_it() {
        let mut store = open_memory_store(1_000);
        let source = two_turn_source(&mut store);
        let ended = store
            .close_session(&source, SessionEndReason::Closed)
            .unwrap();
        assert_eq!(ended, Seq(10));
        let before = row_counts(&store, &source);

        match store.fork_session(&source, ended) {
            Err(StoreError::Inconsistent { session, .. }) => assert_eq!(session, source),
            other => panic!("expected Inconsistent, got {other:?}"),
        }
        assert_eq!(row_counts(&store, &source), before);

        let (fork, _) = store.fork_session(&source, Seq(9)).unwrap();
        let summary = store.session_summary(&fork).unwrap();
        assert!(!summary.closed, "the fork is a live session");
        store
            .append(&fork, &[turn_started_draft(200, 2)])
            .expect("and takes new events");
    }

    #[test]
    fn a_hidden_sessions_marker_is_never_copied_into_a_fork() {
        let mut store = open_memory_store(1_000);
        let source = two_turn_source(&mut store);
        let hidden = store.hide_session(&source).unwrap();
        assert_eq!(hidden, Seq(10));
        // `load` would reject a fork whose log holds a `SessionHidden` its row does not: the
        // copy must be refused before anything is written.
        match store.fork_session(&source, hidden) {
            Err(StoreError::Inconsistent { .. }) => {}
            other => panic!("expected Inconsistent, got {other:?}"),
        }
        assert_eq!(row_counts(&store, &source), (1, 0));
    }

    /// Test 6 of the brief: a failure halfway through the copy leaves no session row and no
    /// event rows. The failure is a SQLite trigger on the store's own connection that aborts the
    /// insert of the fork's fifth event, so the production code carries no test seam.
    #[test]
    fn a_failure_halfway_through_the_copy_leaves_no_session_row_and_no_event_rows() {
        let mut store = open_memory_store(1_000);
        let source = two_turn_source(&mut store);
        store
            .conn
            .execute_batch(
                "CREATE TRIGGER inject_a_failure BEFORE INSERT ON events WHEN NEW.seq = 4 \
                 BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
            )
            .unwrap();

        match store.fork_session(&source, Seq(9)) {
            Err(StoreError::Sqlite(error)) => {
                assert!(error.to_string().contains("injected failure"), "{error}");
            }
            other => panic!("expected the injected Sqlite failure, got {other:?}"),
        }
        assert_eq!(
            row_counts(&store, &source),
            (1, 0),
            "the source's row only: no fork row, no fork event rows"
        );
        assert_eq!(store.open.len(), 1, "no fork is resident either");

        // The store is not left wedged: with the failure gone the same fork succeeds.
        store
            .conn
            .execute_batch("DROP TRIGGER inject_a_failure;")
            .unwrap();
        let (fork, _) = store.fork_session(&source, Seq(9)).unwrap();
        assert_eq!(all_events(&store, &fork).len(), 10);
    }

    #[test]
    fn a_fork_that_cannot_be_loaded_back_leaves_nothing_of_itself_either() {
        let mut store = open_memory_store(1_000);
        let source = two_turn_source(&mut store);
        // Corrupt the fork's own row as it is inserted, so it commits cleanly and then fails the
        // `next_seq` check `load` makes — the one way a fork could exist after a failure.
        store
            .conn
            .execute_batch(
                "CREATE TRIGGER corrupt_the_fork AFTER INSERT ON sessions \
                 WHEN NEW.forked_from_session IS NOT NULL \
                 BEGIN UPDATE sessions SET next_seq = next_seq + 1 WHERE id = NEW.id; END;",
            )
            .unwrap();

        match store.fork_session(&source, Seq(9)) {
            Err(StoreError::Inconsistent { detail, .. }) => {
                assert!(detail.contains("next_seq"), "{detail}");
            }
            other => panic!("expected Inconsistent from the load, got {other:?}"),
        }
        assert_eq!(row_counts(&store, &source), (1, 0));
        assert_eq!(store.open.len(), 1);
    }
}
