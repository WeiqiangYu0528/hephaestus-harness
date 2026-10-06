//! The on-disk pin store (mcp-plan.md Task 11, docs/design/mcp.md §6.3-§6.5): the write half
//! of `core::McpApprovals` that `core::policy::AllowlistPolicy::remember` cannot itself be
//! (core spec: "pinning a `remember`ed MCP call needs a store that can be WRITTEN to, and
//! `McpApprovals` only exposes the read side — a write path is Task 11's, over the on-disk
//! store"). Since webfetch-plan.md Task 10 it is also the implementor of `core::WebApprovals` and
//! the home of the web hosts a human approved with "Allow always" (docs/design/webfetch.md
//! §6.4) — see "Host pins" below.
//!
//! # The file
//!
//! `$HEPH_STATE_DIR/mcp-approvals.json` (the path is the caller's to resolve — `cli`'s Task 12
//! — this module only ever sees the resolved [`Path`]): mode `0600`, created with
//! `create_new(true)` exactly once, holding ONE JSON object: `McpFingerprint → PinRecord`
//! entries (mcp.md §6.4) and, beside them, `webfetch:<scope> → HostPin` entries ("Host pins"
//! below). A pre-existing file with looser permissions is **refused, not repaired**
//! (mirroring `crates/gateway/src/registry.rs`'s `LoosePermissions` ruling for daemon records:
//! "refused, not repaired... if the operator knows the entry is stale, `rm` the path this
//! error names").
//!
//! # Host pins (webfetch-plan.md Task 10, docs/design/webfetch.md §6.3-§6.5)
//!
//! The same file and the same [`Mutex`] hold the approved web hosts — **one pin store per daemon
//! per file** (webfetch-plan.md Global Constraint 18). (That constraint alone did not keep two
//! DAEMONS' stores from losing each other's updates: see "One file, several daemons" below.) A
//! host pin's key is `webfetch:` + its **scope**: the URL's host,
//! normalized by the parser, alone when the port is its scheme's default
//! (`webfetch:example.com`) and `host:port` otherwise (`webfetch:example.com:8443`,
//! `webfetch:[2606:4700::1111]:8443`). Its value is `{"host": .., "port": .., "pinned_at": ..}`,
//! `port` present only when the scope names one. An MCP key is 64 lowercase hex digits and a host
//! key starts with `webfetch:`, so the two key spaces cannot collide.
//!
//! * **The parser decides the scope; this module never does** (Global Constraint 15, coordinator
//!   ruling R4). [`PinStore::pin_web`] takes the parsed [`hephaestus_fetch::FetchUrl`] and writes
//!   its `pin_scope()`; the [`WebApprovals`](hephaestus_core::WebApprovals) answer asks whether
//!   the store holds any of its `covering_scopes()`. Nothing in this file knows that `http`
//!   means port 80.
//! * **Load** reads the file as `BTreeMap<String, serde_json::Value>`; a `webfetch:` key decodes
//!   as a `HostPin` and must equal `webfetch:` + `host` (+ `:` + `port`), else
//!   [`PinStoreError::Corrupt`]; every other key decodes as a [`PinRecord`], as before. A file
//!   with no `webfetch:` key is today's format and loads unchanged; an older binary refuses a
//!   file that holds a host pin (pre-1.0: no downgrade promise).
//! * **Save never goes through `serde_json::Value`** (webfetch.md §6.4, amended by the design
//!   review of 2026-10-02): `encode_records` writes one `BTreeMap<String, Entry<'_>>` whose
//!   values are borrowed `PinRecord`s and `HostPin`s, each serialized from its own struct in its
//!   own field order, so the bytes of every existing file survive a save.
//! * **The directory's refusal carries its fix**: a pin directory refused for its mode ends with
//!   `chmod 700 <path>` (coordinator ruling R8; see `shell_word` and [`PinStoreError`]'s
//!   `Display`).
//!
//! # Search-provider pins (docs/design/websearch.md, brief S5)
//!
//! The same file, lock and writer also hold the one consent a web SEARCH needs. Every search sends
//! the model's query to the provider, so it asks first, once per provider: "Allow always" pins the
//! provider and covers every later search, whatever the query says. The key is
//! `websearch:` + the provider id (`websearch:tavily`, [`crate::web_ops::SEARCH_PROVIDER_ID`]) and
//! the value is `{"pinned_at": ..}`. The three key spaces cannot collide: an MCP key is hex, a host
//! key starts `webfetch:`, a provider key `websearch:` — and `f` sorts before `s`, so the saved
//! object lists hex keys, then `webfetch:` keys, then `websearch:` keys.
//!
//! * **A search pin and a host pin do not approve each other.** Approving every page of
//!   `api.tavily.com` for `webfetch` is not consent to send queries to the search provider, and
//!   approving the provider is not consent to fetch its host.
//! * **Load and save follow the host pins' rules**: a `websearch:` key decodes as a provider pin
//!   (its id must not be empty, its value must hold `pinned_at`), else [`PinStoreError::Corrupt`];
//!   save serializes each record from its own struct. An older binary refuses a file that holds a
//!   provider pin, as it refuses one that holds a host pin (pre-1.0: no downgrade promise).
//!
//! # Bash pins (the T2a brief, "Allow always" for bash, user ruling 2026-10-06)
//!
//! "Allow always" on a `bash` approval remembers a command PREFIX for one project — `git push origin
//! main` remembers `git push`, `npm run dev` remembers `npm run dev`, `python3 x.py` remembers
//! `python3` (`hephaestus_core::approval_prefix` derives it) — and a later command passes when its
//! own prefix is EQUAL to a remembered one for the same project directory. The key is `bash:` +
//! the project path + [`BASH_KEY_SEPARATOR`] + the prefix's words, joined by it, and the value is
//! `{"project": .., "prefix": [..], "pinned_at": ..}`. The separator is NUL: the one byte a Unix
//! path cannot hold, and one `approval_prefix` never lets into a word, so the key cannot be read
//! two ways. A key is disjoint from the others (`bash:` is not hex, `webfetch:` or `websearch:`)
//! and sorts among them by plain byte order.
//!
//! * **Load** decodes a `bash:` key as a [`BashPin`] whose own `project` and `prefix` must spell
//!   exactly that key (else [`PinStoreError::Corrupt`]), as a host pin's own fields must.
//! * **Read** is [`BashApprovals::remembered`]: a lookup of the exact key, never a starts-with.
//! * **Write** is [`PinStore::pin_bash`], called by [`PinningPolicy::remember`] with exactly the
//!   prefixes `AllowlistPolicy::bash_prefixes_to_remember` names, so what the approval card said
//!   and what is stored are one list.
//! * **List and forget** ([`PinStore::remembered_list`], [`PinStore::forget`]) back the
//!   `approval/remembered` method: this project's bash prefixes, the webfetch hosts and the search
//!   provider. **MCP pins are not part of it** — they are keyed by a definition's fingerprint and
//!   have no label a human could read, so Settings neither lists nor removes them.
//!
//! # One file, several daemons — the write re-reads the file
//!
//! `mcp-approvals.json` is ONE file under `$HEPH_STATE_DIR`, shared by the daemon of every project,
//! and each daemon holds its own [`PinStore`]. Until the T2a brief the write site saved this
//! process's whole in-memory map, so two running daemons overwrote each other's pins: the second to
//! pin anything silently dropped what the first had pinned since its start. Now every change goes
//! through [`PinStore::mutate`]: re-read and decode the file as it is NOW, apply only this change
//! (one insert or one remove) to what was read, write the result atomically
//! (`crate::credentials::write_private_file`, the writer `credentials.json` and `mcp.json` share),
//! and make the same change in memory. **The window between the read and the rename is closed by a
//! lock file (FX-b item 5, 2026-10-06).** The whole of a write runs under an exclusive `flock` on
//! `<file>.lock`, beside the approvals file (created `0600`, never deleted; not a lock on the
//! approvals file itself, which every write replaces by rename). Before it, a daemon that had read
//! the file just before another removed a pin wrote that pin back, and two daemons writing at once
//! could drop one of the two changes — the window this note used to call narrow, and which the
//! two-daemons test reproduces in its first round. The wait is bounded ([`FILE_LOCK_WAIT`], 2 s,
//! against the 5 ms the held section takes): a lock that cannot be taken in time fails the write
//! like any failed write — the pin still holds in this daemon's memory, and `approval/remembered`'s
//! `remove` says it was not saved — and never hangs a policy decision.
//!
//! # Duplicated directory/file checks — a recorded debt, not an oversight
//!
//! [`PinStore::open`]'s symlink/non-directory/permission-bits/owner checks on the containing
//! directory, and its symlink/regular-file/permission-bits checks on the record file itself,
//! are the **same four checks** `crates/gateway/src/registry.rs`'s `open_daemons_dir_once` and
//! `discover` already implement for `daemons/<key>.json` (gateway-crate.md §6.7). mcp-plan.md
//! Task 11 asks this module to reuse that machinery rather than reimplement it, and names the
//! reason two copies of a permission check rot independently — but `server`'s boundary
//! (`scripts/check_boundaries.py`, `ALLOWED["server"]`) may not gain `"gateway"` (`gateway`
//! depends on `server`, so the edge would be a cycle) and Task 11's own files do not include
//! extracting a shared crate. **Raised here, for mcp-plan.md Task 17**: hoist
//! `open_daemons_dir_once`'s four checks (and the matching file-side checks in `discover`) into
//! a crate both `gateway` and `server` may depend on — `events`-only, no `hephaestus_mcp`/
//! `hephaestus_core` types touched — so this module's checks below can be deleted in favour of
//! calling it, rather than growing a third copy the day some other crate needs the same
//! guarantee. Until then, the checks below are a deliberate, cited copy, not an independent
//! reinvention.
//!
//! # Fingerprints are computed here, never stored twice
//!
//! [`PinStore::current_fingerprint`] is the one place a *live* definition becomes the bytes
//! `mcp::fingerprint` canonicalizes, hashed with the `sha2` `server` already depends on
//! (mcp.md §1.3, §6.3) — never the `mcp` crate's job (`fingerprint.rs`'s own doc: "this module
//! does not hash"). A server-level check (`tool: None`) reads straight off the resolved
//! [`ServerSpec`] this store was constructed with — no live connection needed.
//!
//! **A tool-level check (`tool: Some(_)`) never connects either, as of the amendment below —
//! it did until an adversarial test caught it.** `current_fingerprint`'s own `Some(tool_name)`
//! arm still exists and still touches the live [`hephaestus_mcp::pool::Pool`] (the same one
//! [`crate::mcp_ops::McpAdapter`] wraps), but [`McpApprovals::status`]'s tool-level answer no
//! longer calls it — see [`status_from_entry`](PinStore::status_from_entry)'s own doc for why
//! and mcp-plan.md's Task 16 finding (`crates/server/tests/mcp.rs`'s own header comment on
//! `mcp_search_denied_by_policy_never_spawns_the_fixture_process` has the full account): `Policy
//! ::decide` — which is what calls `status` — runs strictly BEFORE `orchestrator::gate` returns
//! `Proceed` (mcp-plan.md Global Constraint 9/18, restating core's Global Constraint 18), so a
//! tool-level `status` call that connected there was a real, un-gated MCP round trip reachable
//! on a `Deny` path, not merely a redundant one. `current_fingerprint`'s live arm is kept for
//! [`PinningPolicy::remember`] alone, which runs strictly AFTER an operator's own `AllowAlways`
//! — a narrower, deliberately un-widened exception, flagged rather than also closed here (this
//! module's own doc comment on `remember`, and this task's own report).

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// `WebApproval` (the answer) is imported; `WebApprovals` (the trait) deliberately is NOT.
// `PinStore` now implements two traits that each have a method named `status`
// (`McpApprovals::status(server, tool)` and `WebApprovals::status(url)`), and a call
// `store.status(..)` on the concrete type with BOTH traits in scope is E0034 (ambiguous method),
// whatever its arguments. So this module names the web trait only by its full path, in its one
// `impl`, and the MCP trait stays the one `store.status(..)` means here.
use hephaestus_core::{
    AllowlistPolicy, BashApprovals, McpApproval, McpApprovals, Policy, PolicyDecision, ServerEntry,
    WebApproval,
};
use hephaestus_events::{McpFingerprint, McpStatus, McpToolDigest, Timestamp, ToolCallRef};
use hephaestus_mcp::config::ServerSpec;
use hephaestus_mcp::fingerprint::{server_bytes, tool_bytes};
use hephaestus_mcp::pool::Pool;
use hephaestus_protocol::{RememberedApproval, RememberedKind};

use crate::credentials::write_private_file;

/// One pinned `(server, tool?)` pair, keyed by its fingerprint at pin time (mcp.md §6.4).
/// Timestamps are caller-supplied — never `SystemTime::now()` (CLAUDE.md, Seams: "`Clock` —
/// timestamps are injected, never `SystemTime::now()` in logic").
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct PinRecord {
    /// The server name this pin covers.
    pub server: String,
    /// `None` for a server-level pin (`mcp_search`'s question); `Some(name)` for a tool-level
    /// pin (`mcp_call`'s question).
    pub tool: Option<String>,
    /// When the operator's `AllowAlways` produced this pin.
    pub pinned_at: Timestamp,
}

/// The pin file's key namespace for host pins: `webfetch:` + the scope (webfetch.md §6.4). An MCP
/// key is 64 lowercase hex digits (`hex_sha256`), so none can start with it.
///
/// PROVENANCE: webfetch.md §6.4's ruling, "A host pin's key is `webfetch:<scope>`"; the letters and
/// the colon are what keep this key space disjoint from a hex digest and let a loader tell the two
/// kinds of entry apart by key alone.
const HOST_KEY_PREFIX: &str = "webfetch:";

/// One approved web scope: the value stored under `webfetch:` + its scope (webfetch.md §6.4,
/// coordinator ruling R4). Timestamps are caller-supplied, like [`PinRecord`]'s.
///
/// Field order IS serialization order — `host`, `port`, `pinned_at` — because this struct, never a
/// `serde_json::Value`, writes it (`encode_records`).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
struct HostPin {
    /// The URL's normalized host (`FetchUrl::host_key`): a lowercase ASCII name, a dotted quad, or
    /// a bracketed IPv6 address.
    host: String,
    /// `Some` exactly when the scope names a port, i.e. when the URL's port was not its scheme's
    /// default. Skipped when `None`, so a default-port pin is `{"host": .., "pinned_at": ..}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    /// When the operator's `AllowAlways` produced this pin.
    pinned_at: Timestamp,
}

impl HostPin {
    /// The scope this record answers to — the in-memory map key, and the file key without
    /// [`HOST_KEY_PREFIX`]: `host`, then `:port` when there is a port. Rebuilt here only to check
    /// a loaded record against its key; which port is a scheme's default is the parser's alone.
    fn scope(&self) -> String {
        match self.port {
            None => self.host.clone(),
            Some(port) => format!("{}:{port}", self.host),
        }
    }
}

/// The pin file's key namespace for search-provider pins: `websearch:` + the provider id. Disjoint
/// from a hex digest and from [`HOST_KEY_PREFIX`], so a loader tells the three kinds of entry apart
/// by key alone.
///
/// PROVENANCE: docs/design/websearch.md, "Names": the pin key is `websearch:tavily` in the existing
/// pin store; the prefix is that key without its provider id, so a second provider is a new key and
/// not a new format.
const SEARCH_KEY_PREFIX: &str = "websearch:";

/// One approved search provider: the value stored under `websearch:` + its id. The timestamp is
/// caller-supplied, like [`PinRecord`]'s.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
struct ProviderPin {
    /// When the operator's `AllowAlways` produced this pin.
    pinned_at: Timestamp,
}

/// The pin file's key namespace for bash pins: `bash:` + the project path + [`BASH_KEY_SEPARATOR`] +
/// the prefix's words joined by it. Disjoint from a hex digest, [`HOST_KEY_PREFIX`] and
/// [`SEARCH_KEY_PREFIX`], so a loader tells the four kinds of entry apart by key alone.
///
/// PROVENANCE: the T2a brief (2026-10-06): "File key: `bash:` plus the project path plus the prefix,
/// joined with a separator that cannot occur in either"; the prefix `bash:` is the same shape as the
/// two before it.
const BASH_KEY_PREFIX: &str = "bash:";

/// What joins the project path and the words of a bash prefix inside a key: NUL.
///
/// PROVENANCE: the T2a brief asks for "a separator that cannot occur in either" the project path or
/// the prefix. NUL is the only byte a Unix path can never hold; `hephaestus_core::approval_prefix`
/// never yields a word holding one (no command line can), and [`bash_key_of`] refuses to key
/// anything that does, so a key is one reading of one `(project, prefix)` and no other.
const BASH_KEY_SEPARATOR: char = '\u{0}';

/// One remembered bash prefix: the value stored under its key (the T2a brief). Timestamps are
/// caller-supplied, like [`PinRecord`]'s.
///
/// Field order IS serialization order — `project`, `prefix`, `pinned_at` — because this struct,
/// never a `serde_json::Value`, writes it (`encode_records`).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
struct BashPin {
    /// The project directory this prefix was approved in, as the policy was asked about it (the
    /// session's `cwd`): the same prefix in another directory is another pin.
    project: String,
    /// The prefix's words, as `hephaestus_core::approval_prefix` derived them: `["git", "push"]`.
    /// Never empty.
    prefix: Vec<String>,
    /// When the operator's `AllowAlways` produced this pin.
    pinned_at: Timestamp,
}

impl BashPin {
    /// The key this record answers to — the in-memory map key, and the file key without
    /// [`BASH_KEY_PREFIX`] — rebuilt from its own fields to check a loaded record against the key
    /// it was found under. `None` when the fields cannot be keyed (see [`bash_key_of`]).
    fn key(&self) -> Option<String> {
        bash_key_of(&self.project, &self.prefix)
    }
}

/// The key for `prefix` in `project`, without [`BASH_KEY_PREFIX`]: the project, then each word,
/// each preceded by [`BASH_KEY_SEPARATOR`]. `None` — which means "never remembered" to every caller —
/// for an empty project or prefix, and for any part that holds the separator, so the one reading of
/// a key is the right one.
fn bash_key_of(project: &str, prefix: &[String]) -> Option<String> {
    if project.is_empty()
        || prefix.is_empty()
        || project.contains(BASH_KEY_SEPARATOR)
        || prefix.iter().any(|word| word.contains(BASH_KEY_SEPARATOR))
    {
        return None;
    }
    let mut key = String::from(project);
    for word in prefix {
        key.push(BASH_KEY_SEPARATOR);
        key.push_str(word);
    }
    Some(key)
}

/// [`bash_key_of`] for a path. `None` as well when the path is not UTF-8: two directories that
/// differ only in invalid bytes must not share a key, so such a project simply remembers nothing.
/// The caller passes the path through [`project_spelling`] first.
fn bash_key(project: &Path, prefix: &[String]) -> Option<String> {
    bash_key_of(project.to_str()?, prefix)
}

/// The ONE spelling of a project directory that a bash pin is written under
/// ([`PinStore::pin_bash`]), looked up under (`BashApprovals::remembered`) and listed under
/// ([`PinStore::remembered_list`]): its canonical path, or the path as given when that cannot be
/// resolved (it does not exist, or permissions refuse it). FX-b item 3: `pin_bash` and `remembered`
/// used to key the project exactly as the session spelled it (`/work/p/`, a symlink) while
/// `remembered_list` filters by the daemon's canonical workspace, so such a pin was enforced and
/// never listed, and the human could not remove it. All three go through this one function now,
/// so the key written, the key looked up and the key listed are one string for one directory.
///
/// **Where the filesystem is touched, and why not cached.** One `realpath`, and only where a
/// project becomes a key: after an `AllowAlways` (`pin_bash`), on a click in Settings
/// (`remembered_list`), and in `remembered` only for a command the allowlist already rejected
/// (an allowlisted line, and every other tool, never asks the store) and only while the store
/// holds at least one bash pin (with none there is nothing to find). The answer is not memoised:
/// a cached one would keep applying a pin to whatever a re-pointed symlink now names, where this
/// follows the directory the turn's commands really run in. A turn-start site (`wrap_pin_policy`)
/// would save the call but needs a new field on [`PinningPolicy`] and an adapter, and would leave
/// `pin_bash` and `remembered` callable with raw spellings.
///
/// A pin written before this change under a spelling that is not canonical stays in the file,
/// no longer matched and no longer listed: the command asks again, and the new approval is keyed
/// canonically (no migration pre-1.0, CLAUDE.md).
fn project_spelling(project: &Path) -> PathBuf {
    std::fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf())
}

/// What [`PinStore::observe`] learned about one server — the fields `JournalEvent::
/// McpServerObserved` needs beyond the server's own name, which the caller (`crate::dispatch`)
/// already has (mcp-plan.md Task 14, docs/design/mcp.md §8).
///
/// `Debug` since concurrent-turns-plan.md Task 4c: a THREADED turn's own observations ride
/// [`crate::turnsink::StoreOp::ObserveMcp`] back to the dispatch thread, and `StoreOp` derives
/// `Debug` for every variant. Every field is already `Debug` (`McpStatus`/`McpFingerprint`/
/// `McpToolDigest`, `crates/events/src/mcp.rs`) and none of them carries a secret — unlike
/// `PinStore` itself, whose hand-written `Debug` just below exists precisely because `ServerSpec`
/// does.
#[derive(Debug)]
// `pub`, not `pub(crate)`: `StoreOp::ObserveMcp`'s `observed` field names this type, and
// `StoreOp` itself is `pub` (Task 2's fix for the identical "more private than" lint, applied to
// `StoreOp` itself — `crates/server/src/turnsink.rs`, commit b14a74a). `mod mcp_pins` stays
// private, so this widening opens no path from outside the crate; the fields below stay
// `pub(crate)` since nothing outside the crate reads them.
pub struct ObservedServer {
    /// The server's current `McpStatus`, straight off the live roster.
    pub(crate) status: McpStatus,
    /// The server-level definition fingerprint observed just now.
    pub(crate) observed: McpFingerprint,
    /// The server-level fingerprint currently pinned, when one is (mcp.md §6.3's re-ask
    /// evidence) — see [`PinStore::observe`]'s own doc for exactly which record this is.
    pub(crate) pinned: Option<McpFingerprint>,
    /// One digest per tool the live roster reported, empty for every non-`Ready` status.
    pub(crate) tools: Vec<McpToolDigest>,
}

