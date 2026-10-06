//! The error vocabulary: a coarse routing `code` plus the typed `data` that keeps the full
//! `events` taxonomy on the wire (docs/design/server-crate.md §5.6).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use hephaestus_events::{
    AppendError, BlobHash, DrainMode, LogViolation, Seq, SessionId, TurnId, VcsStatus,
};

use crate::rpc::{ApprovalId, Capability, QuestionId};

/// One JSON-RPC error response payload.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct RpcError {
    /// Routing category. See `codes` and `ErrorData::code`.
    pub code: i32,
    /// Human-readable text; never machine-matched — match on `data` instead.
    pub message: String,
    /// The typed value. This is where the taxonomy survives the numeric code.
    pub data: Option<ErrorData>,
}

/// Standard JSON-RPC codes, plus this protocol's application categories.
pub mod codes {
    /// The line was not valid JSON.
    pub const PARSE_ERROR: i32 = -32700;
    /// The envelope was malformed: a bad shape, a batch, a client notification, or a method
    /// sent before `initialize`.
    pub const INVALID_REQUEST: i32 = -32600;
    /// The method is not in this protocol version at all.
    pub const METHOD_NOT_FOUND: i32 = -32601;
    /// `params` failed to decode.
    pub const INVALID_PARAMS: i32 = -32602;
    /// A bug.
    pub const INTERNAL_ERROR: i32 = -32603;
    // Application categories, in JSON-RPC's implementation-defined server-error range.
    /// The method exists in this protocol version; this build does not serve it.
    pub const NOT_YET_SERVED: i32 = -32000;
    /// Unknown, already-existing, closed, or poisoned session.
    pub const SESSION: i32 = -32001;
    /// A protocol, DB schema, or event schema version mismatch.
    pub const VERSION_MISMATCH: i32 = -32002;
    /// An `events::AppendError`.
    pub const APPEND_REJECTED: i32 = -32003;
    /// Residual `LogViolation`s remained after crash recovery.
    pub const RECOVERY_FAILED: i32 = -32004;
    /// A SQLite, JSON, or IO failure.
    pub const STORAGE: i32 = -32005;
    /// Not subscribed.
    pub const SUBSCRIPTION: i32 = -32006;
    /// Unknown approval id, or (`ErrorData::Question`) unknown question id.
    pub const APPROVAL: i32 = -32007;
    /// The session exists; the thing asked for inside it does not.
    pub const NOT_FOUND: i32 = -32008;
    /// A `turn/steer` was refused because its `drain` disagrees with the running session's
    /// configured `DrainMode` (docs/design/server-crate.md §6.4.5b). A tenth category because
    /// its client action — "fix the steer and resend" — matches none of the nine above.
    pub const STEER_REJECTED: i32 = -32009;
    /// A turn is already running where one was asked for (docs/design/concurrent-turns.md
    /// §4.3). An eleventh category: the exact inverse of `NOT_FOUND` in spirit ("the session
    /// exists and is busy," not "the thing asked for does not exist"), so it is not folded into
    /// that category the way `SteerRejected` was folded away from it (concurrent-turns-plan.md
    /// Task 6).
    pub const TURN_IN_FLIGHT: i32 = -32010;
}

