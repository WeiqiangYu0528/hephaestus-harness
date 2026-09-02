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
    /// The DEFAULT endpoint: what a session whose model string is `""`/`"none"` (or the
    /// profile's own tag) talks to. A single-`[provider]` TOML parses exactly as before —
    /// `models` below defaults to empty.
    pub provider: ProviderProfile,
    /// Named alternative profiles — `[models.<name>]` tables keyed by a short user-chosen
    /// name, selectable per session via the session's model string (provider-wiring spec §3
    /// (amended 2026-08-21), [`resolve_profile`]). `BTreeMap`, not `HashMap`: the roster is
    /// rendered to users and scanned for tag matches, so iteration order must be
    /// deterministic (workspace determinism rule, design.md).
    #[serde(default)]
    pub models: std::collections::BTreeMap<String, ProviderProfile>,
    /// Transport-level timeouts, shared by every profile.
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
    /// The model's context window, in tokens (compaction.md §2.3, Amendment 7). Optional and
    /// absent by default: a `[provider]`/`[models.<name>]` table that omits this key yields
    /// `None` — the ORDINARY case, since neither a hand-written file author nor zero-config
    /// discovery (`discovery.rs`'s own doc) reliably knows a model's real window. `cli`'s
    /// loader (`config.rs`) rejects `0` outright rather than admitting a value that could
    /// never describe a real window; any other value threads straight to
    /// [`crate::config::SessionConfig::context_window`] via [`build_agent_parts`].
    #[serde(default)]
    pub context_window: Option<u32>,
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
/// `pub(crate)` so `discovery` synthesizes profiles with the SAME default serde would apply
/// to an equivalent hand-written file (provider-wiring spec §3.9) — one source of truth.
pub(crate) fn default_max_output_tokens() -> u32 {
    4_096
}

/// Resolves a session's `model` string to the [`ProviderProfile`] that serves it
/// (provider-wiring spec §3 (amended 2026-08-21)). Rules, in order:
///
/// 1. `""`, `"none"`, or the default profile's own `model` tag → the default `[provider]`
///    profile (back-compat: every existing session created with model `"none"` under the
///    v1 advisory-label rule keeps working);
/// 2. a key in `cfg.models` → that named profile;
/// 3. some named profile's `model` tag → that profile (`cfg.models` scanned in `BTreeMap`
///    key order, first match wins — the default's tag was already claimed by rule 1);
/// 4. anything else → `Err` naming the request and listing every configured choice
///    (keys AND tags). The string travels to the client verbatim as the `-32005` error
///    detail, so it must be actionable, not just "unknown model".
pub fn resolve_profile<'a>(
    cfg: &'a AgentConfig,
    model: &str,
) -> Result<&'a ProviderProfile, String> {
    if model.is_empty() || model == "none" || model == cfg.provider.model {
        return Ok(&cfg.provider);
    }
    if let Some(profile) = cfg.models.get(model) {
        return Ok(profile);
    }
    if let Some(profile) = cfg.models.values().find(|p| p.model == model) {
        return Ok(profile);
    }
    let mut choices = format!("none (default: {})", cfg.provider.model);
    for (name, profile) in &cfg.models {
        choices.push_str(&format!(", {name} ({})", profile.model));
    }
    Err(format!("unknown model {model:?} — configured: {choices}"))
}

