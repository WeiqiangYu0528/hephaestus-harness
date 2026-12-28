//! Rendering: everything the REPL prints, as pure `String`-returning functions
//! (docs/design/cli-crate.md §5). Plain text; structure is carried by line prefixes instead of
//! colour (Global Constraint 6: no colour crate, no raw ANSI — `no_ansi_escapes_anywhere` below
//! is the standing guard).
//!
//! **Typed throughout, not structural.** An earlier draft of this task landed with
//! `hephaestus-events` still a Task-5-only dependency, and rendered `ContextView`/`Event`
//! bodies by inspecting their serialized JSON shape — reading the discriminant tag `NodeBody`
//! puts on the wire, and its text field, as bare object keys. `docs/plans/cli-crate-plan.md`'s
//! amendment (`c035e12`) rejected that on the plan's own precedent: a renderer keying on wire
//! field name strings is the `json_extract(body, '$.journal.turn')` hazard in a different
//! language — it "put[s] event-vocabulary knowledge into SQL" there, and into an untyped
//! string lookup here, either way silently blank instead of a compile error the moment a field
//! is renamed. `hephaestus-events` is now a direct dependency (Cargo.toml +
//! `scripts/check_boundaries.py`'s `ALLOWED` map, Task 4 Step 0), so every function below
//! matches `NodeBody`/`SurfaceKey`/`AppendError`/... as real Rust enums. `cli` uses `events`
//! for the *vocabulary* only — the log/projection/validation machinery stays server-side.
//!
//! The blanket `#![allow(dead_code)]` that covered Tasks 2-5 (nothing called this module yet)
//! is gone as of Task 6: `repl::dispatch` is now a real caller of every function here, so
//! nothing needs a per-item allow either.

use hephaestus_events::{
    AppendError, ContentBlock, ErrorClass, Event, Lane, NodeBody, Shadow, ShadowCause, ShadowOp,
    ShadowReplacement, StepId, StopReason, SurfaceEvent, SurfaceKey, SyntheticReason, ToolOutcome,
    UserOrigin,
};
use hephaestus_protocol::{
    Capabilities, Capability, ContextView, ErrorData, ModelProfileView, Notification, RepairAction,
    RpcError, SessionErrorKind, SessionSummary,
};

/// What the REPL sent — only printed with `wire on`.
pub const SENT: &str = ">> ";
/// What the server sent — only printed with `wire on`.
pub const RECV: &str = "<< ";
/// A server notification (`stream/event`, `approval/request`, or `approval/resolved`).
pub const NOTE: &str = "·· ";
/// An error.
pub const ERR: &str = "!! ";

/// The `→ <command>` suggestion marker (docs/design/cli-crate.md §5.3).
const ARROW: &str = "→ ";

/// `StepId` as `(turn,step)` — the coordinate form used throughout `render_event` and
/// `render_context` alike.
fn format_step(step: StepId) -> String {
    format!("({},{})", step.turn.0, step.step)
}

/// `SurfaceKey`'s wire tag, as `(turn,step)/lane/slot`, or `preamble`. Matches the enum
/// directly rather than inspecting its serialized shape.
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

/// `NodeBody`'s role tag, matched off the Rust enum — the same discriminant the wire format
/// carries, read here through the type instead of the JSON object it serializes to.
fn node_role(body: &NodeBody) -> &'static str {
    match body {
        NodeBody::User { .. } => "user",
        NodeBody::Assistant { .. } => "assistant",
        NodeBody::ToolResult { .. } => "tool_result",
    }
}