/// The typed value behind `RpcError::data` — the full taxonomy the numeric `code` only
/// coarsely routes (docs/design/server-crate.md §5.6).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ErrorData {
    /// A method other than `initialize` arrived before the handshake completed.
    NotInitialized,
    /// The envelope itself was malformed in a way `code` alone can't describe.
    BadFrame {
        /// A human-readable description of what was wrong.
        detail: String,
    },
    /// The method exists in this protocol version; this build does not serve it. NOT the same
    /// as `METHOD_NOT_FOUND` — see `not_yet_served_is_not_method_not_found`.
    NotYetServed {
        /// The capability the method belongs to.
        capability: Capability,
    },
    /// A session-scoped failure.
    Session {
        /// The session in question.
        session: SessionId,
        /// What went wrong with it.
        state: SessionErrorKind,
    },
    /// A protocol, DB schema, or event schema version mismatch.
    VersionMismatch {
        /// Which version disagreed.
        which: VersionKind,
        /// The version found.
        found: u32,
        /// The version expected.
        expected: u32,
    },
    /// The FULL typed rejection — all sixteen `AppendError` variants, structured.
    AppendRejected {
        /// The session the append was rejected against.
        session: SessionId,
        /// The rejection itself.
        error: AppendError,
    },
    /// The FULL residual violation list.
    RecoveryFailed {
        /// The session crash recovery could not fully repair.
        session: SessionId,
        /// The violations that remained after repair.
        violations: Vec<LogViolation>,
    },
    /// A SQLite, JSON, or IO failure.
    Storage {
        /// A human-readable description.
        detail: String,
        /// The underlying `std::io::ErrorKind`, when the failure came from IO.
        io_kind: Option<String>,
    },
    /// A subscription-related failure: not subscribed.
    Subscription {
        /// The session that was not subscribed.
        session: SessionId,
    },
    /// An `approval/respond` naming an unknown approval id.
    Approval {
        /// The unknown approval id.
        approval: ApprovalId,
    },
    /// `log/eventsBySeq` naming seqs the log does not hold — carries the MISSING subset.
    /// NOT -32602: those params decoded fine. NOT -32001: that category is session lifecycle.
    UnknownSeq {
        /// The session the seqs were requested against.
        session: SessionId,
        /// The requested seqs that are not present in the log — the missing subset, not the
        /// requested set.
        seqs: Vec<Seq>,
    },
    /// `turn/steer` or `turn/interrupt` against a session with no turn running
    /// (docs/design/server-crate.md §6.4.4). The `NOT_FOUND` charter fits — "the session
    /// exists; the thing asked for inside it does not" — and idempotent success was rejected:
    /// it would claim an effect that did not happen.
    NoActiveTurn {
        /// The session that has no running turn.
        session: SessionId,
    },
    /// A turn is already running where one was asked for (docs/design/concurrent-turns.md
    /// §4.3). Answers `turn/submit` on a busy session, `turn/submit` when `[concurrency]
    /// max_turns` are already running, and `session/close`/`session/delete`/`log/append`/
    /// `turn/compact`/`session/resume` against a session with a live turn (or, for
    /// `session/close`/`session/delete`, a live descendant turn) — concurrent-turns.md
    /// §4.2/§4.2.1's one typed refusal, one category. The exact inverse of `NoActiveTurn`, and
    /// deliberately NOT an idempotent success or an implicit steer: the client decides which it
    /// meant (concurrent-turns-plan.md Task 6).
    TurnInFlight {
        /// The session that is busy.
        session: SessionId,
    },
    /// A `turn/steer` whose `drain` disagrees with the running session's configured
    /// `DrainMode` (docs/design/server-crate.md §6.4.5b): refusal, not reinterpretation —
    /// silently applying the configured mode would be dishonest about what was asked.
    SteerRejected {
        /// The session the steer named.
        session: SessionId,
        /// The `DrainMode` the steer asked for.
        requested: DrainMode,
        /// The `DrainMode` the running session was configured with.
        configured: DrainMode,
    },
    /// `blob/get` naming a hash the `blobs` table does not hold (Task 15, spec §2.4). The
    /// `NOT_FOUND` charter fits — "the session exists; the thing asked for does not" — here,
    /// the *thing* asked for. Deliberately NOT `-32602`: the params decoded perfectly, the
    /// hash just names nothing.
    UnknownBlob {
        /// The hash that was requested.
        hash: BlobHash,
    },
    /// `turn/diff` naming a turn with no derivable snapshot: the turn has no
    /// `WorkspaceSnapshotted` event, its status was not `Captured`, or the refs it names are
    /// gone (docs/design/diffs.md §4.1's named cost, §5.5). Carries WHICH, so the client
    /// renders a reason rather than a blank. Deliberately NOT `-32602`: the params decoded
    /// perfectly — same charter as `UnknownSeq`/`UnknownBlob`, "the thing asked for does not
    /// exist".
    NoSnapshot {
        /// The session the turn belongs to.
        session: SessionId,
        /// The turn that has no derivable diff.
        turn: TurnId,
        /// Which of the three ways this can fail.
        ///
        /// Boxed (clippy's own `result_large_err` suggestion, tripped by `NotCaptured`'s
        /// nested `VcsStatus`, whose `Captured`-shaped payload of three `String`/`ObjectId`
        /// fields is the single largest thing any `ErrorData` variant carries): every function
        /// returning `Result<_, RpcError>` — `transport::read_message` today — pays for the
        /// largest `ErrorData` variant on every call, so one oversized variant taxes every
        /// other error path. `Box<T>` is wire-transparent both ways: `serde`'s blanket impl
        /// serializes/deserializes through it exactly as if it were `T`, and `ts-rs`'s
        /// `impl<T: TS> TS for Box<T>` emits the identical TypeScript type — the boxing is a
        /// Rust-side layout fact, invisible on the wire.
        reason: Box<NoSnapshotReason>,
    },
    /// `turn/submit.skills` (or `skill/list`'s own resolution logic) naming a skill this
    /// session's project does not have (docs/design/skills.md §7.1/§7.2, Ruling S13). Carries
    /// `known` — the full list of names a fresh scan DID find — because the client that asked
    /// is the client that will render "did you mean"; returning it costs nothing (it is
    /// already in hand from the same scan) and saves a round trip at exactly the moment the
    /// user is confused. Deliberately NOT `-32602`: the params decoded perfectly, the name
    /// just names nothing — the same charter as `UnknownSeq`/`UnknownBlob`/`NoSnapshot`.
    UnknownSkill {
        /// The name that did not resolve.
        name: String,
        /// Every name a fresh scan of this session's project DID find, for "did you mean".
        known: Vec<String>,
    },
    /// `turn/submit.skills` naming a skill that resolved (it IS in a fresh scan) but whose
    /// `SKILL.md` could not be read live — a race between the scan and the read, permissions,
    /// or any other IO failure (docs/design/skills.md §5.3). Distinct from `UnknownSkill`: the
    /// name is good, the harness simply could not produce the body it names. Categorized under
    /// `STORAGE` (unlike `UnknownSkill`'s `NOT_FOUND`): this IS an IO failure reading a file,
    /// not a lookup miss against a set of known names.
    SkillUnreadable {
        /// The skill whose body could not be read.
        name: String,
        /// Why, human-readable (the same convention `Storage::detail` already uses).
        reason: String,
    },
    /// A `question/respond` naming an unknown or already-resolved question id — the
    /// `ErrorData::Approval` shape for the `ask_user` tool's questions. It is also what a second
    /// answer to a question another connection already answered gets: the first valid answer won,
    /// and the question no longer exists. A malformed answer to a question that is still pending
    /// is NOT this: that is `-32602`, and the question stays open.
    Question {
        /// The unknown or already-resolved question id.
        question: QuestionId,
    },
}

