//! The frozen system prompt (design.md 2.7, core spec §10).
//!
//! Three layers, joined in order: harness identity, project instructions
//! (`AGENTS.md`/`CLAUDE.md`, design.md 3.8), then the tool catalog's own section
//! ([`hephaestus_tools::prompt_section`]). Assembly is pure and deterministic — the same
//! inputs always produce the same bytes, which is what makes the provider's prompt cache
//! prefix stable (design.md 2.7's invariant). Nothing here appends to the log; that is
//! [`crate::session::author_preamble`]'s job, exactly once per session.

use std::path::Path;

use hephaestus_events::SystemPrompt;
use hephaestus_tools::{FsOperations, Tool};

use crate::instructions::{self, ReadOutcome};

/// The minimal identity layer every session's prompt opens with.
///
/// Carries the one line the tools lane asked for (core spec §10, tools-crate.md carry-forward
/// 9): backgrounding a command with `cmd &` does not make it return early. Without process
/// groups, the harness has no way to observe the child's own exit until the whole
/// `EXEC_TIMEOUT` has elapsed, so a backgrounded command looks hung rather than successful.
/// Prompt guidance is the cheap mitigation; process groups are the expensive one the tools
/// lane measured as out of reach (core spec §13 Q3).
pub const HARNESS_IDENTITY: &str = "You are Hephaestus, an autonomous coding agent working directly in a user's project. You read, write, and run code through the tools you are given, and you report back plainly on what you did and why.\n\nDo not background a command with `cmd &`. The harness has no process groups, so a backgrounded command consumes the entire execution timeout before the harness can confirm whether it succeeded — it will look hung, not fast. Run commands in the foreground and let them finish.";

/// Layers, in order: harness identity, then project instructions (when present), then
/// `tools::prompt_section(tools)`. Assembled once, at session start (design.md 2.7). There is
/// deliberately no way to rebuild this mid-session: that is what "frozen" means, and
/// [`crate::session::author_preamble`]'s append check enforces it (one `Preamble` per log).
///
/// A `None` `project_instructions` omits that layer entirely rather than leaving an empty
/// section — the assembled prompt has no stray blank lines to account for it. Every layer is
/// trimmed of leading/trailing whitespace before joining, so a file read with a trailing
/// newline (as most are) never introduces an extra blank line at a boundary.
pub fn assemble_system_prompt(
    identity: &str,
    project_instructions: Option<&str>,
    tools: &[Box<dyn Tool>],
) -> SystemPrompt {
    let tool_section = hephaestus_tools::prompt_section(tools);

    let mut layers: Vec<&str> = Vec::with_capacity(3);

    let identity = identity.trim();
    if !identity.is_empty() {
        layers.push(identity);
    }

    if let Some(instructions) = project_instructions.map(str::trim)
        && !instructions.is_empty()
    {
        layers.push(instructions);
    }

    let tool_section = tool_section.trim();
    if !tool_section.is_empty() {
        layers.push(tool_section);
    }

    SystemPrompt(layers.join("\n\n"))
}

