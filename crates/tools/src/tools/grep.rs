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
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure};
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
    ) -> Result<String, ToolFailure> {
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

        let total_matches: usize = hits.iter().map(|h| h.match_idx.len()).sum();
        let num_files = hits.len();

        let mut body = if total_matches == 0 {
            format!("[no matches for \"{}\" under {display_root}]", args.pattern)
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

        Ok(body)
    }

    fn evicted_body(
        &self,
        args: &serde_json::Value,
        full: &str,
        evicted: &Eviction,
        budget: PreviewBudget,
    ) -> String {
        // Unlike `read`, the raw match list exists nowhere else once this preview replaces it
        // (spec §7), so the preview has to be a *lossless summary*, not a truncated excerpt —
        // per-file counts rather than a head/tail of the match list, which would describe two
        // directories out of four hundred (§11.4's own phrasing). The trait signature hands
        // this method `full: &str` and `args`, not a `ToolContext` — it cannot re-run the
        // search — so the per-file counts are recovered by parsing `full`, and `args["mode"]`
        // says which of the three output shapes it is in.
        let mode = args
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("content");
        let advice = "[narrow with path or glob, or use mode=\"files\"]";

        if mode == "files" {
            // `files` mode never recorded a per-file count, only "this file has at least one
            // match" — reporting a fabricated match count would be worse than reporting none.
            // But `execute`'s own footer line (`[{total} matches in {n} files]`) DOES carry the
            // real total; eviction used to throw it away along with every other `[`-prefixed
            // line, understating the result as "N files" with no match count at all. Recover it
            // when the footer is present and parses (Task 4 review M1) — never fabricate when
            // it is absent or malformed.
            let files: Vec<String> = full
                .lines()
                .filter(|l| !l.starts_with('['))
                .map(str::to_string)
                .collect();
            let notice = match parse_files_mode_footer(full) {
                Some((total, nfiles)) => format!(
                    "[{total} matches in {nfiles} files — too large to show; full output \
                     saved to {} ({})]",
                    evicted.path,
                    human_tokens(evicted.tokens)
                ),
                None => format!(
                    "[{} files — too large to show; full output saved to {} ({})]",
                    files.len(),
                    evicted.path,
                    human_tokens(evicted.tokens)
                ),
            };
            return clamp_evicted(&notice, &files, advice, budget);
        }

        let mut counts: Vec<(String, u64)> = if mode == "count" {
            parse_count_lines(full)
        } else {
            let context_gt_zero = args.get("context").and_then(|v| v.as_u64()).unwrap_or(0) > 0;
            parse_content_lines(full, context_gt_zero)
        };
        // Busiest files first: the file with the most matches is the most useful one to see
        // while deciding how to narrow, and it is what §11.4's worked example itself shows
        // (143, then 98, then 71 — strictly descending).
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let total: u64 = counts.iter().map(|(_, c)| c).sum();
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
            ResultView::Ok { body } => {
                let mode = args
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("content");
                if mode == "files" || mode == "count" {
                    first_bracket_note(body)
                        .unwrap_or_else(|| format!("{} lines", body.lines().count()))
                } else {
                    format!("{} lines", body.lines().count())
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

/// The plain `path:N:text` extractor: first colon in `line`, a digit run, a second colon —
/// with NO awareness of the `-N-` context-line shape at all. Match lines (`content_blocks`,
/// spec §8.5), `path` and `text` may contain almost anything; this takes the FIRST colon,
/// which is correct whenever `path` itself has no earlier colon (see
/// `colon_digit_colon_shape_inside_a_path_is_a_documented_residual_limitation` for the case
/// where it does).
///
/// Deliberately naive about hyphens: a real match line's own path can contain a
/// hyphen-digit-hyphen run (a date-named file, `2026-08-17.log`) that looks exactly like a
/// context line's `-N-` separator. Treating any such run as disqualifying — round 1's I2 fix —
/// silently dropped every match in a date-named file (Task 4 review round 2, C1: a worse class
/// of bug than the overcount it replaced, since it fires at the DEFAULT `context: 0` with no
/// context lines involved at all). This function never looks at hyphens, so it cannot make
/// that mistake; callers decide when hyphens matter (see `parse_content_lines`).
fn naive_colon_path(line: &str) -> Option<&str> {
    // Scans for the leftmost VALID `:<digits>:` occurrence — not just whether the very first
    // colon in the line happens to be one. A path containing an early colon that isn't itself
    // followed by digits (`weird:path.txt:5:content`, whose first colon precedes "path.txt")
    // must fall through to the next colon rather than give up entirely.
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b':' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && bytes[j] == b':' {
                return Some(&line[..i]);
            }
        }
        i += 1;
    }
    None
}

/// True if `line` contains a `-<digits>-` run ANYWHERE whose prefix (the text before that run's
/// opening `-`) is a path already confirmed real by some OTHER line's `naive_colon_path` — i.e.
/// a genuine match line for that file exists elsewhere in the body, which only a CONTEXT line
/// belonging to that same file would be prefixed with. Checks every such run in `line`, not
/// just the leftmost, because a context line can contain more than one hyphen-digit-hyphen
/// shape (its own `path-N-` prefix, plus perhaps a date inside its free-form text) and the
/// genuine one is not always leftmost — e.g. a context line for a date-named file itself,
/// `2026-08-17.log-9-...`, has an earlier, spurious `-08-` inside its own path before the real
/// `-9-` separator.
fn has_established_dash_prefix(line: &str, established: &std::collections::HashSet<&str>) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'-' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && bytes[j] == b'-' && established.contains(&line[..i])
            {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Tallies content-mode match lines (`path:N:text`) by path, ignoring context lines, `--`
/// separators, and bracket notes.
///
/// `context_gt_zero` mirrors the call's own `context` argument (spec §8.5).
///
/// At `context: 0` (the default, and the common case), `content_blocks` never emits a context
/// line or a `--` separator — EVERY non-bracket line unambiguously IS a match line — so this
/// uses `naive_colon_path` directly and never consults the `-<digits>-` shape at all (Task 4
/// review round 2, C1's binding constraint). Consulting it here would misclassify a match line
/// whose own path contains a hyphen-digit-hyphen run (a date-named file) as a phantom context
/// line, which is exactly the round-2 regression.
///
/// At `context > 0`, both context and match lines are possible, and EITHER can carry a
/// misleading shape: a context line's free-form text can contain a colon-digit-colon-shaped
/// timestamp (round 1's I2 phantom), and a match line's own path can contain a
/// hyphen-digit-hyphen-shaped date (round 2's C1 regression). Neither the colon-only rule nor
/// the hyphen-aware rule alone is safe, so this uses a two-pass classifier:
///
/// 1. Pass one collects `naive_colon_path`'s candidate for every non-bracket, non-`--` line
///    into `established` — including any phantom candidate from a context line's embedded
///    timestamp, since at this point nothing is confirmed yet, only candidates are gathered.
/// 2. Pass two accepts a line's naive candidate as a genuine match UNLESS the line ALSO
///    contains a `-<digits>-` run whose prefix is itself in `established`. This veto is sound
///    only under a precondition it does not itself check: that no OTHER established file's
///    path is a `-<digits>-`-prefixed substring of THIS line. The precondition fails for a
///    match line whose own path extends an established one that way — a match line for
///    `notes-1-draft.md` is wrongly vetoed as a phantom context line whenever `notes` is
///    itself an established match elsewhere in the body. This is a documented residual
///    (context > 0 only; the `context: 0` path above never consults this veto at all), not a
///    fact about `content_blocks`'s output in general.
///
/// This resolves both mandatory probes: the timestamp context line `a.txt-1-2026-08-17
/// 12:30:45 INFO boot` is vetoed by its `-1-` prefix ("a.txt") being established from the real
/// match line `a.txt:2:needle`; the date-named match line `2026-08-17.log:5:boom` has no
/// `-<digits>-` prefix that is itself established (its only such run, `-08-`, has prefix
/// "2026", which is not a real path), so it is accepted via the naive colon path.
fn parse_content_lines(full: &str, context_gt_zero: bool) -> Vec<(String, u64)> {
    let body_lines = || {
        full.lines()
            .filter(|line| *line != "--" && !line.starts_with('['))
    };

    let matches: Vec<&str> = if context_gt_zero {
        let established: std::collections::HashSet<&str> =
            body_lines().filter_map(naive_colon_path).collect();
        body_lines()
            .filter_map(|line| {
                let candidate = naive_colon_path(line)?;
                if has_established_dash_prefix(line, &established) {
                    None
                } else {
                    Some(candidate)
                }
            })
            .collect()
    } else {
        body_lines().filter_map(naive_colon_path).collect()
    };

    let mut tally: Vec<(String, u64)> = Vec::new();
    for path in matches {
        match tally.iter_mut().find(|(p, _)| p == path) {
            Some(entry) => entry.1 += 1,
            None => tally.push((path.to_string(), 1)),
        }
    }
    tally
}

/// Parses count-mode's own `path:N` lines directly — no ambiguity to resolve, unlike content
/// mode's `path:N:text`, since count mode's whole remainder after the path is the digit count.
fn parse_count_lines(full: &str) -> Vec<(String, u64)> {
    full.lines()
        .filter(|l| !l.starts_with('['))
        .filter_map(|line| {
            let colon = line.rfind(':')?;
            let (path, rest) = line.split_at(colon);
            let n: u64 = rest[1..].parse().ok()?;
            Some((path.to_string(), n))
        })
        .collect()
}

/// Recovers `(total_matches, num_files)` from `execute`'s own files-mode footer line
/// (`[{total} matches in {n} files]`, spec §8.5) by finding the ONE bracketed line in `full`
/// that parses against that exact grammar. `evicted_body`'s files-mode branch used to filter
/// out every `[`-prefixed line — including this one — and fall back to reporting only the file
/// count, discarding the real match total it had already computed (Task 4 review M1). Returns
/// `None`, never a guess, when no bracketed line parses — the honest-degradation rule that
/// governs every other eviction note in this file.
///
/// Scans every bracketed line rather than assuming the footer is the last one (Task 4 review
/// I4): `execute` appends `[skipped N binary files]` / `[skipped N unreadable files]` AFTER the
/// footer when either applies, so `.rev().find(...)` picked the skip note instead — which never
/// parses as the footer grammar (its first token is "skipped", not a number) and silently fell
/// back to under-reporting exactly when something was skipped. Skip notes are harmless to scan
/// past since only the genuine footer's shape ever parses successfully.
fn parse_files_mode_footer(full: &str) -> Option<(u64, usize)> {
    full.lines()
        .filter(|l| l.starts_with('[') && l.ends_with(']'))
        .find_map(parse_footer_shape)
}

/// The footer grammar itself: `[{total} matches in {n} files]`, token for token.
fn parse_footer_shape(line: &str) -> Option<(u64, usize)> {
    let inner = line.strip_prefix('[')?.strip_suffix(']')?;
    let mut parts = inner.split_whitespace();
    let total: u64 = parts.next()?.parse().ok()?;
    if parts.next()? != "matches" {
        return None;
    }
    if parts.next()? != "in" {
        return None;
    }
    let nfiles: usize = parts.next()?.parse().ok()?;
    if parts.next()? != "files" {
        return None;
    }
    if parts.next().is_some() {
        return None;
    }
    Some((total, nfiles))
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
            .unwrap();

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
            .unwrap();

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
            .unwrap();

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
            .unwrap();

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
            .unwrap();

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
            .unwrap();
        assert!(sensitive.starts_with("[no matches"));

        let insensitive = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "hello", "case_insensitive": true }),
            )
            .unwrap();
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
            .unwrap();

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
            .unwrap();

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
            .unwrap();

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
            .unwrap();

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
            .unwrap();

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
            .unwrap();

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
            .unwrap();

        assert_eq!(
            out,
            "b/y.txt:1:needle too\n[skipped 1 unreadable directories]"
        );
    }

    #[test]
    fn unreadable_subdirectory_note_survives_evicted_body_parsing() {
        // The new note is bracketed like every other skip note, so it must be inert to both
        // eviction parsers: `parse_files_mode_footer`'s grammar filter (only the exact
        // `[{total} matches in {n} files]` shape parses; everything else, including this note,
        // is scanned past) and `parse_content_lines`/`parse_count_lines`'s
        // `!line.starts_with('[')` content-mode filters.
        let full = "a.txt\nb.txt\n[3 matches in 2 files]\n[skipped 1 unreadable directories]";
        assert_eq!(parse_files_mode_footer(full), Some((3, 2)));

        let full_count =
            "a.txt:3\nb.txt:1\n[4 matches in 2 files]\n[skipped 1 unreadable directories]";
        assert_eq!(
            parse_count_lines(full_count),
            vec![("a.txt".to_string(), 3), ("b.txt".to_string(), 1)]
        );

        let full_content = "a.txt:1:needle\nb.txt:1:needle\n[skipped 1 unreadable directories]";
        assert_eq!(
            parse_content_lines(full_content, false),
            vec![("a.txt".to_string(), 1), ("b.txt".to_string(), 1)]
        );
    }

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
            .unwrap();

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
            .unwrap();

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
        let full = Grep
            .execute(&context, serde_json::json!({ "pattern": "needle" }))
            .unwrap();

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
            &full,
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
    fn evicted_body_on_count_mode_output_reuses_its_own_counts() {
        let full = "a.txt:3\nb.txt:7\nc.txt:1\n[11 matches in 3 files]";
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
            &serde_json::json!({ "pattern": "x", "mode": "count" }),
            full,
            &evicted,
            budget,
        );

        assert!(body.starts_with("[11 matches in 3 files"));
        assert!(body.contains("b.txt: 7"));
        assert!(body.ends_with("[narrow with path or glob, or use mode=\"files\"]"));
    }

    #[test]
    fn evicted_body_on_files_mode_output_lists_names_without_fabricating_counts() {
        // No footer line at all — the honest-degradation path (Task 4 review M1): with no
        // total to recover, the notice must not claim a match count it never had.
        let full = "a.txt\nb.txt\nc.txt";
        let evicted = Eviction {
            path: ".hephaestus/out/def.txt".to_string(),
            bytes: 100,
            tokens: 50,
        };
        let budget = PreviewBudget {
            head_lines: 0,
            tail_lines: 0,
            max_bytes: 500,
        };

        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "x", "mode": "files" }),
            full,
            &evicted,
            budget,
        );

        assert!(body.starts_with("[3 files"));
        assert!(
            !body.contains("matches"),
            "no footer to recover a total from: {body}"
        );
        assert!(
            !body.contains(": "),
            "files mode has no counts to report: {body}"
        );
        assert!(body.contains("a.txt"));
        assert!(body.ends_with("[narrow with path or glob, or use mode=\"files\"]"));
    }

    #[test]
    fn evicted_body_on_files_mode_recovers_the_real_total_from_the_footer() {
        // `execute` recorded 7 matches across 3 files; eviction used to filter out the footer
        // that carries that total along with every other `[`-prefixed line, understating the
        // result as "3 files" with no match count at all (Task 4 review M1). total != nfiles
        // here specifically so a fix that merely echoed `files.len()` back cannot pass.
        let full = "a.txt\nb.txt\nc.txt\n[7 matches in 3 files]";
        let evicted = Eviction {
            path: ".hephaestus/out/def.txt".to_string(),
            bytes: 100,
            tokens: 50,
        };
        let budget = PreviewBudget {
            head_lines: 0,
            tail_lines: 0,
            max_bytes: 500,
        };

        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "x", "mode": "files" }),
            full,
            &evicted,
            budget,
        );

        assert!(body.starts_with("[7 matches in 3 files"));
        assert!(body.contains("(~50 tokens)"), "single tilde only: {body}");
        assert!(
            !body.contains("~~"),
            "double tilde in eviction notice: {body}"
        );
        assert!(
            !body.contains(": "),
            "the per-file listing itself still carries no counts: {body}"
        );
        assert!(body.contains("a.txt"));
        assert!(body.ends_with("[narrow with path or glob, or use mode=\"files\"]"));
    }

    #[test]
    fn evicted_body_on_files_mode_does_not_fabricate_a_total_from_an_unparseable_footer() {
        // A bracket line that is present but does not match the exact
        // `[{total} matches in {n} files]` shape must not be mistaken for the footer — the
        // honest-degradation rule (never guess) applies to malformed footers too, not just
        // absent ones.
        let full = "a.txt\nb.txt\n[weird note]";
        let evicted = Eviction {
            path: ".hephaestus/out/def.txt".to_string(),
            bytes: 100,
            tokens: 50,
        };
        let budget = PreviewBudget {
            head_lines: 0,
            tail_lines: 0,
            max_bytes: 500,
        };

        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "x", "mode": "files" }),
            full,
            &evicted,
            budget,
        );

        assert!(
            body.starts_with("[2 files"),
            "falls back to the file count: {body}"
        );
        assert!(!body.contains("matches"));
    }

    #[test]
    fn parse_files_mode_footer_finds_the_footer_even_when_a_skip_note_follows_it() {
        // Task 4 review round 2, I4: `execute` appends `[skipped N binary files]` AFTER the
        // `[T matches in M files]` footer whenever anything was skipped, but the old
        // `parse_files_mode_footer` took the LAST bracket line — the skip note, not the footer
        // — so recovery silently failed exactly when something was skipped. Fixed by scanning
        // every bracket line for the one that parses as the footer's exact grammar, regardless
        // of position.
        let full = "a.txt\nb.txt\n[3 matches in 2 files]\n[skipped 1 binary files]";
        assert_eq!(
            parse_files_mode_footer(full),
            Some((3, 2)),
            "the footer must be found even with a skip note after it"
        );
    }

    #[test]
    fn evicted_body_on_files_mode_recovers_the_total_past_a_trailing_binary_skip_note() {
        // I4's end-to-end case, built from a real `execute()` run: a binary file mixed in
        // triggers a `[skipped 1 binary files]` note AFTER the real footer, and the total must
        // still be recovered rather than silently falling back to the file count.
        let dir = TempDir::new("grep-eviction-files-skip-note");
        dir.write("a.txt", "needle\nneedle again\n");
        dir.write("b.txt", "needle\n");
        dir.write("c.bin", "needle\0binary");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);
        let full = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "needle", "mode": "files" }),
            )
            .unwrap();
        assert_eq!(
            full,
            "a.txt\nb.txt\n[3 matches in 2 files]\n[skipped 1 binary files]"
        );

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
            &full,
            &evicted,
            budget,
        );

        assert!(
            body.starts_with("[3 matches in 2 files"),
            "recovered despite the trailing skip note: {body}"
        );
    }

    // ---- evicted_body content-line discriminator (Task 4 review I2, round 2 C1) ----

    #[test]
    fn evicted_body_does_not_tally_a_phantom_file_from_a_timestamp_context_line_at_context_2() {
        // Round 1's I2 probe, rebuilt at context:2 (the reviewer's mandated combo) with a
        // richer fixture so the timestamp line is genuinely a CONTEXT line surrounded by real
        // content, not the whole file. A context line's free-form TEXT happens to contain a
        // `12:30:45`-shaped timestamp; the naive colon-only rule alone would mistake it for a
        // match line's `:N:` separator and tally a phantom file.
        let dir = TempDir::new("grep-eviction-timestamp-context");
        dir.write(
            "a.txt",
            "line0 filler\n2026-08-17 12:30:45 INFO boot\nneedle\nline3 filler\n",
        );
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);
        let full = Grep
            .execute(
                &context,
                serde_json::json!({ "pattern": "needle", "context": 2 }),
            )
            .unwrap();
        assert_eq!(
            full,
            "a.txt-1-line0 filler\n\
             a.txt-2-2026-08-17 12:30:45 INFO boot\n\
             a.txt:3:needle\n\
             a.txt-4-line3 filler"
        );

        let evicted = Eviction {
            path: ".hephaestus/out/aa.txt".to_string(),
            bytes: 100,
            tokens: 10,
        };
        let budget = PreviewBudget {
            head_lines: 0,
            tail_lines: 0,
            max_bytes: 500,
        };

        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "needle", "context": 2 }),
            &full,
            &evicted,
            budget,
        );

        let expected_notice = format!(
            "[1 matches in 1 files — too large to show; full output saved to {} ({})]",
            evicted.path,
            human_tokens(evicted.tokens)
        );
        assert_eq!(
            body,
            format!(
                "{expected_notice}\na.txt: 1\n[narrow with path or glob, or use mode=\"files\"]"
            ),
            "exactly one file, one match — no phantom entry from the timestamp text"
        );
    }

    #[test]
    fn evicted_body_does_not_drop_date_named_match_lines_at_the_default_context_zero() {
        // Task 4 review round 2, C1's critical regression, built from a real `execute()` run.
        // At the default `context: 0` there are no context lines and no `--` separators at all
        // (spec §8.5) — every non-bracket line unambiguously IS a match line — so a match
        // line's own hyphen-digit-hyphen-shaped path (a date-named file) must never be treated
        // as a competing context-line separator. Two date-named files, so a fix that merely
        // stops dropping the first one but merges both into a phantom cannot pass either.
        let dir = TempDir::new("grep-eviction-date-named-file");
        dir.write("2026-08-17.log", "boom\nboom again\n");
        dir.write("2026-08-18.log", "boom\n");
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);
        let full = Grep
            .execute(&context, serde_json::json!({ "pattern": "boom" }))
            .unwrap();
        assert_eq!(
            full,
            "2026-08-17.log:1:boom\n2026-08-17.log:2:boom again\n2026-08-18.log:1:boom"
        );

        let evicted = Eviction {
            path: ".hephaestus/out/dates.txt".to_string(),
            bytes: 100,
            tokens: 12,
        };
        let budget = PreviewBudget {
            head_lines: 0,
            tail_lines: 0,
            max_bytes: 500,
        };

        let body = Grep.evicted_body(
            &serde_json::json!({ "pattern": "boom" }),
            &full,
            &evicted,
            budget,
        );

        let expected_notice = format!(
            "[3 matches in 2 files — too large to show; full output saved to {} ({})]",
            evicted.path,
            human_tokens(evicted.tokens)
        );
        assert_eq!(
            body,
            format!(
                "{expected_notice}\n2026-08-17.log: 2\n2026-08-18.log: 1\n\
                 [narrow with path or glob, or use mode=\"files\"]"
            ),
            "neither date-named file's matches may be dropped or merged: {body}"
        );
    }

    #[test]
    fn colon_containing_path_without_a_digit_colon_shape_parses_correctly_at_context_0() {
        // Paths may legally contain colons on Unix. `naive_colon_path` only breaks when a
        // colon-digit-colon shape appears inside the path text itself (see the
        // residual-limitation test below), which "weird:path.txt" does not: its lone colon is
        // followed by a non-digit, so it is never mistaken for a `:N:` separator.
        let full = "weird:path.txt:5:content\nweird:path.txt:9:more";
        let tally = parse_content_lines(full, false);
        assert_eq!(tally, vec![("weird:path.txt".to_string(), 2)]);
    }

    #[test]
    fn colon_digit_colon_shape_inside_a_path_is_a_documented_residual_limitation() {
        // GNU grep's `path:line:text` format has no escaping (spec §8.5). When `path` itself
        // contains a `:<digits>:`-shaped substring — e.g. a file literally named
        // "notes:1:draft.txt" — `naive_colon_path` cannot distinguish that substring from the
        // genuine `:<line>:` separator that follows it, and truncates the path to "notes"
        // instead of the true "notes:1:draft.txt". This is a bounded, documented residual of a
        // genuinely ambiguous grammar — not a phantom-by-default failure like the C1/I2 bugs
        // fixed elsewhere in this file, since ordinary colon-containing paths without this
        // exact shape are handled correctly (previous test).
        let full = "notes:1:draft.txt:5:some text";
        let tally = parse_content_lines(full, false);
        assert_eq!(
            tally,
            vec![("notes".to_string(), 1)],
            "documents the residual truncation rather than asserting correctness"
        );
    }

    // ---- pathological eviction budget (Task 4 review I3) ----

    #[test]
    fn pathological_budget_keeps_only_notice_and_advice_shedding_all_variable_content() {
        // Spec §7's amended eviction-budget contract: `evicted_body`'s override may exceed
        // `max_bytes` only by the length of its mandatory notice and advice lines. Everything
        // variable — per-file lines AND the omission marker that used to be force-included
        // even when it didn't fit — must be shed instead.
        let full = "a.txt:1:x\nb.txt:1:y\nc.txt:1:z\n[3 matches in 3 files]";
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
                full,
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
