//! `SandboxPolicy` — the vocabulary a confined command can be asked to honor.

use std::path::{Path, PathBuf};

/// What a confined command may write, and an explicit statement of everything this
/// vocabulary does not cover.
///
/// Deny-by-default for writes: a path not under one of `writable_roots` is not writable.
/// Reads and network are **not** covered — see [`Reads`] and [`Network`], which are markers
/// rather than settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// Canonical, absolute, sorted, de-duplicated, non-nested. Private because those
    /// invariants are established in `new` and must not be edited away.
    writable_roots: Vec<WritableRoot>,
    /// Canonical, sorted, de-duplicated read-only carve-outs inside `writable_roots`
    /// (auto-mode-plan.md Task 2). Private for the same reason `writable_roots` is: the
    /// invariants are established in `with_read_only` and must not be edited away.
    read_only_paths: Vec<ReadOnlyPath>,
    /// Not a setting. See [`Network`].
    pub network: Network,
    /// Not a setting. See [`Reads`].
    pub reads: Reads,
}

impl SandboxPolicy {
    /// Writes are permitted under these roots and nowhere else.
    ///
    /// Every root is canonicalized. This is not tidiness: on macOS `/tmp` is a symlink to
    /// `/private/tmp`, and Seatbelt matches the *resolved* path being written against the
    /// *literal* text of a `subpath` filter — so an unresolved root matches nothing at all,
    /// including itself (spec §3.1).
    pub fn new(writable_roots: impl IntoIterator<Item = PathBuf>) -> Result<Self, PolicyError> {
        let mut canonical_roots = Vec::new();
        for root in writable_roots {
            if !root.is_absolute() {
                return Err(PolicyError::RootNotAbsolute { root });
            }
            let canonical =
                std::fs::canonicalize(&root).map_err(|e| PolicyError::RootUnresolvable {
                    root,
                    kind: e.kind(),
                })?;
            canonical_roots.push(WritableRoot(canonical));
        }

        canonical_roots.sort();
        canonical_roots.dedup();

        // Drop any root nested inside an earlier retained root. Sorting means a parent
        // always precedes its children, so comparing each candidate only against the most
        // recently retained root is enough to find every ancestor.
        let mut roots: Vec<WritableRoot> = Vec::with_capacity(canonical_roots.len());
        for root in canonical_roots {
            let nested = roots
                .last()
                .is_some_and(|parent| root.0.starts_with(&parent.0));
            if !nested {
                roots.push(root);
            }
        }

        Ok(Self {
            writable_roots: roots,
            read_only_paths: Vec::new(),
            network: Network::Uncontrolled,
            reads: Reads::Unrestricted,
        })
    }

    /// No writable roots: every file write is denied. Identical to `new([])`, named because
    /// "read only" is the intent and an empty vector does not say so.
    pub fn read_only() -> Self {
        Self {
            writable_roots: Vec::new(),
            read_only_paths: Vec::new(),
            network: Network::Uncontrolled,
            reads: Reads::Unrestricted,
        }
    }

    /// The normalized roots, in the order they appear in a generated profile.
    pub fn writable_roots(&self) -> &[WritableRoot] {
        &self.writable_roots
    }

    /// Returns this policy with `network` set. `new`/`read_only` still start `Uncontrolled`
    /// (auto-mode-plan.md Task 1).
    pub fn with_network(self, network: Network) -> Self {
        Self { network, ..self }
    }

