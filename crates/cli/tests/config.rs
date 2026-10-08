//! `config::load` tests (provider-wiring plan Task 4, tests 1-4): file resolution, TOML
//! parsing, env-overlay precedence, and the malformed-file error path.
//!
//! A separate integration test file (not a `#[cfg(test)]` module inside the crate) deliberately
//! — `crates/cli/src/lib.rs` carries `#![forbid(unsafe_code)]`, and mutating process env in
//! Rust 2024 requires `unsafe` blocks (`std::env::set_var`/`remove_var`). This file is its own
//! crate with no such attribute, so it can hold that `unsafe` locally instead of relaxing the
//! library's blanket forbid.
//!
//! `config_flag_parsed_from_argv` (test 5) is NOT here: it exercises `main.rs`'s private
//! `config_path` argv scan, which only a unit test inside `main.rs` itself can reach (there is
//! no existing precedent test for its `db_path` twin to mirror either — see `main.rs`'s own
//! `#[cfg(test)]` module).

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hephaestus_cli::config;

const ENV_BASE_URL: &str = "HEPH_OPENAI_BASE_URL";
const ENV_MODEL: &str = "HEPH_OPENAI_MODEL";
const ENV_API_KEY: &str = "HEPH_OPENAI_API_KEY";
const ENV_VARS: [&str; 3] = [ENV_BASE_URL, ENV_MODEL, ENV_API_KEY];

/// Serializes every test in this file that reads or mutates the `HEPH_OPENAI_*` vars — process
/// env is global state (matches `crates/providers/tests/live.rs`'s own treatment of it), so
/// `cargo test`'s default parallel execution would otherwise race `set_var`/`remove_var` across
/// threads within this binary. Held for the guard's whole lifetime, and clears the three vars
/// up front so a test asserting "no env" isn't at the mercy of whatever the outer process
/// happened to export; restores whatever was there (not just clears it) on drop.
struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<String>)>,
}

static ENV_LOCK: Mutex<()> = Mutex::new(());

impl EnvGuard {
    fn acquire() -> Self {
        let lock = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let saved = ENV_VARS
            .iter()
            .map(|&k| (k, std::env::var(k).ok()))
            .collect();
        for &k in &ENV_VARS {
            // SAFETY: `lock` above is held for the rest of this scope (moved into the guard
            // below), so no other test in this binary can read or write these vars
            // concurrently with this call.
            unsafe { std::env::remove_var(k) };
        }
        EnvGuard { _lock: lock, saved }
    }

    fn set(&self, key: &str, value: &str) {
        // SAFETY: only reachable while `self._lock` is held.
        unsafe { std::env::set_var(key, value) };
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            // SAFETY: `self._lock` is still held at this point (dropped after this body runs).
            match v {
                Some(v) => unsafe { std::env::set_var(k, v) },
                None => unsafe { std::env::remove_var(k) },
            }
        }
    }
}

/// A path under the system temp dir that nothing has created yet — unique per call so
/// concurrent tests (across files; this file's own tests are serialized by `EnvGuard`) never
/// collide.
fn unique_temp_path(label: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is before the Unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "hephaestus-cli-config-test-{label}-{}-{now_ns}-{n}.toml",
        std::process::id()
    ))
}

fn write_temp_toml(label: &str, contents: &str) -> PathBuf {
    let path = unique_temp_path(label);
    std::fs::write(&path, contents).expect("write temp config file");
    path
}

#[test]
fn load_missing_file_no_env_is_none() {
    let _env = EnvGuard::acquire();
    let path = unique_temp_path("missing"); // never written

    let result = config::load(Some(&path)).expect("a missing file is not an error");

    assert!(
        result.is_none(),
        "no file and no env should configure no provider"
    );
}

#[test]
fn load_parses_file() {
    let _env = EnvGuard::acquire();
    let path = write_temp_toml(
        "parses",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:11434\"\n\
         model = \"qwen3.8:27b-mlx\"\n",
    );

    let cfg = config::load(Some(&path))
        .expect("a well-formed file should load")
        .expect("an existing, well-formed file should produce Some(cfg)");

    assert_eq!(cfg.provider.base_url, "http://127.0.0.1:11434");
    assert_eq!(cfg.provider.model, "qwen3.8:27b-mlx");

    let _ = std::fs::remove_file(&path);
}