/// Joins a node's content blocks into one line of text.
fn content_text(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .map(|b| match b {
            ContentBlock::Text { text } => text.clone(),
            ContentBlock::Thinking { text, .. } => format!("(thinking) {text}"),
            // The REPL is a conformance tool (cli-crate.md §4.1): it names the block, it does
            // not render it — there is no terminal-safe way to show the bytes anyway, since
            // they are not even here (spec §2.2).
            ContentBlock::Image {
                mime,
                width,
                height,
                ..
            } => format!("[image {width}×{height} {mime}]"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The displayable text for one node: its content, a `[N tool call(s)]` marker when the node
/// declared calls, an `(error)` marker on a failed tool result.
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
        out.push('\n');
        out.push_str(&format!(
            "{}    {}        seq {}\n",
            format_surface_key(node.key),
            node_role(&node.body),
            node.source.0,
        ));
        let text = node_text(&node.body);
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

/// Renders `models/list`'s roster (protocol-amendments-gui.md §4.2), one line per profile in
/// the order the server sent it — **the FIRST line is the default** (spec §4.2's "order is the
/// answer"). The REPL is the conformance tool (cli-crate.md §4.1: a method no client exercises
/// is a method nothing pins), so this renders every field the wire carries — `name` is the
/// `session/create { model }` value, `model_tag`/`dialect`/`base_url` disambiguate it.
pub fn render_models(models: &[ModelProfileView]) -> String {
    if models.is_empty() {
        return "(no provider configured — no models)\n".to_string();
    }

    let mut out = String::new();
    for (index, m) in models.iter().enumerate() {
        out.push_str(&format!(
            "{}{}  model_tag={}  dialect={}  base_url={}\n",
            m.name,
            if index == 0 { " (default)" } else { "" },
            m.model_tag,
            m.dialect,
            m.base_url,
        ));
    }
    out
}

/// One skill the `skills` verb would list as available (skills.md §10.3's data shape) —
/// name and description, straight off a `SKILL.md`'s frontmatter (skills.md §2.2).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SkillSummary {
    /// The skill's frontmatter `name`.
    pub name: String,
    /// The skill's frontmatter `description`.
    pub description: String,
}

/// One skill the scan found but is not offering, and why (skills.md §2.5's typed
/// vocabulary — a bare string would let each caller invent its own prose for the same
/// reason).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SkippedSkillSummary {
    /// The skill directory's name.
    pub name: String,
    /// Why it was skipped, already rendered to text.
    pub reason: String,
}

/// The `skills` verb's rendered view (cli-crate.md §10.3, skills.md §10.1's data shape,
/// plan Task 15): available skills and skipped skills with their reasons. Designed now so
/// Task 11/12's real `skill/list` response can fill it without reshaping [`render_skills`] —
/// `repl.rs` calls this with the empty default today, since `skill/list` does not exist on
/// the wire yet.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SkillsView {
    /// Available skills, in catalog order.
    pub available: Vec<SkillSummary>,
    /// Skipped skills, with their reasons.
    pub skipped: Vec<SkippedSkillSummary>,
}

/// Renders the `skills` verb's output (skills.md §10.3). An entirely empty view — today's
/// only possible input, since `skill/list` (Task 11/12) does not exist yet — renders an
/// honest placeholder rather than an empty list that would look like a directory with no
/// skills in it.
pub fn render_skills(view: &SkillsView) -> String {
    if view.available.is_empty() && view.skipped.is_empty() {
        return "no skills known to this client yet (skill/list is not served until Task \
                 11/12 lands — skills.md §10.3)\n"
            .to_string();
    }
    let mut out = String::new();
    if !view.available.is_empty() {
        out.push_str("available:\n");
        for s in &view.available {
            out.push_str(&format!("  {}  ·  {}\n", s.name, s.description));
        }
    }
    if !view.skipped.is_empty() {
        out.push_str("skipped:\n");
        for s in &view.skipped {
            out.push_str(&format!("  {}  ·  skipped: {}\n", s.name, s.reason));
        }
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

/// `UserOrigin`'s wire tag, matched off the Rust enum.
fn user_origin_tag(origin: UserOrigin) -> &'static str {
    match origin {
        UserOrigin::Human => "human",
        UserOrigin::Steer => "steer",
        UserOrigin::FollowUp => "follow_up",
        UserOrigin::ProjectInstructions => "project_instructions",
        UserOrigin::Synthetic => "synthetic",
        // skills-plan.md Task 7 (docs/design/skills.md §4.4): the minimal forced arm. The
        // REPL's full collapsed skill-catalog/expansion render, if any, is a later task's.
        UserOrigin::Skill => "skill",
    }
}

/// `StopReason`'s wire tag, matched off the Rust enum.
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

/// `ErrorClass`'s wire tag, matched off the Rust enum.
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

/// `SyntheticReason`'s wire tag, matched off the Rust enum.
fn synthetic_reason_tag(reason: SyntheticReason) -> &'static str {
    match reason {
        SyntheticReason::SteeredAway => "steered_away",
        SyntheticReason::Aborted => "aborted",
        SyntheticReason::Denied => "denied",
        SyntheticReason::ApprovalTimeout => "approval_timeout",
        SyntheticReason::TruncatedBatch => "truncated_batch",
    }
}

/// `ShadowCause`'s wire tag, matched off the Rust enum.
fn shadow_cause_tag(cause: &ShadowCause) -> &'static str {
    match cause {
        ShadowCause::Pruning { .. } => "pruning",
        ShadowCause::Summary { .. } => "summary",
        ShadowCause::OversizedOutput { .. } => "oversized_output",
    }
}

/// A tool result's outcome, as a header fact: `ok`, or `failed <class>` / `synthetic <reason>`.
fn tool_outcome_fact(outcome: &ToolOutcome) -> String {
    match outcome {
        ToolOutcome::Ok { .. } => "ok".to_string(),
        ToolOutcome::Failed { class, .. } => format!("failed {}", error_class_tag(*class)),
        ToolOutcome::Synthetic { reason, .. } => {
            format!("synthetic {}", synthetic_reason_tag(*reason))
        }
    }
}

/// A `Shadow`'s header facts: which op, over what, and why.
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

/// The key facts that belong on a surface event's header line, after `seq <n>  surface/<kind>`
/// — docs/design/cli-crate.md §8 shows `UserMessage`'s exact shape (`step (0,0) slot 0  origin
/// human`); the other variants follow the same principle: the coordinates and attribution
/// that make the event's placement and provenance legible, not its content (that's the body).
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

/// Content blocks as `[<tag> "<text>", ...]` — spec §8's `content:` shape. `{:?}` supplies the
/// quoting/escaping (the same trick `render_error`'s siblings don't need, since nothing else
/// here renders arbitrary text back out as a quoted literal).
fn format_content_blocks(blocks: &[ContentBlock]) -> String {
    let parts: Vec<String> = blocks
        .iter()
        .map(|b| match b {
            ContentBlock::Text { text } => format!("text {text:?}"),
            ContentBlock::Thinking { text, .. } => format!("thinking {text:?}"),
            // `/wire` mode shows the wire fact — the four fields the closed surface actually
            // carries (spec §2.2), never the bytes.
            ContentBlock::Image {
                hash,
                mime,
                width,
                height,
            } => format!("image {mime} {width}x{height} {}", hash.as_str()),
        })
        .collect();
    format!("[{}]", parts.join(", "))
}

