//! The `Tool` trait, `ToolContext`, `ToolFailure`, and the mapping into `events`' outcome
//! vocabulary (spec §2). This is the seam `core` dispatches through.

use std::path::Path;
use std::time::Duration;

use hephaestus_events::{
    ContentBlock, ErrorClass, JournalEvent, SyntheticReason, ToolCallId, ToolOutcome,
};

use crate::mcp::McpOperations;
use crate::ops::{ExecOperations, FsOperations};
use crate::preview::{Eviction, PreviewBudget};
use crate::user::UserOperations;
use crate::web::WebOperations;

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
    ) -> Result<ToolOutput, ToolFailure>;

    /// Model-facing replacement body when `core` evicts this result (design.md 3.4).
    ///
    /// `hint` is whatever `execute` recorded in `ToolOutput::eviction_hint` for this call —
    /// `None` when the tool never writes one (most tools), when a tool that does had a bug on
    /// this particular call, or as a defensive fallback if some other bug ever corrupts the
    /// hint beyond this tool's own encoding (hints never reach the log directly — `outcome()`
    /// discards them before the model ever sees a result — so `None` cannot mean "logged before
    /// this field existed"). An override must degrade to a reasonable preview when `hint` is
    /// `None`, never panic (tools spec §7).
    fn evicted_body(
        &self,
        _args: &serde_json::Value,
        full: &str,
        _hint: Option<&serde_json::Value>,
        evicted: &Eviction,
        budget: PreviewBudget,
    ) -> String {
        crate::preview::head_tail(full, evicted, budget)
    }

    /// One line describing the call, for a human. Pure; must not panic on malformed args.
    fn render_call(&self, args: &serde_json::Value) -> String;
    /// One to three lines describing the outcome, for a human. Same rules.
    fn render_result(&self, args: &serde_json::Value, result: ResultView<'_>) -> String;

    /// A log-only mirror of this call's accepted result, for clients that need a typed,
    /// canonical read of tool state the transcript only carries as text (docs/design/todo.md
    /// §4.4). `None` for every tool but `todo`; `core` appends whatever this returns in the
    /// SAME `append_batch` as the `ToolResult`, so a call can never be logged with one and not
    /// the other.
    ///
    /// `call` is not in todo.md §4.4's quoted signature. That ruling was written before this
    /// task (todo-plan.md Task 3) confirmed `ToolContext` carries no `ToolCallId` and stays
    /// that way for the rest of the plan (Task 11's own closing measurement pins
    /// `crates/tools/src/tool.rs`'s diff to exactly this method and `ToolContext` to zero
    /// lines) — so `JournalEvent::TodoUpdated { call, todos }` cannot get the id it needs from
    /// `args`, `output`, or `&self`, and it arrives here as its own parameter instead. Flagged
    /// for todo-plan.md Task 11's amendment pass rather than silently reconciled with the spec
    /// text.
    fn journal_mirror(
        &self,
        _args: &serde_json::Value,
        _output: &ToolOutput,
        _call: &ToolCallId,
    ) -> Option<JournalEvent> {
        None
    }
}

/// What a tool produces. `body` is the full model-facing text, never truncated (design.md 3.4).
///
/// `eviction_hint` is whatever the tool needs to build a good preview WITHOUT re-deriving it
/// from `body`. Its schema is PRIVATE to the tool that writes it: the same tool is the only
/// reader, so there is no shared grammar to become ambiguous, and `serde_json::Value` encodes
/// any path byte-exactly. `None` for tools whose preview is head/tail (tools spec §7, core
/// spec §7's ruling on tools §12 Q5).
#[derive(Clone, PartialEq, Debug)]
pub struct ToolOutput {
    /// The full model-facing text.
    pub body: String,
    /// The writing tool's own private structure for building an eviction preview, if any.
    pub eviction_hint: Option<serde_json::Value>,
}

