//! The line editor of tui-crate.md §5.2 — the deliverable the REPL refused (cli-crate.md
//! §5.4): buffer, cursor, and in-process history, as a pure state machine.
//!
//! No IO, no terminal, no widget types: the editor consumes [`EditorAction`]s — its own
//! vocabulary — and [`EditorAction::from_key`] is the single boundary where a crossterm
//! `KeyEvent` is translated into one. Keys outside the editing vocabulary (Enter, Esc, PgUp…)
//! map to `None` and stay the session screen's business; that seam is what keeps every test
//! here terminal-free (tui-crate.md §9).

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

/// One editing action in the spec §5.2 key vocabulary.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EditorAction {
    /// Insert one character at the cursor.
    Insert(char),
    /// Remove the character before the cursor.
    Backspace,
    /// Remove the character under the cursor.
    Delete,
    /// Move the cursor one character left.
    Left,
    /// Move the cursor one character right.
    Right,
    /// Jump to the start of the line.
    Home,
    /// Jump to the end of the line.
    End,
    /// Move to the start of the previous word (`Alt-b` / `Alt-←`).
    WordLeft,
    /// Move past the end of the next word (`Alt-f` / `Alt-→`).
    WordRight,
    /// Kill from the cursor to the end of the line (`Ctrl-k`).
    KillToEnd,
    /// Recall the previous history entry (`↑` at a line boundary, spec §5.2).
    HistoryPrev,
    /// Walk history forward, past the newest back to the in-progress draft (`↓`).
    HistoryNext,
}

impl EditorAction {
    /// Translate a terminal key into an editing action, or `None` when the key is not the
    /// editor's to handle. Release events never edit; `Shift`-modified characters insert
    /// (that is how uppercase arrives).
    pub fn from_key(key: &KeyEvent) -> Option<Self> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            // Word-wise motion "with Alt" (spec §5.2): the arrows, plus the classic
            // readline names Alt-b / Alt-f.
            KeyCode::Char('b') if alt && !ctrl => Some(Self::WordLeft),
            KeyCode::Char('f') if alt && !ctrl => Some(Self::WordRight),
            KeyCode::Left if alt => Some(Self::WordLeft),
            KeyCode::Right if alt => Some(Self::WordRight),
            KeyCode::Char('k') if ctrl && !alt => Some(Self::KillToEnd),
            KeyCode::Char(c) if !alt && !ctrl => Some(Self::Insert(c)),
            KeyCode::Backspace => Some(Self::Backspace),
            KeyCode::Delete => Some(Self::Delete),
            KeyCode::Left => Some(Self::Left),
            KeyCode::Right => Some(Self::Right),
            KeyCode::Home => Some(Self::Home),
            KeyCode::End => Some(Self::End),
            KeyCode::Up => Some(Self::HistoryPrev),
            KeyCode::Down => Some(Self::HistoryNext),
            _ => None,
        }
    }
}

/// The line editor: a text buffer, a cursor (counted in characters, not bytes), and a
/// `Vec`-backed input history for the life of the process — deliberately not persisted
/// (tui-crate.md §5.2).
#[derive(Default, Debug)]
pub struct Editor {
    buffer: String,
    cursor: usize,
    history: Vec<String>,
    browse: Option<Browse>,
}

/// History-browsing state: which entry is shown, and the stashed in-progress draft to restore
/// when `↓` walks past the newest entry.
#[derive(Debug)]
struct Browse {
    index: usize,
    stash: String,
}

impl Editor {
    /// An empty editor with empty history.
    pub fn new() -> Self {
        Self::default()
    }

    /// The current line.
    pub fn text(&self) -> &str {
        &self.buffer
    }

    /// The cursor position, in characters from the start of the line.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Apply one editing action to the state machine.
    pub fn apply(&mut self, action: EditorAction) {
        match action {
            EditorAction::Insert(c) => {
                self.detach_browse();
                let at = self.byte_offset(self.cursor);
                self.buffer.insert(at, c);
                self.cursor += 1;
            }
            EditorAction::Backspace => {
                if self.cursor > 0 {
                    self.detach_browse();
                    self.cursor -= 1;
                    let at = self.byte_offset(self.cursor);
                    self.buffer.remove(at);
                }
            }
            EditorAction::Delete => {
                if self.cursor < self.char_len() {
                    self.detach_browse();
                    let at = self.byte_offset(self.cursor);
                    self.buffer.remove(at);
                }
            }
            EditorAction::Left => self.cursor = self.cursor.saturating_sub(1),
            EditorAction::Right => self.cursor = (self.cursor + 1).min(self.char_len()),
            EditorAction::Home => self.cursor = 0,
            EditorAction::End => self.cursor = self.char_len(),
            EditorAction::WordLeft => self.cursor = self.word_left_target(),
            EditorAction::WordRight => self.cursor = self.word_right_target(),
            EditorAction::KillToEnd => {
                if self.cursor < self.char_len() {
                    self.detach_browse();
                    let at = self.byte_offset(self.cursor);
                    self.buffer.truncate(at);
                }
            }
            EditorAction::HistoryPrev => self.history_prev(),
            EditorAction::HistoryNext => self.history_next(),
        }
    }

