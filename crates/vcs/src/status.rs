//! `VcsStatus` — the honesty vocabulary this crate returns instead of an `Err` (diffs.md §3.1,
//! `sandbox::confine`'s exact shape, CLAUDE.md's Seams section: "total: an unsupported platform
//! is *reported* as `Enforcement::Unenforced`, never an `Err`, so no caller can route around the
//! honesty label"). Absence, unavailability, timeout and failure are *values*, never errors —
//! Global Constraint 17. Every enum here is exhaustive-matchable: `Clone, PartialEq, Eq, Debug`,
//! no wildcard arm anywhere it is matched (Global Constraint 18).

use crate::config::MAX_STDERR_BYTES;

/// A git object id, opaque to this crate. `events::ObjectId` (Task 6) is a *different* type —
/// `vcs` may not name it, because `ALLOWED["vcs"] = set()` forbids the edge (Global
/// Constraint 4; diffs.md §1.1's ruling: "`vcs` returns plain owned data ... and `server` maps
/// them into event bodies"). This newtype exists so a raw `git write-tree`/`git commit-tree`
/// hash is never confused with an ordinary path or session id in a function signature — it
/// carries no validation or hashing of its own; `vcs` "never hashes and never resolves one"
/// applies to this copy exactly as diffs.md §4.2 states it for the wire copy.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ObjectId(String);

impl ObjectId {
    /// Wrap a raw object id string as produced by `git`. No validation here — a caller that
    /// needs a validated hex id (Global Constraint 9's "40/64 lowercase hex" rule) checks
    /// before it reaches an argv, via [`as_validated_hex`](Self::as_validated_hex).
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The raw id text, borrowed.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `Some(hex)` when this id is exactly 40 (SHA-1) or 64 (SHA-256) lowercase hex characters;
    /// `None` otherwise. `manifest.rs` and `render.rs` (Task 4) call this on every `base`/`head`
    /// immediately before it reaches an argv — the one check Global Constraint 9 requires: "no
    /// argv element may be built from a caller string that is not a path or a validated hex
    /// object id" (diffs.md §2.9). A caller that receives `None` reports a failure rather than
    /// ever passing the unvalidated string to `git`.
    #[must_use]
    pub(crate) fn as_validated_hex(&self) -> Option<&str> {
        let len_ok = self.0.len() == 40 || self.0.len() == 64;
        let hex_ok = self
            .0
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if len_ok && hex_ok {
            Some(&self.0)
        } else {
            None
        }
    }
}

/// Which `git` invocation of diffs.md §2.5 a status is reporting about. `Probe` is the
/// repository check; `Baseline`/`Head` are the two per-turn captures; `Manifest` and `Render`
/// are the two on-demand derivations. Exhaustive matches, no `_` arm (Global Constraint 18) —
/// adding a stage must be a compile error everywhere one is matched.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Stage {
    /// `git rev-parse --show-toplevel`.
    Probe,
    /// The turn's baseline capture, taken before the turn runs.
    Baseline,
    /// The turn's head capture, taken after the turn runs.
    Head,
    /// `git diff-tree --numstat --name-status -z`.
    Manifest,
    /// `git diff --no-color -M --find-renames`.
    Render,
}

/// Trim `stderr` and bound it to at most [`MAX_STDERR_BYTES`](crate::config::MAX_STDERR_BYTES),
/// cutting only at a UTF-8 character boundary — a truncated multi-byte sequence must never
/// survive into a `detail` field, which is logged, rendered, and shipped over the wire verbatim
/// (diffs.md §3.2).
#[must_use]
pub(crate) fn bounded_detail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let trimmed = text.trim();
    if trimmed.len() <= MAX_STDERR_BYTES {
        return trimmed.to_string();
    }
    let mut end = MAX_STDERR_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_string()
}

