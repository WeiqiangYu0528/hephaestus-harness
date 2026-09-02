//! The numbers, and where they came from (Global Constraint 10 of mcp-plan.md; mcp.md §2.6,
//! §13 Q6). Every `pub const` in this file carries a comment containing the literal string
//! `PROVENANCE:`, naming either a measured local observation, a specific peer harness's
//! documented default, or an honest `NONE` when the bound is simply invented.
//! `every_constant_has_a_provenance_comment` below reads this file's own source via
//! `include_str!` and fails the build if a constant is added without one — the rule is auditable
//! by reading this one file, and enforced rather than aspirational. Ported wholesale from
//! `crates/core/src/config.rs` (mcp-plan.md Task 7's own instruction), down to the
//! `include_str!` mechanism — the third place in the workspace this exact test shape lives
//! (`core`, `vcs`, now `mcp`).
//!
//! **Exactly four of the eight constants below carry the literal opening `PROVENANCE: NONE — an
//! invented bound, flagged as such rather than dressed up` and cite mcp.md §13 Q6 as their
//! replacement measurement**: [`MCP_HANDSHAKE_TIMEOUT`], [`MCP_CALL_TIMEOUT`],
//! [`MAX_SEARCH_RESULTS`] and [`MAX_MANIFEST_TOOLS`] — §13 Q6's own sentence: *"`MCP_HANDSHAKE_
//! TIMEOUT`, `MCP_CALL_TIMEOUT`, `MAX_SEARCH_RESULTS` and `MAX_MANIFEST_TOOLS` all carry
//! `PROVENANCE: NONE`. The measurement is real servers over real use ... Until measured, none may
//! be cited as validated."* [`MAX_STDERR_BYTES`] and [`HTTP_CALL_TIMEOUT`]'s own body also open
//! `PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up` (the phrase
//! describes them honestly too), but their *replacement* is a different precedent — a sibling
//! crate's already-chosen value, not §13 Q6's handshake measurement — so they are not among "the
//! four" that measurement would retire. [`MAX_TOOL_SCHEMA_BYTES`] is `Derived`, not invented, per
//! mcp.md §2.6's own table.
//!
//! Collects every constant Tasks 3–6 provisioned inline, each with a comment promising it would
//! move here: `stdio.rs`'s `MCP_HANDSHAKE_TIMEOUT`, `MCP_CALL_TIMEOUT` and `MAX_STDERR_BYTES`;
//! `http.rs`'s `HTTP_CALL_TIMEOUT` and `MAX_BODY_EXCERPT_BYTES`. `stdio.rs`'s `POLL_INTERVAL` and
//! `DROP_GRACE_PERIOD` stay put — polling granularity and a `Drop`-path grace period are not "a
//! retry budget, timeout, or threshold" naming an external contract (Global Constraint 10's own
//! scoping, and `crates/vcs/src/config.rs`'s own module doc draws the identical line for
//! `git.rs::POLL_INTERVAL`).
//!
//! `MAX_SEARCH_RESULTS`, `MAX_TOOL_SCHEMA_BYTES` and `MAX_MANIFEST_TOOLS` are new here — no
//! earlier task provisioned them inline, because their consumers (`crates/tools`'s `mcp_search`,
//! Task 9; `crates/events`'s `McpServerObserved.tools`, Task 13) do not exist yet. They are
//! declared now, ahead of their consumers, on the same "declare the shared vocabulary before the
//! thing that reads it" pattern mcp-plan.md Task 2 used for `events::McpStatus` — except these
//! are `pub`, not re-exported: `tools` cannot depend on `mcp` (`ALLOWED["tools"]` has no `"mcp"`
//! row, mcp.md §1.1), so `MAX_SEARCH_RESULTS`/`MAX_TOOL_SCHEMA_BYTES` are consumed by *reading
//! this comment and choosing the same value*, the same duplication `core::config::
//! MAX_MEMORY_BYTES`/`crates/tools/src/tools/memory.rs`'s own copy already lives with — while
//! `MAX_MANIFEST_TOOLS` genuinely is importable by its one consumer, `server` (`ALLOWED["server"]`
//! gains `"mcp"` in Task 11), so declaring it `pub` here rather than inventing a second copy is
//! the anti-duplication argument mcp.md §1.1 makes for `McpStatus` itself, applied to a constant.

use std::time::Duration;