    /// Paths under a writable root that stay read-only (auto-mode.md §7, §7.1, Ruling A4).
    ///
    /// A [`ReadOnlyKind::Subpath`] must exist and is canonicalized (same rules and errors as
    /// `new`'s roots: `PolicyError::RootNotAbsolute` / `RootUnresolvable`). A
    /// [`ReadOnlyKind::Literal`] MAY be absent: its parent is canonicalized and the file name
    /// re-appended, so an absent `hephaestus.toml` can still be denied on Seatbelt (spec §7.1,
    /// measured) — bwrap has no equivalent and skips it instead (`bwrap.rs`).
    ///
    /// **A `Literal` protects the NAME, not whatever inode currently sits behind it** (review
    /// finding 3): `canonicalize_literal` resolves every ANCESTOR component but never the
    /// literal's own final component, so a symlinked `hephaestus.toml` is protected by name —
    /// `rm hephaestus.toml && echo evil > hephaestus.toml` is denied exactly like a direct write,
    /// where the pre-fix code (which fully `canonicalize`d the literal, following the symlink)
    /// protected only the OLD target and let the recreate through. When the literal names an
    /// existing symlink, its CURRENT target is *additionally* carved out — closing the
    /// direct-write-through-the-link route a kernel-level path resolution would otherwise still
    /// allow past a name-only deny — but only when that target resolves inside a writable root;
    /// a target outside every root is skipped rather than errored, because it is already
    /// read-only there (see the loop below) — a sandboxed command must not be able to fail every
    /// later Auto turn merely by pointing a carve-out's symlink somewhere external.
    ///
    /// A `Subpath`'s own path, and a `Literal`'s own (unresolved-final-component) path, that
    /// canonicalizes outside every writable root is `PolicyError::CarveOutOutsideRoots`: it is
    /// already read-only, so a carve-out line for it would say nothing. The result is sorted by
    /// path and de-duplicated on path.
    ///
    /// Records, at build time, whether each path was absent, a file, or a directory — one
    /// `canonicalize`/`symlink_metadata` pair per entry, the same order of IO `new` already
    /// performs for a root — so `confine` stays IO-free (Global Constraint 14) and the backends
    /// read the recorded fact instead of re-`stat`ing.
    pub fn with_read_only(
        mut self,
        paths: impl IntoIterator<Item = (PathBuf, ReadOnlyKind)>,
    ) -> Result<Self, PolicyError> {
        let mut built = Vec::new();
        for (path, kind) in paths {
            if !path.is_absolute() {
                return Err(PolicyError::RootNotAbsolute { root: path });
            }

            let (primary, primary_presence, target) = match kind {
                ReadOnlyKind::Subpath => {
                    let canonical = std::fs::canonicalize(&path).map_err(|e| {
                        PolicyError::RootUnresolvable {
                            root: path,
                            kind: e.kind(),
                        }
                    })?;
                    let presence = presence_of(&canonical)?;
                    (canonical, presence, None)
                }
                ReadOnlyKind::Literal => canonicalize_literal(&path)?,
            };

            if !self.is_contained(&primary) {
                return Err(PolicyError::CarveOutOutsideRoots { path: primary });
            }
            built.push(ReadOnlyPath {
                path: primary,
                kind,
                presence: primary_presence,
            });

            if let Some((target_path, target_presence)) = target {
                // Finding 3: the target of a carved-out symlink is protected ADDITIONALLY, never
                // instead of, the name above — and only when it is inside a writable root. A
                // target that resolves outside every root is already read-only under the
                // writable-roots policy (spec's own "it usually lives outside the cwd root" for
                // the `.git`-as-a-gitfile case, §7), so it is skipped here rather than raised as
                // `CarveOutOutsideRoots` — the same path a hostile symlink could otherwise use to
                // fail every subsequent Auto turn on demand.
                if self.is_contained(&target_path) {
                    built.push(ReadOnlyPath {
                        path: target_path,
                        kind: ReadOnlyKind::Literal,
                        presence: target_presence,
                    });
                }
            }
        }

        built.sort_by(|a, b| a.path.cmp(&b.path));
        built.dedup_by(|a, b| a.path == b.path);
        self.read_only_paths = built;
        Ok(self)
    }

    /// The read-only carve-outs inside the writable roots: canonical, sorted by path,
    /// de-duplicated. Empty unless `with_read_only` was called.
    pub fn read_only_paths(&self) -> &[ReadOnlyPath] {
        &self.read_only_paths
    }

    /// Whether `path` lies under one of this policy's writable roots. Shared by `new`'s
    /// containment logic and `with_read_only`'s two containment checks (the carve-out's own name
    /// and, separately, a symlinked carve-out's resolved target — finding 3) so the two never
    /// drift into checking it differently.
    fn is_contained(&self, path: &Path) -> bool {
        self.writable_roots
            .iter()
            .any(|root| path.starts_with(root.as_path()))
    }
}

/// Whether an existing, canonical-ancestored path is a directory — without `core` naming
/// `std::fs` directly (auto-mode.md §10.5, `containment.rs`'s own rule, applied here too;
/// review finding 1). `path` must already be known to exist (e.g. via a `SandboxPolicy::new`
/// single-element-root probe on the caller's side, the same shape `core::sandboxed::path_exists`
/// already uses, or by having just been resolved by this crate); this is a classification of an
/// existing path, not an existence check of its own — an absent path propagates whatever
/// `canonicalize`/`symlink_metadata` reports, same as elsewhere in this module.
///
/// `core::sandboxed`'s gitfile handling needs this: `<cwd>/.git` may be a plain file (a
/// `gitdir:` pointer in a linked worktree or a submodule, spec §7's own "when `.git` is a file"
/// paragraph) rather than a directory, and only a directory `.git` has `config`/`hooks` inside
/// it worth probing for.
pub fn is_directory(path: &Path) -> Result<bool, PolicyError> {
    let canonical = std::fs::canonicalize(path).map_err(|e| PolicyError::RootUnresolvable {
        root: path.to_path_buf(),
        kind: e.kind(),
    })?;
    Ok(presence_of(&canonical)? == Presence::Directory)
}

