//! Zero-config provider discovery (provider-wiring spec §3.9): when nothing explicit
//! configures a provider (no file, no `HEPH_OPENAI_*` overlay — `cli`'s ladder, spec §3.5),
//! synthesize the [`AgentConfig`] the user WOULD have written from what is reachable, so
//! everything downstream — `resolve_profile`, the `/model` roster, `build_agent_parts` —
//! works unchanged on the synthesized config. Discovery is a fallback, never an override:
//! explicit configuration beats it, and `cli` only calls this after the explicit ladder
//! came up empty.
//!
//! The ladder, in order (all found sources MERGED into one config):
//! 1. a running Ollama at its documented default port — probed with a plain unauthenticated
//!    listing; a connect failure just means "not running" and is skipped silently;
//! 2. `ANTHROPIC_API_KEY` — a set key whose listing FAILS is a warning, not silence: the
//!    user expressed intent by exporting the key, so a dead listing is worth a line;
//! 3. `OPENAI_API_KEY` — same warning rule, with the listing curated down to chat models
//!    (the raw `/v1/models` includes embeddings/audio/image models).
//!
//! Like the rest of `core`, this module reads no file and no environment variable itself
//! (`ingredients.rs`'s discipline): the environment arrives as an injected lookup function
//! and the network as the [`Transport`] seam, so every test here is a pure fixture test.
//!
//! **This ladder now also runs post-startup, 2026-08-30 (provider-wiring.md §3.9's own
//! amendment).** Originally `cli` ran [`discover`]/[`discover_config`] exactly once, at process
//! startup (`load_config`): a daemon that started before `ollama serve`, or before a key was
//! exported into ITS environment, stayed provider-less for its entire life, so the startup
//! hint's "run Ollama locally" was a lie of omission once the process was already up, and every
//! later `turn/submit` (or `models/list`) just stacked another identical error. The fix does
//! not touch this module at all — `discover`/`discover_config` are unchanged, still pure
//! fixture-tested functions of an injected env/transport — it lives entirely on the calling
//! side, in `hephaestus_server::dispatch`: `RediscoveringNoProviders` (`cli`'s production
//! no-config `AgentIngredients`) calls `discover_config` again from
//! `AgentIngredients::rediscover`, which dispatch's `models/list` handler runs immediately
//! before answering whenever the current roster is empty. Explicit configuration is untouched
//! by this: `LiveIngredients`'s roster is never empty, so a configured daemon never re-probes
//! — explicit still beats discovered, discovery just gets more than one chance when nothing
//! was ever configured.

use std::collections::BTreeMap;

use hephaestus_providers::{
    CatalogDialect, Transport, TransportConfig, UreqTransport, list_models,
};

use crate::config::{
    DISCOVERY_CONNECT_TIMEOUT_MS, DISCOVERY_MODEL_CAP, DISCOVERY_RESPONSE_TIMEOUT_MS,
};
use crate::ingredients::{
    AgentConfig, Dialect, ProviderProfile, Timeouts, default_max_output_tokens,
};

/// Where the Ollama probe looks. Ollama's documented default
/// (ollama.com/blog/openai-compatibility); live-verified on the development machine
/// 2026-08-21 (`GET http://127.0.0.1:11434/v1/models` answered unauthenticated).
pub const OLLAMA_BASE_URL: &str = "http://127.0.0.1:11434";

/// The hosted Anthropic API origin the `ANTHROPIC_API_KEY` rung lists against — the same
/// origin `anthropic.rs`'s streaming POST targets when configured explicitly.
const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";

/// The hosted OpenAI API origin the `OPENAI_API_KEY` rung lists against.
const OPENAI_BASE_URL: &str = "https://api.openai.com";

/// The env var naming an Anthropic credential (Anthropic's own SDK convention).
const ANTHROPIC_KEY_VAR: &str = "ANTHROPIC_API_KEY";

/// The env var naming an OpenAI credential (OpenAI's own SDK convention).
const OPENAI_KEY_VAR: &str = "OPENAI_API_KEY";

