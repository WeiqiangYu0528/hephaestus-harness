#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! Library surface for `hephaestus-cli` (docs/design/cli-crate.md §6).
//!
//! Every module the REPL is built from lives here, generic over `BufRead`/`Write` (Global
//! Constraint 10) so it can be driven from real `std::io::pipe()` pairs (`main.rs`) or from a
//! scripted string (this crate's own `#[cfg(test)]` modules, and `tests/end_to_end.rs`, which
//! needs this crate compiled as a library to reach `repl::run`/`repl::handshake` directly
//! rather than shelling out to the built binary).
//!
//! `main.rs` is a thin driver over this crate: argv parsing, the pipe pair, the server thread,
//! and `std::io::stdin`/`stdout` — the one place in the crate that touches any of those
//! (Global Constraint 7, 10).
//!
//! [`state`] is the one module the REPL does not use (docs/design/state-dir.md §5): where a
//! project folder's database, eviction side-cars and state directory live. It is a library module
//! rather than part of `main.rs` so that `tests/end_to_end.rs`, which links this crate's library
//! target only, can compute the exact default database path the binary will.

pub mod command;
pub mod config;
pub mod configure;
pub mod connection;
pub mod proxy;
pub mod render;
pub mod repl;
pub mod session;
pub mod state;
