//! Core-as-service: owns the SQLite event log (single writer) and exposes
//! the versioned client protocol (docs/design.md 2.2, 3.1).
//!
//! Internal dependencies: core, protocol, events.