/// The fixed summarization prompt (compaction.md §4.5): openclaw's schema — *Goal /
/// Constraints / Progress / Decisions / NextSteps / CriticalContext* — plus openclaw's
/// identifier-preservation instruction. Consumed by [`crate::compaction::summarize`] as the
/// summarization request's system prompt, replacing the session's own
/// (`events::project_for_summary`'s `prompt` argument, compaction-plan.md Task 7).
///
/// **The one model-facing string in this system that is not itself a logged event.** Every
/// other byte a request sends was appended to the log first — the session prompt via
/// `Preamble`, a user turn via `UserMessage`, a prior summary via `Shadow` — but this constant
/// lives only in source, never in the log. compaction.md §4.5 states this edge rather than
/// closing it: the summarizer's OUTPUT is logged verbatim as the `Shadow`'s replacement, so the
/// audit trail is complete in the log even though the instruction that produced it is not.
pub const SUMMARIZER_PROMPT: &str = "You are compacting an AI coding agent's conversation history to free up context space. Read the conversation below and produce a summary that preserves everything a continuing agent would need to keep working, using exactly these six sections, in this order, each as its own heading:\n\nGoal: what the user originally asked for.\nConstraints: rules, preferences, or limits the agent must keep respecting.\nProgress: what has been done so far, concretely.\nDecisions: choices made and why, so they are not silently re-litigated.\nNextSteps: what remains to be done.\nCriticalContext: anything else a continuation depends on — file paths, commands, error messages, open threads.\n\nReproduce identifiers verbatim: UUIDs, hashes, IP addresses, file paths, and similar tokens must be copied exactly as they appear in the conversation, never paraphrased or approximated. Do not invent information that is not in the conversation below. Do not call any tool.";

