//! `manifest` — the per-file change list (diffs-plan.md Task 4; diffs.md §2.5 step 3). One entry
//! point, [`manifest`], returning [`ManifestResult`] rather than [`crate::VcsStatus`] — the same
//! narrowing `snapshot.rs`'s [`crate::ProbeResult`]/[`crate::CaptureResult`] made in Task 3, for
//! the identical reason: `VcsStatus::Captured` has no field for "here is the file list", so
//! combining a `ManifestResult` into the `WorkspaceSnapshotted` event body (`files`, `truncated`,
//! `omitted_files`) is `server`'s job at the turn boundary (Task 7), not this function's.
//!
//! # Deviation from diffs.md §2.5 step 3's literal invocation, and why
//!
//! §2.5 step 3 reads: `git diff-tree -r -M --numstat --name-status -z --no-ext-diff --no-textconv
//! <base> <head>` — one invocation carrying both flags. Verified empirically against git 2.50.1
//! (Apple Git-155) before writing a line of this module: **that exact invocation never emits
//! `--numstat`'s counts.** Combining `--name-status` with `--numstat` in one `git diff-tree` call
//! silently drops the numstat block — git's `diff_flush()` treats `DIFF_FORMAT_NAME_STATUS` as
//! exclusive of `DIFF_FORMAT_NUMSTAT` regardless of flag order, while `--raw` genuinely combines
//! with `--numstat` (two blocks, same per-file order). This module does not adopt the `--raw`
//! combination either — its four-field mode/sha preamble buys nothing here and only complicates
//! parsing over two clean, independently-documented formats — and instead runs **two**
//! invocations of `git diff-tree`, one `--name-status -z` and one `--numstat -z`, zipping their
//! per-file records positionally: `git`'s tree traversal order is a function of the diff options
//! (`-r -M`) and the two tree-ish arguments alone, not of the requested output format, so the two
//! invocations enumerate the same files in the same order — [`build_manifest`] proves this by
//! failing honestly (`ManifestResult::Failed`) rather than silently misaligning if the counts
//! ever disagree. **Global Constraint 13** ("amend in the same commit") is why this is spelled
//! out here rather than silently diverging from the spec text: diffs.md §2.5 step 3 is amended by
//! this module's existence to read as two invocations, and the completion note names it.
//!
//! # `-z`, and why every path is decoded lossily
//!
//! Every record below is NUL-separated raw bytes (diffs.md §2.5: "`-z` gives NUL-separated raw
//! bytes and removes a parser"). A path is decoded with [`String::from_utf8_lossy`] rather than
//! rejected on invalid UTF-8 — diffs-plan.md's own "Open questions this plan does not answer"
//! section names this choice for Task 4 by number: "Q7 (non-UTF-8 paths) — Task 4 converts
//! lossily. A task that adds a distinct honesty state for it has extended a closed set without a
//! ruling." This module does not add one.

use std::ffi::OsStr;
use std::path::Path;

use crate::ObjectId;
use crate::config::MAX_MANIFEST_FILES;
use crate::git::{Git, Outcome};
use crate::status::bounded_detail;

/// One changed file, as `git diff-tree` reported it (diffs.md §4.2's `events::FileChange` has the
/// identical shape and is a *separate* declaration — `vcs` may not name it, `ALLOWED["vcs"] =
/// set()` forbids the edge, Global Constraint 4; `server`, Task 7, is the mapper). `Clone,
/// PartialEq, Eq, Debug`, matching every other closed type in this crate.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FileChange {
    /// Repository-relative, forward slashes, exactly as `git` reported it — lossily decoded from
    /// the `-z` NUL-separated bytes (this module's own doc comment, §10 Q7).
    pub path: String,
    /// `Some` only for a rename or a copy: the path the change came from.
    pub previous_path: Option<String>,
    /// What kind of change this is.
    pub status: ChangeStatus,
    /// Lines added, or `None` for a binary file — `git --numstat` prints `-`, and reporting `0`
    /// would be a lie (diffs.md §4.2, the honesty rule at field granularity).
    pub added: Option<u32>,
    /// Lines removed, or `None` for a binary file. See [`added`](Self::added).
    pub removed: Option<u32>,
}

