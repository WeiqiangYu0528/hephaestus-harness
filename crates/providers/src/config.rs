//! Caller-supplied request and endpoint configuration.
//!
//! This crate has no defaults, reads no environment variable, and reads no file: everything
//! arrives here as an argument.

/// Everything about a request that is not the projected context. Supplied by `core` from the
/// merged config (design.md 4.1); this crate has no defaults for any of it.
///
/// No `thinking` / reasoning-effort field in v1: design.md 1.7, additions earn their place, and
/// nothing in the v1 cut-line requests extended thinking (spec §2.1).
#[derive(Clone, PartialEq, Debug)]
pub struct RequestParams {
    /// The model identifier to request.
    pub model: String,
    /// Anthropic requires `max_tokens`; OpenAI's equivalent is optional but we always send it,
    /// so the two dialects have identical failure modes at the limit.
    pub max_output_tokens: u32,
    /// Sampling temperature, when the caller supplies one.
    pub temperature: Option<f32>,
    /// Nucleus sampling threshold, when the caller supplies one.
    pub top_p: Option<f32>,
    /// Sequences that stop generation when produced.
    pub stop_sequences: Vec<String>,
}

/// Endpoint identity and credentials. This crate reads NO environment variable and NO file:
/// everything arrives here. (Live tests in Task 6 read the environment; they are test code.)
#[derive(Clone, PartialEq, Debug)]
pub struct ProviderConfig {
    /// Used for `ErrorSource::Provider { name }` and nothing else.
    pub name: String,
    /// Origin only, no trailing slash — e.g. `https://api.anthropic.com`.
    pub base_url: String,
    /// The credential sent to the endpoint.
    pub api_key: String,
    /// Sent verbatim after the dialect's own headers, so a caller can add a beta flag or a
    /// gateway header without this crate learning about it.
    pub extra_headers: Vec<(String, String)>,
}

/// Caller-supplied. **No `Default`**: AGENTS.md requires every timeout to cite the incident that
/// motivated it, this crate has no incidents, and so this crate has no numbers (spec §6).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TransportConfig {
    /// Time to establish the TCP/TLS connection.
    pub connect_timeout_ms: u64,
    /// Time to receive response HEADERS. Deliberately not a body or global timeout: a turn that
    /// legitimately streams for minutes is not a failure (spec §6, §9.1).
    pub response_timeout_ms: u64,
}
