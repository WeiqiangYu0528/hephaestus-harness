//! `Git` — the one place a process gets spawned in this crate (diffs-plan.md Task 2). Every
//! other module (`snapshot.rs`, `manifest.rs`, `render.rs`, Tasks 3-4) drives `git` through
//! `Git::run`/`Git::run_with_env`; none of them may call [`std::process::Command`] directly. That
//! is a grep-checked acceptance criterion, not a convention: counting matching lines for
//! `std::process::Command`'s constructor across this crate's `src/` must read 1, and the single
//! occurrence is [`run_inner_with_env`]'s spawn call below — the one place both entry points
//! above ultimately reach. (Spelled out as a path rather than the bare method name here,
//! deliberately — this very sentence would otherwise be a second match for the literal grep
//! pattern the acceptance criterion uses, status.rs's `crate_source_contains_no_hashmap` test
//! dodges the same self-reference trap the same way.)
//!
//! `Outcome` is a value, never `Result` — Global Constraint 17, `sandbox::confine`'s doctrine
//! applied to a subprocess: "is this a repository," "is `git` installed," "did it finish in
//! time," and "did it succeed" are all facts a caller reports, not errors a caller propagates.
//! The four invocations diffs.md §2.5 lists (`probe`, the two `capture`s, `manifest`, `render`)
//! all end up here, `-C <root>` and all, and every one of them runs inside the scrubbed
//! environment diffs.md §2.7 specifies — Global Constraint 9's "fixed argv the model cannot
//! influence" is what makes shelling out here a non-issue for `core::orchestrator`'s choke
//! point (diffs.md §2.9): nothing in this module reads a caller-supplied string into an argv
//! position other than a path or an already-validated object id, and nothing here ever
//! constructs a `serde_json::Value`.
//!
//! # Why `-C <root>` and not `Command::current_dir`
//!
//! `std::env::set_current_dir` mutates the whole process's working directory — global,
//! unsynchronized state in a `server` that runs N sessions on one dispatch thread (CLAUDE.md's
//! "Server and client" section). Passing `-C <root>` as an ordinary argument lets `git` resolve
//! the path itself, entirely inside the child process, so this crate never touches the
//! caller's cwd. `Constraint 1`'s "no async runtime" and "blocking, one thread per in-flight
//! call" shape are exactly the setting `set_current_dir` would be unsafe in.
//!
//! # Why the reader threads, not a sequential `read_to_end` per pipe
//!
//! A pipe's OS buffer is a few tens of KB (platform-dependent; 64 KiB is the conservative
//! floor this crate tests against). Reading stdout to EOF before touching stderr deadlocks the
//! moment `git`'s stderr fills while `git` is still writing to stdout — `git diff` on a large
//! change can and does write megabytes to stdout with nothing on stderr, but the OTHER
//! direction (e.g. a `git` built with a warning-happy `core.hooksPath` writing progress to
//! stderr while it also writes a large manifest to stdout) is exactly the shape this would
//! hang on, and it is the textbook `std::process::Command` pipe-deadlock this module exists to
//! not have. `run_inner` spawns one thread per pipe (`std::thread::scope`, CLAUDE.md's own
//! "overlap uses `std::thread::scope`, one thread per in-flight call") so both pipes drain
//! concurrently with the `try_wait` poll loop; neither reader can ever block the other, and
//! neither can block the poll loop. `git_output_over_64kib_on_both_pipes_is_captured_without_deadlock`
//! below proves it against genuinely interleaved, concurrent writers on both streams — not just
//! a single large stream, which a naive sequential-read implementation would pass by accident.
//!
//! This crate's fixed argv never backgrounds a detached grandchild the way an arbitrary `bash`
//! script can (`tools::ops::local`'s `LocalExecOperations::run` has an extensive doc comment on
//! that exact hazard, for the tool that runs arbitrary shell). `git` itself does not fork and
//! detach descendants that outlive it under any of §2.5's four invocations with
//! `diff.external=` neutralised, so killing the immediate child on timeout and then joining
//! (not merely polling `is_finished` on) the reader threads is sufficient here — the threads
//! finish within the same `kill`/`wait` window, not an orphan's remaining lifetime.
//!
//! # Why `GIT_CONFIG_NOSYSTEM` is not set
//!
//! diffs.md §2.7: it would also drop `core.excludesFile`, silently changing which paths
//! `git add -A` ignores — a change to §2.6's inclusion table by side effect, not by decision.
//! The two settings system config could otherwise leak (a pager, an external diff driver) are
//! neutralised individually instead, via `GIT_CONFIG_PARAMETERS` below.

