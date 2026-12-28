//! Maps `hephaestus_vcs`'s plain-data types into `hephaestus_events`'s wire vocabulary — the
//! ONLY place in this crate, or this workspace, where that conversion happens. Global
//! Constraint 4 (diffs.md §1.1) forbids `vcs` from depending on `events`, so no `From` impl can
//! exist; Global Constraint 5 makes `server` the mapper. `dispatch.rs`'s `dispatch_submit_turn`
//! is the one caller (diffs-plan.md Task 7): it captures a turn's baseline and head
//! (`hephaestus_vcs::capture`, called once per side) and — when both sides captured — the
//! per-file manifest (`hephaestus_vcs::manifest`), then calls [`compose_workspace_snapshot`] to
//! fold all three into the `WorkspaceSnapshotted` event body (docs/design/diffs.md §4.2).
//!
//! # The composition precedence
//!
//! [`compose_workspace_snapshot`] resolves a baseline capture, a head capture, and an optional
//! manifest into one `(VcsStatus, files, truncated, omitted_files)` tuple, in this order:
//!
//! 1. **Baseline capture did not produce `Captured`** (any other `CaptureResult` variant): that
//!    status is the whole answer. There is nothing to diff against, so the head capture's own
//!    result — even a successful one — is discarded; `files` is empty. This is what a non-git
//!    `cwd` reports: `NoRepository`, empty `files` (diffs-plan.md Task 7's own test).
//! 2. **Baseline captured, head capture did not produce `Captured`**: the head's status is the
//!    whole answer, for the identical reason in the other direction. `files` is empty.
//! 3. **Both captured, but the manifest failed** (`GitUnavailable`/`Timeout`/`Failed`): two
//!    valid commit ids exist, yet `VcsStatus::Captured` has no field to also carry "the manifest
//!    could not be computed" — reporting `Captured { files: [] }` here would misread as "this
//!    turn changed nothing", which is a lie diffs.md §3's doctrine forbids ("a missing panel is
//!    indistinguishable from a bug", copied from `sandbox::confine`'s honesty-label doctrine).
//!    `Stage::Manifest` exists in the closed `Stage` set precisely so this is expressible without
//!    a new `VcsStatus` variant: the event reports `Timeout { stage: Manifest }` /
//!    `Failed { stage: Manifest, .. }` instead of `Captured`, even though the `base`/`head` refs
//!    are real and still exist (nothing prunes `refs/hephaestus/turns/` today — diffs.md §10 Q3
//!    — so they are not gone, only unreported by this event). A recorded, accepted narrowing:
//!    Task 9's `turn/diff` reads this event's `status`, sees a non-`Captured` value, and answers
//!    `NoSnapshot { NotCaptured }` for a turn whose refs would in fact still resolve.
//! 4. **Both captured, manifest computed**: `Captured { root, base, head }`, `files` mapped 1:1
//!    in `git`'s own order (Global Constraint 2 — the manifest is already a `Vec`, never
//!    reordered into a map), `truncated`/`omitted_files` passed through unchanged.
//!
//! # The two-way census (Task 6's promise)
//!
//! "diffs-plan.md Task 6: ... a `From` impl cannot exist and the two must be pinned by a test in
//! `server`, Task 7." [`status_to_wire`]/[`stage_to_wire`]/[`change_status_to_wire`] are the
//! forward direction (`vcs` -> `events`), each an exhaustive match with no `_` arm (Global
//! Constraint 18): a variant added to either enum fails to compile here before it could
//! otherwise land silently. This module's own `#[cfg(test)]` block carries the mirror-image
//! reverse match (`events` -> `vcs`) for each of the three, independently exhaustive rather than
//! derived from the forward direction — round-tripping through a shared helper would not prove
//! the reverse direction is ALSO exhaustive — and a round-trip test drives every variant through
//! both directions.

use hephaestus_events as events;
use hephaestus_vcs as vcs;

