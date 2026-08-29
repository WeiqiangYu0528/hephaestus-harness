//! Failure vocabulary: what went wrong, and what the harness did about it.
//!
//! Mapping an `ErrorClass` to a `Recovery` is `core`'s policy (docs/design.md 4.3); this
//! crate only records the outcome that policy produced. No retry budget, backoff base, or
//! other tuned constant lives here.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::content::ErrorClass;
use crate::ids::ToolCallId;

/// The five recoveries named in docs/design.md 4.3.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Recovery {
    /// The same request was attempted again.
    Retry,
    /// A different provider or credential was substituted.
    Rotate,
    /// A lesser capability was used in place of the one that failed.
    FallBack,
    /// The context was compacted to fit within a limit.
    Compress,
    /// The operation was given up on.
    Abort,
}

/// A failure observed by the harness, and how it responded.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct HarnessError {
    /// How the failure is classified.
    pub class: ErrorClass,
    /// What the harness DID. Recorded here; chosen by `core`'s policy.
    pub recovery: Recovery,
    /// A human-readable description of the failure.
    pub message: String,
    /// Provider-supplied `retry-after`, verbatim. Data, never a tuned constant.
    pub retry_after_ms: Option<u64>,
    /// Where the failure originated.
    pub source: ErrorSource,
}

/// Where a `HarnessError` originated.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum ErrorSource {
    /// The model provider rejected or failed the request.
    Provider {
        /// The provider's name.
        name: String,
        /// The provider's HTTP status code, when one was reported.
        status: Option<u16>,
    },
    /// A tool invocation failed.
    Tool {
        /// The tool's name.
        name: String,
        /// The call that failed.
        call: ToolCallId,
    },
    /// The sandbox denied the operation a tool attempted.
    Sandbox {
        /// The sandbox honesty label (docs/design.md 2.6), e.g. "full" / "partial".
        label: String,
    },
    /// The harness itself failed, not attributable to a provider, tool, or sandbox.
    Harness,
}
