//! `block` — exit 2 with a fixed stderr line (hooks.md §5.3's exit-code table: exit 2 blocks,
//! stderr — trimmed and capped at `HOOK_STDERR_CAP` — is the reason, and reaches the model in
//! the `Synthetic` `ToolResult`).
//!
//! The stderr text below is asserted verbatim by `crates/hooks/src/lib.rs`'s own test
//! (`BLOCK_STDERR_LINE`) — a change to either side must change both.

fn main() {
    eprintln!("blocked by the `block` fixture hook");
    std::process::exit(2);
}
