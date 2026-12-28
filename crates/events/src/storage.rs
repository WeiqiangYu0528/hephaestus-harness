//! The storage/JSONL facade: the exact shapes `server` needs to put events in SQLite and to
//! implement `jsonl export` (docs/design.md 3.1).
//!
//! `events` never touches a disk or a database itself (Global Constraint 6) — everything
//! here either produces a value `server` can hand to its own I/O (`EventRow`, `to_row`,
//! `row_to_event`) or takes a caller-supplied `Read`/`Write` (`write_jsonl`, `read_jsonl`).

use std::collections::BTreeSet;
use std::io::{BufRead, Write};

use serde::{Deserialize, Serialize};

use crate::content::BlobHash;
use crate::event::{Event, EventBody};
use crate::ids::{Seq, SessionId, Timestamp};
use crate::log::{self, AppendError, EventLog};
use crate::surface_key::SurfaceKey;

/// Column-shaped view of one [`Event`] for the SQLite layer in `server`:
/// ```sql
/// CREATE TABLE events(
///   session TEXT NOT NULL, seq INTEGER NOT NULL, at INTEGER NOT NULL,
///   kind TEXT NOT NULL, surface INTEGER NOT NULL,
///   turn INTEGER, step INTEGER, lane INTEGER, slot INTEGER,
///   body TEXT NOT NULL,
///   PRIMARY KEY (session, seq));
/// CREATE INDEX events_surface ON events(session, surface, turn, step, lane, slot);
/// ```
/// The key is the COMPOSITE `(session, seq)`, not `seq` alone (spec §2.1): `Seq` is minted
/// per-session by each session's own `EventLog` (Global Constraint 3), so `Seq(0)` recurs once
/// per session — a bare `seq INTEGER PRIMARY KEY` would collide across every session but the
/// first.
/// `turn`/`step`/`lane`/`slot` exist so `ORDER BY` reproduces `SurfaceKey` order in SQL
/// without parsing JSON, and are populated only when this event occupies a
/// `SurfaceKey::Node` — `None` for `Preamble` and for every journal event, since neither
/// participates in surface ordering. `kind`/`surface` exist so the projection's input (every
/// surface row for a session) is an indexed scan.
#[derive(Clone, PartialEq, Debug)]
pub struct EventRow<'a> {
    /// This event's position in the log.
    pub seq: u64,
    /// The session this event belongs to.
    pub session: &'a str,
    /// When this event happened.
    pub at: u64,
    /// The wire discriminant of this event's payload.
    pub kind: &'static str,
    /// `true` if this event's payload is a `SurfaceEvent`.
    pub surface: bool,
    /// The turn this event's surface node belongs to, if it occupies one.
    pub turn: Option<u32>,
    /// The step this event's surface node belongs to, if it occupies one.
    pub step: Option<u32>,
    /// The lane this event's surface node occupies, as [`crate::surface_key::Lane::as_u8`].
    pub lane: Option<u8>,
    /// The slot this event's surface node occupies within its lane.
    pub slot: Option<u16>,
    /// This event's payload, as JSON text. Pre-1.0, schema churn must not require a
    /// migration per column.
    pub body: String,
}

impl Event {
    /// Column-shaped view of this event for the SQLite layer in `server`. See [`EventRow`]
    /// for the schema this projects onto.
    pub fn to_row(&self) -> Result<EventRow<'_>, serde_json::Error> {
        let key = self.surface().map(|s| s.op().key());
        let (turn, step, lane, slot) = match key {
            Some(SurfaceKey::Node { step, lane, slot }) => (
                Some(step.turn.0),
                Some(step.step),
                Some(lane.as_u8()),
                Some(slot),
            ),
            _ => (None, None, None, None),
        };
        Ok(EventRow {
            seq: self.seq.0,
            session: self.session.as_str(),
            at: self.at.0,
            kind: self.kind(),
            surface: self.is_surface(),
            turn,
            step,
            lane,
            slot,
            body: serde_json::to_string(&self.body)?,
        })
    }
}

