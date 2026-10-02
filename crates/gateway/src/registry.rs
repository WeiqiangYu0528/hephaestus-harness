//! `DaemonRecord` and the per-project daemon registry: exclusive publish, discovery, the
//! liveness probe, the folder key, and the `daemons/` and `projects/` permission boundary
//! (spec `docs/design/gateway-crate.md` §6, §6.1-§6.7; module map §1.3; plan
//! `docs/plans/gateway-crate-plan.md` Task 9; the key and `projects/`:
//! `docs/design/state-dir.md` §2-§4).
//!
//! The whole module is **pure over an injected root**: every function takes `root: &Path` and
//! never resolves `$HEPH_STATE_DIR` or `~` itself — that resolution is `GatewayConfig::
//! state_dir`'s job (plan Task 10, assembled by `cli` in a later task), not this module's.
//! Nothing here names an absolute path; `"daemons"`, `"projects"` and `"<key>.json"` are the
//! only path literals, all relative, all joined onto whatever `root` a caller — real or a
//! test's own temp directory — hands in. No test in this file's `tests` module ever touches
//! the real state directory.
//!
//! # Rulings this task records
//!
//! **The health body** (spec §4.2 defers this to §6.4 without naming its fields): exactly
//! [`HealthBody`] `{"product":"hephaestus","cwd":"…"}`, nothing else, because those are the
//! only two fields [`probe`] (`pub(crate)` below, J5/S1) reads.
//!
//! **What the probe reveals** (S14, review 2026-08-23): [`probe`] sends the record's own
//! bearer secret to whatever is listening at `endpoint` *before* it has established that the
//! answer is our daemon — inherent to spec §6.4's connect-and-probe design, and harmless: a
//! `Stale` record's secret belongs to a daemon that is, by definition of `Stale`, not
//! answering as itself, and a `Live` probe is by definition talking to the daemon that minted
//! the secret in the first place. Recorded because spec §6.4's own framing reads as though
//! the secret were withheld until liveness is established, when it is actually the mechanism
//! liveness is established by.
//!
//! **`DaemonRecord`'s `Debug` is hand-written, not derived — a deliberate divergence from
//! spec §6.2's own code block**, which shows `#[derive(Clone, PartialEq, Debug, Serialize,
//! Deserialize)]` verbatim, and which plan Task 9's own text says to copy "verbatim". A
//! derived `Debug` would print `secret` — a 64-character bearer credential — in full, which
//! is exactly the leak Global Constraint 6 makes `auth::Secret` structurally incapable of.
//! `Secret::to_registry_hex` (this task's other prescribed use of it) converts that
//! protection into a plain `String` so the record can be written to disk as JSON at all;
//! nothing else in the type system re-closes the leak unless this `impl` does. Recorded here
//! as a spec/plan defect found while implementing this task — see the final report.
//!
//! **`Discovery` stays exactly spec §6.4's four variants; a fifth was the wrong fix for
//! "the file exists but cannot be read as a record".** A symlink or directory sitting at a
//! record's path, a zero-byte file, or bytes that fail `deny_unknown_fields` decoding cannot
//! be `Stale` or `Foreign` (both require an actually-decoded `DaemonRecord`, which none of
//! these have) and must not be silently `Absent` (a corrupt file blocks every future
//! `hard_link` publish attempt at that key forever, so "pretend it isn't there" would wedge
//! the project's registry permanently). These read as `Err(RegistryError::NotARegularFile |
//! Corrupt)` instead — a hard error naming the path, matching spec §6.7's own "any failure is
//! a hard error" treatment of the directory check, extended here to the file. `Corrupt`
//! carries the raw bytes for the same reason `Stale` does: so a caller can still
//! `remove_if_unchanged` it without a second race. This is also recorded as a spec gap found
//! while implementing this task.
//!
//! **`remove_if_unchanged` compares raw bytes exactly, not `pid`+`started_at` semantically**
//! (spec §6.3's prose: "confirm the record decodes and its `pid` and `started_at` match
//! ours"). Byte-exact comparison is strictly *stronger*: two daemons whose `pid` was reused
//! and which happened to start in the same recorded instant would satisfy a `pid`+
//! `started_at` check, but satisfying a byte-exact one additionally requires their `secret` —
//! a fresh random 32 bytes per daemon (`auth::Secret::mint`) — to also collide, which does
//! not happen. This is also the shape the plan's own test list demands ("refuses when the
//! bytes differ and succeeds when they match"), so the two descriptions are reconciled in
//! favour of the safer one rather than left in tension.
//!
//! **`started_at` is wall-clock, never monotonic**, and is therefore immune to a clock change
//! by construction rather than by careful comparison logic: [`std::time::Instant`] cannot be
//! serialized at all, so a value that must survive a JSON round trip across a process boundary
//! has no other honest representation than wall-clock time. `remove_if_unchanged`'s byte
//! comparison never reads "now" — it compares a value written once at publish time against
//! itself, so a clock change occurring after publish changes nothing it looks at.
//!
//! # Attacking the plan's own list, beyond what it enumerates
//!
//! - **A `.tmp.<pid>` left by a crashed predecessor that shared this pid**: [`publish`] first
//!   unlinks whatever sits at the tmp path (M1, review 2026-08-23) — the filename is scoped
//!   by `record.pid`, so a leftover with that exact name is disposable garbage this process
//!   now owns by naming convention, and clobbering it is correct — then creates fresh with
//!   `create_new(true)`, so `mode(0o600)` actually applies to the inode the secret is about to
//!   be written into instead of inheriting a looser leftover mode (the previous
//!   `create(true).truncate(true)` reused the existing inode's mode unchanged, since
//!   `OpenOptions::mode()` only applies at creation). Refusing to start because of a leftover
//!   would not be correct either; silently reusing its inode was the actual defect.
//! - **`hard_link` succeeds but the follow-up `remove_file(tmp)` fails**: [`publish`] still
//!   returns `Ok(bytes)` — the published bytes (S9, review 2026-08-23) — never an error. The
//!   publish is real and durable the instant `hard_link` returns — the tmp file is now
//!   harmless litter (nothing ever globs `*.tmp.*` as a record), and reporting the publish as
//!   failed here would be actively wrong: a caller told "failed" might spawn a redundant
//!   daemon when one is already correctly registered.
//! - **A garbage `endpoint`**: [`parse_endpoint`] fails before any syscall — no connection is
//!   even attempted, so this can never hang.
//! - **A garbage `secret`**: [`probe`] validates it through `auth::Secret::from_registry_hex`
//!   before sending anything — a malformed stored secret is refused the same way a malformed
//!   `endpoint` is, and is never placed on the wire.
//! - **Can a `Foreign` record be mistaken for `Stale` and deleted?** Not one that is not ours.
//!   [`discover`] compares `cwd` *before* probing at all, so a record naming another folder is
//!   `Foreign` whatever its endpoint answers and its liveness is never even asked about, and
//!   `Discovery::Foreign` is a distinct variant `remove_if_unchanged`'s callers have no path
//!   from (they hold a `Stale`'s `raw`, never a `Foreign`'s). A record naming OUR folder on
//!   ANOTHER database is different, and is probed (amended 2026-10-02, state-dir.md §3.3): dead,
//!   it is this folder's own leftover and reads `Stale`; alive, it is this folder's own running
//!   daemon and reads `Foreign`. Comparing `db` before probing used to make the dead one
//!   `Foreign` too, which wedged every later start on a record nobody would remove.
//! - **A zero-byte file, a directory, a dangling symlink where a record should be**: see the
//!   `Discovery`/`RegistryError` ruling above — all three are refused before any byte of the
//!   path is trusted as JSON, and a symlink is never followed (checked via
//!   [`std::fs::symlink_metadata`], which does not follow it).

use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::auth::Secret;
use crate::config::{KEY_SLUG_MAX_BYTES, PROBE_TIMEOUT};

// ---------------------------------------------------------------------------------------
// DaemonRecord
// ---------------------------------------------------------------------------------------

/// One running daemon, and the whole content of one `daemons/<key>.json` file (spec §6.2).
/// Field order is serialization order — a derived struct, never a map (Global Constraint 7).
/// Every field is required and an unknown one is refused (`#[serde(deny_unknown_fields)]`): a
/// record missing a field, or carrying an extra one, fails to decode rather than half-loading.
///
/// Every field below has a named reader — see each field's own doc for which function reads
/// it now and which later task's function will. jcode's `sessions: Vec<String>`
/// (`crates/jcode-app-core/src/server.rs:831`, always written empty, no caller outside its own
/// module) is the counter-example spec §6.2 names; nothing here has that shape.
///
/// **`Debug` is hand-written below, not derived — see the module doc's first ruling.**
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonRecord {
    /// The canonicalized project directory this daemon serves, already-canonical by the time
    /// it reaches this module (this module never calls `canonicalize` itself). Read by
    /// [`discover`]'s foreign-entry check (spec §6.4): the file NAME is a convenience (§6.1),
    /// this field is the identity a mismatch refuses on.
    pub cwd: String,
    /// Absolute path of the database this daemon opened. Read by [`discover`] after `cwd`: a
    /// second `--db` for the same `cwd` is a different daemon (spec §6.5), never silently
    /// attached to — `Foreign` while it is alive, `Stale` once it is dead (amended 2026-10-02,
    /// state-dir.md §3.3), because a dead daemon's record must not block a start.
    pub db: String,
    /// `ws://127.0.0.1:PORT`, the bound port resolved after `:0`. Read by [`probe`] to open
    /// the liveness connection, and by `client::connect`.
    pub endpoint: String,
    /// This daemon's bearer secret, rendered as 64 lowercase hex characters
    /// (`auth::Secret::to_registry_hex`). Read by `probe` to authenticate the liveness check,
    /// and — plan Task 13 — by `client::connect`. This is why the file is `0600` (spec §6.3)
    /// and why this struct's `Debug` is hand-written.
    pub secret: String,
    /// Recorded for humans and a future `hephaestus daemons`. **Not** used for liveness (spec
    /// §6.4: connect-and-probe only), and not `remove_if_unchanged`'s comparison either — see
    /// the module doc's ruling on why that compares the full raw bytes instead.
    pub pid: u32,
    /// Wall-clock seconds since the Unix epoch at publish time — see the module doc's ruling
    /// on why this can only ever be wall-clock. Read the same way `pid` is.
    pub started_at: u64,
    /// `protocol::PROTOCOL_VERSION` at publish time. Read by a future CLI (spec §8.3's
    /// refuse-before-connecting row) to reject an incompatible daemon before opening a socket
    /// to it.
    pub protocol_version: u32,
    /// `events::SCHEMA_VERSION` at publish time. Read the same way `protocol_version` is.
    pub schema_version: u32,
    /// This build's own version string. Read the same way `protocol_version` is, and by a
    /// human inspecting the file directly.
    pub server_version: String,
}

/// Hand-written — see the module doc's first ruling. Every field prints normally except
/// `secret`, which never does; there is no code path anywhere in this `impl` that touches
/// `self.secret`'s actual bytes.
impl fmt::Debug for DaemonRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DaemonRecord")
            .field("cwd", &self.cwd)
            .field("db", &self.db)
            .field("endpoint", &self.endpoint)
            .field("secret", &"<redacted>")
            .field("pid", &self.pid)
            .field("started_at", &self.started_at)
            .field("protocol_version", &self.protocol_version)
            .field("schema_version", &self.schema_version)
            .field("server_version", &self.server_version)
            .finish()
    }
}

impl DaemonRecord {
    /// spec §6.3's own compare-and-delete description, verbatim: `pid` and `started_at` both
    /// match. [`remove_if_unchanged`] does not call this — it compares the full raw bytes
    /// instead, which is strictly stronger (see the module doc's ruling) — but this gives
    /// both fields a named reader in their own right, for a future caller that only has
    /// `(pid, started_at)` in memory rather than the exact bytes [`publish`] wrote (e.g. a
    /// daemon's own shutdown path, which knows its own pid and start time first-hand).
    pub fn matches_process(&self, pid: u32, started_at: u64) -> bool {
        self.pid == pid && self.started_at == started_at
    }
}

// ---------------------------------------------------------------------------------------
// HealthBody
// ---------------------------------------------------------------------------------------

/// The exact and only shape of a `/healthz` response body — see the module doc's ruling.
/// `pub` and both `Serialize`/`Deserialize` so a future `/healthz` response writer (a later
/// task, outside `registry.rs`) constructs exactly this type rather than inventing a second
/// one with the same two fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthBody {
    /// Always the literal `"hephaestus"` on a real response; anything else means some other
    /// program answered on this port (spec §6.4: "a body from some unrelated program that
    /// grabbed the port").
    pub product: String,
    /// The daemon's own canonical project directory, compared against the registry record's
    /// `cwd` by `probe` — the second half of what makes the probe more than "some hephaestus
    /// daemon answered."
    pub cwd: String,
}

// ---------------------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------------------

/// The outcome of [`discover`]ing whatever entry (if any) exists for one project directory
/// (spec §6.4). See the module doc for why this stays exactly spec's four variants rather
/// than growing a fifth for "unreadable garbage" — that case is `discover`'s `Err` arm.
///
/// **`Debug` is hand-written below, not derived — see M3, review 2026-08-23.** A derived
/// `Debug` on `Stale` would print `raw` — the exact file bytes, which contain the plaintext
/// hex secret — in full via `Vec<u8>`'s own derive, re-leaking one wrapper up from
/// `DaemonRecord`, whose `Debug` this module already hand-writes for exactly that reason.
#[derive(PartialEq)]
pub enum Discovery {
    /// A record whose probe succeeded: decodes, `cwd`/`db` match, and the `/healthz` probe
    /// got a `200` with a matching body. Attach.
    Live(DaemonRecord),
    /// No entry exists for this project directory.
    Absent,
    /// A record for the caller's own `cwd` whose probe failed — connection refused, timed out,
    /// a non-200, or a body that does not name this project — **whatever its `db`** (amended
    /// 2026-10-02, state-dir.md §3.3: a dead daemon's record for this folder is a leftover, on
    /// the caller's database or on another). Carries the exact bytes read so
    /// [`remove_if_unchanged`] can compare-and-delete without re-reading the file a second time
    /// (a second read would itself be a race).
    Stale {
        /// The decoded record — what a caller would have attached to (the same `db`) or been
        /// refused beside (another `db`) had the probe succeeded.
        record: DaemonRecord,
        /// The exact bytes read from disk, for [`remove_if_unchanged`].
        raw: Vec<u8>,
    },
    /// An entry that is not the caller's to attach to or remove. Two shapes, and **never**
    /// treated as stale and never removed:
    ///
    /// - a record whose `cwd` is not the caller's — a file planted by hand or a 64-bit key-hash
    ///   collision (since state-dir.md §3 the key is hashed, so the flattened-path collision
    ///   spec §6.1 once warned about no longer happens by itself). It is **never probed**: a
    ///   daemon must not delete a project it does not belong to just because it happens to
    ///   share a key, nor send that record's secret anywhere;
    /// - a record for the caller's own `cwd` on **another** `db` whose daemon is **alive**
    ///   (spec §6.5; state-dir.md §3.3: the same folder's own daemon, reached while naming
    ///   another database). A second daemon beside it would be a second writer.
    ///
    /// Amended 2026-10-02 (state-dir.md §3.3): the second shape used to include a DEAD daemon's
    /// record, which blocked every start until something else removed it. That is
    /// [`Discovery::Stale`] now, whatever its `db`.
    Foreign(DaemonRecord),
}

/// Hand-written — see M3 (review 2026-08-23) and the type's own doc. Every variant prints
/// normally except `Stale`'s `raw`, which prints only its length: there is no code path here
/// that touches `raw`'s actual bytes.
impl fmt::Debug for Discovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Discovery::Live(record) => f.debug_tuple("Live").field(record).finish(),
            Discovery::Absent => write!(f, "Absent"),
            Discovery::Stale { record, raw } => f
                .debug_struct("Stale")
                .field("record", record)
                .field("raw", &format!("<{} bytes>", raw.len()))
                .finish(),
            Discovery::Foreign(record) => f.debug_tuple("Foreign").field(record).finish(),
        }
    }
}

// ---------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------

/// Why a private state subdirectory — `daemons/` or `projects/` — failed its spec §6.7
/// verification (state-dir.md §4 gives `projects/` the same treatment verbatim). Carried by
/// [`RegistryError::Directory`], which also carries the path — together, "a hard error naming
/// the path and the offending bit."
#[derive(Debug)]
pub enum DirectoryReason {
    /// The directory exists and is a symlink. Never followed, unconditionally refused.
    Symlink,
    /// The directory's path exists and is not a directory at all (e.g. a plain file).
    NotADirectory,
    /// The directory exists, is a real directory, but its mode carries a group or other bit
    /// (anything beyond owner-only `0700`).
    TooPermissive {
        /// The offending mode, masked to the permission bits.
        mode: u32,
    },
    /// The directory exists but is owned by a uid other than the caller's own.
    WrongOwner {
        /// The directory's actual owner.
        owner_uid: u32,
        /// This process's own uid (see [`current_uid`]'s doc for how that is learned without
        /// `libc`).
        current_uid: u32,
    },
    /// [`open_private_subdir`]'s bounded retry (Fix 3, adversarial review 2026-08-25) exhausted
    /// its rounds without ever returning a verified directory: every round it tried either found
    /// nothing (`NotFound`, so it attempted `create`) or lost that `create` to a concurrent
    /// remover (`AlreadyExists`, so it retried the verify branch) without ever reaching a round
    /// that both found something at `symlink_metadata` time AND still found it there when that
    /// round's own checks ran. This is not "not a directory" — nothing here claims to have SEEN
    /// a non-directory at the path, and reusing [`DirectoryReason::NotADirectory`] for it would
    /// say exactly that, falsely. It means the directory kept disappearing between attempts,
    /// which only happens with an external remover racing this function (`rm -rf`, a
    /// `/var/folders` cleaner, a test suite's own teardown) — nothing shipped in this crate ever
    /// removes `daemons/` or `projects/` itself.
    KeptDisappearing,
}

