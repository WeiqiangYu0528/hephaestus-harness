//! `Enforcement` — the reported fact, per invocation, of what confining a command actually
//! achieved.

use crate::policy::Network;

/// What confining a command actually achieved. A **reported fact**, never a configured
/// claim (`reports/deepseek-harness.md`).
#[must_use = "the enforcement label is the honest answer to `was this actually sandboxed?`; \
              discarding it is the failure mode this type exists to prevent"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Enforcement {
    /// The backend enforces every rule the policy expresses, with no known gap.
    ///
    /// **No v1 backend returns this.** It is kept in the vocabulary because it is the state a
    /// future backend earns by closing its last caveat; `no_backend_reports_full` (Task 4)
    /// pins that nothing constructs it today.
    ///
    /// Variant-level `#[non_exhaustive]` (Global Constraint 10a, spec §5.5): this makes
    /// `Full { .. }` a compile error (`E0639`) outside this crate, so an enforcement claim
    /// can only ever be minted here — `Backend` is public, so without this a downstream crate
    /// could otherwise construct and log a label this design says nothing may honestly
    /// produce. No test covers this attribute: the failure it prevents is a *downstream*
    /// compile error, and a test written inside this crate can always construct its own
    /// variants, so it would observe nothing.
    #[non_exhaustive]
    Full {
        /// The backend that achieved full enforcement.
        backend: Backend,
        /// The network posture this invocation was confined under (auto-mode-plan.md Task 1).
        network: Network,
    },
    /// The backend enforces the policy with known, enumerated gaps.
    ///
    /// Variant-level `#[non_exhaustive]` for the same reason as `Full` (Global Constraint
    /// 10a, spec §5.5): it also blocks the quieter forgery `Partial { caveats: &[] }`, which
    /// would claim better enforcement than any backend delivers by omitting every caveat. Not
    /// tested for the same reason as `Full` — unobservable from inside this crate.
    #[non_exhaustive]
    Partial {
        /// The backend that performed the (partial) enforcement.
        backend: Backend,
        /// Every known gap in that enforcement, named so the caller does not have to guess.
        caveats: &'static [Caveat],
        /// The network posture this invocation was confined under (auto-mode-plan.md Task 1).
        network: Network,
    },
    /// Nothing was confined. The command runs exactly as it would have unconfined.
    ///
    /// **Deliberately left constructible outside this crate — the asymmetry is the ruling,
    /// not an oversight (spec §5.5).** Forging this variant can only ever *under*-claim
    /// enforcement, which is safe in the direction that matters; and `core` needs to
    /// construct one to exercise its own unenforced-path handling from a macOS dev machine,
    /// where `confine` will never hand it one. A variant that *asserts* enforcement (`Full`,
    /// `Partial`) is minted only by this crate; a variant that *disclaims* it is anyone's to
    /// build.
    Unenforced {
        /// Why nothing was confined.
        reason: Unenforced,
    },
}

impl Enforcement {
    /// False for `Unenforced` only. `Partial` is enforcement — with holes.
    pub fn is_enforced(self) -> bool {
        !matches!(self, Enforcement::Unenforced { .. })
    }

    /// The backend that ran, if any.
    pub fn backend(self) -> Option<Backend> {
        match self {
            Enforcement::Full { backend, .. } | Enforcement::Partial { backend, .. } => {
                Some(backend)
            }
            Enforcement::Unenforced { .. } => None,
        }
    }

    /// Empty for `Full` and `Unenforced`.
    pub fn caveats(self) -> &'static [Caveat] {
        match self {
            Enforcement::Partial { caveats, .. } => caveats,
            Enforcement::Full { .. } | Enforcement::Unenforced { .. } => &[],
        }
    }

    /// The network posture this invocation was confined under. `None` for `Unenforced` —
    /// nothing was confined, so no network rule was ever applied (auto-mode-plan.md Task 1).
    pub fn network(self) -> Option<Network> {
        match self {
            Enforcement::Full { network, .. } | Enforcement::Partial { network, .. } => {
                Some(network)
            }
            Enforcement::Unenforced { .. } => None,
        }
    }
}

