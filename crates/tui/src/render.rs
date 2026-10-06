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
//! system (spec §5.5) — since the "Restyle — The Ledger and the Forge" amendment, that one
//! palette is [`crate::theme`]'s "iron at night", not the earlier named-terminal-color set;
//! see that module's top doc comment for why the reversal from named colors to truecolor RGB
//! was made deliberately rather than by drift.
//!
//! **No wildcard arm on `SurfaceEvent`** (spec §6, workspace invariant): every function
//! below that looks at a `SurfaceEvent` matches all five variants by name, so a sixth
//! variant upstream breaks this crate's compile — the closed surface doing its job at the
//! far end of the wire. The census test pins the count against `SurfaceEvent::VARIANTS`.
//! Journal events render one line via [`JournalEvent::kind`], itself an exhaustive
//! no-wildcard match in `hephaestus-events` — spec §6's "every journal event kind" is
//! discharged there, where a new journal variant already fails to compile.

use hephaestus_events::{
    AppendError, CompactionStrategy, ContentBlock, DrainMode, ErrorClass, Event, EventBody,
    JournalEvent, Lane, NodeBody, PermissionMode, Seq, SessionId, Shadow, ShadowCause, ShadowOp,
    ShadowReplacement, StepId, StopReason, SurfaceEvent, SurfaceKey, SyntheticReason, ToolOutcome,
    TurnEndReason, TurnId, UserOrigin,
};
use hephaestus_protocol::{
    Capability, CompactionOutcome, CompactionUnavailable, ContextView, ErrorData, RepairAction,
    RpcError, SessionErrorKind,
};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use crate::chat::{ChatItem, EchoState, ToolCard, ToolCardState};
use crate::theme;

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
    /// A turn is running for the active session — `App::turn`'s own `TurnState::Running`,
    /// anchored to this session's `TurnStarted`/`TurnEnded` rather than to the (acceptance-
    /// time) `turn/submit` response (concurrent-turns-plan.md Task 12, tui-crate.md §15): the
    /// turn's own `stream/event`s arrive and render live, one at a time, not as a post-turn
    /// burst (server spec §6.4.2).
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
// The palette — ONE deliberate set of colors, defined once, no theme system (spec §5.5
// (v2): a theme system with one theme is scaffolding; pi ships hot-reloading themes for
// its from-scratch TUI — reports/pi.md §7 — and that is exactly the machinery v2 defers).
// Since the "Restyle — The Ledger and the Forge" amendment (docs/design/tui-crate.md), every
// colour, style, and glyph lives in `crate::theme` — see that module's top doc comment for the
// full argument (named colors traded for truecolor RGB, deliberately, to match the web
// client's exact hexes). Roles are told apart by colour, the medium the REPL refused and the
// TUI is allowed (spec §6); `dim`/`error_style`/`hint_style` below are thin, semantically-
// named wrappers over `theme`'s roles, kept local so call sites read `dim()` rather than
// `theme::dim()` at every one of their ~50 uses.
// ---------------------------------------------------------------------------------------

/// The dim style for structural chrome: `seq` numbers, journal lines, labels, notices —
/// [`theme::dim`].
pub(crate) fn dim() -> Style {
    theme::dim()
}

/// Per-role colour for a surface kind's header tag in the low-level `/context`/`/wire`
/// inspector. All five variants named — no wildcard (spec §6). This is the one place the
/// heat/steel rule is deliberately relaxed (`theme`'s top doc comment): these five colours
/// distinguish *participants*, not *states*, so the palette's roles are reused as labels
/// rather than as heat-vs-steel judgments — steel for the two structural roles (the system
/// prompt, the human), heat for the assistant's own turn, heat's paler core for what a tool
/// handed back, and muted for what history has shadowed away.
fn surface_style(surface: &SurfaceEvent) -> Style {
    match surface {
        SurfaceEvent::Preamble(_) => theme::steel(),
        SurfaceEvent::UserMessage(_) => theme::steel(),
        SurfaceEvent::AssistantMessage(_) => theme::heat(),
        SurfaceEvent::ToolResult(_) => Style::new().fg(theme::HEAT_CORE),
        SurfaceEvent::Shadow(_) => theme::muted(),
    }
}

/// The style for error headers and detail lines — [`theme::bad`].
fn error_style() -> Style {
    theme::bad()
}

/// The style for `→ …` recovery hints (cli spec §5.3's suggestion marker, kept verbatim) —
/// steel: naming what a person could do next is guidance, not something happening right now
/// (the heat/steel rule, `theme`'s top doc comment).
fn hint_style() -> Style {
    theme::steel()
}

/// A [`PermissionMode`]'s short label — permission-modes.md §12.1's own chip vocabulary
/// (lowercase, mono: "ask"/"plan"), shared by the status line's mode segment and the
/// transcript's `ModeChanged` row so the two surfaces cannot drift into naming the same mode
/// two different ways. Exhaustive, no wildcard (workspace invariant): a third arm is a
/// compile error here, the same way `permission-modes.md` §12.2's own trigger for a `/mode`
/// command reads it.
fn mode_label(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Ask => "ask",
        PermissionMode::Plan => "plan",
        PermissionMode::Auto => "auto",
    }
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

/// `DrainMode`'s wire tag — used by the `SteerRejected` rendering, which must name BOTH
/// modes (server-crate.md §6.4.5b: refusal, not reinterpretation).
fn drain_mode_tag(mode: DrainMode) -> &'static str {
    match mode {
        DrainMode::All => "all",
        DrainMode::OneAtATime => "one_at_a_time",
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
        // skills-plan.md Task 7 (docs/design/skills.md §4.4): the minimal forced arm. Task
        // 14 built the full collapsed skill-catalog/expansion render on top of this tag —
        // see `skill_note_label` below.
        UserOrigin::Skill => "skill",
    }
}

/// The collapsed one-line summary for a `UserOrigin::Skill` origin note (skills.md §10.1,
/// plan Task 14): `skill: <name> (<size>)` for one expanded body — the `name` pulled off
/// the `<skill name="…" path="…">` wrapper §5.3 wraps it in — or `skill catalog (<size>)`
/// for the one `<available_skills>` message §4.3 renders (which carries no such wrapper).
/// `text` is the message's FULL content either way; this is a summary line, not a
/// truncation of anything the app discards.
fn skill_note_label(text: &str) -> String {
    let size = format_kb(text.len());
    match skill_name_from_wrapper(text) {
        Some(name) => format!("skill: {name} ({size})"),
        None => format!("skill catalog ({size})"),
    }
}

/// The collapsed one-line summary for the one `UserOrigin::Synthetic` message that is the MCP tool
/// catalog (docs/design/mcp.md §15.2): `MCP tools (<size>)`. The message is recognized by origin AND
/// by its text opening with `<available_mcp_tools>` — the tag `core`'s `MCP_CATALOG_OPEN_TAG` spells,
/// repeated here because this crate may not depend on `core` — so every other synthetic note (a mode
/// line, a hook's context) keeps the generic first-line rendering, and `None` says so. The size is
/// the whole message's, the figure `web/`'s `mcpToolsNoteLabel` computes the same way.
fn mcp_tools_note_label(origin: UserOrigin, text: &str) -> Option<String> {
    (origin == UserOrigin::Synthetic && text.starts_with("<available_mcp_tools>"))
        .then(|| format!("MCP tools ({})", format_kb(text.len())))
}

/// Pulls `name` out of a `<skill name="…" …>` wrapper's opening tag. `None` for anything
/// else (the catalog message, or a malformed wrapper) — callers treat that as "not a named
/// body" rather than guessing at one.
fn skill_name_from_wrapper(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("<skill ")?.strip_prefix("name=\"")?;
    let end = rest.find('"')?;
    Some(&rest[..end])
}

