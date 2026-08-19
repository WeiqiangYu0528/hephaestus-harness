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