/// One reachable source discovery found — what `cli` prints as
/// `discovered: ollama (127.0.0.1:11434) — 1 model` before the terminal opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredSource {
    /// Short human name: `"ollama"`, `"anthropic"`, or `"openai"`.
    pub name: String,
    /// Host label for printing — the base URL with its scheme stripped, the same cosmetic
    /// rule as `tui`'s `endpoint_label` (moved from `cli` by protocol plan Task 10).
    pub host: String,
    /// How many models this source contributed after curation and the per-source cap.
    pub model_count: usize,
}

/// The full discovery outcome. [`discover_config`] is the two-field view of this for callers
/// that only need the config and the warnings.
#[derive(Clone, Debug)]
pub struct Discovery {
    /// The synthesized config — `None` when no source was reachable.
    pub config: Option<AgentConfig>,
    /// Every reachable source, in ladder order, for honest startup reporting.
    pub sources: Vec<DiscoveredSource>,
    /// Warnings worth a stderr line: a keyed source whose listing failed, an Ollama that is
    /// up but has nothing pulled. Discovery continues past every warning.
    pub warnings: Vec<String>,
}

/// One rung's raw result before synthesis: where it lives, how to talk to it, what it serves.
struct Source {
    name: &'static str,
    dialect: Dialect,
    base_url: &'static str,
    api_key: String,
    models: Vec<String>,
}

/// Runs the discovery ladder and synthesizes one merged [`AgentConfig`]
/// (provider-wiring spec §3.9). The first discovered source's FIRST model becomes the
/// default `[provider]` profile; every other discovered model becomes a `[models.<tag>]`
/// entry keyed by its own tag — except tags the resolution order could never reach
/// (see `synthesize`), which are skipped so the synthesized config always passes `cli`'s
/// unreachable-profile check (spec §3.8).
pub fn discover(env: &dyn Fn(&str) -> Option<String>, transport: &dyn Transport) -> Discovery {
    let mut warnings = Vec::new();
    let mut sources = Vec::new();

    // Rung 1: Ollama. This is a PROBE, not a configured endpoint — a connect failure or
    // timeout simply means the daemon is not running, and silence is the honest rendering.
    match list_models(CatalogDialect::Openai, OLLAMA_BASE_URL, "", transport) {
        Ok(models) if !models.is_empty() => sources.push(Source {
            name: "ollama",
            dialect: Dialect::Openai,
            base_url: OLLAMA_BASE_URL,
            api_key: String::new(),
            models: capped(models),
        }),
        Ok(_) => warnings.push(format!(
            "ollama is running at {OLLAMA_BASE_URL} but serves no models — `ollama pull <model>`"
        )),
        Err(_) => {}
    }

    // Rungs 2 and 3: keyed hosted sources. A SET key whose listing fails gets a warning —
    // the user expressed intent by exporting it — and discovery continues.
    for (var, name, dialect, catalog_dialect, base_url) in [
        (
            ANTHROPIC_KEY_VAR,
            "anthropic",
            Dialect::Anthropic,
            CatalogDialect::Anthropic,
            ANTHROPIC_BASE_URL,
        ),
        (
            OPENAI_KEY_VAR,
            "openai",
            Dialect::Openai,
            CatalogDialect::Openai,
            OPENAI_BASE_URL,
        ),
    ] {
        let Some(key) = env(var).filter(|key| !key.is_empty()) else {
            continue;
        };
        match list_models(catalog_dialect, base_url, &key, transport) {
            Ok(models) => {
                let models = if name == "openai" {
                    // CURATION DECISION: OpenAI's /v1/models returns embeddings, audio, and
                    // image models alongside chat models; a roster of un-chattable ids is
                    // noise. Keep the chat families (gpt-*, o<digit>*, chatgpt*). Raw access
                    // to anything else remains via hephaestus.toml — discovery curates, the
                    // file does not.
                    models
                        .into_iter()
                        .filter(|id| is_openai_chat_model(id))
                        .collect()
                } else {
                    models
                };
                if models.is_empty() {
                    continue;
                }
                sources.push(Source {
                    name,
                    dialect,
                    base_url,
                    api_key: key,
                    models: capped(models),
                });
            }
            Err(err) => warnings.push(format!(
                "{var} is set but listing models failed ({err}) — source skipped"
            )),
        }
    }

    let discovered = sources
        .iter()
        .map(|source| DiscoveredSource {
            name: source.name.to_string(),
            host: host_of(source.base_url),
            model_count: source.models.len(),
        })
        .collect();

    Discovery {
        config: synthesize(&sources),
        sources: discovered,
        warnings,
    }
}

