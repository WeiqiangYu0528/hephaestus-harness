#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! OS sandboxing: macOS Seatbelt first, Landlock/bwrap later (docs/design.md 2.6).
//!
//! Enforcement honesty labels: full | partial, file-effects only. Composed by
//! core behind the ToolOrchestrator seam; this crate knows nothing about the loop.
//!
//! Internal dependencies: NONE.

mod honesty;
mod policy;

pub use honesty::{Backend, Caveat, Enforcement, Unenforced};
pub use policy::{Network, PolicyError, Reads, SandboxPolicy, WritableRoot};