/// Best-effort: creates `path` as an empty directory if it does not already exist. Errors
/// (a read-only parent, a race, a concurrent `rm -rf .git`) are swallowed deliberately — this is
/// a convenience for a caller that wants something to protect, not a hard precondition, and the
/// caller's own subsequent existence check already handles "still absent" as its own case.
///
/// Review finding 2: `git init --template=` (or an equivalently empty template) creates NO
/// `.git/hooks` at all. An absent [`ReadOnlyKind::Subpath`] is rejected by [`with_read_only`] (it
/// must exist), so without this, Auto would emit no rule for `.git/hooks` whatsoever, and a
/// sandboxed command could `mkdir .git/hooks` and plant `pre-commit` freely — on EITHER backend,
/// since bwrap can only protect a path that exists too. Creating the directory here, empty, once,
/// at policy-build time, is exactly the artifact an ordinary (non-`--template=`) `git init`
/// already leaves behind — not a new kind of thing on disk — which is why closing this on both
/// platforms this way, rather than only naming it as a Linux-only gap, is the chosen fix.
pub fn ensure_dir(path: &Path) {
    let _ = std::fs::create_dir_all(path);
}

/// `symlink_metadata` on an already-canonical path (no symlink component remains to resolve),
/// used to record a carve-out's presence at build time.
fn presence_of(canonical: &Path) -> Result<Presence, PolicyError> {
    let meta = std::fs::symlink_metadata(canonical).map_err(|e| PolicyError::RootUnresolvable {
        root: canonical.to_path_buf(),
        kind: e.kind(),
    })?;
    Ok(if meta.is_dir() {
        Presence::Directory
    } else {
        Presence::File
    })
}

/// `(own_path, own_presence, additionally-protected target)` — the shape both arms of
/// `with_read_only`'s carve-out loop produce. Named as a type alias, not spelled out as a
/// nested tuple at each use site, purely to satisfy `clippy::type_complexity` under
/// `-D warnings` (re-review item B): the un-aliased
/// `(PathBuf, Presence, Option<(PathBuf, Presence)>)` is what clippy flagged as "very complex"
/// at `canonicalize_literal`'s own signature.
type LiteralResolution = (PathBuf, Presence, Option<(PathBuf, Presence)>);

/// Canonicalizes a [`ReadOnlyKind::Literal`] carve-out **by name**, deliberately never by
/// following its own final symlink component (review finding 3). Every ANCESTOR directory is
/// fully resolved — `path`'s parent is canonicalized exactly as `new`'s roots are — but the
/// literal's own last path component is re-appended verbatim, unresolved, so the returned "own"
/// path names the SAME spot on disk regardless of what currently sits there: absent, a plain
/// file or directory, or a symlink. This is what lets a carve-out survive `rm` + recreate at the
/// same name, which a full `canonicalize` (following the final symlink to whatever it pointed at
/// when the policy was built) does not.
///
/// Returns `(own_path, own_presence, target)`. `own_presence` comes from `symlink_metadata` on
/// `own_path` — `Absent` if nothing is there, `Directory`/`File` for an ordinary directory/file,
/// and **`Symlink` when the link itself sits there** (re-review item A — corrected from the
/// pre-fix reading, which folded a symlink into `File` "same as `bwrap.rs`'s existing
/// file-literal handling"; that reading is what let `bwrap.rs` try to bind the link's own name,
/// which is the bug this fix removes — see `Presence::Symlink`'s own doc). `target` is `Some`
/// only when `own_path` names an existing symlink AND that symlink resolves: the fully
/// `canonicalize`d target and its own presence, matching what the pre-fix code alone used to
/// return — so a caller can additionally protect the CURRENT target, not only the name (finding
/// 3's "additionally protect the resolved target when it is inside the roots"). A broken symlink,
/// or one that resolves back to `own_path` itself, yields `target: None` — nothing further to
/// protect.
///
/// Any canonicalize failure on the parent (a non-directory ancestor, an unreadable path, …) is
/// `RootUnresolvable`, exactly as before this fix.
fn canonicalize_literal(path: &Path) -> Result<LiteralResolution, PolicyError> {
    let parent = path.parent().ok_or(PolicyError::RootUnresolvable {
        root: path.to_path_buf(),
        kind: std::io::ErrorKind::NotFound,
    })?;
    let file_name = path.file_name().ok_or(PolicyError::RootUnresolvable {
        root: path.to_path_buf(),
        kind: std::io::ErrorKind::NotFound,
    })?;
    let canonical_parent =
        std::fs::canonicalize(parent).map_err(|e| PolicyError::RootUnresolvable {
            root: path.to_path_buf(),
            kind: e.kind(),
        })?;
    let own_path = canonical_parent.join(file_name);

    let own_meta = match std::fs::symlink_metadata(&own_path) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(PolicyError::RootUnresolvable {
                root: path.to_path_buf(),
                kind: e.kind(),
            });
        }
    };

    let own_presence = match &own_meta {
        None => Presence::Absent,
        // Checked before `is_dir()`: `symlink_metadata` never follows the link, so a symlink's
        // own type is always reported as a symlink, never as a directory, regardless of what it
        // points at — this branch must come first or a symlink-to-a-directory literal would be
        // misread as `Directory` (re-review item A; see `Presence::Symlink`'s own doc).
        Some(meta) if meta.file_type().is_symlink() => Presence::Symlink,
        Some(meta) if meta.is_dir() => Presence::Directory,
        Some(_) => Presence::File,
    };

    let target = match &own_meta {
        Some(meta) if meta.file_type().is_symlink() => match std::fs::canonicalize(path) {
            Ok(resolved) if resolved != own_path => {
                let presence = presence_of(&resolved)?;
                Some((resolved, presence))
            }
            // A broken link (`canonicalize` fails) or one that resolves back to its own name
            // (unusual, not a contradiction): nothing further to protect.
            _ => None,
        },
        _ => None,
    };

    Ok((own_path, own_presence, target))
}

