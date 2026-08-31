//! `render` — the unified-diff render, and file-boundary truncation (diffs-plan.md Task 4;
//! diffs.md §2.5 step 4, §5.6, §5.7). One entry point, [`render`], returning [`RenderResult`]
//! rather than [`crate::VcsStatus`] — the same narrowing `manifest.rs` and `snapshot.rs` already
//! made, for the identical reason: `VcsStatus` has no field for "here is the diff text".
//!
//! # Deviation from diffs.md §2.5 step 4's literal invocation, and why: `--full-index`
//!
//! §2.5 step 4 and §5.7 both list `git diff --no-ext-diff --no-textconv --no-color -M
//! --find-renames <base> <head> -- <paths…>` with no `--full-index`. This module adds it, and
//! the reason is §5.6's own ruling, not a style preference: "the text is still a VALID unified
//! diff" is what makes the truncated response worth returning at all, checked by `git apply
//! --check`. Verified empirically before writing this module: `git diff`'s default *abbreviated*
//! `index <old>..<new>` line on a binary file's `Binary files a/X and b/X differ` record makes
//! `git apply --check` fail outright — "cannot apply binary patch to 'X' without full index
//! line" — even though the record is `git`'s own, unmodified output. `--full-index` is what
//! keeps a real binary file's record, and this module's own synthetic single-hunk-too-large
//! notice (below), inside the set of things `git apply --check` accepts. Global Constraint 13:
//! diffs.md §2.5 step 4 and §5.7 are amended by this module's existence to include
//! `--full-index`, and the completion note names it.
//!
//! # File-boundary truncation, exactly
//!
//! `git diff`'s own output is a sequence of per-file records, each beginning with a line reading
//! `diff --git a/<path> b/<path>`. [`split_file_records`] finds those boundaries by string search
//! rather than by re-parsing `--numstat`/`--name-status` (this module does not call `manifest.rs`
//! at all — the two modules are independent per-invocation derivations, exactly as the module map
//! in diffs.md §1.4 lists them). [`truncate`] then walks the records in that order — which is
//! `git`'s own tree-traversal order, the same one `manifest.rs`'s two invocations share — packing
//! whole records until the next would overflow [`MAX_DIFF_BYTES`], and [`truncate_hunks`] applies
//! the identical whole-unit-at-a-boundary rule one level down, inside a single oversized record,
//! at `@@ ` hunk boundaries instead of `diff --git ` file boundaries.

use std::ffi::OsStr;
use std::path::Path;

use crate::ObjectId;
use crate::config::MAX_DIFF_BYTES;
use crate::git::{Git, Outcome};
use crate::status::bounded_detail;

/// [`render`]'s return channel — the diff text, or why there is none. See this module's top doc
/// comment for why it is not [`crate::VcsStatus`]. Exhaustive matches, no `_` arm (Global
/// Constraint 18).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RenderResult {
    /// `git diff` succeeded (exit 0, which `git diff` reports whether or not there are
    /// differences — verified empirically: only a real error, e.g. an unresolvable revision,
    /// exits non-zero).
    Rendered {
        /// The unified diff, raw and untruncated when it fits, file-boundary-truncated when it
        /// does not (see this module's top doc comment). Never post-processed beyond the lossy
        /// UTF-8 decode every `-z`-free text stream in this crate already takes (diffs-plan.md's
        /// own "Open questions" §Q7, applied here as it is in `manifest.rs`).
        text: String,
        /// `true` when whole files, or whole hunks within a single oversized file, were dropped
        /// to fit [`MAX_DIFF_BYTES`]. `text` is still a valid unified diff either way.
        truncated: bool,
        /// Files dropped entirely by truncation. `0` unless `truncated`.
        omitted_files: u32,
        /// The full, untruncated render's byte length — so a client can say how much it is not
        /// showing even when `truncated` is `false` (in which case this equals `text.len()`).
        total_bytes: u64,
    },
    /// `git` is not on `PATH`.
    GitUnavailable {
        /// A trimmed, bounded diagnostic — see [`bounded_detail`].
        detail: String,
    },
    /// The `git diff` invocation exceeded the snapshot timeout.
    Timeout,
    /// The invocation ran and failed, or `base`/`head` failed hex validation before it ran
    /// (Global Constraint 9).
    Failed {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
}

