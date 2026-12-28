//! `grep` (spec §8.5): line-oriented regex search over a tree, sharing Task 3's `Walker`,
//! `GlobMatcher`, and `looks_binary` — the crate has exactly one walk, one matcher, and one
//! binary sniff (spec §5.1, walk.rs's own doc comment).

use std::io;
use std::path::PathBuf;

use serde::Deserialize;

use crate::ops::FileKind;
use crate::path::{display_path, resolve};
use crate::preview::{Eviction, PreviewBudget};
use crate::schema;
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure, ToolOutput};
use crate::walk::{BINARY_SNIFF_BYTES, GlobMatcher, Walker, looks_binary};

/// `grep` (spec §8.5): line-oriented regex search over a tree.
pub struct Grep;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    pattern: String,
    path: Option<String>,
    glob: Option<String>,
    case_insensitive: Option<bool>,
    mode: Option<Mode>,
    context: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Content,
    Files,
    Count,
}

/// One file that had at least one match, with enough state kept around to render whichever
/// mode was requested: `Content` needs the lines themselves (for context), `Files`/`Count`
/// need only `display` and `match_idx.len()`.
struct FileHit {
    display: String,
    lines: Vec<String>,
    match_idx: Vec<usize>,
}

/// One file the walk found, before it has been read. `rel` is relative to the search root
/// (what `glob` matches against, mirroring Task 3's own `GlobMatcher::is_match` usage);
/// `display` is relative to `cwd` (spec §8's shared "paths are `display_path`" convention —
/// the worked example in §11.4 shows `crates/core/src/loop.rs` for `path: "crates"`, which is
/// cwd-relative, not root-relative the way `glob`'s own output happens to be).
struct Candidate {
    abs: PathBuf,
    rel: String,
    display: String,
}

