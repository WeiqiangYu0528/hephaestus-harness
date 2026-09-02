//! `memory` (docs/design/memory.md §4): one curated `MEMORY.md` per project, edited through
//! `add`/`replace`/`remove` — hermes' shape (§4.3), never append-only, never whole-file
//! rewrite. **Not yet registered in [`crate::catalog`]**: memory-plan.md Task 7 is the one that
//! appends `Memory` to `catalog()`, the one file this task does not touch, so the catalog
//! snapshot test does not move until that task runs (mirrors `todo.rs`'s own note about its own
//! landing).
//!
//! **No `path` parameter, ever** (memory.md §4.6, Global Constraint 16). The target is derived
//! entirely from `ctx.cwd`: `<project_root(ctx.cwd)>/.hephaestus/MEMORY.md`, where
//! `project_root` is [`crate::roots::project_root`] — the same `.git`-ancestor walk the
//! instruction chain uses (memory.md §3.2, §9.1). No model-authored string reaches a path.
//!
//! **Every filesystem touch is `ctx.fs`** (`FsOperations`; Global Constraint 5) — `read_file`,
//! `create_dir_all`, `write_file_atomic`. The file is re-read on every call; nothing is cached
//! between calls (memory.md §3.4). Decode is **strict** UTF-8 — `String::from_utf8`, never
//! `from_utf8_lossy` — because memory is written, not merely read, and a lossy decode followed
//! by a write would silently destroy bytes the human's own editor put there (memory.md §4.5's
//! asymmetry with instructions, which *are* read lossily). **The file is never written on any
//! failure path**: every op below returns the *proposed* new content as a `Result`, and
//! `execute` only reaches `create_dir_all`/`write_file_atomic` once every fallible step —
//! parsing, the uniqueness check, the byte/entry caps — has already succeeded (Global
//! Constraint 17: a write that cannot be done correctly is a `ToolFailure`, never a silent
//! partial success).
//!
//! ## Entry shape (memory.md §4.3, §10's worked example)
//!
//! The file is plain Markdown. An **entry** is one top-level bullet line — a line whose first
//! two bytes are `"- "` — and a **section** is a `"## <name>"` heading line. `add` either
//! appends a new bullet at the very end of the file (no `section`) or files it under a named
//! section, creating the heading at the end of the file if absent and appending under the
//! existing one otherwise (memory.md §4.3's exact words: "created at the end if absent").
//! `replace`/`remove` anchor on a unique substring anywhere in the raw file text — the same
//! mental model `edit` already uses (memory.md §4.3: "the model needs no new mental model") —
//! not on a whole line, so a `replace` may correct one clause of a longer entry without
//! restating the rest. `remove` additionally drops a bullet line left with nothing but its own
//! `"-"` marker once the matched text is gone, so removing an entire entry does not leave a
//! dangling empty bullet behind to be miscounted as one.
//!
use std::path::Path;

use serde::Deserialize;

use crate::roots::project_root;
use crate::schema;
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure, ToolOutput};

/// `memory` (memory.md §4.1): a zero-field unit struct, like the crate's other tools
/// (`crates/tools/src/catalog.rs`: "every tool struct here is a zero-field unit type").
pub struct Memory;

// ---- Provenance (Global Constraint 8) ------------------------------------------------------
//
// `tools` may not depend on `core`, so these two constants are declared here rather than
// imported from `core::config` — the same duplicated-pair pattern `core::config` already
// established for `MAX_INSTRUCTION_DEPTH` (memory-plan.md Task 3). Both comments below are
// copied **verbatim** from memory.md §4.5, and a sibling task adds the equality test in
// `core::config` that pins this copy against the original (memory-plan.md Task 3's own text:
// "a compile-time-visible link in the one direction the boundary map allows"). This module's
// own `every_const_has_a_provenance_comment` test (below) is the local half of that discipline,
// ported from `todo.rs`'s identical mechanism.

