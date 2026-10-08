//! Resolves and loads the effective `AgentConfig` for one run of `hephaestus repl`/`serve`
//! (provider-wiring spec §3.5, plan Task 4): `--config PATH` (or the default `./hephaestus.toml`
//! — project-local, unlike `state::default_db_path`'s db, state-dir §5) is parsed as TOML, then the
//! three `HEPH_OPENAI_*` env vars overlay it field-by-field (env wins over the file, per §3.5's
//! precedence rule: env > file > built-in default). `cli` deserializes straight into
//! `hephaestus_server::AgentConfig` (re-exported from `core`) — this confines the new `toml`
//! dependency to this one crate (§3.7's boundary edit) without teaching `cli` any dialect
//! knowledge of its own; the `Deserialize` impl and its field defaults live entirely on `core`'s
//! `AgentConfig`.
//!
//! When file and env BOTH configure nothing, [`load_or_discover`] falls through to
//! zero-config discovery (`core::discover`, provider-wiring spec §3.9): a running Ollama,
//! then `ANTHROPIC_API_KEY`, then `OPENAI_API_KEY`, merged into one synthesized
//! `AgentConfig`. Explicit beats discovered, always.
//!
//! [`load_mcp`]/[`load_mcp_with_env`] are this file's second, unrelated loader (mcp.md §4.2,
//! mcp-plan.md Task 12): `.mcp.json`'s three scopes, resolved through the `hephaestus-mcp`
//! crate's own `load` — reached ONLY via `hephaestus_server`'s re-export (`McpConfig`,
//! `load_mcp_config`), never a direct dependency (Global Constraint 5: `cli` never names that
//! crate; `crate_source_never_names_the_mcp_crate` in `main.rs`'s own tests is the proof). The
//! one thing `cli` adds on top of that crate's own `load` (which never fails — an unparseable
//! *scope* file just contributes nothing) is the SAME hard stop
//! `load_with_env` already gives a broken `./hephaestus.toml`: a `.mcp.json` that EXISTS but
//! fails to parse is the same class of mistake as a bad `--config`, not a silent "this scope
//! contributes nothing".

use std::path::{Path, PathBuf};

use hephaestus_server::{
    AgentConfig, Dialect, DiscoveredSource, ProviderProfile, Timeouts, Transport, discover,
};

/// Where `load` looks when `--config` is omitted.
const DEFAULT_CONFIG: &str = "./hephaestus.toml";

/// The path [`load`]/[`load_with_env`] actually reads, as a human-facing string — `--config`'s
/// own value verbatim when one was passed, else [`DEFAULT_CONFIG`]. Review fix (Task 9b,
/// auto-mode.md §4.2): `main.rs`'s `[permission] default_mode = "auto"` startup notice needs to
/// NAME the file responsible, and this is the same resolution `load_with_env` itself does one
/// line further down — exposed here rather than duplicated as a second literal in `main.rs`.
pub fn display_path(config_flag: Option<&Path>) -> String {
    config_flag.map_or_else(|| DEFAULT_CONFIG.to_string(), |p| p.display().to_string())
}

const ENV_BASE_URL: &str = "HEPH_OPENAI_BASE_URL";
const ENV_MODEL: &str = "HEPH_OPENAI_MODEL";
const ENV_API_KEY: &str = "HEPH_OPENAI_API_KEY";

/// PROVENANCE: mirrors `crates/providers/tests/live.rs`'s own fallback for an unset
/// `HEPH_OPENAI_MODEL` ("servers differ: llama.cpp ignores the model name entirely") — used
/// only in [`env_only_config`], when env supplies a provider (no file present) but no model, so
/// `load` still returns a usable config instead of failing on a technicality.
const ENV_ONLY_DEFAULT_MODEL: &str = "local-model";

/// Resolves the config file (`config_flag`, else [`DEFAULT_CONFIG`]), parses it as TOML into
/// [`AgentConfig`] when it exists, then overlays the three `HEPH_OPENAI_*` env vars over it —
/// env wins over the file value for `base_url`/`model`/`api_key`, per provider-wiring spec
/// §3.5. Returns `Ok(None)` when NOTHING configures a provider: no file exists AND
/// `HEPH_OPENAI_BASE_URL` is unset — the honest case `main.rs` turns into `Server::new`'s
/// `NoProvidersConfigured` default. Returns `Err` when a file that DOES exist fails to read or
/// parse; most likely this is a `--config` the caller explicitly pointed at, though the default
/// path is treated identically on purpose — a `./hephaestus.toml` that exists but is broken is
/// the same class of mistake as a bad `--config`, and `main.rs` (§3.5) is deliberately built to
/// stop hard on either rather than silently falling back to no provider.
pub fn load(config_flag: Option<&Path>) -> Result<Option<AgentConfig>, String> {
    load_with_env(config_flag, &|key| std::env::var(key).ok())
}