/// A surface event's body line (everything after `seq <n>  surface/<kind>  <facts>`):
/// whatever content it put in front of the model, or — for a failed/synthetic tool result,
/// which carries a message instead of content — that message.
fn surface_body(surface: &SurfaceEvent) -> String {
    match surface {
        SurfaceEvent::Preamble(p) => format!("system_prompt: {:?}", p.system_prompt.0),
        SurfaceEvent::UserMessage(m) => format!("content: {}", format_content_blocks(&m.content)),
        SurfaceEvent::AssistantMessage(m) => {
            format!("content: {}", format_content_blocks(&m.content))
        }
        SurfaceEvent::ToolResult(r) => match &r.outcome {
            ToolOutcome::Ok { content } => format!("content: {}", format_content_blocks(content)),
            ToolOutcome::Failed { message, .. } => format!("error: {message:?}"),
            ToolOutcome::Synthetic { message, .. } => format!("synthetic: {message:?}"),
        },
        SurfaceEvent::Shadow(s) => match &s.replacement {
            ShadowReplacement::User { content } | ShadowReplacement::ToolResult { content } => {
                format!("content: {}", format_content_blocks(content))
            }
        },
    }
}

/// Renders one event: a header line, plus — for a SURFACE event — an indented body line
/// rendering its content (docs/design/cli-crate.md §8, normative; plan amendment f2101d1).
///
/// The header names the family (`surface/<kind>` or `journal/<kind>`) and, for surface
/// events, the coordinates and attribution that answer "where did this seq put bytes in front
/// of the model" — the whole reason `context` prints `source` and `seq <n>` exists to resolve
/// it (§5.2's provenance walk: `seq <n>` must show at least as much as the context line that
/// sent the user there, or the walk resolves nothing and `log/eventsBySeq` is a protocol
/// method no client meaningfully exercises).
///
/// Journal events keep the one-line form: `ContextNode::source` always points at a surface
/// event, so a journal event's provenance is never what the walk needs.
///
/// Matches the typed `SurfaceEvent`/`JournalEvent` throughout — no `serde_json::Value`
/// inspection, no wire field name string literals (this module's standing discipline; see the
/// module doc comment).
pub fn render_event(event: &Event) -> String {
    match event.surface() {
        Some(surface) => {
            let mut out = format!(
                "seq {}  surface/{}  {}\n",
                event.seq.0,
                surface.kind(),
                surface_facts(surface),
            );
            out.push_str("  ");
            out.push_str(&surface_body(surface));
            out.push('\n');
            out
        }
        None => format!("seq {}  journal/{}\n", event.seq.0, event.kind()),
    }
}

/// Renders a page of events in the slice's own order (callers hand this seq-ordered pages):
/// each event's `render_event` output back to back — one line for a journal event, a header
/// plus an indented body line for a surface event (§8). Empty input renders as a single
/// `(no events)` line — never a panic, never a stray header.
pub fn render_events(events: &[Event]) -> String {
    if events.is_empty() {
        return "(no events)\n".to_string();
    }
    events.iter().map(render_event).collect()
}

/// Prefixes EVERY line of `text` with `NOTE` — not just its first. `render_event` renders a
/// surface event as a header line plus an indented body line (§8, plan amendment f2101d1);
/// prefixing only once, over the whole multi-line block, leaves every line past the first at
/// column 0 and breaks §5.1's greppable-prefix rule (`grep '··'` on a piped transcript would
/// then drop the surface content, keeping only the header). `text` is always this module's own
/// `render_event`/literal output, so it always ends in `'\n'` and `.lines()` loses no content.
fn prefix_every_line(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        out.push_str(NOTE);
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Renders a pushed `stream/event` or `approval/request` notification, prefixed with `NOTE` on
/// every line (see `prefix_every_line`).
pub fn render_notification(n: &Notification) -> String {
    match n {
        Notification::Event { session: _, event } => prefix_every_line(&render_event(event)),
        Notification::ApprovalRequest {
            approval,
            session: _,
            request,
        } => {
            // The tool and its arguments come FIRST — the REPL is a conformance tool, but a
            // human still reads this line, and a prompt that names only the policy's reason is
            // the bug server-crate.md §6.4.5a's 2026-08-22 amendment fixed. `args` verbatim.
            format!(
                "{NOTE}approval {}  {} {}\n{NOTE}  {} (policy: {})\n",
                approval.0,
                request.name,
                serde_json::to_string(&request.args)
                    .unwrap_or_else(|_| "<unrenderable args>".to_string()),
                request.summary,
                request.policy,
            )
        }
        Notification::ApprovalResolved {
            approval,
            session: _,
        } => {
            // Thin by design (Ruling A5): this frame carries no outcome, so the line names
            // only the frame — the REPL is the conformance tool, and the decision itself
            // already rendered when `ApprovalDecided` streamed by.
            format!("{NOTE}approval {} resolved\n", approval.0)
        }
        // The ask_user spec (2026-10-06): compile-forced arms. This REPL is the conformance tool,
        // so each question is one line — its text and its option labels — enough for a human at a
        // terminal to see what the model asked and to answer with a raw `question/respond`.
        Notification::QuestionRequest {
            question,
            session: _,
            questions,
        } => {
            let mut out = format!("{NOTE}question {}\n", question.0);
            for asked in questions {
                let labels: Vec<&str> = asked
                    .options
                    .iter()
                    .map(|option| option.label.as_str())
                    .collect();
                out.push_str(&format!(
                    "{NOTE}  {} [{}]\n",
                    asked.question,
                    labels.join(" | ")
                ));
            }
            out
        }
        Notification::TurnProgress { .. } => String::new(),
        Notification::QuestionResolved {
            question,
            session: _,
        } => format!("{NOTE}question {} resolved\n", question.0),
    }
}

/// `Capability`'s wire tag, matched off the Rust enum.
fn capability_tag(c: Capability) -> &'static str {
    match c {
        Capability::Sessions => "sessions",
        Capability::Append => "append",
        Capability::EventStream => "event_stream",
        Capability::Projection => "projection",
        Capability::TurnExecution => "turn_execution",
        Capability::Steering => "steering",
        Capability::Approvals => "approvals",
        Capability::Compaction => "compaction",
        Capability::Models => "models",
        Capability::Blobs => "blobs",
        Capability::Diffs => "diffs",
        Capability::Skills => "skills",
    }
}