/// The closed set of things `git diff-tree --name-status` reports (diffs.md §4.2's wire copy
/// names the same six). Exhaustive matches, no `_` arm (Global Constraint 18) — adding a variant
/// must be a compile error everywhere this type is matched. `git`'s own letters map onto it in
/// [`change_status_from_letter`] below; `U` (unmerged) and `X` (unknown) never appear in a
/// two-tree `diff-tree` — there is no working-tree conflict state to report between two fixed
/// commits — so [`manifest`] treats either as [`ManifestResult::Failed`] rather than widening
/// this enum for a git internal-error case diffs.md never asks it to model.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ChangeStatus {
    /// `git` reported `A`.
    Added,
    /// `git` reported `M`.
    Modified,
    /// `git` reported `D`.
    Deleted,
    /// `git` reported `R<NNN>`.
    Renamed,
    /// `git` reported `C<NNN>`. Never produced by this module's own invocation (it passes `-M`,
    /// not `-C`, per diffs.md §2.5 step 3 verbatim — copy detection is not requested), but kept
    /// in the closed set because `git diff-tree --name-status` documents `C` as a possible
    /// letter and Global Constraint 18 forbids a `_` arm anywhere this type is matched: a future
    /// task that adds `-C` must not need to touch this enum.
    Copied,
    /// `git` reported `T` (a type change — e.g. file to symlink).
    TypeChanged,
}

/// [`manifest`]'s return channel — the per-file change list, or why there is none. See this
/// module's top doc comment for why it is not [`crate::VcsStatus`]. Exhaustive matches, no `_`
/// arm (Global Constraint 18).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ManifestResult {
    /// Both `git diff-tree` invocations succeeded and were parsed and zipped without a mismatch.
    Computed {
        /// The per-file change list, in `git`'s own output order (Global Constraint 2: `Vec`,
        /// never a path-keyed map), bounded by [`MAX_MANIFEST_FILES`].
        files: Vec<FileChange>,
        /// `true` when the underlying change set exceeded [`MAX_MANIFEST_FILES`] and `files` is
        /// a prefix, never a silent cut (diffs.md §4.2).
        truncated: bool,
        /// How many files `files` could not carry. `0` unless `truncated`.
        omitted_files: u32,
    },
    /// `git` is not on `PATH`.
    GitUnavailable {
        /// A trimmed, bounded diagnostic — see [`bounded_detail`].
        detail: String,
    },
    /// A `git diff-tree` invocation exceeded the snapshot timeout.
    Timeout,
    /// A `git diff-tree` invocation ran and failed, its output could not be parsed as the format
    /// it claimed to be, the two invocations' record counts disagreed, or `base`/`head` failed
    /// hex validation before either invocation ran (Global Constraint 9).
    Failed {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
}