// `reads unrestricted` is hard-coded rather than derived from `Reads` because it is a marker,
// not a setting (policy.rs), and has exactly one variant today. The day it gains a second
// variant, this string goes stale and the compiler will not catch it — `markers_are_fixed`
// (policy.rs) is the tripwire that must be updated alongside it (spec §5.4).
//
// The network clause is no longer fixed (auto-mode-plan.md Task 1: `Network` gained `Denied`)
// — `network_clause` derives it from the `Enforcement::Full`/`Partial` variants' own carried
// `Network`, via an exhaustive match with no `_` arm (Global Constraint 21), so a third
// `Network` variant fails to compile here until this function accounts for it.
const READS_CLAUSE: &str = "reads unrestricted";

/// The network clause `Display for Enforcement` renders for an **enforced** invocation — the
/// carried `Network` is the honest answer, unlike `Unenforced`'s hard-coded clause below, where
/// nothing was confined and the network was never touched.
fn network_clause(network: Network) -> &'static str {
    match network {
        Network::Uncontrolled => "network uncontrolled",
        Network::Denied => "network denied",
    }
}

impl std::fmt::Display for Enforcement {
    /// Composes, in this fixed order:
    /// `<level> (<backend id or os>): reads unrestricted; network uncontrolled|denied[; <caveat
    /// or reason>…]`.
    ///
    /// The policy clause (root count) is deliberately absent — `Enforcement` does not carry it
    /// (spec §5.4); `ConfinedCommand::label()` (Task 4) appends it, from the policy — never
    /// splicing into the middle of this output.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Enforcement::Full { backend, network } => {
                write!(
                    f,
                    "full ({}): {READS_CLAUSE}; {}",
                    backend.id(),
                    network_clause(*network)
                )
            }
            Enforcement::Partial {
                backend,
                caveats,
                network,
            } => {
                write!(
                    f,
                    "partial ({}): {READS_CLAUSE}; {}",
                    backend.id(),
                    network_clause(*network)
                )?;
                for caveat in *caveats {
                    write!(f, "; {}", caveat.reason())?;
                }
                Ok(())
            }
            Enforcement::Unenforced { reason } => {
                // The `(…)` slot is `<backend id or os>` (this type's own doc): the carried
                // `os` for `UnsupportedPlatform`, `backend.id()` for `BackendUnavailable` —
                // spec §6's ruling. `std::env::consts::OS` would read the carried `Backend`
                // nowhere and would render `unenforced (macos)` for a `BackendUnavailable`
                // built on a mac dev machine, which parent §5.5 licenses and this would lie
                // about.
                //
                // Unconditionally "network uncontrolled" — nothing was confined, so no network
                // rule was ever applied, no matter what policy asked for (auto-mode-plan.md
                // Task 1: `Enforcement::Unenforced` carries no `Network` at all).
                let slot = match reason {
                    Unenforced::UnsupportedPlatform { os } => *os,
                    Unenforced::BackendUnavailable { backend } => backend.id(),
                };
                write!(
                    f,
                    "unenforced ({slot}): {READS_CLAUSE}; network uncontrolled; {}",
                    reason.reason()
                )
            }
        }
    }
}

/// A sandbox backend implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Backend {
    /// `/usr/bin/sandbox-exec` with a generated profile (spec §4).
    MacosSeatbelt,
    /// `/usr/bin/bwrap` with a generated argv (sandbox-linux.md §3). Id: `"linux-bubblewrap"`.
    LinuxBubblewrap,
}

