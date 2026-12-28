//! The `FsOperations` / `ExecOperations` seam (spec §5). This is the only extension point in
//! the crate: every tool touches the world exclusively through `&dyn FsOperations` /
//! `&dyn ExecOperations`, never `std::fs` or `std::process::Command` directly (Global
//! Constraint 4). `local` holds the one implementation this crate ships.

pub mod local;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::time::Duration;

/// Filesystem operations a tool may perform. Implementations must not follow symlinks in
/// `read_dir` (entries report their own kind) and must follow them in `stat`.
pub trait FsOperations: Send + Sync {
    /// Read a whole file's contents.
    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>>;
    /// Write via temp-file-and-rename, preserving the existing file's mode when it exists. No
    /// half-written file is ever observable.
    ///
    /// When `path` already resolves to a file, it is canonicalized first — symlinks followed,
    /// matching `stat`'s own "follows symlinks" doctrine below — and the temp file is created,
    /// written, and renamed in the *canonical* target's directory, which is not necessarily
    /// `path`'s own parent when an ancestor or the leaf is a symlink. A symlinked `path`
    /// therefore updates the file the link points at; `rename` never follows symlinks, so the
    /// link itself is never replaced. When `path` does not yet exist there is nothing to
    /// resolve, and it is written at that literal path.
    ///
    /// Honesty note: for a pre-existing target this means the seam's actual filesystem
    /// operations land on the canonicalized path, not literally `resolve(cwd, arg)` as handed
    /// to this call — §6's path guarantee describes the argument a tool passes to the seam,
    /// not the path the OS ultimately touches for a write. Containment for writes is therefore
    /// the sandbox's job, not this seam's — design §6 concedes exactly this (a symlink can
    /// point anywhere no lexical check catches).
    fn write_file_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    /// Create a directory and all missing parent directories.
    fn create_dir_all(&self, path: &Path) -> io::Result<()>;
    /// Metadata about `path`. Follows symlinks.
    fn stat(&self, path: &Path) -> io::Result<FileMeta>;
    /// Entries sorted by name; symlinks reported as `FileKind::Symlink`, not followed.
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>>;
}

/// Child-process execution a tool may perform. Exactly one method: everything else about the
/// call — the command line, the directory, the environment, the timeout — is in `ExecRequest`.
pub trait ExecOperations: Send + Sync {
    /// Run a command to completion, or until `req.timeout` elapses.
    fn run(&self, req: ExecRequest<'_>) -> io::Result<ExecOutcome>;
}

/// Metadata about a filesystem entry, as reported by `FsOperations::stat`.
#[derive(Clone, Debug)]
pub struct FileMeta {
    /// Size in bytes.
    pub len: u64,
    /// What kind of entry this is.
    pub kind: FileKind,
}

/// The kind of a filesystem entry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileKind {
    /// A regular file.
    File,
    /// A directory.
    Dir,
    /// A symbolic link, reported without following it.
    Symlink,
    /// Anything else (device, socket, FIFO, ...).
    Other,
}

/// One entry returned by `FsOperations::read_dir`.
#[derive(Clone, Debug)]
pub struct DirEntry {
    /// The entry's file name, without its parent directory.
    pub name: OsString,
    /// The entry's own kind — symlinks are reported as `FileKind::Symlink`, not followed.
    pub kind: FileKind,
}

/// A request to run one child process.
pub struct ExecRequest<'a> {
    /// The command line, interpreted by the shell the implementation runs.
    pub command: &'a str,
    /// The child's working directory.
    pub cwd: &'a Path,
    /// The child's environment.
    pub env: EnvSpec<'a>,
    /// Wall-clock budget for the child; the implementation kills it on expiry.
    pub timeout: Duration,
}

/// How to build a child's environment. `Inherit` is what `core` uses in production; `Exact`
/// is what makes a test hermetic. Two variants, both with a caller.
pub enum EnvSpec<'a> {
    /// Inherit the current process's environment.
    Inherit,
    /// Use exactly this environment, and nothing else.
    Exact(&'a BTreeMap<String, String>),
}

/// The result of running a child process to completion or timeout.
pub struct ExecOutcome {
    /// Everything the child wrote to stdout.
    pub stdout: String,
    /// Everything the child wrote to stderr.
    pub stderr: String,
    /// How the child ended.
    pub status: ExecStatus,
}

/// How a child process ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExecStatus {
    /// The child exited on its own with this exit code.
    Exited {
        /// The process's exit code.
        code: i32,
    },
    /// The child was terminated by this signal.
    Signalled {
        /// The signal number that terminated the child.
        signal: i32,
    },
    /// The child outlived its timeout and was killed.
    TimedOut,
}

impl From<ExecStatus> for hephaestus_events::CheckProcess {
    fn from(status: ExecStatus) -> Self {
        match status {
            ExecStatus::Exited { code } => Self::Exited { code },
            ExecStatus::Signalled { signal } => Self::Signalled { signal },
            ExecStatus::TimedOut => Self::TimedOut,
        }
    }
}
