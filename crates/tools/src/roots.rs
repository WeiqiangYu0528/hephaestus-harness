//! `project_root` — the nearest `.git` ancestor of a cwd (skills.md Ruling S7, memory.md §3.2).
//!
//! This is the **one carve-out** from the shared `hephaestus_core::instructions` reader family
//! (skills.md Ruling S2): every other piece of that family — `Root`, `RootChain`, `read_text`
//! — lives in `core`, but `project_root` lives here instead, because the `memory` tool
//! (a `tools` type) needs it too and `tools` may not depend on `core` (memory.md §9.1's
//! carve-out; `scripts/check_boundaries.py`'s `ALLOWED` map has no `tools -> core` row and this
//! module does not ask for one). `core::instructions::resolve_for_cwd` calls this function
//! rather than duplicating the walk, so skills and memory agree on what `.hephaestus/` means
//! from exactly one implementation.

use std::path::{Path, PathBuf};

use crate::ops::FsOperations;

/// The nearest ancestor of `cwd` (inclusive) containing a `.git` entry — file or directory, so
/// a linked worktree's `.git` *file* resolves exactly as a normal checkout's `.git` *directory*
/// does. `.git` detection is `fs.stat(dir.join(".git")).is_ok()` — presence, not kind (Global
/// Constraint 4: no `std::fs::metadata`).
///
/// `cwd` itself when no ancestor has one (memory.md §2.3, skills.md §3.1: this is what makes a
/// non-repository workspace behave exactly as it did before this chain existed — the walk never
/// turns "no repo here" into an error).
///
/// `cwd` is normalized (`.`/`..` collapsed lexically, no filesystem access) before the walk
/// starts, so a path built with `..` components climbs the intended ancestors rather than
/// carrying literal `..` segments into `stat`; the *returned* fallback is that same normalized
/// path, which is byte-identical to `cwd` whenever `cwd` had no such components to begin with.
pub fn project_root(fs: &dyn FsOperations, cwd: &Path) -> PathBuf {
    let normalized_cwd = crate::path::normalize(cwd);
    let mut current: &Path = &normalized_cwd;

    loop {
        if fs.stat(&current.join(".git")).is_ok() {
            return current.to_path_buf();
        }
        match current.parent() {
            Some(parent) => current = parent,
            // Climbed to the top with no `.git` anywhere — fall back to the (normalized) cwd
            // itself, not the root we stopped at.
            None => return normalized_cwd,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::local::LocalFsOperations;
    use crate::testutil::TempDir;

    fn mkdir(base: &Path, rel: &str) -> PathBuf {
        let full = base.join(rel);
        std::fs::create_dir_all(&full).expect("create fixture dir");
        full
    }

    #[test]
    fn finds_git_directory_at_every_depth_below_it() {
        let dir = TempDir::new("roots-git-dir");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        let level1 = mkdir(dir.path(), "crates");
        let level2 = mkdir(dir.path(), "crates/vcs");
        let level3 = mkdir(dir.path(), "crates/vcs/src");

        let fs = LocalFsOperations;
        let expected = dir.path().to_path_buf();
        assert_eq!(project_root(&fs, dir.path()), expected);
        assert_eq!(project_root(&fs, &level1), expected);
        assert_eq!(project_root(&fs, &level2), expected);
        assert_eq!(project_root(&fs, &level3), expected);
    }

    #[test]
    fn finds_git_when_it_is_a_file_not_a_directory() {
        // A linked worktree's `.git` is a file containing `gitdir: <path>` — presence, not
        // kind, is what `project_root` checks.
        let dir = TempDir::new("roots-git-file");
        dir.write(".git", "gitdir: /elsewhere/.git/worktrees/x");
        let nested = mkdir(dir.path(), "a/b");

        let fs = LocalFsOperations;
        assert_eq!(project_root(&fs, &nested), dir.path().to_path_buf());
    }

    #[test]
    fn falls_back_to_cwd_itself_when_no_git_ancestor_exists() {
        let dir = TempDir::new("roots-no-git");
        let nested = mkdir(dir.path(), "a/b/c");

        let fs = LocalFsOperations;
        assert_eq!(project_root(&fs, &nested), nested);
    }

    #[test]
    fn normalizes_dotdot_components_before_walking() {
        let dir = TempDir::new("roots-dotdot");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        let sibling = mkdir(dir.path(), "a");
        let cwd_with_dotdot = sibling.join("..").join("a");

        let fs = LocalFsOperations;
        assert_eq!(
            project_root(&fs, &cwd_with_dotdot),
            dir.path().to_path_buf()
        );
    }

    #[test]
    fn a_cwd_at_the_filesystem_root_terminates_without_a_git_ancestor() {
        // Must terminate rather than loop forever climbing `parent()` — `/`'s `parent()` is
        // `None`. `/` has no ancestor to climb to either way, so the answer is `/` whether or
        // not `/` itself happens to contain a `.git` entry on the host running this test: the
        // `.git`-found branch returns `current` (which is already `/`), and the "climbed to the
        // top" fallback branch returns the normalized cwd, also `/`.
        let fs = LocalFsOperations;
        let root = Path::new("/");
        assert_eq!(project_root(&fs, root), root.to_path_buf());
    }
}