impl Backend {
    /// Stable identifier for logs and labels: `"macos-seatbelt"` / `"linux-bubblewrap"`.
    pub fn id(self) -> &'static str {
        match self {
            Backend::MacosSeatbelt => "macos-seatbelt",
            Backend::LinuxBubblewrap => "linux-bubblewrap",
        }
    }

    /// This backend's known enforcement gaps, independent of any invocation.
    /// Distinct from `Enforcement::caveats()`, which reports what a *particular* invocation
    /// had. **A backend may report `Full` only when this is empty** (spec §5.2, §5.6).
    pub fn caveats(self) -> &'static [Caveat] {
        match self {
            Backend::MacosSeatbelt => MACOS_SEATBELT_CAVEATS,
            Backend::LinuxBubblewrap => LINUX_BUBBLEWRAP_CAVEATS,
        }
    }

    /// This backend's enforcement gaps for a **specific** network posture (auto-mode-plan.md
    /// Task 1): macOS carries the same set regardless — `(deny network-outbound)` also covers
    /// Unix-domain sockets, measured. Linux gains `Caveat::UnixSocketsReachable` only under
    /// `Network::Denied` — `caveats()` above stays the `Uncontrolled` set (`confine`, `lib.rs`,
    /// is this method's only non-test caller; `caveats()` keeps every other caller's meaning
    /// unchanged). No `_` arm on `Network` (Global Constraint 21): a third `Network` variant
    /// fails to compile here until this match accounts for it.
    pub fn caveats_for(self, network: Network) -> &'static [Caveat] {
        match self {
            Backend::MacosSeatbelt => match network {
                Network::Uncontrolled | Network::Denied => MACOS_SEATBELT_CAVEATS,
            },
            Backend::LinuxBubblewrap => match network {
                Network::Uncontrolled => LINUX_BUBBLEWRAP_CAVEATS,
                Network::Denied => LINUX_BUBBLEWRAP_DENIED_CAVEATS,
            },
        }
    }

    /// The interpreter this backend prefixes onto an argv, pinned absolutely and never resolved
    /// through `PATH`. This is what an embedder's startup availability probe stats
    /// (sandbox-linux.md §4) — this crate never stats it itself (Global Constraint 4).
    pub fn interpreter(self) -> &'static str {
        match self {
            Backend::MacosSeatbelt => crate::seatbelt::SANDBOX_EXEC,
            Backend::LinuxBubblewrap => crate::bwrap::BWRAP,
        }
    }

    /// The prefix this backend's **own** diagnostics carry. Distinguishing "the policy denied
    /// it" from "the sandbox itself broke" is `core`'s job and this is the fact it needs
    /// (parent §4.5). `"sandbox-exec: "` / `"bwrap: "`.
    ///
    /// A method on `Backend`, not a `match` in `core`, for §5.6's exact reason: `Backend` is
    /// `#[non_exhaustive]`, so a downstream match needs a `_` arm, and a **third** backend would
    /// silently inherit whatever that arm returns with no compile error anywhere. Here the same
    /// match is exhaustive and a new arm is a build failure.
    pub fn runner_error_prefix(self) -> &'static str {
        match self {
            Backend::MacosSeatbelt => crate::seatbelt::RUNNER_ERROR_PREFIX,
            // Measured in a container (Task 5, 2026-09-23; bubblewrap 0.8.0, kernel
            // 6.12.76-linuxkit): a real bwrap setup failure (`--bind` of a nonexistent source)
            // printed `bwrap: Can't find source path /nonexistent/x: No such file or
            // directory`, exit 1 — matching this prefix exactly (plan Global Constraint 19a).
            Backend::LinuxBubblewrap => "bwrap: ",
        }
    }

    /// The exit codes that, **together with** that prefix, mean the runner failed and the
    /// command never ran. `&[64, 65]` for Seatbelt (64 is the no-command usage case, measured by
    /// the sandbox lane and recorded in parent §4.5); `&[1]` for bwrap, whose setup failures all
    /// exit 1.
    ///
    /// **Measured**, not predicted, for the bwrap arm (Task 5, 2026-09-23; bubblewrap 0.8.0,
    /// kernel 6.12.76-linuxkit) — the same container probe that measured the prefix above exited
    /// 1, confirming `&[1]` (plan Global Constraint 19a). bwrap's exit code carries less weight
    /// than Seatbelt's: `1` is the single most common exit code there is, so for that backend
    /// `runner_error_prefix()` is doing all the discriminating on its own (spec §6.1).
    pub fn runner_failure_exit_codes(self) -> &'static [i32] {
        match self {
            Backend::MacosSeatbelt => &[64, 65],
            Backend::LinuxBubblewrap => &[1],
        }
    }
}