/// [`discover`] narrowed to `(config, warnings)` — the exact pair `cli`'s load ladder needs
/// when it does not print per-source lines.
pub fn discover_config(
    env: &dyn Fn(&str) -> Option<String>,
    transport: &dyn Transport,
) -> (Option<AgentConfig>, Vec<String>) {
    let discovery = discover(env, transport);
    (discovery.config, discovery.warnings)
}

/// The dedicated short-timeout transport the discovery probes ride
/// (provider-wiring spec §3.9): the `Transport` seam has no per-call timeout, so discovery
/// gets its own `UreqTransport` with the probe budgets from `config.rs`
/// ([`DISCOVERY_CONNECT_TIMEOUT_MS`], [`DISCOVERY_RESPONSE_TIMEOUT_MS`]) instead of borrowing
/// the turn transport's cold-model-load-sized ones.
pub fn discovery_transport() -> UreqTransport {
    UreqTransport::new(TransportConfig {
        connect_timeout_ms: DISCOVERY_CONNECT_TIMEOUT_MS,
        response_timeout_ms: DISCOVERY_RESPONSE_TIMEOUT_MS,
    })
}

/// Merges the discovered sources into the one [`AgentConfig`] the user would have written:
/// first source's first model is the default `[provider]` profile; every other model is a
/// `[models.<tag>]` entry keyed by its tag, carrying its own source's dialect/base/key.
///
/// Tags the resolution order could never reach as keys are SKIPPED rather than synthesized:
/// a key equal to the default's tag, `"none"`, or `""` resolves to the default profile first
/// (`resolve_profile` rule 1), so `cli`'s `check_unreachable_profiles` (spec §3.8) would
/// refuse the config — discovery must never synthesize what the loader would reject. A tag
/// two sources both serve keeps the FIRST (ladder-order) source's entry.
fn synthesize(sources: &[Source]) -> Option<AgentConfig> {
    let first = sources.first()?;
    let default_tag = first.models.first()?.clone();
    let provider = profile_for(first, &default_tag);

    let mut models = BTreeMap::new();
    for (source_index, source) in sources.iter().enumerate() {
        for (model_index, tag) in source.models.iter().enumerate() {
            if source_index == 0 && model_index == 0 {
                continue; // the default profile itself
            }
            if tag == &default_tag || tag == "none" || tag.is_empty() {
                continue; // unreachable as a [models.*] key — see the doc above
            }
            models
                .entry(tag.clone())
                .or_insert_with(|| profile_for(source, tag));
        }
    }

    Some(AgentConfig {
        provider,
        models,
        timeouts: Timeouts::default(),
        // subagents-plan.md Task 5: synthesized zero-config discovery never turns subagents on
        // — `SubagentConfig::default()` is `enabled: false`, matching what an equivalent
        // hand-written TOML with no `[subagents]` table would parse to (this function's own
        // doc: "discovery must never synthesize what the loader would reject/add").
        subagents: crate::ingredients::SubagentConfig::default(),
        // concurrent-turns-plan.md Task 9: same discipline, one table over — synthesized
        // zero-config discovery never invents a `[concurrency]` table either.
        concurrency: crate::ingredients::ConcurrencyConfig::default(),
        // auto-mode-plan.md Task 13: same discipline again — synthesized zero-config discovery
        // never invents a `[permission]` table either.
        permission: crate::ingredients::PermissionConfig::default(),
    })
}