/// Builds the per-turn agent parts from `cfg`, for a session rooted at `cwd`. `model` is the
/// session summary's model string, resolved honestly to a profile by [`resolve_profile`]
/// (provider-wiring spec §3 (amended 2026-08-21) — supersedes v1's §3.6 advisory-label rule,
/// which sent `cfg.provider.model` on the wire no matter what the session said). The chosen
/// profile drives BOTH the `ProviderConfig` (dialect/base_url/api_key) and the
/// `RequestParams` (model tag, max_output_tokens, temperature, top_p, stop_sequences).
///
/// This is `EchoIngredients::build`'s body (`crates/server/src/dispatch.rs`) with
/// `EchoProvider` swapped for a real dialect provider and the hardcoded params read from
/// `cfg`. Construction is LAZY — no HTTP happens until `Provider::stream` is called on a real
/// turn, so this function itself never touches the network.
#[allow(clippy::type_complexity)]
pub fn build_agent_parts(
    cfg: &AgentConfig,
    cwd: &Path,
    model: &str,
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
    let profile = resolve_profile(cfg, model)?;
    let provider_cfg = ProviderConfig {
        name: match profile.dialect {
            Dialect::Openai => "openai",
            Dialect::Anthropic => "anthropic",
        }
        .to_string(),
        base_url: profile.base_url.clone(),
        api_key: profile.api_key.clone(),
        extra_headers: vec![],
    };
    let transport = UreqTransport::new(TransportConfig {
        connect_timeout_ms: cfg.timeouts.connect_ms,
        response_timeout_ms: cfg.timeouts.response_ms,
    });
    let provider: Box<dyn Provider> = match profile.dialect {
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
                model: profile.model.clone(),
                max_output_tokens: profile.max_output_tokens,
                temperature: profile.temperature,
                top_p: profile.top_p,
                stop_sequences: profile.stop_sequences.clone(),
            },
            eviction_dir: cwd.join(".hephaestus-evicted"),
            drain_mode: DrainMode::OneAtATime,
            context_window: profile.context_window,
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

    /// A config with one named alternative (`[models.gpt]`, anthropic dialect so profile
    /// selection is visible in `Provider::name()` too) alongside the openai default.
    fn json_with_models() -> &'static str {
        r#"{
            "provider":{"dialect":"openai","base_url":"http://127.0.0.1:11434","model":"test-model"},
            "models":{
                "gpt":{"dialect":"anthropic","base_url":"https://api.example.com","model":"gpt-5.2","max_output_tokens":1024}
            }
        }"#
    }

    #[test]
    fn build_agent_parts_openai_constructs_provider() {
        let cfg: AgentConfig = serde_json::from_str(&base_json("openai")).unwrap();
        let cwd = Path::new("/tmp/some-session");
        // `"none"` is what an existing session summary carries (resolution rule 1, back-compat).
        let (providers, _tools, _policy, _approver, session) =
            build_agent_parts(&cfg, cwd, "none").unwrap();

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
            build_agent_parts(&cfg, cwd, "none").unwrap();

        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].name(), "anthropic");
    }

    /// Resolution rule 1's three spellings of "the default profile" (spec §3 (amended
    /// 2026-08-21)): empty, the `"none"` back-compat label, and the default's own tag.
    #[test]
    fn resolve_profile_default_via_empty_none_and_tag() {
        let cfg: AgentConfig = serde_json::from_str(json_with_models()).unwrap();
        for model in ["", "none", "test-model"] {
            let profile = resolve_profile(&cfg, model).unwrap();
            assert_eq!(profile.model, "test-model", "for request {model:?}");
            assert_eq!(profile.dialect, Dialect::Openai, "for request {model:?}");
        }
    }

    /// Resolution rule 2: a `models` key selects that named profile.
    #[test]
    fn resolve_profile_by_named_key() {
        let cfg: AgentConfig = serde_json::from_str(json_with_models()).unwrap();
        let profile = resolve_profile(&cfg, "gpt").unwrap();
        assert_eq!(profile.model, "gpt-5.2");
        assert_eq!(profile.dialect, Dialect::Anthropic);
    }

    /// Resolution rule 3: a named profile's `model` TAG also selects it.
    #[test]
    fn resolve_profile_by_named_tag() {
        let cfg: AgentConfig = serde_json::from_str(json_with_models()).unwrap();
        let profile = resolve_profile(&cfg, "gpt-5.2").unwrap();
        assert_eq!(profile.base_url, "https://api.example.com");
    }

    /// Resolution rule 4: the error names the request and lists every choice (keys AND
    /// tags) — this string IS the client-visible `-32005` detail, so it must be actionable.
    #[test]
    fn resolve_profile_unknown_lists_choices() {
        let cfg: AgentConfig = serde_json::from_str(json_with_models()).unwrap();
        let err = resolve_profile(&cfg, "sonnet").unwrap_err();
        assert_eq!(
            err,
            "unknown model \"sonnet\" — configured: none (default: test-model), gpt (gpt-5.2)"
        );
    }

    /// `#[serde(default)]` on `models`: a single-`[provider]` TOML — the exact v1 file shape —
    /// still parses, and every rule-1 spelling still resolves to the default profile.
    #[test]
    fn toml_without_models_parses_and_resolves() {
        let cfg: AgentConfig = toml::from_str(
            "[provider]\n\
             dialect = \"openai\"\n\
             base_url = \"http://127.0.0.1:11434\"\n\
             model = \"test-model\"\n",
        )
        .unwrap();
        assert!(cfg.models.is_empty());
        assert_eq!(resolve_profile(&cfg, "none").unwrap().model, "test-model");
        // And an unknown request still fails honestly, listing only the default.
        let err = resolve_profile(&cfg, "gpt").unwrap_err();
        assert_eq!(
            err,
            "unknown model \"gpt\" — configured: none (default: test-model)"
        );
    }

    /// The whole point of the amendment: a named profile drives the wire params, not just a
    /// label — `RequestParams.model` is the NAMED profile's tag and the provider speaks the
    /// named profile's dialect (mirrors `build_agent_parts_openai_constructs_provider`).
    #[test]
    fn build_agent_parts_named_profile_drives_params() {
        let cfg: AgentConfig = serde_json::from_str(json_with_models()).unwrap();
        let cwd = Path::new("/tmp/some-session");
        let (providers, _tools, _policy, _approver, session) =
            build_agent_parts(&cfg, cwd, "gpt").unwrap();

        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].name(), "anthropic");
        assert_eq!(session.params.model, "gpt-5.2");
        assert_eq!(session.params.max_output_tokens, 1024);
    }

    /// An unknown session model surfaces `resolve_profile`'s error through
    /// `build_agent_parts` unchanged (the server maps it to `-32005` verbatim).
    #[test]
    fn build_agent_parts_unknown_model_is_err() {
        let cfg: AgentConfig = serde_json::from_str(&base_json("openai")).unwrap();
        // `match`, not `unwrap_err` — the Ok tuple holds `dyn` parts with no `Debug` impl.
        let err = match build_agent_parts(&cfg, Path::new("/tmp/x"), "nope") {
            Ok(_) => panic!("an unknown model must not build"),
            Err(err) => err,
        };
        assert!(err.contains("unknown model \"nope\""), "got: {err}");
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

    /// compaction-plan.md Task 10: a `[provider].context_window` in the TOML flows, unaltered,
    /// all the way to `SessionConfig::context_window` — the exact field `compaction.rs`'s
    /// preventive trigger reads.
    #[test]
    fn build_agent_parts_populates_context_window_when_configured() {
        let cfg: AgentConfig = toml::from_str(
            "[provider]\n\
             dialect = \"openai\"\n\
             base_url = \"http://127.0.0.1:11434\"\n\
             model = \"test-model\"\n\
             context_window = 200000\n",
        )
        .unwrap();
        let (_providers, _tools, _policy, _approver, session) =
            build_agent_parts(&cfg, Path::new("/tmp/some-session"), "none").unwrap();
        assert_eq!(session.context_window, Some(200_000));
    }

    /// The ordinary case (compaction.md §2.3): a table with no `context_window` key yields
    /// `None`, not an invented default — `#[serde(default)]` on `Option<u32>` already gives
    /// this for free, pinned here so a future change to the field can't silently regress it.
    #[test]
    fn build_agent_parts_context_window_absent_is_none() {
        let cfg: AgentConfig = toml::from_str(
            "[provider]\n\
             dialect = \"openai\"\n\
             base_url = \"http://127.0.0.1:11434\"\n\
             model = \"test-model\"\n",
        )
        .unwrap();
        assert_eq!(cfg.provider.context_window, None);
        let (_providers, _tools, _policy, _approver, session) =
            build_agent_parts(&cfg, Path::new("/tmp/some-session"), "none").unwrap();
        assert_eq!(session.context_window, None);
    }

    /// A named `[models.<name>]` profile carries its OWN `context_window`, independent of the
    /// default profile's — `resolve_profile` picks the profile, `build_agent_parts` reads
    /// straight off it.
    #[test]
    fn build_agent_parts_named_profile_context_window() {
        let cfg: AgentConfig = toml::from_str(
            "[provider]\n\
             dialect = \"openai\"\n\
             base_url = \"http://127.0.0.1:11434\"\n\
             model = \"test-model\"\n\
             \n\
             [models.gpt]\n\
             dialect = \"anthropic\"\n\
             base_url = \"https://api.example.com\"\n\
             model = \"gpt-5.2\"\n\
             context_window = 128000\n",
        )
        .unwrap();
        assert_eq!(cfg.provider.context_window, None);
        let (_providers, _tools, _policy, _approver, session) =
            build_agent_parts(&cfg, Path::new("/tmp/some-session"), "gpt").unwrap();
        assert_eq!(session.context_window, Some(128_000));
    }
}
