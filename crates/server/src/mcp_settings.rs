//! `mcp/servers` (docs/design/mcp.md §14): what the Settings sheet lists, and the edits it makes —
//! one server added, replaced or removed in the user-scope file `$HEPH_STATE_DIR/mcp.json`.
//!
//! # What is listed
//!
//! [`list`] reports every entry of every scope file (user, project, `--mcp-config`), sorted by
//! name and then by scope. For each name the highest scope's entry is in effect and the lower ones
//! say `overridden_by` which scope hides them; `problem` is the resolver's own reason
//! (`McpStatus::Disabled`, [`hephaestus_mcp::config`]) for the entry in effect, never for a hidden
//! one. A project or `--mcp-config` file that does not parse contributes no entries, as it does to
//! the loader; the user file is different, because Settings is where the user would fix it — a
//! user file that exists and cannot be used makes `list` refuse, naming the file.
//!
//! # What is written
//!
//! [`save`] and [`remove`] edit the user file and nothing else; the project's `.mcp.json` and a
//! `--mcp-config` file are the user's own, never this module's to write. The file is read as a JSON
//! value, one `mcpServers` entry is replaced or deleted, and the whole value is written back
//! through the same atomic `0600` writer the credentials file uses
//! ([`crate::credentials::write_private_file`]). Every other server and every other top-level
//! member survives as the value it was (a rewritten file lists its keys alphabetically, as
//! `credentials.json` does: this workspace does not enable `preserve_order`).
//!
//! * **Never overwrites a file it cannot read.** A file that does not parse, whose top level or
//!   `mcpServers` is not an object, or that holds an entry the loader could not read, is refused
//!   — `<path> is not valid JSON; fix or delete it` — and left byte for byte as it was. A missing
//!   file is `{"mcpServers":{}}`.
//! * **A save replaces the entry whole**, with exactly the members sent: `{"command","args",
//!   "env"}` or `{"url","headers"}`. A `null` env or header value means "keep the value stored
//!   for that key" and is refused when there is none (`no saved value for FOO; type one`).
//!   `${VAR}` text is stored as typed; the loader expands it (mcp.md §4.4).
//! * **Refused means nothing was written**, with a one-line reason.
//!
//! # A value goes in and never comes back out
//!
//! `env` and header values arrive as `SecretString`s and are written to the file and nowhere
//! else. No [`SettingsError`] holds one — every sentence is fixed text, a validated name, a key or
//! header NAME, or a path — and the listing carries key names only
//! ([`hephaestus_mcp::config::ScopedEntry`]), so nothing here can put a value in a response, an
//! error, a log line or a `Debug` rendering. The one place a key name is echoed is after it passed
//! its own syntax check; a name or key that failed it is never quoted back, since a secret
//! pasted into the wrong field would be.

use std::collections::BTreeMap;
use std::fmt;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use hephaestus_events::McpStatus;
use hephaestus_mcp::config::{FileState, Scope, ScopedEntry, Snapshot};
use hephaestus_protocol::{McpScope, McpServerInput, McpServerView, SecretString};
use serde_json::Value;

use crate::mcp_live::McpSource;

/// The top-level member of an MCP config file that holds the servers (mcp.md §4.2).
const SERVERS_KEY: &str = "mcpServers";

/// The longest server name `save` accepts, in characters.
// PROVENANCE: the MCP-in-Settings spec (2026-10-05, docs/design/mcp.md §14): "1–64 characters from
// `[A-Za-z0-9_-]`". The name is the model's handle for the server and a key in a file, and the
// character set is what claude-code's own `mcp add` accepts.
const NAME_MAX_CHARS: usize = 64;

/// The longest HTTP header name `save` accepts, in characters.
// PROVENANCE: the same spec: "1–128 visible ASCII characters with no `:`". Far above any real
// header name and below a pasted blob.
const HEADER_NAME_MAX_CHARS: usize = 128;

/// Why a `mcp/servers` call was refused. Every message is one line and holds no secret value:
/// fixed text, a name or key that passed its syntax check, or a path (this module's top doc).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SettingsError {
    /// The request breaks a rule; nothing was written. `invalid_params` on the wire — the
    /// VALUE sent is not acceptable.
    Refused(String),
    /// The user file cannot be used or written. `internal_error` on the wire — a fact about the
    /// daemon's own files, which Settings shows so the user can fix it.
    File(String),
}

