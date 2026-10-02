//! Where one project folder's own state lives, and how the default database is chosen
//! (docs/design/state-dir.md §4-§6).
//!
//! The default database is no longer `./hephaestus.db` in the project folder. It is
//! `$HEPH_STATE_DIR/projects/<key>/hephaestus.db`, where `<key>` is
//! `hephaestus_gateway::registry::key_for_cwd` — the very key `daemons/<key>.json` carries, so the
//! two trees line up by construction. This module owns only what goes *inside* a project folder
//! (`hephaestus.db`, `evicted/`). The directory names `projects/` and `<key>` belong to
//! `gateway::registry` (`project_dir`, `open_projects_dir`), alongside `daemons/` and its
//! permission rules, so no path literal and no key rule is written twice (state-dir.md §5).
//!
//! It is a LIBRARY module rather than part of `main.rs` so that `tests/end_to_end.rs` — which
//! links this crate's library target only — can compute the exact default path the binary will
//! (state-dir.md §5).
//!
//! Everything here is pure except [`ensure_project_dir`], the one function that touches the
//! filesystem. The environment (`$HEPH_STATE_DIR`, `$HOME`), the canonical cwd and the one
//! `is_file()` probe of a legacy `./hephaestus.db` all stay in `main.rs`, which passes the
//! results in: nothing in this module reads env, opens a database, or looks at the old file.

use std::fs::DirBuilder;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use hephaestus_gateway::registry;

/// The database's file name inside a project folder: `projects/<key>/hephaestus.db`
/// (state-dir.md §1, §5).
// PROVENANCE: state-dir.md §1 — the old `./hephaestus.db` name, kept; only its directory moved.
pub const DB_FILE_NAME: &str = "hephaestus.db";

/// The eviction side-car folder's name inside a project folder: `projects/<key>/evicted/`
/// (state-dir.md §7).
// PROVENANCE: state-dir.md §7's layout; replaces core's in-project `.hephaestus-evicted`.
pub const EVICTED_DIR_NAME: &str = "evicted";

/// `$state_dir/projects/<key>/hephaestus.db` — pure, no IO (state-dir.md §5). `canonical_cwd` is
/// the canonical cwd string the registry already uses for identity (`main.rs`'s `canonical_cwd()`
/// through `to_string_lossy()`, exactly what `DaemonRecord.cwd` stores). The directory comes from
/// [`registry::project_dir`], so the key rule and the `projects/` name exist in one place only.
pub fn default_db_path(state_dir: &Path, canonical_cwd: &str) -> PathBuf {
    registry::project_dir(state_dir, canonical_cwd).join(DB_FILE_NAME)
}

/// `$state_dir/projects/<key>/evicted` — pure, no IO (state-dir.md §5, §7). Where every
/// production session's oversized tool output is saved, whatever `--db` says: the side-cars
/// belong to the folder's state, and the log records each one by absolute path. `core` creates
/// the directory lazily, at the first eviction, inside the `0700` project folder
/// [`ensure_project_dir`] prepared.
pub fn eviction_dir(state_dir: &Path, canonical_cwd: &str) -> PathBuf {
    registry::project_dir(state_dir, canonical_cwd).join(EVICTED_DIR_NAME)
}

/// Which database a process will open — and, the part that matters, whether the user named it
/// (state-dir.md §5). The distinction drives §6's legacy notice: only a *defaulted* database can
/// leave an older `./hephaestus.db` silently behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DbChoice {
    /// `--db PATH` was given: kept exactly as written. It is relative to the current directory,
    /// never creates a folder, and never prints the notice (state-dir.md §5: "An explicit `--db`
    /// is unchanged").
    Explicit(PathBuf),
    /// No `--db`: [`default_db_path`]'s value, `$state_dir/projects/<key>/hephaestus.db`.
    Default(PathBuf),
}

