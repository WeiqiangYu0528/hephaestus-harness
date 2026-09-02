//! The shared instruction-file reader family (skills.md §1.2, Ruling S2): *"the shared seam is
//! `hephaestus_core::instructions` — the `FsOperations`-taking instruction-file reader family
//! that `prompt.rs::read_project_instructions` is the first member of."* Skills adds root-chain
//! resolution to it (skills.md §3); memory (memory.md §2) extends the same module with the
//! merged instruction chain rather than opening a second file-reading path in `server`.
//!
//! Four pieces, in increasing order of what they know:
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
//! - [`load_instructions`] — memory.md §2's merged instruction-precedence chain, built on
//!   [`hephaestus_tools::roots::project_root`] and [`read_text`] rather than opening a second
//!   file-reading path: the global root (`~/.config/hephaestus/`, when a home directory is
//!   injected) plus every ancestor of `cwd` down to `cwd` itself, each contributing at most one
//!   file (`AGENTS.override.md` > `AGENTS.md` > `CLAUDE.md`, first match wins), concatenated in
//!   outermost-first order.
//!
//! No function here names `std::fs` (Global Constraint 4): every read goes through
//! `&dyn FsOperations`, exactly as `prompt.rs::read_project_instructions` — the precedent this
//! module was factored out of — already did.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use hephaestus_tools::FsOperations;
use hephaestus_tools::ops::FileKind;
use hephaestus_tools::roots::project_root;

use crate::config::{
    MAX_INSTRUCTION_DEPTH, MAX_INSTRUCTION_FILE_BYTES, MAX_INSTRUCTION_TOTAL_BYTES,
};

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

// ---- load_instructions: the merged precedence chain (memory.md §2) ----

/// Axis 2, in precedence order: per directory, the first of these that exists wins
/// (memory.md §2.2). One local override name, then the two committed names.
const INSTRUCTION_FILENAMES: [&str; 3] = ["AGENTS.override.md", "AGENTS.md", "CLAUDE.md"];

/// The harness-authored sentence that opens a merged (two-or-more-file) instructions layer
/// (memory.md §2.4). `{n}` is the number of files actually concatenated below it — i.e. the
/// number of `--- instructions: ... ---` separators that follow, after any total-cap omission
/// (memory.md §2.6) has already dropped files from the end.
fn teaching_sentence(file_count: usize) -> String {
    format!(
        "The project instructions below come from {file_count} files, outermost first. Where \
         two conflict, the later, more specific file wins. A direct instruction in this \
         conversation outranks all of them."
    )
}

/// One matched instruction file's provenance (memory.md §2.4's separator line, minus its
/// rendering — this is the structured half). Kept deliberately minimal: the absolute path is
/// the whole of this subsystem's provenance story (memory.md §2.4), and everything else about
/// the file (its content, whether it was truncated) is already in the rendered `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructionSource {
    /// The resolved absolute path of the file that matched in its directory.
    pub path: PathBuf,
}

/// The merged project-instruction layer (memory.md §2). Total, never fails: absence of every
/// file yields [`Instructions::default`], with `text: None` — exactly as the single-directory
/// predecessor (`prompt::read_project_instructions`) returned `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Instructions {
    /// The assembled layer, headers and teaching sentence included. `None` when no file was
    /// found anywhere. When exactly one file was found across every directory (the common case
    /// outside a chain with a home directory or nested `AGENTS.md`s), this is that file's raw,
    /// lossily-decoded content — untrimmed, unheaded, uncapped — which is what makes it
    /// byte-identical to what `prompt::read_project_instructions` always returned (a *test*,
    /// not just a comment: `single_file_output_is_byte_identical_to_the_old_function` below).
    pub text: Option<String>,
    /// Provenance, one entry per file that made it into `text` — for tests today, and for a
    /// future `InstructionsLoaded` event (memory.md §8 Q11). Nothing serializes this in v1.
    pub sources: Vec<InstructionSource>,
}

