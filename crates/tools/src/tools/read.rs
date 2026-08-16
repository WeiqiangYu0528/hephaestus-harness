//! `read` (spec §8.1): line-numbered paging over a text file.

use serde::Deserialize;

use crate::ops::FileKind;
use crate::path::{display_path, resolve};
use crate::schema;
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure};

/// `read` (spec §8.1): line-numbered paging over a text file.
pub struct Read;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    offset: Option<u32>,
    limit: Option<u32>,
}

/// Default window. Large enough that almost every source file arrives in one call; small
/// enough that a stray 200k-line log does not have to rely on eviction to stay sane.
const DEFAULT_LIMIT: u32 = 2000;
const DEFAULT_OFFSET: u32 = 1;
/// A NUL in this prefix means "binary"; the same sniff `grep` uses in Task 4.
const BINARY_SNIFF_BYTES: usize = 8 * 1024;

impl Tool for Read {
    fn name(&self) -> &'static str {
        "read"
    }

    fn description(&self) -> &'static str {
        "Read a text file as line-numbered, paged text. Prefer this over `cat`/`head`/`tail` \
         in bash: output is line-numbered so locations can be cited back to `edit`, and paging \
         via offset/limit is a stated contract rather than a silent cap."
    }

    fn input_schema(&self) -> serde_json::Value {
        schema::object(
            &[
                (
                    "path",
                    schema::string(
                        "File to read. Relative paths resolve against the working directory.",
                    ),
                ),
                (
                    "offset",
                    schema::integer("First line to return, 1-based. Defaults to 1.", 1),
                ),
                (
                    "limit",
                    schema::integer("Maximum lines to return. Defaults to 2000.", 1),
                ),
            ],
            &["path"],
        )
    }

    fn prompt_snippet(&self) -> &'static str {
        "read: Returns a file line-numbered, `cat -n` style. A partial read names how to get \
         the rest with offset; don't re-read a file you already have in full."
    }

    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<String, ToolFailure> {
        let args: Args = serde_json::from_value(args)
            .map_err(|e| ToolFailure::invalid_args(format!("read: {e}")))?;

        let offset = args.offset.unwrap_or(DEFAULT_OFFSET);
        let limit = args.limit.unwrap_or(DEFAULT_LIMIT);
        if offset == 0 {
            return Err(ToolFailure::invalid_args("read: offset must be at least 1"));
        }
        if limit == 0 {
            return Err(ToolFailure::invalid_args("read: limit must be at least 1"));
        }

        let resolved = resolve(ctx.cwd, &args.path);
        let display = display_path(&resolved, ctx.cwd);

        let meta = ctx.fs.stat(&resolved).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                ToolFailure::failed(format!("no such file: {display}"))
            } else {
                ToolFailure::failed(format!("{display}: {e}"))
            }
        })?;

        if meta.kind == FileKind::Dir {
            return Err(ToolFailure::failed(format!(
                "{display} is a directory; use glob to list files"
            )));
        }

        let raw = ctx
            .fs
            .read_file(&resolved)
            .map_err(|e| ToolFailure::failed(format!("{display}: {e}")))?;

        if raw.is_empty() {
            return Ok(format!("[file is empty: {display}]"));
        }

        let sniff_len = raw.len().min(BINARY_SNIFF_BYTES);
        if raw[..sniff_len].contains(&0u8) {
            return Err(ToolFailure::failed(format!(
                "{display} looks binary ({} bytes); read only reads text",
                raw.len()
            )));
        }

        let text = String::from_utf8_lossy(&raw).into_owned();
        let has_crlf = text.contains("\r\n");
        let lines: Vec<&str> = text.lines().collect();
        let total = lines.len();

        if (offset as usize) > total {
            return Ok(format!(
                "[file has {total} lines; offset {offset} is past the end]"
            ));
        }

        let start = offset as usize - 1;
        let end = (start + limit as usize).min(total);

        let content_block = lines[start..end]
            .iter()
            .enumerate()
            .map(|(i, line)| format!("{:6}\t{}", start + i + 1, line))
            .collect::<Vec<_>>()
            .join("\n");

        let mut sections = vec![content_block];
        if end < total {
            sections.push(format!(
                "[showing lines {offset}-{end} of {total}; call read with offset={} for more]",
                end + 1
            ));
        }
        if has_crlf {
            sections.push("[file uses CRLF line endings]".to_string());
        }

        Ok(sections.join("\n"))
    }

    fn evicted_body(
        &self,
        args: &serde_json::Value,
        _full: &str,
        _evicted: &crate::preview::Eviction,
        _budget: crate::preview::PreviewBudget,
    ) -> String {
        // Per spec §7: unlike the default head/tail, `read`'s eviction notice deliberately
        // does not name `evicted.path` — the content is already a file, on disk, at the path
        // the model gave us. The useful instruction is "call read again", not "go read the
        // eviction copy".
        let path = args
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("the file");
        let offset = args
            .get("offset")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_OFFSET as u64);
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_LIMIT as u64);
        let next_offset = offset.saturating_add(limit);
        format!(
            "[{path} is already on disk at its own path; this read was too large to show in \
             full — call read again with a smaller limit, or offset={next_offset} to continue \
             past what was requested]"
        )
    }

    fn render_call(&self, args: &serde_json::Value) -> String {
        let path = args
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("<invalid args>");
        let offset = args
            .get("offset")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_OFFSET as u64);
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_LIMIT as u64);
        let end = offset.saturating_add(limit).saturating_sub(1);
        format!("read {path}:{offset}-{end}")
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

