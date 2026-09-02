//! The skills vocabulary (skills-plan.md Task 3, docs/design/skills.md §2.5, §3.1): the types a
//! `SkillIndex` is built from, and nothing that touches a filesystem. `discover.rs` (Task 5) is
//! the only thing in this crate that constructs a [`SkillIndex`]; this module owns the shape it
//! is constructed *into*, so that shape can be tested — exhaustive matching, exact-match lookup,
//! the absence of non-deterministic collections — before a single byte of IO exists.
//!
//! **No `HashMap`/`HashSet` appears anywhere in this module (Global Constraint 9,
//! docs/plans/skills-plan.md).** Iteration order over a skill set can reach a rendered catalog
//! string (skills.md §4.3) or a `JournalEvent` (skills.md §8.2), and both must be deterministic
//! across runs given the same filesystem contents. Every collection below is a `Vec`, sorted
//! explicitly by the code that fills it (`discover.rs`'s doc explains the sort: `listed` by
//! name, `skipped` by `(root_rank, name)`, per skills.md §3.2). `skill_types_import_no_hash_collections`
//! at the bottom of this file reads this file's own source and fails the build if that ever
//! stops being true — the assertion in this doc comment is enforced, not aspirational.
//!
//! Absence, malformation, unreadability and shadowing are all *values* here, never errors
//! (Global Constraint 12): nothing in this module returns a `Result` whose error is a
//! [`SkipReason`]. [`SkillIndex`] is the return channel for all four — `listed`/`skipped`/
//! `roots_scanned` between them describe the whole of what a scan found, honestly, with no
//! panic and no `?` operator standing in for a `SkipReason`.

use std::path::PathBuf;

pub mod catalog;
pub mod discover;
pub mod expand;
pub mod frontmatter;

pub use catalog::render_catalog;
pub use discover::discover;
pub use expand::{Expansion, expand};

/// A ranked, scoped directory identity for skill roots — re-exported from
/// [`crate::instructions::Root`] rather than duplicated, per skills-plan.md Task 3 ("`SkillRoot`
/// re-exported from `instructions::Root`"). `crate::instructions` already carries the six-root
/// precedence chain (skills.md §3.1); skills names nothing about *how* a root ranks that
/// `instructions` does not already own.
pub use crate::instructions::Root as SkillRoot;

/// One successfully discovered, listed skill (skills.md §2.5, §5.3, the `SkillView` wire shape
/// docs/design/skills.md §7.2 projects). Carries only metadata found during the scan — never the
/// body: a skill's body is read fresh, per invocation, at `turn/submit` time (skills.md §4.5's
/// frozen-catalog-but-live-invocation split, Global Constraint 19), so caching it here would
/// silently defeat that split.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    /// The frontmatter `name`, already validated to equal the containing directory's name and
    /// to match the slug regex (skills.md Ruling S3) — validation `discover.rs` performs before
    /// a candidate becomes a `Skill` at all.
    pub name: String,
    /// The frontmatter `description`, capped at `SKILL_DESCRIPTION_MAX_BYTES` (skills.md §2.6).
    pub description: String,
    /// Which of the six ranked roots this skill was found under.
    pub root: SkillRoot,
    /// The skill's own directory — `<root>/<name>/` — carried through to the `<skill path=…>`
    /// wrapper at expansion time (skills.md §5.3) so a body can point the model at a sibling
    /// file via the ordinary, policy-gated `read` tool.
    pub path: PathBuf,
    /// Every frontmatter key this skill's `SKILL.md` declared other than `name`/`description`,
    /// in the order the hand-rolled parser encountered them (skills.md §2.2, Ruling S4) — read
    /// and recorded, never interpreted (§2.3).
    pub unparsed_keys: Vec<String>,
    /// Whether `disallowed-tools` specifically was among `unparsed_keys` — carried as its own
    /// field, not left to a caller re-deriving it by scanning `unparsed_keys` every time,
    /// because skills.md Ruling S5 requires this exact fact to be surfaced *loudly*, in both
    /// `skill/list` and `JournalEvent::SkillIndexed`: the key is read, recorded, and never
    /// honoured, and the harness says so rather than pretending it does not exist.
    pub disallowed_tools_present: bool,
}

/// One candidate directory that did not become a listed [`Skill`], and why (skills.md §2.5).
/// Recorded, never silently dropped — a skip is data a client can show a user, not a log line
/// only a maintainer sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillSkipped {
    /// The best name available for display: the frontmatter `name` when the parser reached one,
    /// otherwise the directory's own name (skills.md §7.2's `SkillSkippedView`: "name-or-dirname").
    pub name: String,
    /// Which of the six ranked roots this candidate was found under.
    pub root: SkillRoot,
    /// The candidate directory's path.
    pub path: PathBuf,
    /// Why it was skipped.
    pub reason: SkipReason,
}

