//! Disposable, bounded snapshots for a user-requested test comparison.
//! Nothing is checked out into the live worktree. Git keeps its existing
//! environment, driver suppression and process limits from the snapshot path.
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::git::Git;
use crate::snapshot::{StepOutput, TempIndexGuard, step_output};
use crate::{ObjectId, ProbeResult};

/// Two independent directories with exactly the same selected test file.
/// The guard owns both copies until the last test process has exited.
pub struct Comparison {
    dir: PathBuf,
    cwd: PathBuf,
}

impl Drop for Comparison {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Comparison {
    /// Session working directories, first pre-fix with the test, then final.
    pub fn directories(&self) -> [PathBuf; 2] {
        ["before", "after"].map(|side| self.dir.join(side).join(&self.cwd))
    }

    /// Export only the server's recorded snapshot IDs. Exclude links and
    /// gitlinks so the overlay cannot write through a path outside either copy.
    pub fn prepare(
        cwd: &Path,
        expected_root: &str,
        base: &ObjectId,
        head: &ObjectId,
        test: &Path,
    ) -> Result<Self, &'static str> {
        if test.as_os_str().is_empty()
            || test
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err("Choose a repository-relative test file.");
        }
        let ProbeResult::Found { root } = crate::probe(cwd) else {
            return Err("The original repository is unavailable.");
        };
        if root != expected_root {
            return Err("The repository root changed.");
        }
        let relative = cwd
            .canonicalize()
            .map_err(|_| "Workspace unavailable.")?
            .strip_prefix(&root)
            .map_err(|_| "Workspace is outside the recorded repository.")?
            .to_path_buf();
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir()
            .canonicalize()
            .map_err(|_| "Temporary storage unavailable.")?
            .join(format!(
                "hephaestus-compare-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|_| "Could not reserve a private comparison directory.")?;
        let pair = Self { dir, cwd: relative };
        let git = Git::new(Path::new(&root));
        let before = pair.dir.join("before");
        let after = pair.dir.join("after");
        export(&git, base, &before)?;
        export(&git, head, &after)?;
        let source = after.join(test);
        let target = before.join(test);
        if !source.is_file() {
            return Err("The test file is missing from the final snapshot.");
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|_| "Cannot overlay the selected test.")?;
        }
        fs::copy(source, target).map_err(|_| "Cannot overlay the selected test.")?;
        if pair.directories().iter().any(|p| !p.is_dir()) {
            return Err("Session directory missing from a snapshot.");
        }
        Ok(pair)
    }
}

fn export(git: &Git, id: &ObjectId, dest: &Path) -> Result<(), &'static str> {
    let id = id.as_validated_hex().ok_or("Invalid snapshot ID.")?;
    let index = TempIndexGuard::new("comparison", "test", "export");
    let run = |args: &[&str]| {
        let args = args.iter().map(OsStr::new).collect::<Vec<_>>();
        match step_output(git.run_with_env(&args, 0, &index.env())) {
            StepOutput::Stdout(data) => Ok(data),
            StepOutput::Stopped(_) => Err("Cannot export the recorded Git snapshot."),
        }
    };
    let tree = run(&["ls-tree", "-r", "-l", "-z", "--full-tree", id])?;
    // Two full copies are needed. Refuse unusually large workspaces before
    // creating files, and never silently run tests on a truncated checkout.
    let mut total = 0u64;
    for (i, entry) in tree
        .split(|b| *b == 0)
        .filter(|e| !e.is_empty())
        .enumerate()
    {
        let header = entry.split(|b| *b == b'\t').next().unwrap_or_default();
        let mut meta = std::str::from_utf8(header)
            .map_err(|_| "Invalid Git entry.")?
            .split_whitespace();
        if !matches!(meta.next(), Some("100644" | "100755")) || meta.next() != Some("blob") {
            return Err(
                "Comparison requires regular files only. This snapshot has links or submodules.",
            );
        }
        let size = meta
            .nth(1)
            .and_then(|n| n.parse::<u64>().ok())
            .ok_or("Unknown file size.")?;
        total = total.saturating_add(size);
        if i >= 25_000 || total > 256 * 1024 * 1024 {
            return Err("The snapshot exceeds the comparison budget of 25,000 files or 256 MiB.");
        }
    }
    fs::create_dir(dest).map_err(|_| "Cannot create a temporary workspace.")?;
    let dir = dest.to_str().ok_or("Temporary path is not UTF-8.")?;
    run(&["read-tree", id])?;
    run(&["checkout-index", "--all", &format!("--prefix={dir}/")])?;
    Ok(())
}
