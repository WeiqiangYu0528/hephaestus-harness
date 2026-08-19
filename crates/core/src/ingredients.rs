//! Provider construction: the merged config `cli` deserializes and hands to `core`, and the
//! function that turns it into the same ingredient tuple `AgentIngredients::build` returns
//! (docs/design/provider-wiring.md §3.3, provider-wiring-plan.md Task 2).
//!
//! This is the one place `core` names a concrete dialect provider (`OpenAiProvider` /
//! `AnthropicProvider`) or `UreqTransport` — everything above `core` (`server`, `cli`) stays
//! dialect-agnostic, reaching these only through [`build_agent_parts`].

use std::path::Path;

use serde::Deserialize;

use hephaestus_events::DrainMode;
use hephaestus_providers::{
    AnthropicProvider, OpenAiProvider, ProviderConfig, TransportConfig, UreqTransport,
};

use crate::approver::{Approver, DenyingApprover};
use crate::config::SessionConfig;
use crate::policy::{AllowlistPolicy, Policy};
use crate::{Provider, RequestParams, Tool, catalog};

/// The merged, effective agent configuration `core` turns into providers (design.md §4.1).
/// Field names ARE the TOML schema `cli` deserializes into directly (provider-wiring spec
/// §3.5); a future `--dump-config` can serialize this same struct back out. `core` itself
/// reads no file and no environment variable — `cli` fills this in and hands it over,
/// preserving `providers`' own "no file, no env" discipline one layer down (`config.rs`'s
/// doc in the `providers` crate).
#[derive(Clone, Debug, Deserialize)]
pub struct AgentConfig {
    /// The endpoint this session talks to.
    pub provider: ProviderProfile,
    /// Transport-level timeouts for that endpoint.
    #[serde(default)]
    pub timeouts: Timeouts,
}

/// One provider endpoint: which dialect it speaks, where it lives, and the request
/// parameters shaped onto every turn against it.
#[derive(Clone, Debug, Deserialize)]
pub struct ProviderProfile {
    /// Which wire dialect to shape requests as: `"openai"` or `"anthropic"`.
    pub dialect: Dialect,
    /// Origin only, no trailing slash — e.g. `http://127.0.0.1:11434`.
    pub base_url: String,
    /// The exact model tag the endpoint needs, e.g. `"qwen3.8:27b-mlx"`.
    pub model: String,
    /// The credential sent to the endpoint. Usually empty for a local endpoint; a hosted one
    /// supplies this via an env overlay one layer up (`cli`, provider-wiring spec §3.5).
    #[serde(default)]
    pub api_key: String,
    /// Maximum tokens requested per turn.
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u32,
    /// Sampling temperature, when supplied.
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Nucleus sampling threshold, when supplied.
    #[serde(default)]
    pub top_p: Option<f32>,
    /// Sequences that stop generation when produced.
    #[serde(default)]
    pub stop_sequences: Vec<String>,
}

/// The wire dialect a [`ProviderProfile`] speaks. A CLOSED enum — this is `core`'s own config
/// format, not a wire tolerance surface, so an unrecognized value (e.g. a typo like
/// `"gemini"`) fails deserialization loudly rather than silently falling back to a default
/// (provider-wiring-plan.md Task 2, test 4).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Dialect {
    /// Generic OpenAI-compatible chat-completions (`POST /v1/chat/completions`).
    Openai,
    /// Anthropic Messages (`POST /v1/messages`).
    Anthropic,
}

/// Transport-level timeouts, overlaid onto `providers::TransportConfig`.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Timeouts {
    /// Time to establish the TCP/TLS connection.
    #[serde(default = "default_connect_ms")]
    pub connect_ms: u64,
    /// Time to receive response HEADERS (not the whole body — see `default_response_ms`'s
    /// doc for why).
    #[serde(default = "default_response_ms")]
    pub response_ms: u64,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts {
            connect_ms: default_connect_ms(),
            response_ms: default_response_ms(),
        }
    }
}

/// PROVENANCE (`providers::TransportConfig` has NO `Default` — every timeout cites its
/// incident, AGENTS.md): localhost TCP/TLS connect is effectively instant; 5s is generous for
/// a loopback or LAN endpoint and fails a wrong port fast rather than hanging.
fn default_connect_ms() -> u64 {
    5_000
}

/// PROVENANCE: `response_ms` is TIME-TO-HEADERS, deliberately not a body or global timeout
/// (providers spec §6, §9.1) — a turn that legitimately streams for minutes is not a failure.
/// A COLD local model load dominates it: Ollama loading an ~18GB reasoning model from disk
/// takes 10-30s before the first HTTP headers. 60s gives margin for a cold load on a busy
/// machine while still catching a truly dead endpoint. Once headers arrive, a long generation
/// streams freely under this cap.
fn default_response_ms() -> u64 {
    60_000
}

