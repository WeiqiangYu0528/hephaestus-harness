//! Extra limits for workspace turns. All I/O still comes through a gated tool.
use hephaestus_core::{DirEntry, FileMeta, FsOperations, LocalFsOperations};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

// Serialize the final compare + atomic rename across local team turns.
// Unrelated editors do not participate in this process-local lock.
static COMMIT: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct State {
    // Only set by the scheduler, never by provider-supplied arguments.
    operation: Option<Operation>,
    candidate: Option<(PathBuf, [u8; 32])>,
    versions: BTreeMap<PathBuf, [u8; 32]>,
    conflict: bool,
}

#[derive(Clone, Copy)]
enum Operation {
    ReadForEdit,
    Edit,
}

#[derive(Clone)]
pub(super) struct ProjectFs {
    root: Option<PathBuf>,
    state: Arc<Mutex<State>>,
}

fn denied(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason)
}

impl ProjectFs {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            root: root.canonicalize().ok(),
            state: Arc::default(),
        }
    }

    pub(super) fn begin(&self, writer: bool, tool: &str) {
        let mut state = self.state.lock().unwrap();
        state.candidate = None;
        state.operation = match (writer, tool) {
            (true, "read") => Some(Operation::ReadForEdit),
            (true, "edit") => Some(Operation::Edit),
            _ => None,
        };
    }

    /// Never authorize an edit using a failed read, a grep or another role's read.
    pub(super) fn finish(&self, success: bool) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.operation = None;
        if let Some((file, digest)) = state.candidate.take()
            && success
        {
            state.versions.insert(file, digest);
        }
        if state.conflict {
            return Err("File changed since the analyst read it. Edit stopped to preserve the newer version.".into());
        }
        Ok(())
    }

    fn resolve(&self, path: &Path) -> io::Result<PathBuf> {
        let root = self
            .root
            .as_ref()
            .ok_or_else(|| denied("Project root unavailable."))?;
        let target = path.canonicalize()?;
        let relative = target
            .strip_prefix(root)
            .map_err(|_| denied("Team operations must stay inside the project."))?;
        if relative
            .components()
            .any(|part| part.as_os_str().eq_ignore_ascii_case(".git"))
        {
            return Err(denied("Team operations cannot access Git internals."));
        }
        Ok(target)
    }
}

impl State {
    fn check(&mut self, target: &Path, bytes: &[u8]) -> io::Result<()> {
        let expected = self
            .versions
            .get(target)
            .ok_or_else(|| denied("Read this file before editing it."))?;
        if self.conflict || *expected != <[u8; 32]>::from(Sha256::digest(bytes)) {
            self.conflict = true;
            return Err(denied("File changed since the last read. Edit blocked."));
        }
        Ok(())
    }
}

impl FsOperations for ProjectFs {
    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>> {
        let target = self.resolve(path)?;
        let bytes = LocalFsOperations.read_file(&target)?;
        let mut state = self.state.lock().unwrap();
        match state.operation {
            Some(Operation::ReadForEdit) => {
                state.candidate = Some((target, Sha256::digest(&bytes).into()))
            }
            Some(Operation::Edit) => state.check(&target, &bytes)?,
            None => {}
        }
        Ok(bytes)
    }

    fn stat(&self, path: &Path) -> io::Result<FileMeta> {
        LocalFsOperations.stat(&self.resolve(path)?)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        LocalFsOperations.read_dir(&self.resolve(path)?)
    }

    fn create_dir_all(&self, _: &Path) -> io::Result<()> {
        Err(denied("Team members cannot create directories."))
    }

    fn write_file_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let _commit = COMMIT.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.state.lock().unwrap();
        if !matches!(state.operation, Some(Operation::Edit)) {
            return Err(denied("This is a read-only task."));
        }
        let target = self.resolve(path)?;
        if path.is_symlink() {
            return Err(denied("Edit the target file directly."));
        }
        state.check(&target, &LocalFsOperations.read_file(&target)?)?;
        LocalFsOperations.write_file_atomic(&target, bytes)?;
        state.versions.remove(&target);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn project(name: &str, test: impl FnOnce(ProjectFs, &Path)) {
        let root = std::env::temp_dir().join(format!("heph-team-{name}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("greeting.txt");
        fs::write(&path, b"hello").unwrap();
        test(ProjectFs::new(&root), &path);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_a_successful_read_by_the_writer_grants_a_single_edit() {
        project("once", |guard, path| {
            for (writer, tool, success) in [
                (true, "grep", true),
                (false, "read", true),
                (true, "read", false),
            ] {
                guard.begin(writer, tool);
                guard.read_file(path).unwrap();
                guard.finish(success).unwrap();
                guard.begin(true, "edit");
                assert!(guard.write_file_atomic(path, b"bad").is_err());
                guard.finish(false).unwrap();
            }
            guard.begin(true, "read");
            assert_eq!(guard.read_file(path).unwrap(), b"hello");
            guard.finish(true).unwrap();
            guard.begin(false, "edit");
            assert!(guard.write_file_atomic(path, b"bad").is_err());
            guard.finish(false).unwrap();
            guard.begin(true, "edit");
            guard.write_file_atomic(path, b"good").unwrap();
            guard.finish(true).unwrap();
            guard.begin(true, "edit");
            assert!(guard.write_file_atomic(path, b"bad").is_err());
            assert_eq!(fs::read(path).unwrap(), b"good");
        });
    }

    #[test]
    fn second_team_cannot_overwrite_a_change_between_edit_read_and_rename() {
        project("conflict", |a, path| {
            let b = ProjectFs::new(path.parent().unwrap());
            for guard in [&a, &b] {
                guard.begin(true, "read");
                guard.read_file(path).unwrap();
                guard.finish(true).unwrap();
                guard.begin(true, "edit");
                guard.read_file(path).unwrap();
            }
            a.write_file_atomic(path, b"newer change").unwrap();
            assert!(b.write_file_atomic(path, b"stale change").is_err());
            assert!(b.finish(false).is_err());
            assert_eq!(fs::read(path).unwrap(), b"newer change");
        });
    }

    #[test]
    fn changes_outside_the_replacement_range_still_invalidate_the_read() {
        project("external", |guard, path| {
            guard.begin(true, "read");
            guard.read_file(path).unwrap();
            guard.finish(true).unwrap();
            fs::write(path, b"hello + unrelated change").unwrap();
            guard.begin(true, "edit");
            assert!(guard.read_file(path).is_err());
            assert!(guard.finish(false).is_err());
            assert_eq!(fs::read(path).unwrap(), b"hello + unrelated change");
        });
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_escape_the_project() {
        project("links", |_, path| {
            let root = path.parent().unwrap().join("checkout");
            fs::create_dir(&root).unwrap();
            let link = root.join("alias");
            std::os::unix::fs::symlink(path, &link).unwrap();
            let guard = ProjectFs::new(&root);
            assert!(guard.stat(&link).is_err());
            assert!(guard.read_file(&link).is_err());
            assert!(guard.read_dir(path.parent().unwrap()).is_err());
        });
    }
}