impl fmt::Display for DirectoryReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DirectoryReason::Symlink => write!(f, "is a symlink"),
            DirectoryReason::NotADirectory => write!(f, "exists and is not a directory"),
            // "accessible", not "writable": the check is `mode & 0o077 != 0`, so a `0755`
            // directory is refused too, and "group- or other-writable" misdescribed it. The fix
            // is `RegistryError::Directory`'s to name, since only it holds the path.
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
            DirectoryReason::KeptDisappearing => write!(
                f,
                "kept disappearing between attempts (something outside this process is racing \
                 its creation, e.g. an external `rm -rf` or cleanup job)"
            ),
        }
    }
}

/// Every fallible registry operation funnels into this one error type (spec §6.7: "any
/// failure is a hard error naming the path"). Not split per function: `publish`, `discover`
/// and `remove_if_unchanged` have different failure shapes, but a caller handling any of them
/// wants the same thing — the path, and why.
///
/// **`Debug` is hand-written below, not derived — see M3, review 2026-08-23**, for the same
/// reason `Discovery`'s is: `Corrupt`'s `raw` is the exact file bytes, plaintext secret
/// included.
pub enum RegistryError {
    /// `daemons/` or `projects/` could not be created, or exists but fails verification (spec
    /// §6.7; state-dir.md §4 for `projects/`). For a [`DirectoryReason::TooPermissive`] one the
    /// `Display` names the manual fix, `chmod 700 <path>`: the directory is refused, not
    /// repaired.
    Directory {
        /// Always `root.join("daemons")` or `root.join("projects")`.
        path: PathBuf,
        /// Which check failed.
        reason: DirectoryReason,
    },
    /// A record file exists with permission bits looser than `0600` (spec §6.7) — refused,
    /// not repaired. The `Display` names the manual recovery (S12, review 2026-08-23): if the
    /// operator knows the entry is stale, `rm` the path this error names.
    LoosePermissions {
        /// The record file's path.
        path: PathBuf,
        /// The offending mode, masked to the permission bits.
        mode: u32,
    },
    /// A record's path exists but is not a regular file — a symlink (never followed: checked
    /// via [`std::fs::symlink_metadata`]) or a directory. See the module doc's ruling on why
    /// this is `Err`, not a silent `Discovery::Absent`. The `Display` names the manual
    /// recovery (S12, review 2026-08-23): if the operator knows the entry is stale, `rm` the
    /// path this error names.
    NotARegularFile {
        /// The record file's path.
        path: PathBuf,
    },
    /// A record file exists, is a regular file, and has acceptable permissions, but its bytes
    /// do not decode as a [`DaemonRecord`] — truncated, hand-edited, or corrupted. Carries the
    /// raw bytes so a caller can still [`remove_if_unchanged`] it.
    Corrupt {
        /// The record file's path.
        path: PathBuf,
        /// The bytes that failed to decode.
        raw: Vec<u8>,
    },
    /// [`publish`]'s `hard_link` lost the race (spec §6.3): an entry already exists for this
    /// key. The expected, designed outcome of two `hephaestus` invocations racing (spec §6.5)
    /// — a future task maps this to `EXIT_DAEMON_EXISTS`, outside Task 9's scope.
    Taken,
    /// [`remove_if_unchanged`] found different bytes than the caller expected (spec §6.3,
    /// §6.5): the entry was replaced by someone else's publish since it was read. Never
    /// deleted — "a daemon must never delete a successor's entry."
    Changed,
    /// Any other I/O failure not covered above (create, write, sync, link, unlink, mkdir,
    /// stat, read).
    Io {
        /// The path the failing operation was on.
        path: PathBuf,
        /// The underlying OS error.
        source: io::Error,
    },
}

/// `path` as ONE shell word, for a command an error message asks the user to paste: bare when it
/// is made only of characters no shell splits or expands, single-quoted otherwise (an embedded
/// `'` closes the quote, adds an escaped one and reopens it). Only the `chmod` hint of
/// [`RegistryError::Directory`] uses it: a state directory under, say, `~/Library/Application
/// Support` is a realistic `$HEPH_STATE_DIR`, and `chmod 700 /a b/projects` would fail on the
/// space. (The older `rm` hints below print the bare path.)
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

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::Directory { path, reason } => {
                write!(f, "{}: {reason}", path.display())?;
                // A too-permissive private directory is refused, never repaired (spec §6.7), so
                // this message is where the user learns the one command that fixes it — the
                // same treatment `LoosePermissions` and `NotARegularFile` give `rm`. Only this
                // reason: for a symlink, a non-directory, another owner or a directory that
                // keeps disappearing, `chmod` would be wrong advice. (The reviewer's scenario:
                // `rm -rf ~/.hephaestus` under a running daemon, then an eviction recreates
                // `projects/` through `core`'s plain `create_dir_all` at the umask default, and
                // every later start refuses it. The repair itself is a follow-up.)
                if let DirectoryReason::TooPermissive { .. } = reason {
                    write!(
                        f,
                        "; refused, not repaired — fix it with: chmod 700 {}",
                        shell_word(path)
                    )?;
                }
                Ok(())
            }
            RegistryError::LoosePermissions { path, mode } => {
                write!(
                    f,
                    "{p}: mode {mode:03o} is looser than 0600; refusing to trust it — a file \
                     someone else could have written is a file someone else may have \
                     written. If you know this record is stale, remove it by hand: rm {p}",
                    p = path.display(),
                )
            }
            RegistryError::NotARegularFile { path } => {
                write!(
                    f,
                    "{p}: not a regular file; refusing to trust it. If you know this record \
                     is stale, remove it by hand: rm {p}",
                    p = path.display(),
                )
            }
            RegistryError::Corrupt { path, .. } => {
                write!(f, "{}: does not decode as a daemon record", path.display())
            }
            RegistryError::Taken => write!(f, "a daemon is already registered for this key"),
            RegistryError::Changed => {
                write!(f, "record changed since it was read; refusing to remove it")
            }
            RegistryError::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for RegistryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RegistryError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Hand-written — see M3 (review 2026-08-23) and the type's own doc. Every variant/field
/// prints normally except `Corrupt`'s `raw`, which prints only its length; `io::Error`'s own
/// `Debug` is unaffected — it carries no secret material.
impl fmt::Debug for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryError::Directory { path, reason } => f
                .debug_struct("Directory")
                .field("path", path)
                .field("reason", reason)
                .finish(),
            RegistryError::LoosePermissions { path, mode } => f
                .debug_struct("LoosePermissions")
                .field("path", path)
                .field("mode", mode)
                .finish(),
            RegistryError::NotARegularFile { path } => f
                .debug_struct("NotARegularFile")
                .field("path", path)
                .finish(),
            RegistryError::Corrupt { path, raw } => f
                .debug_struct("Corrupt")
                .field("path", path)
                .field("raw", &format!("<{} bytes>", raw.len()))
                .finish(),
            RegistryError::Taken => write!(f, "Taken"),
            RegistryError::Changed => write!(f, "Changed"),
            RegistryError::Io { path, source } => f
                .debug_struct("Io")
                .field("path", path)
                .field("source", source)
                .finish(),
        }
    }
}

// ---------------------------------------------------------------------------------------
// The folder key — key_for_cwd, project_dir (state-dir.md §2-§3)
// ---------------------------------------------------------------------------------------

// PROVENANCE: FNV-1a's published 64-bit offset basis (state-dir.md §2.1), pinned by §2.3's vectors.
const FNV1A_64_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
// PROVENANCE: FNV-1a's published 64-bit prime (state-dir.md §2.1), pinned by §2.3's vectors.
const FNV1A_64_PRIME: u64 = 0x100000001b3;
// PROVENANCE: state-dir.md §1's layout; claude-code keeps the same shape at ~/.claude/projects/.
const PROJECTS_DIR: &str = "projects";

/// 64-bit FNV-1a (state-dir.md §2.1): for each byte, XOR it into the hash, then multiply by the
/// prime, wrapping. Written out in `std` — about ten lines of arithmetic, so no hash crate and
/// no `scripts/check_boundaries.py` edit — and **not** `std`'s `DefaultHasher`, whose algorithm
/// is unspecified and may change between Rust releases, which would silently re-key every
/// folder on a toolchain bump. Part of a persisted format: pinned by the three published
/// vectors in `fnv1a_64_matches_the_published_vectors`, and through them by every golden key.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A_64_OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV1A_64_PRIME);
    }
    hash
}

/// The key for one project folder: the one name that `daemons/<key>.json` (and `<key>.log`) and
/// `projects/<key>/` both carry (state-dir.md §2-§3). `cwd` is the canonical absolute path,
/// exactly the string [`DaemonRecord::cwd`] stores.
///
/// The key is `slug + "-" + hex16(fnv1a_64(cwd))`. The **slug** is `cwd` with every `/`
/// replaced by `-` (spec §6.1's own rule: `-Users-alice-src-hephaestus` for
/// `/Users/alice/src/hephaestus`) and, if that is longer than [`KEY_SLUG_MAX_BYTES`], only its
/// last [`KEY_SLUG_MAX_BYTES`] bytes, the cut moved *forward* to the next UTF-8 character
/// boundary — so the **tail** survives (the folder's own name and nearest parents; the head,
/// `-Users-alice-…`, is the part every key shares). `hex16` is the hash of the *original*
/// path's UTF-8 bytes as sixteen lowercase hex digits, zero-padded, and it is always appended,
/// short paths included: a key that grew a hash only when long would be two formats. So
/// `/Users/alice/src/hephaestus` is `-Users-alice-src-hephaestus-c40097763442795b`, and a key
/// is at most 96 + 17 = 113 bytes.
///
/// **Why a hash on top of a slug that is already readable** (state-dir.md §2.2; it replaces
/// gateway-crate.md §6.1's "named by the path, not a hash"). The slug alone is lossy by
/// construction: `/x/a-b` and `/x/a/b` both flatten to `-x-a-b`, and the second of two such
/// folders was refused `hephaestus gui` forever (gateway-crate.md §16 Q11). It was also
/// unbounded, so a canonical path of about 238 bytes or more could not publish a record at all
/// (`ENAMETOOLONG`). The hash separates the folders; the cap keeps every derived name — the
/// longest is `<key>.json.tmp.<pid>`, at most 130 bytes — under eCryptfs's 143. Pure string
/// manipulation and arithmetic, never a filesystem call: this module never canonicalizes a path
/// itself, and `cwd` is assumed already-canonical, the same assumption every function below
/// makes of its own `cwd` parameter.
///
/// **A persisted format.** The result names files on every user's disk — a folder's database,
/// its daemon record — so changing this function re-keys all of them and orphans each one's
/// history. The golden vectors of state-dir.md §2.3 are asserted literally in
/// `key_for_cwd_golden_vectors`; a failing one means the implementation is wrong, never the
/// table.
///
/// The key is a *name*, not an identity: every record still carries its own `cwd` and
/// [`discover`] compares it (`Discovery::Foreign` on a mismatch) rather than trusting the file
/// name alone, which is what keeps a hand-planted file or a 64-bit hash collision from reading
/// as ours.
pub fn key_for_cwd(cwd: &str) -> String {
    // `/` and `-` are both one byte, so `flat` has exactly `cwd`'s character boundaries.
    let flat = cwd.replace('/', "-");
    let mut cut = flat.len().saturating_sub(KEY_SLUG_MAX_BYTES);
    // A cut that lands inside a multi-byte character moves forward to the next boundary (by at
    // most three bytes). `flat.len()` is always a boundary, so this terminates.
    while !flat.is_char_boundary(cut) {
        cut += 1;
    }
    format!("{}-{:016x}", &flat[cut..], fnv1a_64(cwd.as_bytes()))
}

/// The key a build from before state-dir.md used: every `/` replaced by `-`, nothing else — the
/// name a daemon of such a build registered itself under (`daemons/<this>.json`).
/// **Transitional** (state-dir.md §3.4): kept `pub` *only* for the guard — [`live_legacy_record`]
/// and the `run_serve_ws` message that names the old record's path — and their tests. Name
/// nothing new with it: it is lossy (`/x/a-b` and `/x/a/b` share `-x-a-b`) and unbounded, which
/// is why [`key_for_cwd`] replaced it.
///
/// **Removal trigger:** delete this function, [`live_legacy_record`], the call in `run_serve_ws`
/// and their tests at 1.0, or earlier when the maintainer rules that no pre-change daemon can
/// still be running (any reboot guarantees that). The cost until then is
/// [`live_legacy_record`]'s check on every daemon start, which is not "one `stat`" (corrected
/// 2026-10-02): one `stat` while `daemons/` does not exist yet, and otherwise a transient uid
/// probe file under the state root, a `stat` and at most one read of the old name, plus one
/// `/healthz` probe only when that record names this very `cwd` and `db`.
pub fn legacy_key_for_cwd(cwd: &str) -> String {
    cwd.replace('/', "-")
}

/// `root/projects/<key>` — where one folder's state lives (state-dir.md §2-§4; `cli`'s
/// `state::default_db_path` and `state::eviction_dir` join `hephaestus.db` and `evicted/` onto
/// it). The layout is this module's to name, so that no caller writes `"projects"` or the key
/// rule a second time and `projects/<key>/` lines up with `daemons/<key>.json` by construction.
/// **Pure**: no IO, nothing created, nothing verified — [`open_projects_dir`] is the call that
/// creates and verifies `projects/`.
pub fn project_dir(root: &Path, cwd: &str) -> PathBuf {
    root.join(PROJECTS_DIR).join(key_for_cwd(cwd))
}

fn record_path(daemons_dir: &Path, cwd: &str) -> PathBuf {
    daemons_dir.join(format!("{}.json", key_for_cwd(cwd)))
}

// ---------------------------------------------------------------------------------------
// daemons/ and projects/ — creation and verification (spec §6.7; state-dir.md §4)
// ---------------------------------------------------------------------------------------

