//! The local filesystem: `LocalFsOperations`, the only `FsOperations` implementation in v1
//! (spec §5). `LocalExecOperations` lands in Task 5. This is the sole file outside
//! `testutil.rs` allowed to call `std::fs` (Global Constraint 4) — everything above this
//! module reaches the filesystem only through the `FsOperations` trait.
//!
//! Unix-only (Global Constraint 15): mode preservation uses
//! `std::os::unix::fs::PermissionsExt`.

use std::fs;
use std::io;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{DirEntry, FileKind, FileMeta, FsOperations};

/// The local filesystem. The only `FsOperations` implementation in v1.
pub struct LocalFsOperations;

impl FsOperations for LocalFsOperations {
    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>> {
        fs::read(path)
    }

    /// Temp file in the same directory as the real target, mode copied from the existing
    /// file when present, then `rename`. No half-written file is ever observable.
    ///
    /// `path` may be a symlink: the temp file is renamed onto the symlink's *target*, not the
    /// symlink itself, so the link survives and only the file it points at is replaced.
    fn write_file_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        // `metadata` follows symlinks, matching this seam's "stat follows symlinks" doctrine
        // (see `stat` below): it reads the mode of whatever `path` ultimately resolves to, not
        // a symlink's own mode (always 0o120777), and is masked down to the permission bits.
        let existing_mode = match fs::metadata(path) {
            Ok(meta) => Some(meta.permissions().mode() & 0o7777),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };

        // When `path` already resolves to a file, write through to that real location so a
        // symlink at `path` is left intact and only its target is replaced. `rename` never
        // follows symlinks, so renaming onto `path` itself would destroy the link.
        let real_path = if existing_mode.is_some() {
            fs::canonicalize(path)?
        } else {
            path.to_path_buf()
        };
        let dir = real_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));

        let tmp_path = temp_sibling(dir);

        match existing_mode {
            Some(mode) => {
                // Create the temp file at a restrictive mode up front, so its contents are
                // never briefly world-readable between the write and a later chmod — matters
                // when the file being replaced is itself restrictive (e.g. 0600).
                let write_result = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&tmp_path)
                    .and_then(|mut file| file.write_all(bytes));
                if let Err(e) = write_result {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(e);
                }
                if let Err(e) = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(mode)) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(e);
                }
            }
            None => {
                fs::write(&tmp_path, bytes)?;
            }
        }

        if let Err(e) = fs::rename(&tmp_path, &real_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
        Ok(())
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path)
    }

    /// Follows symlinks.
    fn stat(&self, path: &Path) -> io::Result<FileMeta> {
        let meta = fs::metadata(path)?;
        let kind = if meta.is_dir() {
            FileKind::Dir
        } else if meta.is_file() {
            FileKind::File
        } else {
            FileKind::Other
        };
        Ok(FileMeta {
            len: meta.len(),
            kind,
        })
    }

    /// Entries sorted by name; symlinks reported as `FileKind::Symlink`, not followed.
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            let kind = if file_type.is_symlink() {
                FileKind::Symlink
            } else if file_type.is_dir() {
                FileKind::Dir
            } else if file_type.is_file() {
                FileKind::File
            } else {
                FileKind::Other
            };
            entries.push(DirEntry {
                name: entry.file_name(),
                kind,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }
}

/// A temp file path in `dir`, distinct from any concurrent caller's: pid plus an atomic
/// counter, mirroring `testutil::TempDir`'s naming scheme.
fn temp_sibling(dir: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".hephaestus-tmp-{pid}-{n}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn write_file_atomic_preserves_mode_of_existing_file() {
        let dir = TempDir::new("write-atomic-mode");
        let path = dir.write("a.txt", "old");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();

        LocalFsOperations.write_file_atomic(&path, b"new").unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    }

    #[test]
    fn write_file_atomic_through_symlink_preserves_link_and_updates_target() {
        let dir = TempDir::new("write-atomic-symlink");
        let target = dir.write("real.txt", "old");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        LocalFsOperations.write_file_atomic(&link, b"new").unwrap();

        // The symlink itself is untouched: still a symlink, still pointing at the target.
        let link_meta = fs::symlink_metadata(&link).unwrap();
        assert!(link_meta.file_type().is_symlink());
        assert_eq!(fs::read_link(&link).unwrap(), target);

        // The target's content changed and its mode was preserved (masked to permission bits).
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o640);
    }

    #[test]
    fn write_file_atomic_preserves_0600_mode() {
        let dir = TempDir::new("write-atomic-0600");
        let path = dir.write("secret.txt", "old");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        LocalFsOperations.write_file_atomic(&path, b"new").unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o600);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");

        // The existing-file path creates its temp file at a restrictive mode up front (see the
        // comment in `write_file_atomic`), a second step from the new-file path's plain
        // `fs::write` — so it gets its own leftover-temp assertion rather than relying on
        // `write_file_atomic_leaves_no_temp_file_behind`, which only exercises the `None`
        // branch.
        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["secret.txt".to_string()]);
    }

    #[test]
    fn write_file_atomic_errors_when_parent_dir_is_missing() {
        let dir = TempDir::new("write-atomic-missing-dir");
        let path = dir.path().join("no-such-subdir").join("a.txt");

        let err = LocalFsOperations
            .write_file_atomic(&path, b"x")
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn write_file_atomic_leaves_no_temp_file_behind() {
        let dir = TempDir::new("write-atomic-no-leftover");
        let path = dir.path().join("a.txt");

        LocalFsOperations
            .write_file_atomic(&path, b"content")
            .unwrap();

        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.txt".to_string()]);
    }

    #[test]
    fn read_dir_sorts_by_name_and_reports_symlinks_without_following() {
        let dir = TempDir::new("read-dir-sorted");
        dir.write("b.txt", "b");
        dir.write("a.txt", "a");
        std::os::unix::fs::symlink(dir.path().join("a.txt"), dir.path().join("c-link")).unwrap();

        let entries = LocalFsOperations.read_dir(dir.path()).unwrap();
        let names: Vec<String> = entries
            .iter()
            .map(|e| e.name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.txt", "b.txt", "c-link"]);

        let link_kind = entries.iter().find(|e| e.name == "c-link").unwrap().kind;
        assert_eq!(link_kind, FileKind::Symlink);
    }
}
