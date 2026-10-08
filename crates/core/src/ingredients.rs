//! Provider construction: the merged config `cli` deserializes and hands to `core`, and the
//! function that turns it into the same ingredient tuple `AgentIngredients::build` returns
//! (docs/design/provider-wiring.md §3.3, provider-wiring-plan.md Task 2).
//!
//! This is the one place `core` names a concrete dialect provider (`OpenAiProvider` /
//! `AnthropicProvider`) or `UreqTransport` — everything above `core` (`server`, `cli`) stays
//! dialect-agnostic, reaching these only through [`build_agent_parts`].

use std::path::Path;

use serde::Deserialize;

use hephaestus_events::{DrainMode, PermissionMode};
use hephaestus_providers::{
    AnthropicProvider, OpenAiProvider, ProviderConfig, TransportConfig, UreqTransport,
};

use crate::approver::{Approver, DenyingApprover};
use crate::config::{
    CONCURRENCY_MAX_TURNS, SUBAGENT_MAX_CHILDREN_PER_TURN, SUBAGENT_MAX_CONCURRENT_CHILDREN,
    SUBAGENT_MAX_DEPTH, SessionConfig,
};
use crate::policy::{AllowlistPolicy, Policy};
use crate::task_tool::TaskTool;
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
    /// Depth and per-turn spawn budget for the `task` tool (subagents.md §6.3's ruling: the
    /// same swappable-configuration seam design.md 2.5 built for permissions, not hardcoded
    /// constants). `#[serde(default)]` means a TOML with no `[subagents]` table at all — the
    /// v1 file shape, unchanged — parses to `SubagentConfig::default()`, i.e. `enabled: false`
    /// (Constraint 17): every existing session's `Preamble` stays byte-identical because
    /// [`build_agent_parts`] appends nothing to the catalog unless a TOML explicitly opts in.
    #[serde(default)]
    pub subagents: SubagentConfig,
    /// The server-wide ceiling on simultaneously running turns (concurrent-turns-plan.md Task 9,
    /// concurrent-turns.md §4.3's `[concurrency] max_turns`). `#[serde(default)]`: a TOML with
    /// no `[concurrency]` table at all parses to `ConcurrencyConfig::default()` —
    /// `CONCURRENCY_MAX_TURNS` (8) — the SAME number `Server::new`/`Server::with_ingredients`
    /// already default to, so an unconfigured daemon's behaviour is unchanged by this field's
    /// existence.
    #[serde(default)]
    pub concurrency: ConcurrencyConfig,
    /// The daemon-wide permission-mode default (auto-mode-plan.md Task 13, spec §8.5).
    /// `#[serde(default)]`: a TOML with no `[permission]` table at all — the shape of every
    /// file written before this field existed — parses to `PermissionConfig::default()`
    /// (`default_mode: None`), the identical "never invent config that wasn't written"
    /// discipline `subagents`/`concurrency` already carry.
    #[serde(default)]
    pub permission: PermissionConfig,
}

/// Depth and per-turn spawn budget for the `task` tool (subagents.md §6). A TOML author writes
/// `[subagents]\nenabled = true` to turn the tool on; `max_depth` and `max_children_per_turn`
/// are independently overridable in the same table. Enforcing either limit (removing `task`
/// from a too-deep child's catalog, failing a call once the per-turn budget is spent) is later
/// tasks' work — this struct only carries the numbers and their defaults, per Task 5's scope
/// (`build_agent_parts` does not know the session's depth, subagents.md §6.3 / plan Task 5).
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct SubagentConfig {
    /// Whether the `task` tool is advertised in the catalog at all (subagents.md §7). Default
    /// **false** — see [`default_subagents_enabled`] for why.
    #[serde(default = "default_subagents_enabled")]
    pub enabled: bool,
    /// The spawn-depth cap (subagents.md §6.1's ruling): the `task` tool disappears from a
    /// child's advertised catalog once the child would be at this depth, rather than being
    /// refused at call time. Default [`crate::config::SUBAGENT_MAX_DEPTH`].
    #[serde(default = "default_subagent_max_depth")]
    pub max_depth: u32,
    /// The per-parent-turn CUMULATIVE spawn budget (subagents.md §6.2's ruling) — explicitly
    /// not a concurrency bound, since subagents.md §2.2 makes concurrent children structurally
    /// impossible. Default [`crate::config::SUBAGENT_MAX_CHILDREN_PER_TURN`].
    #[serde(default = "default_subagent_max_children_per_turn")]
    pub max_children_per_turn: u32,
    /// The per-parent-turn CONCURRENCY bound on `background: true` children (concurrent-turns-
    /// plan.md Task 9, concurrent-turns.md §6.5's ruling) — a genuine concurrency cap, unlike
    /// `max_children_per_turn`'s cumulative one. Meaningless for a blocking child (subagents.md
    /// §2.2: at most one of those ever runs). Default [`crate::config::
    /// SUBAGENT_MAX_CONCURRENT_CHILDREN`].
    #[serde(default = "default_subagent_max_concurrent_children")]
    pub max_concurrent_children: u32,
}