/// A byte count as `"N.N KB"` (skills.md §10.1's own `2.1 KB` example) — one decimal place,
/// binary kilobytes (1024).
fn format_kb(bytes: usize) -> String {
    format!("{:.1} KB", bytes as f64 / 1024.0)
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

/// `TurnEndReason`'s wire tag. Public because this crate's own `chat.rs` renders the streamed
/// `TurnEnded` journal event through it (spec §5 (v2): a turn that ended by anything other than
/// completion says so) — `Response::TurnSubmitted` used to carry a `reason` field too and
/// destructure through this same tag, but concurrent-turns-plan.md Task 6 dropped that field
/// entirely (concurrent-turns.md §2.2, §8.1); the journal event is the one place left that
/// needs this vocabulary.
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

/// `CompactionStrategy`'s wire tag — the exact string
/// `web/src/wire/generated/CompactionStrategy.ts` serializes
/// (`#[serde(rename_all = "snake_case")]`), the same vocabulary `shadow_cause_tag` and
/// `turn_end_reason_tag` use. Public: [`compaction_outcome_sentence`] is called from `app.rs`
/// (compaction-plan.md Task 13), the same shape [`turn_end_reason_tag`] already has.
pub fn compaction_strategy_tag(strategy: CompactionStrategy) -> &'static str {
    match strategy {
        CompactionStrategy::Prune => "prune",
        CompactionStrategy::Summarize => "summarize",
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

/// The short human endpoint label a [`hephaestus_protocol::ModelProfileView`] renders as:
/// `"{dialect} · {host}"`, e.g. `"openai · 127.0.0.1:11434"` — the dialect word plus
/// `base_url` with its scheme stripped (a plain `split_once("://")`; the label is cosmetic,
/// so no url crate). Moved here from `cli::main` (Ruling D2, Task 10): the rendered label is
/// the client's to build, not the server's to decide — `ModelProfileView` carries only
/// `dialect`/`base_url`, and a browser client wants a different label than this one.
pub fn endpoint_label(dialect: &str, base_url: &str) -> String {
    let host = base_url
        .split_once("://")
        .map_or(base_url, |(_, host)| host);
    format!("{dialect} · {host}")
}

/// `SessionErrorKind`'s wire tag.
fn session_error_kind_tag(kind: SessionErrorKind) -> &'static str {
    match kind {
        SessionErrorKind::Unknown => "unknown",
        SessionErrorKind::Exists => "exists",
        SessionErrorKind::Closed => "closed",
        SessionErrorKind::Poisoned => "poisoned",
        SessionErrorKind::NotLoaded => "not_loaded",
        SessionErrorKind::Hidden => "hidden",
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
            // Names the block, does not render it — the bytes are not here to render (spec
            // §2.2); the chat view's own image affordance is Task 19.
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

/// Content blocks as `[<tag> "<text>", …]` — cli spec §8's `content:` shape; `{:?}` supplies
/// the quoting/escaping.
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
            Span::styled(node_role(&node.body).to_string(), theme::steel()),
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

    // The whole repairs block is dim (spec §5 (v2)): recovery bookkeeping, not an alarm.
    let mut lines = vec![Line::from(Span::styled("repaired:", dim()))];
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
        lines.push(Line::from(Span::styled(text, dim())));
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
    /// The bad-red header line: `✗ error <code> <kind>` (spec §5 (v2): errors carry the same
    /// bad color and glyph the failed tool card already taught).
    fn header(code: i32, kind: &str) -> Line<'static> {
        Line::from(Span::styled(
            format!("✗ error {code} {kind}"),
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
            format!("✗ error {} {}", error.code, error.message),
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
        // The ask_user spec (2026-10-06): a compile-forced arm; the code is `approval`'s.
        ErrorData::Question { .. } => {
            vec![
                header(error.code, "question"),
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
        // Server-split protocol additions (server-crate.md §6.4.7), reachable as of
        // 2026-08-22 — this client now sends all three control frames.
        ErrorData::NoActiveTurn { .. } => vec![
            header(error.code, "no_active_turn"),
            detail(error.message.clone()),
        ],
        // concurrent-turns-plan.md Task 6 (docs/design/concurrent-turns.md §4.3): the exact
        // inverse of `NoActiveTurn` — the session exists and is BUSY. `message` carries the
        // bound when the refusal was `[concurrency] max_turns`, not the typed data
        // (`RpcError::message`'s own doc: never machine-matched), so it is rendered the same
        // way `NoActiveTurn`'s is.
        ErrorData::TurnInFlight { .. } => vec![
            header(error.code, "turn_in_flight"),
            detail(error.message.clone()),
        ],
        // BOTH modes, from the typed data — never from the server's prose. §6.4.5b refuses
        // rather than reinterprets precisely so the client can say what was asked and what
        // the session is configured with; rendering only `message` would throw that away.
        ErrorData::SteerRejected {
            requested,
            configured,
            ..
        } => vec![
            header(error.code, "steer_rejected"),
            detail(error.message.clone()),
            detail(format!(
                "requested drain {} · session configured {}",
                drain_mode_tag(*requested),
                drain_mode_tag(*configured)
            )),
        ],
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
        // Task 15: same shape as `UnknownSeq` — "the thing asked for does not exist".
        ErrorData::UnknownBlob { hash } => vec![
            header(error.code, "unknown_blob"),
            detail(format!("hash: {}", hash.as_str())),
        ],
        // diffs-plan.md Task 8: no TUI diff view lands with this task (diffs.md §7 predicts
        // zero `crates/tui/` lines from the panel itself), but `ErrorData` is exhaustive over
        // every wire kind regardless of which client issues the method — the REPL's
        // conformance-tool stance, kept here too.
        ErrorData::NoSnapshot { turn, reason, .. } => vec![
            header(error.code, "no_snapshot"),
            detail(format!("turn {}: {reason:?}", turn.0)),
        ],
        // Task 11 (skills-plan.md), skills.md §7.2: `known` is the "did you mean" list a
        // fresh scan just found — shown so the user does not have to re-ask.
        ErrorData::UnknownSkill { name, known } => vec![
            header(error.code, "unknown_skill"),
            detail(format!("skill {name:?} not found")),
            detail(format!("known: {}", known.join(", "))),
        ],
        ErrorData::SkillUnreadable { name, reason } => vec![
            header(error.code, "skill_unreadable"),
            detail(format!("skill {name:?}: {reason}")),
        ],
    }
}

// ---------------------------------------------------------------------------------------
// Chat items (spec tui-crate.md §5 (v2))
// ---------------------------------------------------------------------------------------

/// The glyph a resolved-Ok card carries (spec §5 (v2)'s `✓ bash cargo test`) — [`theme::GLYPH_OK`].
const CARD_OK: &str = theme::GLYPH_OK;
/// The glyph a failed card carries (`✗ bash …`, message red beneath) — [`theme::GLYPH_FAILED`].
const CARD_FAILED: &str = theme::GLYPH_FAILED;
/// The glyph a skipped (synthetic) card carries (`⊘ name — skipped: <reason>`) —
/// [`theme::GLYPH_SKIPPED`].
const CARD_SKIPPED: &str = theme::GLYPH_SKIPPED;
/// The glyph a still-running card carries — the first braille-spinner frame, static on the
/// card itself (the status bar owns the animated spinner; spec §5 (v2)) —
/// [`theme::GLYPH_RUNNING`].
const CARD_RUNNING: &str = theme::GLYPH_RUNNING;

/// Thousands-grouped decimal rendering for a token count — "1,200", not "1200" (defect fix,
/// 2026-09-02) — matching `web/src/ui/Transcript.tsx`'s `Intl`-backed `toLocaleString("en-US")`
/// so the two clients render the exact same digits. No new dependency: digit-by-digit grouping
/// is a five-line function, not worth a crate (`EXTERNAL["tui"]` stays untouched).
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `ShadowCause` -> the compacted row's human sentence (defect fix, 2026-09-02: compaction.md
/// §9.1's row must say what left the model's view in a reader's own words, not this crate's own
/// log vocabulary — no "node(s)", no "shadow"). `Pruning` names what happened to the reader's
/// own tool outputs; `Summary` names the model and the before -> after token delta, grouped for
/// readability. `OversizedOutput` — the pre-existing, unrelated mid-turn eviction cause — keeps
/// its own pre-existing wording untouched; it was never the jargon this fix is about. Mirrors
/// `web/src/ui/Transcript.tsx`'s `causeText` VERBATIM, cause for cause, so both clients say the
/// exact same thing.
fn shadow_cause_detail(cause: &ShadowCause) -> String {
    match cause {
        ShadowCause::Pruning { nodes_pruned } => format!(
            "{nodes_pruned} tool output{} trimmed",
            if *nodes_pruned == 1 { "" } else { "s" }
        ),
        ShadowCause::Summary {
            model,
            tokens_before,
            tokens_after,
        } => format!(
            "summarized by {model} ({} → {} tokens)",
            grouped(*tokens_before),
            grouped(*tokens_after)
        ),
        ShadowCause::OversizedOutput { path, .. } => format!("oversized output → {path}"),
    }
}

/// `CompactionUnavailable` -> a human sentence naming WHICH fact is missing (compaction.md
/// §2.3, §9.1 item 2: "a reason, not a dead button"). Mirrors
/// `web/src/runtime/reducer.ts`'s `compactionUnavailableSentence` VERBATIM
/// (compaction-plan.md Task 13's own requirement that both clients say the same thing) — a
/// wording change on either side without the other is a defect, not a style choice. Total —
/// no `_` arm (Global Constraint 10).
fn compaction_unavailable_sentence(reason: CompactionUnavailable) -> &'static str {
    match reason {
        CompactionUnavailable::NoContextWindow => {
            "this model has no configured context window, so compaction cannot measure a budget"
        }
        CompactionUnavailable::NoUsageObserved => {
            "no token usage has been observed yet for this session"
        }
        CompactionUnavailable::BudgetExhausted => {
            "the configured context window leaves no budget once the preamble and output \
             reserve are subtracted"
        }
        CompactionUnavailable::NoProvider => "the provider call failed",
    }
}

/// `CompactionOutcome` -> one rendered sentence per variant (compaction.md §9.1 item 2,
/// compaction-plan.md Task 13): `/compact`'s own reply, pushed as a chat notice by
/// `App::on_response`'s `Response::Compacted` arm. Mirrors
/// `web/src/runtime/reducer.ts`'s `compactionOutcomeSentence` VERBATIM, field for field —
/// `Compacted` names the strategy and shadow count, plus (`Summarize` only) the
/// `tokens_before -> tokens_after` delta the outcome carries; every other variant is a
/// reason, never a dead notice. Total — no `_` arm (Global Constraint 10).
pub fn compaction_outcome_sentence(outcome: &CompactionOutcome) -> String {
    match outcome {
        CompactionOutcome::Compacted {
            strategy,
            shadows,
            tokens_before,
            tokens_after,
            ..
        } => {
            let count = shadows.len();
            let base = format!(
                "compacted ({}): {count} shadow{} appended",
                compaction_strategy_tag(*strategy),
                if count == 1 { "" } else { "s" },
            );
            match (strategy, tokens_before, tokens_after) {
                (CompactionStrategy::Summarize, Some(before), Some(after)) => {
                    format!("{base}, {before} → {after} tokens")
                }
                _ => base,
            }
        }
        CompactionOutcome::NothingToDo => "nothing to compact".to_string(),
        CompactionOutcome::Rejected { reason } => format!("compaction rejected: {reason}"),
        CompactionOutcome::Unavailable { reason } => format!(
            "compaction unavailable: {}",
            compaction_unavailable_sentence(*reason)
        ),
        CompactionOutcome::RangeIllegal { detail } => format!("compaction failed: {detail}"),
    }
}

/// A card's header line (spec §5 (v2)): colored status glyph, BOLD tool name, args
/// summary plain — the shape of jcode's live activity row, whose required `intent` label
/// exists to make "what is this call doing" readable at a glance (reports/jcode.md §3);
/// our args summary is the harness-side stand-in for that label.
fn card_header(glyph: &str, glyph_style: Style, card: &ToolCard) -> Line<'static> {
    let mut spans = vec![
        Span::styled(format!("{glyph} "), glyph_style),
        Span::styled(card.name.clone(), Style::new().add_modifier(Modifier::BOLD)),
    ];
    if !card.summary.is_empty() {
        spans.push(Span::raw(format!(" {}", card.summary)));
    }
    Line::from(spans)
}

/// Renders one tool-call card (spec §5 (v2)): the glyph-colored header, plus the resolved
/// outcome indented 2 under it — Ok previews dim, the failed message bad-red, the skip reason
/// (the denied-by-approver case included) dim under a muted `⊘`. Colors are the state-is-tint
/// grammar's terminal translation (`web/src/ui/ToolCard.tsx`'s `STATE_SURFACE`/`STATE_TEXT`,
/// without the tint fill a terminal cell has no room for): running is heat (happening now), ok
/// is good, failed is bad, and skipped is neutral — "did not run" is not a failure, the same
/// ruling `ToolCard.tsx`'s own doc states for its one non-heat/steel/good/bad state.
fn render_tool_card(card: &ToolCard) -> Vec<Line<'static>> {
    match &card.state {
        ToolCardState::Running => {
            vec![card_header(CARD_RUNNING, theme::heat(), card)]
        }
        ToolCardState::Ok { preview } => {
            let mut lines = vec![card_header(CARD_OK, theme::good(), card)];
            for text in preview {
                lines.push(Line::from(Span::styled(format!("  {text}"), dim())));
            }
            lines
        }
        ToolCardState::Failed { message } => {
            let mut lines = vec![card_header(CARD_FAILED, error_style(), card)];
            for l in message.lines() {
                lines.push(Line::from(Span::styled(format!("  {l}"), error_style())));
            }
            lines
        }
        ToolCardState::Skipped { reason, message } => {
            // The `SyntheticReason::Denied` case is the one a user actually hits (an
            // approver denying `date`): the muted ⊘ plus the reason, never a silent gap.
            let detail = if message.is_empty() {
                synthetic_reason_tag(*reason).to_string()
            } else {
                message.clone()
            };
            vec![
                card_header(CARD_SKIPPED, theme::muted(), card),
                Line::from(Span::styled(format!("  skipped: {detail}"), dim())),
            ]
        }
    }
}

// ---------------------------------------------------------------------------------------
// Markdown-lite (spec §5 (v2))
// ---------------------------------------------------------------------------------------

/// Renders assistant text as **markdown-lite**: fenced code blocks, `inline code`,
/// **bold**, `- `/`* ` bullets, and `# ` headings — the subset a coding model's replies
/// actually use. This is a renderer, not a spec-complete markdown engine: it is a small,
/// pure, line-at-a-time pass (no nesting, no tables, no links), kept hand-rolled because
/// the workspace pins its dependencies (no new crates). codex's full streaming-markdown
/// machinery — `MarkdownStreamCollector` + adaptive chunking (reports/codex.md §7) — stays
/// deliberately deferred until the server split delivers streaming (spec §5.5 (v2), §10).
pub fn render_markdown_lite(text: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    // `Some` while inside a fenced code block. An unterminated fence renders as the open
    // fence plus code lines to the end — fence-open, never a panic.
    let mut in_fence = false;
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if in_fence {
            if trimmed.starts_with("```") {
                lines.push(Line::from(Span::styled("  ╰─".to_string(), dim())));
                in_fence = false;
            } else {
                // Code lines are verbatim behind a dim border gutter: NO inline parsing,
                // so backticks nested inside a fence stay literal.
                lines.push(Line::from(vec![
                    Span::styled("  │ ".to_string(), dim()),
                    Span::raw(raw.to_string()),
                ]));
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("```") {
            // The fence-open line: dim border with the language tag dim in the corner.
            let lang = rest.trim();
            let tag = if lang.is_empty() {
                String::new()
            } else {
                format!(" {lang}")
            };
            lines.push(Line::from(Span::styled(format!("  ╭─{tag}"), dim())));
            in_fence = true;
            continue;
        }
        if trimmed.starts_with('#') {
            // `# `-prefixed lines: bold underlined, hashes stripped — heading text, not
            // heading syntax.
            let heading = trimmed.trim_start_matches('#').trim_start();
            lines.push(Line::from(Span::styled(
                heading.to_string(),
                Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            )));
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            // Bullets: `• ` with a hang indent — continuation content starts past the dot.
            let mut spans = vec![Span::raw("• ".to_string())];
            spans.extend(inline_spans(rest));
            lines.push(Line::from(spans));
            continue;
        }
        lines.push(Line::from(inline_spans(raw)));
    }
    lines
}

/// Inline markdown-lite over one line: `` `code` `` gets [`theme::steel`] (naming a symbol or
/// path is "what", the exact half of the heat/steel rule steel owns), `**bold**` gets bold.
/// Parsing is per line — a marker pair spanning a line break (bold spanning a wrap) is
/// unterminated on both lines and renders its markers literally, which is the honest fallback
/// for a renderer this small.
fn inline_spans(text: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut rest = text;
    loop {
        match rest.find('`') {
            None => {
                bold_spans(rest, &mut spans);
                break;
            }
            Some(open) => {
                bold_spans(&rest[..open], &mut spans);
                let after = &rest[open + 1..];
                match after.find('`') {
                    Some(close) => {
                        spans.push(Span::styled(after[..close].to_string(), theme::steel()));
                        rest = &after[close + 1..];
                    }
                    None => {
                        // Unterminated backtick: the rest renders literally, backtick
                        // included — never dropped, never a panic.
                        spans.push(Span::raw(rest[open..].to_string()));
                        break;
                    }
                }
            }
        }
    }
    if spans.is_empty() {
        spans.push(Span::raw(String::new()));
    }
    spans
}

/// The `**bold**` half of [`inline_spans`]: matched pairs go bold, an unterminated `**`
/// renders literally.
fn bold_spans(text: &str, out: &mut Vec<Span<'static>>) {
    let mut rest = text;
    while let Some(open) = rest.find("**") {
        let after = &rest[open + 2..];
        let Some(close) = after.find("**") else {
            break;
        };
        if open > 0 {
            out.push(Span::raw(rest[..open].to_string()));
        }
        out.push(Span::styled(
            after[..close].to_string(),
            Style::new().add_modifier(Modifier::BOLD),
        ));
        rest = &after[close + 2..];
    }
    if !rest.is_empty() {
        out.push(Span::raw(rest.to_string()));
    }
}

// ---------------------------------------------------------------------------------------
// Welcome header (spec §5 (v2))
// ---------------------------------------------------------------------------------------

/// The welcome header the chat opens with — the `Preamble`'s projection, replacing the
/// bare "session started · N tools" line: an accent identity line, then dim orientation
/// facts (model, directory, tool count) and the three keys a first-time user needs. All
/// inputs are data the app already holds (the handshake's server version, the session
/// summary, the roster) — nothing is fetched to say hello.
pub fn render_welcome(
    version: &str,
    model: Option<&str>,
    cwd_basename: &str,
    tools: usize,
) -> Vec<Line<'static>> {
    let model_text = match model {
        // The same honest label the status bar uses for the "none" placeholder (spec §5.7
        // (v2)).
        None | Some(crate::app::NO_MODEL) => "no provider".to_string(),
        Some(name) => name.to_string(),
    };
    vec![
        Line::from(vec![
            // Steel, not heat: the wordmark identifies the product, it is not something
            // happening right now (the heat/steel rule, `theme`'s top doc comment).
            Span::styled(
                "hephaestus".to_string(),
                theme::steel().add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {version}"), dim()),
        ]),
        Line::from(Span::styled(
            format!("{model_text} · {cwd_basename} · {tools} tools"),
            dim(),
        )),
        Line::from(Span::styled(
            "Enter send · /help commands · /model switch".to_string(),
            dim(),
        )),
    ]
}

/// The cwd's basename — the humane stand-in for a full path in a one-line fact
/// (spec §5 (v2)); a cwd of `/` (no basename) shows as itself. Shared by the welcome
/// header and the `/sessions` overlay rows.
pub(crate) fn cwd_basename(cwd: &str) -> &str {
    cwd.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(cwd)
}

/// Renders one chat item into transcript lines (spec §5 (v2)). Data in, lines out — the
/// chat model (`chat.rs`) stays free of widget types, exactly like `transcript.rs`.
/// `current_session` feeds `render_error`'s resume-hint suppression, unchanged from v1.
pub fn render_chat_item(item: &ChatItem, current_session: Option<&str>) -> Vec<Line<'static>> {
    match item {
        ChatItem::User { text, echo, images } => {
            // The steel "❯" gutter (structure: whose words these are, not something
            // happening) with strong-ink bold text (spec §5 (v2); `theme::strong`): the
            // user's own words read as the strongest thing on screen. Continuations indent
            // to the gutter's column.
            let gutter = Span::styled("❯ ".to_string(), theme::steel());
            let body = theme::strong();
            let mut lines = Vec::new();
            for (i, l) in text.lines().enumerate() {
                if i == 0 {
                    lines.push(Line::from(vec![
                        gutter.clone(),
                        Span::styled(l.to_string(), body),
                    ]));
                } else {
                    lines.push(Line::from(Span::styled(format!("  {l}"), body)));
                }
            }
            // An image-only message must not render as an empty bubble
            // (protocol-amendments-gui.md §2.7's silent-break list, Task 19): each attached
            // image gets its own placeholder line, the gutter leading the first one when
            // there was no text at all. Never the bytes — this client never calls `blob/get`
            // (spec §5.3's `Blobs` gate).
            for image in images {
                let placeholder =
                    format!("[image {}×{} {}]", image.width, image.height, image.mime);
                if lines.is_empty() {
                    lines.push(Line::from(vec![
                        gutter.clone(),
                        Span::styled(placeholder, dim()),
                    ]));
                } else {
                    lines.push(Line::from(Span::styled(format!("  {placeholder}"), dim())));
                }
            }
            if lines.is_empty() {
                lines.push(Line::from(gutter));
            }
            // The local-echo marker (spec §5.6 (v2)): a dim "…" while unconfirmed, a red
            // honest "not delivered" when the echo can never confirm. `Confirmed` — the
            // event-backed state every projected item is born in — adds nothing.
            if let Some(last) = lines.last_mut() {
                match echo {
                    EchoState::Confirmed => {}
                    EchoState::Pending => last.spans.push(Span::styled(" …".to_string(), dim())),
                    EchoState::Failed => last
                        .spans
                        .push(Span::styled(" ✗ not delivered".to_string(), error_style())),
                }
            }
            lines
        }
        ChatItem::OriginNote {
            origin,
            text,
            images,
        } => {
            // `UserOrigin::Skill` (skills.md §10.1, plan Task 14) renders collapsed —
            // `▸ skill: code-review (2.1 KB)` — rather than the generic dim one-liner every
            // other origin gets: a catalog or an expanded body can run to hundreds of
            // tokens, and the first line alone (`<available_skills>` or
            // `<skill name="…">`) would show markup, not a name a human recognizes.
            let mut lines = if matches!(origin, UserOrigin::Skill) {
                vec![Line::from(Span::styled(
                    format!("▸ {}", skill_note_label(text)),
                    dim(),
                ))]
            } else if let Some(label) = mcp_tools_note_label(*origin, text) {
                // docs/design/mcp.md §15.2: the MCP tool catalog collapses the same way.
                vec![Line::from(Span::styled(format!("▸ {label}"), dim()))]
            } else {
                let first = text.lines().next().unwrap_or("");
                vec![Line::from(Span::styled(
                    format!("· {}: {first}", user_origin_tag(*origin)),
                    dim(),
                ))]
            };
            // Review-4 F6: an image-only origin note (no `first` line worth showing) must
            // still render something — one placeholder line per image, the same convention
            // `ChatItem::User`/`Assistant` already use (Task 19).
            for image in images {
                lines.push(Line::from(Span::styled(
                    format!("[image {}×{} {}]", image.width, image.height, image.mime),
                    dim(),
                )));
            }
            lines
        }
        ChatItem::Assistant {
            thinking,
            text,
            images,
        } => {
            let mut lines = Vec::new();
            // Thinking renders dim/italic inline before the text (spec §5 (v2), kept).
            for l in thinking.lines() {
                lines.push(Line::from(Span::styled(
                    l.to_string(),
                    dim().add_modifier(Modifier::ITALIC),
                )));
            }
            // Assistant text is plain high-contrast, through the markdown-lite pass
            // (spec §5 (v2); grammar in `render_markdown_lite`'s doc).
            lines.extend(render_markdown_lite(text));
            // Unreachable from a well-behaved provider (Ruling B1), but an image-only item
            // still must not render empty (Task 19, same reasoning as the `User` arm above).
            for image in images {
                lines.push(Line::from(Span::styled(
                    format!("[image {}×{} {}]", image.width, image.height, image.mime),
                    dim(),
                )));
            }
            lines
        }
        // A response still streaming (spec §5.6 (v2): the projection is presentation
        // state, so this item grows in place as StreamDelta events arrive — server spec
        // §6.4.2 flushes them at append-commit time). Rendered exactly like the final
        // Assistant item — thinking dim/italic, text through markdown-lite (whose
        // unterminated-fence handling makes a half-arrived code block safe) — plus a heat
        // "▌" cursor so the growth reads as live typing (`web/src/index.css`'s streaming
        // caret is `bg-heat`; this is its terminal counterpart — the ONE other place besides
        // the running tool card and the turn spinner that heat is spent, because it is the
        // one other thing genuinely happening right now). A still-empty item (pre-created by
        // RequestStarted, no delta yet) renders as the "thinking…" shimmer line.
        ChatItem::Streaming { thinking, text, .. } => {
            let mut lines = Vec::new();
            for l in thinking.lines() {
                lines.push(Line::from(Span::styled(
                    l.to_string(),
                    dim().add_modifier(Modifier::ITALIC),
                )));
            }
            if !text.is_empty() {
                lines.extend(render_markdown_lite(text));
            }
            match lines.last_mut() {
                // The shimmer: the first spinner frame, static (the status bar owns the
                // animated one — spec §5 (v2)), plus the honest "thinking…" label.
                None => lines.push(Line::from(Span::styled(
                    format!("{} thinking…", SPINNER_FRAMES[0]),
                    dim(),
                ))),
                Some(last) => last
                    .spans
                    .push(Span::styled("▌".to_string(), theme::heat())),
            }
            lines
        }
        ChatItem::Tool(card) => render_tool_card(card),
        // The item-only fallback line; the session screen renders the `Preamble`'s
        // projection as the full welcome header instead (`render_welcome`, spec §5 (v2)),
        // where the app-level facts (version, model, cwd) are in reach.
        ChatItem::SessionStart { tools } => vec![Line::from(Span::styled(
            format!("session started · {tools} tools"),
            dim(),
        ))],
        // The strategy no longer prints as a parenthetical here (defect fix, 2026-09-02):
        // `shadow_cause_detail` already says what happened in plain words, so a trailing
        // "(prune)"/"(summarize)" was log-vocabulary redundant with it — mirrors
        // `web/src/ui/Transcript.tsx`'s identical drop of the same parenthetical.
        ChatItem::Compacted { cause } => vec![Line::from(Span::styled(
            format!("context compacted — {}", shadow_cause_detail(cause)),
            dim(),
        ))],
        // The honest in-progress state (compaction.md §9.1 item 3, compaction-plan.md
        // Task 13): a `CompactionStarted` with no matching `Completed`/`Rejected` yet. Plain
        // dim text, no spinner — "no lying spinner" (t3code's own ruling, mirrored from
        // `web/src/projection/chat.ts`'s identical `"compacting"` kind, reported there as UI
        // state `waiting`); the status bar's animated spinner is reserved for the turn
        // itself ([`TurnStatus::Running`]), not this placeholder.
        ChatItem::Compacting => vec![Line::from(Span::styled("compacting…".to_string(), dim()))],
        ChatItem::TurnNote { turn, reason } => vec![Line::from(Span::styled(
            format!("turn {} ended: {}", turn.0, turn_end_reason_tag(*reason)),
            hint_style(),
        ))],
        ChatItem::Notice(text) => text
            .lines()
            // "· ": notices are quiet chrome in the chat view (spec §5 (v2)); the REPL's
            // "·· " prefix survives in the `/wire` inspector, which stays plain.
            .map(|l| Line::from(Span::styled(format!("· {l}"), dim())))
            .collect(),
        ChatItem::Warning(text) => text
            .lines()
            // "⚠ ": the bad-red failure grammar plus an honest glyph (spec §5 (v2)) — the
            // same treatment `web/src/index.css`'s `[data-sanitize-flag]` rule gives a
            // sanitizer notice ("tint-bad fill, bad border and text"), minus the fill a
            // terminal cell has no room for.
            .map(|l| Line::from(Span::styled(format!("⚠ {l}"), theme::bad())))
            .collect(),
        ChatItem::Error(error) => render_error(error, current_session),
        ChatItem::Repairs(repairs) => render_repairs(repairs),
        ChatItem::Context(view) => render_context(view),
        // `/log` and `/seq` answers render as raw event lines even in the chat view — the
        // provenance walk stays usable without toggling `/wire` (spec §5 (v2)).
        ChatItem::RawEvent(event) => render_event(event),
        // A thing the human did (permission-modes.md §12.1's web row, ported verbatim:
        // "permission mode · ask → plan"), with the same "· next turn" qualifier the status
        // segment uses while `pending` — one vocabulary, two surfaces.
        ChatItem::ModeChanged { from, to, pending } => {
            let mut text = format!(
                "permission mode · {} → {}",
                mode_label(*from),
                mode_label(*to)
            );
            if *pending {
                text.push_str(" · next turn");
            }
            vec![Line::from(Span::styled(text, dim()))]
        }
    }
}

// ---------------------------------------------------------------------------------------
// Wrapping — the transcript wraps its own lines (tui-crate.md §5.6 (v2), amended
// 2026-08-22)
// ---------------------------------------------------------------------------------------

/// Display width of one `char`, in terminal cells.
///
/// Control characters and zero-width joiners measure 0; CJK ideographs, full-width forms and
/// most emoji measure 2. This is the ONE width function [`wrap_lines`] uses, for both its
/// does-this-line-fit fast path and its where-does-it-break walk: a fast path that measured
/// whole `&str`s (ratatui's `Span::width`, unicode-width's own `UnicodeWidthStr`) while the
/// slow path summed characters could disagree about whether a line fits, and the two paths
/// would wrap differently on the same input.
fn char_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
}

/// Display width of a whole [`Line`], as the sum of its spans' characters.
fn line_width(line: &Line<'_>) -> usize {
    line.spans
        .iter()
        .map(|span| span.content.chars().map(char_width).sum::<usize>())
        .sum()
}

/// The leading indentation of a line, in spaces — the hanging indent a wrapped continuation
/// row reproduces so a wrapped tool-output preview or thinking paragraph stays visually
/// attached to its block (`chat_lines`' one-column gutter, tool cards' `"  │ "`, the user
/// gutter's two-column continuation).
///
/// Only literal spaces count: the gutters this renderer emits are spaces, and treating a
/// box-drawing glyph as indentation would repeat `│` down every continuation row as if the
/// card had reopened.
fn leading_indent(line: &Line<'_>) -> usize {
    let mut indent = 0;
    for span in &line.spans {
        for c in span.content.chars() {
            if c == ' ' {
                indent += 1;
            } else {
                return indent;
            }
        }
    }
    indent
}

/// Rebuild a run of `(char, Style)` into the fewest spans that preserve every style.
///
/// Adjacent characters that came from the same span keep one span, so a wrapped row costs no
/// more spans than the source row's styles require — the per-span styling (dim-italic
/// thinking, the accent `❯` gutter, coloured status glyphs) survives the split by
/// construction.
fn spans_from_run(run: &[(char, Style)]) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut current = String::new();
    let mut current_style: Option<Style> = None;
    for (c, style) in run {
        match current_style {
            Some(s) if s == *style => current.push(*c),
            Some(s) => {
                spans.push(Span::styled(std::mem::take(&mut current), s));
                current.push(*c);
                current_style = Some(*style);
            }
            None => {
                current.push(*c);
                current_style = Some(*style);
            }
        }
    }
    if let Some(s) = current_style {
        spans.push(Span::styled(current, s));
    }
    spans
}

