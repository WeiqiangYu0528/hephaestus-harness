//! The session screen — the ONE screen of the chat-first v2 UX (spec tui-crate.md §5 (v2)):
//! chat transcript viewport, composer, status bar, and the `/sessions` overlay.
//!
//! The viewport is a window over the flattened lines of whichever view is active — the chat
//! projection by default, the raw wire log while `/wire` is on (spec §5 (v2)) — and because
//! both underlying models are append-mostly, a scrolled position is stable: pinned to the
//! bottom the window follows new items, scrolled up it does not jump (plan Task 7 test 2).
//! `Enter` routes plain text to `App::submit_line` (the capability branch and the queue
//! live there) and `/`-prefixed lines to the slash commands of `command.rs`. `Esc` closes
//! the modal on top, else clears the composer, else — while a turn runs — interrupts it
//! (`turn/interrupt` on the control path, server-crate.md §6.4.5c); `Ctrl+C` quits
//! (spec §5 (v2)).

use std::io::Write;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use hephaestus_events::Seq;
use hephaestus_protocol::{HiddenFilter, Request};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Paragraph;

use crate::app::{App, Effect, LIST_LIMIT, roster_index};
use crate::command::{self, Command};
use crate::editor::{Editor, EditorAction};
use crate::render;
use crate::screens::approval::{self, PendingApproval};
use crate::screens::model_picker::{self, ModelPickerState};
use crate::screens::overlay::{self, OverlayState};
use crate::screens::question::{self, PendingQuestion};
use crate::screens::skills::{self, SkillEntry, SkillsOverlayState};
use crate::theme;
use crate::trace_stats::{self, NO_TIMING_YET};
use crate::transcript::{Block, BlockBody, Transcript};

/// The session screen's UI state (spec §5 (v2)). Fields are `pub` because `app.rs` owns the
/// struct (there is only one screen now) while this module owns the behavior; both sides
/// read and write the same bookkeeping.
#[derive(Debug, Default)]
pub struct SessionState {
    /// The composer of spec §5.2 (built in `editor.rs`; consumed here). Preserved across
    /// session switches — `App::set_session` never resets it (spec §5 (v2)).
    pub editor: Editor,
    /// `None` = pinned to the bottom (the window follows new items); `Some(top)` = a fixed
    /// first-visible-line index. Appending never moves a `Some` — which is exactly
    /// "scrolled up does not jump" (plan Task 7 test 2).
    pub scroll_top: Option<usize>,
    /// Whether `stream/subscribe` has been answered for the current session — the switch
    /// and `/new` chains consult it to know an unsubscribe is owed (spec §5 (v2)).
    pub subscribed: bool,
    /// Viewport height in rows, cached at draw time: the key handlers' page math runs in
    /// `update`, which owns no layout (Constraint 10) — the last drawn frame's geometry is
    /// the honest approximation.
    pub viewport_height: u16,
    /// Total flattened transcript lines at the last draw, cached for the same reason.
    pub total_lines: usize,
    /// The `/sessions` overlay, when open (spec §5 (v2): the demoted picker as a modal).
    pub overlay: Option<OverlayState>,
    /// The `/model` picker, when open (tui-crate.md §5.8) — the same modal shape as the
    /// `/sessions` overlay. Mutually exclusive with it structurally: each is opened by a
    /// slash command, and the composer is unreachable while either modal owns the keys.
    pub model_picker: Option<ModelPickerState>,
    /// The `/skills` overlay, when open (skills.md §10.1) — the same modal shape as
    /// `/sessions` and `/model`, mutually exclusive with both the same way.
    pub skills_overlay: Option<crate::screens::skills::SkillsOverlayState>,
    /// Approvals awaiting an answer, oldest first (tui-crate.md §10's retirement,
    /// 2026-08-22). The FRONT entry is the modal on screen; the rest are queued. Unlike the
    /// other two modals this one is opened by the SERVER — a `Notification::ApprovalRequest`
    /// whose gate is blocked on our answer (server-crate.md §6.4.5a) — which is exactly why
    /// it outranks them for the keyboard: the other two are waiting on a human, this one has
    /// a turn waiting on it.
    pub approvals: Vec<PendingApproval>,
    /// Questions the model has put to the human (`ask_user`), oldest first, the front one on
    /// screen. Opened by the SERVER like an approval — a `Notification::QuestionRequest` for the
    /// session this screen shows, with a turn parked on the answer — so it outranks the three
    /// overlays for the keyboard; a pending APPROVAL outranks it, and the question's draft waits
    /// in its own entry meanwhile (`screens/question.rs`). Only the attached session's questions
    /// are ever queued.
    pub questions: Vec<PendingQuestion>,
}

/// Handle one key on the session screen: `Ctrl+C` quits from anywhere (spec §5 (v2)); an
/// open overlay owns the keyboard next; then `Enter` submits, `Esc` clears/explains,
/// `PgUp`/`PgDn` scroll, and everything else is the editor's vocabulary via
/// `EditorAction::from_key`.
pub fn handle_key<W: Write>(app: &mut App<W>, key: KeyEvent) -> Vec<Effect> {
    if key.kind == KeyEventKind::Release {
        return Vec::new();
    }
    // Ctrl+C: quit gracefully, the same path as /quit (spec §5 (v2)) — raw mode delivers
    // it as an ordinary key event through the input thread, so this arm IS the handler.
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return vec![Effect::Quit];
    }
    // The approval modal outranks the other two: the server's turn is BLOCKED on its
    // answer (server-crate.md §6.4.5a), while `/sessions` and `/model` are merely waiting
    // on a human.
    if !app.ui().approvals.is_empty() {
        return approval::handle_key(app, key);
    }
    // A question is the same kind of gate — a turn parked on a human — one step below an
    // approval, and above the overlays for the same reason the approval is.
    if !app.ui().questions.is_empty() {
        return question::handle_key(app, key);
    }
    if app.ui().overlay.is_some() {
        return overlay::handle_key(app, key);
    }
    if app.ui().model_picker.is_some() {
        return model_picker::handle_key(app, key);
    }
    if app.ui().skills_overlay.is_some() {
        return skills::handle_key(app, key);
    }
    match key.code {
        KeyCode::Enter => submit(app),
        KeyCode::Esc => escape(app),
        // `Shift+Tab` cycles the session's permission mode (permission-modes.md §12.2
        // Ruling P14) — below the four overlay guards above, so it is inert while any modal
        // owns the keyboard. Matched on `BackTab` alone, no `key.modifiers` check: crossterm
        // delivers Shift+Tab as `KeyCode::BackTab` on most terminals rather than `Tab` with a
        // SHIFT modifier (review 1's own measurement, tui-crate.md §13's restyle note) — and
        // `EditorAction::from_key` (`editor.rs`) has no `BackTab` arm, so this was reaching
        // the composer as a silent no-op before this arm existed.
        KeyCode::BackTab => app.cycle_mode(),
        KeyCode::PageUp => {
            scroll(app, true);
            Vec::new()
        }
        KeyCode::PageDown => {
            scroll(app, false);
            Vec::new()
        }
        _ => {
            if let Some(action) = EditorAction::from_key(&key) {
                app.ui_mut().editor.apply(action);
            }
            Vec::new()
        }
    }
}

/// `Enter`: take the line from the composer; a blank line is a non-event (the REPL's
/// `Nothing`), a `/`-prefixed line is a slash command, and plain text is `say` via
/// `App::submit_line` — which owns the capability branch and the queued-submit slot
/// (spec §5.2, §3.1).
fn submit<W: Write>(app: &mut App<W>) -> Vec<Effect> {
    let line = app.ui_mut().editor.submit();
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.starts_with('/') {
        let command_line = trimmed.to_string();
        return dispatch_command(app, &command_line);
    }
    app.submit_line(line)
}

/// `Esc` (spec §5 (v2)), precedence UNCHANGED — modal → composer-clear → interrupt: the
/// modal cases (approval, question, `/sessions`, `/model`) are handled before this is reached, so
/// here it clears a non-empty composer, and only with nothing to clear does it reach the
/// turn.
///
/// While a turn runs that last step is now a REAL `turn/interrupt` on the control path
/// (`App::interrupt_turn`; server-crate.md §6.4.5c), retiring the honesty notice this arm
/// used to carry — the server's reader/writer split landed, so the limitation it named is
/// gone. With nothing to clear and nothing running it stays a quiet no-op: the server
/// answers an idle interrupt `-32008 NoActiveTurn`, and asking a question whose answer is
/// already known is noise (server spec §6.4.4).
fn escape<W: Write>(app: &mut App<W>) -> Vec<Effect> {
    if !app.ui().editor.text().is_empty() {
        app.ui_mut().editor.clear();
        return Vec::new();
    }
    if matches!(app.turn(), crate::app::TurnState::Running { .. }) {
        return app.interrupt_turn();
    }
    Vec::new()
}

/// One page of scroll (plan Task 7): `up` moves the window toward the top and detaches it
/// from the bottom; paging down past the last line re-pins it.
fn scroll<W: Write>(app: &mut App<W>, up: bool) {
    let state = app.ui_mut();
    // One page = the viewport height as of the last draw (never zero: a first key before
    // any draw scrolls by one line rather than not at all).
    let page = (state.viewport_height as usize).max(1);
    let max_top = state.total_lines.saturating_sub(page);
    if up {
        let current = state.scroll_top.unwrap_or(max_top);
        state.scroll_top = Some(current.saturating_sub(page));
    } else if let Some(top) = state.scroll_top {
        let next = top.saturating_add(page);
        // Reaching (or passing) the bottom re-pins: following new items resumes.
        state.scroll_top = if next >= max_top { None } else { Some(next) };
    }
}

// ---------------------------------------------------------------------------------------
// Slash commands (spec §5 (v2))
// ---------------------------------------------------------------------------------------