/// How long [`crate::stdio::StdioConnection::handshake`] / [`crate::http::HttpConnection::
/// handshake`] (`initialize` + `tools/list`, one shared budget — mcp.md §5.1) may take before
/// it is [`hephaestus_events::McpStatus::Timeout`].
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. mcp.md §13 Q6
/// names the real measurement this would be replaced by: p50/p99 of a real `initialize` +
/// `tools/list` round trip against an `npx`/`uvx`-launched server, which may install on first
/// run. Deliberately generous (well above a healthy handshake's actual cost, which this crate's
/// own tests measure at low milliseconds against the fixture in isolation) because this
/// codebase's own dev workflow runs several agents' `cargo build`/`cargo test` concurrently
/// against one shared target directory — observed directly while landing `stdio.rs` (Task 5): a
/// value tight enough to be "correct" in isolation produced a real, reproducible timeout under
/// that contention (`--chatty`'s own test), which a hand-rolled `try_wait` poll has no way to
/// distinguish from a genuinely dead server.
pub const MCP_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// How long a single `tools/call` (or a `tools/list` issued after the initial handshake, on an
/// already-live connection — `list_tools` in both transports) round trip may take (mcp.md §5.1).
/// Shared by both transports: `crate::http::HTTP_CALL_TIMEOUT` is this same value under a
/// transport-scoped name, per mcp.md §13 Q6's own framing, "one call-timeout budget across both
/// transports."
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up, same standing as
/// [`MCP_HANDSHAKE_TIMEOUT`] and for the same reason (mcp.md §13 Q6), including the same
/// deliberately-generous margin against this dev environment's own build contention.
pub const MCP_CALL_TIMEOUT: Duration = Duration::from_secs(20);

/// [`crate::http::HttpConnection`]'s own call-timeout name — numerically [`MCP_CALL_TIMEOUT`]
/// today, kept as its own identifier (rather than every `http.rs` call site writing
/// `MCP_CALL_TIMEOUT` directly) because the two transports' timeout semantics are conceptually
/// distinct even though the value happens to be shared: a stdio child's `tools/call` and an HTTP
/// POST's round trip are different operations that presently share one honest guess.
///
/// PROVENANCE: matches [`MCP_CALL_TIMEOUT`] — mcp.md §13 Q6: *"one call-timeout budget across
/// both transports."* If a future measurement (§13 Q6) finds the two transports should diverge,
/// this is the one line that changes; until then duplicating the *name* costs nothing and
/// duplicating the *value* by hand (as `http.rs` did before this file existed) is what this
/// module exists to stop.
pub const HTTP_CALL_TIMEOUT: Duration = MCP_CALL_TIMEOUT;

/// Upper bound on how many ranked matches [`crate::pool`]'s future `tools`-crate caller
/// (`mcp_search`, mcp-plan.md Task 9) renders in one `ToolResult` body (mcp.md §2.6).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. mcp.md §2.6:
/// "Replacement: a measured hit-rate over real catalogs (§13 Q6)." Twenty is enough to cover
/// every server this crate's own fixture set exercises many times over, with no evidence yet
/// that a real catalog needs more (mcp.md §13 Q3 names the same open question from the ranking
/// side: "theatre" against two servers with four tools, worth revisiting the day a catalog is
/// large enough to need it).
pub const MAX_SEARCH_RESULTS: usize = 20;

/// Byte bound on one tool's re-serialized `inputSchema` before `mcp_search`'s renderer (Task 9)
/// replaces it with an honest byte-count line instead of truncated JSON (mcp.md §2.6, diffs.md
/// §5.6's "a truncated schema is not a schema" reasoning applied to a different format).
///
/// PROVENANCE: Derived, not invented (mcp.md §2.6's own table): `tools::preview`'s eviction
/// budget already bounds what one `ToolResult` may hold, and 8 KiB sits above every schema in
/// this crate's own fixture set while staying well below the point where one server's single
/// tool schema would crowd out `MAX_SEARCH_RESULTS`'s other nineteen results in the same body.
pub const MAX_TOOL_SCHEMA_BYTES: usize = 8 * 1024;

/// Upper bound on how many `McpToolDigest` entries one `JournalEvent::McpServerObserved` body
/// (mcp-plan.md Task 13, `events-crate.md`) may carry for a single server observation — a digest
/// per tool the server advertised, never the schema itself (mcp.md §2.7).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. mcp.md §13 Q6
/// names it explicitly alongside the other three invented bounds above. One hundred is well
/// above every server this crate's own fixture set advertises (two, or thousands only under
/// `--huge-list`'s own deliberately pathological hazard test, which this bound exists to give an
/// honest ceiling rather than an unbounded journal body) and below hermes's own corpus-extreme
/// catalog size (~3,300 tools *across every server combined* — mcp.md §2.1), which is not this
/// bound's problem: `MAX_MANIFEST_TOOLS` caps one server's own observation, not a merged roster.
pub const MAX_MANIFEST_TOOLS: usize = 100;

/// The stdio child's stderr ring's byte bound (mcp.md §3.2's third bullet: stderr is diagnostic,
/// bounded, and never content).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. Chosen to match
/// `crates/vcs/src/config.rs::MAX_STDERR_BYTES`'s own value (4096) — the identical need (bound a
/// child's diagnostic stderr inside a `detail` string) for a crate this one cannot depend on
/// (`ALLOWED["mcp"] = {"events"}`), so the value is copied rather than shared, the same way
/// `crates/vcs/src/git.rs`'s own `POLL_INTERVAL` comment describes for a sibling constant.
pub const MAX_STDERR_BYTES: usize = 4096;

