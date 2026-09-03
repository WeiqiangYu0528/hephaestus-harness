//! The process — spawn, the scrubbed environment, stdin write-then-close, one reader thread per
//! pipe joined before return, the `try_wait` poll, kill-**and**-reap on expiry, and the
//! detached-observer reaper (hooks.md §5.5, §6.1, §6.2; hooks-plan.md Task 4).
//!
//! Three mechanisms copied from `crates/mcp/src/stdio.rs`, as **patterns**, not code — `lib.rs`'s
//! own module doc names them and says so; `ALLOWED["hooks"] = {"events"}` makes importing them
//! structurally impossible:
//!
//! 1. **Reader-thread-per-pipe** (`stdio.rs:13-29`'s fix, itself copied from
//!    `crates/vcs/src/git.rs`). A child writing a large payload on one pipe while this side is
//!    still blocked on the other pipe or on `try_wait` deadlocks the moment the unread pipe's OS
//!    buffer fills — [`run`] drains stdout and stderr on two background threads that never touch
//!    each other or the poll loop below, and are joined before this function returns
//!    (hooks-plan.md Global Constraint 7: "the reader threads a hook child needs live inside
//!    `crates/hooks` and are joined before the runner returns").
//! 2. **The hand-rolled `try_wait` poll** (`stdio.rs:31-38`). No `wait-timeout` crate, no async
//!    runtime (`EXTERNAL["hooks"]` forbids both) — a short `try_wait` loop at
//!    [`crate::constants::HOOK_POLL_INTERVAL`] notices a dead child before the deadline.
//! 3. **Kill-and-reap on expiry.** `wait()`, never merely `kill()` — a leaked zombie is a defect
//!    (hooks-plan.md Global Constraint 21), including for [`DetachedReaper`]'s own children.

use std::io::{Read, Write};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use hephaestus_events::HookOutcome;

use crate::constants::{HOOK_DETACHED_DEADLINE, HOOK_POLL_INTERVAL};

/// This crate's **one and only** use of `std::process::Command`'s constructor — every caller,
/// production ([`run`], [`spawn_detached`]) and test-only alike, routes through this wrapper
/// rather than naming the constructor itself (`crates/mcp/src/stdio.rs::new_command`'s own
/// trick, hooks-plan.md Task 4's own text), which is what keeps the grep-shaped acceptance check
/// (this module's own `exactly_one_process_command_constructor_call_site` test) at exactly one.
/// `pub(crate)` rather than private: this module's own zombie-probe tests need to run
/// `kill -0 <pid>` as an external observation, and routing that through this function keeps it
/// a *caller* of the crate's one spawn site rather than a second one (`stdio.rs`'s own
/// `pool.rs`-Drop-test precedent).
pub(crate) fn new_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    std::process::Command::new(program)
}

/// Clears the child's environment, then sets exactly `PATH`, `HOME`, `LC_ALL=C`, `TZ=UTC`, and
/// `HEPH_HOOKS_DISABLED=1` (hooks.md §5.5, hooks-plan.md Global Constraint 20). No `env` table in
/// the config, no interpolation — `PATH`/`HOME` are inherited from the daemon's own actual
/// values (a hook needs to find its own interpreter and resolve a home-relative path); every
/// other name is a fixed literal, never read from this process's own environment.
fn scrub_environment(cmd: &mut std::process::Command) {
    cmd.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        cmd.env("PATH", path);
    }
    if let Some(home) = std::env::var_os("HOME") {
        cmd.env("HOME", home);
    }
    cmd.env("LC_ALL", "C");
    cmd.env("TZ", "UTC");
    cmd.env("HEPH_HOOKS_DISABLED", "1");
}

