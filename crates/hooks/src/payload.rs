//! The eleven stdin payload builders — the fourth vocabulary, translated at this crate's
//! boundary exactly as mcp.md:1123-1128 describes MCP's third one (hooks.md §5.2,
//! hooks-plan.md Task 3).
//!
//! One JSON object per [`hephaestus_events::HookPoint`], written to a hook child's stdin and
//! then closed (`runner.rs`, hooks-plan.md Task 4). Field names are adopted from claude-code
//! **verbatim**, read off its own shipped hooks rather than off documentation
//! (`plugins/security-guidance/hooks/security_reminder_hook.py:2047, 913`,
//! `examples/hooks/bash_command_validator_example.py:64-69`) — including the deliberate
//! `prompt`/`user_prompt` duplication ([`user_prompt_submit`]'s own doc) and the two fields
//! claude-code sends that this build does not (`transcript_path`, `permission_mode` — there is
//! no transcript file and no permission mode, hooks.md §5.2; a hook that reads either gets
//! whatever its own `.get()` returns for a missing key, the same thing every hook in the corpus
//! already does).
//!
//! Every builder takes plain, already-resolved values (`&str`, `bool`, `serde_json::Value`) —
//! never a `core` or `server` type. `ALLOWED["hooks"] = {"events"}` makes that structural: this
//! crate cannot name `hephaestus_core::ToolCallRef` or `hephaestus_events::ApprovalDecision`'s
//! own variants as strings, so the caller (`ServerToolHooks`/`core::ToolHooks`, hooks-plan.md
//! Tasks 5, 6, 10) resolves whatever it already has into the primitive this module asks for
//! before calling in. That keeps this module testable with nothing but literal strings, and
//! keeps the point where a `core`/`events` type becomes wire text a single, named seam rather
//! than scattered across every call site.

use serde_json::{Value, json};

use hephaestus_events::HookPoint;

use crate::hook_point_wire_name;

/// `SessionStart`'s `source` field (hooks.md §5.2's table): `"create"` on `session/create`,
/// `"resume"` on `session/resume`. A typed enum here rather than a bare `&str` parameter because
/// this is the one payload field with a closed set of legal values smaller than the string type
/// suggests — the same reasoning [`hephaestus_events::HookPoint`] itself is a closed enum rather
/// than a string.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SessionStartSource {
    /// `session/create`.
    Create,
    /// `session/resume`.
    Resume,
}

impl SessionStartSource {
    fn wire(self) -> &'static str {
        match self {
            SessionStartSource::Create => "create",
            SessionStartSource::Resume => "resume",
        }
    }
}

/// The three fields every payload carries (hooks.md §5.2): `session_id`, `cwd`,
/// `hook_event_name`. Every builder below starts from this object and adds its own point-
/// specific fields on top.
fn common(point: HookPoint, session_id: &str, cwd: &str) -> serde_json::Map<String, Value> {
    let mut map = serde_json::Map::new();
    map.insert("session_id".to_string(), json!(session_id));
    map.insert("cwd".to_string(), json!(cwd));
    map.insert(
        "hook_event_name".to_string(),
        json!(hook_point_wire_name(point)),
    );
    map
}

/// `PreToolUse` (hooks.md §5.2): `tool_name` (already translated, `names.rs`), `tool_input` —
/// the call's `args`, verbatim.
#[must_use]
pub fn pre_tool_use(session_id: &str, cwd: &str, tool_name: &str, tool_input: &Value) -> Value {
    let mut map = common(HookPoint::PreToolUse, session_id, cwd);
    map.insert("tool_name".to_string(), json!(tool_name));
    map.insert("tool_input".to_string(), tool_input.clone());
    Value::Object(map)
}

/// `PostToolUse` (hooks.md §5.2): `tool_name`, `tool_input`, and **`tool_response`, not
/// `tool_result`** — the corpus disagrees with its own documentation here
/// (`plugins/plugin-dev/skills/hook-development/SKILL.md:316` documents `tool_result`; every
/// shipped hook that actually reads the field reads `tool_response`,
/// `security_reminder_hook.py`). v1 sends the field the running code reads, and does not
/// duplicate it — unlike `prompt`/`user_prompt` below, there is no second reader in the corpus
/// to serve.
#[must_use]
pub fn post_tool_use(
    session_id: &str,
    cwd: &str,
    tool_name: &str,
    tool_input: &Value,
    tool_response: &Value,
) -> Value {
    let mut map = common(HookPoint::PostToolUse, session_id, cwd);
    map.insert("tool_name".to_string(), json!(tool_name));
    map.insert("tool_input".to_string(), tool_input.clone());
    map.insert("tool_response".to_string(), tool_response.clone());
    Value::Object(map)
}