#![allow(dead_code)]
// Every item in this file is unreached from `lib.rs`'s four public stubs until `snapshot.rs`
// (Task 3) starts calling `Git::run` for real — status.rs's `MAX_STDERR_BYTES` /
// `bounded_detail` needed the identical, per-item `#[allow(dead_code)]` for the identical
// reason (Task 1's own text), and this file is one module rather than a handful of scattered
// constants, so one file-scoped `#![allow(dead_code)]` says the same thing without repeating
// the same comment on every item below. This is deliberately provisioned, already-tested code
// (every symbol here is exercised by this file's own `#[cfg(test)]` block), not a defect.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::SNAPSHOT_TIMEOUT;

/// How often the `try_wait` poll loop below re-checks for progress. Polling granularity, not
/// policy — mirrors `tools::ops::local::POLL_INTERVAL`'s own value and its own reasoning
/// (shrinking it burns more CPU spinning, growing it adds up to that much latency to an
/// already-finished check); this crate cannot import that constant (`ALLOWED["vcs"] = set()`),
/// so it is repeated here rather than shared.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// The fixed harness identity diffs.md §2.7 requires for `GIT_AUTHOR_*`/`GIT_COMMITTER_*`.
/// Arbitrary but constant: the *value* carries no meaning, only its fixedness does — the same
/// worktree state must always produce the same commit [`crate::ObjectId`] (§4's determinism
/// claim), which only holds if identity and timestamp never vary. Not a retry budget, timeout,
/// or threshold, so Global Constraint 10's `PROVENANCE:` requirement does not bind it.
const GIT_IDENTITY_NAME: &str = "Hephaestus";
/// See [`GIT_IDENTITY_NAME`].
const GIT_IDENTITY_EMAIL: &str = "hephaestus@localhost";

/// The result of one `git` invocation. A value, never wrapped in `Result` at this crate's
/// boundary (Global Constraint 17) — `Spawn` is the one variant that carries an [`io::Error`](std::io::Error),
/// and it is data describing why the OS could not start the process, not a `?`-propagated
/// failure a caller must handle with `match`/`unwrap` discipline of its own choosing.
pub(crate) enum Outcome {
    /// The child ran to completion (however it exited) before the timeout.
    Completed {
        /// The process's exit code, or `None` when it was terminated by a signal rather than
        /// exiting on its own — honestly absent rather than coerced to a sentinel value.
        code: Option<i32>,
        /// Everything written to stdout before exit.
        stdout: Vec<u8>,
        /// Everything written to stderr before exit.
        stderr: Vec<u8>,
    },
    /// The child was still running at [`SNAPSHOT_TIMEOUT`] and was killed and reaped. Whatever
    /// partial output existed is discarded — a timed-out `git` invocation has nothing honest to
    /// report about its output, only that it did not finish.
    TimedOut,
    /// The OS could not start the process at all (missing binary, permissions, …). Carries the
    /// raw [`io::Error`](std::io::Error) for diagnostics; callers map it onto
    /// [`crate::VcsStatus::GitUnavailable`].
    Spawn(std::io::Error),
}

