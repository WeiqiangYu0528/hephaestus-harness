//! `edit` (spec §8.3): exact-match replacement, unique unless `replace_all`.
//!
//! **Exact byte match, and a uniqueness requirement.** No whitespace normalization, no
//! indentation repair, no nearest-match, no line-number addressing — `edit` splices bytes.
//! Every fuzzy-matching fallback ever shipped converts the failure mode "returned an error the
//! model can fix in one turn" into "edited a different place than intended and reported
//! success"; the first costs a call, the second costs a debugging session with no hint in the
//! transcript that it happened. [`diagnose`] exists to make the *first* failure mode cheap to
//! recover from — it classifies *why* an exact match failed and is never consulted by the
//! splice itself.

use serde::Deserialize;

use crate::path::{display_path, resolve};
use crate::schema;
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure};

/// `edit` (spec §8.3): exact-match replacement, unique unless `replace_all`.
pub struct Edit;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    old_string: String,
    new_string: String,
    replace_all: Option<bool>,
}

/// Why an exact match failed, when a cheap re-test explains it. Classification only:
/// [`Edit::execute`] never edits based on a diagnostic (spec §8.3) — nothing downstream of
/// [`diagnose`] consumes its answer except the error message text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MatchDiagnostic {
    /// `old_string` was copied verbatim from `read`'s output, prefix and all.
    LineNumberPrefix,
    /// The file is CRLF; `old_string` uses bare `\n`.
    CrlfLineEndings,
    /// The file has trailing whitespace on the line(s) `old_string` was copied from.
    TrailingWhitespace,
}

/// Lines of context echoed around a single replacement.
const EDIT_CONTEXT_LINES: usize = 3;
/// Changed lines echoed before the body switches to a count. A 500-line replacement echoed in
/// full doubles the cost of the edit it is confirming.
const EDIT_ECHO_MAX_LINES: usize = 20;