/// Renders the `served`/`not yet` capability split advertised at `initialize` (docs/design/
/// cli-crate.md §8's connect banner).
pub fn render_capabilities(caps: &Capabilities) -> String {
    let served: Vec<&str> = caps.served.iter().copied().map(capability_tag).collect();
    let not_yet: Vec<&str> = caps
        .not_yet_served
        .iter()
        .copied()
        .map(capability_tag)
        .collect();
    format!(
        "served:    {}\nnot yet:   {}\n",
        served.join(" "),
        not_yet.join(" "),
    )
}

/// `SessionErrorKind`'s wire tag, matched off the Rust enum.
fn session_error_kind_tag(k: SessionErrorKind) -> &'static str {
    match k {
        SessionErrorKind::Unknown => "unknown",
        SessionErrorKind::Exists => "exists",
        SessionErrorKind::Closed => "closed",
        SessionErrorKind::Poisoned => "poisoned",
        SessionErrorKind::NotLoaded => "not_loaded",
        SessionErrorKind::Hidden => "hidden",
    }
}

/// `AppendError`'s wire tag, matched off the Rust enum — exhaustive, no `_` arm, so a new
/// variant is a compile error here rather than a silent `"?"`. This is what makes
/// `append_rejection_names_the_variant` structural: the tag comes from the type, not from
/// searching `Display`'s prose.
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

