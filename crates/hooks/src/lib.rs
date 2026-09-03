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
//! # What exists today
//!
//! Task 1 landed the crate scaffold and the seven fixture hook binaries under `examples/`.
//! Task 2 added [`config`]: the `hooks.json` loader, the handler triage, and the matcher
//! grammar (hooks.md §5.1). Task 3 added [`payload`] (the eleven stdin payload builders,
//! hooks.md §5.2) and [`names`] (the tool-name table, hooks.md §5.4) — the fourth vocabulary
//! this crate translates at its own boundary, mcp.md:1123-1128's third one being MCP's.
//! Task 4 adds [`runner`] (the process, the scrubbed environment, kill-and-reap, the
//! detached-observer reaper) and [`verdict`] (exit code + stdout → `HookVerdict`, and the
//! `Deny > Ask > Allow` fold) plus [`constants`] (every timeout/bound, provenance-commented) —
//! this crate's whole public surface as this plan leaves it, with nothing yet depending on it
//! (`ALLOWED["server"]` does not gain `"hooks"` until hooks-plan.md Task 10).
//!
//! # `hook_point_wire_name`, and why it lives here rather than in `config.rs` or `payload.rs`
//!
//! `config.rs` (Task 2) needs "which `HookPoint` does the JSON key `\"PreToolUse\"` name" to
//! parse `hooks.json`; `payload.rs` (Task 3) needs the same table the other direction — "what
//! string does `HookPoint::PreToolUse` write as `hook_event_name` on a hook's stdin" — and both
//! must agree on the exact same eleven strings or a configured handler and the payload it
//! receives would disagree about which point fired. One table, read both ways, avoids two
//! copies drifting apart; it sits here because both modules' file lists name `lib.rs` for
//! "module wiring" and neither may open the other's file (hooks-plan.md Tasks 2, 3). The eleven
//! strings are claude-code's own event-name spelling (hooks.md §3.1's table; four of the eleven
//! — `PostCompact`, `ApprovalDecided`, `SubagentStart`, and `Notification`'s repurposed meaning
//! — have no claude-code counterpart and follow its PascalCase convention by analogy, §3.1's own
//! "four names of divergence" accounting).
use hephaestus_events::HookPoint;

/// The wire spelling of `point` — the JSON object key it is configured under in `hooks.json`
/// (hooks.md §5.1) and the value it writes as `hook_event_name` on a hook's stdin
/// (hooks.md §5.2). Declaration order matches `HookPoint`'s own (`HookPoint::NAMES`'s sibling
/// table, in PascalCase rather than snake_case — that table is the wire form of the *journal*
/// event; this is the wire form hook authors actually configure and read).
pub fn hook_point_wire_name(point: HookPoint) -> &'static str {
    match point {
        HookPoint::PreToolUse => "PreToolUse",
        HookPoint::PostToolUse => "PostToolUse",
        HookPoint::UserPromptSubmit => "UserPromptSubmit",
        HookPoint::SessionStart => "SessionStart",
        HookPoint::Stop => "Stop",
        HookPoint::PostCompact => "PostCompact",
        HookPoint::Notification => "Notification",
        HookPoint::ApprovalDecided => "ApprovalDecided",
        HookPoint::SessionEnd => "SessionEnd",
        HookPoint::SubagentStart => "SubagentStart",
        HookPoint::SubagentStop => "SubagentStop",
    }
}

/// Every `HookPoint`, in `HookPoint`'s own declaration order — the fixed roster `config.rs`
/// walks to build an always-eleven-entries [`config::HookConfig`], and the census
/// [`hook_point_wire_name`]'s own test proves the exhaustive match above against.
pub(crate) const ALL_POINTS: [HookPoint; HookPoint::VARIANTS] = [
    HookPoint::PreToolUse,
    HookPoint::PostToolUse,
    HookPoint::UserPromptSubmit,
    HookPoint::SessionStart,
    HookPoint::Stop,
    HookPoint::PostCompact,
    HookPoint::Notification,
    HookPoint::ApprovalDecided,
    HookPoint::SessionEnd,
    HookPoint::SubagentStart,
    HookPoint::SubagentStop,
];

pub mod config;
pub mod constants;
pub mod names;
pub mod payload;
pub mod runner;
pub mod verdict;

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::process::Stdio;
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
            let status = crate::runner::new_command(&cargo)
                .args(["build", "--example", name, "-p", "hephaestus-hooks"])
                .status()
                .unwrap_or_else(|e| panic!("cargo build --example {name} must run: {e}"));
            assert!(status.success(), "cargo build --example {name} failed");
        }
        assert!(path.is_file(), "fixture `{name}` must exist at {path:?}");
        path
    }

    fn run_example(name: &str) -> std::process::Output {
        crate::runner::new_command(example_path(name))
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
        let mut child = crate::runner::new_command(example_path("slow"))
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
        let mut child = crate::runner::new_command(example_path("allow"))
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

    // ---- hook_point_wire_name: eleven distinct strings, in HookPoint's own declaration order,
    // agreeing with ALL_POINTS (config.rs and payload.rs's shared table) ----

    #[test]
    fn hook_point_wire_name_is_distinct_for_all_eleven_points_in_declaration_order() {
        let wire_names: Vec<&str> = super::ALL_POINTS
            .iter()
            .map(|&p| super::hook_point_wire_name(p))
            .collect();
        assert_eq!(wire_names.len(), hephaestus_events::HookPoint::VARIANTS);
        let mut sorted = wire_names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            wire_names.len(),
            "hook_point_wire_name must be distinct for every point: {wire_names:?}"
        );
        assert_eq!(
            wire_names,
            vec![
                "PreToolUse",
                "PostToolUse",
                "UserPromptSubmit",
                "SessionStart",
                "Stop",
                "PostCompact",
                "Notification",
                "ApprovalDecided",
                "SessionEnd",
                "SubagentStart",
                "SubagentStop",
            ]
        );
    }
}
