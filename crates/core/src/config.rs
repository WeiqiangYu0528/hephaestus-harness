//! The numbers, and where they came from (Global Constraint 11 / spec §8.2). Every
//! `pub const` in this file carries a comment containing the literal string `PROVENANCE:`,
//! naming either a measured local observation or a specific peer harness's documented
//! default with a file reference. `every_constant_has_a_provenance_comment` below reads this
//! file's own source and fails the build if a constant is added without one — the rule is
//! auditable by reading this one file, and enforced rather than aspirational.

use std::path::PathBuf;
use std::time::Duration;

use hephaestus_events::DrainMode;
use hephaestus_providers::RequestParams;
use hephaestus_tools::preview::PreviewBudget;

/// The number of RETRIES the recovery ladder allows against the same provider before it
/// `Rotate`s — 3 retries AFTER the initial attempt, so up to 4 same-provider attempts total
/// (`recovery_for`'s `attempt <= MAX_ATTEMPTS_PER_STEP` cadence returns `Retry` for attempts
/// 1-3 and only rotates at attempt 4). The name matches pi's own "3 retries" provenance below,
/// not the total-attempts count — read literally as "3 attempts" it is an off-by-one trap.
///
/// PROVENANCE: pi's agent-level retry default (`AgentSession._prepareRetry`, 3 retries). dsh
/// chose 2, opencode 5; this is the middle of three independent choices. No local incident
/// exists yet — this project has shipped nothing — so a peer default with a file reference is
/// the honest substitute, per AGENTS.md's rule read in spec §8.2.
pub const MAX_ATTEMPTS_PER_STEP: u32 = 3;

/// PROVENANCE: pi and opencode both chose a 2s base with exponential backoff.
pub const RETRY_BASE_DELAY: Duration = Duration::from_secs(2);

/// PROVENANCE: opencode's cap for header-less backoff (`session/retry.ts`).
pub const RETRY_MAX_DELAY: Duration = Duration::from_secs(30);

/// Wall-clock budget for one child process.
///
/// PROVENANCE: MEASURED LOCALLY. The tools lane found that a backgrounded `cmd &` consumes the
/// FULL budget before reporting `Exited{0}` (203ms observed against a 200ms budget) because
/// there are no process groups — so this constant directly sizes that worst case, not a
/// typical workload. See core spec §13 Q3: a slow-but-legitimate `cargo test` reaching 120s is
/// indistinguishable from a hung daemon, which is a known cost of this shape.
pub const EXEC_TIMEOUT: Duration = Duration::from_secs(120);

/// Steps in one turn before the loop stops.
///
/// PROVENANCE: NONE. This is an invented bound to stop an infinite tool loop, and it is
/// flagged as such rather than dressed up (spec §13 Q6). The principled replacement is a loop
/// DETECTOR — dsh's repeated-identical-action intervention, openclaw's `ToolLoopIntervention` —
/// not a larger ceiling.
pub const MAX_STEPS_PER_TURN: u32 = 50;

/// Body size above which a tool result is evicted (spec §7).
///
/// PROVENANCE: opencode's `Truncate.Service` default (50 KB) and dsh's `maxInlineBytes`
/// (50000) independently chose the same figure.
pub const EVICTION_THRESHOLD_BYTES: usize = 50_000;

/// PROVENANCE: opencode's tool-output default (2000 lines); head/tail split follows dsh's
/// compaction pruner (head 4096 / tail 1024 chars, i.e. ~4:1).
pub const PREVIEW_BUDGET: PreviewBudget = PreviewBudget {
    head_lines: 40,
    tail_lines: 10,
    max_bytes: 4_000,
};

/// Connect timeout for the zero-config discovery probes (provider-wiring spec §3.9) — the
/// dedicated short-timeout transport `discovery::discovery_transport` builds, NOT the turn
/// transport's `Timeouts` (a probe at startup must never hang the launch).
///
/// PROVENANCE: MEASURED LOCALLY — the Ollama probe targets loopback, where TCP connect is
/// sub-millisecond when the daemon is up (live-verified 2026-08-21); 500ms bounds a
/// firewalled/blackholed hang while never false-failing a healthy daemon. Peer precedent for
/// a network catalog fetch at startup: codex fetches its model catalog from a remote
/// `/models` endpoint (with a 5-min TTL) rather than treating it as free
/// (../reports/codex.md §4).
pub const DISCOVERY_CONNECT_TIMEOUT_MS: u64 = 500;

/// Time-to-headers for a discovery listing response, once connected.
///
/// PROVENANCE: a `/v1/models` listing is a small bounded JSON document — the hosted APIs
/// answer well under a second; 5s tolerates a slow WAN or a briefly busy local daemon while
/// keeping worst-case startup delay visible-but-short. Same catalog-fetch precedent as the
/// connect timeout above (../reports/codex.md §4).
pub const DISCOVERY_RESPONSE_TIMEOUT_MS: u64 = 5_000;

/// Maximum models one discovered source contributes to the synthesized config.
///
/// PROVENANCE: roster sanity — the `/model` picker and `/status` render every entry, and
/// OpenAI's unfiltered listing runs to dozens of ids. Peer precedent for curating rather
/// than mirroring a raw listing: pi ships a generated, curated model catalog instead of the
/// endpoint's full output (../reports/pi.md §8.6). A user who wants more writes
/// `hephaestus.toml` — discovery is the zero-config path, not the only path.
pub const DISCOVERY_MODEL_CAP: usize = 20;

/// Session configuration `server` supplies. Everything `core` needs about a session that is
/// not itself part of the log — merged config (design.md 4.1), not defaulted here.
pub struct SessionConfig {
    /// The session's working directory: sandbox root and where relative tool arguments
    /// resolve against.
    pub cwd: PathBuf,
    /// The provider request parameters this session's steps are shaped against.
    pub params: RequestParams,
    /// Where `core` writes a tool result's full body once it is evicted from the live
    /// surface (spec §7).
    pub eviction_dir: PathBuf,
    /// How pending steering items drain onto the surface (design.md 2.4).
    pub drain_mode: DrainMode,
}

#[cfg(test)]
mod tests {
    /// A constant added to this file without a `PROVENANCE:` comment fails this test — the
    /// only way Global Constraint 11 is enforceable rather than aspirational. Reads this
    /// file's own source via `include_str!` rather than a fixture, so the check can never
    /// drift from what actually ships.
    #[test]
    fn every_constant_has_a_provenance_comment() {
        let source = include_str!("config.rs");
        let lines: Vec<&str> = source.lines().collect();

        let mut constants_checked = 0;
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("pub const") {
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

        // A guard against the test silently checking nothing if every `pub const` were
        // ever removed or renamed out from under the `starts_with` match above.
        assert!(
            constants_checked >= 6,
            "expected at least 6 constants, found {constants_checked}"
        );
    }
}
