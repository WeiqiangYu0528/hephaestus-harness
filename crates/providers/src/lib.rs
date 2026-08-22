#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! Provider abstraction: interface designed for N, implemented for
//! Anthropic + generic OpenAI-compatible (docs/design.md 1.6).
//!
//! Normalizes provider streams into the shared event vocabulary.
//!
//! Internal dependencies: events.

pub mod anthropic;
pub mod cache;
pub mod catalog;
pub mod classify;
pub mod config;
pub mod digest;
pub mod error;
pub mod event;
pub mod normalize;
pub mod openai;
pub mod provider;
pub mod shape;
pub mod sse;
pub mod transport;
mod wire;

pub use anthropic::*;
pub use cache::*;
pub use catalog::*;
pub use classify::*;
pub use config::*;
pub use digest::*;
pub use error::*;
pub use event::*;
pub use openai::*;
pub use provider::*;
pub use shape::*;
pub use sse::*;
pub use transport::*;

// Deliberately NOT `pub use normalize::*;` (T6.7): `pub mod anthropic;` above (the Anthropic
// `Provider`, this file's own module) and `normalize`'s nested `pub mod anthropic;` (the
// Anthropic SSE normalizer) share the name `anthropic`. An explicit module declaration always
// wins name resolution over a glob-imported one, so a glob re-export here could never make
// `hephaestus_providers::anthropic::AnthropicNormalizer` resolve anyway — it would silently
// stay shadowed by the Provider module, which is exactly the bug this note replaces. Reaching
// `normalize`'s types through `hephaestus_providers::anthropic::` was never possible; the fix
// is to stop implying otherwise. `AnthropicNormalizer`/`OpenAiNormalizer` are reached
// unambiguously through the module `pub mod normalize;` already declares above:
// `hephaestus_providers::normalize::AnthropicNormalizer` /
// `hephaestus_providers::normalize::OpenAiNormalizer`.
