//! Lexical path resolution (spec §6). No filesystem access, no symlink following, no
//! containment decision — `core` is the one crate that compares a resolved path against its
//! roots.
//!
//! File-tool containment is enforced in `hephaestus_core`'s `containment` module
//! (`classify_write`), which is what makes `write`/`edit` ask outside the project, and on
//! protected paths, in every mode.

use std::path::{Component, Path, PathBuf};

/// Resolve `path` against `cwd` and normalize `.` / `..` lexically. Touches no filesystem,
/// follows no symlink, makes no decision: `core` compares the result against its roots
/// (spec §6).
///
/// Resolution is not containment: an absolute `path`, or enough `..` components, can escape
/// `cwd` entirely. That is deliberate (spec §6) — the check belongs to `core`.
pub fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let candidate = Path::new(path);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        cwd.join(candidate)
    };
    normalize(&joined)
}

/// Model-facing rendering: relative to `cwd` when inside it, absolute otherwise.
pub fn display_path(path: &Path, cwd: &Path) -> String {
    match path.strip_prefix(cwd) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".to_string(),
        Ok(rel) => rel.display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

/// Collapse `.` and `..` components lexically, without touching the filesystem. A `..` that
/// would climb above the root is kept as-is (mirrors `PathBuf::pop`'s refusal to pop past a
/// root component).
///
/// `pub(crate)` rather than private: `roots::project_root` reuses this exact lexical collapse
/// so a `cwd` argument built with `..` components climbs the intended ancestors before the
/// `.git` walk starts, rather than each call site hand-rolling its own copy.
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(component.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_joins_relative_path() {
        assert_eq!(resolve(Path::new("/w"), "a/b"), PathBuf::from("/w/a/b"));
    }

    #[test]
    fn resolve_normalizes_dot_and_dotdot() {
        assert_eq!(resolve(Path::new("/w"), "./a/../b"), PathBuf::from("/w/b"));
    }

    #[test]
    fn resolve_is_not_containment() {
        // An absolute argument escapes `cwd` entirely — resolution is not containment.
        assert_eq!(
            resolve(Path::new("/w"), "/etc/passwd"),
            PathBuf::from("/etc/passwd")
        );
    }

    #[test]
    fn resolve_dotdot_can_climb_above_cwd() {
        assert_eq!(resolve(Path::new("/w"), "../x"), PathBuf::from("/x"));
    }

    #[test]
    fn display_path_relative_inside_cwd() {
        let cwd = Path::new("/w");
        let path = Path::new("/w/a/b");
        assert_eq!(display_path(path, cwd), "a/b");
    }

    #[test]
    fn display_path_absolute_outside_cwd() {
        let cwd = Path::new("/w");
        let path = Path::new("/etc/passwd");
        assert_eq!(display_path(path, cwd), "/etc/passwd");
    }
}