    /// Discard the current line without recording it in history — the Esc-clears-composer
    /// behavior (tui-crate.md §5 (v2)): a deliberately abandoned draft is not a submission
    /// and must not pollute `↑` recall.
    pub fn clear(&mut self) {
        self.buffer.clear();
        self.cursor = 0;
        self.browse = None;
    }

    /// Take the current line, record it in history (whitespace-only lines are returned but not
    /// recorded), and reset the editor to an empty line.
    pub fn submit(&mut self) -> String {
        let line = std::mem::take(&mut self.buffer);
        self.cursor = 0;
        self.browse = None;
        if !line.trim().is_empty() {
            self.history.push(line.clone());
        }
        line
    }

    /// The buffer length in characters.
    fn char_len(&self) -> usize {
        self.buffer.chars().count()
    }

    /// The byte offset of character position `pos`.
    fn byte_offset(&self, pos: usize) -> usize {
        self.buffer
            .char_indices()
            .nth(pos)
            .map(|(offset, _)| offset)
            .unwrap_or(self.buffer.len())
    }

    /// Whether the cursor sits on a boundary of the line — where `↑`/`↓` mean history
    /// (spec §5.2) rather than nothing.
    fn at_line_boundary(&self) -> bool {
        self.cursor == 0 || self.cursor == self.char_len()
    }

    /// Any text modification makes the visible line an ordinary draft again: the history
    /// entry it was recalled from stays untouched, and the previous draft stash is dropped.
    fn detach_browse(&mut self) {
        self.browse = None;
    }

    /// Start of the previous whitespace-delimited word (readline's `backward-word`, with
    /// whitespace rather than alphanumerics as the delimiter class).
    fn word_left_target(&self) -> usize {
        let chars: Vec<char> = self.buffer.chars().collect();
        let mut i = self.cursor;
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        i
    }

    /// Position just past the end of the next word (readline's `forward-word`).
    fn word_right_target(&self) -> usize {
        let chars: Vec<char> = self.buffer.chars().collect();
        let mut i = self.cursor;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        i
    }

    /// Recall the previous history entry; a no-op mid-line or with no older entry. Entering
    /// history stashes the in-progress draft so `↓` can restore it.
    fn history_prev(&mut self) {
        if !self.at_line_boundary() {
            return;
        }
        match &mut self.browse {
            None => {
                if self.history.is_empty() {
                    return;
                }
                self.browse = Some(Browse {
                    index: self.history.len() - 1,
                    stash: std::mem::take(&mut self.buffer),
                });
            }
            Some(browse) => {
                if browse.index == 0 {
                    return; // oldest entry: stay
                }
                browse.index -= 1;
            }
        }
        let index = self.browse.as_ref().expect("just set").index;
        self.buffer = self.history[index].clone();
        self.cursor = self.char_len();
    }