/// Why [`PinStore::open`] refused. Mirrors `gateway::registry::RegistryError`'s split between
/// the containing directory and the record file itself — see this module's doc comment on why
/// the checks themselves are a cited copy rather than a shared call.
#[derive(Debug)]
pub enum PinStoreError {
    /// The containing directory is a symlink, not a directory at all, carries a group/other
    /// permission bit, or is owned by a uid other than this process's own.
    Directory {
        /// The directory's path.
        path: PathBuf,
        /// Which check failed.
        reason: DirectoryReason,
    },
    /// The record file exists but is a symlink or not a regular file.
    NotARegularFile {
        /// The file's path.
        path: PathBuf,
    },
    /// The record file exists, is a regular file, but its mode carries a group/other bit —
    /// refused, not repaired (this module's own doc comment).
    LoosePermissions {
        /// The file's path.
        path: PathBuf,
        /// The offending mode, masked to the permission bits.
        mode: u32,
    },
    /// The record file's bytes do not decode as the expected JSON shape.
    Corrupt {
        /// The file's path.
        path: PathBuf,
    },
    /// Any other I/O failure.
    Io {
        /// The path the failing operation was on.
        path: PathBuf,
        /// The underlying OS error.
        source: io::Error,
    },
}

/// Why the containing directory failed verification — the same four checks
/// `gateway::registry::DirectoryReason` names for `daemons/` (this module's doc comment).
#[derive(Debug)]
pub enum DirectoryReason {
    /// The directory path is a symlink. Never followed, unconditionally refused.
    Symlink,
    /// The path exists and is not a directory at all.
    NotADirectory,
    /// The directory exists but its mode carries a group or other bit.
    TooPermissive {
        /// The offending mode, masked to the permission bits.
        mode: u32,
    },
    /// The directory exists but is owned by a uid other than this process's own.
    WrongOwner {
        /// The directory's actual owner.
        owner_uid: u32,
        /// This process's own uid.
        current_uid: u32,
    },
}

/// `path` as ONE shell word, for a command an error message asks the user to paste: bare when it
/// is made only of characters no shell splits or expands, single-quoted otherwise (an embedded
/// `'` closes the quote, adds an escaped one and reopens it). Only the `chmod` hint of
/// [`PinStoreError::Directory`] uses it: a state directory under, say, `~/Library/Application
/// Support` is a realistic `$HEPH_STATE_DIR`, and `chmod 700 /a b` would fail on the space.
///
/// Copied from `gateway::registry::shell_word` (the state-dir fix `3530747`), cited rather than
/// re-derived — the same precedent as [`current_uid`] above, and for the same reason: `server`
/// cannot depend on `gateway` (the dependency runs the other way), and the pin directory's refusal
/// must read exactly as `gateway`'s does for `projects/` and `daemons/` (webfetch-plan.md Task 10,
/// coordinator ruling R8). Keep the two in step.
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

impl fmt::Display for PinStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PinStoreError::Directory { path, reason } => {
                write!(f, "{}: {reason}", path.display())?;
                // A too-permissive directory is refused, never repaired (this module's top doc
                // comment), so this message is where the user learns the one command that fixes
                // it — `gateway`'s wording for `projects/` and `daemons/`, verbatim (coordinator
                // ruling R8). Only this reason: for a symlink, a non-directory or another owner,
                // `chmod` would be wrong advice. (Here, as in `gateway`, the mode is checked
                // before the owner, so a directory another user owns can show this hint too; the
                // ownership is then the real fault. Kept to match `gateway`.)
                if let DirectoryReason::TooPermissive { .. } = reason {
                    write!(
                        f,
                        "; refused, not repaired — fix it with: chmod 700 {}",
                        shell_word(path)
                    )?;
                }
                Ok(())
            }
            PinStoreError::NotARegularFile { path } => {
                write!(f, "{}: exists and is not a regular file", path.display())
            }
            PinStoreError::LoosePermissions { path, mode } => write!(
                f,
                "{}: mode {mode:03o} is group- or other-accessible (refused, not repaired — \
                 remove the file if you know it is stale)",
                path.display()
            ),
            PinStoreError::Corrupt { path } => {
                write!(
                    f,
                    "{}: does not decode as a pin record file",
                    path.display()
                )
            }
            PinStoreError::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl fmt::Display for DirectoryReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DirectoryReason::Symlink => write!(f, "is a symlink"),
            DirectoryReason::NotADirectory => write!(f, "exists and is not a directory"),
            DirectoryReason::TooPermissive { mode } => {
                write!(f, "mode {mode:03o} is group- or other-accessible")
            }
            DirectoryReason::WrongOwner {
                owner_uid,
                current_uid,
            } => write!(
                f,
                "owned by uid {owner_uid}, expected the current uid {current_uid}"
            ),
        }
    }
}

/// This process's own uid, learned without `libc` — writes a scratch file into `dir` and reads
/// its owner back. Copied from `gateway::registry::current_uid`, cited rather than re-derived
/// (this module's doc comment on the duplication).
fn current_uid(dir: &Path) -> io::Result<u32> {
    let probe = dir.join(format!(".mcp-pins-uid-probe.{}", std::process::id()));
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)?;
    let uid = file.metadata()?.uid();
    drop(file);
    let _ = fs::remove_file(&probe);
    Ok(uid)
}

/// Verifies (or creates, at mode `0700`) the directory containing the pin file — the four
/// checks named in this module's top doc comment. A single attempt: unlike `daemons/`, which
/// many concurrent `hephaestus` invocations race to bootstrap, this directory backs one pin
/// file for one daemon's own lifetime, so the multi-round retry `open_daemons_dir` needs for
/// that race is not reproduced here.
fn verify_or_create_dir(dir: &Path) -> Result<(), PinStoreError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(PinStoreError::Directory {
                    path: dir.to_path_buf(),
                    reason: DirectoryReason::Symlink,
                });
            }
            if !meta.is_dir() {
                return Err(PinStoreError::Directory {
                    path: dir.to_path_buf(),
                    reason: DirectoryReason::NotADirectory,
                });
            }
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                return Err(PinStoreError::Directory {
                    path: dir.to_path_buf(),
                    reason: DirectoryReason::TooPermissive { mode },
                });
            }
            let current = current_uid(dir).map_err(|source| PinStoreError::Io {
                path: dir.to_path_buf(),
                source,
            })?;
            if meta.uid() != current {
                return Err(PinStoreError::Directory {
                    path: dir.to_path_buf(),
                    reason: DirectoryReason::WrongOwner {
                        owner_uid: meta.uid(),
                        current_uid: current,
                    },
                });
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = dir.parent() {
                fs::create_dir_all(parent).map_err(|source| PinStoreError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            fs::DirBuilder::new()
                .mode(0o700)
                .create(dir)
                .map_err(|source| PinStoreError::Io {
                    path: dir.to_path_buf(),
                    source,
                })
        }
        Err(source) => Err(PinStoreError::Io {
            path: dir.to_path_buf(),
            source,
        }),
    }
}

/// Everything the pin file holds, in memory: ONE `Mutex<Records>` in [`PinStore`], so MCP pins and
/// host pins share one lock and one writer (webfetch.md §6.4, Global Constraint 18).
#[derive(Default)]
struct Records {
    /// MCP pins by fingerprint — the type this file held alone before webfetch, unchanged.
    mcp: BTreeMap<McpFingerprint, PinRecord>,
    /// Host pins by SCOPE (`example.com`, `example.com:8443`): the file's key without
    /// [`HOST_KEY_PREFIX`].
    hosts: BTreeMap<String, HostPin>,
    /// Search-provider pins by provider id (`tavily`): the file's key without
    /// [`SEARCH_KEY_PREFIX`].
    searches: BTreeMap<String, ProviderPin>,
    /// Bash pins by project and prefix (the T2a brief): the file's key without
    /// [`BASH_KEY_PREFIX`], which is [`bash_key_of`]'s answer for the pin's own fields.
    bash: BTreeMap<String, BashPin>,
}

impl Records {
    /// Removes the entry a client's `approval/remembered` `remove` named by `id` — one of the
    /// three kinds that method lists, spelled as [`PinStore::remembered_list`] spells it (the
    /// file key). `true` when it was there. **An MCP key is never removed through here**, nor is
    /// any other string: an `id` of none of the three prefixes names nothing.
    fn remove_remembered(&mut self, id: &str) -> bool {
        if let Some(key) = id.strip_prefix(BASH_KEY_PREFIX) {
            self.bash.remove(key).is_some()
        } else if let Some(scope) = id.strip_prefix(HOST_KEY_PREFIX) {
            self.hosts.remove(scope).is_some()
        } else if let Some(provider) = id.strip_prefix(SEARCH_KEY_PREFIX) {
            self.searches.remove(provider).is_some()
        } else {
            false
        }
    }
}

/// One value of the saved object: a borrowed MCP pin or a borrowed host pin. `untagged`, so each
/// serializes exactly as its own struct does, in its own field order. Serialize-only: loading
/// tells the two kinds apart by KEY (`decode_records`), never by shape.
#[derive(Serialize)]
#[serde(untagged)]
enum Entry<'a> {
    /// An MCP pin, under its fingerprint.
    Mcp(&'a PinRecord),
    /// A host pin, under `webfetch:` + its scope.
    Host(&'a HostPin),
    /// A search-provider pin, under `websearch:` + its provider id.
    Search(&'a ProviderPin),
    /// A bash pin, under `bash:` + its project and prefix.
    Bash(&'a BashPin),
}

/// The whole store as the bytes [`PinStore::persist`] writes: one object, sorted by key (a hex
/// fingerprint sorts ahead of every `webfetch:` key, and those ahead of every `websearch:` key), so
/// the file's bytes are a function of its content (mcp.md §6.4's property, kept).
///
/// **Never through `serde_json::Value`** (webfetch.md §6.4, amended by the design review of
/// 2026-10-02): this workspace's runtime build of `serde_json` does not enable `preserve_order`
/// (only `tree-sitter`'s build-dependency does, and resolver 3 keeps build-dependency features
/// apart), so a `Value` object sorts its keys and would rewrite today's `server`/`tool`/
/// `pinned_at` as `pinned_at`/`server`/`tool` — changing the bytes of every existing file on its
/// first save. Each record serializes from its own struct instead.
fn encode_records(records: &Records) -> Vec<u8> {
    let mut entries: BTreeMap<String, Entry<'_>> = BTreeMap::new();
    for (fingerprint, record) in &records.mcp {
        entries.insert(fingerprint.as_str().to_owned(), Entry::Mcp(record));
    }
    for (scope, host) in &records.hosts {
        entries.insert(format!("{HOST_KEY_PREFIX}{scope}"), Entry::Host(host));
    }
    for (provider, pin) in &records.searches {
        entries.insert(format!("{SEARCH_KEY_PREFIX}{provider}"), Entry::Search(pin));
    }
    for (key, pin) in &records.bash {
        entries.insert(format!("{BASH_KEY_PREFIX}{key}"), Entry::Bash(pin));
    }
    serde_json::to_vec(&entries)
        .expect("a BTreeMap of PinRecord, HostPin, ProviderPin and BashPin always serializes")
}

/// The inverse of [`encode_records`], for [`open_or_create_records`]; `None` is
/// [`PinStoreError::Corrupt`]. The file is read as `BTreeMap<String, serde_json::Value>` (loading
/// may use a `Value`: nothing reads its key order), then each entry decodes by its KEY: a
/// `webfetch:` key is a [`HostPin`] whose own `host` and `port` must spell exactly that key, a
/// `websearch:` key is a [`ProviderPin`] under a non-empty provider id, a `bash:` key is a
/// [`BashPin`] whose own `project` and `prefix` must spell exactly that key, any other key is a
/// [`PinRecord`], as before. A file with none of the prefixes is today's format.
fn decode_records(raw: &[u8]) -> Option<Records> {
    let entries: BTreeMap<String, serde_json::Value> = serde_json::from_slice(raw).ok()?;
    let mut records = Records::default();
    for (key, value) in entries {
        if let Some(scope) = key.strip_prefix(HOST_KEY_PREFIX) {
            let pin: HostPin = serde_json::from_value(value).ok()?;
            if pin.scope() != scope {
                return None;
            }
            records.hosts.insert(scope.to_owned(), pin);
        } else if let Some(provider) = key.strip_prefix(SEARCH_KEY_PREFIX) {
            if provider.is_empty() {
                return None;
            }
            let pin: ProviderPin = serde_json::from_value(value).ok()?;
            records.searches.insert(provider.to_owned(), pin);
        } else if let Some(bash_key) = key.strip_prefix(BASH_KEY_PREFIX) {
            let pin: BashPin = serde_json::from_value(value).ok()?;
            if pin.key().as_deref() != Some(bash_key) {
                return None;
            }
            records.bash.insert(bash_key.to_owned(), pin);
        } else {
            let record: PinRecord = serde_json::from_value(value).ok()?;
            records.mcp.insert(McpFingerprint::new(key), record);
        }
    }
    Some(records)
}

/// Verifies an existing record file's own permissions (never follows a symlink — checked via
/// [`fs::symlink_metadata`]) and reads it, or creates a fresh, empty one at mode `0600` via
/// `create_new(true)` (this module's top doc comment).
fn open_or_create_records(path: &Path) -> Result<Records, PinStoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(PinStoreError::NotARegularFile {
                    path: path.to_path_buf(),
                });
            }
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                return Err(PinStoreError::LoosePermissions {
                    path: path.to_path_buf(),
                    mode,
                });
            }
            let raw = fs::read(path).map_err(|source| PinStoreError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            decode_records(&raw).ok_or_else(|| PinStoreError::Corrupt {
                path: path.to_path_buf(),
            })
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let empty = Records::default();
            let bytes = encode_records(&empty);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
                .map_err(|source| PinStoreError::Io {
                    path: path.to_path_buf(),
                    source,
                })?;
            use std::io::Write as _;
            file.write_all(&bytes).map_err(|source| PinStoreError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            file.sync_all().map_err(|source| PinStoreError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            Ok(empty)
        }
        Err(source) => Err(PinStoreError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// The sidecar file that serializes every read-modify-write of the approvals file ACROSS
/// processes: `<file>.lock`, beside it, created `0600` and never deleted. Not a lock on the
/// approvals file itself — [`write_private_file`] replaces that file by rename, so a lock on the
/// old inode would guard nothing once the new one is in place.
fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

/// How long a write waits for another daemon's write to finish before it gives up
/// ([`FileLock::take`]).
///
/// PROVENANCE: measured 2026-10-06 on this repository's host (macOS, Darwin 25.6, APFS): 80
/// consecutive `pin_bash` writes — the whole held section: a read, an encode, a scratch file
/// written and synced, a rename — against a file that grows to 7.8 KB, three runs: minimum 2.8 ms,
/// median 5.2 to 5.9 ms, 90th percentile 7.1 ms, worst 14.2 ms. 2 s is 140 times that worst case:
/// room for a busy disk (the sync is most of the time), without letting a wedged daemon hold this
/// one's dispatch thread — `approval/remembered`'s `remove` writes there, and every session's
/// appends wait behind it — for anything near the 30 minutes an approval waits
/// (`APPROVAL_TIMEOUT` in `controls.rs`).
const FILE_LOCK_WAIT: Duration = Duration::from_secs(2);

/// How often a waiting [`FileLock::take`] tries again. The held section is about 5 ms (the
/// measurement above), so polling at 5 ms adds about one section's latency to a write that has to
/// wait and costs almost no CPU; it is the interval `crates/vcs/src/git.rs`'s `POLL_INTERVAL`
/// uses for its child-process wait.
const FILE_LOCK_POLL: Duration = Duration::from_millis(5);

/// An exclusive advisory lock on [`lock_path`], held until this value drops (FX-b item 5). The
/// whole of a write — re-read, change, atomic rename — happens under it, so two project daemons
/// sharing one approvals file serialize at the file instead of overwriting each other: before
/// this, a daemon that read the file just before another removed a pin wrote that pin back.
///
/// **Bounded, never blocking.** `std::fs::File::try_lock` is polled every [`FILE_LOCK_POLL`] for
/// at most the store's wait ([`FILE_LOCK_WAIT`]). A lock that cannot be taken in time is a
/// [`PinStoreError::Io`] of kind `TimedOut` naming the lock file, which every caller already
/// handles as a failed write (the pin still holds in this daemon's memory, and `forget` says the
/// removal was not saved), so a policy decision never hangs on another process. The lock is the
/// kernel's `flock`, released when the file closes: a daemon that dies holding it frees it.
struct FileLock {
    /// Held only for its `Drop`: closing the file releases the lock.
    _held: fs::File,
}

impl FileLock {
    /// Takes the lock beside `path`, creating the sidecar `0600` if it is not there, waiting at
    /// most `wait`. A sidecar that is a symlink or not a regular file is refused, as the approvals
    /// file itself is ([`open_or_create_records`]).
    fn take(path: &Path, wait: Duration) -> Result<Self, PinStoreError> {
        let lock = lock_path(path);
        match fs::symlink_metadata(&lock) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                return Err(PinStoreError::NotARegularFile { path: lock });
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(source) => return Err(PinStoreError::Io { path: lock, source }),
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock)
            .map_err(|source| PinStoreError::Io {
                path: lock.clone(),
                source,
            })?;
        let deadline = Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(FileLock { _held: file }),
                Err(fs::TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(PinStoreError::Io {
                            path: lock,
                            source: io::Error::new(
                                io::ErrorKind::TimedOut,
                                format!(
                                    "another daemon held the approvals lock for more than {} ms",
                                    wait.as_millis()
                                ),
                            ),
                        });
                    }
                    std::thread::sleep(FILE_LOCK_POLL);
                }
                Err(fs::TryLockError::Error(source)) => {
                    return Err(PinStoreError::Io { path: lock, source });
                }
            }
        }
    }
}

/// A SHA-256 hex digest over `bytes` — `mcp::fingerprint`'s canonical bytes, hashed here with
/// the `sha2` `server` already depends on (mcp.md §1.3, §6.3). Mirrors
/// `crate::blob::content_address`'s own one-line shape.
fn hex_sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The on-disk pin store (mcp.md §6.4-§6.5): `core::McpApprovals`'s only real implementor, and
/// the write half `core::policy::AllowlistPolicy::remember` cannot itself be (this module's top
/// doc comment). Since webfetch-plan.md Task 10 it is also `core::WebApprovals`'s only real
/// implementor, over the same file and the same lock (webfetch.md §6.4).
/// **concurrent-turns-plan.md Task 1's audit #2 — is this second file's writer safe under
/// concurrent access? Answer: confirmed safe, and cheaply so.** [`PinStore::pin`]
/// (`crates/server/src/mcp_pins.rs`, below) is the one and only place this struct writes
/// `self.path`: it locks `self.records`, inserts the new `(McpFingerprint, PinRecord)` pair,
/// serializes the WHOLE post-insert map, and calls `fs::write(&self.path, bytes)` — all before
/// the `MutexGuard` returned by `.lock()` goes out of scope at the end of the function. So the
/// entire read-modify-serialize-write sequence is one atomic critical section: two concurrent
/// `pin()` calls can never interleave (the second blocks on the `Mutex` until the first's guard
/// drops, which is after its `fs::write` returns), and because each write serializes the FULL
/// map rather than a delta, the second call's write is a strict superset of the first's — no
/// lost update, no partial/torn on-disk state, no read-then-write race between two turn threads
/// each pinning a different fingerprint. `self.path` has exactly this one write site in the
/// module (`open`'s own `open_or_create_records`/`verify_or_create_dir` only ever run once, at
/// construction, before any second thread could hold a share of this `PinStore`), so there is
/// no second writer anywhere in the process to race against. This holds AS OF Task 1 with one
/// turn at a time and continues to hold once concurrent-turns-plan.md Task 3 makes two turn
/// threads able to call [`PinStore::pin`] at once — the `Mutex` already serializes them
/// correctly; nothing here changes with this task's `Arc`-ing of `Server.ingredients`/`clock`.
///
/// **Amended by webfetch-plan.md Task 10; the argument is unchanged and now covers two entry
/// points** (three since docs/design/websearch.md, [`PinStore::pin_search`], on the same terms).
/// [`PinStore::pin`] and [`PinStore::pin_web`] each lock `self.records`, insert, and
/// call the one private `persist`, which serializes the WHOLE store (MCP pins, host pins and
/// provider pins together) and writes `self.path` — still before the guard drops, so there is
/// still exactly one write site in the module and a second writer's file is still a strict
/// superset of the first's.
/// What keeps the FILE single-writer is webfetch-plan.md Global Constraint 18: one `PinStore` per
/// daemon per file (`open_without_mcp` is for a daemon with no MCP bundle; with MCP configured
/// the bundle's store IS the store).
///
/// **Amended by the T2a brief (2026-10-06): that was never the whole argument, and the part it
/// left out was a real hole.** The file is shared by every PROJECT's daemon, so "one store per
/// daemon" is several stores over one file, and the single write site saved this process's whole
/// map: whichever daemon pinned last dropped everything the others had pinned since they started.
/// The write now goes through [`PinStore::mutate`], which re-reads the file, applies only its own
/// one change, and writes atomically (this module's "One file, several daemons"). The in-process
/// argument above is unchanged and still what serializes two turn threads. The cross-process half
/// is the file lock (FX-b item 5; this module's "One file, several daemons").
pub struct PinStore {
    path: PathBuf,
    /// The server definitions and pool every fingerprint is computed from — behind a lock because
    /// [`PinStore::rebind`] swaps them when the daemon reloads its MCP config (docs/design/mcp.md
    /// §14). A reader takes the `Arc` and drops the lock at once (see [`PinStore::binding`]), so no
    /// lock is held across a connection, and a swap never waits for one.
    binding: Mutex<Arc<Binding>>,
    records: Mutex<Records>,
    /// How long a write waits for the file lock ([`FILE_LOCK_WAIT`]); a field only so a test can
    /// shorten it.
    lock_wait: Duration,
}

/// What a [`PinStore`] answers `status`/`observe` questions about: the resolved server
/// definitions and the live [`Pool`] over them (mcp.md §5.1's one pool per daemon). Replaced whole
/// by [`PinStore::rebind`], never edited, so a reader always sees a definition set and the pool
/// built from it together.
struct Binding {
    servers: BTreeMap<String, Result<ServerSpec, McpStatus>>,
    pool: Arc<Pool>,
}

/// Hand-written, not derived — `records`' `PinRecord`s are fine to print, but `pool` has no
/// `Debug` at all (`hephaestus_mcp::pool::Pool` derives none) and `servers`' `ServerSpec`
/// values already have their OWN hand-written, redacted `Debug`
/// (`hephaestus_mcp::config`'s doc comment on it) — printing them a second time through a
/// derive here would be redundant at best. Only `path` is worth printing on this type.
impl fmt::Debug for PinStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinStore")
            .field("path", &self.path)
            .finish()
    }
}

