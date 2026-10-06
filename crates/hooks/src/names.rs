//! The tool-name table — hooks.md §5.4's `tool_name` translation, and the whole reason the
//! interop measurement (§0.1's measurement 2) means anything (hooks-plan.md Task 3).
//!
//! `claude-code/examples/hooks/bash_command_validator_example.py:64-66` reads `tool_name` and
//! compares it to the literal string `"Bash"`. Hephaestus's own tool is named `bash`. Sent
//! verbatim, that script silently exits 0 without reading the command — the interop measurement
//! would then be testing a capitalization mismatch, not the contract. So `tool_name` on the
//! wire carries claude-code's spelling for every built-in that has a claude-code counterpart,
//! and every other tool passes through under its own name (hooks.md §5.4).
//!
//! **`MAPPED` and `PASS_THROUGH` are two lists, not one map with a default** — deliberately, so
//! `crates/server`'s own partition test (hooks-plan.md Task 10: every entry of
//! `catalog_with(all features)` plus `task` is in exactly one of the two) has something to
//! partition *against*. mcp.md:1123-1128 named this move first, for MCP's own third vocabulary;
//! this is the fourth, translated at this crate's boundary rather than `crates/mcp`'s. The model
//! never sees a translated name — `crates/tools` is untouched by this table, and
//! `AGENTS.md`'s "no model-facing string in `tools` is a runtime value" rule is not approached.
//!
//! No non-deterministic hash-keyed map (CLAUDE.md, Determinism; hooks-plan.md Global
//! Constraint 2): both lists are
//! `&'static [...]` slices, walked linearly. Eight and six entries respectively — a linear scan
//! over either is not a hot path worth a map for.

/// Hephaestus's own tool name, and the claude-code spelling it wears on the wire, for every
/// built-in with a claude-code counterpart (hooks.md §5.4's table). Declaration order is
/// `crates/tools::catalog()`'s own order (`read`, `write`, `edit`, `bash`, `grep`, `glob`, then
/// `webfetch`, which landed last) followed by the config-gated `websearch`, which only
/// `catalog_with` advertises — not load-bearing (this list is searched, not iterated for
/// output), but kept for a reader comparing the two side by side.
///
/// `webfetch` wears claude-code's `WebFetch` (webfetch.md §9.1, webfetch-plan.md Task 13):
/// claude-code has a real counterpart, so its spelling is the honest one. The arguments travel
/// verbatim, so a claude-code hook that reads `tool_input.url` works unchanged. This entry and
/// the tool's place in `catalog()` land in one commit, because `crates/server`'s partition test
/// fails if either lands without the other.
///
/// `websearch` wears claude-code's `WebSearch` (docs/design/websearch.md, user rulings 2026-10-03),
/// for the same reason: claude-code has a real counterpart, so its spelling is the honest one, and
/// the arguments travel verbatim (`tool_input.query` is claude-code's own field name). Its place in
/// `catalog_with` and this entry land together under the same partition test, which covers
/// `catalog_with` with every feature on.
pub const MAPPED: &[(&str, &str)] = &[
    ("read", "Read"),
    ("write", "Write"),
    ("edit", "Edit"),
    ("bash", "Bash"),
    ("grep", "Grep"),
    ("glob", "Glob"),
    ("webfetch", "WebFetch"),
    ("websearch", "WebSearch"),
];

/// Every tool with **no** claude-code counterpart — passed through under its own name, verbatim,
/// because inventing a claude-code-shaped name for a tool claude-code does not have would be a
/// lie about compatibility (hooks.md §5.4). `ask_user` is here too: claude-code's
/// `AskUserQuestion` is a namesake, not a counterpart — its arguments differ (ours has
/// `multiple`, theirs `multiSelect`), so a hook written for that tool must not match it by name.
/// `crates/server`'s partition test (Task 10) is what proves this list plus [`MAPPED`] covers
/// every tool the real catalog can advertise, including `task` (`core`-owned, never in
/// `crates/tools::catalog()` — mcp.md/subagents.md's own accounting).
pub const PASS_THROUGH: &[&str] = &[
    "todo",
    "memory",
    "ask_user",
    "task",
    "mcp_search",
    "mcp_call",
];

/// Translates `hephaestus_tool_name` to its wire spelling: the matching [`MAPPED`] entry's
/// right-hand side, or `hephaestus_tool_name` itself unchanged when no entry matches — which is
/// exactly right for every [`PASS_THROUGH`] entry, and is also the safe fallback for a tool this
/// table has not yet buckets (`crates/server`'s partition test is what stops that from
/// happening silently, hooks-plan.md Task 10).
#[must_use]
pub fn wire_tool_name(hephaestus_tool_name: &str) -> &str {
    for (heph, wire) in MAPPED {
        if *heph == hephaestus_tool_name {
            return wire;
        }
    }
    hephaestus_tool_name
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- bash translates to Bash; mcp_call passes through ----

    #[test]
    fn bash_translates_to_bash_capitalized() {
        assert_eq!(wire_tool_name("bash"), "Bash");
    }

    #[test]
    fn mcp_call_passes_through_unchanged() {
        assert_eq!(wire_tool_name("mcp_call"), "mcp_call");
    }

    // ---- webfetch translates to WebFetch (webfetch.md §9.1, webfetch-plan.md Task 13) ----

    #[test]
    fn webfetch_translates_to_claude_codes_webfetch() {
        assert_eq!(wire_tool_name("webfetch"), "WebFetch");
    }

    // ---- websearch translates to WebSearch (docs/design/websearch.md, user rulings 2026-10-03)

    #[test]
    fn websearch_translates_to_claude_codes_websearch() {
        assert_eq!(wire_tool_name("websearch"), "WebSearch");
        // The matcher a claude-code hook writes for its own tool matches; the Hephaestus
        // spelling does not.
        assert_ne!(wire_tool_name("websearch"), "websearch");
    }

    #[test]
    fn websearch_is_mapped_and_not_passed_through() {
        assert!(MAPPED.contains(&("websearch", "WebSearch")));
        assert!(!PASS_THROUGH.contains(&"websearch"));
    }

    #[test]
    fn every_mapped_entry_translates_to_its_right_hand_side() {
        for &(heph, wire) in MAPPED {
            assert_eq!(wire_tool_name(heph), wire);
        }
    }

    #[test]
    fn every_pass_through_entry_is_unchanged() {
        for &name in PASS_THROUGH {
            assert_eq!(wire_tool_name(name), name);
        }
    }

    // ---- the matcher "Bash" matches the translated name; "bash" does not (the direction that
    // makes the interop measurement meaningful) ----

    #[test]
    fn translated_name_matches_the_claude_code_spelling_not_the_hephaestus_one() {
        let translated = wire_tool_name("bash");
        assert_eq!(translated, "Bash");
        assert_ne!(
            translated, "bash",
            "a matcher written as \"bash\" (Hephaestus's own name) must NOT match — only \
             \"Bash\" (the translated wire name) may, or claude-code's own shipped hooks.json \
             files would silently stop matching"
        );
    }

    // ---- MAPPED and PASS_THROUGH are disjoint ----

    #[test]
    fn mapped_and_pass_through_are_disjoint() {
        for &(heph, _wire) in MAPPED {
            assert!(
                !PASS_THROUGH.contains(&heph),
                "{heph} appears in both MAPPED and PASS_THROUGH"
            );
        }
    }

    // ---- an unrecognized name still passes through rather than panicking ----

    #[test]
    fn an_unrecognized_name_passes_through() {
        assert_eq!(wire_tool_name("some_future_tool"), "some_future_tool");
    }
}