impl Default for SubagentConfig {
    fn default() -> Self {
        SubagentConfig {
            enabled: default_subagents_enabled(),
            max_depth: default_subagent_max_depth(),
            max_children_per_turn: default_subagent_max_children_per_turn(),
            max_concurrent_children: default_subagent_max_concurrent_children(),
        }
    }
}

/// `SubagentConfig::enabled`'s default — **false** (Global Constraint 17 / subagents.md §6.3's
/// closing ruling). design.md 2.9 deferred subagents and CLAUDE.md's "deferred capabilities are
/// experiments" rule treats them as needing a hypothesis before implementation; a default-off
/// flag is what makes that hypothesis testable AGAINST the current behaviour rather than
/// replacing it outright, and it is what keeps every existing session's `Preamble`
/// byte-identical — no `[subagents]` table means [`build_agent_parts`] pushes no `task` tool.
///
/// This default has no numeric PROVENANCE of its own to cite (it is a boolean policy choice,
/// not a peer-harness measurement) — `SUBAGENT_MAX_DEPTH` and `SUBAGENT_MAX_CHILDREN_PER_TURN`
/// in `config.rs` carry the `PROVENANCE:`-tagged `pub const`s instead, since
/// `every_constant_has_a_provenance_comment` (`config.rs`) only scans `pub const` items and a
/// `bool` default here would be an odd, singular `SUBAGENTS_ENABLED_DEFAULT` const for no
/// reader's benefit.
fn default_subagents_enabled() -> bool {
    false
}

/// Mirrors [`crate::config::SUBAGENT_MAX_DEPTH`] as a `serde` default fn (`#[serde(default =
/// "...")]` needs a fn path, not a const path).
fn default_subagent_max_depth() -> u32 {
    SUBAGENT_MAX_DEPTH
}

/// Mirrors [`crate::config::SUBAGENT_MAX_CHILDREN_PER_TURN`] as a `serde` default fn.
fn default_subagent_max_children_per_turn() -> u32 {
    SUBAGENT_MAX_CHILDREN_PER_TURN
}

/// Mirrors [`crate::config::SUBAGENT_MAX_CONCURRENT_CHILDREN`] as a `serde` default fn.
fn default_subagent_max_concurrent_children() -> u32 {
    SUBAGENT_MAX_CONCURRENT_CHILDREN
}

/// The server-wide `[concurrency]` table (concurrent-turns-plan.md Task 9, concurrent-turns.md
/// §4.3). A single field today — `max_turns` — kept as its own struct rather than a bare `u32`
/// on [`AgentConfig`] so a later concurrency knob (§11 Q6/Q8's deferred backpressure/fair
/// scheduling) has a table to join rather than forcing a second top-level TOML key.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct ConcurrencyConfig {
    /// The ceiling on simultaneously running turns, server-wide (concurrent-turns.md §4.3's
    /// ruling: "ONE TURN PER SESSION AT A TIME, up to `[concurrency] max_turns` sessions
    /// concurrently"). Default [`crate::config::CONCURRENCY_MAX_TURNS`].
    #[serde(default = "default_concurrency_max_turns")]
    pub max_turns: u32,
}

impl Default for ConcurrencyConfig {
    fn default() -> Self {
        ConcurrencyConfig {
            max_turns: default_concurrency_max_turns(),
        }
    }
}

/// Mirrors [`crate::config::CONCURRENCY_MAX_TURNS`] as a `serde` default fn.
fn default_concurrency_max_turns() -> u32 {
    CONCURRENCY_MAX_TURNS
}

