//! The shared instruction-file reader family (skills.md §1.2, Ruling S2): *"the shared seam is
//! `hephaestus_core::instructions` — the `FsOperations`-taking instruction-file reader family
//! that `prompt.rs::read_project_instructions` is the first member of."* Skills adds root-chain
//! resolution to it (skills.md §3); memory, when its spec lands, extends the same module rather
//! than opening a second file-reading path in `server`.
//!
//! Three pieces, in increasing order of what they know:
//!
//! - [`Root`] + [`RootChain::resolve`] — a **pure**, no-IO function from an already-resolved
//!   project root, an optional home directory, and a caller-named leaf, to the six ranked
//!   parent directories skills.md §3.1 defines. The chain owns the six ranked *parents*; the
//!   caller names what hangs off each one (`"skills"`, a directory; `"MEMORY.md"`, a file).
//! - [`resolve_for_cwd`] — the one IO-taking item in the pair: walks `cwd` up to its project
//!   root via [`hephaestus_tools::roots::project_root`], then calls [`RootChain::resolve`].
//!   This is what `server` calls.
//! - [`read_text`] — one capped, lossy-UTF-8, never-panicking file read whose absence,
//!   oversize, and unreadability are all values, never an `Err` (skills.md §2.5's honesty
//!   doctrine, applied to a single read rather than a directory walk).
//!
//! No function here names `std::fs` (Global Constraint 4): every read goes through
//! `&dyn FsOperations`, exactly as `prompt.rs::read_project_instructions` — the precedent this
//! module was factored out of — already did.

use std::path::{Path, PathBuf};

use hephaestus_tools::FsOperations;
use hephaestus_tools::ops::FileKind;

/// A ranked, scoped directory identity: project vs. global, and within each scope, Hephaestus's
/// own native directory vs. the two interop conventions (skills.md §3.1).
///
/// `rank()` below is an explicit method, not `#[derive(PartialOrd, Ord)]` — reordering these
/// variants (say, to group them differently for readability) must not silently reorder
/// precedence. Only editing `rank()` can change which root wins.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Root {
    /// `<project_root>/.hephaestus/<leaf>` — rank 0. design.md 4.1's project config directory,
    /// the most specific thing a user can write.
    ProjectNative,
    /// `<project_root>/.claude/<leaf>` — rank 1. design.md 3.9/3.11's interop goal, the largest
    /// existing corpus of skills.
    ProjectClaude,
    /// `<project_root>/.agents/<leaf>` — rank 2. The cross-harness convention six of ten
    /// surveyed harnesses use.
    ProjectAgents,
    /// `<home>/.config/hephaestus/<leaf>` — rank 3. design.md 4.1's global config directory.
    GlobalNative,
    /// `<home>/.claude/<leaf>` — rank 4. pi and jcode both point at exactly this path.
    GlobalClaude,
    /// `<home>/.agents/<leaf>` — rank 5. The global half of `ProjectAgents`'s convention.
    GlobalAgents,
}

impl Root {
    /// Rank 0 wins; project beats global, and within a scope native beats interop
    /// (skills.md §3.1, Ruling S7). Explicit rather than derived from declaration order, so a
    /// future reordering of the variants above cannot silently reorder precedence.
    pub fn rank(&self) -> u8 {
        match self {
            Root::ProjectNative => 0,
            Root::ProjectClaude => 1,
            Root::ProjectAgents => 2,
            Root::GlobalNative => 3,
            Root::GlobalClaude => 4,
            Root::GlobalAgents => 5,
        }
    }
}

/// One resolved root: the [`Root`] it came from, and the leaf-joined path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRoot {
    /// Which ranked, scoped identity this path was resolved from.
    pub root: Root,
    /// `<root's parent directory>/<leaf>` — the caller's leaf joined onto that parent.
    pub path: PathBuf,
}

/// The six-root precedence chain (skills.md §3.1, Ruling S7).
pub struct RootChain;

