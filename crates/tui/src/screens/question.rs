//! The question modal — the TUI's half of the `ask_user` tool (docs/design/ask-user.md).
//!
//! Mid-turn the model puts one to four multiple-choice questions to the human and its turn is
//! parked until the answers arrive, the wait runs out (30 minutes) or the turn is interrupted.
//! The server announces the set as `Notification::QuestionRequest` to every connection subscribed
//! to the session (again, with the same id, to one that subscribes while it is still open) and
//! settles it for all of them with `Notification::QuestionResolved`. The human's side is
//! `Request::QuestionResponse` (`question/respond`): a CONTROL request like `approval/respond`,
//! naming no session and sent off the single in-flight slot
//! ([`crate::client::Client::send_control`]), because the turn it answers is the request that
//! occupies the slot.
//!
//! This is [`crate::screens::approval`]'s twin: the queue is `SessionState::questions`, oldest
//! first, and its front entry is the modal on screen. Two things differ, both forced by the wire:
//!
//! - **The entry stays in the queue until the server answers.** An approval leaves at the keypress
//!   because nothing can refuse a yes or a no. A set of answers can be refused (`-32602`, and the
//!   question stays pending), and the brief wants the modal still there showing the server's
//!   words, so the entry only gains `sending` at the keypress: every key is inert until the reply
//!   (`Response::QuestionRecorded`, or an error) frees it. A second answer to the same set would
//!   race the first.
//! - **The entry carries its own draft** (which question the human is on, what they have picked
//!   and typed), so a pending approval — which outranks a question for the keyboard — can take
//!   the screen and give it back with nothing lost.
//!
//! Keys, as the footer lists them: `↑`/`↓` move the highlight (clamped, like the pickers) and a
//! digit jumps to that row; the rows are the options, numbered from 1, then a last "Other" row
//! that takes typed text. A single-choice question is answered by `Enter` on a row; a multiple-
//! choice one toggles rows with `Space` and `Enter` confirms them. Typing on the "Other" row
//! edits its text (every printable key, digits and `Space` included; `↑`/`↓` leave it), and
//! `Enter` there confirms it when it is not blank. `Enter` on the last question sends every
//! answer; `Esc` sends `answers: null`, dismissing the whole set.
//!
//! What goes on the wire follows the web card's rules (`web/src/ui/questionModel.ts`): an
//! answer's labels come out in option order, its text trimmed and `None` when blank, and in a
//! single choice an option and typed text are rivals — what the human picked is what is sent.

use std::io::Write;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use hephaestus_events::SessionId;
use hephaestus_protocol::{Capability, QuestionAnswer, QuestionId, QuestionPrompt, Request};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Paragraph};

use crate::app::{App, Effect};
use crate::render;
use crate::theme;

/// What `Enter` says on a multiple-choice question with nothing toggled and nothing typed — the
/// server refuses such an answer (`validate_answers`: a label or a non-blank text), so the
/// modal says what is missing instead of sending it.
const NOTHING_TOGGLED: &str = "toggle an option with Space or type an answer, then press Enter";

/// What `Enter` says on a blank "Other" row of a single-choice question, for the same reason.
const NOTHING_TYPED: &str = "type an answer, or move to an option and press Enter";

/// One `ask_user` question set awaiting the human, and how far they have got through it.
///
/// Held in a `Vec` on [`crate::screens::session::SessionState`], oldest first: the front entry is
/// on screen and the rest are queued (the server can have several open at once, one per session
/// with a parked turn, and this client does not assume otherwise).
#[derive(Clone, PartialEq, Debug)]
pub struct PendingQuestion {
    /// The id `question/respond` and `question/resolved` both quote.
    pub question: QuestionId,
    /// The session whose turn is parked on it.
    pub session: SessionId,
    /// What was asked, whole: one to four prompts, in the order the answers must go back in.
    pub prompts: Vec<QuestionPrompt>,
    /// The prompt on screen, an index into `prompts`.
    step: usize,
    /// The answers already confirmed, one per prompt before `step`.
    done: Vec<QuestionAnswer>,
    /// The highlighted row of the prompt on screen: its options in order, then the "Other" row
    /// (so `prompt.options.len()` is "Other").
    cursor: usize,
    /// Which options of the prompt on screen are toggled on (multiple choice only), one flag per
    /// option, in option order — which is the order the answer's labels come out in.
    picked: Vec<bool>,
    /// What has been typed on the "Other" row of the prompt on screen, as typed.
    other: String,
    /// A line under the options: the server's reason for refusing the last answer, or what
    /// `Enter` was missing. Cleared by the next key.
    notice: Option<String>,
    /// Whether the answers are on the wire and the server has not answered yet.
    sending: bool,
}

impl PendingQuestion {
    /// A fresh set, on its first question with the first option highlighted — the one the model
    /// recommends, by the tool's own contract.
    pub fn new(question: QuestionId, session: SessionId, prompts: Vec<QuestionPrompt>) -> Self {
        let picked = prompts
            .first()
            .map_or_else(Vec::new, |prompt| vec![false; prompt.options.len()]);
        PendingQuestion {
            question,
            session,
            prompts,
            step: 0,
            done: Vec::new(),
            cursor: 0,
            picked,
            other: String::new(),
            notice: None,
            sending: false,
        }
    }
}

/// What one key did to the front entry.
enum Verdict {
    /// Nothing to send: the draft moved, or the key meant nothing.
    Open,
    /// The last question was confirmed: every answer, in question order.
    Answered(Vec<QuestionAnswer>),
    /// `Esc`: the whole set is dismissed.
    Dismissed,
}

impl PendingQuestion {
    /// Apply one key to the draft.
    fn on_key(&mut self, key: KeyEvent) -> Verdict {
        // The answers are already on the wire: a second answer would race the first, so nothing
        // acts until the server's reply frees the modal (or closes it).
        if self.sending {
            return Verdict::Open;
        }
        if key.code == KeyCode::Esc {
            return Verdict::Dismissed;
        }
        let Some(prompt) = self.prompts.get(self.step) else {
            return Verdict::Open;
        };
        let options = prompt.options.len();
        let multiple = prompt.multiple;
        let on_other = self.cursor == options;
        // A chord (Ctrl+x, Alt+x) is never text and never a row key; Shift is how capitals arrive.
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        self.notice = None;
        match key.code {
            KeyCode::Enter => return self.confirm(),
            KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down => self.cursor = (self.cursor + 1).min(options),
            KeyCode::Backspace if on_other => {
                self.other.pop();
            }
            // On the "Other" row every printable key is text — a digit or a space included — so
            // typing "2 cats" is possible; the arrows are the way off the row.
            KeyCode::Char(c) if on_other => {
                if plain && !c.is_control() {
                    self.other.push(c);
                }
            }
            KeyCode::Char(' ') if multiple && plain => {
                if let Some(on) = self.picked.get_mut(self.cursor) {
                    *on = !*on;
                }
            }
            KeyCode::Char(digit @ '1'..='9') if plain => {
                let row = usize::from(digit as u8 - b'1');
                if row <= options {
                    self.cursor = row;
                }
            }
            _ => {}
        }
        Verdict::Open
    }