/// PROVENANCE: 256 (the live test's value) truncates a reasoning model mid-thought — the probe
/// spent 27 chunks reasoning before any answer. Local generation is cheap; default high.
fn default_max_output_tokens() -> u32 {
    4_096
}

/// Builds the per-turn agent parts from `cfg`, for a session rooted at `cwd`. `_model` is the
/// session summary's model string; v1 sends `cfg.provider.model` on the wire (the endpoint's
/// real tag) and treats the session model as an advisory label (provider-wiring spec §3.6).
///
/// This is `EchoIngredients::build`'s body (`crates/server/src/dispatch.rs`) with
/// `EchoProvider` swapped for a real dialect provider and the hardcoded params read from
/// `cfg`. Construction is LAZY — no HTTP happens until `Provider::stream` is called on a real
/// turn, so this function itself never touches the network.
#[allow(clippy::type_complexity)]
pub fn build_agent_parts(
    cfg: &AgentConfig,
    cwd: &Path,
    _model: &str,
) -> Result<
    (
        Vec<Box<dyn Provider>>,
        Vec<Box<dyn Tool>>,
        Box<dyn Policy>,
        Box<dyn Approver>,
        SessionConfig,
    ),
    String,
> {
    let provider_cfg = ProviderConfig {
        name: match cfg.provider.dialect {
            Dialect::Openai => "openai",
            Dialect::Anthropic => "anthropic",
        }
        .to_string(),
        base_url: cfg.provider.base_url.clone(),
        api_key: cfg.provider.api_key.clone(),
        extra_headers: vec![],
    };
    let transport = UreqTransport::new(TransportConfig {
        connect_timeout_ms: cfg.timeouts.connect_ms,
        response_timeout_ms: cfg.timeouts.response_ms,
    });
    let provider: Box<dyn Provider> = match cfg.provider.dialect {
        Dialect::Openai => Box::new(OpenAiProvider::new(provider_cfg, transport)),
        Dialect::Anthropic => Box::new(AnthropicProvider::new(provider_cfg, transport)),
    };
    Ok((
        vec![provider],
        catalog(),
        Box::new(AllowlistPolicy::v1()),
        Box::new(DenyingApprover),
        SessionConfig {
            cwd: cwd.to_path_buf(),
            params: RequestParams {
                model: cfg.provider.model.clone(),
                max_output_tokens: cfg.provider.max_output_tokens,
                temperature: cfg.provider.temperature,
                top_p: cfg.provider.top_p,
                stop_sequences: cfg.provider.stop_sequences.clone(),
            },
            eviction_dir: cwd.join(".hephaestus-evicted"),
            drain_mode: DrainMode::OneAtATime,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_json(dialect: &str) -> String {
        format!(
            r#"{{"provider":{{"dialect":"{dialect}","base_url":"http://127.0.0.1:11434","model":"test-model"}}}}"#
        )
    }

    #[test]
    fn build_agent_parts_openai_constructs_provider() {
        let cfg: AgentConfig = serde_json::from_str(&base_json("openai")).unwrap();
        let cwd = Path::new("/tmp/some-session");
        let (providers, _tools, _policy, _approver, session) =
            build_agent_parts(&cfg, cwd, "ignored-summary-label").unwrap();

        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].name(), "openai");
        assert_eq!(session.params.model, cfg.provider.model);
        assert_eq!(session.cwd, cwd);
        assert_eq!(session.eviction_dir, cwd.join(".hephaestus-evicted"));
    }

    #[test]
    fn build_agent_parts_anthropic_constructs_provider() {
        let cfg: AgentConfig = serde_json::from_str(&base_json("anthropic")).unwrap();
        let cwd = Path::new("/tmp/some-session");
        let (providers, _tools, _policy, _approver, _session) =
            build_agent_parts(&cfg, cwd, "ignored-summary-label").unwrap();

        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].name(), "anthropic");
    }

    #[test]
    fn agent_config_defaults() {
        let cfg: AgentConfig = serde_json::from_str(&base_json("openai")).unwrap();
        assert_eq!(cfg.provider.max_output_tokens, 4_096);
        assert_eq!(cfg.timeouts.connect_ms, 5_000);
        assert_eq!(cfg.timeouts.response_ms, 60_000);
    }

    #[test]
    fn agent_config_rejects_unknown_dialect() {
        let json =
            r#"{"provider":{"dialect":"gemini","base_url":"http://127.0.0.1:11434","model":"m"}}"#;
        let result: Result<AgentConfig, _> = serde_json::from_str(json);
        assert!(result.is_err());
    }
}