/// `git diff --no-ext-diff --no-textconv --no-color -M --find-renames --full-index <base>
/// <head> -- <paths…>` (diffs.md §2.5 step 4 as amended — see this module's top doc comment),
/// then file-boundary truncated to fit [`MAX_DIFF_BYTES`] (§5.6). `paths` narrows the render to
/// those repository-relative pathspecs; empty means every path in the diff. Every element of
/// `paths` lands after a literal `--`, which terminates option parsing before it (diffs.md §2.9)
/// — a path is one of the two kinds of string Global Constraint 9 allows into an argv, the other
/// being a validated hex object id, which `base`/`head` are checked against below. Total — never
/// panics, never returns `Result` (Global Constraint 17).
#[must_use]
pub fn render(root: &Path, base: &ObjectId, head: &ObjectId, paths: &[String]) -> RenderResult {
    let (base_hex, head_hex) = match (base.as_validated_hex(), head.as_validated_hex()) {
        (Some(b), Some(h)) => (b, h),
        _ => {
            return RenderResult::Failed {
                detail: "render: base/head failed hex validation (Global Constraint 9)".to_string(),
            };
        }
    };

    let git = Git::new(root);

    let mut args: Vec<&OsStr> = vec![
        OsStr::new("diff"),
        OsStr::new("--no-ext-diff"),
        OsStr::new("--no-textconv"),
        OsStr::new("--no-color"),
        OsStr::new("-M"),
        OsStr::new("--find-renames"),
        OsStr::new("--full-index"),
        OsStr::new(base_hex),
        OsStr::new(head_hex),
        OsStr::new("--"),
    ];
    for path in paths {
        args.push(OsStr::new(path.as_str()));
    }

    // Renders nothing, so the fixed identity/timestamp environment is inert here — `manifest.rs`
    // and `snapshot.rs`'s `probe_root` make the identical choice for the identical reason.
    let outcome = git.run(&args, 0);

    let stdout = match outcome {
        Outcome::Completed {
            code: Some(0),
            stdout,
            ..
        } => stdout,
        Outcome::Completed { stderr, .. } => {
            return RenderResult::Failed {
                detail: bounded_detail(&stderr),
            };
        }
        Outcome::TimedOut => return RenderResult::Timeout,
        Outcome::Spawn(err) => {
            return RenderResult::GitUnavailable {
                detail: bounded_detail(err.to_string().as_bytes()),
            };
        }
    };

    // Lossy decode once, up front — every byte-length accounting below (`MAX_DIFF_BYTES`,
    // `total_bytes`) is computed on this already-decoded `String`, not on `stdout`'s raw bytes.
    // A diff is overwhelmingly ASCII/UTF-8 (the unified-diff format's own punctuation is ASCII;
    // only file *content* inside a hunk can be non-UTF-8), so the rare case where lossy decoding
    // changes the byte count by a few replacement-character bytes is accepted as part of the
    // same §10 Q7 choice `manifest.rs` already makes, not a new one.
    let text = String::from_utf8_lossy(&stdout).into_owned();
    truncate(&text)
}

/// Applies §5.6's file-boundary truncation to an already-rendered diff. Free of `Git`/`Path` so
/// this module's own tests exercise it directly against synthetic diff text.
fn truncate(text: &str) -> RenderResult {
    let total_bytes = text.len() as u64;
    let records = split_file_records(text);

    let mut used: usize = 0;
    // `Cow` rather than `&str` — every ordinary record is a borrow straight out of `text`, but
    // the one "first record alone exceeds the budget" branch below builds an owned, hunk-
    // truncated `String` no borrow of `text` can produce. `Cow` keeps both in one `Vec` with no
    // second collection type and no `unsafe`/leaking trick to unify the element type.
    let mut included: Vec<std::borrow::Cow<'_, str>> = Vec::new();
    let mut truncated = false;
    let mut omitted_files: u32 = 0;

    for (idx, record) in records.iter().enumerate() {
        let record_len = record.len();
        if used + record_len > MAX_DIFF_BYTES {
            truncated = true;
            if used == 0 {
                // The very first record alone exceeds the whole budget: return it alone,
                // truncated at a hunk boundary within it (diffs.md §5.6), rather than an empty
                // response.
                let piece = truncate_hunks(record, MAX_DIFF_BYTES);
                included.push(std::borrow::Cow::Owned(piece));
                omitted_files = (records.len() - 1) as u32;
            } else {
                omitted_files = (records.len() - idx) as u32;
            }
            break;
        }
        included.push(std::borrow::Cow::Borrowed(*record));
        used += record_len;
    }

    let mut rendered_text = String::with_capacity(used);
    for piece in &included {
        rendered_text.push_str(piece);
    }
    RenderResult::Rendered {
        text: rendered_text,
        truncated,
        omitted_files,
        total_bytes,
    }
}

