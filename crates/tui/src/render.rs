//! Event rendering — every `SurfaceEvent` variant named (plan Task 5).
//!
//! The REPL's `cli::render` established the vocabulary — one visual shape per event kind,
//! `seq` always visible, provenance walkable — and this module keeps the vocabulary while
//! replacing the medium: prefix-tagged plain `String`s become ratatui [`Line`]s with styles
//! (spec §6). Conceptual reuse, not code reuse: a `String` renderer and a widget renderer
//! that had to agree would be the two-definitions hazard the workspace keeps designing out,
//! so nothing here imports from `cli`.
//!
//! Colour is deliberate here where the REPL refused it: the REPL's no-colour rule was a
//! cli-crate constraint (its structure is carried by greppable line prefixes); the TUI's
//! structure is carried by [`Style`] instead (spec §6). One deliberate palette, no theme
//! system (spec §5.5).
//!
//! **No wildcard arm on `SurfaceEvent`** (spec §6, workspace invariant): every function
//! below that looks at a `SurfaceEvent` matches all five variants by name, so a sixth
//! variant upstream breaks this crate's compile — the closed surface doing its job at the
//! far end of the wire. The census test pins the count against `SurfaceEvent::VARIANTS`.
//! Journal events render one line via [`JournalEvent::kind`], itself an exhaustive
//! no-wildcard match in `hephaestus-events` — spec §6's "every journal event kind" is
//! discharged there, where a new journal variant already fails to compile.

use hephaestus_events::{
    AppendError, ContentBlock, ErrorClass, Event, EventBody, JournalEvent, Lane, NodeBody, Seq,
    SessionId, Shadow, ShadowCause, ShadowOp, ShadowReplacement, StepId, StopReason, SurfaceEvent,
    SurfaceKey, SyntheticReason, ToolOutcome, TurnEndReason, TurnId, UserOrigin,
};
use hephaestus_protocol::{
    Capability, ContextView, ErrorData, RepairAction, RpcError, SessionErrorKind,
};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::chat::{ChatItem, ToolCard, ToolCardState};

/// The spinner frame set for the turn-running state (spec §5.4). The braille "dots" cycle —
/// the de-facto terminal spinner (cli-spinners' `dots`) — whose fourth frame `⠸` is the one
/// spec §8's worked example depicts in the status bar. `status_line` indexes it modulo the
/// length, so any frame counter is safe.
pub const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Turn state as the status bar renders it (spec §5.4): `Idle`, or `Running` with the turn
/// ordinal, elapsed seconds, and the current spinner frame counter.
///
/// Defined here, as plain data, so this module depends on no `app` types — Task 4's `App` is
/// written concurrently and converts its own state into this at draw time (plan Task 5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnStatus {
    /// No turn is running.
    Idle,
    /// A `turn/submit` is outstanding: the server is synchronously running this turn and the
    /// events will arrive as one burst when it completes (spec §4).
    Running {
        /// The turn ordinal, as reported by the server (the TUI never mints one — Global
        /// Constraint 3).
        turn: TurnId,
        /// Whole seconds since the submit was sent.
        elapsed_secs: u64,
        /// A monotonically advancing frame counter (one step per `Tick`); rendered as
        /// `SPINNER_FRAMES[spinner_frame % SPINNER_FRAMES.len()]`.
        spinner_frame: usize,
    },
}

// ---------------------------------------------------------------------------------------
// The palette — one deliberate set of styles, no theme system (spec §5.5). Roles are told
// apart by colour, the medium the REPL refused and the TUI is allowed (spec §6).
// ---------------------------------------------------------------------------------------

/// The dim style for structural chrome: `seq` numbers, journal lines, labels.
fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

/// Per-role colour for a surface kind's header tag. All five variants named — no wildcard
/// (spec §6).
fn surface_style(surface: &SurfaceEvent) -> Style {
    match surface {
        SurfaceEvent::Preamble(_) => Style::new().fg(Color::Magenta),
        SurfaceEvent::UserMessage(_) => Style::new().fg(Color::Cyan),
        SurfaceEvent::AssistantMessage(_) => Style::new().fg(Color::Green),
        SurfaceEvent::ToolResult(_) => Style::new().fg(Color::Yellow),
        SurfaceEvent::Shadow(_) => Style::new().fg(Color::DarkGray),
    }
}

/// The style for error headers and detail lines.
fn error_style() -> Style {
    Style::new().fg(Color::Red)
}

/// The style for `→ …` recovery hints (cli spec §5.3's suggestion marker, kept verbatim).
fn hint_style() -> Style {
    Style::new().fg(Color::Yellow)
}

// ---------------------------------------------------------------------------------------
// Tag helpers — exhaustive matches off the typed enums, mirroring cli::render's discipline:
// the tag comes from the type, never from inspecting serialized JSON, and a new variant is a
// compile error here rather than a silent "?".
// ---------------------------------------------------------------------------------------

/// `StepId` as `(turn,step)` — the coordinate form used throughout (cli spec §8).
fn format_step(step: StepId) -> String {
    format!("({},{})", step.turn.0, step.step)
}

/// `SurfaceKey` as `(turn,step)/lane/slot`, or `preamble`.
fn format_surface_key(key: SurfaceKey) -> String {
    match key {
        SurfaceKey::Preamble => "preamble".to_string(),
        SurfaceKey::Node { step, lane, slot } => {
            format!("{}/{}/{}", format_step(step), lane_tag(lane), slot)
        }
    }
}

/// `Lane`'s wire tag.
fn lane_tag(lane: Lane) -> &'static str {
    match lane {
        Lane::Prelude => "prelude",
        Lane::Assistant => "assistant",
        Lane::Results => "results",
    }
}

/// `NodeBody`'s role tag.
fn node_role(body: &NodeBody) -> &'static str {
    match body {
        NodeBody::User { .. } => "user",
        NodeBody::Assistant { .. } => "assistant",
        NodeBody::ToolResult { .. } => "tool_result",
    }
}

/// `UserOrigin`'s wire tag.
fn user_origin_tag(origin: UserOrigin) -> &'static str {
    match origin {
        UserOrigin::Human => "human",
        UserOrigin::Steer => "steer",
        UserOrigin::FollowUp => "follow_up",
        UserOrigin::ProjectInstructions => "project_instructions",
        UserOrigin::Synthetic => "synthetic",
    }
}

/// `StopReason`'s wire tag.
fn stop_reason_tag(reason: StopReason) -> &'static str {
    match reason {
        StopReason::EndTurn => "end_turn",
        StopReason::ToolUse => "tool_use",
        StopReason::MaxTokens => "max_tokens",
        StopReason::StopSequence => "stop_sequence",
        StopReason::Refusal => "refusal",
        StopReason::Aborted => "aborted",
        StopReason::Error => "error",
    }
}

/// `TurnEndReason`'s wire tag. Public because `Response::TurnSubmitted { reason }` is
/// destructured by the app layer (spec §5.2: a turn that ended by anything other than
/// completion says so) and this is the one vocabulary for saying it.
pub fn turn_end_reason_tag(reason: TurnEndReason) -> &'static str {
    match reason {
        TurnEndReason::Completed => "completed",
        TurnEndReason::Aborted => "aborted",
        TurnEndReason::Error => "error",
        TurnEndReason::MaxSteps => "max_steps",
        TurnEndReason::Interrupted => "interrupted",
    }
}

