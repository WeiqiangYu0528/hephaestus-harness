//! The `/model` picker — a modal list over the session screen (tui-crate.md §5.8),
//! mirroring the `/sessions` overlay's shape (spec §5 (v2)).
//!
//! One row per roster [`hephaestus_protocol::ModelProfileView`]: `name  ·  model_tag  ·
//! endpoint` (the endpoint label built by [`crate::render::endpoint_label`], Ruling D2), with
//! the ACTIVE session's choice marked (the session's model string matched against name, then
//! tag — `app::roster_index`). Unlike the sessions overlay the rows are LOCAL data — the
//! roster was fetched once, over the wire via `models/list`, before the app even started
//! (spec §4.1's Ruling D1, Task 10) — so opening the picker sends nothing. Keys: `↑`/`↓`
//! select, `Enter` switches — a NEW session in the process cwd, because a session's model
//! is fixed at its start (the one-Preamble cache-prefix invariant) — `Esc` closes. The
//! empty-roster case never reaches this module: `/model` refuses it with the honest
//! no-provider notice before opening (session.rs).

use std::io::Write;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Paragraph;

use crate::app::{App, Effect, roster_index};
use crate::theme;

/// The picker's state: just the selection — the rows are read from `App::models` at draw
/// time, so there is nothing to refresh and nothing to go stale. Held as
/// `Option<ModelPickerState>` inside the session screen's state, exactly like the
/// `/sessions` overlay (spec §5 (v2); tui-crate.md §5.8).
#[derive(Debug, Default)]
pub struct ModelPickerState {
    /// Index of the selected row (0 when the roster is empty).
    selected: usize,
}

impl ModelPickerState {
    /// A picker opened on `selected` — `/model` starts it on the active session's choice
    /// so Enter-without-moving is the harmless "already on" notice, not a surprise switch.
    pub fn new(selected: usize) -> Self {
        ModelPickerState { selected }
    }

    /// The selected row's index.
    pub fn selected(&self) -> usize {
        self.selected
    }
}

/// Handle one key while the picker is open (tui-crate.md §5.8) — the same shape as
/// `overlay::handle_key`: Ctrl+C is handled upstream in `session::handle_key`; everything
/// not in the picker's vocabulary is a quiet no-op — the composer is NOT reachable under a
/// modal.
pub fn handle_key<W: Write>(app: &mut App<W>, key: KeyEvent) -> Vec<Effect> {
    if key.kind == KeyEventKind::Release {
        return Vec::new();
    }
    match key.code {
        KeyCode::Esc => {
            app.ui_mut().model_picker = None;
            Vec::new()
        }
        KeyCode::Up => {
            if let Some(picker) = &mut app.ui_mut().model_picker {
                picker.selected = picker.selected.saturating_sub(1);
            }
            Vec::new()
        }
        KeyCode::Down => {
            let len = app.models().len();
            if let Some(picker) = &mut app.ui_mut().model_picker
                && picker.selected + 1 < len
            {
                picker.selected += 1;
            }
            Vec::new()
        }
        KeyCode::Enter => {
            let choice = app
                .ui()
                .model_picker
                .as_ref()
                .and_then(|picker| app.models().get(picker.selected))
                .cloned();
            let Some(choice) = choice else {
                return Vec::new();
            };
            // Enter switches and the picker's job is done either way — picking the
            // current choice is `switch_model`'s "already on" notice, and an in-flight
            // request is its standard refusal (spec §3.1).
            app.ui_mut().model_picker = None;
            app.switch_model(&choice)
        }
        _ => Vec::new(),
    }
}

