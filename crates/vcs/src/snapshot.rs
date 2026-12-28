//! Isolated-index capture (diffs-plan.md Task 3; diffs.md §2.5 steps 1-2). Two entry points:
//! [`probe`] resolves a workspace to its repository root, and [`capture`] stages the whole
//! worktree into a private index and commits it, with no parent, under a hidden ref namespace
//! (`refs/hephaestus/turns/<session>/<turn>/{base,head}`).
//!
//! # Why `capture` returns [`CaptureResult`], not [`crate::VcsStatus`]
//!
//! `lib.rs`'s Task-1 stub typed every entry point `-> VcsStatus`, before this module existed to
//! show the gap: `VcsStatus::Captured` carries **both** `base` and `head` object ids, but
//! diffs.md §2.5 step 2 runs capture **twice per turn** — once per side — and each call only
//! ever produces one commit. Combining two `CaptureResult`s into one `VcsStatus::Captured` is
//! `server`'s job at the turn boundary (diffs-plan.md Task 7), not this function's. Task 3's own
//! text authorizes this: "Task 1 typed all entry points as returning `VcsStatus`, adjust
//! minimally and document." The same reasoning gives [`probe`] its own [`ProbeResult`]:
//! `VcsStatus` has no variant for "a root exists, nothing was captured" (`Captured` always
//! carries `base`/`head`, which a bare repository probe never produces).
//!
//! # Honesty, not `Result`
//!
//! Nothing in this module returns `Result<_, VcsStatus>` (or any `Result` at all) and nothing
//! uses `?` on the way to a caller — Global Constraint 17 reads "a task that adds a `?` where a
//! `VcsStatus` belongs has broken the doctrine," and the crate-private [`StepOutput`] helper below
//! exists so every early return is an explicit `match` producing a plain value, never sugar over
//! an error channel.
//!
//! # Shared with `restore`
//!
//! [`commit_worktree`] is diffs.md §2.5 step 2 as a function — private index, `add -A`,
//! `write-tree`, `commit-tree` with no parent, `update-ref` — and `restore.rs` runs the very same
//! one to take its safety snapshot, so there is one copy of those steps, not two. The private
//! index belongs to the CALLER (a [`TempIndexGuard`]): `capture` is done with it afterwards,
//! `restore` goes on to rewrite the worktree through it.
//!
//! # The one sanctioned caller-string-to-argv path (Global Constraint 9)
//!
//! `session` and `turn` are caller-supplied text (`SessionId`/`TurnId` in `crates/events/src/
//! ids.rs`, which this crate cannot name — `ALLOWED["vcs"] = set()` — so they arrive here as
//! plain `&str`). Both become ref-name components via [`escape_ref_segment`] before they ever
//! reach an argv element, which is the one place in this whole plan a caller string reaches a
//! `git` invocation at all (diffs.md §2.9, diffs-plan.md Task 3's own text: "This gets its own
//! test").

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::git::{Git, Outcome, RepoResolution};
use crate::status::bounded_detail;
use crate::{ObjectId, Stage};

/// [`probe`]'s return channel — the repository root, or why there is none. See this module's
/// top doc comment for why it is not `VcsStatus`. Exhaustive matches, no `_` arm, mirroring the
/// discipline Global Constraint 18 states by name for `VcsStatus`/`Stage`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ProbeResult {
    /// `git rev-parse --show-toplevel` succeeded.
    Found {
        /// The repository root, exactly as `git` printed it.
        root: String,
    },
    /// The workspace is not inside a git repository — a non-zero exit from the probe, which
    /// diffs.md §2.5 step 1 defines as meaning exactly this, not a distinct failure mode.
    NoRepository,
    /// `git` is not on `PATH`.
    GitUnavailable {
        /// A trimmed, bounded diagnostic — see [`crate::status::bounded_detail`].
        detail: String,
    },
    /// The probe exceeded the snapshot timeout.
    Timeout,
    /// `git` ran and produced no usable output (a defect in the environment or in `git` itself,
    /// not "not a repository" — that case is [`ProbeResult::NoRepository`] above).
    Failed {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
}

