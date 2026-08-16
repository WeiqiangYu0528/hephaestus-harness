#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! Provider abstraction: interface designed for N, implemented for
//! Anthropic + generic OpenAI-compatible (docs/design.md 1.6).
//!
//! Normalizes provider streams into the shared event vocabulary.
//!
//! Internal dependencies: events.

pub mod classify;
pub mod config;
pub mod error;
pub mod event;
pub mod sse;
pub mod transport;

pub use classify::*;
pub use config::*;
pub use error::*;
pub use event::*;
pub use sse::*;
pub use transport::*;
