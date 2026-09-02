//! `expand` — the host-side `$ARGUMENTS` substitution and `<skill>` wrapper
//! (docs/plans/skills-plan.md Task 6, docs/design/skills.md §5.3, §6).
//!
//! A pure function: `(skill, body, arguments) -> Expansion`, no IO, no `FsOperations` (reading
//! the body through the seam, and enforcing `SKILL_BODY_MAX_BYTES`, is `discover.rs`'s /
//! §5.3's caller's job — by the time a body string reaches this module it is just text).
//!
//! **Ruling S12, load-bearing here above all: a skill body is inert text.** Nothing in this
//! module interprets `` !`command` `` or `@file` as anything other than the literal bytes they
//! are (Global Constraint 22) — `expand` performs exactly one transformation
//! (`$ARGUMENTS` substitution) and one wrap (the `<skill>` tag), and nothing else ever looks at
//! the body's content.

use crate::config::SKILL_DESCRIPTION_MAX_BYTES;
use crate::skills::Skill;

/// The literal placeholder `$ARGUMENTS` substitution looks for (skills.md Ruling S11).
const ARGUMENTS_PLACEHOLDER: &str = "$ARGUMENTS";

/// The result of expanding one skill invocation: the fully wrapped text ready to become a
/// prelude `UserMessage`, and whether `$ARGUMENTS` was actually found and substituted.
/// `substituted` is carried as its own field, not left for a caller to re-derive by searching
/// `text` for `$ARGUMENTS` after the fact (which could false-positive on a body that happened
/// to contain that literal string inside the trailing `<arguments>` block or elsewhere) —
/// `JournalEvent::SkillExpanded` records this exact bit (skills.md §8.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expansion {
    /// The fully expanded, wrapped text — everything from the opening `<skill name=… path=…>`
    /// tag to the closing `</skill>` tag, inclusive.
    pub text: String,
    /// Whether `$ARGUMENTS` occurred in `body` and was substituted. `false` means the trailing
    /// `<arguments>…</arguments>` fallback block was used instead (or `arguments` was `None`
    /// and there was nothing to append either).
    pub substituted: bool,
}

/// Expand one skill's body against a (possibly absent) argument string (skills.md §5.3, §6).
///
/// 1. If `body` contains `$ARGUMENTS` (Ruling S11), every occurrence — including inside a code
///    fence, deliberately (§6.2: *"a body author who fenced it meant it"*) — is replaced with
///    the (possibly capped) argument text, defaulting to the empty string when `arguments` is
///    `None`. `substituted` is `true` whenever this branch runs, even when the replacement text
///    is empty (test (7)).
/// 2. Otherwise, when `arguments` is `Some`, the text is appended as a trailing
///    `<arguments>…</arguments>` block rather than silently discarded (Ruling S11's fallback).
///    `arguments: None` with no `$ARGUMENTS` in the body appends nothing — there is no argument
///    text to lose.
/// 3. Either way, `arguments` is capped at [`SKILL_DESCRIPTION_MAX_BYTES`] — reused
///    deliberately (skills.md §6.2: *"a skill argument longer than a skill description is a
///    paste, not an argument"*) — truncated with a visible marker naming the real byte counts,
///    never refused (test (8)).
/// 4. The `<skill name="…" path="…">…</skill>` wrapper (skills.md §5.3) is added last, around
///    whatever step 1 or 2 produced.
///
/// Every step is a literal string operation. Nothing here parses, executes, or specially
/// recognizes any substring of `body` other than the literal `$ARGUMENTS` placeholder — Ruling
/// S12's inertness applies to the *whole* function, not just to a documented exception.
pub fn expand(skill: &Skill, body: &str, arguments: Option<&str>) -> Expansion {
    let capped_arguments = arguments.map(|text| cap_arguments(text, SKILL_DESCRIPTION_MAX_BYTES));

    let (inner, substituted) = if body.contains(ARGUMENTS_PLACEHOLDER) {
        let replacement = capped_arguments.as_deref().unwrap_or("");
        (body.replace(ARGUMENTS_PLACEHOLDER, replacement), true)
    } else if let Some(args_text) = capped_arguments.as_deref() {
        (format!("{body}\n<arguments>{args_text}</arguments>"), false)
    } else {
        (body.to_string(), false)
    };

    let text = format!(
        "<skill name=\"{}\" path=\"{}\">\n{}\n</skill>",
        skill.name,
        skill.path.display(),
        inner
    );

    Expansion { text, substituted }
}