/// Why `turn/diff` could not derive a diff for the named turn (docs/design/diffs.md §5.5).
/// Exhaustive matches, no `_` arm (Global Constraint 18 of diffs-plan.md): a new reason must be
/// a compile error everywhere this type is matched.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum NoSnapshotReason {
    /// The turn has no `WorkspaceSnapshotted` event at all.
    NoSuchTurn,
    /// The turn's `WorkspaceSnapshotted` event was recorded, but its status was not
    /// `Captured` — carries the honest label instead (diffs.md §3).
    NotCaptured {
        /// What happened instead of a capture.
        status: VcsStatus,
    },
    /// `git` reports the objects the event named are gone — the refs were deleted or expired
    /// after capture (docs/design/diffs.md §4.1's named cost).
    RefsMissing,
}

impl ErrorData {
    /// The number of members in the closed set (web-client-plan.md Task 10/11 coordinator
    /// addendum item 5's kinds.ts census mandate). current+2 over the pre-Task-11 value of 15
    /// (skills-plan.md Task 11, docs/design/skills.md §7.2, Global Constraint 17 — a delta,
    /// captured here rather than remembered from an earlier spec): `UnknownSkill` and
    /// `SkillUnreadable` are the two additions.
    ///
    /// 17 -> 18 (concurrent-turns-plan.md Task 6, docs/design/concurrent-turns.md §4.3, §8.1 —
    /// a delta, never a literal, per Global Constraint 14 of that plan): `TurnInFlight` is the
    /// one addition.
    ///
    /// 18 -> 19 (the ask_user spec, 2026-10-06 — a delta, never a literal): `Question` is the one
    /// addition, answering a `question/respond` for an id that is not pending. `Approval` could
    /// not be reused: it carries an `ApprovalId`, and a question has its own id space.
    pub const VARIANTS: usize = 19;

    /// The wire discriminant of every member, in declaration order — the `#[serde(tag =
    /// "kind")]` value each variant serializes as.
    pub const NAMES: [&'static str; Self::VARIANTS] = [
        "not_initialized",
        "bad_frame",
        "not_yet_served",
        "session",
        "version_mismatch",
        "append_rejected",
        "recovery_failed",
        "storage",
        "subscription",
        "approval",
        "unknown_seq",
        "no_active_turn",
        "turn_in_flight",
        "steer_rejected",
        "unknown_blob",
        "no_snapshot",
        "unknown_skill",
        "skill_unreadable",
        "question",
    ];

    /// The wire discriminant of this value. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str {
        match self {
            ErrorData::NotInitialized => "not_initialized",
            ErrorData::BadFrame { .. } => "bad_frame",
            ErrorData::NotYetServed { .. } => "not_yet_served",
            ErrorData::Session { .. } => "session",
            ErrorData::VersionMismatch { .. } => "version_mismatch",
            ErrorData::AppendRejected { .. } => "append_rejected",
            ErrorData::RecoveryFailed { .. } => "recovery_failed",
            ErrorData::Storage { .. } => "storage",
            ErrorData::Subscription { .. } => "subscription",
            ErrorData::Approval { .. } => "approval",
            ErrorData::UnknownSeq { .. } => "unknown_seq",
            ErrorData::NoActiveTurn { .. } => "no_active_turn",
            ErrorData::TurnInFlight { .. } => "turn_in_flight",
            ErrorData::SteerRejected { .. } => "steer_rejected",
            ErrorData::UnknownBlob { .. } => "unknown_blob",
            ErrorData::NoSnapshot { .. } => "no_snapshot",
            ErrorData::UnknownSkill { .. } => "unknown_skill",
            ErrorData::SkillUnreadable { .. } => "skill_unreadable",
            ErrorData::Question { .. } => "question",
        }
    }
}

#[cfg(test)]
mod error_data_census_tests {
    use super::*;

    /// Pins `ErrorData::NAMES` against every real variant's `kind()`.
    #[test]
    fn kind_matches_names() {
        let values = [
            ErrorData::NotInitialized,
            ErrorData::BadFrame {
                detail: String::new(),
            },
            ErrorData::NotYetServed {
                capability: Capability::Approvals,
            },
            ErrorData::Session {
                session: SessionId::new("s"),
                state: SessionErrorKind::Unknown,
            },
            ErrorData::VersionMismatch {
                which: VersionKind::Protocol,
                found: 1,
                expected: 2,
            },
            ErrorData::AppendRejected {
                session: SessionId::new("s"),
                error: AppendError::PreambleAlreadyPresent,
            },
            ErrorData::RecoveryFailed {
                session: SessionId::new("s"),
                violations: vec![],
            },
            ErrorData::Storage {
                detail: String::new(),
                io_kind: None,
            },
            ErrorData::Subscription {
                session: SessionId::new("s"),
            },
            ErrorData::Approval {
                approval: ApprovalId(0),
            },
            ErrorData::UnknownSeq {
                session: SessionId::new("s"),
                seqs: vec![],
            },
            ErrorData::NoActiveTurn {
                session: SessionId::new("s"),
            },
            ErrorData::TurnInFlight {
                session: SessionId::new("s"),
            },
            ErrorData::SteerRejected {
                session: SessionId::new("s"),
                requested: DrainMode::OneAtATime,
                configured: DrainMode::OneAtATime,
            },
            ErrorData::UnknownBlob {
                hash: BlobHash::new("h"),
            },
            ErrorData::NoSnapshot {
                session: SessionId::new("s"),
                turn: TurnId(0),
                reason: Box::new(NoSnapshotReason::NoSuchTurn),
            },
            ErrorData::UnknownSkill {
                name: "no-such-skill".to_string(),
                known: vec!["code-review".to_string()],
            },
            ErrorData::SkillUnreadable {
                name: "code-review".to_string(),
                reason: "NotFound".to_string(),
            },
            ErrorData::Question {
                question: QuestionId(0),
            },
        ];
        let kinds: Vec<&'static str> = values.iter().map(ErrorData::kind).collect();
        assert_eq!(kinds, ErrorData::NAMES);
    }
}