impl ToolOutput {
    /// The common case: a body with no hint.
    pub fn plain(body: impl Into<String>) -> Self {
        ToolOutput {
            body: body.into(),
            eviction_hint: None,
        }
    }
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
    /// The MCP seam (docs/design/mcp.md §2.5). `&NoMcpServers` for every session that has not
    /// wired a live pool via `Agent::set_mcp` (mcp-plan.md Task 10) — the same
    /// shipped-default-until-wired shape `set_controls` already established for
    /// `TurnControls`.
    pub mcp: &'a dyn McpOperations,
    /// The web seam (docs/design/webfetch.md §7.5). `&NoWeb` for every session that has not
    /// wired a live fetcher via `Agent::set_web` (webfetch-plan.md Task 8) — the same
    /// shipped-default-until-wired shape as `mcp` above it. Only `webfetch` reads it.
    pub web: &'a dyn WebOperations,
    /// The user seam: how a tool puts a question to the human. `&NoUser` for every session that
    /// has not wired a live one via `Agent::set_user` — the same shipped-default-until-wired shape
    /// as `web` above it, and a child session never does. Only `ask_user` reads it.
    pub user: &'a dyn UserOperations,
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
/// re-derive it. `Ok(output)` keeps only `output.body`; the hint is `core`'s, not the model's,
/// and never reaches the model or the log through this function — `core` must read
/// `eviction_hint` off the `Result` itself, before calling this, if it wants it for the
/// eviction sequence (tools spec §7 step 1). This crate still never appends anything.
pub fn outcome(result: Result<ToolOutput, ToolFailure>) -> ToolOutcome {
    match result {
        Ok(output) => ToolOutcome::Ok {
            content: vec![ContentBlock::text(output.body)],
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
                    // Contributes no body text — same treatment as `Thinking`; an image is
                    // not something `render_result` renders inline (spec §2.7 row 3).
                    ContentBlock::Thinking { .. } | ContentBlock::Image { .. } => None,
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
    use hephaestus_events::BlobHash;

    #[test]
    fn outcome_ok_wraps_one_text_block() {
        let out = outcome(Ok(ToolOutput::plain("x")));
        match out {
            ToolOutcome::Ok { content } => {
                assert_eq!(content, vec![ContentBlock::text("x")]);
            }
            other => panic!("expected Ok, got {other:?}"),
        }
    }

    #[test]
    fn tool_output_plain_has_no_hint() {
        assert!(ToolOutput::plain("x").eviction_hint.is_none());
    }

    #[test]
    fn outcome_discards_the_hint() {
        let output = ToolOutput {
            body: "x".to_string(),
            eviction_hint: Some(serde_json::json!({"anything": "at all"})),
        };
        let out = outcome(Ok(output));
        match out {
            ToolOutcome::Ok { content } => {
                assert_eq!(
                    content,
                    vec![ContentBlock::text("x")],
                    "the hint must never reach the model"
                );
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
        let out = outcome(Ok(ToolOutput::plain("hello")));
        match view(&out) {
            ResultView::Ok { body } => assert_eq!(body, "hello"),
            _ => panic!("expected Ok view"),
        }
    }

    /// Spec §2.7 row 3: an image contributes no body text — same treatment as `Thinking`.
    /// `tools::outcome()` never itself produces one (`ToolOutput::body` is a plain `String`),
    /// so this constructs the `ToolOutcome` directly to exercise `view`'s own match.
    #[test]
    fn an_image_block_contributes_no_text() {
        let out = ToolOutcome::Ok {
            content: vec![
                ContentBlock::Image {
                    hash: BlobHash::new("deadbeef"),
                    mime: "image/png".to_string(),
                    width: 10,
                    height: 10,
                },
                ContentBlock::Text {
                    text: "after the image".to_string(),
                },
            ],
        };
        match view(&out) {
            ResultView::Ok { body } => assert_eq!(body, "after the image"),
            _ => panic!("expected Ok view"),
        }

        let image_only = ToolOutcome::Ok {
            content: vec![ContentBlock::Image {
                hash: BlobHash::new("deadbeef"),
                mime: "image/png".to_string(),
                width: 10,
                height: 10,
            }],
        };
        match view(&image_only) {
            ResultView::Ok { body } => assert_eq!(body, ""),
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
