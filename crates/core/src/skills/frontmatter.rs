//! A hand-rolled `SKILL.md` frontmatter parser (skills.md §2.2, Ruling S4).
//!
//! **This is not a YAML parser, and it never will be** — `EXTERNAL["core"]` gains no YAML crate
//! for it (Global Constraint 5, docs/plans/skills-plan.md). It reads a `---`-fenced block at the
//! very start of a file and, inside that block, recognizes exactly two single-line scalars,
//! `name: value` and `description: value`, with an optional matching pair of surrounding single
//! or double quotes stripped and **no escape processing** of any kind — a value never has a
//! backslash sequence interpreted, so `\n` inside a quoted value stays the two literal
//! characters `\` and `n`.
//!
//! Every other line inside the block is skipped, and the text before its first `:` (or, for a
//! line with no `:` at all, the whole trimmed line) is recorded in [`Frontmatter::unparsed_keys`]
//! so a caller can say *what* was ignored rather than just that something was.
//!
//! **Constructs this parser does not support, and what they produce:**
//!
//! - **Nested maps and sequences** (`metadata:\n  hermes:\n    config: …`, `platforms: [a, b]`
//!   as an actual YAML sequence rather than a literal bracketed string) — every line inside the
//!   nested structure has no top-level `key: value` shape this parser recognizes for `name`/
//!   `description`; if it collides with `name`/`description`'s key text it is simply never
//!   assigned, and every such line's leading key text still lands in `unparsed_keys`.
//! - **Multi-line / block scalars** (`description: >` or `description: |` followed by an
//!   indented continuation) — the value on the `description:` line itself is just the block
//!   scalar indicator (`>`, `|`, and their chomp-modified forms `>-`, `>+`, `|-`, `|+`), which
//!   this parser refuses to treat as the description text. **The documented, deliberate
//!   consequence: `description: >` followed by an indented block yields a missing description,
//!   and therefore a *skipped* skill (`SkipReason::MissingDescription`) — never a truncated or
//!   silently mis-parsed one.** The same rule applies to `name: >`.
//! - **Anchors, aliases, and comments** (`&anchor`, `*alias`, `# a comment`) — not recognized as
//!   special syntax at all; a comment line has no `:` in the ordinary case and is recorded into
//!   `unparsed_keys` as an ordinary unparsed line, exactly like any other line this parser does
//!   not understand.
//! - **Escape sequences inside quoted values** — `"line one\nline two"` keeps its literal
//!   backslash-n rather than becoming a newline. Ruling S4 is explicit that this parser performs
//!   no escape processing.
//!
//! Failing loudly and visibly on a construct this parser does not support is the same doctrine
//! `sandbox::confine` established for platform support (`Enforcement::Unenforced` is a value,
//! never an `Err`) applied to a text format: a skill's author sees "this skill was skipped
//! because its description could not be read on one line" in `skill/list`, and fixes it in ten
//! seconds, instead of the harness half-understanding the file and behaving oddly.

use crate::skills::SkipReason;

/// The result of successfully parsing a `SKILL.md`'s frontmatter block: the two required
/// scalars, every other key this parser saw and skipped, and the raw body text following the
/// closing fence — untouched, not even trimmed, so a caller can decide what "empty body" means.
///
/// Parsing is a pure function of a `&str` (skills-plan.md Task 4's own "Done" criterion): no
/// `FsOperations`, no path, no IO of any kind reaches this module. `discover.rs` (Task 5) is
/// what reads the file this string came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frontmatter {
    /// The `name` scalar, quotes stripped if present. Not yet validated against the directory
    /// name or the slug regex — that is `discover.rs`'s job (skills.md Ruling S3), because this
    /// module has no directory to compare against.
    pub name: String,
    /// The `description` scalar, quotes stripped if present. Not yet checked against
    /// `SKILL_DESCRIPTION_MAX_BYTES` — same reason: this module has no cap to enforce, only a
    /// grammar to parse.
    pub description: String,
    /// Every other frontmatter key this parser encountered inside the block, in the order
    /// encountered, key text only (skills.md §2.2's "the fact that it was skipped is recorded
    /// … as `unparsed_keys`"). A `name`/`description` line whose value could not be read as a
    /// single-line scalar (the `description: >` case) also lands here, under that key's own
    /// name — it was present, and not honoured, exactly as skills.md Ruling S5 requires for
    /// `disallowed-tools`.
    pub unparsed_keys: Vec<String>,
    /// Everything in the file after the closing `---` fence's line, verbatim — including
    /// whatever leading newline immediately follows the fence, if any. `discover.rs` decides
    /// what trimming, if any, the body needs before it becomes an expansion (skills.md §5.3).
    pub body: String,
}

