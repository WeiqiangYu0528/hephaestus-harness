//! The Anthropic Messages `Provider` (spec §5.2, Task 6 endpoint/header table).

use hephaestus_events::{ErrorClass, ModelContext};

use crate::normalize::AnthropicNormalizer;
use crate::provider::{Provider, ProviderStream};
use crate::shape::shape_anthropic;
use crate::transport::Transport;
use crate::{ProviderConfig, ProviderError, RequestParams, ShapedRequest};

/// `ModelContext` → Anthropic Messages, streamed through `T`.
pub struct AnthropicProvider<T: Transport> {
    config: ProviderConfig,
    transport: T,
}

impl<T: Transport> AnthropicProvider<T> {
    /// Builds a provider for `config`'s endpoint, using `transport` for IO.
    pub fn new(config: ProviderConfig, transport: T) -> Self {
        AnthropicProvider { config, transport }
    }

    /// `2023-06-01`. A protocol constant, not a tuned number — the only kind of literal this
    /// crate is allowed (Global Constraint 5).
    pub const API_VERSION: &'static str = "2023-06-01";
}

impl<T: Transport> Provider for AnthropicProvider<T> {
    fn name(&self) -> &str {
        &self.config.name
    }

    fn shape(
        &self,
        ctx: &ModelContext,
        params: &RequestParams,
    ) -> Result<ShapedRequest, ProviderError> {
        shape_anthropic(ctx, params, &self.config)
    }

    fn stream<'a>(&'a self, request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        let url = format!("{}/v1/messages", self.config.base_url);

        // Table order matters: `extra_headers` LAST, so a caller can override anything above
        // it (the beta-flag / gateway-header escape hatch this crate deliberately has none of).
        let mut headers: Vec<(&str, String)> = vec![
            ("x-api-key", self.config.api_key.clone()),
            ("anthropic-version", Self::API_VERSION.to_string()),
            ("content-type", "application/json".to_string()),
            ("accept", "text/event-stream".to_string()),
        ];
        for (name, value) in &self.config.extra_headers {
            headers.push((name.as_str(), value.clone()));
        }

        let body = serialize_body(&request.body, &self.config.name)?;
        let reader = self
            .transport
            .post_sse(&url, &headers, &body, &self.config.name)?;

        // `request.witness.model` — the cache instrument's own record of the model this
        // request shaped for — doubles as `fallback_model` here: it is the exact value
        // `shape_anthropic` put in the wire body, so it is what `message_start.model`
        // should equal on a healthy response, and the correct value to report if that field
        // is ever absent (a malformed or truncated `message_start`).
        Ok(Box::new(AnthropicNormalizer::new(
            reader,
            self.config.name.clone(),
            request.witness.model.clone(),
        )))
    }
}

/// Serializes the shaped body for the wire. `ShapedRequest::body` is built exclusively by
/// `shape_anthropic`/`shape_openai` from well-formed JSON values, so this is not expected to
/// fail in practice; it still returns a classified error rather than panicking, because a
/// serialization defect here is `Internal`, not a reason to crash `core`'s loop.
fn serialize_body(body: &serde_json::Value, provider: &str) -> Result<Vec<u8>, ProviderError> {
    serde_json::to_vec(body).map_err(|err| ProviderError {
        class: ErrorClass::Internal,
        provider: provider.to_string(),
        message: format!("failed to serialize shaped request body: {err}"),
        status: None,
        retry_after_ms: None,
    })
}
