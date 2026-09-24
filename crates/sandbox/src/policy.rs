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
            network: Network::Uncontrolled,
            reads: Reads::Unrestricted,
        })
    }

    /// No writable roots: every file write is denied. Identical to `new([])`, named because
    /// "read only" is the intent and an empty vector does not say so.
    pub fn read_only() -> Self {
        Self {
            writable_roots: Vec::new(),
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
}
