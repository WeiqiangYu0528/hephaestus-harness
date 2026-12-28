//! The Anthropic Messages `Provider` (spec §5.2, Task 6 endpoint/header table).

use hephaestus_events::{BlobSource, ModelContext};

/// The `anthropic-version` header value every Anthropic request carries — streaming POSTs
/// (Task 6 endpoint/header table) and the model-listing GET (provider-wiring spec §3.9) alike.
/// `2023-06-01`: a protocol constant, not a tuned number — the only kind of literal this crate
/// is allowed (Global Constraint 5). Single source of truth; `AnthropicProvider::API_VERSION`
/// aliases it rather than repeating the literal.
pub const ANTHROPIC_API_VERSION: &str = "2023-06-01";

use crate::normalize::AnthropicNormalizer;
use crate::provider::{Provider, ProviderStream, serialize_body};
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
    /// crate is allowed (Global Constraint 5). Aliases [`ANTHROPIC_API_VERSION`] so the
    /// listing module (`catalog.rs`, provider-wiring spec §3.9) shares the same value without
    /// naming a transport type parameter.
    pub const API_VERSION: &'static str = ANTHROPIC_API_VERSION;
}

impl<T: Transport> Provider for AnthropicProvider<T> {
    fn set_interrupt(&mut self, interrupt: crate::TurnInterrupt) {
        self.transport.set_interrupt(interrupt);
    }

    fn name(&self) -> &str {
        &self.config.name
    }

    fn shape(
        &self,
        ctx: &ModelContext,
        params: &RequestParams,
        blobs: &dyn BlobSource,
    ) -> Result<ShapedRequest, ProviderError> {
        shape_anthropic(ctx, params, &self.config, blobs)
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