impl PinStore {
    /// Opens (or creates) the pin file at `path`, over the SAME resolved server definitions and
    /// the SAME live [`Pool`] `crate::mcp_ops::McpAdapter` wraps (mcp.md §5.1's one-pool rule —
    /// `servers`/`pool` are what let [`status`](McpApprovals::status) compute a *current*
    /// fingerprint to compare a pin against, per this module's top doc comment).
    pub fn open(
        path: PathBuf,
        pool: Arc<Pool>,
        servers: BTreeMap<String, Result<ServerSpec, McpStatus>>,
    ) -> Result<Self, PinStoreError> {
        let dir = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        verify_or_create_dir(&dir)?;
        let records = open_or_create_records(&path)?;
        Ok(PinStore {
            path,
            binding: Mutex::new(Arc::new(Binding { servers, pool })),
            records: Mutex::new(records),
            lock_wait: FILE_LOCK_WAIT,
        })
    }

    /// Points this store at a new set of server definitions and the pool built from them — the
    /// daemon's MCP config changed (docs/design/mcp.md §14) and **the store is kept, not
    /// reopened**: one pin store per daemon per file (webfetch-plan.md Global Constraint 18), so
    /// the pins already recorded, the one `Mutex` and the one writer all carry across. Nothing here
    /// touches `records` or the file: **a rebind approves nothing and forgets nothing.**
    ///
    /// Pins are fingerprints of a definition (mcp.md §6.3), so what a rebind changes is the
    /// question each pin is asked of. A pin recorded for a definition that is unchanged still
    /// matches it (`status` answers `Pinned`); an edited server hashes to a different fingerprint,
    /// so it is `Unpinned` and asks again; a removed one is `Unknown`, which also asks. No answer
    /// of an unchanged definition differs from before.
    ///
    /// A call already in flight keeps the binding it read ([`PinStore::binding`] hands out an
    /// `Arc`), so a swap neither blocks on nor corrupts it. The old pool's children stop when its
    /// last holder drops it — the adapter an earlier turn still holds, not this store.
    pub fn rebind(
        &self,
        pool: Arc<Pool>,
        servers: BTreeMap<String, Result<ServerSpec, McpStatus>>,
    ) {
        *self.binding.lock().expect("pin store binding poisoned") =
            Arc::new(Binding { servers, pool });
    }

    /// The current [`Binding`], by `Arc`: the lock is held only for the clone, so a caller can
    /// connect through `binding.pool` without holding it ([`PinStore::rebind`] never waits).
    fn binding(&self) -> Arc<Binding> {
        Arc::clone(&self.binding.lock().expect("pin store binding poisoned"))
    }

    /// [`Self::open`] with no MCP servers and an empty [`Pool`]: for a daemon that has no
    /// `.mcp.json` but still remembers the web hosts a human approved (webfetch.md §6.4, webfetch-
    /// plan.md Task 10). `Pool::new` over an empty `Config` contacts nothing, and with no
    /// `servers` every MCP `status` answers `Unknown` — so this store is exactly a host-pin store
    /// that already speaks the file's MCP half. `crates/mcp` is not touched
    /// (webfetch-plan.md Global Constraint 12): the empty `Config` is built from its public field.
    ///
    /// **One pin store per daemon per file** (Global Constraint 18). With MCP configured the MCP
    /// bundle's `PinStore` IS the store and this constructor is never also called; two
    /// `PinStore`s over one file would be two `Mutex`es and lost updates, which the single-writer
    /// argument on [`PinStore`] rests against.
    pub fn open_without_mcp(path: PathBuf) -> Result<Self, PinStoreError> {
        let pool = Arc::new(Pool::new(hephaestus_mcp::config::Config {
            servers: BTreeMap::new(),
        }));
        Self::open(path, pool, BTreeMap::new())
    }

    /// This store, waiting `wait` for the file lock instead of [`FILE_LOCK_WAIT`] — so the test of
    /// the timeout path does not cost two seconds.
    #[cfg(test)]
    fn with_lock_wait(mut self, wait: Duration) -> Self {
        self.lock_wait = wait;
        self
    }

    /// Computes the CURRENT fingerprint for `(server, tool)` — the live definition, never a
    /// stored one (this module's top doc comment). `Err(McpApproval)` when there is nothing to
    /// fingerprint at all (an unconfigured server, a misconfigured one, or a tool the server
    /// does not currently advertise) — always `Unknown`, never `Pinned`/`Unpinned`, since no
    /// fingerprint exists yet to report either of those about.
    ///
    /// **`tool: Some(_)` connects to the live [`Pool`] and is reached from exactly ONE place as
    /// of this module's amendment: [`PinningPolicy::remember`], strictly after an operator's own
    /// `AllowAlways`.** [`McpApprovals::status`]/[`Self::status_from_entry`] never call this arm
    /// — see the module's top doc comment for the finding that made this exception explicit
    /// rather than implicit.
    fn current_fingerprint(
        &self,
        server: &str,
        tool: Option<&str>,
    ) -> Result<McpFingerprint, McpApproval> {
        let binding = self.binding();
        let spec = match binding.servers.get(server) {
            None => {
                return Err(McpApproval::Unknown {
                    detail: format!("no MCP server named {server:?} is configured"),
                });
            }
            Some(Err(status)) => {
                return Err(McpApproval::Unknown {
                    detail: format!("MCP server {server:?} is not usable: {status:?}"),
                });
            }
            Some(Ok(spec)) => spec,
        };
        match tool {
            None => Ok(McpFingerprint::new(hex_sha256(&server_bytes(server, spec)))),
            Some(tool_name) => {
                let roster = binding.pool.roster(Some(server));
                let entry = roster
                    .servers
                    .into_iter()
                    .find(|entry| entry.name == server)
                    .ok_or_else(|| McpApproval::Unknown {
                        detail: format!("MCP server {server:?} did not answer"),
                    })?;
                let tool_entry = entry
                    .tools
                    .into_iter()
                    .find(|t| t.name == tool_name)
                    .ok_or_else(|| McpApproval::Unknown {
                        detail: format!(
                            "MCP server {server:?} advertises no tool named {tool_name:?}"
                        ),
                    })?;
                Ok(McpFingerprint::new(hex_sha256(&tool_bytes(
                    server,
                    tool_name,
                    tool_entry.description.as_deref(),
                    &tool_entry.input_schema,
                ))))
            }
        }
    }

    /// The fingerprint for one tool's CURRENT definition, computed from data the caller ALREADY
    /// has in hand — never a live call of this method's own. [`Self::observe`] and
    /// [`Self::fingerprint_from_entry`] are its two callers, over a live `roster` response
    /// either fetched moments ago inside the caller's own gated `Tool::execute`
    /// (`fingerprint_from_entry`) or handed in post-turn (`observe`'s own doc on why it takes
    /// `entry` rather than fetching one itself). A free function, not a method — it touches
    /// none of `PinStore`'s own fields.
    fn tool_fingerprint(
        server: &str,
        tool_name: &str,
        description: &str,
        input_schema: &serde_json::Value,
    ) -> McpFingerprint {
        McpFingerprint::new(hex_sha256(&tool_bytes(
            server,
            tool_name,
            Some(description),
            input_schema,
        )))
    }

    /// [`Self::tool_fingerprint`] for `tool_name`, read out of an ALREADY-FETCHED [`ServerEntry`]
    /// — the shape [`Self::status_from_entry`] needs and never connects to get (this module's
    /// top doc comment, this task's own finding). `Err(McpApproval::Unknown)` when `entry` does
    /// not currently advertise `tool_name` at all — the same "nothing to fingerprint" shape
    /// [`Self::current_fingerprint`]'s own `Err` arms use.
    fn fingerprint_from_entry(
        &self,
        server: &str,
        tool_name: &str,
        entry: &ServerEntry,
    ) -> Result<McpFingerprint, McpApproval> {
        let tool_entry = entry
            .tools
            .iter()
            .find(|t| t.name == tool_name)
            .ok_or_else(|| McpApproval::Unknown {
                detail: format!("MCP server {server:?} advertises no tool named {tool_name:?}"),
            })?;
        Ok(Self::tool_fingerprint(
            server,
            tool_name,
            &tool_entry.description,
            &tool_entry.input_schema,
        ))
    }

    /// `true` when the store already holds a pin recorded for `(server, tool)` BY NAME — never a
    /// freshly recomputed fingerprint, and never a live connection. This is
    /// [`McpApprovals::status`]'s fallback for a tool-level query with no in-turn [`ServerEntry`]
    /// to check freshness against: `decide` cannot connect to verify a pin is still fresh
    /// (mcp-plan.md Global Constraint 9/18), so freshness is instead re-verified LAZILY, the
    /// next time an `mcp_search` observes this server (`Self::observe`'s own re-ask evidence,
    /// `JournalEvent::McpServerObserved`), rather than on every single `mcp_call`. **Flagged in
    /// this task's own report as a candidate mcp.md §6.3 amendment**: that section's "a call
    /// whose definition has since mutated re-asks" is now precise only up to the server's next
    /// `mcp_search`, not literally true of every `mcp_call` — the necessary consequence of a
    /// constraint that forbids `decide` from connecting at all, not a shortcut chosen in
    /// isolation.
    fn matches_a_stored_pin(&self, server: &str, tool: &str) -> bool {
        let records = self.records.lock().expect("pin store mutex poisoned");
        records
            .mcp
            .values()
            .any(|record| record.server == server && record.tool.as_deref() == Some(tool))
    }

    /// `mcp_call`'s tool-level decision when this turn's own `mcp_search` already rostered
    /// `server` — [`TurnScopedApprovals`]'s own freshness-checked path, taking the already-
    /// fetched `entry` rather than calling [`Pool::roster`] itself, exactly the shape
    /// [`Self::observe`] already uses and for the identical reason (that method's own doc:
    /// mcp-plan.md Global Constraint 9, "every MCP round trip happens inside a `Tool::execute`").
    /// `Err`-shaped answers collapse into [`McpApproval::Unknown`] via
    /// [`Self::fingerprint_from_entry`] when `entry` does not name `tool_name` at all.
    pub(crate) fn status_from_entry(
        &self,
        server: &str,
        tool_name: &str,
        entry: &ServerEntry,
    ) -> McpApproval {
        let fingerprint = match self.fingerprint_from_entry(server, tool_name, entry) {
            Ok(fingerprint) => fingerprint,
            Err(approval) => return approval,
        };
        let records = self.records.lock().expect("pin store mutex poisoned");
        if records.mcp.contains_key(&fingerprint) {
            McpApproval::Pinned
        } else {
            McpApproval::Unpinned {
                summary: self.describe(server, Some(tool_name)),
                fingerprint,
            }
        }
    }

    /// A human-readable description of `(server, tool)`'s current definition, for
    /// `McpApproval::Unpinned`'s `summary` (mcp.md §6.2's two `Ask` rows: "the server
    /// definition ... or the call's bounded digest"). Never a credential value — `ServerSpec`'s
    /// own hand-written `Debug` already redacts `env`/header values, and this reuses it rather
    /// than re-deciding what to print.
    fn describe(&self, server: &str, tool: Option<&str>) -> String {
        let binding = self.binding();
        let spec_desc = match binding.servers.get(server) {
            Some(Ok(spec)) => format!("{spec:?}"),
            Some(Err(status)) => format!("{status:?}"),
            None => "<not configured>".to_string(),
        };
        match tool {
            None => format!("MCP server {server:?}: {spec_desc}"),
            Some(tool_name) => format!("MCP tool {tool_name:?} on server {server:?}: {spec_desc}"),
        }
    }

    /// Everything `JournalEvent::McpServerObserved` needs to know about `server` (mcp-plan.md
    /// Task 14, docs/design/mcp.md §8, §6.3), given the `ServerEntry` a live `roster` call
    /// ALREADY returned for it: its current `McpStatus`, its tools' digests (empty whenever
    /// `entry.tools` is, which `hephaestus_mcp::pool`'s own invariant makes true of every
    /// non-`Ready` status), the server-level fingerprint OBSERVED right now, and whatever
    /// server-level fingerprint is currently PINNED for it — the record with the latest
    /// `pinned_at` among every `(server, tool: None)` entry this store holds, so a STALE pin
    /// left over from before a definition change is still reported rather than silently
    /// dropped. `None` when no such record exists at all; `Some(f)` is not necessarily
    /// `observed` (mcp.md §6.3: "`Some(f)` with `f != observed` is the re-ask evidence").
    ///
    /// **Takes `entry` rather than calling [`Pool::roster`] itself, on purpose** — mcp-plan.md
    /// Global Constraint 9: "every MCP round trip happens inside a `Tool::execute`". This
    /// method is called from `crate::dispatch::Server::dispatch_submit_turn`'s post-turn append
    /// block, strictly AFTER `agent.run_turn` has returned and no `Tool::execute` is on the
    /// stack — a live call from there would be the un-gated round trip that constraint forbids.
    /// The caller supplies the `ServerEntry` its own `ObservingMcp::entry` captured DURING the
    /// turn's `mcp_search`, which is the one place this data was legitimately fetched. `tools`'
    /// per-tool fingerprints pass `Some(tool.description.as_str())` unconditionally, never
    /// `None`, because `entry: &hephaestus_core::ServerEntry` already collapsed "no
    /// description" and "" together at the `crate::mcp_ops` boundary
    /// (`mcp_ops::map_tool_entry`'s own doc comment) — a deliberate, pre-existing choice this
    /// method inherits rather than re-litigates.
    ///
    /// `Err` only when [`Self::current_fingerprint`]'s own `Err` fires — a server this store's
    /// resolved config has nothing to fingerprint at all (a `Disabled`/misconfigured server has
    /// no `ServerSpec` to hash in the first place, per that method's own doc). `crate::dispatch`'s
    /// post-turn append (mcp-plan.md Task 14) leaves such servers, AND any server touched only
    /// via `mcp_call` with no `entry` captured this turn, unobserved — a recorded gap, not an
    /// oversight.
    pub(crate) fn observe(
        &self,
        server: &str,
        entry: &ServerEntry,
    ) -> Result<ObservedServer, McpApproval> {
        let observed = self.current_fingerprint(server, None)?;

        let tools = entry
            .tools
            .iter()
            .map(|tool| {
                let fingerprint = Self::tool_fingerprint(
                    server,
                    &tool.name,
                    &tool.description,
                    &tool.input_schema,
                );
                McpToolDigest {
                    name: tool.name.clone(),
                    fingerprint,
                }
            })
            .collect();

        let records = self.records.lock().expect("pin store mutex poisoned");
        let pinned = records
            .mcp
            .iter()
            .filter(|(_, record)| record.server == server && record.tool.is_none())
            .max_by_key(|(_, record)| record.pinned_at.0)
            .map(|(fingerprint, _)| fingerprint.clone());

        Ok(ObservedServer {
            status: entry.status.clone(),
            observed,
            pinned,
            tools,
        })
    }

    /// Pins `fingerprint` to `record` and writes the file ([`Self::mutate`]: the file as it is
    /// now, with this one insert, written atomically; the same insert in memory).
    /// `core::policy::AllowlistPolicy::remember`'s missing write path (this module's top doc
    /// comment) — called by [`PinningPolicy::remember`], never directly by `core`.
    pub fn pin(&self, fingerprint: McpFingerprint, record: PinRecord) -> Result<(), PinStoreError> {
        self.mutate(|records| {
            records.mcp.insert(fingerprint.clone(), record.clone());
        })
    }

    /// Pins the web scope `url` names, exactly as [`Self::pin`] does (webfetch.md §6.4; called by
    /// [`PinningPolicy::remember`] strictly after an operator's own `AllowAlways`). Writes
    /// `webfetch:` + `url.pin_scope()`, with `host = url.host_key()` and `port =
    /// Some(url.port())` exactly when that scope names a port. It takes the parsed URL, not a
    /// string, so this store never works out a scheme's default port (Global Constraint 15,
    /// coordinator ruling R4): "the scope names a port" is read off the parser's own answer — the
    /// scope is longer than the host alone — and never decided here.
    ///
    /// Re-pinning a scope replaces its record, as `pin` replaces a fingerprint's: the in-memory
    /// map is authoritative while the daemon runs, even when the write fails.
    pub fn pin_web(
        &self,
        url: &hephaestus_fetch::FetchUrl,
        at: Timestamp,
    ) -> Result<(), PinStoreError> {
        let scope = url.pin_scope();
        let host = url.host_key();
        let port = if scope == host {
            None
        } else {
            Some(url.port())
        };
        self.mutate(|records| {
            records.hosts.insert(
                scope.clone(),
                HostPin {
                    host: host.clone(),
                    port,
                    pinned_at: at,
                },
            );
        })
    }

    /// Pins the search provider `provider` (`tavily`), exactly as [`Self::pin`] and
    /// [`Self::pin_web`] do; called by [`PinningPolicy::remember`], strictly after an operator's
    /// own `AllowAlways` for a `websearch` call. The pin covers every later search to that
    /// provider, whatever the query says. Re-pinning replaces the record, as `pin_web` does: the
    /// in-memory map is authoritative while the daemon runs, even when the write fails.
    pub fn pin_search(&self, provider: &str, at: Timestamp) -> Result<(), PinStoreError> {
        self.mutate(|records| {
            records
                .searches
                .insert(provider.to_owned(), ProviderPin { pinned_at: at });
        })
    }

    /// Pins the bash command `prefix` for the project rooted at `project`, exactly as
    /// [`Self::pin`] does (the T2a brief; called by [`PinningPolicy::remember`] strictly after an
    /// operator's own `AllowAlways`, with the prefixes `AllowlistPolicy::bash_prefixes_to_remember`
    /// names). Re-pinning the same prefix in the same project replaces its record.
    ///
    /// A pin that cannot be keyed — an empty prefix, a part holding NUL, a project path that is not
    /// UTF-8 ([`bash_key`]) — is not recorded and is not an error: the command simply asks again,
    /// which is what "never remembered" means.
    pub fn pin_bash(
        &self,
        project: &Path,
        prefix: &[String],
        at: Timestamp,
    ) -> Result<(), PinStoreError> {
        let project = project_spelling(project);
        let Some(key) = bash_key(&project, prefix) else {
            return Ok(());
        };
        let pin = BashPin {
            project: project.to_string_lossy().into_owned(),
            prefix: prefix.to_vec(),
            pinned_at: at,
        };
        self.mutate(|records| {
            records.bash.insert(key.clone(), pin.clone());
        })
    }

    /// Everything this store remembers that Settings can show a human, for the project rooted at
    /// `project` (the T2a brief's `approval/remembered`): that project's bash prefixes, then every
    /// webfetch host, then the search provider — each kind in key order, so the list is a function
    /// of the store. **MCP pins are not listed**: a fingerprint has no label a human could read,
    /// and `approval/remembered` neither lists nor removes them (they are managed by approving or
    /// editing the server). Another project's bash prefixes are not listed either, though they
    /// stay in the file. This is what THIS daemon enforces — its memory — not a re-read of the
    /// file, so a host another daemon pinned since this one started appears after a restart.
    ///
    /// `id` is the entry's file key (`bash:…`, `webfetch:example.com`, `websearch:tavily`), which
    /// [`Self::forget`] takes back; a client treats it as opaque.
    pub fn remembered_list(&self, project: &Path) -> Vec<RememberedApproval> {
        // The same spelling `pin_bash` wrote under and `remembered` reads under, so a pin the
        // daemon enforces is a pin Settings lists (FX-b item 3).
        let project = project_spelling(project);
        let records = self.records.lock().expect("pin store mutex poisoned");
        let project = project.to_str();
        let bash = records
            .bash
            .iter()
            .filter(|(_, pin)| Some(pin.project.as_str()) == project)
            .map(|(key, pin)| RememberedApproval {
                id: format!("{BASH_KEY_PREFIX}{key}"),
                kind: RememberedKind::Bash,
                label: pin.prefix.join(" "),
                project: Some(pin.project.clone()),
                pinned_at: pin.pinned_at,
            });
        let hosts = records.hosts.iter().map(|(scope, pin)| RememberedApproval {
            id: format!("{HOST_KEY_PREFIX}{scope}"),
            kind: RememberedKind::Webfetch,
            label: scope.clone(),
            project: None,
            pinned_at: pin.pinned_at,
        });
        let searches = records
            .searches
            .iter()
            .map(|(provider, pin)| RememberedApproval {
                id: format!("{SEARCH_KEY_PREFIX}{provider}"),
                kind: RememberedKind::Websearch,
                label: search_label(provider),
                project: None,
                pinned_at: pin.pinned_at,
            });
        bash.chain(hosts).chain(searches).collect()
    }

    /// Forgets the entry `id` names (an `id` from [`Self::remembered_list`]): `Ok(true)` when it was
    /// there, `Ok(false)` when it was not — including every `id` that is an MCP key or no key at
    /// all, which this method never touches. The entry leaves memory FIRST, so the next call
    /// asks again whatever happens to the file; the file is then rewritten without it
    /// ([`Self::mutate`]'s re-read, so another daemon's pins stay), and a failure to do that is the
    /// `Err` — the removal would not survive a restart, and the caller must say so.
    pub fn forget(&self, id: &str) -> Result<bool, PinStoreError> {
        let mut records = self.records.lock().expect("pin store mutex poisoned");
        if !records.remove_remembered(id) {
            return Ok(false);
        }
        self.rewrite_file(&|on_disk| {
            on_disk.remove_remembered(id);
        })?;
        Ok(true)
    }

    /// The file the approvals are stored in, for `approval/remembered`'s answer.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Applies ONE change — an insert or a remove — to what the file holds now and to this
    /// process's memory. **The one write site in this module** (beside [`Self::forget`], which
    /// shares [`Self::rewrite_file`]): it holds `self.records`' guard across the file write (the
    /// argument on [`PinStore`]), so two threads of this process cannot interleave, and it
    /// re-reads the file first, so another daemon's pins — one file, several daemons — survive
    /// this one's write (this module's top doc comment).
    ///
    /// The change reaches memory whether or not the file could be written: the in-memory map is
    /// authoritative while the daemon runs, so a pin the human just gave holds even when the disk
    /// refused it. `change` runs twice, once on each copy, so it must be the same insert or remove
    /// both times.
    fn mutate(&self, change: impl Fn(&mut Records)) -> Result<(), PinStoreError> {
        let mut records = self.records.lock().expect("pin store mutex poisoned");
        let written = self.rewrite_file(&change);
        change(&mut records);
        written
    }