impl Tool for Grep {
    fn name(&self) -> &'static str {
        "grep"
    }

    fn description(&self) -> &'static str {
        "Search file contents by regex, line by line. `.` does not cross a newline and there \
         is no multiline mode; the pattern is a Rust regex with no lookaround and no \
         backreferences (linear-time matching, so a hostile pattern cannot hang the call). \
         Skips `.git` and binary files. Results are complete, never truncated."
    }

    fn input_schema(&self) -> serde_json::Value {
        schema::object(
            &[
                (
                    "pattern",
                    schema::string(
                        "Rust regex (no lookaround, no backreferences). Matched per line.",
                    ),
                ),
                (
                    "path",
                    schema::string(
                        "File or directory to search. Defaults to the working directory.",
                    ),
                ),
                (
                    "glob",
                    schema::string("Only search paths matching this glob, e.g. **/*.rs."),
                ),
                ("case_insensitive", schema::boolean("Defaults to false.")),
                (
                    "mode",
                    schema::string_enum(
                        "content: matching lines. files: matching paths. count: matches per \
                         file. Defaults to content.",
                        &["content", "files", "count"],
                    ),
                ),
                (
                    "context",
                    schema::integer(
                        "Lines of context around each match in content mode. Defaults to 0.",
                        0,
                    ),
                ),
            ],
            &["pattern"],
        )
    }

    fn prompt_snippet(&self) -> &'static str {
        "grep: Search file contents by regex instead of shelling out to grep/rg. Use glob to \
         find files by name instead. mode=\"files\" or mode=\"count\" surveys a large match \
         set cheaply before requesting mode=\"content\" for the lines themselves."
    }

    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolFailure> {
        let args: Args = serde_json::from_value(args)
            .map_err(|e| ToolFailure::invalid_args(format!("grep: {e}")))?;

        let regex = regex::RegexBuilder::new(&args.pattern)
            .case_insensitive(args.case_insensitive.unwrap_or(false))
            .build()
            .map_err(|e| ToolFailure::invalid_args(format!("grep: {e}")))?;

        let glob_matcher = args
            .glob
            .as_deref()
            .map(GlobMatcher::compile)
            .transpose()
            .map_err(|msg| ToolFailure::invalid_args(format!("grep: {msg}")))?;

        let context = args.context.unwrap_or(0) as usize;
        let mode = args.mode.as_ref().unwrap_or(&Mode::Content);

        let root = resolve(ctx.cwd, args.path.as_deref().unwrap_or("."));
        let display_root = display_path(&root, ctx.cwd);

        let meta = ctx
            .fs
            .stat(&root)
            .map_err(|e| map_root_err(&display_root, &e))?;

        // Non-root entries in `WalkResult.unreadable` (a subdirectory the walk could not
        // enumerate) — the root case is handled inside the `Dir` arm below and returns before
        // this is ever read. Discarding them silently would make the result look complete when
        // it is not (whole-branch review item I-2); the count survives into a trailing note.
        let mut unreadable_dirs = 0usize;

        let candidates = match meta.kind {
            FileKind::File => {
                let rel = root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();
                vec![Candidate {
                    abs: root.clone(),
                    rel,
                    display: display_root.clone(),
                }]
            }
            FileKind::Dir => {
                let result = Walker::new(ctx.fs, &root).files();
                if let Some((_, err)) = result.unreadable.iter().find(|(p, _)| p == &root) {
                    return Err(ToolFailure::failed(format!("{display_root}: {err}")));
                }
                unreadable_dirs = result.unreadable.len();
                result
                    .files
                    .into_iter()
                    .filter_map(|rel| {
                        let rel_str = rel.to_str()?.to_string();
                        let abs = root.join(&rel);
                        let display = display_path(&abs, ctx.cwd);
                        Some(Candidate {
                            abs,
                            rel: rel_str,
                            display,
                        })
                    })
                    .collect()
            }
            FileKind::Symlink | FileKind::Other => {
                return Err(ToolFailure::failed(format!(
                    "{display_root} is not a regular file or directory"
                )));
            }
        };

        let candidates: Vec<Candidate> = match &glob_matcher {
            Some(m) => candidates
                .into_iter()
                .filter(|c| m.is_match(&c.rel))
                .collect(),
            None => candidates,
        };

        let mut hits: Vec<FileHit> = Vec::new();
        let mut binary_skipped = 0usize;
        let mut unreadable = 0usize;

        for candidate in &candidates {
            let raw = match ctx.fs.read_file(&candidate.abs) {
                Ok(bytes) => bytes,
                Err(_) => {
                    // A file that fails to read mid-walk does not abort the search: a search
                    // that dies on one unreadable file is useless in exactly the repositories
                    // where search matters most (permission-mixed trees, mid-build races on a
                    // lockfile, etc). It is reported in a trailing note instead, and every
                    // other file's matches are still returned.
                    unreadable += 1;
                    continue;
                }
            };
            if raw.is_empty() {
                continue;
            }
            let sniff_len = raw.len().min(BINARY_SNIFF_BYTES);
            if looks_binary(&raw[..sniff_len]) {
                binary_skipped += 1;
                continue;
            }
            // Lossy decode, matching `read`'s own choice (spec §8.1: "non-UTF-8 that is not
            // NUL-bearing is decoded lossily and read"): the binary sniff only rules out a NUL
            // in the first 8 KiB, so a file can still pass it and contain an invalid UTF-8
            // sequence later — e.g. a stray Latin-1 byte deep in a mostly-ASCII log. Lossy
            // decode turns that into U+FFFD REPLACEMENT CHARACTER on the offending line rather
            // than panicking or corrupting neighbouring lines; the same one-line-at-a-time
            // structure that gives `.` its no-newline-crossing behaviour also contains the
            // damage to the line it occurred on.
            let text = String::from_utf8_lossy(&raw).into_owned();
            let lines: Vec<String> = text.lines().map(str::to_string).collect();
            let match_idx: Vec<usize> = lines
                .iter()
                .enumerate()
                .filter(|(_, line)| regex.is_match(line))
                .map(|(i, _)| i)
                .collect();
            if match_idx.is_empty() {
                continue;
            }
            hits.push(FileHit {
                display: candidate.display.clone(),
                lines,
                match_idx,
            });
        }

        // Carries exact per-file match counts through the eviction seam (core spec §7's ruling
        // on tools §12 Q5) instead of leaving `evicted_body` to recover them by parsing `body`
        // back — `hits` already has them, computed identically regardless of `mode`, so the
        // hint is the same shape whichever of the three output shapes below `body` ends up
        // taking. This is `execute`'s only use of `hint`; `outcome()` discards it before the
        // model ever sees it (tool.rs).
        let hint = serde_json::Value::Array(
            hits.iter()
                .map(|h| serde_json::json!({ "path": h.display, "matches": h.match_idx.len() }))
                .collect(),
        );

        let total_matches: usize = hits.iter().map(|h| h.match_idx.len()).sum();
        let num_files = hits.len();

        let mut body = if total_matches == 0 {
            // Debug-formatted rather than manually quoted (M4): a pattern containing a literal
            // `\n` interpolated raw would break the crate's one-line-note convention (spec §8).
            // `{:?}` on a `&str` escapes `\n` (and any other control character) to two visible
            // characters instead of a real line break, and happens to reproduce the previous
            // manual `"..."` quoting exactly for the common case.
            format!("[no matches for {:?} under {display_root}]", args.pattern)
        } else {
            match mode {
                Mode::Content => hits
                    .iter()
                    .map(|h| content_blocks(&h.display, &h.lines, &h.match_idx, context))
                    .collect::<Vec<_>>()
                    .join("\n"),
                Mode::Files => {
                    let list = hits
                        .iter()
                        .map(|h| h.display.clone())
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!("{list}\n[{total_matches} matches in {num_files} files]")
                }
                Mode::Count => {
                    let list = hits
                        .iter()
                        .map(|h| format!("{}:{}", h.display, h.match_idx.len()))
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!("{list}\n[{total_matches} matches in {num_files} files]")
                }
            }
        };

        if binary_skipped > 0 {
            body.push_str(&format!("\n[skipped {binary_skipped} binary files]"));
        }
        if unreadable > 0 {
            body.push_str(&format!("\n[skipped {unreadable} unreadable files]"));
        }
        if unreadable_dirs > 0 {
            body.push_str(&format!(
                "\n[skipped {unreadable_dirs} unreadable directories]"
            ));
        }

        Ok(ToolOutput {
            body,
            eviction_hint: Some(hint),
        })
    }

    fn evicted_body(
        &self,
        _args: &serde_json::Value,
        full: &str,
        hint: Option<&serde_json::Value>,
        evicted: &Eviction,
        budget: PreviewBudget,
    ) -> String {
        // Unlike `read`, the raw match list exists nowhere else once this preview replaces it
        // (spec §7), so the preview has to be a *lossless summary*, not a truncated excerpt —
        // per-file counts rather than a head/tail of the match list, which would describe two
        // directories out of four hundred (§11.4's own phrasing). `execute` already computed
        // exactly this — `hits: Vec<FileHit>` — and carried it here through `hint` (core spec
        // §7's ruling on tools §12 Q5). Only the scan warning needs the original body.
        // The summary never dispatches on `args["mode"]` at all: `execute` builds `hint` identically
        // regardless of which of the three output shapes `body` took, so `files` mode now gets
        // the same exact counts `content`/`count` mode always did, rather than the honest but
        // strictly weaker "N files, no counts" the old text parse was limited to.
        let advice = if crate::walk::partial_scan(full) {
            "[partial search — some paths were unreadable. Narrow with path or glob.]"
        } else {
            "[narrow with path or glob, or use mode=\"files\"]"
        };

        let Some(mut counts) = hint.and_then(parse_hint).filter(|c| !c.is_empty()) else {
            // No hint (a tool bug that skipped recording one, a non-hint-writing code path, or
            // defensive degradation against a hint some other bug corrupted beyond this tool's
            // own encoding), OR an empty one: `[]` parses to `Some(vec![])`, and rendering that
            // as a per-file listing would produce "[0 matches in 0 files — too large to show;
            // ...]" — a self-contradiction, since an empty result cannot simultaneously be too
            // large to show (NEW, T1 review). Either way, this is the one place `evicted_body`
            // may still fall back to reading `full` — degrading to head/tail rather than
            // panicking (tools spec §7).
            return crate::preview::head_tail(full, evicted, budget);
        };

        // Busiest files first: the file with the most matches is the most useful one to see
        // while deciding how to narrow, and it is what §11.4's worked example itself shows
        // (143, then 98, then 71 — strictly descending).
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        // `saturating_add`, not a plain `.sum()` (NEW, T1 review): a hostile hint whose counts
        // sum past `u64::MAX` must not panic — this is the one function whose contract is
        // degrade-never-panic (tools spec §7), and `Sum` for integers panics on overflow under
        // the overflow checks `cargo test` always builds with.
        let total: u64 = counts
            .iter()
            .fold(0u64, |acc, (_, c)| acc.saturating_add(*c));
        let nfiles = counts.len();
        let notice = format!(
            "[{total} matches in {nfiles} files — too large to show; full output saved to {} \
             ({})]",
            evicted.path,
            human_tokens(evicted.tokens)
        );
        let lines: Vec<String> = counts.iter().map(|(p, c)| format!("{p}: {c}")).collect();
        clamp_evicted(&notice, &lines, advice, budget)
    }

    fn render_call(&self, args: &serde_json::Value) -> String {
        let pattern = args
            .get("pattern")
            .and_then(|v| v.as_str())
            .unwrap_or("<invalid args>");
        match args.get("path").and_then(|v| v.as_str()) {
            Some(path) => format!("grep \"{pattern}\" in {path}"),
            None => format!("grep \"{pattern}\""),
        }
    }

    fn render_result(&self, args: &serde_json::Value, result: ResultView<'_>) -> String {
        match result {
            ResultView::Ok { body } if crate::walk::partial_scan(body) => {
                "Partial search · some paths were unreadable".to_string()
            }
            ResultView::Ok { body } => {
                let mode = args
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("content");
                if mode == "files" || mode == "count" {
                    first_bracket_note(body)
                        .unwrap_or_else(|| format!("{} lines", body.lines().count()))
                } else {
                    // M6: exclude trailing `[skipped N ... files]`-shaped notes from the count —
                    // otherwise 3 match lines plus one note line reported "4 lines" instead of
                    // the 3 matches actually shown.
                    let lines = body
                        .lines()
                        .filter(|line| !(line.starts_with('[') && line.ends_with(']')))
                        .count();
                    format!("{lines} lines")
                }
            }
            ResultView::Failed { message, .. } => message.to_string(),
            ResultView::Synthetic { message, .. } => message.to_string(),
            ResultView::Evicted { body, .. } => {
                first_bracket_note(body).unwrap_or_else(|| body.to_string())
            }
        }
    }
}