/// Cap on the memory file's total size, in bytes (memory.md §4.5).
///
/// PROVENANCE: claude-code's `MEMORY.md` cap, the same 25 KB as its `CLAUDE.md` limit. Also
/// declared as `core::config::MAX_MEMORY_BYTES`; a test in that module asserts the two are
/// equal.
pub const MAX_MEMORY_BYTES: usize = 25_000;

/// Cap on the number of top-level bullet entries the memory file may hold (memory.md §4.5).
///
/// PROVENANCE: claude-code's 200-line cap, read as entries because this file's unit is a
/// bullet. Also declared as `core::config::MAX_MEMORY_ENTRIES`; a test in that module asserts
/// the two are equal.
pub const MAX_MEMORY_ENTRIES: usize = 200;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    op: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    find: Option<String>,
    #[serde(default)]
    section: Option<String>,
}

impl Tool for Memory {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn description(&self) -> &'static str {
        "Edit the project's persistent memory file. Three operations: add a new entry \
         (optionally filed under a section heading), replace the unique text matched by find \
         with new text, or remove the unique text matched by find. find must match exactly \
         once in the current file. Takes no path — the file is always this project's own \
         MEMORY.md. A write lands on disk immediately but is not visible in this conversation; \
         it will be in context starting the next session."
    }

    fn input_schema(&self) -> serde_json::Value {
        schema::object(
            &[
                (
                    "op",
                    schema::string_enum(
                        "Which operation to perform.",
                        &["add", "replace", "remove"],
                    ),
                ),
                (
                    "text",
                    schema::string(
                        "The entry's text. Required for add and replace; ignored otherwise. \
                         For add, do not include the leading \"- \" — it is added \
                         automatically. For replace, the text that takes the place of the \
                         unique match found by find. Default: not applicable to remove.",
                    ),
                ),
                (
                    "find",
                    schema::string(
                        "A substring that must match exactly once in the current memory file. \
                         Required for replace and remove; ignored otherwise. Default: not \
                         applicable to add.",
                    ),
                ),
                (
                    "section",
                    schema::string(
                        "Heading to file a new entry under. Only meaningful for add; ignored \
                         otherwise. Created at the end of the file if it does not already \
                         exist; if it does, the entry is appended under it. Default: no \
                         section — the entry is appended at the end of the file.",
                    ),
                ),
            ],
            &["op"],
        )
    }

    fn prompt_snippet(&self) -> &'static str {
        "memory: Edit this project's persistent MEMORY.md with three operations — add (a new \
         entry, optionally filed under a section heading), replace (swap the unique text \
         matched by find for new text), and remove (delete the unique text matched by find). \
         find must match exactly once, or the call fails naming how many times it matched. The \
         file holds a bounded number of entries; once it is full, add fails until you \
         consolidate existing ones. A write lands on disk immediately, but this conversation \
         keeps its session-start snapshot — the change will be in your context starting your \
         next session, not this one."
    }

    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolFailure> {
        let args: Args = serde_json::from_value(args)
            .map_err(|e| ToolFailure::invalid_args(format!("memory: {e}")))?;

        let root = project_root(ctx.fs, ctx.cwd);
        let memory_path = root.join(".hephaestus").join("MEMORY.md");

        // Strict UTF-8 (memory.md §4.5's asymmetry with instructions): a decode failure is a
        // `ToolFailure`, never a lossy read that would then be written back corrupted. A
        // missing file is an absence, not a failure — `add` creates it below; `replace`/
        // `remove` fail on the uniqueness rule against an empty string, having found zero
        // matches, which needs no special case here.
        let existing = match ctx.fs.read_file(&memory_path) {
            Ok(bytes) => String::from_utf8(bytes).map_err(|_| {
                ToolFailure::failed(format!(
                    "{}: not valid UTF-8 — refusing to read it lossily and write it back",
                    memory_path.display()
                ))
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                return Err(ToolFailure::failed(format!(
                    "{}: {e}",
                    memory_path.display()
                )));
            }
        };

        let new_content = match args.op.as_str() {
            "add" => {
                let text = args.text.as_deref().ok_or_else(|| {
                    ToolFailure::invalid_args("memory: \"text\" is required for op \"add\"")
                })?;
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return Err(ToolFailure::invalid_args(
                        "memory: \"text\" must not be empty after trimming",
                    ));
                }
                apply_add(&existing, trimmed, args.section.as_deref())
            }
            "replace" => {
                let text = args.text.as_deref().ok_or_else(|| {
                    ToolFailure::invalid_args("memory: \"text\" is required for op \"replace\"")
                })?;
                let find = args.find.as_deref().ok_or_else(|| {
                    ToolFailure::invalid_args("memory: \"find\" is required for op \"replace\"")
                })?;
                apply_replace(&existing, find, text)?
            }
            "remove" => {
                let find = args.find.as_deref().ok_or_else(|| {
                    ToolFailure::invalid_args("memory: \"find\" is required for op \"remove\"")
                })?;
                apply_remove(&existing, find)?
            }
            other => {
                return Err(ToolFailure::invalid_args(format!(
                    "memory: op {other:?} is not one of \"add\", \"replace\", \"remove\""
                )));
            }
        };

        // §4.5: an over-cap write fails outright — never truncated, never silently accepted.
        // Checked for every op, not only `add`, so a `replace` that grows the file past the cap
        // is refused by the same rule rather than by accident.
        let byte_len = new_content.len();
        if byte_len > MAX_MEMORY_BYTES {
            return Err(ToolFailure::failed(format!(
                "memory: this change would make the file {byte_len} bytes, over the \
                 {MAX_MEMORY_BYTES}-byte limit — consolidate existing entries first"
            )));
        }
        let entry_count = count_entries(&new_content);
        if entry_count > MAX_MEMORY_ENTRIES {
            return Err(ToolFailure::failed(format!(
                "memory: this change would make the file {entry_count} entries, over the \
                 {MAX_MEMORY_ENTRIES}-entry limit — consolidate existing entries first"
            )));
        }

        let parent = memory_path.parent().unwrap_or_else(|| Path::new("."));
        ctx.fs
            .create_dir_all(parent)
            .map_err(|e| ToolFailure::failed(format!("{}: {e}", parent.display())))?;
        ctx.fs
            .write_file_atomic(&memory_path, new_content.as_bytes())
            .map_err(|e| ToolFailure::failed(format!("{}: {e}", memory_path.display())))?;

        // memory.md §6.2: `render_result` naming the absolute path is this design's entire
        // discoverability story, so it is stated once here and both `Ok` render paths below
        // (the direct call and `render_result`) simply echo this body back verbatim.
        let verb_note = match args.op.as_str() {
            "add" => match args.section.as_deref() {
                Some(section) => format!("Added 1 entry under \"{section}\"."),
                None => "Added 1 entry.".to_string(),
            },
            "replace" => "Replaced the matched entry.".to_string(),
            "remove" => "Removed the matched entry.".to_string(),
            _ => unreachable!("op was already validated above"),
        };

        Ok(ToolOutput::plain(format!(
            "{verb_note} Memory is now {entry_count} entries, {byte_len} bytes, at {}. It will \
             be in your context from your next session.",
            memory_path.display()
        )))
    }

    fn render_call(&self, args: &serde_json::Value) -> String {
        let op = args
            .get("op")
            .and_then(|v| v.as_str())
            .unwrap_or("<invalid args>");
        format!("memory {op}")
    }

    fn render_result(&self, _args: &serde_json::Value, result: ResultView<'_>) -> String {
        match result {
            ResultView::Ok { body } => body.to_string(),
            ResultView::Failed { message, .. } => message.to_string(),
            ResultView::Synthetic { message, .. } => message.to_string(),
            ResultView::Evicted { body, .. } => body.to_string(),
        }
    }
}