/// `ErrorClass`'s wire tag.
fn error_class_tag(class: ErrorClass) -> &'static str {
    match class {
        ErrorClass::RateLimit => "rate_limit",
        ErrorClass::Overloaded => "overloaded",
        ErrorClass::Timeout => "timeout",
        ErrorClass::Transport => "transport",
        ErrorClass::Auth => "auth",
        ErrorClass::ContextOverflow => "context_overflow",
        ErrorClass::ProviderRefusal => "provider_refusal",
        ErrorClass::InvalidRequest => "invalid_request",
        ErrorClass::ToolFailure => "tool_failure",
        ErrorClass::SandboxDenied => "sandbox_denied",
        ErrorClass::ApprovalDenied => "approval_denied",
        ErrorClass::Internal => "internal",
    }
}

/// `SyntheticReason`'s wire tag.
fn synthetic_reason_tag(reason: SyntheticReason) -> &'static str {
    match reason {
        SyntheticReason::SteeredAway => "steered_away",
        SyntheticReason::Aborted => "aborted",
        SyntheticReason::Denied => "denied",
        SyntheticReason::ApprovalTimeout => "approval_timeout",
        SyntheticReason::TruncatedBatch => "truncated_batch",
    }
}

/// `ShadowCause`'s wire tag.
fn shadow_cause_tag(cause: &ShadowCause) -> &'static str {
    match cause {
        ShadowCause::Pruning { .. } => "pruning",
        ShadowCause::Summary { .. } => "summary",
        ShadowCause::OversizedOutput { .. } => "oversized_output",
    }
}

/// `Capability`'s wire tag. Public for the same reason as [`turn_end_reason_tag`]: the
/// status bar (here) and `/help` (Task 8) must name capabilities in one vocabulary.
pub fn capability_tag(capability: Capability) -> &'static str {
    match capability {
        Capability::Sessions => "sessions",
        Capability::Append => "append",
        Capability::EventStream => "event_stream",
        Capability::Projection => "projection",
        Capability::Export => "export",
        Capability::TurnExecution => "turn_execution",
        Capability::Steering => "steering",
        Capability::Approvals => "approvals",
        Capability::Compaction => "compaction",
    }
}

/// `SessionErrorKind`'s wire tag.
fn session_error_kind_tag(kind: SessionErrorKind) -> &'static str {
    match kind {
        SessionErrorKind::Unknown => "unknown",
        SessionErrorKind::Exists => "exists",
        SessionErrorKind::Closed => "closed",
        SessionErrorKind::Poisoned => "poisoned",
        SessionErrorKind::NotLoaded => "not_loaded",
    }
}

/// `AppendError`'s wire tag — exhaustive, no `_` arm, same discipline as `cli::render`.
fn append_error_tag(error: &AppendError) -> &'static str {
    match error {
        AppendError::PreambleAlreadyPresent => "preamble_already_present",
        AppendError::PreambleMissing => "preamble_missing",
        AppendError::KeyOccupied { .. } => "key_occupied",
        AppendError::UnknownCall { .. } => "unknown_call",
        AppendError::DuplicateResult { .. } => "duplicate_result",
        AppendError::ResultCoordinateMismatch { .. } => "result_coordinate_mismatch",
        AppendError::SlotNotDense { .. } => "slot_not_dense",
        AppendError::ShadowTargetMissing { .. } => "shadow_target_missing",
        AppendError::PreambleUnshadowable => "preamble_unshadowable",
        AppendError::AlreadySuperseded { .. } => "already_superseded",
        AppendError::RangeAlreadyShadowed { .. } => "range_already_shadowed",
        AppendError::AppendIntoShadowedRange { .. } => "append_into_shadowed_range",
        AppendError::ReplaceAcrossOpenCall { .. } => "replace_across_open_call",
        AppendError::ReplacementRoleMismatch { .. } => "replacement_role_mismatch",
        AppendError::SeqOutOfOrder { .. } => "seq_out_of_order",
        AppendError::WrongSession => "wrong_session",
    }
}

// ---------------------------------------------------------------------------------------
// Content helpers
// ---------------------------------------------------------------------------------------

/// Joins content blocks into one line of text, prefixing thinking blocks.
fn content_text(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .map(|b| match b {
            ContentBlock::Text { text } => text.clone(),
            ContentBlock::Thinking { text, .. } => format!("(thinking) {text}"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Content blocks as `[<tag> "<text>", …]` — cli spec §8's `content:` shape; `{:?}` supplies
/// the quoting/escaping.
fn format_content_blocks(blocks: &[ContentBlock]) -> String {
    let parts: Vec<String> = blocks
        .iter()
        .map(|b| match b {
            ContentBlock::Text { text } => format!("text {text:?}"),
            ContentBlock::Thinking { text, .. } => format!("thinking {text:?}"),
        })
        .collect();
    format!("[{}]", parts.join(", "))
}

/// The displayable text for one context node: its content, a `[N tool call(s)]` marker for
/// assistants, an `(error)` marker on a failed tool result.
fn node_text(body: &NodeBody) -> String {
    match body {
        NodeBody::User { content } => content_text(content),
        NodeBody::Assistant { content, calls } => {
            let mut text = content_text(content);
            if !calls.is_empty() {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(&format!("[{} tool call(s)]", calls.len()));
            }
            text
        }
        NodeBody::ToolResult {
            content, is_error, ..
        } => {
            let mut text = content_text(content);
            if *is_error {
                text.push_str(" (error)");
            }
            text
        }
    }
}

// ---------------------------------------------------------------------------------------
// Surface events
// ---------------------------------------------------------------------------------------

/// A tool result's outcome as a header fact: `ok`, `failed <class>`, `synthetic <reason>`.
fn tool_outcome_fact(outcome: &ToolOutcome) -> String {
    match outcome {
        ToolOutcome::Ok { .. } => "ok".to_string(),
        ToolOutcome::Failed { class, .. } => format!("failed {}", error_class_tag(*class)),
        ToolOutcome::Synthetic { reason, .. } => {
            format!("synthetic {}", synthetic_reason_tag(*reason))
        }
    }
}

/// A `Shadow`'s header facts: which op, over what, and why. The transcript renders the log,
/// not the projection (spec §6): this line *describes* the shadowing — it never reaches back
/// into an earlier block.
fn shadow_facts(shadow: &Shadow) -> String {
    let op = match &shadow.op {
        ShadowOp::Replace { range } => format!(
            "op replace  range {}..{}",
            format_step(range.first_step()),
            format_step(range.last_step()),
        ),
        ShadowOp::Supersede { target } => {
            format!("op supersede  target {}", format_surface_key(*target))
        }
    };
    format!("{op}  cause {}", shadow_cause_tag(&shadow.cause))
}

/// The key facts on a surface event's header line, after `seq <n>  surface/<kind>` —
/// coordinates and attribution, not content (cli spec §8's shape, kept as vocabulary).
/// All five variants named — no wildcard (spec §6).
fn surface_facts(surface: &SurfaceEvent) -> String {
    match surface {
        SurfaceEvent::Preamble(p) => format!("tools {}", p.tools.len()),
        SurfaceEvent::UserMessage(m) => format!(
            "step {} slot {}  origin {}",
            format_step(m.step),
            m.slot,
            user_origin_tag(m.origin),
        ),
        SurfaceEvent::AssistantMessage(m) => format!(
            "step {}  stop_reason {}  calls {}",
            format_step(m.step),
            stop_reason_tag(m.stop_reason),
            m.calls.len(),
        ),
        SurfaceEvent::ToolResult(r) => format!(
            "step {} slot {}  call {}  {}",
            format_step(r.step),
            r.slot,
            r.call.as_str(),
            tool_outcome_fact(&r.outcome),
        ),
        SurfaceEvent::Shadow(s) => shadow_facts(s),
    }
}

/// A surface event's body line — the content it put in front of the model, or the message a
/// failed/synthetic tool result carries instead. All five variants named — no wildcard
/// (spec §6).
fn surface_body(surface: &SurfaceEvent) -> Span<'static> {
    match surface {
        SurfaceEvent::Preamble(p) => Span::raw(format!("system_prompt: {:?}", p.system_prompt.0)),
        SurfaceEvent::UserMessage(m) => {
            Span::raw(format!("content: {}", format_content_blocks(&m.content)))
        }
        SurfaceEvent::AssistantMessage(m) => {
            Span::raw(format!("content: {}", format_content_blocks(&m.content)))
        }
        SurfaceEvent::ToolResult(r) => match &r.outcome {
            ToolOutcome::Ok { content } => {
                Span::raw(format!("content: {}", format_content_blocks(content)))
            }
            ToolOutcome::Failed { message, .. } => {
                Span::styled(format!("error: {message:?}"), error_style())
            }
            ToolOutcome::Synthetic { message, .. } => {
                Span::styled(format!("synthetic: {message:?}"), dim())
            }
        },
        SurfaceEvent::Shadow(s) => match &s.replacement {
            ShadowReplacement::User { content } | ShadowReplacement::ToolResult { content } => {
                Span::styled(
                    format!("content: {}", format_content_blocks(content)),
                    dim(),
                )
            }
        },
    }
}

/// Renders one surface event: a header line — `seq <n>  surface/<kind>  <facts>`, the kind
/// tag carrying the role colour — plus an indented body line with its content. The shape is
/// `cli::render::render_event`'s, re-expressed as styled [`Line`]s (spec §6: conceptual
/// reuse, not code reuse).
pub fn render_surface_event(seq: Seq, surface: &SurfaceEvent) -> Vec<Line<'static>> {
    let header = Line::from(vec![
        Span::styled(format!("seq {}  ", seq.0), dim()),
        Span::styled(
            format!("surface/{}", surface.kind()),
            surface_style(surface).add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("  {}", surface_facts(surface))),
    ]);
    let body = Line::from(vec![Span::raw("  "), surface_body(surface)]);
    vec![header, body]
}

/// Renders one journal event as a single dim line: `seq <n>  journal/<kind>` — the
/// one-line form `cli::render` uses, because a journal event's provenance is never what the
/// `/seq` walk needs (cli spec §5.2). Kind exhaustiveness is [`JournalEvent::kind`]'s — an
/// exhaustive, no-wildcard match in `hephaestus-events`, so spec §6's "every journal event
/// kind" holds without this crate repeating the 28-arm match: a new journal variant breaks
/// the events crate's compile before it could ever reach here unnamed.
pub fn render_journal_event(seq: Seq, journal: &JournalEvent) -> Vec<Line<'static>> {
    vec![Line::from(vec![
        Span::styled(format!("seq {}  ", seq.0), dim()),
        Span::styled(format!("journal/{}", journal.kind()), dim()),
    ])]
}

/// Renders one event envelope: seq plus its surface or journal body. The `EventBody` match
/// is exhaustive (two variants), and the surface path is the five-armed no-wildcard match of
/// [`render_surface_event`] (spec §6).
pub fn render_event(event: &Event) -> Vec<Line<'static>> {
    match &event.body {
        EventBody::Surface(surface) => render_surface_event(event.seq, surface),
        EventBody::Journal(journal) => render_journal_event(event.seq, journal),
    }
}