/// The first `[...]` note in `body`, if any line is one. Used to summarize a result without
/// re-parsing the full content — the `[...]` convention (spec §8) is a format this crate
/// emits and may therefore read back.
fn first_bracket_note(body: &str) -> Option<String> {
    body.lines()
        .find(|line| line.starts_with('[') && line.ends_with(']'))
        .map(|line| line.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FailOn, FailingFs, TempDir, ctx};

    fn args(v: serde_json::Value) -> serde_json::Value {
        v
    }

    #[test]
    fn whole_short_file_is_numbered_with_no_trailing_note() {
        let dir = TempDir::new("read-whole");
        dir.write("a.txt", "one\ntwo\nthree\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Read
            .execute(&context, args(serde_json::json!({ "path": "a.txt" })))
            .unwrap();

        assert_eq!(out, "     1\tone\n     2\ttwo\n     3\tthree");
    }

    #[test]
    fn offset_and_limit_return_exactly_the_requested_window() {
        let dir = TempDir::new("read-window");
        dir.write("a.txt", "one\ntwo\nthree\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Read
            .execute(
                &context,
                args(serde_json::json!({ "path": "a.txt", "offset": 2, "limit": 1 })),
            )
            .unwrap();

        assert_eq!(
            out,
            "     2\ttwo\n[showing lines 2-2 of 3; call read with offset=3 for more]"
        );
    }

    #[test]
    fn partial_read_names_correct_numbers() {
        let dir = TempDir::new("read-partial");
        dir.write("a.txt", "1\n2\n3\n4\n5\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Read
            .execute(
                &context,
                args(serde_json::json!({ "path": "a.txt", "limit": 3 })),
            )
            .unwrap();

        assert!(out.ends_with("[showing lines 1-3 of 5; call read with offset=4 for more]"));
    }

    #[test]
    fn empty_file_returns_empty_note() {
        let dir = TempDir::new("read-empty");
        dir.write("a.txt", "");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Read
            .execute(&context, args(serde_json::json!({ "path": "a.txt" })))
            .unwrap();

        assert_eq!(out, "[file is empty: a.txt]");
    }

    #[test]
    fn offset_past_eof_is_ok_with_a_note() {
        let dir = TempDir::new("read-past-eof");
        dir.write("a.txt", "1\n2\n3\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Read
            .execute(
                &context,
                args(serde_json::json!({ "path": "a.txt", "offset": 500 })),
            )
            .unwrap();

        assert_eq!(out, "[file has 3 lines; offset 500 is past the end]");
    }

    #[test]
    fn directory_is_an_error_naming_glob() {
        let dir = TempDir::new("read-dir");
        dir.write("sub/placeholder.txt", "x");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Read
            .execute(&context, args(serde_json::json!({ "path": "sub" })))
            .unwrap_err();

        assert!(err.message().contains("glob"));
    }

    #[test]
    fn missing_file_names_the_path() {
        let dir = TempDir::new("read-missing");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Read
            .execute(&context, args(serde_json::json!({ "path": "nope.txt" })))
            .unwrap_err();

        assert!(err.message().contains("nope.txt"));
    }

    #[test]
    fn crlf_file_has_no_cr_in_body_and_ends_with_a_note() {
        let dir = TempDir::new("read-crlf");
        dir.write("a.txt", "one\r\ntwo\r\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Read
            .execute(&context, args(serde_json::json!({ "path": "a.txt" })))
            .unwrap();

        assert!(!out.contains('\r'));
        assert!(out.ends_with("[file uses CRLF line endings]"));
    }

    #[test]
    fn nul_byte_is_an_error() {
        let dir = TempDir::new("read-binary");
        // A NUL byte is valid UTF-8 (U+0000), so it fits in a `&str` fixture without
        // reaching for raw `std::fs` here (Global Constraint 4).
        dir.write("a.bin", "a\0b");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Read
            .execute(&context, args(serde_json::json!({ "path": "a.bin" })))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::ToolFailure);
    }

    #[test]
    fn unknown_argument_is_named_in_the_error() {
        let dir = TempDir::new("read-unknown-arg");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Read
            .execute(
                &context,
                args(serde_json::json!({ "path": "a", "limit": 1, "lines": 2 })),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(err.message().contains("lines"));
    }

    #[test]
    fn wrong_type_is_invalid_args() {
        let dir = TempDir::new("read-wrong-type");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Read
            .execute(&context, args(serde_json::json!({ "path": 42 })))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
    }

    #[test]
    fn read_file_failure_reaches_the_model_naming_the_path() {
        let dir = TempDir::new("read-fault-injection");
        let path = dir.write("a.txt", "content\n");
        let local = crate::ops::local::LocalFsOperations;
        let failing = FailingFs::new(
            &local,
            FailOn::ReadFile(path, std::io::ErrorKind::PermissionDenied),
        );
        let context = ctx(dir.path(), &failing);

        let err = Read
            .execute(&context, args(serde_json::json!({ "path": "a.txt" })))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::ToolFailure);
        assert!(err.message().contains("a.txt"));
    }

    #[test]
    fn evicted_body_names_path_and_offset_but_not_evicted_path() {
        let evicted = crate::preview::Eviction {
            path: ".hephaestus/out/deadbeef.txt".to_string(),
            bytes: 1000,
            tokens: 100,
        };
        let budget = crate::preview::PreviewBudget {
            head_lines: 5,
            tail_lines: 5,
            max_bytes: 1000,
        };

        let body = Read.evicted_body(
            &serde_json::json!({ "path": "src/lib.rs", "offset": 1, "limit": 2000 }),
            "irrelevant full body",
            &evicted,
            budget,
        );

        assert!(body.contains("src/lib.rs"));
        assert!(body.contains("offset"));
        assert!(!body.contains(&evicted.path));
    }

    #[test]
    fn render_call_formats_the_line_range() {
        let out =
            Read.render_call(&serde_json::json!({ "path": "a.rs", "offset": 10, "limit": 5 }));
        assert_eq!(out, "read a.rs:10-14");
    }

    #[test]
    fn render_call_does_not_panic_on_malformed_args() {
        assert!(!Read.render_call(&serde_json::json!({})).is_empty());
        assert!(!Read.render_call(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn render_result_does_not_panic_on_malformed_args() {
        let ok = ResultView::Ok {
            body: "[some note]",
        };
        assert_eq!(
            Read.render_result(&serde_json::Value::Null, ok),
            "[some note]"
        );

        let failed = ResultView::Failed {
            class: hephaestus_events::ErrorClass::ToolFailure,
            message: "boom",
        };
        assert_eq!(Read.render_result(&serde_json::json!({}), failed), "boom");
    }

    #[test]
    fn input_schema_serializes_identically_across_calls() {
        let a = serde_json::to_string(&Read.input_schema()).unwrap();
        let b = serde_json::to_string(&Read.input_schema()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn schema_descriptions_name_the_defaults() {
        let schema = Read.input_schema();
        let offset_desc = schema["properties"]["offset"]["description"]
            .as_str()
            .unwrap();
        let limit_desc = schema["properties"]["limit"]["description"]
            .as_str()
            .unwrap();
        assert!(offset_desc.contains('1'));
        assert!(limit_desc.contains("2000"));
    }
}
