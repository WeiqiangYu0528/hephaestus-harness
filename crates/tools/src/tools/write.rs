//! `write` (spec §8.2): create or replace a whole file.

use serde::Deserialize;

use crate::path::{display_path, resolve};
use crate::preview::human_bytes;
use crate::schema;
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure, ToolOutput};

/// `write` (spec §8.2): create or replace a whole file.
pub struct Write;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    content: String,
}

impl Tool for Write {
    fn name(&self) -> &'static str {
        "write"
    }

    fn description(&self) -> &'static str {
        "Create or replace a whole file. There is no append mode and no partial write — use \
         `edit` to change part of an existing file. Missing parent directories are created \
         automatically."
    }

    fn input_schema(&self) -> serde_json::Value {
        schema::object(
            &[
                (
                    "path",
                    schema::string(
                        "File to write. Relative paths resolve against the working directory.",
                    ),
                ),
                (
                    "content",
                    schema::string(
                        "Complete new contents of the file. Replaces the file entirely.",
                    ),
                ),
            ],
            &["path", "content"],
        )
    }

    fn prompt_snippet(&self) -> &'static str {
        "write: Creates or replaces an entire file; there is no append or partial-write mode. \
         Use edit instead when only part of an existing file needs to change — write throws \
         away anything not repeated in content."
    }

    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolFailure> {
        let args: Args = serde_json::from_value(args)
            .map_err(|e| ToolFailure::invalid_args(format!("write: {e}")))?;

        let resolved = resolve(ctx.cwd, &args.path);
        let display = display_path(&resolved, ctx.cwd);

        // Read first so a pre-existing file's line count is available for the "overwrote"
        // note, and so an existing directory is rejected before anything is created or
        // written. `NotFound` here means "this is a new file", not an error.
        let previous_lines = match ctx.fs.read_file(&resolved) {
            Ok(raw) => Some(count_lines(&String::from_utf8_lossy(&raw))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) if e.kind() == std::io::ErrorKind::IsADirectory => {
                return Err(ToolFailure::failed(format!("{display} is a directory")));
            }
            Err(e) => return Err(ToolFailure::failed(format!("{display}: {e}"))),
        };

        let parent = resolved
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        ctx.fs
            .create_dir_all(parent)
            .map_err(|e| ToolFailure::failed(format!("{display}: {e}")))?;

        ctx.fs
            .write_file_atomic(&resolved, args.content.as_bytes())
            .map_err(|e| ToolFailure::failed(format!("{display}: {e}")))?;

        let new_lines = count_lines(&args.content);
        Ok(ToolOutput::plain(match previous_lines {
            Some(old) => format!("[overwrote {display}: was {old} lines, now {new_lines}]"),
            None => format!(
                "[wrote {display}: {new_lines} lines, {}]",
                human_bytes(args.content.len() as u64)
            ),
        }))
    }

    fn render_call(&self, args: &serde_json::Value) -> String {
        let path = args
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("<invalid args>");
        format!("write {path}")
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

/// Lines in `s`, the same count regardless of a trailing newline (`"a\nb\n"` and `"a\nb"` both
/// count 2), matching `str::lines`'s logical notion of a line.
fn count_lines(s: &str) -> usize {
    s.lines().count()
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
    fn creates_a_new_file_with_exact_bytes_and_reports_it() {
        let dir = TempDir::new("write-new");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Write
            .execute(
                &context,
                serde_json::json!({ "path": "a.rs", "content": "one\ntwo\nthree" }),
            )
            .unwrap()
            .body;

        assert_eq!(out, "[wrote a.rs: 3 lines, 13 bytes]");
        assert_eq!(
            local.read_file(&dir.path().join("a.rs")).unwrap(),
            b"one\ntwo\nthree"
        );
    }

    #[test]
    fn overwriting_reports_before_and_after_line_counts() {
        let dir = TempDir::new("write-overwrite");
        let content: String = (1..=30)
            .map(|n| format!("line{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        dir.write("a.rs", &content);
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let new_content: String = (1..=3)
            .map(|n| format!("line{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let out = Write
            .execute(
                &context,
                serde_json::json!({ "path": "a.rs", "content": new_content }),
            )
            .unwrap()
            .body;

        assert_eq!(out, "[overwrote a.rs: was 30 lines, now 3]");
    }

    #[test]
    fn missing_parent_directories_are_created() {
        let dir = TempDir::new("write-missing-parents");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        Write
            .execute(
                &context,
                serde_json::json!({ "path": "a/b/c.txt", "content": "x" }),
            )
            .unwrap();

        assert_eq!(
            local.read_file(&dir.path().join("a/b/c.txt")).unwrap(),
            b"x"
        );
    }

    #[test]
    fn existing_directory_target_is_an_error() {
        let dir = TempDir::new("write-target-is-dir");
        dir.write("sub/placeholder.txt", "x");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Write
            .execute(
                &context,
                serde_json::json!({ "path": "sub", "content": "x" }),
            )
            .unwrap_err();

        assert!(err.message().contains("directory"));
    }

    #[test]
    fn empty_content_succeeds_with_zero_lines() {
        let dir = TempDir::new("write-empty-content");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Write
            .execute(
                &context,
                serde_json::json!({ "path": "a.txt", "content": "" }),
            )
            .unwrap()
            .body;

        assert_eq!(out, "[wrote a.txt: 0 lines, 0 bytes]");
    }

    #[test]
    fn existing_0755_file_keeps_its_mode() {
        // `FsOperations::stat` reports only length and kind, not permission bits — mode isn't
        // part of the seam's vocabulary — so this regression test needs raw `std::fs` to read
        // back the mode `Write` (through `write_file_atomic`) preserved. It does not perform
        // any I/O itself; it only inspects the effect of the tool call above it, the same way
        // `ops::local`'s own tests do for the same reason.
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("write-mode-preserved");
        let path = dir.write("script.sh", "#!/bin/sh\necho old\n");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        Write
            .execute(
                &context,
                serde_json::json!({ "path": "script.sh", "content": "#!/bin/sh\necho new\n" }),
            )
            .unwrap();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    #[test]
    fn write_failure_reaches_the_model_naming_the_path() {
        let dir = TempDir::new("write-fault-injection");
        let target = dir.path().join("a.txt");
        let local = crate::ops::local::LocalFsOperations;
        let failing = FailingFs::new(
            &local,
            FailOn::Write(target, std::io::ErrorKind::PermissionDenied),
        );
        let context = ctx(dir.path(), &failing);

        let err = Write
            .execute(
                &context,
                serde_json::json!({ "path": "a.txt", "content": "x" }),
            )
            .unwrap_err();

        assert!(err.message().contains("a.txt"));
    }

    #[test]
    fn unknown_argument_is_invalid_args() {
        let dir = TempDir::new("write-unknown-arg");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Write
            .execute(
                &context,
                serde_json::json!({ "path": "a.txt", "content": "x", "mode": "append" }),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(err.message().contains("mode"));
    }

    #[test]
    fn seam_calls_receive_exactly_resolve_of_cwd_and_arg() {
        // Spec §6's path guarantee: the tool hands the seam exactly `resolve(cwd, arg)` for
        // every call — the target path for the read-before-write probe, the parent for
        // `create_dir_all`, and the target path again for the atomic write.
        let dir = TempDir::new("write-path-guarantee");
        let recording = RecordingFs::new();
        let context = ctx(dir.path(), &recording);

        Write
            .execute(
                &context,
                serde_json::json!({ "path": "sub/a.txt", "content": "hi" }),
            )
            .unwrap();

        let target = crate::path::resolve(dir.path(), "sub/a.txt");
        let parent = target.parent().unwrap().to_path_buf();
        assert_eq!(
            recording.recorded_calls(),
            vec![
                ("read_file", target.clone()),
                ("create_dir_all", parent),
                ("write_file_atomic", target),
            ]
        );
    }

    #[test]
    fn render_call_formats_the_path() {
        assert_eq!(
            Write.render_call(&serde_json::json!({ "path": "a.rs", "content": "x" })),
            "write a.rs"
        );
    }

    #[test]
    fn render_call_does_not_panic_on_malformed_args() {
        assert!(!Write.render_call(&serde_json::json!({})).is_empty());
        assert!(!Write.render_call(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn render_result_lifts_the_leading_note() {
        let ok = ResultView::Ok {
            body: "[wrote a.rs: 3 lines, 24 bytes]",
        };
        assert_eq!(
            Write.render_result(&serde_json::json!({}), ok),
            "[wrote a.rs: 3 lines, 24 bytes]"
        );

        let failed = ResultView::Failed {
            class: hephaestus_events::ErrorClass::ToolFailure,
            message: "boom",
        };
        assert_eq!(
            Write.render_result(&serde_json::Value::Null, failed),
            "boom"
        );
    }
}
