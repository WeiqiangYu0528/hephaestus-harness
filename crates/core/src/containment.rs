//! File-tool containment + protected paths (auto-mode-plan.md Task 0b, docs/design/auto-mode.md
//! §10.5, ratified §12 Q6).
//!
//! `write`/`edit` run in-process and unsandboxed in every mode (auto-mode.md §1). This module
//! answers, for one call's own target path, whether it sits [`WriteTarget::Inside`] the
//! session's writable envelope, is [`WriteTarget::Protected`] even though it is inside, is
//! [`WriteTarget::Outside`] that envelope, or is [`WriteTarget::Unresolvable`] — the answer
//! `policy.rs`'s `AllowlistPolicy::decide` turns into `Allow` or a verbatim `Ask` summary.
//!
//! Every item here is `pub(crate)`: this module has no public export (auto-mode-plan.md's
//! Version accounting table says so explicitly), and its only callers are `policy.rs` (this
//! crate) and `sandboxed.rs`'s `SandboxedExec::new`, which builds its own roots from
//! [`session_writable_roots`] too — so the bash envelope and the write-tool envelope can never
//! disagree (auto-mode.md §10.5 point 1).
//!
//! **No new `std::fs` in `core`.** Canonicalization goes entirely through
//! `hephaestus_sandbox::SandboxPolicy::new`, the same `std::fs::canonicalize` the bash envelope
//! already uses (core spec §6.3) — this module performs no filesystem call of its own.

use std::path::{Component, Path, PathBuf};

use hephaestus_sandbox::{PolicyError, SandboxPolicy};

/// The roots every `bash` sandbox is built from, in every mode: the session cwd and
/// `std::env::temp_dir()` (auto-mode.md §10.5 point 1). The ONE list — `SandboxedExec::new`,
/// Task 7's `session_sandbox_policy`, and [`classify_write`] all call this, so the bash
/// envelope and the write-tool envelope cannot disagree.
///
/// The temp dir does not ask (auto-mode.md §10.5): in Auto a sandboxed `bash` writes there
/// unasked, so asking the write tool there would protect nothing.
pub(crate) fn session_writable_roots(cwd: &Path) -> [PathBuf; 2] {
    [cwd.to_path_buf(), std::env::temp_dir()]
}

/// What a `write`/`edit` target is, relative to the session's envelope (auto-mode.md §10.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WriteTarget {
    /// Inside a writable root and not on the protected list: `Allow`, as today.
    Inside,
    /// Inside the project (under the canonical cwd) but on the §10.5 protected list.
    Protected {
        /// The protected path, relative to cwd, in its ORIGINAL case — matching was
        /// case-insensitive (point 3), display is not.
        rel: String,
    },
    /// Outside every writable root.
    Outside {
        /// The tool's own lexical resolution of the call's `path` argument
        /// (`hephaestus_tools::path::resolve`).
        lexical: PathBuf,
        /// The canonicalized target — differs from `lexical` only when a symlink moved it.
        canonical: PathBuf,
    },
    /// The target, or the session cwd itself, could not be resolved well enough to answer the
    /// containment question. Fails closed to `Ask`, never `Allow`.
    Unresolvable {
        /// The tool's own lexical resolution of the call's `path` argument.
        lexical: PathBuf,
        /// Why resolution failed, for the Ask summary.
        detail: String,
    },
}

/// Classifies `path_arg` (a `write`/`edit` call's raw `path` argument) against the session's
/// envelope (auto-mode.md §10.5 points 2-4).
///
/// Step order here is deliberately NOT the spec prose's own order: the envelope is built from
/// `cwd` directly, first, with no ancestor walk — a `cwd` that cannot resolve at all (deleted
/// out from under a running session) fails closed right there
/// (`nonexistent_cwd_fails_closed_to_ask`), before an ancestor-walking canonicalization of the
/// SAME `cwd` could paper over the identical problem by resolving to some existing grandparent
/// instead. This also matches `SandboxedExec::new`'s own construction: a `cwd` that cannot build
/// a bash sandbox cannot build a file-tool envelope either.
pub(crate) fn classify_write(cwd: &Path, path_arg: &str) -> WriteTarget {
    let lexical = hephaestus_tools::path::resolve(cwd, path_arg);

    let envelope = match SandboxPolicy::new(session_writable_roots(cwd)) {
        Ok(policy) => policy,
        Err(err) => {
            return WriteTarget::Unresolvable {
                lexical,
                detail: format!("the session's writable envelope could not be built: {err}"),
            };
        }
    };

    // The canonical cwd is used ONLY to compute the protected-list's relative path (point 4) —
    // NOT an envelope root: `SandboxPolicy::new` drops a root nested inside another one, so a
    // cwd under the temp dir would otherwise vanish from the envelope entirely and this walk
    // would have nothing to compare against. `cwd` resolving here is guaranteed by `envelope`
    // above having already succeeded (every one of its roots, `cwd` included, canonicalized).
    let canonical_cwd = match canonicalize_longest_existing_ancestor(cwd) {
        Ok(path) => path,
        Err(detail) => return WriteTarget::Unresolvable { lexical, detail },
    };

    let canonical = match canonicalize_longest_existing_ancestor(&lexical) {
        Ok(path) => path,
        Err(detail) => return WriteTarget::Unresolvable { lexical, detail },
    };

    let inside_envelope = envelope
        .writable_roots()
        .iter()
        .any(|root| is_within(&canonical, root.as_path()));
    if !inside_envelope {
        return WriteTarget::Outside { lexical, canonical };
    }

    if is_within(&canonical, &canonical_cwd)
        && let Ok(rel) = canonical.strip_prefix(&canonical_cwd)
        && is_protected(rel)
    {
        return WriteTarget::Protected {
            rel: rel.display().to_string(),
        };
    }

    WriteTarget::Inside
}