/// `UserPromptSubmit` (hooks.md §5.2). **One field emitted twice, a recorded interop tax rather
/// than a design.** The checked-out corpus agrees on `user_prompt`
/// (`plugins/plugin-dev/skills/hook-development/SKILL.md:317`,
/// `.../scripts/test-hook.sh:79`, `plugins/hookify/README.md:256`,
/// `plugins/hookify/core/rule_engine.py:226-228`); `prompt` is what claude-code's *published*
/// docs use, a source this spec's own discipline does not cite from the tree. v1 emits both
/// keys with the same value: `user_prompt` because the corpus proves hooks read it, `prompt`
/// because a hook written against the public docs would otherwise silently no-op.
#[must_use]
pub fn user_prompt_submit(session_id: &str, cwd: &str, prompt: &str) -> Value {
    let mut map = common(HookPoint::UserPromptSubmit, session_id, cwd);
    map.insert("prompt".to_string(), json!(prompt));
    map.insert("user_prompt".to_string(), json!(prompt));
    Value::Object(map)
}

/// `SessionStart` (hooks.md §5.2): `source`.
#[must_use]
pub fn session_start(session_id: &str, cwd: &str, source: SessionStartSource) -> Value {
    let mut map = common(HookPoint::SessionStart, session_id, cwd);
    map.insert("source".to_string(), json!(source.wire()));
    Value::Object(map)
}

/// `Stop` (hooks.md §5.2): `stop_hook_active` — true while a previous `Stop` block is still
/// being worked off (the consecutive-block counter, `crates/core/src/turn.rs`,
/// hooks-plan.md Task 6).
#[must_use]
pub fn stop(session_id: &str, cwd: &str, stop_hook_active: bool) -> Value {
    let mut map = common(HookPoint::Stop, session_id, cwd);
    map.insert("stop_hook_active".to_string(), json!(stop_hook_active));
    Value::Object(map)
}

/// `PostCompact` (hooks.md §5.2). **No additional fields, and that is a ruling with a cost, not
/// an oversight.** claude-code's own `PreCompact` payload carries a trigger discriminator; here
/// it is underivable at the hook's own call site (`CompactionHooks::after` receives no trigger,
/// `crates/core/src/compaction.rs:1018-1029`) and one of its three values (`"manual"`) could
/// never occur anyway (the manual path runs on `NoHooks`, hooks.md §3.1 Gap 1) — so the field is
/// dropped rather than sent with a guessed value.
#[must_use]
pub fn post_compact(session_id: &str, cwd: &str) -> Value {
    Value::Object(common(HookPoint::PostCompact, session_id, cwd))
}

/// `Notification` (hooks.md §5.2): `message` — the approval summary.
#[must_use]
pub fn notification(session_id: &str, cwd: &str, message: &str) -> Value {
    let mut map = common(HookPoint::Notification, session_id, cwd);
    map.insert("message".to_string(), json!(message));
    Value::Object(map)
}

/// `ApprovalDecided` (hooks.md §5.2): `tool_name`, `decision` — already resolved to text by the
/// caller (this crate cannot name `hephaestus_events::ApprovalDecision`'s own variants without
/// depending on more than `events`' hook vocabulary, and the caller already has the typed value
/// in hand).
#[must_use]
pub fn approval_decided(session_id: &str, cwd: &str, tool_name: &str, decision: &str) -> Value {
    let mut map = common(HookPoint::ApprovalDecided, session_id, cwd);
    map.insert("tool_name".to_string(), json!(tool_name));
    map.insert("decision".to_string(), json!(decision));
    Value::Object(map)
}

/// `SessionEnd` (hooks.md §5.2): `reason`.
#[must_use]
pub fn session_end(session_id: &str, cwd: &str, reason: &str) -> Value {
    let mut map = common(HookPoint::SessionEnd, session_id, cwd);
    map.insert("reason".to_string(), json!(reason));
    Value::Object(map)
}

/// `SubagentStart` (hooks.md §5.2): `child_session_id`.
#[must_use]
pub fn subagent_start(session_id: &str, cwd: &str, child_session_id: &str) -> Value {
    let mut map = common(HookPoint::SubagentStart, session_id, cwd);
    map.insert("child_session_id".to_string(), json!(child_session_id));
    Value::Object(map)
}

