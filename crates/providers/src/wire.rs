//! Serde-derived decode types for provider SSE `data:` payloads.
//!
//! Private to the crate: these types are wire-format detail, not part of the public API. Only
//! `crate::normalize` reaches into them.

pub(crate) mod anthropic;
pub(crate) mod openai;