// ---------------------------------------------------------------------------------------
// ContextView
// ---------------------------------------------------------------------------------------

/// Renders the model-visible context (`/context`, spec §5.3) as transcript-block lines:
/// the system prompt and tool catalog, then every node with its key, role, and `source` seq
/// (`source` composes with `/seq <n>` — the provenance walk of cli spec §5.2), then a
/// `replace_generation`/`nodes` footer. Legible even with no nodes at all.
pub fn render_context(view: &ContextView) -> Vec<Line<'static>> {
    let mut lines = Vec::new();

    lines.push(Line::from(vec![
        Span::styled("system  ", dim()),
        Span::raw(
            view.system_prompt
                .clone()
                .unwrap_or_else(|| "(none)".to_string()),
        ),
    ]));

    let tools = if view.tools.is_empty() {
        "(none)".to_string()
    } else {
        view.tools
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    lines.push(Line::from(vec![
        Span::styled("tools   ", dim()),
        Span::raw(tools),
    ]));

    for node in &view.nodes {
        lines.push(Line::default());
        let mut header = vec![
            Span::raw(format!("{}    ", format_surface_key(node.key))),
            Span::styled(
                node_role(&node.body).to_string(),
                Style::new().fg(Color::Cyan),
            ),
            Span::styled(format!("        seq {}", node.source.0), dim()),
        ];
        if node.shadowed {
            // The projection says this node no longer reaches the model; the TUI says so
            // rather than silently rendering it like a live one (the honesty instinct of
            // spec §4, applied to a node).
            header.push(Span::styled("  shadowed", dim()));
        }
        lines.push(Line::from(header));
        let text = node_text(&node.body);
        if !text.is_empty() {
            lines.push(Line::from(format!("  {text}")));
        }
    }

    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        format!(
            "replace_generation {}    nodes {}",
            view.replace_generation,
            view.nodes.len(),
        ),
        dim(),
    )));

    lines
}

// ---------------------------------------------------------------------------------------
// Repairs
// ---------------------------------------------------------------------------------------

/// Renders what crash recovery appended while reopening a session (spec §5.1: a resumed
/// session announces its repair, it does not hide it — same content as cli spec §8's
/// `repaired:` lines). Empty input renders no lines: nothing was repaired, nothing to say.
pub fn render_repairs(repairs: &[RepairAction]) -> Vec<Line<'static>> {
    if repairs.is_empty() {
        return Vec::new();
    }

    let mut lines = vec![Line::from(Span::styled("repaired:", hint_style()))];
    for repair in repairs {
        let text = match repair {
            RepairAction::SyntheticResult { call, seq } => {
                format!("  synthetic_result   {}   seq {}", call.as_str(), seq.0)
            }
            RepairAction::UndispatchedCall {
                call,
                skip_seq,
                result_seq,
            } => {
                // Two appends (cli spec §8): both seqs are shown, or the operator can't see
                // that this repair cost two log entries, not one.
                format!(
                    "  undispatched_call  {}   skip seq {}, result seq {}",
                    call.as_str(),
                    skip_seq.0,
                    result_seq.0,
                )
            }
            RepairAction::TurnInterrupted { turn, seq } => {
                format!("  turn_interrupted   turn {}   seq {}", turn.0, seq.0)
            }
        };
        lines.push(Line::from(text));
    }
    lines
}

// ---------------------------------------------------------------------------------------
// RpcError
// ---------------------------------------------------------------------------------------