/// `[permission]`'s own table (auto-mode-plan.md Task 13, spec §8.5). A TOML author writes
/// `[permission]\ndefault_mode = "auto"` to start every new client session of this daemon in
/// Auto rather than the built-in `Ask` — `cli`'s `--permission-mode` flag, when given, still
/// wins over this (provider-wiring's own "flag beats config beats default" precedence, applied
/// one subsystem over).
#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct PermissionConfig {
    /// The mode a daemon starts every new **client** session in, absent a `--permission-mode`
    /// flag (auto-mode-plan.md Task 13). `None` — the derived `Default`, and what a TOML with
    /// no `[permission]` table or no `default_mode` key parses to — means "the file names no
    /// override," never "the file wants `Ask`": `core` reads no file itself, so `AgentConfig`
    /// only ever carries what was actually written (the same discipline
    /// `ProviderProfile::context_window`'s doc states for its own `None`). The EFFECTIVE
    /// default lives one layer up, on `hephaestus_server::Server` (`Server::set_default_mode`,
    /// beside `set_max_turns`) — a discovery-only daemon (`AgentConfig: None`, no
    /// `hephaestus.toml` at all) still needs an honest default and has no `AgentConfig` to
    /// carry one on.
    #[serde(default)]
    pub default_mode: Option<PermissionMode>,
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
    /// The reasoning-effort levels this model accepts, in the order a picker shows them
    /// (`"none"`, `"low"`, `"medium"`, ...). Empty — the default, and what a table that omits
    /// the key parses to — means the model reports none: no picker is offered and no
    /// `reasoning_effort` field is ever sent on a turn's choice. The names are the model's own
    /// (zero-config discovery reads them from Ollama's `/api/show`, `discovery.rs`); this crate
    /// holds no fixed list. An explicit `hephaestus.toml` is never probed, so its levels come
    /// from this key alone.
    #[serde(default)]
    pub reasoning_efforts: Vec<String>,
    /// The level every request of this profile is sent at when the turn does not choose one.
    /// `None` — the default — sends no field at all, so the model runs at its own default. When
    /// `reasoning_efforts` is non-empty this must be one of them: `cli`'s loader refuses a
    /// file that says otherwise, like the shadowed-key check beside it.
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// The level the endpoint itself says the model uses when no `reasoning_effort` is sent
    /// (Ollama's `thinking.default`), so the model roster can show which level is the default.
    /// Only discovery fills this: it is NOT a TOML key (`serde(skip)`), because a hand-written
    /// file states what it sends in `reasoning_effort` and nothing about the endpoint.
    #[serde(skip)]
    pub reported_effort_default: Option<String>,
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
    // subagents.md §7: `task` is appended LAST, after every unconditional built-in, and only
    // when `cfg.subagents.enabled` — the off path is `catalog()` untouched, which is what keeps
    // every existing session's `Preamble` byte-identical (Global Constraint 17). This is a
    // depth-UNAWARE push: `build_agent_parts` has no session depth to consult (subagents.md
    // §6.1's removal-by-absence enforcement is a later task's work, done where the depth is
    // known).
    let mut tools = catalog();
    if cfg.subagents.enabled {
        tools.push(Box::new(TaskTool));
    }
    Ok((
        vec![provider],
        tools,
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
                // The profile's own default level — what a request is sent at when its turn
                // does not choose one, and `None` (no field sent) when the profile names none.
                // A turn that does choose replaces it afterwards, in the server, through
                // `SessionConfig::choose_reasoning_effort`; a child session never does, so it
                // keeps this.
                reasoning_effort: profile.reasoning_effort.clone(),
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

    /// The T4a brief: `reasoning_efforts` and `reasoning_effort` parse (here through serde, the
    /// way `cli`'s TOML loader reaches them), default to "none reported / send nothing", and
    /// the profile's `reasoning_effort` is what `build_agent_parts` leaves in the session's
    /// `RequestParams` — the level a turn that does not choose one is sent at. A profile that
    /// omits the key sends nothing. `reported_effort_default` is not a file key: a file that
    /// writes it is ignored, and discovery alone fills it.
    #[test]
    fn build_agent_parts_carries_the_profiles_reasoning_effort() {
        let cfg: AgentConfig = serde_json::from_str(
            r#"{
                "provider":{"dialect":"openai","base_url":"http://127.0.0.1:11434","model":"test-model",
                            "reasoning_efforts":["none","low","high"],"reasoning_effort":"low",
                            "reported_effort_default":"high"},
                "models":{
                    "plain":{"dialect":"openai","base_url":"http://127.0.0.1:11434","model":"plain-model"}
                }
            }"#,
        )
        .unwrap();
        assert_eq!(cfg.provider.reasoning_efforts, ["none", "low", "high"]);
        assert_eq!(cfg.provider.reasoning_effort.as_deref(), Some("low"));
        assert_eq!(cfg.provider.reported_effort_default, None);
        assert!(cfg.models["plain"].reasoning_efforts.is_empty());
        assert_eq!(cfg.models["plain"].reasoning_effort, None);

        let cwd = Path::new("/tmp/some-session");
        let (_p, _t, _pol, _a, session) = build_agent_parts(&cfg, cwd, "none").unwrap();
        assert_eq!(session.params.reasoning_effort.as_deref(), Some("low"));
        let (_p, _t, _pol, _a, session) = build_agent_parts(&cfg, cwd, "plain").unwrap();
        assert_eq!(session.params.reasoning_effort, None);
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

    /// subagents-plan.md Task 5, mirroring `toml_without_models_parses_and_resolves`: a TOML
    /// with no `[subagents]` table at all — the v1 file shape, unchanged — parses, and yields
    /// `SubagentConfig::default()`: `enabled: false` (Global Constraint 17), the two numeric
    /// caps at `config.rs`'s `SUBAGENT_MAX_DEPTH` / `SUBAGENT_MAX_CHILDREN_PER_TURN`.
    #[test]
    fn toml_without_subagents_parses_and_disables() {
        let cfg: AgentConfig = toml::from_str(
            "[provider]\n\
             dialect = \"openai\"\n\
             base_url = \"http://127.0.0.1:11434\"\n\
             model = \"test-model\"\n",
        )
        .unwrap();
        assert!(!cfg.subagents.enabled);
        assert_eq!(cfg.subagents.max_depth, crate::config::SUBAGENT_MAX_DEPTH);
        assert_eq!(
            cfg.subagents.max_children_per_turn,
            crate::config::SUBAGENT_MAX_CHILDREN_PER_TURN
        );
    }

    /// An explicit `[subagents]` table overrides each field independently.
    #[test]
    fn subagents_table_overrides_each_field() {
        let cfg: AgentConfig = toml::from_str(
            "[provider]\n\
             dialect = \"openai\"\n\
             base_url = \"http://127.0.0.1:11434\"\n\
             model = \"test-model\"\n\
             \n\
             [subagents]\n\
             enabled = true\n\
             max_depth = 3\n\
             max_children_per_turn = 9\n",
        )
        .unwrap();
        assert!(cfg.subagents.enabled);
        assert_eq!(cfg.subagents.max_depth, 3);
        assert_eq!(cfg.subagents.max_children_per_turn, 9);
    }

    /// The catalog arithmetic, as a delta rather than a literal (subagents-plan.md Task 5,
    /// revised after cross-review 2026-09-01): `build_agent_parts` with the feature OFF returns
    /// a catalog of length N; with it ON, N+1, whose LAST member is named `task` and whose
    /// first N members are the off-catalog unchanged, in order. N is computed from the
    /// feature-off call in this same test body, never hard-coded — today N is 8
    /// (`hephaestus_tools::catalog`'s 8 unconditional built-ins), and it will grow again as
    /// siblings add more, which is the whole reason this is a delta and not a literal.
    #[test]
    fn build_agent_parts_catalog_arithmetic_delta() {
        let cwd = Path::new("/tmp/some-session");

        let cfg_off: AgentConfig = toml::from_str(
            "[provider]\n\
             dialect = \"openai\"\n\
             base_url = \"http://127.0.0.1:11434\"\n\
             model = \"test-model\"\n",
        )
        .unwrap();
        let (_providers, tools_off, _policy, _approver, _session) =
            build_agent_parts(&cfg_off, cwd, "none").unwrap();
        let n = tools_off.len();
        let names_off: Vec<&'static str> = tools_off.iter().map(|t| t.name()).collect();

        let cfg_on: AgentConfig = toml::from_str(
            "[provider]\n\
             dialect = \"openai\"\n\
             base_url = \"http://127.0.0.1:11434\"\n\
             model = \"test-model\"\n\
             \n\
             [subagents]\n\
             enabled = true\n",
        )
        .unwrap();
        let (_providers, tools_on, _policy, _approver, _session) =
            build_agent_parts(&cfg_on, cwd, "none").unwrap();
        let names_on: Vec<&'static str> = tools_on.iter().map(|t| t.name()).collect();

        assert_eq!(tools_on.len(), n + 1, "on-catalog must be exactly N+1");
        assert_eq!(
            &names_on[..n],
            &names_off[..],
            "the first N members of the on-catalog must be the off-catalog, unchanged, in order"
        );
        assert_eq!(
            names_on[n], "task",
            "the last member of the on-catalog must be `task`"
        );
    }
}