#[test]
fn env_overlays_file() {
    let env = EnvGuard::acquire();
    let path = write_temp_toml(
        "overlay",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://file-base-url:1111\"\n\
         model = \"file-model\"\n",
    );
    env.set(ENV_BASE_URL, "http://env-base-url:2222");
    env.set(ENV_MODEL, "env-model");
    env.set(ENV_API_KEY, "env-secret");

    let cfg = config::load(Some(&path))
        .expect("load should succeed")
        .expect("file exists -- should be Some");

    assert_eq!(
        cfg.provider.base_url, "http://env-base-url:2222",
        "HEPH_OPENAI_BASE_URL should win over the file's base_url"
    );
    assert_eq!(
        cfg.provider.model, "env-model",
        "HEPH_OPENAI_MODEL should win over the file's model"
    );
    assert_eq!(
        cfg.provider.api_key, "env-secret",
        "HEPH_OPENAI_API_KEY should win (the file didn't set one at all)"
    );

    let _ = std::fs::remove_file(&path);
}

/// A `[models.<name>]` table parses into `AgentConfig::models` alongside the default
/// `[provider]` (provider-wiring spec §3 (amended 2026-08-21)).
#[test]
fn load_parses_named_model_profiles() {
    let _env = EnvGuard::acquire();
    let path = write_temp_toml(
        "named-models",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:11434\"\n\
         model = \"qwen3.8:27b-mlx\"\n\
         \n\
         [models.gpt]\n\
         dialect = \"openai\"\n\
         base_url = \"https://api.openai.com\"\n\
         model = \"gpt-5.2\"\n",
    );

    let cfg = config::load(Some(&path))
        .expect("a well-formed file should load")
        .expect("an existing, well-formed file should produce Some(cfg)");

    assert_eq!(cfg.provider.model, "qwen3.8:27b-mlx");
    assert_eq!(cfg.models.len(), 1);
    let gpt = cfg
        .models
        .get("gpt")
        .expect("[models.gpt] should be present");
    assert_eq!(gpt.base_url, "https://api.openai.com");
    assert_eq!(gpt.model, "gpt-5.2");

    let _ = std::fs::remove_file(&path);
}

/// A `[models.<name>]` key that resolution can never reach — one equal to the default
/// profile's own model tag — is a hard load error, not a silently dead config row
/// (provider-wiring spec §3.8; same stop-hard treatment as a broken file, §3.5).
#[test]
fn load_rejects_a_models_key_shadowed_by_the_default_tag() {
    let _env = EnvGuard::acquire();
    let path = write_temp_toml(
        "shadowed-models-key",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:11434\"\n\
         model = \"qwen3.8:27b-mlx\"\n\
         \n\
         [models.\"qwen3.8:27b-mlx\"]\n\
         dialect = \"openai\"\n\
         base_url = \"https://elsewhere.example\"\n\
         model = \"other-tag\"\n",
    );

    let err = config::load(Some(&path)).expect_err("a shadowed [models.*] key must fail loud");
    assert!(
        err.contains("unreachable") && err.contains("qwen3.8:27b-mlx"),
        "the error should name the dead key and say why: {err}"
    );

    let _ = std::fs::remove_file(&path);
}

/// The `HEPH_OPENAI_*` overlay touches the DEFAULT profile only — named `[models.*]`
/// profiles come from the file verbatim (`overlay_env`'s doc; provider-wiring spec §3
/// (amended 2026-08-21)).
#[test]
fn env_overlays_default_profile_only() {
    let env = EnvGuard::acquire();
    let path = write_temp_toml(
        "overlay-default-only",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://file-base-url:1111\"\n\
         model = \"file-model\"\n\
         \n\
         [models.gpt]\n\
         dialect = \"openai\"\n\
         base_url = \"https://api.openai.com\"\n\
         model = \"gpt-5.2\"\n\
         api_key = \"file-key\"\n",
    );
    env.set(ENV_BASE_URL, "http://env-base-url:2222");
    env.set(ENV_MODEL, "env-model");
    env.set(ENV_API_KEY, "env-secret");

    let cfg = config::load(Some(&path))
        .expect("load should succeed")
        .expect("file exists -- should be Some");

    assert_eq!(cfg.provider.base_url, "http://env-base-url:2222");
    assert_eq!(cfg.provider.model, "env-model");
    assert_eq!(cfg.provider.api_key, "env-secret");

    let gpt = cfg
        .models
        .get("gpt")
        .expect("[models.gpt] should survive the overlay");
    assert_eq!(
        gpt.base_url, "https://api.openai.com",
        "named base_url untouched by env"
    );
    assert_eq!(gpt.model, "gpt-5.2", "named model untouched by env");
    assert_eq!(gpt.api_key, "file-key", "named api_key untouched by env");

    let _ = std::fs::remove_file(&path);
}

