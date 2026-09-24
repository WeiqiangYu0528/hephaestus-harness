#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! OS sandboxing: macOS Seatbelt first, Landlock/bwrap later (docs/design.md 2.6).
//!
//! Enforcement honesty labels: full | partial, file-effects only. Composed by
//! core behind the ToolOrchestrator seam; this crate knows nothing about the loop.
//!
//! Internal dependencies: NONE.

mod bwrap;
mod honesty;
mod policy;
mod seatbelt;
#[cfg(test)]
mod test_support;

pub use bwrap::BWRAP;
pub use honesty::{Backend, Caveat, Enforcement, Unenforced};
pub use policy::{
    Network, PolicyError, ReadOnlyKind, ReadOnlyPath, Reads, SandboxPolicy, WritableRoot,
    ensure_dir, is_directory,
};
// `seatbelt_argv` is deliberately not re-exported: see its doc comment in `seatbelt.rs` and
// Task 5 Step 0 item 2 (Global Constraint 7a, spec §5.3). `seatbelt_profile`, `SANDBOX_EXEC`,
// and `RUNNER_ERROR_PREFIX` carry no `Enforcement` and stay public. `bwrap_argv` is not
// re-exported for the same reason (sandbox-linux.md Task 1) — `BWRAP` alone is.
pub use seatbelt::{RUNNER_ERROR_PREFIX, SANDBOX_EXEC, seatbelt_profile};
// `probe_backend` is defined in this file, not a submodule (Task 7 review fix) — it is the one
// piece of IO this crate performs, deliberately kept out of `confine`'s own pure path.