/// Directories to search, outermost first (memory.md §2.2's Axis 1): the global root
/// (`<home>/.config/hephaestus/`, [`Root::GlobalNative`]) when `home` is injected, then every
/// ancestor of `cwd` from `project_root(cwd)` down to `cwd` inclusive, capped at
/// [`MAX_INSTRUCTION_DEPTH`] directories counted **from `cwd` upward** (memory.md §2.6: a walk
/// that would otherwise reach the project root stops early instead, dropping the *outermost*
/// project-relative directories, never `cwd` itself). De-duplicated by exact path equality —
/// every path here is built by joining onto an already-absolute, already-normalized `home` or
/// `project_root`, so plain equality is the "lexically-normalized absolute path" comparison
/// memory.md §2.5 asks for — keeping the first (outermost) occurrence, with a [`BTreeSet`]
/// standing in for a de-dup `HashSet` (Global Constraint 4).
fn instruction_directories(fs: &dyn FsOperations, home: Option<&Path>, cwd: &Path) -> Vec<PathBuf> {
    let root = project_root(fs, cwd);

    let mut directories: Vec<PathBuf> = Vec::new();

    if let Some(home) = home {
        // `RootChain::resolve` is the one place the global-root path is built (Ruling S2); a
        // throwaway non-empty leaf is joined and immediately stripped back off via `parent()`
        // rather than re-deriving `<home>/.config/hephaestus` here by hand.
        let global_native = RootChain::resolve(&root, Some(home), "AGENTS.md")
            .into_iter()
            .find(|resolved| resolved.root == Root::GlobalNative)
            .expect("RootChain::resolve always yields GlobalNative when home is Some");
        let global_dir = global_native
            .path
            .parent()
            .expect("GlobalNative's path is a leaf joined onto a directory")
            .to_path_buf();
        directories.push(global_dir);
    }

    let mut ancestors: Vec<PathBuf> = cwd
        .ancestors()
        .take_while(|dir| dir.starts_with(&root))
        .take(MAX_INSTRUCTION_DEPTH)
        .map(Path::to_path_buf)
        .collect();
    ancestors.reverse(); // `cwd.ancestors()` is innermost-first; the chain wants outermost-first.
    directories.extend(ancestors);

    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut deduped: Vec<PathBuf> = Vec::with_capacity(directories.len());
    for dir in directories {
        if seen.insert(dir.clone()) {
            deduped.push(dir);
        }
    }
    deduped
}

/// The first of [`INSTRUCTION_FILENAMES`] present in `dir`, read raw (no cap: cap enforcement is
/// [`load_instructions`]'s job, once it knows whether this is the one-file shortcut or part of a
/// multi-file merge). `Absent`, `TooLarge` and `Unreadable` all fall through to the next
/// candidate name — the same "why isn't my file loading" honesty vocabulary
/// `prompt::read_project_instructions` always used, extended from two names to three.
fn read_first_match(fs: &dyn FsOperations, dir: &Path) -> Option<(PathBuf, String)> {
    for filename in INSTRUCTION_FILENAMES {
        let path = dir.join(filename);
        match read_text(fs, &path, usize::MAX) {
            ReadOutcome::Present(text) => return Some((path, text)),
            ReadOutcome::Absent => {}
            ReadOutcome::TooLarge { .. } => {}
            ReadOutcome::Unreadable { .. } => {}
        }
    }
    None
}

/// Truncate `text` to at most `cap` bytes, at the last line boundary at or before `cap`
/// (memory.md §2.6: "truncating in the middle of a line can turn `Never run cargo publish` into
/// `Never run cargo`"). Returns the kept prefix and the number of bytes omitted; `0` omitted
/// when `text` was already within `cap`. The kept prefix, when non-empty and shorter than
/// `text`, always ends in `\n` — never a partial line — which is what
/// `per_file_truncation_never_splits_a_line` below pins.
fn truncate_at_line_boundary(text: &str, cap: usize) -> (&str, usize) {
    if text.len() <= cap {
        return (text, 0);
    }
    let cut = text[..cap].rfind('\n').map_or(0, |i| i + 1);
    (&text[..cut], text.len() - cut)
}