/// Renders one `RpcError` (docs/design/cli-crate.md §5.3): code, kind, detail — and, where the
/// category implies a recovery, a `→ <command>` line. Exhaustive over `ErrorData`, no `_` arm:
/// a new variant is a compile error here until this function is taught about it.
///
/// `session` is the REPL's current session id — merely where the REPL happens to be sitting,
/// not necessarily what the error is about. The `resume` suggestion instead prefers the id
/// embedded in the error itself (`ErrorData::Session`'s own `session` field), which always
/// names the session the failure was ABOUT, falling back to this parameter only if that one
/// were ever absent. Precedence matters: when the REPL is on session `s2` and receives an
/// error about `s1` (e.g. a stale subscription), suggesting `resume s2` is a valid command
/// that points at the wrong log — worse than no suggestion, because it looks right.
///
/// `session`'s one other job (Task 6, closing the carry-forward from Task 4's review, then
/// narrowed by Task 6 Fix 3): when it EQUALS the error's own session AND `state` is
/// `NotLoaded`, the suggestion is suppressed. `NotLoaded` is the only kind where the premise
/// actually holds: `ReplState::set_session` only runs on a SUCCESSFUL `session/create`/
/// `session/resume` (see session.rs), so the current session can equal a `NotLoaded`-failing
/// one only through `resume <that id>` having just produced this very error — printing `→
/// resume <id>` right under a `resume <id>` that just failed with exactly that error would
/// tell the user to retry the command that just didn't work.
///
/// `Poisoned`, by contrast, is NOT suppressed even when `session` matches — the original
/// (Task 6, pre-Fix-3) version suppressed both kinds identically, which was wrong: a plain
/// `say`/`context` on the session the REPL is ALREADY sitting on can itself return `Poisoned`
/// (the session was fine when it was resumed; something broke it since), and `resume` is the
/// documented recovery for exactly that ("reload to converge" — docs/design/cli-crate.md §8).
/// Suppressing it there would hide the one command that fixes the problem.
pub fn render_error(err: &RpcError, session: Option<&str>) -> String {
    let Some(data) = &err.data else {
        // Envelope-level failure (parse/invalid-request/method-not-found/invalid-params): no
        // typed `ErrorData` to match on at all.
        return format!("{ERR}{} {}\n", err.code, err.message);
    };

    match data {
        // "others" (brief table): code + kind + message, nothing more implied.
        ErrorData::NotInitialized => {
            format!("{ERR}{} not_initialized\n   {}\n", err.code, err.message)
        }
        ErrorData::BadFrame { .. } => {
            format!("{ERR}{} bad_frame\n   {}\n", err.code, err.message)
        }
        ErrorData::VersionMismatch { .. } => {
            format!("{ERR}{} version_mismatch\n   {}\n", err.code, err.message)
        }
        ErrorData::Storage { .. } => {
            format!("{ERR}{} storage\n   {}\n", err.code, err.message)
        }
        ErrorData::Subscription { .. } => {
            format!("{ERR}{} subscription\n   {}\n", err.code, err.message)
        }
        ErrorData::Approval { .. } => {
            format!("{ERR}{} approval\n   {}\n", err.code, err.message)
        }
        // The ask_user spec (2026-10-06): a compile-forced arm; the code is `approval`'s.
        ErrorData::Question { .. } => {
            format!("{ERR}{} question\n   {}\n", err.code, err.message)
        }
        ErrorData::NotYetServed { capability } => format!(
            "{ERR}{} not_yet_served\n   capability: {}\n   this build has no agent loop yet\n",
            err.code,
            capability_tag(*capability),
        ),
        ErrorData::UnknownSeq { seqs, .. } => {
            let missing = seqs
                .iter()
                .map(|s| s.0.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            format!("{ERR}{} unknown_seq\n   missing: {missing}\n", err.code)
        }
        // Server-split protocol additions (server-crate.md §6.4.7), rendered in the plain
        // code + kind + message shape. Live since the §6.4 split landed (2026-08-22): an
        // idle `turn/steer`/`turn/interrupt` answers `no_active_turn`, a drain-mode
        // mismatch `steer_rejected` (§6.4.4/§6.4.5b).
        ErrorData::NoActiveTurn { .. } => {
            format!("{ERR}{} no_active_turn\n   {}\n", err.code, err.message)
        }
        // concurrent-turns-plan.md Task 6 (docs/design/concurrent-turns.md §4.3): the exact
        // inverse of `no_active_turn` — the session exists and is BUSY. `message` carries the
        // bound when the refusal was `[concurrency] max_turns` (`RpcError::message`'s own doc:
        // never machine-matched), so it renders the same plain code + kind + message shape.
        ErrorData::TurnInFlight { .. } => {
            format!("{ERR}{} turn_in_flight\n   {}\n", err.code, err.message)
        }
        ErrorData::SteerRejected { .. } => {
            format!("{ERR}{} steer_rejected\n   {}\n", err.code, err.message)
        }
        ErrorData::AppendRejected { error, .. } => format!(
            "{ERR}{} append_rejected\n   {}\n   {error}\n",
            err.code,
            append_error_tag(error),
        ),
        ErrorData::RecoveryFailed { violations, .. } => {
            let mut out = format!("{ERR}{} recovery_failed\n", err.code);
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
                session_error_kind_tag(*state),
                err.message,
            );
            // NEGATIVE RULE: `Unknown` never suggests `resume` — `resume` runs crash recovery,
            // and offering it for a session that does not exist on disk invites a client to
            // mutate a log it only meant to read (server spec §5.3).
            if matches!(
                state,
                SessionErrorKind::NotLoaded | SessionErrorKind::Poisoned
            ) {
                // `err_session` — not `session` — names the id: see the parameter's doc
                // comment above for why the precedence is inverted. `session` itself is
                // consulted here only to suppress the suggestion when it names the same
                // session as the error AND the error is `NotLoaded` — see that same doc
                // comment for why `Poisoned` is deliberately excluded (Task 6 Fix 3).
                let id = err_session.as_str();
                let suppress = session == Some(id) && matches!(state, SessionErrorKind::NotLoaded);
                if !suppress {
                    out.push_str(&format!("   {ARROW}resume {id}\n"));
                }
            }
            out
        }
        // Task 15: same shape as `unknown_seq` — "the thing asked for does not exist".
        ErrorData::UnknownBlob { hash } => {
            format!(
                "{ERR}{} unknown_blob\n   hash: {}\n",
                err.code,
                hash.as_str()
            )
        }
        // diffs-plan.md Task 8: the REPL is the conformance tool (cli-crate.md §4.1) and
        // pins every wire kind regardless of whether any built-in command issues `turn/diff`
        // yet — no REPL verb lands with this task (web-client.md §10.4's ruling: "the REPL
        // gains no diff command here").
        ErrorData::NoSnapshot { turn, reason, .. } => {
            format!(
                "{ERR}{} no_snapshot\n   turn {}: {reason:?}\n",
                err.code, turn.0
            )
        }
        // Task 11 (skills-plan.md), skills.md §7.2: `known` is the "did you mean" list a
        // fresh scan just found — shown so the user does not have to re-ask.
        ErrorData::UnknownSkill { name, known } => {
            format!(
                "{ERR}{} unknown_skill\n   skill {name:?} not found\n   known: {}\n",
                err.code,
                known.join(", ")
            )
        }
        ErrorData::SkillUnreadable { name, reason } => {
            format!(
                "{ERR}{} skill_unreadable\n   skill {name:?}: {reason}\n",
                err.code
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use hephaestus_events::{
        BlobHash, EventBody, JournalEvent, LogViolation, Seq, SessionId, StepId, SurfaceEvent,
        Timestamp, ToolCallId, TurnId, TurnTrigger, UserMessage, UserOrigin,
    };
    use hephaestus_protocol::{ApprovalId, ApprovalPrompt, ContextNodeView, VersionKind};

    use super::*;

    // --- `models/list`, spec §4.2 (Task 9) ---------------------------------------------

    #[test]
    fn render_models_marks_the_first_entry_default_and_renders_every_field() {
        let models = vec![
            ModelProfileView {
                name: "sonnet".to_string(),
                model_tag: "claude-sonnet-4-5".to_string(),
                dialect: "anthropic".to_string(),
                base_url: "https://api.anthropic.com".to_string(),
                efforts: Vec::new(),
                default_effort: None,
            },
            ModelProfileView {
                name: "local".to_string(),
                model_tag: "qwen3:8b".to_string(),
                dialect: "openai".to_string(),
                base_url: "http://127.0.0.1:11434".to_string(),
                efforts: Vec::new(),
                default_effort: None,
            },
        ];
        let rendered = render_models(&models);
        assert_eq!(
            rendered,
            "sonnet (default)  model_tag=claude-sonnet-4-5  dialect=anthropic  \
             base_url=https://api.anthropic.com\n\
             local  model_tag=qwen3:8b  dialect=openai  base_url=http://127.0.0.1:11434\n"
        );
    }

    #[test]
    fn render_models_renders_the_honest_empty_roster() {
        assert_eq!(render_models(&[]), "(no provider configured — no models)\n");
    }

    // --- `skills`, skills.md §10.3 (plan Task 15) ---------------------------------------

    // Plan Task 15 test (2): the rendered `skills` output shows skipped entries and their
    // reasons — the REPL is the conformance tool, so it must be able to *show* the honesty
    // vocabulary (skills.md §2.5), not just carry it. `skill/list` (Task 11/12) does not
    // exist yet, so this feeds `render_skills` a populated view directly, proving the
    // renderer's shape ahead of the real response that will one day build one.
    #[test]
    fn render_skills_shows_available_and_skipped_with_their_reasons() {
        let view = SkillsView {
            available: vec![SkillSummary {
                name: "code-review".to_string(),
                description: "Review a diff for correctness bugs.".to_string(),
            }],
            skipped: vec![SkippedSkillSummary {
                name: "broken-one".to_string(),
                reason: "malformed frontmatter".to_string(),
            }],
        };
        let rendered = render_skills(&view);
        assert!(rendered.contains("code-review"), "{rendered}");
        assert!(rendered.contains("Review a diff"), "{rendered}");
        assert!(rendered.contains("broken-one"), "{rendered}");
        assert!(rendered.contains("malformed frontmatter"), "{rendered}");
    }

    // Task 15's honest placeholder: with no `skill/list` yet, `repl.rs` always calls this
    // with the empty default — rendered as a plain statement of that fact, not an empty
    // list that would look like a directory with no skills in it.
    #[test]
    fn render_skills_renders_the_honest_empty_placeholder() {
        let rendered = render_skills(&SkillsView::default());
        assert!(rendered.contains("no skills known"), "{rendered}");
    }

    // --- ContentBlock::Image, spec §2.7 rows 6 and 7 -----------------------------------

    #[test]
    fn content_text_names_an_image_without_rendering_it() {
        let blocks = vec![ContentBlock::Image {
            hash: BlobHash::new("9f2b"),
            mime: "image/png".to_string(),
            width: 1024,
            height: 640,
        }];
        assert_eq!(content_text(&blocks), "[image 1024×640 image/png]");
    }

    #[test]
    fn format_content_blocks_shows_the_wire_fact_for_an_image() {
        let blocks = vec![ContentBlock::Image {
            hash: BlobHash::new("9f2b"),
            mime: "image/png".to_string(),
            width: 1024,
            height: 640,
        }];
        assert_eq!(
            format_content_blocks(&blocks),
            "[image image/png 1024x640 9f2b]"
        );
    }

    // --- Fixture builders -------------------------------------------------------------

    fn context_two_nodes() -> ContextView {
        ContextView {
            system_prompt: Some("you are a helpful agent".to_string()),
            tools: vec![],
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
                    shadowed: false,
                    body: NodeBody::Assistant {
                        content: vec![ContentBlock::text("on it")],
                        calls: vec![],
                    },
                },
            ],
            replace_generation: 0,
        }
    }

    fn context_empty() -> ContextView {
        ContextView {
            system_prompt: None,
            tools: vec![],
            nodes: vec![],
            replace_generation: 0,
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

    fn unknown_session_error() -> RpcError {
        RpcError::from_data(
            ErrorData::Session {
                session: SessionId::new("s1"),
                state: SessionErrorKind::Unknown,
            },
            "session s1: Unknown",
        )
    }

    fn poisoned_error() -> RpcError {
        RpcError::from_data(
            ErrorData::Session {
                session: SessionId::new("s1"),
                state: SessionErrorKind::Poisoned,
            },
            "session poisoned: underlying rusqlite error: no such table: sessions",
        )
    }

    fn append_rejected_error() -> RpcError {
        RpcError::from_data(
            ErrorData::AppendRejected {
                session: SessionId::new("s1"),
                error: AppendError::PreambleAlreadyPresent,
            },
            "append rejected: preamble already present",
        )
    }

    /// One value of every `ErrorData` variant — mirrors
    /// `hephaestus_protocol::error::tests::all_error_data`, built the same typed way.
    fn all_error_data_variants() -> Vec<RpcError> {
        vec![
            RpcError::from_data(ErrorData::NotInitialized, "m"),
            RpcError::from_data(
                ErrorData::BadFrame {
                    detail: "bad frame".to_string(),
                },
                "m",
            ),
            RpcError::from_data(
                ErrorData::NotYetServed {
                    capability: Capability::TurnExecution,
                },
                "m",
            ),
            unknown_session_error(),
            RpcError::from_data(
                ErrorData::VersionMismatch {
                    which: VersionKind::Protocol,
                    found: 1,
                    expected: 0,
                },
                "m",
            ),
            append_rejected_error(),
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
                    approval: ApprovalId(1),
                },
                "m",
            ),
            RpcError::from_data(
                ErrorData::UnknownSeq {
                    session: SessionId::new("s1"),
                    seqs: vec![Seq(3), Seq(7)],
                },
                "m",
            ),
        ]
    }

    fn session_summary() -> SessionSummary {
        SessionSummary {
            id: SessionId::new("s1"),
            cwd: "/tmp/proj".to_string(),
            model: "claude".to_string(),
            created_at: Timestamp(0),
            updated_at: Timestamp(1),
            next_seq: Seq(2),
            closed: false,
            parent: None,
            forked_from: None,
            last_turn: Some(TurnId(1)),
            last_step: Some(StepId::new(1, 0)),
            hidden: false,
            context_window: None,
            title: None,
            mode: None,
        }
    }

    fn repair_actions() -> Vec<RepairAction> {
        vec![
            RepairAction::SyntheticResult {
                call: ToolCallId::new("t1"),
                seq: Seq(3),
            },
            RepairAction::UndispatchedCall {
                call: ToolCallId::new("t2"),
                skip_seq: Seq(4),
                result_seq: Seq(5),
            },
        ]
    }

    fn surface_event() -> Event {
        Event {
            seq: Seq(4),
            session: SessionId::new("s1"),
            at: Timestamp(0),
            body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("fix the failing test")],
            })),
        }
    }

    fn journal_event() -> Event {
        Event {
            seq: Seq(5),
            session: SessionId::new("s1"),
            at: Timestamp(1),
            body: EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(0),
                trigger: TurnTrigger::UserInput,
            }),
        }
    }

    fn event_notification() -> Notification {
        Notification::Event {
            session: SessionId::new("s1"),
            event: surface_event(),
        }
    }

    fn approval_notification() -> Notification {
        Notification::ApprovalRequest {
            approval: ApprovalId(1),
            session: SessionId::new("s1"),
            request: ApprovalPrompt {
                check_mismatch: None,
                matched_check: None,
                call: ToolCallId::new("t1"),
                name: "bash".to_string(),
                args: serde_json::json!({ "command": "echo hi" }),
                summary: "do a thing".to_string(),
                policy: "policy-x".to_string(),
            },
        }
    }

    fn resolved_notification() -> Notification {
        Notification::ApprovalResolved {
            approval: ApprovalId(1),
            session: SessionId::new("s1"),
        }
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

    /// `ErrorData::Session` always names the session the failure was ABOUT; `session` (the
    /// caller's current-session parameter) is merely where the REPL happens to be. When they
    /// differ, the suggestion must name the error's own session — `resume s2` would be a valid
    /// command pointing at the wrong log.
    #[test]
    fn suggestion_names_the_errors_session_not_the_current_one() {
        let err = RpcError::from_data(
            ErrorData::Session {
                session: SessionId::new("s1"),
                state: SessionErrorKind::NotLoaded,
            },
            "session s1 exists on disk but is not resident",
        );
        let out = render_error(&err, Some("s2"));
        assert!(out.contains("resume s1"), "{out}");
        assert!(!out.contains("s2"), "{out}");
    }

    /// Task 6 (narrowed by Fix 3): the `session` parameter's genuine use — see
    /// `render_error`'s doc comment. When the REPL's current session IS the one `NotLoaded`
    /// error is about, the only way to reach this call is `resume <id>` having just failed
    /// with exactly this error, so the suggestion would be advising a retry of the command
    /// that just failed.
    #[test]
    fn suggestion_suppressed_when_it_matches_the_current_session() {
        let out = render_error(&not_loaded_error(), Some("s1"));
        assert!(!out.contains('→'), "{out}");
        assert!(!out.contains("resume"), "{out}");
        // The rest of the error still renders — only the suggestion is suppressed.
        assert!(out.contains("session/not_loaded"), "{out}");
    }

    /// Task 6 Fix 3 (RED against the pre-fix code, which suppressed both `NotLoaded` and
    /// `Poisoned` identically once `session` matched): a plain `say`/`context` on the session
    /// the REPL is already sitting on can itself return `Poisoned` — it did not just come from
    /// a `resume` that failed the same way `NotLoaded` requires — so `resume` is genuinely new,
    /// actionable information here and must NOT be suppressed even though `session` names the
    /// same id the error is about.
    #[test]
    fn poisoned_still_suggests_resume_when_it_matches_the_current_session() {
        let out = render_error(&poisoned_error(), Some("s1"));
        assert!(out.contains("→ resume s1"), "{out}");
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
        assert!(render_notification(&resolved_notification()).starts_with(NOTE));
    }

    #[test]
    fn resolved_notification_names_the_frame() {
        let out = render_notification(&resolved_notification());
        assert!(out.contains("approval 1"), "{out}");
        assert!(out.contains("resolved"), "{out}");
        // Thin by design: no outcome word (allowed/denied/timed out) appears — that decision
        // already rendered when `ApprovalDecided` streamed by, and this frame carries none.
        for word in ["allow", "deny", "timed out", "cancelled"] {
            assert!(!out.to_lowercase().contains(word), "{out}");
        }
    }

    #[test]
    fn event_notification_shows_seq_and_kind() {
        let out = render_notification(&event_notification());
        assert!(out.contains("seq 4"), "{out}");
        assert!(out.contains("user_message"), "{out}");
    }

    // Task 6 last-fix-batch, Fix 2 (RED against pre-fix code): `render_event` renders a surface
    // event as a header line PLUS an indented body line carrying the actual content
    // (`render_event`'s own doc comment, plan amendment f2101d1). `render_notification` used to
    // prepend `NOTE` only to the whole `render_event` output as one `format!` — which prefixes
    // just the FIRST line; the body line that follows starts at column 0, unprefixed. That
    // breaks §5.1's greppable-prefix rule: `grep '··'` on a piped transcript would show the
    // header but silently drop the surface content sitting right under it. Every line of a
    // notification's rendered body must start with `NOTE`, not just its first.
    #[test]
    fn surface_notification_prefixes_every_line() {
        let out = render_notification(&event_notification());
        assert!(
            out.lines().count() >= 2,
            "a surface event notification must have a header line and a body line: {out:?}"
        );
        for line in out.lines() {
            assert!(
                line.starts_with(NOTE),
                "every line of a surface-event notification must start with the NOTE prefix: \
                 {line:?} in {out:?}"
            );
        }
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

    /// Test 11 (amended brief, f2101d1): the two functions the first attempt could not
    /// compile. One surface event, one journal event, both built with typed constructors — a
    /// test built from hand-written JSON would pass against the structural implementation
    /// this task exists to replace, so these are real `Event` values, matched through
    /// `Event::kind()`. Tightened past "seq and kind": the header must carry the family tag
    /// (`surface/`/`journal/`) and, for the surface event, its §8 coordinates — a plain
    /// `contains("user_message")` is satisfied by a one-line render that drops everything
    /// `seq <n>` exists to resolve (see `surface_events_render_their_body` for the assertion
    /// that actually catches that regression).
    #[test]
    fn events_render_typed() {
        let surface_line = render_event(&surface_event());
        assert!(surface_line.contains("seq 4"), "{surface_line}");
        assert!(
            surface_line.contains("surface/user_message"),
            "{surface_line}"
        );
        assert!(surface_line.contains("step (0,0)"), "{surface_line}");
        assert!(surface_line.contains("slot 0"), "{surface_line}");
        assert!(surface_line.contains("origin human"), "{surface_line}");

        let journal_line = render_event(&journal_event());
        assert!(journal_line.contains("seq 5"), "{journal_line}");
        assert!(
            journal_line.contains("journal/turn_started"),
            "{journal_line}"
        );

        // Surface events now render header + body (two lines); journal events stay one line.
        let both = render_events(&[surface_event(), journal_event()]);
        let lines: Vec<&str> = both.lines().collect();
        assert_eq!(lines.len(), 3, "{both}");
        assert!(lines[0].contains("seq 4"), "{both}");
        assert!(lines[1].contains("content:"), "{both}");
        assert!(lines[2].contains("seq 5"), "{both}");
    }

    /// Test 11b (f2101d1): the provenance-walk test. `context` prints this same event's node
    /// as `key  role  seq <source>` plus its content — `source` is the input to `seq <n>`
    /// (§5.2), so `render_event` must show at least as much as that context line, or the walk
    /// resolves nothing. First: the §8 shape directly (step, slot, origin, content text).
    /// Second, the assertion with teeth: every substantive token of the context line
    /// reappears in `render_event`'s output. A bare `contains()` against the whole multi-line
    /// context block would pass against the pre-fix one-liner too, since some of that block's
    /// own words ("seq 4", "user…") already show up in unrelated output — that is exactly how
    /// six review gates missed it. Tokenizing and checking each one is what gives the
    /// assertion teeth: RED against the pre-fix one-liner (verified before this fix landed —
    /// see the CLI Task 6 report), GREEN only once the body line actually carries the
    /// content.
    #[test]
    fn surface_events_render_their_body() {
        let out = render_event(&surface_event());
        assert!(out.contains("step (0,0)"), "{out}");
        assert!(out.contains("slot 0"), "{out}");
        assert!(out.contains("origin human"), "{out}");
        assert!(out.contains("fix the failing test"), "{out}");

        // The same event's node, as `context` would show it.
        let ctx = ContextView {
            system_prompt: None,
            tools: vec![],
            nodes: vec![ContextNodeView {
                key: SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0),
                source: Seq(4),
                shadowed: false,
                body: NodeBody::User {
                    content: vec![ContentBlock::text("fix the failing test")],
                },
            }],
            replace_generation: 0,
        };
        let ctx_out = render_context(&ctx);
        // `render_context` brackets each node in blank lines (system/tools, then the node,
        // then the footer) — the middle segment is exactly the two lines `context` printed
        // for this node, nothing else.
        let node_segment = ctx_out
            .split("\n\n")
            .nth(1)
            .expect("render_context emits a blank-line-delimited node segment");

        for token in substantive_tokens(node_segment) {
            assert!(
                out.contains(token),
                "render_event output is missing context token {token:?} — \
                 context segment: {node_segment:?}, render_event output: {out:?}"
            );
        }
    }

    /// Alphanumeric runs from `line`, minus the lane tag. Lane is structurally implied by the
    /// surface variant (`SurfaceEvent::op()` fixes `UserMessage` to `Lane::Prelude` — it is
    /// never data the event itself carries), and §8's shown `seq <n>` shape for `UserMessage`
    /// omits it accordingly; every other token `context` prints for this node is real event
    /// data and must reappear.
    fn substantive_tokens(line: &str) -> Vec<&str> {
        line.split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty() && *t != "prelude")
            .collect()
    }

    /// Test 12 (amended brief).
    #[test]
    fn empty_event_slice_renders_nothing_alarming() {
        let out = render_events(&[]);
        assert_eq!(out.lines().count(), 1, "{out}");
        assert!(!out.contains("panic"), "{out}");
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
            render_notification(&resolved_notification()),
            render_capabilities(&Capabilities::v1_without_loop()),
            render_event(&surface_event()),
            render_events(&[surface_event(), journal_event()]),
            render_events(&[]),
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