/// [`load`] with the environment injected as a lookup function — the same
/// injectable-`env` pattern as `core`'s `discover` (and its `Clock`), so the full load
/// ladder is testable without mutating process env. `load` is the thin
/// real-environment wrapper.
///
/// **Review item (Task 9d) investigated and left as-is: an unknown key anywhere in this TOML,
/// `[permission]` included, is silently dropped.** `toml::from_str` here carries no
/// `#[serde(deny_unknown_fields)]`, and neither does `AgentConfig` or any of its nested config
/// structs (`ProviderProfile`, `SubagentConfig`, `ConcurrencyConfig`, `PermissionConfig`, all in
/// `core`) — a typo'd `[permision]` or `default_mdoe` parses as an empty/absent table today,
/// exactly as a typo'd `[providre]` or `modle` already does, with no warning anywhere in this
/// module. This is uniform behavior across every table this file loads, not a gap specific to
/// `[permission]`, so singling that one table out for a new warning would be inconsistent with
/// how `load_with_env` treats every other one — the fix, if taken, belongs to `AgentConfig`'s
/// own `Deserialize` derive in `core` (out of this task's file scope:
/// `crates/core/src/policy.rs` only) and should cover the whole struct, not one table.
pub fn load_with_env(
    config_flag: Option<&Path>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<AgentConfig>, String> {
    let path: PathBuf =
        config_flag.map_or_else(|| PathBuf::from(DEFAULT_CONFIG), Path::to_path_buf);

    let mut cfg = if path.exists() {
        let contents = std::fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let parsed: AgentConfig = toml::from_str(&contents)
            .map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
        Some(parsed)
    } else {
        None
    };

    overlay_env(&mut cfg, env);
    if let Some(cfg) = &cfg {
        check_unreachable_profiles(cfg)?;
        check_context_windows(cfg)?;
        check_reasoning_efforts(cfg)?;
    }

    Ok(cfg)
}

/// What the full load ladder produced, and how (provider-wiring spec §3.9): the explicit
/// half's config, or discovery's — plus what discovery has to report either way.
#[derive(Debug)]
pub struct LoadOutcome {
    /// The effective config — `None` only when file, env, AND discovery all came up empty.
    pub config: Option<AgentConfig>,
    /// Discovery's reachable sources, for the `discovered: …` startup lines. Empty when the
    /// config came from file/env (discovery never ran) or when discovery found nothing.
    pub discovered: Vec<DiscoveredSource>,
    /// Discovery warnings (a keyed source whose listing failed) — `main.rs` prints these to
    /// stderr BEFORE any terminal takes over the screen. Empty when discovery never ran.
    pub warnings: Vec<String>,
}

/// The FULL load ladder (provider-wiring spec §3.9): explicit configuration first
/// ([`load_with_env`] — file + `HEPH_OPENAI_*` overlay, spec §3.5), and only when that
/// produces NOTHING, zero-config discovery (`core::discover` over `transport`). Explicit
/// beats discovered — discovery is a fallback, never an override — so a `hephaestus.toml`
/// user sees byte-identical behavior to before discovery existed, including the hard stop
/// on a broken file (`Err` here never falls through to discovery).
///
/// `env` and `transport` are injected for the same reason `core::discover`'s are: the
/// ladder's ordering rules are tested as pure fixture tests below. `main.rs` passes the
/// real environment and `hephaestus_server::discovery_transport()` (the short-timeout probe
/// transport, spec §3.9).
pub fn load_or_discover(
    config_flag: Option<&Path>,
    env: &dyn Fn(&str) -> Option<String>,
    transport: &dyn Transport,
) -> Result<LoadOutcome, String> {
    if let Some(cfg) = load_with_env(config_flag, env)? {
        return Ok(LoadOutcome {
            config: Some(cfg),
            discovered: Vec::new(),
            warnings: Vec::new(),
        });
    }
    let discovery = discover(env, transport);
    Ok(LoadOutcome {
        config: discovery.config,
        discovered: discovery.sources,
        warnings: discovery.warnings,
    })
}

/// Loads `.mcp.json` across all three scopes (mcp.md §4.2), the real-environment wrapper over
/// [`load_mcp_with_env`] — the same `load`/`load_with_env` split this file already uses for
/// [`load`]/[`load_with_env`] above.
pub fn load_mcp(
    cwd: &Path,
    state_dir: &Path,
    flag: Option<&Path>,
) -> Result<hephaestus_server::McpConfig, String> {
    load_mcp_with_env(cwd, state_dir, flag, &|key| std::env::var(key).ok())
}

/// [`load_mcp`] with the environment injected — mirrors [`load_with_env`]'s own reason (testable
/// without mutating process env) and is the seam `${VAR}`/`${VAR:-default}` interpolation
/// (mcp.md §4.4) reads through, unchanged from `hephaestus-mcp`'s own `load`.
///
/// Checks all three scope files for a hard parse failure BEFORE calling
/// `hephaestus_server::load_mcp_config` (this module's own doc: that function silently treats an
/// unparseable scope as empty, which is right for "a server entry is
/// malformed" — §4.4's "an unset variable fails only its own server" — but wrong for "the whole
/// file is not JSON", the same class of mistake `load_with_env` already stops hard on for a
/// broken `./hephaestus.toml`). A MISSING file at any scope is never an error (mcp.md §4.2); only
/// an EXISTING-but-unparseable one is.
pub fn load_mcp_with_env(
    cwd: &Path,
    state_dir: &Path,
    flag: Option<&Path>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<hephaestus_server::McpConfig, String> {
    // The check itself lives with the loader (`hephaestus_server::check_mcp_scope_parses`, from
    // `hephaestus-mcp`'s `check_scope_parses`) so startup and the daemon's live reload
    // (docs/design/mcp.md §14) make one check, not two that could drift: a missing file is fine, an
    // EXISTING file that cannot be read or is not a JSON object is a hard stop here — and, at
    // reload, a refusal to replace a working config. Deliberately shallow: only the top-level shape,
    // never individual server entries (a malformed entry is `resolve`'s job and becomes one
    // server's `McpStatus::Disabled`, mcp.md §4.4).
    hephaestus_server::check_mcp_scope_parses(&state_dir.join("mcp.json"))?;
    hephaestus_server::check_mcp_scope_parses(&cwd.join(".mcp.json"))?;
    if let Some(flag) = flag {
        hephaestus_server::check_mcp_scope_parses(flag)?;
    }
    Ok(hephaestus_server::load_mcp_config(
        cwd, state_dir, flag, env,
    ))
}

/// The literal env value that disables hooks entirely (hooks-plan.md Global Constraint 20;
/// hooks.md §5.5). Scrubbed into every hook child's own environment too, so a hook that shells
/// out to `hephaestus` cannot recurse — jcode's recursion guard, honored at the OUTERMOST point
/// this loader has: set, [`load_hooks_with_env`] returns an empty config without ever calling
/// `hephaestus_server::load_hooks_config`, so a recursed invocation does zero IO on this file,
/// not merely "loads it and ignores it."
const HOOKS_DISABLED_ENV: &str = "HEPH_HOOKS_DISABLED";

/// Loads `$HEPH_STATE_DIR/hooks.json` (hooks.md §5.1 — user scope only, one fixed path, no
/// `--flag`), the real-environment wrapper over [`load_hooks_with_env`] — the same `load`/
/// `load_with_env` split this file already uses for [`load`]/[`load_with_env`] and
/// [`load_mcp`]/[`load_mcp_with_env`] above.
pub fn load_hooks(
    state_dir: &Path,
) -> Result<(hephaestus_server::HookConfig, Vec<String>), String> {
    load_hooks_with_env(state_dir, &|key| std::env::var(key).ok())
}

/// [`load_hooks`] with the environment injected — mirrors [`load_with_env`]'s own reason
/// (testable without mutating process env). Reaches `hephaestus-hooks`' own `load` ONLY through
/// `hephaestus_server::load_hooks_config`'s re-export (hooks-plan.md Global Constraint 5: `cli`
/// never names the hooks crate directly — `crate_source_never_names_the_hooks_crate` in
/// `main.rs`'s own tests is the proof, mirroring mcp-plan.md Constraint 5's identical rule for
/// `hephaestus-mcp`).
///
/// `hephaestus-hooks`' own `load` ALREADY hard-stops on an unparseable `hooks.json` and is
/// already silent on a missing one (that function's own doc) — unlike `.mcp.json`'s loader, which
/// `hephaestus_server::check_mcp_scope_parses` has to backstop, there is no separate lenient
/// inner layer here for this function to be strict on top of, so this is a thin wrapper: the
/// recursion guard, then a direct call.
pub fn load_hooks_with_env(
    state_dir: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<(hephaestus_server::HookConfig, Vec<String>), String> {
    if env(HOOKS_DISABLED_ENV).as_deref() == Some("1") {
        return Ok((hephaestus_server::HookConfig::empty(), Vec::new()));
    }
    hephaestus_server::load_hooks_config(&state_dir.join("hooks.json"))
}

/// Fails loud on a `[models.<name>]` key that resolution can never reach (provider-wiring
/// spec §3.8): the resolution order tries the default profile's own tag (and the `"none"`
/// alias) BEFORE named keys, so a key equal to either names a profile that neither `/model`
/// nor a resumed session can ever select. A silently dead config row is the class of mistake
/// this loader already stops hard on (a broken file, §3.5) — same treatment here. Checked
/// AFTER the env overlay because `HEPH_OPENAI_MODEL` can rewrite the default's tag into the
/// collision.
fn check_unreachable_profiles(cfg: &AgentConfig) -> Result<(), String> {
    for key in cfg.models.keys() {
        if key == &cfg.provider.model || key == "none" || key.is_empty() {
            return Err(format!(
                "[models.{key}] is unreachable: \"{key}\" resolves to the default [provider] \
                 profile first (provider-wiring spec §3.8) — rename the table or change the \
                 default's model tag"
            ));
        }
    }
    Ok(())
}

/// Fails loud on a `context_window` of `0`, on the default `[provider]` profile or any
/// `[models.<name>]` table (compaction.md §2.3, Amendment 7): `0` can never describe a real
/// model's window, and admitting it as `Some(0)` would arm the preventive compaction trigger
/// on every single step rather than leaving it honestly disabled (`None`) — both directions of
/// a wrong window are harmful (`SessionConfig::context_window`'s own doc), and `0` is
/// unambiguously wrong rather than merely unverified, so it is rejected the same way a broken
/// file or an unreachable `[models.*]` key is: a hard stop, not a silent clamp or a fallback to
/// `None`. Checked after the env overlay for the same reason `check_unreachable_profiles` is —
/// consistency, though no env var currently touches `context_window`.
fn check_context_windows(cfg: &AgentConfig) -> Result<(), String> {
    if cfg.provider.context_window == Some(0) {
        return Err(
            "[provider].context_window must be a positive number of tokens, got 0".to_string(),
        );
    }
    for (key, profile) in &cfg.models {
        if profile.context_window == Some(0) {
            return Err(format!(
                "[models.{key}].context_window must be a positive number of tokens, got 0"
            ));
        }
    }
    Ok(())
}

/// Fails loud on a `reasoning_effort` that is not one of the same profile's own non-empty
/// `reasoning_efforts`, on the default `[provider]` profile or any `[models.<name>]` table (the
/// T4a brief): the file says the model accepts exactly those levels and then asks every turn to
/// be sent at one it does not, so the endpoint would silently fall back to the model's default
/// (Ollama's documented behaviour for an unknown name) and the setting would do nothing. Same
/// hard-stop treatment as a shadowed `[models.*]` key or a zero `context_window`, and checked
/// at the same point. A `reasoning_effort` beside an EMPTY `reasoning_efforts` is accepted: the
/// file lists no levels, so there is nothing for it to disagree with.
fn check_reasoning_efforts(cfg: &AgentConfig) -> Result<(), String> {
    fn check(table: &str, profile: &ProviderProfile) -> Result<(), String> {
        let Some(effort) = &profile.reasoning_effort else {
            return Ok(());
        };
        if profile.reasoning_efforts.is_empty() || profile.reasoning_efforts.contains(effort) {
            return Ok(());
        }
        Err(format!(
            "{table}.reasoning_effort is {effort:?}, which is not one of {table}.reasoning_efforts \
             ({}) — name one of those levels, or add it to the list",
            profile.reasoning_efforts.join(", ")
        ))
    }
    check("[provider]", &cfg.provider)?;
    for (key, profile) in &cfg.models {
        check(&format!("[models.{key}]"), profile)?;
    }
    Ok(())
}

/// Applies env > file precedence in place. An existing config (from a parsed file) gets its
/// `base_url`/`model`/`api_key` overwritten by whichever of the three vars are set and
/// non-empty.
///
/// The overlay touches the DEFAULT profile (`cfg.provider`) ONLY — named `[models.*]`
/// profiles come from the file verbatim (provider-wiring spec §3 (amended 2026-08-21)): the
/// three vars are singular (`HEPH_OPENAI_BASE_URL`, not `HEPH_OPENAI_<NAME>_BASE_URL`), so
/// spraying them across every named profile would silently point alternatives at the wrong
/// endpoint; a named profile that needs a secret puts it in the file.
///
/// A missing config (no file) is synthesized from env alone via
/// [`env_only_config`] if and only if `HEPH_OPENAI_BASE_URL` is set — env supplying only a
/// model or a key with no base URL isn't enough to name an endpoint, so `cfg` stays `None` in
/// that case.
fn overlay_env(cfg: &mut Option<AgentConfig>, env: &dyn Fn(&str) -> Option<String>) {
    let base_url = non_empty_env(env, ENV_BASE_URL);
    let model = non_empty_env(env, ENV_MODEL);
    let api_key = non_empty_env(env, ENV_API_KEY);

    match cfg {
        Some(existing) => {
            if let Some(base_url) = base_url {
                existing.provider.base_url = base_url;
            }
            if let Some(model) = model {
                existing.provider.model = model;
            }
            if let Some(api_key) = api_key {
                existing.provider.api_key = api_key;
            }
        }
        None => {
            if let Some(base_url) = base_url {
                *cfg = Some(env_only_config(base_url, model, api_key));
            }
        }
    }
}

/// Reads `key` through the injected lookup, treating an empty string the same as unset — an
/// env var exported but blanked (e.g. `HEPH_OPENAI_API_KEY=`) should not overwrite a real
/// file value with emptiness.
fn non_empty_env(env: &dyn Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    env(key).filter(|v| !v.is_empty())
}

/// Builds a bare [`AgentConfig`] from env alone, for the file-absent-but-env-present case
/// (`HEPH_OPENAI_BASE_URL` is set, no file exists). Dialect defaults to [`Dialect::Openai`] —
/// the three env vars are named for that dialect specifically (there is no `HEPH_ANTHROPIC_*`
/// set to route through); `model` falls back to [`ENV_ONLY_DEFAULT_MODEL`] when
/// `HEPH_OPENAI_MODEL` is unset. `max_output_tokens` and `timeouts` take the same values
/// `core`'s own `Deserialize` defaults would produce for an equivalent file — duplicated here
/// rather than imported, because those default functions are private to `core` and `cli`
/// cannot depend on `core` directly (boundary map, `scripts/check_boundaries.py`).
fn env_only_config(
    base_url: String,
    model: Option<String>,
    api_key: Option<String>,
) -> AgentConfig {
    AgentConfig {
        provider: ProviderProfile {
            dialect: Dialect::Openai,
            base_url,
            model: model.unwrap_or_else(|| ENV_ONLY_DEFAULT_MODEL.to_string()),
            api_key: api_key.unwrap_or_default(),
            max_output_tokens: 4_096,
            temperature: None,
            top_p: None,
            stop_sequences: Vec::new(),
            // Env alone names an endpoint and a model tag, never a context window — same
            // "never invent one" discipline as `discovery::profile_for` (compaction-plan.md
            // Task 10, Constraint 9/§12 Q1).
            context_window: None,
            reasoning_efforts: Vec::new(),
            reasoning_effort: None,
            reported_effort_default: None,
        },
        // Env alone can only name ONE endpoint; named profiles exist only in a file.
        models: std::collections::BTreeMap::new(),
        timeouts: Timeouts::default(),
        // Env alone names no `[subagents]` table — same "never invent config that wasn't
        // written" discipline as `context_window: None` above. `Default::default()` rather
        // than naming `SubagentConfig` directly: `hephaestus_server` does not re-export it
        // (only `AgentConfig` itself, `core`'s boundary — `cli` may not depend on `core`
        // directly, `scripts/check_boundaries.py`'s `ALLOWED` map), and the field's type is
        // inferred from `AgentConfig`'s own definition, so none is needed here. Its value
        // is `enabled: false` (core `ingredients.rs`), identical to a file with no
        // `[subagents]` table at all (`#[serde(default)]`).
        subagents: Default::default(),
        // concurrent-turns-plan.md Task 9: env alone names no `[concurrency]` table either —
        // the identical "never invent config that wasn't written" discipline as `subagents`
        // just above. `Default::default()` for the same boundary reason (`ConcurrencyConfig`
        // is not re-exported by `hephaestus_server` either); its value is `max_turns: 8`
        // (`hephaestus_core::config::CONCURRENCY_MAX_TURNS`), identical to a file with no
        // `[concurrency]` table at all.
        concurrency: Default::default(),
        // auto-mode-plan.md Task 13: env alone names no `[permission]` table either — same
        // discipline, same boundary reason (`PermissionConfig` is not re-exported by
        // `hephaestus_server` either); its value is `default_mode: None`, identical to a file
        // with no `[permission]` table at all.
        permission: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    //! Ladder-ordering tests (provider-wiring spec §3.9): pure fixture tests — env is the
    //! injected lookup and the network is a fake `Transport`, so unlike `tests/config.rs`
    //! (which exercises the REAL-env `load` wrapper and needs its `unsafe` `EnvGuard`),
    //! nothing here touches process state beyond a temp file.

    use super::*;
    use hephaestus_server::ProviderError;

    /// Ollama's ACTUAL response, captured live 2026-08-21 (the fixture `providers::catalog`
    /// and `core::discovery` also pin).
    const OLLAMA_FIXTURE: &str = r#"{"object":"list","data":[{"id":"qwen3.8:27b-mlx","object":"model","created":1786765057,"owned_by":"library"}]}"#;

    /// Serves the Ollama fixture for the Ollama listing URL, refuses everything else.
    struct OllamaOnly;

    impl Transport for OllamaOnly {
        fn post_sse(
            &self,
            _url: &str,
            _headers: &[(&str, String)],
            _body: &[u8],
            _provider: &str,
        ) -> Result<Box<dyn std::io::BufRead + Send>, ProviderError> {
            panic!("the load ladder must never POST");
        }

        fn get_json(
            &self,
            url: &str,
            _headers: &[(&str, String)],
            provider: &str,
        ) -> Result<String, ProviderError> {
            if url == "http://127.0.0.1:11434/v1/models" {
                Ok(OLLAMA_FIXTURE.to_string())
            } else {
                Err(ProviderError {
                    class: hephaestus_events::ErrorClass::Transport,
                    provider: provider.to_string(),
                    message: "connection refused".to_string(),
                    status: None,
                    retry_after_ms: None,
                })
            }
        }
    }

    /// Panics on ANY network use — proves the explicit half of the ladder never probes.
    struct MustNotProbe;

    impl Transport for MustNotProbe {
        fn post_sse(
            &self,
            _url: &str,
            _headers: &[(&str, String)],
            _body: &[u8],
            _provider: &str,
        ) -> Result<Box<dyn std::io::BufRead + Send>, ProviderError> {
            panic!("explicit config present — the ladder must not touch the network");
        }

        fn get_json(
            &self,
            _url: &str,
            _headers: &[(&str, String)],
            _provider: &str,
        ) -> Result<String, ProviderError> {
            panic!("explicit config present — the ladder must not touch the network");
        }
    }

    fn no_env(_key: &str) -> Option<String> {
        None
    }

    fn temp_toml(label: &str, contents: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "hephaestus-cli-ladder-test-{label}-{}.toml",
            std::process::id()
        ));
        std::fs::write(&path, contents).expect("write temp config file");
        path
    }

    /// FILE WINS OVER DISCOVERY: with a config file present, discovery never runs — the
    /// `MustNotProbe` transport panics on any network call, so passing is the proof — and
    /// the outcome reports no discovered sources.
    #[test]
    fn file_wins_over_discovery() {
        let path = temp_toml(
            "file-wins",
            "[provider]\n\
             dialect = \"openai\"\n\
             base_url = \"http://file-base:1234\"\n\
             model = \"file-model\"\n",
        );

        let outcome = load_or_discover(Some(&path), &no_env, &MustNotProbe).unwrap();
        let cfg = outcome.config.expect("the file configured a provider");
        assert_eq!(cfg.provider.base_url, "http://file-base:1234");
        assert_eq!(cfg.provider.model, "file-model");
        assert!(outcome.discovered.is_empty(), "discovery never ran");
        assert!(outcome.warnings.is_empty());

        let _ = std::fs::remove_file(&path);
    }

    /// ENV WINS OVER DISCOVERY too: `HEPH_OPENAI_BASE_URL` alone (no file) is explicit
    /// configuration, so the ladder stops before the probe — same panic-transport proof.
    #[test]
    fn env_wins_over_discovery() {
        let missing = std::env::temp_dir().join("hephaestus-cli-ladder-test-nonexistent.toml");
        let env = |key: &str| (key == ENV_BASE_URL).then(|| "http://env-base:5678".to_string());

        let outcome = load_or_discover(Some(&missing), &env, &MustNotProbe).unwrap();
        let cfg = outcome.config.expect("env configured a provider");
        assert_eq!(cfg.provider.base_url, "http://env-base:5678");
        assert!(outcome.discovered.is_empty(), "discovery never ran");
    }

    /// DISCOVERY FIRES ONLY WHEN FILE AND ENV ARE BOTH ABSENT — and then the synthesized
    /// config plus the per-source report come back through the same outcome.
    #[test]
    fn discovery_fires_only_when_file_and_env_absent() {
        let missing = std::env::temp_dir().join("hephaestus-cli-ladder-test-nonexistent2.toml");

        let outcome = load_or_discover(Some(&missing), &no_env, &OllamaOnly).unwrap();
        let cfg = outcome.config.expect("discovery found ollama");
        assert_eq!(cfg.provider.model, "qwen3.8:27b-mlx");
        assert_eq!(cfg.provider.base_url, "http://127.0.0.1:11434");
        assert_eq!(outcome.discovered.len(), 1);
        assert_eq!(outcome.discovered[0].name, "ollama");
        assert_eq!(outcome.discovered[0].host, "127.0.0.1:11434");
        assert_eq!(outcome.discovered[0].model_count, 1);
    }

    /// A BROKEN file is still a hard stop (spec §3.5) — it must NOT fall through to
    /// discovery and silently mask the user's mistake with a discovered provider.
    #[test]
    fn broken_file_is_err_not_discovery() {
        let path = temp_toml("broken", "this is not [ valid toml");

        let err = load_or_discover(Some(&path), &no_env, &OllamaOnly).unwrap_err();
        assert!(err.contains("failed to parse"), "{err}");

        let _ = std::fs::remove_file(&path);
    }

    // ---- `load_mcp`/`load_mcp_with_env` (mcp-plan.md Task 12) -----------------------------

    /// A fresh, collision-free temp directory for one test's `cwd`/`state_dir` stand-in — same
    /// `std::process::id()`-plus-label uniqueness convention as [`temp_toml`] above, applied to
    /// a directory instead of a single file (`.mcp.json` needs to sit alongside whatever else
    /// might live in "the project directory", not be a bare path of its own).
    fn temp_mcp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hephaestus-cli-mcp-test-{label}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp mcp test dir");
        dir
    }

    fn write_json(dir: &Path, name: &str, contents: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, contents).expect("write temp json file");
        path
    }

    /// Absent at every one of the three scopes: silent, never an error, and the resolved
    /// `Config.servers` is empty (mcp.md §4.2's own "absent at every scope means no MCP, and
    /// `McpStatus::NotConfigured`, never an error" — `servers.is_empty()` is that case, per
    /// `Config`'s own doc).
    #[test]
    fn load_mcp_missing_everywhere_is_silent_and_empty() {
        let cwd = temp_mcp_dir("missing-cwd");
        let state = temp_mcp_dir("missing-state");

        let cfg = load_mcp_with_env(&cwd, &state, None, &no_env)
            .expect("absent scopes at every level must not be an error");
        assert!(cfg.servers.is_empty(), "{:?}", cfg.servers.keys());

        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&state);
    }

    /// A well-formed project-scope `.mcp.json` loads normally — proof this crate's wrapper adds
    /// nothing on the happy path (whole-replacement, transport inference, interpolation are all
    /// `hephaestus-mcp`'s own `load`, already tested there).
    #[test]
    fn load_mcp_well_formed_project_scope_loads() {
        let cwd = temp_mcp_dir("well-formed-cwd");
        let state = temp_mcp_dir("well-formed-state");
        write_json(
            &cwd,
            ".mcp.json",
            r#"{"mcpServers": {"fetch": {"command": "uvx", "args": ["mcp-server-fetch"]}}}"#,
        );

        let cfg =
            load_mcp_with_env(&cwd, &state, None, &no_env).expect("a well-formed file must load");
        assert_eq!(cfg.servers.len(), 1);
        assert!(cfg.servers.get("fetch").expect("present").is_ok());

        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&state);
    }

    /// A `.mcp.json` that EXISTS but is not valid JSON at all STOPS HARD (Task 12) — the same
    /// class of mistake `broken_file_is_err_not_discovery` above already stops hard on for a
    /// broken `./hephaestus.toml`, and unlike `hephaestus-mcp`'s own `load`, which would
    /// silently treat this as "the project scope contributes nothing" (its own `read_scope`
    /// doc).
    #[test]
    fn load_mcp_broken_project_scope_stops_hard() {
        let cwd = temp_mcp_dir("broken-project-cwd");
        let state = temp_mcp_dir("broken-project-state");
        write_json(&cwd, ".mcp.json", "this is not { valid json at all");

        let err = load_mcp_with_env(&cwd, &state, None, &no_env)
            .expect_err("a broken .mcp.json must be Err, not silently empty");
        assert!(err.contains(".mcp.json"), "{err}");
        assert!(err.contains("failed to parse"), "{err}");

        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&state);
    }

    /// The user-scope twin of the test above — `$HEPH_STATE_DIR/mcp.json`, broken, also stops
    /// hard, naming that file specifically (not the project scope).
    #[test]
    fn load_mcp_broken_state_scope_stops_hard() {
        let cwd = temp_mcp_dir("broken-state-cwd");
        let state = temp_mcp_dir("broken-state-state");
        write_json(&state, "mcp.json", "{ this is also not valid json");

        let err = load_mcp_with_env(&cwd, &state, None, &no_env)
            .expect_err("a broken user-scope mcp.json must be Err");
        assert!(err.contains("mcp.json"), "{err}");

        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&state);
    }

    /// The `--mcp-config PATH` flag scope's own twin: valid JSON, but not an object at the top
    /// level (`["not", "an", "object"]`) — `RawFile` could never deserialize from this either,
    /// so it is the same class of mistake as the syntax-broken cases above, not a per-server
    /// one.
    #[test]
    fn load_mcp_broken_flag_scope_stops_hard() {
        let cwd = temp_mcp_dir("broken-flag-cwd");
        let state = temp_mcp_dir("broken-flag-state");
        let flag_path = write_json(&cwd, "custom.mcp.json", "[not, an, object]");

        let err = load_mcp_with_env(&cwd, &state, Some(&flag_path), &no_env)
            .expect_err("a --mcp-config file that is not a JSON object must be Err");
        assert!(err.contains("custom.mcp.json"), "{err}");

        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&state);
    }

    /// An unset `${VAR}` disables only that server, naming the variable (mcp.md §4.4) — the
    /// exact fixture shape `main.rs`'s own startup-line test reads through `load_mcp_with_env`
    /// again, one layer up.
    #[test]
    fn load_mcp_unset_var_disables_only_that_server() {
        let cwd = temp_mcp_dir("unset-var-cwd");
        let state = temp_mcp_dir("unset-var-state");
        write_json(
            &cwd,
            ".mcp.json",
            r#"{"mcpServers": {
                "linear": {"command": "run", "args": ["${LINEAR_TOKEN}"]},
                "fine": {"command": "ok"}
            }}"#,
        );

        let cfg = load_mcp_with_env(&cwd, &state, None, &no_env)
            .expect("the file itself is well-formed — only one server is disabled");
        match cfg.servers.get("linear").expect("present") {
            Err(hephaestus_events::McpStatus::Disabled { reason }) => {
                assert!(reason.contains("LINEAR_TOKEN"), "{reason}");
            }
            other => panic!("expected Disabled, got {other:?}"),
        }
        assert!(cfg.servers.get("fine").expect("present").is_ok());

        let _ = std::fs::remove_dir_all(&cwd);
        let _ = std::fs::remove_dir_all(&state);
    }

    // -- `display_path` (Task 9b review fix) -----------------------------------------------

    /// No `--config` flag: the default `./hephaestus.toml` — `load_with_env`'s own resolution,
    /// restated as a display string rather than a `PathBuf` it then reads.
    #[test]
    fn display_path_defaults_when_no_flag() {
        assert_eq!(display_path(None), "./hephaestus.toml");
    }

    /// A `--config` flag's own value is echoed verbatim, not re-resolved against
    /// `DEFAULT_CONFIG` — the same "explicit beats discovered" precedence this module's doc
    /// states for the config it loads, restated here for the path it names.
    #[test]
    fn display_path_echoes_the_flag_verbatim() {
        assert_eq!(
            display_path(Some(Path::new("/etc/hephaestus/prod.toml"))),
            "/etc/hephaestus/prod.toml"
        );
    }
}
