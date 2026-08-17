//! The local filesystem and local process execution: `LocalFsOperations` and
//! `LocalExecOperations`, the only `FsOperations` / `ExecOperations` implementations in v1
//! (spec §5). This is the sole file outside `testutil.rs` allowed to call `std::fs` or
//! `std::process::Command` (Global Constraint 4) — everything above this module reaches the
//! world only through the `FsOperations` / `ExecOperations` traits.
//!
//! Unix-only (Global Constraint 15): mode preservation uses
//! `std::os::unix::fs::PermissionsExt`, and `LocalExecOperations` reads a child's terminating
//! signal through `std::os::unix::process::ExitStatusExt`.

use std::fs;
use std::io;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::{
    DirEntry, EnvSpec, ExecOperations, ExecOutcome, ExecRequest, ExecStatus, FileKind, FileMeta,
    FsOperations,
};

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

/// Local process execution. Resolves the shell once, at construction, rather than looking it
/// up on `PATH` at call time (a `PATH`-injection footgun codex answers the same way).
#[derive(Debug)]
pub struct LocalExecOperations {
    shell: PathBuf,
}

impl LocalExecOperations {
    /// `/bin/bash`. `Err` if it is missing — loud, not a silent fallback to `/bin/sh`, whose
    /// grammar would then disagree with `core`'s tree-sitter-bash policy parser (design.md 3.5,
    /// spec §8.4 and Open Question Q1): `/bin/sh` is `dash` on Debian and `bash --posix` on
    /// macOS, so if the executor ran it while the classifier parses bash, the two would be
    /// reasoning about different languages, and which language that is would vary by machine. A
    /// silent fallback would make that disagreement invisible; this makes it a startup error.
    pub fn new() -> io::Result<Self> {
        Self::with_shell(PathBuf::from("/bin/bash"))
    }

    /// For tests and for a future configured shell.
    pub fn with_shell(shell: PathBuf) -> io::Result<Self> {
        if !shell.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("shell not found: {}", shell.display()),
            ));
        }
        Ok(LocalExecOperations { shell })
    }
}

/// A pipe-drain buffer shared between a reader thread and `run`. Written to incrementally (not
/// just once at EOF) so the timeout path can *snapshot* it without ever calling `join`.
type SharedBuf = Arc<Mutex<Vec<u8>>>;

/// How often the two non-blocking poll loops below (`run`'s own `try_wait` loop and
/// `wait_for_drains_until`'s `is_finished` loop) re-check for progress. This is polling
/// granularity, not policy (R2): shrinking it burns more CPU spinning between checks, growing it
/// adds up to that much latency to an already-finished check — 5ms is a reasonable balance and
/// carries no other significance, so both loops share one constant rather than each hand-rolling
/// the same literal.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Spawns a thread that copies `pipe` into `buf` in small chunks, appending after every
/// successful read rather than accumulating locally and publishing once at EOF. That
/// incremental append is what makes a snapshot meaningful before the thread has finished: at
/// any instant, `buf` holds everything read so far, whether or not the pipe has hit EOF yet.
///
/// The thread exits on EOF (`Ok(0)`) or a read error; it does not exit early on its own, and
/// nothing here ever kills it — see `run`'s doc comment for why an unfinished one is left to
/// finish on its own after a timeout.
fn spawn_drain(mut pipe: impl Read + Send + 'static, buf: SharedBuf) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut chunk = [0u8; 64 * 1024];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .extend_from_slice(&chunk[..n]),
            }
        }
    })
}

