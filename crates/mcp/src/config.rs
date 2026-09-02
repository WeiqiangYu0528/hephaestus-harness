//! `.mcp.json` — the three scopes, whole-replacement, transport inference, and `${VAR}`
//! interpolation (mcp-plan.md Task 3, docs/design/mcp.md §4).
//!
//! `ServerSpec` and `Transport` are this crate's typed view of one server's definition, after
//! interpolation. [`load`] resolves every scope into a `BTreeMap<String, Result<ServerSpec,
//! McpStatus>>` — a per-server failure is a value beside its name, never a lost entry (§4.4's
//! "an unset variable fails only its own server"). `Config` carries no `NotConfigured` field of
//! its own: an empty `servers` map already says everything that variant would (`servers.is_empty()`
//! is what a caller checks), which keeps this module from needing to special-case "zero servers"
//! at every one of its own internal steps.
//!
//! Deterministic throughout (mcp.md §4.4, Global Constraint 2): every map here is a `BTreeMap`,
//! iterated in name order everywhere it is iterated. `lib.rs`'s
//! `crate_source_contains_no_hashmap` test already scans this file along with the rest of
//! `src/`, so no module-local duplicate of that test is needed here.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use serde::Deserialize;

use hephaestus_events::McpStatus;

/// One server's definition, fully resolved: every `${VAR}` / `${VAR:-default}` (mcp.md §4.4)
/// has already been expanded, and the transport has already been inferred and, if declared,
/// checked for agreement (mcp.md §4.2). Never constructed directly outside this module — [`load`]
/// is the only place a `Result<ServerSpec, _>` is produced.
#[derive(Clone)]
pub struct ServerSpec {
    /// How to reach the server.
    pub transport: Transport,
}

/// Either shape a configured server can take, inferred from which of `command`/`url` is present
/// (mcp.md §4.2) — never from the optional `"type"` field, which is checked for agreement rather
/// than obeyed.
#[derive(Clone)]
pub enum Transport {
    /// `std::process::Command`, one child, NDJSON on stdin/stdout (mcp.md §3.2). Spawned by
    /// `stdio.rs`.
    Stdio {
        /// The resolved program to run. Never a credential value (mcp.md §6.3's fingerprint
        /// table hashes this literally, which is only sound because it is not one) — printed in
        /// full by `ServerSpec`'s `Debug`.
        command: String,
        /// The resolved argv, in order. Same non-credential standing as `command`.
        args: Vec<String>,
        /// The resolved environment table — **credential-shaped**: this is exactly what mcp.md
        /// §4.4 interpolates secrets into. `ServerSpec`'s `Debug` prints only the key names.
        env: BTreeMap<String, String>,
    },
    /// One blocking `ureq` POST per request (mcp.md §3.3). Driven by `http.rs`.
    Http {
        /// The resolved endpoint. Same non-credential standing as `command` above.
        url: String,
        /// The resolved header table — **credential-shaped**, same standing as `env` above.
        headers: BTreeMap<String, String>,
    },
}

/// Hand-written, never derived (Global Constraint 19: *"`ServerSpec`'s `Debug` is hand-written
/// and redacted, on `gateway`'s `Secret` precedent"* — `crates/gateway/src/auth.rs`'s `Secret`
/// and `crates/gateway/src/registry.rs`'s `DaemonRecord`, both hand-written for the identical
/// reason). `command`/`args`/`url` print in full: mcp.md §6.3's fingerprint table hashes these as
/// literal values, which is only sound because they are not credential-shaped. `env` and
/// `headers` are where mcp.md §4.4 interpolates secrets, so only their **key names** print —
/// every value is the literal string `<redacted>`, unconditionally. No code path in this `impl`
/// ever reads a value out of `env` or `headers`.
impl fmt::Debug for ServerSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.transport {
            Transport::Stdio { command, args, env } => f
                .debug_struct("ServerSpec")
                .field("transport", &"Stdio")
                .field("command", command)
                .field("args", args)
                .field("env", &redacted_values(env))
                .finish(),
            Transport::Http { url, headers } => f
                .debug_struct("ServerSpec")
                .field("transport", &"Http")
                .field("url", url)
                .field("headers", &redacted_values(headers))
                .finish(),
        }
    }
}