/// Drives one repository's `git` invocations. Holds the repository root and, since Task 2 has
/// no caller yet to thread a real one through, the child program name — always `"git"` in
/// production; overridable only under `#[cfg(test)]` so this module's own tests can exercise a
/// missing binary and a hanging process without a `git` subcommand that does either.
pub(crate) struct Git {
    root: PathBuf,
    program: OsString,
    /// Whether `run_inner` prefixes the argv with `-C root` — true for a real `git` binary
    /// (every production caller, via [`new`](Self::new)), false for
    /// [`with_program`](Self::with_program)'s test-only substitutes, which are ordinary Unix
    /// utilities (`sleep`, `/bin/sh`) with no `-C` flag of their own to mean "run rooted here."
    dash_c: bool,
}

impl Git {
    /// A runner rooted at `root`. Does not touch the filesystem or spawn anything — `root` is
    /// passed to every invocation as `-C root`, never as `Command::current_dir` (see this
    /// module's doc comment for why).
    #[must_use]
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            program: OsString::from("git"),
            dash_c: true,
        }
    }

    /// Test-only: a runner that spawns `program` instead of `git`, with no `-C root` prefix
    /// (see the `dash_c` field), so a test can exercise [`Outcome::Spawn`] against a binary
    /// that truly does not exist, or a hang against a process this module can safely kill
    /// (`sleep`) without needing a `git` subcommand that does either.
    #[cfg(test)]
    #[must_use]
    fn with_program(root: &Path, program: &str) -> Self {
        Self {
            root: root.to_path_buf(),
            program: OsString::from(program),
            dash_c: false,
        }
    }

    /// Runs `program -C root <args>` inside the environment diffs.md §2.7 specifies, with
    /// `commit_timestamp` (Unix seconds) as `GIT_AUTHOR_DATE`/`GIT_COMMITTER_DATE` — caller-
    /// supplied, never `std::time::SystemTime::now()` (CLAUDE.md's `Clock` seam, extended to
    /// this crate: `vcs` cannot depend on `core`'s `Clock` trait itself, `ALLOWED["vcs"] =
    /// set()`, so the value crosses as a plain `i64` and `server` is what threads its injected
    /// `Clock` through to here, in Task 7). Never panics on a child-handle operation; never
    /// returns `Err` — see [`Outcome`].
    #[must_use]
    pub(crate) fn run(&self, args: &[&OsStr], commit_timestamp: i64) -> Outcome {
        self.run_inner(args, commit_timestamp).0
    }

    /// Like [`run`](Self::run), plus `extra_env` applied on top of [`apply_environment`]'s fixed
    /// set — added in Task 3 for `snapshot.rs`'s `GIT_INDEX_FILE` (diffs.md §2.5 step 2's
    /// isolated-index mechanism), which §2.7's environment does not cover because it is not a
    /// determinism setting, it is the whole isolation mechanism. Kept as a separate method
    /// rather than widening `run`'s own signature so every one of Task 2's existing call sites
    /// and tests is untouched.
    #[must_use]
    pub(crate) fn run_with_env(
        &self,
        args: &[&OsStr],
        commit_timestamp: i64,
        extra_env: &[(&str, &OsStr)],
    ) -> Outcome {
        self.run_inner_with_env(args, commit_timestamp, extra_env).0
    }

    /// [`run`](Self::run)'s real body, plus the (already waited-on, on every path) [`Child`] —
    /// exposed so this module's own tests can call `try_wait` on it *after* the function
    /// returns and observe the cached exit status Rust's `std::process::Child` keeps once
    /// `wait`/`try_wait` has succeeded once, which is what proves the timeout path left no
    /// zombie rather than merely asserting it by inspection. `run` itself discards the `Child`;
    /// production code never needs it.
    fn run_inner(&self, args: &[&OsStr], commit_timestamp: i64) -> (Outcome, Option<Child>) {
        self.run_inner_with_env(args, commit_timestamp, &[])
    }

    /// [`run_inner`](Self::run_inner)'s real body, generalised over `extra_env` — see
    /// [`run_with_env`](Self::run_with_env) for why it exists. Still this crate's one and only
    /// process-spawn site: `run_inner` and `run_with_env` both fall through to here.
    fn run_inner_with_env(
        &self,
        args: &[&OsStr],
        commit_timestamp: i64,
        extra_env: &[(&str, &OsStr)],
    ) -> (Outcome, Option<Child>) {
        let mut command = Command::new(&self.program);
        if self.dash_c {
            command.arg("-C").arg(&self.root);
        }
        command.args(args);
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        apply_environment(&mut command, commit_timestamp);
        for (key, value) in extra_env {
            command.env(key, value);
        }

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => return (Outcome::Spawn(err), None),
        };

        // `Stdio::piped()` above guarantees both are `Some` — an absent pipe here would be this
        // function's own bug, not a caller mistake, so `expect` (not a caller-facing `Result`)
        // is the honest choice; this is the "no unwrap on a child handle" rule read narrowly:
        // the handles this rule is about are `wait`/`try_wait`/`kill`, which can genuinely fail
        // for OS reasons a caller cannot predict, and none of those calls below ever unwraps.
        let stdout_pipe = child.stdout.take().expect("stdout was piped");
        let stderr_pipe = child.stderr.take().expect("stderr was piped");

        let (stdout, stderr, exit_status) = thread::scope(|scope| {
            let stdout_handle = scope.spawn(move || read_to_end(stdout_pipe));
            let stderr_handle = scope.spawn(move || read_to_end(stderr_pipe));

            let deadline = Instant::now() + SNAPSHOT_TIMEOUT;
            let exit_status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Some(status),
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            break None;
                        }
                        thread::sleep(POLL_INTERVAL);
                    }
                    // An OS-level failure to poll is treated the same as a timeout: there is no
                    // honest exit status to report, so kill-and-reap below still runs rather
                    // than leaving the child's fate unresolved.
                    Err(_) => break None,
                }
            };

            if exit_status.is_none() {
                // Timeout (or a `try_wait` error): kill and reap so no zombie survives this
                // call. `git`'s fixed argv never backgrounds a detached descendant (see this
                // module's doc comment), so killing the immediate child is sufficient — there
                // is no orphan still holding a pipe open the way an arbitrary `bash` script
                // could leave behind.
                let _ = child.kill();
                let _ = child.wait();
            }

            let stdout = stdout_handle.join().unwrap_or_default();
            let stderr = stderr_handle.join().unwrap_or_default();
            (stdout, stderr, exit_status)
        });

        let outcome = match exit_status {
            Some(status) => Outcome::Completed {
                code: status.code(),
                stdout,
                stderr,
            },
            None => Outcome::TimedOut,
        };
        (outcome, Some(child))
    }
}