/// Splits `text` (a full `git diff` render) into its per-file records, at `diff --git ` line
/// boundaries, in `git`'s own order. A record's slice runs from its `diff --git ` line up to (not
/// including) the next one, or to the end of `text`.
fn split_file_records(text: &str) -> Vec<&str> {
    const MARKER: &str = "diff --git ";
    let mut boundaries: Vec<usize> = Vec::new();
    if text.starts_with(MARKER) {
        boundaries.push(0);
    }
    let mut search_from = 0;
    while let Some(pos) = text[search_from..].find("\ndiff --git ") {
        let boundary = search_from + pos + 1; // +1: skip the leading '\n', land on 'd'.
        boundaries.push(boundary);
        search_from = boundary + MARKER.len();
    }

    let mut records = Vec::with_capacity(boundaries.len());
    for (i, &start) in boundaries.iter().enumerate() {
        let end = boundaries.get(i + 1).copied().unwrap_or(text.len());
        records.push(&text[start..end]);
    }
    records
}

/// Truncates one over-budget file record at a hunk boundary (diffs.md §5.6): keeps the record's
/// preamble (`diff --git …` through the last line before the first `@@ ` hunk) plus whole hunks,
/// in order, until the next would exceed `budget`. If even the preamble alone exceeds `budget`,
/// or the record has no hunks to drop (already minimal — a rename-only or mode-only record, or
/// one already showing `Binary files … differ`), the record is returned unchanged: there is
/// nothing further to cut without leaving something dishonest or invalid behind. If the preamble
/// fits but not even its first hunk does, the response is the preamble with its `--- `/`+++ `
/// content lines replaced by a `Binary files … differ`-shaped notice (§5.6's own wording) — the
/// one line format `git apply --check` accepts in place of hunks at all (see this module's top
/// doc comment on `--full-index`).
fn truncate_hunks(record: &str, budget: usize) -> String {
    const HUNK_MARKER: &str = "@@ ";
    let hunk_start = if record.starts_with(HUNK_MARKER) {
        Some(0)
    } else {
        record.find("\n@@ ").map(|pos| pos + 1)
    };

    let Some(hunk_start) = hunk_start else {
        // No hunks at all in this record — nothing to truncate further.
        return record.to_string();
    };

    let preamble = &record[..hunk_start];
    let hunks_text = &record[hunk_start..];

    let mut hunk_boundaries: Vec<usize> = vec![0];
    let mut search_from = HUNK_MARKER.len();
    while let Some(pos) = hunks_text[search_from..].find("\n@@ ") {
        let boundary = search_from + pos + 1;
        hunk_boundaries.push(boundary);
        search_from = boundary + HUNK_MARKER.len();
    }

    let mut used = preamble.len();
    let mut included_hunks: Vec<&str> = Vec::new();
    for (i, &start) in hunk_boundaries.iter().enumerate() {
        let end = hunk_boundaries
            .get(i + 1)
            .copied()
            .unwrap_or(hunks_text.len());
        let hunk = &hunks_text[start..end];
        if used + hunk.len() > budget {
            break;
        }
        included_hunks.push(hunk);
        used += hunk.len();
    }

    if included_hunks.is_empty() {
        return binary_shaped_notice(preamble);
    }

    let mut out = String::with_capacity(used);
    out.push_str(preamble);
    for hunk in included_hunks {
        out.push_str(hunk);
    }
    out
}