/// The closed set of things a `vcs` entry point can report (diffs.md §3.2). Every entry point
/// in `lib.rs` is total on this axis: there is no `Result` for "is this a repository" — absence,
/// unavailability, timeout and failure are reported values, never errors (Global Constraint 17).
/// Exhaustive matches, no `_` arm (Global Constraint 18): a new variant must be a compile error
/// everywhere this type is matched. There is no `Full`-style variant that nothing constructs —
/// unlike `sandbox::Enforcement::Full`, `Captured` is genuinely reachable, so this vocabulary
/// has no aspirational member (diffs.md §3.2).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum VcsStatus {
    /// A snapshot was taken.
    Captured {
        /// The repository root (`git rev-parse --show-toplevel`'s output).
        root: String,
        /// The baseline commit object id.
        base: ObjectId,
        /// The head commit object id.
        head: ObjectId,
    },
    /// The workspace is not inside a git repository.
    NoRepository,
    /// `git` is not on `PATH`, or is older than the floor (diffs.md §10 Q11).
    GitUnavailable {
        /// A trimmed, bounded diagnostic — see [`bounded_detail`].
        detail: String,
    },
    /// A `git` invocation exceeded the snapshot timeout.
    Timeout {
        /// Which invocation timed out.
        stage: Stage,
    },
    /// `git` ran and failed. Carries the stage and the trimmed stderr.
    Failed {
        /// Which invocation failed.
        stage: Stage,
        /// A trimmed, bounded diagnostic — see [`bounded_detail`]. Carries `git`'s stderr
        /// verbatim inside the bound, which is what makes this variant actionable rather than
        /// decorative (diffs.md §3.2).
        detail: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- VcsStatus and Stage round-trip Debug ----

    #[test]
    fn vcs_status_captured_debug_round_trips() {
        let status = VcsStatus::Captured {
            root: "/repo".to_string(),
            base: ObjectId::new("aaaa"),
            head: ObjectId::new("bbbb"),
        };
        let rendered = format!("{status:?}");
        assert!(rendered.contains("Captured"));
        assert!(rendered.contains("/repo"));
        assert!(rendered.contains("aaaa"));
        assert!(rendered.contains("bbbb"));
    }

    #[test]
    fn vcs_status_no_repository_debug_round_trips() {
        assert_eq!(format!("{:?}", VcsStatus::NoRepository), "NoRepository");
    }

    #[test]
    fn vcs_status_git_unavailable_debug_round_trips() {
        let status = VcsStatus::GitUnavailable {
            detail: "no git on PATH".to_string(),
        };
        let rendered = format!("{status:?}");
        assert!(rendered.contains("GitUnavailable"));
        assert!(rendered.contains("no git on PATH"));
    }

    #[test]
    fn vcs_status_timeout_debug_round_trips() {
        let status = VcsStatus::Timeout {
            stage: Stage::Baseline,
        };
        let rendered = format!("{status:?}");
        assert!(rendered.contains("Timeout"));
        assert!(rendered.contains("Baseline"));
    }

    #[test]
    fn vcs_status_failed_debug_round_trips() {
        let status = VcsStatus::Failed {
            stage: Stage::Render,
            detail: "fatal: bad object".to_string(),
        };
        let rendered = format!("{status:?}");
        assert!(rendered.contains("Failed"));
        assert!(rendered.contains("Render"));
        assert!(rendered.contains("fatal: bad object"));
    }

    #[test]
    fn stage_debug_round_trips_every_variant() {
        assert_eq!(format!("{:?}", Stage::Probe), "Probe");
        assert_eq!(format!("{:?}", Stage::Baseline), "Baseline");
        assert_eq!(format!("{:?}", Stage::Head), "Head");
        assert_eq!(format!("{:?}", Stage::Manifest), "Manifest");
        assert_eq!(format!("{:?}", Stage::Render), "Render");
    }

    #[test]
    fn vcs_status_and_stage_implement_partial_eq() {
        // Exercises the derived `PartialEq`/`Eq`, not just `Debug` — a status built twice from
        // the same inputs must compare equal, which is what lets a test assert on it directly
        // instead of pattern-matching every field by hand.
        assert_eq!(
            VcsStatus::Timeout {
                stage: Stage::Manifest
            },
            VcsStatus::Timeout {
                stage: Stage::Manifest
            }
        );
        assert_ne!(
            VcsStatus::Timeout {
                stage: Stage::Manifest
            },
            VcsStatus::Timeout {
                stage: Stage::Render
            }
        );
    }

    // ---- detail truncation, at a char boundary, never mid-UTF-8 ----

    #[test]
    fn bounded_detail_passes_short_input_through_trimmed() {
        assert_eq!(
            bounded_detail(b"  fatal: not a git repository\n"),
            "fatal: not a git repository"
        );
    }

    #[test]
    fn bounded_detail_truncates_long_ascii_input_to_the_bound() {
        let long = "e".repeat(MAX_STDERR_BYTES + 500);
        let truncated = bounded_detail(long.as_bytes());
        assert_eq!(truncated.len(), MAX_STDERR_BYTES);
    }

    #[test]
    fn bounded_detail_never_cuts_mid_utf8_character() {
        // A multi-byte character (3 bytes each, U+2603 SNOWMAN) placed so that the naive byte
        // bound `MAX_STDERR_BYTES` would land inside its encoding. If truncation cut at a raw
        // byte offset, `String::from_utf8` on the result would fail; `bounded_detail` returns
        // an owned `String` already, so the only way this test can fail is a panic on an
        // invalid boundary or a result containing a replacement character it should not.
        let prefix = "a".repeat(MAX_STDERR_BYTES - 1);
        let input = format!("{prefix}\u{2603}\u{2603}\u{2603}");
        let truncated = bounded_detail(input.as_bytes());

        // The cut must land at a character boundary strictly at or before the byte bound —
        // never inside the snowman's 3-byte encoding — and the result must be valid UTF-8 with
        // no replacement character introduced by the cut itself.
        assert!(truncated.len() <= MAX_STDERR_BYTES);
        assert!(!truncated.contains('\u{FFFD}'));
        assert_eq!(truncated, prefix);
    }

    #[test]
    fn bounded_detail_handles_non_utf8_bytes_lossily() {
        // git's stderr is not contractually UTF-8; `from_utf8_lossy` must not panic on
        // arbitrary bytes, and the result must still be valid UTF-8 (guaranteed by `String`'s
        // own invariant, exercised here rather than merely assumed).
        let mut bytes = b"fatal: ".to_vec();
        bytes.extend_from_slice(&[0xFF, 0xFE, 0xFD]);
        let detail = bounded_detail(&bytes);
        assert!(detail.starts_with("fatal:"));
    }

    // ---- ObjectId::as_validated_hex (Global Constraint 9) ----

    #[test]
    fn as_validated_hex_accepts_40_and_64_char_lowercase_hex() {
        let sha1 = ObjectId::new("a".repeat(40));
        let sha256 = ObjectId::new("f".repeat(64));
        assert_eq!(sha1.as_validated_hex(), Some("a".repeat(40).as_str()));
        assert_eq!(sha256.as_validated_hex(), Some("f".repeat(64).as_str()));
    }

    #[test]
    fn as_validated_hex_rejects_wrong_length_uppercase_and_non_hex() {
        assert_eq!(ObjectId::new("a".repeat(39)).as_validated_hex(), None);
        assert_eq!(ObjectId::new("A".repeat(40)).as_validated_hex(), None);
        assert_eq!(
            ObjectId::new(format!("{}rm -rf /", "a".repeat(31))).as_validated_hex(),
            None
        );
    }

    // ---- the crate uses no non-deterministic map type anywhere (Global Constraint 2) ----

    #[test]
    fn crate_source_contains_no_hashmap() {
        // A grep-shaped test, mirroring this workspace's self-grep pattern
        // (`crates/core/src/turn.rs`'s `interrupted_is_never_emitted`): walk every `.rs` file
        // under this crate's own `src/` and assert none of them contain the literal substring
        // this test searches for — std's non-deterministic hash-keyed map type, forbidden
        // anywhere iteration order could reach an event, a serialized value, or a rendered
        // string (CLAUDE.md, Determinism). Built as a directory walk rather than one
        // `include_str!` per file so a file added in a later task (`git.rs`, `snapshot.rs`,
        // `manifest.rs`, `render.rs`, `config.rs` — Tasks 2-5) is covered automatically, with
        // no test edit required.
        //
        // The needle is built by concatenation, deliberately, so this very assertion's own
        // source text is not itself a match for the substring it searches for — spelling the
        // forbidden name in a comment, even split across two string literals as data, would
        // still make this test find itself the moment those literals were written adjacently.
        let needle = ["Hash", "Map"].concat();

        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders: Vec<String> = Vec::new();
        let mut stack = vec![src_dir];
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir).expect("crate src/ must be readable");
            for entry in entries {
                let entry = entry.expect("directory entry must be readable");
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                let contents =
                    std::fs::read_to_string(&path).expect("source file must be valid UTF-8");
                if contents.contains(&needle) {
                    offenders.push(path.display().to_string());
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "found {needle} in: {offenders:?} — this crate's determinism rule (Global \
             Constraint 2, CLAUDE.md) forbids it anywhere iteration order could reach an \
             event, a serialized value, or a rendered string; use Vec/BTreeMap instead"
        );
    }
}
