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

/// The largest `POST /api/show` reply discovery will parse, per model, when it asks Ollama
/// which reasoning-effort levels a model accepts. A longer body is treated as malformed — "no
/// levels" — never parsed.
///
/// PROVENANCE: MEASURED LOCALLY — `qwen3.8:27b-mlx` on Ollama 0.34.4 answered 24,262 bytes on
/// 2026-10-08, 23 KB of it the model's `license` and `modelfile` text; the reply carries no
/// weights and nothing else that grows with the model. 1 MiB is about forty times that: no real
/// reply is cut off, while an endpoint that answers a startup probe with something enormous
/// cannot make discovery parse it, twenty times over. (`ureq` itself stops reading any one
/// `read_to_string` body at 10 MiB, which is the transport's own bound on the bytes held.)
pub const DISCOVERY_SHOW_MAX_BODY_BYTES: usize = 1024 * 1024;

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

/// The rendered `<available_mcp_tools>` catalog block's byte budget (mcp.md §15.2). Over budget,
/// entries drop from the end and a footer line says how many.
///
/// PROVENANCE: [`SKILL_CATALOG_MAX_BYTES`], unchanged, by the maintainer's ruling of 2026-10-05
/// ("Total budget 8192 bytes like `SKILL_CATALOG_MAX_BYTES`"). The block rides the same first-turn
/// prelude as the skills catalog, so it is paid in the same place and buys the same amount.
pub const MCP_CATALOG_MAX_BYTES: usize = 8_192;

/// How many characters of a tool's description the `<available_mcp_tools>` block keeps, ellipsis
/// included (mcp.md §15.2).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. The maintainer's
/// ruling of 2026-10-05 fixed the figure; it is one summary line, enough for the model to pick a
/// tool by name and purpose, with the full text a `mcp_search` away.
pub const MCP_CATALOG_DESCRIPTION_MAX_CHARS: usize = 160;

/// How many parameter names one tool's line in the `<available_mcp_tools>` block lists before it
/// ends the list with an ellipsis (mcp.md §15.2).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. The maintainer's
/// ruling of 2026-10-05 fixed the figure; the line is a pointer to `mcp_search`'s full schema, not
/// a copy of it.
pub const MCP_CATALOG_MAX_PARAMS: usize = 8;

/// How many characters of a server name, a tool name or a parameter name the
/// `<available_mcp_tools>` block keeps, ellipsis included (mcp.md §15.2).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. Every one of these
/// strings is text a server or a configuration file wrote, and without a bound one absurd name
/// could use the whole budget and push every other server's tools out of the block (entries drop
/// from the end). Sixty-four is the longest name Settings accepts for a server (mcp.md §14.2) and
/// the same order as the 64-byte cap the corpus's `mcp__<server>__<tool>` convention puts on a
/// whole tool name (mcp.md §2.3).
pub const MCP_CATALOG_NAME_MAX_CHARS: usize = 64;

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

/// The number of bytes read from one instruction file (`AGENTS.override.md` / `AGENTS.md` /
/// `CLAUDE.md`) before the chain truncates it at a line boundary and renders a notice, rather
/// than dropping it whole (memory.md §2.6).
///
/// PROVENANCE: claude-code's own `CLAUDE.md` limit — the only per-file cap in the corpus a
/// shipping harness enforces (`reports/claude-code.md`: hard caps, 200 lines / 25 KB).
pub const MAX_INSTRUCTION_FILE_BYTES: usize = 25_000;

/// The combined byte budget across every instruction file the chain merges, outermost-first
/// (memory.md §2.6). Once the next file would exceed it, the block stops taking files and
/// appends one notice line naming how many files and bytes were omitted.
///
/// PROVENANCE: openclaw's `DEFAULT_BOOTSTRAP_TOTAL_MAX_CHARS = 60_000` (`reports/openclaw.md`)
/// — the corpus's only across-files total.
pub const MAX_INSTRUCTION_TOTAL_BYTES: usize = 60_000;

/// The number of ancestor directories the chain walks from `cwd` up to (and including) the
/// project root before it stops (memory.md §2.6).
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. A source
/// tree sixteen directories below its git root is already pathological. The principled
/// replacement is a measured depth distribution from the maintainer's own repositories;
/// memory.md §8 Q5 is the question that gets it.
pub const MAX_INSTRUCTION_DEPTH: usize = 16;

/// The memory file's byte cap, enforced on the `memory` tool's `add` (memory.md §4.5) — never
/// on read: the `Preamble` layer shows a human-authored `MEMORY.md` whole, uncapped, because
/// truncating a human's own file on read would violate memory.md §4.5's read/write asymmetry
/// in the wrong direction (instructions may be read lossily; memory may not be silently cut).
///
/// PROVENANCE: claude-code's `MEMORY.md` cap, the same 25 KB as its `CLAUDE.md` limit.
///
/// Duplicated in `hephaestus_tools::tools::memory` because `tools` cannot depend on `core`
/// (memory-plan Task 3); `memory_caps_match_tools_copy` below pins the two equal.
pub const MAX_MEMORY_BYTES: usize = 25_000;

