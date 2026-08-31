//! The numbers, and where they came from (Global Constraint 11 / diffs.md §5.6, §10 Q5). Every
//! `pub(crate) const` in this file carries a comment containing the literal string
//! `PROVENANCE:`, naming either a measured local observation or a specific peer harness's
//! documented default with a file reference. `every_constant_has_a_provenance_comment` below
//! reads this file's own source and fails the build if a constant is added without one — the
//! rule is auditable by reading this one file, and enforced rather than aspirational. Ported
//! wholesale from `crates/core/src/config.rs` (diffs-plan.md Task 5's own instruction), down to
//! the `include_str!` mechanism.
//!
//! Collects every constant Tasks 2-4 provisioned inline, each with a comment promising it would
//! move here: `git.rs`'s `SNAPSHOT_TIMEOUT`, `manifest.rs`'s `MAX_MANIFEST_FILES`, `render.rs`'s
//! `MAX_DIFF_BYTES`, `status.rs`'s `MAX_STDERR_BYTES`. `git.rs`'s `POLL_INTERVAL` stays put —
//! it is polling granularity, not a provenance-bearing bound, by its own doc comment's
//! reasoning, and `GIT_IDENTITY_NAME`/`GIT_IDENTITY_EMAIL` stay put for the same reason: neither
//! is "a retry budget, timeout, or threshold" (Global Constraint 10's own scoping).

use std::time::Duration;

/// Wall-clock budget for one `git` invocation (diffs.md §2.8). On expiry `Git::run` kills and
/// reaps the child and reports a timeout — a §3 honesty state, not an error.
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up
/// (`core::config::MAX_STEPS_PER_TURN`'s own wording). The principled replacement is a measured
/// number from the maintainer's own repositories (diffs.md §10 Q5).
pub(crate) const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(5);

/// Bound on how many files [`crate::manifest::manifest`] reports before truncating (diffs.md
/// §5.6).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up
/// (`core::config::MAX_STEPS_PER_TURN`'s own wording). It exists to keep one `JournalEvent` body
/// small; a manifest listing 1000 files is already past what any UI lists. The principled
/// replacement is a measured p99 from the maintainer's own turns (diffs.md §10 Q5).
pub(crate) const MAX_MANIFEST_FILES: usize = 1000;

/// Bound on the rendered diff's byte length (diffs.md §5.6).
///
/// PROVENANCE: derived, not invented (diffs.md §5.6's table): `server::transport::MAX_FRAME_BYTES`
/// is 20 MB and one `Response::TurnDiff` must fit in one frame with its envelope;
/// `server::blob::MAX_BLOB_BYTES` is 12 MiB, the largest payload this protocol already carries.
/// 4 MiB sits below both **by value, not by import** — `ALLOWED["vcs"] = set()` forbids a `vcs`
/// -> `server` edge (Global Constraint 4), so the two names above are cited in this comment as
/// documentation, not linked as a dependency — and above any diff a human actually reads.
pub(crate) const MAX_DIFF_BYTES: usize = 4 * 1024 * 1024;

/// The `Failed { detail }` bound (diffs.md §5.6).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up
/// (`core::config::MAX_STEPS_PER_TURN`'s own wording). `git`'s stderr for a single failed
/// invocation is ordinarily a few lines; 4 KiB comfortably holds that while still bounding what
/// a hostile or pathological `git` (a custom credential helper writing to stderr in a loop, for
/// instance) could inject into a log entry or a wire response. `cli::MAX_LOGGED_MESSAGE_BYTES`
/// is 4096 for the same reason — a diagnostic, not a payload.
pub(crate) const MAX_STDERR_BYTES: usize = 4096;

#[cfg(test)]
mod tests {
    /// A constant added to this file without a `PROVENANCE:` comment fails this test — the
    /// only way Global Constraint 11 is enforceable rather than aspirational. Reads this file's
    /// own source via `include_str!` rather than a fixture, so the check can never drift from
    /// what actually ships. Ported wholesale from `crates/core/src/config.rs`'s test of the same
    /// name (diffs-plan.md Task 5).
    #[test]
    fn every_constant_has_a_provenance_comment() {
        let source = include_str!("config.rs");
        let lines: Vec<&str> = source.lines().collect();

        let mut constants_checked = 0;
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("pub(crate) const") {
                continue;
            }
            constants_checked += 1;

            // Walk backward over the contiguous `///` doc-comment block immediately
            // preceding this constant — the block a reader would actually see attached to
            // it, not any `///` line anywhere earlier in the file.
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

        // A guard against the test silently checking nothing if every `pub(crate) const` were
        // ever removed or renamed out from under the `starts_with` match above. This crate
        // provisions exactly 4 constants here (SNAPSHOT_TIMEOUT, MAX_MANIFEST_FILES,
        // MAX_DIFF_BYTES, MAX_STDERR_BYTES) — `core`'s own test guards `>= 6` for its own,
        // larger set; this is the same check sized to this crate's own count.
        assert!(
            constants_checked >= 4,
            "expected at least 4 constants, found {constants_checked}"
        );
    }
}