/// Draw the picker into `area` (the transcript area — the composer and status bar stay
/// visible beneath the modal, exactly like the `/sessions` overlay — spec §5 (v2)).
pub fn draw<W: Write>(frame: &mut Frame<'_>, app: &App<W>, area: Rect) {
    let dim = theme::dim();
    // The same modal chrome as the /sessions overlay (spec §5 (v2)): rounded dim border,
    // bold title, steel selection marker (idle affordance — the heat/steel rule).
    let modal = ratatui::widgets::Block::bordered()
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(dim)
        .title(Span::styled(
            " models ",
            Style::new().add_modifier(Modifier::BOLD),
        ));
    let inner = modal.inner(area);
    frame.render_widget(modal, area);
    let mut lines: Vec<Line<'static>> = Vec::new();
    if let Some(picker) = &app.ui().model_picker {
        // The active row: the session's model string resolved against the roster
        // (tui-crate.md §5.8). No session, or an unmatched string, marks nothing.
        let active = app
            .session()
            .and_then(|s| roster_index(app.models(), &s.model));
        for (index, choice) in app.models().iter().enumerate() {
            let selected = index == picker.selected;
            let marker = if selected {
                Span::styled("▸ ".to_string(), theme::steel())
            } else {
                Span::raw("  ".to_string())
            };
            let style = if selected {
                Style::new().add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            let active_tag = if active == Some(index) {
                "  (active)"
            } else {
                ""
            };
            lines.push(Line::from(vec![
                marker,
                Span::styled(
                    format!(
                        "{}  ·  {}  ·  {}{active_tag}",
                        choice.name,
                        choice.model_tag,
                        crate::render::endpoint_label(&choice.dialect, &choice.base_url)
                    ),
                    style,
                ),
            ]));
        }
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "  ↑/↓ select · Enter switch (new session) · Esc close",
            dim,
        )));
    }
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use hephaestus_events::{SessionId, Timestamp};
    use hephaestus_protocol::{Capabilities, ModelProfileView, Request, SessionSummary};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::app::Clock;
    use crate::app_event::AppEvent;
    use crate::client::{Client, Connected};

    struct FixedClock;
    impl Clock for FixedClock {
        fn now_ms(&self) -> u64 {
            1_700_000_000_000
        }
    }

    /// The three-choice roster fixture (tui-crate.md §5.8), config order, default first.
    fn roster() -> Vec<ModelProfileView> {
        vec![
            ModelProfileView {
                name: "sonnet".to_string(),
                model_tag: "claude-sonnet-4-5".to_string(),
                dialect: "anthropic".to_string(),
                base_url: "https://api.anthropic.com".to_string(),
                efforts: Vec::new(),
                default_effort: None,
            },
            ModelProfileView {
                name: "haiku".to_string(),
                model_tag: "claude-haiku-4-5".to_string(),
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
        ]
    }

    fn summary(model: &str) -> SessionSummary {
        SessionSummary {
            id: SessionId::new("s1"),
            cwd: "/w".to_string(),
            model: model.to_string(),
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

    /// An app over the roster, in a session running `model`, with the picker open on the
    /// active row — the state `/model` (no args) leaves behind.
    fn app_with_picker(model: &str) -> App<Vec<u8>> {
        let mut app = App::new(
            Client::new(Vec::new()),
            Connected {
                capabilities: Capabilities::v1_without_loop(),
                protocol_version: 0,
                schema_version: 1,
                server_version: "test".to_string(),
                workspace: None,
            },
            Box::new(FixedClock),
            "/w".to_string(),
            roster(),
        );
        app.set_session(summary(model));
        let selected = roster_index(app.models(), model).unwrap_or(0);
        app.ui_mut().model_picker = Some(ModelPickerState::new(selected));
        app
    }

    fn key(code: KeyCode) -> AppEvent {
        AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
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

    // The picker snapshot (tui-crate.md §5.8): one `name · tag · endpoint` row per roster
    // choice, the active session's choice marked, the selection on it, the key footer.
    #[test]
    fn picker_snapshot_shows_the_roster_with_the_active_choice_marked() {
        let mut app = app_with_picker("haiku");
        let rows = snapshot(&mut app, 80, 12);
        let all = rows.join("\n");
        assert!(all.contains("models"), "{all}");
        assert!(
            all.contains("sonnet  ·  claude-sonnet-4-5  ·  anthropic · api.anthropic.com"),
            "{all}"
        );
        assert!(
            all.contains("local  ·  qwen3:8b  ·  openai · 127.0.0.1:11434"),
            "{all}"
        );
        let haiku_row = rows
            .iter()
            .find(|r| r.contains("haiku"))
            .expect("the haiku row renders");
        assert!(haiku_row.contains("(active)"), "{haiku_row}");
        assert!(
            haiku_row.contains('▸'),
            "the picker opens on the active row: {haiku_row}"
        );
        assert_eq!(
            rows.iter().filter(|r| r.contains("(active)")).count(),
            1,
            "{all}"
        );
        assert!(all.contains("Enter switch (new session)"), "{all}");
    }

    // ↑/↓ move and clamp; Esc closes without sending anything.
    #[test]
    fn selection_moves_clamps_and_esc_closes() {
        let mut app = app_with_picker("sonnet"); // selection opens on row 0
        assert!(app.update(key(KeyCode::Up)).is_empty());
        for _ in 0..5 {
            assert!(app.update(key(KeyCode::Down)).is_empty());
        }
        let picker = app.ui().model_picker.as_ref().expect("open");
        assert_eq!(picker.selected(), 2, "clamped to the last row");
        assert!(app.update(key(KeyCode::Esc)).is_empty());
        assert!(app.ui().model_picker.is_none(), "Esc closed the picker");
    }

    // Enter on a NON-current choice starts the switch chain (unsubscribe first while
    // watching — the same chain as /new, tui-crate.md §5.8) and closes the picker.
    #[test]
    fn enter_on_another_choice_starts_the_switch_chain_and_closes_the_picker() {
        let mut app = app_with_picker("sonnet");
        app.ui_mut().subscribed = true;
        assert!(app.update(key(KeyCode::Down)).is_empty()); // → haiku
        let effects = app.update(key(KeyCode::Enter));
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Send(Request::Unsubscribe { session })]
                    if session == &SessionId::new("s1")
            ),
            "watching: the chain unsubscribes first: {effects:?}"
        );
        assert!(app.ui().model_picker.is_none(), "the picker closed");
    }

    // Enter on the CURRENT choice is the local "already on" notice — no wire traffic.
    #[test]
    fn enter_on_the_current_choice_is_a_local_notice() {
        let mut app = app_with_picker("haiku"); // opens selected on the active row
        let effects = app.update(key(KeyCode::Enter));
        assert!(effects.is_empty(), "no wire traffic: {effects:?}");
        assert!(app.ui().model_picker.is_none(), "the picker closed");
        assert!(
            matches!(
                app.chat().last(),
                Some(crate::chat::ChatItem::Notice(t)) if t.contains("already on haiku")
            ),
            "{:?}",
            app.chat().last()
        );
    }

    // The modal owns the keyboard: typed characters do not reach the composer, and an
    // empty-selection Enter (roster shorter than the stored index) is a quiet no-op.
    #[test]
    fn picker_keys_do_not_reach_the_composer() {
        let mut app = app_with_picker("sonnet");
        assert!(app.update(key(KeyCode::Char('x'))).is_empty());
        assert_eq!(app.ui().editor.text(), "");
    }
}
