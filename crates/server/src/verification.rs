//! Turn-scoped evidence. Only turn/submit can select checks. A model, skill, hook or
//! child cannot register one, and a selection never authorizes a process.

use std::path::Path;
use std::sync::{Arc, Mutex};

use hephaestus_core::{ExecObserver, ExecStatus};
use hephaestus_events::{
    CheckEvidence, CheckProcess, CheckUnavailable, CheckVerdict, ContentBlock, Event, EventBody,
    JournalEvent, ObjectId, StepId, Verification,
};
use hephaestus_vcs::CaptureResult;

/// Advisory only. Never turn arbitrary README text into shell arguments. Skip
/// symlinks, large files and competing instructions instead of guessing.
pub(crate) fn documented_check(cwd: &str) -> Option<String> {
    use std::io::Read;
    let path = Path::new(cwd).join("README.md");
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(65537)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > 65536 {
        return None;
    }
    let mut found = None;
    for line in text.lines() {
        for candidate in std::iter::once(line.trim()).chain(line.split('`').skip(1).step_by(2)) {
            if matches!(
                candidate,
                "python3 -B -m unittest -v"
                    | "python3 -m unittest -v"
                    | "python -m unittest -v"
                    | "python3 -m unittest"
                    | "python -m unittest"
                    | "python3 -m pytest"
                    | "python -m pytest"
                    | "pytest"
                    | "pytest -q"
                    | "npm test"
                    | "cargo test"
                    | "cargo test --locked"
                    | "cargo test --offline"
                    | "go test ./..."
                    | "pnpm test"
                    | "yarn test"
            ) {
                if found.is_some_and(|prev| prev != candidate) {
                    return None;
                }
                found = Some(candidate);
            }
        }
    }
    found.map(str::to_owned)
}

/// Bound the extra user-message and journal payload. Reject instead of silently
/// dropping or rewriting acceptance criteria.
pub(crate) fn instructions(commands: &[String]) -> Result<Option<ContentBlock>, &'static str> {
    if commands.is_empty() {
        return Ok(None);
    }
    if commands.len() > 8 {
        return Err("Select at most 8 verification checks.");
    }
    for (index, command) in commands.iter().enumerate() {
        if command.is_empty()
            || command.trim() != command
            || command.len() > 1024
            || command.contains(['\r', '\n', '\0'])
        {
            return Err(
                "Each check must be a single nonempty command of at most 1024 bytes without surrounding whitespace.",
            );
        }
        if commands[..index].contains(command) {
            return Err("Each verification check must be unique.");
        }
    }
    Ok(Some(ContentBlock::text(format!(
        "Verification checks for this turn\nAfter editing, run each command exactly as written using bash, one tool call per step. Only exit 0 passes. Report nonzero exits, signals, timeouts and any check you cannot run.\n{}",
        commands.join("\n")
    ))))
}

fn root_of(capture: &CaptureResult) -> Option<&str> {
    match capture {
        CaptureResult::Captured { root, .. } => Some(root),
        CaptureResult::NoRepository
        | CaptureResult::GitUnavailable { .. }
        | CaptureResult::Failed { .. }
        | CaptureResult::Timeout { .. } => None,
    }
}

/// The repository root, not merely the session cwd. Different subdirectories
/// can share a worktree, while linked worktrees have distinct roots.
pub(crate) fn overlaps(a: &CaptureResult, cwd_a: &str, b: &CaptureResult, cwd_b: &str) -> bool {
    let a = Path::new(root_of(a).unwrap_or(cwd_a));
    let b = Path::new(root_of(b).unwrap_or(cwd_b));
    a.starts_with(b) || b.starts_with(a)
}

pub(crate) struct Checks {
    cwd: String,
    root: Option<String>,
    commands: Vec<String>,
    // Keep the lock out of both Git and shell execution. A duplicate in a parallel
    // batch is ambiguous even if the two callbacks happen to finish in slot order.
    attempts: Mutex<Vec<Option<Attempt>>>,
}

#[derive(Clone)]
struct Attempt {
    step: StepId,
    before: Option<ObjectId>,
    after: Option<ObjectId>,
    process: CheckProcess,
}

