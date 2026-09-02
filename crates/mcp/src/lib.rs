#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! The MCP (Model Context Protocol) client — `hephaestus-mcp`, `crates/mcp`
//! ([docs/design/mcp.md](../../../docs/design/mcp.md)).
//!
//! This crate is the **client**, not a tool and not a policy. It reaches a configured MCP
//! server over stdio or HTTP, both blocking, and returns a total, never-`Err` `McpStatus` for
//! every failure mode (mcp.md §5.2, `sandbox::confine`'s honesty doctrine applied to a remote
//! process). Three things it deliberately is not, stated in mcp.md §1.2 and worth repeating
//! here because each is a thing an "MCP" crate in another codebase would own:
//!
//! - **Not a tool.** No `impl Tool` lives here. The two proxy tools (`mcp_search`, `mcp_call`)
//!   live in `tools` and reach this crate only through the `McpOperations` seam that `tools`
//!   defines and `server` implements (mcp.md §2.5) — the same direction tools-crate.md §5.3 set
//!   for `sandbox`.
//! - **Not a policy.** No allow, no deny, no trust, no pin (mcp.md §6.6, Global Constraint 18).
//!   `McpStatus::NotApproved` is a state this crate *reports*, never a call it *declines*.
//! - **Not async.** CLAUDE.md's no-async-runtime invariant applies unchanged (Global
//!   Constraint 1). Every round trip is blocking; a stdio child's timeout is hand-rolled
//!   `try_wait` polling, never a `wait-timeout` crate or a runtime. This is why `rmcp` — the
//!   crate codex uses — is refused by name (mcp.md §1.3).
//!
//! # Boundary rows (`scripts/check_boundaries.py`)
//!
//! `ALLOWED["mcp"] = {"events"}` — see that map's own comment on this row for why it is not
//! `set()` like `vcs`'s. `EXTERNAL["mcp"] = {"serde", "serde_json", "ureq"}` and nothing else,
//! ever (mcp.md §1.3 argues each; that map's own comment on this row records the argument).
//! `server` is this crate's only internal consumer (Global Constraint 5) — `ALLOWED["server"]`
//! does not gain `"mcp"` until mcp-plan.md Task 11.
//!
//! # `McpStatus`/`McpStage` live in `events`, not here
//!
//! Tasks 3–6 landed a crate-local `status` module standing in for `events`' shared copy while
//! mcp-plan.md Task 2 was still in flight on another agent's branch. Task 2 has since landed
//! [`hephaestus_events::mcp`] — `McpStatus`, `McpStage`, `McpToolDigest`, `McpFingerprint` — and
//! Task 7 deletes this crate's duplicate and re-exports the shared one instead (mcp.md §1.1's
//! anti-duplication argument, `core::approver`'s own precedent for reusing `events`' enum rather
//! than declaring a second one with a conversion step between them and no seam it protects).
//! Every module below now names `hephaestus_events::{McpStatus, McpStage}` directly.
//!
//! # What exists today
//!
//! Task 1 landed the crate scaffold and `examples/fixture_server.rs`. Tasks 3–6 landed
//! [`config`] (`.mcp.json`, the three scopes, `${VAR}` interpolation), [`jsonrpc`] (the envelope
//! shared by both transports), [`stdio`] (the child, the pipes, the timeout) and [`http`] (one
//! blocking `ureq` POST per request, and the SSE refusal). Task 7 adds [`pool`] (lazy per-server
//! connect, the `Roster`/`CallResult` seam), [`fingerprint`] (the canonical byte strings mcp.md
//! §6.3 hashes) and [`constants`] (every timeout/bound, each with a `PROVENANCE:` comment) — the
//! crate's whole public surface as this plan leaves it, with nothing yet depending on it
//! (mcp-plan.md Part I's own framing: "a crate nothing depends on yet").

pub use hephaestus_events::{McpFingerprint, McpStage, McpStatus, McpToolDigest};

pub mod config;
pub mod constants;
pub mod fingerprint;
pub mod http;
pub mod jsonrpc;
pub mod pool;
pub mod stdio;

#[cfg(test)]
mod tests {
    // ---- the crate uses no non-deterministic map type anywhere (Global Constraint 2) ----

    #[test]
    fn crate_source_contains_no_hashmap() {
        // A grep-shaped test, mirroring `crates/vcs/src/status.rs`'s
        // `crate_source_contains_no_hashmap` and `crates/core/src/turn.rs`'s
        // `interrupted_is_never_emitted`: walk every `.rs` file under this crate's own `src/`
        // and assert none of them contain the literal substring this test searches for — std's
        // non-deterministic hash-keyed map type, forbidden anywhere iteration order could reach
        // an event, a serialized value, or a rendered string (CLAUDE.md, Determinism). This
        // bites in three places mcp-plan.md Global Constraint 2 names ahead of time: the server
        // roster (`pool.rs`, Task 7), `mcp_search`'s body (`crates/tools`, Task 9) and the
        // fingerprint's canonical bytes (`fingerprint.rs`, Task 7) — none of which exist yet,
        // so this test is written now, against zero files, so no later task can add one without
        // already being caught.
        //
        // Built as a directory walk rather than one `include_str!` per file so a file added in
        // a later task is covered automatically, with no test edit required.
        //
        // The needle is built by concatenation, deliberately, so this very assertion's own
        // source text is not itself a match for the substring it searches for.
        let needle = ["Hash", "Map"].concat();

        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders: Vec<String> = Vec::new();
        let mut stack = vec![src_dir];
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir).expect("crate src/ must be readable");
            for entry in entries {
                let entry = entry.expect("directory entry must be readable");
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                let contents =
                    std::fs::read_to_string(&path).expect("source file must be valid UTF-8");
                if contents.contains(&needle) {
                    offenders.push(path.display().to_string());
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "found forbidden non-deterministic map type in: {offenders:?}"
        );
    }
}