/// Transform a command into a confined invocation of the same command.
///
/// Total: every input produces a `ConfinedCommand`. Policy errors were rejected at
/// `SandboxPolicy::new`; an unsupported platform is *reported* as
/// `Enforcement::Unenforced`, not thrown — so a caller cannot route around the label by
/// matching a `None` or an `Err` (spec §2).
///
/// Branches on `cfg!(target_os = "macos")` / `cfg!(target_os = "linux")` (runtime-constant
/// `bool`s), not on `#[cfg(target_os = …)]` (a compile-time-erased attribute), **deliberately**:
/// every arm calls only platform-independent code (Global Constraint 14 / this item's Global
/// Constraint 17 — neither `seatbelt.rs` nor `bwrap.rs` carries a `cfg(target_os = …)` of its
/// own, precisely so each type-checks and stays reachable on every target), so all three arms
/// compile unconditionally either way, and `cfg!()` is what keeps `seatbelt::seatbelt_argv` and
/// `bwrap::bwrap_argv` — both `pub(crate)`, neither re-exported, so neither is presumed live by
/// the dead-code lint on its own — reachable from a non-macOS/non-Linux
/// `cargo clippy --all-targets -- -D warnings`. With `#[cfg(target_os = "macos")]` instead, the
/// macOS arm (`seatbelt_argv`'s only call site) is erased outright on every other platform, so
/// the plain `lib` target there has no consumer for it at all — the exact plan defect Step 0
/// item 1 fixed for `MACOS_SEATBELT_CAVEATS`, recurring here because item 2's fix removed the
/// `pub` re-export that had been the constant's stand-in immunity. At runtime this still takes
/// exactly one arm, identically to the attribute form: `cfg!()` is a compile-time constant, so
/// the branch not matching the actual target is dead-code-eliminated by the optimizer, not
/// skipped by hand-written logic.
pub fn confine(command: &[String], policy: &SandboxPolicy) -> ConfinedCommand {
    if cfg!(target_os = "macos") {
        // Seatbelt enforces the file-write policy as written, with one measured gap:
        // a hard link inside a writable root reaches the inode outside it (spec §5.2).
        // Hence Partial, never Full — no v1 backend has closed its last caveat.
        ConfinedCommand {
            argv: seatbelt::seatbelt_argv(command, policy),
            enforcement: Enforcement::Partial {
                backend: Backend::MacosSeatbelt,
                caveats: Backend::MacosSeatbelt.caveats_for(policy.network),
                network: policy.network,
            },
            profile: Some(seatbelt::seatbelt_profile(policy)),
            writable_root_count: policy.writable_roots().len(),
            // Seatbelt emits a deny line for every carve-out, present or absent (spec §7.1,
            // seatbelt.rs) — the count `label()` reports is simply all of them.
            read_only_emitted_count: policy.read_only_paths().len(),
        }
    } else if cfg!(target_os = "linux") {
        // bwrap enforces the file-write policy as written, with one measured gap: hard links
        // out of a writable root (reused from the macOS caveat, sandbox-linux.md §5.1; measured
        // shared in a container, Task 5, 2026-09-23). The predicted device-node gap did not
        // hold — a recursive `--ro-bind / /` carries a `nodev` `/dev` into the user namespace,
        // refusing every device-node write outright rather than leaving one open, and `--dev
        // /dev` (bwrap.rs) restores `/dev/null`/`/dev/full` without reopening it
        // (`Caveat::DeviceNodeWrites` deleted, honesty.rs). Hence Partial, never Full, exactly
        // as on macOS.
        ConfinedCommand {
            argv: bwrap::bwrap_argv(command, policy),
            enforcement: Enforcement::Partial {
                backend: Backend::LinuxBubblewrap,
                caveats: Backend::LinuxBubblewrap.caveats_for(policy.network),
                network: policy.network,
            },
            // `None`, not "`None` off macOS": the bwrap policy has no out-of-band text at all —
            // it *is* the argv, which `core` can already log (spec §3.4).
            profile: None,
            writable_root_count: policy.writable_roots().len(),
            // bwrap skips an absent `Literal` (spec §7.1, bwrap.rs) — the count `label()`
            // reports is what this backend actually emitted, not what the policy asked for.
            // Re-review item A: it now also skips a `Literal` whose own path is a symlink
            // (`Presence::Symlink`, `bwrap.rs`'s pass 2) — that entry is never bound by name
            // either, so it must not be counted here any more than an absent one is. A
            // symlink's separately recorded, resolved TARGET is its own `Literal` entry with
            // `Presence::File`/`Directory` and IS counted, exactly like any other literal.
            read_only_emitted_count: policy
                .read_only_paths()
                .iter()
                .filter(|carve_out| {
                    !(carve_out.kind() == crate::policy::ReadOnlyKind::Literal
                        && matches!(
                            carve_out.presence(),
                            crate::policy::Presence::Absent | crate::policy::Presence::Symlink
                        ))
                })
                .count(),
        }
    } else {
        // No stub backend, by design (spec §6): a `landlock_confine` that returns its input is
        // a silent no-op wearing the name of a sandbox. The honest artifact is the absence of a
        // backend plus a label that says so, on the same channel a real backend uses. Reached
        // only by non-macOS, non-Linux Unix hosts (sandbox-linux.md §7).
        ConfinedCommand {
            argv: command.to_vec(),
            enforcement: Enforcement::Unenforced {
                reason: Unenforced::UnsupportedPlatform {
                    os: std::env::consts::OS,
                },
            },
            profile: None,
            writable_root_count: policy.writable_roots().len(),
            // Nothing was confined, so nothing was emitted; `label()` never reads this field
            // for an unenforced invocation anyway (see its own doc).
            read_only_emitted_count: 0,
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
    /// The number of read-only carve-outs this **backend actually emitted** (auto-mode-plan.md
    /// Task 2) — not `policy.read_only_paths().len()`: on bwrap an absent `Literal` is skipped
    /// (`bwrap.rs`), so the two can differ. `label()` is the only reader.
    read_only_emitted_count: usize,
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

    /// The generated Seatbelt profile, when there is one. `None` on every backend but macOS
    /// Seatbelt — not because the fact is unavailable off macOS, but because the bwrap policy
    /// has no out-of-band text at all: it *is* the argv, which `core` can already log
    /// (sandbox-linux.md §3.4). Present so `core` can log the exact text that was enforced.
    pub fn profile(&self) -> Option<&str> {
        self.profile.as_deref()
    }

    /// The full one-line honesty label: `Display for Enforcement` (Task 2) with the policy's
    /// root count **appended**. This is the string `core` logs and may return to the model on
    /// a denial, following codex's rule that denials go to the model.
    ///
    /// e.g. `partial (macos-seatbelt): reads unrestricted; network uncontrolled; hard links
    /// out of a writable root are not blocked; file writes confined to 2 roots, 3 read-only
    /// paths inside them`
    ///
    /// Two rules, both load-bearing (spec §5.4):
    /// - **Append, never splice.** `format!("{enforcement}; {clause}")`. Inserting the clause
    ///   after the colon would couple this method to `Display`'s internal punctuation.
    /// - **Nothing is appended when `!enforcement.is_enforced()`.** The count describes what
    ///   the policy *asked for*; on an unenforced line nothing was confined, so
    ///   `unenforced (…); file writes confined to 2 roots` would contradict itself inside one
    ///   sentence. `Display`'s reason clause is already the complete statement.
    ///
    /// **When carve-outs were emitted** (auto-mode-plan.md Task 2), the root clause gains a
    /// second part, singular/plural exactly as the root clause itself is: `, 1 read-only path
    /// inside them` / `, N read-only paths inside them`. `read_only_emitted_count` is what
    /// **this backend actually emitted**, not `policy.read_only_paths().len()` — on bwrap an
    /// absent `Literal` is skipped, so a carve-out the policy asked for may not be counted here
    /// (`bwrap.rs`). Unchanged (no `, … read-only path(s)` clause at all) when nothing was
    /// emitted.
    pub fn label(&self) -> String {
        let enforcement = self.enforcement;
        if !enforcement.is_enforced() {
            return enforcement.to_string();
        }
        let root_clause = match self.writable_root_count {
            0 => "all file writes denied".to_string(),
            1 => "file writes confined to 1 root".to_string(),
            n => format!("file writes confined to {n} roots"),
        };
        let clause = match self.read_only_emitted_count {
            0 => root_clause,
            1 => format!("{root_clause}, 1 read-only path inside them"),
            n => format!("{root_clause}, {n} read-only paths inside them"),
        };
        format!("{enforcement}; {clause}")
    }
}

/// Probes whether this host can actually run bubblewrap confinement, beyond `bwrap` merely
/// being the architecture-selected backend (review fix, `core::policy::auto_mode_unavailable_
/// reason`, Task 7). `confine` decides purely from `cfg!(target_os = "linux")` and does no
/// IO (Global Constraint 4) — so it reports the Linux backend as enforced even on a host where
/// `/usr/bin/bwrap` is missing, or where user-namespace creation is refused (e.g. Ubuntu 24.04's
/// default `kernel.apparmor_restrict_unprivileged_userns=1`). This function is the IO `confine`
/// itself may never do: it spawns the exact argv shape [`crate::confine`] generates for the
/// Linux backend — `bwrap --unshare-user --ro-bind / / --dev /dev -- /bin/true` — and reports
/// whether bubblewrap could actually confine anything here.
///
/// `Ok(())` when the probe command exits successfully. `Err` carries bwrap's own first stderr
/// line (or, if `bwrap` itself could not be spawned at all, a description of the spawn error) —
/// deciding what a human-facing refusal SAYS is the caller's job, not this function's.
///
/// Not gated behind `#[cfg(target_os = "linux")]`, the same Global Constraint 17 reasoning
/// `confine` itself follows: this function type-checks and stays reachable on every target.
/// Calling it on a host with no `bwrap` at all (macOS included) just fails the spawn and reports
/// that — no production caller does so, because the caller gates on `target_os` itself
/// (`core::policy::auto_mode_unavailable_reason`).
pub fn probe_backend() -> Result<(), String> {
    match std::process::Command::new(BWRAP)
        .args([
            "--unshare-user",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--",
            "/bin/true",
        ])
        .output()
    {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let first_line = stderr.lines().next().unwrap_or("").trim();
            Err(if first_line.is_empty() {
                format!("{BWRAP} exited with {} and no stderr output", output.status)
            } else {
                first_line.to_string()
            })
        }
        Err(spawn_err) => Err(format!("failed to spawn {BWRAP}: {spawn_err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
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

    /// Test 2. One test, cfg-selected expectation, so no platform silently skips it. Three
    /// arms now, not two: macOS, Linux, and everything else (parent Global Constraint 14).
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
        // Linux names only hard links too (Task 5, 2026-09-23, measured in a container): the
        // predicted device-node gap was refuted, `Caveat::DeviceNodeWrites` was deleted
        // (honesty.rs), and `LINUX_BUBBLEWRAP_CAVEATS` is now exactly `[HardLinkTraversal]`.
        #[cfg(target_os = "linux")]
        assert!(label.contains("hard links"), "label was: {label}");
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        assert!(
            label.contains("no sandbox backend is implemented"),
            "label was: {label}"
        );
    }

    /// Test 3, macOS and Linux. Off both there is no policy clause at all — that is test 3b's
    /// job, asserted separately because the two tests assert opposite things. The root-count
    /// clause is a policy fact and does not vary by backend (sandbox-linux.md plan Task 3).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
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

    /// Test 3b, neither macOS nor Linux. The label must not claim a confinement that did not
    /// happen (spec §5.4). Narrowed from "non-macOS" to "non-macOS, non-Linux" now that Linux
    /// also confines and also carries a policy clause (sandbox-linux.md plan Task 3).
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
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

    /// Linux twin of `macos_argv_is_the_seatbelt_invocation`: `confine`'s argv is the bwrap
    /// invocation, not the command unchanged — added alongside the macOS/Linux `profile()`
    /// pair (Task 3 test 4) so the argv claim is symmetric too, not only the profile claim.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_argv_is_the_bwrap_invocation() {
        let tmp = TempDir::new("linux-argv");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let command = vec!["/bin/echo".to_string(), "hi".to_string()];

        let (argv, _) = confine(&command, &policy).into_parts();
        assert_eq!(argv[0], BWRAP);
        let separator = argv.iter().position(|arg| arg == "--").unwrap();
        assert_eq!(&argv[separator + 1..], &command[..]);
    }

    /// Test 6, neither macOS nor Linux. Narrowed from "non-macOS" now that Linux confines too
    /// (sandbox-linux.md plan Task 3) — its own argv claim is `linux_argv_is_the_bwrap_invocation`
    /// above, the opposite of "unchanged".
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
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

    /// Task 3 test 4. macOS confine yields a profile; Linux confine does not — the bwrap
    /// policy has no out-of-band text at all (spec §3.4). Both arms, neither skipped.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_confine_returns_a_profile() {
        let tmp = TempDir::new("macos-profile");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let command = vec!["/bin/echo".to_string()];
        assert!(confine(&command, &policy).profile().is_some());
    }

    /// Task 3 test 4, Linux half.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_confine_returns_no_profile() {
        let tmp = TempDir::new("linux-profile");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let command = vec!["/bin/echo".to_string()];
        assert!(confine(&command, &policy).profile().is_none());
    }

    /// Test 7. Pins Global Constraints 3 and 4: `confine` spawns nothing and touches no
    /// filesystem.
    ///
    /// The filesystem assertion is rewritten from Task 4's (an unchanged directory entry
    /// count — near-vacuous, and racy against any test that ever watched a shared directory)
    /// to two positive assertions over the crate's own output, which observe no shared state
    /// and are therefore parallel-safe by construction (Task 5 Step 0 item 3). Both guard
    /// against the realistic violation: an implementation that writes the profile to a temp
    /// file and passes `-f <path>` instead of `-p <profile text>`. They are macOS/Linux-only
    /// because off both `confine` emits no profile and no platform-specific argv to make
    /// either claim about.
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

        // The Linux twin of the macOS block above: the absence of a profile element and the
        // presence of BWRAP as argv[0] (sandbox-linux.md plan Task 3 test 5). The "no argv
        // element names an existing filesystem path" assertion is **deliberately widened**
        // here relative to the macOS block: bwrap's roots are their own raw argv elements
        // (spec §3.4 — no `-D` indirection), and `--ro-bind / /` puts two literal `/`
        // elements in the argv, so both must be allowed alongside BWRAP itself. `--dev /dev`
        // is allowed too: the ro-bind of / carries a nodev /dev inside the user namespace, so
        // bwrap.rs mounts a real /dev over it. This is a widening, not a weakening — every
        // element that is *not* BWRAP, `/`, `/dev`, or a known writable root must still name
        // nothing that exists.
        #[cfg(target_os = "linux")]
        {
            assert!(first.profile().is_none());
            let (argv, _) = first.into_parts();
            assert_eq!(argv[0], BWRAP);

            let root_paths: Vec<String> = policy
                .writable_roots()
                .iter()
                .map(|r| r.as_path().display().to_string())
                .collect();

            for arg in &argv {
                if arg == BWRAP || arg == "/" || arg == "/dev" || root_paths.contains(arg) {
                    continue;
                }
                assert!(
                    !Path::new(arg).exists(),
                    "argv element names an existing filesystem path outside BWRAP, the \
                     --ro-bind '/' elements, the --dev /dev element (real /dev mounted over \
                     the ro-bind's nodev copy), and the writable roots: {arg}"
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
            read_only_emitted_count: 0,
        };

        let label = confined.label();
        assert!(!label.contains("confined to"), "label was: {label}");
    }

    /// Task 2 test. Three present carve-outs (a directory literal, a file literal, a subpath)
    /// all get emitted on both backends, so the label names all three.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn label_names_read_only_paths() {
        let tmp = TempDir::new("label-read-only");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let git_dir = root.join(".git");
        std::fs::create_dir(&git_dir).unwrap();
        let hooks = git_dir.join("hooks");
        std::fs::create_dir(&hooks).unwrap();
        let config = git_dir.join("config");
        std::fs::write(&config, "").unwrap();

        let policy = SandboxPolicy::new([root])
            .unwrap()
            .with_read_only([
                (hooks, ReadOnlyKind::Subpath),
                (config, ReadOnlyKind::Literal),
                (git_dir, ReadOnlyKind::Literal),
            ])
            .unwrap();
        let command = vec!["/bin/echo".to_string()];

        let label = confine(&command, &policy).label();
        assert!(
            label.ends_with("; file writes confined to 1 root, 3 read-only paths inside them"),
            "label was: {label}"
        );
    }

    /// Task 2 test, Linux only. An absent `Literal` is not counted — bwrap skips it, so `M` is
    /// what this backend actually emitted (2: the directory-literal self-bind and the subpath
    /// ro-bind), not the 3 carve-outs the policy asked for. The macOS twin would count all 3
    /// (Seatbelt emits every carve-out, present or absent), which is exactly why this test is
    /// backend-specific rather than shared with `label_names_read_only_paths` above.
    #[cfg(target_os = "linux")]
    #[test]
    fn label_counts_only_emitted_carve_outs_on_linux() {
        let tmp = TempDir::new("label-linux-absent");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let git_dir = root.join(".git");
        std::fs::create_dir(&git_dir).unwrap();
        let hooks = git_dir.join("hooks");
        std::fs::create_dir(&hooks).unwrap();
        let absent = root.join("hephaestus.toml");

        let policy = SandboxPolicy::new([root])
            .unwrap()
            .with_read_only([
                (git_dir, ReadOnlyKind::Literal),
                (hooks, ReadOnlyKind::Subpath),
                (absent, ReadOnlyKind::Literal),
            ])
            .unwrap();
        let command = vec!["/bin/echo".to_string()];

        let label = confine(&command, &policy).label();
        assert!(
            label.ends_with("; file writes confined to 1 root, 2 read-only paths inside them"),
            "label was: {label}"
        );
    }
}