impl Tool for Edit {
    fn name(&self) -> &'static str {
        "edit"
    }

    fn description(&self) -> &'static str {
        "Replace an exact, unique occurrence of text in a file. old_string must match verbatim \
         — including whitespace and line endings — and appear exactly once unless replace_all \
         is set. There is no fuzzy or whitespace-insensitive matching: a non-match is reported, \
         never guessed."
    }

    fn input_schema(&self) -> serde_json::Value {
        schema::object(
            &[
                ("path", schema::string("File to edit.")),
                (
                    "old_string",
                    schema::string(
                        "Exact text to replace, copied verbatim from the file. Must appear \
                         exactly once unless replace_all is true.",
                    ),
                ),
                ("new_string", schema::string("Text to replace it with.")),
                (
                    "replace_all",
                    schema::boolean(
                        "Replace every occurrence instead of requiring exactly one. Defaults \
                         to false.",
                    ),
                ),
            ],
            &["path", "old_string", "new_string"],
        )
    }

    fn prompt_snippet(&self) -> &'static str {
        "edit: Prefer edit over write for changing an existing file. old_string must appear \
         exactly once — include the lines above and below it if it does not. Copy it from the \
         file verbatim, without read's line-number prefixes."
    }

    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<String, ToolFailure> {
        let args: Args = serde_json::from_value(args)
            .map_err(|e| ToolFailure::invalid_args(format!("edit: {e}")))?;
        let replace_all = args.replace_all.unwrap_or(false);

        if args.old_string.is_empty() {
            return Err(ToolFailure::failed(
                "old_string is empty; use write to create or replace a whole file",
            ));
        }
        if args.old_string == args.new_string {
            return Err(ToolFailure::failed(
                "old_string and new_string are identical",
            ));
        }

        let resolved = resolve(ctx.cwd, &args.path);
        let display = display_path(&resolved, ctx.cwd);

        let raw = ctx
            .fs
            .read_file(&resolved)
            .map_err(|e| map_read_err(&display, &e))?;
        let text = String::from_utf8_lossy(&raw).into_owned();

        let positions: Vec<usize> = text
            .match_indices(args.old_string.as_str())
            .map(|(i, _)| i)
            .collect();

        if positions.is_empty() {
            let mut msg = format!("no match for old_string in {display}");
            if let Some(d) = diagnose(&text, &args.old_string) {
                msg.push_str("; ");
                msg.push_str(diagnostic_clause(d));
            }
            return Err(ToolFailure::failed(msg));
        }

        if positions.len() > 1 && !replace_all {
            let lines = positions
                .iter()
                .map(|&p| line_number_at(&text, p).to_string())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(ToolFailure::failed(format!(
                "old_string appears {} times in {display} (lines {lines}); add surrounding \
                 lines to make it unique, or set replace_all",
                positions.len()
            )));
        }

        if positions.len() > 1 {
            // `replace_all` with N > 1: the body is the note alone (spec §8.3) — echoing N
            // regions is how a rename floods the context.
            let lines = positions
                .iter()
                .map(|&p| line_number_at(&text, p).to_string())
                .collect::<Vec<_>>()
                .join(", ");
            let new_text = text.replace(args.old_string.as_str(), &args.new_string);
            ctx.fs
                .write_file_atomic(&resolved, new_text.as_bytes())
                .map_err(|e| ToolFailure::failed(format!("{display}: {e}")))?;
            return Ok(format!(
                "[edited {display}: {} replacements at lines {lines}]",
                positions.len()
            ));
        }

        // Exactly one match, whichever way we got here.
        let pos = positions[0];
        let start_line = line_number_at(&text, pos);
        let new_text = format!(
            "{}{}{}",
            &text[..pos],
            args.new_string,
            &text[pos + args.old_string.len()..]
        );

        ctx.fs
            .write_file_atomic(&resolved, new_text.as_bytes())
            .map_err(|e| ToolFailure::failed(format!("{display}: {e}")))?;

        let note = format!("[edited {display}: 1 replacement at line {start_line}]");
        let region = render_changed_region(&new_text, start_line, &args.new_string);
        Ok(format!("{note}\n{region}"))
    }

    fn render_call(&self, args: &serde_json::Value) -> String {
        let path = args
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("<invalid args>");
        format!("edit {path}")
    }

    fn render_result(&self, _args: &serde_json::Value, result: ResultView<'_>) -> String {
        match result {
            ResultView::Ok { body } => first_bracket_note(body)
                .unwrap_or_else(|| format!("{} lines", body.lines().count())),
            ResultView::Failed { message, .. } => message.to_string(),
            ResultView::Synthetic { message, .. } => message.to_string(),
            ResultView::Evicted { body, .. } => {
                first_bracket_note(body).unwrap_or_else(|| body.to_string())
            }
        }
    }
}

/// Re-tests `needle` against `haystack` under three normalizations, in this fixed order
/// (asserted by a test, so the message is deterministic), and returns the first that would
/// have matched. Pure classification: the caller only ever reads the variant to choose a
/// message, never to change what gets written.
fn diagnose(haystack: &str, needle: &str) -> Option<MatchDiagnostic> {
    if let Some(stripped) = strip_needle_line_numbers(needle)
        && haystack.contains(&stripped)
    {
        return Some(MatchDiagnostic::LineNumberPrefix);
    }
    if haystack.contains("\r\n") {
        let converted = haystack.replace("\r\n", "\n");
        if converted.contains(needle) {
            return Some(MatchDiagnostic::CrlfLineEndings);
        }
    }
    let trimmed = strip_trailing_whitespace_per_line(haystack);
    if trimmed != haystack && trimmed.contains(needle) {
        return Some(MatchDiagnostic::TrailingWhitespace);
    }
    None
}