    /// `Enter`: answer the prompt on screen, then move to the next one — or, on the last, hand
    /// back every answer.
    fn confirm(&mut self) -> Verdict {
        let Some(prompt) = self.prompts.get(self.step) else {
            return Verdict::Open;
        };
        let trimmed = self.other.trim();
        let typed = (!trimmed.is_empty()).then(|| trimmed.to_string());
        let answer = if prompt.multiple {
            // Every toggled option, in option order, and the text beside them when there is some.
            let selected: Vec<String> = prompt
                .options
                .iter()
                .zip(&self.picked)
                .filter(|(_, on)| **on)
                .map(|(option, _)| option.label.clone())
                .collect();
            if selected.is_empty() && typed.is_none() {
                self.notice = Some(NOTHING_TOGGLED.to_string());
                return Verdict::Open;
            }
            QuestionAnswer {
                selected,
                text: typed,
            }
        } else if let Some(option) = prompt.options.get(self.cursor) {
            // A single choice: the highlighted option is the answer, and typed text is dropped —
            // the two are rivals, and what the human picked is what is sent.
            QuestionAnswer {
                selected: vec![option.label.clone()],
                text: None,
            }
        } else if typed.is_some() {
            QuestionAnswer {
                selected: Vec::new(),
                text: typed,
            }
        } else {
            self.notice = Some(NOTHING_TYPED.to_string());
            return Verdict::Open;
        };
        if self.step + 1 < self.prompts.len() {
            self.done.push(answer);
            self.step += 1;
            self.cursor = 0;
            self.picked = self
                .prompts
                .get(self.step)
                .map_or_else(Vec::new, |next| vec![false; next.options.len()]);
            self.other.clear();
            Verdict::Open
        } else {
            // Not pushed into `done`: a refused set leaves this question to be answered again.
            let mut answers = self.done.clone();
            answers.push(answer);
            Verdict::Answered(answers)
        }
    }
}

/// Queue a question set the server just announced. A second announcement of an id already
/// queued — the server re-sends a pending question to a connection that subscribes while it is
/// open — changes nothing, so the human's progress is never reset under them.
pub fn open(
    queue: &mut Vec<PendingQuestion>,
    question: QuestionId,
    session: SessionId,
    prompts: Vec<QuestionPrompt>,
) {
    if queue.iter().any(|pending| pending.question == question) {
        return;
    }
    queue.push(PendingQuestion::new(question, session, prompts));
}

/// Show the server's refusal of the answers just sent — a `-32602`, or any other error that is
/// not `ErrorData::Question`: the question is still pending, so the modal stays, freed to take
/// another try, with the server's own words under the options. `false` when no entry was waiting
/// on an answer (it was resolved in the meantime), so the caller can still say something.
///
/// Only the front entry can be `sending`: a queued entry has no keyboard, and the server answers
/// one connection's requests in the order it got them, so a refusal is always the front's.
pub fn refuse(queue: &mut [PendingQuestion], message: String) -> bool {
    match queue.iter_mut().find(|pending| pending.sending) {
        Some(pending) => {
            pending.sending = false;
            pending.notice = Some(message);
            true
        }
        None => false,
    }
}

/// Handle one key while the modal is open. `Ctrl+C` is handled upstream in
/// `session::handle_key`; the composer is NOT reachable under a modal.
pub fn handle_key<W: Write>(app: &mut App<W>, key: KeyEvent) -> Vec<Effect> {
    if key.kind == KeyEventKind::Release {
        return Vec::new();
    }
    // THE §4 GATE ON THE OUTBOUND PATH (tui-crate.md §4): `question/respond` is the `Approvals`
    // capability's, and is never sent against a server that did not advertise it. Unreachable in
    // practice — a request is refused on the way in, so no modal exists to answer — and checked
    // anyway, before the draft can move, because the inbound gate and this one are two halves of
    // one rule.
    if !app.capabilities().serves(Capability::Approvals) {
        return Vec::new();
    }
    let Some(front) = app.ui_mut().questions.first_mut() else {
        return Vec::new();
    };
    let answers = match front.on_key(key) {
        Verdict::Open => return Vec::new(),
        Verdict::Answered(answers) => Some(answers),
        Verdict::Dismissed => None,
    };
    front.sending = true;
    front.notice = None;
    // The CONTROL path, not `issue_request`: `turn/submit` may be in the slot, and the turn it
    // started is parked on exactly this answer.
    vec![Effect::SendControl(Request::QuestionResponse {
        question: front.question,
        answers,
    })]
}

/// The row marker: steel `▸` on the highlighted row, as the pickers mark theirs.
fn marker(highlighted: bool) -> Span<'static> {
    if highlighted {
        Span::styled("▸ ", theme::steel())
    } else {
        Span::raw("  ")
    }
}

/// The box a multiple-choice row starts with (none on a single choice, where the marker alone
/// says which row `Enter` will take).
fn checkbox(multiple: bool, ticked: bool) -> &'static str {
    match (multiple, ticked) {
        (false, _) => "",
        (true, true) => "[x] ",
        (true, false) => "[ ] ",
    }
}

/// `line` wrapped to `width` cells and appended to `rows`, a hanging indent on every
/// continuation (`render::wrap_lines`'s own rule). Nothing is cut: a long question takes rows.
fn push_wrapped(rows: &mut Vec<Line<'static>>, line: Line<'static>, width: u16) {
    rows.extend(render::wrap_lines(vec![line], width));
}

/// The key legend, naming what `Enter` does here and — as the brief asks — what `Esc` does.
fn legend(pending: &PendingQuestion, prompt: &QuestionPrompt) -> String {
    if pending.sending {
        return "  sending your answers…".to_string();
    }
    let last = pending.step + 1 == pending.prompts.len();
    // Digits 1 to 9 are the only keys that jump, so the legend never names a tenth row.
    let rows = (prompt.options.len() + 1).min(9);
    if pending.cursor == prompt.options.len() {
        let enter = if last { "send" } else { "confirm" };
        return format!("  type your answer · Enter {enter} · ↑/↓ move · Esc dismiss all");
    }
    match (prompt.multiple, last) {
        (true, true) => {
            format!("  ↑/↓ move · 1-{rows} jump · Space toggle · Enter send · Esc dismiss all")
        }
        (true, false) => {
            format!("  ↑/↓ move · 1-{rows} jump · Space toggle · Enter confirm · Esc dismiss all")
        }
        (false, true) => format!("  ↑/↓ move · 1-{rows} jump · Enter send · Esc dismiss all"),
        (false, false) => format!("  ↑/↓ move · 1-{rows} jump · Enter pick · Esc dismiss all"),
    }
}

