//! Review is a read-only activation after the writer has relinquished its
//! assignment. Only the user's exact checks can become shell calls.
use super::workspace::Call;
use crate::verification::Checks;
use hephaestus_events::CheckProcess;
use hephaestus_protocol::TeamReview;
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Review {
    files: Vec<String>,
    edits: Vec<Value>,
    checks: Vec<Value>,
    copies: Vec<Value>,
    failed: bool,
    incomplete: bool,
    pub decision: Option<TeamReview>,
}

impl Review {
    // A default read can end before a change deep in a large file. Keep the
    // actual edit tool's line-numbered preview alongside the fresh readback.
    pub fn edited(&mut self, path: String, result: &Value) {
        self.edits
            .push(json!({"path":path,"preview":result["text"]}));
        if !self.files.contains(&path) {
            self.files.push(path);
        }
    }

    pub fn next(&self, checks: Option<&Checks>) -> Option<Call> {
        if let Some(command) = checks.and_then(|c| c.commands().get(self.checks.len())) {
            return Some(Call {
                tool: "bash".into(),
                args: json!({"command":command}),
            });
        }
        self.files.get(self.copies.len()).map(|path| Call {
            tool: "read".into(),
            args: json!({"path":path}),
        })
    }

    pub fn record(
        &mut self,
        checks: Option<&Checks>,
        tool: &str,
        subject: &str,
        result: Value,
    ) -> String {
        let error = result["error"].as_bool() != Some(false);
        self.incomplete |= error;
        if tool == "bash" {
            let process = checks
                .map(|c| c.process(self.checks.len()))
                .unwrap_or(CheckProcess::NotRun);
            let status = match process {
                CheckProcess::Exited { code } => {
                    self.failed |= code != 0;
                    format!("Exit {code}")
                }
                CheckProcess::NotRun => {
                    self.incomplete = true;
                    "Not run".into()
                }
                CheckProcess::ExecutionError => {
                    self.incomplete = true;
                    "Error".into()
                }
                CheckProcess::Signalled { signal } => {
                    self.failed = true;
                    format!("Signal {signal}")
                }
                CheckProcess::TimedOut => {
                    self.failed = true;
                    "Timed out".into()
                }
            };
            self.checks
                .push(json!({"command":subject,"process":process,"output":result}));
            status
        } else {
            self.copies.push(json!({"path":subject,"content":result}));
            if error { "Failed" } else { "Done" }.into()
        }
    }

    pub fn evidence(&self) -> Value {
        json!({"saved_edits":self.edits,"checks":self.checks,"files_after_checks":self.copies})
    }

    pub fn decide(&mut self, approved: Option<bool>) {
        self.decision = Some(if self.files.is_empty() {
            TeamReview::NoChanges
        } else if self.failed {
            TeamReview::CheckFailed
        } else if approved == Some(false) {
            TeamReview::ChangesRequested
        } else if self.incomplete || approved.is_none() || self.files.len() != self.copies.len() {
            TeamReview::Incomplete
        } else if self.checks.is_empty() {
            TeamReview::Untested
        } else {
            TeamReview::Reviewed
        });
    }

    pub fn summary(&self) -> &'static str {
        match self.decision {
            Some(TeamReview::NoChanges) => " · No edits applied",
            Some(TeamReview::ChangesRequested) => " · Reviewer requested changes",
            Some(TeamReview::CheckFailed) => " · Verification failed",
            Some(TeamReview::Incomplete) => " · Review incomplete",
            Some(TeamReview::Untested) => " · Reviewed without tests",
            Some(TeamReview::Reviewed) => " · Reviewed · See verification details",
            None => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_verdict_without_an_edit_readback_and_process_evidence() {
        let mut review = Review::default();
        review.decide(Some(true));
        assert_eq!(review.decision, Some(TeamReview::NoChanges));
        review.edited("file".into(), &json!({"text":"line 2500"}));
        assert_eq!(review.evidence()["saved_edits"][0]["preview"], "line 2500");
        review.decide(Some(true));
        assert_eq!(review.decision, Some(TeamReview::Incomplete));
        review.record(None, "read", "file", json!({"error":false,"text":"new"}));
        review.decide(Some(false));
        assert_eq!(review.decision, Some(TeamReview::ChangesRequested));
        review.decide(None);
        assert_eq!(review.decision, Some(TeamReview::Incomplete));
        review.decide(Some(true));
        assert_eq!(review.decision, Some(TeamReview::Untested));
        // A tool payload can contain arbitrary text, including a forged exit status.
        assert_eq!(
            review.record(
                None,
                "bash",
                "test",
                json!({"error":false,"text":"[exit 0]"})
            ),
            "Not run"
        );
        review.decide(Some(true));
        assert_eq!(review.decision, Some(TeamReview::Incomplete));
    }
}