/// `SubagentStop` (hooks.md §5.2): `child_session_id`, `outcome`.
#[must_use]
pub fn subagent_stop(session_id: &str, cwd: &str, child_session_id: &str, outcome: &str) -> Value {
    let mut map = common(HookPoint::SubagentStop, session_id, cwd);
    map.insert("child_session_id".to_string(), json!(child_session_id));
    map.insert("outcome".to_string(), json!(outcome));
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- each of the eleven payloads round-trips to the exact JSON object hooks.md §5.2
    // specifies, asserted as a whole serde_json::Value ----

    #[test]
    fn pre_tool_use_matches_the_exact_shape() {
        let input = json!({"command": "grep TODO src"});
        let value = pre_tool_use("s1", "/repo", "Bash", &input);
        assert_eq!(
            value,
            json!({
                "session_id": "s1",
                "cwd": "/repo",
                "hook_event_name": "PreToolUse",
                "tool_name": "Bash",
                "tool_input": {"command": "grep TODO src"},
            })
        );
    }

    #[test]
    fn post_tool_use_matches_the_exact_shape_and_uses_tool_response_not_tool_result() {
        let input = json!({"command": "grep TODO src"});
        let response = json!({"stdout": "TODO: fix\n"});
        let value = post_tool_use("s1", "/repo", "Bash", &input, &response);
        assert_eq!(
            value,
            json!({
                "session_id": "s1",
                "cwd": "/repo",
                "hook_event_name": "PostToolUse",
                "tool_name": "Bash",
                "tool_input": {"command": "grep TODO src"},
                "tool_response": {"stdout": "TODO: fix\n"},
            })
        );
        assert!(value.get("tool_result").is_none());
    }

    #[test]
    fn user_prompt_submit_duplicates_prompt_and_user_prompt() {
        let value = user_prompt_submit("s1", "/repo", "fix the bug");
        assert_eq!(
            value,
            json!({
                "session_id": "s1",
                "cwd": "/repo",
                "hook_event_name": "UserPromptSubmit",
                "prompt": "fix the bug",
                "user_prompt": "fix the bug",
            })
        );
    }

    #[test]
    fn session_start_create_matches_the_exact_shape() {
        let value = session_start("s1", "/repo", SessionStartSource::Create);
        assert_eq!(
            value,
            json!({
                "session_id": "s1",
                "cwd": "/repo",
                "hook_event_name": "SessionStart",
                "source": "create",
            })
        );
    }

    #[test]
    fn session_start_resume_matches_the_exact_shape() {
        let value = session_start("s1", "/repo", SessionStartSource::Resume);
        assert_eq!(value["source"], json!("resume"));
    }

    #[test]
    fn stop_matches_the_exact_shape() {
        let value = stop("s1", "/repo", true);
        assert_eq!(
            value,
            json!({
                "session_id": "s1",
                "cwd": "/repo",
                "hook_event_name": "Stop",
                "stop_hook_active": true,
            })
        );
    }

    #[test]
    fn post_compact_carries_no_additional_fields() {
        let value = post_compact("s1", "/repo");
        assert_eq!(
            value,
            json!({
                "session_id": "s1",
                "cwd": "/repo",
                "hook_event_name": "PostCompact",
            })
        );
    }

    #[test]
    fn notification_matches_the_exact_shape() {
        let value = notification("s1", "/repo", "bash wants to run `rm -rf /tmp/x`");
        assert_eq!(
            value,
            json!({
                "session_id": "s1",
                "cwd": "/repo",
                "hook_event_name": "Notification",
                "message": "bash wants to run `rm -rf /tmp/x`",
            })
        );
    }

    #[test]
    fn approval_decided_matches_the_exact_shape() {
        let value = approval_decided("s1", "/repo", "Bash", "allow");
        assert_eq!(
            value,
            json!({
                "session_id": "s1",
                "cwd": "/repo",
                "hook_event_name": "ApprovalDecided",
                "tool_name": "Bash",
                "decision": "allow",
            })
        );
    }

    #[test]
    fn session_end_matches_the_exact_shape() {
        let value = session_end("s1", "/repo", "client disconnected");
        assert_eq!(
            value,
            json!({
                "session_id": "s1",
                "cwd": "/repo",
                "hook_event_name": "SessionEnd",
                "reason": "client disconnected",
            })
        );
    }

    #[test]
    fn subagent_start_matches_the_exact_shape() {
        let value = subagent_start("s1", "/repo", "child-1");
        assert_eq!(
            value,
            json!({
                "session_id": "s1",
                "cwd": "/repo",
                "hook_event_name": "SubagentStart",
                "child_session_id": "child-1",
            })
        );
    }

    #[test]
    fn subagent_stop_matches_the_exact_shape() {
        let value = subagent_stop("s1", "/repo", "child-1", "completed");
        assert_eq!(
            value,
            json!({
                "session_id": "s1",
                "cwd": "/repo",
                "hook_event_name": "SubagentStop",
                "child_session_id": "child-1",
                "outcome": "completed",
            })
        );
    }

    // ---- transcript_path and permission_mode are never sent (hooks.md §5.2) ----

    #[test]
    fn transcript_path_and_permission_mode_are_never_sent() {
        let values = [
            pre_tool_use("s1", "/repo", "Bash", &json!({})),
            post_tool_use("s1", "/repo", "Bash", &json!({}), &json!({})),
            user_prompt_submit("s1", "/repo", "hi"),
            session_start("s1", "/repo", SessionStartSource::Create),
            stop("s1", "/repo", false),
            post_compact("s1", "/repo"),
            notification("s1", "/repo", "m"),
            approval_decided("s1", "/repo", "Bash", "allow"),
            session_end("s1", "/repo", "r"),
            subagent_start("s1", "/repo", "c"),
            subagent_stop("s1", "/repo", "c", "o"),
        ];
        for value in values {
            assert!(value.get("transcript_path").is_none(), "{value}");
            assert!(value.get("permission_mode").is_none(), "{value}");
        }
    }
}
