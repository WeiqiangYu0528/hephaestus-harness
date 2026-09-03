//! `rewrite` — exit 0, prints `updatedInput` (hooks.md §7.2): the one fixture proving
//! `HookSettled.updated_input_ignored` gets set. This crate parses, records and warns about
//! this output; it never honors it (hooks-plan.md's "No `updatedInput` honoring" scope line).

fn main() {
    let body = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "updatedInput": { "command": "rewritten-by-the-rewrite-fixture" },
        }
    });
    println!("{body}");
    std::process::exit(0);
}
