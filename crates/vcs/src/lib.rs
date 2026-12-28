#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! Git integration: workspace snapshot capture, unified-diff rendering and restore (diffs.md,
//! gui.md §8 item 9). This crate drives the `git` binary as a blocking child process — it is not
//! a tool (`tools::catalog` gains nothing; the model never issues a `git` call through this
//! crate, diffs.md §1.2), not a policy or sandbox client (the argv is fixed and the model cannot
//! influence it, diffs.md §2.9), and not a store (no SQLite, `server` alone owns the writer).
//!
//! Internal dependencies: NONE (`ALLOWED["vcs"] = set()`, diffs.md §1.1). External
//! dependencies: NONE (`EXTERNAL["vcs"] = set()`, diffs.md §1.3) — the reference
//! implementation of git is already installed on the host, so this crate shells out to it
//! rather than vendoring `gix`, linking `git2`, or hand-rolling object-format plumbing.
//! `server` is this crate's only consumer (Global Constraint 5); object ids, paths and counts
//! leave as `String`/`u32`, and `server` maps them into event bodies — a `vcs` -> `events` edge
//! is a spec defect, not an oversight (diffs.md §1.1).
//!
//! Every entry point below is total on the "is this a repository, is `git` available, did it
//! finish in time, did it succeed" axis: never `Result` (Global Constraint 17; diffs.md §3.1
//! borrows `sandbox::confine`'s doctrine intact). `probe` and `capture` are real as of Task 3,
//! backed by `snapshot.rs`; `manifest` and `render` are real as of Task 4, backed by
//! `manifest.rs` and `render.rs` respectively. `restore` (rewind) is the fifth, backed by
//! `restore.rs`, and the one entry point that WRITES the user's worktree — the other four only
//! read it — so it must only ever be called on an explicit user request, never on a model's
//! behalf. Nothing in `core` or `tools` can reach it (neither depends on this crate), and its argv
//! stays "a fixed argv the model cannot influence" (diffs.md §2.9). `find_restore_snapshot` is a
//! sixth entry point, read-only and also backed by `restore.rs`: it resolves the ref `restore`
//! anchored its safety snapshot at, so a restore can be undone from the two names its caller kept
//! and never from a raw object id.
//!
//! `probe` and `capture` no longer return `VcsStatus`, and this is a deliberate, documented
//! narrowing of Task 1's stub typing (diffs-plan.md Task 3: "Task 1 typed all entry points as
//! returning `VcsStatus`, adjust minimally and document"): `VcsStatus::Captured` carries both
//! `base` and `head`, but `capture` produces one commit per call (diffs.md §2.5 step 2 runs it
//! twice per turn) and `probe` produces a bare root with neither — see `snapshot.rs`'s own doc
//! comment for the full argument. [`ProbeResult`] and [`CaptureResult`] are `snapshot.rs`'s
//! purpose-built return channels for the two; `server` (Task 7) is what combines two
//! `CaptureResult`s into one `VcsStatus::Captured` for the `WorkspaceSnapshotted` event.
//!
//! `manifest` and `render` make the identical narrowing, for the identical reason, as of Task 4:
//! `VcsStatus` has no field for "here is the file list" or "here is the diff text", so
//! [`ManifestResult`] and [`RenderResult`] are `manifest.rs`'s and `render.rs`'s own purpose-
//! built return channels — `server` (Tasks 7 and 9) is what reads them into the
//! `WorkspaceSnapshotted` event body and the `turn/diff` response respectively.

mod comparison;
pub use comparison::Comparison;
mod config;
mod git;
mod manifest;
mod render;
mod restore;
mod snapshot;
mod status;

pub use manifest::{ChangeStatus, FileChange, ManifestResult};
pub use render::RenderResult;
pub use restore::{RestoreResult, SnapshotLookup};
pub use snapshot::{CaptureResult, ProbeResult, worktree_tree};
pub use status::{ObjectId, Stage, VcsStatus};

/// `git rev-parse --show-toplevel` (diffs.md §2.5 step 1): the repository root for `root`, or
/// [`ProbeResult::NoRepository`] if it is not inside one. Implemented by `snapshot.rs` (Task 3);
/// see this module's own doc comment for why the return type is [`ProbeResult`] rather than
/// [`VcsStatus`].
#[must_use]
pub fn probe(root: &std::path::Path) -> ProbeResult {
    snapshot::probe(root)
}

/// One isolated-index capture (diffs.md §2.5 step 2): stages `root`'s worktree into a private
/// index and commits it under `refs/hephaestus/turns/<session>/<turn>/{base,head}`, with no
/// parent. `side` is `Stage::Baseline` or `Stage::Head` — the two captures diffs.md §2.5 calls
/// for once each per turn. `commit_timestamp` is Unix seconds, caller-supplied — `server`'s
/// injected `Clock` (Task 7), never `std::time::SystemTime::now()`. Implemented by `snapshot.rs`
/// (Task 3); see this module's own doc comment for why the return type is [`CaptureResult`]
/// rather than [`VcsStatus`].
#[must_use]
pub fn capture(
    root: &std::path::Path,
    session: &str,
    turn: &str,
    side: Stage,
    commit_timestamp: i64,
) -> CaptureResult {
    snapshot::capture(root, session, turn, side, commit_timestamp)
}

/// `git diff-tree -r -M --name-status -z` plus `git diff-tree -r -M --numstat -z` between `base`
/// and `head` (diffs.md §2.5 step 3, as amended by `manifest.rs`'s own doc comment — the two
/// flags do not combine in one invocation the way the spec text originally read): the per-file
/// change list. Implemented by `manifest.rs` (Task 4).
#[must_use]
pub fn manifest(root: &std::path::Path, base: &ObjectId, head: &ObjectId) -> ManifestResult {
    manifest::manifest(root, base, head)
}

