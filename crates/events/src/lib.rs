#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! Event types and the closed-surface invariant.
//!
//! Foundation crate: the append-only session event log vocabulary. Only a small
//! closed set of event types may modify the model-visible surface
//! ("model-visible <=> logged" — see docs/design.md 3.1).
//!
//! Internal dependencies: NONE. Everything else depends on this crate.

pub mod content;
pub mod error;
pub mod event;
pub mod hooks;
pub mod ids;
pub mod journal;
pub mod log;
pub mod mcp;
pub mod metrics;
pub mod mode;
pub mod projection;
pub mod storage;
pub mod surface;
pub mod surface_key;
pub mod todo;
pub mod validate;

pub use content::*;
pub use error::*;
pub use event::*;
pub use hooks::*;
pub use ids::*;
pub use journal::*;
pub use log::*;
pub use mcp::*;
pub use metrics::*;
pub use mode::*;
pub use projection::*;
pub use storage::*;
pub use surface::*;
pub use surface_key::*;
pub use todo::*;
pub use validate::*;

/// Bumped on ANY change to the event vocabulary. Pre-1.0 there are no migrations: a session
/// header naming a different version is rejected outright (docs/design.md 4.5, "no
/// compatibility promises"). Stored once per session by `server`, never per event.
///
/// 0 -> 1: `SyntheticReason::TruncatedBatch` (events-crate-plan.md Task 10).
///
/// 1 -> 2: `ContentBlock::Image` (protocol-amendments-gui.md §2).
/// 1 -> 2: `JournalEvent::SessionHidden` (protocol-amendments-gui.md §3). Batched into the same
/// bump as the line above per spec §6.2's ruling, applied to the constants rather than to the
/// whole of amendments B and C (plan Amendment 8, Task 11): each `SCHEMA_VERSION` bump makes
/// every existing session unreadable, so landing both event-vocabulary deltas in one commit
/// costs a developer their working sessions once instead of twice, for no loss of information.
///
/// 2 -> 3: `JournalEvent::WorkspaceSnapshotted`, plus its supporting vocabulary `ObjectId`,
/// `FileChange`, `ChangeStatus`, `VcsStatus`, `Stage` (docs/design/diffs.md §4.2, §7;
/// diffs-plan.md Task 6, Global Constraint 15 — alone at its position, not batched with
/// anything). Purely additive (one new variant), so a v2 body still decodes fine under v3
/// types, but a pre-existing session's own header names schema 2 and is rejected outright on
/// `session/resume` regardless — every local session becomes unresumable, the known,
/// documented cost of this bump (diffs.md §7).
///
/// 3 -> 4: `JournalEvent::TodoUpdated`, plus its supporting vocabulary `TodoItem`/`TodoStatus`
/// (docs/design/todo.md §4.2, §7; todo-plan.md Task 1, Global Constraint 16 — alone at its
/// position, not batched with anything). Purely additive (one new variant), so a v3 body still
/// decodes fine under v4 types, but a pre-existing session's own header names schema 3 and is
/// rejected outright on `session/resume` regardless — every local session becomes unresumable,
/// the known, documented cost of this bump (todo.md §7).
///
/// 4 -> 5: `UserOrigin::Skill`, `JournalEvent::SkillIndexed` and `JournalEvent::SkillExpanded`,
/// plus their supporting vocabulary `ScannedRootRecord`/`SkillRecord`/`SkillSkipRecord`
/// (docs/design/skills.md §4.4, §8.2; skills-plan.md Task 7, Global Constraint 18 — alone at
/// its position, exactly as §9's hard-constraint check requires: the closed surface stays at
/// five, and `project()` continues to ignore both new journal events). Purely additive, so a v4
/// body still decodes fine under v5 types, but a pre-existing session's own header names schema
/// 4 and is rejected outright on `session/resume` regardless — every local session becomes
/// unresumable, the known, documented cost of this bump (skills.md §9).
///
/// 5 -> 6: `JournalEvent::McpServerObserved`, plus its supporting vocabulary `McpStatus`,
/// `McpStage`, `McpToolDigest` and `McpFingerprint` (`events::mcp`, declared ahead of this
/// bump by mcp-plan.md Task 2 but not reachable from any `JournalEvent` variant until now)
/// (docs/design/mcp.md §8; mcp-plan.md Task 13, Global Constraint 18 — alone at its position,
/// exactly as §8.1's hard-constraint check requires: the closed surface stays at five, and
/// `project()` continues to ignore the new journal event). Purely additive, so a v5 body still
/// decodes fine under v6 types, but a pre-existing session's own header names schema 5 and is
/// rejected outright on `session/resume` regardless — every local session becomes unresumable,
/// the known, documented cost of this bump (mcp.md §8).
///
/// 6 -> 7: `JournalEvent::HookInvoked` and `JournalEvent::HookSettled`, plus their supporting
/// vocabulary `HookPoint`, `HookOutcome`, `HookDecision` and `HookHandlerId` (`events::hooks`,
/// declared ahead of this bump by hooks-plan.md Task 1 but not reachable from any
/// `JournalEvent` variant until now) (docs/design/hooks.md §7.1, §8; hooks-plan.md Task 7,
/// Global Constraints 14/15 — two variants in one commit, one bump, exactly as §8.1's
/// hard-constraint check requires: the closed surface stays at five, and `project()` continues
/// to ignore both new journal events). Purely additive, so a v6 body still decodes fine under
/// v7 types, but a pre-existing session's own header names schema 6 and is rejected outright on
/// `session/resume` regardless — every local session becomes unresumable, the known,
/// documented cost of this bump (hooks.md §8).
///
/// 7 -> 8: `JournalEvent::PermissionModeChanged`, plus its supporting vocabulary
/// `events::mode::PermissionMode` (declared ahead of this bump by permission-modes-plan.md
/// Task 1 but not reachable from any `JournalEvent` variant until now) (docs/design/
/// permission-modes.md §6.3, §6.4; permission-modes-plan.md Task 4, Global Constraint 12 —
/// alone at its position, not batched with anything). Purely additive (one new variant), so a
/// v7 body still decodes fine under v8 types, but a pre-existing session's own header names
/// schema 7 and is rejected outright on `session/resume` regardless — every local session
/// becomes unresumable, the known, documented cost of this bump (permission-modes.md §6.4).
///
/// 8 -> 9: `JournalEvent::ChildDetached` (docs/design/concurrent-turns.md §8.1, §8.2;
/// concurrent-turns-plan.md Task 6, Global Constraint 14 of that plan — alone at its position,
/// not batched with anything; permission-modes-plan.md Task 4 landed first the same day, so
/// this bump's own absolute is 8 -> 9, not the plan's own parenthesised `now:` figure, which
/// was read off the tree BEFORE either same-day plan's events/protocol task — see
/// concurrent-turns-plan.md's "Sequencing against permission-modes"). Purely additive (one new
/// variant), so a v8 body still decodes fine under v9 types, but a pre-existing session's own
/// header names schema 8 and is rejected outright on `session/resume` regardless — every local
/// session becomes unresumable, the known, documented cost of this bump
/// (concurrent-turns.md §8.1).
///
/// 9 -> 10: `PermissionMode::Auto` (docs/design/auto-mode.md §8.1, §9; auto-mode-plan.md
/// Task 4). A new value inside an existing variant's payload — no new variant. An older binary
/// cannot decode a log containing `"auto"`; every local session becomes unresumable, the known
/// cost.
///
/// 10 -> 11: optional verification evidence on WorkspaceSnapshotted.
///
/// 11 -> 12: ToolCallFinished carries the worker start time and process status.
pub const SCHEMA_VERSION: u32 = 12;