impl RootChain {
    /// Resolve the six ranked roots, in rank order, against an **already-resolved** project
    /// root, an optional home directory, and a caller-named leaf (skills.md §1.2's revised,
    /// three-argument signature — the third parameter is the point: without it, a caller other
    /// than skills has no way to reach its own leaf through this shared seam).
    ///
    /// Pure: no IO, no fallible path. `project_root` is the caller's job precisely so this
    /// function can stay that way — resolving it needs `&dyn FsOperations` (`resolve_for_cwd`
    /// below does that walk).
    ///
    /// `home: None` yields the three project roots only — a value, not an error: many
    /// environments (a container, a test) have no discoverable home directory, and that is an
    /// ordinary case, not a failure one.
    pub fn resolve(project_root: &Path, home: Option<&Path>, leaf: &str) -> Vec<ResolvedRoot> {
        let mut roots = Vec::with_capacity(6);

        roots.push(ResolvedRoot {
            root: Root::ProjectNative,
            path: project_root.join(".hephaestus").join(leaf),
        });
        roots.push(ResolvedRoot {
            root: Root::ProjectClaude,
            path: project_root.join(".claude").join(leaf),
        });
        roots.push(ResolvedRoot {
            root: Root::ProjectAgents,
            path: project_root.join(".agents").join(leaf),
        });

        if let Some(home) = home {
            roots.push(ResolvedRoot {
                root: Root::GlobalNative,
                path: home.join(".config").join("hephaestus").join(leaf),
            });
            roots.push(ResolvedRoot {
                root: Root::GlobalClaude,
                path: home.join(".claude").join(leaf),
            });
            roots.push(ResolvedRoot {
                root: Root::GlobalAgents,
                path: home.join(".agents").join(leaf),
            });
        }

        roots
    }
}

/// The only IO-taking item in this pair: resolves `cwd`'s project root
/// (`hephaestus_tools::roots::project_root` — the nearest `.git` ancestor, falling back to
/// `cwd`, skills.md §3.1's Ruling S7 as revised) and then calls [`RootChain::resolve`] against
/// it. This is what `server` calls; `RootChain::resolve` itself never sees a raw `cwd`.
pub fn resolve_for_cwd(
    fs: &dyn FsOperations,
    cwd: &Path,
    home: Option<&Path>,
    leaf: &str,
) -> Vec<ResolvedRoot> {
    let project_root = hephaestus_tools::roots::project_root(fs, cwd);
    RootChain::resolve(&project_root, home, leaf)
}

/// The result of one capped, lossy-UTF-8 file read (skills.md §2.5's honesty doctrine, applied
/// to a single file). Every variant is a value the caller can act on directly — never an `Err`
/// a caller has to unwrap or route around.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadOutcome {
    /// The file was read and lossily decoded as UTF-8 (replacement characters for anything
    /// that was not valid UTF-8, never a rejection).
    Present(String),
    /// Nothing exists at this path.
    Absent,
    /// The file exists and could, in principle, be read, but its size exceeds `cap`. Carries
    /// the real byte count, not just "too big".
    TooLarge {
        /// The file's actual size in bytes.
        bytes: usize,
    },
    /// The path exists but is not a plain file (a directory, most commonly), or the read
    /// failed for some other reason (permissions, ...). Carries the OS error kind as text.
    Unreadable {
        /// `format!("{:?}", io::Error::kind())`, or the non-file `FileKind` when the path
        /// exists but is not a regular file.
        io_kind: String,
    },
}