    /// Re-reads the file (through [`open_or_create_records`], so a symlink, a loose mode or a
    /// document that does not decode is refused here exactly as at open, and a missing file is
    /// an empty one), applies `change` to what was read and writes the result atomically and
    /// private ([`write_private_file`]).
    ///
    /// Both callers hold `self.records`' guard, which serializes this process's threads; the
    /// exclusive file lock taken here ([`FileLock`], FX-b item 5) serializes the other daemons
    /// sharing the file, and is held across the read, the change and the rename, so no daemon's
    /// write is built on a read another's write has already outdated. A lock that cannot be taken
    /// in time is this function's `Err`, before anything is read or written.
    fn rewrite_file(&self, change: &dyn Fn(&mut Records)) -> Result<(), PinStoreError> {
        let _lock = FileLock::take(&self.path, self.lock_wait)?;
        let mut on_disk = open_or_create_records(&self.path)?;
        change(&mut on_disk);
        write_private_file(&self.path, &encode_records(&on_disk)).map_err(|source| {
            PinStoreError::Io {
                path: self.path.clone(),
                source,
            }
        })
    }
}

/// What a human reads for the search provider `provider` (`tavily`): its name capitalized and
/// "web search" — `Tavily web search`. The id is the whole of what the store knows about a
/// provider, so a second one reads the same way without a table to keep in step.
fn search_label(provider: &str) -> String {
    let mut chars = provider.chars();
    match chars.next() {
        Some(first) => format!("{}{} web search", first.to_uppercase(), chars.as_str()),
        None => "web search".to_string(),
    }
}

/// The bash half of the pin store (the T2a brief): what `AllowlistPolicy::decide` asks for a command
/// the allowlist rejects. A lookup of the exact `(project, prefix)` key under the one lock — never a
/// starts-with — that connects to nothing and writes nothing. A prefix that cannot be keyed
/// ([`bash_key`]) is never remembered.
impl BashApprovals for PinStore {
    fn remembered(&self, project: &Path, prefix: &[String]) -> bool {
        // Nothing remembered for any project: nothing to find, so no filesystem call either
        // ([`project_spelling`]'s doc says where the call is and is not made).
        if self
            .records
            .lock()
            .expect("pin store mutex poisoned")
            .bash
            .is_empty()
        {
            return false;
        }
        let project = project_spelling(project);
        let Some(key) = bash_key(&project, prefix) else {
            return false;
        };
        self.records
            .lock()
            .expect("pin store mutex poisoned")
            .bash
            .contains_key(&key)
    }
}

/// The web half of the pin store (webfetch.md §6.2, §6.4): what `AllowlistPolicy::decide` asks
/// for a `webfetch` call. Implemented with the trait's full path and never imported by name, so
/// that `store.status(..)` on a concrete `PinStore` keeps meaning [`McpApprovals::status`] here
/// (the note on this module's imports).
///
/// `url` is the model's `url` argument byte-for-byte, and [`hephaestus_fetch::parse`] — the one
/// parser, Global Constraint 15 — is the only thing here that reads it: a refusal is `Malformed`
/// in the parser's own words (the tool will refuse it again before any network, so the policy
/// `Allow`s it); otherwise the answer is `Pinned` when the store holds ANY of the URL's
/// `covering_scopes()`, else `Unpinned`, carrying the scope "Allow always" would pin and
/// §6.5's summary for it. It never connects and writes nothing: a lookup under the one lock.
impl hephaestus_core::WebApprovals for PinStore {
    fn status(&self, url: &str) -> WebApproval {
        let parsed = match hephaestus_fetch::parse(url) {
            Ok(parsed) => parsed,
            Err(refusal) => {
                return WebApproval::Malformed {
                    reason: refusal.to_string(),
                };
            }
        };
        let pinned = {
            let records = self.records.lock().expect("pin store mutex poisoned");
            parsed
                .covering_scopes()
                .iter()
                .any(|scope| records.hosts.contains_key(scope.as_str()))
        };
        if pinned {
            return WebApproval::Pinned;
        }
        let scope = parsed.pin_scope();
        let summary = unpinned_summary(&parsed, &scope);
        WebApproval::Unpinned { scope, summary }
    }

    /// What the store says about the search provider (docs/design/websearch.md): `Pinned` when the
    /// file holds `websearch:tavily`, else `Unpinned` naming the provider as the scope "Allow
    /// always" would pin, with the spec's card text (`core`'s constant, the one copy). A lookup
    /// under the one lock: it connects to nothing and writes nothing. No URL is involved, so
    /// `Malformed` cannot be the answer.
    fn search_status(&self) -> WebApproval {
        let pinned = self
            .records
            .lock()
            .expect("pin store mutex poisoned")
            .searches
            .contains_key(crate::web_ops::SEARCH_PROVIDER_ID);
        if pinned {
            WebApproval::Pinned
        } else {
            WebApproval::Unpinned {
                scope: crate::web_ops::SEARCH_PROVIDER_ID.to_string(),
                summary: hephaestus_core::WEBSEARCH_APPROVAL_SUMMARY.to_string(),
            }
        }
    }
}

/// The approval card's text for a URL no pin covers (webfetch.md §6.5, coordinator ruling R4): it
/// names exactly the `scope` "Allow always" will pin, in one of two forms — the default-ports form
/// when the scope is the host alone, the `host:port` form otherwise. Both clients show it whole and
/// neither parses the URL, so the scope can only come from here; `NoAsk` and Plan carry it
/// verbatim into their denials.
///
/// The "80" and "443" in the first form are §6.5's words, not a computation: which port is a
/// scheme's default is `FetchUrl::pin_scope`'s alone, and this function only compares its answer
/// with the host.
///
/// PROVENANCE: the two sentences are webfetch.md §6.5's, byte for byte; `core`'s own tests carry
/// the same two as fixtures (`SUMMARY_DEFAULT_PORT`, `SUMMARY_NON_DEFAULT_PORT`).
fn unpinned_summary(url: &hephaestus_fetch::FetchUrl, scope: &str) -> String {
    let host = url.host_key();
    if scope == host {
        format!(
            "{scope} is not an approved webfetch host; \"Allow always\" approves every later \
             fetch from {host} on the default ports (80 for http, 443 for https)"
        )
    } else {
        format!(
            "{scope} is not an approved webfetch host and port; \"Allow always\" approves every \
             later fetch from {host} on port {}",
            url.port()
        )
    }
}

impl McpApprovals for PinStore {
    /// `tool: None` (`mcp_search`'s question) is unchanged: `current_fingerprint(server, None)`
    /// only ever hashes the already-resolved [`ServerSpec`], never connects.
    ///
    /// `tool: Some(_)` (`mcp_call`'s question) is the amended half (this module's top doc
    /// comment, this task's own finding) — **never connects either, and this bare method has no
    /// per-turn data to check freshness against**, so it answers from exactly two sources, in
    /// order:
    ///
    /// 1. [`Self::matches_a_stored_pin`] — a prior pin already on file for this exact
    ///    `(server, tool)` name, trusted without recomputing anything (that method's own doc has
    ///    the argument for why this is the necessary shape, not a shortcut).
    /// 2. Otherwise `Ask`, off the SERVER-level fingerprint — still zero connection
    ///    (`current_fingerprint(server, None)`) — because this method has nothing sound to say
    ///    about the TOOL itself.
    ///
    /// [`Self::status_from_entry`] is the freshness-checked THIRD path — reached only through
    /// [`TurnScopedApprovals`], which has this turn's own captured [`ServerEntry`] to check
    /// against, never through this bare trait method.
    fn status(&self, server: &str, tool: Option<&str>) -> McpApproval {
        if let Some(tool_name) = tool {
            if self.matches_a_stored_pin(server, tool_name) {
                return McpApproval::Pinned;
            }
            return match self.current_fingerprint(server, None) {
                Ok(fingerprint) => McpApproval::Unpinned {
                    summary: format!(
                        "{} (no mcp_search ran this turn to confirm tool {tool_name:?}'s \
                         current definition, so only a previously-pinned exact name match \
                         would have answered Pinned without asking)",
                        self.describe(server, None)
                    ),
                    fingerprint,
                },
                Err(approval) => approval,
            };
        }
        let fingerprint = match self.current_fingerprint(server, None) {
            Ok(fingerprint) => fingerprint,
            Err(approval) => return approval,
        };
        let records = self.records.lock().expect("pin store mutex poisoned");
        if records.mcp.contains_key(&fingerprint) {
            McpApproval::Pinned
        } else {
            McpApproval::Unpinned {
                summary: self.describe(server, tool),
                fingerprint,
            }
        }
    }
}

/// The `Arc<dyn McpApprovals>` `crate::dispatch::Server::dispatch_submit_turn` wires into
/// [`AllowlistPolicy::with_mcp_approvals`] in place of a bare `Arc<PinStore>` (mcp-plan.md
/// Global Constraint 9/18, this task's own finding). Adds exactly one thing a bare `PinStore`
/// cannot have: THIS TURN's own captured MCP roster data — the identical
/// `Arc<Mutex<BTreeMap<String, ServerEntry>>>` [`crate::mcp_ops::ObservingMcp`] records into
/// during `mcp_search`'s own gated `Tool::execute` (`ObservingMcp::entries_handle`), shared
/// rather than duplicated, so an `mcp_call` for a server this turn's own `mcp_search` already
/// touched gets the freshness-checked answer ([`PinStore::status_from_entry`]) with zero
/// additional connection — the entry was fetched moments ago, inside the one place this data is
/// legitimately fetched at all. A server this turn's own `mcp_search` never touched falls
/// through to [`PinStore::status`]'s own two no-connection paths unchanged.
pub struct TurnScopedApprovals {
    pins: Arc<PinStore>,
    entries: Arc<Mutex<BTreeMap<String, ServerEntry>>>,
}

impl TurnScopedApprovals {
    /// Wraps `pins` with `entries` — see this type's own doc for why the two must be the SAME
    /// turn's own (a stale or foreign `entries` handle would answer a fresher-looking `Pinned`
    /// for a definition this turn's own `mcp_search` never actually confirmed). `entries` is
    /// typically [`crate::mcp_ops::ObservingMcp::entries_handle`]'s return value, constructed
    /// once per turn alongside the `ObservingMcp` itself
    /// (`crate::dispatch::Server::dispatch_submit_turn`'s own comment on why the two are built
    /// together).
    #[must_use]
    pub fn new(pins: Arc<PinStore>, entries: Arc<Mutex<BTreeMap<String, ServerEntry>>>) -> Self {
        TurnScopedApprovals { pins, entries }
    }
}

impl McpApprovals for TurnScopedApprovals {
    fn status(&self, server: &str, tool: Option<&str>) -> McpApproval {
        if let Some(tool_name) = tool {
            let entry = self
                .entries
                .lock()
                .expect("turn-scoped mcp entries mutex poisoned")
                .get(server)
                .cloned();
            if let Some(entry) = entry {
                return self.pins.status_from_entry(server, tool_name, &entry);
            }
        }
        self.pins.status(server, tool)
    }
}

/// Wraps a `core::AllowlistPolicy` (already carrying `pins` as its read-only `McpApprovals`)
/// with the WRITE access `core::Policy::remember` cannot itself have — see this module's top
/// doc comment for why the seam is shaped this way rather than a `remember` override on
/// `AllowlistPolicy` itself (that method, and the field it would need, are `core`'s file, out
/// of this task's scope; the `.superpowers`/plan text names it a Task 17 follow-up).
///
/// `decide` delegates unchanged. `remember` — called by `orchestrator::gate` strictly after an
/// `AllowAlways`, mcp.md §6.5 — recognizes `mcp_search`/`mcp_call` by name
/// (`core::policy::MCP_SEARCH_TOOL_NAME`/`MCP_CALL_TOOL_NAME`, both reachable without a core
/// edit since `core::policy` is `pub mod`), re-derives the same `(server, tool)` pair `decide`
/// would have checked, and pins ITS CURRENT fingerprint — never a fingerprint carried over from
/// `decide`'s own call, since `remember` runs strictly after `Proceed` and a definition could
/// in principle have changed in between (mcp.md §6.5's own ordering argument, quoted in
/// `core::orchestrator::gate`'s comment: "`remember` cannot manufacture a decision").
///
/// **`webfetch` (webfetch-plan.md Task 10, webfetch.md §6.4)** is recognized first, by
/// `core::policy::WEBFETCH_TOOL_NAME`: `remember` parses the call's string `url` with
/// `hephaestus_fetch::parse` and, on `Ok`, pins that URL's scope through [`PinStore::pin_web`]
/// (a scope, not a fingerprint — there is no definition to hash and nothing to connect to); on
/// anything else, a malformed URL included, it pins nothing.
///
/// **`websearch` (docs/design/websearch.md)** is recognized by `core::policy::WEBSEARCH_TOOL_NAME`
/// and pins the one provider through [`PinStore::pin_search`], whatever the call's arguments: the
/// approval was about where the query goes, not about what it says.
///
/// **`bash` (the T2a brief)** is recognized first, by `core::BASH_TOOL_NAME`: `remember` asks the
/// inner `AllowlistPolicy` which prefixes this approval covers
/// ([`AllowlistPolicy::bash_prefixes_to_remember`] — the very list the approval card's last sentence
/// was built from) and pins each, for the `cwd` the call ran in, through [`PinStore::pin_bash`]. A
/// line with a redirect, a variable prefix, a substitution, a wrapper like `sudo` or a flag where a
/// subcommand belongs yields none, so "Allow always" runs it once and stores nothing.
pub struct PinningPolicy {
    inner: AllowlistPolicy,
    pins: Arc<PinStore>,
    /// The turn's own clock read, taken once at construction (`Server::dispatch_submit_turn`'s
    /// existing `self.clock.now()` call, reused rather than read a second time) — never
    /// `SystemTime::now()`. `Policy::remember`'s signature carries no clock parameter, so this
    /// is the timestamp every pin this policy writes gets stamped with, whenever in the turn
    /// the `AllowAlways` actually lands.
    now: Timestamp,
}

impl PinningPolicy {
    /// Builds the wrapper. `inner` should already carry `pins.clone()` (as `Arc<dyn
    /// McpApprovals>`) via [`AllowlistPolicy::with_mcp_approvals`] and, for `webfetch`, as `Arc<dyn
    /// WebApprovals>` via [`AllowlistPolicy::with_web_approvals`] and, for `bash`, as `Arc<dyn
    /// BashApprovals>` via [`AllowlistPolicy::with_bash_approvals`] — this constructor wires none
    /// of them itself, so `decide` and `remember` are provably consulting the identical store.
    pub fn new(inner: AllowlistPolicy, pins: Arc<PinStore>, now: Timestamp) -> Self {
        PinningPolicy { inner, pins, now }
    }

