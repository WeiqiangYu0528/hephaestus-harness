//! Rendering: everything the REPL prints, as pure `String`-returning functions
//! (docs/design/cli-crate.md §5). Plain text; structure is carried by line prefixes instead of
//! colour (Global Constraint 6: no colour crate, no raw ANSI — `no_ansi_escapes_anywhere` below
//! is the standing guard).
//!
//! **`render_event`/`render_events` are deliberately NOT implemented in this task.** The
//! brief's signatures — `fn render_event(event: &Event) -> String`, `fn render_events(events:
//! &[Event]) -> String` — name `hephaestus_events::Event` directly as a parameter type. Every
//! other function below reaches the same events-crate vocabulary (`SurfaceKey`, `NodeBody`,
//! `AppendError`, `LogViolation`, ...) only through VALUES already typed by a `protocol`
//! struct/enum this crate can name (`ContextView`, `ErrorData`, ...), inspected structurally via
//! `serde_json` (see `capability_tag`, `error_data_kind`, `append_error_tag`, and friends) — the
//! same technique `connection.rs`'s tests already use (`approval_notification_line`) to build
//! fixtures without naming an events type. That workaround has no equivalent for a function
//! SIGNATURE: `Event` itself must be nameable at that point, which requires `hephaestus-events`
//! to be a direct dependency of `cli`. It is not one yet — Global Constraint 6 / `docs/plans/
//! cli-crate-plan.md` Task 5 §0 ("Step 0: `cli`
//! gains a direct dependency on `events`") is explicit that this is added "in this same change"
//! as the `ALLOWED` map edit, deliberately, in Task 5, not before. Implementing `render_event`/
//! `render_events` here would mean taking that dependency a task early. Flagged in the Task 4
//! report as a plan-brief conflict rather than resolved unilaterally in either direction.
#![allow(dead_code)]

use hephaestus_protocol::{
    Capabilities, Capability, ContextView, ErrorData, Notification, RepairAction, RpcError,
    SessionErrorKind, SessionSummary,
};

/// What the REPL sent — only printed with `wire on`.
pub const SENT: &str = ">> ";
/// What the server sent — only printed with `wire on`.
pub const RECV: &str = "<< ";
/// A server notification (`stream/event` or `approval/request`).
pub const NOTE: &str = "·· ";
/// An error.
pub const ERR: &str = "!! ";

/// The `→ <command>` suggestion marker (docs/design/cli-crate.md §5.3).
const ARROW: &str = "→ ";

/// Reads `c`'s own JSON representation as a bare string (`Capability` is a unit-only,
/// snake_case enum, so its default JSON shape already IS its tag: `"turn_execution"`, ...).
/// Structural, so a renamed variant can't silently drift from what this prints.
fn capability_tag(c: &Capability) -> String {
    serde_json::to_value(c)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "?".to_string())
}

/// Same technique as `capability_tag`, for `SessionErrorKind` (`"not_loaded"`, `"poisoned"`,
/// ...).
fn session_error_kind_tag(k: &SessionErrorKind) -> String {
    serde_json::to_value(k)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "?".to_string())
}

/// Reads `ErrorData`'s own `"kind"` tag out of its JSON representation. Structural rather than
/// a hand-duplicated string per variant, so a renamed variant can't drift from the wire.
fn error_data_kind(data: &ErrorData) -> String {
    serde_json::to_value(data)
        .ok()
        .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_string))
        .unwrap_or_else(|| "?".to_string())
}

