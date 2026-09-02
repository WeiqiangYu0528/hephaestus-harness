//! Maps `hephaestus_core::compaction`'s `CompactionOutcome`/`CompactionUnavailable` into
//! `hephaestus_protocol`'s own wire copies (docs/design/compaction.md §6.2,
//! compaction-plan.md Task 10) — the SAME pattern `vcs_map.rs` already establishes for
//! `hephaestus_vcs::VcsStatus` -> `events::VcsStatus`: `protocol` cannot depend on `core`
//! (`scripts/check_boundaries.py`'s `ALLOWED["protocol"]` is `{events}` only), so no `From`
//! impl can exist, and `server` — which depends on both — is the one crate that can honestly
//! write the conversion. `core::compaction::CompactionOutcome`'s own doc comment names this
//! module and this task as where it happens.
//!
//! Every field the two enums carry is already the SAME `hephaestus_events`/std type on both
//! sides (`CompactionStrategy`, `SurfaceRange`, `Seq`, `Option<u64>`, `String`) — this mapping
//! re-tags the enum, it moves no bytes and converts no inner value.
//!
//! # The two-way census (vcs_map.rs's own promise, repeated here)
//!
//! [`compaction_outcome_to_wire`] (and its private helper [`compaction_unavailable_to_wire`])
//! is the forward direction (`core` -> `protocol`), an exhaustive match with no `_` arm (Global
//! Constraint 10): a variant added to either enum fails to compile here before it could
//! otherwise land silently. This module's own `#[cfg(test)]` block carries the mirror-image
//! reverse match (`protocol` -> `core`), independently exhaustive rather than derived from the
//! forward direction — round-tripping through a shared helper would not prove the reverse
//! direction is ALSO exhaustive — and a round-trip test drives every variant through both
//! directions.

use hephaestus_core::compaction as core;
use hephaestus_protocol as protocol;

/// `core::CompactionOutcome` -> `protocol::CompactionOutcome`. Exhaustive, no `_` arm (Global
/// Constraint 10): a variant added to either enum must fail to compile here until this match is
/// extended.
pub(crate) fn compaction_outcome_to_wire(
    outcome: core::CompactionOutcome,
) -> protocol::CompactionOutcome {
    match outcome {
        core::CompactionOutcome::Compacted {
            strategy,
            range,
            shadows,
            tokens_before,
            tokens_after,
        } => protocol::CompactionOutcome::Compacted {
            strategy,
            range,
            shadows,
            tokens_before,
            tokens_after,
        },
        core::CompactionOutcome::NothingToDo => protocol::CompactionOutcome::NothingToDo,
        core::CompactionOutcome::Rejected { reason } => {
            protocol::CompactionOutcome::Rejected { reason }
        }
        core::CompactionOutcome::Unavailable { reason } => {
            protocol::CompactionOutcome::Unavailable {
                reason: compaction_unavailable_to_wire(reason),
            }
        }
        core::CompactionOutcome::RangeIllegal { detail } => {
            protocol::CompactionOutcome::RangeIllegal { detail }
        }
    }
}

/// `core::CompactionUnavailable` -> `protocol::CompactionUnavailable`. Exhaustive, no `_` arm.
fn compaction_unavailable_to_wire(
    reason: core::CompactionUnavailable,
) -> protocol::CompactionUnavailable {
    match reason {
        core::CompactionUnavailable::NoContextWindow => {
            protocol::CompactionUnavailable::NoContextWindow
        }
        core::CompactionUnavailable::NoUsageObserved => {
            protocol::CompactionUnavailable::NoUsageObserved
        }
        core::CompactionUnavailable::BudgetExhausted => {
            protocol::CompactionUnavailable::BudgetExhausted
        }
        core::CompactionUnavailable::NoProvider => protocol::CompactionUnavailable::NoProvider,
    }
}

#[cfg(test)]
mod tests {
    use hephaestus_events::{CompactionStrategy, Seq, StepId, SurfaceRange};

    use super::*;

    // ---- the "vice versa" half of the two-way census: protocol -> core, exhaustive, no `_`
    // arm, each a mirror image of the forward match above rather than derived from it ----

    fn wire_unavailable_to_core(
        reason: protocol::CompactionUnavailable,
    ) -> core::CompactionUnavailable {
        match reason {
            protocol::CompactionUnavailable::NoContextWindow => {
                core::CompactionUnavailable::NoContextWindow
            }
            protocol::CompactionUnavailable::NoUsageObserved => {
                core::CompactionUnavailable::NoUsageObserved
            }
            protocol::CompactionUnavailable::BudgetExhausted => {
                core::CompactionUnavailable::BudgetExhausted
            }
            protocol::CompactionUnavailable::NoProvider => core::CompactionUnavailable::NoProvider,
        }
    }

    fn wire_outcome_to_core(outcome: protocol::CompactionOutcome) -> core::CompactionOutcome {
        match outcome {
            protocol::CompactionOutcome::Compacted {
                strategy,
                range,
                shadows,
                tokens_before,
                tokens_after,
            } => core::CompactionOutcome::Compacted {
                strategy,
                range,
                shadows,
                tokens_before,
                tokens_after,
            },
            protocol::CompactionOutcome::NothingToDo => core::CompactionOutcome::NothingToDo,
            protocol::CompactionOutcome::Rejected { reason } => {
                core::CompactionOutcome::Rejected { reason }
            }
            protocol::CompactionOutcome::Unavailable { reason } => {
                core::CompactionOutcome::Unavailable {
                    reason: wire_unavailable_to_core(reason),
                }
            }
            protocol::CompactionOutcome::RangeIllegal { detail } => {
                core::CompactionOutcome::RangeIllegal { detail }
            }
        }
    }

    fn sample_unavailable_reasons() -> Vec<core::CompactionUnavailable> {
        vec![
            core::CompactionUnavailable::NoContextWindow,
            core::CompactionUnavailable::NoUsageObserved,
            core::CompactionUnavailable::BudgetExhausted,
            core::CompactionUnavailable::NoProvider,
        ]
    }

    /// One sample per [`core::CompactionOutcome`] variant (five), so the round-trip test below
    /// exercises every arm of both exhaustive matches — a variant either match forgot would
    /// fail to compile before this list could even be built.
    fn sample_outcomes() -> Vec<core::CompactionOutcome> {
        vec![
            core::CompactionOutcome::Compacted {
                strategy: CompactionStrategy::Summarize,
                range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap(),
                shadows: vec![Seq(4)],
                tokens_before: Some(1_000),
                tokens_after: Some(200),
            },
            core::CompactionOutcome::NothingToDo,
            core::CompactionOutcome::Rejected {
                reason: "no net reclamation".to_string(),
            },
            core::CompactionOutcome::Unavailable {
                reason: core::CompactionUnavailable::NoContextWindow,
            },
            core::CompactionOutcome::RangeIllegal {
                detail: "range crosses an unanswered call".to_string(),
            },
        ]
    }

    #[test]
    fn every_compaction_outcome_variant_round_trips_through_the_wire_and_back() {
        for outcome in sample_outcomes() {
            let wire = compaction_outcome_to_wire(outcome.clone());
            let back = wire_outcome_to_core(wire);
            assert_eq!(back, outcome, "round trip must be lossless for {outcome:?}");
        }
    }

    #[test]
    fn every_compaction_unavailable_variant_round_trips() {
        for reason in sample_unavailable_reasons() {
            let wire = compaction_unavailable_to_wire(reason);
            assert_eq!(wire_unavailable_to_core(wire), reason);
        }
    }
}
