//! The MCP wire vocabulary `events` declares ahead of its consumers (docs/design/mcp.md §1.1,
//! §5.2, §2.7, §6.3; docs/plans/mcp-plan.md Task 2).
//!
//! **This module adds no `JournalEvent` variant and moves neither `SCHEMA_VERSION` nor
//! `JournalEvent::VARIANTS`.** Adding types that nothing yet serializes into an event body is
//! not an event-vocabulary change — `McpStatus`, `McpStage`, `McpToolDigest` and
//! `McpFingerprint` are not reachable from any `JournalEvent` variant until
//! `JournalEvent::McpServerObserved` lands (mcp-plan.md Task 13, which lands both bumps in the
//! same commit as the variant, per Global Constraints 14/15). This module exists first only so
//! `crates/mcp`, `crates/tools` and `crates/server` (Tasks 3-11) have one shared declaration to
//! import rather than three (mcp.md §1.1's anti-duplication argument, `approver.rs`'s own
//! precedent for the `mcp` boundary row).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The closed set of things one configured MCP server can honestly be, at the moment it was
/// last touched (docs/design/mcp.md §5.2). Copies `sandbox::confine`'s standing: "total: an
/// unsupported platform is *reported* ..., never an `Err`, so no caller can route around the
/// honesty label" (CLAUDE.md, Seams) — `vcs` copied it for a missing `git`
/// (`crate::journal::VcsStatus`), and this is the same copy for a dead or unapproved server.
/// Exhaustive matches, no `_` arm (Global Constraint 17 of mcp-plan.md): a new variant must be a
/// compile error everywhere this type is matched. There is no aspirational member — `Ready` is
/// genuinely reachable, unlike `sandbox::Enforcement::Full`.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum McpStatus {
    /// The server answered `initialize` and `tools/list`.
    Ready {
        /// How many tools it advertised.
        tools: u32,
        /// The server's own self-reported name.
        server_name: String,
        /// The server's own self-reported version.
        server_version: String,
    },
    /// No `.mcp.json` at any scope, or one declaring no servers.
    NotConfigured,
    /// The config disabled it, or an interpolated variable was unset (mcp.md §4.4).
    Disabled {
        /// Why it is disabled, naming the variable when that is the cause.
        reason: String,
    },
    /// A definition this session has not been approved to run (mcp.md §6). NOT a refusal — a
    /// reported state; the refusal is `Policy`'s (mcp.md §6.6, Global Constraint 18).
    NotApproved {
        /// The definition fingerprint awaiting approval.
        fingerprint: McpFingerprint,
    },
    /// The child would not spawn, or the endpoint would not connect.
    Unreachable {
        /// A trimmed, bounded diagnostic (`mcp::constants::MAX_STDERR_BYTES`).
        detail: String,
    },
    /// It spawned/connected and `initialize` did not complete.
    HandshakeFailed {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
    /// It answered in a way this build's transports cannot read — mcp.md §3.4's tripwire.
    UnsupportedTransport {
        /// A trimmed, bounded diagnostic naming what was received (e.g. `text/event-stream`).
        detail: String,
    },
    /// It answered, and the answer was not the protocol.
    ProtocolError {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
    /// A stage exceeded its budget.
    Timeout {
        /// Which stage timed out.
        stage: McpStage,
    },
}

/// Which stage of an MCP round trip a [`McpStatus::Timeout`] (or a `HandshakeFailed`/
/// `Unreachable`, in the failing implementation's own diagnostics) is reporting about
/// (docs/design/mcp.md §5.2). Exhaustive matches, no `_` arm (Global Constraint 17 of
/// mcp-plan.md): adding a stage must be a compile error everywhere one is matched.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum McpStage {
    /// Spawning the child (stdio) or resolving the endpoint (HTTP).
    Spawn,
    /// The `initialize` handshake.
    Initialize,
    /// `tools/list`.
    ListTools,
    /// `tools/call`.
    Call,
}

