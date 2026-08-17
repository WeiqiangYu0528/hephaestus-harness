//! Provider failure classification (spec §3.4).

use hephaestus_events::{ErrorClass, ErrorSource, HarnessError, Recovery};

/// A provider failure, classified but not acted upon (spec §3.4).
#[derive(Clone, PartialEq, Debug)]
pub struct ProviderError {
    /// How the failure is classified.
    pub class: ErrorClass,
    /// The provider's configured name. Becomes `ErrorSource::Provider { name }`.
    pub provider: String,
    /// A human-readable description of the failure.
    pub message: String,
    /// The provider's HTTP status code, when one was reported.
    pub status: Option<u16>,
    /// The provider's `retry-after` / `retry-after-ms` header in milliseconds. Verbatim data,
    /// never a tuned constant (events §4.1).
    pub retry_after_ms: Option<u64>,
}

impl ProviderError {
    /// The ONLY route from here to `events::HarnessError`.
    ///
    /// `Recovery` is "what the harness DID" (events §4.1), which this crate cannot know: it does
    /// not own the retry budget, cannot see the other configured providers, and does not know
    /// whether compaction is available. Demanding the argument makes design.md 4.3's division of
    /// labour a type error to violate rather than a convention to remember. There is
    /// deliberately no `impl From<ProviderError> for HarnessError`.
    pub fn into_harness_error(self, recovery: Recovery) -> HarnessError {
        HarnessError {
            class: self.class,
            recovery,
            message: self.message,
            retry_after_ms: self.retry_after_ms,
            source: ErrorSource::Provider {
                name: self.provider,
                status: self.status,
            },
        }
    }
}