/// What went wrong with a session, named by `ErrorData::Session`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SessionErrorKind {
    /// No session with that id exists.
    Unknown,
    /// A session with that id already exists.
    Exists,
    /// The session is closed.
    Closed,
    /// The session's in-memory state was poisoned by a prior panic.
    Poisoned,
    /// Session EXISTS on disk but is not resident in memory. Distinct from `Unknown` because
    /// the client actions differ absolutely: "call `session/resume`, then retry" vs "stop
    /// asking". Conflating them pushes clients into speculative resumes — and `session/resume`
    /// runs crash recovery, so a client auto-retrying a READ would mutate the log.
    NotLoaded,
    /// `session/delete` on a session already hidden (Task 18). Mirrors `Closed` exactly: the
    /// request asked for a state transition that cannot happen, and idempotent success would
    /// claim an effect that did not occur (server-crate.md §6.4.4's stance).
    Hidden,
}

/// Which version disagreed, named by `ErrorData::VersionMismatch`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum VersionKind {
    /// `PROTOCOL_VERSION`.
    Protocol,
    /// The on-disk schema version SQLite storage carries.
    DbSchema,
    /// `hephaestus_events::SCHEMA_VERSION`.
    EventSchema,
}

impl ErrorData {
    /// THE single definition of the code mapping. Exhaustive match, NO `_` arm — a new
    /// variant is a compile error until it is given a category.
    pub fn code(&self) -> i32 {
        match self {
            ErrorData::NotInitialized | ErrorData::BadFrame { .. } => codes::INVALID_REQUEST,
            ErrorData::NotYetServed { .. } => codes::NOT_YET_SERVED,
            ErrorData::Session { .. } => codes::SESSION,
            ErrorData::VersionMismatch { .. } => codes::VERSION_MISMATCH,
            ErrorData::AppendRejected { .. } => codes::APPEND_REJECTED,
            ErrorData::RecoveryFailed { .. } => codes::RECOVERY_FAILED,
            ErrorData::Storage { .. } => codes::STORAGE,
            ErrorData::Subscription { .. } => codes::SUBSCRIPTION,
            ErrorData::Approval { .. } => codes::APPROVAL,
            ErrorData::UnknownSeq { .. } | ErrorData::NoActiveTurn { .. } => codes::NOT_FOUND,
            ErrorData::SteerRejected { .. } => codes::STEER_REJECTED,
            // concurrent-turns-plan.md Task 6, docs/design/concurrent-turns.md §4.3: its own
            // eleventh category, not folded into `NOT_FOUND` — the session exists and is BUSY,
            // the inverse charter from `NoActiveTurn`'s "the session exists; the thing asked
            // for inside it does not."
            ErrorData::TurnInFlight { .. } => codes::TURN_IN_FLIGHT,
            ErrorData::UnknownBlob { .. } => codes::NOT_FOUND,
            // Task 8 (diffs-plan.md), diffs.md §5.5: no new numeric code — same charter as
            // `UnknownSeq`/`UnknownBlob`, "the session exists; the thing asked for inside it
            // does not".
            ErrorData::NoSnapshot { .. } => codes::NOT_FOUND,
            // Task 11 (skills-plan.md), skills.md §7.2: no new numeric code — same charter as
            // `UnknownSeq`/`UnknownBlob`/`NoSnapshot`, "the params decoded fine; the name just
            // names nothing".
            ErrorData::UnknownSkill { .. } => codes::NOT_FOUND,
            // Distinct from `UnknownSkill`: the name resolved, the body simply could not be
            // read — an IO failure, not a lookup miss, so it reuses `STORAGE` rather than
            // `NOT_FOUND` (this variant's own doc comment has the full reasoning).
            ErrorData::SkillUnreadable { .. } => codes::STORAGE,
            // The ask_user spec: `approval/respond`'s answer for an id that is not pending, for
            // `question/respond` — the same `-32007` category, no new numeric code, so a client
            // that routes on the code treats a stale answer to either kind of prompt alike.
            ErrorData::Question { .. } => codes::APPROVAL,
        }
    }
}

impl RpcError {
    /// Builds from typed data, taking the code from `data.code()` so the two can never
    /// disagree. This is the ONLY way to construct an application error.
    pub fn from_data(data: ErrorData, message: impl Into<String>) -> Self {
        RpcError {
            code: data.code(),
            message: message.into(),
            data: Some(data),
        }
    }

    /// Envelope-level: the line was not valid JSON.
    pub fn parse_error(detail: impl Into<String>) -> Self {
        RpcError {
            code: codes::PARSE_ERROR,
            message: detail.into(),
            data: None,
        }
    }

