//! The `Tool` trait, `ToolContext`, `ToolFailure`, and the mapping into `events`' outcome
//! vocabulary (spec §2). This is the seam `core` dispatches through.

use std::path::Path;
use std::time::Duration;

use hephaestus_events::{ContentBlock, ErrorClass, SyntheticReason, ToolOutcome};

use crate::ops::{ExecOperations, FsOperations};
use crate::preview::{Eviction, PreviewBudget};

/// A tool the model can call. Stateless: `execute` is a function of its arguments, the
/// context, and the world (spec §1).
pub trait Tool: Send + Sync {
    /// Stable identifier advertised to the provider.
    fn name(&self) -> &'static str;
    /// The `description` field of the advertised schema.
    fn description(&self) -> &'static str;
    /// The JSON Schema for `args`, built with the crate's internal `schema` module.
    fn input_schema(&self) -> serde_json::Value;
    /// System-prompt text, included only when this tool is in the active catalog.
    fn prompt_snippet(&self) -> &'static str;

    /// Run, blocking. Returns the full model-facing body, never truncated (design.md 3.4).
    fn execute(
        &self,
        ctx: &ToolContext<'_>,
        args: serde_json::Value,
    ) -> Result<String, ToolFailure>;

    /// Model-facing replacement body when `core` evicts this result (design.md 3.4).
    fn evicted_body(
        &self,
        _args: &serde_json::Value,
        full: &str,
        evicted: &Eviction,
        budget: PreviewBudget,
    ) -> String {
        crate::preview::head_tail(full, evicted, budget)
    }

    /// One line describing the call, for a human. Pure; must not panic on malformed args.
    fn render_call(&self, args: &serde_json::Value) -> String;
    /// One to three lines describing the outcome, for a human. Same rules.
    fn render_result(&self, args: &serde_json::Value, result: ResultView<'_>) -> String;
}

/// Everything a tool may touch.
pub struct ToolContext<'a> {
    /// Absolute session working directory, supplied by `core`.
    pub cwd: &'a Path,
    /// The filesystem seam.
    pub fs: &'a dyn FsOperations,
    /// The child-process seam.
    pub exec: &'a dyn ExecOperations,
    /// Wall-clock budget for one child process, chosen by `core`. Only `bash` reads it.
    pub exec_timeout: Duration,
}

/// A tool that ran and could not do the job. Maps 1:1 onto `ToolOutcome::Failed`.
///
/// `class` is private; the three constructors below are the only way to build one.
/// `SandboxDenied`, `ApprovalDenied`, and every `Synthetic` reason describe things that
/// happen *around* a tool and belong to `core`.
#[derive(Clone, PartialEq, Debug)]
pub struct ToolFailure {
    class: ErrorClass,
    message: String,
}

impl ToolFailure {
    /// Arguments did not match the schema. -> `ErrorClass::InvalidRequest`.
    pub fn invalid_args(message: impl Into<String>) -> Self {
        ToolFailure {
            class: ErrorClass::InvalidRequest,
            message: message.into(),
        }
    }

    /// The job could not be done. -> `ErrorClass::ToolFailure`.
    pub fn failed(message: impl Into<String>) -> Self {
        ToolFailure {
            class: ErrorClass::ToolFailure,
            message: message.into(),
        }
    }

    /// A child process outlived `ToolContext::exec_timeout`. -> `ErrorClass::Timeout`.
    pub fn timed_out(message: impl Into<String>) -> Self {
        ToolFailure {
            class: ErrorClass::Timeout,
            message: message.into(),
        }
    }

    /// How this failure is classified.
    pub fn class(&self) -> ErrorClass {
        self.class
    }

    /// The human-readable failure message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// The one mapping from a tool's return value into the event vocabulary, so `core` does not
/// re-derive it. This crate still never appends anything.
pub fn outcome(result: Result<String, ToolFailure>) -> ToolOutcome {
    match result {
        Ok(body) => ToolOutcome::Ok {
            content: vec![ContentBlock::text(body)],
        },
        Err(failure) => ToolOutcome::Failed {
            class: failure.class,
            message: failure.message,
        },
    }
}

/// What `core` hands a renderer.
pub enum ResultView<'a> {
    /// The tool ran and returned this body.
    Ok {
        /// The tool's returned text.
        body: &'a str,
    },
    /// The tool ran and failed.
    Failed {
        /// How the failure is classified.
        class: ErrorClass,
        /// The failure message.
        message: &'a str,
    },
    /// The tool never ran.
    Synthetic {
        /// Why the tool never ran.
        reason: SyntheticReason,
        /// A human-readable description.
        message: &'a str,
    },
    /// Produced by the projection after a `Supersede` (events §9.4), not by a tool.
    Evicted {
        /// The preview body a tool's `evicted_body` produced.
        body: &'a str,
        /// Where the full output was written.
        path: &'a str,
        /// The full output's size in provider tokens.
        tokens: u64,
    },
}

/// For the three cases that are a plain outcome; `Evicted` is built by `core` from the shadow.
pub fn view(outcome: &ToolOutcome) -> ResultView<'_> {
    match outcome {
        ToolOutcome::Ok { content } => {
            let body = content
                .iter()
                .find_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    ContentBlock::Thinking { .. } => None,
                })
                .unwrap_or("");
            ResultView::Ok { body }
        }
        ToolOutcome::Failed { class, message } => ResultView::Failed {
            class: *class,
            message,
        },
        ToolOutcome::Synthetic { reason, message } => ResultView::Synthetic {
            reason: *reason,
            message,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_ok_wraps_one_text_block() {
        let out = outcome(Ok("x".to_string()));
        match out {
            ToolOutcome::Ok { content } => {
                assert_eq!(content, vec![ContentBlock::text("x")]);
            }
            other => panic!("expected Ok, got {other:?}"),
        }
    }

    #[test]
    fn outcome_failed_carries_class_and_message() {
        let out = outcome(Err(ToolFailure::failed("m")));
        match out {
            ToolOutcome::Failed { class, message } => {
                assert_eq!(class, ErrorClass::ToolFailure);
                assert_eq!(message, "m");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn timed_out_maps_to_timeout_class() {
        assert_eq!(ToolFailure::timed_out("t").class(), ErrorClass::Timeout);
    }

    #[test]
    fn invalid_args_maps_to_invalid_request_class() {
        assert_eq!(
            ToolFailure::invalid_args("bad").class(),
            ErrorClass::InvalidRequest
        );
    }

    #[test]
    fn view_ok_extracts_body() {
        let out = outcome(Ok("hello".to_string()));
        match view(&out) {
            ResultView::Ok { body } => assert_eq!(body, "hello"),
            _ => panic!("expected Ok view"),
        }
    }

    #[test]
    fn view_failed_extracts_class_and_message() {
        let out = outcome(Err(ToolFailure::invalid_args("nope")));
        match view(&out) {
            ResultView::Failed { class, message } => {
                assert_eq!(class, ErrorClass::InvalidRequest);
                assert_eq!(message, "nope");
            }
            _ => panic!("expected Failed view"),
        }
    }
}
