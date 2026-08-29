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
    ///
    /// `#[ts(type = "number | null")]` (bigint settlement, web-client-plan.md Task 10/11
    /// coordinator addendum): a provider's `retry-after` is a small bounded delay, nowhere
    /// near `Number.MAX_SAFE_INTEGER` — settled as `number | null` at the source. The full
    /// `"number | null"` string, not bare `"number"`: `#[ts(type = ...)]` replaces the WHOLE
    /// field type, `Option` wrapper included, rather than substituting only the inner `u64` —
    /// a bare `"number"` here silently drops the null arm and would have made a `None` value
    /// (de)serialize fine while lying to every TypeScript caller about the field's own
    /// optionality. Caught by `retry_after_ms_null_is_not_dropped_by_the_override` below.
    #[ts(type = "number | null")]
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression for the bigint-settlement mandate (web-client-plan.md Task 10/11
    /// coordinator addendum item 4): `#[ts(type = "number | null")]` on `retry_after_ms`
    /// replaces the WHOLE field type, `Option` wrapper included -- a bare `#[ts(type =
    /// "number")]` here would silently render as non-nullable `number`, in TypeScript's own
    /// syntax lying about a field whose Rust type is `Option<u64>` and whose wire
    /// representation is `null` on the `None` arm. Asserted directly on `TS::decl()`'s output
    /// rather than on the committed `web/src/wire/generated/HarnessError.ts` file, so this
    /// keeps proving the claim even before/without a regeneration.
    #[test]
    fn retry_after_ms_null_is_not_dropped_by_the_override() {
        let decl = HarnessError::decl(&ts_rs::Config::default());
        assert!(
            decl.contains("retry_after_ms: number | null"),
            "expected `retry_after_ms: number | null` in HarnessError::decl(), got: {decl}"
        );
    }
}
