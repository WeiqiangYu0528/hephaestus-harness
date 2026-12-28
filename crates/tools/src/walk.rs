//! The directory walker and the glob-to-regex matcher (spec §5.1, §8.6). The walker is the
//! shared backbone for `glob` (this task) and `grep` (Task 4): both need "every file beneath a
//! root, sorted, skip `.git`, don't follow symlinked directories" and neither should reimplement
//! it. `GlobMatcher` compiles a pattern to a single `regex::Regex` — the crate's only regex
//! engine and its only pattern matcher (design.md §5.1, §8.6): `regex` guarantees linear time,
//! so a model-authored catastrophic pattern cannot hang a call, a safety property a hand-rolled
//! matcher would not carry.

use std::io;
use std::path::{Path, PathBuf};

use crate::ops::{FileKind, FsOperations};

/// The one directory name this walker never descends into, at any depth.
const SKIPPED_DIR: &str = ".git";

/// How many leading bytes [`looks_binary`] (and `read`'s own sniff) look at before deciding a
/// file is binary. Shared so `read`, `glob`'s future sibling `grep`, and any other tool that
/// needs the same sniff agree on one number.
pub const BINARY_SNIFF_BYTES: usize = 8 * 1024;

/// A depth-first walk over `FsOperations`, sorted by name at every level, that never follows
/// symlinked directories (cycle safety without bookkeeping) and never descends `.git`.
pub struct Walker<'a> {
    fs: &'a dyn FsOperations,
    root: &'a Path,
}

impl<'a> Walker<'a> {
    /// A walker rooted at `root`, reading through `fs`.
    pub fn new(fs: &'a dyn FsOperations, root: &'a Path) -> Self {
        Walker { fs, root }
    }

    /// Every file beneath `root`, in deterministic order, as paths relative to `root`.
    /// Directory read errors are collected, not fatal: an unreadable subdirectory must not
    /// lose the rest of the search.
    pub fn files(&self) -> WalkResult {
        let mut files = Vec::new();
        let mut unreadable = Vec::new();
        self.walk(self.root, &mut files, &mut unreadable);
        WalkResult { files, unreadable }
    }

    /// Recurse into `dir`, appending files found (relative to `self.root`) to `files` and
    /// unreadable directories to `unreadable`. `FsOperations::read_dir` already sorts by name,
    /// so processing entries in the order it returns them is what makes this walk
    /// deterministic without a `HashMap`/`HashSet` anywhere (Global Constraint 12).
    fn walk(
        &self,
        dir: &Path,
        files: &mut Vec<PathBuf>,
        unreadable: &mut Vec<(PathBuf, io::Error)>,
    ) {
        let entries = match self.fs.read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => {
                unreadable.push((dir.to_path_buf(), e));
                return;
            }
        };

        for entry in entries {
            let path = dir.join(&entry.name);
            match entry.kind {
                FileKind::File => self.push_relative(&path, files),
                FileKind::Dir => {
                    if entry.name == SKIPPED_DIR {
                        continue;
                    }
                    self.walk(&path, files, unreadable);
                }
                FileKind::Symlink => {
                    // `read_dir` never resolves symlinks, so the only way to know whether this
                    // one points at a file or a directory is `stat`, which does follow them. A
                    // directory target is never descended — that is what makes a symlink cycle
                    // terminate without any visited-path bookkeeping. A dangling or otherwise
                    // unreadable target is silently skipped: it did not fail to read a
                    // directory, so it has no place in `unreadable`.
                    if let Ok(meta) = self.fs.stat(&path)
                        && meta.kind == FileKind::File
                    {
                        self.push_relative(&path, files);
                    }
                }
                FileKind::Other => {}
            }
        }
    }

    fn push_relative(&self, path: &Path, files: &mut Vec<PathBuf>) {
        if let Ok(rel) = path.strip_prefix(self.root) {
            files.push(rel.to_path_buf());
        }
    }
}

/// The result of [`Walker::files`].
pub struct WalkResult {
    /// Every file found beneath the walker's root, relative to it.
    pub files: Vec<PathBuf>,
    /// Directories that could not be read, paired with the error each produced. The walk
    /// continues past every one of these rather than aborting.
    pub unreadable: Vec<(PathBuf, io::Error)>,
}