/// A synthesized profile: dialect/base/key from the source, tag from the listing, request
/// params exactly as `ProviderProfile`'s serde defaults would fill them for an equivalent
/// hand-written file (that is the whole synthesis contract, spec §3.9).
///
/// `context_window` is ALWAYS `None` — never invented (compaction-plan.md Task 10,
/// Constraint 9/§12 Q1): discovery knows a reachable endpoint's dialect and model tags, not
/// its real context window, and provider-wiring.md §3.9's zero-config path has no rung that
/// could honestly supply one. A guessed window is worse than an absent one in both directions
/// (`SessionConfig::context_window`'s own doc), so this stays unconfigured until a user names
/// it in a file.
fn profile_for(source: &Source, tag: &str) -> ProviderProfile {
    ProviderProfile {
        dialect: source.dialect,
        base_url: source.base_url.to_string(),
        model: tag.to_string(),
        api_key: source.api_key.clone(),
        max_output_tokens: default_max_output_tokens(),
        temperature: None,
        top_p: None,
        stop_sequences: Vec::new(),
        context_window: None,
    }
}

/// Applies [`DISCOVERY_MODEL_CAP`] to one source's listing, keeping the endpoint's order.
fn capped(mut models: Vec<String>) -> Vec<String> {
    models.truncate(DISCOVERY_MODEL_CAP);
    models
}

/// Whether an OpenAI listing id is a chat model worth a roster slot: `gpt-*`, `o<digit>…`
/// (o3, o4-mini, …), or `chatgpt*`. The curation rule is deliberately a prefix allowlist —
/// misses fail closed (a new family is absent until this list learns it), which a config
/// file overrides at zero cost.
fn is_openai_chat_model(id: &str) -> bool {
    if id.starts_with("gpt-") || id.starts_with("chatgpt") {
        return true;
    }
    let mut chars = id.chars();
    chars.next() == Some('o') && chars.next().is_some_and(|c| c.is_ascii_digit())
}

