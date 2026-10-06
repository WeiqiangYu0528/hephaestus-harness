//! `bash` (spec §8.4): run a shell command in the working directory via `LocalExecOperations`
//! (or whatever `ExecOperations` `core` hands the tool through `ToolContext::exec`).
//!
//! This tool never touches `ctx.fs`, and it never inspects, parses, or classifies `command` —
//! command classification is `core`'s job, against a tree-sitter-bash parse rather than string
//! matching (design.md 3.5, spec §6). There is no allowlist, denylist, or special case for any
//! command name anywhere in this file.

use serde::Deserialize;

use crate::ops::{EnvSpec, ExecRequest, ExecStatus};
use crate::schema;
use crate::tool::{ResultView, Tool, ToolContext, ToolFailure, ToolOutput};

/// `bash` (spec §8.4).
pub struct Bash;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    command: String,
}

impl Tool for Bash {
    fn name(&self) -> &'static str {
        "bash"
    }

    fn description(&self) -> &'static str {
        "Run a shell command in the working directory. Runs to completion, or until the \
         harness's timeout fires and kills it. A non-zero exit code is not an error — the \
         output tells you what happened, and you decide what to do about it. There is no way \
         to change the working directory per call (use `cd x && y` inside the command) and no \
         background mode: one command, one call."
    }

    fn input_schema(&self) -> serde_json::Value {
        schema::object(
            &[(
                "command",
                schema::string("Shell command to run in the working directory."),
            )],
            &["command"],
        )
    }

    fn prompt_snippet(&self) -> &'static str {
        "bash: Use read, grep, and glob instead of cat, grep, and find: they are cheaper and \
         their output is structured. Reach for bash when a command has an effect — building, \
         testing, git — rather than to look at files."
    }

    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<ToolOutput, ToolFailure> {
        let args: Args = serde_json::from_value(args)
            .map_err(|e| ToolFailure::invalid_args(format!("bash: {e}")))?;

        let req = ExecRequest {
            command: &args.command,
            cwd: ctx.cwd,
            // `bash` always inherits: `ToolContext` carries no environment field for a per-call
            // override to read (spec §5's `EnvSpec::Exact` exists for tests and a future `core`
            // caller, not for this tool to reach for).
            env: EnvSpec::Inherit,
            timeout: ctx.exec_timeout,
        };

        let outcome = ctx
            .exec
            .run(req)
            .map_err(|e| ToolFailure::failed(format!("bash: {e}")))?;

        if outcome.status == ExecStatus::TimedOut {
            let limit = format_limit(ctx.exec_timeout);
            let partial = partial_output(&outcome);
            // R4: a command that times out before printing anything must not dangle a
            // "partial output follows" line with nothing after it — say plainly that there was
            // no output instead of leaving a trailing, contentless newline.
            let message = if partial.is_empty() {
                format!("command exceeded the {limit} limit; no output before the timeout")
            } else {
                format!("command exceeded the {limit} limit; partial output follows\n{partial}")
            };
            return Err(ToolFailure::timed_out(message));
        }

        Ok(ToolOutput::plain(assemble_body(&outcome)))
    }

    fn render_call(&self, args: &serde_json::Value) -> String {
        let command = args
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("<invalid args>");
        match command.split_once('\n') {
            Some((first, _)) => format!("bash $ {first}…"),
            None => format!("bash $ {command}"),
        }
    }

    fn render_result(&self, _args: &serde_json::Value, result: ResultView<'_>) -> String {
        match result {
            ResultView::Ok { body } => trailing_note(body)
                .map(str::to_string)
                .unwrap_or_else(|| format!("{} lines", body.lines().count())),
            ResultView::Failed { message, .. } => message.to_string(),
            ResultView::Synthetic { message, .. } => message.to_string(),
            ResultView::Evicted { body, .. } => trailing_note(body)
                .map(str::to_string)
                .unwrap_or_else(|| body.to_string()),
        }
    }
}