impl SettingsError {
    /// The one-line reason.
    pub(crate) fn message(&self) -> &str {
        match self {
            SettingsError::Refused(message) | SettingsError::File(message) => message,
        }
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

/// What every `mcp/servers` action answers: the path of the user-scope file and the whole roster.
pub(crate) struct Listing {
    /// The absolute path of `mcp.json` in the state directory, whether or not it exists.
    pub(crate) path: String,
    /// Every configured server at every scope, sorted by name then scope.
    pub(crate) servers: Vec<McpServerView>,
}

/// A JSON object, in the order `serde_json` keeps it (sorted: no `preserve_order`).
type JsonMap = serde_json::Map<String, Value>;

/// The `list` action: every entry of every scope, with what is in effect and what it hides.
pub(crate) fn list(source: &McpSource) -> Result<Listing, SettingsError> {
    let snapshot = source.snapshot();
    // The user file is the one Settings can fix: refuse here, naming it, rather than list nothing.
    user_document(source, &snapshot)?;
    Ok(listing(source, &snapshot))
}

/// The `save` action: create or replace `name` in the user file with `input`. Validation comes
/// first and touches nothing; then the file is read, edited and written back atomically.
pub(crate) fn save(
    source: &McpSource,
    name: &str,
    input: &McpServerInput,
) -> Result<(), SettingsError> {
    validate_name(name)?;
    let shape = validate_shape(input)?;
    validate_env_keys(input)?;
    validate_header_names(input)?;

    let snapshot = source.snapshot();
    let mut document = user_document(source, &snapshot)?;
    let servers = servers_of(&mut document);
    let entry = match shape {
        Shape::Command(command) => stdio_entry(command, input, servers.get(name))?,
        Shape::Url(url) => http_entry(url, input, servers.get(name))?,
    };
    servers.insert(name.to_string(), entry);
    write_user_document(source, &document)
}

/// The `remove` action: delete `name` from the user file. A name the file does not hold is refused
/// — saying which other scope defines it, if one does — because that server is not this method's
/// to delete. The name's syntax is NOT checked: a hand-written file may hold a name `save` would
/// refuse, and Settings must still be able to remove it.
pub(crate) fn remove(source: &McpSource, name: &str) -> Result<(), SettingsError> {
    let snapshot = source.snapshot();
    let mut document = user_document(source, &snapshot)?;
    if servers_of(&mut document).remove(name).is_none() {
        return Err(SettingsError::Refused(not_in_user_file(
            source, &snapshot, name,
        )));
    }
    write_user_document(source, &document)
}

// ---- the listing ---------------------------------------------------------------------------

/// The roster over `snapshot`, in the wire's shape.
fn listing(source: &McpSource, snapshot: &Snapshot) -> Listing {
    let entries = snapshot.entries();
    let config = source.resolve(snapshot);

    // The highest scope that defines each name: the entry in effect (a higher scope replaces a
    // lower one whole, mcp.md §4.2).
    let mut in_effect: BTreeMap<&str, Scope> = BTreeMap::new();
    for entry in &entries {
        in_effect
            .entry(entry.name.as_str())
            .and_modify(|top| *top = (*top).max(entry.scope))
            .or_insert(entry.scope);
    }

    let servers = entries
        .iter()
        .map(|entry| {
            let top = in_effect[entry.name.as_str()];
            let overridden = entry.scope < top;
            // The resolver's reason, for the entry that is in effect only: a hidden entry runs
            // nothing, so there is nothing to explain about it.
            let problem = match config.servers.get(&entry.name) {
                Some(Err(McpStatus::Disabled { reason })) if !overridden => Some(reason.clone()),
                _ => None,
            };
            view_of(entry, overridden.then_some(top), problem)
        })
        .collect();

    Listing {
        path: source.user_path().display().to_string(),
        servers,
    }
}

/// One wire view. Names only for `env` and headers: [`ScopedEntry`] never held a value.
fn view_of(
    entry: &ScopedEntry,
    overridden_by: Option<Scope>,
    problem: Option<String>,
) -> McpServerView {
    McpServerView {
        name: entry.name.clone(),
        scope: wire_scope(entry.scope),
        overridden_by: overridden_by.map(wire_scope),
        command: entry.command.clone(),
        args: entry.args.clone(),
        url: entry.url.clone(),
        env_keys: entry.env_keys.clone(),
        header_keys: entry.header_keys.clone(),
        problem,
    }
}

/// The wire's scope for the loader's. Exhaustive, no `_` arm: a fourth scope is a compile error.
fn wire_scope(scope: Scope) -> McpScope {
    match scope {
        Scope::User => McpScope::User,
        Scope::Project => McpScope::Project,
        Scope::Flag => McpScope::Flag,
    }
}

// ---- validation ----------------------------------------------------------------------------

/// Which transport a valid `save` describes, and its one required member.
enum Shape<'a> {
    /// A stdio server: `{"command", "args", "env"}`.
    Command(&'a str),
    /// An HTTP server: `{"url", "headers"}`.
    Url(&'a str),
}

fn refuse(message: &str) -> SettingsError {
    SettingsError::Refused(message.to_string())
}

/// `[A-Za-z0-9_-]{1,64}`. The name is not echoed back: it failed the check it is being refused
/// for.
fn validate_name(name: &str) -> Result<(), SettingsError> {
    let fine = !name.is_empty()
        && name.len() <= NAME_MAX_CHARS
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if fine {
        Ok(())
    } else {
        Err(refuse(&format!(
            "the name must be 1 to {NAME_MAX_CHARS} characters: letters, digits, `_` and `-`"
        )))
    }
}

/// Exactly one of a non-blank `command` and a `url` starting `http://` or `https://`, and none of
/// the other transport's members. A blank `command` or `url` counts as absent, so a form that sends
/// an empty field for the transport it is not using still saves.
fn validate_shape(input: &McpServerInput) -> Result<Shape<'_>, SettingsError> {
    let command = input.command.as_deref().filter(|c| !c.trim().is_empty());
    let url = input.url.as_deref().filter(|u| !u.trim().is_empty());
    match (command, url) {
        (Some(_), Some(_)) => Err(refuse("a server has either a command or a url, not both")),
        (None, None) => Err(refuse("a server needs a command or a url")),
        (Some(command), None) => {
            if input.headers.is_empty() {
                Ok(Shape::Command(command))
            } else {
                Err(refuse("a command server has no headers"))
            }
        }
        (None, Some(url)) => {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                Err(refuse("the url must start with http:// or https://"))
            } else if !input.args.is_empty() || !input.env.is_empty() {
                Err(refuse("a url server has no args and no env"))
            } else {
                Ok(Shape::Url(url))
            }
        }
    }
}

/// `[A-Za-z_][A-Za-z0-9_]*` for every environment variable name.
fn validate_env_keys(input: &McpServerInput) -> Result<(), SettingsError> {
    let fine = |key: &str| {
        let mut chars = key.chars();
        chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    if input.env.keys().all(|key| fine(key)) {
        Ok(())
    } else {
        Err(refuse(
            "an environment variable name must be letters, digits and `_`, and not start with a \
             digit",
        ))
    }
}

/// 1 to 128 visible ASCII characters (`!` through `~`) with no `:`, for every header name.
fn validate_header_names(input: &McpServerInput) -> Result<(), SettingsError> {
    let fine = |name: &str| {
        !name.is_empty()
            && name.len() <= HEADER_NAME_MAX_CHARS
            && name.bytes().all(|b| b.is_ascii_graphic() && b != b':')
    };
    if input.headers.keys().all(|name| fine(name)) {
        Ok(())
    } else {
        Err(refuse(&format!(
            "a header name must be 1 to {HEADER_NAME_MAX_CHARS} visible ASCII characters with \
             no `:`"
        )))
    }
}

// ---- building the stored entry -------------------------------------------------------------

/// The stored stdio entry: exactly `command`, `args` and `env`, with each `null` env value taken
/// from the entry `existing` it replaces.
fn stdio_entry(
    command: &str,
    input: &McpServerInput,
    existing: Option<&Value>,
) -> Result<Value, SettingsError> {
    let env = stored_table(&input.env, existing, "env")?;
    let mut entry = JsonMap::new();
    entry.insert("command".to_string(), Value::String(command.to_string()));
    entry.insert(
        "args".to_string(),
        Value::Array(input.args.iter().cloned().map(Value::String).collect()),
    );
    entry.insert("env".to_string(), Value::Object(env));
    Ok(Value::Object(entry))
}

/// The stored HTTP entry: exactly `url` and `headers`, `null` header values taken from `existing`.
fn http_entry(
    url: &str,
    input: &McpServerInput,
    existing: Option<&Value>,
) -> Result<Value, SettingsError> {
    let headers = stored_table(&input.headers, existing, "headers")?;
    let mut entry = JsonMap::new();
    entry.insert("url".to_string(), Value::String(url.to_string()));
    entry.insert("headers".to_string(), Value::Object(headers));
    Ok(Value::Object(entry))
}

/// `sent` as the object to store: each value is the one sent, or — for `None` — the string already
/// stored under that key in `existing[member]`. A key with no stored string is refused with the
/// spec's sentence; the key's name is echoed because it passed its syntax check by now.
fn stored_table(
    sent: &BTreeMap<String, Option<SecretString>>,
    existing: Option<&Value>,
    member: &str,
) -> Result<JsonMap, SettingsError> {
    let stored = existing
        .and_then(|entry| entry.get(member))
        .and_then(Value::as_object);
    let mut table = JsonMap::new();
    for (key, value) in sent {
        let text = match value {
            Some(secret) => secret.expose().to_string(),
            None => stored
                .and_then(|stored| stored.get(key))
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| {
                    SettingsError::Refused(format!("no saved value for {key}; type one"))
                })?,
        };
        table.insert(key.clone(), Value::String(text));
    }
    Ok(table)
}

// ---- the user file -------------------------------------------------------------------------

/// The user-scope file as a JSON object, or the refusal for one that cannot be used. A missing file
/// is an empty document (`{"mcpServers":{}}` once written). `serde_json`'s own error text is
/// dropped on purpose: a file that holds tokens must not have any of it echoed.
fn user_document(source: &McpSource, snapshot: &Snapshot) -> Result<JsonMap, SettingsError> {
    let path = source.user_path();
    let (_, state) = snapshot.user_file();
    let bytes = match state {
        FileState::Missing => return Ok(JsonMap::new()),
        FileState::Unreadable(why) => {
            return Err(SettingsError::File(format!(
                "{} cannot be read ({why}); fix or delete it",
                path.display()
            )));
        }
        FileState::Present(bytes) => bytes,
    };
    let not_valid_json = || {
        SettingsError::File(format!(
            "{} is not valid JSON; fix or delete it",
            path.display()
        ))
    };
    let document = match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Object(document)) if document.get(SERVERS_KEY).is_none_or(Value::is_object) => {
            document
        }
        _ => return Err(not_valid_json()),
    };
    // Valid JSON of the right outer shape can still hold an entry the loader cannot read (a
    // `command` that is a number): it would drop the whole file, so a server saved beside it would
    // never run. Refuse that too rather than write into it.
    if !snapshot.user_file_loads() {
        return Err(SettingsError::File(format!(
            "{} has a server entry the loader cannot read; fix or delete it",
            path.display()
        )));
    }
    Ok(document)
}