/// Wrap `lines` to `width` terminal cells, returning the rows as they will actually be
/// displayed (tui-crate.md §5.6 (v2), amended 2026-08-22).
///
/// **Why the transcript wraps itself instead of asking `Paragraph::wrap`.** The session
/// screen's scroll state is a line index: `SessionState::scroll_top` names the first visible
/// line and `total_lines` bounds it, and `PageUp`/`PageDown` move by a viewport height of
/// them. `Paragraph`'s own wrapping happens *inside* the widget, after that arithmetic has
/// run, so the offset would count unwrapped lines while the screen showed wrapped ones — the
/// window would drift further from the truth the longer the lines were. Wrapping here, before
/// the scroll math, makes one row of this `Vec` one row on screen, and every count downstream
/// honest. Without either, ratatui simply CLIPS at the viewport edge, which is the bug this
/// function exists to fix: a long thinking paragraph ran off the right edge, unreadable.
///
/// The rules:
///
/// - Width is measured in **display cells**, not characters ([`char_width`]) — a CJK glyph
///   takes two, so a line of Chinese wraps at half the character count.
/// - Breaks prefer a **whitespace boundary**; the whitespace at the break is consumed rather
///   than opening the next row. A single word longer than the available width is hard-split
///   at a cell boundary rather than overflowing or being dropped.
/// - The line's **leading indentation is reproduced** on continuation rows (a hanging
///   indent). If that indent would claim half the width or more, it is dropped for this line
///   rather than squeezing the text into a sliver.
/// - Every row carries the source [`Line`]'s own `style` and alignment, and each character
///   keeps the [`Style`] of the [`Span`] it came from.
/// - `width` 0 or 1 returns the input untouched: there is no meaningful wrap into a
///   zero-width viewport, and one cell cannot hold a two-cell glyph, so both guard against a
///   non-terminating loop rather than inventing a layout.
/// - **Empty lines survive as empty lines** — the blank-line rhythm between chat items is
///   part of §5.6's message shape, and collapsing it would close the conversation up.
///
/// Cost: O(total characters) per call, and the session screen calls it **every draw** rather
/// than caching, so a resize needs no invalidation — the next frame simply wraps to the new
/// area (`AppEvent::Resize` already forces one). That is the honest trade: correctness under
/// resize for a full re-wrap per frame. It is affordable at the sizes this transcript reaches
/// — lines that already fit take the no-allocation fast path, and only over-wide lines are
/// decomposed — but it is the first thing to cache if a very long transcript ever makes
/// frames drop. jcode reached that point and pinned its whole render path to `opt-level = 3`
/// with `str_width` dominating its frames (reports/jcode.md §7).
pub fn wrap_lines(lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
    // A viewport one cell wide (or none) has no wrap worth computing, and a two-cell glyph
    // could never fit in it — returning the input keeps this total and non-looping.
    if width < 2 {
        return lines;
    }
    let width = width as usize;
    let mut out: Vec<Line<'static>> = Vec::with_capacity(lines.len());
    for line in lines {
        // Fast path: it already fits (the overwhelming majority, including every empty
        // line). No decomposition, no allocation, the source `Line` moves through untouched.
        if line_width(&line) <= width {
            out.push(line);
            continue;
        }
        // The hanging indent, dropped when it would leave less than half the width for text.
        let indent = leading_indent(&line);
        let indent = if indent * 2 >= width { 0 } else { indent };
        let continuation_width = width - indent;

        // Decompose into `(char, Style)` once; the rows are rebuilt from slices of it.
        let mut chars: Vec<(char, Style)> = Vec::new();
        for span in &line.spans {
            for c in span.content.chars() {
                chars.push((c, span.style));
            }
        }

        let style = line.style;
        let alignment = line.alignment;
        let mut push_row = |run: &[(char, Style)], first: bool| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            if !first && indent > 0 {
                spans.push(Span::raw(" ".repeat(indent)));
            }
            spans.extend(spans_from_run(run));
            let mut row = Line::from(spans).style(style);
            row.alignment = alignment;
            out.push(row);
        };

        let mut start = 0; // first character of the row being built
        let mut first = true;
        while start < chars.len() {
            let budget = if first { width } else { continuation_width };
            let mut used = 0;
            let mut end = start; // one past the last character that fits
            // The last whitespace boundary inside this row: `(index of the whitespace run's
            // start, index of the first character after it)`.
            let mut break_at: Option<(usize, usize)> = None;
            while end < chars.len() {
                let (c, _) = chars[end];
                let w = char_width(c);
                // `end > start` guarantees progress: a glyph wider than the whole budget
                // still occupies a row of its own rather than spinning here forever.
                if used + w > budget && end > start {
                    break;
                }
                if c.is_whitespace() {
                    // Record the boundary at the START of this whitespace run, so the run is
                    // consumed by the break rather than opening the next row.
                    let run_start = match break_at {
                        Some((s, e)) if e == end => s,
                        _ => end,
                    };
                    break_at = Some((run_start, end + 1));
                }
                used += w;
                end += 1;
            }
            if end >= chars.len() {
                // The tail fits: last row.
                push_row(&chars[start..end], first);
                break;
            }
            match break_at {
                // Break at the whitespace boundary, unless it is the row's very start (a row
                // that begins with whitespace too wide to break inside) — then hard-split.
                Some((run_start, next)) if run_start > start => {
                    push_row(&chars[start..run_start], first);
                    start = next;
                }
                // No break point in this row: a single word longer than the width. Hard-split
                // at the cell boundary the budget ran out on.
                _ => {
                    push_row(&chars[start..end], first);
                    start = end;
                }
            }
            first = false;
        }
    }
    out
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

