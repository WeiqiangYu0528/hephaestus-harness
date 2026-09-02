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

/// The percent of the body budget (compaction.md §2.4) at which the preventive compaction
/// trigger fires.
///
/// PROVENANCE: deepagents' documented default (`trigger=("fraction", 0.85)`). jcode warns at 80
/// and criticals at 95; this is the middle of three independent choices, the same reasoning
/// `MAX_ATTEMPTS_PER_STEP` already uses for its own "middle of three".
pub const COMPACTION_TRIGGER_PERCENT: u64 = 85;

/// The percent of the body budget the preventive trigger compacts down to (compaction.md §2.4).
///
/// PROVENANCE: NONE — an invented bound between two peer shapes, flagged as such rather than
/// dressed up. deepagents keeps 0.10 of the window; opencode/pi/openclaw keep a fixed
/// 20 000-token tail instead. Neither converts to a percentage of a body budget without
/// inventing something. §12 Q3 is the measurement that replaces it.
pub const COMPACTION_TARGET_PERCENT: u64 = 60;

/// The number of whole steps the summary tier's summarizable head always stops short of
/// (compaction.md §3.2).
///
/// PROVENANCE: jcode's `RECENT_TURNS_TO_KEEP = 10`, an exact peer default with a name.
/// Expressed in this project's own unit (whole steps, §3.1) because the peers'
/// token-denominated tails need a tokenizer to enforce.
pub const RETAINED_TAIL_STEPS: u32 = 10;

/// The number of whole steps the prune tier's prunable region always stops short of
/// (compaction.md §3.2).
///
/// PROVENANCE: NONE — invented, flagged. opencode protects the most recent
/// `PRUNE_PROTECT = 40 000` tokens' worth of output from its prune tier; the *shape* is
/// opencode's and the *number* is not, because the token unit is unavailable here. It must be
/// strictly less than `RETAINED_TAIL_STEPS` or the escalation stops being additive (§4.3), and
/// that relation is asserted by a `const` assertion, not by a comment.
pub const PRUNE_PROTECT_STEPS: u32 = 3;

/// The circuit breaker: after this many compaction rejections in one session, the summary tier
/// stops attempting further compaction (compaction.md §4.6).
///
/// PROVENANCE: claude-code's circuit breaker ("after 3 attempts"), applied per session.
pub const MAX_COMPACTION_REJECTIONS: u32 = 3;

/// compaction.md §4.3: the prune tier must be able to reclaim INSIDE the tail the summary tier
/// keeps, or the escalation from tier 1 to tier 2 stops being additive. Proven by a compile-fail
/// doctest below, reconstructing the same shape with values that violate the relation — no
/// existing compile-fail precedent exists elsewhere in this workspace, so this is the standard
/// `compile_fail` doc-test form.
///
/// ```compile_fail
/// const RETAINED_TAIL_STEPS: u32 = 3;
/// const PRUNE_PROTECT_STEPS: u32 = 10;
/// const _: () = assert!(PRUNE_PROTECT_STEPS < RETAINED_TAIL_STEPS,
///     "compaction.md §4.3: the prune tier must be able to reclaim INSIDE the tail the summary \
///      tier keeps, or the escalation stops being additive");
/// ```
const _: () = assert!(
    PRUNE_PROTECT_STEPS < RETAINED_TAIL_STEPS,
    "compaction.md §4.3: the prune tier must be able to reclaim INSIDE the tail the summary \
     tier keeps, or the escalation stops being additive"
);

/// The frontmatter `description`'s byte cap (skills.md §2.6). Also reused, deliberately, as the
/// cap on a `turn/submit` skill invocation's `arguments` string (skills.md §6.2): "a skill
/// argument longer than a skill description is a paste, not an argument."
///
/// PROVENANCE: opencode enforces exactly 1024 characters on `description` with a regex
/// (`reports/opencode.md`). Adopted unchanged rather than invented.
pub const SKILL_DESCRIPTION_MAX_BYTES: usize = 1024;

/// The skill body's byte cap, past the closing frontmatter fence (skills.md §2.6).
///
/// PROVENANCE: Claude Code's guidance is a body under 5,000 words (`reports/claude-code.md`) ≈
/// 32 KiB at typical English density; doubled, because this cap is a refusal threshold rather
/// than a style guideline and should not fire on a legitimately long skill.
pub const SKILL_BODY_MAX_BYTES: usize = 65_536;

/// The rendered `<available_skills>` catalog block's byte budget (skills.md §2.6, §4.3). Over
/// budget, entries drop from the end and a footer line says how many.
///
/// PROVENANCE: openclaw budgets its `<available_skills>` block at 18,000 characters / 150
/// skills (`reports/openclaw.md`). Halved: openclaw's block sits above its cache-boundary
/// sentinel in a memoized prefix, while this one is paid inside the session's first turn
/// (skills.md §4.4), so the same budget buys less.
pub const SKILL_CATALOG_MAX_BYTES: usize = 8_192;

/// The maximum number of skills one scan will list (skills.md §2.6). Past this, an otherwise
/// valid candidate is skipped rather than listed.
///
/// PROVENANCE: openclaw's 150 (`reports/openclaw.md`), rounded up to the next round number. The
/// rounding itself is `PROVENANCE: NONE`, flagged as such.
pub const SKILL_COUNT_MAX: usize = 200;

/// The maximum number of directory entries one root's scan will look at before stopping and
/// reporting `ScannedRoot { truncated: true }` (skills.md §2.6).
///
/// PROVENANCE: NONE — an invented bound, flagged as such. A guard against a root pointed at a
/// directory with a million entries; the scan stops and the root is reported truncated.
pub const SKILL_DIR_SCAN_MAX_ENTRIES: usize = 1000;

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
    /// The model's context window, in tokens, when known (compaction.md §2.3). `None` is the
    /// ORDINARY state on the zero-config discovery path — a discovered Ollama or hosted model
    /// reports no window — and it disables the preventive compaction trigger entirely rather
    /// than defaulting one: both directions of a wrong guessed window are harmful, so an absent
    /// window is reported as `Readiness::NoContextWindow`, never silently substituted.
    pub context_window: Option<u32>,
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
