//! The web-search key store (docs/design/websearch.md, brief S4): where a Tavily API key lives on
//! disk, and the one door the daemon reads it through.
//!
//! # The file
//!
//! `<state dir>/credentials.json`, mode `0600` in a `0700` directory, holding
//! `{"web_search":{"tavily_api_key":"tvly-…"}}`. The state directory is `$HEPH_STATE_DIR`, else
//! `~/.hephaestus`; like `crate::mcp_pins`, this module is handed the resolved path and resolves
//! nothing itself. The key is never stored in the project folder, so it cannot be committed. A
//! missing file means no key. Fields this module does not own (another top-level field, another
//! `web_search` field) survive every save, so a later provider's key written by a newer build is
//! not lost by an older one.
//!
//! # The environment wins
//!
//! `TAVILY_API_KEY` (trimmed; empty or whitespace is unset) is read **once**, when the store is
//! built, and beats the file. The file is re-read on every call, so a key saved by `hephaestus
//! configure web-search` reaches the next session of a daemon that is already running.
//!
//! # Refused, not repaired
//!
//! Reading refuses a file that is a symlink, is not a regular file, is owned by another user, or
//! has any group or other permission bit, and the message names the one command that fixes the
//! mode (`chmod 600 <path>`). A save refuses the same files, because it must read the old one to
//! keep its other fields. These are the checks `PinStore::open` makes on `mcp-approvals.json`
//! (`mcp_pins.rs`), copied with the caveat that module records for its own copy: `server` cannot
//! call `gateway`'s version (the dependency runs the other way), and `mcp_pins`'s helpers are
//! private. Two additions: the file is opened once and the open handle is compared with the path
//! that was checked, so a swap between the check and the read is refused too; and a missing or
//! too-open state directory is created or tightened to `0700` the way `crates/cli`'s
//! `ensure_pins_dir_is_owner_only` treats the same directory (a symlink there is refused, as
//! `PinStore::open` refuses it).
//!
//! # A key never leaves through an error
//!
//! No [`CredentialError`] variant holds a string that could be, or contain, a key: the fields are
//! paths, numbers, a rule and fixed sentences. A parse failure never carries `serde_json`'s own
//! message, which quotes the offending value (`invalid type: string "tvly-…"`). [`ApiKey`] prints
//! `ApiKey([redacted])` under both `Debug` and `Display`, and [`CredentialStore`]'s hand-written
//! `Debug` says only whether an environment key was seen.

use std::error::Error;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

/// The credentials file's name inside the state directory.
// PROVENANCE: docs/design/websearch.md, "Names": `<state root>/credentials.json`.
pub const CREDENTIALS_FILE_NAME: &str = "credentials.json";

/// The environment variable that overrides the file's Tavily key.
// PROVENANCE: docs/design/websearch.md, "Names": env override `TAVILY_API_KEY`.
pub const TAVILY_API_KEY_ENV: &str = "TAVILY_API_KEY";

/// The longest key accepted, in bytes, after trimming.
// PROVENANCE: brief S4's rule ("trimmed, 1-256 bytes"): far above the length of any real API key
// and far below a pasted file, so a wrong paste is refused at the door instead of stored.
const MAX_KEY_BYTES: usize = 256;

/// The top-level field that holds the web-search settings.
// PROVENANCE: docs/design/websearch.md, "Names": `{"web_search":{"tavily_api_key":"tvly-…"}}`.
const SECTION: &str = "web_search";

/// The field inside [`SECTION`] that holds the Tavily key.
// PROVENANCE: the same line of docs/design/websearch.md as [`SECTION`].
const TAVILY_FIELD: &str = "tavily_api_key";

/// `credentials.json` is not JSON (a fixed sentence: the file's contents are never quoted).
const NOT_JSON: &str = "is not valid JSON";
/// `credentials.json` is JSON but not an object at the top level.
const NOT_AN_OBJECT: &str = "is not a JSON object";
/// The `web_search` entry exists and is not an object.
const SECTION_NOT_AN_OBJECT: &str = "has a web_search entry that is not an object";
/// The `tavily_api_key` entry exists and is not a string.
const KEY_NOT_A_STRING: &str = "has a tavily_api_key that is not a string";

/// A JSON object, in the order `serde_json` keeps it (sorted: this workspace does not enable
/// `preserve_order`, so a rewritten file lists its fields alphabetically).
type JsonMap = serde_json::Map<String, Value>;

/// Distinguishes the scratch files of two saves (or two probes) in one process.
static SCRATCH_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A provider API key. Opaque on purpose: `Debug` and `Display` print `ApiKey([redacted])`, so a
/// key cannot reach a log, an event or an error string by being formatted. The one way to the
/// text is [`expose`](Self::expose), for the one place that sends it: the `Authorization` header
/// of the provider request.
#[derive(Clone)]
pub struct ApiKey(String);

impl ApiKey {
    /// The key itself. Send it only as the provider's `Authorization` header, over https.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey([redacted])")
    }
}

impl fmt::Display for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey([redacted])")
    }
}

/// Where a configured key came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    /// The `TAVILY_API_KEY` environment variable.
    Env,
    /// The credentials file.
    File,
}

/// Whether a key is configured and where it comes from; never the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyStatus {
    /// `true` when a usable key exists.
    pub configured: bool,
    /// Where it comes from: `Some` exactly when `configured`.
    pub source: Option<KeySource>,
}

/// The rule a key broke. Only the rule is ever reported, never the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyRule {
    /// Nothing is left after trimming.
    Empty,
    /// Longer than 256 bytes after trimming.
    TooLong,
    /// Whitespace inside the key.
    Whitespace,
    /// A control character inside the key.
    ControlCharacter,
}

impl fmt::Display for KeyRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyRule::Empty => f.write_str("is empty"),
            KeyRule::TooLong => write!(f, "is longer than {MAX_KEY_BYTES} bytes"),
            KeyRule::Whitespace => f.write_str("contains whitespace"),
            KeyRule::ControlCharacter => f.write_str("contains a control character"),
        }
    }
}

/// Why the state directory was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateDirectoryProblem {
    /// The path is a symlink. Never followed.
    Symlink,
    /// The path exists and is not a directory.
    NotADirectory,
}

impl fmt::Display for StateDirectoryProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StateDirectoryProblem::Symlink => f.write_str("is a symlink"),
            StateDirectoryProblem::NotADirectory => f.write_str("exists and is not a directory"),
        }
    }
}

