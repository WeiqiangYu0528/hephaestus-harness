//! `render_catalog` — the `<available_skills>` block (docs/plans/skills-plan.md Task 6,
//! docs/design/skills.md §4.3). A pure function of a [`crate::skills::SkillIndex`]: no IO, no
//! `FsOperations`, byte-identical output for byte-identical input, which is what makes the
//! rendered block usable as a cache-stable prompt fragment and its digest meaningful
//! (skills.md §4.5, §8.2).

use crate::config::SKILL_CATALOG_MAX_BYTES;
use crate::skills::SkillIndex;

/// The fixed opening tag and framing paragraph, verbatim from skills.md §4.3. The second
/// sentence is the M2 "the model can ask" mechanism, stated plainly rather than left for the
/// model to discover by failing (§4.3's own words).
const HEADER: &str = "<available_skills>\nSkills are prewritten instruction files the user can invoke. You cannot load one\nyourself in this version. If a skill below would help, say so by name and the user\nwill invoke it.\n\n";

/// The fixed closing tag.
const FOOTER_TAG: &str = "</available_skills>";

/// Render the `<available_skills>` catalog block for `index`, or `None` when `index.listed` is
/// empty (skills.md §4.3: *"no catalog message is appended at all — not an empty block"* — an
/// empty index costs zero tokens and zero events, which is what this `None`, not
/// `Some(String::new())` or `Some("<available_skills>\n</available_skills>")`, makes true).
///
/// Entries are rendered in `index.listed`'s own order — `discover` (Task 5) already leaves that
/// sorted by name (skills.md §3.2), and this function trusts that rather than re-sorting, unlike
/// [`crate::skills::SkillIndex::listed_sorted`], which exists precisely because *that* accessor
/// makes no such assumption. Byte-identical for byte-identical input (no wall-clock, no
/// randomness, no iteration over any `Hash` collection), which is test (2)'s claim.
///
/// When the rendered block would exceed [`SKILL_CATALOG_MAX_BYTES`], entries are dropped from
/// the end of `index.listed`'s order (the alphabetically-last names, since that order is
/// name-sorted) until what remains — header, kept entries, one footer line, closing tag — fits,
/// and a final `- (N more skills omitted: the catalog budget is <bytes> bytes)` line names
/// exactly how many were dropped (`reports/codex.md`'s footer convention, adopted per §4.3).
/// This search always terminates at zero kept entries in the worst case (a single skill whose
/// own entry line alone busts the budget, test (4)): the header, a footer line, and the closing
/// tag together are a few hundred bytes at most, far under `SKILL_CATALOG_MAX_BYTES` (8192), so
/// the degenerate "keep nothing, just say so" block always fits — no panic, no half-line.
pub fn render_catalog(index: &SkillIndex) -> Option<String> {
    if index.listed.is_empty() {
        return None;
    }

    let entry_lines: Vec<String> = index
        .listed
        .iter()
        .map(|skill| format!("- {}: {}\n", skill.name, skill.description))
        .collect();

    let total_len =
        HEADER.len() + entry_lines.iter().map(String::len).sum::<usize>() + FOOTER_TAG.len();
    if total_len <= SKILL_CATALOG_MAX_BYTES {
        let mut block = String::with_capacity(total_len);
        block.push_str(HEADER);
        for line in &entry_lines {
            block.push_str(line);
        }
        block.push_str(FOOTER_TAG);
        return Some(block);
    }

    // Over budget: find the largest number of entries, kept from the front (i.e. dropping from
    // the end), for which header + kept entries + the omission footer line + the closing tag
    // together fit. `n_kept` walks from "all of them" down to zero; zero always succeeds (see
    // this function's own doc).
    for n_kept in (0..entry_lines.len()).rev() {
        let omitted = entry_lines.len() - n_kept;
        let footer_line = omission_footer_line(omitted);
        let kept_len: usize = entry_lines[..n_kept].iter().map(String::len).sum();
        let candidate_len = HEADER.len() + kept_len + footer_line.len() + FOOTER_TAG.len();
        if candidate_len <= SKILL_CATALOG_MAX_BYTES {
            let mut block = String::with_capacity(candidate_len);
            block.push_str(HEADER);
            for line in &entry_lines[..n_kept] {
                block.push_str(line);
            }
            block.push_str(&footer_line);
            block.push_str(FOOTER_TAG);
            return Some(block);
        }
    }

    // n_kept == 0 always fits (documented above); this is unreachable but kept as an honest,
    // panic-free fallback rather than an `unreachable!()` that would turn a documentation error
    // into a production panic.
    let footer_line = omission_footer_line(entry_lines.len());
    Some(format!("{HEADER}{footer_line}{FOOTER_TAG}"))
}

