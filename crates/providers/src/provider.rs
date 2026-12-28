//! The trait `core` holds: two pure/impure phases over a closed-surface context (design.md 1.6).

use crate::{ProviderError, ProviderEvent, RequestParams, ShapedRequest};
use hephaestus_events::{BlobSource, ErrorClass, ModelContext};

/// A normalized provider stream. Boxed so `Provider` stays object-safe: `core` holds
/// `Vec<Box<dyn Provider>>` for `Recovery::Rotate` / `FallBack` (design.md 4.3).
pub type ProviderStream<'a> = Box<dyn Iterator<Item = Result<ProviderEvent, ProviderError>> + 'a>;

/// One-way cancellation scoped to a single live turn. A clone can wake a blocking
/// provider without consuming the queued steers or approval decisions.
#[derive(Clone, Debug, Default)]
pub struct TurnInterrupt(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl TurnInterrupt {
    /// Signal a stop. Repeated requests have no additional effect.
    pub fn request(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }

    /// Whether the owner requested this turn to stop.
    pub fn requested(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// The interface designed for N (design.md 1.6).
///
/// Two phases on purpose (spec §2.3): `shape` is pure and needs no transport, `stream` is the
/// only method that touches one. That split is what lets every shaping test run without a
/// socket and every normalization test run without a dialect.
///
/// Blocking and pull-based (spec §2.2): no async runtime, no callback inversion, no channel,
/// no thread. Cancellation is `drop` — dropping the stream closes the connection.
pub trait Provider {
    /// Blocking implementations can also observe Stop between reads, including
    /// while waiting for the first token. Core checks between normalized events.
    fn set_interrupt(&mut self, _interrupt: crate::TurnInterrupt) {}

    /// The configured provider name, for `ErrorSource::Provider { name }`.
    fn name(&self) -> &str;

    /// Pure *relative to its inputs*: `&ModelContext` is the ONLY context input, which is how
    /// the closed-surface invariant crosses this crate boundary by type (events §3.2 mechanism
    /// 5), and `blobs` is an argument like `ctx`/`params`, not a hidden side channel — a
    /// `ContentBlock::Image` carries a content address, not bytes, and `providers` may not open
    /// a database to resolve one (protocol-amendments-gui.md §2.6, Ruling B6).
    fn shape(
        &self,
        ctx: &ModelContext,
        params: &RequestParams,
        blobs: &dyn BlobSource,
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

/// Serializes a shaped body for the wire. Shared by both dialects (T6.2 dedup — this was
/// identical, verbatim, in `anthropic.rs` and `openai.rs`). `ShapedRequest::body` is built
/// exclusively by `shape_anthropic`/`shape_openai` from well-formed JSON values, so this is not
/// expected to fail in practice; it still returns a classified error rather than panicking,
/// because a serialization defect here is `Internal`, not a reason to crash `core`'s loop.
pub(crate) fn serialize_body(
    body: &serde_json::Value,
    provider: &str,
) -> Result<Vec<u8>, ProviderError> {
    serde_json::to_vec(body).map_err(|err| ProviderError {
        class: ErrorClass::Internal,
        provider: provider.to_string(),
        message: format!("failed to serialize shaped request body: {err}"),
        status: None,
        retry_after_ms: None,
    })
}
