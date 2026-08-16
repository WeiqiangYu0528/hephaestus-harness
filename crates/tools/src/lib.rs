//! Core tool catalog: read, write, edit, bash, grep, glob (docs/design.md 3.3).
//!
//! Tools own their prompt snippets and renderers. Oversized output is evicted
//! to a file and shadowed from the model surface (3.4).
//!
//! This crate holds no policy: containment, approval, sandboxing, and eviction thresholds
//! are `core`'s (docs/design.md 2.5, 3.4; docs/design/tools-crate.md §1, §6). Every tool is a
//! stateless function of `(args, ToolContext, world)`, reached only through the
//! `FsOperations` / `ExecOperations` seam (`ops`) — no `std::fs`, `std::process::Command`, or
//! `std::env::current_dir` appears outside `ops::local` (and `testutil`, which builds test
//! fixtures directly).
//!
//! v1 targets Unix only: mode preservation in `ops::local` and the eventual `/bin/bash`
//! executor both assume a Unix host (Global Constraint 15); there is no `cfg(windows)`
//! fallback.
//!
//! Internal dependencies: `hephaestus-events` only.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod ops;
pub mod path;
pub mod preview;
pub mod schema;
pub mod tool;
pub mod tools;
pub mod walk;

#[cfg(test)]
mod testutil;

pub use preview::{Eviction, PreviewBudget};
pub use tool::{ResultView, Tool, ToolContext, ToolFailure, outcome, view};