/// This process's own uid, learned without `libc` (Global Constraint 9 forbids it as a
/// dependency, and std exposes no `getuid()`) and without trusting any ambient environment
/// variable (M2, review 2026-08-23). The previous implementation read `$HOME`'s *owner*,
/// which is the caller's own uid only by convention: it is wrong whenever `HOME` is unset or
/// names a directory this process does not own — a container image with `HOME=/root` and a
/// non-root uid, a `cron`/`env -i` invocation, or any service manager that never sets it.
/// Proven by running this crate's test binary with `HOME=/usr` and with `HOME` unset: every
/// `discover`/`publish` on a directory the daemon itself created and owns at `0700` failed
/// `WrongOwner` — the daemon refusing a directory it just made.
///
/// This version creates a small probe file directly under `root` — a location the caller
/// already controls, never the as-yet-unverified `daemons/` directory itself — stats its
/// owner, then removes it. The file this process just created is owned by this process's
/// real uid by construction, on every POSIX system, unspoofably; no environment variable is
/// consulted at all. The probe's name is scoped by this process's pid so concurrent callers
/// in different processes never collide; two callers racing *within* the same process on the
/// same name is harmless (`create` + `truncate` never conflicts, and the final unlink is
/// `let _ =` — a second remover finding it already gone is not a failure).
fn current_uid(root: &Path) -> io::Result<u32> {
    let probe = root.join(format!(".uid-probe.{}", std::process::id()));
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

/// Creates `root/daemons` at mode `0700` if absent, or verifies an existing one (spec §6.7):
/// not a symlink, a real directory, not group- or other-writable, and owned by the current
/// uid. Any failure is `Err(RegistryError::Directory)` naming the path and the offending bit.
/// Called at the start of every public function below that touches a record — the directory
/// is re-verified on every operation, never trusted from a previous call. A thin caller of
/// [`open_private_subdir`], which `projects/` shares (state-dir.md §4).
fn open_daemons_dir(root: &Path) -> Result<PathBuf, RegistryError> {
    open_private_subdir(root, "daemons")
}

/// Creates `root/projects` at mode `0700` if absent, or verifies an existing one, and returns
/// its path. State-dir.md §4: `projects/` gets gateway-crate.md §6.7's treatment verbatim — the
/// same code as `daemons/` (`open_private_subdir`), not a copy of it. An existing one is
/// **refused, not repaired**: not a symlink, a directory, owned by this uid, and no group or
/// other bit, else `Err(RegistryError::Directory)` naming the path and the reason; the
/// two-attempt bootstrap-race handling and `DirectoryReason::KeptDisappearing` come along
/// unchanged.
///
/// **Why `projects/` is a boundary.** The folders under it hold whole transcripts: tool
/// outputs, files the agent read, pasted credentials. If `$HEPH_STATE_DIR` is shared (tests
/// point it at `/tmp/…`), a pre-planted `projects/<key>` symlink would send a user's history
/// into someone else's directory and let them supply a crafted log — the OpenSSH-`StrictModes`
/// reasoning §6.7 applies to the secrets in `daemons/`.
///
/// **What it does not do:** create or inspect `projects/<key>/` — that is the caller's (`cli`'s
/// `state::ensure_project_dir`, state-dir.md §4), and an existing `<key>` is used as it is,
/// even a symlink the user made to put a large database on another volume: only the owner can
/// write into a verified-private `projects/`, so the parent is the boundary. The two subtrees
/// are independent: this never creates `daemons/`, and `open_daemons_dir` never creates
/// `projects/`.
pub fn open_projects_dir(root: &Path) -> Result<PathBuf, RegistryError> {
    open_private_subdir(root, PROJECTS_DIR)
}

/// The one body behind [`open_daemons_dir`] and [`open_projects_dir`]: creates `root/<name>` at
/// mode `0700` if absent, or verifies an existing one (spec §6.7). `name` is always one of this
/// module's own two literals, never caller input — a path separator in it would escape `root`.
fn open_private_subdir(root: &Path, name: &str) -> Result<PathBuf, RegistryError> {
    // Two attempts, not an unbounded retry loop (Fix 3, adversarial review 2026-08-25,
    // corrects this comment's own earlier claim). What the `AlreadyExists` arm below actually
    // PROVES is narrower than "round 2 cannot reach the creating branch again": it proves the
    // directory existed at the INSTANT this round's `create` observed the collision -- nothing
    // pins it there until the next round's own `symlink_metadata` runs. Two threads churning
    // `create`/`remove_dir` on `daemons/` while a third calls `discover` fell through both
    // rounds to the fallback below 16 times in 2000 calls (0.8%) -- proof this is not
    // unreachable, merely rare. Nothing shipped in this crate ever removes `daemons/` once
    // created, so in production this needs an external remover (`rm -rf ~/.hephaestus`, a
    // `/var/folders` cleaner, a test suite's own teardown racing a still-running test) to win
    // the fallback at all -- low likelihood, not zero. The bound stays at two attempts on
    // purpose: looping until the directory holds still would be an unbounded wait on an
    // external actor this process does not control, which is a worse failure (a daemon that
    // never starts, with no error to report) than the typed, honest error below. (Found by
    // plan Task 15's own two-process race, 2026-08-25: two `hephaestus gui` invocations
    // starting from a state directory with no `daemons/` yet both saw `NotFound`, both called
    // `DirBuilder::create`, and the loser died with `File exists (os error 17)` — a bootstrap
    // race on the very first run of a fresh install. `cli`'s own `ensure_daemons_dir_exists`
    // already handled this correctly; this function did not.)
    for _ in 0..2 {
        match open_private_subdir_once(root, name)? {
            Some(dir) => return Ok(dir),
            None => continue,
        }
    }
    // Reachable, rarely, exactly as the comment above now says -- answered as a typed error
    // naming what actually happened (`DirectoryReason::KeptDisappearing`), not
    // `NotADirectory`: nothing in either round ever observed a non-directory at this path, so
    // claiming that would be false, not merely imprecise. A panic here would still be wrong
    // regardless of which `DirectoryReason` is accurate -- it would take down a daemon over a
    // directory an external actor is transiently disturbing, not a bug in this process.
    Err(RegistryError::Directory {
        path: root.join(name),
        reason: DirectoryReason::KeptDisappearing,
    })
}

/// The spec §6.7 checks on an EXISTING private directory, in the order they have always run:
/// not a symlink, a real directory, no group or other bit, and owned by this process's uid
/// ([`current_uid`], learned through a probe file directly under `root`: the one WRITE this
/// verification makes, and only once the earlier checks have passed). Factored out of
/// [`open_private_subdir_once`] so that it and the non-creating [`peek_private_subdir`] cannot
/// drift apart. `meta` is the `symlink_metadata` of `dir`, taken by the caller.
fn verify_private_dir(root: &Path, dir: &Path, meta: &fs::Metadata) -> Result<(), RegistryError> {
    if meta.file_type().is_symlink() {
        return Err(RegistryError::Directory {
            path: dir.to_path_buf(),
            reason: DirectoryReason::Symlink,
        });
    }
    if !meta.is_dir() {
        return Err(RegistryError::Directory {
            path: dir.to_path_buf(),
            reason: DirectoryReason::NotADirectory,
        });
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(RegistryError::Directory {
            path: dir.to_path_buf(),
            reason: DirectoryReason::TooPermissive { mode },
        });
    }
    let current = current_uid(root).map_err(|source| RegistryError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    if meta.uid() != current {
        return Err(RegistryError::Directory {
            path: dir.to_path_buf(),
            reason: DirectoryReason::WrongOwner {
                owner_uid: meta.uid(),
                current_uid: current,
            },
        });
    }
    Ok(())
}

/// [`open_private_subdir`]'s NON-CREATING twin, for [`live_legacy_record`]: `Ok(None)` when
/// `root/<name>` does not exist — and it stays nonexistent, nothing here ever creates it — and
/// otherwise exactly the verification (and the errors) [`open_private_subdir`] applies to an
/// existing directory, which includes [`verify_private_dir`]'s one transient write: the uid
/// probe file under `root`, unlinked again before this returns (corrected 2026-10-02: this was
/// documented as "read-only", which an existing directory made untrue).
fn peek_private_subdir(root: &Path, name: &str) -> Result<Option<PathBuf>, RegistryError> {
    let dir = root.join(name);
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            verify_private_dir(root, &dir, &meta)?;
            Ok(Some(dir))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(RegistryError::Io { path: dir, source }),
    }
}

/// One attempt at [`open_private_subdir`]. `Ok(None)` means "another process created the
/// directory between our `symlink_metadata` and our `create`" — the caller retries, which
/// re-runs the *verification* branch against whatever that process actually made. Swallowing
/// `AlreadyExists` and returning the path would skip the symlink, mode and owner checks
/// (spec §6.7) on a directory this process did not create, which is precisely the case those
/// checks exist for.
fn open_private_subdir_once(root: &Path, name: &str) -> Result<Option<PathBuf>, RegistryError> {
    let dir = root.join(name);
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            verify_private_dir(root, &dir, &meta)?;
            Ok(Some(dir))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(root).map_err(|source| RegistryError::Io {
                path: root.to_path_buf(),
                source,
            })?;
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => Ok(Some(dir)),
                // Another process won the bootstrap race between our `symlink_metadata` and
                // this `create`. Its directory still has to pass spec §6.7's checks, so we
                // report "retry" rather than returning a path we never verified.
                Err(source) if source.kind() == io::ErrorKind::AlreadyExists => Ok(None),
                Err(source) => Err(RegistryError::Io {
                    path: dir.clone(),
                    source,
                }),
            }
        }
        Err(source) => Err(RegistryError::Io { path: dir, source }),
    }
}

// ---------------------------------------------------------------------------------------
// publish
// ---------------------------------------------------------------------------------------

/// Publishes `record` for its own `record.cwd`, exclusively and atomically (spec §6.3):
/// `daemons/` is created or verified (§6.7); a `<key>.json.tmp.<record.pid>` file is created
/// with `OpenOptions::mode(0o600)` **at create time** (never a `chmod` afterward — jcode's
/// TOCTOU window, cited in gateway-crate.md §6.3, deliberately not reproduced here), written
/// in full, `sync_all`ed, and closed; then [`std::fs::hard_link`] publishes it to
/// `<key>.json` — which fails `EEXIST` atomically on POSIX and **is** the whole mutual
/// exclusion, not merely a step toward it: no lock file to leak, no window in which a caller
/// could observe a partially-written record. `rename` would be wrong here: it silently
/// overwrites, which is exactly the property this function must not have.
///
/// The tmp file is named after `record.pid`, not this call's own `std::process::id()` — see
/// the module doc's answer on a crashed predecessor sharing a pid for why the tmp path is
/// deliberately clobbered rather than refused when something is already there.
///
/// **M1 (review 2026-08-23): the tmp path is unlinked before it is opened, and the open is
/// `create_new`, not `create` + `truncate`.** `OpenOptions::mode()` only applies at creation
/// — reusing an existing inode via `create(true).truncate(true)` keeps *that inode's* mode,
/// so a looser-mode leftover (e.g. `0644`, left by a crashed predecessor that used a plain
/// `fs::write`) published the secret world-readable and, because the read path then refuses
/// its own `LoosePermissions` record (which carries no `raw`), permanently wedged the key.
/// The same call also followed a symlink planted at the tmp path, truncating and overwriting
/// whatever it pointed at while leaving the symlink itself and the target's mode untouched —
/// the read path never follows a symlink ([`fs::symlink_metadata`] in [`discover`]), but the
/// old write path did. `fs::remove_file` unlinks a symlink rather than following it, so
/// removing whatever is at `tmp_path` first — ignoring the error, since "nothing there" is
/// the common case — and then creating fresh with `create_new(true)` guarantees `mode(0o600)`
/// actually applies to the inode this process is about to write the secret into, and that a
/// pre-existing symlink is discarded, never dereferenced.
///
/// This also closes a cross-pid-namespace hazard: two live daemons sharing a
/// `$HEPH_STATE_DIR` can coincidentally hold the same pid (distinct containers, distinct pid
/// namespaces), and after `hard_link` succeeds, `tmp_path` and `<key>.json` name the *same*
/// inode until `remove_file(tmp_path)` runs — so a second process opening that tmp path with
/// the old `create(true).truncate(true)` in that window would truncate the just-published
/// record out from under its owner, even though its own `hard_link` then correctly loses the
/// race and returns `Taken`. `create_new(true)` refuses to open a path that already exists at
/// all, so that second process now fails to even open the tmp path, leaving the published
/// record untouched.
///
/// `Err(RegistryError::Taken)` on a lost race is the intended, expected outcome of two
/// `hephaestus` invocations racing (spec §6.5) — a later task turns this into
/// `EXIT_DAEMON_EXISTS` daemon-side, outside Task 9's scope.
///
/// **S9 (review 2026-08-23): returns the exact bytes written**, not `()`. Byte-exact
/// compare-and-delete ([`remove_if_unchanged`]) needs the caller to hold the exact published
/// bytes; before this, a caller had to re-serialize the record itself and hope it matched —
/// correct only as long as nobody adds a `#[serde(skip_serializing_if)]` or a rename.
pub fn publish(root: &Path, record: &DaemonRecord) -> Result<Vec<u8>, RegistryError> {
    let dir = open_daemons_dir(root)?;
    let final_path = record_path(&dir, &record.cwd);
    let tmp_path = dir.join(format!(
        "{}.json.tmp.{}",
        key_for_cwd(&record.cwd),
        record.pid
    ));

    // M1: unlink whatever is at `tmp_path` first — a leftover regular file from a
    // crashed same-pid predecessor, or a planted symlink — rather than opening it in
    // place. `remove_file` unlinks a symlink itself rather than following it. Absence
    // (`NotFound`) is the common case and is not an error.
    let _ = fs::remove_file(&tmp_path);

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp_path)
        .map_err(|source| RegistryError::Io {
            path: tmp_path.clone(),
            source,
        })?;

    let bytes = serde_json::to_vec(record).expect("DaemonRecord has no fallible Serialize path");
    file.write_all(&bytes).map_err(|source| RegistryError::Io {
        path: tmp_path.clone(),
        source,
    })?;
    file.sync_all().map_err(|source| RegistryError::Io {
        path: tmp_path.clone(),
        source,
    })?;
    drop(file);

    match fs::hard_link(&tmp_path, &final_path) {
        Ok(()) => {
            // Best-effort: the publish already succeeded the instant `hard_link` returned
            // `Ok`. A failure here is harmless litter, never a reason to report the publish
            // itself as failed — see the module doc.
            let _ = fs::remove_file(&tmp_path);
            Ok(bytes)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp_path);
            Err(RegistryError::Taken)
        }
        Err(source) => Err(RegistryError::Io {
            path: final_path,
            source,
        }),
    }
}

// ---------------------------------------------------------------------------------------
// remove_if_unchanged
// ---------------------------------------------------------------------------------------

/// Compare-and-delete (spec §6.3, §6.5): re-reads `<key>.json` for `cwd` and deletes it only
/// if its current bytes are **exactly** `expected` — see the module doc's ruling on why this
/// is byte-exact rather than a semantic `pid`/`started_at` comparison.
///
/// `Ok(())` both when the delete happens and when the file is already gone (idempotent: two
/// racing deleters agreeing an entry should not exist is not a failure). `Err(Changed)` when
/// the bytes differ — the file was replaced by someone else's publish and **must not** be
/// touched.
pub fn remove_if_unchanged(root: &Path, cwd: &str, expected: &[u8]) -> Result<(), RegistryError> {
    let dir = open_daemons_dir(root)?;
    let path = record_path(&dir, cwd);
    let current = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => return Err(RegistryError::Io { path, source }),
    };
    if current != expected {
        return Err(RegistryError::Changed);
    }
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        // Fix 1 (adversarial review 2026-08-25): the read above already treats "gone" as
        // success (the file-never-existed case). The unlink must give the same answer to the
        // same question asked a few instructions later: another deleter can win the race
        // between our `fs::read` above and this `remove_file` -- it read the identical bytes
        // (this is compare-and-delete: two deleters only ever agree because the bytes really
        // were `expected`) and unlinked first. That second unlink losing to `NotFound` is not
        // a different outcome, it is the SAME outcome arriving a few nanoseconds later, and
        // the module doc above (and this function's own doc) already promises `Ok(())` is
        // idempotent for exactly this case. Measured without this arm, two barrier-
        // synchronized threads racing `remove_if_unchanged` against the same published record
        // over 3000 rounds: `Ok=5208 Changed=0 Io(ENOENT)=792` -- 792 of 6000 calls (13%)
        // hard-erred on the case this function's own doc calls success. See
        // `remove_if_unchanged_is_idempotent_under_concurrent_deleters` below for the barrier-
        // synchronized proof, and `gateway-crate-plan.md`'s Fix 1 amendment for the full
        // measurement. Symmetric with the `open_daemons_dir` EEXIST fix in `1be914c`: that one
        // absorbed the identical benign race one level up, on `daemons/` itself.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(RegistryError::Io { path, source }),
    }
}

// ---------------------------------------------------------------------------------------
// discover
// ---------------------------------------------------------------------------------------

/// Looks up whatever entry (if any) exists for `cwd` (already canonicalized by the caller)
/// and `db`, and classifies it per spec §6.4. Every filesystem and permission check runs
/// before any interpretation of the bytes as a record — a `daemons/` that fails §6.7's
/// verification, or a record file with looser-than-`0600` permissions, is `Err` before this
/// function ever asks "is this mine," because a file someone else could have written is a
/// file someone else may have written (§6.7), regardless of what it claims to be. See the
/// module doc for the `NotARegularFile`/`Corrupt` ruling on unreadable garbage.
///
/// **The classification, once the record decodes** (amended 2026-10-02, state-dir.md §3.3):
///
/// 1. `record.cwd != cwd` — not our folder at all (a file planted by hand, or a key-hash
///    collision): [`Discovery::Foreign`], and **never probed**. `probe` sends the record's own
///    secret to its endpoint, and nothing says that endpoint is a daemon of ours.
/// 2. Otherwise the record names OUR folder, so its endpoint is probed — the same auth-gated
///    probe whatever its `db`. A failed probe is [`Discovery::Stale`], a dead daemon's leftover
///    the caller may remove, **on the caller's database or on another**. A successful one is
///    [`Discovery::Live`] when `record.db == db`, and [`Discovery::Foreign`] when it is not:
///    this folder's own daemon, alive, on a second database, which nothing may be started
///    beside (spec §6.5).
///
/// **Why the probe comes before the `db` comparison.** It used to come after: any `db`
/// mismatch was `Foreign` without a probe, and `Foreign` is never overwritten, so a DEAD
/// daemon's record for this folder on another database blocked every start until something
/// else removed it. Found by hand on 2026-10-02: a default `gui` daemon was stopped with a
/// signal, which leaves its record behind, and the next `gui --db ./hephaestus.db` — the very
/// command state-dir.md §6's notice recommends — was refused with "stop pid N first" about a
/// pid that was already dead. It failed both ways round (a dead default daemon blocked
/// `--db ./hephaestus.db`, and a dead `--db` daemon blocked the default).
pub fn discover(root: &Path, cwd: &str, db: &str) -> Result<Discovery, RegistryError> {
    let dir = open_daemons_dir(root)?;
    let path = record_path(&dir, cwd);

    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Discovery::Absent),
        Err(source) => return Err(RegistryError::Io { path, source }),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(RegistryError::NotARegularFile { path });
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(RegistryError::LoosePermissions { path, mode });
    }

    // The third member of this file's benign-ENOENT family, and the one that closes it
    // (adversarial review 2026-08-25; the other two were `open_daemons_dir`'s EEXIST bootstrap
    // race and `remove_if_unchanged`'s unlink). A legitimate concurrent `remove_if_unchanged`
    // can land between the `symlink_metadata` above and this `read`. The metadata call already
    // answers that window with `Discovery::Absent`; this one used to answer it with a hard
    // `Io { NotFound }`, which `cli`'s `discover_or_start` treats as fatal -- so a second
    // client tidying a stale entry could turn a first client's ordinary discovery into
    // `hephaestus gui: exit 1`. An entry that is gone by the time we read it IS absent.
    let raw = match fs::read(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Discovery::Absent),
        Err(source) => {
            return Err(RegistryError::Io {
                path: path.clone(),
                source,
            });
        }
    };
    let record: DaemonRecord = match serde_json::from_slice(&raw) {
        Ok(record) => record,
        Err(_) => return Err(RegistryError::Corrupt { path, raw }),
    };

    // Not our folder: never probed (see this function's doc). `cwd` first, the probe last, as
    // `live_legacy_record` does: a record that is not ours never receives its own secret.
    if record.cwd != cwd {
        return Ok(Discovery::Foreign(record));
    }

    // Our folder, so the probe runs whatever the record's `db` says — once, so a fake server
    // that answers exactly one connection (the tests') sees exactly one.
    match (probe(&record), record.db == db) {
        (true, true) => Ok(Discovery::Live(record)),
        // Alive, on another database: this folder's own daemon, which a second one must not be
        // started beside. The only `db` mismatch that is `Foreign`.
        (true, false) => Ok(Discovery::Foreign(record)),
        // Dead, on any database: a leftover for the caller to compare-and-delete.
        (false, _) => Ok(Discovery::Stale { record, raw }),
    }
}

