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

use crate::instructions;

/// The minimal identity layer every session's prompt opens with.
///
/// Carries the one line the tools lane asked for (core spec §10, tools-crate.md carry-forward
/// 9): backgrounding a command with `cmd &` does not make it return early. Without process
/// groups, the harness has no way to observe the child's own exit until the whole
/// `EXEC_TIMEOUT` has elapsed, so a backgrounded command looks hung rather than successful.
/// Prompt guidance is the cheap mitigation; process groups are the expensive one the tools
/// lane measured as out of reach (core spec §13 Q3).
pub const HARNESS_IDENTITY: &str = "You are Hephaestus, an autonomous coding agent working directly in a user's project. You read, write, and run code through the tools you are given, and you report back plainly on what you did and why.\n\nDo not background a command with `cmd &`. The harness has no process groups, so a backgrounded command consumes the entire execution timeout before the harness can confirm whether it succeeded — it will look hung, not fast. Run commands in the foreground and let them finish.";

/// The two dynamic layers that sit between harness identity and the tool section (memory.md
/// §5.2): project instructions and memory. A small struct rather than two adjacent
/// `Option<&str>` parameters, because two adjacent `Option<&str>`s of the same type are an
/// argument-transposition bug waiting to happen at a call site nobody re-reads — swapping the
/// two fields named here is a compile error at every construction site; swapping two positional
/// arguments of the same type is not (memory.md §5.2's own words for why this struct exists).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptLayers {
    /// The merged project-instruction layer — [`instructions::load_instructions`]'s `text`,
    /// verbatim. `None` when no instruction file was found anywhere in the chain.
    pub instructions: Option<String>,
    /// The rendered memory layer — [`instructions::read_memory`]'s return value, verbatim. It
    /// already carries the harness's introduction sentence and the `--- memory: <path> ---`
    /// header (memory.md §10), so this field is dropped straight into the joined prompt with no
    /// further formatting here. `None` when the file is absent, unreadable, or empty.
    pub memory: Option<String>,
}

/// Layers, in order: harness identity, project instructions, memory, then
/// `tools::prompt_section(tools)` (memory.md §5.2's ruling — memory sits after instructions and
/// before the tool section: instructions are the human's contract with the agent, memory is the
/// agent's own notes, and the tool section stays last because it is the mechanical reference).
/// Assembled once, at session start (design.md 2.7). There is deliberately no way to rebuild
/// this mid-session: that is what "frozen" means, and [`crate::session::author_preamble`]'s
/// append check enforces it (one `Preamble` per log; Global Constraint 1).
///
/// A `None` field in `layers` omits that layer entirely rather than leaving an empty section —
/// the assembled prompt has no stray blank lines to account for it, in every one of the four
/// combinations of the two `Option`s. Every layer is trimmed of leading/trailing whitespace
/// before joining, so a file read with a trailing newline (as most are) never introduces an
/// extra blank line at a boundary. Pure: the same inputs always produce the same bytes
/// (Global Constraint 7; `prompt_is_byte_stable` below pins it).
///
/// **This is the layered replacement for [`assemble_system_prompt`]**, added alongside it
/// rather than in its place (memory-plan Task 5's coordinator decoupling from `server`'s Task
/// 4/8, which still has the one call site this crate cannot change out from under):
/// `assemble_system_prompt` is now a thin wrapper over this function with `memory: None`, kept
/// only until that server-side task switches its call site to build a `PromptLayers` directly
/// and deletes the wrapper.
pub fn assemble_system_prompt_layered(
    identity: &str,
    layers: &PromptLayers,
    tools: &[Box<dyn Tool>],
) -> SystemPrompt {
    let tool_section = hephaestus_tools::prompt_section(tools);

    let mut parts: Vec<&str> = Vec::with_capacity(4);

    let identity = identity.trim();
    if !identity.is_empty() {
        parts.push(identity);
    }

    if let Some(instructions) = layers.instructions.as_deref().map(str::trim)
        && !instructions.is_empty()
    {
        parts.push(instructions);
    }

    if let Some(memory) = layers.memory.as_deref().map(str::trim)
        && !memory.is_empty()
    {
        parts.push(memory);
    }

    let tool_section = tool_section.trim();
    if !tool_section.is_empty() {
        parts.push(tool_section);
    }

    SystemPrompt(parts.join("\n\n"))
}

