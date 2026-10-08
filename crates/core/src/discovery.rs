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
//!    listing; a connect failure just means "not running" and is skipped silently. Each kept
//!    model is then asked, once, which reasoning-effort levels it accepts
//!    (`POST /api/show`, `probe_thinking`); an answer that is missing or malformed means "no
//!    levels", never a warning;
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
    DISCOVERY_SHOW_MAX_BODY_BYTES,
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
    /// The reasoning-effort levels each model in `models` reported, by tag. Only Ollama is asked
    /// (`probe_thinking`); a tag with no entry reported none.
    thinking: BTreeMap<String, ThinkingLevels>,
}

/// What Ollama's `POST /api/show` said about one model's thinking levels.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ThinkingLevels {
    /// `thinking.values`, as level names, in the order Ollama listed them. Never empty: a model
    /// that reported none has no `ThinkingLevels` at all.
    efforts: Vec<String>,
    /// `thinking.default`, when it names a level.
    default: Option<String>,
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
        Ok(models) if !models.is_empty() => {
            let models = capped(models);
            let thinking = probe_thinking(OLLAMA_BASE_URL, &models, transport);
            sources.push(Source {
                name: "ollama",
                dialect: Dialect::Openai,
                base_url: OLLAMA_BASE_URL,
                api_key: String::new(),
                models,
                thinking,
            });
        }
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
                    // Only Ollama reports reasoning-effort levels; a hosted model's are named
                    // in `hephaestus.toml` (`reasoning_efforts`) or not at all.
                    thinking: BTreeMap::new(),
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

/// Asks Ollama which reasoning-effort levels each of `tags` accepts: one `POST {base_url}/api/show`
/// with body `{"model":"<tag>"}` per kept model, through [`Transport::post_json`]. A model that
/// reports levels gets an entry; a model whose answer is missing, malformed, over
/// [`DISCOVERY_SHOW_MAX_BODY_BYTES`] or an HTTP error has none, and that is NEVER an error or a
/// warning — an older Ollama has no such key, and the picker simply does not appear.
///
/// An answer carrying a status is about THAT model only, so the next is still asked. No answer
/// at all (refused, timed out) ends the probe: every remaining model would wait out the same
/// budget, and a probe at startup must never hang the launch (provider-wiring spec §3.9) —
/// [`DISCOVERY_MODEL_CAP`] of them in a row would.
///
/// Ollama only: this is its `/api/show` shape, measured 2026-10-06 on `qwen3.8:27b-mlx`
/// (`"thinking":{"values":[false,"low","medium","xhigh"],"default":"medium"}`); no other source
/// is asked, and explicit configuration is never probed.
fn probe_thinking(
    base_url: &str,
    tags: &[String],
    transport: &dyn Transport,
) -> BTreeMap<String, ThinkingLevels> {
    let url = format!("{base_url}/api/show");
    let headers = [("content-type", "application/json".to_string())];
    let mut found = BTreeMap::new();
    for tag in tags {
        let body = serde_json::json!({ "model": tag }).to_string();
        match transport.post_json(&url, &headers, body.as_bytes(), "ollama") {
            Ok(text) => {
                if let Some(levels) = parse_thinking(&text) {
                    found.insert(tag.clone(), levels);
                }
            }
            Err(err) if err.status.is_some() => {}
            Err(_) => break,
        }
    }
    found
}