/// compaction-plan.md Task 10: `[provider].context_window` parses straight through `load`,
/// same as every other `ProviderProfile` field.
#[test]
fn load_parses_context_window() {
    let _env = EnvGuard::acquire();
    let path = write_temp_toml(
        "context-window",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:11434\"\n\
         model = \"qwen3.8:27b-mlx\"\n\
         context_window = 200000\n",
    );

    let cfg = config::load(Some(&path))
        .expect("a well-formed file should load")
        .expect("an existing, well-formed file should produce Some(cfg)");

    assert_eq!(cfg.provider.context_window, Some(200_000));

    let _ = std::fs::remove_file(&path);
}

/// The ordinary case (compaction.md §2.3): a table with no `context_window` key yields `None`,
/// never an invented default.
#[test]
fn load_context_window_absent_is_none() {
    let _env = EnvGuard::acquire();
    let path = write_temp_toml(
        "context-window-absent",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:11434\"\n\
         model = \"qwen3.8:27b-mlx\"\n",
    );

    let cfg = config::load(Some(&path))
        .expect("a well-formed file should load")
        .expect("an existing, well-formed file should produce Some(cfg)");

    assert_eq!(cfg.provider.context_window, None);

    let _ = std::fs::remove_file(&path);
}

/// `context_window = 0` can never describe a real model's window (compaction.md §2.3,
/// Amendment 7) — the loader rejects it loudly on the default `[provider]` profile, same
/// hard-stop treatment as a shadowed `[models.*]` key.
#[test]
fn load_rejects_zero_context_window_on_default_profile() {
    let _env = EnvGuard::acquire();
    let path = write_temp_toml(
        "zero-context-window-default",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:11434\"\n\
         model = \"qwen3.8:27b-mlx\"\n\
         context_window = 0\n",
    );

    let err = config::load(Some(&path)).expect_err("a zero context_window must fail loud");
    assert!(
        err.contains("[provider].context_window") && err.contains('0'),
        "the error should name the offending key: {err}"
    );

    let _ = std::fs::remove_file(&path);
}

/// The same `context_window = 0` rejection applies to a named `[models.<name>]` table, not
/// just the default profile.
#[test]
fn load_rejects_zero_context_window_on_named_profile() {
    let _env = EnvGuard::acquire();
    let path = write_temp_toml(
        "zero-context-window-named",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:11434\"\n\
         model = \"qwen3.8:27b-mlx\"\n\
         \n\
         [models.gpt]\n\
         dialect = \"openai\"\n\
         base_url = \"https://api.openai.com\"\n\
         model = \"gpt-5.2\"\n\
         context_window = 0\n",
    );

    let err = config::load(Some(&path)).expect_err("a zero context_window must fail loud");
    assert!(
        err.contains("[models.gpt].context_window") && err.contains('0'),
        "the error should name the offending table and key: {err}"
    );

    let _ = std::fs::remove_file(&path);
}