/// Whether a read-only carve-out denies writes to a whole subtree or to a single path
/// (auto-mode.md §7: `.git/hooks` is a `Subpath`; `.git/config`, the `.git` path itself,
/// `.mcp.json` and `hephaestus.toml` are each a `Literal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnlyKind {
    /// Denies writes anywhere under the path: `(subpath …)` on Seatbelt, `--ro-bind` on bwrap.
    Subpath,
    /// Denies writes to exactly that path: `(literal …)` on Seatbelt; on bwrap a directory
    /// literal gets a writable self-bind and a file literal gets `--ro-bind` (`bwrap.rs`).
    Literal,
}

/// Whether a carve-out path existed at build time, and if so what it was. Recorded once, at
/// `with_read_only` time, so `confine` stays IO-free and the backends read a fact rather than
/// re-`stat`ing. Crate-private: no new public type beyond [`ReadOnlyKind`] (plan Task 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Presence {
    /// Nothing existed at this path when the policy was built (`ReadOnlyKind::Literal` only —
    /// a `Subpath` that does not exist is rejected instead).
    Absent,
    /// A regular file (or a non-directory, non-symlink of some other kind) existed at this
    /// path.
    File,
    /// A directory existed at this path.
    Directory,
    /// A symlink itself sits at this path (`ReadOnlyKind::Literal` only — `presence_of`, used
    /// for a `Subpath` and for a symlink's resolved target, only ever runs on an already-fully-
    /// `canonicalize`d path, which by construction never has a symlink as its final component).
    ///
    /// **This is the re-review fix (item A) for the Linux name-replacement gap**: before this
    /// variant existed, `canonicalize_literal` folded a symlink's own metadata into `File`
    /// (`"a symlink itself counts as File, same as bwrap.rs's existing file-literal handling"`,
    /// the claim this variant's addition falsifies). `seatbelt.rs` denies by the literal's
    /// TEXT and never reads `Presence` at all, so a symlink literal was, and remains, protected
    /// correctly there. `bwrap.rs` protects by MOUNTING, and a mount aimed at the link's own
    /// name is where the bug lived: for an ABSOLUTE symlink, bwrap tried to create the mount
    /// point by resolving the link and failed to start at all (`Can't create file at
    /// …/hephaestus.toml: No such file or directory`, exit 1) — a regression that broke every
    /// Auto bash call whenever a carved-out literal happened to be an absolute symlink; for a
    /// RELATIVE one, bwrap started and denied a direct write, but a bind mount on a symlink
    /// lands on its TARGET, not on the link's directory entry, so `rm link && echo evil > link`
    /// replaced it anyway. `bwrap.rs`'s pass 2 now skips a `Literal` whose presence is
    /// `Symlink` entirely — no self-bind, no ro-bind, by name — which fixes the startup crash
    /// and stops pretending the relative case was ever protected; the still-open Linux gap this
    /// leaves (the link's NAME is not protected, only its resolved TARGET, when that target is
    /// inside a writable root) is recorded beside `bwrap.rs`'s own absent-literal gap and
    /// reproduced by `enforcement.rs`'s Linux-only symlink-name-replacement test.
    Symlink,
}

/// A canonical path inside a writable root that stays read-only. Built only by
/// [`SandboxPolicy::with_read_only`], so a value of this type is a promise that
/// canonicalization and root-containment already happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadOnlyPath {
    path: PathBuf,
    kind: ReadOnlyKind,
    presence: Presence,
}