/// One handler's raw, awaited run: what the process did, and what it captured. Empty
/// `stdout`/`stderr` for the three outcomes with no completed round trip
/// ([`HookOutcome::MissingBinary`], [`HookOutcome::SpawnFailed`], [`HookOutcome::TimedOut`] —
/// [`run`] never produces [`HookOutcome::Detached`]; that is [`spawn_detached`]'s own outcome).
pub struct RunResult {
    /// What the process did (hooks.md §6.3).
    pub outcome: HookOutcome,
    /// Everything the child wrote to stdout before it exited or was killed.
    pub stdout: Vec<u8>,
    /// Everything the child wrote to stderr before it exited or was killed.
    pub stderr: Vec<u8>,
    /// Wall-clock time from the call entering [`run`] to it returning — the measurement
    /// hooks.md §13.2 Q9 asks for, threaded up rather than re-timed by every caller.
    pub duration: Duration,
    /// The OS pid, when the process actually started — diagnostic only, and the seam this
    /// module's own zombie-probe tests use to confirm a killed child is truly gone rather than
    /// merely believed gone (`crates/mcp/src/stdio.rs`'s own `assert_already_reaped` precedent,
    /// one layer further out since this function does not keep the `Child` alive across its own
    /// return).
    pub pid: Option<u32>,
}

/// Runs `argv[0]` with `argv[1..]`, `stdin_payload` written to its stdin and then closed
/// (hooks.md §5.2), the scrubbed environment, bounded by `timeout`. Blocks until the child
/// exits, times out (killed **and** reaped), or fails to spawn — this is the awaited path
/// (`PreToolUse`, `PostToolUse`, `UserPromptSubmit`, `Stop`, `PostCompact`, `SessionStart`); see
/// [`spawn_detached`] for the observer path.
#[must_use]
pub fn run(argv: &[String], stdin_payload: &serde_json::Value, timeout: Duration) -> RunResult {
    let started = Instant::now();
    let Some(program) = argv.first() else {
        return RunResult {
            outcome: HookOutcome::MissingBinary,
            stdout: Vec::new(),
            stderr: Vec::new(),
            duration: started.elapsed(),
            pid: None,
        };
    };

    let mut cmd = new_command(program);
    cmd.args(&argv[1..]);
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    scrub_environment(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            let outcome = spawn_error_outcome(&err);
            return RunResult {
                outcome,
                stdout: Vec::new(),
                stderr: Vec::new(),
                duration: started.elapsed(),
                pid: None,
            };
        }
    };
    let pid = child.id();

    write_stdin_then_close(&mut child, stdin_payload);

    let stdout_pipe = child.stdout.take().expect("stdout was piped");
    let stderr_pipe = child.stderr.take().expect("stderr was piped");
    let stdout_reader = spawn_pipe_reader(stdout_pipe);
    let stderr_reader = spawn_pipe_reader(stderr_pipe);

    let deadline = started + timeout;
    let exit_status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break None;
                }
                thread::sleep(HOOK_POLL_INTERVAL.min(remaining));
            }
            Err(_) => break None,
        }
    };

    let outcome = match exit_status {
        Some(status) => HookOutcome::Exited {
            code: status.code().unwrap_or(-1),
        },
        None => {
            // Kill AND reap -- never merely kill() (hooks-plan.md Global Constraint 21).
            let _ = child.kill();
            let _ = child.wait();
            HookOutcome::TimedOut
        }
    };

    // The reader threads are joined before this function returns (Global Constraint 7). By the
    // time control reaches here the child has already exited (naturally or via kill+wait above),
    // so both pipes have hit EOF and both threads are finishing, not blocking indefinitely.
    let stdout = stdout_reader.join();
    let stderr = stderr_reader.join();

    RunResult {
        outcome,
        stdout,
        stderr,
        duration: started.elapsed(),
        pid: Some(pid),
    }
}

/// What a detached child's spawn produced (hooks.md §3.1's observer points: `Notification`,
/// `ApprovalDecided`, `SessionEnd`, `SubagentStart`, `SubagentStop`, hooks.md §6.2). Never a
/// `Result` (hooks-plan.md Global Constraint 16) — a failed spawn is exactly as much a value as
/// a started one.
pub enum DetachedSpawn {
    /// The child started. Hand it to a [`DetachedReaper`] via [`DetachedReaper::track`] so it is
    /// still reaped even though it is never awaited (Global Constraint 21).
    Started {
        /// The live child.
        child: Child,
        /// The OS pid, for the caller's own `HookInvoked`/diagnostic use.
        pid: u32,
    },
    /// The child never started — [`HookOutcome::MissingBinary`] or [`HookOutcome::SpawnFailed`].
    Failed(HookOutcome),
}