/// The merged project-instruction layer (memory.md §2). `home` is the injected user home
/// directory, `None` when none is discoverable — the same parameter [`resolve_for_cwd`] takes,
/// so the global root is resolved once, one way.
///
/// Per directory, [`read_first_match`] picks at most one file. **Exactly one file found anywhere
/// (the common case: no home directory, or a `cwd` with no nested `AGENTS.md`/`CLAUDE.md`
/// between it and the project root) is a shortcut**, not a one-element instance of the general
/// merge: it returns that file's raw content, with no header, no trim, and no cap, because that
/// is what `prompt::read_project_instructions` always returned and this function must keep
/// returning it (Global Constraint 17 — a chain that changed today's single-file behaviour would
/// be a regression, not a feature).
///
/// Two or more files found is the general merge (memory.md §2.4): the teaching sentence, then
/// one `--- instructions: <path> ---` block per file (trimmed content, [`MAX_INSTRUCTION_FILE_BYTES`]
/// truncated at a line boundary when over cap), blank-line separated, taken in outermost-first
/// order until the next file would exceed [`MAX_INSTRUCTION_TOTAL_BYTES`] — at which point the
/// remaining files are dropped and one notice line names how many and how large.
pub fn load_instructions(fs: &dyn FsOperations, home: Option<&Path>, cwd: &Path) -> Instructions {
    let directories = instruction_directories(fs, home, cwd);

    let matches: Vec<(PathBuf, String)> = directories
        .iter()
        .filter_map(|dir| read_first_match(fs, dir))
        .collect();

    match matches.len() {
        0 => Instructions::default(),
        1 => {
            let (path, raw_text) = matches.into_iter().next().expect("checked len == 1");
            Instructions {
                text: Some(raw_text),
                sources: vec![InstructionSource { path }],
            }
        }
        _ => {
            let mut blocks: Vec<String> = Vec::with_capacity(matches.len());
            let mut sources: Vec<InstructionSource> = Vec::with_capacity(matches.len());
            let mut total_bytes: usize = 0;
            let mut omitted_files: usize = 0;
            let mut omitted_bytes: usize = 0;
            let mut total_cap_hit = false;

            for (path, raw_text) in matches {
                let trimmed = raw_text.trim();

                if total_cap_hit {
                    omitted_files += 1;
                    omitted_bytes += trimmed.len();
                    continue;
                }

                let (kept, file_omitted_bytes) =
                    truncate_at_line_boundary(trimmed, MAX_INSTRUCTION_FILE_BYTES);
                let header = if file_omitted_bytes > 0 {
                    format!(
                        "--- instructions: {} (truncated: {file_omitted_bytes} bytes omitted) ---",
                        path.display()
                    )
                } else {
                    format!("--- instructions: {} ---", path.display())
                };
                let block = format!("{header}\n{kept}");

                if total_bytes + block.len() > MAX_INSTRUCTION_TOTAL_BYTES {
                    total_cap_hit = true;
                    omitted_files += 1;
                    omitted_bytes += trimmed.len();
                    continue;
                }

                total_bytes += block.len();
                blocks.push(block);
                sources.push(InstructionSource { path });
            }

            let mut parts: Vec<String> = Vec::with_capacity(blocks.len() + 2);
            parts.push(teaching_sentence(blocks.len()));
            parts.extend(blocks);
            if omitted_files > 0 {
                parts.push(format!(
                    "--- instructions: {omitted_files} file(s) omitted, {omitted_bytes} bytes \
                     over the total instruction budget ---"
                ));
            }

            Instructions {
                text: Some(parts.join("\n\n")),
                sources,
            }
        }
    }
}

// ---- read_memory: the fourth Preamble layer (memory.md §3.2, §5.2, §10) ----

/// The harness's one-sentence introduction to the memory layer, copied verbatim from
/// memory.md §10's worked example — the one place the spec spells this sentence, so this is the
/// only place in the source it is typed.
const MEMORY_INTRODUCTION: &str = "Notes you saved in earlier sessions. Update them with the \
     `memory` tool; changes take effect in your next session.";