/// Rebuilds an [`Event`] from its SQLite columns. The inverse of [`Event::to_row`]; `seq`,
/// `session`, and `at` come back from their own columns, `body_json` decodes to the payload.
pub fn row_to_event(
    seq: u64,
    session: &str,
    at: u64,
    body_json: &str,
) -> Result<Event, serde_json::Error> {
    let body: EventBody = serde_json::from_str(body_json)?;
    Ok(Event {
        seq: Seq(seq),
        session: SessionId::new(session),
        at: Timestamp(at),
        body,
    })
}

/// `jsonl export` (docs/design.md 3.1). One `Event` per line, log order. No header line —
/// session metadata (id, cwd, `SCHEMA_VERSION`, lineage) is the caller's to write alongside.
pub fn write_jsonl<W: Write>(log: &EventLog, w: &mut W) -> std::io::Result<()> {
    for event in log.events() {
        serde_json::to_writer(&mut *w, event)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        w.write_all(b"\n")?;
    }
    Ok(())
}

/// One line of a jsonl export's blob prologue (Ruling B5, Task 17), decoded. `events` has no
/// blobs table of its own to put these in (`events` never touches a disk, Global Constraint 6)
/// — [`read_jsonl`] hands them back to the caller (`SessionStore`, the only real importer)
/// alongside the `EventLog`, for it to store.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecodedBlob {
    /// This blob's content address. `events` has no hasher (Constraint 14) to verify it
    /// matches `data` once decoded — that check, like the address itself, is `server`'s job.
    pub hash: BlobHash,
    /// The media type, exactly as `blob/put` measured it at ingest.
    pub mime: String,
    /// Pixel width, measured from the bytes at ingest.
    pub width: u32,
    /// Pixel height, measured from the bytes at ingest.
    pub height: u32,
    /// The DECODED byte length — not `data`'s own (necessarily longer) base64 length.
    pub size: u64,
    /// The blob's bytes, base64-encoded exactly as `blob/get` would hand them back.
    pub data: String,
}

/// Failure decoding or replaying one line of a jsonl export. Line numbers are 1-based.
#[derive(Debug)]
pub enum JsonlError {
    /// The underlying reader failed.
    Io(std::io::Error),
    /// A line failed to parse as an `Event` or a blob-prologue line.
    Decode {
        /// The line that failed to parse.
        line: usize,
        /// The underlying decode error.
        source: serde_json::Error,
    },
    /// A decoded line violated an append invariant.
    Append {
        /// The line that was rejected.
        line: usize,
        /// The invariant it violated.
        source: AppendError,
    },
    /// An event referenced a `BlobHash` no earlier blob-prologue line carried (Ruling B5: "a
    /// missing hash is loud"). Always a PRIOR line relative to `line`, never the same one — a
    /// blob line and an event line are mutually exclusive per line, so what's missing is
    /// always a WHOLE prologue entry, never a same-line detail.
    MissingBlob {
        /// The event line that referenced the missing blob.
        line: usize,
        /// The hash no prologue line carried.
        hash: BlobHash,
    },
}

impl std::fmt::Display for JsonlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JsonlError::Io(e) => write!(f, "i/o error reading jsonl: {e}"),
            JsonlError::Decode { line, source } => {
                write!(f, "line {line}: failed to decode event: {source}")
            }
            JsonlError::Append { line, source } => {
                write!(f, "line {line}: rejected by append: {source}")
            }
            JsonlError::MissingBlob { line, hash } => {
                write!(
                    f,
                    "line {line}: references blob {hash:?}, which no earlier blob-prologue line carried"
                )
            }
        }
    }
}

impl std::error::Error for JsonlError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            JsonlError::Io(e) => Some(e),
            JsonlError::Decode { source, .. } => Some(source),
            JsonlError::Append { source, .. } => Some(source),
            JsonlError::MissingBlob { .. } => None,
        }
    }
}