/// Reads `pipe` to EOF, discarding a mid-read I/O error in favour of whatever was captured
/// before it — the same "partial output over none" choice `Outcome::TimedOut` makes at the
/// process level, applied at the pipe level.
fn read_to_end(mut pipe: impl Read) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = pipe.read_to_end(&mut buf);
    buf
}

/// Sets every environment variable diffs.md §2.7 lists, verbatim, overriding whatever this
/// process itself inherited — deliberate, not an oversight: a user's own `GIT_PAGER` or
/// `GIT_AUTHOR_NAME` must never leak into a harness-authored snapshot commit. Does **not**
/// clear the inherited environment first (no `Command::env_clear`): `PATH` (to find `git`
/// itself), `HOME`, and `TMPDIR` are left exactly as this process has them, because `git` needs
/// at least the first to run at all and this module's job is to scrub the *specific* variables
/// diffs.md names, not to sandbox the child from its host environment wholesale (that is
/// `sandbox`'s job, and `vcs`'s fixed argv is outside its remit per diffs.md §2.9).
fn apply_environment(command: &mut Command, commit_timestamp: i64) {
    // `core.quotepath=false` (paths with non-ASCII bytes print raw, not C-quoted — `manifest.rs`
    // and `render.rs`, Task 4, both need this), `diff.external=` (never shell out to a
    // repo-configured external diff driver — diffs.md §5.7's security ruling), `core.pager=cat`
    // (never invoke a pager; there is no terminal on the other end of this pipe).
    command.env(
        "GIT_CONFIG_PARAMETERS",
        "'core.quotepath=false' 'diff.external=' 'core.pager=cat'",
    );
    // Never block on credentials.
    command.env("GIT_TERMINAL_PROMPT", "0");
    // Never take index.lock — a concurrent `git` in the user's own terminal must not fail
    // because of us.
    command.env("GIT_OPTIONAL_LOCKS", "0");
    command.env("LC_ALL", "C");
    command.env("TZ", "UTC");

    // GIT_CONFIG_NOSYSTEM is deliberately NOT set here — see this module's top-level doc
    // comment for why (diffs.md §2.7: it would also drop `core.excludesFile`, changing what
    // §2.6's table promises about ignored paths).

    // Fixed identity, fixed (caller-supplied) timestamp: the same worktree state must always
    // produce the same commit object id (diffs.md §4). `<seconds> +0000` is git's own raw date
    // format; the explicit `+0000` offset is what makes `TZ=UTC` above belt-and-suspenders
    // rather than load-bearing for this particular value.
    let date = format!("{commit_timestamp} +0000");
    command.env("GIT_AUTHOR_NAME", GIT_IDENTITY_NAME);
    command.env("GIT_AUTHOR_EMAIL", GIT_IDENTITY_EMAIL);
    command.env("GIT_AUTHOR_DATE", &date);
    command.env("GIT_COMMITTER_NAME", GIT_IDENTITY_NAME);
    command.env("GIT_COMMITTER_EMAIL", GIT_IDENTITY_EMAIL);
    command.env("GIT_COMMITTER_DATE", &date);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A fixed, arbitrary commit timestamp for tests that do not care what it is, only that it
    /// is caller-supplied rather than real time.
    const TEST_TIMESTAMP: i64 = 1_700_000_000;

    /// Temporary directory under `std::env::temp_dir()`, named from the pid and an atomic
    /// counter, recursively deleted on `Drop` — `crates/tools/src/testutil.rs`'s `TempDir`
    /// exactly, reimplemented here because `vcs` cannot depend on `tools`
    /// (`ALLOWED["vcs"] = set()`) and Task 2's file list is `git.rs` alone, not a new shared
    /// test-support module.
    struct TempDir {
        path: PathBuf,
    }

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("hephaestus-vcs-git-{label}-{pid}-{n}"));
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

    /// `git init`s `dir` through the very `Git::run` under test — the only
    /// `std::process::Command` call site in this crate, so test fixtures must go through it too
    /// rather than opening a second one.
    fn init_repo(dir: &Path) -> Git {
        let git = Git::new(dir);
        let outcome = git.run(&[OsStr::new("init")], TEST_TIMESTAMP);
        match outcome {
            Outcome::Completed { code: Some(0), .. } => git,
            other => panic!("git init failed in fixture: {}", describe(&other)),
        }
    }

    /// A `{:?}`-shaped summary good enough for a panic message, without deriving `Debug` on
    /// `Outcome` itself (its `Completed` variant can carry hundreds of KB of `Vec<u8>`, which
    /// would flood a failing assertion's output).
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

    // ---- a successful run captures stdout ----

    #[test]
    fn successful_run_captures_stdout() {
        let dir = TempDir::new("success");
        let git = init_repo(dir.path());

        let outcome = git.run(
            &[OsStr::new("rev-parse"), OsStr::new("--show-toplevel")],
            TEST_TIMESTAMP,
        );

        match outcome {
            Outcome::Completed {
                code: Some(0),
                stdout,
                stderr,
            } => {
                let printed = String::from_utf8(stdout).expect("git prints UTF-8 paths here");
                let printed_path = Path::new(printed.trim());
                let expected = std::fs::canonicalize(dir.path()).expect("canonicalize fixture");
                assert_eq!(
                    std::fs::canonicalize(printed_path).expect("canonicalize git's answer"),
                    expected
                );
                assert!(stderr.is_empty());
            }
            other => panic!("expected a clean rev-parse, got {}", describe(&other)),
        }
    }

    // ---- a failing run captures stderr and a non-zero code without an Err ----

    #[test]
    fn failing_run_captures_stderr_and_nonzero_code() {
        let dir = TempDir::new("failure");
        let git = init_repo(dir.path());

        let outcome = git.run(&[OsStr::new("not-a-real-git-subcommand")], TEST_TIMESTAMP);

        match outcome {
            Outcome::Completed {
                code,
                stdout: _,
                stderr,
            } => {
                assert_ne!(code, Some(0), "a bogus subcommand must not report success");
                assert!(
                    !stderr.is_empty(),
                    "git explains an unknown subcommand on stderr"
                );
            }
            other => panic!(
                "a bogus subcommand is a completed, failing process, not {}",
                describe(&other)
            ),
        }
    }

    // ---- a nonexistent binary yields Spawn, never panics ----

    #[test]
    fn nonexistent_binary_yields_spawn() {
        let dir = TempDir::new("spawn");
        let git = Git::with_program(
            dir.path(),
            "hephaestus-vcs-test-definitely-nonexistent-binary",
        );

        let outcome = git.run(&[], TEST_TIMESTAMP);

        match outcome {
            Outcome::Spawn(_) => {}
            other => panic!("expected Spawn, got {}", describe(&other)),
        }
    }

    // ---- a sleeping child is killed at the timeout, and reaped, not left a zombie ----

    #[test]
    fn sleeping_child_is_reaped_not_left_a_zombie() {
        let dir = TempDir::new("timeout");
        // `SNAPSHOT_TIMEOUT` is 5s; sleep comfortably past it so the timeout path, not a race,
        // is what this test exercises.
        let git = Git::with_program(dir.path(), "sleep");

        let (outcome, child) = git.run_inner(&[OsStr::new("3600")], TEST_TIMESTAMP);

        match outcome {
            Outcome::TimedOut => {}
            other => panic!("expected TimedOut, got {}", describe(&other)),
        }

        // `run_inner` already called `wait()` on the timeout path, which caches the exit
        // status inside `std::process::Child` — so this `try_wait()` returns the cached
        // `Ok(Some(_))` immediately rather than touching the OS again. A hang here, or an
        // `Err`, would mean the child was never actually reaped.
        let mut child = child.expect("run_inner returns the Child on every path");
        let status = child
            .try_wait()
            .expect("a reaped child's status is available, not an OS error");
        assert!(
            status.is_some(),
            "the child must already be reaped after a TimedOut outcome"
        );
    }

    // ---- output larger than 64 KiB on BOTH pipes, written concurrently, is fully captured ----

    #[test]
    fn large_concurrent_output_on_both_pipes_is_captured_without_deadlock() {
        let dir = TempDir::new("large-output");
        // Two backgrounded pipelines inside one `sh -c`, so stdout and stderr fill
        // concurrently — the shape that deadlocks a sequential "drain stdout, then stderr"
        // implementation the moment the unread pipe's OS buffer (tens of KB) fills while the
        // other is still being written. `head -c` bounds each stream comfortably past the
        // 64 KiB floor this test is named for; `wait` blocks the shell until both finish.
        let script = "(yes A | head -c 200000) & (yes B | head -c 200000 1>&2) & wait";
        let git = Git::with_program(dir.path(), "/bin/sh");

        let outcome = git.run(&[OsStr::new("-c"), OsStr::new(script)], TEST_TIMESTAMP);

        match outcome {
            Outcome::Completed {
                code: Some(0),
                stdout,
                stderr,
            } => {
                const FLOOR: usize = 64 * 1024;
                assert!(
                    stdout.len() >= FLOOR,
                    "stdout: only {} bytes captured",
                    stdout.len()
                );
                assert!(
                    stderr.len() >= FLOOR,
                    "stderr: only {} bytes captured",
                    stderr.len()
                );
                assert!(stdout.iter().all(|&b| b == b'A' || b == b'\n'));
                assert!(stderr.iter().all(|&b| b == b'B' || b == b'\n'));
            }
            other => panic!("expected a clean exit, got {}", describe(&other)),
        }
    }

    // ---- the environment is exactly what diffs.md §2.7 lists ----

    #[test]
    fn environment_matches_section_2_7_exactly() {
        let dir = TempDir::new("env-dump");
        let git = init_repo(dir.path());

        let alias = git.run(
            &[
                OsStr::new("config"),
                OsStr::new("alias.dumpenv"),
                OsStr::new("!env"),
            ],
            TEST_TIMESTAMP,
        );
        match alias {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("failed to set the env-dumping alias: {}", describe(&other)),
        }

        // `git dumpenv` resolves the `!`-prefixed alias by running `env` through a shell that
        // inherits the very process environment `apply_environment` built — this is the "`env`
        // under a fixture" probe diffs-plan.md's Task 2 text names as an acceptable mechanism.
        let outcome = git.run(&[OsStr::new("dumpenv")], TEST_TIMESTAMP);
        let stdout = match outcome {
            Outcome::Completed {
                code: Some(0),
                stdout,
                ..
            } => String::from_utf8(stdout).expect("env output is UTF-8 in this fixture"),
            other => panic!("git dumpenv failed: {}", describe(&other)),
        };

        let lines: Vec<&str> = stdout.lines().collect();
        let get = |key: &str| -> Option<&str> {
            let prefix = format!("{key}=");
            lines
                .iter()
                .find_map(|line| line.strip_prefix(prefix.as_str()))
        };

        assert_eq!(
            get("GIT_CONFIG_PARAMETERS"),
            Some("'core.quotepath=false' 'diff.external=' 'core.pager=cat'")
        );
        assert_eq!(get("GIT_TERMINAL_PROMPT"), Some("0"));
        assert_eq!(get("GIT_OPTIONAL_LOCKS"), Some("0"));
        assert_eq!(get("LC_ALL"), Some("C"));
        assert_eq!(get("TZ"), Some("UTC"));
        assert_eq!(get("GIT_AUTHOR_NAME"), Some(GIT_IDENTITY_NAME));
        assert_eq!(get("GIT_AUTHOR_EMAIL"), Some(GIT_IDENTITY_EMAIL));
        assert_eq!(
            get("GIT_AUTHOR_DATE"),
            Some(format!("{TEST_TIMESTAMP} +0000").as_str())
        );
        assert_eq!(get("GIT_COMMITTER_NAME"), Some(GIT_IDENTITY_NAME));
        assert_eq!(get("GIT_COMMITTER_EMAIL"), Some(GIT_IDENTITY_EMAIL));
        assert_eq!(
            get("GIT_COMMITTER_DATE"),
            Some(format!("{TEST_TIMESTAMP} +0000").as_str())
        );

        // The one deliberate absence (diffs.md §2.7): asserted, not just undocumented.
        assert!(
            get("GIT_CONFIG_NOSYSTEM").is_none(),
            "GIT_CONFIG_NOSYSTEM must never be set — see this module's doc comment"
        );
    }

    // ---- a `git config --get-regexp` shaped probe, as a second, independent check ----

    #[test]
    fn git_config_parameters_take_effect_on_git_itself() {
        let dir = TempDir::new("config-probe");
        let git = init_repo(dir.path());

        let outcome = git.run(
            &[
                OsStr::new("config"),
                OsStr::new("--get-regexp"),
                OsStr::new("^(core\\.pager|core\\.quotepath)$"),
            ],
            TEST_TIMESTAMP,
        );

        match outcome {
            Outcome::Completed {
                code: Some(0),
                stdout,
                ..
            } => {
                let text = String::from_utf8(stdout).expect("config output is UTF-8");
                assert!(text.contains("core.pager cat"), "text was: {text:?}");
                assert!(text.contains("core.quotepath false"), "text was: {text:?}");
            }
            other => panic!("git config --get-regexp failed: {}", describe(&other)),
        }
    }
}
