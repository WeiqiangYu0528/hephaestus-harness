#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! The two wire protocols, sharing one type vocabulary (docs/design.md 3.6).
//!
//! - Client API: event-stream superset (UI concerns, approvals).
//! - Extension API: narrower tool/hook contract, MCP-compatible from the start.
//!
//! Internal dependencies: events.

pub mod error;
pub mod request;
pub mod response;
pub mod rpc;
pub mod view;

pub use error::*;
pub use request::*;
pub use response::*;
pub use rpc::*;
pub use view::*;

/// Bumped on ANY change to the protocol vocabulary. Pre-1.0 there are no migrations and no
/// N-1 window: a client at a different version is refused (docs/design.md 4.5).
///
/// 0 → 1 (server-crate.md §6.4.7): the §6.4 split's additive deltas — `Response::Steered`/
/// `Interrupted`/`ApprovalRecorded`, `ErrorData::NoActiveTurn`/`SteerRejected` (`-32009`),
/// `Capabilities::v1_with_controls`. Additive, but this constant's own rule says ANY change
/// bumps it — `TurnSubmitted` skipped the bump and that skip was wrong by this very doc; both
/// in-repo clients compile against this constant, so the bump costs nothing in-repo.
pub const PROTOCOL_VERSION: u32 = 1;