/// Dispatch one parsed slash command (spec §5.3's table + the v2 additions, spec §5 (v2)).
/// Parse failures are a LOCAL notice — nothing is sent; protocol commands go through
/// `App::issue_request`, which refuses with a notice while a request is in flight
/// (spec §3.1).
fn dispatch_command<W: Write>(app: &mut App<W>, line: &str) -> Vec<Effect> {
    // skills Task 12/16: `known_skills` is populated from `skill/list`; today it is always
    // empty (see `App::known_skills`'s own doc), so only `/skill <name>` and `/skills` are
    // reachable end to end — the `/name` sugar has nothing to resolve against yet.
    let known_skills: Vec<&str> = app.known_skills().iter().map(String::as_str).collect();
    let command = match command::parse(line, &known_skills) {
        Ok(command) => command,
        Err(error) => {
            app.push_notice(error.to_string());
            return Vec::new();
        }
    };
    match command {
        Command::Sessions => {
            // Open the overlay only when the list request actually went out — an overlay
            // over a refused request would sit empty and lie about being current.
            let effects = app.issue_request(Request::ListSessions {
                limit: LIST_LIMIT,
                cwd: None,
                hidden: HiddenFilter::Exclude,
            });
            if !effects.is_empty() {
                app.ui_mut().overlay = Some(OverlayState::default());
            }
            effects
        }
        Command::New => app.new_session(),
        Command::Model { name } => model_command(app, name),
        Command::Status => {
            app.push_notice(status_text(app));
            Vec::new()
        }
        Command::Wire => {
            let on = app.toggle_wire_trace();
            app.push_notice(if on {
                "wire view on — raw frames and event lines replace the chat view \
                 (tui-crate.md §5 (v2))"
            } else {
                "wire view off"
            });
            Vec::new()
        }
        Command::Help => {
            app.push_notice(command::HELP);
            Vec::new()
        }
        Command::Quit => vec![Effect::Quit],
        // `/skills` (skills.md §10.1): open the overlay over whatever the app currently
        // holds — no wire request exists to make yet (`skill/list` is Task 11/12), so
        // unlike `/sessions` above this never refuses: there is nothing in flight to
        // refuse against, and an empty overlay is the honest v1 answer.
        Command::Skills => {
            let entries = app
                .known_skills()
                .iter()
                .map(|name| SkillEntry {
                    name: name.clone(),
                    description: String::new(),
                })
                .collect();
            app.ui_mut().skills_overlay = Some(SkillsOverlayState::new(entries, Vec::new()));
            Vec::new()
        }
        // `/skill <name> [args]` (skills.md §10.1, §7.1/§7.2): one `SkillInvocation`, no
        // human content — the minimal legal `turn/submit` (protocol `request.rs` test 3).
        Command::Skill { name, arguments } => app.submit_skill(name, arguments),
        Command::Context | Command::Log { .. } | Command::Seq { .. } => {
            let Some(session) = app.session().map(|s| s.id.clone()) else {
                app.push_notice("no session yet — still connecting");
                return Vec::new();
            };
            let request = match command {
                Command::Context => Request::GetContext { session },
                Command::Log { from, limit, kinds } => Request::GetEvents {
                    session,
                    from_seq: Seq(from),
                    limit,
                    kinds: if kinds.is_empty() { None } else { Some(kinds) },
                },
                // `/seq` answers with full events rendered as raw lines (`Response::Events`
                // in app.rs) — MORE than the context line the user came from: step, slot,
                // origin, content (the cli spec §5.2 provenance contract).
                Command::Seq { seqs } => Request::GetEventsBySeq {
                    session,
                    seqs: seqs.into_iter().map(Seq).collect(),
                },
                Command::Export { .. }
                | Command::Compact
                | Command::Sessions
                | Command::New
                | Command::Model { .. }
                | Command::Status
                | Command::Wire
                | Command::Help
                | Command::Quit
                | Command::Skills
                | Command::Skill { .. } => {
                    unreachable!("local commands, /export and /compact are handled above/below")
                }
            };
            app.issue_request(request)
        }
        // `/export` is its own arm, not folded into the one above: it is no longer a single
        // request/response — `log/export` left the wire (gateway-crate.md §9.1) — but a
        // page-and-write loop `App::issue_export` drives across several replies.
        Command::Export { path } => {
            let Some(session) = app.session().map(|s| s.id.clone()) else {
                app.push_notice("no session yet — still connecting");
                return Vec::new();
            };
            app.issue_export(session, path)
        }
        // `/compact` (compaction.md §6.1, §9.1 item 2, compaction-plan.md Task 13): a single
        // `turn/compact` request/response, like `Context`/`Log`/`Seq` above, but kept as its
        // OWN arm rather than folded into that group — it needs no fields out of `command`
        // (unlike `Log`'s `from`/`limit`/`kinds`), so there is nothing that inner match would
        // add. Both `range` and `strategy` are `None`: the harness owns the cut. The reply
        // renders through `App::on_response`'s `Response::Compacted` arm.
        Command::Compact => {
            let Some(session) = app.session().map(|s| s.id.clone()) else {
                app.push_notice("no session yet — still connecting");
                return Vec::new();
            };
            app.issue_request(Request::Compact {
                session,
                range: None,
                strategy: None,
            })
        }
    }
}

/// `/model` (tui-crate.md §5.8): with no name, open the picker modal; with a name, switch
/// directly — matched against the roster by name (exact), then model tag (exact). A model
/// switch is a NEW session in the process cwd — a session's model is fixed at its start —
/// via `App::switch_model`'s chain. An empty roster refuses honestly: there is nothing to
/// pick, and the fix is configuration, not the TUI. An unknown name is a LOCAL notice
/// listing the roster — nothing is sent on the wire.
fn model_command<W: Write>(app: &mut App<W>, name: Option<String>) -> Vec<Effect> {
    if app.models().is_empty() {
        app.push_notice(
            "no models to pick: no provider was found — start Ollama, set ANTHROPIC_API_KEY / \
             OPENAI_API_KEY, or write hephaestus.toml, then relaunch (provider-wiring §3.9; \
             tui-crate.md §5.8)",
        );
        return Vec::new();
    }
    match name {
        None => {
            // Open on the active session's choice (Enter-without-moving is then the
            // harmless "already on" notice); an unmatched or absent session opens on the
            // default (first) row.
            let selected = app
                .session()
                .and_then(|s| roster_index(app.models(), &s.model))
                .unwrap_or(0);
            app.ui_mut().model_picker = Some(ModelPickerState::new(selected));
            Vec::new()
        }
        Some(name) => match roster_index(app.models(), &name) {
            Some(index) => {
                let choice = app.models()[index].clone();
                app.switch_model(&choice)
            }
            None => {
                let listed = app
                    .models()
                    .iter()
                    .map(|m| {
                        format!(
                            "  {}  ·  {}  ·  {}",
                            m.name,
                            m.model_tag,
                            render::endpoint_label(&m.dialect, &m.base_url)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                app.push_notice(format!(
                    "unknown model {name:?} — nothing sent; the configured models are \
                     (tui-crate.md §5.8):\n{listed}"
                ));
                Vec::new()
            }
        },
    }
}

/// The `/status` text (spec §5 (v2)): the capability roster that left the status bar, the
/// handshake's server-reported versions (the far end of the pipe may be any build), the
/// full session id, the cwd, and the model roster with its default and active choices
/// marked (tui-crate.md §5.8).
fn status_text<W: Write>(app: &App<W>) -> String {
    let caps = app.capabilities();
    let (session_line, cwd_line) = match app.session() {
        Some(summary) => (
            format!("session   {}", summary.id.as_str()),
            format!("cwd       {}", summary.cwd),
        ),
        None => (
            "session   (none yet)".to_string(),
            format!("cwd       {}", app.cwd()),
        ),
    };
    format!(
        "server    {} · protocol {} · schema {}\n\
         served    {}\n\
         not yet   {}\n\
         {session_line}\n\
         {cwd_line}\n\
         {}\n\
         {}",
        app.server_version(),
        app.protocol_version(),
        app.schema_version(),
        render::capability_list(&caps.served),
        render::capability_list(&caps.not_yet_served),
        trace_stats_text(app),
        models_text(app),
    )
}

/// The stats line (observability-plan.md Task 8; observability.md §6, §4.6): the same sentence
/// shape as the web trace tab's footer, with the same independent per-group gating and the
/// same honest empty state (§4.8 state 1's own wording) when nothing has been measured yet.
fn trace_stats_text<W: Write>(app: &App<W>) -> String {
    let stats = app.trace_stats();
    let tokens = app.tokens().map(|t| (t.input, t.output));
    match trace_stats::trace_stats_line(&stats, tokens) {
        Some(line) => format!("stats     {line}"),
        None => format!("stats     {NO_TIMING_YET}"),
    }
}

/// The `/status` models section (tui-crate.md §5.8): the roster, one `name · tag ·
/// endpoint` row per choice, the default (first) and the active session's choice marked;
/// an empty roster says so and points at the configuration.
fn models_text<W: Write>(app: &App<W>) -> String {
    if app.models().is_empty() {
        return "models    (none configured — hephaestus.toml / --config)".to_string();
    }
    let active = app
        .session()
        .and_then(|s| roster_index(app.models(), &s.model));
    let mut text = String::new();
    for (index, choice) in app.models().iter().enumerate() {
        let mut marks = Vec::new();
        if index == 0 {
            marks.push("default");
        }
        if active == Some(index) {
            marks.push("active");
        }
        let marks = if marks.is_empty() {
            String::new()
        } else {
            format!("  ({})", marks.join(", "))
        };
        let gutter = if index == 0 {
            "models    "
        } else {
            "\n          "
        };
        text.push_str(&format!(
            "{gutter}{}  ·  {}  ·  {}{marks}",
            choice.name,
            choice.model_tag,
            render::endpoint_label(&choice.dialect, &choice.base_url)
        ));
    }
    text
}

// ---------------------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------------------

/// The dim style for chrome — [`theme::dim`], re-exported locally so call sites in this file
/// read `dim()` (its fn is private by design — one deliberate palette, spec §5.5).
fn dim() -> Style {
    theme::dim()
}

/// One raw block's rendered lines — the `/wire` view (spec §5 (v2)): the v1 event lines
/// (`render::render_event`, whose `SurfaceEvent` match is the five-armed no-wildcard one)
/// plus the frame traces. Exhaustive over `BlockBody`.
fn block_lines(block: &Block, current_session: Option<&str>) -> Vec<Line<'static>> {
    match &block.body {
        BlockBody::Event(event) => render::render_event(event),
        BlockBody::Notice(text) => text
            .lines()
            // "·· ": the REPL's NOTE prefix (cli render.rs), kept as vocabulary.
            .map(|l| Line::from(Span::styled(format!("·· {l}"), dim())))
            .collect(),
        BlockBody::Banner(text) => text
            .lines()
            // "!! ": the REPL's ERR prefix (cli render.rs), now bad-red.
            .map(|l| {
                Line::from(Span::styled(
                    format!("!! {l}"),
                    theme::bad().add_modifier(Modifier::BOLD),
                ))
            })
            .collect(),
        BlockBody::Error(error) => render::render_error(error, current_session),
        BlockBody::Repairs(repairs) => render::render_repairs(repairs),
        BlockBody::Context(view) => render::render_context(view),
        BlockBody::Trace { outgoing, line } => {
            // ">> " / "<< ": the REPL's SENT/RECV prefixes (cli render.rs), dim per
            // spec §5.3.
            let tag = if *outgoing { ">>" } else { "<<" };
            vec![Line::from(Span::styled(format!("{tag} {line}"), dim()))]
        }
    }
}

/// Flatten the raw wire log into lines (the `/wire` view — spec §5 (v2)).
fn transcript_lines(transcript: &Transcript, current_session: Option<&str>) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for block in transcript.blocks() {
        lines.extend(block_lines(block, current_session));
    }
    lines
}

/// Flatten the chat projection into lines (the default view — spec §5 (v2)): one blank
/// separator line between items so the conversation breathes, a one-column left padding on
/// every line so content never touches the terminal edge, and the `Preamble`'s projection
/// rendered as the full welcome header — this is the one place the app-level facts
/// (server version, resolved model, cwd) are in reach, so the header is built here rather
/// than in the pure per-item renderer.
fn chat_lines<W: Write>(app: &App<W>, current_session: Option<&str>) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let model = app.model_display();
    for item in app.chat().items() {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        match item {
            crate::chat::ChatItem::SessionStart { tools } => {
                let cwd = app.session().map(|s| s.cwd.as_str()).unwrap_or(app.cwd());
                lines.extend(render::render_welcome(
                    app.server_version(),
                    model.as_deref(),
                    render::cwd_basename(cwd),
                    *tools,
                ));
            }
            other => lines.extend(render::render_chat_item(other, current_session)),
        }
    }
    // The one-column gutter (spec §5 (v2)'s message rhythm), applied uniformly at the end
    // so every renderer stays padding-free and testable on its own.
    lines
        .into_iter()
        .map(|line| {
            let mut spans = vec![Span::raw(" ")];
            spans.extend(line.spans);
            Line::from(spans).style(line.style)
        })
        .collect()
}