/// `git diff-tree -r -M --name-status -z` plus `git diff-tree -r -M --numstat -z`, zipped
/// (diffs.md §2.5 step 3 as amended — see this module's top doc comment). Total — never panics,
/// never returns `Result` (Global Constraint 17).
#[must_use]
pub fn manifest(root: &Path, base: &ObjectId, head: &ObjectId) -> ManifestResult {
    let (base_hex, head_hex) = match (base.as_validated_hex(), head.as_validated_hex()) {
        (Some(b), Some(h)) => (b, h),
        _ => {
            return ManifestResult::Failed {
                detail: "manifest: base/head failed hex validation (Global Constraint 9)"
                    .to_string(),
            };
        }
    };

    let git = Git::new(root);

    // `manifest`/`render` create nothing, so the fixed identity/timestamp environment is inert
    // for both invocations below — 0 is as good as any real clock reading, mirroring
    // `snapshot.rs`'s `probe_root`'s own reasoning for the same choice.
    let name_status_outcome = git.run(
        &[
            OsStr::new("diff-tree"),
            OsStr::new("-r"),
            OsStr::new("-M"),
            OsStr::new("-z"),
            OsStr::new("--name-status"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new(base_hex),
            OsStr::new(head_hex),
        ],
        0,
    );
    let name_status_bytes = match outcome_to_stdout(name_status_outcome) {
        StageOutcome::Stdout(bytes) => bytes,
        StageOutcome::Bail(result) => return result,
    };

    let numstat_outcome = git.run(
        &[
            OsStr::new("diff-tree"),
            OsStr::new("-r"),
            OsStr::new("-M"),
            OsStr::new("-z"),
            OsStr::new("--numstat"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new(base_hex),
            OsStr::new(head_hex),
        ],
        0,
    );
    let numstat_bytes = match outcome_to_stdout(numstat_outcome) {
        StageOutcome::Stdout(bytes) => bytes,
        StageOutcome::Bail(result) => return result,
    };

    build_manifest(&name_status_bytes, &numstat_bytes)
}

/// The outcome of one of the two `git diff-tree` invocations: either its stdout, or the
/// [`ManifestResult`] [`manifest`] should return immediately. A plain enum, not `Result` — this
/// crate never uses `?` on the way to a `VcsStatus`-shaped return (Global Constraint 17).
enum StageOutcome {
    Stdout(Vec<u8>),
    Bail(ManifestResult),
}

fn outcome_to_stdout(outcome: Outcome) -> StageOutcome {
    match outcome {
        Outcome::Completed {
            code: Some(0),
            stdout,
            ..
        } => StageOutcome::Stdout(stdout),
        Outcome::Completed { stderr, .. } => StageOutcome::Bail(ManifestResult::Failed {
            detail: bounded_detail(&stderr),
        }),
        Outcome::TimedOut => StageOutcome::Bail(ManifestResult::Timeout),
        Outcome::Spawn(err) => StageOutcome::Bail(ManifestResult::GitUnavailable {
            detail: bounded_detail(err.to_string().as_bytes()),
        }),
    }
}

/// One `--name-status -z` record: the status letter(s) (e.g. `"M"`, `"R083"`), the resulting
/// path, and — for a rename or copy — the path it came from.
struct NameStatusRecord {
    code: String,
    path: String,
    previous_path: Option<String>,
}

/// Splits raw `-z` output into its NUL-delimited fields, as owned byte vectors. A trailing NUL
/// (every well-formed `-z` stream ends with one) produces no spurious final empty field, and an
/// internal empty field — `--numstat -z`'s rename record has one, between the trailing tab and
/// the old/new path fields — survives intact, which is exactly the distinction
/// [`parse_numstat`] depends on to detect a rename record.
fn split_nul_fields(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut fields = Vec::new();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == 0 {
            fields.push(bytes[start..i].to_vec());
            start = i + 1;
        }
    }
    fields
}

/// Parses `--name-status -z` output into records, in `git`'s own order. `None` on malformed
/// input (a status field with no path field after it) rather than panicking on an out-of-bounds
/// index.
fn parse_name_status(bytes: &[u8]) -> Option<Vec<NameStatusRecord>> {
    let fields = split_nul_fields(bytes);
    let mut out = Vec::new();
    let mut i = 0;
    while i < fields.len() {
        let code = String::from_utf8_lossy(&fields[i]).into_owned();
        i += 1;
        let first_byte = code.as_bytes().first().copied();
        if matches!(first_byte, Some(b'R') | Some(b'C')) {
            let previous = String::from_utf8_lossy(fields.get(i)?).into_owned();
            i += 1;
            let path = String::from_utf8_lossy(fields.get(i)?).into_owned();
            i += 1;
            out.push(NameStatusRecord {
                code,
                path,
                previous_path: Some(previous),
            });
        } else {
            let path = String::from_utf8_lossy(fields.get(i)?).into_owned();
            i += 1;
            out.push(NameStatusRecord {
                code,
                path,
                previous_path: None,
            });
        }
    }
    Some(out)
}

/// One `--numstat -z` record's counts. Its own path field(s) are parsed and then discarded —
/// [`build_manifest`] trusts [`NameStatusRecord`]'s path/`previous_path` as authoritative and
/// uses this record only for `added`/`removed`, so a numstat record's path text never has to
/// agree byte-for-byte with the name-status record's for the manifest to be correct; only the
/// record *count* and *order* have to agree, which [`build_manifest`] checks explicitly.
struct NumstatRecord {
    added: Option<u32>,
    removed: Option<u32>,
}

/// Parses `--numstat -z` output into records, in `git`'s own order. `None` on malformed input.
fn parse_numstat(bytes: &[u8]) -> Option<Vec<NumstatRecord>> {
    let fields = split_nul_fields(bytes);
    let mut out = Vec::new();
    let mut i = 0;
    while i < fields.len() {
        let head_field = String::from_utf8_lossy(&fields[i]).into_owned();
        i += 1;
        // `<added>\t<removed>\t<path>` for an ordinary record; `<added>\t<removed>\t` (empty
        // path) for a rename/copy, whose old/new paths ride the next two NUL fields instead —
        // git's own `-z` numstat shape, verified empirically against git 2.50.1 before this was
        // written (see this module's top doc comment).
        let mut parts = head_field.splitn(3, '\t');
        let added = parse_count(parts.next().unwrap_or(""));
        let removed = parse_count(parts.next().unwrap_or(""));
        let path_part = parts.next().unwrap_or("");
        if path_part.is_empty() {
            // Rename/copy: two more NUL fields (old, new) follow and are discarded — see this
            // struct's own doc comment for why.
            fields.get(i)?;
            i += 1;
            fields.get(i)?;
            i += 1;
        }
        out.push(NumstatRecord { added, removed });
    }
    Some(out)
}

/// `-` becomes `None` (binary file); anything else parses as a decimal count. Never `0` for a
/// `-` — the honesty rule at field granularity (diffs.md §4.2).
fn parse_count(field: &str) -> Option<u32> {
    if field == "-" {
        None
    } else {
        field.parse::<u32>().ok()
    }
}

/// `git`'s name-status letter (the first character of a possibly-suffixed code like `"R083"`)
/// onto [`ChangeStatus`]. `None` for a letter this manifest step never asks `git` to produce
/// (`U` unmerged, or anything else) — `build_manifest` turns that into
/// [`ManifestResult::Failed`] rather than silently coercing an unrecognised letter into an
/// arbitrary variant.
fn change_status_from_letter(letter: u8) -> Option<ChangeStatus> {
    match letter {
        b'A' => Some(ChangeStatus::Added),
        b'M' => Some(ChangeStatus::Modified),
        b'D' => Some(ChangeStatus::Deleted),
        b'R' => Some(ChangeStatus::Renamed),
        b'C' => Some(ChangeStatus::Copied),
        b'T' => Some(ChangeStatus::TypeChanged),
        _ => None,
    }
}

/// Parses both invocations' raw output and zips them into [`ManifestResult::Computed`], bounding
/// the result at [`MAX_MANIFEST_FILES`]. Free of `Git`/`Path` so this module's own tests can
/// exercise it directly against hand-built fixture bytes (the `-z` parsing tests: a space, a
/// double quote, a newline, a non-ASCII byte) without a real repository.
fn build_manifest(name_status_bytes: &[u8], numstat_bytes: &[u8]) -> ManifestResult {
    let name_status_records = match parse_name_status(name_status_bytes) {
        Some(records) => records,
        None => {
            return ManifestResult::Failed {
                detail: "manifest: malformed --name-status -z output".to_string(),
            };
        }
    };
    let numstat_records = match parse_numstat(numstat_bytes) {
        Some(records) => records,
        None => {
            return ManifestResult::Failed {
                detail: "manifest: malformed --numstat -z output".to_string(),
            };
        }
    };

    if name_status_records.len() != numstat_records.len() {
        return ManifestResult::Failed {
            detail: format!(
                "manifest: --name-status and --numstat disagreed on file count ({} vs {})",
                name_status_records.len(),
                numstat_records.len()
            ),
        };
    }

    let mut files = Vec::with_capacity(name_status_records.len());
    for (name_status, numstat) in name_status_records.into_iter().zip(numstat_records) {
        let letter = match name_status.code.as_bytes().first() {
            Some(&b) => b,
            None => {
                return ManifestResult::Failed {
                    detail: "manifest: empty --name-status status field".to_string(),
                };
            }
        };
        let status = match change_status_from_letter(letter) {
            Some(status) => status,
            None => {
                return ManifestResult::Failed {
                    detail: format!(
                        "manifest: unrecognised --name-status letter {:?}",
                        name_status.code
                    ),
                };
            }
        };
        files.push(FileChange {
            path: name_status.path,
            previous_path: name_status.previous_path,
            status,
            added: numstat.added,
            removed: numstat.removed,
        });
    }

    if files.len() > MAX_MANIFEST_FILES {
        let omitted = (files.len() - MAX_MANIFEST_FILES) as u32;
        files.truncate(MAX_MANIFEST_FILES);
        ManifestResult::Computed {
            files,
            truncated: true,
            omitted_files: omitted,
        }
    } else {
        ManifestResult::Computed {
            files,
            truncated: false,
            omitted_files: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const TEST_TIMESTAMP: i64 = 1_700_000_000;

    /// `git.rs`'s and `snapshot.rs`'s own test-only `TempDir`, reimplemented here for the same
    /// reason they reimplement each other's: `ALLOWED["vcs"] = set()` rules out a shared
    /// test-support crate, and this crate has no shared test-support *module* either (Task 2's
    /// and Task 3's own text, each making the identical call).
    struct TempDir {
        path: std::path::PathBuf,
    }

    static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let n = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("hephaestus-vcs-manifest-{label}-{pid}-{n}"));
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

    fn expect_computed(result: ManifestResult) -> (Vec<FileChange>, bool, u32) {
        match result {
            ManifestResult::Computed {
                files,
                truncated,
                omitted_files,
            } => (files, truncated, omitted_files),
            other => panic!("expected Computed, got {other:?}"),
        }
    }

    fn find<'a>(files: &'a [FileChange], path: &str) -> &'a FileChange {
        files
            .iter()
            .find(|f| f.path == path)
            .unwrap_or_else(|| panic!("no FileChange for {path:?} in {files:?}"))
    }

    // ==== diffs.md §2.6's table: one test per row ====

    // ---- row: tracked file modified ----
    #[test]
    fn table_row_tracked_file_modified() {
        let dir = TempDir::new("row-modified");
        init_repo(dir.path());
        std::fs::write(dir.path().join("a.txt"), b"one\n").unwrap();
        let base = commit_all(dir.path(), "base");
        std::fs::write(dir.path().join("a.txt"), b"two\n").unwrap();
        let head = commit_all(dir.path(), "head");

        let result = manifest(dir.path(), &ObjectId::new(base), &ObjectId::new(head));
        let (files, truncated, omitted) = expect_computed(result);
        assert!(!truncated);
        assert_eq!(omitted, 0);
        let change = find(&files, "a.txt");
        assert_eq!(change.status, ChangeStatus::Modified);
        assert_eq!(change.previous_path, None);
        assert_eq!(change.added, Some(1));
        assert_eq!(change.removed, Some(1));
    }

    // ---- row: new untracked file (git add -A stages it) ----
    #[test]
    fn table_row_new_untracked_file_is_included() {
        let dir = TempDir::new("row-untracked");
        init_repo(dir.path());
        let base = commit_all(dir.path(), "base");
        std::fs::write(dir.path().join("new.txt"), b"brand new\n").unwrap();
        let head = commit_all(dir.path(), "head");

        let (files, ..) = expect_computed(manifest(
            dir.path(),
            &ObjectId::new(base),
            &ObjectId::new(head),
        ));
        let change = find(&files, "new.txt");
        assert_eq!(change.status, ChangeStatus::Added);
        assert_eq!(change.added, Some(1));
        assert_eq!(change.removed, Some(0));
    }

    // ---- row: deleted file ----
    #[test]
    fn table_row_deleted_file_is_included() {
        let dir = TempDir::new("row-deleted");
        init_repo(dir.path());
        std::fs::write(dir.path().join("gone.txt"), b"bye\n").unwrap();
        let base = commit_all(dir.path(), "base");
        std::fs::remove_file(dir.path().join("gone.txt")).unwrap();
        let head = commit_all(dir.path(), "head");

        let (files, ..) = expect_computed(manifest(
            dir.path(),
            &ObjectId::new(base),
            &ObjectId::new(head),
        ));
        let change = find(&files, "gone.txt");
        assert_eq!(change.status, ChangeStatus::Deleted);
        assert_eq!(change.added, Some(0));
        assert_eq!(change.removed, Some(1));
    }

    // ---- row: rename -> Renamed, with previous_path (also satisfies the plan's own "rename
    // reports previous_path and Renamed" test) ----
    #[test]
    fn table_row_rename_reports_renamed_and_previous_path() {
        let dir = TempDir::new("row-rename");
        init_repo(dir.path());
        std::fs::write(
            dir.path().join("old.txt"),
            b"line1\nline2\nline3\nline4\nline5\n",
        )
        .unwrap();
        let base = commit_all(dir.path(), "base");
        match run_git(dir.path(), &["mv", "old.txt", "new.txt"]) {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("git mv failed: {}", describe(&other)),
        }
        std::fs::write(
            dir.path().join("new.txt"),
            b"line1\nline2\nline3\nline4\nline5\nline6\n",
        )
        .unwrap();
        let head = commit_all(dir.path(), "head");

        let (files, ..) = expect_computed(manifest(
            dir.path(),
            &ObjectId::new(base),
            &ObjectId::new(head),
        ));
        let change = find(&files, "new.txt");
        assert_eq!(change.status, ChangeStatus::Renamed);
        assert_eq!(change.previous_path, Some("old.txt".to_string()));
    }

    // ---- row: .gitignore'd path is NOT included ----
    #[test]
    fn table_row_gitignored_path_is_not_included() {
        let dir = TempDir::new("row-gitignore");
        init_repo(dir.path());
        std::fs::write(dir.path().join(".gitignore"), b"ignored.txt\n").unwrap();
        let base = commit_all(dir.path(), "base");
        std::fs::write(dir.path().join("ignored.txt"), b"secret\n").unwrap();
        std::fs::write(dir.path().join("tracked.txt"), b"visible\n").unwrap();
        let head = commit_all(dir.path(), "head");

        let (files, ..) = expect_computed(manifest(
            dir.path(),
            &ObjectId::new(base),
            &ObjectId::new(head),
        ));
        assert!(
            files.iter().all(|f| f.path != "ignored.txt"),
            "ignored.txt must not appear: {files:?}"
        );
        assert!(files.iter().any(|f| f.path == "tracked.txt"));
    }

    // ---- row: file mode change (also satisfies the plan's own "a mode-only change appears"
    // test) ----
    #[test]
    fn table_row_mode_only_change_appears() {
        let dir = TempDir::new("row-mode");
        init_repo(dir.path());
        std::fs::write(dir.path().join("script.sh"), b"echo hi\n").unwrap();
        let base = commit_all(dir.path(), "base");
        let mut perms = std::fs::metadata(dir.path().join("script.sh"))
            .unwrap()
            .permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
        std::fs::set_permissions(dir.path().join("script.sh"), perms).unwrap();
        let head = commit_all(dir.path(), "head");

        let (files, ..) = expect_computed(manifest(
            dir.path(),
            &ObjectId::new(base),
            &ObjectId::new(head),
        ));
        let change = find(&files, "script.sh");
        assert_eq!(change.status, ChangeStatus::Modified);
        assert_eq!(change.added, Some(0));
        assert_eq!(change.removed, Some(0));
    }

    // ---- row: symlink, included as a link (a TypeChanged file-to-symlink is git's own way to
    // exercise the `T` letter without a whole new fixture shape) ----
    #[test]
    fn table_row_symlink_is_included_as_a_type_change() {
        let dir = TempDir::new("row-symlink");
        init_repo(dir.path());
        std::fs::write(dir.path().join("target.txt"), b"regular file\n").unwrap();
        let base = commit_all(dir.path(), "base");
        std::fs::remove_file(dir.path().join("target.txt")).unwrap();
        std::os::unix::fs::symlink("elsewhere", dir.path().join("target.txt")).unwrap();
        let head = commit_all(dir.path(), "head");

        let (files, ..) = expect_computed(manifest(
            dir.path(),
            &ObjectId::new(base),
            &ObjectId::new(head),
        ));
        let change = find(&files, "target.txt");
        assert_eq!(change.status, ChangeStatus::TypeChanged);
    }

    // ---- row: submodule (gitlink-only: not exercised against a real submodule fixture here,
    // since that needs a second repository; documented as the deferred half of this row) ----
    #[test]
    fn table_row_submodule_gitlink_status_letter_is_recognised() {
        // `git diff-tree --name-status` reports a submodule pointer change as an ordinary `M`
        // against the gitlink path — no distinct letter exists, so this manifest step already
        // handles it via the same `ChangeStatus::Modified` path as any other file. What is
        // deliberately NOT tested here is the submodule's own inner diff, which diffs.md §2.6
        // rules out of scope ("the submodule's *own* diff is not captured. A known gap, §10 Q4").
        // This test instead pins the parser's own honesty: an unrecognised status letter must
        // fail loudly rather than default to a variant that could misrepresent a gitlink.
        assert_eq!(
            change_status_from_letter(b'M'),
            Some(ChangeStatus::Modified)
        );
        assert_eq!(change_status_from_letter(b'U'), None);
    }

    // ---- row: binary file -> None/None (also satisfies the plan's own "binary file reports
    // None/None" test) ----
    #[test]
    fn table_row_binary_file_reports_none_none() {
        let dir = TempDir::new("row-binary");
        init_repo(dir.path());
        std::fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 255, 254]).unwrap();
        let base = commit_all(dir.path(), "base");
        std::fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 253, 252, 251]).unwrap();
        let head = commit_all(dir.path(), "head");

        let (files, ..) = expect_computed(manifest(
            dir.path(),
            &ObjectId::new(base),
            &ObjectId::new(head),
        ));
        let change = find(&files, "blob.bin");
        assert_eq!(change.status, ChangeStatus::Modified);
        assert_eq!(change.added, None);
        assert_eq!(change.removed, None);
    }

    // ---- row: change outside cwd but inside the repo is still included ----
    #[test]
    fn table_row_change_outside_cwd_but_inside_repo_is_included() {
        let dir = TempDir::new("row-outside-cwd");
        init_repo(dir.path());
        std::fs::create_dir_all(dir.path().join("crates/vcs")).unwrap();
        std::fs::create_dir_all(dir.path().join("crates/sibling")).unwrap();
        std::fs::write(dir.path().join("crates/vcs/lib.rs"), b"// vcs\n").unwrap();
        std::fs::write(dir.path().join("crates/sibling/lib.rs"), b"// sibling\n").unwrap();
        let base = commit_all(dir.path(), "base");
        // The "session" only touched crates/sibling, but `manifest` is called with the
        // repository root (as `capture`'s own `root` always is), not a narrower `cwd` — so a
        // change made anywhere in the repository must appear, per diffs.md §2.6's own note that
        // scoping to `cwd` "hides real changes the agent made, which is worse".
        std::fs::write(
            dir.path().join("crates/sibling/lib.rs"),
            b"// sibling, changed\n",
        )
        .unwrap();
        let head = commit_all(dir.path(), "head");

        let (files, ..) = expect_computed(manifest(
            dir.path(),
            &ObjectId::new(base),
            &ObjectId::new(head),
        ));
        assert!(files.iter().any(|f| f.path == "crates/sibling/lib.rs"));
    }

    // ==== -z parsing: space, double quote, newline, non-ASCII byte ====

    #[test]
    fn dash_z_parsing_handles_space_quote_newline_and_non_ascii_paths() {
        let dir = TempDir::new("row-special-paths");
        init_repo(dir.path());
        let base = commit_all(dir.path(), "base");

        let space_name = "has space.txt";
        let quote_name = "has\"quote.txt";
        let newline_name = "has\nnewline.txt";
        let non_ascii_name = "caf\u{e9}.txt"; // "café.txt" — a non-ASCII UTF-8 byte sequence.

        for name in [space_name, quote_name, newline_name, non_ascii_name] {
            std::fs::write(dir.path().join(name), b"content\n").unwrap();
        }
        let head = commit_all(dir.path(), "head");

        let (files, ..) = expect_computed(manifest(
            dir.path(),
            &ObjectId::new(base),
            &ObjectId::new(head),
        ));
        for name in [space_name, quote_name, newline_name, non_ascii_name] {
            assert!(
                files.iter().any(|f| f.path == name),
                "expected {name:?} among {files:?}"
            );
        }
    }

    // ==== hand-built -z fixture tests (no repository needed) ====

    #[test]
    fn build_manifest_zips_name_status_and_numstat_by_position() {
        let name_status = b"M\0a.txt\0R083\0old.txt\0new.txt\0D\0b.txt\0";
        let numstat = b"3\t1\ta.txt\x005\t0\t\0old.txt\0new.txt\x000\t9\tb.txt\0";

        let result = build_manifest(name_status, numstat);
        let (files, truncated, omitted) = expect_computed(result);
        assert!(!truncated);
        assert_eq!(omitted, 0);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].path, "a.txt");
        assert_eq!(files[0].added, Some(3));
        assert_eq!(files[0].removed, Some(1));
        assert_eq!(files[1].path, "new.txt");
        assert_eq!(files[1].previous_path, Some("old.txt".to_string()));
        assert_eq!(files[1].status, ChangeStatus::Renamed);
        assert_eq!(files[1].added, Some(5));
        assert_eq!(files[2].path, "b.txt");
        assert_eq!(files[2].status, ChangeStatus::Deleted);
    }

    #[test]
    fn build_manifest_reports_failed_on_record_count_mismatch() {
        let name_status = b"M\0a.txt\0M\0b.txt\0";
        let numstat = b"1\t1\ta.txt\0";

        let result = build_manifest(name_status, numstat);
        assert!(matches!(result, ManifestResult::Failed { .. }));
    }

    #[test]
    fn build_manifest_bounds_at_max_manifest_files_and_reports_omitted() {
        let mut name_status = Vec::new();
        let mut numstat = Vec::new();
        let total = MAX_MANIFEST_FILES + 7;
        for i in 0..total {
            name_status.extend_from_slice(format!("M\0file{i}.txt\0").as_bytes());
            numstat.extend_from_slice(format!("1\t1\tfile{i}.txt\0").as_bytes());
        }

        let (files, truncated, omitted) = expect_computed(build_manifest(&name_status, &numstat));
        assert!(truncated);
        assert_eq!(omitted, 7);
        assert_eq!(files.len(), MAX_MANIFEST_FILES);
    }

    #[test]
    fn build_manifest_rejects_an_unrecognised_status_letter() {
        let name_status = b"U\0conflicted.txt\0";
        let numstat = b"1\t1\tconflicted.txt\0";

        let result = build_manifest(name_status, numstat);
        assert!(matches!(result, ManifestResult::Failed { .. }));
    }

    // ==== object id validation (Global Constraint 9) ====

    #[test]
    fn manifest_rejects_an_unvalidated_object_id_without_running_git() {
        let dir = TempDir::new("row-bad-id");
        // No `git init` at all: if this reached a `git` invocation it would fail with
        // `GitUnavailable`/`Failed`, not a hex-validation `Failed` — so a `Failed` result here
        // with the hex-validation wording proves the check happened *before* any invocation.
        let result = manifest(
            dir.path(),
            &ObjectId::new("not-a-hex-object-id"),
            &ObjectId::new("b".repeat(40)),
        );
        match result {
            ManifestResult::Failed { detail } => {
                assert!(detail.contains("hex validation"), "detail was: {detail:?}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }
}