/// One file's content-mode output: match lines (`path:line:text`) and context lines
/// (`path-line-text`), grouped by proximity with a bare `--` between non-adjacent groups
/// (spec §8.5, GNU grep's own convention). `match_idx` is 0-based and ascending, `context` is
/// how many neighbouring lines to pull in on each side of a match.
fn content_blocks(display: &str, lines: &[String], match_idx: &[usize], context: usize) -> String {
    // With no context requested, GNU grep never emits `--`: the separator exists to mark a
    // gap *inside a shown block of context lines*, and with `context: 0` there is no such
    // block — every match is printed on its own line, however far apart the matches are.
    if context == 0 {
        return match_idx
            .iter()
            .map(|&i| format!("{display}:{}:{}", i + 1, lines[i]))
            .collect::<Vec<_>>()
            .join("\n");
    }

    let mut is_match = vec![false; lines.len()];
    for &i in match_idx {
        is_match[i] = true;
    }

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &m in match_idx {
        let start = m.saturating_sub(context);
        let end = (m + context).min(lines.len().saturating_sub(1));
        if let Some(last) = ranges.last_mut()
            && start <= last.1 + 1
        {
            last.1 = last.1.max(end);
            continue;
        }
        ranges.push((start, end));
    }

    let mut out: Vec<String> = Vec::new();
    for (gi, &(start, end)) in ranges.iter().enumerate() {
        if gi > 0 {
            out.push("--".to_string());
        }
        for line_idx in start..=end {
            let n = line_idx + 1;
            let text = &lines[line_idx];
            if is_match[line_idx] {
                out.push(format!("{display}:{n}:{text}"));
            } else {
                out.push(format!("{display}-{n}-{text}"));
            }
        }
    }
    out.join("\n")
}

/// Maps a `stat` failure on grep's `path` argument, which may name either a file or a
/// directory, so it cannot borrow `read`'s file-specific "no such file" wording verbatim.
fn map_root_err(display: &str, e: &io::Error) -> ToolFailure {
    match e.kind() {
        io::ErrorKind::NotFound => {
            ToolFailure::failed(format!("no such file or directory: {display}"))
        }
        _ => ToolFailure::failed(format!("{display}: {e}")),
    }
}

/// The first `[...]` note in `body`, if any line is one — same convention every tool's
/// renderer uses (spec §8).
fn first_bracket_note(body: &str) -> Option<String> {
    body.lines()
        .find(|line| line.starts_with('[') && line.ends_with(']'))
        .map(|line| line.to_string())
}

/// `~91k tokens`, `~420 tokens` below 1000 — grep's own eviction notice quotes a token count
/// (spec §11.4), and no other tool's `evicted_body` does, so this rounding is local rather
/// than joining `preview::human_bytes` (which is byte, not token, units).
fn human_tokens(n: u64) -> String {
    if n < 1000 {
        format!("~{n} tokens")
    } else {
        format!("~{}k tokens", ((n as f64) / 1000.0).round() as u64)
    }
}

/// Reads back `execute`'s own `[{"path": ..., "matches": N}, ...]` hint encoding (core spec
/// §7's ruling on tools §12 Q5). Private to this tool: `execute` is the only writer,
/// `evicted_body` is the only reader, and there is no shared grammar to be ambiguous about —
/// this replaces the whole `path:line:text` text-parsing classifier that used to live here
/// (R1, R3, and the base `notes:1:draft.txt` residual, all deleted with it).
///
/// `None` when `hint` is not this exact shape — not `Some` with some entries dropped. A
/// malformed hint (wrong top-level shape, or one entry missing a field) means the log holds
/// something this tool did not write, so the honest response is the same "I don't have
/// structure for this" fallback `evicted_body` already takes for a wholly absent hint, not a
/// partially-fabricated count list built from whatever happened to parse.
fn parse_hint(hint: &serde_json::Value) -> Option<Vec<(String, u64)>> {
    let arr = hint.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let path = entry.get("path")?.as_str()?.to_string();
        let matches = entry.get("matches")?.as_u64()?;
        out.push((path, matches));
    }
    Some(out)
}

