//! The `/skills` overlay — a modal list over the session screen (skills.md §10.1), the same
//! shape as the `/model` picker: LOCAL data, no wire request opens it (there is no
//! `skill/list` yet — Task 11/12 — so unlike `/sessions` this overlay never has anything to
//! fetch), `Esc` closes.
//!
//! **The data shape is designed now so Task 12's `skill/list` response can fill it without
//! reshaping this module.** Two rows: [`SkillEntry`] (name, description) for skills the
//! catalog would offer, and [`SkippedSkillEntry`] (name, reason) for ones the scan found but
//! rejected (skills.md §2.5's vocabulary). `App::known_skills` carries an empty `Vec<String>`
//! until Task 12/16 lands the method (see its own doc), so `App::open_skills_overlay` always
//! builds an empty [`SkillsOverlayState`] today — rendered as an honest placeholder rather
//! than implying a catalog that was never fetched.

use std::io::Write;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::Paragraph;

use crate::app::{App, Effect};

/// One skill the overlay would list as available: name and description, straight off a
/// `SKILL.md`'s frontmatter (skills.md §2.2).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SkillEntry {
    /// The skill's frontmatter `name`.
    pub name: String,
    /// The skill's frontmatter `description`.
    pub description: String,
}

/// One skill the scan found but is not offering, and why (skills.md §2.5's typed
/// vocabulary — a string reason would let a caller invent prose the model never sees the
/// same way twice).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SkippedSkillEntry {
    /// The skill directory's name.
    pub name: String,
    /// Why it was skipped, already rendered to text.
    pub reason: String,
}

/// The overlay's state: the two lists (already whatever the app currently holds) and a
/// selection over the combined rows — held as `Option<SkillsOverlayState>` inside the
/// session screen's state, exactly like [`crate::screens::overlay::OverlayState`] and
/// [`crate::screens::model_picker::ModelPickerState`].
#[derive(Debug, Default)]
pub struct SkillsOverlayState {
    /// Available skills, in catalog order.
    entries: Vec<SkillEntry>,
    /// Skipped skills, with their reasons.
    skipped: Vec<SkippedSkillEntry>,
}

impl SkillsOverlayState {
    /// Build the overlay's state from whatever the app currently holds.
    pub fn new(entries: Vec<SkillEntry>, skipped: Vec<SkippedSkillEntry>) -> Self {
        SkillsOverlayState { entries, skipped }
    }

    /// The available entries, in display order.
    pub fn entries(&self) -> &[SkillEntry] {
        &self.entries
    }

    /// The skipped entries, in display order.
    pub fn skipped(&self) -> &[SkippedSkillEntry] {
        &self.skipped
    }
}

/// Handle one key while the overlay is open — the same shape as `overlay::handle_key` and
/// `model_picker::handle_key`: Ctrl+C is handled upstream in `session::handle_key`;
/// everything not in the overlay's (today, tiny) vocabulary is a quiet no-op — v1 has no
/// fetchable data, so there is nothing to select or invoke from here yet (`/skill <name>`
/// remains the way to invoke one).
pub fn handle_key<W: Write>(app: &mut App<W>, key: KeyEvent) -> Vec<Effect> {
    if key.kind == KeyEventKind::Release {
        return Vec::new();
    }
    match key.code {
        KeyCode::Esc => {
            app.ui_mut().skills_overlay = None;
            Vec::new()
        }
        _ => Vec::new(),
    }
}

/// Draw the overlay into `area` — the same modal chrome as `/sessions` and `/model` (spec
/// §5 (v2)).
pub fn draw<W: Write>(frame: &mut Frame<'_>, app: &App<W>, area: Rect) {
    let dim = Style::new().add_modifier(Modifier::DIM);
    let modal = ratatui::widgets::Block::bordered()
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(dim)
        .title(Span::styled(
            " skills ",
            Style::new().add_modifier(Modifier::BOLD),
        ));
    let inner = modal.inner(area);
    frame.render_widget(modal, area);
    let mut lines: Vec<Line<'static>> = Vec::new();
    if let Some(state) = &app.ui().skills_overlay {
        if state.entries.is_empty() && state.skipped.is_empty() {
            // The honest placeholder (skills.md §10.1): no `skill/list` yet, so there is
            // nothing to show — said plainly rather than rendering an empty list that
            // looks like a directory with no skills in it.
            lines.push(Line::from(Span::styled(
                "no skills known to this client yet".to_string(),
                dim,
            )));
        } else {
            for entry in &state.entries {
                lines.push(Line::from(vec![
                    Span::styled("▸ ".to_string(), Style::new().fg(crate::render::ACCENT)),
                    Span::styled(
                        format!("{}  ·  {}", entry.name, entry.description),
                        Style::new(),
                    ),
                ]));
            }
            for skipped in &state.skipped {
                lines.push(Line::from(Span::styled(
                    format!("  {}  (skipped: {})", skipped.name, skipped.reason),
                    dim,
                )));
            }
        }
    }
    let text = Text::from(lines);
    frame.render_widget(Paragraph::new(text), inner);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_overlay_state_carries_nothing() {
        let state = SkillsOverlayState::default();
        assert!(state.entries().is_empty());
        assert!(state.skipped().is_empty());
    }

    #[test]
    fn overlay_state_carries_entries_and_skipped_verbatim() {
        let state = SkillsOverlayState::new(
            vec![SkillEntry {
                name: "code-review".to_string(),
                description: "Review a diff for correctness bugs.".to_string(),
            }],
            vec![SkippedSkillEntry {
                name: "broken-one".to_string(),
                reason: "malformed frontmatter".to_string(),
            }],
        );
        assert_eq!(state.entries().len(), 1);
        assert_eq!(state.entries()[0].name, "code-review");
        assert_eq!(state.skipped().len(), 1);
        assert_eq!(state.skipped()[0].reason, "malformed frontmatter");
    }
}