/// A known, reproducible gap in a backend's enforcement of the policy as written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Caveat {
    /// A hard link inside a writable root, pointing at a file outside every writable root, is
    /// writable through the in-root path. Seatbelt filters on the path presented and a hard
    /// link is a second legitimate name for the same inode. Measured on macOS 26.5.2;
    /// `hard_link_out_of_root_is_not_blocked` (Task 5) is the reproduction. Symlinks are
    /// **not** affected — Seatbelt resolves those before matching (spec §5.2).
    ///
    /// **Reused, not duplicated, for the Linux backend too** (sandbox-linux.md §5.1): the
    /// phrasing is already backend-neutral and the *outcome* is measured identical under a
    /// writable bind mount, though the mechanism differs — bwrap denies by the per-mount
    /// read-only flag, not by matching the path presented. **Measured in a container** (Task 5,
    /// 2026-09-23; bubblewrap 0.8.0, kernel 6.12.76-linuxkit):
    /// `hard_link_out_of_root_is_not_blocked` passed unmodified on Linux, so this is confirmed
    /// shared, not merely predicted. An out-of-policy write on that same host is denied with
    /// `EROFS` ("Read-only file system") — the bind mount's own read-only flag refusing the
    /// open, not a path-matching filter the way Seatbelt's `EPERM` is;
    /// `EXPECT.denial_signature` in `tests/enforcement.rs` carries the measured string.
    HardLinkTraversal,
    /// Linux only, `Network::Denied` only (auto-mode-plan.md Task 1, docs/design/auto-mode.md
    /// §5.3, Q3): `--unshare-net` removes IP networking but not the filesystem, and `--tmpfs
    /// /run` closes the dangerous daemon sockets (docker, the systemd user bus) and abstract
    /// sockets, which live under `/run` or are namespace-scoped — both measured closed. What
    /// remains is a **path-bound** Unix-domain socket outside `/run`, e.g. one placed under the
    /// temp dir (a shared writable root): still reachable from inside the sandbox, measured.
    /// macOS does not carry this caveat — `(deny network-outbound)` covers Unix-domain sockets
    /// too, measured blocked.
    UnixSocketsReachable,
}

impl Caveat {
    /// The clause this caveat contributes to a label, e.g.
    /// `"hard links out of a writable root are not blocked"`.
    pub fn reason(self) -> &'static str {
        match self {
            Caveat::HardLinkTraversal => "hard links out of a writable root are not blocked",
            Caveat::UnixSocketsReachable => {
                "connections to path-bound Unix-domain sockets outside /run (e.g. under the \
                 temp dir) are not blocked"
            }
        }
    }
}

/// Why nothing was confined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unenforced {
    /// No backend is implemented for this platform. `os` is `std::env::consts::OS`.
    UnsupportedPlatform {
        /// The unsupported platform, e.g. `"linux"`.
        os: &'static str,
    },
    /// A backend exists for this platform, but its interpreter is not installed on this host.
    ///
    /// **Minted by the embedder's startup probe, never by `confine`**, which does no IO
    /// (sandbox-linux.md §4). This is the parent §5.5 asymmetry working one caller later: a
    /// variant that *disclaims* enforcement is anyone's to build, and `core` needs this one
    /// because its only alternative — `UnsupportedPlatform { os: "linux" }` — is **false**. The
    /// platform is supported; the package is missing.
    ///
    /// **Nothing constructs this today.** No startup probe exists for either backend, and this
    /// item does not add one (sandbox-linux.md §4.3) — the same deliberate shape as
    /// `Enforcement::Full`, and pinned the same way, by
    /// `confine_never_mints_backend_unavailable`. Its trigger is the probe's own task, whose
    /// policy §10 Q5 rules: `core` starts, emits one loud notice, and lets each call fail closed.
    BackendUnavailable {
        /// The backend whose interpreter was not found.
        backend: Backend,
    },
}

impl Unenforced {
    /// e.g. `"no sandbox backend is implemented for this platform; the command ran with the
    /// full authority of the invoking user"`.
    pub fn reason(self) -> &'static str {
        match self {
            Unenforced::UnsupportedPlatform { .. } => {
                "no sandbox backend is implemented for this platform; the command ran with the \
                 full authority of the invoking user"
            }
            Unenforced::BackendUnavailable { .. } => {
                "a sandbox backend exists for this platform but its interpreter is not \
                 installed on this host; the command ran with the full authority of the \
                 invoking user"
            }
        }
    }
}