fn diagnostic_clause(d: MatchDiagnostic) -> &'static str {
    match d {
        MatchDiagnostic::LineNumberPrefix => {
            "your old_string includes read's line-number prefixes; pass the file text itself"
        }
        MatchDiagnostic::CrlfLineEndings => "this file uses CRLF line endings; old_string uses LF",
        MatchDiagnostic::TrailingWhitespace => {
            "the file has trailing whitespace on one or more of those lines"
        }
    }
}

/// Strips a `read`-style `^ *\d+\t` prefix from each line of `needle` that has one. Returns
/// `None` when no line changed, so the caller never re-tests an unmodified needle against the
/// haystack (which would just repeat the already-failed exact match).
fn strip_needle_line_numbers(needle: &str) -> Option<String> {
    let mut changed = false;
    let lines: Vec<&str> = needle
        .split('\n')
        .map(|line| match strip_line_number_prefix(line) {
            Some(rest) => {
                changed = true;
                rest
            }
            None => line,
        })
        .collect();
    changed.then(|| lines.join("\n"))
}

/// If `line` starts with `^ *\d+\t`, returns the text after that tab.
fn strip_line_number_prefix(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == digits_start {
        return None;
    }
    if bytes.get(i) == Some(&b'\t') {
        Some(&line[i + 1..])
    } else {
        None
    }
}

