//! OS sandboxing: macOS Seatbelt first, Landlock/bwrap later (docs/design.md 2.6).
//!
//! Enforcement honesty labels: full | partial, file-effects only. Composed by
//! core behind the ToolOrchestrator seam; this crate knows nothing about the loop.
//!
//! Internal dependencies: NONE.