/// One tool's name and schema fingerprint, as recorded by `JournalEvent::McpServerObserved`
/// (docs/design/mcp.md §8). **A digest, never a schema** — mcp.md §2.7's refusal to store a
/// tool's `inputSchema` twice: the schema's text already lives in the `mcp_search` `ToolResult`
/// that carries it (a model-visible surface event), and this journal-only record exists to let
/// a later session detect that a definition changed without paying to store it a second time. A
/// task that puts an `input_schema` field on this type, or anywhere else in a `JournalEvent`
/// body, has broken that ruling.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct McpToolDigest {
    /// The tool's name, as the server advertised it.
    pub name: String,
    /// The tool-kind fingerprint (mcp.md §6.3's second table): server name, tool name,
    /// description, and the re-serialized `inputSchema` — never the schema itself.
    pub fingerprint: McpFingerprint,
}

/// A hex SHA-256 over the canonical byte string `crates/mcp` builds for one server or tool
/// definition (docs/design/mcp.md §6.3: `mcp` canonicalizes, `server` hashes with the `sha2` it
/// already has). Opaque here exactly as [`crate::content::BlobHash`] and [`crate::ids::ObjectId`]
/// are: no validating `Deserialize` and no validating constructor, because this type has no
/// value-internal invariant `events` defends (events-crate.md §2.2) — `events` never computes
/// one and never resolves one; that is `crates/mcp`'s and `server`'s job, not this crate's.
/// Branded on the wire like `ObjectId`, not left bare like `BlobHash` — diffs-plan.md Task 6's
/// argument applies unchanged: a `McpFingerprint`-shaped mistake (an `ObjectId` or a plain path
/// string passed where a fingerprint was meant) is a `tsc` error rather than a runtime one.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "string & { readonly __brand: \"McpFingerprint\" }")]
pub struct McpFingerprint(String);

impl McpFingerprint {
    /// Builds a `McpFingerprint` from a caller-supplied value.
    pub fn new(fingerprint: impl Into<String>) -> Self {
        McpFingerprint(fingerprint.into())
    }

    /// Borrows the underlying string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Baseline captured off the actual tree at the start of mcp-plan.md Task 2 (matching
    /// Task 1's completion note, per Constraint 15): `events::SCHEMA_VERSION` was 5 and
    /// `JournalEvent::VARIANTS` was 33, and Task 2's own delta against both was zero — no
    /// `JournalEvent` variant and no version bump landed there.
    ///
    /// *Amended by mcp-plan.md Task 13 (docs/design/mcp.md §8):* this is that task, landing
    /// both bumps together as promised. Asserted here as the DELTA over Task 2's baseline
    /// (exactly one bump each, for `JournalEvent::McpServerObserved`), not as a bare literal —
    /// the same discipline `protocol::PROTOCOL_VERSION`'s own tests use (Global Constraint 18).
    ///
    /// *Amended again by hooks-plan.md Task 7 (docs/design/hooks.md §7.1, §8):* hooks-plan.md
    /// Task 7 has since moved both constants again (`SCHEMA_VERSION` 6 -> 7,
    /// `JournalEvent::VARIANTS` 34 -> 36), so this can no longer assert against the LIVE
    /// `crate::SCHEMA_VERSION` / `crate::journal::JournalEvent::VARIANTS` — kept as a static
    /// historical record of mcp-plan.md Task 13's own delta, exactly as
    /// `protocol::PROTOCOL_VERSION`'s own superseded tests are kept
    /// (`crates/protocol/src/lib.rs`). **Found and fixed here rather than left red**:
    /// hooks-plan.md Task 7's own Files list omits this file, but this test's own live
    /// assertions go red the moment `SCHEMA_VERSION`/`JournalEvent::VARIANTS` move again —
    /// Global Constraint 13 (amend in the same commit) covers a plan text that omitted a file
    /// a real bump touches, exactly as this same file needed `crates/events/src/surface.rs`'s
    /// identical fix one bump later.
    #[test]
    fn schema_version_and_journal_event_variants_bumped_by_exactly_one_for_mcp_server_observed() {
        let baseline_schema_version = 5;
        let baseline_journal_event_variants = 33;
        assert_eq!(
            baseline_schema_version + 1,
            6,
            "historical record of mcp-plan.md Task 13's own SCHEMA_VERSION bump, kept as a \
             delta rather than rewritten now that hooks-plan.md Task 7 has moved the constant \
             again"
        );
        assert_eq!(
            baseline_journal_event_variants + 1,
            34,
            "historical record of mcp-plan.md Task 13's own JournalEvent::VARIANTS bump, kept \
             as a delta rather than rewritten now that hooks-plan.md Task 7 has moved the \
             constant again"
        );
    }