/// Body assembly (spec §8.4): stdout verbatim, then `[stderr]` + stderr when non-empty, then
/// exactly one status line — `[exit N]` on a non-zero exit, `[killed by signal N]`, or
/// `[no output; exit 0]` when a successful command printed nothing on either stream. The
/// command itself is never echoed: it is already in the tool-use block the model just emitted,
/// and `render_call` is what shows it to a human.
///
/// Byte discipline: `outcome.stdout`/`outcome.stderr` are already `String`, lossily decoded at
/// the seam (`ops::local::LocalExecOperations::run`) because `ExecOutcome`'s fields are typed
/// `String`, not `Vec<u8>` — there is no byte-true path for process output the way `read`/
/// `write`/`edit` have one for file content. This function only ever concatenates and formats
/// those strings; a command that emits invalid UTF-8 already shows replacement characters by
/// the time it gets here, which is its author's problem and not worth a mode flag (spec §8.4).
fn assemble_body(outcome: &crate::ops::ExecOutcome) -> String {
    let mut body = outcome.stdout.clone();
    if !outcome.stderr.is_empty() {
        append_section(&mut body, "[stderr]\n");
        body.push_str(&outcome.stderr);
    }
    match outcome.status {
        ExecStatus::Exited { code: 0 } => {
            if body.is_empty() {
                body.push_str("[no output; exit 0]");
            }
        }
        ExecStatus::Exited { code } => {
            append_section(&mut body, &format!("[exit {code}]"));
        }
        ExecStatus::Signalled { signal } => {
            append_section(&mut body, &format!("[killed by signal {signal}]"));
        }
        // `execute()` intercepts `ExecStatus::TimedOut` before ever calling `assemble_body`
        // (it builds the timeout error message from `partial_output` instead) — this arm is
        // unreachable in practice, but stays a plain no-op rather than `unreachable!()` (review
        // finding M2) so a future second caller of `assemble_body` gets an empty status section
        // instead of a panic if that assumption ever stops holding.
        ExecStatus::TimedOut => {}
    }
    body
}

/// stdout, then `[stderr]` + stderr when non-empty — the same shape as `assemble_body` minus
/// the status line, since a timeout's own message already says what happened.
fn partial_output(outcome: &crate::ops::ExecOutcome) -> String {
    let mut body = outcome.stdout.clone();
    if !outcome.stderr.is_empty() {
        append_section(&mut body, "[stderr]\n");
        body.push_str(&outcome.stderr);
    }
    body
}

/// Appends `section` to `body`, inserting a `\n` separator first only when `body` is non-empty
/// AND does not already end in one. Stdout and stderr both typically end in their own trailing
/// `\n` already (from the command's last printed line), so the common case adds no separator at
/// all — an unconditional `push('\n')` here (the bug review finding M1 caught) would double it,
/// producing a spurious blank line between every pair of sections. An empty `body` gets no
/// leading separator either, so a status note on a command with no prior output is not preceded
/// by a stray blank line (`[exit 3]`, not `\n[exit 3]`).
fn append_section(body: &mut String, section: &str) {
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(section);
}

/// `200ms`, `120s` — whichever reads naturally for the configured `Duration`. Whole seconds
/// render as seconds (matching spec §8.4's own worked example, "the 120s limit"); anything
/// finer renders in milliseconds, which is what a test's sub-second constant needs.
fn format_limit(d: std::time::Duration) -> String {
    if d.as_millis() > 0 && d.as_millis().is_multiple_of(1000) {
        format!("{}s", d.as_secs())
    } else {
        format!("{}ms", d.as_millis())
    }
}