/// Maps every key in `table` to the literal string `"<redacted>"` — never the real value,
/// unconditionally — so `ServerSpec`'s `Debug` shows exactly which credential-shaped names are
/// present (the definition-change signal mcp.md §6.3's fingerprint cares about) without ever
/// reading one of their values. On `crates/gateway/src/registry.rs`'s `DaemonRecord::fmt`
/// precedent, which prints its own secret field as the same literal string.
fn redacted_values(table: &BTreeMap<String, String>) -> BTreeMap<&String, &'static str> {
    table.keys().map(|key| (key, "<redacted>")).collect()
}

/// The resolved roster: every server named at any scope, each either a usable [`ServerSpec`] or
/// the [`McpStatus`] explaining why it is not. `servers.is_empty()` is `McpStatus::NotConfigured`
/// — a caller's concern, not a field stored here (see this module's own doc comment).
#[derive(Debug)]
pub struct Config {
    /// Every configured server, by name, in the deterministic order a `BTreeMap` iterates.
    pub servers: BTreeMap<String, Result<ServerSpec, McpStatus>>,
}

/// The top-level shape of `.mcp.json`, claude-code-compatible by construction (mcp.md §4.2):
/// `{"mcpServers": {"<name>": {...}}}`. An absent or unparseable file at a given scope
/// contributes no servers — see [`read_scope`]'s own comment for why that is not itself an
/// error.
#[derive(Deserialize, Default)]
struct RawFile {
    #[serde(rename = "mcpServers", default)]
    mcp_servers: BTreeMap<String, RawServer>,
}

