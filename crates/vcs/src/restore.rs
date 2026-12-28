//! `restore` — rewind the worktree to an earlier snapshot, safely. The one entry point in this crate
//! that writes the user's files; `capture`, `manifest` and `render` only read them. It exists for
//! "rewind to this message". diffs.md §0 left revert/undo undecided and §1.1 names it as a reason
//! the crate is called `vcs`, so this extends the crate rather than re-deciding anything.
//!
//! # The steps
//!
//! 1. Resolve and pin the repository exactly as `capture` does ([`probe_root`]).
//! 2. Refuse a `target` that is not a commit object in this repository (`git cat-file -t`) —
//!    before anything is created.
//! 3. Take a safety snapshot of the CURRENT worktree with the very steps `capture` runs
//!    ([`commit_worktree`]: private index, `add -A`, `write-tree`, `commit-tree` with no parent)
//!    and anchor it at `refs/hephaestus/restores/<session>/<label>`. That commit is `before`. The
//!    ref is created, never moved: a label that is already taken is refused, because a retry
//!    after a half-finished restore would otherwise overwrite the only reference to the files
//!    the first attempt started from.
//! 4. Make the worktree match `target` through the private index from step 3, which at that
//!    moment IS the current worktree:
//!    `GIT_INDEX_FILE=<tmp> git read-tree --reset -u --no-recurse-submodules <target>`.
//! 5. The private index is removed by its guard on every path out.
//!
//! The caller gets the list of restored files from the existing `manifest(root, &before,
//! target)`; this module builds no second file list.
//!
//! # Why `read-tree --reset -u` through the private index
//!
//! `read-tree -u` turns "the index, as it is" into "this tree" and updates the worktree by the
//! difference. Because the index is the one step 3 just built from the worktree, "in the index"
//! means "in the worktree and not ignored" — the same set every snapshot covers. So, measured
//! under the hardened runner (the tests below):
//!
//! - a file whose entry differs is rewritten from `target`, mode and symlink-ness included;
//! - a file the worktree has and `target` lacks (tracked or not, it is in the index) is deleted,
//!   and the directories that leaves empty go with it;
//! - a file `target` has and the worktree lacks is created, parent directories included;
//! - an ignored file is in neither tree, so it is never looked at — content and mtime stay;
//! - the real index, `HEAD`, the branch and every other ref are never written: the only index
//!   `git` is pointed at is the private one, and `read-tree` writes no refs.
//!
//! `--reset` is what lets edits be overwritten instead of refused ("would be overwritten by
//! merge"); the safety snapshot is what makes that acceptable. Plumbing, not `git checkout` or
//! `reset --hard`, for the same reason `capture` uses plumbing: those move `HEAD` or the real
//! index and run `post-checkout`.
//!
//! `--no-recurse-submodules` is there because leaving it off destroyed files in a measurement, not
//! as style: with `submodule.recurse=true` in the user's config — a common setting — `read-tree`
//! moved a nested repository's `.git` into `.git/modules` and deleted its worktree, uncommitted
//! edits included, none of which a snapshot holds (snapshots record only the gitlink, diffs.md
//! §2.6). The flag keeps a nested repository exactly as the snapshots see it: one gitlink,
//! contents left alone.
//!
//! Sparse checkout is deliberately NOT disabled. `read-tree` honours `core.sparseCheckout`, so a
//! restore never writes a path outside the patterns — the same boundary `git add -A` already
//! enforces on every capture (it exits 1 when the worktree holds a file outside the patterns).
//! `--no-sparse-checkout` was tried and rejected: after the user narrows the patterns it
//! resurrects the excluded directory, and the next capture then fails until they clean it up.
//!
//! # Planted config
//!
//! Every `git` call here goes through `git.rs`'s runner, so its neutralisation applies as it does
//! to `capture`. What a WRITE adds, measured unhardened on git 2.50.1 against this module's own
//! `add -A` plus `read-tree` pair: a smudge filter and a `filter.<name>.process` driver fire on
//! the `read-tree` (both are already blanked per enumerated driver); `post-index-change` fires on
//! every index write, `add` and `read-tree` alike (already stopped by `core.hooksPath=/dev/null`);
//! `core.fsmonitor` fires on `add -A` only; `post-checkout` fires on neither, because `read-tree`
//! is plumbing — its test pins that for any later swap to a porcelain checkout. One thing was
//! not covered: the target check runs `git cat-file` on an id the CALLER chose, and in a
//! repository whose config declares a promisor remote git fetches a missing object by running
//! `remote.<name>.uploadpack` locally. `git.rs` now sets `GIT_NO_LAZY_FETCH=1` and
//! `GIT_ALLOW_PROTOCOL=none` for every call; the test named
//! `a_planted_promisor_remote_does_not_run_when_the_target_is_unknown` proves it.
//!
//! # What it does not cover, stated rather than implied
//!
//! - **The whole repository**, not `root`. Snapshots are repository-wide (diffs.md §2.6: a
//!   session in `crates/vcs/` sees a sibling crate's change), so a restore from a subdirectory
//!   session rewinds the sibling too.
//! - **Ignored files are left alone — except where `target` itself holds a file at an ignored
//!   path** (the user's `.gitignore` changed after the target was taken): that file is
//!   overwritten, and `before` does not hold the old bytes, because a snapshot never sees an
//!   ignored file. Deleting or replacing an ignored directory that sits where `target` has a file
//!   goes the same way.
//! - **Not atomic.** `read-tree` writes files one by one; a failure part-way (a read-only file, a
//!   full disk) leaves a part-restored tree. That is the `Failed { before: Some(..) }` case, and
//!   `restore` to `before` is the undo. A timeout at the write step is reported the same way —
//!   `Timeout` means the worktree was never touched.
//! - **No concurrent writers.** A file edited between step 3's `add -A` and step 4 is overwritten
//!   and no copy of that edit exists.
//! - **Line-ending and `$Id$` conversions** (`core.autocrlf`, `eol`, `ident`) run in both
//!   directions as git always runs them, so a file they rewrite round-trips through them exactly
//!   as `capture` already snapshots it. Filter DRIVERS never run (see above).
//!
//! # The timeout
//!
//! No new constant: each `git` call gets [`crate::config::SNAPSHOT_TIMEOUT`], as in `capture`.
//! That fits because the write step is far cheaper than the staging step that precedes it in the
//! same call. Measured 2026-10-06 (git 2.50.1, APFS, 20,000 small files, every one changed):
//! `add -A` into a fresh private index 8.1 s; `read-tree --reset -u` rewriting all of them 1.6 s,
//! deleting all of them 0.7 s, recreating all of them 1.1 s. A worktree small enough for step 3
//! to finish inside the bound is rewritten inside it with a wide margin, so the kill that would
//! leave a half-written tree needs something else to be wrong first.

use std::ffi::OsStr;
use std::path::Path;

use crate::ObjectId;
use crate::git::{Git, Outcome};
use crate::snapshot::{
    Committed, ProbeResult, RefUpdate, StepOutput, Stopped, TempIndexGuard, commit_worktree,
    escape_ref_segment, probe_root, step_output,
};
use crate::status::bounded_detail;

