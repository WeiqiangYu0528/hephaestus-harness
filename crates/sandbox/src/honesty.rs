//! `Enforcement` — the reported fact, per invocation, of what confining a command actually
//! achieved.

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
            Enforcement::Full { backend } | Enforcement::Partial { backend, .. } => Some(backend),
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
}

// `reads unrestricted; network uncontrolled` is hard-coded rather than derived from `Reads`
// and `Network` because both are markers, not settings (policy.rs), and each has exactly one
// variant today. The day either gains a second variant, this string goes stale and the
// compiler will not catch it — `markers_are_fixed` (Task 1 test 7) is the tripwire that must
// be updated alongside it (spec §5.4).
const VOCABULARY: &str = "reads unrestricted; network uncontrolled";

impl std::fmt::Display for Enforcement {
    /// Composes, in this fixed order:
    /// `<level> (<backend id or os>): reads unrestricted; network uncontrolled[; <caveat or
    /// reason>…]`.
    ///
    /// The policy clause (root count) is deliberately absent — `Enforcement` does not carry it
    /// (spec §5.4); `ConfinedCommand::label()` (Task 4) appends it, from the policy — never
    /// splicing into the middle of this output.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Enforcement::Full { backend } => {
                write!(f, "full ({}): {VOCABULARY}", backend.id())
            }
            Enforcement::Partial { backend, caveats } => {
                write!(f, "partial ({}): {VOCABULARY}", backend.id())?;
                for caveat in *caveats {
                    write!(f, "; {}", caveat.reason())?;
                }
                Ok(())
            }
            Enforcement::Unenforced { reason } => {
                let os = match reason {
                    Unenforced::UnsupportedPlatform { os } => *os,
                };
                write!(f, "unenforced ({os}): {VOCABULARY}; {}", reason.reason())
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
}

impl Backend {
    /// Stable identifier for logs and labels: `"macos-seatbelt"`.
    pub fn id(self) -> &'static str {
        match self {
            Backend::MacosSeatbelt => "macos-seatbelt",
        }
    }

    /// This backend's known enforcement gaps, independent of any invocation.
    /// Distinct from `Enforcement::caveats()`, which reports what a *particular* invocation
    /// had. **A backend may report `Full` only when this is empty** (spec §5.2, §5.6).
    pub fn caveats(self) -> &'static [Caveat] {
        match self {
            Backend::MacosSeatbelt => MACOS_SEATBELT_CAVEATS,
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
    HardLinkTraversal,
}

impl Caveat {
    /// The clause this caveat contributes to a label, e.g.
    /// `"hard links out of a writable root are not blocked"`.
    pub fn reason(self) -> &'static str {
        match self {
            Caveat::HardLinkTraversal => "hard links out of a writable root are not blocked",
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `Caveat` variant that exists today, hand-maintained. `caveat_list_is_complete`
    /// checks this stays exhaustive via a compile-time match; `every_caveat_has_a_nonempty_reason`
    /// consumes it.
    const ALL_CAVEATS: &[Caveat] = &[Caveat::HardLinkTraversal];

    #[test]
    fn partial_label_names_every_caveat() {
        let enforcement = Enforcement::Partial {
            backend: Backend::MacosSeatbelt,
            caveats: MACOS_SEATBELT_CAVEATS,
        };
        assert_eq!(
            enforcement.to_string(),
            "partial (macos-seatbelt): reads unrestricted; network uncontrolled; hard links out \
             of a writable root are not blocked"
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
            }
            .to_string(),
            Enforcement::Partial {
                backend: Backend::MacosSeatbelt,
                caveats: MACOS_SEATBELT_CAVEATS,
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
        // updated for it.
        let sample = Caveat::HardLinkTraversal;
        match sample {
            Caveat::HardLinkTraversal => {
                assert!(ALL_CAVEATS.contains(&sample));
            }
        }

        // Same shape for `Unenforced`: an exhaustive match, one arm per variant, so a new
        // variant fails to compile here until this test accounts for it.
        let sample = Unenforced::UnsupportedPlatform { os: "linux" };
        match sample {
            Unenforced::UnsupportedPlatform { os: _ } => {
                assert!(!sample.reason().is_empty());
            }
        }
    }

    #[test]
    fn is_enforced_is_false_only_for_unenforced() {
        assert!(
            Enforcement::Full {
                backend: Backend::MacosSeatbelt
            }
            .is_enforced()
        );
        assert!(
            Enforcement::Partial {
                backend: Backend::MacosSeatbelt,
                caveats: MACOS_SEATBELT_CAVEATS,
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

    /// `Backend::caveats()`'s own doc states the invariant: "a backend may report `Full` only
    /// when this is empty" (spec §5.2, §5.6). Tested directly against the accessor, for every
    /// `Backend` variant that exists today. `no_backend_reports_full` (lib.rs) pins the
    /// consequence — nothing constructs `Full` — but that test never reads `Backend::caveats()`;
    /// this one checks the premise the consequence rests on: `MacosSeatbelt`'s caveat list is
    /// non-empty, so `Full { backend: MacosSeatbelt }` would violate the invariant if anything
    /// ever constructed it, which is exactly why nothing does.
    #[test]
    fn full_is_only_legitimate_when_backend_caveats_is_empty() {
        let backend = Backend::MacosSeatbelt;
        assert!(
            !backend.caveats().is_empty(),
            "{backend:?} has an empty caveat list, so nothing blocks it from legitimately \
             reporting Full — if this starts failing, `no_backend_reports_full` (lib.rs) \
             needs a matching update, not just this test"
        );
    }

    #[test]
    fn enforcement_is_copy_and_eq() {
        let a = Enforcement::Partial {
            backend: Backend::MacosSeatbelt,
            caveats: MACOS_SEATBELT_CAVEATS,
        };
        let b = a; // `a` remains usable below only if `Enforcement: Copy`.
        assert_eq!(a, b);
    }
}
