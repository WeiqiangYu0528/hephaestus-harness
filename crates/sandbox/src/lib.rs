#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! OS sandboxing: macOS Seatbelt first, Landlock/bwrap later (docs/design.md 2.6).
//!
//! Enforcement honesty labels: full | partial, file-effects only. Composed by
//! core behind the ToolOrchestrator seam; this crate knows nothing about the loop.
//!
//! Internal dependencies: NONE.

mod honesty;
mod policy;
mod seatbelt;

pub use honesty::{Backend, Caveat, Enforcement, Unenforced};
pub use policy::{Network, PolicyError, Reads, SandboxPolicy, WritableRoot};
pub use seatbelt::{RUNNER_ERROR_PREFIX, SANDBOX_EXEC, seatbelt_argv, seatbelt_profile};

/// Transform a command into a confined invocation of the same command.
///
/// Total: every input produces a `ConfinedCommand`. Policy errors were rejected at
/// `SandboxPolicy::new`; an unsupported platform is *reported* as
/// `Enforcement::Unenforced`, not thrown — so a caller cannot route around the label by
/// matching a `None` or an `Err` (spec §2).
pub fn confine(command: &[String], policy: &SandboxPolicy) -> ConfinedCommand {
    #[cfg(target_os = "macos")]
    {
        // Seatbelt enforces the file-write policy as written, with one measured gap:
        // a hard link inside a writable root reaches the inode outside it (spec §5.2).
        // Hence Partial, never Full — no v1 backend has closed its last caveat.
        ConfinedCommand {
            argv: seatbelt::seatbelt_argv(command, policy),
            enforcement: Enforcement::Partial {
                backend: Backend::MacosSeatbelt,
                caveats: honesty::MACOS_SEATBELT_CAVEATS,
            },
            profile: Some(seatbelt::seatbelt_profile(policy)),
            writable_root_count: policy.writable_roots().len(),
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        // No stub backend, by design (spec §6): a `landlock_confine` that returns its input is
        // a silent no-op wearing the name of a sandbox. The honest artifact is the absence of a
        // backend plus a label that says so, on the same channel a real backend uses.
        ConfinedCommand {
            argv: command.to_vec(),
            enforcement: Enforcement::Unenforced {
                reason: Unenforced::UnsupportedPlatform {
                    os: std::env::consts::OS,
                },
            },
            profile: None,
            writable_root_count: policy.writable_roots().len(),
        }
    }
}

/// The argv to spawn and the label describing what confining it achieved, produced together
/// by [`confine`] so the two can never come apart.
#[must_use = "a ConfinedCommand that is never spawned confines nothing"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinedCommand {
    argv: Vec<String>,
    enforcement: Enforcement,
    profile: Option<String>,
    writable_root_count: usize,
}

impl ConfinedCommand {
    /// The argv to spawn **and** the label describing what confining it achieved.
    ///
    /// There is deliberately no accessor returning the argv alone: a caller that can get the
    /// command without the label will eventually be a caller that spawns without reading it
    /// (spec §5.3). Discarding it requires writing `let (argv, _) =`, which is visible in a
    /// diff and greppable in review — that is the whole of the guarantee, and it is not more.
    pub fn into_parts(self) -> (Vec<String>, Enforcement) {
        (self.argv, self.enforcement)
    }

    /// Peek at the label without consuming, for logging before the spawn decision.
    pub fn enforcement(&self) -> Enforcement {
        self.enforcement
    }

    /// The generated Seatbelt profile, when there is one. `None` off macOS. Present so
    /// `core` can log the exact text that was enforced.
    pub fn profile(&self) -> Option<&str> {
        self.profile.as_deref()
    }

    /// The full one-line honesty label: `Display for Enforcement` (Task 2) with the policy's
    /// root count **appended**. This is the string `core` logs and may return to the model on
    /// a denial, following codex's rule that denials go to the model.
    ///
    /// e.g. `partial (macos-seatbelt): reads unrestricted; network uncontrolled; hard links
    /// out of a writable root are not blocked; file writes confined to 2 roots`
    ///
    /// Two rules, both load-bearing (spec §5.4):
    /// - **Append, never splice.** `format!("{enforcement}; {clause}")`. Inserting the clause
    ///   after the colon would couple this method to `Display`'s internal punctuation.
    /// - **Nothing is appended when `!enforcement.is_enforced()`.** The count describes what
    ///   the policy *asked for*; on an unenforced line nothing was confined, so
    ///   `unenforced (…); file writes confined to 2 roots` would contradict itself inside one
    ///   sentence. `Display`'s reason clause is already the complete statement.
    pub fn label(&self) -> String {
        let enforcement = self.enforcement;
        if !enforcement.is_enforced() {
            return enforcement.to_string();
        }
        let clause = match self.writable_root_count {
            0 => "all file writes denied".to_string(),
            1 => "file writes confined to 1 root".to_string(),
            n => format!("file writes confined to {n} roots"),
        };
        format!("{enforcement}; {clause}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    // Acceptance criterion (not a runtime test): `there_is_no_argv_accessor`.
    // `grep -n 'pub fn' crates/sandbox/src/lib.rs` must show only `into_parts`, `enforcement`,
    // `profile`, and `label` on `ConfinedCommand` — no accessor returns the argv without the
    // enforcement label (spec §5.3, Global Constraint 7). Recorded here so a reviewer runs the
    // grep deliberately rather than trusting that no such accessor was added.

    /// A uniquely-named temporary directory, removed when dropped. Same shape as the
    /// `TempDir` helpers in `policy.rs` and `seatbelt.rs` — process id + an atomic counter,
    /// unique per call even under a parallel `cargo test`.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "hephaestus-sandbox-lib-test-{label}-{}-{counter}",
                std::process::id(),
            ));
            std::fs::create_dir_all(&dir).expect("create unique temp dir for lib test");
            Self(dir)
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