/// **Superseded by [`assemble_system_prompt_layered`]** (memory-plan Task 5's coordinator
/// decoupling: the plan lands this signature change and `server`'s new call site together, but
/// a sibling task owns `crates/server/src/dispatch.rs` at the same time this one runs, so this
/// function's *signature* stays exactly as it was rather than gaining a fourth, memory,
/// parameter). Kept as a thin wrapper rather than removed, so this crate's tree — and `server`'s
/// one existing call site, `finish_create_session` in `crates/server/src/dispatch.rs` — stay
/// green without a two-task, one-commit landing.
///
/// **Behaviour is unchanged for that one caller.** `project_instructions: None` here becomes
/// `PromptLayers { instructions: None, memory: None }`, which [`assemble_system_prompt_layered`]
/// renders identically to how this function always rendered a `None` `project_instructions`
/// (both dynamic layers omitted, no stray blank line) — `wrapper_is_byte_identical_to_the_old_`
/// `direct_implementation_for_the_instructions_only_case` below is the byte-for-byte proof.
///
/// **A later closeout deletes this wrapper**, switching `finish_create_session` to call
/// [`assemble_system_prompt_layered`] directly with a `PromptLayers` built from
/// [`instructions::load_instructions`] and [`instructions::read_memory`].
pub fn assemble_system_prompt(
    identity: &str,
    project_instructions: Option<&str>,
    tools: &[Box<dyn Tool>],
) -> SystemPrompt {
    let layers = PromptLayers {
        instructions: project_instructions.map(str::to_string),
        memory: None,
    };
    assemble_system_prompt_layered(identity, &layers, tools)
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

/// **Superseded by [`instructions::load_instructions`]** (memory-plan Task 2's coordinator
/// decoupling from Task 4, which landed the injected-home call site in `server`) but
/// **deliberately kept, not deleted** — memory-plan Task 4 was pre-registered to remove this
/// wrapper once `finish_create_session` switched to calling [`instructions::load_instructions`]
/// directly, and that switch happened, but the removal did not: `crates/server/tests/
/// memory_e2e.rs` uses this function as the byte-identity ORACLE for its no-home regression
/// test — asserting that a session with no injected home directory reads project instructions
/// exactly as this narrower, older function always did. Deleting the wrapper would have meant
/// re-deriving that oracle from `load_instructions` itself, which is the thing under test and so
/// cannot also be its own reference implementation. CLAUDE.md's memory block records this as one
/// of memory-plan's two sub-predictions that came out wrong (2026-09-03): "removed" was the
/// prediction, "kept as a thin wrapper, repurposed as a test oracle" is the result.
///
/// **Behaviour is unchanged for `server`'s one production caller.** `server` calls this with a
/// single-directory `cwd` and no home directory, which is exactly the shape
/// [`instructions::load_instructions`] treats as its "exactly one file found" shortcut (or "no
/// file found" — `None`): raw, untrimmed, uncapped content, identical to what this function
/// always read directly. The tests below (`agents_md_wins_over_claude_md` and friends) are the
/// proof; they are unchanged from before this function became a wrapper.
pub fn read_project_instructions(fs: &dyn FsOperations, cwd: &Path) -> Option<String> {
    instructions::load_instructions(fs, None, cwd).text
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

    // ---- 8: assemble_system_prompt_layered (memory.md §5.2) ----

    /// `prompt_layers_in_order`, extended from three layers to four: identity → instructions →
    /// memory → tools, all present at once.
    #[test]
    fn layered_prompt_orders_identity_instructions_memory_tools() {
        let tools = catalog();
        let layers = PromptLayers {
            instructions: Some("project rules".to_string()),
            memory: Some(
                "--- memory: /repo/.hephaestus/MEMORY.md ---\nremembered note".to_string(),
            ),
        };
        let prompt = assemble_system_prompt_layered(HARNESS_IDENTITY, &layers, &tools);
        let text = &prompt.0;

        let identity_at = text
            .find(HARNESS_IDENTITY)
            .expect("identity layer must appear verbatim");
        let instructions_at = text
            .find("project rules")
            .expect("project instructions layer must appear");
        let memory_at = text
            .find("remembered note")
            .expect("memory layer must appear");
        let tools_at = text
            .find("# Tools")
            .expect("tool section heading must appear");

        assert!(
            identity_at < instructions_at && instructions_at < memory_at && memory_at < tools_at,
            "expected identity < instructions < memory < tools, got offsets \
             {identity_at}/{instructions_at}/{memory_at}/{tools_at} in {text:?}"
        );
    }

    /// `no_project_instructions_omits_the_layer`, extended to every combination of the two
    /// `Option`s on [`PromptLayers`]: a `None` field leaves no stray blank line, whichever field
    /// (or both, or neither) is absent.
    #[test]
    fn layered_prompt_omits_each_combination_of_optional_layers() {
        let tools = catalog();

        let cases: [(Option<&str>, Option<&str>); 4] = [
            (None, None),
            (Some("project rules"), None),
            (
                None,
                Some("--- memory: /repo/.hephaestus/MEMORY.md ---\nremembered note"),
            ),
            (
                Some("project rules"),
                Some("--- memory: /repo/.hephaestus/MEMORY.md ---\nremembered note"),
            ),
        ];

        for (instructions, memory) in cases {
            let layers = PromptLayers {
                instructions: instructions.map(str::to_string),
                memory: memory.map(str::to_string),
            };
            let prompt = assemble_system_prompt_layered(HARNESS_IDENTITY, &layers, &tools);

            assert!(
                !prompt.0.contains("\n\n\n"),
                "case instructions={instructions:?} memory={memory:?} must not leave a stray \
                 blank line: {:?}",
                prompt.0
            );

            if instructions.is_none() {
                assert!(
                    !prompt.0.contains("project rules"),
                    "instructions: None must omit the instructions layer entirely"
                );
            }
            if memory.is_none() {
                assert!(
                    !prompt.0.contains("remembered note"),
                    "memory: None must omit the memory layer entirely"
                );
            }
        }

        // The all-`None` case collapses to identity directly followed by the tool section's own
        // separator, exactly as `no_project_instructions_omits_the_layer` pins for the old
        // three-layer function.
        let empty =
            assemble_system_prompt_layered(HARNESS_IDENTITY, &PromptLayers::default(), &tools);
        let expected_boundary = format!("{}\n\n# Tools", HARNESS_IDENTITY.trim());
        assert!(
            empty.0.starts_with(&expected_boundary),
            "expected identity to be followed immediately by the tool section, got {:?}",
            empty.0
        );
    }

    #[test]
    fn layered_prompt_is_byte_stable() {
        let tools = catalog();
        let layers = PromptLayers {
            instructions: Some("same input".to_string()),
            memory: Some("same memory".to_string()),
        };
        let a = assemble_system_prompt_layered(HARNESS_IDENTITY, &layers, &tools);
        let b = assemble_system_prompt_layered(HARNESS_IDENTITY, &layers, &tools);
        assert_eq!(a, b, "identical inputs must assemble to identical bytes");
    }

    /// The wrapper (`assemble_system_prompt`) must produce byte-identical output to a direct
    /// `assemble_system_prompt_layered` call built with `memory: None`, for the instructions-only
    /// case — the shape `server`'s one existing call site uses today.
    #[test]
    fn wrapper_is_byte_identical_to_the_layered_call_for_the_instructions_only_case() {
        let tools = catalog();

        let via_wrapper = assemble_system_prompt(HARNESS_IDENTITY, Some("project rules"), &tools);
        let via_layered = assemble_system_prompt_layered(
            HARNESS_IDENTITY,
            &PromptLayers {
                instructions: Some("project rules".to_string()),
                memory: None,
            },
            &tools,
        );
        assert_eq!(via_wrapper, via_layered);

        let via_wrapper_none = assemble_system_prompt(HARNESS_IDENTITY, None, &tools);
        let via_layered_none =
            assemble_system_prompt_layered(HARNESS_IDENTITY, &PromptLayers::default(), &tools);
        assert_eq!(via_wrapper_none, via_layered_none);
    }
}