/// `vcs::Stage` -> `events::Stage`. Exhaustive, no `_` arm (Global Constraint 18): a stage added
/// to either enum must fail to compile here until this match is extended.
fn stage_to_wire(stage: vcs::Stage) -> events::Stage {
    match stage {
        vcs::Stage::Probe => events::Stage::Probe,
        vcs::Stage::Baseline => events::Stage::Baseline,
        vcs::Stage::Head => events::Stage::Head,
        vcs::Stage::Manifest => events::Stage::Manifest,
        vcs::Stage::Render => events::Stage::Render,
    }
}

/// `vcs::VcsStatus` -> `events::VcsStatus`. Exhaustive, no `_` arm.
fn status_to_wire(status: vcs::VcsStatus) -> events::VcsStatus {
    match status {
        vcs::VcsStatus::Captured { root, base, head } => events::VcsStatus::Captured {
            root,
            base: events::ObjectId::new(base.as_str().to_string()),
            head: events::ObjectId::new(head.as_str().to_string()),
        },
        vcs::VcsStatus::NoRepository => events::VcsStatus::NoRepository,
        vcs::VcsStatus::GitUnavailable { detail } => events::VcsStatus::GitUnavailable { detail },
        vcs::VcsStatus::Timeout { stage } => events::VcsStatus::Timeout {
            stage: stage_to_wire(stage),
        },
        vcs::VcsStatus::Failed { stage, detail } => events::VcsStatus::Failed {
            stage: stage_to_wire(stage),
            detail,
        },
    }
}

/// `vcs::ChangeStatus` -> `events::ChangeStatus`. Exhaustive, no `_` arm.
fn change_status_to_wire(status: vcs::ChangeStatus) -> events::ChangeStatus {
    match status {
        vcs::ChangeStatus::Added => events::ChangeStatus::Added,
        vcs::ChangeStatus::Modified => events::ChangeStatus::Modified,
        vcs::ChangeStatus::Deleted => events::ChangeStatus::Deleted,
        vcs::ChangeStatus::Renamed => events::ChangeStatus::Renamed,
        vcs::ChangeStatus::Copied => events::ChangeStatus::Copied,
        vcs::ChangeStatus::TypeChanged => events::ChangeStatus::TypeChanged,
    }
}

/// `vcs::FileChange` -> `events::FileChange`, field for field.
pub(crate) fn file_change_to_wire(change: vcs::FileChange) -> events::FileChange {
    events::FileChange {
        path: change.path,
        previous_path: change.previous_path,
        status: change_status_to_wire(change.status),
        added: change.added,
        removed: change.removed,
    }
}

/// Combines a baseline [`vcs::CaptureResult`] and a head [`vcs::CaptureResult`] into one
/// [`vcs::VcsStatus`] — pure `vcs`-type-to-`vcs`-type composition, kept separate from
/// [`status_to_wire`] so "what do two captures mean together" and "how does that cross the
/// boundary" stay two functions, not one. See this module's top doc comment, precedence steps
/// 1-2. Exhaustive on both `baseline` and (inside its `Captured` arm) `head`, no `_` arm.
fn compose_capture_status(
    baseline: vcs::CaptureResult,
    head: vcs::CaptureResult,
) -> vcs::VcsStatus {
    match baseline {
        vcs::CaptureResult::Captured {
            root, commit: base, ..
        } => match head {
            vcs::CaptureResult::Captured { commit: head, .. } => {
                vcs::VcsStatus::Captured { root, base, head }
            }
            vcs::CaptureResult::NoRepository => vcs::VcsStatus::NoRepository,
            vcs::CaptureResult::GitUnavailable { detail } => {
                vcs::VcsStatus::GitUnavailable { detail }
            }
            vcs::CaptureResult::Timeout { stage } => vcs::VcsStatus::Timeout { stage },
            vcs::CaptureResult::Failed { stage, detail } => {
                vcs::VcsStatus::Failed { stage, detail }
            }
        },
        vcs::CaptureResult::NoRepository => vcs::VcsStatus::NoRepository,
        vcs::CaptureResult::GitUnavailable { detail } => vcs::VcsStatus::GitUnavailable { detail },
        vcs::CaptureResult::Timeout { stage } => vcs::VcsStatus::Timeout { stage },
        vcs::CaptureResult::Failed { stage, detail } => vcs::VcsStatus::Failed { stage, detail },
    }
}

