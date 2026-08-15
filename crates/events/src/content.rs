//! Provider-neutral content shared by the closed-surface events.
//!
//! `providers` translates these into wire format; `events` never knows about Anthropic
//! or OpenAI block shapes.

use serde::{Deserialize, Serialize};

/// A block of content within a message: rendered text, or the model's private reasoning.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// Plain text, shown to or produced by the model.
    Text {
        /// The text itself.
        text: String,
    },
    /// The model's private reasoning.
    Thinking {
        /// The reasoning text.
        text: String,
        /// Provider-supplied signature authenticating the reasoning, when the provider
        /// issues one.
        signature: Option<String>,
    },
}

impl ContentBlock {
    /// Builds a `Text` block from any string-like value.
    pub fn text(s: impl Into<String>) -> Self {
        ContentBlock::Text { text: s.into() }
    }
}

/// The frozen system prompt (docs/design.md 2.7). Opaque string; assembly lives in `core`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SystemPrompt(pub String);

/// One tool exactly as advertised to the provider. `input_schema` is opaque JSON: `events`
/// must not interpret it, and must not depend on `hephaestus-tools`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ToolSchemaSnapshot {
    /// The tool's name, as advertised to the provider.
    pub name: String,
    /// The tool's description, as advertised to the provider.
    pub description: String,
    /// The tool's JSON input schema, opaque to `events`.
    pub input_schema: serde_json::Value,
}

/// Central error classification (docs/design.md 4.3). Budgets and backoff live in `core`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    /// The provider rejected the request for exceeding a rate limit.
    RateLimit,
    /// The provider reported it was overloaded.
    Overloaded,
    /// The request timed out.
    Timeout,
    /// A transport-level failure: connection reset, DNS, TLS, and the like.
    Transport,
    /// Authentication or authorization with the provider failed.
    Auth,
    /// The request would have exceeded the model's context window.
    ContextOverflow,
    /// The provider declined to answer for policy reasons.
    ProviderRefusal,
    /// The request was malformed.
    InvalidRequest,
    /// A tool invocation failed.
    ToolFailure,
    /// The sandbox denied the operation a tool attempted.
    SandboxDenied,
    /// A human declined to approve the action.
    ApprovalDenied,
    /// An internal error not attributable to the provider, tool, or sandbox.
    Internal,
}
