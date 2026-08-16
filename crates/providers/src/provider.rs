//! The trait `core` holds: two pure/impure phases over a closed-surface context (design.md 1.6).

use crate::{ProviderError, ProviderEvent, RequestParams, ShapedRequest};
use hephaestus_events::ModelContext;

/// A normalized provider stream. Boxed so `Provider` stays object-safe: `core` holds
/// `Vec<Box<dyn Provider>>` for `Recovery::Rotate` / `FallBack` (design.md 4.3).
pub type ProviderStream<'a> = Box<dyn Iterator<Item = Result<ProviderEvent, ProviderError>> + 'a>;

/// The interface designed for N (design.md 1.6).
///
/// Two phases on purpose (spec §2.3): `shape` is pure and needs no transport, `stream` is the
/// only method that touches one. That split is what lets every shaping test run without a
/// socket and every normalization test run without a dialect.
///
/// Blocking and pull-based (spec §2.2): no async runtime, no callback inversion, no channel,
/// no thread. Cancellation is `drop` — dropping the stream closes the connection.
pub trait Provider {
    /// The configured provider name, for `ErrorSource::Provider { name }`.
    fn name(&self) -> &str;

    /// Pure. `&ModelContext` is the ONLY context input, which is how the closed-surface
    /// invariant crosses this crate boundary by type (events §3.2 mechanism 5).
    fn shape(
        &self,
        ctx: &ModelContext,
        params: &RequestParams,
    ) -> Result<ShapedRequest, ProviderError>;

    /// Opens the stream. Terminality contract in spec §3.1: zero or more `Ok`, then exactly one
    /// `Ok(Finished)` or exactly one `Err`, then `None`.
    fn stream<'a>(&'a self, request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError>;
}

/// `Provider::stream` is allowed to fail before yielding anything (a connect failure, a 401).
/// Callers that want the terminality contract to cover *everything* can use this, which folds a
/// pre-stream failure into a one-item stream. `core` uses it so its loop has one shape.
pub fn into_terminal_stream<'a>(
    result: Result<ProviderStream<'a>, ProviderError>,
) -> ProviderStream<'a> {
    match result {
        Ok(stream) => stream,
        Err(err) => Box::new(std::iter::once(Err(err))),
    }
}
