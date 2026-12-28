//! `glob` (spec §8.6): file paths matching a pattern, lexicographically sorted.

use serde::Deserialize;

use crate::path::{display_path, resolve};
use crate::schema;
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure, ToolOutput};
use crate::walk::{GlobMatcher, Walker};

/// `glob` (spec §8.6): file paths matching a pattern, lexicographically sorted.
pub struct Glob;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    pattern: String,
    path: Option<String>,
}

impl Tool for Glob {
    fn name(&self) -> &'static str {
        "glob"
    }

    fn description(&self) -> &'static str {
        "Find files by name pattern. Matches files only, never directories. * and ? do not \
         cross a /, ** matches zero or more path segments, and * does not match a leading dot \
         — use **/.foo to reach a dotfile. No {a,b} brace expansion. Results are sorted and \
         complete, never truncated."
    }

    fn input_schema(&self) -> serde_json::Value {
        schema::object(
            &[
                (
                    "pattern",
                    schema::string(
                        "Glob over paths relative to the search root, e.g. src/**/*.rs. \
                         Supports *, ?, ** and [ranges]; * does not cross / or match a leading \
                         dot.",
                    ),
                ),
                (
                    "path",
                    schema::string("Directory to search from. Defaults to the working directory."),
                ),
            ],
            &["pattern"],
        )
    }

    fn prompt_snippet(&self) -> &'static str {
        "glob: Find files by name instead of shelling out to `find`. **/*.ext searches \
         recursively from path (or the working directory); results are sorted, complete, and \
         never truncated."
    }

    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolFailure> {
        let args: Args = serde_json::from_value(args)
            .map_err(|e| ToolFailure::invalid_args(format!("glob: {e}")))?;

        let matcher = GlobMatcher::compile(&args.pattern)
            .map_err(|msg| ToolFailure::invalid_args(format!("glob: {msg}")))?;

        let root = resolve(ctx.cwd, args.path.as_deref().unwrap_or("."));
        let display_root = display_path(&root, ctx.cwd);

        let result = Walker::new(ctx.fs, &root).files();

        if let Some((_, err)) = result.unreadable.iter().find(|(p, _)| p == &root) {
            return Err(ToolFailure::failed(format!("{display_root}: {err}")));
        }
        // Every remaining entry is a non-root subdirectory the walk could not read (the root
        // case above already returned). Discarding them here would make the result silently
        // incomplete — this project's named serious failure class — so the count survives into
        // a trailing note below, whichever branch (match / no-match) the result takes
        // (whole-branch review item I-2).
        let unreadable_dirs = result.unreadable.len();

        // Match against the walker-root-relative path (what `GlobMatcher` compiles the pattern
        // against, spec §8.6) but render results `display_path`-relative to `cwd` — spec §8's
        // normative "paths are display_path" convention, which every other tool follows and
        // glob's own no-match note (`display_root`, below) already does. `display_path` does
        // NOT always prepend the same string to every match: when `root` is an ancestor of
        // `cwd` (a `path` argument that climbs above `cwd`, e.g. `../..`), a match still under
        // `cwd` renders relative while a sibling match outside `cwd` renders absolute, which can
        // reorder a pair of paths relative to their walker-root-relative order (a leading `!`
        // sorts before a leading `/`, for instance). Sorting is still correct regardless,
        // because `sort()` below runs on the mapped `display_path` strings themselves, AFTER
        // this map — the result is "sorted by displayed path" by construction, not by an order
        // this map happens to preserve.
        let mut matches: Vec<String> = result
            .files
            .iter()
            .filter_map(|rel| Some((rel, rel.to_str()?)))
            .filter(|(_, rel_str)| matcher.is_match(rel_str))
            .map(|(rel, _)| display_path(&root.join(rel), ctx.cwd))
            .collect();
        matches.sort();

        if matches.is_empty() {
            let mut body = format!("[no files match {} under {display_root}]", args.pattern);
            if unreadable_dirs > 0 {
                body.push_str(&format!(
                    "\n[skipped {unreadable_dirs} unreadable directories]"
                ));
            }
            return Ok(ToolOutput::plain(body));
        }

        let mut out = matches.join("\n");
        out.push_str(&format!("\n[{} matches]", matches.len()));
        if unreadable_dirs > 0 {
            out.push_str(&format!(
                "\n[skipped {unreadable_dirs} unreadable directories]"
            ));
        }
        Ok(ToolOutput::plain(out))
    }

    fn render_call(&self, args: &serde_json::Value) -> String {
        let pattern = args
            .get("pattern")
            .and_then(|v| v.as_str())
            .unwrap_or("<invalid args>");
        format!("glob {pattern}")
    }

    fn render_result(&self, _args: &serde_json::Value, result: ResultView<'_>) -> String {
        match result {
            ResultView::Ok { body } if crate::walk::partial_scan(body) => {
                "Partial search · some paths were unreadable".to_string()
            }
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
    use crate::testutil::{FailOn, FailingFs, RecordingFs, TempDir, ctx};

    #[test]
    fn double_star_over_a_fixture_tree_returns_sorted_matches_with_count() {
        let dir = TempDir::new("glob-fixture");
        dir.write("src/a.rs", "");
        dir.write("src/sub/b.rs", "");
        dir.write("src/a.md", "");
        dir.write("tests/a.rs", "");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Glob
            .execute(&context, serde_json::json!({ "pattern": "src/**/*.rs" }))
            .unwrap()
            .body;

        assert_eq!(out, "src/a.rs\nsrc/sub/b.rs\n[2 matches]");
    }

    #[test]
    fn no_match_names_the_pattern_and_the_root() {
        let dir = TempDir::new("glob-no-match");
        dir.write("a.txt", "");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Glob
            .execute(&context, serde_json::json!({ "pattern": "*.rs" }))
            .unwrap()
            .body;

        assert_eq!(out, "[no files match *.rs under .]");
    }

    #[test]
    fn directories_are_never_returned() {
        let dir = TempDir::new("glob-no-dirs");
        dir.write("src/a.rs", "");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Glob
            .execute(&context, serde_json::json!({ "pattern": "*" }))
            .unwrap()
            .body;

        // "src" the directory does not appear, even though it matches `*` lexically — only
        // "src/a.rs" the file does, and it does not match `*` (it crosses a `/`), so this
        // returns no matches at all.
        assert_eq!(out, "[no files match * under .]");
    }

    #[test]
    fn path_argument_scopes_the_search() {
        let dir = TempDir::new("glob-path-scope");
        dir.write("src/a.rs", "");
        dir.write("other/b.rs", "");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Glob
            .execute(
                &context,
                serde_json::json!({ "pattern": "*.rs", "path": "src" }),
            )
            .unwrap()
            .body;

        // Spec §8's normative "paths are display_path, cwd-relative" convention — a model that
        // feeds this result to `read` needs "src/a.rs", not the walker-root-relative "a.rs"
        // (whole-branch review item I-1).
        assert_eq!(out, "src/a.rs\n[1 matches]");
    }

    #[test]
    fn invalid_pattern_is_invalid_args() {
        let dir = TempDir::new("glob-invalid-pattern");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Glob
            .execute(&context, serde_json::json!({ "pattern": "{a,b}.rs" }))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(err.message().contains("brace expansion"));
    }

    #[test]
    fn two_consecutive_runs_produce_byte_identical_output() {
        let dir = TempDir::new("glob-determinism");
        dir.write("src/a.rs", "");
        dir.write("src/b.rs", "");
        dir.write("src/sub/c.rs", "");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let first = Glob
            .execute(&context, serde_json::json!({ "pattern": "src/**/*.rs" }))
            .unwrap();
        let second = Glob
            .execute(&context, serde_json::json!({ "pattern": "src/**/*.rs" }))
            .unwrap();

        assert_eq!(first, second);
    }

    #[test]
    fn unreadable_root_is_a_failure_naming_the_root() {
        let dir = TempDir::new("glob-unreadable-root");
        let local = crate::ops::local::LocalFsOperations;
        let failing = FailingFs::new(
            &local,
            FailOn::ReadDir(
                dir.path().to_path_buf(),
                std::io::ErrorKind::PermissionDenied,
            ),
        );
        let context = ctx(dir.path(), &failing);

        let err = Glob
            .execute(&context, serde_json::json!({ "pattern": "*.rs" }))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::ToolFailure);
        assert!(err.message().contains("."));
    }

    #[test]
    fn unreadable_subdirectory_is_not_a_failure_but_is_reported_in_a_note() {
        // Mirrors the walker's own test: an unreadable *subdirectory* must not fail the whole
        // call — only an unreadable *root* does (spec §6's fault-injection acceptance case).
        // Whole-branch review item I-2: silently discarding a skipped subdirectory would make
        // the result look complete when it is not, so it must surface in a trailing note.
        let dir = TempDir::new("glob-unreadable-subdir");
        dir.write("a/x.rs", "");
        dir.write("b/y.rs", "");
        let a_path = dir.path().join("a");
        let local = crate::ops::local::LocalFsOperations;
        let failing = FailingFs::new(
            &local,
            FailOn::ReadDir(a_path, std::io::ErrorKind::PermissionDenied),
        );
        let context = ctx(dir.path(), &failing);

        let out = Glob
            .execute(&context, serde_json::json!({ "pattern": "**/*.rs" }))
            .unwrap()
            .body;

        assert_eq!(
            out,
            "b/y.rs\n[1 matches]\n[skipped 1 unreadable directories]"
        );
    }

    #[test]
    fn unreadable_subdirectory_is_reported_even_when_no_files_match() {
        // The same silent-incompleteness hazard as above, but on the no-match path: without the
        // note, "[no files match ...]" reads as an authoritative claim the walk cannot actually
        // back up when a subdirectory could not be read.
        let dir = TempDir::new("glob-unreadable-subdir-no-match");
        dir.write("a/x.rs", "");
        dir.write("b/y.md", "");
        let a_path = dir.path().join("a");
        let local = crate::ops::local::LocalFsOperations;
        let failing = FailingFs::new(
            &local,
            FailOn::ReadDir(a_path, std::io::ErrorKind::PermissionDenied),
        );
        let context = ctx(dir.path(), &failing);

        let out = Glob
            .execute(&context, serde_json::json!({ "pattern": "**/*.rs" }))
            .unwrap()
            .body;

        assert_eq!(
            out,
            "[no files match **/*.rs under .]\n[skipped 1 unreadable directories]"
        );
    }

    #[test]
    fn seam_calls_receive_exactly_resolve_of_cwd_and_path_arg() {
        // Spec §6's path guarantee: the tool hands the seam exactly `resolve(cwd, arg)` as the
        // walk's root. A flat fixture (no subdirectories) keeps this to a single `read_dir`
        // call so the assertion doesn't have to enumerate an entire recursive walk.
        let dir = TempDir::new("glob-path-guarantee");
        dir.write("sub/a.rs", "");
        let recording = RecordingFs::new();
        let context = ctx(dir.path(), &recording);

        Glob.execute(
            &context,
            serde_json::json!({ "pattern": "*.rs", "path": "sub" }),
        )
        .unwrap();

        let expected_root = crate::path::resolve(dir.path(), "sub");
        assert_eq!(
            recording.recorded_calls(),
            vec![("read_dir", expected_root)]
        );
    }

    #[test]
    fn root_above_cwd_sorts_by_displayed_path_not_walker_relative_path() {
        // Closure finding: the comment above `matches.sort()` used to claim mapping to
        // `display_path` "cannot change the relative order... only prepend the same string to
        // both" — over-broad, because when `path` climbs above `cwd` (root is an ancestor of
        // cwd), one match can render relative (still under `cwd`) while another renders
        // absolute (outside `cwd`), which is NOT a uniform prepend. This fixture nests `cwd`
        // two levels under the walk root and picks a filename (`!urgent.txt`) whose leading
        // byte (`!`, 0x21) sorts before the leading `/` (0x2F) of an absolute display path —
        // walker-root-relative order would put "outer/x.txt" (starts `o`) before
        // "work/inner/!urgent.txt" (starts `w`), but the DISPLAYED order is reversed: the
        // relative "!urgent.txt" sorts before the absolute path to "outer/x.txt". Correctness
        // survives because `sort()` runs on the mapped strings, not because the map preserves
        // order.
        let dir = TempDir::new("glob-root-above-cwd");
        let outer = dir.write("outer/x.txt", "");
        dir.write("work/inner/!urgent.txt", "");
        let local = crate::ops::local::LocalFsOperations;
        let cwd = dir.path().join("work/inner");
        let context = ctx(&cwd, &local);

        let out = Glob
            .execute(
                &context,
                serde_json::json!({ "pattern": "**/*.txt", "path": "../.." }),
            )
            .unwrap()
            .body;

        let expected_outer_display = outer.display().to_string();
        assert_eq!(
            out,
            format!("!urgent.txt\n{expected_outer_display}\n[2 matches]"),
            "the relative match must sort before the absolute one, matching displayed-path \
             order rather than walker-root-relative order"
        );
    }

    #[test]
    fn render_call_formats_the_pattern() {
        assert_eq!(
            Glob.render_call(&serde_json::json!({ "pattern": "src/**/*.rs" })),
            "glob src/**/*.rs"
        );
    }

    #[test]
    fn render_call_does_not_panic_on_malformed_args() {
        assert!(!Glob.render_call(&serde_json::json!({})).is_empty());
        assert!(!Glob.render_call(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn render_result_does_not_panic_on_malformed_args() {
        let ok = ResultView::Ok {
            body: "[2 matches]",
        };
        assert_eq!(
            Glob.render_result(&serde_json::Value::Null, ok),
            "[2 matches]"
        );

        let failed = ResultView::Failed {
            class: hephaestus_events::ErrorClass::ToolFailure,
            message: "boom",
        };
        assert_eq!(Glob.render_result(&serde_json::json!({}), failed), "boom");
    }

    #[test]
    fn unknown_argument_is_invalid_args() {
        let dir = TempDir::new("glob-unknown-arg");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Glob
            .execute(
                &context,
                serde_json::json!({ "pattern": "*.rs", "recursive": true }),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(err.message().contains("recursive"));
    }

    #[test]
    fn input_schema_serializes_identically_across_calls() {
        let a = serde_json::to_string(&Glob.input_schema()).unwrap();
        let b = serde_json::to_string(&Glob.input_schema()).unwrap();
        assert_eq!(a, b);
    }
}
