//! Resolves and loads the effective `AgentConfig` for one run of `hephaestus repl`/`serve`
//! (provider-wiring spec §3.5, plan Task 4): `--config PATH` (or the default `./hephaestus.toml`
//! — the TOML sibling of `main.rs`'s `DEFAULT_DB`, `./hephaestus.db`) is parsed as TOML, then the
//! three `HEPH_OPENAI_*` env vars overlay it field-by-field (env wins over the file, per §3.5's
//! precedence rule: env > file > built-in default). `cli` deserializes straight into
//! `hephaestus_server::AgentConfig` (re-exported from `core`) — this confines the new `toml`
//! dependency to this one crate (§3.7's boundary edit) without teaching `cli` any dialect
//! knowledge of its own; the `Deserialize` impl and its field defaults live entirely on `core`'s
//! `AgentConfig`.

use std::path::{Path, PathBuf};

use hephaestus_server::{AgentConfig, Dialect, ProviderProfile, Timeouts};

/// Where `load` looks when `--config` is omitted.
const DEFAULT_CONFIG: &str = "./hephaestus.toml";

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

    overlay_env(&mut cfg);
    if let Some(cfg) = &cfg {
        check_unreachable_profiles(cfg)?;
    }

    Ok(cfg)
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
fn overlay_env(cfg: &mut Option<AgentConfig>) {
    let base_url = non_empty_env(ENV_BASE_URL);
    let model = non_empty_env(ENV_MODEL);
    let api_key = non_empty_env(ENV_API_KEY);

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

/// Reads `key`, treating an empty string the same as unset — an env var exported but blanked
/// (e.g. `HEPH_OPENAI_API_KEY=`) should not overwrite a real file value with emptiness.
fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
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
        },
        // Env alone can only name ONE endpoint; named profiles exist only in a file.
        models: std::collections::BTreeMap::new(),
        timeouts: Timeouts::default(),
    }
}