/// The caveat set of the macOS Seatbelt backend. `&'static` because the set is a property of
/// the backend, not of the invocation — fixed at compile time, so `Enforcement` stays `Copy`.
///
/// Its only non-test consumer is `Backend::caveats()`, not `confine`'s macOS arm directly: that
/// arm is `cfg`'d out on every non-macOS build, so a direct reference here would leave this
/// constant with no unconditional consumer and `cargo clippy --all-targets -- -D warnings`
/// would fail off macOS with "constant is never used" (Task 5 Step 0 item 1 — a plan defect
/// Task 4's own criteria introduced by asking for the now-removed `dead_code`-allow attribute
/// to be deleted without this accessor to replace it). `Backend::caveats()` is `pub fn`, compiled
/// on every platform, so routing through it gives the constant an unconditional consumer with
/// no `cfg` and no `allow` anywhere near it.
pub(crate) const MACOS_SEATBELT_CAVEATS: &[Caveat] = &[Caveat::HardLinkTraversal];

/// The caveat set of the Linux bubblewrap backend. `HardLinkTraversal` is reused, not
/// duplicated (sandbox-linux.md §5.1) — the outcome is measured identical to the macOS
/// backend's even though the mechanism differs (Task 5, a container run: bubblewrap 0.8.0,
/// kernel 6.12.76-linuxkit, 2026-09-23).
///
/// **`DeviceNodeWrites` was predicted and deleted, not confirmed** (plan Global Constraint 19):
/// the same container measurement refuted it. A recursive `--ro-bind / /` carries the host's
/// `/dev` into the user namespace as `ro,nosuid,nodev`, so every device node — not only the ones
/// outside a writable root — was refused with `Permission denied`, root and unprivileged user
/// alike; the predicted fail-open never occurred because bwrap's own mount flag closes the hole
/// the profile-based Seatbelt carve-out was compared against. `bwrap.rs`'s `--dev /dev` is the
/// fix that followed from the same measurement, restoring `/dev/null`/`/dev/full` without
/// reopening this caveat. Its only non-test consumer is `Backend::caveats()`, for the same
/// "unconditional consumer" reason `MACOS_SEATBELT_CAVEATS` documents above.
pub(crate) const LINUX_BUBBLEWRAP_CAVEATS: &[Caveat] = &[Caveat::HardLinkTraversal];

