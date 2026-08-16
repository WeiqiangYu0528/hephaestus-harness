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
mod seatbelt;

pub use honesty::{Backend, Caveat, Enforcement, Unenforced};
pub use policy::{Network, PolicyError, Reads, SandboxPolicy, WritableRoot};
pub use seatbelt::{RUNNER_ERROR_PREFIX, SANDBOX_EXEC, seatbelt_argv, seatbelt_profile};
