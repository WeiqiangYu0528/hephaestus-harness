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
    /// measured) — bwrap has no equivalent and skips it instead (`bwrap.rs`). A path that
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

            let (canonical, presence) = match kind {
                ReadOnlyKind::Subpath => {
                    let canonical = std::fs::canonicalize(&path).map_err(|e| {
                        PolicyError::RootUnresolvable {
                            root: path,
                            kind: e.kind(),
                        }
                    })?;
                    let presence = presence_of(&canonical)?;
                    (canonical, presence)
                }
                ReadOnlyKind::Literal => canonicalize_literal(&path)?,
            };

            if !self
                .writable_roots
                .iter()
                .any(|root| canonical.starts_with(root.as_path()))
            {
                return Err(PolicyError::CarveOutOutsideRoots { path: canonical });
            }

            built.push(ReadOnlyPath {
                path: canonical,
                kind,
                presence,
            });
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

/// Canonicalizes a [`ReadOnlyKind::Literal`] carve-out that may not exist: if `path` itself
/// canonicalizes, that is the answer, present as a file or directory. If it does not exist
/// (`NotFound`), its *parent* is canonicalized instead and the file name re-appended — so an
/// absent `hephaestus.toml`/`.mcp.json` still gets a canonical path to deny on Seatbelt (spec
/// §7.1). Any other canonicalize failure (including the parent's) is `RootUnresolvable`.
fn canonicalize_literal(path: &Path) -> Result<(PathBuf, Presence), PolicyError> {
    match std::fs::canonicalize(path) {
        Ok(canonical) => {
            let presence = presence_of(&canonical)?;
            Ok((canonical, presence))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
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
            Ok((canonical_parent.join(file_name), Presence::Absent))
        }
        Err(e) => Err(PolicyError::RootUnresolvable {
            root: path.to_path_buf(),
            kind: e.kind(),
        }),
    }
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
    /// A regular file (or a non-directory of some other kind) existed at this path.
    File,
    /// A directory existed at this path.
    Directory,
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
}
