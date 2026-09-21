//! The on-disk pin store (mcp-plan.md Task 11, docs/design/mcp.md §6.3-§6.5): the write half
//! of `core::McpApprovals` that `core::policy::AllowlistPolicy::remember` cannot itself be
//! (core spec: "pinning a `remember`ed MCP call needs a store that can be WRITTEN to, and
//! `McpApprovals` only exposes the read side — a write path is Task 11's, over the on-disk
//! store").
//!
//! # The file
//!
//! `$HEPH_STATE_DIR/mcp-approvals.json` (the path is the caller's to resolve — `cli`'s Task 12
//! — this module only ever sees the resolved [`Path`]): mode `0600`, created with
//! `create_new(true)` exactly once, holding a JSON `BTreeMap<McpFingerprint, PinRecord>`
//! (mcp.md §6.4). A pre-existing file with looser permissions is **refused, not repaired**
//! (mirroring `crates/gateway/src/registry.rs`'s `LoosePermissions` ruling for daemon records:
//! "refused, not repaired... if the operator knows the entry is stale, `rm` the path this
//! error names").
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

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use hephaestus_core::{
    AllowlistPolicy, McpApproval, McpApprovals, Policy, PolicyDecision, ServerEntry,
};
use hephaestus_events::{McpFingerprint, McpStatus, McpToolDigest, Timestamp, ToolCallRef};
use hephaestus_mcp::config::ServerSpec;
use hephaestus_mcp::fingerprint::{server_bytes, tool_bytes};
use hephaestus_mcp::pool::Pool;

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

impl fmt::Display for PinStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PinStoreError::Directory { path, reason } => {
                write!(f, "{}: {reason}", path.display())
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

/// Verifies an existing record file's own permissions (never follows a symlink — checked via
/// [`fs::symlink_metadata`]) and reads it, or creates a fresh, empty one at mode `0600` via
/// `create_new(true)` (this module's top doc comment).
fn open_or_create_records(
    path: &Path,
) -> Result<BTreeMap<McpFingerprint, PinRecord>, PinStoreError> {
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
            serde_json::from_slice(&raw).map_err(|_| PinStoreError::Corrupt {
                path: path.to_path_buf(),
            })
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let empty: BTreeMap<McpFingerprint, PinRecord> = BTreeMap::new();
            let bytes = serde_json::to_vec(&empty).expect("an empty BTreeMap always serializes");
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

/// A SHA-256 hex digest over `bytes` — `mcp::fingerprint`'s canonical bytes, hashed here with
/// the `sha2` `server` already depends on (mcp.md §1.3, §6.3). Mirrors
/// `crate::blob::content_address`'s own one-line shape.
fn hex_sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The on-disk pin store (mcp.md §6.4-§6.5): `core::McpApprovals`'s only real implementor, and
/// the write half `core::policy::AllowlistPolicy::remember` cannot itself be (this module's top
/// doc comment).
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
pub struct PinStore {
    path: PathBuf,
    servers: BTreeMap<String, Result<ServerSpec, McpStatus>>,
    pool: Arc<Pool>,
    records: Mutex<BTreeMap<McpFingerprint, PinRecord>>,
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
            servers,
            pool,
            records: Mutex::new(records),
        })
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
        let spec = match self.servers.get(server) {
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
                let roster = self.pool.roster(Some(server));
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
        if records.contains_key(&fingerprint) {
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
        let spec_desc = match self.servers.get(server) {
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

    /// Pins `fingerprint` to `record` and persists the whole store, mode preserved (the file
    /// was created `0600` and an ordinary write never changes an existing inode's mode).
    /// `core::policy::AllowlistPolicy::remember`'s missing write path (this module's top doc
    /// comment) — called by [`PinningPolicy::remember`], never directly by `core`.
    pub fn pin(&self, fingerprint: McpFingerprint, record: PinRecord) -> Result<(), PinStoreError> {
        let mut records = self.records.lock().expect("pin store mutex poisoned");
        records.insert(fingerprint, record);
        let bytes =
            serde_json::to_vec(&*records).expect("BTreeMap<_, PinRecord> always serializes");
        fs::write(&self.path, bytes).map_err(|source| PinStoreError::Io {
            path: self.path.clone(),
            source,
        })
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
        if records.contains_key(&fingerprint) {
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
    /// McpApprovals>`) via [`AllowlistPolicy::with_mcp_approvals`] — this constructor does not
    /// wire that itself, so `decide` and `remember` are provably consulting the identical store.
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
        let entry = live_entry(&store.pool, "fixture");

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
        let entry = live_entry(&store.pool, "fixture");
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
        let entry = live_entry(&store.pool, "fixture");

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
        assert!(records.is_empty());
    }

    // ---- PinStore::observe: mcp-plan.md Task 14 ----

    #[test]
    fn observe_reports_ready_status_and_tool_digests_with_no_pin() {
        let dir = temp_dir("observe-unpinned");
        let store = store_with(vec![("fixture", fixture_spec())], &dir);

        let entry = live_entry(&store.pool, "fixture");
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

        let entry = live_entry(&store.pool, "fixture");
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
        let original_entry = live_entry(&original.pool, "fixture");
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

        let mutated_entry = live_entry(&mutated.pool, "fixture");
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
}