impl Checks {
    pub(crate) fn new(
        commands: Vec<String>,
        cwd: &str,
        baseline: &CaptureResult,
    ) -> Option<Arc<Self>> {
        if commands.is_empty() {
            return None;
        }
        Some(Arc::new(Self {
            cwd: cwd.to_owned(),
            root: root_of(baseline).map(str::to_owned),
            attempts: Mutex::new(vec![None; commands.len()]),
            commands,
        }))
    }

    pub(crate) fn commands(&self) -> &[String] {
        &self.commands
    }

    // Only a process observation can supply this status. The final verdict
    // still depends on finish() matching the snapshots and session events.
    pub(crate) fn process(&self, index: usize) -> CheckProcess {
        self.attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(index)
            .and_then(Option::as_ref)
            .map(|a| a.process.clone())
            .unwrap_or(CheckProcess::NotRun)
    }

    pub(crate) fn matched_command(
        &self,
        prompt: &hephaestus_core::ApprovalPrompt,
    ) -> Option<String> {
        if prompt.call.name != "bash" {
            return None;
        }
        let args = prompt.call.args.as_object()?;
        let command = args.get("command")?.as_str()?;
        (args.len() == 1 && self.commands.iter().any(|c| c == command)).then(|| command.to_owned())
    }

    pub(crate) fn mismatch(
        &self,
        prompt: &hephaestus_core::ApprovalPrompt,
    ) -> Option<hephaestus_protocol::CheckMismatch> {
        let call = &prompt.call;
        if call.name != "bash" {
            return None;
        }
        // Bash has no per-call cwd. A cd prefix or any extra field changes
        // the invocation (and an extra field is rejected by Bash itself).
        if self.matched_command(prompt).is_some() {
            return None;
        }
        Some(hephaestus_protocol::CheckMismatch {
            cwd: self.cwd.clone(),
            commands: self.commands.clone(),
        })
    }

    fn tree(&self) -> Option<ObjectId> {
        // A turn that began outside a repository must never cause host-side Git
        // work against a repository the model created later.
        hephaestus_vcs::worktree_tree(Path::new(&self.cwd), self.root.as_deref()?)
            .map(|tree| ObjectId::new(tree.as_str()))
    }

    pub(crate) fn finish(
        &self,
        head: &CaptureResult,
        concurrent: bool,
        events: &[Event],
    ) -> Box<Verification> {
        let head_tree = match head {
            CaptureResult::Captured { root, tree, .. } if Some(root) == self.root.as_ref() => {
                Some(ObjectId::new(tree.as_str()))
            }
            CaptureResult::Captured { .. }
            | CaptureResult::NoRepository
            | CaptureResult::GitUnavailable { .. }
            | CaptureResult::Failed { .. }
            | CaptureResult::Timeout { .. } => None,
        };
        let attempts = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        let checks = self
            .commands
            .iter()
            .zip(attempts.iter())
            .map(|(command, attempt)| {
                let mut evidence = CheckEvidence {
                    command: command.clone(),
                    step: None,
                    before: None,
                    after: None,
                    process: CheckProcess::NotRun,
                    verdict: unavailable(CheckUnavailable::NotRun),
                };
                if let Some(attempt) = attempt {
                    evidence.step = Some(attempt.step);
                    evidence.before = attempt.before.clone();
                    evidence.after = attempt.after.clone();
                    evidence.process = attempt.process;
                    evidence.verdict =
                        verdict(attempt, head_tree.as_ref(), concurrent, events, command);
                }
                evidence
            })
            .collect();
        Box::new(Verification {
            cwd: self.cwd.clone(),
            head_tree,
            checks,
        })
    }
}