/// Bounded excerpt length for a non-2xx or wrong-content-type HTTP response body inside a
/// `detail` string (mcp.md §3.3).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. Mirrors
/// [`MAX_STDERR_BYTES`]'s own value and reasoning (bound a diagnostic — not the OS pipe buffer
/// this time, an HTTP body) rather than sharing it outright: an HTTP body excerpt and a child's
/// stderr ring are different pieces of third-party output that happen to warrant the same bound.
pub const MAX_BODY_EXCERPT_BYTES: usize = 4096;

#[cfg(test)]
mod tests {
    /// A constant added to this file without a `PROVENANCE:` comment fails this test — the only
    /// way Global Constraint 10 is enforceable rather than aspirational. Reads this file's own
    /// source via `include_str!` rather than a fixture, so the check can never drift from what
    /// actually ships. Ported wholesale from `crates/core/src/config.rs`'s test of the same name
    /// (mcp-plan.md Task 7's own instruction), `include_str!` mechanism included.
    #[test]
    fn every_constant_has_a_provenance_comment() {
        let source = include_str!("constants.rs");
        let lines: Vec<&str> = source.lines().collect();

        let mut constants_checked = 0;
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("pub const") {
                continue;
            }
            constants_checked += 1;

            // Walk backward over the contiguous `///` doc-comment block immediately preceding
            // this constant — the block a reader would actually see attached to it, not any
            // `///` line anywhere earlier in the file.
            let mut doc_lines: Vec<&str> = Vec::new();
            let mut cursor = index;
            while cursor > 0 {
                let prev = lines[cursor - 1].trim_start();
                if prev.starts_with("///") {
                    doc_lines.push(prev);
                    cursor -= 1;
                } else {
                    break;
                }
            }

            assert!(
                !doc_lines.is_empty(),
                "constant `{trimmed}` (line {}) has no doc comment at all",
                index + 1
            );
            assert!(
                doc_lines.iter().any(|doc| doc.contains("PROVENANCE:")),
                "constant `{trimmed}` (line {}) has no PROVENANCE: comment",
                index + 1
            );
        }

        // A guard against the test silently checking nothing if every `pub const` were ever
        // removed or renamed out from under the `starts_with` match above. This file provisions
        // exactly 8 constants (MCP_HANDSHAKE_TIMEOUT, MCP_CALL_TIMEOUT, HTTP_CALL_TIMEOUT,
        // MAX_SEARCH_RESULTS, MAX_TOOL_SCHEMA_BYTES, MAX_MANIFEST_TOOLS, MAX_STDERR_BYTES,
        // MAX_BODY_EXCERPT_BYTES) — `core`'s own test guards `>= 6` for its own, larger and
        // still-growing set; `vcs`'s guards `>= 4`; this is the same floor-not-ceiling check
        // sized to this crate's own count, so a later task's own new constant does not need this
        // number edited to keep passing.
        assert!(
            constants_checked >= 8,
            "expected at least 8 constants, found {constants_checked}"
        );
    }

    /// Exactly four constants carry the literal `PROVENANCE: NONE — an invented bound, flagged
    /// as such rather than dressed up` opening **and** cite mcp.md §13 Q6 by name as their
    /// replacement measurement — this module's own doc comment's claim, proven rather than
    /// merely asserted in prose. Walks each `pub const`'s own *preceding* doc block, the same
    /// way [`every_constant_has_a_provenance_comment`] does, rather than naively splitting the
    /// source on `"pub const"` (which would pair each constant with the *next* constant's doc
    /// block, not its own — the declaration always follows its doc comment, never precedes it).
    #[test]
    fn exactly_four_constants_cite_section_13_q6() {
        let source = include_str!("constants.rs");
        let lines: Vec<&str> = source.lines().collect();

        let mut matching = 0;
        for (index, line) in lines.iter().enumerate() {
            if !line.trim_start().starts_with("pub const") {
                continue;
            }
            let mut doc_lines: Vec<&str> = Vec::new();
            let mut cursor = index;
            while cursor > 0 {
                let prev = lines[cursor - 1].trim_start();
                if prev.starts_with("///") {
                    doc_lines.push(prev);
                    cursor -= 1;
                } else {
                    break;
                }
            }
            let joined = doc_lines.join(" ");
            if joined.contains("PROVENANCE: NONE") && joined.contains("§13 Q6") {
                matching += 1;
            }
        }
        assert_eq!(
            matching, 4,
            "expected exactly 4 constants citing mcp.md §13 Q6 as their replacement measurement"
        );
    }
}