/// `document`'s `mcpServers` object, created when the file had none. [`user_document`] has already
/// refused one that exists and is not an object.
fn servers_of(document: &mut JsonMap) -> &mut JsonMap {
    let entry = document
        .entry(SERVERS_KEY)
        .or_insert_with(|| Value::Object(JsonMap::new()));
    match entry {
        Value::Object(servers) => servers,
        // `user_document` only returns documents whose `mcpServers` is an object or absent.
        _ => unreachable!("user_document refuses a non-object mcpServers"),
    }
}

/// Writes `document` as the user file: pretty-printed (a person reads and edits it), through the
/// atomic `0600` writer, creating the state directory `0700` first when it is missing.
///
/// A `mcp.json` that is a symlink — a dotfiles setup — is written THROUGH: the file it points at is
/// replaced atomically (the scratch file goes beside the target, so the rename stays on one
/// filesystem) and the link is left where it was, as the reader (`Snapshot::read`) already follows
/// it. A link that points nowhere cannot be resolved and is replaced by a regular file.
fn write_user_document(source: &McpSource, document: &JsonMap) -> Result<(), SettingsError> {
    let path = source.user_path();
    let failed = |what: &str, error: std::io::Error| {
        SettingsError::File(format!("{} could not be {what}: {error}", path.display()))
    };
    if let Some(dir) = path.parent()
        && !dir.exists()
    {
        create_private_dir(dir).map_err(|error| failed("created", error))?;
    }
    let mut bytes = serde_json::to_vec_pretty(document).expect("a JSON object always serializes");
    bytes.push(b'\n');
    let target = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    crate::credentials::write_private_file(&target, &bytes)
        .map_err(|error| failed("written", error))
}