impl ExecObserver for Checks {
    fn start(
        &self,
        step: StepId,
        cwd: &Path,
        command: &str,
    ) -> Option<Box<dyn FnOnce(Option<ExecStatus>) + '_>> {
        if cwd != Path::new(&self.cwd) {
            return None;
        }
        let index = self.commands.iter().position(|c| c == command)?;
        let before = self.tree();
        Some(Box::new(move |status| {
            let process = status
                .map(CheckProcess::from)
                .unwrap_or(CheckProcess::ExecutionError);
            let after = self.tree();
            self.attempts.lock().unwrap_or_else(|e| e.into_inner())[index] = Some(Attempt {
                step,
                before,
                after,
                process,
            });
        }))
    }
}

fn unavailable(reason: CheckUnavailable) -> CheckVerdict {
    CheckVerdict::Unavailable { reason }
}

fn verdict(
    attempt: &Attempt,
    head: Option<&ObjectId>,
    concurrent: bool,
    events: &[Event],
    command: &str,
) -> CheckVerdict {
    // Match the real shell invocation to the journal. Dispatch alone is insufficient
    // because it includes denied calls. Never reuse a pass after a denied retry.
    let mut matched = false;
    let mut calls = 0;
    for event in events.iter().rev() {
        match &event.body {
            EventBody::Journal(JournalEvent::TurnStarted { .. }) => break,
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                step, name, args, ..
            }) => {
                let exact = name == hephaestus_core::BASH_TOOL_NAME
                    && args.get("command").and_then(|v| v.as_str()) == Some(command);
                if *step > attempt.step && exact {
                    return unavailable(CheckUnavailable::NotRun);
                }
                if *step == attempt.step {
                    calls += 1;
                    matched |= exact;
                }
            }
            _ => {}
        }
    }
    if !matched {
        return unavailable(CheckUnavailable::ExecutionError);
    }
    if concurrent || calls > 1 {
        return unavailable(CheckUnavailable::ConcurrentWork);
    }
    let (Some(before), Some(after), Some(head)) = (&attempt.before, &attempt.after, head) else {
        return unavailable(CheckUnavailable::MissingSnapshot);
    };
    if before != after {
        return unavailable(CheckUnavailable::ChangedDuringCheck);
    }
    if after != head {
        return CheckVerdict::Stale;
    }
    match attempt.process {
        CheckProcess::Exited { code: 0 } => CheckVerdict::Passed,
        CheckProcess::Exited { .. } | CheckProcess::Signalled { .. } | CheckProcess::TimedOut => {
            CheckVerdict::Failed
        }
        CheckProcess::NotRun => unavailable(CheckUnavailable::NotRun),
        CheckProcess::ExecutionError => unavailable(CheckUnavailable::ExecutionError),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{Seq, SessionId, Timestamp, ToolCallId};

    fn dispatch(step: u32, command: &str) -> Event {
        Event {
            seq: Seq(0),
            session: SessionId::new("s"),
            at: Timestamp(0),
            body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                step: StepId::new(0, step),
                slot: 0,
                call: ToolCallId::new("c"),
                name: "bash".into(),
                args: serde_json::json!({ "command": command }),
            }),
        }
    }

    #[test]
    fn only_suggest_a_single_literal_readme_check() {
        let dir = std::env::temp_dir().join(format!("heph-readme-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.to_str().unwrap();
        let path = dir.join("README.md");
        for (body, expected) in [
            (
                "Run `python3 -B -m unittest -v` here.",
                Some("python3 -B -m unittest -v"),
            ),
            ("```sh\ncargo test\n```", Some("cargo test")),
            ("Run `cargo test && echo extra`", None),
            ("`npm test` or `pnpm test`", None),
        ] {
            std::fs::write(&path, body).unwrap();
            assert_eq!(documented_check(root).as_deref(), expected);
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn mismatch_uses_the_current_sessions_exact_checks_and_directory() {
        let checks = Checks::new(
            vec!["cargo test".into()],
            "/one",
            &CaptureResult::NoRepository,
        )
        .unwrap();
        let other = Checks::new(
            vec!["cargo fmt".into()],
            "/two",
            &CaptureResult::NoRepository,
        )
        .unwrap();
        let mut prompt = hephaestus_core::ApprovalPrompt {
            call: hephaestus_events::ToolCallRef {
                id: ToolCallId::new("t"),
                slot: 0,
                name: "bash".into(),
                args: serde_json::json!({"command":"cargo test"}),
            },
            summary: String::new(),
        };
        assert_eq!(
            checks.matched_command(&prompt).as_deref(),
            Some("cargo test")
        );
        assert!(checks.mismatch(&prompt).is_none());
        let warning = other.mismatch(&prompt).unwrap();
        assert_eq!(warning.cwd, "/two");
        assert_eq!(warning.commands, ["cargo fmt"]);
        assert!(
            checks
                .start(StepId::new(0, 0), Path::new("/two"), "cargo test")
                .is_none()
        );
        for args in [
            serde_json::json!({"command":"cargo test 2>&1"}),
            serde_json::json!({"command":"cd /two && cargo test"}),
            serde_json::json!({"command":"cargo test","cwd":"/two"}),
        ] {
            prompt.call.args = args;
            assert_eq!(checks.matched_command(&prompt), None);
            assert_eq!(checks.mismatch(&prompt).unwrap().commands, ["cargo test"]);
        }
        prompt.call.name = "read".into();
        assert!(checks.mismatch(&prompt).is_none());
    }

    #[test]
    fn a_changed_tree_parallel_batch_or_unexecuted_retry_cannot_reuse_a_pass() {
        let tree = ObjectId::new("a".repeat(40));
        let mut attempt = Attempt {
            step: StepId::new(0, 0),
            before: Some(tree.clone()),
            after: Some(tree.clone()),
            process: CheckProcess::Exited { code: 0 },
        };
        let events = [dispatch(0, "test"), dispatch(0, "other")];
        assert_eq!(
            verdict(&attempt, Some(&tree), false, &events, "test"),
            unavailable(CheckUnavailable::ConcurrentWork)
        );
        let retry = [dispatch(0, "test"), dispatch(1, "test")];
        assert_eq!(
            verdict(&attempt, Some(&tree), false, &retry, "test"),
            unavailable(CheckUnavailable::NotRun)
        );
        attempt.before = Some(ObjectId::new("b".repeat(40)));
        assert_eq!(
            verdict(&attempt, Some(&tree), false, &events[..1], "test"),
            unavailable(CheckUnavailable::ChangedDuringCheck)
        );
    }

    #[test]
    fn timeout_signal_and_executor_errors_are_distinct_and_never_green() {
        let checks =
            Checks::new(vec!["test".into()], "/repo", &CaptureResult::NoRepository).unwrap();
        assert!(
            checks
                .start(StepId::new(0, 0), Path::new("/other"), "test")
                .is_none()
        );
        assert!(
            checks
                .start(StepId::new(0, 0), Path::new("/repo"), "test || true")
                .is_none()
        );
        for (status, process, expected) in [
            (
                Some(ExecStatus::TimedOut),
                CheckProcess::TimedOut,
                CheckVerdict::Failed,
            ),
            (
                Some(ExecStatus::Signalled { signal: 9 }),
                CheckProcess::Signalled { signal: 9 },
                CheckVerdict::Failed,
            ),
            (
                None,
                CheckProcess::ExecutionError,
                unavailable(CheckUnavailable::ExecutionError),
            ),
        ] {
            let finish = checks
                .start(StepId::new(0, 0), Path::new("/repo"), "test")
                .unwrap();
            finish(status);
            let mut attempt = checks.attempts.lock().unwrap()[0].clone().unwrap();
            assert_eq!(attempt.process, process);
            let tree = ObjectId::new("a".repeat(40));
            attempt.before = Some(tree.clone());
            attempt.after = Some(tree.clone());
            assert_eq!(
                verdict(&attempt, Some(&tree), false, &[dispatch(0, "test")], "test"),
                expected
            );
        }
    }

    #[test]
    fn invalid_selections_are_rejected_before_changing_the_prompt() {
        for invalid in [
            vec!["".to_string()],
            vec!["a\nb".into()],
            vec!["x".repeat(1025)],
            vec!["cargo test".into(); 2],
            (0..9).map(|i| i.to_string()).collect(),
        ] {
            assert!(instructions(&invalid).is_err());
        }
    }
}