/// The outcome of scanning one of the six ranked roots (skills.md §3.2): `{ root, path, exists,
/// entries_seen, truncated }`, verbatim. A missing root directory is not a skip — it is
/// `exists: false` (Global Constraint 12) — because "you have no `~/.config/hephaestus/skills`"
/// is the ordinary case, not a problem to report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScannedRoot {
    /// Which of the six ranked roots this is.
    pub root: SkillRoot,
    /// The root directory's path (`<parent>/skills`).
    pub path: PathBuf,
    /// Whether the directory exists at all. `false` is a value, never a skip.
    pub exists: bool,
    /// How many directory entries the scan actually looked at, bounded by
    /// `SKILL_DIR_SCAN_MAX_ENTRIES` (skills.md §2.6).
    pub entries_seen: usize,
    /// `true` when `SKILL_DIR_SCAN_MAX_ENTRIES` stopped the scan of this root before it reached
    /// the end of the directory listing — an honesty flag, not a failure.
    pub truncated: bool,
}

/// Why a candidate directory did not become a listed skill (skills.md §2.5, verbatim). Every
/// variant is a value the user can be shown, never an error a caller can route around.
///
/// Matched exhaustively everywhere it appears (Global Constraint 13, docs/plans/skills-plan.md):
/// no arm here may ever be `_`. [`reason_label`] below is the pinned example — adding a variant
/// to this enum is a compile error in that function until a new arm is written for it, and the
/// test `reason_label_matches_exhaustively_with_no_wildcard_arm` exercises every existing
/// variant so the exhaustiveness has a runtime witness as well as a compile-time one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// No `---` fence at byte 0 (skills.md §2.2). A leading blank line counts: byte 0 means
    /// byte 0.
    NoFrontmatter,
    /// An opening fence was found but no closing `---` fence terminates the block.
    UnterminatedFrontmatter,
    /// The frontmatter block parsed, but no `name: value` single-line scalar was found in it.
    MissingName,
    /// The frontmatter block parsed, but no `description: value` single-line scalar was found
    /// in it. This includes the case where `description` was present but not expressible as one
    /// line — `description: >` followed by an indented block, for instance (skills.md §2.2) —
    /// which is a missing description, not a truncated or mis-parsed one.
    MissingDescription,
    /// The frontmatter `name` does not equal the containing directory's name (skills.md Ruling
    /// S3). Carries the declared name so a client can show *what* it was.
    NameMismatch {
        /// The frontmatter's own `name` value.
        declared: String,
    },
    /// `name` does not match `^[a-z0-9][a-z0-9-]{0,63}$`. Carries the offending name.
    NameNotSlug {
        /// The name that failed the slug check.
        name: String,
    },
    /// `description` exceeds `SKILL_DESCRIPTION_MAX_BYTES` (skills.md §2.6). Carries the real
    /// byte count, not just "too long".
    DescriptionTooLong {
        /// The description's actual size in bytes.
        bytes: usize,
    },
    /// The skill body exceeds `SKILL_BODY_MAX_BYTES` (skills.md §2.6). Carries the real byte
    /// count.
    BodyTooLarge {
        /// The body's actual size in bytes.
        bytes: usize,
    },
    /// `SKILL.md` exists but could not be read as a plain file — a directory in its place,
    /// permissions, or any other IO failure. Carries the OS error kind as text (same convention
    /// as [`crate::instructions::ReadOutcome::Unreadable`]).
    Unreadable {
        /// `format!("{:?}", io::Error::kind())`, or the non-file kind when the path exists but
        /// is not a regular file.
        io_kind: String,
    },
    /// A higher-precedence root (lower rank) already defines a skill with this name (skills.md
    /// §3.2). Recorded, never silently dropped — shadowing is data a `skill/list` client can
    /// show, not a fact the harness keeps to itself.
    Shadowed {
        /// The root that won and shadowed this candidate.
        by_root: SkillRoot,
    },
    /// The index already holds `SKILL_COUNT_MAX` listed skills (skills.md §2.6); this candidate
    /// was otherwise entirely valid and was simply never listed (skills-plan.md Amendment 11).
    /// Distinct from every other variant here: this is the only reason that says nothing about
    /// the candidate itself, only about the scan being full when it was reached.
    IndexFull {
        /// The cap that was reached — `SKILL_COUNT_MAX`, carried as data rather than left for a
        /// client to hardcode.
        cap: usize,
    },
}

