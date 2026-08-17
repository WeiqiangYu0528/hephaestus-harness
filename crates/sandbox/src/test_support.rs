//! Shared test scaffolding: the temp-directory helper used by three `#[cfg(test)]` modules in
//! this crate (`policy.rs`, `seatbelt.rs`, `lib.rs`) — three call sites is the threshold past
//! which a copy-pasted helper is a maintenance liability rather than a convenience (Task 5
//! Step 0 item 5).
//!
//! `tests/seatbelt_enforcement.rs` cannot use this module and does not try to: integration
//! tests link this crate as an external dependency, and `#[cfg(test)]` items are never part of
//! a crate's compiled public API, so they are invisible from outside the crate regardless of
//! visibility keywords. That test file keeps its own copy of this same helper, on purpose — see
//! the comment beside it there before "fixing" this by making `TempDir` `pub`, which would ship
//! test scaffolding as part of the crate's real API.

use std::path::{Path, PathBuf};

/// A uniquely-named temporary directory, removed when dropped. Unique per call — process id
/// plus an atomic counter — so it is safe even under a parallel `cargo test`.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    /// `label` distinguishes directories from different call sites when listing the OS temp
    /// directory by hand; it plays no role in uniqueness, which the counter alone guarantees.
    pub(crate) fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "hephaestus-sandbox-test-{label}-{}-{counter}",
            std::process::id(),
        ));
        std::fs::create_dir_all(&dir).expect("create unique temp dir for test");
        Self(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