/// Draw the session screen (spec §5 (v2)): the transcript viewport (chat projection, or the
/// raw wire log under `/wire`; the `/sessions` overlay replaces it while open), one
/// composer line beneath it, one status bar beneath that. `&mut` because the viewport
/// geometry (height, flattened line count) is cached into [`SessionState`] here, for the
/// key handlers' page math (see the field docs).
pub fn draw<W: Write>(frame: &mut Frame<'_>, app: &mut App<W>) {
    let area = frame.area();
    // The composer takes three rows: its rounded-border box (spec §5 (v2)) plus the input
    // line — the bottom-pane-over-a-live-composer shape codex's TUI stacks its modals on
    // (reports/codex.md §7).
    let [transcript_area, input_area, status_area] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(3),
        Constraint::Length(1),
    ])
    .areas(area);

    let current = app.session().map(|s| s.id.as_str().to_string());
    // Whether the question modal is the one on screen: it draws below an approval, and it is the
    // modal that owns a caret of its own (the "Other" row), so the composer's cursor yields.
    let question_modal = app.ui().approvals.is_empty() && !app.ui().questions.is_empty();
    if !app.ui().approvals.is_empty() {
        // The approval modal takes the transcript area, ahead of the other two — same
        // precedence as `handle_key`'s, for the same reason (server-crate.md §6.4.5a).
        approval::draw(frame, app, transcript_area);
    } else if question_modal {
        // The question modal is next: same precedence as `handle_key`'s, same reason.
        question::draw(frame, app, transcript_area);
    } else if app.ui().overlay.is_some() {
        // The modal overlay owns the transcript area while open (spec §5 (v2)); the
        // composer and status bar stay visible beneath it.
        overlay::draw(frame, app, transcript_area);
    } else if app.ui().model_picker.is_some() {
        // The /model picker is the same modal shape (tui-crate.md §5.8).
        model_picker::draw(frame, app, transcript_area);
    } else if app.ui().skills_overlay.is_some() {
        // The /skills overlay is the same modal shape again (skills.md §10.1).
        skills::draw(frame, app, transcript_area);
    } else {
        let lines = if app.wire_trace() {
            transcript_lines(app.transcript(), current.as_deref())
        } else {
            chat_lines(app, current.as_deref())
        };
        // Wrap to the viewport's width BEFORE anything counts lines (tui-crate.md §5.6
        // (v2), amended 2026-08-22). Without this, ratatui clips each line at the right
        // edge and a long thinking paragraph is unreadable past its first row; with
        // `Paragraph`'s own `.wrap(..)` instead, the widget would wrap *after* the
        // arithmetic below, so `scroll_top`/`total_lines` — and therefore PgUp/PgDn and the
        // pinned-to-bottom follow — would count unwrapped lines while the screen showed
        // wrapped ones. Doing it here makes one element of `lines` one row on screen, and
        // every count downstream honest. Both views go through this point, so the `/wire`
        // raw log is wrapped on the same terms as the chat projection: clipping is just as
        // wrong there.
        //
        // Re-wrapped every draw rather than cached: a resize (`AppEvent::Resize` forces a
        // redraw) is then correct with no invalidation to get wrong, at the cost of one
        // O(characters) pass per frame. See `wrap_lines`' doc for the honest accounting.
        let mut lines = render::wrap_lines(lines, transcript_area.width);
        let total = lines.len();
        let height = transcript_area.height as usize;
        let max_top = total.saturating_sub(height);

        // Resolve the window and cache the geometry the key handlers need.
        let state = app.ui_mut();
        state.viewport_height = transcript_area.height;
        state.total_lines = total;
        let top = match state.scroll_top {
            None => max_top, // pinned: follow the tail
            Some(t) => t.min(max_top),
        };
        // Drop the scrolled-past rows instead of `Paragraph::scroll`: that offset is a
        // `u16`, and wrapping multiplies the row count, so a long transcript in a narrow
        // terminal could genuinely reach past 65_535 displayed rows and wrap the cast back
        // to the top of the log. Splitting off costs nothing (the tail `Vec` is moved) and
        // spares the widget the rows it would skip anyway.
        let visible = lines.split_off(top);
        frame.render_widget(Paragraph::new(Text::from(visible)), transcript_area);
    }

    // The composer (spec §5 (v2)): a rounded-border box around the input line with a "❯ "
    // prompt inside. While a turn runs the border and prompt shift to heat — happening right
    // now, the same rule the running tool card and the turn spinner carry (the heat/steel
    // rule, `theme`'s top doc comment) — the screen says "live" without stealing the composer
    // (codex keeps its composer alive under running turns the same way, reports/codex.md §7).
    // Chrome is dim otherwise.
    let running = matches!(app.turn(), crate::app::TurnState::Running { .. });
    let chrome = if running { theme::heat() } else { dim() };
    let composer_box = ratatui::widgets::Block::bordered()
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(chrome);
    let inner = composer_box.inner(input_area);
    frame.render_widget(composer_box, input_area);

    let editor_text = app.ui().editor.text().to_string();
    let cursor = app.ui().editor.cursor();
    let mut spans = vec![Span::styled("❯ ", chrome)];
    if editor_text.is_empty() && app.queued_submit().is_none() {
        // The placeholder (spec §5 (v2)) — dim, and honest about what Enter does RIGHT NOW.
        // Against a steering server, mid-turn Enter is a real `turn/steer`
        // (server-crate.md §6.4.5b), so the old "will be queued" line became a lie the day
        // the affordance landed; against an older server the queue is still the truth.
        let steers = app
            .capabilities()
            .serves(hephaestus_protocol::Capability::Steering);
        spans.push(Span::styled(
            match (running, steers) {
                (true, true) => "turn running — Enter steers it, Esc interrupts",
                (true, false) => "turn running — input will be queued",
                (false, _) => "Message hephaestus (Enter to send, /help)",
            },
            dim(),
        ));
    } else {
        spans.push(Span::raw(editor_text));
        if let Some(queued) = app.queued_submit() {
            // The queued draft shows beside the input (spec §3.1/§8: a second Enter
            // queues rather than sending; the queue shows here, not in the transcript).
            spans.push(Span::styled(format!("   (queued: {queued})"), dim()));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), inner);
    // The composer cursor (spec §5.2), inside the border: the box's inner origin plus the
    // 2-char prompt. Char == column holds for the ASCII editor content; wide-glyph
    // columns arrive with a measured need (spec §12 Q1's instinct). Not set under the question
    // modal, which owns the keyboard: a cursor blinking in the composer would say the typing
    // goes there, when it goes to the modal's "Other" row (which draws its own caret).
    if !question_modal {
        frame.set_cursor_position((inner.x + 2 + cursor.min(u16::MAX as usize) as u16, inner.y));
    }

    // The v2 status bar (spec §5 (v2)): turn state · heat gauge · model (or "no provider") ·
    // short session id · token totals · /help. The capability roster and versions moved to
    // /status. The model segment is the session's model RESOLVED against the roster
    // (`App::model_display`, tui-crate.md §5.8): the roster name when it matches, the
    // default's name for the "none" placeholder, and `no provider` only when the roster
    // is empty. The heat gauge (product-pass "Signature" item 2) is `App::heat_reading`'s
    // pure decision — the "Restyle" amendment.
    let model_display = app.model_display();
    // The mode segment (permission-modes.md §12.2 Ruling P14): `Some((mode, pending))` once
    // a session exists and the server told this client a mode — `None` otherwise, same as
    // `session`/`model_display` above, so an older server (or no session yet) renders no
    // segment rather than a fabricated default.
    let mode = app
        .session()
        .and_then(|s| s.mode)
        .map(|mode| (mode, app.mode_pending()));
    let status = render::status_line(
        &app.turn_status(),
        model_display.as_deref(),
        app.session().map(|s| &s.id),
        app.tokens().map(|t| (t.input, t.output)),
        app.heat_reading(),
        mode,
    );
    frame.render_widget(Paragraph::new(status), status_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    // `ContentBlock` lives in `hephaestus_events` (the events crate owns the content
    // vocabulary; `protocol` re-exports only its own types).
    use hephaestus_events::{ContentBlock, PermissionMode, SessionId, Timestamp, ToolCallId};
    use hephaestus_protocol::{
        ApprovalId, ApprovalPrompt, Capabilities, Capability, ServerMessage, SessionSummary,
    };
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    use crate::app::Clock;
    use crate::app_event::AppEvent;
    use crate::chat::ChatItem;
    use crate::client::{Client, Connected};

    /// A clock pinned to a fixed instant (workspace invariant: injected time).
    struct FixedClock;
    impl Clock for FixedClock {
        fn now_ms(&self) -> u64 {
            1_700_000_000_000
        }
    }

    /// A canned handshake yield (the versions today's in-process server would report).
    fn connected(capabilities: Capabilities) -> Connected {
        Connected {
            capabilities,
            protocol_version: 0,
            schema_version: 1,
            server_version: "test".to_string(),
            workspace: None,
        }
    }

    fn app_with(capabilities: Capabilities) -> App<Vec<u8>> {
        let mut app = App::new(
            Client::new(Vec::new()),
            connected(capabilities),
            Box::new(FixedClock),
            "/w".to_string(),
            Vec::new(),
        );
        app.set_session(summary());
        app
    }

    /// The three-choice roster fixture (tui-crate.md §5.8), config order, default first.
    fn roster() -> Vec<hephaestus_protocol::ModelProfileView> {
        vec![
            hephaestus_protocol::ModelProfileView {
                name: "sonnet".to_string(),
                model_tag: "claude-sonnet-4-5".to_string(),
                dialect: "anthropic".to_string(),
                base_url: "https://api.anthropic.com".to_string(),
                efforts: Vec::new(),
                default_effort: None,
            },
            hephaestus_protocol::ModelProfileView {
                name: "haiku".to_string(),
                model_tag: "claude-haiku-4-5".to_string(),
                dialect: "anthropic".to_string(),
                base_url: "https://api.anthropic.com".to_string(),
                efforts: Vec::new(),
                default_effort: None,
            },
            hephaestus_protocol::ModelProfileView {
                name: "local".to_string(),
                model_tag: "qwen3:8b".to_string(),
                dialect: "openai".to_string(),
                base_url: "http://127.0.0.1:11434".to_string(),
                efforts: Vec::new(),
                default_effort: None,
            },
        ]
    }

    /// [`app`] with the [`roster`] installed and a session running `model`.
    fn app_with_roster(model: &str) -> App<Vec<u8>> {
        let mut app = App::new(
            Client::new(Vec::new()),
            connected(Capabilities::v1_without_loop()),
            Box::new(FixedClock),
            "/w".to_string(),
            roster(),
        );
        let mut summary = summary();
        summary.model = model.to_string();
        app.set_session(summary);
        app
    }

    fn app() -> App<Vec<u8>> {
        app_with(Capabilities::v1_without_loop())
    }

    fn summary() -> SessionSummary {
        SessionSummary {
            id: SessionId::new("s1"),
            cwd: "/w".to_string(),
            model: "none".to_string(),
            created_at: Timestamp(0),
            updated_at: Timestamp(0),
            next_seq: hephaestus_events::Seq(0),
            closed: false,
            parent: None,
            forked_from: None,
            last_turn: None,
            last_step: None,
            hidden: false,
            context_window: None,
            title: None,
            mode: None,
        }
    }

    fn perform(app: &mut App<Vec<u8>>, effects: &[Effect]) {
        for effect in effects {
            match effect {
                Effect::Send(request) => {
                    app.client_mut()
                        .send(request.clone())
                        .expect("update only emits Send while the slot is empty");
                }
                // The control path (spec §3.1 narrowed, 2026-08-22): off the slot, so it
                // goes out even while `turn/submit` is outstanding — exactly as
                // `lib.rs::perform_effects` does it.
                Effect::SendControl(request) => {
                    app.client_mut()
                        .send_control(request.clone())
                        .expect("send_control is never refused; only IO can fail");
                }
                Effect::Quit => {}
                // Mirrors `lib.rs::perform_effects` exactly — the finishing write for the
                // `/export` loop (gateway-crate.md §9.1).
                Effect::WriteExportFile {
                    path,
                    contents,
                    count,
                } => match std::fs::write(path, contents) {
                    Ok(()) => app.push_notice(format!("exported {count} events to {path}")),
                    Err(error) => app.push_banner(format!("export to {path} failed: {error}")),
                },
            }
        }
    }

    fn frame_event(value: serde_json::Value) -> AppEvent {
        AppEvent::Frame(serde_json::from_value::<ServerMessage>(value).expect("canned frame"))
    }

    fn key(code: KeyCode) -> AppEvent {
        AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// Type `text` and press Enter, collecting every effect — the screen key path.
    fn type_line(app: &mut App<Vec<u8>>, text: &str) -> Vec<Effect> {
        let mut effects = Vec::new();
        for c in text.chars() {
            effects.extend(app.update(key(KeyCode::Char(c))));
        }
        effects.extend(app.update(key(KeyCode::Enter)));
        effects
    }

    fn snapshot(app: &mut App<Vec<u8>>, width: u16, height: u16) -> Vec<String> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| crate::screens::draw(frame, app))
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

    /// A canned `stream/event` user-message notification at `seq` saying `text`.
    fn user_event(app: &mut App<Vec<u8>>, seq: u64, text: &str) {
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0",
            "method": "stream/event",
            "params": {"session": "s1", "event": {
                "seq": seq, "session": "s1", "at": 0,
                "body": {"surface": {"type": "user_message",
                    "step": {"turn": 0, "step": 0}, "slot": 0, "origin": "human",
                    "content": [{"type": "text", "text": text}]}}
            }}
        })));
        assert!(effects.is_empty());
    }

    // Plan Task 7 test (2): pinned to the bottom the viewport follows a new item;
    // scrolled up it does not jump.
    #[test]
    fn pinned_follows_new_items_and_scrolled_up_does_not_jump() {
        let mut app = app();
        for i in 0..30 {
            user_event(&mut app, i, &format!("line {i}"));
        }
        // Height 8: transcript viewport is 6 rows (composer + status take one each).
        let rows = snapshot(&mut app, 40, 8);
        assert!(
            rows.iter().any(|r| r.contains("line 29")),
            "pinned: the tail is visible: {rows:?}"
        );

        // A new item arrives while pinned: the window follows it.
        user_event(&mut app, 30, "line 30");
        let rows = snapshot(&mut app, 40, 8);
        assert!(
            rows.iter().any(|r| r.contains("line 30")),
            "pinned follows the new item: {rows:?}"
        );

        // Scroll up one page: the window detaches from the tail...
        assert!(app.update(key(KeyCode::PageUp)).is_empty());
        let scrolled = snapshot(&mut app, 40, 8);
        assert!(
            !scrolled.iter().any(|r| r.contains("line 30")),
            "scrolled up, the tail is out of view: {scrolled:?}"
        );

        // ...and a new item does NOT move it: the same rows stay on screen.
        user_event(&mut app, 31, "line 31");
        let after = snapshot(&mut app, 40, 8);
        assert_eq!(
            scrolled[..6],
            after[..6],
            "scrolled up, a new item does not jump the viewport"
        );

        // Paging back down past the tail re-pins.
        assert!(app.update(key(KeyCode::PageDown)).is_empty());
        assert!(app.update(key(KeyCode::PageDown)).is_empty());
        let repinned = snapshot(&mut app, 40, 8);
        assert!(
            repinned.iter().any(|r| r.contains("line 31")),
            "PgDn past the end re-pins to the bottom: {repinned:?}"
        );
    }

    /// A canned `stream/event` StreamDelta text-fragment notification at `seq`.
    fn delta_event(app: &mut App<Vec<u8>>, seq: u64, text: &str) {
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0",
            "method": "stream/event",
            "params": {"session": "s1", "event": {
                "seq": seq, "session": "s1", "at": 0,
                "body": {"journal": {"type": "stream_delta",
                    "step": {"turn": 0, "step": 0}, "block": 0,
                    "delta": {"type": "text", "text": text}}}
            }}
        })));
        assert!(effects.is_empty());
    }

    // Streaming (spec §5.6 (v2) + server spec §6.4.2): pinned to the bottom, the viewport
    // follows ONE item growing line by line — the pin logic operates on line counts, so a
    // growing item behaves like appended items — and scrolled up it does not jump.
    #[test]
    fn pinned_follows_a_growing_streaming_item_and_scrolled_up_does_not_jump() {
        let mut app = app();
        for i in 0..20 {
            user_event(&mut app, i, &format!("line {i}"));
        }
        // One streaming item that grows a new line per delta.
        delta_event(&mut app, 20, "delta 0");
        for i in 1..8u64 {
            delta_event(&mut app, 20 + i, &format!("\ndelta {i}"));
        }
        let rows = snapshot(&mut app, 40, 8);
        assert!(
            rows.iter().any(|r| r.contains("delta 7▌")),
            "pinned: the growing item's tail (and its cursor) is visible: {rows:?}"
        );

        // Scroll up: the window detaches, and further growth does not move it.
        assert!(app.update(key(KeyCode::PageUp)).is_empty());
        let scrolled = snapshot(&mut app, 40, 8);
        assert!(
            !scrolled.iter().any(|r| r.contains("delta 7")),
            "{scrolled:?}"
        );
        delta_event(&mut app, 28, "\ndelta 8");
        let after = snapshot(&mut app, 40, 8);
        assert_eq!(
            scrolled[..6],
            after[..6],
            "scrolled up, a growing item does not jump the viewport"
        );
    }

    // Plan Task 7 test (3): `Running` shows spinner and elapsed time in the v2 status bar.
    #[test]
    fn running_state_shows_spinner_and_elapsed_time_in_the_status_bar() {
        let mut app = app();
        let effects = type_line(&mut app, "go");
        perform(&mut app, &effects);
        // 5 ticks × 250 ms (TICK_MS provenance in app.rs) = 1 whole second.
        for _ in 0..5 {
            assert!(app.update(AppEvent::Tick).is_empty());
        }
        let rows = snapshot(&mut app, 80, 8);
        let status = rows.last().expect("status bar row");
        assert!(status.contains("turn 0 · 1s"), "{status}");
        assert!(
            render::SPINNER_FRAMES.iter().any(|f| status.contains(f)),
            "a spinner frame is on the status bar: {status}"
        );
        // Model "none" reads as the honest no-provider label (spec §5 (v2)).
        assert!(status.contains("no provider"), "{status}");
        // The composer stays live meanwhile (spec §8): the drafted next line renders.
        for c in "next".chars() {
            assert!(app.update(key(KeyCode::Char(c))).is_empty());
        }
        let rows = snapshot(&mut app, 80, 8);
        assert!(
            rows.iter().any(|r| r.contains("❯ next")),
            "the composer renders the editor: {rows:?}"
        );
    }

    // THE CHAT VIEW (spec §5 (v2)): a say round-trip renders the "you" block, the
    // assistant text, and a resolved tool card — and the raw seq/journal noise is absent.
    #[test]
    fn chat_view_renders_you_assistant_and_tool_card_without_wire_noise() {
        let mut app = app();
        let effects = type_line(&mut app, "run the tests");
        perform(&mut app, &effects);

        // The burst: journal bookkeeping + user + assistant-with-call + result.
        for (seq, body) in [
            (
                0u64,
                json!({"journal": {"type": "turn_started", "turn": 0, "trigger": "user_input"}}),
            ),
            (
                1,
                json!({"journal": {"type": "step_started", "step": {"turn": 0, "step": 0}}}),
            ),
            (
                2,
                json!({"surface": {"type": "user_message", "step": {"turn": 0, "step": 0},
                        "slot": 0, "origin": "human",
                        "content": [{"type": "text", "text": "run the tests"}]}}),
            ),
            (
                3,
                json!({"surface": {"type": "assistant_message", "step": {"turn": 0, "step": 0},
                        "content": [{"type": "text", "text": "running them now"}],
                        "calls": [{"id": "t1", "slot": 0, "name": "bash",
                                    "args": {"command": "cargo test"}}],
                        "stop_reason": "tool_use", "source_deltas": []}}),
            ),
            (
                4,
                json!({"surface": {"type": "tool_result", "call": "t1",
                        "step": {"turn": 0, "step": 0}, "slot": 0,
                        "outcome": {"status": "ok",
                                     "content": [{"type": "text", "text": "ok. 97 passed"}]}}}),
            ),
            (
                5,
                json!({"journal": {"type": "turn_ended", "turn": 0, "reason": "completed"}}),
            ),
        ] {
            let effects = app.update(frame_event(json!({
                "jsonrpc": "2.0", "method": "stream/event",
                "params": {"session": "s1", "event":
                    {"seq": seq, "session": "s1", "at": 0, "body": body}}
            })));
            assert!(effects.is_empty());
        }
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "turn_submitted", "session": "s1", "turn": 0}
        })));
        assert!(effects.is_empty());

        let rows = snapshot(&mut app, 60, 14);
        let all = rows.join("\n");
        assert!(all.contains("❯ run the tests"), "{all}");
        assert!(all.contains("running them now"), "{all}");
        assert!(all.contains("✓ bash cargo test"), "{all}");
        assert!(all.contains("ok. 97 passed"), "{all}");
        // The raw vocabulary is GONE from the chat view (spec §5 (v2)).
        assert!(!all.contains("seq "), "{all}");
        assert!(!all.contains("journal/"), "{all}");
        assert!(!all.contains("surface/"), "{all}");
        assert!(!all.contains("origin human"), "{all}");
    }

    /// The foreground color of the cell at `(x, y)` in a freshly drawn full screen — unlike
    /// [`snapshot`], which throws the style away and keeps only the symbol. Deliverable 4
    /// (the "Restyle" amendment): the theme is pinned by asserting BUFFER cells, not
    /// eyeballed. `ratatui::buffer::Cell` carries `fg`/`bg`/`modifier` as plain public
    /// fields, not a combined `Style` — `fg` is all these tests need.
    fn cell_fg(
        app: &mut App<Vec<u8>>,
        width: u16,
        height: u16,
        x: u16,
        y: u16,
    ) -> ratatui::style::Color {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| crate::screens::draw(frame, app))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .cell((x, y))
            .expect("cell inside area")
            .fg
    }

    /// The `(x, y)` of the first cell in a freshly drawn full screen whose symbol is `glyph`,
    /// or `None` — a layout-independent way to find "the ✓ cell" without hard-coding
    /// coordinates a future copy change would silently stale out.
    fn find_cell(
        app: &mut App<Vec<u8>>,
        width: u16,
        height: u16,
        glyph: &str,
    ) -> Option<(u16, u16)> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| crate::screens::draw(frame, app))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                if buffer.cell((x, y)).expect("cell inside area").symbol() == glyph {
                    return Some((x, y));
                }
            }
        }
        None
    }

    // Deliverable 4: "one transcript with a tool card + approval" — the theme is pinned by
    // styled buffer cells, not text. Builds on the same resolved-tool-card scenario as
    // `chat_view_renders_you_assistant_and_tool_card_without_wire_noise` above (a real
    // `bash` call resolving `Ok`), then lands a fresh `approval/request` on the SAME app —
    // the exact `server-crate.md §6.4.6` worked sequence — and checks both surfaces'
    // signature colors: the resolved card's `✓` is good-green, and the approval modal that
    // now covers the transcript is bordered in heat (a live gate blocking the turn).
    #[test]
    fn tool_card_is_good_and_a_pending_approval_modal_is_heat_bordered() {
        let mut app = app_with(Capabilities::v1_with_controls());
        let effects = type_line(&mut app, "run the tests");
        perform(&mut app, &effects);

        for (seq, body) in [
            (
                0u64,
                json!({"journal": {"type": "turn_started", "turn": 0, "trigger": "user_input"}}),
            ),
            (
                1,
                json!({"surface": {"type": "assistant_message", "step": {"turn": 0, "step": 0},
                        "content": [], "calls": [{"id": "t1", "slot": 0, "name": "bash",
                                    "args": {"command": "cargo test"}}],
                        "stop_reason": "tool_use", "source_deltas": []}}),
            ),
            (
                2,
                json!({"surface": {"type": "tool_result", "call": "t1",
                        "step": {"turn": 0, "step": 0}, "slot": 0,
                        "outcome": {"status": "ok",
                                     "content": [{"type": "text", "text": "ok. 97 passed"}]}}}),
            ),
        ] {
            let effects = app.update(frame_event(json!({
                "jsonrpc": "2.0", "method": "stream/event",
                "params": {"session": "s1", "event":
                    {"seq": seq, "session": "s1", "at": 0, "body": body}}
            })));
            assert!(effects.is_empty());
        }

        // The resolved card, verified as a styled cell (the deliverable's own words: the
        // buffer's styled cells, not eyeballed text).
        let (x, y) =
            find_cell(&mut app, 60, 14, "✓").expect("the resolved card's ✓ glyph is on screen");
        assert_eq!(
            cell_fg(&mut app, 60, 14, x, y),
            theme::GOOD,
            "the resolved tool card's ✓ is good-green"
        );

        // Now a fresh approval lands ON THE SAME APP — the turn is still open
        // (`turn_ended` was never sent), so the modal takes the transcript area exactly as
        // server-crate.md §6.4.5a describes.
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0",
            "method": "approval/request",
            "params": {
                "approval": 1, "session": "s1",
                "request": {
                    "call": "t2", "name": "bash", "args": {"command": "date"},
                    "summary": "runs the date command", "policy": "tool-policy"
                }
            }
        })));
        assert!(effects.is_empty());

        // The modal's own rounded top-left corner — the topmost such glyph on screen, since
        // the approval modal occupies the transcript area, above the (also-Rounded,
        // also-heat-while-running) composer box beneath it. A single border glyph, not the
        // title text, because `title(Span::styled(title, bold))` carries no color of its
        // own — the border IS what carries the heat.
        let (x, y) =
            find_cell(&mut app, 60, 14, "╭").expect("the modal's rounded corner is on screen");
        assert_eq!(
            cell_fg(&mut app, 60, 14, x, y),
            theme::HEAT,
            "the approval modal's border is heat — a live gate, right now"
        );
    }

    // The welcome header (spec §5 (v2)): the Preamble replay renders as the accent
    // identity block — version, model/dir/tool facts, and the three keys — replacing the
    // bare "session started" line.
    #[test]
    fn preamble_renders_the_welcome_header() {
        let mut app = app();
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "method": "stream/event",
            "params": {"session": "s1", "event": {
                "seq": 0, "session": "s1", "at": 0,
                "body": {"surface": {"type": "preamble",
                    "system_prompt": "you are hephaestus",
                    "tools": [
                        {"name": "read", "description": "", "input_schema": {}},
                        {"name": "bash", "description": "", "input_schema": {}}
                    ]}}
            }}
        })));
        assert!(effects.is_empty());
        let rows = snapshot(&mut app, 60, 10);
        let all = rows.join("\n");
        assert!(all.contains("hephaestus test"), "identity + version: {all}");
        // Model resolves like the status bar (no roster + "none" → "no provider"); the
        // cwd shows as its basename; the tool count survives from the v1 line.
        assert!(all.contains("no provider · w · 2 tools"), "{all}");
        assert!(
            all.contains("Enter send · /help commands · /model switch"),
            "{all}"
        );
        assert!(!all.contains("session started"), "{all}");

        // Deliverable 4 ("the empty state"): the wordmark's own cell, styled steel — brand
        // identity, not something happening (the heat/steel rule). The `h` of "hephaestus"
        // is the very first glyph the buffer scan reaches (topmost, leftmost content).
        let (x, y) = find_cell(&mut app, 60, 10, "h").expect("the wordmark is on screen");
        assert_eq!(
            cell_fg(&mut app, 60, 10, x, y),
            theme::STEEL,
            "the wordmark's own cell is steel"
        );
    }

    // The composer box (spec §5 (v2)): rounded border, "❯ " prompt, placeholder when
    // empty, and the accent + queue-honest placeholder while a turn runs. The cursor sits
    // inside the border, after the prompt.
    #[test]
    fn composer_box_placeholder_and_running_state() {
        let mut app = app();
        let rows = snapshot(&mut app, 60, 10);
        let all = rows.join("\n");
        assert!(all.contains("╭"), "the rounded border renders: {all}");
        assert!(
            all.contains("❯ Message hephaestus (Enter to send, /help)"),
            "the idle placeholder: {all}"
        );

        // While running: the placeholder is honest about the queue.
        let effects = type_line(&mut app, "go");
        perform(&mut app, &effects);
        let rows = snapshot(&mut app, 60, 10);
        let all = rows.join("\n");
        assert!(
            all.contains("❯ turn running — input will be queued"),
            "{all}"
        );

        // Typed text replaces the placeholder, and the cursor tracks it inside the box:
        // inner origin (1,1 borders) + the 2-char prompt + the 4 typed chars.
        for c in "next".chars() {
            assert!(app.update(key(KeyCode::Char(c))).is_empty());
        }
        let backend = TestBackend::new(60, 10);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| crate::screens::draw(frame, &mut app))
            .expect("draw");
        // 3 composer rows + 1 status row from the bottom → the input line is row 7; the
        // column is the left border (1) + the "❯ " prompt (2) + the 4 typed chars.
        assert_eq!(
            terminal.get_cursor_position().expect("cursor position"),
            ratatui::layout::Position::new(1 + 2 + 4, 10 - 4 + 1),
            "the cursor sits inside the border, after the prompt and the draft"
        );
    }

    // --- Viewport wrapping (tui-crate.md §5.6 (v2), amended 2026-08-22) ---------------
    //
    // The bug: the transcript rendered with no wrap at all, so ratatui CLIPPED every line
    // at the viewport's right edge — a long thinking paragraph was readable only up to the
    // terminal width, and there was no way to reach the rest. `render::wrap_lines` now runs
    // BEFORE the scroll math, so `total_lines` counts DISPLAYED rows.

    /// A `stream/event` assistant message whose `thinking` is one long unbroken paragraph —
    /// the shape from the bug report.
    fn thinking_event(app: &mut App<Vec<u8>>, seq: u64, thinking: &str) {
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0",
            "method": "stream/event",
            "params": {"session": "s1", "event": {
                "seq": seq, "session": "s1", "at": 0,
                "body": {"surface": {"type": "assistant_message",
                    "step": {"turn": 0, "step": 0},
                    "content": [{"type": "thinking", "text": thinking, "signature": null},
                                {"type": "text", "text": "done"}],
                    "calls": [], "stop_reason": "end_turn", "source_deltas": []}}
            }}
        })));
        assert!(effects.is_empty());
    }

    // THE BUG, in the real viewport: a long thinking paragraph is readable to its last word
    // instead of being cut off at the right edge.
    #[test]
    fn a_long_thinking_paragraph_is_wrapped_into_the_viewport_not_clipped() {
        let mut app = app();
        let thinking = "the scroll math counts lines so wrapping has to happen \
                        before it rather than inside the paragraph widget";
        thinking_event(&mut app, 4, thinking);
        let rows = snapshot(&mut app, 40, 14);
        let visible = rows.join(" ");
        for word in thinking.split_whitespace() {
            assert!(
                visible.contains(word),
                "{word:?} was clipped off the right edge: {rows:?}"
            );
        }
        // Every row honestly fits: the viewport is 40 columns wide.
        for row in &rows {
            assert!(row.chars().count() <= 40, "{rows:?}");
        }
    }

    // CJK by display width (the reporter's own locale): a full-width glyph is two cells, so
    // a line of ideographs wraps at half the character count rather than running off screen.
    #[test]
    fn cjk_thinking_wraps_by_display_width_in_the_viewport() {
        let mut app = app();
        let thinking = "事件溯源的编码代理框架需要一个可以换行的会话视图";
        thinking_event(&mut app, 4, thinking);
        let rows = snapshot(&mut app, 20, 14);
        let visible: String = rows.concat();
        for c in thinking.chars() {
            assert!(visible.contains(c), "{c:?} is off screen: {rows:?}");
        }
        assert!(
            rows.iter().filter(|r| !r.is_empty()).count() > 2,
            "24 ideographs = 48 cells must occupy several 20-cell rows: {rows:?}"
        );
    }

    // The scroll math now operates on displayed rows: `total_lines` counts what wrapping
    // produced, and one page is one screenful of those rows.
    #[test]
    fn paging_moves_by_displayed_rows_once_lines_wrap() {
        let mut app = app();
        // Six messages, each three times wider than the 30-column terminal.
        for i in 0..6u64 {
            user_event(&mut app, i, &format!("message {i} filler ").repeat(5));
        }
        // Height 10: transcript viewport is 6 rows.
        let bottom = snapshot(&mut app, 30, 10);
        assert_eq!(app.ui().viewport_height, 6);
        let total = app.ui().total_lines;
        assert!(
            total > 6 * 2,
            "wrapping must multiply the row count (6 items, 1 blank between): {total}"
        );
        for row in &bottom {
            assert!(row.chars().count() <= 30, "{bottom:?}");
        }

        // PgUp detaches the window and moves it by exactly one viewport of DISPLAYED rows.
        assert!(app.update(key(KeyCode::PageUp)).is_empty());
        assert_eq!(app.ui().scroll_top, Some(total - 6 - 6));
        let up_one = snapshot(&mut app, 30, 10);
        assert_ne!(up_one[..6], bottom[..6], "the window actually moved");

        // A second page up moves by another full viewport...
        assert!(app.update(key(KeyCode::PageUp)).is_empty());
        assert_eq!(app.ui().scroll_top, Some(total - 18));
        // ...and paging back down twice re-pins to the tail, showing the same rows again.
        assert!(app.update(key(KeyCode::PageDown)).is_empty());
        assert!(app.update(key(KeyCode::PageDown)).is_empty());
        assert_eq!(app.ui().scroll_top, None, "PgDn past the end re-pins");
        assert_eq!(snapshot(&mut app, 30, 10), bottom);
    }

    // Wrapping is width-aware at DRAW time, not cached: the same state drawn into a
    // narrower terminal wraps more, which is what makes `AppEvent::Resize` correct with no
    // invalidation of its own.
    #[test]
    fn a_narrower_terminal_rewraps_the_same_transcript() {
        let mut app = app();
        thinking_event(
            &mut app,
            4,
            "a paragraph long enough that the number of rows it occupies \
             depends on how wide the terminal happens to be",
        );
        let wide = snapshot(&mut app, 60, 20);
        let wide_total = app.ui().total_lines;
        let narrow = snapshot(&mut app, 24, 20);
        let narrow_total = app.ui().total_lines;
        assert!(
            narrow_total > wide_total,
            "re-drawing narrower must re-wrap: {wide_total} → {narrow_total}"
        );
        for row in &narrow {
            assert!(row.chars().count() <= 24, "{narrow:?}");
        }
        for row in &wide {
            assert!(row.chars().count() <= 60, "{wide:?}");
        }
    }

    // The `/wire` raw view shares the viewport path, so it is wrapped on the same terms —
    // clipping a long frame trace is just as wrong as clipping a thinking paragraph.
    #[test]
    fn the_wire_view_wraps_too() {
        let mut app = app();
        let long = "a user message long enough that its raw event line, \
                    which is far more verbose than the chat projection, cannot fit";
        user_event(&mut app, 4, long);
        assert!(type_line(&mut app, "/wire").is_empty(), "/wire is local");
        let rows = snapshot(&mut app, 40, 20);
        let visible = rows.join(" ");
        assert!(
            visible.contains("cannot fit"),
            "the raw line's tail is clipped: {rows:?}"
        );
        for row in &rows {
            assert!(row.chars().count() <= 40, "{rows:?}");
        }
    }

    // /wire flips to the raw view (the v1 event lines) and back (spec §5 (v2)).
    #[test]
    fn slash_wire_toggles_the_raw_view() {
        let mut app = app();
        user_event(&mut app, 4, "hello wire");
        let rows = snapshot(&mut app, 80, 8);
        let all = rows.join("\n");
        assert!(all.contains("❯ hello wire"), "{all}");
        assert!(!all.contains("surface/user_message"), "{all}");

        assert!(type_line(&mut app, "/wire").is_empty(), "/wire is local");
        let rows = snapshot(&mut app, 80, 10);
        let all = rows.join("\n");
        assert!(
            all.contains("seq 4"),
            "the raw view shows the v1 line: {all}"
        );
        assert!(all.contains("surface/user_message"), "{all}");
        assert!(all.contains("origin human"), "{all}");

        // While on, frames trace in both directions (spec §5 (v2): traces stay behind
        // /wire).
        let effects = type_line(&mut app, "/context");
        perform(&mut app, &effects);
        assert!(
            app.transcript().blocks().iter().any(|b| matches!(
                &b.body,
                BlockBody::Trace { outgoing: true, line } if line.contains("log/context")
            )),
            "the outgoing request left a trace block"
        );
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "context", "context": {
                "system_prompt": null, "tools": [], "nodes": [], "replace_generation": 0
            }}
        })));
        assert!(effects.is_empty());
        assert!(
            app.transcript().blocks().iter().any(|b| matches!(
                &b.body,
                BlockBody::Trace { outgoing: false, line } if line.contains("context")
            )),
            "the incoming frame left a trace block"
        );

        // Toggle off: the chat view returns and no new traces record. (18 rows: the
        // /context block above the tail must not push the "you" block out of the window.)
        assert!(type_line(&mut app, "/wire").is_empty());
        let rows = snapshot(&mut app, 80, 18);
        let all = rows.join("\n");
        assert!(all.contains("❯ hello wire"), "{all}");
        assert!(!all.contains("surface/"), "{all}");
    }

    // Plan Task 7 test (4), served half: plain-text Enter with TurnExecution served emits
    // turn/submit — driven through the screen key path.
    #[test]
    fn plain_enter_with_turn_execution_served_emits_turn_submit() {
        let mut app = app();
        let effects = type_line(&mut app, "fix the failing test");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::SubmitTurn { session, content, .. })]
                    if session == &SessionId::new("s1")
                        && matches!(content.as_slice(),
                            [ContentBlock::Text { text }] if text == "fix the failing test")
            ),
            "{effects:?}"
        );
    }

    // Plan Task 7 test (4), unserved half: the five-draft log/append and the notice.
    #[test]
    fn plain_enter_without_turn_execution_emits_the_five_draft_append_and_the_notice() {
        let mut app = app_with(Capabilities {
            served: vec![Capability::Sessions, Capability::Append],
            not_yet_served: vec![Capability::TurnExecution],
        });
        let effects = type_line(&mut app, "hello");
        match effects.as_slice() {
            [Effect::Send(Request::Append { session, events })] => {
                assert_eq!(session, &SessionId::new("s1"));
                assert_eq!(events.len(), 5, "the five-draft batch (cli spec §3.2)");
            }
            other => panic!("expected one Send(log/append), got {other:?}"),
        }
        assert!(
            app.chat()
                .items()
                .iter()
                .any(|i| matches!(i, ChatItem::Notice(t) if t.contains("pre-core"))),
            "the pre-core notice renders inline (cli spec §3.2/§3.3 preserved)"
        );
    }

    // A blank line is a non-event: nothing sent, nothing queued, nothing noticed.
    #[test]
    fn blank_enter_is_a_non_event() {
        let mut app = app();
        let items_before = app.chat().len();
        assert!(app.update(key(KeyCode::Enter)).is_empty());
        assert_eq!(app.chat().len(), items_before);
    }

    // Esc against an OLD server (Steering `not_yet_served`, spec §4): the composer clears,
    // idle-and-empty is a quiet no-op, and Running-and-empty says so honestly rather than
    // sending a `turn/interrupt` the server cannot serve.
    #[test]
    fn esc_clears_the_composer_and_refuses_to_interrupt_an_unserving_server() {
        let mut app = app();
        for c in "draft".chars() {
            assert!(app.update(key(KeyCode::Char(c))).is_empty());
        }
        assert_eq!(app.ui().editor.text(), "draft");
        assert!(app.update(key(KeyCode::Esc)).is_empty());
        assert_eq!(app.ui().editor.text(), "", "Esc cleared the composer");

        // Idle + empty: quiet no-op, no notice.
        let items = app.chat().len();
        assert!(app.update(key(KeyCode::Esc)).is_empty());
        assert_eq!(app.chat().len(), items);

        // Running + empty composer: the honest notice, and NO interrupt request.
        let effects = type_line(&mut app, "go");
        perform(&mut app, &effects);
        let effects = app.update(key(KeyCode::Esc));
        assert!(effects.is_empty(), "no request may be sent: {effects:?}");
        assert!(
            matches!(
                app.chat().last(),
                Some(ChatItem::Notice(t)) if t.contains("does not serve steering")
            ),
            "{:?}",
            app.chat().last()
        );
    }

    // ESC-INTERRUPT (server-crate.md §6.4.5c; tui-crate.md §10's retirement, 2026-08-22),
    // and the PRECEDENCE that guards it — unchanged by this change: modal → composer-clear
    // → interrupt. A non-empty composer therefore absorbs the FIRST Esc; the second one,
    // with nothing left to clear, interrupts.
    #[test]
    fn esc_while_running_clears_the_composer_first_then_interrupts() {
        let mut app = app_with(Capabilities::v1_with_controls());
        let effects = type_line(&mut app, "go");
        perform(&mut app, &effects);
        assert!(matches!(app.turn(), crate::app::TurnState::Running { .. }));

        // A draft typed WHILE the turn runs: the first Esc clears it and sends nothing —
        // the composer-clear step of the precedence still comes before the interrupt.
        for c in "half a thought".chars() {
            assert!(app.update(key(KeyCode::Char(c))).is_empty());
        }
        let effects = app.update(key(KeyCode::Esc));
        assert!(
            effects.is_empty(),
            "composer-clear precedes interrupt: {effects:?}"
        );
        assert_eq!(app.ui().editor.text(), "");

        // The second Esc reaches the turn: `turn/interrupt` on the CONTROL path, with the
        // main slot still occupied by the `turn/submit` it is interrupting.
        let effects = app.update(key(KeyCode::Esc));
        assert_eq!(
            effects,
            vec![Effect::SendControl(Request::Interrupt {
                session: SessionId::new("s1")
            })]
        );
        assert!(
            matches!(app.chat().last(), Some(ChatItem::Notice(t)) if t.contains("interrupting")),
            "{:?}",
            app.chat().last()
        );
        assert_eq!(
            app.client().in_flight().map(|p| p.method),
            Some("turn/submit"),
            "the interrupt must not disturb the single in-flight slot"
        );
        perform(&mut app, &effects);
        assert_eq!(app.client().control_in_flight(), 1);
        let wire = String::from_utf8(app.client().writer().clone()).expect("the wire is utf-8");
        assert!(
            wire.contains(r#""method":"turn/interrupt""#),
            "the frame must actually be on the wire: {wire}"
        );

        // The ack: honest about WHEN it takes effect (next step boundary).
        app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "interrupted", "session": "s1"}
        })));
        assert_eq!(app.client().control_in_flight(), 0);
        assert!(
            matches!(
                app.chat().last(),
                Some(ChatItem::Notice(t)) if t.contains("next step boundary")
            ),
            "{:?}",
            app.chat().last()
        );
    }

    // Esc while IDLE stays a no-op — the server answers an idle interrupt `-32008
    // NoActiveTurn` (server spec §6.4.4), and asking a question whose answer is known is
    // noise, not honesty.
    #[test]
    fn esc_while_idle_sends_nothing_even_with_steering_served() {
        let mut app = app_with(Capabilities::v1_with_controls());
        let items = app.chat().len();
        assert!(app.update(key(KeyCode::Esc)).is_empty());
        assert_eq!(app.chat().len(), items);
        assert_eq!(app.client().control_in_flight(), 0);
    }

    // Ctrl+C quits gracefully — the same effect as /quit (spec §5 (v2)).
    #[test]
    fn ctrl_c_quits_gracefully() {
        let mut app = app();
        let effects = app.update(AppEvent::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )));
        assert_eq!(effects, vec![Effect::Quit]);
        // Even mid-draft, and even with the overlay open.
        for c in "typing".chars() {
            assert!(app.update(key(KeyCode::Char(c))).is_empty());
        }
        app.ui_mut().overlay = Some(OverlayState::default());
        let effects = app.update(AppEvent::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )));
        assert_eq!(effects, vec![Effect::Quit]);
    }

    // /sessions opens the overlay and issues the list request (spec §5 (v2)).
    #[test]
    fn slash_sessions_opens_the_overlay_and_lists() {
        let mut app = app();
        let effects = type_line(&mut app, "/sessions");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::ListSessions {
                    limit: LIST_LIMIT,
                    cwd: None,
                    hidden: HiddenFilter::Exclude
                })]
            ),
            "{effects:?}"
        );
        assert!(app.ui().overlay.is_some(), "the overlay is open");
    }

    // /new starts the fresh-session chain: unsubscribe first when watching, create
    // directly when not (spec §5 (v2)).
    #[test]
    fn slash_new_creates_in_cwd_no_prompts() {
        let mut app = app();
        let effects = type_line(&mut app, "/new");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CreateSession { cwd, model, parent: None, forked_from: None })]
                    if cwd == "/w" && model == "none"
            ),
            "not watching: create directly, in the process cwd, no prompts: {effects:?}"
        );

        let mut watching = self::app();
        watching.ui_mut().subscribed = true;
        let effects = type_line(&mut watching, "/new");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::Unsubscribe { session })]
                    if session == &SessionId::new("s1")
            ),
            "watching: unsubscribe first: {effects:?}"
        );
    }

    // tui-crate.md §5.8: with a roster, /new creates with the DEFAULT (first) choice's
    // name — the same string entry uses (the overlay's `n` rides the same
    // `App::new_session`).
    #[test]
    fn slash_new_creates_with_the_default_roster_model() {
        let mut app = app_with_roster("none");
        let effects = type_line(&mut app, "/new");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CreateSession { cwd, model, .. })]
                    if cwd == "/w" && model == "sonnet"
            ),
            "{effects:?}"
        );
    }

    // /model with an EMPTY roster (tui-crate.md §5.8): the picker does not open; the
    // honest notice points at the configuration. Nothing is sent.
    #[test]
    fn slash_model_with_empty_roster_is_a_local_notice_and_no_picker() {
        let mut app = app();
        let effects = type_line(&mut app, "/model");
        assert!(effects.is_empty(), "nothing sent: {effects:?}");
        assert!(app.ui().model_picker.is_none(), "the picker did not open");
        let notice = match app.chat().last() {
            Some(ChatItem::Notice(t)) => t.clone(),
            other => panic!("expected the no-provider notice, got {other:?}"),
        };
        assert!(notice.contains("no provider was found"), "{notice}");
        // The notice names all three discovery routes (provider-wiring §3.9).
        assert!(notice.contains("start Ollama"), "{notice}");
        assert!(notice.contains("hephaestus.toml"), "{notice}");
        assert!(notice.contains("OPENAI_API_KEY"), "{notice}");

        // /model <name> against the empty roster: the same honest refusal.
        let effects = type_line(&mut app, "/model sonnet");
        assert!(effects.is_empty(), "nothing sent: {effects:?}");
    }

    // /model (no args) opens the picker modal on the ACTIVE row (tui-crate.md §5.8) —
    // locally: the roster already sits in `App::models`, no request goes out.
    #[test]
    fn slash_model_opens_the_picker_on_the_active_row() {
        let mut app = app_with_roster("haiku");
        let effects = type_line(&mut app, "/model");
        assert!(effects.is_empty(), "the picker is local: {effects:?}");
        let picker = app.ui().model_picker.as_ref().expect("the picker opened");
        assert_eq!(picker.selected(), 1, "opened on the active (haiku) row");
    }

    // /model <unknown> (tui-crate.md §5.8): a LOCAL error listing the roster — nothing
    // on the wire.
    #[test]
    fn slash_model_unknown_name_lists_the_roster_locally() {
        let mut app = app_with_roster("none");
        let effects = type_line(&mut app, "/model gpt-oss");
        assert!(effects.is_empty(), "nothing sent: {effects:?}");
        let notice = match app.chat().last() {
            Some(ChatItem::Notice(t)) => t.clone(),
            other => panic!("expected the unknown-model notice, got {other:?}"),
        };
        assert!(notice.contains("unknown model \"gpt-oss\""), "{notice}");
        for name in ["sonnet", "haiku", "local", "claude-sonnet-4-5", "qwen3:8b"] {
            assert!(notice.contains(name), "the roster is listed: {notice}");
        }
    }

    // /model <name> switches through the new-session chain (tui-crate.md §5.8): create
    // with the picked model (not watching here, so no unsubscribe leg), then subscribe;
    // matching by TAG works too.
    #[test]
    fn slash_model_with_a_name_switches_via_the_new_session_chain() {
        let mut app = app_with_roster("none");
        let effects = type_line(&mut app, "/model haiku");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CreateSession { cwd, model, .. })]
                    if cwd == "/w" && model == "haiku"
            ),
            "{effects:?}"
        );

        // By tag: /model qwen3:8b resolves to the "local" choice and creates with its NAME.
        let mut app = app_with_roster("none");
        let effects = type_line(&mut app, "/model qwen3:8b");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::CreateSession { model, .. })] if model == "local"
            ),
            "a tag match creates with the choice's NAME: {effects:?}"
        );
    }

    // /model <current> (tui-crate.md §5.8): the local "already on" notice, no wire
    // traffic — the session already runs that choice.
    #[test]
    fn slash_model_with_the_current_choice_is_already_on() {
        let mut app = app_with_roster("sonnet");
        let effects = type_line(&mut app, "/model sonnet");
        assert!(effects.is_empty(), "no wire traffic: {effects:?}");
        assert!(
            matches!(
                app.chat().last(),
                Some(ChatItem::Notice(t)) if t.contains("already on sonnet")
            ),
            "{:?}",
            app.chat().last()
        );
    }

    // The status bar's model segment resolves against the roster (tui-crate.md §5.8): a
    // "none"-model session with a roster shows the DEFAULT's name — `no provider` is
    // reserved for the empty roster (pinned by
    // `running_state_shows_spinner_and_elapsed_time_in_the_status_bar` above).
    #[test]
    fn status_bar_resolves_the_model_against_the_roster() {
        let mut app = app_with_roster("none");
        let rows = snapshot(&mut app, 80, 8);
        let status = rows.last().expect("status row");
        assert!(status.contains("sonnet"), "{status}");
        assert!(!status.contains("no provider"), "{status}");

        // A tag-model session shows the roster NAME.
        let mut app = app_with_roster("claude-haiku-4-5");
        let rows = snapshot(&mut app, 80, 8);
        let status = rows.last().expect("status row");
        assert!(status.contains("haiku"), "{status}");
        assert!(!status.contains("claude-haiku-4-5"), "{status}");
    }

    // /status lists the roster with the default and active choices marked
    // (tui-crate.md §5.8); an empty roster says so.
    #[test]
    fn slash_status_lists_the_roster_marking_default_and_active() {
        let mut app = app_with_roster("haiku");
        assert!(
            type_line(&mut app, "/status").is_empty(),
            "/status is local"
        );
        let rows = snapshot(&mut app, 100, 16);
        let all = rows.join("\n");
        assert!(all.contains("models"), "{all}");
        let sonnet = rows
            .iter()
            .find(|r| r.contains("sonnet"))
            .expect("sonnet row");
        assert!(sonnet.contains("(default)"), "{sonnet}");
        let haiku = rows
            .iter()
            .find(|r| r.contains("haiku"))
            .expect("haiku row");
        assert!(haiku.contains("(active)"), "{haiku}");
        assert!(all.contains("qwen3:8b"), "tags listed: {all}");
        assert!(all.contains("127.0.0.1:11434"), "endpoints listed: {all}");

        let mut bare = self::app();
        assert!(type_line(&mut bare, "/status").is_empty());
        let rows = snapshot(&mut bare, 100, 16);
        let all = rows.join("\n");
        assert!(all.contains("(none configured"), "{all}");
    }

    // /status renders the roster, versions, session id, and cwd — locally (spec §5 (v2)).
    #[test]
    fn slash_status_renders_capabilities_versions_session_and_cwd() {
        let mut app = app();
        let effects = type_line(&mut app, "/status");
        assert!(effects.is_empty(), "/status is local: {effects:?}");
        let rows = snapshot(&mut app, 80, 12);
        let all = rows.join("\n");
        assert!(
            all.contains("server    test · protocol 0 · schema 1"),
            "{all}"
        );
        assert!(all.contains("turn_execution"), "{all}");
        assert!(all.contains("not yet"), "{all}");
        assert!(all.contains("steering"), "{all}");
        assert!(all.contains("session   s1"), "{all}");
        assert!(all.contains("cwd       /w"), "{all}");
    }

    // Task 8 test (1): an unknown /verb is a LOCAL notice; nothing is sent.
    #[test]
    fn unknown_slash_command_is_a_local_notice_nothing_sent() {
        let mut app = app();
        let effects = type_line(&mut app, "/bogus");
        assert!(effects.is_empty(), "nothing sent: {effects:?}");
        assert!(
            matches!(
                app.chat().last().expect("a notice"),
                ChatItem::Notice(t) if t.contains("bogus") && t.contains("/help")
            ),
            "{:?}",
            app.chat().last()
        );
        let effects = type_line(&mut app, "/");
        assert!(effects.is_empty(), "a bare / sends nothing: {effects:?}");
    }

    // Task 8 test (2): /context renders a canned ContextView in the chat view.
    #[test]
    fn slash_context_renders_a_canned_context_view() {
        let mut app = app();
        let effects = type_line(&mut app, "/context");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::GetContext { session })]
                    if session == &SessionId::new("s1")
            ),
            "{effects:?}"
        );
        perform(&mut app, &effects);
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"type": "context", "context": {
                "system_prompt": "you are hephaestus",
                "tools": [],
                "nodes": [
                    {"key": {"node": {"step": {"turn": 0, "step": 0}, "lane": "prelude",
                                       "slot": 0}},
                     "source": 4, "shadowed": false,
                     "body": {"role": "user",
                              "content": [{"type": "text", "text": "fix the failing test"}]}}
                ],
                "replace_generation": 0
            }}
        })));
        assert!(effects.is_empty());
        let rows = snapshot(&mut app, 80, 12);
        let all = rows.join("\n");
        assert!(all.contains("system  you are hephaestus"), "{all}");
        assert!(all.contains("seq 4"), "{all}");
        assert!(all.contains("replace_generation 0"), "{all}");
    }

    // compaction-plan.md Task 13 test: /compact sends `turn/compact { session, range: None,
    // strategy: None }` (compaction.md §6.1 — the harness owns the cut) and the reply's
    // outcome sentence lands in the chat view, the same request/reply shape
    // `slash_context_renders_a_canned_context_view` above proves for `/context`.
    #[test]
    fn slash_compact_sends_turn_compact_and_renders_the_outcome() {
        let mut app = app();
        let effects = type_line(&mut app, "/compact");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::Compact { session, range: None, strategy: None })]
                    if session == &SessionId::new("s1")
            ),
            "{effects:?}"
        );
        perform(&mut app, &effects);
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "type": "compacted",
                "session": "s1",
                "outcome": {"outcome": "nothing_to_do"}
            }
        })));
        assert!(effects.is_empty());
        assert!(
            matches!(
                app.chat().last(),
                Some(ChatItem::Notice(t)) if t == "nothing to compact"
            ),
            "{:?}",
            app.chat().last()
        );
    }

    // /compact takes no argument (compaction.md §6.1): an argument is a LOCAL parse error,
    // the same "nothing sent" shape `unknown_slash_command_is_a_local_notice_nothing_sent`
    // above proves for `/bogus`.
    #[test]
    fn slash_compact_with_an_argument_is_a_local_notice_nothing_sent() {
        let mut app = app();
        let effects = type_line(&mut app, "/compact now");
        assert!(effects.is_empty(), "nothing sent: {effects:?}");
        assert!(
            matches!(
                app.chat().last(),
                Some(ChatItem::Notice(t)) if t.contains("compact") && t.contains("now")
            ),
            "{:?}",
            app.chat().last()
        );
    }

    // Task 8 test (4): /quit emits the teardown effect exactly once.
    #[test]
    fn slash_quit_emits_the_teardown_effect_exactly_once() {
        let mut app = app();
        let effects = type_line(&mut app, "/quit");
        assert_eq!(effects, vec![Effect::Quit]);
    }

    // A slash command while a request is in flight is refused with a notice (spec §3.1).
    #[test]
    fn slash_command_while_in_flight_is_refused_with_a_notice() {
        let mut app = app();
        let effects = type_line(&mut app, "say something");
        perform(&mut app, &effects); // turn/submit occupies the slot
        let effects = type_line(&mut app, "/context");
        assert!(effects.is_empty(), "refused: {effects:?}");
        assert!(
            matches!(
                app.chat().last().expect("the refusal notice"),
                ChatItem::Notice(t) if t.contains("turn/submit")
            ),
            "the refusal names what is in flight: {:?}",
            app.chat().last()
        );
    }

    // /log and /seq build the requests their grammar names; the answers render as raw
    // event lines in the chat view (the provenance contract — spec §5 (v2)).
    #[test]
    fn slash_log_and_seq_build_their_requests() {
        let mut app = app();
        let effects = type_line(&mut app, "/log 5 10 user_message");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::GetEvents { from_seq: Seq(5), limit: 10, kinds: Some(kinds), .. })]
                    if kinds == &["user_message".to_string()]
            ),
            "{effects:?}"
        );
        perform(&mut app, &effects);
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "events", "events": [], "next_seq": 0}
        })));
        assert!(effects.is_empty());

        let effects = type_line(&mut app, "/seq 13");
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::GetEventsBySeq { seqs, .. })] if seqs == &[Seq(13)]
            ),
            "{effects:?}"
        );
        perform(&mut app, &effects);
        // The reply renders the FULL event — step, slot, origin, content — which is the
        // cli spec §5.2 provenance contract: more than the context line the user came from.
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "events", "events": [{
                "seq": 13, "session": "s1", "at": 0,
                "body": {"surface": {"type": "user_message",
                    "step": {"turn": 0, "step": 0}, "slot": 0, "origin": "human",
                    "content": [{"type": "text", "text": "fix the failing test"}]}}
            }], "next_seq": 14}
        })));
        assert!(effects.is_empty());
        let rows = snapshot(&mut app, 80, 8);
        let all = rows.join("\n");
        assert!(all.contains("seq 13"), "{all}");
        assert!(all.contains("step (0,0) slot 0"), "{all}");
        assert!(all.contains("origin human"), "{all}");
        assert!(all.contains("fix the failing test"), "{all}");
    }

    // --- Shift+Tab: the permission-mode keybinding (permission-modes.md §12.2 Ruling P14) --

    /// `BackTab` sends `session/setMode`, cycling the session's current mode through the full
    /// three-arm order (auto-mode-plan.md Task 10): the fresh-session default `Ask` toggles to
    /// `Auto`, `Auto` toggles to `Plan`, and `Plan` closes the loop back to `Ask` — the same
    /// order the web chip cycles in (auto-mode.md §8.6). Each step is driven by folding the
    /// mode directly into the session summary (as `shift_tab_toggles_plan_back_to_ask` used
    /// to), rather than round-tripping a `ModeSet` reply, so this test only exercises
    /// `cycle_mode`'s own arm order.
    #[test]
    fn backtab_cycles_ask_auto_plan_ask() {
        let mut app = app();

        // Ask -> Auto.
        let effects = app.update(key(KeyCode::BackTab));
        assert_eq!(
            effects,
            vec![Effect::Send(Request::SetMode {
                session: SessionId::new("s1"),
                mode: PermissionMode::Auto,
            })],
            "{effects:?}"
        );

        // Auto -> Plan.
        let mut auto_summary = summary();
        auto_summary.mode = Some(PermissionMode::Auto);
        app.set_session(auto_summary);
        let effects = app.update(key(KeyCode::BackTab));
        assert_eq!(
            effects,
            vec![Effect::Send(Request::SetMode {
                session: SessionId::new("s1"),
                mode: PermissionMode::Plan,
            })],
            "{effects:?}"
        );

        // Plan -> Ask, closing the cycle.
        let mut plan_summary = summary();
        plan_summary.mode = Some(PermissionMode::Plan);
        app.set_session(plan_summary);
        let effects = app.update(key(KeyCode::BackTab));
        assert_eq!(
            effects,
            vec![Effect::Send(Request::SetMode {
                session: SessionId::new("s1"),
                mode: PermissionMode::Ask,
            })],
            "{effects:?}"
        );
    }

    /// `Response::ModeSet` folds into the session's own state — the ONE case a streamed
    /// `PermissionModeChanged` never arrives for (setting a session to the mode it is
    /// already in appends no event, permission-modes.md §6.2), so the reply itself has to
    /// carry the update.
    #[test]
    fn mode_set_reply_folds_into_session_state() {
        let mut app = app();
        let effects = app.update(key(KeyCode::BackTab));
        perform(&mut app, &effects);
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "mode_set", "session": "s1", "mode": "plan", "pending": true}
        })));
        assert!(effects.is_empty());
        assert_eq!(app.session().unwrap().mode, Some(PermissionMode::Plan));
        assert!(app.mode_pending());
    }

    /// `Shift+Tab` reaches nothing while any of the four overlay guards is up (spec §12.2:
    /// "below the four overlay guards, so it is inert while [any] is open") — one case each,
    /// mirroring the same guard order `handle_key` checks in.
    #[test]
    fn shift_tab_is_inert_under_each_overlay() {
        let mut app = app();

        app.ui_mut().approvals.push(PendingApproval {
            approval: ApprovalId(0),
            session: SessionId::new("s1"),
            prompt: ApprovalPrompt {
                check_mismatch: None,
                matched_check: None,
                call: ToolCallId::new("toolu_1"),
                name: "bash".to_string(),
                args: json!({"command": "date"}),
                summary: "run `date`".to_string(),
                policy: "tool-policy".to_string(),
            },
        });
        assert!(app.update(key(KeyCode::BackTab)).is_empty());
        app.ui_mut().approvals.clear();

        app.ui_mut().questions.push(PendingQuestion::new(
            hephaestus_protocol::QuestionId(0),
            SessionId::new("s1"),
            vec![hephaestus_protocol::QuestionPrompt {
                question: "Which database?".to_string(),
                header: None,
                options: vec![
                    hephaestus_protocol::QuestionOption {
                        label: "SQLite".to_string(),
                        description: None,
                    },
                    hephaestus_protocol::QuestionOption {
                        label: "Postgres".to_string(),
                        description: None,
                    },
                ],
                multiple: false,
            }],
        ));
        assert!(app.update(key(KeyCode::BackTab)).is_empty());
        app.ui_mut().questions.clear();

        app.ui_mut().overlay = Some(OverlayState::default());
        assert!(app.update(key(KeyCode::BackTab)).is_empty());
        app.ui_mut().overlay = None;

        app.ui_mut().model_picker = Some(ModelPickerState::new(0));
        assert!(app.update(key(KeyCode::BackTab)).is_empty());
        app.ui_mut().model_picker = None;

        app.ui_mut().skills_overlay = Some(SkillsOverlayState::new(Vec::new(), Vec::new()));
        assert!(app.update(key(KeyCode::BackTab)).is_empty());
        app.ui_mut().skills_overlay = None;

        // The control, proving the guarded cases above were not vacuously empty for some
        // other reason (e.g. a missing session): the same key with nothing open sends.
        assert!(!app.update(key(KeyCode::BackTab)).is_empty());
    }

    /// A streamed `PermissionModeChanged` — this client's own change echoed back, or
    /// another client's — folds into `App::session().mode`/`App::mode_pending` (so a second
    /// TUI or the web client stays in sync) and renders as ONE transcript row.
    #[test]
    fn permission_mode_changed_event_folds_state_and_renders_one_row() {
        let mut app = app();
        let effects = app.update(frame_event(json!({
            "jsonrpc": "2.0", "method": "stream/event",
            "params": {"session": "s1", "event": {
                "seq": 1, "session": "s1", "at": 0,
                "body": {"journal": {
                    "type": "permission_mode_changed",
                    "from": "ask", "to": "plan", "pending": false
                }}
            }}
        })));
        assert!(effects.is_empty());
        assert_eq!(app.session().unwrap().mode, Some(PermissionMode::Plan));
        assert!(!app.mode_pending());
        assert!(
            matches!(
                app.chat().last(),
                Some(ChatItem::ModeChanged {
                    from: PermissionMode::Ask,
                    to: PermissionMode::Plan,
                    pending: false
                })
            ),
            "{:?}",
            app.chat().last()
        );
    }
}
