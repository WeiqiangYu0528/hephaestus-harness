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
#[cfg(test)]
mod test_support;

pub use honesty::{Backend, Caveat, Enforcement, Unenforced};
pub use policy::{Network, PolicyError, Reads, SandboxPolicy, WritableRoot};
// `seatbelt_argv` is deliberately not re-exported: see its doc comment in `seatbelt.rs` and
// Task 5 Step 0 item 2 (Global Constraint 7a, spec §5.3). `seatbelt_profile`, `SANDBOX_EXEC`,
// and `RUNNER_ERROR_PREFIX` carry no `Enforcement` and stay public.
pub use seatbelt::{RUNNER_ERROR_PREFIX, SANDBOX_EXEC, seatbelt_profile};

/// Transform a command into a confined invocation of the same command.
///
/// Total: every input produces a `ConfinedCommand`. Policy errors were rejected at
/// `SandboxPolicy::new`; an unsupported platform is *reported* as
/// `Enforcement::Unenforced`, not thrown — so a caller cannot route around the label by
/// matching a `None` or an `Err` (spec §2).
///
/// Branches on `cfg!(target_os = "macos")` (a runtime-constant `bool`), not on
/// `#[cfg(target_os = "macos")]` (a compile-time-erased attribute), **deliberately**: both arms
/// call only platform-independent code (Global Constraint 14 — `seatbelt.rs` has no
/// `cfg(target_os = …)` of its own, precisely so it type-checks and stays reachable on every
/// target), so both compile unconditionally either way, and `cfg!()` is what keeps
/// `seatbelt::seatbelt_argv` — `pub(crate)` since Task 5 Step 0 item 2, no longer `pub` and
/// therefore no longer presumed live by the dead-code lint on its own — reachable from a
/// non-macOS `cargo clippy --all-targets -- -D warnings`. With `#[cfg(target_os = "macos")]`
/// instead, the macOS arm (`seatbelt_argv`'s only call site) is erased outright on every other
/// platform, so the plain `lib` target there has no consumer for it at all — the exact plan
/// defect Step 0 item 1 fixed for `MACOS_SEATBELT_CAVEATS`, recurring here because item 2's fix
/// removed the `pub` re-export that had been the constant's stand-in immunity. At runtime this
/// still takes exactly one arm, identically to the attribute form: `cfg!()` is a compile-time
/// constant, so the branch not matching the actual target is dead-code-eliminated by the
/// optimizer, not skipped by hand-written logic.
pub fn confine(command: &[String], policy: &SandboxPolicy) -> ConfinedCommand {
    if cfg!(target_os = "macos") {
        // Seatbelt enforces the file-write policy as written, with one measured gap:
        // a hard link inside a writable root reaches the inode outside it (spec §5.2).
        // Hence Partial, never Full — no v1 backend has closed its last caveat.
        ConfinedCommand {
            argv: seatbelt::seatbelt_argv(command, policy),
            enforcement: Enforcement::Partial {
                backend: Backend::MacosSeatbelt,
                caveats: Backend::MacosSeatbelt.caveats(),
            },
            profile: Some(seatbelt::seatbelt_profile(policy)),
            writable_root_count: policy.writable_roots().len(),
        }
    } else {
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
    use crate::test_support::TempDir;
    #[cfg(target_os = "macos")]
    use std::path::Path;

    // Acceptance criterion (not a runtime test): `there_is_no_argv_accessor`.
    // `grep -n 'pub fn' crates/sandbox/src/lib.rs` must show only `into_parts`, `enforcement`,
    // `profile`, and `label` on `ConfinedCommand` — no accessor returns the argv without the
    // enforcement label (spec §5.3, Global Constraint 7). Recorded here so a reviewer runs the
    // grep deliberately rather than trusting that no such accessor was added.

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
    /// filesystem.
    ///
    /// The filesystem assertion is rewritten from Task 4's (an unchanged directory entry
    /// count — near-vacuous, and racy against any test that ever watched a shared directory)
    /// to two positive assertions over the crate's own output, which observe no shared state
    /// and are therefore parallel-safe by construction (Task 5 Step 0 item 3). Both guard
    /// against the realistic violation: an implementation that writes the profile to a temp
    /// file and passes `-f <path>` instead of `-p <profile text>`. They are macOS-only because
    /// off macOS `confine` emits no profile and no seatbelt argv to make either claim about.
    #[test]
    fn confine_is_pure() {
        let tmp = TempDir::new("purity");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        // Deliberately not an existing path (unlike `/bin/echo`, used elsewhere in this file):
        // this test's own second assertion checks that no argv element names an existing
        // filesystem path, and a real, absolute command path would be a false positive.
        let command = vec!["not-a-real-executable-for-purity-test".to_string()];

        let first = confine(&command, &policy);
        let second = confine(&command, &policy);
        assert_eq!(first, second);

        #[cfg(target_os = "macos")]
        {
            let expected_profile = seatbelt_profile(&policy);
            let (argv, _) = first.into_parts();

            assert!(
                argv.iter().any(|arg| arg == &expected_profile),
                "profile text does not appear verbatim as an argv element: {argv:?}"
            );

            for arg in &argv {
                if arg == SANDBOX_EXEC || arg.starts_with("WRITABLE_ROOT_") {
                    continue;
                }
                assert!(
                    !Path::new(arg).exists(),
                    "argv element names an existing filesystem path outside SANDBOX_EXEC and \
                     the WRITABLE_ROOT_n values: {arg}"
                );
            }
        }
    }

    /// Test 8, macOS only. `ConfinedCommand::profile()` is exactly the `-p` argv element —
    /// asserted directly, rather than only inferred from `confine_is_pure`'s "profile text
    /// appears somewhere in argv" check (test 7) plus the argv shape pinned in `seatbelt.rs`.
    /// This is the identity itself: the same `String` `profile()` returns is the one at
    /// `argv[2]`.
    #[cfg(target_os = "macos")]
    #[test]
    fn profile_accessor_is_the_argv_p_element() {
        let tmp = TempDir::new("profile-identity");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let command = vec!["/bin/echo".to_string(), "hi".to_string()];

        let confined = confine(&command, &policy);
        let profile = confined
            .profile()
            .expect("macOS confine yields a profile")
            .to_string();
        let (argv, _) = confined.into_parts();

        assert_eq!(argv[0], SANDBOX_EXEC);
        assert_eq!(argv[1], "-p");
        assert_eq!(argv[2], profile);
    }

    /// Item 4 (Step 0): an **ungated** guard for the unenforced-label rule. Test 3b above
    /// (`unenforced_label_has_no_policy_clause`) covers the same rule but is `cfg`'d to
    /// non-macOS only, so a macOS developer can delete the guard in `label()` and the suite
    /// stays green. This test constructs a `ConfinedCommand` directly — reachable because
    /// `tests` is a child module of this file, so the struct's private fields are visible here
    /// — with `Enforcement::Unenforced` and a **non-zero** `writable_root_count`. The non-zero
    /// count is the whole point: with zero, this test would pass even against a deleted guard.
    #[test]
    fn unenforced_label_has_no_policy_clause_with_nonzero_roots() {
        let confined = ConfinedCommand {
            argv: vec!["/bin/echo".to_string()],
            enforcement: Enforcement::Unenforced {
                reason: Unenforced::UnsupportedPlatform { os: "linux" },
            },
            profile: None,
            writable_root_count: 3,
        };

        let label = confined.label();
        assert!(!label.contains("confined to"), "label was: {label}");
    }
}
