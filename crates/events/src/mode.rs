//! A session's permission mode (docs/design/permission-modes.md §3).
//!
//! **This module lands the type only.** No `JournalEvent` variant reads it yet, so nothing here
//! is on the wire, nothing is `ts-rs`-exported into `web/wire/generated/`, and
//! `events::SCHEMA_VERSION` does not move (permission-modes-plan.md Task 1). `core` (Task 2)
//! names this type without `crates/protocol` being open and without a bump in flight; the
//! `JournalEvent::PermissionModeChanged` variant and its bump are Task 4's, run alone.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A session's standing permission posture (docs/design/permission-modes.md §3;
/// docs/design/auto-mode.md §8.1).
///
/// **`Ask` and `Plan` are narrow-only. `Auto` widens exactly one cell** — `bash` whose inner
/// decision is `Ask`, when the Auto sandbox is enforced (docs/design/auto-mode.md Ruling A0).
/// Every other cell, for every mode, only ever makes a `PolicyDecision` stricter, never
/// looser — the same property `HookNarrowing` has (hooks.md §4.2) and for the same reason
/// (Global Constraint 18 of permission-modes-plan.md). `AutoEdit` is refused as a measured
/// no-op and `Bypass` is refused outright (permission-modes.md §3.1) — those two stay refused;
/// this enum does not grow a fourth arm for either.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// The session's policy decides, unmodified. `ModePolicy` is the identity function here.
    ///
    /// The default — but not because `Ask` is the strictest arm (it is not; `Plan` is
    /// stricter). The corpus's own fallback rule ("a missing or malformed mode falls back to
    /// the strictest *usable* arm") is about *approval* strictness, not *capability*
    /// strictness: `Ask` **is** the ask-a-human arm, so a decoder that meets an absent field
    /// lands here structurally, rather than defaulting to a `Plan` that would make a fresh
    /// session unable to write (permission-modes.md §3.1).
    #[default]
    Ask,
    /// Read-only: the session may look at the world and may not change it
    /// (permission-modes.md §3.2).
    Plan,
    /// Shell commands run without asking, inside the Auto sandbox: writes only under the
    /// project and temp dirs, `.git` hooks/config read-only (commit still works), no network
    /// (docs/design/auto-mode.md §4, §5, §7). The one mode that widens a decision — exactly one
    /// cell (auto-mode.md §3, Ruling A0). Declared last, so no existing discriminant moves.
    Auto,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wire spelling is a fact clients depend on, so it is pinned by value here and never
    /// re-derived from `#[serde(rename_all)]`'s behavior alone.
    #[test]
    fn arms_round_trip_through_serde_as_their_pinned_wire_spelling() {
        assert_eq!(
            serde_json::to_string(&PermissionMode::Ask).unwrap(),
            "\"ask\""
        );
        assert_eq!(
            serde_json::to_string(&PermissionMode::Plan).unwrap(),
            "\"plan\""
        );
        assert_eq!(
            serde_json::to_string(&PermissionMode::Auto).unwrap(),
            "\"auto\""
        );
        assert_eq!(
            serde_json::from_str::<PermissionMode>("\"ask\"").unwrap(),
            PermissionMode::Ask
        );
        assert_eq!(
            serde_json::from_str::<PermissionMode>("\"plan\"").unwrap(),
            PermissionMode::Plan
        );
        assert_eq!(
            serde_json::from_str::<PermissionMode>("\"auto\"").unwrap(),
            PermissionMode::Auto
        );
    }

    #[test]
    fn default_is_ask() {
        assert_eq!(PermissionMode::default(), PermissionMode::Ask);
    }

    /// A field a session predates (or a client that never set one) must decode to `Ask`, not
    /// fail — `#[serde(default)]` at the containing struct's own field, exercised here the way
    /// a real containing struct will use it.
    #[test]
    fn an_absent_field_in_a_containing_struct_deserializes_to_ask() {
        #[derive(Deserialize)]
        struct Container {
            #[serde(default)]
            mode: PermissionMode,
        }

        let container: Container = serde_json::from_str("{}").unwrap();
        assert_eq!(container.mode, PermissionMode::Ask);
    }
}