/// The `- (N more skills omitted: …)` line, `reports/codex.md`'s footer convention (skills.md
/// §4.3).
fn omission_footer_line(omitted: usize) -> String {
    format!(
        "- ({omitted} more skills omitted: the catalog budget is {SKILL_CATALOG_MAX_BYTES} bytes)\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::{SkillRoot, SkillSkipped, SkipReason};
    use std::path::PathBuf;

    fn skill(name: &str, description: &str) -> crate::skills::Skill {
        crate::skills::Skill {
            name: name.to_string(),
            description: description.to_string(),
            root: SkillRoot::ProjectNative,
            path: PathBuf::from(format!("/repo/.hephaestus/skills/{name}")),
            unparsed_keys: Vec::new(),
            disallowed_tools_present: false,
        }
    }

    fn index_of(skills: Vec<crate::skills::Skill>) -> SkillIndex {
        SkillIndex {
            listed: skills,
            skipped: Vec::new(),
            roots_scanned: Vec::new(),
        }
    }

    // ---- 1: an empty index renders None ----

    #[test]
    fn empty_index_renders_none() {
        assert_eq!(render_catalog(&SkillIndex::default()), None);
    }

    #[test]
    fn an_index_with_only_skips_and_no_listed_skills_also_renders_none() {
        let index = SkillIndex {
            listed: Vec::new(),
            skipped: vec![SkillSkipped {
                name: "broken".to_string(),
                root: SkillRoot::ProjectNative,
                path: PathBuf::from("/repo/.hephaestus/skills/broken"),
                reason: SkipReason::MissingDescription,
            }],
            roots_scanned: Vec::new(),
        };
        assert_eq!(render_catalog(&index), None);
    }

    // ---- 2: byte-identical for the same index across runs ----

    #[test]
    fn rendering_is_byte_identical_across_runs() {
        let index = index_of(vec![
            skill("code-review", "Review a diff for correctness bugs."),
            skill("release-notes", "Draft release notes from commits."),
        ]);

        let first = render_catalog(&index);
        let second = render_catalog(&index);
        assert_eq!(first, second);
        assert!(first.is_some());
    }

    #[test]
    fn rendering_matches_skills_md_4_3s_worked_example_shape() {
        let index = index_of(vec![
            skill(
                "code-review",
                "Review a diff for correctness bugs and reuse cleanups.",
            ),
            skill(
                "release-notes",
                "Draft release notes from the commits since the last tag.",
            ),
        ]);

        let block = render_catalog(&index).unwrap();
        assert!(block.starts_with("<available_skills>\n"));
        assert!(block.ends_with("</available_skills>"));
        assert!(
            block.contains(
                "- code-review: Review a diff for correctness bugs and reuse cleanups.\n"
            )
        );
        assert!(block.contains(
            "- release-notes: Draft release notes from the commits since the last tag.\n"
        ));
        // code-review's entry must precede release-notes's — listed order.
        let cr = block.find("- code-review:").unwrap();
        let rn = block.find("- release-notes:").unwrap();
        assert!(cr < rn);
    }

    // ---- 3: the budget fires, drops from the end, footer names the right N ----

    #[test]
    fn over_budget_drops_entries_from_the_end_and_names_the_right_count() {
        // Each entry is long enough that a handful of them exceeds SKILL_CATALOG_MAX_BYTES.
        let long_description = "d".repeat(2_000);
        let skills: Vec<crate::skills::Skill> = (0..10)
            .map(|i| skill(&format!("skill-{i}"), &long_description))
            .collect();
        let index = index_of(skills);

        let block = render_catalog(&index).unwrap();
        assert!(block.len() <= SKILL_CATALOG_MAX_BYTES);
        assert!(block.contains("more skills omitted"));
        assert!(block.ends_with("</available_skills>"));

        // Some prefix of skill-0.. is kept; skill-9 (the last, alphabetically-latest given
        // single-digit-free formatting is not guaranteed — assert on the actual kept count
        // instead of a specific name) is dropped.
        let kept = (0..10)
            .filter(|i| block.contains(&format!("- skill-{i}:")))
            .count();
        assert!(kept < 10, "at least one entry must have been dropped");

        let omitted = 10 - kept;
        assert!(block.contains(&format!("({omitted} more skills omitted")));

        // Dropped entries are exactly the ones missing, and they are a *suffix* of listed
        // order (index.listed is name-sorted, i.e. skill-0..skill-9 lexicographically —
        // "skill-9" sorts before "skill-2" as strings, so compare against the actual sorted
        // listed order rather than assuming numeric order).
        let mut sorted_names: Vec<String> = (0..10).map(|i| format!("skill-{i}")).collect();
        sorted_names.sort();
        let kept_names = &sorted_names[..kept];
        let dropped_names = &sorted_names[kept..];
        for name in kept_names {
            assert!(
                block.contains(&format!("- {name}:")),
                "{name} should be kept"
            );
        }
        for name in dropped_names {
            assert!(
                !block.contains(&format!("- {name}:")),
                "{name} should be dropped"
            );
        }
    }

    // ---- 4: a single skill whose description alone exceeds the budget still produces a valid
    // block with a footer — no panic, no half-line ----

    #[test]
    fn a_single_oversized_skill_still_produces_a_valid_block() {
        let huge_description = "d".repeat(SKILL_CATALOG_MAX_BYTES * 2);
        let index = index_of(vec![skill("only-skill", &huge_description)]);

        let block = render_catalog(&index).unwrap();
        assert!(block.len() <= SKILL_CATALOG_MAX_BYTES);
        assert!(block.starts_with("<available_skills>\n"));
        assert!(block.ends_with("</available_skills>"));
        assert!(block.contains("1 more skills omitted"));
        assert!(
            !block.contains("only-skill"),
            "the oversized entry must be dropped, not truncated mid-line"
        );
    }
}