    /// `(server, tool)` for `call`, per mcp.md §6.2's rows for the two proxy tool names — `None`
    /// for any other tool name, or for a proxy call missing the string argument(s) its own row
    /// needs (`decide` would already have refused those with `Ask`, so an `AllowAlways`
    /// reaching `remember` for one of them cannot happen in practice; `None` here is still the
    /// honest, non-panicking answer if it somehow did).
    fn pin_target(call: &ToolCallRef) -> Option<(String, Option<String>)> {
        let server = |call: &ToolCallRef| {
            call.args
                .get("server")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };
        match call.name.as_str() {
            hephaestus_core::policy::MCP_SEARCH_TOOL_NAME => server(call).map(|s| (s, None)),
            hephaestus_core::policy::MCP_CALL_TOOL_NAME => {
                let tool = call
                    .args
                    .get("tool")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                match (server(call), tool) {
                    (Some(server), Some(tool)) => Some((server, Some(tool))),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

impl Policy for PinningPolicy {
    fn decide(&self, call: &ToolCallRef, cwd: &Path) -> PolicyDecision {
        self.inner.decide(call, cwd)
    }

    fn remember(&self, call: &ToolCallRef, cwd: &Path) {
        self.inner.remember(call, cwd);
        // The T2a brief: `bash` pins the prefixes this approval covers, for the project it ran
        // in. The inner policy decides WHICH — the same answer the card's sentence was built
        // from — so a line it cannot remember (a redirect, an assignment prefix, a
        // substitution, `sudo`, a flag ahead of the subcommand) stores nothing here, and a
        // command that was already allowed stores nothing either. A write error is dropped, as
        // the others' are: the in-memory pin still holds for this daemon's lifetime. Returns,
        // as the arms below do: `bash` is not an MCP tool.
        if call.name == hephaestus_core::BASH_TOOL_NAME {
            if let Some(command) = call.args.get("command").and_then(|v| v.as_str()) {
                for prefix in self.inner.bash_prefixes_to_remember(command, cwd) {
                    let _ = self.pins.pin_bash(cwd, &prefix, self.now);
                }
            }
            return;
        }
        // Before the MCP `pin_target` logic (webfetch.md §6.4): `webfetch` is not an MCP tool, so
        // `pin_target` would answer `None` for it anyway, but the arm says what it does and
        // returns. The URL is parsed by the one parser (Global Constraint 15) — the same function
        // `decide` reached through `WebApprovals::status` — so what is pinned is the scope the
        // approval card named. A write error is dropped, as MCP's is: the in-memory pin still
        // holds for this daemon's lifetime.
        if call.name == hephaestus_core::policy::WEBFETCH_TOOL_NAME {
            let parsed = call
                .args
                .get("url")
                .and_then(|v| v.as_str())
                .map(hephaestus_fetch::parse);
            if let Some(Ok(url)) = parsed {
                let _ = self.pins.pin_web(&url, self.now);
            }
            return;
        }
        // `websearch`: the provider is what the card named, and what "Allow always" pins. Not an
        // MCP tool either, so the arm returns, as `webfetch`'s does. A write error is dropped, as
        // the others' are.
        if call.name == hephaestus_core::policy::WEBSEARCH_TOOL_NAME {
            let _ = self
                .pins
                .pin_search(crate::web_ops::SEARCH_PROVIDER_ID, self.now);
            return;
        }
        let Some((server, tool)) = Self::pin_target(call) else {
            return;
        };
        // `current_fingerprint`'s tool-level arm connects to the live `Pool` when `tool` is
        // `Some(_)` (that method's own doc). This is the ONE place this module still does that
        // — deliberately not widened by this task's own amendment to `status`/
        // `status_from_entry`, and flagged rather than quietly carried over: `remember` runs
        // strictly after the OPERATOR's own `AllowAlways` (mcp.md §6.5's ordering argument,
        // this struct's own doc), not before an unmade decision, so it is not the "a `Deny`
        // must never spawn or connect" defect this task's finding is about — but it is still,
        // by the letter of mcp-plan.md Global Constraint 9/18, a round trip outside a
        // `Tool::execute`, since it runs here, inside `orchestrator::gate`, strictly before the
        // `GateOutcome::Proceed` that licenses one. Reported, not fixed, in this task's own
        // report.
        let Ok(fingerprint) = self.pins.current_fingerprint(&server, tool.as_deref()) else {
            // The definition vanished between `decide`'s `Ask` and this `AllowAlways` (the
            // server was removed from config, or a tool disappeared from its roster) — nothing
            // sound to pin. `decide` will `Ask` again on the next call, which is the fail-closed
            // answer mcp.md §6.2 wants anyway.
            return;
        };
        let _ = self.pins.pin(
            fingerprint,
            PinRecord {
                server,
                tool,
                pinned_at: self.now,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap as Map;
    use std::path::PathBuf;

    fn fixture_path() -> PathBuf {
        let mut path = std::env::current_exe().expect("current_exe");
        path.pop();
        if path.ends_with("deps") {
            path.pop();
        }
        path.push("examples");
        path.push("fixture_server");
        if !path.is_file() {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
            let status = std::process::Command::new(cargo)
                .args([
                    "build",
                    "--example",
                    "fixture_server",
                    "-p",
                    "hephaestus-mcp",
                ])
                .status()
                .expect("cargo build --example fixture_server must run");
            assert!(
                status.success(),
                "cargo build --example fixture_server failed"
            );
        }
        assert!(path.is_file(), "fixture_server must exist at {path:?}");
        path
    }

    fn fixture_spec() -> ServerSpec {
        ServerSpec {
            transport: hephaestus_mcp::config::Transport::Stdio {
                command: fixture_path().to_str().expect("utf8 path").to_string(),
                args: Vec::new(),
                env: Map::new(),
            },
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "hephaestus-mcp-pins-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        dir
    }

    fn store_with(servers: Vec<(&str, ServerSpec)>, dir: &Path) -> PinStore {
        let mut config_servers: Map<String, Result<ServerSpec, McpStatus>> = Map::new();
        for (name, spec) in servers {
            config_servers.insert(name.to_string(), Ok(spec));
        }
        let pool = Arc::new(Pool::new(hephaestus_mcp::config::Config {
            servers: config_servers.clone(),
        }));
        PinStore::open(dir.join("mcp-approvals.json"), pool, config_servers)
            .expect("PinStore::open must succeed on a fresh directory")
    }

    /// A live `ServerEntry` for `server`, fetched through `crate::mcp_ops::McpAdapter` exactly
    /// as `ObservingMcp::roster` would capture one during a real `mcp_search` `Tool::execute`
    /// (`observe`'s own doc: it takes this rather than fetching it itself, mcp-plan.md Global
    /// Constraint 9) — a test-only stand-in for that capture, over the SAME `pool` `store`
    /// wraps, since these tests exercise `observe` directly rather than through a whole turn.
    fn live_entry(pool: &Arc<Pool>, server: &str) -> ServerEntry {
        let adapter = crate::mcp_ops::McpAdapter::new(Arc::clone(pool));
        hephaestus_core::McpOperations::roster(&adapter, Some(server))
            .servers
            .into_iter()
            .find(|entry| entry.name == server)
            .expect("server is configured and answered")
    }

    // ---- the pin file is created 0600 ----

    #[test]
    fn pin_file_is_created_mode_0600() {
        // Deliberately NOT pre-created: `PinStore::open` must create the containing directory
        // itself, at mode 0700 (`verify_or_create_dir`'s own `NotFound` branch) — pre-creating
        // it with `fs::create_dir_all`'s default mode would fail this store's OWN directory
        // check before the file-mode assertion below ever ran.
        let dir = temp_dir("fresh");
        let store = store_with(vec![], &dir);
        let meta = fs::metadata(&store.path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- a pre-existing looser-mode file is refused, not fixed ----

    #[test]
    fn pre_existing_looser_mode_file_is_refused_not_fixed() {
        let dir = temp_dir("loose");
        // This test's own setup needs the directory to already hold a file, so it must
        // pre-exist — set to the mode `verify_or_create_dir` itself would have created it at,
        // so the directory check passes and the ASSERTION below is actually exercising the
        // file-mode check, not the directory one.
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join("mcp-approvals.json");
        fs::write(&path, b"{}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        let pool = Arc::new(Pool::new(hephaestus_mcp::config::Config {
            servers: Map::new(),
        }));
        let result = PinStore::open(path.clone(), pool, Map::new());
        assert!(
            matches!(
                result,
                Err(PinStoreError::LoosePermissions { mode, .. }) if mode == 0o644
            ),
            "{result:?}"
        );
        // Not fixed: the file's mode is untouched by the refused attempt.
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o644);
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- a symlinked state directory is refused ----

    #[test]
    fn symlinked_state_directory_is_refused() {
        let real_dir = temp_dir("real");
        fs::create_dir_all(&real_dir).unwrap();
        let link_dir = temp_dir("link");
        std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();

        let pool = Arc::new(Pool::new(hephaestus_mcp::config::Config {
            servers: Map::new(),
        }));
        let result = PinStore::open(link_dir.join("mcp-approvals.json"), pool, Map::new());
        assert!(
            matches!(
                result,
                Err(PinStoreError::Directory {
                    reason: DirectoryReason::Symlink,
                    ..
                })
            ),
            "{result:?}"
        );
        let _ = fs::remove_file(&link_dir);
        let _ = fs::remove_dir_all(&real_dir);
    }

    // ---- status: unconfigured server is Unknown ----

    #[test]
    fn status_for_unconfigured_server_is_unknown() {
        let dir = temp_dir("unknown");
        let store = store_with(vec![], &dir);
        assert!(matches!(
            store.status("nope", None),
            McpApproval::Unknown { .. }
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- status: configured but unpinned server-level pair is Unpinned ----

    #[test]
    fn status_for_configured_unpinned_server_is_unpinned() {
        let dir = temp_dir("unpinned");
        let store = store_with(vec![("fixture", fixture_spec())], &dir);
        match store.status("fixture", None) {
            McpApproval::Unpinned { .. } => {}
            other => panic!("expected Unpinned, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- a pin written by pin() is readable by a second status() call ----

    #[test]
    fn a_pin_written_is_readable_by_a_later_status_call() {
        let dir = temp_dir("roundtrip");
        let store = store_with(vec![("fixture", fixture_spec())], &dir);

        let fingerprint = match store.status("fixture", None) {
            McpApproval::Unpinned { fingerprint, .. } => fingerprint,
            other => panic!("expected Unpinned before pinning, got {other:?}"),
        };
        store
            .pin(
                fingerprint,
                PinRecord {
                    server: "fixture".to_string(),
                    tool: None,
                    pinned_at: Timestamp(1234),
                },
            )
            .expect("pin must succeed");

        assert_eq!(store.status("fixture", None), McpApproval::Pinned);
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- `rebind` (docs/design/mcp.md §14): the store is kept, the definitions behind it swap ----

    /// A stdio `ServerSpec` over the fixture binary with `args` — the same server, defined
    /// differently, which is all a definition change is.
    fn fixture_spec_with(args: &[&str]) -> ServerSpec {
        ServerSpec {
            transport: hephaestus_mcp::config::Transport::Stdio {
                command: fixture_path().to_str().expect("utf8 path").to_string(),
                args: args.iter().map(|arg| arg.to_string()).collect(),
                env: Map::new(),
            },
        }
    }

    /// What a reload does to a store: a fresh pool over a new definition set, bound to the SAME
    /// store. Nothing is spawned (`Pool::new` is lazy), so no fixture process runs.
    fn rebind_to(store: &PinStore, servers: Vec<(&str, ServerSpec)>) {
        let servers: Map<String, Result<ServerSpec, McpStatus>> = servers
            .into_iter()
            .map(|(name, spec)| (name.to_string(), Ok(spec)))
            .collect();
        let pool = Arc::new(Pool::new(hephaestus_mcp::config::Config {
            servers: servers.clone(),
        }));
        store.rebind(pool, servers);
    }

    /// The property the live reload rests on: a pin recorded before a rebind for a definition
    /// that did not change still answers `Pinned` after it; the same server edited asks again
    /// (`Unpinned`, a different fingerprint); a removed one is `Unknown`, which also asks; and
    /// putting the original definition back finds the original pin where it was — a rebind
    /// approves nothing and forgets nothing.
    #[test]
    fn rebind_keeps_a_pin_for_an_unchanged_definition_and_asks_again_for_an_edited_one() {
        let dir = temp_dir("rebind-pins");
        let store = store_with(vec![("fixture", fixture_spec())], &dir);
        let fingerprint = match store.status("fixture", None) {
            McpApproval::Unpinned { fingerprint, .. } => fingerprint,
            other => panic!("expected Unpinned before pinning, got {other:?}"),
        };
        store
            .pin(
                fingerprint,
                PinRecord {
                    server: "fixture".to_string(),
                    tool: None,
                    pinned_at: Timestamp(11),
                },
            )
            .expect("pin must succeed");
        assert_eq!(store.status("fixture", None), McpApproval::Pinned);

        rebind_to(&store, vec![("fixture", fixture_spec())]);
        assert_eq!(
            store.status("fixture", None),
            McpApproval::Pinned,
            "an unchanged definition keeps its pin across a rebind"
        );

        rebind_to(&store, vec![("fixture", fixture_spec_with(&["--edited"]))]);
        match store.status("fixture", None) {
            McpApproval::Unpinned { summary, .. } => assert!(
                summary.contains("--edited"),
                "the card describes the edited definition: {summary}"
            ),
            other => panic!("an edited definition must ask again, got {other:?}"),
        }

        rebind_to(&store, vec![]);
        assert!(
            matches!(store.status("fixture", None), McpApproval::Unknown { .. }),
            "a removed server is Unknown, never Pinned"
        );

        rebind_to(&store, vec![("fixture", fixture_spec())]);
        assert_eq!(
            store.status("fixture", None),
            McpApproval::Pinned,
            "the original pin was never dropped"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A rebind is not a write: the pin file's bytes are untouched, and the records a store held
    /// before it — an MCP pin and a host pin here — are the records it holds after.
    #[test]
    fn rebind_writes_nothing_and_keeps_every_kind_of_pin() {
        let dir = temp_dir("rebind-no-write");
        let store = store_with(vec![("fixture", fixture_spec())], &dir);
        store
            .pin_web(&url("https://pinned.example/"), Timestamp(5))
            .expect("pin_web must succeed");
        let before = fs::read(&store.path).expect("the pin file exists");

        rebind_to(&store, vec![("other", fixture_spec_with(&["--other"]))]);

        assert_eq!(
            fs::read(&store.path).expect("the pin file still exists"),
            before,
            "a rebind must not touch the file"
        );
        assert_eq!(
            hephaestus_core::WebApprovals::status(&store, "https://pinned.example/x"),
            WebApproval::Pinned,
            "a host pin is not about MCP and survives a rebind"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A store opened with no servers — a daemon that started with none — is rebound to its first
    /// non-empty config: the same store, now answering for the new server.
    #[test]
    fn a_host_pin_only_store_is_rebound_to_the_first_non_empty_config() {
        let dir = temp_dir("rebind-first");
        let store = PinStore::open_without_mcp(dir.join("mcp-approvals.json"))
            .expect("open_without_mcp must succeed on a fresh directory");
        assert!(matches!(
            store.status("fixture", None),
            McpApproval::Unknown { .. }
        ));

        rebind_to(&store, vec![("fixture", fixture_spec())]);

        assert!(
            matches!(store.status("fixture", None), McpApproval::Unpinned { .. }),
            "the store now knows the server and, unpinned, asks"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- a tool-level pin, via `status_from_entry` — the freshness-checked path
    // (`TurnScopedApprovals`'s own), the "in-turn entry used" path of this task's three ----

    #[test]
    fn a_tool_level_pin_round_trips_through_status_from_entry() {
        let dir = temp_dir("tool-roundtrip");
        let store = store_with(vec![("fixture", fixture_spec())], &dir);
        // `live_entry` stands in for what `ObservingMcp::entry` would have captured during
        // this turn's own `mcp_search` `Tool::execute` — the test's own connection, not
        // `status_from_entry`'s (that method's own doc: it takes `entry` rather than fetching
        // one, mcp-plan.md Global Constraint 9).
        let entry = live_entry(&store.binding().pool, "fixture");

        let fingerprint = match store.status_from_entry("fixture", "echo", &entry) {
            McpApproval::Unpinned { fingerprint, .. } => fingerprint,
            other => panic!("expected Unpinned before pinning, got {other:?}"),
        };
        store
            .pin(
                fingerprint,
                PinRecord {
                    server: "fixture".to_string(),
                    tool: Some("echo".to_string()),
                    pinned_at: Timestamp(5678),
                },
            )
            .expect("pin must succeed");

        assert_eq!(
            store.status_from_entry("fixture", "echo", &entry),
            McpApproval::Pinned
        );
        // A different tool on the same server stays unpinned — the pin is per-tool, not
        // per-server.
        match store.status_from_entry("fixture", "add", &entry) {
            McpApproval::Unpinned { .. } => {}
            other => panic!("expected Unpinned for a different tool, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_from_entry_is_unknown_for_a_tool_the_entry_does_not_advertise() {
        let dir = temp_dir("tool-entry-unknown");
        let store = store_with(vec![("fixture", fixture_spec())], &dir);
        let entry = live_entry(&store.binding().pool, "fixture");
        assert!(matches!(
            store.status_from_entry("fixture", "no-such-tool", &entry),
            McpApproval::Unknown { .. }
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- `McpApprovals::status`'s tool-level branch, with NO in-turn entry — the other two of
    // this task's three paths. Neither ever calls `self.pool` (mcp-plan.md Global Constraint
    // 9/18, `crates/server/tests/mcp.rs`'s `mcp_search_denied_by_policy_never_spawns_the_
    // fixture_process`'s own header comment has the finding this closes): the adversarial,
    // process-table-level proof that `mcp_call`'s `decide()` path never spawns lives in that
    // file, over the SAME fixture binary this module's own tests already use; these are the
    // decision-logic proofs, one per path. ----

    #[test]
    fn status_for_a_pinned_tool_with_no_in_turn_entry_trusts_the_stored_pin_without_connecting() {
        let dir = temp_dir("call-pinned-no-entry");
        let store = store_with(vec![("fixture", fixture_spec())], &dir);
        // A STAND-IN fingerprint, not one `hex_sha256(&tool_bytes(..))` could ever have
        // produced — proof that `status`'s no-entry tool-level branch matches by `(server,
        // tool)` NAME alone (`matches_a_stored_pin`'s own doc), never by recomputing a real one,
        // which is what would require the live connection this task's finding forbids here.
        store
            .pin(
                McpFingerprint::new("not-a-real-hash-stand-in"),
                PinRecord {
                    server: "fixture".to_string(),
                    tool: Some("echo".to_string()),
                    pinned_at: Timestamp(1),
                },
            )
            .expect("pin must succeed");

        assert_eq!(store.status("fixture", Some("echo")), McpApproval::Pinned);
        // A tool NEVER pinned, same server, same no-entry path: falls through to path 3, Ask.
        match store.status("fixture", Some("add")) {
            McpApproval::Unpinned { .. } => {}
            other => panic!("expected Unpinned for a never-pinned tool, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_for_an_unpinned_tool_with_no_in_turn_entry_asks_off_the_server_level_fingerprint() {
        let dir = temp_dir("call-no-entry-ask");
        let store = store_with(vec![("fixture", fixture_spec())], &dir);

        let server_level_fingerprint = match store.status("fixture", None) {
            McpApproval::Unpinned { fingerprint, .. } => fingerprint,
            other => panic!("expected the server itself to be Unpinned too, got {other:?}"),
        };
        match store.status("fixture", Some("echo")) {
            McpApproval::Unpinned { fingerprint, .. } => {
                assert_eq!(
                    fingerprint, server_level_fingerprint,
                    "with no in-turn entry and no stored pin, the tool-level Ask reuses the \
                     SERVER-level fingerprint — the only one computable with zero connection"
                );
            }
            other => panic!("expected Unpinned, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_for_a_tool_on_an_unconfigured_server_with_no_in_turn_entry_is_unknown() {
        let dir = temp_dir("call-no-entry-unconfigured");
        let store = store_with(vec![], &dir);
        assert!(matches!(
            store.status("nope", Some("echo")),
            McpApproval::Unknown { .. }
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- `TurnScopedApprovals`: prefers the in-turn entry when one exists, falls back to
    // `PinStore::status` (the no-entry paths above) otherwise ----

    #[test]
    fn turn_scoped_approvals_prefers_the_in_turn_entry_when_one_is_recorded() {
        let dir = temp_dir("turn-scoped-with-entry");
        let store = Arc::new(store_with(vec![("fixture", fixture_spec())], &dir));
        let entry = live_entry(&store.binding().pool, "fixture");

        // A STAND-IN pin, keyed under the NAME-MATCH shape `PinStore::status`'s no-entry path
        // would accept — proves `TurnScopedApprovals` does NOT take that shortcut when an entry
        // IS available: it must recompute from `entry` and find this stand-in un-pinned.
        store
            .pin(
                McpFingerprint::new("not-a-real-hash-stand-in"),
                PinRecord {
                    server: "fixture".to_string(),
                    tool: Some("echo".to_string()),
                    pinned_at: Timestamp(1),
                },
            )
            .expect("pin must succeed");

        let entries: Arc<Mutex<BTreeMap<String, ServerEntry>>> =
            Arc::new(Mutex::new(Map::from([(
                "fixture".to_string(),
                entry.clone(),
            )])));
        let approvals = TurnScopedApprovals::new(Arc::clone(&store), entries);

        match approvals.status("fixture", Some("echo")) {
            McpApproval::Unpinned { fingerprint, .. } => {
                // Pin THIS fingerprint (the real, entry-derived one) and confirm it then reads
                // Pinned — round-tripping through the entry-aware path end to end.
                store
                    .pin(
                        fingerprint,
                        PinRecord {
                            server: "fixture".to_string(),
                            tool: Some("echo".to_string()),
                            pinned_at: Timestamp(2),
                        },
                    )
                    .expect("pin must succeed");
            }
            other => panic!(
                "expected Unpinned (the stand-in must not satisfy the entry-derived check), got \
                 {other:?}"
            ),
        }
        assert_eq!(
            approvals.status("fixture", Some("echo")),
            McpApproval::Pinned
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn turn_scoped_approvals_falls_back_to_pin_store_status_with_no_entry() {
        let dir = temp_dir("turn-scoped-no-entry");
        let store = Arc::new(store_with(vec![("fixture", fixture_spec())], &dir));
        let entries: Arc<Mutex<BTreeMap<String, ServerEntry>>> = Arc::new(Mutex::new(Map::new()));
        let approvals = TurnScopedApprovals::new(Arc::clone(&store), entries);

        assert_eq!(
            approvals.status("fixture", Some("echo")),
            store.status("fixture", Some("echo")),
            "with no entry recorded for \"fixture\" this turn, TurnScopedApprovals must answer \
             exactly what the bare PinStore's own no-entry path answers"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- PinningPolicy: decide delegates, remember pins on AllowAlways-shaped input ----

    #[test]
    fn pinning_policy_remember_pins_a_search_and_decide_then_allows() {
        let dir = temp_dir("policy");
        let store = Arc::new(store_with(vec![("fixture", fixture_spec())], &dir));

        let inner =
            AllowlistPolicy::v1().with_mcp_approvals(Arc::clone(&store) as Arc<dyn McpApprovals>);
        let policy = PinningPolicy::new(inner, Arc::clone(&store), Timestamp(42));

        let call = ToolCallRef {
            id: hephaestus_events::ToolCallId::new("call-1"),
            slot: 0,
            name: hephaestus_core::policy::MCP_SEARCH_TOOL_NAME.to_string(),
            args: serde_json::json!({"server": "fixture"}),
        };
        let cwd = Path::new("/tmp");

        // Before remembering: Ask (Unpinned).
        assert!(matches!(
            policy.decide(&call, cwd),
            PolicyDecision::Ask { .. }
        ));

        policy.remember(&call, cwd);

        // After remembering: Allow (Pinned).
        assert_eq!(policy.decide(&call, cwd), PolicyDecision::Allow);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinning_policy_remember_ignores_non_mcp_tools() {
        let dir = temp_dir("policy-non-mcp");
        let store = Arc::new(store_with(vec![], &dir));
        let inner =
            AllowlistPolicy::v1().with_mcp_approvals(Arc::clone(&store) as Arc<dyn McpApprovals>);
        let policy = PinningPolicy::new(inner, Arc::clone(&store), Timestamp(1));

        let call = ToolCallRef {
            id: hephaestus_events::ToolCallId::new("call-1"),
            slot: 0,
            name: "bash".to_string(),
            args: serde_json::json!({"command": "ls"}),
        };
        // Must not panic and must not write a pin for an unrelated tool.
        policy.remember(&call, Path::new("/tmp"));
        let records = store.records.lock().unwrap();
        assert!(records.mcp.is_empty());
    }

    // ---- PinStore::observe: mcp-plan.md Task 14 ----

    #[test]
    fn observe_reports_ready_status_and_tool_digests_with_no_pin() {
        let dir = temp_dir("observe-unpinned");
        let store = store_with(vec![("fixture", fixture_spec())], &dir);

        let entry = live_entry(&store.binding().pool, "fixture");
        let observed = store.observe("fixture", &entry).expect("fixture resolves");
        assert!(matches!(observed.status, McpStatus::Ready { tools: 2, .. }));
        assert_eq!(observed.pinned, None, "nothing has been pinned yet");
        let mut names: Vec<&str> = observed.tools.iter().map(|t| t.name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["add", "echo"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn observe_reports_the_server_level_fingerprint_pinned_when_it_matches_observed() {
        let dir = temp_dir("observe-pinned-matching");
        let store = store_with(vec![("fixture", fixture_spec())], &dir);

        let entry = live_entry(&store.binding().pool, "fixture");
        let observed = store.observe("fixture", &entry).expect("fixture resolves");
        store
            .pin(
                observed.observed.clone(),
                PinRecord {
                    server: "fixture".to_string(),
                    tool: None,
                    pinned_at: Timestamp(10),
                },
            )
            .expect("pin must succeed");

        let observed_again = store.observe("fixture", &entry).expect("fixture resolves");
        assert_eq!(observed_again.pinned, Some(observed.observed.clone()));
        assert_eq!(observed_again.observed, observed.observed);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn observe_reports_a_stale_pin_that_differs_from_the_current_observation() {
        // mcp.md §6.3's re-ask evidence: pin the server at its ORIGINAL definition, then
        // observe it again under a DIFFERENT `ServerSpec` (an extra arg — the same shape the
        // fixture server's `--mutate-schema` flag gives a real re-configuration) — `observe`
        // must still report the stale pin, not `None`, so a caller can tell the pin is wrong
        // rather than merely absent.
        let dir = temp_dir("observe-stale-pin");
        let original = store_with(vec![("fixture", fixture_spec())], &dir);
        let original_entry = live_entry(&original.binding().pool, "fixture");
        let original_fingerprint = original
            .observe("fixture", &original_entry)
            .expect("fixture resolves")
            .observed;
        original
            .pin(
                original_fingerprint.clone(),
                PinRecord {
                    server: "fixture".to_string(),
                    tool: None,
                    pinned_at: Timestamp(10),
                },
            )
            .expect("pin must succeed");
        drop(original);

        let mut mutated_spec = fixture_spec();
        if let hephaestus_mcp::config::Transport::Stdio { args, .. } = &mut mutated_spec.transport {
            args.push("--mutate-schema".to_string());
        }
        let mut servers: Map<String, Result<ServerSpec, McpStatus>> = Map::new();
        servers.insert("fixture".to_string(), Ok(mutated_spec));
        let pool = Arc::new(Pool::new(hephaestus_mcp::config::Config {
            servers: servers.clone(),
        }));
        let mutated = PinStore::open(dir.join("mcp-approvals.json"), pool, servers)
            .expect("PinStore::open must succeed reopening the same pin file");

        let mutated_entry = live_entry(&mutated.binding().pool, "fixture");
        let observed = mutated
            .observe("fixture", &mutated_entry)
            .expect("fixture still resolves");
        assert_ne!(
            observed.observed, original_fingerprint,
            "the extra arg must move the server-level fingerprint"
        );
        assert_eq!(
            observed.pinned,
            Some(original_fingerprint),
            "the stale pin is reported, not silently dropped"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn observe_errs_for_a_server_with_nothing_to_fingerprint() {
        let dir = temp_dir("observe-unconfigured");
        let store = store_with(vec![], &dir);
        // `current_fingerprint` (the first thing `observe` does) fails before `entry` is ever
        // read, since `store`'s resolved config has nothing named "nope" to hash — so this
        // placeholder, unlike every other test's `live_entry`, is never inspected.
        let placeholder = ServerEntry {
            name: "nope".to_string(),
            status: McpStatus::NotConfigured,
            tools: Vec::new(),
        };
        assert!(matches!(
            store.observe("nope", &placeholder),
            Err(McpApproval::Unknown { .. })
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- host pins: webfetch-plan.md Task 10, webfetch.md §6.3-§6.5 --------------------------
    //
    // These tests open the store through `open_without_mcp` — the constructor a daemon with no
    // `.mcp.json` uses — and read the web half's answers through `hephaestus_core::WebApprovals`
    // by full path (`web_status`): this module imports only `McpApprovals`, so `store.status(..)`
    // on a concrete `PinStore` stays unambiguous (the note on the module's imports).

    /// Two 64-digit lowercase-hex keys: the shape `hex_sha256` gives a real fingerprint, so they
    /// sort exactly where real MCP keys sort — ahead of every `webfetch:` key.
    const MCP_KEY_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const MCP_KEY_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    /// §6.5's two summaries, for `example.com`, copied from the spec: the default-ports form (the
    /// URL is on its scheme's default port) and the `host:port` form (any other).
    const SUMMARY_DEFAULT_PORT: &str = "example.com is not an approved webfetch host; \
         \"Allow always\" approves every later fetch from example.com on the default ports \
         (80 for http, 443 for https)";
    const SUMMARY_NON_DEFAULT_PORT: &str = "example.com:8443 is not an approved webfetch host and \
         port; \"Allow always\" approves every later fetch from example.com on port 8443";

    /// `template` with `@A` and `@B` replaced by the two keys above, so a fixture reads as the
    /// literal JSON it is.
    fn with_keys(template: &str) -> String {
        template.replace("@A", MCP_KEY_A).replace("@B", MCP_KEY_B)
    }

    /// A fresh `0700` directory — the mode `verify_or_create_dir` itself creates — for a test
    /// that pre-writes the pin file.
    fn private_dir(name: &str) -> PathBuf {
        let dir = temp_dir(name);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    fn pin_file(dir: &Path) -> PathBuf {
        dir.join("mcp-approvals.json")
    }

    /// Writes `contents` as `dir`'s pin file at mode `0600` and returns its path.
    fn write_pin_file(dir: &Path, contents: &str) -> PathBuf {
        let path = pin_file(dir);
        fs::write(&path, contents).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        path
    }

    /// The pin file's bytes as text (they are always ASCII JSON).
    fn file_text(path: &Path) -> String {
        String::from_utf8(fs::read(path).unwrap()).unwrap()
    }

    /// A host-pin store over `dir`'s pin file (`dir` need not exist yet).
    fn web_store(dir: &Path) -> PinStore {
        PinStore::open_without_mcp(pin_file(dir)).expect("open_without_mcp must succeed")
    }

    /// `text` through the one parser.
    fn url(text: &str) -> hephaestus_fetch::FetchUrl {
        hephaestus_fetch::parse(text)
            .unwrap_or_else(|refusal| panic!("{text:?} must parse: {refusal}"))
    }

    /// What the store says about `text`, through the `WebApprovals` seam `AllowlistPolicy` reads.
    fn web_status(store: &PinStore, text: &str) -> WebApproval {
        hephaestus_core::WebApprovals::status(store, text)
    }

    /// The scope an `Unpinned` answer names; `None` for the other two answers. Exhaustive, no `_`
    /// arm (webfetch-plan.md Global Constraint 9): a fourth `WebApproval` is a compile error here
    /// too, not a test that quietly falls through.
    fn unpinned_scope(approval: &WebApproval) -> Option<&str> {
        match approval {
            WebApproval::Unpinned { scope, .. } => Some(scope.as_str()),
            WebApproval::Pinned | WebApproval::Malformed { .. } => None,
        }
    }

    /// The summary an `Ask` carries; `None` for `Allow` and `Deny`. Exhaustive, for the same
    /// reason as [`unpinned_scope`].
    fn ask_summary(decision: &PolicyDecision) -> Option<&str> {
        match decision {
            PolicyDecision::Ask { summary } => Some(summary.as_str()),
            PolicyDecision::Allow | PolicyDecision::Deny { .. } => None,
        }
    }

    /// A `PinRecord` for the server `fixture`: server-level for `None`, tool-level for `Some`.
    fn mcp_pin(tool: Option<&str>, pinned_at: u64) -> PinRecord {
        PinRecord {
            server: "fixture".to_string(),
            tool: tool.map(str::to_string),
            pinned_at: Timestamp(pinned_at),
        }
    }

    /// A `webfetch` call carrying `args`, as the model would send it.
    fn webfetch_call(args: serde_json::Value) -> ToolCallRef {
        ToolCallRef {
            id: hephaestus_events::ToolCallId::new("call-1"),
            slot: 0,
            name: hephaestus_core::policy::WEBFETCH_TOOL_NAME.to_string(),
            args,
        }
    }

    /// A `PinningPolicy` over `store`, wired the way production wires it: the inner
    /// `AllowlistPolicy` reads the store through `with_web_approvals`.
    fn web_policy(store: &Arc<PinStore>, now: u64) -> PinningPolicy {
        let inner = AllowlistPolicy::v1()
            .with_web_approvals(Arc::clone(store) as Arc<dyn hephaestus_core::WebApprovals>);
        PinningPolicy::new(inner, Arc::clone(store), Timestamp(now))
    }

    // ---- the file: today's format loads unchanged; mixed files round-trip byte for byte ----

    #[test]
    fn a_file_in_todays_mcp_only_format_loads_and_saves_byte_identically() {
        // The fixture, and the proof that it IS today's format: what the pre-webfetch save wrote
        // was `serde_json::to_vec` of exactly this `BTreeMap<McpFingerprint, PinRecord>`.
        let legacy: BTreeMap<McpFingerprint, PinRecord> = BTreeMap::from([
            (McpFingerprint::new(MCP_KEY_A), mcp_pin(None, 10)),
            (McpFingerprint::new(MCP_KEY_B), mcp_pin(Some("echo"), 20)),
        ]);
        let contents = with_keys(concat!(
            r#"{"@A":{"server":"fixture","tool":null,"pinned_at":10},"#,
            r#""@B":{"server":"fixture","tool":"echo","pinned_at":20}}"#,
        ));
        assert_eq!(
            serde_json::to_string(&legacy).unwrap(),
            contents,
            "the fixture is today's format, field order and `null` included"
        );

        let dir = private_dir("legacy-bytes");
        let path = write_pin_file(&dir, &contents);
        let store = PinStore::open_without_mcp(path.clone()).expect("today's format must load");
        {
            let records = store.records.lock().unwrap();
            assert_eq!(
                records.mcp, legacy,
                "every MCP record loads as it always did"
            );
            assert!(
                records.hosts.is_empty(),
                "a file with no webfetch: key holds no host pin"
            );
        }

        // Pin each record again, unchanged: the whole store is rewritten from memory, and the
        // bytes must not move — key order, `server`/`tool`/`pinned_at` field order, `null`.
        store
            .pin(McpFingerprint::new(MCP_KEY_A), mcp_pin(None, 10))
            .expect("pin must succeed");
        assert_eq!(file_text(&path), contents);
        store
            .pin(McpFingerprint::new(MCP_KEY_B), mcp_pin(Some("echo"), 20))
            .expect("pin must succeed");
        assert_eq!(file_text(&path), contents);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mixed_file_round_trips_byte_identically_and_sorts_hex_keys_ahead_of_webfetch_keys() {
        let expected = with_keys(concat!(
            r#"{"@A":{"server":"fixture","tool":null,"pinned_at":10},"#,
            r#""@B":{"server":"fixture","tool":"echo","pinned_at":20},"#,
            r#""webfetch:example.com":{"host":"example.com","pinned_at":30},"#,
            r#""webfetch:example.org":{"host":"example.org","pinned_at":40}}"#,
        ));
        let dir = temp_dir("mixed-build");
        let path = pin_file(&dir);
        let store = web_store(&dir);
        // Built in the order furthest from sorted — host, MCP, host, MCP — and through a URL with
        // a path and the other scheme, since neither is part of a scope.
        store
            .pin_web(&url("https://example.org/"), Timestamp(40))
            .expect("pin_web must succeed");
        store
            .pin(McpFingerprint::new(MCP_KEY_B), mcp_pin(Some("echo"), 20))
            .expect("pin must succeed");
        store
            .pin_web(&url("http://example.com/some/page?q=1"), Timestamp(30))
            .expect("pin_web must succeed");
        store
            .pin(McpFingerprint::new(MCP_KEY_A), mcp_pin(None, 10))
            .expect("pin must succeed");
        assert_eq!(
            file_text(&path),
            expected,
            "hex keys first, then webfetch: keys, each group sorted"
        );
        drop(store);

        // The file as written loads, with the host records keyed by scope in memory; and saving
        // every record again, unchanged, rewrites the same bytes.
        let reopened = web_store(&dir);
        {
            let records = reopened.records.lock().unwrap();
            assert_eq!(records.mcp.len(), 2);
            assert_eq!(
                records.hosts.keys().map(String::as_str).collect::<Vec<_>>(),
                ["example.com", "example.org"]
            );
        }
        reopened
            .pin_web(&url("https://example.org/"), Timestamp(40))
            .expect("pin_web must succeed");
        assert_eq!(file_text(&path), expected);
        reopened
            .pin_web(&url("https://example.com/"), Timestamp(30))
            .expect("pin_web must succeed");
        reopened
            .pin(McpFingerprint::new(MCP_KEY_A), mcp_pin(None, 10))
            .expect("pin must succeed");
        assert_eq!(file_text(&path), expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_port_record_round_trips_byte_identically_with_port_between_host_and_pinned_at() {
        // `port` sits between `host` and `pinned_at` — not where a key-sorted `serde_json::Value`
        // would put it (`host`, `pinned_at`, `port`) — and `webfetch:example.com` sorts ahead of
        // `webfetch:example.com:8443`, its own prefix.
        let expected = with_keys(concat!(
            r#"{"@A":{"server":"fixture","tool":null,"pinned_at":10},"#,
            r#""webfetch:example.com":{"host":"example.com","pinned_at":30},"#,
            r#""webfetch:example.com:8443":{"host":"example.com","port":8443,"pinned_at":50}}"#,
        ));

        // Written by the store from nothing...
        let built = temp_dir("port-build");
        let built_path = pin_file(&built);
        let store = web_store(&built);
        store
            .pin_web(&url("https://example.com:8443/admin"), Timestamp(50))
            .expect("pin_web must succeed");
        store
            .pin(McpFingerprint::new(MCP_KEY_A), mcp_pin(None, 10))
            .expect("pin must succeed");
        store
            .pin_web(&url("https://example.com/"), Timestamp(30))
            .expect("pin_web must succeed");
        assert_eq!(file_text(&built_path), expected);
        let _ = fs::remove_dir_all(&built);

        // ...and read back from the literal file, which then saves to the same bytes.
        let dir = private_dir("port-load");
        let path = write_pin_file(&dir, &expected);
        let loaded = PinStore::open_without_mcp(path.clone()).expect("a port record must load");
        assert_eq!(
            loaded.records.lock().unwrap().hosts.get("example.com:8443"),
            Some(&HostPin {
                host: "example.com".to_string(),
                port: Some(8443),
                pinned_at: Timestamp(50),
            })
        );
        assert_eq!(
            web_status(&loaded, "http://example.com:8443/"),
            WebApproval::Pinned
        );
        loaded
            .pin_web(&url("http://example.com:8443/"), Timestamp(50))
            .expect("pin_web must succeed");
        assert_eq!(file_text(&path), expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_host_record_under_the_wrong_key_is_corrupt() {
        for (name, contents) in [
            (
                "key-names-another-host",
                r#"{"webfetch:example.org":{"host":"example.com","pinned_at":1}}"#,
            ),
            (
                "key-has-the-wrong-case",
                r#"{"webfetch:Example.com":{"host":"example.com","pinned_at":1}}"#,
            ),
            (
                "key-has-no-scope",
                r#"{"webfetch:":{"host":"example.com","pinned_at":1}}"#,
            ),
            (
                // No `webfetch:` prefix: the record is read as an MCP `PinRecord`, which it is not.
                "key-has-no-prefix",
                r#"{"example.com":{"host":"example.com","pinned_at":1}}"#,
            ),
        ] {
            assert_corrupt(name, contents);
        }
    }

    #[test]
    fn a_host_record_whose_port_disagrees_with_its_key_is_corrupt() {
        for (name, contents) in [
            (
                "record-port-differs-from-key-port",
                r#"{"webfetch:example.com:8443":{"host":"example.com","port":9443,"pinned_at":1}}"#,
            ),
            (
                "key-names-a-port-the-record-lacks",
                r#"{"webfetch:example.com:8443":{"host":"example.com","pinned_at":1}}"#,
            ),
            (
                "record-has-a-port-the-key-lacks",
                r#"{"webfetch:example.com":{"host":"example.com","port":8443,"pinned_at":1}}"#,
            ),
        ] {
            assert_corrupt(name, contents);
        }
    }

    #[test]
    fn an_undecodable_record_of_either_kind_is_corrupt_and_left_as_it_was() {
        for (name, contents) in [
            (
                "host-record-without-pinned-at",
                r#"{"webfetch:example.com":{"host":"example.com"}}"#,
            ),
            (
                "host-record-is-not-an-object",
                r#"{"webfetch:example.com":"example.com"}"#,
            ),
            (
                // `port` is a `u16`: 70000 does not decode, whatever the key says.
                "host-port-out-of-range",
                r#"{"webfetch:a.test:70000":{"host":"a.test","port":70000,"pinned_at":1}}"#,
            ),
            (
                "mcp-record-without-server",
                r#"{"0123456789abcdef":{"tool":null,"pinned_at":1}}"#,
            ),
            ("not-an-object", r#"[]"#),
            ("not-json", "webfetch:example.com"),
        ] {
            assert_corrupt(name, contents);
        }
    }

    /// Opens `contents` as the pin file of a fresh `0700` directory and asserts the refusal is
    /// `Corrupt` — and that the file was left exactly as it was (refused, not rewritten).
    fn assert_corrupt(name: &str, contents: &str) {
        let dir = private_dir(name);
        let path = write_pin_file(&dir, contents);
        let result = PinStore::open_without_mcp(path.clone());
        assert!(
            matches!(result, Err(PinStoreError::Corrupt { .. })),
            "{name}: {contents}: {result:?}"
        );
        assert_eq!(file_text(&path), contents, "{name}: refused, not rewritten");
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- the scope (coordinator ruling R4): what a pin covers ----

    #[test]
    fn pin_web_on_a_default_port_url_covers_both_default_ports_and_nothing_else() {
        let dir = temp_dir("scope-default");
        let store = web_store(&dir);
        store
            .pin_web(&url("https://example.com/"), Timestamp(1))
            .expect("pin_web must succeed");

        // Any path, on either scheme's default port — and the parser's own normalization (case,
        // a trailing dot, an explicit default port, a fragment) is what the pin is compared by.
        for covered in [
            "https://example.com/",
            "https://example.com/a/b?c=d#e",
            "http://example.com/",
            "http://example.com/docs",
            "HTTPS://Example.COM./x",
            "https://example.com:443/",
            "http://example.com:80/",
        ] {
            assert_eq!(
                web_status(&store, covered),
                WebApproval::Pinned,
                "{covered}"
            );
        }
        // Not covered: another port, the other scheme's default port on this scheme, another
        // host, a subdomain.
        for (uncovered, scope) in [
            ("https://example.com:8443/", "example.com:8443"),
            ("http://example.com:443/", "example.com:443"),
            ("https://example.com:80/", "example.com:80"),
            ("https://docs.example.com/", "docs.example.com"),
            ("https://example.org/", "example.org"),
        ] {
            let approval = web_status(&store, uncovered);
            assert_eq!(
                unpinned_scope(&approval),
                Some(scope),
                "{uncovered}: {approval:?}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pin_web_on_a_non_default_port_covers_that_port_on_either_scheme_and_not_the_default() {
        let dir = temp_dir("scope-non-default");
        let path = pin_file(&dir);
        let store = web_store(&dir);
        store
            .pin_web(&url("https://example.com:8443/"), Timestamp(2))
            .expect("pin_web must succeed");
        assert_eq!(
            file_text(&path),
            r#"{"webfetch:example.com:8443":{"host":"example.com","port":8443,"pinned_at":2}}"#
        );

        for covered in [
            "http://example.com:8443/",
            "https://example.com:8443/",
            "https://example.com:8443/any/path?q=1",
        ] {
            assert_eq!(
                web_status(&store, covered),
                WebApproval::Pinned,
                "{covered}"
            );
        }
        for (uncovered, scope) in [
            ("https://example.com/", "example.com"),
            ("http://example.com/", "example.com"),
            ("https://example.com:9443/", "example.com:9443"),
            ("https://docs.example.com:8443/", "docs.example.com:8443"),
        ] {
            let approval = web_status(&store, uncovered);
            assert_eq!(
                unpinned_scope(&approval),
                Some(scope),
                "{uncovered}: {approval:?}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pin_web_on_the_other_schemes_default_port_covers_the_default_url_too() {
        // The card for `http://example.com:443/` said "port 443", and that is what "Allow always"
        // sticks to: it pins `example.com:443`, which is also where `https://example.com/` looks.
        let dir = temp_dir("scope-cross-scheme");
        let path = pin_file(&dir);
        let store = web_store(&dir);
        store
            .pin_web(&url("http://example.com:443/"), Timestamp(3))
            .expect("pin_web must succeed");
        assert_eq!(
            file_text(&path),
            r#"{"webfetch:example.com:443":{"host":"example.com","port":443,"pinned_at":3}}"#
        );

        for covered in [
            "https://example.com/",
            "https://example.com:443/",
            "http://example.com:443/",
        ] {
            assert_eq!(
                web_status(&store, covered),
                WebApproval::Pinned,
                "{covered}"
            );
        }
        // It is not a pin on the host: `http`'s own default port, and every other port, still ask.
        for (uncovered, scope) in [
            ("http://example.com/", "example.com"),
            ("http://example.com:80/", "example.com"),
            ("https://example.com:8443/", "example.com:8443"),
        ] {
            let approval = web_status(&store, uncovered);
            assert_eq!(
                unpinned_scope(&approval),
                Some(scope),
                "{uncovered}: {approval:?}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_unpinned_answer_carries_its_scope_and_the_right_summary_byte_for_byte() {
        let dir = temp_dir("summaries");
        let store = web_store(&dir);
        for (input, scope, summary) in [
            // The default-ports form: the URL is on its scheme's default port, either scheme.
            ("https://example.com/", "example.com", SUMMARY_DEFAULT_PORT),
            (
                "http://example.com/a/b?c#d",
                "example.com",
                SUMMARY_DEFAULT_PORT,
            ),
            // The `host:port` form: any other port, the other scheme's default included.
            (
                "https://example.com:8443/",
                "example.com:8443",
                SUMMARY_NON_DEFAULT_PORT,
            ),
            (
                "http://example.com:443/",
                "example.com:443",
                "example.com:443 is not an approved webfetch host and port; \
                 \"Allow always\" approves every later fetch from example.com on port 443",
            ),
            // A subdomain is another host.
            (
                "https://docs.example.com/",
                "docs.example.com",
                "docs.example.com is not an approved webfetch host; \"Allow always\" approves \
                 every later fetch from docs.example.com on the default ports (80 for http, 443 \
                 for https)",
            ),
            // An IPv6 literal keeps its brackets in both places; so does a dotted quad its dots.
            (
                "https://[2606:4700::1111]/",
                "[2606:4700::1111]",
                "[2606:4700::1111] is not an approved webfetch host; \"Allow always\" approves \
                 every later fetch from [2606:4700::1111] on the default ports (80 for http, 443 \
                 for https)",
            ),
            (
                "http://[2606:4700::1111]:8080/",
                "[2606:4700::1111]:8080",
                "[2606:4700::1111]:8080 is not an approved webfetch host and port; \
                 \"Allow always\" approves every later fetch from [2606:4700::1111] on port 8080",
            ),
            (
                "https://93.184.216.34/",
                "93.184.216.34",
                "93.184.216.34 is not an approved webfetch host; \"Allow always\" approves every \
                 later fetch from 93.184.216.34 on the default ports (80 for http, 443 for https)",
            ),
        ] {
            assert_eq!(
                web_status(&store, input),
                WebApproval::Unpinned {
                    scope: scope.to_string(),
                    summary: summary.to_string(),
                },
                "{input}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn status_of_a_url_the_parser_refuses_is_malformed_in_the_parsers_own_words() {
        let dir = temp_dir("malformed");
        let path = pin_file(&dir);
        let store = web_store(&dir);

        // The plan's own case, and the rule it hits.
        assert_eq!(
            hephaestus_fetch::parse("ftp://x"),
            Err(hephaestus_fetch::UrlRefusal::Scheme)
        );
        assert_eq!(
            web_status(&store, "ftp://x"),
            WebApproval::Malformed {
                reason: hephaestus_fetch::UrlRefusal::Scheme.to_string(),
            }
        );
        // Whatever the parser refuses, the answer carries ITS words — never a second opinion.
        for text in [
            "",
            "example.com",
            "https://user@example.com/",
            "https://127.1/",
            "https://example.com:0/",
            "https://exa mple.com/",
        ] {
            let reason = hephaestus_fetch::parse(text)
                .expect_err("the parser must refuse this URL")
                .to_string();
            assert_eq!(
                web_status(&store, text),
                WebApproval::Malformed { reason },
                "{text:?}"
            );
        }
        assert_eq!(file_text(&path), "{}", "asking about a URL pins nothing");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_pins_survive_reopening_the_store() {
        let dir = temp_dir("reopen");
        let store = web_store(&dir);
        store
            .pin_web(&url("https://example.com/"), Timestamp(1))
            .expect("pin_web must succeed");
        store
            .pin_web(&url("https://example.com:8443/"), Timestamp(2))
            .expect("pin_web must succeed");
        store
            .pin_web(&url("http://example.org:443/"), Timestamp(3))
            .expect("pin_web must succeed");
        drop(store);

        let store = web_store(&dir);
        for covered in [
            "http://example.com/",
            "https://example.com/x",
            "http://example.com:8443/",
            "https://example.com:8443/y",
            "https://example.org/",
            "http://example.org:443/",
        ] {
            assert_eq!(
                web_status(&store, covered),
                WebApproval::Pinned,
                "{covered}"
            );
        }
        for (uncovered, scope) in [
            ("https://example.com:9443/", "example.com:9443"),
            ("http://example.org/", "example.org"),
            ("https://example.net/", "example.net"),
        ] {
            let approval = web_status(&store, uncovered);
            assert_eq!(
                unpinned_scope(&approval),
                Some(scope),
                "{uncovered}: {approval:?}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_ipv6_host_pin_keeps_its_brackets_in_the_key_and_reloads() {
        // The key holds more colons than a `host:port` split could tell apart, so the load check
        // is an equality against the key rebuilt from the record, never a split of the key.
        let dir = temp_dir("ipv6");
        let path = pin_file(&dir);
        let store = web_store(&dir);
        store
            .pin_web(
                &url("https://[2606:4700:0:0:0:0:0:1111]:8443/x"),
                Timestamp(7),
            )
            .expect("pin_web must succeed");
        assert_eq!(
            file_text(&path),
            concat!(
                r#"{"webfetch:[2606:4700::1111]:8443":"#,
                r#"{"host":"[2606:4700::1111]","port":8443,"pinned_at":7}}"#,
            )
        );
        drop(store);

        let store = web_store(&dir);
        assert_eq!(
            web_status(&store, "http://[2606:4700::1111]:8443/"),
            WebApproval::Pinned
        );
        let default_port = web_status(&store, "https://[2606:4700::1111]/");
        assert_eq!(
            unpinned_scope(&default_port),
            Some("[2606:4700::1111]"),
            "{default_port:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- PinningPolicy::remember on a webfetch call ----

    #[test]
    fn pinning_policy_remember_pins_the_scope_of_an_allow_always_webfetch_call() {
        let dir = temp_dir("policy-webfetch");
        let store = Arc::new(web_store(&dir));
        let policy = web_policy(&store, 42);
        let cwd = Path::new("/tmp");
        let fetch = |text: &str| webfetch_call(serde_json::json!({ "url": text }));

        // Unpinned: the decision is the card's `Ask`, carrying §6.5's summary through the policy
        // untouched.
        let first = fetch("https://example.com/docs?q=1");
        let before = policy.decide(&first, cwd);
        assert_eq!(
            ask_summary(&before),
            Some(SUMMARY_DEFAULT_PORT),
            "an unpinned host asks: {before:?}"
        );
        // `orchestrator::gate` calls `remember` after an `AllowAlways`. The host is then approved
        // on both default ports, and on nothing else.
        policy.remember(&first, cwd);
        assert_eq!(policy.decide(&first, cwd), PolicyDecision::Allow);
        assert_eq!(
            policy.decide(&fetch("http://example.com/"), cwd),
            PolicyDecision::Allow
        );
        let other_port = policy.decide(&fetch("https://example.com:8443/"), cwd);
        assert_eq!(
            ask_summary(&other_port),
            Some(SUMMARY_NON_DEFAULT_PORT),
            "a port nobody approved still asks: {other_port:?}"
        );

        // A non-default port pins THAT scope — on either scheme — and not the host's defaults.
        policy.remember(&fetch("http://example.org:8080/x"), cwd);
        assert_eq!(
            policy.decide(&fetch("https://example.org:8080/"), cwd),
            PolicyDecision::Allow
        );
        let defaults = policy.decide(&fetch("http://example.org/"), cwd);
        assert!(
            ask_summary(&defaults).is_some(),
            "the host's default ports were not approved: {defaults:?}"
        );

        // The records carry the policy's own clock read, and no MCP pin was written.
        assert_eq!(
            file_text(&pin_file(&dir)),
            concat!(
                r#"{"webfetch:example.com":{"host":"example.com","pinned_at":42},"#,
                r#""webfetch:example.org:8080":{"host":"example.org","port":8080,"pinned_at":42}}"#,
            )
        );
        assert!(store.records.lock().unwrap().mcp.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinning_policy_remember_pins_nothing_for_a_malformed_webfetch_url() {
        let dir = temp_dir("policy-webfetch-malformed");
        let store = Arc::new(web_store(&dir));
        let policy = web_policy(&store, 42);
        let cwd = Path::new("/tmp");

        // A URL the parser refuses, a `url` that is not a string, and no `url` at all: `decide`
        // already allowed these without asking (the tool refuses them before any network), so an
        // `AllowAlways` can only reach `remember` by a stray call — which must pin nothing.
        for args in [
            serde_json::json!({ "url": "ftp://example.com/" }),
            serde_json::json!({ "url": "https://user:pw@example.com/" }),
            serde_json::json!({ "url": "" }),
            serde_json::json!({ "url": 5 }),
            serde_json::json!({}),
        ] {
            policy.remember(&webfetch_call(args), cwd);
        }
        assert!(store.records.lock().unwrap().hosts.is_empty());
        assert!(store.records.lock().unwrap().mcp.is_empty());
        assert_eq!(file_text(&pin_file(&dir)), "{}", "nothing was written");
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- search-provider pins: `websearch:tavily` (docs/design/websearch.md, brief S5) -------

    /// The approval card's text for an unpinned search, character for character from the spec.
    /// Typed out here rather than read from `core`'s constant, so the two cannot drift together.
    const SEARCH_CARD: &str = "Web search sends your query to Tavily (api.tavily.com). \
         \"Allow always\" approves every later Tavily search.";

    /// A `websearch` call carrying `args`, as the model would send it.
    fn websearch_call(args: serde_json::Value) -> ToolCallRef {
        ToolCallRef {
            id: hephaestus_events::ToolCallId::new("search-1"),
            slot: 0,
            name: hephaestus_core::policy::WEBSEARCH_TOOL_NAME.to_string(),
            args,
        }
    }

    /// What the store says about the search provider, through the `WebApprovals` seam
    /// `AllowlistPolicy` reads for every `websearch` call.
    fn search_status(store: &PinStore) -> WebApproval {
        hephaestus_core::WebApprovals::search_status(store)
    }

    fn unpinned_search() -> WebApproval {
        WebApproval::Unpinned {
            scope: "tavily".to_string(),
            summary: SEARCH_CARD.to_string(),
        }
    }

    #[test]
    fn an_unpinned_search_provider_is_unpinned_with_its_scope_and_the_specs_card_text() {
        let dir = temp_dir("search-unpinned");
        let store = web_store(&dir);
        assert_eq!(search_status(&store), unpinned_search());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinning_policy_remember_pins_the_search_provider_of_an_allow_always_websearch_call() {
        let dir = temp_dir("policy-websearch");
        let store = Arc::new(web_store(&dir));
        let policy = web_policy(&store, 42);
        let cwd = Path::new("/tmp");
        let search = |query: &str| websearch_call(serde_json::json!({ "query": query }));

        // Unpinned: the decision is the card's `Ask`, carrying the spec's text untouched.
        let first = search("rust lifetimes");
        let before = policy.decide(&first, cwd);
        assert_eq!(
            ask_summary(&before),
            Some(SEARCH_CARD),
            "an unpinned provider asks: {before:?}"
        );
        // `orchestrator::gate` calls `remember` after an `AllowAlways`. The provider is then
        // approved for every later search, whatever the query says.
        policy.remember(&first, cwd);
        assert_eq!(search_status(&store), WebApproval::Pinned);
        assert_eq!(policy.decide(&first, cwd), PolicyDecision::Allow);
        assert_eq!(
            policy.decide(&search("something else entirely"), cwd),
            PolicyDecision::Allow
        );

        // The record carries the policy's own clock read, under the spec's key; no host pin and
        // no MCP pin was written.
        assert_eq!(
            file_text(&pin_file(&dir)),
            r#"{"websearch:tavily":{"pinned_at":42}}"#
        );
        assert!(store.records.lock().unwrap().hosts.is_empty());
        assert!(store.records.lock().unwrap().mcp.is_empty());

        // And it is on disk: a store reopened over the file still says `Pinned`.
        drop(policy);
        drop(store);
        let reopened = web_store(&dir);
        assert_eq!(search_status(&reopened), WebApproval::Pinned);
        let _ = fs::remove_dir_all(&dir);
    }

    /// `decide` asks for every `websearch` call whatever its arguments, so an `AllowAlways` can
    /// reach `remember` for a call the tool will then refuse as `invalid_args`: the approval was
    /// about the provider, and the provider is what is pinned.
    #[test]
    fn remember_on_a_websearch_call_with_no_query_still_pins_the_provider() {
        let dir = temp_dir("policy-websearch-no-query");
        let store = Arc::new(web_store(&dir));
        let policy = web_policy(&store, 7);

        policy.remember(&websearch_call(serde_json::json!({})), Path::new("/tmp"));
        assert_eq!(search_status(&store), WebApproval::Pinned);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The two consents are separate: approving every page on `api.tavily.com` for `webfetch`
    /// does not approve sending queries to the search provider, and approving the provider does
    /// not approve fetching its host.
    #[test]
    fn a_search_pin_and_a_host_pin_do_not_approve_each_other() {
        let dir = temp_dir("search-vs-host");
        let store = web_store(&dir);

        store
            .pin_web(&url("https://api.tavily.com/"), Timestamp(1))
            .expect("pin_web must succeed");
        assert_eq!(
            web_status(&store, "https://api.tavily.com/search"),
            WebApproval::Pinned
        );
        assert_eq!(
            search_status(&store),
            unpinned_search(),
            "a pinned host is not a pinned search"
        );

        let other = temp_dir("search-vs-host-other");
        let other_store = web_store(&other);
        other_store
            .pin_search("tavily", Timestamp(2))
            .expect("pin_search must succeed");
        assert_eq!(search_status(&other_store), WebApproval::Pinned);
        let approval = web_status(&other_store, "https://api.tavily.com/search");
        assert_eq!(
            unpinned_scope(&approval),
            Some("api.tavily.com"),
            "a pinned search is not a pinned host: {approval:?}"
        );
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&other);
    }

    #[test]
    fn a_file_with_a_search_pin_round_trips_byte_identically_and_sorts_after_the_other_keys() {
        // Hex fingerprints, then `webfetch:` keys, then `websearch:` keys: `f` < `s`.
        let expected = with_keys(concat!(
            r#"{"@A":{"server":"fixture","tool":null,"pinned_at":10},"#,
            r#""webfetch:example.com":{"host":"example.com","pinned_at":30},"#,
            r#""websearch:tavily":{"pinned_at":40}}"#,
        ));
        let dir = temp_dir("search-pin-bytes");
        let path = pin_file(&dir);
        let store = web_store(&dir);
        // Built in the order furthest from sorted: search, MCP, host.
        store
            .pin_search("tavily", Timestamp(40))
            .expect("pin_search must succeed");
        store
            .pin(McpFingerprint::new(MCP_KEY_A), mcp_pin(None, 10))
            .expect("pin must succeed");
        store
            .pin_web(&url("https://example.com/"), Timestamp(30))
            .expect("pin_web must succeed");
        assert_eq!(file_text(&path), expected);
        drop(store);

        // The file as written loads, and saving every record again, unchanged, rewrites the same
        // bytes.
        let reopened = web_store(&dir);
        assert_eq!(search_status(&reopened), WebApproval::Pinned);
        reopened
            .pin_search("tavily", Timestamp(40))
            .expect("pin_search must succeed");
        assert_eq!(file_text(&path), expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_search_record_that_does_not_decode_is_corrupt_and_left_as_it_was() {
        for (name, contents) in [
            (
                "search-key-names-no-provider",
                r#"{"websearch:":{"pinned_at":1}}"#,
            ),
            (
                "search-record-without-pinned-at",
                r#"{"websearch:tavily":{}}"#,
            ),
            (
                "search-record-is-not-an-object",
                r#"{"websearch:tavily":true}"#,
            ),
        ] {
            assert_corrupt(name, contents);
        }
    }

    // ---- open_without_mcp, and the directory's refusal (coordinator ruling R8) ----

    #[test]
    fn open_without_mcp_on_a_fresh_directory_creates_the_file_0600_in_a_0700_directory() {
        // Not pre-created: `open_without_mcp` must create the directory itself, at `0700`.
        let dir = temp_dir("without-mcp-fresh");
        let path = pin_file(&dir);
        let store = PinStore::open_without_mcp(path.clone()).expect("a fresh directory opens");
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(file_text(&path), "{}", "a fresh store is the empty object");
        // No servers are configured, so every MCP question is Unknown — it is a host-pin store.
        assert!(matches!(
            store.status("anything", None),
            McpApproval::Unknown { .. }
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_too_permissive_pin_directory_names_the_path_the_mode_and_the_exact_fix() {
        let message = PinStoreError::Directory {
            path: PathBuf::from("/root/.hephaestus"),
            reason: DirectoryReason::TooPermissive { mode: 0o755 },
        }
        .to_string();
        assert!(
            message.starts_with("/root/.hephaestus: mode 755 "),
            "must lead with the path and the offending mode: {message}"
        );
        assert!(
            message.ends_with("chmod 700 /root/.hephaestus"),
            "must end with the exact fix, naming the path: {message}"
        );
        // The whole text, as the plan quotes it: `gateway`'s suffix, verbatim.
        assert_eq!(
            message,
            "/root/.hephaestus: mode 755 is group- or other-accessible; refused, not repaired — \
             fix it with: chmod 700 /root/.hephaestus"
        );
    }

    #[test]
    fn only_the_too_permissive_reason_carries_the_chmod_fix() {
        // For a symlink, a non-directory or another owner, `chmod` would be wrong advice.
        let path = PathBuf::from("/root/.hephaestus");
        for reason in [
            DirectoryReason::Symlink,
            DirectoryReason::NotADirectory,
            DirectoryReason::WrongOwner {
                owner_uid: 0,
                current_uid: 501,
            },
        ] {
            let label = format!("{reason:?}");
            let message = PinStoreError::Directory {
                path: path.clone(),
                reason,
            }
            .to_string();
            assert!(
                !message.contains("chmod"),
                "{label} is not fixed by chmod, so its message must not say so: {message}"
            );
        }
    }

    #[test]
    fn the_chmod_hint_quotes_a_path_a_shell_would_split() {
        // `gateway`'s own rule (`registry.rs`, the state-dir fix `3530747`): a path a shell would
        // split or expand is single-quoted, an embedded `'` as `'\''`; an ordinary one stays bare.
        let message = |path: &str| {
            PinStoreError::Directory {
                path: PathBuf::from(path),
                reason: DirectoryReason::TooPermissive { mode: 0o755 },
            }
            .to_string()
        };

        let spaced = message("/Users/Jo Smith/Library/Application Support/hephaestus");
        assert!(
            spaced.ends_with("chmod 700 '/Users/Jo Smith/Library/Application Support/hephaestus'"),
            "{spaced}"
        );
        let quoted = message("/x/it's here");
        assert!(quoted.ends_with(r"chmod 700 '/x/it'\''s here'"), "{quoted}");
        let expanded = message("/x/$HOME");
        assert!(expanded.ends_with("chmod 700 '/x/$HOME'"), "{expanded}");
        let plain = message("/home/u/.hephaestus");
        assert!(plain.ends_with("chmod 700 /home/u/.hephaestus"), "{plain}");
    }

    #[test]
    fn a_real_0755_directory_handed_to_open_without_mcp_is_refused_with_the_fix_and_not_repaired() {
        let dir = temp_dir("loose-directory");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();

        let error = PinStore::open_without_mcp(pin_file(&dir))
            .expect_err("a group- and other-accessible directory must be refused");
        assert!(
            matches!(
                error,
                PinStoreError::Directory {
                    reason: DirectoryReason::TooPermissive { mode: 0o755 },
                    ..
                }
            ),
            "{error:?}"
        );
        // `shell_word`, not a bare `dir.display()`: a `$TMPDIR` with a space in it is quoted, and
        // `the_chmod_hint_quotes_a_path_a_shell_would_split` pins that rule literally.
        let message = error.to_string();
        assert!(
            message.starts_with(&format!("{}: mode 755 ", dir.display())),
            "{message}"
        );
        assert!(
            message.ends_with(&format!("chmod 700 {}", shell_word(&dir))),
            "the refusal must name the exact fix for its own path: {message}"
        );
        // Refused, not repaired: the mode is untouched and no pin file was created.
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(!pin_file(&dir).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- bash pins (the T2a brief, "Allow always" for bash) ----

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| word.to_string()).collect()
    }

    /// A `bash` call carrying `command`, as the model would send it.
    fn bash_call(command: &str) -> ToolCallRef {
        ToolCallRef {
            id: hephaestus_events::ToolCallId::new("call-bash"),
            slot: 0,
            name: hephaestus_core::BASH_TOOL_NAME.to_string(),
            args: serde_json::json!({ "command": command }),
        }
    }

    /// A `PinningPolicy` over `store`, wired the way production wires it, `bash` included: the
    /// inner `AllowlistPolicy` reads the store through `with_bash_approvals`.
    fn bash_policy(store: &Arc<PinStore>, now: u64) -> PinningPolicy {
        let inner = AllowlistPolicy::v1()
            .with_web_approvals(Arc::clone(store) as Arc<dyn hephaestus_core::WebApprovals>)
            .with_bash_approvals(Arc::clone(store) as Arc<dyn BashApprovals>);
        PinningPolicy::new(inner, Arc::clone(store), Timestamp(now))
    }

    const PROJECT: &str = "/work/p";

    #[test]
    fn a_bash_pin_round_trips_byte_identically_in_a_mixed_file() {
        // Byte order: `0123…` < `bash:` < `fedc…` < `webfetch:` < `websearch:`. A bash key holds
        // its two separators as the JSON escape `\u0000`, and its record is `project`, `prefix`,
        // `pinned_at`, in that order.
        let expected = with_keys(concat!(
            r#"{"@A":{"server":"fixture","tool":null,"pinned_at":10},"#,
            r#""bash:/work/p\u0000git\u0000push":{"project":"/work/p","prefix":["git","push"],"pinned_at":50},"#,
            r#""bash:/work/p\u0000npm\u0000run\u0000dev":{"project":"/work/p","prefix":["npm","run","dev"],"pinned_at":60},"#,
            r#""@B":{"server":"fixture","tool":"echo","pinned_at":20},"#,
            r#""webfetch:example.com":{"host":"example.com","pinned_at":30},"#,
            r#""websearch:tavily":{"pinned_at":40}}"#,
        ));
        let dir = temp_dir("bash-bytes");
        let path = pin_file(&dir);
        let store = web_store(&dir);
        let project = Path::new(PROJECT);
        // Built in the order furthest from sorted.
        store
            .pin_search("tavily", Timestamp(40))
            .expect("pin_search must succeed");
        store
            .pin_bash(project, &words(&["npm", "run", "dev"]), Timestamp(60))
            .expect("pin_bash must succeed");
        store
            .pin(McpFingerprint::new(MCP_KEY_B), mcp_pin(Some("echo"), 20))
            .expect("pin must succeed");
        store
            .pin_web(&url("https://example.com/"), Timestamp(30))
            .expect("pin_web must succeed");
        store
            .pin_bash(project, &words(&["git", "push"]), Timestamp(50))
            .expect("pin_bash must succeed");
        store
            .pin(McpFingerprint::new(MCP_KEY_A), mcp_pin(None, 10))
            .expect("pin must succeed");
        assert_eq!(file_text(&path), expected);
        drop(store);

        // The file as written loads, with the bash records keyed by project and prefix in memory;
        // saving every record again, unchanged, rewrites the same bytes.
        let reopened = web_store(&dir);
        {
            let records = reopened.records.lock().unwrap();
            assert_eq!(records.bash.len(), 2);
            assert_eq!(records.mcp.len(), 2);
        }
        assert!(reopened.remembered(project, &words(&["git", "push"])));
        assert!(reopened.remembered(project, &words(&["npm", "run", "dev"])));
        reopened
            .pin_bash(project, &words(&["git", "push"]), Timestamp(50))
            .expect("pin_bash must succeed");
        reopened
            .pin_bash(project, &words(&["npm", "run", "dev"]), Timestamp(60))
            .expect("pin_bash must succeed");
        assert_eq!(file_text(&path), expected);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A pin file written before bash pins existed (hex MCP keys, `webfetch:` and `websearch:`)
    /// still loads, answers as it did, lists what Settings can show, and a bash pin added and
    /// forgotten again leaves it byte for byte as it was.
    #[test]
    fn a_pin_file_written_before_bash_pins_still_loads_and_comes_back_unchanged() {
        let contents = with_keys(concat!(
            r#"{"@A":{"server":"fixture","tool":null,"pinned_at":10},"#,
            r#""@B":{"server":"fixture","tool":"echo","pinned_at":20},"#,
            r#""webfetch:example.com":{"host":"example.com","pinned_at":30},"#,
            r#""webfetch:example.org:8443":{"host":"example.org","port":8443,"pinned_at":35},"#,
            r#""websearch:tavily":{"pinned_at":40}}"#,
        ));
        let dir = private_dir("before-bash");
        let path = write_pin_file(&dir, &contents);
        let store = PinStore::open_without_mcp(path.clone()).expect("an older file loads");
        {
            let records = store.records.lock().unwrap();
            assert_eq!(records.mcp.len(), 2);
            assert_eq!(
                records.hosts.keys().map(String::as_str).collect::<Vec<_>>(),
                ["example.com", "example.org:8443"]
            );
            assert_eq!(records.searches.len(), 1);
            assert!(records.bash.is_empty());
        }
        assert_eq!(
            web_status(&store, "https://example.com/"),
            WebApproval::Pinned
        );
        assert_eq!(search_status(&store), WebApproval::Pinned);
        let project = Path::new(PROJECT);
        let labels: Vec<(RememberedKind, String)> = store
            .remembered_list(project)
            .into_iter()
            .map(|item| (item.kind, item.label))
            .collect();
        assert_eq!(
            labels,
            [
                (RememberedKind::Webfetch, "example.com".to_string()),
                (RememberedKind::Webfetch, "example.org:8443".to_string()),
                (RememberedKind::Websearch, "Tavily web search".to_string()),
            ]
        );

        store
            .pin_bash(project, &words(&["git", "push"]), Timestamp(50))
            .expect("pin_bash must succeed");
        let with_bash = file_text(&path);
        assert!(with_bash.contains("bash:/work/p"), "{with_bash}");
        assert!(
            with_bash.contains(r#""websearch:tavily":{"pinned_at":40}"#),
            "{with_bash}"
        );
        let id = store.remembered_list(project)[0].id.clone();
        assert!(store.forget(&id).expect("forget must succeed"));
        assert_eq!(file_text(&path), contents, "the older file, byte for byte");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bash_record_whose_fields_do_not_spell_its_key_is_corrupt_and_left_as_it_was() {
        for (name, contents) in [
            (
                "bash-project-disagrees",
                r#"{"bash:/work/p\u0000git\u0000push":{"project":"/work/q","prefix":["git","push"],"pinned_at":1}}"#,
            ),
            (
                "bash-prefix-disagrees",
                r#"{"bash:/work/p\u0000git\u0000push":{"project":"/work/p","prefix":["git","pull"],"pinned_at":1}}"#,
            ),
            (
                "bash-key-without-a-separator",
                r#"{"bash:/work/p":{"project":"/work/p","prefix":[],"pinned_at":1}}"#,
            ),
            (
                "bash-key-names-no-project",
                r#"{"bash:\u0000git":{"project":"","prefix":["git"],"pinned_at":1}}"#,
            ),
            (
                "bash-record-without-pinned-at",
                r#"{"bash:/work/p\u0000git":{"project":"/work/p","prefix":["git"]}}"#,
            ),
            (
                "bash-record-is-a-host-record",
                r#"{"bash:/work/p\u0000git":{"host":"example.com","pinned_at":1}}"#,
            ),
        ] {
            assert_corrupt(name, contents);
        }
    }

    #[test]
    fn a_bash_pin_is_remembered_for_that_project_and_that_prefix_only_and_survives_reopening() {
        let dir = temp_dir("bash-remembered");
        let store = web_store(&dir);
        let project = Path::new(PROJECT);
        let push = words(&["git", "push"]);
        assert!(
            !store.remembered(project, &push),
            "nothing is remembered yet"
        );

        store
            .pin_bash(project, &push, Timestamp(5))
            .expect("pin_bash must succeed");
        assert!(store.remembered(project, &push));
        // Another directory, another spelling of this one, a shorter or a longer prefix, another
        // program: none of them is the same key. (`PROJECT` does not exist, so it cannot be
        // resolved and is keyed as given — the fallback — and `/work/p/` stays a key of its own.
        // For a directory that DOES exist every spelling is one key:
        // `a_bash_pin_is_one_key_for_every_spelling_of_an_existing_project`.)
        assert!(!store.remembered(Path::new("/work/q"), &push));
        assert!(!store.remembered(Path::new("/work/p/"), &push));
        assert!(!store.remembered(project, &words(&["git"])));
        assert!(!store.remembered(project, &words(&["git", "push", "origin"])));
        assert!(!store.remembered(project, &words(&["git", "pull"])));
        assert!(!store.remembered(project, &[]));
        drop(store);

        let reopened = web_store(&dir);
        assert!(reopened.remembered(project, &push));
        assert!(!reopened.remembered(Path::new("/work/q"), &push));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A project directory created for real, as its canonical path. `PROJECT` and its like do not
    /// exist, and the macOS temp directory is itself a symlink (`/var` -> `/private/var`), so the
    /// spelling `temp_dir` builds is not the canonical one.
    fn real_project(name: &str) -> PathBuf {
        let dir = temp_dir(name);
        fs::create_dir_all(&dir).expect("create the project directory");
        dir.canonicalize()
            .expect("canonicalize the project directory")
    }

    /// FX-b item 3. `pin_bash` and `remembered` used to key a prefix by the project exactly as the
    /// session spelled it, while `remembered_list` filters by the daemon's canonical workspace: a
    /// trailing slash or a symlink made the pin honoured but never listed, so the human could not
    /// remove it. One normalisation now (the canonical path, as given when it cannot be resolved)
    /// serves all three: a pin written through ANY spelling of an existing directory is looked up
    /// through every spelling, listed under the one canonical string, and removable — and a pin
    /// for another directory is none of that.
    #[test]
    fn a_bash_pin_is_one_key_for_every_spelling_of_an_existing_project() {
        use std::os::unix::fs::symlink;

        let project = real_project("bash-spellings-project");
        let elsewhere = real_project("bash-spellings-elsewhere");
        let holder = temp_dir("bash-spellings-links");
        fs::create_dir_all(&holder).expect("create the symlink holder");
        let link = holder.join("link");
        symlink(&project, &link).expect("symlink to the project");
        let spelled =
            |base: &Path, suffix: &str| PathBuf::from(format!("{}{suffix}", base.display()));
        let spellings = [
            ("canonical", project.clone()),
            ("trailing slash", spelled(&project, "/")),
            ("dot component", spelled(&project, "/.")),
            ("dot and slash", spelled(&project, "/./")),
            ("symlink", link.clone()),
            ("symlink, trailing slash", spelled(&link, "/")),
        ];
        let push = words(&["git", "push"]);

        for (written_through, spelling) in &spellings {
            let dir = temp_dir("bash-spellings");
            let store = web_store(&dir);
            store
                .pin_bash(spelling, &push, Timestamp(7))
                .expect("pin_bash must succeed");

            for (asked_through, asked) in &spellings {
                assert!(
                    store.remembered(asked, &push),
                    "written through {written_through}, looked up through {asked_through}"
                );
                let listed = store.remembered_list(asked);
                assert_eq!(
                    listed.len(),
                    1,
                    "written through {written_through}, listed through {asked_through}: {listed:?}"
                );
                assert_eq!(listed[0].kind, RememberedKind::Bash);
                assert_eq!(listed[0].label, "git push");
                assert_eq!(
                    listed[0].project.as_deref(),
                    project.to_str(),
                    "one canonical string, whatever the spelling"
                );
            }

            // Another directory: neither honoured nor listed.
            assert!(!store.remembered(&elsewhere, &push), "{written_through}");
            assert!(
                store.remembered_list(&elsewhere).is_empty(),
                "{written_through}"
            );

            // Removable, from the id the listing gave, and the removal holds in the file.
            let id = store.remembered_list(&project)[0].id.clone();
            assert!(
                store.forget(&id).expect("forget must succeed"),
                "{written_through}"
            );
            for (asked_through, asked) in &spellings {
                assert!(
                    !store.remembered(asked, &push),
                    "removed, yet looked up through {asked_through}"
                );
                assert!(store.remembered_list(asked).is_empty());
            }
            drop(store);
            let reopened = web_store(&dir);
            assert!(!reopened.remembered(&project, &push), "{written_through}");
            let _ = fs::remove_dir_all(&dir);
        }
        let _ = fs::remove_dir_all(&project);
        let _ = fs::remove_dir_all(&elsewhere);
        let _ = fs::remove_dir_all(&holder);
    }

    /// A pin that cannot be keyed — an empty prefix or project, a part holding the NUL the key
    /// is joined with, a project path that is not UTF-8 — is not recorded and is not an error:
    /// the command just asks again. The file does not change, and nothing is "remembered".
    #[test]
    fn a_bash_pin_that_cannot_be_keyed_is_not_recorded() {
        use std::os::unix::ffi::OsStrExt as _;

        let dir = temp_dir("bash-unkeyable");
        let path = pin_file(&dir);
        let store = web_store(&dir);
        let before = file_text(&path);
        let not_utf8 = Path::new(std::ffi::OsStr::from_bytes(b"/work/\xff"));
        for (project, prefix) in [
            (Path::new(PROJECT), words(&[])),
            (Path::new(""), words(&["git", "push"])),
            (Path::new(PROJECT), words(&["git", "pu\0sh"])),
            (Path::new("/work/p\0q"), words(&["git", "push"])),
            (not_utf8, words(&["git", "push"])),
        ] {
            store
                .pin_bash(project, &prefix, Timestamp(1))
                .expect("an unkeyable pin is dropped, not refused");
            assert!(
                !store.remembered(project, &prefix),
                "{project:?} {prefix:?}"
            );
        }
        assert_eq!(file_text(&path), before, "nothing was written");
        assert!(store.records.lock().unwrap().bash.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    /// The lost-update hole (the T2a brief): two daemons' stores over ONE file, each pinning a
    /// different key, and both keys are in the file afterwards — however the writes interleave. A
    /// store that saved its own whole map would leave only the last writer's.
    #[test]
    fn two_stores_over_one_file_do_not_lose_each_others_pins() {
        let dir = temp_dir("two-daemons");
        let path = pin_file(&dir);
        let first = web_store(&dir);
        let second =
            PinStore::open_without_mcp(path.clone()).expect("a second daemon opens the same file");

        first
            .pin_web(&url("https://example.com/"), Timestamp(1))
            .expect("pin_web must succeed");
        second
            .pin_bash(Path::new(PROJECT), &words(&["git", "push"]), Timestamp(2))
            .expect("pin_bash must succeed");
        // The first writes AGAIN after the second did: its write must start from the file, not
        // from the map it opened with.
        first
            .pin_search("tavily", Timestamp(3))
            .expect("pin_search must succeed");
        second
            .pin(McpFingerprint::new(MCP_KEY_A), mcp_pin(None, 4))
            .expect("pin must succeed");

        let text = file_text(&path);
        for key in [
            "webfetch:example.com",
            "bash:/work/p",
            "websearch:tavily",
            MCP_KEY_A,
        ] {
            assert!(text.contains(key), "{key} was lost: {text}");
        }
        // A third daemon starting now sees all four.
        let third = web_store(&dir);
        {
            let records = third.records.lock().unwrap();
            assert_eq!(records.hosts.len(), 1);
            assert_eq!(records.bash.len(), 1);
            assert_eq!(records.searches.len(), 1);
            assert_eq!(records.mcp.len(), 1);
        }
        // Each store's OWN memory has only the changes it made (the brief: "make the same change
        // in memory"): the first daemon enforces what it pinned until it restarts.
        assert!(!first.remembered(Path::new(PROJECT), &words(&["git", "push"])));
        assert!(second.remembered(Path::new(PROJECT), &words(&["git", "push"])));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn forget_removes_exactly_the_named_remembered_entry_and_it_stays_removed() {
        let dir = temp_dir("forget");
        let store = web_store(&dir);
        let project = Path::new(PROJECT);
        let push = words(&["git", "push"]);
        store.pin_bash(project, &push, Timestamp(1)).unwrap();
        store
            .pin_bash(Path::new("/work/q"), &push, Timestamp(2))
            .unwrap();
        store
            .pin_web(&url("https://example.com/"), Timestamp(3))
            .unwrap();
        store.pin_search("tavily", Timestamp(4)).unwrap();
        store
            .pin(McpFingerprint::new(MCP_KEY_A), mcp_pin(None, 5))
            .unwrap();

        let listed = store.remembered_list(project);
        let ids: Vec<&str> = listed.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "bash:/work/p\0git\0push",
                "webfetch:example.com",
                "websearch:tavily"
            ]
        );

        // Nothing here is a thing to forget: an empty id, an unknown scope, another kind's
        // spelling, and — above all — an MCP key, which this method never touches.
        for unknown in [
            "",
            "nope",
            "webfetch:nowhere.example",
            "websearch:other",
            "bash:/work/p\0git\0pull",
            MCP_KEY_A,
        ] {
            assert!(!store.forget(unknown).unwrap(), "{unknown:?}");
        }
        assert_eq!(
            store.records.lock().unwrap().mcp.len(),
            1,
            "the MCP pin stays"
        );

        assert!(store.forget("bash:/work/p\0git\0push").unwrap());
        assert!(
            !store.remembered(project, &push),
            "gone from memory at once"
        );
        assert!(
            store.remembered(Path::new("/work/q"), &push),
            "another project's pin is not this one"
        );
        assert!(
            !store.forget("bash:/work/p\0git\0push").unwrap(),
            "forgetting twice names nothing the second time"
        );
        assert!(store.forget("webfetch:example.com").unwrap());
        assert!(store.forget("websearch:tavily").unwrap());
        assert!(matches!(
            web_status(&store, "https://example.com/"),
            WebApproval::Unpinned { .. }
        ));
        assert!(matches!(
            search_status(&store),
            WebApproval::Unpinned { .. }
        ));
        drop(store);

        // The removals are in the file: a daemon starting now remembers none of them.
        let reopened = web_store(&dir);
        assert!(!reopened.remembered(project, &push));
        assert!(reopened.remembered(Path::new("/work/q"), &push));
        assert!(reopened.remembered_list(project).is_empty());
        assert_eq!(reopened.records.lock().unwrap().mcp.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    /// `forget` rewrites from the file as it is now, so another daemon's pin survives it.
    #[test]
    fn forget_keeps_what_another_daemon_pinned() {
        let dir = temp_dir("forget-two-daemons");
        let path = pin_file(&dir);
        let first = web_store(&dir);
        let second = PinStore::open_without_mcp(path.clone()).unwrap();
        first
            .pin_web(&url("https://example.com/"), Timestamp(1))
            .unwrap();
        second
            .pin_bash(
                Path::new("/work/q"),
                &words(&["make", "build"]),
                Timestamp(2),
            )
            .unwrap();
        assert!(first.forget("webfetch:example.com").unwrap());
        let text = file_text(&path);
        assert!(!text.contains("webfetch:example.com"), "{text}");
        assert!(text.contains("bash:/work/q"), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// FX-b item 5. Two daemons share one approvals file and every write is a read-modify-write:
    /// read the file, change it, rename the result over it. With no lock the writer that renames
    /// last carries a stale read, so a pin one daemon just removed is written back by the other,
    /// or a pin the other just added is dropped. Here `remover` takes a pin out while `adder` puts
    /// a different one in, released together, round after round; afterwards the file — read
    /// afresh — holds the added pin and not the removed one.
    #[test]
    fn two_daemons_removing_and_adding_at_once_lose_neither_change() {
        use std::sync::Barrier;

        const ROUNDS: usize = 30;
        let dir = temp_dir("two-daemons-lock");
        let path = pin_file(&dir);
        let remover = web_store(&dir);
        let adder = PinStore::open_without_mcp(path.clone()).expect("a second daemon opens it");
        let project = Path::new(PROJECT);
        for round in 0..ROUNDS {
            let victim = words(&["victim", &round.to_string()]);
            let added = words(&["added", &round.to_string()]);
            remover
                .pin_bash(project, &victim, Timestamp(1))
                .expect("pin_bash must succeed");
            let victim_id = remover
                .remembered_list(project)
                .into_iter()
                .find(|item| item.label == format!("victim {round}"))
                .expect("the pin just made is listed")
                .id;

            let start = Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    start.wait();
                    assert!(remover.forget(&victim_id).expect("forget must succeed"));
                });
                scope.spawn(|| {
                    start.wait();
                    adder
                        .pin_bash(project, &added, Timestamp(2))
                        .expect("pin_bash must succeed");
                });
            });

            let on_disk = PinStore::open_without_mcp(path.clone()).expect("reopen the file");
            assert!(
                !on_disk.remembered(project, &victim),
                "round {round}: the removed pin came back"
            );
            assert!(
                on_disk.remembered(project, &added),
                "round {round}: the added pin was lost"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// The sidecar lock is created by the first write, `0600`, beside the approvals file (which
    /// stays `0600` too), and is left in place.
    #[test]
    fn the_lock_file_is_created_0600_beside_the_approvals_file_and_left_in_place() {
        let dir = temp_dir("lock-file-mode");
        let path = pin_file(&dir);
        let store = web_store(&dir);
        let project = Path::new(PROJECT);
        store
            .pin_bash(project, &words(&["git", "push"]), Timestamp(1))
            .expect("pin_bash must succeed");

        let lock = lock_path(&path);
        assert_eq!(lock, dir.join("mcp-approvals.json.lock"));
        let meta = fs::metadata(&lock).expect("the first write creates the sidecar");
        assert!(meta.is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        store
            .pin_bash(project, &words(&["npm", "run", "dev"]), Timestamp(2))
            .expect("a second write reuses it");
        assert!(lock.is_file(), "never deleted");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The lock excludes a second taker until the first drops it, and the wait is bounded: a
    /// taker that cannot get it in time is a `TimedOut` naming the lock file, after about the
    /// bound and not much longer.
    #[test]
    fn a_held_lock_excludes_a_second_taker_until_it_drops_and_the_wait_is_bounded() {
        let dir = temp_dir("lock-exclusion");
        let path = pin_file(&dir);
        let _store = web_store(&dir);
        let first = FileLock::take(&path, Duration::from_millis(500)).expect("free, taken at once");

        let bound = Duration::from_millis(100);
        let started = Instant::now();
        let refused = FileLock::take(&path, bound);
        let waited = started.elapsed();
        match refused {
            Err(PinStoreError::Io {
                path: named,
                source,
            }) => {
                assert_eq!(named, lock_path(&path));
                assert_eq!(source.kind(), io::ErrorKind::TimedOut);
            }
            Err(other) => panic!("expected a TimedOut Io error, got {other:?}"),
            Ok(_) => panic!("a held lock was taken a second time"),
        }
        assert!(waited >= bound, "it waited out the bound: {waited:?}");
        assert!(
            waited < Duration::from_secs(5),
            "and gave up soon after it: {waited:?}"
        );

        drop(first);
        FileLock::take(&path, Duration::from_millis(500)).expect("free again once dropped");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A write that cannot take the lock in time fails the way a failed write already does: the
    /// `Err` names the timeout, the file is untouched, the pin the human just gave still holds in
    /// this daemon's memory, and a `forget` is gone from memory with an `Err` saying it was not
    /// saved. Nothing hangs, and the next write — the lock free again — goes through.
    #[test]
    fn a_write_that_cannot_take_the_lock_in_time_fails_like_a_failed_write() {
        let dir = temp_dir("lock-timeout-write");
        let path = pin_file(&dir);
        let store = web_store(&dir).with_lock_wait(Duration::from_millis(100));
        let project = Path::new(PROJECT);
        let push = words(&["git", "push"]);
        let dev = words(&["npm", "run", "dev"]);
        store
            .pin_bash(project, &push, Timestamp(1))
            .expect("pin_bash must succeed");
        let before = file_text(&path);

        let held = FileLock::take(&path, Duration::from_millis(500)).expect("another daemon");
        match store.pin_bash(project, &dev, Timestamp(2)) {
            Err(PinStoreError::Io { source, .. }) => {
                assert_eq!(source.kind(), io::ErrorKind::TimedOut);
            }
            other => panic!("expected a TimedOut Io error, got {other:?}"),
        }
        assert_eq!(file_text(&path), before, "nothing was written");
        assert!(
            store.remembered(project, &dev),
            "the pin just given holds in memory, as it does for any failed write"
        );

        let id = store
            .remembered_list(project)
            .into_iter()
            .find(|item| item.label == "git push")
            .expect("listed")
            .id;
        assert!(
            store.forget(&id).is_err(),
            "the removal was not saved, and says so"
        );
        assert!(
            !store.remembered(project, &push),
            "gone from memory at once"
        );
        assert_eq!(file_text(&path), before, "the file still holds it");

        drop(held);
        store
            .pin_bash(project, &words(&["make", "build"]), Timestamp(3))
            .expect("the lock is free again");
        assert!(file_text(&path).contains("make"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remembered_list_labels_each_kind_and_lists_only_this_projects_bash_prefixes() {
        let dir = temp_dir("remembered-list");
        let store = web_store(&dir);
        let project = Path::new(PROJECT);
        store
            .pin_bash(project, &words(&["npm", "run", "dev"]), Timestamp(11))
            .unwrap();
        store
            .pin_bash(project, &words(&["git", "push"]), Timestamp(12))
            .unwrap();
        store
            .pin_bash(Path::new("/work/q"), &words(&["rm"]), Timestamp(13))
            .unwrap();
        store
            .pin_web(&url("https://example.org:8443/x"), Timestamp(21))
            .unwrap();
        store
            .pin_web(&url("https://example.com/"), Timestamp(22))
            .unwrap();
        store.pin_search("tavily", Timestamp(31)).unwrap();
        store
            .pin(McpFingerprint::new(MCP_KEY_A), mcp_pin(None, 41))
            .unwrap();

        let rows: Vec<(RememberedKind, String, Option<String>, u64)> = store
            .remembered_list(project)
            .into_iter()
            .map(|item| (item.kind, item.label, item.project, item.pinned_at.0))
            .collect();
        assert_eq!(
            rows,
            [
                (
                    RememberedKind::Bash,
                    "git push".to_string(),
                    Some(PROJECT.to_string()),
                    12
                ),
                (
                    RememberedKind::Bash,
                    "npm run dev".to_string(),
                    Some(PROJECT.to_string()),
                    11
                ),
                (
                    RememberedKind::Webfetch,
                    "example.com".to_string(),
                    None,
                    22
                ),
                (
                    RememberedKind::Webfetch,
                    "example.org:8443".to_string(),
                    None,
                    21
                ),
                (
                    RememberedKind::Websearch,
                    "Tavily web search".to_string(),
                    None,
                    31
                ),
            ],
            "this project's bash prefixes first, then hosts, then the provider; no MCP pin, and \
             no other project's prefix"
        );
        // A project with nothing of its own still sees the web entries.
        assert_eq!(store.remembered_list(Path::new("/work/none")).len(), 3);
        assert_eq!(store.path(), pin_file(&dir).as_path());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_search_label_is_the_providers_name_and_web_search() {
        assert_eq!(search_label("tavily"), "Tavily web search");
        assert_eq!(search_label("exa"), "Exa web search");
        assert_eq!(search_label(""), "web search");
    }

    /// The seam `PinningPolicy::remember` closes (the T2a brief): the prefixes the card promised
    /// are what lands in the store, stamped with the turn's own clock read, and the next `decide`
    /// reads them back — for a different argument list, never for another subcommand or project.
    #[test]
    fn pinning_policy_remember_pins_exactly_the_prefixes_the_card_named() {
        let dir = temp_dir("policy-bash");
        let store = Arc::new(web_store(&dir));
        let policy = bash_policy(&store, 77);
        let project = Path::new(PROJECT);
        let call = bash_call("git push origin main && npm run dev -- --port 3000 && git push -f");

        let summary = match policy.decide(&call, project) {
            PolicyDecision::Ask { summary } => summary,
            other => panic!("expected Ask, got {other:?}"),
        };
        assert!(
            summary.ends_with(
                ". \"Allow always\" approves every later `git push` and `npm run dev` commands \
                 in this project."
            ),
            "{summary}"
        );

        policy.remember(&call, project);
        let listed: Vec<(String, u64)> = store
            .remembered_list(project)
            .into_iter()
            .map(|item| (item.label, item.pinned_at.0))
            .collect();
        assert_eq!(
            listed,
            [
                ("git push".to_string(), 77),
                ("npm run dev".to_string(), 77)
            ]
        );

        for allowed in ["git push", "git push --force origin dev", "npm run dev"] {
            assert_eq!(
                policy.decide(&bash_call(allowed), project),
                PolicyDecision::Allow,
                "{allowed}"
            );
        }
        for asks in ["git pull", "npm run build", "git push && rm x"] {
            assert!(
                matches!(
                    policy.decide(&bash_call(asks), project),
                    PolicyDecision::Ask { .. }
                ),
                "{asks}"
            );
        }
        assert!(
            matches!(
                policy.decide(&bash_call("git push"), Path::new("/work/q")),
                PolicyDecision::Ask { .. }
            ),
            "the same prefix in another project asks"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A line "Allow always" cannot remember stores nothing: not even the one command of it that
    /// has a prefix (`git push` beside `sudo rm`), because the next call would still ask.
    #[test]
    fn pinning_policy_remember_stores_nothing_for_a_line_that_cannot_be_remembered() {
        let dir = temp_dir("policy-bash-nothing");
        let path = pin_file(&dir);
        let store = Arc::new(web_store(&dir));
        let policy = bash_policy(&store, 1);
        let project = Path::new(PROJECT);
        let before = file_text(&path);
        for line in [
            "make build > log",
            "FOO=1 make build",
            "sudo rm x",
            "git -c core.sshCommand=evil push",
            "git",
            "$(x) y",
            "git push \"$BRANCH\"",
            "git push && sudo rm x",
            "cat 'unterminated",
        ] {
            policy.remember(&bash_call(line), project);
            assert!(store.remembered_list(project).is_empty(), "{line}");
        }
        // A bash call with no command at all, and a command that was allowed anyway.
        policy.remember(
            &ToolCallRef {
                args: serde_json::json!({}),
                ..bash_call("x")
            },
            project,
        );
        policy.remember(&bash_call("git status"), project);
        assert!(store.remembered_list(project).is_empty());
        assert_eq!(file_text(&path), before, "nothing was written");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A child session's stack: `NoAsk` over a policy that reads the store. It is `Allow`ed what
    /// the human approved and denied the rest (the card's text carried verbatim), and its own
    /// "Allow always" writes nothing — `NoAsk::remember` is a no-op even over a `PinningPolicy`.
    #[test]
    fn a_child_reads_remembered_prefixes_but_its_own_allow_always_writes_nothing() {
        let dir = temp_dir("policy-bash-child");
        let path = pin_file(&dir);
        let store = Arc::new(web_store(&dir));
        let project = Path::new(PROJECT);
        store
            .pin_bash(project, &words(&["git", "push"]), Timestamp(1))
            .unwrap();
        let child = hephaestus_core::policy::NoAsk::new(Box::new(bash_policy(&store, 2)));

        assert_eq!(
            child.decide(&bash_call("git push origin main"), project),
            PolicyDecision::Allow
        );
        match child.decide(&bash_call("npm run dev"), project) {
            PolicyDecision::Deny { reason } => assert!(
                reason.contains("approves every later `npm run dev` command in this project"),
                "{reason}"
            ),
            other => panic!("expected Deny, got {other:?}"),
        }

        let before = file_text(&path);
        child.remember(&bash_call("npm run dev"), project);
        assert_eq!(
            file_text(&path),
            before,
            "a child's Allow always writes nothing"
        );
        assert!(!store.remembered(project, &words(&["npm", "run", "dev"])));
        let _ = fs::remove_dir_all(&dir);
    }
}