/// `<project_root(cwd)>/.hephaestus/MEMORY.md` (memory.md §3.2), read once at session start.
/// Absent, unreadable, or empty -> `None`, which omits the layer entirely (mirrors
/// [`load_instructions`]'s `text: None` when nothing is found).
///
/// Returns the whole rendered layer — [`MEMORY_INTRODUCTION`], then `--- memory: <abs path>
/// ---`, then the trimmed content — rather than the path and the content as two separate
/// pieces, because the only consumer ([`crate::prompt::assemble_system_prompt_layered`], via
/// `PromptLayers::memory`) does nothing with the path except interpolate it into this same
/// header; a second caller that wanted the path alone (a future `MemoryLoaded` event, say) does
/// not exist yet, so there is nothing this shape is prematurely deciding. `path` here is
/// whatever `project_root` resolved against the caller's `cwd` — absolute whenever `cwd` is,
/// which every real caller's is (`resolve_for_cwd`'s own callers already assume this).
///
/// **Not capped on read** (`read_text(fs, &path, usize::MAX)`) — deliberately, and recorded here
/// because it reads like a missing cap. The `memory` tool enforces `MAX_MEMORY_BYTES` on
/// *write* (`hephaestus_tools::tools::memory`, memory-plan Task 6); truncating a human's own
/// file on *read* would violate memory.md §4.5's read/write asymmetry in the wrong direction —
/// that section allows an *instruction* file to be approximated because it is only ever read
/// (`read_first_match` above does exactly that, lossily, with a per-file cap), but a memory file
/// is one this harness also writes back to, so a file a human made oversized by hand — by
/// editing it directly, outside the tool's own cap — is a file we show whole, never one we
/// silently cut. `ReadOutcome::TooLarge` is consequently unreachable through this call (the cap
/// is `usize::MAX`) but is still matched explicitly rather than behind a wildcard, exactly as
/// [`read_first_match`] does, so a future change to this cap cannot silently start swallowing an
/// oversized file into `None`.
pub fn read_memory(fs: &dyn FsOperations, cwd: &Path) -> Option<String> {
    let root = project_root(fs, cwd);
    let path = root.join(".hephaestus").join("MEMORY.md");

    let text = match read_text(fs, &path, usize::MAX) {
        ReadOutcome::Present(text) => text,
        ReadOutcome::Absent | ReadOutcome::TooLarge { .. } | ReadOutcome::Unreadable { .. } => {
            return None;
        }
    };

    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    Some(format!(
        "{MEMORY_INTRODUCTION}\n\n--- memory: {} ---\n{trimmed}",
        path.display()
    ))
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

    // ---- 4: load_instructions (memory.md §2) ----

    #[test]
    fn truncate_at_line_boundary_never_splits_a_line() {
        let text = "aaaa\nbbbb\ncccc\ndddd\n";

        let (kept, omitted) = truncate_at_line_boundary(text, 12);

        assert!(
            kept.is_empty() || kept.ends_with('\n'),
            "kept prefix must end at a line boundary, got {kept:?}"
        );
        assert!(text.starts_with(kept), "kept must be a true prefix of text");
        assert_eq!(omitted, text.len() - kept.len());
        assert_eq!(kept, "aaaa\nbbbb\n");
        assert_eq!(omitted, 10);
    }

    #[test]
    fn truncate_at_line_boundary_is_a_no_op_under_cap() {
        let text = "short\ntext\n";
        assert_eq!(truncate_at_line_boundary(text, 1024), (text, 0));
    }

    #[test]
    fn no_files_found_yields_default_instructions() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("load-none");

        assert_eq!(
            load_instructions(&fs, None, dir.path()),
            Instructions::default()
        );
    }

    #[test]
    fn single_file_output_is_byte_identical_to_the_old_function() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("load-single-file");
        // No `.git` anywhere in this fixture, so `project_root` falls back to `dir.path()`
        // itself (Task 1's rule) — a one-directory walk, exactly what
        // `prompt::read_project_instructions` always did.
        dir.write("AGENTS.md", "  agents content with padding  \n".as_bytes());

        let result = load_instructions(&fs, None, dir.path());

        // The old function (`instructions::read_text(fs, &cwd.join(filename), usize::MAX)`,
        // short-circuiting on the first `Present`) returned this exact, untrimmed string — this
        // assertion is the byte-identical proof memory-plan Task 2 asks for.
        assert_eq!(
            result.text,
            Some("  agents content with padding  \n".to_string())
        );
        assert_eq!(
            result.sources,
            vec![InstructionSource {
                path: dir.path().join("AGENTS.md")
            }]
        );
    }

    #[test]
    fn single_file_shortcut_also_applies_to_claude_md_fallback() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("load-single-file-claude");
        dir.write("CLAUDE.md", "claude content".as_bytes());

        let result = load_instructions(&fs, None, dir.path());

        assert_eq!(result.text, Some("claude content".to_string()));
    }

    #[test]
    fn four_directory_levels_merge_outermost_first() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("load-four-levels");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        dir.write("AGENTS.md", "root rules".as_bytes());
        dir.write("a/AGENTS.md", "a rules".as_bytes());
        dir.write("a/b/AGENTS.md", "b rules".as_bytes());
        let cwd = dir.path().join("a/b/c");
        dir.write("a/b/c/AGENTS.md", "c rules".as_bytes());

        let result = load_instructions(&fs, None, &cwd);
        let text = result.text.expect("four files must be found");

        let root_path = dir.path().join("AGENTS.md").display().to_string();
        let a_path = dir.path().join("a/AGENTS.md").display().to_string();
        let b_path = dir.path().join("a/b/AGENTS.md").display().to_string();
        let c_path = cwd.join("AGENTS.md").display().to_string();

        let root_at = text.find(&root_path).expect("root file must appear");
        let a_at = text.find(&a_path).expect("a file must appear");
        let b_at = text.find(&b_path).expect("b file must appear");
        let c_at = text.find(&c_path).expect("c file must appear");

        assert!(
            root_at < a_at && a_at < b_at && b_at < c_at,
            "expected outermost-first order, got {text:?}"
        );

        // sources matches the separators one-for-one.
        let separator_count = text.matches("--- instructions:").count();
        assert_eq!(separator_count, 4);
        assert_eq!(result.sources.len(), separator_count);
        assert_eq!(
            result.sources,
            vec![
                InstructionSource {
                    path: dir.path().join("AGENTS.md")
                },
                InstructionSource {
                    path: dir.path().join("a/AGENTS.md")
                },
                InstructionSource {
                    path: dir.path().join("a/b/AGENTS.md")
                },
                InstructionSource {
                    path: cwd.join("AGENTS.md")
                },
            ]
        );

        // The teaching sentence's interpolated count matches the separator count.
        assert!(
            text.contains(&format!("come from {separator_count} files")),
            "teaching sentence must name the file count: {text:?}"
        );
    }

    #[test]
    fn override_wins_in_its_directory_without_suppressing_other_directories() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("load-override");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        dir.write("AGENTS.md", "root committed".as_bytes());
        let cwd = dir.path().join("nested");
        dir.write("nested/AGENTS.override.md", "nested override".as_bytes());
        dir.write("nested/AGENTS.md", "nested committed".as_bytes());

        let result = load_instructions(&fs, None, &cwd);
        let text = result.text.expect("two files must be found");

        assert!(
            text.contains("root committed"),
            "outer directory must survive: {text:?}"
        );
        assert!(
            text.contains("nested override"),
            "override must win: {text:?}"
        );
        assert!(
            !text.contains("nested committed"),
            "AGENTS.md must be suppressed by AGENTS.override.md in the same directory: {text:?}"
        );
        assert_eq!(result.sources.len(), 2);
    }

    #[test]
    fn directory_with_no_match_leaves_no_gap_and_no_stray_separator() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("load-gap");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        dir.write("AGENTS.md", "root rules".as_bytes());
        // `a/` deliberately has no AGENTS.override.md / AGENTS.md / CLAUDE.md of its own.
        let cwd = dir.path().join("a/b");
        dir.write("a/b/AGENTS.md", "b rules".as_bytes());

        let result = load_instructions(&fs, None, &cwd);
        let text = result.text.expect("two files must be found");

        assert_eq!(
            result.sources.len(),
            2,
            "the empty middle directory contributes nothing"
        );
        assert!(
            !text.contains("\n\n\n"),
            "a directory with no match must not leave a stray blank-line gap: {text:?}"
        );
        let separator_count = text.matches("--- instructions:").count();
        assert_eq!(separator_count, 2);
    }

    #[test]
    fn per_file_truncation_renders_a_notice_and_keeps_full_lines() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("load-truncate-file");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        dir.write("AGENTS.md", "root rules".as_bytes());
        let cwd = dir.path().join("big");
        let mut big = String::new();
        for i in 0..3000 {
            big.push_str(&format!("line {i:04}\n"));
        }
        assert!(
            big.trim().len() > MAX_INSTRUCTION_FILE_BYTES,
            "fixture must actually exceed the per-file cap"
        );
        dir.write("big/AGENTS.md", big.as_bytes());

        let result = load_instructions(&fs, None, &cwd);
        let text = result.text.expect("two files must be found");

        assert!(
            text.contains("truncated:") && text.contains("bytes omitted"),
            "expected a visible truncation notice: {text:?}"
        );
        // The truncated block ends at the blank-line separator before the next block (or EOF);
        // the byte immediately before that separator must be the last line's own '\n' — never a
        // partial "line NNNN" fragment. `truncate_at_line_boundary_never_splits_a_line` above
        // pins the underlying helper directly; this is the same guarantee, observed end to end.
        // Locate the *truncated* block's own separator specifically — `text.find("---
        // instructions:")` would find the first (untruncated, "root rules") block instead, since
        // outermost-first order puts it before the truncated `big/AGENTS.md` block.
        let trunc_marker = text
            .find("(truncated:")
            .expect("a truncation marker must be present");
        let header_at = text[..trunc_marker]
            .rfind("--- instructions:")
            .expect("the truncation marker must be inside a separator line");
        let content_start = text[header_at..]
            .find('\n')
            .expect("header ends in a newline")
            + 1;
        let content = &text[header_at + content_start..];
        let block_end = content.find("\n\n").unwrap_or(content.len());
        assert!(
            content[..block_end].ends_with('\n'),
            "the truncated block's last kept byte must be a newline: {:?}",
            &content[..block_end]
        );
    }

    #[test]
    fn total_cap_drops_files_from_the_inner_end_and_says_so() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("load-total-cap");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        // Each file is under the per-file cap on its own, but three of them together exceed
        // the total cap.
        let filler = "x".repeat(24_000);
        dir.write("AGENTS.md", filler.as_bytes());
        dir.write("a/AGENTS.md", filler.as_bytes());
        let cwd = dir.path().join("a/b");
        dir.write("a/b/AGENTS.md", filler.as_bytes());

        let result = load_instructions(&fs, None, &cwd);
        let text = result.text.expect("at least the outer files must be found");

        assert_eq!(
            result.sources.len(),
            2,
            "the innermost (cwd's own) file must be the one dropped by the total cap"
        );
        assert_eq!(result.sources[0].path, dir.path().join("AGENTS.md"));
        assert_eq!(result.sources[1].path, dir.path().join("a/AGENTS.md"));
        assert!(
            !text.contains(&cwd.join("AGENTS.md").display().to_string()),
            "the dropped file's path must not appear in the assembled text: {text:?}"
        );
        assert!(
            text.contains("1 file(s) omitted"),
            "expected a notice naming the omitted file count: {text:?}"
        );
    }

    #[test]
    fn non_utf8_file_is_included_lossily() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("load-non-utf8");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        dir.write("AGENTS.md", b"root rules");
        let cwd = dir.path().join("bad");
        // 0xFF is never valid UTF-8 on its own.
        dir.write("bad/AGENTS.md", &[b'h', b'i', 0xFF, b'!']);

        let result = load_instructions(&fs, None, &cwd);
        let text = result.text.expect("two files must be found");

        assert!(
            text.contains('\u{FFFD}'),
            "a non-UTF-8 file must be included with replacement characters, not dropped: {text:?}"
        );
        assert_eq!(result.sources.len(), 2);
    }

    #[test]
    fn global_home_root_appears_first_outermost() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("load-home-root-project");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        dir.write("AGENTS.md", "project rules".as_bytes());
        let home = TempDir::new("load-home-root-home");
        home.write(".config/hephaestus/AGENTS.md", "global rules".as_bytes());

        let result = load_instructions(&fs, Some(home.path()), dir.path());
        let text = result.text.expect("two files must be found");

        let global_at = text
            .find("global rules")
            .expect("global content must appear");
        let project_at = text
            .find("project rules")
            .expect("project content must appear");
        assert!(
            global_at < project_at,
            "the global home root must appear first (outermost): {text:?}"
        );
        assert_eq!(
            result.sources[0].path,
            home.path().join(".config/hephaestus/AGENTS.md")
        );
    }

    #[test]
    fn duplicate_directories_are_deduplicated_keeping_the_outermost_occurrence() {
        // A session run directly inside the injected home's global directory makes the global
        // root and the project-root ancestor coincide (memory.md §2.5).
        let fs = hephaestus_tools::LocalFsOperations;
        let home = TempDir::new("load-dedup-home");
        let cwd = home.mkdir(".config/hephaestus");
        std::fs::create_dir_all(cwd.join(".git")).expect("create .git dir");
        home.write(".config/hephaestus/AGENTS.md", "only copy".as_bytes());

        let result = load_instructions(&fs, Some(home.path()), &cwd);

        assert_eq!(
            result.text,
            Some("only copy".to_string()),
            "a directory that resolves twice must contribute its content once"
        );
        assert_eq!(result.sources.len(), 1);
    }

    // ---- 5: read_memory (memory.md §3.2, §5.2, §10) ----

    #[test]
    fn read_memory_finds_the_file_from_a_subdirectory_of_the_project_root() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("memory-subdirectory");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        dir.write(
            ".hephaestus/MEMORY.md",
            "- build needs npm install\n".as_bytes(),
        );
        let nested = dir.mkdir("crates/vcs");

        let rendered = read_memory(&fs, &nested).expect("memory file must be found");

        let expected_path = dir.path().join(".hephaestus/MEMORY.md");
        assert!(
            rendered.contains(&expected_path.display().to_string()),
            "rendered layer must name the project root's own MEMORY.md path, not one resolved \
             from the nested cwd: {rendered:?}"
        );
        assert!(
            rendered.contains("build needs npm install"),
            "rendered layer must carry the trimmed content: {rendered:?}"
        );
        assert!(
            rendered.starts_with(MEMORY_INTRODUCTION),
            "rendered layer must open with the harness's introduction sentence: {rendered:?}"
        );
    }

    #[test]
    fn read_memory_resolves_relative_to_cwd_when_no_git_ancestor_exists() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("memory-no-git");
        // No `.git` anywhere in this fixture, so `project_root` falls back to `cwd` itself
        // (the same rule `resolve_for_cwd_falls_back_to_cwd_itself_when_no_git_ancestor_exists`
        // above pins for the instruction chain).
        let cwd = dir.mkdir("a/b");
        dir.write("a/b/.hephaestus/MEMORY.md", "- a note\n".as_bytes());

        let rendered = read_memory(&fs, &cwd).expect("memory file must be found relative to cwd");

        let expected_path = cwd.join(".hephaestus/MEMORY.md");
        assert!(rendered.contains(&expected_path.display().to_string()));
    }

    #[test]
    fn read_memory_is_none_when_the_file_is_absent() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("memory-absent");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");

        assert_eq!(read_memory(&fs, dir.path()), None);
    }

    #[test]
    fn read_memory_is_none_when_the_file_is_empty() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("memory-empty");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        // Whitespace-only counts as empty too — `trim()` is what decides, not `is_empty()`.
        dir.write(".hephaestus/MEMORY.md", "   \n\n".as_bytes());

        assert_eq!(read_memory(&fs, dir.path()), None);
    }

    #[test]
    fn read_memory_renders_the_introduction_then_header_then_trimmed_content() {
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("memory-render-shape");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        dir.write(
            ".hephaestus/MEMORY.md",
            "  \n- padded entry  \n  ".as_bytes(),
        );

        let rendered = read_memory(&fs, dir.path()).expect("memory file must be found");

        let expected_path = dir.path().join(".hephaestus/MEMORY.md");
        let expected = format!(
            "{MEMORY_INTRODUCTION}\n\n--- memory: {} ---\n- padded entry",
            expected_path.display()
        );
        assert_eq!(rendered, expected);
    }

    #[test]
    fn read_memory_is_not_capped_on_read() {
        // memory.md §4.5's read/write asymmetry, exercised end to end: a file bigger than the
        // `memory` tool's own `MAX_MEMORY_BYTES` write cap (25_000) is still shown whole on
        // read, because a human editing the file directly is not bound by the tool's cap.
        let fs = hephaestus_tools::LocalFsOperations;
        let dir = TempDir::new("memory-uncapped");
        std::fs::create_dir_all(dir.path().join(".git")).expect("create .git dir");
        let oversized = format!("- {}\n", "x".repeat(30_000));
        assert!(
            oversized.len() > 25_000,
            "fixture must exceed the write cap"
        );
        dir.write(".hephaestus/MEMORY.md", oversized.as_bytes());

        let rendered = read_memory(&fs, dir.path()).expect("an oversized file is still Present");

        assert!(
            rendered.contains(oversized.trim()),
            "an oversized human-edited file must be shown whole, never truncated on read"
        );
    }
}