/// [`restore`]'s return channel — what happened to the worktree, and where the files it replaced
/// went. See `lib.rs` for why this is not [`crate::VcsStatus`]. Exhaustive matches, no `_` arm.
///
/// The invariant every variant keeps, so a caller can tell the user the truth without reading
/// `git`'s stderr: **`before` is `Some` exactly when the safety snapshot was taken AND anchored
/// before the failure; the worktree was untouched in every variant that has no `before` to
/// report** — [`NoRepository`](Self::NoRepository), [`GitUnavailable`](Self::GitUnavailable),
/// [`Timeout`](Self::Timeout), [`UnknownTarget`](Self::UnknownTarget) and a
/// [`Failed`](Self::Failed) whose `before` is `None`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RestoreResult {
    /// The worktree now matches the target for every path the snapshots cover.
    Restored {
        /// The repository root (from the internal probe step), exactly as `capture` reports it.
        root: String,
        /// The safety snapshot of what the worktree held before this call: a no-parent commit,
        /// reachable from `refs/hephaestus/restores/<session>/<label>`. A valid `target` for a
        /// later `restore`, which undoes this one.
        before: ObjectId,
    },
    /// `root` is not inside a git repository (or is one this crate refuses, the same shapes
    /// `capture` reports this way). Nothing changed.
    NoRepository,
    /// `git` is not on `PATH`. Nothing changed.
    GitUnavailable {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
    /// A step before the worktree was touched exceeded the snapshot timeout. Nothing changed. (A
    /// timeout at the write step is [`Failed`](Self::Failed) with a `before`: the worktree may be
    /// half written.)
    Timeout,
    /// `target` is not a commit object in this repository — absent, a tree, a blob, a tag, or not
    /// 40/64 lowercase hex at all (Global Constraint 9). Nothing changed and no ref was created.
    UnknownTarget,
    /// A step ran and failed, or `session`/`label` failed ref-name validation, or the label is
    /// already taken.
    Failed {
        /// A trimmed, bounded diagnostic.
        detail: String,
        /// `Some` when the safety snapshot was taken and anchored before the failure — the
        /// worktree may be part-restored, and this is where the user's files are. `None` when the
        /// failure came first and the worktree is as it was.
        before: Option<ObjectId>,
    },
}

/// Rewind the worktree to `target`; see this module's doc comment. `session` and `label` become
/// ref-name segments of `refs/hephaestus/restores/<session>/<label>` through the same escaping
/// `capture` applies to its own, and `label` must be unused in that session. `commit_timestamp`
/// is Unix seconds, caller-supplied (`server`'s injected `Clock`), never `SystemTime::now()`.
///
/// Total — never panics, never returns `Result` (Global Constraint 17). The private index is
/// removed on every path out by a `Drop` guard.
#[must_use]
pub fn restore(
    root: &Path,
    target: &ObjectId,
    session: &str,
    label: &str,
    commit_timestamp: i64,
) -> RestoreResult {
    let git = Git::new(root);

    // Step 1: resolve and pin the repository, exactly as `capture` does.
    let resolved_root = match probe_root(&git) {
        ProbeResult::Found { root } => root,
        ProbeResult::NoRepository => return RestoreResult::NoRepository,
        ProbeResult::GitUnavailable { detail } => {
            return RestoreResult::GitUnavailable { detail };
        }
        ProbeResult::Timeout => return RestoreResult::Timeout,
        ProbeResult::Failed { detail } => {
            return RestoreResult::Failed {
                detail,
                before: None,
            };
        }
    };

    // The ref-name segments, validated like `capture`'s (Global Constraint 9) — before any `git`
    // call that could create anything.
    let Some(session_segment) = escape_ref_segment(session) else {
        return RestoreResult::Failed {
            detail: "invalid session id for ref name".to_string(),
            before: None,
        };
    };
    let Some(label_segment) = escape_ref_segment(label) else {
        return RestoreResult::Failed {
            detail: "invalid label for ref name".to_string(),
            before: None,
        };
    };

    // Step 2: `target` must be a commit object here. `as_validated_hex` is the one check that
    // lets a caller's string reach an argv (diffs.md §2.9): 40/64 lowercase hex cannot be read as
    // an option or a revision expression.
    let Some(target_hex) = target.as_validated_hex() else {
        return RestoreResult::UnknownTarget;
    };
    let cat_file = git.run(
        &[
            OsStr::new("cat-file"),
            OsStr::new("-t"),
            OsStr::new(target_hex),
        ],
        commit_timestamp,
    );
    match step_output(cat_file) {
        StepOutput::Stdout(stdout) => {
            if String::from_utf8_lossy(&stdout).trim() != "commit" {
                return RestoreResult::UnknownTarget;
            }
        }
        // `cat-file -t` exits non-zero for an object the repository does not hold. It cannot
        // tell that from an unreadable one, and either way there is nothing to restore from.
        StepOutput::Stopped(Stopped::Failed { .. }) => return RestoreResult::UnknownTarget,
        StepOutput::Stopped(Stopped::TimedOut) => return RestoreResult::Timeout,
        StepOutput::Stopped(Stopped::GitUnavailable { detail }) => {
            return RestoreResult::GitUnavailable { detail };
        }
    }

    // Step 3: the safety snapshot — `capture`'s own steps, anchored under `restores/`. Nothing
    // has been written to the worktree yet, so every way out of this match leaves it untouched.
    let index = TempIndexGuard::new(&session_segment, &label_segment, "restore");
    let message = format!(
        "hephaestus restore safety snapshot: session={session_segment} label={label_segment}"
    );
    let ref_name = format!("refs/hephaestus/restores/{session_segment}/{label_segment}");
    let before = match commit_worktree(
        &git,
        &index,
        &message,
        &ref_name,
        RefUpdate::CreateOnly,
        commit_timestamp,
    ) {
        Committed::Commit { commit, .. } => ObjectId::new(commit),
        Committed::Stopped(Stopped::Failed { detail }) => {
            return RestoreResult::Failed {
                detail,
                before: None,
            };
        }
        Committed::Stopped(Stopped::TimedOut) => return RestoreResult::Timeout,
        Committed::Stopped(Stopped::GitUnavailable { detail }) => {
            return RestoreResult::GitUnavailable { detail };
        }
    };

    // Step 4: rewrite the worktree through the same private index. From here a failure can leave
    // a part-written tree, so every way out carries `before`.
    let read_tree = git.run_with_env(
        &[
            OsStr::new("read-tree"),
            OsStr::new("--reset"),
            OsStr::new("-u"),
            OsStr::new("--no-recurse-submodules"),
            OsStr::new(target_hex),
        ],
        commit_timestamp,
        &index.env(),
    );
    match step_output(read_tree) {
        StepOutput::Stdout(_) => RestoreResult::Restored {
            root: resolved_root,
            before,
        },
        StepOutput::Stopped(Stopped::Failed { detail }) => RestoreResult::Failed {
            detail: bounded_detail(format!("git read-tree failed: {detail}").as_bytes()),
            before: Some(before),
        },
        StepOutput::Stopped(Stopped::TimedOut) => RestoreResult::Failed {
            detail: "git read-tree exceeded the snapshot timeout and was killed; the worktree may \
                     be part-restored"
                .to_string(),
            before: Some(before),
        },
        StepOutput::Stopped(Stopped::GitUnavailable { detail }) => RestoreResult::Failed {
            detail,
            before: Some(before),
        },
    }
}