/// The one entry point `dispatch.rs` calls (Task 7): folds a turn's baseline capture, head
/// capture, and (when both succeeded) manifest into the `WorkspaceSnapshotted` event body's four
/// fields. `manifest` is `None` whenever `dispatch.rs` did not attempt it (i.e. whenever
/// [`compose_capture_status`] would not produce `Captured` anyway) — see this module's top doc
/// comment for the full precedence argument.
pub(crate) fn compose_workspace_snapshot(
    baseline: vcs::CaptureResult,
    head: vcs::CaptureResult,
    manifest: Option<vcs::ManifestResult>,
) -> (events::VcsStatus, Vec<events::FileChange>, bool, u32) {
    match compose_capture_status(baseline, head) {
        vcs::VcsStatus::Captured { root, base, head } => match manifest {
            Some(vcs::ManifestResult::Computed {
                files,
                truncated,
                omitted_files,
            }) => (
                status_to_wire(vcs::VcsStatus::Captured { root, base, head }),
                files.into_iter().map(file_change_to_wire).collect(),
                truncated,
                omitted_files,
            ),
            Some(vcs::ManifestResult::GitUnavailable { detail }) => (
                status_to_wire(vcs::VcsStatus::GitUnavailable { detail }),
                Vec::new(),
                false,
                0,
            ),
            Some(vcs::ManifestResult::Timeout) => (
                status_to_wire(vcs::VcsStatus::Timeout {
                    stage: vcs::Stage::Manifest,
                }),
                Vec::new(),
                false,
                0,
            ),
            Some(vcs::ManifestResult::Failed { detail }) => (
                status_to_wire(vcs::VcsStatus::Failed {
                    stage: vcs::Stage::Manifest,
                    detail,
                }),
                Vec::new(),
                false,
                0,
            ),
            // Unreachable in production: `dispatch.rs` only calls `hephaestus_vcs::manifest`
            // (and so only ever passes `Some`) when both captures already produced `Captured`,
            // which is exactly the branch this `None` sits inside. Handled honestly rather than
            // `unwrap`ped or matched away with `_` (this crate is not `vcs`, so Global
            // Constraint 17 does not bind it directly, but the same doctrine is worth keeping):
            // a defect that got here anyway is reported as a `Manifest`-stage failure, never a
            // panic.
            None => (
                status_to_wire(vcs::VcsStatus::Failed {
                    stage: vcs::Stage::Manifest,
                    detail: "manifest was not attempted after a successful capture".to_string(),
                }),
                Vec::new(),
                false,
                0,
            ),
        },
        other => (status_to_wire(other), Vec::new(), false, 0),
    }
}

/// The file list a restore reports (`RestoreSummary`): `vcs::manifest(before, target)`, the call
/// `vcs::restore`'s own doc names for "what did it change", mapped like a turn's snapshot list —
/// 1:1, in `git`'s own order, `truncated`/`omitted_files` passed through.
///
/// A manifest that could not be computed (`GitUnavailable`, `Timeout`, `Failed`) is not "nothing
/// changed": the restore HAS happened, and an empty list reported as complete would say it did
/// nothing. It maps to the one honest thing the wire shape can say, an empty list marked
/// `truncated` with `0` omitted ("this is not all of it, and not even a count of the rest").
/// Exhaustive, no `_` arm.
pub(crate) fn restore_files_to_wire(
    manifest: vcs::ManifestResult,
) -> (Vec<events::FileChange>, bool, u32) {
    match manifest {
        vcs::ManifestResult::Computed {
            files,
            truncated,
            omitted_files,
        } => (
            files.into_iter().map(file_change_to_wire).collect(),
            truncated,
            omitted_files,
        ),
        vcs::ManifestResult::GitUnavailable { .. }
        | vcs::ManifestResult::Timeout
        | vcs::ManifestResult::Failed { .. } => (Vec::new(), true, 0),
    }
}

