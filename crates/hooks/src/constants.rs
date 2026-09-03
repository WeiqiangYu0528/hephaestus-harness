//! Every retry budget, timeout, and threshold this crate uses, with provenance (CLAUDE.md,
//! "Constants cite provenance"; hooks-plan.md Global Constraint 10). Every `pub const` below
//! carries a comment containing the literal string `PROVENANCE:`, naming either a specific peer
//! harness's documented default or an honest `NONE` when the bound is invented.
//! `every_constant_has_a_provenance_comment` reads this file's own source via `include_str!` and
//! fails the build if a constant is added without one — ported wholesale from
//! `crates/mcp/src/constants.rs:148-215` (`core`'s own test of the same shape before that), down
//! to the `include_str!` mechanism, the fourth place in the workspace this exact test shape
//! lives (`core`, `vcs`, `mcp`, now `hooks`).
//!
//! **Two of the five carry `PROVENANCE: NONE` and cite hooks.md §13.2 Q9 as their replacement
//! measurement**: [`HOOK_DETACHED_DEADLINE`] and [`HOOK_POLL_INTERVAL`] — §13.2 Q9's own
//! sentence: *"The measurement is real hooks over real use: p50/p99 of a Python hook's cold
//! start on the critical path with speculation disabled. Until measured, neither may be cited
//! as validated."* The other three each cite a named peer default: [`HOOK_TIMEOUT_DEFAULT`]
//! (jcode), [`HOOK_STDERR_CAP`] (jcode), [`HOOK_STOP_BLOCK_CAP`] (claude-code).

use std::time::Duration;

/// The timeout a `"command"` handler gets when its own `hooks.json` entry has no `"timeout"`
/// key (hooks.md §5.1). claude-code's own unit is seconds; this value is jcode's default,
/// converted.
///
/// PROVENANCE: `jcode/crates/jcode-config-types/src/lib.rs:891` (`pre_tool_timeout_ms: 5000`),
/// `jcode/docs/HOOKS.md:18` — jcode's own `pre_tool` default. A named peer default is
/// provenance; five seconds chosen by feel is not (CLAUDE.md, "Constants cite provenance").
pub const HOOK_TIMEOUT_DEFAULT: Duration = Duration::from_millis(5_000);

/// The byte bound `verdict::interpret` caps every `stderr_summary` at, whatever text ends up
/// there (raw stderr, a parsed `reason`/`summary`/`systemMessage`, hooks.md §5.3) — never
/// model-visible on its own, but reaching the model inside a `Synthetic` `ToolResult` when the
/// decision is `Deny` (hooks-plan.md Global Constraint 22).
///
/// PROVENANCE: `jcode/docs/HOOKS.md:76` — "exit 2 blocks with stderr (<=2000 chars) fed to the
/// model."
pub const HOOK_STDERR_CAP: usize = 2_000;

/// How many consecutive `Stop` blocks `turn.rs` (hooks-plan.md Task 6) tolerates before ending
/// the turn with a notice instead of reopening it again.
///
/// PROVENANCE: `claude-code/CHANGELOG.md:2276` — "the turn now ends with a warning after 8
/// consecutive blocks (override via `CLAUDE_CODE_STOP_HOOK_BLOCK_CAP`)." Hephaestus ships no
/// override of its own in v1 (hooks.md §11); the CHANGELOG line's own mention of an override
/// name is what makes 8 a *default* rather than a hard limit this crate invented, and is why it
/// is citable provenance rather than a copied number.
pub const HOOK_STOP_BLOCK_CAP: u32 = 8;

/// How long `DetachedReaper` (`runner.rs`) lets an observer's un-awaited child keep running
/// before killing **and** reaping it, at the next hook dispatch or at session close
/// (hooks.md §6.2).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. hooks.md
/// §13.2 Q9 names the real measurement this would be replaced by: p50/p99 of a real observer
/// hook's own runtime. Deliberately generous — long enough that an ordinary notification script
/// (a desktop alert, a log line) never gets killed mid-flight, short enough that a daemon left
/// running for days does not accumulate genuinely stuck children forever.
pub const HOOK_DETACHED_DEADLINE: Duration = Duration::from_secs(300);

/// Polling granularity for `runner::run`'s hand-rolled `try_wait` loop (hooks.md §6.1,
/// hooks-plan.md Global Constraint 1 — no `wait-timeout` crate, no async runtime).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. hooks.md
/// §13.2 Q9 names it alongside [`HOOK_DETACHED_DEADLINE`]. Matches
/// `crates/mcp/src/stdio.rs::POLL_INTERVAL`'s own value (5ms) and reasoning — not imported
/// (`ALLOWED["hooks"]` forbids naming `mcp` at all, hooks-plan.md Global Constraint 4), so this
/// crate re-picks the identical value on the identical reasoning: shrinking it burns more CPU
/// spinning; growing it adds up to that much latency to an already-finished check.
pub const HOOK_POLL_INTERVAL: Duration = Duration::from_millis(5);

#[cfg(test)]
mod tests {
    /// A constant added to this file without a `PROVENANCE:` comment fails this test — the only
    /// way Global Constraint 10 is enforceable rather than aspirational. Reads this file's own
    /// source via `include_str!` rather than a fixture, so the check can never drift from what
    /// actually ships. Ported wholesale from `crates/mcp/src/constants.rs`'s test of the same
    /// name, `include_str!` mechanism included.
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
        // exactly 5 constants (HOOK_TIMEOUT_DEFAULT, HOOK_STDERR_CAP, HOOK_STOP_BLOCK_CAP,
        // HOOK_DETACHED_DEADLINE, HOOK_POLL_INTERVAL) — sized to this crate's own count, so a
        // later task's own new constant does not need this number edited to keep passing.
        assert_eq!(
            constants_checked, 5,
            "expected exactly 5 constants, found {constants_checked}"
        );
    }

    /// Exactly two constants carry the literal `PROVENANCE: NONE` opening **and** cite
    /// hooks.md §13.2 Q9 by name as their replacement measurement — this module's own doc
    /// comment's claim, proven rather than merely asserted in prose. Mirrors
    /// `crates/mcp/src/constants.rs::exactly_four_constants_cite_section_13_q6`'s own shape.
    #[test]
    fn exactly_two_constants_cite_section_13_2_q9() {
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
            if joined.contains("PROVENANCE: NONE") && joined.contains("§13.2 Q9") {
                matching += 1;
            }
        }
        assert_eq!(
            matching, 2,
            "expected exactly 2 constants citing hooks.md §13.2 Q9 as their replacement measurement"
        );
    }
}