    /// Envelope-level: the raw NDJSON line exceeded the reader's frame-length cap before it was
    /// ever fully buffered, let alone parsed (Task 14, spec §2.4; `server::transport`'s
    /// `MAX_FRAME_BYTES`, the only caller). Coded `-32700` like [`Self::parse_error`] — the
    /// oversized line never became parseable JSON, semantically, and this fires earlier than
    /// even the UTF-8 check — rather than through [`Self::from_data`]'s `data.code()`
    /// derivation, which maps `ErrorData::BadFrame` to `-32600` for every other caller (see
    /// `ErrorData::code`). No new variant: this reuses `BadFrame`'s existing `detail` field so a
    /// client tells "too big" apart from "not JSON" without matching `message` text.
    pub fn frame_too_large(detail: impl Into<String>) -> Self {
        let detail = detail.into();
        RpcError {
            code: codes::PARSE_ERROR,
            message: detail.clone(),
            data: Some(ErrorData::BadFrame { detail }),
        }
    }

    /// Envelope-level: a malformed request — bad shape, a batch, a client notification, or a
    /// method sent before `initialize`.
    pub fn invalid_request(detail: impl Into<String>) -> Self {
        RpcError {
            code: codes::INVALID_REQUEST,
            message: detail.into(),
            data: None,
        }
    }

    /// Envelope-level: `method` names something outside this protocol version entirely.
    pub fn method_not_found(method: &str) -> Self {
        RpcError {
            code: codes::METHOD_NOT_FOUND,
            message: format!("method not found: {method}"),
            data: None,
        }
    }