/// Renders one `RpcError` keeping cli spec §5.3's shape and recovery-hint behaviour:
/// code + kind + detail, and — where the category implies a recovery — a `→ resume <id>`
/// hint. Exhaustive over `ErrorData`, no `_` arm.
///
/// `current_session` is where the client happens to be sitting, not necessarily what the
/// error is about: the hint always names the id embedded in the error itself
/// (`ErrorData::Session`'s own `session` field). `current_session`'s one job is
/// suppression: when it equals the error's own session AND the state is `NotLoaded`, the
/// hint is dropped — the only way to be *on* a `NotLoaded` session is a resume of it having
/// just failed with this very error, and advising a retry of the command that just failed
/// helps nobody. `Poisoned` is deliberately NOT suppressed (a session can be poisoned out
/// from under a client already sitting on it, and resume is the documented recovery), and
/// `Unknown` NEVER hints resume — resume runs crash recovery, and offering it for a session
/// that does not exist invites a client to mutate a log it only meant to read (all three
/// rules from cli spec §5.3, carried unchanged).
pub fn render_error(error: &RpcError, current_session: Option<&str>) -> Vec<Line<'static>> {
    /// The red header line: `error <code> <kind>`.
    fn header(code: i32, kind: &str) -> Line<'static> {
        Line::from(Span::styled(
            format!("error {code} {kind}"),
            error_style().add_modifier(Modifier::BOLD),
        ))
    }
    /// An indented plain detail line.
    fn detail(text: String) -> Line<'static> {
        Line::from(format!("  {text}"))
    }

    let Some(data) = &error.data else {
        // Envelope-level failure (parse/invalid-request/method-not-found/invalid-params):
        // no typed `ErrorData` to match on at all.
        return vec![Line::from(Span::styled(
            format!("error {} {}", error.code, error.message),
            error_style().add_modifier(Modifier::BOLD),
        ))];
    };

    match data {
        // The brief table: code + kind + message, nothing more implied.
        ErrorData::NotInitialized => vec![
            header(error.code, "not_initialized"),
            detail(error.message.clone()),
        ],
        ErrorData::BadFrame { .. } => {
            vec![
                header(error.code, "bad_frame"),
                detail(error.message.clone()),
            ]
        }
        ErrorData::VersionMismatch { .. } => vec![
            header(error.code, "version_mismatch"),
            detail(error.message.clone()),
        ],
        ErrorData::Storage { .. } => {
            vec![header(error.code, "storage"), detail(error.message.clone())]
        }
        ErrorData::Subscription { .. } => vec![
            header(error.code, "subscription"),
            detail(error.message.clone()),
        ],
        ErrorData::Approval { .. } => {
            vec![
                header(error.code, "approval"),
                detail(error.message.clone()),
            ]
        }
        ErrorData::NotYetServed { capability } => vec![
            header(error.code, "not_yet_served"),
            detail(format!("capability: {}", capability_tag(*capability))),
        ],
        ErrorData::UnknownSeq { seqs, .. } => {
            let missing = seqs
                .iter()
                .map(|s| s.0.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            vec![
                header(error.code, "unknown_seq"),
                detail(format!("missing: {missing}")),
            ]
        }
        ErrorData::AppendRejected { error: append, .. } => vec![
            header(error.code, "append_rejected"),
            detail(append_error_tag(append).to_string()),
            detail(append.to_string()),
        ],
        ErrorData::RecoveryFailed { violations, .. } => {
            let mut lines = vec![header(error.code, "recovery_failed")];
            for violation in violations {
                lines.push(detail(violation.to_string()));
            }
            lines
        }
        ErrorData::Session {
            session: err_session,
            state,
        } => {
            let mut lines = vec![
                header(
                    error.code,
                    &format!("session/{}", session_error_kind_tag(*state)),
                ),
                detail(error.message.clone()),
            ];
            // NEGATIVE RULE (cli spec §5.3): `Unknown` never suggests resume.
            if matches!(
                state,
                SessionErrorKind::NotLoaded | SessionErrorKind::Poisoned
            ) {
                let id = err_session.as_str();
                let suppress =
                    current_session == Some(id) && matches!(state, SessionErrorKind::NotLoaded);
                if !suppress {
                    lines.push(Line::from(Span::styled(
                        format!("  → resume {id}"),
                        hint_style(),
                    )));
                }
            }
            lines
        }
    }
}

// ---------------------------------------------------------------------------------------
// Chat items (spec tui-crate.md §5 (v2))
// ---------------------------------------------------------------------------------------

/// The glyph a resolved-Ok card carries (spec §5 (v2)'s `✓ bash: cargo test`).
const CARD_OK: &str = "✓";
/// The glyph a failed card carries (`✗ bash: … — <message>`).
const CARD_FAILED: &str = "✗";
/// The glyph a skipped (synthetic) card carries (`⊘ name — skipped: <reason>`).
const CARD_SKIPPED: &str = "⊘";
/// The glyph a still-running card carries — the first braille-spinner frame, static on the
/// card itself (the status bar owns the animated spinner; spec §5 (v2)).
const CARD_RUNNING: &str = "⠋";

/// `ShadowCause` as the compacted notice's parenthetical detail (spec §5 (v2)).
fn shadow_cause_detail(cause: &ShadowCause) -> String {
    match cause {
        ShadowCause::Pruning { nodes_pruned } => format!("pruned {nodes_pruned} nodes"),
        ShadowCause::Summary {
            tokens_before,
            tokens_after,
            ..
        } => format!("summarized {tokens_before} → {tokens_after} tokens"),
        ShadowCause::OversizedOutput { path, .. } => format!("oversized output → {path}"),
    }
}

/// A card's `name: summary` head, the summary dropped when empty.
fn card_head(card: &ToolCard) -> String {
    if card.summary.is_empty() {
        card.name.clone()
    } else {
        format!("{}: {}", card.name, card.summary)
    }
}

/// Renders one tool-call card (spec §5 (v2)): the state glyph + `name: summary` head, plus
/// the resolved outcome's preview/message lines.
fn render_tool_card(card: &ToolCard) -> Vec<Line<'static>> {
    match &card.state {
        ToolCardState::Running => vec![Line::from(vec![
            Span::styled(format!("{CARD_RUNNING} "), Style::new().fg(Color::Yellow)),
            Span::styled(card_head(card), Style::new().fg(Color::Yellow)),
        ])],
        ToolCardState::Ok { preview } => {
            let mut lines = vec![Line::from(vec![
                Span::styled(format!("{CARD_OK} "), Style::new().fg(Color::Green)),
                Span::raw(card_head(card)),
            ])];
            for text in preview {
                lines.push(Line::from(Span::styled(format!("    {text}"), dim())));
            }
            lines
        }
        ToolCardState::Failed { message } => vec![Line::from(vec![
            Span::styled(format!("{CARD_FAILED} "), error_style()),
            Span::raw(card_head(card)),
            Span::styled(format!(" — {message}"), error_style()),
        ])],
        ToolCardState::Skipped { reason, message } => {
            let detail = if message.is_empty() {
                synthetic_reason_tag(*reason).to_string()
            } else {
                message.clone()
            };
            vec![Line::from(Span::styled(
                format!("{CARD_SKIPPED} {} — skipped: {detail}", card.name),
                dim(),
            ))]
        }
    }
}