/// Assembles `notice`, as many `lines` as fit under `budget.max_bytes`, an omission marker if
/// any were dropped, and `advice`.
///
/// `notice` and `advice` are always present regardless of the budget — losing either is worse
/// than a few extra bytes: `notice` is the only place `evicted.path` and `evicted.tokens`
/// appear, and `advice` is the only actionable instruction in the whole preview. Per spec §7's
/// amended eviction-budget contract, that is the ONLY exemption: everything else — the kept
/// per-file lines and the omission marker itself — is variable content that must fit inside
/// `budget.max_bytes` alongside `notice` and `advice`, so at a pathological budget (e.g.
/// `max_bytes: 0`) the result is exactly `notice` + `advice` and nothing else (Task 4 review
/// I3).
fn clamp_evicted(notice: &str, lines: &[String], advice: &str, budget: PreviewBudget) -> String {
    let reserved = notice.len() + 1 + advice.len() + 1;
    let available = budget.max_bytes.saturating_sub(reserved);

    let mut kept: Vec<String> = Vec::new();
    let mut used = 0usize;
    for line in lines {
        let cost = line.len() + 1;
        if used + cost > available {
            break;
        }
        kept.push(line.clone());
        used += cost;
    }
    let mut omitted = lines.len() - kept.len();
    if omitted > 0 {
        // The omission marker itself takes space, and its digit count depends on how many
        // lines got kept — so this shrinks `kept` until the marker fits too, rather than
        // reserving a guessed amount of headroom up front.
        loop {
            let marker = format!("… {omitted} more files");
            if used + marker.len() < available {
                kept.push(marker);
                break;
            }
            if kept.is_empty() {
                // Even the marker alone does not fit `available`. The old code forced it in
                // anyway once `kept` was empty, which is exactly the overshoot spec §7's
                // amendment forbids for variable content (measured: 185 bytes of marker text
                // past a `max_bytes: 0` budget). The marker is dropped instead — `notice` and
                // `advice` alone are still an honest, non-fabricating preview.
                break;
            }
            let last = kept.pop().expect("kept is non-empty, checked above");
            used -= last.len() + 1;
            omitted += 1;
        }
    }

    if kept.is_empty() {
        format!("{notice}\n{advice}")
    } else {
        format!("{notice}\n{}\n{advice}", kept.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FailOn, FailingFs, RecordingFs, TempDir, ctx};

    // ---- content mode ----

    #[test]
    fn content_mode_returns_path_line_text_sorted_by_path_then_line() {
        let dir = TempDir::new("grep-content-basic");
        dir.write("a.txt", "one\ntwo\nthree\n");
        dir.write("b.txt", "two again\nfour\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(&context, serde_json::json!({ "pattern": "two" }))
            .unwrap()
            .body;

        // Walker order is a per-level-sorted DFS (spec §8.5's own determinism clause), which
        // for this flat two-file fixture is exactly path-then-line order — pinned here rather
        // than re-sorted (Task 3 review: "walker-order divergence adjudicated fine, §8.5
        // itself specifies per-level-sorted DFS").
        assert_eq!(out, "a.txt:2:two\nb.txt:1:two again");
    }

    #[test]
    fn context_emits_neighbour_lines_and_a_separator_between_non_adjacent_groups() {
        let dir = TempDir::new("grep-content-context");
        dir.write(
            "a.txt",
            "l1\nl2 MATCH\nl3\nl4\nl5\nl6\nl7\nl8 MATCH\nl9\nl10\n",
        );
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "MATCH", "context": 2 }),
            )
            .unwrap()
            .body;

        assert_eq!(
            out,
            "a.txt-1-l1\n\
             a.txt:2:l2 MATCH\n\
             a.txt-3-l3\n\
             a.txt-4-l4\n\
             --\n\
             a.txt-6-l6\n\
             a.txt-7-l7\n\
             a.txt:8:l8 MATCH\n\
             a.txt-9-l9\n\
             a.txt-10-l10"
        );
    }

    #[test]
    fn adjacent_context_ranges_merge_into_one_group_without_a_separator() {
        let dir = TempDir::new("grep-content-merge");
        dir.write("a.txt", "l1 MATCH\nl2\nl3\nl4 MATCH\nl5\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "MATCH", "context": 1 }),
            )
            .unwrap()
            .body;

        assert!(
            !out.contains("--"),
            "ranges [1..=2] and [3..=5] (1-based) touch, so they must merge: {out}"
        );
        assert_eq!(
            out,
            "a.txt:1:l1 MATCH\na.txt-2-l2\na.txt-3-l3\na.txt:4:l4 MATCH\na.txt-5-l5"
        );
    }

    // ---- files / count modes ----

    #[test]
    fn files_mode_returns_each_matching_path_once() {
        let dir = TempDir::new("grep-files-mode");
        dir.write("a.txt", "hit\nhit again\n");
        dir.write("b.txt", "hit\n");
        dir.write("c.txt", "nothing here\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "hit", "mode": "files" }),
            )
            .unwrap()
            .body;

        assert_eq!(out, "a.txt\nb.txt\n[3 matches in 2 files]");
    }

    #[test]
    fn count_mode_returns_path_colon_count() {
        let dir = TempDir::new("grep-count-mode");
        dir.write("a.txt", "hit\nhit again\nhit once more\n");
        dir.write("b.txt", "hit\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "hit", "mode": "count" }),
            )
            .unwrap()
            .body;

        assert_eq!(out, "a.txt:3\nb.txt:1\n[4 matches in 2 files]");
    }

    // ---- case_insensitive, glob, path (dir and file), .git ----

    #[test]
    fn case_insensitive_widens_the_result_set() {
        let dir = TempDir::new("grep-case-insensitive");
        dir.write("a.txt", "HELLO world\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let sensitive = Grep
            .execute(&context, serde_json::json!({ "pattern": "hello" }))
            .unwrap()
            .body;
        assert!(sensitive.starts_with("[no matches"));

        let insensitive = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "hello", "case_insensitive": true }),
            )
            .unwrap()
            .body;
        assert_eq!(insensitive, "a.txt:1:HELLO world");
    }

    #[test]
    fn glob_narrows_the_search_to_matching_paths() {
        let dir = TempDir::new("grep-glob-narrow");
        dir.write("a.rs", "needle\n");
        dir.write("a.md", "needle\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "needle", "glob": "*.rs" }),
            )
            .unwrap()
            .body;

        assert_eq!(out, "a.rs:1:needle");
    }

    #[test]
    fn path_pointing_at_a_directory_scopes_the_search() {
        let dir = TempDir::new("grep-path-dir");
        dir.write("src/a.rs", "needle\n");
        dir.write("other/b.rs", "needle\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "needle", "path": "src" }),
            )
            .unwrap()
            .body;

        assert_eq!(out, "src/a.rs:1:needle");
    }

    #[test]
    fn path_pointing_at_a_single_file_works() {
        let dir = TempDir::new("grep-path-file");
        dir.write("a.txt", "needle here\nnothing\n");
        dir.write("b.txt", "needle here too\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "needle", "path": "a.txt" }),
            )
            .unwrap()
            .body;

        assert_eq!(out, "a.txt:1:needle here");
    }

    #[test]
    fn dot_git_is_never_searched() {
        let dir = TempDir::new("grep-skip-git");
        dir.write(".git/config", "needle\n");
        dir.write("src/main.rs", "needle\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(&context, serde_json::json!({ "pattern": "needle" }))
            .unwrap()
            .body;

        assert_eq!(out, "src/main.rs:1:needle");
    }

    // ---- binary skip, no matches, unreadable ----

    #[test]
    fn binary_files_are_skipped_and_counted() {
        let dir = TempDir::new("grep-binary-skip");
        dir.write("a.txt", "needle\n");
        dir.write("b.bin", "needle\0binary");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(&context, serde_json::json!({ "pattern": "needle" }))
            .unwrap()
            .body;

        assert_eq!(out, "a.txt:1:needle\n[skipped 1 binary files]");
    }

    #[test]
    fn no_matches_names_the_pattern_and_the_root_not_an_empty_string() {
        let dir = TempDir::new("grep-no-matches");
        dir.write("a.txt", "nothing relevant\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(&context, serde_json::json!({ "pattern": "TODO" }))
            .unwrap()
            .body;

        assert_eq!(out, "[no matches for \"TODO\" under .]");
        assert!(!out.is_empty());
    }

    #[test]
    fn unreadable_subdirectory_is_reported_in_a_trailing_note() {
        // Whole-branch review item I-2: `execute` only checked `WalkResult.unreadable` for the
        // root path (grep.rs:163) and silently discarded any non-root entry, producing a
        // silently-incomplete result — this project's named serious failure class. Distinct
        // from `unreadable_file_mid_walk_does_not_abort_the_search` below, which exercises a
        // `read_file` failure (a file grep found but could not open); this exercises a
        // `read_dir` failure (a subdirectory the walk could not even enumerate).
        let dir = TempDir::new("grep-unreadable-subdir");
        dir.write("a/x.txt", "needle\n");
        dir.write("b/y.txt", "needle too\n");
        let a_path = dir.path().join("a");
        let local = crate::ops::local::LocalFsOperations;
        let failing = FailingFs::new(
            &local,
            FailOn::ReadDir(a_path, io::ErrorKind::PermissionDenied),
        );
        let context = ctx(dir.path(), &failing);

        let out = Grep
            .execute(&context, serde_json::json!({ "pattern": "needle" }))
            .unwrap()
            .body;

        assert_eq!(
            out,
            "b/y.txt:1:needle too\n[skipped 1 unreadable directories]"
        );
    }

    // The old `unreadable_subdirectory_note_survives_evicted_body_parsing` pinned that this
    // bracketed note was inert to the two-pass text classifier. That classifier is gone, and
    // `grep_evicted_body_does_not_parse_body` (below) proves something strictly stronger:
    // `evicted_body` no longer reads `full` at all once a hint is present, so no note embedded
    // in `body` — this one included — can affect it.

    #[test]
    fn unreadable_file_mid_walk_does_not_abort_the_search() {
        let dir = TempDir::new("grep-fault-injection");
        let a = dir.write("a.txt", "needle\n");
        dir.write("b.txt", "needle too\n");
        let local = crate::ops::local::LocalFsOperations;
        let failing = FailingFs::new(&local, FailOn::ReadFile(a, io::ErrorKind::PermissionDenied));
        let context = ctx(dir.path(), &failing);

        let out = Grep
            .execute(&context, serde_json::json!({ "pattern": "needle" }))
            .unwrap()
            .body;

        assert_eq!(out, "b.txt:1:needle too\n[skipped 1 unreadable files]");
    }

    // ---- non-UTF-8 content ----

    #[test]
    fn invalid_utf8_content_past_the_sniff_is_decoded_lossily_not_panicking() {
        // The binary sniff only inspects the first BINARY_SNIFF_BYTES for a NUL, so a file can
        // still pass it and contain an invalid UTF-8 byte later — testutil's `TempDir::write`
        // takes `&str`, which by construction cannot hold invalid UTF-8, so this fixture is
        // built with a direct `std::fs::write` of raw bytes, mirroring edit.rs's own
        // `invalid_utf8_outside_the_edited_region_is_preserved_byte_for_byte` precedent for
        // exactly this need.
        let dir = TempDir::new("grep-invalid-utf8");
        let path = dir.path().join("a.bin");
        let bytes: Vec<u8> = [
            b"needle line\n".as_slice(),
            &[0xFF, 0xFE],
            b" trailing\nneedle again\n".as_slice(),
        ]
        .concat();
        std::fs::write(&path, &bytes).expect("write fixture");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(&context, serde_json::json!({ "pattern": "needle" }))
            .unwrap()
            .body;

        assert_eq!(
            out, "a.bin:1:needle line\na.bin:3:needle again",
            "the middle line (invalid UTF-8, no needle) contributes no match line; the two \
             surrounding needle lines are unaffected: {out}"
        );
    }

    // ---- invalid pattern ----

    #[test]
    fn invalid_pattern_is_invalid_args_carrying_the_regex_message() {
        let dir = TempDir::new("grep-invalid-pattern");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Grep
            .execute(&context, serde_json::json!({ "pattern": "(unclosed" }))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(err.message().starts_with("grep:"));
        assert!(err.message().len() > "grep: ".len());
    }

    #[test]
    fn lookahead_pattern_is_rejected_loudly_not_silently_mismatched() {
        let dir = TempDir::new("grep-lookahead");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Grep
            .execute(&context, serde_json::json!({ "pattern": "(?=x)" }))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
    }

    // ---- determinism ----

    #[test]
    fn two_consecutive_runs_produce_byte_identical_output() {
        let dir = TempDir::new("grep-determinism");
        dir.write("a.txt", "needle\n");
        dir.write("b/c.txt", "needle too\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let first = Grep
            .execute(&context, serde_json::json!({ "pattern": "needle" }))
            .unwrap();
        let second = Grep
            .execute(&context, serde_json::json!({ "pattern": "needle" }))
            .unwrap();

        assert_eq!(first, second);
    }

    // ---- eviction ----

    #[test]
    fn evicted_body_over_a_500_file_result_lists_per_file_counts_and_ends_with_advice() {
        let dir = TempDir::new("grep-eviction-500");
        for i in 0..500 {
            let count = (i % 5) + 1;
            let content = "needle\n".repeat(count);
            dir.write(&format!("f{i:04}.txt"), &content);
        }
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);
        let output = Grep
            .execute(&context, serde_json::json!({ "pattern": "needle" }))
            .unwrap();
        let hint = output.eviction_hint.clone();

        let evicted = Eviction {
            path: ".hephaestus/out/deadbeef.txt".to_string(),
            bytes: 500_000,
            tokens: 91_431,
        };
        let budget = PreviewBudget {
            head_lines: 0,
            tail_lines: 0,
            max_bytes: 2000,
        };

        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "needle" }),
            &output.body,
            hint.as_ref(),
            &evicted,
            budget,
        );

        let expected_total: usize = (0..500).map(|i| (i % 5) + 1).sum();
        assert!(body.starts_with(&format!("[{expected_total} matches in 500 files")));
        assert!(body.contains(&evicted.path));
        // Tightened (Task 4 review I1): `human_tokens` already prepends `~`, so a format
        // string that wraps it in another `(~{})` produces `(~~91k tokens)`. A bare substring
        // check for "91k tokens" cannot catch the doubled tilde; this pins the exact
        // parenthesized form spec §11.4 requires.
        assert!(
            body.contains("(~91k tokens)"),
            "expected a single tilde before the token count, got: {body}"
        );
        assert!(
            !body.contains("~~"),
            "double tilde in eviction notice: {body}"
        );
        assert!(body.ends_with("[narrow with path or glob, or use mode=\"files\"]"));
        assert!(body.len() <= budget.max_bytes);
        // Busiest files first, strictly: whatever fits within the clamp is non-increasing by
        // count. A budget this small (2000 bytes for a notional 500-file listing) will not fit
        // every file — that omission is exactly what the "… N more files" marker before the
        // notice is for — so this reads the counts that DID survive the clamp, in order, and
        // checks they never increase, rather than asserting a specific low-count file remains.
        let kept_counts: Vec<u64> = body
            .lines()
            .filter_map(|line| line.rsplit_once(": ").and_then(|(_, n)| n.parse().ok()))
            .collect();
        assert!(
            kept_counts.len() > 1,
            "expected more than one per-file line to survive the clamp: {body}"
        );
        assert!(
            kept_counts.windows(2).all(|w| w[0] >= w[1]),
            "counts should be non-increasing: {kept_counts:?}"
        );
        assert_eq!(kept_counts[0], 5, "the busiest files must sort first");
    }

    #[test]
    fn evicted_body_renders_counts_directly_from_the_hint() {
        // No `full` text at all — an empty string, deliberately — to pin that `evicted_body`
        // is driven entirely by `hint` (core spec §7's ruling on tools §12 Q5). `args` carries
        // no `mode` either: the hint is the same shape regardless of which of the three output
        // shapes `execute`'s `body` took, so `evicted_body` no longer branches on mode at all.
        let hint = serde_json::json!([
            { "path": "a.txt", "matches": 3 },
            { "path": "b.txt", "matches": 7 },
            { "path": "c.txt", "matches": 1 },
        ]);
        let evicted = Eviction {
            path: ".hephaestus/out/abc.txt".to_string(),
            bytes: 100,
            tokens: 50,
        };
        let budget = PreviewBudget {
            head_lines: 0,
            tail_lines: 0,
            max_bytes: 500,
        };

        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "x" }),
            "",
            Some(&hint),
            &evicted,
            budget,
        );

        assert!(body.starts_with("[11 matches in 3 files"));
        assert!(body.contains("b.txt: 7"));
        assert!(body.ends_with("[narrow with path or glob, or use mode=\"files\"]"));
    }

    #[test]
    fn evicted_body_on_files_mode_output_now_gets_the_same_exact_counts_as_every_other_mode() {
        // Before this change, `files` mode's eviction preview deliberately withheld per-file
        // counts because the old text parse had none to recover for it (it only ever recorded
        // "this file has at least one match"). `execute` builds `hits: Vec<FileHit>` — and
        // therefore `hint` — identically no matter which `mode` produced `body`, so `files`
        // mode is no longer a special case at all: it gets the same exact counts `content`/
        // `count` mode always did.
        let dir = TempDir::new("grep-eviction-files-mode-exact-counts");
        dir.write("a.txt", "needle\nneedle again\n");
        dir.write("b.txt", "needle\n");
        dir.write("c.bin", "needle\0binary");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);
        let output = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "needle", "mode": "files" }),
            )
            .unwrap();
        assert_eq!(
            output.body,
            "a.txt\nb.txt\n[3 matches in 2 files]\n[skipped 1 binary files]"
        );
        let hint = output.eviction_hint.clone();

        let evicted = Eviction {
            path: ".hephaestus/out/x.txt".to_string(),
            bytes: 10,
            tokens: 5,
        };
        let budget = PreviewBudget {
            head_lines: 0,
            tail_lines: 0,
            max_bytes: 500,
        };
        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "needle", "mode": "files" }),
            &output.body,
            hint.as_ref(),
            &evicted,
            budget,
        );

        assert!(
            body.starts_with("[3 matches in 2 files"),
            "the trailing skip note must not interfere: {body}"
        );
        assert!(body.contains("a.txt: 2"), "exact per-file count: {body}");
        assert!(body.contains("b.txt: 1"), "exact per-file count: {body}");
    }

    // ---- the eviction seam: exact structure, not a re-parsed grammar ----
    //
    // core spec §7 rules exit (a) on tools §12 Q5: `execute` carries `hits: Vec<FileHit>`
    // through the seam as `eviction_hint` instead of `evicted_body` recovering it by parsing
    // `body` back. The whole two-pass classifier this section used to pin (`naive_colon_path`,
    // `has_established_dash_prefix`, `parse_content_lines`, `parse_count_lines`,
    // `parse_files_mode_footer`) — and every one of its documented residual families (R1, R3,
    // the base `notes:1:draft.txt` case) — is deleted along with the parse it existed to patch.
    // The tests below replace it: a hint-blind body-blindness proof, a no-hint degradation
    // proof, and a round-trip over the exact paths the old parser got wrong.

    #[test]
    fn grep_hint_round_trips_pathological_paths() {
        // The ruling's proof. `notes:1:draft.txt` is the base case: a path containing a literal
        // `:<digits>:` run, which the old `path:line:text` parser truncated to "notes" because
        // it could not distinguish that substring from the genuine `:<line>:` separator that
        // followed it. `other-3-x` is the R1 family: a hyphen-digit-hyphen-shaped path that,
        // once another file's genuine match established "other" as a real path, could be
        // vetoed and dropped entirely by the old classifier's established-prefix rule (tools
        // spec §12 Q5's own example is exactly this shape). Both get EXACT counts now, because
        // `evicted_body` reads `hits` back from `hint` rather than re-deriving it from text.
        let dir = TempDir::new("grep-hint-pathological-paths");
        dir.write("notes:1:draft.txt", "needle\nneedle again\n");
        dir.write("other", "line0\nneedle here\nline2\n");
        dir.write("other-3-x", "aaa\nneedle too\nccc\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        // context: 1 is what puts the old classifier's established-prefix veto (R1) in play at
        // all — at context: 0 it was never consulted. The hint is unaffected either way: it is
        // built from `hits`, which never depended on `context`.
        let output = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "needle", "context": 1 }),
            )
            .unwrap();

        let hint = output
            .eviction_hint
            .clone()
            .expect("grep always records a hint, even for a small result");
        let mut counts = parse_hint(&hint).expect("grep's own hint must parse");
        counts.sort();
        assert_eq!(
            counts,
            vec![
                ("notes:1:draft.txt".to_string(), 2),
                ("other".to_string(), 1),
                ("other-3-x".to_string(), 1),
            ],
            "exact per-file counts for both pathological paths"
        );

        let evicted = Eviction {
            path: ".hephaestus/out/x.txt".to_string(),
            bytes: 100,
            tokens: 10,
        };
        let budget = PreviewBudget {
            head_lines: 0,
            tail_lines: 0,
            max_bytes: 2000,
        };
        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "needle", "context": 1 }),
            &output.body,
            Some(&hint),
            &evicted,
            budget,
        );
        assert!(
            body.contains("notes:1:draft.txt: 2"),
            "the base case's exact count must survive to the rendered preview: {body}"
        );
        assert!(
            body.contains("other-3-x: 1"),
            "the R1-family path's exact count must survive to the rendered preview: {body}"
        );
    }

    #[test]
    fn grep_evicted_body_does_not_parse_body() {
        // The strongest available assertion that the parse is gone: swap `full` for garbage
        // text and confirm the rendered preview is byte-identical. If `evicted_body` still read
        // `full` in any way, this would fail.
        let dir = TempDir::new("grep-evicted-body-is-body-blind");
        dir.write("a.txt", "needle\nneedle again\n");
        dir.write("b.txt", "needle\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);
        let output = Grep
            .execute(&context, serde_json::json!({ "pattern": "needle" }))
            .unwrap();
        let hint = output.eviction_hint.clone();

        let evicted = Eviction {
            path: ".hephaestus/out/x.txt".to_string(),
            bytes: 100,
            tokens: 10,
        };
        let budget = PreviewBudget {
            head_lines: 0,
            tail_lines: 0,
            max_bytes: 2000,
        };
        let args = serde_json::json!({ "pattern": "needle" });

        let from_real_body =
            Grep.evicted_body(&args, &output.body, hint.as_ref(), &evicted, budget);
        let from_garbage = Grep.evicted_body(&args, "garbage", hint.as_ref(), &evicted, budget);

        assert_eq!(
            from_real_body, from_garbage,
            "evicted_body must produce identical output regardless of `full` once a hint is \
             present"
        );
    }

    #[test]
    fn grep_evicted_body_without_a_hint_degrades() {
        // `hint: None` — a result logged before this change existed — must fall back to the
        // default head/tail preview rather than panic (tools spec §7).
        let full = "a.txt:1:needle\nb.txt:1:needle";
        let evicted = Eviction {
            path: ".hephaestus/out/x.txt".to_string(),
            bytes: 100,
            tokens: 10,
        };
        let budget = PreviewBudget {
            head_lines: 1,
            tail_lines: 1,
            max_bytes: 500,
        };

        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "needle" }),
            full,
            None,
            &evicted,
            budget,
        );

        assert!(
            body.starts_with("[output too large:"),
            "must fall back to the default head/tail preview: {body}"
        );
    }

    // ---- hint hardening (T1 review, core Task 1's fresh code) ----

    #[test]
    fn evicted_body_sums_counts_with_saturation_not_panic() {
        // NEW (T1 review): a hostile hint whose per-file counts sum past `u64::MAX` must not
        // panic — this is the one function whose contract is degrade-never-panic (tools spec
        // §7), and a plain `.sum()` overflows (and panics, under the overflow checks `cargo
        // test` always builds with) the moment two entries add up past `u64::MAX`.
        let hint = serde_json::json!([
            { "path": "a.txt", "matches": u64::MAX },
            { "path": "b.txt", "matches": u64::MAX },
        ]);
        let evicted = Eviction {
            path: ".hephaestus/out/x.txt".to_string(),
            bytes: 100,
            tokens: 10,
        };
        let budget = PreviewBudget {
            head_lines: 0,
            tail_lines: 0,
            max_bytes: 500,
        };

        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "x" }),
            "",
            Some(&hint),
            &evicted,
            budget,
        );

        assert!(
            body.starts_with(&format!("[{} matches in 2 files", u64::MAX)),
            "the total must saturate at u64::MAX rather than panicking or silently wrapping: \
             {body}"
        );
    }

    #[test]
    fn evicted_search_keeps_the_partial_scan_warning() {
        let body = Grep.evicted_body(
            &serde_json::json!({"pattern":"x"}),
            "a:1:x\n[skipped 1 unreadable files]",
            Some(&serde_json::json!([{"path":"a","matches":1}])),
            &Eviction {
                path: "output.txt".into(),
                bytes: 100,
                tokens: 10,
            },
            PreviewBudget {
                head_lines: 0,
                tail_lines: 0,
                max_bytes: 500,
            },
        );
        assert!(body.contains("some paths were unreadable"));
    }

    #[test]
    fn evicted_body_with_an_empty_hint_falls_through_to_head_tail_not_a_self_contradiction() {
        // NEW (T1 review): `[]` parses to `Some(vec![])`, and the old code rendered
        // "[0 matches in 0 files — too large to show; ...]" — self-contradictory, since an
        // empty result cannot simultaneously be too large to show. An empty hint must degrade
        // the same way a missing one does.
        let hint = serde_json::json!([]);
        let full = "a.txt:1:needle\nb.txt:1:needle";
        let evicted = Eviction {
            path: ".hephaestus/out/x.txt".to_string(),
            bytes: 100,
            tokens: 10,
        };
        let budget = PreviewBudget {
            head_lines: 1,
            tail_lines: 1,
            max_bytes: 500,
        };

        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "needle" }),
            full,
            Some(&hint),
            &evicted,
            budget,
        );

        assert!(
            body.starts_with("[output too large:"),
            "an empty hint must degrade to the default head/tail preview, not claim 0 matches \
             in 0 files: {body}"
        );
        assert!(!body.contains("0 matches in 0 files"));
    }

    #[test]
    fn no_matches_note_escapes_a_newline_in_the_pattern() {
        // M4: a pattern containing a literal `\n` interpolated raw into the note broke the
        // crate's one-line-note convention (spec §8; `first_bracket_note` assumes a note is
        // exactly one line). Debug-formatting the pattern escapes `\n` to the two characters
        // `\` `n` rather than a real line break, and happens to reproduce the previous manual
        // quoting exactly for the common case (`{:?}` on a `&str` already wraps it in `"`).
        let dir = TempDir::new("grep-pattern-with-newline-in-note");
        dir.write("a.txt", "nothing relevant\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let out = Grep
            .execute(&context, serde_json::json!({ "pattern": "foo\nbar" }))
            .unwrap()
            .body;

        assert_eq!(
            out.lines().count(),
            1,
            "the note must stay one line: {out:?}"
        );
        assert_eq!(out, "[no matches for \"foo\\nbar\" under .]");
    }

    #[test]
    fn content_mode_line_count_excludes_trailing_bracket_notes() {
        // M6: `render_result`'s content-mode branch counted every line of `body`, including
        // trailing `[skipped N ... files]` notes, so 3 match lines plus one note line reported
        // "4 lines" instead of the 3 matches actually shown.
        let ok = ResultView::Ok {
            body: "a.txt:1:x\na.txt:2:y\na.txt:3:z\n[skipped 1 binary files]",
        };
        assert_eq!(Grep.render_result(&serde_json::json!({}), ok), "3 lines");
    }

    // ---- pathological eviction budget (Task 4 review I3) ----

    #[test]
    fn pathological_budget_keeps_only_notice_and_advice_shedding_all_variable_content() {
        // Spec §7's amended eviction-budget contract: `evicted_body`'s override may exceed
        // `max_bytes` only by the length of its mandatory notice and advice lines. Everything
        // variable — per-file lines AND the omission marker that used to be force-included
        // even when it didn't fit — must be shed instead.
        let hint = serde_json::json!([
            { "path": "a.txt", "matches": 1 },
            { "path": "b.txt", "matches": 1 },
            { "path": "c.txt", "matches": 1 },
        ]);
        let evicted = Eviction {
            path: ".hephaestus/out/tiny.txt".to_string(),
            bytes: 42,
            tokens: 5,
        };

        for max_bytes in [0usize, 10usize] {
            let budget = PreviewBudget {
                head_lines: 0,
                tail_lines: 0,
                max_bytes,
            };
            let body = Grep.evicted_body(
                &serde_json::json!({ "pattern": "x" }),
                "",
                Some(&hint),
                &evicted,
                budget,
            );
            let expected_notice = format!(
                "[3 matches in 3 files — too large to show; full output saved to {} ({})]",
                evicted.path,
                human_tokens(evicted.tokens)
            );
            let expected =
                format!("{expected_notice}\n[narrow with path or glob, or use mode=\"files\"]");
            assert_eq!(
                body, expected,
                "at max_bytes={max_bytes}, body must be exactly notice+advice with all \
                 variable content (per-file lines and the omission marker) shed"
            );
            assert!(!body.contains("a.txt") && !body.contains("b.txt") && !body.contains("c.txt"));
            assert!(
                !body.contains("more files"),
                "even the omission marker is shed: {body}"
            );
        }
    }

    // ---- seam path guarantee (Task 3's pattern) ----

    #[test]
    fn seam_calls_receive_exactly_resolve_of_cwd_and_path_arg() {
        let dir = TempDir::new("grep-path-guarantee");
        dir.write("sub/a.txt", "needle\n");
        let recording = RecordingFs::new();
        let context = ctx(dir.path(), &recording);

        Grep.execute(
            &context,
            serde_json::json!({ "pattern": "needle", "path": "sub" }),
        )
        .unwrap();

        let expected_root = crate::path::resolve(dir.path(), "sub");
        let expected_file = expected_root.join("a.txt");
        assert_eq!(
            recording.recorded_calls(),
            vec![
                ("stat", expected_root.clone()),
                ("read_dir", expected_root),
                ("read_file", expected_file),
            ]
        );
    }

    // ---- renderers ----

    #[test]
    fn render_call_formats_pattern_and_path() {
        assert_eq!(
            Grep.render_call(&serde_json::json!({ "pattern": "unwrap\\(", "path": "crates" })),
            "grep \"unwrap\\(\" in crates"
        );
    }

    #[test]
    fn render_call_omits_in_clause_when_path_is_absent() {
        assert_eq!(
            Grep.render_call(&serde_json::json!({ "pattern": "TODO" })),
            "grep \"TODO\""
        );
    }

    #[test]
    fn render_call_does_not_panic_on_malformed_args() {
        assert!(!Grep.render_call(&serde_json::json!({})).is_empty());
        assert!(!Grep.render_call(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn render_result_uses_the_bodys_note_in_files_and_count_mode() {
        let body_ok = ResultView::Ok {
            body: "a.txt\nb.txt\n[2 matches in 2 files]",
        };
        assert_eq!(
            Grep.render_result(&serde_json::json!({ "mode": "files" }), body_ok),
            "[2 matches in 2 files]"
        );

        let count_ok = ResultView::Ok {
            body: "a.txt:3\n[3 matches in 1 files]",
        };
        assert_eq!(
            Grep.render_result(&serde_json::json!({ "mode": "count" }), count_ok),
            "[3 matches in 1 files]"
        );
    }

    #[test]
    fn render_result_uses_a_line_count_in_content_mode() {
        let ok = ResultView::Ok {
            body: "a.txt:1:x\na.txt:2:y",
        };
        assert_eq!(Grep.render_result(&serde_json::json!({}), ok), "2 lines");
    }

    #[test]
    fn render_result_does_not_panic_on_malformed_args() {
        let failed = ResultView::Failed {
            class: hephaestus_events::ErrorClass::ToolFailure,
            message: "boom",
        };
        assert_eq!(Grep.render_result(&serde_json::Value::Null, failed), "boom");
    }

    // ---- args ----

    #[test]
    fn unknown_argument_is_invalid_args() {
        let dir = TempDir::new("grep-unknown-arg");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "x", "recursive": true }),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(err.message().contains("recursive"));
    }

    #[test]
    fn missing_root_is_a_failure_naming_the_path() {
        let dir = TempDir::new("grep-missing-root");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);

        let err = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "x", "path": "nope" }),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::ToolFailure);
        assert!(err.message().contains("nope"));
    }

    #[test]
    fn input_schema_serializes_identically_across_calls() {
        let a = serde_json::to_string(&Grep.input_schema()).unwrap();
        let b = serde_json::to_string(&Grep.input_schema()).unwrap();
        assert_eq!(a, b);
    }
}