    /// Envelope-level: `params` failed to decode.
    pub fn invalid_params(detail: impl Into<String>) -> Self {
        RpcError {
            code: codes::INVALID_PARAMS,
            message: detail.into(),
            data: None,
        }
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

#[cfg(test)]
mod tests {
    use hephaestus_events::{Lane, StepId, SurfaceKey, ToolCallId};

    use super::*;

    fn sample_session() -> SessionId {
        SessionId::new("s1")
    }

    /// One value of every `ErrorData` variant, unit and field-carrying alike.
    fn all_error_data() -> Vec<ErrorData> {
        vec![
            ErrorData::NotInitialized,
            ErrorData::BadFrame {
                detail: "bad frame".to_string(),
            },
            ErrorData::NotYetServed {
                capability: Capability::TurnExecution,
            },
            ErrorData::Session {
                session: sample_session(),
                state: SessionErrorKind::Unknown,
            },
            ErrorData::VersionMismatch {
                which: VersionKind::Protocol,
                found: 1,
                expected: 0,
            },
            ErrorData::AppendRejected {
                session: sample_session(),
                error: AppendError::PreambleAlreadyPresent,
            },
            ErrorData::RecoveryFailed {
                session: sample_session(),
                violations: vec![LogViolation::MissingPreamble],
            },
            ErrorData::Storage {
                detail: "disk full".to_string(),
                io_kind: None,
            },
            ErrorData::Subscription {
                session: sample_session(),
            },
            ErrorData::Approval {
                approval: ApprovalId(1),
            },
            ErrorData::UnknownSeq {
                session: sample_session(),
                seqs: vec![Seq(3)],
            },
            ErrorData::NoActiveTurn {
                session: sample_session(),
            },
            ErrorData::TurnInFlight {
                session: sample_session(),
            },
            ErrorData::SteerRejected {
                session: sample_session(),
                requested: DrainMode::All,
                configured: DrainMode::OneAtATime,
            },
            ErrorData::UnknownBlob {
                hash: BlobHash::new("abc123"),
            },
            ErrorData::NoSnapshot {
                session: sample_session(),
                turn: TurnId(2),
                reason: Box::new(NoSnapshotReason::NotCaptured {
                    status: VcsStatus::NoRepository,
                }),
            },
            ErrorData::UnknownSkill {
                name: "no-such-skill".to_string(),
                known: vec!["code-review".to_string(), "release-notes".to_string()],
            },
            ErrorData::SkillUnreadable {
                name: "code-review".to_string(),
                reason: "PermissionDenied".to_string(),
            },
            ErrorData::Question {
                question: QuestionId(1),
            },
        ]
    }

    #[test]
    fn code_mapping_is_stable() {
        // These integers ARE the wire format — pinned as literals, not via `codes::*`, so
        // this test can't pass by comparing a constant against itself.
        assert_eq!(ErrorData::NotInitialized.code(), -32600);
        assert_eq!(
            ErrorData::BadFrame {
                detail: "x".to_string()
            }
            .code(),
            -32600
        );
        assert_eq!(
            ErrorData::NotYetServed {
                capability: Capability::Steering
            }
            .code(),
            -32000
        );
        assert_eq!(
            ErrorData::Session {
                session: sample_session(),
                state: SessionErrorKind::Unknown
            }
            .code(),
            -32001
        );
        assert_eq!(
            ErrorData::VersionMismatch {
                which: VersionKind::Protocol,
                found: 1,
                expected: 0
            }
            .code(),
            -32002
        );
        assert_eq!(
            ErrorData::AppendRejected {
                session: sample_session(),
                error: AppendError::PreambleAlreadyPresent
            }
            .code(),
            -32003
        );
        assert_eq!(
            ErrorData::RecoveryFailed {
                session: sample_session(),
                violations: vec![]
            }
            .code(),
            -32004
        );
        assert_eq!(
            ErrorData::Storage {
                detail: "x".to_string(),
                io_kind: None
            }
            .code(),
            -32005
        );
        assert_eq!(
            ErrorData::Subscription {
                session: sample_session()
            }
            .code(),
            -32006
        );
        assert_eq!(
            ErrorData::Approval {
                approval: ApprovalId(1)
            }
            .code(),
            -32007
        );
        // The ask_user spec: a stale `question/respond` shares `approval/respond`'s category.
        assert_eq!(
            ErrorData::Question {
                question: QuestionId(1)
            }
            .code(),
            -32007
        );
        assert_eq!(
            ErrorData::UnknownSeq {
                session: sample_session(),
                seqs: vec![Seq(3)],
            }
            .code(),
            -32008
        );
        // Server-split-plan Task 1 (spec §6.4.7's delta table): `NoActiveTurn` reuses the
        // existing `NOT_FOUND` category; `SteerRejected` is the new tenth category.
        assert_eq!(
            ErrorData::NoActiveTurn {
                session: sample_session(),
            }
            .code(),
            -32008
        );
        assert_eq!(
            ErrorData::SteerRejected {
                session: sample_session(),
                requested: DrainMode::All,
                configured: DrainMode::OneAtATime,
            }
            .code(),
            -32009
        );
        // concurrent-turns-plan.md Task 6 (docs/design/concurrent-turns.md §4.3): `TurnInFlight`
        // is the new eleventh category, deliberately not folded into `NOT_FOUND` — the session
        // exists and is BUSY, the inverse charter from `NoActiveTurn`.
        assert_eq!(
            ErrorData::TurnInFlight {
                session: sample_session(),
            }
            .code(),
            -32010
        );
        // Task 15: `UnknownBlob` reuses the existing `NOT_FOUND` category — same charter as
        // `UnknownSeq` ("the thing asked for does not exist"), deliberately not a new code.
        assert_eq!(
            ErrorData::UnknownBlob {
                hash: BlobHash::new("abc123"),
            }
            .code(),
            -32008
        );
        // Task 8 (diffs-plan.md): `NoSnapshot` reuses the existing `NOT_FOUND` category — same
        // charter as `UnknownSeq`/`UnknownBlob`, deliberately not a new code (diffs.md §5.5).
        assert_eq!(
            ErrorData::NoSnapshot {
                session: sample_session(),
                turn: TurnId(2),
                reason: Box::new(NoSnapshotReason::RefsMissing),
            }
            .code(),
            -32008
        );
        // Task 11 (skills-plan.md): `UnknownSkill` reuses `NOT_FOUND` — same charter as
        // `UnknownSeq`/`UnknownBlob`/`NoSnapshot` (skills.md §7.2).
        assert_eq!(
            ErrorData::UnknownSkill {
                name: "no-such-skill".to_string(),
                known: vec![],
            }
            .code(),
            -32008
        );
        // `SkillUnreadable` reuses `STORAGE` — an IO failure reading a resolved skill's body,
        // not a lookup miss (this variant's own doc comment has the full reasoning).
        assert_eq!(
            ErrorData::SkillUnreadable {
                name: "code-review".to_string(),
                reason: "PermissionDenied".to_string(),
            }
            .code(),
            -32005
        );
    }

    #[test]
    fn codes_are_in_the_reserved_server_range() {
        let application_codes = [
            codes::NOT_YET_SERVED,
            codes::SESSION,
            codes::VERSION_MISMATCH,
            codes::APPEND_REJECTED,
            codes::RECOVERY_FAILED,
            codes::STORAGE,
            codes::SUBSCRIPTION,
            codes::APPROVAL,
            codes::NOT_FOUND,
            codes::STEER_REJECTED,
            codes::TURN_IN_FLIGHT,
        ];
        for code in application_codes {
            assert!(
                (-32099..=-32000).contains(&code),
                "{code} outside the JSON-RPC 2.0 reserved server-error range"
            );
        }
    }

    #[test]
    fn from_data_never_disagrees_with_code() {
        for data in all_error_data() {
            let built = RpcError::from_data(data.clone(), "x");
            assert_eq!(built.code, data.code());
        }
    }

    #[test]
    fn append_error_survives_the_round_trip_typed() {
        let unit_variant = ErrorData::AppendRejected {
            session: sample_session(),
            error: AppendError::PreambleAlreadyPresent,
        };
        let json = serde_json::to_string(&unit_variant).unwrap();
        let round_tripped: ErrorData = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, unit_variant);
        match round_tripped {
            ErrorData::AppendRejected { error, .. } => {
                assert_eq!(error, AppendError::PreambleAlreadyPresent);
            }
            other => panic!("wrong variant: {other:?}"),
        }

        let field_carrying_variant = ErrorData::AppendRejected {
            session: sample_session(),
            error: AppendError::ResultCoordinateMismatch {
                call: ToolCallId::new("t1"),
                expected: SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0),
                found: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 1),
            },
        };
        let json = serde_json::to_string(&field_carrying_variant).unwrap();
        let round_tripped: ErrorData = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, field_carrying_variant);
        match round_tripped {
            ErrorData::AppendRejected { error, .. } => {
                assert_eq!(
                    error,
                    AppendError::ResultCoordinateMismatch {
                        call: ToolCallId::new("t1"),
                        expected: SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0),
                        found: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 1),
                    }
                );
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn log_violations_survive_the_round_trip_typed() {
        let data = ErrorData::RecoveryFailed {
            session: sample_session(),
            violations: vec![
                LogViolation::MissingPreamble,
                LogViolation::UnansweredCall {
                    step: StepId::new(0, 0),
                    call: ToolCallId::new("t1"),
                },
            ],
        };
        let json = serde_json::to_string(&data).unwrap();
        let round_tripped: ErrorData = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, data);
        match round_tripped {
            ErrorData::RecoveryFailed { violations, .. } => {
                assert_eq!(
                    violations,
                    vec![
                        LogViolation::MissingPreamble,
                        LogViolation::UnansweredCall {
                            step: StepId::new(0, 0),
                            call: ToolCallId::new("t1"),
                        },
                    ]
                );
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    /// Test 3 (web-client-plan.md Task 3): `ErrorData::decl()` must be narrowable by its
    /// `"kind"` tag.
    #[test]
    fn error_data_decl_is_narrowable_by_kind() {
        let decl = ErrorData::decl(&ts_rs::Config::default());
        assert!(
            decl.contains("kind"),
            "ErrorData::decl() must be narrowable by its \"kind\" tag, got: {decl}"
        );
    }

    #[test]
    fn not_yet_served_is_not_method_not_found() {
        // The method exists in this protocol version; this build simply doesn't serve it yet.
        // Conflating that with "the method doesn't exist" (`METHOD_NOT_FOUND`) would make
        // capability negotiation a lie: a client seeing `-32601` would conclude the method was
        // never real, instead of "not in this build."
        let data = ErrorData::NotYetServed {
            capability: Capability::TurnExecution,
        };
        assert_eq!(data.code(), -32000);
        assert_ne!(data.code(), codes::METHOD_NOT_FOUND);
    }

    /// `log/eventsBySeq` naming an absent seq is NOT the same category mistake as answering
    /// `-32601` for a method that does exist but isn't served yet (see
    /// `not_yet_served_is_not_method_not_found`), pointed the other way: the params here
    /// decoded perfectly fine — the seqs are simply absent from the log — so claiming
    /// `INVALID_PARAMS` would misreport a lookup miss as a decode failure.
    #[test]
    fn unknown_seq_is_not_invalid_params() {
        let data = ErrorData::UnknownSeq {
            session: sample_session(),
            seqs: vec![Seq(3), Seq(7)],
        };
        assert_eq!(data.code(), -32008);
        assert_ne!(data.code(), codes::INVALID_PARAMS);
    }

    /// Every `SessionErrorKind` variant serializes to a distinct snake_case string and back,
    /// `"not_loaded"` included.
    #[test]
    fn session_error_kinds_round_trip() {
        let kinds = [
            (SessionErrorKind::Unknown, "unknown"),
            (SessionErrorKind::Exists, "exists"),
            (SessionErrorKind::Closed, "closed"),
            (SessionErrorKind::Poisoned, "poisoned"),
            (SessionErrorKind::NotLoaded, "not_loaded"),
            (SessionErrorKind::Hidden, "hidden"),
        ];

        let mut seen_strings = std::collections::BTreeSet::new();
        for (kind, expected) in kinds {
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{expected}\""));
            let round_tripped: SessionErrorKind = serde_json::from_str(&json).unwrap();
            assert_eq!(round_tripped, kind);
            assert!(
                seen_strings.insert(expected),
                "duplicate wire string: {expected}"
            );
        }
    }

    /// Pins the literal `"kind"` tag for every `ErrorData` variant — the wire-format
    /// `#[serde(tag = "kind")]` discriminant a client actually routes on — and confirms
    /// `UnknownSeq` round-trips with its `seqs` subset intact and non-empty.
    #[test]
    fn error_data_tags_are_pinned() {
        let expected_tags = [
            ("not_initialized", ErrorData::NotInitialized),
            (
                "bad_frame",
                ErrorData::BadFrame {
                    detail: "x".to_string(),
                },
            ),
            (
                "not_yet_served",
                ErrorData::NotYetServed {
                    capability: Capability::TurnExecution,
                },
            ),
            (
                "session",
                ErrorData::Session {
                    session: sample_session(),
                    state: SessionErrorKind::Unknown,
                },
            ),
            (
                "version_mismatch",
                ErrorData::VersionMismatch {
                    which: VersionKind::Protocol,
                    found: 1,
                    expected: 0,
                },
            ),
            (
                "append_rejected",
                ErrorData::AppendRejected {
                    session: sample_session(),
                    error: AppendError::PreambleAlreadyPresent,
                },
            ),
            (
                "recovery_failed",
                ErrorData::RecoveryFailed {
                    session: sample_session(),
                    violations: vec![],
                },
            ),
            (
                "storage",
                ErrorData::Storage {
                    detail: "x".to_string(),
                    io_kind: None,
                },
            ),
            (
                "subscription",
                ErrorData::Subscription {
                    session: sample_session(),
                },
            ),
            (
                "approval",
                ErrorData::Approval {
                    approval: ApprovalId(1),
                },
            ),
            (
                "unknown_seq",
                ErrorData::UnknownSeq {
                    session: sample_session(),
                    seqs: vec![Seq(3)],
                },
            ),
            (
                "no_active_turn",
                ErrorData::NoActiveTurn {
                    session: sample_session(),
                },
            ),
            (
                "turn_in_flight",
                ErrorData::TurnInFlight {
                    session: sample_session(),
                },
            ),
            (
                "steer_rejected",
                ErrorData::SteerRejected {
                    session: sample_session(),
                    requested: DrainMode::All,
                    configured: DrainMode::OneAtATime,
                },
            ),
            (
                "unknown_blob",
                ErrorData::UnknownBlob {
                    hash: BlobHash::new("abc123"),
                },
            ),
            (
                "no_snapshot",
                ErrorData::NoSnapshot {
                    session: sample_session(),
                    turn: TurnId(2),
                    reason: Box::new(NoSnapshotReason::NoSuchTurn),
                },
            ),
            (
                "unknown_skill",
                ErrorData::UnknownSkill {
                    name: "no-such-skill".to_string(),
                    known: vec!["code-review".to_string()],
                },
            ),
            (
                "skill_unreadable",
                ErrorData::SkillUnreadable {
                    name: "code-review".to_string(),
                    reason: "PermissionDenied".to_string(),
                },
            ),
            (
                "question",
                ErrorData::Question {
                    question: QuestionId(1),
                },
            ),
        ];

        for (expected_tag, data) in &expected_tags {
            let value = serde_json::to_value(data).unwrap();
            assert_eq!(
                value.get("kind").and_then(|v| v.as_str()),
                Some(*expected_tag),
                "expected `kind`: {expected_tag:?} in {value}"
            );
        }

        let round_trip_source = ErrorData::UnknownSeq {
            session: sample_session(),
            seqs: vec![Seq(3), Seq(7)],
        };
        let json = serde_json::to_string(&round_trip_source).unwrap();
        let round_tripped: ErrorData = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, round_trip_source);
        match round_tripped {
            ErrorData::UnknownSeq { seqs, .. } => {
                assert!(
                    !seqs.is_empty(),
                    "the missing subset must survive round-trip"
                );
                assert_eq!(seqs, vec![Seq(3), Seq(7)]);
            }
            other => panic!("wrong variant: {other:?}"),
        }

        // Server-split-plan Task 1: `SteerRejected` must carry BOTH modes distinctly on the
        // wire — the client's fix-and-resend action depends on seeing what it asked for AND
        // what the session is configured with (spec §6.4.5b).
        let rejected = ErrorData::SteerRejected {
            session: sample_session(),
            requested: DrainMode::All,
            configured: DrainMode::OneAtATime,
        };
        let value = serde_json::to_value(&rejected).unwrap();
        assert_eq!(value.get("requested").and_then(|v| v.as_str()), Some("all"));
        assert_eq!(
            value.get("configured").and_then(|v| v.as_str()),
            Some("one_at_a_time")
        );
        let round_tripped: ErrorData = serde_json::from_str(&value.to_string()).unwrap();
        assert_eq!(round_tripped, rejected);
    }

    /// Task 8 (diffs-plan.md) test 3: `NoSnapshot` serializes under `"kind": "no_snapshot"`
    /// and round-trips carrying every `NoSnapshotReason` variant, `NotCaptured`'s nested
    /// `VcsStatus` included.
    #[test]
    fn no_snapshot_serializes_under_no_snapshot_kind_and_round_trips_every_reason() {
        let reasons = vec![
            NoSnapshotReason::NoSuchTurn,
            NoSnapshotReason::NotCaptured {
                status: VcsStatus::GitUnavailable {
                    detail: "git not on PATH".to_string(),
                },
            },
            NoSnapshotReason::RefsMissing,
        ];

        for reason in reasons {
            let data = ErrorData::NoSnapshot {
                session: sample_session(),
                turn: TurnId(4),
                reason: Box::new(reason.clone()),
            };
            let value = serde_json::to_value(&data).unwrap();
            assert_eq!(
                value.get("kind").and_then(|v| v.as_str()),
                Some("no_snapshot"),
                "expected kind: \"no_snapshot\" in {value}"
            );
            let round_tripped: ErrorData = serde_json::from_value(value).unwrap();
            assert_eq!(round_tripped, data);
            match round_tripped {
                ErrorData::NoSnapshot {
                    reason: round_tripped_reason,
                    ..
                } => assert_eq!(*round_tripped_reason, reason),
                other => panic!("wrong variant: {other:?}"),
            }
        }
    }

    /// Task 11 (skills-plan.md), skills.md §7.2: `UnknownSkill` and `SkillUnreadable` each
    /// serialize under their own `"kind"` and round-trip carrying their real fields (`known`'s
    /// list identity, `reason`'s text) — a round trip alone would not catch a rename of the
    /// tag, and a bare tag pin alone would not prove the fields survive.
    #[test]
    fn unknown_skill_and_skill_unreadable_round_trip_under_their_own_kind() {
        let unknown = ErrorData::UnknownSkill {
            name: "no-such-skill".to_string(),
            known: vec!["code-review".to_string(), "release-notes".to_string()],
        };
        let value = serde_json::to_value(&unknown).unwrap();
        assert_eq!(
            value.get("kind").and_then(|v| v.as_str()),
            Some("unknown_skill")
        );
        assert_eq!(
            value.get("name").and_then(|v| v.as_str()),
            Some("no-such-skill")
        );
        let round_tripped: ErrorData = serde_json::from_value(value).unwrap();
        assert_eq!(round_tripped, unknown);
        match round_tripped {
            ErrorData::UnknownSkill { known, .. } => {
                assert_eq!(
                    known,
                    vec!["code-review".to_string(), "release-notes".to_string()]
                );
            }
            other => panic!("wrong variant: {other:?}"),
        }

        let unreadable = ErrorData::SkillUnreadable {
            name: "code-review".to_string(),
            reason: "PermissionDenied".to_string(),
        };
        let value = serde_json::to_value(&unreadable).unwrap();
        assert_eq!(
            value.get("kind").and_then(|v| v.as_str()),
            Some("skill_unreadable")
        );
        let round_tripped: ErrorData = serde_json::from_value(value).unwrap();
        assert_eq!(round_tripped, unreadable);
        match round_tripped {
            ErrorData::SkillUnreadable { reason, .. } => {
                assert_eq!(reason, "PermissionDenied");
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }
}