/// Why the store could not read or write a key. No variant holds a key (this module's top doc).
#[derive(Debug)]
pub enum CredentialError {
    /// [`CredentialStore::set_tavily_key`] was handed a key that breaks a rule.
    InvalidKey {
        /// The rule it broke.
        rule: KeyRule,
    },
    /// `TAVILY_API_KEY` is set and breaks a rule. Not a silent fall back to the file: a
    /// misconfigured override is reported, not skipped.
    InvalidEnvKey {
        /// The rule it broke.
        rule: KeyRule,
    },
    /// The key stored in the file breaks a rule.
    InvalidStoredKey {
        /// The credentials file.
        path: PathBuf,
        /// The rule it broke.
        rule: KeyRule,
    },
    /// The state directory is a symlink or not a directory.
    StateDirectory {
        /// The state directory.
        path: PathBuf,
        /// What is wrong with it.
        problem: StateDirectoryProblem,
    },
    /// The credentials file is a symlink or not a regular file.
    NotARegularFile {
        /// The credentials file.
        path: PathBuf,
    },
    /// The credentials file has a group or other permission bit. Refused, not repaired.
    LoosePermissions {
        /// The credentials file.
        path: PathBuf,
        /// The offending mode, masked to the permission bits.
        mode: u32,
    },
    /// The credentials file is owned by another user.
    WrongOwner {
        /// The credentials file.
        path: PathBuf,
        /// The file's owner.
        owner_uid: u32,
        /// This process's own uid.
        current_uid: u32,
    },
    /// The credentials file is not the expected JSON. Its contents are never quoted.
    Malformed {
        /// The credentials file.
        path: PathBuf,
        /// A fixed sentence fragment saying what is wrong.
        what: &'static str,
    },
    /// Any other I/O failure.
    Io {
        /// The path the failing operation was on.
        path: PathBuf,
        /// The underlying OS error.
        source: io::Error,
    },
}

/// `path` as ONE shell word, for the `chmod` an error asks the user to paste: bare when it is made
/// only of characters no shell splits or expands, single-quoted otherwise.
///
/// Copied from `mcp_pins::shell_word` (itself copied from `gateway::registry`), cited rather than
/// re-derived for the reason that module gives; a state directory under `~/Library/Application
/// Support` is a realistic `$HEPH_STATE_DIR`, and `chmod 600 /a b/credentials.json` would fail on
/// the space.
fn shell_word(path: &Path) -> String {
    let text = path.to_string_lossy();
    let bare = !text.is_empty()
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'/' | b'.' | b'-' | b'_' | b'+' | b'@' | b':' | b',' | b'='
                )
        });
    if bare {
        text.into_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CredentialError::InvalidKey { rule } => {
                write!(f, "the key was not saved: it {rule}")
            }
            CredentialError::InvalidEnvKey { rule } => write!(
                f,
                "{TAVILY_API_KEY_ENV} is set but is not a usable key: it {rule} \
                 (unset it or correct it)"
            ),
            CredentialError::InvalidStoredKey { path, rule } => write!(
                f,
                "{}: the saved key is not usable: it {rule} (save it again with \
                 `hephaestus configure web-search`)",
                path.display()
            ),
            CredentialError::StateDirectory { path, problem } => write!(
                f,
                "{}: the state directory {problem}; refused (point HEPH_STATE_DIR at the real \
                 directory)",
                path.display()
            ),
            CredentialError::NotARegularFile { path } => write!(
                f,
                "{}: exists and is not a regular file (a symlink is never followed); refused, \
                 not repaired — remove it and save the key again",
                path.display()
            ),
            CredentialError::LoosePermissions { path, mode } => write!(
                f,
                "{}: mode {mode:03o} lets other users read or write it; refused, not repaired — \
                 fix it with: chmod 600 {}",
                path.display(),
                shell_word(path)
            ),
            CredentialError::WrongOwner {
                path,
                owner_uid,
                current_uid,
            } => write!(
                f,
                "{}: owned by uid {owner_uid}, not by you (uid {current_uid}); refused",
                path.display()
            ),
            CredentialError::Malformed { path, what } => write!(
                f,
                "{}: {what} (its contents are not shown); fix it or delete it",
                path.display()
            ),
            CredentialError::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl Error for CredentialError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            CredentialError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// The key store: the environment's Tavily key (read once, here) and the credentials file in the
/// state directory (re-read on every call). Holds no open handle and does no I/O until asked.
pub struct CredentialStore {
    /// The resolved state directory; `credentials.json` lives directly inside it.
    state_dir: PathBuf,
    /// `TAVILY_API_KEY`, trimmed, `None` when unset or blank. Validated when used, because
    /// [`CredentialStore::new`] cannot fail.
    env_key: Option<ApiKey>,
    /// This process's uid, learned on first need by [`probe_uid`] and kept (a process's uid does
    /// not change), so the owner check costs one scratch file per store, not one per call.
    uid: OnceLock<u32>,
}

/// Hand-written, not derived: the derived `Debug` would print `env_key`'s field, and although
/// [`ApiKey`] redacts itself, a store has no reason to say more than whether an override exists.
impl fmt::Debug for CredentialStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CredentialStore")
            .field("state_dir", &self.state_dir)
            .field("env_key_set", &self.env_key.is_some())
            .finish()
    }
}

impl CredentialStore {
    /// A store over `state_dir`, asking `env` for `TAVILY_API_KEY` exactly once, now. No other
    /// I/O: the directory need not exist.
    pub fn new(state_dir: &Path, env: &dyn Fn(&str) -> Option<String>) -> Self {
        let env_key = env(TAVILY_API_KEY_ENV)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .map(ApiKey);
        CredentialStore {
            state_dir: state_dir.to_path_buf(),
            env_key,
            uid: OnceLock::new(),
        }
    }

    /// The configured Tavily key and where it came from. The environment wins; otherwise the
    /// file is read afresh. `Ok(None)` is "no key anywhere" (a missing file is not an error).
    pub fn tavily_key(&self) -> Result<Option<(ApiKey, KeySource)>, CredentialError> {
        if let Some(key) = &self.env_key {
            validate_key(key.expose()).map_err(|rule| CredentialError::InvalidEnvKey { rule })?;
            return Ok(Some((key.clone(), KeySource::Env)));
        }
        let Some(document) = self.read_document()? else {
            return Ok(None);
        };
        let key = stored_key(&document, &self.path())?;
        Ok(key.map(|key| (key, KeySource::File)))
    }

    /// Whether a key is configured and from where; never the key. Fails exactly when
    /// [`tavily_key`](Self::tavily_key) does.
    pub fn status(&self) -> Result<KeyStatus, CredentialError> {
        Ok(match self.tavily_key()? {
            Some((_, source)) => KeyStatus {
                configured: true,
                source: Some(source),
            },
            None => KeyStatus {
                configured: false,
                source: None,
            },
        })
    }

