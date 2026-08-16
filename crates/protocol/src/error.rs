//! The error vocabulary: a coarse routing `code` plus the typed `data` that keeps the full
//! `events` taxonomy on the wire (docs/design/server-crate.md §5.6).

use serde::{Deserialize, Serialize};

use hephaestus_events::{AppendError, LogViolation, SessionId};

use crate::rpc::{ApprovalId, Capability};

/// One JSON-RPC error response payload.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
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
    /// Unknown approval id.
    pub const APPROVAL: i32 = -32007;
}

/// The typed value behind `RpcError::data` — the full taxonomy the numeric `code` only
/// coarsely routes (docs/design/server-crate.md §5.6).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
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
}

/// What went wrong with a session, named by `ErrorData::Session`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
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
}

/// Which version disagreed, named by `ErrorData::VersionMismatch`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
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
}