/// Rebuilds an `EventLog` from a jsonl export, one line per `Event` — PLUS every blob-prologue
/// line the export carries (Ruling B5), returned separately for the caller to store (`events`
/// has no blobs table, Constraint 6). Every event line still goes through
/// `EventLog::append_event`, so a corrupt or hand-edited export cannot produce a log that
/// violates any append invariant — decoding a line is not enough to make it durable.
///
/// **A blob line is recognised by the presence of a `"blob"` key, checked BEFORE decoding
/// either shape** (server-crate.md §5.1's technique for `ServerMessage`, applied here): serde's
/// `untagged` would otherwise report a useless "data did not match any variant" on a line that
/// is neither. `Event` is `#[serde(deny_unknown_fields)]` and carries no `blob` field, so the
/// two shapes cannot collide — a legitimate `Event` line whose body happens to contain the
/// *string* `"blob"` somewhere still decodes as an `Event`, because the key this checks for is
/// a TOP-LEVEL object key, not a substring anywhere in the line.
///
/// **Missing-hash checking is per-line, not a post-pass**: every event line's own image
/// references are checked against the hashes decoded so far, the moment that line is read.
/// Ruling B5's "blobs first" ordering means every legitimate export already satisfies this by
/// construction; a hand-edited or truncated one is caught at the FIRST line that needed a hash
/// nothing earlier provided, named precisely by `JsonlError::MissingBlob`, never a silent hole.
pub fn read_jsonl<R: BufRead>(
    session: SessionId,
    r: R,
) -> Result<(EventLog, Vec<DecodedBlob>), JsonlError> {
    let mut event_log = EventLog::new(session);
    let mut blobs: Vec<DecodedBlob> = Vec::new();
    let mut known_hashes: BTreeSet<BlobHash> = BTreeSet::new();
    for (index, line) in r.lines().enumerate() {
        let line_number = index + 1;
        let line = line.map_err(JsonlError::Io)?;
        let value: serde_json::Value =
            serde_json::from_str(&line).map_err(|source| JsonlError::Decode {
                line: line_number,
                source,
            })?;

        if let Some(blob_value) = value.get("blob") {
            let decoded: DecodedBlob =
                serde_json::from_value(blob_value.clone()).map_err(|source| {
                    JsonlError::Decode {
                        line: line_number,
                        source,
                    }
                })?;
            known_hashes.insert(decoded.hash.clone());
            blobs.push(decoded);
            continue;
        }

        let event: Event = serde_json::from_value(value).map_err(|source| JsonlError::Decode {
            line: line_number,
            source,
        })?;
        for hash in log::body_referenced_blobs(&event.body) {
            if !known_hashes.contains(&hash) {
                return Err(JsonlError::MissingBlob {
                    line: line_number,
                    hash,
                });
            }
        }
        event_log
            .append_event(event)
            .map_err(|source| JsonlError::Append {
                line: line_number,
                source,
            })?;
    }
    Ok((event_log, blobs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{ContentBlock, SystemPrompt};
    use crate::ids::{StepId, ToolCallId, TurnId};
    use crate::journal::{
        ApprovalDecision, Delta, JournalEvent, SessionEndReason, TurnEndReason, TurnTrigger,
    };
    use crate::metrics::{LatencyPhase, MetricSample};
    use crate::projection::project;
    use crate::surface::{
        AssistantMessage, Preamble, Shadow, ShadowCause, ShadowOp, ShadowReplacement, StopReason,
        SurfaceEvent, ToolCallRef, ToolOutcome, ToolResult, UserMessage, UserOrigin,
    };
    use crate::surface_key::{Lane, SurfaceKey};

    /// Mints increasing `Timestamp`s so call sites don't have to.
    struct Clock(u64);

    impl Clock {
        fn new() -> Self {
            Clock(0)
        }

        fn append(&mut self, log: &mut EventLog, body: EventBody) -> Seq {
            let seq = log.append(Timestamp(self.0), body).unwrap();
            self.0 += 1;
            seq
        }
    }

    fn preamble_body() -> EventBody {
        EventBody::Surface(SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt("you are a helpful agent".to_string()),
            tools: vec![],
        }))
    }

    #[test]
    fn surface_row_carries_sort_columns() {
        let event = Event {
            seq: Seq(5),
            session: SessionId::new("s1"),
            at: Timestamp(100),
            body: EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 1,
                outcome: ToolOutcome::Ok { content: vec![] },
            })),
        };
        let row = event.to_row().unwrap();
        assert_eq!(row.turn, Some(0));
        assert_eq!(row.step, Some(0));
        assert_eq!(row.lane, Some(Lane::Results.as_u8()));
        assert_eq!(row.slot, Some(1));
        assert!(row.surface);
    }

    #[test]
    fn journal_row_has_no_sort_columns() {
        // Even a journal event that carries a `StepId` gets no sort columns: `turn`/`step`/
        // `lane`/`slot` exist to reproduce `SurfaceKey` order, and journal events never
        // participate in it.
        let event = Event {
            seq: Seq(0),
            session: SessionId::new("s1"),
            at: Timestamp(0),
            body: EventBody::Journal(JournalEvent::StepStarted {
                step: StepId::new(3, 4),
            }),
        };
        let row = event.to_row().unwrap();
        assert_eq!(row.turn, None);
        assert_eq!(row.step, None);
        assert_eq!(row.lane, None);
        assert_eq!(row.slot, None);
        assert!(!row.surface);
    }

    #[test]
    fn preamble_row_has_no_step_columns() {
        let event = Event {
            seq: Seq(0),
            session: SessionId::new("s1"),
            at: Timestamp(0),
            body: preamble_body(),
        };
        let row = event.to_row().unwrap();
        assert!(row.surface);
        assert_eq!(row.turn, None);
        assert_eq!(row.step, None);
        assert_eq!(row.lane, None);
        assert_eq!(row.slot, None);
    }

    #[test]
    fn row_round_trip() {
        let original = Event {
            seq: Seq(7),
            session: SessionId::new("s1"),
            at: Timestamp(123),
            body: EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step: StepId::new(0, 2),
                content: vec![ContentBlock::text("hi")],
                calls: vec![ToolCallRef {
                    id: ToolCallId::new("t1"),
                    slot: 0,
                    name: "read".to_string(),
                    args: serde_json::json!({"path": "a.txt"}),
                }],
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![Seq(3), Seq(4)],
            })),
        };

        let row = original.to_row().unwrap();
        let rebuilt = row_to_event(row.seq, row.session, row.at, &row.body).unwrap();
        assert_eq!(rebuilt, original);
    }

    /// Appends every kind of event a 25-line jsonl round trip needs to exercise: all five
    /// `SurfaceEvent` variants, and at least eight distinct `JournalEvent` kinds.
    fn build_mixed_log() -> EventLog {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut clock = Clock::new();

        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::SessionStarted {
                cwd: "/repo".to_string(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            }),
        );
        clock.append(&mut log, preamble_body());
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(0),
                trigger: TurnTrigger::UserInput,
            }),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::StepStarted {
                step: StepId::new(0, 0),
            }),
        );
        clock.append(
            &mut log,
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("fix the failing test")],
            })),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::RequestStarted {
                step: StepId::new(0, 0),
                model: "claude".to_string(),
                prefix_digest: "a1".to_string(),
                params_digest: "p1".to_string(),
            }),
        );
        let delta_seq = clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::StreamDelta {
                step: StepId::new(0, 0),
                block: 0,
                delta: Delta::Text {
                    text: "on it".to_string(),
                },
            }),
        );
        clock.append(
            &mut log,
            EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step: StepId::new(0, 0),
                content: vec![ContentBlock::text("on it")],
                calls: vec![ToolCallRef {
                    id: ToolCallId::new("t1"),
                    slot: 0,
                    name: "read".to_string(),
                    args: serde_json::json!({}),
                }],
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![delta_seq],
            })),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 0,
                name: "read".to_string(),
                args: serde_json::json!({}),
            }),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::RequestFinished {
                step: StepId::new(0, 0),
                stop_reason: StopReason::ToolUse,
            }),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::ApprovalRequested {
                call: ToolCallId::new("t1"),
                summary: "reads a file".to_string(),
                policy: "fs-read".to_string(),
            }),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::ApprovalDecided {
                call: ToolCallId::new("t1"),
                decision: ApprovalDecision::AllowOnce,
            }),
        );
        clock.append(
            &mut log,
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 0,
                outcome: ToolOutcome::Ok {
                    content: vec![ContentBlock::text("fn foo() { ... }")],
                },
            })),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::ToolCallFinished {
                call: ToolCallId::new("t1"),
                started_at: crate::Timestamp(1),
                process: Some(crate::CheckProcess::Exited { code: 7 }),
                duration_ms: 120,
            }),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::ToolProgress {
                call: ToolCallId::new("t1"),
                message: "50% done".to_string(),
            }),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::Metric {
                sample: MetricSample::Latency {
                    phase: LatencyPhase::Request,
                    ms: 500,
                },
            }),
        );
        clock.append(
            &mut log,
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Supersede {
                    target: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
                },
                replacement: ShadowReplacement::ToolResult {
                    content: vec![ContentBlock::text("preview")],
                },
                cause: ShadowCause::OversizedOutput {
                    path: "/tmp/out".to_string(),
                    bytes: 4096,
                    tokens: 512,
                },
            })),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::StepEnded {
                step: StepId::new(0, 0),
            }),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::TurnEnded {
                turn: TurnId(0),
                reason: TurnEndReason::Completed,
            }),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(1),
                trigger: TurnTrigger::FollowUp,
            }),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::StepStarted {
                step: StepId::new(1, 0),
            }),
        );
        clock.append(
            &mut log,
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(1, 0),
                slot: 0,
                origin: UserOrigin::FollowUp,
                content: vec![ContentBlock::text("thanks")],
            })),
        );
        clock.append(
            &mut log,
            EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step: StepId::new(1, 0),
                content: vec![ContentBlock::text("you're welcome")],
                calls: vec![],
                stop_reason: StopReason::EndTurn,
                source_deltas: vec![],
            })),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::StepEnded {
                step: StepId::new(1, 0),
            }),
        );
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::SessionEnded {
                reason: SessionEndReason::Closed,
            }),
        );

        assert_eq!(log.len(), 25, "fixture drifted from the intended 25 events");
        log
    }

    #[test]
    fn jsonl_round_trip_is_exact() {
        let log = build_mixed_log();

        let mut buf: Vec<u8> = Vec::new();
        write_jsonl(&log, &mut buf).unwrap();

        let (read_back, blobs) = read_jsonl(log.session().clone(), buf.as_slice()).unwrap();

        assert_eq!(read_back.events(), log.events());
        assert_eq!(project(&read_back), project(&log));
        assert!(blobs.is_empty(), "the mixed-log fixture carries no images");
    }

    /// Task 17, test 6: the presence of a top-level `"blob"` KEY is what `read_jsonl` checks,
    /// not the substring `"blob"` occurring anywhere in the line. `write_jsonl` never emits a
    /// prologue itself (that's `SessionStore::export_jsonl`'s job) — this drives `read_jsonl`
    /// directly against a plain `Event` line whose own text just happens to contain the word.
    #[test]
    fn a_blob_line_is_recognised_by_its_key_before_decoding() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut clock = Clock::new();
        clock.append(&mut log, preamble_body());
        clock.append(
            &mut log,
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text(
                    "this text mentions blob but carries no such top-level key",
                )],
            })),
        );

        let mut buf: Vec<u8> = Vec::new();
        write_jsonl(&log, &mut buf).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert!(
            text.contains("blob"),
            "fixture must actually contain the substring \"blob\": {text}"
        );

        let (read_back, blobs) = read_jsonl(log.session().clone(), text.as_bytes()).unwrap();
        assert_eq!(read_back.events(), log.events());
        assert!(blobs.is_empty(), "no line here is a blob-prologue line");
    }

    /// Task 17, test 3: an event referencing a `BlobHash` no earlier blob-prologue line
    /// carried is `JsonlError::MissingBlob`, loud, not silently dropped or replayed with a
    /// dangling reference (Ruling B5: "a missing hash is loud", the same stance as
    /// `SeqOutOfOrder`). `write_jsonl` itself never writes a prologue (unchanged), so this
    /// drives `read_jsonl` against exactly the malformed shape a hand-edited or truncated
    /// export would produce: an `Image` reference with nothing ahead of it that decoded it.
    #[test]
    fn a_prologue_missing_a_referenced_hash_is_missing_blob_not_a_silent_hole() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut clock = Clock::new();
        clock.append(&mut log, preamble_body());
        clock.append(
            &mut log,
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::Image {
                    hash: BlobHash::new("missing-hash"),
                    mime: "image/png".to_string(),
                    width: 1,
                    height: 1,
                }],
            })),
        );

        let mut buf: Vec<u8> = Vec::new();
        write_jsonl(&log, &mut buf).unwrap();

        let err = read_jsonl(log.session().clone(), buf.as_slice()).unwrap_err();
        match err {
            JsonlError::MissingBlob { hash, line } => {
                assert_eq!(hash, BlobHash::new("missing-hash"));
                assert_eq!(line, 2, "the preamble is line 1; the image is line 2");
            }
            other => panic!("expected MissingBlob, got {other:?}"),
        }
    }

    #[test]
    fn jsonl_is_deterministic() {
        let log = build_mixed_log();

        let mut first: Vec<u8> = Vec::new();
        write_jsonl(&log, &mut first).unwrap();
        let mut second: Vec<u8> = Vec::new();
        write_jsonl(&log, &mut second).unwrap();

        assert_eq!(first, second);
    }

    #[test]
    fn jsonl_rejects_a_corrupt_line() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut clock = Clock::new();
        clock.append(&mut log, preamble_body());
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::StepStarted {
                step: StepId::new(0, 0),
            }),
        );

        let mut buf: Vec<u8> = Vec::new();
        write_jsonl(&log, &mut buf).unwrap();
        let text = String::from_utf8(buf).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);

        // Inject an unknown top-level field into line 2 — `deny_unknown_fields` should reject
        // it on decode.
        let corrupted = format!("{}\"bogus\":true}}", &lines[1][..lines[1].len() - 1]);
        lines[1] = &corrupted;
        let corrupted_text = lines.join("\n") + "\n";

        let err = read_jsonl(SessionId::new("s1"), corrupted_text.as_bytes()).unwrap_err();
        match err {
            JsonlError::Decode { line, .. } => assert_eq!(line, 2),
            other => panic!("expected JsonlError::Decode, got {other:?}"),
        }
    }

    #[test]
    fn jsonl_rejects_an_inverted_range() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut clock = Clock::new();
        clock.append(&mut log, preamble_body());
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::CompactionStarted {
                range: crate::surface_key::SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3))
                    .unwrap(),
                strategy: crate::journal::CompactionStrategy::Prune,
            }),
        );

        let mut buf: Vec<u8> = Vec::new();
        write_jsonl(&log, &mut buf).unwrap();
        let text = String::from_utf8(buf).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);

        let original_range =
            r#""range":{"from":{"turn":0,"step":0},"through":{"turn":0,"step":3}}"#;
        let inverted_range =
            r#""range":{"from":{"turn":1,"step":0},"through":{"turn":0,"step":0}}"#;
        assert!(
            lines[1].contains(original_range),
            "fixture line did not contain the expected range JSON: {}",
            lines[1]
        );
        let corrupted = lines[1].replace(original_range, inverted_range);
        lines[1] = &corrupted;
        let corrupted_text = lines.join("\n") + "\n";

        let err = read_jsonl(SessionId::new("s1"), corrupted_text.as_bytes()).unwrap_err();
        match err {
            JsonlError::Decode { line, .. } => assert_eq!(line, 2),
            other => panic!("expected JsonlError::Decode, got {other:?}"),
        }
    }

    #[test]
    fn jsonl_rejects_an_out_of_order_line() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let mut clock = Clock::new();
        clock.append(&mut log, preamble_body());
        clock.append(
            &mut log,
            EventBody::Journal(JournalEvent::StepStarted {
                step: StepId::new(0, 0),
            }),
        );
        clock.append(
            &mut log,
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("hi")],
            })),
        );

        let mut buf: Vec<u8> = Vec::new();
        write_jsonl(&log, &mut buf).unwrap();
        let text = String::from_utf8(buf).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        lines.swap(1, 2);
        let swapped_text = lines.join("\n") + "\n";

        let err = read_jsonl(SessionId::new("s1"), swapped_text.as_bytes()).unwrap_err();
        match err {
            JsonlError::Append { line, source } => {
                assert_eq!(line, 2);
                assert!(matches!(source, AppendError::SeqOutOfOrder { .. }));
            }
            other => panic!("expected JsonlError::Append, got {other:?}"),
        }
    }
}