/// The status note `assemble_body` always puts LAST when one is present (`[exit N]`,
/// `[killed by signal N]`, `[no output; exit 0]`) — deliberately NOT the crate's usual "first
/// bracket line" convention (spec §9.2), because bash's own body can carry an earlier
/// `[stderr]` section header, which is not a status note and would be picked up first, masking
/// the actual outcome a human wants from a one-line summary.
fn trailing_note(body: &str) -> Option<&str> {
    let last = body.lines().next_back()?;
    (last.starts_with('[') && last.ends_with(']')).then_some(last)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;
    use crate::ops::local::{LocalExecOperations, LocalFsOperations};
    use crate::testutil::TempDir;

    /// `ToolContext` over a real `LocalFsOperations` and a real `LocalExecOperations` —
    /// `testutil::ctx` cannot be used for `bash` tests because it wires up `NoExec`, which
    /// always errors (it exists so Tasks 1-4 could build a context before this task landed).
    fn bash_ctx<'a>(
        cwd: &'a std::path::Path,
        fs: &'a LocalFsOperations,
        exec: &'a LocalExecOperations,
        timeout: Duration,
    ) -> ToolContext<'a> {
        ToolContext {
            cwd,
            fs,
            exec,
            exec_timeout: timeout,
            mcp: &crate::mcp::NoMcpServers,
            web: &crate::web::NoWeb,
            user: &crate::user::NoUser,
        }
    }

    fn exec() -> LocalExecOperations {
        LocalExecOperations::new().expect("bash must exist for this test suite")
    }

    // ---- body assembly ----

    #[test]
    fn stdout_only_command_returns_stdout_verbatim() {
        let dir = TempDir::new("bash-stdout");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, Duration::from_secs(5));

        let out = Bash
            .execute(&ctx, serde_json::json!({ "command": "printf 'a\\nb\\n'" }))
            .unwrap()
            .body;

        assert_eq!(out, "a\nb\n");
    }

    #[test]
    fn stderr_is_reported_under_a_stderr_note() {
        let dir = TempDir::new("bash-stderr");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, Duration::from_secs(5));

        let out = Bash
            .execute(&ctx, serde_json::json!({ "command": "printf 'e\\n' >&2" }))
            .unwrap()
            .body;

        assert_eq!(out, "[stderr]\ne\n");
    }

    #[test]
    fn nonzero_exit_is_ok_not_failed_because_the_model_reads_output_and_decides() {
        // spec §8.4's deliberate choice: classifying a nonzero exit as `Failed` would poison
        // the error taxonomy with events that are not harness failures (4.3, 3.10) — a failing
        // test suite is normal, expected agent input.
        let dir = TempDir::new("bash-exit-code");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, Duration::from_secs(5));

        let out = Bash
            .execute(&ctx, serde_json::json!({ "command": "exit 3" }))
            .unwrap()
            .body;

        assert_eq!(out, "[exit 3]");
    }

    #[test]
    fn stdout_stderr_and_exit_code_together_have_no_blank_lines_between_sections() {
        // Review finding M1: `assemble_body` used to push a separator `\n` unconditionally
        // before `[stderr]` and before the exit/signal note, without checking whether the
        // preceding section already ended in one (stdout and stderr both typically do, from
        // their own trailing `\n`). Combined, that produced a spurious BLANK LINE between every
        // pair of sections — `"o\n\n[stderr]\ne\n\n[exit 7]"` instead of the spec §8.4 diagram's
        // exact shape. Neither of the two single-section tests above (`stderr` alone, `exit`
        // alone with no output) exercises two sections back to back, so neither caught it; this
        // one pins the exact byte layout when all three sections are present.
        let dir = TempDir::new("bash-no-blank-lines-between-sections");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, Duration::from_secs(5));

        let out = Bash
            .execute(
                &ctx,
                serde_json::json!({ "command": "printf 'o\\n'; printf 'e\\n' >&2; exit 7" }),
            )
            .unwrap()
            .body;

        assert_eq!(out, "o\n[stderr]\ne\n[exit 7]");
    }

    #[test]
    fn successful_command_with_no_output_reports_no_output_note() {
        let dir = TempDir::new("bash-no-output");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, Duration::from_secs(5));

        let out = Bash
            .execute(&ctx, serde_json::json!({ "command": "true" }))
            .unwrap()
            .body;

        assert_eq!(out, "[no output; exit 0]");
    }

    #[test]
    fn cwd_is_honoured_from_tool_context() {
        let dir = TempDir::new("bash-cwd");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, Duration::from_secs(5));

        let out = Bash
            .execute(&ctx, serde_json::json!({ "command": "pwd" }))
            .unwrap()
            .body;

        // Canonicalized, not `dir.path()` verbatim — see the matching comment on
        // `ops::local::tests::run_honors_cwd_via_current_dir_not_a_process_global` for why:
        // macOS's `/var` is a symlink to `/private/var`, and bash's `pwd` builtin reports the
        // physical (symlink-resolved) path since `Command::current_dir` sets no `$PWD` for the
        // child to trust instead.
        let expected = dir
            .path()
            .canonicalize()
            .expect("TempDir path must exist and be canonicalizable");
        assert_eq!(out.trim_end(), expected.to_str().unwrap());
    }

    #[test]
    fn killed_by_signal_is_ok_with_a_signal_note() {
        let dir = TempDir::new("bash-signal");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, Duration::from_secs(5));

        let out = Bash
            .execute(&ctx, serde_json::json!({ "command": "kill -9 $$" }))
            .unwrap()
            .body;

        assert_eq!(out, "[killed by signal 9]");
    }

    // ---- timeout (the ONE test in this crate allowed to sleep past a deadline) ----

    #[test]
    fn timeout_returns_err_with_the_configured_limit_and_partial_output() {
        // 200ms: a test-local constant, not a harness budget (Global Constraint 8) — it exists
        // only so this test finishes quickly and deterministically. `core`'s real timeout
        // constant is a separate number that will cite its own incident when it lands.
        const TEST_TIMEOUT: Duration = Duration::from_millis(200);

        let dir = TempDir::new("bash-timeout");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, TEST_TIMEOUT);

        let started = std::time::Instant::now();
        let err = Bash
            .execute(
                &ctx,
                serde_json::json!({ "command": "printf 'started\\n'; sleep 5" }),
            )
            .unwrap_err();
        let elapsed = started.elapsed();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::Timeout);
        assert!(err.message().contains("200ms"));
        assert!(err.message().contains("started"));
        // NEW (T1 review): this test's own point is `elapsed`, and the underlying operation is a
        // 200ms timeout distinguished from a 5s sleep — same headroom-vs-load rationale as the
        // `ops::local` tests above, <1s → <3s.
        assert!(
            elapsed < Duration::from_secs(3),
            "timeout should return well clear of the 5s sleep even under load, took {elapsed:?}"
        );
    }

    #[test]
    fn timeout_with_no_output_at_all_does_not_leave_a_dangling_follows_line() {
        // R4: `partial output follows\n{partial}` dangles a trailing newline with nothing after
        // it when the command produced no output at all before the deadline — a bare `sleep 5`
        // with no `printf` first.
        const TEST_TIMEOUT: Duration = Duration::from_millis(200);

        let dir = TempDir::new("bash-timeout-no-output");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, TEST_TIMEOUT);

        let err = Bash
            .execute(&ctx, serde_json::json!({ "command": "sleep 5" }))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::Timeout);
        assert!(err.message().contains("200ms"));
        assert!(
            !err.message().ends_with("follows\n"),
            "must not dangle an empty 'partial output follows' section: {:?}",
            err.message()
        );
        assert!(
            err.message().contains("no output before the timeout"),
            "must say plainly that there was no output: {:?}",
            err.message()
        );
    }

    #[test]
    fn timeout_returns_promptly_even_when_the_command_backgrounds_a_descendant() {
        // The `bash` tool's own regression test for the orphan-pipe hazard documented on
        // `LocalExecOperations::run` (`ops/local.rs`): `sleep 5 &` is unambiguously a
        // backgrounded, distinct process on any shell, still holding stdout/stderr after the
        // immediate `bash` child is killed. If the seam below this tool ever regressed to a
        // blocking `join()` after `kill()`, this test — driven through the `Tool`, not just the
        // seam directly — would time out the whole test suite rather than pass in well under a
        // second.
        const TEST_TIMEOUT: Duration = Duration::from_millis(200);

        let dir = TempDir::new("bash-timeout-background");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, TEST_TIMEOUT);

        let started = std::time::Instant::now();
        let err = Bash
            .execute(&ctx, serde_json::json!({ "command": "sleep 5 & sleep 5" }))
            .unwrap_err();
        let elapsed = started.elapsed();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::Timeout);
        // NEW (T1 review): same headroom-vs-load rationale as above, <1s → <3s.
        assert!(
            elapsed < Duration::from_secs(3),
            "timeout should return well clear of the 5s sleep even with a backgrounded \
             descendant, under load, took {elapsed:?}"
        );
    }

    // ---- pipe pressure: both streams, no cap ----

    #[test]
    fn large_output_on_both_streams_is_returned_in_full_without_deadlocking() {
        // The regression test for the single-threaded-drain deadlock: a command that writes to
        // BOTH stdout and stderr in the same iteration would hang a reader that drains one pipe
        // to EOF before touching the other, because the undrained pipe's kernel buffer fills
        // (a few tens of KB) long before either stream reaches its ~2 MB total. It also
        // demonstrates the tool caps nothing: every byte comes back.
        let dir = TempDir::new("bash-pipe-pressure");
        let fs = LocalFsOperations;
        let exec = exec();
        // A generous timeout: this test's point is throughput, not the timeout path, so it
        // must not fire even on a slow CI runner.
        let ctx = bash_ctx(dir.path(), &fs, &exec, Duration::from_secs(20));

        let line = "x".repeat(99);
        let command = format!(
            "i=0; while [ $i -lt 20000 ]; do printf '%s\\n' '{line}'; \
             printf '%s\\n' '{line}' >&2; i=$((i+1)); done"
        );

        let out = Bash
            .execute(&ctx, serde_json::json!({ "command": command }))
            .unwrap()
            .body;

        // Body = stdout + "[stderr]\n" + stderr (no status line: exit 0 with output on both
        // streams). Each stream is exactly 20000 * 100 bytes = 2,000,000 bytes (99-char line +
        // '\n'), so the whole body's size and shape pins that nothing was capped or dropped.
        //
        // R3: `stdout_part.len() + 1` is a DERIVED constant — it depends on exactly how
        // `split_once` and `append_section` divide up the separator, and that division has
        // flipped twice already. Assert the whole body's length directly first, computed from
        // first principles (2,000,000 bytes of stdout, the `[stderr]` header, 2,000,000 bytes of
        // stderr — see the paragraph below for why the header contributes exactly 9 bytes here)
        // and independent of how the split below carves it up.
        assert_eq!(
            out.len(),
            4_000_009,
            "total body length: 2_000_000 (stdout) + 9 (\"[stderr]\\n\") + 2_000_000 (stderr)"
        );

        // `append_section` (review finding M1) adds a `\n` separator only when the preceding
        // section does not already end in one — stdout already ends in its own trailing `\n`
        // here, so no second one is added, and the boundary is a SINGLE `\n` immediately
        // followed by `[stderr]\n`. `split_once("\n[stderr]\n")` therefore matches starting at
        // stdout's own last byte, consuming it as part of the delimiter — `stdout_part` comes
        // back one byte short of the raw stdout stream (its own trailing `\n` is absorbed into
        // the match), hence the `+ 1`. `rest` (stderr) is unaffected: nothing follows it to
        // absorb its own trailing newline.
        let (stdout_part, rest) = out
            .split_once("\n[stderr]\n")
            .expect("stderr section present");
        assert_eq!(stdout_part.len() + 1, 2_000_000, "stdout must be complete");
        assert_eq!(rest.len(), 2_000_000, "stderr must be complete");
        assert_eq!(stdout_part.lines().count(), 20_000);
        assert_eq!(rest.lines().count(), 20_000);
        assert_eq!(stdout_part.lines().next_back(), Some(line.as_str()));
        assert_eq!(rest.lines().next_back(), Some(line.as_str()));
    }

    // ---- spawn failure ----

    #[test]
    fn missing_cwd_is_a_tool_failure() {
        let fs = LocalFsOperations;
        let exec = exec();
        let bogus = PathBuf::from("/no/such/directory/hephaestus-tools-bash-test");
        let ctx = bash_ctx(&bogus, &fs, &exec, Duration::from_secs(5));

        let err = Bash
            .execute(&ctx, serde_json::json!({ "command": "true" }))
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::ToolFailure);
    }

    // ---- byte discipline ----

    #[test]
    fn invalid_utf8_output_is_lossily_decoded_not_panicking() {
        // \377 is not valid UTF-8 on its own; the body must show a replacement character
        // rather than panicking or erroring — see `assemble_body`'s doc comment on why this is
        // display-only, unlike `read`'s byte-true file content.
        let dir = TempDir::new("bash-invalid-utf8");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, Duration::from_secs(5));

        let out = Bash
            .execute(&ctx, serde_json::json!({ "command": "printf '\\377'" }))
            .unwrap()
            .body;

        assert!(
            out.contains('\u{FFFD}'),
            "expected a replacement character: {out:?}"
        );
    }

    // ---- seam discipline ----

    #[test]
    fn bash_never_calls_fs_operations() {
        // Review finding M4: every other tool in this crate has a `RecordingFs` test pinning
        // exactly which `FsOperations` calls it makes (spec §6's path guarantee). `bash` is the
        // one tool that should make NONE — its doc comment already says "This tool never
        // touches `ctx.fs`", but that claim had no test of its own until now.
        let dir = TempDir::new("bash-never-touches-fs");
        let recording = crate::testutil::RecordingFs::new();
        let exec = exec();
        let ctx = ToolContext {
            cwd: dir.path(),
            fs: &recording,
            exec: &exec,
            exec_timeout: Duration::from_secs(5),
            mcp: &crate::mcp::NoMcpServers,
            web: &crate::web::NoWeb,
            user: &crate::user::NoUser,
        };

        Bash.execute(&ctx, serde_json::json!({ "command": "printf 'hi\\n'" }))
            .unwrap();

        assert_eq!(recording.recorded_calls(), Vec::new());
    }

    // ---- args ----

    #[test]
    fn unknown_argument_is_invalid_args() {
        let dir = TempDir::new("bash-unknown-arg");
        let fs = LocalFsOperations;
        let exec = exec();
        let ctx = bash_ctx(dir.path(), &fs, &exec, Duration::from_secs(5));

        let err = Bash
            .execute(
                &ctx,
                serde_json::json!({ "command": "true", "background": true }),
            )
            .unwrap_err();

        assert_eq!(err.class(), hephaestus_events::ErrorClass::InvalidRequest);
        assert!(err.message().contains("background"));
    }

    #[test]
    fn input_schema_serializes_identically_across_calls() {
        let a = serde_json::to_string(&Bash.input_schema()).unwrap();
        let b = serde_json::to_string(&Bash.input_schema()).unwrap();
        assert_eq!(a, b);
    }

    // ---- renderers ----

    #[test]
    fn render_call_formats_the_command() {
        assert_eq!(
            Bash.render_call(&serde_json::json!({ "command": "cargo test -q" })),
            "bash $ cargo test -q"
        );
    }

    #[test]
    fn render_call_multiline_command_shows_first_line_and_an_ellipsis() {
        assert_eq!(
            Bash.render_call(&serde_json::json!({ "command": "echo a\necho b" })),
            "bash $ echo a…"
        );
    }

    #[test]
    fn render_call_does_not_panic_on_malformed_args() {
        assert!(!Bash.render_call(&serde_json::json!({})).is_empty());
        assert!(!Bash.render_call(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn render_result_reports_the_trailing_status_note() {
        let ok = ResultView::Ok {
            body: "stuff\n[stderr]\nmore\n[exit 101]",
        };
        assert_eq!(Bash.render_result(&serde_json::json!({}), ok), "[exit 101]");
    }

    #[test]
    fn render_result_reports_a_line_count_when_there_is_no_status_note() {
        let ok = ResultView::Ok {
            body: "line one\nline two",
        };
        assert_eq!(Bash.render_result(&serde_json::json!({}), ok), "2 lines");
    }

    #[test]
    fn render_result_does_not_panic_on_malformed_args() {
        let failed = ResultView::Failed {
            class: hephaestus_events::ErrorClass::ToolFailure,
            message: "boom",
        };
        assert_eq!(Bash.render_result(&serde_json::Value::Null, failed), "boom");
    }
}