/// The memory file's entry cap, enforced on the `memory` tool's `add` (memory.md §4.5). An
/// over-cap `add` fails rather than truncates, with a message telling the model to
/// consolidate existing entries first.
///
/// PROVENANCE: claude-code's 200-line cap, read as entries because this file's unit is a
/// bullet.
///
/// Duplicated in `hephaestus_tools::tools::memory` because `tools` cannot depend on `core`
/// (memory-plan Task 3); `memory_caps_match_tools_copy` below pins the two equal.
pub const MAX_MEMORY_ENTRIES: usize = 200;

/// The `task` tool's name (subagents.md §7.1's ruling). The single source of the string, so
/// `step.rs`'s inline-routing check (`call.name == TASK_TOOL_NAME`, Task 4) and
/// `TaskTool::name()` (`crates/core/src/task_tool.rs`, Task 3) read the same literal and cannot
/// drift apart — the identical reason `crates/tools/src/tools/todo.rs` names itself `"todo"`
/// in exactly one place.
///
/// PROVENANCE: subagents.md §7.2 itself — the ruling table there names `task` the plurality
/// choice across the surveyed harnesses (claude-code, deepagents, opencode all ship `task`) and
/// rejects `spawn_agent`/`subagent` (encodes a mechanism §2.4 plans to change) and `delegate`
/// (reads as "hand off and stop" to a model, the opposite of this tool's blocking call).
pub const TASK_TOOL_NAME: &str = "task";

/// `SubagentConfig::max_depth`'s default (`crates/core/src/ingredients.rs`, Task 5). The `task`
/// tool is removed from a child's advertised catalog — never refused at call time — once the
/// child would be AT this depth (subagents.md §6.1's ruling); depth is computed by walking
/// `SessionSummary.parent`, which Task 8 wires up. This constant only carries the number and
/// its provenance; the walk and the removal are later tasks' work.
///
/// PROVENANCE: the corpus's convergent default. openclaw's `DEFAULT_SUBAGENT_MAX_SPAWN_DEPTH = 1`;
/// opencode's `subagent_depth` default 1, enforced by walking the `parentID` chain; hermes's
/// `max_spawn_depth` default 1 (its depth is role-derived, so 1 means flat). claude-code's 3 is
/// the corpus outlier and it has BACKGROUND children, which is what makes a manager-of-managers
/// useful; under subagents.md §2.2 a depth-3 tree is three nested blocking turns on one thread,
/// so claude-code's reason for 3 does not transfer here. jcode gates recursion behind an
/// explicit `swarm-deep` mode rather than a number.
pub const SUBAGENT_MAX_DEPTH: u32 = 1;

/// `SubagentConfig::max_children_per_turn`'s default (`crates/core/src/ingredients.rs`, Task 5).
/// Explicitly NOT a concurrency bound: under subagents.md §2.2 at most one child ever runs, at
/// any time, so there is no concurrency in this design for a cap to bound. What this bounds is
/// CUMULATIVE cost — how many children one parent turn may spawn serially before it has held
/// gui.md §3.6's server-wide slot too long. Exceeding it is a `ToolFailure` (a later task's
/// enforcement), not a silent no-op.
///
/// PROVENANCE: openclaw's 5-children-per-agent cap — the only per-agent CUMULATIVE cap in the
/// corpus (its separate 8-child limit is a concurrency cap, which this design has no use for
/// because it has no concurrency). claude-code's 20 and hermes's 10 are also concurrency caps,
/// not cumulative ones, so neither transfers here either.
pub const SUBAGENT_MAX_CHILDREN_PER_TURN: u32 = 5;

/// `SubagentConfig::max_concurrent_children`'s default (`crates/core/src/ingredients.rs`,
/// concurrent-turns-plan.md Task 9, concurrent-turns.md §6.5's ruling). A genuine CONCURRENCY
/// bound — unlike [`SUBAGENT_MAX_CHILDREN_PER_TURN`]'s cumulative one — enforced in
/// `Delegate::begin` alongside depth/budget, only against `background: true` requests: a
/// blocking child never overlaps with anything else this turn does (subagents.md §2.2), so the
/// bound is meaningless for it. Exceeding it is a `ToolFailure` naming the bound, like the other
/// two, never a silent no-op.
///
/// PROVENANCE: NONE — an invented bound, flagged as such, and deliberately set BELOW
/// `SUBAGENT_MAX_CHILDREN_PER_TURN` so the cumulative cap still bites on a fan-out. The corpus's
/// concurrency caps (claude-code 20, openclaw 8, hermes 10) are all far larger and all sit on
/// harnesses with no server-wide turn ceiling; here every child also consumes one of
/// `CONCURRENCY_MAX_TURNS`'s slots, so a large per-parent number would only ever be the smaller
/// of two bounds pretending to be the binding one.
pub const SUBAGENT_MAX_CONCURRENT_CHILDREN: u32 = 3;