/// The heat gauge's spans (product-pass "Signature" item 2 — the terminal translation of
/// `web/src/ui/Composer.tsx`'s `HeatGauge`): `heat [<10 cells>] <reading>`. With a real reading
/// the cells fill left to right, coloured per [`theme::HeatState`] (steel while cold/quenched,
/// the hand-mixed [`theme::HEAT_WARM_MIX`] while warm, a per-cell [`theme::heat_gradient_step`]
/// ramp from heat to heat-core while hot — `Composer.tsx`'s own three-state ramp, sampled once
/// per cell since a terminal cell cannot itself carry a CSS gradient); with
/// [`theme::HeatState::Unknown`] the track draws as [`theme::GAUGE_UNKNOWN`] dashes instead of
/// a bar — "the dashes are the point" (`Composer.tsx`'s own comment): an unfilled solid track
/// would read as a reading of zero, and this gauge has nothing to read.
fn heat_gauge_spans(reading: theme::HeatReading) -> Vec<Span<'static>> {
    let label = theme::heat_label(reading);
    let Some(percent) = reading.percent else {
        let dashes: String =
            std::iter::repeat_n(theme::GAUGE_UNKNOWN, theme::GAUGE_WIDTH).collect();
        return vec![Span::styled(
            format!("heat [{dashes}] {label}"),
            theme::dim(),
        )];
    };
    let filled = (percent as usize * theme::GAUGE_WIDTH) / 100;
    let filled = filled.min(theme::GAUGE_WIDTH);
    let mut spans = vec![Span::styled("heat [".to_string(), theme::dim())];
    for i in 0..theme::GAUGE_WIDTH {
        if i < filled {
            let color = match reading.state {
                theme::HeatState::Cold | theme::HeatState::Quenched => theme::STEEL,
                theme::HeatState::Warm => theme::HEAT_WARM_MIX,
                theme::HeatState::Hot => {
                    let denom = filled.saturating_sub(1).max(1) as f64;
                    theme::heat_gradient_step(i as f64 / denom)
                }
                theme::HeatState::Unknown => theme::TEXT_MUTED,
            };
            spans.push(Span::styled(
                theme::GAUGE_FILLED.to_string(),
                Style::new().fg(color),
            ));
        } else {
            spans.push(Span::styled(theme::GAUGE_EMPTY.to_string(), theme::dim()));
        }
    }
    spans.push(Span::styled(format!("] {label}"), theme::dim()));
    spans
}