/// Takes everything drained into `buf` so far, leaving it empty. Safe to call whether or not
/// the drain thread has finished — that is the entire point of `SharedBuf`.
fn take_buf(buf: &SharedBuf) -> Vec<u8> {
    std::mem::take(&mut *buf.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
}

/// Waits for both drain threads to finish, but never past `deadline` — polled via
/// `JoinHandle::is_finished`, which does not block, so this loop can check "are we done yet?"
/// without itself risking the exact hang `SharedBuf` exists to avoid. Whichever thread (if
/// either) is still running when `deadline` passes is left running, detached: reaping it would
/// mean blocking on it, which is precisely what a deadline rules out.
///
/// This one function is what both branches of `run` share — the timeout branch calls it with a
/// `deadline` that has, by construction, already passed (so it returns immediately after one
/// non-blocking check and detaches whatever is still running, same as before this existed), and
/// the non-timeout branch calls it with the SAME `deadline` the timeout branch would have used,
/// closing the gap review finding I1 identified: a child that exits well within budget but left
/// a backgrounded descendant holding the pipes (`sleep 5 & printf 'done\n'`) used to be joined
/// unconditionally, which could block for that descendant's entire remaining lifetime — far
/// past `req.timeout` — while still reporting a "successful", on-time `Exited` outcome. Now
/// every path through `run` is bounded by the same deadline, whether the child itself timed out
/// or not.
fn wait_for_drains_until(
    stdout: thread::JoinHandle<()>,
    stderr: thread::JoinHandle<()>,
    deadline: Instant,
) {
    loop {
        if (stdout.is_finished() && stderr.is_finished()) || Instant::now() >= deadline {
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }
    // Joining an already-finished thread does not block — it just reaps it. A thread that is
    // still running at this point is left detached, exactly as on the pre-existing timeout path
    // (see `run`'s doc comment on the orphan-pipe hazard for why that is safe to leave running).
    if stdout.is_finished() {
        let _ = stdout.join();
    }
    if stderr.is_finished() {
        let _ = stderr.join();
    }
}

impl ExecOperations for LocalExecOperations {
    /// Spawns `<shell> --noprofile --norc -c <command>` with `current_dir(req.cwd)` and
    /// `req.env`, drains stdout and stderr on TWO reader threads, and enforces `req.timeout`.
    ///
    /// The two threads are not optional: reading one pipe to EOF before the other deadlocks the
    /// moment the unread pipe's buffer fills (a few tens of KB on Linux/macOS) — the classic way
    /// a `cargo build` hangs a harness forever. This function itself never reads a pipe; it only
    /// polls `Child::try_wait` while the two threads do the reading, so the single-drain
    /// deadlock cannot creep back in by accident.
    ///
    /// `run` NEVER blocks past `req.timeout` (plus one 5ms poll quantum) on either path — not
    /// just the path where `bash` itself is still running at the deadline. On timeout: kill the
    /// child, THEN wait for the reader threads to finish only up to that same deadline, and
    /// return `ExecStatus::TimedOut` with whatever output was captured by then. When the child
    /// exits on its own before the deadline: the status is honestly `Exited`/`Signalled` (the
    /// child DID finish within budget), but the OUTPUT is still bounded by the same deadline —
    /// see "the orphan-pipe hazard" below for why the child finishing does not, by itself, mean
    /// the output is complete. Descendants are never killed — `#![forbid(unsafe_code)]` rules
    /// out process groups (which need `libc`/`pre_exec`) and the sandbox owns process
    /// containment (spec §6).
    ///
    /// # The orphan-pipe hazard (why this function does NOT unconditionally `join`)
    ///
    /// `Child::kill` signals only the immediate `bash` process, and even when nothing kills it,
    /// `bash` exiting on its own does not mean every process that ever held a copy of its pipes
    /// is gone. On Unix, `bash -c '<script with more than one statement>'` does **not** always
    /// `exec`-replace itself into its last command the way `bash -c '<single bare command>'`
    /// does — empirically (verified with `ps` against a live `bash -c 'printf ...; sleep 5'`), a
    /// multi-statement script forks a real child process for its final external command. The
    /// same is true, unambiguously, any time the script itself backgrounds something
    /// (`sleep 5 &`): that is a distinct process by construction, on every shell, that keeps
    /// running after `bash` itself moves on to its next statement (or exits, if backgrounding
    /// was the last thing the script did). Either shape leaves a grandchild that inherited this
    /// `Command`'s piped stdout/stderr file descriptors — inheritance across `fork` needs no
    /// cooperation from the child. Killing (or simply outliving) `bash` does not touch that
    /// grandchild; it keeps its own copy of each pipe's write end open for as long as it lives.
    ///
    /// A pipe's read end only sees EOF once EVERY copy of its write end is closed. So a reader
    /// thread blocked in `read` does not unblock just because `bash` is gone (killed OR exited
    /// normally) — it unblocks only when every process still holding the pipe, orphaned or not,
    /// itself exits or closes the descriptor, which can be long after `req.timeout` (confirmed
    /// empirically: killing only the `bash` pid while an orphaned `sleep 5` still held the pipe
    /// left a reader blocked for the orphan's full remaining ~5s lifetime; a `bash` that exited
    /// cleanly after backgrounding one — `sleep 5 & printf 'done\n'` — left a reader blocked for
    /// the same ~5s despite `bash` itself having finished in milliseconds). A synchronous `join`
    /// on EITHER path therefore does not bound this function's wall-clock time on its own — it
    /// can block for an orphan's entire remaining lifetime, or forever, regardless of whether
    /// the immediate child was killed or exited normally, silently defeating `req.timeout`.
    ///
    /// The fix is `SharedBuf` plus `wait_for_drains_until`: each reader thread appends to an
    /// `Arc<Mutex<Vec<u8>>>` as it reads, rather than only handing back a `Vec<u8>` at the end
    /// via its `JoinHandle`, so a snapshot taken before EOF is meaningful. Both branches below
    /// wait for the drain threads only up to `deadline` — a non-blocking poll via
    /// `JoinHandle::is_finished` — then snapshot whatever is in the buffers and return. A thread
    /// still running when the wait gives up is left running, detached: it keeps reading (into a
    /// buffer nobody will look at again) until the pipe it holds finally does hit EOF, at which
    /// point it exits on its own. Dropping its `JoinHandle` does not stop it (`std::thread` has
    /// no "cancel"), so this is a genuine, intentional small leak — bounded by the fact that it
    /// disappears the moment the orphan exits or closes the descriptor, and by that thread
    /// having nothing left to do but block in `read`, holding no lock and doing no work in the
    /// meantime. If a later reader is tempted to "simplify" either branch back into a plain
    /// `join()`, this paragraph is why not to: bounding wall time is the entire point, on both
    /// paths, and joining defeats that even though it looks correct in every test that never
    /// backgrounds anything.
    ///
    /// This does mean a snapshot can be missing output that was written but not yet drained the
    /// instant the deadline (or the immediate child's own exit, on the timeout path) is checked
    /// — a reader thread wakes as soon as data is available, so in practice the window is just
    /// the 5ms poll granularity plus however long `kill`/`wait` themselves take, and every test
    /// in this file that exercises the hazard has measured zero loss across many runs — but nothing
    /// here guarantees that; a slower machine or a descendant writing at the exact instant of the
    /// deadline could, in principle, lose a fragment of the last chunk still in flight.
    fn run(&self, req: ExecRequest<'_>) -> io::Result<ExecOutcome> {
        let mut cmd = Command::new(&self.shell);
        cmd.arg("--noprofile")
            .arg("--norc")
            .arg("-c")
            .arg(req.command)
            .current_dir(req.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        match req.env {
            EnvSpec::Inherit => {}
            EnvSpec::Exact(vars) => {
                // The environment enters through `EnvSpec` or not at all (spec §6): clearing
                // first means a test's `Exact` map is the child's WHOLE environment, not an
                // overlay on whatever this process happened to inherit.
                cmd.env_clear();
                cmd.envs(vars);
            }
        }

        let mut child = cmd.spawn()?;
        // `Stdio::piped()` above guarantees both are `Some`.
        let stdout_pipe = child.stdout.take().expect("stdout was piped");
        let stderr_pipe = child.stderr.take().expect("stderr was piped");

        let stdout_buf: SharedBuf = Arc::new(Mutex::new(Vec::new()));
        let stderr_buf: SharedBuf = Arc::new(Mutex::new(Vec::new()));
        let stdout_reader = spawn_drain(stdout_pipe, Arc::clone(&stdout_buf));
        let stderr_reader = spawn_drain(stderr_pipe, Arc::clone(&stderr_buf));

        let deadline = Instant::now() + req.timeout;
        let exit_status = loop {
            if let Some(status) = child.try_wait()? {
                break Some(status);
            }
            if Instant::now() >= deadline {
                break None;
            }
            thread::sleep(POLL_INTERVAL);
        };

        // Only the timeout path needs to touch the child again: kill and reap ONLY the
        // immediate `bash` process. `wait()` here waits specifically for THIS pid to change
        // state, which SIGKILL delivers almost immediately — it does not wait on any
        // grandchild, orphaned or not.
        if exit_status.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }

        // Bounded by `deadline` on BOTH paths — see the doc comment above (review finding I1):
        // a child that exited on its own is not, by itself, proof the pipes are fully drained.
        // On the timeout path `deadline` has already passed, so this returns after one
        // non-blocking check, same as before this helper existed.
        wait_for_drains_until(stdout_reader, stderr_reader, deadline);
        let stdout_bytes = take_buf(&stdout_buf);
        let stderr_bytes = take_buf(&stderr_buf);

        // `ExecOutcome`'s fields are `String`, not `Vec<u8>` (spec §5): there is no byte-true
        // path through this seam for process output the way there is for file contents. A
        // command's output is display-only from here on, so a lossy decode — replacement
        // characters for whatever is not valid UTF-8 — is the whole story, matching `read`'s
        // own choice for file content (spec §8.1) and `bash`'s own documented "binary output is
        // its author's problem" stance (spec §8.4).
        let status = match exit_status {
            Some(status) => exec_status_from(status),
            None => ExecStatus::TimedOut,
        };

        Ok(ExecOutcome {
            stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
            stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
            status,
        })
    }
}

/// Maps a child's OS exit status onto the seam's vocabulary: a code when it exited on its own,
/// a signal number when it was killed by one. `code()` is `None` exactly when the process was
/// terminated by a signal on Unix, so `signal()` is infallible in that branch in practice; the
/// `unwrap_or(0)` is defensive rather than expected to fire.
fn exec_status_from(status: std::process::ExitStatus) -> ExecStatus {
    use std::os::unix::process::ExitStatusExt;
    match status.code() {
        Some(code) => ExecStatus::Exited { code },
        None => ExecStatus::Signalled {
            signal: status.signal().unwrap_or(0),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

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

    // ---- LocalExecOperations ----

    fn req<'a>(command: &'a str, cwd: &'a Path, env: EnvSpec<'a>) -> ExecRequest<'a> {
        req_with_timeout(command, cwd, env, Duration::from_secs(5))
    }

    fn req_with_timeout<'a>(
        command: &'a str,
        cwd: &'a Path,
        env: EnvSpec<'a>,
        timeout: Duration,
    ) -> ExecRequest<'a> {
        ExecRequest {
            command,
            cwd,
            env,
            timeout,
        }
    }

    #[test]
    fn with_shell_errs_loudly_when_the_shell_binary_is_missing() {
        // No silent fallback to another shell (spec §8.4, Open Question Q1): a missing
        // configured shell is a startup error, not a quiet substitution.
        let err = LocalExecOperations::with_shell(PathBuf::from("/nonexistent/shell/at/all"))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn run_errors_when_cwd_does_not_exist() {
        // `ExecOutcome` (ops/mod.rs, Task 1) carries no `Debug` impl, so `Result::unwrap_err`
        // is not callable here — it requires the `Ok` side to be `Debug` too, for the panic
        // message if the result turns out to be `Ok`. A plain match sidesteps that without
        // touching a file outside this task's scope.
        let exec = LocalExecOperations::new().expect("bash must exist for this test suite");
        let bogus = PathBuf::from("/no/such/directory/hephaestus-tools-test");
        match exec.run(req("true", &bogus, EnvSpec::Inherit)) {
            Err(err) => assert_eq!(err.kind(), io::ErrorKind::NotFound),
            Ok(_) => panic!("expected a spawn error for a nonexistent cwd"),
        }
    }

    #[test]
    fn run_captures_stdout_verbatim_and_a_zero_exit_code() {
        let dir = TempDir::new("exec-stdout");
        let exec = LocalExecOperations::new().expect("bash must exist for this test suite");
        let out = exec
            .run(req("printf 'a\\nb\\n'", dir.path(), EnvSpec::Inherit))
            .unwrap();
        assert_eq!(out.stdout, "a\nb\n");
        assert_eq!(out.stderr, "");
        assert_eq!(out.status, ExecStatus::Exited { code: 0 });
    }

    #[test]
    fn run_captures_stderr_separately_from_stdout() {
        let dir = TempDir::new("exec-stderr");
        let exec = LocalExecOperations::new().expect("bash must exist for this test suite");
        let out = exec
            .run(req(
                "printf 'out\\n'; printf 'err\\n' >&2",
                dir.path(),
                EnvSpec::Inherit,
            ))
            .unwrap();
        assert_eq!(out.stdout, "out\n");
        assert_eq!(out.stderr, "err\n");
    }

    #[test]
    fn run_reports_signalled_status_for_kill_minus_9() {
        let dir = TempDir::new("exec-signal");
        let exec = LocalExecOperations::new().expect("bash must exist for this test suite");
        let out = exec
            .run(req("kill -9 $$", dir.path(), EnvSpec::Inherit))
            .unwrap();
        assert_eq!(out.status, ExecStatus::Signalled { signal: 9 });
    }

    #[test]
    fn run_honors_cwd_via_current_dir_not_a_process_global() {
        let dir = TempDir::new("exec-cwd");
        let exec = LocalExecOperations::new().expect("bash must exist for this test suite");
        let out = exec.run(req("pwd", dir.path(), EnvSpec::Inherit)).unwrap();
        // Compared against the CANONICALIZED path, not `dir.path()` verbatim: `std::env::
        // temp_dir()` returns `/var/folders/...` on macOS, but `/var` is itself a symlink to
        // `/private/var`. `Command::current_dir` does not set `$PWD` for the child, so bash's
        // `pwd` builtin falls back to `getcwd(2)`, which reports the physical (symlink-
        // resolved) path — `/private/var/folders/...` — not the logical one this test started
        // from. Canonicalizing the expected side makes the assertion match on every platform;
        // on Linux, where `/tmp` is not itself a symlink, canonicalization is a no-op.
        let expected = dir
            .path()
            .canonicalize()
            .expect("TempDir path must exist and be canonicalizable");
        assert_eq!(out.stdout.trim_end(), expected.to_str().unwrap());
    }

    #[test]
    fn run_with_env_exact_clears_inherited_vars_and_is_hermetic() {
        let dir = TempDir::new("exec-env-exact");
        let exec = LocalExecOperations::new().expect("bash must exist for this test suite");
        let mut vars = BTreeMap::new();
        vars.insert("FOO".to_string(), "bar".to_string());
        // Note: HOME is deliberately absent from `vars` — `EnvSpec::Exact` is the child's WHOLE
        // environment, so a variable this test process itself has (HOME almost always is) must
        // come back empty rather than leaking through.
        let out = exec
            .run(req(
                "printf '%s|%s' \"$FOO\" \"$HOME\"",
                dir.path(),
                EnvSpec::Exact(&vars),
            ))
            .unwrap();
        assert_eq!(out.stdout, "bar|");
    }

    // ---- the orphan-pipe hazard (the centerpiece regression test — see `run`'s doc comment) ----

    #[test]
    fn run_times_out_promptly_even_when_a_backgrounded_descendant_still_holds_the_pipes() {
        // `sleep 5 &` backgrounds a grandchild that inherits this `Command`'s piped stdout AND
        // stderr and unambiguously outlives the `bash` process that spawned it — no reliance on
        // bash's fork-vs-exec optimization for a script's last command, unlike the test below.
        // Killing only the immediate `bash` pid (this crate has no process groups) leaves that
        // grandchild holding both pipes open for the remainder of its own ~5s life. A `run` that
        // joined its reader threads after `kill` would block for that whole remaining duration;
        // this test pins that it does not, and that the output captured before the kill (the
        // `printf`) still comes back.
        let dir = TempDir::new("exec-timeout-orphan-pipe");
        let exec = LocalExecOperations::new().expect("bash must exist for this test suite");

        let started = Instant::now();
        let out = exec
            .run(req_with_timeout(
                "printf 'started\\n'; sleep 5 & sleep 5",
                dir.path(),
                EnvSpec::Inherit,
                Duration::from_millis(200),
            ))
            .unwrap();
        let elapsed = started.elapsed();

        assert_eq!(out.status, ExecStatus::TimedOut);
        assert_eq!(out.stdout, "started\n");
        // NEW (T1 review): raised from <1s to <3s — this is a "distinguish from the 5s the
        // orphan would otherwise hold the pipes for" proof, not a precise 200ms-deadline check,
        // so it can afford more headroom against load-induced scheduling delay while the gap to
        // 5s stays sharp.
        assert!(
            elapsed < Duration::from_secs(3),
            "run() must return well clear of the orphan's 5s lifetime even under load, took \
             {elapsed:?}"
        );
    }

    #[test]
    fn run_times_out_promptly_when_the_last_statement_is_forked_not_exec_replaced() {
        // A DIFFERENT hazard shape from the test above, empirically confirmed with `ps` against
        // a live process (see `run`'s doc comment): `bash -c '<stmt1>; <stmt2>'` forks a real
        // child for `<stmt2>` rather than `exec`-replacing itself into it, even with no explicit
        // `&` anywhere. That forked child inherits the pipes exactly as a backgrounded one does,
        // so it is orphaned by the same "kill only the immediate `bash` pid" limitation.
        let dir = TempDir::new("exec-timeout-forked-last-command");
        let exec = LocalExecOperations::new().expect("bash must exist for this test suite");

        let started = Instant::now();
        let out = exec
            .run(req_with_timeout(
                "printf 'started\\n'; sleep 5",
                dir.path(),
                EnvSpec::Inherit,
                Duration::from_millis(200),
            ))
            .unwrap();
        let elapsed = started.elapsed();

        assert_eq!(out.status, ExecStatus::TimedOut);
        assert_eq!(out.stdout, "started\n");
        // NEW (T1 review): same headroom rationale as the orphan-pipe test above — <1s → <3s.
        assert!(
            elapsed < Duration::from_secs(3),
            "run() must return well clear of the forked descendant's 5s lifetime even under \
             load, took {elapsed:?}"
        );
    }

    #[test]
    fn run_returns_promptly_when_the_child_exits_but_a_backgrounded_descendant_still_holds_the_pipes()
     {
        // The NON-timeout counterpart of the two tests above (review finding I1): here the
        // child (`bash`) exits well within `req.timeout` on its own — `printf 'done\n'` is a
        // bash BUILTIN, so it runs in-process and `bash` exits immediately after, no fork/exec
        // for it at all — but `sleep 5 &` was already backgrounded first and inherited both
        // pipes. `try_wait` reports `Exited` almost instantly, long before the 200ms deadline,
        // but the orphaned `sleep 5` still holds the pipes open for its own remaining ~5s life.
        // Before the I1 fix, the non-timeout branch called `.join()` unconditionally and this
        // call took ~5s, reporting a misleadingly slow "success". The fix applies the same
        // snapshot-not-join mechanism used on the timeout path to this path too, bounded by the
        // same `deadline` — this test pins that `run()` returns well under a second, that the
        // status is still honestly `Exited { code: 0 }` (the child DID exit within budget), and
        // that the output captured before the deadline (`"done\n"`) still comes back.
        let dir = TempDir::new("exec-non-timeout-orphan-pipe");
        let exec = LocalExecOperations::new().expect("bash must exist for this test suite");

        let started = Instant::now();
        let out = exec
            .run(req_with_timeout(
                "sleep 5 & printf 'done\\n'",
                dir.path(),
                EnvSpec::Inherit,
                Duration::from_millis(200),
            ))
            .unwrap();
        let elapsed = started.elapsed();

        assert_eq!(out.status, ExecStatus::Exited { code: 0 });
        assert_eq!(out.stdout, "done\n");
        // NEW (T1 review): same headroom rationale — <1s → <3s.
        assert!(
            elapsed < Duration::from_secs(3),
            "run() must return well clear of the orphan's 5s lifetime even when the child \
             exited but a backgrounded descendant still holds the pipes, took {elapsed:?}"
        );
    }

    #[test]
    fn run_of_a_normal_fast_command_is_not_slowed_by_the_drain_poll() {
        // The non-regression companion to the test above: an ordinary command with no
        // descendants at all must not pick up any measurable latency from the new
        // wait-for-drains-until-deadline loop. Both reader threads see EOF within microseconds
        // of `bash` exiting (nothing else holds the pipes), so the poll loop's first
        // non-blocking `is_finished()` check should already see both done, taking neither of
        // its 5ms sleep steps.
        let dir = TempDir::new("exec-fast-command-no-slowdown");
        let exec = LocalExecOperations::new().expect("bash must exist for this test suite");

        let started = Instant::now();
        let out = exec
            .run(req_with_timeout(
                "true",
                dir.path(),
                EnvSpec::Inherit,
                Duration::from_secs(5),
            ))
            .unwrap();
        let elapsed = started.elapsed();

        assert_eq!(out.status, ExecStatus::Exited { code: 0 });
        assert!(
            elapsed < Duration::from_millis(100),
            "a command with no descendants must return almost immediately, took {elapsed:?}"
        );
    }
}