    /// Saves `key` (trimmed; 1-256 bytes; no whitespace or control character) as the Tavily key:
    /// creates the state directory `0700` if missing, writes a `0600` scratch file beside the
    /// target, syncs it and renames it over `credentials.json`. Other fields of an existing file
    /// are kept. An existing file this module would refuse to read is refused here too, and left
    /// as it was.
    pub fn set_tavily_key(&self, key: &str) -> Result<(), CredentialError> {
        // First, so a refused key creates no directory and no file.
        let key = validate_key(key).map_err(|rule| CredentialError::InvalidKey { rule })?;
        self.ensure_state_dir()?;
        let path = self.path();
        let mut document = self.read_document()?.unwrap_or_default();
        web_search_section(&mut document, &path)?
            .insert(TAVILY_FIELD.to_owned(), Value::String(key.to_owned()));
        self.write_document(&document)
    }

    /// Removes the Tavily key from the file: the `web_search` entry goes when that leaves it
    /// empty, and the file goes when nothing at all is left. No file is not an error. The
    /// environment variable is not touched, and cannot be.
    pub fn clear_tavily_key(&self) -> Result<(), CredentialError> {
        let Some(mut document) = self.read_document()? else {
            return Ok(());
        };
        let removed = match document.get_mut(SECTION) {
            Some(Value::Object(section)) => section.remove(TAVILY_FIELD).is_some(),
            _ => false,
        };
        // A `web_search` entry the removal left empty goes with it.
        if removed && matches!(document.get(SECTION), Some(Value::Object(s)) if s.is_empty()) {
            document.remove(SECTION);
        }
        let path = self.path();
        if document.is_empty() {
            return match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                // Removed under us: the outcome asked for.
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(source) => Err(io_error(&path, source)),
            };
        }
        // Nothing to take out of a file that holds other things: leave it byte for byte.
        if removed {
            self.write_document(&document)
        } else {
            Ok(())
        }
    }
}

/// The private half of the store: the path, the owner check, and the three file operations.
impl CredentialStore {
    /// `<state dir>/credentials.json`.
    fn path(&self) -> PathBuf {
        self.state_dir.join(CREDENTIALS_FILE_NAME)
    }

    /// This process's uid, probed on first need and then kept.
    fn current_uid(&self) -> Result<u32, CredentialError> {
        if let Some(uid) = self.uid.get() {
            return Ok(*uid);
        }
        let uid = probe_uid(&self.state_dir).map_err(|source| io_error(&self.state_dir, source))?;
        Ok(*self.uid.get_or_init(|| uid))
    }

    /// The credentials file as a JSON object, after every check in this module's top doc.
    /// `Ok(None)` when there is no file.
    fn read_document(&self) -> Result<Option<JsonMap>, CredentialError> {
        let path = self.path();
        let checked = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(io_error(&path, source)),
        };
        if checked.file_type().is_symlink() || !checked.is_file() {
            return Err(CredentialError::NotARegularFile { path });
        }
        let mode = checked.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(CredentialError::LoosePermissions { path, mode });
        }
        let current_uid = self.current_uid()?;
        if checked.uid() != current_uid {
            return Err(CredentialError::WrongOwner {
                path,
                owner_uid: checked.uid(),
                current_uid,
            });
        }
        let mut file = File::open(&path).map_err(|source| io_error(&path, source))?;
        let opened = file.metadata().map_err(|source| io_error(&path, source))?;
        // The file opened is the file checked: the path was not swapped in between.
        if (opened.dev(), opened.ino()) != (checked.dev(), checked.ino()) {
            return Err(CredentialError::NotARegularFile { path });
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|source| io_error(&path, source))?;
        // `serde_json`'s own error text is dropped on purpose (this module's top doc).
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(document)) => Ok(Some(document)),
            Ok(_) => Err(CredentialError::Malformed {
                path,
                what: NOT_AN_OBJECT,
            }),
            Err(_) => Err(CredentialError::Malformed {
                path,
                what: NOT_JSON,
            }),
        }
    }

    /// Makes sure the state directory exists and is private: a missing one is created `0700` (its
    /// parents the ordinary way); one other users can open is tightened to `0700`, best effort (a
    /// directory this process does not own keeps its mode, and the file's own checks still
    /// apply); a symlink or a non-directory is refused.
    fn ensure_state_dir(&self) -> Result<(), CredentialError> {
        let dir = &self.state_dir;
        match fs::symlink_metadata(dir) {
            Ok(meta) => {
                let problem = if meta.file_type().is_symlink() {
                    Some(StateDirectoryProblem::Symlink)
                } else if !meta.is_dir() {
                    Some(StateDirectoryProblem::NotADirectory)
                } else {
                    None
                };
                if let Some(problem) = problem {
                    return Err(CredentialError::StateDirectory {
                        path: dir.clone(),
                        problem,
                    });
                }
                if meta.permissions().mode() & 0o077 != 0 {
                    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
                }
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if let Some(parent) = dir.parent() {
                    fs::create_dir_all(parent).map_err(|source| io_error(parent, source))?;
                }
                match DirBuilder::new().mode(0o700).create(dir) {
                    Ok(()) => Ok(()),
                    // A concurrent save made it between the check above and here.
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
                    Err(source) => Err(io_error(dir, source)),
                }
            }
            Err(source) => Err(io_error(dir, source)),
        }
    }

    /// Writes `document` as the credentials file through [`write_private_file`]: a reader sees
    /// the old file or the new one and never half of either.
    fn write_document(&self, document: &JsonMap) -> Result<(), CredentialError> {
        let path = self.path();
        let mut bytes = serde_json::to_vec(document).expect("a JSON object always serializes");
        bytes.push(b'\n');
        write_private_file(&path, &bytes).map_err(|source| io_error(&path, source))
    }
}

/// Writes `bytes` as the file `path`, atomically and private: a `0600` scratch file beside it
/// (`.<file name>.<pid>.<n>.tmp`, in the same directory so the rename cannot cross a filesystem),
/// synced, then renamed over the target — so a reader sees the old file or the new one and never
/// half of either, and the result is `0600` whatever the umask or the old file's mode was. The
/// scratch file is removed on any failure: it may hold a key, and none is left behind.
///
/// The one writer for every file this crate keeps secrets in: `credentials.json` (above) and, since
/// docs/design/mcp.md §14, the user-scope `mcp.json` (`crate::mcp_settings`), whose `env` and
/// header values are tokens. Creating or checking the directory stays each caller's own business.
pub(crate) fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let Some(name) = path.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path has no file name",
        ));
    };
    let scratch = path.with_file_name(format!(
        ".{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&scratch)?;
        // The mode above is cut by the umask; make it exactly `0600` whatever that was.
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&scratch, path)
    })();
    if written.is_err() {
        // Never leave a key-bearing scratch file behind.
        let _ = fs::remove_file(&scratch);
    }
    written
}