/// One capped, lossy-UTF-8, never-panicking read. Reports absence as [`ReadOutcome::Absent`]
/// and oversize as [`ReadOutcome::TooLarge`] — both values, never an `Err` — so "why isn't my
/// file loading" has exactly one honest answer across every caller of this seam (skills.md
/// §1.2's shared-seam table).
///
/// Checks size via `stat` before reading, so an over-cap file is never fully read into memory
/// just to be discarded; `read_file`'s own result is re-checked afterward only to stay honest
/// in the (benign) race where the file grew between the two calls.
pub fn read_text(fs: &dyn FsOperations, path: &Path, cap: usize) -> ReadOutcome {
    let meta = match fs.stat(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return ReadOutcome::Absent,
        Err(err) => {
            return ReadOutcome::Unreadable {
                io_kind: format!("{:?}", err.kind()),
            };
        }
    };

    if meta.kind != FileKind::File {
        return ReadOutcome::Unreadable {
            io_kind: format!("{:?}", meta.kind),
        };
    }

    if meta.len as usize > cap {
        return ReadOutcome::TooLarge {
            bytes: meta.len as usize,
        };
    }

    match fs.read_file(path) {
        Ok(bytes) => {
            if bytes.len() > cap {
                return ReadOutcome::TooLarge { bytes: bytes.len() };
            }
            ReadOutcome::Present(String::from_utf8_lossy(&bytes).into_owned())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => ReadOutcome::Absent,
        Err(err) => ReadOutcome::Unreadable {
            io_kind: format!("{:?}", err.kind()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- a minimal FsOperations test double, local to this module (same rationale as
    // prompt.rs's own copy: `hephaestus_tools::testutil` is `pub(crate)` to that crate,
    // unreachable from here) ----

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("hephaestus-core-instructions-{label}-{pid}-{n}"));
            std::fs::create_dir_all(&path).expect("create TempDir");
            TempDir { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn mkdir(&self, rel: &str) -> PathBuf {
            let full = self.path.join(rel);
            std::fs::create_dir_all(&full).expect("create TempDir fixture dir");
            full
        }

        fn write(&self, rel: &str, contents: &[u8]) -> PathBuf {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).expect("create TempDir fixture parent");
            }
            std::fs::write(&full, contents).expect("write TempDir fixture");
            full
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    // ---- 1: root_chain_resolve_is_pure_and_matches_skills_md_3_1s_order ----

    #[test]
    fn root_chain_resolve_is_pure_and_matches_skills_md_3_1s_order() {
        let project_root = Path::new("/repo");
        let home = Path::new("/home/user");

        let resolved = RootChain::resolve(project_root, Some(home), "skills");

        let expected = vec![
            ResolvedRoot {
                root: Root::ProjectNative,
                path: PathBuf::from("/repo/.hephaestus/skills"),
            },
            ResolvedRoot {
                root: Root::ProjectClaude,
                path: PathBuf::from("/repo/.claude/skills"),
            },
            ResolvedRoot {
                root: Root::ProjectAgents,
                path: PathBuf::from("/repo/.agents/skills"),
            },
            ResolvedRoot {
                root: Root::GlobalNative,
                path: PathBuf::from("/home/user/.config/hephaestus/skills"),
            },
            ResolvedRoot {
                root: Root::GlobalClaude,
                path: PathBuf::from("/home/user/.claude/skills"),
            },
            ResolvedRoot {
                root: Root::GlobalAgents,
                path: PathBuf::from("/home/user/.agents/skills"),
            },
        ];

        assert_eq!(resolved, expected);

        // Purity: the same call again produces byte-identical output.
        assert_eq!(
            RootChain::resolve(project_root, Some(home), "skills"),
            resolved
        );

        // Rank order matches array order, and is monotonically increasing.
        let ranks: Vec<u8> = resolved.iter().map(|r| r.root.rank()).collect();
        assert_eq!(ranks, vec![0, 1, 2, 3, 4, 5]);
    }

    // ---- 1b: the same call with the memory leaf yields the six memory paths ----

    #[test]
    fn root_chain_resolve_with_memory_leaf_yields_the_six_memory_paths() {
        let project_root = Path::new("/repo");
        let home = Path::new("/home/user");

        let resolved = RootChain::resolve(project_root, Some(home), "MEMORY.md");

        let expected_paths = vec![
            PathBuf::from("/repo/.hephaestus/MEMORY.md"),
            PathBuf::from("/repo/.claude/MEMORY.md"),
            PathBuf::from("/repo/.agents/MEMORY.md"),
            PathBuf::from("/home/user/.config/hephaestus/MEMORY.md"),
            PathBuf::from("/home/user/.claude/MEMORY.md"),
            PathBuf::from("/home/user/.agents/MEMORY.md"),
        ];

        let paths: Vec<PathBuf> = resolved.into_iter().map(|r| r.path).collect();
        assert_eq!(paths, expected_paths);
    }

    // ---- 1c: resolve_for_cwd walks to the project root, and falls back to cwd ----

    #[test]
    fn resolve_for_cwd_finds_the_repositorys_roots_from_a_nested_cwd() {
        let fs = hephaestus_tools::LocalFsOperations;
        let repo = TempDir::new("resolve-for-cwd-repo");
        std::fs::create_dir_all(repo.path().join(".git")).expect("create .git dir");
        let nested = repo.mkdir("crates/vcs");

        let resolved = resolve_for_cwd(&fs, &nested, None, "skills");

        assert_eq!(
            resolved[0].path,
            repo.path().join(".hephaestus").join("skills")
        );
        assert_eq!(resolved.len(), 3, "home: None yields three roots");
    }

    #[test]
    fn resolve_for_cwd_falls_back_to_cwd_itself_when_no_git_ancestor_exists() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("resolve-for-cwd-no-git");
        let nested = dir.mkdir("a/b");

        let resolved = resolve_for_cwd(&fs, &nested, None, "skills");

        assert_eq!(resolved[0].path, nested.join(".hephaestus").join("skills"));
    }

    // ---- 2: home: None yields three roots ----

    #[test]
    fn home_none_yields_three_project_roots_only() {
        let resolved = RootChain::resolve(Path::new("/repo"), None, "skills");
        assert_eq!(resolved.len(), 3);
        assert_eq!(
            resolved.iter().map(|r| r.root).collect::<Vec<_>>(),
            vec![
                Root::ProjectNative,
                Root::ProjectClaude,
                Root::ProjectAgents
            ]
        );
    }

    // ---- 3: read_text's honesty vocabulary ----

    #[test]
    fn read_text_on_a_missing_file_is_absent() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("read-text-absent");
        let missing = dir.path().join("nope.md");

        assert_eq!(read_text(&fs, &missing, 1024), ReadOutcome::Absent);
    }

    #[test]
    fn read_text_on_a_directory_is_unreadable() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("read-text-directory");
        let sub = dir.mkdir("a-directory");

        match read_text(&fs, &sub, 1024) {
            ReadOutcome::Unreadable { .. } => {}
            other => panic!("expected Unreadable for a directory, got {other:?}"),
        }
    }

    #[test]
    fn read_text_on_an_over_cap_file_is_too_large_with_the_real_byte_count() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("read-text-too-large");
        let contents = "x".repeat(100);
        let path = dir.write("big.md", contents.as_bytes());

        assert_eq!(
            read_text(&fs, &path, 10),
            ReadOutcome::TooLarge { bytes: 100 }
        );
    }

    #[test]
    fn read_text_on_invalid_utf8_is_present_with_replacement_characters() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("read-text-invalid-utf8");
        // 0xFF is never valid UTF-8 on its own.
        let path = dir.write("bad.md", &[b'h', b'i', 0xFF, b'!']);

        match read_text(&fs, &path, 1024) {
            ReadOutcome::Present(text) => {
                assert!(
                    text.contains('\u{FFFD}'),
                    "expected a replacement character, got {text:?}"
                );
                assert!(
                    text.starts_with("hi"),
                    "expected the valid prefix preserved, got {text:?}"
                );
            }
            other => panic!("expected Present for lossily-decodable content, got {other:?}"),
        }
    }

    #[test]
    fn read_text_under_cap_is_present_with_exact_contents() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("read-text-present");
        let path = dir.write("small.md", b"hello");

        assert_eq!(
            read_text(&fs, &path, 1024),
            ReadOutcome::Present("hello".to_string())
        );
    }
}