impl DbChoice {
    /// The database path to open, however it was chosen (state-dir.md §5).
    pub fn path(&self) -> &Path {
        match self {
            DbChoice::Explicit(path) | DbChoice::Default(path) => path.as_path(),
        }
    }
}

/// The one resolver every call site shares (state-dir.md §5): [`DbChoice::Explicit`] when `--db`
/// was given, else [`DbChoice::Default`] of [`default_db_path`]. Pure — the argv scan that
/// produced `flag` (`main.rs`'s `db_flag`), the state directory and the canonical cwd are all the
/// caller's, so the daemon and its client, each calling this with the same inputs, name the same
/// database byte for byte.
pub fn resolve_db(flag: Option<PathBuf>, state_dir: &Path, canonical_cwd: &str) -> DbChoice {
    match flag {
        Some(path) => DbChoice::Explicit(path),
        None => DbChoice::Default(default_db_path(state_dir, canonical_cwd)),
    }
}

/// state-dir.md §6's one-line legacy notice, or `None`. It is `Some` only when **all three** hold:
/// the database was defaulted ([`DbChoice::Default`]); `<canonical cwd>/hephaestus.db` is a file
/// (`legacy_present`); and that file is not the default path itself, which could only happen if
/// the cwd *were* its own state folder.
///
/// **Pure.** The caller does the one `is_file()` probe and passes the answer in, so no code in
/// this module can open, read, copy, move or delete the old file (state-dir-plan.md Global
/// Constraint 7). The line goes to **stderr** (`serve` on stdio is NDJSON, `serve --listen`
/// prints exactly one ready line, `gui` exactly one URL line) and is printed on every
/// default-resolving start while the old file is there; no marker file remembers "already told".
pub fn legacy_db_notice(
    choice: &DbChoice,
    canonical_cwd: &Path,
    legacy_present: bool,
) -> Option<String> {
    let DbChoice::Default(new_path) = choice else {
        return None;
    };
    if !legacy_present || canonical_cwd.join(DB_FILE_NAME) == *new_path {
        return None;
    }
    Some(format!(
        "hephaestus: the default database moved — this folder's is now {}; the older \
         ./hephaestus.db here is untouched and no longer opened by default (run with --db \
         ./hephaestus.db to keep using it)",
        new_path.display()
    ))
}