// ---------------------------------------------------------------------------------------
// live_legacy_record — the transitional guard (state-dir.md §3.4)
// ---------------------------------------------------------------------------------------

/// **The transitional guard (state-dir.md §3.4): is a daemon from a build before state-dir.md
/// still live, registered under the OLD key ([`legacy_key_for_cwd`]), for this very `cwd` and
/// serving this very `db`?** `cli`'s `run_serve_ws` calls this before `Listener::bind`, because
/// this build never looks at the old name any other way: an old daemon still serving
/// `./hephaestus.db` — the very file the legacy notice (state-dir.md §6) tells a user to name
/// with `--db` — would otherwise leave a new-key daemon free to open the same file, two writers
/// on one database.
///
/// `Some(record)` only when ALL of these hold: `daemons/<legacy key>.json` exists and passes
/// [`discover`]'s own file checks (a regular file, never a symlink, no group or other bit); it
/// decodes as a [`DaemonRecord`]; `record.cwd == cwd` and `record.db == db`; and its `/healthz`
/// probe answers. **Every other outcome is `Ok(None)`**: no file; a record naming another
/// `cwd` (the old key's collision) or another `db` (the old daemon's file is not the one about
/// to be opened, so there is no hazard) — neither is ever probed, so no secret is sent to a
/// record that is not ours; a stale probe; bytes that do not decode; a file that fails the file
/// checks or cannot be read at all (a legacy name too long for the filesystem included, which
/// no old build could ever have published). A record this build cannot trust as a record
/// cannot prove a live daemon, and inert litter must not wedge a start it has nothing to do
/// with — which is why these answer `None` where [`discover`] answers `Err`.
///
/// **Leaves nothing behind, but is not read-only** (corrected 2026-10-02: this paragraph said
/// "read-only" and "nothing is created", and the removal trigger said the cost was "one
/// `stat`"; neither held once `daemons/` existed). A missing `daemons/` is `Ok(None)` and stays
/// missing: one `stat`, nothing written. When `daemons/` exists, verifying it — the same §6.7
/// check [`discover`] applies — ends by learning this process's uid, which creates and unlinks
/// a `.uid-probe.<pid>` file directly under the state root (`current_uid`): a write, gone
/// again before this returns. Nothing else is created, moved or removed: no record, no
/// directory. So the cost per daemon start is one `stat` while `daemons/` does not exist yet,
/// and otherwise that probe file's create-and-unlink, a `stat` of the one legacy name and, if
/// it exists, a read and a decode of it, plus one `/healthz` probe only for a record that is
/// ours (same `cwd` and `db`).
///
/// The one `Err` is an existing `daemons/` that fails the same §6.7 verification [`discover`]
/// applies (or an I/O error writing that probe file): `run_serve_ws` prints it and exits, and
/// `Listener::bind` would have refused that directory a moment later anyway.
///
/// **Transitional**, with [`legacy_key_for_cwd`]'s removal trigger (state-dir.md §3.4).
pub fn live_legacy_record(
    root: &Path,
    cwd: &str,
    db: &str,
) -> Result<Option<DaemonRecord>, RegistryError> {
    let Some(dir) = peek_private_subdir(root, "daemons")? else {
        return Ok(None);
    };
    let path = dir.join(format!("{}.json", legacy_key_for_cwd(cwd)));
    let Some(record) = read_legacy_record(&path) else {
        return Ok(None);
    };
    // `cwd` and `db` first, the probe last: `probe` sends the record's own secret to its
    // endpoint, which `discover` never does for a record that is not ours either.
    if record.cwd == cwd && record.db == db && probe(&record) {
        Ok(Some(record))
    } else {
        Ok(None)
    }
}

/// The legacy record at `path`, or `None` for anything that is not a trustworthy, decodable
/// one: [`discover`]'s own file checks (`symlink_metadata`: a regular file, never a symlink; no
/// group or other bit — spec §6.7), then a read, then a decode. Every failure, an I/O error
/// included, is `None` — see [`live_legacy_record`] for why this does not return `Err`.
fn read_legacy_record(path: &Path) -> Option<DaemonRecord> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return None;
    }
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

// ---------------------------------------------------------------------------------------
// probe (spec §6.4 — connect-and-probe, never a PID check)
// ---------------------------------------------------------------------------------------

/// Sanity cap on a `/healthz` response: the body is two short strings, so anything past a few
/// KiB is not our daemon answering honestly. Not `pub` (Global Constraint 8 only requires
/// provenance on `pub const`s in `config.rs`) — an internal safety bound, not a tunable — but
/// it gets one anyway (S13, review 2026-08-23): compliant with Constraint 8's letter without
/// one is still a number invented without a stated reason, and this module is exactly the
/// kind of file the constraint exists to keep honest.
///
/// PROVENANCE: [`HealthBody`]'s own shape (spec §6.4) is `product` (the fixed literal
/// `"hephaestus"`) plus `cwd` (a filesystem path), so a genuine response is at most a few
/// hundred bytes even for an unusually long project path. `8 * 1024` mirrors this crate's own
/// `MAX_HEAD_BYTES` sibling bound (`crates/gateway/src/config.rs`) rather than inventing a new
/// order of magnitude for the same kind of decision.
const PROBE_RESPONSE_CAP: usize = 8 * 1024;

/// The fixed `product` literal a genuine `/healthz` response carries (spec §6.4) — the single
/// source of truth for the string `"hephaestus"` on the wire (J5/S1, review 2026-08-24).
/// `pub(crate)` so `lib.rs`'s `serve_health` (which writes it) and `client.rs`'s `probe`
/// (which, via this module, reads it) never carry their own copy: before this pass, both did,
/// and the reviewer proved the drift is not hypothetical — renaming this constant and its own
/// three test fixtures below, plus `lib.rs`'s reader, left every test green while `client.rs`'s
/// then-independent copy silently kept comparing the old value.
pub(crate) const HEALTHZ_PRODUCT: &str = "hephaestus";

/// spec §6.4's liveness probe: `GET /healthz` with `record`'s own secret as `Authorization:
/// Bearer`, plain HTTP, no upgrade, bounded end-to-end by `PROBE_TIMEOUT` from the first
/// connect attempt through the last byte read.
///
/// > **Ruling: liveness is connect-and-probe, never a PID check** (spec §6.4). `kill(pid, 0)`
/// > needs `libc`; `/proc` is Linux-only; neither answers the question — a recycled PID reads
/// > as alive, a live PID on a wedged process reads as healthy.
///
/// Every failure mode — an unparsable `endpoint`, a malformed stored `secret`, connection
/// refused, a timeout at any stage, a non-200, a body that does not decode, a `product` or
/// `cwd` mismatch — collapses to `false`: `discover` cannot distinguish "wrong process" from
/// "no process" and does not need to (spec §6.4: "anything else ... is Stale").
///
/// `pub(crate)` (J5/S1, review 2026-08-24) so `client::probe` (`client.rs`) can call this
/// directly instead of carrying its own ~120-line reimplementation of the same `GET /healthz`
/// wire contract, `Content-Length` early-stop included — `client.rs` is `cli`'s only other
/// caller of this exact check, and it now IS this function, not a copy of it.
pub(crate) fn probe(record: &DaemonRecord) -> bool {
    let deadline = Instant::now() + PROBE_TIMEOUT;

    let Some(addr) = parse_endpoint(&record.endpoint) else {
        return false; // garbage `endpoint`: refused before any syscall, never a hang.
    };
    let Some(secret) = Secret::from_registry_hex(&record.secret) else {
        return false; // garbage `secret`: same treatment, and never sent on the wire.
    };

    let connect_budget = deadline.saturating_duration_since(Instant::now());
    if connect_budget.is_zero() {
        return false;
    }
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, connect_budget) else {
        return false; // refused, unreachable, or the connect itself timed out.
    };

    let request = format!(
        "GET /healthz HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
        secret.to_registry_hex(),
    );
    // S7 (review 2026-08-23): the remaining budget to `deadline`, not a fresh `PROBE_TIMEOUT`
    // — the doc above promises end-to-end bounding "from the first connect attempt through
    // the last byte read". Re-applying the full constant here let connect and write each cost
    // up to a full `PROBE_TIMEOUT`, doubling the worst case.
    let write_budget = deadline.saturating_duration_since(Instant::now());
    if write_budget.is_zero() {
        return false;
    }
    if stream.set_write_timeout(Some(write_budget)).is_err() {
        return false;
    }
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }

    let Ok(response) = read_bounded(&mut stream, deadline) else {
        return false;
    };

    let Some(header_end) = find_header_end(&response) else {
        return false;
    };
    let Ok(head) = std::str::from_utf8(&response[..header_end]) else {
        return false;
    };
    let Some(status_line) = head.lines().next() else {
        return false;
    };
    if !status_line.starts_with("HTTP/1.1 200") && !status_line.starts_with("HTTP/1.0 200") {
        return false;
    }

    let body = &response[header_end..];
    let Ok(health) = serde_json::from_slice::<HealthBody>(body) else {
        return false;
    };
    health.product == HEALTHZ_PRODUCT && health.cwd == record.cwd
}

/// `record.endpoint` is always minted as `ws://127.0.0.1:PORT` (spec §6.2), but this module
/// never trusts that on a value it only ever reads back off disk: strips the fixed `ws://`
/// prefix and parses the remainder with `str::parse::<SocketAddr>`, std's own parser — no
/// `url` crate (Global Constraint 9). Anything else — a missing prefix, a hostname instead of
/// an IP, trailing garbage, an empty remainder — is `None`, which `probe` treats as an
/// immediate refusal rather than a connection attempt.
fn parse_endpoint(endpoint: &str) -> Option<SocketAddr> {
    endpoint.strip_prefix("ws://")?.parse().ok()
}

/// Reads `stream` until a complete `Content-Length`-bounded response has arrived, EOF, a byte
/// cap, or `deadline`, whichever comes first — never a bare `PROBE_TIMEOUT` re-applied per
/// syscall, which would let a peer that dribbles one byte just under the timeout on every read
/// extend the total wait far past `PROBE_TIMEOUT`. Any timeout, cap breach, or I/O error is
/// `Err`, and `probe` treats every `Err` as a refusal.
///
/// **S6 (review 2026-08-23): stops as soon as `Content-Length` bytes have arrived, rather
/// than always waiting for EOF.** `http.rs`'s `write_200`/`write_200_head` emit
/// `Content-Length` but no `Connection: close` (unlike the crate's error responses, which all
/// do) — so a `/healthz` responder that writes a complete `200` and then legitimately keeps
/// the socket open (no `Connection: close`, no hangup) previously made every probe burn the
/// full `PROBE_TIMEOUT` and report `Stale`, wedging an otherwise-live daemon as permanently
/// undiscoverable. Fixed here, in the reader, rather than by changing `write_200` to always
/// close — that makes `probe` correct regardless of what the HTTP-serving side ever does.
/// When no valid `Content-Length` is present this falls back to the original EOF/cap/deadline
/// behavior unchanged.
fn read_bounded(stream: &mut TcpStream, deadline: Instant) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "probe deadline exceeded",
            ));
        }
        stream.set_read_timeout(Some(remaining))?;
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(buf),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > PROBE_RESPONSE_CAP {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "probe response too large",
                    ));
                }
                if let Some(header_end) = find_header_end(&buf)
                    && let Some(len) = parse_content_length(&buf[..header_end])
                {
                    let total = header_end.saturating_add(len);
                    if buf.len() >= total {
                        buf.truncate(total);
                        return Ok(buf);
                    }
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// The `Content-Length` header's value, read case-insensitively out of `head` (the response
/// bytes up to and including the blank line [`find_header_end`] located) — `None` if absent,
/// not valid UTF-8, or not a plain decimal integer, in which case [`read_bounded`] falls back
/// to its original EOF/cap/deadline behavior. The status line and the trailing blank line
/// have no `:` and are skipped rather than aborting the scan.
fn parse_content_length(head: &[u8]) -> Option<usize> {
    let head = std::str::from_utf8(head).ok()?;
    for line in head.split("\r\n") {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            return value.trim().parse().ok();
        }
    }
    None
}