/// Builds the "file header plus a `Binary files differ`-shaped notice" diffs.md §5.6 calls for
/// when even a record's first hunk cannot fit. Reuses the exact `a/<path>`/`b/<path>` tokens
/// `git`'s own `--- `/`+++ ` lines already carry (verbatim, whatever quoting `git` applied) —
/// rather than re-deriving a path from the `diff --git` header line, which is not reliably
/// splittable when a path contains a space. `git apply --check` accepts this exact line shape
/// (verified empirically, see this module's top doc comment) when it follows a `--full-index`
/// `index <old>..<new> <mode>` line, which `preamble` already carries unmodified.
fn binary_shaped_notice(preamble: &str) -> String {
    let mut meta_lines: Vec<&str> = Vec::new();
    let mut a_token: Option<&str> = None;
    let mut b_token: Option<&str> = None;
    for line in preamble.lines() {
        if let Some(rest) = line.strip_prefix("--- ") {
            a_token = Some(rest);
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            b_token = Some(rest);
        } else {
            meta_lines.push(line);
        }
    }

    let mut out = String::new();
    for line in &meta_lines {
        out.push_str(line);
        out.push('\n');
    }
    match (a_token, b_token) {
        (Some(a), Some(b)) => {
            out.push_str("Binary files ");
            out.push_str(a);
            out.push_str(" and ");
            out.push_str(b);
            out.push_str(" differ\n");
        }
        // No `--- `/`+++ ` lines were present at all, which should not happen for a record that
        // had a hunk to begin with — kept as a total fallback rather than a panic, per Global
        // Constraint 17's "never panics" even inside a private helper.
        _ => {
            out.push_str("Hephaestus: diff omitted, exceeds the render budget\n");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const TEST_TIMESTAMP: i64 = 1_700_000_000;

    struct TempDir {
        path: std::path::PathBuf,
    }

    static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let n = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("hephaestus-vcs-render-{label}-{pid}-{n}"));
            std::fs::create_dir_all(&path).expect("create TempDir");
            TempDir { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn describe(outcome: &Outcome) -> String {
        match outcome {
            Outcome::Completed {
                code,
                stdout,
                stderr,
            } => format!(
                "Completed {{ code: {code:?}, stdout: {} bytes, stderr: {} bytes }}",
                stdout.len(),
                stderr.len()
            ),
            Outcome::TimedOut => "TimedOut".to_string(),
            Outcome::Spawn(err) => format!("Spawn({err})"),
        }
    }

    fn run_git(dir: &Path, args: &[&str]) -> Outcome {
        let git = Git::new(dir);
        let owned: Vec<std::ffi::OsString> = args.iter().map(std::ffi::OsString::from).collect();
        let borrowed: Vec<&OsStr> = owned.iter().map(std::ffi::OsString::as_os_str).collect();
        git.run(&borrowed, TEST_TIMESTAMP)
    }

    fn init_repo(dir: &Path) {
        match run_git(dir, &["init"]) {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("git init failed in fixture: {}", describe(&other)),
        }
    }

    fn commit_all(dir: &Path, message: &str) -> String {
        match run_git(dir, &["add", "-A"]) {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("git add failed in fixture: {}", describe(&other)),
        }
        match run_git(dir, &["commit", "-m", message, "--allow-empty"]) {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("git commit failed in fixture: {}", describe(&other)),
        }
        match run_git(dir, &["rev-parse", "HEAD"]) {
            Outcome::Completed {
                code: Some(0),
                stdout,
                ..
            } => String::from_utf8(stdout)
                .expect("git rev-parse prints UTF-8")
                .trim()
                .to_string(),
            other => panic!("git rev-parse HEAD failed in fixture: {}", describe(&other)),
        }
    }

    fn expect_rendered(result: RenderResult) -> (String, bool, u32, u64) {
        match result {
            RenderResult::Rendered {
                text,
                truncated,
                omitted_files,
                total_bytes,
            } => (text, truncated, omitted_files, total_bytes),
            other => panic!("expected Rendered, got {other:?}"),
        }
    }

    /// Writes `patch_text` to a file under `TMPDIR` and runs `git apply --check` against a
    /// worktree checked out at `base_ref` — the exact validity proof diffs-plan.md Task 4 names
    /// as the point of this task: "the truncated output of a multi-megabyte synthetic change
    /// passes `git apply --check` — validity, not length."
    fn assert_git_apply_check_succeeds(dir: &Path, base_ref: &str, patch_text: &str) {
        let patch_path = dir.join("hephaestus-render-test.patch");
        std::fs::write(&patch_path, patch_text).expect("write patch fixture");

        match run_git(dir, &["checkout", "-q", base_ref, "--", "."]) {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!(
                "checking the worktree out at base failed: {}",
                describe(&other)
            ),
        }

        let git = Git::new(dir);
        let outcome = git.run(
            &[
                OsStr::new("apply"),
                OsStr::new("--check"),
                patch_path.as_os_str(),
            ],
            TEST_TIMESTAMP,
        );
        match outcome {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!(
                "git apply --check rejected the truncated diff: {}\n--- patch head ---\n{}",
                describe(&other),
                &patch_text[..patch_text.len().min(2000)]
            ),
        }
    }

    // ==== THE KEY TEST: truncated output of a multi-megabyte synthetic change passes
    // `git apply --check` — validity, not length ====

    #[test]
    fn truncated_multi_megabyte_change_passes_git_apply_check() {
        let dir = TempDir::new("apply-check");
        init_repo(dir.path());

        // Ten files, each with enough content that the whole change comfortably exceeds
        // `MAX_DIFF_BYTES` (4 MiB) once diffed — but each individual file's diff stays well
        // under the budget, so this exercises the *whole-file* truncation path (some files
        // included whole, the rest omitted), not the single-oversized-file hunk path (that one
        // has its own dedicated test below).
        for i in 0..10 {
            let lines: String = (0..20_000).map(|n| format!("file{i} line {n}\n")).collect();
            std::fs::write(dir.path().join(format!("big{i}.txt")), lines).unwrap();
        }
        let base = commit_all(dir.path(), "base");

        for i in 0..10 {
            let lines: String = (0..20_000)
                .map(|n| format!("file{i} line {n} MODIFIED\n"))
                .collect();
            std::fs::write(dir.path().join(format!("big{i}.txt")), lines).unwrap();
        }
        let head = commit_all(dir.path(), "head");

        let result = render(dir.path(), &ObjectId::new(&base), &ObjectId::new(head), &[]);
        let (text, truncated, omitted_files, total_bytes) = expect_rendered(result);

        assert!(truncated, "a multi-megabyte change must be truncated");
        assert!(omitted_files > 0);
        assert!(total_bytes > MAX_DIFF_BYTES as u64);
        assert!(text.len() <= MAX_DIFF_BYTES);
        assert!(!text.is_empty());

        assert_git_apply_check_succeeds(dir.path(), &base, &text);
    }

    // ==== a single file whose own diff exceeds the budget is truncated at a hunk boundary,
    // truncated: true, and the result still passes git apply --check ====

    #[test]
    fn single_oversized_file_is_hunk_truncated_and_still_apply_checks() {
        let dir = TempDir::new("hunk-truncate");
        init_repo(dir.path());

        // One file, many WIDELY separated multi-line blocks changed -> many hunks whose total
        // size exceeds `MAX_DIFF_BYTES` even though no single hunk does — the shape that
        // exercises "keep whole hunks until the next would overflow", not the "even the first
        // hunk is too big" collapse (that path is exercised directly against `truncate_hunks`
        // below, since building a real single->4MiB hunk fixture through `git` is unnecessary to
        // prove it). Sized empirically (measured with real `git diff --full-index` before this
        // was written) to a ~5.7 MB full render truncating to ~247 of 334 hunks — comfortably
        // past `MAX_DIFF_BYTES` (4 MiB) while keeping the hunk *count* low enough that this
        // test's own `git apply --check` verification (routed through this crate's one `Git`
        // runner, `SNAPSHOT_TIMEOUT`-bounded at 5s like every other invocation) finishes in well
        // under a second — a naive single-line-per-hunk fixture at this byte budget produces
        // tens of thousands of hunks and made `git apply --check` itself take 5+ seconds,
        // timing out against the very runner this test depends on.
        let line_count = 1_000_000;
        const BLOCK: usize = 500;
        const STRIDE: usize = 3000;
        let mut base_lines: Vec<String> = (0..line_count).map(|n| format!("line {n}")).collect();
        std::fs::write(
            dir.path().join("one-big-file.txt"),
            base_lines.join("\n") + "\n",
        )
        .unwrap();
        let base = commit_all(dir.path(), "base");

        // Touch a 500-line block every 3000 lines: far enough apart that hunks never merge, and
        // large enough per site that the byte budget is reached in hundreds of hunks, not tens
        // of thousands.
        let mut start = 0;
        while start + BLOCK < line_count {
            for k in 0..BLOCK {
                base_lines[start + k] = format!("line {} CHANGED", start + k);
            }
            start += STRIDE;
        }
        std::fs::write(
            dir.path().join("one-big-file.txt"),
            base_lines.join("\n") + "\n",
        )
        .unwrap();
        let head = commit_all(dir.path(), "head");

        let result = render(dir.path(), &ObjectId::new(&base), &ObjectId::new(head), &[]);
        let (text, truncated, omitted_files, total_bytes) = expect_rendered(result);

        assert!(truncated);
        assert_eq!(
            omitted_files, 0,
            "only one file changed, so nothing was OMITTED — it was truncated in place"
        );
        assert!(total_bytes > MAX_DIFF_BYTES as u64);
        assert!(text.len() <= MAX_DIFF_BYTES);
        assert!(text.starts_with("diff --git a/one-big-file.txt b/one-big-file.txt"));

        assert_git_apply_check_succeeds(dir.path(), &base, &text);
    }

    // ==== an external diff driver configured in the fixture's .git/config is NOT invoked ====

    #[test]
    fn external_diff_driver_is_not_invoked() {
        let dir = TempDir::new("ext-diff-driver");
        init_repo(dir.path());

        let sentinel = dir.path().join("driver-was-invoked.sentinel");
        let driver_script = dir.path().join("fake-diff-driver.sh");
        std::fs::write(
            &driver_script,
            format!(
                "#!/bin/sh\ntouch {}\ncat \"$2\"\n",
                sentinel.to_string_lossy()
            ),
        )
        .unwrap();
        std::os::unix::fs::PermissionsExt::set_mode(
            &mut std::fs::metadata(&driver_script).unwrap().permissions(),
            0o755,
        );
        // Wire the driver up two ways diffs.md §5.7 both cite: `.gitattributes` selecting a
        // named driver, and that driver's command configured in `.git/config` — the exact
        // combination a real hostile repository would ship.
        std::fs::write(dir.path().join(".gitattributes"), "*.txt diff=fake\n").unwrap();
        match run_git(
            dir.path(),
            &[
                "config",
                "diff.fake.command",
                &driver_script.to_string_lossy(),
            ],
        ) {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("git config failed in fixture: {}", describe(&other)),
        }

        std::fs::write(dir.path().join("watched.txt"), "before\n").unwrap();
        let base = commit_all(dir.path(), "base");
        std::fs::write(dir.path().join("watched.txt"), "after\n").unwrap();
        let head = commit_all(dir.path(), "head");

        let result = render(dir.path(), &ObjectId::new(base), &ObjectId::new(head), &[]);
        let (text, ..) = expect_rendered(result);

        assert!(
            !sentinel.exists(),
            "the configured external diff driver must never run (diffs.md §5.7)"
        );
        assert!(
            text.contains("-before") && text.contains("+after"),
            "the raw diff must still render via git's own textual diff: {text:?}"
        );
    }

    // ==== split_file_records / truncate / truncate_hunks unit tests (no repository needed) ====

    #[test]
    fn split_file_records_finds_every_boundary_in_order() {
        let text = "diff --git a/a b/a\nindex 1..2 100644\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n\
             diff --git a/b b/b\nindex 3..4 100644\n--- a/b\n+++ b/b\n@@ -1 +1 @@\n-p\n+q\n";
        let records = split_file_records(text);
        assert_eq!(records.len(), 2);
        assert!(records[0].starts_with("diff --git a/a b/a"));
        assert!(records[1].starts_with("diff --git a/b b/b"));
        assert_eq!(records[0].len() + records[1].len(), text.len());
    }

    #[test]
    fn truncate_returns_everything_untouched_when_under_budget() {
        let text = "diff --git a/a b/a\nindex 1..2 100644\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n";
        let (rendered, truncated, omitted, total_bytes) = expect_rendered(truncate(text));
        assert_eq!(rendered, text);
        assert!(!truncated);
        assert_eq!(omitted, 0);
        assert_eq!(total_bytes, text.len() as u64);
    }

    #[test]
    fn truncate_hunks_collapses_to_a_binary_shaped_notice_when_even_the_first_hunk_overflows() {
        let huge_hunk_body: String = (0..100).map(|n| format!("+padding line {n}\n")).collect();
        let record = format!(
            "diff --git a/x.txt b/x.txt\nindex {}..{} 100644\n--- a/x.txt\n+++ b/x.txt\n@@ -0,0 +1,100 @@\n{huge_hunk_body}",
            "a".repeat(40),
            "b".repeat(40),
        );

        // A budget that comfortably fits the preamble but not the (padded-huge) single hunk.
        let preamble_len = record.find("@@ ").unwrap();
        let budget = preamble_len + 10;

        let result = truncate_hunks(&record, budget);
        assert!(result.starts_with("diff --git a/x.txt b/x.txt"));
        assert!(
            result.contains("Binary files a/x.txt and b/x.txt differ"),
            "result was: {result:?}"
        );
        assert!(
            !result.contains("@@ "),
            "no hunk marker must survive: {result:?}"
        );
    }

    #[test]
    fn truncate_hunks_returns_a_record_with_no_hunks_unchanged() {
        // A rename-only record (similarity 100%, no content hunk at all).
        let record = "diff --git a/old.txt b/new.txt\nsimilarity index 100%\nrename from old.txt\nrename to new.txt\n";
        assert_eq!(truncate_hunks(record, 1), record);
    }
}