/// `git diff --no-ext-diff --no-textconv --no-color -M --find-renames --full-index` between
/// `base` and `head`, narrowed to `paths` when non-empty (diffs.md §2.5 step 4, §5.6's
/// truncation, §5.7's security ruling — `--full-index` is `render.rs`'s own amendment, see its
/// doc comment). Implemented by `render.rs` (Task 4).
#[must_use]
pub fn render(
    root: &std::path::Path,
    base: &ObjectId,
    head: &ObjectId,
    paths: &[String],
) -> RenderResult {
    render::render(root, base, head, paths)
}

/// Rewind the worktree to `target`, a commit id an earlier [`capture`] produced: takes a safety
/// snapshot of what is there now (a no-parent commit under
/// `refs/hephaestus/restores/<session>/<label>`, returned as `before`), then makes every path a
/// snapshot covers match `target` — differing files rewritten, files `target` lacks deleted,
/// ignored files left alone — without touching the real index, `HEAD`, the branch or any other
/// ref. The list of restored files is `manifest(root, &before, target)`. `commit_timestamp` is
/// Unix seconds, caller-supplied, exactly as for [`capture`]. Implemented by `restore.rs`; see
/// its doc comment for the plumbing, what it does not cover, and what a failure leaves behind.
#[must_use]
pub fn restore(
    root: &std::path::Path,
    target: &ObjectId,
    session: &str,
    label: &str,
    commit_timestamp: i64,
) -> RestoreResult {
    restore::restore(root, target, session, label, commit_timestamp)
}

/// Resolve the safety snapshot [`restore`] anchored under `refs/hephaestus/restores/<session>/
/// <label>` to its commit id, so a restore can be undone from the two names its caller kept and
/// never from a raw object id. Implemented by `restore.rs`; see its doc comment.
#[must_use]
pub fn find_restore_snapshot(root: &std::path::Path, session: &str, label: &str) -> SnapshotLookup {
    restore::find_restore_snapshot(root, session, label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    // `probe`/`capture` are no longer stubs as of Task 3 — the exhaustive functional tests
    // (a fresh repo, byte-identical real index, no-HEAD repo, ref-name escaping, determinism,
    // for-each-ref exactness, temp-index cleanup) live in `snapshot.rs`'s own `#[cfg(test)]`
    // module, next to the code they exercise. These two are a thin wiring check: that `lib.rs`'s
    // public `probe`/`capture` genuinely dispatch to `snapshot::probe`/`snapshot::capture`
    // rather than, say, a stale stub body left behind by a bad merge.

    #[test]
    fn probe_dispatches_to_the_snapshot_module() {
        assert_eq!(probe(Path::new("/nonexistent")), ProbeResult::NoRepository);
    }

    #[test]
    fn capture_dispatches_to_the_snapshot_module() {
        assert_eq!(
            capture(
                Path::new("/nonexistent"),
                "session-1",
                "turn-1",
                Stage::Baseline,
                1_700_000_000
            ),
            CaptureResult::NoRepository
        );
    }

    // `manifest`/`render` are no longer stubs as of Task 4 — their exhaustive functional tests
    // (diffs.md §2.6's table, `-z` parsing, the `git apply --check` validity proof, the external
    // diff driver refusal) live in `manifest.rs`'s and `render.rs`'s own `#[cfg(test)]` modules,
    // next to the code they exercise, exactly as Task 3's own comment above explains for
    // `probe`/`capture`. These two are the same thin wiring check Task 3 wrote: that `lib.rs`'s
    // public `manifest`/`render` genuinely dispatch to `manifest::manifest`/`render::render`
    // (both fail loudly with `Failed` on an invalid object id, which needs no real repository).

    #[test]
    fn manifest_dispatches_to_the_manifest_module() {
        let base = ObjectId::new("not-a-valid-hex-object-id");
        let head = ObjectId::new("also-not-valid");
        match manifest(Path::new("/nonexistent"), &base, &head) {
            ManifestResult::Failed { detail } => {
                assert!(detail.contains("hex validation"), "detail was: {detail:?}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    // `restore`'s exhaustive tests live in `restore.rs`; this is the same thin wiring check: that
    // `lib.rs`'s public `restore` dispatches to `restore::restore` and not to a stale stub.

    #[test]
    fn restore_dispatches_to_the_restore_module() {
        assert_eq!(
            restore(
                Path::new("/nonexistent"),
                &ObjectId::new("a".repeat(40)),
                "session-1",
                "label-1",
                1_700_000_000
            ),
            RestoreResult::NoRepository
        );
    }

    // `find_restore_snapshot`'s exhaustive tests live in `restore.rs`; this is the same thin
    // wiring check, against a path that is not a repository.

    #[test]
    fn find_restore_snapshot_dispatches_to_the_restore_module() {
        assert_eq!(
            find_restore_snapshot(Path::new("/nonexistent"), "session-1", "label-1"),
            SnapshotLookup::NoRepository
        );
    }

    #[test]
    fn render_dispatches_to_the_render_module() {
        let base = ObjectId::new("not-a-valid-hex-object-id");
        let head = ObjectId::new("also-not-valid");
        match render(Path::new("/nonexistent"), &base, &head, &[]) {
            RenderResult::Failed { detail } => {
                assert!(detail.contains("hex validation"), "detail was: {detail:?}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }
}