/// Entries in `content`: lines whose first two bytes are `"- "` — a top-level bullet, no
/// leading whitespace (memory.md §4.3's worked example, §10). Used both to render the count in
/// the tool's result and to enforce `MAX_MEMORY_ENTRIES`.
fn count_entries(content: &str) -> usize {
    content
        .lines()
        .filter(|line| line.starts_with("- "))
        .count()
}

/// `add`: append `text` as a new bullet, either at the end of the file or filed under
/// `section` (memory.md §4.3).
fn apply_add(content: &str, text: &str, section: Option<&str>) -> String {
    let bullet = format!("- {text}");
    match section {
        None => append_top_level(content, &bullet),
        Some(name) => add_under_section(content, name, &bullet),
    }
}

/// Appends `bullet` as the file's new last line, creating the file if `content` is empty.
fn append_top_level(content: &str, bullet: &str) -> String {
    if content.trim().is_empty() {
        format!("{bullet}\n")
    } else {
        let mut out = content.trim_end_matches('\n').to_string();
        out.push('\n');
        out.push_str(bullet);
        out.push('\n');
        out
    }
}

/// `## {name}` — the exact heading line `add`'s `section` argument produces and looks for.
fn section_heading(name: &str) -> String {
    format!("## {name}")
}

/// Files `bullet` under the `## {name}` section: appended at the end of that section's block
/// (immediately before the next heading, or the end of the file) when the heading already
/// exists; otherwise the heading is created at the end of the file and `bullet` follows it
/// (memory.md §4.3: "created at the end if absent").
fn add_under_section(content: &str, name: &str, bullet: &str) -> String {
    let heading = section_heading(name);
    let mut lines: Vec<&str> = content.lines().collect();

    if let Some(heading_idx) = lines.iter().position(|line| line.trim_end() == heading) {
        let mut insert_at = lines.len();
        for (offset, line) in lines.iter().enumerate().skip(heading_idx + 1) {
            if line.starts_with("## ") {
                insert_at = offset;
                break;
            }
        }
        // Insert immediately after the section's last non-blank line, not after any trailing
        // blank lines that precede the next heading (or the end of the file) — otherwise a
        // second `add` under the same section would grow a gap instead of a contiguous list.
        while insert_at > heading_idx + 1 && lines[insert_at - 1].trim().is_empty() {
            insert_at -= 1;
        }
        lines.insert(insert_at, bullet);
        let mut out = lines.join("\n");
        out.push('\n');
        out
    } else {
        let mut out = content.trim_end_matches('\n').to_string();
        if !out.is_empty() {
            out.push('\n');
            out.push('\n');
        }
        out.push_str(&heading);
        out.push('\n');
        out.push_str(bullet);
        out.push('\n');
        out
    }
}