/// Parse one `SKILL.md`'s full text as skills.md §2.2 (Ruling S4) defines: a `---` fence at byte
/// 0, `key: value` single-line scalars for `name` and `description`, everything else skipped and
/// recorded, a closing `---` fence, then the body.
///
/// Total and pure: never panics, performs no IO, and every failure is a matching
/// [`SkipReason`] value rather than a panic or a generic error type — the frontmatter grammar's
/// own honesty channel. `Result<Frontmatter, SkipReason>` is a deliberately scoped exception to
/// the "no `Result<_, SkipReason>`" rule the rest of `crates/core/src/skills/` follows (Global
/// Constraint 12): `SkipReason` *is* the honesty value here, this function's only caller
/// (`discover.rs`) converts it into `SkillIndex::skipped` immediately, and the `?` operator never
/// escapes past that one caller.
pub fn parse(input: &str) -> Result<Frontmatter, SkipReason> {
    let mut lines = input.split_inclusive('\n');

    // Byte 0 means byte 0: a leading blank line is a `NoFrontmatter`, exactly like no fence at
    // all, because both fail the same literal check — the very first line is not `---`.
    let first_raw = lines.next().unwrap_or("");
    if trim_line_ending(first_raw) != "---" {
        return Err(SkipReason::NoFrontmatter);
    }

    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut unparsed_keys: Vec<String> = Vec::new();
    let mut consumed = first_raw.len();
    let mut closed = false;

    for raw_line in lines {
        consumed += raw_line.len();
        let line = trim_line_ending(raw_line);

        if line == "---" {
            closed = true;
            break;
        }

        match line.find(':') {
            Some(colon_idx) => {
                let key = line[..colon_idx].trim();
                let value_raw = line[colon_idx + 1..].trim();
                let recognized = key == "name" || key == "description";

                if recognized && !is_block_scalar_indicator(value_raw) {
                    let value = strip_quotes(value_raw).to_string();
                    if key == "name" {
                        if name.is_none() {
                            name = Some(value);
                        }
                    } else if description.is_none() {
                        description = Some(value);
                    }
                } else if !key.is_empty() {
                    // Either an unrecognized key, or `name`/`description` whose value is a
                    // block-scalar indicator this parser refuses to read as a scalar — both
                    // land in `unparsed_keys` under the same rule: present, and not honoured.
                    unparsed_keys.push(key.to_string());
                }
            }
            None => {
                // No `:` at all — the whole trimmed line is "the text before the first colon"
                // (there is no colon), so an ordinary comment or malformed line is recorded
                // verbatim rather than silently dropped. A genuinely blank line records nothing.
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    unparsed_keys.push(trimmed.to_string());
                }
            }
        }
    }

    if !closed {
        return Err(SkipReason::UnterminatedFrontmatter);
    }

    let name = name.ok_or(SkipReason::MissingName)?;
    let description = description.ok_or(SkipReason::MissingDescription)?;

    Ok(Frontmatter {
        name,
        description,
        unparsed_keys,
        body: input[consumed..].to_string(),
    })
}

/// Strips one trailing `\n` and, if present immediately before it, one trailing `\r` — so a line
/// obtained from `str::split_inclusive('\n')` compares equal to `"---"` regardless of whether the
/// file uses `\n` or `\r\n` line endings, and so the very last line (which may carry no trailing
/// newline at all) compares correctly too.
fn trim_line_ending(raw: &str) -> &str {
    let without_lf = raw.strip_suffix('\n').unwrap_or(raw);
    without_lf.strip_suffix('\r').unwrap_or(without_lf)
}

/// Whether a (trimmed, pre-quote-stripping) value is a YAML block-scalar indicator this parser
/// refuses to treat as a literal single-line value: `>` or `|`, optionally followed only by the
/// chomping modifiers `+`/`-` or an explicit indentation digit (`>2`, `|-`, `>+1`, …). This is
/// the check that turns `description: >` into a documented `MissingDescription` rather than a
/// description whose literal text is the single character `>`.
fn is_block_scalar_indicator(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some('>') | Some('|') => chars.all(|c| c == '+' || c == '-' || c.is_ascii_digit()),
        _ => false,
    }
}