/// Renders one chat item into transcript lines (spec §5 (v2)). Data in, lines out — the
/// chat model (`chat.rs`) stays free of widget types, exactly like `transcript.rs`.
/// `current_session` feeds `render_error`'s resume-hint suppression, unchanged from v1.
pub fn render_chat_item(item: &ChatItem, current_session: Option<&str>) -> Vec<Line<'static>> {
    match item {
        ChatItem::User { text } => {
            // The "you" gutter: label on the first line, continuation lines indented to the
            // same column (spec §5 (v2)).
            let label = Span::styled(
                "you  ".to_string(),
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            );
            let mut lines = Vec::new();
            for (i, l) in text.lines().enumerate() {
                if i == 0 {
                    lines.push(Line::from(vec![label.clone(), Span::raw(l.to_string())]));
                } else {
                    lines.push(Line::from(format!("     {l}")));
                }
            }
            if lines.is_empty() {
                lines.push(Line::from(label));
            }
            lines
        }
        ChatItem::OriginNote { origin, text } => {
            let first = text.lines().next().unwrap_or("");
            vec![Line::from(Span::styled(
                format!("· {}: {first}", user_origin_tag(*origin)),
                dim(),
            ))]
        }
        ChatItem::Assistant { thinking, text } => {
            let mut lines = Vec::new();
            // Thinking renders dim/italic inline before the text (spec §5 (v2)).
            for l in thinking.lines() {
                lines.push(Line::from(Span::styled(
                    l.to_string(),
                    dim().add_modifier(Modifier::ITALIC),
                )));
            }
            for l in text.lines() {
                lines.push(Line::from(l.to_string()));
            }
            lines
        }
        ChatItem::Tool(card) => render_tool_card(card),
        ChatItem::SessionStart { tools } => vec![Line::from(Span::styled(
            format!("session started · {tools} tools"),
            dim(),
        ))],
        ChatItem::Compacted { cause } => vec![Line::from(Span::styled(
            format!("context compacted ({})", shadow_cause_detail(cause)),
            dim(),
        ))],
        ChatItem::TurnNote { turn, reason } => vec![Line::from(Span::styled(
            format!("turn {} ended: {}", turn.0, turn_end_reason_tag(*reason)),
            hint_style(),
        ))],
        ChatItem::Notice(text) => text
            .lines()
            // "·· ": the REPL's NOTE prefix (cli render.rs), kept as vocabulary.
            .map(|l| Line::from(Span::styled(format!("·· {l}"), dim())))
            .collect(),
        ChatItem::Warning(text) => text
            .lines()
            // "!! ": the REPL's ERR prefix (cli render.rs) at warning strength.
            .map(|l| Line::from(Span::styled(format!("!! {l}"), hint_style())))
            .collect(),
        ChatItem::Error(error) => render_error(error, current_session),
        ChatItem::Repairs(repairs) => render_repairs(repairs),
        ChatItem::Context(view) => render_context(view),
        // `/log` and `/seq` answers render as raw event lines even in the chat view — the
        // provenance walk stays usable without toggling `/wire` (spec §5 (v2)).
        ChatItem::RawEvent(event) => render_event(event),
    }
}

// ---------------------------------------------------------------------------------------
// Status bar
// ---------------------------------------------------------------------------------------

/// A capability list as one space-joined tag string, `(none)` when empty. Public because
/// `/status` renders the served / not-yet roster with it (spec §5 (v2): the roster moved
/// off the status bar into `/status`).
pub fn capability_list(capabilities: &[Capability]) -> String {
    if capabilities.is_empty() {
        return "(none)".to_string();
    }
    capabilities
        .iter()
        .copied()
        .map(capability_tag)
        .collect::<Vec<_>>()
        .join(" ")
}

/// How many characters of the session id the status bar shows — the brief's "short session
/// id (first 8 chars)" (spec §5 (v2)); enough of a ULID's timestamp+entropy head to be
/// unambiguous within one working set.
pub const SHORT_ID_CHARS: usize = 8;

/// Format one token count for the status bar: plain below 1000, one-decimal `12.3k` above
/// (spec §5 (v2)'s "12.3k in / 4.1k out" shape).
fn format_count(n: u64) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{:.1}k", n as f64 / 1000.0)
    }
}

