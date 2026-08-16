//! Provider SSE → `ProviderEvent` normalizers, one module per dialect.

/// The Anthropic Messages dialect (spec §5.2).
pub mod anthropic;
/// The generic OpenAI-compatible chat-completions dialect (spec §5.3).
pub mod openai;

pub use anthropic::AnthropicNormalizer;
pub use openai::OpenAiNormalizer;