/// Byte offset immediately after the blank line separating an HTTP response's headers from
/// its body (`\r\n\r\n`), or `None` if `response` does not contain one — e.g. because the
/// deadline cut off a slow reply before the terminator arrived.
fn find_header_end(response: &[u8]) -> Option<usize> {
    response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};

    // -----------------------------------------------------------------------------------
    // TempRoot — hand-rolled, since `tempfile` is not in this crate's EXTERNAL allowlist
    // (scripts/check_boundaries.py checks dev-dependencies too, not only shipped ones).
    // -----------------------------------------------------------------------------------

    /// A unique subdirectory of `std::env::temp_dir()`, removed recursively on drop even if
    /// the test panics. Every test below uses one of these as its `root` — never the real
    /// `$HEPH_STATE_DIR` — which is this task's Done criterion.
    struct TempRoot {
        path: PathBuf,
    }

    impl TempRoot {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "hephaestus-gateway-registry-test-{}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("creating a fresh temp test root must succeed");
            TempRoot { path }
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn sample_record(cwd: &str, db: &str, endpoint: &str) -> DaemonRecord {
        DaemonRecord {
            cwd: cwd.to_string(),
            db: db.to_string(),
            endpoint: endpoint.to_string(),
            secret: Secret::mint()
                .expect("reading /dev/urandom must succeed on a Unix test host")
                .to_registry_hex(),
            pid: 4242,
            started_at: 1_700_000_000,
            protocol_version: 3,
            schema_version: 1,
            server_version: "0.0.0-test".to_string(),
        }
    }

    /// An endpoint pointing at a port nothing is listening on: bind an ephemeral listener,
    /// read back its port, then drop the listener immediately — the closed-port probe
    /// technique Constraint 15 calls for instead of a sleep.
    fn closed_port_endpoint() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let addr = listener
            .local_addr()
            .expect("a bound listener has a local address");
        drop(listener);
        format!("ws://{addr}")
    }

    /// Spawns a real listener that accepts exactly one connection, reads whatever the client
    /// sends (bounded by its own read timeout — never a sleep), and answers with a `200` plus
    /// `body` as the JSON response — the "answered case" probe technique Constraint 15 calls
    /// for. Returns the endpoint to publish and a join handle the test waits on, which is
    /// itself a bounded blocking operation (the thread always finishes, whether or not a
    /// client ever connects, once *its own* accept/read/write complete or time out).
    fn spawn_fake_healthz_server(body: String) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let addr = listener
            .local_addr()
            .expect("a bound listener has a local address");
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (format!("ws://{addr}"), handle)
    }

    /// Like [`spawn_fake_healthz_server`], but after writing a complete `200` (with an
    /// accurate `Content-Length`) it does **not** close the socket — S6 (review 2026-08-23):
    /// a legitimate peer that never sends `Connection: close` and never hangs up. Before the
    /// `read_bounded` fix, `probe` waited for EOF and so never returned before
    /// `PROBE_TIMEOUT`. The second read here is itself deadline-bounded (never a sleep,
    /// Constraint 15) purely as a safety net so the thread cannot hang the suite even if the
    /// fix under test regresses; in the passing case it unblocks almost immediately, because
    /// the client (the probe under test) drops its connection the instant `probe` returns.
    fn spawn_fake_healthz_server_that_holds_the_socket_open(
        body: String,
    ) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
        let addr = listener
            .local_addr()
            .expect("a bound listener has a local address");
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                // Deliberately no `Connection: close` and no shutdown/drop here — this is
                // the trap S6 found. Hold the socket open behind a bounded second read
                // instead of an unbounded one.
                let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT * 5));
                let mut sink = [0u8; 64];
                let _ = stream.read(&mut sink);
            }
        });
        (format!("ws://{addr}"), handle)
    }

    /// Writes `bytes` at `path` as a private (`0600`) regular file — what [`discover`]'s own
    /// file checks accept — without going through [`publish`], so a test can plant a record at
    /// ANY name: the old key's, or another cwd's key.
    fn write_private_file(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).expect("planting a test file must succeed");
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .expect("setting 0600 on a test file must succeed");
    }

    /// Plants `record` where a build from before state-dir.md would have registered it:
    /// `daemons/<legacy_key_for_cwd(record.cwd)>.json`, `0600`. Returns that path.
    fn plant_legacy_record(root: &Path, record: &DaemonRecord) -> PathBuf {
        let dir = open_daemons_dir(root).expect("daemons/ must open");
        let path = dir.join(format!("{}.json", legacy_key_for_cwd(&record.cwd)));
        write_private_file(
            &path,
            &serde_json::to_vec(record).expect("a record serializes"),
        );
        path
    }

    /// A bound listener that nothing ever `accept`s from, for a record to name as its endpoint,
    /// so a test can prove a code path did NOT probe: a loopback connect completes in the
    /// kernel without an `accept`, so a probe that happened is still sitting in the backlog
    /// afterwards — no thread, no sleep (Global Constraint 15).
    struct WatchedEndpoint {
        listener: std::net::TcpListener,
    }

    impl WatchedEndpoint {
        fn new() -> Self {
            let listener =
                std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port");
            WatchedEndpoint { listener }
        }

        fn endpoint(&self) -> String {
            let addr = self
                .listener
                .local_addr()
                .expect("a bound listener has a local address");
            format!("ws://{addr}")
        }

        /// Whether anything has connected to this listener since it was created.
        fn was_probed(&self) -> bool {
            self.listener
                .set_nonblocking(true)
                .expect("a listener can be made non-blocking");
            self.listener.accept().is_ok()
        }
    }

    // -----------------------------------------------------------------------------------
    // The folder key (state-dir.md §2) — a persisted format. Every expected value in these
    // tests is asserted LITERALLY (§2.3); a failing one means the implementation is wrong.
    // Never edit an expected value to make one pass: that re-keys every user's state
    // (claude-code `CHANGELOG.md:2478`).
    // -----------------------------------------------------------------------------------

    #[test]
    fn fnv1a_64_matches_the_published_vectors() {
        assert_eq!(format!("{:016x}", fnv1a_64(b"")), "cbf29ce484222325");
        assert_eq!(format!("{:016x}", fnv1a_64(b"a")), "af63dc4c8601ec8c");
        assert_eq!(format!("{:016x}", fnv1a_64(b"foobar")), "85944171f73967e8");
    }

    #[test]
    fn key_for_cwd_golden_vectors() {
        assert_eq!(
            key_for_cwd("/Users/alice/src/hephaestus"),
            "-Users-alice-src-hephaestus-c40097763442795b"
        );
        assert_eq!(key_for_cwd("/x/a-b"), "-x-a-b-653e4800a015f39d");
        assert_eq!(key_for_cwd("/x/a/b"), "-x-a-b-65373800a00fb9bf");
        assert_eq!(key_for_cwd("/"), "--af63a24c860189fe");

        // `L`, built exactly as §2.3 writes it: 165 bytes, so the slug is cut to the last 96
        // bytes of the flattened path.
        let l = format!(
            "/home/alice/{}/app",
            (0..15)
                .map(|i| format!("segment{i:02}"))
                .collect::<Vec<_>>()
                .join("/")
        );
        assert_eq!(l.len(), 165);
        assert_eq!(
            key_for_cwd(&l),
            "05-segment06-segment07-segment08-segment09-segment10-segment11-segment12-segment13-segment14-app-9c4a997430985a3e"
        );

        // `C`, built exactly as §2.3 writes it: 135 bytes. The 96-byte cut lands inside a
        // 3-byte character and moves forward one byte, so the slug is 95 bytes.
        let c = format!("/Users/alice/{}/x", "项目".repeat(20));
        assert_eq!(c.len(), 135);
        let key_c = key_for_cwd(&c);
        assert_eq!(key_c, format!("目{}-x-2fb7647520d5f8c9", "项目".repeat(15)));
        assert_eq!(
            key_c.len() - 17,
            95,
            "the slug is 95 bytes, the hash suffix 17"
        );

        // A 4096-byte path fills a key: 96 + 17 = 113 bytes, and the longest name derived from
        // it, `<key>.json.tmp.<pid>` with a 7-digit pid, is 130 — under eCryptfs's 143.
        let longest = key_for_cwd(&format!("/{}", "a".repeat(4095)));
        assert_eq!(longest.len(), 113);
        let derived = longest.len() + ".json.tmp.".len() + 7;
        assert_eq!(derived, 130);
        assert!(
            derived <= 143,
            "{derived} bytes exceeds eCryptfs's 143-byte name limit"
        );
    }

    #[test]
    fn key_for_cwd_separates_paths_the_old_key_flattened_together() {
        let hyphen = "/x/a-b";
        let slash = "/x/a/b";
        // The old key could not tell them apart ...
        assert_eq!(legacy_key_for_cwd(hyphen), "-x-a-b");
        assert_eq!(legacy_key_for_cwd(slash), "-x-a-b");
        // ... the new one keeps the same readable slug and separates them by the hash.
        assert_ne!(key_for_cwd(hyphen), key_for_cwd(slash));
        assert!(key_for_cwd(hyphen).starts_with("-x-a-b-"));
        assert!(key_for_cwd(slash).starts_with("-x-a-b-"));
    }

    #[test]
    fn key_for_cwd_is_bounded_for_any_input() {
        // The empty path, a bare separator, and about 4 KiB of ASCII, of 2-, 3- and 4-byte
        // characters, and of separators. The last three characters-then-`x` shapes put one
        // ASCII byte after the characters, so the 96-byte cut lands INSIDE a character.
        let inputs = [
            String::new(),
            "/".to_string(),
            format!("/{}", "a".repeat(4095)),
            format!("/{}", "é".repeat(2047)),
            format!("/{}", "项".repeat(1365)),
            format!("/{}", "😀".repeat(1023)),
            "/".repeat(4096),
            format!("/{}x", "é".repeat(2000)),
            format!("/{}x", "项".repeat(1300)),
            format!("/{}x", "😀".repeat(1000)),
        ];
        for input in &inputs {
            let key = key_for_cwd(input);
            // `<slug>-<16 hex>`: the last 17 bytes are ASCII, so this split cannot panic.
            let (slug, tail) = key.split_at(key.len() - 17);
            let ctx = format!("input of {} bytes, key {key:?}", input.len());

            assert!(key.len() <= KEY_SLUG_MAX_BYTES + 17, "{ctx}");
            assert!(slug.len() <= KEY_SLUG_MAX_BYTES, "{ctx}");
            assert!(key.len() + ".json.tmp.".len() + 7 <= 143, "{ctx}");
            assert!(!key.contains('/'), "{ctx}");

            assert!(tail.starts_with('-'), "{ctx}");
            let hash = &tail[1..];
            assert_eq!(
                hash,
                format!("{:016x}", fnv1a_64(input.as_bytes())),
                "{ctx}"
            );
            let is_lower_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
            assert!(hash.bytes().all(is_lower_hex), "{ctx}");

            // The slug is the TAIL of the flattened path: whole when it fits, otherwise cut
            // at 96 bytes with the cut moved forward by at most one character's worth (3).
            let flat = input.replace('/', "-");
            assert!(flat.ends_with(slug), "{ctx}");
            if flat.len() > KEY_SLUG_MAX_BYTES {
                assert!(slug.len() >= KEY_SLUG_MAX_BYTES - 3, "{ctx}");
            } else {
                assert_eq!(slug, flat, "{ctx}");
            }
        }

        // And the cut really does move FORWARD, by exactly the rest of the character it landed
        // in: one ASCII byte after the characters puts it 1 byte into a 2-, 3- or 4-byte
        // character, so the slug loses 1, 2 or 3 bytes below the cap.
        for (ch, slug_len) in [("é", 95), ("项", 94), ("😀", 93)] {
            let key = key_for_cwd(&format!("/{}x", ch.repeat(1000)));
            assert_eq!(key.len() - 17, slug_len, "{ch}");
        }
    }

    #[test]
    fn project_dir_is_projects_slash_key() {
        // Pure, against a literal: `/state` does not exist and is not touched.
        assert_eq!(
            project_dir(Path::new("/state"), "/Users/alice/src/hephaestus"),
            PathBuf::from("/state/projects/-Users-alice-src-hephaestus-c40097763442795b")
        );
    }

    // -----------------------------------------------------------------------------------
    // publish / discover — the round trip, and the closed-port Stale case
    // -----------------------------------------------------------------------------------

    #[test]
    fn discover_against_a_closed_port_returns_stale_with_every_field_intact() {
        let root = TempRoot::new();
        let record = sample_record("/proj/a", "/proj/a/heph.db", &closed_port_endpoint());
        // S9 (review 2026-08-23): capture `publish`'s own return value rather than
        // re-serializing the record a second time — that is the whole point of the fix.
        let expected_bytes =
            publish(&root.path, &record).expect("first publish for a fresh key must succeed");

        match discover(&root.path, &record.cwd, &record.db).expect("discover must not error") {
            Discovery::Stale { record: got, raw } => {
                assert_eq!(
                    got, record,
                    "every field must round-trip through publish+discover"
                );
                assert_eq!(
                    raw, expected_bytes,
                    "raw bytes must be exactly what publish wrote"
                );
            }
            other => panic!("expected Stale against a closed port, got {other:?}"),
        }
    }

    #[test]
    fn publish_returns_the_exact_bytes_it_wrote() {
        // S9 (review 2026-08-23): `publish` used to return `Result<(), _>`, forcing a
        // byte-exact caller (e.g. a shutdown path's compare-and-delete) to re-serialize the
        // record itself and hope it matched what actually landed on disk — correct only
        // until someone adds a `#[serde(skip_serializing_if)]` or a rename. It now returns
        // the exact bytes it wrote.
        let root = TempRoot::new();
        let record = sample_record("/proj/s9", "/proj/s9/heph.db", &closed_port_endpoint());

        let returned = publish(&root.path, &record).expect("publish must succeed");

        let path = root
            .path
            .join("daemons")
            .join(format!("{}.json", key_for_cwd(&record.cwd)));
        let on_disk = fs::read(&path).unwrap();
        assert_eq!(
            returned, on_disk,
            "publish's return value must be byte-identical to what it actually wrote"
        );
        assert_eq!(
            returned,
            serde_json::to_vec(&record).unwrap(),
            "and that must be the canonical serialization of the published record"
        );
    }

    /// Spec §6.7's bootstrap path, raced. Found by plan Task 15's own two-process test
    /// (2026-08-25): two `hephaestus gui` invocations against a state directory with no
    /// `daemons/` yet both saw `NotFound`, both called `DirBuilder::create`, and the loser
    /// died with `File exists (os error 17)` — on the very first run of a fresh install.
    ///
    /// A `Barrier` rather than a sleep (Global Constraint 15): every thread is released into
    /// `discover` at the same instant, which is what makes the collision reliable instead of
    /// merely likely. Before the fix this failed on essentially every run; the mutation that
    /// proves it still bites is to replace `open_private_subdir`'s two-attempt loop (the one
    /// body behind `daemons/` and `projects/`) with a single
    /// `open_private_subdir_once(root, name)?.expect(..)`.
    #[test]
    fn concurrent_bootstrap_of_a_missing_daemons_dir_does_not_lose_the_create_race() {
        let root = TempRoot::new();
        // Deliberately NOT pre-creating `root/daemons` — the race under test is the one where
        // it does not exist yet, which is exactly what a test that pre-creates it cannot see.
        const RACERS: usize = 8;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(RACERS));
        let results: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..RACERS)
                .map(|i| {
                    let barrier = std::sync::Arc::clone(&barrier);
                    let root = root.path.clone();
                    scope.spawn(move || {
                        barrier.wait();
                        discover(
                            &root,
                            &format!("/racer/{i}"),
                            &format!("/racer/{i}/heph.db"),
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("no racer thread may panic"))
                .collect()
        });

        for (i, result) in results.iter().enumerate() {
            assert!(
                matches!(result, Ok(Discovery::Absent)),
                "racer {i} must see an empty registry, not a bootstrap error; got {result:?}"
            );
        }

        let meta = fs::symlink_metadata(root.path.join("daemons"))
            .expect("the raced-for directory must exist afterward");
        assert!(meta.is_dir(), "the raced-for path must be a directory");
        assert_eq!(
            meta.permissions().mode() & 0o777,
            0o700,
            "whichever racer won must still have created it at 0700"
        );
    }

    /// The third member of this file's benign-ENOENT family (adversarial review 2026-08-25).
    /// `discover` reads the record in two steps — `symlink_metadata`, then `fs::read` — and a
    /// legitimate concurrent `remove_if_unchanged` can land between them. The metadata step
    /// always answered that window with `Absent`; the read step used to answer it with a hard
    /// `Io { NotFound }`, and `cli`'s `discover_or_start` maps any registry error to a fatal
    /// exit. So one client tidying a stale entry could make another client's ordinary
    /// discovery fail outright.
    ///
    /// Rounds, not a single shot, for the same reason the sibling race tests use them: the
    /// window is a few microseconds wide and a single attempt hits it only sometimes.
    #[test]
    fn discover_never_reports_io_not_found_when_a_racing_deleter_removes_the_entry() {
        const ROUNDS: usize = 40;
        const READERS: usize = 6;
        let root = TempRoot::new();
        let cwd = "/racy/project";
        let db = "/racy/project/heph.db";

        for round in 0..ROUNDS {
            let record = sample_record(cwd, db, "ws://127.0.0.1:9");
            let raw = publish(&root.path, &record).expect("publish must succeed");

            // One deleter, several readers, all released together.
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(READERS + 1));
            let outcomes: Vec<_> = std::thread::scope(|scope| {
                let deleter = {
                    let barrier = std::sync::Arc::clone(&barrier);
                    let root = root.path.clone();
                    let raw = raw.clone();
                    scope.spawn(move || {
                        barrier.wait();
                        remove_if_unchanged(&root, cwd, &raw)
                    })
                };
                let readers: Vec<_> = (0..READERS)
                    .map(|_| {
                        let barrier = std::sync::Arc::clone(&barrier);
                        let root = root.path.clone();
                        scope.spawn(move || {
                            barrier.wait();
                            discover(&root, cwd, db)
                        })
                    })
                    .collect();
                deleter.join().expect("deleter must not panic").expect(
                    "the deleter holds the exact published bytes, so its delete must succeed",
                );
                readers
                    .into_iter()
                    .map(|h| h.join().expect("no reader may panic"))
                    .collect()
            });

            for (i, outcome) in outcomes.iter().enumerate() {
                assert!(
                    outcome.is_ok(),
                    "round {round}, reader {i}: an entry deleted out from under a read is \
                     absent, not an error; got {outcome:?}"
                );
            }
        }
    }

    #[test]
    fn discover_of_an_unpublished_key_is_absent() {
        let root = TempRoot::new();
        assert_eq!(
            discover(&root.path, "/nobody/here", "/nobody/here/heph.db").unwrap(),
            Discovery::Absent
        );
    }

    #[test]
    fn open_daemons_dir_verify_branch_succeeds_on_a_directory_this_process_created() {
        // M2 (review 2026-08-23): the old `current_uid()` read `$HOME`'s owner, which is
        // wrong whenever `HOME` is unset or points somewhere this process does not own — a
        // container with `HOME=/root`, a `cron`/`env -i` invocation, or any service manager
        // that never sets it. Proven by running this crate's test binary with a hostile
        // `HOME`:
        //   HOME=<real>   -> 30 passed
        //   HOME=/usr     -> 12 passed, 18 failed (WrongOwner { owner_uid: <ours>, current_uid: 0 })
        //   HOME unset    -> 12 passed, 18 failed
        // — the daemon refusing a `daemons/` directory it created itself, at 0700, owned by
        // its own uid. The fixed `current_uid` derives the uid from a probe file created
        // directly under `root`, so it must succeed here regardless of `HOME` — this test
        // does not touch `HOME` at all to prove it, which is the point: the verify branch no
        // longer depends on it in any way.
        let root = TempRoot::new();

        // First call takes the CREATE branch (`daemons/` does not exist yet).
        open_daemons_dir(&root.path).expect("create branch must succeed");
        // Second call takes the VERIFY branch on a directory this same process just
        // created — exactly the call that used to hard-fail under a hostile `HOME`.
        open_daemons_dir(&root.path).expect(
            "verify branch must succeed on a directory this process created and owns, \
             regardless of $HOME",
        );

        // And a full publish/discover round trip through the verify branch, since that is
        // the path every real second-and-later daemon invocation takes.
        let record = sample_record(
            "/proj/uid-verify",
            "/proj/uid-verify/heph.db",
            &closed_port_endpoint(),
        );
        publish(&root.path, &record).expect("publish must succeed through the verify branch");
        assert!(matches!(
            discover(&root.path, &record.cwd, &record.db).unwrap(),
            Discovery::Stale { .. }
        ));
    }

    #[test]
    fn publish_creates_daemons_directory_at_mode_0700() {
        let root = TempRoot::new();
        let record = sample_record("/proj/a", "/proj/a/heph.db", &closed_port_endpoint());
        publish(&root.path, &record).unwrap();

        let mode = fs::metadata(root.path.join("daemons"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn publish_creates_the_record_at_mode_0600() {
        let root = TempRoot::new();
        let record = sample_record("/proj/a", "/proj/a/heph.db", &closed_port_endpoint());
        publish(&root.path, &record).unwrap();

        let path = root
            .path
            .join("daemons")
            .join(format!("{}.json", key_for_cwd(&record.cwd)));
        let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn publish_cleans_up_its_own_tmp_file_on_success() {
        let root = TempRoot::new();
        let record = sample_record("/proj/a", "/proj/a/heph.db", &closed_port_endpoint());
        publish(&root.path, &record).unwrap();

        let tmp = root.path.join("daemons").join(format!(
            "{}.json.tmp.{}",
            key_for_cwd(&record.cwd),
            record.pid
        ));
        assert!(
            !tmp.exists(),
            "the tmp file must not survive a successful publish"
        );
    }

    // -----------------------------------------------------------------------------------
    // The hard_link exclusivity — proven sequentially, without spawning anything
    // -----------------------------------------------------------------------------------

    #[test]
    fn second_publish_of_same_key_returns_taken_and_leaves_first_record_byte_identical() {
        let root = TempRoot::new();
        let first = sample_record("/proj/a", "/proj/a/heph.db", &closed_port_endpoint());
        publish(&root.path, &first).expect("first publish must succeed");

        let path = root
            .path
            .join("daemons")
            .join(format!("{}.json", key_for_cwd(&first.cwd)));
        let bytes_after_first = fs::read(&path).unwrap();

        // A second record for the SAME cwd (so the same key), with every other field
        // different, so any bleed-through from the second attempt would be visible.
        let mut second = sample_record("/proj/a", "/proj/a/heph.db", "ws://127.0.0.1:1");
        second.pid = 9999;
        second.started_at = 1;
        second.server_version = "different".to_string();

        let result = publish(&root.path, &second);
        assert!(matches!(result, Err(RegistryError::Taken)), "{result:?}");

        let bytes_after_second_attempt = fs::read(&path).unwrap();
        assert_eq!(
            bytes_after_first, bytes_after_second_attempt,
            "hard_link's EEXIST must leave the original record byte-identical"
        );
    }

    #[test]
    fn publish_overwrites_a_stale_tmp_file_left_by_a_crashed_predecessor_with_the_same_pid() {
        let root = TempRoot::new();
        let record = sample_record("/proj/a", "/proj/a/heph.db", &closed_port_endpoint());

        // Bootstrap `daemons/` at the right mode first (a real predecessor would have made
        // it), then plant a leftover tmp file named exactly as this publish will name its
        // own — same key, same pid — with garbage content and a LOOSER mode (0644, as
        // `fs::write` + a typical umask would leave it), as if a prior process crashed after
        // `open` but before `hard_link`. M1 (review 2026-08-23): this is the exact
        // precondition that used to leak the secret world-readable — the old
        // `.create(true).truncate(true)` reused this inode as-is, and `OpenOptions::mode()`
        // only applies at creation, so the published record kept this file's 0644. Proven
        // against the real code: "PROBE: leftover tmp mode 644; PUBLISHED RECORD MODE 644;
        // contains secret: true".
        let dir = open_daemons_dir(&root.path).unwrap();
        let tmp = dir.join(format!(
            "{}.json.tmp.{}",
            key_for_cwd(&record.cwd),
            record.pid
        ));
        fs::write(&tmp, b"not valid json, left behind by a crash").unwrap();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).unwrap();

        publish(&root.path, &record).expect("a leftover same-pid tmp file must not block publish");

        let final_path = dir.join(format!("{}.json", key_for_cwd(&record.cwd)));
        let decoded: DaemonRecord =
            serde_json::from_slice(&fs::read(&final_path).unwrap()).unwrap();
        assert_eq!(
            decoded, record,
            "the final record must be the new one, not the crash garbage"
        );
        assert_eq!(
            fs::metadata(&final_path).unwrap().permissions().mode() & 0o777,
            0o600,
            "M1: a looser-mode leftover tmp file must never leak its mode into the published \
             record — the published secret must always be 0600, never inherited from a \
             pre-existing inode"
        );
        assert!(!tmp.exists());
    }

    #[test]
    fn publish_does_not_follow_a_symlink_planted_at_the_tmp_path() {
        // M1 (review 2026-08-23): the old `.create(true).truncate(true)` on the tmp path
        // followed a symlink planted there instead of unlinking it — truncating and
        // overwriting whatever it pointed at, while leaving the target's mode and the
        // symlink itself untouched. `discover`'s read path already refuses a symlink via
        // `fs::symlink_metadata`; this proves the write path now refuses one too, by
        // `remove_file`-ing it before ever opening the tmp path.
        let root = TempRoot::new();
        let record = sample_record("/proj/a", "/proj/a/heph.db", &closed_port_endpoint());

        let dir = open_daemons_dir(&root.path).unwrap();
        let victim = root.path.join("victim.txt");
        fs::write(&victim, b"innocent bystander content").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o644)).unwrap();

        let tmp = dir.join(format!(
            "{}.json.tmp.{}",
            key_for_cwd(&record.cwd),
            record.pid
        ));
        symlink(&victim, &tmp).unwrap();

        publish(&root.path, &record)
            .expect("a symlink planted at the tmp path must not block publish");

        // The victim is completely untouched: neither its content nor its mode changed —
        // the old bug truncated and overwrote it while keeping its mode at 0644.
        assert_eq!(
            fs::read(&victim).unwrap(),
            b"innocent bystander content",
            "the symlink target must never be written through"
        );
        assert_eq!(
            fs::metadata(&victim).unwrap().permissions().mode() & 0o777,
            0o644,
            "the symlink target's mode must be untouched"
        );

        // The tmp path itself does not survive as a symlink (or at all) after a successful
        // publish — the old bug left the symlink itself standing, pointing at now-truncated
        // content.
        assert!(
            fs::symlink_metadata(&tmp).is_err(),
            "the tmp path must not survive a successful publish, symlink or otherwise"
        );

        // The published record is a real regular file at 0600 with the intended content —
        // never the symlink, never the victim's inode.
        let final_path = dir.join(format!("{}.json", key_for_cwd(&record.cwd)));
        let final_meta = fs::symlink_metadata(&final_path).unwrap();
        assert!(!final_meta.file_type().is_symlink());
        assert_eq!(final_meta.permissions().mode() & 0o777, 0o600);
        let decoded: DaemonRecord =
            serde_json::from_slice(&fs::read(&final_path).unwrap()).unwrap();
        assert_eq!(decoded, record);
    }

    // -----------------------------------------------------------------------------------
    // remove_if_unchanged
    // -----------------------------------------------------------------------------------

    #[test]
    fn remove_if_unchanged_refuses_when_bytes_differ() {
        let root = TempRoot::new();
        let record = sample_record("/proj/a", "/proj/a/heph.db", &closed_port_endpoint());
        publish(&root.path, &record).unwrap();

        let result = remove_if_unchanged(&root.path, &record.cwd, b"not the real bytes");
        assert!(matches!(result, Err(RegistryError::Changed)), "{result:?}");

        // And the record must still be there, untouched.
        assert!(matches!(
            discover(&root.path, &record.cwd, &record.db).unwrap(),
            Discovery::Stale { .. }
        ));
    }

    #[test]
    fn remove_if_unchanged_succeeds_when_bytes_match() {
        let root = TempRoot::new();
        let record = sample_record("/proj/a", "/proj/a/heph.db", &closed_port_endpoint());
        publish(&root.path, &record).unwrap();
        let raw = serde_json::to_vec(&record).unwrap();

        remove_if_unchanged(&root.path, &record.cwd, &raw).expect("matching bytes must remove");
        assert_eq!(
            discover(&root.path, &record.cwd, &record.db).unwrap(),
            Discovery::Absent
        );
    }

    #[test]
    fn remove_if_unchanged_on_an_absent_entry_is_ok() {
        let root = TempRoot::new();
        remove_if_unchanged(&root.path, "/never/published", b"anything").unwrap();
    }

    /// Fix 1 (adversarial review 2026-08-25): the test above is named for the racing-deleters
    /// case this function's own doc promises ("idempotent: two racing deleters agreeing an
    /// entry should not exist is not a failure"), but a single thread calling it once against a
    /// key nothing ever published can only ever take `fs::read`'s own `NotFound` arm -- it does
    /// not exercise the unlink race at all. This test does: `RACERS` threads all read the SAME
    /// published bytes (so all pass the compare) and then race `fs::remove_file` on the same
    /// path -- exactly one unlink actually removes the directory entry, and every loser must
    /// see that as `Ok(())`, not `Io(NotFound)`, because two deleters agreeing the entry should
    /// not exist is not a failure the instant one of them says it first.
    ///
    /// A `Barrier` rather than a sleep (Global Constraint 15), mirroring
    /// `concurrent_bootstrap_of_a_missing_daemons_dir_does_not_lose_the_create_race` above:
    /// every thread is released into `remove_if_unchanged` at the same instant, which is what
    /// makes the collision reliable instead of merely likely. Before the fix this failed on
    /// essentially every run (measured over 3000 rounds of two racers: `Ok=5208 Changed=0
    /// Io(ENOENT)=792`, i.e. 13% of calls hard-errored on the case this function's own doc
    /// calls success); the mutation that proves it still bites is reverting the `NotFound` arm
    /// this test exists to pin -- reintroducing `fs::remove_file(&path).map_err(..)` with no
    /// `NotFound` case fails this test on nearly every run.
    #[test]
    fn remove_if_unchanged_is_idempotent_under_concurrent_deleters() {
        let root = TempRoot::new();
        const RACERS: usize = 8;
        // ROUNDS, not a single barrier release: a single round of 8 caught the mutation only
        // ~60% of the time in manual testing (the read-compare-unlink window is wider than the
        // create-vs-verify window `concurrent_bootstrap_...` above races, so 8 threads
        // released together do not always land their unlinks close enough to collide). Many
        // independent rounds, a fresh publish each time, makes the overall test reliable
        // without the false confidence of a single lucky/unlucky barrier release -- the
        // reviewer's own measurement used 3000 rounds of 2 racers for the same reason.
        const ROUNDS: usize = 40;

        for round in 0..ROUNDS {
            let cwd = format!("/proj/race-{round}");
            let record = sample_record(&cwd, "/proj/race/heph.db", &closed_port_endpoint());
            let expected = publish(&root.path, &record).expect("publish must succeed");

            let barrier = std::sync::Arc::new(std::sync::Barrier::new(RACERS));
            let results: Vec<_> = std::thread::scope(|scope| {
                let handles: Vec<_> = (0..RACERS)
                    .map(|_| {
                        let barrier = std::sync::Arc::clone(&barrier);
                        let root = root.path.clone();
                        let cwd = record.cwd.clone();
                        let expected = expected.clone();
                        scope.spawn(move || {
                            barrier.wait();
                            remove_if_unchanged(&root, &cwd, &expected)
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().expect("no racer thread may panic"))
                    .collect()
            });

            for (i, result) in results.iter().enumerate() {
                assert!(
                    result.is_ok(),
                    "round {round}, racer {i} must see Ok(()) whether it won the unlink or \
                     lost it to another racer that already agreed the same bytes should be \
                     gone -- two deleters agreeing an entry should not exist is not a \
                     failure; got {result:?}"
                );
            }

            assert_eq!(
                discover(&root.path, &record.cwd, &record.db).unwrap(),
                Discovery::Absent,
                "round {round}: the entry must actually be gone once every racer has returned"
            );
        }
    }

    #[test]
    fn stale_entry_can_be_cleaned_up_and_a_fresh_one_published_in_its_place() {
        let root = TempRoot::new();
        let dead = sample_record("/proj/a", "/proj/a/heph.db", &closed_port_endpoint());
        publish(&root.path, &dead).unwrap();

        let raw = match discover(&root.path, &dead.cwd, &dead.db).unwrap() {
            Discovery::Stale { raw, .. } => raw,
            other => panic!("expected Stale, got {other:?}"),
        };
        remove_if_unchanged(&root.path, &dead.cwd, &raw).unwrap();

        let mut fresh = sample_record("/proj/a", "/proj/a/heph.db", &closed_port_endpoint());
        fresh.pid = dead.pid + 1;
        publish(&root.path, &fresh).expect("the slot must be free after compare-and-delete");

        match discover(&root.path, &fresh.cwd, &fresh.db).unwrap() {
            Discovery::Stale { record, .. } => assert_eq!(record, fresh),
            other => panic!("expected Stale (still a closed port), got {other:?}"),
        }
    }

    // -----------------------------------------------------------------------------------
    // Foreign — and the one shape of "another database" that is not (state-dir.md §3.3,
    // amended 2026-10-02)
    // -----------------------------------------------------------------------------------

    /// The same folder, on ANOTHER database, with the daemon that wrote the record still
    /// ALIVE: the one shape of `Foreign` that is this folder's own daemon (state-dir.md §3.3).
    /// It is refused and never removed, so a second writer is never started beside it.
    ///
    /// The daemon must really be alive. Until 2026-10-02 this test planted a record naming a
    /// closed port and still read `Foreign`, because `discover` compared `db` before it ever
    /// probed: that is the defect
    /// `discover_of_a_dead_record_for_this_cwd_on_another_db_reads_as_stale_and_is_removable`
    /// pins. The fake server answers exactly one probe. It is deliberately not joined: were
    /// `discover` to stop probing, the thread would sit in `accept` forever, and a `join` would
    /// hang this test where the assertion below should fail it.
    #[test]
    fn discover_with_mismatched_db_and_a_live_daemon_reads_as_foreign() {
        let root = TempRoot::new();
        // A cwd of its own, like every test that runs a fake server: should another test's
        // freed "closed" port ever be reused by this listener, that test's probe reads a body
        // naming THIS cwd, not its own, and still finds its endpoint dead.
        let cwd = "/proj/live-other-db";
        let body = serde_json::json!({"product": "hephaestus", "cwd": cwd}).to_string();
        let (endpoint, _server) = spawn_fake_healthz_server(body);
        let record = sample_record(cwd, "/proj/live-other-db/heph.db", &endpoint);
        publish(&root.path, &record).unwrap();

        match discover(&root.path, &record.cwd, "/a/totally/different.db").unwrap() {
            Discovery::Foreign(got) => assert_eq!(got, record),
            other => panic!("expected Foreign for a live daemon on another db, got {other:?}"),
        }
    }

    /// The defect found by hand on 2026-10-02 (state-dir.md §3.3's amendment, which has the
    /// whole sequence): a DEAD daemon's record for this very folder, on another database, read
    /// `Foreign` — `discover` compared `db` before it ever probed — so it blocked every start
    /// until something else removed it, and the refusal told the user to stop a pid that no
    /// longer existed. It is `Stale` now, carrying its `raw` so the client loop's
    /// `remove_if_unchanged` clears it, and the slot is then free for a daemon on the database
    /// the user named. Both directions the defect showed (the default database's record against
    /// `--db ./hephaestus.db`, and the reverse) are one classification, two strings.
    #[test]
    fn discover_of_a_dead_record_for_this_cwd_on_another_db_reads_as_stale_and_is_removable() {
        let cwd = "/proj/dead-other-db";
        let default_db = "/state/projects/-proj-dead-other-db-0123456789abcdef/hephaestus.db";
        let legacy_db = "/proj/dead-other-db/hephaestus.db";

        for (recorded, ours) in [(default_db, legacy_db), (legacy_db, default_db)] {
            let root = TempRoot::new();
            let record = sample_record(cwd, recorded, &closed_port_endpoint());
            let published = publish(&root.path, &record).expect("publishing the dead record");

            let raw = match discover(&root.path, cwd, ours).expect("discover must not error") {
                Discovery::Stale { record: got, raw } => {
                    assert_eq!(got, record, "the Stale arm must carry the decoded record");
                    assert_eq!(raw, published, "and the exact bytes publish wrote");
                    raw
                }
                other => panic!(
                    "recorded db {recorded}, asking for {ours}: a dead daemon's record for \
                     this folder must read Stale, got {other:?}"
                ),
            };

            remove_if_unchanged(&root.path, cwd, &raw)
                .expect("the client loop's compare-and-delete must remove it");
            assert_eq!(
                discover(&root.path, cwd, ours).unwrap(),
                Discovery::Absent,
                "recorded db {recorded}: the slot must be empty once the dead record is removed"
            );

            let mut fresh = sample_record(cwd, ours, &closed_port_endpoint());
            fresh.pid = record.pid + 1;
            publish(&root.path, &fresh)
                .expect("a daemon on the database the user named must be able to publish");
        }
    }

    /// A record naming ANOTHER cwd is never probed, whatever its `db` (state-dir.md §3.3,
    /// unchanged by the 2026-10-02 amendment that probes a record for THIS cwd on another
    /// database). `probe` sends the record's own secret to its endpoint, and a file planted by
    /// hand, or a 64-bit key-hash collision, has no claim to that: it stays the defence it was.
    ///
    /// Proven with a [`WatchedEndpoint`], not by what `discover` returns: `Foreign` is the answer
    /// whether or not a probe happened, so only the endpoint can tell. A loopback connect
    /// completes in the kernel without an `accept`, so a probe that happened is still in the
    /// listener's backlog afterwards. (A fake server that would answer `Live` cannot prove the
    /// negative without a race against its own thread; this can.)
    #[test]
    fn discover_of_a_record_naming_another_cwd_is_never_probed() {
        let ours = "/proj/a-b";
        let theirs = "/proj/a/b";
        let our_db = "/proj/shared.db";

        for (what, recorded_db) in [("our db", our_db), ("another db", "/elsewhere/other.db")] {
            let root = TempRoot::new();
            let watch = WatchedEndpoint::new();
            let record = sample_record(theirs, recorded_db, &watch.endpoint());
            let dir = open_daemons_dir(&root.path).unwrap();
            write_private_file(
                &dir.join(format!("{}.json", key_for_cwd(ours))),
                &serde_json::to_vec(&record).unwrap(),
            );

            match discover(&root.path, ours, our_db).unwrap() {
                Discovery::Foreign(got) => assert_eq!(got, record, "{what}"),
                other => panic!("{what}: expected Foreign, got {other:?}"),
            }
            assert!(
                !watch.was_probed(),
                "{what}: a record naming another cwd must never be probed"
            );
        }
    }

    #[test]
    fn discover_of_a_record_naming_another_cwd_at_our_key_reads_as_foreign() {
        // The identity check, pinned without needing a natural key collision (state-dir.md
        // §3.2): plant a record for ANOTHER cwd straight at OUR key's file name. It must read
        // as Foreign — never Live/Stale — because the record's own `cwd` field, not the file
        // name, is the identity (spec §6.1's surviving half). The `db` is deliberately the
        // same for both, so the `cwd` mismatch is the only thing that can make it foreign.
        let root = TempRoot::new();
        let ours = "/proj/a-b";
        let db = "/proj/a/b/heph.db";
        let theirs = sample_record("/proj/a/b", db, &closed_port_endpoint());
        let dir = open_daemons_dir(&root.path).unwrap();
        write_private_file(
            &dir.join(format!("{}.json", key_for_cwd(ours))),
            &serde_json::to_vec(&theirs).unwrap(),
        );

        match discover(&root.path, ours, db).unwrap() {
            Discovery::Foreign(got) => assert_eq!(got, theirs),
            other => panic!("expected Foreign, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------------------------
    // DaemonRecord — serde shape
    // -----------------------------------------------------------------------------------

    #[test]
    fn daemon_record_missing_a_field_does_not_decode() {
        let json = r#"{"cwd":"/a","db":"/a/db","endpoint":"ws://127.0.0.1:1","secret":"aa","pid":1,"started_at":1,"protocol_version":1,"schema_version":1}"#;
        assert!(serde_json::from_str::<DaemonRecord>(json).is_err());
    }

    #[test]
    fn daemon_record_unknown_field_does_not_decode() {
        let record = sample_record("/a", "/a/db", "ws://127.0.0.1:1");
        let mut value = serde_json::to_value(&record).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .insert("surprise".to_string(), serde_json::json!("unexpected"));
        assert!(serde_json::from_value::<DaemonRecord>(value).is_err());
    }

    #[test]
    fn daemon_record_debug_does_not_contain_the_hex_secret() {
        let record = sample_record("/a", "/a/db", "ws://127.0.0.1:1");
        let secret_hex = record.secret.clone();
        let debug_output = format!("{record:?}");
        assert!(!debug_output.contains(&secret_hex));
        assert!(debug_output.contains("redacted"));
        // Not a blanket redaction — the rest of the struct must still be legible.
        assert!(debug_output.contains("/a"));
    }

    #[test]
    fn discovery_stale_debug_does_not_contain_the_hex_secret() {
        // M3 (review 2026-08-23): `raw` is the exact file bytes, which contain the secret in
        // plain hex — a derived `Debug` on `Vec<u8>` prints every byte (as a decimal array,
        // which round-trips back to the original text trivially), re-leaking the secret one
        // wrapper up from `DaemonRecord`, whose own `Debug` is already redacted.
        let record = sample_record("/proj/m3", "/proj/m3/db", "ws://127.0.0.1:1");
        let secret_hex = record.secret.clone();
        let raw = serde_json::to_vec(&record).unwrap();
        assert!(
            std::str::from_utf8(&raw).unwrap().contains(&secret_hex),
            "sanity: the raw bytes really do contain the secret in plain text"
        );

        let discovery = Discovery::Stale { record, raw };
        let debug_output = format!("{discovery:?}");
        assert!(!debug_output.contains(&secret_hex));
        assert!(debug_output.contains("bytes"), "{debug_output}");
    }

    #[test]
    fn registry_error_corrupt_debug_does_not_contain_the_hex_secret() {
        // M3 (review 2026-08-23): the same leak, one level up — `RegistryError::Corrupt`
        // also carries raw bytes read off disk.
        let record = sample_record("/proj/m3-err", "/proj/m3-err/db", "ws://127.0.0.1:1");
        let secret_hex = record.secret.clone();
        let raw = serde_json::to_vec(&record).unwrap();

        let err = RegistryError::Corrupt {
            path: PathBuf::from("/proj/m3-err/daemons/whatever.json"),
            raw,
        };
        let debug_output = format!("{err:?}");
        assert!(!debug_output.contains(&secret_hex));
        assert!(debug_output.contains("bytes"), "{debug_output}");
    }

    #[test]
    fn matches_process_compares_both_pid_and_started_at() {
        let record = sample_record("/a", "/a/db", "ws://127.0.0.1:1");
        assert!(record.matches_process(record.pid, record.started_at));
        assert!(!record.matches_process(record.pid + 1, record.started_at));
        assert!(!record.matches_process(record.pid, record.started_at + 1));
    }

    // -----------------------------------------------------------------------------------
    // discover — unreadable garbage at the record's path (RegistryError, not a 5th variant)
    // -----------------------------------------------------------------------------------

    #[test]
    fn discover_a_zero_byte_record_is_refused_as_corrupt() {
        let root = TempRoot::new();
        let dir = open_daemons_dir(&root.path).unwrap();
        let cwd = "/proj/zero";
        fs::write(dir.join(format!("{}.json", key_for_cwd(cwd))), b"").unwrap();
        fs::set_permissions(
            dir.join(format!("{}.json", key_for_cwd(cwd))),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();

        match discover(&root.path, cwd, "/proj/zero/db") {
            Err(RegistryError::Corrupt { raw, .. }) => assert!(raw.is_empty()),
            other => panic!("expected Err(Corrupt), got {other:?}"),
        }
    }

    #[test]
    fn discover_malformed_json_is_refused_as_corrupt_carrying_the_raw_bytes() {
        let root = TempRoot::new();
        let dir = open_daemons_dir(&root.path).unwrap();
        let cwd = "/proj/garbage";
        let path = dir.join(format!("{}.json", key_for_cwd(cwd)));
        fs::write(&path, b"{ not json").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        match discover(&root.path, cwd, "/proj/garbage/db") {
            Err(RegistryError::Corrupt { raw, .. }) => assert_eq!(raw, b"{ not json"),
            other => panic!("expected Err(Corrupt), got {other:?}"),
        }
    }

    #[test]
    fn discover_a_directory_where_a_record_should_be_is_refused_not_absent() {
        let root = TempRoot::new();
        let dir = open_daemons_dir(&root.path).unwrap();
        let cwd = "/proj/dir";
        fs::create_dir(dir.join(format!("{}.json", key_for_cwd(cwd)))).unwrap();

        let result = discover(&root.path, cwd, "/proj/dir/db");
        assert!(
            matches!(result, Err(RegistryError::NotARegularFile { .. })),
            "a directory must not read as Absent (that would let a future publish collide \
             silently) or panic: {result:?}"
        );
    }

    #[test]
    fn discover_a_dangling_or_live_symlink_where_a_record_should_be_is_never_followed() {
        let root = TempRoot::new();
        let dir = open_daemons_dir(&root.path).unwrap();
        let cwd = "/proj/link";

        // A decoy record with recognizable, DIFFERENT content the symlink points at — if
        // this module ever accidentally followed the link, the decoy's `cwd` would leak
        // into the result instead of a clean refusal.
        let decoy = dir.join("decoy.json");
        let decoy_record = sample_record("/should/never/be/seen", "/x", "ws://127.0.0.1:1");
        fs::write(&decoy, serde_json::to_vec(&decoy_record).unwrap()).unwrap();

        symlink(&decoy, dir.join(format!("{}.json", key_for_cwd(cwd)))).unwrap();

        let result = discover(&root.path, cwd, "/proj/link/db");
        assert!(
            matches!(result, Err(RegistryError::NotARegularFile { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn discover_a_0644_record_is_refused_on_read() {
        let root = TempRoot::new();
        let record = sample_record("/proj/loose", "/proj/loose/db", &closed_port_endpoint());
        publish(&root.path, &record).unwrap();

        let path = root
            .path
            .join("daemons")
            .join(format!("{}.json", key_for_cwd(&record.cwd)));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        match discover(&root.path, &record.cwd, &record.db) {
            Err(RegistryError::LoosePermissions { mode, .. }) => assert_eq!(mode, 0o644),
            other => panic!("expected Err(LoosePermissions), got {other:?}"),
        }
    }

    // -----------------------------------------------------------------------------------
    // S12 — LoosePermissions/NotARegularFile name the manual recovery
    // -----------------------------------------------------------------------------------

    #[test]
    fn loose_permissions_display_names_the_manual_recovery() {
        // S12 (review 2026-08-23): both wedge variants carry no `raw`, so unlike `Corrupt`
        // they cannot be compare-and-deleted — the message must name the manual fix.
        let err = RegistryError::LoosePermissions {
            path: PathBuf::from("/root/.hephaestus/daemons/-proj-a.json"),
            mode: 0o644,
        };
        let message = err.to_string();
        assert!(
            message.contains("rm /root/.hephaestus/daemons/-proj-a.json"),
            "{message}"
        );
    }

    #[test]
    fn not_a_regular_file_display_names_the_manual_recovery() {
        let err = RegistryError::NotARegularFile {
            path: PathBuf::from("/root/.hephaestus/daemons/-proj-a.json"),
        };
        let message = err.to_string();
        assert!(
            message.contains("rm /root/.hephaestus/daemons/-proj-a.json"),
            "{message}"
        );
    }

    /// The same rule for a directory that is TOO PERMISSIVE (spec §6.7; state-dir-plan.md fix
    /// batch, 2026-10-02): it is refused, never repaired, so the message is the only place the
    /// user can learn the one command that fixes it. The reviewer's scenario: `rm -rf
    /// ~/.hephaestus` while a daemon runs, then an eviction recreates `projects/` through
    /// `core`'s plain `create_dir_all` at the umask default (`0755`), and every later start
    /// refuses it. The message alone changed; the repair itself is a follow-up.
    #[test]
    fn too_permissive_directory_display_names_the_path_and_the_exact_fix() {
        let path = PathBuf::from("/root/.hephaestus/projects");
        let message = RegistryError::Directory {
            path: path.clone(),
            reason: DirectoryReason::TooPermissive { mode: 0o755 },
        }
        .to_string();
        assert!(
            message.starts_with("/root/.hephaestus/projects: mode 755 "),
            "must lead with the path and the offending mode: {message}"
        );
        assert!(
            message.ends_with("chmod 700 /root/.hephaestus/projects"),
            "must end with the exact fix, naming the path: {message}"
        );

        // Only the reason `chmod` can fix carries the command: for a symlink, a non-directory,
        // another owner or a directory that keeps disappearing it would be wrong advice.
        for reason in [
            DirectoryReason::Symlink,
            DirectoryReason::NotADirectory,
            DirectoryReason::WrongOwner {
                owner_uid: 0,
                current_uid: 501,
            },
            DirectoryReason::KeptDisappearing,
        ] {
            let label = format!("{reason:?}");
            let message = RegistryError::Directory {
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

    /// The fix must be pasteable. A state directory under `~/Library/Application Support` is a
    /// realistic `$HEPH_STATE_DIR`, and an unquoted `chmod 700 /a b/projects` fails on the space,
    /// so a path a shell would split or expand is single-quoted (an embedded `'` as `'\''`),
    /// while an ordinary one stays bare, exactly as the tests above read it.
    #[test]
    fn the_chmod_hint_quotes_a_path_a_shell_would_split() {
        let message = |path: &str| {
            RegistryError::Directory {
                path: PathBuf::from(path),
                reason: DirectoryReason::TooPermissive { mode: 0o755 },
            }
            .to_string()
        };

        let spaced = message("/Users/Jo Smith/Library/Application Support/hephaestus/projects");
        assert!(
            spaced.ends_with(
                "chmod 700 '/Users/Jo Smith/Library/Application Support/hephaestus/projects'"
            ),
            "{spaced}"
        );
        let quoted = message("/x/it's here/projects");
        assert!(
            quoted.ends_with(r"chmod 700 '/x/it'\''s here/projects'"),
            "{quoted}"
        );
        let expanded = message("/x/$HOME/projects");
        assert!(
            expanded.ends_with("chmod 700 '/x/$HOME/projects'"),
            "{expanded}"
        );
        let plain = message("/home/u/.hephaestus/projects");
        assert!(
            plain.ends_with("chmod 700 /home/u/.hephaestus/projects"),
            "{plain}"
        );
    }

    /// The real refusal, from the real directories: a `0755` `projects/` and a `0755` `daemons/`
    /// each come back as `Err(Directory(TooPermissive))` whose text names that directory's own
    /// path in the fix, and neither is repaired — only the message changed.
    #[test]
    fn a_loose_daemons_or_projects_dir_is_refused_with_the_chmod_fix_naming_its_path() {
        type Opener = fn(&Path) -> Result<PathBuf, RegistryError>;
        let openers: [(&str, Opener); 2] = [
            ("projects", open_projects_dir),
            ("daemons", open_daemons_dir),
        ];

        let root = TempRoot::new();
        for (name, open) in openers {
            let dir = root.path.join(name);
            open(&root.path).expect("bootstrap at 0700");
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();

            let message = match open(&root.path) {
                Err(
                    err @ RegistryError::Directory {
                        reason: DirectoryReason::TooPermissive { mode: 0o755 },
                        ..
                    },
                ) => err.to_string(),
                other => panic!("{name}: expected Err(Directory(TooPermissive)), got {other:?}"),
            };
            // `shell_word`, not a bare `dir.display()`: a `$TMPDIR` with a space in it is quoted,
            // and `the_chmod_hint_quotes_a_path_a_shell_would_split` pins that rule literally.
            assert!(
                message.contains(&format!("chmod 700 {}", shell_word(&dir))),
                "{name}: the refusal must name the exact fix for its own path: {message}"
            );
            assert_eq!(
                fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o755,
                "{name}: refused, not repaired"
            );
        }
    }

    // -----------------------------------------------------------------------------------
    // daemons/ permission verification (spec §6.7)
    // -----------------------------------------------------------------------------------

    #[test]
    fn a_group_writable_daemons_dir_is_refused() {
        let root = TempRoot::new();
        open_daemons_dir(&root.path).unwrap(); // bootstrap at 0700
        fs::set_permissions(root.path.join("daemons"), fs::Permissions::from_mode(0o770)).unwrap();

        let result = discover(&root.path, "/anything", "/anything/db");
        assert!(
            matches!(
                result,
                Err(RegistryError::Directory {
                    reason: DirectoryReason::TooPermissive { mode: 0o770 },
                    ..
                })
            ),
            "{result:?}"
        );
    }

    #[test]
    fn a_symlinked_daemons_dir_is_refused() {
        let root = TempRoot::new();
        let elsewhere = TempRoot::new();
        let real_dir = elsewhere.path.join("real-daemons");
        fs::DirBuilder::new().mode(0o700).create(&real_dir).unwrap();

        symlink(&real_dir, root.path.join("daemons")).unwrap();

        let result = discover(&root.path, "/anything", "/anything/db");
        assert!(
            matches!(
                result,
                Err(RegistryError::Directory {
                    reason: DirectoryReason::Symlink,
                    ..
                })
            ),
            "{result:?}"
        );
    }

    // -----------------------------------------------------------------------------------
    // projects/ — the same boundary, the same code (state-dir.md §4)
    // -----------------------------------------------------------------------------------

    #[test]
    fn open_projects_dir_creates_it_owner_only() {
        let root = TempRoot::new();

        let first = open_projects_dir(&root.path).expect("the create branch must succeed");
        assert_eq!(first, root.path.join("projects"));
        let meta = fs::symlink_metadata(&first).expect("projects/ must exist afterward");
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);

        // Idempotent: the verify branch accepts the directory this same function just made,
        // returns the same path, and leaves the mode alone.
        let second = open_projects_dir(&root.path).expect("the verify branch must succeed");
        assert_eq!(second, first);
        let mode = fs::symlink_metadata(&second).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn open_projects_dir_refuses_a_symlink() {
        let root = TempRoot::new();
        let elsewhere = TempRoot::new();
        let real_dir = elsewhere.path.join("real-projects");
        fs::DirBuilder::new().mode(0o700).create(&real_dir).unwrap();
        symlink(&real_dir, root.path.join("projects")).unwrap();

        match open_projects_dir(&root.path) {
            Err(RegistryError::Directory {
                path,
                reason: DirectoryReason::Symlink,
            }) => assert_eq!(path, root.path.join("projects")),
            other => panic!("expected Err(Directory(Symlink)), got {other:?}"),
        }
    }

    #[test]
    fn open_projects_dir_refuses_a_group_or_other_bit() {
        let root = TempRoot::new();
        open_projects_dir(&root.path).unwrap(); // bootstrap at 0700

        // Group-writable, then one lone bit in each of the group and the other classes:
        // refused, and never repaired.
        for mode in [0o770, 0o750, 0o710, 0o707, 0o705, 0o701] {
            let dir = root.path.join("projects");
            fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();

            match open_projects_dir(&root.path) {
                Err(RegistryError::Directory {
                    path,
                    reason: DirectoryReason::TooPermissive { mode: got },
                }) => {
                    assert_eq!(got, mode);
                    assert_eq!(path, dir);
                }
                other => panic!("mode {mode:03o}: expected Err(TooPermissive), got {other:?}"),
            }
            let after = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(after, mode, "refused, not repaired");
        }
    }

    #[test]
    fn open_projects_dir_never_creates_daemons() {
        // The two subtrees are independent (state-dir.md §4), in both directions.
        let root = TempRoot::new();
        open_projects_dir(&root.path).unwrap();
        assert!(
            fs::symlink_metadata(root.path.join("daemons")).is_err(),
            "open_projects_dir must not create daemons/"
        );

        let other = TempRoot::new();
        open_daemons_dir(&other.path).unwrap();
        assert!(
            fs::symlink_metadata(other.path.join("projects")).is_err(),
            "open_daemons_dir must not create projects/"
        );
    }

    #[test]
    fn publish_and_discover_work_for_a_cwd_too_long_for_the_old_key() {
        // state-dir.md §2.2: the unbounded old key made `<key>.json.tmp.<pid>` exceed a
        // 255-byte file name once the canonical path passed about 238 bytes, so no record
        // could be published at all (ENAMETOOLONG). The bounded key (at most 113 bytes) can.
        let root = TempRoot::new();
        let cwd = format!("/{}", "deep/".repeat(80));
        assert!(cwd.len() > 400);
        let db = format!("{cwd}hephaestus.db");
        let record = sample_record(&cwd, &db, &closed_port_endpoint());

        publish(&root.path, &record).expect("a bounded key must publish for any path length");
        match discover(&root.path, &cwd, &db).unwrap() {
            Discovery::Stale { record: got, .. } => assert_eq!(got, record),
            other => panic!("expected Stale against a closed port, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------------------------
    // live_legacy_record — the transitional guard (state-dir.md §3.4)
    // -----------------------------------------------------------------------------------

    #[test]
    fn live_legacy_record_is_some_for_a_live_record_at_the_legacy_name() {
        let root = TempRoot::new();
        let cwd = "/proj/legacy-live";
        let db = "/proj/legacy-live/hephaestus.db";
        let body = serde_json::json!({"product": "hephaestus", "cwd": cwd}).to_string();
        let (endpoint, handle) = spawn_fake_healthz_server(body);
        let record = sample_record(cwd, db, &endpoint);
        let path = plant_legacy_record(&root.path, &record);

        assert_eq!(
            live_legacy_record(&root.path, cwd, db).unwrap(),
            Some(record)
        );
        handle.join().expect("fake server thread must not panic");
        assert!(
            path.is_file(),
            "the guard only reads: the old record is still there"
        );
    }

    #[test]
    fn live_legacy_record_is_none_when_the_file_is_absent() {
        let root = TempRoot::new();
        let cwd = "/proj/legacy-absent";
        open_daemons_dir(&root.path).unwrap();

        assert_eq!(
            live_legacy_record(&root.path, cwd, "/proj/db").unwrap(),
            None
        );
    }

    #[test]
    fn live_legacy_record_is_none_for_a_record_naming_another_cwd() {
        // The old key's own collision: `/proj/a-b` and `/proj/a/b` both registered as
        // `-proj-a-b`, so the file at OUR legacy name belongs to the other folder's daemon.
        // It names the same `db` as ours, so the `cwd` mismatch is the only difference — and
        // a record that is not ours is never probed.
        let root = TempRoot::new();
        let (ours, theirs) = ("/proj/a-b", "/proj/a/b");
        let db = "/proj/shared.db";
        let watch = WatchedEndpoint::new();
        let record = sample_record(theirs, db, &watch.endpoint());
        let path = plant_legacy_record(&root.path, &record);
        let our_legacy_name = format!("{}.json", legacy_key_for_cwd(ours));
        assert_eq!(path, root.path.join("daemons").join(our_legacy_name));

        assert_eq!(live_legacy_record(&root.path, ours, db).unwrap(), None);
        assert!(
            !watch.was_probed(),
            "a record naming another cwd must never be probed"
        );
    }

    #[test]
    fn live_legacy_record_is_none_for_a_record_naming_another_db() {
        // An old daemon on `./hephaestus.db` is no hazard to a new daemon about to open a
        // DIFFERENT database: the guard fires only on the actual two-writers case.
        let root = TempRoot::new();
        let cwd = "/proj/legacy-db";
        let watch = WatchedEndpoint::new();
        let record = sample_record(cwd, "/proj/legacy-db/hephaestus.db", &watch.endpoint());
        plant_legacy_record(&root.path, &record);

        let result = live_legacy_record(&root.path, cwd, "/state/projects/k/hephaestus.db");
        assert_eq!(result.unwrap(), None);
        assert!(
            !watch.was_probed(),
            "a record naming another db must never be probed"
        );
    }

    #[test]
    fn live_legacy_record_is_none_when_the_probe_is_stale() {
        let root = TempRoot::new();
        let cwd = "/proj/legacy-stale";
        let db = "/proj/legacy-stale/hephaestus.db";
        let record = sample_record(cwd, db, &closed_port_endpoint());
        plant_legacy_record(&root.path, &record);

        assert_eq!(live_legacy_record(&root.path, cwd, db).unwrap(), None);
    }

    #[test]
    fn live_legacy_record_is_none_for_undecodable_bytes() {
        // The same bytes at a record's own name are `discover`'s `Err(Corrupt)`; the guard
        // answers `None`, so litter this build cannot even read never blocks a start.
        let root = TempRoot::new();
        let cwd = "/proj/legacy-garbage";
        let dir = open_daemons_dir(&root.path).unwrap();
        let path = dir.join(format!("{}.json", legacy_key_for_cwd(cwd)));
        write_private_file(&path, b"{ not json");

        assert_eq!(
            live_legacy_record(&root.path, cwd, "/proj/db").unwrap(),
            None
        );
    }

    #[test]
    fn live_legacy_record_is_none_without_a_daemons_dir_and_creates_nothing() {
        let root = TempRoot::new();

        let result = live_legacy_record(&root.path, "/proj/fresh", "/proj/fresh/db");
        assert_eq!(result.unwrap(), None);
        assert!(
            !root.path.join("daemons").exists(),
            "read-only: daemons/ must still be absent"
        );
        assert_eq!(
            fs::read_dir(&root.path).unwrap().count(),
            0,
            "read-only: nothing at all may have been created under the root"
        );
    }

    /// The other half of the guard's corrected doc (state-dir.md §3.4, amended 2026-10-02): with
    /// a `daemons/` that EXISTS, verifying it learns this process's uid by creating a
    /// `.uid-probe.<pid>` file under the root (`current_uid`) — a write, so the guard is not
    /// "read-only" — and the claim that holds is that nothing is left behind: the probe file is
    /// gone before the call returns, and no record or directory appears.
    #[test]
    fn live_legacy_record_with_a_daemons_dir_leaves_nothing_behind() {
        let root = TempRoot::new();
        let dir = open_daemons_dir(&root.path).unwrap();

        let result = live_legacy_record(&root.path, "/proj/existing", "/proj/existing/db");
        assert_eq!(result.unwrap(), None);

        let mut under_root: Vec<String> = fs::read_dir(&root.path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        under_root.sort();
        assert_eq!(
            under_root,
            ["daemons"],
            "the uid probe file must be unlinked before the call returns: {under_root:?}"
        );
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            0,
            "the guard must not create or move anything inside daemons/ either"
        );
    }

    #[test]
    fn live_legacy_record_is_none_for_a_file_that_fails_the_file_checks() {
        // `discover`'s own file checks, each applied before anything is trusted: a symlink
        // (never followed), a `0644` file, a directory. Such a record is never probed.
        let root = TempRoot::new();
        let dir = open_daemons_dir(&root.path).unwrap();
        let db = "/proj/db";
        let watch = WatchedEndpoint::new();
        let legacy_path = |cwd: &str| dir.join(format!("{}.json", legacy_key_for_cwd(cwd)));
        let record_bytes =
            |cwd: &str| serde_json::to_vec(&sample_record(cwd, db, &watch.endpoint())).unwrap();

        let symlinked = "/proj/lf-symlink";
        let decoy = dir.join("decoy.json");
        write_private_file(&decoy, &record_bytes(symlinked));
        symlink(&decoy, legacy_path(symlinked)).unwrap();

        let loose = "/proj/lf-loose";
        write_private_file(&legacy_path(loose), &record_bytes(loose));
        fs::set_permissions(legacy_path(loose), fs::Permissions::from_mode(0o644)).unwrap();

        let directory = "/proj/lf-dir";
        fs::create_dir(legacy_path(directory)).unwrap();

        for cwd in [symlinked, loose, directory] {
            assert_eq!(
                live_legacy_record(&root.path, cwd, db).unwrap(),
                None,
                "{cwd}"
            );
        }
        assert!(
            !watch.was_probed(),
            "a file that fails the file checks must never be probed"
        );
    }

    #[test]
    fn live_legacy_record_is_none_for_a_legacy_name_the_filesystem_cannot_hold() {
        // A canonical path past about 238 bytes could never have been registered by an old
        // build (ENAMETOOLONG), so there is nothing to find — and the stat of that name
        // failing must read as "no legacy daemon", not as an error that stops a deep
        // checkout's daemon from ever starting.
        let root = TempRoot::new();
        let cwd = format!("/{}", "deep/".repeat(80));
        open_daemons_dir(&root.path).unwrap();

        let result = live_legacy_record(&root.path, &cwd, "/proj/db");
        assert_eq!(result.unwrap(), None);
    }

    #[test]
    fn live_legacy_record_refuses_a_group_writable_daemons_dir() {
        // The one `Err`: an existing `daemons/` must pass the same §6.7 verification
        // `discover` applies (`Listener::bind` would refuse it a moment later anyway).
        let root = TempRoot::new();
        open_daemons_dir(&root.path).unwrap(); // bootstrap at 0700
        fs::set_permissions(root.path.join("daemons"), fs::Permissions::from_mode(0o770)).unwrap();

        let result = live_legacy_record(&root.path, "/anything", "/anything/db");
        assert!(
            matches!(
                result,
                Err(RegistryError::Directory {
                    reason: DirectoryReason::TooPermissive { mode: 0o770 },
                    ..
                })
            ),
            "{result:?}"
        );
    }

    #[test]
    fn live_legacy_record_ignores_a_live_record_at_the_new_key() {
        // The guard looks at the OLD name only. A live daemon of THIS build, registered at the
        // new key, is `publish`'s `Taken` and `discover`'s `Live` to deal with; reading it as
        // a legacy daemon would turn a lost start race into a false "older build" refusal.
        let root = TempRoot::new();
        let cwd = "/proj/new-key";
        let db = "/proj/new-key/hephaestus.db";
        let body = serde_json::json!({"product": "hephaestus", "cwd": cwd}).to_string();
        let (endpoint, handle) = spawn_fake_healthz_server(body);
        let record = sample_record(cwd, db, &endpoint);
        publish(&root.path, &record).unwrap(); // at `key_for_cwd(cwd)`, the new name

        assert_eq!(live_legacy_record(&root.path, cwd, db).unwrap(), None);
        // The fixture really is live: `discover` finds it (which also lets the server finish).
        assert_eq!(
            discover(&root.path, cwd, db).unwrap(),
            Discovery::Live(record)
        );
        handle.join().expect("fake server thread must not panic");
    }

    // -----------------------------------------------------------------------------------
    // probe — the two Constraint-15-compliant techniques
    // -----------------------------------------------------------------------------------

    #[test]
    fn probe_against_a_listener_that_answers_correctly_returns_live() {
        let root = TempRoot::new();
        let cwd = "/proj/live";
        let body = serde_json::json!({"product": "hephaestus", "cwd": cwd}).to_string();
        let (endpoint, handle) = spawn_fake_healthz_server(body);

        let record = sample_record(cwd, "/proj/live/db", &endpoint);
        publish(&root.path, &record).unwrap();

        assert_eq!(
            discover(&root.path, cwd, "/proj/live/db").unwrap(),
            Discovery::Live(record)
        );
        handle.join().expect("fake server thread must not panic");
    }

    #[test]
    fn probe_with_wrong_product_in_the_body_is_stale() {
        let root = TempRoot::new();
        let cwd = "/proj/wrong-product";
        let body = serde_json::json!({"product": "not-hephaestus", "cwd": cwd}).to_string();
        let (endpoint, handle) = spawn_fake_healthz_server(body);

        let record = sample_record(cwd, "/proj/wrong-product/db", &endpoint);
        publish(&root.path, &record).unwrap();

        assert!(matches!(
            discover(&root.path, cwd, "/proj/wrong-product/db").unwrap(),
            Discovery::Stale { .. }
        ));
        handle.join().unwrap();
    }

    #[test]
    fn probe_with_mismatched_cwd_in_the_body_is_stale() {
        let root = TempRoot::new();
        let cwd = "/proj/wrong-cwd";
        let body =
            serde_json::json!({"product": "hephaestus", "cwd": "/some/other/project"}).to_string();
        let (endpoint, handle) = spawn_fake_healthz_server(body);

        let record = sample_record(cwd, "/proj/wrong-cwd/db", &endpoint);
        publish(&root.path, &record).unwrap();

        assert!(matches!(
            discover(&root.path, cwd, "/proj/wrong-cwd/db").unwrap(),
            Discovery::Stale { .. }
        ));
        handle.join().unwrap();
    }

    #[test]
    fn probe_with_a_garbage_endpoint_is_stale_without_a_network_call() {
        let root = TempRoot::new();
        let record = sample_record("/proj/garbage-endpoint", "/x/db", "not-a-url-at-all");
        publish(&root.path, &record).unwrap();

        assert!(matches!(
            discover(&root.path, &record.cwd, &record.db).unwrap(),
            Discovery::Stale { .. }
        ));
    }

    #[test]
    fn probe_with_a_malformed_stored_secret_is_stale_without_a_network_call() {
        let root = TempRoot::new();
        let mut record = sample_record(
            "/proj/bad-secret",
            "/proj/bad-secret/db",
            &closed_port_endpoint(),
        );
        record.secret = "not valid hex".to_string();
        publish(&root.path, &record).unwrap();

        assert!(matches!(
            discover(&root.path, &record.cwd, &record.db).unwrap(),
            Discovery::Stale { .. }
        ));
    }

    #[test]
    fn probe_returns_promptly_when_the_peer_holds_the_socket_open_after_a_complete_200() {
        // S6 (review 2026-08-23): before the `read_bounded` fix, this test would only pass
        // at the very edge of `PROBE_TIMEOUT` (or not at all) because `read_bounded` waited
        // for EOF, a byte cap, or the deadline — never "a complete Content-Length body" — so
        // a `/healthz` responder that answers correctly and then legitimately keeps the
        // socket open (no `Connection: close`) made the daemon permanently undiscoverable.
        let root = TempRoot::new();
        let cwd = "/proj/holds-open";
        let body = serde_json::json!({"product": "hephaestus", "cwd": cwd}).to_string();
        let (endpoint, handle) = spawn_fake_healthz_server_that_holds_the_socket_open(body);

        let record = sample_record(cwd, "/proj/holds-open/db", &endpoint);
        publish(&root.path, &record).unwrap();

        let started = Instant::now();
        let result = discover(&root.path, cwd, "/proj/holds-open/db").unwrap();
        let elapsed = started.elapsed();

        assert_eq!(result, Discovery::Live(record));
        assert!(
            elapsed < PROBE_TIMEOUT / 2,
            "probe must return as soon as a complete Content-Length body has arrived, not \
             wait for EOF or the deadline: took {elapsed:?}"
        );
        handle.join().expect("fake server thread must not panic");
    }
}