/// How many times `find` occurs in `content`. Non-overlapping, `str::matches`' own rule —
/// identical to how `edit` already counts an anchor's occurrences, so a model that has used
/// `edit` needs no new mental model for `memory`'s `find` (memory.md §4.3).
fn find_count(content: &str, find: &str) -> usize {
    if find.is_empty() {
        return 0;
    }
    content.matches(find).count()
}

/// `replace`: `find` must match exactly once; the matched substring becomes `text`. Anchored,
/// not whole-line — a caller may correct one clause of a longer entry without restating the
/// rest.
fn apply_replace(content: &str, find: &str, text: &str) -> Result<String, ToolFailure> {
    let count = find_count(content, find);
    if count != 1 {
        return Err(ToolFailure::invalid_args(format!(
            "memory: \"find\" matched {count} time(s); replace requires exactly one match"
        )));
    }
    Ok(content.replacen(find, text, 1))
}

/// `remove`: `find` must match exactly once; the matched substring is deleted. A bullet line
/// left holding nothing but its own `"-"` marker once the match is gone is dropped entirely, so
/// removing a whole entry does not leave a dangling empty bullet for [`count_entries`] to
/// miscount.
fn apply_remove(content: &str, find: &str) -> Result<String, ToolFailure> {
    let count = find_count(content, find);
    if count != 1 {
        return Err(ToolFailure::invalid_args(format!(
            "memory: \"find\" matched {count} time(s); remove requires exactly one match"
        )));
    }
    let removed = content.replacen(find, "", 1);
    Ok(drop_empty_bullet_lines(&removed))
}

