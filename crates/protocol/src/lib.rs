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
pub const PROTOCOL_VERSION: u32 = 0;
