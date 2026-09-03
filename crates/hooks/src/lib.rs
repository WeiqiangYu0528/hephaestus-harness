#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! The hook runner — `hephaestus-hooks`, `crates/hooks`
//! ([docs/design/hooks.md](../../../docs/design/hooks.md), hooks-plan.md).
//!
//! # Where the code lives, and why a crate at all
//!
//! hooks.md §1.1's ruling: a new crate, not a module inside `server`, for the same reason
//! `crates/vcs` (drives `git`) and `crates/mcp` (drives child MCP servers) are their own
//! crates rather than modules of `server` — it keeps `std::process::Command` out of `server`'s
//! shipped code, and it makes `scripts/check_boundaries.py` police the dependency set on
//! purpose (design.md 4.2). `ALLOWED["hooks"] = {"events"}`, `EXTERNAL["hooks"] = {"serde",
//! "serde_json"}`, and nothing else, ever (hooks-plan.md Global Constraint 3) — `regex` and
//! `wait-timeout` are refused by name, not merely absent. `server` is this crate's only
//! internal consumer; `ALLOWED["server"]` gains `"hooks"` in hooks-plan.md Task 10, not here.
//!
//! # Three mechanisms copied, not imported
//!
//! `crates/mcp/src/stdio.rs` already paid for the classic `std::process::Command` lessons this
//! crate needs — and its own module doc, in turn, says it copied them from
//! `crates/vcs/src/git.rs` rather than importing them (`stdio.rs:13-29`, itself citing
//! `git.rs:13-29`). This crate is the third link in that chain, and
//! `ALLOWED["hooks"] = {"events"}` makes importing them structurally impossible, which is the
//! point (hooks.md §1.2): a hook runner cannot depend on `hephaestus-mcp`, so each mechanism
//! below is re-implemented here as a **pattern**, not shared as code — `runner.rs`,
//! hooks-plan.md Task 4:
//!
//! 1. **Reader-thread-per-pipe.** A child writing a large stdout payload while this side is
//!    still blocked reading stderr (or vice versa) deadlocks the moment the unread pipe's OS
//!    buffer fills — `git.rs`'s fix, copied by `stdio.rs`, copied again here.
//! 2. **The hand-rolled `try_wait` poll.** No `wait-timeout` crate, no async runtime
//!    (`EXTERNAL["hooks"]` forbids both) — a short `try_wait` loop at `HOOK_POLL_INTERVAL`
//!    notices a dead child before the deadline, exactly as `stdio.rs:31-38` does.
//! 3. **Kill-and-reap on expiry.** `wait()`, never merely `kill()` — a leaked zombie is a
//!    defect (hooks-plan.md Global Constraint 21), including for the detached-observer
//!    children this crate's own reaper tracks (hooks.md §6.2).
//!
//! # What this crate is not
//!
//! **Not a policy.** It produces a `HookVerdict`; it never decides whether a call runs
//! (hooks.md §1.2, hooks-plan.md Global Constraint 18 — mcp.md §6.6's one-check rule verbatim,
//! one subsystem over).
//!
//! **Not a `tools` consumer.** It cannot be: `ALLOWED["hooks"] = {"events"}`. The tool-name
//! table (hooks.md §5.4, `names.rs`, hooks-plan.md Task 3) therefore lives here as static data,
//! and the test proving it *partitions* the real catalog lives in `server`, the one crate that
//! sees both `hephaestus_hooks` and `hephaestus_tools` (hooks-plan.md Task 10).
//!
//! # This task (hooks-plan.md Task 1)
//!
//! Lands the crate scaffold and the seven fixture hook binaries under `examples/` — nothing
//! else. No `hooks.json` loader (`config.rs`, Task 2), no stdin payload builders or tool-name
//! table (`payload.rs`/`names.rs`, Task 3), no runner or verdict fold (`runner.rs`/
//! `verdict.rs`, Task 4). Those modules do not exist yet, so this crate currently has no public
//! surface of its own beyond what `hephaestus_events::hooks` already provides (re-exported at
//! that crate's root) — which is enough for the seven fixtures below, since they are
//! dependency-free binaries by design (hooks.md §11: "mocking a process would test a fiction;
//! the whole contract is what a process does").

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    // ---- the crate uses no non-deterministic map type anywhere (hooks-plan.md Global
    // Constraint 2) ----

    #[test]
    fn crate_source_contains_no_hashmap_or_hashset() {
        // A grep-shaped test, mirroring `crates/vcs/src/status.rs`'s and `crates/mcp/src/lib.rs`'s
        // `crate_source_contains_no_hashmap`: walk every `.rs` file under this crate's own
        // `src/` AND `examples/` (a fixture hook is as bound by CLAUDE.md's Determinism rule as
        // production code) and assert none of them contain either forbidden non-deterministic
        // map type. This bites in three places hooks-plan.md Global Constraint 2 names ahead of
        // time — the handler roster (`config.rs`, Task 2), the tool-name table (`names.rs`,
        // Task 3) and the fold's tie-breaking (`verdict.rs`, Task 4) — none of which exist yet,
        // so this test is written now, against zero files, so no later task can add either type
        // without already being caught.
        //
        // Built as a directory walk rather than one `include_str!` per file so a file added in
        // a later task is covered automatically, with no test edit required.
        //
        // Both needles are built by concatenation, deliberately, so this very assertion's own
        // source text is not itself a match for either substring it searches for.
        let needles = [["Hash", "Map"].concat(), ["Hash", "Set"].concat()];

        let crate_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut offenders: Vec<String> = Vec::new();
        for sub in ["src", "examples"] {
            let mut stack = vec![crate_root.join(sub)];
            while let Some(dir) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries {
                    let entry = entry.expect("directory entry must be readable");
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                        continue;
                    }
                    if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                        continue;
                    }
                    let contents =
                        std::fs::read_to_string(&path).expect("source file must be valid UTF-8");
                    if needles.iter().any(|needle| contents.contains(needle)) {
                        offenders.push(path.display().to_string());
                    }
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "found forbidden non-deterministic map type in: {offenders:?}"
        );
    }

    // ---- the seven fixture hooks (hooks.md §11; hooks-plan.md Global Constraint 23 — required
    // by the suite, must fail loudly when absent, never skipped) ----

    /// Locate one of this crate's seven fixture examples, building it if the binary is not
    /// already there — mirrors `crates/mcp/src/stdio.rs`'s own `fixture_path`/`build_example`
    /// helper (copied, not shared: no shared test-support crate exists in this workspace, and
    /// this crate cannot depend on `hephaestus-mcp` to reuse its copy either). hooks-plan.md
    /// Global Constraint 23: these fixtures are REQUIRED by the suite and must fail loudly when
    /// absent — building on demand rather than skipping is what makes that true.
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
            let status = Command::new(&cargo)
                .args(["build", "--example", name, "-p", "hephaestus-hooks"])
                .status()
                .unwrap_or_else(|e| panic!("cargo build --example {name} must run: {e}"));
            assert!(status.success(), "cargo build --example {name} failed");
        }
        assert!(path.is_file(), "fixture `{name}` must exist at {path:?}");
        path
    }

    fn run_example(name: &str) -> std::process::Output {
        Command::new(example_path(name))
            .stdin(Stdio::null())
            .output()
            .unwrap_or_else(|e| panic!("fixture `{name}` must run: {e}"))
    }

    /// The exact stderr line `examples/block.rs` writes — asserted verbatim here, so a change
    /// to either side changes both.
    const BLOCK_STDERR_LINE: &str = "blocked by the `block` fixture hook\n";

    #[test]
    fn allow_exits_zero_silent() {
        let out = run_example("allow");
        assert_eq!(out.status.code(), Some(0));
        assert!(out.stdout.is_empty(), "allow must write nothing to stdout");
        assert!(out.stderr.is_empty(), "allow must write nothing to stderr");
    }

    #[test]
    fn block_exits_two_with_a_fixed_stderr_line() {
        let out = run_example("block");
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty(), "block must write nothing to stdout");
        let stderr = String::from_utf8(out.stderr).expect("stderr must be UTF-8");
        assert_eq!(stderr, BLOCK_STDERR_LINE);
    }

    #[test]
    fn structured_deny_exits_zero_with_a_deny_decision_on_stdout() {
        let out = run_example("structured_deny");
        assert_eq!(out.status.code(), Some(0));
        assert!(
            out.stderr.is_empty(),
            "structured_deny must write nothing to stderr"
        );
        let value: serde_json::Value =
            serde_json::from_slice(&out.stdout).expect("stdout must be valid JSON");
        assert_eq!(
            value["hookSpecificOutput"]["permissionDecision"],
            serde_json::Value::String("deny".to_string())
        );
    }

    #[test]
    fn slow_is_still_running_after_a_short_wait() {
        // Never waits out the full 60s sleep: spawn it, prove it has NOT exited after a short
        // interval — the property `runner.rs`'s kill-and-reap test (hooks-plan.md Task 4)
        // needs `slow` to have — then kill and reap it here rather than leaving a child behind
        // (hooks-plan.md Global Constraint 21: every child is reaped, `kill()` without `wait()`
        // is a defect).
        let mut child = Command::new(example_path("slow"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("slow must spawn");
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            child.try_wait().expect("try_wait must not error").is_none(),
            "slow must still be running after 300ms"
        );
        child.kill().expect("kill must succeed");
        child.wait().expect("a killed child must be reap-able");
    }

    #[test]
    fn crash_exits_one() {
        let out = run_example("crash");
        assert_eq!(out.status.code(), Some(1));
    }

    #[test]
    fn garbage_exits_zero_with_invalid_json_on_stdout() {
        let out = run_example("garbage");
        assert_eq!(out.status.code(), Some(0));
        assert!(
            serde_json::from_slice::<serde_json::Value>(&out.stdout).is_err(),
            "garbage's stdout must not parse as JSON"
        );
    }

    #[test]
    fn rewrite_exits_zero_with_updated_input_on_stdout() {
        let out = run_example("rewrite");
        assert_eq!(out.status.code(), Some(0));
        let value: serde_json::Value =
            serde_json::from_slice(&out.stdout).expect("stdout must be valid JSON");
        assert!(value["hookSpecificOutput"]["updatedInput"].is_object());
    }

    // ---- a fixture must not hang forever if handed stdin it never reads (the runner will
    // write a payload and close stdin, hooks-plan.md Task 4; none of the seven read stdin
    // today, so this proves that not reading it is not itself a hazard) ----

    #[test]
    fn a_fixture_that_ignores_stdin_does_not_block_on_a_write_then_close() {
        let mut child = Command::new(example_path("allow"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("allow must spawn");
        let mut stdin = child.stdin.take().expect("stdin must be piped");
        stdin
            .write_all(b"{\"some\":\"payload\"}")
            .expect("write to stdin must succeed");
        drop(stdin);
        let status = child.wait().expect("allow must exit");
        assert_eq!(status.code(), Some(0));
    }
}