impl ReadOnlyPath {
    /// The canonical, absolute path this carve-out names.
    pub fn as_path(&self) -> &Path {
        &self.path
    }

    /// Whether this carve-out denies a whole subtree or a single path.
    pub fn kind(&self) -> ReadOnlyKind {
        self.kind
    }

    /// Whether the path existed at build time, and if so what it was. `pub(crate)`: only
    /// `bwrap.rs` (self-bind vs. ro-bind vs. skip) and `lib.rs` (the emitted-carve-out count
    /// `ConfinedCommand::label` reports) need it; no wider consumer is specced (plan Task 2).
    pub(crate) fn presence(&self) -> Presence {
        self.presence
    }
}

/// A canonical, absolute directory under which writes are permitted.
///
/// `new` accepts any path `std::fs::canonicalize` resolves, not only directories — a regular
/// file is accepted too, and measured to grant exactly that file: Seatbelt's `subpath` filter on
/// a file path matches only the file itself, so this is not a leak into its containing
/// directory.
///
/// Constructible only through [`SandboxPolicy::new`], so a value of this type is a promise
/// that canonicalization happened.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WritableRoot(PathBuf);

impl WritableRoot {
    /// The canonical, absolute path this root names.
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

/// What this policy says about the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Network {
    /// v1 does not control the network. A confined command may open any socket the invoking
    /// user may open. This is not a default that can be changed — it is the boundary of what
    /// the sandbox vocabulary covers (docs/design.md 2.6, spec §3.4).
    Uncontrolled,
    /// Outbound connections are refused (docs/design/auto-mode.md §5, Ruling A2).
    /// macOS: `(deny network-outbound)` — IP, loopback included, and Unix-domain sockets, so
    /// DNS through mDNSResponder too. Linux: `--unshare-net` — a private namespace whose only
    /// interface is its own loopback; Unix sockets on the host filesystem stay reachable
    /// (`Caveat::UnixSocketsReachable`).
    Denied,
}

/// What this policy says about reads. One variant, deliberately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reads {
    /// v1 does not restrict reads at all. Every file the invoking user can read, the confined
    /// command can read — including credentials, SSH keys, and shell history (spec §3.3).
    Unrestricted,
}

/// Why a policy could not be built. Carries `io::ErrorKind` rather than `io::Error` so the
/// type stays `Clone + PartialEq` and a test can compare it without contortion.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PolicyError {
    /// A relative root is accepted by `sandbox-exec` without complaint and matches nothing.
    /// Checked explicitly, before canonicalization, because canonicalizing it against the
    /// process cwd would produce a different wrong answer rather than an error.
    RootNotAbsolute {
        /// The relative path that was rejected.
        root: PathBuf,
    },
    /// `canonicalize` failed — the root does not exist, or a component is not a directory.
    RootUnresolvable {
        /// The path that could not be resolved.
        root: PathBuf,
        /// The underlying `io::Error`'s kind.
        kind: std::io::ErrorKind,
    },
    /// A read-only carve-out's canonical path is not under any writable root (plan Task 2). It
    /// is already read-only, so a carve-out line for it would say nothing.
    CarveOutOutsideRoots {
        /// The canonicalized path that was outside every writable root.
        path: PathBuf,
    },
}