/// One server's definition exactly as `.mcp.json` writes it, before interpolation or transport
/// inference. Every field optional at this layer — `resolve` is where "which fields are present"
/// becomes a decision.
#[derive(Deserialize, Clone, Default)]
struct RawServer {
    /// claude-code writes this; accepted and checked for agreement, never obeyed on its own
    /// (mcp.md §4.2).
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

/// Resolves every configured MCP server across all three scopes (mcp.md §4.2), low → high:
///
/// 1. `state_dir.join("mcp.json")` — the user scope (`$HEPH_STATE_DIR/mcp.json`, resolved by the
///    caller exactly as `gateway`'s registry root already is; this function does not itself read
///    `$HEPH_STATE_DIR` from the environment).
/// 2. `cwd.join(".mcp.json")` — the project scope.
/// 3. `flag`, if given — the `--mcp-config PATH` scope.
///
/// A same-named server at a higher scope **replaces the lower one whole**, never field-merged
/// (mcp.md §4.2: a merged definition would produce a fingerprint nobody reviewed as a unit) —
/// this falls directly out of `BTreeMap::insert`'s own overwrite semantics below; there is no
/// separate merge step to get wrong.
///
/// `env` is the injected environment lookup `${VAR}`/`${VAR:-default}` expansion reads from
/// (mcp.md §4.4) — the same `&dyn Fn(&str) -> Option<String>` shape `core::discover` and
/// `cli::config::load_with_env` already use, so this is testable without mutating process
/// environment.
#[must_use]
pub fn load(
    cwd: &Path,
    state_dir: &Path,
    flag: Option<&Path>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Config {
    let mut raw: BTreeMap<String, RawServer> = BTreeMap::new();

    let scope_paths = [
        state_dir.join("mcp.json"),
        cwd.join(".mcp.json"),
        flag.map(Path::to_path_buf).unwrap_or_default(),
    ];
    for (index, path) in scope_paths.iter().enumerate() {
        // The flag scope is the only optional one structurally (`flag: Option<&Path>`); an empty
        // `PathBuf` only appears here when `flag` was `None`, and never resolves to a real file.
        if index == 2 && flag.is_none() {
            continue;
        }
        if let Some(file) = read_scope(path) {
            for (name, entry) in file.mcp_servers {
                // Whole replacement, never merged — see this function's own doc comment.
                raw.insert(name, entry);
            }
        }
    }

    let mut servers = BTreeMap::new();
    for (name, entry) in raw {
        let resolved = resolve(&entry, env);
        servers.insert(name, resolved);
    }
    Config { servers }
}

/// Reads and parses one scope's file. `None` for a missing file (the ordinary, expected case at
/// every scope but the ones a user actually configured) **and** for a present-but-unparseable
/// one: at this layer there is no server *name* yet to attach a per-server `McpStatus` to
/// (`Config`'s failure unit is per-server, mcp.md §4.2), so a malformed *scope* file degrades to
/// "this scope contributes nothing" rather than failing the whole load — the same direction
/// "absent at every scope means no MCP, never an error" already takes one level up.
fn read_scope(path: &Path) -> Option<RawFile> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Which shape a server's raw fields imply, before any `"type"` agreement check.
#[derive(Clone, Copy)]
enum Shape {
    Stdio,
    Http,
}

/// Resolves one raw entry into a usable [`ServerSpec`] or the [`McpStatus`] explaining why not —
/// transport inference and `"type"` agreement (mcp.md §4.2), then `${VAR}` interpolation
/// (mcp.md §4.4).
fn resolve(
    entry: &RawServer,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<ServerSpec, McpStatus> {
    let has_command = entry.command.is_some();
    let has_url = entry.url.is_some();

    let shape = match (has_command, has_url) {
        (true, false) => Shape::Stdio,
        (false, true) => Shape::Http,
        (true, true) => {
            return Err(McpStatus::Disabled {
                reason: "both \"command\" and \"url\" are present; a server is either stdio \
                    or HTTP, never both"
                    .to_string(),
            });
        }
        (false, false) => {
            return Err(McpStatus::Disabled {
                reason: "neither \"command\" nor \"url\" is present; nothing to run or \
                    connect to"
                    .to_string(),
            });
        }
    };

    if let Some(declared) = &entry.kind
        && let Err(reason) = check_type_agreement(declared, shape)
    {
        return Err(McpStatus::Disabled { reason });
    }

    match shape {
        Shape::Stdio => {
            let command_raw = entry
                .command
                .as_deref()
                .expect("Shape::Stdio implies entry.command is Some");
            let command = interpolate(command_raw, env).map_err(disabled_for_unset_var)?;
            let mut args = Vec::with_capacity(entry.args.len());
            for raw_arg in &entry.args {
                args.push(interpolate(raw_arg, env).map_err(disabled_for_unset_var)?);
            }
            let mut resolved_env = BTreeMap::new();
            for (key, raw_value) in &entry.env {
                let value = interpolate(raw_value, env).map_err(disabled_for_unset_var)?;
                resolved_env.insert(key.clone(), value);
            }
            Ok(ServerSpec {
                transport: Transport::Stdio {
                    command,
                    args,
                    env: resolved_env,
                },
            })
        }
        Shape::Http => {
            let url_raw = entry
                .url
                .as_deref()
                .expect("Shape::Http implies entry.url is Some");
            let url = interpolate(url_raw, env).map_err(disabled_for_unset_var)?;
            let mut headers = BTreeMap::new();
            for (key, raw_value) in &entry.headers {
                let value = interpolate(raw_value, env).map_err(disabled_for_unset_var)?;
                headers.insert(key.clone(), value);
            }
            Ok(ServerSpec {
                transport: Transport::Http { url, headers },
            })
        }
    }
}

fn disabled_for_unset_var(var: String) -> McpStatus {
    McpStatus::Disabled {
        reason: format!("environment variable \"{var}\" is not set and has no `:-default`"),
    }
}

/// Checks a declared `"type"` against the shape inferred from `command`/`url` (mcp.md §4.2):
/// accepted, never obeyed over the inference. `"http"` and `"sse"` both agree with an inferred
/// HTTP shape — claude-code writes either for a remote server, and which wire variant a
/// server actually speaks is a §3.3/§3.4 runtime question, not a config-load-time one.
fn check_type_agreement(declared: &str, inferred: Shape) -> Result<(), String> {
    let agrees = matches!(
        (declared, inferred),
        ("stdio", Shape::Stdio) | ("http", Shape::Http) | ("sse", Shape::Http)
    );
    if agrees {
        return Ok(());
    }
    let inferred_name = match inferred {
        Shape::Stdio => "stdio (a \"command\" is present)",
        Shape::Http => "http (a \"url\" is present)",
    };
    Err(format!(
        "declared \"type\": \"{declared}\" disagrees with the inferred transport, {inferred_name}"
    ))
}

/// Expands every `${VAR}` / `${VAR:-default}` occurrence in `s` via `env` (mcp.md §4.4).
/// `Err(name)` names the first variable that is unset **and** has no default — the caller turns
/// that into exactly one server's `McpStatus::Disabled { reason }` (§4.4: "an unset variable
/// fails only its own server"). A malformed expansion (`${` with no closing `}`) is not treated
/// as an error — it is copied through literally, on the theory that a config author who did not
/// intend an expansion should not have their server disabled by a false-positive parse.
fn interpolate(s: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'{') {
            if let Some(rel_end) = s[i + 2..].find('}') {
                let end = i + 2 + rel_end;
                let inner = &s[i + 2..end];
                let (name, default) = match inner.split_once(":-") {
                    Some((n, d)) => (n, Some(d)),
                    None => (inner, None),
                };
                match env(name) {
                    Some(value) => out.push_str(&value),
                    None => match default {
                        Some(d) => out.push_str(d),
                        None => return Err(name.to_string()),
                    },
                }
                i = end + 1;
                continue;
            }
            // No closing brace: not a recognized expansion, copy the rest of the string
            // literally and stop scanning.
            out.push_str(&s[i..]);
            break;
        }
        let ch_len = s[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        out.push_str(&s[i..i + ch_len]);
        i += ch_len;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    // ---- hand-rolled temp directory: EXTERNAL["mcp"] admits no `tempfile` crate, on
    // `crates/vcs/src/git.rs`'s own tests' precedent (copied here, not shared: no shared test
    // crate exists) ----

    struct TempDir {
        path: PathBuf,
    }

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("hephaestus-mcp-config-{label}-{pid}-{n}"));
            std::fs::create_dir_all(&path).expect("create TempDir");
            TempDir { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn write(dir: &Path, name: &str, contents: &str) {
        std::fs::write(dir.join(name), contents).expect("write fixture file");
    }

    // ---- a real claude-code-shaped .mcp.json loads with no edit ----

    #[test]
    fn claude_code_shaped_fixture_loads_with_no_edit() {
        let fixture = include_str!("../tests/fixtures/claude_code.mcp.json");
        let project = TempDir::new("claude-code-fixture");
        let state = TempDir::new("claude-code-fixture-state");
        write(project.path(), ".mcp.json", fixture);

        let env = |name: &str| -> Option<String> {
            match name {
                "WEATHER_API_KEY" => Some("secret-weather-key".to_string()),
                "SEARCH_API_TOKEN" => Some("secret-search-token".to_string()),
                _ => None,
            }
        };
        let config = load(project.path(), state.path(), None, &env);

        assert_eq!(
            config.servers.len(),
            3,
            "{:?}",
            config.servers.keys().collect::<Vec<_>>()
        );
        assert!(config.servers.get("filesystem").expect("present").is_ok());
        assert!(config.servers.get("weather").expect("present").is_ok());
        assert!(
            config
                .servers
                .get("remote-search")
                .expect("present")
                .is_ok(),
            "{:?}",
            config.servers.get("remote-search")
        );

        let Ok(weather) = config.servers.get("weather").expect("present") else {
            panic!("weather must resolve")
        };
        match &weather.transport {
            Transport::Stdio { command, args, .. } => {
                assert_eq!(command, "/usr/local/bin/weather-server");
                assert_eq!(
                    args,
                    &vec!["--api-key".to_string(), "secret-weather-key".to_string()]
                );
            }
            Transport::Http { .. } => panic!("weather must be stdio"),
        }

        let Ok(remote) = config.servers.get("remote-search").expect("present") else {
            panic!("remote-search must resolve")
        };
        match &remote.transport {
            Transport::Http { url, headers } => {
                assert_eq!(url, "https://mcp.example.com/v1");
                assert_eq!(
                    headers.get("Authorization"),
                    Some(&"Bearer secret-search-token".to_string())
                );
            }
            Transport::Stdio { .. } => panic!("remote-search must be http"),
        }
    }

    // ---- scope precedence, including whole-replacement of a same-named server ----

    #[test]
    fn higher_scope_replaces_a_same_named_server_whole() {
        let project = TempDir::new("scope-project");
        let state = TempDir::new("scope-state");

        write(
            state.path(),
            "mcp.json",
            r#"{"mcpServers": {"shared": {"command": "user-binary", "args": ["--user-flag"], "env": {"USER_ONLY": "1"}}}}"#,
        );
        write(
            project.path(),
            ".mcp.json",
            r#"{"mcpServers": {"shared": {"command": "project-binary"}}}"#,
        );

        let config = load(project.path(), state.path(), None, &no_env);
        assert_eq!(config.servers.len(), 1);
        let Ok(shared) = config.servers.get("shared").expect("present") else {
            panic!("shared must resolve")
        };
        match &shared.transport {
            Transport::Stdio { command, args, env } => {
                assert_eq!(command, "project-binary");
                // Whole replacement: the project scope's entry carries neither `args` nor `env`
                // at all, and NONE of the user scope's `args`/`env` survive alongside it.
                assert!(
                    args.is_empty(),
                    "args must not be merged in from the lower scope"
                );
                assert!(
                    env.is_empty(),
                    "env must not be merged in from the lower scope"
                );
            }
            Transport::Http { .. } => panic!("shared must be stdio"),
        }
    }

    #[test]
    fn flag_scope_outranks_project_which_outranks_state_dir() {
        let project = TempDir::new("scope-order-project");
        let state = TempDir::new("scope-order-state");
        let flag_dir = TempDir::new("scope-order-flag");

        write(
            state.path(),
            "mcp.json",
            r#"{"mcpServers": {"s": {"command": "from-state"}}}"#,
        );
        write(
            project.path(),
            ".mcp.json",
            r#"{"mcpServers": {"s": {"command": "from-project"}}}"#,
        );
        let flag_path = flag_dir.path().join("flag.mcp.json");
        std::fs::write(
            &flag_path,
            r#"{"mcpServers": {"s": {"command": "from-flag"}}}"#,
        )
        .expect("write flag fixture");

        let config = load(project.path(), state.path(), Some(&flag_path), &no_env);
        let Ok(s) = config.servers.get("s").expect("present") else {
            panic!("s must resolve")
        };
        match &s.transport {
            Transport::Stdio { command, .. } => assert_eq!(command, "from-flag"),
            Transport::Http { .. } => panic!("s must be stdio"),
        }
    }

    // ---- command + url together disables that server alone ----

    #[test]
    fn command_and_url_together_disables_only_that_server() {
        let project = TempDir::new("both-command-url");
        let state = TempDir::new("both-command-url-state");
        write(
            project.path(),
            ".mcp.json",
            r#"{"mcpServers": {
                "broken": {"command": "x", "url": "https://example.com"},
                "fine": {"command": "y"}
            }}"#,
        );

        let config = load(project.path(), state.path(), None, &no_env);
        assert_eq!(config.servers.len(), 2, "the file must still load");
        match config.servers.get("broken").expect("present") {
            Err(McpStatus::Disabled { reason }) => {
                assert!(reason.contains("command"), "{reason}");
                assert!(reason.contains("url"), "{reason}");
            }
            other => panic!("expected Disabled, got {other:?}"),
        }
        assert!(config.servers.get("fine").expect("present").is_ok());
    }

    // ---- neither command nor url disables that server alone ----

    #[test]
    fn neither_command_nor_url_disables_only_that_server() {
        let project = TempDir::new("neither-command-url");
        let state = TempDir::new("neither-command-url-state");
        write(
            project.path(),
            ".mcp.json",
            r#"{"mcpServers": {
                "empty": {},
                "fine": {"url": "https://example.com"}
            }}"#,
        );

