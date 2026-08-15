#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! Event types and the closed-surface invariant.
//!
//! Foundation crate: the append-only session event log vocabulary. Only a small
//! closed set of event types may modify the model-visible surface
//! ("model-visible <=> logged" — see docs/design.md 3.1).
//!
//! Internal dependencies: NONE. Everything else depends on this crate.

pub mod content;
pub mod error;
pub mod event;
pub mod ids;
pub mod journal;
pub mod log;
pub mod metrics;
pub mod projection;
pub mod surface;
pub mod surface_key;

pub use content::*;
pub use error::*;
pub use event::*;
pub use ids::*;
pub use journal::*;
pub use log::*;
pub use metrics::*;
pub use projection::*;
pub use surface::*;
pub use surface_key::*;
