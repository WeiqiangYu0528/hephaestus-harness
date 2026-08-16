//! Provider SSE → `ProviderEvent` normalizers, one module per dialect.

/// The Anthropic Messages dialect (spec §5.2).
pub mod anthropic;

pub use anthropic::AnthropicNormalizer;
