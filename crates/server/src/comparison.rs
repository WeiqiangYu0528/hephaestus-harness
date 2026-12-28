//! A comparison is a user-initiated diagnostic against two immutable revisions.
//! It never changes the session, starts a model turn or promotes a verdict.
use hephaestus_core::ExecStatus;
use hephaestus_events::{
    CheckVerdict, Event, EventBody, JournalEvent, SessionId, StepId, TurnEndReason, TurnId,
    VcsStatus,
};
use hephaestus_protocol::Response;
use hephaestus_vcs::{self as vcs, ObjectId};
use std::path::Path;
use std::sync::Arc;

use crate::dispatch::AgentIngredients;
use crate::hooks::ServerToolHooks;

pub(crate) struct Selection {
    pub session: SessionId,
    pub turn: TurnId,
    pub command: String,
    pub path: String,
    pub test: String,
}

pub(crate) struct Job {
    selected: Selection,
    root: String,
    cwd: String,
    base: ObjectId,
    head: ObjectId,
}

fn supported(command: &str, path: &str, test: &str) -> bool {
    let filename = Path::new(path)
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or_default();
    if test.is_empty()
        || test.len() > 256
        || !test
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_:".contains(&b))
    {
        return false;
    }
    match command {
        "python3 -B -m unittest -v"
        | "python3 -m unittest -v"
        | "python -m unittest -v"
        | "python -B -m unittest -v" => {
            filename.starts_with("test")
                && filename.ends_with(".py")
                && test.starts_with("test")
                && !test.contains(':')
        }
        "cargo test" | "cargo test --locked" | "cargo test --offline" => {
            path.split('/').any(|p| p == "tests") && filename.ends_with(".rs")
        }
        _ => false,
    }
}

impl Selection {
    pub fn prepare(self, cwd: &str, events: &[Event]) -> Result<Job, &'static str> {
        if !supported(&self.command, &self.path, &self.test) {
            return Err(
                "Choose a named unittest or Cargo integration test and a supported command.",
            );
        }
        if !events.iter().rev().any(|event| {
            matches!(&event.body, EventBody::Journal(JournalEvent::TurnEnded {
                turn, reason: TurnEndReason::Completed, ..
            }) if *turn == self.turn)
        }) {
            return Err("Choose a completed turn for comparison.");
        }
        for event in events.iter().rev() {
            let EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
                turn,
                status: VcsStatus::Captured { root, base, head },
                verification: Some(verification),
                files,
                ..
            }) = &event.body
            else {
                continue;
            };
            if *turn != self.turn {
                continue;
            }
            if verification.cwd != cwd
                || !verification
                    .checks
                    .iter()
                    .any(|c| c.command == self.command && c.verdict == CheckVerdict::Passed)
            {
                return Err("The selected command did not pass on this snapshot.");
            }
            if !files.iter().any(|f| f.path == self.path)
                || !files.iter().any(|f| f.path != self.path)
            {
                return Err(
                    "Select one changed test file from a turn that also changed the implementation.",
                );
            }
            return Ok(Job {
                selected: self,
                cwd: cwd.into(),
                root: root.clone(),
                base: ObjectId::new(base.as_str()),
                head: ObjectId::new(head.as_str()),
            });
        }
        Err("No verified Git snapshots are available for this turn.")
    }
}

impl Job {
    pub fn run(
        self,
        ingredients: Arc<dyn AgentIngredients>,
        model: String,
        mut hooks: ServerToolHooks,
    ) -> Response {
        let Selection {
            session,
            turn,
            command,
            path,
            test,
        } = self.selected;
        let mut reports = [String::new(), String::new()];
        let mut compare = || -> Result<(), &'static str> {
            let pair = vcs::Comparison::prepare(
                Path::new(&self.cwd),
                &self.root,
                &self.base,
                &self.head,
                Path::new(&path),
            )?;
            let mut runs = Vec::new();
            for (side, cwd) in pair.directories().iter().enumerate() {
                hooks.cwd = cwd.to_string_lossy().into_owned();
                let policy = ingredients
                    .comparison_policy(cwd, &model)
                    .map_err(|_| "Could not prepare the tool policy.")?;
                let (status, output) = hephaestus_core::compare_check(
                    cwd,
                    &command,
                    policy.as_ref(),
                    &mut hooks,
                    session.clone(),
                    StepId {
                        turn,
                        step: side as u32,
                    },
                )?;
                let label = match status {
                    ExecStatus::Exited { code } => format!("Exit {code}"),
                    ExecStatus::Signalled { signal } => format!("Signal {signal}"),
                    ExecStatus::TimedOut => "Timed out".into(),
                };
                // Parse full output. Bound only the text delivered to the client.
                let mut report = format!(
                    "{label}\n{}",
                    output.chars().take(16_384).collect::<String>()
                );
                if output.chars().nth(16_384).is_some() {
                    report.push_str("\n[output truncated]");
                }
                reports[side] = report;
                runs.push((status, output));
            }
            validate(&command, &path, &test, &runs[0], &runs[1])
        };
        let result = compare();
        let [before, after] = reports;
        Response::TestComparison {
            session,
            turn,
            caught: result.is_ok(),
            detail: result
                .err()
                .unwrap_or(
                    "The same test failed on the original implementation and passed with the fix.",
                )
                .into(),
            before,
            after,
        }
    }
}