/// Maps a [`vcs::RenderResult`] that did **not** produce `Rendered` into the [`events::VcsStatus`]
/// `dispatch.rs`'s `dispatch_turn_diff` (diffs-plan.md Task 9) reports inside
/// `ErrorData::NoSnapshot::NotCaptured` — the render-time counterpart of what
/// [`compose_workspace_snapshot`] already does for a capture-time failure, reusing the identical
/// honesty vocabulary (`VcsStatus::GitUnavailable`/`Timeout`/`Failed`) with `Stage::Render`
/// marking it as coming from the on-demand diff derivation rather than the turn's own capture —
/// `Stage::Render` exists in the closed `Stage` set for exactly this (see this crate's own
/// doc comment on `Stage::Manifest`'s sibling). `dispatch.rs` reserves `RenderResult::Failed`
/// whose stderr names a missing object for `NoSnapshotReason::RefsMissing` instead (diffs.md
/// §4.1's narrower, named cost) and never routes that case through this function — see its own
/// call site's doc comment for why a generic failure is `NotCaptured`, not a guess at
/// `RefsMissing`.
///
/// `None` for `Rendered`: a successful render has no failure to describe, and `dispatch.rs`
/// only calls this from the arm that already excluded it.
pub(crate) fn render_failure_to_wire(result: vcs::RenderResult) -> Option<events::VcsStatus> {
    match result {
        vcs::RenderResult::Rendered { .. } => None,
        vcs::RenderResult::GitUnavailable { detail } => {
            Some(status_to_wire(vcs::VcsStatus::GitUnavailable { detail }))
        }
        vcs::RenderResult::Timeout => Some(status_to_wire(vcs::VcsStatus::Timeout {
            stage: vcs::Stage::Render,
        })),
        vcs::RenderResult::Failed { detail } => Some(status_to_wire(vcs::VcsStatus::Failed {
            stage: vcs::Stage::Render,
            detail,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- the "vice versa" half of the two-way census: events -> vcs, exhaustive, no `_` arm,
    // each a mirror image of the forward match above rather than derived from it ----

    fn wire_stage_to_vcs(stage: events::Stage) -> vcs::Stage {
        match stage {
            events::Stage::Probe => vcs::Stage::Probe,
            events::Stage::Baseline => vcs::Stage::Baseline,
            events::Stage::Head => vcs::Stage::Head,
            events::Stage::Manifest => vcs::Stage::Manifest,
            events::Stage::Render => vcs::Stage::Render,
        }
    }

    fn wire_status_to_vcs(status: events::VcsStatus) -> vcs::VcsStatus {
        match status {
            events::VcsStatus::Captured { root, base, head } => vcs::VcsStatus::Captured {
                root,
                base: vcs::ObjectId::new(base.as_str().to_string()),
                head: vcs::ObjectId::new(head.as_str().to_string()),
            },
            events::VcsStatus::NoRepository => vcs::VcsStatus::NoRepository,
            events::VcsStatus::GitUnavailable { detail } => {
                vcs::VcsStatus::GitUnavailable { detail }
            }
            events::VcsStatus::Timeout { stage } => vcs::VcsStatus::Timeout {
                stage: wire_stage_to_vcs(stage),
            },
            events::VcsStatus::Failed { stage, detail } => vcs::VcsStatus::Failed {
                stage: wire_stage_to_vcs(stage),
                detail,
            },
        }
    }

    fn wire_change_status_to_vcs(status: events::ChangeStatus) -> vcs::ChangeStatus {
        match status {
            events::ChangeStatus::Added => vcs::ChangeStatus::Added,
            events::ChangeStatus::Modified => vcs::ChangeStatus::Modified,
            events::ChangeStatus::Deleted => vcs::ChangeStatus::Deleted,
            events::ChangeStatus::Renamed => vcs::ChangeStatus::Renamed,
            events::ChangeStatus::Copied => vcs::ChangeStatus::Copied,
            events::ChangeStatus::TypeChanged => vcs::ChangeStatus::TypeChanged,
        }
    }

    fn sample_vcs_statuses() -> Vec<vcs::VcsStatus> {
        vec![
            vcs::VcsStatus::Captured {
                root: "/repo".to_string(),
                base: vcs::ObjectId::new("a".repeat(40)),
                head: vcs::ObjectId::new("b".repeat(40)),
            },
            vcs::VcsStatus::NoRepository,
            vcs::VcsStatus::GitUnavailable {
                detail: "no git on PATH".to_string(),
            },
            vcs::VcsStatus::Timeout {
                stage: vcs::Stage::Baseline,
            },
            vcs::VcsStatus::Failed {
                stage: vcs::Stage::Render,
                detail: "fatal: bad object".to_string(),
            },
        ]
    }

    #[test]
    fn every_vcs_status_variant_round_trips_through_the_wire_and_back() {
        for status in sample_vcs_statuses() {
            let wire = status_to_wire(status.clone());
            let back = wire_status_to_vcs(wire);
            assert_eq!(back, status, "round trip must be lossless for {status:?}");
        }
    }

    #[test]
    fn every_stage_variant_round_trips() {
        for stage in [
            vcs::Stage::Probe,
            vcs::Stage::Baseline,
            vcs::Stage::Head,
            vcs::Stage::Manifest,
            vcs::Stage::Render,
        ] {
            assert_eq!(wire_stage_to_vcs(stage_to_wire(stage.clone())), stage);
        }
    }

    #[test]
    fn every_change_status_variant_round_trips() {
        for status in [
            vcs::ChangeStatus::Added,
            vcs::ChangeStatus::Modified,
            vcs::ChangeStatus::Deleted,
            vcs::ChangeStatus::Renamed,
            vcs::ChangeStatus::Copied,
            vcs::ChangeStatus::TypeChanged,
        ] {
            assert_eq!(
                wire_change_status_to_vcs(change_status_to_wire(status.clone())),
                status
            );
        }
    }

    #[test]
    fn file_change_maps_field_for_field_including_none_counts() {
        let change = vcs::FileChange {
            path: "a.bin".to_string(),
            previous_path: None,
            status: vcs::ChangeStatus::Modified,
            added: None,
            removed: None,
        };
        let wire = file_change_to_wire(change);
        assert_eq!(wire.path, "a.bin");
        assert_eq!(wire.previous_path, None);
        assert_eq!(wire.status, events::ChangeStatus::Modified);
        assert_eq!(wire.added, None);
        assert_eq!(wire.removed, None);
    }

    #[test]
    fn file_change_maps_a_rename_including_previous_path() {
        let change = vcs::FileChange {
            path: "new.txt".to_string(),
            previous_path: Some("old.txt".to_string()),
            status: vcs::ChangeStatus::Renamed,
            added: Some(2),
            removed: Some(1),
        };
        let wire = file_change_to_wire(change);
        assert_eq!(wire.previous_path, Some("old.txt".to_string()));
        assert_eq!(wire.status, events::ChangeStatus::Renamed);
        assert_eq!(wire.added, Some(2));
        assert_eq!(wire.removed, Some(1));
    }

    // ---- compose_workspace_snapshot: the precedence table, one test per row ----

    #[test]
    fn baseline_failure_wins_over_a_successful_head() {
        let baseline = vcs::CaptureResult::NoRepository;
        let head = vcs::CaptureResult::Captured {
            root: "/repo".to_string(),
            tree: vcs::ObjectId::new("f".repeat(40)),
            commit: vcs::ObjectId::new("b".repeat(40)),
        };
        let (status, files, truncated, omitted) = compose_workspace_snapshot(baseline, head, None);
        assert_eq!(status, events::VcsStatus::NoRepository);
        assert!(files.is_empty());
        assert!(!truncated);
        assert_eq!(omitted, 0);
    }

    #[test]
    fn head_failure_wins_over_a_successful_baseline() {
        let baseline = vcs::CaptureResult::Captured {
            root: "/repo".to_string(),
            tree: vcs::ObjectId::new("f".repeat(40)),
            commit: vcs::ObjectId::new("a".repeat(40)),
        };
        let head = vcs::CaptureResult::Timeout {
            stage: vcs::Stage::Head,
        };
        let (status, files, ..) = compose_workspace_snapshot(baseline, head, None);
        assert_eq!(
            status,
            events::VcsStatus::Timeout {
                stage: events::Stage::Head
            }
        );
        assert!(files.is_empty());
    }

    #[test]
    fn manifest_failure_reports_a_manifest_stage_failure_not_a_false_captured() {
        let baseline = vcs::CaptureResult::Captured {
            root: "/repo".to_string(),
            tree: vcs::ObjectId::new("f".repeat(40)),
            commit: vcs::ObjectId::new("a".repeat(40)),
        };
        let head = vcs::CaptureResult::Captured {
            root: "/repo".to_string(),
            tree: vcs::ObjectId::new("f".repeat(40)),
            commit: vcs::ObjectId::new("b".repeat(40)),
        };
        let manifest = Some(vcs::ManifestResult::Failed {
            detail: "fatal: bad revision".to_string(),
        });
        let (status, files, ..) = compose_workspace_snapshot(baseline, head, manifest);
        assert_eq!(
            status,
            events::VcsStatus::Failed {
                stage: events::Stage::Manifest,
                detail: "fatal: bad revision".to_string(),
            }
        );
        assert!(
            files.is_empty(),
            "a manifest failure must never be reported as an empty-but-Captured turn"
        );
    }

    #[test]
    fn manifest_timeout_reports_a_manifest_stage_timeout() {
        let baseline = vcs::CaptureResult::Captured {
            root: "/repo".to_string(),
            tree: vcs::ObjectId::new("f".repeat(40)),
            commit: vcs::ObjectId::new("a".repeat(40)),
        };
        let head = vcs::CaptureResult::Captured {
            root: "/repo".to_string(),
            tree: vcs::ObjectId::new("f".repeat(40)),
            commit: vcs::ObjectId::new("b".repeat(40)),
        };
        let (status, ..) =
            compose_workspace_snapshot(baseline, head, Some(vcs::ManifestResult::Timeout));
        assert_eq!(
            status,
            events::VcsStatus::Timeout {
                stage: events::Stage::Manifest
            }
        );
    }

    #[test]
    fn both_captured_and_manifest_computed_yields_captured_with_the_mapped_files() {
        let baseline = vcs::CaptureResult::Captured {
            root: "/repo".to_string(),
            tree: vcs::ObjectId::new("f".repeat(40)),
            commit: vcs::ObjectId::new("a".repeat(40)),
        };
        let head = vcs::CaptureResult::Captured {
            root: "/repo".to_string(),
            tree: vcs::ObjectId::new("f".repeat(40)),
            commit: vcs::ObjectId::new("b".repeat(40)),
        };
        let manifest = Some(vcs::ManifestResult::Computed {
            files: vec![vcs::FileChange {
                path: "src/lib.rs".to_string(),
                previous_path: None,
                status: vcs::ChangeStatus::Modified,
                added: Some(3),
                removed: Some(1),
            }],
            truncated: false,
            omitted_files: 0,
        });
        let (status, files, truncated, omitted) =
            compose_workspace_snapshot(baseline, head, manifest);
        assert_eq!(
            status,
            events::VcsStatus::Captured {
                root: "/repo".to_string(),
                base: events::ObjectId::new("a".repeat(40)),
                head: events::ObjectId::new("b".repeat(40)),
            }
        );
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "src/lib.rs");
        assert!(!truncated);
        assert_eq!(omitted, 0);
    }

    // ---- render_failure_to_wire: Task 9's render-time counterpart ----

    #[test]
    fn render_failure_to_wire_is_none_for_rendered() {
        let result = vcs::RenderResult::Rendered {
            text: String::new(),
            truncated: false,
            omitted_files: 0,
            total_bytes: 0,
        };
        assert_eq!(render_failure_to_wire(result), None);
    }

    #[test]
    fn render_failure_to_wire_maps_git_unavailable() {
        let result = vcs::RenderResult::GitUnavailable {
            detail: "no git on PATH".to_string(),
        };
        assert_eq!(
            render_failure_to_wire(result),
            Some(events::VcsStatus::GitUnavailable {
                detail: "no git on PATH".to_string(),
            })
        );
    }

    #[test]
    fn render_failure_to_wire_maps_timeout_at_the_render_stage() {
        assert_eq!(
            render_failure_to_wire(vcs::RenderResult::Timeout),
            Some(events::VcsStatus::Timeout {
                stage: events::Stage::Render,
            })
        );
    }

    #[test]
    fn render_failure_to_wire_maps_failed_at_the_render_stage() {
        let result = vcs::RenderResult::Failed {
            detail: "fatal: something else went wrong".to_string(),
        };
        assert_eq!(
            render_failure_to_wire(result),
            Some(events::VcsStatus::Failed {
                stage: events::Stage::Render,
                detail: "fatal: something else went wrong".to_string(),
            })
        );
    }

    #[test]
    fn both_captured_truncated_manifest_passes_truncation_through() {
        let baseline = vcs::CaptureResult::Captured {
            root: "/repo".to_string(),
            tree: vcs::ObjectId::new("f".repeat(40)),
            commit: vcs::ObjectId::new("a".repeat(40)),
        };
        let head = vcs::CaptureResult::Captured {
            root: "/repo".to_string(),
            tree: vcs::ObjectId::new("f".repeat(40)),
            commit: vcs::ObjectId::new("b".repeat(40)),
        };
        let manifest = Some(vcs::ManifestResult::Computed {
            files: vec![],
            truncated: true,
            omitted_files: 7,
        });
        let (_, files, truncated, omitted) = compose_workspace_snapshot(baseline, head, manifest);
        assert!(files.is_empty());
        assert!(truncated);
        assert_eq!(omitted, 7);
    }

    #[test]
    fn restore_files_to_wire_maps_a_computed_manifest_one_to_one() {
        let manifest = vcs::ManifestResult::Computed {
            files: vec![
                vcs::FileChange {
                    path: "b.txt".to_string(),
                    previous_path: None,
                    status: vcs::ChangeStatus::Deleted,
                    added: Some(0),
                    removed: Some(4),
                },
                vcs::FileChange {
                    path: "a.txt".to_string(),
                    previous_path: None,
                    status: vcs::ChangeStatus::Modified,
                    added: None,
                    removed: None,
                },
            ],
            truncated: true,
            omitted_files: 9,
        };
        let (files, truncated, omitted) = restore_files_to_wire(manifest);
        // `git`'s order, not a sorted one.
        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["b.txt", "a.txt"]);
        assert_eq!(files[0].status, events::ChangeStatus::Deleted);
        assert_eq!(files[0].removed, Some(4));
        assert_eq!(files[1].added, None, "a binary file's count stays absent");
        assert!(truncated);
        assert_eq!(omitted, 9);
    }

    #[test]
    fn restore_files_to_wire_never_reports_a_failed_manifest_as_nothing_changed() {
        for manifest in [
            vcs::ManifestResult::GitUnavailable {
                detail: "no git on PATH".to_string(),
            },
            vcs::ManifestResult::Timeout,
            vcs::ManifestResult::Failed {
                detail: "fatal".to_string(),
            },
        ] {
            let (files, truncated, omitted) = restore_files_to_wire(manifest);
            assert!(files.is_empty());
            assert!(truncated, "an unknown list must not read as a complete one");
            assert_eq!(omitted, 0);
        }
    }
}