/// `dir` and any missing parents, each `0700`.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Why `remove` found nothing to remove: the user file does not hold `name`, and — the part that
/// tells the user where to go — which other file does, when one does. `name` is quoted with `{:?}`
/// because `remove` does not check its syntax and it may hold anything.
fn not_in_user_file(source: &McpSource, snapshot: &Snapshot, name: &str) -> String {
    let user = source.user_path();
    let elsewhere: Vec<String> = snapshot
        .entries()
        .into_iter()
        .filter(|entry| entry.name == name)
        .filter_map(|entry| match entry.scope {
            Scope::User => None,
            Scope::Project => Some(format!(
                "the project file ({})",
                source.project_path().display()
            )),
            Scope::Flag => Some(format!(
                "the --mcp-config file ({})",
                source
                    .flag_path()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default()
            )),
        })
        .collect();
    if elsewhere.is_empty() {
        format!("there is no server {name:?} in {}", user.display())
    } else {
        format!(
            "{name:?} is not in {}; it is defined in {}, which Settings does not edit",
            user.display(),
            elsewhere.join(" and ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::Arc;

    use serde_json::json;

    /// A self-cleaning temp directory (no `tempfile` in this workspace).
    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "hephaestus-server-mcp-settings-{label}-{}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            TempDir { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// A project directory and a state directory, and a source over them with `env` as the
    /// environment (`${VAR}` expansion reads only this).
    struct Rig {
        project: TempDir,
        state: TempDir,
    }

    impl Rig {
        fn new(label: &str) -> Self {
            Rig {
                project: TempDir::new(&format!("{label}-project")),
                state: TempDir::new(&format!("{label}-state")),
            }
        }

        fn source(&self) -> McpSource {
            self.source_with(None, &[])
        }

        fn source_with(&self, flag: Option<&Path>, env: &[(&str, &str)]) -> McpSource {
            let table: BTreeMap<String, String> = env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            McpSource::new(
                &self.project.path,
                &self.state.path,
                flag,
                Arc::new(move |name: &str| table.get(name).cloned()),
            )
        }

        fn user_file(&self) -> PathBuf {
            self.state.path.join("mcp.json")
        }

        fn write_user(&self, text: &str) {
            std::fs::write(self.user_file(), text).expect("write mcp.json");
        }

        fn write_project(&self, text: &str) {
            std::fs::write(self.project.path.join(".mcp.json"), text).expect("write .mcp.json");
        }

        fn user_json(&self) -> Value {
            serde_json::from_slice(&std::fs::read(self.user_file()).expect("mcp.json exists"))
                .expect("mcp.json is JSON")
        }

        fn user_bytes(&self) -> Vec<u8> {
            std::fs::read(self.user_file()).expect("mcp.json exists")
        }
    }

    fn secret(text: &str) -> Option<SecretString> {
        Some(SecretString::new(text))
    }

    /// A stdio `save` body: `command`, no args, and `env` from `env`.
    fn stdio(command: &str, env: &[(&str, Option<SecretString>)]) -> McpServerInput {
        McpServerInput {
            command: Some(command.to_string()),
            env: env
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect(),
            ..McpServerInput::default()
        }
    }

    /// An HTTP `save` body: `url` and `headers`.
    fn http(url: &str, headers: &[(&str, Option<SecretString>)]) -> McpServerInput {
        McpServerInput {
            url: Some(url.to_string()),
            headers: headers
                .iter()
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect(),
            ..McpServerInput::default()
        }
    }

    fn refusal(result: Result<(), SettingsError>) -> String {
        match result {
            Err(SettingsError::Refused(message)) => message,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    fn names(listing: &Listing) -> Vec<(String, McpScope)> {
        listing
            .servers
            .iter()
            .map(|view| (view.name.clone(), view.scope))
            .collect()
    }

    // ---- save ----

    /// A new server is written in the spec's shape — stdio as `{command, args, env}` — to a file
    /// that is `0600`, with no scratch file left beside it, and the next list shows it.
    #[test]
    fn save_a_new_server_writes_the_stdio_shape_privately() {
        let rig = Rig::new("save-new");
        let source = rig.source();
        let input = McpServerInput {
            command: Some("npx".to_string()),
            args: vec!["-y".to_string(), "mcp-searxng".to_string()],
            env: BTreeMap::from([("SEARXNG_URL".to_string(), secret("http://localhost:8080"))]),
            ..McpServerInput::default()
        };

        save(&source, "searxng", &input).expect("a valid save succeeds");

        assert_eq!(
            rig.user_json(),
            json!({"mcpServers": {"searxng": {
                "command": "npx",
                "args": ["-y", "mcp-searxng"],
                "env": {"SEARXNG_URL": "http://localhost:8080"}
            }}})
        );
        assert_eq!(
            std::fs::metadata(rig.user_file())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let leftovers: Vec<String> = std::fs::read_dir(&rig.state.path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "mcp.json")
            .collect();
        assert!(
            leftovers.is_empty(),
            "no scratch file is left: {leftovers:?}"
        );

        let listing = list(&source).expect("lists");
        assert_eq!(
            names(&listing),
            vec![("searxng".to_string(), McpScope::User)]
        );
        let view = &listing.servers[0];
        assert_eq!(view.command.as_deref(), Some("npx"));
        assert_eq!(view.args, vec!["-y", "mcp-searxng"]);
        assert_eq!(view.env_keys, vec!["SEARXNG_URL"]);
        assert_eq!(view.problem, None);
    }

    /// An HTTP server is `{url, headers}` and nothing else.
    #[test]
    fn save_an_http_server_writes_the_url_shape() {
        let rig = Rig::new("save-http");
        let source = rig.source();

        save(
            &source,
            "remote",
            &http(
                "https://mcp.example.com/rpc",
                &[("Authorization", secret("Bearer abc"))],
            ),
        )
        .expect("a valid save succeeds");

        assert_eq!(
            rig.user_json(),
            json!({"mcpServers": {"remote": {
                "url": "https://mcp.example.com/rpc",
                "headers": {"Authorization": "Bearer abc"}
            }}})
        );
    }

    /// A save replaces the entry WHOLE: nothing of the old `command`, `args`, `env` or `type`
    /// survives except the values a `null` says to keep.
    #[test]
    fn save_replaces_the_whole_entry() {
        let rig = Rig::new("save-replace");
        rig.write_user(
            r#"{"mcpServers": {"s": {"type": "stdio", "command": "old", "args": ["--old"],
                "env": {"A": "1", "B": "2"}}}}"#,
        );

        save(&rig.source(), "s", &stdio("new", &[("C", secret("3"))])).expect("replaces");

        assert_eq!(
            rig.user_json(),
            json!({"mcpServers": {"s": {"command": "new", "args": [], "env": {"C": "3"}}}})
        );
    }

    /// Replacing a stdio server with an HTTP one (or back) swaps the whole shape — no `command`
    /// left beside a `url`.
    #[test]
    fn save_can_change_the_transport_without_leaving_the_old_members() {
        let rig = Rig::new("save-transport");
        rig.write_user(
            r#"{"mcpServers": {"s": {"command": "old", "args": ["a"], "env": {"K": "v"}}}}"#,
        );

        save(&rig.source(), "s", &http("http://localhost:9000/mcp", &[])).expect("replaces");

        assert_eq!(
            rig.user_json(),
            json!({"mcpServers": {"s": {"url": "http://localhost:9000/mcp", "headers": {}}}})
        );
    }

    /// `null` keeps the value already stored for that key, in `env` and in `headers`, and the
    /// other keys sent are written as typed.
    #[test]
    fn a_null_value_keeps_the_stored_one() {
        let rig = Rig::new("save-null");
        rig.write_user(
            r#"{"mcpServers": {
                "local": {"command": "run", "env": {"TOKEN": "stored-token", "GONE": "x"}},
                "remote": {"url": "https://a.example/", "headers": {"X-Api-Key": "stored-key"}}
            }}"#,
        );
        let source = rig.source();

        save(
            &source,
            "local",
            &stdio("run2", &[("TOKEN", None), ("NEW", secret("fresh"))]),
        )
        .expect("a null for a stored key is accepted");
        save(
            &source,
            "remote",
            &http("https://b.example/", &[("X-Api-Key", None)]),
        )
        .expect("a null header for a stored name is accepted");

        let saved = rig.user_json();
        assert_eq!(
            saved["mcpServers"]["local"]["env"],
            json!({"TOKEN": "stored-token", "NEW": "fresh"}),
            "TOKEN kept, GONE dropped (the members sent are exactly what is stored)"
        );
        assert_eq!(
            saved["mcpServers"]["remote"]["headers"],
            json!({"X-Api-Key": "stored-key"})
        );
    }

    /// `null` for a key that is not stored in THAT server's entry is refused in the spec's words,
    /// for env and for headers, and the file is not touched — nor created.
    #[test]
    fn a_null_value_with_nothing_stored_is_refused_and_writes_nothing() {
        let rig = Rig::new("save-null-unknown");
        let source = rig.source();

        assert_eq!(
            refusal(save(&source, "s", &stdio("run", &[("FOO", None)]))),
            "no saved value for FOO; type one"
        );
        assert_eq!(
            refusal(save(
                &source,
                "s",
                &http("https://a.example/", &[("X-Key", None)])
            )),
            "no saved value for X-Key; type one"
        );
        assert!(!rig.user_file().exists(), "a refused save creates no file");

        // Stored for ANOTHER server, or under another key, or the wrong member: still unknown.
        rig.write_user(
            r#"{"mcpServers": {"other": {"command": "x", "env": {"FOO": "v"}},
                "s": {"command": "x", "env": {"BAR": "v"}}}}"#,
        );
        let before = rig.user_bytes();
        assert_eq!(
            refusal(save(&source, "s", &stdio("run", &[("FOO", None)]))),
            "no saved value for FOO; type one"
        );
        assert_eq!(
            refusal(save(&source, "fresh", &stdio("run", &[("FOO", None)]))),
            "no saved value for FOO; type one"
        );
        assert_eq!(rig.user_bytes(), before, "and the file is as it was");
    }

    /// Exactly one of `command` and `url`: both, neither, a blank command, and a url that is not
    /// http(s) are each refused with their own sentence, and nothing is written.
    #[test]
    fn a_server_has_exactly_one_of_command_and_url() {
        let rig = Rig::new("save-shape");
        let source = rig.source();
        let both = McpServerInput {
            command: Some("run".to_string()),
            url: Some("https://a.example/".to_string()),
            ..McpServerInput::default()
        };
        let blank = McpServerInput {
            command: Some("   ".to_string()),
            ..McpServerInput::default()
        };

        assert_eq!(
            refusal(save(&source, "s", &both)),
            "a server has either a command or a url, not both"
        );
        assert_eq!(
            refusal(save(&source, "s", &McpServerInput::default())),
            "a server needs a command or a url"
        );
        assert_eq!(
            refusal(save(&source, "s", &blank)),
            "a server needs a command or a url"
        );
        for bad in [
            "ftp://a.example/",
            "a.example",
            " https://a.example/",
            "file:///etc",
        ] {
            assert_eq!(
                refusal(save(&source, "s", &http(bad, &[]))),
                "the url must start with http:// or https://",
                "{bad}"
            );
        }
        assert!(!rig.user_file().exists());

        // A blank url beside a real command is an absent url, not a conflict.
        let tolerated = McpServerInput {
            command: Some("run".to_string()),
            url: Some(String::new()),
            ..McpServerInput::default()
        };
        save(&source, "s", &tolerated).expect("a blank url is absent");
        assert_eq!(
            rig.user_json()["mcpServers"]["s"],
            json!({"command": "run", "args": [], "env": {}}),
            "and no url member is stored"
        );
    }

    /// A command server has no headers; a URL server has no args and no env.
    #[test]
    fn the_other_transports_members_are_refused() {
        let rig = Rig::new("save-extras");
        let source = rig.source();

        let command_with_headers = McpServerInput {
            headers: BTreeMap::from([("X-Key".to_string(), secret("v"))]),
            ..stdio("run", &[])
        };
        assert_eq!(
            refusal(save(&source, "s", &command_with_headers)),
            "a command server has no headers"
        );

        let url_with_args = McpServerInput {
            args: vec!["--x".to_string()],
            ..http("https://a.example/", &[])
        };
        assert_eq!(
            refusal(save(&source, "s", &url_with_args)),
            "a url server has no args and no env"
        );
        let url_with_env = McpServerInput {
            env: BTreeMap::from([("K".to_string(), secret("v"))]),
            ..http("https://a.example/", &[])
        };
        assert_eq!(
            refusal(save(&source, "s", &url_with_env)),
            "a url server has no args and no env"
        );
        assert!(!rig.user_file().exists());
    }

    /// The name is 1 to 64 characters from `[A-Za-z0-9_-]`; the bounds themselves are fine, and a
    /// refused name is never quoted back.
    #[test]
    fn a_name_is_one_to_sixty_four_letters_digits_underscores_and_hyphens() {
        let rig = Rig::new("save-name");
        let source = rig.source();
        let refused = "the name must be 1 to 64 characters: letters, digits, `_` and `-`";

        for bad in [
            "",
            &"a".repeat(65),
            "has space",
            "dot.dot",
            "slash/slash",
            "colon:colon",
            "ünï",
            "tab\tname",
        ] {
            assert_eq!(
                refusal(save(&source, bad, &stdio("run", &[]))),
                refused,
                "{bad:?}"
            );
        }
        assert!(!rig.user_file().exists());

        for good in ["a", &"a".repeat(64), "a-b_c9", "UPPER", "9"] {
            save(&source, good, &stdio("run", &[])).unwrap_or_else(|e| panic!("{good:?}: {e}"));
        }
    }

    /// Environment variable names are `[A-Za-z_][A-Za-z0-9_]*`; header names are 1 to 128 visible
    /// ASCII characters with no `:`.
    #[test]
    fn env_names_and_header_names_follow_their_rules() {
        let rig = Rig::new("save-keys");
        let source = rig.source();
        let env_rule = "an environment variable name must be letters, digits and `_`, and not \
                        start with a digit";
        let header_rule = "a header name must be 1 to 128 visible ASCII characters with no `:`";

        for bad in ["", "1X", "A-B", "A B", "A=B", "ÄB", "A.B"] {
            assert_eq!(
                refusal(save(&source, "s", &stdio("run", &[(bad, secret("v"))]))),
                env_rule,
                "{bad:?}"
            );
        }
        let too_long = "H".repeat(129);
        for bad in ["", "A:B", "A B", "Ä", "A\tB", too_long.as_str()] {
            assert_eq!(
                refusal(save(
                    &source,
                    "s",
                    &http("https://a.example/", &[(bad, secret("v"))])
                )),
                header_rule,
                "{bad:?}"
            );
        }
        assert!(!rig.user_file().exists());

        save(
            &source,
            "ok",
            &stdio("run", &[("_UNDER", secret("v")), ("A1_b2", secret("v"))]),
        )
        .expect("valid env names");
        let longest = "H".repeat(128);
        save(
            &source,
            "ok2",
            &http(
                "https://a.example/",
                &[
                    ("X-Api-Key", secret("v")),
                    ("!#$%&'*+-.^_`|~", secret("v")),
                    (longest.as_str(), secret("v")),
                ],
            ),
        )
        .expect("valid header names");
    }

    /// Every other server, and every other top-level member, is kept as the value it was — the
    /// project's or a hand-written entry's included — and `${VAR}` text is stored as typed.
    #[test]
    fn a_save_keeps_every_other_server_and_every_other_member() {
        let rig = Rig::new("save-keep");
        rig.write_user(
            r#"{"theme": {"dark": true}, "mcpServers": {
                "hand": {"type": "stdio", "command": "hand", "args": ["a b", "${HOME}"], "extra": 1},
                "remote": {"url": "https://r.example/", "headers": {"A": "b"}}
            }, "zzz": [1, 2]}"#,
        );
        let before = rig.user_json();

        save(
            &rig.source(),
            "added",
            &stdio("${HOME}/bin/run", &[("TOKEN", secret("${REAL_TOKEN}"))]),
        )
        .expect("saves");

        let after = rig.user_json();
        assert_eq!(after["theme"], before["theme"]);
        assert_eq!(after["zzz"], before["zzz"]);
        assert_eq!(after["mcpServers"]["hand"], before["mcpServers"]["hand"]);
        assert_eq!(
            after["mcpServers"]["remote"],
            before["mcpServers"]["remote"]
        );
        assert_eq!(
            after["mcpServers"]["added"],
            json!({"command": "${HOME}/bin/run", "args": [], "env": {"TOKEN": "${REAL_TOKEN}"}}),
            "${{VAR}} is stored as typed; the loader expands it"
        );
    }

    /// A missing state directory is created `0700` along with the file.
    #[test]
    fn save_creates_a_missing_state_directory_privately() {
        let rig = Rig::new("save-mkdir");
        let nested = rig.state.path.join("a").join("b");
        let source = McpSource::new(&rig.project.path, &nested, None, Arc::new(|_: &str| None));

        save(&source, "s", &stdio("run", &[])).expect("creates the directory");

        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&nested), 0o700);
        assert_eq!(mode(&nested.join("mcp.json")), 0o600);
    }

    /// A symlinked `mcp.json` is written through: the target is replaced (and made `0600`), the
    /// link is still a link, and the next list reads the new content through it.
    #[test]
    fn a_symlinked_user_file_is_written_through_and_stays_a_link() {
        let rig = Rig::new("save-symlink");
        let elsewhere = TempDir::new("save-symlink-target");
        let target = elsewhere.path.join("dotfiles-mcp.json");
        std::fs::write(&target, r#"{"mcpServers": {"kept": {"command": "k"}}}"#).unwrap();
        std::os::unix::fs::symlink(&target, rig.user_file()).expect("make the link");
        let source = rig.source();

        save(&source, "added", &stdio("run", &[])).expect("saves through the link");

        assert!(
            std::fs::symlink_metadata(rig.user_file())
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link must survive a save"
        );
        let written: Value = serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
        assert_eq!(
            written,
            json!({"mcpServers": {
                "kept": {"command": "k"},
                "added": {"command": "run", "args": [], "env": {}}
            }})
        );
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let listing = list(&source).expect("lists through the link");
        assert_eq!(listing.servers.len(), 2);
    }

    // ---- remove ----

    /// Remove deletes the one entry and keeps everything else, and a name the file never validated
    /// (a hand-written one) can still be removed.
    #[test]
    fn remove_deletes_only_the_named_server() {
        let rig = Rig::new("remove");
        rig.write_user(
            r#"{"keep": 1, "mcpServers": {"a": {"command": "a"}, "my server": {"command": "b"},
                "c": {"url": "https://c.example/", "headers": {}}}}"#,
        );
        let source = rig.source();

        remove(&source, "my server").expect("removes a hand-written name");
        assert_eq!(
            rig.user_json(),
            json!({"keep": 1, "mcpServers": {
                "a": {"command": "a"},
                "c": {"url": "https://c.example/", "headers": {}}
            }})
        );

        remove(&source, "a").expect("removes");
        remove(&source, "c").expect("removes the last");
        assert_eq!(rig.user_json(), json!({"keep": 1, "mcpServers": {}}));
    }

    /// Removing a name the user file does not hold is refused, and says which other scope defines
    /// it — the project file, the `--mcp-config` file, both — or that nothing does.
    #[test]
    fn remove_of_a_missing_name_is_refused_naming_the_scope_that_defines_it() {
        let rig = Rig::new("remove-missing");
        rig.write_user(r#"{"mcpServers": {"mine": {"command": "m"}}}"#);
        rig.write_project(
            r#"{"mcpServers": {"proj": {"command": "p"}, "both": {"command": "p"}}}"#,
        );
        let flag = rig.project.path.join("flag.json");
        std::fs::write(
            &flag,
            r#"{"mcpServers": {"flagged": {"command": "f"}, "both": {"command": "f"}}}"#,
        )
        .unwrap();
        let source = rig.source_with(Some(&flag), &[]);
        let before = rig.user_bytes();
        let user = rig.user_file().display().to_string();
        let project = rig.project.path.join(".mcp.json").display().to_string();

        let message = refusal(remove(&source, "proj"));
        assert!(message.contains("the project file"), "{message}");
        assert!(message.contains(&project), "{message}");
        assert!(message.contains(&user), "{message}");

        let message = refusal(remove(&source, "flagged"));
        assert!(message.contains("the --mcp-config file"), "{message}");
        assert!(message.contains(&flag.display().to_string()), "{message}");

        let message = refusal(remove(&source, "both"));
        assert!(
            message.contains("the project file") && message.contains("the --mcp-config file"),
            "{message}"
        );

        let message = refusal(remove(&source, "nowhere"));
        assert!(
            message.contains("there is no server \"nowhere\""),
            "{message}"
        );
        assert!(message.contains(&user), "{message}");

        assert_eq!(rig.user_bytes(), before, "a refused remove writes nothing");
    }

    /// A name that is not in a missing file is refused too, and the file is not created.
    #[test]
    fn remove_with_no_user_file_is_refused_and_creates_nothing() {
        let rig = Rig::new("remove-nofile");
        let message = refusal(remove(&rig.source(), "s"));
        assert!(message.contains("there is no server"), "{message}");
        assert!(!rig.user_file().exists());
    }

    /// A refused name is quoted with `Debug`, so a control character cannot make the reason span
    /// lines.
    #[test]
    fn a_refused_removal_is_one_line_whatever_the_name_holds() {
        let rig = Rig::new("remove-oneline");
        let message = refusal(remove(&rig.source(), "a\nb\u{7}"));
        assert!(
            !message.contains('\n') && !message.contains('\u{7}'),
            "{message:?}"
        );
    }

    // ---- a file that cannot be read is never overwritten ----

    /// An unparseable user file — and one whose top level or `mcpServers` is not an object, and
    /// one holding an entry the loader cannot read — is refused by `list`, `save` and `remove`
    /// alike with the spec's sentence, and left byte for byte as it was.
    #[test]
    fn an_unusable_user_file_is_refused_everywhere_and_left_byte_identical() {
        let rig = Rig::new("bad-file");
        let source = rig.source();
        let not_json = format!(
            "{} is not valid JSON; fix or delete it",
            rig.user_file().display()
        );

        for bad in [
            "{ nope",
            "",
            "[]",
            "null",
            r#"{"mcpServers": []}"#,
            r#"{"mcpServers": null}"#,
            r#"{"mcpServers": "x"}"#,
        ] {
            rig.write_user(bad);
            for outcome in [
                list(&source).map(|_| ()),
                save(&source, "s", &stdio("run", &[("K", secret("TOP-SECRET"))])),
                remove(&source, "s"),
            ] {
                match outcome {
                    Err(SettingsError::File(message)) => {
                        assert_eq!(message, not_json, "{bad:?}");
                        assert!(!message.contains("TOP-SECRET"));
                    }
                    other => panic!("{bad:?}: expected a file refusal, got {other:?}"),
                }
            }
            assert_eq!(
                rig.user_bytes(),
                bad.as_bytes(),
                "{bad:?} must be untouched"
            );
        }

        // Valid JSON, right outer shape, an entry the loader cannot type.
        let mistyped = r#"{"mcpServers": {"a": {"command": 5}}}"#;
        rig.write_user(mistyped);
        let loader = format!(
            "{} has a server entry the loader cannot read; fix or delete it",
            rig.user_file().display()
        );
        for outcome in [
            list(&source).map(|_| ()),
            save(&source, "s", &stdio("run", &[])),
            remove(&source, "a"),
        ] {
            assert_eq!(outcome, Err(SettingsError::File(loader.clone())));
        }
        assert_eq!(rig.user_bytes(), mistyped.as_bytes());
    }

    /// A user file that exists but cannot be read (a directory in its place) is refused, not
    /// replaced.
    #[test]
    fn an_unreadable_user_path_is_refused_not_replaced() {
        let rig = Rig::new("unreadable");
        std::fs::create_dir(rig.user_file()).expect("a directory where the file goes");

        for outcome in [
            list(&rig.source()).map(|_| ()),
            save(&rig.source(), "s", &stdio("run", &[])),
        ] {
            match outcome {
                Err(SettingsError::File(message)) => {
                    assert!(message.contains("cannot be read"), "{message}");
                    assert!(message.contains("fix or delete it"), "{message}");
                }
                other => panic!("expected a file refusal, got {other:?}"),
            }
        }
        assert!(rig.user_file().is_dir(), "the directory is still there");
    }

    /// An unparseable PROJECT or flag file is not the user's to be refused for: `list` still
    /// answers, with that scope contributing nothing.
    #[test]
    fn an_unparseable_project_file_contributes_no_entries_and_list_still_answers() {
        let rig = Rig::new("bad-project");
        rig.write_user(r#"{"mcpServers": {"mine": {"command": "m"}}}"#);
        rig.write_project("{ not json");

        let listing = list(&rig.source()).expect("lists");
        assert_eq!(names(&listing), vec![("mine".to_string(), McpScope::User)]);
    }

    // ---- list ----

    /// No file anywhere: an empty roster and the absolute user path, which does not exist yet.
    #[test]
    fn list_with_nothing_configured_is_empty_and_names_the_user_file() {
        let rig = Rig::new("list-empty");
        let listing = list(&rig.source()).expect("lists");
        assert!(listing.servers.is_empty());
        assert_eq!(listing.path, rig.user_file().display().to_string());
        assert!(Path::new(&listing.path).is_absolute());
        assert!(!rig.user_file().exists(), "list creates nothing");
    }

    /// Every entry of every scope, sorted by name then scope; a name defined at several scopes is
    /// listed once per scope, the lower ones `overridden_by` the HIGHEST scope that defines it.
    #[test]
    fn list_orders_by_name_then_scope_and_marks_what_a_higher_scope_hides() {
        let rig = Rig::new("list-order");
        rig.write_user(
            r#"{"mcpServers": {"zeta": {"command": "z"}, "shared": {"command": "u"},
                "everywhere": {"command": "u"}}}"#,
        );
        rig.write_project(
            r#"{"mcpServers": {"shared": {"command": "p"}, "everywhere": {"command": "p"},
                "alpha": {"url": "https://a.example/"}}}"#,
        );
        let flag = rig.project.path.join("flag.json");
        std::fs::write(&flag, r#"{"mcpServers": {"everywhere": {"command": "f"}}}"#).unwrap();

        let listing = list(&rig.source_with(Some(&flag), &[])).expect("lists");
        let rows: Vec<(&str, McpScope, Option<McpScope>)> = listing
            .servers
            .iter()
            .map(|v| (v.name.as_str(), v.scope, v.overridden_by))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("alpha", McpScope::Project, None),
                ("everywhere", McpScope::User, Some(McpScope::Flag)),
                ("everywhere", McpScope::Project, Some(McpScope::Flag)),
                ("everywhere", McpScope::Flag, None),
                ("shared", McpScope::User, Some(McpScope::Project)),
                ("shared", McpScope::Project, None),
                ("zeta", McpScope::User, None),
            ]
        );
        assert_eq!(
            listing.servers[0].url.as_deref(),
            Some("https://a.example/")
        );
    }

    /// `problem` is the resolver's own reason for the entry in effect — here an unset `${VAR}` —
    /// and is `None` for an overridden entry even when that entry would have one, and for a
    /// healthy one.
    #[test]
    fn list_reports_the_resolvers_reason_for_the_effective_entry_only() {
        let rig = Rig::new("list-problem");
        rig.write_user(
            r#"{"mcpServers": {
                "broken": {"command": "run", "args": ["${MCP_SETTINGS_TEST_UNSET}"]},
                "hidden": {"command": "${MCP_SETTINGS_TEST_UNSET}"},
                "fine": {"command": "ok"},
                "both": {"command": "x", "url": "https://a.example/"}
            }}"#,
        );
        rig.write_project(r#"{"mcpServers": {"hidden": {"command": "fine-now"}}}"#);

        let listing = list(&rig.source()).expect("lists");
        let problem = |name: &str, scope: McpScope| -> Option<String> {
            listing
                .servers
                .iter()
                .find(|v| v.name == name && v.scope == scope)
                .unwrap_or_else(|| panic!("{name} at {scope:?} is listed"))
                .problem
                .clone()
        };

        let broken = problem("broken", McpScope::User).expect("an unset variable is a problem");
        assert!(broken.contains("MCP_SETTINGS_TEST_UNSET"), "{broken}");
        assert_eq!(problem("fine", McpScope::User), None);
        assert_eq!(
            problem("hidden", McpScope::User),
            None,
            "an overridden entry runs nothing, so it has no problem"
        );
        assert_eq!(problem("hidden", McpScope::Project), None);
        let both = problem("both", McpScope::User).expect("both transports is a problem");
        assert!(both.contains("command") && both.contains("url"), "{both}");

        // A variable that IS set clears the problem.
        let listing =
            list(&rig.source_with(None, &[("MCP_SETTINGS_TEST_UNSET", "v")])).expect("lists");
        assert!(
            listing
                .servers
                .iter()
                .find(|v| v.name == "broken")
                .unwrap()
                .problem
                .is_none()
        );
    }

    // ---- secrets ----

    /// A value goes in and never comes back out: after saves carrying secrets, no listing — in
    /// `Debug` or as the wire frame — and no refusal holds any of them.
    #[test]
    fn no_secret_value_appears_in_any_listing_or_error() {
        let rig = Rig::new("secrets");
        let source = rig.source();
        let env_secret = "SECRET-ENV-VALUE-123";
        let header_secret = "SECRET-HEADER-VALUE-456";
        let typo_secret = "SECRET-IN-THE-WRONG-FIELD-789";
        // A secret pasted into the header-NAME field, with the `Name: value` shape people copy.
        let wrong_field_header = format!("Authorization: {typo_secret}");

        save(
            &source,
            "local",
            &stdio("run", &[("TOKEN", secret(env_secret))]),
        )
        .unwrap();
        save(
            &source,
            "remote",
            &http(
                "https://a.example/",
                &[("Authorization", secret(header_secret))],
            ),
        )
        .unwrap();

        let mut rendered = Vec::new();
        let listing = list(&source).unwrap();
        rendered.push(format!("{:?}", listing.servers));
        rendered.push(
            serde_json::to_string(&hephaestus_protocol::Response::McpServers {
                path: listing.path.clone(),
                servers: listing.servers.clone(),
            })
            .unwrap(),
        );

        // Refusals: a bad shape, a bad name, a typo'd key carrying a secret, a missing null.
        let refused = [
            save(
                &source,
                "bad name",
                &stdio("run", &[("TOKEN", secret(env_secret))]),
            ),
            save(
                &source,
                "both",
                &McpServerInput {
                    url: Some("https://a.example/".to_string()),
                    ..stdio("run", &[("TOKEN", secret(env_secret))])
                },
            ),
            save(
                &source,
                "s",
                &stdio("run", &[(typo_secret, secret(env_secret))]),
            ),
            save(
                &source,
                "s",
                &http(
                    "https://a.example/",
                    &[(wrong_field_header.as_str(), secret(header_secret))],
                ),
            ),
            save(&source, "s", &stdio("run", &[("NEW", None)])),
            remove(&source, "nowhere"),
        ];
        for outcome in refused {
            rendered.push(outcome.expect_err("each is a refusal").to_string());
        }

        for text in &rendered {
            for leak in [env_secret, header_secret, typo_secret] {
                assert!(!text.contains(leak), "{leak} leaked into: {text}");
            }
        }
    }

    /// The listing names `env` and header KEYS, sorted — the whole of what leaves the file.
    #[test]
    fn a_listing_carries_key_names_sorted_and_no_values() {
        let rig = Rig::new("list-keys");
        rig.write_user(
            r#"{"mcpServers": {
                "l": {"command": "c", "env": {"B": "SECRET-b", "A": "SECRET-a"}},
                "r": {"url": "https://a.example/", "headers": {"Z-Header": "SECRET-z", "A-Header": "SECRET-y"}}
            }}"#,
        );
        let listing = list(&rig.source()).unwrap();
        let local = &listing.servers[0];
        let remote = &listing.servers[1];
        assert_eq!(local.env_keys, vec!["A", "B"]);
        assert!(local.header_keys.is_empty());
        assert_eq!(remote.header_keys, vec!["A-Header", "Z-Header"]);
        assert!(
            !format!("{listing_servers:?}", listing_servers = listing.servers).contains("SECRET")
        );
    }
}