/// Spawns `argv[0]` with `argv[1..]` and `stdin_payload` (written then closed), detached: never
/// waited on by this function. stdout/stderr are discarded (`Stdio::null()`) — an observer's own
/// output has nowhere to go, by design (hooks.md §6.2: "their success changes nothing either").
#[must_use]
pub fn spawn_detached(argv: &[String], stdin_payload: &serde_json::Value) -> DetachedSpawn {
    let Some(program) = argv.first() else {
        return DetachedSpawn::Failed(HookOutcome::MissingBinary);
    };

    let mut cmd = new_command(program);
    cmd.args(&argv[1..]);
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::null());
    scrub_environment(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => return DetachedSpawn::Failed(spawn_error_outcome(&err)),
    };
    let pid = child.id();
    write_stdin_then_close(&mut child, stdin_payload);
    DetachedSpawn::Started { child, pid }
}

fn spawn_error_outcome(err: &std::io::Error) -> HookOutcome {
    if err.kind() == std::io::ErrorKind::NotFound {
        HookOutcome::MissingBinary
    } else {
        HookOutcome::SpawnFailed
    }
}

fn write_stdin_then_close(child: &mut Child, payload: &serde_json::Value) {
    if let Some(mut stdin) = child.stdin.take() {
        let bytes = serde_json::to_vec(payload).expect("a hook payload must serialize");
        let _ = stdin.write_all(&bytes);
        // `stdin` drops here, closing the child's end -- hooks.md §5.2: "written to the child's
        // stdin, which is then closed."
    }
}

/// Spawns the reader-thread-per-pipe pattern (this module's own doc comment, point 1): drains
/// `pipe` to EOF on a background thread and hands the bytes back through the returned join
/// handle, so neither this pipe nor its sibling can ever block the other or the `try_wait` poll.
fn spawn_pipe_reader<R>(mut pipe: R) -> PipeReader
where
    R: Read + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    PipeReader { handle, rx }
}

struct PipeReader {
    handle: thread::JoinHandle<()>,
    rx: mpsc::Receiver<Vec<u8>>,
}

impl PipeReader {
    fn join(self) -> Vec<u8> {
        let _ = self.handle.join();
        self.rx.recv().unwrap_or_default()
    }
}

/// Tracks children spawned detached (hooks.md §6.2's observer points): never awaited by the
/// caller, but still reaped — "detached" describes what the caller does with the [`Child`], not
/// where it came from, and mcp.md §3.2's sentence applies unchanged: *"the child is killed
/// **and** reaped (`wait()`, not merely `kill()`) — a leaked zombie is a defect."* jcode's own
/// fire-and-forget does not reap; this is the one place this crate knowingly does more than the
/// harness it copies, because Hephaestus's daemon outlives a single CLI invocation.
#[derive(Default)]
pub struct DetachedReaper {
    children: Vec<(Child, Instant)>,
}

impl DetachedReaper {
    /// A reaper tracking nothing yet.
    #[must_use]
    pub fn new() -> Self {
        DetachedReaper::default()
    }

    /// Registers a detached child so a later [`reap`](Self::reap) call still catches it.
    /// Never blocks.
    pub fn track(&mut self, child: Child) {
        self.children.push((child, Instant::now()));
    }

    /// How many children are still tracked (not yet reaped).
    #[must_use]
    pub fn len(&self) -> usize {
        self.children.len()
    }