/// The Linux bubblewrap backend's caveat set under `Network::Denied` (auto-mode-plan.md Task
/// 1, docs/design/auto-mode.md §5.3, Q3): `HardLinkTraversal` plus the narrowed
/// `UnixSocketsReachable` — `--unshare-net` + `--tmpfs /run` close the dangerous daemon and
/// abstract sockets, leaving only a path-bound socket outside `/run` reachable, measured. Its
/// only non-test consumer is `Backend::caveats_for`, for the same "unconditional consumer"
/// reason `MACOS_SEATBELT_CAVEATS` documents above.
pub(crate) const LINUX_BUBBLEWRAP_DENIED_CAVEATS: &[Caveat] =
    &[Caveat::HardLinkTraversal, Caveat::UnixSocketsReachable];

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `Caveat` variant that exists today, hand-maintained. `caveat_list_is_complete`
    /// checks this stays exhaustive via a compile-time match; `every_caveat_has_a_nonempty_reason`
    /// consumes it.
    const ALL_CAVEATS: &[Caveat] = &[Caveat::HardLinkTraversal, Caveat::UnixSocketsReachable];

    /// Every `Backend` variant that exists today, hand-maintained, walked by the tests below
    /// so a third backend is covered without hunting down every single-arm assertion.
    const ALL_BACKENDS: &[Backend] = &[Backend::MacosSeatbelt, Backend::LinuxBubblewrap];

    #[test]
    fn partial_label_names_every_caveat() {
        let enforcement = Enforcement::Partial {
            backend: Backend::MacosSeatbelt,
            caveats: MACOS_SEATBELT_CAVEATS,
            network: Network::Uncontrolled,
        };
        assert_eq!(
            enforcement.to_string(),
            "partial (macos-seatbelt): reads unrestricted; network uncontrolled; hard links out \
             of a writable root are not blocked"
        );
    }

    /// Task 1 test. `Display` renders `network denied` for an enforced invocation whose carried
    /// `Network` is `Denied` — both `Full` and `Partial`.
    #[test]
    fn display_renders_network_denied() {
        let full = Enforcement::Full {
            backend: Backend::MacosSeatbelt,
            network: Network::Denied,
        };
        assert_eq!(
            full.to_string(),
            "full (macos-seatbelt): reads unrestricted; network denied"
        );

        let partial = Enforcement::Partial {
            backend: Backend::MacosSeatbelt,
            caveats: MACOS_SEATBELT_CAVEATS,
            network: Network::Denied,
        };
        assert_eq!(
            partial.to_string(),
            "partial (macos-seatbelt): reads unrestricted; network denied; hard links out of a \
             writable root are not blocked"
        );
    }

    /// Task 1 test. `Unenforced` always says `network uncontrolled` — nothing was confined, so
    /// no network rule was ever applied, no matter what the policy that produced it asked for.
    #[test]
    fn unenforced_display_still_says_network_uncontrolled() {
        let enforcement = Enforcement::Unenforced {
            reason: Unenforced::UnsupportedPlatform { os: "linux" },
        };
        assert!(enforcement.to_string().contains("network uncontrolled"));
        assert!(!enforcement.to_string().contains("network denied"));
    }

    /// Task 1 test. `Backend::caveats_for` on Linux gains `UnixSocketsReachable` under `Denied`
    /// and keeps only `HardLinkTraversal` under `Uncontrolled`.
    #[test]
    fn linux_denied_carries_unix_socket_caveat() {
        assert_eq!(
            Backend::LinuxBubblewrap.caveats_for(Network::Uncontrolled),
            &[Caveat::HardLinkTraversal]
        );
        assert_eq!(
            Backend::LinuxBubblewrap.caveats_for(Network::Denied),
            &[Caveat::HardLinkTraversal, Caveat::UnixSocketsReachable]
        );
    }

    /// Task 1 test. macOS's caveat set does not grow under `Denied` — `(deny network-outbound)`
    /// already covers Unix-domain sockets there, so there is nothing narrower left to name.
    #[test]
    fn macos_denied_carries_no_extra_caveat() {
        assert_eq!(
            Backend::MacosSeatbelt.caveats_for(Network::Uncontrolled),
            Backend::MacosSeatbelt.caveats_for(Network::Denied)
        );
        assert_eq!(
            Backend::MacosSeatbelt.caveats_for(Network::Denied),
            &[Caveat::HardLinkTraversal]
        );
    }

    #[test]
    fn unenforced_label_names_the_platform_and_the_consequence() {
        let enforcement = Enforcement::Unenforced {
            reason: Unenforced::UnsupportedPlatform { os: "linux" },
        };
        assert_eq!(
            enforcement.to_string(),
            "unenforced (linux): reads unrestricted; network uncontrolled; no sandbox backend is \
             implemented for this platform; the command ran with the full authority of the \
             invoking user"
        );
    }

    #[test]
    fn every_label_states_the_vocabulary() {
        let labels = [
            Enforcement::Full {
                backend: Backend::MacosSeatbelt,
                network: Network::Uncontrolled,
            }
            .to_string(),
            Enforcement::Partial {
                backend: Backend::MacosSeatbelt,
                caveats: MACOS_SEATBELT_CAVEATS,
                network: Network::Uncontrolled,
            }
            .to_string(),
            Enforcement::Unenforced {
                reason: Unenforced::UnsupportedPlatform { os: "linux" },
            }
            .to_string(),
        ];
        for label in labels {
            assert!(
                label.contains("reads unrestricted"),
                "missing vocabulary clause in: {label}"
            );
            assert!(
                label.contains("network uncontrolled"),
                "missing vocabulary clause in: {label}"
            );
        }
    }

    #[test]
    fn every_caveat_has_a_nonempty_reason() {
        for caveat in ALL_CAVEATS {
            let reason = caveat.reason();
            assert!(!reason.is_empty());
            assert!(!reason.contains(';'));
        }
    }

    #[test]
    fn caveat_list_is_complete() {
        // Exhaustive within this crate: `#[non_exhaustive]` only blocks exhaustive matching
        // from *outside* the defining crate, so this match still catches a new `Caveat`
        // variant at compile time — it will not compile until an arm (and `ALL_CAVEATS`) is
        // updated for it. One arm today (`DeviceNodeWrites` was deleted, Task 5, 2026-09-23 —
        // measured, not merely predicted, to not exist: see `LINUX_BUBBLEWRAP_CAVEATS`'s doc).
        // `UnixSocketsReachable` (auto-mode-plan.md Task 1) is the second arm.
        for sample in [Caveat::HardLinkTraversal, Caveat::UnixSocketsReachable] {
            match sample {
                Caveat::HardLinkTraversal | Caveat::UnixSocketsReachable => {
                    assert!(ALL_CAVEATS.contains(&sample));
                }
            }
        }

        // Same shape for `Unenforced`: an exhaustive match, one arm per variant, so a new
        // variant fails to compile here until this test accounts for it. Two arms now, not one.
        for sample in [
            Unenforced::UnsupportedPlatform { os: "linux" },
            Unenforced::BackendUnavailable {
                backend: Backend::LinuxBubblewrap,
            },
        ] {
            match sample {
                Unenforced::UnsupportedPlatform { os: _ }
                | Unenforced::BackendUnavailable { backend: _ } => {
                    assert!(!sample.reason().is_empty());
                }
            }
        }
    }

    #[test]
    fn is_enforced_is_false_only_for_unenforced() {
        assert!(
            Enforcement::Full {
                backend: Backend::MacosSeatbelt,
                network: Network::Uncontrolled,
            }
            .is_enforced()
        );
        assert!(
            Enforcement::Partial {
                backend: Backend::MacosSeatbelt,
                caveats: MACOS_SEATBELT_CAVEATS,
                network: Network::Uncontrolled,
            }
            .is_enforced()
        );
        assert!(
            !Enforcement::Unenforced {
                reason: Unenforced::UnsupportedPlatform { os: "linux" },
            }
            .is_enforced()
        );
    }

    #[test]
    fn enforcement_is_copy_and_eq() {
        let a = Enforcement::Partial {
            backend: Backend::MacosSeatbelt,
            caveats: MACOS_SEATBELT_CAVEATS,
            network: Network::Uncontrolled,
        };
        let b = a; // `a` remains usable below only if `Enforcement: Copy`.
        assert_eq!(a, b);
    }

    /// Task 2 test 1. No two backends share an id.
    #[test]
    fn every_backend_has_a_distinct_id() {
        assert_eq!(Backend::MacosSeatbelt.id(), "macos-seatbelt");
        assert_eq!(Backend::LinuxBubblewrap.id(), "linux-bubblewrap");
        let ids: std::collections::BTreeSet<&str> = ALL_BACKENDS.iter().map(|b| b.id()).collect();
        assert_eq!(ids.len(), ALL_BACKENDS.len(), "two backends share an id");
    }

    /// Task 2 test 2. Walk both arms; both lists are non-empty. This is the executable form of
    /// *"a backend may report `Full` only when this is empty"*: nothing can report `Full` while
    /// this passes. Folds in what `full_is_only_legitimate_when_backend_caveats_is_empty` used
    /// to check for `MacosSeatbelt` alone — a single-backend assertion left beside a
    /// two-backend enum is a defect, not a convenience.
    #[test]
    fn every_backend_reports_caveats_and_none_is_empty() {
        for backend in ALL_BACKENDS {
            assert!(
                !backend.caveats().is_empty(),
                "{backend:?} has an empty caveat list, so nothing blocks it from legitimately \
                 reporting Full — if this starts failing, `no_backend_reports_full` (lib.rs) \
                 needs a matching update, not just this test"
            );
        }
    }

    /// Task 2 test 3. Exact `assert_eq!` on `LINUX_BUBBLEWRAP_CAVEATS`. **Measured, not
    /// predicted, as of Task 5 (2026-09-23, a container run: bubblewrap 0.8.0, kernel
    /// 6.12.76-linuxkit) — `DeviceNodeWrites` was refuted and deleted (plan Global Constraint
    /// 19); this is now exactly the macOS list, for a different measured reason.**
    #[test]
    fn linux_caveats_are_the_measured_set() {
        assert_eq!(LINUX_BUBBLEWRAP_CAVEATS, &[Caveat::HardLinkTraversal]);
    }

    /// Task 2 test 5. Every backend's interpreter is pinned absolute.
    #[test]
    fn every_backend_pins_an_absolute_interpreter() {
        for backend in ALL_BACKENDS {
            assert!(
                backend.interpreter().starts_with('/'),
                "{backend:?} interpreter is not absolute: {}",
                backend.interpreter()
            );
        }
    }

    /// Task 2 test 6. Runner prefixes and exit-code sets differ per backend — the test that
    /// would have caught spec §8.2's bug if it had existed.
    #[test]
    fn runner_signatures_differ_per_backend() {
        assert_ne!(
            Backend::MacosSeatbelt.runner_error_prefix(),
            Backend::LinuxBubblewrap.runner_error_prefix()
        );
        assert_ne!(
            Backend::MacosSeatbelt.runner_failure_exit_codes(),
            Backend::LinuxBubblewrap.runner_failure_exit_codes()
        );
    }

    /// Task 2 test 7. `Enforcement::Unenforced { reason: BackendUnavailable { LinuxBubblewrap
    /// } }` renders starting `unenforced (`, contains the vocabulary clause, and names the
    /// missing interpreter.
    #[test]
    fn backend_unavailable_renders_without_a_policy_clause() {
        let enforcement = Enforcement::Unenforced {
            reason: Unenforced::BackendUnavailable {
                backend: Backend::LinuxBubblewrap,
            },
        };
        let label = enforcement.to_string();

        assert!(label.starts_with("unenforced ("), "label was: {label}");
        assert!(
            label.contains("reads unrestricted; network uncontrolled"),
            "label was: {label}"
        );
        assert!(
            label.contains("interpreter is not installed"),
            "label was: {label}"
        );
    }

    /// Task 2 test 8. Both `Unenforced` arms produce a line matching
    /// `unenforced (<slot>): reads unrestricted; network uncontrolled; <reason>`, with `<slot>`
    /// the carried `os` for `UnsupportedPlatform` and `backend.id()` for `BackendUnavailable`.
    /// Pins the slot rule, including that the two arms differ there.
    #[test]
    fn unenforced_variants_render_the_same_shape() {
        let unsupported = Enforcement::Unenforced {
            reason: Unenforced::UnsupportedPlatform { os: "linux" },
        }
        .to_string();
        let unavailable = Enforcement::Unenforced {
            reason: Unenforced::BackendUnavailable {
                backend: Backend::LinuxBubblewrap,
            },
        }
        .to_string();

        assert_eq!(
            unsupported,
            "unenforced (linux): reads unrestricted; network uncontrolled; no sandbox backend \
             is implemented for this platform; the command ran with the full authority of the \
             invoking user"
        );
        assert_eq!(
            unavailable,
            "unenforced (linux-bubblewrap): reads unrestricted; network uncontrolled; a sandbox \
             backend exists for this platform but its interpreter is not installed on this \
             host; the command ran with the full authority of the invoking user"
        );
        assert!(unsupported.starts_with("unenforced (linux):"));
        assert!(unavailable.starts_with("unenforced (linux-bubblewrap):"));
        assert_ne!(unsupported, unavailable);
    }

    /// Task 2 test 9. The sibling of `no_backend_reports_full` (lib.rs) and the thing that
    /// keeps spec §4.3's honesty claim checkable: `confine` does no IO and cannot know whether
    /// an interpreter exists, so the only honest producer of `BackendUnavailable` is a probe
    /// that does not exist yet. Walk `confine`'s output on whatever platform this runs on and
    /// assert it is never `Unenforced { reason: BackendUnavailable { .. } }`. May be deleted
    /// the day the probe lands **inside** this crate — which it never will, per Global
    /// Constraint 3.
    #[test]
    fn confine_never_mints_backend_unavailable() {
        let tmp = crate::test_support::TempDir::new("no-backend-unavailable");
        let policy = crate::policy::SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let command = vec!["/bin/echo".to_string()];

        let enforcement = crate::confine(&command, &policy).enforcement();
        assert!(!matches!(
            enforcement,
            Enforcement::Unenforced {
                reason: Unenforced::BackendUnavailable { .. }
            }
        ));

        let read_only = crate::policy::SandboxPolicy::read_only();
        let enforcement = crate::confine(&command, &read_only).enforcement();
        assert!(!matches!(
            enforcement,
            Enforcement::Unenforced {
                reason: Unenforced::BackendUnavailable { .. }
            }
        ));
    }
}