/// Drops any line whose only content, once trailing whitespace is ignored, is the bare bullet
/// marker `"-"` — the artifact `apply_remove` can leave behind when the removed substring was
/// an entry's entire text.
fn drop_empty_bullet_lines(content: &str) -> String {
    let mut out = String::new();
    for line in content.lines() {
        if line.trim_end() == "-" {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::FsOperations;
    use crate::testutil::{FailOn, FailingFs, TempDir, ctx};

    fn read_to_string(fs: &dyn FsOperations, path: &Path) -> String {
        String::from_utf8(fs.read_file(path).unwrap()).unwrap()
    }

    // ---- add: creation, no section ----

    #[test]
    fn add_creates_hephaestus_dir_and_file_when_neither_exists() {
        let dir = TempDir::new("memory-add-creates");
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Memory
            .execute(
                &context,
                serde_json::json!({ "op": "add", "text": "first note" }),
            )
            .unwrap()
            .body;

        assert!(out.contains("Added 1 entry."), "{out}");
        assert!(
            out.contains("1 entries") || out.contains("1 entries,"),
            "{out}"
        );
        let path = dir.path().join(".hephaestus/MEMORY.md");
        assert_eq!(read_to_string(&local, &path), "- first note\n");
        assert!(out.contains(&path.display().to_string()), "{out}");
    }

    #[test]
    fn add_appends_to_an_existing_flat_list() {
        let dir = TempDir::new("memory-add-appends");
        dir.write(".hephaestus/MEMORY.md", "- one\n- two\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        Memory
            .execute(
                &context,
                serde_json::json!({ "op": "add", "text": "three" }),
            )
            .unwrap();

        let path = dir.path().join(".hephaestus/MEMORY.md");
        assert_eq!(read_to_string(&local, &path), "- one\n- two\n- three\n");
    }

    // ---- add: section handling ----

    #[test]
    fn add_with_a_section_creates_the_heading_when_absent() {
        let dir = TempDir::new("memory-add-section-new");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Memory
            .execute(
                &context,
                serde_json::json!({ "op": "add", "text": "note one", "section": "Build" }),
            )
            .unwrap()
            .body;

        assert!(out.contains("Added 1 entry under \"Build\"."), "{out}");
        let path = dir.path().join(".hephaestus/MEMORY.md");
        assert_eq!(read_to_string(&local, &path), "## Build\n- note one\n");
    }

    #[test]
    fn add_with_a_section_appends_under_it_when_already_present() {
        let dir = TempDir::new("memory-add-section-existing");
        dir.write(
            ".hephaestus/MEMORY.md",
            "## Build\n- note one\n\n## Testing\n- other\n",
        );
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        Memory
            .execute(
                &context,
                serde_json::json!({ "op": "add", "text": "note two", "section": "Build" }),
            )
            .unwrap();

        let path = dir.path().join(".hephaestus/MEMORY.md");
        assert_eq!(
            read_to_string(&local, &path),
            "## Build\n- note one\n- note two\n\n## Testing\n- other\n"
        );
    }

    #[test]
    fn add_empty_text_after_trimming_is_invalid_args() {
        let dir = TempDir::new("memory-add-empty-text");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Memory
            .execute(&context, serde_json::json!({ "op": "add", "text": "   " }))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
    }

    // ---- replace ----

    #[test]
    fn replace_swaps_the_unique_match() {
        let dir = TempDir::new("memory-replace-ok");
        dir.write(".hephaestus/MEMORY.md", "- the build needs npm install\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        Memory
            .execute(
                &context,
                serde_json::json!({
                    "op": "replace",
                    "find": "npm install",
                    "text": "npm ci"
                }),
            )
            .unwrap();

        let path = dir.path().join(".hephaestus/MEMORY.md");
        assert_eq!(read_to_string(&local, &path), "- the build needs npm ci\n");
    }

    #[test]
    fn replace_find_matching_zero_times_is_invalid_args_naming_the_count() {
        let dir = TempDir::new("memory-replace-zero");
        dir.write(".hephaestus/MEMORY.md", "- one entry\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Memory
            .execute(
                &context,
                serde_json::json!({ "op": "replace", "find": "nowhere", "text": "x" }),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(err.message().contains('0'), "{}", err.message());
    }

    #[test]
    fn replace_find_matching_two_times_fails_and_leaves_the_file_byte_identical() {
        let dir = TempDir::new("memory-replace-two");
        dir.write(".hephaestus/MEMORY.md", "- one dup\n- two dup\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);
        let path = dir.path().join(".hephaestus/MEMORY.md");

        let before = read_to_string(&local, &path);
        let err = Memory
            .execute(
                &context,
                serde_json::json!({ "op": "replace", "find": "dup", "text": "x" }),
            )
            .unwrap_err();
        let after = read_to_string(&local, &path);

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(err.message().contains('2'), "{}", err.message());
        assert_eq!(
            before, after,
            "the file must be byte-identical after a failed replace"
        );
    }

    #[test]
    fn replace_missing_find_is_invalid_args() {
        let dir = TempDir::new("memory-replace-missing-find");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Memory
            .execute(
                &context,
                serde_json::json!({ "op": "replace", "text": "x" }),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
    }

    // ---- remove ----

    #[test]
    fn remove_deletes_the_unique_match_and_drops_the_empty_bullet() {
        let dir = TempDir::new("memory-remove-ok");
        dir.write(".hephaestus/MEMORY.md", "- keep me\n- delete me entirely\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        Memory
            .execute(
                &context,
                serde_json::json!({ "op": "remove", "find": "delete me entirely" }),
            )
            .unwrap();

        let path = dir.path().join(".hephaestus/MEMORY.md");
        assert_eq!(read_to_string(&local, &path), "- keep me\n");
    }

    #[test]
    fn remove_find_matching_zero_times_is_invalid_args_naming_the_count() {
        let dir = TempDir::new("memory-remove-zero");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        // No file at all: existing content is "", so a non-empty `find` matches zero times —
        // memory.md §4.5's row: the missing file is not itself the failure, the uniqueness
        // rule is.
        let err = Memory
            .execute(
                &context,
                serde_json::json!({ "op": "remove", "find": "anything" }),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(err.message().contains('0'), "{}", err.message());
    }

    #[test]
    fn remove_find_matching_two_times_is_invalid_args_naming_the_count() {
        let dir = TempDir::new("memory-remove-two");
        dir.write(".hephaestus/MEMORY.md", "- dup one\n- dup two\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Memory
            .execute(
                &context,
                serde_json::json!({ "op": "remove", "find": "dup" }),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(err.message().contains('2'), "{}", err.message());
    }

    // ---- UTF-8 strictness ----

    #[test]
    fn non_utf8_file_fails_and_is_not_rewritten() {
        let dir = TempDir::new("memory-non-utf8");
        let path = dir.path().join(".hephaestus/MEMORY.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, [0x2d, 0x20, 0xff, 0xfe]).unwrap();
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let before = local.read_file(&path).unwrap();
        let err = Memory
            .execute(&context, serde_json::json!({ "op": "add", "text": "x" }))
            .unwrap_err();
        let after = local.read_file(&path).unwrap();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::ToolFailure);
        assert_eq!(before, after, "a non-UTF-8 file must not be rewritten");
    }

    // ---- caps ----

    #[test]
    fn add_over_byte_cap_fails_with_consolidate_message() {
        let dir = TempDir::new("memory-over-byte-cap");
        // Just under the cap, so the existing file alone is legal; the new entry is what tips
        // it over — a stronger proof than starting from an already-over-cap fixture.
        let big = "x".repeat(MAX_MEMORY_BYTES - 10);
        dir.write(".hephaestus/MEMORY.md", &format!("- {big}\n"));
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);
        let path = dir.path().join(".hephaestus/MEMORY.md");

        let before = read_to_string(&local, &path);
        let err = Memory
            .execute(
                &context,
                serde_json::json!({ "op": "add", "text": "one more" }),
            )
            .unwrap_err();
        let after = read_to_string(&local, &path);

        assert_eq!(err.class(), hephaestus_events::ErrorClass::ToolFailure);
        assert!(err.message().contains("consolidate"), "{}", err.message());
        assert_eq!(before, after);
    }

    #[test]
    fn add_at_max_entries_fails_with_consolidate_message() {
        let dir = TempDir::new("memory-over-entry-cap");
        let full = (0..MAX_MEMORY_ENTRIES)
            .map(|n| format!("- entry {n}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        dir.write(".hephaestus/MEMORY.md", &full);
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);
        let path = dir.path().join(".hephaestus/MEMORY.md");

        let before = read_to_string(&local, &path);
        let err = Memory
            .execute(
                &context,
                serde_json::json!({ "op": "add", "text": "one too many" }),
            )
            .unwrap_err();
        let after = read_to_string(&local, &path);

        assert_eq!(err.class(), hephaestus_events::ErrorClass::ToolFailure);
        assert!(err.message().contains("consolidate"), "{}", err.message());
        assert_eq!(before, after);
    }

    // ---- io failure ----

    #[test]
    fn create_dir_all_failure_reaches_the_model() {
        // Exercise the real io-error path by pointing `create_dir_all` at a location that
        // cannot be created: a directory path that runs *through* an existing regular file.
        let dir = TempDir::new("memory-create-dir-fails");
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"not a directory").unwrap();
        let cwd = blocker.join("nested");
        // `roots::project_root` walks upward from `cwd`; since there is no `.git` anywhere, the
        // project root is `cwd` itself, so the memory file resolves under `blocker/nested/`,
        // whose parent path element `blocker` is a regular file — `create_dir_all` must fail.
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(&cwd, &local);

        let err = Memory
            .execute(&context, serde_json::json!({ "op": "add", "text": "x" }))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::ToolFailure);
    }

    #[test]
    fn write_failure_reaches_the_model() {
        let dir = TempDir::new("memory-write-fails");
        std::fs::create_dir_all(dir.path().join(".hephaestus")).unwrap();
        let target = dir.path().join(".hephaestus/MEMORY.md");
        let local = crate::ops::local::LocalFsOperations;
        let failing = FailingFs::new(
            &local,
            FailOn::Write(target.clone(), std::io::ErrorKind::PermissionDenied),
        );
        let context = ctx(dir.path(), &failing);

        let err = Memory
            .execute(&context, serde_json::json!({ "op": "add", "text": "x" }))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::ToolFailure);
    }

    // ---- schema: no `path` parameter, ever (Global Constraint 16) ----

    #[test]
    fn input_schema_has_no_path_property() {
        let schema = Memory.input_schema();
        let properties = schema["properties"].as_object().unwrap();
        assert!(
            !properties.contains_key("path"),
            "memory's input_schema must never gain a \"path\" property: {properties:?}"
        );
        let required = schema["required"].as_array().unwrap();
        assert!(
            required.iter().all(|v| v.as_str() != Some("path")),
            "memory's input_schema must never require \"path\": {required:?}"
        );
    }

    #[test]
    fn input_schema_requires_only_op() {
        let schema = Memory.input_schema();
        assert_eq!(schema["required"], serde_json::json!(["op"]));
    }

    // ---- result body names the absolute path (memory.md §6.2) ----

    #[test]
    fn result_body_contains_the_absolute_path() {
        let dir = TempDir::new("memory-result-path");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Memory
            .execute(&context, serde_json::json!({ "op": "add", "text": "x" }))
            .unwrap()
            .body;

        let expected = dir.path().join(".hephaestus/MEMORY.md");
        assert!(expected.is_absolute());
        assert!(out.contains(&expected.display().to_string()), "{out}");
    }

    #[test]
    fn result_body_says_the_change_takes_effect_next_session() {
        let dir = TempDir::new("memory-result-next-session");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Memory
            .execute(&context, serde_json::json!({ "op": "add", "text": "x" }))
            .unwrap()
            .body;

        assert!(out.contains("next session"), "{out}");
    }

    // ---- renderers never panic ----

    #[test]
    fn render_call_never_panics_on_null_or_malformed_args() {
        assert!(!Memory.render_call(&serde_json::Value::Null).is_empty());
        assert!(!Memory.render_call(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn render_result_never_panics_on_null_args() {
        let ok = Memory.render_result(&serde_json::Value::Null, ResultView::Ok { body: "hi" });
        assert_eq!(ok, "hi");

        let failed = Memory.render_result(
            &serde_json::Value::Null,
            ResultView::Failed {
                class: hephaestus_events::ErrorClass::ToolFailure,
                message: "boom",
            },
        );
        assert_eq!(failed, "boom");
    }

    // ---- unknown op / unknown field ----

    #[test]
    fn unknown_op_is_invalid_args() {
        let dir = TempDir::new("memory-unknown-op");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Memory
            .execute(&context, serde_json::json!({ "op": "delete" }))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
    }

    #[test]
    fn unknown_argument_is_invalid_args() {
        let dir = TempDir::new("memory-unknown-arg");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Memory
            .execute(
                &context,
                serde_json::json!({ "op": "add", "text": "x", "bogus": 1 }),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
    }

    // ---- entry counting ----

    #[test]
    fn count_entries_counts_only_top_level_bullets() {
        let content = "## Heading\n- one\n  - nested, not top-level\n- two\nnot a bullet\n";
        assert_eq!(count_entries(content), 2);
    }

    // ---- provenance (Global Constraint 8), mirroring todo.rs's own mechanism ----

    #[test]
    fn every_const_has_a_provenance_comment() {
        let source = include_str!("memory.rs");
        let lines: Vec<&str> = source.lines().collect();

        let mut constants_checked = 0;
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("pub const") {
                continue;
            }
            constants_checked += 1;

            let mut cursor = index;
            while cursor > 0 && lines[cursor - 1].trim_start().starts_with("#[") {
                cursor -= 1;
            }

            let mut doc_lines: Vec<&str> = Vec::new();
            while cursor > 0 {
                let prev = lines[cursor - 1].trim_start();
                if prev.starts_with("///") {
                    doc_lines.push(prev);
                    cursor -= 1;
                } else {
                    break;
                }
            }

            assert!(
                !doc_lines.is_empty(),
                "constant `{trimmed}` (line {}) has no doc comment at all",
                index + 1
            );
            assert!(
                doc_lines.iter().any(|doc| doc.contains("PROVENANCE:")),
                "constant `{trimmed}` (line {}) has no PROVENANCE: comment",
                index + 1
            );
        }

        assert_eq!(
            constants_checked, 2,
            "expected exactly 2 constants (MAX_MEMORY_BYTES, MAX_MEMORY_ENTRIES), found \
             {constants_checked}"
        );
    }
}