/// `base_url` minus its scheme — `tui`'s `endpoint_label` host rule (moved from `cli` by
/// protocol plan Task 10), duplicated here because
/// the label is part of discovery's own report.
fn host_of(base_url: &str) -> String {
    base_url
        .split_once("://")
        .map_or(base_url, |(_, host)| host)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingredients::resolve_profile;
    use hephaestus_events::ErrorClass;
    use hephaestus_providers::ProviderError;

    /// Ollama's ACTUAL response, captured live on the development machine 2026-08-21 —
    /// verbatim (the same fixture `providers::catalog` pins).
    const OLLAMA_FIXTURE: &str = r#"{"object":"list","data":[{"id":"qwen3.8:27b-mlx","object":"model","created":1786765057,"owned_by":"library"}]}"#;

    const ANTHROPIC_FIXTURE: &str = r#"{"data":[{"type":"model","id":"claude-opus-4-6","display_name":"Claude Opus 4.6","created_at":"2026-01-05T00:00:00Z"},{"type":"model","id":"claude-haiku-4-5","display_name":"Claude Haiku 4.5","created_at":"2025-10-01T00:00:00Z"}],"has_more":false}"#;

    /// A URL→response table on the `Transport` seam: URLs absent from the table refuse the
    /// connection (the not-running case); present ones return their canned body.
    struct FakeTransport {
        responses: BTreeMap<String, String>,
    }

    impl FakeTransport {
        fn new(responses: &[(&str, &str)]) -> Self {
            FakeTransport {
                responses: responses
                    .iter()
                    .map(|(url, body)| (url.to_string(), body.to_string()))
                    .collect(),
            }
        }

        fn nothing() -> Self {
            FakeTransport::new(&[])
        }
    }

    impl Transport for FakeTransport {
        fn post_sse(
            &self,
            _url: &str,
            _headers: &[(&str, String)],
            _body: &[u8],
            _provider: &str,
        ) -> Result<Box<dyn std::io::BufRead + Send>, ProviderError> {
            panic!("discovery must never POST");
        }

        fn get_json(
            &self,
            url: &str,
            _headers: &[(&str, String)],
            provider: &str,
        ) -> Result<String, ProviderError> {
            self.responses
                .get(url)
                .cloned()
                .ok_or_else(|| ProviderError {
                    class: ErrorClass::Transport,
                    provider: provider.to_string(),
                    message: "connection refused".to_string(),
                    status: None,
                    retry_after_ms: None,
                })
        }
    }

    /// An env lookup over a fixed table — `core` reads no real environment, even in tests.
    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let table: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |key: &str| table.get(key).cloned()
    }

    #[test]
    fn nothing_reachable_is_none_with_no_warnings() {
        let discovery = discover(&env_of(&[]), &FakeTransport::nothing());
        assert!(discovery.config.is_none());
        assert!(discovery.sources.is_empty());
        assert!(
            discovery.warnings.is_empty(),
            "an Ollama that is not running is a silent skip, not a warning: {:?}",
            discovery.warnings
        );
    }

    /// The Ollama-only case, against the live-captured fixture: the one pulled model becomes
    /// the default `[provider]` profile with serde-default params, and `models` stays empty.
    #[test]
    fn ollama_only_synthesizes_the_default_profile() {
        let transport = FakeTransport::new(&[("http://127.0.0.1:11434/v1/models", OLLAMA_FIXTURE)]);
        let discovery = discover(&env_of(&[]), &transport);

        let cfg = discovery.config.expect("ollama was reachable");
        assert_eq!(cfg.provider.model, "qwen3.8:27b-mlx");
        assert_eq!(cfg.provider.dialect, Dialect::Openai);
        assert_eq!(cfg.provider.base_url, "http://127.0.0.1:11434");
        assert_eq!(cfg.provider.api_key, "");
        assert_eq!(cfg.provider.max_output_tokens, 4_096, "serde default");
        assert_eq!(
            cfg.provider.context_window, None,
            "discovery never invents a context window"
        );
        assert!(cfg.models.is_empty());
        assert_eq!(cfg.timeouts.connect_ms, Timeouts::default().connect_ms);

        assert_eq!(
            discovery.sources,
            vec![DiscoveredSource {
                name: "ollama".to_string(),
                host: "127.0.0.1:11434".to_string(),
                model_count: 1,
            }]
        );
        assert!(discovery.warnings.is_empty());
    }

    /// Ollama + `ANTHROPIC_API_KEY`: the LADDER order makes Ollama's model the default;
    /// every Anthropic model lands in `models` keyed by its own tag, carrying the anthropic
    /// dialect, hosted base URL, and the key from the environment.
    #[test]
    fn ollama_and_anthropic_key_merge_into_one_config() {
        let transport = FakeTransport::new(&[
            ("http://127.0.0.1:11434/v1/models", OLLAMA_FIXTURE),
            ("https://api.anthropic.com/v1/models", ANTHROPIC_FIXTURE),
        ]);
        let env = env_of(&[("ANTHROPIC_API_KEY", "sk-ant-test")]);
        let discovery = discover(&env, &transport);

        let cfg = discovery.config.expect("both sources reachable");
        assert_eq!(
            cfg.provider.model, "qwen3.8:27b-mlx",
            "ladder order: ollama first"
        );
        assert_eq!(
            cfg.models.keys().collect::<Vec<_>>(),
            vec!["claude-haiku-4-5", "claude-opus-4-6"],
            "BTreeMap key order"
        );
        let opus = &cfg.models["claude-opus-4-6"];
        assert_eq!(opus.dialect, Dialect::Anthropic);
        assert_eq!(opus.base_url, "https://api.anthropic.com");
        assert_eq!(opus.api_key, "sk-ant-test");
        assert_eq!(opus.model, "claude-opus-4-6");
        assert_eq!(
            opus.context_window, None,
            "a named [models.*] entry synthesized by discovery never invents a window either"
        );

        assert_eq!(discovery.sources.len(), 2);
        assert_eq!(discovery.sources[1].name, "anthropic");
        assert_eq!(discovery.sources[1].host, "api.anthropic.com");
        assert_eq!(discovery.sources[1].model_count, 2);
    }

    /// A SET key whose listing fails: warning pushed, source skipped, the rest of the ladder
    /// still discovered — a dead hosted endpoint must not hide a healthy local one.
    #[test]
    fn keyed_source_failure_warns_and_discovery_continues() {
        // Only Ollama's URL answers; the Anthropic listing refuses.
        let transport = FakeTransport::new(&[("http://127.0.0.1:11434/v1/models", OLLAMA_FIXTURE)]);
        let env = env_of(&[("ANTHROPIC_API_KEY", "sk-ant-test")]);
        let (config, warnings) = discover_config(&env, &transport);

        let cfg = config.expect("ollama still discovered");
        assert_eq!(cfg.provider.model, "qwen3.8:27b-mlx");
        assert!(
            cfg.models.is_empty(),
            "the failed source contributed nothing"
        );
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("ANTHROPIC_API_KEY") && warnings[0].contains("skipped"),
            "{warnings:?}"
        );
    }

    /// The OpenAI curation rule: chat families stay (`gpt-*`, `o<digit>`, `chatgpt*`),
    /// embeddings/audio/image ids are dropped before they reach the roster.
    #[test]
    fn openai_listing_is_curated_to_chat_models() {
        let openai_body = r#"{"object":"list","data":[
            {"id":"gpt-5.2","object":"model","created":1,"owned_by":"openai"},
            {"id":"text-embedding-3-small","object":"model","created":2,"owned_by":"openai"},
            {"id":"o4-mini","object":"model","created":3,"owned_by":"openai"},
            {"id":"whisper-1","object":"model","created":4,"owned_by":"openai"},
            {"id":"chatgpt-4o-latest","object":"model","created":5,"owned_by":"openai"},
            {"id":"dall-e-3","object":"model","created":6,"owned_by":"openai"},
            {"id":"omni-moderation-latest","object":"model","created":7,"owned_by":"openai"}
        ]}"#;
        let transport = FakeTransport::new(&[("https://api.openai.com/v1/models", openai_body)]);
        let env = env_of(&[("OPENAI_API_KEY", "sk-test")]);
        let discovery = discover(&env, &transport);

        let cfg = discovery.config.expect("openai discovered");
        // First kept id becomes the default; the other kept ids become entries.
        assert_eq!(cfg.provider.model, "gpt-5.2");
        assert_eq!(cfg.provider.dialect, Dialect::Openai);
        assert_eq!(cfg.provider.base_url, "https://api.openai.com");
        assert_eq!(cfg.provider.api_key, "sk-test");
        assert_eq!(
            cfg.models.keys().collect::<Vec<_>>(),
            vec!["chatgpt-4o-latest", "o4-mini"],
            "curation dropped embedding/audio/image/moderation ids"
        );
        assert_eq!(discovery.sources[0].model_count, 3);
    }

    /// `omni-moderation-latest` above also pins the `o<digit>` rule's edge: `o` followed by
    /// a NON-digit is not a chat model. Direct unit coverage of the predicate.
    #[test]
    fn openai_chat_model_predicate_edges() {
        assert!(is_openai_chat_model("gpt-5.2"));
        assert!(is_openai_chat_model("o3"));
        assert!(is_openai_chat_model("o4-mini"));
        assert!(is_openai_chat_model("chatgpt-4o-latest"));
        assert!(!is_openai_chat_model("omni-moderation-latest"));
        assert!(!is_openai_chat_model("text-embedding-3-small"));
        assert!(!is_openai_chat_model("whisper-1"));
        assert!(!is_openai_chat_model("o"));
    }

    /// Each source is capped at `DISCOVERY_MODEL_CAP` models, keeping the endpoint's order.
    #[test]
    fn each_source_is_capped_at_twenty_models() {
        let data: Vec<String> = (0..25)
            .map(|i| {
                format!(
                    r#"{{"id":"gpt-model-{i:02}","object":"model","created":1,"owned_by":"x"}}"#
                )
            })
            .collect();
        let body = format!(r#"{{"object":"list","data":[{}]}}"#, data.join(","));
        let transport = FakeTransport::new(&[("https://api.openai.com/v1/models", &body)]);
        let env = env_of(&[("OPENAI_API_KEY", "sk-test")]);
        let discovery = discover(&env, &transport);

        let cfg = discovery.config.expect("openai discovered");
        assert_eq!(discovery.sources[0].model_count, DISCOVERY_MODEL_CAP);
        // default + entries == the cap, no more.
        assert_eq!(1 + cfg.models.len(), DISCOVERY_MODEL_CAP);
        assert_eq!(cfg.provider.model, "gpt-model-00", "order preserved");
    }

    /// THE NO-SHADOWED-KEYS INVARIANT (provider-wiring spec §3.8): a synthesized config must
    /// pass `cli::config::check_unreachable_profiles` — no `models` key may equal the default
    /// profile's tag, `"none"`, or `""`, and every key must resolve to its own profile. The
    /// fixture makes a second source re-serve the default's tag AND pathological ids.
    #[test]
    fn synthesized_config_never_shadows_a_models_key() {
        let anthropic_body = r#"{"data":[
            {"type":"model","id":"qwen3.8:27b-mlx"},
            {"type":"model","id":"none"},
            {"type":"model","id":""},
            {"type":"model","id":"claude-opus-4-6"}
        ],"has_more":false}"#;
        let transport = FakeTransport::new(&[
            ("http://127.0.0.1:11434/v1/models", OLLAMA_FIXTURE),
            ("https://api.anthropic.com/v1/models", anthropic_body),
        ]);
        let env = env_of(&[("ANTHROPIC_API_KEY", "sk-ant-test")]);
        let cfg = discover(&env, &transport).config.expect("discovered");

        // The invariant, replicated from cli's check_unreachable_profiles verbatim.
        for key in cfg.models.keys() {
            assert_ne!(
                key, &cfg.provider.model,
                "key shadowed by the default's tag"
            );
            assert_ne!(key, "none", "key shadowed by the none alias");
            assert!(!key.is_empty(), "empty key is unreachable");
        }
        // Only the reachable tag survived as an entry.
        assert_eq!(
            cfg.models.keys().collect::<Vec<_>>(),
            vec!["claude-opus-4-6"]
        );
        // And resolution proves it: every key resolves to ITS profile, not the default's.
        for (key, profile) in &cfg.models {
            let resolved = resolve_profile(&cfg, key).expect("key resolves");
            assert_eq!(
                resolved.model, profile.model,
                "key {key} reaches its own profile"
            );
        }
    }

    /// An Ollama that answers with an empty catalog is a warning (the daemon is up — worth
    /// telling the user why it contributed nothing), not a source and not silence.
    #[test]
    fn running_ollama_with_no_models_warns() {
        let transport = FakeTransport::new(&[(
            "http://127.0.0.1:11434/v1/models",
            r#"{"object":"list","data":[]}"#,
        )]);
        let discovery = discover(&env_of(&[]), &transport);
        assert!(discovery.config.is_none());
        assert_eq!(discovery.warnings.len(), 1);
        assert!(
            discovery.warnings[0].contains("ollama pull"),
            "{:?}",
            discovery.warnings
        );
    }

    /// An EMPTY (exported-but-blank) key is the same as unset — nothing probed, no warning
    /// (matches `cli`'s `non_empty_env` rule for the `HEPH_OPENAI_*` overlay).
    #[test]
    fn blank_key_is_treated_as_unset() {
        let env = env_of(&[("ANTHROPIC_API_KEY", ""), ("OPENAI_API_KEY", "")]);
        let discovery = discover(&env, &FakeTransport::nothing());
        assert!(discovery.config.is_none());
        assert!(discovery.warnings.is_empty());
    }
}