/// `ConcurrencyConfig::max_turns`'s default (`crates/core/src/ingredients.rs`,
/// concurrent-turns-plan.md Task 9, concurrent-turns.md §4.3's `[concurrency] max_turns`) — the
/// server-wide ceiling on simultaneously running turns (Global Constraint 8). Read once by
/// `crates/cli/src/main.rs::server_for` and handed to `Server::set_max_turns`; `Server::new`/
/// `Server::with_ingredients` also default to this SAME constant rather than a second hardcoded
/// `8`, so the TOML-less bare-`Server` shape a test builds and a real `hephaestus.toml` with no
/// `[concurrency]` table both land on the identical number by construction.
///
/// PROVENANCE: openclaw's `DEFAULT_MAX_CONCURRENT_SUBAGENTS = 8` — the nearest corpus figure,
/// and named as an ANALOGY rather than a match (concurrent-turns.md §4.3/§11 Q7): openclaw
/// bounds one agent's children, this bounds one daemon's turns. claude-code's 20 and hermes's 10
/// are the same species of number. What the bound exists for is stated rather than implied: at N
/// turns this daemon holds N provider sockets and may hold N concurrent `bash` children in ONE
/// project directory.
pub const CONCURRENCY_MAX_TURNS: u32 = 8;

/// Session configuration `server` supplies. Everything `core` needs about a session that is
/// not itself part of the log — merged config (design.md 4.1), not defaulted here.
#[derive(Clone)]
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

impl SessionConfig {
    /// Applies one turn's own reasoning-effort choice to the requests this config shapes: the
    /// level a request uses is the turn's choice if it made one, else the profile's default
    /// (what [`crate::ingredients::build_agent_parts`] left in `params.reasoning_effort`), else
    /// nothing — and `None` here leaves the profile's default exactly as it was.
    ///
    /// `server` calls this once, right after `AgentIngredients::build`, for an ordinary
    /// `turn/submit` on both turn paths (threaded and inline). Nothing else does: a child
    /// session builds its own `SessionConfig` and keeps the profile default, so does a manual
    /// `turn/compact`, and the wake-up turn the server starts when a background child settles.
    /// A compaction pass that runs INSIDE a turn shares that turn's config and so its level;
    /// its summary request is shaped from the same `params` as the turn's steps.
    pub fn choose_reasoning_effort(&mut self, effort: Option<String>) {
        if effort.is_some() {
            self.params.reasoning_effort = effort;
        }
    }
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

    // memory-plan Task 3: pinned against tools' copy. `MAX_MEMORY_BYTES` and
    // `MAX_MEMORY_ENTRIES` are duplicated in `hephaestus_tools::tools::memory` because `tools`
    // cannot depend on `core` (crate graph, `core -> tools` is the only legal direction), so
    // this test asserts the two copies stay equal from the `core` side of that edge. Reached via
    // `hephaestus_tools::{MAX_MEMORY_BYTES, MAX_MEMORY_ENTRIES}` — the crate-root re-export
    // `crates/tools/src/lib.rs` now carries (memory.md §4.5), since `mod tools;` there is
    // private and no `tools::memory::*` path reaches past that crate's boundary.
    #[test]
    fn memory_caps_match_tools_copy() {
        assert_eq!(
            super::MAX_MEMORY_BYTES,
            hephaestus_tools::MAX_MEMORY_BYTES,
            "core::config::MAX_MEMORY_BYTES must match tools' duplicated copy (memory-plan \
             Task 3)"
        );
        assert_eq!(
            super::MAX_MEMORY_ENTRIES,
            hephaestus_tools::MAX_MEMORY_ENTRIES,
            "core::config::MAX_MEMORY_ENTRIES must match tools' duplicated copy (memory-plan \
             Task 3)"
        );
    }

    /// webfetch.md §3.5 (webfetch-plan.md Task 9): the largest result `webfetch` can return stays
    /// under the eviction threshold, so a fetched page is never evicted by size.
    ///
    /// The reason is §3.5's. An evicted result is read back with `read`, and a `read` of the
    /// middle of the evicted file is page text with no frame around it: the untrusted-content
    /// notice and both markers sit at the top and the bottom of the file, not on the lines a paged
    /// `read` returns. Keeping every `webfetch` result under `EVICTION_THRESHOLD_BYTES` means
    /// fetched text only ever reaches the model inside its frame. (Compaction's pruning tier can
    /// still evict an OLD fetch result by age; webfetch.md §14 Q10 names that residual.) Beside
    /// memory's pair above, and reached the same way: through the crate-root re-export
    /// `crates/tools/src/lib.rs` carries, `core -> tools` being the one direction the boundary map
    /// allows. The two values are bound to locals so the comparison is a check of two numbers at
    /// run time, not a constant expression `clippy::assertions_on_constants` rejects.
    #[test]
    fn webfetch_output_stays_under_the_eviction_threshold() {
        let largest_result = hephaestus_tools::WEBFETCH_MAX_OUTPUT_BYTES;
        let threshold = super::EVICTION_THRESHOLD_BYTES;
        assert!(
            largest_result < threshold,
            "WEBFETCH_MAX_OUTPUT_BYTES ({largest_result}) must stay under \
             EVICTION_THRESHOLD_BYTES ({threshold}): an evicted fetch is read back without its \
             frame (webfetch.md §3.5)"
        );
    }
}