/// The one always-visible status line (spec §5 (v2)):
/// `<turn state> · <model or "no provider"> · <short session id> · <tokens> · /help`.
///
/// Turn state is `idle` or spinner + `turn N · 12s`. `model` renders as `no provider` when
/// it is the `"none"` placeholder — the honest label for a build with no configured
/// provider (spec §5 (v2), the honesty instinct of spec §4). The token segment appears only
/// once `Metric { Tokens }` events have been seen. The served/not-yet capability roster
/// moved to `/status` (spec §5 (v2)); before a session exists the middle reads
/// `connecting…`. Inputs are plain data — no `app` types.
pub fn status_line(
    turn: &TurnStatus,
    model: Option<&str>,
    session: Option<&SessionId>,
    tokens: Option<(u64, u64)>,
) -> Line<'static> {
    let sep = || Span::styled(" · ".to_string(), dim());
    let mut spans = Vec::new();

    match turn {
        TurnStatus::Idle => spans.push(Span::styled("idle".to_string(), dim())),
        TurnStatus::Running {
            turn,
            elapsed_secs,
            spinner_frame,
        } => {
            let frame = SPINNER_FRAMES[spinner_frame % SPINNER_FRAMES.len()];
            spans.push(Span::styled(
                format!("{frame} turn {} · {}s", turn.0, elapsed_secs),
                Style::new().fg(Color::Yellow),
            ));
        }
    }

    match (session, model) {
        (Some(id), model) => {
            spans.push(sep());
            let model_text = match model {
                // "none" is the no-provider placeholder the chat-first entry creates with
                // (spec §5 (v2)); saying "no provider" is honest, echoing it would not be.
                None | Some("none") => "no provider".to_string(),
                Some(other) => other.to_string(),
            };
            spans.push(Span::raw(model_text));
            spans.push(sep());
            let short: String = id.as_str().chars().take(SHORT_ID_CHARS).collect();
            spans.push(Span::styled(
                short,
                Style::new().add_modifier(Modifier::BOLD),
            ));
        }
        (None, _) => {
            spans.push(sep());
            spans.push(Span::styled("connecting…".to_string(), dim()));
        }
    }

    if let Some((input, output)) = tokens {
        spans.push(sep());
        spans.push(Span::styled(
            format!("{} in / {} out", format_count(input), format_count(output)),
            dim(),
        ));
    }

    spans.push(sep());
    spans.push(Span::styled("/help".to_string(), dim()));

    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use hephaestus_events::{
        AssistantMessage, LogViolation, Preamble, SurfaceRange, SystemPrompt, Timestamp,
        ToolCallId, ToolCallRef, ToolResult, ToolSchemaSnapshot, UserMessage,
    };
    use hephaestus_protocol::ContextNodeView;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::text::Text;
    use ratatui::widgets::Paragraph;

    use super::*;

    // --- Fixture builders -----------------------------------------------------------

    fn preamble_surface() -> SurfaceEvent {
        SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt("you are hephaestus".to_string()),
            tools: vec![ToolSchemaSnapshot {
                name: "read".to_string(),
                description: "read a file".to_string(),
                input_schema: serde_json::json!({}),
            }],
        })
    }

    fn user_surface() -> SurfaceEvent {
        SurfaceEvent::UserMessage(UserMessage {
            step: StepId::new(0, 0),
            slot: 0,
            origin: UserOrigin::Human,
            content: vec![ContentBlock::text("fix the failing test")],
        })
    }

    fn assistant_surface() -> SurfaceEvent {
        SurfaceEvent::AssistantMessage(AssistantMessage {
            step: StepId::new(0, 0),
            content: vec![ContentBlock::text("on it")],
            calls: vec![ToolCallRef {
                id: ToolCallId::new("toolu_1"),
                slot: 0,
                name: "read".to_string(),
                args: serde_json::json!({"path": "a.rs"}),
            }],
            stop_reason: StopReason::ToolUse,
            source_deltas: vec![],
        })
    }

    fn tool_result_surface() -> SurfaceEvent {
        SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new("toolu_1"),
            step: StepId::new(0, 0),
            slot: 0,
            outcome: ToolOutcome::Ok {
                content: vec![ContentBlock::text("214 lines")],
            },
        })
    }

    fn shadow_surface() -> SurfaceEvent {
        SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Supersede {
                target: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
            },
            replacement: ShadowReplacement::ToolResult {
                content: vec![ContentBlock::text("(evicted: full output at /tmp/out)")],
            },
            cause: ShadowCause::OversizedOutput {
                path: "/tmp/out".to_string(),
                bytes: 4_000_000,
                tokens: 90_000,
            },
        })
    }

    /// One fixture per member of the closed set, in declaration order.
    fn all_surface_fixtures() -> Vec<SurfaceEvent> {
        vec![
            preamble_surface(),
            user_surface(),
            assistant_surface(),
            tool_result_surface(),
            shadow_surface(),
        ]
    }

    fn event_of(seq: u64, surface: SurfaceEvent) -> Event {
        Event {
            seq: Seq(seq),
            session: SessionId::new("s1"),
            at: Timestamp(0),
            body: EventBody::Surface(surface),
        }
    }

    fn journal_event() -> Event {
        Event {
            seq: Seq(5),
            session: SessionId::new("s1"),
            at: Timestamp(1),
            body: EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(0),
                trigger: hephaestus_events::TurnTrigger::UserInput,
            }),
        }
    }

    fn not_loaded_error() -> RpcError {
        RpcError::from_data(
            ErrorData::Session {
                session: SessionId::new("s1"),
                state: SessionErrorKind::NotLoaded,
            },
            "session s1 exists on disk but is not resident",
        )
    }

    fn poisoned_error() -> RpcError {
        RpcError::from_data(
            ErrorData::Session {
                session: SessionId::new("s1"),
                state: SessionErrorKind::Poisoned,
            },
            "session poisoned",
        )
    }

    fn unknown_session_error() -> RpcError {
        RpcError::from_data(
            ErrorData::Session {
                session: SessionId::new("s1"),
                state: SessionErrorKind::Unknown,
            },
            "session s1: Unknown",
        )
    }

    // --- Helpers --------------------------------------------------------------------

    /// A `Line`'s visible text, styles stripped.
    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    /// All visible text of a block, newline-joined.
    fn block_text(lines: &[Line<'_>]) -> String {
        lines.iter().map(line_text).collect::<Vec<_>>().join("\n")
    }

    /// Renders `lines` into a `Terminal<TestBackend>` and returns the buffer rows as
    /// trimmed strings — plan Task 5's snapshot shape: assert on text content, not on the
    /// exact styling of every cell.
    fn snapshot(lines: Vec<Line<'static>>, width: u16, height: u16) -> Vec<String> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| {
                frame.render_widget(Paragraph::new(Text::from(lines)), frame.area());
            })
            .expect("draw");
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer.cell((x, y)).expect("cell inside area").symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    // --- (1) Census -------------------------------------------------------------------

    /// Plan Task 5 test 1: a match over `SurfaceEvent` with no wildcard arm, pinned against
    /// `SurfaceEvent::VARIANTS` — a sixth variant upstream breaks this crate's build twice
    /// over (this match and the renderer's), and this assertion catches a fixture list that
    /// silently went stale.
    #[test]
    fn census_covers_every_surface_variant() {
        fn kind_of(surface: &SurfaceEvent) -> &'static str {
            match surface {
                SurfaceEvent::Preamble(_) => "preamble",
                SurfaceEvent::UserMessage(_) => "user_message",
                SurfaceEvent::AssistantMessage(_) => "assistant_message",
                SurfaceEvent::ToolResult(_) => "tool_result",
                SurfaceEvent::Shadow(_) => "shadow",
            }
        }

        let fixtures = all_surface_fixtures();
        assert_eq!(fixtures.len(), SurfaceEvent::VARIANTS);
        let names: Vec<&str> = fixtures.iter().map(kind_of).collect();
        assert_eq!(names, SurfaceEvent::NAMES.to_vec());
        for fixture in &fixtures {
            assert_eq!(kind_of(fixture), fixture.kind());
        }
    }

    // --- (2) One TestBackend snapshot per surface variant -------------------------------

    #[test]
    fn preamble_snapshot() {
        let rows = snapshot(render_event(&event_of(0, preamble_surface())), 80, 4);
        assert!(rows[0].contains("seq 0"), "{rows:?}");
        assert!(rows[0].contains("surface/preamble"), "{rows:?}");
        assert!(rows[0].contains("tools 1"), "{rows:?}");
        assert!(rows[1].contains("system_prompt"), "{rows:?}");
        assert!(rows[1].contains("you are hephaestus"), "{rows:?}");
    }

    #[test]
    fn user_message_snapshot() {
        let rows = snapshot(render_event(&event_of(4, user_surface())), 80, 4);
        assert!(rows[0].contains("seq 4"), "{rows:?}");
        assert!(rows[0].contains("surface/user_message"), "{rows:?}");
        assert!(rows[0].contains("step (0,0) slot 0"), "{rows:?}");
        assert!(rows[0].contains("origin human"), "{rows:?}");
        assert!(rows[1].contains("fix the failing test"), "{rows:?}");
    }

    #[test]
    fn assistant_message_snapshot() {
        let rows = snapshot(render_event(&event_of(9, assistant_surface())), 80, 4);
        assert!(rows[0].contains("seq 9"), "{rows:?}");
        assert!(rows[0].contains("surface/assistant_message"), "{rows:?}");
        assert!(rows[0].contains("stop_reason tool_use"), "{rows:?}");
        assert!(rows[0].contains("calls 1"), "{rows:?}");
        assert!(rows[1].contains("on it"), "{rows:?}");
    }

    #[test]
    fn tool_result_snapshot() {
        let rows = snapshot(render_event(&event_of(13, tool_result_surface())), 80, 4);
        assert!(rows[0].contains("seq 13"), "{rows:?}");
        assert!(rows[0].contains("surface/tool_result"), "{rows:?}");
        assert!(rows[0].contains("call toolu_1"), "{rows:?}");
        assert!(rows[0].contains("ok"), "{rows:?}");
        assert!(rows[1].contains("214 lines"), "{rows:?}");
    }

    #[test]
    fn shadow_snapshot() {
        // A shadow's facts line is the longest of the five (op + target + cause); 100 cells
        // keeps it un-truncated in the test terminal.
        let rows = snapshot(render_event(&event_of(20, shadow_surface())), 100, 4);
        assert!(rows[0].contains("seq 20"), "{rows:?}");
        assert!(rows[0].contains("surface/shadow"), "{rows:?}");
        assert!(rows[0].contains("op supersede"), "{rows:?}");
        assert!(rows[0].contains("target (0,0)/results/0"), "{rows:?}");
        assert!(rows[0].contains("cause oversized_output"), "{rows:?}");
        assert!(rows[1].contains("evicted"), "{rows:?}");
    }

    /// A `Replace` shadow names its range in `(t,s)..(t,s)` form, same vocabulary as cli.
    #[test]
    fn shadow_replace_names_its_range() {
        let range = SurfaceRange::new(StepId::new(1, 0), StepId::new(2, 0))
            .expect("a forward range is valid");
        let shadow = SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Replace { range },
            replacement: ShadowReplacement::User {
                content: vec![ContentBlock::text("summary of turns 1-2")],
            },
            cause: ShadowCause::Pruning { nodes_pruned: 4 },
        });
        let text = block_text(&render_surface_event(Seq(30), &shadow));
        assert!(text.contains("op replace"), "{text}");
        assert!(text.contains("range (1,0)..(2,0)"), "{text}");
        assert!(text.contains("cause pruning"), "{text}");
    }

    // --- (3) Shadow describes; earlier blocks stay untouched ----------------------------

    /// Plan Task 5 test 3 / spec §6: the transcript renders the log, not the projection. A
    /// `Shadow` appends a block *describing* the shadowing; rendering is a pure per-event
    /// function, so re-rendering the shadowed event after the shadow yields byte- and
    /// style-identical lines — nothing reaches back.
    #[test]
    fn shadow_describes_and_leaves_prior_blocks_untouched() {
        let shadowed = event_of(13, tool_result_surface());
        let before = render_event(&shadowed);

        // The shadow that supersedes seq 13's node renders as its own description...
        let shadow_lines = render_event(&event_of(20, shadow_surface()));
        let shadow_text = block_text(&shadow_lines);
        assert!(shadow_text.contains("supersede"), "{shadow_text}");
        assert!(shadow_text.contains("(0,0)/results/0"), "{shadow_text}");
        assert!(shadow_text.contains("oversized_output"), "{shadow_text}");

        // ...and the previously rendered block is untouched — spans, styles, and all.
        let after = render_event(&shadowed);
        assert_eq!(before, after);
        assert!(block_text(&after).contains("214 lines"));
    }

    // --- (4) RpcError recovery hints ----------------------------------------------------

    /// Plan Task 5 test 4: `session/not_loaded` renders the resume hint, naming the error's
    /// OWN session id (cli spec §5.3).
    #[test]
    fn not_loaded_error_renders_resume_hint() {
        let text = block_text(&render_error(&not_loaded_error(), None));
        assert!(text.contains("session/not_loaded"), "{text}");
        assert!(text.contains("→ resume s1"), "{text}");
    }

    /// The hint names the error's own session, not the one the client sits on.
    #[test]
    fn hint_names_the_errors_session_not_the_current_one() {
        let text = block_text(&render_error(&not_loaded_error(), Some("s2")));
        assert!(text.contains("→ resume s1"), "{text}");
        assert!(!text.contains("s2"), "{text}");
    }

    /// Suppression (cli spec §5.3): when the current session IS the `NotLoaded` one, the
    /// only path here is a resume of it having just failed — no retry advice.
    #[test]
    fn not_loaded_hint_suppressed_on_the_current_session() {
        let text = block_text(&render_error(&not_loaded_error(), Some("s1")));
        assert!(!text.contains("resume"), "{text}");
        assert!(text.contains("session/not_loaded"), "{text}");
    }

    /// `Poisoned` hints resume even on the current session — a session can be poisoned out
    /// from under a client already sitting on it, and resume is the documented recovery.
    #[test]
    fn poisoned_hints_resume_even_on_the_current_session() {
        let text = block_text(&render_error(&poisoned_error(), Some("s1")));
        assert!(text.contains("→ resume s1"), "{text}");
    }

    /// NEGATIVE RULE: `Unknown` gets NO resume hint — resume runs crash recovery, and
    /// offering it for a session that does not exist invites mutating a log the client only
    /// meant to read (cli spec §5.3).
    #[test]
    fn unknown_session_gets_no_resume_hint() {
        let text = block_text(&render_error(&unknown_session_error(), None));
        assert!(!text.contains("resume"), "{text}");
        assert!(!text.contains('→'), "{text}");
        assert!(text.contains("session/unknown"), "{text}");
    }

    #[test]
    fn not_yet_served_shows_the_capability() {
        let err = RpcError::from_data(
            ErrorData::NotYetServed {
                capability: Capability::Steering,
            },
            "not yet served",
        );
        let text = block_text(&render_error(&err, None));
        assert!(text.contains("not_yet_served"), "{text}");
        assert!(text.contains("capability: steering"), "{text}");
    }

    #[test]
    fn unknown_seq_shows_the_missing_seqs() {
        let err = RpcError::from_data(
            ErrorData::UnknownSeq {
                session: SessionId::new("s1"),
                seqs: vec![Seq(3), Seq(7)],
            },
            "unknown seqs",
        );
        let text = block_text(&render_error(&err, None));
        assert!(text.contains("missing: 3, 7"), "{text}");
    }

    #[test]
    fn append_rejected_shows_tag_and_display() {
        let err = RpcError::from_data(
            ErrorData::AppendRejected {
                session: SessionId::new("s1"),
                error: AppendError::PreambleAlreadyPresent,
            },
            "append rejected",
        );
        let text = block_text(&render_error(&err, None));
        assert!(text.contains("append_rejected"), "{text}");
        assert!(text.contains("preamble_already_present"), "{text}");
        // The Display line rides along under the tag.
        assert!(
            text.lines().count() >= 3,
            "tag line and Display line expected: {text}"
        );
    }

    /// Every `ErrorData` variant renders something non-empty that carries the code.
    #[test]
    fn every_error_data_variant_renders() {
        let errors = vec![
            RpcError::from_data(ErrorData::NotInitialized, "m"),
            RpcError::from_data(
                ErrorData::BadFrame {
                    detail: "d".to_string(),
                },
                "m",
            ),
            RpcError::from_data(
                ErrorData::NotYetServed {
                    capability: Capability::Compaction,
                },
                "m",
            ),
            unknown_session_error(),
            RpcError::from_data(
                ErrorData::VersionMismatch {
                    which: hephaestus_protocol::VersionKind::Protocol,
                    found: 1,
                    expected: 0,
                },
                "m",
            ),
            RpcError::from_data(
                ErrorData::AppendRejected {
                    session: SessionId::new("s1"),
                    error: AppendError::WrongSession,
                },
                "m",
            ),
            RpcError::from_data(
                ErrorData::RecoveryFailed {
                    session: SessionId::new("s1"),
                    violations: vec![LogViolation::MissingPreamble],
                },
                "m",
            ),
            RpcError::from_data(
                ErrorData::Storage {
                    detail: "disk full".to_string(),
                    io_kind: None,
                },
                "m",
            ),
            RpcError::from_data(
                ErrorData::Subscription {
                    session: SessionId::new("s1"),
                },
                "m",
            ),
            RpcError::from_data(
                ErrorData::Approval {
                    approval: hephaestus_protocol::ApprovalId(1),
                },
                "m",
            ),
            RpcError::from_data(
                ErrorData::UnknownSeq {
                    session: SessionId::new("s1"),
                    seqs: vec![Seq(3)],
                },
                "m",
            ),
        ];
        for err in errors {
            let lines = render_error(&err, None);
            let text = block_text(&lines);
            assert!(!text.is_empty(), "{err:?}");
            assert!(text.contains(&err.code.to_string()), "{text}");
        }
    }

    /// An error without `data` still renders code and message.
    #[test]
    fn envelope_error_without_data_renders_code_and_message() {
        let err = RpcError::method_not_found("bogus/method");
        let text = block_text(&render_error(&err, None));
        assert!(text.contains(&err.code.to_string()), "{text}");
        assert!(text.contains(&err.message), "{text}");
    }

    // --- Journal --------------------------------------------------------------------

    /// A journal event renders exactly one line: `seq N  journal/<kind>` (plan Task 5).
    #[test]
    fn journal_event_renders_one_line() {
        let lines = render_event(&journal_event());
        assert_eq!(lines.len(), 1);
        let text = line_text(&lines[0]);
        assert!(text.contains("seq 5"), "{text}");
        assert!(text.contains("journal/turn_started"), "{text}");
    }

    // --- ContextView ----------------------------------------------------------------

    #[test]
    fn context_renders_key_role_source_and_footer() {
        let view = ContextView {
            system_prompt: Some("you are a helpful agent".to_string()),
            tools: vec![ToolSchemaSnapshot {
                name: "read".to_string(),
                description: "read a file".to_string(),
                input_schema: serde_json::json!({}),
            }],
            nodes: vec![
                ContextNodeView {
                    key: SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0),
                    source: Seq(4),
                    shadowed: false,
                    body: NodeBody::User {
                        content: vec![ContentBlock::text("fix the failing test")],
                    },
                },
                ContextNodeView {
                    key: SurfaceKey::node(StepId::new(0, 0), Lane::Assistant, 0),
                    source: Seq(9),
                    shadowed: true,
                    body: NodeBody::Assistant {
                        content: vec![ContentBlock::text("on it")],
                        calls: vec![],
                    },
                },
            ],
            replace_generation: 2,
        };
        let text = block_text(&render_context(&view));
        assert!(text.contains("system  you are a helpful agent"), "{text}");
        assert!(text.contains("tools   read"), "{text}");
        assert!(text.contains("(0,0)/prelude/0"), "{text}");
        assert!(text.contains("seq 4"), "{text}");
        assert!(text.contains("(0,0)/assistant/0"), "{text}");
        assert!(text.contains("seq 9"), "{text}");
        assert!(text.contains("shadowed"), "{text}");
        assert!(text.contains("replace_generation 2    nodes 2"), "{text}");
    }

    #[test]
    fn empty_context_is_legible() {
        let view = ContextView {
            system_prompt: None,
            tools: vec![],
            nodes: vec![],
            replace_generation: 0,
        };
        let text = block_text(&render_context(&view));
        assert!(text.contains("system  (none)"), "{text}");
        assert!(text.contains("tools   (none)"), "{text}");
        assert!(text.contains("nodes 0"), "{text}");
    }

    // --- Repairs --------------------------------------------------------------------

    #[test]
    fn repairs_render_all_variants_and_empty_renders_nothing() {
        let repairs = vec![
            RepairAction::SyntheticResult {
                call: ToolCallId::new("t1"),
                seq: Seq(3),
            },
            RepairAction::UndispatchedCall {
                call: ToolCallId::new("t2"),
                skip_seq: Seq(4),
                result_seq: Seq(5),
            },
            RepairAction::TurnInterrupted {
                turn: TurnId(1),
                seq: Seq(6),
            },
        ];
        let text = block_text(&render_repairs(&repairs));
        assert!(text.contains("repaired:"), "{text}");
        assert!(text.contains("synthetic_result"), "{text}");
        assert!(text.contains("skip seq 4, result seq 5"), "{text}");
        assert!(text.contains("turn_interrupted"), "{text}");

        assert!(render_repairs(&[]).is_empty());
    }

    // --- Status bar -----------------------------------------------------------------

    // Spec §5 (v2): turn state · model (or "no provider") · short id · tokens · /help.
    #[test]
    fn status_line_idle_shows_no_provider_short_id_tokens_and_help() {
        let session = SessionId::new("01JD8TESTLONGID");
        let line = status_line(
            &TurnStatus::Idle,
            Some("none"),
            Some(&session),
            Some((12_345, 4_100)),
        );
        let text = line_text(&line);
        assert!(text.contains("idle"), "{text}");
        // model "none" renders as the honest no-provider label (spec §5 (v2)).
        assert!(text.contains("no provider"), "{text}");
        // The short id: first 8 chars, not the whole ULID.
        assert!(text.contains("01JD8TES"), "{text}");
        assert!(!text.contains("01JD8TESTLONGID"), "{text}");
        assert!(text.contains("12.3k in / 4.1k out"), "{text}");
        assert!(text.contains("/help"), "{text}");
        // The capability roster moved to /status — it is NOT on the bar (spec §5 (v2)).
        assert!(!text.contains("served"), "{text}");
        assert!(!text.contains("protocol"), "{text}");
    }

    #[test]
    fn status_line_running_shows_spinner_turn_and_elapsed() {
        let session = SessionId::new("01JD8TEST");
        let line = status_line(
            &TurnStatus::Running {
                turn: TurnId(4),
                elapsed_secs: 12,
                // Any counter is safe: rendered modulo the frame set. 13 % 10 = frame 3, ⠸.
                spinner_frame: 13,
            },
            Some("claude-opus-5"),
            Some(&session),
            None,
        );
        let text = line_text(&line);
        assert!(text.contains("⠸ turn 4 · 12s"), "{text}");
        assert!(text.contains("claude-opus-5"), "{text}");
        assert!(!text.contains("idle"), "{text}");
        // No token segment before any Metric Tokens event has been seen.
        assert!(!text.contains(" in / "), "{text}");
    }

    #[test]
    fn status_line_before_a_session_says_connecting() {
        let line = status_line(&TurnStatus::Idle, None, None, None);
        let text = line_text(&line);
        assert!(text.contains("connecting…"), "{text}");
        assert!(text.contains("/help"), "{text}");
    }

    // Sub-thousand token counts render plain; the k-form keeps one decimal (spec §5 (v2)).
    #[test]
    fn token_counts_format_plain_below_1000_and_k_above() {
        let session = SessionId::new("01JD8TEST");
        let line = status_line(
            &TurnStatus::Idle,
            Some("echo"),
            Some(&session),
            Some((734, 1_000)),
        );
        let text = line_text(&line);
        assert!(text.contains("734 in / 1.0k out"), "{text}");
    }

    // --- Chat items (spec §5 (v2)) ----------------------------------------------------

    #[test]
    fn user_chat_item_renders_the_you_gutter_with_indented_continuations() {
        let item = crate::chat::ChatItem::User {
            text: "fix the failing test\nthen run clippy".to_string(),
        };
        let lines = render_chat_item(&item, None);
        assert_eq!(line_text(&lines[0]), "you  fix the failing test");
        assert_eq!(line_text(&lines[1]), "     then run clippy");
    }

    #[test]
    fn origin_note_renders_one_dim_labeled_line() {
        let item = crate::chat::ChatItem::OriginNote {
            origin: UserOrigin::FollowUp,
            text: "queued follow-up".to_string(),
        };
        let lines = render_chat_item(&item, None);
        assert_eq!(lines.len(), 1);
        assert_eq!(line_text(&lines[0]), "· follow_up: queued follow-up");
    }

    #[test]
    fn assistant_chat_item_renders_thinking_before_text() {
        let item = crate::chat::ChatItem::Assistant {
            thinking: "the fixture is stale".to_string(),
            text: "on it".to_string(),
        };
        let lines = render_chat_item(&item, None);
        assert_eq!(line_text(&lines[0]), "the fixture is stale");
        assert!(
            lines[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::ITALIC),
            "thinking is italic"
        );
        assert_eq!(line_text(&lines[1]), "on it");
    }

    #[test]
    fn tool_card_renders_each_lifecycle_state() {
        use crate::chat::{ToolCard, ToolCardState};
        let card = |state| ToolCard {
            call: ToolCallId::new("t1"),
            name: "bash".to_string(),
            summary: "cargo test".to_string(),
            state,
        };

        let text = block_text(&render_chat_item(
            &crate::chat::ChatItem::Tool(card(ToolCardState::Running)),
            None,
        ));
        assert_eq!(text, "⠋ bash: cargo test");

        let text = block_text(&render_chat_item(
            &crate::chat::ChatItem::Tool(card(ToolCardState::Ok {
                preview: vec!["ok. 97 passed".to_string()],
            })),
            None,
        ));
        assert_eq!(text, "✓ bash: cargo test\n    ok. 97 passed");

        let text = block_text(&render_chat_item(
            &crate::chat::ChatItem::Tool(card(ToolCardState::Failed {
                message: "exit 101".to_string(),
            })),
            None,
        ));
        assert_eq!(text, "✗ bash: cargo test — exit 101");

        let text = block_text(&render_chat_item(
            &crate::chat::ChatItem::Tool(card(ToolCardState::Skipped {
                reason: SyntheticReason::Denied,
                message: String::new(),
            })),
            None,
        ));
        assert_eq!(text, "⊘ bash — skipped: denied");
    }

    #[test]
    fn session_start_compacted_and_turn_note_render_their_lines() {
        let text = block_text(&render_chat_item(
            &crate::chat::ChatItem::SessionStart { tools: 6 },
            None,
        ));
        assert_eq!(text, "session started · 6 tools");

        let text = block_text(&render_chat_item(
            &crate::chat::ChatItem::Compacted {
                cause: ShadowCause::Pruning { nodes_pruned: 4 },
            },
            None,
        ));
        assert_eq!(text, "context compacted (pruned 4 nodes)");

        let text = block_text(&render_chat_item(
            &crate::chat::ChatItem::TurnNote {
                turn: TurnId(3),
                reason: TurnEndReason::Aborted,
            },
            None,
        ));
        assert_eq!(text, "turn 3 ended: aborted");
    }
}