        let config = load(project.path(), state.path(), None, &no_env);
        assert_eq!(config.servers.len(), 2);
        match config.servers.get("empty").expect("present") {
            Err(McpStatus::Disabled { .. }) => {}
            other => panic!("expected Disabled, got {other:?}"),
        }
        assert!(config.servers.get("fine").expect("present").is_ok());
    }

    // ---- "type": "stdio" beside a url is reported as a contradiction naming both ----

    #[test]
    fn type_stdio_beside_url_is_a_named_contradiction() {
        let project = TempDir::new("type-contradiction");
        let state = TempDir::new("type-contradiction-state");
        write(
            project.path(),
            ".mcp.json",
            r#"{"mcpServers": {"weird": {"type": "stdio", "url": "https://example.com"}}}"#,
        );

        let config = load(project.path(), state.path(), None, &no_env);
        match config.servers.get("weird").expect("present") {
            Err(McpStatus::Disabled { reason }) => {
                assert!(reason.contains("stdio"), "{reason}");
                assert!(reason.contains("http"), "{reason}");
            }
            other => panic!("expected Disabled, got {other:?}"),
        }
    }

    // ---- ${VAR:-default} supplies the default ----

    #[test]
    fn unset_var_with_default_uses_the_default() {
        let project = TempDir::new("default-var");
        let state = TempDir::new("default-var-state");
        write(
            project.path(),
            ".mcp.json",
            r#"{"mcpServers": {"s": {"command": "run", "args": ["${MISSING:-fallback}"]}}}"#,
        );

        let config = load(project.path(), state.path(), None, &no_env);
        let Ok(s) = config.servers.get("s").expect("present") else {
            panic!("s must resolve")
        };
        match &s.transport {
            Transport::Stdio { args, .. } => assert_eq!(args, &vec!["fallback".to_string()]),
            Transport::Http { .. } => panic!("s must be stdio"),
        }
    }

    // ---- an unset ${VAR} disables only that server; every other server still loads ----

    #[test]
    fn unset_var_disables_only_its_own_server_and_names_it() {
        let project = TempDir::new("unset-var");
        let state = TempDir::new("unset-var-state");
        write(
            project.path(),
            ".mcp.json",
            r#"{"mcpServers": {
                "broken": {"command": "run", "args": ["${TOTALLY_UNSET_VAR}"]},
                "fine": {"command": "ok"}
            }}"#,
        );

        let config = load(project.path(), state.path(), None, &no_env);
        assert_eq!(config.servers.len(), 2);
        match config.servers.get("broken").expect("present") {
            Err(McpStatus::Disabled { reason }) => {
                assert!(
                    reason.contains("TOTALLY_UNSET_VAR"),
                    "reason must name the variable: {reason}"
                );
            }
            other => panic!("expected Disabled, got {other:?}"),
        }
        assert!(config.servers.get("fine").expect("present").is_ok());
    }

    // ---- Constraint 19: a ${VAR} in a header value never appears in ServerSpec's Debug ----
    // This is the test that would fail if `ServerSpec`'s `Debug` were `#[derive(Debug)]`d
    // instead of hand-written: a derived impl prints `headers`' actual values, which is exactly
    // the secret this test asserts is absent.

    #[test]
    fn header_secret_value_never_appears_in_debug_output() {
        let project = TempDir::new("redaction");
        let state = TempDir::new("redaction-state");
        write(
            project.path(),
            ".mcp.json",
            r#"{"mcpServers": {"s": {"url": "https://example.com", "headers": {"Authorization": "Bearer ${THE_SECRET}"}}}}"#,
        );

        let env = |name: &str| -> Option<String> {
            (name == "THE_SECRET").then(|| "super-secret-token-xyz".to_string())
        };
        let config = load(project.path(), state.path(), None, &env);
        let Ok(s) = config.servers.get("s").expect("present") else {
            panic!("s must resolve")
        };

        // The interpolation genuinely happened -- the secret is really in the resolved spec...
        match &s.transport {
            Transport::Http { headers, .. } => {
                assert_eq!(
                    headers.get("Authorization"),
                    Some(&"Bearer super-secret-token-xyz".to_string())
                );
            }
            Transport::Stdio { .. } => panic!("s must be http"),
        }

        // ...but the formatted Debug output must never contain it.
        let debug_output = format!("{s:?}");
        assert!(
            !debug_output.contains("super-secret-token-xyz"),
            "Debug output leaked the secret: {debug_output}"
        );
        // The key NAME may still appear -- only the value is redacted (Constraint 19).
        assert!(debug_output.contains("Authorization"));
        assert!(debug_output.contains("<redacted>") || debug_output.contains("redacted"));
    }

    // ---- interpolate: pure unit coverage beyond what the file-level tests above exercise ----

    #[test]
    fn interpolate_expands_a_plain_var() {
        let env = |name: &str| (name == "X").then(|| "hello".to_string());
        assert_eq!(
            interpolate("prefix-${X}-suffix", &env).unwrap(),
            "prefix-hello-suffix"
        );
    }

    #[test]
    fn interpolate_reports_the_missing_var_name() {
        assert_eq!(interpolate("${NOPE}", &no_env), Err("NOPE".to_string()));
    }
}