    /// Walk history toward the newest entry; past the newest, restore the stashed draft.
    /// A no-op mid-line or when not browsing.
    fn history_next(&mut self) {
        if !self.at_line_boundary() {
            return;
        }
        let Some(browse) = &mut self.browse else {
            return; // already on the draft: nothing newer
        };
        if browse.index + 1 < self.history.len() {
            browse.index += 1;
            let index = browse.index;
            self.buffer = self.history[index].clone();
        } else {
            let Browse { stash, .. } = self.browse.take().expect("checked above");
            self.buffer = stash;
        }
        self.cursor = self.char_len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEventState;

    fn type_str(editor: &mut Editor, text: &str) {
        for c in text.chars() {
            editor.apply(EditorAction::Insert(c));
        }
    }

    #[test]
    fn insert_mid_line_inserts_at_the_cursor() {
        let mut editor = Editor::new();
        type_str(&mut editor, "hllo");
        editor.apply(EditorAction::Home);
        editor.apply(EditorAction::Right);
        editor.apply(EditorAction::Insert('e'));
        assert_eq!(editor.text(), "hello");
        assert_eq!(editor.cursor(), 2);
    }

    #[test]
    fn home_and_end_jump_to_the_line_boundaries() {
        let mut editor = Editor::new();
        type_str(&mut editor, "hephaestus");
        editor.apply(EditorAction::Home);
        assert_eq!(editor.cursor(), 0);
        editor.apply(EditorAction::End);
        assert_eq!(editor.cursor(), 10);
    }

    #[test]
    fn backspace_and_delete_remove_around_the_cursor() {
        let mut editor = Editor::new();
        type_str(&mut editor, "abcd");
        editor.apply(EditorAction::Left); // cursor 3, between c and d
        editor.apply(EditorAction::Backspace); // removes c
        assert_eq!(editor.text(), "abd");
        assert_eq!(editor.cursor(), 2);
        editor.apply(EditorAction::Delete); // removes d
        assert_eq!(editor.text(), "ab");
        assert_eq!(editor.cursor(), 2);
        editor.apply(EditorAction::Delete); // at end of line: no-op
        assert_eq!(editor.text(), "ab");
        editor.apply(EditorAction::Home);
        editor.apply(EditorAction::Backspace); // at start of line: no-op
        assert_eq!(editor.text(), "ab");
    }

    #[test]
    fn cursor_arithmetic_is_in_characters_not_bytes() {
        let mut editor = Editor::new();
        type_str(&mut editor, "naïve");
        editor.apply(EditorAction::Left);
        editor.apply(EditorAction::Left);
        editor.apply(EditorAction::Left); // cursor 2, on the multi-byte 'ï'
        editor.apply(EditorAction::Delete);
        assert_eq!(editor.text(), "nave");
        assert_eq!(editor.cursor(), 2);
    }

    #[test]
    fn word_back_motion_stops_at_word_starts() {
        let mut editor = Editor::new();
        type_str(&mut editor, "fix the  test");
        editor.apply(EditorAction::WordLeft); // start of "test"
        assert_eq!(editor.cursor(), 9);
        editor.apply(EditorAction::WordLeft); // start of "the"
        assert_eq!(editor.cursor(), 4);
        editor.apply(EditorAction::WordLeft); // start of line
        assert_eq!(editor.cursor(), 0);
        editor.apply(EditorAction::WordLeft); // already there: stays
        assert_eq!(editor.cursor(), 0);
    }

    #[test]
    fn word_forward_motion_stops_past_word_ends() {
        let mut editor = Editor::new();
        type_str(&mut editor, "fix the  test");
        editor.apply(EditorAction::Home);
        editor.apply(EditorAction::WordRight); // end of "fix"
        assert_eq!(editor.cursor(), 3);
        editor.apply(EditorAction::WordRight); // end of "the"
        assert_eq!(editor.cursor(), 7);
        editor.apply(EditorAction::WordRight); // end of "test"
        assert_eq!(editor.cursor(), 13);
        editor.apply(EditorAction::WordRight); // already at end: stays
        assert_eq!(editor.cursor(), 13);
    }

    #[test]
    fn kill_to_end_truncates_from_the_cursor() {
        let mut editor = Editor::new();
        type_str(&mut editor, "hello world");
        editor.apply(EditorAction::Home);
        for _ in 0..5 {
            editor.apply(EditorAction::Right);
        }
        editor.apply(EditorAction::KillToEnd);
        assert_eq!(editor.text(), "hello");
        assert_eq!(editor.cursor(), 5);
    }

    #[test]
    fn history_recalls_at_line_boundaries_only() {
        let mut editor = Editor::new();
        type_str(&mut editor, "first");
        assert_eq!(editor.submit(), "first");
        type_str(&mut editor, "second");
        assert_eq!(editor.submit(), "second");

        // Mid-line, ↑ is not history (spec §5.2: `↑`/`↓` at the line's boundaries).
        type_str(&mut editor, "draft");
        editor.apply(EditorAction::Left); // cursor 4 — strictly inside the line
        editor.apply(EditorAction::HistoryPrev);
        assert_eq!(editor.text(), "draft");

        // At a boundary it is: newest entry first, older behind it, oldest sticks.
        editor.apply(EditorAction::End);
        editor.apply(EditorAction::HistoryPrev);
        assert_eq!(editor.text(), "second");
        editor.apply(EditorAction::HistoryPrev);
        assert_eq!(editor.text(), "first");
        editor.apply(EditorAction::HistoryPrev);
        assert_eq!(editor.text(), "first");

        // ↓ walks forward, and past the newest restores the stashed draft.
        editor.apply(EditorAction::HistoryNext);
        assert_eq!(editor.text(), "second");
        editor.apply(EditorAction::HistoryNext);
        assert_eq!(editor.text(), "draft");
        editor.apply(EditorAction::HistoryNext); // nothing newer than the draft
        assert_eq!(editor.text(), "draft");
    }

    #[test]
    fn submit_records_non_empty_lines_and_resets() {
        let mut editor = Editor::new();
        type_str(&mut editor, "  ");
        assert_eq!(editor.submit(), "  ");
        assert_eq!(editor.text(), "");
        assert_eq!(editor.cursor(), 0);
        editor.apply(EditorAction::HistoryPrev);
        assert_eq!(editor.text(), "", "whitespace-only lines are not recorded");
    }

    #[test]
    fn editing_a_recalled_line_detaches_it_from_history() {
        let mut editor = Editor::new();
        type_str(&mut editor, "original");
        editor.submit();
        editor.apply(EditorAction::HistoryPrev);
        editor.apply(EditorAction::Insert('!'));
        assert_eq!(editor.text(), "original!");
        // The edited copy is now the draft; the history entry itself is untouched.
        editor.apply(EditorAction::HistoryPrev);
        assert_eq!(editor.text(), "original");
        editor.apply(EditorAction::HistoryNext);
        assert_eq!(editor.text(), "original!");
    }

    #[test]
    fn key_mapping_covers_the_spec_vocabulary() {
        let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let with = |code, modifiers| KeyEvent::new(code, modifiers);
        assert_eq!(
            EditorAction::from_key(&plain(KeyCode::Char('a'))),
            Some(EditorAction::Insert('a'))
        );
        assert_eq!(
            EditorAction::from_key(&with(KeyCode::Char('A'), KeyModifiers::SHIFT)),
            Some(EditorAction::Insert('A')),
            "uppercase arrives shift-modified and must still insert"
        );
        assert_eq!(
            EditorAction::from_key(&with(KeyCode::Char('b'), KeyModifiers::ALT)),
            Some(EditorAction::WordLeft)
        );
        assert_eq!(
            EditorAction::from_key(&with(KeyCode::Char('f'), KeyModifiers::ALT)),
            Some(EditorAction::WordRight)
        );
        assert_eq!(
            EditorAction::from_key(&with(KeyCode::Left, KeyModifiers::ALT)),
            Some(EditorAction::WordLeft),
            "spec §5.2 names word-wise motion 'with Alt' on the arrows"
        );
        assert_eq!(
            EditorAction::from_key(&with(KeyCode::Right, KeyModifiers::ALT)),
            Some(EditorAction::WordRight)
        );
        assert_eq!(
            EditorAction::from_key(&with(KeyCode::Char('k'), KeyModifiers::CONTROL)),
            Some(EditorAction::KillToEnd)
        );
        assert_eq!(
            EditorAction::from_key(&plain(KeyCode::Backspace)),
            Some(EditorAction::Backspace)
        );
        assert_eq!(
            EditorAction::from_key(&plain(KeyCode::Delete)),
            Some(EditorAction::Delete)
        );
        assert_eq!(
            EditorAction::from_key(&plain(KeyCode::Left)),
            Some(EditorAction::Left)
        );
        assert_eq!(
            EditorAction::from_key(&plain(KeyCode::Right)),
            Some(EditorAction::Right)
        );
        assert_eq!(
            EditorAction::from_key(&plain(KeyCode::Home)),
            Some(EditorAction::Home)
        );
        assert_eq!(
            EditorAction::from_key(&plain(KeyCode::End)),
            Some(EditorAction::End)
        );
        assert_eq!(
            EditorAction::from_key(&plain(KeyCode::Up)),
            Some(EditorAction::HistoryPrev)
        );
        assert_eq!(
            EditorAction::from_key(&plain(KeyCode::Down)),
            Some(EditorAction::HistoryNext)
        );
        // Not the editor's keys: submit and screen navigation belong to the session screen.
        assert_eq!(EditorAction::from_key(&plain(KeyCode::Enter)), None);
        assert_eq!(EditorAction::from_key(&plain(KeyCode::Esc)), None);
        assert_eq!(
            EditorAction::from_key(&with(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            None
        );
    }

    #[test]
    fn key_release_events_do_not_edit() {
        let release = KeyEvent {
            code: KeyCode::Char('a'),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Release,
            state: KeyEventState::NONE,
        };
        assert_eq!(EditorAction::from_key(&release), None);
    }
}