/// A glob compiled to a regex over the relative path (spec §8.6). `**/` -> `(?:[^/]+/)*`, a
/// trailing `/**` -> `(?:/[^/]+)+`, a bare `**` -> `.*`, `*` -> `[^/]*`, `?` -> `[^/]`,
/// `[a-z]` passed through, everything else escaped. `*` does not match a leading dot; `**` in
/// any position does — it is a segment operator, not a name matcher. No brace expansion.
#[derive(Debug)]
pub struct GlobMatcher {
    re: regex::Regex,
}

impl GlobMatcher {
    /// `Err` carries a message naming the offending construct, suitable for the model.
    pub fn compile(pattern: &str) -> Result<Self, String> {
        if pattern.contains('{') || pattern.contains('}') {
            return Err(format!(
                "glob pattern {pattern:?} uses brace expansion ({{a,b}}), which this crate does \
                 not support — split it into separate glob calls instead"
            ));
        }

        // Bare "**": the whole pattern is the segment operator alone. Per the spec's amended
        // translation table (§8.6), it matches every relative path the walker yields — `**` is
        // a segment operator, not a name matcher, so (like `**/`) it carries no opinion about a
        // leading dot either.
        if pattern == "**" {
            return regex::Regex::new("^.*$")
                .map(|re| GlobMatcher { re })
                .map_err(|e| format!("invalid glob pattern {pattern:?}: {e}"));
        }

        let chars: Vec<char> = pattern.chars().collect();
        let mut re_src = String::from("^");
        let mut i = 0;
        // Whether the next character begins a path segment (the start of the pattern, or right
        // after a literal `/`). Only `*` cares: a `*` at a segment start must not match a
        // leading dot, so a bare `*.rs` cannot pick up a dotfile by accident.
        let mut at_segment_start = true;

        while i < chars.len() {
            // Trailing "/**": the pattern ends with this three-char suffix. Consumed as a unit
            // — including the `/` — so the literal prefix before it (e.g. "src") cannot
            // accidentally prefix-match something unrelated like "srcx". Per the spec's amended
            // translation table this is "one or more path segments", following `**/`'s own
            // dotfile precedent: segments matched by `[^/]+` are not excluded for a leading dot.
            if chars[i] == '/'
                && chars.get(i + 1) == Some(&'*')
                && chars.get(i + 2) == Some(&'*')
                && i + 3 == chars.len()
            {
                re_src.push_str("(?:/[^/]+)+");
                i += 3;
                at_segment_start = false;
                continue;
            }

            match chars[i] {
                '*' if chars.get(i + 1) == Some(&'*') && chars.get(i + 2) == Some(&'/') => {
                    re_src.push_str("(?:[^/]+/)*");
                    i += 3;
                    at_segment_start = true;
                }
                '*' => {
                    i += 1;
                    if at_segment_start {
                        // Rust regex has no lookahead. Split on whether the first
                        // star consumes a character. For the empty case the next
                        // atom itself must exclude a dot (including ? and ranges).
                        while chars.get(i) == Some(&'*') {
                            i += 1;
                        }
                        match chars.get(i) {
                            None | Some('/' | '.') => re_src.push_str("[^/.][^/]*"),
                            Some('?') => {
                                re_src.push_str("[^/.][^/]*");
                                i += 1;
                            }
                            Some('[') => {
                                let end =
                                    chars[i..].iter().position(|c| *c == ']').ok_or_else(|| {
                                        format!("invalid glob pattern {pattern:?}: unclosed class")
                                    })? + i
                                        + 1;
                                let class: String = chars[i..end].iter().collect();
                                re_src.push_str(&format!("(?:[^/.][^/]*{class}|[{class}&&[^/.]])"));
                                i = end;
                            }
                            // A non-dot literal can safely start the segment.
                            Some(_) => re_src.push_str("(?:[^/.][^/]*)?"),
                        }
                    } else {
                        re_src.push_str("[^/]*");
                    }
                    at_segment_start = false;
                }
                '?' => {
                    re_src.push_str("[^/]");
                    i += 1;
                    at_segment_start = false;
                }
                '[' => {
                    // Passed through verbatim as a regex character class, `]`-terminated (or to
                    // the end of the pattern, which `Regex::new` below will then reject).
                    re_src.push('[');
                    i += 1;
                    while i < chars.len() {
                        re_src.push(chars[i]);
                        let closed = chars[i] == ']';
                        i += 1;
                        if closed {
                            break;
                        }
                    }
                    at_segment_start = false;
                }
                c => {
                    re_src.push_str(&regex::escape(&c.to_string()));
                    at_segment_start = c == '/';
                    i += 1;
                }
            }
        }
        re_src.push('$');

        regex::Regex::new(&re_src)
            .map(|re| GlobMatcher { re })
            .map_err(|e| format!("invalid glob pattern {pattern:?}: {e}"))
    }