type Run = (ExecStatus, String);

fn validate(
    command: &str,
    path: &str,
    name: &str,
    before: &Run,
    after: &Run,
) -> Result<(), &'static str> {
    let cargo = command.starts_with("cargo ");
    let exit = |code| ExecStatus::Exited { code };
    if before.0 == exit(0) {
        return Err("The check also passed before the fix.");
    }
    if after.0 != exit(0) {
        return Err("The check did not pass in the final copy.");
    }
    if before.0 != exit(if cargo { 101 } else { 1 }) {
        return Err("The original run did not report a test failure.");
    }
    let old = before.1.as_str();
    let new = after.1.as_str();
    let matched = if cargo {
        let target = format!("test {name} ... ");
        let failure = format!("{target}FAILED");
        let success = format!("{target}ok");
        let location = format!("panicked at {path}:");
        let panic = format!("thread '{name}'");
        old.lines()
            .filter(|l| l.ends_with(" ... FAILED"))
            .eq([failure.as_str()])
            && old
                .lines()
                .any(|l| l.starts_with(&panic) && l.contains(&location))
            && old
                .lines()
                .any(|l| l.starts_with("assertion ") && l.contains("failed"))
            && old.contains("test result: FAILED.")
            && !old.contains("error[E")
            && new
                .lines()
                .filter(|l| l.starts_with(&target))
                .eq([success.as_str()])
            && new.contains("test result: ok.")
    } else {
        // Require one named assertion failure, not a discovery/import error
        // or some other test failing while the selected test was skipped.
        let prefix = format!("{name} (");
        let Some(identity) = old.lines().find_map(|line| {
            line.strip_suffix(" ... FAIL")
                .filter(|s| s.starts_with(&prefix))
        }) else {
            return Err("No matching verbose unittest failure. Check the test method name.");
        };
        let location = format!("/{path}\", line ");
        let success = format!("{identity} ... ok");
        old.lines().any(|l| l == format!("FAIL: {identity}"))
            && old.lines().any(|l| {
                l.trim_start().starts_with("File \"")
                    && l.contains(&location)
                    && l.ends_with(&format!("in {name}"))
            })
            && old
                .lines()
                .any(|l| l.starts_with("AssertionError:") || l == "AssertionError")
            && old.lines().any(|l| l == "FAILED (failures=1)")
            && old.lines().filter(|l| l.starts_with(&prefix)).count() == 1
            && new
                .lines()
                .filter(|l| l.starts_with(&prefix))
                .eq([success.as_str()])
            && new.lines().any(|l| l == "OK")
    };
    matched
        .then_some(())
        .ok_or("Could not confirm the same named assertion in both runs. Inspect the outputs.")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn success_requires_the_matching_failure_and_a_real_pass() {
        let command = "python3 -B -m unittest -v";
        let old = "test_guest (test_guests.List.test_guest) ... FAIL\nFAIL: test_guest (test_guests.List.test_guest)\n  File \"/work/test_guests.py\", line 6, in test_guest\nAssertionError: duplicate\nFAILED (failures=1)\n";
        let new = "test_guest (test_guests.List.test_guest) ... ok\nOK\n";
        let check = |code, output: &str, after: &str| {
            validate(
                command,
                "test_guests.py",
                "test_guest",
                &(ExecStatus::Exited { code }, output.into()),
                &(ExecStatus::Exited { code: 0 }, after.into()),
            )
        };
        assert!(check(1, old, new).is_ok());
        assert!(check(0, old, new).is_err());
        assert!(check(1, &old.replace("AssertionError", "ImportError"), new).is_err());
        assert!(check(1, &old.replace("test_guests.py", "other.py"), new).is_err());
        assert!(check(1, old, &new.replace("ok", "skipped")).is_err());
        assert!(check(1, old, &new.replace("List", "Other")).is_err());
        assert!(!supported(
            &format!("{command} 2>&1"),
            "test_guests.py",
            "test_guest"
        ));
    }
}