/// `thinking.values` and `thinking.default` out of one `/api/show` reply, or `None` when the
/// reply names no level. `false` is the level `"none"`, `true` names no level and is skipped
/// (so does anything that is not a non-empty string), strings are kept as written and in order,
/// and a repeat adds nothing. The default gets the same reading: a string, or `false` for
/// `"none"`. Reads at most [`DISCOVERY_SHOW_MAX_BODY_BYTES`]; a longer reply is not parsed.
fn parse_thinking(text: &str) -> Option<ThinkingLevels> {
    if text.len() > DISCOVERY_SHOW_MAX_BODY_BYTES {
        return None;
    }
    let reply: serde_json::Value = serde_json::from_str(text).ok()?;
    let thinking = reply.get("thinking")?;
    let level_of = |value: &serde_json::Value| match value {
        serde_json::Value::Bool(false) => Some("none".to_string()),
        serde_json::Value::String(name) if !name.is_empty() => Some(name.clone()),
        _ => None,
    };
    let mut efforts: Vec<String> = Vec::new();
    for value in thinking.get("values")?.as_array()? {
        if let Some(level) = level_of(value)
            && !efforts.contains(&level)
        {
            efforts.push(level);
        }
    }
    if efforts.is_empty() {
        return None;
    }
    let default = thinking.get("default").and_then(level_of);
    Some(ThinkingLevels { efforts, default })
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
/// hand-written file (that is the whole synthesis contract, spec §3.9) — except that an Ollama
/// model's `reasoning_efforts` and `reported_effort_default` are what its own `/api/show`
/// reported. `reasoning_effort` stays `None` even then: the reported default is shown in the
/// roster, never sent, because sending nothing already means the model's default.
///
/// `context_window` is ALWAYS `None` — never invented (compaction-plan.md Task 10,
/// Constraint 9/§12 Q1): discovery knows a reachable endpoint's dialect and model tags, not
/// its real context window, and provider-wiring.md §3.9's zero-config path has no rung that
/// could honestly supply one. A guessed window is worse than an absent one in both directions
/// (`SessionConfig::context_window`'s own doc), so this stays unconfigured until a user names
/// it in a file.
fn profile_for(source: &Source, tag: &str) -> ProviderProfile {
    let thinking = source.thinking.get(tag);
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
        reasoning_efforts: thinking.map(|t| t.efforts.clone()).unwrap_or_default(),
        reasoning_effort: None,
        reported_effort_default: thinking.and_then(|t| t.default.clone()),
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

    /// Ollama's ACTUAL `POST /api/show` reply for `qwen3.8:27b-mlx`, captured live on the
    /// development machine 2026-10-08 (Ollama 0.34.4) — verbatim, except that the two long text
    /// keys, `license` and `modelfile` (about 23 KB of the 24,262 bytes), are left out.
    const OLLAMA_SHOW_FIXTURE: &str = r#"{"thinking":{"values":[false,"low","medium","xhigh"],"default":"medium"},"parameters":"top_k                          20\ntop_p                          0.95\nmin_p                          0\npresence_penalty               0\nrepeat_penalty                 1\ntemperature                    1","template":"{{ .Prompt }}","details":{"parent_model":"","format":"safetensors","family":"qwen3_5","families":null,"parameter_size":"27.8B","quantization_level":"nvfp4"},"model_info":{"general.architecture":"qwen3_5","general.parameter_count":27781081984,"qwen3_5.block_count":64,"qwen3_5.context_length":262144,"qwen3_5.embedding_length":5120},"capabilities":["completion","vision","tools","thinking"],"modified_at":"2026-08-15T11:37:37.657056668+08:00","requires":"0.32.12"}"#;

    /// An Ollama listing of several tags, for the tests that ask about more than one model.
    fn ollama_listing(tags: &[&str]) -> String {
        let data: Vec<String> = tags
            .iter()
            .map(|tag| {
                format!(r#"{{"id":"{tag}","object":"model","created":1,"owned_by":"library"}}"#)
            })
            .collect();
        format!(r#"{{"object":"list","data":[{}]}}"#, data.join(","))
    }

    /// What a fake `POST /api/show` answers for one model tag.
    enum Show {
        /// HTTP 200 with this body.
        Body(String),
        /// An answer with a status — an old Ollama's 404, an unknown tag.
        Status(u16),
        /// No answer at all: connection refused, or timed out.
        Down,
    }

    /// A URL→response table on the `Transport` seam: URLs absent from the table refuse the
    /// connection (the not-running case); present ones return their canned body. `POST
    /// {base}/api/show` is answered per model tag from `shows`; a tag with no entry is `Down`.
    struct FakeTransport {
        responses: BTreeMap<String, String>,
        shows: BTreeMap<String, Show>,
        /// Every `post_json` call, as `(url, body)`, in order.
        posts: std::cell::RefCell<Vec<(String, String)>>,
    }

    impl FakeTransport {
        fn new(responses: &[(&str, &str)]) -> Self {
            FakeTransport {
                responses: responses
                    .iter()
                    .map(|(url, body)| (url.to_string(), body.to_string()))
                    .collect(),
                shows: BTreeMap::new(),
                posts: std::cell::RefCell::new(Vec::new()),
            }
        }

        fn nothing() -> Self {
            FakeTransport::new(&[])
        }

        fn with_show(mut self, tag: &str, show: Show) -> Self {
            self.shows.insert(tag.to_string(), show);
            self
        }

        fn posted_models(&self) -> Vec<String> {
            self.posts
                .borrow()
                .iter()
                .map(|(_, body)| {
                    serde_json::from_str::<serde_json::Value>(body).unwrap()["model"]
                        .as_str()
                        .unwrap()
                        .to_string()
                })
                .collect()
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
            panic!("discovery must never POST for a completion");
        }

        fn post_json(
            &self,
            url: &str,
            _headers: &[(&str, String)],
            body: &[u8],
            provider: &str,
        ) -> Result<String, ProviderError> {
            let body = String::from_utf8(body.to_vec()).expect("a JSON request body");
            let model = serde_json::from_str::<serde_json::Value>(&body).unwrap()["model"]
                .as_str()
                .expect("the request names a model")
                .to_string();
            self.posts.borrow_mut().push((url.to_string(), body));
            let status = match self.shows.get(&model) {
                Some(Show::Body(text)) => return Ok(text.clone()),
                Some(Show::Status(code)) => Some(*code),
                Some(Show::Down) | None => None,
            };
            Err(ProviderError {
                class: ErrorClass::Transport,
                provider: provider.to_string(),
                message: status.map_or("connection refused".to_string(), |code| {
                    format!("HTTP {code}")
                }),
                status,
                retry_after_ms: None,
            })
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
    /// The T4a brief: after the listing, one `POST {base}/api/show {"model":"<tag>"}` per kept
    /// model. Ollama's live answer (`thinking.values` of `[false,"low","medium","xhigh"]`,
    /// default `"medium"`) becomes the profile's levels — `false` is `"none"`, the order is
    /// kept — and the reported default rides separately. Nothing is sent by default
    /// (`reasoning_effort` stays `None`): sending nothing already means the model's default.
    #[test]
    fn ollama_show_levels_become_the_profile_efforts_and_the_reported_default() {
        let transport = FakeTransport::new(&[("http://127.0.0.1:11434/v1/models", OLLAMA_FIXTURE)])
            .with_show(
                "qwen3.8:27b-mlx",
                Show::Body(OLLAMA_SHOW_FIXTURE.to_string()),
            );
        let discovery = discover(&env_of(&[]), &transport);

        let cfg = discovery.config.expect("ollama was reachable");
        assert_eq!(
            cfg.provider.reasoning_efforts,
            ["none", "low", "medium", "xhigh"]
        );
        assert_eq!(
            cfg.provider.reported_effort_default.as_deref(),
            Some("medium")
        );
        assert_eq!(
            cfg.provider.reasoning_effort, None,
            "the reported default is never sent: sending nothing already means the model's default"
        );
        assert!(
            discovery.warnings.is_empty(),
            "levels are not news: {:?}",
            discovery.warnings
        );

        assert_eq!(
            *transport.posts.borrow(),
            vec![(
                "http://127.0.0.1:11434/api/show".to_string(),
                r#"{"model":"qwen3.8:27b-mlx"}"#.to_string()
            )]
        );
    }

    /// A model whose `/api/show` has no `thinking` key (an older Ollama, a model that does not
    /// think) has no levels, and that is silence, not a warning.
    #[test]
    fn a_model_without_thinking_has_no_levels() {
        let body = r#"{"capabilities":["completion","tools"],"details":{"family":"llama"}}"#;
        let transport = FakeTransport::new(&[("http://127.0.0.1:11434/v1/models", OLLAMA_FIXTURE)])
            .with_show("qwen3.8:27b-mlx", Show::Body(body.to_string()));
        let discovery = discover(&env_of(&[]), &transport);

        let cfg = discovery.config.expect("ollama was reachable");
        assert!(cfg.provider.reasoning_efforts.is_empty());
        assert_eq!(cfg.provider.reported_effort_default, None);
        assert!(discovery.warnings.is_empty(), "{:?}", discovery.warnings);
    }

    /// An HTTP error from `/api/show` is that one model having no levels — no warning, no
    /// error — and the next model is still asked.
    #[test]
    fn an_http_error_from_show_means_no_levels_for_that_model_only() {
        let listing = ollama_listing(&["a-old", "b-new"]);
        let transport =
            FakeTransport::new(&[("http://127.0.0.1:11434/v1/models", listing.as_str())])
                .with_show("a-old", Show::Status(404))
                .with_show("b-new", Show::Body(OLLAMA_SHOW_FIXTURE.to_string()));
        let discovery = discover(&env_of(&[]), &transport);

        let cfg = discovery.config.expect("ollama was reachable");
        assert!(cfg.provider.reasoning_efforts.is_empty(), "a-old got a 404");
        assert_eq!(
            cfg.models["b-new"].reasoning_efforts,
            ["none", "low", "medium", "xhigh"],
            "the probe went on to the next model"
        );
        assert!(discovery.warnings.is_empty(), "{:?}", discovery.warnings);
        assert_eq!(transport.posted_models(), ["a-old", "b-new"]);
    }

    /// What `thinking.values` may hold, case by case: `false` is `"none"`, `true` is skipped,
    /// strings are kept as written and in order, a repeated or empty or non-string entry adds
    /// nothing, and anything that is not a `thinking.values` array — or a body too large to be
    /// the small document Ollama sends — is "no levels".
    #[test]
    fn thinking_values_are_read_leniently_and_a_malformed_answer_is_no_levels() {
        let huge = format!(
            r#"{{"thinking":{{"values":["low"]}},"license":"{}"}}"#,
            "x".repeat(DISCOVERY_SHOW_MAX_BODY_BYTES)
        );
        let cases: Vec<(&str, String, Vec<&str>, Option<&str>)> = vec![
            (
                "true is skipped, false is none",
                r#"{"thinking":{"values":[true,false]}}"#.to_string(),
                vec!["none"],
                None,
            ),
            (
                "order kept, repeats and empties dropped, non-strings skipped",
                r#"{"thinking":{"values":["high","low",false,"high","",3,null,["x"],"none"],"default":"low"}}"#
                    .to_string(),
                vec!["high", "low", "none"],
                Some("low"),
            ),
            (
                "a default of false is none",
                r#"{"thinking":{"values":[false,"low"],"default":false}}"#.to_string(),
                vec!["none", "low"],
                Some("none"),
            ),
            (
                "a default of true names no level",
                r#"{"thinking":{"values":["low"],"default":true}}"#.to_string(),
                vec!["low"],
                None,
            ),
            ("no values key", r#"{"thinking":{"default":"low"}}"#.to_string(), vec![], None),
            ("thinking is not an object", r#"{"thinking":true}"#.to_string(), vec![], None),
            ("values is not an array", r#"{"thinking":{"values":"low"}}"#.to_string(), vec![], None),
            ("only true", r#"{"thinking":{"values":[true]}}"#.to_string(), vec![], None),
            ("not JSON", "<html>502</html>".to_string(), vec![], None),
            ("not an object", "[1,2]".to_string(), vec![], None),
            ("empty", String::new(), vec![], None),
            ("over the body bound", huge, vec![], None),
        ];
        for (name, body, want, want_default) in cases {
            let transport =
                FakeTransport::new(&[("http://127.0.0.1:11434/v1/models", OLLAMA_FIXTURE)])
                    .with_show("qwen3.8:27b-mlx", Show::Body(body));
            let cfg = discover(&env_of(&[]), &transport)
                .config
                .expect("ollama was reachable");
            assert_eq!(cfg.provider.reasoning_efforts, want, "{name}");
            assert_eq!(
                cfg.provider.reported_effort_default.as_deref(),
                want_default,
                "{name}"
            );
        }
    }

    /// An endpoint that does not answer at all (refused, timed out) is not asked about every
    /// remaining model: a probe at startup must never hang the launch, and twenty timeouts in a
    /// row would. Only the FIRST such failure is paid for; no warning either way.
    #[test]
    fn an_unreachable_show_stops_the_probe_after_one_failure() {
        let listing = ollama_listing(&["one", "two", "three"]);
        let transport =
            FakeTransport::new(&[("http://127.0.0.1:11434/v1/models", listing.as_str())])
                .with_show("one", Show::Down)
                .with_show("two", Show::Body(OLLAMA_SHOW_FIXTURE.to_string()));
        let discovery = discover(&env_of(&[]), &transport);

        assert_eq!(transport.posted_models(), ["one"]);
        let cfg = discovery.config.expect("ollama was reachable");
        assert!(cfg.provider.reasoning_efforts.is_empty());
        assert!(cfg.models["two"].reasoning_efforts.is_empty());
        assert!(discovery.warnings.is_empty(), "{:?}", discovery.warnings);
    }

    /// Only Ollama is probed: a hosted source's models are never sent to `/api/show`, and the
    /// roster profiles they become list no levels (explicit config is the only way to name
    /// them).
    #[test]
    fn only_the_ollama_source_is_probed() {
        let transport = FakeTransport::new(&[
            ("http://127.0.0.1:11434/v1/models", OLLAMA_FIXTURE),
            ("https://api.anthropic.com/v1/models", ANTHROPIC_FIXTURE),
        ])
        .with_show(
            "qwen3.8:27b-mlx",
            Show::Body(OLLAMA_SHOW_FIXTURE.to_string()),
        );
        let env = env_of(&[("ANTHROPIC_API_KEY", "sk-ant-test")]);
        let cfg = discover(&env, &transport).config.expect("both reachable");

        assert_eq!(transport.posted_models(), ["qwen3.8:27b-mlx"]);
        assert!(
            transport
                .posts
                .borrow()
                .iter()
                .all(|(url, _)| url == "http://127.0.0.1:11434/api/show")
        );
        assert_eq!(
            cfg.provider.reasoning_efforts,
            ["none", "low", "medium", "xhigh"]
        );
        for profile in cfg.models.values() {
            assert!(profile.reasoning_efforts.is_empty(), "{}", profile.model);
            assert_eq!(profile.reported_effort_default, None);
        }
    }

    #[test]
    fn blank_key_is_treated_as_unset() {
        let env = env_of(&[("ANTHROPIC_API_KEY", ""), ("OPENAI_API_KEY", "")]);
        let discovery = discover(&env, &FakeTransport::nothing());
        assert!(discovery.config.is_none());
        assert!(discovery.warnings.is_empty());
    }
}