impl std::fmt::Display for PolicyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PolicyError::RootNotAbsolute { root } => {
                write!(
                    f,
                    "writable root is not an absolute path: {}",
                    root.display()
                )
            }
            PolicyError::RootUnresolvable { root, kind } => {
                write!(
                    f,
                    "writable root could not be resolved: {} ({kind})",
                    root.display()
                )
            }
            PolicyError::CarveOutOutsideRoots { path } => {
                write!(
                    f,
                    "read-only carve-out is not under any writable root: {}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for PolicyError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::path::Path;

    #[test]
    fn relative_root_is_rejected() {
        let err = SandboxPolicy::new([PathBuf::from("relative/dir")]).unwrap_err();
        assert_eq!(
            err,
            PolicyError::RootNotAbsolute {
                root: PathBuf::from("relative/dir")
            }
        );
    }

    #[test]
    fn missing_root_is_rejected() {
        let tmp = TempDir::new("missing-root");
        let missing = tmp.path().join("does-not-exist");
        let err = SandboxPolicy::new([missing.clone()]).unwrap_err();
        match err {
            PolicyError::RootUnresolvable { root, kind } => {
                assert_eq!(root, missing);
                assert_eq!(kind, std::io::ErrorKind::NotFound);
            }
            other => panic!("expected RootUnresolvable, got {other:?}"),
        }
    }

    #[test]
    fn root_is_canonicalized() {
        let tmp = TempDir::new("canonicalize");
        let target = tmp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = tmp.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&target, &link).unwrap();

        let policy = SandboxPolicy::new([link.clone()]).unwrap();
        let canonical_target = std::fs::canonicalize(&target).unwrap();

        assert_eq!(
            policy.writable_roots()[0].as_path(),
            canonical_target.as_path()
        );
        assert_ne!(policy.writable_roots()[0].as_path(), link.as_path());
    }

    #[test]
    fn roots_are_sorted_and_deduplicated() {
        let tmp = TempDir::new("sort-dedup");
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();

        let policy = SandboxPolicy::new([b.clone(), a.clone(), b.clone()]).unwrap();
        let roots: Vec<&Path> = policy
            .writable_roots()
            .iter()
            .map(WritableRoot::as_path)
            .collect();
        assert_eq!(
            roots,
            vec![
                std::fs::canonicalize(&a).unwrap(),
                std::fs::canonicalize(&b).unwrap(),
            ]
        );
    }

    #[test]
    fn nested_root_is_dropped() {
        let tmp = TempDir::new("nested-root");
        let parent = tmp.path().join("parent");
        let child = parent.join("child");
        std::fs::create_dir_all(&child).unwrap();
        let canonical_parent = std::fs::canonicalize(&parent).unwrap();

        let parent_then_child = SandboxPolicy::new([parent.clone(), child.clone()]).unwrap();
        assert_eq!(parent_then_child.writable_roots().len(), 1);
        assert_eq!(
            parent_then_child.writable_roots()[0].as_path(),
            canonical_parent.as_path()
        );

        let child_then_parent = SandboxPolicy::new([child.clone(), parent.clone()]).unwrap();
        assert_eq!(child_then_parent.writable_roots().len(), 1);
        assert_eq!(
            child_then_parent.writable_roots()[0].as_path(),
            canonical_parent.as_path()
        );
    }

    /// Dedup's nesting check is component-wise (`starts_with` on `Path`, not on the string),
    /// so a sibling whose name is merely a string-prefix of another root's name must survive:
    /// `/a` does not absorb `/ab`, even though `"/ab".starts_with("/a")` as a string. A policy
    /// built from both keeps both roots.
    #[test]
    fn sibling_prefix_root_is_not_dropped() {
        let tmp = TempDir::new("sibling-prefix");
        let a = tmp.path().join("a");
        let ab = tmp.path().join("ab");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&ab).unwrap();

        let policy = SandboxPolicy::new([a.clone(), ab.clone()]).unwrap();
        let roots: Vec<&Path> = policy
            .writable_roots()
            .iter()
            .map(WritableRoot::as_path)
            .collect();
        assert_eq!(
            roots,
            vec![
                std::fs::canonicalize(&a).unwrap(),
                std::fs::canonicalize(&ab).unwrap(),
            ]
        );
    }

    #[test]
    fn read_only_has_no_roots() {
        assert!(SandboxPolicy::read_only().writable_roots().is_empty());
    }

    #[test]
    fn markers_are_fixed() {
        let tmp = TempDir::new("markers-fixed");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        assert_eq!(policy.network, Network::Uncontrolled);
        assert_eq!(policy.reads, Reads::Unrestricted);

        let read_only = SandboxPolicy::read_only();
        assert_eq!(read_only.network, Network::Uncontrolled);
        assert_eq!(read_only.reads, Reads::Unrestricted);
    }

    /// Task 1 test. `with_network` sets `Denied`; a freshly built policy (`new`/`read_only`)
    /// still starts `Uncontrolled` — `with_network` does not become an implicit default.
    #[test]
    fn with_network_sets_denied_and_new_stays_uncontrolled() {
        let tmp = TempDir::new("with-network");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        assert_eq!(policy.network, Network::Uncontrolled);

        let denied = policy.with_network(Network::Denied);
        assert_eq!(denied.network, Network::Denied);

        let fresh = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        assert_eq!(fresh.network, Network::Uncontrolled);

        let read_only_denied = SandboxPolicy::read_only().with_network(Network::Denied);
        assert_eq!(read_only_denied.network, Network::Denied);
        assert_eq!(SandboxPolicy::read_only().network, Network::Uncontrolled);
    }

    #[test]
    fn policy_error_is_comparable() {
        let a = SandboxPolicy::new([PathBuf::from("relative/dir")]).unwrap_err();
        let b = SandboxPolicy::new([PathBuf::from("relative/dir")]).unwrap_err();
        assert_eq!(a, b);
    }

    /// Task 2 test. A carve-out whose canonical path is not under any writable root is
    /// rejected, naming the canonicalized path.
    #[test]
    fn with_read_only_rejects_path_outside_roots() {
        let tmp = TempDir::new("carve-out-outside");
        let root = tmp.path().join("root");
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let policy = SandboxPolicy::new([root]).unwrap();

        let err = policy
            .with_read_only([(outside.clone(), ReadOnlyKind::Subpath)])
            .unwrap_err();

        match err {
            PolicyError::CarveOutOutsideRoots { path } => {
                assert_eq!(path, std::fs::canonicalize(&outside).unwrap());
            }
            other => panic!("expected CarveOutOutsideRoots, got {other:?}"),
        }
    }

    /// Task 2 test. Three carve-outs supplied out of sorted order come back canonicalized and
    /// sorted by path.
    #[test]
    fn with_read_only_canonicalizes_and_sorts() {
        let tmp = TempDir::new("carve-out-sort");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let git_dir = root.join(".git");
        std::fs::create_dir(&git_dir).unwrap();
        let hooks = git_dir.join("hooks");
        std::fs::create_dir(&hooks).unwrap();
        let config = git_dir.join("config");
        std::fs::write(&config, "").unwrap();

        let policy = SandboxPolicy::new([root])
            .unwrap()
            .with_read_only([
                (config.clone(), ReadOnlyKind::Literal),
                (git_dir.clone(), ReadOnlyKind::Literal),
                (hooks.clone(), ReadOnlyKind::Subpath),
            ])
            .unwrap();

        let mut expected: Vec<PathBuf> = vec![
            std::fs::canonicalize(&config).unwrap(),
            std::fs::canonicalize(&git_dir).unwrap(),
            std::fs::canonicalize(&hooks).unwrap(),
        ];
        expected.sort();

        let actual: Vec<PathBuf> = policy
            .read_only_paths()
            .iter()
            .map(|p| p.as_path().to_path_buf())
            .collect();
        assert_eq!(actual, expected);
    }

    /// Task 2 test. A `Literal` carve-out on an absent path is accepted, canonicalized through
    /// its parent, and recorded `Presence::Absent`; the same absent path as a `Subpath` is
    /// rejected `RootUnresolvable` — a `Subpath` must exist.
    #[test]
    fn with_read_only_accepts_absent_literal_and_rejects_absent_subpath() {
        let tmp = TempDir::new("carve-out-absent");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let absent_literal = root.join("hephaestus.toml");
        let absent_subpath = root.join("missing-dir");
        let policy = SandboxPolicy::new([root.clone()]).unwrap();

        let with_literal = policy
            .clone()
            .with_read_only([(absent_literal.clone(), ReadOnlyKind::Literal)])
            .unwrap();
        let carve_out = &with_literal.read_only_paths()[0];
        let expected_literal = std::fs::canonicalize(&root)
            .unwrap()
            .join("hephaestus.toml");
        assert_eq!(carve_out.as_path(), expected_literal.as_path());
        assert_eq!(carve_out.kind(), ReadOnlyKind::Literal);
        assert_eq!(carve_out.presence(), Presence::Absent);

        let err = policy
            .with_read_only([(absent_subpath.clone(), ReadOnlyKind::Subpath)])
            .unwrap_err();
        match err {
            PolicyError::RootUnresolvable { root: bad, kind } => {
                assert_eq!(bad, absent_subpath);
                assert_eq!(kind, std::io::ErrorKind::NotFound);
            }
            other => panic!("expected RootUnresolvable, got {other:?}"),
        }
    }

    /// Review finding 3, unit half. A `Literal` on a symlink whose target is INSIDE a writable
    /// root produces TWO carve-outs: the link's own name (protects it even after `rm` +
    /// recreate — the enforcement half of this claim is
    /// `enforcement.rs::literal_symlink_carve_out_survives_replacement`) and, additionally, its
    /// current resolved target. Both are recorded as `Presence::File`.
    #[cfg(unix)]
    #[test]
    fn with_read_only_literal_symlink_protects_name_and_target_when_target_is_inside_roots() {
        let tmp = TempDir::new("literal-symlink-inside");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let sub = root.join("cfg");
        std::fs::create_dir(&sub).unwrap();
        let target = sub.join("heph.toml");
        std::fs::write(&target, "original\n").unwrap();
        let link = root.join("hephaestus.toml");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let policy = SandboxPolicy::new([root.clone()])
            .unwrap()
            .with_read_only([(link.clone(), ReadOnlyKind::Literal)])
            .unwrap();

        let expected_link = std::fs::canonicalize(&root)
            .unwrap()
            .join("hephaestus.toml");
        let expected_target = std::fs::canonicalize(&target).unwrap();
        assert_ne!(expected_link, expected_target);

        let carve_outs = policy.read_only_paths();
        assert_eq!(carve_outs.len(), 2, "carve-outs were: {carve_outs:?}");
        // The link's own entry is `Presence::Symlink`, not `File` (re-review item A) — that is
        // exactly what tells `bwrap.rs` never to bind this entry by name. The separately
        // protected TARGET is an ordinary file, so it stays `Presence::File`.
        assert!(
            carve_outs
                .iter()
                .any(|c| c.as_path() == expected_link.as_path()
                    && c.kind() == ReadOnlyKind::Literal
                    && c.presence() == Presence::Symlink),
            "missing the link's own name as a Symlink literal: {carve_outs:?}"
        );
        assert!(
            carve_outs
                .iter()
                .any(|c| c.as_path() == expected_target.as_path()
                    && c.kind() == ReadOnlyKind::Literal
                    && c.presence() == Presence::File),
            "missing the resolved target as a File literal: {carve_outs:?}"
        );
    }

    /// Review finding 3, unit half. A `Literal` on a symlink whose target resolves OUTSIDE every
    /// writable root does not error — it is already read-only there — and only the link's own
    /// name is carved out. Before this fix, `with_read_only` fully `canonicalize`d the literal
    /// (following the symlink) and rejected the RESULT as `CarveOutOutsideRoots`, so a sandboxed
    /// command could fail every subsequent Auto turn just by repointing a carved-out symlink
    /// outside the writable roots.
    #[cfg(unix)]
    #[test]
    fn with_read_only_literal_symlink_target_outside_roots_is_skipped_not_errored() {
        let tmp = TempDir::new("literal-symlink-outside");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let target = outside.join("real.toml");
        std::fs::write(&target, "original\n").unwrap();
        let link = root.join("hephaestus.toml");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let policy = SandboxPolicy::new([root.clone()])
            .unwrap()
            .with_read_only([(link.clone(), ReadOnlyKind::Literal)])
            .unwrap();

        let expected_link = std::fs::canonicalize(&root)
            .unwrap()
            .join("hephaestus.toml");
        let carve_outs = policy.read_only_paths();
        assert_eq!(
            carve_outs.len(),
            1,
            "only the link's own name should be carved out: {carve_outs:?}"
        );
        assert_eq!(carve_outs[0].as_path(), expected_link.as_path());
        assert_eq!(carve_outs[0].kind(), ReadOnlyKind::Literal);
    }

    /// Review finding 3, unit half. A broken symlink (its target does not resolve) is protected
    /// by name only, same as an ordinary present literal — `canonicalize_literal` must not error
    /// out just because the target cannot be resolved.
    #[cfg(unix)]
    #[test]
    fn with_read_only_literal_broken_symlink_protects_name_only() {
        let tmp = TempDir::new("literal-symlink-broken");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let link = root.join("hephaestus.toml");
        std::os::unix::fs::symlink(root.join("does-not-exist"), &link).unwrap();

        let policy = SandboxPolicy::new([root.clone()])
            .unwrap()
            .with_read_only([(link.clone(), ReadOnlyKind::Literal)])
            .unwrap();

        let expected_link = std::fs::canonicalize(&root)
            .unwrap()
            .join("hephaestus.toml");
        let carve_outs = policy.read_only_paths();
        assert_eq!(carve_outs.len(), 1, "carve-outs were: {carve_outs:?}");
        assert_eq!(carve_outs[0].as_path(), expected_link.as_path());
        // Re-review item A: a symlink's own entry — broken or not — is `Presence::Symlink`,
        // never `File`.
        assert_eq!(carve_outs[0].presence(), Presence::Symlink);
    }

    /// Review finding 1/2 support. `is_directory` distinguishes a directory `.git` from a
    /// gitfile (a linked worktree's or submodule's `gitdir:` pointer) — the classification
    /// `core::sandboxed`'s Auto carve-out logic needs before it knows whether probing
    /// `config`/`hooks` inside it makes sense at all.
    #[test]
    fn is_directory_distinguishes_dir_from_file() {
        let tmp = TempDir::new("is-directory");
        let dir = tmp.path().join("a-directory");
        std::fs::create_dir(&dir).unwrap();
        let file = tmp.path().join("a-file");
        std::fs::write(&file, "gitdir: /elsewhere\n").unwrap();

        assert!(is_directory(&dir).unwrap());
        assert!(!is_directory(&file).unwrap());
    }

    /// Review finding 2 support. `ensure_dir` creates an absent directory (so a subsequent
    /// `Subpath` carve-out request finds something to protect), is idempotent when it already
    /// exists, and never panics or surfaces an error type — it is deliberately best-effort.
    #[test]
    fn ensure_dir_creates_and_is_idempotent() {
        let tmp = TempDir::new("ensure-dir");
        let hooks = tmp.path().join("hooks");
        assert!(!hooks.exists());

        ensure_dir(&hooks);
        assert!(hooks.is_dir());

        // Idempotent: calling again on an already-present directory does nothing surprising.
        ensure_dir(&hooks);
        assert!(hooks.is_dir());
    }
}
