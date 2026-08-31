//! Identifier newtypes.
//!
//! Every id in this crate is a caller-supplied value: `events` never generates one and
//! never calls `SystemTime::now()`. Newtypes exist so identifiers of different kinds are
//! not accidentally interchangeable with each other or with a bare `String`/`u64`.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A monotonically-assigned, log-wide event sequence number.
///
/// `#[ts(type = "...")]` (web-client-plan.md Task 3, spec §3.4 rule 2): branded `number`, not
/// `string` — the plan's six-newtype table says `string & {__brand}` for all of them, but `Seq`
/// wraps a `u64` on the wire (`#[serde(transparent)]` emits the bare integer), and a lying
/// `string` brand would make every `Seq` literal in a hand-written test fail to typecheck
/// against the real wire shape. Branded so a `Seq` stays structurally distinct from a `TurnId`
/// or an `ApprovalId` even though all three are `number` underneath.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "number & { readonly __brand: \"Seq\" }")]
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
/// `events` never reads the clock; every `Timestamp` is a function argument. Not one of the
/// plan's six branded id newtypes (it correlates nothing — it is a value, not an identity) so
/// it emits as plain `number`, unbranded.
///
/// `#[ts(type = "number")]` (web-client-plan.md Task 10/11 coordinator addendum, bigint
/// settlement): `ts-rs` maps a bare `u64` to `bigint` by default (`JSON.parse` cannot produce
/// one, so the codec would need a `bigint` reviver just to decode this field) — but a
/// millisecond epoch timestamp is nowhere near `Number.MAX_SAFE_INTEGER` (2^53 - 1 ≈
/// 9.007e15 ms ≈ year 287396); this field settles as `number` at the SOURCE rather than at
/// the codec edge, unlike `RequestId` (protocol amendment: `RequestId` genuinely mixes
/// server-chosen numeric and string ids and is normalized in `runtime/connection.ts` instead).
/// This doc comment previously claimed "it emits as plain `number`" without the override
/// actually being present — Global Constraint 26: the implementation is amended to match.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "number")]
pub struct Timestamp(pub u64);

/// Identifies one session's event log.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "string & { readonly __brand: \"SessionId\" }")]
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
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "string & { readonly __brand: \"ToolCallId\" }")]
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
///
/// Not one of the plan's six named branded newtypes (web-client-plan.md Task 3 names
/// `SessionId`, `ToolCallId`, `Seq`, `StepId`, `TurnId`, `ApprovalId`); left as plain `string`
/// here rather than branded on this task's own initiative — see this crate's completion report
/// for the follow-up this leaves open.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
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
///
/// Branded `number`, not `string` — same divergence as `Seq` (`#[serde(transparent)]` over a
/// `u32`), recorded here rather than silently emitting a lying `string & {__brand}`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "number & { readonly __brand: \"TurnId\" }")]
pub struct TurnId(pub u32);

/// A git object id: lowercase hex, 40 (SHA-1) or 64 (SHA-256) characters. Opaque here —
/// `events` never hashes anything and never resolves one. Same standing as `BlobHash`
/// (`crate::content::BlobHash`, docs/design/diffs.md §4.2): no validating `Deserialize` and no
/// validating constructor, because this type has no value-internal invariant `events` defends
/// (events-crate.md §2.2) — the fact that matters, that a string really is 40/64 lowercase hex,
/// is `vcs`'s to enforce before an argv, not this crate's (diffs.md §2.9, Constraint 4: `vcs`
/// may not even name this type). Branded on the wire, unlike `BlobHash` — diffs-plan.md Task 6
/// asks for `#[ts(type = "string & {__brand}")]`, the same shape `SessionId`/`ToolCallId`
/// already carry, so a `TurnId`-shaped mistake (passing a `BlobHash` where an `ObjectId` was
/// meant) is a `tsc` error rather than a runtime one.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "string & { readonly __brand: \"ObjectId\" }")]
pub struct ObjectId(String);

impl ObjectId {
    /// Builds an `ObjectId` from a caller-supplied value.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Borrows the underlying string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identifies one step within a turn, in step order.
///
/// `Ord` is derived over the fields in declaration order, so steps compare by
/// `(turn, step)`: every step of an earlier turn precedes every step of a later one.
///
/// A second divergence from the plan's six-newtype table: `StepId` is a COMPOSITE struct
/// (`{ turn, step }`), not a single wrapped scalar, so there is no one primitive to brand —
/// it emits as an ordinary TypeScript interface, `{ turn: TurnId, step: number }`. This is not
/// a gap: a two-field record is already structurally distinct from a bare `number`/`string`
/// without a `__brand` marker, which is the whole point branding buys the scalar newtypes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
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

        let object_id = ObjectId::new("a".repeat(40));
        let json = serde_json::to_string(&object_id).unwrap();
        assert_eq!(json, format!("\"{}\"", "a".repeat(40)));
        assert_eq!(serde_json::from_str::<ObjectId>(&json).unwrap(), object_id);
    }

    #[test]
    fn seq_next_is_monotonic() {
        assert_eq!(Seq::ZERO.next(), Seq(1));
    }

    /// Test 4 (web-client-plan.md Task 3): `SessionId::decl()` contains `__brand` — the
    /// generated TypeScript keeps `SessionId` structurally distinct from a bare `string` (and
    /// from every other branded id), so a `TurnId` can never be passed where a `SessionId` was
    /// expected even though both are strings/numbers underneath.
    #[test]
    fn session_id_decl_is_branded() {
        let decl = SessionId::decl(&ts_rs::Config::default());
        assert!(
            decl.contains("__brand"),
            "SessionId::decl() must carry a __brand marker, got: {decl}"
        );
    }

    /// The numeric divergence from the plan's six-newtype table (Task 3, coordinator addendum
    /// item 6): `Seq`, `TurnId`, and `ApprovalId` (`protocol::rpc`) all wrap an integer, so they
    /// are branded `number & {__brand}`, never a lying `string & {__brand}`.
    #[test]
    fn numeric_newtypes_are_branded_number_not_string() {
        for (name, decl) in [
            ("Seq", Seq::decl(&ts_rs::Config::default())),
            ("TurnId", TurnId::decl(&ts_rs::Config::default())),
        ] {
            assert!(
                decl.contains("__brand"),
                "{name}::decl() must carry a __brand marker, got: {decl}"
            );
            assert!(
                decl.contains("number"),
                "{name}::decl() must brand `number`, not `string` (it wraps an integer), got: {decl}"
            );
        }
    }

    /// diffs-plan.md Task 6: `ObjectId::decl()` carries a `__brand` marker over `string`, the
    /// landmine `TS::decl()` smoke test `EXTERNAL["events"]`'s comment describes — a generated
    /// `ObjectId` that quietly degraded to a bare `string` would let a `BlobHash` or an ordinary
    /// path string be passed where an object id was meant, with no `tsc` error to catch it.
    #[test]
    fn object_id_decl_is_branded_string() {
        let decl = ObjectId::decl(&ts_rs::Config::default());
        assert!(
            decl.contains("__brand"),
            "ObjectId::decl() must carry a __brand marker, got: {decl}"
        );
        assert!(
            decl.contains("string"),
            "ObjectId::decl() must brand `string`, not `number` (it wraps a git hex id), got: {decl}"
        );
    }
}