/// The T4a brief: `reasoning_efforts` (the levels a model accepts, in the order to show them)
/// and `reasoning_effort` (the level sent when a turn does not choose) parse straight through
/// `load`, on `[provider]` and on `[models.<name>]` alike, into the profile. A table that omits
/// both gets an empty list and `None` — the ordinary case, which sends no field at all. A
/// `reasoning_effort` with no list is accepted: there is nothing for it to disagree with.
#[test]
fn load_parses_reasoning_effort_keys_into_the_profiles() {
    let _env = EnvGuard::acquire();
    let path = write_temp_toml(
        "reasoning-effort-keys",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:11434\"\n\
         model = \"qwen3.8:27b-mlx\"\n\
         reasoning_efforts = [\"none\", \"low\", \"medium\", \"xhigh\"]\n\
         reasoning_effort = \"low\"\n\
         \n\
         [models.plain]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:11434\"\n\
         model = \"llama3\"\n\
         \n\
         [models.listed]\n\
         dialect = \"openai\"\n\
         base_url = \"https://api.openai.com\"\n\
         model = \"o4-mini\"\n\
         reasoning_efforts = [\"low\", \"high\"]\n\
         \n\
         [models.unlisted]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:8080\"\n\
         model = \"local\"\n\
         reasoning_effort = \"high\"\n",
    );

    let cfg = config::load(Some(&path))
        .expect("a well-formed file should load")
        .expect("an existing, well-formed file should produce Some(cfg)");

    assert_eq!(
        cfg.provider.reasoning_efforts,
        ["none", "low", "medium", "xhigh"],
        "the list keeps the order the file wrote"
    );
    assert_eq!(cfg.provider.reasoning_effort.as_deref(), Some("low"));
    assert!(cfg.models["plain"].reasoning_efforts.is_empty());
    assert_eq!(cfg.models["plain"].reasoning_effort, None);
    assert_eq!(cfg.models["listed"].reasoning_efforts, ["low", "high"]);
    assert_eq!(cfg.models["listed"].reasoning_effort, None);
    assert!(cfg.models["unlisted"].reasoning_efforts.is_empty());
    assert_eq!(
        cfg.models["unlisted"].reasoning_effort.as_deref(),
        Some("high")
    );

    let _ = std::fs::remove_file(&path);
}

/// A `reasoning_effort` that is not in its own non-empty `reasoning_efforts` names a level the
/// model was said not to accept: the loader stops hard on it, like a shadowed `[models.*]` key
/// or a zero `context_window`, on the default profile ...
#[test]
fn load_rejects_a_default_reasoning_effort_the_default_profile_does_not_list() {
    let _env = EnvGuard::acquire();
    let path = write_temp_toml(
        "reasoning-effort-not-listed-default",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:11434\"\n\
         model = \"qwen3.8:27b-mlx\"\n\
         reasoning_efforts = [\"low\", \"high\"]\n\
         reasoning_effort = \"medium\"\n",
    );

    let err = config::load(Some(&path)).expect_err("an unlisted reasoning_effort must fail loud");
    assert!(
        err.contains("[provider].reasoning_effort")
            && err.contains("medium")
            && err.contains("low")
            && err.contains("high"),
        "the error should name the key, the level and the listed levels: {err}"
    );

    let _ = std::fs::remove_file(&path);
}

/// ... and on a named `[models.<name>]` table, which the error names.
#[test]
fn load_rejects_a_default_reasoning_effort_a_named_profile_does_not_list() {
    let _env = EnvGuard::acquire();
    let path = write_temp_toml(
        "reasoning-effort-not-listed-named",
        "[provider]\n\
         dialect = \"openai\"\n\
         base_url = \"http://127.0.0.1:11434\"\n\
         model = \"qwen3.8:27b-mlx\"\n\
         \n\
         [models.gpt]\n\
         dialect = \"openai\"\n\
         base_url = \"https://api.openai.com\"\n\
         model = \"gpt-5.2\"\n\
         reasoning_efforts = [\"low\", \"high\"]\n\
         reasoning_effort = \"xhigh\"\n",
    );

    let err = config::load(Some(&path)).expect_err("an unlisted reasoning_effort must fail loud");
    assert!(
        err.contains("[models.gpt].reasoning_effort") && err.contains("xhigh"),
        "the error should name the offending table, key and level: {err}"
    );

    let _ = std::fs::remove_file(&path);
}

#[test]
fn malformed_config_is_error() {
    let _env = EnvGuard::acquire();
    let path = write_temp_toml("malformed", "this is not [ valid toml at all");

    let result = config::load(Some(&path));

    assert!(
        result.is_err(),
        "a syntactically broken TOML file should be Err"
    );

    let _ = std::fs::remove_file(&path);
}