/// Draw the modal into `area` (the transcript area — composer and status bar stay visible
/// beneath it, like the approval modal's).
///
/// One question at a time: the optional header, the question (its line breaks kept, long lines
/// wrapped, nothing cut), the options numbered from 1 with their descriptions dimmed, and the
/// "Other: " row, which shows what is typed and a caret while it is the highlighted row. The
/// server's refusal (or the missing-answer hint) sits under the body and the key legend under
/// that, both outside the scrolling part: when the window is too short for the whole question the
/// body scrolls to keep the highlighted row on screen, and what the human needs to act — that row,
/// the refusal, the keys — is never the thing that is cut.
pub fn draw<W: Write>(frame: &mut Frame<'_>, app: &App<W>, area: Rect) {
    let Some(pending) = app.ui().questions.first() else {
        return;
    };
    let Some(prompt) = pending.prompts.get(pending.step) else {
        return;
    };
    let dim = theme::dim();
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let width = area.width.saturating_sub(2);

    let mut title = if pending.prompts.len() > 1 {
        format!("Question {} of {}", pending.step + 1, pending.prompts.len())
    } else {
        "Question".to_string()
    };
    let queued = app.ui().questions.len().saturating_sub(1);
    if queued > 0 {
        title.push_str(&format!("  (+{queued} queued)"));
    }

    let mut rows: Vec<Line<'static>> = Vec::new();
    if let Some(header) = prompt.header.as_deref().filter(|header| !header.is_empty()) {
        push_wrapped(
            &mut rows,
            Line::from(Span::styled(format!("  {header}"), theme::steel())),
            width,
        );
    }
    for line in prompt.question.lines() {
        push_wrapped(
            &mut rows,
            Line::from(Span::styled(format!("  {line}"), bold)),
            width,
        );
    }
    rows.push(Line::default());

    // The rows the highlight can sit on, and the span of display rows the highlighted one takes
    // (its label and its description) — what the scroll below keeps in view.
    let options = prompt.options.len();
    let mut focus = (0, 0);
    for (index, option) in prompt.options.iter().enumerate() {
        let highlighted = index == pending.cursor;
        let ticked = pending.picked.get(index).copied().unwrap_or(false);
        let boxed = checkbox(prompt.multiple, ticked);
        let number = format!("{}. ", index + 1);
        let first = rows.len();
        // A description hangs under its label: the two-column gutter, the two-column marker, the
        // box (multiple choice) and the number, all of which are this long on every row.
        let indent = " ".repeat(2 + 2 + boxed.len() + number.len());
        push_wrapped(
            &mut rows,
            Line::from(vec![
                Span::raw("  "),
                marker(highlighted),
                Span::raw(boxed),
                Span::raw(number),
                Span::styled(
                    option.label.clone(),
                    if highlighted { bold } else { Style::new() },
                ),
            ]),
            width,
        );
        for line in option.description.as_deref().unwrap_or_default().lines() {
            push_wrapped(
                &mut rows,
                Line::from(Span::styled(format!("{indent}{line}"), dim)),
                width,
            );
        }
        if highlighted {
            focus = (first, rows.len() - 1);
        }
    }
    let highlighted = pending.cursor == options;
    let first = rows.len();
    let mut spans = vec![
        Span::raw("  "),
        marker(highlighted),
        Span::raw(checkbox(prompt.multiple, !pending.other.trim().is_empty())),
        Span::raw(format!("{}. ", options + 1)),
        Span::styled("Other: ", if highlighted { bold } else { Style::new() }),
        Span::raw(pending.other.clone()),
    ];
    if highlighted && !pending.sending {
        // The caret: the composer's own cursor is hidden while this modal is up (`session::draw`).
        spans.push(Span::styled("█", theme::heat()));
    }
    push_wrapped(&mut rows, Line::from(spans), width);
    if highlighted {
        focus = (first, rows.len() - 1);
    }
    // Breathing room above the notice and the legend when the window has the rows to spare; the
    // first thing the scroll drops when it does not.
    rows.push(Line::default());

    let notice: Vec<Line<'static>> = pending
        .notice
        .as_ref()
        .map(|text| {
            render::wrap_lines(
                vec![Line::from(Span::styled(format!("  {text}"), theme::bad()))],
                width,
            )
        })
        .unwrap_or_default();

    // The legend wraps rather than clips: on a narrow window the key that dismisses the set is
    // the one it must not lose.
    let keys: Vec<Line<'static>> = render::wrap_lines(
        vec![Line::from(Span::styled(legend(pending, prompt), dim))],
        width,
    );

    // Two borders, the body, the notice and the legend's reserved rows, capped by what `area` has.
    let wanted = u16::try_from(rows.len() + notice.len() + keys.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let mut modal_area = area;
    modal_area.height = area.height.min(wanted);
    let modal = Block::bordered()
        .border_type(BorderType::Rounded)
        // Heat, not dim: a live gate with a running turn parked behind it — the heat/steel rule
        // (`theme`'s top doc comment), the approval modal's own reasoning.
        .border_style(theme::heat())
        .title(Span::styled(format!(" {title} "), bold));
    let inner = modal.inner(modal_area);
    frame.render_widget(modal, modal_area);

    let keys_height = u16::try_from(keys.len())
        .unwrap_or(u16::MAX)
        .min(inner.height);
    let notice_height = u16::try_from(notice.len())
        .unwrap_or(u16::MAX)
        .min(inner.height - keys_height);
    let [body, notice_area, legend_area] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(notice_height),
        Constraint::Length(keys_height),
    ])
    .areas(inner);

    // Scroll only as far as it takes to show the highlighted row's last line.
    let visible = usize::from(body.height);
    let top = if focus.1 < visible {
        0
    } else {
        (focus.1 + 1 - visible).min(focus.0)
    };
    let shown: Vec<Line<'static>> = rows.into_iter().skip(top).collect();
    frame.render_widget(Paragraph::new(Text::from(shown)), body);
    frame.render_widget(Paragraph::new(Text::from(notice)), notice_area);
    frame.render_widget(Paragraph::new(Text::from(keys)), legend_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{Seq, Timestamp};
    use hephaestus_protocol::{ApprovalId, Capabilities, SessionSummary};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use serde_json::{Value, json};

    use crate::app::{Clock, TurnState};
    use crate::app_event::AppEvent;
    use crate::chat::ChatItem;
    use crate::client::{Client, Connected};

    struct FixedClock;
    impl Clock for FixedClock {
        fn now_ms(&self) -> u64 {
            1_700_000_000_000
        }
    }

    fn summary() -> SessionSummary {
        SessionSummary {
            id: SessionId::new("s1"),
            cwd: "/w".to_string(),
            model: "none".to_string(),
            created_at: Timestamp(0),
            updated_at: Timestamp(0),
            next_seq: Seq(0),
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

    /// An app attached to session `s1` against a server advertising `capabilities`.
    fn app_with(capabilities: Capabilities) -> App<Vec<u8>> {
        let mut app = App::new(
            Client::new(Vec::new()),
            Connected {
                capabilities,
                protocol_version: 1,
                schema_version: 1,
                server_version: "test".to_string(),
                workspace: None,
            },
            Box::new(FixedClock),
            "/w".to_string(),
            Vec::new(),
        );
        app.set_session(summary());
        app
    }

    /// An app against a server that SERVES approvals (and so `question/respond`), with a
    /// `turn/submit` already on the wire — the state every question actually arrives in: the
    /// turn the model is parked inside is the request holding the single in-flight slot.
    fn app_mid_turn() -> App<Vec<u8>> {
        let mut app = app_with(Capabilities::v1_with_controls());
        let effects = app.submit_line("pick a database".to_string());
        perform(&mut app, &effects);
        assert!(matches!(app.turn(), TurnState::Running { .. }));
        app
    }

    /// One prompt, as it travels in a `question/request`.
    fn prompt(
        question: &str,
        header: Option<&str>,
        options: &[(&str, Option<&str>)],
        multiple: bool,
    ) -> Value {
        json!({
            "question": question,
            "header": header,
            "options": options
                .iter()
                .map(|(label, description)| json!({"label": label, "description": description}))
                .collect::<Vec<_>>(),
            "multiple": multiple,
        })
    }

    /// A single choice with a header, descriptions on two of its three options.
    fn database() -> Value {
        prompt(
            "Which database should the project use?",
            Some("Database"),
            &[
                ("SQLite", Some("One file, no server to run.")),
                ("Postgres", Some("A server, built for several writers.")),
                ("DuckDB", None),
            ],
            false,
        )
    }

    /// A multiple choice with no header.
    fn features() -> Value {
        prompt(
            "Which features do you want?",
            None,
            &[("Auth", None), ("Billing", None), ("Search", None)],
            true,
        )
    }

    fn frame(value: Value) -> AppEvent {
        AppEvent::Frame(serde_json::from_value(value).expect("canned frame decodes"))
    }

    /// The `question/request` notification, for an arbitrary session.
    fn request_for(id: u64, session: &str, prompts: Vec<Value>) -> AppEvent {
        frame(json!({
            "jsonrpc": "2.0",
            "method": "question/request",
            "params": {"question": id, "session": session, "questions": prompts}
        }))
    }

    /// The `question/request` notification for the attached session.
    fn request(id: u64, prompts: Vec<Value>) -> AppEvent {
        request_for(id, "s1", prompts)
    }

    fn resolved(id: u64) -> AppEvent {
        frame(json!({
            "jsonrpc": "2.0",
            "method": "question/resolved",
            "params": {"question": id, "session": "s1"}
        }))
    }

    /// `question/respond`'s success reply, for request id `reply_to`.
    fn recorded(reply_to: u64, question: u64) -> AppEvent {
        frame(json!({
            "jsonrpc": "2.0", "id": reply_to,
            "result": {"type": "question_recorded", "question": question}
        }))
    }

    /// The `-32602` for answers the server will not take; the question stays pending.
    fn refused(reply_to: u64, message: &str) -> AppEvent {
        frame(json!({
            "jsonrpc": "2.0", "id": reply_to,
            "error": {"code": -32602, "message": message, "data": null}
        }))
    }

    /// `ErrorData::Question`: the set no longer exists.
    fn gone(reply_to: u64, question: u64) -> AppEvent {
        frame(json!({
            "jsonrpc": "2.0", "id": reply_to,
            "error": {"code": -32007, "message": "unknown question",
                      "data": {"kind": "question", "question": question}}
        }))
    }

    fn approval_request(id: u64) -> AppEvent {
        frame(json!({
            "jsonrpc": "2.0",
            "method": "approval/request",
            "params": {
                "approval": id,
                "session": "s1",
                "request": {
                    "call": "toolu_9", "name": "bash", "args": {"command": "date"},
                    "summary": "run `date`", "policy": "tool-policy"
                }
            }
        }))
    }

    fn key(code: KeyCode) -> AppEvent {
        AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn press(app: &mut App<Vec<u8>>, code: KeyCode) -> Vec<Effect> {
        app.update(key(code))
    }

    /// Type `text`, key by key, asserting that none of it sends anything.
    fn type_text(app: &mut App<Vec<u8>>, text: &str) {
        for c in text.chars() {
            assert!(press(app, KeyCode::Char(c)).is_empty(), "typing {c:?} sent");
        }
    }

    fn perform(app: &mut App<Vec<u8>>, effects: &[Effect]) {
        for effect in effects {
            match effect {
                Effect::Send(request) => {
                    app.client_mut().send(request.clone()).expect("slot empty");
                }
                Effect::SendControl(request) => {
                    app.client_mut()
                        .send_control(request.clone())
                        .expect("never refused");
                }
                Effect::Quit | Effect::WriteExportFile { .. } => {}
            }
        }
    }

    fn buffer_of(app: &mut App<Vec<u8>>, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        terminal
            .draw(|frame| crate::screens::draw(frame, app))
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    fn snapshot(app: &mut App<Vec<u8>>, width: u16, height: u16) -> Vec<String> {
        let buffer = buffer_of(app, width, height);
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

    /// The cell where `needle` starts on some row, if the buffer shows it.
    fn find(buffer: &Buffer, needle: &str) -> Option<(u16, u16)> {
        let wanted: Vec<String> = needle.chars().map(|c| c.to_string()).collect();
        for y in 0..buffer.area.height {
            let row: Vec<&str> = (0..buffer.area.width)
                .map(|x| buffer.cell((x, y)).expect("cell inside area").symbol())
                .collect();
            for x in 0..row.len().saturating_sub(wanted.len() - 1) {
                if row[x..x + wanted.len()]
                    .iter()
                    .zip(&wanted)
                    .all(|(cell, c)| cell == c)
                {
                    return Some((x as u16, y));
                }
            }
        }
        None
    }

    fn has_question_response(effects: &[Effect]) -> bool {
        effects.iter().any(|effect| {
            matches!(
                effect,
                Effect::Send(Request::QuestionResponse { .. })
                    | Effect::SendControl(Request::QuestionResponse { .. })
            )
        })
    }

    fn answer(selected: &[&str], text: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            selected: selected.iter().map(|label| label.to_string()).collect(),
            text: text.map(str::to_string),
        }
    }

    fn respond(question: u64, answers: Option<Vec<QuestionAnswer>>) -> Effect {
        Effect::SendControl(Request::QuestionResponse {
            question: QuestionId(question),
            answers,
        })
    }

    // ---------------------------------------------------------------------------------
    // Opening: the attached session, duplicates, the queue
    // ---------------------------------------------------------------------------------

    #[test]
    fn a_request_for_the_attached_session_opens_the_modal_showing_the_whole_question() {
        let mut app = app_mid_turn();
        assert!(app.update(request(0, vec![database()])).is_empty());
        assert_eq!(app.ui().questions.len(), 1);

        let screen = snapshot(&mut app, 70, 20).join("\n");
        for needle in [
            "Question",
            "Database",
            "Which database should the project use?",
            "▸ 1. SQLite",
            "One file, no server to run.",
            "2. Postgres",
            "A server, built for several writers.",
            "3. DuckDB",
            "4. Other:",
            "Enter send",
            "Esc dismiss all",
        ] {
            assert!(
                screen.contains(needle),
                "{needle:?} missing from:\n{screen}"
            );
        }
        assert!(
            !screen.contains("Question 1 of"),
            "one question needs no \"x of y\": {screen}"
        );
        // The composer and the status bar stay visible beneath the modal.
        assert!(screen.contains("turn 0"), "{screen}");
    }

    #[test]
    fn descriptions_are_dimmed_and_labels_are_not() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        let buffer = buffer_of(&mut app, 70, 20);

        let (x, y) = find(&buffer, "One file, no server to run.").expect("the description shows");
        assert!(
            buffer
                .cell((x, y))
                .unwrap()
                .modifier
                .contains(Modifier::DIM)
        );
        let (x, y) = find(&buffer, "Postgres").expect("the label shows");
        assert!(
            !buffer
                .cell((x, y))
                .unwrap()
                .modifier
                .contains(Modifier::DIM)
        );
    }

    #[test]
    fn a_request_for_another_session_is_ignored() {
        let mut app = app_mid_turn();
        let before = app.chat().items().len();
        assert!(
            app.update(request_for(0, "s2", vec![database()]))
                .is_empty()
        );
        assert!(app.ui().questions.is_empty(), "another session's question");
        assert_eq!(app.chat().items().len(), before, "ignored silently");
        // Nothing owns the keyboard, so a key still reaches the composer.
        app.update(key(KeyCode::Char('x')));
        assert_eq!(app.ui().editor.text(), "x");
    }

    #[test]
    fn a_duplicate_id_is_harmless() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        assert_eq!(app.ui().questions[0].cursor, 2);

        // The server re-sends a pending question to a connection that subscribes while it is open.
        assert!(app.update(request(0, vec![database()])).is_empty());
        assert_eq!(app.ui().questions.len(), 1, "queued once");
        assert_eq!(app.ui().questions[0].cursor, 2, "progress untouched");
    }

    #[test]
    fn a_request_with_no_questions_is_refused_rather_than_taking_the_keyboard() {
        let mut app = app_mid_turn();
        assert!(app.update(request(0, vec![])).is_empty());
        assert!(app.ui().questions.is_empty());
        assert!(format!("{:?}", app.chat().items()).contains("no questions"));
    }

    #[test]
    fn several_questions_show_oldest_first_one_at_a_time() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        app.update(request(1, vec![features()]));
        assert_eq!(app.ui().questions.len(), 2);

        let screen = snapshot(&mut app, 70, 20).join("\n");
        assert!(
            screen.contains("Which database"),
            "the oldest first: {screen}"
        );
        assert!(
            !screen.contains("Which features"),
            "one at a time: {screen}"
        );
        assert!(screen.contains("+1 queued"), "{screen}");
    }

    // ---------------------------------------------------------------------------------
    // Keys
    // ---------------------------------------------------------------------------------

    #[test]
    fn arrows_move_and_clamp_and_a_digit_jumps_to_its_row() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        let cursor = |app: &App<Vec<u8>>| app.ui().questions[0].cursor;

        assert!(press(&mut app, KeyCode::Up).is_empty());
        assert_eq!(cursor(&app), 0, "clamped at the top");
        for _ in 0..10 {
            assert!(press(&mut app, KeyCode::Down).is_empty());
        }
        assert_eq!(
            cursor(&app),
            3,
            "clamped at the Other row (3 options, so row 4)"
        );
        assert!(press(&mut app, KeyCode::Up).is_empty());
        assert_eq!(cursor(&app), 2);

        // A digit jumps — it does not pick: nothing is sent and the draft has not moved on.
        assert!(press(&mut app, KeyCode::Char('2')).is_empty());
        assert_eq!(cursor(&app), 1);
        assert!(press(&mut app, KeyCode::Char('4')).is_empty());
        assert_eq!(cursor(&app), 3, "the last row is Other");
        press(&mut app, KeyCode::Up);
        // There is no row 9 in a four-row question: ignored.
        press(&mut app, KeyCode::Char('9'));
        assert_eq!(cursor(&app), 2);
        assert_eq!(app.ui().questions[0].step, 0);
    }

    #[test]
    fn a_single_choice_enter_picks_the_highlighted_row_and_moves_on() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database(), features()]));
        let screen = snapshot(&mut app, 70, 20).join("\n");
        assert!(screen.contains("Question 1 of 2"), "{screen}");
        assert!(screen.contains("Enter pick"), "{screen}");

        press(&mut app, KeyCode::Down);
        assert!(
            press(&mut app, KeyCode::Enter).is_empty(),
            "not the last question"
        );
        assert_eq!(app.ui().questions[0].step, 1);
        assert_eq!(
            app.ui().questions[0].done,
            vec![answer(&["Postgres"], None)]
        );

        let screen = snapshot(&mut app, 70, 20).join("\n");
        assert!(screen.contains("Question 2 of 2"), "{screen}");
        assert!(screen.contains("Which features do you want?"), "{screen}");
        assert!(
            screen.contains("[ ] 1. Auth"),
            "multiple choice shows boxes: {screen}"
        );
        assert!(screen.contains("Space toggle"), "{screen}");
        assert!(
            screen.contains("Enter send"),
            "the last question sends: {screen}"
        );
        assert!(
            !screen.contains("Database"),
            "the first question is gone: {screen}"
        );
    }

    #[test]
    fn space_toggles_a_multiple_choice_row_and_enter_confirms_the_question() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![features(), database()]));

        press(&mut app, KeyCode::Char(' '));
        assert!(
            snapshot(&mut app, 70, 20)
                .join("\n")
                .contains("[x] 1. Auth")
        );
        press(&mut app, KeyCode::Char(' '));
        assert!(
            snapshot(&mut app, 70, 20)
                .join("\n")
                .contains("[ ] 1. Auth")
        );

        // Nothing toggled and nothing typed: Enter says what is missing and does not advance.
        assert!(press(&mut app, KeyCode::Enter).is_empty());
        assert_eq!(app.ui().questions[0].step, 0);
        assert!(
            snapshot(&mut app, 70, 20)
                .join("\n")
                .contains("toggle an option with Space")
        );

        press(&mut app, KeyCode::Char(' '));
        assert!(press(&mut app, KeyCode::Enter).is_empty());
        assert_eq!(app.ui().questions[0].step, 1);
        assert_eq!(app.ui().questions[0].done, vec![answer(&["Auth"], None)]);
    }

    #[test]
    fn typing_on_the_other_row_edits_its_text() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![features()]));

        press(&mut app, KeyCode::Char('4'));
        assert_eq!(app.ui().questions[0].cursor, 3, "the Other row");
        // Every printable key is text there: a digit, a space, a capital.
        type_text(&mut app, "2 Cats!");
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.ui().questions[0].other, "2 Cat");
        let screen = snapshot(&mut app, 70, 20).join("\n");
        assert!(screen.contains("4. Other: 2 Cat█"), "{screen}");
        assert!(screen.contains("type your answer"), "{screen}");
        // Typing text is what selects the row: its box is ticked.
        assert!(screen.contains("[x] 4. Other:"), "{screen}");

        // A chord is not text, and nothing reached the composer.
        app.update(AppEvent::Key(KeyEvent::new(
            KeyCode::Char('x'),
            KeyModifiers::CONTROL,
        )));
        assert_eq!(app.ui().questions[0].other, "2 Cat");
        assert_eq!(app.ui().editor.text(), "");

        // Off the row, letters are ignored (the arrows are the way off it).
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Char('z'));
        assert_eq!(app.ui().questions[0].other, "2 Cat");
    }

    #[test]
    fn a_blank_other_row_confirms_nothing() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        press(&mut app, KeyCode::Char('4'));
        // Whitespace only is blank.
        type_text(&mut app, "   ");
        assert!(press(&mut app, KeyCode::Enter).is_empty());
        assert!(!has_question_response(&press(&mut app, KeyCode::Enter)));
        let screen = snapshot(&mut app, 70, 20).join("\n");
        assert!(
            screen.contains("type an answer, or move to an option"),
            "{screen}"
        );
    }

    // ---------------------------------------------------------------------------------
    // What goes on the wire
    // ---------------------------------------------------------------------------------

    #[test]
    fn the_answers_sent_match_what_was_chosen_in_option_order() {
        let mut app = app_mid_turn();
        app.update(request(7, vec![database(), features()]));

        // Question 1, a single choice: row 2 by digit, then Enter.
        press(&mut app, KeyCode::Char('2'));
        assert!(press(&mut app, KeyCode::Enter).is_empty());

        // Question 2, a multiple choice: Search is toggled BEFORE Auth, and the answer must come
        // out in option order all the same, with the typed text trimmed beside it.
        press(&mut app, KeyCode::Char('3'));
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Char('1'));
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Char('4'));
        type_text(&mut app, "  plus SSO ");
        let effects = press(&mut app, KeyCode::Enter);

        assert_eq!(
            effects,
            vec![respond(
                7,
                Some(vec![
                    answer(&["Postgres"], None),
                    answer(&["Auth", "Search"], Some("plus SSO")),
                ])
            )]
        );

        // On the CONTROL path, off the slot the running turn still holds.
        perform(&mut app, &effects);
        assert_eq!(app.client().control_in_flight(), 1);
        assert_eq!(
            app.client().in_flight().map(|p| p.method),
            Some("turn/submit")
        );
        let wire = String::from_utf8(app.client().writer().clone()).expect("utf-8 wire");
        assert!(wire.contains(r#""method":"question/respond""#), "{wire}");

        // The modal stays up, inert, until the server answers: a second Enter or an Esc would
        // race the first.
        assert_eq!(app.ui().questions.len(), 1);
        assert!(
            snapshot(&mut app, 70, 20)
                .join("\n")
                .contains("sending your answers")
        );
        assert!(press(&mut app, KeyCode::Enter).is_empty());
        assert!(press(&mut app, KeyCode::Esc).is_empty());
        assert!(press(&mut app, KeyCode::Down).is_empty());

        // The reply closes it (the turn's reply id is 1, this control request's is 2).
        assert!(app.update(recorded(2, 7)).is_empty());
        assert!(app.ui().questions.is_empty());
        assert_eq!(app.client().control_in_flight(), 0);
        assert!(
            !app.chat()
                .items()
                .iter()
                .any(|item| matches!(item, ChatItem::Error(_))),
            "{:?}",
            app.chat().items()
        );
        // The turn is still running: the answer did not end it.
        assert!(matches!(app.turn(), TurnState::Running { .. }));
    }

    #[test]
    fn in_a_single_choice_what_is_picked_is_what_is_sent_never_the_typed_text() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        press(&mut app, KeyCode::Char('4'));
        type_text(&mut app, "something else");
        // Back to an option: the two are rivals, and the human picked the option.
        press(&mut app, KeyCode::Char('x'));
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Up);
        let effects = press(&mut app, KeyCode::Enter);
        assert_eq!(
            effects,
            vec![respond(0, Some(vec![answer(&["Postgres"], None)]))]
        );
    }

    #[test]
    fn a_single_choice_other_answer_is_the_trimmed_text_alone() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        press(&mut app, KeyCode::Char('4'));
        type_text(&mut app, "  Oracle ");
        let effects = press(&mut app, KeyCode::Enter);
        assert_eq!(
            effects,
            vec![respond(0, Some(vec![answer(&[], Some("Oracle"))]))]
        );
    }

    #[test]
    fn esc_dismisses_the_whole_request_with_no_answers() {
        let mut app = app_mid_turn();
        app.update(request(3, vec![database(), features()]));
        // Some progress first: the dismissal is of the whole set, not of the question on screen.
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.ui().questions[0].step, 1);
        assert!(
            snapshot(&mut app, 70, 20)
                .join("\n")
                .contains("Esc dismiss all")
        );

        let effects = press(&mut app, KeyCode::Esc);
        assert_eq!(effects, vec![respond(3, None)]);

        perform(&mut app, &effects);
        let wire = String::from_utf8(app.client().writer().clone()).expect("utf-8 wire");
        assert!(
            wire.contains(r#""method":"question/respond""#) && wire.contains(r#""answers":null"#),
            "{wire}"
        );
        assert_eq!(app.client().control_in_flight(), 1);
        assert_eq!(
            app.client().in_flight().map(|p| p.method),
            Some("turn/submit"),
            "the single in-flight slot is untouched by the dismissal"
        );
    }

    // ---------------------------------------------------------------------------------
    // The server's side of it: resolved, refused, gone
    // ---------------------------------------------------------------------------------

    #[test]
    fn question_resolved_closes_that_question_and_the_next_one_opens() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        app.update(request(1, vec![features()]));

        assert!(app.update(resolved(0)).is_empty());
        assert_eq!(app.ui().questions.len(), 1);
        assert_eq!(app.ui().questions[0].question, QuestionId(1));
        let screen = snapshot(&mut app, 70, 20).join("\n");
        assert!(screen.contains("Which features"), "{screen}");
        assert!(!screen.contains("queued"), "{screen}");

        // An unknown id touches nothing and says nothing.
        let before = app.chat().items().len();
        assert!(app.update(resolved(99)).is_empty());
        assert_eq!(app.ui().questions.len(), 1);
        assert_eq!(app.chat().items().len(), before);

        assert!(app.update(resolved(1)).is_empty());
        assert!(app.ui().questions.is_empty());
    }

    #[test]
    fn a_refused_answer_keeps_the_modal_open_and_shows_the_servers_message() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        let effects = press(&mut app, KeyCode::Enter);
        perform(&mut app, &effects);
        assert!(
            snapshot(&mut app, 70, 20)
                .join("\n")
                .contains("sending your answers")
        );

        let message =
            "question/respond: answer 1 selects \"Oracle\", which is not an option of question 1";
        assert!(app.update(refused(2, message)).is_empty());

        assert_eq!(app.ui().questions.len(), 1, "the question is still pending");
        let screen = snapshot(&mut app, 90, 20).join("\n");
        assert!(
            screen.contains("question/respond: answer 1 selects"),
            "{screen}"
        );
        assert!(!screen.contains("sending your answers"), "{screen}");
        assert!(screen.contains("Esc dismiss all"), "{screen}");
        assert_eq!(app.client().control_in_flight(), 0);
        // The modal is where the refusal is shown, not the chat.
        assert!(
            !app.chat()
                .items()
                .iter()
                .any(|item| matches!(item, ChatItem::Error(_))),
            "{:?}",
            app.chat().items()
        );

        // The next key clears the line, and the human can answer again.
        press(&mut app, KeyCode::Down);
        assert!(
            !snapshot(&mut app, 90, 20)
                .join("\n")
                .contains("question/respond: answer 1 selects")
        );
        press(&mut app, KeyCode::Up);
        let again = press(&mut app, KeyCode::Enter);
        assert_eq!(
            again,
            vec![respond(0, Some(vec![answer(&["SQLite"], None)]))]
        );
    }

    #[test]
    fn a_question_the_server_no_longer_has_closes_the_modal_and_shows_the_next() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        app.update(request(1, vec![features()]));
        let effects = press(&mut app, KeyCode::Enter);
        perform(&mut app, &effects);

        // Another client answered first: `ErrorData::Question`.
        assert!(app.update(gone(2, 0)).is_empty());
        assert_eq!(app.ui().questions.len(), 1);
        assert_eq!(app.ui().questions[0].question, QuestionId(1));
        assert!(
            snapshot(&mut app, 70, 20)
                .join("\n")
                .contains("Which features")
        );
        // The refusal is said in the chat like any refused control request.
        assert!(
            app.chat()
                .items()
                .iter()
                .any(|item| matches!(item, ChatItem::Error(error) if error.code == -32007)),
            "{:?}",
            app.chat().items()
        );
    }

    #[test]
    fn a_resolved_that_beats_the_reply_leaves_the_reply_nothing_to_do() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        let effects = press(&mut app, KeyCode::Enter);
        perform(&mut app, &effects);

        // `question/resolved` reaches the answering connection too, and may come first.
        app.update(resolved(0));
        assert!(app.ui().questions.is_empty());
        assert!(app.update(recorded(2, 0)).is_empty());
        assert!(app.ui().questions.is_empty());
        assert_eq!(app.client().control_in_flight(), 0);
    }

    // ---------------------------------------------------------------------------------
    // The §4 gate, both directions
    // ---------------------------------------------------------------------------------

    /// THE §4 GATE ON THE INBOUND PATH (tui-crate.md §4): a server that never advertised
    /// `Approvals` — `question/respond` is its capability's — has no business driving a modal
    /// over this transcript. The request is refused loudly, no modal opens, and no key then
    /// produces a `question/respond` on either path.
    #[test]
    fn an_unadvertised_question_request_is_refused_and_never_opens() {
        let mut app = app_with(Capabilities::v1_without_loop());
        assert!(!app.capabilities().serves(Capability::Approvals));

        assert!(app.update(request(0, vec![database()])).is_empty());
        assert!(
            app.ui().questions.is_empty(),
            "an unadvertised question must never queue"
        );
        let said = format!("{:?}", app.chat().items());
        assert!(said.contains("without advertising"), "{said}");
        assert!(said.contains("Approvals"), "{said}");

        for code in [
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Down,
            KeyCode::Char('1'),
            KeyCode::Char(' '),
        ] {
            assert!(
                !has_question_response(&press(&mut app, code)),
                "{code:?} answered a question that was refused"
            );
        }
    }

    /// THE SAME GATE, ON THE DISMISSAL SIDE: an unadvertising server cannot close a modal either.
    /// The entry is placed directly — such a server could never have opened one — so this
    /// isolates the `resolved` gate from the `request` gate above.
    #[test]
    fn an_unadvertised_question_resolved_is_refused_and_closes_nothing() {
        let mut app = app_with(Capabilities::v1_without_loop());
        open(
            &mut app.ui_mut().questions,
            QuestionId(0),
            SessionId::new("s1"),
            serde_json::from_value(json!([database()])).expect("prompts"),
        );

        assert!(app.update(resolved(0)).is_empty());
        let said = format!("{:?}", app.chat().items());
        assert!(said.contains("without advertising"), "{said}");
        assert_eq!(
            app.ui().questions.len(),
            1,
            "an unadvertised resolved closes nothing"
        );
    }

    /// THE OUTBOUND HALF: even with an entry in place (which the inbound gate makes unreachable
    /// against such a server), no key sends `question/respond`, and the draft does not move.
    #[test]
    fn the_request_is_never_sent_against_a_server_that_did_not_advertise_it() {
        let mut app = app_with(Capabilities::v1_without_loop());
        open(
            &mut app.ui_mut().questions,
            QuestionId(0),
            SessionId::new("s1"),
            serde_json::from_value(json!([database()])).expect("prompts"),
        );
        for code in [
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Char('2'),
            KeyCode::Down,
        ] {
            assert!(press(&mut app, code).is_empty(), "{code:?} sent");
        }
        assert_eq!(app.ui().questions[0].cursor, 0, "the draft did not move");
        assert!(!app.ui().questions[0].sending);
    }

    // ---------------------------------------------------------------------------------
    // Precedence, the keyboard, the session
    // ---------------------------------------------------------------------------------

    #[test]
    fn an_approval_arriving_while_a_question_is_open_takes_over_and_the_question_returns() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        press(&mut app, KeyCode::Down);
        assert_eq!(app.ui().questions[0].cursor, 1);

        app.update(approval_request(4));
        let screen = snapshot(&mut app, 70, 20).join("\n");
        assert!(screen.contains("approval required"), "{screen}");
        assert!(
            !screen.contains("Which database"),
            "the approval is on top: {screen}"
        );

        // The approval owns the keys: Esc denies the call and does NOT dismiss the question.
        let effects = press(&mut app, KeyCode::Esc);
        assert_eq!(
            effects,
            vec![Effect::SendControl(Request::ApprovalResponse {
                approval: ApprovalId(4),
                decision: hephaestus_events::ApprovalDecision::Deny,
            })]
        );
        assert!(app.ui().approvals.is_empty());
        assert_eq!(app.ui().questions.len(), 1, "the question waited");
        assert_eq!(app.ui().questions[0].cursor, 1, "…with its draft untouched");

        let screen = snapshot(&mut app, 70, 20).join("\n");
        assert!(
            screen.contains("Which database"),
            "the question returns: {screen}"
        );
        assert!(!screen.contains("approval required"), "{screen}");
        // …and now it is the one that answers.
        let effects = press(&mut app, KeyCode::Enter);
        assert_eq!(
            effects,
            vec![respond(0, Some(vec![answer(&["Postgres"], None)]))]
        );
    }

    #[test]
    fn the_modal_owns_the_keyboard_while_it_is_open() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        // On an option row, then on the Other row: neither lets a key through to the composer.
        for code in [
            KeyCode::Char('x'),
            KeyCode::Char('/'),
            KeyCode::PageUp,
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Left,
        ] {
            assert!(app.update(key(code)).is_empty(), "{code:?} must do nothing");
        }
        press(&mut app, KeyCode::Char('4'));
        type_text(&mut app, "/sessions");
        assert_eq!(app.ui().editor.text(), "", "no key reached the composer");
        assert_eq!(app.ui().questions.len(), 1, "the question is still up");
        assert!(app.ui().overlay.is_none(), "and no slash command ran");
    }

    #[test]
    fn a_session_switch_drops_the_questions_of_the_session_left() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        press(&mut app, KeyCode::Down);

        // The same session installed again keeps its question, draft and all.
        app.set_session(summary());
        assert_eq!(app.ui().questions.len(), 1);
        assert_eq!(app.ui().questions[0].cursor, 1);

        // Another session on screen: a question about the old one is not this screen's.
        let mut other = summary();
        other.id = SessionId::new("s2");
        app.set_session(other);
        assert!(app.ui().questions.is_empty());
    }

    #[test]
    fn the_server_closing_clears_every_pending_question() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        app.update(request(1, vec![features()]));
        app.update(AppEvent::ServerClosed);
        assert!(
            app.ui().questions.is_empty(),
            "an answer that can never be delivered"
        );
    }

    // ---------------------------------------------------------------------------------
    // Layout
    // ---------------------------------------------------------------------------------

    #[test]
    fn a_long_question_wraps_with_its_line_breaks_and_loses_nothing() {
        let words: Vec<String> = (0..60).map(|n| format!("w{n:03}")).collect();
        let long = format!("{} END", words.join(" "));
        let mut app = app_mid_turn();
        app.update(request(
            0,
            vec![prompt(
                &format!("first line\nsecond line\n{long}"),
                None,
                &[("a", None), ("b", None)],
                false,
            )],
        ));

        let lines = snapshot(&mut app, 60, 40);
        let screen = lines.join("\n");
        for word in words.iter().map(String::as_str).chain(["END"]) {
            assert!(screen.contains(word), "{word} was cut:\n{screen}");
        }
        let first = lines
            .iter()
            .position(|l| l.contains("first line"))
            .expect("first line");
        let second = lines
            .iter()
            .position(|l| l.contains("second line"))
            .expect("second line");
        assert_eq!(
            second,
            first + 1,
            "a line break in the question is a row break"
        );
        assert!(
            screen.contains("Esc dismiss all"),
            "the keys stay on screen: {screen}"
        );
    }

    #[test]
    fn on_a_narrow_window_the_key_legend_wraps_and_still_says_what_esc_does() {
        let mut app = app_mid_turn();
        app.update(request(0, vec![database()]));
        let lines = snapshot(&mut app, 40, 20);
        let screen = lines.join("\n");
        assert!(screen.contains("Esc dismiss all"), "{screen}");
        assert!(screen.contains("Enter send"), "{screen}");
        // Wrapped onto a second row, not clipped.
        let keys = lines
            .iter()
            .position(|l| l.contains("jump"))
            .expect("legend");
        assert!(lines[keys + 1].contains("Esc dismiss all"), "{screen}");
    }

    #[test]
    fn in_a_short_window_the_highlighted_row_and_the_keys_stay_on_screen() {
        let described = prompt(
            "Which one?",
            Some("Pick"),
            &[
                ("one", Some("first description")),
                ("two", Some("second description")),
                ("three", Some("third description")),
                ("four", Some("fourth description")),
            ],
            false,
        );
        let mut app = app_mid_turn();
        app.update(request(0, vec![described]));

        // Twelve rows leave the modal five rows of body: the Other row is below the fold…
        let top = snapshot(&mut app, 60, 12).join("\n");
        assert!(top.contains("▸ 1. one"), "{top}");
        assert!(!top.contains("5. Other"), "{top}");
        assert!(top.contains("Esc dismiss all"), "{top}");

        // …until the highlight reaches it, which scrolls the body to keep it in view.
        press(&mut app, KeyCode::Char('5'));
        let bottom = snapshot(&mut app, 60, 12).join("\n");
        assert!(bottom.contains("▸ 5. Other: █"), "{bottom}");
        assert!(bottom.contains("type your answer"), "{bottom}");
    }

    #[test]
    fn the_composers_cursor_yields_to_the_modal() {
        // `Terminal::draw` shows the cursor only when a frame set one, and a `TestBackend` that
        // was never told where keeps its first position, (0, 0).
        fn cursor_after_drawing(app: &mut App<Vec<u8>>) -> (u16, u16) {
            let mut terminal = Terminal::new(TestBackend::new(60, 20)).expect("test terminal");
            terminal
                .draw(|frame| crate::screens::draw(frame, app))
                .expect("draw");
            let position = terminal
                .get_cursor_position()
                .expect("the test backend answers");
            (position.x, position.y)
        }
        let mut app = app_mid_turn();
        assert_ne!(
            cursor_after_drawing(&mut app),
            (0, 0),
            "baseline: a bare session screen puts the cursor in the composer"
        );
        app.update(request(0, vec![database()]));
        assert_eq!(
            cursor_after_drawing(&mut app),
            (0, 0),
            "under the question modal no cursor is set"
        );
    }
}