/// The one always-visible status line (spec §5 (v2)):
/// `<turn state> · <mode> · <heat gauge> · <model or "no provider"> · <short session id> ·
/// <tokens> · /help`.
///
/// Turn state is `idle` or spinner + `turn N · 12s`. `model` renders as `no provider` when
/// it is the `"none"` placeholder — the honest label for a build with no configured
/// provider (spec §5 (v2), the honesty instinct of spec §4). The token segment appears only
/// once `Metric { Tokens }` events have been seen. The served/not-yet capability roster
/// moved to `/status` (spec §5 (v2)); before a session exists the middle reads
/// `connecting…`. `heat` is [`App::heat_reading`]'s pure decision, threaded in rather than
/// recomputed here (this function stays plain data in, `Line` out — no `app` types). Inputs
/// are otherwise plain data.
///
/// `mode` is `Some((mode, pending))` from the session's own fold
/// ([`App::session`]'s `mode` field, [`App::mode_pending`]) — `None` before a session exists,
/// same as `session`/`model` above. Rendered immediately after the turn state
/// (permission-modes.md §12.2 Ruling P14: "it modifies what the turn can do" — placed ahead
/// of the heat gauge, which named no position of its own when that ruling was written and so
/// does not get to claim this one), dim rather than accented (the accent belongs to the
/// model segment below), and **only when the mode is not `Ask`** — a default session costs
/// zero columns.
pub fn status_line(
    turn: &TurnStatus,
    model: Option<&str>,
    session: Option<&SessionId>,
    tokens: Option<(u64, u64)>,
    heat: theme::HeatReading,
    mode: Option<(PermissionMode, bool)>,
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
            // The spinner runs in heat while a turn is live (spec §5 (v2); the heat/steel
            // rule, `theme`'s top doc comment) — happening right now.
            let frame = SPINNER_FRAMES[spinner_frame % SPINNER_FRAMES.len()];
            spans.push(Span::styled(
                format!("{frame} turn {} · {}s", turn.0, elapsed_secs),
                theme::heat(),
            ));
            // The interrupt hint, shown only while there IS a turn to interrupt
            // (server-crate.md §6.4.5c; tui-crate.md §10's retirement, 2026-08-22). Dim:
            // it is chrome, and the spinner is already this segment's one colored fact.
            spans.push(Span::styled(" · Esc interrupt".to_string(), dim()));
        }
    }

    // The permission-mode segment (permission-modes.md §12.2 Ruling P14) — exhaustive over
    // `PermissionMode`, no wildcard, so a third arm forces a decision here rather than
    // silently rendering nothing (the same discipline `mode_label` states).
    if let Some((mode, pending)) = mode {
        match mode {
            PermissionMode::Ask => {}
            // auto-mode-plan.md Task 4 (auto-mode.md §8.6): Plan and Auto share the segment's
            // shape (a separator, then a label), but not its non-pending text — Auto's carries
            // the standing "sandboxed" fact Plan has no equivalent of.
            PermissionMode::Plan | PermissionMode::Auto => {
                spans.push(sep());
                let text = if pending {
                    format!("{} · next turn", mode_label(mode))
                } else if mode == PermissionMode::Auto {
                    format!("{} · sandboxed", mode_label(mode))
                } else {
                    mode_label(mode).to_string()
                };
                spans.push(Span::styled(text, dim()));
            }
        }
    }

    spans.push(sep());
    spans.extend(heat_gauge_spans(heat));

    match (session, model) {
        (Some(id), model) => {
            spans.push(sep());
            match model {
                // "none" is the no-provider placeholder the chat-first entry creates with
                // (spec §5 (v2)); saying "no provider" is honest, echoing it would not be —
                // and it stays dim, not steel: there is nothing to highlight.
                None | Some("none") => {
                    spans.push(Span::styled("no provider".to_string(), dim()));
                }
                // A real model name carries steel — structure, naming what the session is
                // (spec §5 (v2): the status bar's one colored fact besides the running
                // spinner and the gauge).
                Some(other) => {
                    spans.push(Span::styled(other.to_string(), theme::steel()));
                }
            }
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
        AssistantMessage, BlobHash, LogViolation, Preamble, SurfaceRange, SystemPrompt, Timestamp,
        ToolCallId, ToolCallRef, ToolResult, ToolSchemaSnapshot, UserMessage,
    };
    use hephaestus_protocol::ContextNodeView;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::text::Text;
    use ratatui::widgets::Paragraph;

    use super::endpoint_label;

    #[test]
    fn endpoint_label_strips_the_scheme() {
        assert_eq!(
            endpoint_label("openai", "http://127.0.0.1:11434"),
            "openai · 127.0.0.1:11434"
        );
        assert_eq!(
            endpoint_label("anthropic", "https://api.anthropic.com"),
            "anthropic · api.anthropic.com"
        );
    }

    /// `endpoint_label` leaves a scheme-less `base_url` intact — `split_once` finding no
    /// `"://"` falls back to the whole string, never an empty host.
    #[test]
    fn endpoint_label_without_scheme_keeps_whole_url() {
        assert_eq!(
            endpoint_label("openai", "127.0.0.1:11434"),
            "openai · 127.0.0.1:11434"
        );
    }

    use super::*;

    // --- ContentBlock::Image, spec §2.7 rows 8 and 9 ---------------------------------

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

    // --- Wrapping (tui-crate.md §5.6 (v2), amended 2026-08-22) -------------------------
    //
    // The bug these pin: the transcript rendered `Paragraph::new(..).scroll(..)` with no
    // wrap, so ratatui CLIPPED every line at the viewport edge and a long thinking
    // paragraph ran off the right of the screen, unreadable past the first row.

    /// The wrapped rows as plain strings — the shape most of these assertions want.
    fn wrapped_text(lines: Vec<Line<'static>>, width: u16) -> Vec<String> {
        wrap_lines(lines, width).iter().map(line_text).collect()
    }

    #[test]
    fn a_long_line_wraps_to_the_expected_number_of_rows() {
        // 10 words of 4 chars + 9 separating spaces = 49 cells, at width 20.
        let text = "word word word word word word word word word word";
        let rows = wrapped_text(vec![Line::from(text.to_string())], 20);
        assert_eq!(
            rows,
            vec!["word word word word", "word word word word", "word word"]
        );
        // Every row fits the viewport — the property the scroll math now depends on.
        for row in &rows {
            assert!(row.chars().count() <= 20, "row overflows: {row:?}");
        }
    }

    #[test]
    fn wrapping_breaks_at_word_boundaries_when_one_exists() {
        let rows = wrapped_text(vec![Line::from("alpha beta gamma".to_string())], 12);
        // Not "alpha beta g" / "amma": the break takes the space, not the middle of a word.
        assert_eq!(rows, vec!["alpha beta", "gamma"]);
    }

    #[test]
    fn a_word_longer_than_the_width_hard_splits_rather_than_overflowing() {
        let rows = wrapped_text(vec![Line::from("supercalifragilistic".to_string())], 8);
        assert_eq!(rows, vec!["supercal", "ifragili", "stic"]);
        // Nothing was dropped on the way.
        assert_eq!(rows.concat(), "supercalifragilistic");
    }

    #[test]
    fn wrapping_preserves_each_spans_style_across_the_split() {
        let thinking = dim().add_modifier(Modifier::ITALIC);
        let accent = theme::steel();
        let line = Line::from(vec![
            Span::styled("❯ ".to_string(), accent),
            Span::styled(
                "the user asked me to reason about this at length".to_string(),
                thinking,
            ),
        ]);
        let wrapped = wrap_lines(vec![line], 20);
        assert!(wrapped.len() > 1, "the fixture must actually wrap");
        // The gutter keeps the accent on row 0...
        assert_eq!(wrapped[0].spans[0].style, accent);
        // ...and every character of the body keeps the dim-italic thinking style, including
        // on the continuation rows — the whole point of wrapping ourselves rather than
        // re-rendering strings.
        for (row, line) in wrapped.iter().enumerate() {
            for span in &line.spans {
                if span.content.trim().is_empty() {
                    continue; // the reproduced indent is unstyled padding
                }
                let expected = if row == 0 && span.content.starts_with('❯') {
                    accent
                } else {
                    thinking
                };
                assert_eq!(
                    span.style, expected,
                    "row {row} span {:?} lost its style",
                    span.content
                );
            }
        }
    }

    #[test]
    fn cjk_wraps_by_display_width_not_character_count() {
        // Twelve ideographs = 24 cells. At width 12 that is two rows of six, NOT one row of
        // twelve — the user's own locale writes this way, and character-count wrapping would
        // have run half the text off the edge.
        let text = "事件溯源编码代理框架的设计";
        let chars: Vec<char> = text.chars().collect();
        let rows = wrapped_text(vec![Line::from(text.to_string())], 12);
        assert!(rows.len() >= 2, "CJK must wrap by width: {rows:?}");
        assert_eq!(rows[0].chars().count(), 6, "six ideographs = 12 cells");
        assert_eq!(rows.concat(), chars.iter().collect::<String>());
    }

    #[test]
    fn the_leading_indent_is_reproduced_on_continuation_rows() {
        // A tool-card preview shape: two columns of indent, then a long body.
        let rows = wrapped_text(
            vec![Line::from("  aaaa bbbb cccc dddd eeee".to_string())],
            12,
        );
        assert_eq!(rows[0], "  aaaa bbbb");
        for row in &rows[1..] {
            assert!(
                row.starts_with("  "),
                "continuation row loses the hanging indent: {row:?}"
            );
        }
    }

    #[test]
    fn an_indent_claiming_half_the_width_is_dropped_rather_than_squeezing_the_text() {
        // Six columns of indent in an eight-cell viewport would leave two cells per
        // continuation row; the indent is abandoned instead.
        let rows = wrapped_text(vec![Line::from("      abcdefghijkl".to_string())], 8);
        assert!(rows.len() > 1);
        assert!(
            !rows[1].starts_with("      "),
            "the sliver indent should have been dropped: {rows:?}"
        );
        for row in &rows {
            assert!(row.chars().count() <= 8, "{rows:?}");
        }
    }

    #[test]
    fn a_width_of_zero_or_one_neither_panics_nor_loops() {
        let fixture = || {
            vec![
                Line::from("a long line of text that cannot fit".to_string()),
                Line::from("宽字符".to_string()),
                Line::default(),
            ]
        };
        for width in [0u16, 1] {
            let rows = wrap_lines(fixture(), width);
            assert_eq!(rows.len(), 3, "width {width} returns the input untouched");
        }
    }

    #[test]
    fn empty_lines_and_empty_spans_survive_as_empty_lines() {
        // The blank-line rhythm between chat items (spec §5.6 (v2)) must not collapse.
        let lines = vec![
            Line::from("first".to_string()),
            Line::default(),
            Line::from(Span::raw(String::new())),
            Line::from("second".to_string()),
        ];
        let rows = wrapped_text(lines, 10);
        assert_eq!(rows, vec!["first", "", "", "second"]);
    }

    #[test]
    fn lines_that_already_fit_pass_through_unchanged() {
        let lines = vec![
            Line::from(Span::styled("short".to_string(), dim())),
            Line::from("also short".to_string()),
        ];
        let wrapped = wrap_lines(lines.clone(), 40);
        assert_eq!(wrapped, lines, "the fast path must not rewrite anything");
    }

    // The exact bug, on a real terminal buffer: a long italic thinking paragraph whose TAIL
    // is now on screen instead of clipped at the right edge.
    #[test]
    fn a_long_thinking_paragraph_shows_its_tail_instead_of_being_clipped() {
        let thinking = "let me reconsider the scroll math before touching the viewport code";
        let item = crate::chat::ChatItem::Assistant {
            thinking: thinking.to_string(),
            text: String::new(),
            images: Vec::new(),
        };
        let lines = render_chat_item(&item, None);
        assert_eq!(lines.len(), 1, "the renderer emits ONE unwrapped line");

        // Unwrapped — the bug: one row, clipped, the tail unreachable.
        let clipped = snapshot(lines.clone(), 30, 6);
        assert!(
            !clipped.concat().contains("viewport code"),
            "precondition: unwrapped, the tail is clipped: {clipped:?}"
        );

        // Wrapped — the fix: every word is on screen.
        let wrapped = snapshot(wrap_lines(lines, 30), 30, 6);
        let visible = wrapped.join(" ");
        for word in thinking.split_whitespace() {
            assert!(
                visible.contains(word),
                "{word:?} is off screen: {wrapped:?}"
            );
        }
        for row in &wrapped {
            assert!(row.chars().count() <= 30, "{wrapped:?}");
        }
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
            RpcError::from_data(
                ErrorData::NoSnapshot {
                    session: SessionId::new("s1"),
                    turn: TurnId(0),
                    reason: Box::new(hephaestus_protocol::NoSnapshotReason::NoSuchTurn),
                },
                "m",
            ),
            RpcError::from_data(
                ErrorData::TurnInFlight {
                    session: SessionId::new("s1"),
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

    /// The unknown/no-window heat reading — the honest default for a status-line test that
    /// is not about the gauge itself.
    fn no_gauge() -> theme::HeatReading {
        theme::heat_reading(theme::HeatInput::default())
    }

    // Spec §5 (v2): turn state · heat gauge · model (or "no provider") · short id · tokens ·
    // /help.
    #[test]
    fn status_line_idle_shows_no_provider_short_id_tokens_and_help() {
        let session = SessionId::new("01JD8TESTLONGID");
        let line = status_line(
            &TurnStatus::Idle,
            Some("none"),
            Some(&session),
            Some((12_345, 4_100)),
            no_gauge(),
            None,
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
            no_gauge(),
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
        let line = status_line(&TurnStatus::Idle, None, None, None, no_gauge(), None);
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
            no_gauge(),
            None,
        );
        let text = line_text(&line);
        assert!(text.contains("734 in / 1.0k out"), "{text}");
    }

    // Deliverable: the status line with a real heat-gauge value, asserting the buffer's
    // styled cells (the gauge's own colour, not merely its text) — the gauge is the
    // signature (product-pass "Signature" item 2), so it is pinned, not eyeballed.
    #[test]
    fn status_line_renders_a_hot_heat_gauge_with_the_heat_ramp() {
        let session = SessionId::new("01JD8TEST");
        let reading = theme::heat_reading(theme::HeatInput {
            body_tokens: Some(170_000),
            body_budget: Some(200_000),
            just_compacted: false,
        });
        assert_eq!(reading.state, theme::HeatState::Hot);
        assert_eq!(reading.percent, Some(85));
        let line = status_line(
            &TurnStatus::Idle,
            Some("claude-opus-5"),
            Some(&session),
            None,
            reading,
            None,
        );
        let text = line_text(&line);
        assert!(text.contains("heat ["), "{text}");
        assert!(text.contains("] 85%"), "{text}");
        // 85% of 10 cells is 8 filled cells (integer division) — the gauge's own reading,
        // not a fabricated round number.
        let filled = line
            .spans
            .iter()
            .filter(|s| s.content.as_ref() == theme::GAUGE_FILLED.to_string())
            .count();
        assert_eq!(filled, 8, "{line:?}");
        // Hot ramps from heat to heat-core across the filled run — the first filled cell
        // carries heat itself, the last filled cell carries a step toward heat-core.
        let filled_spans: Vec<_> = line
            .spans
            .iter()
            .filter(|s| s.content.as_ref() == theme::GAUGE_FILLED.to_string())
            .collect();
        assert_eq!(filled_spans[0].style.fg, Some(theme::HEAT), "{line:?}");
        assert_ne!(
            filled_spans.last().unwrap().style.fg,
            Some(theme::HEAT),
            "the ramp actually moves toward heat-core: {line:?}"
        );
        // The empty cells stay dim/muted, never a state color.
        let empty_count = line
            .spans
            .iter()
            .filter(|s| s.content.as_ref() == theme::GAUGE_EMPTY.to_string())
            .count();
        assert_eq!(empty_count, 2, "{line:?}");
    }

    // The unknown state draws a dashed outline, never a bar reading zero (Composer.tsx's own
    // "the dashes are the point").
    #[test]
    fn status_line_with_no_context_window_shows_the_dashed_unknown_gauge() {
        let line = status_line(&TurnStatus::Idle, None, None, None, no_gauge(), None);
        let text = line_text(&line);
        assert!(text.contains("heat [··········] no window"), "{text}");
        assert!(
            !text.contains(theme::GAUGE_FILLED),
            "unknown draws no filled cell: {text}"
        );
    }

    // --- The permission-mode segment (permission-modes.md §12.2 Ruling P14) -----------

    /// `Ask` — the default — costs zero columns, whether the field is `None` (no session, or
    /// an older/pre-mode server) or `Some((Ask, _))` (an explicit fold that landed back on
    /// the default): both must render identically to no mode at all.
    #[test]
    fn status_line_hides_the_mode_segment_in_ask() {
        let session = SessionId::new("01JD8TEST");
        let baseline = status_line(
            &TurnStatus::Idle,
            Some("echo"),
            Some(&session),
            None,
            no_gauge(),
            None,
        );
        let explicit_ask = status_line(
            &TurnStatus::Idle,
            Some("echo"),
            Some(&session),
            None,
            no_gauge(),
            Some((PermissionMode::Ask, false)),
        );
        assert_eq!(line_text(&baseline), line_text(&explicit_ask));
        assert!(
            !line_text(&baseline).contains("plan"),
            "{}",
            line_text(&baseline)
        );
    }

    /// `Plan`, applied: the segment reads `plan`, dim, immediately after the turn state and
    /// before the heat gauge (Ruling P14's placement — "immediately after the turn state").
    #[test]
    fn status_line_shows_the_plan_mode_segment_after_the_turn_state() {
        let session = SessionId::new("01JD8TEST");
        let line = status_line(
            &TurnStatus::Idle,
            Some("echo"),
            Some(&session),
            None,
            no_gauge(),
            Some((PermissionMode::Plan, false)),
        );
        let text = line_text(&line);
        assert!(text.contains("idle · plan · heat ["), "{text}");
        assert!(!text.contains("next turn"), "{text}");
        let plan_span = line
            .spans
            .iter()
            .find(|s| s.content.as_ref() == "plan")
            .unwrap_or_else(|| panic!("no bare 'plan' span: {line:?}"));
        assert_eq!(plan_span.style, dim(), "{line:?}");
    }

    /// A mid-turn `session/setMode` still awaiting the next turn (permission-modes.md §7.1,
    /// §12.1's chip vocabulary): `plan · next turn`, one span, not `plan` plus a separate hint.
    #[test]
    fn status_line_shows_next_turn_while_a_mode_change_is_pending() {
        let line = status_line(
            &TurnStatus::Idle,
            None,
            None,
            None,
            no_gauge(),
            Some((PermissionMode::Plan, true)),
        );
        let text = line_text(&line);
        assert!(text.contains("plan · next turn"), "{text}");
    }

    /// `Auto`, applied and not pending: the segment carries the standing "sandboxed" fact
    /// (auto-mode-plan.md Task 10, Task 4's placeholder verified rather than duplicated) —
    /// `auto · sandboxed`, not the bare `auto` text `Plan`'s non-pending arm renders.
    #[test]
    fn status_line_shows_auto_sandboxed() {
        let session = SessionId::new("01JD8TEST");
        let line = status_line(
            &TurnStatus::Idle,
            Some("echo"),
            Some(&session),
            None,
            no_gauge(),
            Some((PermissionMode::Auto, false)),
        );
        let text = line_text(&line);
        assert!(text.contains("idle · auto · sandboxed · heat ["), "{text}");
        assert!(!text.contains("next turn"), "{text}");
    }

    /// A mid-turn `session/setMode` into `Auto` still awaiting the next turn renders the same
    /// pending shape `Plan` does — `auto · next turn`, not `auto · sandboxed · next turn`.
    #[test]
    fn status_line_shows_auto_next_turn_while_pending() {
        let line = status_line(
            &TurnStatus::Idle,
            None,
            None,
            None,
            no_gauge(),
            Some((PermissionMode::Auto, true)),
        );
        let text = line_text(&line);
        assert!(text.contains("auto · next turn"), "{text}");
        assert!(!text.contains("sandboxed"), "{text}");
    }

    // --- Chat items (spec §5 (v2)) ----------------------------------------------------

    #[test]
    fn user_chat_item_renders_the_accent_gutter_with_indented_continuations() {
        let item = crate::chat::ChatItem::User {
            text: "fix the failing test\nthen run clippy".to_string(),
            echo: EchoState::Confirmed,
            images: Vec::new(),
        };
        let lines = render_chat_item(&item, None);
        assert_eq!(line_text(&lines[0]), "❯ fix the failing test");
        assert_eq!(line_text(&lines[1]), "  then run clippy");
        // The key styling facts (spec §5 (v2)): the gutter carries steel, the text
        // is bold, and a confirmed item carries no echo marker.
        assert_eq!(
            lines[0].spans[0].style.fg,
            Some(theme::STEEL),
            "steel ❯ gutter"
        );
        assert!(
            lines[0].spans[1]
                .style
                .add_modifier
                .contains(Modifier::BOLD),
            "user text is bold"
        );
    }

    // Task 19: the silent-break fix (protocol-amendments-gui.md §2.7 — `ChatItem::{User,
    // Assistant}` carrying only `text: String` would render an image-only message as an
    // empty "❯ " bubble). An image-only message must still show something.
    #[test]
    fn an_image_only_user_message_is_not_an_empty_bubble() {
        let item = crate::chat::ChatItem::User {
            text: String::new(),
            echo: EchoState::Confirmed,
            images: vec![crate::chat::ChatImage {
                mime: "image/png".to_string(),
                width: 1024,
                height: 640,
            }],
        };
        let lines = render_chat_item(&item, None);
        assert_eq!(
            lines.len(),
            1,
            "one line: the gutter leading the placeholder, not a bare empty gutter"
        );
        assert_eq!(line_text(&lines[0]), "❯ [image 1024×640 image/png]");
        assert_eq!(
            lines[0].spans[0].style.fg,
            Some(theme::STEEL),
            "the steel gutter still leads even with no text at all"
        );
    }

    // The local-echo markers (spec §5.6 (v2)): pending gets a dim "…", failed gets a red
    // honest "not delivered"; the text itself renders identically to a confirmed item.
    #[test]
    fn user_echo_states_render_their_markers() {
        let pending = crate::chat::ChatItem::User {
            text: "run the tests".to_string(),
            echo: EchoState::Pending,
            images: Vec::new(),
        };
        let lines = render_chat_item(&pending, None);
        assert_eq!(line_text(&lines[0]), "❯ run the tests …");
        let marker = lines[0].spans.last().expect("marker span");
        assert!(marker.style.add_modifier.contains(Modifier::DIM));

        let failed = crate::chat::ChatItem::User {
            text: "run the tests".to_string(),
            echo: EchoState::Failed,
            images: Vec::new(),
        };
        let lines = render_chat_item(&failed, None);
        assert_eq!(line_text(&lines[0]), "❯ run the tests ✗ not delivered");
        let marker = lines[0].spans.last().expect("marker span");
        assert_eq!(
            marker.style.fg,
            Some(theme::BAD),
            "the failure marker is bad-red"
        );
    }

    #[test]
    fn origin_note_renders_one_dim_labeled_line() {
        let item = crate::chat::ChatItem::OriginNote {
            origin: UserOrigin::FollowUp,
            text: "queued follow-up".to_string(),
            images: Vec::new(),
        };
        let lines = render_chat_item(&item, None);
        assert_eq!(lines.len(), 1);
        assert_eq!(line_text(&lines[0]), "· follow_up: queued follow-up");
    }

    /// Review-4 F6: an image-only origin note must render its image placeholder, not just an
    /// empty labeled line.
    #[test]
    fn origin_note_with_an_image_renders_a_placeholder_line() {
        let item = crate::chat::ChatItem::OriginNote {
            origin: UserOrigin::FollowUp,
            text: String::new(),
            images: vec![crate::chat::ChatImage {
                mime: "image/png".to_string(),
                width: 800,
                height: 600,
            }],
        };
        let lines = render_chat_item(&item, None);
        assert_eq!(lines.len(), 2);
        assert_eq!(line_text(&lines[0]), "· follow_up: ");
        assert_eq!(line_text(&lines[1]), "[image 800×600 image/png]");
    }

    // Plan Task 14 (skills.md §10.1): `UserOrigin::Skill` renders collapsed — the exact
    // `▸ skill: <name> (<size>)` shape the spec names — rather than the generic dim
    // one-liner every other origin note gets above.
    #[test]
    fn skill_origin_note_renders_the_collapsed_name_and_size() {
        let body = "<skill name=\"code-review\" path=\"/repo/.hephaestus/skills/code-review\">\
                     …the expanded body…</skill>";
        let item = crate::chat::ChatItem::OriginNote {
            origin: UserOrigin::Skill,
            text: body.to_string(),
            images: Vec::new(),
        };
        let lines = render_chat_item(&item, None);
        assert_eq!(lines.len(), 1);
        let rendered = line_text(&lines[0]);
        assert!(rendered.starts_with("▸ skill: code-review ("), "{rendered}");
        assert!(rendered.ends_with(" KB)"), "{rendered}");
        // Not the generic `·`-prefixed, first-line-only rendering other origins get.
        assert!(!rendered.starts_with('·'), "{rendered}");
        assert!(!rendered.contains("<skill"), "{rendered}");
    }

    // The catalog message carries no `<skill name="…">` wrapper (skills.md §4.3) — it
    // still collapses, labeled as a catalog rather than a name it does not have.
    #[test]
    fn skill_catalog_note_renders_collapsed_without_a_name() {
        let item = crate::chat::ChatItem::OriginNote {
            origin: UserOrigin::Skill,
            text: "<available_skills>\n- code-review: …\n</available_skills>".to_string(),
            images: Vec::new(),
        };
        let lines = render_chat_item(&item, None);
        assert_eq!(lines.len(), 1);
        let rendered = line_text(&lines[0]);
        assert!(rendered.starts_with("▸ skill catalog ("), "{rendered}");
        assert!(rendered.ends_with(" KB)"), "{rendered}");
    }

    // docs/design/mcp.md §15.2: the MCP tool catalog is one `Synthetic` message; it collapses to
    // `▸ MCP tools (<size>)` and every other synthetic note stays the generic first-line row.
    #[test]
    fn the_mcp_tool_catalog_note_renders_collapsed_with_its_size() {
        let text = "<available_mcp_tools>\nMCP servers the user configured add these tools.\n\
                    - fixture/echo(text): Echo back the given text.\n</available_mcp_tools>";
        let item = crate::chat::ChatItem::OriginNote {
            origin: UserOrigin::Synthetic,
            text: text.to_string(),
            images: Vec::new(),
        };
        let lines = render_chat_item(&item, None);
        assert_eq!(lines.len(), 1);
        assert_eq!(
            line_text(&lines[0]),
            format!("▸ MCP tools ({})", format_kb(text.len()))
        );
        assert!(!line_text(&lines[0]).contains("fixture"));
    }

    #[test]
    fn only_a_synthetic_note_that_opens_with_the_tag_is_the_mcp_tool_catalog() {
        let block = "<available_mcp_tools>\n- a/b(): c\n</available_mcp_tools>";
        assert_eq!(
            mcp_tools_note_label(UserOrigin::Synthetic, block),
            Some(format!("MCP tools ({})", format_kb(block.len())))
        );
        // Another origin carrying the tag, and a synthetic note that does not begin with it.
        assert_eq!(mcp_tools_note_label(UserOrigin::Skill, block), None);
        assert_eq!(mcp_tools_note_label(UserOrigin::FollowUp, block), None);
        assert_eq!(
            mcp_tools_note_label(UserOrigin::Synthetic, "You are in plan mode."),
            None
        );
        assert_eq!(
            mcp_tools_note_label(UserOrigin::Synthetic, &format!(" {block}")),
            None
        );
        let other = crate::chat::ChatItem::OriginNote {
            origin: UserOrigin::Synthetic,
            text: "You are in plan mode.".to_string(),
            images: Vec::new(),
        };
        assert_eq!(
            line_text(&render_chat_item(&other, None)[0]),
            "· synthetic: You are in plan mode."
        );
    }

    #[test]
    fn skill_note_label_formats_kilobytes_to_one_decimal() {
        // 2150 bytes / 1024 = 2.0996… -> "2.1 KB" — the spec's own worked example.
        let text = format!(
            "<skill name=\"code-review\" path=\"/x\">{}</skill>",
            "a".repeat(2150 - "<skill name=\"code-review\" path=\"/x\"></skill>".len())
        );
        assert_eq!(text.len(), 2150);
        assert_eq!(skill_note_label(&text), "skill: code-review (2.1 KB)");
    }

    #[test]
    fn assistant_chat_item_renders_thinking_before_text() {
        let item = crate::chat::ChatItem::Assistant {
            thinking: "the fixture is stale".to_string(),
            text: "on it".to_string(),
            images: Vec::new(),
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

        // Running: heat glyph, bold name, plain summary.
        let lines = render_chat_item(
            &crate::chat::ChatItem::Tool(card(ToolCardState::Running)),
            None,
        );
        assert_eq!(block_text(&lines), "⠋ bash cargo test");
        assert_eq!(
            lines[0].spans[0].style.fg,
            Some(theme::HEAT),
            "running glyph is heat — happening now"
        );
        assert!(
            lines[0].spans[1]
                .style
                .add_modifier
                .contains(Modifier::BOLD),
            "tool name is bold"
        );

        // Ok: the ✓ cell is green; the preview indents 2 and is dim.
        let lines = render_chat_item(
            &crate::chat::ChatItem::Tool(card(ToolCardState::Ok {
                preview: vec!["ok. 97 passed".to_string()],
            })),
            None,
        );
        assert_eq!(block_text(&lines), "✓ bash cargo test\n  ok. 97 passed");
        assert_eq!(
            lines[0].spans[0].style.fg,
            Some(theme::GOOD),
            "the ✓ cell is good-green"
        );
        assert!(lines[1].spans[0].style.add_modifier.contains(Modifier::DIM));

        // Failed: red ✗, the message red and indented under the header.
        let lines = render_chat_item(
            &crate::chat::ChatItem::Tool(card(ToolCardState::Failed {
                message: "exit 101".to_string(),
            })),
            None,
        );
        assert_eq!(block_text(&lines), "✗ bash cargo test\n  exit 101");
        assert_eq!(
            lines[0].spans[0].style.fg,
            Some(theme::BAD),
            "the ✗ cell is bad-red"
        );
        assert_eq!(
            lines[1].spans[0].style.fg,
            Some(theme::BAD),
            "the message is bad-red"
        );

        // Skipped (the denied-by-approver case the user actually hit with `date`):
        // muted ⊘ plus the reason — neutral, not a warning ("did not run" is not a failure,
        // `web/src/ui/ToolCard.tsx`'s own doc on its one non-heat/steel/good/bad state).
        let lines = render_chat_item(
            &crate::chat::ChatItem::Tool(card(ToolCardState::Skipped {
                reason: SyntheticReason::Denied,
                message: String::new(),
            })),
            None,
        );
        assert_eq!(block_text(&lines), "⊘ bash cargo test\n  skipped: denied");
        assert_eq!(
            lines[0].spans[0].style.fg,
            Some(theme::TEXT_MUTED),
            "the ⊘ cell is muted — neutral, not a warning"
        );
    }

    // --- Markdown-lite (spec §5 (v2)) -------------------------------------------------

    // The grammar's happy paths: heading, bullet, inline code, bold — assistant text
    // flows through the same pass via `render_chat_item`.
    #[test]
    fn markdown_lite_renders_headings_bullets_code_and_bold() {
        let lines =
            render_markdown_lite("# Plan\n- run `cargo test` now\nthis is **important** work");
        assert_eq!(line_text(&lines[0]), "Plan");
        assert!(
            lines[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::BOLD | Modifier::UNDERLINED),
            "headings are bold underlined"
        );
        assert_eq!(line_text(&lines[1]), "• run cargo test now");
        let code = lines[1]
            .spans
            .iter()
            .find(|s| s.content == "cargo test")
            .expect("code span");
        assert_eq!(
            code.style.fg,
            Some(theme::STEEL),
            "inline code carries steel"
        );
        assert_eq!(line_text(&lines[2]), "this is important work");
        let bold = lines[2]
            .spans
            .iter()
            .find(|s| s.content == "important")
            .expect("bold span");
        assert!(bold.style.add_modifier.contains(Modifier::BOLD));
    }

    // A fenced block renders behind the dim border with the language tag on the corner
    // line, and backticks nested INSIDE the fence stay literal (no inline parsing).
    #[test]
    fn markdown_lite_fences_keep_nested_backticks_literal() {
        let lines = render_markdown_lite("```rust\nlet x = `weird`;\n```\ndone");
        assert_eq!(line_text(&lines[0]), "  ╭─ rust");
        assert_eq!(line_text(&lines[1]), "  │ let x = `weird`;");
        assert_eq!(line_text(&lines[2]), "  ╰─");
        assert_eq!(line_text(&lines[3]), "done");
        // The code line's content is one raw span — the backticks were not parsed.
        assert_eq!(lines[1].spans[1].content, "let x = `weird`;");
    }

    // An unterminated fence renders as fence-open plus code lines to the end — no panic,
    // nothing dropped.
    #[test]
    fn markdown_lite_unterminated_fence_renders_open_not_panics() {
        let lines = render_markdown_lite("before\n```sh\necho hi");
        assert_eq!(line_text(&lines[0]), "before");
        assert_eq!(line_text(&lines[1]), "  ╭─ sh");
        assert_eq!(line_text(&lines[2]), "  │ echo hi");
        assert_eq!(lines.len(), 3);
    }

    // Bold spanning a wrap (a `**` pair split across a line break): the per-line parser
    // treats each half as unterminated and renders the markers literally — honest, and
    // never a panic. An unterminated backtick behaves the same.
    #[test]
    fn markdown_lite_unterminated_inline_markers_render_literally() {
        let lines = render_markdown_lite("start **bold\nspans wrap** end\nand `open code");
        assert_eq!(line_text(&lines[0]), "start **bold");
        assert_eq!(line_text(&lines[1]), "spans wrap** end");
        assert_eq!(line_text(&lines[2]), "and `open code");
    }

    // --- Welcome header (spec §5 (v2)) ------------------------------------------------

    #[test]
    fn welcome_header_shows_identity_facts_and_keys() {
        let lines = render_welcome("0.1.0", Some("sonnet"), "hephaestus", 6);
        assert_eq!(line_text(&lines[0]), "hephaestus 0.1.0");
        assert_eq!(
            lines[0].spans[0].style.fg,
            Some(theme::STEEL),
            "the wordmark carries steel — identity, not something happening"
        );
        assert_eq!(line_text(&lines[1]), "sonnet · hephaestus · 6 tools");
        assert_eq!(
            line_text(&lines[2]),
            "Enter send · /help commands · /model switch"
        );
        // The "none" placeholder reads as the honest no-provider label (spec §5.7 (v2)).
        let lines = render_welcome("0.1.0", None, "w", 6);
        assert!(line_text(&lines[1]).starts_with("no provider"));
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
        assert_eq!(text, "context compacted — 4 tool outputs trimmed");

        let text = block_text(&render_chat_item(
            &crate::chat::ChatItem::TurnNote {
                turn: TurnId(3),
                reason: TurnEndReason::Aborted,
            },
            None,
        ));
        assert_eq!(text, "turn 3 ended: aborted");
    }

    /// `ChatItem::ModeChanged` (permission-modes.md §12.1's web row, ported): applied renders
    /// `permission mode · ask → plan`; still-pending gets the same `· next turn` qualifier the
    /// status segment uses.
    #[test]
    fn mode_changed_renders_ask_to_plan_and_the_pending_qualifier() {
        let text = block_text(&render_chat_item(
            &crate::chat::ChatItem::ModeChanged {
                from: PermissionMode::Ask,
                to: PermissionMode::Plan,
                pending: false,
            },
            None,
        ));
        assert_eq!(text, "permission mode · ask → plan");

        let text = block_text(&render_chat_item(
            &crate::chat::ChatItem::ModeChanged {
                from: PermissionMode::Ask,
                to: PermissionMode::Plan,
                pending: true,
            },
            None,
        ));
        assert_eq!(text, "permission mode · ask → plan · next turn");
    }

    // Defect fix, 2026-09-02 (compaction.md §9.1 item 4): the compacted row's human wording,
    // no log jargon — mirrors `web/src/ui/Transcript.tsx`'s `causeText` test suite verbatim.
    #[test]
    fn shadow_cause_detail_uses_human_wording_not_log_jargon() {
        // Singular tool output.
        assert_eq!(
            shadow_cause_detail(&ShadowCause::Pruning { nodes_pruned: 1 }),
            "1 tool output trimmed"
        );
        // Plural, and the batch total, not a per-shadow count.
        assert_eq!(
            shadow_cause_detail(&ShadowCause::Pruning { nodes_pruned: 9 }),
            "9 tool outputs trimmed"
        );
        assert!(!shadow_cause_detail(&ShadowCause::Pruning { nodes_pruned: 9 }).contains("node"));

        // Summary: model plus the before -> after delta, thousands-grouped.
        assert_eq!(
            shadow_cause_detail(&ShadowCause::Summary {
                model: "claude-x".to_string(),
                tokens_before: 1200,
                tokens_after: 400,
            }),
            "summarized by claude-x (1,200 → 400 tokens)"
        );

        // OversizedOutput (pre-existing, unrelated eviction cause) keeps its own wording.
        assert_eq!(
            shadow_cause_detail(&ShadowCause::OversizedOutput {
                path: "/tmp/evicted.txt".to_string(),
                bytes: 5000,
                tokens: 900,
            }),
            "oversized output → /tmp/evicted.txt"
        );
    }

    #[test]
    fn grouped_inserts_thousands_separators() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(9), "9");
        assert_eq!(grouped(400), "400");
        assert_eq!(grouped(1200), "1,200");
        assert_eq!(grouped(1_200_000), "1,200,000");
    }

    // --- Compaction (compaction.md §9.1, compaction-plan.md Task 13) ------------------

    /// The "compacting" placeholder renders plain dim text, no spinner (§9.1 item 3: "no
    /// lying spinner").
    #[test]
    fn compacting_placeholder_renders_its_line() {
        let text = block_text(&render_chat_item(&crate::chat::ChatItem::Compacting, None));
        assert_eq!(text, "compacting…");
    }

    #[test]
    fn compaction_strategy_tag_matches_the_wire() {
        assert_eq!(compaction_strategy_tag(CompactionStrategy::Prune), "prune");
        assert_eq!(
            compaction_strategy_tag(CompactionStrategy::Summarize),
            "summarize"
        );
    }

    /// `compaction_outcome_sentence` mirrors `web/src/runtime/reducer.ts`'s
    /// `compactionOutcomeSentence` VERBATIM (Task 13's own requirement) — one case per
    /// `CompactionOutcome` variant, matching the reducer's own `reducer.test.ts` fixtures.
    #[test]
    fn compaction_outcome_sentence_matches_the_web_client_verbatim() {
        // `Compacted`, tier 1 (`Prune`): no token counts — the base sentence only.
        assert_eq!(
            compaction_outcome_sentence(&CompactionOutcome::Compacted {
                strategy: CompactionStrategy::Prune,
                range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 2)).unwrap(),
                shadows: vec![Seq(3), Seq(4)],
                tokens_before: None,
                tokens_after: None,
            }),
            "compacted (prune): 2 shadows appended"
        );
        // Singular "shadow" for a count of exactly one.
        assert_eq!(
            compaction_outcome_sentence(&CompactionOutcome::Compacted {
                strategy: CompactionStrategy::Prune,
                range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap(),
                shadows: vec![Seq(3)],
                tokens_before: None,
                tokens_after: None,
            }),
            "compacted (prune): 1 shadow appended"
        );
        // `Compacted`, tier 2 (`Summarize`): the token delta is appended.
        assert_eq!(
            compaction_outcome_sentence(&CompactionOutcome::Compacted {
                strategy: CompactionStrategy::Summarize,
                range: SurfaceRange::new(StepId::new(0, 0), StepId::new(2, 4)).unwrap(),
                shadows: vec![Seq(9)],
                tokens_before: Some(156_000),
                tokens_after: Some(107_884),
            }),
            "compacted (summarize): 1 shadow appended, 156000 → 107884 tokens"
        );
        assert_eq!(
            compaction_outcome_sentence(&CompactionOutcome::NothingToDo),
            "nothing to compact"
        );
        assert_eq!(
            compaction_outcome_sentence(&CompactionOutcome::Rejected {
                reason: "summary shorter than 10% of the range it replaces".to_string(),
            }),
            "compaction rejected: summary shorter than 10% of the range it replaces"
        );
        assert_eq!(
            compaction_outcome_sentence(&CompactionOutcome::Unavailable {
                reason: CompactionUnavailable::NoContextWindow,
            }),
            "compaction unavailable: this model has no configured context window, so \
             compaction cannot measure a budget"
        );
        assert_eq!(
            compaction_outcome_sentence(&CompactionOutcome::Unavailable {
                reason: CompactionUnavailable::NoUsageObserved,
            }),
            "compaction unavailable: no token usage has been observed yet for this session"
        );
        assert_eq!(
            compaction_outcome_sentence(&CompactionOutcome::Unavailable {
                reason: CompactionUnavailable::BudgetExhausted,
            }),
            "compaction unavailable: the configured context window leaves no budget once the \
             preamble and output reserve are subtracted"
        );
        assert_eq!(
            compaction_outcome_sentence(&CompactionOutcome::Unavailable {
                reason: CompactionUnavailable::NoProvider,
            }),
            "compaction unavailable: the provider call failed"
        );
        assert_eq!(
            compaction_outcome_sentence(&CompactionOutcome::RangeIllegal {
                detail: "range crosses an undispatched call".to_string(),
            }),
            "compaction failed: range crosses an undispatched call"
        );
    }

    // --- Streaming items (spec §5.6 (v2) + server spec §6.4.2) ------------------------

    /// A mid-stream fixture: thinking arrived whole, text has a HALF-ARRIVED fenced code
    /// block (the fence opened, no close yet).
    fn mid_stream_item() -> crate::chat::ChatItem {
        crate::chat::ChatItem::Streaming {
            step: StepId::new(0, 0),
            thinking: "the test needs a fixture".to_string(),
            text: "running:\n```sh\ncargo test".to_string(),
        }
    }

    // The streaming item renders like the final Assistant item — thinking dim/italic,
    // text through markdown-lite — and a half-open fence mid-stream renders as fence-open
    // code lines, no panic; the heat "▌" cursor marks the live tail.
    #[test]
    fn streaming_item_renders_half_open_fence_with_cursor() {
        let lines = render_chat_item(&mid_stream_item(), None);
        assert_eq!(line_text(&lines[0]), "the test needs a fixture");
        assert_eq!(
            lines[0].spans[0].style.add_modifier,
            Modifier::DIM | Modifier::ITALIC,
            "thinking is dim/italic, as the final rendering does"
        );
        assert_eq!(line_text(&lines[1]), "running:");
        assert_eq!(line_text(&lines[2]), "  ╭─ sh");
        assert_eq!(
            line_text(&lines[3]),
            "  │ cargo test▌",
            "the half-arrived code line renders behind the fence gutter, cursor at the tail"
        );
        let cursor = lines[3].spans.last().expect("cursor span");
        assert_eq!(cursor.content.as_ref(), "▌");
        assert_eq!(
            cursor.style.fg,
            Some(theme::HEAT),
            "the live cursor carries heat — the one other thing genuinely happening"
        );
    }

    // The cursor exists only WHILE streaming: the resolved Assistant item (same content)
    // renders without it.
    #[test]
    fn streaming_cursor_absent_from_the_resolved_assistant_item() {
        let resolved = render_chat_item(
            &crate::chat::ChatItem::Assistant {
                thinking: "the test needs a fixture".to_string(),
                text: "running:\n```sh\ncargo test".to_string(),
                images: Vec::new(),
            },
            None,
        );
        assert!(
            !block_text(&resolved).contains('▌'),
            "no cursor after resolve: {resolved:?}"
        );
    }

    // A still-empty streaming item (pre-created by RequestStarted, no delta yet) renders
    // as the dim "thinking…" shimmer line (spec §5.6 (v2)).
    #[test]
    fn empty_streaming_item_renders_the_thinking_shimmer() {
        let lines = render_chat_item(
            &crate::chat::ChatItem::Streaming {
                step: StepId::new(0, 0),
                thinking: String::new(),
                text: String::new(),
            },
            None,
        );
        assert_eq!(lines.len(), 1);
        assert_eq!(
            line_text(&lines[0]),
            format!("{} thinking…", SPINNER_FRAMES[0])
        );
        assert_eq!(lines[0].spans[0].style.add_modifier, Modifier::DIM);
    }

    // TestBackend snapshot of a mid-stream state — the streaming item on an actual
    // terminal buffer (plan's snapshot shape: text content, not per-cell styling).
    #[test]
    fn mid_stream_state_snapshot() {
        let rows = snapshot(render_chat_item(&mid_stream_item(), None), 40, 5);
        assert_eq!(
            rows,
            vec![
                "the test needs a fixture",
                "running:",
                "  ╭─ sh",
                "  │ cargo test▌",
                "",
            ]
        );
    }
}
