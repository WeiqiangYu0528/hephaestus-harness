//! Identifier newtypes.
//!
//! Every id in this crate is a caller-supplied value: `events` never generates one and
//! never calls `SystemTime::now()`. Newtypes exist so identifiers of different kinds are
//! not accidentally interchangeable with each other or with a bare `String`/`u64`.

use serde::{Deserialize, Serialize};

/// A monotonically-assigned, log-wide event sequence number.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(pub u64);

impl Seq {
    /// The first sequence number in a log.
    pub const ZERO: Seq = Seq(0);

    /// The next sequence number after this one.
    pub fn next(self) -> Seq {
        Seq(self.0 + 1)
    }
}

/// A point in time, in milliseconds since the Unix epoch, SUPPLIED by the caller.
///
/// `events` never reads the clock; every `Timestamp` is a function argument.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Timestamp(pub u64);

/// Identifies one session's event log.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(String);

impl SessionId {
    /// Builds a `SessionId` from a caller-supplied value.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Borrows the underlying string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identifies one tool call, correlating its request with its result.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolCallId(String);

impl ToolCallId {
    /// Builds a `ToolCallId` from a caller-supplied value.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Borrows the underlying string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identifies one steering item submitted by the user.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SteerItemId(String);

impl SteerItemId {
    /// Builds a `SteerItemId` from a caller-supplied value.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Borrows the underlying string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identifies one turn within a session, in turn order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TurnId(pub u32);

/// Identifies one step within a turn, in step order.
///
/// `Ord` is derived over the fields in declaration order, so steps compare by
/// `(turn, step)`: every step of an earlier turn precedes every step of a later one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct StepId {
    /// The turn this step belongs to.
    pub turn: TurnId,
    /// The step's position within its turn.
    pub step: u32,
}

impl StepId {
    /// Builds a `StepId` from raw turn/step numbers.
    pub fn new(turn: u32, step: u32) -> Self {
        Self {
            turn: TurnId(turn),
            step,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_id_orders_by_turn_then_step() {
        assert!(StepId::new(0, 9) < StepId::new(1, 0));
        assert!(StepId::new(1, 0) < StepId::new(1, 1));
    }

    #[test]
    fn ids_round_trip_transparently() {
        let session = SessionId::new("s1");
        let json = serde_json::to_string(&session).unwrap();
        assert_eq!(json, "\"s1\"");
        assert_eq!(serde_json::from_str::<SessionId>(&json).unwrap(), session);

        let tool_call = ToolCallId::new("t1");
        let json = serde_json::to_string(&tool_call).unwrap();
        assert_eq!(json, "\"t1\"");
        assert_eq!(
            serde_json::from_str::<ToolCallId>(&json).unwrap(),
            tool_call
        );

        let steer_item = SteerItemId::new("i1");
        let json = serde_json::to_string(&steer_item).unwrap();
        assert_eq!(json, "\"i1\"");
        assert_eq!(
            serde_json::from_str::<SteerItemId>(&json).unwrap(),
            steer_item
        );

        let seq = Seq(42);
        let json = serde_json::to_string(&seq).unwrap();
        assert_eq!(json, "42");
        assert_eq!(serde_json::from_str::<Seq>(&json).unwrap(), seq);

        let timestamp = Timestamp(1_700_000_000_000);
        let json = serde_json::to_string(&timestamp).unwrap();
        assert_eq!(json, "1700000000000");
        assert_eq!(serde_json::from_str::<Timestamp>(&json).unwrap(), timestamp);

        let turn = TurnId(7);
        let json = serde_json::to_string(&turn).unwrap();
        assert_eq!(json, "7");
        assert_eq!(serde_json::from_str::<TurnId>(&json).unwrap(), turn);
    }

    #[test]
    fn seq_next_is_monotonic() {
        assert_eq!(Seq::ZERO.next(), Seq(1));
    }
}