    /// Whether `relative_path` matches this glob.
    pub fn is_match(&self, relative_path: &str) -> bool {
        self.re.is_match(relative_path)
    }
}

/// Keep an incomplete scan distinguishable from a clean miss in collapsed output.
pub(crate) fn partial_scan(body: &str) -> bool {
    body.lines().next_back().is_some_and(|line| {
        line.starts_with("[skipped ")
            && (line.ends_with(" unreadable files]") || line.ends_with(" unreadable directories]"))
    })
}

/// A NUL byte in the first `BINARY_SNIFF_BYTES` bytes of a file means "binary". Shared with
/// `read`/`grep`.
pub fn looks_binary(prefix: &[u8]) -> bool {
    prefix.contains(&0u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FailOn, FailingFs, TempDir};

    #[test]
    fn leading_star_can_be_empty_without_exposing_dotfiles() {
        for pattern in [
            "**/*test*.py",
            "**/*?est*.py",
            "**/*[.t]est*.py",
            "**/*[a-z]est*.py",
        ] {
            let m = GlobMatcher::compile(pattern).unwrap();
            for name in [
                "test_guests.py",
                "nested/test_guests.py",
                "my_test_guests.py",
            ] {
                assert!(m.is_match(name), "{pattern} should find {name}");
            }
            for name in [".est.py", ".test.py", "nested/.test_guests.py"] {
                assert!(!m.is_match(name), "{pattern} should skip {name}");
            }
        }
        assert!(!GlobMatcher::compile("*.py").unwrap().is_match(".py"));
        assert!(
            GlobMatcher::compile("**/.test*.py")
                .unwrap()
                .is_match(".test.py")
        );
    }

    #[test]
    fn both_search_tools_find_the_guest_tests() {
        use crate::{
            testutil::ctx,
            tool::Tool,
            tools::{glob::Glob, grep::Grep},
        };
        let dir = TempDir::new("guest-search");
        for file in [
            "test_guests.py",
            "my_test_guests.py",
            "lib/test_guests.py",
            ".test_guests.py",
        ] {
            dir.write(file, "needle");
        }
        let local = crate::ops::local::LocalFsOperations;
        let context = ctx(dir.path(), &local);
        let pattern = "**/*test*.py";
        let glob = Glob
            .execute(&context, serde_json::json!({"pattern":pattern}))
            .unwrap();
        let grep = Grep
            .execute(
                &context,
                serde_json::json!({"mode":"files","glob":pattern,"pattern":"needle"}),
            )
            .unwrap();
        for result in [glob, grep] {
            assert_eq!(
                result.body.lines().take(3).collect::<Vec<_>>(),
                ["lib/test_guests.py", "my_test_guests.py", "test_guests.py"]
            );
            assert!(!result.body.contains(".test_guests.py"));
        }
    }

    #[test]
    fn partial_scan_distinguishes_misses_from_inaccessible_paths() {
        assert!(partial_scan(
            "[no matches]\n[skipped 1 unreadable directories]"
        ));
        assert!(partial_scan("[skipped 2 unreadable files]"));
        assert!(!partial_scan("[no matches]"));
        assert!(!partial_scan("[skipped 1 binary files]"));
    }

    // ---- GlobMatcher (pure, no filesystem) ----

    #[test]
    fn double_star_matches_nested_rs_files_under_src() {
        let m = GlobMatcher::compile("src/**/*.rs").unwrap();
        assert!(m.is_match("src/a.rs"));
        assert!(m.is_match("src/a/b/c.rs"));
        assert!(!m.is_match("tests/a.rs"));
        assert!(!m.is_match("src/a.md"));
    }

    #[test]
    fn single_star_does_not_cross_a_slash() {
        let m = GlobMatcher::compile("*.rs").unwrap();
        assert!(m.is_match("a.rs"));
        assert!(!m.is_match("src/a.rs"));
    }

    #[test]
    fn question_mark_matches_exactly_one_character() {
        let m = GlobMatcher::compile("?.rs").unwrap();
        assert!(m.is_match("a.rs"));
        assert!(!m.is_match("ab.rs"));
    }

    #[test]
    fn bracket_range_passes_through_as_a_character_class() {
        let m = GlobMatcher::compile("[ab].rs").unwrap();
        assert!(m.is_match("a.rs"));
        assert!(m.is_match("b.rs"));
        assert!(!m.is_match("c.rs"));
    }

    #[test]
    fn star_does_not_match_a_leading_dot() {
        let m = GlobMatcher::compile("*").unwrap();
        assert!(!m.is_match(".hidden"));
    }

    #[test]
    fn double_star_slash_does_match_a_leading_dot_file() {
        let m = GlobMatcher::compile("**/.hidden").unwrap();
        assert!(m.is_match(".hidden"));
        assert!(m.is_match("sub/.hidden"));
    }

    #[test]
    fn trailing_double_star_matches_nested_files_under_the_prefix() {
        // Task 3 review finding I2: `Glob::description` promises "`**` matches zero or more
        // path segments" for `**` in any position, but only the three-char `**/` sequence had
        // segment semantics — `src/**` degraded to two single `*` translations and silently
        // missed nested files. Pinned per the amended spec §8.6 translation table.
        let m = GlobMatcher::compile("src/**").unwrap();
        assert!(m.is_match("src/a.rs"));
        assert!(m.is_match("src/a/b.rs"));
        assert!(!m.is_match("srcx/a.rs"));
    }

    #[test]
    fn bare_double_star_matches_every_relative_path() {
        // The other half of I2: a pattern that is exactly `**`, with no other characters,
        // matches every relative path the walker yields — top-level or nested.
        let m = GlobMatcher::compile("**").unwrap();
        assert!(m.is_match("a.rs"));
        assert!(m.is_match("src/a/b.rs"));
    }

    #[test]
    fn trailing_and_bare_double_star_traverse_hidden_paths() {
        // Dotfile decision (spec §8.6 amendment): both new forms follow `**/`'s existing
        // precedent, not `*`'s — `**` is a segment operator, not a name matcher, so it carries
        // no opinion about a segment's leading character.
        let trailing = GlobMatcher::compile("src/**").unwrap();
        assert!(trailing.is_match("src/.hidden/a.rs"));

        let bare = GlobMatcher::compile("**").unwrap();
        assert!(bare.is_match(".hidden"));
    }

    #[test]
    fn regex_metacharacters_in_a_literal_segment_are_escaped() {
        let m = GlobMatcher::compile("a+b.rs").unwrap();
        assert!(m.is_match("a+b.rs"));
        assert!(!m.is_match("aab.rs"));
    }

    #[test]
    fn brace_expansion_is_rejected_naming_the_construct() {
        let err = GlobMatcher::compile("{a,b}.rs").unwrap_err();
        assert!(
            err.contains("brace expansion"),
            "error should name brace expansion: {err}"
        );
    }

    // ---- Walker (against TempDir) ----

    #[test]
    fn nested_files_come_back_sorted_and_relative() {
        let dir = TempDir::new("walk-sorted");
        dir.write("a.txt", "a");
        dir.write("b/1.txt", "1");
        dir.write("b/2.txt", "2");
        dir.write("c.txt", "c");
        let local = crate::ops::local::LocalFsOperations;

        let result = Walker::new(&local, dir.path()).files();

        assert!(result.unreadable.is_empty());
        assert_eq!(
            result.files,
            vec![
                PathBuf::from("a.txt"),
                PathBuf::from("b/1.txt"),
                PathBuf::from("b/2.txt"),
                PathBuf::from("c.txt"),
            ]
        );
    }

    #[test]
    fn dot_git_is_never_descended() {
        let dir = TempDir::new("walk-skip-git");
        dir.write(".git/config", "[core]");
        dir.write("src/main.rs", "fn main() {}");
        let local = crate::ops::local::LocalFsOperations;

        let result = Walker::new(&local, dir.path()).files();

        assert_eq!(result.files, vec![PathBuf::from("src/main.rs")]);
    }

    #[test]
    fn symlinked_directory_is_not_descended_and_a_cycle_terminates() {
        // `loop` points back at the walk's own root, so a walker that descended it would
        // recurse forever. Guarded with a bounded receive (mirrors read.rs's FIFO test) so a
        // regression hangs this one test instead of the whole suite.
        let dir = TempDir::new("walk-symlink-cycle");
        dir.write("a/inside.txt", "x");
        std::os::unix::fs::symlink(dir.path(), dir.path().join("a/loop")).unwrap();

        let root = dir.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let local = crate::ops::local::LocalFsOperations;
            let result = Walker::new(&local, &root).files();
            let _ = tx.send(result.files);
        });

        let files = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("walking a symlink cycle should terminate, not hang");
        assert_eq!(files, vec![PathBuf::from("a/inside.txt")]);
    }

    #[test]
    fn symlink_to_a_regular_file_is_included_in_results() {
        // Pins the deliberate policy (spec §5, walk's `FileKind::Symlink` arm): a symlink
        // whose target is a file is stat'd and included exactly like a real file. Without this
        // test the entire `FileKind::Symlink` arm could be deleted and the suite would stay
        // green (Task 3 review finding I1).
        let dir = TempDir::new("walk-symlink-to-file");
        let target = dir.write("real.txt", "x");
        std::os::unix::fs::symlink(&target, dir.path().join("link.txt")).unwrap();
        let local = crate::ops::local::LocalFsOperations;

        let result = Walker::new(&local, dir.path()).files();

        assert!(result.unreadable.is_empty());
        assert_eq!(
            result.files,
            vec![PathBuf::from("link.txt"), PathBuf::from("real.txt")]
        );
    }

    #[test]
    fn dangling_symlink_is_skipped_and_unreadable_stays_empty() {
        // The other half of the same policy: a symlink whose target does not exist is silently
        // skipped — it is not a file to include, and it did not fail to read a *directory*, so
        // it has no place in `unreadable` either (Task 3 review finding I1).
        let dir = TempDir::new("walk-dangling-symlink");
        std::os::unix::fs::symlink(
            dir.path().join("missing.txt"),
            dir.path().join("dangling.txt"),
        )
        .unwrap();
        let local = crate::ops::local::LocalFsOperations;

        let result = Walker::new(&local, dir.path()).files();

        assert!(result.files.is_empty());
        assert!(result.unreadable.is_empty());
    }

    #[test]
    fn unreadable_directory_is_collected_while_siblings_still_appear() {
        let dir = TempDir::new("walk-unreadable-sibling");
        dir.write("a/x.txt", "x");
        dir.write("b/y.txt", "y");
        let a_path = dir.path().join("a");
        let local = crate::ops::local::LocalFsOperations;
        let failing = FailingFs::new(
            &local,
            FailOn::ReadDir(a_path.clone(), io::ErrorKind::PermissionDenied),
        );

        let result = Walker::new(&failing, dir.path()).files();

        assert_eq!(result.files, vec![PathBuf::from("b/y.txt")]);
        assert_eq!(result.unreadable.len(), 1);
        assert_eq!(result.unreadable[0].0, a_path);
        assert_eq!(
            result.unreadable[0].1.kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn walker_output_is_deterministic_across_runs() {
        let dir = TempDir::new("walk-determinism");
        dir.write("z/1.txt", "1");
        dir.write("z/2.txt", "2");
        dir.write("m.txt", "m");
        dir.write("a/nested/deep.txt", "d");
        let local = crate::ops::local::LocalFsOperations;
        let walker = Walker::new(&local, dir.path());

        let first = walker.files().files;
        let second = walker.files().files;

        assert_eq!(first, second);
    }

    // ---- looks_binary ----

    #[test]
    fn looks_binary_detects_a_nul_byte() {
        assert!(looks_binary(b"abc\0def"));
        assert!(!looks_binary(b"plain text"));
        assert!(!looks_binary(b""));
    }
}
