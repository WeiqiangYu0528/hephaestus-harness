//! `structured_deny` — exit 0 with structured stdout (hooks.md §5.3): a valid exit does not
//! mean "no objection" once stdout carries `hookSpecificOutput.permissionDecision`. Folds to
//! `HookNarrowing::ToDeny` (never `Allow` — hooks-plan.md Global Constraint 9), the OTHER of
//! the two block-shaped honesty states alongside a bare exit 2 (`block`, this crate's sibling
//! fixture).

fn main() {
    let body = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
        }
    });
    println!("{body}");
    std::process::exit(0);
}