/// Pure: `path` equals `root` or has it as a leading run of components — a COMPONENT prefix, so
/// `/w/proj2` is never mistaken for a prefix of `/w/proj`. Case-SENSITIVE (auto-mode.md §10.5
/// point 3): a case mismatch can only make a path look more `Outside`, never more `Inside`.
pub(crate) fn is_within(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

/// Canonicalizes the longest existing ancestor of `path` and re-appends the missing lexical
/// tail (auto-mode.md §10.5 point 2). Each attempt goes through `SandboxPolicy::new`, so the
/// canonicalization is the sandbox crate's own `std::fs::canonicalize` — `core` adds no
/// `std::fs` of its own. `NotFound` walks up one component at a time; any other error fails
/// closed. `/` always resolves, so this terminates.
fn canonicalize_longest_existing_ancestor(path: &Path) -> Result<PathBuf, String> {
    let mut candidate = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match SandboxPolicy::new([candidate.clone()]) {
            Ok(policy) => {
                let mut resolved = policy.writable_roots()[0].as_path().to_path_buf();
                for component in tail.iter().rev() {
                    resolved.push(component);
                }
                return Ok(resolved);
            }
            Err(PolicyError::RootUnresolvable {
                kind: std::io::ErrorKind::NotFound,
                ..
            }) => {
                let Some(name) = candidate.file_name().map(std::ffi::OsStr::to_os_string) else {
                    // `candidate` has no file name left to pop (it is already `/`, or
                    // equivalent) and still did not resolve above — `/` is documented to
                    // always resolve, so reaching this is a genuine, unexpected failure rather
                    // than a case this walk is meant to handle. Fail closed.
                    return Err(format!(
                        "no existing ancestor resolves for {}",
                        path.display()
                    ));
                };
                tail.push(name);
                candidate.pop();
            }
            Err(other) => return Err(other.to_string()),
        }
    }
}

/// The §10.5 point 4 protected list, checked against `rel`'s components, ASCII-lowercased —
/// case-INSENSITIVE (point 3): `.GIT/CONFIG` matches on every OS, so matching more names can
/// only add an `Ask`, never remove one. `.gitattributes` is deliberately absent (point 4): it is
/// an ordinary in-tree file edited in ordinary work, and §10.1's harness hardening already
/// neutralizes the filter it would otherwise enable.
fn is_protected(rel: &Path) -> bool {
    let lowered: Vec<String> = rel
        .components()
        .map(|component| match component {
            Component::Normal(part) => part.to_string_lossy().to_ascii_lowercase(),
            other => other.as_os_str().to_string_lossy().to_ascii_lowercase(),
        })
        .collect();
    let parts: Vec<&str> = lowered.iter().map(String::as_str).collect();
    matches!(
        parts.as_slice(),
        [".git"]
            | ["hephaestus.toml"]
            | [".mcp.json"]
            | [".git", "config"]
            | [".git", "commondir"]
            | [".git", "config.worktree"]
            | [".git", "hooks", ..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `is_within` is a component prefix, and case-sensitive (auto-mode.md §10.5 point 3).
    #[test]
    fn is_within_is_component_prefix_and_case_sensitive() {
        assert!(is_within(Path::new("/w/proj/x"), Path::new("/w/proj")));
        assert!(!is_within(Path::new("/w/proj2/x"), Path::new("/w/proj")));
        assert!(!is_within(Path::new("/w/PROJ/x"), Path::new("/w/proj")));
        assert!(is_within(Path::new("/w/proj"), Path::new("/w/proj")));
    }
}