/// An [`CredentialError::Io`] for `path`.
fn io_error(path: &Path, source: io::Error) -> CredentialError {
    CredentialError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// This process's uid, learned without `libc` (this crate forbids `unsafe`): create a scratch file
/// in `dir` and read its owner back. The same trick as `mcp_pins::current_uid`, with
/// `create_new` so a path someone planted is never opened, and with the scratch file removed
/// whether or not the read succeeded.
fn probe_uid(dir: &Path) -> io::Result<u32> {
    let probe = dir.join(format!(
        ".{CREDENTIALS_FILE_NAME}.uid-probe.{}.{}",
        std::process::id(),
        SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&probe)?;
    let owner = file.metadata().map(|meta| meta.uid());
    drop(file);
    let _ = fs::remove_file(&probe);
    owner
}

/// The Tavily key in `document`, trimmed and checked. `Ok(None)` when there is none (absent,
/// `null`, or blank); an error when an entry has the wrong type or the key breaks a rule.
fn stored_key(document: &JsonMap, path: &Path) -> Result<Option<ApiKey>, CredentialError> {
    let malformed = |what| CredentialError::Malformed {
        path: path.to_path_buf(),
        what,
    };
    let section = match document.get(SECTION) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(section)) => section,
        Some(_) => return Err(malformed(SECTION_NOT_AN_OBJECT)),
    };
    let raw = match section.get(TAVILY_FIELD) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(raw)) => raw,
        Some(_) => return Err(malformed(KEY_NOT_A_STRING)),
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let key = validate_key(raw).map_err(|rule| CredentialError::InvalidStoredKey {
        path: path.to_path_buf(),
        rule,
    })?;
    Ok(Some(ApiKey(key.to_owned())))
}

/// The `web_search` object of `document` for writing: created when absent or `null`, an error
/// when the entry exists and is anything but an object.
fn web_search_section<'a>(
    document: &'a mut JsonMap,
    path: &Path,
) -> Result<&'a mut JsonMap, CredentialError> {
    let entry = document.entry(SECTION).or_insert(Value::Null);
    if entry.is_null() {
        *entry = Value::Object(JsonMap::new());
    }
    match entry {
        Value::Object(section) => Ok(section),
        _ => Err(CredentialError::Malformed {
            path: path.to_path_buf(),
            what: SECTION_NOT_AN_OBJECT,
        }),
    }
}

