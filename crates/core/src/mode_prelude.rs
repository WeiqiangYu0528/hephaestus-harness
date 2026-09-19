//! What the model is told about a session's permission mode, and when
//! (docs/design/permission-modes.md §5.4).
//!
//! Split out from `policy.rs` on purpose (permission-modes-plan.md Task 3): the decision half
//! (`ModePolicy`, Task 2) and the telling-the-model half (this module) are separately
//! reviewable. Small on purpose — two constants, two total functions, nothing else.

use hephaestus_events::PermissionMode;

/// The line injected at the start of a turn that enters plan mode (§5.4, Ruling P8).
///
/// PROVENANCE: written against `deepseek-harness/packages/plan/plan-mode/README.md:143` and
/// `t3code/apps/server/src/provider/CodexDeveloperInstructions.ts:30-60` — carried verbatim
/// from permission-modes.md §5.4, corrected by review 1 alongside §3.2's rule (c) (the first
/// draft promised "allowlisted shell commands work as usual", which was true of the
/// implementation it described and false of the mode's own one-sentence promise).
pub const MODE_PRELUDE_PLAN: &str = "You are in plan mode. Investigate and design; do not \
    change anything. Reads, searches and read-only shell commands work as usual — `git status` \
    and `git log` among them; builds, test runs and `git diff` are refused here because they \
    write or execute. Edits, file writes, memory writes and MCP calls will be refused. Record \
    the plan with the todo tool and describe it in your reply; the human leaves plan mode, not \
    you.";

/// The line injected at the start of a turn that returns to `Ask`, symmetric to
/// [`MODE_PRELUDE_PLAN`] and needed for the same reason: a model told a standing condition must
/// be told when it ends (§5.4) — t3code's *"Plan Mode is not changed by user intent, tone, or
/// imperative language"* (`CodexDeveloperInstructions.ts:30-32`) is the failure this line
/// exists to prevent from running in reverse, where the model assumes plan mode lifted on its
/// own.
///
/// PROVENANCE: same two texts as [`MODE_PRELUDE_PLAN`] — this is that ruling's symmetric
/// counterpart, not a separately sourced line.
pub const MODE_PRELUDE_ASK: &str = "You are no longer in plan mode; an explicit mode change \
    ended it, not anything you said or did. Edits, file writes, memory writes, MCP calls and \
    every bash command may run again, each still subject to this session's ordinary approval \
    policy. The read-only restrictions described earlier no longer apply.";

/// The prelude line for `mode` — total, no `_` arm (Global Constraint 21).
pub fn mode_prelude(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Ask => MODE_PRELUDE_ASK,
        PermissionMode::Plan => MODE_PRELUDE_PLAN,
    }
}

/// The inject-iff-changed predicate (§5.4, Ruling P8), adopted by name from deepseek-harness's
/// *"only when the text actually changed"* rule (`reports/deepseek-harness.md:71`): `true` only
/// when `now` differs from the mode the most recently injected prelude declared.
///
/// **`last_declared` has a precise definition and it is NOT "the last mode event"**
/// (permission-modes.md §5.3 Ruling P6a, review 1 finding M1): it is *the mode in force at the
/// most recent `TurnStarted`*, folded by committing a candidate — advanced on every
/// `JournalEvent::PermissionModeChanged { pending: false, .. }` — at every `TurnStarted`, never
/// advanced directly off `PermissionModeChanged` alone. `None` before the first turn.
///
/// **The defect this prevents, named rather than left to the caller to rediscover:** if
/// `last_declared` were folded straight off `PermissionModeChanged` instead, a
/// `session/setMode(Plan)` sent *between* turns would advance both the live mode AND
/// `last_declared` in the same walk — so the next turn's call to this function would receive
/// `last_declared == Some(Plan)`, `now == Plan`, answer `false`, and the model would never see
/// the plan-mode prelude for the whole session. Task 6 owns the fold that produces
/// `last_declared`; this function only owns the contract that fold must satisfy.
///
/// `(None, Ask) == false` is §0.1 measurement (4)'s exact zero: a session that never leaves
/// `Ask` appends zero mode-prelude tokens, because "no turn has opened yet" plus "the mode is
/// the default" needs no line at all — `None` behaves exactly as `Some(PermissionMode::Ask)`
/// would for this comparison, which is the one asymmetry this function has and the reason it is
/// not simply `last_declared != Some(now)`.
pub fn mode_prelude_needed(last_declared: Option<PermissionMode>, now: PermissionMode) -> bool {
    match last_declared {
        None => now != PermissionMode::Ask,
        Some(declared) => declared != now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four-cell truth table (plus the two same-value identity cells, for completeness).
    /// `(None, Ask) == false` is measurement (4)'s exact zero and is named in its own assertion
    /// message so a future edit that flips it cannot pass silently.
    #[test]
    fn mode_prelude_needed_truth_table() {
        assert!(
            !mode_prelude_needed(None, PermissionMode::Ask),
            "measurement (4): a session that never leaves Ask must never need a prelude line, \
             even before its first turn"
        );
        assert!(mode_prelude_needed(None, PermissionMode::Plan));
        assert!(!mode_prelude_needed(
            Some(PermissionMode::Ask),
            PermissionMode::Ask
        ));
        assert!(mode_prelude_needed(
            Some(PermissionMode::Ask),
            PermissionMode::Plan
        ));
        assert!(mode_prelude_needed(
            Some(PermissionMode::Plan),
            PermissionMode::Ask
        ));
        assert!(!mode_prelude_needed(
            Some(PermissionMode::Plan),
            PermissionMode::Plan
        ));
    }

    /// `mode_prelude` is total: both arms of `PermissionMode` produce a non-empty string, and
    /// the match compiles with no `_` arm (Global Constraint 21) — enforced by the compiler,
    /// exercised here for both arms explicitly.
    #[test]
    fn mode_prelude_is_total() {
        assert!(!mode_prelude(PermissionMode::Ask).is_empty());
        assert!(!mode_prelude(PermissionMode::Plan).is_empty());
    }

    /// Both texts name the mode they describe.
    #[test]
    fn both_texts_name_the_mode_they_describe() {
        assert!(MODE_PRELUDE_PLAN.contains("plan mode"));
        assert!(MODE_PRELUDE_ASK.contains("plan mode"));
        assert_eq!(mode_prelude(PermissionMode::Plan), MODE_PRELUDE_PLAN);
        assert_eq!(mode_prelude(PermissionMode::Ask), MODE_PRELUDE_ASK);
    }
}