    /// Test 1, the pin. Runs on every platform: no v1 backend — macOS included — ever reports
    /// `Full`. Spec §5.2 and §10 Q5 both rest on this test existing.
    #[test]
    fn no_backend_reports_full() {
        let tmp = TempDir::new("no-full-roots");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let command = vec!["/bin/echo".to_string()];
        assert!(!matches!(
            confine(&command, &policy).enforcement(),
            Enforcement::Full { .. }
        ));

        let read_only = SandboxPolicy::read_only();
        assert!(!matches!(
            confine(&command, &read_only).enforcement(),
            Enforcement::Full { .. }
        ));
    }

    /// Test 2. One test, cfg-selected expectation, so neither platform silently skips it.
    #[test]
    fn label_states_the_vocabulary_on_every_platform() {
        let tmp = TempDir::new("vocab");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let command = vec!["/bin/echo".to_string()];
        let label = confine(&command, &policy).label();

        assert!(label.contains("reads unrestricted"), "label was: {label}");
        assert!(label.contains("network uncontrolled"), "label was: {label}");

        #[cfg(target_os = "macos")]
        assert!(label.contains("hard links"), "label was: {label}");
        #[cfg(not(target_os = "macos"))]
        assert!(
            label.contains("no sandbox backend is implemented"),
            "label was: {label}"
        );
    }

    /// Test 3, macOS only. Off macOS there is no policy clause at all — that is test 3b's
    /// job, asserted separately because the two tests assert opposite things.
    #[cfg(target_os = "macos")]
    #[test]
    fn label_names_the_root_count() {
        let tmp = TempDir::new("root-count");
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let command = vec!["/bin/echo".to_string()];

        let two_roots = SandboxPolicy::new([a.clone(), b.clone()]).unwrap();
        assert!(
            confine(&command, &two_roots)
                .label()
                .ends_with("; file writes confined to 2 roots")
        );

        let one_root = SandboxPolicy::new([a]).unwrap();
        assert!(
            confine(&command, &one_root)
                .label()
                .ends_with("; file writes confined to 1 root")
        );

        let read_only = SandboxPolicy::read_only();
        assert!(
            confine(&command, &read_only)
                .label()
                .ends_with("; all file writes denied")
        );
    }

    /// Test 3b, non-macOS only. The label must not claim a confinement that did not happen
    /// (spec §5.4).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn unenforced_label_has_no_policy_clause() {
        let tmp = TempDir::new("unenforced-no-clause");
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let policy = SandboxPolicy::new([a, b]).unwrap();
        let command = vec!["/bin/echo".to_string()];

        let label = confine(&command, &policy).label();
        assert!(!label.contains("confined to"), "label was: {label}");
        assert!(
            label.ends_with("the full authority of the invoking user"),
            "label was: {label}"
        );
    }

    /// Test 4. Destructure and use both halves.
    #[test]
    fn into_parts_yields_both() {
        let tmp = TempDir::new("into-parts");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let command = vec!["/bin/echo".to_string(), "hi".to_string()];

        let (argv, enforcement) = confine(&command, &policy).into_parts();
        assert!(argv.iter().any(|arg| arg == "hi"));
        assert!(!matches!(enforcement, Enforcement::Full { .. }));
    }

    /// Test 5, macOS only.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_argv_is_the_seatbelt_invocation() {
        let tmp = TempDir::new("macos-argv");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let command = vec!["/bin/echo".to_string(), "hi".to_string()];

        let (argv, _) = confine(&command, &policy).into_parts();
        assert_eq!(argv[0], SANDBOX_EXEC);
        let separator = argv.iter().position(|arg| arg == "--").unwrap();
        assert_eq!(&argv[separator + 1..], &command[..]);
    }

    /// Test 6, non-macOS only.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_argv_is_the_command_unchanged() {
        let tmp = TempDir::new("non-macos-argv");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let command = vec!["/bin/echo".to_string(), "hi".to_string()];

        let confined = confine(&command, &policy);
        assert!(confined.profile().is_none());
        let (argv, _) = confined.into_parts();
        assert_eq!(argv, command);
    }

    /// Test 7. Pins Global Constraints 3 and 4: `confine` spawns nothing and touches no
    /// filesystem. `tmp` is a directory made solely for this test, so its entry count
    /// (starting empty) is not disturbed by unrelated tests running in parallel — a check
    /// against the shared OS temp directory would be flaky for that reason.
    #[test]
    fn confine_is_pure() {
        let tmp = TempDir::new("purity");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let command = vec!["/bin/echo".to_string()];

        let entries_before = std::fs::read_dir(tmp.path()).unwrap().count();
        let first = confine(&command, &policy);
        let second = confine(&command, &policy);
        let entries_after = std::fs::read_dir(tmp.path()).unwrap().count();

        assert_eq!(first, second);
        assert_eq!(entries_before, entries_after);
    }
}