/// Reads the nested `AppendError` variant tag (`ErrorData::AppendRejected { error, .. }`'s
/// `"error"` field is itself `#[serde(tag = "error", ...)]`-tagged) out of `data`'s JSON
/// representation — via `data` as a whole, not `error` alone, because `AppendError` is an
/// events-crate type this module cannot name as a standalone parameter (see the module doc
/// comment). Reading through `ErrorData`, which CAN be named, sidesteps that without needing
/// generics or a `serde` dependency. This is what makes `append_rejection_names_the_variant`
/// structural rather than a string search over a `Display`/message.
fn append_error_tag(data: &ErrorData) -> String {
    serde_json::to_value(data)
        .ok()
        .and_then(|v| {
            v.pointer("/error/error")
                .and_then(|t| t.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "?".to_string())
}

/// Formats a `SurfaceKey`'s JSON representation as `(turn,step)/lane/slot`, or `preamble`.
/// Inspects the JSON shape rather than matching `SurfaceKey`'s Rust variants directly — see the
/// module doc comment: `hephaestus_events` is not nameable here.
fn format_surface_key(key: &serde_json::Value) -> String {
    if let Some(s) = key.as_str() {
        return s.to_string();
    }
    let node = key.get("node");
    let turn = node
        .and_then(|n| n.pointer("/step/turn"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    let step = node
        .and_then(|n| n.pointer("/step/step"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    let lane = node
        .and_then(|n| n.get("lane"))
        .and_then(|v| v.as_str())
        .unwrap_or("?");
    let slot = node
        .and_then(|n| n.get("slot"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    format!("({turn},{step})/{lane}/{slot}")
}

/// Extracts the displayable text out of a `NodeBody`'s JSON representation: its content blocks'
/// text, joined; a `[N tool call(s)]` marker when the node declared calls; an `(error)` marker
/// when it is a failed tool result.
fn node_content_text(body: &serde_json::Value) -> String {
    let mut text = body
        .get("content")
        .and_then(|c| c.as_array())
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();

    if let Some(calls) = body.get("calls").and_then(|c| c.as_array())
        && !calls.is_empty()
    {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&format!("[{} tool call(s)]", calls.len()));
    }

    if body
        .get("is_error")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        text.push_str(" (error)");
    }

    text
}

/// Renders the current model-visible context (docs/design/cli-crate.md §5.2): the system
/// prompt and tool catalog, then every surviving node with its key, role, and `source` seq —
/// `source` is printed because `seq <n>` composes with it, resolving the node's provenance —
/// then a `replace_generation`/`nodes` footer. Legible even with no nodes at all.
pub fn render_context(view: &ContextView) -> String {
    let mut out = String::new();

    out.push_str("system  ");
    out.push_str(view.system_prompt.as_deref().unwrap_or("(none)"));
    out.push('\n');

    out.push_str("tools   ");
    if view.tools.is_empty() {
        out.push_str("(none)");
    } else {
        let names: Vec<&str> = view.tools.iter().map(|t| t.name.as_str()).collect();
        out.push_str(&names.join(", "));
    }
    out.push('\n');

    for node in &view.nodes {
        let key_json = serde_json::to_value(node.key).unwrap_or(serde_json::Value::Null);
        let body_json = serde_json::to_value(&node.body).unwrap_or(serde_json::Value::Null);
        let role = body_json
            .get("role")
            .and_then(|v| v.as_str())
            .unwrap_or("?");

        out.push('\n');
        out.push_str(&format!(
            "{}    {role}        seq {}\n",
            format_surface_key(&key_json),
            node.source.0,
        ));
        let text = node_content_text(&body_json);
        if !text.is_empty() {
            out.push_str("  ");
            out.push_str(&text);
            out.push('\n');
        }
    }

    out.push('\n');
    out.push_str(&format!(
        "replace_generation {}    nodes {}\n",
        view.replace_generation,
        view.nodes.len(),
    ));

    out
}

/// Renders a page of session summaries (`session/list`), one line each.
pub fn render_sessions(sessions: &[SessionSummary]) -> String {
    if sessions.is_empty() {
        return "(no sessions)\n".to_string();
    }

    let mut out = String::new();
    for s in sessions {
        out.push_str(&format!(
            "{}  cwd={}  model={}  next_seq={}",
            s.id.as_str(),
            s.cwd,
            s.model,
            s.next_seq.0,
        ));
        if let Some(turn) = s.last_turn {
            out.push_str(&format!("  last_turn={}", turn.0));
        }
        if s.closed {
            out.push_str("  closed");
        }
        out.push('\n');
    }
    out
}

/// Renders what crash recovery appended while reopening a session (docs/design/cli-crate.md
/// §8's `resume` example). Empty input renders as an empty string: nothing was repaired, so
/// there is nothing to report.
pub fn render_repairs(repairs: &[RepairAction]) -> String {
    if repairs.is_empty() {
        return String::new();
    }

    let mut out = "repaired:\n".to_string();
    for repair in repairs {
        match repair {
            RepairAction::SyntheticResult { call, seq } => {
                out.push_str(&format!(
                    "  synthetic_result   {}   seq {}\n",
                    call.as_str(),
                    seq.0,
                ));
            }
            RepairAction::UndispatchedCall {
                call,
                skip_seq,
                result_seq,
            } => {
                // Two appends (spec §4.1): both seqs are shown, or the operator can't see that
                // this repair cost two log entries, not one.
                out.push_str(&format!(
                    "  undispatched_call  {}   skip seq {}, result seq {}\n",
                    call.as_str(),
                    skip_seq.0,
                    result_seq.0,
                ));
            }
            RepairAction::TurnInterrupted { turn, seq } => {
                out.push_str(&format!(
                    "  turn_interrupted   turn {}   seq {}\n",
                    turn.0, seq.0,
                ));
            }
        }
    }
    out
}

/// Renders a pushed `stream/event` or `approval/request` notification, prefixed with `NOTE`.
pub fn render_notification(n: &Notification) -> String {
    match n {
        Notification::Event { session: _, event } => {
            format!("{NOTE}seq {}  {}\n", event.seq.0, event.kind())
        }
        Notification::ApprovalRequest {
            approval,
            session: _,
            request,
        } => {
            format!(
                "{NOTE}approval {}  {} (policy: {})\n",
                approval.0, request.summary, request.policy,
            )
        }
    }
}

/// Renders the `served`/`not yet` capability split advertised at `initialize` (docs/design/
/// cli-crate.md §8's connect banner).
pub fn render_capabilities(caps: &Capabilities) -> String {
    let served: Vec<String> = caps.served.iter().map(capability_tag).collect();
    let not_yet: Vec<String> = caps.not_yet_served.iter().map(capability_tag).collect();
    format!(
        "served:    {}\nnot yet:   {}\n",
        served.join(" "),
        not_yet.join(" "),
    )
}

/// Renders one `RpcError` (docs/design/cli-crate.md §5.3): code, kind, detail — and, where the
/// category implies a recovery, a `→ <command>` line. Exhaustive over `ErrorData`, no `_` arm:
/// a new variant is a compile error here until this function is taught about it.
///
/// `session` is the REPL's current session id, used to complete a `resume` suggestion; falls
/// back to the id embedded in the error itself (`ErrorData::Session`'s own `session` field) so
/// the suggestion is still correct even when the caller has none to offer.
pub fn render_error(err: &RpcError, session: Option<&str>) -> String {
    let Some(data) = &err.data else {
        // Envelope-level failure (parse/invalid-request/method-not-found/invalid-params): no
        // typed `ErrorData` to match on at all.
        return format!("{ERR}{} {}\n", err.code, err.message);
    };

    match data {
        // "others" (brief table): code + kind + message, nothing more implied.
        ErrorData::NotInitialized
        | ErrorData::BadFrame { .. }
        | ErrorData::VersionMismatch { .. }
        | ErrorData::Storage { .. }
        | ErrorData::Subscription { .. }
        | ErrorData::Approval { .. } => {
            format!(
                "{ERR}{} {}\n   {}\n",
                err.code,
                error_data_kind(data),
                err.message,
            )
        }
        ErrorData::NotYetServed { capability } => format!(
            "{ERR}{} {}\n   capability: {}\n   this build has no agent loop yet\n",
            err.code,
            error_data_kind(data),
            capability_tag(capability),
        ),
        ErrorData::UnknownSeq { seqs, .. } => {
            let missing = seqs
                .iter()
                .map(|s| s.0.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "{ERR}{} {}\n   missing: {missing}\n",
                err.code,
                error_data_kind(data),
            )
        }
        ErrorData::AppendRejected { error, .. } => format!(
            "{ERR}{} {}\n   {}\n   {error}\n",
            err.code,
            error_data_kind(data),
            append_error_tag(data),
        ),
        ErrorData::RecoveryFailed { violations, .. } => {
            let mut out = format!("{ERR}{} {}\n", err.code, error_data_kind(data));
            for violation in violations {
                out.push_str(&format!("   {violation}\n"));
            }
            out
        }
        ErrorData::Session {
            session: err_session,
            state,
        } => {
            let mut out = format!(
                "{ERR}{} session/{}\n   {}\n",
                err.code,
                session_error_kind_tag(state),
                err.message,
            );
            // NEGATIVE RULE: `Unknown` never suggests `resume` — `resume` runs crash recovery,
            // and offering it for a session that does not exist on disk invites a client to
            // mutate a log it only meant to read (server spec §5.3).
            if matches!(
                state,
                SessionErrorKind::NotLoaded | SessionErrorKind::Poisoned
            ) {
                let id = session.unwrap_or_else(|| err_session.as_str());
                out.push_str(&format!("   {ARROW}resume {id}\n"));
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- Fixture builders -------------------------------------------------------------
    //
    // `cli` depends on `protocol` alone at this task (Global Constraint 6; `hephaestus-events`
    // is added in Task 5) — every fixture below is hand-written JSON deserialized into a type
    // `protocol` itself defines (`ContextView`, `RpcError`, `SessionSummary`, `RepairAction`,
    // `Notification`), the same technique `connection.rs`'s `approval_notification_line`
    // already uses, so no events-crate type ever has to be named in this module.

    fn context_two_nodes() -> ContextView {
        serde_json::from_str(
            r#"{
                "system_prompt": "you are a helpful agent",
                "tools": [],
                "nodes": [
                    {
                        "key": {"node": {"step": {"turn": 0, "step": 0}, "lane": "prelude", "slot": 0}},
                        "source": 4,
                        "shadowed": false,
                        "body": {"role": "user", "content": [{"type": "text", "text": "fix the failing test"}]}
                    },
                    {
                        "key": {"node": {"step": {"turn": 0, "step": 0}, "lane": "assistant", "slot": 0}},
                        "source": 9,
                        "shadowed": false,
                        "body": {"role": "assistant", "content": [{"type": "text", "text": "on it"}], "calls": []}
                    }
                ],
                "replace_generation": 0
            }"#,
        )
        .unwrap()
    }

    fn context_empty() -> ContextView {
        serde_json::from_str(
            r#"{"system_prompt": null, "tools": [], "nodes": [], "replace_generation": 0}"#,
        )
        .unwrap()
    }

    fn error_json(json: &str) -> RpcError {
        serde_json::from_str(json).unwrap()
    }

    fn not_loaded_error() -> RpcError {
        error_json(
            r#"{"code": -32001, "message": "session s1 exists on disk but is not resident",
                 "data": {"kind": "session", "session": "s1", "state": "not_loaded"}}"#,
        )
    }

    fn unknown_session_error() -> RpcError {
        error_json(
            r#"{"code": -32001, "message": "session s1: Unknown",
                 "data": {"kind": "session", "session": "s1", "state": "unknown"}}"#,
        )
    }

    fn poisoned_error() -> RpcError {
        error_json(
            r#"{"code": -32001,
                 "message": "session poisoned: underlying rusqlite error: no such table: sessions",
                 "data": {"kind": "session", "session": "s1", "state": "poisoned"}}"#,
        )
    }

    fn append_rejected_error() -> RpcError {
        error_json(
            r#"{"code": -32003, "message": "append rejected: preamble already present",
                 "data": {"kind": "append_rejected", "session": "s1",
                          "error": {"error": "preamble_already_present"}}}"#,
        )
    }

    /// One value of every `ErrorData` variant, as `RpcError` JSON — mirrors
    /// `protocol::error::tests::all_error_data`, hand-written because `cli` cannot construct
    /// `ErrorData` values natively at this task (Global Constraint 6).
    fn all_error_data_variants() -> Vec<RpcError> {
        vec![
            error_json(r#"{"code": -32600, "message": "m", "data": {"kind": "not_initialized"}}"#),
            error_json(
                r#"{"code": -32600, "message": "m", "data": {"kind": "bad_frame", "detail": "bad frame"}}"#,
            ),
            error_json(
                r#"{"code": -32000, "message": "m",
                     "data": {"kind": "not_yet_served", "capability": "turn_execution"}}"#,
            ),
            unknown_session_error(),
            error_json(
                r#"{"code": -32002, "message": "m",
                     "data": {"kind": "version_mismatch", "which": "protocol", "found": 1, "expected": 0}}"#,
            ),
            append_rejected_error(),
            error_json(
                r#"{"code": -32004, "message": "m",
                     "data": {"kind": "recovery_failed", "session": "s1",
                              "violations": [{"violation": "missing_preamble"}]}}"#,
            ),
            error_json(
                r#"{"code": -32005, "message": "m",
                     "data": {"kind": "storage", "detail": "disk full", "io_kind": null}}"#,
            ),
            error_json(
                r#"{"code": -32006, "message": "m", "data": {"kind": "subscription", "session": "s1"}}"#,
            ),
            error_json(
                r#"{"code": -32007, "message": "m", "data": {"kind": "approval", "approval": 1}}"#,
            ),
            error_json(
                r#"{"code": -32008, "message": "m",
                     "data": {"kind": "unknown_seq", "session": "s1", "seqs": [3, 7]}}"#,
            ),
        ]
    }

    fn session_summary() -> SessionSummary {
        serde_json::from_str(
            r#"{"id": "s1", "cwd": "/tmp/proj", "model": "claude", "created_at": 0,
                 "updated_at": 1, "next_seq": 2, "closed": false, "parent": null,
                 "forked_from": null, "last_turn": 1, "last_step": {"turn": 1, "step": 0}}"#,
        )
        .unwrap()
    }

    fn repair_actions() -> Vec<RepairAction> {
        serde_json::from_str(
            r#"[{"repair": "synthetic_result", "call": "t1", "seq": 3},
                {"repair": "undispatched_call", "call": "t2", "skip_seq": 4, "result_seq": 5}]"#,
        )
        .unwrap()
    }

    fn event_notification() -> Notification {
        serde_json::from_str(
            r#"{"method": "stream/event", "params": {"session": "s1", "event": {
                    "seq": 4, "session": "s1", "at": 0,
                    "body": {"surface": {"type": "user_message",
                        "step": {"turn": 0, "step": 0}, "slot": 0, "origin": "human",
                        "content": [{"type": "text", "text": "fix the failing test"}]}}
                }}}"#,
        )
        .unwrap()
    }

    fn approval_notification() -> Notification {
        serde_json::from_str(
            r#"{"method": "approval/request", "params": {"approval": 1, "session": "s1",
                 "request": {"call": "t1", "summary": "do a thing", "policy": "policy-x"}}}"#,
        )
        .unwrap()
    }

    // --- Tests --------------------------------------------------------------------------

    #[test]
    fn context_renders_key_role_and_source() {
        let out = render_context(&context_two_nodes());
        assert!(out.contains("(0,0)/prelude/0"), "{out}");
        assert!(out.contains("(0,0)/assistant/0"), "{out}");
        assert!(out.contains("user"), "{out}");
        assert!(out.contains("assistant"), "{out}");
        assert!(out.contains("seq 4"), "{out}");
        assert!(out.contains("seq 9"), "{out}");
    }

    #[test]
    fn empty_context_is_legible() {
        let out = render_context(&context_empty());
        assert!(!out.is_empty());
        assert!(out.contains("system"), "{out}");
        assert!(out.contains("tools"), "{out}");
        assert!(out.contains("nodes 0"), "{out}");
    }

    #[test]
    fn not_loaded_suggests_resume() {
        let out = render_error(&not_loaded_error(), None);
        assert!(out.contains("→ resume"), "{out}");
        assert!(out.contains("s1"), "{out}");
    }

    #[test]
    fn unknown_session_does_not_suggest_resume() {
        let out = render_error(&unknown_session_error(), None);
        assert!(!out.contains("resume"), "{out}");
        assert!(!out.contains('→'), "{out}");
    }

    #[test]
    fn append_rejection_names_the_variant() {
        let out = render_error(&append_rejected_error(), None);
        assert!(out.contains("preamble_already_present"), "{out}");
    }

    #[test]
    fn every_error_data_variant_renders() {
        for err in all_error_data_variants() {
            let out = render_error(&err, None);
            assert!(!out.is_empty(), "{err:?}");
            assert!(
                out.contains(&err.code.to_string()),
                "{out} missing code {}",
                err.code
            );
        }
    }

    #[test]
    fn poisoned_shows_the_cause() {
        let out = render_error(&poisoned_error(), None);
        assert!(
            out.contains("underlying rusqlite error: no such table: sessions"),
            "{out}"
        );
        assert!(out.contains("→ resume"), "{out}");
    }

    #[test]
    fn notifications_use_the_note_prefix() {
        assert!(render_notification(&approval_notification()).starts_with(NOTE));
        assert!(render_notification(&event_notification()).starts_with(NOTE));
    }

    #[test]
    fn event_notification_shows_seq_and_kind() {
        let out = render_notification(&event_notification());
        assert!(out.contains("seq 4"), "{out}");
        assert!(out.contains("user_message"), "{out}");
    }

    #[test]
    fn repairs_render_both_variants() {
        let out = render_repairs(&repair_actions());
        assert!(out.contains("synthetic_result"), "{out}");
        assert!(out.contains("undispatched_call"), "{out}");
        // Two appends: both seqs must be visible for `UndispatchedCall`.
        assert!(out.contains("skip seq 4"), "{out}");
        assert!(out.contains("result seq 5"), "{out}");
    }

    #[test]
    fn empty_repairs_render_nothing() {
        assert_eq!(render_repairs(&[]), "");
    }

    #[test]
    fn sessions_render_is_legible() {
        let out = render_sessions(std::slice::from_ref(&session_summary()));
        assert!(out.contains("s1"), "{out}");
        assert!(out.contains("last_turn=1"), "{out}");
        assert!(!render_sessions(&[]).is_empty());
    }

    #[test]
    fn capabilities_render_served_and_not_yet() {
        let out = render_capabilities(&Capabilities::v1_without_loop());
        assert!(out.contains("sessions"), "{out}");
        assert!(out.contains("turn_execution"), "{out}");
    }

    #[test]
    fn no_ansi_escapes_anywhere() {
        let mut samples = vec![
            render_context(&context_two_nodes()),
            render_context(&context_empty()),
            render_sessions(std::slice::from_ref(&session_summary())),
            render_sessions(&[]),
            render_repairs(&repair_actions()),
            render_notification(&event_notification()),
            render_notification(&approval_notification()),
            render_capabilities(&Capabilities::v1_without_loop()),
        ];
        for err in all_error_data_variants() {
            samples.push(render_error(&err, Some("s1")));
        }
        samples.push(render_error(&poisoned_error(), None));

        for sample in samples {
            assert!(!sample.contains('\x1b'), "ANSI escape found in: {sample:?}");
        }
    }
}