/// `AGENTS.md`, then `CLAUDE.md` as fallback, resolved against `cwd` (design.md 3.8). Reads
/// through the [`FsOperations`] seam, never `std::fs` directly.
///
/// **The first member of the shared seam** (skills.md §1.2, Ruling S2): implemented over
/// [`instructions::read_text`] rather than a private `fs.read_file` call, so skills' and
/// memory's readers answer "why isn't my file loading" the same way this one always has.
///
/// This function is just a read — it has no memory of having been called before. The "read
/// once, at session start" contract belongs to the caller: `core` spec §13 Q5 records the
/// deliberate choice not to re-inject project instructions when the file changes mid-session,
/// so nothing in this crate calls this function more than once per session.
///
/// A missing file, and any other read failure (permissions, a directory in the file's place,
/// non-UTF-8 content is lossily decoded rather than rejected), are all treated the same way:
/// fall through to the next candidate, or `None` if there isn't one. Project instructions are
/// advisory context, not a contract this function is positioned to enforce — so only
/// `ReadOutcome::Present` short-circuits; every other outcome (`Absent`, `TooLarge`,
/// `Unreadable`) falls through exactly as a plain read error always did. No behaviour changed:
/// the cap is `usize::MAX` because this call site never had one.
pub fn read_project_instructions(fs: &dyn FsOperations, cwd: &Path) -> Option<String> {
    for filename in ["AGENTS.md", "CLAUDE.md"] {
        if let ReadOutcome::Present(text) =
            instructions::read_text(fs, &cwd.join(filename), usize::MAX)
        {
            return Some(text);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_tools::catalog;

    // ---- a minimal FsOperations test double, local to this module ----
    //
    // `hephaestus_tools::testutil` exists but is `pub(crate)` to that crate — unreachable from
    // here. `LocalFsOperations` plus a real temp directory is the alternative that keeps the
    // function under test on the real seam rather than a hand-rolled fake of it.

    struct TempDir {
        path: std::path::PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("hephaestus-core-prompt-{label}-{pid}-{n}"));
            std::fs::create_dir_all(&path).expect("create TempDir");
            TempDir { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn write(&self, rel: &str, contents: &str) {
            std::fs::write(self.path.join(rel), contents).expect("write TempDir fixture");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    // ---- 1: prompt_layers_in_order ----

    #[test]
    fn prompt_layers_in_order() {
        let tools = catalog();
        let prompt = assemble_system_prompt(HARNESS_IDENTITY, Some("project rules"), &tools);
        let text = &prompt.0;

        let identity_at = text
            .find(HARNESS_IDENTITY)
            .expect("identity layer must appear verbatim");
        let instructions_at = text
            .find("project rules")
            .expect("project instructions layer must appear");
        let tools_at = text
            .find("# Tools")
            .expect("tool section heading must appear");

        assert!(
            identity_at < instructions_at,
            "identity ({identity_at}) must precede instructions ({instructions_at})"
        );
        assert!(
            instructions_at < tools_at,
            "instructions ({instructions_at}) must precede the tool section ({tools_at})"
        );
    }

    // ---- 2: no_project_instructions_omits_the_layer ----

    #[test]
    fn no_project_instructions_omits_the_layer() {
        let tools = catalog();
        let prompt = assemble_system_prompt(HARNESS_IDENTITY, None, &tools);

        assert!(
            !prompt.0.contains("\n\n\n"),
            "omitting project instructions must not leave a stray blank line: {:?}",
            prompt.0
        );

        // The identity layer must be followed directly by the tool section's own separator —
        // nothing else in between.
        let expected_boundary = format!("{}\n\n# Tools", HARNESS_IDENTITY.trim());
        assert!(
            prompt.0.starts_with(&expected_boundary),
            "expected identity to be followed immediately by the tool section, got {:?}",
            prompt.0
        );
    }

    // ---- 3: agents_md_wins_over_claude_md ----

    #[test]
    fn agents_md_wins_over_claude_md() {
        let fs = hephaestus_tools::LocalFsOperations;

        let both = TempDir::new("both");
        both.write("AGENTS.md", "agents content");
        both.write("CLAUDE.md", "claude content");
        assert_eq!(
            read_project_instructions(&fs, both.path()),
            Some("agents content".to_string())
        );

        let claude_only = TempDir::new("claude-only");
        claude_only.write("CLAUDE.md", "claude content");
        assert_eq!(
            read_project_instructions(&fs, claude_only.path()),
            Some("claude content".to_string())
        );

        let neither = TempDir::new("neither");
        assert_eq!(read_project_instructions(&fs, neither.path()), None);
    }

    // ---- 4: identity_carries_the_background_command_guidance ----

    #[test]
    fn identity_carries_the_background_command_guidance() {
        assert!(
            HARNESS_IDENTITY.contains('&'),
            "HARNESS_IDENTITY must mention the `cmd &` construct by name"
        );
        assert!(
            HARNESS_IDENTITY.to_ascii_lowercase().contains("timeout"),
            "HARNESS_IDENTITY must explain that backgrounding consumes the full timeout"
        );
        assert!(
            HARNESS_IDENTITY.to_ascii_lowercase().contains("background"),
            "HARNESS_IDENTITY must name backgrounding as the behavior to avoid"
        );
    }

    // ---- 5: summarizer_prompt_carries_the_fixed_schema ----

    #[test]
    fn summarizer_prompt_carries_the_fixed_schema() {
        for heading in [
            "Goal",
            "Constraints",
            "Progress",
            "Decisions",
            "NextSteps",
            "CriticalContext",
        ] {
            assert!(
                SUMMARIZER_PROMPT.contains(heading),
                "SUMMARIZER_PROMPT must name the {heading} section"
            );
        }
    }

    // ---- 6: summarizer_prompt_carries_identifier_preservation ----

    #[test]
    fn summarizer_prompt_carries_identifier_preservation() {
        let lower = SUMMARIZER_PROMPT.to_ascii_lowercase();
        for token in ["verbatim", "uuid", "hash", "ip", "path"] {
            assert!(
                lower.contains(token),
                "SUMMARIZER_PROMPT must instruct identifier preservation, missing {token:?}"
            );
        }
    }

    // ---- 7: prompt_is_byte_stable ----

    #[test]
    fn prompt_is_byte_stable() {
        let tools = catalog();
        let a = assemble_system_prompt(HARNESS_IDENTITY, Some("same input"), &tools);
        let b = assemble_system_prompt(HARNESS_IDENTITY, Some("same input"), &tools);
        assert_eq!(a, b, "identical inputs must assemble to identical bytes");

        let none_a = assemble_system_prompt(HARNESS_IDENTITY, None, &tools);
        let none_b = assemble_system_prompt(HARNESS_IDENTITY, None, &tools);
        assert_eq!(none_a, none_b);
    }
}