/// Trims `raw` and checks the key rules, returning the key to store or send.
fn validate_key(raw: &str) -> Result<&str, KeyRule> {
    let key = raw.trim();
    if key.is_empty() {
        Err(KeyRule::Empty)
    } else if key.len() > MAX_KEY_BYTES {
        Err(KeyRule::TooLong)
    } else if key.chars().any(char::is_whitespace) {
        Err(KeyRule::Whitespace)
    } else if key.chars().any(char::is_control) {
        Err(KeyRule::ControlCharacter)
    } else {
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::ffi::OsString;

    /// A key-shaped string every leak assertion looks for.
    const SECRET: &str = "tvly-SECRET-0123456789abcdef";

    /// What a valid file holding [`SECRET`] looks like on disk.
    const VALID_FILE: &str = r#"{"web_search":{"tavily_api_key":"tvly-SECRET-0123456789abcdef"}}"#;

    /// A fresh directory under the system temp dir, removed on drop — no `tempfile` dependency
    /// (the same recipe `hephaestus-cli`'s `state.rs` tests use). Uniqueness comes from the
    /// process id, the wall clock and a per-process counter.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> TempDir {
            let n = SCRATCH_COUNTER.fetch_add(1, Ordering::Relaxed);
            let now_ns = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock is before the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "hephaestus-credentials-test-{label}-{}-{now_ns}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create the test directory");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod 700");
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn no_env(_name: &str) -> Option<String> {
        None
    }

    fn store_in(dir: &Path) -> CredentialStore {
        CredentialStore::new(dir, &no_env)
    }

    fn store_with_env(dir: &Path, value: &str) -> CredentialStore {
        CredentialStore::new(dir, &|name| {
            (name == TAVILY_API_KEY_ENV).then(|| value.to_owned())
        })
    }

    /// Writes `contents` as the credentials file in `dir` (made `0700` if missing), at `mode`.
    fn put(dir: &Path, contents: &str, mode: u32) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join(CREDENTIALS_FILE_NAME);
        fs::write(&path, contents).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    /// The key and its source as plain values, for `assert_eq!` (`ApiKey` has no `PartialEq`).
    fn key_of(store: &CredentialStore) -> Option<(String, KeySource)> {
        store
            .tavily_key()
            .unwrap()
            .map(|(key, source)| (key.expose().to_owned(), source))
    }

    /// No rendering of `err` — `Display`, `Debug`, or its `source()` chain — holds `secret`.
    fn assert_clean(err: &CredentialError, secret: &str) {
        let mut rendered = vec![format!("{err}"), format!("{err:?}"), format!("{err:#?}")];
        if let Some(source) = err.source() {
            rendered.push(format!("{source}"));
            rendered.push(format!("{source:?}"));
        }
        for text in rendered {
            assert!(!text.contains(secret), "an error printed the key: {text}");
        }
    }

    // -- `write_private_file`, the writer the credentials file and `mcp.json` share -----------

    /// The shared writer: the target ends `0600` with exactly the bytes given — replacing a looser
    /// file — and no scratch file is left beside it.
    #[test]
    fn write_private_file_replaces_atomically_and_privately_and_leaves_no_scratch_file() {
        let base = TempDir::new("shared-writer");
        let path = base.path().join("some.json");
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        write_private_file(&path, b"new bytes").expect("the write succeeds");

        assert_eq!(fs::read(&path).unwrap(), b"new bytes");
        assert_eq!(mode_of(&path), 0o600);
        let names: Vec<String> = fs::read_dir(base.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["some.json"], "no scratch file is left");
    }

    /// A write that fails at the rename (a non-empty directory where the file goes) is an error and
    /// takes its scratch file with it: a key-bearing file is never left behind. A path with no file
    /// name is refused before anything is created.
    #[test]
    fn write_private_file_removes_its_scratch_file_when_it_fails() {
        let base = TempDir::new("shared-writer-fails");
        let path = base.path().join("target");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("occupant"), b"x").unwrap();

        assert!(write_private_file(&path, b"secret").is_err());
        let names: Vec<String> = fs::read_dir(base.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec!["target"],
            "the failed write left nothing beside it"
        );

        let err = write_private_file(Path::new("/"), b"secret").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    // -- the happy path -----------------------------------------------------------------------

    #[test]
    fn credentials_set_then_read_round_trips_in_a_private_file_and_directory() {
        let base = TempDir::new("round-trip");
        // Nested and missing on purpose: the store makes the whole path, the last part `0700`.
        let dir = base.path().join("a").join("state");
        let store = store_in(&dir);
        assert_eq!(key_of(&store), None);

        store.set_tavily_key(SECRET).unwrap();

        assert_eq!(key_of(&store), Some((SECRET.to_owned(), KeySource::File)));
        assert_eq!(
            store.status().unwrap(),
            KeyStatus {
                configured: true,
                source: Some(KeySource::File)
            }
        );
        let file = dir.join(CREDENTIALS_FILE_NAME);
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&file), 0o600);
        // The spec's shape, and nothing else in the directory: no scratch file left behind.
        assert_eq!(
            read_json(&file),
            json!({"web_search": {"tavily_api_key": SECRET}})
        );
        let names: Vec<OsString> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![OsString::from(CREDENTIALS_FILE_NAME)]);
    }

    #[test]
    fn credentials_a_second_save_replaces_the_first_and_leaves_no_scratch_file() {
        let base = TempDir::new("replace");
        let dir = base.path().join("state");
        let store = store_in(&dir);
        store.set_tavily_key("tvly-one").unwrap();
        store.set_tavily_key("tvly-two").unwrap();
        assert_eq!(
            key_of(&store),
            Some(("tvly-two".to_owned(), KeySource::File))
        );
        assert_eq!(mode_of(&dir.join(CREDENTIALS_FILE_NAME)), 0o600);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn credentials_a_missing_file_is_no_key_and_new_does_no_io() {
        let base = TempDir::new("missing");
        let dir = base.path().join("never-created");
        let store = store_in(&dir);
        assert!(!dir.exists(), "`new` must not touch the disk");
        assert_eq!(key_of(&store), None);
        assert_eq!(
            store.status().unwrap(),
            KeyStatus {
                configured: false,
                source: None
            }
        );
        assert!(!dir.exists(), "reading must not create the directory");
    }

    #[test]
    fn credentials_the_file_is_re_read_on_every_call() {
        let base = TempDir::new("reread");
        let dir = base.path().join("state");
        let daemon = store_in(&dir);
        assert_eq!(key_of(&daemon), None);
        // Another process (the cli) saves a key; the running store sees it with no restart.
        store_in(&dir).set_tavily_key(SECRET).unwrap();
        assert_eq!(key_of(&daemon), Some((SECRET.to_owned(), KeySource::File)));
        store_in(&dir).clear_tavily_key().unwrap();
        assert_eq!(key_of(&daemon), None);
    }

    // -- the environment ----------------------------------------------------------------------

    #[test]
    fn credentials_the_environment_wins_over_the_file() {
        let base = TempDir::new("env-wins");
        let dir = base.path().join("state");
        put(&dir, VALID_FILE, 0o600);

        let with_env = store_with_env(&dir, "  tvly-env-key \n");
        assert_eq!(
            key_of(&with_env),
            Some(("tvly-env-key".to_owned(), KeySource::Env))
        );
        assert_eq!(
            with_env.status().unwrap(),
            KeyStatus {
                configured: true,
                source: Some(KeySource::Env)
            }
        );
        // Without it, the file answers.
        assert_eq!(
            key_of(&store_in(&dir)),
            Some((SECRET.to_owned(), KeySource::File))
        );
        // The environment needs no file and no directory at all.
        let bare = store_with_env(&base.path().join("nowhere"), "tvly-env-key");
        assert_eq!(
            key_of(&bare),
            Some(("tvly-env-key".to_owned(), KeySource::Env))
        );
    }

    #[test]
    fn credentials_an_empty_or_blank_environment_value_is_unset() {
        let base = TempDir::new("env-blank");
        let dir = base.path().join("state");
        put(&dir, VALID_FILE, 0o600);
        for blank in ["", "   ", "\t\n"] {
            assert_eq!(
                key_of(&store_with_env(&dir, blank)),
                Some((SECRET.to_owned(), KeySource::File)),
                "{blank:?}"
            );
        }
        let none = base.path().join("none");
        assert_eq!(key_of(&store_with_env(&none, "  ")), None);
    }

    #[test]
    fn credentials_the_environment_is_asked_once_and_by_name() {
        let base = TempDir::new("env-once");
        let dir = base.path().join("state");
        let asked = Cell::new(0_usize);
        let env = |name: &str| {
            asked.set(asked.get() + 1);
            assert_eq!(name, TAVILY_API_KEY_ENV);
            Some("tvly-env-key".to_owned())
        };
        let store = CredentialStore::new(&dir, &env);
        for _ in 0..3 {
            store.tavily_key().unwrap();
            store.status().unwrap();
        }
        assert_eq!(asked.get(), 1, "the value is read once, at construction");
    }

    #[test]
    fn credentials_an_unusable_environment_key_is_an_error_not_a_silent_fall_back() {
        let base = TempDir::new("env-bad");
        let dir = base.path().join("state");
        // A good key in the file must NOT quietly replace a broken override.
        put(&dir, VALID_FILE, 0o600);
        let store = store_with_env(&dir, "tvly-SECRET-env bad");
        let err = store.tavily_key().unwrap_err();
        assert!(
            matches!(
                err,
                CredentialError::InvalidEnvKey {
                    rule: KeyRule::Whitespace
                }
            ),
            "{err}"
        );
        assert!(err.to_string().contains(TAVILY_API_KEY_ENV));
        assert_clean(&err, "tvly-SECRET");
        assert!(store.status().is_err());
    }

    // -- refusing a bad file ------------------------------------------------------------------

    #[test]
    fn credentials_refuses_a_file_any_other_user_could_read_or_write() {
        let base = TempDir::new("loose");
        for mode in [0o644, 0o640, 0o604, 0o660, 0o666, 0o602] {
            let dir = base.path().join(format!("state-{mode:o}"));
            let path = put(&dir, VALID_FILE, mode);
            let store = store_in(&dir);

            let err = store.tavily_key().unwrap_err();
            assert!(
                matches!(&err, CredentialError::LoosePermissions { mode: m, .. } if *m == mode),
                "{mode:o}: {err}"
            );
            let text = err.to_string();
            assert!(
                text.contains(&format!("chmod 600 {}", shell_word(&path))),
                "{text}"
            );
            assert!(text.contains(&path.display().to_string()), "{text}");
            assert_clean(&err, "tvly-SECRET");
            assert!(store.status().is_err());
            // Refused, not repaired: a save and a clear refuse it too, and nothing changes.
            assert!(matches!(
                store.set_tavily_key("tvly-new").unwrap_err(),
                CredentialError::LoosePermissions { .. }
            ));
            assert!(matches!(
                store.clear_tavily_key().unwrap_err(),
                CredentialError::LoosePermissions { .. }
            ));
            assert_eq!(mode_of(&path), mode);
            assert_eq!(fs::read_to_string(&path).unwrap(), VALID_FILE);
        }
    }

    #[test]
    fn credentials_accepts_a_stricter_file_than_0600() {
        let base = TempDir::new("strict");
        let dir = base.path().join("state");
        put(&dir, VALID_FILE, 0o400);
        assert_eq!(
            key_of(&store_in(&dir)),
            Some((SECRET.to_owned(), KeySource::File))
        );
    }

    #[test]
    fn credentials_refuses_a_symlink_and_a_directory_in_place_of_the_file() {
        let base = TempDir::new("symlink");
        let dir = base.path().join("state");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        // A private, correctly owned file elsewhere, reached through a link.
        let target = base.path().join("elsewhere.json");
        fs::write(&target, VALID_FILE).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.join(CREDENTIALS_FILE_NAME);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let store = store_in(&dir);

        let err = store.tavily_key().unwrap_err();
        assert!(
            matches!(err, CredentialError::NotARegularFile { .. }),
            "{err}"
        );
        assert!(store.status().is_err());
        assert!(matches!(
            store.set_tavily_key("tvly-new").unwrap_err(),
            CredentialError::NotARegularFile { .. }
        ));
        assert!(matches!(
            store.clear_tavily_key().unwrap_err(),
            CredentialError::NotARegularFile { .. }
        ));
        // Never followed: the link's target is untouched, and the link is still a link.
        assert_eq!(fs::read_to_string(&target).unwrap(), VALID_FILE);
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // A directory is not a regular file either.
        fs::remove_file(&link).unwrap();
        fs::create_dir(&link).unwrap();
        assert!(matches!(
            store.tavily_key().unwrap_err(),
            CredentialError::NotARegularFile { .. }
        ));
    }

    #[test]
    fn credentials_refuses_a_file_owned_by_someone_else() {
        let base = TempDir::new("owner");
        let dir = base.path().join("state");
        let path = put(&dir, VALID_FILE, 0o600);
        let real = fs::metadata(&path).unwrap().uid();

        // The honest path first: the probe learns this process's real uid, and the file passes.
        assert_eq!(
            key_of(&store_in(&dir)),
            Some((SECRET.to_owned(), KeySource::File))
        );

        // Then pretend to be someone else: the same file is now a stranger's.
        let store = store_in(&dir);
        store.uid.set(real + 1).unwrap();
        let err = store.tavily_key().unwrap_err();
        assert!(
            matches!(
                &err,
                CredentialError::WrongOwner { owner_uid, current_uid, .. }
                    if *owner_uid == real && *current_uid == real + 1
            ),
            "{err}"
        );
        assert_clean(&err, "tvly-SECRET");
        assert!(store.set_tavily_key("tvly-new").is_err());
    }

    #[test]
    fn credentials_malformed_files_name_the_file_and_never_echo_it() {
        let base = TempDir::new("malformed");
        let cases = [
            (
                "truncated",
                r#"{"web_search":{"tavily_api_key":"tvly-SECRET-0123456789abcdef"#,
            ),
            ("a bare string", r#""tvly-SECRET-0123456789abcdef""#),
            ("an array", r#"["tvly-SECRET-0123456789abcdef"]"#),
            ("not json", "tvly-SECRET-0123456789abcdef"),
            ("empty", ""),
        ];
        for (label, contents) in cases {
            let dir = base.path().join(label.replace(' ', "-"));
            let path = put(&dir, contents, 0o600);
            let store = store_in(&dir);

            let err = store.tavily_key().unwrap_err();
            assert!(
                matches!(&err, CredentialError::Malformed { path: p, .. } if *p == path),
                "{label}: {err}"
            );
            assert!(err.to_string().contains(&path.display().to_string()));
            assert_clean(&err, "tvly-SECRET");
            // A save and a clear refuse too, and the unreadable file is left exactly as it was.
            assert!(store.status().is_err(), "{label}");
            assert!(store.set_tavily_key("tvly-new").is_err(), "{label}");
            assert!(store.clear_tavily_key().is_err(), "{label}");
            assert_eq!(fs::read_to_string(&path).unwrap(), contents, "{label}");
        }
    }

    #[test]
    fn credentials_a_wrong_shape_is_refused_on_read_and_never_echoed() {
        let base = TempDir::new("misshapen");
        // Valid JSON, wrong types: reading refuses, quoting nothing of the file.
        let dir = base.path().join("section");
        let contents = r#"{"web_search":"tvly-SECRET-0123456789abcdef"}"#;
        let path = put(&dir, contents, 0o600);
        let store = store_in(&dir);
        let err = store.tavily_key().unwrap_err();
        assert!(
            matches!(&err, CredentialError::Malformed { path: p, .. } if *p == path),
            "{err}"
        );
        assert_clean(&err, "tvly-SECRET");
        assert!(store.status().is_err());
        // Clearing removes only what this module owns, and there is no Tavily key in a junk
        // `web_search`: nothing to do, and the file stays byte for byte.
        store.clear_tavily_key().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), contents);

        let dir = base.path().join("number");
        let path = put(
            &dir,
            r#"{"web_search":{"tavily_api_key":42},"x":"tvly-SECRET-0123456789abcdef"}"#,
            0o600,
        );
        let store = store_in(&dir);
        let err = store.tavily_key().unwrap_err();
        assert!(matches!(err, CredentialError::Malformed { .. }), "{err}");
        assert_clean(&err, "tvly-SECRET");
        // Saving a real key over the junk value is the way out, and keeps the other field.
        store.set_tavily_key("tvly-new").unwrap();
        assert_eq!(
            read_json(&path),
            json!({
                "web_search": {"tavily_api_key": "tvly-new"},
                "x": "tvly-SECRET-0123456789abcdef"
            })
        );
    }

    #[test]
    fn credentials_an_empty_or_null_stored_key_is_no_key() {
        let base = TempDir::new("stored-blank");
        for (n, contents) in [
            "{}",
            r#"{"web_search":{}}"#,
            r#"{"web_search":null}"#,
            r#"{"web_search":{"tavily_api_key":""}}"#,
            r#"{"web_search":{"tavily_api_key":"   "}}"#,
            r#"{"web_search":{"tavily_api_key":null}}"#,
            r#"{"other":1}"#,
        ]
        .into_iter()
        .enumerate()
        {
            let dir = base.path().join(format!("state-{n}"));
            put(&dir, contents, 0o600);
            assert_eq!(key_of(&store_in(&dir)), None, "{contents}");
        }
    }

    #[test]
    fn credentials_an_unusable_stored_key_is_an_error_naming_the_file() {
        let base = TempDir::new("stored-bad");
        let dir = base.path().join("state");
        let path = put(
            &dir,
            r#"{"web_search":{"tavily_api_key":"tvly-SECRET-with a-space"}}"#,
            0o600,
        );
        let err = store_in(&dir).tavily_key().unwrap_err();
        assert!(
            matches!(
                &err,
                CredentialError::InvalidStoredKey { path: p, rule: KeyRule::Whitespace }
                    if *p == path
            ),
            "{err}"
        );
        assert_clean(&err, "tvly-SECRET");
    }

    // -- saving and clearing ------------------------------------------------------------------

    #[test]
    fn credentials_a_save_keeps_every_other_field() {
        let base = TempDir::new("preserve");
        let dir = base.path().join("state");
        let path = put(
            &dir,
            r#"{"other":{"a":[1,2]},"web_search":{"brave_api_key":"brv-1","tavily_api_key":"tvly-old"},"z":true}"#,
            0o600,
        );
        store_in(&dir).set_tavily_key("  tvly-new\n").unwrap();
        assert_eq!(
            read_json(&path),
            json!({
                "other": {"a": [1, 2]},
                "web_search": {"brave_api_key": "brv-1", "tavily_api_key": "tvly-new"},
                "z": true
            })
        );
        assert_eq!(mode_of(&path), 0o600);
    }

    #[test]
    fn credentials_a_save_replaces_a_null_section_but_not_a_wrong_typed_one() {
        let base = TempDir::new("null-section");
        let dir = base.path().join("null");
        let path = put(&dir, r#"{"web_search":null,"other":1}"#, 0o600);
        store_in(&dir).set_tavily_key(SECRET).unwrap();
        assert_eq!(
            read_json(&path),
            json!({"other": 1, "web_search": {"tavily_api_key": SECRET}})
        );
        // A section that is some other kind of value is not ours to overwrite.
        let dir = base.path().join("string");
        let path = put(&dir, r#"{"web_search":"x"}"#, 0o600);
        assert!(matches!(
            store_in(&dir).set_tavily_key(SECRET).unwrap_err(),
            CredentialError::Malformed { .. }
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"web_search":"x"}"#);
    }

    #[test]
    fn credentials_clear_removes_the_file_when_nothing_is_left() {
        let base = TempDir::new("clear-empty");
        let dir = base.path().join("state");
        let store = store_in(&dir);
        store.set_tavily_key(SECRET).unwrap();
        store.clear_tavily_key().unwrap();
        assert!(!dir.join(CREDENTIALS_FILE_NAME).exists());
        assert_eq!(
            store.status().unwrap(),
            KeyStatus {
                configured: false,
                source: None
            }
        );
        // Clearing again is not an error.
        store.clear_tavily_key().unwrap();
    }

    #[test]
    fn credentials_clear_keeps_what_else_the_file_holds() {
        let base = TempDir::new("clear-keeps");
        // Another top-level field: the file stays, minus the whole `web_search` entry.
        let dir = base.path().join("one");
        let path = put(
            &dir,
            r#"{"other":1,"web_search":{"tavily_api_key":"tvly-old"}}"#,
            0o600,
        );
        store_in(&dir).clear_tavily_key().unwrap();
        assert_eq!(read_json(&path), json!({"other": 1}));
        assert_eq!(mode_of(&path), 0o600);

        // Another provider's key: `web_search` stays, minus the Tavily field.
        let dir = base.path().join("two");
        let path = put(
            &dir,
            r#"{"web_search":{"brave_api_key":"brv-1","tavily_api_key":"tvly-old"}}"#,
            0o600,
        );
        store_in(&dir).clear_tavily_key().unwrap();
        assert_eq!(
            read_json(&path),
            json!({"web_search": {"brave_api_key": "brv-1"}})
        );

        // A file with no Tavily key in it is not rewritten at all.
        let dir = base.path().join("three");
        let before = r#"{"other":   1}"#;
        let path = put(&dir, before, 0o600);
        store_in(&dir).clear_tavily_key().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn credentials_clear_without_a_file_does_nothing_and_creates_nothing() {
        let base = TempDir::new("clear-none");
        let dir = base.path().join("state");
        store_in(&dir).clear_tavily_key().unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn credentials_clear_leaves_an_environment_key_alone() {
        let base = TempDir::new("clear-env");
        let dir = base.path().join("state");
        let store = store_with_env(&dir, "tvly-env-key");
        store.set_tavily_key(SECRET).unwrap();
        store.clear_tavily_key().unwrap();
        // The file's key is gone; the override is still what answers.
        assert_eq!(
            key_of(&store),
            Some(("tvly-env-key".to_owned(), KeySource::Env))
        );
    }

    #[test]
    fn credentials_refuses_keys_that_break_a_rule_and_names_only_the_rule() {
        let base = TempDir::new("invalid");
        let dir = base.path().join("state");
        let store = store_in(&dir);
        let too_long = "k".repeat(MAX_KEY_BYTES + 1);
        let cases: Vec<(String, KeyRule)> = vec![
            (String::new(), KeyRule::Empty),
            (" \t\r\n ".to_owned(), KeyRule::Empty),
            (too_long.clone(), KeyRule::TooLong),
            ("tvly-SECRET with space".to_owned(), KeyRule::Whitespace),
            ("tvly-SECRET\ttab".to_owned(), KeyRule::Whitespace),
            // A header-injection attempt is whitespace inside the key, so it is refused.
            (
                "tvly-SECRET\r\nX-Injected: 1".to_owned(),
                KeyRule::Whitespace,
            ),
            ("tvly-SECRET\u{7f}del".to_owned(), KeyRule::ControlCharacter),
            ("tvly-SECRET\0nul".to_owned(), KeyRule::ControlCharacter),
            (
                "tvly-SECRET\u{1b}[31m".to_owned(),
                KeyRule::ControlCharacter,
            ),
        ];
        for (input, expected) in cases {
            let err = store.set_tavily_key(&input).unwrap_err();
            assert!(
                matches!(err, CredentialError::InvalidKey { rule } if rule == expected),
                "{input:?}: {err}"
            );
            assert_clean(&err, "tvly-SECRET");
            assert!(!err.to_string().contains(&"k".repeat(20)));
        }
        // Validation comes first: a refused key creates no directory and no file.
        assert!(!dir.exists());
    }

    #[test]
    fn credentials_the_length_bound_is_256_bytes_after_trimming() {
        let base = TempDir::new("bound");
        let dir = base.path().join("state");
        let store = store_in(&dir);
        let longest = "k".repeat(MAX_KEY_BYTES);
        // Padding does not count: the bound applies to the trimmed key.
        store
            .set_tavily_key(&format!("  {longest}\n"))
            .expect("exactly 256 bytes is accepted");
        assert_eq!(key_of(&store), Some((longest, KeySource::File)));
        assert!(matches!(
            store
                .set_tavily_key(&"k".repeat(MAX_KEY_BYTES + 1))
                .unwrap_err(),
            CredentialError::InvalidKey {
                rule: KeyRule::TooLong
            }
        ));
    }

    #[test]
    fn credentials_a_save_tightens_a_loose_state_directory() {
        let base = TempDir::new("tighten");
        let dir = base.path().join("state");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        store_in(&dir).set_tavily_key(SECRET).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
    }

    #[test]
    fn credentials_a_save_refuses_a_symlinked_or_non_directory_state_directory() {
        let base = TempDir::new("statedir");
        let real = base.path().join("real");
        fs::create_dir(&real).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
        let link = base.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let err = store_in(&link).set_tavily_key(SECRET).unwrap_err();
        assert!(
            matches!(
                err,
                CredentialError::StateDirectory {
                    problem: StateDirectoryProblem::Symlink,
                    ..
                }
            ),
            "{err}"
        );
        assert!(
            fs::read_dir(&real).unwrap().next().is_none(),
            "nothing may be written through the link"
        );

        let file = base.path().join("a-file");
        fs::write(&file, b"x").unwrap();
        let err = store_in(&file).set_tavily_key(SECRET).unwrap_err();
        assert!(
            matches!(
                err,
                CredentialError::StateDirectory {
                    problem: StateDirectoryProblem::NotADirectory,
                    ..
                }
            ),
            "{err}"
        );
    }

    // -- nothing prints a key -----------------------------------------------------------------

    #[test]
    fn credentials_shell_word_quotes_only_what_a_shell_would_split() {
        assert_eq!(shell_word(Path::new("/a/b-c_d.json")), "/a/b-c_d.json");
        assert_eq!(shell_word(Path::new("/a b/it's")), r#"'/a b/it'\''s'"#);
    }

    #[test]
    fn credentials_nothing_prints_a_key() {
        let key = ApiKey(SECRET.to_owned());
        assert_eq!(format!("{key:?}"), "ApiKey([redacted])");
        assert_eq!(format!("{key}"), "ApiKey([redacted])");
        assert_eq!(format!("{key:#?}"), "ApiKey([redacted])");
        assert_eq!(key.expose(), SECRET);

        let base = TempDir::new("print");
        let dir = base.path().join("state");
        // The store, holding a key from the environment and holding one in the file.
        let from_env = store_with_env(&dir, SECRET);
        let from_file = store_in(&dir);
        from_file.set_tavily_key(SECRET).unwrap();
        for store in [&from_env, &from_file] {
            for text in [format!("{store:?}"), format!("{store:#?}")] {
                assert!(!text.contains(SECRET), "{text}");
            }
            // What `tavily_key` returns is safe to print whole.
            let got = format!("{:?}", store.tavily_key());
            assert!(!got.contains(SECRET), "{got}");
        }

        // One of every error variant, each from a real failure.
        let mut errors: Vec<CredentialError> = vec![
            // InvalidKey
            store_in(&base.path().join("e1"))
                .set_tavily_key("tvly-SECRET bad")
                .unwrap_err(),
            // InvalidEnvKey
            store_with_env(&base.path().join("e2"), "tvly-SECRET bad")
                .tavily_key()
                .unwrap_err(),
        ];
        // InvalidStoredKey
        let d = base.path().join("e3");
        put(
            &d,
            r#"{"web_search":{"tavily_api_key":"tvly-SECRET bad"}}"#,
            0o600,
        );
        errors.push(store_in(&d).tavily_key().unwrap_err());
        // StateDirectory
        let real = base.path().join("e4-real");
        fs::create_dir(&real).unwrap();
        let link = base.path().join("e4-link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        errors.push(store_in(&link).set_tavily_key(SECRET).unwrap_err());
        // NotARegularFile
        let d = base.path().join("e5");
        fs::create_dir_all(d.join(CREDENTIALS_FILE_NAME)).unwrap();
        errors.push(store_in(&d).tavily_key().unwrap_err());
        // LoosePermissions
        let d = base.path().join("e6");
        put(&d, VALID_FILE, 0o644);
        errors.push(store_in(&d).tavily_key().unwrap_err());
        // WrongOwner
        let d = base.path().join("e7");
        let path = put(&d, VALID_FILE, 0o600);
        let stranger = store_in(&d);
        stranger
            .uid
            .set(fs::metadata(&path).unwrap().uid() + 1)
            .unwrap();
        errors.push(stranger.tavily_key().unwrap_err());
        // Malformed
        let d = base.path().join("e8");
        put(&d, r#"{"web_search":{"tavily_api_key":"tvly-SECRET"#, 0o600);
        errors.push(store_in(&d).tavily_key().unwrap_err());
        // Io: a state directory whose parent is a file.
        let file = base.path().join("e9-file");
        fs::write(&file, b"x").unwrap();
        errors.push(
            store_in(&file.join("state"))
                .set_tavily_key(SECRET)
                .unwrap_err(),
        );

        // Exhaustive on purpose: a new variant stops compiling here until it is covered above.
        let kinds: BTreeSet<&str> = errors
            .iter()
            .map(|err| match err {
                CredentialError::InvalidKey { .. } => "InvalidKey",
                CredentialError::InvalidEnvKey { .. } => "InvalidEnvKey",
                CredentialError::InvalidStoredKey { .. } => "InvalidStoredKey",
                CredentialError::StateDirectory { .. } => "StateDirectory",
                CredentialError::NotARegularFile { .. } => "NotARegularFile",
                CredentialError::LoosePermissions { .. } => "LoosePermissions",
                CredentialError::WrongOwner { .. } => "WrongOwner",
                CredentialError::Malformed { .. } => "Malformed",
                CredentialError::Io { .. } => "Io",
            })
            .collect();
        assert_eq!(kinds.len(), 9, "every variant is exercised: {kinds:?}");
        for err in &errors {
            assert_clean(err, "tvly-SECRET");
        }
    }
}