/// Every variant of [`SkipReason`] mapped to a short, stable, human-readable label — the
/// canonical example of Global Constraint 13's "no `_` arm" rule applied to this enum. Adding a
/// new variant to `SkipReason` is a compile error here until this match grows a new arm for it,
/// which is the whole point: a client-facing reason can never silently fall back to a generic
/// "skipped" with no explanation. The census lives in the match arms themselves, not in this
/// sentence — read them, don't count them.
pub fn reason_label(reason: &SkipReason) -> &'static str {
    match reason {
        SkipReason::NoFrontmatter => "no frontmatter fence at byte 0",
        SkipReason::UnterminatedFrontmatter => "frontmatter fence opened but never closed",
        SkipReason::MissingName => "frontmatter has no `name`",
        SkipReason::MissingDescription => "frontmatter has no one-line `description`",
        SkipReason::NameMismatch { .. } => "frontmatter `name` does not match the directory name",
        SkipReason::NameNotSlug { .. } => "`name` is not a valid slug",
        SkipReason::DescriptionTooLong { .. } => "`description` exceeds the size cap",
        SkipReason::BodyTooLarge { .. } => "skill body exceeds the size cap",
        SkipReason::Unreadable { .. } => "SKILL.md could not be read",
        SkipReason::Shadowed { .. } => "shadowed by a higher-precedence root",
        SkipReason::IndexFull { .. } => "the skill index is already full",
    }
}

/// The honest result of one scan across all six ranked roots (skills.md §2.5, verbatim shape):
/// `{ listed, skipped, roots_scanned }`. Absence, malformation, unreadability and shadowing are
/// all represented here as data — nothing about a scan is ever reported as an `Err`.
///
/// Nothing in this module constructs one; `discover.rs` (Task 5) is the only production
/// constructor. Tests in this module and in `discover.rs` build one directly to exercise the
/// accessors below.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SkillIndex {
    /// Every skill that was found, validated, and not shadowed. Sorted by name in a real scan
    /// (skills.md §3.2); [`SkillIndex::listed_sorted`] does not assume that and re-sorts, so a
    /// caller never has to trust construction order.
    pub listed: Vec<Skill>,
    /// Every candidate directory that did not become a listed skill, with its reason. Sorted by
    /// `(root_rank, name)` in a real scan (skills.md §3.2).
    pub skipped: Vec<SkillSkipped>,
    /// The outcome of scanning each of the six ranked roots, in rank order.
    pub roots_scanned: Vec<ScannedRoot>,
}

impl SkillIndex {
    /// `listed`, sorted by name. Re-sorts rather than trusting insertion order, so this stays
    /// correct even for an index built by a test (or, in principle, any future caller) that did
    /// not insert in sorted order itself.
    pub fn listed_sorted(&self) -> Vec<&Skill> {
        let mut sorted: Vec<&Skill> = self.listed.iter().collect();
        sorted.sort_by(|a, b| a.name.cmp(&b.name));
        sorted
    }

    /// Look up a listed skill by name. **Exact match only** — never a prefix or a fuzzy match.
    /// A fuzzy lookup here would make invocation ambiguous across clients (skills-plan.md Task
    /// 3): the same typed name could resolve to different skills depending on what else exists,
    /// which is exactly the kind of client-dependent behaviour the parity registries exist to
    /// prevent.
    pub fn find(&self, name: &str) -> Option<&Skill> {
        self.listed.iter().find(|skill| skill.name == name)
    }

    /// Whether this index has no listed skills. This is the condition skills.md §4.3 uses to
    /// decide whether a catalog message is appended at all — an empty index costs zero tokens
    /// and zero events, not an empty `<available_skills>` block.
    pub fn is_empty(&self) -> bool {
        self.listed.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(name: &str) -> Skill {
        Skill {
            name: name.to_string(),
            description: format!("{name} description"),
            root: SkillRoot::ProjectNative,
            path: PathBuf::from(format!("/repo/.hephaestus/skills/{name}")),
            unparsed_keys: Vec::new(),
            disallowed_tools_present: false,
        }
    }

    // ---- 1: SkipReason is matched exhaustively with no `_` arm in `reason_label` ----
    //
    // This is primarily a compile-time property (the match in `reason_label` has no `_` arm, so
    // rustc refuses to compile if a variant is ever added without a corresponding arm). This
    // test is the runtime witness: every current variant produces a distinct, non-empty label,
    // which is the shape a client renders directly.

    #[test]
    fn reason_label_matches_exhaustively_with_no_wildcard_arm() {
        let reasons = vec![
            SkipReason::NoFrontmatter,
            SkipReason::UnterminatedFrontmatter,
            SkipReason::MissingName,
            SkipReason::MissingDescription,
            SkipReason::NameMismatch {
                declared: "reviewer".to_string(),
            },
            SkipReason::NameNotSlug {
                name: "Bad Name".to_string(),
            },
            SkipReason::DescriptionTooLong { bytes: 2048 },
            SkipReason::BodyTooLarge { bytes: 100_000 },
            SkipReason::Unreadable {
                io_kind: "PermissionDenied".to_string(),
            },
            SkipReason::Shadowed {
                by_root: SkillRoot::ProjectNative,
            },
            SkipReason::IndexFull { cap: 200 },
        ];

        let labels: Vec<&'static str> = reasons.iter().map(reason_label).collect();

        for label in &labels {
            assert!(
                !label.is_empty(),
                "every reason must have a non-empty label"
            );
        }

        let mut unique = labels.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            unique.len(),
            labels.len(),
            "every SkipReason variant must have a distinct label, got {labels:?}"
        );
    }

