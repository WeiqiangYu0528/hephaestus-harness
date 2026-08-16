#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! REPL client and entrypoint (docs/design.md 3.7).
//!
//! v1: dumb line-based REPL proving the client protocol, inline approvals.
//! ratatui TUI comes later. Internal dependencies: server, protocol.
//!
//! Only this file may touch `std::io::stdin`/`stdout` (Global Constraint 10); every other
//! module in this crate is generic over `BufRead`/`Write`.

mod command;
mod connection;
mod render;
mod session;

fn main() {
    println!("hephaestus 0.1.0-dev — event-sourced agent harness (pre-1.0)");
}