/// One side's isolated-index capture (diffs.md §2.5 step 2). See this module's top doc comment
/// for why this is not `VcsStatus`. Exhaustive matches, no `_` arm.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CaptureResult {
    /// The capture succeeded: the worktree was staged into a private index, written as a tree,
    /// committed with no parent, and the commit was pointed at by
    /// `refs/hephaestus/turns/<session>/<turn>/{base,head}`.
    Captured {
        /// The repository root (from the internal probe step, diffs.md §2.5 step 1).
        root: String,
        /// The commit object id this capture produced. Deterministic under a fixed
        /// `commit_timestamp` and an unchanged worktree (diffs.md §2.7) — that is what
        /// `two_captures_of_an_unchanged_worktree_produce_the_same_object_id` below proves.
        commit: ObjectId,
        /// Content identity independent of commit message and timestamp.
        tree: ObjectId,
    },
    /// `root` is not inside a git repository.
    NoRepository,
    /// `git` is not on `PATH`.
    GitUnavailable {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
    /// A step of the capture exceeded the snapshot timeout.
    Timeout {
        /// Which step timed out.
        stage: Stage,
    },
    /// A step of the capture ran and failed, or `session`/`turn` failed ref-name validation
    /// (Global Constraint 9).
    Failed {
        /// Which step failed. Ref-name validation failures report `side` — the capture that was
        /// asked for, even though no `git` invocation for it was attempted.
        stage: Stage,
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
}

/// `git rev-parse --show-toplevel` (diffs.md §2.5 step 1): the repository root for `root`, or
/// why there is none. Total — never panics, never returns `Result` (Global Constraint 17).
#[must_use]
pub fn probe(root: &Path) -> ProbeResult {
    let git = Git::new(root);
    probe_root(&git)
}

/// The shared body behind both [`probe`] and [`capture`]'s own first step (diffs.md §3.3: "once
/// per session, at capture time"). Delegates entirely to [`Git::resolve_repo`] (auto-mode.md
/// §10.1 findings 4/8's post-review hardening) rather than running its own `git rev-parse
/// --show-toplevel` — `resolve_repo` IS this crate's repository probe now, resolved once and
/// cached per `Git` instance, and every subsequent invocation that same `Git` makes (`capture`'s
/// own `git add -A`/`write-tree`/`commit-tree`/`update-ref`) pins to the IDENTICAL answer this
/// function reads, never a second, independently-resolved location. No `commit_timestamp`
/// parameter: `resolve_repo`'s own resolving call hardcodes `0` internally (`git.rs`'s own doc —
/// a read-only `rev-parse` needs no real clock reading), exactly as this function's previous
/// body already reasoned for `probe`'s own zero.
pub(crate) fn probe_root(git: &Git) -> ProbeResult {
    match git.resolve_repo() {
        RepoResolution::Resolved { work_tree, .. } => ProbeResult::Found {
            root: work_tree.to_string_lossy().into_owned(),
        },
        // A `--show-toplevel` answer outside the requested root's own ancestry (a `core.worktree`
        // redirect — nit 4, re-review) or a repository whose local config declares
        // `[include]`/`[includeIf]` (finding 4c) is refused, exactly like an ordinary
        // non-repository — never an error a caller must diagnose (`git.rs`'s own
        // `RepoResolution::Unsupported` doc). A gitfile `.git` (a linked worktree or submodule)
        // is NOT refused here any more — see `git.rs`'s top doc comment for the regression this
        // crate used to have and the re-review fix that replaced the FILE-shape check with the
        // ancestor check above.
        RepoResolution::Unsupported | RepoResolution::NoRepository => ProbeResult::NoRepository,
        RepoResolution::GitUnavailable { detail } => ProbeResult::GitUnavailable { detail },
        RepoResolution::Timeout => ProbeResult::Timeout,
        RepoResolution::Failed { detail } => ProbeResult::Failed { detail },
    }
}

/// One isolated-index capture (diffs.md §2.5 step 2): stages `root`'s worktree into a private
/// index, writes it as a tree, commits it with no parent, and points
/// `refs/hephaestus/turns/<session>/<turn>/{base,head}` at the commit. `side` is
/// [`Stage::Baseline`] or [`Stage::Head`] — the two captures diffs.md §2.5 calls for once each
/// per turn; the other three [`Stage`] variants have no meaning here and are refused with
/// [`CaptureResult::Failed`] rather than silently accepted, which is why the match on `side`
/// below is exhaustive rather than an early `assert`. `commit_timestamp` is Unix seconds,
/// caller-supplied (`server`'s injected `Clock`, threaded through in Task 7) — never
/// `std::time::SystemTime::now()`.
///
/// Total — never panics, never returns `Result` (Global Constraint 17). The temp index this
/// function creates is removed unconditionally, including on every early-return path, by a
/// `Drop` guard, not a happy-path `remove_file`.
#[must_use]
pub fn capture(
    root: &Path,
    session: &str,
    turn: &str,
    side: Stage,
    commit_timestamp: i64,
) -> CaptureResult {
    let git = Git::new(root);

    let resolved_root = match probe_root(&git) {
        ProbeResult::Found { root } => root,
        ProbeResult::NoRepository => return CaptureResult::NoRepository,
        ProbeResult::GitUnavailable { detail } => {
            return CaptureResult::GitUnavailable { detail };
        }
        ProbeResult::Timeout => {
            return CaptureResult::Timeout {
                stage: Stage::Probe,
            };
        }
        ProbeResult::Failed { detail } => {
            return CaptureResult::Failed {
                stage: Stage::Probe,
                detail,
            };
        }
    };

    let session_segment = match escape_ref_segment(session) {
        Some(segment) => segment,
        None => {
            return CaptureResult::Failed {
                stage: side,
                detail: "invalid session id for ref name".to_string(),
            };
        }
    };
    let turn_segment = match escape_ref_segment(turn) {
        Some(segment) => segment,
        None => {
            return CaptureResult::Failed {
                stage: side,
                detail: "invalid turn id for ref name".to_string(),
            };
        }
    };
    // Exhaustive on purpose (Global Constraint 18 names `Stage` as one of the closed sets that
    // may never get a `_` arm): a caller passing `Probe`/`Manifest`/`Render` here is a defect
    // this function refuses rather than silently reinterprets.
    let side_segment = match side {
        Stage::Baseline => "base",
        Stage::Head => "head",
        Stage::Probe | Stage::Manifest | Stage::Render => {
            return CaptureResult::Failed {
                stage: side,
                detail: "capture called with a non-capture Stage".to_string(),
            };
        }
    };

    let index = TempIndexGuard::new(&session_segment, &turn_segment, side_segment);
    let message =
        format!("hephaestus workspace snapshot: session={session} turn={turn} side={side_segment}");
    // The one sanctioned caller-string-to-argv path (Global Constraint 9): `session_segment` and
    // `turn_segment` are already escaped, so `ref_name` can never walk outside
    // `refs/hephaestus/turns/`.
    let ref_name = format!("refs/hephaestus/turns/{session_segment}/{turn_segment}/{side_segment}");

    match commit_worktree(
        &git,
        &index,
        &message,
        &ref_name,
        RefUpdate::Overwrite,
        commit_timestamp,
    ) {
        Committed::Commit { commit, tree } => CaptureResult::Captured {
            tree: ObjectId::new(tree),
            root: resolved_root,
            commit: ObjectId::new(commit),
        },
        Committed::Stopped(stopped) => stopped.into_capture_result(side),
    }
}

/// How [`commit_worktree`]'s last step points its ref at the new commit.
pub(crate) enum RefUpdate {
    /// `git update-ref <ref> <commit>`: create the ref, or move it if it exists — what `capture`
    /// wants, since capturing the same side of the same turn again re-points the same ref.
    Overwrite,
    /// `git update-ref <ref> <commit> <all-zero id>`: create the ref, or fail if it already exists
    /// (atomically, inside `git`) — what `restore` wants. A safety snapshot's ref is the only
    /// thing keeping the pre-restore files reachable; a later call must not be able to move it.
    CreateOnly,
}

/// Why one of the shared `git` steps did not finish. Each caller maps it onto its own result type
/// — [`Stopped::into_capture_result`] below, `restore.rs` for [`crate::RestoreResult`] — which is
/// why it carries no stage and no snapshot id.
pub(crate) enum Stopped {
    /// The step exited non-zero (its bounded stderr), or printed no object id where it owed one.
    Failed {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
    /// The step exceeded the snapshot timeout and was killed.
    TimedOut,
    /// `git` could not be started.
    GitUnavailable {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
}

impl Stopped {
    /// `capture`'s own mapping: the failure, tagged with the side that was asked for.
    fn into_capture_result(self, stage: Stage) -> CaptureResult {
        match self {
            Stopped::Failed { detail } => CaptureResult::Failed { stage, detail },
            Stopped::TimedOut => CaptureResult::Timeout { stage },
            Stopped::GitUnavailable { detail } => CaptureResult::GitUnavailable { detail },
        }
    }
}

/// What [`commit_worktree`] ended with.
pub(crate) enum Committed {
    /// The commit object id `commit-tree` printed; the ref now points at it.
    Commit { commit: String, tree: String },
    /// A step did not finish and nothing after it ran.
    Stopped(Stopped),
}

/// Fingerprint only the repository that the turn's baseline already resolved. The
/// private index is unique per observation. No commit, ref or real index is updated.
#[must_use]
pub fn worktree_tree(cwd: &Path, expected_root: &str) -> Option<ObjectId> {
    let git = Git::new(cwd);
    match probe_root(&git) {
        ProbeResult::Found { root } if root == expected_root => {
            let index = TempIndexGuard::new("verification", "tree", "check");
            match write_worktree(&git, &index, 0) {
                WrittenTree::Tree(id) => Some(ObjectId::new(id)),
                WrittenTree::Stopped(_) => None,
            }
        }
        ProbeResult::Found { .. }
        | ProbeResult::Failed { .. }
        | ProbeResult::GitUnavailable { .. }
        | ProbeResult::NoRepository
        | ProbeResult::Timeout => None,
    }
}

enum WrittenTree {
    Tree(String),
    Stopped(Stopped),
}

// Both checks and turn snapshots must use exactly the same file selection.
fn write_worktree(git: &Git, index: &TempIndexGuard, commit_timestamp: i64) -> WrittenTree {
    let index_env = index.env();

    // Step 2a: `GIT_INDEX_FILE=<tmp> git add -A --` — stage the whole worktree into the private
    // index. `--` terminates option parsing before any path (diffs.md §2.9); there are no paths
    // here at all, only the fixed `-A`.
    let add_outcome = git.run_with_env(
        &[OsStr::new("add"), OsStr::new("-A"), OsStr::new("--")],
        commit_timestamp,
        &index_env,
    );
    if let StepOutput::Stopped(stopped) = step_output(add_outcome) {
        return WrittenTree::Stopped(stopped);
    }

    // Step 2b: `GIT_INDEX_FILE=<tmp> git write-tree` -> tree ObjectId.
    let write_tree_outcome =
        git.run_with_env(&[OsStr::new("write-tree")], commit_timestamp, &index_env);
    match step_output(write_tree_outcome) {
        StepOutput::Stdout(stdout) => match parse_object_id(&stdout) {
            Some(id) => WrittenTree::Tree(id),
            None => WrittenTree::Stopped(Stopped::Failed {
                detail: "git write-tree produced no object id".to_string(),
            }),
        },
        StepOutput::Stopped(stopped) => WrittenTree::Stopped(stopped),
    }
}

/// diffs.md §2.5 step 2, shared by [`capture`] and `restore.rs` (this module's "Shared with
/// `restore`" section): stage the whole worktree into the private `index`, write it as a tree,
/// commit that with no parent and point `ref_name` at the commit. `ref_name` is built by the caller
/// from segments [`escape_ref_segment`] has already escaped; `message` is the commit message.
/// Total — never panics, never returns `Result`. Leaves `index` populated (it now equals the
/// worktree), which is exactly what `restore` needs next; removing it is the guard's job.
pub(crate) fn commit_worktree(
    git: &Git,
    index: &TempIndexGuard,
    message: &str,
    ref_name: &str,
    ref_update: RefUpdate,
    commit_timestamp: i64,
) -> Committed {
    let tree_id = match write_worktree(git, index, commit_timestamp) {
        WrittenTree::Tree(id) => id,
        WrittenTree::Stopped(stopped) => return Committed::Stopped(stopped),
    };

    // Step 2c: `git commit-tree <tree> -m <message>` -> commit ObjectId, NO parent. Does not
    // touch the index at all, so `index_env` is not applied here.
    let commit_tree_outcome = git.run(
        &[
            OsStr::new("commit-tree"),
            OsStr::new(&tree_id),
            OsStr::new("-m"),
            OsStr::new(message),
        ],
        commit_timestamp,
    );
    let commit_id = match step_output(commit_tree_outcome) {
        StepOutput::Stdout(stdout) => match parse_object_id(&stdout) {
            Some(id) => id,
            None => {
                return Committed::Stopped(Stopped::Failed {
                    detail: "git commit-tree produced no object id".to_string(),
                });
            }
        },
        StepOutput::Stopped(stopped) => return Committed::Stopped(stopped),
    };

    // Step 2d: `git update-ref <ref_name> <commit>` — the caller-built `ref_name` is the one
    // sanctioned caller-string-to-argv path (Global Constraint 9). The all-zero old value that
    // makes `CreateOnly` atomic must be as long as the repository's object ids (40 or 64), which
    // `commit-tree` just told us.
    let zero_id = "0".repeat(commit_id.len());
    let mut update_ref_args = vec![
        OsStr::new("update-ref"),
        OsStr::new(ref_name),
        OsStr::new(&commit_id),
    ];
    match ref_update {
        RefUpdate::Overwrite => {}
        RefUpdate::CreateOnly => update_ref_args.push(OsStr::new(&zero_id)),
    }
    let update_ref_outcome = git.run(&update_ref_args, commit_timestamp);
    if let StepOutput::Stopped(stopped) = step_output(update_ref_outcome) {
        return Committed::Stopped(stopped);
    }

    Committed::Commit {
        commit: commit_id,
        tree: tree_id,
    }
}

/// The outcome of one `git` step: either its stdout, or the [`Stopped`] reason the caller turns
/// into its own result and returns. A plain enum, not `Result` — see this module's top doc comment
/// on why nothing here uses `?`.
pub(crate) enum StepOutput {
    /// The step exited zero; its stdout.
    Stdout(Vec<u8>),
    /// The step did not succeed.
    Stopped(Stopped),
}

/// Turns one [`Outcome`] into a [`StepOutput`].
pub(crate) fn step_output(outcome: Outcome) -> StepOutput {
    match outcome {
        Outcome::Completed {
            code: Some(0),
            stdout,
            ..
        } => StepOutput::Stdout(stdout),
        Outcome::Completed { stderr, .. } => StepOutput::Stopped(Stopped::Failed {
            detail: bounded_detail(&stderr),
        }),
        Outcome::TimedOut => StepOutput::Stopped(Stopped::TimedOut),
        Outcome::Spawn(err) => StepOutput::Stopped(Stopped::GitUnavailable {
            detail: bounded_detail(err.to_string().as_bytes()),
        }),
    }
}

/// The first line of `stdout`, trimmed — how `git write-tree`/`git commit-tree` report the
/// object id they produced. `None` for empty output, which `capture` treats as a failure rather
/// than trusting an empty string into a ref update.
fn parse_object_id(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    let first_line = text.lines().next()?.trim();
    if first_line.is_empty() {
        None
    } else {
        Some(first_line.to_string())
    }
}

/// Escapes `session` or `turn` into a single ref-path component, safe inside
/// `refs/hephaestus/turns/<segment>/<segment>/{base,head}` (diffs.md §2.5, Global Constraint 9 —
/// the one caller-string-to-argv path this plan sanctions). `SessionId`/`TurnId`
/// (`crates/events/src/ids.rs`) are caller-supplied text this crate never sees the type of
/// (`ALLOWED["vcs"] = set()`); they arrive here as a plain `&str`, and a value like
/// `"../../HEAD"` must never let the ref namespace walk outside `refs/hephaestus/turns/`.
///
/// `[A-Za-z0-9._-]` passes through unescaped; every other byte is percent-escaped (`%` plus two
/// uppercase hex digits) — in particular `/` becomes `%2F`, so a session id can never introduce
/// an extra ref-path component, and a newline becomes `%0A`. A literal `..` substring is
/// rejected outright (`None`) even though `.` alone is in the allowed set:
/// `git-check-ref-format(1)` forbids two consecutive dots anywhere in a refname — it is how
/// loose refs, which are literal files under `.git/refs/`, are kept from a filesystem escape —
/// and percent-escaping only one of the two dots would still leave a component `git` itself
/// refuses. An empty segment is rejected too: `refs/hephaestus/turns//<turn>/<side>` is a
/// doubled slash, forbidden by the same man page.
pub(crate) fn escape_ref_segment(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.contains("..") {
        return None;
    }
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    Some(out)
}

/// Counter making concurrent captures' temp index filenames unique even when two calls share
/// the same (already-escaped) session/turn segments — two tests in the same process, or two
/// sessions racing in `server` once Task 7 lands, must never share a path.
static INDEX_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Builds a temp index path under `std::env::temp_dir()`, named from the (already-escaped)
/// session/turn segments plus the side, the pid, and a counter (diffs-plan.md Task 3: "Temp
/// index path from std::env::temp_dir + name derived from the session and turn ids"). This
/// function only builds the path; it does not create the file — `git add`/`git write-tree`
/// create it via `GIT_INDEX_FILE` as needed.
fn temp_index_path(session_segment: &str, turn_segment: &str, side_segment: &str) -> PathBuf {
    let pid = std::process::id();
    let n = INDEX_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "hephaestus-vcs-index-{session_segment}-{turn_segment}-{side_segment}-{pid}-{n}"
    ))
}

/// Owns the isolated index a snapshot stages into and removes it, unconditionally — on every early
/// return as well as the happy path (diffs-plan.md Task 3: "the removal is unconditional via a
/// `Drop` guard, not a happy-path `remove_file`"). A leaked file is harmless (diffs.md §2.5's own
/// wording), but this guard means none is ever leaked, which is what
/// `capture_leaves_no_temp_index_file_behind` below and `restore.rs`'s own cleanup tests prove.
/// `remove_file` failing (the file was never created, e.g. because the caller bailed before `git
/// add` ran) is not itself a defect — there is nothing to report a failure to from inside a `Drop`
/// impl, and no caller reads this guard's outcome — so the error is discarded.
pub(crate) struct TempIndexGuard {
    path: PathBuf,
}

impl TempIndexGuard {
    /// A guard for a fresh, uniquely named index path ([`temp_index_path`]). Creates no file —
    /// `git add` does, through `GIT_INDEX_FILE`.
    pub(crate) fn new(session_segment: &str, turn_segment: &str, side_segment: &str) -> Self {
        Self {
            path: temp_index_path(session_segment, turn_segment, side_segment),
        }
    }

    /// The environment that points one `git` call at this index instead of the repository's own
    /// (diffs.md §2.5 step 2's whole isolation mechanism).
    pub(crate) fn env(&self) -> [(&'static str, &OsStr); 1] {
        [("GIT_INDEX_FILE", self.path.as_os_str())]
    }
}

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        // A `git` killed at the snapshot timeout while it was rewriting the index leaves
        // `<index>.lock` behind; nothing else would ever remove it.
        let mut lock = self.path.clone().into_os_string();
        lock.push(".lock");
        let _ = std::fs::remove_file(PathBuf::from(lock));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64 as TestAtomicU64, Ordering as TestOrdering};

    /// A fixed, arbitrary commit timestamp — caller-supplied, never real time. Shared across
    /// this module's tests the same way `git.rs`'s `TEST_TIMESTAMP` is.
    const TEST_TIMESTAMP: i64 = 1_700_000_000;

    /// Temporary directory under `std::env::temp_dir()`, recursively deleted on `Drop` —
    /// `git.rs`'s own test-only `TempDir`, reimplemented here because that one is private to
    /// `git.rs`'s `#[cfg(test)] mod tests` and this crate has no shared test-support module
    /// (`ALLOWED["vcs"] = set()` rules out pulling one in from another crate).
    struct TempDir {
        path: PathBuf,
    }

    static DIR_COUNTER: TestAtomicU64 = TestAtomicU64::new(0);

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let n = DIR_COUNTER.fetch_add(1, TestOrdering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("hephaestus-vcs-snapshot-{label}-{pid}-{n}"));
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

    /// `git init`s `dir` through `Git::run` — this crate's one process-spawn site (`git.rs`'s
    /// own doc comment), so test fixtures go through it too.
    fn init_repo(dir: &Path) {
        let git = Git::new(dir);
        let outcome = git.run(&[OsStr::new("init")], TEST_TIMESTAMP);
        match outcome {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("git init failed in fixture: {}", describe(&other)),
        }
    }

    /// Runs an arbitrary `git` command against `dir` for test setup/inspection — a thin wrapper
    /// over the one runner this crate has, so fixtures never open a second process-spawn site.
    fn run_git(dir: &Path, args: &[&str]) -> Outcome {
        let git = Git::new(dir);
        let owned: Vec<std::ffi::OsString> = args.iter().map(std::ffi::OsString::from).collect();
        let borrowed: Vec<&OsStr> = owned.iter().map(std::ffi::OsString::as_os_str).collect();
        git.run(&borrowed, TEST_TIMESTAMP)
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

    fn stdout_text(outcome: Outcome) -> String {
        match outcome {
            Outcome::Completed {
                code: Some(0),
                stdout,
                ..
            } => String::from_utf8(stdout).expect("git output is UTF-8 in this fixture"),
            other => panic!("expected a clean exit, got {}", describe(&other)),
        }
    }

    // ---- probe ----

    #[test]
    fn probe_finds_the_repository_root() {
        let dir = TempDir::new("probe-found");
        init_repo(dir.path());

        let result = probe(dir.path());

        match result {
            ProbeResult::Found { root } => {
                let expected = std::fs::canonicalize(dir.path()).expect("canonicalize fixture");
                assert_eq!(
                    std::fs::canonicalize(Path::new(&root)).expect("canonicalize probe's answer"),
                    expected
                );
            }
            other => panic!("expected Found, got {other:?}"),
        }
    }

    #[test]
    fn probe_reports_no_repository_outside_a_repo() {
        let dir = TempDir::new("probe-none");
        // Deliberately no `init_repo` call.

        assert_eq!(probe(dir.path()), ProbeResult::NoRepository);
    }

    // ---- test 1: capture in a fresh repo with one untracked file -> commit whose tree
    // contains it, verified via `git ls-tree` ----

    #[test]
    fn capture_stages_an_untracked_file_into_a_commit_whose_tree_contains_it() {
        let dir = TempDir::new("untracked");
        init_repo(dir.path());
        std::fs::write(dir.path().join("hello.txt"), b"hello").expect("write fixture file");

        let result = capture(
            dir.path(),
            "session-1",
            "1",
            Stage::Baseline,
            TEST_TIMESTAMP,
        );

        match result {
            CaptureResult::Captured { commit, .. } => {
                let ls_tree = run_git(
                    dir.path(),
                    &["ls-tree", "-r", "--name-only", commit.as_str()],
                );
                let listing = stdout_text(ls_tree);
                assert!(
                    listing.lines().any(|line| line == "hello.txt"),
                    "tree listing was: {listing:?}"
                );
            }
            other => panic!("expected Captured, got {other:?}"),
        }
    }

    #[test]
    fn verification_uses_the_snapshot_tree_and_never_updates_the_real_index_or_refs() {
        let dir = TempDir::new("verification");
        init_repo(dir.path());
        let file = dir.path().join("tracked.txt");
        std::fs::write(&file, b"staged").unwrap();
        let _ = stdout_text(run_git(dir.path(), &["add", "tracked.txt"]));
        std::fs::write(&file, b"unstaged").unwrap();
        let CaptureResult::Captured { root, tree, .. } =
            capture(dir.path(), "session", "1", Stage::Baseline, TEST_TIMESTAMP)
        else {
            panic!("no baseline")
        };
        let index = dir.path().join(".git").join("index");
        let before = std::fs::read(&index).unwrap();
        let refs = stdout_text(run_git(dir.path(), &["show-ref"]));
        assert_eq!(worktree_tree(dir.path(), &root), Some(tree.clone()));
        assert!(worktree_tree(dir.path(), "/wrong-root").is_none());
        std::fs::write(dir.path().join("new.txt"), b"later edit").unwrap();
        assert_ne!(worktree_tree(dir.path(), &root).unwrap(), tree);
        assert_eq!(std::fs::read(index).unwrap(), before);
        assert_eq!(stdout_text(run_git(dir.path(), &["show-ref"])), refs);
    }

    // ---- test 2: the user's real .git/index is byte-identical before and after capture ----

    #[test]
    fn capture_leaves_the_real_index_byte_identical() {
        let dir = TempDir::new("real-index");
        init_repo(dir.path());
        std::fs::write(dir.path().join("tracked.txt"), b"v1").expect("write fixture file");
        // Stage into the REAL index (no GIT_INDEX_FILE override) so it has content to compare.
        let add = run_git(dir.path(), &["add", "tracked.txt"]);
        match add {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("fixture `git add` failed: {}", describe(&other)),
        }
        std::fs::write(dir.path().join("untracked.txt"), b"new").expect("write fixture file");

        let index_path = dir.path().join(".git").join("index");
        let before =
            std::fs::read(&index_path).expect("fixture must have created a real .git/index");

        let result = capture(
            dir.path(),
            "session-2",
            "1",
            Stage::Baseline,
            TEST_TIMESTAMP,
        );
        assert!(
            matches!(result, CaptureResult::Captured { .. }),
            "expected Captured, got {result:?}"
        );

        let after = std::fs::read(&index_path).expect("real .git/index must still exist");
        assert_eq!(
            before, after,
            "capture must never touch the real .git/index — it stages into an isolated \
             GIT_INDEX_FILE instead (diffs.md §2.5)"
        );
    }

    // ---- test 3: a repo with no commits at all (no HEAD) captures fine ----

    #[test]
    fn capture_succeeds_in_a_repo_with_no_commits_at_all() {
        let dir = TempDir::new("no-head");
        init_repo(dir.path());
        std::fs::write(dir.path().join("first.txt"), b"first ever file").expect("write fixture");
        // Deliberately no `git commit` anywhere in this fixture — HEAD names nothing yet.

        let result = capture(
            dir.path(),
            "session-3",
            "1",
            Stage::Baseline,
            TEST_TIMESTAMP,
        );

        assert!(
            matches!(result, CaptureResult::Captured { .. }),
            "commit-tree needs no parent, so a repo with no HEAD must still capture: {result:?}"
        );
    }

    // ---- test 4: capture in a non-repo yields NoRepository ----

    #[test]
    fn capture_in_a_non_repository_yields_no_repository() {
        let dir = TempDir::new("non-repo");
        // Deliberately no `init_repo` call.

        let result = capture(
            dir.path(),
            "session-4",
            "1",
            Stage::Baseline,
            TEST_TIMESTAMP,
        );

        assert_eq!(result, CaptureResult::NoRepository);
    }

    // ---- test 5: a session id containing '/', '..', or a newline never produces a ref
    // outside refs/hephaestus/turns/ ----

    #[test]
    fn malicious_session_ids_never_produce_a_ref_outside_the_namespace() {
        let dir = TempDir::new("malicious-session");
        init_repo(dir.path());
        std::fs::write(dir.path().join("f.txt"), b"x").expect("write fixture file");

        // A literal ".." substring is rejected outright, even though a lone "." is in
        // `escape_ref_segment`'s allowed set (see its doc comment: percent-escaping only one of
        // the two dots would still leave a component `git-check-ref-format(1)` itself refuses).
        for rejected in ["..", "../../HEAD"] {
            let result = capture(dir.path(), rejected, "1", Stage::Baseline, TEST_TIMESTAMP);
            assert!(
                matches!(result, CaptureResult::Failed { .. }),
                "session id {rejected:?} must be rejected outright, got {result:?}"
            );
        }

        // "/" and a newline are NOT rejected — they are percent-escaped (`/` -> `%2F`,
        // newline -> `%0A`) and the capture proceeds normally. That is still safe: the escaped
        // byte never reaches `git` as a raw path separator or control character, which is the
        // property this test actually proves, below, by inspecting every ref `git` now holds
        // rather than by asserting these captures fail.
        for escaped in ["a/b", "a\nb"] {
            let result = capture(dir.path(), escaped, "1", Stage::Baseline, TEST_TIMESTAMP);
            assert!(
                matches!(result, CaptureResult::Captured { .. }),
                "session id {escaped:?} must be safely escaped and still capture, got {result:?}"
            );
        }

        // The actual property under test: not one ref anywhere in the repository — rejected or
        // escaped input alike — ever landed outside `refs/hephaestus/turns/`. `for-each-ref`
        // with no pattern lists every ref that exists, so this is not scoped to a namespace the
        // implementation is trusted to have used correctly.
        let for_each_ref = run_git(dir.path(), &["for-each-ref", "--format=%(refname)"]);
        let listing = stdout_text(for_each_ref);
        for line in listing.lines().filter(|line| !line.is_empty()) {
            assert!(
                line.starts_with("refs/hephaestus/turns/"),
                "found a ref outside the namespace: {line:?}"
            );
        }
    }

    // ---- test 6: two captures of an unchanged worktree produce the SAME ObjectId ----

    #[test]
    fn two_captures_of_an_unchanged_worktree_produce_the_same_object_id() {
        let dir = TempDir::new("determinism");
        init_repo(dir.path());
        std::fs::write(dir.path().join("stable.txt"), b"unchanged between captures")
            .expect("write fixture file");

        // Same session/turn/side/timestamp both times — diffs.md §2.7's fixed environment (fixed
        // identity, fixed caller-supplied timestamp) is what makes `git commit-tree` produce the
        // same commit object id for the same tree twice, not merely the same tree id: the worktree
        // is genuinely unchanged between the two calls, and nothing else that feeds the commit
        // object (author/committer identity, both dates, the tree, the message, the absence of a
        // parent) varies either.
        let first = capture(
            dir.path(),
            "session-6",
            "1",
            Stage::Baseline,
            TEST_TIMESTAMP,
        );
        let second = capture(
            dir.path(),
            "session-6",
            "1",
            Stage::Baseline,
            TEST_TIMESTAMP,
        );

        match (first, second) {
            (
                CaptureResult::Captured { commit: c1, .. },
                CaptureResult::Captured { commit: c2, .. },
            ) => {
                assert_eq!(
                    c1, c2,
                    "an unchanged worktree must capture to the same object id"
                );
            }
            (a, b) => panic!("expected two Captured results, got {a:?} and {b:?}"),
        }
    }

    // ---- test 7a: `git for-each-ref refs/hephaestus` lists exactly the refs this test made ----

    #[test]
    fn for_each_ref_lists_exactly_the_refs_this_test_made() {
        let dir = TempDir::new("for-each-ref");
        init_repo(dir.path());
        std::fs::write(dir.path().join("f.txt"), b"x").expect("write fixture file");

        let baseline = capture(
            dir.path(),
            "session-7",
            "42",
            Stage::Baseline,
            TEST_TIMESTAMP,
        );
        assert!(
            matches!(baseline, CaptureResult::Captured { .. }),
            "baseline capture must succeed: {baseline:?}"
        );
        let head = capture(dir.path(), "session-7", "42", Stage::Head, TEST_TIMESTAMP);
        assert!(
            matches!(head, CaptureResult::Captured { .. }),
            "head capture must succeed: {head:?}"
        );

        let for_each_ref = run_git(
            dir.path(),
            &["for-each-ref", "--format=%(refname)", "refs/hephaestus"],
        );
        let listing = stdout_text(for_each_ref);
        let mut refs: Vec<&str> = listing.lines().filter(|line| !line.is_empty()).collect();
        refs.sort_unstable();

        assert_eq!(
            refs,
            vec![
                "refs/hephaestus/turns/session-7/42/base",
                "refs/hephaestus/turns/session-7/42/head",
            ]
        );
    }

    // ---- test 7b: no test leaves a temp index file behind ----

    #[test]
    fn capture_leaves_no_temp_index_file_behind() {
        let dir = TempDir::new("temp-index-cleanup");
        init_repo(dir.path());
        std::fs::write(dir.path().join("f.txt"), b"x").expect("write fixture file");

        let result = capture(
            dir.path(),
            "session-8",
            "1",
            Stage::Baseline,
            TEST_TIMESTAMP,
        );
        assert!(
            matches!(result, CaptureResult::Captured { .. }),
            "capture must succeed: {result:?}"
        );

        let prefix = "hephaestus-vcs-index-session-8-1-";
        let mut leaked = Vec::new();
        for entry in std::fs::read_dir(std::env::temp_dir()).expect("read temp_dir") {
            let entry = entry.expect("temp_dir entry readable");
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(prefix) {
                leaked.push(name.to_string());
            }
        }
        assert!(
            leaked.is_empty(),
            "capture must remove its temp index unconditionally, found: {leaked:?}"
        );
    }

    // ---- auto-mode-plan.md Task 0 review findings 4, 4c and 8 (post-review hardening) ----

    /// Re-review fix: a `.git` that is a FILE — a linked worktree's `gitdir: <path>` pointer — is
    /// a LEGITIMATE repository shape (an ordinary `git worktree add` checkout, not merely an
    /// attacker-controlled redirect), and refusing it outright was a regression: worktree users
    /// silently lost the per-turn diff view that worked before this hardening landed (it was
    /// never refused before `Git::resolve_repo`'s own gitfile check existed). This test replaces
    /// `capture_refuses_a_gitfile_dot_git_worktree`, which locked the regression in — `probe` and
    /// `capture` must both find and use a linked worktree normally, and a change made INSIDE the
    /// worktree must show up in the capture it produces.
    #[test]
    fn capture_works_in_a_linked_worktree() {
        let dir = TempDir::new("gitfile-src");
        init_repo(dir.path());
        std::fs::write(dir.path().join("f.txt"), b"x").expect("write fixture file");
        let add = run_git(dir.path(), &["add", "f.txt"]);
        match add {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("fixture `git add` failed: {}", describe(&other)),
        }
        let commit = run_git(dir.path(), &["commit", "-m", "init"]);
        match commit {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("fixture `git commit` failed: {}", describe(&other)),
        }

        // `git worktree add <path>` wants `<path>` to not already exist — `TempDir::new` already
        // created (and will, on `Drop`, remove) an empty directory at a fresh, unique path, so
        // reusing its own naming rather than inventing a second one just means removing that one
        // empty placeholder immediately before handing the path to `git worktree add`.
        let worktree_holder = TempDir::new("gitfile-worktree");
        let worktree_path = worktree_holder.path().to_path_buf();
        std::fs::remove_dir(&worktree_path).expect("remove the empty placeholder directory");
        let add_worktree = run_git(
            dir.path(),
            &[
                "worktree",
                "add",
                worktree_path.to_str().expect("temp path is valid UTF-8"),
                "-b",
                "hephaestus-vcs-test-linked-worktree",
            ],
        );
        match add_worktree {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("fixture `git worktree add` failed: {}", describe(&other)),
        }
        assert!(
            worktree_path.join(".git").is_file(),
            "sanity: a linked worktree's own `.git` must be a FILE, or this test proves nothing"
        );

        assert!(
            matches!(probe(&worktree_path), ProbeResult::Found { .. }),
            "regression: a gitfile `.git` (linked worktree) is a legitimate repository and must \
             be found, not refused"
        );

        // A change made INSIDE the worktree, not the main checkout — this is what the per-turn
        // diff view depends on: capture must reflect the worktree's OWN working tree state.
        std::fs::write(
            worktree_path.join("new.txt"),
            b"new content in the worktree",
        )
        .expect("write fixture file inside the worktree");

        let result = capture(
            &worktree_path,
            "session-worktree",
            "1",
            Stage::Baseline,
            TEST_TIMESTAMP,
        );
        match result {
            CaptureResult::Captured { root, commit, .. } => {
                let expected_root =
                    std::fs::canonicalize(&worktree_path).expect("canonicalize worktree path");
                assert_eq!(
                    std::fs::canonicalize(Path::new(&root)).expect("canonicalize capture's answer"),
                    expected_root,
                    "a linked-worktree session must resolve to the WORKTREE's own root, not the \
                     main checkout's"
                );
                // The main checkout's `git` can read this commit too — worktrees share one
                // object database (the common dir) — which is itself part of what this test
                // proves: capture wrote through to the shared store, not into some private copy.
                let ls_tree = run_git(
                    dir.path(),
                    &["ls-tree", "-r", "--name-only", commit.as_str()],
                );
                let listing = stdout_text(ls_tree);
                assert!(
                    listing.lines().any(|line| line == "new.txt"),
                    "the worktree's own change must be in the captured tree: {listing:?}"
                );
                assert!(
                    listing.lines().any(|line| line == "f.txt"),
                    "the tree must also still contain the file committed before the worktree \
                     was created: {listing:?}"
                );
            }
            other => panic!("expected Captured in a linked worktree, got {other:?}"),
        }
    }

    /// Finding 8: `capture`'s own `Git` used to key its `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE`
    /// pin on a literal `<cwd>/.git`, which does not exist at all when a session's `cwd` is a
    /// SUBDIRECTORY of a larger repository — the pin was silently skipped, and the repository git
    /// naturally discovered from there was left exactly as unprotected as before Task 0's whole
    /// section. Resolving via `git rev-parse --absolute-git-dir --show-toplevel` instead closes
    /// it: this proves both that the reported root is the REPOSITORY's root (not the session's own
    /// subdirectory) and that the capture still succeeds (the pin did not misroute the invocation).
    #[test]
    fn capture_from_a_subdirectory_pins_to_the_real_repo_root() {
        let dir = TempDir::new("subdir-session");
        init_repo(dir.path());
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).expect("create subdirectory");
        std::fs::write(sub.join("nested.txt"), b"nested").expect("write fixture file");

        let result = capture(&sub, "session-sub", "1", Stage::Baseline, TEST_TIMESTAMP);

        match result {
            CaptureResult::Captured { root, commit, .. } => {
                let expected_root =
                    std::fs::canonicalize(dir.path()).expect("canonicalize fixture");
                assert_eq!(
                    std::fs::canonicalize(Path::new(&root)).expect("canonicalize capture's answer"),
                    expected_root,
                    "a subdirectory session must resolve to the REPOSITORY's root, not its own \
                     cwd (finding 8)"
                );
                let ls_tree = run_git(
                    dir.path(),
                    &["ls-tree", "-r", "--name-only", commit.as_str()],
                );
                let listing = stdout_text(ls_tree);
                assert!(
                    listing.lines().any(|line| line == "sub/nested.txt"),
                    "tree listing was: {listing:?}"
                );
            }
            other => panic!("expected Captured, got {other:?}"),
        }
    }

    /// Finding 4c / defect 5: a repository whose LOCAL config declares `[include]`/`[includeIf]`
    /// is refused outright — this crate cannot prove the included file (an ordinary,
    /// unlocked working-tree path, per the finding's own `[include] path=../x` example) is not
    /// rewritten between filter-driver enumeration and the mutating call that follows it.
    #[test]
    fn capture_refuses_a_repository_whose_local_config_declares_include() {
        let dir = TempDir::new("include-refused");
        init_repo(dir.path());
        std::fs::write(dir.path().join("f.txt"), b"x").expect("write fixture file");
        std::fs::write(
            dir.path().join("included.gitconfig"),
            b"[core]\n\tfakeSetting = true\n",
        )
        .expect("write the included file");
        let set_include = run_git(
            dir.path(),
            &["config", "--local", "include.path", "../included.gitconfig"],
        );
        match set_include {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!(
                "fixture `git config include.path` failed: {}",
                describe(&other)
            ),
        }

        assert_eq!(
            probe(dir.path()),
            ProbeResult::NoRepository,
            "finding 4c: a repo-local [include] must be refused, not reported `Found`"
        );
        let result = capture(
            dir.path(),
            "session-include",
            "1",
            Stage::Baseline,
            TEST_TIMESTAMP,
        );
        assert_eq!(
            result,
            CaptureResult::NoRepository,
            "finding 4c: capture must refuse a repository whose local config declares \
             [include]/[includeIf] (NoRepository, never an error that fails the turn)"
        );
    }
}