    /// Whether no children are tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.children.is_empty()
    }

    /// Reaps every already-finished child, and kills **and** reaps anything past
    /// [`HOOK_DETACHED_DEADLINE`]. Call at every subsequent hook dispatch and at session close
    /// (hooks.md §6.2). Never blocks past a `try_wait`/`kill`/`wait` call — no child here is
    /// ever waited on indefinitely.
    pub fn reap(&mut self) {
        self.reap_with_deadline(HOOK_DETACHED_DEADLINE);
    }

    /// [`reap`](Self::reap) with an injected deadline — this crate's own tests use a short one
    /// rather than waiting out the real five minutes.
    fn reap_with_deadline(&mut self, deadline: Duration) {
        self.children.retain_mut(|(child, started)| {
            match child.try_wait() {
                Ok(Some(_)) => false, // already exited; drop it, already reaped by try_wait.
                Ok(None) => {
                    if started.elapsed() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        false
                    } else {
                        true
                    }
                }
                Err(_) => false, // an OS-level failure to query is not this caller's to retry.
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // ---- exactly one raw std::process::Command constructor call site in this crate's src/
    // (this module's own new_command wrapper) -- the grep-shaped acceptance check hooks-plan.md
    // Task 4's own text describes ----

    #[test]
    fn exactly_one_process_command_constructor_call_site() {
        // Built by concatenation, deliberately, so this very assertion's own source text is
        // not itself a match for the substring it searches for -- the same trick `lib.rs`'s own
        // crate-source-forbidden-map-type test uses for its own two needles.
        let needle = ["Command", "::new("].concat();
        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut occurrences = 0;
        let mut stack = vec![src_dir];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("crate src/ must be readable") {
                let entry = entry.expect("directory entry must be readable");
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let contents =
                    std::fs::read_to_string(&path).expect("source file must be valid UTF-8");
                occurrences += contents.matches(&needle).count();
            }
        }
        assert_eq!(
            occurrences, 1,
            "expected exactly one raw process-constructor call site (inside new_command itself)"
        );
    }

    // ---- locate-or-build a Task 1 fixture example (mirrors lib.rs's own `example_path`,
    // copied not shared -- src/ and the crate's own #[cfg(test)] module in lib.rs are two
    // different compilation units) ----

    fn example_path(name: &str) -> PathBuf {
        let mut path = std::env::current_exe().expect("current_exe");
        path.pop();
        if path.ends_with("deps") {
            path.pop();
        }
        path.push("examples");
        path.push(name);
        if !path.is_file() {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
            let status = new_command(&cargo)
                .args(["build", "--example", name, "-p", "hephaestus-hooks"])
                .status()
                .unwrap_or_else(|e| panic!("cargo build --example {name} must run: {e}"));
            assert!(status.success(), "cargo build --example {name} failed");
        }
        assert!(path.is_file(), "fixture `{name}` must exist at {path:?}");
        path
    }

    fn argv_for(name: &str) -> Vec<String> {
        vec![
            example_path(name)
                .to_str()
                .expect("path must be UTF-8")
                .to_string(),
        ]
    }

    const GENEROUS: Duration = Duration::from_secs(10);

    // ---- every HookOutcome variant against the Task 1 fixtures ----

    #[test]
    fn allow_fixture_exits_zero() {
        let result = run(&argv_for("allow"), &serde_json::json!({}), GENEROUS);
        assert_eq!(result.outcome, HookOutcome::Exited { code: 0 });
        assert!(result.stdout.is_empty());
        assert!(result.stderr.is_empty());
    }

    // ---- hooks.md §13.2 Q9's measurement, started rather than owed: the wall-clock of one
    // `allow` fixture invocation through `run` (spawn + scrubbed env + stdin write/close +
    // reader threads + try_wait poll, end to end) ----

    #[test]
    fn measured_wall_clock_of_one_allow_fixture_invocation() {
        // Warm the binary (first invocation pays for a cold page cache) before the measured
        // one, so the number reflects steady-state cost rather than first-touch disk IO.
        let argv = argv_for("allow");
        let _ = run(&argv, &serde_json::json!({}), GENEROUS);

        let result = run(&argv, &serde_json::json!({}), GENEROUS);
        assert_eq!(result.outcome, HookOutcome::Exited { code: 0 });
        eprintln!(
            "measured wall-clock of one `allow` fixture invocation: {:?}",
            result.duration
        );
        assert!(
            result.duration < Duration::from_secs(1),
            "a silent exit-0 fixture must not take anywhere near a second: {:?}",
            result.duration
        );
    }

    #[test]
    fn block_fixture_exits_two_and_captures_stderr() {
        let result = run(&argv_for("block"), &serde_json::json!({}), GENEROUS);
        assert_eq!(result.outcome, HookOutcome::Exited { code: 2 });
        assert_eq!(
            String::from_utf8(result.stderr).unwrap(),
            "blocked by the `block` fixture hook\n"
        );
    }

    #[test]
    fn crash_fixture_exits_one() {
        let result = run(&argv_for("crash"), &serde_json::json!({}), GENEROUS);
        assert_eq!(result.outcome, HookOutcome::Exited { code: 1 });
    }

    #[test]
    fn garbage_fixture_exits_zero_with_invalid_json_captured() {
        let result = run(&argv_for("garbage"), &serde_json::json!({}), GENEROUS);
        assert_eq!(result.outcome, HookOutcome::Exited { code: 0 });
        assert!(serde_json::from_slice::<serde_json::Value>(&result.stdout).is_err());
    }

    #[test]
    fn structured_deny_fixture_exits_zero_with_deny_json_captured() {
        let result = run(
            &argv_for("structured_deny"),
            &serde_json::json!({}),
            GENEROUS,
        );
        assert_eq!(result.outcome, HookOutcome::Exited { code: 0 });
        let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(value["hookSpecificOutput"]["permissionDecision"], "deny");
    }

    #[test]
    fn rewrite_fixture_exits_zero_with_updated_input_captured() {
        let result = run(&argv_for("rewrite"), &serde_json::json!({}), GENEROUS);
        assert_eq!(result.outcome, HookOutcome::Exited { code: 0 });
        let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert!(value["hookSpecificOutput"]["updatedInput"].is_object());
    }

    // ---- a missing path proves MissingBinary ----

    #[test]
    fn a_nonexistent_binary_yields_missing_binary() {
        let argv = vec!["hephaestus-hooks-test-definitely-nonexistent-binary".to_string()];
        let result = run(&argv, &serde_json::json!({}), GENEROUS);
        assert_eq!(result.outcome, HookOutcome::MissingBinary);
        assert!(result.stdout.is_empty());
        assert!(result.stderr.is_empty());
    }

    #[test]
    fn an_empty_argv_yields_missing_binary_without_spawning() {
        let result = run(&[], &serde_json::json!({}), GENEROUS);
        assert_eq!(result.outcome, HookOutcome::MissingBinary);
    }

    // ---- slow proves kill-and-reap: the child is gone from the process table after the call
    // returns, observed rather than inferred ----

    #[test]
    fn slow_fixture_times_out_and_is_truly_gone_from_the_process_table() {
        let short_timeout = Duration::from_millis(200);
        let result = run(&argv_for("slow"), &serde_json::json!({}), short_timeout);
        assert_eq!(result.outcome, HookOutcome::TimedOut);
        let pid = result.pid.expect("slow must have started");

        // External zombie probe, via this module's own one process-constructor wrapper --
        // `kill -0 <pid>` fails once the process is truly gone (ESRCH), the same trick
        // `crates/mcp/src/pool.rs`'s own Drop test uses.
        let status = new_command("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .expect("kill -0 must run");
        assert!(
            !status.success(),
            "pid {pid} must be gone from the process table after run() returns"
        );
    }

    // ---- a hook writing more stdout than a pipe buffer holds does not deadlock ----

    #[test]
    fn a_child_writing_past_a_pipe_buffer_does_not_deadlock() {
        // `yes` writes endlessly; a short timeout forces a kill mid-stream, well past what a
        // single OS pipe buffer (tens of KB) holds, while this side never reads inline before
        // try_wait -- the property the reader-thread-per-pipe pattern exists to guarantee.
        let argv = vec!["yes".to_string()];
        let timeout = Duration::from_millis(300);
        let before = Instant::now();
        let result = run(&argv, &serde_json::json!({}), timeout);
        let elapsed = before.elapsed();

        assert_eq!(result.outcome, HookOutcome::TimedOut);
        assert!(
            elapsed < Duration::from_secs(5),
            "must return promptly, not hang: took {elapsed:?}"
        );
        assert!(
            result.stdout.len() > 65_536,
            "expected more than one OS pipe buffer's worth of captured stdout, got {} bytes",
            result.stdout.len()
        );
    }

    // ---- the scrubbed environment is asserted by spawning the system `env` binary and reading
    // its own reported environment back ----

    #[test]
    fn the_child_environment_is_scrubbed_to_exactly_five_names() {
        let result = run(&["env".to_string()], &serde_json::json!({}), GENEROUS);
        assert_eq!(result.outcome, HookOutcome::Exited { code: 0 });
        let text = String::from_utf8(result.stdout).expect("env output must be UTF-8");

        let mut keys: Vec<String> = Vec::new();
        let mut values: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        for line in text.lines() {
            if let Some((key, value)) = line.split_once('=') {
                keys.push(key.to_string());
                values.insert(key.to_string(), value.to_string());
            }
        }
        keys.sort();
        keys.dedup();
        assert_eq!(
            keys,
            vec!["HEPH_HOOKS_DISABLED", "HOME", "LC_ALL", "PATH", "TZ"],
            "the child's environment must be exactly these five names"
        );
        assert_eq!(values.get("LC_ALL"), Some(&"C".to_string()));
        assert_eq!(values.get("TZ"), Some(&"UTC".to_string()));
        assert_eq!(values.get("HEPH_HOOKS_DISABLED"), Some(&"1".to_string()));
    }

    // ---- stdin is written then closed; a fixture that ignores it does not block ----

    #[test]
    fn stdin_payload_is_written_then_closed_without_blocking() {
        let payload = serde_json::json!({"session_id": "s1", "cwd": "/repo"});
        let result = run(&argv_for("allow"), &payload, GENEROUS);
        assert_eq!(result.outcome, HookOutcome::Exited { code: 0 });
    }

    // ---- DetachedReaper: an already-exited child is reaped and dropped from tracking ----

    #[test]
    fn reaper_drops_an_already_exited_child() {
        let mut reaper = DetachedReaper::new();
        match spawn_detached(&argv_for("allow"), &serde_json::json!({})) {
            DetachedSpawn::Started { child, .. } => reaper.track(child),
            DetachedSpawn::Failed(outcome) => panic!("allow must spawn, got {outcome:?}"),
        }
        // Poll for the (near-instant) `allow` fixture to actually exit, bounded, rather than a
        // single fixed sleep -- avoids flakiness under this suite's own heavy concurrent
        // process-spawning load (the same margin `crates/mcp/src/constants.rs`'s own
        // `MCP_HANDSHAKE_TIMEOUT` comment records observing directly).
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            reaper.reap();
            if reaper.is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "allow must exit within 5s");
            thread::sleep(Duration::from_millis(20));
        }
    }

    // ---- DetachedReaper: a child past its deadline is killed and reaped, confirmed gone from
    // the process table ----

    #[test]
    fn reaper_kills_and_reaps_a_child_past_its_deadline() {
        let mut reaper = DetachedReaper::new();
        let pid = match spawn_detached(&argv_for("slow"), &serde_json::json!({})) {
            DetachedSpawn::Started { child, pid } => {
                reaper.track(child);
                pid
            }
            DetachedSpawn::Failed(outcome) => panic!("slow must spawn, got {outcome:?}"),
        };
        assert_eq!(reaper.len(), 1);

        std::thread::sleep(Duration::from_millis(50));
        reaper.reap_with_deadline(Duration::from_millis(10));
        assert!(
            reaper.is_empty(),
            "a child past its deadline must be reaped"
        );

        let status = new_command("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .expect("kill -0 must run");
        assert!(
            !status.success(),
            "pid {pid} must be gone after the reaper kills it"
        );
    }

    // ---- DetachedReaper: a child well inside its deadline is left running ----

    #[test]
    fn reaper_leaves_a_child_inside_its_deadline_running() {
        let mut reaper = DetachedReaper::new();
        match spawn_detached(&argv_for("slow"), &serde_json::json!({})) {
            DetachedSpawn::Started { child, .. } => reaper.track(child),
            DetachedSpawn::Failed(outcome) => panic!("slow must spawn, got {outcome:?}"),
        }
        reaper.reap_with_deadline(Duration::from_secs(300));
        assert_eq!(
            reaper.len(),
            1,
            "a child inside its deadline must stay tracked"
        );

        // Clean up rather than leaking a real zombie out of this test (Global Constraint 21).
        reaper.reap_with_deadline(Duration::from_millis(0));
        assert!(reaper.is_empty());
    }
}