/// state-dir.md §4: prepares this folder's state directory and returns `projects/<key>/`.
/// [`registry::open_projects_dir`] creates `projects/` at `0700` or verifies an existing one —
/// **refused, not repaired**: not a symlink, a directory, owned by this uid, no group or other
/// bit — with the same code `daemons/` gets; then `<key>/` is created inside it at `0700`.
/// `AlreadyExists` is tolerated when the path is a directory. An existing `<key>` is used as it
/// is, even a symlink the user made to put a large database on another volume: only the owner can
/// write into a verified-private `projects/`, so the parent is the boundary.
///
/// Every process that **builds a `Server`** calls this, right after resolving the state directory
/// and the canonical cwd and before anything opens the store, **whatever `--db` says** (the
/// eviction side-cars live here too, §7). The attach clients (`gui`, bare `hephaestus`) and
/// `--help` never call it, and neither does a refused invocation. `evicted/` is not created here:
/// `core` creates it at the first eviction, and SQLite creates `-wal` and `-shm` itself.
///
/// The error is a printable sentence naming the path that failed and why.
pub fn ensure_project_dir(state_dir: &Path, canonical_cwd: &str) -> Result<PathBuf, String> {
    registry::open_projects_dir(state_dir)
        .map_err(|e| format!("cannot use the state directory: {e}"))?;
    let dir = registry::project_dir(state_dir, canonical_cwd);
    match DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => Ok(dir),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if dir.is_dir() {
                Ok(dir)
            } else {
                Err(format!(
                    "cannot use {}: it exists and is not a directory",
                    dir.display()
                ))
            }
        }
        Err(e) => Err(format!("cannot create {}: {e}", dir.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// The spec's own worked example (state-dir.md §2.3, `key_for_cwd`'s first row).
    const CWD: &str = "/Users/alice/src/hephaestus";

    /// A fresh directory under the system temp dir, removed on drop — no `tempfile` dependency
    /// (cli-crate.md §4's minimalism). Uniqueness comes from the process id, the wall clock and a
    /// per-process counter, the same recipe `main.rs`'s own tests use.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> TempDir {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let now_ns = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock is before the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "hephaestus-cli-state-{label}-{}-{now_ns}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create the test directory");
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path)
            .expect("stat the path")
            .permissions()
            .mode()
            & 0o777
    }

    // -- the pure paths (state-dir.md §5) ------------------------------------------------------

    #[test]
    fn default_db_path_is_the_spec_literal() {
        assert_eq!(
            default_db_path(Path::new("/state"), CWD),
            PathBuf::from(
                "/state/projects/-Users-alice-src-hephaestus-c40097763442795b/hephaestus.db"
            )
        );
    }

    #[test]
    fn eviction_dir_is_the_spec_literal() {
        assert_eq!(
            eviction_dir(Path::new("/state"), CWD),
            PathBuf::from("/state/projects/-Users-alice-src-hephaestus-c40097763442795b/evicted")
        );
    }

    #[test]
    fn resolve_db_prefers_the_flag() {
        let choice = resolve_db(
            Some(PathBuf::from("elsewhere/x.db")),
            Path::new("/state"),
            CWD,
        );
        assert_eq!(choice, DbChoice::Explicit(PathBuf::from("elsewhere/x.db")));
        // An explicit `--db` is passed through exactly as written: relative stays relative.
        assert_eq!(choice.path(), Path::new("elsewhere/x.db"));
    }

    #[test]
    fn resolve_db_defaults_without_one() {
        let choice = resolve_db(None, Path::new("/state"), CWD);
        let expected = PathBuf::from(
            "/state/projects/-Users-alice-src-hephaestus-c40097763442795b/hephaestus.db",
        );
        assert_eq!(choice, DbChoice::Default(expected.clone()));
        assert_eq!(choice.path(), expected.as_path());
    }

    // -- the legacy notice (state-dir.md §6) ---------------------------------------------------

    fn defaulted() -> DbChoice {
        resolve_db(None, Path::new("/state"), CWD)
    }

    #[test]
    fn legacy_db_notice_is_the_spec_text_when_defaulted_and_the_old_file_is_present() {
        let notice = legacy_db_notice(&defaulted(), Path::new(CWD), true);
        assert_eq!(
            notice.as_deref(),
            Some(
                "hephaestus: the default database moved — this folder's is now \
                 /state/projects/-Users-alice-src-hephaestus-c40097763442795b/hephaestus.db; \
                 the older ./hephaestus.db here is untouched and no longer opened by default \
                 (run with --db ./hephaestus.db to keep using it)"
            )
        );
    }

    #[test]
    fn legacy_db_notice_is_none_when_the_old_file_is_absent() {
        assert_eq!(legacy_db_notice(&defaulted(), Path::new(CWD), false), None);
    }

    #[test]
    fn legacy_db_notice_is_none_for_an_explicit_db() {
        let explicit = DbChoice::Explicit(PathBuf::from("./hephaestus.db"));
        // Even with the old file present: naming it with `--db` is the notice's own advice.
        assert_eq!(legacy_db_notice(&explicit, Path::new(CWD), true), None);
    }

    #[test]
    fn legacy_db_notice_is_none_when_the_legacy_path_is_the_default_itself() {
        // The cwd *is* its own state folder, so `<cwd>/hephaestus.db` is the default database.
        let cwd = Path::new("/state/projects/-some-key");
        let choice = DbChoice::Default(PathBuf::from("/state/projects/-some-key/hephaestus.db"));
        assert_eq!(legacy_db_notice(&choice, cwd, true), None);
    }

    // -- `ensure_project_dir` (state-dir.md §4) ------------------------------------------------

    #[test]
    fn ensure_project_dir_creates_projects_and_key_owner_only() {
        let tmp = TempDir::new("creates");
        let state_dir = tmp.path().join("state"); // does not exist yet

        let dir =
            ensure_project_dir(&state_dir, CWD).expect("a fresh state directory must be prepared");

        assert_eq!(dir, registry::project_dir(&state_dir, CWD));
        assert!(dir.is_dir(), "{} must exist", dir.display());
        assert_eq!(mode_of(&dir), 0o700, "projects/<key>/ must be owner-only");
        let projects = dir.parent().expect("projects/<key>/ has a parent");
        assert_eq!(mode_of(projects), 0o700, "projects/ must be owner-only");
        assert!(
            !state_dir.join("daemons").exists(),
            "preparing a project folder must never create daemons/"
        );
    }

    #[test]
    fn ensure_project_dir_refuses_a_loose_projects_dir() {
        let tmp = TempDir::new("loose");
        let state_dir = tmp.path().join("state");
        let projects =
            registry::open_projects_dir(&state_dir).expect("create projects/ the ordinary way");
        std::fs::set_permissions(&projects, std::fs::Permissions::from_mode(0o755))
            .expect("loosen projects/");

        let err = ensure_project_dir(&state_dir, CWD)
            .expect_err("a group- or other-accessible projects/ must be refused");

        assert!(
            err.contains(&projects.display().to_string()),
            "must name the offending directory: {err}"
        );
        assert!(
            !registry::project_dir(&state_dir, CWD).exists(),
            "a refused projects/ must leave no <key>/ behind"
        );
        assert_eq!(
            mode_of(&projects),
            0o755,
            "refused, not repaired: the mode must be left as the user had it"
        );
    }

    #[test]
    fn ensure_project_dir_accepts_an_existing_key_dir() {
        let tmp = TempDir::new("existing");
        let state_dir = tmp.path().join("state");
        let first = ensure_project_dir(&state_dir, CWD).expect("first call creates it");
        std::fs::write(first.join("marker"), b"history").expect("write a marker file");

        let second = ensure_project_dir(&state_dir, CWD)
            .expect("an existing <key>/ must be accepted as it is");

        assert_eq!(second, first);
        assert_eq!(
            std::fs::read(first.join("marker")).expect("the marker must survive"),
            b"history"
        );
    }

    #[test]
    fn ensure_project_dir_accepts_a_symlink_to_a_directory_as_the_key_dir() {
        let tmp = TempDir::new("symlinked");
        let state_dir = tmp.path().join("state");
        registry::open_projects_dir(&state_dir).expect("create projects/ the ordinary way");
        // The user's own choice to keep a big database on another volume (state-dir.md §4).
        let elsewhere = tmp.path().join("other-volume");
        std::fs::create_dir_all(&elsewhere).expect("create the symlink target");
        let key_dir = registry::project_dir(&state_dir, CWD);
        std::os::unix::fs::symlink(elsewhere, &key_dir).expect("plant the symlink");

        let dir = ensure_project_dir(&state_dir, CWD)
            .expect("a symlink to a directory must be used as it is");

        assert_eq!(dir, key_dir);
    }

    #[test]
    fn ensure_project_dir_refuses_a_key_path_that_is_not_a_directory() {
        let tmp = TempDir::new("not-a-dir");
        let state_dir = tmp.path().join("state");
        registry::open_projects_dir(&state_dir).expect("create projects/ the ordinary way");
        let key_dir = registry::project_dir(&state_dir, CWD);
        std::fs::write(&key_dir, b"in the way").expect("plant a file at the key's path");

        let err = ensure_project_dir(&state_dir, CWD)
            .expect_err("a file at <key>'s path must be refused");

        assert!(err.contains("not a directory"), "{err}");
        assert!(
            err.contains(&key_dir.display().to_string()),
            "must name the path: {err}"
        );
    }
}
