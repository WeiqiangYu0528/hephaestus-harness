//! `discover` — the walk across the six ranked roots, precedence, shadowing and the two caps
//! (docs/plans/skills-plan.md Task 5, docs/design/skills.md §3).
//!
//! This is the only production constructor of a [`SkillIndex`] (`mod.rs`'s own doc says so).
//! Everything here reads through `&dyn FsOperations` (Global Constraint 4) — no `std::fs`
//! outside `#[cfg(test)]` fixtures — and every failure a candidate directory can hit becomes a
//! [`SkipReason`] value, never a `Result` a caller has to route around (Global Constraint 12).

use std::collections::BTreeMap;
use std::path::Path;

use hephaestus_tools::FsOperations;
use hephaestus_tools::ops::FileKind;

use crate::config::{
    SKILL_BODY_MAX_BYTES, SKILL_COUNT_MAX, SKILL_DESCRIPTION_MAX_BYTES, SKILL_DIR_SCAN_MAX_ENTRIES,
};
use crate::instructions::{self, ReadOutcome};
use crate::skills::frontmatter;
use crate::skills::{ScannedRoot, Skill, SkillIndex, SkillRoot, SkillSkipped, SkipReason};

/// Scan the six ranked roots (skills.md §3.1, Ruling S7 as revised) and build a [`SkillIndex`].
///
/// Roots come from [`instructions::resolve_for_cwd`] with leaf `"skills"` — so the three
/// project-scoped roots hang off `hephaestus_tools::roots::project_root(fs, cwd)`, not off the
/// raw `cwd` — exactly as memory.md §3.2 resolves its own leaf against the same walk (skills.md
/// §3.1's whole point). `home: None` yields the three project roots only, matching
/// `RootChain::resolve`'s own documented behaviour; a caller that wants the three global roots
/// too must supply a `home`.
///
/// **Total.** Every input, including a `cwd` with no `.git` ancestor at all and no roots on
/// disk, produces a `SkillIndex` — never a panic and never an `Err`.
///
/// ## The walk, root by root
///
/// For each of the six (or three) roots, in rank order:
///
/// 1. `read_dir` the root. Any failure — the directory does not exist, or any other IO error —
///    collapses to `ScannedRoot { exists: false, .. }` (Global Constraint 12: a missing root is
///    a value, not a skip, and `ScannedRoot` carries no error state to distinguish "missing"
///    from "unreadable for some other reason", so this is the honest fold).
/// 2. Entries beyond [`SKILL_DIR_SCAN_MAX_ENTRIES`] are not looked at; `ScannedRoot::truncated`
///    says so. `FsOperations::read_dir`'s own doc promises entries "sorted by name" — this
///    function relies on that promise rather than re-sorting (Global Constraint 9).
/// 3. Every entry whose kind is `Dir` or `Symlink` (a symlinked skill directory is *followed* —
///    skills.md §3.2 — `read_dir` reports its own kind without following, so `Symlink` is a
///    candidate exactly like `Dir`; the subsequent `stat` inside `SKILL.md`'s read does the
///    following) is a skill candidate. A `File`/`Other` entry is neither a skill nor a skip —
///    it was never a directory to begin with.
/// 4. `<root>/<entry>/SKILL.md` is read once, capped generously (`SKILL_BODY_MAX_BYTES +
///    SKILL_DESCRIPTION_MAX_BYTES` — see the note on `read_cap` below), parsed, and validated:
///    name-equals-directory (Ruling S3), the slug regex, the description cap, the body cap.
/// 5. A validated candidate whose name a lower-numbered (higher-precedence) root already listed
///    is `SkipReason::Shadowed { by_root }`. Otherwise, once [`SKILL_COUNT_MAX`] listed skills
///    have already been accepted, it is skipped too (see the note on that cap below). Otherwise
///    it is listed.
///
/// `listed` is sorted by name and `skipped` by `(root_rank, name)` once the whole walk is done
/// (skills.md §3.2) — the scan itself does not need to visit roots or names in that order, only
/// the returned `SkillIndex` does.
///
/// ## `read_cap`, a derived bound with no seventh constant
///
/// skills.md §2.6 defines five caps and none of them is "how large may `SKILL.md` be before it
/// is read at all" — `SKILL_BODY_MAX_BYTES` bounds the body *after* the frontmatter fence, not
/// the whole file. Reading the whole file with no cap at all (`usize::MAX`, as
/// `prompt.rs::read_project_instructions` does for `AGENTS.md`/`CLAUDE.md`) would mean a
/// pathologically large `SKILL.md` is fully loaded into memory before this function can decide
/// to reject it — exactly what [`instructions::read_text`]'s stat-before-read design exists to
/// avoid. This function instead caps the whole-file read at
/// `SKILL_BODY_MAX_BYTES + SKILL_DESCRIPTION_MAX_BYTES`: generous enough that no legitimate
/// skill (description within its cap, body within its cap) is ever spuriously rejected before
/// parsing gets a chance to compute the real, field-scoped byte counts
/// `SkipReason::DescriptionTooLong`/`BodyTooLarge` carry — those counts always come from
/// `frontmatter.description.len()`/`frontmatter.body.len()`, measured *after* a successful
/// parse, never from this outer cap. A `SKILL.md` so large it exceeds even this generous outer
/// cap is reported as `BodyTooLarge` with the whole file's byte count, an acknowledged
/// imprecision for a case no test exercises (this outer cap is not itself a `pub const`, so it
/// carries no `PROVENANCE:` comment — it is derived arithmetic on two constants that do).
///
/// ## The `SKILL_COUNT_MAX` cap
///
/// A candidate that is otherwise entirely valid but arrives after the index already holds
/// `SKILL_COUNT_MAX` listed skills is `SkipReason::IndexFull { cap }` — see
/// docs/plans/skills-plan.md Amendment 11 for how this variant was added and why the earlier
/// `Unreadable { io_kind }` stand-in was a lie about an unreadable file.
pub fn discover(fs: &dyn FsOperations, cwd: &Path, home: Option<&Path>) -> SkillIndex {
    let roots = instructions::resolve_for_cwd(fs, cwd, home, "skills");
    let read_cap = SKILL_BODY_MAX_BYTES.saturating_add(SKILL_DESCRIPTION_MAX_BYTES);

    let mut listed: Vec<Skill> = Vec::new();
    let mut skipped: Vec<SkillSkipped> = Vec::new();
    let mut roots_scanned: Vec<ScannedRoot> = Vec::with_capacity(roots.len());
    // The winner table (Global Constraint 9): a name-keyed `BTreeMap`, never a `HashMap`. Only
    // ever read back through `.get`, so its own iteration order is irrelevant — it exists for
    // exact-match shadow detection, not for producing an ordered sequence.
    let mut winners: BTreeMap<String, SkillRoot> = BTreeMap::new();

    for resolved in &roots {
        let entries = match fs.read_dir(&resolved.path) {
            Ok(entries) => entries,
            Err(_) => {
                roots_scanned.push(ScannedRoot {
                    root: resolved.root,
                    path: resolved.path.clone(),
                    exists: false,
                    entries_seen: 0,
                    truncated: false,
                });
                continue;
            }
        };

        let truncated = entries.len() > SKILL_DIR_SCAN_MAX_ENTRIES;
        let scanned_entries = &entries[..entries.len().min(SKILL_DIR_SCAN_MAX_ENTRIES)];
        roots_scanned.push(ScannedRoot {
            root: resolved.root,
            path: resolved.path.clone(),
            exists: true,
            entries_seen: scanned_entries.len(),
            truncated,
        });

        for entry in scanned_entries {
            if entry.kind != FileKind::Dir && entry.kind != FileKind::Symlink {
                // Not a directory (or a symlink that might resolve to one) — never a skill
                // candidate at all, so not even a skip (skills.md §3.2's "one level deep").
                continue;
            }

            let dir_name = entry.name.to_string_lossy().into_owned();
            let dir_path = resolved.path.join(&entry.name);
            let skill_md_path = dir_path.join("SKILL.md");

            let text = match instructions::read_text(fs, &skill_md_path, read_cap) {
                ReadOutcome::Present(text) => text,
                ReadOutcome::Absent => {
                    // No `SKILL.md` at all inside this directory: the directory is not a skill
                    // candidate in the first place (skills-plan.md Amendment 12) — the same
                    // spirit as "a missing root is not a skip" (`ScannedRoot`'s own doc). It is
                    // ignored silently: no listed entry, no `SkillSkipped` entry. `NoFrontmatter`
                    // is reserved for a *present* `SKILL.md` with no `---` fence at byte 0.
                    continue;
                }
                ReadOutcome::TooLarge { bytes } => {
                    skipped.push(SkillSkipped {
                        name: dir_name,
                        root: resolved.root,
                        path: dir_path,
                        reason: SkipReason::BodyTooLarge { bytes },
                    });
                    continue;
                }
                ReadOutcome::Unreadable { io_kind } => {
                    skipped.push(SkillSkipped {
                        name: dir_name,
                        root: resolved.root,
                        path: dir_path,
                        reason: SkipReason::Unreadable { io_kind },
                    });
                    continue;
                }
            };

            let fm = match frontmatter::parse(&text) {
                Ok(fm) => fm,
                Err(reason) => {
                    // The parser never reached a `name` here (every `Err` arm of `parse` fires
                    // before `name`/`description` are both resolved) — "name-or-dirname" means
                    // the directory's own name (`mod.rs`'s doc on `SkillSkipped::name`).
                    skipped.push(SkillSkipped {
                        name: dir_name,
                        root: resolved.root,
                        path: dir_path,
                        reason,
                    });
                    continue;
                }
            };

            // From here on, the parser reached a `name` — every further skip uses
            // `fm.name`, not `dir_name`, per `SkillSkipped::name`'s "name-or-dirname" rule.

            if fm.name != dir_name {
                skipped.push(SkillSkipped {
                    name: fm.name.clone(),
                    root: resolved.root,
                    path: dir_path,
                    reason: SkipReason::NameMismatch { declared: fm.name },
                });
                continue;
            }

            if !is_valid_slug(&fm.name) {
                skipped.push(SkillSkipped {
                    name: fm.name.clone(),
                    root: resolved.root,
                    path: dir_path,
                    reason: SkipReason::NameNotSlug { name: fm.name },
                });
                continue;
            }

            if fm.description.len() > SKILL_DESCRIPTION_MAX_BYTES {
                skipped.push(SkillSkipped {
                    name: fm.name,
                    root: resolved.root,
                    path: dir_path,
                    reason: SkipReason::DescriptionTooLong {
                        bytes: fm.description.len(),
                    },
                });
                continue;
            }

            if fm.body.len() > SKILL_BODY_MAX_BYTES {
                skipped.push(SkillSkipped {
                    name: fm.name,
                    root: resolved.root,
                    path: dir_path,
                    reason: SkipReason::BodyTooLarge {
                        bytes: fm.body.len(),
                    },
                });
                continue;
            }

            if let Some(&by_root) = winners.get(&fm.name) {
                skipped.push(SkillSkipped {
                    name: fm.name,
                    root: resolved.root,
                    path: dir_path,
                    reason: SkipReason::Shadowed { by_root },
                });
                continue;
            }

            if listed.len() >= SKILL_COUNT_MAX {
                skipped.push(SkillSkipped {
                    name: fm.name,
                    root: resolved.root,
                    path: dir_path,
                    reason: SkipReason::IndexFull {
                        cap: SKILL_COUNT_MAX,
                    },
                });
                continue;
            }

            let disallowed_tools_present =
                fm.unparsed_keys.iter().any(|key| key == "disallowed-tools");

            winners.insert(fm.name.clone(), resolved.root);
            listed.push(Skill {
                name: fm.name,
                description: fm.description,
                root: resolved.root,
                path: dir_path,
                unparsed_keys: fm.unparsed_keys,
                disallowed_tools_present,
            });
        }
    }

    listed.sort_by(|a, b| a.name.cmp(&b.name));
    skipped.sort_by(|a, b| (a.root.rank(), &a.name).cmp(&(b.root.rank(), &b.name)));

    SkillIndex {
        listed,
        skipped,
        roots_scanned,
    }
}