/// [`find_restore_snapshot`]'s return channel — the commit a safety snapshot's ref names, or why
/// there is none to report. See `lib.rs` for why this is not [`crate::VcsStatus`]. Exhaustive
/// matches, no `_` arm.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SnapshotLookup {
    /// `refs/hephaestus/restores/<session>/<label>` exists and names this commit.
    Found {
        /// The safety snapshot [`restore`] took under that name, a valid `target` for a later
        /// `restore`.
        commit: ObjectId,
    },
    /// Nothing is anchored under that session and label — or `session` or `label` cannot be a
    /// ref-name segment at all, which is the same answer: no such snapshot.
    Unknown,
    /// `root` is not inside a git repository (or is one this crate refuses, the same shapes
    /// `capture` reports this way).
    NoRepository,
    /// `git` is not on `PATH`.
    GitUnavailable {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
    /// A `git` call exceeded the snapshot timeout.
    Timeout,
    /// A `git` call ran and failed, or named something that is not an object id.
    Failed {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
}

/// Resolve the safety snapshot [`restore`] anchored at `refs/hephaestus/restores/<session>/
/// <label>` to its commit id — what lets a caller undo a restore from the two names it kept,
/// without ever being handed (or trusting) a raw object id. `session` and `label` go through the
/// same escaping [`restore`] applies, so they can only ever name a ref under that one prefix.
///
/// Total — never panics, never returns `Result` (Global Constraint 17). Reads only; creates
/// nothing.
#[must_use]
pub fn find_restore_snapshot(root: &Path, session: &str, label: &str) -> SnapshotLookup {
    let git = Git::new(root);

    // The repository first, so "this is not a repository" is not reported as "no such snapshot".
    match probe_root(&git) {
        ProbeResult::Found { .. } => {}
        ProbeResult::NoRepository => return SnapshotLookup::NoRepository,
        ProbeResult::GitUnavailable { detail } => return SnapshotLookup::GitUnavailable { detail },
        ProbeResult::Timeout => return SnapshotLookup::Timeout,
        ProbeResult::Failed { detail } => return SnapshotLookup::Failed { detail },
    }

    // Only validated segments reach the argv, exactly as in `restore`: no `..`, no `/` (it is
    // escaped), nothing that can name a ref outside `refs/hephaestus/restores/`.
    let (Some(session_segment), Some(label_segment)) =
        (escape_ref_segment(session), escape_ref_segment(label))
    else {
        return SnapshotLookup::Unknown;
    };
    // `^{commit}` peels a tag and refuses a tree or a blob, so a hit is always a commit id.
    let spec = format!("refs/hephaestus/restores/{session_segment}/{label_segment}^{{commit}}");
    // A read: `0` stands in for the clock reading, as it does in `manifest`.
    let outcome = git.run(
        &[
            OsStr::new("rev-parse"),
            OsStr::new("--verify"),
            OsStr::new("--quiet"),
            OsStr::new(&spec),
        ],
        0,
    );
    match outcome {
        Outcome::Completed {
            code: Some(0),
            stdout,
            ..
        } => {
            let commit = ObjectId::new(String::from_utf8_lossy(&stdout).trim().to_string());
            if commit.as_validated_hex().is_some() {
                SnapshotLookup::Found { commit }
            } else {
                SnapshotLookup::Failed {
                    detail: bounded_detail(&stdout),
                }
            }
        }
        // `--verify --quiet` exits 1, silently, for a ref that is absent or not a commit — and for
        // a name git refuses (`.hidden`, `x.lock`), which `restore` could never have created.
        Outcome::Completed { code: Some(1), .. } => SnapshotLookup::Unknown,
        Outcome::Completed { stderr, .. } => SnapshotLookup::Failed {
            detail: bounded_detail(&stderr),
        },
        Outcome::TimedOut => SnapshotLookup::Timeout,
        Outcome::Spawn(err) => SnapshotLookup::GitUnavailable {
            detail: bounded_detail(err.to_string().as_bytes()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CaptureResult, ChangeStatus, ManifestResult, Stage};
    use std::collections::BTreeMap;
    use std::ffi::{OsStr, OsString};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    /// A fixed, arbitrary commit timestamp — caller-supplied, never real time, the same way
    /// `snapshot.rs`'s and `git.rs`'s tests do it.
    const TEST_TIMESTAMP: i64 = 1_700_000_000;

    /// Temporary directory under `std::env::temp_dir()`, recursively deleted on `Drop` —
    /// `snapshot.rs`'s own test-only `TempDir`, reimplemented here because that one is private to
    /// its `#[cfg(test)]` module and this crate has no shared test-support module
    /// (`ALLOWED["vcs"] = set()`).
    struct TempDir {
        path: PathBuf,
    }

    static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let n = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("hephaestus-vcs-restore-{label}-{pid}-{n}"));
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

    /// Runs `git` in `dir` through this crate's one hardened runner (`git.rs`) and returns its
    /// stdout, panicking on any non-zero exit — fixtures never open a second process-spawn site.
    fn git_ok(dir: &Path, args: &[&str]) -> String {
        let owned: Vec<OsString> = args.iter().map(OsString::from).collect();
        let borrowed: Vec<&OsStr> = owned.iter().map(OsString::as_os_str).collect();
        match Git::new(dir).run(&borrowed, TEST_TIMESTAMP) {
            Outcome::Completed {
                code: Some(0),
                stdout,
                ..
            } => String::from_utf8(stdout).expect("git output is UTF-8 in this fixture"),
            other => panic!(
                "`git {}` failed in fixture: {}",
                args.join(" "),
                describe(&other)
            ),
        }
    }

    fn init_repo(dir: &Path) {
        git_ok(dir, &["init"]);
    }

    fn write(dir: &Path, rel: &str, content: &[u8]) {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent directories");
        }
        std::fs::write(&path, content).expect("write fixture file");
    }

    fn read(dir: &Path, rel: &str) -> Vec<u8> {
        std::fs::read(dir.join(rel)).expect("read fixture file")
    }

    /// `true` for anything at `rel`, a dangling symlink included.
    fn exists(dir: &Path, rel: &str) -> bool {
        dir.join(rel).symlink_metadata().is_ok()
    }

    fn chmod(dir: &Path, rel: &str, mode: u32) {
        std::fs::set_permissions(dir.join(rel), std::fs::Permissions::from_mode(mode))
            .expect("chmod fixture file");
    }

    fn mode(dir: &Path, rel: &str) -> u32 {
        std::fs::symlink_metadata(dir.join(rel))
            .expect("lstat fixture file")
            .permissions()
            .mode()
    }

    fn capture_commit(dir: &Path, session: &str, turn: &str) -> ObjectId {
        match crate::capture(dir, session, turn, Stage::Baseline, TEST_TIMESTAMP) {
            CaptureResult::Captured { commit, .. } => commit,
            other => panic!("fixture capture failed: {other:?}"),
        }
    }

    fn expect_restored(result: RestoreResult) -> ObjectId {
        match result {
            RestoreResult::Restored { before, .. } => before,
            other => panic!("expected Restored, got {other:?}"),
        }
    }

    fn tree_of(dir: &Path, commit: &ObjectId) -> String {
        git_ok(
            dir,
            &["rev-parse", &format!("{}^{{tree}}", commit.as_str())],
        )
        .trim()
        .to_string()
    }

    /// The strongest oracle available: snapshot the worktree again and require the very same
    /// tree id as `target`'s. Equal tree ids mean equal paths, modes, symlinks and bytes for
    /// every path a snapshot covers.
    fn assert_worktree_matches(dir: &Path, target: &ObjectId) {
        let now = capture_commit(dir, "oracle", "1");
        assert_eq!(
            tree_of(dir, &now),
            tree_of(dir, target),
            "after a restore the worktree must snapshot to exactly the target's tree"
        );
    }

    /// One node of [`worktree_state`].
    #[derive(Debug, PartialEq, Eq)]
    enum Node {
        Dir,
        File { executable: bool, content: String },
        Link(PathBuf),
    }

    /// Every path under `dir` except `.git`, with its kind, executable bit, bytes or link
    /// target — a `BTreeMap`, so two states compare in a fixed order. Ignored files and empty
    /// directories are included on purpose: "byte-identical" means all of it.
    fn worktree_state(dir: &Path) -> BTreeMap<String, Node> {
        fn walk(base: &Path, current: &Path, out: &mut BTreeMap<String, Node>) {
            for entry in std::fs::read_dir(current).expect("read_dir") {
                let path = entry.expect("directory entry").path();
                let rel = path
                    .strip_prefix(base)
                    .expect("entry is under the base")
                    .to_string_lossy()
                    .into_owned();
                if rel == ".git" {
                    continue;
                }
                let meta = std::fs::symlink_metadata(&path).expect("lstat");
                let kind = meta.file_type();
                if kind.is_symlink() {
                    out.insert(
                        rel,
                        Node::Link(std::fs::read_link(&path).expect("readlink")),
                    );
                } else if kind.is_dir() {
                    out.insert(rel, Node::Dir);
                    walk(base, &path, out);
                } else {
                    out.insert(
                        rel,
                        Node::File {
                            executable: meta.permissions().mode() & 0o111 != 0,
                            content: String::from_utf8(std::fs::read(&path).expect("read file"))
                                .expect("fixture files are UTF-8"),
                        },
                    );
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(dir, dir, &mut out);
        out
    }

    /// Names of any temp index (or its lock file) left in `std::env::temp_dir()` for this
    /// session/label pair — each test uses a session id of its own, so a parallel test's index
    /// can never be mistaken for a leak.
    fn leaked_temp_indexes(session: &str, label: &str) -> Vec<String> {
        let prefix = format!("hephaestus-vcs-index-{session}-{label}-restore-");
        std::fs::read_dir(std::env::temp_dir())
            .expect("read temp_dir")
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().to_string_lossy().into_owned();
                name.starts_with(&prefix).then_some(name)
            })
            .collect()
    }

    fn refs_under(dir: &Path, prefix: &str) -> Vec<String> {
        git_ok(dir, &["for-each-ref", "--format=%(refname)", prefix])
            .lines()
            .map(str::to_string)
            .collect()
    }

    // ---- test 1: a modified file gets its old content back ----

    #[test]
    fn a_modified_file_gets_its_old_content_back() {
        let dir = TempDir::new("modified");
        init_repo(dir.path());
        write(dir.path(), "a.txt", b"original\n");
        write(dir.path(), "same.txt", b"never touched\n");
        let target = capture_commit(dir.path(), "session", "1");
        write(dir.path(), "a.txt", b"changed after the target\n");

        let before = expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        ));

        assert_eq!(read(dir.path(), "a.txt"), b"original\n");
        assert_eq!(read(dir.path(), "same.txt"), b"never touched\n");
        assert_worktree_matches(dir.path(), &target);
        // `before` holds what was there, so the restore is not a one-way door.
        let kept = git_ok(dir.path(), &["show", &format!("{}:a.txt", before.as_str())]);
        assert_eq!(kept, "changed after the target\n");
        // The caller's file list is the existing `manifest(before, target)`, nothing new.
        match crate::manifest(dir.path(), &before, &target) {
            ManifestResult::Computed {
                files, truncated, ..
            } => {
                assert!(!truncated);
                assert_eq!(files.len(), 1, "files: {files:?}");
                assert_eq!(files[0].path, "a.txt");
                assert_eq!(files[0].status, ChangeStatus::Modified);
            }
            other => panic!("expected Computed, got {other:?}"),
        }
    }

    // ---- test 2: a file created after the target is deleted; emptied directories go too ----

    #[test]
    fn a_file_created_after_the_target_is_deleted_and_emptied_directories_go_with_it() {
        let dir = TempDir::new("created");
        init_repo(dir.path());
        write(dir.path(), "keep.txt", b"kept\n");
        let target = capture_commit(dir.path(), "session", "1");
        write(dir.path(), "top-level-new.txt", b"new\n");
        write(dir.path(), "made/deep/er/new.txt", b"new, deep\n");

        expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        ));

        assert!(!exists(dir.path(), "top-level-new.txt"));
        assert!(!exists(dir.path(), "made/deep/er/new.txt"));
        assert!(
            !exists(dir.path(), "made"),
            "directories left empty must be removed, the whole chain up to the first non-empty one"
        );
        assert_eq!(read(dir.path(), "keep.txt"), b"kept\n");
        assert_worktree_matches(dir.path(), &target);
    }

    // ---- test 3: a file deleted after the target comes back ----

    #[test]
    fn a_file_deleted_after_the_target_comes_back() {
        let dir = TempDir::new("deleted");
        init_repo(dir.path());
        write(dir.path(), "gone.txt", b"was here\n");
        write(dir.path(), "nested/dir/gone-too.txt", b"also here\n");
        let target = capture_commit(dir.path(), "session", "1");
        std::fs::remove_file(dir.path().join("gone.txt")).expect("delete file");
        std::fs::remove_dir_all(dir.path().join("nested")).expect("delete directory");

        expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        ));

        assert_eq!(read(dir.path(), "gone.txt"), b"was here\n");
        assert_eq!(read(dir.path(), "nested/dir/gone-too.txt"), b"also here\n");
        assert_worktree_matches(dir.path(), &target);
    }

    // ---- test 4: an ignored file is untouched, content and mtime ----

    #[test]
    fn an_ignored_file_is_untouched_content_and_mtime() {
        let dir = TempDir::new("ignored");
        init_repo(dir.path());
        write(dir.path(), ".gitignore", b"*.log\nbuild/\n");
        write(dir.path(), "tracked.txt", b"v1\n");
        write(
            dir.path(),
            "debug.log",
            b"ignored when the target was taken\n",
        );
        write(dir.path(), "build/out.bin", b"artifact\n");
        let target = capture_commit(dir.path(), "session", "1");

        // Real work for the restore to do, and ignored files that changed after the target: a
        // restore that reached them would put the OLD bytes back.
        write(dir.path(), "tracked.txt", b"v2\n");
        write(dir.path(), "debug.log", b"ignored, edited later\n");
        write(dir.path(), "build/out.bin", b"artifact, rebuilt\n");
        let old = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        for rel in ["debug.log", "build/out.bin"] {
            std::fs::File::options()
                .write(true)
                .open(dir.path().join(rel))
                .expect("open ignored file")
                .set_modified(old)
                .expect("set mtime");
        }

        let before = expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        ));

        assert_eq!(read(dir.path(), "tracked.txt"), b"v1\n");
        assert_eq!(read(dir.path(), "debug.log"), b"ignored, edited later\n");
        assert_eq!(read(dir.path(), "build/out.bin"), b"artifact, rebuilt\n");
        for rel in ["debug.log", "build/out.bin"] {
            let modified: SystemTime = std::fs::metadata(dir.path().join(rel))
                .expect("stat ignored file")
                .modified()
                .expect("mtime");
            assert_eq!(
                modified, old,
                "{rel}: an ignored file's mtime must not move"
            );
        }
        // The capture never saw them, so `before` does not hold them either.
        let listing = git_ok(
            dir.path(),
            &["ls-tree", "-r", "--name-only", before.as_str()],
        );
        assert!(
            !listing
                .lines()
                .any(|l| l == "debug.log" || l == "build/out.bin"),
            "ignored files must not be in the safety snapshot: {listing:?}"
        );
    }

    // ---- test 5: an untracked, non-ignored file is deleted and is kept in `before` ----

    #[test]
    fn an_untracked_file_created_after_the_target_is_deleted_and_is_kept_in_before() {
        let dir = TempDir::new("untracked");
        init_repo(dir.path());
        write(dir.path(), "tracked.txt", b"committed\n");
        git_ok(dir.path(), &["add", "tracked.txt"]);
        git_ok(dir.path(), &["commit", "-m", "init"]);
        let target = capture_commit(dir.path(), "session", "1");
        write(dir.path(), "loose.txt", b"not added, not ignored\n");
        write(dir.path(), "scratch/notes.txt", b"my notes\n");

        let before = expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        ));

        assert!(!exists(dir.path(), "loose.txt"));
        assert!(!exists(dir.path(), "scratch"));
        // ... and nothing is lost: both are in the safety snapshot.
        for (rel, content) in [
            ("loose.txt", "not added, not ignored\n"),
            ("scratch/notes.txt", "my notes\n"),
        ] {
            let kept = git_ok(dir.path(), &["show", &format!("{}:{rel}", before.as_str())]);
            assert_eq!(kept, content, "{rel} must be in `before`");
        }
    }

    // ---- test 6: the real index, HEAD, the branch and every other ref are unchanged ----

    #[test]
    fn the_real_index_head_branch_and_other_refs_are_unchanged_and_staged_changes_stay_staged() {
        let dir = TempDir::new("real-index");
        init_repo(dir.path());
        write(dir.path(), "tracked.txt", b"committed\n");
        git_ok(dir.path(), &["add", "tracked.txt"]);
        git_ok(dir.path(), &["commit", "-m", "init"]);
        // A staged change, a further unstaged edit on top of it, and a staged new file.
        write(dir.path(), "tracked.txt", b"staged\n");
        git_ok(dir.path(), &["add", "tracked.txt"]);
        write(dir.path(), "tracked.txt", b"unstaged edit on top\n");
        write(dir.path(), "staged-new.txt", b"staged new file\n");
        git_ok(dir.path(), &["add", "staged-new.txt"]);
        let target = capture_commit(dir.path(), "session", "1");
        // Diverge, so the restore has real work to do on tracked and untracked paths alike.
        write(dir.path(), "tracked.txt", b"edited after the target\n");
        write(dir.path(), "created-later.txt", b"later\n");

        let index_path = dir.path().join(".git").join("index");
        let index_before = std::fs::read(&index_path).expect("fixture has a real index");
        let head_before = git_ok(dir.path(), &["rev-parse", "HEAD"]);
        let branch_before = git_ok(dir.path(), &["symbolic-ref", "HEAD"]);
        let refs_before = git_ok(
            dir.path(),
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        );
        let staged_before = git_ok(dir.path(), &["diff", "--cached", "--name-status"]);

        let before = expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        ));

        assert_eq!(
            std::fs::read(&index_path).expect("the real index must still exist"),
            index_before,
            "the real index must be byte-identical after a restore"
        );
        assert_eq!(git_ok(dir.path(), &["rev-parse", "HEAD"]), head_before);
        assert_eq!(git_ok(dir.path(), &["symbolic-ref", "HEAD"]), branch_before);
        // Staged changes stay staged, with the content they were staged with.
        assert_eq!(
            git_ok(dir.path(), &["diff", "--cached", "--name-status"]),
            staged_before
        );
        assert_eq!(git_ok(dir.path(), &["show", ":tracked.txt"]), "staged\n");
        // Every ref but one is exactly as it was; the one new ref points at `before`.
        let refs_after = git_ok(
            dir.path(),
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        );
        let mut expected: Vec<String> = refs_before.lines().map(str::to_string).collect();
        expected.push(format!(
            "refs/hephaestus/restores/session/r1 {}",
            before.as_str()
        ));
        expected.sort();
        let mut actual: Vec<String> = refs_after.lines().map(str::to_string).collect();
        actual.sort();
        assert_eq!(actual, expected);
    }

    // ---- test 7: the executable bit and a symlink are restored ----

    #[test]
    fn the_executable_bit_and_a_symlink_are_restored() {
        let dir = TempDir::new("modes");
        init_repo(dir.path());
        write(dir.path(), "run.sh", b"#!/bin/sh\necho hi\n");
        chmod(dir.path(), "run.sh", 0o755);
        write(dir.path(), "plain.txt", b"plain\n");
        chmod(dir.path(), "plain.txt", 0o644);
        symlink("run.sh", dir.path().join("link")).expect("create symlink");
        let target = capture_commit(dir.path(), "session", "1");

        // Lose the executable bit, gain one, and replace the symlink with a regular file.
        chmod(dir.path(), "run.sh", 0o644);
        chmod(dir.path(), "plain.txt", 0o755);
        std::fs::remove_file(dir.path().join("link")).expect("remove symlink");
        write(dir.path(), "link", b"no longer a link\n");

        expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        ));

        assert_ne!(
            mode(dir.path(), "run.sh") & 0o111,
            0,
            "run.sh is executable"
        );
        assert_eq!(mode(dir.path(), "plain.txt") & 0o111, 0, "plain.txt is not");
        let link = std::fs::symlink_metadata(dir.path().join("link")).expect("lstat link");
        assert!(
            link.file_type().is_symlink(),
            "link must be a symlink again"
        );
        assert_eq!(
            std::fs::read_link(dir.path().join("link")).expect("readlink"),
            PathBuf::from("run.sh")
        );
        assert_worktree_matches(dir.path(), &target);
    }

    // ---- test 8: restoring to `before` undoes the restore (the round trip) ----

    #[test]
    fn restoring_to_before_undoes_the_restore_byte_for_byte() {
        let dir = TempDir::new("round-trip");
        init_repo(dir.path());
        write(dir.path(), ".gitignore", b"*.log\n");
        write(dir.path(), "a.txt", b"a, original\n");
        write(dir.path(), "b.txt", b"b, will be deleted\n");
        write(dir.path(), "run.sh", b"#!/bin/sh\n");
        chmod(dir.path(), "run.sh", 0o755);
        write(dir.path(), "swap", b"a file now, a directory later\n");
        symlink("a.txt", dir.path().join("link")).expect("create symlink");
        write(dir.path(), "cache.log", b"ignored, never changes\n");
        let state_0 = worktree_state(dir.path());
        let target = capture_commit(dir.path(), "session", "1");

        // State 1: everything a rewind has to undo, one of each kind.
        write(dir.path(), "a.txt", b"a, edited\n");
        std::fs::remove_file(dir.path().join("b.txt")).expect("delete file");
        write(dir.path(), "made/new.txt", b"created after the target\n");
        chmod(dir.path(), "run.sh", 0o644);
        std::fs::remove_file(dir.path().join("swap")).expect("remove file");
        write(dir.path(), "swap/inner.txt", b"now a directory\n");
        std::fs::remove_file(dir.path().join("link")).expect("remove symlink");
        write(dir.path(), "link", b"a file now\n");
        let state_1 = worktree_state(dir.path());
        assert_ne!(state_0, state_1, "fixture must actually diverge");

        let before = expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "rewind",
            TEST_TIMESTAMP,
        ));
        assert_eq!(
            worktree_state(dir.path()),
            state_0,
            "the restore must reproduce the target's worktree exactly"
        );

        // And back: `before` is an ordinary target.
        expect_restored(restore(
            dir.path(),
            &before,
            "session",
            "undo",
            TEST_TIMESTAMP,
        ));
        assert_eq!(
            worktree_state(dir.path()),
            state_1,
            "restoring to `before` must undo the restore byte for byte"
        );
    }

    // ---- test 9: not a repository ----

    #[test]
    fn outside_a_repository_it_reports_no_repository_and_changes_nothing() {
        let dir = TempDir::new("no-repo");
        write(dir.path(), "f.txt", b"untouched\n");
        let target = ObjectId::new("a".repeat(40));

        let result = restore(dir.path(), &target, "session", "r1", TEST_TIMESTAMP);

        assert_eq!(result, RestoreResult::NoRepository);
        assert_eq!(read(dir.path(), "f.txt"), b"untouched\n");
        assert!(
            !exists(dir.path(), ".git"),
            "a restore must never create a repository"
        );
    }

    // ---- test 10: an unknown or non-commit target ----

    #[test]
    fn an_unknown_or_non_commit_target_is_reported_and_changes_nothing() {
        // Unique per process: the leak check below must not trip over a file a killed earlier run
        // of this test left in the shared temp directory.
        let session = format!("unknown-{}", std::process::id());
        let dir = TempDir::new("unknown-target");
        init_repo(dir.path());
        write(dir.path(), "f.txt", b"v1\n");
        let target = capture_commit(dir.path(), "session", "1");
        write(dir.path(), "f.txt", b"v2, must survive\n");
        write(dir.path(), "extra.txt", b"must survive too\n");
        let tree = ObjectId::new(tree_of(dir.path(), &target));
        let blob = ObjectId::new(git_ok(dir.path(), &["hash-object", "-w", "f.txt"]).trim());

        let candidates = [
            (
                "an id the repository does not hold",
                ObjectId::new("1".repeat(40)),
            ),
            ("a tree", tree),
            ("a blob", blob),
            ("a ref name, not an id", ObjectId::new("HEAD")),
            ("an option", ObjectId::new("--help")),
            ("an uppercase id", ObjectId::new("A".repeat(40))),
        ];
        for (what, candidate) in candidates {
            let result = restore(dir.path(), &candidate, &session, "r1", TEST_TIMESTAMP);
            assert_eq!(result, RestoreResult::UnknownTarget, "{what}");
        }

        assert_eq!(read(dir.path(), "f.txt"), b"v2, must survive\n");
        assert_eq!(read(dir.path(), "extra.txt"), b"must survive too\n");
        assert_eq!(
            refs_under(dir.path(), "refs/hephaestus/restores"),
            Vec::<String>::new(),
            "an unknown target must not create a ref"
        );
        assert_eq!(leaked_temp_indexes(&session, "r1"), Vec::<String>::new());
    }

    // ---- test 11: the ref, and the refusals ----

    #[test]
    fn the_safety_snapshot_is_anchored_under_the_restores_namespace() {
        let dir = TempDir::new("ref");
        init_repo(dir.path());
        write(dir.path(), "f.txt", b"v1\n");
        let target = capture_commit(dir.path(), "session", "1");
        write(dir.path(), "f.txt", b"v2\n");

        let before = expect_restored(restore(
            dir.path(),
            &target,
            "session-11",
            "rewind-1",
            TEST_TIMESTAMP,
        ));

        let pointed_at = git_ok(
            dir.path(),
            &["rev-parse", "refs/hephaestus/restores/session-11/rewind-1"],
        );
        assert_eq!(pointed_at.trim(), before.as_str());
        // No parent: a safety snapshot must not look like history.
        let parents = git_ok(
            dir.path(),
            &["rev-list", "--parents", "-n", "1", before.as_str()],
        );
        assert_eq!(parents.trim(), before.as_str(), "the commit has no parent");
        assert_eq!(
            refs_under(dir.path(), "refs/hephaestus/restores"),
            vec!["refs/hephaestus/restores/session-11/rewind-1".to_string()]
        );
    }

    #[test]
    fn bad_ref_segments_are_refused_before_anything_changes() {
        let dir = TempDir::new("bad-segments");
        init_repo(dir.path());
        write(dir.path(), "f.txt", b"v1\n");
        let target = capture_commit(dir.path(), "session", "1");
        write(dir.path(), "f.txt", b"v2, must survive\n");

        for (session, label) in [
            ("", "r1"),
            ("..", "r1"),
            ("a..b", "r1"),
            ("session", ""),
            ("session", ".."),
            ("session", "a..b"),
        ] {
            let result = restore(dir.path(), &target, session, label, TEST_TIMESTAMP);
            assert!(
                matches!(result, RestoreResult::Failed { before: None, .. }),
                "({session:?}, {label:?}) must be refused, got {result:?}"
            );
        }
        assert_eq!(read(dir.path(), "f.txt"), b"v2, must survive\n");
        assert_eq!(
            refs_under(dir.path(), "refs/hephaestus/restores"),
            Vec::<String>::new()
        );

        // A `/` is escaped, not refused, exactly as `capture` does it.
        expect_restored(restore(dir.path(), &target, "a/b", "r1", TEST_TIMESTAMP));
        assert_eq!(
            refs_under(dir.path(), "refs/hephaestus/restores"),
            vec!["refs/hephaestus/restores/a%2Fb/r1".to_string()]
        );
    }

    #[test]
    fn a_label_that_is_already_taken_is_refused_and_the_first_snapshot_survives() {
        let dir = TempDir::new("label-reuse");
        init_repo(dir.path());
        write(dir.path(), "f.txt", b"v1\n");
        let target = capture_commit(dir.path(), "session", "1");
        write(dir.path(), "f.txt", b"v2\n");
        let first = expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        ));
        write(dir.path(), "f.txt", b"v3, must survive a refused restore\n");

        let second = restore(dir.path(), &target, "session", "r1", TEST_TIMESTAMP);

        assert!(
            matches!(second, RestoreResult::Failed { before: None, .. }),
            "reusing a label must be refused, got {second:?}"
        );
        assert_eq!(
            read(dir.path(), "f.txt"),
            b"v3, must survive a refused restore\n"
        );
        let pointed_at = git_ok(
            dir.path(),
            &["rev-parse", "refs/hephaestus/restores/session/r1"],
        );
        assert_eq!(
            pointed_at.trim(),
            first.as_str(),
            "the first safety snapshot must never be overwritten"
        );
    }

    // ---- test 12: planted repository config does not run during a restore ----
    //
    // Measured on git 2.50.1 (unhardened, against the same `add -A` + `read-tree --reset -u`
    // pair a restore runs): `post-index-change` fires on both; a smudge filter fires on the
    // `read-tree`; a `filter.<name>.process` driver fires on both; `core.fsmonitor` fires on the
    // `add -A` only; `post-checkout` fires on neither — `read-tree` is plumbing and never runs
    // it, so that test cannot fail today and pins the property for any later swap to a
    // porcelain checkout. Markers live in a directory OUTSIDE the worktree: a marker inside it
    // could be swept into the safety snapshot and then deleted by the restore itself.

    /// Two files and a `.gitattributes` routing everything through driver `x`, a target taken
    /// BEFORE anything is planted, then a change so the restore has a file to rewrite.
    fn planted_scenario(label: &str) -> (TempDir, TempDir, ObjectId) {
        let work = TempDir::new(label);
        let markers = TempDir::new(&format!("{label}-markers"));
        init_repo(work.path());
        write(work.path(), ".gitattributes", b"* filter=x\n");
        write(work.path(), "a.txt", b"v1\n");
        let target = capture_commit(work.path(), "planted", label);
        write(work.path(), "a.txt", b"v2\n");
        (work, markers, target)
    }

    fn plant_hook(work: &Path, name: &str, marker: &Path) {
        let hooks = work.join(".git").join("hooks");
        std::fs::create_dir_all(&hooks).expect("create .git/hooks");
        let path = hooks.join(name);
        std::fs::write(
            &path,
            format!("#!/bin/sh\ntouch {}\nexit 0\n", marker.display()),
        )
        .expect("write hook");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod hook");
    }

    /// Restores and checks both halves of a planted-config test: the restore really ran (the
    /// file the planted driver would have filtered is rewritten) and the marker is absent.
    fn assert_restore_runs_without_firing(
        work: &Path,
        target: &ObjectId,
        marker: &Path,
        what: &str,
    ) {
        expect_restored(restore(work, target, "planted", "r1", TEST_TIMESTAMP));
        assert_eq!(
            read(work, "a.txt"),
            b"v1\n",
            "the restore must still do its work"
        );
        assert!(!marker.exists(), "{what} ran host-side during a restore");
    }

    #[test]
    fn a_planted_smudge_filter_does_not_run_during_a_restore() {
        let (work, markers, target) = planted_scenario("smudge");
        let marker = markers.path().join("ran");
        git_ok(
            work.path(),
            &[
                "config",
                "filter.x.smudge",
                &format!("sh -c 'touch {}; cat'", marker.display()),
            ],
        );
        assert_restore_runs_without_firing(work.path(), &target, &marker, "filter.x.smudge");
    }

    #[test]
    fn a_planted_filter_process_driver_does_not_run_during_a_restore() {
        let (work, markers, target) = planted_scenario("process");
        let marker = markers.path().join("ran");
        git_ok(
            work.path(),
            &[
                "config",
                "filter.x.process",
                &format!("sh -c 'touch {}'", marker.display()),
            ],
        );
        assert_restore_runs_without_firing(work.path(), &target, &marker, "filter.x.process");
    }

    #[test]
    fn a_planted_post_index_change_hook_does_not_run_during_a_restore() {
        let (work, markers, target) = planted_scenario("post-index-change");
        let marker = markers.path().join("ran");
        plant_hook(work.path(), "post-index-change", &marker);
        assert_restore_runs_without_firing(work.path(), &target, &marker, "post-index-change");
    }

    #[test]
    fn a_planted_post_checkout_hook_does_not_run_during_a_restore() {
        let (work, markers, target) = planted_scenario("post-checkout");
        let marker = markers.path().join("ran");
        plant_hook(work.path(), "post-checkout", &marker);
        assert_restore_runs_without_firing(work.path(), &target, &marker, "post-checkout");
    }

    #[test]
    fn a_planted_fsmonitor_does_not_run_during_a_restore() {
        let (work, markers, target) = planted_scenario("fsmonitor");
        let marker = markers.path().join("ran");
        git_ok(
            work.path(),
            &[
                "config",
                "core.fsmonitor",
                &format!("sh -c 'touch {}'", marker.display()),
            ],
        );
        assert_restore_runs_without_firing(work.path(), &target, &marker, "core.fsmonitor");
    }

    /// Found while writing this module, not in the brief: checking that the target exists runs
    /// `git cat-file` on an id the caller chose, and on a repository whose config declares a
    /// promisor remote git answers a missing object by FETCHING it — which runs
    /// `remote.<name>.uploadpack` locally (measured: the marker appears without
    /// `GIT_NO_LAZY_FETCH=1` and `GIT_ALLOW_PROTOCOL=none`). A model can plant that config by
    /// writing `.git/config`, and `protocol.file.allow=always` beside it, as this test does.
    #[test]
    fn a_planted_promisor_remote_does_not_run_when_the_target_is_unknown() {
        let work = TempDir::new("promisor");
        let markers = TempDir::new("promisor-markers");
        init_repo(work.path());
        write(work.path(), "a.txt", b"v1\n");
        let marker = markers.path().join("ran");
        for (key, value) in [
            ("core.repositoryformatversion", "1".to_string()),
            ("extensions.partialClone", "origin".to_string()),
            ("remote.origin.url", "/nonexistent/remote.git".to_string()),
            ("remote.origin.promisor", "true".to_string()),
            ("remote.origin.partialclonefilter", "blob:none".to_string()),
            ("protocol.file.allow", "always".to_string()),
            (
                "remote.origin.uploadpack",
                format!("sh -c 'touch {}; exit 1' #", marker.display()),
            ),
        ] {
            git_ok(work.path(), &["config", key, &value]);
        }

        let result = restore(
            work.path(),
            &ObjectId::new("d".repeat(40)),
            "planted",
            "r1",
            TEST_TIMESTAMP,
        );

        assert_eq!(result, RestoreResult::UnknownTarget);
        assert!(
            !marker.exists(),
            "a promisor remote's uploadpack ran host-side while checking an unknown target"
        );
    }

    // ---- test 13: the temporary index is gone, on success and on failure ----

    #[test]
    fn the_temporary_index_is_gone_after_a_successful_restore() {
        let session = format!("leak-ok-{}", std::process::id());
        let dir = TempDir::new("leak-ok");
        init_repo(dir.path());
        write(dir.path(), "f.txt", b"v1\n");
        let target = capture_commit(dir.path(), &session, "1");
        write(dir.path(), "f.txt", b"v2\n");

        expect_restored(restore(dir.path(), &target, &session, "r1", TEST_TIMESTAMP));

        assert_eq!(leaked_temp_indexes(&session, "r1"), Vec::<String>::new());
    }

    #[test]
    fn the_temporary_index_is_gone_after_a_failed_restore_and_before_is_reported() {
        let session = format!("leak-fail-{}", std::process::id());
        let dir = TempDir::new("leak-fail");
        init_repo(dir.path());
        write(dir.path(), "f.txt", b"v1\n");
        let target = capture_commit(dir.path(), &session, "1");
        // Break the target AFTER it exists: the commit object stays, its tree is deleted, so the
        // existence check passes and the write step is what fails — the one place a restore can
        // fail after the safety snapshot was taken.
        let tree = tree_of(dir.path(), &target);
        let object = dir
            .path()
            .join(".git")
            .join("objects")
            .join(&tree[..2])
            .join(&tree[2..]);
        std::fs::remove_file(&object).expect("delete the target's tree object");
        write(dir.path(), "f.txt", b"v2, must survive a failed restore\n");

        let result = restore(dir.path(), &target, &session, "r1", TEST_TIMESTAMP);

        let before = match result {
            RestoreResult::Failed {
                before: Some(before),
                ..
            } => before,
            other => panic!("expected Failed with a safety snapshot, got {other:?}"),
        };
        assert_eq!(leaked_temp_indexes(&session, "r1"), Vec::<String>::new());
        let pointed_at = git_ok(
            dir.path(),
            &[
                "rev-parse",
                &format!("refs/hephaestus/restores/{session}/r1"),
            ],
        );
        assert_eq!(
            pointed_at.trim(),
            before.as_str(),
            "the caller is told where the files are"
        );
        assert_eq!(
            read(dir.path(), "f.txt"),
            b"v2, must survive a failed restore\n"
        );
    }

    // ---- beyond the brief's list: repository shapes the plumbing must still cover ----

    #[test]
    fn a_session_in_a_subdirectory_restores_the_whole_repository() {
        let dir = TempDir::new("subdir");
        init_repo(dir.path());
        write(dir.path(), "root.txt", b"root v1\n");
        write(dir.path(), "sub/inner.txt", b"inner v1\n");
        let target = capture_commit(dir.path(), "session", "1");
        write(dir.path(), "root.txt", b"root v2\n");
        write(dir.path(), "sub/inner.txt", b"inner v2\n");
        write(dir.path(), "elsewhere/new.txt", b"new\n");

        let result = restore(
            &dir.path().join("sub"),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        );

        match result {
            RestoreResult::Restored { root, .. } => assert_eq!(
                std::fs::canonicalize(&root).expect("canonicalize root"),
                std::fs::canonicalize(dir.path()).expect("canonicalize fixture"),
                "the root is the repository's, not the session's subdirectory"
            ),
            other => panic!("expected Restored, got {other:?}"),
        }
        assert_worktree_matches(dir.path(), &target);
    }

    // ---- FX-b item 2: a planted `core.worktree` must not point a restore outside the project ----

    /// The entries of `outer` (except the project at `outer/proj`) and of `outer/sibling`, each
    /// with its bytes (`<dir>` for a directory) — the files a restore that was pointed at the
    /// wrong tree would create, rewrite or delete. Two levels are enough for the fixture, and the
    /// walk never enters `proj`, whose `.git` holds binary objects.
    fn outside_the_project(outer: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        for dir in [outer.to_path_buf(), outer.join("sibling")] {
            for entry in std::fs::read_dir(&dir).expect("read_dir") {
                let path = entry.expect("directory entry").path();
                let rel = path
                    .strip_prefix(outer)
                    .expect("entry is under outer")
                    .to_string_lossy()
                    .into_owned();
                if rel == "proj" {
                    continue;
                }
                let bytes = if path.is_dir() {
                    b"<dir>".to_vec()
                } else {
                    std::fs::read(&path).expect("read file")
                };
                out.insert(rel, bytes);
            }
        }
        out
    }

    /// A repository-local `core.worktree` moves `git rev-parse --show-toplevel`, and a toplevel
    /// that is an ANCESTOR of the requested root used to pass the resolver's check (a
    /// subdirectory session looks exactly like that). The runner then pinned the work tree there
    /// and `read-tree --reset -u` rewrote and deleted files in the ancestor — reproduced on git
    /// 2.50.1 with root `outer/proj` and `core.worktree=outer`. Whatever it names, `restore` and
    /// `capture` refuse the repository, and nothing outside the project is created, changed or
    /// deleted (a sentinel file in the ancestor, and one in a sibling, are compared whole).
    #[test]
    fn a_planted_core_worktree_is_refused_and_nothing_outside_the_project_moves() {
        for spelling in [
            "an ancestor",
            "the root itself",
            "the root itself, relative to .git",
            "a sibling",
        ] {
            let outer = TempDir::new("core-worktree-plant");
            let project = outer.path().join("proj");
            std::fs::create_dir_all(&project).expect("create the project");
            init_repo(&project);
            write(&project, "a.txt", b"one\n");
            // A real snapshot taken before the plant, so the refusal below can only be about the
            // plant: the target is valid.
            let target = capture_commit(&project, "fxb2", "1");
            write(&project, "a.txt", b"two\n");
            write(&project, "extra.txt", b"made after the target\n");
            write(outer.path(), "sentinel.txt", b"outside the project\n");
            write(outer.path(), "sibling/keep.txt", b"a sibling's file\n");
            let outside_before = outside_the_project(outer.path());
            let project_before = worktree_state(&project);

            let named = match spelling {
                "an ancestor" => outer.path().to_path_buf(),
                "the root itself" => project.clone(),
                "the root itself, relative to .git" => PathBuf::from(".."),
                _ => outer.path().join("sibling"),
            };
            git_ok(
                &project,
                &[
                    "config",
                    "core.worktree",
                    named.to_str().expect("fixture paths are UTF-8"),
                ],
            );

            assert_eq!(
                restore(&project, &target, "fxb2", "r1", TEST_TIMESTAMP),
                RestoreResult::NoRepository,
                "{spelling}"
            );
            assert!(
                matches!(
                    crate::capture(&project, "fxb2", "2", Stage::Head, TEST_TIMESTAMP),
                    CaptureResult::NoRepository
                ),
                "{spelling}: capture"
            );
            assert!(
                matches!(crate::probe(&project), ProbeResult::NoRepository),
                "{spelling}: probe"
            );

            assert_eq!(
                outside_the_project(outer.path()),
                outside_before,
                "{spelling}: nothing outside the project may be created, changed or deleted"
            );
            assert_eq!(
                worktree_state(&project),
                project_before,
                "{spelling}: the refused restore left the project as it was"
            );
        }
    }

    /// The twin of `capture_works_in_a_linked_worktree` (`snapshot.rs`): a linked
    /// `git worktree add` checkout has a `.git` pointer FILE but sets no `core.worktree`, so the
    /// refusal above does not reach it — it restores as before, to its OWN root, and the main
    /// checkout is not touched.
    #[test]
    fn restore_works_in_a_linked_worktree() {
        let main = TempDir::new("linked-main");
        init_repo(main.path());
        write(main.path(), "f.txt", b"committed in the main checkout\n");
        git_ok(main.path(), &["add", "f.txt"]);
        git_ok(main.path(), &["commit", "-m", "init"]);
        let holder = TempDir::new("linked-worktree");
        let linked = holder.path().join("wt");
        git_ok(
            main.path(),
            &[
                "worktree",
                "add",
                linked.to_str().expect("fixture paths are UTF-8"),
                "-b",
                "fxb2-linked",
            ],
        );
        assert!(
            linked.join(".git").is_file(),
            "sanity: a linked worktree's own `.git` must be a FILE, or this test proves nothing"
        );

        write(&linked, "g.txt", b"in the worktree, v1\n");
        let target = capture_commit(&linked, "fxb2", "linked");
        write(&linked, "g.txt", b"in the worktree, v2\n");
        write(&linked, "h.txt", b"made after the target\n");
        let main_before = worktree_state(main.path());

        match restore(&linked, &target, "fxb2", "r1", TEST_TIMESTAMP) {
            RestoreResult::Restored { root, .. } => assert_eq!(
                std::fs::canonicalize(&root).expect("canonicalize root"),
                std::fs::canonicalize(&linked).expect("canonicalize the worktree"),
                "the root is the linked worktree's own, not the main checkout's"
            ),
            other => panic!("expected Restored in a linked worktree, got {other:?}"),
        }
        assert_eq!(read(&linked, "g.txt"), b"in the worktree, v1\n");
        assert!(!exists(&linked, "h.txt"));
        assert_worktree_matches(&linked, &target);
        assert_eq!(
            worktree_state(main.path()),
            main_before,
            "the main checkout is not touched"
        );
    }

    /// Sparse checkout is honoured on purpose (the module doc says why): the restore writes no
    /// path outside the patterns, so a directory the user sparse-excluded after the target was
    /// taken does not come back — and the next capture, which `git add -A` refuses whenever the
    /// worktree holds an out-of-pattern file, still works.
    #[test]
    fn a_sparse_checkout_is_honoured_and_the_next_capture_still_works() {
        let dir = TempDir::new("sparse");
        init_repo(dir.path());
        write(dir.path(), "a/x.txt", b"a v1\n");
        write(dir.path(), "b/y.txt", b"b v1\n");
        git_ok(dir.path(), &["config", "core.sparseCheckout", "true"]);
        write(dir.path(), ".git/info/sparse-checkout", b"/a/\n/b/\n");
        let target = capture_commit(dir.path(), "session", "1");
        // The user narrows the patterns to `/a/`; `b/` leaves the worktree, as `git
        // sparse-checkout set a` would have done.
        write(dir.path(), ".git/info/sparse-checkout", b"/a/\n");
        std::fs::remove_dir_all(dir.path().join("b")).expect("remove the excluded directory");
        write(dir.path(), "a/x.txt", b"a v2\n");

        expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        ));

        assert_eq!(read(dir.path(), "a/x.txt"), b"a v1\n");
        assert!(
            !exists(dir.path(), "b"),
            "a path outside the sparse patterns must not be written"
        );
        assert!(
            matches!(
                crate::capture(dir.path(), "session", "2", Stage::Head, TEST_TIMESTAMP),
                CaptureResult::Captured { .. }
            ),
            "the next capture must still work after a restore"
        );
    }

    /// Measured: with `submodule.recurse=true` — a common setting — a plain `read-tree --reset -u`
    /// moved the nested repository's `.git` into the superproject's `.git/modules` and deleted its
    /// worktree, uncommitted edits and all, none of which a snapshot holds.
    #[test]
    fn a_submodule_is_left_alone_even_when_the_users_config_says_to_recurse() {
        let dir = TempDir::new("submodule");
        let nested = TempDir::new("submodule-inner");
        // The nested repository is built standalone and moved in AFTER the target is taken, so
        // the target has no gitlink and the restore has to remove one.
        init_repo(nested.path());
        write(nested.path(), "i.txt", b"committed\n");
        git_ok(nested.path(), &["add", "i.txt"]);
        git_ok(nested.path(), &["commit", "-m", "inner"]);
        init_repo(dir.path());
        write(dir.path(), "root.txt", b"root\n");
        let target = capture_commit(dir.path(), "session", "1");

        std::fs::create_dir_all(dir.path().join("libs")).expect("create libs");
        std::fs::rename(nested.path(), dir.path().join("libs/inner")).expect("move nested repo in");
        write(
            dir.path(),
            ".gitmodules",
            b"[submodule \"libs/inner\"]\n\tpath = libs/inner\n\turl = ../inner\n",
        );
        git_ok(
            dir.path(),
            &["config", "submodule.libs/inner.url", "../inner"],
        );
        git_ok(dir.path(), &["config", "submodule.recurse", "true"]);
        let inner = dir.path().join("libs/inner");
        write(&inner, "i.txt", b"uncommitted edit, held by no snapshot\n");

        expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        ));

        assert_eq!(
            read(&inner, "i.txt"),
            b"uncommitted edit, held by no snapshot\n"
        );
        assert!(
            inner.join(".git").is_dir(),
            "the nested repository's own .git must stay where it is"
        );
        assert!(
            !dir.path().join(".git/modules").exists(),
            "a restore must not migrate a nested git directory into .git/modules"
        );
    }

    // ---- the lookup the undo path uses ----

    #[test]
    fn a_restores_safety_snapshot_is_found_by_session_and_label() {
        let dir = TempDir::new("lookup");
        init_repo(dir.path());
        write(dir.path(), "a.txt", b"v1\n");
        let target = capture_commit(dir.path(), "session", "1");
        write(dir.path(), "a.txt", b"v2\n");
        let before = expect_restored(restore(
            dir.path(),
            &target,
            "session",
            "r1",
            TEST_TIMESTAMP,
        ));

        assert_eq!(
            find_restore_snapshot(dir.path(), "session", "r1"),
            SnapshotLookup::Found { commit: before }
        );
        // Another label in the same session, and another session with the same label: nothing.
        assert_eq!(
            find_restore_snapshot(dir.path(), "session", "r2"),
            SnapshotLookup::Unknown
        );
        assert_eq!(
            find_restore_snapshot(dir.path(), "other", "r1"),
            SnapshotLookup::Unknown
        );
    }

    #[test]
    fn the_lookup_only_reads_the_restores_namespace() {
        let dir = TempDir::new("lookup-namespace");
        init_repo(dir.path());
        write(dir.path(), "a.txt", b"v1\n");
        // `capture` anchors `refs/hephaestus/turns/session/1/base`: a real commit, under a
        // namespace this lookup must not reach by any choice of names. A decoy sits at the exact
        // path a lookup into the wrong namespace would resolve for `("session", "decoy")`, so
        // that mistake is a hit here and not a quiet miss.
        let commit = capture_commit(dir.path(), "session", "1");
        git_ok(
            dir.path(),
            &[
                "update-ref",
                "refs/hephaestus/turns/session/decoy",
                commit.as_str(),
            ],
        );
        assert_eq!(
            find_restore_snapshot(dir.path(), "session", "decoy"),
            SnapshotLookup::Unknown
        );

        for (session, label) in [
            ("session", "1"),
            ("", "r1"),
            ("session", ""),
            ("..", "r1"),
            ("session", "../turns"),
            ("session/../..", "r1"),
            ("session", "1/../../turns/session/1/base"),
            ("turns", "session/1/base"),
            ("session", ".hidden"),
            ("session", "r1.lock"),
        ] {
            assert_eq!(
                find_restore_snapshot(dir.path(), session, label),
                SnapshotLookup::Unknown,
                "session {session:?}, label {label:?}"
            );
        }
    }

    #[test]
    fn the_lookup_reports_a_directory_that_is_not_a_repository() {
        let dir = TempDir::new("lookup-no-repo");
        assert_eq!(
            find_restore_snapshot(dir.path(), "session", "r1"),
            SnapshotLookup::NoRepository
        );
    }
}