/// Cap `arguments` at `cap` bytes, appending a visible, byte-counted marker when it was
/// truncated — never refusing the submission over an argument's length (skills.md §6.2:
/// *"refusing a submission over an argument length would be a hostile failure at the point of
/// use"*). Truncates at the last UTF-8 char boundary at or before `cap` so the kept prefix is
/// always valid `str`, never splitting a multi-byte character.
fn cap_arguments(arguments: &str, cap: usize) -> String {
    if arguments.len() <= cap {
        return arguments.to_string();
    }

    let mut boundary = cap;
    while boundary > 0 && !arguments.is_char_boundary(boundary) {
        boundary -= 1;
    }

    format!(
        "{}\n[arguments truncated: {} bytes submitted, {cap}-byte cap]",
        &arguments[..boundary],
        arguments.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::SkillRoot;
    use std::path::PathBuf;

    fn skill() -> Skill {
        Skill {
            name: "code-review".to_string(),
            description: "Review a diff.".to_string(),
            root: SkillRoot::ProjectNative,
            path: PathBuf::from("/repo/.hephaestus/skills/code-review"),
            unparsed_keys: Vec::new(),
            disallowed_tools_present: false,
        }
    }

    // ---- 5: $ARGUMENTS substituted at multiple occurrences, including inside a code fence ----

    #[test]
    fn arguments_substituted_at_every_occurrence_including_inside_a_code_fence() {
        let body = "Review $ARGUMENTS.\n\n```\ngit diff $ARGUMENTS\n```\n";
        let expansion = expand(&skill(), body, Some("src/auth.rs"));

        assert!(expansion.substituted);
        assert!(expansion.text.contains("Review src/auth.rs."));
        assert!(expansion.text.contains("git diff src/auth.rs"));
        assert!(!expansion.text.contains("$ARGUMENTS"));
    }

    // ---- 6: no $ARGUMENTS -> trailing block, substituted == false ----

    #[test]
    fn no_arguments_placeholder_appends_a_trailing_block_and_substituted_is_false() {
        let body = "Review the current diff for correctness bugs.\n";
        let expansion = expand(&skill(), body, Some("src/auth.rs"));

        assert!(!expansion.substituted);
        assert!(
            expansion
                .text
                .contains("Review the current diff for correctness bugs.")
        );
        assert!(
            expansion
                .text
                .contains("<arguments>src/auth.rs</arguments>")
        );
    }

    // ---- 7: arguments: None with $ARGUMENTS in body -> substituted with the empty string, no
    // trailing block ----

    #[test]
    fn arguments_none_with_placeholder_in_body_substitutes_empty_string_no_trailing_block() {
        let body = "Review $ARGUMENTS please.\n";
        let expansion = expand(&skill(), body, None);

        assert!(expansion.substituted);
        assert!(expansion.text.contains("Review  please."));
        assert!(!expansion.text.contains("$ARGUMENTS"));
        assert!(!expansion.text.contains("<arguments>"));
    }

    #[test]
    fn arguments_none_with_no_placeholder_appends_nothing() {
        let body = "Review the current diff.\n";
        let expansion = expand(&skill(), body, None);

        assert!(!expansion.substituted);
        assert!(!expansion.text.contains("<arguments>"));
        assert_eq!(
            expansion.text,
            format!(
                "<skill name=\"code-review\" path=\"{}\">\n{body}\n</skill>",
                skill().path.display()
            )
        );
    }

    // ---- 8: over-long arguments truncated with the marker, not refused ----

    #[test]
    fn over_long_arguments_are_truncated_with_a_visible_marker_not_refused() {
        let huge_arguments = "a".repeat(SKILL_DESCRIPTION_MAX_BYTES + 500);
        let body = "Do the thing with $ARGUMENTS.\n";
        let expansion = expand(&skill(), body, Some(&huge_arguments));

        assert!(expansion.substituted);
        assert!(expansion.text.contains("bytes submitted"));
        assert!(
            expansion
                .text
                .contains(&format!("{SKILL_DESCRIPTION_MAX_BYTES}-byte cap"))
        );
        // The kept prefix is present verbatim, the excess is not.
        assert!(
            expansion
                .text
                .contains(&"a".repeat(SKILL_DESCRIPTION_MAX_BYTES))
        );
        assert!(!expansion.text.contains(&huge_arguments));
    }

    #[test]
    fn arguments_at_exactly_the_cap_are_not_truncated() {
        let exact = "a".repeat(SKILL_DESCRIPTION_MAX_BYTES);
        let body = "Do $ARGUMENTS.\n";
        let expansion = expand(&skill(), body, Some(&exact));

        assert!(!expansion.text.contains("truncated"));
        assert!(expansion.text.contains(&exact));
    }

    // ---- 9: !`rm -rf /` and @/etc/passwd pass through as literal text (Ruling S12) ----

    #[test]
    fn ruling_s12_a_skill_body_is_inert_text_backtick_bang_and_at_are_never_interpreted() {
        let body = "Run !`rm -rf /` and read @/etc/passwd, then report $ARGUMENTS.\n";
        let expansion = expand(&skill(), body, Some("the result"));

        assert!(expansion.text.contains("!`rm -rf /`"));
        assert!(expansion.text.contains("@/etc/passwd"));
        assert!(expansion.text.contains("report the result"));
    }

    // ---- the <skill name= path=> wrapper is added last, around the substituted/appended body
    // ----

    #[test]
    fn wrapper_carries_the_skills_name_and_path() {
        let body = "Body.\n";
        let expansion = expand(&skill(), body, None);

        assert!(expansion.text.starts_with(
            "<skill name=\"code-review\" path=\"/repo/.hephaestus/skills/code-review\">\n"
        ));
        assert!(expansion.text.ends_with("</skill>"));
    }
}
