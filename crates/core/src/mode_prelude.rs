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

/// The line injected at the start of a turn that returns to `Ask` — from `Plan` OR from `Auto`
/// (auto-mode.md §8.4). **Rewritten by auto-mode-plan.md Task 4**: the old text said "You are no
/// longer in plan mode", which was wrong the moment a second mode could also leave for `Ask` —
/// leaving `Auto` for `Ask` said something false about plan mode never having applied. A model
/// told a standing condition must be told when it ends (§5.4) — t3code's *"Plan Mode is not
/// changed by user intent, tone, or imperative language"* (`CodexDeveloperInstructions.ts:30-32`)
/// is the failure this line exists to prevent from running in reverse, where the model assumes
/// the earlier mode lifted on its own.
///
/// PROVENANCE: same two texts as [`MODE_PRELUDE_PLAN`] — this is that ruling's symmetric
/// counterpart, not a separately sourced line; rewording carried verbatim from
/// docs/design/auto-mode.md §8.4.
pub const MODE_PRELUDE_ASK: &str = "You are in ask mode; an explicit mode change set it, not \
    anything you said or did. Edits, file writes, memory writes, MCP calls and every bash \
    command may run, each subject to this session's ordinary approval policy: a shell command \
    off the allowlist waits for the human's approval, and shell commands have network access. \
    Restrictions described by an earlier mode line no longer apply.";

/// The line injected at the start of a turn that enters `Auto` (docs/design/auto-mode.md §8.4,
/// Ruling A4, Ruling A0). Tells the model the three sandbox facts it needs to not waste a turn
/// retrying a denied command: what stays writable (project + temp dirs), what stays read-only
/// (`.git/hooks`, `.git/config`, `.mcp.json`, `hephaestus.toml`), and that there is no network —
/// plus the two failure strings those denials actually surface as, so the model recognizes them
/// as the sandbox rather than a broken tool. **Carries the maintainer's git-history ruling
/// verbatim (§12 Q5, §7): "pushed work is safe; local history is not protected"** — the carve-out
/// stops a rename of `.git`, not deletion of what is inside it.
///
/// PROVENANCE: `codex-rs/prompts/templates/permissions/sandbox_mode/workspace_write.md` and
/// `…/approval_policy/on_request.md` (codex tells the model its sandbox and network state), plus
/// `reports/claude-code.md:48`.
pub const MODE_PRELUDE_AUTO: &str = "You are in auto mode. Shell commands run without asking \
    the human, inside a sandbox: they may write only under the project directory and the temp \
    directory. Git works normally — you can stage, commit, branch and check out — but the \
    project's .git/hooks, .git/config, .mcp.json and hephaestus.toml are read-only, and there \
    is no network: no internet, no DNS, and no connections to services already running on this \
    machine. The sandbox does not protect local git history: never delete or rewrite .git or \
    its history unless the human asked for exactly that. Pushed work is safe; local history is \
    not protected. Commands that need the network or those read-only paths fail, typically \
    with \"Could not resolve host\", \"Operation not permitted\" or \"Read-only file system\". \
    That is the sandbox, not a broken tool: do not retry them. Say what you need instead; the \
    human can switch the session to ask mode, where such commands run after approval. MCP \
    tools still need approval. An explicit mode change set auto mode, not anything you said or \
    did.";

/// The prelude line for `mode` — total, no `_` arm (Global Constraint 21).
pub fn mode_prelude(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Ask => MODE_PRELUDE_ASK,
        PermissionMode::Plan => MODE_PRELUDE_PLAN,
        PermissionMode::Auto => MODE_PRELUDE_AUTO,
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
        // auto-mode-plan.md Task 4 (auto-mode.md §8.4): `(None, Auto)` is `true` — a fresh
        // session that starts in Auto (Task 13's default/flag) needs the Auto prelude on its
        // very first turn, exactly as a fresh session starting in Plan already does above.
        assert!(mode_prelude_needed(None, PermissionMode::Auto));
        assert!(mode_prelude_needed(
            Some(PermissionMode::Ask),
            PermissionMode::Auto
        ));
        assert!(mode_prelude_needed(
            Some(PermissionMode::Plan),
            PermissionMode::Auto
        ));
        assert!(mode_prelude_needed(
            Some(PermissionMode::Auto),
            PermissionMode::Ask
        ));
        assert!(mode_prelude_needed(
            Some(PermissionMode::Auto),
            PermissionMode::Plan
        ));
        assert!(!mode_prelude_needed(
            Some(PermissionMode::Auto),
            PermissionMode::Auto
        ));
    }

    /// `mode_prelude` is total: every arm of `PermissionMode` produces a non-empty string, and
    /// the match compiles with no `_` arm (Global Constraint 21) — enforced by the compiler,
    /// exercised here for every arm explicitly.
    #[test]
    fn mode_prelude_is_total() {
        assert!(!mode_prelude(PermissionMode::Ask).is_empty());
        assert!(!mode_prelude(PermissionMode::Plan).is_empty());
        assert!(!mode_prelude(PermissionMode::Auto).is_empty());
    }

    /// The Auto prelude names the sandbox facts the model needs to not waste a turn retrying a
    /// denied command (auto-mode.md §8.4).
    #[test]
    fn auto_prelude_names_the_sandbox_facts() {
        assert!(MODE_PRELUDE_AUTO.contains("auto mode"));
        assert!(MODE_PRELUDE_AUTO.contains(".git"));
        assert!(MODE_PRELUDE_AUTO.contains("hephaestus.toml"));
        assert!(MODE_PRELUDE_AUTO.contains("no network"));
        assert!(MODE_PRELUDE_AUTO.contains("local git history"));
        assert!(MODE_PRELUDE_AUTO.contains("Could not resolve host"));
        assert!(MODE_PRELUDE_AUTO.contains("ask mode"));
        assert_eq!(mode_prelude(PermissionMode::Auto), MODE_PRELUDE_AUTO);
    }

    /// The maintainer's git-history ruling (§12 Q5, §7) must reach the model verbatim, not
    /// paraphrased — this is the sentence the tooltip (§8.6, Task 9) also carries.
    #[test]
    fn auto_prelude_states_pushed_work_is_safe() {
        assert!(MODE_PRELUDE_AUTO.contains("Pushed work is safe; local history is not protected."));
    }

    /// `MODE_PRELUDE_ASK`'s old text's defect (auto-mode.md §8.4): it said "You are no longer in
    /// plan mode", which is wrong when the session is leaving `Auto`, not `Plan`. The rewritten
    /// text must not claim plan mode was ever in force.
    #[test]
    fn ask_prelude_does_not_mention_plan_mode() {
        assert!(!MODE_PRELUDE_ASK.contains("plan mode"));
    }

    /// Both texts name the mode they describe.
    #[test]
    fn both_texts_name_the_mode_they_describe() {
        assert!(MODE_PRELUDE_PLAN.contains("plan mode"));
        assert!(MODE_PRELUDE_ASK.contains("ask mode"));
        assert_eq!(mode_prelude(PermissionMode::Plan), MODE_PRELUDE_PLAN);
        assert_eq!(mode_prelude(PermissionMode::Ask), MODE_PRELUDE_ASK);
    }
}