/// Strips trailing spaces and tabs from every `\n`-delimited line of `s`.
fn strip_trailing_whitespace_per_line(s: &str) -> String {
    s.split('\n')
        .map(|line| line.trim_end_matches([' ', '\t']))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The 1-based line on which byte offset `pos` of `text` falls.
fn line_number_at(text: &str, pos: usize) -> usize {
    text[..pos].matches('\n').count() + 1
}

/// `%6d\t%s`, matching `read`'s numbering so a model can cite a line back to `edit` and see the
/// same number either tool prints.
fn numbered_line(n: usize, line: &str) -> String {
    format!("{n:6}\t{line}")
}

/// The replaced region plus [`EDIT_CONTEXT_LINES`] lines of context on each side, numbered from
/// `new_text` — the file *after* the edit, so the model can verify without a re-read (spec
/// §8.3). Caps the changed lines it echoes at [`EDIT_ECHO_MAX_LINES`]; beyond that the body
/// ends with a count instead of the remaining lines, and no trailing context follows.
fn render_changed_region(new_text: &str, start_line: usize, new_string: &str) -> String {
    let lines: Vec<&str> = new_text.lines().collect();
    let total = lines.len();
    let changed_span = new_string.matches('\n').count() + 1;

    let line_at = |n: usize| lines.get(n - 1).copied().unwrap_or("");

    let context_start = start_line.saturating_sub(EDIT_CONTEXT_LINES).max(1);
    let mut out: Vec<String> = (context_start..start_line)
        .map(|n| numbered_line(n, line_at(n)))
        .collect();

    if changed_span > EDIT_ECHO_MAX_LINES {
        out.extend(
            (start_line..start_line + EDIT_ECHO_MAX_LINES).map(|n| numbered_line(n, line_at(n))),
        );
        let more = changed_span - EDIT_ECHO_MAX_LINES;
        out.push(format!("[… {more} more changed lines]"));
    } else {
        let end_line = start_line + changed_span - 1;
        out.extend((start_line..=end_line).map(|n| numbered_line(n, line_at(n))));
        let context_end = (end_line + EDIT_CONTEXT_LINES).min(total);
        out.extend((end_line + 1..=context_end).map(|n| numbered_line(n, line_at(n))));
    }

    out.join("\n")
}

/// Maps a `read_file` error to model-facing text. `NotFound` gets the spec's own wording
/// (spec §8.3's rejection table); anything else is the raw OS text alongside the path.
fn map_read_err(display: &str, e: &std::io::Error) -> ToolFailure {
    match e.kind() {
        std::io::ErrorKind::NotFound => {
            ToolFailure::failed(format!("no such file: {display}; use write to create it"))
        }
        _ => ToolFailure::failed(format!("{display}: {e}")),
    }
}

/// The first `[...]` note in `body`, if any line is one. Used to summarize a result without
/// re-parsing the full content — the `[...]` convention (spec §8) is a format this crate emits
/// and may therefore read back.
fn first_bracket_note(body: &str) -> Option<String> {
    body.lines()
        .find(|line| line.starts_with('[') && line.ends_with(']'))
        .map(|line| line.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::FsOperations;
    use crate::testutil::{FailOn, FailingFs, RecordingFs, TempDir, ctx};

    #[test]
    fn single_occurrence_is_replaced_and_reported_with_context() {
        let dir = TempDir::new("edit-single");
        let content: String = (1..=44)
            .map(|n| {
                if n == 42 {
                    "    trimmed.len()".to_string()
                } else {
                    format!("line{n}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        dir.write("lib.rs", &content);
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Edit
            .execute(
                &context,
                serde_json::json!({
                    "path": "lib.rs",
                    "old_string": "    trimmed.len()",
                    "new_string": "    trimmed.len().saturating_sub(1)"
                }),
            )
            .unwrap();

        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "[edited lib.rs: 1 replacement at line 42]");
        // Three lines of context before, the changed line, three after.
        assert_eq!(lines[1], "    39\tline39");
        assert_eq!(lines[2], "    40\tline40");
        assert_eq!(lines[3], "    41\tline41");
        assert_eq!(lines[4], "    42\t    trimmed.len().saturating_sub(1)");
        assert_eq!(lines[5], "    43\tline43");
        assert_eq!(lines[6], "    44\tline44");
        assert_eq!(lines.len(), 7);
    }

    #[test]
    fn a_replacement_spanning_lines_reports_the_first_changed_line() {
        let dir = TempDir::new("edit-spans-lines");
        dir.write("a.txt", "one\ntwo\nthree\nfour\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Edit
            .execute(
                &context,
                serde_json::json!({
                    "path": "a.txt",
                    "old_string": "two\nthree",
                    "new_string": "TWO\nTHREE\nEXTRA"
                }),
            )
            .unwrap();

        assert!(out.starts_with("[edited a.txt: 1 replacement at line 2]"));
    }

    #[test]
    fn trailing_newline_of_the_file_is_preserved() {
        let dir = TempDir::new("edit-trailing-newline-kept");
        dir.write("a.txt", "one\ntwo\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        Edit.execute(
            &context,
            serde_json::json!({ "path": "a.txt", "old_string": "two", "new_string": "TWO" }),
        )
        .unwrap();

        assert_eq!(
            local.read_file(&dir.path().join("a.txt")).unwrap(),
            b"one\nTWO\n"
        );
    }

    #[test]
    fn file_with_no_trailing_newline_still_has_none_afterwards() {
        let dir = TempDir::new("edit-no-trailing-newline");
        dir.write("a.txt", "one\ntwo");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        Edit.execute(
            &context,
            serde_json::json!({ "path": "a.txt", "old_string": "two", "new_string": "TWO" }),
        )
        .unwrap();

        assert_eq!(
            local.read_file(&dir.path().join("a.txt")).unwrap(),
            b"one\nTWO"
        );
    }

    #[test]
    fn replace_all_with_three_occurrences_reports_all_lines_and_echoes_no_region() {
        let dir = TempDir::new("edit-replace-all");
        dir.write("a.txt", "x\nx\nx\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Edit
            .execute(
                &context,
                serde_json::json!({
                    "path": "a.txt",
                    "old_string": "x",
                    "new_string": "y",
                    "replace_all": true
                }),
            )
            .unwrap();

        assert_eq!(out, "[edited a.txt: 3 replacements at lines 1, 2, 3]");
        assert_eq!(
            local.read_file(&dir.path().join("a.txt")).unwrap(),
            b"y\ny\ny\n"
        );
    }

    #[test]
    fn more_than_20_changed_lines_ends_with_a_count() {
        let dir = TempDir::new("edit-long-replacement");
        dir.write("a.txt", "before\nOLD\nafter\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let new_string: String = (1..=25)
            .map(|n| format!("new{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let out = Edit
            .execute(
                &context,
                serde_json::json!({ "path": "a.txt", "old_string": "OLD", "new_string": new_string }),
            )
            .unwrap();

        assert!(out.ends_with("[… 5 more changed lines]"));
    }

    #[test]
    fn zero_matches_names_the_file() {
        let dir = TempDir::new("edit-zero-matches");
        dir.write("a.txt", "hello world\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Edit
            .execute(
                &context,
                serde_json::json!({ "path": "a.txt", "old_string": "nope", "new_string": "x" }),
            )
            .unwrap_err();

        assert!(err.message().contains("a.txt"));
        assert!(err.message().starts_with("no match for old_string"));
    }

    #[test]
    fn three_matches_without_replace_all_lists_line_numbers_and_names_replace_all() {
        let dir = TempDir::new("edit-multi-match");
        dir.write("a.txt", "x\nx\nx\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Edit
            .execute(
                &context,
                serde_json::json!({ "path": "a.txt", "old_string": "x", "new_string": "y" }),
            )
            .unwrap_err();

        assert!(err.message().contains("3 times"));
        assert!(err.message().contains("lines 1, 2, 3"));
        assert!(err.message().contains("replace_all"));
    }

    #[test]
    fn identical_old_and_new_string_is_an_error() {
        let dir = TempDir::new("edit-identical");
        dir.write("a.txt", "hello\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Edit
            .execute(
                &context,
                serde_json::json!({ "path": "a.txt", "old_string": "hello", "new_string": "hello" }),
            )
            .unwrap_err();

        assert_eq!(err.message(), "old_string and new_string are identical");
    }

    #[test]
    fn empty_old_string_names_write() {
        let dir = TempDir::new("edit-empty-old-string");
        dir.write("a.txt", "hello\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Edit
            .execute(
                &context,
                serde_json::json!({ "path": "a.txt", "old_string": "", "new_string": "x" }),
            )
            .unwrap_err();

        assert!(err.message().contains("write"));
    }

    #[test]
    fn missing_file_names_write() {
        let dir = TempDir::new("edit-missing-file");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Edit
            .execute(
                &context,
                serde_json::json!({ "path": "nope.txt", "old_string": "x", "new_string": "y" }),
            )
            .unwrap_err();

        assert!(err.message().contains("nope.txt"));
        assert!(err.message().contains("write"));
    }

    #[test]
    fn line_number_prefix_diagnostic_fires_on_a_pasted_read_prefix() {
        let dir = TempDir::new("edit-diag-line-numbers");
        dir.write("a.txt", "let x = 1;\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Edit
            .execute(
                &context,
                serde_json::json!({
                    "path": "a.txt",
                    "old_string": "    42\tlet x = 1;",
                    "new_string": "let x = 2;"
                }),
            )
            .unwrap_err();

        assert!(err.message().contains("line-number prefixes"));
    }

    #[test]
    fn crlf_diagnostic_fires_on_an_lf_needle_against_a_crlf_file() {
        let dir = TempDir::new("edit-diag-crlf");
        dir.write("a.txt", "one\r\ntwo\r\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        // A needle spanning the line break, written LF-only: it cannot match the CRLF file
        // directly (the file has "one\r\ntwo", not "one\ntwo"), so the diagnostic must fire.
        let err = Edit
            .execute(
                &context,
                serde_json::json!({
                    "path": "a.txt",
                    "old_string": "one\ntwo",
                    "new_string": "ONE\nTWO"
                }),
            )
            .unwrap_err();

        assert!(err.message().contains("CRLF"));
    }

    #[test]
    fn trailing_whitespace_diagnostic_fires_on_a_needle_missing_it() {
        let dir = TempDir::new("edit-diag-trailing-ws");
        dir.write("a.txt", "one  \ntwo\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        // A needle spanning the line break without the file's trailing spaces: it cannot match
        // directly (the file has "one  \ntwo", not "one\ntwo"), so the diagnostic must fire.
        let err = Edit
            .execute(
                &context,
                serde_json::json!({
                    "path": "a.txt",
                    "old_string": "one\ntwo",
                    "new_string": "ONE\nTWO"
                }),
            )
            .unwrap_err();

        assert!(err.message().contains("trailing whitespace"));
    }

    #[test]
    fn a_genuinely_absent_needle_has_no_diagnostic_clause() {
        let dir = TempDir::new("edit-diag-none");
        dir.write("a.txt", "hello world\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Edit
            .execute(
                &context,
                serde_json::json!({ "path": "a.txt", "old_string": "goodbye", "new_string": "x" }),
            )
            .unwrap_err();

        assert_eq!(err.message(), "no match for old_string in a.txt");
    }

    #[test]
    fn diagnose_prefers_line_number_prefix_when_more_than_one_would_fire() {
        // A CRLF file whose needle both has a pasted line-number prefix AND would match after
        // CRLF normalization: line-number prefix must win, so the message is deterministic.
        let haystack = "one\r\ntwo\r\n";
        let needle = "    2\ttwo";
        assert_eq!(
            diagnose(haystack, needle),
            Some(MatchDiagnostic::LineNumberPrefix)
        );
    }

    #[test]
    fn edit_atomicity_leaves_the_original_file_byte_identical_on_write_failure() {
        let dir = TempDir::new("edit-atomicity");
        let path = dir.write("a.txt", "original content\n");
        let local = crate::ops::local::LocalFsOperations;
        let failing = FailingFs::new(
            &local,
            FailOn::Write(path.clone(), std::io::ErrorKind::PermissionDenied),
        );
        let context = ctx(dir.path(), &failing);

        let err = Edit
            .execute(
                &context,
                serde_json::json!({
                    "path": "a.txt",
                    "old_string": "original",
                    "new_string": "changed"
                }),
            )
            .unwrap_err();

        assert!(err.message().contains("a.txt"));
        assert_eq!(local.read_file(&path).unwrap(), b"original content\n");
    }

    #[test]
    fn seam_calls_receive_exactly_resolve_of_cwd_and_arg() {
        // Spec §6's path guarantee: read then write, both at exactly `resolve(cwd, arg)`.
        let dir = TempDir::new("edit-path-guarantee");
        dir.write("sub/a.txt", "hello\n");
        let recording = RecordingFs::new();
        let context = ctx(dir.path(), &recording);

        Edit.execute(
            &context,
            serde_json::json!({
                "path": "sub/a.txt",
                "old_string": "hello",
                "new_string": "goodbye"
            }),
        )
        .unwrap();

        let expected = crate::path::resolve(dir.path(), "sub/a.txt");
        assert_eq!(
            recording.recorded_calls(),
            vec![
                ("read_file", expected.clone()),
                ("write_file_atomic", expected),
            ]
        );
    }

    #[test]
    fn render_call_formats_the_path() {
        assert_eq!(
            Edit.render_call(&serde_json::json!({
                "path": "a.rs",
                "old_string": "x",
                "new_string": "y"
            })),
            "edit a.rs"
        );
    }

    #[test]
    fn render_call_does_not_panic_on_malformed_args() {
        assert!(!Edit.render_call(&serde_json::json!({})).is_empty());
        assert!(!Edit.render_call(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn render_result_lifts_the_leading_note_and_returns_failure_message_verbatim() {
        let ok = ResultView::Ok {
            body: "[edited a.rs: 1 replacement at line 3]\n    1\tx",
        };
        assert_eq!(
            Edit.render_result(&serde_json::json!({}), ok),
            "[edited a.rs: 1 replacement at line 3]"
        );

        let failed = ResultView::Failed {
            class: hephaestus_events::ErrorClass::ToolFailure,
            message: "boom",
        };
        assert_eq!(Edit.render_result(&serde_json::Value::Null, failed), "boom");
    }
}