    // ---- 2: SkillIndex::find is exact-match only, never prefix or fuzzy ----

    #[test]
    fn find_is_exact_match_only() {
        let index = SkillIndex {
            listed: vec![skill("code-review"), skill("release-notes")],
            skipped: Vec::new(),
            roots_scanned: Vec::new(),
        };

        assert_eq!(
            index.find("code-review").map(|s| s.name.as_str()),
            Some("code-review")
        );

        // Prefix: must NOT match.
        assert_eq!(index.find("code"), None);
        assert_eq!(index.find("code-revie"), None);

        // Suffix / substring: must NOT match.
        assert_eq!(index.find("review"), None);

        // Case: must NOT match — exact means exact.
        assert_eq!(index.find("Code-Review"), None);

        // A name that does not exist at all.
        assert_eq!(index.find("nonexistent"), None);
    }

    #[test]
    fn find_returns_none_on_an_empty_index() {
        let index = SkillIndex::default();
        assert_eq!(index.find("anything"), None);
        assert!(index.is_empty());
    }

    // ---- 3: no HashMap/HashSet anywhere in this module ----

    #[test]
    fn skill_types_import_no_hash_collections() {
        // Doc comments are allowed to *name* HashMap/HashSet in prose (this file's own module
        // doc explains the rule by name), and this test function is itself allowed to name them
        // in its own assertion strings — what must never appear is a line of production code
        // using either type. So this reads the file's own source, drops the `#[cfg(test)]`
        // module entirely (everything from that marker onward, including this very test), and
        // checks only non-comment lines above it — the same "self-reading" style `config.rs`'s
        // provenance test already uses.
        let source = include_str!("mod.rs");
        let production_source = source
            .split_once("#[cfg(test)]")
            .map(|(before, _)| before)
            .unwrap_or(source);
        let code_lines_naming_hash_collections: Vec<&str> = production_source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .filter(|line| line.contains("HashMap") || line.contains("HashSet"))
            .collect();

        assert!(
            code_lines_naming_hash_collections.is_empty(),
            "crates/core/src/skills/mod.rs must never import or use HashMap/HashSet in code \
             (Global Constraint 9) — iteration order over a skill set can reach a rendered \
             catalog string or a JournalEvent, and both must be deterministic. Offending lines: \
             {code_lines_naming_hash_collections:?}"
        );
    }

    // ---- listed_sorted re-sorts rather than trusting insertion order ----

    #[test]
    fn listed_sorted_sorts_by_name_regardless_of_insertion_order() {
        let index = SkillIndex {
            listed: vec![skill("release-notes"), skill("code-review"), skill("audit")],
            skipped: Vec::new(),
            roots_scanned: Vec::new(),
        };

        let names: Vec<&str> = index
            .listed_sorted()
            .into_iter()
            .map(|s| s.name.as_str())
            .collect();

        assert_eq!(names, vec!["audit", "code-review", "release-notes"]);
    }

    // ---- SkillRoot is instructions::Root, re-exported, not duplicated ----

    #[test]
    fn skill_root_is_the_shared_instructions_root() {
        let root: SkillRoot = crate::instructions::Root::ProjectNative;
        assert_eq!(root.rank(), 0);
    }

    // ---- ScannedRoot: a missing root is `exists: false`, not a skip ----

    #[test]
    fn scanned_root_missing_is_a_value_not_a_skip() {
        let scanned = ScannedRoot {
            root: SkillRoot::GlobalAgents,
            path: PathBuf::from("/home/user/.agents/skills"),
            exists: false,
            entries_seen: 0,
            truncated: false,
        };
        assert!(!scanned.exists);
        assert_eq!(scanned.entries_seen, 0);
        assert!(!scanned.truncated);
    }
}