/// Strips one matching pair of surrounding quotes (`"…"` or `'…'`) with **no escape
/// processing** — an inner backslash sequence, if any, is left exactly as written (Ruling S4).
/// A value that is not fully wrapped in a matching pair (mismatched quote characters, a single
/// stray quote, an empty string) is returned unchanged.
fn strip_quotes(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            // Safe: `"` and `'` are single-byte ASCII characters, so slicing immediately after
            // the first and immediately before the last is always a valid UTF-8 boundary.
            return &value[1..value.len() - 1];
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 1: a well-formed block with both keys ----

    #[test]
    fn well_formed_block_with_both_keys_parses() {
        let input = "---\nname: code-review\ndescription: Review a diff.\n---\nBody text.\n";

        let fm = parse(input).expect("well-formed frontmatter must parse");

        assert_eq!(fm.name, "code-review");
        assert_eq!(fm.description, "Review a diff.");
        assert!(fm.unparsed_keys.is_empty());
        assert_eq!(fm.body, "Body text.\n");
    }

    // ---- 2: no fence at byte 0 -> NoFrontmatter; leading blank line -> also NoFrontmatter ----

    #[test]
    fn no_opening_fence_is_no_frontmatter() {
        let input = "name: code-review\ndescription: Review a diff.\n";
        assert_eq!(parse(input), Err(SkipReason::NoFrontmatter));
    }

    #[test]
    fn leading_blank_line_before_the_fence_is_also_no_frontmatter() {
        // Byte 0 means byte 0: a `---` fence on the *second* line does not count, even though a
        // permissive reader might skip the blank line first.
        let input = "\n---\nname: code-review\ndescription: Review a diff.\n---\nBody.\n";
        assert_eq!(parse(input), Err(SkipReason::NoFrontmatter));
    }

    #[test]
    fn empty_input_is_no_frontmatter() {
        assert_eq!(parse(""), Err(SkipReason::NoFrontmatter));
    }

    // ---- 3: opening fence, no closing fence -> UnterminatedFrontmatter ----

    #[test]
    fn opening_fence_with_no_closing_fence_is_unterminated() {
        let input = "---\nname: code-review\ndescription: Review a diff.\n";
        assert_eq!(parse(input), Err(SkipReason::UnterminatedFrontmatter));
    }

    #[test]
    fn opening_fence_alone_with_nothing_after_is_unterminated() {
        assert_eq!(parse("---"), Err(SkipReason::UnterminatedFrontmatter));
        assert_eq!(parse("---\n"), Err(SkipReason::UnterminatedFrontmatter));
    }

    // ---- 4: name present, description absent -> MissingDescription ----

    #[test]
    fn name_present_description_absent_is_missing_description() {
        let input = "---\nname: code-review\n---\nBody.\n";
        assert_eq!(parse(input), Err(SkipReason::MissingDescription));
    }

    #[test]
    fn description_present_name_absent_is_missing_name() {
        let input = "---\ndescription: Review a diff.\n---\nBody.\n";
        assert_eq!(parse(input), Err(SkipReason::MissingName));
    }

    // ---- 5: `description: >` + indented block -> MissingDescription, named explicitly ----

    #[test]
    fn description_block_scalar_indicator_yields_missing_description_not_truncation() {
        // This is the case a future reader will suspect is a bug: the parser is NOT truncating
        // or mis-reading the description, it is refusing to treat `>` as the description text
        // at all, which is the documented, deliberate behaviour (module doc above).
        let input = "---\nname: code-review\ndescription: >\n  A folded block scalar\n  spanning multiple lines.\n---\nBody.\n";

        let result = parse(input);

        assert_eq!(result, Err(SkipReason::MissingDescription));
    }

    #[test]
    fn name_block_scalar_indicator_yields_missing_name() {
        let input = "---\nname: >\n  folded\ndescription: Review a diff.\n---\nBody.\n";
        assert_eq!(parse(input), Err(SkipReason::MissingName));
    }

    #[test]
    fn description_pipe_block_scalar_with_chomp_modifier_also_yields_missing_description() {
        let input = "---\nname: code-review\ndescription: |-\n  literal block\n---\nBody.\n";
        assert_eq!(parse(input), Err(SkipReason::MissingDescription));
    }

    // ---- 6: quoted values, both quote styles, unwrapped ----

    #[test]
    fn double_quoted_values_are_unwrapped() {
        let input = "---\nname: \"code-review\"\ndescription: \"Review a diff.\"\n---\n";
        let fm = parse(input).unwrap();
        assert_eq!(fm.name, "code-review");
        assert_eq!(fm.description, "Review a diff.");
    }

    #[test]
    fn single_quoted_values_are_unwrapped() {
        let input = "---\nname: 'code-review'\ndescription: 'Review a diff.'\n---\n";
        let fm = parse(input).unwrap();
        assert_eq!(fm.name, "code-review");
        assert_eq!(fm.description, "Review a diff.");
    }

    #[test]
    fn quoted_values_get_no_escape_processing() {
        // Ruling S4: "no escape processing" — a literal backslash-n stays exactly that, it does
        // not become a newline.
        let input = "---\nname: code-review\ndescription: \"line one\\nline two\"\n---\n";
        let fm = parse(input).unwrap();
        assert_eq!(fm.description, "line one\\nline two");
    }

    #[test]
    fn mismatched_quotes_are_left_unchanged() {
        let input = "---\nname: code-review\ndescription: \"Review a diff.'\n---\n";
        let fm = parse(input).unwrap();
        assert_eq!(fm.description, "\"Review a diff.'");
    }

    // ---- 7: `disallowed-tools: [bash]` lands in unparsed_keys and the skill still parses ----

    #[test]
    fn unrecognized_key_lands_in_unparsed_keys_and_parsing_still_succeeds() {
        let input = "---\nname: code-review\ndescription: Review a diff.\ndisallowed-tools: [bash]\n---\nBody.\n";

        let fm = parse(input).expect("an unrecognized key must not fail parsing");

        assert_eq!(fm.name, "code-review");
        assert_eq!(fm.description, "Review a diff.");
        assert_eq!(fm.unparsed_keys, vec!["disallowed-tools".to_string()]);
    }

    #[test]
    fn multiple_unrecognized_keys_are_all_recorded_in_order() {
        let input = "---\nname: code-review\neffort: high\ndescription: Review a diff.\nbackground: true\n---\n";

        let fm = parse(input).unwrap();

        assert_eq!(
            fm.unparsed_keys,
            vec!["effort".to_string(), "background".to_string()]
        );
    }

    // ---- 8: a `:` inside a value splits on the first colon only ----

    #[test]
    fn colon_inside_a_value_splits_on_the_first_colon_only() {
        let input = "---\nname: code-review\ndescription: it does x: y\n---\n";
        let fm = parse(input).unwrap();
        assert_eq!(fm.description, "it does x: y");
    }

    // ---- body extraction ----

    #[test]
    fn body_is_everything_after_the_closing_fence_line_verbatim() {
        let input =
            "---\nname: code-review\ndescription: Review a diff.\n---\nLine one.\nLine two.\n";
        let fm = parse(input).unwrap();
        assert_eq!(fm.body, "Line one.\nLine two.\n");
    }

    #[test]
    fn body_is_empty_when_the_closing_fence_is_the_last_line() {
        let input = "---\nname: code-review\ndescription: Review a diff.\n---";
        let fm = parse(input).unwrap();
        assert_eq!(fm.body, "");
    }

    #[test]
    fn body_is_empty_string_when_closing_fence_has_trailing_newline_and_nothing_after() {
        let input = "---\nname: code-review\ndescription: Review a diff.\n---\n";
        let fm = parse(input).unwrap();
        assert_eq!(fm.body, "");
    }

    // ---- comments / blank lines / lines with no colon inside the block ----

    #[test]
    fn a_blank_line_inside_the_block_records_nothing() {
        let input = "---\nname: code-review\n\ndescription: Review a diff.\n---\n";
        let fm = parse(input).unwrap();
        assert!(fm.unparsed_keys.is_empty());
    }

    #[test]
    fn a_line_with_no_colon_is_recorded_verbatim_as_an_unparsed_key() {
        let input = "---\nname: code-review\n# a comment\ndescription: Review a diff.\n---\n";
        let fm = parse(input).unwrap();
        assert_eq!(fm.unparsed_keys, vec!["# a comment".to_string()]);
    }

    // ---- purity: same input, same output ----

    #[test]
    fn parse_is_pure() {
        let input = "---\nname: code-review\ndescription: Review a diff.\n---\nBody.\n";
        assert_eq!(parse(input), parse(input));
    }

    // ---- \r\n line endings are handled like \n ----

    #[test]
    fn crlf_line_endings_are_handled() {
        let input = "---\r\nname: code-review\r\ndescription: Review a diff.\r\n---\r\nBody.\r\n";
        let fm = parse(input).unwrap();
        assert_eq!(fm.name, "code-review");
        assert_eq!(fm.description, "Review a diff.");
        assert_eq!(fm.body, "Body.\r\n");
    }
}