/// Hand-rolled check against `^[a-z0-9][a-z0-9-]{0,63}$` — **no regex crate** (Global
/// Constraint 5). Operates byte-wise: every character the pattern accepts is single-byte ASCII,
/// so a name containing any multi-byte UTF-8 character is correctly rejected by the same
/// per-byte `is_ascii_lowercase()`/`is_ascii_digit()`/`== b'-'` checks, without needing to
/// special-case non-ASCII input first.
fn is_valid_slug(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    rest.iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::io;
    use std::path::PathBuf;

    use hephaestus_tools::ops::{DirEntry, FileMeta};

    // ---- a minimal, deterministic FsOperations test double (Task 5's own text: a
    // `BTreeMap<PathBuf, Vec<u8>>`-backed fake, local to this module's test submodule) ----
    //
    // `instructions.rs`'s own tests build no such fake — every one of its fixtures is a real
    // `TempDir` + `LocalFsOperations` (its tests' own comment: "`hephaestus_tools::testutil`
    // exists but is `pub(crate)` to that crate — unreachable from here"). There is nothing to
    // reuse via a shared helper, so this is a fresh fake, exactly as Task 5 asks for: the
    // six-root precedence table needs many small files at precisely-controlled paths, which a
    // real temp directory can do too but far more expensively for a fixture this shaped.

    struct FakeFs {
        files: BTreeMap<PathBuf, Vec<u8>>,
        dirs: BTreeSet<PathBuf>,
    }

    impl FakeFs {
        fn new() -> Self {
            FakeFs {
                files: BTreeMap::new(),
                dirs: BTreeSet::new(),
            }
        }

        /// Register a file at `path` with `contents`, and every ancestor directory of `path` as
        /// an (empty, unless something else populates it) directory — so `read_dir` on any
        /// parent finds this file without a separate `with_dir` call.
        fn with_file(mut self, path: impl AsRef<Path>, contents: &str) -> Self {
            let path = path.as_ref().to_path_buf();
            self.register_ancestors(&path);
            self.files.insert(path, contents.as_bytes().to_vec());
            self
        }

        /// Register `path` itself (and every ancestor) as a directory, with no file at it —
        /// for an explicitly-empty directory, or for standing a directory in where a test wants
        /// `SKILL.md` itself to be a directory rather than a file.
        fn with_dir(mut self, path: impl AsRef<Path>) -> Self {
            let path = path.as_ref().to_path_buf();
            self.dirs.insert(path.clone());
            self.register_ancestors(&path);
            self
        }

        fn register_ancestors(&mut self, path: &Path) {
            let mut ancestor = path.parent();
            while let Some(dir) = ancestor {
                self.dirs.insert(dir.to_path_buf());
                ancestor = dir.parent();
            }
        }
    }

    impl FsOperations for FakeFs {
        fn read_file(&self, path: &Path) -> io::Result<Vec<u8>> {
            self.files
                .get(path)
                .cloned()
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        }

        fn write_file_atomic(&self, _path: &Path, _bytes: &[u8]) -> io::Result<()> {
            Err(io::Error::other("FakeFs is read-only"))
        }

        fn create_dir_all(&self, _path: &Path) -> io::Result<()> {
            Err(io::Error::other("FakeFs is read-only"))
        }

        fn stat(&self, path: &Path) -> io::Result<FileMeta> {
            if let Some(bytes) = self.files.get(path) {
                return Ok(FileMeta {
                    len: bytes.len() as u64,
                    kind: FileKind::File,
                });
            }
            if self.dirs.contains(path) {
                return Ok(FileMeta {
                    len: 0,
                    kind: FileKind::Dir,
                });
            }
            Err(io::Error::from(io::ErrorKind::NotFound))
        }

        fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
            if !self.dirs.contains(path) {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            let mut by_name: BTreeMap<OsString, FileKind> = BTreeMap::new();
            for file_path in self.files.keys() {
                if file_path.parent() == Some(path) {
                    by_name.insert(
                        file_path.file_name().expect("file has a name").to_owned(),
                        FileKind::File,
                    );
                }
            }
            for dir_path in &self.dirs {
                if dir_path.parent() == Some(path) {
                    by_name.insert(
                        dir_path.file_name().expect("dir has a name").to_owned(),
                        FileKind::Dir,
                    );
                }
            }
            // `FsOperations::read_dir`'s own doc promises entries sorted by name
            // (`crates/tools/src/ops/mod.rs`) — the fake must keep that promise too, since
            // `discover` relies on it rather than re-sorting (Global Constraint 9).
            let mut entries: Vec<DirEntry> = by_name
                .into_iter()
                .map(|(name, kind)| DirEntry { name, kind })
                .collect();
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(entries)
        }
    }

    fn skill_md(name: &str, description: &str) -> String {
        format!("---\nname: {name}\ndescription: {description}\n---\nBody for {name}.\n")
    }

    // ---- 1: the full precedence table — one name in all six roots, rank 0 wins, five
    // Shadowed entries name the winner ----

    #[test]
    fn full_precedence_table_rank_zero_wins_and_five_shadow_it() {
        let repo = Path::new("/repo");
        let home = Path::new("/home/user");
        let fs = FakeFs::new()
            .with_dir(repo.join(".git"))
            .with_file(
                repo.join(".hephaestus/skills/reviewer/SKILL.md"),
                &skill_md("reviewer", "Project native."),
            )
            .with_file(
                repo.join(".claude/skills/reviewer/SKILL.md"),
                &skill_md("reviewer", "Project claude."),
            )
            .with_file(
                repo.join(".agents/skills/reviewer/SKILL.md"),
                &skill_md("reviewer", "Project agents."),
            )
            .with_file(
                home.join(".config/hephaestus/skills/reviewer/SKILL.md"),
                &skill_md("reviewer", "Global native."),
            )
            .with_file(
                home.join(".claude/skills/reviewer/SKILL.md"),
                &skill_md("reviewer", "Global claude."),
            )
            .with_file(
                home.join(".agents/skills/reviewer/SKILL.md"),
                &skill_md("reviewer", "Global agents."),
            );

        let index = discover(&fs, repo, Some(home));

        assert_eq!(index.listed.len(), 1);
        assert_eq!(index.listed[0].name, "reviewer");
        assert_eq!(index.listed[0].root, SkillRoot::ProjectNative);
        assert_eq!(index.listed[0].description, "Project native.");

        assert_eq!(index.skipped.len(), 5);
        for skip in &index.skipped {
            assert_eq!(skip.name, "reviewer");
            assert_eq!(
                skip.reason,
                SkipReason::Shadowed {
                    by_root: SkillRoot::ProjectNative
                }
            );
        }
        let shadowed_roots: Vec<SkillRoot> = index.skipped.iter().map(|s| s.root).collect();
        assert_eq!(
            shadowed_roots,
            vec![
                SkillRoot::ProjectClaude,
                SkillRoot::ProjectAgents,
                SkillRoot::GlobalNative,
                SkillRoot::GlobalClaude,
                SkillRoot::GlobalAgents,
            ]
        );
    }

    // ---- 1b: a `.git` at <repo>, cwd <repo>/crates/vcs, finds <repo>/.hephaestus/skills/ and
    // NOT <repo>/crates/vcs/.hephaestus/skills/ ----

    #[test]
    fn project_roots_hang_off_project_root_not_raw_cwd() {
        let repo = Path::new("/repo");
        let nested_cwd = repo.join("crates/vcs");
        let fs = FakeFs::new()
            .with_dir(repo.join(".git"))
            .with_file(
                repo.join(".hephaestus/skills/at-repo-root/SKILL.md"),
                &skill_md("at-repo-root", "Lives at the repo root."),
            )
            .with_file(
                nested_cwd.join(".hephaestus/skills/at-nested-cwd/SKILL.md"),
                &skill_md("at-nested-cwd", "Would only be found by a raw-cwd walk."),
            );

        let index = discover(&fs, &nested_cwd, None);

        assert_eq!(index.listed.len(), 1);
        assert_eq!(index.listed[0].name, "at-repo-root");
        assert_eq!(
            index.listed[0].path,
            repo.join(".hephaestus/skills/at-repo-root")
        );
        // The nested `.hephaestus/skills/` was never one of the resolved roots at all, so its
        // skill is neither listed nor skipped — it was simply never looked at.
        assert!(index.skipped.is_empty());
    }

    // ---- 2: project beats global; native beats interop within a scope ----

    #[test]
    fn project_beats_global_and_native_beats_interop_within_a_scope() {
        let repo = Path::new("/repo");
        let home = Path::new("/home/user");
        let fs = FakeFs::new()
            .with_dir(repo.join(".git"))
            // "project-vs-global": defined at ProjectClaude (rank 1) and GlobalNative (rank 3)
            // — project must win even though native beats interop in general.
            .with_file(
                repo.join(".claude/skills/project-vs-global/SKILL.md"),
                &skill_md("project-vs-global", "Project claude."),
            )
            .with_file(
                home.join(".config/hephaestus/skills/project-vs-global/SKILL.md"),
                &skill_md("project-vs-global", "Global native."),
            )
            // "native-vs-interop": defined at GlobalNative (rank 3) and GlobalClaude (rank 4),
            // same scope — native must win.
            .with_file(
                home.join(".config/hephaestus/skills/native-vs-interop/SKILL.md"),
                &skill_md("native-vs-interop", "Global native."),
            )
            .with_file(
                home.join(".claude/skills/native-vs-interop/SKILL.md"),
                &skill_md("native-vs-interop", "Global claude."),
            );

        let index = discover(&fs, repo, Some(home));

        let winner = |name: &str| index.find(name).map(|s| s.root);
        assert_eq!(winner("project-vs-global"), Some(SkillRoot::ProjectClaude));
        assert_eq!(winner("native-vs-interop"), Some(SkillRoot::GlobalNative));
    }

    // ---- 3: a missing root is exists: false and produces no skip ----

    #[test]
    fn a_missing_root_is_exists_false_with_no_skip() {
        let repo = Path::new("/repo");
        // No `.git`, no `.hephaestus/`, nothing at all under `repo`.
        let fs = FakeFs::new().with_dir(repo);

        let index = discover(&fs, repo, None);

        assert!(index.listed.is_empty());
        assert!(index.skipped.is_empty());
        assert_eq!(
            index.roots_scanned.len(),
            3,
            "home: None yields three roots"
        );
        for scanned in &index.roots_scanned {
            assert!(!scanned.exists);
            assert_eq!(scanned.entries_seen, 0);
            assert!(!scanned.truncated);
        }
    }

    // ---- 4: NameMismatch carries the declared name ----

    #[test]
    fn name_mismatch_carries_the_declared_name() {
        let repo = Path::new("/repo");
        let fs = FakeFs::new().with_dir(repo.join(".git")).with_file(
            repo.join(".hephaestus/skills/code-review/SKILL.md"),
            &skill_md("totally-different-name", "Mismatched."),
        );

        let index = discover(&fs, repo, None);

        assert!(index.listed.is_empty());
        assert_eq!(index.skipped.len(), 1);
        assert_eq!(index.skipped[0].name, "totally-different-name");
        assert_eq!(
            index.skipped[0].reason,
            SkipReason::NameMismatch {
                declared: "totally-different-name".to_string()
            }
        );
    }

    // ---- 5: BodyTooLarge carries the real byte count ----

    #[test]
    fn body_too_large_carries_the_real_byte_count() {
        let repo = Path::new("/repo");
        let oversized_body = "x".repeat(SKILL_BODY_MAX_BYTES + 137);
        let text = format!(
            "---\nname: verbose\ndescription: A skill with a very long body.\n---\n{oversized_body}"
        );
        let fs = FakeFs::new()
            .with_dir(repo.join(".git"))
            .with_file(repo.join(".hephaestus/skills/verbose/SKILL.md"), &text);

        let index = discover(&fs, repo, None);

        assert!(index.listed.is_empty());
        assert_eq!(index.skipped.len(), 1);
        assert_eq!(
            index.skipped[0].reason,
            SkipReason::BodyTooLarge {
                bytes: oversized_body.len()
            }
        );
    }

    // ---- 6: Unreadable for a SKILL.md that is a directory ----

    #[test]
    fn unreadable_when_skill_md_is_itself_a_directory() {
        let repo = Path::new("/repo");
        let fs = FakeFs::new()
            .with_dir(repo.join(".git"))
            .with_dir(repo.join(".hephaestus/skills/broken/SKILL.md"));

        let index = discover(&fs, repo, None);

        assert!(index.listed.is_empty());
        assert_eq!(index.skipped.len(), 1);
        match &index.skipped[0].reason {
            SkipReason::Unreadable { io_kind } => assert_eq!(io_kind, "Dir"),
            other => panic!("expected Unreadable, got {other:?}"),
        }
    }

    // ---- 6b: a directory with no SKILL.md at all is not a candidate — no listed entry, no
    // skipped entry — but it still counts toward `entries_seen`, since that cap protects the
    // scan itself rather than describing what became of each entry (skills-plan.md Amendment
    // 12) ----

    #[test]
    fn absent_skill_md_is_not_a_candidate_but_still_counts_toward_entries_seen() {
        let repo = Path::new("/repo");
        let fs = FakeFs::new()
            .with_dir(repo.join(".git"))
            .with_dir(repo.join(".hephaestus/skills/not-a-skill"))
            .with_file(
                repo.join(".hephaestus/skills/real-skill/SKILL.md"),
                &skill_md("real-skill", "An actual skill."),
            );

        let index = discover(&fs, repo, None);

        assert_eq!(index.listed.len(), 1);
        assert_eq!(index.listed[0].name, "real-skill");
        assert!(
            index.skipped.is_empty(),
            "an absent SKILL.md must produce no SkillSkipped entry at all: {:?}",
            index.skipped
        );

        let project_native = index
            .roots_scanned
            .iter()
            .find(|r| r.root == SkillRoot::ProjectNative)
            .expect("ProjectNative was scanned");
        assert_eq!(
            project_native.entries_seen, 2,
            "both `not-a-skill` and `real-skill` were directory entries the scan read, even \
             though only one of them produced a listed (or skipped) entry"
        );
    }

    // ---- 7: listed sorted by name, skipped sorted by (root_rank, name), a fixture whose
    // insertion (== scan) order differs from both ----
    //
    // `read_dir` already returns entries sorted by *directory* name, and roots are always
    // walked in rank order — so a fixture with one candidate per root, whose directory names
    // happen to already be alphabetical, would pass even with `discover`'s own final `sort_by`
    // calls deleted (the accidental-sort trap Global Constraint 9's doc warns about). This
    // fixture avoids that: `listed`'s two skills sit at *different* roots in an order that
    // contradicts alphabetical (rank-0 "zebra" scanned before rank-1 "alpha"), and `skipped`'s
    // two mismatched candidates sit in the *same* root with directory names ("a-dir", "b-dir")
    // deliberately out of step with their declared (recorded) names ("zzz-mismatch",
    // "aaa-mismatch") — so `read_dir`'s own sort produces scan/insertion order
    // `[zzz-mismatch, aaa-mismatch]`, and only `discover`'s explicit final sort fixes it.

    #[test]
    fn listed_and_skipped_are_sorted_regardless_of_scan_order() {
        let repo = Path::new("/repo");
        let fs = FakeFs::new()
            .with_dir(repo.join(".git"))
            // `listed`: rank 0 gets the alphabetically-*later* name, rank 1 the earlier one —
            // scan order is [zebra, alpha], sorted order must be [alpha, zebra].
            .with_file(
                repo.join(".hephaestus/skills/zebra/SKILL.md"),
                &skill_md("zebra", "Z."),
            )
            .with_file(
                repo.join(".claude/skills/alpha/SKILL.md"),
                &skill_md("alpha", "A."),
            )
            // `skipped`: both mismatched candidates live in the *same* root (ProjectAgents,
            // rank 2). `read_dir` visits "a-dir" before "b-dir" (directory-name order), which
            // records `zzz-mismatch` before `aaa-mismatch` — the opposite of `(rank, name)`
            // order.
            .with_file(
                repo.join(".agents/skills/a-dir/SKILL.md"),
                &skill_md("zzz-mismatch", "Scanned first, sorts last."),
            )
            .with_file(
                repo.join(".agents/skills/b-dir/SKILL.md"),
                &skill_md("aaa-mismatch", "Scanned second, sorts first."),
            );

        let index = discover(&fs, repo, None);

        let listed_names: Vec<&str> = index.listed.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            listed_names,
            vec!["alpha", "zebra"],
            "listed must be sorted by name, not by scan order"
        );

        let skipped_pairs: Vec<(u8, &str)> = index
            .skipped
            .iter()
            .map(|s| (s.root.rank(), s.name.as_str()))
            .collect();
        assert_eq!(
            skipped_pairs,
            vec![
                (SkillRoot::ProjectAgents.rank(), "aaa-mismatch"),
                (SkillRoot::ProjectAgents.rank(), "zzz-mismatch"),
            ],
            "skipped must be sorted by (root_rank, name), not by scan order"
        );
    }

    // ---- 8: both caps fire and are visible in the result ----

    #[test]
    fn both_caps_fire_and_are_visible() {
        let repo = Path::new("/repo");
        let home = Path::new("/home/user");
        let mut fs = FakeFs::new().with_dir(repo.join(".git"));

        // SKILL_COUNT_MAX + 1 distinct, individually-valid skills under one root: the 201st
        // must be skipped for the count cap, the first 200 listed.
        for i in 0..=SKILL_COUNT_MAX {
            let name = format!("skill-{i:04}");
            fs = fs.with_file(
                repo.join(format!(".hephaestus/skills/{name}/SKILL.md")),
                &skill_md(&name, "One of many."),
            );
        }

        // SKILL_DIR_SCAN_MAX_ENTRIES + 1 plain files (not directories, so never skill
        // candidates) under a different root: the scan must stop at the cap and report
        // `truncated: true`.
        for i in 0..=SKILL_DIR_SCAN_MAX_ENTRIES {
            fs = fs.with_file(
                home.join(format!(".claude/skills/filler-{i:05}.txt")),
                "not a skill",
            );
        }

        let index = discover(&fs, repo, Some(home));

        assert_eq!(index.listed.len(), SKILL_COUNT_MAX);
        let count_capped = index
            .skipped
            .iter()
            .filter(|s| {
                s.reason
                    == SkipReason::IndexFull {
                        cap: SKILL_COUNT_MAX,
                    }
            })
            .count();
        assert_eq!(
            count_capped, 1,
            "exactly one candidate skipped for the count cap, as IndexFull {{ cap: SKILL_COUNT_MAX }}"
        );

        let global_claude = index
            .roots_scanned
            .iter()
            .find(|r| r.root == SkillRoot::GlobalClaude)
            .expect("GlobalClaude was scanned");
        assert!(global_claude.truncated);
        assert_eq!(global_claude.entries_seen, SKILL_DIR_SCAN_MAX_ENTRIES);
    }

    // ---- 9: a real LocalFsOperations and a real temp directory (prompt.rs's own test style)
    // ----

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("hephaestus-core-discover-{label}-{pid}-{n}"));
            std::fs::create_dir_all(&path).expect("create TempDir");
            TempDir { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn write(&self, rel: &str, contents: &str) {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).expect("create TempDir fixture parent");
            }
            std::fs::write(&full, contents).expect("write TempDir fixture");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn discover_against_a_real_local_fs_operations_and_temp_directory() {
        let fs = hephaestus_tools::LocalFsOperations;
        let repo = TempDir::new("discover-real-fs");
        std::fs::create_dir_all(repo.path().join(".git")).expect("create .git dir");
        repo.write(
            ".hephaestus/skills/real-skill/SKILL.md",
            "---\nname: real-skill\ndescription: A skill read through the real filesystem.\n---\nBody.\n",
        );

        let index = discover(&fs, repo.path(), None);

        assert_eq!(index.listed.len(), 1);
        assert_eq!(index.listed[0].name, "real-skill");
        assert_eq!(index.listed[0].root, SkillRoot::ProjectNative);
        assert_eq!(
            index.listed[0].path,
            repo.path().join(".hephaestus/skills/real-skill")
        );
        assert!(index.skipped.is_empty());
    }

    // ---- discover is total: a nonexistent cwd still yields a SkillIndex, never a panic ----

    #[test]
    fn discover_is_total_even_for_a_nonexistent_cwd() {
        let fs = FakeFs::new();
        let index = discover(&fs, Path::new("/does/not/exist"), None);
        assert!(index.listed.is_empty());
        assert!(index.skipped.is_empty());
        assert_eq!(index.roots_scanned.len(), 3);
        assert!(index.roots_scanned.iter().all(|r| !r.exists));
    }
}