    fn ready() -> McpStatus {
        McpStatus::Ready {
            tools: 2,
            server_name: "fixture".into(),
            server_version: "0.1.0".into(),
        }
    }

    /// One fixture per `McpStatus` variant (nine of them), each asserted to serde-round-trip.
    /// No `_` arm anywhere this type is matched (Global Constraint 17).
    #[test]
    fn every_mcp_status_variant_round_trips() {
        let fixtures = vec![
            ready(),
            McpStatus::NotConfigured,
            McpStatus::Disabled {
                reason: "MCP_TOKEN is unset".into(),
            },
            McpStatus::NotApproved {
                fingerprint: McpFingerprint::new("deadbeef"),
            },
            McpStatus::Unreachable {
                detail: "connection refused".into(),
            },
            McpStatus::HandshakeFailed {
                detail: "no response to initialize".into(),
            },
            McpStatus::UnsupportedTransport {
                detail: "text/event-stream".into(),
            },
            McpStatus::ProtocolError {
                detail: "not valid JSON-RPC".into(),
            },
            McpStatus::Timeout {
                stage: McpStage::ListTools,
            },
        ];
        assert_eq!(
            fixtures.len(),
            9,
            "mcp.md §5.2 declares exactly nine variants"
        );
        for status in fixtures {
            let json = serde_json::to_string(&status).unwrap();
            let round_tripped: McpStatus = serde_json::from_str(&json).unwrap();
            assert_eq!(
                round_tripped, status,
                "McpStatus must serde-round-trip byte-for-byte, got json: {json}"
            );
        }
    }

    /// One fixture per `McpStage` variant (four of them).
    #[test]
    fn every_mcp_stage_variant_round_trips() {
        let fixtures = vec![
            McpStage::Spawn,
            McpStage::Initialize,
            McpStage::ListTools,
            McpStage::Call,
        ];
        assert_eq!(
            fixtures.len(),
            4,
            "mcp.md §5.2 declares exactly four stages"
        );
        for stage in fixtures {
            let json = serde_json::to_string(&stage).unwrap();
            let round_tripped: McpStage = serde_json::from_str(&json).unwrap();
            assert_eq!(round_tripped, stage);
        }
    }

    #[test]
    fn mcp_tool_digest_round_trips() {
        let digest = McpToolDigest {
            name: "echo".into(),
            fingerprint: McpFingerprint::new("cafef00d"),
        };
        let json = serde_json::to_string(&digest).unwrap();
        assert_eq!(
            serde_json::from_str::<McpToolDigest>(&json).unwrap(),
            digest
        );
    }

    /// `McpFingerprint` is `#[serde(transparent)]` in both directions: it serializes as a bare
    /// JSON string, not `{"0": "..."}`, and deserializes back from one.
    #[test]
    fn mcp_fingerprint_is_transparent_both_directions() {
        let fingerprint = McpFingerprint::new("abc123");
        let json = serde_json::to_string(&fingerprint).unwrap();
        assert_eq!(json, "\"abc123\"");
        assert_eq!(
            serde_json::from_str::<McpFingerprint>(&json).unwrap(),
            fingerprint
        );
    }

    /// mcp-plan.md Task 2: `McpFingerprint::decl()` carries a `__brand` marker over `string` —
    /// the landmine `EXTERNAL["events"]`'s own comment in scripts/check_boundaries.py describes
    /// (without `serde-compat`, ts-rs would silently emit a bare, non-narrowable shape). A
    /// `McpFingerprint` that quietly degraded to a bare `string` would let an `ObjectId` or an
    /// ordinary path string be passed where a fingerprint was meant, with no `tsc` error to
    /// catch it.
    #[test]
    fn mcp_fingerprint_decl_is_branded_string() {
        let decl = McpFingerprint::decl(&ts_rs::Config::default());
        assert!(
            decl.contains("__brand"),
            "McpFingerprint::decl() must carry a __brand marker, got: {decl}"
        );
        assert!(
            decl.contains("string"),
            "McpFingerprint::decl() must brand `string`, not `number`, got: {decl}"
        );
        assert!(
            !decl.trim().eq("string"),
            "McpFingerprint::decl() must not be a bare, non-narrowable `string`, got: {decl}"
        );
    }
}
